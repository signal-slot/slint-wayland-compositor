//! Drags over clients that know `wl_data_device` from before version 3 only. libwayland aborts a
//! program that gets an event its version does not have.

use super::client::{Client, PointerEvent};
use super::{Fixture, BLUE, BTN_LEFT, RED};

/// A window text is dragged from, and next to it one that is dragged over.
struct Scene {
    fixture: Fixture,
    source: Client,
    one: u32,
    target: Client,
    two: u32,
}

/// Where the second window is, seen from the first.
const LEFT: f32 = 300.0;

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, LEFT, 0.0);
        Self { fixture, source, one: one.id, target, two: two.id }
    }

    fn press(&self) {
        self.move_to(10.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        let pressed = Some(PointerEvent::Button(BTN_LEFT, true));
        self.fixture.wait("the button", || self.source.log(|log| log.pointer.last().cloned()) == pressed);
    }

    fn start_drag(&self) {
        self.press();
        self.source.run(|state, qh| state.start_drag(qh, "dragged"));
        self.fixture.wait("the drag", || self.fixture.drag.borrow().active);
    }

    /// Like a UI, which reports the pointer to the window the button went down in.
    fn move_to(&self, x: f32) {
        self.fixture.compositor.pointer_motion(self.one, x, 60.0);
    }

    fn drop(&self) {
        // The answers of the target have to be there.
        self.fixture.settle();
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the drag to end", || !self.fixture.drag.borrow().active);
    }

    fn drag_of(&self, client: &Client) -> Vec<String> {
        // Long enough for what must not come.
        self.fixture.settle();
        assert!(client.is_connected());
        assert_eq!(client.log(|log| log.too_new.clone()), [""; 0]);
        client.log(|log| log.drag.clone())
    }

    fn expect_nothing_told(&self, client: &Client) {
        assert_eq!(self.drag_of(client), [""; 0]);
        assert_eq!(client.log(|log| log.offered_types.clone()), [""; 0]);
    }

    fn expect_pointer_at(&self, client: &Client, x: f64) {
        let there = Some(PointerEvent::Enter(x, 60.0));
        self.fixture.wait("the pointer to come back", || client.log(|log| log.pointer.last().cloned()) == there);
    }
}

pub fn old_client_is_told_nothing_of_a_drag() {
    for version in [1, 2] {
        let scene = Scene::new();
        scene.target.run(move |state, qh| state.use_data_device_version(qh, version));
        let (new, three) = scene.fixture.client_with_window("three", 200, 100, RED);
        scene.fixture.compositor.set_item_position(three.id, 600.0, 0.0);
        scene.fixture.settle();

        scene.start_drag();
        scene.move_to(LEFT + 50.0);
        scene.move_to(LEFT + 55.0);
        scene.expect_nothing_told(&scene.target);
        // Dropped there, it is dropped nowhere. The pointer comes back without being moved.
        scene.drop();
        scene.expect_pointer_at(&scene.target, 55.0);
        scene.expect_nothing_told(&scene.target);
        // As one that works, which a click shows.
        scene.fixture.compositor.pointer_button(BTN_LEFT, true);
        scene.fixture.compositor.pointer_button(BTN_LEFT, false);
        let released = Some(PointerEvent::Button(BTN_LEFT, false));
        scene.fixture.wait("the click", || scene.target.log(|log| log.pointer.last().cloned()) == released);

        // The next drag goes across it to a client that knows more.
        scene.start_drag();
        scene.move_to(LEFT + 50.0);
        scene.move_to(650.0);
        assert_eq!(scene.drag_of(&new), ["enter 50 60"]);
        scene.drop();
        scene.fixture.wait("the text", || new.log(|log| log.dropped == ["dragged"]));
        assert_eq!(scene.drag_of(&new), ["enter 50 60", "drop", "leave"]);
        scene.expect_nothing_told(&scene.target);
        scene.fixture.compositor.pointer_motion(scene.two, 20.0, 60.0);
        scene.expect_pointer_at(&scene.target, 20.0);
    }
}

