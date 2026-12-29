//! Text fields whose cursor is told where the text field before had it, as Qt does. Their client is
//! asked again with `leave` and `enter`.

use std::time::Duration;

use wayland_protocols::wp::text_input::zv1::client::zwp_text_input_v1::ZwpTextInputV1;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{ContentHint, ContentPurpose, ZwpTextInputV3};

use crate::client::Client;
use crate::text_input_old::{ask, client_with_old_field, in_one_turn, say};
use crate::{
    client_with_text_field, input_method_client, run_event_loop_for, take_text_input, wait_for_input_method, Fixture,
    BLUE,
};

/// What a client says when another text field gets the focus, and also when it is asked.
fn go_on(field: &ZwpTextInputV3, y: &[i32]) {
    field.disable();
    field.commit();
    field.enable();
    for y in y {
        field.set_cursor_rectangle(9, *y, 10, 15);
        field.commit();
    }
}

fn say_places(fixture: &Fixture, client: &Client, y: &'static [i32]) {
    client.run(move |state, _| go_on(&state.text_inputs[0], y));
    fixture.settle();
}

/// The same with some text.
fn say_text(fixture: &Fixture, client: &Client, y: i32, text: &'static str) {
    client.run(move |state, _| {
        let field = &state.text_inputs[0];
        field.disable();
        field.commit();
        field.enable();
        field.set_surrounding_text(text.into(), text.len() as i32, text.len() as i32);
        field.set_cursor_rectangle(9, y, 10, 15);
        field.commit();
    });
    fixture.settle();
}

fn top(fixture: &Fixture) -> Option<f32> {
    fixture.text_input.borrow().cursor.map(|cursor| cursor.y)
}

/// What Qt 6.4 answers to `enter`.
fn answer_old(object: &ZwpTextInputV1, y: i32, text: &str) {
    object.set_surrounding_text(text.into(), text.len() as u32, text.len() as u32);
    object.set_cursor_rectangle(9, y, 10, 15);
    object.set_preferred_language(String::new());
    object.reset();
}

/// What it says when another text field gets the focus.
fn go_on_old(object: &ZwpTextInputV1, before: i32, y: i32, text: &str) {
    answer_old(object, before, text);
    object.set_cursor_rectangle(9, y, 10, 15);
    object.commit_state(0);
}

pub fn is_asked_where_the_cursor_is() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let say = |y| say_places(&fixture, &client, y);
    say(&[15]);
    take_text_input(&fixture, &client, &[]);

    // Another text field, with the cursor where that of the first was: that is asked once.
    say(&[15]);
    take_text_input(&fixture, &client, &["leave", "enter"]);
    assert!(fixture.text_input.borrow().enabled, "the text field is gone meanwhile");
    assert_eq!(top(&fixture), None, "a place that is in doubt is told");
    say(&[70]);
    assert_eq!(top(&fixture), Some(70.0));
    take_text_input(&fixture, &client, &[]);

    // Not again if the answer is the same, as when both are in one row.
    say(&[70]);
    take_text_input(&fixture, &client, &["leave", "enter"]);
    say(&[70]);
    take_text_input(&fixture, &client, &[]);
    assert_eq!(top(&fixture), Some(70.0));

    // Slint does not repeat what it has said.
    say(&[70]);
    take_text_input(&fixture, &client, &["leave", "enter"]);
    say(&[]);
    client.run(|state, _| state.text_inputs[0].commit());
    fixture.settle();
    assert_eq!(top(&fixture), Some(70.0), "the place is forgotten");
    take_text_input(&fixture, &client, &[]);

    // Nobody is asked who tells it right, or does so right after.
    say(&[15]);
    say(&[15, 70]);
    say(&[15]);
    take_text_input(&fixture, &client, &[]);
    assert_eq!(top(&fixture), Some(15.0));
}

