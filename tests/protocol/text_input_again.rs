//! Text fields whose cursor is told where the text field before had it, as Qt does. Their client is
//! asked again with `leave` and `enter`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint_wayland_compositor::Event;
use wayland_protocols::wp::text_input::zv1::client::zwp_text_input_v1::ZwpTextInputV1;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3,
};

use crate::client::Client;
use crate::text_input_old::{ask, client_with_old_field, in_one_turn, say};
use crate::{
    client_with_text_field, input_method_client, run_event_loop_for, take_text_input, wait_for_input_method, Fixture,
    BLUE, BTN_LEFT, RED,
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

/// Has the events about text fields noted, each with whether there is one and when it came.
fn note_told(fixture: &Fixture) -> Rc<RefCell<Vec<(bool, Instant)>>> {
    let told = Rc::new(RefCell::new(Vec::new()));
    let events = told.clone();
    fixture.compositor.set_event_handler(move |event| {
        if let Event::TextInputChanged(text_input) = event {
            events.borrow_mut().push((text_input.enabled, Instant::now()));
        }
    });
    told
}

/// Whether there was a text field, by the events since the last call.
fn take_told(told: &RefCell<Vec<(bool, Instant)>>) -> Vec<bool> {
    told.take().into_iter().map(|(enabled, _)| enabled).collect()
}

/// The user presses something in a window.
fn press(fixture: &Fixture) {
    for pressed in [true, false] {
        fixture.compositor.pointer_button(BTN_LEFT, pressed);
    }
}

/// What Chromium says when another text field is pressed, which looks like the one before.
fn go_straight_on(client: &Client) {
    client.run(|state, _| {
        go_on(&state.text_inputs[0], &[]);
        state.text_inputs[0].commit();
    });
}

/// The UI is told that there is no text field for a moment, or a keyboard that was put away would stay
/// away.
pub fn another_field_is_told() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let told = note_told(&fixture);
    go_straight_on(&client);
    fixture.settle_for_ticks();
    let events = told.borrow().clone();
    assert!(matches!(events[..], [(false, _), (true, _)]), "{events:?}");
    let between = events[1].1 - events[0].1;
    assert!(between >= Duration::from_millis(16), "there was no text field for {between:?} only");
    told.take();
    // Once for each press, whatever the client does.
    for _ in 0..3 {
        go_straight_on(&client);
        fixture.settle_for_ticks();
    }
    assert_eq!(take_told(&told), []);
    press(&fixture);
    for _ in 0..3 {
        go_straight_on(&client);
        fixture.settle_for_ticks();
    }
    assert_eq!(take_told(&told), [false, true]);

    // It is over when the text field is left.
    press(&fixture);
    go_straight_on(&client);
    fixture.wait("no text field", || !told.borrow().is_empty());
    client.run(|state, _| {
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    fixture.settle_for_ticks();
    assert_eq!(take_told(&told), [false]);
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.settle_for_ticks();
    assert_eq!(take_told(&told), [true]);
}

/// GTK 4 and Firefox enable the text field that is in use once more when it is clicked, and GTK 4 is asked
/// where the cursor is then, as it is in the same row.
pub fn same_field_is_not_told_as_another() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    say_text(&fixture, &client, 15, "abc");
    fixture.settle_for_ticks();
    client.log.lock().unwrap().text_input.clear();
    let told = note_told(&fixture);
    for _ in 0..3 {
        press(&fixture);
        client.run(|state, _| {
            let field = &state.text_inputs[0];
            field.enable();
            field.set_surrounding_text("abc".into(), 3, 3);
            field.set_text_change_cause(ChangeCause::Other);
            field.set_cursor_rectangle(9, 15, 10, 15);
            field.commit();
        });
        fixture.settle();
        take_text_input(&fixture, &client, &["leave", "enter"]);
        say_text(&fixture, &client, 15, "abc");
        fixture.settle_for_ticks();
        take_text_input(&fixture, &client, &[]);
    }
    let told = take_told(&told);
    assert!(told.iter().all(|enabled| *enabled), "the text field is gone meanwhile: {told:?}");
}

/// A keyboard that is typed on does not go for a moment, not even if the client starts anew with every
/// letter. A press in a window ends that.
pub fn another_field_is_not_told_while_typing() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let told = note_told(&fixture);
    let compositor = &fixture.compositor;
    let key = || {
        for pressed in [true, false] {
            compositor.key("a", pressed);
        }
    };
    let text = || compositor.commit_text("a");
    let ways: [&dyn Fn(); 2] = [&text, &key];
    for type_letter in ways {
        press(&fixture);
        for _ in 0..3 {
            type_letter();
            go_straight_on(&client);
            fixture.settle_for_ticks();
        }
        let while_typing = take_told(&told);
        assert!(while_typing.iter().all(|enabled| *enabled), "the text field is gone meanwhile: {while_typing:?}");
        press(&fixture);
        go_straight_on(&client);
        fixture.settle_for_ticks();
        assert_eq!(take_told(&told), [false, true]);
    }
}

