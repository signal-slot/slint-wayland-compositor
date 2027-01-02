//! Surfaces that show a part of a buffer on the GPU, or one that is turned, from the commit to the
//! texture Slint gets. OpenGL is that of the tests of `crate::gpu_pass`, and like those these pass
//! and say so where there is none. An ordinary texture stands in for that of a dmabuf, as making
//! one of those takes a driver. The surface is one of a client, what it commits is made up here.

use std::ffi::CStr;
use std::fs::File;
use std::num::NonZeroU32;
use std::os::unix::net::UnixStream;

use smithay::backend::allocator::dmabuf::DmabufFlags;
use smithay::backend::allocator::{Fourcc, Modifier};
use smithay::backend::egl::ffi::egl;
use smithay::backend::renderer::gles::ffi as gl;
use smithay::reexports::wayland_server::protocol::wl_output::Transform as WlTransform;
use smithay::reexports::wayland_server::Display;
use smithay::wayland::compositor::BufferAssignment;
use smithay::wayland::viewporter::ViewportCachedState;
use wayland_client::globals::{registry_queue_init, GlobalList};
use wayland_client::protocol::{wl_compositor, wl_subcompositor, wl_subsurface, wl_surface};
use wayland_client::{delegate_noop, Connection, EventQueue, Proxy as _};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use super::tests::{serve, show, Picture};
use super::*;
use crate::gpu_pass::tests::{assert_close, Context, Orientation, Part as PartOf, Picture as Pixels, ORIENTATIONS};

/// The same for buffers in NV12.
#[path = "nv12_tests.rs"]
mod nv12_tests;

/// What a video player does with them.
#[path = "nv12_player_tests.rs"]
mod nv12_player_tests;

/// Windows whose buffers cannot be shown, and minimized ones.
#[path = "nv12_unshown_tests.rs"]
mod nv12_unshown_tests;

/// Random buffers, and what clients and the UI do with them.
#[path = "nv12_random_gpu_tests.rs"]
mod nv12_random_gpu_tests;

/// Copies of several surfaces, how Slint can sample them, and what is left when they go.
#[path = "gpu_copy_tests.rs"]
mod gpu_copy_tests;

/// What stays when Slint's rendering ends.
#[path = "teardown_tests.rs"]
mod teardown_tests;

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

impl Drop for Fixture {
    fn drop(&mut self) {
        crate::tear_down(&mut self.display, &mut self.state);
    }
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
        state.insert_test_client(ours, ClientState::default());
        let client = std::thread::spawn(move || show(theirs));
        let client = serve(&mut display, &mut state, client);
        let surface = state.committed.0[0].clone();
        state.refresh();
        assert_eq!(state.images.len(), 1);
        Some(Self { state, context, display, surface, _client: client })
    }

    /// A buffer on the GPU, with its first row in memory at the bottom if it is `y_inverted`.
    fn buffer(&mut self, number: u8, y_inverted: bool) -> WlBuffer {
        let buffer = self.buffer_without_texture();
        self.make_texture(&buffer, number, y_inverted);
        buffer
    }

    /// A buffer on the GPU as it is before Slint renders. If it has no texture by then either, its
    /// import fails.
    fn buffer_without_texture(&self) -> WlBuffer {
        self.buffer_without_texture_of((WIDTH, HEIGHT))
    }

    fn buffer_without_texture_of(&self, (width, height): (u32, u32)) -> WlBuffer {
        let size = (width as i32, height as i32);
        let mut dmabuf = Dmabuf::builder(size, Fourcc::Argb8888, Modifier::Invalid, DmabufFlags::empty());
        dmabuf.add_plane(File::open("/dev/null").unwrap().into(), 0, 0, width * 4);
        self.wl_buffer(dmabuf.build().unwrap())
    }

    /// A buffer on the GPU with this content.
    fn buffer_of(&mut self, content: &Pixels) -> WlBuffer {
        let buffer = self.buffer_without_texture_of(content.size);
        let texture = self.context.texture(gl::RGBA, content.size, content.pixels.as_flattened());
        self.state.importer.as_mut().unwrap().add_texture(buffer.id(), texture, content.size, false, false);
        buffer
    }

    fn wl_buffer(&self, dmabuf: Dmabuf) -> WlBuffer {
        let (client, handle) = (self.surface.client().unwrap(), self.display.handle());
        let buffer = client.create_resource::<WlBuffer, Dmabuf, State>(&handle, 1, dmabuf).unwrap();
        // Or the client, which knows nothing of it, would be told that it is released.
        handle.backend_handle().destroy_object::<State>(&buffer.id()).unwrap();
        buffer
    }

    fn make_texture(&mut self, buffer: &WlBuffer, number: u8, y_inverted: bool) {
        let texture = self.texture(number, y_inverted);
        let importer = self.state.importer.as_mut().unwrap();
        importer.add_texture(buffer.id(), texture, (WIDTH, HEIGHT), y_inverted, false);
    }

    fn texture(&self, number: u8, y_inverted: bool) -> NonZeroU32 {
        let rows = (0..HEIGHT).map(|y| if y_inverted { HEIGHT - 1 - y } else { y });
        let pixels: Vec<u8> = rows.flat_map(|y| (0..WIDTH).flat_map(move |x| color(number, x, y))).collect();
        self.context.texture(gl::RGBA, (WIDTH, HEIGHT), &pixels)
    }

    /// Commits what `change` says, in the state of the surface and of its viewport.
    fn commit(&mut self, change: impl FnOnce(&mut SurfaceAttributes, &mut ViewportCachedState)) {
        self.commit_to(&self.surface.clone(), change);
        self.state.refresh();
    }

    /// The same for any surface, and without telling the UI.
    fn commit_to(
        &mut self,
        surface: &WlSurface,
        change: impl FnOnce(&mut SurfaceAttributes, &mut ViewportCachedState),
    ) {
        with_states(surface, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let mut viewport = states.cached_state.get::<ViewportCachedState>();
            change(attributes.current(), viewport.current());
        });
        CompositorHandler::commit(&mut self.state, surface);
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

    /// The copy the surface shows.
    fn copy(&self) -> Pixels {
        let (_, image) = &self.state.images[&self.surface.id()];
        self.context.read(self.copies()[0], (image.size().width, image.size().height))
    }

    /// The surface shows this part of `content` in a copy of this size, interpolated where that has
    /// other pixels.
    fn assert_shows_part(&self, content: &Pixels, part: PartOf, orientation: Orientation, size: (u32, u32)) {
        assert_same(&self.copy(), content, part, orientation, size);
    }
}

