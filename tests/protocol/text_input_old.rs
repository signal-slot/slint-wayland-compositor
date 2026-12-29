//! Text fields of clients that only know text-input-v1, like those of Qt 6.4 to 6.6.

use std::time::Duration;

use slint_wayland_compositor::{TextCursor, TextInput, TextInputHints, TextInputPurpose, Toplevel};
use wayland_client::backend::protocol::{Argument, Message};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::wp::text_input::zv1::client::{
    zwp_text_input_manager_v1::ZwpTextInputManagerV1,
    zwp_text_input_v1::{self, ContentHint, ContentPurpose, ZwpTextInputV1},
};

use crate::client::{Client, State};
use crate::hostile_requests::Scene;
use crate::{
    client_with_text_field, input_method_client, run_event_loop_for, take_text_input, wait_for_input_method, Fixture,
    BLUE, BTN_LEFT, RED,
};

delegate_noop!(State: ignore ZwpTextInputManagerV1);

/// What the text inputs are told goes to where that of version 3 goes, numbered from here on.
const OLD: usize = 1000;

impl Dispatch<ZwpTextInputV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &ZwpTextInputV1,
        event: zwp_text_input_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_text_input_v1::Event;
        let event = match event {
            Event::Enter { .. } => "enter".into(),
            Event::Leave => "leave".into(),
            Event::PreeditString { serial, text, commit } => format!("preedit {text:?} {commit:?} serial {serial}"),
            Event::PreeditStyling { index, length, .. } => format!("styling {index} {length}"),
            Event::PreeditCursor { index } => format!("cursor {index}"),
            Event::CommitString { serial, text } => format!("commit {text} serial {serial}"),
            Event::DeleteSurroundingText { index, length } => format!("delete {index} {length}"),
            other => format!("{other:?}"),
        };
        state.log.lock().unwrap().text_input.push((OLD + index, event));
    }
}

/// Creates text inputs in a client.
fn add_old(fixture: &Fixture, client: &Client, count: usize) -> Vec<ZwpTextInputV1> {
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let manager: ZwpTextInputManagerV1 = state.bind_again(qh, 1);
        let objects: Vec<_> = (0..count).map(|index| manager.create_text_input(qh, index)).collect();
        sender.send(objects).unwrap();
    });
    let objects = std::cell::RefCell::new(Vec::new());
    fixture.wait("the text inputs", || {
        objects.borrow_mut().extend(receiver.try_iter().flatten());
        objects.borrow().len() == count
    });
    objects.into_inner()
}

/// Has a text input activated for the window of its client.
fn activate(client: &Client, object: &ZwpTextInputV1) {
    let object = object.clone();
    client.run(move |state, _| object.activate(state.seat(), state.surface()));
}

/// Sends requests of a text input from the thread of its client, in one go.
pub fn say(
    fixture: &Fixture,
    client: &Client,
    object: &ZwpTextInputV1,
    say: impl FnOnce(&ZwpTextInputV1) + Send + 'static,
) {
    let object = object.clone();
    client.run(move |_, _| say(&object));
    fixture.settle();
}

/// A client with an active window and a text input that is activated for it, and what follows
/// the `enter` in its log.
pub fn client_with_old_field(fixture: &Fixture) -> (Client, Toplevel, ZwpTextInputV1) {
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let object = add_old(fixture, &client, 1).remove(0);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard", || client.log(|log| log.keyboard_focus));
    activate(&client, &object);
    take_text_input(fixture, &client, &["enter"]);
    assert!(fixture.text_input.borrow().enabled);
    (client, toplevel, object)
}

