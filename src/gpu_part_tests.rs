//! Surfaces that show a part of a buffer on the GPU, or one that is turned, from the commit to the
//! texture Slint gets. OpenGL is that of the tests of `crate::gpu_pass`, and like those these pass
//! and say so where there is none. An ordinary texture stands in for that of a dmabuf, as making
//! one of those takes a driver. The surface is one of a client, what it commits is made up here.

use std::fs::File;
use std::num::NonZeroU32;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use smithay::backend::allocator::dmabuf::DmabufFlags;
use smithay::backend::allocator::{Fourcc, Modifier};
use smithay::backend::egl::ffi::egl;
use smithay::backend::renderer::gles::ffi as gl;
use smithay::reexports::wayland_server::protocol::wl_output::Transform as WlTransform;
use smithay::reexports::wayland_server::Display;
use smithay::wayland::compositor::BufferAssignment;
use smithay::wayland::viewporter::ViewportCachedState;

use super::tests::{serve, show, Picture};
use super::*;
use crate::gpu_pass::tests::Context;

const WIDTH: u32 = 8;
const HEIGHT: u32 = 6;
const PIXELS: usize = (WIDTH * HEIGHT) as usize;

/// The pixel at a place in a buffer, which tells that place and the buffer.
fn color(buffer: u8, x: u32, y: u32) -> [u8; 4] {
    [x as u8 * 10, y as u8 * 10, buffer, 255]
}

struct Fixture {
    // Dropped in this order: the importer needs the context.
    state: State,
    context: Context,
    display: Display<State>,
    surface: WlSurface,
    _client: (wayland_client::EventQueue<Picture>, wayland_client::protocol::wl_surface::WlSurface),
}

impl Fixture {
    /// A surface that shows a buffer in shared memory. `None` without OpenGL.
    fn new() -> Option<Self> {
        let context = Context::new()?;
        let mut display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        // SAFETY: the context is current, and these are its functions.
        let importer = unsafe { GpuImporter::new(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
        state.importer = Some(importer.unwrap());

        let (ours, theirs) = UnixStream::pair().unwrap();
        display.handle().insert_client(ours, Arc::new(ClientState::default())).unwrap();
        let client = std::thread::spawn(move || show(theirs));
        let client = serve(&mut display, &mut state, client);
        let surface = state.committed.0[0].clone();
        state.refresh();
        assert_eq!(state.images.len(), 1);
        Some(Self { state, context, display, surface, _client: client })
    }

    /// A buffer on the GPU, with its first row in memory at the bottom if it is `y_inverted`.
    fn buffer(&mut self, number: u8, y_inverted: bool) -> WlBuffer {
        let mut dmabuf =
            Dmabuf::builder((WIDTH as i32, HEIGHT as i32), Fourcc::Argb8888, Modifier::Invalid, DmabufFlags::empty());
        dmabuf.add_plane(File::open("/dev/null").unwrap().into(), 0, 0, WIDTH * 4);
        let (client, handle) = (self.surface.client().unwrap(), self.display.handle());
        let buffer = client.create_resource::<WlBuffer, Dmabuf, State>(&handle, 1, dmabuf.build().unwrap()).unwrap();
        // Or the client, which knows nothing of it, would be told that it is released.
        handle.backend_handle().destroy_object::<State>(&buffer.id()).unwrap();
        let texture = self.texture(number, y_inverted);
        let importer = self.state.importer.as_mut().unwrap();
        importer.add_texture(buffer.id(), texture, (WIDTH, HEIGHT), y_inverted, false);
        buffer
    }

    fn texture(&self, number: u8, y_inverted: bool) -> NonZeroU32 {
        let rows = (0..HEIGHT).map(|y| if y_inverted { HEIGHT - 1 - y } else { y });
        let pixels: Vec<u8> = rows.flat_map(|y| (0..WIDTH).flat_map(move |x| color(number, x, y))).collect();
        self.context.texture(gl::RGBA, (WIDTH, HEIGHT), &pixels)
    }

    /// Commits what `change` says, in the state of the surface and of its viewport.
    fn commit(&mut self, change: impl FnOnce(&mut SurfaceAttributes, &mut ViewportCachedState)) {
        with_states(&self.surface, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let mut viewport = states.cached_state.get::<ViewportCachedState>();
            change(attributes.current(), viewport.current());
        });
        CompositorHandler::commit(&mut self.state, &self.surface.clone());
        self.state.refresh();
    }

    fn attach(&mut self, buffer: &WlBuffer) {
        self.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone())));
    }

    /// Slint renders. In between, all that the surface shows has to exist.
    fn frame(&mut self) {
        self.state.before_rendering();
        self.state.refresh();
        self.check_textures();
        self.state.free_dead_buffers();
        self.state.refresh();
        self.check_textures();
        self.state.needs_redraw = false;
    }

    fn check_textures(&self) {
        for texture in self.copies() {
            assert!(self.exists(texture));
        }
        assert_eq!(self.source().is_some_and(|source| source.drawn.is_some()), !self.copies().is_empty());
    }

    fn exists(&self, texture: NonZeroU32) -> bool {
        // SAFETY: the context is current.
        unsafe { self.context.gl.IsTexture(texture.get()) == gl::TRUE }
    }

    fn importer(&self) -> &GpuImporter {
        self.state.importer.as_ref().unwrap()
    }

    fn source(&self) -> Option<&Source> {
        self.state.images.get(&self.surface.id()).map(|(source, _)| source)
    }

    /// The textures of the surface, the one it shows first.
    fn copies(&self) -> Vec<NonZeroU32> {
        self.importer().copies_of(&self.surface.id())
    }

    /// The surface shows the texture of the buffer itself.
    fn shows_whole(&self, buffer: &WlBuffer) -> bool {
        let image = self.importer().image(&buffer.id()).unwrap();
        self.state.images.get(&self.surface.id()).is_some_and(|(_, shown)| *shown == image)
    }

    /// The surface shows a copy, which has this size and these pixels.
    fn assert_shows(&self, size: (u32, u32), pixel: impl Fn(u32, u32) -> [u8; 4]) {
        let (_, image) = &self.state.images[&self.surface.id()];
        assert_eq!((image.size().width, image.size().height), size);
        let expected: Vec<[u8; 4]> =
            (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y))).map(|(x, y)| pixel(x, y)).collect();
        assert_eq!(self.context.read(self.copies()[0], size).pixels, expected);
    }
}