/// `copy` has this size and what is at the same points of a part of `content`.
fn assert_same(copy: &Pixels, content: &Pixels, part: PartOf, orientation: Orientation, size: (u32, u32)) {
    assert_eq!(copy.size, size);
    let places = (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y)));
    for ((x, y), color) in places.zip(&copy.pixels) {
        let fraction = |place: u32, length: u32| (f64::from(place) + 0.5) / f64::from(length);
        let (left, top) = part.point(orientation, fraction(x, size.0), fraction(y, size.1));
        let expected = content.interpolated(left, top, part);
        // OpenGL may interpolate in steps of 1/256, in both directions. The driver of the STM32MP257F-DK
        // (Vivante GCNANOULTRA31_VIP2, OpenGL ES 3.1 V6.4.21.1.1058597) was seen 2.698 off.
        let is_close = color.iter().zip(expected).all(|(color, expected)| (f64::from(*color) - expected).abs() < 2.8);
        assert!(is_close, "pixel {x},{y} of {size:?}: {color:?} instead of {expected:?}");
    }
}

/// Neither symmetric nor smooth, and translucent, with colours up to their alpha as Wayland has them.
fn translucent_picture(size: (u32, u32)) -> Pixels {
    Pixels::new(size, |x, y| {
        let n = x + size.0 * y;
        let alpha = 60 + n * 37 % 196;
        [alpha, n * 101 % (alpha + 1), n * 59 % (alpha + 1), alpha].map(|value| value as u8)
    })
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
    f.state.insert_test_client(ours, ClientState::default());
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
    // Nor is one made because the surface is smaller than its buffer.
    f.commit(|_, viewport| viewport.dst = Some((3, 2).into()));
    f.state.set_output_scale(1.5);
    f.state.refresh();
    f.frame();
    assert!(f.shows_whole(&second));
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
        // A copy for less than that would have fewer pixels.
        viewport.dst = Some((4, 4).into());
    });
    f.frame();
    f.assert_shows((4, 4), |x, y| color(1, y + 1, HEIGHT - 1 - (x + 2)));
}

/// The transforms of the tests below, each with where a point of the copy is in the part.
const TURNS: [(WlTransform, Orientation); 4] = [
    (WlTransform::Normal, ORIENTATIONS[0].2),
    (WlTransform::_90, ORIENTATIONS[1].2),
    (WlTransform::_270, ORIENTATIONS[3].2),
    (WlTransform::Flipped90, ORIENTATIONS[5].2),
];

/// It also has what Slint would take from a copy in full size, which it samples at the middle of each
/// pixel of the output.
#[test]
fn a_reduced_copy_is_as_large_as_it_is_shown() {
    let Some(mut f) = Fixture::new() else { return };
    let content = translucent_picture((100, 60));
    let buffer = f.buffer_of(&content);
    let [normal, turned, turned_back, flipped] = TURNS;
    let whole = PartOf::whole((100, 60));
    // Upright, the turned ones are 60 by 100 pixels, of which this is 5 to 45 by 10 to 70.
    let cropped = source(5.0, 10.0, 40.0, 60.0);
    let part = PartOf::new(10.0, 15.0, 70.0, 55.0);
    for ((transform, orientation), src, part, full, dst) in [
        (normal, source(10.0, 15.0, 60.0, 40.0), part, (60, 40), (28, 19)),
        (turned, None, whole, (60, 100), (28, 47)),
        (turned_back, None, whole, (60, 100), (28, 47)),
        (turned, cropped, part, (40, 60), (19, 28)),
        (flipped, cropped, PartOf::new(10.0, 5.0, 70.0, 45.0), (40, 60), (19, 28)),
        // Hardly smaller, and in one direction only.
        (turned, cropped, part, (40, 60), (39, 59)),
        (turned, cropped, part, (40, 60), (19, 60)),
    ] {
        let mut show = |size: (u32, u32)| {
            f.commit(|attributes, viewport| {
                attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
                attributes.buffer_transform = transform;
                viewport.src = src;
                viewport.dst = Some((size.0 as i32, size.1 as i32).into());
            });
            f.frame();
            f.assert_shows_part(&content, part, orientation, size);
            (f.copy(), f.importer().counted().0)
        };
        // Until the second copy, one of the case before counts.
        show(full);
        let (in_full, counted) = show(full);
        assert_eq!(counted, 2 * (full.0 * full.1) as usize);
        let (reduced, counted_reduced) = show(dst);
        assert_eq!(counted_reduced, counted, "whatever the size");
        assert_same(&reduced, &in_full, PartOf::whole(full), normal.1, dst);
    }
}

#[test]
fn nothing_from_outside_of_the_part_gets_into_a_reduced_copy() {
    let Some(mut f) = Fixture::new() else { return };
    let (inside, outside) = ([0, 180, 0, 200], [255, 0, 255, 255]);
    for (transform, _) in TURNS {
        // The same place in the surface for each, which is another one in the buffer.
        let is_inside = |x: u32, y: u32| match transform {
            WlTransform::Normal => (5..45).contains(&x) && (10..40).contains(&y),
            WlTransform::_90 => (10..40).contains(&x) && (15..55).contains(&y),
            WlTransform::_270 => (60..90).contains(&x) && (5..45).contains(&y),
            _ => (10..40).contains(&x) && (5..45).contains(&y),
        };
        let content = Pixels::new((100, 60), |x, y| if is_inside(x, y) { inside } else { outside });
        let buffer = f.buffer_of(&content);
        for size in [(39, 29), (17, 13), (3, 2), (1, 1), (39, 300)] {
            f.commit(|attributes, viewport| {
                attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
                attributes.buffer_transform = transform;
                viewport.src = source(5.0, 10.0, 40.0, 30.0);
                viewport.dst = Some(size.into());
            });
            f.frame();
            // V3D 4.2 lets a step of 1/256 of the neighbour in, which is one of these colours.
            let copy = f.copy();
            assert_eq!(copy.size, (size.0 as u32, size.1.min(30) as u32));
            for color in copy.pixels {
                let is_inside = color.iter().zip(inside).all(|(color, inside)| color.abs_diff(inside) <= 1);
                assert!(is_inside, "{color:?}, {transform:?}, {size:?}");
            }
        }
    }
}

#[test]
fn an_enlarged_copy_has_the_size_of_the_part() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.commit(|attributes, viewport| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_90;
        // Of 6 by 8 pixels, upright.
        viewport.src = source(2.0, 1.0, 4.0, 5.0);
        viewport.dst = Some((4, 5).into());
    });
    f.frame();
    let copies = f.copies();
    for (size, scale) in [((4, 5), 1.0), ((5, 5), 1.0), ((40, 50), 1.0), ((i32::MAX, i32::MAX), 8.0), ((4, 5), 1.5)] {
        f.commit(|_, viewport| viewport.dst = Some(size.into()));
        f.state.set_output_scale(scale);
        f.state.refresh();
        f.frame();
        f.assert_shows((4, 5), |x, y| color(1, y + 1, HEIGHT - 1 - (x + 2)));
        assert_eq!(f.copies(), copies, "drawn again for nothing");
    }
}

