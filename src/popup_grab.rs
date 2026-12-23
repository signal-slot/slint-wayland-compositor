//! The pointer while a popup of a client has a grab, like a menu that a click elsewhere closes.
//!
//! This is smithay's grab with one exception: the windows of an input method get the pointer as
//! if there was no grab. The popup may hold the text field that an on-screen keyboard types
//! into, which a click on one of the keys must not close.

use smithay::desktop::{PopupGrab, PopupPointerGrab};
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
}

impl PointerGrabOfPopup {
    pub fn new(popup: PopupGrab<State>) -> Self {
        Self { grab: PopupPointerGrab::new(&popup), popup }
    }

    /// Whether the popup is still there and belongs to another client than the surface.
    pub fn is_of_another_client(&self, surface: &WlSurface) -> bool {
        !self.popup.has_ended()
            && self.popup.current_grab().is_some_and(|popup| !popup.id().same_client_as(&surface.id()))
    }

    /// Whether what happens at this focus is none of the grab's business.
    fn spares(&self, focus: &PointerFocus) -> bool {
        // A grab that has ended still has to be cleaned up, which smithay does.
        !self.popup.has_ended()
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
        } else {
            self.grab.motion(state, handle, focus, event);
        }
    }

    fn button(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &ButtonEvent) {
        if self.spares(&handle.current_focus()) {
            handle.button(state, event);
        } else {
            self.grab.button(state, handle, event);
        }
    }

    fn start_data(&self) -> &GrabStartData<State> {
        self.grab.start_data()
    }

    fn unset(&mut self, state: &mut State) {
        self.grab.unset(state);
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
