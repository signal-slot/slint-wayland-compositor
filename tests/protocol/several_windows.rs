//! Clients with several windows, and typing into a popup.
//!
//! The test client keeps one window: `show()` opens another one and leaves the ones before as
//! they are, so only the one opened last can be changed or closed. The keyboard of a client is
//! followed with a `wl_keyboard` of its own here, which says in order which surface the keys
//! went to.

use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_keyboard::{self, WlKeyboard};
use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle, WEnum};

use crate::client::{Client, PointerEvent, State};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

/// What a keyboard is told, with surfaces by the ids of their objects.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Told {
    Enter(u32),
    Leave(u32),
    Key(u32, bool),
}

type Heard = Arc<Mutex<Vec<Told>>>;

impl Dispatch<WlKeyboard, Heard> for State {
    fn event(
        _: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        heard: &Heard,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let told = match event {
            wl_keyboard::Event::Enter { surface, .. } => Told::Enter(surface.id().protocol_id()),
            wl_keyboard::Event::Leave { surface, .. } => Told::Leave(surface.id().protocol_id()),
            wl_keyboard::Event::Key { key, state: WEnum::Value(state), .. } => {
                Told::Key(key, state == wl_keyboard::KeyState::Pressed)
            }
            _ => return,
        };
        heard.lock().unwrap().push(told);
    }
}

/// A window of a client: as the compositor sees it, and the id of its surface.
struct Window {
    toplevel: Toplevel,
    surface: u32,
}

/// A client whose keyboard is followed.
struct Typist {
    client: Client,
    heard: Heard,
}

impl Typist {
    fn new(fixture: &Fixture) -> Self {
        let client = fixture.client();
        let heard = Heard::default();
        let events = heard.clone();
        client.run(move |state, qh| {
            state.seat().get_keyboard(qh, events);
        });
        Self { client, heard }
    }

    /// Opens one more window.
    fn open(&self, fixture: &Fixture, title: &'static str) -> Window {
        let surface = Arc::new(Mutex::new(None));
        let id = surface.clone();
        self.client.run(move |state, qh| {
            state.show(qh, title, 200, 100, RED);
            *id.lock().unwrap() = Some(state.surface().id().protocol_id());
        });
        let toplevel = fixture.wait_for_toplevel(title, |t| !t.views.is_empty());
        let surface = surface.lock().unwrap().expect("the surface of the window");
        Window { toplevel, surface }
    }

    /// Waits until this is the last the keyboard was told, and forgets all of it. The clients
    /// learn about a change independently of each other, so each one is waited for.
    fn wait_for_last(&self, fixture: &Fixture, told: Told) {
        fixture.wait(&format!("the keyboard to be told {told:?}"), || self.heard.lock().unwrap().last() == Some(&told));
        self.heard.lock().unwrap().clear();
    }

    /// Waits until the keyboard was told as much as expected since the last time, compares, and
    /// forgets it.
    fn expect(&self, fixture: &Fixture, expected: &[Told]) {
        fixture.wait(&format!("the keyboard to be told {expected:?}"), || {
            self.heard.lock().unwrap().len() >= expected.len()
        });
        assert_eq!(std::mem::take(&mut *self.heard.lock().unwrap()), expected);
    }
}

/// What a keyboard gets of a letter.
const TYPED: [Told; 2] = [Told::Key(KEY_A, true), Told::Key(KEY_A, false)];

fn type_a(fixture: &Fixture) {
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
}

fn activate(fixture: &Fixture, window: &Window) {
    fixture.compositor.activate(window.toplevel.id);
    fixture.wait_for_toplevel(&window.toplevel.title, |t| t.activated);
}

/// The titles of all toplevels, and of those that are active.
fn titles(fixture: &Fixture) -> (Vec<String>, Vec<String>) {
    let toplevels = fixture.toplevels.borrow();
    let all = toplevels.iter().map(|t| t.title.clone()).collect();
    (all, toplevels.iter().filter(|t| t.activated).map(|t| t.title.clone()).collect())
}

