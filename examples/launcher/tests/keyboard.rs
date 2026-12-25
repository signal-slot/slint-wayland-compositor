// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Tests of the launcher's on-screen keyboard (`ui/keyboard.slint`), without a screen, a compositor
//! or a client: the properties of `WaylandCompositor` about text fields are set as the compositor
//! would set them, keys are tapped in the launcher's window on Slint's testing backend, and what
//! that calls in `WaylandCompositor` is compared with what it should.
//!
//! `cargo test -p launcher --test keyboard` runs all of them, with `-- <part of a name>` only
//! those whose name contains the argument.
//!
//! Time is that of the testing backend. It stands still unless a test lets it go on.
//!
//! Keys are found by their accessible label, so that the layout can change and keys can be added.
//! The windows of the launcher are tested in `windows.rs`.

slint::include_modules!();

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::mock_elapsed_time;
use i_slint_core::accessibility::{AccessibilityAction, AccessibleStringProperty};
use i_slint_core::input::TouchPhase;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::AccessibleRole;
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use i_slint_core::window::WindowInner;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, SharedString, VecModel};
use slint_wayland_compositor::ui::{WaylandToplevel, WaylandView};

use Call::*;

/// What a client would notice, and the sizes it is asked to have.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    CommitText(String),
    Key(String, bool),
    PointerButton(bool),
    Resize(i32, f32, f32),
}

/// The size of the launcher's window.
const SCREEN: (f32, f32) = (1280.0, 800.0);
/// That of the clients' windows, which reach below the keyboard.
const SIZE: (f32, f32) = (700.0, 700.0);

/// Longer than the keyboard takes to appear, to go, or to find out what a tap on a window was.
const A_WHILE: Duration = Duration::from_secs(1);
/// How long there is no text field on the way from one to the next.
const A_MOMENT: Duration = Duration::from_millis(100);

/// A toplevel that draws its own title bar.
fn toplevel(id: i32) -> WaylandToplevel {
    let view = WaylandView { width: SIZE.0, height: SIZE.1, ..Default::default() };
    WaylandToplevel {
        id,
        width: SIZE.0,
        height: SIZE.1,
        input_width: SIZE.0,
        input_height: SIZE.1,
        views: ModelRc::new(VecModel::from(vec![view])),
        ..Default::default()
    }
}

fn text(text: &str) -> Call {
    CommitText(text.into())
}

/// A key that is pressed and released.
fn key(key: Key) -> [Call; 2] {
    let text = SharedString::from(key).to_string();
    [Key(text.clone(), true), Key(text, false)]
}

struct Fixture {
    ui: LauncherWindow,
    toplevels: Rc<VecModel<WaylandToplevel>>,
    calls: Rc<RefCell<Vec<Call>>>,
    /// Where the content of each toplevel is in the window, as told last.
    positions: Rc<RefCell<HashMap<i32, (f32, f32)>>>,
    /// Where each finger that is down has touched the screen.
    fingers: RefCell<HashMap<i32, LogicalPosition>>,
    /// Where the text cursor was put last.
    cursor: Cell<f32>,
}

