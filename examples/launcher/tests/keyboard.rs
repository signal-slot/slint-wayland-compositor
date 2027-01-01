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
    /// Only recorded by the test of what is dragged.
    PointerLeft,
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

/// A window that is shown stays alive, and every step of time would be for those of all tests
/// before as well, which makes the tests slower the more there are.
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.ui.hide();
    }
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

    /// Where the content of a toplevel is in the window.
    fn place(&self, id: i32) -> (f32, f32) {
        self.positions.borrow()[&id]
    }

    /// The model of what a toplevel shows.
    fn views(&self, id: i32) -> ModelRc<WaylandView> {
        self.toplevels.iter().find(|toplevel| toplevel.id == id).unwrap().views
    }

    /// Opens a menu of a toplevel, or another popup.
    fn open_popup(&self, id: i32) {
        let popup = WaylandView { y: 250.0, width: 200.0, height: 100.0, popup: true, ..Default::default() };
        self.views(id).as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().push(popup);
    }

    fn close_popup(&self, id: i32) {
        self.views(id).as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().remove(1);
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

    /// The system takes a touch away, as libinput does with one that turns out to be a palm.
    fn cancel(&self, finger: i32) {
        let position = self.fingers.borrow_mut().remove(&finger).unwrap();
        self.touch(finger, TouchPhase::Cancelled, position);
    }

    /// Puts a finger somewhere.
    fn down_at(&self, finger: i32, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        self.fingers.borrow_mut().insert(finger, position);
        self.touch(finger, TouchPhase::Started, position);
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

    /// Switches to full screen mode, where only the active window is to be seen. Without a click, as a
    /// window can be over the switch on a small screen.
    fn full_screen(&self) {
        self.ui.set_fill_mode(true);
        self.wait(A_WHILE);
        self.take();
    }

    /// Another window becomes the active one, with a text field or without, all in one update as
    /// from the compositor. No time goes by, so the keyboard has not appeared or gone yet.
    fn go_to(&self, id: i32, field: Option<&str>) {
        for row in 0..self.toplevels.row_count() {
            let mut toplevel = self.toplevels.row_data(row).unwrap();
            toplevel.activated = toplevel.id == id;
            if toplevel.activated {
                toplevel.minimized = false;
            }
            self.toplevels.set_row_data(row, toplevel);
        }
        match field {
            Some(purpose) => self.enter_field(id, purpose),
            None => self.leave_field(),
        }
    }

    /// Like `tap`, without the sizes that windows are asked to have.
    fn sent(&self, label: &str) -> Vec<Call> {
        let mut calls = self.tap(label);
        calls.retain(|call| !matches!(call, Resize(..)));
        calls
    }

    /// How many rows of keys are to be seen.
    fn rows(&self) -> usize {
        let labels = ["Esc", "Tab", "Ctrl", "←", "q", "a", "z", "Space"];
        let mut rows: Vec<i32> = labels.iter().filter_map(|label| self.find(label)).map(|key| key.y as i32).collect();
        rows.sort_unstable();
        rows.dedup();
        rows.len()
    }

    /// The keyboard that sends keys: with a fifth row for what a terminal cannot do without.
    fn assert_sends_keys(&self) {
        assert_eq!(self.rows(), 5, "not the keyboard that sends keys");
        for label in ["Esc", "Tab", "Ctrl", "←", "↓", "↑", "→"] {
            assert!(self.find(label).is_some(), "no \"{label}\"");
        }
        assert_eq!(self.find("Keyboard"), None, "a button beside the keyboard");
        assert_eq!(self.sent("a"), letter("a"));
    }

    /// The keyboard for text fields.
    fn assert_types_text(&self) {
        assert_eq!(self.rows(), 4, "not the keyboard for text fields");
        for label in ["Esc", "Tab", "Ctrl", "←", "↓", "↑", "→"] {
            assert_eq!(self.find(label), None);
        }
        assert_eq!(self.sent("a"), [text("a")]);
    }

    /// No keyboard, but the button that brings it up.
    fn assert_only_the_button(&self) {
        assert!(!self.shown(), "a keyboard");
        assert!(self.find("Keyboard").is_some(), "no button for the keyboard");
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

/// A client tells of a text field in this window, but not where its text cursor is.
fn enter_field_without_a_cursor(fixture: &Fixture, id: i32, purpose: &str) {
    let global = fixture.compositor();
    global.set_text_input_toplevel(id);
    global.set_text_input_purpose(purpose.into());
    global.set_text_input_active(true);
    fixture.set_cursor(0.0, 0.0, 0.0);
}

/// SDL 2 tells of a text field in every program that never said that it has none, whenever its window gets the
/// keyboard, but not of a text cursor. A game is not to be covered for that.
fn text_field_without_a_cursor_does_not_bring_the_keyboard() {
    for fill in [false, true] {
        let fixture = in_mode(fill);
        let assert_no_keyboard = |when: &str| {
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "covers the window {when}, full screen: {fill}");
        };
        enter_field_without_a_cursor(&fixture, 1, "normal");
        assert_no_keyboard("at the start");
        // It is played for a while, and left for a window with a text field and for one without.
        for other in [Some("normal"), None] {
            fixture.tap_window(1);
            assert_no_keyboard("after a tap");
            fixture.go_to(2, other);
            fixture.wait(A_WHILE);
            assert_eq!(fixture.shown(), other.is_some());
            fixture.go_to(1, None);
            enter_field_without_a_cursor(&fixture, 1, "normal");
            assert_no_keyboard("on return");
        }

        // Some text is typed into such a program all the same: the button brings the keyboard, with keys.
        fixture.tap("Keyboard");
        fixture.wait(A_WHILE);
        fixture.assert_sends_keys();
        fixture.tap("Hide");
        assert_no_keyboard("after Hide");

        // A program that does tell where its text cursor is has a text field.
        fixture.move_cursor(100.0);
        fixture.wait(A_WHILE);
        fixture.assert_types_text();
    }
}

/// The press that goes back to such a program is what makes its window the active one.
fn press_that_activates_a_window_is_no_tap_on_a_text_field() {
    let fixture = Fixture::new();
    fixture.go_to(2, None);
    fixture.wait(A_WHILE);
    fixture.tap_window(1);
    fixture.go_to(1, None);
    enter_field_without_a_cursor(&fixture, 1, "normal");
    fixture.wait(A_WHILE);
    assert!(!fixture.shown());
}

/// Browsers do not tell where the text cursor is before the first letter. What was tapped in the window in
/// use is a text field all the same.
fn tapped_text_field_without_a_cursor() {
    for fill in [false, true] {
        let fixture = in_mode(fill);
        fixture.tap_window(1);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(A_WHILE);
        fixture.assert_types_text();
        fixture.tap("Hide");
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();
        fixture.tap("Keyboard");
        fixture.wait(A_WHILE);
        fixture.assert_types_text();
        // Beside it, then into another one.
        fixture.leave_field();
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "outlasts the text field");
        fixture.tap_window(1);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(A_WHILE);
        fixture.assert_types_text();

        // The tap was not for a text field in another window.
        fixture.go_to(2, None);
        enter_field_without_a_cursor(&fixture, 2, "normal");
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();
    }
}

/// A window that is high enough to reach behind the keyboard in both modes, and where it is.
fn window_to_tap(fill: bool) -> (Fixture, (f32, f32)) {
    let fixture = in_mode(fill);
    let place = fixture.place(1);
    (fixture, place)
}

/// Clicks into the first window, this far below its top.
fn tap_at(fixture: &Fixture, y: f32) {
    let (left, top) = fixture.place(1);
    fixture.take();
    fixture.click_at(LogicalPosition::new(left + 30.0, top + y));
    assert_eq!(fixture.take(), [PointerButton(true), PointerButton(false)], "the tap did not reach the window");
}

/// Where a text field is behind the keyboard, and where one is that is not.
const LOW: f32 = 650.0;
const HIGH: f32 = 60.0;

/// A browser says nothing about the cursor of a text field that is tapped. The tapped place is in sight, and a
/// window that fills the area keeps its height, as a browser that gets lower does not scroll to the field.
fn tapped_low_field_without_a_cursor_is_in_sight() {
    for fill in [false, true] {
        let (fixture, place) = window_to_tap(fill);
        tap_at(&fixture, LOW);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW, "after the tap");
        let height = fixture.size_asked_for(1).map(|size| size.1);
        assert!(
            height.is_none_or(|height| fill && height == SCREEN.1 - 52.0),
            "made {height:?} high, full screen: {fill}"
        );
        // The tap does not count any longer than it takes to tell of the field, but the place stays.
        fixture.wait(2 * A_WHILE);
        assert_in_sight(&fixture, LOW, "later");
        assert_eq!(fixture.typed(), "");
        assert_eq!(fixture.sent("a"), [text("a")]);

        // Put away and called up again, it is still that text field.
        fixture.tap("Hide");
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "after Hide");
        fixture.tap("Keyboard");
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW, "after the button");

        // The first letter has the client tell its cursor, which changes nothing.
        let lifted = fixture.place(1);
        fixture.move_cursor(LOW - 8.0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), lifted, "after the first letter");
        fixture.take();

        fixture.leave_field();
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "after the text field");
        // A field that needs no room has the window as low as any other.
        tap_at(&fixture, HIGH);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(A_WHILE);
        assert!(fixture.shown());
        assert_eq!(fixture.place(1), place, "moved for a field at the top");
        assert_eq!(fixture.size_asked_for(1).is_some(), fill);
    }
}

/// While Scroll is on, another area takes the finger and tells the client of the tap.
fn tapped_low_field_is_in_sight_while_fingers_scroll() {
    for fill in [false, true] {
        let (fixture, _) = window_to_tap(fill);
        fixture.tap("Scroll");
        tap_at(&fixture, LOW);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW, "after the tap");
    }
}

/// The client tells the cursor of the text field that was in use before, until the first letter.
fn tapped_low_field_with_the_cursor_of_the_field_before() {
    for fill in [false, true] {
        let (fixture, place) = window_to_tap(fill);
        fixture.move_cursor(HIGH);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        fixture.tap("Hide");
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place);

        tap_at(&fixture, LOW);
        fixture.leave_field();
        fixture.wait(A_MOMENT);
        fixture.enter_field(1, "normal");
        fixture.wait(2 * A_WHILE);
        assert_in_sight(&fixture, LOW, "with the old cursor");
        fixture.move_cursor(LOW - 8.0);
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW - 8.0, "with the new cursor");

        // The user goes back to the field at the top, whose cursor is told.
        fixture.move_cursor(HIGH);
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, HIGH, "with a cursor at the top");
    }
}

/// What the client tells about the cursor counts more than the tap, also when it comes late: the tap can have
/// been for a button that leads to a text field somewhere else.
fn cursor_told_after_the_tap_counts() {
    for fill in [false, true] {
        for late in [Duration::ZERO, A_MOMENT, 2 * A_WHILE] {
            for (tapped, cursor) in [(LOW, HIGH), (HIGH, LOW), (LOW, LOW - 100.0)] {
                let (fixture, _) = window_to_tap(fill);
                tap_at(&fixture, tapped);
                enter_field_without_a_cursor(&fixture, 1, "normal");
                fixture.wait(late);
                fixture.move_cursor(cursor);
                fixture.wait(A_WHILE);
                assert_in_sight(&fixture, cursor, &format!("{late:?} after a tap at {tapped}, full screen: {fill}"));
            }
        }
    }
}

/// Firefox is asked where the cursor is and tells it a moment after the text field. It does not scroll to the
/// field either when its window gets lower.
fn tapped_low_field_whose_cursor_comes_late_keeps_the_height() {
    for fill in [false, true] {
        let (fixture, place) = window_to_tap(fill);
        // The second time its cursor is where it was, which makes no difference.
        for _ in 0..2 {
            tap_at(&fixture, LOW);
            enter_field_without_a_cursor(&fixture, 1, "normal");
            fixture.wait(Duration::from_millis(20));
            fixture.move_cursor(LOW - 8.0);
            fixture.wait(A_WHILE);
            assert_in_sight(&fixture, LOW - 8.0, "after the tap");
            let height = fixture.size_asked_for(1).map(|size| size.1);
            assert!(height.is_none_or(|height| fill && height == SCREEN.1 - 52.0), "made {height:?} high");
            fixture.leave_field();
            fixture.wait(A_WHILE);
            assert_eq!(fixture.place(1), place, "after the text field");
            fixture.take();
        }

        // Most clients tell it at once, and lay out a lower window themselves.
        tap_at(&fixture, LOW);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        assert!(fixture.shown());
        let height = fixture.size_asked_for(1).map(|size| size.1);
        assert_eq!(height.is_some_and(|height| height < 600.0), fill, "asked to be {height:?} high");
    }
}

/// Chromium took more than a second to answer a tap on a busy machine.
fn tapped_low_field_that_is_told_late_is_in_sight() {
    for fill in [false, true] {
        let late = Duration::from_millis(1500);
        let (fixture, _) = window_to_tap(fill);
        tap_at(&fixture, LOW);
        fixture.wait(late);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW, "a while after the tap");

        // The tap was for something else, and another text field is told meanwhile.
        for (tapped, cursor) in [(LOW, HIGH), (HIGH, LOW)] {
            let (fixture, _) = window_to_tap(fill);
            tap_at(&fixture, tapped);
            fixture.wait(late);
            fixture.move_cursor(cursor);
            fixture.enter_field(1, "normal");
            fixture.wait(3 * A_WHILE);
            assert_in_sight(&fixture, cursor, "another text field");
        }

        // The user types into the text field in use after a tap beside it. The next one is somewhere else.
        let (fixture, place) = window_to_tap(fill);
        fixture.move_cursor(HIGH);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        tap_at(&fixture, 300.0);
        fixture.sent("a");
        fixture.set_cursor(30.0, HIGH, 16.0);
        fixture.wait(late);
        fixture.leave_field();
        fixture.wait(A_MOMENT);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(A_WHILE);
        assert!(fixture.shown());
        assert_eq!(fixture.place(1), place, "moved for a tap from before typing");
    }
}

/// A tap beside the text field in use, of which the client tells nothing new, says nothing about its cursor.
fn tap_beside_a_text_field_does_not_stand_for_its_cursor() {
    for fill in [false, true] {
        let (fixture, _) = window_to_tap(fill);
        fixture.move_cursor(LOW - 200.0);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        tap_at(&fixture, LOW - 400.0);
        // The window has to move up further, right after the tap.
        fixture.ui.window().set_size(LogicalSize::new(SCREEN.0, SCREEN.1 - 150.0));
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW - 200.0, "on a lower screen");
    }
}

/// A search field that is opened with a button is where it was the last time. That is no old cursor.
fn cursor_at_the_place_of_last_time_counts() {
    for fill in [false, true] {
        let (fixture, _) = window_to_tap(fill);
        for _ in 0..2 {
            tap_at(&fixture, HIGH);
            fixture.move_cursor(LOW);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            assert_in_sight(&fixture, LOW, "after the button");
            fixture.leave_field();
            fixture.wait(A_WHILE);
        }
    }
}

/// The press that makes a window the active one is not for the text field that is in use there again.
fn tap_that_activates_a_window_does_not_stand_for_its_cursor() {
    let fixture = Fixture::new();
    fixture.move_cursor(LOW);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    fixture.tap("Hide");
    fixture.wait(A_WHILE);
    fixture.go_to(2, None);
    fixture.wait(A_WHILE);
    // The second window has moved to the front, and lies over most of the first.
    fixture.tap_window(1);
    fixture.go_to(1, Some("normal"));
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, LOW, "after going back");
}

/// What was tapped says nothing about the text field that is back after another window was in use.
fn window_left_after_a_tap_comes_back_with_the_cursor_in_sight() {
    for fill in [false, true] {
        let (fixture, _) = window_to_tap(fill);
        fixture.move_cursor(LOW);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW, "before the tap");
        tap_at(&fixture, LOW - 300.0);
        fixture.go_to(2, None);
        fixture.wait(3 * A_MOMENT);
        fixture.go_to(1, Some("normal"));
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "no keyboard after going back, fill: {fill}");
        assert_in_sight(&fixture, LOW, "after going back");
    }
}

/// A tap that opens a menu, or a popup beside a text field, does not move the window under it. Nor does
/// one in the popup once that is closed.
fn tap_that_opens_a_popup_moves_no_window() {
    for fill in [false, true] {
        for field in [false, true] {
            // The popup and the text field can come in either order.
            for popup_first in [false, true] {
                let (fixture, place) = window_to_tap(fill);
                tap_at(&fixture, LOW);
                if popup_first {
                    fixture.open_popup(1);
                }
                if field {
                    enter_field_without_a_cursor(&fixture, 1, "normal");
                }
                if !popup_first {
                    fixture.wait(A_MOMENT);
                    fixture.open_popup(1);
                }
                fixture.wait(A_WHILE);
                assert_eq!(fixture.shown(), field);
                assert_eq!(fixture.place(1), place, "moved, full screen: {fill}, text field: {field}");

                // An entry is chosen, and there is a text field again at the top.
                tap_at(&fixture, 300.0);
                fixture.close_popup(1);
                fixture.move_cursor(HIGH);
                fixture.enter_field(1, "normal");
                fixture.wait(A_WHILE);
                assert_eq!(fixture.place(1), place, "moved after the popup");
            }
        }
    }
}

/// The text field that is back after a menu is not where an entry of the menu was.
fn tap_in_a_menu_does_not_stand_for_the_cursor() {
    for fill in [false, true] {
        let (fixture, place) = window_to_tap(fill);
        tap_at(&fixture, HIGH);
        fixture.open_popup(1);
        fixture.wait(A_WHILE);
        tap_at(&fixture, LOW);
        fixture.close_popup(1);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(A_WHILE);
        assert!(fixture.shown());
        assert_eq!(fixture.place(1), place, "moved, full screen: {fill}");
    }
}

/// A button higher up opens a menu, which is closed while the tap still counts. The client then tells of the
/// same text field again, with the same cursor: that is where the field in use is, and not at the button.
fn menu_opened_by_a_tap_leaves_the_cursor_in_sight() {
    for fill in [false, true] {
        // The popup can come before the text field goes, or after it.
        for popup_first in [false, true] {
            let (fixture, _) = window_to_tap(fill);
            fixture.move_cursor(LOW);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            assert_in_sight(&fixture, LOW, "before");
            fixture.tap("Hide");
            fixture.wait(A_WHILE);

            tap_at(&fixture, LOW - 300.0);
            if popup_first {
                fixture.open_popup(1);
            } else {
                fixture.leave_field();
            }
            fixture.wait(A_MOMENT);
            if popup_first {
                fixture.leave_field();
            } else {
                fixture.open_popup(1);
            }
            fixture.wait(A_MOMENT);
            fixture.close_popup(1);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            if !fixture.shown() {
                fixture.tap("Keyboard");
                fixture.wait(A_WHILE);
            }
            assert!(fixture.shown());
            assert_in_sight(&fixture, LOW, &format!("after the menu, full screen: {fill}, popup first: {popup_first}"));
        }
    }
}

/// A tap on another text field, whose client still tells the cursor of the one before and then opens a list of
/// completions. That list is no menu that the tap opened: the tapped place goes on standing in for the cursor.
fn list_at_a_tapped_field_leaves_the_tap_to_stand_in() {
    for fill in [false, true] {
        // The list opens before the keyboard is back, or after it.
        for late in [A_MOMENT, 5 * A_MOMENT] {
            let case = format!("full screen: {fill}, list after {late:?}");
            let (fixture, _) = window_to_tap(fill);
            fixture.move_cursor(HIGH);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            fixture.tap("Hide");
            fixture.wait(A_WHILE);

            tap_at(&fixture, LOW);
            fixture.leave_field();
            fixture.wait(A_MOMENT);
            fixture.enter_field(1, "normal");
            fixture.wait(late);
            open_popup_at(&fixture, LOW + 20.0, 100.0);
            fixture.wait(A_WHILE);
            // Where the keyboard came by itself, the field is in sight with the list open.
            if fixture.shown() {
                assert_in_sight(&fixture, LOW, &format!("with the list, {case}"));
            }
            fixture.close_popup(1);
            fixture.wait(A_WHILE);
            if fixture.shown() {
                fixture.tap("Hide");
                fixture.wait(A_WHILE);
            }
            fixture.tap("Keyboard");
            fixture.wait(A_WHILE);
            assert_in_sight(&fixture, LOW, &format!("after the list, {case}"));

            fixture.move_cursor(LOW - 8.0);
            fixture.wait(A_WHILE);
            assert_in_sight(&fixture, LOW - 8.0, &format!("with the new cursor, {case}"));
        }
    }
}

/// A terminal says itself what it is.
fn terminal_without_a_cursor_gets_keys_by_itself() {
    for fill in [false, true] {
        let fixture = in_mode(fill);
        enter_field_without_a_cursor(&fixture, 1, "terminal");
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "no keyboard, full screen: {fill}");
        assert_eq!(fixture.rows(), 5);
        assert_eq!(fixture.sent("a"), [text("a")]);
    }
}

