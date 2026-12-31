//! Translation from Slint key events (which only carry text) to xkb keycodes.
//!
//! Wayland clients want keycodes plus a keymap, Slint gives the text a key press produced.
//! So the keymap sent to clients is searched for a key that produces that text.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ffi::OsString;

use smithay::input::keyboard::{xkb, Keycode};

/// The key names of the keys that only some keyboards have among those for characters: the one
/// left of Z of ISO keyboards and the two more of Japanese ones.
const EXTRA_KEYS: [&str; 3] = ["LSGT", "AB11", "AE13"];

/// Where a keysym lives in the keymap.
#[derive(Clone, Copy, Debug)]
pub struct KeyLocation {
    pub keycode: Keycode,
    /// Which of the layouts of the keymap. The first one, 0, is in use unless a key needs another.
    pub layout: u32,
    /// Shift level: 0 is the plain key, 1 is the key with Shift, 2 and 3 are those with AltGr.
    pub level: u32,
}

pub struct Keymap {
    keymap: xkb::Keymap,
    by_keysym: HashMap<u32, KeyLocation>,
    /// By character, as layouts name many of them by another keysym than
    /// `xkb::utf32_to_keysym()` does, like U0627 for Arabic_alef. The best key comes first.
    by_char: HashMap<char, Vec<KeyLocation>>,
    /// The characters that take a dead key and another one, made when the first is asked for.
    composed: OnceCell<HashMap<char, [ComposingKey; 2]>>,
    /// The locale the clients are expected to compose by.
    locale: OsString,
}

/// A key and the keysym it has to give for a composed character.
type ComposingKey = (xkb::Keysym, KeyLocation);