/// The client of the test of popups: a window of 4x4 pixels with a popup at its corner that it
/// draws nothing in.
mod menu {
    use std::os::fd::{AsFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::net::UnixStream;

    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface};
    use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
    use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
    use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};

    pub struct Menu;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Menu {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<xdg_surface::XdgSurface, ()> for Menu {
        fn event(
            _: &mut Self,
            surface: &xdg_surface::XdgSurface,
            event: xdg_surface::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let xdg_surface::Event::Configure { serial } = event {
                surface.ack_configure(serial);
            }
        }
    }

    delegate_noop!(Menu: ignore wl_compositor::WlCompositor);
    delegate_noop!(Menu: ignore wl_surface::WlSurface);
    delegate_noop!(Menu: ignore wl_shm::WlShm);
    delegate_noop!(Menu: ignore wl_shm_pool::WlShmPool);
    delegate_noop!(Menu: ignore wl_buffer::WlBuffer);
    delegate_noop!(Menu: ignore xdg_wm_base::XdgWmBase);
    delegate_noop!(Menu: ignore xdg_positioner::XdgPositioner);
    delegate_noop!(Menu: ignore xdg_toplevel::XdgToplevel);
    delegate_noop!(Menu: ignore xdg_popup::XdgPopup);

    pub fn show(stream: UnixStream) -> EventQueue<Menu> {
        let connection = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<Menu>(&connection).unwrap();
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=1, ()).unwrap();
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
        let shell: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).unwrap();

        let window = compositor.create_surface(&qh, ());
        let window_role = shell.get_xdg_surface(&window, &qh, ());
        window_role.get_toplevel(&qh, ());
        window.commit();
        queue.roundtrip(&mut Menu).unwrap();
        // SAFETY: plain libc calls on a file descriptor that is owned right away.
        let fd = unsafe {
            let fd = libc::memfd_create(c"test-window".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0, "memfd_create failed");
            assert_eq!(libc::ftruncate(fd, 64), 0, "ftruncate failed");
            OwnedFd::from_raw_fd(fd)
        };
        let pool = shm.create_pool(fd.as_fd(), 64, &qh, ());
        window.attach(Some(&pool.create_buffer(0, 4, 4, 16, wl_shm::Format::Argb8888, &qh, ())), 0, 0);
        window.commit();

        let positioner = shell.create_positioner(&qh, ());
        positioner.set_size(8, 6);
        positioner.set_anchor_rect(0, 0, 1, 1);
        positioner.set_anchor(Anchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        let popup = compositor.create_surface(&qh, ());
        let popup_role = shell.get_xdg_surface(&popup, &qh, ());
        popup_role.get_popup(Some(&window_role), &positioner, &qh, ());
        popup.commit();
        queue.roundtrip(&mut Menu).unwrap();
        // Where the popup is counts from here on.
        popup.commit();
        queue.roundtrip(&mut Menu).unwrap();
        queue
    }
}