pub fn is_asked_with_the_old_protocol() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    let answer = |y| say(&fixture, &client, &object, move |object| answer_old(object, y, ""));
    let go_on = |before, y| say(&fixture, &client, &object, move |object| go_on_old(object, before, y, ""));
    // A client that is not Qt is never asked.
    for _ in 0..2 {
        say(&fixture, &client, &object, |object| {
            object.set_cursor_rectangle(9, 15, 10, 15);
            object.reset();
        });
    }
    take_text_input(&fixture, &client, &[]);

    // Nor is Qt for what it answers to an `enter` that is no question.
    let again = object.clone();
    client.run(move |state, _| {
        again.deactivate(state.seat());
        again.activate(state.seat(), state.surface());
    });
    take_text_input(&fixture, &client, &["leave", "enter"]);
    answer(15);
    take_text_input(&fixture, &client, &[]);
    assert_eq!(top(&fixture), Some(15.0));

    go_on(15, 15);
    take_text_input(&fixture, &client, &["leave", "enter"]);
    assert!(fixture.text_input.borrow().enabled);
    assert_eq!(top(&fixture), None);
    answer(70);
    take_text_input(&fixture, &client, &[]);
    assert_eq!(top(&fixture), Some(70.0));
    // It tells the right place by itself.
    go_on(70, 15);
    take_text_input(&fixture, &client, &[]);
    assert_eq!(top(&fixture), Some(15.0));
}

/// The answer is not another text field for an input method: what it types meanwhile is neither lost
/// nor doubled, and the text it composes stays.
pub fn is_asked_while_an_input_method_types() {
    let fixture = Fixture::new();
    let typist = input_method_client(&fixture);
    let (client, _) = client_with_text_field(&fixture);
    say_text(&fixture, &client, 15, "first");
    typist.log.lock().unwrap().input_method.clear();
    client.log.lock().unwrap().text_input.clear();
    let compose = |text: &'static str, preedit: &'static str, serial| {
        typist.run(move |state, _| {
            state.input_methods[0].commit_string(text.into());
            state.input_methods[0].set_preedit_string(preedit.into(), 0, 0);
            state.input_methods[0].commit(serial);
        });
    };

    // The input method had `done` with the first enable, and two with each text field since.
    say_text(&fixture, &client, 15, "");
    let field =
        ["deactivate", "done", "activate", "surrounding \"\" 0 0", "cause InputMethod", "type 0 Normal", "done"];
    wait_for_input_method(&fixture, &typist, &field);
    let serial = 5;
    compose("a", "b", serial);
    take_text_input(&fixture, &client, &["leave", "enter", "commit a", "preedit \"b\" 0 0", "done 5"]);
    // It has not read what was typed. Qt 6.12 leaves out the text it has said before, and now says
    // what it has left out then.
    client.run(|state, _| {
        let field = &state.text_inputs[0];
        field.disable();
        field.commit();
        field.enable();
        field.set_cursor_rectangle(9, 70, 10, 15);
        field.set_content_type(ContentHint::Completion | ContentHint::Spellcheck, ContentPurpose::Normal);
        field.commit();
    });
    fixture.settle();
    assert!(fixture.text_input.borrow().hints.spellcheck);
    assert_eq!(top(&fixture), Some(70.0));
    wait_for_input_method(&fixture, &typist, &[]);
    take_text_input(&fixture, &client, &[]);
    compose("b", "c", serial);
    take_text_input(&fixture, &client, &["commit b", "preedit \"c\" 0 0", "done 7"]);
    // What there is to be deleted is known.
    typist.run(move |state, _| {
        state.input_methods[0].delete_surrounding_text(9, 0);
        state.input_methods[0].commit(serial);
    });
    take_text_input(&fixture, &client, &["delete 2 0", "done 7"]);

    // A password is something else, which an input method has to know.
    say_places(&fixture, &client, &[70]);
    typist.log.lock().unwrap().input_method.clear();
    client.run(|state, _| {
        let field = &state.text_inputs[0];
        field.enable();
        field.set_content_type(ContentHint::HiddenText, ContentPurpose::Password);
        field.commit();
    });
    wait_for_input_method(&fixture, &typist, &["activate", "type 64 Password", "done"]);
}