/// GTK 4 tells only of the corner of a popup that has the text field, without a size.
fn popup_that_tells_only_its_corner_has_a_text_field() {
    for fill in [false, true] {
        let fixture = in_mode(fill);
        fixture.open_popup(1);
        let global = fixture.compositor();
        global.set_text_input_toplevel(1);
        global.set_text_input_active(true);
        fixture.set_cursor(0.0, 250.0, 0.0);
        fixture.wait(A_WHILE);
        fixture.assert_types_text();
    }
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

/// Firefox leaves the text field for its context menu, and enters it again before or after that is closed, maybe
/// twice. That is no other text field, unless its cursor is in another row.
fn menu_over_a_text_field_does_not_end_hiding() {
    for fill in [false, true] {
        for field_first in [false, true] {
            for again in [false, true] {
                for (moved, back) in [(0.0, false), (60.0, true)] {
                    let fixture = in_mode(fill);
                    fixture.enter_field(1, "normal");
                    fixture.wait(A_WHILE);
                    fixture.tap("Hide");
                    fixture.wait(A_WHILE);
                    let row = fixture.cursor.get();

                    fixture.tap_window(1);
                    fixture.leave_field();
                    fixture.wait(Duration::from_millis(40));
                    fixture.open_popup(1);
                    fixture.wait(A_WHILE);
                    fixture.cursor.set(row + moved);
                    if field_first {
                        fixture.enter_field(1, "normal");
                        fixture.wait(Duration::from_millis(40));
                        fixture.close_popup(1);
                    } else {
                        fixture.close_popup(1);
                        fixture.wait(Duration::from_millis(40));
                        fixture.enter_field(1, "normal");
                    }
                    if again {
                        fixture.wait(Duration::from_millis(20));
                        fixture.leave_field();
                        fixture.wait(Duration::from_millis(20));
                        fixture.enter_field(1, "normal");
                    }
                    fixture.wait(A_WHILE);
                    let case = format!("full screen mode: {fill}, field first: {field_first}, twice: {again}");
                    assert_eq!(fixture.shown(), back, "cursor moved by {moved}, {case}");

                    // A text field that comes later has nothing to do with the menu.
                    fixture.leave_field();
                    fixture.wait(A_MOMENT);
                    fixture.cursor.set(row);
                    fixture.enter_field(1, "normal");
                    fixture.wait(A_WHILE);
                    assert!(fixture.shown(), "no keyboard for the next text field, {case}");
                }
            }
        }
    }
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

/// GTK 4 tells the cursor of a text field with text in it twice: with the press where it was when the text
/// field was in use last, and with the release where the tap was, which can be in another row.
fn tap_on_a_text_field_that_tells_its_cursor_twice_ends_hiding() {
    for (x, y) in [(120.0, 140.0), (60.0, 174.0)] {
        let fixture = put_away();
        fixture.tap_window(1);
        fixture.move_cursor(140.0);
        fixture.wait(Duration::from_millis(60));
        fixture.set_cursor(x, y, 16.0);
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "no keyboard after a tap on a text field, cursor at {x}, {y}");
    }

    // The page is scrolled so slowly that the cursor has moved no more than twice at first.
    let fixture = put_away();
    fixture.tap_window(1);
    for step in 1..=5 {
        fixture.wait(Duration::from_millis(120));
        fixture.move_cursor(140.0 - 5.0 * step as f32);
    }
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the page was scrolled");
}

/// With text-input-v1 there is never no text field in between, but for a moment nothing is known about
/// the cursor of the new one. That is no movement: two of them would count as scrolling.
fn tap_on_a_text_field_without_a_cursor_yet_ends_hiding() {
    let fixture = put_away();
    fixture.tap_window(1);
    fixture.wait(A_MOMENT);
    fixture.set_cursor(0.0, 0.0, 0.0);
    fixture.move_cursor(140.0);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard after a tap on another text field");

    // The same text field again: its cursor is where it was.
    let fixture = put_away();
    fixture.tap_window(1);
    fixture.set_cursor(0.0, 0.0, 0.0);
    fixture.move_cursor(fixture.cursor.get());
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the cursor did not move");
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

/// Qt tells about a text field anew, that of the popup, when the list of a combo box opens. A keyboard
/// that was put away would cover the list.
fn list_of_a_combo_box_does_not_end_hiding() {
    let open_list = |fixture: &Fixture| {
        fixture.leave_field();
        fixture.wait(A_MOMENT);
        fixture.open_popup(1);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "the keyboard comes back over the list");
    };

    // Qt 6.4 still has the text field in use when the combo box is tapped, so the press is one that
    // moves the text cursor, like a tap on a text field.
    let fixture = put_away();
    fixture.tap_window(1);
    fixture.leave_field();
    fixture.open_popup(1);
    fixture.cursor.set(140.0);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the tap on the combo box brings the keyboard up");

    // A tap on a text field in a popup that is open already is one like any other.
    let fixture = put_away();
    fixture.open_popup(1);
    fixture.tap_window(1);
    fixture.move_cursor(140.0);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard for a text field of a popup");

    let fixture = put_away();
    open_list(&fixture);
    fixture.tap("Keyboard");
    assert!(fixture.shown(), "the button does nothing");

    let fixture = put_away();
    open_list(&fixture);
    fixture.close_popup(1);
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the keyboard comes back when the list closes");
    fixture.leave_field();
    fixture.wait(A_MOMENT);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard for the next text field");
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

/// A client may get no narrower than it wants, and is shown in parts then: the one with the text cursor,
/// also when it is the screen that got narrower.
fn text_field_stays_in_sight_when_the_launcher_gets_narrower() {
    let fixture = Fixture::new();
    fixture.full_screen();
    enter_field_in_part(&fixture, 600.0, 30.0);
    fixture.wait(A_WHILE);
    for width in [800.0, 720.0, 480.0, SCREEN.0] {
        fixture.ui.window().set_size(LogicalSize::new(width, SCREEN.1));
        fixture.wait(A_WHILE);
        let cursor = fixture.place(1).0 + 600.0;
        assert!((378.0..width).contains(&cursor), "the cursor is at {cursor} of {width}");
    }
}

/// A window is moved up and to the side only as far as the screen it is on now needs that.
fn floating_window_comes_back_on_a_larger_screen() {
    let fixture = Fixture::new();
    enter_field_in_part(&fixture, 600.0, 300.0);
    fixture.wait(A_WHILE);
    let place = fixture.place(1);
    assert!(place.0 >= 0.0 && place.1 >= 0.0, "moved before: {place:?}");
    fixture.ui.window().set_size(LogicalSize::new(600.0, 480.0));
    fixture.wait(A_WHILE);
    let moved = fixture.place(1);
    assert!(moved.0 < 0.0 && moved.1 < 0.0, "not moved: {moved:?}");
    fixture.ui.window().set_size(LogicalSize::new(SCREEN.0, SCREEN.1));
    fixture.wait(A_WHILE);
    let back = fixture.place(1);
    assert!(back.0 >= 0.0 && back.1 >= 0.0, "still at {back:?}");
}

/// The launcher on a low screen, in full screen mode or not, with the keyboard for a text field in a
/// window of this height. The text cursor is `y` below the top of the window, which has a shadow of
/// its own while it floats.
fn low_screen(fill: bool, height: f32, y: f32) -> Fixture {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
    if fill {
        fixture.full_screen();
    }
    draw(&fixture, height, if fill { 0.0 } else { SHADOW });
    fixture.move_cursor(y);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, y, "before the switch");
    fixture
}

const SHADOW: f32 = 23.0;

/// The client draws the first window in another height, with a shadow or without.
fn draw(fixture: &Fixture, height: f32, shadow: f32) {
    fixture.change(1, |toplevel| {
        (toplevel.height, toplevel.input_height) = (height, height);
        let views = toplevel.views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap();
        let view = WaylandView {
            x: -shadow,
            y: -shadow,
            width: SIZE.0 + 2.0 * shadow,
            height: height + 2.0 * shadow,
            ..Default::default()
        };
        views.set_row_data(0, view);
    });
}

/// The user goes to the other mode, and the client draws in another height and with the shadow it has
/// there. It says nothing about its text cursor. The compositor places that by the corner of the
/// window, which is not that of the shadow, so what it tells may change all the same.
fn switch_mode(fixture: &Fixture, fill: bool, height: f32) {
    fixture.ui.set_fill_mode(fill);
    let shadow = if fill { 0.0 } else { SHADOW };
    let global = fixture.compositor();
    let shift = SHADOW - 2.0 * shadow;
    global.set_text_input_x(global.get_text_input_x() + shift);
    global.set_text_input_y(global.get_text_input_y() + shift);
    draw(fixture, height, shadow);
    fixture.wait(A_WHILE);
}

/// What is this far below the top of the first window's content is neither above the area of the
/// windows nor behind the keyboard, and as high as a text cursor of the tests.
fn assert_in_sight(fixture: &Fixture, y: f32, when: &str) {
    let top = fixture.place(1).1 + y;
    let area = if fixture.ui.get_fill_mode() { 52.0 } else { 0.0 };
    // The first row of keys begins a little above the middle of a key.
    let keys = fixture.position_of("q").y - 20.0;
    assert!(top >= area && top + 16.0 <= keys, "{when}: {y} is at {top}, not between {area} and {keys}");
}

/// Not all clients say where their text cursor is when their window gets another size. The text field
/// may have kept its distance from the top of the window or that from the bottom: both are in sight.
fn text_field_stays_in_sight_when_the_mode_changes() {
    for (fill, before, after, y) in
        [(true, 300.0, 428.0, 264.0), (false, 428.0, 560.0, 392.0), (true, 560.0, 428.0, 380.0)]
    {
        let fixture = low_screen(!fill, before, y);
        switch_mode(&fixture, fill, after);
        let case = format!("full screen mode: {fill}, {before} to {after}");
        assert_in_sight(&fixture, y, &format!("{case}, from the top"));
        assert_in_sight(&fixture, y + after - before, &format!("{case}, from the bottom"));
    }
}

/// Where there is no room for both places, the one the client told about stays in sight. If that is
/// not in the window anymore, it is the other one.
fn text_field_that_moves_far_with_the_mode() {
    let fixture = low_screen(false, 200.0, 100.0);
    switch_mode(&fixture, true, 428.0);
    assert_in_sight(&fixture, 100.0, "from the top");

    let fixture = low_screen(false, 700.0, 560.0);
    switch_mode(&fixture, true, 428.0);
    assert_in_sight(&fixture, 288.0, "from the bottom");
}

/// GTK 3 drops its title bar along with its shadow to fill the area, and does not say that its text field
/// is closer to the top now. A field near the top is not moved out of the area for that.
fn text_field_stays_in_sight_without_the_title_bar_of_its_client() {
    let title_bar = 37.0;
    for y in [68.0, 100.0, 180.0] {
        let fixture = low_screen(false, 247.0, y);
        switch_mode(&fixture, true, 428.0);
        assert_in_sight(&fixture, y - title_bar, &format!("{y} with the title bar"));
        // The launcher does not know whether there was one.
        assert_in_sight(&fixture, y, &format!("{y} without a title bar"));
    }
}

/// What the client says after the switch is all that counts.
fn cursor_told_after_the_mode_changed() {
    let fixture = low_screen(false, 300.0, 264.0);
    switch_mode(&fixture, true, 428.0);
    let unmoved = 52.0;
    assert!(fixture.place(1).1 < unmoved, "not moved up");
    fixture.move_cursor(10.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1).1, unmoved);
    fixture.move_cursor(392.0);
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, 392.0, "told");
}

/// A window that is larger than the area shows the part its text field is in, above the keyboard, and
/// goes back to where it was with the keyboard. A tap on the tab still leads to the other parts.
fn text_field_stays_in_sight_in_a_later_part() {
    // As in `assert_in_sight`, and beside the list. The cursor is `x` from the left.
    let assert_shown = |fixture: &Fixture, x: f32, y: f32, when: &str| {
        assert_in_sight(fixture, y, when);
        let left = fixture.place(1).0 + x;
        assert!((378.0..853.0).contains(&left), "{when}: {x} is at {left}");
    };
    let cut_off = || {
        let fixture = Fixture::new();
        fixture.ui.global::<Launcher>().on_window_name(|title, _| title);
        fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
        fixture.full_screen();
        fixture.change(1, |toplevel| {
            (toplevel.width, toplevel.height) = (875.0, 700.0);
            (toplevel.input_width, toplevel.input_height) = (875.0, 700.0);
            toplevel.title = "Large".into();
        });
        fixture.wait(A_WHILE);
        let tap_tab = |fixture: &Fixture| {
            let tab = fixture.find_as(AccessibleRole::Text, "Large").expect("no tab");
            fixture.click_at(tab);
            fixture.wait(A_WHILE);
        };
        (fixture, tap_tab)
    };
    // The client says where the cursor is along with the text field.
    let enter_field = |fixture: &Fixture, x: f32, y: f32| {
        let global = fixture.compositor();
        global.set_text_input_toplevel(1);
        global.set_text_input_x(x);
        global.set_text_input_y(y);
        global.set_text_input_height(16.0);
        global.set_text_input_active(true);
    };

    // The user goes to the last part, and into a text field there.
    let start = (378.0, 52.0);
    let last = (start.0 - 400.0, start.1 - 272.0);
    for y in [280.0, 450.0, 670.0] {
        let (fixture, tap_tab) = cut_off();
        assert_eq!(fixture.place(1), start);
        for _ in 0..3 {
            tap_tab(&fixture);
        }
        assert_eq!(fixture.place(1), last);
        enter_field(&fixture, 700.0, y);
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "no keyboard");
        assert_shown(&fixture, 700.0, y, "in the last part");
        fixture.tap("Hide");
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), last, "after Hide");
        fixture.tap("Keyboard");
        fixture.wait(A_WHILE);
        assert_shown(&fixture, 700.0, y, "with the keyboard again");
        fixture.leave_field();
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), last, "without the text field");
    }

    // The text field is in another part than the one that is shown.
    let (fixture, tap_tab) = cut_off();
    for _ in 0..3 {
        tap_tab(&fixture);
    }
    enter_field(&fixture, 20.0, 30.0);
    fixture.wait(A_WHILE);
    assert_shown(&fixture, 20.0, 30.0, "in the first part");
    // The user looks at another part, also without the keyboard, and types on.
    tap_tab(&fixture);
    assert_eq!(fixture.place(1).0, last.0);
    fixture.tap("Hide");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1).0, last.0);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    fixture.set_cursor(28.0, 30.0, 16.0);
    fixture.wait(A_WHILE);
    assert_shown(&fixture, 28.0, 30.0, "after a letter");
}

/// The first window on a low screen in full screen mode. It does not get as small as the area, which
/// shows one of four parts of it, the first one to begin with.
fn window_in_parts() -> Fixture {
    let fixture = Fixture::new();
    fixture.ui.global::<Launcher>().on_window_name(|title, _| title);
    fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
    fixture.full_screen();
    fixture.change(1, |toplevel| toplevel.title = "Large".into());
    draw_large(&fixture, 700.0);
    fixture.wait(A_WHILE);
    fixture
}

/// The client draws the first window wider than the area of a low screen, and in this height.
fn draw_large(fixture: &Fixture, height: f32) {
    fixture.change(1, |toplevel| {
        (toplevel.width, toplevel.height) = (875.0, height);
        (toplevel.input_width, toplevel.input_height) = (875.0, height);
    });
}

fn go_to_the_last_part(fixture: &Fixture) {
    for _ in 0..3 {
        fixture.click_at(fixture.find_as(AccessibleRole::Text, "Large").expect("no tab"));
        fixture.wait(A_WHILE);
    }
}

/// The text cursor is as far from the left and the top of the window, and to be seen.
fn assert_part_shown(fixture: &Fixture, x: f32, y: f32) {
    assert_in_sight(fixture, y, "from the top");
    let left = fixture.place(1).0 + x;
    assert!((378.0..853.0).contains(&left), "{x} is at {left}");
}

/// The client says where the cursor is along with the text field, or the part with the place before
/// would be shown first.
fn enter_field_in_part(fixture: &Fixture, x: f32, y: f32) {
    let global = fixture.compositor();
    global.set_text_input_toplevel(1);
    global.set_text_input_active(true);
    fixture.set_cursor(x, y, 16.0);
}

/// One that is open before the keyboard is there holds the window, but only until then.
fn popup_does_not_keep_the_part_with_the_text_field_away() {
    let fixture = window_in_parts();
    fixture.open_popup(1);
    enter_field_in_part(&fixture, 700.0, 30.0);
    fixture.wait(A_WHILE);
    assert_part_shown(&fixture, 700.0, 30.0);
}

fn full_screen_mode_begins_with_the_part_with_the_text_field() {
    for maximized in [false, true] {
        let fixture = Fixture::new();
        fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
        fixture.change(1, |toplevel| toplevel.maximized = maximized);
        draw_large(&fixture, 400.0);
        enter_field_in_part(&fixture, 700.0, 30.0);
        fixture.wait(A_WHILE);
        fixture.full_screen();
        assert_part_shown(&fixture, 700.0, 30.0);
    }
}

/// While the mode changes, the window still has the size it floated with.
fn full_screen_mode_does_not_remember_a_part_of_the_floating_window() {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
    enter_field_in_part(&fixture, 20.0, 600.0);
    fixture.wait(A_WHILE);
    fixture.ui.set_fill_mode(true);
    fixture.settle();
    fixture.set_cursor(20.0, 601.0, 16.0);
    draw(&fixture, 428.0, 0.0);
    fixture.set_cursor(20.0, 30.0, 16.0);
    fixture.leave_field();
    fixture.wait(A_WHILE);
    draw(&fixture, 900.0, 0.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1).1, 52.0);
}

/// The last part begins 272 pixels below the top.
fn text_cursor_on_the_edge_of_a_part_is_shown_whole() {
    let fixture = window_in_parts();
    go_to_the_last_part(&fixture);
    enter_field_in_part(&fixture, 700.0, 266.0);
    fixture.wait(A_WHILE);
    assert_part_shown(&fixture, 700.0, 266.0);
}

fn text_field_stays_in_sight_when_the_client_makes_its_window_higher() {
    let fixture = window_in_parts();
    go_to_the_last_part(&fixture);
    enter_field_in_part(&fixture, 700.0, 290.0);
    fixture.wait(A_WHILE);
    assert_part_shown(&fixture, 700.0, 290.0);
    draw_large(&fixture, 850.0);
    fixture.wait(A_WHILE);
    assert_part_shown(&fixture, 700.0, 290.0);
}

/// With text-input-v1 the cursor is told after the text field. The input method keeps the keyboard away.
fn cursor_told_late_shows_its_part() {
    let fixture = window_in_parts();
    fixture.compositor().set_input_method_connected(true);
    fixture.go_to(1, Some("normal"));
    fixture.set_cursor(0.0, 0.0, 0.0);
    fixture.wait(A_MOMENT);
    go_to_the_last_part(&fixture);
    assert!(fixture.place(1).0 < 378.0, "the first part");
    fixture.set_cursor(0.0, 30.0, 16.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1).0, 378.0);
}

/// The compositor puts it where there is room with the window where it is.
fn menu_does_not_move_a_filling_window() {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
    fixture.full_screen();
    draw(&fixture, 428.0, 0.0);
    fixture.go_to(1, Some("normal"));
    fixture.move_cursor(410.0);
    fixture.wait(A_WHILE);
    let place = fixture.place(1);
    assert!(place.1 < 0.0, "not moved up: {place:?}");
    open_popup_at(&fixture, -place.1, 470.0);
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place);
}

/// The keyboard comes after the top edge was dragged, and before it is let go.
fn window_resized_beyond_the_top_is_back_after_the_keyboard() {
    let fixture = Fixture::new();
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 1));
    draw(&fixture, 1000.0, 0.0);
    fixture.wait(A_WHILE);
    assert!(fixture.place(1).1 < 0.0);
    fixture.go_to(1, Some("normal"));
    fixture.move_cursor(950.0);
    fixture.wait(A_WHILE);
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, 950.0, "after the resize");
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert!(fixture.place(1).1 >= 0.0, "above the screen: {:?}", fixture.place(1));
}

/// A screen that is narrower than the windows of the tests.
const NARROW: (f32, f32) = (480.0, 800.0);

/// The launcher on such a screen with a text field in its first window, which floats, and that
/// window's place before there was one. The text cursor is `x` from the left of the window.
fn narrow_screen(x: f32) -> (Fixture, (f32, f32)) {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(NARROW.0, NARROW.1));
    fixture.settle();
    let place = fixture.place(1);
    enter_field_at(&fixture, x);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard");
    (fixture, place)
}

/// A text field in the first window, with the cursor `x` from the left and near the top.
fn enter_field_at(fixture: &Fixture, x: f32) {
    let global = fixture.compositor();
    global.set_text_input_toplevel(1);
    global.set_text_input_x(x);
    global.set_text_input_y(100.0);
    global.set_text_input_height(16.0);
    global.set_text_input_active(true);
    fixture.settle();
}

/// What is `x` from the left of the first window is on the screen, with some room on both sides.
fn assert_on_screen(fixture: &Fixture, x: f32, when: &str) {
    let at = fixture.place(1).0 + x;
    assert!((24.0..=NARROW.0 - 24.0).contains(&at), "{when}: {x} is at {at}");
}

/// A floating window that is wider than the screen is moved to the side for its text cursor, and
/// goes back when it is not typed into anymore.
fn floating_window_shows_its_cursor_on_a_narrow_screen() {
    let (fixture, place) = narrow_screen(600.0);
    assert!(place.0 + 600.0 > NARROW.0, "in sight to begin with: {place:?}");
    assert_on_screen(&fixture, 600.0, "in a text field");
    assert_eq!(fixture.place(1).1, place.1, "moved up or down");

    // It stays where it is while the cursor stays in sight.
    let moved = fixture.place(1);
    fixture.set_cursor(640.0, 100.0, 16.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), moved, "for a cursor that was in sight");
    fixture.set_cursor(690.0, 100.0, 16.0);
    fixture.wait(A_WHILE);
    assert_on_screen(&fixture, 690.0, "further to the right");
    // Back to where the user had it, when that shows the cursor.
    fixture.set_cursor(30.0, 100.0, 16.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place, "for a cursor at the left");
    fixture.set_cursor(600.0, 100.0, 16.0);
    fixture.wait(A_WHILE);

    fixture.tap("Hide");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place, "after Hide");
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert_on_screen(&fixture, 600.0, "with the keyboard again");
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place, "without the text field");
}

/// A window is not moved further than to what it has, whatever its client says about the cursor, and
/// not at all for a cursor that is close to a side of the screen the window does not reach beyond.
fn floating_window_is_not_moved_sideways_for_nothing() {
    let (fixture, place) = narrow_screen(100_000.0);
    assert_on_screen(&fixture, SIZE.0 - 30.0, "a cursor outside of the window");
    assert!(fixture.place(1).0 + SIZE.0 > 0.0, "the window is gone: {:?}", fixture.place(1));
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place);

    // On a wide screen, a text field at the left end of a window at the left edge, and one at the
    // right end of a window that ends at the right edge.
    for (x, cursor) in [(0.0, 2.0), (SCREEN.0 - SIZE.0, SIZE.0 - 2.0)] {
        let fixture = Fixture::new();
        fixture.change(1, |toplevel| toplevel.server_decorated = true);
        fixture.wait(A_WHILE);
        drag_window(&fixture, x - fixture.place(1).0);
        let place = fixture.place(1);
        assert_eq!(place.0, x, "not dragged there");
        enter_field_at(&fixture, cursor);
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "no keyboard");
        assert_eq!(fixture.place(1), place, "cursor {cursor} in a window at {x}");
    }
}

/// Drags the first window by its title bar, this much to the side.
fn drag_window(fixture: &Fixture, by: f32) {
    let (x, y) = fixture.place(1);
    // A part of the title bar that is on the screen.
    let start = LogicalPosition::new(x.max(0.0) + 10.0, y - 24.0);
    let end = LogicalPosition::new(start.x + by, start.y);
    let button = PointerEventButton::Left;
    fixture.send(WindowEvent::PointerMoved { position: start });
    fixture.send(WindowEvent::PointerPressed { position: start, button });
    fixture.send(WindowEvent::PointerMoved { position: end });
    fixture.send(WindowEvent::PointerReleased { position: end, button });
    fixture.wait(A_WHILE);
    fixture.take();
}

/// Where the user drags a window that was moved for its cursor is where it stays.
fn window_dragged_while_moved_sideways_stays_there() {
    let (fixture, _) = narrow_screen(600.0);
    fixture.change(1, |toplevel| toplevel.server_decorated = true);
    fixture.wait(A_WHILE);
    let moved = fixture.place(1);
    drag_window(&fixture, 30.0);
    assert_eq!(fixture.place(1), (moved.0 + 30.0, moved.1));
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), (moved.0 + 30.0, moved.1), "after the text field");
}

/// A menu was put where there was room for it with the window where it was: that stays until the menu
/// is closed. A menu that would leave the screen to a side when the window goes back is closed.
fn window_moved_sideways_stays_while_it_has_a_menu() {
    let (fixture, place) = narrow_screen(600.0);
    let moved = fixture.place(1);
    // In sight where the window is now, and beyond the right edge without the move.
    let open_menu = |fixture: &Fixture| {
        fixture.open_popup(1);
        let views = fixture.views(1);
        let mut menu = views.row_data(1).unwrap();
        menu.x = 500.0;
        views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().set_row_data(1, menu);
        fixture.settle();
    };
    open_menu(&fixture);
    fixture.leave_field();
    fixture.take();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), moved, "the window moved under the finger");
    assert_eq!(fixture.take(), [], "the menu was closed");
    fixture.close_popup(1);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place, "after the menu");

    // The button that calls the keyboard up again moves the window back, which closes a menu that
    // would be left beyond the screen.
    let (fixture, place) = narrow_screen(600.0);
    open_menu(&fixture);
    fixture.leave_field();
    fixture.wait(A_WHILE);
    // The first release is for a finger that may count as down still.
    assert_eq!(fixture.tap("Keyboard"), [PointerButton(false), PointerButton(true), PointerButton(false)]);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1).0, place.0, "with the keyboard for keys");
}

/// In full screen mode a narrow screen leaves too little beside the list for a client to show its text
/// fields in. It is asked to be wider, and its window is shown in parts.
fn full_screen_window_on_a_narrow_screen_shows_its_cursor() {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(NARROW.0, NARROW.1));
    fixture.take();
    fixture.ui.set_fill_mode(true);
    fixture.wait(A_WHILE);
    let (width, height) = fixture.size_asked_for(1).expect("no size was asked for");
    assert_eq!(width, 340.0);
    // The client cuts off what it draws to what it is asked for.
    fixture.change(1, |toplevel| {
        (toplevel.width, toplevel.height) = (width, height);
        (toplevel.input_width, toplevel.input_height) = (width, height);
    });
    enter_field_at(&fixture, 300.0);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard");
    let at = fixture.place(1).0 + 300.0;
    assert!((378.0..480.0).contains(&at), "300 is at {at}");
}

/// The launcher with a window that floats or fills the area, and where that window is.
fn window_to_move_up(fill: bool) -> (Fixture, (f32, f32)) {
    let fixture = Fixture::new();
    if fill {
        // So low that the window is not made as low as what the keyboard leaves.
        fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
        fixture.full_screen();
    }
    let place = fixture.place(1);
    (fixture, place)
}

/// Where the text cursor is behind the keyboard.
fn low_cursor(fill: bool) -> f32 {
    if fill {
        300.0
    } else {
        650.0
    }
}

/// A menu takes the keyboard from the text field. It was put where there was room for it, and must
/// not move away with its window under the finger, whether that floats or fills the area.
fn window_stays_while_it_has_a_menu() {
    for fill in [false, true] {
        let (fixture, place) = window_to_move_up(fill);
        fixture.move_cursor(low_cursor(fill));
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        let lifted = fixture.place(1);
        assert!(lifted.1 < place.1, "not moved up: {lifted:?}");

        fixture.open_popup(1);
        fixture.leave_field();
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "the keyboard is still there");
        assert_eq!(fixture.place(1), lifted, "full screen mode: {fill}");

        fixture.close_popup(1);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "full screen mode: {fill}");
    }
}

/// GTK 4 gives up its text field when a dropdown is pressed, and opens the list when the finger is lifted,
/// a moment later. The window must not move back in between, or the list opens away from where the
/// finger was.
fn window_stays_for_a_popup_that_follows_its_text_field() {
    for fill in [false, true] {
        // How long a finger is on the window after the text field went, without one for a mouse. The first
        // is shorter than the keyboard takes to go, which then goes right after the lift.
        for press in [None, Some(220), Some(400)] {
            for delay in [16, 100] {
                let case = format!("full screen mode: {fill}, press: {press:?} ms, popup after {delay} ms");
                let (fixture, place) = window_to_move_up(fill);
                fixture.move_cursor(low_cursor(fill));
                fixture.enter_field(1, "normal");
                fixture.wait(A_WHILE);
                let lifted = fixture.place(1);
                assert!(lifted.1 < place.1, "not moved up: {lifted:?}");

                if press.is_some() {
                    fixture.down_at(1, lifted.0 + 10.0, lifted.1 + 300.0);
                }
                fixture.leave_field();
                if let Some(press) = press {
                    fixture.wait(Duration::from_millis(press));
                    fixture.up(1);
                }
                // up() has let 20 ms go by already.
                mock_elapsed_time(Duration::from_millis(if press.is_some() { delay.max(20) - 20 } else { delay }));
                fixture.settle();
                assert_eq!(fixture.place(1), lifted, "before the popup, {case}");
                fixture.open_popup(1);
                fixture.wait(A_WHILE);
                assert!(!fixture.shown(), "the keyboard is still there, {case}");
                assert_eq!(fixture.place(1), lifted, "with the popup, {case}");
            }
        }
    }
}

