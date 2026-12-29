//! Tests of the on-screen keyboard (`ui/keyboard.slint`): the properties of `WaylandCompositor`
//! about text fields are set as the compositor would set them, keys are tapped, and what that
//! calls in `WaylandCompositor` is compared with what it should.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::mock_elapsed_time;
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::input::TouchPhase::{Cancelled, Ended, Moved, Started};
use i_slint_core::item_tree::ItemRc;
use i_slint_core::window::WindowInner;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, SharedString};

use super::{toplevel, Fixture, WaylandCompositor, DESK, SCREEN};

/// What a client would notice of a tap.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    CommitText(String),
    Key(String, bool),
    Delete,
    PointerButton,
    Activate(i32),
}

const LETTERS: [&[&str]; 4] = [
    &["q", "w", "e", "r", "t", "y", "u", "i", "o", "p"],
    &["a", "s", "d", "f", "g", "h", "j", "k", "l"],
    &["z", "x", "c", "v", "b", "n", "m"],
    &["Shift", "Space", "Backspace", "Return"],
];
const DIGITS: [&[&str]; 5] = [
    &["1", "2", "3", "-"],
    &["4", "5", "6", "/"],
    &["7", "8", "9", ":"],
    &["+", "0", "."],
    &["Space", "Backspace", "Return"],
];

struct Typing {
    fixture: Fixture,
    calls: Rc<RefCell<Vec<Call>>>,
}

impl Typing {
    /// A window that reaches below where the keyboard is to be, without a text field.
    fn without_field() -> Self {
        let fixture = Fixture::new();
        let calls = Rc::<RefCell<Vec<Call>>>::default();
        let record = || {
            let calls = calls.clone();
            move |call| calls.borrow_mut().push(call)
        };
        let global = fixture.ui.global::<WaylandCompositor>();
        let push = record();
        global.on_commit_text(move |text| push(Call::CommitText(text.into())));
        let push = record();
        global.on_key(move |text, pressed| push(Call::Key(text.into(), pressed)));
        let push = record();
        global.on_delete_surrounding_text(move |_, _| push(Call::Delete));
        let push = record();
        global.on_pointer_button(move |_, _| push(Call::PointerButton));
        let push = record();
        global.on_activate(move |id| push(Call::Activate(id)));

        fixture.open(toplevel(1, 1200.0, 680.0));
        assert_eq!(fixture.frame(1), (48.0, 48.0));
        calls.take();
        Self { fixture, calls }
    }

    fn new() -> Self {
        let typing = Self::without_field();
        typing.set_field(true);
        typing
    }

    fn set_field(&self, active: bool) {
        self.fixture.ui.global::<WaylandCompositor>().set_text_input_active(active);
        self.fixture.settle();
    }

    fn set_purpose(&self, purpose: &str) {
        self.fixture.ui.global::<WaylandCompositor>().set_text_input_purpose(purpose.into());
        self.fixture.settle();
    }

    /// The labels of the keys, row by row. They are the only texts in the lower half of the desk.
    fn rows(&self) -> Vec<Vec<String>> {
        fn collect(item: ItemRc, found: &mut Vec<(i32, i32, String)>) {
            if let Some(label) = item.accessible_string_property(AccessibleStringProperty::Label) {
                let middle = item.map_to_window(item.geometry().center());
                if (DESK.1 / 2.0..DESK.1).contains(&middle.y) && !label.is_empty() {
                    found.push((middle.y as i32, middle.x as i32, label.into()));
                }
            }
            std::iter::successors(item.first_child(), ItemRc::next_sibling).for_each(|child| collect(child, found));
        }
        let mut found = Vec::new();
        collect(ItemRc::new_root(WindowInner::from_pub(self.fixture.ui.window()).component()), &mut found);
        found.sort();
        found.chunk_by(|a, b| a.0 == b.0).map(|row| row.iter().map(|key| key.2.clone()).collect()).collect()
    }

    fn key(&self, label: &str) -> (f32, f32) {
        self.fixture.position_of(label, DESK.1 / 2.0)
    }

    /// What tapping there calls.
    fn tap_at(&self, (x, y): (f32, f32)) -> Vec<Call> {
        self.calls.take();
        self.fixture.click(x, y);
        self.calls.take()
    }

    fn tap(&self, label: &str) -> Vec<Call> {
        self.tap_at(self.key(label))
    }
}

fn text(text: &str) -> Vec<Call> {
    vec![Call::CommitText(text.into())]
}

