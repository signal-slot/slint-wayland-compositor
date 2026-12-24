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

#[cfg(test)]
mod tests {
    use super::*;

    /// When the client of these tests began to wait.
    const ASKED: Duration = Duration::from_secs(10);
    /// The smallest step in time there is.
    const TICK: Duration = Duration::from_nanos(1);

    fn waiting(in_frame: bool) -> FrameWait {
        let mut wait = FrameWait { in_frame, ..FrameWait::default() };
        wait.note(true, ASKED);
        wait
    }

    #[test]
    fn rendering_serves_what_was_in_the_frame() {
        // Right away: nobody has to have waited for any time.
        assert!(waiting(true).is_due(ASKED, Occasion::Rendered, true, false));
    }

    #[test]
    fn rendering_does_not_serve_what_was_not_in_the_frame() {
        // However long it has been waiting: that is up to the timer.
        let later = ASKED + WHILE_MINIMIZED;
        assert!(!waiting(false).is_due(later, Occasion::Rendered, true, false));
    }

    #[test]
    fn rendering_does_not_serve_a_minimized_toplevel() {
        // It may have been minimized after the frame began.
        assert!(!waiting(true).is_due(ASKED, Occasion::Rendered, true, true));
    }

    #[test]
    fn timer_serves_who_has_waited_without_a_frame() {
        for in_frame in [false, true] {
            let wait = waiting(in_frame);
            let due = ASKED + WITHOUT_FRAME;
            assert!(!wait.is_due(ASKED, Occasion::Timer, true, false));
            assert!(!wait.is_due(due - TICK, Occasion::Timer, true, false));
            assert!(wait.is_due(due, Occasion::Timer, true, false));
        }
    }

    #[test]
    fn timer_serves_minimized_toplevels_more_rarely() {
        let wait = waiting(false);
        let due = ASKED + WHILE_MINIMIZED;
        // Whether Slint tells about its frames makes no difference.
        for follows_rendering in [false, true] {
            assert!(!wait.is_due(ASKED + WITHOUT_FRAME, Occasion::Timer, follows_rendering, true));
            assert!(!wait.is_due(due - TICK, Occasion::Timer, follows_rendering, true));
            assert!(wait.is_due(due, Occasion::Timer, follows_rendering, true));
        }
    }

    #[test]
    fn timer_serves_at_once_when_slint_does_not_tell_about_frames() {
        assert!(waiting(false).is_due(ASKED, Occasion::Timer, false, false));
    }

    #[test]
    fn timer_serves_nobody_who_is_not_waiting() {
        let later = ASKED + WHILE_MINIMIZED;
        let mut served = waiting(false);
        served.note(false, later);
        for wait in [FrameWait::default(), served] {
            for follows_rendering in [false, true] {
                assert!(!wait.is_due(later, Occasion::Timer, follows_rendering, false));
                assert!(!wait.is_due(later, Occasion::Timer, follows_rendering, true));
            }
        }
    }

    #[test]
    fn waiting_counts_from_when_it_began() {
        let mut wait = waiting(false);
        // Noted again by a later tick of the timer.
        wait.note(true, ASKED + WITHOUT_FRAME - TICK);
        assert!(wait.is_due(ASKED + WITHOUT_FRAME, Occasion::Timer, true, false));
    }
}