/// Its texture is made and gone without a commit of the client, and the pointer may rest there all
/// the while.
#[test]
fn a_resting_pointer_gets_a_popup_that_is_shown_later() {
    let Some(mut f) = Fixture::new() else { return };
    let (ours, theirs) = UnixStream::pair().unwrap();
    f.display.handle().insert_client(ours, Arc::new(ClientState::default())).unwrap();
    let client = std::thread::spawn(move || menu::show(theirs));
    let _client = serve(&mut f.display, &mut f.state, client);
    f.state.refresh();
    let (id, window) = (f.state.toplevels[0].id, f.state.toplevels[0].surface().clone());
    let popup = crate::popup_order::bottom_to_top(&window)[0].0.wl_surface().clone();
    let under_pointer = |f: &Fixture| f.state.seat.get_pointer().unwrap().current_focus();
    f.state.pointer_motion(id, 1.0, 1.0);
    assert_eq!(under_pointer(&f), Some(window.clone()));

    f.surface = popup.clone();
    let buffer = f.buffer(1, false);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        // Which takes a copy, so that it waits for the frame.
        attributes.buffer_transform = WlTransform::_180;
    });
    assert_eq!(f.state.pending_imports, std::slice::from_ref(&popup));
    assert_eq!(under_pointer(&f), Some(window.clone()));
    f.frame();
    assert_eq!(under_pointer(&f), Some(popup));

    f.state.rendering_teardown();
    f.state.refresh();
    assert_eq!(under_pointer(&f), Some(window));
}

fn source(x: f64, y: f64, width: f64, height: f64) -> Option<Rectangle<f64, Logical>> {
    Some(Rectangle::new((x, y).into(), (width, height).into()))
}

#[test]
fn an_ordinary_buffer_is_shown_without_a_copy() {
    let Some(mut f) = Fixture::new() else { return };
    let (first, second) = (f.buffer(1, false), f.buffer(2, false));
    f.attach(&first);
    // Right away, as before there were copies: nothing has to wait for the frame.
    assert!(f.shows_whole(&first) && f.state.pending_imports.is_empty() && f.state.needs_redraw);
    f.frame();
    f.attach(&second);
    f.frame();
    assert!(f.shows_whole(&second));
    // A source that names all of it is none.
    f.commit(|_, viewport| viewport.src = source(0.0, 0.0, 8.0, 6.0));
    f.frame();
    assert!(f.shows_whole(&second));
    // The scale counts without another buffer, as it does with shared memory.
    f.commit(|attributes, viewport| {
        attributes.buffer_scale = 2;
        viewport.src = None;
    });
    f.frame();
    assert!(f.shows_whole(&second));
    let size = with_renderer_surface_state(&f.surface, |state| state.surface_size()).flatten();
    assert_eq!(size, Some((4, 3).into()));
    assert!(!f.importer().has_pass(), "nothing was made for drawing");
    assert_eq!(f.importer().counted(), (0, 2 * PIXELS));
}

