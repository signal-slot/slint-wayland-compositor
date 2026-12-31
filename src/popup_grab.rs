//! The pointer while a popup of a client has a grab, like a menu that a click elsewhere closes.
//!
//! This is smithay's grab with one exception: the windows of an input method get the pointer as
//! if there was no grab. The popup may hold the text field that an on-screen keyboard types
//! into, which a click on one of the keys must not close.
//!
//! And smithay gives the keyboard back to the window of the popup when the grab ends, whatever has
//! been activated meanwhile. `State::end_keyboard_grab()` therefore ends that of the keyboard
//! first, wherever smithay is about to, which then finds nothing left to do.
//!
//! Every menu that opens in another one gets a grab of its own, which takes the place of the one
//! before. That one must leave the keyboard alone then: it would take the new grab of the
//! keyboard for its own if the client names the same serial for both, as it does for a submenu
//! that opens without another click.
//!
//! In every other case, whatever takes the pointer from this grab closes the menu: smithay counts
//! the open menus of all clients together, and disconnects the next client that opens one while
//! another is left.

use std::sync::atomic::{AtomicBool, Ordering};

use smithay::backend::input::ButtonState;
use smithay::desktop::{PopupGrab, PopupPointerGrab, PopupUngrabStrategy};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData,
    MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource as _;
use smithay::utils::{Logical, Point};

use crate::state::{ClientState, State};

type Handle<'a> = PointerInnerHandle<'a, State>;
type PointerFocus = Option<(WlSurface, Point<f64, Logical>)>;

pub struct PointerGrabOfPopup {
    popup: PopupGrab<State>,
    grab: PopupPointerGrab<State>,
    /// Whether the keyboard and the menu are no business of this grab anymore.
    handed_over: AtomicBool,
}

impl PointerGrabOfPopup {
    pub fn new(popup: PopupGrab<State>) -> Self {
        Self { grab: PopupPointerGrab::new(&popup), popup, handed_over: AtomicBool::new(false) }
    }

    /// Leaves the keyboard and the open menus to the grab that is about to take the place of this one.
    pub fn hand_over(&self) {
        self.handed_over.store(true, Ordering::Relaxed);
    }

    /// Whether none of the popups of the grab is there anymore.
    ///
    /// `PopupGrab::has_ended()` is not enough to go by: all grabs of the seat share their popups,
    /// and one that was closed counts until its client has destroyed it, which can take forever.
    /// Asks only the popups, as it is called from within the grab, where the pointer is locked.
    fn is_over(&self) -> bool {
        self.popup.has_ended() || self.popup.current_grab() == self.popup.keyboard_grab_start_data().focus
    }

    /// Whether the popup is still there and belongs to another client than the surface.
    pub fn is_of_another_client(&self, surface: &WlSurface) -> bool {
        !self.is_over() && self.popup.current_grab().is_some_and(|popup| !popup.id().same_client_as(&surface.id()))
    }

    /// The grab, if none of its popups is there anymore.
    pub fn without_popup(&self) -> Option<PopupGrab<State>> {
        self.is_over().then(|| self.popup.clone())
    }

    /// The grab, to close its popups with, as long as there are any.
    pub fn open_menu(&self) -> Option<PopupGrab<State>> {
        (!self.is_over()).then(|| self.popup.clone())
    }

    /// The grab, if a press at this focus closes its menu.
    pub fn closed_by_press(&self, focus: Option<&WlSurface>) -> Option<PopupGrab<State>> {
        let is_spared = focus.is_some_and(|surface| {
            surface.client().is_some_and(|client| ClientState::is_input_method(&client))
                || self.popup.current_grab().is_some_and(|popup| popup.id().same_client_as(&surface.id()))
        });
        self.open_menu().filter(|_| !is_spared)
    }