impl Fixture {
    /// The launcher with two windows, of which the first is active. There is no text field.
    fn new() -> Self {
        let ui = LauncherWindow::new().unwrap();
        let toplevels = Rc::new(VecModel::<WaylandToplevel>::default());
        let calls = Rc::new(RefCell::new(Vec::new()));
        let record = || {
            let calls = calls.clone();
            move |call| calls.borrow_mut().push(call)
        };

        let global = ui.global::<WaylandCompositor>();
        let push = record();
        global.on_commit_text(move |text| push(CommitText(text.into())));
        let push = record();
        global.on_key(move |text, pressed| push(Key(text.into(), pressed)));
        let push = record();
        global.on_pointer_button(move |_, pressed| push(PointerButton(pressed)));
        let push = record();
        global.on_resize(move |id, width, height| push(Resize(id, width, height)));
        let positions = Rc::new(RefCell::new(HashMap::new()));
        let told = positions.clone();
        global.on_item_moved(move |id, x, y| {
            told.borrow_mut().insert(id, (x, y));
        });

        global.set_toplevels(ModelRc::from(toplevels.clone()));
        ui.window().set_size(LogicalSize::new(SCREEN.0, SCREEN.1));
        ui.show().unwrap();
        // Focus is only taken by, and keys only go to, a window that is active.
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));

        let fingers = Default::default();
        let fixture = Self { ui, toplevels, calls, positions, fingers, cursor: Cell::new(100.0) };
        for id in [2, 1] {
            fixture.toplevels.push(toplevel(id));
            fixture.settle();
        }
        fixture.change(1, |toplevel| toplevel.activated = true);
        fixture.wait(A_WHILE);
        fixture.take();
        fixture
    }

    /// The same with a text field in the first window, and the keyboard for it.
    fn with_keyboard() -> Self {
        let fixture = Self::new();
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "no keyboard");
        fixture.take();
        fixture
    }

    fn compositor(&self) -> WaylandCompositor<'_> {
        self.ui.global::<WaylandCompositor>()
    }

    /// Has Slint create items and run `changed` callbacks, without time going by.
    fn settle(&self) {
        // One callback can change what another one waits for.
        for _ in 0..3 {
            mock_elapsed_time(Duration::ZERO);
        }
    }

    /// Lets time go by in small steps, as a timer runs once per step at the most.
    fn wait(&self, duration: Duration) {
        let step = Duration::from_millis(20);
        for _ in 0..duration.as_millis() / step.as_millis() {
            mock_elapsed_time(step);
            self.settle();
        }
    }

    /// What was called since the last time.
    fn take(&self) -> Vec<Call> {
        self.settle();
        self.calls.take()
    }

    /// Changes a toplevel the way the compositor does: its row is replaced, the item stays.
    fn change(&self, id: i32, change: impl FnOnce(&mut WaylandToplevel)) {
        let row = self.toplevels.iter().position(|toplevel| toplevel.id == id).unwrap();
        let mut toplevel = self.toplevels.row_data(row).unwrap();
        change(&mut toplevel);
        self.toplevels.set_row_data(row, toplevel);
        self.settle();
    }

    /// A client tells about a text field that has the focus.
    fn enter_field(&self, toplevel: i32, purpose: &str) {
        let global = self.compositor();
        global.set_text_input_toplevel(toplevel);
        global.set_text_input_purpose(purpose.into());
        global.set_text_input_active(true);
        self.move_cursor(self.cursor.get());
    }

    /// The compositor forgets what it knew about the text field.
    fn leave_field(&self) {
        let global = self.compositor();
        global.set_text_input_active(false);
        global.set_text_input_toplevel(0);
        global.set_text_input_purpose("normal".into());
        self.set_cursor(0.0, 0.0, 0.0);
    }

    fn set_cursor(&self, x: f32, y: f32, height: f32) {
        let global = self.compositor();
        global.set_text_input_x(x);
        global.set_text_input_y(y);
        global.set_text_input_height(height);
        self.settle();
    }

    /// The text cursor is this far below the top of the window's content.
    fn move_cursor(&self, y: f32) {
        self.cursor.set(y);
        self.set_cursor(20.0, y, 16.0);
    }

    /// The middle of the key, or another button, with this label, if it is to be seen.
    fn find(&self, label: &str) -> Option<LogicalPosition> {
        self.find_as(AccessibleRole::Button, label)
    }

    /// The middle of the item with this role and label, if it is neither hidden nor clipped away
    /// nor out of the window.
    fn find_as(&self, role: AccessibleRole, label: &str) -> Option<LogicalPosition> {
        let item = self.item(role, label)?;
        let middle = item.map_to_window(item.geometry().center());
        Some(LogicalPosition::new(middle.x, middle.y))
    }

    fn item(&self, role: AccessibleRole, label: &str) -> Option<ItemRc> {
        fn search(item: ItemRc, role: AccessibleRole, label: &str) -> Option<ItemRc> {
            let mut child = item.first_child();
            while let Some(item) = child {
                child = item.next_sibling();
                if let Some(found) = search(item, role, label) {
                    return Some(found);
                }
            }
            (item.accessible_role() == role
                && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
                && item.is_visible())
            .then_some(item)
        }
        search(ItemRc::new_root(WindowInner::from_pub(self.ui.window()).component()), role, label)
    }

    fn position_of(&self, label: &str) -> LogicalPosition {
        self.find(label).unwrap_or_else(|| panic!("no \"{label}\" is to be seen"))
    }

    /// Whether the keyboard is to be seen: this key is there whatever the page is.
    fn shown(&self) -> bool {
        self.find("Space").is_some()
    }

    fn has_letters(&self) -> bool {
        self.find("q").is_some()
    }

    fn has_digits_only(&self) -> bool {
        self.find("1").is_some() && self.find("q").is_none() && self.find("?123").is_none() && self.find("@").is_none()
    }

    fn send(&self, event: WindowEvent) {
        self.ui.window().dispatch_event(event);
        self.settle();
    }

    fn click_at(&self, position: LogicalPosition) {
        let button = PointerEventButton::Left;
        self.send(WindowEvent::PointerMoved { position });
        self.send(WindowEvent::PointerPressed { position, button });
        self.send(WindowEvent::PointerReleased { position, button });
    }

    /// Clicks on what is labelled like this, and returns what that made the launcher call.
    fn tap(&self, label: &str) -> Vec<Call> {
        let position = self.position_of(label);
        self.take();
        self.click_at(position);
        self.take()
    }

    /// Clicks into the content of a toplevel, near its top left corner.
    fn tap_window(&self, id: i32) {
        let (x, y) = self.positions.borrow()[&id];
        self.take();
        self.click_at(LogicalPosition::new(x + 10.0, y + 10.0));
        assert_eq!(self.take(), [PointerButton(true), PointerButton(false)], "the tap did not reach the window");
    }

    fn touch(&self, finger: i32, phase: TouchPhase, position: LogicalPosition) {
        self.send(WindowEvent::internal(InternalEvent::Touch {
            id: finger,
            position: LogicalPoint::new(position.x, position.y),
            phase,
            event_time: None,
            history: Default::default(),
        }));
        // Fingers are not that fast.
        self.wait(Duration::from_millis(20));
    }

    /// Puts a finger on a key.
    fn down(&self, finger: i32, label: &str) {
        let position = self.position_of(label);
        self.fingers.borrow_mut().insert(finger, position);
        self.touch(finger, TouchPhase::Started, position);
    }

    /// Lifts a finger from where it is.
    fn up(&self, finger: i32) {
        let position = self.fingers.borrow_mut().remove(&finger).unwrap();
        self.touch(finger, TouchPhase::Ended, position);
    }

    fn slide(&self, finger: i32, x: f32, y: f32) {
        let mut position = self.fingers.borrow()[&finger];
        position.x += x;
        position.y += y;
        self.fingers.borrow_mut().insert(finger, position);
        self.touch(finger, TouchPhase::Moved, position);
    }

    /// The text that was typed since the last time. Nothing else may have been called.
    fn typed(&self) -> String {
        self.take()
            .into_iter()
            .map(|call| match call {
                CommitText(text) => text,
                call => panic!("{call:?} while typing"),
            })
            .collect()
    }

    /// The size a toplevel was asked last to have, if it was asked since the last time.
    fn size_asked_for(&self, id: i32) -> Option<(f32, f32)> {
        let calls = self.take();
        calls.iter().rev().find_map(|call| match call {
            Resize(other, width, height) if *other == id => Some((*width, *height)),
            _ => None,
        })
    }
}