/// The keysyms of dead keys, from `dead_grave` to `dead_longsolidusoverlay`.
const DEAD_KEYS: std::ops::RangeInclusive<u32> = 0xfe50..=0xfe93;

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
        Self::for_layout("", "")
    }

    /// An empty layout and variant are xkbcommon's default, which `XKB_DEFAULT_LAYOUT` and its
    /// neighbours set.
    fn for_layout(layout: &str, variant: &str) -> Option<Self> {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap =
            xkb::Keymap::new_from_names(&context, "", "", layout, variant, None, xkb::KEYMAP_COMPILE_NO_FLAGS)?;

        let mut found = Vec::new();
        let (min, max) = (keymap.min_keycode().raw(), keymap.max_keycode().raw());
        for raw in min..=max {
            let keycode = Keycode::new(raw);
            let name = keymap.key_get_name(keycode).unwrap_or_default();
            let extra = EXTRA_KEYS.contains(&name);
            // The keys for characters that every keyboard has, and the extra ones.
            let typing = extra
                || matches!(name, "TLDE" | "BKSL" | "SPCE")
                || (name.len() == 4 && ["AE", "AD", "AC", "AB"].iter().any(|row| name.starts_with(row)));
            let layouts = 0..keymap.num_layouts_for_key(keycode);
            let levels = |layout| (0..keymap.num_levels_for_key(keycode, layout).min(4)).map(move |it| (layout, it));
            for (layout, level) in layouts.flat_map(levels) {
                // A key that types several characters at once is the key of none of them.
                let [sym] = keymap.key_get_syms_by_level(keycode, layout, level) else { continue };
                // A keymap has keys for some characters that keyboards lack, like the
                // parentheses of a keypad or a dollar key. Those only count for what no other
                // key has. Slint may tell the release of a key as another of its characters,
                // which has to lead to the same key.
                //
                // Not so for keys like Menu or Delete, and Space: State::key() adds no Shift
                // or AltGr for them, unless Space has no other level, so their lowest level wins,
                // whatever key that is on.
                //
                // Another layout only counts for what those before it lack altogether, like the Latin
                // letters of "ru,us": clients are not told of a layout without need.
                let character = !matches!(xkb::keysym_to_utf32(*sym), 0..=0x20 | 0x7f);
                let (alt_gr, extra) = (character && level >= 2, character && extra);
                let rank = (layout, character && !typing, alt_gr, extra, level, raw);
                found.push((rank, sym.raw(), KeyLocation { keycode, layout, level }));
            }
        }
        found.sort_by_key(|(rank, ..)| *rank);
        let (by_keysym, by_char) = (HashMap::new(), HashMap::new());
        let mut this = Self { keymap, by_keysym, by_char, composed: OnceCell::new(), locale: locale() };
        for (_, keysym, location) in found {
            this.by_keysym.entry(keysym).or_insert(location);
            if let Some(ch @ ' '..) = char::from_u32(xkb::keysym_to_utf32(keysym.into())) {
                if this.types_its_level(location) {
                    this.by_char.entry(ch).or_default().push(location);
                }
            }
        }
        Some(this)
    }

    /// Whether a key is at its level with the Shift and AltGr that State::key() has down for it.
    /// The digits of most keypads need Num Lock instead, and with Shift the client gets an arrow or
    /// the like.
    fn types_its_level(&self, location: KeyLocation) -> bool {
        let shift = self.mask(xkb::MOD_NAME_SHIFT, self.wants_shift(location, false));
        let level3 = self.mask(xkb::MOD_NAME_ISO_LEVEL3_SHIFT, location.level >= 2);
        let mut state = xkb::State::new(&self.keymap);
        state.update_mask(shift | level3, 0, 0, 0, 0, location.layout);
        state.key_get_level(location.keycode, location.layout) == location.level
    }

    /// The bit of a modifier if it is set, for `xkb::State::update_mask()`.
    fn mask(&self, name: &str, set: bool) -> xkb::ModMask {
        match self.keymap.mod_get_index(name) {
            index if set && index < 32 => 1 << index,
            _ => 0,
        }
    }

    pub fn is_shift(&self, keycode: Keycode) -> bool {
        [xkb::keysyms::KEY_Shift_L, xkb::keysyms::KEY_Shift_R]
            .iter()
            .any(|sym| self.by_keysym.get(sym).is_some_and(|l| l.keycode == keycode))
    }

    pub fn shift(&self) -> Option<Keycode> {
        self.by_keysym.get(&xkb::keysyms::KEY_Shift_L).map(|l| l.keycode)
    }

    /// AltGr.
    pub fn level3(&self) -> Option<Keycode> {
        self.by_keysym.get(&xkb::keysyms::KEY_ISO_Level3_Shift).map(|l| l.keycode)
    }

    /// Whether this key makes a shortcut of the next one: Control, Alt or Super.
    pub fn is_shortcut_modifier(&self, keycode: Keycode) -> bool {
        use xkb::keysyms::*;
        [KEY_Control_L, KEY_Control_R, KEY_Alt_L, KEY_Super_L, KEY_Super_R]
            .iter()
            .any(|sym| self.by_keysym.get(sym).is_some_and(|l| l.keycode == keycode))
    }

    /// Whether a key needs Shift to get to a level, for a client with this state of Caps Lock.
    /// That turns the meaning of Shift around for most letters, but not for all: on a French
    /// layout, the key of é types 2 with Shift either way.
    pub fn wants_shift(&self, location: KeyLocation, caps_lock: bool) -> bool {
        let locked = self.mask(xkb::MOD_NAME_CAPS, caps_lock);
        let level3 = self.mask(xkb::MOD_NAME_ISO_LEVEL3_SHIFT, location.level >= 2);
        let mut state = xkb::State::new(&self.keymap);
        let mut reaches = |shift: bool| {
            state.update_mask(self.mask(xkb::MOD_NAME_SHIFT, shift) | level3, 0, locked, 0, 0, location.layout);
            state.key_get_level(location.keycode, location.layout) == location.level
        };
        // Neither does for the levels of keys with unusual types: go by the order of the levels.
        !reaches(false) && (reaches(true) || location.level % 2 == 1)
    }

    /// The same for a letter of a shortcut. What is on such a key without Shift may be the other case
    /// of the letter: then the shortcut is the same, and as Caps Lock can be why the text is a
    /// capital, that needs no Shift.
    pub fn wants_shift_in_shortcut(&self, text: &str, location: KeyLocation, caps_lock: bool) -> bool {
        // Of the two levels that differ by Shift, the one without.
        let below = self.keymap.key_get_syms_by_level(location.keycode, location.layout, location.level & !1);
        let below = below.first().and_then(|sym| char::from_u32(xkb::keysym_to_utf32(*sym)));
        let is_case = text.chars().next().zip(below).is_some_and(|(ch, below)| {
            // The first characters will do: the small letter of the Turkish İ is an i and a dot.
            ch.to_lowercase().next() == below.to_lowercase().next()
                || ch.to_uppercase().next() == below.to_uppercase().next()
        });
        !is_case && self.wants_shift(location, caps_lock)
    }

    /// The best key for a character.
    fn best(&self, ch: char) -> Option<&KeyLocation> {
        self.by_char.get(&ch)?.first()
    }

    /// The key for the `text` of a character, and whether Shift and AltGr have to be down for it,
    /// for a client with this state of Caps Lock. A Shift the user holds is only unwanted if it
    /// makes another character. `None` if the keymap lacks the character.
    ///
    /// The level alone does not tell: where Caps Lock does not change it, it still makes a capital
    /// of the letter there. That is also the only way to some capitals, like É on a French layout.
    pub fn reach(&self, text: &str, shift_held: bool, caps_lock: bool) -> Option<(KeyLocation, bool, bool)> {
        let ch = text.chars().next()?;
        let shift_mask = self.mask(xkb::MOD_NAME_SHIFT, true);
        let locked = self.mask(xkb::MOD_NAME_CAPS, caps_lock);
        let mut state = xkb::State::new(&self.keymap);
        let small = small_letter(ch).filter(|_| caps_lock);
        let mut locations: Vec<&KeyLocation> =
            [Some(ch), small].into_iter().flatten().filter_map(|ch| self.by_char.get(&ch)).flatten().collect();
        locations.sort_by_key(|location| location.layout);
        for location in locations {
            let level3 = location.level >= 2;
            let level3_mask = self.mask(xkb::MOD_NAME_ISO_LEVEL3_SHIFT, level3);
            for shift in [shift_held, false, true] {
                state.update_mask(if shift { shift_mask } else { 0 } | level3_mask, 0, locked, 0, 0, location.layout);
                if state.key_get_utf32(location.keycode) == ch as u32 {
                    return Some((*location, shift, level3));
                }
            }
        }
        // Better a letter of the wrong case than none.
        let location = *self.best(ch)?;
        Some((location, self.wants_shift(location, caps_lock), location.level >= 2))
    }

    /// Resolves the `text` of a Slint `KeyEvent`.
    pub fn resolve(&self, text: &str) -> Option<ResolvedKey> {
        let mut chars = text.chars();
        let ch = chars.next()?;
        if chars.next().is_some() {
            // Composed text (for example from an input method) has no key.
            return None;
        }
        let (location, printable) = match special_keysym(ch) {
            Some(keysym) => (self.by_keysym.get(&keysym), false),
            // Control+letter as a control character, as far as no special key claims it.
            None if matches!(ch, '\u{0001}'..='\u{001a}') => (self.best(char::from(ch as u8 + 0x60)), false),
            // Slint's linuxkms backend reports keys it has no name for as NUL. 0x1c to 0x1f would
            // be Control with \ ] ^ _, which no backend of Slint 1.19 sends as such: they send the
            // character of the key.
            None if ch < ' ' => return None,
            // A capital that no level has is still on the key of its small letter, see `reach()`.
            None => (self.best(ch).or_else(|| self.best(small_letter(ch)?)), true),
        };
        let location = *location?;
        // Khmer and Dzongkha layouts have Space only on Shift, which then has to be added.
        Some(ResolvedKey { location, printable: printable || (ch == ' ' && location.level > 0) })
    }

    /// The dead key and the key after it that together type a character no key has, as programs
    /// compose it that go by the locale of this process. Like [`Self::reach()`], each with whether
    /// Shift and AltGr have to be down for it. Both are keys of the first layout.
    pub fn compose(&self, text: &str, shift_held: bool, caps_lock: bool) -> Option<[(KeyLocation, bool, bool); 2]> {
        let mut chars = text.chars();
        let (ch, None) = (chars.next()?, chars.next()) else { return None };
        let keys = self.composed.get_or_init(|| self.all_composed()).get(&ch)?;
        let shift_mask = self.mask(xkb::MOD_NAME_SHIFT, true);
        let locked = self.mask(xkb::MOD_NAME_CAPS, caps_lock);
        let mut state = xkb::State::new(&self.keymap);
        Some(keys.map(|(sym, location)| {
            let level3 = location.level >= 2;
            let level3_mask = self.mask(xkb::MOD_NAME_ISO_LEVEL3_SHIFT, level3);
            // By the keysym, as dead keys have no character and Caps Lock can change that of a letter.
            let shift = [shift_held, false, true].into_iter().find(|shift| {
                state.update_mask(if *shift { shift_mask } else { 0 } | level3_mask, 0, locked, 0, 0, 0);
                state.key_get_one_sym(location.keycode) == sym
            });
            (location, shift.unwrap_or_else(|| self.wants_shift(location, caps_lock)), level3)
        }))
    }

    /// What a key types by itself at its level, in small letters: the name Slint gives the release
    /// of a composed letter, after that of the key it was composed with.
    pub fn typed_alone(&self, location: KeyLocation) -> Option<String> {
        let syms = self.keymap.key_get_syms_by_level(location.keycode, location.layout, location.level);
        let ch = char::from_u32(xkb::keysym_to_utf32(*syms.first()?)).filter(|ch| *ch != '\0')?;
        Some(ch.to_lowercase().collect())
    }

    /// Everything a dead key of the keymap and another key compose. xkbcommon does not tell what
    /// is in its table, so all pairs are tried.
    fn all_composed(&self) -> HashMap<char, [ComposingKey; 2]> {
        use xkb::compose;
        let mut composed = HashMap::new();
        // Which would be a panic.
        if self.locale.as_encoded_bytes().contains(&0) {
            return composed;
        }
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        // Fails without the locale data of libX11.
        let Ok(table) = compose::Table::new_from_locale(&context, &self.locale, compose::COMPILE_NO_FLAGS) else {
            return composed;
        };
        let mut state = compose::State::new(&table, compose::STATE_NO_FLAGS);
        let reachable = self.by_keysym.iter().filter(|(_, at)| at.layout == 0 && self.types_its_level(**at));
        let mut keys: Vec<ComposingKey> = reachable.map(|(sym, at)| ((*sym).into(), *at)).collect();
        // The keys that are the easiest to reach first, for a character with several ways.
        keys.sort_by_key(|(sym, at)| (at.level, sym.raw()));
        let is_dead = |(sym, _): &ComposingKey| DEAD_KEYS.contains(&sym.raw());
        let dead_keys: Vec<ComposingKey> = keys.iter().copied().filter(is_dead).collect();
        // Some accents are typed on their own with two dead keys.
        keys.sort_by_key(is_dead);
        for dead in dead_keys {
            for other in &keys {
                state.reset();
                state.feed(dead.0);
                state.feed(other.0);
                if state.status() != compose::Status::Composed {
                    continue;
                }
                let text = state.utf8().unwrap_or_default();
                let mut chars = text.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    composed.entry(ch).or_insert([dead, *other]);
                }
            }
        }
        composed
    }
}