/// While the UI is told of no text field, what it types is for the new one all the same. So is what an
/// input method types, which hears of the new one once.
pub fn typed_between_two_fields() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let told = note_told(&fixture);
    let go = || {
        client.run(|state, _| go_on(&state.text_inputs[0], &[1]));
        fixture.wait("no text field", || !told.borrow().is_empty());
    };
    go();
    fixture.compositor.commit_text("a");
    assert_eq!(take_told(&told), [false], "it was not typed in between");
    fixture.compositor.commit_text("b");
    // The commits of the client, the last of which is of the new text field.
    take_text_input(&fixture, &client, &["commit a", "done 3", "commit b", "done 3"]);
    fixture.settle_for_ticks();
    assert_eq!(take_told(&told), [true]);

    press(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    // In another row, or the client would be asked for its place.
    let input_method = ask(&fixture, &typist, |state| state.input_methods[0].clone());
    client.run(|state, _| go_on(&state.text_inputs[0], &[70]));
    fixture.wait("no text field", || !told.borrow().is_empty());
    fixture.wait("the text field", || typist.log(|log| log.input_method.len() == 5));
    // Its third `done`.
    input_method.commit_string("c".into());
    input_method.commit(3);
    typist.connection.flush().unwrap();
    take_text_input(&fixture, &client, &["commit c", "done 5"]);
    fixture.settle_for_ticks();
    assert_eq!(take_told(&told), [false, true]);
    wait_for_input_method(&fixture, &typist, &["deactivate", "done", "activate", "type 0 Normal", "done"]);
}

/// What Qt 6.12 says when a text field gets the focus. It leaves out the purpose while that is the same
/// as in the text field before, except for the first one after an `enter`.
fn enable_as_qt(field: &ZwpTextInputV3, y: i32, purpose: bool) {
    field.enable();
    field.set_cursor_rectangle(9, y, 10, 15);
    if purpose {
        field.set_content_type(ContentHint::Completion, ContentPurpose::Normal);
    }
    field.commit();
}

