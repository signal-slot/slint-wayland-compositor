//! What the tests of `gpu_part_tests` leave open about the copies of cropped, turned and NV12 buffers:
//! how Slint can sample them, several surfaces with copies at once, and what is left when they go. As there,
//! an ordinary texture stands in for that of a dmabuf.

use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;

use super::*;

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
