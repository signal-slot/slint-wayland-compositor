//! What a drag rests on goes or changes without a motion: its target is told where the drag is by
//! then, once. And buttons that count as down after a drag that was given up, because the window
//! that would have told of their release is gone.

use std::sync::mpsc::channel;

use wayland_client::protocol::wl_data_device_manager::DndAction;

use super::*;
use crate::client::State;

const BTN_RIGHT: u32 = 0x111;

/// A press in the first of two windows of 200x100, at 0,0 and 300,0, can become a drag over the
/// second.
struct Scene {
    fixture: Fixture,
    source: Client,
    one: Toplevel,
    target: Client,
    two: Toplevel,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, 300.0, 0.0);
        Self { fixture, source, one, target, two }
    }

    /// Drags to a position of the UI, which is on the second window. That takes what is dragged.
    fn drag_to(&self, x: f32, y: f32) {
        drag_with_icon(&self.fixture, &self.source, &self.one);
        // The UI tells positions to the item that got the press.
        self.fixture.compositor.pointer_motion(self.one.id, x, y);
        self.fixture.wait("the drag over the target", || !self.told().is_empty());
        self.fixture.settle();
    }

    /// What the target was told about the drag.
    fn told(&self) -> Vec<String> {
        self.target.log(|log| log.drag.clone())
    }

    fn release(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the drag to end", || !self.fixture.drag.borrow().active);
        self.fixture.settle();
    }

    /// Releases the button, which drops on what the drag is on by then.
    fn expect_drop(&self) {
        self.release();
        assert_eq!(self.target.log(|log| log.dropped.clone()), ["dragged"]);
        assert_eq!(self.source.log(|log| log.drag_ends.clone()), ["performed", "finished"]);
        assert!(self.source.is_connected() && self.target.is_connected());
    }
}

/// The drag rests on something of 40x40 at 50,20 of the target, which then goes.
fn goes(show: fn(&mut State, &QueueHandle<State>), remove: fn(&mut State)) {
    let scene = Scene::new();
    let Scene { fixture, target, .. } = &scene;
    target.run(show);
    fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    scene.drag_to(360.0, 30.0);
    assert_eq!(scene.told(), ["enter 10 10"]);

    target.run(move |state, _| remove(state));
    fixture.wait_for_toplevel("two", |t| t.views.len() == 1);
    fixture.settle();
    assert_eq!(scene.told(), ["enter 10 10", "leave", "enter 60 30"]);
    scene.expect_drop();
    assert_eq!(scene.told(), ["enter 10 10", "leave", "enter 60 30", "drop", "leave"]);
}

pub fn subsurface() {
    goes(
        |state, qh| state.add_subsurface(qh, 50, 20, 40, 40, RED),
        |state| {
            state.destroy_subsurface_role();
            state.destroy_subsurface();
            state.commit();
        },
    );
}

/// Without a word about the role, and without a commit.
pub fn surface_of_a_subsurface() {
    goes(|state, qh| state.add_subsurface(qh, 50, 20, 40, 40, RED), State::destroy_subsurface);
}

pub fn popup() {
    goes(|state, qh| state.open_popup(qh, 50, 20, 40, 40, RED), State::close_popup);
}

/// Many programs draw whenever a drag moves over them. Were they told of it for that, it would
/// never end.
pub fn redrawing_target_is_told_nothing() {
    let scene = Scene::new();
    scene.drag_to(360.0, 30.0);
    scene.fixture.drag.borrow_mut().position = None;
    for color in [RED, BLUE, RED, BLUE, RED] {
        scene.target.run(move |state, qh| state.paint(qh, 200, 100, color));
        scene.fixture.wait_for_toplevel("two", |t| color_of(t) == color);
        scene.fixture.settle();
    }
    assert_eq!(scene.told(), ["enter 60 30"]);
    // Nor is the UI told that something was moved.
    assert_eq!(scene.fixture.drag.borrow().position, None);
    scene.expect_drop();
}

/// Nor may it go on forever if the drag really is elsewhere on the window each time. What the
/// target was not told anymore, it is before the drop.
pub fn target_that_moves_its_content_is_told_a_few_times() {
    let scene = Scene::new();
    scene.drag_to(360.0, 30.0);
    for x in 1..=6 {
        scene.target.run(move |state, _| state.set_window_geometry(x, 0, 200 - x, 100));
        scene.fixture.wait_for_toplevel("two", |t| t.width == (200 - x) as f32);
        scene.fixture.settle();
    }
    let few = ["enter 60 30", "motion 61 30", "motion 62 30", "motion 63 30"];
    assert_eq!(scene.told(), few);
    scene.expect_drop();
    assert_eq!(scene.told(), [&few[..], &["motion 66 30", "drop", "leave"]].concat());
}

