//! What the tests of `gpu_part_tests` leave open about the copies of cropped, turned and NV12 buffers:
//! how Slint can sample them, several surfaces with copies at once, and what is left when they go. As there,
//! an ordinary texture stands in for that of a dmabuf.

use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;

use super::*;

delegate_noop!(Picture: ignore wayland_client::protocol::wl_callback::WlCallback);

const SIZE: (u32, u32) = (WIDTH, HEIGHT);

impl Fixture {
    fn turn(&mut self, buffer: &WlBuffer) {
        self.commit(|attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.buffer_transform = WlTransform::_180;
        });
    }

    /// How many programs, shaders, buffers, framebuffers, vertex arrays and textures the context has.
    /// Names are given out from 1 on.
    fn count_objects(&self) -> [usize; 6] {
        let gl = &self.context.gl;
        let count = |exists: &dyn Fn(u32) -> bool| (1..200).filter(|name| exists(*name)).count();
        // SAFETY: the context is current, and any name may be asked for.
        unsafe {
            let counts = [
                count(&|name| gl.IsProgram(name) == gl::TRUE),
                count(&|name| gl.IsShader(name) == gl::TRUE),
                count(&|name| gl.IsBuffer(name) == gl::TRUE),
                count(&|name| gl.IsFramebuffer(name) == gl::TRUE),
                // OpenGL ES 2.0 has none.
                count(&|name| gl.IsVertexArray.is_loaded() && gl.IsVertexArray(name) == gl::TRUE),
                count(&|name| gl.IsTexture(name) == gl::TRUE),
            ];
            while gl.GetError() != gl::NO_ERROR {}
            counts
        }
    }
}

impl Window {
    /// Commits a buffer that is turned by 180 degrees, for a surface of this size.
    fn put_turned(&mut self, surface: &WlSurface, buffer: &WlBuffer, size: (i32, i32)) {
        self.f.commit_to(surface, |attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.buffer_transform = WlTransform::_180;
            viewport.dst = Some(size.into());
        });
    }

    /// Commits the buffer the surface has once more, as it is. That needs no copy.
    fn put_upright(&mut self, surface: &WlSurface, buffer: &WlBuffer) {
        self.f.commit_to(surface, |attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.buffer_transform = WlTransform::Normal;
        });
    }

    fn copies(&self, surface: &WlSurface) -> Vec<NonZeroU32> {
        self.f.importer().copies_of(&surface.id())
    }

    /// The surface shows a buffer of [`Fixture::buffer`] in a copy that has its size, turned by 180 degrees.
    fn assert_shows_turned(&self, surface: &WlSurface, number: u8) {
        let (_, image) = &self.f.state.images[&surface.id()];
        assert_eq!((image.size().width, image.size().height), SIZE);
        let copy = self.f.context.read(self.copies(surface)[0], SIZE);
        assert!(copy == Pixels::new(SIZE, |x, y| color(number, WIDTH - 1 - x, HEIGHT - 1 - y)));
    }
}

/// Slint samples the copy with the parameters it has. Those OpenGL gives a new texture ask for mipmaps,
/// without which it is black, and repeat it, which lets the opposite edge in.
#[test]
fn a_copy_can_be_sampled_at_any_size() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    for _ in 0..2 {
        f.turn(&buffer);
        f.frame();
    }
    assert_eq!(f.copies().len(), 2);
    for copy in f.copies() {
        for (name, expected) in [
            (gl::TEXTURE_MIN_FILTER, gl::LINEAR),
            (gl::TEXTURE_MAG_FILTER, gl::LINEAR),
            (gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE),
            (gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE),
        ] {
            let mut value = 0;
            // SAFETY: the context is current, and these have one value.
            unsafe {
                f.context.gl.BindTexture(gl::TEXTURE_2D, copy.get());
                f.context.gl.GetTexParameteriv(gl::TEXTURE_2D, name, &mut value);
                f.context.gl.BindTexture(gl::TEXTURE_2D, 0);
            }
            assert_eq!(value as u32, expected, "parameter {name:#x}");
        }
    }
}

/// A window can be bound to another one any number of times while the context goes on.
#[test]
fn what_draws_the_copies_goes_with_the_importer() {
    let Some(mut f) = Fixture::new() else { return };
    let before = f.count_objects();
    let (rgb, nv12) = (f.buffer(1, false), f.nv12(SIZE, 1));
    for buffer in [&rgb, &nv12] {
        f.turn(buffer);
        f.frame();
    }
    let [programs, _, buffers, framebuffers, ..] = f.count_objects();
    assert!(programs >= before[0] + 3 && buffers > before[2] && framebuffers > before[3], "nothing to be freed");
    f.state.rendering_teardown();
    assert_eq!(f.count_objects(), before, "programs, shaders, buffers, framebuffers, vertex arrays, textures");
}