/// The locale that programs started from here compose by.
fn locale() -> OsString {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    set("LC_ALL").or_else(|| set("LC_CTYPE")).or_else(|| set("LANG")).unwrap_or_else(|| "C".into())
}

/// The letter that Caps Lock makes this capital of.
fn small_letter(ch: char) -> Option<char> {
    let mut small = ch.to_lowercase();
    small.next().filter(|small| *small != ch).filter(|_| small.next().is_none())
}

/// Whether the `text` of a Slint key event is a character, not the name of a special key.
/// Unlike [`Keymap::resolve()`], this does not ask whether the keymap has a key for it.
pub fn is_character(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(ch) = chars.next() else { return false };
    // Slint names special keys with control characters and the private use area.
    chars.next().is_none() && special_keysym(ch).is_none() && ch >= ' ' && !matches!(ch, '\u{e000}'..='\u{f8ff}')
}

/// Whether these are the texts of one key of a keypad, whose digits and arrows change places when
/// NumLock is switched or Shift goes down or up.
pub fn on_same_keypad_key(text: &str, other: &str) -> bool {
    const KEYS: [(&str, &str); 11] = [
        ("0", "\u{F727}"),
        ("1", "\u{F72B}"),
        ("2", "\u{F701}"),
        ("3", "\u{F72D}"),
        ("4", "\u{F702}"),
        ("6", "\u{F703}"),
        ("7", "\u{F729}"),
        ("8", "\u{F700}"),
        ("9", "\u{F72C}"),
        (".", "\u{7f}"),
        (",", "\u{7f}"),
    ];
    KEYS.contains(&(text, other)) || KEYS.contains(&(other, text))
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

    /// The evdev code (that of `linux/input-event-codes.h`) and the level of a character.
    fn key_of(layout: &str, ch: char) -> Option<(u32, u32)> {
        let keymap = Keymap::for_layout(layout, "").expect("the keymap compiles");
        let key = keymap.resolve(&ch.to_string())?.location;
        Some((key.keycode.raw() - 8, key.level))
    }

    #[test]
    fn parentheses_and_dollar_are_on_the_keys_of_their_digits() {
        // Not on the keys of their own that the keymap has, evdev 179, 180 and 434.
        assert_eq!(key_of("us", '('), Some((10, 1)));
        assert_eq!(key_of("us", ')'), Some((11, 1)));
        assert_eq!(key_of("us", '$'), Some((5, 1)));
        assert_eq!(key_of("de", '('), Some((9, 1)));
        assert_eq!(key_of("de", ')'), Some((10, 1)));
        assert_eq!(key_of("gb", '('), Some((10, 1)));
    }

    #[test]
    fn the_extra_key_of_iso_keyboards_counts_where_no_other_key_does_without_alt_gr() {
        // A keyboard for the us layout does not have it.
        assert_eq!(key_of("us", '<'), Some((51, 1)));
        assert_eq!(key_of("us", '>'), Some((52, 1)));
        assert_eq!(key_of("us", '|'), Some((43, 1)));
        assert_eq!(key_of("de", '<'), Some((86, 0)));
        assert_eq!(key_of("de", '>'), Some((86, 1)));
        assert_eq!(key_of("de", '|'), Some((86, 2)));
        assert_eq!(key_of("gb", '\\'), Some((86, 0)));
    }

    #[test]
    fn brackets_that_need_alt_gr() {
        for (ch, code) in [('{', 8), ('[', 9), (']', 10), ('}', 11)] {
            assert_eq!(key_of("de", ch), Some((code, 2)), "{ch:?}");
        }
        let de = Keymap::for_layout("de", "").unwrap();
        assert!(de.level3().is_some());
    }

    #[test]
    fn special_keys_stay_on_their_lowest_level() {
        // German with the US variant has Menu on AltGr of the M key as well, which would type "m"
        // as no AltGr is added for Menu.
        let keymap = Keymap::for_layout("de", "us").expect("the keymap compiles");
        let menu = keymap.resolve("\u{F735}").expect("a key for Menu").location;
        assert_eq!((menu.keycode.raw() - 8, menu.level), (127, 0));
    }

    #[test]
    fn characters_and_the_names_of_special_keys() {
        for text in ["a", "(", "ß", "€"] {
            assert!(is_character(text), "{text:?}");
        }
        for text in ["", "\0", " ", "\n", "\u{1}", "\u{10}", "\u{13}", "\u{7f}", "\u{F700}", "ab"] {
            assert!(!is_character(text), "{text:?}");
        }
    }

    #[test]
    fn characters_the_layout_names_by_another_keysym() {
        // U0627 in the Urdu layout is what libxkbcommon calls Arabic_alef, U2019 in the Ukrainian
        // one rightsinglequotemark and U2116 in the Georgian one numerosign.
        for (layout, ch, key) in [("pk", '\u{627}', (30, 0)), ("ua", '\u{2019}', (3, 3)), ("ge", '\u{2116}', (5, 2))] {
            assert_eq!(key_of(layout, ch), Some(key), "{layout} {ch:?}");
        }
    }

    #[test]
    fn what_needs_num_lock_is_no_key_of_a_character() {
        // The Armenian layout has no digits but those of the keypad, which Shift does not give.
        assert_eq!(key_of("am", '1'), None);
        assert_eq!(key_of("us", '1'), Some((2, 0)));
    }

    #[test]
    fn nul_is_no_key() {
        assert_eq!(resolve("\0"), None);
    }

    #[test]
    fn composed_text_is_not_the_key_of_its_first_character() {
        // As an input method of the host composes it, also one letter with a combining accent.
        for text in ["ab", "a ", "e\u{301}", "\nx"] {
            assert_eq!(resolve(text), None, "{text:?}");
        }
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

    /// Whether Shift is needed for a character without and with Caps Lock.
    fn shift_for(layout: &str, ch: char) -> (bool, bool) {
        let keymap = Keymap::for_layout(layout, "").expect("the keymap compiles");
        let location = keymap.resolve(&ch.to_string()).expect("a key").location;
        (keymap.wants_shift(location, false), keymap.wants_shift(location, true))
    }

    #[test]
    fn caps_lock_turns_shift_around_for_letters_only() {
        assert_eq!(shift_for("us", 'a'), (false, true));
        assert_eq!(shift_for("us", 'A'), (true, false));
        assert_eq!(shift_for("de", 'ä'), (false, true));
        for (layout, ch) in [("us", '1'), ("us", ','), ("de", '@'), ("fr", 'é')] {
            assert_eq!(shift_for(layout, ch), (false, false), "{layout} {ch:?}");
        }
        for (layout, ch) in [("us", '!'), ("us", '<'), ("fr", '2'), ("us", '¦')] {
            assert_eq!(shift_for(layout, ch), (true, true), "{layout} {ch:?}");
        }
    }

    /// The evdev code of the key for a character, and whether it needs Shift and AltGr.
    fn reach(layout: &str, text: &str, shift_held: bool, caps_lock: bool) -> Option<(u32, bool, bool)> {
        let keymap = Keymap::for_layout(layout, "").expect("the keymap compiles");
        let (location, shift, level3) = keymap.reach(text, shift_held, caps_lock)?;
        Some((location.keycode.raw() - 8, shift, level3))
    }

    #[test]
    fn capitals_that_no_level_has_need_caps_lock() {
        for (layout, text, code) in [("fr", "É", 3), ("cz", "Š", 4), ("it", "È", 26)] {
            assert_eq!(reach(layout, text, false, true), Some((code, false, false)), "{layout}");
            // Shift gives the digit or the other letter there.
            assert_eq!(reach(layout, text, true, true), Some((code, false, false)), "{layout}");
            assert_eq!(reach(layout, text, false, false), None, "{layout}");
        }
    }

    #[test]
    fn small_letters_stay_small_with_caps_lock() {
        // The first key for ł, AltGr+K, gives Ł then. AltGr+Shift+L does not.
        assert_eq!(reach("al", "ł", false, false), Some((37, false, true)));
        assert_eq!(reach("al", "ł", false, true), Some((38, true, true)));
        assert_eq!(reach("us", "a", false, true), Some((30, true, false)));
        assert_eq!(reach("us", "A", false, true), Some((30, false, false)));
    }

    #[test]
    fn a_held_shift_is_wanted_unless_it_makes_another_character() {
        assert_eq!(reach("us", "A", true, false), Some((30, true, false)));
        assert_eq!(reach("us", "a", true, false), Some((30, false, false)));
        assert_eq!(reach("us", "=", true, false), Some((13, false, false)));
        // The key of this digit has no other level.
        assert_eq!(reach("in(guj)", "\u{aec}", true, false), Some((7, true, false)));
        assert_eq!(reach("in(guj)", "\u{aec}", false, false), Some((7, false, false)));
    }

    #[test]
    fn a_character_out_of_reach_is_taken_by_its_level() {
        // Caps Lock leaves no way to é there, which is better as É than lost.
        assert_eq!(reach("fr", "é", false, true), Some((3, false, false)));
        assert_eq!(reach("us", "é", false, true), None);
    }

    #[test]
    fn keys_that_make_shortcuts() {
        let keymap = Keymap::new().expect("the default keymap compiles");
        let is = |text: &str| keymap.is_shortcut_modifier(keymap.resolve(text).expect("a key").location.keycode);
        for text in ["\u{11}", "\u{12}", "\u{16}", "\u{17}", "\u{18}"] {
            assert!(is(text), "{text:?}");
        }
        for text in ["\u{10}", "\u{13}", "\u{14}", "\u{15}", "a"] {
            assert!(!is(text), "{text:?}");
        }
    }

    #[test]
    fn digits_and_arrows_of_the_keypad() {
        assert!(on_same_keypad_key("1", "\u{F72B}"));
        assert!(on_same_keypad_key("\u{7f}", "."));
        assert!(!on_same_keypad_key("1", "\u{F702}"));
        assert!(!on_same_keypad_key("1", "1"));
    }

    #[test]
    fn keys_without_a_character() {
        // By the codes of `linux/input-event-codes.h`, and all without Shift or AltGr but the
        // one Slint has for Shift+Tab.
        let codes = [
            ("\u{10}", 42),
            ("\u{11}", 29),
            ("\u{12}", 56),
            ("\u{14}", 58),
            ("\u{15}", 54),
            ("\u{16}", 97),
            ("\u{17}", 125),
            ("\u{18}", 126),
            ("\u{7f}", 111),
            ("\u{F700}", 103),
            ("\u{F701}", 108),
            ("\u{F702}", 105),
            ("\u{F703}", 106),
            ("\u{F704}", 59),
            ("\u{F70D}", 68),
            ("\u{F70E}", 87),
            ("\u{F70F}", 88),
            ("\u{F727}", 110),
            ("\u{F729}", 102),
            ("\u{F72B}", 107),
            ("\u{F72C}", 104),
            ("\u{F72D}", 109),
            ("\u{F72F}", 70),
            ("\u{F731}", 99),
        ];
        for (text, code) in codes {
            assert_eq!(resolve(text), Some((code + 8, 0, false)), "{text:?}");
        }
        assert_eq!(resolve("\u{19}"), Some((15 + 8, 1, false)));
        // AltGr is not on the right Alt key of the default layout, which is an Alt like the left
        // one, but on the key xkb has for nothing else (`<LVL3>`).
        assert_eq!(resolve("\u{13}"), Some((92, 0, false)));
    }

    /// The layout, the evdev code and the level of the key for a character.
    fn place_of(layouts: &str, ch: char) -> Option<(u32, u32, u32)> {
        let keymap = Keymap::for_layout(layouts, "").expect("the keymap compiles");
        let at = keymap.resolve(&ch.to_string())?.location;
        Some((at.layout, at.keycode.raw() - 8, at.level))
    }

    #[test]
    fn another_layout_has_what_the_first_one_lacks() {
        assert_eq!(place_of("ru,us", 'q'), Some((1, 16, 0)));
        assert_eq!(place_of("ru,us", '@'), Some((1, 3, 1)));
        assert_eq!(place_of("ru,gr,us", 'q'), Some((2, 16, 0)));
        assert_eq!(place_of("ru,us", 'ê'), None);
        // On another key in both, and by AltGr in the first.
        assert_eq!(place_of("ru,us", '.'), Some((0, 53, 0)));
        assert_eq!(place_of("de,us", '@'), Some((0, 16, 2)));
        // Only on a key that keyboards lack in the first.
        assert_eq!(place_of("ru,us", '$').map(|(layout, ..)| layout), Some(0));
        // Keys without a character are those of the first, in the default keymap as well.
        for text in ["\u{8}", "\u{10}", "\u{11}", "\u{13}", "\u{F700}", " "] {
            let layout = Keymap::for_layout("ru,us", "").unwrap().resolve(text).expect("a key").location.layout;
            assert_eq!(layout, 0, "{text:?}");
        }
    }

    #[test]
    fn caps_lock_prefers_the_first_layout_as_well() {
        let layout = |layouts, text| {
            let keymap = Keymap::for_layout(layouts, "").unwrap();
            keymap.reach(text, false, true).map(|(location, shift, _)| (location.layout, shift))
        };
        assert_eq!(layout("ru,us", "a"), Some((1, true)));
        assert_eq!(layout("ru,us", "A"), Some((1, false)));
        // The first has it as é with Caps Lock, the second on a level of its own.
        assert_eq!(layout("fr,es(nodeadkeys)", "É"), Some((0, false)));
        assert_eq!(layout("fr,ca", "É"), Some((0, false)));
    }

    #[test]
    fn space_that_is_on_shift_only() {
        for (layout, expected) in [("us", (0, false)), ("kh", (1, true)), ("bt", (1, true))] {
            let key = Keymap::for_layout(layout, "").unwrap().resolve(" ").expect("a key");
            assert_eq!((key.location.level, key.printable), expected, "{layout}");
        }
        assert_eq!(reach("kh", " ", false, false), Some((57, true, false)));
        assert_eq!(reach("kh", " ", true, true), Some((57, true, false)));
    }

    #[test]
    fn shortcuts_need_shift_unless_it_makes_the_other_case() {
        let wants_shift = |layout, variant, text| {
            let keymap = Keymap::for_layout(layout, variant).unwrap();
            keymap.wants_shift_in_shortcut(text, keymap.resolve(text).expect("a key").location, false)
        };
        for (layout, variant, text) in
            [("us", "", "c"), ("us", "", "C"), ("tr", "", "İ"), ("tr", "", "I"), ("fr", "", "É")]
        {
            assert!(!wants_shift(layout, variant, text), "{layout} {text}");
        }
        for (layout, variant, text) in [("ge", "ru", "c"), ("in", "iipa", "x"), ("th", "", "ฉ"), ("il", "", "Q")] {
            assert!(wants_shift(layout, variant, text), "{layout} {text}");
        }
    }

    /// The evdev codes of the keys a character is composed of, and whether each needs Shift and
    /// AltGr. Needs the locale data of libX11.
    fn composed_of(layout: &str, ch: char, shift_held: bool, caps_lock: bool) -> Option<[(u32, bool, bool); 2]> {
        let mut keymap = Keymap::for_layout(layout, "").expect("the keymap compiles");
        keymap.locale = "en_US.UTF-8".into();
        let keys = keymap.compose(&ch.to_string(), shift_held, caps_lock)?;
        Some(keys.map(|(location, shift, level3)| (location.keycode.raw() - 8, shift, level3)))
    }

    #[test]
    fn letters_with_an_accent_are_composed_of_a_dead_key_and_the_letter() {
        for (layout, ch, dead, letter) in [
            ("fr", 'ê', (26, false, false), (18, false, false)),
            ("fr", 'Ê', (26, false, false), (18, true, false)),
            ("fr", 'ï', (26, true, false), (23, false, false)),
            ("es", 'á', (40, false, false), (30, false, false)),
            ("gr", 'ά', (39, false, false), (30, false, false)),
            ("be", 'ñ', (53, false, true), (49, false, false)),
        ] {
            assert_eq!(composed_of(layout, ch, false, false), Some([dead, letter]), "{layout} {ch:?}");
        }
    }

    #[test]
    fn composing_goes_by_caps_lock_and_the_shift_that_is_held() {
        let dead = (26, false, false);
        assert_eq!(composed_of("fr", 'ê', false, true), Some([dead, (18, true, false)]));
        assert_eq!(composed_of("fr", 'Ê', false, true), Some([dead, (18, false, false)]));
        assert_eq!(composed_of("fr", 'Ê', true, false), Some([dead, (18, true, false)]));
        assert_eq!(composed_of("fr", 'ê', true, false), Some([dead, (18, false, false)]));
    }

    #[test]
    fn an_accent_alone_is_composed_as_well() {
        // The German key of ^ is a dead one.
        assert!(Keymap::for_layout("de", "").unwrap().resolve("^").is_none());
        assert_eq!(composed_of("de", '^', false, false).map(|keys| keys[0]), Some((41, false, false)));
    }

    #[test]
    fn what_no_dead_key_of_the_keymap_makes_is_not_composed() {
        assert_eq!(composed_of("us", 'ê', false, false), None);
        assert_eq!(composed_of("fr", 'я', false, false), None);
        let mut keymap = Keymap::for_layout("fr", "").unwrap();
        keymap.locale = "en_US.UTF-8".into();
        for text in ["", "e\u{302}", "\0"] {
            assert!(keymap.compose(text, false, false).is_none(), "{text:?}");
        }
    }

    #[test]
    fn a_locale_without_a_table_composes_nothing() {
        let mut keymap = Keymap::for_layout("fr", "").unwrap();
        for locale in ["xx_YY.UTF-8", "a\0b"] {
            keymap.locale = locale.into();
            assert!(keymap.all_composed().is_empty(), "{locale:?}");
        }
    }
}
