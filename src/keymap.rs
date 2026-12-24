//! Translation from Slint key events (which only carry text) to xkb keycodes.
//!
//! Wayland clients want keycodes plus a keymap, Slint gives the text a key press produced.
//! So the keymap sent to clients is searched for a key that produces that text.

use std::collections::HashMap;

use smithay::input::keyboard::{xkb, Keycode};

/// Where a keysym lives in the keymap.
#[derive(Clone, Copy, Debug)]
pub struct KeyLocation {
    pub keycode: Keycode,
    /// Shift level: 0 is the plain key, 1 is the key with Shift.
    pub level: u32,
}

pub struct Keymap {
    by_keysym: HashMap<u32, KeyLocation>,
}

/// A Slint key event resolved against the keymap.
pub struct ResolvedKey {
    pub location: KeyLocation,
    /// The key produces a character, as opposed to keys like Return or the arrows.
    /// Only for those the shift level of the keymap has to be enforced.
    pub printable: bool,
}

impl Keymap {
    /// Compiles the same default keymap smithay sends to clients for `XkbConfig::default()`.
    pub fn new() -> Option<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(&context, "", "", "", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)?;

        let mut by_keysym = HashMap::new();
        let (min, max) = (keymap.min_keycode().raw(), keymap.max_keycode().raw());
        // Lower levels first, so that a keysym reachable without Shift wins.
        for level in 0..4 {
            for raw in min..=max {
                let keycode = Keycode::new(raw);
                if level >= keymap.num_levels_for_key(keycode, 0) {
                    continue;
                }
                for sym in keymap.key_get_syms_by_level(keycode, 0, level) {
                    by_keysym.entry(sym.raw()).or_insert(KeyLocation { keycode, level });
                }
            }
        }
        Some(Self { by_keysym })
    }

    pub fn is_shift(&self, keycode: Keycode) -> bool {
        [xkb::keysyms::KEY_Shift_L, xkb::keysyms::KEY_Shift_R]
            .iter()
            .any(|sym| self.by_keysym.get(sym).is_some_and(|l| l.keycode == keycode))
    }

    pub fn shift(&self) -> Option<Keycode> {
        self.by_keysym.get(&xkb::keysyms::KEY_Shift_L).map(|l| l.keycode)
    }

    /// Resolves the `text` of a Slint `KeyEvent`.
    pub fn resolve(&self, text: &str) -> Option<ResolvedKey> {
        let mut chars = text.chars();
        let ch = chars.next()?;
        if chars.next().is_some() {
            // Composed text (for example from an input method) has no key.
            return None;
        }
        let (keysym, printable) = match special_keysym(ch) {
            Some(keysym) => (keysym, false),
            // Control+letter as a control character, as far as no special key claims it.
            None if matches!(ch, '\u{0001}'..='\u{001a}') => (xkb::utf32_to_keysym(ch as u32 + 0x60).raw(), false),
            // Slint's linuxkms backend reports keys it has no name for as NUL. 0x1c to 0x1f would
            // be Control with \ ] ^ _, which no backend of Slint 1.19 sends as such: they send the
            // character of the key.
            None if ch < ' ' => return None,
            None => (xkb::utf32_to_keysym(ch as u32).raw(), true),
        };
        let location = *self.by_keysym.get(&keysym)?;
        Some(ResolvedKey { location, printable })
    }
}

/// Keysyms of the keys Slint reports as special characters (see `slint::platform::Key`).
fn special_keysym(ch: char) -> Option<u32> {
    use xkb::keysyms::*;
    Some(match ch {
        '\u{0008}' => KEY_BackSpace,
        '\u{0009}' => KEY_Tab,
        '\u{000a}' | '\u{000d}' => KEY_Return,
        '\u{001b}' => KEY_Escape,
        '\u{0019}' => KEY_ISO_Left_Tab,
        '\u{007f}' => KEY_Delete,
        // Not treated as a character, so that Shift+Space arrives with its Shift.
        '\u{0020}' => KEY_space,
        '\u{0010}' => KEY_Shift_L,
        '\u{0011}' => KEY_Control_L,
        '\u{0012}' => KEY_Alt_L,
        '\u{0013}' => KEY_ISO_Level3_Shift,
        '\u{0014}' => KEY_Caps_Lock,
        '\u{0015}' => KEY_Shift_R,
        '\u{0016}' => KEY_Control_R,
        '\u{0017}' => KEY_Super_L,
        '\u{0018}' => KEY_Super_R,
        '\u{F700}' => KEY_Up,
        '\u{F701}' => KEY_Down,
        '\u{F702}' => KEY_Left,
        '\u{F703}' => KEY_Right,
        '\u{F704}'..='\u{F71B}' => KEY_F1 + (ch as u32 - 0xF704),
        '\u{F727}' => KEY_Insert,
        '\u{F729}' => KEY_Home,
        '\u{F72B}' => KEY_End,
        '\u{F72C}' => KEY_Page_Up,
        '\u{F72D}' => KEY_Page_Down,
        '\u{F72F}' => KEY_Scroll_Lock,
        '\u{F730}' => KEY_Pause,
        '\u{F731}' => KEY_Print,
        '\u{F735}' => KEY_Menu,
        '\u{F748}' => KEY_XF86Back,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keycode, shift level and `printable` of what a text resolves to.
    fn resolve(text: &str) -> Option<(u32, u32, bool)> {
        let key = Keymap::new().expect("the default keymap compiles").resolve(text)?;
        Some((key.location.keycode.raw(), key.location.level, key.printable))
    }

    /// The letter keys of the default keymap: the letters of each row and the keycode of the first.
    const LETTER_ROWS: [(&str, u32); 3] = [("qwertyuiop", 24), ("asdfghjkl", 38), ("zxcvbnm", 52)];

    fn letter_keys() -> impl Iterator<Item = (char, u32)> {
        LETTER_ROWS.into_iter().flat_map(|(row, first)| row.chars().zip(first..))
    }

    #[test]
    fn nul_is_no_key() {
        assert_eq!(resolve("\0"), None);
    }

    #[test]
    fn control_characters_beyond_the_letters_are_no_key() {
        for text in ["\u{1c}", "\u{1d}", "\u{1e}", "\u{1f}"] {
            assert_eq!(resolve(text), None, "{text:?}");
        }
    }

    #[test]
    fn control_letters_arrive_at_the_letter_keys() {
        assert_eq!(letter_keys().count(), 26);
        for (letter, keycode) in letter_keys() {
            // With Control held, the backends of Slint send the letter itself.
            assert_eq!(resolve(&letter.to_string()), Some((keycode, 0, true)), "{letter:?}");
            // As a control character it arrives where Slint does not use that for a special key.
            let control = char::from(letter as u8 - 0x60);
            if special_keysym(control).is_none() {
                assert_eq!(resolve(&control.to_string()), Some((keycode, 0, false)), "Control+{letter}");
            }
        }
    }

    #[test]
    fn special_keys() {
        for (text, keycode) in [("\t", 23), ("\n", 36), ("\u{8}", 22), ("\u{1b}", 9), (" ", 65), ("\u{F748}", 166)] {
            assert_eq!(resolve(text), Some((keycode, 0, false)), "{text:?}");
        }
    }

    #[test]
    fn characters() {
        assert_eq!(resolve("a"), Some((38, 0, true)));
        assert_eq!(resolve("A"), Some((38, 1, true)));
        assert_eq!(resolve("1"), Some((10, 0, true)));
    }
}