fn appears_for_a_text_field_and_goes_after_it() {
    let fixture = Fixture::new();
    assert!(!fixture.shown(), "a keyboard without a text field");
    fixture.enter_field(1, "normal");
    // The tap on the text field is still going on, and windows move when the keyboard appears.
    assert!(!fixture.shown(), "the keyboard appears at once");
    fixture.wait(A_WHILE);
    assert!(fixture.shown() && fixture.has_letters());
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the keyboard outlasts the text field");
}

/// Between two text fields there is none for a moment, which is not to be seen.
fn stays_from_one_text_field_to_the_next() {
    let fixture = Fixture::with_keyboard();
    fixture.leave_field();
    assert!(fixture.shown());
    // What was typed for the text field must not go anywhere else.
    assert_eq!(fixture.tap("a"), []);
    assert_eq!(fixture.tap("Return"), []);
    fixture.wait(A_MOMENT);
    assert!(fixture.shown());
    fixture.enter_field(1, "normal");
    for _ in 0..10 {
        fixture.wait(A_MOMENT);
        assert!(fixture.shown(), "the keyboard went for a moment");
    }
    assert_eq!(fixture.tap("a"), [text("a")]);
}

/// An input method client brings a keyboard of its own.
fn stays_away_with_an_input_method() {
    let fixture = Fixture::new();
    fixture.compositor().set_input_method_connected(true);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the keyboard appears beside an input method");
    assert_eq!(fixture.find("Keyboard"), None, "a button for a keyboard there is not to be");

    fixture.compositor().set_input_method_connected(false);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard after the input method is gone");
    fixture.compositor().set_input_method_connected(true);
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the keyboard stays beside an input method");
}

/// Every letter arrives once, and the windows below the keyboard notice nothing.
fn letters() {
    let fixture = Fixture::with_keyboard();
    for letter in 'a'..='z' {
        let letter = letter.to_string();
        assert_eq!(fixture.tap(&letter), [text(&letter)]);
    }
    for (label, typed) in [("Space", " "), (",", ","), (".", ".")] {
        assert_eq!(fixture.tap(label), [text(typed)]);
    }
}

fn shift_is_for_one_letter() {
    let fixture = Fixture::with_keyboard();
    for letter in 'a'..='z' {
        let upper = letter.to_ascii_uppercase().to_string();
        assert_eq!(fixture.tap("Shift"), []);
        assert_eq!(fixture.tap(&upper), [text(&upper)]);
        assert_eq!(fixture.find(&upper), None, "Shift outlasts the letter");
        assert_eq!(fixture.tap(&letter.to_string()), [text(&letter.to_string())]);
    }
    // Another tap takes it back.
    fixture.tap("Shift");
    fixture.tap("Shift");
    assert_eq!(fixture.tap("a"), [text("a")]);
}