/// Without a popup the window goes back and the keyboard goes, a moment after the finger that is on the
/// window is lifted. Hide does not wait.
fn window_goes_back_when_no_popup_follows_the_text_field() {
    for fill in [false, true] {
        for finger in [false, true] {
            let case = format!("full screen mode: {fill}, finger: {finger}");
            let (fixture, place) = window_to_move_up(fill);
            fixture.move_cursor(low_cursor(fill));
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            if finger {
                let lifted = fixture.place(1);
                fixture.down_at(1, lifted.0 + 10.0, lifted.1 + 300.0);
                fixture.leave_field();
                fixture.wait(A_WHILE);
                assert_eq!(fixture.place(1), lifted, "under the finger, {case}");
                fixture.up(1);
            } else {
                fixture.leave_field();
            }
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "the keyboard is still there, {case}");
            assert_eq!(fixture.place(1), place, "{case}");
        }

        let (fixture, place) = window_to_move_up(fill);
        fixture.move_cursor(low_cursor(fill));
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        fixture.leave_field();
        // A finger that was just on the window does not make Hide wait.
        let lifted = fixture.place(1);
        fixture.down_at(1, lifted.0 + 10.0, lifted.1 + 300.0);
        fixture.up(1);
        fixture.tap("Hide");
        assert!(!fixture.shown(), "the keyboard is still there after Hide, full screen mode: {fill}");
        assert_eq!(fixture.place(1), place, "after Hide, full screen mode: {fill}");
    }
}

/// The window waits after a lifted finger only while the keyboard goes. It moves up for one that comes, and
/// follows a screen that gets lower, with the keyboard and without, at once.
fn window_does_not_wait_after_a_finger_unless_the_keyboard_goes() {
    for fill in [false, true] {
        // The text field is pressed, and the keyboard comes right after the lift.
        let (fixture, place) = window_to_move_up(fill);
        fixture.down_at(1, place.0 + 10.0, place.1 + 300.0);
        fixture.move_cursor(low_cursor(fill));
        fixture.enter_field(1, "normal");
        fixture.wait(Duration::from_millis(200));
        fixture.up(1);
        fixture.wait(Duration::from_millis(60));
        assert!(fixture.shown(), "no keyboard, full screen mode: {fill}");
        assert!(fixture.place(1).1 < place.1, "not moved up at once, full screen mode: {fill}");
    }

    for keyboard in [false, true] {
        let fixture = in_mode(true);
        if keyboard {
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
        }
        assert_eq!(fixture.shown(), keyboard);
        let place = fixture.place(1);
        fixture.down_at(1, place.0 + 10.0, place.1 + 10.0);
        fixture.up(1);
        fixture.take();
        fixture.ui.window().set_size(LogicalSize::new(SCREEN.0, SCREEN.1 - 150.0));
        let calls = fixture.take();
        assert!(calls.iter().any(|call| matches!(call, Resize(1, ..))), "keyboard: {keyboard}, {calls:?}");
    }
}

/// A popup need not take the keyboard from the text field: the field can be in it, or it lists
/// completions. The window moves up as it does without one.
fn window_with_a_popup_shows_its_cursor() {
    for fill in [false, true] {
        let (fixture, place) = window_to_move_up(fill);
        fixture.move_cursor(low_cursor(fill));
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        let lifted = fixture.place(1);
        assert!(lifted.1 < place.1, "not moved up: {lifted:?}");

        // The text field is in the popup.
        let (fixture, place) = window_to_move_up(fill);
        fixture.open_popup(1);
        fixture.move_cursor(low_cursor(fill));
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), lifted, "field in a popup, full screen mode: {fill}");
        fixture.leave_field();
        fixture.close_popup(1);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "after the popup, full screen mode: {fill}");

        // The cursor moves down while the popup is open.
        let (fixture, place) = window_to_move_up(fill);
        fixture.move_cursor(20.0);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "moved up for nothing, full screen mode: {fill}");
        fixture.open_popup(1);
        fixture.move_cursor(low_cursor(fill));
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), lifted, "cursor that moves, full screen mode: {fill}");
    }
}

/// Then no menu has taken it, and what is open does not keep the window where it is.
fn window_with_a_popup_goes_back_without_the_keyboard() {
    for fill in [false, true] {
        for other_window in [false, true] {
            let (fixture, place) = window_to_move_up(fill);
            fixture.move_cursor(low_cursor(fill));
            fixture.enter_field(1, "normal");
            fixture.open_popup(1);
            fixture.wait(A_WHILE);
            assert!(fixture.place(1).1 < place.1, "not moved up");
            if other_window {
                fixture.go_to(2, None);
            } else {
                fixture.tap("Hide");
            }
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "the keyboard is still there");
            assert_eq!(fixture.place(1), place, "full screen mode: {fill}, other window: {other_window}");
        }
    }
}

/// What was called about buttons, and the pointer leaving.
fn of_the_pointer(calls: Vec<Call>) -> Vec<Call> {
    calls.into_iter().filter(|call| matches!(call, PointerButton(_) | PointerLeft)).collect()
}

/// A window goes back when it is not typed into anymore, and with it goes a popup, which is closed if it leaves the
/// screen. That takes a release of the button, and must not end the press of a finger that is on a client.
fn popup_that_leaves_the_screen_does_not_end_a_press() {
    for (other_window, fill) in [(true, false), (false, true)] {
        let case = format!("other window: {other_window}");
        let (fixture, finger) = if other_window {
            // The first window is moved up for its text field, with a popup below that. The finger is
            // pressed on the second one, which is activated.
            let fixture = Fixture::new();
            fixture.move_cursor(650.0);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            open_popup_at(&fixture, 650.0, 100.0);
            let (x, y) = fixture.place(2);
            (fixture, LogicalPosition::new(x + 5.0, y + 300.0))
        } else {
            // On a low screen the window gets the place of the tabs, over which the popup reaches. The press takes
            // the focus from the text field.
            let fixture = called_up(fill);
            fixture.move_cursor(20.0);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            open_popup_at(&fixture, -20.0, 60.0);
            let (x, y) = fixture.place(1);
            (fixture, LogicalPosition::new(x + 200.0, y + 80.0))
        };
        fixture.wait(A_WHILE);
        let place = fixture.place(1);
        let calls = fixture.calls.clone();
        fixture.compositor().on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
        fixture.take();

        fixture.touch(0, TouchPhase::Started, finger);
        if other_window {
            fixture.go_to(2, None);
        } else {
            fixture.leave_field();
        }
        fixture.wait(A_WHILE);
        // The one with the finger on it waits until that is lifted.
        assert_eq!(fixture.place(1) != place, other_window, "{:?}, {case}", fixture.place(1));
        assert_eq!(of_the_pointer(fixture.take()), [PointerButton(true)], "with the finger down, {case}");

        // The popup of a window that is not active is not the compositor's to close.
        fixture.touch(0, TouchPhase::Ended, finger);
        let calls = of_the_pointer(fixture.take());
        assert_eq!(calls[0], PointerButton(false), "{case}");
        let closed = [PointerButton(true), PointerButton(false)];
        assert_eq!(calls.ends_with(&closed), !other_window, "{calls:?}, {case}");
        // The pointer leaves the client once no second tap can follow.
        fixture.wait(A_WHILE);
        assert_ne!(fixture.place(1), place, "the window did not move, {case}");
        assert_eq!(of_the_pointer(fixture.take()), [PointerLeft], "{case}");
    }
}

/// The window with the finger closes. A menu of another one that has left the screen does not wait for that finger.
fn menu_does_not_wait_for_a_finger_on_a_window_that_closed() {
    let fixture = called_up(true);
    let (x, y) = fixture.place(1);
    fixture.touch(0, TouchPhase::Started, LogicalPosition::new(x + 200.0, y + 80.0));
    fixture.toplevels.remove(1);
    fixture.go_to(2, None);
    fixture.wait(A_WHILE);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    fixture.move_cursor(20.0);
    fixture.enter_field(2, "normal");
    fixture.wait(A_WHILE);
    let popup = WaylandView { y: -20.0, width: 200.0, height: 60.0, popup: true, ..Default::default() };
    fixture.views(2).as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().push(popup);
    fixture.wait(A_WHILE);
    fixture.take();
    let place = fixture.place(2);
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_ne!(fixture.place(2), place, "the window did not move");
    assert_eq!(of_the_pointer(fixture.take()).last(), Some(&PointerButton(false)), "the menu is still open");
}

/// The keyboard is put away while the last tap was one that opened a menu, and the window goes back to the bottom.
/// The finger was lifted long ago: the menu is closed when it would leave the screen.
fn menu_opened_with_a_tap_is_closed_with_the_keyboard() {
    let fixture = Fixture::new();
    fixture.change(1, |toplevel| {
        (toplevel.width, toplevel.height) = (300.0, 200.0);
        (toplevel.input_width, toplevel.input_height) = (300.0, 200.0);
    });
    let (x, y) = fixture.place(1);
    let position = LogicalPosition::new(x + 10.0, y + 10.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    fixture.change(1, |toplevel| toplevel.moving = true);
    let position = LogicalPosition::new(position.x, position.y + 640.0 - y);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    fixture.change(1, |toplevel| toplevel.moving = false);
    let place = fixture.place(1);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    let lifted = fixture.place(1);
    assert!(lifted.1 < place.1 - 200.0, "{place:?}, {lifted:?}");
    // With a finger.
    let position = LogicalPosition::new(lifted.0 + 10.0, lifted.1 + 10.0);
    fixture.touch(0, TouchPhase::Started, position);
    fixture.touch(0, TouchPhase::Ended, position);
    open_popup_at(&fixture, 50.0, 140.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), lifted, "moved for the menu");
    fixture.take();
    let closed = fixture.tap("Hide");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place, "not back");
    assert!(closed.ends_with(&[PointerButton(true), PointerButton(false)]), "{closed:?}");
}

/// Another popup of the first window, this far below its top, which can reach beyond the window.
fn open_popup_at(fixture: &Fixture, y: f32, height: f32) {
    let popup = WaylandView { y, width: 200.0, height, popup: true, ..Default::default() };
    fixture.views(1).as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().push(popup);
    fixture.change(1, |toplevel| {
        let bottom = (toplevel.input_y + toplevel.input_height).max(y + height);
        toplevel.input_y = toplevel.input_y.min(y);
        toplevel.input_height = bottom - toplevel.input_y;
    });
}

/// The client tells of an entry of a list in place of a text cursor, as Qt does: all of its width.
fn mark_entry(fixture: &Fixture, y: f32) {
    fixture.compositor().set_text_input_width(145.0);
    fixture.move_cursor(y);
}

/// Qt tells about a text field, that of the popup, when the list of a combo box opens. The keyboard goes, or
/// does not come, as it would cover the list, and the window stays where it is under the finger.
fn list_of_a_combo_box_is_not_behind_the_keyboard() {
    for fill in [false, true] {
        let case = format!("full screen mode: {fill}");
        let (fixture, place) = window_to_move_up(fill);
        fixture.move_cursor(low_cursor(fill));
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        let lifted = fixture.place(1);
        assert!(lifted.1 < place.1, "not moved up: {lifted:?}");
        fixture.click_at(LogicalPosition::new(lifted.0 + 10.0, lifted.1 + low_cursor(fill)));
        open_popup_at(&fixture, low_cursor(fill) + 40.0, 100.0);
        mark_entry(&fixture, low_cursor(fill) + 40.0);
        assert_eq!(fixture.place(1), lifted, "right away, {case}");
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "the keyboard covers the list, {case}");
        assert_eq!(fixture.place(1), lifted, "{case}");
        // The same without a text field before.
        let (fixture, place) = window_to_move_up(fill);
        open_popup_at(&fixture, 200.0, 100.0);
        fixture.enter_field(1, "normal");
        mark_entry(&fixture, 200.0);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "the keyboard comes over the list, {case}");
        assert_eq!(fixture.place(1), place, "{case}");
    }
}

/// The list of a combo box with a text field closes, and the client tells of that text field again.
fn close_list(fixture: &Fixture, cursor: f32) {
    fixture.close_popup(1);
    fixture.compositor().set_text_input_width(0.0);
    fixture.move_cursor(cursor);
}

/// The text field stays in use while the list of its combo box is open, and is none anew after that: a
/// keyboard that was put away stays away, and one that was there comes back.
fn list_that_closes_does_not_end_hiding() {
    for fill in [false, true] {
        // Whether Qt tells about a text field anew when the list opens.
        for anew in [false, true] {
            // Whether an entry is tapped to close the list.
            for tapped in [false, true] {
                let case = format!("full screen mode: {fill}, anew: {anew}, tapped: {tapped}");
                let (fixture, _) = window_to_move_up(fill);
                fixture.move_cursor(20.0);
                fixture.enter_field(1, "normal");
                fixture.wait(A_WHILE);
                fixture.tap("Hide");
                fixture.wait(A_WHILE);
                fixture.tap_window(1);
                if anew {
                    fixture.leave_field();
                    fixture.wait(A_MOMENT);
                }
                open_popup_at(&fixture, 100.0, 100.0);
                if anew {
                    fixture.enter_field(1, "normal");
                }
                mark_entry(&fixture, 100.0);
                fixture.wait(A_WHILE);
                assert!(!fixture.shown(), "the keyboard comes over the list, {case}");
                if tapped {
                    // The other entry is marked first.
                    fixture.tap_window(1);
                    mark_entry(&fixture, 120.0);
                    fixture.wait(A_WHILE);
                    assert!(!fixture.shown(), "the keyboard comes for an entry, {case}");
                    fixture.tap_window(1);
                }
                close_list(&fixture, 20.0);
                fixture.wait(A_WHILE);
                assert!(!fixture.shown(), "the keyboard comes when the list closes, {case}");

                // A tap on another text field still brings it, also one that closes a list.
                open_popup_at(&fixture, 100.0, 100.0);
                mark_entry(&fixture, 100.0);
                fixture.wait(A_WHILE);
                fixture.tap_window(1);
                close_list(&fixture, 60.0);
                fixture.wait(A_WHILE);
                assert!(fixture.shown(), "no keyboard for another text field, {case}");
            }
        }

        let (fixture, _) = window_to_move_up(fill);
        let open_list = || {
            fixture.tap_window(1);
            open_popup_at(&fixture, 100.0, 100.0);
            mark_entry(&fixture, 100.0);
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "the keyboard covers the list, full screen mode: {fill}");
        };
        fixture.move_cursor(20.0);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        open_list();
        close_list(&fixture, 20.0);
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "gone after the list, full screen mode: {fill}");

        // Called up over the list and put away there.
        open_list();
        fixture.tap("Keyboard");
        assert!(fixture.shown(), "the button does nothing over a list, full screen mode: {fill}");
        fixture.assert_sends_keys();
        fixture.tap("Hide");
        close_list(&fixture, 20.0);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "back after it was put away over a list, full screen mode: {fill}");
    }
}

/// The keyboard was called up for keys before the window had a text field. It neither covers a list or a menu
/// that opens then, nor stays away after that.
fn popup_is_seen_with_a_keyboard_that_was_called_up() {
    for fill in [false, true] {
        for menu in [false, true] {
            let case = format!("full screen mode: {fill}, menu: {menu}");
            let fixture = called_up(fill);
            fixture.move_cursor(20.0);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "no keyboard, {case}");
            let place = fixture.place(1);
            let y = top_of_keys(&fixture) - place.1 - 50.0;
            fixture.tap_window(1);
            // In full screen mode it ends below the upper end of the keys also without the tabs above it.
            open_popup_at(&fixture, y, if fill { 200.0 } else { 100.0 });
            if menu {
                fixture.leave_field();
            } else {
                mark_entry(&fixture, y);
            }
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "the keyboard covers the popup, {case}");
            // On a low screen the window takes the place of the tabs when it gets keys.
            if !(fill && menu) {
                assert_eq!(fixture.place(1), place, "moved under the finger, {case}");
            }
            if menu {
                fixture.close_popup(1);
                fixture.wait(A_WHILE);
                fixture.assert_sends_keys();
            } else {
                close_list(&fixture, 20.0);
                fixture.wait(A_WHILE);
                fixture.assert_types_text();
            }
        }
    }
}

/// A window that is typed into with keys, with what was asked of the button for that.
fn called_up(fill: bool) -> Fixture {
    let (fixture, _) = window_to_move_up(fill);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard");
    fixture
}

/// The y of the upper end of the keys, which `Keyboard` has at the bottom with five rows of them. They are
/// lower on a low screen.
fn top_of_keys(fixture: &Fixture) -> f32 {
    let height = fixture.ui.window().size().height as f32;
    height - if height < 480.0 { 236.0 } else { 276.0 }
}

/// A window that fills the area by request of its client is beside the keys for scrolling and right clicks,
/// which are above the keyboard on a low screen. Above them there would be room for its title bar only.
fn filling_window_is_beside_the_touch_keys() {
    for maximized in [false, true] {
        let fixture = Fixture::new();
        fixture.ui.window().set_size(LogicalSize::new(640.0, 360.0));
        fixture.change(1, |toplevel| {
            toplevel.server_decorated = true;
            (toplevel.maximized, toplevel.fullscreen) = (maximized, !maximized);
        });
        fixture.wait(A_WHILE);
        fixture.take();
        fixture.click_at(fixture.position_of("Keyboard"));
        fixture.wait(A_WHILE);
        let asked = fixture.size_asked_for(1);
        let (left, top) = fixture.place(1);
        // As wide as the screen beside the list, and as high as the keys leave below the title bar.
        let room = (640.0 - left, top_of_keys(&fixture) - top);
        assert_eq!(asked, Some(room), "maximized: {maximized}");
        fixture.tap_window(1);
    }
}

/// On a low screen some lines of a window are in sight above the keyboard that sends keys, below its title bar,
/// be it called up or there for a terminal. The window cannot get lower than 200px, like that of weston-terminal.
fn window_is_in_sight_on_a_low_screen() {
    for (mode, least) in [("full screen", 120.0), ("maximized", 48.0), ("floating", 48.0)] {
        for terminal in [false, true] {
            let fixture = Fixture::new();
            fixture.ui.window().set_size(LogicalSize::new(640.0, 360.0));
            fixture.wait(A_WHILE);
            if mode == "full screen" {
                fixture.full_screen();
            }
            fixture.change(1, |toplevel| {
                toplevel.server_decorated = true;
                toplevel.maximized = mode == "maximized";
            });
            draw(&fixture, 200.0, 0.0);
            fixture.wait(A_WHILE);
            if terminal {
                fixture.move_cursor(180.0);
                fixture.enter_field(1, "terminal");
            } else {
                fixture.tap("Keyboard");
            }
            fixture.wait(A_WHILE);
            assert_eq!(fixture.rows(), 5);

            let case = format!("{mode}, terminal: {terminal}");
            let top = fixture.place(1).1;
            // The keys for scrolling and right clicks would be over a window that floats.
            let scroll = fixture.find("Scroll").filter(|_| mode != "full screen").map(|key| key.y - 24.0);
            // Not top_of_keys(), which only knows how high the keyboard is to be.
            let first = fixture.item(AccessibleRole::Button, "Esc").unwrap();
            let keys = fixture.position_of("Esc").y - first.geometry().size.height / 2.0 - 6.0;
            let bottom = scroll.unwrap_or(keys);
            let seen = bottom - top.max(0.0);
            assert!(seen >= least, "{case}: {seen} from {top}");
            if terminal {
                assert!(top + 180.0 >= 0.0 && top + 196.0 <= bottom, "{case}: the cursor is at {}", top + 180.0);
            }
            // Nothing is lost for good.
            fixture.tap("Hide");
            fixture.wait(A_WHILE);
            assert!(fixture.find("Scroll").is_some(), "{case}: no key for scrolling after Hide");
        }
    }
}

/// The rows of keys on a page of the keyboard: every key there is, by its label.
type Page = Vec<Vec<&'static str>>;

fn page(rows: &[&'static str]) -> Page {
    rows.iter().map(|row| row.split(' ').collect()).collect()
}

/// Only a screen that is lower than 480px has lower rows of keys, and every key of every page is as high as
/// its row: a layout gives keys without a height of their own what is left, which can be a pixel or three off.
fn rows_are_lower_on_a_low_screen_only() {
    let sends = "Esc Tab Ctrl ← ↓ ↑ →";
    let letters = ["q w e r t y u i o p", "a s d f g h j k l", "Shift z x c v b n m Backspace"];
    let capitals = ["Q W E R T Y U I O P", "A S D F G H J K L", "Shift Z X C V B N M Backspace"];
    let symbols = ["1 2 3 4 5 6 7 8 9 0", "@ # $ % & * - _ + =", "More / ! ? : ; ' \" Backspace"];
    let last = ["?123 Hide Edit , Space . Return", "abc Hide Edit , Space . Return"];
    let last_sending = ["?123 Hide , Space . Return", "abc Hide , Space . Return"];
    let mut edit = page(&["Undo", "Home ↑ End", "← ↓ →", "abc Hide Tab Backspace"]);
    edit[0] = vec!["Undo", "Select all", "Cut", "Copy", "Paste"];
    let more = |first: &[&'static str], rows: [&'static str; 3], last| page(&[first, &rows, &[last]].concat());
    // The purpose of the text field, and what is tapped from there on with the page that is there then.
    let pages: [(&str, Vec<(&str, Page)>); 3] = [
        (
            "normal",
            vec![
                ("", more(&[], letters, last[0])),
                ("Shift", more(&[], capitals, last[0])),
                ("?123", more(&[], symbols, last[1])),
                ("Edit", edit),
            ],
        ),
        (
            "number",
            vec![("", page(&["1 2 3 - + Backspace", "4 5 6 / : Space", "7 8 9 * # abc Hide", ", 0 . ( ) Return"]))],
        ),
        (
            "terminal",
            vec![("", more(&[sends], letters, last_sending[0])), ("?123", more(&[sends], symbols, last_sending[1]))],
        ),
    ];

    let low = [(640.0, 360.0), (800.0, 479.0)];
    let others = [(480.0, 640.0), (640.0, 480.0), (800.0, 480.0), (853.0, 480.0), (1024.0, 600.0), SCREEN];
    let screens = low.map(|screen| (screen, 40.0)).into_iter().chain(others.map(|screen| (screen, 48.0)));
    for ((width, height), key_height) in screens {
        for (purpose, pages) in &pages {
            let fixture = Fixture::new();
            fixture.ui.window().set_size(LogicalSize::new(width, height));
            fixture.wait(A_WHILE);
            // The buttons beside the keyboard are for a finger that does not look, on any screen.
            for label in ["Keyboard", "Scroll", "Right click"] {
                let button = fixture.item(AccessibleRole::Button, label).unwrap_or_else(|| panic!("no \"{label}\""));
                assert_eq!(button.geometry().size.height, 48.0, "\"{label}\" at {width}x{height}");
            }
            fixture.enter_field(1, purpose);
            fixture.wait(A_WHILE);
            for (tapped, rows) in pages {
                if !tapped.is_empty() {
                    fixture.tap(tapped);
                }
                for (row, keys) in rows.iter().enumerate() {
                    let from_below = (rows.len() - row) as f32 * (key_height + 6.0);
                    for label in keys {
                        let case = format!("\"{label}\" after \"{tapped}\", {purpose} at {width}x{height}");
                        let key = fixture.item(AccessibleRole::Button, label).unwrap_or_else(|| panic!("no {case}"));
                        let geometry = key.geometry();
                        assert_eq!(geometry.size.height, key_height, "height of {case}");
                        assert_eq!(key.map_to_window(geometry.origin).y, height - from_below, "y of {case}");
                    }
                }
            }
        }
    }
}

/// A menu that opens behind the keyboard that sends keys makes that go, until the menu is closed. Neither
/// moves meanwhile.
fn keyboard_gives_way_to_a_menu() {
    for fill in [false, true] {
        let case = format!("full screen mode: {fill}");
        let fixture = called_up(fill);
        let place = fixture.place(1);
        let y = top_of_keys(&fixture) - place.1 - 50.0;

        fixture.tap_window(1);
        open_popup_at(&fixture, y - 100.0, 100.0);
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "gone for a menu above it, {case}");
        fixture.close_popup(1);
        fixture.wait(A_WHILE);

        fixture.tap_window(1);
        open_popup_at(&fixture, y, 100.0);
        assert!(!fixture.shown(), "the keyboard covers the menu, {case}");
        assert_eq!(fixture.place(1), place, "right away, {case}");
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "the keyboard comes back over the menu, {case}");
        assert_eq!(fixture.place(1), place, "{case}");
        fixture.close_popup(1);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "after the menu, {case}");
        fixture.assert_sends_keys();
    }
}

/// A popup without a grab, as a tooltip, is not closed with the focus, and a client that hangs never takes it
/// away. That of another window does not keep the keyboard away after a menu.
fn popup_of_another_window_does_not_keep_the_keyboard_away() {
    for fill in [false, true] {
        let case = format!("full screen mode: {fill}");
        let fixture = called_up(fill);
        let place = fixture.place(1);
        let y = top_of_keys(&fixture) - place.1 - 50.0;
        fixture.open_popup(2);
        fixture.wait(A_WHILE);

        fixture.tap_window(1);
        open_popup_at(&fixture, y, 100.0);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "the keyboard covers the menu, {case}");
        fixture.close_popup(1);
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "the keyboard stays away, {case}");
        fixture.assert_sends_keys();
    }
}

/// What opens while the user types is no reason for the keyboard to go, and neither is a menu it was called up
/// for: the window moves up as far as it takes to see that.
fn popup_opened_by_keys_moves_above_the_keyboard() {
    for fill in [false, true] {
        for called_over_it in [false, true] {
            let case = format!("full screen mode: {fill}, called up over it: {called_over_it}");
            let fixture = called_up(fill);
            let place = fixture.place(1);
            let y = top_of_keys(&fixture) - place.1 - 50.0;
            fixture.tap_window(1);
            if !called_over_it {
                fixture.tap("a");
            }
            open_popup_at(&fixture, y, 100.0);
            fixture.settle();
            if called_over_it {
                fixture.tap("Keyboard");
            }
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "no keyboard, {case}");
            let (top, keys) = (fixture.place(1).1 + y, top_of_keys(&fixture));
            assert!(top >= 0.0 && top + 100.0 <= keys, "at {top}, the keyboard at {keys}, {case}");
            fixture.close_popup(1);
            fixture.change(1, |toplevel| toplevel.input_height = SIZE.1);
            fixture.wait(A_WHILE);
            assert_eq!(fixture.place(1), place, "after the popup, {case}");
        }
    }
}