/// As when a window is resized while its client draws nothing new, or moved to another output.
#[test]
fn a_copy_is_drawn_again_for_a_new_size_or_scale_alone() {
    let Some(mut f) = Fixture::new() else { return };
    let content = translucent_picture((100, 60));
    let part = PartOf::new(10.0, 15.0, 70.0, 55.0);
    let (transform, orientation) = TURNS[1];
    for is_destroyed in [false, true] {
        let buffer = f.buffer_of(&content);
        f.state.set_output_scale(1.0);
        f.commit(|attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.buffer_transform = transform;
            viewport.src = source(5.0, 10.0, 40.0, 60.0);
            viewport.dst = Some((19, 28).into());
        });
        f.frame();
        if is_destroyed {
            f.state.buffer_destroyed(&buffer);
            f.frame();
        }
        let counted = f.importer().counted();
        assert_eq!(counted.0, 2 * 40 * 60);
        let mut before = (19, 28);
        let mut check = |f: &mut Fixture, size: (u32, u32)| {
            assert!(f.state.needs_redraw, "a frame has to come");
            f.assert_shows_part(&content, part, orientation, before);
            f.frame();
            f.assert_shows_part(&content, part, orientation, size);
            assert_eq!(f.importer().counted(), counted);
            before = size;
        };
        for size in [(33, 50), (12, 18), (40, 60), (20, 30)] {
            f.commit(|_, viewport| viewport.dst = Some((size.0 as i32, size.1 as i32).into()));
            check(&mut f, size);
        }
        for (scale, size) in [(1.5, (30, 45)), (1.25, (25, 38)), (4.0, (40, 60)), (0.5, (10, 15))] {
            f.state.set_output_scale(scale);
            f.state.refresh();
            check(&mut f, size);
        }
        if !is_destroyed {
            f.state.buffer_destroyed(&buffer);
        }
    }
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

/// Not only a higher limit makes room.
#[test]
fn a_copy_without_room_is_drawn_once_another_buffer_is_gone() {
    let Some(mut f) = Fixture::new() else { return };
    let (buffer, other) = (f.buffer(1, false), f.buffer(2, false));
    f.state.set_gpu_memory_limit(4 * PIXELS * 4 - 1);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_180;
    });
    // What is refused is tried once more before that waits for room.
    f.frame();
    f.frame();
    assert!(f.state.refused.contains_key(&f.surface.id()) && f.state.pending_imports.is_empty());
    f.state.buffer_destroyed(&other);
    f.frame();
    assert_eq!(f.state.pending_imports, [f.surface.clone()], "tried again with the next frame");
    f.frame();
    f.assert_shows((WIDTH, HEIGHT), |x, y| color(1, WIDTH - 1 - x, HEIGHT - 1 - y));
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

/// `glTexParameteri` of OpenGL ES 2.0 as far as swizzles go, which came with 3.0.
unsafe extern "system" fn tex_parameter_without_swizzle(target: u32, name: u32, value: i32) {
    type TexParameteri = unsafe extern "system" fn(u32, u32, i32);
    let real = egl::GetProcAddress(c"glTexParameteri".as_ptr());
    let real = std::mem::transmute::<*const std::ffi::c_void, TexParameteri>(real.cast());
    // Zero is no name of a parameter, so the context says what 2.0 says of one it does not know.
    real(target, if name == gl::TEXTURE_SWIZZLE_A { 0 } else { name }, value);
}

#[test]
fn a_buffer_without_alpha_is_opaque_where_the_swizzle_is_refused() {
    let Some(mut f) = Fixture::new() else { return };
    let functions = gl::Gles2::load_with(|name| {
        if name == "glTexParameteri" {
            return tex_parameter_without_swizzle as *const _;
        }
        let name = std::ffi::CString::new(name).unwrap();
        // SAFETY: EGL is loaded, and the name ends with a NUL byte.
        unsafe { egl::GetProcAddress(name.as_ptr()).cast() }
    });
    f.state.importer.as_mut().unwrap().set_functions(functions);

    // The fourth byte of XRGB8888 is what the client left there.
    let pixels: Vec<u8> =
        (0..HEIGHT).flat_map(|y| (0..WIDTH).flat_map(move |x| [x as u8 * 10, y as u8 * 10, 1, 0])).collect();
    let content = f.context.texture(gl::RGBA, (WIDTH, HEIGHT), &pixels);
    // `EGL_GL_TEXTURE_2D_KHR`, which the bindings leave out.
    let texture_2d = 0x30B1;
    // SAFETY: the display and the context are current, and the texture is complete.
    let (display, egl_image) = unsafe {
        let display = egl::GetCurrentDisplay();
        let attributes = [egl::NONE as i32];
        let content = content.get() as usize as egl::types::EGLClientBuffer;
        let context = egl::GetCurrentContext();
        (display, egl::CreateImageKHR(display, context, texture_2d, content, attributes.as_ptr()))
    };
    assert!(!egl_image.is_null(), "EGL makes no image of a texture");

    let buffer = f.buffer_without_texture();
    let importer = f.state.importer.as_mut().unwrap();
    assert!(importer.add_opaque_image(buffer.id(), egl_image, (WIDTH, HEIGHT)));
    // SAFETY: the context is current.
    assert_eq!(unsafe { f.context.gl.GetError() }, gl::NO_ERROR, "the error of the swizzle is left behind");

    f.attach(&buffer);
    f.frame();
    f.assert_shows((WIDTH, HEIGHT), |x, y| color(1, x, y));

    // Shown in half the size, each pixel is between two by two of the buffer.
    f.commit(|_, viewport| viewport.dst = Some((WIDTH as i32 / 2, HEIGHT as i32 / 2).into()));
    f.frame();
    let copy = f.copy();
    assert_eq!(copy.size, (WIDTH / 2, HEIGHT / 2));
    for (index, color) in (0..).zip(copy.pixels) {
        let (x, y) = (f64::from(index % (WIDTH / 2)), f64::from(index / (WIDTH / 2)));
        assert_close(color, [20.0 * x + 5.0, 20.0 * y + 5.0, 1.0], 1.0, &format!("pixel {index}"));
    }

    // SAFETY: the image is one of this test, and the texture made of it keeps its memory.
    unsafe { egl::DestroyImageKHR(display, egl_image) };
}