type GetObject = unsafe extern "system" fn(u32, u32, *mut i32);

unsafe fn real_function(name: &std::ffi::CStr) -> GetObject {
    std::mem::transmute::<*const std::ffi::c_void, GetObject>(egl::GetProcAddress(name.as_ptr()).cast())
}

/// `glGetShaderiv` of a driver that does not take the fragment shaders.
unsafe extern "system" fn fragment_shaders_fail(shader: u32, name: u32, value: *mut i32) {
    let real = real_function(c"glGetShaderiv");
    let mut kind = 0;
    real(shader, gl::SHADER_TYPE, &mut kind);
    real(shader, name, value);
    if name == gl::COMPILE_STATUS && kind as u32 == gl::FRAGMENT_SHADER {
        *value = 0;
    }
}

/// `glGetProgramiv` of a driver that takes the shaders and cannot link them.
unsafe extern "system" fn linking_fails(program: u32, name: u32, value: *mut i32) {
    real_function(c"glGetProgramiv")(program, name, value);
    if name == gl::LINK_STATUS {
        *value = 0;
    }
}

/// The buffer is shown whole then, and nothing of what was to draw it is left, not even until rendering
/// ends.
#[test]
fn shaders_the_driver_does_not_take_are_freed() {
    for (broken, replacement) in
        [("glGetShaderiv", fragment_shaders_fail as GetObject), ("glGetProgramiv", linking_fails as GetObject)]
    {
        let Some(mut f) = Fixture::new() else { return };
        let functions = gl::Gles2::load_with(|name| {
            if name == broken {
                return replacement as *const _;
            }
            let name = std::ffi::CString::new(name).unwrap();
            // SAFETY: EGL is loaded, and the name ends with a NUL byte.
            unsafe { egl::GetProcAddress(name.as_ptr()).cast() }
        });
        f.state.importer.as_mut().unwrap().set_functions(functions);
        let buffer = f.buffer(1, false);
        let before = f.count_objects();
        f.turn(&buffer);
        f.frame();
        assert!(f.importer().has_pass() && f.shows_whole(&buffer), "{broken} was not asked");
        assert_eq!(f.count_objects(), before, "{broken}");
    }
}

/// Slint may have left the copy bound that it showed before. To OpenGL, binding the name of a deleted
/// texture again makes a new one, which nobody would delete.
#[test]
fn a_replaced_copy_does_not_stay_bound() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    for _ in 0..2 {
        f.turn(&buffer);
        f.frame();
    }
    // The next copy has another size, so this one is replaced.
    let replaced = f.copies()[1];
    f.commit(|_, viewport| viewport.dst = Some((4, 3).into()));
    let mut bound = 0;
    // SAFETY: the context is current, and the texture exists until the frame.
    unsafe {
        f.context.gl.BindTexture(gl::TEXTURE_2D, replaced.get());
        f.state.before_rendering();
        f.context.gl.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut bound);
    }
    assert_eq!(bound, 0);
}

/// Those that no surface needs anymore are to go after the next frame, which does not come.
#[test]
fn copies_that_wait_for_a_frame_to_go_go_with_the_importer() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    for _ in 0..2 {
        f.turn(&buffer);
        f.frame();
    }
    let copies = f.copies();
    f.commit(|attributes, _| attributes.buffer_transform = WlTransform::Normal);
    assert!(f.copies().is_empty() && copies.len() == 2 && copies.iter().all(|copy| f.exists(*copy)));
    f.state.rendering_teardown();
    assert!(!copies.iter().any(|copy| f.exists(*copy)));
}

/// Otherwise the second surface would be missing from a frame.
#[test]
fn copies_that_go_leave_their_room_to_those_of_the_same_frame() {
    let Some(mut w) = Window::new() else { return };
    let [first, second] = [0, 1].map(|x| w.subsurface(&w.main.client.clone(), x, 0));
    let buffer = w.f.buffer(1, false);
    let size = (WIDTH as i32, HEIGHT as i32);
    let held = w.f.importer().counted().1;
    // For the copies of one of them.
    w.f.state.set_gpu_memory_limit((held + 2 * PIXELS) * 4);
    w.put_turned(&first.server, &buffer, size);
    w.commit();
    w.f.frame();
    w.assert_shows_turned(&first.server, 1);

    w.put_upright(&first.server, &buffer);
    w.put_turned(&second.server, &buffer, size);
    w.commit();
    w.f.state.refresh();
    w.f.state.before_rendering();
    assert!(w.f.state.refused.is_empty(), "there was room");
    w.assert_shows_turned(&second.server, 1);
    w.f.frame();
    assert_eq!(w.f.importer().counted(), (2 * PIXELS, held));
}