/// A key that is pressed and released.
fn pressed_key(key: Key) -> Vec<Call> {
    let text = SharedString::from(key).to_string();
    vec![Call::Key(text.clone(), true), Call::Key(text, false)]
}

/// It comes and goes with the text field, and leaves typing to an input method.
fn comes_with_a_text_field() {
    let typing = Typing::without_field();
    assert_eq!(typing.rows(), Vec::<Vec<String>>::new(), "without a text field");
    typing.set_field(true);
    assert_eq!(typing.rows(), LETTERS);

    let set_connected = |connected| {
        typing.fixture.ui.global::<WaylandCompositor>().set_input_method_connected(connected);
        typing.fixture.settle();
    };
    set_connected(true);
    assert_eq!(typing.rows(), Vec::<Vec<String>>::new(), "with an input method");
    set_connected(false);
    assert_eq!(typing.rows(), LETTERS, "the input method is gone");

    typing.set_field(false);
    assert_eq!(typing.rows(), Vec::<Vec<String>>::new(), "the text field is gone");
}

fn page_goes_by_the_purpose() {
    let typing = Typing::new();
    for purpose in ["digits", "number", "phone", "pin", "date", "time", "datetime"] {
        typing.set_purpose(purpose);
        assert_eq!(typing.rows(), DIGITS, "{purpose}");
        // Back while it is shown.
        typing.set_purpose("normal");
        assert_eq!(typing.rows(), LETTERS, "after {purpose}");
    }
    for purpose in ["alpha", "url", "email", "name", "password", "terminal"] {
        typing.set_purpose(purpose);
        assert_eq!(typing.rows(), LETTERS, "{purpose}");
    }
}

fn keys_type_what_they_show() {
    let typing = Typing::new();
    for (purpose, rows) in [("normal", &LETTERS[..3]), ("number", &DIGITS[..4])] {
        typing.set_purpose(purpose);
        for key in rows.iter().copied().flatten() {
            assert_eq!(typing.tap(key), text(key));
        }
        assert_eq!(typing.tap("Space"), text(" "), "{purpose}");
        // Not all clients delete text when they are told to, and a line break is no text for them.
        assert_eq!(typing.tap("Backspace"), pressed_key(Key::Backspace), "{purpose}");
        assert_eq!(typing.tap("Return"), pressed_key(Key::Return), "{purpose}");
    }
}

fn shift_is_for_one_letter() {
    let typing = Typing::new();
    for letter in ["a", "m"] {
        assert_eq!(typing.tap("Shift"), []);
        assert_eq!(typing.rows()[0].concat(), "QWERTYUIOP");
        assert_eq!(typing.tap(&letter.to_uppercase()), text(&letter.to_uppercase()));
        assert_eq!(typing.rows(), LETTERS);
        assert_eq!(typing.tap(letter), text(letter));
    }
    // It can be taken back.
    typing.tap("Shift");
    typing.tap("Shift");
    assert_eq!(typing.rows(), LETTERS);
    assert_eq!(typing.tap("a"), text("a"));
}

/// Slint may never tell about the release.
fn keys_act_when_they_are_pressed() {
    let typing = Typing::new();
    let (x, y) = typing.key("a");
    typing.fixture.press(x, y);
    assert_eq!(typing.calls.take(), text("a"));
    typing.fixture.release(x, y);
    assert_eq!(typing.calls.take(), []);

    // Only with the left button.
    let (position, button) = (LogicalPosition::new(x, y), PointerEventButton::Right);
    typing.fixture.send(WindowEvent::PointerPressed { position, button });
    typing.fixture.send(WindowEvent::PointerReleased { position, button });
    assert_eq!(typing.calls.take(), []);
}

