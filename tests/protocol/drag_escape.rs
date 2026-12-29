//! Escape gives up a drag: clients get the key and ignore it, so the compositor has to.

use super::*;
use crate::client::Log;

const ESCAPE: &str = "\u{1b}";
const KEY_ESC: u32 = 1;

/// What a client was told about the pointer and the keys.
type Input = (Vec<PointerEvent>, Vec<(u32, bool)>);

/// Two windows next to each other, and a drag with an icon from the first that is over the second,
/// which has said that it takes it: left alone, the release of the button is a drop.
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
        let scene = Self { fixture, source, one, target, two };
        scene.drag_over_target(1);
        scene
    }

    /// Presses in the first window, drags from there and goes to the second, which is told about
    /// a drag for the `nth` time.
    fn drag_over_target(&self, nth: usize) {
        drag_with_icon(&self.fixture, &self.source, &self.one);
        // The UI tells positions to the item that got the press.
        self.fixture.compositor.pointer_motion(self.one.id, 350.0, 60.0);
        let entered = |log: &Log| log.drag.iter().filter(|event| event.starts_with("enter")).count() == nth;
        self.fixture.wait("the drag over the target", || self.target.log(entered));
        self.fixture.settle();
    }

    fn give_keyboard_to_target(&self) {
        self.fixture.compositor.activate(self.two.id);
        self.fixture.wait("the keyboard focus", || self.target.log(|log| log.keyboard_focus));
    }

    /// That of the source and of the target.
    fn input(&self) -> [Input; 2] {
        [&self.source, &self.target].map(|client| client.log(|log| (log.pointer.clone(), log.keys.clone())))
    }

    /// Expects the drag to be over for the UI, the source and the target, without a drop.
    fn expect_given_up(&self) {
        let Self { fixture, source, target, .. } = self;
        fixture.wait("the drag to end", || !fixture.drag.borrow().active);
        assert!(fixture.drag.borrow().icon.is_none());
        fixture.wait("the source to be told", || source.log(|log| !log.drag_ends.is_empty()));
        fixture.wait("the drag to leave", || target.log(|log| log.drag.len() > 1));
        fixture.settle();
        assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled"]);
        assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave"]);
        assert!(target.log(|log| log.dropped.is_empty()));
    }
}

fn buttons(client: &Client) -> Vec<PointerEvent> {
    let is_button = |event: &&PointerEvent| matches!(event, PointerEvent::Button(..));
    client.log(|log| log.pointer.iter().filter(is_button).cloned().collect())
}

pub fn gives_up_a_drag() {
    let scene = Scene::new();
    let Scene { fixture, source, one, target, two } = &scene;
    let compositor = &fixture.compositor;
    let before = scene.input();
    // No client has the keyboard: the key is for the compositor.
    assert!(!source.log(|log| log.keyboard_focus) && !target.log(|log| log.keyboard_focus));
    compositor.key(ESCAPE, true);
    scene.expect_given_up();
    compositor.key(ESCAPE, false);

    // The button is still down. Nobody got its press, as far as clients can tell, so nobody gets
    // the pointer before it is up, wherever it goes.
    compositor.pointer_motion(one.id, 20.0, 30.0);
    compositor.pointer_motion(one.id, 360.0, 70.0);
    fixture.settle();
    assert_eq!(scene.input(), before);
    assert!(!fixture.drag.borrow().active);

    // Nor the release. What is under the pointer then gets it.
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the pointer", || target.log(|log| log.pointer.len() > before[1].0.len()));
    fixture.settle();
    assert_eq!(target.log(|log| log.pointer[before[1].0.len()..].to_vec()), [PointerEvent::Enter(60.0, 70.0)]);
    assert_eq!(scene.input()[0], before[0]);
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled"]);
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave"]);

    // The pointer and the keys work as ever from here on.
    compositor.pointer_motion(two.id, 61.0, 71.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || buttons(target).len() == 2);
    assert_eq!(
        target.log(|log| log.pointer[before[1].0.len() + 1..].to_vec()),
        [PointerEvent::Motion(61.0, 71.0), PointerEvent::Button(BTN_LEFT, true), PointerEvent::Button(BTN_LEFT, false)]
    );
    scene.give_keyboard_to_target();
    compositor.key(ESCAPE, true);
    compositor.key(ESCAPE, false);
    fixture.wait("the keys", || target.log(|log| log.keys.len() == 2));
    assert_eq!(target.log(|log| log.keys.clone()), [(KEY_ESC, true), (KEY_ESC, false)]);

    // And so does the next drag, which is dropped.
    scene.drag_over_target(2);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || target.log(|log| !log.dropped.is_empty()));
    fixture.wait("the source to be told", || source.log(|log| log.drag_ends.len() == 3));
    assert_eq!(target.log(|log| log.dropped.clone()), ["dragged"]);
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave", "enter 50 60", "drop", "leave"]);
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled", "performed", "finished"]);
    assert!(source.is_connected() && target.is_connected());
}