fn symbols() {
    let fixture = Fixture::with_keyboard();
    assert_eq!(fixture.tap("?123"), []);
    assert!(!fixture.has_letters());
    let first = ["1", "0", "@", "#", "-", "_", "/", "!", "?", "\"", ",", ".", "1"];
    for symbol in first {
        assert_eq!(fixture.tap(symbol), [text(symbol)]);
    }
    // Unlike Shift, this is for more than one.
    assert_eq!(fixture.tap("More"), []);
    for symbol in ["[", "\\", "~", "(", "`", "["] {
        assert_eq!(fixture.tap(symbol), [text(symbol)]);
    }
    fixture.tap("More");
    assert_eq!(fixture.tap("@"), [text("@")]);
    fixture.tap("More");

    // The letters come back without Shift.
    assert_eq!(fixture.tap("abc"), []);
    assert_eq!(fixture.tap("a"), [text("a")]);
}

fn numbers_begin_with_digits() {
    for purpose in ["digits", "number", "phone", "pin", "date", "time", "datetime"] {
        let fixture = Fixture::new();
        fixture.enter_field(1, purpose);
        fixture.wait(A_WHILE);
        assert!(fixture.has_digits_only(), "no digits for {purpose}");
        for digit in '0'..='9' {
            assert_eq!(fixture.tap(&digit.to_string()), [text(&digit.to_string())]);
        }
        assert_eq!(fixture.tap("Space"), [text(" ")]);
        // Letters are in reach.
        assert_eq!(fixture.tap("abc"), []);
        assert_eq!(fixture.tap("a"), [text("a")]);
    }
    for purpose in ["normal", "alpha", "email", "url", "name", "password", "terminal"] {
        let fixture = Fixture::new();
        fixture.enter_field(1, purpose);
        fixture.wait(A_WHILE);
        assert!(fixture.has_letters(), "no letters for {purpose}");
    }
}

/// The keyboard is there all the time, and what it shows is for the text field in use.
fn page_follows_the_text_field() {
    let fixture = Fixture::with_keyboard();
    fixture.tap("Shift");
    fixture.enter_field(1, "number");
    assert!(fixture.has_digits_only());
    fixture.enter_field(1, "normal");
    assert!(fixture.has_letters(), "neither letters nor Shift taken back");

    // A page the user chose is not kept for the next time the keyboard appears.
    fixture.tap("?123");
    fixture.leave_field();
    fixture.wait(A_WHILE);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(fixture.has_letters());
}

/// They are keys, as not every client deletes when it is told to in another way.
fn backspace_and_return() {
    let fixture = Fixture::with_keyboard();
    for page in ["letters", "symbols", "digits"] {
        match page {
            "symbols" => drop(fixture.tap("?123")),
            "digits" => fixture.enter_field(1, "number"),
            _ => (),
        }
        assert_eq!(fixture.tap("Backspace"), key(Key::Backspace), "{page}");
        assert_eq!(fixture.tap("Return"), key(Key::Return), "{page}");
    }
}

/// Neither Hide nor the button that brings the keyboard back is noticed by a client.
fn hide_and_back() {
    for purpose in ["normal", "number"] {
        let fixture = Fixture::new();
        fixture.enter_field(1, purpose);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.tap("Hide"), []);
        assert!(!fixture.shown(), "Hide does nothing");
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "the keyboard comes back by itself");
        assert!(fixture.compositor().get_text_input_active());

        assert_eq!(fixture.tap("Keyboard"), []);
        assert!(fixture.shown(), "the button does nothing");
        assert_eq!(fixture.has_digits_only(), purpose == "number");
        assert_eq!(fixture.tap("Space"), [text(" ")]);
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "the keyboard goes again");
    }
}

/// A keyboard that was put away.
fn put_away() -> Fixture {
    let fixture = Fixture::with_keyboard();
    fixture.tap("Hide");
    fixture.wait(A_WHILE);
    assert!(!fixture.shown());
    fixture
}

fn new_text_field_ends_hiding() {
    let fixture = put_away();
    fixture.leave_field();
    fixture.wait(A_MOMENT);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard for a new text field");

    // One in another window, without a moment in which there is none.
    let fixture = put_away();
    fixture.enter_field(2, "normal");
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard for the text field of another window");
}

/// Not every client says when the user goes to another text field, but the cursor is elsewhere.
fn tap_on_another_text_field_ends_hiding() {
    let fixture = put_away();
    fixture.tap_window(1);
    fixture.wait(A_MOMENT);
    fixture.move_cursor(140.0);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard after a tap on a text field");
}