/// The keyboard is above all windows, and what is tapped on it is not for them.
fn taps_do_not_reach_the_windows() {
    let typing = Typing::new();
    let fixture = &typing.fixture;
    let ((a, y), (s, _)) = (typing.key("a"), typing.key("s"));
    let between = ((a + s) / 2.0, y);
    // Above the first row the keyboard is empty as well.
    let edge = (typing.key("q").0, typing.key("q").1 - 23.0);
    let check = |what: &str| {
        fixture.pointed.borrow_mut().clear();
        assert_eq!(typing.tap("a"), text("a"), "{what}");
        for place in [between, edge] {
            assert_eq!(typing.tap_at(place), [], "{what}, {place:?}");
        }
        assert_eq!(*fixture.pointed.borrow(), [], "{what}");
    };
    check("a window");
    // The window that is typed into keeps the keys of a real keyboard as well.
    let key = SharedString::from("x");
    fixture.send(WindowEvent::KeyPressed { text: key.clone() });
    fixture.send(WindowEvent::KeyReleased { text: key });
    assert_eq!(typing.calls.take(), [Call::Key("x".into(), true), Call::Key("x".into(), false)]);

    fixture.change(1, |toplevel| toplevel.fullscreen = true);
    fixture.draw(1, SCREEN.0, SCREEN.1);
    check("a full screen window");
    let mut input_method = toplevel(2, 1200.0, 680.0);
    input_method.input_method = true;
    fixture.toplevels.push(input_method);
    fixture.settle();
    check("a window of an input method");

    // The task bar stays free: a window can be chosen while there is a text field.
    fixture.change(1, |toplevel| toplevel.fullscreen = false);
    let (x, y) = fixture.position_of("Client 1", DESK.1);
    assert_eq!(typing.tap_at((x, y)), [Call::Activate(1)]);
}

/// Slint tells about the press of the second finger when the first is lifted.
fn overlapping_taps() {
    let typing = Typing::new();
    let touch = |finger, phase, key| typing.fixture.touch(finger, phase, typing.key(key));
    for _ in 0..2 {
        touch(0, Started, "a");
        touch(1, Started, "s");
        touch(0, Ended, "a");
        touch(1, Ended, "s");
        assert_eq!(typing.calls.take(), [text("a"), text("s")].concat());
    }
    // Two thumbs that nearly touch, on either side of the edge between two keys.
    let ((a, y), (s, _)) = (typing.key("a"), typing.key("s"));
    let near = [(a + 20.0, y), (s - 20.0, y)];
    typing.fixture.touch(0, Started, near[0]);
    typing.fixture.touch(1, Started, near[1]);
    typing.fixture.touch(0, Ended, near[0]);
    typing.fixture.touch(1, Ended, near[1]);
    assert_eq!(typing.calls.take(), [text("a"), text("s")].concat());
    // The other one is lifted first: the one that stays has typed already.
    touch(0, Started, "a");
    touch(1, Started, "s");
    touch(1, Ended, "s");
    touch(0, Ended, "a");
    assert_eq!(typing.calls.take(), text("a"));
    // Also after they have rested there, and when the second one has slipped: the first finger
    // does not type again. Forgetting it after a while would type its letter twice.
    for slip in [0.0, 15.0] {
        let (x, y) = typing.key("s");
        touch(0, Started, "a");
        touch(1, Started, "s");
        typing.fixture.touch(1, Moved, (x + slip, y));
        mock_elapsed_time(Duration::from_secs(10));
        typing.fixture.touch(1, Ended, (x + slip, y));
        touch(0, Ended, "a");
        assert_eq!(typing.calls.take(), text("a"), "slip of {slip}");
    }
    // One after the other, and the same key twice.
    for key in ["a", "a", "s"] {
        touch(0, Started, key);
        touch(0, Ended, key);
        assert_eq!(typing.calls.take(), text(key));
    }
}

/// Nothing tells the keyboard that the fingers are gone, and the next one has the same id. One
/// tap on the very key of the first finger is taken for it and types nothing. That is left as it
/// is: what would end it types a letter twice for fingers that rest (`overlapping_taps()`).
fn tap_after_cancelled_touches() {
    let typing = Typing::new();
    let touch = |finger, phase, key| typing.fixture.touch(finger, phase, typing.key(key));
    touch(0, Started, "a");
    touch(1, Started, "l");
    touch(0, Cancelled, "a");
    touch(1, Cancelled, "l");
    typing.calls.take();
    // The key beside the first one.
    touch(0, Started, "s");
    touch(0, Ended, "s");
    assert_eq!(typing.calls.take(), text("s"));
}

pub const TESTS: &[(&str, fn())] = &[
    ("keyboard_comes_with_a_text_field", comes_with_a_text_field),
    ("keyboard_page_goes_by_the_purpose", page_goes_by_the_purpose),
    ("keyboard_keys_type_what_they_show", keys_type_what_they_show),
    ("keyboard_shift_is_for_one_letter", shift_is_for_one_letter),
    ("keyboard_keys_act_when_they_are_pressed", keys_act_when_they_are_pressed),
    ("keyboard_taps_do_not_reach_the_windows", taps_do_not_reach_the_windows),
    ("keyboard_overlapping_taps", overlapping_taps),
    ("keyboard_tap_after_cancelled_touches", tap_after_cancelled_touches),
];
