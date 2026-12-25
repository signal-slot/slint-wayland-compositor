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
