//! Menus of clients that ask for no grab, as those of Firefox and Chromium. A press on nothing, which an
//! application makes for one beside the windows, takes the keyboard from their window for a moment:
//! these clients close them then.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint_wayland_compositor::{Event, TextInput, TextInputPurpose, Toplevel};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{ContentHint, ContentPurpose, ZwpTextInputV3};

use crate::client::Client;
use crate::text_input_old::{client_with_old_field, say};
use crate::{
    client_with_text_field, input_method_client, run_event_loop_for, take_text_input, wait_for_input_method,
    wait_for_text_input, Fixture, BLUE, BTN_LEFT, KEY_A, RED,
};

const BTN_RIGHT: u32 = 0x111;
const CONTROL: &str = "\u{11}";
const KEY_LEFTCTRL: u32 = 29;
/// The bit of Control in `wl_keyboard.modifiers`.
const MOD_CONTROL: u32 = 4;

/// What the examples do when something beside the windows is pressed.
fn press_on_nothing(fixture: &Fixture) {
    fixture.compositor.pointer_leave();
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
}

fn open_popup(fixture: &Fixture, client: &Client, title: &str, grab: bool) {
    client.run(move |state, qh| {
        state.grab_popups = grab;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    fixture.wait_for_toplevel(title, |t| t.views.len() == 2);
    fixture.settle();
}

/// How often the client was given the keyboard. Its window has to have it.
fn entered(client: &Client) -> usize {
    assert!(client.log(|log| log.keyboard_focus), "the client does not have the keyboard");
    client.log(|log| log.keyboard_entered.len())
}

fn window_with_keyboard(fixture: &Fixture) -> (Client, Toplevel) {
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard", || client.log(|log| log.keyboard_focus));
    (client, one)
}

pub fn is_left_by_a_press_on_nothing() {
    let fixture = Fixture::new();
    let (client, one) = window_with_keyboard(&fixture);
    press_on_nothing(&fixture);
    assert_eq!(entered(&client), 1, "without a popup nothing is to be left");
    client.run(|state, qh| {
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        state.make_popup(qh, &xdg_surface, None);
        surface.commit();
    });
    fixture.settle();
    press_on_nothing(&fixture);
    assert_eq!(entered(&client), 1, "a popup without content is not there to be seen");

    open_popup(&fixture, &client, "one", false);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert_eq!(entered(&client), 1, "a press in the window is for its client to see");

    press_on_nothing(&fixture);
    assert_eq!(entered(&client), 2);
    client.log(|log| assert_eq!(log.keyboard_entered[0], log.keyboard_entered[1], "another surface"));
    assert_eq!(client.log(|log| log.popups_done), 0);
    assert!(fixture.toplevel("one").unwrap().activated);

    // A second button belongs to the same press.
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_RIGHT, true);
    fixture.compositor.pointer_button(BTN_RIGHT, false);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert_eq!(entered(&client), 3);

    // A client that keeps its popup, as a tooltip, goes on as before.
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
    fixture.wait("the letter", || client.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));

    client.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    press_on_nothing(&fixture);
    assert_eq!(entered(&client), 3, "the popup is gone");
}

/// After a move no surface has the pointer until it is reported again, but it still is on the window.
pub fn is_not_left_by_a_press_after_a_move() {
    let fixture = Fixture::new();
    let (client, one) = window_with_keyboard(&fixture);
    open_popup(&fixture, &client, "one", false);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.settle();
    client.run(|state, _| state.start_move(state.button_serial()));
    fixture.wait_for_toplevel("one", |t| t.moving);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.moving);

    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert_eq!(entered(&client), 1, "the press was on the window");
    press_on_nothing(&fixture);
    assert_eq!(entered(&client), 2);
}

/// The press closes it, and the keyboard goes from the menu to the window, once.
pub fn does_not_change_those_with_a_grab() {
    let fixture = Fixture::new();
    let (client, one) = window_with_keyboard(&fixture);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    open_popup(&fixture, &client, "one", true);
    assert_eq!(entered(&client), 2);

    press_on_nothing(&fixture);
    assert_eq!(client.log(|log| log.popups_done), 1);
    assert_eq!(entered(&client), 3);
    client.log(|log| assert_eq!(log.keyboard_entered[0], log.keyboard_entered[2], "not the window"));
}