pub fn follows_the_keyboard_focus() {
    let fixture = Fixture::new();
    let (first, one, object) = client_with_old_field(&fixture);
    let told = || *fixture.text_input.borrow();
    assert_eq!(told().toplevel, Some(one.id));

    say(&fixture, &first, &object, |object| object.set_content_type(ContentHint::Latin, ContentPurpose::Email));
    assert_eq!(told().purpose, TextInputPurpose::Email);

    // Another window takes the keyboard, and gives it back. Nothing is left of what was said.
    let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.activate(two.id);
    take_text_input(&fixture, &first, &["leave"]);
    assert_eq!(told(), TextInput::default());
    fixture.compositor.commit_text("to nobody");
    fixture.compositor.activate(one.id);
    take_text_input(&fixture, &first, &["enter"]);
    assert!(told().enabled);
    assert_eq!(told().purpose, TextInputPurpose::Normal);

    // Nobody has the keyboard.
    fixture.compositor.set_minimized(two.id, true);
    fixture.compositor.set_minimized(one.id, true);
    take_text_input(&fixture, &first, &["leave"]);
    assert_eq!(told(), TextInput::default());
    fixture.compositor.activate(one.id);
    take_text_input(&fixture, &first, &["enter"]);

    // The client is done with it, and it stays that way.
    let deactivate = |client: &Client, object: &ZwpTextInputV1| {
        let object = object.clone();
        client.run(move |state, _| object.deactivate(state.seat()));
    };
    deactivate(&first, &object);
    take_text_input(&fixture, &first, &["leave"]);
    assert_eq!(told(), TextInput::default());
    fixture.compositor.commit_text("to nobody");
    fixture.compositor.activate(two.id);
    fixture.compositor.activate(one.id);
    deactivate(&first, &object);
    take_text_input(&fixture, &first, &[]);
    assert_eq!(second.log(|log| log.text_input.clone()), []);
}

pub fn needs_the_keyboard() {
    let fixture = Fixture::new();
    let (first, one, _) = client_with_old_field(&fixture);
    let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let object = add_old(&fixture, &second, 1).remove(0);
    fixture.compositor.activate(one.id);
    fixture.settle();
    first.log.lock().unwrap().text_input.clear();

    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 7 Normal", "done"]);
    // The window in the background takes nothing from the one in use.
    activate(&second, &object);
    say(&fixture, &second, &object, |object| {
        object.set_content_type(ContentHint::Password, ContentPurpose::Password);
        object.set_cursor_rectangle(1, 2, 3, 4);
        object.commit_state(1);
        object.reset();
    });
    assert_eq!(fixture.text_input.borrow().toplevel, Some(one.id));
    assert_eq!(fixture.text_input.borrow().purpose, TextInputPurpose::Normal);
    fixture.compositor.commit_text("mine");
    take_text_input(&fixture, &first, &["commit mine serial 0"]);
    take_text_input(&fixture, &second, &[]);
    wait_for_input_method(&fixture, &typist, &[]);

    // It counts once the window has the keyboard.
    fixture.compositor.activate(two.id);
    take_text_input(&fixture, &first, &["leave"]);
    take_text_input(&fixture, &second, &["enter"]);
    assert_eq!(fixture.text_input.borrow().toplevel, Some(two.id));
    fixture.compositor.commit_text("theirs");
    take_text_input(&fixture, &second, &["commit theirs serial 1"]);
    take_text_input(&fixture, &first, &[]);

    // A client that goes takes its text field with it.
    drop(second);
    fixture.wait("the window to go", || fixture.toplevel("two").is_none());
    fixture.settle();
    take_text_input(&fixture, &first, &["enter"]);
    assert_eq!(fixture.text_input.borrow().toplevel, Some(one.id));
}

pub fn last_activated_counts() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.activate(toplevel.id);
    let objects = add_old(&fixture, &client, 2);
    fixture.wait("the keyboard", || client.log(|log| log.keyboard_focus));
    let take = |expected: &[(usize, &str)]| {
        fixture.wait("the events", || client.log(|log| log.text_input.len() >= expected.len()));
        fixture.settle();
        let told = std::mem::take(&mut client.log.lock().unwrap().text_input);
        let expected: Vec<_> = expected.iter().map(|(index, event)| (OLD + index, event.to_string())).collect();
        assert_eq!(told, expected);
    };
    activate(&client, &objects[0]);
    take(&[(0, "enter")]);
    activate(&client, &objects[1]);
    take(&[(0, "leave"), (1, "enter")]);

    // The one before cannot end or change it, not even by accident.
    let first = objects[0].clone();
    client.run(move |state, _| {
        first.set_cursor_rectangle(1, 2, 3, 4);
        first.deactivate(state.seat());
    });
    fixture.settle();
    assert!(fixture.text_input.borrow().enabled && fixture.text_input.borrow().cursor.is_none());
    fixture.compositor.commit_text("a");
    take(&[(1, "commit a serial 0")]);

    // For a surface without the keyboard, it is given up here.
    let second = objects[1].clone();
    client.run(move |state, qh| {
        state.add_subsurface(qh, 0, 0, 10, 10, BLUE);
        second.activate(state.seat(), state.subsurface());
    });
    take(&[(1, "leave")]);
    assert!(!fixture.text_input.borrow().enabled);
}

