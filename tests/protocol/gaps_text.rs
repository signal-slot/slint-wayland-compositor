//! What text-input-v3 and input-method-v2 promise and no other test would miss.

use slint_wayland_compositor::{TextCursor, TextInput, TextInputPurpose, Toplevel};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{ContentHint, ContentPurpose};

use crate::client::Client;
use crate::{
    client_with_text_field, input_method_client, take_text_input, wait_for_input_method, wait_for_text_input, Fixture,
    BLUE, BTN_LEFT, RED,
};

/// Has the text field of [`client_with_text_field`] say what is around its cursor.
fn surround(fixture: &Fixture, client: &Client, text: &'static str, cursor: i32, anchor: i32) {
    client.run(move |state, _| {
        state.text_inputs[0].set_surrounding_text(text.into(), cursor, anchor);
        state.text_inputs[0].commit();
    });
    fixture.settle();
}

pub fn passwords_and_sensitive_data_are_sensitive() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let told = || *fixture.text_input.borrow();
    assert!(!told().is_sensitive());

    // A PIN is a password, also without a hint.
    client.run(|state, _| {
        state.text_inputs[0].set_content_type(ContentHint::empty(), ContentPurpose::Pin);
        state.text_inputs[0].commit();
    });
    fixture.wait("the PIN", || told().purpose == TextInputPurpose::Pin);
    assert!(told().is_sensitive());

    // The hint is enough, also for text that is nothing special otherwise.
    client.run(|state, _| {
        state.text_inputs[0].set_content_type(ContentHint::SensitiveData, ContentPurpose::Normal);
        state.text_inputs[0].commit();
    });
    fixture.wait("the hint", || told().hints.sensitive_data);
    assert_eq!(told().purpose, TextInputPurpose::Normal);
    assert!(told().is_sensitive());
}

pub fn destroyed_text_inputs_do_not_count() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    // More than a client can have at once, one after the other.
    client.run(|state, qh| {
        for index in 0..100 {
            state.add_text_input(qh);
            state.text_inputs[index].destroy();
        }
        state.add_text_input(qh);
    });
    fixture.settle();
    fixture.compositor.activate(toplevel.id);
    wait_for_text_input(&fixture, &client, &["enter"]);
    client.run(|state, _| {
        state.text_inputs[100].enable();
        state.text_inputs[100].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
}

pub fn pending_text_input_state_does_not_survive_leaving() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| state.add_text_input(qh));
    fixture.compositor.activate(toplevel.id);
    wait_for_text_input(&fixture, &client, &["enter"]);
    client.log.lock().unwrap().text_input.clear();

    client.run(|state, _| state.text_inputs[0].enable());
    fixture.settle();
    fixture.compositor.set_minimized(toplevel.id, true);
    wait_for_text_input(&fixture, &client, &["leave"]);
    fixture.compositor.activate(toplevel.id);
    wait_for_text_input(&fixture, &client, &["leave", "enter"]);
    client.run(|state, _| state.text_inputs[0].commit());
    fixture.settle();
    assert_eq!(*fixture.text_input.borrow(), TextInput::default());
}

pub fn enable_drops_pending_text_input_state() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let told = || *fixture.text_input.borrow();

    client.run(|state, _| {
        let text_input = &state.text_inputs[0];
        text_input.set_content_type(ContentHint::Latin, ContentPurpose::Password);
        text_input.set_surrounding_text("before".into(), 3, 3);
        text_input.enable();
        // Shows that the commit has arrived.
        text_input.set_cursor_rectangle(1, 2, 3, 4);
        text_input.commit();
    });
    fixture.wait("the cursor", || told().cursor.is_some());
    assert_eq!(told().purpose, TextInputPurpose::Normal);
    assert!(!told().hints.latin);
    fixture.compositor.delete_surrounding_text(1, 1);
    wait_for_text_input(&fixture, &client, &[]);
}