/// Nothing else makes room here: no buffer goes, and the limit stays. The surfaces have no parent in
/// common, whose commit would have both looked at again.
#[test]
fn a_copy_without_room_is_drawn_once_those_of_another_surface_are_gone() {
    let Some(mut w) = Window::new() else { return };
    let (first, second) = (w.main.server.clone(), w.f.surface.clone());
    let buffer = w.f.buffer(1, false);
    let held = w.f.importer().counted().1;
    w.f.state.set_gpu_memory_limit((held + 2 * PIXELS) * 4);
    w.put_turned(&first, &buffer, (WIDTH as i32, HEIGHT as i32));
    w.f.frame();
    w.f.turn(&buffer);
    // What is refused is tried once more before that waits for room.
    w.f.frame();
    w.f.frame();
    assert!(w.f.state.refused.contains_key(&second.id()) && w.f.state.pending_imports.is_empty());

    w.put_upright(&first, &buffer);
    w.f.state.refresh();
    assert!(w.f.state.needs_redraw && w.f.state.pending_imports.is_empty());
    w.f.frame();
    assert_eq!(w.f.state.pending_imports, std::slice::from_ref(&second), "tried again with the next frame");
    w.f.frame();
    assert!(w.f.state.refused.is_empty());
    w.assert_shows_turned(&second, 1);
}

/// Its image is neither one of a buffer on the GPU nor one of shared memory.
#[test]
fn copies_go_when_the_surface_gets_a_single_pixel() {
    let Some(mut w) = Window::new() else { return };
    let part = w.subsurface(&w.main.client.clone(), 0, 0);
    let buffer = w.f.buffer(1, false);
    for _ in 0..2 {
        w.put_turned(&part.server, &buffer, (WIDTH as i32, HEIGHT as i32));
        w.commit();
        w.f.frame();
    }
    let copies = w.copies(&part.server);
    assert_eq!((copies.len(), w.f.importer().counted().0), (2, 2 * PIXELS));

    let qh = w.queue.handle();
    let pixels: WpSinglePixelBufferManagerV1 = w.globals.bind(&qh, 1..=1, ()).unwrap();
    part.client.attach(Some(&pixels.create_u32_rgba_buffer(0, 0, 0, u32::MAX, &qh, ())), 0, 0);
    part.client.commit();
    w.main.client.commit();
    w.dispatch();
    w.f.state.refresh();
    let (source, _) = &w.f.state.images[&part.server.id()];
    assert!(source.gpu.is_none() && source.shm.is_none(), "shows something else");
    assert!(w.f.state.needs_redraw, "only a frame frees them");
    w.f.frame();
    assert!(!copies.iter().any(|copy| w.f.exists(*copy)));
    assert_eq!(w.f.importer().counted().0, 0);
}

/// Slint would go on rendering for as long as clients commit, though nothing changes.
#[test]
fn a_surface_without_copies_asks_for_no_frame_to_free_them() {
    let Some(mut f) = Fixture::new() else { return };
    f.frame();
    // In shared memory.
    f.commit(|_, _| ());
    assert!(!f.state.needs_redraw);
    // Without content, and with copies that are gone already.
    let buffer = f.buffer(1, false);
    f.turn(&buffer);
    f.frame();
    f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    assert!(f.state.needs_redraw);
    f.frame();
    f.commit(|_, _| ());
    assert!(!f.state.needs_redraw);
}