/// The text field is in a popup that the user opened, and the client says nothing useful about where: GTK 4
/// tells of the corner of the popup, without a size. All of the popup is above the keyboard then. A list
/// of completions, which opens while the user types, does not move the window.
fn popup_with_a_text_field_moves_above_the_keyboard() {
    for fill in [false, true] {
        for typing in [false, true] {
            let case = format!("full screen mode: {fill}, typing: {typing}");
            let (fixture, _) = window_to_move_up(fill);
            fixture.move_cursor(20.0);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            let place = fixture.place(1);
            fixture.tap_window(1);
            if typing {
                fixture.tap("a");
            }
            // The keyboard for text fields has four rows.
            let keys = top_of_keys(&fixture) + 54.0;
            let y = keys - place.1 - 40.0;
            open_popup_at(&fixture, y, 100.0);
            fixture.set_cursor(0.0, if typing { 20.0 } else { y }, if typing { 16.0 } else { 0.0 });
            assert_eq!(fixture.place(1), place, "under the finger, {case}");
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "no keyboard, {case}");
            let top = fixture.place(1).1 + y;
            if typing {
                assert_eq!(fixture.place(1), place, "{case}");
            } else {
                assert!(top >= 0.0 && top + 100.0 <= keys, "at {top}, the keyboard at {keys}, {case}");
            }
            fixture.close_popup(1);
            fixture.change(1, |toplevel| toplevel.input_height = SIZE.1);
            fixture.move_cursor(20.0);
            fixture.wait(A_WHILE);
            assert_eq!(fixture.place(1), place, "after the popup, {case}");
        }
    }
}

/// A menu that is higher than the room above the keyboard makes that go until it is closed, as it would be cut
/// off. The window does not move under the finger.
fn keyboard_gives_way_to_a_menu_that_does_not_fit_above_it() {
    for fill in [false, true] {
        for tells_cursor in [false, true] {
            let case = format!("full screen mode: {fill}, tells its cursor: {tells_cursor}");
            let (fixture, place) = window_to_tap(fill);
            tap_at(&fixture, HIGH);
            if tells_cursor {
                fixture.move_cursor(HIGH);
                fixture.enter_field(1, "normal");
            } else {
                enter_field_without_a_cursor(&fixture, 1, "normal");
            }
            fixture.wait(2 * A_WHILE);
            assert!(fixture.shown(), "no keyboard, {case}");
            assert_eq!(fixture.place(1), place, "moved for a field at the top, {case}");

            tap_at(&fixture, HIGH);
            open_popup_at(&fixture, 30.0, 640.0);
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "the keyboard covers the menu, {case}");
            assert_eq!(fixture.place(1), place, "moved with the menu, {case}");
            fixture.close_popup(1);
            fixture.change(1, |toplevel| toplevel.input_height = SIZE.1);
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "the keyboard does not come back, {case}");
            assert_eq!(fixture.place(1), place, "after the menu, {case}");

            // One with a text field of its own needs the keyboard, as far as it is in sight.
            tap_at(&fixture, HIGH);
            open_popup_at(&fixture, 30.0, 640.0);
            fixture.move_cursor(600.0);
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "no keyboard for a text field in a popup, {case}");
            assert_in_sight(&fixture, 600.0, &case);
        }
    }
}

/// The same when the keyboard had been put away: a popup with a text field does not bring it back, and is
/// moved above it when the Keyboard button calls it up.
fn popup_with_a_text_field_is_seen_with_a_keyboard_that_was_called_up() {
    for fill in [false, true] {
        let case = format!("full screen mode: {fill}");
        let (fixture, _) = window_to_move_up(fill);
        fixture.move_cursor(20.0);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        let place = fixture.place(1);
        fixture.tap("Hide");
        fixture.wait(A_WHILE);
        fixture.tap_window(1);
        // The keyboard for text fields has four rows.
        let keys = top_of_keys(&fixture) + 54.0;
        let y = keys - place.1 - 40.0;
        open_popup_at(&fixture, y, 100.0);
        fixture.set_cursor(0.0, y, 0.0);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "the keyboard comes back by itself, {case}");
        assert_eq!(fixture.place(1), place, "moved without a keyboard, {case}");

        fixture.tap("Keyboard");
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "the button does nothing, {case}");
        let top = fixture.place(1).1 + y;
        assert!(top >= 0.0 && top + 100.0 <= keys, "at {top}, the keyboard at {keys}, {case}");

        fixture.close_popup(1);
        fixture.change(1, |toplevel| toplevel.input_height = SIZE.1);
        fixture.move_cursor(20.0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "after the popup, {case}");
    }
}

/// An input method brings its own keyboard, and that of the launcher goes. A popup beside a text field in use
/// does not keep the window up then. A menu does until it is closed, as it must not move under the finger.
/// Nothing is left of either when the popup was closed before the input method came.
fn window_with_a_popup_goes_back_for_an_input_method() {
    for fill in [false, true] {
        for menu in [false, true] {
            for closed_first in [false, true] {
                let case = format!("full screen mode: {fill}, menu: {menu}, closed first: {closed_first}");
                let (fixture, place) = window_to_move_up(fill);
                fixture.move_cursor(low_cursor(fill));
                fixture.enter_field(1, "normal");
                fixture.wait(A_WHILE);
                let lifted = fixture.place(1);
                assert!(lifted.1 < place.1, "not moved up, {case}");
                fixture.open_popup(1);
                if menu {
                    fixture.leave_field();
                }
                fixture.wait(A_WHILE);
                if closed_first {
                    fixture.close_popup(1);
                    if menu {
                        fixture.enter_field(1, "normal");
                    }
                    fixture.wait(A_WHILE);
                    assert!(fixture.shown(), "no keyboard after the popup, {case}");
                    assert_eq!(fixture.place(1), lifted, "after the popup, {case}");
                }
                fixture.compositor().set_input_method_connected(true);
                fixture.wait(A_WHILE);
                assert!(!fixture.shown(), "the keyboard is still there, {case}");
                if !closed_first {
                    assert_eq!(fixture.place(1), if menu { lifted } else { place }, "with the popup, {case}");
                    fixture.close_popup(1);
                    fixture.wait(A_WHILE);
                }
                assert_eq!(fixture.place(1), place, "in the end, {case}");
            }
        }
    }
}

/// A window that fills the area moves up for what hangs below it, too.
fn text_field_in_a_popup_below_a_filling_window() {
    let fixture = Fixture::new();
    fixture.full_screen();
    draw(&fixture, 400.0, 0.0);
    open_popup_at(&fixture, 300.0, 400.0);
    fixture.move_cursor(650.0);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, 650.0, "in the popup");
}

/// The popup stays where it is when the window gets lower, and the text field with it.
fn text_field_in_a_popup_when_the_window_gets_lower() {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
    draw(&fixture, 600.0, 0.0);
    open_popup_at(&fixture, 400.0, 200.0);
    fixture.move_cursor(550.0);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, 550.0, "before");
    fixture.change(1, |toplevel| toplevel.height = 300.0);
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, 550.0, "after");
}

/// A maximized window that goes full screen gets a title bar of the launcher above it. The client
/// may keep its size, and then says nothing.
fn text_field_stays_in_sight_below_a_new_title_bar() {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
    fixture.change(1, |toplevel| toplevel.maximized = true);
    draw(&fixture, 440.0, 0.0);
    fixture.move_cursor(400.0);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, 400.0, "maximized");
    fixture.change(1, |toplevel| toplevel.fullscreen = true);
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, 400.0, "full screen");
}

/// The right edge of a window that is moved up for its text field is let go.
fn end_of_a_resize_leaves_a_window_where_it_is() {
    let fixture = low_screen(false, 700.0, 650.0);
    let place = fixture.place(1);
    assert!(place.1 < 0.0, "not above the screen: {place:?}");
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 8));
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place);

    // Sideways, enough of it stays on the screen: 216 pixels beside the left edge.
    fixture.change(1, |toplevel| toplevel.moving = true);
    let position = LogicalPosition::new(place.0 + 100.0, 100.0);
    let button = PointerEventButton::Left;
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button });
    let position = LogicalPosition::new(-300.0, 100.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerReleased { position, button });
    fixture.change(1, |toplevel| toplevel.moving = false);
    fixture.move_cursor(640.0);
    fixture.wait(A_WHILE);
    let place = fixture.place(1);
    assert!(place.0 < 0.0 && place.1 < 0.0, "not beyond the corner: {place:?}");
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 8));
    fixture.change(1, |toplevel| (toplevel.width, toplevel.input_width) = (300.0, 300.0));
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), (216.0 - 300.0, place.1));
}

/// A menu keeps its window where it is, but not if both are above the screen, where the text field of
/// another popup has taken them.
fn menu_out_of_sight_does_not_hold_its_window() {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
    draw(&fixture, 230.0, 0.0);
    fixture.wait(A_WHILE);
    let place = fixture.place(1);
    open_popup_at(&fixture, -20.0, 30.0);
    open_popup_at(&fixture, 385.0, 128.0);
    fixture.move_cursor(480.0);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(fixture.place(1).1 + 230.0 <= 0.0, "the window is in sight");
    // The one with the text field.
    fixture.views(1).as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().remove(2);
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place);
}

/// The user has moved a window down by its title bar to where the launcher then ends, as when a screen
/// is turned. The window was opened while there was a keyboard: then it is told of the lower area
/// before it is told of the lower screen.
fn text_field_stays_in_sight_when_the_launcher_gets_lower() {
    let fixture = Fixture::with_keyboard();
    fixture.ui.window().set_size(LogicalSize::new(480.0, 853.0));
    fixture.wait(A_WHILE);
    fixture.toplevels.push(WaylandToplevel { server_decorated: true, ..toplevel(3) });
    fixture.settle();
    fixture.go_to(3, None);
    fixture.wait(A_WHILE);
    let (x, y) = fixture.place(3);
    let button = PointerEventButton::Left;
    let position = LogicalPosition::new(x + 10.0, y - 20.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button });
    let position = LogicalPosition::new(x + 10.0, 1000.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerReleased { position, button });
    fixture.move_cursor(100.0);
    fixture.go_to(3, Some("normal"));
    fixture.wait(A_WHILE);
    fixture.ui.window().set_size(LogicalSize::new(853.0, 480.0));
    fixture.wait(A_WHILE);
    let cursor = fixture.place(3).1 + 100.0;
    let keys = fixture.position_of("q").y - 20.0;
    assert!(cursor >= 0.0 && cursor + 16.0 <= keys, "the cursor is at {cursor}, the keys at {keys}");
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

    // On the background of the launcher.
    let fixture = Fixture::with_keyboard();
    fixture.down(0, "a");
    fixture.touch(1, TouchPhase::Started, LogicalPosition::new(5.0, 5.0));
    fixture.up(0);
    fixture.touch(1, TouchPhase::Ended, LogicalPosition::new(5.0, 5.0));
    fixture.down(0, "k");
    fixture.up(0);
    assert_eq!(fixture.typed(), "ak");
}

/// The same key again after the second finger was on something of the launcher.
fn second_finger_on_the_launcher() {
    let fixture = Fixture::with_keyboard();
    let entry = LauncherEntry { title: "Entry".into(), description: Default::default() };
    fixture.ui.global::<Launcher>().set_entries(ModelRc::new(VecModel::from(vec![entry; 20])));
    fixture.wait(A_WHILE);
    let entry = fixture.position_of("Entry");
    let switch = fixture.find_as(AccessibleRole::Text, "Windows").unwrap();
    // The last one scrolls the list, which no entry is told about.
    for (what, position, scroll) in [
        ("background", LogicalPosition::new(5.0, 5.0), 0.0),
        ("mode switch", switch, 0.0),
        ("list", entry, 0.0),
        ("scrolled list", entry, -60.0),
    ] {
        fixture.down(0, "a");
        fixture.touch(1, TouchPhase::Started, position);
        fixture.up(0);
        let end = LogicalPosition::new(position.x, position.y + scroll);
        if scroll != 0.0 {
            for step in 1..=6 {
                let y = position.y + scroll * step as f32 / 6.0;
                fixture.touch(1, TouchPhase::Moved, LogicalPosition::new(position.x, y));
            }
        }
        fixture.touch(1, TouchPhase::Ended, end);
        fixture.down(0, "a");
        fixture.up(0);
        assert_eq!(fixture.typed(), "aa", "{what}");
    }
}

/// Unlike one on a text field.
fn tap_on_the_launcher_does_not_end_hiding() {
    let fixture = put_away();
    fixture.click_at(LogicalPosition::new(5.0, 5.0));
    fixture.move_cursor(200.0);
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "the keyboard is back");
}

/// The button goes when the keyboard comes up by itself, maybe right below a finger. A tap where it was
/// leaves the keys of a real keyboard to the window, and closes a menu like one on the launcher.
fn tap_where_the_button_was_leaves_the_keys_to_the_window() {
    let fixture = Fixture::new();
    let calls = fixture.calls.clone();
    fixture.compositor().on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
    let button = fixture.position_of("Keyboard");
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(fixture.shown() && fixture.find("Keyboard").is_none());
    for menu in [false, true] {
        if menu {
            fixture.open_popup(1);
            fixture.settle();
        }
        fixture.take();
        fixture.click_at(button);
        let close = [PointerLeft, PointerButton(false), PointerLeft, PointerButton(true), PointerButton(false)];
        let calls = fixture.take();
        assert_eq!(calls.ends_with(&close), menu, "{calls:?}");
        assert_eq!(calls.contains(&PointerButton(true)), menu, "{calls:?}");
        fixture.send(WindowEvent::KeyPressed { text: "a".into() });
        fixture.send(WindowEvent::KeyReleased { text: "a".into() });
        assert_eq!(fixture.take(), letter("a"), "the window has lost the keys");
    }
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

/// Two fingers are down, of which the first is on something that calls `Fingers.release()`, and the system
/// takes touches away, as from a palm. The second finger is at `second`, and may move, which Slint takes for
/// a gesture. What is not cancelled is lifted after that, which Slint does not tell.
fn take_away(fixture: &Fixture, second: LogicalPosition, moves: bool, cancelled: &[i32]) {
    fixture.down_at(1, second.x, second.y);
    if moves {
        fixture.slide(1, 0.0, 30.0);
    }
    for finger in cancelled {
        fixture.cancel(*finger);
    }
    for finger in [0, 1] {
        if fixture.fingers.borrow().contains_key(&finger) {
            fixture.up(finger);
        }
    }
}

const CANCELLED: [&[i32]; 4] = [&[0, 1], &[1, 0], &[1], &[0]];

/// The next tap has the number of the first finger, and must not be taken for that one going on.
fn cancelled_touches_lose_no_tap() {
    for cancelled in CANCELLED {
        for moves in [false, true] {
            let lose = |fixture: &Fixture, second| take_away(fixture, second, moves, cancelled);
            let tap = |fixture: &Fixture, label: &str| {
                fixture.down(0, label);
                fixture.up(0);
                fixture.take()
            };
            let case = format!("{cancelled:?} cancelled, moves: {moves}");

            let fixture = Fixture::with_keyboard();
            let (x, y) = fixture.place(1);
            for second in [
                fixture.position_of("l"),
                fixture.position_of("s"),
                fixture.position_of("Hide"),
                LogicalPosition::new(x + 100.0, y + 10.0),
                LogicalPosition::new(5.0, 5.0),
            ] {
                let case = format!("{case}, second finger at {second:?}");
                fixture.down(0, "a");
                lose(&fixture, second);
                assert_eq!(fixture.take(), [text("a")], "{case}");
                assert_eq!(tap(&fixture, "a"), [text("a")], "{case}");

                // The key beside it, close to where the finger was.
                let (a, s) = (fixture.position_of("a"), fixture.position_of("s"));
                let edge = (a.x + s.x) / 2.0;
                fixture.down_at(0, edge - 10.0, a.y);
                lose(&fixture, second);
                fixture.take();
                fixture.down_at(0, edge + 10.0, a.y);
                fixture.up(0);
                assert_eq!(fixture.take(), [text("s")], "{case}");

                // From between two keys to one of them.
                fixture.down_at(0, edge, a.y);
                lose(&fixture, second);
                assert_eq!(fixture.take(), [], "{case}");
                assert_eq!(tap(&fixture, "a"), [text("a")], "{case}");

                // Shift is on, and the next tap takes it back.
                fixture.down(0, "Shift");
                lose(&fixture, second);
                assert!(fixture.find("A").is_some(), "{case}");
                tap(&fixture, "Shift");
                assert!(fixture.find("a").is_some(), "Shift is still on, {case}");

                // Nothing goes on by itself.
                fixture.down(0, "Backspace");
                lose(&fixture, second);
                assert_eq!(fixture.take(), key(Key::Backspace), "{case}");
                fixture.wait(4 * A_WHILE);
                assert_eq!(tap(&fixture, "Backspace"), key(Key::Backspace), "{case}");

                // The key for the way back is where the finger was.
                fixture.down(0, "?123");
                lose(&fixture, second);
                assert!(!fixture.has_letters(), "{case}");
                tap(&fixture, "abc");
                assert!(fixture.has_letters(), "still the symbols, {case}");

                fixture.down(0, "Hide");
                lose(&fixture, second);
                assert!(fixture.shown(), "{case}");
                tap(&fixture, "Hide");
                assert!(!fixture.shown(), "{case}");
                fixture.wait(A_WHILE);
                fixture.down(0, "Keyboard");
                lose(&fixture, LogicalPosition::new(5.0, 5.0));
                assert!(!fixture.shown(), "{case}");
                tap(&fixture, "Keyboard");
                assert!(fixture.shown(), "{case}");
                fixture.take();
            }

            // On a tab.
            fixture.full_screen();
            fixture.down(0, "a");
            lose(&fixture, LogicalPosition::new(400.0, 20.0));
            assert_eq!(fixture.typed(), "a", "{case}, tab");
            fixture.down(0, "a");
            fixture.up(0);
            assert_eq!(fixture.typed(), "a", "{case}, tab");

            // Ctrl is for the next key, and taken back by another tap.
            let fixture = by_keys();
            fixture.down(0, "Ctrl");
            lose(&fixture, fixture.position_of("l"));
            tap(&fixture, "Ctrl");
            assert_eq!(tap(&fixture, "a"), letter("a"), "Ctrl is still on, {case}");
        }
    }
}

/// The first press after the touches were taken away chooses an accent.
fn cancelled_touches_lose_no_accent() {
    for cancelled in CANCELLED {
        for moves in [false, true] {
            let fixture = Fixture::with_keyboard();
            let step = key_step(&fixture);
            fixture.down(0, "e");
            take_away(&fixture, fixture.position_of("l"), moves, cancelled);
            fixture.take();
            fixture.down(0, "e");
            fixture.wait(HOLD);
            assert!(offered(&fixture, "é"), "{cancelled:?} cancelled, moves: {moves}");
            fixture.slide(0, step, 0.0);
            fixture.up(0);
            assert_eq!(fixture.typed(), "é", "{cancelled:?} cancelled, moves: {moves}");
        }
    }
}

/// While "Scroll" is on, and for "Right click", another area over the window takes the finger.
fn cancelled_touches_lose_no_tap_in_scroll_mode() {
    for cancelled in CANCELLED {
        for moves in [false, true] {
            for choice in ["Scroll", "Right click"] {
                let case = format!("{cancelled:?} cancelled, moves: {moves}, {choice}");
                let fixture = Fixture::new();
                let (x, y) = fixture.place(1);
                fixture.tap(choice);
                // Where the second finger does not choose or press anything.
                let second = LogicalPosition::new(x + 300.0, y + 40.0);
                fixture.down_at(0, x + 100.0, y + 40.0);
                take_away(&fixture, second, moves, cancelled);
                fixture.take();
                fixture.down_at(0, x + 100.0, y + 40.0);
                fixture.up(0);
                assert_eq!(fixture.take(), [PointerButton(true), PointerButton(false)], "{case}");
            }
        }
    }
}

/// A finger that rests on its key while others come, slip and go types once, however long that takes,
/// and a key that repeats does not begin anew.
fn resting_finger_types_once() {
    let fixture = Fixture::with_keyboard();
    let (x, y) = fixture.place(1);
    for second in [fixture.position_of("l"), fixture.position_of("s"), LogicalPosition::new(x + 100.0, y + 10.0)] {
        for (slip, slid) in [(0.0, false), (30.0, false), (0.0, true)] {
            for (label, typed) in [("a", vec![text("a")]), ("Backspace", key(Key::Backspace).to_vec())] {
                fixture.take();
                fixture.down(0, label);
                if slid {
                    // Off its key, up to the next one.
                    fixture.slide(0, 0.0, 54.0);
                }
                fixture.down_at(1, second.x, second.y);
                if slip != 0.0 {
                    fixture.slide(1, slip, 0.0);
                    fixture.slide(1, slip, 0.0);
                }
                fixture.wait(2 * A_WHILE);
                fixture.up(1);
                fixture.wait(4 * A_WHILE);
                fixture.up(0);
                assert_eq!(fixture.take(), typed, "second finger at {second:?}, slip {slip}, slid {slid}");
            }
        }
    }
}

/// What a client is told about the pointer, each with whether it was a finger then.
type ClientLog = Rc<RefCell<Vec<(String, bool)>>>;

fn client_log(fixture: &Fixture) -> ClientLog {
    let log = ClientLog::default();
    let weak = fixture.ui.as_weak();
    let note = {
        let log = log.clone();
        move |what: String| {
            let finger = weak.unwrap().global::<WaylandCompositor>().get_pointer_is_finger();
            log.borrow_mut().push((what, finger));
        }
    };
    let global = fixture.compositor();
    let push = note.clone();
    global.on_pointer_moved(move |id, x, y| push(format!("moved {id} {x} {y}")));
    let push = note.clone();
    global.on_pointer_button(move |button, pressed| push(format!("button {button} {pressed}")));
    let push = note.clone();
    global.on_pointer_scrolled(move |x, y| push(format!("scrolled {x} {y}")));
    global.on_pointer_left(move || note("left".into()));
    log
}

/// Two fingers that land on a window and leave it, some of them after they have slipped apart, which Slint
/// takes for a gesture: the launcher moves the pointer to between the fingers then, as a mouse would, which a
/// window must not hear of. With the first finger on a key before, `GestureWatch` takes part, which it does
/// not else.
fn two_fingers_on_a_window_drag_nothing_there() {
    for scroll in [false, true] {
        for key_first in [false, true] {
            for slips in [false, true] {
                for (first_up, cancelled) in [(0, false), (1, false), (0, true), (1, true)] {
                    let case = format!(
                        "scroll {scroll}, key first {key_first}, slips {slips}, {first_up} goes first, cancelled {cancelled}"
                    );
                    let fixture = Fixture::with_keyboard();
                    let (x, y) = fixture.place(1);
                    if scroll {
                        fixture.tap("Scroll");
                    }
                    let log = client_log(&fixture);
                    fixture.compositor().set_pointer_is_finger(true);
                    if key_first {
                        fixture.down(0, "a");
                    } else {
                        fixture.down_at(0, x + 100.0, y + 60.0);
                    }
                    fixture.down_at(1, x + 300.0, y + 60.0);
                    if slips {
                        fixture.slide(1, 60.0, 0.0);
                        fixture.slide(1, 60.0, 0.0);
                    }
                    for finger in [first_up, 1 - first_up] {
                        if cancelled {
                            fixture.cancel(finger);
                        } else {
                            fixture.up(finger);
                        }
                    }
                    // For a press that the item has held back, and the client has not heard the end of.
                    fixture.wait(A_WHILE);
                    println!("{case}: {:?}", log.borrow());
                    let told = log.take();
                    assert!(told.iter().all(|(_, finger)| *finger), "a mouse: {case}: {told:?}");
                    assert!(fixture.compositor().get_pointer_is_finger(), "{case}");
                    // Nothing moves on the window while a button is down, and no button stays down. To take a
                    // press back, the item moves the pointer off the window before it releases it.
                    let mut down = false;
                    let mut place = None;
                    for (what, _) in &told {
                        if what.starts_with("button") {
                            down = what.ends_with("true");
                        } else if what.starts_with("moved") {
                            let off = what.split(' ').skip(2).any(|at| {
                                let at: f32 = at.parse().unwrap();
                                at < 0.0 || at > SIZE.0
                            });
                            assert!(!down || off || place == Some(what), "a drag: {case}: {told:?}");
                            place = Some(what);
                        }
                    }
                    assert!(!down, "{case}: {told:?}");

                    // One finger does what it did: it scrolls, or clicks with the right button.
                    let (x, y) = fixture.place(1);
                    if !scroll {
                        fixture.tap("Scroll");
                    }
                    log.take();
                    fixture.down_at(0, x + 100.0, y + 200.0);
                    fixture.slide(0, 0.0, -20.0);
                    fixture.slide(0, 0.0, -20.0);
                    fixture.up(0);
                    let told = log.take();
                    assert!(told.iter().any(|(what, _)| what.starts_with("scrolled")), "{case}: {told:?}");
                    assert!(!told.iter().any(|(what, _)| what.starts_with("button")), "{case}: {told:?}");
                    fixture.tap("Right click");
                    log.take();
                    fixture.down_at(0, x + 100.0, y + 60.0);
                    fixture.up(0);
                    let told = log.take();
                    assert!(told.iter().any(|(what, _)| what == "button 273 true"), "{case}: {told:?}");
                    assert!(told.iter().any(|(what, _)| what == "button 273 false"), "{case}: {told:?}");
                }
            }
        }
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

/// A letter as a key, pressed and released.
fn letter(letter: &str) -> [Call; 2] {
    [Key(letter.into(), true), Key(letter.into(), false)]
}

/// The launcher with two windows without text fields, in full screen mode or with floating ones.
fn in_mode(fill: bool) -> Fixture {
    let fixture = Fixture::new();
    if fill {
        fixture.full_screen();
    }
    fixture
}

/// The same with the keyboard called up for the first window.
fn by_keys_in(fill: bool) -> Fixture {
    let fixture = in_mode(fill);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert!(fixture.find("Ctrl").is_some(), "no keyboard that sends keys");
    fixture.take();
    fixture
}

/// Right after a change of the window the keyboard is still to be seen: nothing on it may type.
fn assert_keys_go_nowhere(fixture: &Fixture) {
    assert!(fixture.shown(), "gone already, which leaves no key to tap");
    let mut labels = vec!["a", "Space", ",", ".", "Return", "Backspace"];
    labels.extend(["Esc", "Tab", "←", "→"].iter().filter(|label| fixture.find(label).is_some()));
    for label in labels {
        assert_eq!(fixture.sent(label), [], "\"{label}\"");
    }
}

fn without_a_text_field_there_is_only_the_button() {
    for fill in [false, true] {
        let fixture = in_mode(fill);
        fixture.wait(4 * A_WHILE);
        fixture.assert_only_the_button();
        fixture.go_to(2, None);
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();
    }
}

fn button_brings_up_a_keyboard_that_sends_keys() {
    for fill in [false, true] {
        let fixture = in_mode(fill);
        assert_eq!(fixture.sent("Keyboard"), []);
        fixture.wait(A_WHILE);
        fixture.assert_sends_keys();
        for character in 'a'..='z' {
            let character = character.to_string();
            assert_eq!(fixture.sent(&character), letter(&character));
        }
        for (label, typed) in [("Space", " "), (",", ","), (".", ".")] {
            assert_eq!(fixture.sent(label), letter(typed));
        }
        assert_eq!(fixture.sent("Return"), key(Key::Return));
        assert_eq!(fixture.sent("Backspace"), key(Key::Backspace));
        // A finger types when it lands, and lets go of the key when it is lifted at the latest.
        fixture.down(0, "k");
        assert_eq!(fixture.take(), letter("k"));
        fixture.up(0);
        assert_eq!(fixture.take(), []);
    }
}

fn keys_give_way_to_a_text_field() {
    for fill in [false, true] {
        // In the same window, and in another one.
        for window in [1, 2] {
            let fixture = by_keys_in(fill);
            fixture.go_to(window, Some("normal"));
            // Without waiting: the keyboard is there already.
            assert_eq!(fixture.sent("b"), [text("b")]);
            fixture.wait(A_WHILE);
            fixture.assert_types_text();
            for character in 'a'..='z' {
                let character = character.to_string();
                assert_eq!(fixture.sent(&character), [text(&character)]);
            }
            assert_eq!(fixture.sent("Space"), [text(" ")]);
        }
    }
}

fn text_field_gives_way_to_the_window_called_up_for() {
    for fill in [false, true] {
        for window in [1, 2] {
            let fixture = by_keys_in(fill);
            fixture.go_to(window, Some("normal"));
            fixture.wait(A_WHILE);
            fixture.assert_types_text();
            fixture.go_to(1, None);
            assert_eq!(fixture.sent("b"), letter("b"));
            fixture.wait(A_WHILE);
            fixture.assert_sends_keys();
        }
    }
}

/// What no key may do: land in a window the keyboard was not called up for.
fn text_field_gives_way_to_a_window_not_called_up_for() {
    for fill in [false, true] {
        // Nothing was called up, and the keyboard was for the first window.
        for called_up in [false, true] {
            // The other window is left for, or its own text field goes.
            for field_in in [1, 2] {
                let fixture = if called_up { by_keys_in(fill) } else { in_mode(fill) };
                fixture.go_to(field_in, Some("normal"));
                fixture.wait(A_WHILE);
                fixture.assert_types_text();
                // Window 1 is the one called up for, if any.
                let other = if called_up || field_in == 1 { 2 } else { 1 };
                fixture.go_to(other, None);
                assert_keys_go_nowhere(&fixture);
                fixture.wait(A_WHILE);
                fixture.assert_only_the_button();
            }
        }

        // It is called up for one window at a time.
        let fixture = by_keys_in(fill);
        fixture.go_to(2, None);
        assert_keys_go_nowhere(&fixture);
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();
        fixture.sent("Keyboard");
        fixture.wait(A_WHILE);
        fixture.assert_sends_keys();
        fixture.go_to(1, None);
        assert_keys_go_nowhere(&fixture);
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();
    }
}

fn put_away_without_a_text_field_it_comes_for_one() {
    for fill in [false, true] {
        for window in [1, 2] {
            let fixture = by_keys_in(fill);
            assert_eq!(fixture.sent("Hide"), []);
            fixture.wait(A_WHILE);
            fixture.assert_only_the_button();
            fixture.go_to(window, Some("normal"));
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "no keyboard for a text field");
            fixture.assert_types_text();
            // What was called up before Hide is over.
            fixture.go_to(1, None);
            fixture.wait(A_WHILE);
            fixture.assert_only_the_button();
        }
    }
}

fn put_away_in_a_text_field_it_stays_away_without_one() {
    for fill in [false, true] {
        for called_up in [false, true] {
            // The same window loses its text field, or another one without is next.
            for window in [1, 2] {
                let fixture = if called_up { by_keys_in(fill) } else { in_mode(fill) };
                fixture.go_to(1, Some("normal"));
                fixture.wait(A_WHILE);
                fixture.assert_types_text();
                assert_eq!(fixture.sent("Hide"), []);
                fixture.wait(A_WHILE);
                fixture.assert_only_the_button();
                fixture.go_to(window, None);
                for _ in 0..20 {
                    fixture.wait(A_MOMENT);
                    fixture.assert_only_the_button();
                }
                fixture.go_to(1, None);
                fixture.wait(A_WHILE);
                fixture.assert_only_the_button();
            }
        }
    }
}

fn minimized_window_takes_its_keys_with_it() {
    for fill in [false, true] {
        let fixture = by_keys_in(fill);
        // The compositor activates the other window in the same update.
        for row in 0..fixture.toplevels.row_count() {
            let mut toplevel = fixture.toplevels.row_data(row).unwrap();
            toplevel.minimized = toplevel.id == 1;
            toplevel.activated = toplevel.id == 2;
            fixture.toplevels.set_row_data(row, toplevel);
        }
        fixture.settle();
        assert_keys_go_nowhere(&fixture);
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();
        // Back again, it is the window the keyboard was called up for.
        fixture.go_to(1, None);
        fixture.wait(A_WHILE);
        fixture.assert_sends_keys();

        // With nothing left to type into there is no button either.
        for id in [1, 2] {
            fixture.change(id, |toplevel| (toplevel.minimized, toplevel.activated) = (true, false));
        }
        assert_keys_go_nowhere(&fixture);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown());
        assert_eq!(fixture.find("Keyboard"), None, "a button without a window");
    }
}

fn closed_window_takes_its_keys_with_it() {
    for fill in [false, true] {
        let fixture = by_keys_in(fill);
        fixture.toplevels.remove(fixture.toplevels.iter().position(|toplevel| toplevel.id == 1).unwrap());
        fixture.go_to(2, None);
        assert_keys_go_nowhere(&fixture);
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();

        // The last one.
        fixture.sent("Keyboard");
        fixture.wait(A_WHILE);
        fixture.assert_sends_keys();
        fixture.toplevels.remove(0);
        fixture.settle();
        assert_keys_go_nowhere(&fixture);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown());
        assert_eq!(fixture.find("Keyboard"), None, "a button without a window");
    }
}