pub fn is_kept_from_clients_until_it_is_up() {
    let scene = Scene::new();
    let Scene { fixture, source, target, .. } = &scene;
    let compositor = &fixture.compositor;
    // The target would get the keys.
    scene.give_keyboard_to_target();
    fixture.settle();
    let before = scene.input();
    compositor.key(ESCAPE, true);
    scene.expect_given_up();
    // The key repeats while it is held, also after the button went up.
    compositor.key(ESCAPE, true);
    compositor.pointer_button(BTN_LEFT, false);
    compositor.key(ESCAPE, true);
    compositor.key(ESCAPE, false);
    fixture.wait("the pointer", || target.log(|log| log.pointer.len() > before[1].0.len()));
    fixture.settle();
    assert!(target.log(|log| log.keys.is_empty()) && source.log(|log| log.keys.is_empty()));
    assert!(buttons(target).is_empty());
    assert_eq!(scene.input()[0], before[0]);

    // The next time it goes down there is nothing to give up.
    compositor.key(ESCAPE, true);
    compositor.key(ESCAPE, false);
    fixture.wait("the keys", || target.log(|log| log.keys.len() == 2));
    assert_eq!(target.log(|log| log.keys.clone()), [(KEY_ESC, true), (KEY_ESC, false)]);

    // Other keys are not held back during a drag, and Escape with one that is down gives it up.
    scene.drag_over_target(2);
    compositor.key("a", true);
    compositor.key(ESCAPE, true);
    compositor.key(ESCAPE, false);
    compositor.key("a", false);
    fixture.wait("the keys", || target.log(|log| log.keys.len() == 4));
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert_eq!(target.log(|log| log.keys[2..].to_vec()), [(KEY_A, true), (KEY_A, false)]);
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled", "cancelled"]);
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave", "enter 50 60", "leave"]);
    assert!(target.log(|log| log.dropped.is_empty()));
    assert!(buttons(target).is_empty());
}

pub fn gives_up_a_drag_without_a_source() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    compositor.set_item_position(one.id, 0.0, 0.0);
    compositor.activate(one.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    // The client draws in answer to being active. After the press, the drag would enter where it began.
    fixture.settle();
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || buttons(&client).len() == 1);
    client.run(|state, _| state.start_drag_within());
    fixture.wait("the drag", || fixture.drag.borrow().active);
    compositor.pointer_motion(one.id, 20.0, 60.0);
    fixture.wait("the drag over the window", || client.log(|log| !log.drag.is_empty()));
    fixture.settle();
    let pointer = client.log(|log| log.pointer.clone());

    compositor.key(ESCAPE, true);
    compositor.key(ESCAPE, false);
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    fixture.wait("the drag to leave", || client.log(|log| log.drag.len() > 1));
    compositor.pointer_motion(one.id, 30.0, 60.0);
    fixture.settle();
    assert_eq!(client.log(|log| log.drag.clone()), ["enter 20 60 without an offer", "leave"]);
    assert_eq!(client.log(|log| log.pointer.clone()), pointer);
    assert!(client.log(|log| log.keys.is_empty() && log.drag_ends.is_empty()));

    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the pointer", || client.log(|log| log.pointer.len() > pointer.len()));
    fixture.settle();
    assert_eq!(client.log(|log| log.pointer[pointer.len()..].to_vec()), [PointerEvent::Enter(30.0, 60.0)]);

    // The next press is one, and can become a drag again.
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || buttons(&client).len() == 2);
    client.run(|state, _| state.start_drag_within());
    fixture.wait("the next drag", || fixture.drag.borrow().active);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the next drag to end", || !fixture.drag.borrow().active);
    assert!(client.is_connected());
}