/// The same for text-input-v1, also if both are read in one turn.
pub fn is_asked_while_an_input_method_types_into_an_old_one() {
    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    say(&fixture, &client, &object, |object| answer_old(object, 15, "first"));
    let typist = input_method_client(&fixture);
    let field = |text: &str, cursor: usize| {
        ["activate".into(), format!("surrounding {text:?} {cursor} {cursor}"), "cause InputMethod".into()]
            .into_iter()
            .chain(["type 7 Normal".into(), "done".into()])
            .collect::<Vec<String>>()
    };
    let expect = |expected: Vec<String>| {
        wait_for_input_method(&fixture, &typist, &expected.iter().map(String::as_str).collect::<Vec<_>>());
    };
    expect(field("first", 5));
    say(&fixture, &client, &object, |object| go_on_old(object, 15, 15, ""));
    take_text_input(&fixture, &client, &["leave", "enter"]);
    let serial = typist.log(|log| log.input_method.iter().filter(|(_, event)| event == "done").count()) as u32 + 1;
    typist.log.lock().unwrap().input_method.clear();

    let input_method = ask(&fixture, &typist, |state| state.input_methods[0].clone());
    let typed = |text: &str| {
        input_method.commit_string(text.into());
        input_method.commit(serial);
    };
    typed("a");
    take_text_input(&fixture, &client, &["commit a serial 0"]);
    in_one_turn(&fixture, (&typist, || typed("b")), (&client, || answer_old(&object, 70, "")));
    take_text_input(&fixture, &client, &["commit b serial 0"]);
    expect(Vec::new());
    assert_eq!(top(&fixture), Some(70.0));
    typed("c");
    take_text_input(&fixture, &client, &["commit c serial 0"]);
}

/// What the UI types between the question and the answer arrives once and in order.
pub fn is_asked_while_the_ui_types() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    say_text(&fixture, &client, 15, "");
    say_text(&fixture, &client, 15, "");
    fixture.compositor.commit_text("a");
    fixture.compositor.commit_text("é");
    say_text(&fixture, &client, 70, "");
    // What was typed since counts, although the answer does not have it yet.
    fixture.compositor.delete_surrounding_text(1, 0);
    fixture.compositor.commit_text("b");
    let expected = ["leave", "enter", "commit a", "done 5", "commit é", "done 5", "delete 2 0", "done 7"];
    take_text_input(&fixture, &client, &[&expected[..], &["commit b", "done 7"]].concat());

    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    say(&fixture, &client, &object, |object| answer_old(object, 15, ""));
    say(&fixture, &client, &object, |object| go_on_old(object, 15, 15, ""));
    fixture.compositor.commit_text("a");
    fixture.compositor.commit_text("b");
    say(&fixture, &client, &object, |object| answer_old(object, 70, ""));
    fixture.compositor.commit_text("c");
    let expected = ["leave", "enter", "commit a serial 0", "commit b serial 0", "commit c serial 0"];
    take_text_input(&fixture, &client, &expected);
}

/// Text that is not final goes if the answer is about another text field than the question.
pub fn preedit_text_is_not_left_behind() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    say_text(&fixture, &client, 15, "");
    say_text(&fixture, &client, 15, "");
    fixture.compositor.set_preedit_text("a", None);
    say_text(&fixture, &client, 70, "");
    take_text_input(&fixture, &client, &["leave", "enter", "preedit \"a\" -1 -1", "done 5"]);
    say_text(&fixture, &client, 70, "");
    fixture.compositor.set_preedit_text("b", None);
    say_text(&fixture, &client, 15, "another");
    take_text_input(&fixture, &client, &["leave", "enter", "preedit \"b\" -1 -1", "done 9", "done 11"]);

    let fixture = Fixture::new();
    let (client, _, object) = client_with_old_field(&fixture);
    say(&fixture, &client, &object, |object| answer_old(object, 15, ""));
    say(&fixture, &client, &object, |object| go_on_old(object, 15, 15, ""));
    fixture.compositor.set_preedit_text("a", None);
    say(&fixture, &client, &object, |object| answer_old(object, 70, "another"));
    let preedit = ["styling 0 1", "cursor -1", "preedit \"a\" \"\" serial 0", "preedit \"\" \"\" serial 0"];
    take_text_input(&fixture, &client, &[&["leave", "enter"], &preedit[..]].concat());
}