/// From what EGL made of a dmabuf to what Slint gets. No dmabuf is needed for this.
#[test]
fn the_image_of_a_dmabuf_tells_its_top_and_whether_its_alpha_counts() {
    use slint::{BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin as Origin};
    let Some(mut f) = Fixture::new() else { return };
    for (format, opaque) in
        [(Fourcc::Argb8888, false), (Fourcc::Xrgb8888, true), (Fourcc::Abgr8888, false), (Fourcc::Xbgr8888, true)]
    {
        for (flags, origin) in [(DmabufFlags::empty(), Origin::TopLeft), (DmabufFlags::Y_INVERT, Origin::BottomLeft)] {
            let mut dmabuf = Dmabuf::builder((WIDTH as i32, HEIGHT as i32), format, Modifier::Invalid, flags);
            dmabuf.add_plane(File::open("/dev/null").unwrap().into(), 0, 0, WIDTH * 4);
            let dmabuf = dmabuf.build().unwrap();
            let buffer = f.wl_buffer(dmabuf.clone());
            // The fourth byte is what V3D's Vulkan leaves there.
            let texture = f.context.texture(gl::RGBA, (WIDTH, HEIGHT), &[50, 60, 70, 0].repeat(PIXELS));
            let image = crate::gpu::DmabufImages::Rgb(nv12_tests::egl_image_of(texture, &f.context.gl));
            f.state.importer.as_mut().unwrap().register_dmabuf(buffer.id(), image, &dmabuf);
            f.attach(&buffer);
            f.frame();

            let texture = (1..1000).filter_map(NonZeroU32::new).find(|texture| f.exists(*texture)).unwrap();
            // SAFETY: nothing draws the image.
            let builder =
                unsafe { BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(texture, [WIDTH, HEIGHT].into()) };
            let mut alpha = 0;
            // SAFETY: the context is current.
            let error = unsafe {
                assert_eq!(f.context.gl.GetError(), gl::NO_ERROR);
                f.context.gl.BindTexture(gl::TEXTURE_2D, texture.get());
                f.context.gl.GetTexParameteriv(gl::TEXTURE_2D, gl::TEXTURE_SWIZZLE_A, &mut alpha);
                let error = f.context.gl.GetError();
                f.context.gl.BindTexture(gl::TEXTURE_2D, 0);
                error
            };
            // OpenGL ES 2.0 does not know the swizzle: a surface without alpha shows a copy there, and only
            // the image of the buffer is that of its texture.
            let shown = if error == gl::INVALID_ENUM {
                if opaque {
                    f.importer().image(&buffer.id()).unwrap()
                } else {
                    f.state.images[&f.surface.id()].1.clone()
                }
            } else {
                assert_eq!(error, gl::NO_ERROR);
                assert_eq!(alpha as u32, if opaque { gl::ONE } else { gl::ALPHA }, "{format:?}");
                f.state.images[&f.surface.id()].1.clone()
            };
            assert!(shown == builder.origin(origin).build(), "{format:?}, {flags:?}");

            f.state.buffer_destroyed(&buffer);
            f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
            f.frame();
            assert!(!f.exists(texture));
        }
    }
}

/// Those of a window that was bound before: in the context of another one, which is current when that
/// is set up, their names are those of something else.
#[test]
fn copies_and_what_draws_them_are_left_alone_in_another_context() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_180;
    });
    f.frame();
    let copies = f.copies();
    // SAFETY: this only asks for the state of the thread.
    let (display, context) = unsafe { (egl::GetCurrentDisplay(), egl::GetCurrentContext()) };

    let other = Context::new().unwrap();
    let theirs: Vec<NonZeroU32> = (0..5).map(|_| other.texture(gl::RGBA, (1, 1), &[0; 4])).collect();
    let (mut buffers, mut framebuffers) = ([0; 5], [0; 5]);
    // SAFETY: the context of these is current. They exist once they were bound.
    unsafe {
        other.gl.GenBuffers(5, buffers.as_mut_ptr());
        other.gl.GenFramebuffers(5, framebuffers.as_mut_ptr());
        buffers.iter().for_each(|buffer| other.gl.BindBuffer(gl::ARRAY_BUFFER, *buffer));
        framebuffers.iter().for_each(|framebuffer| other.gl.BindFramebuffer(gl::FRAMEBUFFER, *framebuffer));
    }
    f.state.rendering_teardown();
    // SAFETY: as above.
    unsafe {
        assert!(theirs.iter().all(|texture| other.gl.IsTexture(texture.get()) == gl::TRUE));
        assert!(buffers.iter().all(|buffer| other.gl.IsBuffer(*buffer) == gl::TRUE));
        assert!(framebuffers.iter().all(|framebuffer| other.gl.IsFramebuffer(*framebuffer) == gl::TRUE));
    }
    drop(other);
    // SAFETY: the context is that of the fixture, which still exists.
    unsafe { assert_eq!(egl::MakeCurrent(display, egl::NO_SURFACE, egl::NO_SURFACE, context), egl::TRUE) };
    assert!(copies.iter().all(|copy| f.exists(*copy)), "they go with their context");
}

/// That of a window that was bound before can end at any time.
#[test]
fn the_end_of_another_context_leaves_the_pictures() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.attach(&buffer);
    f.frame();
    // SAFETY: this only asks for the state of the thread.
    let (display, context) = unsafe { (egl::GetCurrentDisplay(), egl::GetCurrentContext()) };
    let other = Context::new().unwrap();
    f.state.context_ends();
    assert!(f.state.importer.is_some() && f.shows_whole(&buffer));
    drop(other);
    // SAFETY: the context is that of the fixture, which still exists.
    unsafe { assert_eq!(egl::MakeCurrent(display, egl::NO_SURFACE, egl::NO_SURFACE, context), egl::TRUE) };
    f.state.context_ends();
    assert!(f.state.importer.is_none() && f.source().is_none());
}

/// An application sets the limit when it starts, and each window that is bound has an importer of its
/// own.
#[test]
fn the_memory_limit_outlives_the_importer() {
    let Some(mut f) = Fixture::new() else { return };
    f.state.set_gpu_memory_limit(3 * PIXELS * 4 - 1);
    // SAFETY: the context is current, and these are its functions.
    unsafe { f.state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
    let buffer = f.buffer(1, false);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_180;
    });
    f.frame();
    assert_eq!(f.state.refused.get(&f.surface.id()).map(|(_, reason)| *reason), Some(RefusalReason::MemoryLimit));
}

/// Only a frame frees what is kept for a buffer. Slint has to be asked for one when the client destroys
/// the buffer, and again when the surface that still showed it shows something else or goes.
#[test]
fn a_frame_is_asked_for_when_a_destroyed_buffer_can_be_freed() {
    for surface_goes in [false, true] {
        let Some(mut f) = Fixture::new() else { return };
        let buffer = f.buffer(1, false);
        f.attach(&buffer);
        f.frame();
        assert!(!f.state.needs_redraw);
        f.state.buffer_destroyed(&buffer);
        assert!(f.state.needs_redraw, "destroyed");
        f.frame();
        assert!(f.shows_whole(&buffer) && !f.state.needs_redraw);
        if surface_goes {
            CompositorHandler::destroyed(&mut f.state, &f.surface);
        } else {
            f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
        }
        assert!(f.state.needs_redraw, "not shown anymore, the surface goes: {surface_goes}");
    }
}

