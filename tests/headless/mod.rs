//! Windows that Slint renders with OpenGL ES on EGL without a screen, and only when a test says so.
//! There is no event loop either.

use std::cell::Cell;
use std::ffi::{c_void, CStr};
use std::num::NonZeroU32;
use std::rc::{Rc, Weak};
use std::sync::Mutex;

use slint::platform::femtovg_renderer::{FemtoVGRenderer, OpenGLInterface};
use slint::platform::{EventLoopProxy, Platform, Renderer, WindowAdapter};
use slint::{ComponentHandle, EventLoopError, PhysicalSize, PlatformError, Window};
use slint_wayland_compositor::ui;
use smithay::backend::egl::ffi::{self, egl};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// A context of its own for each window, on the display they share, as with Slint's backends.
pub struct Context {
    display: egl::types::EGLDisplay,
    context: egl::types::EGLContext,
}

impl Context {
    pub fn new() -> Result<Self, String> {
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
pub struct Adapter {
    window: Window,
    renderer: FemtoVGRenderer,
    size: Cell<PhysicalSize>,
    /// Somebody has asked for a frame.
    redraw: Cell<bool>,
}

impl WindowAdapter for Adapter {
    fn window(&self) -> &Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
    }

    fn renderer(&self) -> &dyn Renderer {
        &self.renderer
    }

    fn request_redraw(&self) {
        self.redraw.set(true);
    }
}

thread_local!(static NEWEST: Cell<Option<Rc<Adapter>>> = const { Cell::new(None) });

pub struct Headless;

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let context = Context::new()?;
        context.ensure_current()?;
        let renderer = FemtoVGRenderer::new(context)?;
        let adapter = Rc::new_cyclic(|this: &Weak<Adapter>| Adapter {
            window: Window::new(this.clone()),
            renderer,
            size: Cell::new(PhysicalSize::new(32, 32)),
            redraw: Cell::new(false),
        });
        NEWEST.set(Some(adapter.clone()));
        Ok(adapter)
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Tasks))
    }
}

/// What was sent to the thread of the event loop, which is that of the test. It runs when the test
/// says so.
static TASKS: Mutex<Vec<Box<dyn FnOnce() + Send>>> = Mutex::new(Vec::new());

struct Tasks;

impl EventLoopProxy for Tasks {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, task: Box<dyn FnOnce() + Send>) -> Result<(), EventLoopError> {
        TASKS.lock().unwrap().push(task);
        Ok(())
    }
}

/// Runs the tasks that were woken by now, which is how a compositor handles requests.
pub fn run_tasks() {
    // They may wake others, which have to wait for the next time.
    let tasks = std::mem::take(&mut *TASKS.lock().unwrap());
    tasks.into_iter().for_each(|task| task());
}

/// Runs the timers that are due.
pub fn run_timers() {
    slint::platform::update_timers_and_animations();
}

/// A small window that is shown.
pub struct Shown {
    pub component: ui::DragIcon,
    adapter: Rc<Adapter>,
}

impl Shown {
    pub fn new() -> Self {
        let component = ui::DragIcon::new().unwrap();
        component.show().unwrap();
        let adapter = NEWEST.take().expect("a window");
        let shown = Self { component, adapter };
        shown.resize(32, 32);
        shown
    }

    /// Gives the window another size, at a scale of 1.
    pub fn resize(&self, width: u32, height: u32) {
        self.adapter.size.set(PhysicalSize::new(width, height));
        let size = slint::LogicalSize::new(width as f32, height as f32);
        self.adapter.window.dispatch_event(slint::platform::WindowEvent::Resized { size });
    }

    /// Renders a frame, and nothing else: no timer runs.
    pub fn render(&self) {
        self.adapter.renderer.render().unwrap();
    }

    /// Whether anybody has asked for a frame since the last time this was called.
    pub fn take_redraw_request(&self) -> bool {
        self.adapter.redraw.take()
    }
}
