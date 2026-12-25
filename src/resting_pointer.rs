//! Tells clients where the pointer is when windows change under it while it does not move.
//!
//! Slint reports the pointer when it moves, not when an item moves or gets another size below it.
//! A client then goes on with the last position it was told, in a window that is elsewhere by now:
//! it shows the cursor of a border the pointer is not on anymore, or a tooltip of something it
//! has left. Slint therefore gets another motion to where the pointer already is, as for the
//! cursor (`CursorNudge`). It is Slint and not `State` that finds out what is there, as only Slint
//! knows about title bars, the order of the windows and everything else the UI has in there.
//!
//! What that leads to is told to the clients, unless it is what they know already. If the pointer
//! is not on any toplevel anymore, that is all: it may move from there on without anybody hearing
//! of it, so nothing is known about it until it is on one again.

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use super::{Compositor, CursorNudge, Inner};

/// How long the windows have to stay what they are. A UI that gives a window another place and
/// asks for another size does the former at once, and the client draws later.
const SETTLE_TIME: Duration = Duration::from_millis(100);
/// For how many times that a client that has not answered is waited for.
const MAX_WAITS: u32 = 20;
/// How often clients are told between two things the user does. One that changes its window when
/// it is told would otherwise be told forever.
const MAX_TOLD: u32 = 3;

/// Belongs to one [`Compositor::bind`], like the [`CursorNudge`].
#[derive(Default)]
pub(crate) struct RestingPointer {
    /// Runs from a change until it is time to look.
    timer: slint::Timer,
    /// How often the timer has found that a client has not answered.
    waits: Cell<u32>,
    /// Slint handles the motion that is made up.
    looking: Cell<bool>,
    /// How often clients were told since the user did something.
    told: Cell<u32>,
}

impl RestingPointer {
    /// A window has another place or size.
    pub fn look_later<C: slint::ComponentHandle + 'static>(
        self: &Rc<Self>,
        nudge: &Rc<CursorNudge>,
        inner: &Weak<Inner>,
        component: &slint::Weak<C>,
    ) {
        if nudge.pointer.get().is_none() || self.told.get() >= MAX_TOLD {
            return;
        }
        self.waits.set(0);
        let (resting, nudge) = (Rc::downgrade(self), Rc::downgrade(nudge));
        let (inner, component) = (inner.clone(), component.clone());
        self.timer.start(slint::TimerMode::Repeated, SETTLE_TIME, move || {
            let (Some(resting), Some(nudge)) = (resting.upgrade(), nudge.upgrade()) else { return };
            if let (Some(inner), Some(component)) = (inner.upgrade(), component.upgrade()) {
                resting.look(&nudge, inner, &component);
            } else {
                resting.timer.stop();
            }
        });
    }

    fn look<C: slint::ComponentHandle>(&self, nudge: &CursorNudge, inner: Rc<Inner>, component: &C) {
        let position = nudge.position_in(&inner, component);
        if let Some((id, _)) = position {
            let waits = self.waits.get();
            if waits < MAX_WAITS && inner.core.borrow().state.is_changing(id) {
                self.waits.set(waits + 1);
                return;
            }
        }
        // Before the motion, which can lead to the next change.
        self.timer.stop();
        // While a button is down, the pointer belongs to what got the press. Slint reports it
        // again by itself with the release.
        let Some((_, (x, y))) = position.filter(|_| inner.core.borrow().state.is_pointer_free()) else { return };
        // The UI may drop the compositor while it handles the motion.
        drop(inner);

        struct Reset<'a>(&'a Cell<bool>);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        self.looking.set(true);
        let _reset = Reset(&self.looking);
        let position = slint::LogicalPosition::new(x, y);
        component.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
    }

    /// What `WaylandCompositor.pointer-moved` does.
    pub fn pointer_moved(&self, nudge: &CursorNudge, compositor: &Compositor, id: u32, x: f32, y: f32) {
        if !self.looking.get() {
            // The motion that is made up for the cursor is none of the user.
            if nudge.toplevel.get().is_none() {
                self.user_acts();
            }
            nudge.pointer_moved(compositor, id, x, y);
        } else if x.is_finite() && y.is_finite() {
            if compositor.inner.with(|_, state| state.pointer_rests(id, x, y)) {
                self.told.set(self.told.get() + 1);
            }
            nudge.note_pointer(compositor, id);
        }
    }

    /// The user moved the pointer or pressed a key.
    pub fn user_acts(&self) {
        self.told.set(0);
    }
}
