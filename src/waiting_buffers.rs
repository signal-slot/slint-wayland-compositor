//! Keeps buffers on the GPU that commits need which are not applied yet.
//!
//! What a synchronized subsurface commits waits until its parent commits, and any commit can wait
//! for a barrier (`crate::fifo`) or behind one that does. The client may destroy the buffer of such a commit meanwhile, and no surface shows it yet, so there is nothing else
//! that tells that its texture or what it is to be made of is still needed. smithay does not let
//! others see the commits that wait. [`Attached`] goes through the same queue as they do and has
//! the only strong reference to the id of the buffer: it is gone as soon as the commit is.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::wayland::compositor::{
    add_post_commit_hook, add_pre_commit_hook, get_parent, is_sync_subsurface, with_states, BufferAssignment,
    Cacheable, SurfaceAttributes,
};

/// What a commit says about the buffer of its surface.
#[derive(Default)]
struct Attached {
    /// The commit has another buffer than the one before, or takes the buffer away. If not, the
    /// one before is still needed.
    replaces: bool,
    /// Only if something is kept for the buffer.
    _buffer: Option<Arc<ObjectId>>,
}

impl Cacheable for Attached {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        if self.replaces {
            *into = self;
        }
    }
}

/// Has to be called for every new surface. `list_for` gives the list if something is kept for
/// the buffer with this id.
pub fn track_surface<D: 'static>(
    surface: &WlSurface,
    list_for: for<'a> fn(&'a mut D, &ObjectId) -> Option<&'a mut WaitingBuffers>,
) {
    add_pre_commit_hook::<D, _>(surface, move |state, _, surface| {
        let with_parent = is_sync_subsurface(surface);
        with_states(surface, |states| {
            let buffer = match &states.cached_state.get::<SurfaceAttributes>().pending().buffer {
                None => return,
                Some(BufferAssignment::NewBuffer(buffer)) => Some(buffer.id()),
                Some(BufferAssignment::Removed) => None,
            };
            let buffer = buffer.and_then(|id| {
                let list = list_for(state, &id)?;
                let buffer = Arc::new(id);
                list.note(surface, &buffer, with_parent);
                Some(buffer)
            });
            *states.cached_state.get::<Attached>().pending() = Attached { replaces: true, _buffer: buffer };
        });
    });
    // From here on it is known what the surface shows.
    add_post_commit_hook::<D, _>(surface, |_, _, surface| {
        with_states(surface, |states| std::mem::take(states.cached_state.get::<Attached>().current()));
    });
}

/// The buffer of a commit that is not applied yet.
struct Waiting {
    buffer: Weak<ObjectId>,
    /// It is applied with a commit of the parent.
    with_parent: bool,
}

/// The buffers of commits that wait.
#[derive(Default)]
pub struct WaitingBuffers {
    /// By surface, as smithay may keep the commits of one that is destroyed. There are no more
    /// for each than commits can wait, see `crate::limits`, and the last one that ended.
    surfaces: HashMap<ObjectId, (WlSurface, Vec<Waiting>)>,
    /// Those that are destroyed.
    destroyed: Vec<ObjectId>,
}

impl WaitingBuffers {
    /// Notes the buffer of a commit that may have to wait. If it does not, `buffer` is gone right
    /// after this.
    fn note(&mut self, surface: &WlSurface, buffer: &Arc<ObjectId>, with_parent: bool) {
        let (_, buffers) = self.surfaces.entry(surface.id()).or_insert_with(|| (surface.clone(), Vec::new()));
        // Commits that were applied or replaced are gone.
        buffers.retain(|waiting| waiting.buffer.strong_count() > 0);
        buffers.push(Waiting { buffer: Arc::downgrade(buffer), with_parent });
    }

    /// A surface is gone, and its commits are never applied.
    pub fn forget(&mut self, surface: &WlSurface) {
        self.surfaces.remove(&surface.id());
    }

    /// Takes the buffers out of `dead`, which has destroyed ones, that a commit still needs, and
    /// puts those back that none needs anymore. Tells whether there were any of the latter.
    #[allow(clippy::mutable_key_type)] // neither the hash nor `==` read what can change
    pub fn sort_out(&mut self, dead: &mut Vec<ObjectId>) -> bool {
        if dead.is_empty() && self.destroyed.is_empty() {
            return false;
        }
        // What is to be applied with the parent has nothing to wait for without one, be it that
        // the parent is destroyed or that the surface is no subsurface anymore.
        let waiting: HashSet<Arc<ObjectId>> = self
            .surfaces
            .values()
            .flat_map(|(surface, buffers)| {
                let has_parent = get_parent(surface).is_some();
                let waiting = buffers.iter().filter(move |waiting| has_parent || !waiting.with_parent);
                waiting.filter_map(|waiting| waiting.buffer.upgrade())
            })
            .collect();
        let ended: Vec<ObjectId> = self.destroyed.extract_if(.., |buffer| !waiting.contains(buffer)).collect();
        self.destroyed.extend(dead.extract_if(.., |buffer| waiting.contains(buffer)));
        let any_ended = !ended.is_empty();
        dead.extend(ended);
        any_ended
    }

