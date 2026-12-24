//! Brackets and the other characters that need Shift or AltGr. The clients get the default
//! keymap, a US layout.

use super::{Fixture, RED};

const SHIFT: &str = "\u{10}";
const ALT_GR: &str = "\u{13}";

// Codes of `linux/input-event-codes.h`.
const KEY_4: u32 = 5;
const KEY_9: u32 = 10;
const KEY_0: u32 = 11;
const KEY_LEFTBRACE: u32 = 26;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_COMMA: u32 = 51;
const KEY_SLASH: u32 = 53;
/// The key xkbcommon's keymaps have for nothing but AltGr.
const KEY_LEVEL3: u32 = 84;
const KEY_102ND: u32 = 86;

/// What a client gets for the keys of the UI, each with whether it goes down.
fn keys_for(typed: &[(&str, bool)]) -> Vec<(u32, bool)> {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    for (text, pressed) in typed {
        fixture.compositor.key(text, *pressed);
    }
    fixture.settle();
    client.log(|log| log.keys.clone())
}

/// Slint names the release of a key after what it types by then: without Shift if that went
/// up first.
pub fn go_up_when_shift_is_released_first() {
    for (character, plain, key) in [("(", "9", KEY_9), (")", "0", KEY_0), ("<", ",", KEY_COMMA), ("$", "4", KEY_4)] {
        let keys = keys_for(&[(SHIFT, true), (character, true), (SHIFT, false), (plain, false)]);
        assert_eq!(keys, [(KEY_LEFTSHIFT, true), (key, true), (KEY_LEFTSHIFT, false), (key, false)], "{character}");
    }
}

/// With a German keyboard Shift+8 is the parenthesis and Shift+ß the question mark, and the
/// releases are named after keys the clients have elsewhere or not at all.
pub fn go_up_on_another_layout_of_the_host() {
    for (character, plain, key) in [("(", "8", KEY_9), ("?", "ß", KEY_SLASH)] {
        let keys = keys_for(&[(SHIFT, true), (character, true), (SHIFT, false), (plain, false)]);
        assert_eq!(keys, [(KEY_LEFTSHIFT, true), (key, true), (KEY_LEFTSHIFT, false), (key, false)], "{character}");
    }
}

/// AltGr+8 of a German keyboard is a plain key here.
pub fn lift_alt_gr_the_keymap_does_not_want() {
    let keys = keys_for(&[(ALT_GR, true), ("[", true), (ALT_GR, false), ("8", false)]);
    let expected = [
        (KEY_LEVEL3, true),
        (KEY_LEVEL3, false),
        (KEY_LEFTBRACE, true),
        (KEY_LEVEL3, true),
        (KEY_LEVEL3, false),
        (KEY_LEFTBRACE, false),
    ];
    assert_eq!(keys, expected);
}

/// The broken bar is on a level of Shift and AltGr, of which the user holds neither.
pub fn add_alt_gr_for_text_that_needs_it() {
    let keys = keys_for(&[("¦", true), ("¦", false)]);
    let expected = [
        (KEY_LEFTSHIFT, true),
        (KEY_LEVEL3, true),
        (KEY_102ND, true),
        (KEY_LEFTSHIFT, false),
        (KEY_LEVEL3, false),
        (KEY_102ND, false),
    ];
    assert_eq!(keys, expected);
}