fn input_method_takes_the_place_of_the_keyboard_that_sends_keys() {
    for fill in [false, true] {
        let fixture = by_keys_in(fill);
        fixture.compositor().set_input_method_connected(true);
        fixture.settle();
        assert_keys_go_nowhere(&fixture);
        for window in [1, 2, 1] {
            fixture.go_to(window, None);
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "a keyboard beside an input method");
            assert_eq!(fixture.find("Keyboard"), None, "a button beside an input method");
        }
        fixture.compositor().set_input_method_connected(false);
        fixture.wait(A_WHILE);
        fixture.assert_sends_keys();

        // Nothing was called up.
        let fixture = in_mode(fill);
        fixture.compositor().set_input_method_connected(true);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown());
        assert_eq!(fixture.find("Keyboard"), None, "a button beside an input method");
        fixture.compositor().set_input_method_connected(false);
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();
    }
}

fn special_keys_arrive_as_themselves() {
    for fill in [false, true] {
        let fixture = by_keys_in(fill);
        let keys = [
            ("Esc", Key::Escape),
            ("Tab", Key::Tab),
            ("←", Key::LeftArrow),
            ("↓", Key::DownArrow),
            ("↑", Key::UpArrow),
            ("→", Key::RightArrow),
        ];
        for (label, expected) in keys {
            assert_eq!(fixture.sent(label), key(expected), "\"{label}\"");
        }
    }
}

fn ctrl_is_for_one_key() {
    let [ctrl_down, ctrl_up] = key(Key::Control);
    let with_ctrl = |[down, up]: [Call; 2]| [ctrl_down.clone(), down, up, ctrl_up.clone()];
    let fixture = by_keys();
    let keys = [
        ("c", letter("c")),
        ("Space", letter(" ")),
        ("Return", key(Key::Return)),
        ("Backspace", key(Key::Backspace)),
        ("Esc", key(Key::Escape)),
        ("Tab", key(Key::Tab)),
        ("←", key(Key::LeftArrow)),
        ("↓", key(Key::DownArrow)),
        ("↑", key(Key::UpArrow)),
        ("→", key(Key::RightArrow)),
    ];
    for (label, expected) in keys {
        // Ctrl alone sends nothing.
        assert_eq!(fixture.sent("Ctrl"), []);
        assert_eq!(fixture.sent(label), with_ctrl(expected.clone()), "Ctrl and \"{label}\"");
        assert_eq!(fixture.sent(label), expected, "\"{label}\" after Ctrl");
    }
    // Another tap takes it back.
    fixture.sent("Ctrl");
    fixture.sent("Ctrl");
    assert_eq!(fixture.sent("c"), letter("c"));
    // Whatever page the key is on.
    fixture.sent("Ctrl");
    fixture.sent("?123");
    assert_eq!(fixture.sent("1"), with_ctrl(letter("1")));
    assert_eq!(fixture.sent("1"), letter("1"));
    fixture.sent("abc");

    // It is not kept for another window, nor for after a text field.
    for field in [None, Some("normal")] {
        let fixture = by_keys();
        fixture.sent("Ctrl");
        fixture.go_to(2, field);
        fixture.wait(A_MOMENT);
        fixture.go_to(1, None);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.sent("c"), letter("c"), "after {field:?}");
    }
}

/// What a finger cannot do in the window of a client: the keys of a text field that need Ctrl, and
/// moving the text cursor by one character.
fn edit_page() {
    let [ctrl_down, ctrl_up] = key(Key::Control);
    for fill in [false, true] {
        let fixture = Fixture::with_keyboard();
        if fill {
            fixture.full_screen();
        }
        let hide = fixture.position_of("Hide");
        assert_eq!(fixture.sent("Edit"), []);
        assert!(!fixture.has_letters());
        // No window has to change its size for it.
        assert_eq!(fixture.position_of("Hide").y, hide.y);
        for (label, name) in [("Undo", "z"), ("Select all", "a"), ("Cut", "x"), ("Copy", "c"), ("Paste", "v")] {
            let [down, up] = letter(name);
            assert_eq!(fixture.sent(label), [ctrl_down.clone(), down, up, ctrl_up.clone()], "\"{label}\"");
        }
        let keys = [("Tab", Key::Tab), ("Backspace", Key::Backspace)];
        for (label, expected) in keys {
            assert_eq!(fixture.sent(label), key(expected), "\"{label}\"");
        }
        // These repeat like the arrows of the keyboard that sends keys.
        let moves = [
            ("Home", Key::Home),
            ("End", Key::End),
            ("←", Key::LeftArrow),
            ("↓", Key::DownArrow),
            ("↑", Key::UpArrow),
            ("→", Key::RightArrow),
        ];
        for (label, moved) in moves {
            fixture.down(0, label);
            fixture.wait(A_WHILE);
            assert_eq!(fixture.take(), half(moved, true), "{label}");
            fixture.up(0);
            assert_eq!(fixture.take(), half(moved, false), "{label}");
        }

        // It is still there in the next text field, to paste into it.
        fixture.go_to(2, Some("normal"));
        fixture.wait(A_WHILE);
        assert!(fixture.find("Paste").is_some());
        // No Ctrl is left over for what is typed then.
        fixture.sent("abc");
        fixture.assert_types_text();
    }

    // The keyboard that sends keys has Ctrl and the arrows itself. When the text field goes and
    // the keyboard changes to that one, it shows the letters.
    let fixture = by_keys();
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    fixture.sent("Edit");
    fixture.leave_field();
    fixture.wait(A_WHILE);
    fixture.assert_sends_keys();
    assert_eq!(fixture.find("Edit"), None);
}

/// A client goes by the Shift that is down and not by the capital: Ctrl, Shift and C copy in a
/// terminal, where Ctrl and C interrupt the command.
fn ctrl_and_a_capital_press_shift() {
    let [ctrl_down, ctrl_up] = key(Key::Control);
    let [shift_down, shift_up] = key(Key::Shift);
    let fixture = by_keys();
    for name in ["C", "V"] {
        // In either order of Ctrl and Shift.
        for modifiers in [["Ctrl", "Shift"], ["Shift", "Ctrl"]] {
            for modifier in modifiers {
                assert_eq!(fixture.sent(modifier), []);
            }
            let [down, up] = letter(name);
            let expected = [ctrl_down.clone(), shift_down.clone(), down, up, shift_up.clone(), ctrl_up.clone()];
            assert_eq!(fixture.sent(name), expected, "{modifiers:?} and {name}");
        }
    }
    // A capital without Ctrl is typed as it is, and nothing but a capital gets the Shift.
    fixture.sent("Shift");
    assert_eq!(fixture.sent("C"), letter("C"));
    for (label, expected) in [("Space", letter(" ")), ("Return", key(Key::Return)), ("Tab", key(Key::Tab))] {
        fixture.sent("Shift");
        fixture.sent("Ctrl");
        let [down, up] = expected;
        assert_eq!(fixture.sent(label), [ctrl_down.clone(), down, up, ctrl_up.clone()], "\"{label}\"");
        // The Shift is used up all the same.
        assert_eq!(fixture.sent("c"), letter("c"), "after \"{label}\"");
    }
}

/// Shift would otherwise be there for the next letter, after a key that does not show it.
fn shift_is_used_up_with_ctrl_and_an_arrow() {
    let [ctrl_down, ctrl_up] = key(Key::Control);
    for fill in [false, true] {
        let fixture = by_keys_in(fill);
        fixture.sent("Ctrl");
        fixture.sent("Shift");
        let [down, up] = key(Key::UpArrow);
        assert_eq!(fixture.sent("↑"), [ctrl_down.clone(), down, up, ctrl_up.clone()]);
        assert_eq!(fixture.sent("c"), letter("c"));
    }
}

/// A terminal tells of a text field with the purpose `terminal`. Its programs need more than text.
fn terminal_gets_keys_by_itself() {
    let [ctrl_down, ctrl_up] = key(Key::Control);
    for fill in [false, true] {
        let fixture = in_mode(fill);
        let assert_for_terminals = || {
            assert_eq!(fixture.rows(), 5, "not the keyboard that sends keys, full screen: {fill}");
            // Text, which arrives whatever the layout of the keymap.
            assert_eq!(fixture.sent("a"), [text("a")]);
            assert_eq!(fixture.sent("Space"), [text(" ")]);
            for (label, expected) in
                [("Esc", Key::Escape), ("Tab", Key::Tab), ("↑", Key::UpArrow), ("Return", Key::Return)]
            {
                assert_eq!(fixture.sent(label), key(expected), "\"{label}\"");
            }
            assert_eq!(fixture.sent("Ctrl"), []);
            let [down, up] = letter("c");
            assert_eq!(fixture.sent("c"), [ctrl_down.clone(), down, up, ctrl_up.clone()]);
            assert_eq!(fixture.sent("c"), [text("c")]);
        };
        fixture.enter_field(1, "terminal");
        fixture.wait(A_WHILE);
        assert_for_terminals();
        fixture.tap("Hide");
        fixture.wait(4 * A_WHILE);
        fixture.assert_only_the_button();
        fixture.tap("Keyboard");
        fixture.wait(A_WHILE);
        assert_for_terminals();

        // It may have a text field for a search, or a window that asks something.
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        fixture.assert_types_text();
        fixture.go_to(2, Some("terminal"));
        fixture.wait(A_WHILE);
        assert_for_terminals();
        // Ctrl is not for another terminal.
        fixture.sent("Ctrl");
        fixture.go_to(1, Some("terminal"));
        assert_eq!(fixture.sent("c"), [text("c")]);
        // Nobody has called it up.
        fixture.leave_field();
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();

        fixture.enter_field(2, "terminal");
        fixture.compositor().set_input_method_connected(true);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "beside an input method");
    }
}

/// Copy would interrupt the program in a terminal, and Undo suspend it.
fn terminal_has_no_edit_page() {
    for fill in [false, true] {
        let fixture = in_mode(fill);
        let assert_no_edit_page = |when: &str| {
            for label in ["Edit", "Copy", "Undo"] {
                assert_eq!(fixture.find(label), None, "\"{label}\" {when}, full screen: {fill}");
            }
            assert_eq!(fixture.rows(), 5, "{when}");
        };
        fixture.enter_field(1, "terminal");
        fixture.wait(A_WHILE);
        assert_no_edit_page("among the letters");
        fixture.sent("?123");
        assert_eq!(fixture.find("Edit"), None, "among the symbols");

        // Nor does one that is open stay for a terminal, in the same window or another one.
        for window in [1, 2] {
            fixture.go_to(1, Some("normal"));
            fixture.wait(A_WHILE);
            fixture.sent("Edit");
            assert!(fixture.find("Copy").is_some());
            fixture.go_to(window, Some("terminal"));
            assert_no_edit_page("right after a text field");
            fixture.wait(A_WHILE);
            assert_no_edit_page("after a text field");
        }
    }
}

/// The prompt of a terminal is at its lower end. One that fills the area may not get as low as that.
fn terminal_shows_its_cursor() {
    for (fill, height) in [(false, 700.0), (true, 294.0)] {
        let fixture = Fixture::new();
        if fill {
            fixture.ui.window().set_size(LogicalSize::new(800.0, 480.0));
            fixture.full_screen();
        }
        draw(&fixture, height, 0.0);
        fixture.move_cursor(height - 20.0);
        fixture.enter_field(1, "terminal");
        fixture.wait(A_WHILE);
        assert_eq!(fixture.rows(), 5);
        let bottom = fixture.place(1).1 + height - 4.0;
        assert!(bottom <= top_of_keys(&fixture), "the cursor ends at {bottom}, full screen: {fill}");
    }
}

/// So it is to the sides, also when the keyboard was there for a text field before.
fn terminal_shows_its_cursor_on_a_narrow_screen() {
    let (fixture, place) = narrow_screen(600.0);
    fixture.compositor().set_text_input_purpose("terminal".into());
    fixture.wait(A_WHILE);
    assert_eq!(fixture.rows(), 5);
    assert_on_screen(&fixture, 600.0, "after a text field");
    fixture.set_cursor(690.0, 100.0, 16.0);
    fixture.wait(A_WHILE);
    assert_on_screen(&fixture, 690.0, "further to the right");
    fixture.tap("Hide");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place, "after Hide");
}

/// On a low screen the window of a terminal covers the tabs. GTK tells of no text field while a menu is
/// open: the tabs do not come back then, or the menu would move away under the finger.
fn menu_of_a_terminal_stays_where_it_is() {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(800.0, 480.0));
    fixture.full_screen();
    draw(&fixture, 204.0, 0.0);
    fixture.enter_field(1, "terminal");
    fixture.wait(A_WHILE);
    let place = fixture.place(1);
    assert_eq!(place.1, 0.0, "beside the tabs");
    fixture.tap_window(1);
    fixture.leave_field();
    fixture.wait(A_MOMENT);
    open_popup_at(&fixture, 26.0, 160.0);
    fixture.wait(4 * A_WHILE);
    assert!(!fixture.shown(), "the keyboard covers the menu");
    assert_eq!(fixture.place(1), place, "with the menu");
    fixture.close_popup(1);
    fixture.wait(A_MOMENT);
    assert_eq!(fixture.place(1), place, "right after the menu");
    fixture.enter_field(1, "terminal");
    for _ in 0..50 {
        fixture.wait(Duration::from_millis(20));
        assert_eq!(fixture.place(1), place, "on the way back");
    }
    assert!(fixture.shown());
    // The tabs are back with Hide, and when the terminal has the keyboard no more.
    fixture.tap("Hide");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1).1, 52.0);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place);
    fixture.leave_field();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1).1, 52.0);
}

/// The keyboard called up for the first window, which does not tell about text fields.
fn by_keys() -> Fixture {
    by_keys_in(false)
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
    let keys = [
        ("Backspace", Key::Backspace),
        ("←", Key::LeftArrow),
        ("↓", Key::DownArrow),
        ("↑", Key::UpArrow),
        ("→", Key::RightArrow),
    ];
    for fill in [false, true] {
        for (label, held) in keys {
            let fixture = by_keys_in(fill);
            fixture.down(0, label);
            assert_eq!(fixture.take(), half(held, true), "{label}");
            fixture.go_to(2, None);
            let mut calls = fixture.take();
            calls.retain(|call| !matches!(call, Resize(..)));
            assert_eq!(calls, half(held, false), "{label}, full screen: {fill}");
            fixture.wait(4 * A_WHILE);
            fixture.up(0);
            let calls = fixture.take();
            assert!(!calls.iter().any(|call| matches!(call, Key(..))), "{label}: {calls:?}");
        }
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

/// The compositor does not know that the keyboard, or the button that brings it back, covers a
/// window: each movement there has to take what is dragged from that window.
fn drags_do_not_go_through_the_keyboard() {
    let fixture = Fixture::with_keyboard();
    let calls = fixture.calls.clone();
    fixture.compositor().on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
    let drag_to = |position: LogicalPosition| {
        fixture.compositor().set_drag_x(position.x);
        fixture.compositor().set_drag_y(position.y);
        fixture.take()
    };
    let moved = |position: LogicalPosition, x, y| LogicalPosition::new(position.x + x, position.y + y);
    let kept_off = |calls: &[Call]| !calls.is_empty() && calls.iter().all(|call| *call == PointerLeft);

    let (key, hide) = (fixture.position_of("q"), fixture.position_of("Hide"));
    let above = moved(key, 0.0, -60.0);
    drag_to(key);
    assert_eq!(fixture.take(), [], "without a drag");
    drag_to(above);
    fixture.compositor().set_drag_active(true);
    assert_eq!(fixture.take(), [], "above the keyboard");
    // Onto a key, along the keys and down, and to what is between the keys.
    for position in [key, moved(key, 5.0, 0.0), moved(key, 5.0, 5.0), moved(key, 5.0, 27.0), hide] {
        assert!(kept_off(&drag_to(position)), "at {position:?}");
    }
    assert_eq!(drag_to(above), []);

    // It goes from below the pointer, and the button is there.
    drag_to(key);
    fixture.compositor().set_drag_active(false);
    fixture.tap("Hide");
    let button = fixture.position_of("Keyboard");
    fixture.compositor().set_drag_active(true);
    fixture.take();
    assert_eq!(drag_to(moved(key, 1.0, 0.0)), [], "where the keyboard was");
    for position in [button, moved(button, 50.0, 0.0), moved(button, 50.0, 20.0)] {
        assert!(kept_off(&drag_to(position)), "at {position:?}");
    }
    for (x, y) in [(70.0, 0.0), (-70.0, 0.0), (0.0, 30.0), (0.0, -30.0)] {
        assert_eq!(drag_to(moved(button, x, y)), [], "beside the button");
    }

    // The keyboard does not come to where the pointer is.
    drag_to(key);
    fixture.compositor().set_drag_active(false);
    fixture.tap("Keyboard");
    fixture.tap("Hide");
    fixture.compositor().set_drag_active(true);
    assert_eq!(fixture.take(), []);
    fixture.leave_field();
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(!fixture.shown());
    assert_eq!(fixture.take(), []);
}

/// What is dragged rests on a tab, and the window that opens has a text field in use: its keyboard would cover
/// the place to drop on.
fn keyboard_waits_for_the_end_of_a_drag() {
    for fill in [false, true] {
        for purpose in ["normal", "terminal"] {
            let fixture = in_mode(fill);
            fixture.compositor().set_drag_active(true);
            fixture.go_to(2, Some(purpose));
            fixture.wait(2 * A_WHILE);
            assert!(!fixture.shown(), "during the drag, full screen: {fill}");
            fixture.compositor().set_drag_active(false);
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "not after the drag, full screen: {fill}");

            // One that is there when a drag begins stays, also for another window with a text field.
            fixture.compositor().set_drag_active(true);
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "goes with a drag, full screen: {fill}");
            fixture.go_to(1, Some(purpose));
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "goes with a drag to another window, full screen: {fill}");
            fixture.compositor().set_drag_active(false);

            // The button brings none during a drag either, but it is not forgotten.
            fixture.tap("Hide");
            fixture.compositor().set_drag_active(true);
            fixture.tap("Keyboard");
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "called up during the drag, full screen: {fill}");
            fixture.compositor().set_drag_active(false);
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "called up in vain, full screen: {fill}");

            // Nobody wants it anymore by the end.
            fixture.leave_field();
            fixture.wait(A_WHILE);
            fixture.compositor().set_drag_active(true);
            fixture.enter_field(1, purpose);
            fixture.wait(A_WHILE);
            fixture.leave_field();
            fixture.compositor().set_drag_active(false);
            fixture.wait(A_WHILE);
            assert!(!fixture.shown(), "for no text field, full screen: {fill}");
        }
    }
}

