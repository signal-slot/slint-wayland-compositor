//! The window of a toplevel with how large it is, which goes by those of its surfaces that are shown.

use std::ops::Deref;

use smithay::desktop::Window;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{SurfaceCachedState, ToplevelSurface};

/// Stands in for smithay's window, whose own bounds have every surface with a buffer in them, also
/// those whose buffer is refused. `Window::on_commit()`, which measures those, is not used.
pub struct MeasuredWindow {
    window: Window,
    bounds: Rectangle<i32, Logical>,
}

impl MeasuredWindow {
    pub fn new(toplevel: ToplevelSurface) -> Self {
        Self { window: Window::new_wayland_window(toplevel), bounds: Rectangle::default() }
    }

    /// Sets the rectangle around the surfaces that count, relative to the main surface.
    pub fn set_bounds(&mut self, bounds: Rectangle<i32, Logical>) {
        self.bounds = bounds;
    }

    /// What `Window::geometry()` is with these bounds: the part of what the client has set that is
    /// within them, or all of them.
    pub fn geometry(&self) -> Rectangle<i32, Logical> {
        let set = self.window.toplevel().and_then(|toplevel| {
            with_states(toplevel.wl_surface(), |states| {
                states.cached_state.get::<SurfaceCachedState>().current().geometry
            })
        });
        set.and_then(|geometry| geometry.intersection(self.bounds)).unwrap_or(self.bounds)
    }
}

impl Deref for MeasuredWindow {
    type Target = Window;

    fn deref(&self) -> &Window {
        &self.window
    }
}