pub fn tells_about_the_text_field() {
    let fixture = Fixture::new();
    let (client, toplevel, object) = client_with_old_field(&fixture);
    let told = || *fixture.text_input.borrow();
    // As long as nothing is said, the protocol wants this to be assumed.
    let assumed =
        TextInputHints { completion: true, spellcheck: true, auto_capitalization: true, ..TextInputHints::default() };
    assert_eq!(told().hints, assumed);
    assert_eq!((told().purpose, told().cursor), (TextInputPurpose::Normal, None));

    // Without anything that ends it, as Chromium sends it.
    client.run(|state, _| state.set_window_geometry(10, 20, 150, 70));
    fixture.wait_for_toplevel("one", |t| t.width == 150.0);
    say(&fixture, &client, &object, |object| object.set_cursor_rectangle(50, 40, 2, 16));
    assert_eq!(told().cursor, Some(TextCursor { x: 40.0, y: 20.0, width: 2.0, height: 16.0 }));
    assert_eq!(told().toplevel, Some(toplevel.id));
    say(&fixture, &client, &object, |object| object.set_cursor_rectangle(0, 0, 0, 0));
    assert_eq!(told().cursor, None);

    // The numbers are other ones than those of version 3.
    for (old, purpose) in [
        (ContentPurpose::Alpha, TextInputPurpose::Alpha),
        (ContentPurpose::Digits, TextInputPurpose::Digits),
        (ContentPurpose::Number, TextInputPurpose::Number),
        (ContentPurpose::Phone, TextInputPurpose::Phone),
        (ContentPurpose::Url, TextInputPurpose::Url),
        (ContentPurpose::Email, TextInputPurpose::Email),
        (ContentPurpose::Name, TextInputPurpose::Name),
        (ContentPurpose::Password, TextInputPurpose::Password),
        (ContentPurpose::Date, TextInputPurpose::Date),
        (ContentPurpose::Time, TextInputPurpose::Time),
        (ContentPurpose::Datetime, TextInputPurpose::DateTime),
        (ContentPurpose::Terminal, TextInputPurpose::Terminal),
        (ContentPurpose::Normal, TextInputPurpose::Normal),
    ] {
        say(&fixture, &client, &object, move |object| object.set_content_type(ContentHint::Multiline, old));
        assert_eq!(told().purpose, purpose);
        assert_eq!(told().hints, TextInputHints { multiline: true, ..TextInputHints::default() });
    }
    say(&fixture, &client, &object, |object| object.set_content_type(ContentHint::Password, ContentPurpose::Normal));
    assert!(told().hints.hidden_text && told().is_sensitive());
}

pub fn takes_text() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    fixture.compositor.commit_text("h\0é");
    take_text_input(&fixture, &client, &["commit hé serial 0"]);

    // Strings go with the state the client gave last.
    say(&fixture, &client, &object, |object| {
        object.commit_state(6);
        object.commit_state(7);
    });
    fixture.compositor.set_preedit_text("日本", Some(1));
    take_text_input(&fixture, &client, &["styling 0 6", "cursor 3", "preedit \"日本\" \"\" serial 7"]);
    fixture.compositor.set_preedit_text("日", None);
    take_text_input(&fixture, &client, &["styling 0 3", "cursor -1", "preedit \"日\" \"\" serial 7"]);
    fixture.compositor.set_preedit_text("", None);
    take_text_input(&fixture, &client, &["preedit \"\" \"\" serial 7"]);
    // This takes the preedit text away by itself.
    fixture.compositor.commit_text("日本");
    take_text_input(&fixture, &client, &["commit 日本 serial 7"]);

    // More than a message holds arrives in pieces that are characters.
    let long = "a日".repeat(3000);
    fixture.compositor.commit_text(&long);
    fixture.wait("the text", || client.log(|log| log.text_input.len() == 3));
    let pieces: Vec<String> = std::mem::take(&mut client.log.lock().unwrap().text_input)
        .iter()
        .map(|(_, event)| event.strip_prefix("commit ").unwrap().strip_suffix(" serial 7").unwrap().into())
        .collect();
    assert!(pieces.iter().all(|piece| piece.len() <= 4000));
    assert_eq!(pieces.concat(), long);
    fixture.compositor.set_preedit_text(&"日".repeat(3000), Some(2999));
    let preedit = format!("preedit {:?} \"\" serial 7", "日".repeat(1333));
    take_text_input(&fixture, &client, &["styling 0 3999", "cursor 3999", &preedit]);
}

