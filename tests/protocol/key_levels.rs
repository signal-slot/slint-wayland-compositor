//! Keys while Shift, AltGr or Caps Lock change what they type. Slint names a key by what it types
//! at that moment, so the texts here are those a backend of Slint sends.
//!
//! What a client makes of the keys is worked out the way clients do it, with the keymap.

use std::sync::{Arc, Mutex};

use smithay::input::keyboard::{xkb, Keycode};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use super::client::PointerEvent;
use super::{drag_with_icon, Client, Fixture, BLUE, BTN_LEFT, RED};

const SHIFT: &str = "\u{10}";
const CONTROL: &str = "\u{11}";
const ALT_GR: &str = "\u{13}";
const CAPS_LOCK: &str = "\u{14}";
const END: &str = "\u{F72B}";
const LEFT: &str = "\u{F702}";

// Codes of `linux/input-event-codes.h`.
const KEY_8: u32 = 9;
const KEY_EQUAL: u32 = 13;
const KEY_Q: u32 = 16;
const KEY_W: u32 = 17;
const KEY_ENTER: u32 = 28;
const KEY_LEFTCTRL: u32 = 29;
const KEY_A: u32 = 30;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_SPACE: u32 = 57;
/// The key xkbcommon's keymaps have for nothing but AltGr.
const KEY_LEVEL3: u32 = 84;
const KEY_LEFT: u32 = 105;

/// What dead keys compose depends on the locale.
const LOCALE: &str = "en_US.UTF-8";

struct Typist {
    fixture: Fixture,
    client: Client,
    layout: &'static str,
    /// The id of the client's window.
    window: u32,
}

/// What a client makes of its keys.
#[derive(Default)]
struct Typed {
    text: String,
    /// The keys that typed something or were pressed with Control: whether Control and Shift
    /// were down, and the keysym.
    shortcuts: Vec<(bool, bool, u32)>,
    /// The keys that are still down in the end.
    down: Vec<u32>,
    /// What the key that typed last goes on typing, if it is still down: some clients repeat a key
    /// with the modifiers of the moment, not with those of its press.
    repeats: String,
}

impl Typist {
    /// An empty layout is the default, a US one.
    fn new(layout: &'static str) -> Self {
        let before = std::env::var_os("XKB_DEFAULT_LAYOUT");
        let locale = std::env::var_os("LC_ALL");
        std::env::set_var("LC_ALL", LOCALE);
        // As xkbcommon takes an empty variable for a layout without a name, there is none then.
        if !layout.is_empty() {
            std::env::set_var("XKB_DEFAULT_LAYOUT", layout);
        }
        // The keymap is made in here.
        let fixture = Fixture::new();
        match before {
            Some(before) => std::env::set_var("XKB_DEFAULT_LAYOUT", before),
            None => std::env::remove_var("XKB_DEFAULT_LAYOUT"),
        }
        match locale {
            Some(locale) => std::env::set_var("LC_ALL", locale),
            None => std::env::remove_var("LC_ALL"),
        }
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        fixture.compositor.activate(toplevel.id);
        fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
        Self { fixture, client, layout, window: toplevel.id }
    }

    /// Passes on keys of the UI, each with whether it goes down.
    fn keys(&self, keys: &[(&str, bool)]) {
        for (text, pressed) in keys {
            self.fixture.compositor.key(text, *pressed);
        }
        self.fixture.settle();
    }

    fn log(&self) -> Vec<(u32, bool)> {
        self.client.log(|log| log.keys.clone())
    }

