//! Releases of keys of which nothing is down: the key went up when the keyboard moved on, or the
//! clients' keymap lacks what was typed. They must not let go of other keys.
//!
//! What the client has not to get is checked by a key that is pressed afterwards: once that is
//! there, all that was sent before it is there as well.

use super::{Client, Fixture, RED};

const SHIFT: &str = "\u{10}";

// Codes of `linux/input-event-codes.h`.
const KEY_8: u32 = 9;
const KEY_9: u32 = 10;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_C: u32 = 46;
const KEY_B: u32 = 48;

fn window(fixture: &Fixture, title: &'static str) -> (Client, u32) {
    let (client, toplevel) = fixture.client_with_window(title, 200, 100, RED);
    (client, toplevel.id)
}

fn activate(fixture: &Fixture, client: &Client, id: u32) {
    fixture.compositor.activate(id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
}

/// Passes on keys of the UI, each with whether it goes down, and waits until the client has as
/// many keys as expected in all.
fn expect(fixture: &Fixture, client: &Client, keys: &[(&str, bool)], expected: &[(u32, bool)]) {
    for (text, pressed) in keys {
        fixture.compositor.key(text, *pressed);
    }
    fixture.wait("the keys", || client.log(|log| log.keys.len() >= expected.len()));
    assert_eq!(client.log(|log| log.keys.clone()), expected, "{keys:?}");
}

pub fn release_of_a_key_released_elsewhere_keeps_the_others() {
    let fixture = Fixture::new();
    let (first, first_id) = window(&fixture, "one");
    let (second, second_id) = window(&fixture, "two");
    activate(&fixture, &first, first_id);
    fixture.compositor.key("a", true);
    activate(&fixture, &second, second_id);

    let keys = [("b", true), ("a", false), ("c", true)];
    expect(&fixture, &second, &keys, &[(KEY_B, true), (KEY_C, true)]);
    let keys = [("b", false), ("c", false)];
    expect(&fixture, &second, &keys, &[(KEY_B, true), (KEY_C, true), (KEY_B, false), (KEY_C, false)]);
}

pub fn release_of_a_key_the_keymap_lacks_keeps_the_others() {
    let fixture = Fixture::new();
    let (client, id) = window(&fixture, "one");
    activate(&fixture, &client, id);

    let keys = [("б", true), ("b", true), ("б", false), ("c", true)];
    expect(&fixture, &client, &keys, &[(KEY_B, true), (KEY_C, true)]);
    let keys = [("b", false), ("c", false)];
    expect(&fixture, &client, &keys, &[(KEY_B, true), (KEY_C, true), (KEY_B, false), (KEY_C, false)]);
}

/// Slint sends no release for some keys, like one that became a dead key. A later release under
/// that name can be that of a key that was typed with Shift, which goes up all the same. The
/// texts are those of a German keyboard.
pub fn release_of_a_renamed_key_after_one_that_never_came() {
    let fixture = Fixture::new();
    let (first, first_id) = window(&fixture, "one");
    let (second, second_id) = window(&fixture, "two");
    activate(&fixture, &first, first_id);
    expect(&fixture, &first, &[("8", true)], &[(KEY_8, true)]);
    activate(&fixture, &second, second_id);

    let keys = [(SHIFT, true), ("(", true), (SHIFT, false), ("8", false)];
    let expected = [(KEY_LEFTSHIFT, true), (KEY_9, true), (KEY_LEFTSHIFT, false), (KEY_9, false)];
    expect(&fixture, &second, &keys, &expected);
}