/// Puts a finger on the first window, this far below its top.
fn finger_on_window(fixture: &Fixture, y: f32) {
    let (left, top) = fixture.place(1);
    let position = LogicalPosition::new(left + 30.0, top + y);
    fixture.fingers.borrow_mut().insert(0, position);
    fixture.take();
    fixture.touch(0, TouchPhase::Started, position);
    assert_eq!(of_the_pointer(fixture.take()), [PointerButton(true)], "the finger is not on the window");
}

/// A window that moved under the finger would have the selection run on. The text cursor goes with the finger.
fn window_stays_under_a_finger_that_selects_text() {
    for fill in [false, true] {
        for purpose in ["normal", "terminal"] {
            let case = format!("{purpose}, full screen: {fill}");
            let fixture = in_mode(fill);
            let place = fixture.place(1);
            // The press makes the keyboard come. Later it is there already, and the cursor was elsewhere.
            for shown in [false, true] {
                fixture.wait(A_WHILE);
                let place = if shown { fixture.place(1) } else { place };
                assert_eq!(fixture.shown(), shown);
                let on_screen = if shown { HIGH } else { LOW };
                finger_on_window(&fixture, on_screen);
                fixture.move_cursor(on_screen);
                fixture.enter_field(1, purpose);
                fixture.wait(A_WHILE);
                assert!(fixture.shown(), "no keyboard, {case}");
                assert_eq!(fixture.place(1), place, "moved for the keyboard, {case}");
                for line in 1..4 {
                    fixture.slide(0, 5.0, 16.0);
                    fixture.move_cursor(if shown { LOW } else { on_screen } + 10.0 * line as f32);
                    fixture.wait(A_WHILE);
                    assert_eq!(fixture.place(1), place, "moved with the finger, {case}");
                }
                assert_eq!(fixture.size_asked_for(1), None, "another size under the finger, {case}");
                fixture.up(0);
                fixture.wait(A_WHILE);
                assert_ne!(fixture.place(1), place, "stays behind the keyboard, {case}");
                assert_in_sight(&fixture, LOW + 30.0, &case);
                fixture.move_cursor(HIGH);
                fixture.wait(A_WHILE);
            }
        }
    }
}

/// On a low screen the window with a terminal gets the place of the tabs as well.
fn tabs_stay_while_a_finger_is_on_the_window() {
    let (fixture, place) = window_to_move_up(true);
    let tabs = |fixture: &Fixture| fixture.item(AccessibleRole::Button, "Close").is_some();
    assert!(tabs(&fixture), "no tabs");
    finger_on_window(&fixture, 100.0);
    fixture.enter_field(1, "terminal");
    fixture.wait(A_WHILE);
    assert!(fixture.shown());
    assert_eq!(fixture.place(1), place);
    assert!(tabs(&fixture), "a gap in the place of the tabs");
    fixture.up(0);
    fixture.wait(A_WHILE);
    assert!(!tabs(&fixture));
    assert!(fixture.place(1).1 < place.1, "not in the place of the tabs");
}

/// The text field goes while a finger is on its window, and with it the keyboard.
fn window_stays_under_a_finger_when_the_keyboard_goes() {
    for fill in [false, true] {
        let (fixture, place) = window_to_tap(fill);
        fixture.move_cursor(LOW);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        let lifted = fixture.place(1);
        assert_ne!(lifted, place);
        fixture.take();
        finger_on_window(&fixture, LOW - 100.0);
        fixture.leave_field();
        fixture.wait(A_WHILE);
        assert!(!fixture.shown());
        assert_eq!(fixture.place(1), lifted, "moved under the finger, full screen: {fill}");
        assert_eq!(fixture.size_asked_for(1), None);
        fixture.up(0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "not back, full screen: {fill}");
    }
}

/// On a narrow screen a floating window moves to a side as well.
fn window_stays_under_a_finger_on_a_narrow_screen() {
    let (fixture, place) = narrow_screen(20.0);
    finger_on_window(&fixture, 100.0);
    enter_field_at(&fixture, 600.0);
    assert!(fixture.shown());
    assert_eq!(fixture.place(1), place, "moved under the finger");
    fixture.up(0);
    fixture.wait(A_WHILE);
    assert_on_screen(&fixture, 600.0, "after the lift");
    assert_ne!(fixture.place(1), place);
}

/// In full screen mode a window that is larger than the area shows another part for its cursor.
fn part_of_a_window_stays_under_a_finger() {
    let fixture = window_in_parts();
    let place = fixture.place(1);
    finger_on_window(&fixture, 100.0);
    enter_field_in_part(&fixture, 500.0, 700.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), place, "another part under the finger");
    fixture.up(0);
    fixture.wait(A_WHILE);
    assert_ne!(fixture.place(1), place, "the part with the cursor is not shown");
}

/// winit on X11 tells of a mouse at the same place before every movement of a finger.
fn window_stays_under_a_finger_that_moves_a_mouse_along() {
    for fill in [false, true] {
        let (fixture, place) = window_to_tap(fill);
        finger_on_window(&fixture, LOW);
        fixture.move_cursor(LOW);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        for _ in 0..3 {
            fixture.fingers.borrow_mut().get_mut(&0).unwrap().y += 16.0;
            let position = fixture.fingers.borrow()[&0];
            fixture.send(WindowEvent::PointerMoved { position });
            fixture.slide(0, 0.0, 0.0);
            assert_eq!(fixture.place(1), place, "moved under the finger, full screen: {fill}");
        }
        fixture.up(0);
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW, "after the lift");
    }
}

/// The cursor goes along with the finger to a line that the edge between two parts goes through, which is then
/// shown whole.
fn line_on_the_edge_of_a_part_waits_for_the_finger() {
    let fixture = window_in_parts();
    go_to_the_last_part(&fixture);
    enter_field_in_part(&fixture, 700.0, 400.0);
    fixture.wait(A_WHILE);
    let (left, top) = fixture.place(1);
    let position = LogicalPosition::new(left + 700.0, top + 300.0);
    fixture.touch(0, TouchPhase::Started, position);
    fixture.set_cursor(700.0, 266.0, 16.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), (left, top), "moved under the finger");
    fixture.touch(0, TouchPhase::Ended, position);
    fixture.wait(A_WHILE);
    assert_part_shown(&fixture, 700.0, 266.0);
    assert_ne!(fixture.place(1), (left, top));
}

/// A long press opens a popup with a text field. It is moved into sight, and in full screen mode also to the right,
/// but not under the finger.
fn popup_with_a_text_field_waits_for_the_finger() {
    for fill in [false, true] {
        let (fixture, _) = window_to_move_up(fill);
        fixture.move_cursor(low_cursor(fill));
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        let place = fixture.place(1);
        let keys = top_of_keys(&fixture) + 54.0;
        let y = keys - place.1 - 40.0;
        finger_on_window(&fixture, y - 40.0);
        let popup = WaylandView { x: -50.0, y, width: 200.0, height: 100.0, popup: true, ..Default::default() };
        fixture.views(1).as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().push(popup);
        fixture.change(1, |toplevel| {
            (toplevel.input_x, toplevel.input_width) = (-50.0, SIZE.0 + 50.0);
            toplevel.input_height = toplevel.input_height.max(y + 100.0);
        });
        fixture.set_cursor(-20.0, y + 50.0, 16.0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "moved under the finger, full screen: {fill}");
        fixture.up(0);
        fixture.wait(A_WHILE);
        let (left, top) = fixture.place(1);
        assert_eq!(left - place.0, if fill { 50.0 } else { 0.0 }, "sideways, full screen: {fill}");
        assert!(top + y + 100.0 <= keys, "at {top}, the keyboard at {keys}, full screen: {fill}");
    }
}

/// A press beside a menu closes it. The window that was moved up for the menu goes back, and one that was not
/// asked to be lower because of it is asked now, but not under the finger.
fn window_stays_under_a_finger_that_closes_a_menu() {
    for fill in [false, true] {
        let fixture = called_up(fill);
        let place = fixture.place(1);
        let y = top_of_keys(&fixture) - place.1 - 50.0;
        fixture.tap("a");
        open_popup_at(&fixture, y, 100.0);
        fixture.wait(A_WHILE);
        let lifted = fixture.place(1);
        assert!(lifted.1 < place.1);
        finger_on_window(&fixture, y - 60.0);
        fixture.close_popup(1);
        fixture.change(1, |toplevel| toplevel.input_height = SIZE.1);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), lifted, "moved under the finger, full screen: {fill}");
        fixture.up(0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(1), place, "not back, full screen: {fill}");
    }

    // The menu took the text field and with it the keyboard: a window that fills the area gets its height back.
    let (fixture, _) = window_to_tap(true);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    fixture.open_popup(1);
    fixture.leave_field();
    fixture.wait(A_WHILE);
    fixture.take();
    finger_on_window(&fixture, 150.0);
    fixture.close_popup(1);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1), None, "under the finger");
    fixture.up(0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1).map(|size| size.1), Some(SCREEN.1 - 52.0));

    let fixture = Fixture::new();
    fixture.open_popup(1);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    let ask = |expected| {
        assert_eq!(fixture.size_asked_for(1), None, "with a menu");
        finger_on_window(&fixture, 150.0);
        fixture.close_popup(1);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.size_asked_for(1), None, "under the finger");
        fixture.up(0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.size_asked_for(1), Some(expected));
    };
    ask((SIZE.0, ABOVE_KEYS));
    draw(&fixture, ABOVE_KEYS, 0.0);
    fixture.open_popup(1);
    fixture.tap("Hide");
    fixture.wait(A_WHILE);
    ask(SIZE);
}

/// A browser whose field is pressed for longer than the keyboard takes keeps its height all the same.
fn field_without_a_cursor_that_is_pressed_for_long() {
    for fill in [false, true] {
        let (fixture, place) = window_to_tap(fill);
        finger_on_window(&fixture, LOW);
        enter_field_without_a_cursor(&fixture, 1, "normal");
        fixture.wait(2 * A_WHILE);
        assert!(fixture.shown());
        assert_eq!(fixture.place(1), place);
        fixture.up(0);
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW, "after the lift");
        let height = fixture.size_asked_for(1).map(|size| size.1);
        assert!(height.is_none_or(|height| fill && height == SCREEN.1 - 52.0), "made {height:?} high");
    }
}

/// A window that its client has moved with the finger stays where that ends, whatever was to move it before.
fn window_dragged_by_a_finger_stays_there() {
    let (fixture, _) = window_to_tap(false);
    fixture.move_cursor(HIGH);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    let place = fixture.place(1);
    finger_on_window(&fixture, 10.0);
    fixture.move_cursor(LOW);
    fixture.change(1, |toplevel| toplevel.moving = true);
    fixture.slide(0, 0.0, 40.0);
    fixture.up(0);
    fixture.change(1, |toplevel| toplevel.moving = false);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1), (place.0, place.1 + 40.0));
    // Typing brings the text field back.
    fixture.move_cursor(LOW + 16.0);
    fixture.wait(A_WHILE);
    assert_in_sight(&fixture, LOW + 16.0, "after typing");
}

/// However the touch ends, the window follows its text cursor afterwards.
fn no_window_is_stuck_after_a_finger() {
    use TouchPhase::*;
    // What the fingers do after the first one is down, and where: on the window, on the other one or beside both.
    let beside = LogicalPosition::new(5.0, 5.0);
    type Step = (i32, TouchPhase, Option<LogicalPosition>);
    let endings: [(&str, &[Step]); 11] = [
        ("lifted", &[(0, Ended, None)]),
        ("lifted beside the window", &[(0, Moved, Some(beside)), (0, Ended, Some(beside))]),
        ("cancelled", &[(0, Cancelled, None)]),
        ("second finger, first lifted first", &[(1, Started, None), (0, Ended, None), (1, Ended, None)]),
        ("second finger, second lifted first", &[(1, Started, None), (1, Ended, None), (0, Ended, None)]),
        ("second finger beside", &[(1, Started, Some(beside)), (0, Ended, None), (1, Ended, Some(beside))]),
        ("second finger beside, lifted", &[(1, Started, Some(beside)), (1, Ended, Some(beside)), (0, Ended, None)]),
        ("second finger, both cancelled", &[(1, Started, None), (0, Cancelled, None), (1, Cancelled, None)]),
        ("second finger, cancelled first", &[(1, Started, None), (1, Cancelled, None), (0, Cancelled, None)]),
        (
            "gesture",
            &[
                (1, Started, Some(beside)),
                (0, Moved, Some(LogicalPosition::new(600.0, 300.0))),
                (0, Ended, None),
                (1, Ended, Some(beside)),
            ],
        ),
        (
            "gesture, cancelled",
            &[
                (1, Started, Some(beside)),
                (0, Moved, Some(LogicalPosition::new(600.0, 300.0))),
                (0, Cancelled, None),
                (1, Cancelled, None),
            ],
        ),
    ];
    for fill in [false, true] {
        for (name, steps) in endings {
            let case = format!("{name}, full screen: {fill}");
            let (fixture, place) = window_to_tap(fill);
            finger_on_window(&fixture, LOW - 100.0);
            fixture.move_cursor(LOW);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            assert_eq!(fixture.place(1), place, "{case}");
            let first = fixture.fingers.borrow()[&0];
            for &(finger, phase, position) in steps {
                let on_window = LogicalPosition::new(first.x + 60.0 * finger as f32, first.y);
                fixture.touch(finger, phase, position.unwrap_or(on_window));
            }
            fixture.wait(A_WHILE);
            assert_in_sight(&fixture, LOW, &case);
            fixture.move_cursor(HIGH);
            fixture.wait(A_WHILE);
            assert_in_sight(&fixture, HIGH, &case);
        }

        // Its window is minimized with the finger on it, and comes back.
        let case = format!("minimized, full screen: {fill}");
        let (fixture, _) = window_to_tap(fill);
        finger_on_window(&fixture, LOW - 100.0);
        fixture.change(1, |toplevel| (toplevel.minimized, toplevel.activated) = (true, false));
        fixture.go_to(2, None);
        fixture.wait(A_WHILE);
        fixture.up(0);
        fixture.move_cursor(LOW);
        fixture.go_to(1, Some("normal"));
        fixture.wait(A_WHILE);
        assert_in_sight(&fixture, LOW, &case);

        // Its window closes, and the other one goes on.
        let (fixture, _) = window_to_tap(fill);
        let place = fixture.place(2);
        finger_on_window(&fixture, LOW - 100.0);
        fixture.toplevels.remove(1);
        fixture.move_cursor(LOW);
        fixture.go_to(2, Some("normal"));
        fixture.wait(A_WHILE);
        let moved = fixture.place(2);
        assert!(fixture.shown() && moved != place, "closed, full screen: {fill}");
        fixture.up(0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.place(2), moved, "closed, full screen: {fill}");
    }
}

/// Ids count up with every window, so they get large. A length is an `f32`, which has no whole number
/// for each id above 16777216: the keyboard called up for one window must not take another whose id
/// comes to the same for its own.
fn keyboard_called_up_tells_large_ids_apart() {
    for fill in [false, true] {
        let ids = [(16777217, 16777216), (2147483646, 2147483647), (2147483647, 2147483646)];
        for (called_for, other) in ids {
            let case = format!("called up for {called_for}, full screen mode: {fill}");
            let fixture = in_mode(fill);
            for id in [other, called_for] {
                fixture.toplevels.push(toplevel(id));
                fixture.settle();
            }
            fixture.go_to(called_for, None);
            fixture.wait(A_WHILE);
            assert_eq!(fixture.sent("Keyboard"), [], "{case}");
            fixture.wait(A_WHILE);
            fixture.assert_sends_keys();

            // What the keyboard was called up for has another window's keys to keep.
            fixture.go_to(other, None);
            assert_keys_go_nowhere(&fixture);
            fixture.wait(A_WHILE);
            fixture.assert_only_the_button();
            fixture.go_to(called_for, None);
            fixture.wait(A_WHILE);
            fixture.assert_sends_keys();
        }
    }
}

/// What the keys of the letters type when they are held, in the order it is shown, without Shift and
/// with it. The letter of the key itself is among them.
const VARIANTS: &[(&str, &str, &str)] = &[
    ("a", "aäáàåâąæ", "AÄÁÀÅÂĄÆ"),
    ("c", "cçćč", "CÇĆČ"),
    ("d", "ďdð", "ĎDÐ"),
    ("e", "ęèeéêëě", "ĘÈEÉÊËĚ"),
    ("g", "gğ", "GĞ"),
    ("i", "ïîiíı", "ÏÎIÍİ"),
    ("l", "łl", "ŁL"),
    ("n", "ńnñň", "ŃNÑŇ"),
    ("o", "œøôóoö", "ŒØÔÓOÖ"),
    ("r", "rř", "RŘ"),
    ("s", "sßśšş", "SẞŚŠŞ"),
    ("t", "þtť", "ÞTŤ"),
    ("u", "ůùuüúû", "ŮÙUÜÚÛ"),
    ("y", "yýÿ", "YÝŸ"),
    ("z", "zżźž", "ZŻŹŽ"),
];

/// Longer than a finger has to stay on a letter to see its variants.
const HOLD: Duration = Duration::from_millis(520);

/// How far it is from one key to the next.
fn key_step(fixture: &Fixture) -> f32 {
    fixture.position_of("w").x - fixture.position_of("q").x
}

/// Whether this is shown to choose from. No key has such a label.
fn offered(fixture: &Fixture, variant: &str) -> bool {
    fixture.find_as(AccessibleRole::Text, variant).is_some()
}

/// Hold the letter, slide to the variant, lift: one touch for each.
fn held_letters_have_variants() {
    for screen in [SCREEN, (800.0, 480.0), NARROW] {
        let fixture = Fixture::with_keyboard();
        fixture.ui.window().set_size(LogicalSize::new(screen.0, screen.1));
        fixture.wait(A_WHILE);
        fixture.take();
        let step = key_step(&fixture);
        for (key, lower, upper) in VARIANTS {
            for (shift, variants) in [(false, lower), (true, upper)] {
                let key = if shift { key.to_uppercase() } else { key.to_string() };
                let at = variants.chars().position(|variant| variant.to_string() == key).unwrap();
                for (index, variant) in variants.chars().enumerate() {
                    if shift {
                        fixture.tap("Shift");
                    }
                    fixture.down(0, &key);
                    fixture.wait(HOLD);
                    for other in variants.chars() {
                        let place = fixture.find_as(AccessibleRole::Text, &other.to_string());
                        let x = place.unwrap_or_else(|| panic!("no {other} on {screen:?}")).x;
                        assert!(x > step / 2.0 && x < screen.0 - step / 2.0, "{other} is at {x} on {screen:?}");
                    }
                    assert_eq!(fixture.take(), [], "{key} typed before the finger was lifted");
                    fixture.slide(0, (index as f32 - at as f32) * step, 0.0);
                    fixture.up(0);
                    assert_eq!(fixture.typed(), variant.to_string());
                    assert!(variant.is_ascii() || !offered(&fixture, &variant.to_string()), "{variant} is still there");
                }
            }
        }
    }
}

/// For Spanish. These are for one of them, too: the page stays.
fn held_question_mark() {
    let fixture = Fixture::with_keyboard();
    let step = key_step(&fixture);
    fixture.tap("?123");
    for (key, variant) in [("?", "¿"), ("!", "¡")] {
        assert_eq!(fixture.tap(key), [text(key)]);
        fixture.down(0, key);
        fixture.wait(HOLD);
        fixture.slide(0, -step, 0.0);
        fixture.up(0);
        assert_eq!(fixture.typed(), variant);
    }
}

/// Lifted where it was pressed, however late, a finger types the letter of the key, and so it does
/// when it slides off without having waited for the variants. Nobody holds a finger perfectly still.
fn held_letter_without_a_choice() {
    let fixture = Fixture::with_keyboard();
    let step = key_step(&fixture);
    fixture.down(0, "e");
    fixture.wait(4 * A_WHILE);
    fixture.slide(0, 0.4 * step, 10.0);
    fixture.up(0);
    assert_eq!(fixture.typed(), "e");

    // There and back.
    fixture.down(0, "e");
    fixture.wait(HOLD);
    fixture.slide(0, step, 0.0);
    fixture.slide(0, -step, 0.0);
    fixture.up(0);
    assert_eq!(fixture.typed(), "e");

    // Further than there are variants.
    fixture.down(0, "z");
    fixture.wait(HOLD);
    fixture.slide(0, 7.0 * step, 0.0);
    fixture.up(0);
    assert_eq!(fixture.typed(), "ž");

    fixture.down(0, "e");
    fixture.slide(0, step, 0.0);
    fixture.wait(A_WHILE);
    assert!(!offered(&fixture, "é"));
    fixture.up(0);
    assert_eq!(fixture.typed(), "e");
}

/// A second finger ends the choice of the first, and its own letter comes after it.
fn second_finger_while_choosing() {
    let fixture = Fixture::with_keyboard();
    let step = key_step(&fixture);
    fixture.down(0, "e");
    fixture.wait(HOLD);
    fixture.slide(0, step, 0.0);
    fixture.down(1, "a");
    assert_eq!(fixture.typed(), "é");
    assert!(!offered(&fixture, "ê"));
    fixture.up(0);
    fixture.up(1);
    assert_eq!(fixture.typed(), "a");
    assert_eq!(fixture.tap("Backspace"), key(Key::Backspace));
}