    /// What a client types that composes characters by the table of its locale.
    fn composed(&self) -> String {
        use xkb::compose::{self, Status};
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let table = compose::Table::new_from_locale(&context, LOCALE.as_ref(), compose::COMPILE_NO_FLAGS)
            .expect("the locale data of libX11 is installed (libx11-data on Debian)");
        let mut compose = compose::State::new(&table, compose::STATE_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(&context, "", "", self.layout, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("the keymap compiles");
        let mut state = xkb::State::new(&keymap);
        let mut text = String::new();
        for (key, pressed) in self.log() {
            let keycode = Keycode::new(key + 8);
            if pressed {
                let taken = compose.feed(state.key_get_one_sym(keycode)) == compose::FeedResult::Accepted;
                match compose.status() {
                    // A key like Shift, which says nothing new.
                    _ if !taken => {}
                    Status::Nothing => text += &state.key_get_utf8(keycode),
                    Status::Composed => text += &compose.utf8().unwrap_or_default(),
                    Status::Composing | Status::Cancelled => {}
                }
            }
            state.update_key(keycode, if pressed { xkb::KeyDirection::Down } else { xkb::KeyDirection::Up });
        }
        text
    }

    fn typed(&self) -> Typed {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(&context, "", "", self.layout, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("the keymap compiles");
        let mut state = xkb::State::new(&keymap);
        let mut typed = Typed::default();
        let mut last = None;
        for (key, pressed) in self.log() {
            let keycode = Keycode::new(key + 8);
            if pressed {
                assert!(!typed.down.contains(&key), "{key} goes down twice");
                typed.down.push(key);
                let is_active = |name| state.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
                let (control, shift) = (is_active(xkb::MOD_NAME_CTRL), is_active(xkb::MOD_NAME_SHIFT));
                let text = state.key_get_utf8(keycode);
                if !text.is_empty() {
                    last = Some(keycode);
                }
                if control && !text.is_empty() {
                    typed.shortcuts.push((control, shift, state.key_get_one_sym(keycode).raw()));
                } else {
                    typed.text += &text;
                }
            } else {
                assert!(typed.down.contains(&key), "{key} goes up without being down");
                typed.down.retain(|down| *down != key);
                last = last.filter(|last| *last != keycode);
            }
            state.update_key(keycode, if pressed { xkb::KeyDirection::Down } else { xkb::KeyDirection::Up });
        }
        typed.repeats = last.map(|keycode| state.key_get_utf8(keycode)).unwrap_or_default();
        typed
    }

    /// The keys that were down with each click and each step of the wheel.
    fn down_with_the_pointer(&self) -> Vec<Vec<u32>> {
        self.client.log(|log| {
            let told = |event: &PointerEvent| matches!(event, PointerEvent::Button(..) | PointerEvent::Axis(..));
            let down = |index: usize| {
                let mut down = Vec::new();
                for ((key, pressed), before) in log.keys.iter().zip(&log.pointer_before_keys) {
                    if *before <= index {
                        down.retain(|down| down != key);
                        down.extend(pressed.then_some(*key));
                    }
                }
                down
            };
            log.pointer.iter().enumerate().filter(|(_, event)| told(event)).map(|(index, _)| down(index)).collect()
        })
    }
}

/// Types on a new compositor, and checks the text and that every key is up in the end.
fn check(layout: &'static str, keys: &[(&str, bool)], text: &str) {
    let typist = Typist::new(layout);
    typist.keys(keys);
    let typed = typist.typed();
    assert_eq!(typed.text, text, "{keys:?}");
    assert_eq!(typed.down, [], "keys that stay down after {keys:?}");
}

/// The modifier goes up before the key, or down after it. The texts of each key are those of US,
/// German and French keyboards.
pub fn no_key_stays_down_when_shift_or_alt_gr_changes() {
    let keys = [
        (SHIFT, ",", "<"),
        (SHIFT, "a", "A"),
        (SHIFT, "7", "/"),
        (SHIFT, "&", "1"),
        (ALT_GR, "q", "@"),
        (ALT_GR, "à", "@"),
    ];
    for (modifier, plain, other) in keys {
        check("", &[(modifier, true), (other, true), (modifier, false), (plain, false)], other);
        // The clients' keymap has no à, so nothing is typed. The release must do no harm.
        let text = if plain == "à" { "" } else { plain };
        check("", &[(plain, true), (modifier, true), (other, false), (modifier, false)], text);
    }
}

/// A key that is held from before Shift, as in games, is none a release with another name can
/// be about once Shift is up again. And Shift alone lets go of nothing.
pub fn only_the_renamed_key_goes_up() {
    let typist = Typist::new("");
    // Shift+8 of a German keyboard. The clients have the parenthesis on 9.
    typist.keys(&[("w", true), (SHIFT, true), ("(", true), (SHIFT, false), ("8", false)]);
    assert_eq!(typist.typed().down, [KEY_W]);
    typist.keys(&[(SHIFT, true)]);
    assert_eq!(typist.typed().down, [KEY_W, KEY_LEFTSHIFT]);
    typist.keys(&[("W", false), (SHIFT, false)]);
    assert_eq!(typist.typed().down, []);
}

/// With 8 and 9 of a German keyboard down, the release of 8 has the name of what the clients have
/// on 9.
pub fn two_keys_that_are_renamed_both_go_up() {
    check("", &[("8", true), ("9", true), (SHIFT, true), ("(", false), (")", false), (SHIFT, false)], "89");
    // The other way round it is clear which one is meant.
    let typist = Typist::new("");
    typist.keys(&[("8", true), ("9", true), (SHIFT, true), (")", false)]);
    assert!(!typist.typed().down.contains(&KEY_8));
    typist.keys(&[("(", false), (SHIFT, false)]);
    assert_eq!(typist.typed().down, []);
}

/// With Num Lock, Shift makes an arrow of a digit.
pub fn keypad_keys_go_up_when_shift_changes() {
    check("", &[("1", true), (SHIFT, true), (END, false), (SHIFT, false)], "1");
    check("", &[(SHIFT, true), (LEFT, true), (SHIFT, false), ("4", false)], "");
}

/// Some layouts have a no-break space on Shift or AltGr.
pub fn space_goes_up_when_it_is_renamed() {
    check("", &[(" ", true), (SHIFT, true), ("\u{a0}", false), (SHIFT, false)], " ");
}

/// The linuxkms backend of Slint tells about Caps Lock, so the clients have it on as well.
pub fn caps_lock_and_shift_give_a_small_letter() {
    let caps = [(CAPS_LOCK, true), (CAPS_LOCK, false)];
    let keys = [("A", true), ("A", false), (SHIFT, true), ("a", true), ("a", false), ("!", true), ("!", false)];
    check("", &[&caps[..], &keys, &[(SHIFT, false), ("1", true), ("1", false)]].concat(), "Aa!1");
    // A letter that does not fit to what is held.
    check(
        "",
        &[&caps[..], &[("a", true), ("a", false), (SHIFT, true), ("A", true), ("A", false), (SHIFT, false)]].concat(),
        "aA",
    );
    // The winit backend does not tell, but names the letter by it.
    check("", &[(SHIFT, true), ("a", true), ("a", false), ("B", true), ("B", false), (SHIFT, false)], "aB");
}

/// Nothing is pressed or released around letters that fit to the Shift that is held.
pub fn letters_arrive_as_they_are_without_caps_lock() {
    let typist = Typist::new("");
    typist.keys(&[("a", true), ("a", false), (SHIFT, true), ("A", true), (SHIFT, false), ("a", false)]);
    let expected =
        [(KEY_A, true), (KEY_A, false), (KEY_LEFTSHIFT, true), (KEY_A, true), (KEY_LEFTSHIFT, false), (KEY_A, false)];
    assert_eq!(typist.log(), expected);
}

pub fn shortcuts_keep_the_shift_that_is_held() {
    // With Caps Lock, the host makes a capital of the letter without Shift and a small one of it
    // with Shift.
    for (caps_lock, letter) in [(false, "A"), (false, "a"), (true, "A"), (true, "a")] {
        for shift in [false, true] {
            let typist = Typist::new("");
            if caps_lock {
                typist.keys(&[(CAPS_LOCK, true), (CAPS_LOCK, false)]);
            }
            typist.keys(&[(CONTROL, true)]);
            if shift {
                typist.keys(&[(SHIFT, true)]);
            }
            typist.keys(&[(letter, true), (letter, false)]);
            let expected = if shift != caps_lock { xkb::keysyms::KEY_A } else { xkb::keysyms::KEY_a };
            let case = (caps_lock, letter, shift);
            assert_eq!(typist.typed().shortcuts, [(true, shift, expected)], "{case:?}");
        }
    }
}

/// The clients have a German keymap here.
pub fn alt_gr_of_another_keymap() {
    // From a US keyboard: without AltGr, and with Shift.
    check("de", &[("[", true), ("[", false), (SHIFT, true), ("@", true), ("@", false), (SHIFT, false)], "[@");
    check("de", &[(SHIFT, true), ("{", true), (SHIFT, false), ("[", false)], "{");
    // From a German one, with AltGr going up first.
    check("de", &[(ALT_GR, true), ("@", true), (ALT_GR, false), ("q", false), ("q", true), ("q", false)], "@q");
    // From one that has the letter on AltGr.
    check("de", &[(ALT_GR, true), ("ö", true), ("ö", false), (ALT_GR, false)], "ö");
    check(
        "de",
        &[(CAPS_LOCK, true), (CAPS_LOCK, false), (SHIFT, true), ("ö", true), ("ö", false), (SHIFT, false)],
        "ö",
    );
}

pub fn repeated_presses_and_released_keys() {
    // A press that is repeated is the same press.
    check("", &[("a", true), ("a", true), ("a", false)], "a");
    let typist = Typist::new("");
    typist.keys(&[(SHIFT, true), ("<", true), ("a", true)]);
    typist.fixture.compositor.release_keys();
    typist.fixture.settle();
    assert_eq!(typist.typed().down, []);
    // The user still holds them: their releases are of nothing that is down.
    let before = typist.log().len();
    typist.keys(&[(SHIFT, false), (",", false), ("a", false)]);
    assert_eq!(typist.log().len(), before);
    typist.keys(&[(",", true), (",", false)]);
    assert_eq!(typist.typed().down, []);
}

/// Shift with an arrow selects text. Whatever level a key that types nothing has in the
/// keymap, what is held stays down around it.
pub fn modifiers_stay_with_keys_and_shortcuts() {
    for (modifier, code) in [(SHIFT, KEY_LEFTSHIFT), (ALT_GR, KEY_LEVEL3)] {
        for (key, key_code) in [(LEFT, KEY_LEFT), (" ", KEY_SPACE), ("\n", KEY_ENTER)] {
            let typist = Typist::new("");
            typist.keys(&[(modifier, true), (key, true), (key, false), (modifier, false)]);
            let expected = [(code, true), (key_code, true), (key_code, false), (code, false)];
            assert_eq!(typist.log(), expected, "{modifier:?} {key:?}");
        }
    }
    // Nor around a letter of a shortcut.
    let typist = Typist::new("");
    typist.keys(&[(CONTROL, true), (ALT_GR, true), ("a", true), ("a", false), (ALT_GR, false), (CONTROL, false)]);
    let (control, level3) = (KEY_LEFTCTRL, KEY_LEVEL3);
    let expected = [(control, true), (level3, true), (KEY_A, true), (KEY_A, false), (level3, false), (control, false)];
    assert_eq!(typist.log(), expected);
    // But an on-screen keyboard has no Shift down for Control and a symbol, which needs it.
    let typist = Typist::new("");
    typist.keys(&[(CONTROL, true), ("+", true), ("+", false), (CONTROL, false)]);
    assert_eq!(typist.typed().shortcuts, [(true, true, xkb::keysyms::KEY_plus)]);
}

/// The Polish letters are on AltGr, and Caps Lock turns Shift around for them, too.
pub fn caps_lock_and_letters_with_alt_gr() {
    let caps = [(CAPS_LOCK, true), (CAPS_LOCK, false)];
    let keys = [("ą", true), ("ą", false), ("Ą", true), ("Ą", false), ("€", true), ("€", false)];
    check("pl", &keys, "ąĄ€");
    check("pl", &[&caps[..], &keys].concat(), "ąĄ€");
}

/// The Urdu layout has U0627 where libxkbcommon says Arabic_alef, and so on.
pub fn characters_named_by_another_keysym_arrive() {
    check("pk", &[("\u{627}", true), ("\u{627}", false), ("\u{628}", true), ("\u{628}", false)], "\u{627}\u{628}");
    check("ua", &[("\u{2019}", true), ("\u{2019}", false)], "\u{2019}");
}

/// No level of these layouts has the capitals. Caps Lock makes them, which the clients have on.
pub fn capitals_only_caps_lock_makes_arrive() {
    let caps = [(CAPS_LOCK, true), (CAPS_LOCK, false)];
    for (layout, letter) in [("fr", "É"), ("cz", "Š"), ("it", "È")] {
        check(layout, &[&caps[..], &[(letter, true), (letter, false)]].concat(), letter);
        let typist = Typist::new(layout);
        typist.keys(&[&caps[..], &[(SHIFT, true), (letter, true)]].concat());
        assert_eq!(typist.typed().repeats, letter);
    }
    // The first key for ł, AltGr+K, makes Ł of it. AltGr+Shift+L does not.
    let held = [(SHIFT, true), (ALT_GR, true)];
    for held in [&held[..], &[]] {
        let typist = Typist::new("al");
        typist.keys(&[&caps[..], held, &[("ł", true)]].concat());
        assert_eq!(typist.typed().repeats, "ł", "{held:?}");
        typist.keys(&[("ł", false), (ALT_GR, false), (SHIFT, false)]);
        let typed = typist.typed();
        assert_eq!((typed.text.as_str(), typed.down), ("ł", vec![]), "{held:?}");
    }
}

/// With Caps Lock another key has the small ł, and Slint repeats the press.
pub fn a_held_letter_that_caps_lock_moves_goes_up() {
    let typist = Typist::new("al");
    typist.keys(&[("ł", true), (CAPS_LOCK, true), (CAPS_LOCK, false), ("ł", true)]);
    assert_eq!(typist.typed().repeats, "ł");
    typist.keys(&[("ł", false)]);
    assert_eq!(typist.typed().down, []);
}

/// With such an option, Alt and Shift take the clients' keymap to its second layout. The text is
/// searched for in the first one, so that has to count for the key.
pub fn keys_count_in_the_first_layout_of_the_keymap() {
    const ALT: &str = "\u{12}";
    let before = std::env::var_os("XKB_DEFAULT_OPTIONS");
    std::env::set_var("XKB_DEFAULT_OPTIONS", "grp:alt_shift_toggle");
    let typist = Typist::new("us,ru");
    match before {
        Some(before) => std::env::set_var("XKB_DEFAULT_OPTIONS", before),
        None => std::env::remove_var("XKB_DEFAULT_OPTIONS"),
    }
    let layout_of = |code: u32| {
        typist.client.log(|log| {
            let index = log.keys.iter().rposition(|key| *key == (code, true)).expect("the key was pressed");
            log.key_layouts[index]
        })
    };
    typist.keys(&[(ALT, true), (SHIFT, true), (SHIFT, false), (ALT, false)]);
    assert_eq!(typist.client.log(|log| log.layout), 1, "the option does what it is for");
    typist.keys(&[("a", true), ("a", false)]);
    assert_eq!(layout_of(KEY_A), 0);
    // The Shift that is faked for the plus switches the layout as well while Alt is down.
    typist.keys(&[(ALT, true), ("+", true), ("+", false), (ALT, false)]);
    assert_eq!(layout_of(KEY_EQUAL), 0);
}

/// Keys whose character needs Shift or AltGr where the user does not hold it, or the other way
/// round, as with AltGr+Q and Shift+0 of a German keyboard.
pub fn a_held_key_repeats_what_it_typed() {
    let typist = Typist::new("");
    typist.keys(&[("@", true)]);
    assert_eq!(typist.typed().repeats, "@");
    // Slint repeats presses as well.
    typist.keys(&[("@", true)]);
    assert_eq!(typist.typed().repeats, "@");
    typist.keys(&[("@", false)]);
    assert_eq!(typist.typed().down, []);

    typist.keys(&[(SHIFT, true), ("=", true)]);
    assert_eq!(typist.typed().repeats, "=");
    // The user lets go of Shift first.
    typist.keys(&[(SHIFT, false)]);
    let typed = typist.typed();
    assert_eq!((typed.repeats.as_str(), typed.down.len()), ("=", 1));
    typist.keys(&[("0", false)]);
    assert_eq!(typist.typed().down, []);

    // The next key has the modifiers it needs, whichever goes up first.
    typist.keys(&[("@", true), ("a", true)]);
    assert_eq!(typist.typed().repeats, "a");
    typist.keys(&[("@", false), ("a", false)]);
    assert_eq!(typist.typed().down, []);
    typist.keys(&[("a", true), ("@", true), ("a", false)]);
    assert_eq!(typist.typed().repeats, "@");
    typist.keys(&[("@", false)]);
    let typed = typist.typed();
    assert_eq!((typed.text.as_str(), typed.down), ("@=@aa@", vec![]));

    // Shift that goes down later is the user's.
    typist.keys(&[("@", true), (SHIFT, true), ("@", false)]);
    assert_eq!(typist.typed().down, [KEY_LEFTSHIFT]);
    typist.keys(&[(SHIFT, false)]);
    assert_eq!(typist.typed().down, []);

    // A letter that does not fit to Caps Lock, and a shortcut without the Shift it needs.
    typist.keys(&[(CAPS_LOCK, true), (CAPS_LOCK, false), ("a", true)]);
    assert_eq!(typist.typed().repeats, "a");
    typist.keys(&[("a", false), (CAPS_LOCK, true), (CAPS_LOCK, false), (CONTROL, true), ("+", true)]);
    assert_eq!(typist.typed().repeats, "+");
    typist.keys(&[("+", false), (CONTROL, false)]);
    assert_eq!(typist.typed().down, []);

    // Neither Shift nor AltGr is as the user holds it.
    let typist = Typist::new("de");
    typist.keys(&[(SHIFT, true), ("@", true)]);
    assert_eq!(typist.typed().repeats, "@");
    typist.keys(&[("@", false), (SHIFT, false)]);
    assert_eq!(typist.typed().down, []);
}

/// Or a click would become one with Shift, as a key is held.
pub fn clicks_and_the_wheel_have_the_modifiers_of_the_user() {
    const KEY_2: u32 = 3;
    for (layout, shift, text, key) in [("", false, "@", KEY_2), ("", true, "=", KEY_EQUAL), ("de", true, "@", KEY_Q)] {
        for action in ["press", "release", "wheel"] {
            let typist = Typist::new(layout);
            let compositor = &typist.fixture.compositor;
            compositor.pointer_motion(typist.window, 10.0, 10.0);
            if action == "release" {
                compositor.pointer_button(BTN_LEFT, true);
            }
            typist.keys(&[(SHIFT, true), (text, true)][usize::from(!shift)..]);
            assert_eq!(typist.typed().repeats, text);
            match action {
                "press" => compositor.pointer_button(BTN_LEFT, true),
                "release" => compositor.pointer_button(BTN_LEFT, false),
                _ => compositor.pointer_axis(0.0, -60.0),
            }
            typist.fixture.settle();
            let mut down = typist.down_with_the_pointer().pop().expect("the client was told");
            down.sort();
            let mut expected = vec![key];
            expected.extend(shift.then_some(KEY_LEFTSHIFT));
            assert_eq!(down, expected, "{layout:?} {text} {action}");
            typist.keys(&[(text, false), (SHIFT, false)][..1 + usize::from(shift)]);
            assert_eq!(typist.typed().down, [], "{layout:?} {text} {action}");
            assert_eq!(typist.typed().text, text);
        }
    }
}

/// When the keyboard goes elsewhere while a key is held.
pub fn a_menu_and_another_window_get_the_modifiers_of_the_user() {
    const KEY_2: u32 = 3;
    let open_menu = |typist: &Typist| {
        let entered = typist.client.log(|log| log.keyboard_entered.len());
        typist.client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        typist.fixture.wait("the menu", || typist.client.log(|log| log.keyboard_entered.len()) > entered);
    };
    let click = |typist: &Typist| {
        typist.fixture.compositor.pointer_motion(typist.window, 10.0, 10.0);
        typist.fixture.compositor.pointer_button(BTN_LEFT, true);
        typist.fixture.compositor.pointer_button(BTN_LEFT, false);
    };

    let typist = Typist::new("");
    let (other, second) = typist.fixture.client_with_window("two", 200, 100, BLUE);
    click(&typist);
    typist.keys(&[("@", true)]);
    open_menu(&typist);
    assert_eq!(typist.typed().down, [KEY_2]);
    // In the menu, which closes when the user turns to the window of another client.
    typist.keys(&[("@", false), ("@", true)]);
    assert_eq!(typist.typed().repeats, "@");
    typist.fixture.compositor.activate(second.id);
    typist.fixture.wait("the other window", || other.log(|log| log.keyboard_focus));
    typist.fixture.settle();
    assert_eq!(typist.typed().down, []);
    // The key is still held, but that window knows nothing of it.
    typist.keys(&[("@", false)]);
    assert_eq!(other.log(|log| log.keys.clone()), []);

    // In a menu that its client closes. The window is told with `enter` what is down: no Shift,
    // which would otherwise go up there after the key.
    let typist = Typist::new("");
    click(&typist);
    typist.fixture.settle();
    open_menu(&typist);
    typist.keys(&[("@", true)]);
    assert_eq!(typist.typed().repeats, "@");
    let entered = typist.client.log(|log| log.keyboard_entered.len());
    typist.client.run(|state, _| state.close_popup());
    typist.fixture.wait("the window", || typist.client.log(|log| log.keyboard_entered.len()) > entered);
    typist.fixture.settle();
    let before = typist.log().len();
    typist.keys(&[("@", false)]);
    assert_eq!(typist.log()[before..], [(KEY_2, false)]);
}

/// A menu that was opened: the serial its grab names, and what it is made of.
type Opened = (u32, WlSurface, XdgSurface, XdgPopup);

/// The keys of the UI, each with whether it goes down.
type Held = &'static [(&'static str, bool)];

/// A menu and its submenu, both with a grab, while a character is held for which Shift and AltGr
/// are not as the user holds them. The submenu that opens and the menu that is left when it is
/// closed are told with `enter` what the user holds.
pub fn menus_and_submenus_are_entered_with_the_modifiers_of_the_user() {
    // As xkb names them in every keymap.
    const SHIFT_MASK: u32 = 1;
    // The clients' layout, what the user holds, the character, and the modifiers the user holds.
    let cases: [(&str, Held, &str, u32); 3] = [
        ("", &[], "@", 0),
        // Both are borrowed for it.
        ("de", &[], "Ω", 0),
        // Shift is lifted for it.
        ("", &[(SHIFT, true)], "2", SHIFT_MASK),
    ];
    for (layout, held, character, expected) in cases {
        let typist = Typist::new(layout);
        typist.fixture.compositor.pointer_motion(typist.window, 10.0, 10.0);
        typist.fixture.compositor.pointer_button(BTN_LEFT, true);
        typist.fixture.compositor.pointer_button(BTN_LEFT, false);
        typist.fixture.settle();

        let entered = || typist.client.log(|log| log.entered_with.len());
        let menus = Arc::new(Mutex::new(Vec::<Opened>::new()));
        let open = || {
            let before = entered();
            let menus = menus.clone();
            typist.client.run(move |state, qh| {
                let mut menus = menus.lock().unwrap();
                let serial = menus.first().map_or_else(|| state.button_serial(), |(serial, ..)| *serial);
                let (surface, xdg_surface) = state.new_xdg_surface(qh);
                let parent = menus.last().map(|(_, _, parent, _)| parent);
                let popup = state.make_popup(qh, &xdg_surface, parent);
                state.grab_with(&popup, serial);
                surface.commit();
                menus.push((serial, surface, xdg_surface, popup));
            });
            typist.fixture.wait("the menu", || entered() > before);
        };
        open();
        typist.keys(held);
        typist.keys(&[(character, true)]);
        assert_eq!(typist.typed().repeats, character);
        open();
        assert_eq!(typist.client.log(|log| log.entered_with.last().copied()), Some(expected), "{character}: submenu");
        typist.keys(&[(character, false)]);

        typist.keys(&[(character, true)]);
        assert_eq!(typist.typed().repeats, character);
        let before = entered();
        let closed = menus.clone();
        typist.client.run(move |_, _| {
            let (_, surface, xdg_surface, popup) = closed.lock().unwrap().pop().expect("a submenu");
            popup.destroy();
            xdg_surface.destroy();
            surface.destroy();
        });
        typist.fixture.wait("the menu", || entered() > before);
        typist.fixture.settle();
        assert_eq!(typist.client.log(|log| log.entered_with.last().copied()), Some(expected), "{character}: menu");

        // What is down is as the user holds it, but for the key of the character.
        typist.keys(&[(character, false)]);
        let down = if held.is_empty() { vec![] } else { vec![KEY_LEFTSHIFT] };
        assert_eq!(typist.typed().down, down, "{character}");
    }
}

/// No client gets the Escape that gives up a drag, so the key that is held goes on as before.
pub fn escape_in_a_drag_leaves_a_held_key_alone() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    drag_with_icon(&fixture, &client, &toplevel);
    let typist = Typist { fixture, client, layout: "", window: toplevel.id };
    typist.keys(&[("@", true), ("\u{1b}", true), ("\u{1b}", false)]);
    typist.fixture.wait("the drag to end", || !typist.fixture.drag.borrow().active);
    let typed = typist.typed();
    assert_eq!((typed.text.as_str(), typed.repeats.as_str()), ("@", "@"));
    typist.keys(&[("@", false)]);
    assert_eq!(typist.typed().down, []);
}

