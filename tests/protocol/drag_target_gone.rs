//! What a drag rests on goes without a motion: its target is told what the drag is on by then. If
//! it only changes, the target is told nothing. And buttons that count as down after a drag that was given up, because the window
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

/// Nor is it told if the drag is elsewhere on the same surface by then, until the user moves it.
pub fn target_that_moves_its_content_is_told_with_the_next_motion() {
    let scene = Scene::new();
    scene.drag_to(360.0, 30.0);
    for x in 1..=6 {
        scene.target.run(move |state, _| state.set_window_geometry(x, 0, 200 - x, 100));
        scene.fixture.wait_for_toplevel("two", |t| t.width == (200 - x) as f32);
        scene.fixture.settle();
    }
    assert_eq!(scene.told(), ["enter 60 30"]);
    scene.fixture.compositor.pointer_motion(scene.one.id, 361.0, 30.0);
    scene.fixture.settle();
    assert_eq!(scene.told(), ["enter 60 30", "motion 67 30"]);
    scene.expect_drop();
    assert_eq!(scene.told(), ["enter 60 30", "motion 67 30", "drop", "leave"]);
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

    let busy = fixture.keep_busy(source);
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
    drop(busy);
    scene.release();
    assert_eq!(scene.told(), ["enter 50 60", "motion 51 60", "leave"]);
    fixture.wait("the source to be told", || source.log(|log| !log.drag_ends.is_empty()));
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled"]);
    assert!(source.is_connected() && target.is_connected());
}

/// A client with two windows of 200x100 drags something without a source from the first, at 0,0.
/// Only this client is told of it, whether or not that window is still there. Its other window is
/// at 300,0, and one of another client at 600,0.
struct Within {
    fixture: Fixture,
    client: Client,
    one: Toplevel,
    two: Toplevel,
    other: Client,
    three: Toplevel,
}

impl Within {
    fn dragging() -> Self {
        let fixture = Fixture::new();
        let (client, two) = fixture.client_with_window("two", 200, 100, BLUE);
        // The one made last is the one the client drags from and closes.
        client.run(|state, qh| state.show(qh, "one", 200, 100, RED));
        let one = fixture.wait_for_toplevel("one", |t| t.width == 200.0 && !t.views.is_empty());
        let (other, three) = fixture.client_with_window("three", 200, 100, RED);
        for (id, x) in [(one.id, 0.0), (two.id, 300.0), (three.id, 600.0)] {
            fixture.compositor.set_item_position(id, x, 0.0);
        }
        fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
        client.run(|state, _| state.start_drag_within());
        fixture.wait("the drag", || fixture.drag.borrow().active);
        Self { fixture, client, one, two, other, three }
    }

    fn close_window_of_the_press(&self) {
        self.client.run(|state, _| state.close());
        self.fixture.wait("the window to go", || self.fixture.toplevel("one").is_none());
        self.fixture.settle();
    }

    fn move_to(&self, window: &Toplevel, x: f32, y: f32) {
        self.fixture.compositor.pointer_motion(window.id, x, y);
        self.fixture.settle();
    }

    fn told(&self) -> Vec<String> {
        self.client.log(|log| log.drag.clone())
    }

    /// Releases the button over the second window at 70,80, where the drag is. The pointer is there
    /// then, and works.
    fn expect_end(&self) {
        let Self { fixture, client, two, other, .. } = self;
        let before = client.log(|log| log.pointer.len());
        fixture.compositor.pointer_button(BTN_LEFT, false);
        fixture.wait("the drag to end", || !fixture.drag.borrow().active);
        fixture.settle();
        assert_eq!(self.told().last().map(String::as_str), Some("leave"));
        let told = self.told().len();
        self.move_to(two, 71.0, 81.0);
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.compositor.pointer_button(BTN_LEFT, false);
        fixture.settle();
        let expected = [
            PointerEvent::Enter(70.0, 80.0),
            PointerEvent::Motion(71.0, 81.0),
            PointerEvent::Button(BTN_LEFT, true),
            PointerEvent::Button(BTN_LEFT, false),
        ];
        assert_eq!(client.log(|log| log.pointer[before..].to_vec()), expected);
        assert_eq!(self.told().len(), told);
        assert!(other.log(|log| log.drag.is_empty()));
        assert!(client.is_connected() && other.is_connected());
    }
}

/// The window goes before the drag is on another one of its client.
pub fn window_of_a_drag_without_a_source() {
    let scene = Within::dragging();
    let Within { one, two, three, .. } = &scene;
    scene.move_to(one, 20.0, 60.0);
    scene.close_window_of_the_press();
    assert_eq!(scene.told(), ["enter 20 60 without an offer", "leave"]);
    scene.move_to(two, 50.0, 60.0);
    scene.move_to(two, 60.0, 70.0);
    scene.move_to(three, 50.0, 60.0);
    scene.move_to(two, 70.0, 80.0);
    let expected = [
        "enter 20 60 without an offer",
        "leave",
        "enter 50 60 without an offer",
        "motion 60 70",
        "leave",
        "enter 70 80 without an offer",
    ];
    assert_eq!(scene.told(), expected);
    scene.expect_end();
    assert_eq!(scene.told().len(), expected.len() + 1);
}

/// The window goes while the drag is on another one of its client.
pub fn window_of_a_drag_without_a_source_that_is_elsewhere() {
    let scene = Within::dragging();
    let Within { one, two, three, .. } = &scene;
    // Until the window is gone, the UI tells positions to the item that got the press.
    scene.move_to(one, 350.0, 60.0);
    scene.close_window_of_the_press();
    assert_eq!(scene.told(), ["enter 50 60 without an offer"]);
    scene.move_to(two, 60.0, 70.0);
    scene.move_to(three, 50.0, 60.0);
    scene.move_to(two, 70.0, 80.0);
    let expected = ["enter 50 60 without an offer", "motion 60 70", "leave", "enter 70 80 without an offer"];
    assert_eq!(scene.told(), expected);
    scene.expect_end();
    assert_eq!(scene.told().len(), expected.len() + 1);
}