/// Qt places a text field where the widget is that had the focus before, in any of its windows. That is
/// so for the first text field after a window got the keyboard, and for those after it.
pub fn first_field_of_qt_is_asked_for() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| state.show(qh, "two", 200, 100, BLUE));
    let two = fixture.wait_for_toplevel("two", |toplevel| !toplevel.views.is_empty());
    client.run(|state, qh| state.add_text_input(qh));
    fixture.compositor.activate(one.id);
    // What the client of the tests calls every window but the one it opened last.
    const FIRST: &str = "enter another surface";
    take_text_input(&fixture, &client, &[FIRST]);
    let leave = || {
        client.run(|state, _| {
            state.text_inputs[0].disable();
            state.text_inputs[0].commit();
        });
        fixture.settle();
    };
    let field = |y, purpose| {
        client.run(move |state, _| enable_as_qt(&state.text_inputs[0], y, purpose));
        fixture.settle();
    };
    let answer = |y| {
        client.run(move |state, _| {
            state.text_inputs[0].disable();
            state.text_inputs[0].commit();
            enable_as_qt(&state.text_inputs[0], y, true);
        });
        fixture.settle();
        take_text_input(&fixture, &client, &[]);
        assert_eq!(top(&fixture), Some(y as f32));
    };
    // As if it were at the top left corner.
    field(4, true);
    take_text_input(&fixture, &client, &["leave", FIRST]);
    assert!(fixture.text_input.borrow().enabled, "the text field is gone meanwhile");
    assert_eq!(top(&fixture), None, "a place that is wrong is told");
    answer(70);

    // The next one after a button, which is in a row of its own.
    leave();
    field(40, false);
    take_text_input(&fixture, &client, &["leave", FIRST]);
    assert_eq!(top(&fixture), None);
    answer(15);

    // Another window of the program, and back. The answer can be the same.
    for (window, enter, wrong, right) in [(two.id, "enter", 15, 40), (one.id, FIRST, 40, 70), (two.id, "enter", 40, 40)]
    {
        fixture.compositor.activate(window);
        take_text_input(&fixture, &client, &["leave", enter]);
        leave();
        field(wrong, true);
        take_text_input(&fixture, &client, &["leave", enter]);
        assert_eq!(top(&fixture), None);
        answer(right);
    }

    // Another one right after it. Where Qt believes it to be is what it said last, so it has nothing to
    // commit. After a press the UI hears that there is no text field for a moment, and while somebody types
    // it does not, or its keyboard would go.
    let told = Rc::new(RefCell::new(Vec::new()));
    let events = told.clone();
    fixture.compositor.set_event_handler(move |event| {
        if let Event::TextInputChanged(text_input) = event {
            events.borrow_mut().push((text_input.enabled, text_input.cursor.map(|cursor| cursor.y)));
        }
    });
    let go = || {
        client.run(|state, _| {
            state.text_inputs[0].disable();
            state.text_inputs[0].commit();
            state.text_inputs[0].enable();
        });
        fixture.settle();
        take_text_input(&fixture, &client, &["leave", "enter"]);
        client.run(|state, _| {
            state.text_inputs[0].disable();
            state.text_inputs[0].commit();
            enable_as_qt(&state.text_inputs[0], 70, true);
        });
        fixture.settle_for_ticks();
        take_text_input(&fixture, &client, &[]);
    };
    press(&fixture);
    go();
    assert_eq!(told.borrow().first(), Some(&(false, None)));
    assert!(told.borrow()[1..].iter().all(|(enabled, _)| *enabled), "it is gone again: {told:?}");
    assert_eq!(told.take().last(), Some(&(true, Some(70.0))));
    fixture.compositor.commit_text("a");
    take_text_input(&fixture, &client, &["commit a", "done 22"]);
    go();
    assert!(told.borrow().iter().all(|(enabled, _)| *enabled), "the text field is gone meanwhile: {told:?}");
    assert_eq!(told.borrow().last(), Some(&(true, Some(70.0))));
}

/// Has a program of Qt 6.8 in its first text field, with the cursor at a height of 15.
fn client_of_qt(fixture: &Fixture) -> Client {
    let (client, _) = client_with_text_field(fixture);
    client.run(|state, _| enable_as_qt(&state.text_inputs[0], 4, true));
    fixture.settle();
    take_text_input(fixture, &client, &["leave", "enter"]);
    answer_straight(fixture, &client, 15, "");
    fixture.settle_for_ticks();
    client
}

/// What Qt 6.8 says when it is asked.
fn answer_straight(fixture: &Fixture, client: &Client, y: i32, text: &'static str) {
    client.run(move |state, _| {
        let field = &state.text_inputs[0];
        field.disable();
        field.commit();
        field.enable();
        say_state(field, y, text, text.len());
    });
    fixture.settle();
    take_text_input(fixture, client, &[]);
    assert_eq!(top(fixture), Some(y as f32));
}

/// What Qt says about a text field that has changed.
fn say_state(field: &ZwpTextInputV3, y: i32, text: &str, cursor: usize) {
    field.set_cursor_rectangle(9 + 8 * cursor as i32, y, 10, 15);
    field.set_surrounding_text(text.into(), cursor as i32, cursor as i32);
    field.commit();
}

fn press_key(fixture: &Fixture, key: &str) {
    for pressed in [true, false] {
        fixture.compositor.key(key, pressed);
    }
}

