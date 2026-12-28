//! Which serials a client can start a drag with. GTK 3 names that of the last event it got, which is
//! that of a key if one went down or up after the button did, as Ctrl does for a copy.

use std::sync::mpsc::channel;

use wayland_client::protocol::wl_surface::WlSurface;

use crate::client::{Client, PointerEvent, State};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, RED};

const CONTROL: &str = "\u{11}";
const KEY_LEFTCTRL: u32 = 29;

/// Two windows of 200x100 next to each other, at 0,0 and 300,0. The first is active.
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
        scene.activate(&scene.source, &scene.one);
        scene
    }

    fn activate(&self, client: &Client, window: &Toplevel) {
        self.fixture.compositor.activate(window.id);
        self.fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    }

    /// What a client knows once it has read everything.
    fn ask(&self, client: &Client, question: impl FnOnce(&State) -> u32 + Send + 'static) -> u32 {
        let (send, answer) = channel();
        client.run(move |state, _| send.send(question(state)).unwrap());
        self.fixture.settle();
        answer.try_recv().expect("the answer of the client")
    }

    /// Presses or releases the button at a position of the first window, and returns the serial.
    fn button(&self, x: f32, y: f32, pressed: bool) -> u32 {
        self.fixture.compositor.pointer_motion(self.one.id, x, y);
        self.fixture.compositor.pointer_button(BTN_LEFT, pressed);
        let event = PointerEvent::Button(BTN_LEFT, pressed);
        self.fixture.wait("the button", || self.source.log(|log| log.pointer.last() == Some(&event)));
        self.ask(&self.source, |state| state.button_serial())
    }

    /// Presses or releases Ctrl, and returns the serial the client with the keyboard got.
    fn control(&self, client: &Client, pressed: bool) -> u32 {
        self.fixture.compositor.key(CONTROL, pressed);
        let event = (KEY_LEFTCTRL, pressed);
        self.fixture.wait("the key", || client.log(|log| log.keys.last() == Some(&event)));
        self.ask(client, |state| state.key_serial)
    }

    fn ask_for_drag(&self, client: &Client, serial: u32, origin: fn(&State) -> &WlSurface) {
        client.run(move |state, qh| {
            let origin = origin(state).clone();
            state.start_drag_from(qh, "dragged", &origin, None, serial);
        });
        self.fixture.settle();
    }

    fn expect_no_drag(&self, client: &Client, serial: u32) {
        self.ask_for_drag(client, serial, State::surface);
        assert!(!self.fixture.drag.borrow().active, "a drag began with the serial {serial}");
        assert!(client.is_connected());
    }

    /// Expects a drag from the first window to begin with this serial, and drops it on the second.
    fn expect_drag(&self, serial: u32, origin: fn(&State) -> &WlSurface) {
        self.ask_for_drag(&self.source, serial, origin);
        assert!(self.fixture.drag.borrow().active, "no drag began");
        // The UI tells positions to the item that got the press.
        self.fixture.compositor.pointer_motion(self.one.id, 350.0, 60.0);
        self.fixture.wait("the drag over the target", || self.target.log(|log| !log.drag.is_empty()));
        self.fixture.settle();
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the drop", || self.target.log(|log| log.dropped == ["dragged"]));
        self.fixture.wait("the source to be told", || self.source.log(|log| log.drag_ends.len() == 2));
        assert_eq!(self.source.log(|log| log.drag_ends.clone()), ["performed", "finished"]);
        assert!(!self.fixture.drag.borrow().active);
    }
}

/// The button goes down, then Ctrl, then the pointer moves.
pub fn begins_with_a_key_since_the_press() {
    // Ctrl may be up again by then.
    for released in [false, true] {
        let scene = Scene::new();
        let press = scene.button(10.0, 10.0, true);
        let mut key = scene.control(&scene.source, true);
        if released {
            key = scene.control(&scene.source, false);
        }
        assert!(key > press);
        scene.fixture.compositor.pointer_motion(scene.one.id, 30.0, 30.0);
        scene.expect_drag(key, State::surface);
    }
}

/// The same in a menu that has a grab, in which smithay gives the press none of its own.
pub fn begins_with_a_key_since_the_press_in_a_menu() {
    let scene = Scene::new();
    scene.button(5.0, 5.0, true);
    scene.button(5.0, 5.0, false);
    scene.source.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 60, 40, BLUE);
    });
    scene.fixture.wait_for_toplevel("one", |window| window.views.len() == 2);
    scene.fixture.settle();
    let press = scene.button(30.0, 40.0, true);
    let key = scene.control(&scene.source, true);
    assert!(key > press);
    scene.expect_drag(key, State::popup_surface);
    assert_eq!(scene.source.log(|log| log.popups_done), 1);
}

/// Whatever the client got before the press has nothing to do with it.
pub fn older_than_the_press() {
    let scene = Scene::new();
    let first = scene.button(10.0, 10.0, true);
    let released = scene.button(10.0, 10.0, false);
    let key = scene.control(&scene.source, true);
    let press = scene.button(10.0, 10.0, true);
    for serial in [0, first, released, key, press.wrapping_sub(1)] {
        scene.expect_no_drag(&scene.source, serial);
    }
    // Nothing happened to the press.
    scene.expect_drag(press, State::surface);
}

/// No client can have got these. Those furthest away count as old, as serials start over.
pub fn from_the_future() {
    let scene = Scene::new();
    let press = scene.button(10.0, 10.0, true);
    let key = scene.control(&scene.source, true);
    for ahead in [1, 1000, i32::MAX as u32 - 1000, i32::MAX as u32, 1 << 31, u32::MAX - (key - press) - 1] {
        scene.expect_no_drag(&scene.source, key.wrapping_add(ahead));
    }
    scene.expect_drag(key, State::surface);
}

/// The key came while the button was down, or after it.
pub fn after_the_release() {
    let scene = Scene::new();
    let press = scene.button(10.0, 10.0, true);
    let during = scene.control(&scene.source, true);
    let release = scene.button(10.0, 10.0, false);
    let after = scene.control(&scene.source, false);
    for serial in [press, during, release, after] {
        scene.expect_no_drag(&scene.source, serial);
    }
    // Nor are they good for the next press.
    let press = scene.button(10.0, 10.0, true);
    for serial in [during, release, after] {
        scene.expect_no_drag(&scene.source, serial);
    }
    scene.expect_drag(press, State::surface);
}

/// The button went down in the first window while the second has the keyboard.
pub fn of_a_client_without_the_press() {
    let scene = Scene::new();
    scene.activate(&scene.target, &scene.two);
    let press = scene.button(10.0, 10.0, true);
    let key = scene.control(&scene.target, true);
    assert!(key > press);
    scene.expect_no_drag(&scene.target, key);
    scene.expect_no_drag(&scene.target, press);
    // It is still that of the first one.
    scene.expect_drag(press, State::surface);
}

/// The window follows the pointer already.
pub fn of_a_press_that_became_a_move() {
    let scene = Scene::new();
    let press = scene.button(10.0, 10.0, true);
    let key = scene.control(&scene.source, true);
    scene.source.run(move |state, _| state.start_move(press));
    scene.fixture.wait_for_toplevel("one", |window| window.moving);
    scene.expect_no_drag(&scene.source, key);
    assert!(scene.fixture.toplevel("one").unwrap().moving);
}