pub fn deletes_characters() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    let surround = |text: &'static str, cursor, anchor| {
        say(&fixture, &client, &object, move |object| object.set_surrounding_text(text.into(), cursor, anchor));
    };
    let delete = |before, after, expected: &[&str]| {
        fixture.compositor.delete_surrounding_text(before, after);
        take_text_input(&fixture, &client, expected);
    };
    // Nobody knows what is there.
    delete(1, 1, &[]);

    // "aé日|ñb": where it begins, seen from the cursor, and how much it is, in bytes.
    surround("aé日ñb", 6, 6);
    delete(1, 1, &["delete -3 5", "commit  serial 0"]);
    // Now it is "aé|b", although the client has not said so.
    delete(1, 0, &["delete -2 2", "commit  serial 0"]);
    delete(0, 9, &["delete 0 1", "commit  serial 0"]);
    delete(9, 0, &["delete -1 1", "commit  serial 0"]);
    delete(9, 9, &[]);

    // What is selected would go as well, so nothing does.
    for (cursor, anchor) in [(3, 6), (6, 3)] {
        surround("aé日ñb", cursor, anchor);
        fixture.compositor.delete_surrounding_text(1, 1);
        fixture.settle();
        assert_eq!(client.log(|log| log.text_input.iter().filter(|(_, event)| event.contains("delete")).count()), 0);
        client.log.lock().unwrap().text_input.clear();
    }

    // Positions that are none leave nothing to count with.
    for (cursor, anchor) in [(2, 2), (3, 5), (100, 0), (0, 100), (u32::MAX, 0), (0, u32::MAX)] {
        surround("aé日ñb", cursor, anchor);
        delete(1, 1, &[]);
    }
}

/// Qt takes the numbers for the lengths before and after the cursor, see `send()` in
/// `src/text_input_v1.rs`.
pub fn deletes_the_way_qt_counts() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    // What Qt 6.4.2 sends when its text input is entered.
    say(&fixture, &client, &object, |object| {
        object.set_surrounding_text("aé日ñb".into(), 6, 6);
        object.set_content_type(ContentHint::None, ContentPurpose::Normal);
        object.set_cursor_rectangle(10, 10, 1, 20);
        object.set_preferred_language("en-US".into());
        object.reset();
    });
    fixture.compositor.delete_surrounding_text(1, 0);
    take_text_input(&fixture, &client, &["delete -3 0", "commit  serial 0"]);
    fixture.compositor.delete_surrounding_text(1, 1);
    take_text_input(&fixture, &client, &["delete -2 2", "commit  serial 0"]);
    fixture.compositor.delete_surrounding_text(0, 1);
    take_text_input(&fixture, &client, &["delete 0 1", "commit  serial 0"]);
}