    /// Nothing is kept for any buffer anymore.
    pub fn clear(&mut self) {
        self.surfaces.clear();
        self.destroyed.clear();
    }
}

/// These run a client's requests through smithay's queue of commits. Any buffer does for that:
/// here they have a single pixel, and `Server` has all of them noted.
#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::sync::{Mutex, MutexGuard, Once, PoisonError};

    use smithay::backend::allocator::dmabuf::Dmabuf;
    use smithay::backend::renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state};
    use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
    use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
    use smithay::reexports::wayland_server::{Client, DataInit, Display};
    use smithay::wayland::buffer::BufferHandler;
    use smithay::wayland::compositor::{
        add_blocker, Barrier, CompositorClientState, CompositorHandler, CompositorState,
    };
    use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
    use smithay::wayland::viewporter::ViewporterState;
    use smithay::{delegate_compositor, delegate_single_pixel_buffer, delegate_viewporter};
    use wayland_client::protocol::{
        wl_buffer, wl_compositor, wl_output, wl_registry, wl_subcompositor, wl_subsurface, wl_surface,
    };
    use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
    use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

    use super::*;
    use crate::gpu::{stand_in_for_destroyed, StandIns};

    /// Does with buffers what `State` does.
    struct Server {
        compositor_state: CompositorState,
        surfaces: Vec<WlSurface>,
        waiting: WaitingBuffers,
        dead: Vec<ObjectId>,
        freed: usize,
        handle: DisplayHandle,
        stand_ins: StandIns,
        /// The size that the content of buffers is held with whose commit waits from now on, as
        /// the importer does for those of a driver's protocol.
        hold_as: Option<(i32, i32)>,
        held: HashMap<ObjectId, (i32, i32)>,
        /// What the commits from now on wait for, as `crate::fifo` has it.
        barrier: Option<Barrier>,
    }

    #[derive(Default)]
    struct ServerClient(CompositorClientState);

    impl ClientData for ServerClient {
        fn initialized(&self, _: ClientId) {}
        fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
    }

    impl CompositorHandler for Server {
        fn compositor_state(&mut self) -> &mut CompositorState {
            &mut self.compositor_state
        }

        fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
            &client.get_data::<ServerClient>().unwrap().0
        }

        fn new_surface(&mut self, surface: &WlSurface) {
            track_surface(surface, |server: &mut Self, buffer| {
                // The content of one that is destroyed is gone.
                let exists = server.handle.backend_handle().object_info(buffer.clone()).is_ok();
                if let Some(size) = server.hold_as.filter(|_| exists) {
                    server.held.insert(buffer.clone(), size);
                }
                Some(&mut server.waiting)
            });
            add_pre_commit_hook::<Self, _>(surface, |server, _, surface| {
                if let Some(barrier) = &server.barrier {
                    add_blocker(surface, barrier.clone());
                }
            });
            self.surfaces.push(surface.clone());
        }

        fn commit(&mut self, surface: &WlSurface) {
            stand_in_for_destroyed::<Self>(surface, &self.handle, &mut self.stand_ins, |buffer| {
                self.held.get(buffer).copied()
            });
            on_commit_buffer_handler::<Self>(surface);
        }

        fn destroyed(&mut self, surface: &WlSurface) {
            self.waiting.forget(surface);
            self.surfaces.retain(|other| other != surface);
        }
    }

    impl BufferHandler for Server {
        fn buffer_destroyed(&mut self, buffer: &WlBuffer) {
            self.dead.push(buffer.id());
        }
    }

    /// What a stand-in is to the server. Its client knows nothing of it and sends it nothing.
    impl smithay::reexports::wayland_server::Dispatch<WlBuffer, Dmabuf> for Server {
        fn request(
            _: &mut Self,
            _: &Client,
            _: &WlBuffer,
            _: smithay::reexports::wayland_server::protocol::wl_buffer::Request,
            _: &Dmabuf,
            _: &DisplayHandle,
            _: &mut DataInit<'_, Self>,
        ) {
            panic!("a request for a stand-in");
        }
    }

    delegate_compositor!(Server);
    delegate_single_pixel_buffer!(Server);
    delegate_viewporter!(Server);

    /// Counts the buffers that the client was told are released.
    #[derive(Default)]
    struct App {
        released: usize,
    }

    impl Dispatch<wl_buffer::WlBuffer, ()> for App {
        fn event(
            app: &mut Self,
            _: &wl_buffer::WlBuffer,
            event: wl_buffer::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            app.released += usize::from(matches!(event, wl_buffer::Event::Release));
        }
    }

    delegate_noop!(App: wl_compositor::WlCompositor);
    delegate_noop!(App: wl_subcompositor::WlSubcompositor);
    delegate_noop!(App: wl_subsurface::WlSubsurface);
    delegate_noop!(App: ignore wl_surface::WlSurface);
    delegate_noop!(App: WpSinglePixelBufferManagerV1);
    delegate_noop!(App: WpViewporter);
    delegate_noop!(App: WpViewport);

    /// The globals, by interface.
    #[derive(Default)]
    struct Globals(Vec<(String, u32)>);

    impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
        fn event(
            globals: &mut Self,
            _: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { name, interface, .. } = event {
                globals.0.push((interface, name));
            }
        }
    }

    /// A server and a client on the same thread, with a parent and its synchronized subsurface.
    struct Fixture {
        display: Display<Server>,
        server: Server,
        /// The client's end of the connection.
        socket: UnixStream,
        connection: Connection,
        queue: EventQueue<App>,
        app: App,
        compositor: wl_compositor::WlCompositor,
        subcompositor: wl_subcompositor::WlSubcompositor,
        pixels: WpSinglePixelBufferManagerV1,
        viewporter: WpViewporter,
        parent: wl_surface::WlSurface,
        child: wl_surface::WlSurface,
        subsurface: wl_subsurface::WlSubsurface,
    }

    /// Dropping a display calls no `destroyed()`, and only there does smithay let go of the
    /// buffers of the surfaces, stand-ins and their file descriptors included. So the client goes
    /// first, or what a test holds would stay open until the process ends.
    impl Drop for Fixture {
        fn drop(&mut self) {
            // Not after a failure, where a second panic would end the whole test run.
            if !std::thread::panicking() {
                let _ = self.socket.shutdown(std::net::Shutdown::Both);
                let _ = self.display.dispatch_clients(&mut self.server);
            }
        }
    }

    impl Fixture {
        fn new() -> Self {
            let mut display = Display::<Server>::new().unwrap();
            let handle = display.handle();
            let mut server = Server {
                compositor_state: CompositorState::new::<Server>(&handle),
                surfaces: Vec::new(),
                waiting: WaitingBuffers::default(),
                dead: Vec::new(),
                freed: 0,
                handle: handle.clone(),
                stand_ins: StandIns::default(),
                hold_as: None,
                held: HashMap::new(),
                barrier: None,
            };
            SinglePixelBufferState::new::<Server>(&handle);
            ViewporterState::new::<Server>(&handle);
            let (client, stream) = UnixStream::pair().unwrap();
            display.handle().insert_client(stream, Arc::new(ServerClient::default())).unwrap();

            let socket = client.try_clone().unwrap();
            let connection = Connection::from_socket(client).unwrap();
            let mut registry_queue = connection.new_event_queue::<Globals>();
            let registry = connection.display().get_registry(&registry_queue.handle(), ());
            connection.flush().unwrap();
            display.dispatch_clients(&mut server).unwrap();
            display.flush_clients().unwrap();
            let mut globals = Globals::default();
            registry_queue.blocking_dispatch(&mut globals).unwrap();

            let queue = connection.new_event_queue::<App>();
            let qh = queue.handle();
            let name = |interface: &str| globals.0.iter().find(|(other, _)| other == interface).unwrap().1;
            let compositor: wl_compositor::WlCompositor =
                registry.bind(name(wl_compositor::WlCompositor::interface().name), 4, &qh, ());
            let subcompositor: wl_subcompositor::WlSubcompositor =
                registry.bind(name(wl_subcompositor::WlSubcompositor::interface().name), 1, &qh, ());
            let pixels = registry.bind(name(WpSinglePixelBufferManagerV1::interface().name), 1, &qh, ());
            let viewporter = registry.bind(name(WpViewporter::interface().name), 1, &qh, ());
            let app = App::default();
            let parent = compositor.create_surface(&qh, ());
            let child = compositor.create_surface(&qh, ());
            let subsurface = subcompositor.get_subsurface(&child, &parent, &qh, ());
            Self {
                display,
                server,
                socket,
                connection,
                queue,
                app,
                compositor,
                subcompositor,
                pixels,
                viewporter,
                parent,
                child,
                subsurface,
            }
        }

        fn buffer(&self) -> wl_buffer::WlBuffer {
            self.pixels.create_u32_rgba_buffer(0, 0, 0, u32::MAX, &self.queue.handle(), ())
        }

        /// Commits a new buffer to a surface, which the client then destroys.
        fn commit_and_destroy(&self, surface: &wl_surface::WlSurface) {
            let buffer = self.buffer();
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
            buffer.destroy();
        }

        /// Handles what the client has sent and does what comes before a frame. Returns how many
        /// buffers have been freed since the beginning.
        fn frame(&mut self) -> usize {
            // Fails for a client that is gone.
            let _ = self.connection.flush();
            self.display.dispatch_clients(&mut self.server).unwrap();
            let server = &mut self.server;
            server.waiting.sort_out(&mut server.dead);
            let shown: Vec<ObjectId> = server
                .surfaces
                .iter()
                .filter_map(|surface| with_renderer_surface_state(surface, |state| state.buffer().map(|b| b.id())))
                .flatten()
                .map(|buffer| server.stand_ins.content_of(buffer))
                .collect();
            for freed in server.dead.extract_if(.., |buffer| !shown.contains(buffer)) {
                server.held.remove(&freed);
                server.freed += 1;
            }
            server.freed
        }

        /// The size smithay has for the surface the server created as this one, counted from the
        /// parent, and whether the buffer it has for it stands in for another.
        fn shown(&self, surface: usize) -> Option<((i32, i32), bool)> {
            let stand_ins = &self.server.stand_ins;
            with_renderer_surface_state(&self.server.surfaces[surface], |state| {
                let (size, buffer) = (state.surface_size()?, state.buffer()?.id());
                Some(((size.w, size.h), stand_ins.content_of(buffer.clone()) != buffer))
            })
            .flatten()
        }

        /// Has the client read what it was sent, which must be nothing it cannot make sense of.
        /// Returns how many buffers it was told are released since the beginning.
        fn released(&mut self) -> usize {
            self.display.flush_clients().unwrap();
            if let Some(guard) = self.connection.prepare_read() {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(error))
                        if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("{error}"),
                }
            }
            self.queue.dispatch_pending(&mut self.app).unwrap();
            assert!(self.connection.protocol_error().is_none());
            self.app.released
        }

        /// Has the commits from now on wait, once those from before are handled.
        fn hold_commits(&mut self) {
            self.frame();
            self.server.barrier = Some(Barrier::new(false));
        }

        /// Applies the commits that waited, and those behind them.
        fn release_commits(&mut self) {
            self.server.barrier.take().unwrap().signal();
            let client = self.server.surfaces[0].client().unwrap();
            let handle = self.server.handle.clone();
            client.get_data::<ServerClient>().unwrap().0.blocker_cleared(&mut self.server, &handle);
        }

        /// How many destroyed buffers are kept because a commit waits.
        fn kept(&self) -> usize {
            self.server.waiting.destroyed.len()
        }
    }

    #[test]
    fn buffer_is_kept_until_the_parent_commits_and_another_one_is_shown() {
        let mut f = Fixture::new();
        f.commit_and_destroy(&f.child);
        assert_eq!((f.frame(), f.kept()), (0, 1), "the commit waits");
        assert_eq!((f.frame(), f.kept()), (0, 1), "it still does");
        // This one has no buffer, so the one before stays that of the surface.
        f.child.commit();
        assert_eq!((f.frame(), f.kept()), (0, 1));

        f.parent.commit();
        assert_eq!((f.frame(), f.kept()), (0, 0), "the surface shows it");
        f.commit_and_destroy(&f.child);
        assert_eq!((f.frame(), f.kept()), (0, 1), "one is shown, the other waits");
        f.parent.commit();
        assert_eq!((f.frame(), f.kept()), (1, 0), "the other is shown");
    }

    #[test]
    fn buffer_that_waits_and_is_shown_elsewhere_is_kept_for_both() {
        for waits_longer in [true, false] {
            let mut f = Fixture::new();
            let elsewhere = f.compositor.create_surface(&f.queue.handle(), ());
            let buffer = f.buffer();
            for surface in [&elsewhere, &f.child] {
                surface.attach(Some(&buffer), 0, 0);
                surface.commit();
            }
            buffer.destroy();
            assert_eq!((f.frame(), f.kept()), (0, 1));

            // Without a parent that commits, the child goes on to wait.
            let (first, second) = if waits_longer { (&elsewhere, &f.child) } else { (&f.child, &elsewhere) };
            let (first, second) = (first.clone(), second.clone());
            first.attach(None, 0, 0);
            first.commit();
            if !waits_longer {
                f.parent.commit();
            }
            assert_eq!((f.frame(), f.kept()), (0, usize::from(waits_longer)), "needed in one place");
            second.attach(None, 0, 0);
            second.commit();
            f.parent.commit();
            assert_eq!((f.frame(), f.kept()), (1, 0));
        }
    }

    #[test]
    fn buffers_replaced_before_the_parent_commits_are_given_up_with_that() {
        let mut f = Fixture::new();
        for _ in 0..3 {
            f.commit_and_destroy(&f.child);
        }
        // smithay has all of them in its queue.
        assert_eq!((f.frame(), f.kept()), (0, 3));
        f.parent.commit();
        assert_eq!((f.frame(), f.kept()), (2, 0), "the last one is shown");
        f.child.attach(None, 0, 0);
        f.child.commit();
        assert_eq!((f.frame(), f.kept()), (2, 0));
        f.parent.commit();
        assert_eq!((f.frame(), f.kept()), (3, 0));
    }

    #[test]
    fn buffer_is_given_up_with_its_surface() {
        let mut f = Fixture::new();
        f.commit_and_destroy(&f.child);
        assert_eq!((f.frame(), f.kept()), (0, 1));
        // smithay may keep the commit as long as anything refers to the surface.
        let surface = f.server.surfaces[1].clone();
        f.subsurface.destroy();
        f.child.destroy();
        assert_eq!((f.frame(), f.kept()), (1, 0));
        assert!(f.server.waiting.surfaces.is_empty());
        drop(surface);
    }

    #[test]
    fn buffer_is_given_up_with_the_parent_or_the_role() {
        for with_parent in [true, false] {
            let mut f = Fixture::new();
            f.commit_and_destroy(&f.child);
            assert_eq!((f.frame(), f.kept()), (0, 1));
            if with_parent {
                f.parent.destroy();
            } else {
                f.subsurface.destroy();
            }
            assert_eq!((f.frame(), f.kept()), (1, 0));
        }
    }

    #[test]
    fn buffer_is_given_up_with_the_client() {
        let mut f = Fixture::new();
        f.commit_and_destroy(&f.child);
        assert_eq!((f.frame(), f.kept()), (0, 1));
        f.socket.shutdown(std::net::Shutdown::Both).unwrap();
        assert_eq!((f.frame(), f.kept()), (1, 0));
        assert!(f.server.waiting.surfaces.is_empty());
    }

    #[test]
    fn buffer_is_kept_until_a_surface_that_became_desynchronized_commits() {
        let mut f = Fixture::new();
        f.commit_and_destroy(&f.child);
        f.subsurface.set_desync();
        assert_eq!((f.frame(), f.kept()), (0, 1));
        f.child.commit();
        assert_eq!((f.frame(), f.kept()), (0, 0), "shown without the parent");
        f.commit_and_destroy(&f.child);
        assert_eq!((f.frame(), f.kept()), (1, 0), "this one did not wait");
    }

    #[test]
    fn buffers_of_commits_that_wait_for_a_barrier_are_kept() {
        let mut f = Fixture::new();
        f.hold_commits();
        f.commit_and_destroy(&f.parent);
        assert_eq!((f.frame(), f.kept()), (0, 1), "it waits, without a parent of its surface");
        // This one waits for nothing but the one before it.
        let barrier = f.server.barrier.take();
        f.commit_and_destroy(&f.parent);
        assert_eq!((f.frame(), f.kept()), (0, 2));
        f.server.barrier = barrier;
        f.release_commits();
        assert_eq!((f.frame(), f.kept()), (1, 0), "the last one is shown");
    }

    #[test]
    fn buffers_are_given_up_when_the_commits_that_waited_are_applied() {
        let mut f = Fixture::new();
        f.hold_commits();
        // The buffer of the child waits with the commit of the parent.
        f.commit_and_destroy(&f.child);
        f.commit_and_destroy(&f.parent);
        f.commit_and_destroy(&f.parent);
        assert_eq!((f.frame(), f.kept()), (0, 3));
        assert_eq!((f.frame(), f.kept()), (0, 3), "they still wait");
        f.release_commits();
        assert_eq!((f.frame(), f.kept()), (1, 0), "the last ones are shown");
        for surface in [&f.child, &f.parent] {
            surface.attach(None, 0, 0);
            surface.commit();
        }
        assert_eq!((f.frame(), f.kept()), (3, 0));
    }

    #[test]
    fn buffers_that_wait_for_a_barrier_are_given_up_with_the_surface_or_the_client() {
        for with_client in [false, true] {
            let mut f = Fixture::new();
            f.hold_commits();
            f.commit_and_destroy(&f.parent);
            f.commit_and_destroy(&f.parent);
            assert_eq!((f.frame(), f.kept()), (0, 2));
            if with_client {
                f.socket.shutdown(std::net::Shutdown::Both).unwrap();
            } else {
                f.parent.destroy();
            }
            assert_eq!((f.frame(), f.kept()), (2, 0));
            assert!(f.server.waiting.surfaces.is_empty());
        }
    }

    /// Like one of a driver's protocol, of which smithay cannot tell the size anymore.
    #[test]
    fn destroyed_buffer_that_waited_for_a_barrier_is_shown_if_its_content_is_held() {
        let mut f = Fixture::new();
        f.hold_commits();
        f.server.hold_as = Some((6, 4));
        f.commit_and_destroy(&f.parent);
        assert_eq!((f.frame(), f.shown(0)), (0, None));
        f.release_commits();
        assert_eq!((f.frame(), f.shown(0)), (0, Some(((6, 4), true))));
        assert_eq!(f.released(), 0, "the client has heard of nothing");
    }

    /// Only a frame frees them, and nothing else may ask for one.
    #[test]
    fn it_is_told_when_buffers_are_not_needed_anymore() {
        let mut f = Fixture::new();
        let sort_out = |f: &mut Fixture| {
            f.connection.flush().unwrap();
            f.display.dispatch_clients(&mut f.server).unwrap();
            f.server.waiting.sort_out(&mut f.server.dead)
        };
        f.commit_and_destroy(&f.child);
        assert!(!sort_out(&mut f), "it is needed");
        assert!(f.server.dead.is_empty());
        assert!(!sort_out(&mut f), "it still is");
        f.parent.commit();
        assert!(sort_out(&mut f), "the commit does not wait anymore");
        assert_eq!(f.server.dead.len(), 1);
        assert!(!sort_out(&mut f), "that was told already");
    }

    /// As when the OpenGL context goes: the buffers that commits wait with then are not known to
    /// the next one.
    #[test]
    fn nothing_is_remembered_once_all_is_cleared() {
        let mut f = Fixture::new();
        f.commit_and_destroy(&f.child);
        assert_eq!((f.frame(), f.kept()), (0, 1));
        f.server.waiting.clear();
        assert!(f.server.waiting.surfaces.is_empty());
        assert_eq!(f.kept(), 0);
        f.child.destroy();
        assert_eq!((f.frame(), f.kept()), (0, 0));

        // The next ones are kept as before.
        let next = f.compositor.create_surface(&f.queue.handle(), ());
        f.subcompositor.get_subsurface(&next, &f.parent, &f.queue.handle(), ());
        f.commit_and_destroy(&next);
        assert_eq!((f.frame(), f.kept()), (0, 1));
    }

    #[test]
    fn no_more_is_remembered_than_waits() {
        let mut f = Fixture::new();
        for round in 0..20 {
            f.commit_and_destroy(&f.child);
            if round % 5 == 4 {
                f.parent.commit();
            }
            f.frame();
            let remembered: usize = f.server.waiting.surfaces.values().map(|(_, buffers)| buffers.len()).sum();
            assert!(remembered <= 5, "{remembered} in round {round}");
        }
    }

    /// The child gets a buffer whose content is held with 6x4 pixels, like one of a driver's
    /// protocol, and the client destroys it before the parent commits.
    #[test]
    fn destroyed_buffer_whose_content_is_held_keeps_its_place_on_the_surface() {
        let mut f = Fixture::new();
        f.server.hold_as = Some((6, 4));
        f.child.set_buffer_scale(2);
        f.child.set_buffer_transform(wl_output::Transform::_90);
        f.commit_and_destroy(&f.child);
        assert_eq!((f.frame(), f.kept()), (0, 1));
        assert_eq!(f.shown(1), None, "the commit waits");

        f.parent.commit();
        assert_eq!((f.frame(), f.kept()), (0, 0));
        assert_eq!(f.shown(1), Some(((2, 3), true)), "turned and at half the size");
        assert_eq!(f.server.stand_ins.len(), 1);
        // Another commit of the parent finds nothing to do.
        f.parent.commit();
        assert_eq!((f.frame(), f.kept()), (0, 0));
        assert_eq!(f.shown(1), Some(((2, 3), true)));
        assert_eq!(f.server.stand_ins.len(), 1);
        assert_eq!(f.released(), 0, "the client has heard of nothing");

        // The next buffer is an ordinary one, which smithay takes the size of by itself.
        f.server.hold_as = None;
        let next = f.buffer();
        f.child.set_buffer_scale(1);
        f.child.set_buffer_transform(wl_output::Transform::Normal);
        f.child.attach(Some(&next), 0, 0);
        f.child.commit();
        f.parent.commit();
        assert_eq!(f.frame(), 1, "what was held is given back");
        assert_eq!(f.shown(1), Some(((1, 1), false)));
        assert_eq!(f.server.stand_ins.len(), 0, "and the stand-in is gone");
        assert!(f.server.held.is_empty());
        assert_eq!(f.released(), 0, "nothing is released that the client does not know");

        f.child.attach(None, 0, 0);
        f.child.commit();
        f.parent.commit();
        f.frame();
        assert_eq!(f.shown(1), None);
        assert_eq!(f.released(), 1, "only the ordinary one");
    }

    #[test]
    fn destroyed_buffer_whose_content_is_held_is_shown_as_its_viewport_says() {
        let mut f = Fixture::new();
        f.server.hold_as = Some((6, 4));
        let viewport = f.viewporter.get_viewport(&f.child, &f.queue.handle(), ());
        viewport.set_source(1.0, 1.0, 4.0, 2.0);
        viewport.set_destination(40, 30);
        f.commit_and_destroy(&f.child);
        f.parent.commit();
        f.frame();
        assert_eq!(f.shown(1), Some(((40, 30), true)));
        let source = with_renderer_surface_state(&f.server.surfaces[1], |state| state.view().unwrap().src).unwrap();
        assert_eq!((source.loc.x, source.loc.y, source.size.w, source.size.h), (1.0, 1.0, 4.0, 2.0));
        // A source that is not within the 6x4 pixels would have ended the client.
        f.released();
    }

    #[test]
    fn buffers_that_exist_or_have_nothing_held_get_no_stand_in() {
        let mut f = Fixture::new();
        // Nothing is held: smithay does with the destroyed buffer what it can.
        f.commit_and_destroy(&f.child);
        f.parent.commit();
        f.frame();
        assert_eq!(f.shown(1), Some(((1, 1), false)));

        // Held, but still there when the parent commits.
        f.server.hold_as = Some((6, 4));
        let buffer = f.buffer();
        f.child.attach(Some(&buffer), 0, 0);
        f.child.commit();
        f.parent.commit();
        f.frame();
        assert_eq!(f.shown(1), Some(((1, 1), false)));
        buffer.destroy();
        f.parent.commit();
        f.frame();
        assert_eq!(f.shown(1), Some(((1, 1), false)), "destroyed while it is shown");
        assert_eq!(f.server.stand_ins.len(), 0);

        // Destroyed before the commit of the surface itself, which nobody could hold.
        let late = f.compositor.create_surface(&f.queue.handle(), ());
        let buffer = f.buffer();
        late.attach(Some(&buffer), 0, 0);
        buffer.destroy();
        late.commit();
        f.frame();
        assert_eq!(f.server.stand_ins.len(), 0);
        f.released();
    }

    #[test]
    fn stand_in_goes_with_its_surface() {
        let mut f = Fixture::new();
        f.server.hold_as = Some((6, 4));
        f.commit_and_destroy(&f.child);
        f.parent.commit();
        assert_eq!(f.frame(), 0);
        assert_eq!(f.server.stand_ins.len(), 1);
        f.subsurface.destroy();
        f.child.destroy();
        assert_eq!(f.frame(), 1);
        assert_eq!(f.server.stand_ins.len(), 0);
        f.released();
    }

    #[test]
    fn stand_ins_go_with_the_client() {
        let mut f = Fixture::new();
        f.server.hold_as = Some((6, 4));
        f.commit_and_destroy(&f.child);
        f.parent.commit();
        assert_eq!(f.frame(), 0);
        assert_eq!(f.server.stand_ins.len(), 1);
        f.socket.shutdown(std::net::Shutdown::Both).unwrap();
        assert_eq!(f.frame(), 1);
        assert_eq!(f.server.stand_ins.len(), 0);
    }

    /// For a test with hundreds of stand-ins, each of which has a file descriptor: to be taken
    /// before anything is opened and kept until everything is closed again. These tests run one at
    /// a time, with the limit of open files of the process raised as far as they can use it.
    /// Without enough descriptors there is no stand-in, which would only show as wrong counts.
    fn many_files() -> MutexGuard<'static, ()> {
        /// The most such a test holds is twice `MAX_STAND_INS`; the rest is for the other tests,
        /// which run in the same process.
        const NEEDED: libc::rlim_t = 768;
        const WANTED: libc::rlim_t = 4096;
        static RAISE: Once = Once::new();
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

        let limit = || {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            // SAFETY: the pointer is that of a structure of the right type.
            assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0, "getrlimit failed");
            limit
        };
        RAISE.call_once(|| {
            let mut raised = limit();
            let wanted = WANTED.min(raised.rlim_max);
            // Never lowered: other tests may count on what there was.
            if raised.rlim_cur < wanted {
                raised.rlim_cur = wanted;
                // SAFETY: as above. If it fails, the check below tells.
                unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raised) };
            }
        });
        // A test that failed leaves nothing behind that the next one could trip over.
        let guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let limit = limit();
        assert!(
            limit.rlim_cur >= NEEDED,
            "this test needs a limit of {NEEDED} open files (RLIMIT_NOFILE, `ulimit -n`); it is {}, the hard limit {}",
            limit.rlim_cur,
            limit.rlim_max,
        );
        guard
    }

    /// Every stand-in has a file descriptor.
    #[test]
    fn no_more_stand_ins_are_made_than_there_is_room_for() {
        let _files = many_files();
        let mut f = Fixture::new();
        f.server.hold_as = Some((6, 4));
        let qh = f.queue.handle();
        let mut children = Vec::new();
        for _ in 0..crate::gpu::MAX_STAND_INS + 1 {
            let child = f.compositor.create_surface(&qh, ());
            f.subcompositor.get_subsurface(&child, &f.parent, &qh, ());
            f.commit_and_destroy(&child);
            children.push(child);
            // libwayland-server reads no more at a time than a few of these.
            f.frame();
        }
        f.parent.commit();
        f.frame();
        // smithay knows the size of the buffers of this test by itself, of a driver's it does not.
        let stands_in = |f: &Fixture, surface| f.shown(surface).is_some_and(|(_, stands_in)| stands_in);
        let shown = |f: &Fixture| (2..children.len() + 2).filter(|surface| stands_in(f, *surface)).count();
        assert_eq!(shown(&f), crate::gpu::MAX_STAND_INS, "one is left as it is");
        assert_eq!(f.server.stand_ins.len(), crate::gpu::MAX_STAND_INS);

        // Room again once one of them shows something else.
        children[0].attach(None, 0, 0);
        children[0].commit();
        f.parent.commit();
        f.frame();
        assert_eq!(f.server.stand_ins.len(), crate::gpu::MAX_STAND_INS - 1);
        f.commit_and_destroy(children.last().unwrap());
        f.parent.commit();
        f.frame();
        assert_eq!(shown(&f), crate::gpu::MAX_STAND_INS);
        assert_eq!(f.shown(2), None);
        assert!(stands_in(&f, children.len() + 1));
        f.released();
    }

    /// Adds synchronized subsurfaces to a parent, each with a commit that waits for it and whose
    /// buffer is destroyed.
    fn add_destroyed(f: &mut Fixture, parent: &wl_surface::WlSurface, count: usize) -> Vec<wl_surface::WlSurface> {
        let qh = f.queue.handle();
        let children: Vec<_> = (0..count)
            .map(|_| {
                let child = f.compositor.create_surface(&qh, ());
                f.subcompositor.get_subsurface(&child, parent, &qh, ());
                child
            })
            .collect();
        commit_destroyed(f, &children);
        children
    }

    fn commit_destroyed(f: &mut Fixture, surfaces: &[wl_surface::WlSurface]) {
        for surface in surfaces {
            f.commit_and_destroy(surface);
            // libwayland-server reads no more at a time than a few of these.
            f.frame();
        }
    }

    /// How many surfaces have a stand-in of this size.
    fn stand_ins_of(f: &Fixture, size: (i32, i32)) -> usize {
        (0..f.server.surfaces.len()).filter(|surface| f.shown(*surface) == Some((size, true))).count()
    }

    /// Shows so many stand-ins and has single commits replace all of them.
    fn replace_all_at_once(count: usize) {
        let _files = many_files();
        let mut f = Fixture::new();
        let parent = f.parent.clone();
        f.server.hold_as = Some((6, 4));
        let children = add_destroyed(&mut f, &parent, count);
        parent.commit();
        f.frame();
        assert_eq!(stand_ins_of(&f, (6, 4)), count);

        // More than once, as nothing may add up.
        for size in [(8, 2), (3, 5), (6, 4)] {
            f.server.hold_as = Some(size);
            commit_destroyed(&mut f, &children);
            parent.commit();
            f.frame();
            assert_eq!(stand_ins_of(&f, size), count, "of {count} replaced by {size:?}");
            assert_eq!(f.server.stand_ins.len(), count);
        }
        assert_eq!(f.released(), 0, "the client has heard of nothing");
    }

    /// Those that a commit replaces are still there while the new ones are made.
    #[test]
    fn one_commit_replaces_many_stand_ins() {
        replace_all_at_once(200);
    }

    #[test]
    fn one_commit_replaces_as_many_stand_ins_as_there_can_be() {
        replace_all_at_once(crate::gpu::MAX_STAND_INS);
    }

    /// Only what the commit replaces makes room: neither the surfaces of its tree without new
    /// content do, nor those of another tree, whose commits wait for another parent.
    #[test]
    fn stand_ins_that_stay_make_no_room() {
        const MAX: usize = crate::gpu::MAX_STAND_INS;
        let _files = many_files();
        let mut f = Fixture::new();
        let parent = f.parent.clone();
        let elsewhere = f.compositor.create_surface(&f.queue.handle(), ());
        f.server.hold_as = Some((6, 4));
        let others = add_destroyed(&mut f, &elsewhere, 100);
        elsewhere.commit();
        let children = add_destroyed(&mut f, &parent, MAX - 100);
        parent.commit();
        f.frame();
        assert_eq!(stand_ins_of(&f, (6, 4)), MAX);

        // The first 50 have new content, the next 20 a commit without any. There is no room for
        // 10 more, whatever waits elsewhere.
        f.server.hold_as = Some((8, 2));
        commit_destroyed(&mut f, &others[..30]);
        commit_destroyed(&mut f, &children[..50]);
        for child in &children[50..70] {
            child.commit();
        }
        let more = add_destroyed(&mut f, &parent, 10);
        parent.commit();
        f.frame();
        assert_eq!((stand_ins_of(&f, (6, 4)), stand_ins_of(&f, (8, 2))), (MAX - 50, 50));
        assert_eq!(f.server.stand_ins.len(), MAX);

        // What waited elsewhere takes the place of what was there.
        elsewhere.commit();
        f.frame();
        assert_eq!((stand_ins_of(&f, (6, 4)), stand_ins_of(&f, (8, 2))), (MAX - 80, 80));
        assert_eq!(f.server.stand_ins.len(), MAX);

        // Nor is there more room with every try.
        for _ in 0..3 {
            commit_destroyed(&mut f, &more);
            parent.commit();
            f.frame();
            assert_eq!(f.server.stand_ins.len(), MAX);
        }
        f.released();
    }

    #[test]
    fn stand_ins_replaced_by_buffers_that_exist_or_none_make_room() {
        const MAX: usize = crate::gpu::MAX_STAND_INS;
        let _files = many_files();
        let mut f = Fixture::new();
        let parent = f.parent.clone();
        f.server.hold_as = Some((6, 4));
        let children = add_destroyed(&mut f, &parent, MAX);
        parent.commit();
        f.frame();
        assert_eq!(f.server.stand_ins.len(), MAX);

        // In one commit, 10 get a buffer that exists, 10 none, 10 another destroyed one, and
        // there are 25 more with destroyed ones.
        f.server.hold_as = Some((8, 2));
        let buffer = f.buffer();
        for child in &children[..10] {
            child.attach(Some(&buffer), 0, 0);
            child.commit();
        }
        for child in &children[10..20] {
            child.attach(None, 0, 0);
            child.commit();
        }
        commit_destroyed(&mut f, &children[20..30]);
        add_destroyed(&mut f, &parent, 25);
        parent.commit();
        f.frame();
        assert_eq!((stand_ins_of(&f, (6, 4)), stand_ins_of(&f, (8, 2))), (MAX - 30, 30));
        assert_eq!(f.server.stand_ins.len(), MAX, "there was room for 20 of the 25");
        let surfaces = |range: std::ops::Range<usize>| range.map(|child| f.shown(child + 2)).collect::<Vec<_>>();
        assert_eq!(surfaces(0..10), [Some(((1, 1), false)); 10]);
        assert_eq!(surfaces(10..20), [None; 10]);
        assert_eq!(surfaces(20..30), [Some(((8, 2), true)); 10]);

        // They have no stand-in anymore, so replacing them makes no room.
        for child in &children[..10] {
            child.attach(None, 0, 0);
            child.commit();
        }
        add_destroyed(&mut f, &parent, 10);
        parent.commit();
        f.frame();
        assert_eq!(f.server.stand_ins.len(), MAX);
        f.released();
    }
}