impl Window {
    /// Has the client of a surface commit a buffer, without damage. The surface shows all of it from then
    /// on, or a part that is turned. A subsurface waits for its parent.
    fn set_up(&mut self, part: &Part, buffer: &WlBuffer, is_copy: bool) {
        with_states(&part.server, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            attributes.pending().buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.pending().buffer_transform = if is_copy { WlTransform::_180 } else { WlTransform::Normal };
            let mut viewport = states.cached_state.get::<ViewportCachedState>();
            viewport.pending().src = is_copy.then(|| source(2.0, 0.0, 4.0, 6.0)).flatten();
            viewport.pending().dst = Some(if is_copy { (4, 6) } else { (WIDTH as i32, HEIGHT as i32) }.into());
        });
        part.client.commit();
        self.dispatch();
    }

    /// The window itself.
    fn main(&self) -> Part {
        Part { client: self.main.client.clone(), server: self.main.server.clone() }
    }

    /// A buffer its client has not destroyed. The fixture destroys its buffers as they are made, which the
    /// state is told with the next requests, and which asks for a frame by itself.
    fn living_buffer(&mut self, number: u8) -> WlBuffer {
        assert!(self.f.state.dead_buffers.is_empty() && !self.f.state.needs_redraw);
        let buffer = self.f.buffer(number, false);
        // Without any effect, but destructors run only if there is something to read.
        self.main.client.damage(0, 0, 0, 0);
        self.dispatch();
        assert_eq!(std::mem::take(&mut self.f.state.dead_buffers), [buffer.id()]);
        self.f.state.needs_redraw = false;
        buffer
    }

    /// Whether what was committed asks for a frame, which it then gets.
    fn asks_for_a_frame(&mut self) -> bool {
        self.dispatch();
        self.f.state.refresh();
        let asks = self.f.state.needs_redraw;
        assert!(asks || self.f.state.pending_imports.is_empty(), "waits for a frame that nobody asks for");
        self.f.frame();
        self.f.state.refresh();
        assert!(!self.f.state.needs_redraw, "asks for one frame after the other");
        asks
    }

    /// A window with a subsurface that both show a buffer, all of it or a part. The parts are the window
    /// and the subsurface.
    fn with_subsurface(is_copy: bool) -> Option<(Self, Part, [WlBuffer; 2])> {
        let mut w = Self::new()?;
        let part = w.subsurface(&w.main.client.clone(), 1, 1);
        // The window shows one that is destroyed.
        w.f.frame();
        w.f.state.dead_buffers.clear();
        let buffers = [1, 2].map(|number| w.living_buffer(number));
        w.set_up(&part, &buffers[1], is_copy);
        w.set_up(&w.main(), &buffers[0], is_copy);
        assert!(w.asks_for_a_frame());
        for surface in [&w.main.server, &part.server] {
            assert_eq!(w.f.state.images[&surface.id()].0.drawn.is_some(), is_copy);
        }
        Some((w, part, buffers))
    }
}

/// Programs were seen to commit many times per second while nothing happens, and each frame costs as much
/// as one that shows something new. The subsurface is looked at with every commit of its parent.
#[test]
fn a_commit_without_anything_new_asks_for_no_frame() {
    for is_copy in [false, true] {
        let Some((mut w, part, _buffers)) = Window::with_subsurface(is_copy) else { return };
        let copies = [&w.main.server, &part.server].map(|surface| w.copies(surface));
        for _ in 0..3 {
            w.main.client.commit();
            assert!(!w.asks_for_a_frame(), "of the window, copies: {is_copy}");
            part.client.commit();
            w.main.client.commit();
            assert!(!w.asks_for_a_frame(), "of both, copies: {is_copy}");
        }
        assert_eq!([&w.main.server, &part.server].map(|surface| w.copies(surface)), copies, "drawn for nothing");
    }
}

/// What the UI is told, row by row, as `Inner::with()` has it told by [`crate::ToplevelModel`].
struct Told {
    model: crate::ToplevelModel,
    /// How often the row of a view or of the window was set.
    written: std::rc::Rc<std::cell::Cell<usize>>,
    /// They look at each row that is set.
    _watching: Vec<Box<dyn std::any::Any>>,
}

impl Told {
    /// After a first frame, which has told of the window.
    fn of(w: &mut Window) -> Self {
        use slint::{Model as _, ModelExt as _};
        let mut told = Self { model: Default::default(), written: Default::default(), _watching: Vec::new() };
        w.f.state.has_handler = true;
        w.f.state.mark_all_dirty();
        w.f.state.refresh();
        told.deliver(w);
        let toplevels = told.model.toplevels.clone();
        let views = toplevels.row_data(0).expect("the window").views;
        let counts = || {
            let written = told.written.clone();
            move || {
                written.set(written.get() + 1);
                true
            }
        };
        let (count_toplevel, count_view) = (counts(), counts());
        let toplevels = toplevels.filter(move |_| count_toplevel());
        let views = views.filter(move |_| count_view());
        // They only follow the models once somebody has looked.
        assert_eq!((toplevels.row_count(), views.row_count()), (1, 2));
        told._watching = vec![Box::new(toplevels), Box::new(views)];
        told.written.set(0);
        told
    }