pub fn takes_text_of_an_input_method() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 7 Normal", "done"]);

    // The state is told as a whole.
    say(&fixture, &client, &object, |object| {
        object.set_surrounding_text("aé日ñb".into(), 6, 6);
        object.set_content_type(ContentHint::Latin, ContentPurpose::Password);
        object.set_cursor_rectangle(1, 2, 3, 4);
        object.commit_state(3);
    });
    let all = ["surrounding \"aé日ñb\" 6 6", "cause InputMethod", "type 256 Password", "done"];
    wait_for_input_method(&fixture, &typist, &all);
    // The cursor on the screen does not concern it.
    say(&fixture, &client, &object, |object| {
        object.set_cursor_rectangle(2, 2, 3, 4);
        object.commit_state(3);
    });
    wait_for_input_method(&fixture, &typist, &[]);

    typist.run(|state, _| {
        state.input_methods[0].delete_surrounding_text(3, 2);
        state.input_methods[0].commit_string("x".into());
        state.input_methods[0].set_preedit_string("yz".into(), 1, 1);
        state.input_methods[0].commit(2);
    });
    let changed = ["delete -3 5", "commit x serial 3", "styling 0 2", "cursor 1", "preedit \"yz\" \"\" serial 3"];
    take_text_input(&fixture, &client, &changed);
    // Now it is "aéx|b", and the client agrees, or does not.
    say(&fixture, &client, &object, |object| object.set_surrounding_text("aéxb".into(), 4, 4));
    let expected = ["surrounding \"aéxb\" 4 4", "cause InputMethod", "type 256 Password", "done"];
    wait_for_input_method(&fixture, &typist, &expected);
    say(&fixture, &client, &object, |object| object.set_surrounding_text("aéxb".into(), 0, 0));
    let other = ["surrounding \"aéxb\" 0 0", "cause Other", "type 256 Password", "done"];
    wait_for_input_method(&fixture, &typist, &other);

    // With something selected, a text takes the place of all of it.
    say(&fixture, &client, &object, |object| object.set_surrounding_text("aéxb".into(), 1, 3));
    typist.log.lock().unwrap().input_method.clear();
    typist.run(|state, _| {
        state.input_methods[0].delete_surrounding_text(1, 1);
        state.input_methods[0].commit_string("q".into());
        state.input_methods[0].commit(5);
    });
    take_text_input(&fixture, &client, &["delete -1 4", "commit q serial 3"]);
}

/// Two text fields of one window look the same to the compositor, except for the reset.
pub fn reset_voids_what_is_being_typed() {
    let fixture = Fixture::new();
    let typist = input_method_client(&fixture);
    let (client, _, object) = client_with_old_field(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 7 Normal", "done"]);
    say(&fixture, &client, &object, |object| object.reset());
    wait_for_input_method(&fixture, &typist, &["activate", "type 7 Normal", "done"]);
    typist.run(|state, _| {
        for (text, serial) in [("for the first", 1), ("for the second", 2)] {
            state.input_methods[0].commit_string(text.into());
            state.input_methods[0].commit(serial);
        }
    });
    take_text_input(&fixture, &client, &["commit for the second serial 0"]);

    // So does leaving it, and activating it again.
    let again = object.clone();
    client.run(move |state, _| {
        again.deactivate(state.seat());
        again.activate(state.seat(), state.surface());
    });
    take_text_input(&fixture, &client, &["leave", "enter"]);
    wait_for_input_method(&fixture, &typist, &["deactivate", "done", "activate", "type 7 Normal", "done"]);
    typist.run(|state, _| {
        state.input_methods[0].commit_string("too late".into());
        state.input_methods[0].commit(2);
    });
    take_text_input(&fixture, &client, &[]);
}

/// Gets something out of the thread of a client.
pub fn ask<T: Send + 'static>(fixture: &Fixture, client: &Client, get: impl FnOnce(&State) -> T + Send + 'static) -> T {
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, _| sender.send(get(state)).unwrap());
    let got = std::cell::OnceCell::new();
    fixture.wait("an answer of the client", || receiver.try_recv().is_ok_and(|answer| got.set(answer).is_ok()));
    got.into_inner().unwrap()
}

/// Has the compositor read in one turn what an input method types and, after that, what the client
/// of the text field says: both are sent before it looks. The threads of the clients are kept from
/// sending anything of their own, which would decide who is read first.
pub fn in_one_turn(
    fixture: &Fixture,
    (typist, typed): (&Client, impl FnOnce()),
    (client, said): (&Client, impl FnOnce()),
) {
    fixture.settle();
    let held = [fixture.keep_busy(typist), fixture.keep_busy(client)];
    // Whatever they sent before.
    run_event_loop_for(Duration::from_millis(20));
    typed();
    typist.connection.flush().unwrap();
    said();
    client.connection.flush().unwrap();
    run_event_loop_for(Duration::from_millis(20));
    drop(held);
    fixture.settle();
}