pub fn is_a_key_without_a_drag() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    compositor.activate(one.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    // Also while a button is down that is no drag.
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.key(ESCAPE, true);
    compositor.key(ESCAPE, false);
    compositor.pointer_motion(one.id, 20.0, 10.0);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the release", || buttons(&client).len() == 2);
    assert_eq!(client.log(|log| log.keys.clone()), [(KEY_ESC, true), (KEY_ESC, false)]);
    let expected = [
        PointerEvent::Enter(10.0, 10.0),
        PointerEvent::Button(BTN_LEFT, true),
        PointerEvent::Motion(20.0, 10.0),
        PointerEvent::Button(BTN_LEFT, false),
    ];
    assert_eq!(client.log(|log| log.pointer.clone()), expected);
}

/// Clicks on the second window and expects that client to get the click, although nobody told
/// that the button of the drag went up: the item that would have is gone with its window.
fn expect_click_on_target(scene: &Scene) {
    let Scene { fixture, target, two, .. } = scene;
    let compositor = &fixture.compositor;
    compositor.pointer_motion(two.id, 61.0, 71.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || buttons(target).len() == 2);
    fixture.settle();
    assert_eq!(buttons(target), [PointerEvent::Button(BTN_LEFT, true), PointerEvent::Button(BTN_LEFT, false)]);
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave"]);
    assert!(target.log(|log| log.dropped.is_empty()));
    assert!(target.is_connected());
}

fn close_window_of_the_press(scene: &Scene) {
    scene.source.run(|state, _| state.close());
    scene.fixture.wait("the window of the press to go", || scene.fixture.toplevel("one").is_none());
    scene.fixture.settle();
}

/// A press whose window is gone is over, as its item will not tell when the button goes up: what
/// is under the pointer gets it, as after any other press.
fn expect_pointer_on_target(scene: &Scene) {
    let Scene { fixture, target, two, .. } = scene;
    fixture.compositor.pointer_motion(two.id, 60.0, 70.0);
    fixture.wait("the pointer", || target.log(|log| log.pointer.len() == 2));
    // It came where the drag was, without waiting for a motion.
    assert_eq!(
        target.log(|log| log.pointer.clone()),
        [PointerEvent::Enter(50.0, 60.0), PointerEvent::Motion(60.0, 70.0)]
    );
}

pub fn window_of_the_press_goes_after_it() {
    let scene = Scene::new();
    scene.fixture.compositor.key(ESCAPE, true);
    scene.expect_given_up();
    scene.fixture.compositor.key(ESCAPE, false);
    close_window_of_the_press(&scene);
    expect_pointer_on_target(&scene);
    expect_click_on_target(&scene);
}

/// The same end of a drag without the key.
pub fn window_of_the_press_goes_after_the_source() {
    let scene = Scene::new();
    scene.source.run(|state, _| state.sources[0].destroy());
    scene.fixture.wait("the drag to end", || !scene.fixture.drag.borrow().active);
    scene.fixture.wait("the drag to leave", || scene.target.log(|log| log.drag.len() > 1));
    close_window_of_the_press(&scene);
    expect_pointer_on_target(&scene);
    expect_click_on_target(&scene);
}

pub fn window_of_the_press_goes_before_it() {
    let scene = Scene::new();
    close_window_of_the_press(&scene);
    // The drag goes on without the window.
    assert!(scene.fixture.drag.borrow().active);
    scene.fixture.compositor.key(ESCAPE, true);
    scene.expect_given_up();
    scene.fixture.compositor.key(ESCAPE, false);
    // The button stays down for now, so nobody gets the pointer.
    scene.fixture.compositor.pointer_motion(scene.two.id, 60.0, 70.0);
    scene.fixture.settle();
    assert!(scene.target.log(|log| log.pointer.is_empty()));
    expect_click_on_target(&scene);
}

/// The button is down, but the press is over: its client can do nothing with it anymore.
pub fn leaves_no_press_to_move_or_drag_with() {
    let scene = Scene::new();
    let Scene { fixture, source, target, .. } = &scene;
    let compositor = &fixture.compositor;
    compositor.key(ESCAPE, true);
    scene.expect_given_up();
    compositor.key(ESCAPE, false);

    source.run(|state, _| state.start_move(state.button_serial()));
    source.run(|state, qh| state.start_drag(qh, "again"));
    fixture.settle();
    assert!(!fixture.drag.borrow().active);
    assert!(!fixture.toplevel("one").expect("the window").moving);
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave"]);

    compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert!(buttons(target).is_empty());
    assert_eq!(buttons(source), [PointerEvent::Button(BTN_LEFT, true)]);
    assert!(source.is_connected() && target.is_connected());
}