fn other_changes_do_not_end_hiding() {
    let fixture = put_away();
    // The user types with a real keyboard.
    fixture.move_cursor(120.0);
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the cursor moved without a tap");

    // Something else than a text field.
    fixture.tap_window(1);
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "a tap moved no cursor");
    fixture.move_cursor(140.0);
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the cursor moved long after a tap");

    // The page is scrolled with a finger.
    fixture.tap_window(1);
    for step in 1..=10 {
        fixture.wait(Duration::from_millis(20));
        fixture.move_cursor(140.0 - 5.0 * step as f32);
    }
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the page was scrolled");
}

/// The window is asked to end above the keyboard while there is one.
fn full_screen_windows_make_room() {
    let fixture = Fixture::new();
    let labels = ["q", "Space", "Hide", "Return"];
    // The switch is no accessible button, but has its text.
    let button = fixture.find_as(AccessibleRole::Text, "Full screen").expect("no \"Full screen\"");
    fixture.click_at(button);
    fixture.wait(A_WHILE);
    let full = fixture.size_asked_for(1).expect("no size for full screen mode");
    // The client does what it is asked.
    let obey = |(width, height): (f32, f32)| {
        fixture.change(1, |toplevel| {
            (toplevel.width, toplevel.height, toplevel.fullscreen) = (width, height, true);
            (toplevel.input_width, toplevel.input_height) = (width, height);
        });
        fixture.wait(A_WHILE);
        assert_eq!(fixture.size_asked_for(1), None, "asked again");
    };
    obey(full);

    let appears = || {
        let smaller = fixture.size_asked_for(1).expect("no size for beside the keyboard");
        assert!(smaller.0 == full.0 && smaller.1 > 0.0 && smaller.1 < full.1, "{smaller:?} instead of {full:?}");
        let bottom = fixture.positions.borrow()[&1].1 + smaller.1;
        for label in labels {
            let key = fixture.position_of(label);
            assert!(key.y > bottom, "\"{label}\" is at {key:?}, the window ends at {bottom}");
        }
        obey(smaller);
    };
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    appears();
    fixture.click_at(fixture.position_of("Hide"));
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1), Some(full), "after Hide");
    obey(full);
    fixture.click_at(fixture.position_of("Keyboard"));
    fixture.wait(A_WHILE);
    appears();
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1), Some(full), "after the text field is gone");
}

/// A floating window keeps its size. It is moved up for as long as the keyboard would cover the
/// text cursor.
fn floating_window_shows_its_cursor() {
    let fixture = Fixture::new();
    let place = fixture.positions.borrow()[&1];
    fixture.move_cursor(650.0);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    let bottom = fixture.positions.borrow()[&1].1 + 650.0 + 16.0;
    let first_row = fixture.position_of("q").y;
    assert!(bottom < first_row, "the cursor ends at {bottom}, the first row of keys is at {first_row}");
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.positions.borrow()[&1], place);
    assert_eq!(fixture.size_asked_for(1), None);
}

/// The next finger lands before the last one is lifted, as when typing with two thumbs.
fn overlapping_taps() {
    let fixture = Fixture::with_keyboard();
    let word = "thequickbrownfox";
    for (index, letter) in word.chars().enumerate() {
        let finger = index as i32 % 2;
        fixture.down(finger, &letter.to_string());
        if index > 0 {
            fixture.up(1 - finger);
        }
    }
    fixture.up((word.len() as i32 - 1) % 2);
    assert_eq!(fixture.typed(), word);
}

/// Two keys at once, and either finger is lifted first. Slint says where the second one is only
/// if the first is lifted before it: the second letter may be lost otherwise, but none doubled.
fn two_keys_at_once() {
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "q");
    // It types when it is pressed.
    assert_eq!(fixture.typed(), "q");
    fixture.down(1, "p");
    fixture.up(0);
    fixture.up(1);
    assert_eq!(fixture.typed(), "p");

    fixture.down(0, "q");
    fixture.down(1, "p");
    fixture.up(1);
    fixture.up(0);
    let typed = fixture.typed();
    assert!(["q", "qp"].contains(&typed.as_str()), "{typed:?}");
    // Nothing of that is left.
    fixture.down(0, "q");
    fixture.up(0);
    assert_eq!(fixture.typed(), "q");
}

/// A finger that stays on its key types once, whatever the others do.
fn held_key_types_once() {
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "a");
    for letter in ["s", "d", "f"] {
        fixture.down(1, letter);
        // Nobody holds a finger perfectly still.
        fixture.slide(0, 3.0, 2.0);
        fixture.up(1);
    }
    fixture.wait(A_WHILE);
    fixture.up(0);
    let typed = fixture.typed();
    assert_eq!(typed.matches('a').count(), 1, "{typed:?}");
    for letter in ["s", "d", "f"] {
        assert!(typed.matches(letter).count() <= 1, "{typed:?}");
    }

    fixture.down(0, "Backspace");
    for _ in 0..2 {
        fixture.down(1, "x");
        fixture.up(1);
    }
    fixture.up(0);
    let calls = fixture.take();
    let presses = calls.iter().filter(|call| matches!(call, Key(_, true))).count();
    assert_eq!(presses, 1, "{calls:?}");
}