    /// Returns how many rows were set, and whether the UI asks for a further frame for what it was told.
    fn deliver(&mut self, w: &mut Window) -> (usize, bool) {
        self.model.frame_follows.set(w.f.state.needs_redraw);
        let mut needs_frame = false;
        for event in std::mem::take(&mut w.f.state.events) {
            needs_frame |= self.model.handle(event);
        }
        self.model.frame_follows.set(false);
        (self.written.take(), needs_frame)
    }
}

/// Slint draws for each row that is set. One whose picture waits is set before the frame as well, which is
/// asked for anyway, or Slint would draw twice for a picture that it first hears of in the frame.
#[test]
fn rows_are_set_for_new_pictures_and_not_for_other_commits() {
    for is_copy in [false, true] {
        let Some((mut w, _part, buffers)) = Window::with_subsurface(is_copy) else { return };
        let mut told = Told::of(&mut w);
        let another = w.living_buffer(3);
        for buffer in [&another, &buffers[0], &another] {
            for _ in 0..3 {
                w.main.client.commit();
                w.dispatch();
                w.f.state.refresh();
                assert!(!w.f.state.needs_redraw, "copies: {is_copy}");
                assert_eq!(told.deliver(&mut w), (0, false), "nothing has changed, copies: {is_copy}");
            }
            w.set_up(&w.main(), buffer, is_copy);
            w.f.state.refresh();
            assert!(w.f.state.needs_redraw);
            assert!(told.deliver(&mut w).0 > 0, "Slint does not know before the frame, copies: {is_copy}");

            w.f.state.needs_redraw = false;
            w.f.state.before_rendering();
            w.f.state.needs_redraw = false;
            w.f.state.refresh();
            // A copy is another picture than the one before. Only its row is set, which needs no more frames.
            assert_eq!(told.deliver(&mut w), (usize::from(is_copy), false), "in the frame");
            w.f.state.free_dead_buffers();
            w.f.state.refresh();
            assert!(!w.f.state.needs_redraw);
            assert_eq!(told.deliver(&mut w), (0, false), "after the frame, copies: {is_copy}");
        }
    }
}

/// What is kept for a destroyed buffer cannot be freed while a surface shows it, so a frame is of no use
/// before that shows something else.
#[test]
fn a_destroyed_buffer_that_stays_asks_for_no_frame() {
    for is_copy in [false, true] {
        let Some((mut w, part, buffers)) = Window::with_subsurface(is_copy) else { return };
        for buffer in &buffers {
            w.f.state.buffer_destroyed(buffer);
        }
        assert!(w.asks_for_a_frame(), "it could be one that nobody shows");
        for _ in 0..3 {
            w.main.client.commit();
            assert!(!w.asks_for_a_frame(), "copies: {is_copy}");
        }
        part.client.attach(None, 0, 0);
        part.client.commit();
        w.main.client.commit();
        assert!(w.asks_for_a_frame());
        assert!(w.f.importer().knows(&buffers[0].id()) && !w.f.importer().knows(&buffers[1].id()));
    }
}

/// The image can be of a destroyed buffer while the surface waits for the texture of the next one. If the
/// surface then loses its content, it is the image that let go of the destroyed one.
#[test]
fn a_destroyed_buffer_goes_with_the_image_from_before() {
    let Some((mut w, part, buffers)) = Window::with_subsurface(false) else { return };
    let next = w.f.buffer_without_texture();
    w.set_up(&part, &next, false);
    w.main.client.commit();
    w.dispatch();
    w.f.state.buffer_destroyed(&buffers[1]);
    w.f.state.refresh();
    assert!(w.f.state.images[&part.server.id()].0.gpu == Some(buffers[1].id()));
    // As if the frame were still to come.
    w.f.state.needs_redraw = false;
    part.client.attach(None, 0, 0);
    part.client.commit();
    w.main.client.commit();
    assert!(w.asks_for_a_frame());
    assert!(!w.f.importer().knows(&buffers[1].id()));
}