#[test]
fn a_part_of_a_buffer_is_shown() {
    let Some(mut f) = Fixture::new() else { return };
    for (number, y_inverted) in [(1, false), (2, true)] {
        let buffer = f.buffer(number, y_inverted);
        // From 1.75 to 5 and 1 to 3.5, of which the last pixel is half within.
        f.commit(|attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            viewport.src = source(1.75, 1.0, 3.25, 2.5);
            viewport.dst = Some((30, 20).into());
        });
        assert_eq!(f.state.pending_imports, [f.surface.clone()], "waits for the frame");
        f.frame();
        f.assert_shows((3, 3), |x, y| color(number, x + 2, y + 1));
    }
}

#[test]
fn a_turned_buffer_is_shown_upright_with_every_transform() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    let (right, bottom) = (WIDTH - 1, HEIGHT - 1);
    // Where the pixel of the surface is in the buffer.
    type Place = fn(u32, u32, u32, u32) -> (u32, u32);
    let transforms: [(WlTransform, (u32, u32), Place); 7] = [
        (WlTransform::_90, (HEIGHT, WIDTH), |x, y, _, bottom| (y, bottom - x)),
        (WlTransform::_180, (WIDTH, HEIGHT), |x, y, right, bottom| (right - x, bottom - y)),
        (WlTransform::_270, (HEIGHT, WIDTH), |x, y, right, _| (right - y, x)),
        (WlTransform::Flipped, (WIDTH, HEIGHT), |x, y, right, _| (right - x, y)),
        (WlTransform::Flipped90, (HEIGHT, WIDTH), |x, y, _, _| (y, x)),
        (WlTransform::Flipped180, (WIDTH, HEIGHT), |x, y, _, bottom| (x, bottom - y)),
        (WlTransform::Flipped270, (HEIGHT, WIDTH), |x, y, right, bottom| (right - y, bottom - x)),
    ];
    f.attach(&buffer);
    for (transform, size, place) in transforms {
        // Without attaching the buffer again, which has to update the picture as well.
        f.commit(|attributes, _| attributes.buffer_transform = transform);
        f.frame();
        f.assert_shows(size, |x, y| {
            let (x, y) = place(x, y, right, bottom);
            color(1, x, y)
        });
    }
    f.commit(|attributes, _| attributes.buffer_transform = WlTransform::Normal);
    f.frame();
    assert!(f.shows_whole(&buffer));
}

#[test]
fn a_part_of_a_turned_and_scaled_buffer_is_shown() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, true);
    f.commit(|attributes, viewport| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_90;
        attributes.buffer_scale = 2;
        // The upright content is 6 by 8 pixels, and this 2 to 6 by 1 to 5 of them.
        viewport.src = source(1.0, 0.5, 2.0, 2.0);
        viewport.dst = Some((2, 2).into());
    });
    f.frame();
    f.assert_shows((4, 4), |x, y| color(1, y + 1, HEIGHT - 1 - (x + 2)));
}

#[test]
fn a_source_that_changes_alone_updates_the_picture() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.attach(&buffer);
    for x in 0..4 {
        f.commit(|_, viewport| {
            viewport.src = source(x.into(), 0.0, 4.0, 6.0);
            viewport.dst = Some((4, 6).into());
        });
        assert!(f.state.needs_redraw);
        f.frame();
        f.assert_shows((4, 6), |column, y| color(1, column + x, y));
    }
}

#[test]
fn a_buffer_that_comes_back_is_drawn_again() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::Flipped180;
    });
    f.frame();
    let before = f.copies();

    // Other content in the same texture, without damage.
    let (number, id) = (9, f.importer().image(&buffer.id()).unwrap());
    let texture = f.texture(number, false);
    f.state.importer.as_mut().unwrap().add_texture(buffer.id(), texture, (WIDTH, HEIGHT), false, false);
    assert!(f.importer().image(&buffer.id()).unwrap() != id);
    f.attach(&buffer);
    f.frame();
    f.assert_shows((WIDTH, HEIGHT), |x, y| color(number, x, HEIGHT - 1 - y));
    assert_ne!(f.copies()[0], before[0], "another texture, or Slint would not notice");

    // Commits without a buffer, like those of a parent, draw nothing and do not wait.
    let before = f.copies();
    f.commit(|_, _| ());
    assert!(f.state.pending_imports.is_empty());
    f.frame();
    assert_eq!(f.copies(), before);
}