/// Qt 6.8 goes from one text field straight to another. A commit that says nothing comes first.
pub fn straight_field_of_qt_is_asked_for() {
    let fixture = Fixture::new();
    let client = client_of_qt(&fixture);
    let go = |say: fn(&ZwpTextInputV3)| {
        client.run(move |state, _| say(&state.text_inputs[0]));
        fixture.settle();
        take_text_input(&fixture, &client, &["leave", "enter"]);
        assert!(fixture.text_input.borrow().enabled, "the text field is gone meanwhile");
        assert_eq!(top(&fixture), None, "a place that is wrong is told");
    };
    // With Return, which says nothing once more.
    press_key(&fixture, "\n");
    go(|field| {
        field.commit();
        field.commit();
        field.set_cursor_rectangle(57, 15, 10, 15);
        field.set_surrounding_text("low text".into(), 8, 8);
        field.commit();
    });
    answer_straight(&fixture, &client, 70, "low text");

    // With Tab, after all of the text was selected, which Qt has not committed. The place is that of the
    // old text field, but the cursor was in another line of it.
    press_key(&fixture, "\t");
    go(|field| {
        field.set_surrounding_text("low text".into(), 8, 0);
        field.commit();
        say_state(field, 41, "one", 3);
    });
    answer_straight(&fixture, &client, 40, "one");

    // With Return to one of another purpose, from one that does not end a composition with it.
    press_key(&fixture, "\n");
    go(|field| {
        field.commit();
        field.set_content_type(ContentHint::Completion, ContentPurpose::Digits);
        say_state(field, 40, "0", 1);
    });
    answer_straight(&fixture, &client, 15, "");

    // From one that is empty to another that is, there is nothing to say: with Tab, and with Return.
    press_key(&fixture, "\t");
    go(|field| (0..2).for_each(|_| field.commit()));
    answer_straight(&fixture, &client, 70, "");
    press_key(&fixture, "\n");
    go(|field| (0..3).for_each(|_| field.commit()));
    answer_straight(&fixture, &client, 15, "");

    // A press that moves the cursor as well has Qt tell the right place by itself.
    let press_another = || {
        press(&fixture);
        client.run(|state, _| {
            let field = &state.text_inputs[0];
            field.commit();
            say_state(field, 15, "low text", 0);
            say_state(field, 70, "low text", 8);
        });
        fixture.settle_for_ticks();
        take_text_input(&fixture, &client, &[]);
    };
    press_another();
    assert_eq!(top(&fixture), Some(70.0));
    // A UI that has put its keyboard away hears that this is another text field.
    let told = note_told(&fixture);
    press_another();
    assert_eq!(take_told(&told), [false, true]);
}

/// Whatever is done within a text field, Qt is not asked. This is what 6.8 was seen to say.
pub fn qt_is_not_asked_within_a_field() {
    let fixture = Fixture::new();
    let client = client_of_qt(&fixture);
    let typist = input_method_client(&fixture);
    fixture.settle();
    let say = |what: &str, say: fn(&ZwpTextInputV3)| {
        client.run(move |state, _| say(&state.text_inputs[0]));
        fixture.settle();
        client.log(|log| {
            let asked = log.text_input.iter().any(|(_, event)| event == "leave" || event == "enter");
            assert!(!asked, "asked after {what}");
        });
        assert_eq!(top(&fixture), Some(15.0), "after {what}");
    };
    press_key(&fixture, "a");
    say("a letter", |field| say_state(field, 15, "a", 1));
    fixture.compositor.commit_text("b");
    say("text of the UI", |field| say_state(field, 15, "ab", 2));
    say("two letters at once", |field| {
        say_state(field, 15, "abc", 3);
        say_state(field, 15, "abcd", 4);
    });
    press_key(&fixture, "\u{8}");
    say("a deletion", |field| say_state(field, 15, "abc", 3));
    say("a movement of the cursor", |field| say_state(field, 15, "abc", 0));
    say("the selection of everything", |field| field.set_surrounding_text("abc".into(), 3, 0));
    say("a paste", |field| {
        field.set_surrounding_text(String::new(), 0, 0);
        say_state(field, 15, "something else", 14);
    });
    say("undo", |field| say_state(field, 15, "abc", 3));
    say("redo", |field| {
        field.set_surrounding_text("something else".into(), 14, 14);
        field.set_cursor_rectangle(121, 15, 10, 15);
        field.commit();
    });
    say("a completion", |field| say_state(field, 15, "completion", 10));
    press(&fixture);
    say("a press", |field| say_state(field, 15, "completion", 2));
    press_key(&fixture, "\n");
    say("Return", |field| field.commit());
    say("a letter after that", |field| say_state(field, 15, "coxmpletion", 3));
    press_key(&fixture, "\n");
    say("Return that clears the text field", |field| {
        field.commit();
        say_state(field, 15, "", 0);
    });
    press_key(&fixture, "\n");
    say("Return in an empty one", |field| field.commit());

    // An input method goes on with what it composes.
    typist.log(|log| assert!(log.input_method.iter().all(|(_, event)| event != "deactivate")));
    client.log.lock().unwrap().text_input.clear();
    let serial = typist.log(|log| log.input_method.iter().filter(|(_, event)| event == "done").count()) as u32;
    typist.log.lock().unwrap().input_method.clear();
    typist.run(move |state, _| {
        state.input_methods[0].set_preedit_string("n".into(), 1, 1);
        state.input_methods[0].commit(serial);
    });
    fixture.settle();
    say("preedit text", |field| {
        field.set_cursor_rectangle(17, 15, 10, 15);
        field.commit();
    });
    wait_for_input_method(&fixture, &typist, &[]);
    client.log(|log| assert_eq!(log.text_input.len(), 2, "{:?}", log.text_input));
}