/// All of these can come with another picture, though the image is the same to Slint or none is made yet.
#[test]
fn a_commit_that_can_change_the_picture_asks_for_a_frame() {
    for is_copy in [false, true] {
        let Some((mut w, part, buffers)) = Window::with_subsurface(is_copy) else { return };
        let another = w.living_buffer(3);
        for is_part in [false, true] {
            let what = format!("copies: {is_copy}, subsurface: {is_part}");
            let main = w.main();
            let (shown, buffer) = if is_part { (&part, &buffers[1]) } else { (&main, &buffers[0]) };
            w.set_up(shown, buffer, is_copy);
            w.main.client.commit();
            assert!(w.asks_for_a_frame(), "the same buffer again, {what}");

            for _ in 0..2 {
                let copies = w.copies(&shown.server);
                shown.client.damage(0, 0, 1, 1);
                shown.client.commit();
                w.main.client.commit();
                assert!(w.asks_for_a_frame(), "damage alone, {what}");
                assert!(!is_copy || w.copies(&shown.server) != copies, "shows a copy of what was there before, {what}");
                // smithay keeps such damage until there is another buffer.
                w.main.client.commit();
                assert!(!w.asks_for_a_frame(), "after damage alone, {what}");
            }

            w.set_up(shown, &another, is_copy);
            w.main.client.commit();
            assert!(w.asks_for_a_frame(), "another buffer, {what}");
            assert_eq!(w.f.state.images[&shown.server.id()].0.gpu, Some(another.id()));
        }
    }
}

/// A client can do this thousands of times per second, like attaching.
#[test]
fn damage_alone_waits_like_a_new_buffer_while_minimized() {
    let Some((mut w, _part, buffers)) = Window::with_subsurface(true) else { return };
    let id = w.f.state.toplevels[0].id;
    w.f.state.set_minimized(id, true);
    let holds_pictures = |w: &Window| w.f.state.toplevels[0].holds_pictures;
    w.set_up(&w.main(), &buffers[0], true);
    assert!(w.asks_for_a_frame() && !holds_pictures(&w), "the first is due at once");
    let copies = w.copies(&w.main.server);
    w.main.client.commit();
    assert!(!w.asks_for_a_frame() && !holds_pictures(&w), "nothing new");
    w.main.client.damage(0, 0, 1, 1);
    w.main.client.commit();
    assert!(!w.asks_for_a_frame() && holds_pictures(&w));
    assert_eq!(w.copies(&w.main.server), copies);
    // Until the next one is due.
    w.f.state.start -= WHILE_MINIMIZED;
    assert!(w.asks_for_a_frame() && !holds_pictures(&w));
    assert_ne!(w.copies(&w.main.server), copies);
}

/// Nothing is rendered for such a commit, so the timer has to serve who waits for its callback.
#[test]
fn a_callback_without_anything_new_comes_from_the_timer() {
    let Some((mut w, _part, _buffers)) = Window::with_subsurface(false) else { return };
    // Slint has told of a frame.
    w.f.state.send_frames(Occasion::Rendered);
    let waiting = |w: &Window| {
        with_states(&w.main.server, |states| {
            states.cached_state.get::<SurfaceAttributes>().current().frame_callbacks.len()
        })
    };
    w.main.client.frame(&w.queue.handle(), ());
    w.main.client.commit();
    w.dispatch();
    w.f.state.refresh();
    assert!(!w.f.state.needs_redraw && waiting(&w) == 1);
    let started = std::time::Instant::now();
    while waiting(&w) > 0 {
        assert!(started.elapsed() < Duration::from_secs(5), "never answered");
        // As the timer of the compositor does.
        let due = w.f.state.frames_waiting().expect("the timer would sleep");
        std::thread::sleep(due.max(Duration::from_millis(1)));
        w.f.state.send_frames(Occasion::Timer);
        w.f.state.refresh();
    }
    assert!(!w.f.state.needs_redraw);
}

/// The clients may be paused, and nothing else has their copies drawn for the new scale.
#[test]
fn all_copies_are_drawn_again_for_a_new_scale() {
    let Some((mut w, part, _buffers)) = Window::with_subsurface(true) else { return };
    let another = w.subsurface(&w.main.client.clone(), 2, 2);
    let buffer = w.living_buffer(3);
    let surfaces = [w.main.server.clone(), part.server.clone(), another.server.clone()];
    w.set_up(&another, &buffer, true);
    w.main.client.commit();
    assert!(w.asks_for_a_frame());
    for (scale, size) in [(0.5, (2, 3)), (1.0, (4, 6))] {
        w.f.state.set_output_scale(scale);
        assert!(w.asks_for_a_frame());
        for surface in &surfaces {
            let image = &w.f.state.images[&surface.id()].1;
            assert_eq!((image.size().width, image.size().height), size, "at a scale of {scale}");
        }
    }
}