#[test]
fn copies_go_when_the_surface_needs_none_anymore() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    let turn = |f: &mut Fixture| {
        f.commit(|attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.buffer_transform = WlTransform::_180;
        });
        f.frame();
        f.attach(&buffer);
        f.frame();
        assert_eq!((f.copies().len(), f.importer().counted()), (2, (2 * PIXELS, PIXELS)));
        f.copies()
    };
    let assert_freed = |f: &mut Fixture, copies: Vec<NonZeroU32>| {
        assert!(copies.iter().all(|copy| f.exists(*copy)), "until there was a frame");
        assert!(f.state.needs_redraw, "which there has to be");
        f.frame();
        assert!(!copies.iter().any(|copy| f.exists(*copy)));
        assert_eq!(f.importer().counted(), (0, PIXELS));
    };

    let copies = turn(&mut f);
    f.commit(|attributes, _| attributes.buffer_transform = WlTransform::Normal);
    assert!(f.shows_whole(&buffer));
    assert_freed(&mut f, copies);

    let copies = turn(&mut f);
    f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    assert!(f.source().is_none());
    assert_freed(&mut f, copies);

    let copies = turn(&mut f);
    let surface = f.surface.clone();
    CompositorHandler::destroyed(&mut f.state, &surface);
    assert_freed(&mut f, copies);
}

#[test]
fn copies_go_with_the_importer() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_180;
    });
    f.frame();
    let copies = f.copies();
    f.state.rendering_teardown();
    assert!(!copies.iter().any(|copy| f.exists(*copy)));
    assert!(f.source().is_none(), "no image has a texture that is gone");
}

/// The picture in shared memory that the surface had at first replaces the copy again.
#[test]
fn copies_go_when_the_surface_gets_shared_memory() {
    let Some(mut f) = Fixture::new() else { return };
    let shm = with_renderer_surface_state(&f.surface, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap();
    let buffer = f.buffer(1, false);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_180;
    });
    f.frame();
    let copies = f.copies();
    assert_eq!(copies.len(), 1);
    f.attach(&shm);
    assert!(f.source().unwrap().shm.is_some());
    f.frame();
    assert!(!f.exists(copies[0]));
    assert_eq!(f.importer().counted(), (0, PIXELS));
}

#[test]
fn a_copy_without_room_is_refused_until_there_is_some() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.state.set_gpu_memory_limit(3 * PIXELS * 4 - 1);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_180;
    });
    f.frame();
    let refused = |f: &Fixture| f.state.refused.get(&f.surface.id()).map(|(_, reason)| *reason);
    assert_eq!(refused(&f), Some(RefusalReason::MemoryLimit));
    assert!(f.source().is_none());
    assert_eq!(f.importer().counted(), (0, PIXELS));
    // Its client destroys the buffer, which is still what the surface shows.
    f.state.buffer_destroyed(&buffer);
    f.frame();
    assert!(!f.state.needs_redraw && f.state.pending_imports.is_empty(), "nothing goes on trying");

    f.state.set_gpu_memory_limit(3 * PIXELS * 4);
    f.state.refresh();
    assert!(f.state.needs_redraw);
    f.frame();
    assert_eq!(refused(&f), None);
    f.assert_shows((WIDTH, HEIGHT), |x, y| color(1, WIDTH - 1 - x, HEIGHT - 1 - y));

    // The buffer goes with the copies once the surface shows something else.
    f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    f.frame();
    assert_eq!(f.importer().counted(), (0, 0));
}

#[test]
fn a_buffer_is_shown_as_it_is_when_it_cannot_be_drawn() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.state.importer.as_mut().unwrap().break_pass();
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_180;
    });
    f.frame();
    assert!(f.shows_whole(&buffer));
    assert!(f.state.refused.is_empty());
    assert_eq!(f.importer().counted(), (0, PIXELS));
}
