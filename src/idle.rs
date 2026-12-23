//! Which clients want the screen to stay on (zwp_idle_inhibit_manager_v1). The compositor
//! has no idle handling of its own, it only tells whether idling is inhibited.

use std::collections::HashMap;

use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::wayland::idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState};

use crate::state::State;

pub struct IdleInhibit {
    #[allow(dead_code)] // keeps the global alive
    manager_state: IdleInhibitManagerState,
    /// The surfaces that have inhibitors, and how many each of them has.
    surfaces: HashMap<ObjectId, (WlSurface, usize)>,
    /// What the UI was told last.
    inhibited: bool,
}

impl IdleInhibit {
    pub fn new(display_handle: &DisplayHandle) -> Self {
        Self {
            manager_state: IdleInhibitManagerState::new::<State>(display_handle),
            surfaces: HashMap::new(),
            inhibited: false,
        }
    }

    pub fn inhibited(&self) -> bool {
        self.inhibited
    }

    /// Forgets a surface that is gone. Smithay does not call `uninhibit()` for the
    /// inhibitors of a client that disconnects, so this is how those end.
    pub fn forget(&mut self, surface: &WlSurface) {
        self.surfaces.remove(&surface.id());
    }

    /// The surfaces that have at least one inhibitor.
    pub fn surfaces(&self) -> impl Iterator<Item = &WlSurface> {
        self.surfaces.values().map(|(surface, _)| surface)
    }

    /// Takes whether one of these surfaces is visible, and returns that if it is not what
    /// it was the last time.
    pub fn update(&mut self, inhibited: bool) -> Option<bool> {
        (std::mem::replace(&mut self.inhibited, inhibited) != inhibited).then_some(inhibited)
    }
}

impl IdleInhibitHandler for State {
    /// Called for every inhibitor, also for further ones of a surface.
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle.surfaces.entry(surface.id()).or_insert((surface, 0)).1 += 1;
    }

    /// Called for every inhibitor a client destroys.
    fn uninhibit(&mut self, surface: WlSurface) {
        // The surface may be gone before its inhibitor is.
        let Some((_, count)) = self.idle.surfaces.get_mut(&surface.id()) else { return };
        *count -= 1;
        if *count == 0 {
            self.idle.forget(&surface);
        }
    }
}

smithay::delegate_idle_inhibit!(State);