/// Slint names the press of a composed letter by what it types and the release by the letter.
pub fn letters_with_an_accent_arrive_as_a_dead_key_and_the_letter() {
    let typist = Typist::new("fr");
    typist.keys(&[("a", true), ("a", false), ("ê", true), ("e", false), ("b", true), ("b", false)]);
    // Shift is held for the letter, and the dead key of the diaeresis needs it when it is not.
    typist.keys(&[(SHIFT, true), ("Ê", true), (SHIFT, false), ("e", false), ("ï", true), ("i", false)]);
    assert_eq!(typist.composed(), "aêbÊï");
    assert_eq!(typist.typed().down, []);

    // With the dead key on AltGr.
    let typist = Typist::new("be");
    typist.keys(&[("ñ", true), ("n", false), (ALT_GR, true), ("ñ", true), (ALT_GR, false), ("n", false)]);
    assert_eq!(typist.composed(), "ññ");
    assert_eq!(typist.typed().down, []);
}

/// A client that knows no dead keys types the letter alone, and none repeats it.
pub fn a_composed_letter_is_not_held_and_leaves_other_keys_alone() {
    let typist = Typist::new("fr");
    typist.keys(&[("w", true), ("ê", true)]);
    let typed = typist.typed();
    assert_eq!((typed.text.as_str(), typed.down.len()), ("we", 1));
    // The key of the letter is down, as of another layout: it goes up before it is pressed again.
    typist.keys(&[("ê", false), ("e", true), ("ê", true)]);
    assert_eq!(typist.composed(), "wêeê");
    assert_eq!(typist.typed().down.len(), 1, "that of w");
    typist.keys(&[("ê", false), ("e", false), ("w", false)]);
    assert_eq!(typist.typed().down, []);
}