/// weston-editor ignores a string with a serial from before it was told `enter`, which it answers
/// with its state. What an input method types must not be lost because it is as fast as that.
pub fn typed_text_has_the_serial_that_was_read() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 7 Normal", "done"]);
    let input_method = ask(&fixture, &typist, |state| state.input_methods[0].clone());
    let seat = ask(&fixture, &client, |state| state.seat().clone());
    let typed = |text: &str, serial| {
        input_method.delete_surrounding_text(1, 0);
        input_method.commit_string(text.into());
        input_method.commit(serial);
    };
    let state = |text: &str, cursor, serial| {
        object.set_surrounding_text(text.into(), cursor, cursor);
        object.commit_state(serial);
    };

    // The first state. The input method did not know the text, so nothing of it is deleted.
    in_one_turn(&fixture, (&typist, || typed("a", 1)), (&client, || state("xy", 1, 1)));
    take_text_input(&fixture, &client, &["commit a serial 1"]);
    let first = ["surrounding \"xy\" 1 1", "cause InputMethod", "type 7 Normal", "done"];
    wait_for_input_method(&fixture, &typist, &first);
    // What it says next is as expected, "xa|y", and has another serial.
    in_one_turn(&fixture, (&typist, || typed("b", 2)), (&client, || state("xay", 2, 2)));
    take_text_input(&fixture, &client, &["delete -1 1", "commit b serial 2"]);
    let second = ["surrounding \"xay\" 2 2", "cause InputMethod", "type 7 Normal", "done"];
    wait_for_input_method(&fixture, &typist, &second);

    // Another text than the one it was typed into: the serial tells, and the client decides.
    in_one_turn(&fixture, (&typist, || typed("c", 3)), (&client, || state("other", 5, 3)));
    take_text_input(&fixture, &client, &["delete -1 1", "commit c serial 2"]);
    let other = ["surrounding \"other\" 5 5", "cause Other", "type 7 Normal", "done"];
    wait_for_input_method(&fixture, &typist, &other);

    // It arrives before the client is told that the text field is left.
    in_one_turn(&fixture, (&typist, || typed("d", 4)), (&client, || object.deactivate(&seat)));
    take_text_input(&fixture, &client, &["delete -1 1", "commit d serial 3", "leave"]);
}

/// What was typed may be for another text field than the one there is after the reset, also if
/// it was read before that.
pub fn reset_voids_what_was_typed_in_the_same_turn() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 7 Normal", "done"]);
    let input_method = ask(&fixture, &typist, |state| state.input_methods[0].clone());
    let typed = |text: &str, serial| {
        input_method.commit_string(text.into());
        input_method.commit(serial);
    };
    let said = || {
        object.set_surrounding_text("second".into(), 6, 6);
        object.reset();
        object.commit_state(1);
    };
    in_one_turn(&fixture, (&typist, || typed("for the first", 1)), (&client, said));
    take_text_input(&fixture, &client, &[]);
    typed("for the second", 3);
    take_text_input(&fixture, &client, &["commit for the second serial 1"]);
}

