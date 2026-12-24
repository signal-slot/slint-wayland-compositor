//! Keeps buffers on the GPU that commits need which are not applied yet.
//!
//! What a synchronized subsurface commits waits until its parent commits. The client may destroy
//! the buffer of such a commit meanwhile, and no surface shows it yet, so there is nothing else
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
    /// Only of commits that wait, and only if something is kept for the buffer.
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
        let waits = is_sync_subsurface(surface);
        with_states(surface, |states| {
            let buffer = match &states.cached_state.get::<SurfaceAttributes>().pending().buffer {
                None => return,
                Some(BufferAssignment::NewBuffer(buffer)) if waits => Some(buffer.id()),
                Some(_) => None,
            };
            let buffer = buffer.and_then(|id| {
                let list = list_for(state, &id)?;
                let buffer = Arc::new(id);
                list.note(surface, &buffer);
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

/// The buffers of commits that wait for the parent of their surface.
#[derive(Default)]
pub struct WaitingBuffers {
    /// By surface, as smithay may keep the commits of one that is destroyed. There are no more
    /// for each than commits can wait, see `crate::limits`, and the last one that ended.
    surfaces: HashMap<ObjectId, (WlSurface, Vec<Weak<ObjectId>>)>,
    /// Those that are destroyed.
    destroyed: Vec<ObjectId>,
}

impl WaitingBuffers {
    /// Notes the buffer of a commit that is going to wait.
    fn note(&mut self, surface: &WlSurface, buffer: &Arc<ObjectId>) {
        let (_, buffers) = self.surfaces.entry(surface.id()).or_insert_with(|| (surface.clone(), Vec::new()));
        // Commits that were applied or replaced are gone.
        buffers.retain(|buffer| buffer.strong_count() > 0);
        buffers.push(Arc::downgrade(buffer));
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
        // Without a parent there is nothing to wait for, be it that the parent is destroyed or
        // that the surface is no subsurface anymore.
        let waiting: HashSet<Arc<ObjectId>> = self
            .surfaces
            .values()
            .filter(|(surface, _)| get_parent(surface).is_some())
            .flat_map(|(_, buffers)| buffers.iter().filter_map(Weak::upgrade))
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

    use smithay::backend::renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state};
    use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
    use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
    use smithay::reexports::wayland_server::{Client, Display};
    use smithay::wayland::buffer::BufferHandler;
    use smithay::wayland::compositor::{CompositorClientState, CompositorHandler, CompositorState};
    use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
    use smithay::{delegate_compositor, delegate_single_pixel_buffer};
    use wayland_client::protocol::{
        wl_buffer, wl_compositor, wl_registry, wl_subcompositor, wl_subsurface, wl_surface,
    };
    use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;

    use super::*;

    /// Does with buffers what `State` does.
    struct Server {
        compositor_state: CompositorState,
        surfaces: Vec<WlSurface>,
        waiting: WaitingBuffers,
        dead: Vec<ObjectId>,
        freed: usize,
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
            track_surface(surface, |server: &mut Self, _| Some(&mut server.waiting));
            self.surfaces.push(surface.clone());
        }

        fn commit(&mut self, surface: &WlSurface) {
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

    delegate_compositor!(Server);
    delegate_single_pixel_buffer!(Server);

    struct App;

    delegate_noop!(App: wl_compositor::WlCompositor);
    delegate_noop!(App: wl_subcompositor::WlSubcompositor);
    delegate_noop!(App: wl_subsurface::WlSubsurface);
    delegate_noop!(App: ignore wl_surface::WlSurface);
    delegate_noop!(App: ignore wl_buffer::WlBuffer);
    delegate_noop!(App: WpSinglePixelBufferManagerV1);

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
        compositor: wl_compositor::WlCompositor,
        pixels: WpSinglePixelBufferManagerV1,
        parent: wl_surface::WlSurface,
        child: wl_surface::WlSurface,
        subsurface: wl_subsurface::WlSubsurface,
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
            };
            SinglePixelBufferState::new::<Server>(&handle);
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
            let parent = compositor.create_surface(&qh, ());
            let child = compositor.create_surface(&qh, ());
            let subsurface = subcompositor.get_subsurface(&child, &parent, &qh, ());
            Self { display, server, socket, connection, queue, compositor, pixels, parent, child, subsurface }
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
                .collect();
            let before = server.dead.len();
            server.dead.retain(|buffer| shown.contains(buffer));
            server.freed += before - server.dead.len();
            server.freed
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
}