/// The release of a composed letter, which has the name of the letter alone, is that of a press
/// that left nothing down: a key that is held goes on being held.
pub fn the_release_of_a_composed_letter_leaves_held_keys_down() {
    let typist = Typist::new("fr");
    typist.keys(&[("w", true), ("ê", true), ("e", false)]);
    assert_eq!(typist.composed(), "wê");
    assert_eq!(typist.typed().down.len(), 1, "that of w");
    typist.keys(&[("w", false)]);
    assert_eq!(typist.typed().down, []);

    // A capital, whose release is named E.
    let typist = Typist::new("fr");
    typist.keys(&[(SHIFT, true), ("W", true), ("Ê", true), ("E", false)]);
    assert_eq!(typist.composed(), "WÊ");
    assert_eq!(typist.typed().down.len(), 2, "those of Shift and w");
    typist.keys(&[("W", false), (SHIFT, false)]);
    assert_eq!(typist.typed().down, []);
}

/// A letter pressed by itself goes up with its release, although a composed letter had a release
/// of that name to come or was never released.
pub fn a_letter_goes_up_after_it_was_composed_with() {
    let typist = Typist::new("fr");
    typist.keys(&[("w", true), ("ê", true), ("e", true)]);
    assert_eq!(typist.typed().down.len(), 2);
    typist.keys(&[("e", false)]);
    assert_eq!(typist.typed().down.len(), 1, "that of w");
    typist.keys(&[("ê", true), ("e", false), ("e", true)]);
    assert_eq!(typist.typed().down.len(), 2);
    typist.keys(&[("e", false)]);
    assert_eq!(typist.typed().down.len(), 1, "that of w");
    typist.keys(&[("w", false)]);
    assert_eq!(typist.composed(), "wêeêe");
    assert_eq!(typist.typed().down, []);
}