/// Nothing else tells the UI: the client committed them before.
#[test]
fn a_cursor_and_the_icon_of_a_drag_are_told_with_their_texture() {
    for is_cursor in [true, false] {
        let Some(mut f) = Fixture::new() else { return };
        f.state.has_handler = true;
        if is_cursor {
            f.state.cursor = CursorImageStatus::Surface(f.surface.clone());
        } else {
            f.state.dragging = true;
            f.state.drag_icon = Some((f.surface.clone(), Point::default()));
        }
        let buffer = f.buffer_without_texture();
        f.attach(&buffer);
        f.state.events.clear();
        f.make_texture(&buffer, 1, false);
        f.frame();
        let expected = f.importer().image(&buffer.id()).unwrap();
        let is_told = f.state.events.iter().any(|queued| match &queued.event {
            Event::CursorChanged(Cursor::Image { image, .. }) => is_cursor && *image == expected,
            Event::DragChanged { icon: Some(icon), .. } => !is_cursor && icon.image == expected,
            _ => false,
        });
        assert!(is_told, "is a cursor: {is_cursor}");
    }
}

delegate_noop!(Picture: wl_subcompositor::WlSubcompositor);
delegate_noop!(Picture: wl_subsurface::WlSubsurface);
delegate_noop!(Picture: ignore xdg_wm_base::XdgWmBase);
delegate_noop!(Picture: ignore xdg_surface::XdgSurface);
delegate_noop!(Picture: ignore xdg_toplevel::XdgToplevel);

/// A surface as its client and as the compositor know it.
struct Part {
    client: wl_surface::WlSurface,
    server: WlSurface,
}

/// A window of a client. What it consists of comes from the client, what is in it is made up.
struct Window {
    f: Fixture,
    main: Part,
    globals: GlobalList,
    queue: EventQueue<Picture>,
}

impl Window {
    /// A window that shows a buffer on the GPU. `None` without OpenGL.
    fn new() -> Option<Self> {
        let mut f = Fixture::new()?;
        f.state.has_handler = true;
        let (ours, theirs) = UnixStream::pair().unwrap();
        f.state.insert_test_client(ours, ClientState::default());
        let client = std::thread::spawn(move || {
            let connection = Connection::from_socket(theirs).unwrap();
            let (globals, mut queue) = registry_queue_init::<Picture>(&connection).unwrap();
            let qh = queue.handle();
            let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=1, ()).unwrap();
            let shell: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).unwrap();
            let surface = compositor.create_surface(&qh, ());
            shell.get_xdg_surface(&surface, &qh, ()).get_toplevel(&qh, ());
            surface.commit();
            queue.roundtrip(&mut Picture).unwrap();
            (globals, queue, surface)
        });
        let (globals, queue, client) = serve(&mut f.display, &mut f.state, client);
        let main = Part { client, server: f.state.toplevels[0].surface().clone() };
        let buffer = f.buffer(100, false);
        let mut window = Self { f, main, globals, queue };
        window.put(&window.main.server.clone(), &buffer);
        let views = window.told();
        assert_eq!(views.len(), 1);
        window.assert_shows(&views[0], &window.main.server, &buffer);
        Some(window)
    }

    /// Has the compositor handle what the client asked for, without telling the UI.
    fn dispatch(&mut self) {
        self.queue.flush().unwrap();
        self.f.display.dispatch_clients(&mut self.f.state).unwrap();
    }

    /// A subsurface without content, on top of the others of its parent.
    fn subsurface(&mut self, parent: &wl_surface::WlSurface, x: i32, y: i32) -> Part {
        let qh = self.queue.handle();
        let compositor: wl_compositor::WlCompositor = self.globals.bind(&qh, 1..=1, ()).unwrap();
        let subcompositor: wl_subcompositor::WlSubcompositor = self.globals.bind(&qh, 1..=1, ()).unwrap();
        let client = compositor.create_surface(&qh, ());
        subcompositor.get_subsurface(&client, parent, &qh, ()).set_position(x, y);
        parent.commit();
        if *parent != self.main.client {
            // The parent is synchronized.
            self.main.client.commit();
        }
        self.dispatch();
        let owner = self.main.server.client().unwrap();
        let server = owner.object_from_protocol_id(&self.f.display.handle(), client.id().protocol_id()).unwrap();
        Part { client, server }
    }

    /// Commits a buffer, without telling the UI.
    fn put(&mut self, surface: &WlSurface, buffer: &WlBuffer) {
        self.f.commit_to(surface, |attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        });
    }

    /// Commits the window, which applies what its subsurfaces have committed.
    fn commit(&mut self) {
        self.f.commit_to(&self.main.server.clone(), |_, _| ());
    }

    /// The views in the only update the UI gets, and their surfaces.
    fn told(&mut self) -> Vec<(ObjectId, View)> {
        self.f.state.refresh();
        let mut updates =
            std::mem::take(&mut self.f.state.events).into_iter().filter_map(|queued| match queued.event {
                Event::ToplevelChanged(toplevel) => Some((queued.surfaces, toplevel.views)),
                _ => None,
            });
        let (surfaces, views) = updates.next().expect("nothing was told");
        assert!(updates.next().is_none(), "told more than once");
        assert_eq!(surfaces.len(), views.len());
        surfaces.into_iter().zip(views).collect()
    }

    /// Slint renders. Returns what the UI is told for the frame.
    fn frame(&mut self) -> Vec<(ObjectId, View)> {
        self.f.frame();
        self.told()
    }

    fn assert_shows(&self, (id, view): &(ObjectId, View), surface: &WlSurface, buffer: &WlBuffer) {
        assert_eq!(*id, surface.id());
        assert!(view.image == self.f.importer().image(&buffer.id()).unwrap(), "shows something else");
    }
}

fn assert_waits((id, view): &(ObjectId, View), surface: &WlSurface) {
    assert_eq!(*id, surface.id());
    assert!(view.image == Image::default(), "has an image already");
}

fn surfaces(views: &[(ObjectId, View)]) -> Vec<ObjectId> {
    views.iter().map(|(id, _)| id.clone()).collect()
}