pub fn makes_way_for_version_3() {
    let fixture = Fixture::new();
    // Version 3 comes first, or Qt 6.7 would bind both.
    let (client, _) = client_with_text_field(&fixture);
    let globals = client.log(|log| log.globals.clone());
    let position = |interface: &str| globals.iter().position(|global| global == interface).expect(interface);
    assert!(position("zwp_text_input_manager_v3") < position("zwp_text_input_manager_v1"));
    assert!(position("zwp_text_input_manager_v1") < position("wl_seat"));
    assert!(!globals.iter().any(|global| global == "zwp_text_input_manager_v2"));

    // It is not disturbed by the other one.
    let object = add_old(&fixture, &client, 1).remove(0);
    activate(&client, &object);
    say(&fixture, &client, &object, |object| {
        object.set_content_type(ContentHint::None, ContentPurpose::Email);
        object.commit_state(5);
        object.reset();
    });
    assert_eq!(fixture.text_input.borrow().purpose, TextInputPurpose::Normal);
    fixture.compositor.commit_text("new");
    take_text_input(&fixture, &client, &["commit new", "done 1"]);

    // The other one works while version 3 is not in use, and ends when it is.
    client.run(|state, _| {
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field to go", || !fixture.text_input.borrow().enabled);
    activate(&client, &object);
    take_text_input(&fixture, &client, &["enter"]);
    client.run(|state, _| {
        // This is nothing yet.
        state.text_inputs[0].set_cursor_rectangle(1, 2, 3, 4);
        state.text_inputs[0].commit();
    });
    fixture.settle();
    fixture.compositor.commit_text("old");
    take_text_input(&fixture, &client, &["commit old serial 5"]);
    let last = object.clone();
    client.run(move |state, _| {
        last.set_cursor_rectangle(7, 7, 7, 7);
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    take_text_input(&fixture, &client, &["leave"]);
    assert!(fixture.text_input.borrow().enabled && fixture.text_input.borrow().cursor.is_none());
    fixture.compositor.commit_text("new");
    take_text_input(&fixture, &client, &["commit new", "done 4"]);
}

/// The keyboard is on the popup while that has a grab, and so is the text field then.
pub fn follows_a_menu() {
    let fixture = Fixture::new();
    let (client, toplevel, object) = client_with_old_field(&fixture);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    fixture.compositor.pointer_button(BTN_LEFT, false);
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 30, 40, 100, 60, BLUE);
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    take_text_input(&fixture, &client, &["leave"]);
    assert!(!fixture.text_input.borrow().enabled);
    client.run(|state, _| state.close_popup());
    take_text_input(&fixture, &client, &["enter"]);
    fixture.compositor.commit_text("again");
    take_text_input(&fixture, &client, &["commit again serial 0"]);
    drop(object);
}

/// It is told that it is left, also if its surface is gone.
pub fn surface_is_destroyed() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    client.run(|state, _| state.close());
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    take_text_input(&fixture, &client, &["leave"]);
    assert_eq!(*fixture.text_input.borrow(), TextInput::default());
    fixture.compositor.commit_text("to nobody");
    say(&fixture, &client, &object, |object| object.reset());
    take_text_input(&fixture, &client, &[]);
    assert!(client.is_connected() && client.connection.protocol_error().is_none());
}

pub fn hostile_values() {
    let scene = Scene::new();
    let fixture = &scene.fixture;
    let client = &scene.hostile;
    let toplevel = fixture.toplevel("hostile").unwrap();
    let object = add_old(fixture, client, 1).remove(0);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard", || client.log(|log| log.keyboard_focus));
    activate(client, &object);
    take_text_input(fixture, client, &["enter"]);
    let told = || *fixture.text_input.borrow();

    // Numbers no enum has. Of the hints, those that exist count.
    let connection = client.connection.clone();
    say(fixture, client, &object, move |object| {
        let args = [0x8000_0080, 1234].map(Argument::Uint).into_iter().collect();
        let opcode = zwp_text_input_v1::REQ_SET_CONTENT_TYPE_OPCODE;
        connection.backend().send_request(Message { sender_id: object.id(), opcode, args }, None, None).unwrap();
        object.set_cursor_rectangle(i32::MAX, i32::MIN, -5, i32::MAX);
        object.invoke_action(u32::MAX, u32::MAX);
        object.show_input_panel();
        object.hide_input_panel();
        object.commit_state(u32::MAX);
    });
    assert_eq!(told().hints, TextInputHints { sensitive_data: true, ..TextInputHints::default() });
    assert_eq!(told().purpose, TextInputPurpose::Normal);
    assert_eq!(told().cursor.map(|cursor| (cursor.x, cursor.width)), Some((i32::MAX as f32, 0.0)));
    client.run(|state, _| state.set_window_geometry(10, 20, 150, 70));
    fixture.wait("the geometry", || told().cursor.is_some_and(|cursor| cursor.y == i32::MIN as f32));
    fixture.compositor.commit_text("ok");
    take_text_input(fixture, client, &[&format!("commit ok serial {}", u32::MAX)]);

    // More text around the cursor than allowed is as good as none.
    say(fixture, client, &object, |object| object.set_surrounding_text("a".repeat(4050), 10, 10));
    fixture.compositor.delete_surrounding_text(1, 0);
    take_text_input(fixture, client, &[]);
    // It is not kept without limit either if the client never says how its text looks.
    say(fixture, client, &object, |object| object.set_surrounding_text(String::new(), 0, 0));
    for _ in 0..10 {
        fixture.compositor.commit_text(&"a".repeat(4000));
        fixture.settle();
    }
    client.log.lock().unwrap().text_input.clear();
    fixture.compositor.delete_surrounding_text(u32::MAX, u32::MAX);
    take_text_input(fixture, client, &["delete -4000 4000", &format!("commit  serial {}", u32::MAX)]);

    // Many text inputs, each activated for a surface of its own, one of them that of the window.
    let objects = add_old(fixture, client, 300);
    client.run(move |state, qh| {
        let surfaces: Vec<WlSurface> =
            objects.iter().skip(1).map(|_| state.compositor().create_surface(qh, ())).collect();
        objects[0].activate(state.seat(), state.surface());
        for (object, surface) in objects.iter().skip(1).zip(&surfaces) {
            object.activate(state.seat(), surface);
        }
        objects.iter().for_each(|object| object.reset());
        surfaces.iter().for_each(|surface| surface.destroy());
        // The same one, over and over.
        for _ in 0..1000 {
            objects[0].activate(state.seat(), state.surface());
            objects[0].deactivate(state.seat());
        }
        objects[1].activate(state.seat(), state.surface());
    });
    fixture.wait("the last one", || {
        client.log(|log| {
            log.text_input.last().is_some_and(|(index, event)| (*index, event.as_str()) == (OLD + 1, "enter"))
        })
    });
    client.log.lock().unwrap().text_input.clear();
    fixture.compositor.commit_text("ok");
    take_text_input(fixture, client, &["commit ok serial 0"]);
    assert_eq!(told().toplevel, Some(toplevel.id));
    scene.expect_bystander_is_served();
}

/// Where a deletion begins is counted from the cursor, which can be at either end of the
/// selection. And the cursor in preedit text that selects a part of it is at the end of that.
pub fn counts_from_the_cursor() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 7 Normal", "done"]);
    // "é" is selected, from its end.
    say(&fixture, &client, &object, |object| object.set_surrounding_text("aéxb".into(), 3, 1));
    let known = ["surrounding \"aéxb\" 3 1", "cause InputMethod", "type 7 Normal", "done"];
    wait_for_input_method(&fixture, &typist, &known);
    typist.run(|state, _| {
        state.input_methods[0].delete_surrounding_text(1, 1);
        state.input_methods[0].commit_string("q".into());
        state.input_methods[0].set_preedit_string("xyz".into(), 1, 2);
        state.input_methods[0].commit(2);
    });
    let expected = ["delete -3 4", "commit q serial 0", "styling 0 3", "cursor 2", "preedit \"xyz\" \"\" serial 0"];
    take_text_input(&fixture, &client, &expected);
}

/// Of two text inputs that were activated for a window, the last one is typed into, also when the
/// keyboard comes back.
pub fn last_activated_comes_back() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let objects = add_old(&fixture, &client, 2);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard", || client.log(|log| log.keyboard_focus));
    activate(&client, &objects[0]);
    activate(&client, &objects[1]);
    take_text_input(&fixture, &client, &["enter", "leave", "enter"]);
    fixture.compositor.set_minimized(toplevel.id, true);
    take_text_input(&fixture, &client, &["leave"]);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    fixture.settle();
    assert_eq!(client.log(|log| log.text_input.clone()), [(OLD + 1, "enter".to_string())]);
}

/// A client may go on to another text field by activating the text input again, without ending it
/// before. What was typed is for the text field before that, and so is what was said about it.
pub fn activated_again_in_the_same_turn() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 7 Normal", "done"]);
    let input_method = ask(&fixture, &typist, |state| state.input_methods[0].clone());
    let (seat, surface) = ask(&fixture, &client, |state| (state.seat().clone(), state.surface().clone()));
    let typed = || {
        input_method.commit_string("for the first".into());
        input_method.commit(1);
    };
    let said = || {
        object.set_content_type(ContentHint::Password, ContentPurpose::Password);
        object.activate(&seat, &surface);
    };
    in_one_turn(&fixture, (&typist, typed), (&client, said));
    take_text_input(&fixture, &client, &["commit for the first serial 0", "enter"]);
    assert_eq!(fixture.text_input.borrow().purpose, TextInputPurpose::Normal);
    assert!(!fixture.text_input.borrow().is_sensitive());
}