/// Shift is held like on a real keyboard. The letter below the second finger is lost, but Shift
/// is not taken back by the first.
fn held_shift() {
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "Shift");
    assert!(fixture.find("G").is_some());
    fixture.down(1, "G");
    fixture.up(1);
    fixture.up(0);
    // If Slint told about the second finger, this would be used up.
    let typed = fixture.typed();
    assert!(["", "G"].contains(&typed.as_str()), "{typed:?}");
    let next = if typed.is_empty() { "H" } else { "h" };
    fixture.down(0, next);
    fixture.up(0);
    assert_eq!(fixture.typed(), next);

    // Lifted first, it is for the letter of the other finger.
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "Shift");
    fixture.down(1, "G");
    fixture.up(0);
    fixture.up(1);
    fixture.down(0, "h");
    fixture.up(0);
    assert_eq!(fixture.typed(), "Gh");
}

fn three_fingers() {
    // The order in which the fingers are lifted, and what can arrive.
    for (order, expected) in [([2, 1, 0], &["a", "as", "ad", "asd"][..]), ([0, 1, 2], &["ad", "asd", "as"][..])] {
        let fixture = Fixture::with_keyboard();
        for (finger, letter) in [(0, "a"), (1, "s"), (2, "d")] {
            fixture.down(finger, letter);
        }
        for finger in order {
            fixture.up(finger);
        }
        let typed = fixture.typed();
        assert!(expected.contains(&typed.as_str()), "{typed:?} for {order:?}");
        // The next tap is one like any other.
        fixture.down(0, "k");
        fixture.up(0);
        assert_eq!(fixture.typed(), "k", "after {order:?}");
    }
}

/// The second finger is on something else than a key, and the first is lifted before it: when that
/// comes back it is a new tap.
fn second_finger_beside_the_keyboard() {
    // On a window, also for the same key again.
    let fixture = Fixture::with_keyboard();
    let (x, y) = fixture.positions.borrow()[&1];
    for letter in ["a", "k", "k"] {
        fixture.down(0, letter);
        fixture.touch(1, TouchPhase::Started, LogicalPosition::new(x + 10.0, y + 10.0));
        fixture.up(0);
        fixture.touch(1, TouchPhase::Ended, LogicalPosition::new(x + 10.0, y + 10.0));
        let calls = fixture.take();
        assert_eq!(calls, [text(letter), PointerButton(true), PointerButton(false)]);
    }

    // On the background of the launcher, which does not tell the keyboard about it.
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "a");
    fixture.touch(1, TouchPhase::Started, LogicalPosition::new(5.0, 5.0));
    fixture.up(0);
    fixture.touch(1, TouchPhase::Ended, LogicalPosition::new(5.0, 5.0));
    fixture.down(0, "k");
    fixture.up(0);
    assert_eq!(fixture.typed(), "ak");
}

/// What is below Hide must not get the rest of the touch, and neither what is below the button
/// that brings the keyboard back.
fn hide_and_back_with_a_finger() {
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "Hide");
    assert!(fixture.shown(), "gone before the finger is lifted");
    fixture.up(0);
    assert!(!fixture.shown());
    fixture.wait(A_WHILE);
    assert_eq!(fixture.take(), []);

    // A finger that slides off the key changes its mind.
    fixture.down(0, "Keyboard");
    fixture.slide(0, 0.0, -150.0);
    fixture.up(0);
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "back although the finger was not lifted on the button");
    fixture.down(0, "Keyboard");
    fixture.up(0);
    assert!(fixture.shown());
    fixture.down(0, "a");
    fixture.up(0);
    assert_eq!(fixture.typed(), "a");
}

/// A key that is pressed, or released.
fn half(key: Key, pressed: bool) -> [Call; 1] {
    [Key(SharedString::from(key).into(), pressed)]
}

/// The client repeats a key for as long as it is down, so it has to be down with the finger.
fn held_backspace_is_down_until_the_finger_is_lifted() {
    for page in ["letters", "symbols", "digits"] {
        let fixture = Fixture::with_keyboard();
        match page {
            "symbols" => drop(fixture.tap("?123")),
            "digits" => fixture.enter_field(1, "number"),
            _ => (),
        }
        fixture.take();
        fixture.down(0, "Backspace");
        assert_eq!(fixture.take(), half(Key::Backspace, true), "{page}");
        // Nobody holds a finger perfectly still.
        fixture.slide(0, 3.0, 2.0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.take(), [], "{page}: presses or a release while the finger is down");
        fixture.up(0);
        assert_eq!(fixture.take(), half(Key::Backspace, false), "{page}");
        fixture.wait(4 * A_WHILE);
        assert_eq!(fixture.take(), [], "{page}: something is left of it");
    }
}

