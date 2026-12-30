//! What a client gets for characters that only another layout of its keymap has than the first, or
//! that need Shift on an unusual level. It reads the keys as clients do, with the modifiers and the
//! layout it is told.

use smithay::input::keyboard::{xkb, Keycode};

use super::client::KeyboardEvent::{self, Key, Modifiers};
use super::{Client, Fixture, BLUE, RED};

const BACKSPACE: &str = "\u{8}";
const SHIFT: &str = "\u{10}";
const CONTROL: &str = "\u{11}";
const ALT_GR: &str = "\u{13}";
const CAPS_LOCK: &str = "\u{14}";

// Codes of `linux/input-event-codes.h`.
const KEY_2: u32 = 3;
const KEY_Q: u32 = 16;
const KEY_LEFTCTRL: u32 = 29;
const KEY_A: u32 = 30;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_Z: u32 = 44;
const KEY_C: u32 = 46;
const KEY_SPACE: u32 = 57;

// As xkb names them in every keymap.
const SHIFT_MASK: u32 = 1;
const CONTROL_MASK: u32 = 4;

/// The characters of all pages of the keyboard of examples/launcher, as it has them for keys.
const CHARACTERS: &str = concat!(
    "qwertyuiopasdfghjklzxcvbnm",
    "QWERTYUIOPASDFGHJKLZXCVBNM",
    "1234567890@#$%&*-_+=/!?:;'\"",
    "[]{}<>^~|\\()`",
    ",. "
);

struct Typist {
    fixture: Fixture,
    client: Client,
    keymap: xkb::Keymap,
}

/// A press that types something.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Press {
    character: char,
    /// The modifiers that were depressed, and the layout.
    modifiers: u32,
    layout: u32,
}

