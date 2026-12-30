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
/// other things from their callbacks must not get stuck. Its pictures from shared memory are
/// converted no more often than that.
pub const WHILE_MINIMIZED: Duration = Duration::from_secs(1);

/// How often the timer looks when something is to be done as soon as it can be, at about the rate
/// a display refreshes.
pub const TICK: Duration = Duration::from_millis(16);

/// How long the timer sleeps when the next thing to do is due in some time. In whole
/// milliseconds, as those are what Slint's timers count in, and not too early because of that.
pub fn tick_after(due: Duration) -> Duration {
    if due.is_zero() {
        TICK
    } else {
        Duration::from_millis(due.as_nanos().div_ceil(1_000_000) as u64)
    }
}

/// How long until the next look at a client that has read nothing for some time, to tell it what is
/// kept for it. One that is slow is looked at with every tick. One that hangs, maybe for good, is so
/// more and more rarely, or it would keep a device awake that nobody uses.
pub fn look_again(silent_for: Duration) -> Duration {
    const AT_ONCE: Duration = Duration::from_secs(1);
    const LONGEST: Duration = Duration::from_secs(2);
    if silent_for < AT_ONCE {
        Duration::ZERO
    } else {
        (silent_for / 8).min(LONGEST)
    }
}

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
    /// Until when a frame is still waited for, beyond the usual, see [`Self::put_off`].
    put_off: Option<Duration>,
    /// This tick of the timer did that.
    put_off_now: bool,
}

impl FrameWait {
    /// Notes whether callbacks are waiting at a time.
    pub fn note(&mut self, waiting: bool, now: Duration) {
        self.since = waiting.then(|| self.since.unwrap_or(now));
    }

    /// Waits for a frame a little longer, once, if it has been waited for as long as usual.
    ///
    /// Slint runs its timers before it renders. After a frame that took long to present, that much
    /// time has passed although the next frame, which is what is waited for, is about to come. As
    /// there is no telling whether one is, this is done only once.
    ///
    /// Every tick of the timer has to call this before it asks [`Self::is_due`]. The one that puts
    /// off does not end the wait, even if the machine is so busy that [`TICK`] passes within it.
    ///
    /// `waited` is for how long it has been. Neither a minimized toplevel nor one without frames to
    /// wait for is put off.
    pub fn put_off(&mut self, waited: Duration) {
        self.put_off_now = false;
        // A little early, as `waited` may be measured a little later than what is due.
        if self.put_off.is_none() && waited + Duration::from_millis(1) >= WITHOUT_FRAME {
            self.put_off = self.since.map(|since| since + waited + TICK);
            self.put_off_now = self.put_off.is_some();
        }
    }

    /// The one place that decides whether the callbacks are to be sent.
    ///
    /// `follows_rendering` says that Slint tells when it has rendered. If it does not, there
    /// is nothing to wait for, and every tick of the timer is taken for a frame.
    pub fn is_due(&self, now: Duration, occasion: Occasion, follows_rendering: bool, minimized: bool) -> bool {
        self.is_due_in(self.in_frame, now, occasion, follows_rendering, minimized)
    }

    /// The same for what is a part of something else that was in the frame or not.
    pub fn is_due_in(
        &self,
        in_frame: bool,
        now: Duration,
        occasion: Occasion,
        follows_rendering: bool,
        minimized: bool,
    ) -> bool {
        match occasion {
            Occasion::Rendered => in_frame && !minimized,
            Occasion::Timer => {
                let put_off_now = self.put_off_now && follows_rendering && !minimized;
                !put_off_now && self.due_in(now, follows_rendering, minimized) == Some(Duration::ZERO)
            }
        }
    }

    /// How long until the timer has to send the callbacks, if any are waiting.
    pub fn due_in(&self, now: Duration, follows_rendering: bool, minimized: bool) -> Option<Duration> {
        let patience = if minimized {
            WHILE_MINIMIZED
        } else if follows_rendering {
            WITHOUT_FRAME
        } else {
            Duration::ZERO
        };
        let put_off = self.put_off.filter(|_| follows_rendering && !minimized).unwrap_or_default();
        self.since.map(|since| (since + patience).max(put_off).saturating_sub(now))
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
    const STEP: Duration = Duration::from_nanos(1);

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
            assert!(!wait.is_due(due - STEP, Occasion::Timer, true, false));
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
            assert!(!wait.is_due(due - STEP, Occasion::Timer, follows_rendering, true));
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
        wait.note(true, ASKED + WITHOUT_FRAME - STEP);
        assert!(wait.is_due(ASKED + WITHOUT_FRAME, Occasion::Timer, true, false));
    }