pub fn old_device_next_to_a_new_one_is_enough() {
    let scene = Scene::new();
    scene.target.run(|state, qh| state.add_data_device(qh, 1));
    scene.fixture.settle();
    scene.start_drag();
    scene.move_to(LEFT + 50.0);
    scene.expect_nothing_told(&scene.target);
    scene.drop();
    scene.expect_pointer_at(&scene.target, 50.0);
}

pub fn old_device_made_during_a_drag() {
    let scene = Scene::new();
    scene.start_drag();
    scene.move_to(LEFT + 50.0);
    assert_eq!(scene.drag_of(&scene.target), ["enter 50 60"]);
    scene.target.run(|state, qh| state.add_data_device(qh, 1));
    scene.fixture.settle();
    // Both devices are told that it is over, which every version knows.
    scene.move_to(LEFT + 55.0);
    assert_eq!(scene.drag_of(&scene.target), ["enter 50 60", "leave", "leave"]);
    scene.move_to(10.0);
    scene.move_to(LEFT + 60.0);
    assert_eq!(scene.drag_of(&scene.target), ["enter 50 60", "leave", "leave"]);
    scene.drop();
    scene.expect_pointer_at(&scene.target, 60.0);
}

pub fn client_without_a_device_can_make_one_during_a_drag() {
    let scene = Scene::new();
    scene.target.run(|state, _| state.release_data_device());
    scene.fixture.settle();
    scene.start_drag();
    scene.move_to(LEFT + 50.0);
    scene.expect_nothing_told(&scene.target);
    scene.target.run(|state, qh| state.add_data_device(qh, 3));
    scene.fixture.settle();
    // It is told that the drag entered, and not only how it moves.
    scene.move_to(LEFT + 55.0);
    assert_eq!(scene.drag_of(&scene.target), ["enter 55 60"]);
    scene.drop();
    scene.fixture.wait("the text", || scene.target.log(|log| log.dropped == ["dragged"]));
}

pub fn old_client_drags_to_others_but_not_to_itself() {
    let scene = Scene::new();
    scene.source.run(|state, qh| state.use_data_device_version(qh, 1));
    scene.fixture.settle();
    scene.start_drag();
    scene.move_to(20.0);
    scene.expect_nothing_told(&scene.source);
    scene.move_to(LEFT + 50.0);
    assert_eq!(scene.drag_of(&scene.target), ["enter 50 60"]);
    scene.move_to(30.0);
    scene.drop();
    scene.expect_pointer_at(&scene.source, 30.0);
    scene.expect_nothing_told(&scene.source);
}

pub fn drag_without_a_source_is_told_to_its_old_client() {
    let scene = Scene::new();
    scene.source.run(|state, qh| state.use_data_device_version(qh, 1));
    scene.fixture.settle();
    scene.press();
    scene.source.run(|state, _| state.start_drag_within());
    scene.fixture.wait("the drag", || scene.fixture.drag.borrow().active);
    scene.move_to(20.0);
    scene.move_to(30.0);
    assert_eq!(scene.drag_of(&scene.source), ["enter 20 60 without an offer", "motion 30 60"]);
    scene.move_to(LEFT + 50.0);
    scene.expect_nothing_told(&scene.target);
    scene.drop();
    scene.expect_pointer_at(&scene.target, 50.0);
}

pub fn pointer_that_left_does_not_come_back_after_a_drag() {
    let scene = Scene::new();
    scene.target.run(|state, qh| state.use_data_device_version(qh, 1));
    scene.fixture.settle();
    scene.start_drag();
    scene.move_to(LEFT + 50.0);
    scene.fixture.compositor.pointer_leave();
    scene.drop();
    scene.expect_nothing_told(&scene.target);
    assert!(scene.target.log(|log| log.pointer.is_empty()));
}
