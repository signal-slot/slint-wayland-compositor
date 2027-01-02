//! The press a drag begins with, without the surface that got it.
//!
//! smithay 0.7.0 keeps where a press began in the grab of the pointer it makes for the drag, and ends
//! a grab whose surface is gone as soon as the pointer is asked for anything. For a drag, that is a
//! drop with the button still down. But a window may close during a drag that began in it, and a menu
//! nearly always does. [`DragPress`] therefore takes the place of the grab of the press right before
//! smithay starts the drag, which then knows of no surface: see `State::detach_press()`.
//!
//! It also is the grab of a press that has lost its own to a menu which then closed with the button
//! still down, see `State::keep_press()`: that one keeps its surface if the pointer is still there.

use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent, GesturePinchEndEvent,
    GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent, GestureSwipeUpdateEvent, GrabStartData,
    MotionEvent, PointerGrab, PointerInnerHandle, RelativeMotionEvent,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point};

use crate::state::State;

type Handle<'a> = PointerInnerHandle<'a, State>;
type PointerFocus = Option<(WlSurface, Point<f64, Logical>)>;

/// For a drag, a grab that lasts from here to the drag, both within one request. It stays only if
/// smithay refuses the drag, for which it disconnects the client: until the button is up, nobody gets
/// the pointer then. After a menu it lasts until the button is up.
pub struct DragPress(GrabStartData<State>);

impl DragPress {
    pub fn new(press: GrabStartData<State>) -> Self {
        Self(GrabStartData { focus: None, ..press })
    }

    /// The press goes on for the surface it is told, or for nobody, when the menu that had the pointer
    /// is closed with the button still down: see `State::keep_press()`.
    pub fn after_menu(press: GrabStartData<State>) -> Self {
        Self(press)
    }
}

impl PointerGrab<State> for DragPress {
    fn motion(&mut self, state: &mut State, handle: &mut Handle<'_>, _: PointerFocus, event: &MotionEvent) {
        handle.motion(state, self.0.focus.clone(), event);
    }

    fn button(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &ButtonEvent) {
        handle.button(state, event);
        if handle.current_pressed().is_empty() {
            // A surface that had it all the time knows where the pointer is.
            let nobody_had_it = self.0.focus.is_none();
            handle.unset_grab(self, state, event.serial, event.time, nobody_had_it);
        }
    }

    fn start_data(&self) -> &GrabStartData<State> {
        &self.0
    }

    fn unset(&mut self, _: &mut State) {}

    // The rest goes to whatever has the pointer.

    fn relative_motion(
        &mut self,
        state: &mut State,
        handle: &mut Handle<'_>,
        focus: PointerFocus,
        event: &RelativeMotionEvent,
    ) {
        handle.relative_motion(state, focus, event);
    }

    fn axis(&mut self, state: &mut State, handle: &mut Handle<'_>, details: AxisFrame) {
        handle.axis(state, details);
    }

    fn frame(&mut self, state: &mut State, handle: &mut Handle<'_>) {
        handle.frame(state);
    }

    fn gesture_swipe_begin(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureSwipeBeginEvent) {
        handle.gesture_swipe_begin(state, event);
    }

    fn gesture_swipe_update(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureSwipeUpdateEvent) {
        handle.gesture_swipe_update(state, event);
    }

    fn gesture_swipe_end(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureSwipeEndEvent) {
        handle.gesture_swipe_end(state, event);
    }

    fn gesture_pinch_begin(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GesturePinchBeginEvent) {
        handle.gesture_pinch_begin(state, event);
    }

    fn gesture_pinch_update(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GesturePinchUpdateEvent) {
        handle.gesture_pinch_update(state, event);
    }

    fn gesture_pinch_end(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GesturePinchEndEvent) {
        handle.gesture_pinch_end(state, event);
    }

    fn gesture_hold_begin(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureHoldBeginEvent) {
        handle.gesture_hold_begin(state, event);
    }

    fn gesture_hold_end(&mut self, state: &mut State, handle: &mut Handle<'_>, event: &GestureHoldEndEvent) {
        handle.gesture_hold_end(state, event);
    }
}