#[test]
fn a_new_view_has_a_row_before_its_texture() {
    let Some(mut w) = Window::new() else { return };
    w.f.state.set_output_scale(1.5);
    let new = w.subsurface(&w.main.client.clone(), 3, 2);
    let first = w.f.buffer_without_texture();
    w.f.commit_to(&new.server, |attributes, viewport| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(first.clone()));
        viewport.dst = Some((5, 4).into());
    });
    w.commit();
    let waiting = w.told();
    assert_eq!(waiting.len(), 2);
    assert_waits(&waiting[1], &new.server);
    let place = |(_, view): &(ObjectId, View)| (view.x, view.y, view.width, view.height);
    assert_eq!(place(&waiting[1]), (3.0, 2.0, 5.0, 4.0));
    assert!(w.f.state.needs_redraw, "a frame has to come");

    w.f.make_texture(&first, 1, false);
    let shown = w.frame();
    w.assert_shows(&shown[1], &new.server, &first);
    // The same rows, so they are set in place, although the size is now that of whole pixels.
    assert_eq!(surfaces(&shown), surfaces(&waiting));
    assert_eq!(place(&shown[1]), (3.0, 2.0, (8.0 / 1.5) as f32, 4.0));
    // Which is also why the commit counts as presented with this frame.
    assert!(shown_in_frame(&surfaces(&waiting), &surfaces(&shown)).contains(&new.server.id()));

    // The next buffer waits as well, with the image of the first still there.
    let second = w.f.buffer_without_texture();
    w.put(&new.server, &second);
    w.commit();
    let views = w.told();
    w.assert_shows(&views[1], &new.server, &first);
    w.f.make_texture(&second, 2, false);
    let views = w.frame();
    w.assert_shows(&views[1], &new.server, &second);
}

#[test]
fn a_view_that_replaces_another_has_its_row_at_once() {
    let Some(mut w) = Window::new() else { return };
    let old = w.subsurface(&w.main.client.clone(), 0, 0);
    let ready = w.f.buffer(1, false);
    w.put(&old.server, &ready);
    w.commit();
    let views = w.told();
    assert_eq!(surfaces(&views), [w.main.server.id(), old.server.id()]);

    old.client.destroy();
    let new = w.subsurface(&w.main.client.clone(), 0, 0);
    let buffer = w.f.buffer_without_texture();
    w.put(&new.server, &buffer);
    w.commit();
    let views = w.told();
    assert_eq!(surfaces(&views), [w.main.server.id(), new.server.id()]);
    assert_waits(&views[1], &new.server);
    w.f.make_texture(&buffer, 2, false);
    let views = w.frame();
    w.assert_shows(&views[1], &new.server, &buffer);
}

#[test]
fn a_view_that_waits_comes_before_its_child_that_is_ready() {
    let Some(mut w) = Window::new() else { return };
    let parent = w.subsurface(&w.main.client.clone(), 0, 0);
    let child = w.subsurface(&parent.client, 1, 1);
    let (ready, buffer) = (w.f.buffer(1, false), w.f.buffer_without_texture());
    w.put(&child.server, &ready);
    w.put(&parent.server, &buffer);
    w.commit();
    let views = w.told();
    let expected = [&w.main, &parent, &child].map(|part| part.server.id());
    assert_eq!(surfaces(&views), expected);
    assert_waits(&views[1], &parent.server);
    w.assert_shows(&views[2], &child.server, &ready);
    w.f.make_texture(&buffer, 2, false);
    let views = w.frame();
    assert_eq!(surfaces(&views), expected);
    w.assert_shows(&views[1], &parent.server, &buffer);
}

#[test]
fn the_row_goes_when_the_import_fails() {
    let Some(mut w) = Window::new() else { return };
    let new = w.subsurface(&w.main.client.clone(), 0, 0);
    let buffer = w.f.buffer_without_texture();
    w.put(&new.server, &buffer);
    w.commit();
    let views = w.told();
    assert_waits(&views[1], &new.server);
    let views = w.frame();
    assert_eq!(surfaces(&views), [w.main.server.id()]);
    // Nor does it come back with whatever else the UI is told.
    w.f.state.mark_all_dirty();
    assert_eq!(surfaces(&w.told()), [w.main.server.id()]);
}

/// Without a window geometry, the window is as large as its surfaces. That is the case from the commit
/// on, and not once with the commit and again with the frame. Only what is there takes the pointer.
#[test]
fn a_window_has_its_size_before_the_texture_of_a_subsurface() {
    let Some(mut w) = Window::new() else { return };
    let (width, height) = (WIDTH as i32, HEIGHT as i32);
    let measure = |w: &Window| {
        let entry = &w.f.state.toplevels[0];
        let (geometry, input) = (entry.window.geometry(), w.f.state.input_area(entry));
        ((geometry.loc.x, geometry.size.w, geometry.size.h), (input.loc.x, input.size.w, input.size.h))
    };
    let id = w.f.state.toplevels[0].id;
    let under_pointer = |w: &mut Window| {
        w.f.state.pointer_motion(id, 1.0, 1.0);
        w.f.state.seat.get_pointer().unwrap().current_focus()
    };
    let new = w.subsurface(&w.main.client.clone(), -3, 0);
    let large = (-3, width + 3, height);
    assert_eq!(measure(&w).0, (0, width, height));

    let buffer = w.f.buffer_without_texture();
    w.put(&new.server, &buffer);
    w.commit();
    assert_waits(&w.told()[1], &new.server);
    assert_eq!(measure(&w), (large, (0, width + 3, height)));
    assert_eq!(under_pointer(&mut w), None, "of what is not there yet");
    w.f.make_texture(&buffer, 1, false);
    w.frame();
    assert_eq!(measure(&w), (large, (0, width + 3, height)));
    assert_eq!(under_pointer(&mut w), Some(new.server.clone()));

    // The next buffer waits with the image of the first still there.
    let without_texture = w.f.buffer_without_texture();
    w.put(&new.server, &without_texture);
    w.commit();
    w.told();
    assert_eq!(measure(&w).0, large);
    // It cannot be imported, and so there is nothing left.
    w.frame();
    assert_eq!(measure(&w).0, (0, width, height));
    assert_eq!(under_pointer(&mut w), Some(w.main.server.clone()));
}

/// With a window geometry a subsurface outside of it adds to the input area once it is shown.
#[test]
fn a_border_takes_input_with_its_texture() {
    let Some(mut w) = Window::new() else { return };
    let (width, height) = (WIDTH as i32, HEIGHT as i32);
    let main = w.main.server.clone();
    with_states(&main, |states| {
        // Applied with the commits below.
        states.cached_state.get::<SurfaceCachedState>().pending().geometry =
            Some(Rectangle::from_size((width, height).into()));
    });
    let measure = |w: &Window| {
        let entry = &w.f.state.toplevels[0];
        (entry.window.geometry(), w.f.state.input_area(entry))
    };
    let window = Rectangle::from_size((width, height).into());
    let border = w.subsurface(&w.main.client.clone(), -3, 0);
    let buffer = w.f.buffer_without_texture();
    w.put(&border.server, &buffer);
    w.commit();
    w.told();
    assert_eq!(measure(&w), (window, window));
    w.f.make_texture(&buffer, 1, false);
    w.frame();
    assert_eq!(measure(&w), (window, Rectangle::new((-3, 0).into(), (width + 3, height).into())));
}

