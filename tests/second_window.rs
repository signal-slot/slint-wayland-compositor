//! Binding a compositor to windows that Slint renders with OpenGL ES on EGL, without a screen, and
//! what it then finds out about buffers on the GPU. Without an EGL for that this passes and says so,
//! or fails if `REQUIRE_GPU_PASS_TESTS` is set.
//!
//! A process has one Slint platform, so this is one test.

use std::cell::Cell;
use std::ffi::{c_void, CStr};
use std::num::NonZeroU32;
use std::rc::{Rc, Weak};

use slint::platform::femtovg_renderer::{FemtoVGRenderer, OpenGLInterface};
use slint::platform::{EventLoopProxy, Platform, Renderer, WindowAdapter};
use slint::{ComponentHandle, EventLoopError, PhysicalSize, PlatformError, Window};
use slint_wayland_compositor::{ui, Compositor};
use smithay::backend::egl::ffi::{self, egl};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// A context of its own for each window, on the display they share, as with Slint's backends.
struct Context {
    display: egl::types::EGLDisplay,
    context: egl::types::EGLContext,
}

impl Context {
    fn new() -> Result<Self, String> {
        // SAFETY: plain calls of EGL, which is loaded first.
        unsafe {
            // smithay panics without the library.
            if libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_LAZY).is_null() {
                return Err("there is no libEGL.so.1".into());
            }
            let extensions = ffi::make_sure_egl_is_loaded().map_err(|error| error.to_string())?;
            if !extensions.iter().any(|extension| extension == "EGL_MESA_platform_surfaceless") {
                return Err("EGL has no EGL_MESA_platform_surfaceless".into());
            }
            let platform = egl::PLATFORM_SURFACELESS_MESA;
            let display = egl::GetPlatformDisplayEXT(platform, std::ptr::null_mut(), std::ptr::null());
            if display == egl::NO_DISPLAY || egl::Initialize(display, &mut 0, &mut 0) == egl::FALSE {
                return Err("EGL has no display without a screen".into());
            }
            let renderable = [egl::SURFACE_TYPE as i32, 0, egl::RENDERABLE_TYPE as i32, egl::OPENGL_ES2_BIT as i32];
            let attributes = [&renderable[..], &[egl::NONE as i32]].concat();
            let (mut config, mut count) = (std::ptr::null(), 0);
            egl::ChooseConfig(display, attributes.as_ptr(), &mut config, 1, &mut count);
            egl::BindAPI(egl::OPENGL_ES_API);
            let attributes = [egl::CONTEXT_CLIENT_VERSION as i32, 2, egl::NONE as i32];
            let context = egl::CreateContext(display, config, egl::NO_CONTEXT, attributes.as_ptr());
            if count == 0 || context == egl::NO_CONTEXT {
                return Err("EGL cannot create a context for OpenGL ES".into());
            }
            Ok(Self { display, context })
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the context is ours.
        unsafe { egl::DestroyContext(self.display, self.context) };
    }
}

// SAFETY: `ensure_current()` does what it says.
unsafe impl OpenGLInterface for Context {
    fn ensure_current(&self) -> Result<(), Error> {
        // SAFETY: the context exists.
        let made = unsafe { egl::MakeCurrent(self.display, egl::NO_SURFACE, egl::NO_SURFACE, self.context) };
        if made == egl::TRUE {
            Ok(())
        } else {
            Err("the context cannot be made current".into())
        }
    }

    fn swap_buffers(&self) -> Result<(), Error> {
        Ok(())
    }

    fn resize(&self, _: NonZeroU32, _: NonZeroU32) -> Result<(), Error> {
        Ok(())
    }

    fn get_proc_address(&self, name: &CStr) -> *const c_void {
        // SAFETY: this only asks.
        unsafe { egl::GetProcAddress(name.as_ptr()).cast() }
    }
}

/// A window that is drawn when the test says so.
struct Adapter {
    window: Window,
    renderer: FemtoVGRenderer,
}

impl WindowAdapter for Adapter {
    fn window(&self) -> &Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        PhysicalSize::new(32, 32)
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }
}

thread_local!(static NEWEST: Cell<Option<Rc<Adapter>>> = const { Cell::new(None) });

struct Headless;

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let context = Context::new()?;
        context.ensure_current()?;
        let renderer = FemtoVGRenderer::new(context)?;
        let adapter = Rc::new_cyclic(|this: &Weak<Adapter>| Adapter { window: Window::new(this.clone()), renderer });
        NEWEST.set(Some(adapter.clone()));
        Ok(adapter)
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(NoLoop))
    }
}

/// Nothing here waits for an event.
struct NoLoop;

impl EventLoopProxy for NoLoop {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, _: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        Ok(())
    }
}

struct Shown {
    component: ui::DragIcon,
    adapter: Rc<Adapter>,
}

impl Shown {
    fn new() -> Self {
        let component = ui::DragIcon::new().unwrap();
        component.show().unwrap();
        let adapter = NEWEST.take().expect("a window");
        adapter
            .window
            .dispatch_event(slint::platform::WindowEvent::Resized { size: slint::LogicalSize::new(32., 32.) });
        Self { component, adapter }
    }

    fn render(&self) {
        self.adapter.renderer.render().unwrap();
        slint::platform::update_timers_and_animations();
    }
}

/// What Slint renders with is found out for each window that is bound, whether it has rendered before
/// or not.
#[test]
fn each_window_that_is_bound_is_looked_at() {
    if let Err(reason) = Context::new() {
        assert!(std::env::var_os("REQUIRE_GPU_PASS_TESTS").is_none(), "nothing can be drawn: {reason}");
        return eprintln!("SKIPPED, nothing was drawn: {reason}");
    }
    slint::platform::set_platform(Box::new(Headless)).unwrap();
    // The socket needs a runtime directory, which a machine without a session does not have.
    let runtime_dir = std::env::temp_dir().join(format!("second-window-{}", std::process::id()));
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir);
    let compositor = Compositor::new().unwrap();
    // The socket exists by now, and is reached by nobody here.
    std::fs::remove_dir_all(&runtime_dir).unwrap();
    let reason = || compositor.gpu_buffers_unavailable_reason();
    let bound = |window: &Shown| {
        compositor.bind(&window.component);
        window.render();
        reason()
    };
    let first = Shown::new();
    let before = reason();
    let of_first = bound(&first);
    // On a GPU there is none.
    assert_ne!(of_first, before, "Slint renders");

    let fresh = Shown::new();
    assert_eq!(bound(&fresh), of_first, "a window that has not rendered");
    let rendered = Shown::new();
    rendered.render();
    assert_eq!(bound(&rendered), of_first, "a window that has rendered before");
    assert_eq!(bound(&first), of_first, "the first window again");
}