/// Notes everything the UI is told about text fields from now on.
fn note_text_inputs(fixture: &Fixture) -> Rc<RefCell<Vec<TextInput>>> {
    let told = Rc::new(RefCell::new(Vec::new()));
    let events = told.clone();
    fixture.compositor.set_event_handler(move |event| {
        if let Event::TextInputChanged(text_input) = event {
            events.borrow_mut().push(text_input);
        }
    });
    told
}

fn enable(field: &ZwpTextInputV3, y: i32) {
    field.enable();
    field.set_content_type(ContentHint::None, ContentPurpose::Digits);
    field.set_cursor_rectangle(9, y, 10, 15);
    field.commit();
}

/// A window with a text field that has the cursor at 40, and a popup without a grab.
fn field_and_popup(fixture: &Fixture) -> Client {
    let (client, _) = client_with_text_field(fixture);
    client.run(|state, _| enable(&state.text_inputs[0], 40));
    fixture.wait("the cursor", || fixture.text_input.borrow().cursor.is_some());
    open_popup(fixture, &client, "one", false);
    client.log.lock().unwrap().text_input.clear();
    client
}

/// The client disables the text field and enables it again, with a pause in between. An on-screen keyboard
/// must not go away for that.
pub fn keeps_the_text_field() {
    let fixture = Fixture::new();
    let client = field_and_popup(&fixture);
    let told = note_text_inputs(&fixture);

    press_on_nothing(&fixture);
    take_text_input(&fixture, &client, &["leave", "enter"]);
    client.run(|state, _| {
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    fixture.settle();
    client.run(|state, _| enable(&state.text_inputs[0], 40));
    fixture.settle();
    fixture.compositor.commit_text("a");
    fixture.wait("the letter", || client.log(|log| log.text_input.iter().any(|(_, event)| event == "commit a")));
    // Longer than the UI is kept from hearing of it.
    run_event_loop_for(Duration::from_millis(500));
    assert_eq!(*told.borrow(), []);

    // What is new is told, and so is a field that does not come back, if late.
    press_on_nothing(&fixture);
    client.run(|state, _| enable(&state.text_inputs[0], 60));
    fixture.wait("the new place", || told.borrow().len() == 1);
    assert_eq!(told.borrow()[0].cursor.map(|cursor| cursor.y), Some(60.0));
    press_on_nothing(&fixture);
    fixture.wait("the end of the text field", || told.borrow().len() == 2);
    assert_eq!(told.borrow()[1], TextInput::default());
}

/// Chromium says where the cursor is only when it enables a text field again. An on-screen keyboard that
/// waits for that must not come for a press on nothing.
pub fn does_not_tell_of_a_cursor_that_was_unknown() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    open_popup(&fixture, &client, "one", false);
    let told = note_text_inputs(&fixture);
    let name_cursor = |y| {
        client.run(move |state, _| {
            state.text_inputs[0].enable();
            state.text_inputs[0].set_cursor_rectangle(9, y, 10, 15);
            state.text_inputs[0].commit();
        });
        fixture.settle();
    };
    press_on_nothing(&fixture);
    name_cursor(40);
    run_event_loop_for(Duration::from_millis(500));
    assert_eq!(*told.borrow(), []);

    // As when a letter is typed.
    client.run(|state, _| {
        state.text_inputs[0].set_cursor_rectangle(19, 40, 10, 15);
        state.text_inputs[0].commit();
    });
    fixture.wait("the cursor", || told.borrow().len() == 1);
    assert_eq!(told.borrow()[0].cursor.map(|cursor| (cursor.x, cursor.y)), Some((19.0, 40.0)));
}

/// Nothing is held back once another window has the keyboard.
pub fn text_field_is_gone_with_the_keyboard() {
    let fixture = Fixture::new();
    let (_second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let _client = field_and_popup(&fixture);
    let told = note_text_inputs(&fixture);
    fixture.compositor.pointer_leave();
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    assert_eq!(*told.borrow(), []);
    fixture.compositor.activate(two.id);
    assert_eq!(*told.borrow(), [TextInput::default()]);
}

/// The same with text-input-v1, whose client says nothing but how its text field is.
pub fn keeps_the_text_field_of_the_old_protocol() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    use wayland_protocols::wp::text_input::zv1::client::zwp_text_input_v1 as v1;
    let state = |object: &v1::ZwpTextInputV1| {
        object.set_content_type(v1::ContentHint::None, v1::ContentPurpose::Digits);
        object.set_cursor_rectangle(9, 40, 10, 15);
        object.commit_state(1);
    };
    say(&fixture, &client, &object, state);
    assert_eq!(fixture.text_input.borrow().purpose, TextInputPurpose::Digits);
    open_popup(&fixture, &client, "one", false);
    let told = note_text_inputs(&fixture);

    press_on_nothing(&fixture);
    take_text_input(&fixture, &client, &["leave", "enter"]);
    say(&fixture, &client, &object, state);
    run_event_loop_for(Duration::from_millis(500));
    assert_eq!(*told.borrow(), []);
}

/// An input method starts anew in the text field, and types into it as before.
pub fn input_method_goes_on() {
    let fixture = Fixture::new();
    let client = field_and_popup(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Digits", "done"]);
    press_on_nothing(&fixture);
    client.run(|state, _| enable(&state.text_inputs[0], 40));
    wait_for_input_method(&fixture, &typist, &["deactivate", "done", "activate", "type 0 Digits", "done"]);
    take_text_input(&fixture, &client, &["leave", "enter"]);
    typist.run(|state, _| {
        state.input_methods[0].commit_string("a".into());
        state.input_methods[0].commit(3);
    });
    wait_for_text_input(&fixture, &client, &["commit a", "done 3"]);
}

/// A letter that is held is released once. Modifiers stay down, as the user goes on holding them and the UI
/// does not press them again for the same window.
pub fn keys_that_are_held() {
    let fixture = Fixture::new();
    let (client, _) = window_with_keyboard(&fixture);
    open_popup(&fixture, &client, "one", false);
    fixture.compositor.key(CONTROL, true);
    fixture.compositor.key("a", true);
    press_on_nothing(&fixture);
    let mut expected = vec![(KEY_LEFTCTRL, true), (KEY_A, true), (KEY_A, false)];
    client.log(|log| {
        assert_eq!(log.keys, expected);
        assert_eq!(log.entered_with, [0, MOD_CONTROL]);
    });
    fixture.compositor.key("a", false);
    fixture.compositor.key(CONTROL, false);
    fixture.settle();
    expected.push((KEY_LEFTCTRL, false));
    assert_eq!(client.log(|log| log.keys.clone()), expected);
}

/// Clients may forget a selection along with the keyboard, so it is told as whenever a window gets that,
/// once.
pub fn selections_are_told_once() {
    let fixture = Fixture::new();
    let (client, _) = window_with_keyboard(&fixture);
    open_popup(&fixture, &client, "one", false);
    client.log.lock().unwrap().selections_and_keyboard.clear();
    press_on_nothing(&fixture);
    assert_eq!(client.log(|log| log.selections_and_keyboard.clone()), ["clipboard", "keyboard", "primary"]);
}

/// The client had the keyboard all along: a click from before still counts for a token.
pub fn click_from_before_is_good_for_a_token() {
    let fixture = Fixture::new();
    let (first, one) = window_with_keyboard(&fixture);
    let (second, _) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    open_popup(&fixture, &first, "one", false);
    press_on_nothing(&fixture);
    assert_eq!(entered(&first), 2);
    first.run(|state, qh| state.request_activation_token(qh, Some(state.button_serial())));
    fixture.wait("a token", || first.log(|log| !log.activation_tokens.is_empty()));
    let token = first.log(|log| log.activation_tokens[0].clone());
    second.run(move |state, _| state.activate(token));
    fixture.wait_for_toplevel("two", |t| t.activated);
}

/// However often something is pressed, a client that does not read is not ended for it.
pub fn does_not_fill_the_connection_of_a_busy_client() {
    let fixture = Fixture::new();
    let (client, _) = window_with_keyboard(&fixture);
    open_popup(&fixture, &client, "one", false);
    let busy = fixture.keep_busy(&client);
    for n in 0..5000 {
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.compositor.pointer_button(BTN_LEFT, false);
        if n % 100 == 0 {
            run_event_loop_for(Duration::from_millis(1));
        }
    }
    drop(busy);
    fixture.settle();
    assert!(client.is_connected());
    fixture.compositor.key("a", true);
    fixture.wait("the key", || client.log(|log| log.keys == [(KEY_A, true)]));
}