/// Nobody tells that the button of the drag went up. That must not keep the others from clients.
pub fn window_of_the_press_leaves_other_buttons() {
    let scene = Scene::new();
    let Scene { fixture, source, target, two, .. } = &scene;
    let compositor = &fixture.compositor;
    scene.drag_to(350.0, 60.0);
    source.run(|state, _| state.close());
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    compositor.key("\u{1b}", true);
    compositor.key("\u{1b}", false);
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    compositor.pointer_motion(two.id, 61.0, 71.0);
    fixture.settle();

    let mut expected = vec![PointerEvent::Enter(61.0, 71.0), PointerEvent::Button(BTN_RIGHT, true)];
    compositor.pointer_button(BTN_RIGHT, true);
    fixture.wait("the press", || target.log(|log| log.pointer.len() == 2));
    assert_eq!(target.log(|log| log.pointer.clone()), expected);
    // Should somebody tell of the other one after all, that changes nothing.
    compositor.pointer_button(BTN_LEFT, false);
    compositor.pointer_button(BTN_RIGHT, false);
    compositor.pointer_axis(0.0, -60.0);
    compositor.pointer_motion(two.id, 62.0, 72.0);
    fixture.wait("the motion", || target.log(|log| log.pointer.contains(&PointerEvent::Motion(62.0, 72.0))));
    fixture.settle();
    expected.push(PointerEvent::Button(BTN_RIGHT, false));
    let pointer = target.log(|log| log.pointer.clone());
    assert_eq!(pointer[..3], expected);
    assert!(matches!(pointer[3], PointerEvent::Axis(0, distance) if distance > 0.0), "{pointer:?}");
    assert_eq!(pointer[4..], [PointerEvent::Motion(62.0, 72.0)]);
    assert_eq!(scene.told(), ["enter 50 60", "leave"]);
    assert!(target.log(|log| log.dropped.is_empty()));
    assert!(target.is_connected());
}

/// The surface that got the press goes while the source does not read, and so was not told yet
/// that the target takes nothing anymore. That is no drop.
pub fn subsurface_of_the_press_with_a_busy_source() {
    let scene = Scene::new();
    let Scene { fixture, source, one, target, .. } = &scene;
    let (sender, receiver) = channel();
    source.run(move |state, qh| {
        state.add_subsurface(qh, 50, 20, 40, 40, BLUE);
        sender.send(state.subsurface().clone()).unwrap();
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let pressed = receiver.recv().unwrap();
    fixture.compositor.pointer_motion(one.id, 60.0, 30.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || source.log(|log| log.pointer.len() == 2));
    source.run(|state, qh| {
        let origin = state.subsurface().clone();
        state.start_drag_from(qh, "dragged", &origin, None, state.button_serial());
    });
    fixture.wait("the drag", || fixture.drag.borrow().active);
    fixture.compositor.pointer_motion(one.id, 350.0, 60.0);
    fixture.wait("the drag over the target", || !scene.told().is_empty());
    fixture.settle();

    let (go_on, may_go_on) = channel::<()>();
    let (busy, is_busy) = channel();
    source.run(move |_, _| {
        busy.send(()).unwrap();
        let _ = may_go_on.recv();
    });
    fixture.wait("the source to be busy", || is_busy.try_recv().is_ok());
    let (done, is_done) = channel();
    target.run(move |state, _| {
        state.change_drag_action(500);
        state.set_drag_action(DndAction::empty());
        done.send(()).unwrap();
    });
    fixture.wait("the target to change its mind", || is_done.try_recv().is_ok());
    fixture.settle();

    pressed.destroy();
    source.connection.flush().expect("the source to be connected");
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    fixture.compositor.pointer_motion(one.id, 351.0, 60.0);
    fixture.settle();
    assert_eq!(scene.told(), ["enter 50 60", "motion 51 60"]);
    assert!(fixture.drag.borrow().active);
    drop(go_on);
    scene.release();
    assert_eq!(scene.told(), ["enter 50 60", "motion 51 60", "leave"]);
    fixture.wait("the source to be told", || source.log(|log| !log.drag_ends.is_empty()));
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled"]);
    assert!(source.is_connected() && target.is_connected());
}