/// The windows of a client that disconnects include the active one and the ones used before it,
/// which must not take its place while they are on their way out.
pub fn all_go_with_their_client() {
    let fixture = Fixture::new();
    let other = Typist::new(&fixture);
    let kept = other.open(&fixture, "other");
    let leaving = Typist::new(&fixture);
    let windows = ["one", "two", "three"].map(|title| leaving.open(&fixture, title));
    // "two" is active, "three" and "one" were used after the window of the other client.
    activate(&fixture, &kept);
    for index in [0, 2, 1] {
        activate(&fixture, &windows[index]);
    }
    leaving.wait_for_last(&fixture, Told::Enter(windows[1].surface));
    other.wait_for_last(&fixture, Told::Leave(kept.surface));

    // The thread of the client ends with the handle, and the connection with the thread.
    drop(leaving);
    fixture.wait("the windows to go", || titles(&fixture).0 == ["other"]);
    fixture.wait_for_toplevel("other", |t| t.activated);
    other.expect(&fixture, &[Told::Enter(kept.surface)]);
    type_a(&fixture);
    other.expect(&fixture, &TYPED);

    // The compositor goes on.
    let (_next, _) = fixture.client_with_window("next", 50, 50, BLUE);
}

pub fn closing_the_active_one_leaves_one_active() {
    let fixture = Fixture::new();
    let other = Typist::new(&fixture);
    let elsewhere = other.open(&fixture, "other");
    let typist = Typist::new(&fixture);
    let one = typist.open(&fixture, "one");
    let two = typist.open(&fixture, "two");
    activate(&fixture, &elsewhere);
    activate(&fixture, &one);
    activate(&fixture, &two);
    typist.wait_for_last(&fixture, Told::Enter(two.surface));
    other.wait_for_last(&fixture, Told::Leave(elsewhere.surface));

    typist.client.run(|state, _| state.close());
    fixture.wait("the window to go", || fixture.toplevel("two").is_none());
    fixture.wait_for_toplevel("one", |t| t.activated);
    assert_eq!(titles(&fixture).1, ["one"]);
    // Whether the client is told that the keyboard left a surface it has destroyed is open.
    fixture
        .wait("the keyboard to come to \"one\"", || typist.heard.lock().unwrap().contains(&Told::Enter(one.surface)));
    typist.heard.lock().unwrap().retain(|told| *told != Told::Leave(two.surface));
    typist.expect(&fixture, &[Told::Enter(one.surface)]);
    type_a(&fixture);
    typist.expect(&fixture, &TYPED);
    assert_eq!(*other.heard.lock().unwrap(), []);
}

pub fn keys_follow_the_activation() {
    let fixture = Fixture::new();
    let typist = Typist::new(&fixture);
    let one = typist.open(&fixture, "one");
    let two = typist.open(&fixture, "two");

    activate(&fixture, &one);
    typist.expect(&fixture, &[Told::Enter(one.surface)]);
    type_a(&fixture);
    typist.expect(&fixture, &TYPED);

    let mut previous = &one;
    for next in [&two, &one, &two] {
        activate(&fixture, next);
        typist.expect(&fixture, &[Told::Leave(previous.surface), Told::Enter(next.surface)]);
        type_a(&fixture);
        typist.expect(&fixture, &TYPED);
        assert_eq!(titles(&fixture).1, [next.toplevel.title.as_str()]);
        previous = next;
    }
}