pub fn nothing_is_composed_with_control_or_without_dead_keys() {
    let typist = Typist::new("fr");
    typist.keys(&[(CONTROL, true), ("ê", true), ("ê", false), (CONTROL, false)]);
    assert_eq!(typist.log().len(), 2, "only Control");
    let typist = Typist::new("");
    typist.keys(&[("ê", true), ("ê", false)]);
    assert_eq!(typist.log(), []);
}

/// Caps Lock, a held key that has a Shift or AltGr of its own, and a switched layout.
pub fn composed_letters_get_the_modifiers_and_the_layout_they_need() {
    let typist = Typist::new("fr");
    typist.keys(&[(CAPS_LOCK, true), (CAPS_LOCK, false), ("Ê", true), ("e", false), ("ê", true), ("e", false)]);
    assert_eq!(typist.composed(), "Êê");
    assert_eq!(typist.typed().down, []);

    // The AltGr of the @ is not left down for the letter, nor afterwards.
    let typist = Typist::new("fr");
    typist.keys(&[("@", true), ("ê", true)]);
    assert_eq!(typist.composed(), "@ê");
    assert_eq!(typist.typed().down.len(), 1, "that of @");
    typist.keys(&[("@", false)]);
    assert_eq!(typist.typed().down, []);

    const ALT: &str = "\u{12}";
    let before = std::env::var_os("XKB_DEFAULT_OPTIONS");
    std::env::set_var("XKB_DEFAULT_OPTIONS", "grp:alt_shift_toggle");
    let typist = Typist::new("fr,ru");
    match before {
        Some(before) => std::env::set_var("XKB_DEFAULT_OPTIONS", before),
        None => std::env::remove_var("XKB_DEFAULT_OPTIONS"),
    }
    typist.keys(&[(ALT, true), (SHIFT, true), (SHIFT, false), (ALT, false)]);
    assert_eq!(typist.client.log(|log| log.layout), 1, "the option does what it is for");
    let switched = typist.log().len();
    typist.keys(&[("ê", true), ("e", false)]);
    let layouts = typist.client.log(|log| log.key_layouts[switched..].to_vec());
    assert_eq!(layouts, [0; 4]);
}