/// A client that says nothing to the question can be typed into all the same.
pub fn question_without_an_answer() {
    let fixture = Fixture::new();
    let (client, one) = client_with_text_field(&fixture);
    let in_doubt = || {
        say_places(&fixture, &client, &[15]);
        say_places(&fixture, &client, &[15]);
        assert_eq!(top(&fixture), None);
        client.log.lock().unwrap().text_input.clear();
    };
    in_doubt();
    fixture.compositor.commit_text("a");
    take_text_input(&fixture, &client, &["commit a", "done 5"]);
    client.run(|state, _| {
        state.text_inputs[0].set_cursor_rectangle(17, 70, 10, 15);
        state.text_inputs[0].commit();
    });
    fixture.settle();
    assert_eq!(top(&fixture), Some(70.0));

    // It leaves the text field instead.
    say_places(&fixture, &client, &[70]);
    say_places(&fixture, &client, &[70]);
    client.run(|state, _| {
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    fixture.settle();
    assert!(!fixture.text_input.borrow().enabled);
    client.log.lock().unwrap().text_input.clear();
    fixture.compositor.commit_text("to nobody");
    take_text_input(&fixture, &client, &[]);

    // Another window takes the keyboard, and the question is forgotten.
    let (_second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.activate(one.id);
    fixture.settle();
    say_places(&fixture, &client, &[15]);
    fixture.compositor.activate(two.id);
    fixture.settle();
    fixture.compositor.activate(one.id);
    fixture.settle();
    client.log.lock().unwrap().text_input.clear();
    in_doubt();

    // The object is destroyed, and another one takes its place.
    client.run(|state, qh| {
        state.text_inputs.remove(0).destroy();
        state.add_text_input(qh);
    });
    fixture.settle();
    assert!(!fixture.text_input.borrow().enabled);
    say_places(&fixture, &client, &[40]);
    assert_eq!(top(&fixture), Some(40.0));
    client.log.lock().unwrap().text_input.clear();
    fixture.compositor.commit_text("b");
    take_text_input(&fixture, &client, &["commit b", "done 2"]);

    // So is the surface, and then the client is gone.
    say_places(&fixture, &client, &[40]);
    client.run(|state, _| state.close());
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    fixture.settle();
    assert!(!fixture.text_input.borrow().enabled);
    let (client, _, object) = client_with_old_field(&fixture);
    say(&fixture, &client, &object, |object| answer_old(object, 15, ""));
    say(&fixture, &client, &object, |object| go_on_old(object, 15, 15, ""));
    assert_eq!(top(&fixture), None);
    fixture.disconnect(client);
    assert!(!fixture.text_input.borrow().enabled);
}

/// A client that has yet another text field whenever it is asked is left alone in the end.
pub fn is_not_asked_forever() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    say_places(&fixture, &client, &[15]);
    // The first is taken for the answer, the second for another text field.
    const TURNS: usize = 40;
    for _ in 0..TURNS {
        client.run(|state, _| (0..2).for_each(|_| go_on(&state.text_inputs[0], &[15])));
        run_event_loop_for(Duration::from_millis(5));
        fixture.catch_up();
    }
    let asked = client.log(|log| log.text_input.iter().filter(|(_, event)| event == "enter").count());
    // Eight times, and as often again after each second in which this machine stood still.
    assert!((8..=TURNS / 2).contains(&asked), "asked {asked} times");
    assert_eq!(top(&fixture), Some(15.0), "the place is not told in the end");

    // After a pause it is asked again.
    run_event_loop_for(Duration::from_millis(1100));
    client.log.lock().unwrap().text_input.clear();
    say_places(&fixture, &client, &[15]);
    take_text_input(&fixture, &client, &["leave", "enter"]);
}
