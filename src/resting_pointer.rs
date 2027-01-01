//! Tells clients where the pointer is when windows change under it while it does not move.
//!
//! Slint reports the pointer when it moves, not when an item moves or gets another size below it, nor
//! when one appears there or goes.
//! A client then goes on with the last position it was told, in a window that is elsewhere by now:
//! it shows the cursor of a border the pointer is not on anymore, or a tooltip of something it
//! has left. Slint therefore gets another motion to where the pointer already is, as for the
//! cursor (`CursorNudge`). It is Slint and not `State` that finds out what is there, as only Slint
//! knows about title bars, the order of the windows and everything else the UI has in there.
//!
//! What that leads to is told to the clients, unless it is what they know already. If the pointer
//! is not on any toplevel anymore, that is all: it may move from there on without anybody hearing
//! of it, so nothing is known about it until it is on one again. For the same reason, where it was on
//! a toplevel that is gone is only good for one look. That look comes at once, or the mouse could
//! have gone on to where no item is, of which nobody is told. It still takes one turn of the event
//! loop, in which that can happen, as Slint does not tell where the mouse is when it is on no item.
//!
//! A finger does not rest: it is down, or it is gone, and Slint tells so at once. Nothing is made up
//! for one, as that would be the motion of a mouse, see `CursorNudge`.

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use super::{ui, Compositor, CursorNudge, Inner};

/// How long the windows have to stay what they are, unless the one with the pointer is gone. A UI
/// that gives a window another place and asks for another size does the former at once, and the
/// client draws later.
const SETTLE_TIME: Duration = Duration::from_millis(100);
/// For how many times that a client that has not answered is waited for.
const MAX_WAITS: u32 = 20;
/// How often a client is told between two things the user does. One that changes its window when
/// it is told would otherwise be told forever. `State::follow_pointer()`, which tells what a commit
/// changed under the pointer, counts as well (`State::told_at_rest`).
pub(crate) const MAX_TOLD: u32 = 3;

/// Belongs to one [`Compositor::bind`], like the [`CursorNudge`].
#[derive(Default)]
pub(crate) struct RestingPointer {
    /// Runs from a change until it is time to look.
    timer: slint::Timer,
    /// How often the timer has found that a client has not answered.
    waits: Cell<u32>,
    /// Where in the window the pointer was on a toplevel that was put away since, until it was looked
    /// for there. The item goes as well, and then tells that the pointer has left.
    left_behind: Cell<Option<(f32, f32)>>,
    /// Slint handles the motion that is made up.
    looking: Cell<bool>,
}

impl RestingPointer {
    /// A window has another place or size, appeared or is gone.
    pub fn look_later<C>(self: &Rc<Self>, nudge: &Rc<CursorNudge>, inner: &Weak<Inner>, component: &slint::Weak<C>)
    where
        C: slint::ComponentHandle + 'static,
        for<'a> ui::WaylandCompositor<'a>: slint::Global<'a, C>,
    {
        // Also after `MAX_TOLD` times: only looking tells whether another window is there by now,
        // which is to hear of the pointer. `State::move_pointer()` keeps it from the one that knows.
        if let (Some((id, position)), Some(inner)) = (nudge.pointer.get(), inner.upgrade()) {
            if inner.core.borrow().state.is_put_away(id) {
                self.left_behind.set(Some(position));
                nudge.pointer.set(None);
            }
        }
        if nudge.pointer.get().is_none() && self.left_behind.get().is_none() {
            return;
        }
        self.waits.set(0);
        let (resting, nudge) = (Rc::downgrade(self), Rc::downgrade(nudge));
        let (inner, component) = (inner.clone(), component.clone());
        // At once for a window that is gone, see the top of this file.
        let after = if self.left_behind.get().is_some() { Duration::ZERO } else { SETTLE_TIME };
        self.timer.start(slint::TimerMode::Repeated, after, move || {
            let (Some(resting), Some(nudge)) = (resting.upgrade(), nudge.upgrade()) else { return };
            if let (Some(inner), Some(component)) = (inner.upgrade(), component.upgrade()) {
                resting.look(&nudge, inner, &component);
            } else {
                resting.timer.stop();
            }
        });
    }

    fn look<C>(&self, nudge: &CursorNudge, inner: Rc<Inner>, component: &C)
    where
        C: slint::ComponentHandle,
        for<'a> ui::WaylandCompositor<'a>: slint::Global<'a, C>,
    {
        let on_toplevel = nudge.position_in(&inner, component);
        if let Some((id, _)) = on_toplevel {
            let waits = self.waits.get();
            if waits < MAX_WAITS && inner.core.borrow().state.is_changing(id) {
                self.waits.set(waits + 1);
                // The timer may have been started to look at once, for a window that went before the
                // mouse came to this one. It must not go on without a pause.
                self.timer.set_interval(SETTLE_TIME);
                return;
            }
        }
        // Before the motion, which can lead to the next change.
        self.timer.stop();
        // The user still holds a button that went down in a window that is gone. Nobody has that press,
        // so Slint does not report the pointer with the release: that is when to look.
        if inner.core.borrow().state.button_outlives_window {
            return;
        }
        let left_behind = self.left_behind.take().filter(|_| nudge.is_mouse_in(&inner, component));
        let position = on_toplevel.map(|(_, position)| position).or(left_behind);
        // While a button is down, the pointer belongs to what got the press. Slint reports it
        // again by itself with the release.
        let Some((x, y)) = position.filter(|_| inner.core.borrow().state.is_pointer_free()) else { return };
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
            self.left_behind.set(None);
            nudge.pointer_moved(compositor, id, x, y);
        } else if x.is_finite() && y.is_finite() {
            compositor.inner.with(|_, state| state.pointer_rests(id, x, y));
            nudge.note_pointer(compositor, id);
        }
    }
}