/// Everything else types once, when it is pressed.
fn other_keys_do_not_repeat() {
    let fixture = by_keys();
    for (label, typed) in [("Return", Key::Return), ("Tab", Key::Tab), ("Esc", Key::Escape)] {
        fixture.down(0, label);
        assert_eq!(fixture.take(), key(typed), "{label}");
        fixture.wait(A_WHILE);
        fixture.up(0);
        assert_eq!(fixture.take(), [], "{label}");
    }
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "a");
    fixture.wait(A_WHILE);
    fixture.up(0);
    assert_eq!(fixture.typed(), "a");
}

/// Slint does not always tell that a finger was lifted.
fn held_key_is_released_after_three_seconds() {
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "Backspace");
    assert_eq!(fixture.take(), half(Key::Backspace, true));
    fixture.wait(Duration::from_millis(2900));
    assert_eq!(fixture.take(), [], "released too early");
    fixture.wait(Duration::from_millis(200));
    assert_eq!(fixture.take(), half(Key::Backspace, false));
    // A lift that is told after all changes nothing, and the next press has all of its time.
    fixture.up(0);
    assert_eq!(fixture.take(), []);
    fixture.down(0, "Backspace");
    fixture.wait(Duration::from_millis(2900));
    assert_eq!(fixture.take(), half(Key::Backspace, true));
    fixture.up(0);
    assert_eq!(fixture.take(), half(Key::Backspace, false));
}

fn held_key_ends_when_the_finger_slides_off() {
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "Backspace");
    fixture.take();
    fixture.slide(0, 0.0, -60.0);
    assert_eq!(fixture.take(), half(Key::Backspace, false));
    // Coming back does not begin anew.
    fixture.slide(0, 0.0, 60.0);
    fixture.wait(A_WHILE);
    fixture.up(0);
    assert_eq!(fixture.take(), []);
}

fn held_key_ends_with_a_cancelled_touch() {
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "Backspace");
    fixture.take();
    let position = fixture.fingers.borrow_mut().remove(&0).unwrap();
    fixture.touch(0, TouchPhase::Cancelled, position);
    assert_eq!(fixture.take(), half(Key::Backspace, false));
    assert_eq!(fixture.tap("Backspace"), key(Key::Backspace));
}

/// Slint then says that the first finger was lifted, and may never tell when it really is.
fn held_key_ends_with_a_second_finger() {
    for first_up in [0, 1] {
        let fixture = Fixture::with_keyboard();
        fixture.down(0, "Backspace");
        fixture.take();
        fixture.down(1, "q");
        assert_eq!(fixture.take(), half(Key::Backspace, false));
        fixture.wait(A_WHILE);
        fixture.up(first_up);
        fixture.wait(A_WHILE);
        fixture.up(1 - first_up);
        let calls = fixture.take();
        assert!(calls.is_empty() || calls == [text("q")], "{calls:?}");
    }
}

/// What is held for one text field must not go on in whatever comes after it.
fn held_key_ends_with_its_text_field() {
    type Change = fn(&Fixture);
    let changes: [(&str, Change); 5] = [
        ("no text field", |fixture| fixture.leave_field()),
        ("another window", |fixture| fixture.enter_field(2, "normal")),
        ("digits", |fixture| fixture.enter_field(1, "number")),
        ("an input method", |fixture| fixture.compositor().set_input_method_connected(true)),
        ("another page", |fixture| {
            let key = fixture.position_of("?123");
            fixture.touch(1, TouchPhase::Started, key);
            fixture.up(0);
        }),
    ];
    for (name, change) in changes {
        let fixture = Fixture::with_keyboard();
        fixture.down(0, "Backspace");
        fixture.take();
        change(&fixture);
        assert_eq!(fixture.take(), half(Key::Backspace, false), "{name}");
        fixture.wait(4 * A_WHILE);
        let calls = fixture.take();
        assert!(!calls.iter().any(|call| matches!(call, Key(..))), "{name}: {calls:?}");
    }
}

/// The keyboard called up for the first window, which does not tell about text fields.
fn by_keys() -> Fixture {
    let fixture = Fixture::new();
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert!(fixture.find("Ctrl").is_some(), "no keyboard that sends keys");
    fixture.take();
    fixture
}

fn held_arrows() {
    let fixture = by_keys();
    let arrows = [("←", Key::LeftArrow), ("↓", Key::DownArrow), ("↑", Key::UpArrow), ("→", Key::RightArrow)];
    for (label, arrow) in arrows {
        fixture.down(0, label);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.take(), half(arrow, true), "{label}");
        fixture.up(0);
        assert_eq!(fixture.take(), half(arrow, false), "{label}");
    }
}

