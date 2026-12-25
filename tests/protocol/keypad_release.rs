//! Keys of a keypad that are released under another name than they were pressed with, as NumLock
//! was switched in between. The texts are those the winit backend of Slint sends.

use super::{Client, Fixture, RED};

const END: &str = "\u{F72B}";
const DELETE: &str = "\u{7f}";
const SHIFT: &str = "\u{10}";
const UP: &str = "\u{F700}";
const DOWN: &str = "\u{F701}";
const HOME: &str = "\u{F729}";

// Codes of `linux/input-event-codes.h`.
const KEY_1: u32 = 2;
const KEY_6: u32 = 7;
const KEY_9: u32 = 10;
const KEY_LEFTBRACE: u32 = 26;
const KEY_SEMICOLON: u32 = 39;
const KEY_APOSTROPHE: u32 = 40;
const KEY_SLASH: u32 = 53;
const KEY_HOME: u32 = 102;
const KEY_UP: u32 = 103;
const KEY_DOWN: u32 = 108;
const KEY_DELETE: u32 = 111;
const KEY_COMMA: u32 = 51;
const KEY_DOT: u32 = 52;
const KEY_END: u32 = 107;
const KEY_LEFTSHIFT: u32 = 42;

/// A compositor and a client with a window that has the keyboard.
fn typist() -> (Fixture, Client) {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    (fixture, client)
}

/// Passes on keys of the UI, each with whether it goes down, and tells what the client got.
fn keys(fixture: &Fixture, client: &Client, keys: &[(&str, bool)]) -> Vec<(u32, bool)> {
    let before = client.log(|log| log.keys.len());
    for (text, pressed) in keys {
        fixture.compositor.key(text, *pressed);
    }
    fixture.settle();
    client.log(|log| log.keys[before..].to_vec())
}

/// Passes on keys of the UI, and waits for what the client is to get, however long that takes on
/// a busy machine. Nothing else may come with it.
fn expect_keys(fixture: &Fixture, client: &Client, keys: &[(&str, bool)], expected: &[(u32, bool)]) {
    let before = client.log(|log| log.keys.len());
    for (text, pressed) in keys {
        fixture.compositor.key(text, *pressed);
    }
    fixture.wait("the keys", || client.log(|log| log.keys.len() >= before + expected.len()));
    fixture.settle();
    assert_eq!(client.log(|log| log.keys[before..].to_vec()), expected, "{keys:?}");
}

/// Each key of a keypad with NumLock on and off: its two texts, and the codes the clients get for
/// them, which are those of the keys outside of the keypad.
const KEYPAD: [(&str, u32, &str, u32); 11] = [
    ("0", 11, "\u{F727}", 110),
    ("1", KEY_1, END, KEY_END),
    ("2", 3, "\u{F701}", 108),
    ("3", 4, "\u{F72D}", 109),
    ("4", 5, "\u{F702}", 105),
    ("6", KEY_6, "\u{F703}", 106),
    ("7", 8, "\u{F729}", 102),
    ("8", 9, "\u{F700}", 103),
    ("9", 10, "\u{F72C}", 104),
    (".", KEY_DOT, DELETE, 111),
    // The decimal point of some layouts.
    (",", KEY_COMMA, DELETE, 111),
];

/// NumLock is switched off while the key is held.
pub fn keypad_release_after_num_lock_went_off() {
    let (fixture, client) = typist();
    for (on, code, off, _) in KEYPAD {
        let got = keys(&fixture, &client, &[(on, true), (off, false)]);
        assert_eq!(got, [(code, true), (code, false)], "{on:?} released as {off:?}");
    }
}

/// NumLock is switched on while the key is held.
pub fn keypad_release_after_num_lock_went_on() {
    let (fixture, client) = typist();
    for (on, _, off, code) in KEYPAD {
        let got = keys(&fixture, &client, &[(off, true), (on, false)]);
        assert_eq!(got, [(code, true), (code, false)], "{off:?} released as {on:?}");
    }
}

/// The 5 has no other name: with NumLock off, Slint passes nothing on for it.
pub fn keypad_release_of_5() {
    let (fixture, client) = typist();
    assert_eq!(keys(&fixture, &client, &[("5", true), ("5", false)]), [(6, true), (6, false)]);
}