    /// Whether what happens at this focus is none of the grab's business.
    fn spares(&self, focus: &PointerFocus) -> bool {
        // A grab that is over still has to be cleaned up.
        !self.is_over()
            && focus
                .as_ref()
                .and_then(|(surface, _)| surface.client())
                .is_some_and(|client| ClientState::is_input_method(&client))
    }
}

impl PointerGrab<State> for PointerGrabOfPopup {
    fn motion(&mut self, state: &mut State, handle: &mut Handle<'_>, focus: PointerFocus, event: &MotionEvent) {
        if self.spares(&focus) {
            handle.motion(state, focus, event);
        } else if self.is_over() {
            // Left to itself, smithay gives the pointer to this focus where the pointer was before, and
            // forgets this motion. A finger makes no other one before its press. The keyboard's part
            // ends in unset().
            handle.unset_grab(self, state, event.serial, event.time, false);
            handle.motion(state, focus, event);
        } else {
            self.grab.motion(state, handle, focus, event);
        }
    }

    fn button(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &ButtonEvent) {
        let focus = handle.current_focus();
        if self.spares(&focus) {
            handle.button(state, event);
        } else if self.is_over() {
            // This gives the pointer to what is under it, which then gets the press.
            handle.unset_grab(self, state, event.serial, event.time, true);
            handle.button(state, event);
        } else {
            // A press outside of the client closes the popup.
            let is_outside = !focus.is_some_and(|(surface, _)| {
                self.popup.current_grab().is_some_and(|popup| popup.id().same_client_as(&surface.id()))
            });
            if event.state == ButtonState::Pressed && is_outside {
                state.end_keyboard_grab(&self.popup);
            }
            self.grab.button(state, handle, event);
        }
    }

    fn start_data(&self) -> &GrabStartData<State> {
        self.grab.start_data()
    }

    fn unset(&mut self, state: &mut State) {
        if self.handed_over.load(Ordering::Relaxed) {
            return;
        }
        state.end_keyboard_grab(&self.popup);
        self.grab.unset(state);
        // Nothing else would close the menu anymore, and smithay would take the next one, of any
        // client, for one that was not opened in this.
        if !self.popup.has_ended() {
            state.mark_all_dirty();
        }
        self.popup.ungrab(PopupUngrabStrategy::All);
    }

    // The rest goes to whatever has the pointer.

    fn relative_motion(
        &mut self,
        state: &mut State,
        handle: &mut Handle<'_>,
        focus: PointerFocus,
        event: &RelativeMotionEvent,
    ) {
        self.grab.relative_motion(state, handle, focus, event);
    }

    fn axis(&mut self, state: &mut State, handle: &mut Handle<'_>, details: AxisFrame) {
        self.grab.axis(state, handle, details);
    }

    fn frame(&mut self, state: &mut State, handle: &mut Handle<'_>) {
        self.grab.frame(state, handle);
    }

    fn gesture_swipe_begin(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureSwipeBeginEvent) {
        self.grab.gesture_swipe_begin(state, handle, event);
    }

    fn gesture_swipe_update(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureSwipeUpdateEvent) {
        self.grab.gesture_swipe_update(state, handle, event);
    }

    fn gesture_swipe_end(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureSwipeEndEvent) {
        self.grab.gesture_swipe_end(state, handle, event);
    }

    fn gesture_pinch_begin(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GesturePinchBeginEvent) {
        self.grab.gesture_pinch_begin(state, handle, event);
    }

    fn gesture_pinch_update(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GesturePinchUpdateEvent) {
        self.grab.gesture_pinch_update(state, handle, event);
    }

    fn gesture_pinch_end(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GesturePinchEndEvent) {
        self.grab.gesture_pinch_end(state, handle, event);
    }

    fn gesture_hold_begin(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureHoldBeginEvent) {
        self.grab.gesture_hold_begin(state, handle, event);
    }

    fn gesture_hold_end(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureHoldEndEvent) {
        self.grab.gesture_hold_end(state, handle, event);
    }
}