pub fn input_method_deletes_no_part_of_a_character() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    surround(&fixture, &client, "añ", 1, 1);
    wait_for_input_method(&fixture, &typist, &["surrounding \"añ\" 1 1", "cause InputMethod", "type 0 Normal", "done"]);

    // One byte after the cursor is half of the "ñ".
    typist.run(|state, _| {
        state.input_methods[0].delete_surrounding_text(0, 1);
        state.input_methods[0].commit_string("x".into());
        state.input_methods[0].commit(2);
    });
    take_text_input(&fixture, &client, &["commit x", "done 2"]);
}

pub fn kept_surrounding_text_does_not_grow_without_limit() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    surround(&fixture, &client, "", 0, 0);
    // The client never says how its text looks after that.
    let piece = "a".repeat(4000);
    for _ in 0..10 {
        fixture.compositor.commit_text(&piece);
        fixture.wait("the text", || client.log(|log| log.text_input.len() == 2));
        client.log.lock().unwrap().text_input.clear();
    }
    fixture.compositor.delete_surrounding_text(u32::MAX, 0);
    wait_for_text_input(&fixture, &client, &["delete 4000 0", "done 2"]);
}

pub fn preedit_text_replaces_the_selection_in_the_kept_text() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    surround(&fixture, &client, "abé", 1, 2);
    wait_for_input_method(
        &fixture,
        &typist,
        &["surrounding \"abé\" 1 2", "cause InputMethod", "type 0 Normal", "done"],
    );

    fixture.compositor.set_preedit_text("x", None);
    wait_for_text_input(&fixture, &client, &["preedit \"x\" -1 -1", "done 2"]);
    // Something else changes, so that the input method is told the text again, which the
    // client has not said anything new about.
    client.run(|state, _| {
        state.text_inputs[0].set_content_type(ContentHint::Latin, ContentPurpose::Normal);
        state.text_inputs[0].commit();
    });
    wait_for_input_method(
        &fixture,
        &typist,
        &["surrounding \"aé\" 1 1", "cause InputMethod", "type 256 Normal", "done"],
    );
}

pub fn preedit_cursor_does_not_count_nul_bytes() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    // After "a", a NUL byte and "b".
    fixture.compositor.set_preedit_text("a\0bc", Some(3));
    wait_for_text_input(&fixture, &client, &["preedit \"abc\" 2 2", "done 1"]);
}

pub fn empty_cursor_rectangle_is_not_told() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let told = || *fixture.text_input.borrow();
    let rectangle = |width, height| {
        client.run(move |state, _| {
            state.text_inputs[0].set_cursor_rectangle(5, 6, width, height);
            state.text_inputs[0].commit();
        });
    };

    // A cursor of no width is one.
    rectangle(0, 10);
    fixture.wait("the cursor", || told().cursor.is_some());
    assert_eq!(told().cursor, Some(TextCursor { x: 5.0, y: 6.0, width: 0.0, height: 10.0 }));
    // Without any size the client does not know where it is.
    rectangle(0, 0);
    fixture.wait("the cursor to go", || told().cursor.is_none());
}

pub fn unavailable_input_method_gets_no_role_error() {
    let fixture = Fixture::new();
    let first = input_method_client(&fixture);
    wait_for_input_method(&fixture, &first, &[]);
    let second = input_method_client(&fixture);
    wait_for_input_method(&fixture, &second, &["unavailable"]);
    // The surface of a window has a role already.
    second.run(|state, qh| state.show(qh, "second", 50, 50, RED));
    fixture.wait_for_toplevel("second", |t| !t.views.is_empty());
    second.run(|state, qh| state.add_input_popup(qh, true));
    fixture.settle();
    // Whoever was disconnected for that does not get an answer anymore.
    second.run(|state, qh| state.add_input_method(qh));
    fixture.wait("the answer", || second.log(|log| log.input_method == [(1, "unavailable".to_string())]));
}