/// Letters that wait for the finger to be lifted stay in order with those that do not.
fn overlapping_letters_with_variants_and_without() {
    let fixture = Fixture::with_keyboard();
    let word = "aebcxsmzok";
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

/// A letter that is chosen must not end up in what comes after its text field.
fn choice_ends_with_its_text_field() {
    type Change = fn(&Fixture);
    let changes: [(&str, Change); 5] = [
        ("no text field", |fixture| fixture.leave_field()),
        ("another window", |fixture| fixture.enter_field(2, "normal")),
        ("digits", |fixture| fixture.enter_field(1, "number")),
        ("an input method", |fixture| fixture.compositor().set_input_method_connected(true)),
        // For a touch that is cancelled Slint says that the finger was lifted.
        ("a press that is cancelled", |fixture| fixture.send(WindowEvent::PointerExited)),
    ];
    for (name, change) in changes {
        let fixture = Fixture::with_keyboard();
        fixture.down(0, "e");
        fixture.wait(HOLD);
        assert!(offered(&fixture, "é"));
        change(&fixture);
        fixture.settle();
        assert!(!offered(&fixture, "é"), "{name}");
        fixture.up(0);
        fixture.wait(A_WHILE);
        let calls = fixture.take();
        assert!(!calls.iter().any(|call| matches!(call, CommitText(_) | Key(..))), "{name}: {calls:?}");
    }
}

/// The keymap of the clients may have no key for them, so they are not offered where keys are sent.
fn no_variants_where_keys_are_sent() {
    let fixture = by_keys();
    for (key, variants, _) in VARIANTS {
        fixture.down(0, key);
        assert_eq!(fixture.take(), letter(key), "it does not wait");
        fixture.wait(HOLD);
        for variant in variants.chars().filter(|variant| !variant.is_ascii()) {
            assert!(!offered(&fixture, &variant.to_string()), "{variant}");
        }
        fixture.slide(0, key_step(&fixture), 0.0);
        fixture.up(0);
        assert_eq!(fixture.take(), [], "{key}");
    }
}

/// The windows make no more room for it.
fn choosing_changes_no_window() {
    let fixture = Fixture::with_keyboard();
    fixture.full_screen();
    let place = fixture.place(1);
    fixture.down(0, "e");
    fixture.wait(A_WHILE);
    assert!(offered(&fixture, "é"));
    assert_eq!((fixture.take(), fixture.place(1)), (vec![], place));
    fixture.up(0);
}

/// A finger of a second hand on "Edit": the letter that waits comes before the page changes, and
/// nothing of it is left for the keys of that page.
fn edit_page_while_choosing() {
    let [ctrl_down, ctrl_up] = key(Key::Control);
    let [down, up] = letter("c");
    for (held, typed) in [(A_MOMENT, "e"), (HOLD, "é")] {
        let fixture = Fixture::with_keyboard();
        let step = key_step(&fixture);
        fixture.down(0, "e");
        fixture.wait(held);
        if held == HOLD {
            fixture.slide(0, step, 0.0);
        }
        fixture.down(1, "Edit");
        assert_eq!(fixture.typed(), typed);
        assert!(!offered(&fixture, "é"));
        // Slint tells about the second finger when the first is lifted.
        fixture.up(0);
        fixture.wait(A_WHILE);
        assert!(fixture.find("Copy").is_some());
        fixture.up(1);
        assert_eq!(fixture.take(), []);
        assert_eq!(fixture.sent("Copy"), [ctrl_down.clone(), down.clone(), up.clone(), ctrl_up.clone()]);
    }
}

/// What was typed opens a list that takes the keys, like that of Qt, and with them the text field.
fn open_list_by_typing(fixture: &Fixture) {
    fixture.leave_field();
    fixture.wait(A_MOMENT);
    open_popup_at(fixture, 120.0, 100.0);
    fixture.wait(A_WHILE);
}

/// It closes, and the client tells of its text field again, with the cursor in this row.
fn close_list_of_completions(fixture: &Fixture, purpose: &str, cursor: f32) {
    fixture.close_popup(1);
    fixture.wait(A_MOMENT);
    fixture.cursor.set(cursor);
    fixture.enter_field(1, purpose);
    fixture.wait(A_WHILE);
}

/// The list of completions of Qt takes the keys, and with them the text field, when the first letter is
/// typed. It passes on what comes as keys.
fn keyboard_stays_for_a_list_of_completions() {
    for fill in [false, true] {
        let case = format!("full screen mode: {fill}");
        let fixture = in_mode(fill);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        assert_eq!(fixture.sent("a"), [text("a")]);
        for _ in 0..2 {
            open_list_by_typing(&fixture);
            assert!(fixture.shown(), "the keyboard went with the first letter, {case}");
            assert_eq!(fixture.rows(), 4, "the keys have moved, {case}");
            assert_eq!(fixture.sent("p"), letter("p"));
            assert_eq!(fixture.sent("Backspace"), key(Key::Backspace));
            // A finger on the list does not make the keyboard go.
            fixture.tap_window(1);
            fixture.wait(A_WHILE);
            assert!(fixture.shown(), "gone with a tap on the list, {case}");
            assert_eq!(fixture.sent("p"), letter("p"));

            close_list_of_completions(&fixture, "normal", 100.0);
            fixture.assert_types_text();
        }

        // The list closes, and there is no text field after it.
        open_list_by_typing(&fixture);
        fixture.close_popup(1);
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();

        // A terminal goes on with keys alone, and a window without text fields as before.
        fixture.enter_field(1, "terminal");
        fixture.wait(A_WHILE);
        assert_eq!(fixture.sent("a"), [text("a")]);
        open_list_by_typing(&fixture);
        fixture.assert_sends_keys();
        close_list_of_completions(&fixture, "terminal", 100.0);
        assert_eq!(fixture.sent("a"), [text("a")], "{case}");
        let fixture = by_keys_in(fill);
        fixture.sent("a");
        open_list_by_typing(&fixture);
        fixture.assert_sends_keys();
        fixture.close_popup(1);
        fixture.wait(A_WHILE);
        fixture.assert_sends_keys();
    }
}

/// What a press opens, or Return, is no list of completions: the keyboard goes with the text field.
fn keyboard_goes_for_other_popups() {
    for fill in [false, true] {
        for by_press in [true, false] {
            let fixture = in_mode(fill);
            fixture.enter_field(1, "normal");
            fixture.wait(A_WHILE);
            fixture.sent("a");
            if by_press {
                fixture.tap_window(1);
            } else {
                fixture.sent("Return");
            }
            open_list_by_typing(&fixture);
            assert!(!fixture.shown(), "it types into a menu, by_press: {by_press}, full screen mode: {fill}");
            close_list_of_completions(&fixture, "normal", 100.0);
            fixture.assert_types_text();
        }

        // Nor is what opens long after the text field went, or in a window that is used next.
        let fixture = in_mode(fill);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        fixture.sent("a");
        fixture.leave_field();
        fixture.wait(A_WHILE);
        fixture.open_popup(1);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "it comes for a popup, full screen mode: {fill}");
        fixture.close_popup(1);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        fixture.sent("a");
        fixture.go_to(2, None);
        fixture.open_popup(2);
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "it types into another window, full screen mode: {fill}");
    }
}

/// The page stays when a list opens or closes, whatever it is, or the next tap would hit another key.
fn list_opened_by_typing_leaves_the_edit_page() {
    let [ctrl_down, ctrl_up] = key(Key::Control);
    let [down, up] = letter("v");
    let paste = [ctrl_down, down, up, ctrl_up];
    let fixture = Fixture::with_keyboard();
    fixture.tap("Edit");
    let place = fixture.position_of("Paste");
    assert_eq!(fixture.sent("Paste"), paste);
    open_list_by_typing(&fixture);
    assert_eq!(fixture.find("Paste"), Some(place), "with the list");
    assert_eq!(fixture.sent("Paste"), paste);
    assert_eq!(fixture.sent("←"), key(Key::LeftArrow));
    close_list_of_completions(&fixture, "normal", 100.0);
    assert_eq!(fixture.find("Paste"), Some(place), "after the list");

    let fixture = Fixture::new();
    fixture.enter_field(1, "number");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.sent("1"), [text("1")]);
    open_list_by_typing(&fixture);
    assert!(fixture.has_digits_only(), "with the list");
    assert_eq!(fixture.sent("1"), letter("1"));
    close_list_of_completions(&fixture, "number", 100.0);
    assert!(fixture.has_digits_only(), "after the list");
    assert_eq!(fixture.sent("1"), [text("1")]);
}

/// The window is where it was moved for the text cursor all the time, and is asked for no other size.
fn list_opened_by_typing_moves_no_window() {
    let assert_still = |fixture: &Fixture, cursor: f32, case: &str| {
        fixture.sent("a");
        let place = fixture.place(1);
        fixture.take();
        let still = |when: &str| {
            for _ in 0..50 {
                fixture.wait(Duration::from_millis(20));
                assert_eq!(fixture.place(1), place, "{when}, {case}");
            }
            assert_eq!(fixture.take(), [], "{when}, {case}");
            assert!(fixture.shown(), "{when}, {case}");
        };
        fixture.leave_field();
        for _ in 0..5 {
            fixture.wait(Duration::from_millis(20));
            assert_eq!(fixture.place(1), place, "before the list, {case}");
        }
        open_popup_at(fixture, cursor + 20.0, 100.0);
        still("with the list");
        fixture.sent("b");
        still("typing on");
        fixture.close_popup(1);
        fixture.wait(A_MOMENT);
        assert_eq!(fixture.place(1), place, "right after the list, {case}");
        // At its place in the window, which may be another part than the first.
        let (x, y) = if case == "in a part" { (700.0, cursor) } else { (20.0, cursor) };
        enter_field_in_part(fixture, x, y);
        still("after the list");
    };
    for fill in [false, true] {
        let (fixture, place) = window_to_move_up(fill);
        fixture.move_cursor(low_cursor(fill));
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        assert!(fixture.place(1).1 < place.1, "not moved up");
        assert_still(&fixture, low_cursor(fill), &format!("full screen mode: {fill}"));
    }
    // To the side.
    let (fixture, place) = narrow_screen(600.0);
    assert!(fixture.place(1).0 < place.0, "not moved to the side");
    fixture.sent("a");
    let moved = fixture.place(1);
    open_list_by_typing(&fixture);
    assert_eq!(fixture.place(1), moved, "to the side");
    // The cursor is in a line that the edge between two parts goes through.
    let fixture = window_in_parts();
    go_to_the_last_part(&fixture);
    enter_field_in_part(&fixture, 700.0, 266.0);
    fixture.wait(A_WHILE);
    assert_still(&fixture, 266.0, "in a part");
}

/// Such a list opens over content that is moved up in its window, which must not cover the tabs then.
fn tabs_stay_in_reach_with_a_list_that_takes_the_text_field() {
    let fixture = Fixture::new();
    fixture.ui.global::<Launcher>().on_window_name(|title, _| title);
    fixture.ui.window().set_size(LogicalSize::new(800.0, 480.0));
    fixture.full_screen();
    fixture.change(2, |toplevel| toplevel.title = "Other".into());
    draw(&fixture, 428.0, 0.0);
    fixture.move_cursor(300.0);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    let place = fixture.place(1);
    assert!(place.1 < 0.0, "not moved up");
    fixture.sent("a");
    open_list_by_typing(&fixture);
    assert!(fixture.shown());
    assert_eq!(fixture.place(1), place);
    let activated = Rc::new(Cell::new(0));
    let told = activated.clone();
    fixture.compositor().on_activate(move |id| told.set(id));
    let tab = fixture.find_as(AccessibleRole::Text, "Other").expect("no tab");
    fixture.click_at(tab);
    assert_eq!(activated.get(), 2, "the window is over the tabs");
}

/// Hide over a list of completions counts for the text field the list belongs to. The client tells of that anew
/// when the list closes, maybe before it says where the cursor is.
fn put_away_over_a_list_opened_by_typing() {
    let hidden = || {
        let fixture = Fixture::with_keyboard();
        fixture.tap("a");
        open_list_by_typing(&fixture);
        assert_eq!(fixture.tap("Hide"), []);
        fixture.wait(A_WHILE);
        fixture.assert_only_the_button();
        fixture
    };
    let row = 100.0;
    for late in [false, true] {
        for (cursor, back) in [(row, false), (row + 60.0, true)] {
            let fixture = hidden();
            if late {
                fixture.close_popup(1);
                fixture.compositor().set_text_input_toplevel(1);
                fixture.compositor().set_text_input_active(true);
                fixture.wait(A_MOMENT);
                fixture.move_cursor(cursor);
                fixture.wait(A_WHILE);
            } else {
                close_list_of_completions(&fixture, "normal", cursor);
            }
            assert_eq!(fixture.shown(), back, "cursor at {cursor}, told late: {late}");
        }
    }

    // A window that fills the area gets higher when the keyboard goes, and the row of the text field with it, unless
    // that is at the top.
    for (cursor, after, back) in [(466.0, 688.0, false), (100.0, 100.0, false), (466.0, 560.0, true)] {
        let fixture = in_mode(true);
        draw(&fixture, 526.0, 0.0);
        fixture.move_cursor(cursor);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        fixture.sent("a");
        open_list_by_typing(&fixture);
        fixture.tap("Hide");
        fixture.wait(A_MOMENT);
        draw(&fixture, 748.0, 0.0);
        fixture.wait(A_WHILE);
        close_list_of_completions(&fixture, "normal", after);
        assert_eq!(fixture.shown(), back, "in full screen mode, from {cursor} to {after}");
    }

    // The next text field has nothing to do with that, wherever it is.
    let fixture = hidden();
    fixture.close_popup(1);
    fixture.wait(A_WHILE);
    fixture.enter_field(1, "normal");
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard for a text field long after the list");
    let fixture = hidden();
    fixture.close_popup(1);
    fixture.go_to(2, Some("normal"));
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard for the text field of another window");

    // Called up again over the list, it stays, with the keys where they were.
    let fixture = hidden();
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.rows(), 4);
    assert_eq!(fixture.sent("a"), letter("a"));
    close_list_of_completions(&fixture, "normal", row);
    assert!(fixture.shown(), "the button does not end hiding");
    fixture.assert_types_text();
}

/// The button had called up the keyboard before the window told of a text field. Lists of completions change as
/// little then, and Hide over one lasts. Only when the text field is gone for good the keys are back.
fn list_opened_by_typing_after_the_keyboard_was_called_up() {
    for fill in [false, true] {
        for purpose in ["normal", "number", "terminal"] {
            let case = format!("full screen mode: {fill}, {purpose}");
            let typing = || {
                let fixture = by_keys_in(fill);
                fixture.enter_field(1, purpose);
                fixture.wait(A_WHILE);
                fixture
            };
            let fixture = typing();
            let rows = if purpose == "terminal" { 5 } else { 4 };
            let sample = if purpose == "number" { "1" } else { "b" };
            let assert_same = |when: &str| {
                assert!(fixture.shown(), "gone {when}, {case}");
                assert_eq!(fixture.has_digits_only(), purpose == "number", "{when}, {case}");
                if purpose != "number" {
                    assert_eq!(fixture.rows(), rows, "{when}, {case}");
                }
            };
            assert_same("before the list");
            assert_eq!(fixture.sent(sample), [text(sample)]);
            let place = fixture.place(1);
            for _ in 0..2 {
                fixture.leave_field();
                assert_same("right after the text field");
                fixture.wait(A_MOMENT);
                assert_same("before the list opens");
                open_popup_at(&fixture, 120.0, 100.0);
                fixture.wait(A_WHILE);
                assert_same("with the list");
                assert_eq!(fixture.place(1), place, "with the list, {case}");
                assert_eq!(fixture.sent(sample), letter(sample), "{case}");
                fixture.close_popup(1);
                fixture.wait(A_MOMENT);
                assert_same("right after the list");
                fixture.enter_field(1, purpose);
                fixture.wait(A_WHILE);
                assert_same("after the list");
                assert_eq!(fixture.sent(sample), [text(sample)], "{case}");
            }

            // The text field does not come back, after a list or without one.
            open_list_by_typing(&fixture);
            fixture.close_popup(1);
            fixture.wait(A_WHILE);
            fixture.assert_sends_keys();
            fixture.enter_field(1, purpose);
            fixture.wait(A_WHILE);
            fixture.sent(sample);
            fixture.leave_field();
            fixture.wait(A_WHILE);
            fixture.assert_sends_keys();

            let fixture = typing();
            fixture.sent(sample);
            open_list_by_typing(&fixture);
            assert_eq!(fixture.sent("Hide"), [], "{case}");
            fixture.wait(A_WHILE);
            fixture.assert_only_the_button();
            close_list_of_completions(&fixture, purpose, 100.0);
            fixture.assert_only_the_button();
        }

        // The page for editing goes with the text field, but not for a list.
        let fixture = by_keys_in(fill);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        fixture.tap("Edit");
        fixture.sent("Paste");
        open_list_by_typing(&fixture);
        assert!(fixture.find("Paste").is_some(), "gone with the list, full screen mode: {fill}");
        fixture.close_popup(1);
        fixture.wait(A_WHILE);
        fixture.assert_sends_keys();
    }

    // A letter that waits when the text field goes is for the list, and for nothing else.
    for list in [true, false] {
        let fixture = by_keys_in(false);
        fixture.enter_field(1, "normal");
        fixture.wait(A_WHILE);
        fixture.sent("b");
        fixture.down(0, "e");
        fixture.leave_field();
        fixture.wait(A_MOMENT);
        if list {
            fixture.open_popup(1);
        }
        fixture.wait(A_WHILE);
        let mut calls = fixture.take();
        if !list {
            // It gets keys again, and nobody knows where they end up.
            assert_eq!(calls.pop(), Some(Resize(1, SIZE.0, ABOVE_KEYS)));
        }
        assert_eq!(calls, [], "typed before the finger was lifted, list: {list}");
        fixture.up(0);
        assert_eq!(fixture.take(), if list { letter("e").to_vec() } else { vec![] }, "list: {list}");
    }
}

/// The list opens for one letter while the finger is still on the next, which has variants. There are none for
/// keys, so it is typed as it is.
fn list_opens_while_a_letter_waits() {
    for held in [Duration::ZERO, HOLD] {
        let fixture = Fixture::with_keyboard();
        fixture.tap("b");
        fixture.down(0, "e");
        fixture.wait(held);
        fixture.leave_field();
        fixture.wait(A_MOMENT);
        fixture.open_popup(1);
        fixture.wait(A_WHILE);
        assert!(!offered(&fixture, "é"), "variants where keys are sent");
        assert_eq!(fixture.take(), [], "typed before the finger was lifted");
        fixture.up(0);
        assert_eq!(fixture.take(), letter("e"), "held for {held:?}");
        assert!(fixture.shown());
    }
}

/// Text arrives in a terminal, so it gets the variants too. With Ctrl keys are sent, for which there are none.
fn held_letters_of_a_terminal() {
    let [ctrl_down, ctrl_up] = key(Key::Control);
    let fixture = Fixture::new();
    fixture.enter_field(1, "terminal");
    fixture.wait(A_WHILE);
    let step = key_step(&fixture);
    fixture.take();
    fixture.down(0, "e");
    fixture.wait(HOLD);
    assert!(offered(&fixture, "é"));
    fixture.slide(0, step, 0.0);
    fixture.up(0);
    assert_eq!(fixture.typed(), "é");
    assert_eq!(fixture.tap("e"), [text("e")]);

    fixture.tap("Ctrl");
    fixture.down(0, "e");
    let [down, up] = letter("e");
    assert_eq!(fixture.take(), [ctrl_down, down, up, ctrl_up], "it waits");
    fixture.wait(HOLD);
    assert!(!offered(&fixture, "é"));
    fixture.up(0);
    assert_eq!(fixture.take(), []);
}

/// A tap on another text field brings the keyboard back that was put away, also while "Scroll" is on. And what
/// is known about popups ends with them: a client that tells a wide text cursor has a text field and not the
/// list of a combo box, which only a popup can be.
fn text_field_has_the_keyboard_after_a_scrolling_finger_and_a_menu() {
    let fixture = put_away();
    fixture.tap("Scroll");
    fixture.tap_window(1);
    fixture.wait(A_MOMENT);
    fixture.move_cursor(140.0);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard after a tap on a text field");

    let fixture = Fixture::with_keyboard();
    fixture.compositor().set_text_input_width(200.0);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard for a wide cursor");
    fixture.open_popup(1);
    fixture.wait(A_WHILE);
    assert!(!fixture.shown(), "a keyboard for the list of a combo box");
    fixture.close_popup(1);
    fixture.wait(A_WHILE);
    assert!(fixture.shown(), "no keyboard for a wide cursor after a popup");
}

/// The size a window is asked to have beside the list of a small screen: as wide as is of use, but no wider
/// than the screen, and only in full screen mode, where a tap on its tab shows the rest. It ends where the
/// keyboard begins there, as the two keys for fingers are beside it.
fn window_is_asked_for_a_size_that_can_be_seen() {
    for (screen, fill, expected) in [(320.0, true, 320.0), (480.0, true, 340.0), (480.0, false, 102.0)] {
        let fixture = Fixture::new();
        fixture.ui.window().set_size(LogicalSize::new(screen, 800.0));
        fixture.wait(A_WHILE);
        fixture.take();
        if fill {
            // The window is above the switch on the smallest screen.
            fixture.ui.set_fill_mode(true);
        } else {
            fixture.change(1, |toplevel| toplevel.maximized = true);
        }
        fixture.wait(A_WHILE);
        let (width, _) = fixture.size_asked_for(1).expect("no size was asked for");
        assert_eq!(width, expected, "screen {screen}, full screen mode {fill}");
        if fill {
            let calls = fixture.tap("Keyboard");
            let height = calls.iter().rev().find_map(|call| match call {
                Resize(1, _, height) => Some(*height),
                _ => None,
            });
            let bottom = fixture.place(1).1 + height.expect("no size was asked for");
            // The first row of keys, below the edge of the keyboard.
            assert_eq!(bottom, fixture.position_of("Esc").y - 30.0, "screen {screen}");
        }
    }
}

/// A cursor can get out of sight without moving in its window: when the screen gets narrower, and when the
/// window gets as wide as its client has said the cursor is. It is brought to the middle of the screen,
/// where there is room to type on. But nothing moves away from a finger that drags an edge of the window.
fn window_shows_its_cursor_after_a_change_of_size() {
    let fixture = Fixture::new();
    enter_field_at(&fixture, 500.0);
    fixture.wait(A_WHILE);
    let place = fixture.place(1);
    assert!(fixture.shown());
    fixture.ui.window().set_size(LogicalSize::new(NARROW.0, NARROW.1));
    fixture.wait(A_WHILE);
    assert!(place.0.min(NARROW.0 - 120.0) + 500.0 > NARROW.0, "in sight without a move");
    assert_eq!(fixture.place(1).0 + 500.0, NARROW.0 / 2.0);

    let grow = |fixture: &Fixture, width| {
        fixture.change(1, |toplevel| (toplevel.width, toplevel.input_width) = (width, width))
    };
    for resizing in [false, true] {
        let fixture = Fixture::new();
        fixture.ui.window().set_size(LogicalSize::new(NARROW.0, NARROW.1));
        grow(&fixture, 100.0);
        fixture.settle();
        enter_field_at(&fixture, 400.0);
        fixture.wait(A_WHILE);
        let place = fixture.place(1);
        if resizing {
            fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 8));
        }
        grow(&fixture, 700.0);
        fixture.wait(A_WHILE);
        if resizing {
            fixture.set_cursor(390.0, 100.0, 16.0);
            fixture.wait(A_WHILE);
            assert_eq!(fixture.place(1), place, "moved under the finger");
        } else {
            assert_on_screen(&fixture, 400.0, "after it grew");
        }
    }
}

/// The keyboard that sends keys does not tell where those end up in the window, which goes back to where the
/// user had it: when the keyboard had been called up before there was a text field, and when it is after it.
/// A menu that is beyond the left edge then is closed.
fn window_moved_sideways_goes_back_for_keys() {
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(NARROW.0, NARROW.1));
    fixture.settle();
    let place = fixture.place(1);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    enter_field_at(&fixture, 600.0);
    fixture.wait(A_WHILE);
    assert_on_screen(&fixture, 600.0, "in a text field");
    fixture.leave_field();
    fixture.wait(A_WHILE);
    fixture.assert_sends_keys();
    assert_eq!(fixture.place(1).0, place.0, "with the keyboard for keys");

    // One that was dragged beyond the left edge is moved to the right for its cursor.
    let fixture = Fixture::new();
    fixture.ui.window().set_size(LogicalSize::new(NARROW.0, NARROW.1));
    fixture.change(1, |toplevel| toplevel.server_decorated = true);
    fixture.wait(A_WHILE);
    drag_window(&fixture, -200.0 - fixture.place(1).0);
    let place = fixture.place(1);
    assert_eq!(place.0, -200.0, "not dragged there");
    enter_field_at(&fixture, 30.0);
    fixture.wait(A_WHILE);
    assert_on_screen(&fixture, 30.0, "in a text field");
    // At the left end of the window.
    fixture.open_popup(1);
    fixture.leave_field();
    fixture.take();
    fixture.wait(A_WHILE);
    assert_eq!(fixture.take(), [], "the menu was closed");
    // The first release is for a finger that may count as down still.
    assert_eq!(fixture.tap("Keyboard"), [PointerButton(false), PointerButton(true), PointerButton(false)]);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.place(1).0, place.0, "with the keyboard for keys");
}

/// The height a floating window is asked to have above the keyboard that sends keys: without a title bar, with
/// some room around it.
const ABOVE_KEYS: f32 = SCREEN.1 - 276.0 - 32.0;

/// The keyboard is called up for the first window, which is asked to be lower once and draws in that.
fn lowered() -> Fixture {
    let fixture = Fixture::new();
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.take(), [Resize(1, SIZE.0, ABOVE_KEYS)]);
    draw(&fixture, ABOVE_KEYS, 0.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.take(), []);
    fixture
}

/// All of the first window is above the keyboard.
fn assert_above_keys(fixture: &Fixture, height: f32) {
    let top = fixture.place(1).1;
    assert!(top >= 0.0 && top + height <= top_of_keys(fixture), "from {top} to {}", top + height);
}

/// Hides the keyboard, and returns the size the window is asked to go back to.
fn hide(fixture: &Fixture) -> Option<(f32, f32)> {
    let mut calls = fixture.tap("Hide");
    fixture.wait(A_WHILE);
    calls.extend(fixture.take());
    calls.iter().rev().find_map(|call| match call {
        Resize(1, width, height) => Some((*width, *height)),
        _ => None,
    })
}

/// Not every program tells where its text cursor is. A floating window that is higher than the room above the
/// keyboard is asked to fit there while keys are sent to it, and gets its height back.
fn floating_window_is_lower_while_it_gets_keys() {
    let fixture = lowered();
    assert_above_keys(&fixture, ABOVE_KEYS);
    // The keys go for a moment.
    fixture.go_to(2, None);
    fixture.wait(A_MOMENT);
    fixture.go_to(1, None);
    fixture.wait(A_WHILE);
    let calls = fixture.take();
    assert!(!calls.iter().any(|call| matches!(call, Resize(1, ..))), "{calls:?}");
    assert_eq!(hide(&fixture), Some(SIZE));

    // The keyboard is back before a slow client has drawn in that, and then it draws in both.
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1), Some((SIZE.0, ABOVE_KEYS)));
    draw(&fixture, SIZE.1, 0.0);
    draw(&fixture, ABOVE_KEYS, 0.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.take(), []);
    assert_above_keys(&fixture, ABOVE_KEYS);
    assert_eq!(hide(&fixture), Some(SIZE));
    draw(&fixture, SIZE.1, 0.0);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.take(), []);

    // One that has room is left alone, and so is one that tells where its text cursor is.
    draw(&fixture, 300.0, 0.0);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert_eq!(hide(&fixture), None);
    draw(&fixture, SIZE.1, 0.0);
    fixture.enter_field(1, "terminal");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.rows(), 5);
    assert_eq!(fixture.size_asked_for(1), None);
}

/// The height to go back to is one that fits, too, when the screen has got smaller meanwhile.
fn lower_window_goes_back_to_a_height_that_fits() {
    let fixture = lowered();
    fixture.ui.window().set_size(LogicalSize::new(SCREEN.0, 600.0));
    fixture.wait(A_WHILE);
    let above_keys = ABOVE_KEYS - 200.0;
    assert_eq!(fixture.size_asked_for(1), Some((SIZE.0, above_keys)));
    draw(&fixture, above_keys, 0.0);
    fixture.wait(A_WHILE);
    assert_eq!(hide(&fixture), Some((SIZE.0, 600.0)));
}