/// Keys go to whichever window is active: a key that is held must not go on in the next one.
fn held_key_ends_when_another_window_becomes_active() {
    for label in ["Backspace", "↑"] {
        let fixture = by_keys();
        fixture.down(0, label);
        assert_eq!(fixture.take().len(), 1, "{label}");
        fixture.change(1, |toplevel| toplevel.activated = false);
        fixture.change(2, |toplevel| toplevel.activated = true);
        let calls = fixture.take();
        assert!(matches!(calls[..], [Key(_, false)]), "{label}: {calls:?}");
        fixture.wait(4 * A_WHILE);
        fixture.up(0);
        let calls = fixture.take();
        assert!(!calls.iter().any(|call| matches!(call, Key(..))), "{label}: {calls:?}");
    }
}

/// Ctrl is for one key press: the client would make many of a key that stays down.
fn ctrl_does_not_repeat() {
    let fixture = by_keys();
    let [ctrl_down, ctrl_up] = key(Key::Control);
    let [left_down, left_up] = key(Key::LeftArrow);
    fixture.tap("Ctrl");
    fixture.down(0, "←");
    assert_eq!(fixture.take(), [ctrl_down, left_down.clone(), left_up.clone(), ctrl_up]);
    fixture.wait(A_WHILE);
    fixture.up(0);
    assert_eq!(fixture.take(), []);
    // It is used up.
    fixture.down(0, "←");
    fixture.wait(A_WHILE);
    fixture.up(0);
    assert_eq!(fixture.take(), [left_down, left_up]);
}

/// Assistive technology presses keys without a finger that could be lifted.
fn accessible_action_does_not_hold() {
    let fixture = Fixture::with_keyboard();
    let backspace = fixture.item(AccessibleRole::Button, "Backspace").unwrap();
    backspace.accessible_action(&AccessibilityAction::Default);
    assert_eq!(fixture.take(), key(Key::Backspace));
}

const TESTS: &[(&str, fn())] = &[
    ("appears_for_a_text_field_and_goes_after_it", appears_for_a_text_field_and_goes_after_it),
    ("stays_from_one_text_field_to_the_next", stays_from_one_text_field_to_the_next),
    ("stays_away_with_an_input_method", stays_away_with_an_input_method),
    ("letters", letters),
    ("shift_is_for_one_letter", shift_is_for_one_letter),
    ("symbols", symbols),
    ("numbers_begin_with_digits", numbers_begin_with_digits),
    ("page_follows_the_text_field", page_follows_the_text_field),
    ("backspace_and_return", backspace_and_return),
    ("hide_and_back", hide_and_back),
    ("new_text_field_ends_hiding", new_text_field_ends_hiding),
    ("tap_on_another_text_field_ends_hiding", tap_on_another_text_field_ends_hiding),
    ("other_changes_do_not_end_hiding", other_changes_do_not_end_hiding),
    ("full_screen_windows_make_room", full_screen_windows_make_room),
    ("floating_window_shows_its_cursor", floating_window_shows_its_cursor),
    ("overlapping_taps", overlapping_taps),
    ("two_keys_at_once", two_keys_at_once),
    ("held_key_types_once", held_key_types_once),
    ("held_shift", held_shift),
    ("three_fingers", three_fingers),
    ("second_finger_beside_the_keyboard", second_finger_beside_the_keyboard),
    ("hide_and_back_with_a_finger", hide_and_back_with_a_finger),
    ("held_backspace_is_down_until_the_finger_is_lifted", held_backspace_is_down_until_the_finger_is_lifted),
    ("other_keys_do_not_repeat", other_keys_do_not_repeat),
    ("held_key_is_released_after_three_seconds", held_key_is_released_after_three_seconds),
    ("held_key_ends_when_the_finger_slides_off", held_key_ends_when_the_finger_slides_off),
    ("held_key_ends_with_a_cancelled_touch", held_key_ends_with_a_cancelled_touch),
    ("held_key_ends_with_a_second_finger", held_key_ends_with_a_second_finger),
    ("held_key_ends_with_its_text_field", held_key_ends_with_its_text_field),
    ("held_arrows", held_arrows),
    ("held_key_ends_when_another_window_becomes_active", held_key_ends_when_another_window_becomes_active),
    ("ctrl_does_not_repeat", ctrl_does_not_repeat),
    ("accessible_action_does_not_hold", accessible_action_does_not_hold),
];

fn main() {
    // Nothing here needs the event loop: the time and what depends on it go on when a test says so.
    i_slint_backend_testing::init_no_event_loop();

    let filter: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    let mut failed = Vec::new();
    let mut count = 0;
    for (name, test) in TESTS {
        if !filter.is_empty() && !filter.iter().any(|part| name.contains(part.as_str())) {
            continue;
        }
        count += 1;
        match std::panic::catch_unwind(test) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed.push(*name);
            }
        }
    }

    println!("\n{} passed, {} failed", count - failed.len(), failed.len());
    if !failed.is_empty() {
        println!("failed: {}", failed.join(", "));
        std::process::exit(1);
    }
}