pub fn unavailable_input_method_types_nothing() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let first = input_method_client(&fixture);
    wait_for_input_method(&fixture, &first, &["activate", "type 0 Normal", "done"]);
    let second = input_method_client(&fixture);
    wait_for_input_method(&fixture, &second, &["unavailable"]);

    // With the serial that is right for the first.
    second.run(|state, _| {
        state.input_methods[0].commit_string("no".into());
        state.input_methods[0].commit(1);
    });
    take_text_input(&fixture, &client, &[]);

    // Nor does it change what the first is about to commit.
    first.run(|state, _| {
        state.input_methods[0].commit_string("yes".into());
        state.input_methods[0].set_preedit_string("maybe".into(), 0, 0);
    });
    fixture.settle();
    second.run(|state, _| {
        state.input_methods[0].commit_string("no".into());
        state.input_methods[0].set_preedit_string("never".into(), 0, 0);
        state.input_methods[0].delete_surrounding_text(1, 1);
    });
    fixture.settle();
    first.run(|state, _| state.input_methods[0].commit(1));
    take_text_input(&fixture, &client, &["commit yes", "preedit \"maybe\" 0 0", "done 1"]);
}

/// A client says that it is done with a text field after the keyboard has left, too. Text with a
/// serial that is not the number of its commits is for a state it has left behind.
pub fn commits_without_the_keyboard_count() {
    let fixture = Fixture::new();
    let (client, one) = client_with_text_field(&fixture);
    fixture.compositor.set_minimized(one.id, true);
    take_text_input(&fixture, &client, &["leave"]);
    client.run(|state, _| {
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    fixture.settle();

    fixture.compositor.activate(one.id);
    take_text_input(&fixture, &client, &["enter"]);
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    fixture.compositor.commit_text("a");
    take_text_input(&fixture, &client, &["commit a", "done 3"]);
}

/// What came with a commit that is dropped is not typed with the next one either.
pub fn dropped_input_method_commit_leaves_nothing() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    surround(&fixture, &client, "abcd", 2, 2);
    wait_for_input_method(
        &fixture,
        &typist,
        &["surrounding \"abcd\" 2 2", "cause InputMethod", "type 0 Normal", "done"],
    );

    typist.run(|state, _| {
        let input_method = &state.input_methods[0];
        input_method.delete_surrounding_text(1, 1);
        input_method.commit_string("old".into());
        input_method.set_preedit_string("older".into(), 0, 0);
        // For the text field as it was before it told its text.
        input_method.commit(1);
        input_method.commit(2);
        input_method.commit_string("new".into());
        input_method.commit(2);
    });
    take_text_input(&fixture, &client, &["done 2", "commit new", "done 2"]);
}

/// Like a popover with a shadow around it, which the UI places without that.
pub fn text_input_in_a_popup_with_a_shadow() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| state.add_text_input(qh));
    fixture.compositor.activate(toplevel.id);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    fixture.compositor.pointer_button(BTN_LEFT, false);
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 30, 40, 100, 60, BLUE);
    });
    let popup = |t: &Toplevel| t.views.get(1).map(|view| (view.x, view.y));
    fixture.wait_for_toplevel("one", |t| popup(t) == Some((30.0, 40.0)));
    take_text_input(&fixture, &client, &["enter", "leave", "enter another surface"]);
    client.run(|state, _| {
        state.set_popup_geometry(7, 9, 80, 40);
        state.text_inputs[0].enable();
        state.text_inputs[0].set_cursor_rectangle(15, 16, 1, 10);
        state.text_inputs[0].commit();
    });
    fixture.wait_for_toplevel("one", |t| popup(t) == Some((23.0, 31.0)));
    let cursor = TextCursor { x: 38.0, y: 47.0, width: 1.0, height: 10.0 };
    fixture.wait("the cursor", || fixture.text_input.borrow().cursor == Some(cursor));
}