    #[test]
    fn next_callback_is_due_when_the_patience_ends() {
        let wait = waiting(false);
        let elapsed = Duration::from_millis(30);
        for (follows_rendering, minimized, patience) in [
            (true, false, WITHOUT_FRAME),
            (true, true, WHILE_MINIMIZED),
            (false, true, WHILE_MINIMIZED),
            (false, false, Duration::ZERO),
        ] {
            let due_in = |now| wait.due_in(now, follows_rendering, minimized);
            assert_eq!(due_in(ASKED), Some(patience));
            assert_eq!(due_in(ASKED + elapsed), Some(patience.saturating_sub(elapsed)));
            // Neither in the past, nor before anything that is served then.
            assert_eq!(due_in(ASKED + patience), Some(Duration::ZERO));
            assert_eq!(due_in(ASKED + patience + elapsed), Some(Duration::ZERO));
        }
    }

    #[test]
    fn late_wait_is_put_off_once() {
        let mut wait = waiting(true);
        // It is not time yet.
        wait.put_off(WITHOUT_FRAME / 2);
        assert_eq!(wait.due_in(ASKED, true, false), Some(WITHOUT_FRAME));

        let late = Duration::from_millis(120);
        wait.put_off(late);
        assert_eq!(wait.due_in(ASKED + late, true, false), Some(TICK));
        assert!(wait.is_due(ASKED + late, Occasion::Rendered, true, false));
        assert!(!wait.is_due(ASKED + late + TICK - STEP, Occasion::Timer, true, false));
        // Nor by the same tick, however long that takes.
        assert!(!wait.is_due(ASKED + late * 2, Occasion::Timer, true, false));
        assert!(wait.is_due(ASKED + late * 2, Occasion::Rendered, true, false));
        // However late the next look is, Slint had its time to render.
        for late in [late + TICK, late * 2] {
            wait.put_off(late);
            assert!(wait.is_due(ASKED + late, Occasion::Timer, true, false));
        }
    }

    #[test]
    fn nobody_is_put_off_who_waits_for_no_frame() {
        let mut wait = waiting(false);
        wait.put_off(WITHOUT_FRAME);
        assert!(wait.is_due(ASKED + WITHOUT_FRAME, Occasion::Timer, false, false));
        assert_eq!(wait.due_in(ASKED + WITHOUT_FRAME, true, true), Some(WHILE_MINIMIZED - WITHOUT_FRAME));
        let late = WHILE_MINIMIZED * 2;
        let mut wait = waiting(false);
        wait.put_off(late);
        assert!(wait.is_due(ASKED + late, Occasion::Timer, true, true));
    }

    #[test]
    fn nothing_is_due_when_nobody_waits() {
        let mut served = waiting(true);
        served.note(false, ASKED);
        for wait in [FrameWait::default(), served] {
            assert_eq!(wait.due_in(ASKED + WHILE_MINIMIZED, true, false), None);
            assert_eq!(wait.due_in(ASKED + WHILE_MINIMIZED, false, true), None);
        }
    }

    #[test]
    fn timer_sleeps_until_something_is_due_and_not_shorter() {
        assert_eq!(tick_after(WHILE_MINIMIZED), WHILE_MINIMIZED);
        assert_eq!(tick_after(WITHOUT_FRAME - STEP), WITHOUT_FRAME);
        assert_eq!(tick_after(STEP), Duration::from_millis(1));
        // What is overdue does not make the timer spin.
        assert_eq!(tick_after(Duration::ZERO), TICK);
    }

    #[test]
    fn hanging_client_is_looked_at_more_and_more_rarely() {
        assert_eq!(look_again(Duration::ZERO), Duration::ZERO);
        assert_eq!(look_again(Duration::from_secs(1) - STEP), Duration::ZERO);
        assert_eq!(look_again(Duration::from_secs(1)), Duration::from_millis(125));
        assert_eq!(look_again(Duration::from_secs(8)), Duration::from_secs(1));
        assert_eq!(look_again(Duration::from_secs(16)), Duration::from_secs(2));
        assert_eq!(look_again(Duration::from_secs(3600)), Duration::from_secs(2));
    }
}