/// In full screen mode it is the area that counts. Afterwards the window has room above the keyboard at once,
/// and in the end the height from before all this.
fn lower_window_in_full_screen_mode_and_back() {
    let switch = |fixture: &Fixture, label| {
        fixture.click_at(fixture.find_as(AccessibleRole::Text, label).unwrap());
        fixture.settle();
        fixture.size_asked_for(1).expect("no size for the mode")
    };
    for hidden_there in [false, true] {
        let fixture = lowered();
        let (_, area) = switch(&fixture, "Full screen");
        draw(&fixture, area, 0.0);
        fixture.wait(A_WHILE);
        if hidden_there {
            let (_, area) = hide(&fixture).expect("the keyboard leaves room");
            draw(&fixture, area, 0.0);
            assert_eq!(switch(&fixture, "Windows"), SIZE);
            draw(&fixture, SIZE.1, 0.0);
            fixture.wait(A_WHILE);
            assert_eq!(fixture.take(), []);
        } else {
            assert_eq!(switch(&fixture, "Windows"), (SIZE.0, ABOVE_KEYS));
            draw(&fixture, ABOVE_KEYS, 0.0);
            fixture.wait(A_WHILE);
            assert_eq!(fixture.take(), []);
            assert_above_keys(&fixture, ABOVE_KEYS);
            assert_eq!(hide(&fixture), Some(SIZE));
        }
    }
}

fn lower_window_is_minimized_and_back() {
    let fixture = lowered();
    fixture.change(1, |toplevel| (toplevel.minimized, toplevel.activated) = (true, false));
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1), Some(SIZE));
    // Its client may draw nothing while it is minimized. The keyboard comes back with the window.
    fixture.go_to(1, None);
    fixture.wait(A_WHILE);
    assert!(fixture.shown());
    assert_eq!(fixture.size_asked_for(1), Some((SIZE.0, ABOVE_KEYS)));
    assert_eq!(hide(&fixture), Some(SIZE));
}

/// A client that chooses a height itself keeps that, and is not asked for another one again and again.
fn lower_window_keeps_a_height_of_its_own() {
    for height in [250.0, 600.0, 750.0] {
        let fixture = lowered();
        draw(&fixture, height, 0.0);
        fixture.wait(A_WHILE);
        assert_eq!(fixture.take(), [], "asked again at {height}");
        assert_eq!(hide(&fixture), None, "taken from {height}");
    }
    // Only its width: that stays, and the height goes back.
    let fixture = lowered();
    fixture.change(1, |toplevel| (toplevel.width, toplevel.input_width) = (650.0, 650.0));
    assert_eq!(hide(&fixture), Some((650.0, SIZE.1)));
}

/// The user drags an edge while the keyboard is there, and that is the size of the window from then on.
fn lower_window_resized_by_the_user_stays_so() {
    for height in [400.0, 650.0] {
        let fixture = lowered();
        fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 2));
        draw(&fixture, height, 0.0);
        fixture.wait(A_WHILE);
        fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
        fixture.wait(A_WHILE);
        assert_eq!(fixture.take(), [], "asked again at {height}");
        assert_eq!(hide(&fixture), None, "taken from {height}");
        // It is this height that is kept when the keyboard is called up once more.
        fixture.tap("Keyboard");
        fixture.wait(A_WHILE);
        let expected = (height > ABOVE_KEYS).then_some((SIZE.0, ABOVE_KEYS));
        assert_eq!(fixture.size_asked_for(1), expected);
        assert_eq!(hide(&fixture), expected.map(|_| (SIZE.0, height)));
    }
}

fn lower_window_closes() {
    let fixture = lowered();
    fixture.toplevels.remove(fixture.toplevels.iter().position(|toplevel| toplevel.id == 1).unwrap());
    fixture.go_to(2, None);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.take(), [], "nothing is left to be asked");
    // The other one has not been touched, and is asked for itself.
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.take(), [Resize(2, SIZE.0, ABOVE_KEYS)]);
}

/// A client with a fixed size draws nothing new, and one with a minimum size gets as low as it can. Each is
/// asked once, and its upper part is shown, of the latter without the title bar.
fn window_that_cannot_be_lower_is_asked_once() {
    for (height, top) in [(SIZE.1, 60.0), (600.0, 0.0)] {
        let fixture = Fixture::new();
        fixture.change(1, |toplevel| toplevel.server_decorated = true);
        fixture.wait(A_WHILE);
        fixture.take();
        let place = fixture.place(1);
        fixture.tap("Keyboard");
        for _ in 0..5 {
            fixture.wait(A_WHILE);
            draw(&fixture, height, 0.0);
        }
        assert_eq!(fixture.take(), [Resize(1, SIZE.0, ABOVE_KEYS - 48.0)]);
        assert_eq!(fixture.place(1).1, top);
        // Typing does not have it asked again.
        assert_eq!(fixture.tap("a"), letter("a"));
        fixture.wait(A_WHILE);
        assert_eq!(fixture.take(), []);
        assert_eq!(hide(&fixture), Some(SIZE));
        assert_eq!(fixture.place(1), place);
    }
}

/// A menu may be closed by its client when the window gets another size.
fn window_with_a_menu_keeps_its_height() {
    let fixture = Fixture::new();
    fixture.open_popup(1);
    fixture.tap("Keyboard");
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1), None, "with a menu");
    fixture.close_popup(1);
    fixture.wait(A_WHILE);
    assert!(fixture.shown());
    assert_eq!(fixture.size_asked_for(1), Some((SIZE.0, ABOVE_KEYS)));
    draw(&fixture, ABOVE_KEYS, 0.0);

    fixture.open_popup(1);
    fixture.go_to(2, None);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1), None, "with a menu");
    fixture.close_popup(1);
    fixture.wait(A_WHILE);
    assert_eq!(fixture.size_asked_for(1), Some(SIZE));
}

/// What is between the keys and around them belongs to the keyboard, on every page: neither a finger there
/// nor the wheel gets to the window below.
fn nothing_goes_through_the_keyboard() {
    for (purpose, first, second) in [("normal", "q", "w"), ("number", "1", "2")] {
        let fixture = Fixture::with_keyboard();
        fixture.enter_field(1, purpose);
        fixture.wait(A_WHILE);
        let scrolled = Rc::new(Cell::new(0));
        let count = scrolled.clone();
        fixture.compositor().on_pointer_scrolled(move |_, _| count.set(count.get() + 1));
        let wheel = |position| fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 30.0 });
        let (first, second) = (fixture.position_of(first), fixture.position_of(second));
        let between = LogicalPosition::new((first.x + second.x) / 2.0, first.y);
        // The window is there: just above the keyboard it gets both.
        let above = LogicalPosition::new(between.x, between.y - 60.0);
        fixture.click_at(above);
        assert_eq!(fixture.take(), [PointerButton(true), PointerButton(false)], "{purpose}, above");
        wheel(above);
        assert_eq!(scrolled.replace(0), 1, "{purpose}, above");
        fixture.click_at(between);
        assert_eq!(fixture.take(), [], "{purpose}, between two keys");
        wheel(between);
        wheel(first);
        assert_eq!(scrolled.get(), 0, "{purpose}, the wheel");

        // Also when it came up under a pointer that rests on the window, which has not moved since.
        fixture.leave_field();
        fixture.wait(A_WHILE);
        assert!(!fixture.shown(), "{purpose}: the keyboard is still there");
        fixture.send(WindowEvent::PointerMoved { position: between });
        fixture.enter_field(1, purpose);
        fixture.wait(A_WHILE);
        assert!(fixture.shown(), "{purpose}: no keyboard");
        wheel(between);
        assert_eq!(scrolled.get(), 0, "{purpose}, the wheel of a pointer that rests");
    }
}

const TESTS: &[(&str, fn())] = &[
    ("menu_opened_with_a_tap_is_closed_with_the_keyboard", menu_opened_with_a_tap_is_closed_with_the_keyboard),
    ("popup_that_leaves_the_screen_does_not_end_a_press", popup_that_leaves_the_screen_does_not_end_a_press),
    ("appears_for_a_text_field_and_goes_after_it", appears_for_a_text_field_and_goes_after_it),
    (
        "text_field_without_a_cursor_does_not_bring_the_keyboard",
        text_field_without_a_cursor_does_not_bring_the_keyboard,
    ),
    (
        "press_that_activates_a_window_is_no_tap_on_a_text_field",
        press_that_activates_a_window_is_no_tap_on_a_text_field,
    ),
    ("tapped_text_field_without_a_cursor", tapped_text_field_without_a_cursor),
    ("tapped_low_field_without_a_cursor_is_in_sight", tapped_low_field_without_a_cursor_is_in_sight),
    ("tapped_low_field_is_in_sight_while_fingers_scroll", tapped_low_field_is_in_sight_while_fingers_scroll),
    ("tapped_low_field_with_the_cursor_of_the_field_before", tapped_low_field_with_the_cursor_of_the_field_before),
    ("cursor_told_after_the_tap_counts", cursor_told_after_the_tap_counts),
    (
        "tapped_low_field_whose_cursor_comes_late_keeps_the_height",
        tapped_low_field_whose_cursor_comes_late_keeps_the_height,
    ),
    ("tapped_low_field_that_is_told_late_is_in_sight", tapped_low_field_that_is_told_late_is_in_sight),
    ("tap_beside_a_text_field_does_not_stand_for_its_cursor", tap_beside_a_text_field_does_not_stand_for_its_cursor),
    ("cursor_at_the_place_of_last_time_counts", cursor_at_the_place_of_last_time_counts),
    (
        "tap_that_activates_a_window_does_not_stand_for_its_cursor",
        tap_that_activates_a_window_does_not_stand_for_its_cursor,
    ),
    (
        "window_left_after_a_tap_comes_back_with_the_cursor_in_sight",
        window_left_after_a_tap_comes_back_with_the_cursor_in_sight,
    ),
    ("tap_that_opens_a_popup_moves_no_window", tap_that_opens_a_popup_moves_no_window),
    ("tap_in_a_menu_does_not_stand_for_the_cursor", tap_in_a_menu_does_not_stand_for_the_cursor),
    ("menu_opened_by_a_tap_leaves_the_cursor_in_sight", menu_opened_by_a_tap_leaves_the_cursor_in_sight),
    ("list_at_a_tapped_field_leaves_the_tap_to_stand_in", list_at_a_tapped_field_leaves_the_tap_to_stand_in),
    ("terminal_without_a_cursor_gets_keys_by_itself", terminal_without_a_cursor_gets_keys_by_itself),
    ("popup_that_tells_only_its_corner_has_a_text_field", popup_that_tells_only_its_corner_has_a_text_field),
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
    ("menu_over_a_text_field_does_not_end_hiding", menu_over_a_text_field_does_not_end_hiding),
    ("tap_on_another_text_field_ends_hiding", tap_on_another_text_field_ends_hiding),
    (
        "tap_on_a_text_field_that_tells_its_cursor_twice_ends_hiding",
        tap_on_a_text_field_that_tells_its_cursor_twice_ends_hiding,
    ),
    ("tap_on_a_text_field_without_a_cursor_yet_ends_hiding", tap_on_a_text_field_without_a_cursor_yet_ends_hiding),
    ("other_changes_do_not_end_hiding", other_changes_do_not_end_hiding),
    ("list_of_a_combo_box_does_not_end_hiding", list_of_a_combo_box_does_not_end_hiding),
    ("full_screen_windows_make_room", full_screen_windows_make_room),
    ("floating_window_shows_its_cursor", floating_window_shows_its_cursor),
    (
        "text_field_stays_in_sight_when_the_launcher_gets_narrower",
        text_field_stays_in_sight_when_the_launcher_gets_narrower,
    ),
    ("floating_window_comes_back_on_a_larger_screen", floating_window_comes_back_on_a_larger_screen),
    ("text_field_stays_in_sight_when_the_mode_changes", text_field_stays_in_sight_when_the_mode_changes),
    ("text_field_that_moves_far_with_the_mode", text_field_that_moves_far_with_the_mode),
    (
        "text_field_stays_in_sight_without_the_title_bar_of_its_client",
        text_field_stays_in_sight_without_the_title_bar_of_its_client,
    ),
    ("cursor_told_after_the_mode_changed", cursor_told_after_the_mode_changed),
    ("text_field_stays_in_sight_in_a_later_part", text_field_stays_in_sight_in_a_later_part),
    ("popup_does_not_keep_the_part_with_the_text_field_away", popup_does_not_keep_the_part_with_the_text_field_away),
    (
        "full_screen_mode_begins_with_the_part_with_the_text_field",
        full_screen_mode_begins_with_the_part_with_the_text_field,
    ),
    (
        "full_screen_mode_does_not_remember_a_part_of_the_floating_window",
        full_screen_mode_does_not_remember_a_part_of_the_floating_window,
    ),
    ("text_cursor_on_the_edge_of_a_part_is_shown_whole", text_cursor_on_the_edge_of_a_part_is_shown_whole),
    (
        "text_field_stays_in_sight_when_the_client_makes_its_window_higher",
        text_field_stays_in_sight_when_the_client_makes_its_window_higher,
    ),
    ("cursor_told_late_shows_its_part", cursor_told_late_shows_its_part),
    ("menu_does_not_move_a_filling_window", menu_does_not_move_a_filling_window),
    (
        "window_resized_beyond_the_top_is_back_after_the_keyboard",
        window_resized_beyond_the_top_is_back_after_the_keyboard,
    ),
    ("window_stays_while_it_has_a_menu", window_stays_while_it_has_a_menu),
    ("window_stays_for_a_popup_that_follows_its_text_field", window_stays_for_a_popup_that_follows_its_text_field),
    ("window_goes_back_when_no_popup_follows_the_text_field", window_goes_back_when_no_popup_follows_the_text_field),
    (
        "window_does_not_wait_after_a_finger_unless_the_keyboard_goes",
        window_does_not_wait_after_a_finger_unless_the_keyboard_goes,
    ),
    ("window_with_a_popup_shows_its_cursor", window_with_a_popup_shows_its_cursor),
    ("window_with_a_popup_goes_back_without_the_keyboard", window_with_a_popup_goes_back_without_the_keyboard),
    ("list_of_a_combo_box_is_not_behind_the_keyboard", list_of_a_combo_box_is_not_behind_the_keyboard),
    ("list_that_closes_does_not_end_hiding", list_that_closes_does_not_end_hiding),
    ("popup_is_seen_with_a_keyboard_that_was_called_up", popup_is_seen_with_a_keyboard_that_was_called_up),
    ("filling_window_is_beside_the_touch_keys", filling_window_is_beside_the_touch_keys),
    ("window_is_in_sight_on_a_low_screen", window_is_in_sight_on_a_low_screen),
    ("rows_are_lower_on_a_low_screen_only", rows_are_lower_on_a_low_screen_only),
    ("keyboard_gives_way_to_a_menu", keyboard_gives_way_to_a_menu),
    ("popup_opened_by_keys_moves_above_the_keyboard", popup_opened_by_keys_moves_above_the_keyboard),
    ("popup_with_a_text_field_moves_above_the_keyboard", popup_with_a_text_field_moves_above_the_keyboard),
    (
        "keyboard_gives_way_to_a_menu_that_does_not_fit_above_it",
        keyboard_gives_way_to_a_menu_that_does_not_fit_above_it,
    ),
    (
        "popup_with_a_text_field_is_seen_with_a_keyboard_that_was_called_up",
        popup_with_a_text_field_is_seen_with_a_keyboard_that_was_called_up,
    ),
    ("window_with_a_popup_goes_back_for_an_input_method", window_with_a_popup_goes_back_for_an_input_method),
    ("text_field_in_a_popup_below_a_filling_window", text_field_in_a_popup_below_a_filling_window),
    ("text_field_in_a_popup_when_the_window_gets_lower", text_field_in_a_popup_when_the_window_gets_lower),
    ("text_field_stays_in_sight_below_a_new_title_bar", text_field_stays_in_sight_below_a_new_title_bar),
    ("end_of_a_resize_leaves_a_window_where_it_is", end_of_a_resize_leaves_a_window_where_it_is),
    ("menu_out_of_sight_does_not_hold_its_window", menu_out_of_sight_does_not_hold_its_window),
    ("text_field_stays_in_sight_when_the_launcher_gets_lower", text_field_stays_in_sight_when_the_launcher_gets_lower),
    ("overlapping_taps", overlapping_taps),
    ("two_keys_at_once", two_keys_at_once),
    ("held_key_types_once", held_key_types_once),
    ("held_shift", held_shift),
    ("three_fingers", three_fingers),
    ("second_finger_beside_the_keyboard", second_finger_beside_the_keyboard),
    ("second_finger_on_the_launcher", second_finger_on_the_launcher),
    ("tap_on_the_launcher_does_not_end_hiding", tap_on_the_launcher_does_not_end_hiding),
    ("tap_where_the_button_was_leaves_the_keys_to_the_window", tap_where_the_button_was_leaves_the_keys_to_the_window),
    ("hide_and_back_with_a_finger", hide_and_back_with_a_finger),
    ("held_backspace_is_down_until_the_finger_is_lifted", held_backspace_is_down_until_the_finger_is_lifted),
    ("other_keys_do_not_repeat", other_keys_do_not_repeat),
    ("held_key_is_released_after_three_seconds", held_key_is_released_after_three_seconds),
    ("held_key_ends_when_the_finger_slides_off", held_key_ends_when_the_finger_slides_off),
    ("held_key_ends_with_a_cancelled_touch", held_key_ends_with_a_cancelled_touch),
    ("held_key_ends_with_a_second_finger", held_key_ends_with_a_second_finger),
    ("cancelled_touches_lose_no_tap", cancelled_touches_lose_no_tap),
    ("cancelled_touches_lose_no_accent", cancelled_touches_lose_no_accent),
    ("cancelled_touches_lose_no_tap_in_scroll_mode", cancelled_touches_lose_no_tap_in_scroll_mode),
    ("resting_finger_types_once", resting_finger_types_once),
    ("two_fingers_on_a_window_drag_nothing_there", two_fingers_on_a_window_drag_nothing_there),
    ("held_key_ends_with_its_text_field", held_key_ends_with_its_text_field),
    ("held_arrows", held_arrows),
    ("held_key_ends_when_another_window_becomes_active", held_key_ends_when_another_window_becomes_active),
    ("ctrl_does_not_repeat", ctrl_does_not_repeat),
    ("accessible_action_does_not_hold", accessible_action_does_not_hold),
    ("without_a_text_field_there_is_only_the_button", without_a_text_field_there_is_only_the_button),
    ("button_brings_up_a_keyboard_that_sends_keys", button_brings_up_a_keyboard_that_sends_keys),
    ("keys_give_way_to_a_text_field", keys_give_way_to_a_text_field),
    ("text_field_gives_way_to_the_window_called_up_for", text_field_gives_way_to_the_window_called_up_for),
    ("text_field_gives_way_to_a_window_not_called_up_for", text_field_gives_way_to_a_window_not_called_up_for),
    ("put_away_without_a_text_field_it_comes_for_one", put_away_without_a_text_field_it_comes_for_one),
    ("put_away_in_a_text_field_it_stays_away_without_one", put_away_in_a_text_field_it_stays_away_without_one),
    ("minimized_window_takes_its_keys_with_it", minimized_window_takes_its_keys_with_it),
    ("closed_window_takes_its_keys_with_it", closed_window_takes_its_keys_with_it),
    ("keyboard_called_up_tells_large_ids_apart", keyboard_called_up_tells_large_ids_apart),
    (
        "input_method_takes_the_place_of_the_keyboard_that_sends_keys",
        input_method_takes_the_place_of_the_keyboard_that_sends_keys,
    ),
    ("floating_window_shows_its_cursor_on_a_narrow_screen", floating_window_shows_its_cursor_on_a_narrow_screen),
    ("floating_window_is_not_moved_sideways_for_nothing", floating_window_is_not_moved_sideways_for_nothing),
    ("window_dragged_while_moved_sideways_stays_there", window_dragged_while_moved_sideways_stays_there),
    ("window_moved_sideways_stays_while_it_has_a_menu", window_moved_sideways_stays_while_it_has_a_menu),
    ("full_screen_window_on_a_narrow_screen_shows_its_cursor", full_screen_window_on_a_narrow_screen_shows_its_cursor),
    ("special_keys_arrive_as_themselves", special_keys_arrive_as_themselves),
    ("ctrl_is_for_one_key", ctrl_is_for_one_key),
    ("edit_page", edit_page),
    ("ctrl_and_a_capital_press_shift", ctrl_and_a_capital_press_shift),
    ("shift_is_used_up_with_ctrl_and_an_arrow", shift_is_used_up_with_ctrl_and_an_arrow),
    ("terminal_gets_keys_by_itself", terminal_gets_keys_by_itself),
    ("terminal_has_no_edit_page", terminal_has_no_edit_page),
    ("terminal_shows_its_cursor", terminal_shows_its_cursor),
    ("terminal_shows_its_cursor_on_a_narrow_screen", terminal_shows_its_cursor_on_a_narrow_screen),
    ("menu_of_a_terminal_stays_where_it_is", menu_of_a_terminal_stays_where_it_is),
    (
        "menu_does_not_wait_for_a_finger_on_a_window_that_closed",
        menu_does_not_wait_for_a_finger_on_a_window_that_closed,
    ),
    ("keyboard_waits_for_the_end_of_a_drag", keyboard_waits_for_the_end_of_a_drag),
    ("window_stays_under_a_finger_that_selects_text", window_stays_under_a_finger_that_selects_text),
    ("tabs_stay_while_a_finger_is_on_the_window", tabs_stay_while_a_finger_is_on_the_window),
    ("window_stays_under_a_finger_when_the_keyboard_goes", window_stays_under_a_finger_when_the_keyboard_goes),
    ("window_stays_under_a_finger_on_a_narrow_screen", window_stays_under_a_finger_on_a_narrow_screen),
    ("part_of_a_window_stays_under_a_finger", part_of_a_window_stays_under_a_finger),
    ("field_without_a_cursor_that_is_pressed_for_long", field_without_a_cursor_that_is_pressed_for_long),
    ("window_stays_under_a_finger_that_moves_a_mouse_along", window_stays_under_a_finger_that_moves_a_mouse_along),
    ("line_on_the_edge_of_a_part_waits_for_the_finger", line_on_the_edge_of_a_part_waits_for_the_finger),
    ("popup_with_a_text_field_waits_for_the_finger", popup_with_a_text_field_waits_for_the_finger),
    ("window_stays_under_a_finger_that_closes_a_menu", window_stays_under_a_finger_that_closes_a_menu),
    ("window_dragged_by_a_finger_stays_there", window_dragged_by_a_finger_stays_there),
    ("no_window_is_stuck_after_a_finger", no_window_is_stuck_after_a_finger),
    ("drags_do_not_go_through_the_keyboard", drags_do_not_go_through_the_keyboard),
    ("held_letters_have_variants", held_letters_have_variants),
    ("held_question_mark", held_question_mark),
    ("held_letter_without_a_choice", held_letter_without_a_choice),
    ("second_finger_while_choosing", second_finger_while_choosing),
    ("overlapping_letters_with_variants_and_without", overlapping_letters_with_variants_and_without),
    ("choice_ends_with_its_text_field", choice_ends_with_its_text_field),
    ("no_variants_where_keys_are_sent", no_variants_where_keys_are_sent),
    ("choosing_changes_no_window", choosing_changes_no_window),
    ("edit_page_while_choosing", edit_page_while_choosing),
    ("keyboard_stays_for_a_list_of_completions", keyboard_stays_for_a_list_of_completions),
    ("keyboard_goes_for_other_popups", keyboard_goes_for_other_popups),
    ("list_opened_by_typing_leaves_the_edit_page", list_opened_by_typing_leaves_the_edit_page),
    ("list_opened_by_typing_moves_no_window", list_opened_by_typing_moves_no_window),
    (
        "tabs_stay_in_reach_with_a_list_that_takes_the_text_field",
        tabs_stay_in_reach_with_a_list_that_takes_the_text_field,
    ),
    ("put_away_over_a_list_opened_by_typing", put_away_over_a_list_opened_by_typing),
    ("list_opened_by_typing_after_the_keyboard_was_called_up", list_opened_by_typing_after_the_keyboard_was_called_up),
    ("list_opens_while_a_letter_waits", list_opens_while_a_letter_waits),
    ("held_letters_of_a_terminal", held_letters_of_a_terminal),
    (
        "text_field_has_the_keyboard_after_a_scrolling_finger_and_a_menu",
        text_field_has_the_keyboard_after_a_scrolling_finger_and_a_menu,
    ),
    ("window_is_asked_for_a_size_that_can_be_seen", window_is_asked_for_a_size_that_can_be_seen),
    ("window_shows_its_cursor_after_a_change_of_size", window_shows_its_cursor_after_a_change_of_size),
    ("window_moved_sideways_goes_back_for_keys", window_moved_sideways_goes_back_for_keys),
    (
        "popup_of_another_window_does_not_keep_the_keyboard_away",
        popup_of_another_window_does_not_keep_the_keyboard_away,
    ),
    ("floating_window_is_lower_while_it_gets_keys", floating_window_is_lower_while_it_gets_keys),
    ("lower_window_in_full_screen_mode_and_back", lower_window_in_full_screen_mode_and_back),
    ("lower_window_is_minimized_and_back", lower_window_is_minimized_and_back),
    ("lower_window_keeps_a_height_of_its_own", lower_window_keeps_a_height_of_its_own),
    ("lower_window_resized_by_the_user_stays_so", lower_window_resized_by_the_user_stays_so),
    ("lower_window_closes", lower_window_closes),
    ("lower_window_goes_back_to_a_height_that_fits", lower_window_goes_back_to_a_height_that_fits),
    ("window_that_cannot_be_lower_is_asked_once", window_that_cannot_be_lower_is_asked_once),
    ("window_with_a_menu_keeps_its_height", window_with_a_menu_keeps_its_height),
    ("nothing_goes_through_the_keyboard", nothing_goes_through_the_keyboard),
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