/// The End key and the 1 of the keypad are both held.
pub fn keypad_release_with_end_and_1_held() {
    let (fixture, client) = typist();
    let press = [(END, true), ("1", true)];
    assert_eq!(keys(&fixture, &client, &press), [(KEY_END, true), (KEY_1, true)]);
    assert_eq!(keys(&fixture, &client, &[(END, false)]), [(KEY_END, false)]);
    assert_eq!(keys(&fixture, &client, &[("1", false)]), [(KEY_1, false)]);

    keys(&fixture, &client, &press);
    assert_eq!(keys(&fixture, &client, &[("1", false)]), [(KEY_1, false)]);
    assert_eq!(keys(&fixture, &client, &[(END, false)]), [(KEY_END, false)]);

    // With NumLock off, the 1 is let go as End, which cannot be told from the End key. The one
    // that is taken for released too early leaves the other to the next release.
    keys(&fixture, &client, &press);
    assert_eq!(keys(&fixture, &client, &[(END, false)]), [(KEY_END, false)]);
    assert_eq!(keys(&fixture, &client, &[(END, false)]), [(KEY_1, false)]);
}

/// Delete can be the other name of a point as well as of a comma. With both held, one goes up,
/// and the release of the other key takes what is left.
pub fn keypad_release_with_point_and_comma_held() {
    for left in [".", ","] {
        let (fixture, client) = typist();
        keys(&fixture, &client, &[(".", true), (",", true)]);
        let mut got = keys(&fixture, &client, &[(DELETE, false)]);
        assert_eq!(got.len(), 1, "{got:?}");
        got.extend(keys(&fixture, &client, &[(left, false)]));
        got.sort_unstable();
        assert_eq!(got, [(KEY_COMMA, false), (KEY_DOT, false)], "then {left:?}");
    }
}

/// A key that is no key of a keypad here has a name that one of those has. It stays down when a
/// key that was typed with Shift is released under that name. The texts are those of a German
/// keyboard.
pub fn keypad_release_leaves_a_key_held_with_another() {
    let cases = [
        (DOWN, KEY_DOWN, "\"", KEY_APOSTROPHE, "2"),
        (UP, KEY_UP, "(", KEY_9, "8"),
        (HOME, KEY_HOME, "/", KEY_SLASH, "7"),
        (DELETE, KEY_DELETE, ":", KEY_SEMICOLON, "."),
        (DELETE, KEY_DELETE, ";", KEY_SEMICOLON, ","),
    ];
    for (held, held_code, shifted, shifted_code, plain) in cases {
        let (fixture, client) = typist();
        let press = [(held, true), (SHIFT, true), (shifted, true), (SHIFT, false)];
        let shift = |down| (KEY_LEFTSHIFT, down);
        // The clients have `/` and `;` without Shift, which therefore goes up around the key.
        let typed: &[_] = if ["/", ";"].contains(&shifted) {
            &[shift(false), (shifted_code, true), shift(true)]
        } else {
            &[(shifted_code, true)]
        };
        let pressed = [&[(held_code, true), shift(true)], typed, &[shift(false)]].concat();
        expect_keys(&fixture, &client, &press, &pressed);
        expect_keys(&fixture, &client, &[(plain, false)], &[(shifted_code, false)]);
        expect_keys(&fixture, &client, &[(held, false)], &[(held_code, false)]);
    }
}

/// Without being told about AltGr, the release of the [ of a German keyboard as 8 cannot be told
/// from that of the 8 of the keypad, which was pressed as Up. Neither key may stay down.
pub fn keypad_release_with_alt_gr_that_is_not_told() {
    let (fixture, client) = typist();
    keys(&fixture, &client, &[(UP, true), ("[", true)]);
    let mut got = keys(&fixture, &client, &[("8", false)]);
    got.sort_unstable();
    assert_eq!(got, [(KEY_LEFTBRACE, false), (KEY_UP, false)]);
    assert_eq!(keys(&fixture, &client, &[(UP, false)]), []);
}
