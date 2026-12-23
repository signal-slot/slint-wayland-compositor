//! When clients are told to draw their next frame.
//!
//! A client that animates asks for a callback with every frame and draws the next one when
//! it gets it. The callbacks are what makes clients draw as fast as Slint does, and not
//! faster.

use std::time::Duration;

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{with_surface_tree_upward, SurfaceAttributes, TraversalAction};

/// How long a surface waits for Slint to render before it gets its callback without that: a
/// client may ask for one without changing anything, and then nothing makes Slint render.
/// These are three frames of a display with 30 Hz, so that a frame that is late by one or
/// two is still waited for. It also is the rate for clients that go on asking.
const WITHOUT_FRAME: Duration = Duration::from_millis(100);

/// How long a minimized toplevel waits. Nobody sees what it draws, but clients that do
/// other things from their callbacks must not get stuck.
const WHILE_MINIMIZED: Duration = Duration::from_secs(1);

/// Why it may be time for callbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Occasion {
    /// Slint has rendered a frame.
    Rendered,
    /// Time has passed.
    Timer,
}

/// What a toplevel with its popups, the cursor, or the icon of a drag is waiting for.
#[derive(Debug, Default)]
pub struct FrameWait {
    /// It was there to be shown when Slint began to render the latest frame.
    pub in_frame: bool,
    /// Since when a client has been waiting for a callback, if it is.
    since: Option<Duration>,
}

impl FrameWait {
    /// Notes whether callbacks are waiting at a time, and returns it.
    pub fn note(&mut self, waiting: bool, now: Duration) -> bool {
        self.since = waiting.then(|| self.since.unwrap_or(now));
        waiting
    }

    /// The one place that decides whether the callbacks are to be sent.
    ///
    /// `follows_rendering` says that Slint tells when it has rendered. If it does not, there
    /// is nothing to wait for, and every tick of the timer is taken for a frame.
    pub fn is_due(&self, now: Duration, occasion: Occasion, follows_rendering: bool, minimized: bool) -> bool {
        let patience = match occasion {
            Occasion::Rendered => return self.in_frame && !minimized,
            Occasion::Timer if minimized => WHILE_MINIMIZED,
            Occasion::Timer if follows_rendering => WITHOUT_FRAME,
            Occasion::Timer => Duration::ZERO,
        };
        self.since.is_some_and(|since| now.saturating_sub(since) >= patience)
    }
}

/// Whether a surface or one of its subsurfaces waits for a callback.
pub fn has_callbacks(surface: &WlSurface) -> bool {
    let mut waiting = false;
    with_surface_tree_upward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            waiting |= !states.cached_state.get::<SurfaceAttributes>().current().frame_callbacks.is_empty();
        },
        |_, _, _| true,
    );
    waiting
}