/// A window whose client has an old data device is told nothing of a drag, and so smithay does
/// not know that the pointer is on it. It gets the pointer back when the button is up, without
/// another motion, however the drag ended.
pub fn gives_the_pointer_back_to_a_window_kept_from_the_drag() {
    for with_escape in [true, false] {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        let compositor = &fixture.compositor;
        compositor.set_item_position(one.id, 0.0, 0.0);
        compositor.set_item_position(two.id, 300.0, 0.0);
        target.run(|state, qh| state.use_data_device_version(qh, 1));
        fixture.settle();
        drag_with_icon(&fixture, &source, &one);
        compositor.pointer_motion(one.id, 350.0, 60.0);
        fixture.settle();
        assert!(target.log(|log| log.drag.is_empty() && log.pointer.is_empty()));

        if with_escape {
            compositor.key(ESCAPE, true);
            compositor.key(ESCAPE, false);
        } else {
            source.run(|state, _| state.sources[0].destroy());
        }
        fixture.wait("the drag to end", || !fixture.drag.borrow().active);
        // Not before the button is up.
        fixture.settle();
        assert!(target.log(|log| log.pointer.is_empty()));
        compositor.pointer_button(BTN_LEFT, false);
        fixture.wait("the pointer to come back", || target.log(|log| !log.pointer.is_empty()));
        // A click without a motion arrives.
        compositor.pointer_button(BTN_LEFT, true);
        compositor.pointer_button(BTN_LEFT, false);
        fixture.wait("the click", || buttons(&target).len() == 2);
        fixture.settle();
        let expected = [
            PointerEvent::Enter(50.0, 60.0),
            PointerEvent::Button(BTN_LEFT, true),
            PointerEvent::Button(BTN_LEFT, false),
        ];
        assert_eq!(target.log(|log| log.pointer.clone()), expected);
        assert!(target.log(|log| log.drag.is_empty() && log.too_new.is_empty()));
        assert_eq!(buttons(&source), [PointerEvent::Button(BTN_LEFT, true)]);
        assert!(source.is_connected() && target.is_connected());
    }
}

/// An Escape that went down for a client before the drag began is that client's key: what an
/// application passes on of its repetition gives up nothing, and the client gets the release.
pub fn held_since_before_the_drag_stays_with_its_client() {
    let fixture = Fixture::new();
    let (source, one) = fixture.client_with_window("one", 200, 100, RED);
    let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let compositor = &fixture.compositor;
    compositor.set_item_position(one.id, 0.0, 0.0);
    compositor.set_item_position(two.id, 300.0, 0.0);
    compositor.activate(two.id);
    fixture.wait("the keyboard focus", || target.log(|log| log.keyboard_focus));
    compositor.key(ESCAPE, true);
    fixture.wait("the key", || target.log(|log| log.keys.len() == 1));

    drag_with_icon(&fixture, &source, &one);
    compositor.pointer_motion(one.id, 350.0, 60.0);
    fixture.wait("the drag over the target", || target.log(|log| !log.drag.is_empty()));
    fixture.settle();
    compositor.key(ESCAPE, true);
    fixture.settle();
    assert!(fixture.drag.borrow().active);
    compositor.key(ESCAPE, false);
    fixture.wait("the release", || target.log(|log| log.keys.len() == 2));
    assert_eq!(target.log(|log| log.keys.clone()), [(KEY_ESC, true), (KEY_ESC, false)]);
    assert!(fixture.drag.borrow().active);

    // Pressed again, it gives up the drag.
    compositor.key(ESCAPE, true);
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    compositor.key(ESCAPE, false);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert_eq!(target.log(|log| log.keys.len()), 2);
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled"]);
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave"]);
    assert!(target.log(|log| log.dropped.is_empty()));
}

/// The release of the Escape that gave up a drag never comes if the keyboard is taken from the
/// UI first. The next Escape is a key like any other then.
pub fn is_forgotten_when_the_keys_are_released() {
    let scene = Scene::new();
    let Scene { fixture, target, .. } = &scene;
    let compositor = &fixture.compositor;
    scene.give_keyboard_to_target();
    compositor.key(ESCAPE, true);
    scene.expect_given_up();
    compositor.release_keys();
    compositor.pointer_button(BTN_LEFT, false);

    compositor.key(ESCAPE, true);
    compositor.key(ESCAPE, false);
    fixture.wait("the keys", || target.log(|log| log.keys.len() == 2));
    assert_eq!(target.log(|log| log.keys.clone()), [(KEY_ESC, true), (KEY_ESC, false)]);
}