/// The next buffer of a subsurface may well be refused like the one before, so it does not make the
/// window larger until its texture is there: neither with the commit nor while it waits.
#[test]
fn a_refused_subsurface_counts_once_its_texture_is_there() {
    let Some(mut w) = Window::new() else { return };
    let (width, height) = (WIDTH as i32, HEIGHT as i32);
    let size = |w: &Window| w.f.state.toplevels[0].window.geometry().size;
    let shm = with_renderer_surface_state(&w.f.surface, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap();
    w.f.state.set_shm_memory_limit(0);
    let new = w.subsurface(&w.main.client.clone(), 3, 0);
    w.put(&new.server, &shm);
    w.commit();
    w.told();
    assert!(w.f.state.refused.contains_key(&new.server.id()));
    assert_eq!(size(&w), (width, height).into());

    let buffer = w.f.buffer_without_texture();
    w.put(&new.server, &buffer);
    w.commit();
    assert_eq!(size(&w), (width, height).into(), "with the commit");
    w.f.state.refresh();
    assert!(w.f.state.pending_imports.contains(&new.server));
    assert_eq!(size(&w), (width, height).into(), "while it waits");
    w.f.state.events.clear();
    w.f.make_texture(&buffer, 1, false);
    w.frame();
    assert_eq!(size(&w), (width + 3, height).into());
}

/// Nothing that is on the GPU is shown anymore once Slint has stopped to render, and no client commits
/// anything for that.
#[test]
fn a_window_is_measured_again_when_its_textures_go() {
    let Some(mut w) = Window::new() else { return };
    let (width, height) = (WIDTH as i32, HEIGHT as i32);
    let new = w.subsurface(&w.main.client.clone(), 3, 0);
    let buffer = w.f.buffer(1, false);
    w.put(&new.server, &buffer);
    w.commit();
    w.told();
    assert_eq!(w.f.state.toplevels[0].window.geometry().size, (width + 3, height).into());
    w.f.state.rendering_teardown();
    assert_eq!(w.f.state.toplevels[0].window.geometry().size, (width, height).into());
}

/// It does not wait for a texture anymore then, and must not keep an empty row until a frame.
/// smithay applies no commit of a surface that was taken out of its window, so its client could not
/// have the copies freed.
#[test]
fn copies_go_when_a_surface_is_taken_out_of_its_window() {
    let Some(mut w) = Window::new() else { return };
    let outer = w.subsurface(&w.main.client.clone(), 0, 0);
    let inner = w.subsurface(&outer.client, 1, 1);
    let (whole, turned) = (w.f.buffer(1, false), w.f.buffer(2, false));
    let put_turned = |w: &mut Window| {
        w.f.commit_to(&inner.server, |attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(turned.clone()));
            attributes.buffer_transform = WlTransform::_180;
        });
    };
    w.put(&outer.server, &whole);
    put_turned(&mut w);
    w.commit();
    assert_eq!(w.frame().len(), 3);
    assert_eq!(w.f.importer().counted().0, 2 * PIXELS);

    outer.client.destroy();
    w.dispatch();
    // What is to be drawn into a copy with the next frame gets none.
    w.f.state.pending_imports.push(inner.server.clone());
    assert_eq!(surfaces(&w.told()), [w.main.server.id()]);
    w.f.frame();
    assert_eq!(w.f.importer().counted().0, 0);

    // It has kept its buffer, and shows that again in another place.
    let qh = w.queue.handle();
    let subcompositor: wl_subcompositor::WlSubcompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
    subcompositor.get_subsurface(&inner.client, &w.main.client, &qh, ());
    w.main.client.commit();
    w.dispatch();
    // The commit was one of the client, which knows nothing of the transform.
    w.f.commit_to(&inner.server, |attributes, _| attributes.buffer_transform = WlTransform::_180);
    w.commit();
    let views = w.frame();
    assert_eq!(surfaces(&views), [w.main.server.id(), inner.server.id()]);
    assert!(views[1].1.image != Image::default(), "shows nothing");
    assert_eq!(w.f.importer().counted().0, 2 * PIXELS);
}

/// A buffer that is shown without a copy goes from the views as well, but not its texture, which the UI
/// may still have, also if the client destroys the buffer. The surface is shown again where its new
/// parent has it once that has committed, and not when something else changes in the window.
#[test]
fn a_texture_waits_for_the_commit_of_a_new_parent() {
    for destroyed in [false, true] {
        let Some(mut w) = Window::new() else { return };
        let (main, qh) = (w.main.client.clone(), w.queue.handle());
        let (parent, outer) = (w.subsurface(&main, 0, 0), w.subsurface(&main, 5, 0));
        let moved = w.subsurface(&outer.client, 0, 0);
        let whole = w.f.buffer(3, false);
        for (surface, buffer) in [(&parent, w.f.buffer(1, false)), (&outer, w.f.buffer(2, false))] {
            w.put(&surface.server, &buffer);
        }
        w.put(&moved.server, &whole);
        w.commit();
        assert_eq!(w.frame().len(), 4);
        let size = |w: &Window| w.f.state.toplevels[0].window.geometry().size.w;
        assert_eq!(size(&w), WIDTH as i32 + 5);

        // It has no parent anymore, and gets another one.
        outer.client.destroy();
        let subcompositor: wl_subcompositor::WlSubcompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
        subcompositor.get_subsurface(&moved.client, &parent.client, &qh, ()).set_position(2, 0);
        parent.client.commit();
        w.dispatch();
        if destroyed {
            w.f.state.buffer_destroyed(&whole);
        }
        let texture = w.f.importer().image(&whole.id()).unwrap();
        w.f.state.mark_all_dirty();
        for _ in 0..2 {
            assert_eq!(surfaces(&w.frame()), [w.main.server.id(), parent.server.id()], "destroyed: {destroyed}");
            assert_eq!(size(&w), WIDTH as i32);
            assert!(w.f.importer().image(&whole.id()).is_some_and(|image| image == texture), "the texture is gone");
            w.f.state.mark_all_dirty();
        }

        main.commit();
        w.dispatch();
        let views = w.frame();
        assert_eq!(surfaces(&views), [w.main.server.id(), parent.server.id(), moved.server.id()]);
        w.assert_shows(&views[2], &moved.server, &whole);
        assert_eq!((views[2].1.x, size(&w)), (2.0, WIDTH as i32 + 2));
    }
}