pub fn typing_reaches_a_popup_and_then_its_window() {
    let fixture = Fixture::new();
    let typist = Typist::new(&fixture);
    let window = typist.open(&fixture, "one");
    typist.client.run(|state, qh| state.add_text_input(qh));
    activate(&fixture, &window);
    typist.expect(&fixture, &[Told::Enter(window.surface)]);

    // A click, and the menu it opens.
    fixture.compositor.pointer_motion(window.toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || typist.client.log(|log| log.pointer.len() == 3));
    typist.client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    fixture.wait("the keyboard to move", || typist.heard.lock().unwrap().len() >= 2);
    let popup = match typist.heard.lock().unwrap().last() {
        Some(Told::Enter(surface)) => *surface,
        told => panic!("the keyboard did not come to the popup: {told:?}"),
    };
    assert_ne!(popup, window.surface);
    typist.expect(&fixture, &[Told::Leave(window.surface), Told::Enter(popup)]);

    // Keys, and text for the text field.
    type_a(&fixture);
    typist.expect(&fixture, &TYPED);
    type_into_the_text_field(&fixture, &typist.client, "enter another surface", "menu");

    typist.client.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    fixture.wait("the keyboard to come back", || typist.heard.lock().unwrap().contains(&Told::Enter(window.surface)));
    // As above: the popup is gone, so leaving it need not be told, and names no surface if it is.
    typist.heard.lock().unwrap().retain(|told| ![Told::Leave(popup), Told::Leave(0)].contains(told));
    typist.expect(&fixture, &[Told::Enter(window.surface)]);
    type_a(&fixture);
    typist.expect(&fixture, &TYPED);
    type_into_the_text_field(&fixture, &typist.client, "enter", "window");
}

/// Has the client enable its text input once it is on the surface it is expected on, and lets the
/// UI type into it.
fn type_into_the_text_field(fixture: &Fixture, client: &Client, on: &'static str, text: &'static str) {
    let last_focus = |client: &Client| {
        client.log(|log| {
            let focus = log.text_input.iter().rev().find(|(_, event)| event.starts_with("enter") || event == "leave");
            focus.map(|(_, event)| event.clone())
        })
    };
    fixture.wait("the text input", || last_focus(client).as_deref() == Some(on));
    // What was enabled on another surface is over.
    fixture.wait("no text field", || !fixture.text_input.borrow().enabled);
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    fixture.compositor.commit_text(text);
    let commit = format!("commit {text}");
    fixture.wait("the text", || client.log(|log| log.text_input.iter().any(|(_, event)| *event == commit)));
}

/// The popup has no grab, like a tooltip: what closes menus is not what is looked at here.
pub fn a_popup_stays_with_its_window() {
    let fixture = Fixture::new();
    let typist = Typist::new(&fixture);
    let one = typist.open(&fixture, "one");
    typist.client.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    // The window opened from here on is the one the client can move and close.
    let two = typist.open(&fixture, "two");

    let views = |title: &str| {
        let toplevel = fixture.toplevel(title).expect("the window");
        toplevel.views.iter().map(|v| (v.x, v.y, v.width, v.height, v.popup)).collect::<Vec<_>>()
    };
    let check = |step: &str| {
        let window = (0.0, 0.0, 200.0, 100.0, false);
        assert_eq!(views("one"), [window, (20.0, 30.0, 40.0, 20.0, true)], "{step}");
        if fixture.toplevel("two").is_some() {
            assert_eq!(views("two"), [window], "{step}");
        }
    };
    check("at first");

    for window in [&one, &two, &one, &two] {
        activate(&fixture, window);
        check(&format!("with {:?} active", window.toplevel.title));
    }

    // Moved by the UI, and by the client with the pointer.
    fixture.compositor.set_item_position(two.toplevel.id, 300.0, 200.0);
    fixture.compositor.pointer_motion(two.toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the press", || typist.client.log(|log| log.pointer.contains(&PointerEvent::Button(BTN_LEFT, true))));
    typist.client.run(|state, _| state.start_move(state.button_serial()));
    fixture.wait_for_toplevel("two", |t| t.moving);
    check("while the other window is moved");
    fixture.compositor.set_item_position(two.toplevel.id, 50.0, 60.0);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("two", |t| !t.moving);
    check("after the move");

    typist.client.run(|state, _| state.close());
    fixture.wait("the window to go", || fixture.toplevel("two").is_none());
    fixture.wait_for_toplevel("one", |t| t.activated);
    check("after the other window is closed");
}