/// Others may commit nothing whenever they like.
pub fn commits_of_others_that_say_nothing() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    say_text(&fixture, &client, 15, "abc");
    client.run(|state, _| {
        let field = &state.text_inputs[0];
        (0..3).for_each(|_| field.commit());
        say_state(field, 15, "low text", 8);
    });
    fixture.settle();
    take_text_input(&fixture, &client, &[]);
    assert_eq!(top(&fixture), Some(15.0));
}

/// Qt is asked once if it goes on before it has read the question, and not forever.
pub fn straight_fields_in_a_row() {
    let fixture = Fixture::new();
    let client = client_of_qt(&fixture);
    let go = || {
        client.run(|state, _| {
            state.text_inputs[0].commit();
            say_state(&state.text_inputs[0], 15, "one", 3);
        });
        fixture.settle();
    };
    go();
    take_text_input(&fixture, &client, &["leave", "enter"]);
    go();
    take_text_input(&fixture, &client, &[]);
    assert_eq!(top(&fixture), None, "a place that is wrong is told");
    answer_straight(&fixture, &client, 70, "one");

    const TURNS: usize = 40;
    for _ in 0..TURNS {
        client.run(|state, _| {
            let field = &state.text_inputs[0];
            field.disable();
            field.commit();
            field.enable();
            say_state(field, 70, "one", 3);
            field.commit();
            say_state(field, 15, "two", 3);
        });
        run_event_loop_for(Duration::from_millis(5));
        fixture.catch_up();
    }
    let asked = client.log(|log| log.text_input.iter().filter(|(_, event)| event == "enter").count());
    // As in `is_not_asked_forever()`.
    assert!((1..=TURNS / 2).contains(&asked), "asked {asked} times");
}

/// Nobody else is asked, wherever the cursor is.
pub fn first_field_of_others_is_believed() {
    // What GTK, winit (which Slint uses) and Chromium say with a text field.
    let others: [fn(&ZwpTextInputV3, i32); 4] = [
        |field, y| {
            field.set_surrounding_text("one".into(), 0, 0);
            field.set_text_change_cause(ChangeCause::Other);
            field.set_content_type(ContentHint::None, ContentPurpose::Normal);
            field.set_cursor_rectangle(2, y, 0, 15);
        },
        |field, y| {
            field.set_content_type(ContentHint::None, ContentPurpose::Normal);
            field.commit();
            field.set_cursor_rectangle(2, y, 0, 15);
        },
        |field, y| {
            field.set_content_type(ContentHint::None, ContentPurpose::Normal);
            field.set_surrounding_text("one".into(), 0, 0);
            field.set_cursor_rectangle(2, y, 0, 15);
        },
        // Nobody is known to do this, but it says who changed the text, as Qt does not.
        |field, y| {
            field.set_cursor_rectangle(2, y, 0, 15);
            field.set_text_change_cause(ChangeCause::Other);
            field.set_content_type(ContentHint::None, ContentPurpose::Normal);
        },
    ];
    for (index, describe) in others.into_iter().enumerate() {
        let fixture = Fixture::new();
        let (client, one) = fixture.client_with_window("one", 200, 100, RED);
        client.run(|state, qh| state.add_text_input(qh));
        fixture.compositor.activate(one.id);
        take_text_input(&fixture, &client, &["enter"]);
        // The first text field, and one in another row.
        for y in [4, 40] {
            client.run(move |state, _| {
                let field = &state.text_inputs[0];
                field.disable();
                field.commit();
                field.enable();
                describe(field, y);
                field.commit();
            });
            fixture.settle();
            take_text_input(&fixture, &client, &[]);
            assert_eq!(top(&fixture), Some(y as f32), "client {index}");
        }
        // What is not committed does not count.
        client.run(|state, _| {
            state.text_inputs[0].disable();
            state.text_inputs[0].commit();
            state.text_inputs[0].enable();
        });
        fixture.settle();
        take_text_input(&fixture, &client, &[]);
        assert!(!fixture.text_input.borrow().enabled, "client {index}");
    }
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