/// Its parent does not know a new subsurface yet, whose client destroys the buffer meanwhile. Of a
/// driver's own buffer nothing could be had again.
#[test]
fn a_texture_waits_for_the_first_commit_of_a_parent() {
    let Some(mut w) = Window::new() else { return };
    let (main, qh) = (w.main.client.clone(), w.queue.handle());
    let compositor: wl_compositor::WlCompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
    let subcompositor: wl_subcompositor::WlSubcompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
    let client = compositor.create_surface(&qh, ());
    let role = subcompositor.get_subsurface(&client, &main, &qh, ());
    role.set_position(3, 0);
    role.set_desync();
    w.dispatch();
    let owner = w.main.server.client().unwrap();
    let new: WlSurface = owner.object_from_protocol_id(&w.f.display.handle(), client.id().protocol_id()).unwrap();
    let buffer = w.f.buffer(1, false);
    w.put(&new, &buffer);
    assert_eq!(surfaces(&w.told()), [w.main.server.id()]);
    w.f.state.buffer_destroyed(&buffer);
    for _ in 0..2 {
        w.f.state.mark_all_dirty();
        assert_eq!(surfaces(&w.frame()), [w.main.server.id()]);
    }

    main.commit();
    w.dispatch();
    let views = w.frame();
    assert_eq!(surfaces(&views), [w.main.server.id(), new.id()]);
    w.assert_shows(&views[1], &new, &buffer);
}

/// A surface without a role has a picture already, of a buffer that is shown as it is or drawn into a
/// copy, when it becomes a subsurface. The picture goes until the parent commits, but not the texture.
#[test]
fn a_picture_from_before_the_role_waits_for_the_parent() {
    for turned in [false, true] {
        let Some(mut w) = Window::new() else { return };
        let (main, qh) = (w.main.client.clone(), w.queue.handle());
        let compositor: wl_compositor::WlCompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
        let subcompositor: wl_subcompositor::WlSubcompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
        let client = compositor.create_surface(&qh, ());
        w.dispatch();
        let owner = w.main.server.client().unwrap();
        let new: WlSurface = owner.object_from_protocol_id(&w.f.display.handle(), client.id().protocol_id()).unwrap();
        let buffer = w.f.buffer(1, false);
        w.f.commit_to(&new, |attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.buffer_transform = if turned { WlTransform::_180 } else { WlTransform::Normal };
        });
        w.f.frame();
        assert!(w.f.state.images.contains_key(&new.id()), "turned: {turned}");
        let copies = if turned { 2 * PIXELS } else { 0 };
        assert_eq!(w.f.importer().counted().0, copies);
        let texture = w.f.importer().image(&buffer.id()).unwrap();

        let role = subcompositor.get_subsurface(&client, &main, &qh, ());
        role.set_position(3, 0);
        // The commit of the parent would otherwise bring what the client knows, which is no transform.
        role.set_desync();
        w.dispatch();
        w.f.state.buffer_destroyed(&buffer);
        for _ in 0..2 {
            assert!(!w.f.state.images.contains_key(&new.id()), "turned: {turned}");
            w.f.state.mark_all_dirty();
            assert_eq!(surfaces(&w.frame()), [w.main.server.id()], "turned: {turned}");
            assert_eq!(w.f.importer().counted().0, 0);
            assert!(w.f.importer().image(&buffer.id()).is_some_and(|image| image == texture), "the texture is gone");
        }

        main.commit();
        w.dispatch();
        let views = w.frame();
        assert_eq!(surfaces(&views), [w.main.server.id(), new.id()], "turned: {turned}");
        assert_eq!(w.f.importer().counted().0, copies);
        if !turned {
            w.assert_shows(&views[1], &new, &buffer);
        }
    }
}

#[test]
fn the_row_goes_when_shared_memory_is_refused_instead() {
    let Some(mut w) = Window::new() else { return };
    let shm = with_renderer_surface_state(&w.f.surface, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap();
    w.f.state.set_shm_memory_limit(0);
    let new = w.subsurface(&w.main.client.clone(), 0, 0);
    let buffer = w.f.buffer_without_texture();
    w.put(&new.server, &buffer);
    w.commit();
    let views = w.told();
    assert_waits(&views[1], &new.server);
    w.put(&new.server, &shm);
    w.commit();
    assert_eq!(surfaces(&w.told()), [w.main.server.id()]);
    assert!(w.f.state.refused.contains_key(&new.server.id()));
}

/// Without its main surface, a window is not announced.
#[test]
fn a_window_is_announced_with_its_first_image() {
    let Some(mut w) = Window::new() else { return };
    let main = w.main.server.clone();
    w.f.commit_to(&main, |attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    w.f.state.refresh();
    let events = std::mem::take(&mut w.f.state.events);
    assert!(events.iter().any(|queued| matches!(queued.event, Event::ToplevelRemoved(_))));
    let buffer = w.f.buffer_without_texture();
    w.put(&main, &buffer);
    w.f.state.refresh();
    assert!(w.f.state.pending_imports.contains(&main));
    assert!(w.f.state.events.is_empty(), "announced without an image");
    w.f.make_texture(&buffer, 1, false);
    let views = w.frame();
    w.assert_shows(&views[0], &main, &buffer);
}

/// Mesa before 26.2.4 forgets the device of a display that is asked for again, as by every window
/// Slint creates. The display is the same for all tests and they ask for it at any time, so this runs
/// in a process of its own.
#[test]
fn the_device_is_known_after_somebody_asked_for_the_display_again() {
    const ALONE: &str = "TEST_DEVICE_ALONE";
    if std::env::var_os(ALONE).is_none() {
        let name = std::thread::current().name().expect("the name of the test").to_string();
        let mut test = std::process::Command::new(std::env::current_exe().unwrap());
        assert!(test.args([&name, "--exact", "--nocapture"]).env(ALONE, "1").status().unwrap().success());
        return;
    }
    let Some(f) = Fixture::new() else { return };
    let device = || f.importer().device().map(|device| device.get_device_handle());
    let before = device();
    if before.is_none() {
        // The driver of the STM32MP257F-DK names none. Mesa names one for a display that nobody has asked
        // for again.
        // SAFETY: the context is current, and the string stays.
        let version = unsafe { CStr::from_ptr(f.context.gl.GetString(gl::VERSION).cast()) };
        assert!(!version.to_string_lossy().contains("Mesa"), "EGL does not name the device");
        eprintln!("SKIPPED, EGL names no device");
        return;
    }
    // SAFETY: this asks for the display the context was made with.
    let display =
        unsafe { egl::GetPlatformDisplayEXT(egl::PLATFORM_SURFACELESS_MESA, std::ptr::null_mut(), std::ptr::null()) };
    // SAFETY: this only asks.
    assert_eq!(display, unsafe { egl::GetCurrentDisplay() });
    assert_eq!(device(), before);
}