impl Typist {
    fn new(layout: &str, variant: &str) -> Self {
        let names = [("XKB_DEFAULT_LAYOUT", layout), ("XKB_DEFAULT_VARIANT", variant)];
        let before = names.map(|(name, _)| std::env::var_os(name));
        for (name, value) in names {
            std::env::set_var(name, value);
        }
        // The keymap is made in here.
        let fixture = Fixture::new();
        for ((name, _), before) in names.into_iter().zip(before) {
            match before {
                Some(before) => std::env::set_var(name, before),
                None => std::env::remove_var(name),
            }
        }
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(&context, "", "", layout, variant, None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("the keymap compiles");
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        fixture.compositor.activate(toplevel.id);
        fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
        fixture.settle();
        Self { fixture, client, keymap }
    }

    /// Passes on keys of the UI, each with whether it goes down.
    fn keys(&self, keys: &[(&str, bool)]) {
        for (text, pressed) in keys {
            self.fixture.compositor.key(text, *pressed);
        }
        self.fixture.settle();
    }

    /// Presses and releases one key after the other.
    fn tap(&self, characters: &str) {
        for ch in characters.chars() {
            self.fixture.compositor.key(&ch.to_string(), true);
            self.fixture.compositor.key(&ch.to_string(), false);
        }
        self.fixture.settle();
    }

    fn events(&self) -> Vec<KeyboardEvent> {
        self.client.log(|log| log.keyboard.clone())
    }

    /// The presses that type something, and the characters of those keys that are still down by
    /// the modifiers and the layout of now, which is what GTK goes on typing.
    fn read(&self) -> (Vec<Press>, String) {
        let mut state = xkb::State::new(&self.keymap);
        let (mut presses, mut down) = (Vec::new(), Vec::new());
        let (mut modifiers, mut layout) = (0, 0);
        let character = |state: &xkb::State, code: u32| {
            let keysym = state.key_get_one_sym(Keycode::new(code + 8));
            char::from_u32(xkb::keysym_to_utf32(keysym)).filter(|ch| *ch != '\0')
        };
        for event in self.events() {
            match event {
                Modifiers(depressed, latched, locked, group) => {
                    (modifiers, layout) = (depressed, group);
                    state.update_mask(depressed, latched, locked, 0, 0, group);
                }
                Key(code, true) => {
                    assert!(!down.contains(&code), "{code} goes down twice");
                    down.push(code);
                    presses.extend(character(&state, code).map(|character| Press { character, modifiers, layout }));
                }
                Key(code, false) => {
                    assert!(down.contains(&code), "{code} goes up without being down");
                    down.retain(|other| *other != code);
                }
            }
        }
        (presses, down.into_iter().filter_map(|code| character(&state, code)).collect())
    }

    fn typed(&self) -> String {
        self.read().0.into_iter().map(|press| press.character).collect()
    }

    fn repeats(&self) -> String {
        self.read().1
    }

    /// Checks that no key is down, and that neither a modifier nor another layout is left.
    fn check_rest(&self) {
        let mut down = Vec::new();
        let mut told = Modifiers(0, 0, 0, 0);
        for event in self.events() {
            match event {
                Key(code, true) => down.push(code),
                Key(code, false) => down.retain(|other| *other != code),
                Modifiers(..) => told = event,
            }
        }
        assert_eq!(down, [], "keys that stay down");
        assert_eq!(told, Modifiers(0, 0, 0, 0));
    }
}

/// Types everything there is on the on-screen keyboard.
fn check_whole(layout: &str, variant: &str) {
    let typist = Typist::new(layout, variant);
    typist.tap(CHARACTERS);
    assert_eq!(typist.typed(), CHARACTERS, "{layout} {variant}");
    typist.check_rest();

    // Each goes down before the one before it is up, with Backspace held all the time.
    let typist = Typist::new(layout, variant);
    let mut keys = vec![(BACKSPACE, true)];
    let pairs = ["a@", "@b", "[c", "D]", "|e", "\\F"];
    for pair in pairs {
        let (first, second) = pair.split_at(1);
        keys.extend([(first, true), (second, true), (first, false), (second, false)]);
    }
    keys.push((BACKSPACE, false));
    typist.keys(&keys);
    assert_eq!(typist.typed(), format!("\u{8}{}", pairs.concat()), "{layout} {variant}");
    typist.check_rest();
}

pub fn the_whole_keyboard_arrives() {
    for (layout, variant) in [("us", ""), ("us", "intl"), ("fr", ""), ("jp", ""), ("de", "nodeadkeys")] {
        check_whole(layout, variant);
    }
}

pub fn characters_of_a_second_layout_arrive() {
    check_whole("us,ru", "");
    check_whole("ru,us", "");
    // A third one, too.
    check_whole("ru,gr,us", "");

    let typist = Typist::new("ru,us", "");
    typist.tap("яqЯQ.[ю");
    assert_eq!(typist.typed(), "яqЯQ.[ю");
    let layouts: Vec<u32> = typist.read().0.iter().map(|press| press.layout).collect();
    assert_eq!(layouts, [0, 1, 0, 1, 0, 1, 0]);
    typist.check_rest();
}

/// Both layouts have these, on other keys and levels.
pub fn the_first_layout_wins() {
    let typist = Typist::new("ru,us", "");
    typist.tap(".,/?:;\"1! ");
    assert_eq!(typist.typed(), ".,/?:;\"1! ");
    assert!(typist.read().0.iter().all(|press| press.layout == 0), "{:?}", typist.read().0);
    let typist = Typist::new("de,us", "");
    typist.tap("yz@[");
    assert_eq!(typist.typed(), "yz@[");
    assert!(typist.read().0.iter().all(|press| press.layout == 0), "{:?}", typist.read().0);
}

/// GTK looks up what a key types each time it repeats it, so the layout has to stay for as long.
pub fn a_held_key_goes_on_typing_its_character() {
    let typist = Typist::new("ru,us", "");
    for text in ["q", "Q", "@"] {
        typist.keys(&[(text, true)]);
        assert_eq!(typist.repeats(), text);
        // Slint repeats presses as well.
        typist.keys(&[(text, true)]);
        assert_eq!(typist.repeats(), text);
        typist.keys(&[(text, false)]);
        typist.check_rest();
    }
    assert_eq!(typist.typed(), "qQ@");

    // The key that went down last is the one that repeats, whichever goes up first.
    for (first, second) in [("q", "я"), ("я", "q"), ("q", "w")] {
        typist.keys(&[(first, true), (second, true)]);
        assert!(typist.repeats().ends_with(second), "{first} {second}");
        typist.keys(&[(first, false)]);
        assert_eq!(typist.repeats(), second);
        typist.keys(&[(second, false)]);
        typist.check_rest();
    }
    // The user lets go of the Shift that is lifted for the key.
    typist.keys(&[(SHIFT, true), ("q", true), (SHIFT, false)]);
    assert_eq!(typist.repeats(), "q");
    typist.keys(&[("q", false)]);
    typist.check_rest();
}

/// Slint names a key by what it types when it goes up.
pub fn keys_go_up_whatever_their_release_is_called() {
    let typist = Typist::new("ru,us", "");
    for (modifier, pressed, released) in [
        (SHIFT, "a", "A"),
        // @ is in the second layout, and 2 on the same key in the first one.
        (SHIFT, "2", "@"),
        (SHIFT, "[", "{"),
        (SHIFT, "'", "\""),
        // As on a German keyboard.
        (ALT_GR, "q", "@"),
        (ALT_GR, "e", "€"),
    ] {
        // The modifier goes down, or up, while the key is down.
        typist.keys(&[(pressed, true), (modifier, true), (released, false)]);
        typist.keys(&[(modifier, false)]);
        typist.check_rest();
        typist.keys(&[(modifier, true), (released, true), (modifier, false), (pressed, false)]);
        typist.check_rest();
    }
    // Another key stays down.
    typist.keys(&[("я", true), ("a", true), (SHIFT, true), ("A", false), (SHIFT, false)]);
    assert_eq!(typist.repeats(), "я");
    typist.keys(&[("я", false)]);
    typist.check_rest();
}

pub fn shortcuts_with_letters_of_a_second_layout() {
    let typist = Typist::new("ru,us", "");
    typist.keys(&[(CONTROL, true)]);
    typist.tap("abcdefghijklmnopqrstuvwxyz");
    typist.keys(&[(CONTROL, false)]);
    typist.check_rest();
    let expected =
        |modifiers| ('a'..='z').map(move |character| Press { character, modifiers, layout: 1 }).collect::<Vec<_>>();
    assert_eq!(typist.read().0, expected(CONTROL_MASK));

    // A capital can come from Caps Lock and gets no Shift. One that is held stays, and Control may
    // go up first.
    let typist = Typist::new("ru,us", "");
    typist.keys(&[(CONTROL, true), ("C", true), ("C", false), (SHIFT, true), ("C", true), (SHIFT, false)]);
    typist.keys(&[(CONTROL, false), ("c", false)]);
    typist.check_rest();
    let press = |character, modifiers| Press { character, modifiers, layout: 1 };
    assert_eq!(typist.read().0, [press('c', CONTROL_MASK), press('C', CONTROL_MASK | SHIFT_MASK)]);
    // Those of the first layout go on as ever.
    let typist = Typist::new("ru,us", "");
    typist.keys(&[(CONTROL, true), ("с", true), ("с", false), (CONTROL, false)]);
    assert_eq!(typist.read().0, [Press { character: 'с', modifiers: CONTROL_MASK, layout: 0 }]);
}

pub fn caps_lock_counts_in_every_layout() {
    let typist = Typist::new("ru,us", "");
    typist.keys(&[(CAPS_LOCK, true), (CAPS_LOCK, false)]);
    typist.tap("aAяЯ1@");
    typist.keys(&[("a", true)]);
    assert_eq!(typist.repeats(), "a");
    typist.keys(&[("a", false), (CAPS_LOCK, true), (CAPS_LOCK, false)]);
    typist.tap("aA");
    assert_eq!(typist.typed(), "aAяЯ1@aaA");
    typist.check_rest();
}

pub fn shift_and_alt_gr_of_a_second_layout() {
    let typist = Typist::new("ru,de", "");
    typist.keys(&[("@", true)]);
    assert_eq!(typist.repeats(), "@");
    typist.keys(&[("@", false), (SHIFT, true), ("@", true), ("@", false), ("ä", true), ("ä", false), (SHIFT, false)]);
    typist.keys(&[(ALT_GR, true), ("Ö", true), ("ö", false), (ALT_GR, false)]);
    assert_eq!(typist.typed(), "@@äÖ");
    typist.check_rest();
}

pub fn shift_is_added_where_only_that_has_the_key() {
    // On these, Space alone types something else.
    for layout in ["kh", "bt", "kh,us"] {
        let typist = Typist::new(layout, "");
        typist.keys(&[(" ", true)]);
        assert_eq!(typist.repeats(), " ", "{layout}");
        typist.keys(&[(" ", false), (SHIFT, true), (" ", true), (" ", false), (SHIFT, false)]);
        assert_eq!(typist.typed(), "  ", "{layout}");
        typist.check_rest();
    }
    // The letters are on Shift there, below others.
    for (layout, variant, letter) in [
        ("ge", "ru", "c"),
        ("in", "iipa", "x"),
        ("la", "stea", "x"),
        ("lk", "us", "f"),
        // A letter without a case.
        ("th", "", "ฉ"),
    ] {
        let typist = Typist::new(layout, variant);
        typist.keys(&[(CONTROL, true)]);
        typist.tap(letter);
        assert_eq!(typist.typed(), letter, "{layout} {variant}");
        // With Shift held by the user, that one does.
        typist.keys(&[(SHIFT, true)]);
        typist.tap(letter);
        assert_eq!(typist.typed(), letter.repeat(2), "{layout} {variant}");
        typist.keys(&[(SHIFT, false), (CONTROL, false)]);
        typist.check_rest();
    }
}

/// The case of a letter in a shortcut can come from Caps Lock.
pub fn no_shift_is_added_for_the_other_case_of_a_letter() {
    for (layout, capital, character) in [("us", "C", 'c'), ("tr", "İ", 'i'), ("tr", "I", 'ı'), ("ru", "С", 'с')] {
        let typist = Typist::new(layout, "");
        typist.keys(&[(CONTROL, true)]);
        typist.tap(capital);
        typist.keys(&[(CONTROL, false)]);
        assert_eq!(typist.read().0, [Press { character, modifiers: CONTROL_MASK, layout: 0 }], "{layout}");
        typist.check_rest();
    }
    // Nor for Space where it needs none.
    let typist = Typist::new("us", "");
    typist.tap(" ");
    assert_eq!(typist.events().last(), Some(&Key(KEY_SPACE, false)));
    assert_eq!(typist.read().0, [Press { character: ' ', modifiers: 0, layout: 0 }]);
}

/// With one layout nothing is said that was not said before there could be another.
pub fn one_layout_is_told_as_ever() {
    let typist = Typist::new("us", "");
    let before = typist.events().len();
    typist.tap("a@");
    typist.keys(&[(CONTROL, true), ("c", true), ("c", false), (CONTROL, false)]);
    let expected = [
        Key(KEY_A, true),
        Key(KEY_A, false),
        Key(KEY_LEFTSHIFT, true),
        Modifiers(SHIFT_MASK, 0, 0, 0),
        Key(KEY_2, true),
        Key(KEY_2, false),
        Key(KEY_LEFTSHIFT, false),
        Modifiers(0, 0, 0, 0),
        Key(KEY_LEFTCTRL, true),
        Modifiers(CONTROL_MASK, 0, 0, 0),
        Key(KEY_C, true),
        Key(KEY_C, false),
        Key(KEY_LEFTCTRL, false),
        Modifiers(0, 0, 0, 0),
    ];
    assert_eq!(typist.events()[before..], expected);
}

/// It gets the keyboard while a character of the second layout is held in another one.
pub fn the_next_client_is_told_the_first_layout() {
    let typist = Typist::new("ru,us", "");
    let (other, toplevel) = typist.fixture.client_with_window("two", 200, 100, BLUE);
    typist.keys(&[("q", true)]);
    assert_eq!(typist.repeats(), "q");
    typist.fixture.compositor.activate(toplevel.id);
    typist.fixture.wait("the keyboard focus", || other.log(|log| log.keyboard_focus));
    typist.fixture.settle();
    typist.check_rest();
    // Not even for a moment, and the release is not for it.
    typist.keys(&[("q", false), ("я", true), ("я", false)]);
    let events = other.log(|log| log.keyboard.clone());
    assert_eq!(events, [Modifiers(0, 0, 0, 0), Key(KEY_Z, true), Key(KEY_Z, false)]);
    // It is given the second one for a character of its own.
    typist.keys(&[("q", true), ("q", false)]);
    let events = other.log(|log| log.keyboard[3..].to_vec());
    assert_eq!(events, [Modifiers(0, 0, 0, 1), Key(KEY_Q, true), Key(KEY_Q, false), Modifiers(0, 0, 0, 0)]);
}
