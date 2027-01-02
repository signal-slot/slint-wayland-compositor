// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Tests of how the launcher handles windows, without a screen, a compositor or a client: the
//! toplevels are made up, window events are sent to the launcher's window on Slint's testing
//! backend, and what it calls in `WaylandCompositor` is compared with what it should.
//!
//! `cargo test -p launcher --test windows` runs all of them, with `-- <part of a name>` only
//! those whose name contains the argument.
//!
//! Nothing answers what the launcher asks for by itself: a test says when a toplevel becomes
//! active, minimized or full screen. Time is that of the testing backend and stands still unless
//! a test lets it go on.
//!
//! Controls are found by what is written on them, and windows by where the launcher tells the
//! compositor they are, so that the layout can change.

slint::include_modules!();

#[path = "../src/closing.rs"]
mod closing;
#[path = "../src/window_name.rs"]
mod window_name;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::mock_elapsed_time;
use i_slint_core::accessibility::{AccessibilityAction, AccessibleStringProperty};
use i_slint_core::input::TouchPhase;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::{AccessibleRole, BasicBorderRectangle, ImageItem};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use i_slint_core::window::WindowInner;
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{
    ComponentHandle, Image, LogicalPosition, LogicalSize, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel,
};
use slint_wayland_compositor::ui::{WaylandToplevel, WaylandView};

use Call::*;

/// What the launcher asked for. Positions, stacking and the pointer leaving are not among it.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    Activate(i32),
    Close(i32),
    Resize(i32, f32, f32),
    SetFullscreen(i32, bool),
    SetMaximized(i32, bool),
    SetMinimized(i32, bool),
    PointerMoved(i32),
    PointerButton(bool),
    /// Only recorded by the tests of what closes a menu and of what is dragged.
    PointerLeft,
    Key(String, bool),
    /// An entry of the list of demos, by its index.
    Launch(i32),
    /// The launcher saw a toplevel become the active one.
    Activated(i32),
}

/// The size of the launcher's window.
const SCREEN: (f32, f32) = (1280.0, 800.0);
/// That of the clients' windows. Each covers a part of the one before it.
const SIZE: (f32, f32) = (500.0, 400.0);

/// Beside the list and the windows.
const BACKGROUND: LogicalPosition = LogicalPosition { x: 365.0, y: 400.0 };

fn title(id: i32) -> SharedString {
    format!("Client {id}").into()
}

/// A toplevel that draws its own title bar.
fn toplevel(id: i32) -> WaylandToplevel {
    let view = WaylandView {
        width: SIZE.0,
        height: SIZE.1,
        // Its width tells whose image it is.
        image: Image::from_rgba8(SharedPixelBuffer::new(id as u32, 1)),
        ..Default::default()
    };
    WaylandToplevel {
        id,
        title: title(id),
        width: SIZE.0,
        height: SIZE.1,
        input_width: SIZE.0,
        input_height: SIZE.1,
        views: ModelRc::new(VecModel::from(vec![view])),
        ..Default::default()
    }
}

struct Fixture {
    ui: LauncherWindow,
    toplevels: Rc<VecModel<WaylandToplevel>>,
    calls: Rc<RefCell<Vec<Call>>>,
    /// Where the content of each toplevel is in the window, as told last.
    positions: Rc<RefCell<HashMap<i32, (f32, f32)>>>,
    /// Higher is nearer to the user.
    stacking: Rc<RefCell<HashMap<i32, i32>>>,
}

/// A window that is shown stays alive, and every step of time would be for those of all tests
/// before as well, which makes the tests slower the more there are.
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.ui.hide();
    }
}

impl Fixture {
    /// The launcher with two demos in its list and windows that were opened one after the other,
    /// so that the last one is active.
    fn new(ids: &[i32]) -> Self {
        let ui = LauncherWindow::new().unwrap();
        let toplevels = Rc::new(VecModel::<WaylandToplevel>::default());
        let calls = Rc::new(RefCell::new(Vec::new()));
        let record = || {
            let calls = calls.clone();
            move |call| calls.borrow_mut().push(call)
        };

        let global = ui.global::<WaylandCompositor>();
        let push = record();
        global.on_activate(move |id| push(Activate(id)));
        let push = record();
        global.on_close(move |id| push(Close(id)));
        let push = record();
        global.on_resize(move |id, width, height| push(Resize(id, width, height)));
        let push = record();
        global.on_set_fullscreen(move |id, fullscreen| push(SetFullscreen(id, fullscreen)));
        let push = record();
        global.on_set_maximized(move |id, maximized| push(SetMaximized(id, maximized)));
        let push = record();
        global.on_set_minimized(move |id, minimized| push(SetMinimized(id, minimized)));
        let push = record();
        global.on_pointer_moved(move |id, _, _| push(PointerMoved(id)));
        let push = record();
        global.on_pointer_button(move |_, pressed| push(PointerButton(pressed)));
        let push = record();
        global.on_key(move |text, pressed| push(Key(text.into(), pressed)));
        let push = record();
        ui.global::<Launcher>().on_launch(move |index| push(Launch(index)));
        let push = record();
        ui.global::<Launcher>().on_activated(move |id| push(Activated(id)));

        let positions = Rc::new(RefCell::new(HashMap::new()));
        let told = positions.clone();
        global.on_item_moved(move |id, x, y| {
            told.borrow_mut().insert(id, (x, y));
        });
        let stacking = Rc::new(RefCell::new(HashMap::new()));
        let told = stacking.clone();
        global.on_item_stacked(move |id, z| {
            told.borrow_mut().insert(id, z);
        });

        ui.global::<Launcher>().on_window_name(|title, app_id| window_name::window_name(&title, &app_id).into());
        let entry = |title: &str| LauncherEntry { title: title.into(), description: "A demo".into() };
        ui.global::<Launcher>().set_entries(ModelRc::new(VecModel::from(vec![entry("First"), entry("Second")])));
        global.set_toplevels(ModelRc::from(toplevels.clone()));
        ui.window().set_size(LogicalSize::new(SCREEN.0, SCREEN.1));
        ui.show().unwrap();
        // Focus is only taken by, and keys only go to, a window that is active.
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));

        let fixture = Self { ui, toplevels, calls, positions, stacking };
        fixture.settle();
        for id in ids {
            fixture.open(toplevel(*id));
            fixture.activate(*id);
        }
        fixture.take();
        fixture
    }

    /// Has Slint create items and run `changed` callbacks, without any time going by.
    fn run_callbacks(&self) {
        // One callback can change what another one waits for.
        for _ in 0..3 {
            mock_elapsed_time(Duration::ZERO);
        }
    }

    /// The same, and ends the animations.
    fn settle(&self) {
        self.run_callbacks();
        // Longer than a window takes to change between floating and filling.
        for _ in 0..4 {
            mock_elapsed_time(Duration::from_millis(500));
        }
    }

    /// What was called since the last time.
    fn take(&self) -> Vec<Call> {
        self.settle();
        self.calls.take().into_iter().filter(|call| !matches!(call, Activated(_))).collect()
    }

    /// The toplevels the launcher saw become active since the last time anything was taken.
    fn take_activated(&self) -> Vec<i32> {
        self.settle();
        let activated = |call| if let Activated(id) = call { Some(id) } else { None };
        self.calls.take().into_iter().filter_map(activated).collect()
    }

    fn open(&self, toplevel: WaylandToplevel) {
        self.toplevels.push(toplevel);
        self.settle();
    }

    fn row(&self, id: i32) -> usize {
        self.toplevels.iter().position(|toplevel| toplevel.id == id).unwrap()
    }

    /// The client is gone.
    fn remove(&self, id: i32) {
        self.toplevels.remove(self.row(id));
        self.settle();
    }

    /// Changes a toplevel the way the compositor does: its row is replaced, the item stays.
    fn change(&self, id: i32, change: impl FnOnce(&mut WaylandToplevel)) {
        self.change_now(id, change);
        self.settle();
    }

    /// The same without any time going by.
    fn change_now(&self, id: i32, change: impl FnOnce(&mut WaylandToplevel)) {
        let row = self.row(id);
        let mut toplevel = self.toplevels.row_data(row).unwrap();
        change(&mut toplevel);
        self.toplevels.set_row_data(row, toplevel);
        self.run_callbacks();
    }

    /// The compositor activates a toplevel, which ends its being minimized.
    fn activate(&self, id: i32) {
        for toplevel in self.toplevels.iter().filter(|toplevel| toplevel.id != id && toplevel.activated) {
            self.change(toplevel.id, |toplevel| toplevel.activated = false);
        }
        self.change(id, |toplevel| (toplevel.activated, toplevel.minimized) = (true, false));
    }

    /// Brings the windows of a demo to the front the way `main.rs` does, the last one on top. The
    /// compositor answers at once, so that the launcher only gets to see the last become active.
    fn raise_all(&self, ids: &[i32]) {
        let place = |id| ids.iter().position(|other| *other == id).map_or(0, |place| place as i32 + 1);
        let places: Vec<i32> = self.toplevels.iter().map(|toplevel| place(toplevel.id)).collect();
        self.ui.invoke_raise_all(ModelRc::new(VecModel::from(places)));
        let last = *ids.last().unwrap();
        for row in 0..self.toplevels.row_count() {
            let mut toplevel = self.toplevels.row_data(row).unwrap();
            toplevel.activated = toplevel.id == last;
            toplevel.minimized &= !ids.contains(&toplevel.id);
            self.toplevels.set_row_data(row, toplevel);
        }
        self.ui.global::<Launcher>().invoke_give_keys(last);
        self.settle();
    }

    /// Clicks beside everything, which gives the keys to the list and leaves the active window
    /// what it is.
    fn click_background(&self) {
        self.click_at(BACKGROUND);
        self.settle();
        self.assert_keys_go_to_the_list();
    }

    /// The toplevels from the lowest to the highest.
    fn stacked(&self) -> Vec<i32> {
        let stacking = self.stacking.borrow();
        let mut ids: Vec<i32> = self.toplevels.iter().map(|toplevel| toplevel.id).collect();
        ids.sort_by_key(|id| stacking[id]);
        ids
    }

    /// The compositor minimizes a toplevel, without activating another one.
    fn minimize(&self, id: i32) {
        self.change(id, |toplevel| (toplevel.activated, toplevel.minimized) = (false, true));
    }

    /// The items that are not hidden, clipped away or out of the window. That something else is
    /// drawn above them is not looked at.
    fn visible_items(&self) -> Vec<ItemRc> {
        fn collect(item: ItemRc, items: &mut Vec<ItemRc>) {
            let mut child = item.first_child();
            while let Some(item) = child {
                child = item.next_sibling();
                collect(item, items);
            }
            if item.is_visible() {
                items.push(item);
            }
        }
        let mut items = Vec::new();
        collect(ItemRc::new_root(WindowInner::from_pub(self.ui.window()).component()), &mut items);
        items
    }

    /// Whether the content of a toplevel is to be seen.
    fn shows(&self, id: i32) -> bool {
        self.visible_items().iter().filter_map(|item| item.downcast::<ImageItem>()).any(|image| {
            let size = image.as_pin_ref().source().size();
            (size.width, size.height) == (id as u32, 1)
        })
    }

    /// The middle of what is labelled like this and to be seen, if there is such a thing.
    fn find(&self, label: &str) -> Option<LogicalPosition> {
        let items = self.visible_items();
        // The node of a window's content carries the title too, and is not a label.
        let item = items.iter().find(|item| {
            item.accessible_role() != AccessibleRole::Groupbox
                && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        })?;
        let geometry = item.geometry();
        let middle = item.map_to_window(geometry.center());
        Some(LogicalPosition::new(middle.x, middle.y))
    }

    /// Does what a screen reader does with the thing that is to be seen with this role and label,
    /// and returns what that made the launcher call.
    fn accessible_action(&self, role: AccessibleRole, label: &str) -> Vec<Call> {
        let item = self.accessible(role, label);
        self.take();
        item.accessible_action(&AccessibilityAction::Default);
        self.take()
    }

    fn accessible(&self, role: AccessibleRole, label: &str) -> ItemRc {
        let found = self.visible_items().into_iter().find(|item| {
            item.accessible_role() == role
                && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        });
        found.unwrap_or_else(|| panic!("no {role:?} \"{label}\" is to be seen"))
    }

    fn send(&self, event: WindowEvent) {
        self.ui.window().dispatch_event(event);
    }

    fn click_at(&self, position: LogicalPosition) {
        let button = PointerEventButton::Left;
        self.send(WindowEvent::PointerMoved { position });
        self.send(WindowEvent::PointerPressed { position, button });
        self.send(WindowEvent::PointerReleased { position, button });
    }

    /// Clicks on what is labelled like this, and returns what that made the launcher call.
    fn click(&self, label: &str) -> Vec<Call> {
        let position = self.find(label).unwrap_or_else(|| panic!("no \"{label}\" is to be seen"));
        self.take();
        self.click_at(position);
        self.take()
    }

    /// The same without any time going by, for a test to answer what is asked for at once like the compositor.
    fn click_now(&self, label: &str) -> Vec<Call> {
        let position = self.find(label).unwrap_or_else(|| panic!("no \"{label}\" is to be seen"));
        self.take();
        self.click_at(position);
        self.run_callbacks();
        self.calls.take()
    }

    /// A position relative to the content of a toplevel, where the launcher told it is.
    fn at(&self, id: i32, x: f32, y: f32) -> LogicalPosition {
        let (left, top) = self.positions.borrow()[&id];
        LogicalPosition::new(left + x, top + y)
    }

    /// Presses and releases a key, and returns what that made the launcher call.
    fn type_key(&self, key: impl Into<SharedString>) -> Vec<Call> {
        let text = key.into();
        self.take();
        self.send(WindowEvent::KeyPressed { text: text.clone() });
        self.send(WindowEvent::KeyReleased { text });
        self.take()
    }

    /// The first demo is marked and Return starts it. Neither key goes to a client.
    fn assert_keys_go_to_the_list(&self) {
        assert_eq!(self.type_key(Key::UpArrow), []);
        assert_eq!(self.type_key(Key::Return), [Launch(0)]);
    }

    fn assert_keys_go_to_a_window(&self) {
        let text = SharedString::from(Key::Return).to_string();
        assert_eq!(self.type_key(Key::Return), [Key(text.clone(), true), Key(text, false)]);
    }

    /// Nothing of a toplevel is to be seen or reached at a position it had before.
    fn assert_out_of_reach(&self, id: i32, position: LogicalPosition) {
        assert!(!self.shows(id), "toplevel {id} is shown");
        self.take();
        self.click_at(position);
        let calls = self.take();
        assert!(!calls.contains(&PointerMoved(id)) && !calls.contains(&Activate(id)), "{calls:?}");
        assert!(!calls.contains(&PointerButton(true)), "{calls:?}");
    }

    fn assert_on_top(&self, id: i32) {
        let stacking = self.stacking.borrow();
        assert!(stacking.iter().all(|(other, z)| *other == id || *z < stacking[&id]), "{id} in {stacking:?}");
    }
}

/// The calls that are neither about the pointer nor about keys.
fn requests(calls: Vec<Call>) -> Vec<Call> {
    calls.into_iter().filter(|call| !matches!(call, PointerMoved(_) | PointerButton(_) | Key(..))).collect()
}

fn screen_reader_finds_and_activates_windows() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.click_background();
    // The window itself, named by its title, gets the keys.
    assert_eq!(fixture.accessible_action(AccessibleRole::Groupbox, &title(1)), [Activate(1)]);
    fixture.activate(1);
    fixture.assert_on_top(1);
    fixture.assert_keys_go_to_a_window();

    let checked = |label| {
        let item = fixture.accessible(AccessibleRole::RadioButton, label);
        item.accessible_string_property(AccessibleStringProperty::Checked).unwrap()
    };
    assert_eq!((checked("Windows"), checked("Full screen")), ("true".into(), "false".into()));
    fixture.accessible_action(AccessibleRole::RadioButton, "Full screen");
    assert_eq!((checked("Windows"), checked("Full screen")), ("false".into(), "true".into()));

    // Its tab.
    assert_eq!(requests(fixture.accessible_action(AccessibleRole::Tab, &title(2))), [Activate(2)]);
    fixture.activate(2);
    fixture.assert_keys_go_to_a_window();

    fixture.accessible_action(AccessibleRole::RadioButton, "Windows");
    assert_eq!((checked("Windows"), checked("Full screen")), ("true".into(), "false".into()));
}

fn new_window_is_activated() {
    let fixture = Fixture::new(&[]);
    for id in [1, 2] {
        fixture.open(toplevel(id));
        assert_eq!(fixture.take(), [Activate(id)]);
        fixture.activate(id);
        assert!(fixture.shows(id));
        fixture.assert_on_top(id);
        fixture.assert_keys_go_to_a_window();
    }
}

/// Activating it would bring it back.
fn new_minimized_window_is_not_activated() {
    let fixture = Fixture::new(&[]);
    fixture.open(WaylandToplevel { minimized: true, ..toplevel(1) });
    assert_eq!(fixture.take(), []);
    assert!(!fixture.shows(1));
    fixture.assert_keys_go_to_the_list();
}

fn press_activates_and_raises() {
    let fixture = Fixture::new(&[1, 2]);
    // The second window covers the middle of the first, but not its corner.
    let (corner, middle) = (fixture.at(1, 5.0, 5.0), fixture.at(1, SIZE.0 / 2.0, SIZE.1 / 2.0));
    fixture.assert_on_top(2);
    fixture.send(WindowEvent::PointerMoved { position: middle });
    assert_eq!(fixture.take(), [PointerMoved(2)]);

    fixture.send(WindowEvent::PointerMoved { position: corner });
    fixture.take();
    fixture.send(WindowEvent::PointerPressed { position: corner, button: PointerEventButton::Left });
    assert_eq!(fixture.take(), [Activate(1), PointerMoved(1), PointerButton(true)]);
    fixture.send(WindowEvent::PointerReleased { position: corner, button: PointerEventButton::Left });
    fixture.take();
    // This is before the compositor has answered.
    fixture.assert_on_top(1);
    fixture.send(WindowEvent::PointerMoved { position: middle });
    assert_eq!(fixture.take(), [PointerMoved(1)]);
}

/// The compositor activates windows by itself, too.
fn activated_window_is_raised() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.activate(1);
    fixture.assert_on_top(1);
    fixture.send(WindowEvent::PointerMoved { position: fixture.at(1, SIZE.0 / 2.0, SIZE.1 / 2.0) });
    assert_eq!(fixture.take(), [PointerMoved(1)]);
}

fn title_bar() {
    let fixture = Fixture::new(&[]);
    fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
    fixture.take();
    assert_eq!(fixture.click(&title(1)), [Activate(1)]);
    assert_eq!(fixture.click("Minimize"), [SetMinimized(1, true)]);
    assert_eq!(fixture.click("Close"), [Close(1)]);
}

/// Whatever a client calls its window, it has one line in the title bar, in the entry for it while
/// it is minimized and in its tab.
fn windows_have_a_name_of_one_line() {
    for (title, app_id, name) in [
        ("one\ntwo\r\n\tthree\u{2028}four\u{1b}", "id", "one two three four"),
        ("", "org.example.App", "org.example.App"),
        ("\n \u{7}", "org.example.App", "org.example.App"),
        ("", "", "Untitled"),
        (" ", "\n", "Untitled"),
    ] {
        let fixture = Fixture::new(&[]);
        let (title, app_id) = (title.into(), app_id.into());
        fixture.open(WaylandToplevel { server_decorated: true, title, app_id, ..toplevel(1) });
        assert_eq!(fixture.click(name), [Activate(1)], "the title bar");
        fixture.minimize(1);
        assert_eq!(fixture.click(name), [Activate(1)], "the entry of the minimized window");
        fixture.click("Full screen");
        assert_eq!(fixture.click(name), [Activate(1)], "the tab");
    }
}

/// Its title bar has room for the buttons and for something to drag it by.
fn tiny_window_can_be_moved() {
    let fixture = Fixture::new(&[]);
    let size = 60.0;
    let (width, height, input_width, input_height) = (size, size, size, size);
    let server_decorated = true;
    fixture.open(WaylandToplevel { server_decorated, width, height, input_width, input_height, ..toplevel(1) });
    let start = fixture.at(1, 0.0, 0.0);
    let (minimize, close) = (fixture.find("Minimize").unwrap(), fixture.find("Close").unwrap());
    assert!(start.x < minimize.x - 24.0 && minimize.x < close.x, "{start:?} {minimize:?} {close:?}");

    let mut position = LogicalPosition::new(start.x + 10.0, start.y - 24.0);
    let button = PointerEventButton::Left;
    // Also to the left edge, where a wider window can go beyond.
    for (x, y) in [(200.0, 100.0), (-2000.0, 0.0)] {
        fixture.send(WindowEvent::PointerMoved { position });
        fixture.send(WindowEvent::PointerPressed { position, button });
        (position.x, position.y) = (position.x + x, position.y + y);
        fixture.send(WindowEvent::PointerMoved { position });
        fixture.settle();
        fixture.send(WindowEvent::PointerReleased { position, button });
        fixture.settle();
        let now = fixture.at(1, 0.0, 0.0);
        let expected = LogicalPosition::new((start.x + 200.0 + x.min(0.0)).max(0.0), start.y + 100.0);
        assert_eq!(now, expected);
        position = LogicalPosition::new(now.x + 10.0, now.y - 24.0);
    }
    assert_eq!(fixture.click("Minimize"), [SetMinimized(1, true)]);
    assert_eq!(fixture.click("Close"), [Close(1)]);
}

/// A client that draws its own edges may ask to be resized by them although it fills the area.
fn window_that_fills_the_area_fills_it_again_after_a_resize() {
    let mode = || {
        let fixture = Fixture::new(&[1]);
        let asked = size_asked_for(&fixture.click("Full screen"), 1);
        fixture.change(1, |toplevel| toplevel.maximized = true);
        (fixture, asked)
    };
    let maximized = || {
        let fixture = Fixture::new(&[1]);
        let asked = switch(&fixture, 1, Fill::Maximized, true);
        (fixture, asked)
    };
    for (fixture, asked) in [mode(), maximized()] {
        fixture.change(1, |toplevel| resize(toplevel, asked));
        fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
        fixture.change(1, |toplevel| resize(toplevel, (asked.0 + 50.0, asked.1 + 30.0)));
        fixture.take();
        fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
        assert_eq!(size_asked_for(&fixture.take(), 1), asked);
    }
}

/// The pointer can leave the window of the launcher meanwhile.
fn resized_window_stays_in_reach() {
    let fixture = Fixture::new(&[1]);
    let start = fixture.at(1, 0.0, 0.0);
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 1));
    fixture.change(1, |toplevel| {
        toplevel.height += 300.0;
        toplevel.input_height += 300.0;
    });
    // The bottom edge stays where it is.
    assert_eq!(fixture.at(1, 0.0, 0.0).y, start.y - 300.0);
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    assert_eq!((fixture.at(1, 0.0, 0.0).x, fixture.at(1, 0.0, 0.0).y), (start.x, 0.0));
}

/// Beside the list there is no room for it then, but it has to be seen.
fn new_window_without_a_title_bar_is_on_a_narrow_screen() {
    for width in [333.0, 373.0, 411.0] {
        let fixture = Fixture::new(&[]);
        fixture.ui.window().set_size(LogicalSize::new(width, 800.0));
        fixture.open(toplevel(1));
        let x = fixture.at(1, 0.0, 0.0).x;
        assert!((0.0..=width - 120.0).contains(&x), "at {x} of {width}");
    }
}

/// Only its right part is to be seen, which goes when the client makes the window narrower.
fn window_beyond_the_left_edge_stays_in_reach_when_it_gets_narrower() {
    let fixture = Fixture::new(&[1]);
    move_window(&fixture, 1, LogicalPosition::new(-230.0, 100.0));
    assert!(fixture.at(1, 170.0, 0.0).x < 0.0);
    fixture.change(1, |toplevel| resize(toplevel, (170.0, 184.0)));
    let right = fixture.at(1, 170.0, 0.0).x;
    assert!(right >= 120.0, "it ends at {right}");
}

/// It was dragged beyond the left edge, and is narrower when it floats again: as the screen has become
/// narrower, or as its client does not do what it is asked for.
fn window_beyond_the_left_edge_is_in_reach_after_it_filled_the_area() {
    for obeys in [true, false] {
        let fixture = Fixture::new(&[1]);
        move_window(&fixture, 1, LogicalPosition::new(-350.0, 100.0));
        fixture.change(1, |toplevel| toplevel.fullscreen = true);
        fixture.change(1, |toplevel| resize(toplevel, (218.0, 400.0)));
        if obeys {
            fixture.ui.window().set_size(LogicalSize::new(434.0, 600.0));
            fixture.settle();
        }
        fixture.take();
        fixture.change(1, |toplevel| toplevel.fullscreen = false);
        let asked = size_asked_for(&fixture.take(), 1);
        let width = if obeys { asked.0 } else { 218.0 };
        fixture.change(1, |toplevel| resize(toplevel, (width, asked.1)));
        let right = fixture.at(1, width, 0.0).x;
        assert!(right >= 120.0, "obeys: {obeys}, {width} wide, it ends at {right}");
    }
}

/// The client answers the end of the resize only when its window fills the area.
fn window_resized_beyond_the_top_is_back_after_it_filled_the_area() {
    let fixture = Fixture::new(&[1]);
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 1));
    fixture.change(1, |toplevel| resize(toplevel, (SIZE.0, SIZE.1 + 300.0)));
    assert!(fixture.at(1, 0.0, 0.0).y < 0.0);
    fixture.click("Full screen");
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    fixture.click("Windows");
    let top = fixture.at(1, 0.0, 0.0).y;
    assert!(top >= 0.0, "it begins at {top}");
}

/// The frame is still about as wide as the area then, the window is not.
fn window_dragged_while_it_begins_to_float_stays_in_reach() {
    let fixture = Fixture::new(&[]);
    fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
    fixture.activate(1);
    fixture.click("Full screen");
    let windows = fixture.find("Windows").unwrap();
    fixture.click_at(windows);
    fixture.run_callbacks();
    let button = PointerEventButton::Left;
    let position = fixture.at(1, 200.0, -24.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button });
    for x in [position.x - 300.0, 0.0] {
        let position = LogicalPosition::new(x, 200.0);
        fixture.send(WindowEvent::PointerMoved { position });
        fixture.run_callbacks();
    }
    let position = LogicalPosition::new(0.0, 200.0);
    fixture.send(WindowEvent::PointerReleased { position, button });
    fixture.settle();
    let right = fixture.at(1, SIZE.0, 0.0).x;
    assert!(right >= 120.0, "it ends at {right}");
}

/// The buttons that answer a dialog are at its right end.
fn new_window_wider_than_the_space_beside_the_list_is_on_the_screen() {
    for (width, client) in [(SCREEN.0, 1000.0), (800.0, 780.0), (800.0, SIZE.0)] {
        for server_decorated in [false, true] {
            let fixture = Fixture::new(&[]);
            fixture.ui.window().set_size(LogicalSize::new(width, 480.0));
            for id in 1..=3 {
                let mut wide = WaylandToplevel { server_decorated, ..toplevel(id) };
                resize(&mut wide, (client, 400.0));
                fixture.open(wide);
                let left = fixture.at(id, 0.0, 0.0).x;
                assert!(left >= 0.0 && left + client <= width, "{id}, {client} wide, is at {left} of {width}");
            }
        }
    }
}

/// The buttons in the title bar of the only window can be seen as a whole, and do what they are for.
fn assert_buttons_on_screen(fixture: &Fixture, id: i32, width: f32) {
    let client = fixture.toplevels.row_data(fixture.row(id)).unwrap().width;
    let what = format!("{id}, {client} wide, at {width}");
    let close = fixture.find("Close").unwrap_or_else(|| panic!("no Close of {what}"));
    let minimize = fixture.find("Minimize").unwrap_or_else(|| panic!("no Minimize of {what}"));
    // Each is 48 pixels wide.
    assert!(minimize.x >= 24.0 && close.x + 24.0 <= width, "{minimize:?} and {close:?} of {what}");
    assert_eq!(fixture.click("Minimize"), [SetMinimized(id, true)], "{what}");
    assert_eq!(fixture.click("Close"), [Close(id)], "{what}");
}

/// Where the list leaves too little room for a title bar, a window begins over the list: its buttons
/// have to be on the screen. Elsewhere it begins where one without a title bar does.
fn new_window_has_its_buttons_on_a_narrow_screen() {
    let launcher = |width: f32| {
        let fixture = Fixture::new(&[]);
        fixture.ui.window().set_size(LogicalSize::new(width, 1000.0));
        fixture
    };
    let open = |fixture: &Fixture, id, server_decorated| {
        fixture.open(WaylandToplevel { server_decorated, ..toplevel(id) });
        fixture.activate(id);
    };
    // 576, 480 and 411 are a screen of 720x1280 at scale factors of 1.25, 1.5 and 1.75. The title bar
    // of a client that is narrower than 144 pixels is wider than the client.
    for width in [720.0, 594.0, 576.0, 480.0, 411.0] {
        for client in [20.0, 100.0, 144.0, 320.0, SIZE.0] {
            let fixture = launcher(width);
            // Each begins a step further than the one before it, also when that is gone.
            for id in 1..=6 {
                let mut toplevel = WaylandToplevel { server_decorated: true, ..toplevel(id) };
                resize(&mut toplevel, (client, 200.0));
                fixture.open(toplevel);
                fixture.activate(id);
                assert_buttons_on_screen(&fixture, id, width);
                fixture.remove(id);
            }
        }
    }
    for width in [SCREEN.0, 853.0, 720.0] {
        let (decorated, other) = (launcher(width), launcher(width));
        for id in [1, 2, 3] {
            open(&decorated, id, true);
            open(&other, id, false);
            assert_eq!(decorated.at(id, 0.0, 0.0).x, other.at(id, 0.0, 0.0).x, "{id} at {width}");
        }
    }
}

/// Gives the launcher's window another size, and long enough for all that follows from it.
fn change_screen(fixture: &Fixture, size: (f32, f32)) {
    fixture.ui.window().set_size(LogicalSize::new(size.0, size.1));
    fixture.settle();
}

/// The launcher with one window of this size, with a title bar of the launcher or one of its client.
fn one_window(server_decorated: bool, size: (f32, f32)) -> Fixture {
    let fixture = Fixture::new(&[]);
    let mut window = WaylandToplevel { server_decorated, ..toplevel(1) };
    resize(&mut window, size);
    fixture.open(window);
    fixture.activate(1);
    fixture.take();
    fixture
}

/// A menu that is not on the screen as a whole anymore could not be used, and the next press would only
/// close it.
fn menu_is_closed_when_a_smaller_screen_cuts_it_off() {
    for mode in ["Windows", "Full screen"] {
        // Cut off at the bottom, at the right, and not at all.
        for (x, y, size, closes) in [
            (0.0, 380.0, (1280.0, 440.0), true),
            (450.0, 100.0, (720.0, 1280.0), true),
            (0.0, 100.0, (800.0, 480.0), false),
        ] {
            let case = format!("{mode}, a menu at {x}, {y} on {size:?}");
            let fixture = one_window(true, SIZE);
            let calls = fixture.calls.clone();
            fixture.ui.global::<WaylandCompositor>().on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
            fixture.click(mode);
            open_menu(&fixture, 1, y);
            place_popup(&fixture, 1, (x, y), (100.0, 30.0));
            fixture.take();
            change_screen(&fixture, size);
            let calls = fixture.take();
            assert_eq!(calls.windows(CLOSE.len()).any(|calls| calls == CLOSE), closes, "{case}: {calls:?}");
        }
    }
}

/// Like a new window, as the lower end of one that is higher than the screen is out of reach. Nothing is
/// asked for on the way to another size.
fn floating_window_is_made_to_fit_a_smaller_screen() {
    for (server_decorated, bar) in [(false, 0.0), (true, 48.0)] {
        let fixture = one_window(server_decorated, (860.0, 700.0));
        change_screen(&fixture, (1280.0, 760.0));
        assert_eq!(fixture.take(), [], "it fits");
        for height in [700.0, 600.0, 500.0, 600.0, 700.0, 800.0] {
            fixture.ui.window().set_size(LogicalSize::new(1280.0, height));
            fixture.run_callbacks();
            mock_elapsed_time(Duration::from_millis(16));
        }
        assert_eq!(fixture.take(), [], "a size on the way");
        change_screen(&fixture, (800.0, 480.0));
        assert_eq!(size_asked_for(&fixture.take(), 1), (800.0, 480.0 - bar));
        assert_eq!(fixture.take(), [], "asked again");
    }
}

/// A window that is made smaller under the pointer that moves it, or below an open menu, which some
/// clients close then. It is afterwards.
fn window_in_use_is_made_to_fit_a_smaller_screen_later() {
    for use_of_it in ["moved by its client", "moved by its title bar", "a menu"] {
        let fixture = one_window(true, (860.0, 700.0));
        let (position, button) = (fixture.at(1, 50.0, -20.0), PointerEventButton::Left);
        match use_of_it {
            "moved by its client" => fixture.change(1, |toplevel| toplevel.moving = true),
            "a menu" => open_menu(&fixture, 1, 20.0),
            _ => {
                fixture.send(WindowEvent::PointerMoved { position });
                fixture.send(WindowEvent::PointerPressed { position, button });
            }
        }
        fixture.take();
        change_screen(&fixture, (800.0, 480.0));
        let calls = fixture.take();
        assert!(!calls.iter().any(|call| matches!(call, Resize(..))), "{use_of_it}: {calls:?}");
        match use_of_it {
            "moved by its client" => fixture.change(1, |toplevel| toplevel.moving = false),
            "a menu" => close_popup(&fixture, 1),
            _ => fixture.send(WindowEvent::PointerReleased { position, button }),
        }
        assert_eq!(size_asked_for(&fixture.take(), 1), (800.0, 432.0), "{use_of_it}, afterwards");
    }
}

/// One that was on the screen as a whole stays that where it fits. Where it does not, its buttons do.
fn windows_come_along_with_a_smaller_screen() {
    let fixture = one_window(true, SIZE);
    let button = PointerEventButton::Left;
    let position = fixture.at(1, 50.0, -20.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button });
    let position = LogicalPosition::new(790.0, 330.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerReleased { position, button });
    fixture.settle();
    let corner = fixture.at(1, SIZE.0, SIZE.1);
    assert!(corner.x > 900.0 && corner.x <= SCREEN.0 && corner.y > 620.0 && corner.y <= SCREEN.1, "{corner:?}");
    change_screen(&fixture, (900.0, 620.0));
    let corner = fixture.at(1, SIZE.0, SIZE.1);
    assert_eq!((corner.x, corner.y), (900.0, 620.0));
    change_screen(&fixture, (480.0, 800.0));
    assert_buttons_on_screen(&fixture, 1, 480.0);
}

/// It is an on-screen keyboard, which is of no use where most of it is out of sight.
fn input_method_window_stays_at_the_bottom_of_another_screen() {
    for mode in ["Windows", "Full screen"] {
        let fixture = Fixture::new(&[1]);
        fixture.ui.global::<WaylandCompositor>().set_input_method_connected(true);
        let mut window = input_method(2);
        resize(&mut window, (400.0, 200.0));
        fixture.open(window);
        fixture.click(mode);
        for size in [SCREEN, (800.0, 480.0), PORTRAIT, SCREEN] {
            change_screen(&fixture, size);
            assert_eq!(fixture.at(2, 0.0, 200.0).y, size.1, "{mode}, {size:?}");
        }
    }
}

/// The tab of the active window and its close button are inside of the row.
/// A window that came larger than the launcher's could not be moved up to reach its lower end.
fn new_window_is_no_larger_than_the_screen() {
    const LOW: (f32, f32) = (853.0, 480.0);
    const LARGE: (f32, f32) = (1096.0, 859.0);
    let low_launcher = || {
        let fixture = Fixture::new(&[]);
        fixture.ui.window().set_size(LogicalSize::new(LOW.0, LOW.1));
        fixture.take();
        fixture
    };
    let window = |id, server_decorated, size| {
        let mut window = toplevel(id);
        window.server_decorated = server_decorated;
        resize(&mut window, size);
        window
    };

    for (server_decorated, bar) in [(false, 0.0), (true, 48.0)] {
        let fixture = low_launcher();
        fixture.open(window(1, server_decorated, LARGE));
        assert_eq!(size_asked_for(&fixture.take(), 1), (LOW.0, LOW.1 - bar));
        fixture.open(window(2, server_decorated, (500.0, 400.0)));
        let calls = fixture.take();
        assert!(!calls.iter().any(|call| matches!(call, Resize(2, ..))), "{calls:?}");

        // One that appears in full screen mode floats when windows mode is chosen.
        let fixture = low_launcher();
        fixture.click("Full screen");
        fixture.open(window(1, server_decorated, LARGE));
        let filled = size_asked_for(&fixture.take(), 1);
        fixture.change(1, |toplevel| resize(toplevel, filled));
        let calls = fixture.click("Windows");
        assert_eq!(size_asked_for(&calls, 1), (LOW.0, LOW.1 - bar));
    }
}

fn assert_tab_in_row(fixture: &Fixture, id: i32, width: f32) {
    let tab = fixture.find(&title(id)).unwrap_or_else(|| panic!("no tab of {id}"));
    assert!(tab.x > 380.0 && tab.x < width, "the tab of {id} is at {}", tab.x);
}

fn active_tab_stays_in_sight() {
    let ids = [1, 2, 3, 4, 5, 6];
    let fixture = Fixture::new(&ids);
    fixture.click("Full screen");
    // At the last one the row is as wide as less than a tab.
    for width in [800.0, 640.0, 470.0] {
        fixture.ui.window().set_size(LogicalSize::new(width, SCREEN.1));
        fixture.settle();
        assert_tab_in_row(&fixture, 6, width);
    }
}

/// A wheel that turns up and down is what most mice have.
fn wheel_scrolls_the_tabs() {
    let fixture = Fixture::new(&[1, 2, 3, 4, 5, 6]);
    fixture.click("Full screen");
    fixture.ui.window().set_size(LogicalSize::new(800.0, SCREEN.1));
    fixture.settle();
    assert_eq!(fixture.find(&title(1)), None, "all tabs fit");
    let wheel = |delta_y| {
        for _ in 0..20 {
            let position = LogicalPosition::new(500.0, 25.0);
            fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y });
            fixture.settle();
        }
    };
    wheel(60.0);
    assert!(fixture.find(&title(1)).is_some() && fixture.find(&title(6)).is_none());
    wheel(-60.0);
    assert!(fixture.find(&title(6)).is_some() && fixture.find(&title(1)).is_none());
}

/// A screen beside whose list there are 342 pixels.
const PORTRAIT: (f32, f32) = (720.0, 1280.0);
/// What the tab of a window shows that is larger than the area.
const PARTS: &str = "↔";

/// Two windows in full screen mode on such a screen, the second one active and larger than the area
/// by this much, and where it is to begin with.
fn cut_off_window(wider: f32, higher: f32) -> (Fixture, LogicalPosition) {
    let fixture = Fixture::new(&[1, 2]);
    fixture.ui.window().set_size(LogicalSize::new(PORTRAIT.0, PORTRAIT.1));
    fixture.take();
    // Without a click, as a window is over the switch.
    fixture.ui.set_fill_mode(true);
    let (width, height) = size_asked_for(&fixture.take(), 2);
    for id in [1, 2] {
        fixture.change(id, |toplevel| resize(toplevel, (width + wider, height + higher)));
    }
    let start = fixture.at(2, 0.0, 0.0);
    assert_eq!(fixture.at(2, width, height), LogicalPosition::new(PORTRAIT.0, PORTRAIT.1));
    (fixture, start)
}

/// Taps on the tab of the second window, the active one, and returns how far that has moved its content
/// from where it began, to the left and up.
fn tap_tab(fixture: &Fixture, start: LogicalPosition) -> (f32, f32) {
    assert_eq!(requests(fixture.click(&title(2))), [Activate(2)]);
    let now = fixture.at(2, 0.0, 0.0);
    (start.x - now.x, start.y - now.y)
}

fn window_that_fits_is_not_moved_by_its_tab() {
    // Where the area has no whole number of pixels, a client can be told a size a little larger.
    for larger in [0.0, 0.5] {
        let (fixture, start) = cut_off_window(larger, larger);
        assert_eq!(fixture.find(PARTS), None);
        for _ in 0..3 {
            assert_eq!(tap_tab(&fixture, start), (0.0, 0.0));
        }
    }
}

/// Part by part to the right end, and back to the beginning. The tab gives it the keyboard as ever.
fn tab_shows_the_parts_of_a_wide_window() {
    let (fixture, start) = cut_off_window(400.0, 0.0);
    assert!(fixture.find(PARTS).is_some(), "no mark on the tab");
    fixture.click_background();
    assert_eq!(tap_tab(&fixture, start), (342.0, 0.0));
    fixture.assert_keys_go_to_a_window();
    assert_eq!(tap_tab(&fixture, start), (400.0, 0.0));
    assert_eq!(tap_tab(&fixture, start), (0.0, 0.0));
    // Two quick taps show two parts.
    let tab = fixture.find(&title(2)).unwrap();
    fixture.click_at(tab);
    fixture.run_callbacks();
    fixture.click_at(tab);
    fixture.settle();
    assert_eq!(start.x - fixture.at(2, 0.0, 0.0).x, 400.0);
    // A click in the content gets to the client, at the edge of the area, and none to the list.
    fixture.take();
    fixture.click_at(LogicalPosition::new(start.x + 5.0, start.y + 100.0));
    assert!(fixture.take().contains(&PointerButton(true)));
    assert_eq!(fixture.click("First"), [Launch(0)]);
}

fn tab_shows_the_lower_parts_after_the_right_ones() {
    let (fixture, start) = cut_off_window(100.0, 200.0);
    for part in [(100.0, 0.0), (0.0, 200.0), (100.0, 200.0), (0.0, 0.0)] {
        assert_eq!(tap_tab(&fixture, start), part);
    }
    let (fixture, start) = cut_off_window(0.0, 200.0);
    assert!(fixture.find(PARTS).is_some(), "no mark on the tab");
    assert_eq!(tap_tab(&fixture, start), (0.0, 200.0));
    assert_eq!(tap_tab(&fixture, start), (0.0, 0.0));
}

/// The first tap on a tab only switches to its window, which shows the part it did before.
fn tab_of_another_window_moves_nothing() {
    let (fixture, start) = cut_off_window(400.0, 0.0);
    assert_eq!(tap_tab(&fixture, start), (342.0, 0.0));
    let places = |fixture: &Fixture| (fixture.at(1, 0.0, 0.0), fixture.at(2, 0.0, 0.0));
    let before = places(&fixture);
    assert_eq!(fixture.click(&title(1)), [Activate(1)]);
    fixture.activate(1);
    assert_eq!(places(&fixture), before);
    assert_eq!(fixture.click(&title(2)), [Activate(2)]);
    fixture.activate(2);
    assert_eq!(places(&fixture), before);
}

fn window_that_shrinks_shows_its_beginning() {
    let (fixture, start) = cut_off_window(400.0, 200.0);
    for _ in 0..4 {
        tap_tab(&fixture, start);
    }
    assert_eq!(tap_tab(&fixture, start), (400.0, 200.0));
    fixture.change(2, |toplevel| resize(toplevel, (442.0, 1328.0)));
    let now = fixture.at(2, 0.0, 0.0);
    assert_eq!((start.x - now.x, start.y - now.y), (100.0, 100.0), "beyond its end");
    fixture.change(2, |toplevel| resize(toplevel, (342.0, 1228.0)));
    assert_eq!(fixture.at(2, 0.0, 0.0), start);
    assert_eq!(fixture.find(PARTS), None);
}

fn windows_mode_shows_the_beginning() {
    let (fixture, start) = cut_off_window(400.0, 200.0);
    fixture.click("Windows");
    let floating = fixture.at(2, 0.0, 0.0);
    fixture.ui.set_fill_mode(true);
    fixture.settle();
    for _ in 0..4 {
        tap_tab(&fixture, start);
    }
    assert_eq!(tap_tab(&fixture, start), (400.0, 200.0));
    fixture.click("Windows");
    assert_eq!(fixture.at(2, 0.0, 0.0), floating);
    fixture.ui.set_fill_mode(true);
    fixture.settle();
    assert_eq!(fixture.at(2, 0.0, 0.0), start);
}

/// The menu is not a reason to draw the parts of the window that are out of the area over the list.
fn menu_leaves_the_list_free_in_a_later_part() {
    let (fixture, start) = cut_off_window(400.0, 0.0);
    assert_eq!(tap_tab(&fixture, start), (342.0, 0.0));
    let views = fixture.toplevels.row_data(1).unwrap().views;
    open_menu(&fixture, 2, 300.0);
    let views = views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap();
    let menu = WaylandView { x: 350.0, ..views.row_data(1).unwrap() };
    views.set_row_data(1, menu);
    fixture.settle();
    assert!(fixture.shows(MENU), "the menu is cut off");
    fixture.click_at(fixture.at(2, 400.0, 315.0));
    assert!(fixture.take().contains(&PointerButton(true)));
    assert_eq!(fixture.at(2, 342.0, 0.0), start, "the window moved for the menu");
    let calls = fixture.click("First");
    assert!(calls.contains(&Launch(0)) && !calls.contains(&PointerMoved(2)), "{calls:?}");
}

/// The tag of the image of a menu, as the id is that of a window.
const MENU: i32 = 77;

/// What closes a menu, also while a finger that was lifted from a window counts as down still.
const CLOSE: [Call; 5] = [PointerLeft, PointerButton(false), PointerLeft, PointerButton(true), PointerButton(false)];

/// The client opens a menu this far below the top of its window, 30 pixels high.
fn open_menu(fixture: &Fixture, id: i32, y: f32) {
    let toplevel = fixture.toplevels.row_data(fixture.row(id)).unwrap();
    let views = toplevel.views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap();
    let image = Image::from_rgba8(SharedPixelBuffer::new(MENU as u32, 1));
    views.push(WaylandView { y, width: 100.0, height: 30.0, image, popup: true, ..Default::default() });
    fixture.change(id, |toplevel| {
        toplevel.input_y = y.min(0.0);
        toplevel.input_height = toplevel.input_height.max(y + 30.0) - toplevel.input_y;
    });
}

/// The launcher keeps such a press to itself, so it has to tell the compositor about it: as one on
/// no window, before anything else happens.
fn press_on_the_launcher_closes_a_menu() {
    // Also while a finger that was lifted from a window counts as down still.
    let close = CLOSE;
    let press = |fixture: &Fixture, position| {
        fixture.send(WindowEvent::PointerMoved { position });
        fixture.take();
        let button = PointerEventButton::Left;
        fixture.send(WindowEvent::PointerPressed { position, button });
        let calls = fixture.take();
        fixture.send(WindowEvent::PointerReleased { position, button });
        calls
    };
    for (mode, places) in [
        ("Windows", &["background", "Client 1", "First", "Minimize", "Full screen"][..]),
        ("Full screen", &["background", "Client 1", "empty part of the tab row", "Windows"]),
    ] {
        for place in places {
            let fixture = Fixture::new(&[]);
            let calls = fixture.calls.clone();
            let global = fixture.ui.global::<WaylandCompositor>();
            global.on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
            fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
            fixture.activate(1);
            fixture.click(mode);
            let position = match *place {
                "background" => BACKGROUND,
                "empty part of the tab row" => LogicalPosition::new(SCREEN.0 - 100.0, 25.0),
                label => fixture.find(label).unwrap(),
            };
            let calls = press(&fixture, position);
            assert!(!calls.contains(&PointerButton(true)), "{mode}, {place}, no menu: {calls:?}");
            fixture.click(mode);
            open_menu(&fixture, 1, 20.0);
            let calls = press(&fixture, position);
            assert!(calls.starts_with(&close), "{mode}, {place}: {calls:?}");
        }
    }
}

/// What the compositor makes of this. A press is one only if the button counts as up, and the pointer leaves
/// no window while the button is down. Returns how often a window was pressed and whether a press on
/// nothing came, which closes a menu.
fn presses(calls: &[Call]) -> (usize, bool) {
    let (mut down, mut on_window, mut on_windows, mut on_nothing) = (false, false, 0, false);
    for call in calls {
        match call {
            PointerMoved(_) => on_window = true,
            PointerLeft if !down => on_window = false,
            PointerButton(true) if !down => {
                down = true;
                if on_window {
                    on_windows += 1;
                } else {
                    on_nothing = true;
                }
            }
            PointerButton(false) => down = false,
            _ => {}
        }
    }
    assert!(!down, "the button stays down: {calls:?}");
    (on_windows, on_nothing)
}

/// A finger is on a window, another one lands on the launcher and the first is lifted. Slint tells that
/// as a press of the second, while the item still holds back the release of the first.
fn second_finger_on_the_launcher_closes_a_menu() {
    for (mode, places) in [
        ("Windows", &["background", "Client 1", "First"][..]),
        ("Full screen", &["background", "Client 1", "empty part of the tab row"]),
    ] {
        for place in places {
            // On the window, and on its menu.
            for on_client in [(250.0, 200.0), (50.0, 35.0)] {
                let fixture = Fixture::new(&[]);
                record_pointer_left(&fixture);
                fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
                fixture.activate(1);
                fixture.click(mode);
                open_menu(&fixture, 1, 20.0);
                let second = match *place {
                    "background" => BACKGROUND,
                    "empty part of the tab row" => LogicalPosition::new(SCREEN.0 - 100.0, 25.0),
                    label => fixture.find(label).unwrap(),
                };
                let first = fixture.at(1, on_client.0, on_client.1);
                fixture.take();
                for (finger, phase, position) in [
                    (0, TouchPhase::Started, first),
                    (1, TouchPhase::Started, second),
                    (0, TouchPhase::Ended, first),
                    (1, TouchPhase::Ended, second),
                ] {
                    fixture.send(WindowEvent::internal(InternalEvent::Touch {
                        id: finger,
                        position: LogicalPoint::new(position.x, position.y),
                        phase,
                        event_time: None,
                        history: Default::default(),
                    }));
                    // Not as long as the item waits for the first finger.
                    fixture.run_callbacks();
                }
                let calls = fixture.take();
                assert_eq!(presses(&calls), (1, true), "{mode}, {place}, {on_client:?}: {calls:?}");
            }
        }
    }
}

/// A menu is put where there is room in the window of the launcher, not only in the area.
fn menu_reaches_over_the_tabs() {
    let fixture = Fixture::new(&[1]);
    fixture.click("Full screen");
    open_menu(&fixture, 1, -40.0);
    assert!(fixture.shows(MENU), "the menu is cut off");
    // It gets the click, and not the tab below it.
    fixture.click_at(fixture.at(1, 50.0, -25.0));
    let calls = fixture.take();
    assert!(calls.contains(&PointerMoved(1)) && calls.contains(&PointerButton(true)), "{calls:?}");
}

/// When the keyboard takes the window to the place of the tabs, a menu that would leave the screen is
/// closed, to have room when it is opened again. One that still fits stays.
fn menu_is_not_cut_off_by_the_keyboard() {
    for (y, closes) in [(-40.0, true), (20.0, false)] {
        let fixture = Fixture::new(&[1, 2]);
        fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
        fixture.click("Full screen");
        let calls = fixture.calls.clone();
        fixture.ui.global::<WaylandCompositor>().on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
        open_menu(&fixture, 2, y);
        assert!(fixture.at(2, 0.0, y).y >= 0.0 && fixture.shows(MENU));
        let calls = fixture.click("Keyboard");
        assert_eq!(fixture.at(2, 0.0, 0.0).y, 0.0, "the tabs are not covered");
        assert_eq!(calls.windows(CLOSE.len()).any(|calls| calls == CLOSE), closes, "a menu at {y}: {calls:?}");
    }
}

/// Bringing the keyboard up moves a floating window up, and Hide moves windows down again. A menu goes
/// with its window: one that would leave the screen is closed, one that stays on it is not.
fn menu_does_not_leave_the_screen_with_its_window() {
    for (mode, key, y, closes) in [
        ("Windows", "Keyboard", -30.0, true),
        ("Windows", "Keyboard", 20.0, false),
        ("Windows", "Hide", 430.0, true),
        ("Windows", "Hide", 20.0, false),
        ("Full screen", "Hide", 440.0, true),
        ("Full screen", "Hide", 20.0, false),
    ] {
        let case = format!("{mode}, {key}, a menu at {y}");
        let fixture = Fixture::new(&[1, 2]);
        fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
        fixture.click(mode);
        if key == "Hide" {
            fixture.click("Keyboard");
        }
        let calls = fixture.calls.clone();
        fixture.ui.global::<WaylandCompositor>().on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
        open_menu(&fixture, 2, y);
        // It is 30 pixels high.
        let on_screen = |fixture: &Fixture| (0.0..=LOW_SCREEN.1 - 30.0).contains(&fixture.at(2, 0.0, y).y);
        assert!(on_screen(&fixture), "{case}: not on the screen to begin with");
        let calls = fixture.click(key);
        assert_eq!(on_screen(&fixture), !closes, "{case}: the window is not where it should be");
        assert_eq!(calls.windows(CLOSE.len()).any(|calls| calls == CLOSE), closes, "{case}: {calls:?}");
    }
}

/// A menu holds its window where that was moved up to for a text field, until the keyboard is called
/// up for keys: then the window goes where the menu is above the keyboard, and the menu stays open.
fn menu_does_not_leave_the_screen_when_keys_are_called_up() {
    let fixture = Fixture::new(&[1]);
    fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
    // Without tabs, so that the keyboard changes nothing about where the area begins.
    fixture.change(1, |toplevel| toplevel.maximized = true);
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_text_input_toplevel(1);
    global.set_text_input_y(SIZE.1 - 30.0);
    global.set_text_input_height(20.0);
    global.set_text_input_active(true);
    fixture.settle();
    let menu = SIZE.1 + 60.0;
    open_menu(&fixture, 1, menu);
    global.set_text_input_active(false);
    global.set_text_input_toplevel(0);
    global.set_text_input_height(0.0);
    fixture.settle();
    let on_screen = || fixture.at(1, 0.0, menu).y + 30.0 <= LOW_SCREEN.1;
    assert!(on_screen(), "not on the screen to begin with");
    let calls = fixture.calls.clone();
    global.on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
    let calls = fixture.click("Keyboard");
    // The keyboard has five rows of keys.
    let bottom = fixture.at(1, 0.0, menu).y + 30.0;
    assert!((30.0..=LOW_SCREEN.1 - 276.0).contains(&bottom), "the menu ends at {bottom}");
    assert!(!calls.windows(CLOSE.len()).any(|calls| calls == CLOSE), "{calls:?}");
}

/// The window is moved up for its text field, below the tabs. What opens while typing, like a list of
/// completions, is no reason to have its content cover them.
fn tabs_stay_in_reach_while_typing_with_a_popup() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
    fixture.click("Full screen");
    let place = fixture.at(2, 0.0, 0.0).y;
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_text_input_toplevel(2);
    global.set_text_input_y(SIZE.1 - 30.0);
    global.set_text_input_height(20.0);
    global.set_text_input_active(true);
    fixture.settle();
    assert!(fixture.at(2, 0.0, 0.0).y < place, "not moved up");
    open_menu(&fixture, 2, 100.0);
    fixture.settle();
    assert!(fixture.at(2, 0.0, 0.0).y < place, "not moved up anymore");
    let calls = fixture.click(&title(1));
    assert!(calls.contains(&Activate(1)), "{calls:?}");
}

/// Changes where the topmost view of a toplevel is and how large, as when a popup opens somewhere else.
fn place_popup(fixture: &Fixture, id: i32, (x, y): (f32, f32), (width, height): (f32, f32)) {
    let views = fixture.toplevels.row_data(fixture.row(id)).unwrap().views;
    let views = views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap();
    let last = views.row_count() - 1;
    views.set_row_data(last, WaylandView { x, y, width, height, ..views.row_data(last).unwrap() });
    fixture.settle();
}

fn close_popup(fixture: &Fixture, id: i32) {
    let views = fixture.toplevels.row_data(fixture.row(id)).unwrap().views;
    let views = views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap();
    views.remove(views.row_count() - 1);
    fixture.settle();
}

/// A submenu that opens to the left would lie under the keys below the list, or above the keyboard on a
/// narrow screen. They go until it is closed, and one that is beside them leaves them.
fn menu_over_the_keys_hides_them() {
    let labels = ["Keyboard", "Scroll", "Right click"];
    for (screen, mode) in
        [(LOW_SCREEN, "Windows"), (LOW_SCREEN, "Full screen"), (PORTRAIT, "Windows"), (PORTRAIT, "Full screen")]
    {
        let fixture = Fixture::new(&[1]);
        fixture.ui.window().set_size(LogicalSize::new(screen.0, screen.1));
        fixture.click(mode);
        let start = fixture.at(1, 0.0, 0.0);
        let keys = || labels.map(|key| fixture.find(key).is_some());
        let case = |what: &str| format!("{screen:?}, {mode}, {what}");
        // Above the keys, right of them, on them, and on the Keyboard button alone.
        let low = screen.1 - 60.0;
        for (x, y, there) in [(200.0, 300.0, true), (360.0, low, true), (200.0, low, false), (30.0, low, false)] {
            open_menu(&fixture, 1, y - start.y);
            place_popup(&fixture, 1, (x - start.x, y - start.y), (100.0, 30.0));
            assert_eq!(keys(), [there; 3], "{}", case(&format!("a menu at {x}, {y}")));
            close_popup(&fixture, 1);
            assert_eq!(keys(), [true; 3], "{}", case(&format!("the menu at {x}, {y} is closed")));
        }

        // A popup that stays in a window that is not in use does not keep them away, nor does one that
        // goes with its window.
        open_menu(&fixture, 1, low - start.y);
        place_popup(&fixture, 1, (200.0 - start.x, low - start.y), (100.0, 30.0));
        assert_eq!(keys(), [false; 3], "{}", case("before another window opens"));
        fixture.open(toplevel(2));
        fixture.activate(2);
        assert_eq!(keys(), [true; 3], "{}", case("another window is in use"));
        fixture.activate(1);
        assert_eq!(keys(), [false; 3], "{}", case("back in the window with the menu"));
        fixture.remove(1);
        fixture.activate(2);
        assert_eq!(keys(), [true; 3], "{}", case("the window is gone"));
    }

    // Above the keyboard on a narrow screen.
    let fixture = Fixture::new(&[1]);
    fixture.ui.window().set_size(LogicalSize::new(PORTRAIT.0, PORTRAIT.1));
    fixture.click("Keyboard");
    let start = fixture.at(1, 0.0, 0.0);
    let key = fixture.find("Scroll").unwrap();
    assert!(key.y < fixture.find("Esc").unwrap().y, "not above the keyboard");
    // A window moves up for a menu to end above them. This one is too high for that.
    open_menu(&fixture, 1, 0.0);
    place_popup(&fixture, 1, (key.x - 20.0 - start.x, 0.0), (100.0, 1000.0));
    assert!(fixture.find("Scroll").is_none() && fixture.find("Right click").is_none(), "above the keyboard");
    assert!(fixture.find("Esc").is_some(), "the keyboard is gone as well");
}

/// The content of a window is cut off while it is moved up for a text field. A popup that has that field, as
/// for a new name, has to be in there as a whole. A list of completions beside the field moves nothing.
fn popup_with_a_text_field_is_not_cut_off_at_the_left() {
    let moved_up = || {
        let fixture = Fixture::new(&[1, 2]);
        fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
        fixture.click("Full screen");
        let place = fixture.at(2, 0.0, 0.0);
        (fixture, place)
    };
    let field_at = |fixture: &Fixture, y: f32, height: f32| {
        let global = fixture.ui.global::<WaylandCompositor>();
        global.set_text_input_toplevel(2);
        global.set_text_input_y(y);
        global.set_text_input_height(height);
        global.set_text_input_active(true);
        fixture.settle();
    };

    // The client tells where the cursor is in the popup.
    let (fixture, place) = moved_up();
    open_menu(&fixture, 2, 330.0);
    place_popup(&fixture, 2, (-50.0, 330.0), (200.0, 60.0));
    assert_eq!(fixture.at(2, 0.0, 0.0), place, "without a text field");
    field_at(&fixture, SIZE.1 - 50.0, 20.0);
    assert!(fixture.at(2, 0.0, 0.0).y < place.y, "not moved up");
    assert_eq!(fixture.at(2, 0.0, 0.0).x, place.x + 50.0);
    // It stays there while a list opens from the field, further to the left.
    open_menu(&fixture, 2, 380.0);
    place_popup(&fixture, 2, (-80.0, 380.0), (200.0, 15.0));
    assert_eq!(fixture.at(2, 0.0, 0.0).x, place.x + 50.0, "with a list");
    close_popup(&fixture, 2);
    close_popup(&fixture, 2);
    assert_eq!(fixture.at(2, 0.0, 0.0).x, place.x, "the popup is closed");

    // It does not tell, and the popup opened after a press in the window. Typing changes nothing.
    let (fixture, place) = moved_up();
    fixture.click_at(fixture.at(2, 50.0, 50.0));
    open_menu(&fixture, 2, 330.0);
    place_popup(&fixture, 2, (-50.0, 330.0), (200.0, 60.0));
    field_at(&fixture, 0.0, 0.0);
    assert!(fixture.at(2, 0.0, 0.0).y < place.y, "not moved up without a cursor");
    assert_eq!(fixture.at(2, 0.0, 0.0).x, place.x + 50.0, "without a cursor");
    fixture.click("a");
    assert_eq!(fixture.at(2, 0.0, 0.0).x, place.x + 50.0, "after a letter");

    // The text field is in the window, and the list of completions below it.
    let (fixture, place) = moved_up();
    fixture.click_at(fixture.at(2, 50.0, 50.0));
    field_at(&fixture, SIZE.1 - 50.0, 20.0);
    let moved = fixture.at(2, 0.0, 0.0);
    assert!(moved.y < place.y, "not moved up for the window's own field");
    for letter in ["a", "b"] {
        fixture.click(letter);
        open_menu(&fixture, 2, SIZE.1 - 30.0);
        place_popup(&fixture, 2, (-50.0, SIZE.1 - 30.0), (200.0, 30.0));
        assert_eq!(fixture.at(2, 0.0, 0.0), moved, "with a list of completions");
        close_popup(&fixture, 2);
        assert_eq!(fixture.at(2, 0.0, 0.0), moved, "without the list");
    }
}

/// Its title bar would be below the tabs. A client that leaves again and again gets its way.
fn client_that_leaves_full_screen_is_sent_back() {
    let fixture = Fixture::new(&[]);
    fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
    fixture.activate(1);
    fixture.click("Full screen");
    let leave = || {
        fixture.change(1, |toplevel| toplevel.fullscreen = true);
        fixture.take();
        fixture.change(1, |toplevel| toplevel.fullscreen = false);
        fixture.take()
    };
    for _ in 0..3 {
        assert_eq!(leave(), [SetFullscreen(1, true)]);
    }
    assert_eq!(leave(), [], "without an end");
    // Much later it is the user who leaves.
    for _ in 0..5 {
        fixture.settle();
    }
    assert_eq!(leave(), [SetFullscreen(1, true)]);
}

/// The calls that put a toplevel in a state or end one.
fn states(calls: Vec<Call>) -> Vec<Call> {
    calls.into_iter().filter(|call| matches!(call, SetFullscreen(..) | SetMaximized(..))).collect()
}

/// Does what the launcher asked for, the way the compositor does: it tells the launcher at once,
/// without any time going by. Returns what that made the launcher ask for.
fn follow_states(fixture: &Fixture, calls: &[Call]) -> Vec<Call> {
    for call in calls {
        match *call {
            SetFullscreen(id, on) => fixture.change_now(id, |toplevel| toplevel.fullscreen = on),
            SetMaximized(id, on) => fixture.change_now(id, |toplevel| toplevel.maximized = on),
            _ => {}
        }
    }
    states(fixture.calls.take())
}

/// GTK has the name field and the buttons of a file dialog in the title bar it draws itself, and
/// hides that in full screen, but not when maximized.
fn client_that_draws_its_title_bar_keeps_it_in_full_screen_mode() {
    let fixture = Fixture::new(&[]);
    fixture.ui.set_fill_mode(true);
    fixture.open(toplevel(1));
    let calls = states(fixture.take());
    assert_eq!(calls, [SetMaximized(1, true)]);
    assert_eq!(follow_states(&fixture, &calls), []);
    // It is sent back like any other when it leaves that.
    fixture.change(1, |toplevel| toplevel.maximized = false);
    let calls = states(fixture.take());
    assert_eq!(calls, [SetMaximized(1, true)]);
    assert_eq!(follow_states(&fixture, &calls), []);

    fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(2) });
    let calls = states(fixture.take());
    assert_eq!(calls, [SetFullscreen(2, true)]);
    assert_eq!(follow_states(&fixture, &calls), []);

    fixture.ui.set_fill_mode(false);
    let calls = states(fixture.take());
    assert!(calls.contains(&SetMaximized(1, false)) && calls.contains(&SetFullscreen(2, false)), "{calls:?}");
    assert_eq!(follow_states(&fixture, &calls), []);
    let left = |id| fixture.toplevels.row_data(fixture.row(id)).unwrap();
    assert!([1, 2].iter().all(|id| !left(*id).maximized && !left(*id).fullscreen));
}

/// Both windows cover the area from the start, and one is chosen again as the other appears.
fn large_window_that_is_active_again_comes_to_rest() {
    let fixture = Fixture::new(&[]);
    fixture.ui.set_fill_mode(true);
    fixture.settle();
    let large = |id, activated| {
        let mut toplevel = WaylandToplevel { activated, ..toplevel(id) };
        resize(&mut toplevel, (1300.0, 900.0));
        toplevel
    };
    fixture.toplevels.push(large(1, true));
    mock_elapsed_time(Duration::ZERO);
    let activate = |activated| {
        let mut toplevel = fixture.toplevels.row_data(0).unwrap();
        toplevel.activated = activated;
        fixture.toplevels.set_row_data(0, toplevel);
    };
    activate(false);
    mock_elapsed_time(Duration::ZERO);
    fixture.toplevels.push(large(2, false));
    activate(true);
    mock_elapsed_time(Duration::from_millis(1));
    fixture.settle();
    let next = i_slint_core::platform::duration_until_next_timer_update();
    assert!(next.is_none_or(|next| next > Duration::from_millis(1)), "a timer goes on: {next:?}");
}

/// What a client asked for itself before the mode is not ended with the mode, and the size it had
/// before that is still the one to go back to.
fn client_that_was_maximized_stays_so_after_full_screen_mode() {
    let fixture = Fixture::new(&[1]);
    let asked = switch(&fixture, 1, Fill::Maximized, true);
    fixture.change(1, |toplevel| resize(toplevel, asked));
    let calls = fixture.click("Full screen");
    assert_eq!(states(calls.clone()), [SetMaximized(1, true)]);
    fixture.change(1, |toplevel| resize(toplevel, size_asked_for(&calls, 1)));
    let calls = states(fixture.click("Windows"));
    assert!(!calls.contains(&SetMaximized(1, false)), "{calls:?}");
    assert_eq!(switch(&fixture, 1, Fill::Maximized, false), SIZE);
}

/// A browser does this for a video. Its window has the size for that already, and is maximized again when the
/// page is done, also if the mode ends meanwhile.
fn client_goes_full_screen_by_itself_in_full_screen_mode() {
    let fixture = Fixture::new(&[1]);
    let calls = fixture.click("Full screen");
    let area = size_asked_for(&calls, 1);
    follow_states(&fixture, &calls);
    fixture.change(1, |toplevel| resize(toplevel, area));
    let place = fixture.at(1, 0.0, 0.0);
    fixture.take();
    // More often than a client is sent back that leaves its state.
    for _ in 0..5 {
        for on in [true, false] {
            fixture.change(1, |toplevel| toplevel.fullscreen = on);
            let calls = requests(fixture.take());
            assert_eq!(states(calls.clone()), [], "full screen: {on}");
            assert!(calls.iter().all(|call| *call == Resize(1, area.0, area.1)), "{calls:?}");
            assert_eq!(fixture.at(1, 0.0, 0.0), place, "full screen: {on}");
            assert!(fixture.shows(1) && fixture.find("Restore").is_none(), "full screen: {on}");
        }
    }

    fixture.change(1, |toplevel| toplevel.fullscreen = true);
    let calls = fixture.click_now("Windows");
    assert_eq!(size_asked_for(&calls, 1), SIZE);
    assert_eq!(follow_states(&fixture, &calls), []);
    let toplevel = fixture.toplevels.row_data(fixture.row(1)).unwrap();
    assert!(!toplevel.maximized && !toplevel.fullscreen, "{calls:?}");
}

/// The compositor does not maximize a window that cannot change its size, so nothing comes of what it is asked.
fn window_of_a_fixed_size_keeps_it_in_full_screen_mode() {
    let fixture = Fixture::new(&[1]);
    let floating = fixture.at(1, 0.0, 0.0);
    let calls = fixture.click("Full screen");
    assert_eq!(states(calls), [SetMaximized(1, true)]);
    let tab = fixture.find(&title(1)).expect("no tab");
    assert!(fixture.shows(1) && fixture.at(1, 0.0, 0.0).y > tab.y, "not below its tab");
    fixture.assert_keys_go_to_a_window();
    assert_eq!(requests(fixture.take()), [], "asked again");

    let calls = fixture.click("Windows");
    assert_eq!(size_asked_for(&calls, 1), SIZE);
    assert!(calls.contains(&SetMaximized(1, false)), "maximized as soon as it can be: {calls:?}");
    assert_eq!(fixture.at(1, 0.0, 0.0), floating);
}

/// Chromium closes a menu when its window is resized, and has its text field and the keyboard back then.
fn menu_that_takes_the_keyboard_does_not_resize_its_window() {
    let fixture = Fixture::new(&[1]);
    let calls = fixture.click("Full screen");
    let area = size_asked_for(&calls, 1);
    follow_states(&fixture, &calls);
    fixture.change(1, |toplevel| resize(toplevel, area));
    fixture.take();
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_text_input_toplevel(1);
    global.set_text_input_height(20.0);
    global.set_text_input_active(true);
    let above = size_asked_for(&fixture.take(), 1);
    assert!(above.1 < area.1, "{above:?} with the keyboard, {area:?} without");
    fixture.change(1, |toplevel| resize(toplevel, above));
    fixture.take();

    open_menu(&fixture, 1, 100.0);
    global.set_text_input_active(false);
    assert_eq!(requests(fixture.take()), [], "while the menu is open");
    let views = fixture.toplevels.row_data(fixture.row(1)).unwrap().views;
    views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().remove(1);
    assert_eq!(size_asked_for(&fixture.take(), 1), area, "after the menu");
}

/// Firefox passes over the size it is told on the way out of an area that is narrower than it can get. The
/// compositor does not tell it the same size twice.
fn client_wider_than_the_area_is_asked_again_for_its_floating_size() {
    // What is asked for after the client has drawn in this size on its way out.
    let asked_again = |filling: f32, floating: (f32, f32)| {
        let fixture = Fixture::new(&[1]);
        let calls = fixture.click("Full screen");
        let area = size_asked_for(&calls, 1);
        follow_states(&fixture, &calls);
        fixture.change(1, |toplevel| resize(toplevel, (area.0 + filling, area.1)));
        fixture.take();
        let calls = fixture.click_now("Windows");
        assert_eq!(size_asked_for(&calls, 1), SIZE);
        follow_states(&fixture, &calls);
        fixture.change_now(1, |toplevel| resize(toplevel, floating));
        requests(fixture.take())
    };
    let (width, height) = SIZE;
    let ignored = (width + 52.0, height + 28.0);
    assert_eq!(asked_again(25.0, ignored), [Resize(1, width, height - 1.0), Resize(1, width, height)]);
    assert_eq!(asked_again(25.0, SIZE), [], "it did as it was told");
    assert_eq!(asked_again(0.0, ignored), [], "a size the client has chosen");
}

/// The state follows who draws the title bar, but not without an end: a client may change that
/// whenever it is put in another state.
fn state_follows_the_decoration_in_full_screen_mode() {
    let fixture = Fixture::new(&[1]);
    let calls = states(fixture.click("Full screen"));
    follow_states(&fixture, &calls);
    let decorate = |on| {
        fixture.change_now(1, |toplevel| toplevel.server_decorated = on);
        let calls = states(fixture.calls.take());
        assert_eq!(follow_states(&fixture, &calls), [], "after {calls:?}");
        calls
    };
    assert_eq!(decorate(true), [SetFullscreen(1, true)]);
    // It would not show its title bar in full screen.
    assert_eq!(decorate(false), [SetMaximized(1, true), SetFullscreen(1, false)]);
    assert_eq!(decorate(true), [SetFullscreen(1, true)]);
    assert_eq!(decorate(false), [], "without an end");

    let calls = states(fixture.click("Windows"));
    follow_states(&fixture, &calls);
    let toplevel = fixture.toplevels.row_data(fixture.row(1)).unwrap();
    assert!(!toplevel.maximized && !toplevel.fullscreen, "{calls:?}");
}

/// Where a call is first among those that were made.
fn place_of(calls: &[Call], call: Call) -> usize {
    let place = calls.iter().position(|made| *made == call);
    place.unwrap_or_else(|| panic!("no {call:?} in {calls:?}"))
}

/// The state and the size reach the client one after the other. mpv takes no notice of a size it was told
/// already when it becomes full screen, and floats with a mixture of both sizes when it is told that it is not
/// full screen anymore while it still has the size of that.
fn client_is_never_told_to_float_with_the_size_of_filling() {
    // The compositor tells the launcher of the states it asked for. Returns what it asks for then.
    let answer = |fixture: &Fixture, calls: &[Call]| {
        for call in calls {
            fixture.change_now(1, |toplevel| match *call {
                SetFullscreen(_, on) => toplevel.fullscreen = on,
                SetMaximized(_, on) => toplevel.maximized = on,
                _ => {}
            });
        }
        fixture.calls.take()
    };
    // The client draws in the size it was asked for last.
    let follow = |fixture: &Fixture, calls: &[Call]| {
        let size = size_asked_for(calls, 1);
        fixture.change_now(1, |toplevel| resize(toplevel, size));
        fixture.settle();
        assert_eq!(requests(fixture.take()), [], "asked again");
    };
    for decorated in [true, false] {
        let fixture = Fixture::new(&[]);
        fixture.open(WaylandToplevel { server_decorated: decorated, ..toplevel(1) });
        fixture.activate(1);
        let state = |on| if decorated { SetFullscreen(1, on) } else { SetMaximized(1, on) };
        let assert_floats = |calls: &[Call]| {
            assert!(place_of(calls, Resize(1, SIZE.0, SIZE.1)) < place_of(calls, state(false)), "{calls:?}");
            let mut sizes = calls.iter().filter(|call| matches!(call, Resize(..)));
            assert!(sizes.all(|size| *size == Resize(1, SIZE.0, SIZE.1)), "the size of the area again: {calls:?}");
        };
        for _ in 0..2 {
            let mut calls = fixture.click_now("Full screen");
            let size = calls.iter().position(|call| matches!(call, Resize(..)));
            assert!(place_of(&calls, state(true)) < size.unwrap(), "{calls:?}");
            calls.extend(answer(&fixture, &calls));
            follow(&fixture, &calls);

            let mut calls = fixture.click_now("Windows");
            calls.extend(answer(&fixture, &calls));
            assert_floats(&calls);
            follow(&fixture, &calls);
        }

        // The client asks for it itself, and the launcher's button ends it.
        let size = switch(&fixture, 1, Fill::Fullscreen, true);
        fixture.change(1, |toplevel| resize(toplevel, size));
        let mut calls = fixture.click_now("Restore");
        calls.extend(answer(&fixture, &calls));
        assert_floats(&calls);
        follow(&fixture, &calls);
    }
}

/// A window that is maximized on its own goes on filling the area when the mode ends.
fn maximized_window_is_not_asked_to_float_when_the_mode_ends() {
    let fixture = Fixture::new(&[1]);
    fixture.change(1, |toplevel| toplevel.maximized = true);
    fixture.click("Full screen");
    let calls = fixture.click("Windows");
    assert!(!calls.contains(&SetMaximized(1, false)), "{calls:?}");
    assert!(!calls.contains(&Resize(1, SIZE.0, SIZE.1)), "{calls:?}");
    // It is told that there are no tabs above it anymore.
    let (width, height) = size_asked_for(&calls, 1);
    assert_eq!(fixture.at(1, width, height), LogicalPosition::new(SCREEN.0, SCREEN.1));
}

/// A client that asks to fill the area again as soon as the launcher has ended that gets the size for it.
/// The launcher may never see that the window floated.
fn client_that_fills_the_area_again_at_once_gets_its_size() {
    let fixture = Fixture::new(&[]);
    fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
    fixture.activate(1);
    let filled = switch(&fixture, 1, Fill::Fullscreen, true);
    fixture.settle();
    let calls = fixture.click("Restore");
    assert_eq!(size_asked_for(&calls, 1), filled, "{calls:?}");
    assert_eq!(switch(&fixture, 1, Fill::Fullscreen, false), SIZE);
}

/// The layouts that count windows, and the id of the one in use, in pixels are no size limits of the
/// launcher's window.
fn windows_do_not_make_the_launcher_grow() {
    use i_slint_core::item_tree::ItemTreeRc;
    use i_slint_core::layout::Orientation;

    let id = 900 * 65536 + 65535;
    let fixture = Fixture::new(&[1, id]);
    open_menu(&fixture, id, 0.0);
    let component = WindowInner::from_pub(fixture.ui.window()).component();
    for orientation in [Orientation::Horizontal, Orientation::Vertical] {
        let min = ItemTreeRc::borrow_pin(&component).as_ref().layout_info(orientation).min;
        assert_eq!(min, 0.0, "{orientation:?}");
    }
}

fn minimized_window_is_hidden() {
    let fixture = Fixture::new(&[1]);
    let middle = fixture.at(1, SIZE.0 / 2.0, SIZE.1 / 2.0);
    assert!(fixture.shows(1));
    assert_eq!(fixture.find(&title(1)), None, "an entry for a window that is not minimized");
    fixture.minimize(1);
    fixture.assert_out_of_reach(1, middle);
}

fn minimized_window_comes_back() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.minimize(1);
    // set-minimized is not called: activating a toplevel ends its being minimized.
    assert_eq!(fixture.click(&title(1)), [Activate(1)]);
    fixture.activate(1);
    assert!(fixture.shows(1));
    fixture.assert_on_top(1);
    assert_eq!(fixture.find(&title(1)), None, "the entry is still there");
    fixture.assert_keys_go_to_a_window();
}

fn minimized_window_is_hidden_in_full_screen_mode() {
    let fixture = Fixture::new(&[1]);
    fixture.click("Full screen");
    let middle = fixture.at(1, SIZE.0 / 2.0, SIZE.1 / 2.0);
    assert!(fixture.shows(1));
    fixture.minimize(1);
    fixture.assert_out_of_reach(1, middle);
}

fn minimized_window_comes_back_by_its_tab() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.click("Full screen");
    fixture.minimize(1);
    assert!(fixture.shows(2));
    assert_eq!(fixture.click(&title(1)), [Activate(1)]);
    fixture.activate(1);
    assert!(fixture.shows(1) && !fixture.shows(2));
    fixture.assert_keys_go_to_a_window();
}

/// One window at a time is to be seen, and the tabs switch between them.
fn tabs() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.click("Full screen");
    assert!(fixture.shows(2) && !fixture.shows(1));
    assert_eq!(fixture.click(&title(1)), [Activate(1)]);
    fixture.activate(1);
    assert!(fixture.shows(1) && !fixture.shows(2));
}

/// The size the launcher asked a toplevel to have.
fn size_asked_for(calls: &[Call], id: i32) -> (f32, f32) {
    let mut sizes = calls.iter().filter_map(|call| match call {
        Resize(other, width, height) if *other == id => Some((*width, *height)),
        _ => None,
    });
    sizes.next_back().unwrap_or_else(|| panic!("no size for {id} in {calls:?}"))
}

/// Asserts that a toplevel is to be full screen, or maximized if it draws its own title bar, in a
/// size that fills what is right of the list and below the tabs.
fn assert_fills(fixture: &Fixture, calls: &[Call], id: i32) {
    let decorated = fixture.toplevels.row_data(fixture.row(id)).unwrap().server_decorated;
    let state = if decorated { SetFullscreen(id, true) } else { SetMaximized(id, true) };
    assert!(calls.contains(&state), "{calls:?}");
    let (width, height) = size_asked_for(calls, id);
    let corner = fixture.at(id, width, height);
    assert_eq!((corner.x, corner.y), SCREEN, "the bottom right corner of {id}");
    let (left, top) = (corner.x - width, corner.y - height);
    let list = fixture.find("First").unwrap();
    let tab = fixture.find(&title(id)).unwrap();
    assert!(left > list.x && top > tab.y, "{id} is at {left},{top}, the list at {list:?}, its tab at {tab:?}");
}

fn full_screen_mode_and_back() {
    let fixture = Fixture::new(&[1, 2]);
    let floating = fixture.positions.borrow().clone();
    let calls = fixture.click("Full screen");
    assert!(!calls.iter().any(|call| matches!(call, SetFullscreen(_, false))), "{calls:?}");
    for id in [1, 2] {
        assert_fills(&fixture, &calls, id);
        // The client does what it is asked.
        let (width, height) = size_asked_for(&calls, id);
        fixture.change(id, |toplevel| {
            (toplevel.width, toplevel.height, toplevel.maximized) = (width, height, true);
            (toplevel.input_width, toplevel.input_height) = (width, height);
        });
    }
    assert_eq!(requests(fixture.take()), [], "asked again");

    let mut calls = fixture.click("Windows");
    assert!(!calls.iter().any(|call| matches!(call, SetFullscreen(_, true) | SetMaximized(_, true))), "{calls:?}");
    for id in [1, 2] {
        assert!(calls.contains(&SetMaximized(id, false)), "{calls:?}");
        fixture.change(id, |toplevel| toplevel.maximized = false);
    }
    // The window floats, and is asked for the size it had, once the client is not maximized.
    calls.extend(fixture.take());
    for id in [1, 2] {
        assert_eq!(size_asked_for(&calls, id), SIZE);
    }
    assert_eq!(*fixture.positions.borrow(), floating);
}

/// A window that appears in full screen mode fills the area as well.
fn new_window_in_full_screen_mode() {
    let fixture = Fixture::new(&[1]);
    fixture.click("Full screen");
    fixture.open(toplevel(2));
    let calls = fixture.take();
    assert!(calls.contains(&Activate(2)), "{calls:?}");
    fixture.activate(2);
    assert_fills(&fixture, &calls, 2);
    assert!(fixture.shows(2) && !fixture.shows(1));
}

/// Two windows in full screen mode, of which the second was activated just now and has yet to draw
/// in the size it was asked for, which is returned.
fn second_window_just_activated() -> (Fixture, (f32, f32)) {
    let fixture = Fixture::new(&[1]);
    let calls = fixture.click("Full screen");
    let size = size_asked_for(&calls, 1);
    fixture.change(1, |toplevel| resize(toplevel, size));
    fixture.open(toplevel(2));
    fixture.change_now(1, |toplevel| toplevel.activated = false);
    fixture.change_now(2, |toplevel| toplevel.activated = true);
    fixture.calls.take();
    (fixture, size)
}

/// The client draws in this size.
fn resize(toplevel: &mut WaylandToplevel, size: (f32, f32)) {
    (toplevel.width, toplevel.height) = size;
    (toplevel.input_width, toplevel.input_height) = size;
}

/// There is no black to be seen before the new window covers the area.
fn old_window_stays_until_it_is_covered() {
    let (fixture, size) = second_window_just_activated();
    assert!(fixture.shows(1) && fixture.shows(2));
    fixture.assert_on_top(2);
    // What is seen of the old window beside the new one is not to be used.
    fixture.click_at(fixture.at(2, SIZE.0 + 50.0, SIZE.1 + 50.0));
    let calls = fixture.calls.take();
    assert!(!calls.contains(&Activate(1)) && !calls.contains(&PointerMoved(1)), "{calls:?}");
    assert!(!calls.contains(&PointerButton(true)), "{calls:?}");
    // The new one has the pointer and the keys already.
    fixture.click_at(fixture.at(2, 50.0, 50.0));
    let key = SharedString::from("a");
    fixture.send(WindowEvent::KeyPressed { text: key.clone() });
    fixture.send(WindowEvent::KeyReleased { text: key });
    let calls = fixture.calls.take();
    assert!(calls.contains(&PointerMoved(2)) && calls.contains(&PointerButton(true)), "{calls:?}");
    assert!(calls.contains(&Key("a".into(), true)), "{calls:?}");
    assert!(fixture.shows(1), "time went by");

    fixture.change_now(2, |toplevel| resize(toplevel, size));
    assert!(fixture.shows(2) && !fixture.shows(1));
}

/// From now on the compositor answers while the launcher is asking for a toplevel to be activated.
fn activate_at_once(fixture: &Fixture) {
    let (toplevels, calls) = (fixture.toplevels.clone(), fixture.calls.clone());
    fixture.ui.global::<WaylandCompositor>().on_activate(move |id| {
        calls.borrow_mut().push(Activate(id));
        for row in 0..toplevels.row_count() {
            let mut toplevel = toplevels.row_data(row).unwrap();
            toplevel.activated = toplevel.id == id;
            toplevels.set_row_data(row, toplevel);
        }
    });
}

/// The first window covers the area from the moment it appears, being larger than that, and goes on
/// doing so when its client takes the size it is asked for.
fn first_window_that_starts_out_larger_stays_too() {
    let larger = |id| {
        let mut toplevel = toplevel(id);
        resize(&mut toplevel, (1200.0, 900.0));
        toplevel
    };
    for (active_at_once, takes_size) in [(true, true), (true, false), (false, true), (false, false)] {
        let fixture = Fixture::new(&[]);
        fixture.ui.set_fill_mode(true);
        fixture.settle();
        if active_at_once {
            fixture.open(WaylandToplevel { activated: true, ..larger(1) });
        } else {
            // The compositor answers while the item is being created.
            activate_at_once(&fixture);
            fixture.toplevels.push(larger(1));
            fixture.run_callbacks();
            // Less than the time after which a window counts as covering the area whatever its size.
            mock_elapsed_time(Duration::from_millis(20));
        }
        fixture.run_callbacks();
        assert!(fixture.toplevels.row_data(0).unwrap().activated);
        let size = size_asked_for(&fixture.calls.take(), 1);
        assert!(size.0 < 1200.0 && size.1 < 900.0, "{size:?}");
        if takes_size {
            fixture.change_now(1, |toplevel| resize(toplevel, size));
        }

        fixture.toplevels.push(toplevel(2));
        fixture.run_callbacks();
        if active_at_once {
            fixture.change_now(1, |toplevel| toplevel.activated = false);
            fixture.change_now(2, |toplevel| toplevel.activated = true);
        }
        assert!(fixture.toplevels.row_data(1).unwrap().activated);
        let case = format!("active at once: {active_at_once}, takes the size: {takes_size}");
        assert!(fixture.shows(1) && fixture.shows(2), "{case}");
        fixture.assert_on_top(2);
        fixture.change_now(2, |toplevel| resize(toplevel, size));
        assert!(fixture.shows(2) && !fixture.shows(1), "{case}");
    }
}

/// A client that keeps its size does not keep the old window on the screen.
fn old_window_goes_when_it_is_not_covered() {
    let (fixture, _) = second_window_just_activated();
    mock_elapsed_time(Duration::from_millis(400));
    fixture.run_callbacks();
    assert!(fixture.shows(1));
    mock_elapsed_time(Duration::from_millis(200));
    fixture.run_callbacks();
    assert!(fixture.shows(2) && !fixture.shows(1));
}

/// The old window is closed or minimized before the new one covers it.
fn old_window_goes_meanwhile() {
    let (fixture, _) = second_window_just_activated();
    assert!(fixture.shows(1));
    fixture.change_now(1, |toplevel| toplevel.minimized = true);
    assert!(fixture.shows(2) && !fixture.shows(1));

    let (fixture, size) = second_window_just_activated();
    assert!(fixture.shows(1));
    fixture.toplevels.remove(fixture.row(1));
    fixture.run_callbacks();
    assert!(fixture.shows(2) && !fixture.shows(1));
    fixture.change(2, |toplevel| resize(toplevel, size));
    assert!(fixture.shows(2));
    fixture.assert_keys_go_to_a_window();
}

/// Which window covered the area is not remembered beyond the full screen mode.
fn old_window_is_forgotten_with_the_mode() {
    let (fixture, size) = second_window_just_activated();
    assert!(fixture.shows(1));
    fixture.change(2, |toplevel| resize(toplevel, size));
    fixture.click("Windows");
    fixture.activate(1);
    fixture.click_at(fixture.find("Full screen").unwrap());
    fixture.run_callbacks();
    assert!(fixture.shows(1) && !fixture.shows(2));
}

/// On a low screen a window with a text field is asked to be higher than what the keyboard leaves,
/// and covers that all the same.
fn old_window_is_covered_above_the_keyboard() {
    let (fixture, _) = second_window_just_activated();
    // Smaller than the area above the keyboard.
    fixture.change_now(2, |toplevel| resize(toplevel, (300.0, 150.0)));
    fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_text_input_toplevel(2);
    global.set_text_input_height(20.0);
    global.set_text_input_active(true);
    fixture.run_callbacks();
    // The keyboard takes that long to appear.
    mock_elapsed_time(Duration::from_millis(250));
    fixture.run_callbacks();
    assert!(fixture.shows(1) && fixture.shows(2));
    let size = size_asked_for(&fixture.calls.take(), 2);
    let keyboard = fixture.find("Space").expect("no keyboard").y;
    assert!(fixture.at(2, 0.0, size.1).y > keyboard, "{size:?} ends above the keyboard");
    fixture.change_now(2, |toplevel| resize(toplevel, size));
    assert!(fixture.shows(2) && !fixture.shows(1));
}

/// The toplevel of an input method that leaves its title bar to the launcher.
fn input_method(id: i32) -> WaylandToplevel {
    WaylandToplevel { input_method: true, server_decorated: true, ..toplevel(id) }
}

/// It floats above the window that fills the area, beside the list, and is never told a size.
fn input_method_window_floats_in_full_screen_mode() {
    // Opened before the mode is switched, and after.
    for opened_first in [true, false] {
        let fixture = Fixture::new(&[1]);
        let mut calls = Vec::new();
        if opened_first {
            fixture.open(input_method(2));
        }
        calls.extend(fixture.click("Full screen"));
        if !opened_first {
            fixture.open(input_method(2));
        }
        calls.extend(fixture.take());
        assert_fills(&fixture, &calls, 1);
        assert!(!calls.iter().any(|call| matches!(call, Resize(2, ..) | SetFullscreen(2, _))), "{calls:?}");
        assert!(fixture.shows(1) && fixture.shows(2));
        fixture.assert_on_top(2);

        // At the bottom, in the middle of what is beside the list.
        let (start, end) = (fixture.at(2, 0.0, 0.0), fixture.at(2, SIZE.0, SIZE.1));
        assert_eq!(end.y, SCREEN.1);
        assert_eq!(start.x - fixture.at(1, 0.0, 0.0).x, SCREEN.0 - end.x);

        // It takes the click, and the other window keeps the keyboard.
        fixture.click_at(fixture.at(2, 20.0, 20.0));
        let calls = fixture.take();
        assert!(calls.contains(&PointerMoved(2)) && calls.contains(&PointerButton(true)), "{calls:?}");
        fixture.assert_keys_go_to_a_window();
    }
}

/// Its title bar can be wider than itself, like that of any other window.
fn input_method_window_has_its_buttons_on_a_narrow_screen() {
    for width in [SCREEN.0, 594.0, 480.0, 411.0] {
        for client in [20.0, 100.0, 144.0, 320.0, SIZE.0] {
            let fixture = Fixture::new(&[]);
            fixture.ui.window().set_size(LogicalSize::new(width, 1000.0));
            let mut window = input_method(1);
            resize(&mut window, (client, 200.0));
            fixture.open(window);
            assert_buttons_on_screen(&fixture, 1, width);
        }
    }
}

/// The title bar moves it in full screen mode, too.
fn input_method_window_can_be_moved() {
    let fixture = Fixture::new(&[1]);
    fixture.click("Full screen");
    fixture.open(input_method(2));
    let start = fixture.at(2, 0.0, 0.0);
    let button = PointerEventButton::Left;
    let position = LogicalPosition::new(start.x + 10.0, start.y - 24.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button });
    let position = LogicalPosition::new(position.x + 50.0, position.y - 100.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerReleased { position, button });
    fixture.settle();
    assert_eq!(fixture.at(2, 0.0, 0.0), LogicalPosition::new(start.x + 50.0, start.y - 100.0));
}

/// Whatever the others do: be opened, activated, pressed or raised together.
fn input_method_window_stays_on_top() {
    for mode in ["Windows", "Full screen"] {
        let fixture = Fixture::new(&[1, 2]);
        fixture.click(mode);
        fixture.open(input_method(3));
        fixture.assert_on_top(3);
        fixture.activate(1);
        assert_eq!(fixture.stacked(), [2, 1, 3], "{mode}");
        fixture.open(toplevel(4));
        fixture.activate(4);
        assert_eq!(fixture.stacked(), [2, 1, 4, 3], "{mode}");
        fixture.click_at(fixture.at(4, 5.0, 5.0));
        fixture.raise_all(&[1, 2]);
        assert_eq!(fixture.stacked(), [4, 1, 2, 3], "{mode}");
        // What is drawn goes by the same order: it gets the pointer where it covers the others.
        fixture.take();
        fixture.send(WindowEvent::PointerMoved { position: fixture.at(3, 5.0, 5.0) });
        assert_eq!(fixture.take(), [PointerMoved(3)], "{mode}");
    }
}

/// The way back is the list in windows mode, and a tab in full screen mode. There is neither while
/// the window is to be seen: its title is on its title bar only.
fn input_method_window_is_minimized_and_comes_back() {
    let fixture = Fixture::new(&[1]);
    // Draws its own title bar, so that its name is on nothing else.
    fixture.open(WaylandToplevel { server_decorated: false, ..input_method(2) });
    for mode in ["Windows", "Full screen"] {
        fixture.click(mode);
        assert_eq!(fixture.find(&title(2)), None, "{mode}");
        assert!(fixture.shows(2));
        let position = fixture.at(2, SIZE.0 / 2.0, SIZE.1 / 2.0);
        fixture.change(2, |toplevel| toplevel.minimized = true);
        assert!(!fixture.shows(2), "{mode}");
        fixture.send(WindowEvent::PointerMoved { position });
        assert!(!fixture.take().contains(&PointerMoved(2)), "{mode}");

        assert_eq!(fixture.click(&title(2)), [Activate(2)], "{mode}");
        // The compositor only ends its being minimized.
        fixture.change(2, |toplevel| toplevel.minimized = false);
        assert!(fixture.shows(2), "{mode}");
        fixture.assert_on_top(2);
        assert_eq!(fixture.find(&title(2)), None, "{mode}");
        fixture.assert_keys_go_to_a_window();
    }
}

/// Also when it is the only window: the tabs are there for it all the same.
fn lonely_input_method_window_comes_back() {
    let fixture = Fixture::new(&[]);
    fixture.click("Full screen");
    fixture.open(input_method(1));
    assert!(fixture.shows(1));
    assert_eq!(fixture.click("Minimize"), [SetMinimized(1, true)]);
    fixture.change(1, |toplevel| toplevel.minimized = true);
    assert_eq!(fixture.click(&title(1)), [Activate(1)]);
}

/// The tabs of the others are where they are without it.
fn input_method_window_takes_no_place_among_the_tabs() {
    let tabs = |ids: &[i32], input_method_first: bool| {
        let fixture = Fixture::new(&[]);
        if input_method_first {
            fixture.open(WaylandToplevel { server_decorated: false, ..input_method(3) });
        }
        for id in ids {
            fixture.open(toplevel(*id));
            fixture.activate(*id);
        }
        fixture.click("Full screen");
        ids.iter().map(|id| fixture.find(&title(*id)).unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(tabs(&[1, 2], true), tabs(&[1, 2], false));
}

/// Its client is told that it does not get the area, which would cover the window typed into.
fn input_method_window_does_not_get_the_area() {
    let fixture = Fixture::new(&[1]);
    fixture.open(WaylandToplevel { fullscreen: true, ..input_method(2) });
    let refused = [SetFullscreen(2, false), SetMaximized(2, false)];
    assert_eq!(requests(fixture.take()), [&refused[..], &[Activate(2)]].concat());
    fixture.change(2, |toplevel| toplevel.fullscreen = false);
    assert_eq!(fixture.take(), []);
    let start = fixture.at(2, 0.0, 0.0);
    fixture.change(2, |toplevel| toplevel.maximized = true);
    assert_eq!(fixture.take(), refused);
    assert_eq!(fixture.at(2, 0.0, 0.0), start);
}

/// The size of the launcher's window on a screen of 1280x720 at a scale factor of 1.5.
const LOW_SCREEN: (f32, f32) = (853.0, 480.0);

/// Two windows in full screen mode on a screen of this size, and the keyboard that was called up
/// to type keys into the second one.
fn typed_into_with_keys(screen: (f32, f32)) -> Fixture {
    let fixture = Fixture::new(&[1, 2]);
    fixture.ui.window().set_size(LogicalSize::new(screen.0, screen.1));
    fixture.click("Full screen");
    assert_tabs_in_sight(&fixture, 2);
    fixture.click("Keyboard");
    assert!(fixture.find("Esc").is_some(), "no keyboard that sends keys");
    fixture
}

/// The tabs are to be seen, and the window begins below them.
fn assert_tabs_in_sight(fixture: &Fixture, id: i32) {
    let tab = fixture.find(&title(id)).expect("no tab");
    let top = fixture.at(id, 0.0, 0.0).y;
    assert!(top > tab.y, "{id} begins at {top}, its tab is at {}", tab.y);
}

/// A terminal does not get as low as what is left below the tabs, and has its prompt at the end.
fn keys_on_a_low_screen_cover_the_tabs() {
    let fixture = typed_into_with_keys(LOW_SCREEN);
    assert_eq!(fixture.at(2, 0.0, 0.0).y, 0.0);
    assert_eq!(fixture.find(&title(1)), None, "a tab is to be seen");
    assert_eq!(fixture.find(&title(2)), None, "a tab is to be seen");
    // Where a tab was, the window gets the click.
    let calls = {
        fixture.click_at(fixture.at(2, 20.0, 20.0));
        fixture.take()
    };
    assert!(calls.contains(&PointerButton(true)) && !calls.contains(&Activate(1)), "{calls:?}");

    // The whole height above the keyboard was asked for.
    fixture.click("Hide");
    let (_, height) = size_asked_for(&fixture.click("Keyboard"), 2);
    let keyboard = fixture.find("Esc").unwrap().y;
    assert!(height >= 200.0 && height < keyboard, "{height}, the first row of keys is at {keyboard}");
}

fn tabs_are_back_after_hide() {
    let fixture = typed_into_with_keys(LOW_SCREEN);
    assert_eq!(fixture.find(&title(2)), None, "a tab is to be seen");
    let calls = fixture.click("Hide");
    assert_tabs_in_sight(&fixture, 2);
    let (_, height) = size_asked_for(&calls, 2);
    assert_eq!(fixture.at(2, 0.0, height).y, LOW_SCREEN.1);
}

/// Text fields have their own way to stay in sight, which leaves the tabs alone.
fn tabs_are_back_for_a_text_field() {
    let fixture = typed_into_with_keys(LOW_SCREEN);
    assert_eq!(fixture.find(&title(2)), None, "a tab is to be seen");
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_text_input_toplevel(2);
    global.set_text_input_height(20.0);
    global.set_text_input_active(true);
    fixture.settle();
    assert!(fixture.find("Space").is_some() && fixture.find("Esc").is_none(), "not the keyboard for text fields");
    assert_tabs_in_sight(&fixture, 2);
}

fn tabs_are_back_after_a_mode_switch() {
    let fixture = typed_into_with_keys(LOW_SCREEN);
    assert_eq!(fixture.find(&title(2)), None, "a tab is to be seen");
    fixture.click("Windows");
    fixture.click("Hide");
    fixture.click("Full screen");
    assert_tabs_in_sight(&fixture, 2);
}

fn tabs_are_back_after_a_change_of_the_window() {
    let fixture = typed_into_with_keys(LOW_SCREEN);
    assert_eq!(fixture.find(&title(2)), None, "a tab is to be seen");
    fixture.activate(1);
    assert!(fixture.shows(1) && !fixture.shows(2));
    assert_tabs_in_sight(&fixture, 1);
    // Also when the window is gone.
    let fixture = typed_into_with_keys(LOW_SCREEN);
    fixture.remove(2);
    fixture.activate(1);
    assert_tabs_in_sight(&fixture, 1);
}

/// A new window takes the keys, which uncovers the tabs. It is below them from the start, and is not
/// moved there from the place that the window before it had.
fn new_window_does_not_slide_over_the_tabs() {
    let fixture = typed_into_with_keys(LOW_SCREEN);
    assert_eq!(fixture.find(&title(2)), None, "a tab is to be seen");
    activate_at_once(&fixture);
    fixture.toplevels.push(toplevel(3));
    let drawn_at = || {
        let items = fixture.visible_items();
        let image = items.iter().find(|item| {
            item.downcast::<ImageItem>().is_some_and(|image| image.as_pin_ref().source().size().width == 3)
        });
        let image = image.expect("the new window is not to be seen");
        image.map_to_window(image.geometry().origin).y
    };
    fixture.run_callbacks();
    let first = drawn_at();
    // The compositor goes by what it is told.
    assert_eq!(fixture.at(3, 0.0, 0.0).y, first);
    assert_tabs_in_sight(&fixture, 3);
    mock_elapsed_time(Duration::from_millis(100));
    assert_eq!(drawn_at(), first);
    fixture.settle();
    assert_eq!(drawn_at(), first);
    assert_eq!(fixture.at(3, 0.0, 0.0).y, first);
}

/// An input method takes the place of the keyboard, which goes a moment after it has connected. Its
/// window is at the bottom of the screen all the same, and not above the keyboard over the tabs.
fn input_method_window_opens_in_the_place_of_the_keyboard() {
    let fixture = typed_into_with_keys(LOW_SCREEN);
    fixture.ui.global::<WaylandCompositor>().set_input_method_connected(true);
    let mut window = input_method(3);
    resize(&mut window, (400.0, 200.0));
    fixture.toplevels.push(window);
    fixture.run_callbacks();
    assert!(fixture.find("Space").is_some(), "the keyboard is gone already");
    fixture.settle();
    assert_eq!(fixture.find("Space"), None, "the keyboard is still there");
    assert_eq!(fixture.at(3, 0.0, 200.0).y, LOW_SCREEN.1);
    assert_tabs_in_sight(&fixture, 2);
}

fn keys_leave_the_tabs_alone_where_there_is_room() {
    // A screen of 1280x720 at a scale factor of 1.
    let fixture = typed_into_with_keys((1280.0, 720.0));
    assert_tabs_in_sight(&fixture, 2);
}

fn keys_go_to_the_list_after_the_last_window() {
    let fixture = Fixture::new(&[]);
    fixture.assert_keys_go_to_the_list();
    fixture.open(toplevel(1));
    fixture.activate(1);
    fixture.assert_keys_go_to_a_window();
    fixture.remove(1);
    fixture.assert_keys_go_to_the_list();

    // The same when it is minimized.
    fixture.open(toplevel(2));
    fixture.activate(2);
    fixture.assert_keys_go_to_a_window();
    fixture.minimize(2);
    fixture.assert_keys_go_to_the_list();
}

/// Somebody may still be typing when the last window goes.
fn typing_after_the_last_window_starts_nothing() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.remove(2);
    fixture.activate(1);
    fixture.minimize(1);
    assert_eq!(fixture.type_key(" "), []);
    assert_eq!(fixture.type_key(Key::Return), []);

    fixture.activate(1);
    fixture.assert_keys_go_to_a_window();
    fixture.remove(1);
    assert_eq!(fixture.type_key(" "), []);
    assert_eq!(fixture.type_key(Key::Return), []);
    // The list has the keys all the same.
    fixture.assert_keys_go_to_the_list();
}

/// Tab marks the first entry, and an arrow key the next one.
fn keys_start_what_they_marked() {
    for (mark, start, entry) in [(Key::Tab, Key::Return, 0), (Key::DownArrow, Key::Space, 1)] {
        let fixture = Fixture::new(&[1]);
        fixture.remove(1);
        assert_eq!(fixture.type_key(mark), []);
        assert_eq!(fixture.type_key(start), [Launch(entry)]);
        // A tap takes the mark away.
        fixture.click_at(BACKGROUND);
        assert_eq!(fixture.type_key(start), []);
    }
}

/// While another window can have the keys they start no demo, also before it is activated.
fn keys_stay_with_the_windows_that_are_left() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.remove(2);
    assert_eq!(fixture.type_key(Key::Return), []);
    fixture.activate(1);
    fixture.assert_keys_go_to_a_window();
}

/// What is left cannot have the keys: a minimized window, and that of an input method.
fn keys_go_to_the_list_beside_windows_without_keys() {
    let fixture = Fixture::new(&[1]);
    fixture.minimize(1);
    fixture.open(WaylandToplevel { input_method: true, ..toplevel(2) });
    fixture.open(toplevel(3));
    fixture.activate(3);
    fixture.assert_keys_go_to_a_window();
    fixture.remove(3);
    fixture.assert_keys_go_to_the_list();
}

/// It is active already, so nothing about it changes when it is chosen.
fn active_window_gets_the_keys_by_its_tab() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.click("Full screen");
    fixture.click_background();
    assert_eq!(fixture.click(&title(2)), [Activate(2)]);
    fixture.assert_keys_go_to_a_window();
}

/// In both modes, and as often as it is chosen.
fn active_window_gets_the_keys_from_the_list() {
    let fixture = Fixture::new(&[1, 2]);
    for mode in ["Windows", "Full screen"] {
        fixture.click(mode);
        for _ in 0..2 {
            fixture.click_background();
            fixture.raise_all(&[1, 2]);
            fixture.assert_keys_go_to_a_window();
        }
    }
}

/// A choice is not kept for a window that is not there, and input methods never have the keys.
fn keys_are_given_to_no_other_window() {
    let fixture = Fixture::new(&[1]);
    fixture.open(WaylandToplevel { input_method: true, ..toplevel(2) });
    fixture.click_background();
    for id in [2, 3] {
        fixture.ui.global::<Launcher>().invoke_give_keys(id);
        fixture.assert_keys_go_to_the_list();
    }
    // It starts out minimized, or it would take the keys by itself.
    fixture.open(WaylandToplevel { minimized: true, ..toplevel(3) });
    fixture.assert_keys_go_to_the_list();
}

fn windows_of_a_demo_are_raised_together() {
    let fixture = Fixture::new(&[1, 2, 3, 4]);
    fixture.raise_all(&[3, 1]);
    assert_eq!(fixture.stacked(), [2, 4, 3, 1]);
    // The top one is the active one already.
    fixture.raise_all(&[2, 1]);
    assert_eq!(fixture.stacked(), [4, 3, 2, 1]);
    // What is raised by itself afterwards is above them.
    fixture.activate(4);
    assert_eq!(fixture.stacked(), [3, 2, 1, 4]);
    fixture.open(toplevel(5));
    assert_eq!(fixture.stacked(), [3, 2, 1, 4, 5]);
    // The rows have moved.
    fixture.remove(1);
    fixture.raise_all(&[3, 2]);
    assert_eq!(fixture.stacked(), [4, 5, 3, 2]);
}

/// Starting a demo that runs raises its window also when that one is active already, and so
/// does not change.
fn covered_active_window_is_raised() {
    let fixture = Fixture::new(&[1]);
    // A window appears above the active one before the compositor activates it.
    fixture.open(toplevel(2));
    assert_eq!(fixture.stacked(), [1, 2]);
    fixture.raise_all(&[1]);
    assert_eq!(fixture.stacked(), [2, 1]);
}

fn minimized_windows_of_a_demo_come_back() {
    let fixture = Fixture::new(&[1, 2, 3, 4]);
    for id in [1, 2, 4] {
        fixture.minimize(id);
    }
    fixture.activate(3);
    fixture.raise_all(&[2, 1]);
    assert!(fixture.shows(1) && fixture.shows(2) && fixture.shows(3) && !fixture.shows(4));
    assert_eq!(fixture.stacked(), [4, 3, 2, 1]);
    fixture.assert_keys_go_to_a_window();

    // One at a time is to be seen in full screen mode.
    fixture.click("Full screen");
    fixture.minimize(1);
    fixture.activate(3);
    fixture.raise_all(&[2, 1]);
    assert!(fixture.shows(1) && !fixture.shows(2) && !fixture.shows(3));
    fixture.assert_keys_go_to_a_window();
}

/// Its window never becomes the active one, so nothing about it says to raise it but that it was
/// chosen. It does not get the keyboard by that.
fn chosen_input_method_window_is_raised() {
    let fixture = Fixture::new(&[1]);
    // It is above all other windows, so only another one of its kind can cover it.
    for id in [2, 3] {
        fixture.open(WaylandToplevel { input_method: true, ..toplevel(id) });
    }
    let choose = |id| {
        // The compositor only ends the minimized state of such a window.
        fixture.change(id, |toplevel| toplevel.minimized = true);
        assert_eq!(fixture.click(&title(id)), [Activate(id)]);
        fixture.change(id, |toplevel| toplevel.minimized = false);
        fixture.assert_on_top(id);
    };
    for mode in ["Windows", "Full screen"] {
        fixture.click(mode);
        for id in [2, 3, 2] {
            choose(id);
            fixture.assert_keys_go_to_a_window();
        }
    }
    // Keys that the list has stay there.
    fixture.click("Windows");
    fixture.click_background();
    for id in [3, 2] {
        choose(id);
        fixture.assert_keys_go_to_the_list();
    }
}

/// `main.rs` goes by this to know which window was used last.
fn activations_by_the_compositor_are_told() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.activate(1);
    assert_eq!(fixture.take_activated(), [1]);
    fixture.minimize(1);
    fixture.activate(2);
    assert_eq!(fixture.take_activated(), [2]);
    // What does not change which one is active is none.
    fixture.change(1, |toplevel| toplevel.title = "Other".into());
    assert_eq!(fixture.take_activated(), []);
}

/// Something is dragged to this place, without time going by: a client says what, and where the
/// pointer is comes from the compositor.
fn drag_to(fixture: &Fixture, position: LogicalPosition) {
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_drag_x(position.x);
    global.set_drag_y(position.y);
    global.set_drag_active(true);
    fixture.run_callbacks();
}

fn end_drag(fixture: &Fixture) {
    fixture.ui.global::<WaylandCompositor>().set_drag_active(false);
    fixture.run_callbacks();
}

/// What the launcher calls while something that is dragged rests for this long.
fn rest(fixture: &Fixture, milliseconds: u64) -> Vec<Call> {
    fixture.calls.take();
    // A timer runs once per step at the most.
    for _ in 0..milliseconds / 10 {
        mock_elapsed_time(Duration::from_millis(10));
    }
    fixture.run_callbacks();
    fixture.calls.take()
}

/// The client asks for its window to be moved, and the pointer brings its corner to this place.
fn move_window(fixture: &Fixture, id: i32, to: LogicalPosition) {
    let button = PointerEventButton::Left;
    let position = fixture.at(id, 100.0, 100.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerPressed { position, button });
    fixture.change(id, |toplevel| toplevel.moving = true);
    let position = LogicalPosition::new(to.x + 100.0, to.y + 100.0);
    fixture.send(WindowEvent::PointerMoved { position });
    fixture.send(WindowEvent::PointerReleased { position, button });
    fixture.change(id, |toplevel| toplevel.moving = false);
}

/// Longer than what opens a window, shorter than twice that.
const REST: u64 = 900;

/// Whether the compositor would find the window at a place that is in the launcher's window.
fn can_be_dropped_on(fixture: &Fixture, id: i32) -> bool {
    let (x, y) = fixture.positions.borrow()[&id];
    x + SCREEN.0 > 0.0 && y + SCREEN.1 > 0.0
}

/// The compositor goes by where the items are, and not by what is to be seen.
fn drags_do_not_reach_windows_that_are_only_tabs() {
    let fixture = Fixture::new(&[1, 2, 3]);
    fixture.click("Full screen");
    let place = fixture.at(3, 0.0, 0.0);
    drag_to(&fixture, fixture.at(3, SIZE.0 + 50.0, 50.0));
    assert_eq!([1, 2, 3].map(|id| can_be_dropped_on(&fixture, id)), [false, false, true]);
    // The one that is activated meanwhile is where it is to be seen.
    fixture.activate(1);
    assert_eq!([1, 2, 3].map(|id| can_be_dropped_on(&fixture, id)), [true, false, false]);
    assert_eq!(fixture.at(1, 0.0, 0.0), place);
    end_drag(&fixture);
    assert_eq!([1, 2, 3].map(|id| fixture.at(id, 0.0, 0.0)), [place; 3]);

    // All are to be seen while they float.
    fixture.click("Windows");
    let floating = fixture.positions.borrow().clone();
    drag_to(&fixture, BACKGROUND);
    assert_eq!(*fixture.positions.borrow(), floating);
}

/// It is activated while its item is being created, before the launcher notices that it moves.
fn new_window_can_be_dropped_on() {
    let fixture = Fixture::new(&[1]);
    fixture.click("Full screen");
    let place = fixture.at(1, 0.0, 0.0);
    drag_to(&fixture, fixture.at(1, 50.0, 50.0));
    activate_at_once(&fixture);
    fixture.open(toplevel(2));
    assert!(fixture.toplevels.row_data(1).unwrap().activated);
    assert_eq!(fixture.at(2, 0.0, 0.0), place);
    assert!(!can_be_dropped_on(&fixture, 1));
    // One that stays in the background is only a tab.
    fixture.ui.global::<WaylandCompositor>().on_activate(|_| ());
    fixture.open(toplevel(3));
    assert!(!can_be_dropped_on(&fixture, 3));
}

/// Moved away while it is still needed, it would leave black behind.
fn old_window_stays_in_place_until_it_is_covered() {
    let (fixture, size) = second_window_just_activated();
    drag_to(&fixture, fixture.at(2, 50.0, 50.0));
    assert!(fixture.shows(1) && can_be_dropped_on(&fixture, 1));
    fixture.change_now(2, |toplevel| resize(toplevel, size));
    assert!(!fixture.shows(1) && !can_be_dropped_on(&fixture, 1));
}

fn drag_opens_a_tab() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.click("Full screen");
    let tab = fixture.find(&title(1)).unwrap();
    drag_to(&fixture, tab);
    assert_eq!(rest(&fixture, 600), [], "at once");
    // It need not be held still.
    drag_to(&fixture, LogicalPosition::new(tab.x + 3.0, tab.y));
    assert_eq!(rest(&fixture, 200), [Activate(1)]);
    fixture.activate(1);
    assert_eq!(rest(&fixture, REST), [], "the active one");

    // On the way to somewhere else.
    drag_to(&fixture, fixture.find(&title(2)).unwrap());
    rest(&fixture, 400);
    drag_to(&fixture, fixture.at(1, 50.0, 50.0));
    assert_eq!(rest(&fixture, REST), []);
    // Without a drag.
    end_drag(&fixture);
    fixture.send(WindowEvent::PointerMoved { position: fixture.find(&title(2)).unwrap() });
    assert_eq!(rest(&fixture, REST), []);
}

fn drag_opens_the_tab_of_a_minimized_window() {
    let fixture = Fixture::new(&[1]);
    fixture.click("Full screen");
    fixture.minimize(1);
    drag_to(&fixture, fixture.find(&title(1)).unwrap());
    assert_eq!(rest(&fixture, REST), [Activate(1)]);
}

/// Tabs that are scrolled out of the row lie beside it.
fn drag_opens_no_tab_out_of_sight() {
    let fixture = Fixture::new(&[1, 2, 3, 4, 5, 6]);
    fixture.click("Full screen");
    fixture.ui.window().set_size(LogicalSize::new(800.0, SCREEN.1));
    fixture.settle();
    let first = fixture.find(&title(6)).unwrap();
    // The tabs left of the row are where the heading above the list is.
    assert_eq!(fixture.find(&title(1)), None);
    for x in (5..375).step_by(40) {
        drag_to(&fixture, LogicalPosition::new(x as f32, first.y));
        assert_eq!(rest(&fixture, REST), [], "at {x}");
    }
}

/// The window of an input method can lie over the tabs.
fn drag_opens_no_tab_below_a_window() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.click("Full screen");
    let tab = fixture.find(&title(1)).unwrap();
    fixture.open(WaylandToplevel { server_decorated: false, ..input_method(3) });
    move_window(&fixture, 3, LogicalPosition::new(tab.x - 20.0, tab.y - 20.0));
    let start = fixture.at(3, 0.0, 0.0);
    assert!(start.x < tab.x && start.y < tab.y, "{start:?} does not cover {tab:?}");
    drag_to(&fixture, tab);
    assert_eq!(rest(&fixture, REST), []);
    // The same place without the window.
    fixture.change(3, |toplevel| toplevel.minimized = true);
    drag_to(&fixture, LogicalPosition::new(tab.x + 1.0, tab.y));
    assert_eq!(rest(&fixture, REST), [Activate(1)]);
}

fn drag_opens_a_minimized_window() {
    let fixture = Fixture::new(&[1, 2, 3]);
    fixture.minimize(1);
    fixture.minimize(2);
    let entry = fixture.find(&title(1)).unwrap();
    let below = fixture.find(&title(2)).unwrap();
    drag_to(&fixture, entry);
    assert_eq!(rest(&fixture, 600), [], "at once");
    assert_eq!(rest(&fixture, 200), [Activate(1)]);
    fixture.activate(1);
    assert!(fixture.shows(1));
    // The next entry has moved to where the pointer is.
    assert_eq!(fixture.find(&title(2)).unwrap(), entry);
    assert_eq!(rest(&fixture, 2 * REST), []);
    // It is opened when the pointer comes back for it.
    drag_to(&fixture, LogicalPosition::new(below.x, below.y + 300.0));
    drag_to(&fixture, entry);
    assert_eq!(rest(&fixture, REST), [Activate(2)]);
}

/// Windows can be moved over the list.
fn drag_opens_no_minimized_window_below_another() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.minimize(1);
    let entry = fixture.find(&title(1)).unwrap();
    move_window(&fixture, 2, LogicalPosition::new(entry.x - 20.0, entry.y - 20.0));
    let start = fixture.at(2, 0.0, 0.0);
    assert!(start.x < entry.x && start.y < entry.y, "{start:?} does not cover {entry:?}");
    drag_to(&fixture, entry);
    assert_eq!(rest(&fixture, REST), []);
    // The same place without the window.
    fixture.remove(2);
    drag_to(&fixture, LogicalPosition::new(entry.x + 1.0, entry.y));
    assert_eq!(rest(&fixture, REST), [Activate(1)]);
}

/// The list of minimized windows shows a few of them and scrolls. Below it are the demos.
fn drag_opens_no_minimized_window_out_of_sight() {
    let ids = [1, 2, 3, 4, 5, 6];
    let fixture = Fixture::new(&ids);
    for id in ids {
        fixture.minimize(id);
    }
    let (first, second) = (fixture.find(&title(1)).unwrap(), fixture.find(&title(2)).unwrap());
    assert_eq!(fixture.find(&title(5)), None);
    let fifth = LogicalPosition::new(first.x, first.y + 4.0 * (second.y - first.y));
    drag_to(&fixture, fifth);
    assert_eq!(rest(&fixture, REST), []);
}

/// Whether what is dragged is taken from every window at this place, with each movement there.
fn is_kept_off(fixture: &Fixture, position: LogicalPosition) -> bool {
    let kept_off = [0.0, 1.0, 2.0].map(|further| {
        fixture.calls.take();
        drag_to(fixture, LogicalPosition::new(position.x + further, position.y));
        fixture.calls.take().contains(&PointerLeft)
    });
    assert!(kept_off.iter().all(|other| *other == kept_off[0]), "not with each movement: {kept_off:?}");
    kept_off[0]
}

fn record_pointer_left(fixture: &Fixture) {
    let calls = fixture.calls.clone();
    fixture.ui.global::<WaylandCompositor>().on_pointer_left(move || calls.borrow_mut().push(PointerLeft));
}

/// The compositor finds the part of a window that is under the list, although it is not to be seen.
fn drags_do_not_reach_what_is_under_the_list() {
    let (fixture, start) = cut_off_window(400.0, 0.0);
    record_pointer_left(&fixture);
    let on_list = LogicalPosition::new(start.x - 178.0, start.y + 300.0);
    let on_heading = LogicalPosition::new(start.x - 178.0, start.y - 20.0);
    let in_window = LogicalPosition::new(start.x + 100.0, start.y + 300.0);
    assert!(!is_kept_off(&fixture, on_list), "nothing is there yet");
    end_drag(&fixture);

    assert_eq!(tap_tab(&fixture, start), (342.0, 0.0));
    assert!(fixture.at(2, 0.0, 0.0).x < on_list.x);
    for _ in 0..2 {
        assert!(is_kept_off(&fixture, on_list) && is_kept_off(&fixture, on_heading));
        assert!(!is_kept_off(&fixture, in_window));
    }
    // A drag that begins where the one before it ended.
    drag_to(&fixture, on_list);
    end_drag(&fixture);
    fixture.calls.take();
    drag_to(&fixture, on_list);
    assert!(fixture.calls.take().contains(&PointerLeft));
    end_drag(&fixture);

    // The window of an input method lies over the list, and gets what is dropped there.
    fixture.open(WaylandToplevel { server_decorated: false, ..input_method(3) });
    move_window(&fixture, 3, LogicalPosition::new(on_list.x - 20.0, on_list.y - 20.0));
    assert!(!is_kept_off(&fixture, on_list), "the input method is there");
    assert!(is_kept_off(&fixture, LogicalPosition::new(on_list.x, on_list.y - 40.0)), "above the input method");
    fixture.change(3, |toplevel| toplevel.minimized = true);
    assert!(is_kept_off(&fixture, LogicalPosition::new(on_list.x, on_list.y + 1.0)), "without the input method");

    // The other window shows its beginning, and so has nothing there.
    fixture.activate(1);
    assert!(!is_kept_off(&fixture, on_list));
}

/// The same for what is under the tabs, which open for a drag as ever.
fn drags_do_not_reach_what_is_under_the_tabs() {
    let (fixture, start) = cut_off_window(0.0, 200.0);
    record_pointer_left(&fixture);
    let tab = fixture.find(&title(1)).unwrap();
    assert!(!is_kept_off(&fixture, tab), "nothing is there yet");
    end_drag(&fixture);
    assert_eq!(tap_tab(&fixture, start), (0.0, 200.0));
    let tab = fixture.find(&title(1)).unwrap();
    assert!(is_kept_off(&fixture, tab));
    assert!(!is_kept_off(&fixture, LogicalPosition::new(tab.x, start.y + 50.0)), "in the window");
    drag_to(&fixture, tab);
    assert_eq!(rest(&fixture, REST), [Activate(1)]);
}

/// The keyboard moves the content of a window up as well.
fn drags_do_not_reach_what_the_keyboard_moved_under_the_tabs() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
    fixture.click("Full screen");
    record_pointer_left(&fixture);
    let place = fixture.at(2, 0.0, 0.0).y;
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_text_input_toplevel(2);
    global.set_text_input_y(SIZE.1 - 30.0);
    global.set_text_input_height(20.0);
    global.set_text_input_active(true);
    fixture.settle();
    assert!(fixture.at(2, 0.0, 0.0).y < place, "not moved up");
    let tab = fixture.find(&title(1)).unwrap();
    assert!(is_kept_off(&fixture, tab));
    assert!(!is_kept_off(&fixture, LogicalPosition::new(tab.x, place + 20.0)), "in the window");
    drag_to(&fixture, tab);
    assert_eq!(rest(&fixture, REST), [Activate(1)]);
}

/// The client of a low, active window has a text field near the lower end, which moves it up.
fn move_up_for_a_text_field(fixture: &Fixture, id: i32) {
    let global = fixture.ui.global::<WaylandCompositor>();
    let place = fixture.at(id, 0.0, 0.0).y;
    global.set_text_input_toplevel(id);
    global.set_text_input_y(SIZE.1 - 30.0);
    global.set_text_input_height(20.0);
    global.set_text_input_active(true);
    fixture.settle();
    assert!(fixture.at(id, 0.0, 0.0).y < place, "not moved up");
}

/// A list of completions that reaches over the list is cut off there while the window is moved up.
fn drags_do_not_reach_a_popup_of_a_maximized_window_under_the_list() {
    let fixture = Fixture::new(&[1]);
    fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
    record_pointer_left(&fixture);
    fixture.change(1, |toplevel| toplevel.maximized = true);
    let popup = WaylandView { x: -200.0, y: 200.0, width: 300.0, height: 100.0, popup: true, ..Default::default() };
    let views = fixture.toplevels.row_data(0).unwrap().views;
    views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().push(popup);
    fixture.change(1, |toplevel| (toplevel.input_x, toplevel.input_width) = (-200.0, SIZE.0 + 200.0));
    move_up_for_a_text_field(&fixture, 1);
    let in_popup = fixture.at(1, -100.0, 220.0);
    assert!(is_kept_off(&fixture, in_popup));
    assert!(!is_kept_off(&fixture, fixture.at(1, 50.0, 220.0)), "in the window");
}

/// What the compositor finds below a title bar of the launcher is the content of another window.
fn drags_do_not_go_through_the_title_bar_of_an_input_method() {
    let fixture = Fixture::new(&[1]);
    fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
    record_pointer_left(&fixture);
    fixture.click("Full screen");
    move_up_for_a_text_field(&fixture, 1);
    fixture.open(WaylandToplevel { server_decorated: true, ..input_method(3) });
    let corner = fixture.at(3, 0.0, 0.0);
    let to = LogicalPosition::new(450.0, 48.0);
    move_window(&fixture, 3, LogicalPosition::new(to.x, to.y));
    let corner = LogicalPosition::new(corner.x.max(to.x), fixture.at(3, 0.0, 0.0).y);
    assert!(is_kept_off(&fixture, LogicalPosition::new(corner.x + 20.0, corner.y - 24.0)), "on the title bar");
    assert!(!is_kept_off(&fixture, LogicalPosition::new(corner.x + 20.0, corner.y + 10.0)), "in the window");
}

/// The same for a title bar of the launcher over another window, while the windows float.
fn drags_do_not_go_through_title_bars() {
    let fixture = Fixture::new(&[]);
    record_pointer_left(&fixture);
    for id in [1, 2] {
        fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(id) });
    }
    let raise = |id| {
        fixture.activate(id);
        fixture.settle();
    };
    // Out of the way first, for each press to land on the window that is moved.
    move_window(&fixture, 2, LogicalPosition::new(900.0, 300.0));
    move_window(&fixture, 1, LogicalPosition::new(300.0, 100.0));
    move_window(&fixture, 2, LogicalPosition::new(340.0, 200.0));
    assert_eq!(fixture.at(1, 0.0, 0.0), LogicalPosition::new(300.0, 100.0));
    assert_eq!(fixture.at(2, 0.0, 0.0), LogicalPosition::new(340.0, 200.0));
    raise(2);
    // The title bar of the second window is over the content of the first.
    let bar = fixture.at(2, 20.0, -24.0);
    let content = fixture.at(2, 20.0, 20.0);
    let behind = fixture.at(1, 20.0, 20.0);
    for _ in 0..2 {
        assert!(is_kept_off(&fixture, bar), "on a title bar over a window");
        assert!(!is_kept_off(&fixture, content), "in the window");
        assert!(!is_kept_off(&fixture, behind), "in the window behind");
    }
    // With the first window on top, its content is over that title bar.
    end_drag(&fixture);
    raise(1);
    assert!(!is_kept_off(&fixture, bar), "the title bar is below a window");
    // Its own title bar is over nothing but the launcher.
    assert!(is_kept_off(&fixture, fixture.at(1, 20.0, -24.0)), "on a title bar over nothing");
    end_drag(&fixture);
    raise(2);
    assert!(is_kept_off(&fixture, bar), "on top again");
}

/// The window takes input 20 px to the left and right of what it looks like, as in a shadow.
fn add_shadow(fixture: &Fixture, id: i32) {
    fixture.change(id, |toplevel| (toplevel.input_x, toplevel.input_width) = (-20.0, SIZE.0 + 40.0));
}

/// The compositor finds a window in its shadow, above what the launcher has there.
fn drag_opens_no_minimized_window_below_a_shadow() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.minimize(1);
    let entry = fixture.find(&title(1)).unwrap();
    move_window(&fixture, 2, LogicalPosition::new(entry.x + 5.0, entry.y - 20.0));
    assert_eq!(fixture.at(2, 0.0, 0.0), LogicalPosition::new(entry.x + 5.0, entry.y - 20.0));
    add_shadow(&fixture, 2);
    drag_to(&fixture, entry);
    assert_eq!(rest(&fixture, REST), []);
    // The same place without the shadow.
    fixture.change(2, |toplevel| (toplevel.input_x, toplevel.input_width) = (0.0, SIZE.0));
    drag_to(&fixture, LogicalPosition::new(entry.x + 1.0, entry.y));
    assert_eq!(rest(&fixture, REST), [Activate(1)]);
}

/// The compositor gives what is dragged to the window of the shadow, and not to the one whose title
/// bar is below it, so the launcher must not take it away there.
fn drags_reach_a_shadow_over_the_title_bar_of_a_lower_window() {
    let fixture = Fixture::new(&[]);
    record_pointer_left(&fixture);
    fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
    fixture.open(toplevel(2));
    // Out of the way first, for each press to land on the window that is moved.
    move_window(&fixture, 2, LogicalPosition::new(900.0, 300.0));
    move_window(&fixture, 1, LogicalPosition::new(400.0, 200.0));
    let bar = fixture.at(1, 20.0, -24.0);
    move_window(&fixture, 2, LogicalPosition::new(bar.x + 5.0, bar.y - 40.0));
    assert_eq!(fixture.at(2, 0.0, 0.0), LogicalPosition::new(bar.x + 5.0, bar.y - 40.0));
    fixture.activate(2);
    assert!(is_kept_off(&fixture, bar), "on the title bar, beside the other window");
    add_shadow(&fixture, 2);
    assert!(!is_kept_off(&fixture, bar), "in the shadow over the title bar");
}

/// The area a window takes input in is one rectangle around it and its menu.
fn drags_do_not_go_between_an_input_method_and_its_menu() {
    let fixture = Fixture::new(&[1]);
    fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, LOW_SCREEN.1));
    record_pointer_left(&fixture);
    fixture.click("Full screen");
    move_up_for_a_text_field(&fixture, 1);
    let mut window = WaylandToplevel { server_decorated: false, ..input_method(3) };
    resize(&mut window, (150.0, 200.0));
    fixture.open(window);
    move_window(&fixture, 3, LogicalPosition::new(400.0, 10.0));
    let menu = WaylandView { x: 250.0, y: 100.0, width: 100.0, height: 100.0, popup: true, ..Default::default() };
    let views = fixture.toplevels.row_data(fixture.row(3)).unwrap().views;
    views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap().push(menu);
    fixture.change(3, |toplevel| toplevel.input_width = 350.0);
    assert!(is_kept_off(&fixture, fixture.at(3, 200.0, 10.0)), "between them, over the tabs");
    assert!(!is_kept_off(&fixture, fixture.at(3, 50.0, 10.0)), "in the window");
    assert!(!is_kept_off(&fixture, fixture.at(3, 300.0, 150.0)), "in the menu");
}

/// A state a window can fill the area in.
#[derive(Clone, Copy)]
enum Fill {
    Maximized,
    Fullscreen,
}

/// Asks for a toplevel to fill the area or to float again, the way the compositor does for its
/// client, without any time going by. Returns the size asked for in answer.
fn switch(fixture: &Fixture, id: i32, fill: Fill, on: bool) -> (f32, f32) {
    fixture.calls.take();
    fixture.change_now(id, |toplevel| match fill {
        Fill::Maximized => toplevel.maximized = on,
        Fill::Fullscreen => toplevel.fullscreen = on,
    });
    size_asked_for(&fixture.calls.take(), id)
}

/// A client that draws each size it is asked for only a second later, and asks for another state
/// every 800 ms. Each time it floats again it is to be asked for the size it had at first.
fn switch_slowly(fixture: &Fixture, states: &[Fill]) {
    const PERIOD: u64 = 800;
    const DELAY: u64 = 1000;
    let mut due: Vec<(u64, (f32, f32))> = Vec::new();
    let mut time = 0;
    let mut restored = Vec::new();
    for round in 0..8 * 2 * states.len() {
        let next = round as u64 * PERIOD;
        while let Some(&(at, size)) = due.first().filter(|(at, _)| *at <= next) {
            mock_elapsed_time(Duration::from_millis(at - time));
            time = at;
            fixture.change_now(1, |toplevel| resize(toplevel, size));
            due.remove(0);
        }
        mock_elapsed_time(Duration::from_millis(next - time));
        time = next;
        let (fill, on) = (states[round / 2 % states.len()], round % 2 == 0);
        let size = switch(fixture, 1, fill, on);
        due.push((time + DELAY, size));
        if !on {
            restored.push(size);
        }
    }
    let wrong: Vec<_> = restored.iter().filter(|size| **size != SIZE).collect();
    assert!(wrong.is_empty(), "{} of {} restored sizes are wrong: {wrong:?}", wrong.len(), restored.len());
}

fn slow_client_keeps_its_size_when_maximized() {
    switch_slowly(&Fixture::new(&[1]), &[Fill::Maximized]);
}

fn slow_client_keeps_its_size_in_full_screen_after_maximized() {
    switch_slowly(&Fixture::new(&[1]), &[Fill::Maximized, Fill::Fullscreen]);
}

/// The same with the switch of the launcher, which the client is not asked about.
fn slow_client_keeps_its_size_in_full_screen_mode() {
    let fixture = Fixture::new(&[1]);
    // The client draws the size of the mode when the window floats again already.
    let filled = size_asked_for(&fixture.click("Full screen"), 1);
    fixture.click("Windows");
    fixture.change(1, |toplevel| resize(toplevel, filled));
    fixture.click("Full screen");
    assert_eq!(size_asked_for(&fixture.click("Windows"), 1), SIZE);
}

/// The client has not drawn in the size that fills the area when the user takes an edge of the
/// floating window, does so during the resize, and the window fills the area again before that ends.
fn slow_client_keeps_its_size_when_it_fills_during_a_resize() {
    let begin =
        |fixture: &Fixture| fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
    let end = |fixture: &Fixture| fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));

    // By the switch of the launcher.
    let fixture = Fixture::new(&[1]);
    let filled = size_asked_for(&fixture.click("Full screen"), 1);
    fixture.click("Windows");
    begin(&fixture);
    fixture.change(1, |toplevel| resize(toplevel, filled));
    fixture.click("Full screen");
    end(&fixture);
    assert_eq!(size_asked_for(&fixture.click("Windows"), 1), SIZE, "after full screen mode, filled {filled:?}");

    // By what the client asks for, in windows mode.
    for fill in [Fill::Maximized, Fill::Fullscreen] {
        let fixture = Fixture::new(&[1]);
        let filled = switch(&fixture, 1, fill, true);
        switch(&fixture, 1, fill, false);
        begin(&fixture);
        fixture.change(1, |toplevel| resize(toplevel, filled));
        switch(&fixture, 1, fill, true);
        end(&fixture);
        assert_eq!(switch(&fixture, 1, fill, false), SIZE, "filled {filled:?}");

        // A size the client has when a resize ends is the one the user chose, also that one.
        begin(&fixture);
        end(&fixture);
        switch(&fixture, 1, fill, true);
        assert_eq!(switch(&fixture, 1, fill, false), filled);
    }
}

/// A terminal stays below what it is asked for by part of a character cell.
fn client_that_rounds_its_size_keeps_its_floating_one() {
    let fixture = Fixture::new(&[1]);
    let asked = switch(&fixture, 1, Fill::Maximized, true);
    switch(&fixture, 1, Fill::Maximized, false);
    fixture.settle();
    // Only now it draws in what it was asked for when it was maximized.
    fixture.change(1, |toplevel| resize(toplevel, (asked.0 - 6.0, asked.1 - 15.0)));
    switch(&fixture, 1, Fill::Maximized, true);
    fixture.settle();
    assert_eq!(switch(&fixture, 1, Fill::Maximized, false), SIZE);
}

/// Also one that is about as large as what fills the area.
fn size_of_a_resize_by_the_user_is_kept() {
    let fixture = Fixture::new(&[1]);
    let asked = switch(&fixture, 1, Fill::Maximized, true);
    fixture.change(1, |toplevel| resize(toplevel, asked));
    switch(&fixture, 1, Fill::Maximized, false);
    fixture.change(1, |toplevel| resize(toplevel, SIZE));
    for size in [(600.0, 450.0), (asked.0 - 10.0, asked.1 - 10.0)] {
        fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
        fixture.change(1, |toplevel| resize(toplevel, size));
        fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
        switch(&fixture, 1, Fill::Maximized, true);
        fixture.change(1, |toplevel| resize(toplevel, asked));
        assert_eq!(switch(&fixture, 1, Fill::Maximized, false), size);
        fixture.change(1, |toplevel| resize(toplevel, size));
    }
}

fn quick_client_goes_back_to_the_size_it_had() {
    let fixture = Fixture::new(&[1]);
    let mut size = SIZE;
    for fill in [Fill::Maximized, Fill::Fullscreen, Fill::Maximized] {
        let asked = switch(&fixture, 1, fill, true);
        fixture.change(1, |toplevel| resize(toplevel, asked));
        assert_eq!(switch(&fixture, 1, fill, false), size);
        fixture.change(1, |toplevel| resize(toplevel, size));
        // By itself it takes another size, which is the one to go back to from then on.
        size = (size.0 - 40.0, size.1 - 40.0);
        fixture.change(1, |toplevel| resize(toplevel, size));
    }
}

/// What a client is told about the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Told {
    Moved(f32, f32),
    Button(i32, bool),
    Scrolled(f32, f32),
    Left,
}

const LEFT_CLICK: [Told; 2] = [Told::Button(272, true), Told::Button(272, false)];
const RIGHT_CLICK: [Told; 2] = [Told::Button(273, true), Told::Button(273, false)];

/// Windows, in either mode, whose clients are told about fingers.
struct Finger {
    fixture: Fixture,
    /// What was not taken yet, whichever client it was for.
    told: Rc<RefCell<Vec<Told>>>,
}

impl Finger {
    fn new(fill: bool) -> Self {
        Self::on(Fixture::new(&[1]), fill)
    }

    fn on(fixture: Fixture, fill: bool) -> Self {
        if fill {
            fixture.click("Full screen");
            fixture.change(1, |toplevel| toplevel.fullscreen = true);
        }
        let told = Rc::new(RefCell::new(Vec::new()));
        let global = fixture.ui.global::<WaylandCompositor>();
        // The compositor does not tell a client again where the pointer is.
        let known = Rc::new(Cell::new(None));
        let (push, place) = (told.clone(), known.clone());
        global.on_pointer_moved(move |id, x, y| {
            if place.replace(Some((id, x, y))) != Some((id, x, y)) {
                push.borrow_mut().push(Told::Moved(x, y));
            }
        });
        let push = told.clone();
        global.on_pointer_button(move |button, pressed| push.borrow_mut().push(Told::Button(button, pressed)));
        let push = told.clone();
        global.on_pointer_scrolled(move |x, y| push.borrow_mut().push(Told::Scrolled(x, y)));
        let push = told.clone();
        global.on_pointer_left(move || {
            known.set(None);
            push.borrow_mut().push(Told::Left);
        });
        fixture.settle();
        told.take();
        Self { fixture, told }
    }

    fn touch_at(&self, finger: i32, phase: TouchPhase, position: LogicalPosition) {
        self.fixture.send(WindowEvent::internal(InternalEvent::Touch {
            id: finger,
            position: LogicalPoint::new(position.x, position.y),
            phase,
            event_time: None,
            history: Default::default(),
        }));
        mock_elapsed_time(Duration::from_millis(20));
    }

    /// At a place in the first window.
    fn touch(&self, finger: i32, phase: TouchPhase, x: f32, y: f32) {
        self.touch_at(finger, phase, self.fixture.at(1, x, y));
    }

    fn take(&self) -> Vec<Told> {
        self.fixture.settle();
        self.told.take()
    }

    /// The same without any time going by.
    fn take_now(&self) -> Vec<Told> {
        self.fixture.run_callbacks();
        self.told.take()
    }

    /// Lands and lifts within 40 ms, and returns what was told by then.
    fn tap_now(&self, position: LogicalPosition) -> Vec<Told> {
        self.touch_at(0, TouchPhase::Started, position);
        self.touch_at(0, TouchPhase::Ended, position);
        self.take_now()
    }

    /// Lands at 100, 300 and goes up by 120 in steps.
    fn drag(&self) -> Vec<Told> {
        self.drag_in(1)
    }

    /// The same in another window than the first.
    fn drag_in(&self, id: i32) -> Vec<Told> {
        let at = |y| self.fixture.at(id, 100.0, y);
        self.touch_at(0, TouchPhase::Started, at(300.0));
        for step in 1..=12 {
            self.touch_at(0, TouchPhase::Moved, at(300.0 - 10.0 * step as f32));
        }
        self.touch_at(0, TouchPhase::Ended, at(180.0));
        self.take()
    }

    /// Lands and shakes a little, as fingers do.
    fn tap(&self) -> Vec<Told> {
        self.touch(0, TouchPhase::Started, 100.0, 300.0);
        assert_eq!(self.scrolled(), (0.0, 0.0));
        self.touch(0, TouchPhase::Moved, 103.0, 298.0);
        self.touch(0, TouchPhase::Ended, 103.0, 298.0);
        self.take()
    }

    /// The sum of the scrolling that was told and not taken yet.
    fn scrolled(&self) -> (f32, f32) {
        self.told.borrow().iter().fold((0.0, 0.0), |sum, told| match told {
            Told::Scrolled(x, y) => (sum.0 + x, sum.1 + y),
            _ => sum,
        })
    }

    /// Taps one of the two keys, which is told to no client.
    fn choose(&self, key: &str) {
        self.take();
        let position = self.fixture.find(key).unwrap_or_else(|| panic!("no \"{key}\" is to be seen"));
        self.touch_at(0, TouchPhase::Started, position);
        self.touch_at(0, TouchPhase::Ended, position);
        assert_eq!(self.take().iter().find(|told| **told != Told::Left), None, "{key}");
    }
}

fn buttons(told: &[Told]) -> Vec<Told> {
    told.iter().copied().filter(|told| matches!(told, Told::Button(..))).collect()
}

/// What a tap at 100, 300 does while one of the keys is on.
fn click(buttons: [Told; 2]) -> Vec<Told> {
    vec![Told::Moved(100.0, 300.0), buttons[0], buttons[1], Told::Left]
}

/// Without the keys a finger is the left button, which goes down as soon as it lands.
fn finger_is_the_left_button() {
    for fill in [false, true] {
        let finger = Finger::new(fill);
        for used in [false, true] {
            if used {
                // Nothing of what the keys do is left once they are off again.
                for key in ["Scroll", "Right click", "Right click", "Scroll"] {
                    finger.choose(key);
                }
            }
            finger.touch(0, TouchPhase::Started, 100.0, 300.0);
            let told = finger.take();
            assert_eq!(told.last(), Some(&Told::Button(272, true)), "{told:?}");
            assert!(told[..told.len() - 1].iter().all(|told| *told == Told::Moved(100.0, 300.0)), "{told:?}");
            for y in [297.0, 250.0, 180.0] {
                finger.touch(0, TouchPhase::Moved, 100.0, y);
                assert_eq!(finger.take(), [Told::Moved(100.0, y)]);
            }
            finger.touch(0, TouchPhase::Ended, 100.0, 180.0);
            let told = finger.take();
            assert_eq!(buttons(&told), [Told::Button(272, false)]);
            assert_eq!(told.last(), Some(&Told::Left));
        }
    }
}

fn finger_scrolls() {
    for fill in [false, true] {
        let finger = Finger::new(fill);
        finger.choose("Scroll");
        // All of it goes to where the finger landed, and nothing before it is known to be a drag.
        finger.touch(0, TouchPhase::Started, 100.0, 300.0);
        finger.touch(0, TouchPhase::Moved, 100.0, 295.0);
        assert_eq!(finger.take(), []);
        finger.touch(0, TouchPhase::Moved, 90.0, 280.0);
        finger.touch(0, TouchPhase::Moved, 90.0, 310.0);
        finger.touch(0, TouchPhase::Ended, 90.0, 310.0);
        let scrolls = [Told::Moved(100.0, 300.0), Told::Scrolled(-10.0, -20.0), Told::Scrolled(0.0, 30.0), Told::Left];
        assert_eq!(finger.take(), scrolls, "fill {fill}");
        // A tap is still a click, where the finger landed.
        assert_eq!(finger.tap(), click(LEFT_CLICK), "fill {fill}");
        finger.fixture.assert_keys_go_to_a_window();
        finger.take();

        // Slint releases the button when another finger lands. That is no tap.
        finger.touch(0, TouchPhase::Started, 100.0, 300.0);
        finger.touch(1, TouchPhase::Started, 200.0, 300.0);
        finger.touch(1, TouchPhase::Ended, 200.0, 300.0);
        finger.touch(0, TouchPhase::Ended, 100.0, 300.0);
        assert_eq!(buttons(&finger.take()), [], "fill {fill}");

        finger.choose("Scroll");
        let told = finger.drag();
        assert_eq!(buttons(&told), LEFT_CLICK);
        assert!(!told.iter().any(|told| matches!(told, Told::Scrolled(..))), "{told:?}");
    }
}

/// "Right click" is for one tap, whatever a drag does.
fn finger_clicks_with_the_right_button() {
    for (fill, scrolls) in [(false, false), (true, false), (false, true), (true, true)] {
        let finger = Finger::new(fill);
        if scrolls {
            finger.choose("Scroll");
        }
        finger.choose("Right click");
        // One that slips off what it was meant for does nothing, and there is another try.
        assert_eq!(finger.drag(), []);
        // What comes after it is what the item tells of every finger that is lifted.
        assert!(finger.tap().starts_with(&click(RIGHT_CLICK)));
        assert_eq!(buttons(&finger.tap()), LEFT_CLICK);
        // A second tap on the key takes it back.
        finger.choose("Right click");
        finger.choose("Right click");
        assert_eq!(buttons(&finger.tap()), LEFT_CLICK);
    }
}

/// A tap goes to the window below the finger, which comes to the front like with a press on it.
fn finger_that_scrolls_activates_with_a_tap() {
    let fixture = Fixture::new(&[1, 2]);
    fixture.click("Scroll");
    // The second window covers all of the first but its left and top edges.
    let corner = fixture.at(1, 5.0, 5.0);
    fixture.click_at(corner);
    assert_eq!(fixture.take(), [Activate(1), PointerMoved(1), PointerButton(true), PointerButton(false)]);
    fixture.assert_on_top(1);
}

/// An entry of a menu is chosen with a tap, also beside its window, and the keys leave the menu open.
fn finger_that_scrolls_uses_a_menu() {
    for fill in [false, true] {
        let finger = Finger::new(fill);
        open_menu(&finger.fixture, 1, -30.0);
        // Both keep every button from the client, which would close the menu.
        finger.choose("Right click");
        finger.choose("Right click");
        finger.choose("Scroll");
        finger.touch(0, TouchPhase::Started, 50.0, -15.0);
        finger.touch(0, TouchPhase::Ended, 50.0, -15.0);
        let told = [Told::Moved(50.0, -15.0), LEFT_CLICK[0], LEFT_CLICK[1], Told::Left];
        assert_eq!(finger.take(), told, "fill {fill}");
        // A press on the launcher still closes it. It ends one that may be going on first.
        finger.fixture.click_at(BACKGROUND);
        assert_eq!(buttons(&finger.take()), [LEFT_CLICK[1], LEFT_CLICK[0], LEFT_CLICK[1]], "fill {fill}");
    }
}

/// The content that is moved for the next part of a window has the finger's place moved with it.
fn finger_scrolls_the_part_that_is_shown() {
    let (fixture, _) = cut_off_window(150.0, 0.0);
    let finger = Finger::on(fixture, false);
    finger.choose("Scroll");
    for column in [0.0, 150.0] {
        let position = LogicalPosition::new(500.0, 400.0);
        let start = finger.fixture.at(2, 0.0, 0.0);
        assert_eq!(start.x, 378.0 - column);
        finger.touch_at(0, TouchPhase::Started, position);
        finger.touch_at(0, TouchPhase::Moved, LogicalPosition::new(500.0, 350.0));
        finger.touch_at(0, TouchPhase::Ended, LogicalPosition::new(500.0, 350.0));
        let told = [Told::Moved(500.0 - start.x, 400.0 - start.y), Told::Scrolled(0.0, -50.0), Told::Left];
        assert_eq!(finger.take(), told);
        finger.fixture.click(&title(2));
        finger.take();
    }
}

/// The keys of an input method are pressed when a finger lands, and "Right click" waits for a window
/// that has a use for it.
fn finger_types_with_an_input_method() {
    let fixture = Fixture::new(&[2]);
    fixture.open(input_method(1));
    let finger = Finger::on(fixture, false);
    finger.choose("Scroll");
    finger.choose("Right click");
    finger.touch(0, TouchPhase::Started, 100.0, 300.0);
    assert_eq!(finger.take().last(), Some(&LEFT_CLICK[0]));
    finger.touch(0, TouchPhase::Ended, 100.0, 300.0);
    assert_eq!(buttons(&finger.take()), [LEFT_CLICK[1]]);
    let position = finger.fixture.at(2, 5.0, 5.0);
    finger.touch_at(0, TouchPhase::Started, position);
    finger.touch_at(0, TouchPhase::Ended, position);
    assert_eq!(buttons(&finger.take()), RIGHT_CLICK);
}

/// A wide window of an input method opens over the two keys, and what it has there can be typed on.
fn finger_types_where_the_keys_are() {
    for (width, height) in [(480.0, 800.0), (1280.0, 720.0)] {
        for (fill, opened_first) in [(false, false), (true, false), (false, true), (true, true)] {
            let screen = format!("{width}x{height}, fill {fill}, opened first {opened_first}");
            let fixture = Fixture::new(&[]);
            fixture.ui.window().set_size(LogicalSize::new(width, height));
            fixture.ui.global::<WaylandCompositor>().set_input_method_connected(true);
            let mut window = WaylandToplevel { server_decorated: false, ..input_method(2) };
            resize(&mut window, (width, 200.0));
            if opened_first {
                fixture.open(window.clone());
            }
            fixture.open(toplevel(1));
            fixture.activate(1);
            if !opened_first {
                fixture.open(window);
            }
            let finger = Finger::on(fixture, fill);
            let keys = ["Scroll", "Right click"].map(|key| finger.fixture.find(key).unwrap());
            let tap = |position| {
                finger.touch_at(0, TouchPhase::Started, position);
                finger.touch_at(0, TouchPhase::Ended, position);
                finger.take()
            };
            let origin = finger.fixture.at(2, 0.0, 0.0);
            assert_eq!((origin.x, origin.y), (0.0, height - 200.0), "{screen}");
            for key in keys {
                let told = tap(key);
                assert_eq!(told.first(), Some(&Told::Moved(key.x, key.y - origin.y)), "{screen}");
                assert_eq!(buttons(&told), LEFT_CLICK, "{screen}");
            }
            // Another window that comes to the front changes nothing about that, and once the one of the
            // input method is out of the way, the keys are there again.
            finger.fixture.open(toplevel(3));
            finger.fixture.activate(3);
            finger.take();
            assert_eq!(buttons(&tap(keys[0])), LEFT_CLICK, "{screen}");
            finger.fixture.minimize(2);
            finger.choose("Scroll");
            assert_eq!(buttons(&finger.drag_in(3)), [], "{screen}");
        }
    }
}

/// A client drags something with the first finger when a second one taps a key. Slint tells of the
/// second only if the first is lifted before it, which is no drop then, as with any other key.
fn finger_goes_on_with_a_drag() {
    for first_lifts in [false, true] {
        let finger = Finger::new(false);
        let key = finger.fixture.find("Scroll").unwrap();
        finger.touch(0, TouchPhase::Started, 100.0, 300.0);
        finger.touch(0, TouchPhase::Moved, 100.0, 200.0);
        drag_to(&finger.fixture, finger.fixture.at(1, 100.0, 200.0));
        finger.take();
        finger.touch_at(1, TouchPhase::Started, key);
        if first_lifts {
            finger.touch(0, TouchPhase::Ended, 100.0, 200.0);
            finger.touch_at(1, TouchPhase::Ended, key);
            let told = finger.take();
            let button = told.iter().position(|told| *told == LEFT_CLICK[1]).expect("the button is down");
            assert_eq!(told[button - 1], Told::Left, "{told:?}");
            end_drag(&finger.fixture);
            assert_eq!(buttons(&finger.drag()), [], "the key was not tapped");
            continue;
        }
        finger.touch_at(1, TouchPhase::Ended, key);
        // The drag goes on where it is, and ends with a drop.
        finger.touch(0, TouchPhase::Moved, 100.0, 100.0);
        assert_eq!(finger.told.borrow().last(), Some(&Told::Moved(100.0, 100.0)));
        finger.touch(0, TouchPhase::Ended, 100.0, 100.0);
        let told = finger.take();
        assert_eq!(buttons(&told), [LEFT_CLICK[1]]);
        assert!(!told.iter().any(|told| matches!(told, Told::Scrolled(..))), "{told:?}");
        end_drag(&finger.fixture);
        assert_eq!(buttons(&finger.drag()), LEFT_CLICK);
    }
    // One that goes on while a key is on is told by the item, for it to be dropped.
    let finger = Finger::new(false);
    finger.choose("Scroll");
    drag_to(&finger.fixture, finger.fixture.at(1, 100.0, 300.0));
    finger.take();
    assert_eq!(buttons(&finger.drag()), LEFT_CLICK);
}

/// The window goes while a finger scrolls in it. What that finger still does is told to nobody.
fn finger_scrolls_a_window_that_goes() {
    for fill in [false, true] {
        for closes in [false, true] {
            let finger = Finger::on(Fixture::new(&[2, 1]), fill);
            finger.choose("Scroll");
            let place = finger.fixture.at(1, 100.0, 300.0);
            let at = |y| LogicalPosition::new(place.x, place.y + y);
            finger.touch_at(0, TouchPhase::Started, place);
            finger.touch_at(0, TouchPhase::Moved, at(-50.0));
            assert_eq!(finger.scrolled(), (0.0, -50.0));
            if closes {
                finger.fixture.remove(1);
            } else {
                finger.fixture.minimize(1);
            }
            finger.fixture.activate(2);
            finger.take();
            finger.touch_at(0, TouchPhase::Moved, at(-80.0));
            finger.touch_at(0, TouchPhase::Ended, at(-80.0));
            let told = finger.take();
            assert!(!told.iter().any(|told| matches!(told, Told::Scrolled(..) | Told::Button(..))), "{told:?}");
            // The next one scrolls the window that is left.
            let place = finger.fixture.at(2, 100.0, 300.0);
            finger.touch_at(0, TouchPhase::Started, place);
            finger.touch_at(0, TouchPhase::Moved, LogicalPosition::new(place.x, place.y - 50.0));
            assert_eq!(finger.scrolled(), (0.0, -50.0), "fill {fill}, closes {closes}");
            finger.touch_at(0, TouchPhase::Ended, place);
        }
    }
    // With the last window the keys go, and are off when there is another.
    let finger = Finger::new(false);
    finger.choose("Scroll");
    finger.choose("Right click");
    finger.fixture.remove(1);
    assert!(finger.fixture.find("Scroll").is_none() && finger.fixture.find("Right click").is_none());
    finger.fixture.open(toplevel(1));
    finger.fixture.activate(1);
    assert_eq!(buttons(&finger.drag()), LEFT_CLICK);
}

/// Both keys are to be seen and large enough on all screens, with the launcher's keyboard and without.
fn finger_reaches_the_keys_on_small_screens() {
    let area = |fixture: &Fixture, label: &str| {
        let items = fixture.visible_items();
        let is_it = |item: &&ItemRc| {
            item.accessible_role() == AccessibleRole::Button
                && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        };
        let item = items.iter().find(is_it).unwrap_or_else(|| panic!("no \"{label}\" is to be seen"));
        let size = item.geometry().size;
        let middle = item.map_to_window(item.geometry().center());
        let (x, y) = (middle.x - size.width / 2.0, middle.y - size.height / 2.0);
        (x, y, x + size.width, y + size.height)
    };
    // The second is 1280x720 at a scale factor of 1.5, the last 480x800 at that.
    for (width, height) in [(1280.0, 720.0), (853.0, 480.0), (800.0, 480.0), (480.0, 800.0), (320.0, 533.0)] {
        for fill in [false, true] {
            let fixture = Fixture::new(&[]);
            fixture.ui.window().set_size(LogicalSize::new(width, height));
            fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
            fixture.activate(1);
            let finger = Finger::on(fixture, fill);
            for keyboard in [false, true] {
                let screen = format!("{width}x{height}, fill {fill}, keyboard {keyboard}");
                if keyboard {
                    finger.fixture.click("Keyboard");
                }
                let keys = ["Scroll", "Right click"].map(|key| area(&finger.fixture, key));
                for key in keys {
                    assert!(key.0 >= 0.0 && key.1 >= 0.0 && key.2 <= width && key.3 <= height, "{screen}: {key:?}");
                    assert!(key.2 - key.0 >= 48.0 && key.3 - key.1 >= 48.0, "{screen}: {key:?}");
                }
                assert!(keys[0].2 <= keys[1].0, "{screen}: {keys:?}");
                if keyboard {
                    let (left, top) = (area(&finger.fixture, "Esc").0, area(&finger.fixture, "Esc").1);
                    assert!(keys[1].2 <= left || keys[1].3 <= top, "{screen}: {keys:?} on the keyboard");
                } else {
                    assert!(area(&finger.fixture, "Keyboard").2 <= keys[0].0, "{screen}: {keys:?}");
                }
                // Nothing is above them, up to their edges.
                for (key, label) in keys.iter().zip(["Scroll", "Right click"]) {
                    for x in [key.0 + 1.0, key.2 - 1.0] {
                        for y in [key.1 + 1.0, key.3 - 1.0] {
                            let position = LogicalPosition::new(x, y);
                            finger.take();
                            finger.touch_at(0, TouchPhase::Started, position);
                            finger.touch_at(0, TouchPhase::Ended, position);
                            assert_eq!(buttons(&finger.take()), [], "{screen}: {label} at {position:?}");
                        }
                    }
                }
            }
        }
    }
}

/// Above the keyboard on a narrow screen, the keys would cover what is typed into a window over the list.
fn finger_keys_are_below_the_windows() {
    let fixture = Fixture::new(&[1]);
    fixture.ui.window().set_size(LogicalSize::new(480.0, 800.0));
    fixture.change(1, |toplevel| toplevel.maximized = true);
    let (_, height) = size_asked_for(&fixture.click("Keyboard"), 1);
    let bottom = fixture.at(1, 0.0, height).y;
    let keys = fixture.find("Scroll").unwrap().y - 24.0;
    assert!(
        bottom <= keys && fixture.find("Esc").unwrap().y > keys,
        "the window ends at {bottom}, the keys begin at {keys}"
    );
}

/// A low screen with a window that does not get smaller and has a text field near its lower end. It is
/// moved up for the field to be above the keyboard.
fn moved_up_for_a_text_field() -> Fixture {
    let fixture = Fixture::new(&[]);
    fixture.ui.window().set_size(LogicalSize::new(640.0, 360.0));
    let mut window = toplevel(1);
    resize(&mut window, (371.0, 675.0));
    let view = WaylandView { width: 371.0, height: 675.0, ..window.views.row_data(0).unwrap() };
    window.views = ModelRc::new(VecModel::from(vec![view]));
    window.server_decorated = true;
    fixture.open(window);
    fixture.activate(1);
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_text_input_toplevel(1);
    global.set_text_input_x(20.0);
    global.set_text_input_y(640.0);
    global.set_text_input_height(16.0);
    global.set_text_input_active(true);
    fixture.settle();
    assert!(fixture.shows(1));
    fixture
}

/// The window begins to fill the area. Its frame takes a moment for that, and its content is out of the
/// frame at first.
fn begin_to_fill_the_area(fixture: &Fixture) {
    fixture.change_now(1, |toplevel| toplevel.fullscreen = true);
    assert!(!fixture.shows(1), "the window stays in sight, so this tests nothing");
}

fn keys_while_a_window_is_out_of_its_frame() {
    let fixture = moved_up_for_a_text_field();
    fixture.assert_keys_go_to_a_window();
    begin_to_fill_the_area(&fixture);
    fixture.calls.take();
    fixture.send(WindowEvent::KeyPressed { text: "a".into() });
    fixture.send(WindowEvent::KeyReleased { text: "a".into() });
    let calls = fixture.take();
    assert!(calls.ends_with(&[Key("a".into(), true), Key("a".into(), false)]), "out of sight: {calls:?}");
    assert!(fixture.shows(1));
    fixture.assert_keys_go_to_a_window();
}

/// The same with the pointer, which moves over the list.
fn pointer_while_a_window_is_out_of_its_frame() {
    let fixture = moved_up_for_a_text_field();
    begin_to_fill_the_area(&fixture);
    fixture.send(WindowEvent::PointerMoved { position: LogicalPosition::new(10.0, 10.0) });
    fixture.settle();
    fixture.assert_keys_go_to_a_window();
}

/// A window that comes into sight does not take the keys from the list.
fn list_keeps_the_keys_while_a_window_is_out_of_its_frame() {
    let fixture = moved_up_for_a_text_field();
    // Beside the window, which covers a part of the list on this screen.
    fixture.click_at(LogicalPosition::new(3.0, 5.0));
    fixture.assert_keys_go_to_the_list();
    begin_to_fill_the_area(&fixture);
    fixture.send(WindowEvent::PointerMoved { position: LogicalPosition::new(10.0, 10.0) });
    fixture.settle();
    fixture.assert_keys_go_to_the_list();
}

/// Sideways as well, for what is wider than its window. The pointer counts as a finger, or Slint would show
/// the arrow of a mouse after the motion that is made up for the client's cursor.
fn finger_scrolls_to_the_side() {
    for fill in [false, true] {
        let finger = Finger::new(fill);
        finger.choose("Scroll");
        let global = finger.fixture.ui.global::<WaylandCompositor>();
        global.set_pointer_is_finger(false);
        finger.touch(0, TouchPhase::Started, 100.0, 300.0);
        finger.touch(0, TouchPhase::Moved, 130.0, 300.0);
        finger.touch(0, TouchPhase::Moved, 90.0, 300.0);
        finger.touch(0, TouchPhase::Ended, 90.0, 300.0);
        let scrolls = [Told::Moved(100.0, 300.0), Told::Scrolled(30.0, 0.0), Told::Scrolled(-40.0, 0.0), Told::Left];
        assert_eq!(finger.take(), scrolls, "fill {fill}");
        assert!(global.get_pointer_is_finger(), "fill {fill}");
    }
}

/// While a key is on, clients hear nothing of a mouse that moves. Its wheel scrolls what is below it all
/// the same, and its other buttons are no taps. It does not go on with what a finger scrolled when Slint took
/// the pointer away from that, which the client is told.
fn mouse_beside_a_finger_that_scrolls() {
    for fill in [false, true] {
        let finger = Finger::new(fill);
        finger.choose("Scroll");
        let position = finger.fixture.at(1, 100.0, 300.0);
        finger.fixture.send(WindowEvent::PointerMoved { position });
        for (delta_x, delta_y) in [(0.0, -60.0), (30.0, 0.0)] {
            finger.fixture.send(WindowEvent::PointerScrolled { position, delta_x, delta_y });
            let told = [Told::Moved(100.0, 300.0), Told::Scrolled(delta_x, delta_y), Told::Left];
            assert_eq!(finger.take(), told, "fill {fill}");
        }
        for button in [PointerEventButton::Right, PointerEventButton::Middle] {
            finger.fixture.send(WindowEvent::PointerPressed { position, button });
            finger.fixture.send(WindowEvent::PointerReleased { position, button });
            assert_eq!(buttons(&finger.take()), [], "{button:?}, fill {fill}");
        }

        finger.touch(0, TouchPhase::Started, 100.0, 300.0);
        finger.touch(0, TouchPhase::Moved, 100.0, 250.0);
        assert_eq!(finger.scrolled(), (0.0, -50.0), "fill {fill}");
        finger.take();
        finger.fixture.send(WindowEvent::PointerExited);
        assert_eq!(finger.take(), [Told::Left], "cancelled, fill {fill}");
        finger.fixture.send(WindowEvent::PointerMoved { position: finger.fixture.at(1, 100.0, 200.0) });
        assert_eq!(finger.take(), [], "after it was cancelled, fill {fill}");
    }
}

/// A menu that opens to the left reaches out of its window there, which moves what the client's input
/// begins with. It is used with a finger like the rest.
fn finger_that_scrolls_uses_a_menu_left_of_its_window() {
    let finger = Finger::new(false);
    open_menu(&finger.fixture, 1, 200.0);
    finger.fixture.change(1, |toplevel| {
        let views = toplevel.views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap();
        let mut menu = views.row_data(1).unwrap();
        menu.x = -40.0;
        views.set_row_data(1, menu);
        toplevel.input_x = -40.0;
        toplevel.input_width += 40.0;
    });
    finger.choose("Scroll");
    for x in [-20.0, 30.0] {
        finger.touch(0, TouchPhase::Started, x, 215.0);
        finger.touch(0, TouchPhase::Ended, x, 215.0);
        let told = [Told::Moved(x, 215.0), LEFT_CLICK[0], LEFT_CLICK[1], Told::Left];
        assert_eq!(finger.take(), told);
    }
}

/// Two quick taps are a double click: the pointer leaves once, half a second after the last. Clients made with
/// Slint count clicks anew after a leave.
fn finger_that_scrolls_taps_twice() {
    for fill in [false, true] {
        let finger = Finger::new(fill);
        finger.choose("Scroll");
        let place = finger.fixture.at(1, 100.0, 300.0);
        let first = [Told::Moved(100.0, 300.0), LEFT_CLICK[0], LEFT_CLICK[1]];
        assert_eq!(finger.tap_now(place), first, "fill {fill}");
        mock_elapsed_time(Duration::from_millis(400));
        assert_eq!(finger.tap_now(place), LEFT_CLICK, "fill {fill}");
        // Counted from the second one.
        mock_elapsed_time(Duration::from_millis(400));
        assert_eq!(finger.take_now(), [], "fill {fill}");
        mock_elapsed_time(Duration::from_millis(100));
        assert_eq!(finger.take_now(), [Told::Left], "fill {fill}");
        assert_eq!(finger.take(), [], "fill {fill}");
        // One that comes later is a tap of its own.
        assert_eq!(finger.tap_now(place), first, "fill {fill}");
        assert_eq!(finger.take(), [Told::Left], "fill {fill}");
        // So is one with a finger that stays down for too long.
        finger.tap_now(place);
        finger.touch_at(0, TouchPhase::Started, place);
        mock_elapsed_time(Duration::from_millis(600));
        assert_eq!(finger.take_now(), [Told::Left], "fill {fill}");
        finger.touch_at(0, TouchPhase::Ended, place);
        assert_eq!(finger.take(), click(LEFT_CLICK), "fill {fill}");
    }
}

/// Whatever else is touched after a tap, the client is told first that the pointer has left, and only once.
fn finger_that_scrolls_taps_and_goes_on() {
    let fixture = Fixture::new(&[2, 1]);
    let mut keys = input_method(3);
    resize(&mut keys, (200.0, 100.0));
    fixture.open(keys);
    let finger = Finger::on(fixture, false);
    finger.choose("Scroll");
    let tapped = finger.fixture.at(1, 100.0, 300.0);
    let tap = || {
        // At its right edge, where no other window covers it, to bring it to the front.
        finger.tap_now(finger.fixture.at(1, SIZE.0 - 5.0, 5.0));
        finger.fixture.activate(1);
        finger.take();
        assert_eq!(finger.tap_now(tapped), click(LEFT_CLICK)[..3]);
    };

    // Another window, and one of an input method, which takes fingers as ever.
    for (id, x, y) in [(2, 5.0, 5.0), (3, 50.0, 50.0)] {
        tap();
        let told = finger.tap_now(finger.fixture.at(id, x, y));
        assert_eq!(told[..2], [Told::Left, Told::Moved(x, y)], "window {id}: {told:?}");
        assert!(!told[1..].contains(&Told::Left), "window {id}: {told:?}");
        assert_eq!(buttons(&told), LEFT_CLICK, "window {id}");
        assert_eq!(finger.take(), [Told::Left], "window {id}");
    }

    // A mouse that goes to the latter takes the pointer there, and has it from then on.
    tap();
    finger.fixture.send(WindowEvent::PointerMoved { position: finger.fixture.at(3, 50.0, 50.0) });
    assert_eq!(finger.take(), [Told::Moved(50.0, 50.0)]);
    finger.fixture.send(WindowEvent::PointerExited);
    assert_eq!(finger.take(), [Told::Left]);

    // Scrolling, also in the window that was tapped.
    for (id, x, y) in [(1, 100.0, 300.0), (2, 5.0, 100.0)] {
        tap();
        let place = finger.fixture.at(id, x, y);
        finger.touch_at(0, TouchPhase::Started, place);
        finger.touch_at(0, TouchPhase::Moved, LogicalPosition::new(place.x, place.y - 50.0));
        let scrolls = [Told::Left, Told::Moved(x, y), Told::Scrolled(0.0, -50.0)];
        assert_eq!(finger.take_now(), scrolls, "window {id}");
        assert_eq!(finger.take(), [], "window {id}");
        finger.touch_at(0, TouchPhase::Ended, LogicalPosition::new(place.x, place.y - 50.0));
        assert_eq!(finger.take(), [Told::Left], "window {id}");
    }

    // The wheel of a mouse, the launcher itself, and the key that ends this.
    tap();
    finger.fixture.send(WindowEvent::PointerScrolled { position: tapped, delta_x: 0.0, delta_y: -60.0 });
    let wheel = [Told::Left, Told::Moved(100.0, 300.0), Told::Scrolled(0.0, -60.0), Told::Left];
    assert_eq!(finger.take(), wheel);
    for place in [BACKGROUND, finger.fixture.find("Scroll").unwrap()] {
        tap();
        assert_eq!(finger.tap_now(place), [Told::Left], "{place:?}");
        assert_eq!(finger.take(), [], "{place:?}");
    }

    // The other key does not touch the client, but the right button does, and that leaves at once.
    finger.choose("Scroll");
    let key = finger.fixture.find("Right click").unwrap();
    tap();
    assert_eq!(finger.tap_now(key), []);
    assert_eq!(finger.tap_now(tapped), [&[Told::Left], &click(RIGHT_CLICK)[..]].concat());
    assert_eq!(finger.take(), []);
}

/// The pointer leaves a window at once that closes or is minimized after a tap, also the only one.
fn finger_that_scrolls_taps_a_window_that_goes() {
    for others in [&[1][..], &[2, 1]] {
        for closes in [false, true] {
            let finger = Finger::on(Fixture::new(others), false);
            finger.choose("Scroll");
            finger.tap_now(finger.fixture.at(1, 100.0, 300.0));
            if closes {
                finger.fixture.toplevels.remove(finger.fixture.row(1));
            } else {
                finger.fixture.change_now(1, |toplevel| (toplevel.activated, toplevel.minimized) = (false, true));
            }
            let what = format!("windows {others:?}, closes {closes}");
            assert_eq!(finger.take_now(), [Told::Left], "{what}");
            assert_eq!(finger.take(), [], "{what}");
        }
    }
}

/// `ShellSurfaceItem` holds back the leave of a tap from before the key was on, and knows nothing of what is
/// scrolled when it tells that. The scrolling after it has to reach the client all the same.
fn finger_scrolls_right_after_an_ordinary_tap() {
    for fill in [false, true] {
        let finger = Finger::new(fill);
        let place = finger.fixture.at(1, 100.0, 300.0);
        assert_eq!(buttons(&finger.tap_now(place)), LEFT_CLICK, "fill {fill}");
        assert_eq!(finger.tap_now(finger.fixture.find("Scroll").unwrap()), [], "fill {fill}");
        finger.touch_at(0, TouchPhase::Started, place);
        let mut told = Vec::new();
        for step in 1..=10 {
            finger.touch_at(0, TouchPhase::Moved, LogicalPosition::new(place.x, place.y - 20.0 * step as f32));
            mock_elapsed_time(Duration::from_millis(40));
            told.extend(finger.take_now());
        }
        let left = told.iter().position(|told| *told == Told::Left).expect("the leave does not come meanwhile");
        assert_ne!(left, 0, "{told:?}");
        assert!(matches!(told[left - 1], Told::Scrolled(..)), "{told:?}");
        assert_eq!(told[left + 1], Told::Moved(100.0, 300.0), "scrolls without the pointer: {told:?}");
        assert!(!told[left + 1..].contains(&Told::Left), "{told:?}");
        assert_eq!(told.iter().filter(|told| matches!(told, Told::Scrolled(..))).count(), 10, "{told:?}");
        finger.touch_at(0, TouchPhase::Ended, place);
        assert_eq!(finger.take().last(), Some(&Told::Left), "fill {fill}");
    }
}

/// A finger that slides off a key changes its mind, and each of the two shows whether it is on.
fn finger_sees_which_key_is_on() {
    let finger = Finger::new(false);
    let color = |label: &str| {
        let items = finger.fixture.visible_items();
        let key = items.iter().find(|item| {
            item.accessible_role() == AccessibleRole::Button
                && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        });
        key.unwrap().downcast::<BasicBorderRectangle>().expect("no key").as_pin_ref().background().color()
    };
    let off = color("Scroll");
    assert_eq!(color("Right click"), off);
    let key = finger.fixture.find("Scroll").unwrap();
    finger.touch_at(0, TouchPhase::Started, key);
    finger.touch_at(0, TouchPhase::Moved, LogicalPosition::new(key.x, key.y - 100.0));
    finger.touch_at(0, TouchPhase::Ended, LogicalPosition::new(key.x, key.y - 100.0));
    assert_eq!(buttons(&finger.drag()), LEFT_CLICK, "on although the finger slid off");

    for (tapped, scroll, right_click) in
        [("Scroll", true, false), ("Right click", true, true), ("Scroll", false, true), ("Right click", false, false)]
    {
        finger.choose(tapped);
        assert_eq!((color("Scroll") != off, color("Right click") != off), (scroll, right_click), "after {tapped}");
    }
}

/// Whatever the width of the screen, as a scale factor makes any of them: both keys are wide enough for a
/// finger and on the screen, and nothing of them is under the keyboard.
fn finger_reaches_the_keys_on_all_widths() {
    let area = |fixture: &Fixture, label: &str| {
        let items = fixture.visible_items();
        let key = items.iter().find(|item| {
            item.accessible_role() == AccessibleRole::Button
                && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
        });
        let key = key.unwrap_or_else(|| panic!("no \"{label}\" is to be seen"));
        let (start, size) = (key.map_to_window(key.geometry().origin), key.geometry().size);
        (start.x, start.y, start.x + size.width, start.y + size.height)
    };
    let fixture = Fixture::new(&[1]);
    for keyboard in [false, true] {
        if keyboard {
            fixture.click("Keyboard");
        }
        for width in (320..=1000).step_by(10) {
            let width = width as f32;
            fixture.ui.window().set_size(LogicalSize::new(width, 800.0));
            fixture.run_callbacks();
            let (scroll, right_click) = (area(&fixture, "Scroll"), area(&fixture, "Right click"));
            let what = format!("{scroll:?} and {right_click:?}, {width} wide, keyboard {keyboard}");
            assert!(scroll.2 - scroll.0 >= 48.0 && right_click.2 - right_click.0 >= 48.0, "{what}");
            assert!(scroll.0 >= 0.0 && scroll.2 <= right_click.0 && right_click.2 <= width, "{what}");
            if keyboard {
                let first = area(&fixture, "Esc");
                assert!(right_click.2 <= first.0 || right_click.3 <= first.1, "{what}: the keyboard is at {first:?}");
            }
        }
    }
}

/// The two keys lie above the windows, and like with the keyboard's what is dropped on them is not for
/// those. They cover nothing of the list, also with an input method, when there is no Keyboard button that
/// the list leaves room for.
fn finger_keys_are_above_windows_and_below_the_list() {
    let fixture = Fixture::new(&[1]);
    record_pointer_left(&fixture);
    let keys = ["Scroll", "Right click"].map(|key| fixture.find(key).unwrap());
    move_window(&fixture, 1, LogicalPosition::new(keys[0].x - 50.0, keys[0].y - 200.0));
    assert!(!is_kept_off(&fixture, LogicalPosition::new(keys[0].x, keys[0].y - 60.0)), "above the keys");
    for key in keys {
        assert!(is_kept_off(&fixture, key), "on a key at {key:?}");
    }
    end_drag(&fixture);

    for connected in [false, true] {
        fixture.ui.global::<WaylandCompositor>().set_input_method_connected(connected);
        fixture.settle();
        // The list ends with the number of windows.
        let items = fixture.visible_items();
        let status = items.iter().find(|item| {
            let label = item.accessible_string_property(AccessibleStringProperty::Label);
            label.is_some_and(|label| label.ends_with("1 client window"))
        });
        let status = status.expect("no number of windows");
        let end = status.map_to_window(status.geometry().max()).y;
        let top = fixture.find("Scroll").unwrap().y - 24.0;
        assert!(end <= top, "the list ends at {end}, the keys begin at {top}, input method: {connected}");
    }
}

/// Presses at the first place, moves the pointer to the second and lets go there.
fn drag_pointer(fixture: &Fixture, from: LogicalPosition, to: LogicalPosition) {
    let button = PointerEventButton::Left;
    fixture.send(WindowEvent::PointerMoved { position: from });
    fixture.send(WindowEvent::PointerPressed { position: from, button });
    fixture.send(WindowEvent::PointerMoved { position: to });
    fixture.send(WindowEvent::PointerReleased { position: to, button });
    fixture.settle();
}

/// Wherever a window is dragged, and also when the launcher gets smaller after that, enough of the title
/// bar is on the screen to drag it back by: all of its height, and 120 pixels beside the buttons.
fn title_bar_stays_on_the_screen() {
    let assert_in_reach = |fixture: &Fixture, screen: (f32, f32), what: &str| {
        let place = fixture.at(1, 0.0, 0.0);
        assert!((48.0..=screen.1).contains(&place.y), "{what}: the title bar ends at {}", place.y);
        assert!(place.x <= screen.0 - 120.0, "{what}: it begins at {}", place.x);
        assert!(place.x + SIZE.0 - 96.0 >= 120.0, "{what}: it ends at {}", place.x + SIZE.0);
    };
    for (x, y) in [(3000.0, 3000.0), (-3000.0, -3000.0), (3000.0, -3000.0), (-3000.0, 3000.0)] {
        let fixture = Fixture::new(&[]);
        fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
        fixture.activate(1);
        drag_pointer(&fixture, fixture.at(1, 100.0, -24.0), LogicalPosition::new(x, y));
        assert_in_reach(&fixture, SCREEN, &format!("dragged to {x}, {y}"));
        fixture.ui.window().set_size(LogicalSize::new(PORTRAIT.0, 500.0));
        fixture.settle();
        assert_in_reach(&fixture, (PORTRAIT.0, 500.0), &format!("dragged to {x}, {y}, then on a smaller screen"));
    }
}

/// What the launcher knows about its demos: the process 7 is one that is called `Puzzle`, 8 is one that is
/// called `Notes`, and of the others it started none.
struct Demos(Rc<RefCell<Vec<i32>>>);

impl closing::Programs for Demos {
    fn name(&self, toplevel: &WaylandToplevel) -> Option<SharedString> {
        [(7, "Puzzle"), (8, "Notes")].iter().find(|(pid, _)| *pid == toplevel.pid).map(|(_, name)| (*name).into())
    }

    fn end(&self, toplevel: &WaylandToplevel) {
        self.0.borrow_mut().push(toplevel.pid);
    }
}

/// A launcher that asks whether to end programs, with a window for each of the processes, whose ids count
/// from 1. The list has the processes that were ended.
fn with_demos(pids: &[i32], server_decorated: bool) -> (Fixture, Rc<RefCell<Vec<i32>>>) {
    let fixture = Fixture::new(&[]);
    let ended = Rc::new(RefCell::new(Vec::new()));
    let calls = fixture.calls.clone();
    closing::Closing::connect(&fixture.ui, Demos(ended.clone()), move |id| calls.borrow_mut().push(Close(id)));
    for (id, &pid) in (1..).zip(pids) {
        fixture.open(WaylandToplevel { pid, server_decorated, ..toplevel(id) });
        fixture.activate(id);
    }
    fixture.take();
    (fixture, ended)
}

/// Lets time go by in steps that no timer of the launcher is shorter than.
fn wait(fixture: &Fixture, milliseconds: u64) {
    for _ in 0..milliseconds / 100 {
        mock_elapsed_time(Duration::from_millis(100));
    }
    fixture.run_callbacks();
}

fn ask_to_close(fixture: &Fixture, id: i32) {
    fixture.ui.global::<WaylandCompositor>().invoke_close(id);
}

/// In both modes, and only some seconds after the user asked. It goes with the window, or with an answer.
fn program_that_does_not_close_can_be_ended() {
    for mode in ["Windows", "Full screen"] {
        for (answer, expected) in [(None, vec![]), (Some("Leave it"), vec![]), (Some("End program"), vec![7])] {
            let (fixture, ended) = with_demos(&[7], true);
            fixture.click(mode);
            wait(&fixture, 10000);
            assert!(fixture.find("End Puzzle?").is_none(), "{mode}: nobody asked it to close");
            assert_eq!(fixture.click_now("Close"), [Close(1)]);
            wait(&fixture, 3000);
            // Impatience does not put it off.
            assert_eq!(fixture.click_now("Close"), [Close(1)]);
            assert!(fixture.find("End Puzzle?").is_none(), "{mode}: too early");
            // `click_now()` lets two seconds go by before it clicks, in few steps.
            wait(&fixture, 2000);
            assert!(fixture.find("End Puzzle?").is_some(), "{mode}: no question");
            assert!(ended.borrow().is_empty());
            wait(&fixture, 500);
            match answer {
                Some(answer) => assert_eq!(fixture.click_now(answer), []),
                None => drop(fixture.toplevels.remove(0)),
            }
            wait(&fixture, 200);
            assert!(fixture.find("End Puzzle?").is_none(), "{mode}: still there after {answer:?}");
            wait(&fixture, 10000);
            assert!(fixture.find("End Puzzle?").is_none(), "{mode}: back after {answer:?}");
            assert_eq!(*ended.borrow(), expected, "{mode}");
        }
    }
}

fn program_that_closes_in_time_is_not_in_question() {
    let (fixture, _) = with_demos(&[7, 7], true);
    ask_to_close(&fixture, 1);
    wait(&fixture, 4000);
    fixture.toplevels.remove(0);
    for _ in 0..50 {
        wait(&fixture, 200);
        assert!(fixture.find("End Puzzle?").is_none());
    }
}

fn program_of_somebody_else_is_not_in_question() {
    let (fixture, _) = with_demos(&[9], true);
    ask_to_close(&fixture, 1);
    wait(&fixture, 10000);
    assert_eq!(fixture.ui.global::<Launcher>().get_question().window, 0);
}

/// The question of the program itself is above that of the launcher and keeps the keys, wherever it is. With
/// its answer the launcher's is gone.
fn question_leaves_the_programs_own_dialog_alone() {
    for mode in ["Windows", "Full screen"] {
        let (fixture, ended) = with_demos(&[7], false);
        fixture.click(mode);
        ask_to_close(&fixture, 1);
        wait(&fixture, 1000);
        fixture.open(WaylandToplevel { pid: 7, ..toplevel(2) });
        fixture.activate(2);
        if mode == "Windows" {
            // Over the whole question.
            move_window(&fixture, 2, LogicalPosition::new(0.0, 0.0));
        }
        wait(&fixture, 5000);
        assert!(fixture.find("End Puzzle?").is_some(), "{mode}");
        fixture.assert_keys_go_to_a_window();
        if mode == "Windows" {
            fixture.take();
            fixture.click_at(fixture.find("End program").unwrap());
            assert!(fixture.take().contains(&PointerButton(true)), "the dialog did not get the click");
        }
        fixture.toplevels.remove(1);
        wait(&fixture, 200);
        assert!(fixture.find("End Puzzle?").is_none(), "{mode}: the program has got its answer");
        wait(&fixture, 10000);
        assert!(fixture.find("End Puzzle?").is_none(), "{mode}");
        assert!(ended.borrow().is_empty(), "{mode}");
    }
}

/// Above the window it is about, which is all over the list on a small screen, and with room for a finger.
fn question_is_in_reach_on_small_screens() {
    for (width, height) in [SCREEN, (800.0, 480.0), PORTRAIT, (320.0, 533.0)] {
        for mode in ["Windows", "Full screen"] {
            for keyboard in [false, true] {
                let (fixture, ended) = with_demos(&[7], false);
                fixture.ui.window().set_size(LogicalSize::new(width, height));
                if mode == "Full screen" {
                    fixture.click(mode);
                } else {
                    move_window(&fixture, 1, LogicalPosition::new(0.0, 0.0));
                }
                if keyboard {
                    fixture.click("Keyboard");
                }
                ask_to_close(&fixture, 1);
                wait(&fixture, 6000);
                for label in ["End program", "Leave it"] {
                    let what = format!("{label} at {width}x{height}, {mode}, keyboard: {keyboard}");
                    let button = fixture.accessible(AccessibleRole::Button, label);
                    let geometry = button.geometry();
                    let (from, to) = (button.map_to_window(geometry.min()), button.map_to_window(geometry.max()));
                    assert!(
                        from.x >= 0.0 && from.y >= 0.0 && to.x <= width && to.y <= height,
                        "{what}: {from:?} {to:?}"
                    );
                    assert!(to.x - from.x >= 48.0 && to.y - from.y >= 48.0, "{what}: {from:?} {to:?}");
                }
                fixture.click("End program");
                assert_eq!(*ended.borrow(), [7], "{width}x{height}, {mode}, keyboard: {keyboard}");
            }
        }
    }
}

/// A finger that is on its way to something else when a question appears.
fn question_is_not_answered_by_a_tap_that_was_under_way() {
    let (fixture, ended) = with_demos(&[7, 8], true);
    let place = {
        let (fixture, _) = with_demos(&[7], true);
        ask_to_close(&fixture, 1);
        wait(&fixture, 6000);
        fixture.find("End program").unwrap()
    };
    ask_to_close(&fixture, 1);
    ask_to_close(&fixture, 2);
    while fixture.find("End Puzzle?").is_none() {
        wait(&fixture, 100);
    }
    fixture.click_at(place);
    assert!(ended.borrow().is_empty());
    wait(&fixture, 600);
    fixture.click_at(place);
    assert_eq!(*ended.borrow(), [7]);
    // The one for the other program comes a while later, and is as deaf at first.
    wait(&fixture, 700);
    assert!(fixture.find("End Notes?").is_none());
    wait(&fixture, 500);
    assert!(fixture.find("End Notes?").is_some());
    fixture.click_at(place);
    assert_eq!(*ended.borrow(), [7]);
}

/// The way for windows with a title bar of their own, in both modes.
fn demo_is_closed_by_its_entry() {
    let fixture = Fixture::new(&[]);
    let changes = Rc::new(RefCell::new((0, Vec::new())));
    let told = changes.clone();
    fixture.ui.global::<Launcher>().on_windows_changed(move || told.borrow_mut().0 += 1);
    let told = changes.clone();
    fixture.ui.global::<Launcher>().on_close_demo(move |index| told.borrow_mut().1.push(index));
    assert!(fixture.find("Close Second").is_none());
    fixture.open(toplevel(1));
    assert!(changes.take().0 > 0, "a window appeared");
    fixture.ui.global::<Launcher>().set_closable(ModelRc::new(VecModel::from(vec![false, true])));
    for mode in ["Windows", "Full screen"] {
        fixture.click(mode);
        assert_eq!(fixture.click("Close Second"), [], "{mode}: the demo was started or its window activated");
        assert_eq!(changes.take().1, [1], "{mode}");
        assert!(fixture.find("Close First").is_none());
    }
    fixture.remove(1);
    assert!(changes.take().0 > 0, "a window went");
}

/// A window that fills the area while the others float has a title bar to end that with, unless it draws a
/// control for it by itself. Dragging that title bar does not change where the window floats.
fn restore_ends_filling() {
    let fixture = Fixture::new(&[]);
    fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
    fixture.activate(1);
    let floating = fixture.at(1, 0.0, 0.0);
    assert_eq!(fixture.find("Restore"), None, "for a window that floats");
    for fill in [Fill::Maximized, Fill::Fullscreen] {
        let (width, height) = switch(&fixture, 1, fill, true);
        fixture.settle();
        assert_eq!(fixture.at(1, width, height), LogicalPosition::new(SCREEN.0, SCREEN.1));
        drag_pointer(&fixture, fixture.at(1, 50.0, -24.0), LogicalPosition::new(900.0, 500.0));
        // Neither does a client that asks to be moved.
        move_window(&fixture, 1, LogicalPosition::new(600.0, 300.0));
        let expected = [Resize(1, SIZE.0, SIZE.1), SetFullscreen(1, false), SetMaximized(1, false)];
        assert_eq!(requests(fixture.click_now("Restore")), expected);
        assert_eq!(switch(&fixture, 1, fill, false), SIZE);
        fixture.settle();
        assert_eq!(fixture.at(1, 0.0, 0.0), floating);
    }
    fixture.change(1, |toplevel| (toplevel.server_decorated, toplevel.maximized) = (false, true));
    assert_eq!(fixture.find("Restore"), None, "beside the decoration of the client");
    // Full screen, a client draws no decoration. The title bar that comes with that is not on top of the
    // height the window was asked to have.
    let (width, height) = switch(&fixture, 1, Fill::Fullscreen, true);
    fixture.settle();
    assert!(fixture.find("Restore").is_some(), "no way back from full screen");
    assert_eq!(fixture.at(1, width, height), LogicalPosition::new(SCREEN.0, SCREEN.1));
}

/// A client that draws its own title bar asks for a move when that is dragged. If it is maximized, it floats
/// again with the size it had, under the pointer all the way. A tap that trembles changes nothing.
fn dragging_a_maximized_window_restores_it() {
    let button = PointerEventButton::Left;
    let go_to = |fixture: &Fixture, x: f32, y: f32| {
        fixture.send(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
        fixture.run_callbacks();
    };
    let press = |fixture: &Fixture, position: LogicalPosition| {
        go_to(fixture, position.x, position.y);
        fixture.send(WindowEvent::PointerPressed { position, button });
        fixture.change_now(1, |toplevel| toplevel.moving = true);
        fixture.calls.take();
    };
    let release = |fixture: &Fixture, x: f32, y: f32| {
        fixture.send(WindowEvent::PointerReleased { position: LogicalPosition::new(x, y), button });
        fixture.change_now(1, |toplevel| toplevel.moving = false);
    };

    let fixture = Fixture::new(&[1]);
    let area = switch(&fixture, 1, Fill::Maximized, true);
    fixture.change(1, |toplevel| resize(toplevel, area));
    // Where three quarters of the title bar are left of the pointer, which is beyond the floating size.
    let from = fixture.at(1, area.0 * 0.75, 10.0);
    assert!(area.0 * 0.75 > SIZE.0);
    press(&fixture, from);
    go_to(&fixture, from.x - 5.0, from.y + 5.0);
    assert_eq!(requests(fixture.calls.take()), [], "a tap");

    go_to(&fixture, from.x - 40.0, from.y + 30.0);
    let calls = requests(fixture.calls.take());
    // The size first, as whenever a window begins to float.
    assert_eq!(calls, [Resize(1, SIZE.0, SIZE.1), SetFullscreen(1, false), SetMaximized(1, false)]);
    fixture.change_now(1, |toplevel| toplevel.maximized = false);
    let assert_held = |fixture: &Fixture, x: f32, y: f32, when: &str| {
        let corner = fixture.at(1, 0.0, 0.0);
        let held = (x - corner.x, y - corner.y);
        // Windows float on whole pixels.
        assert!((held.0 - SIZE.0 * 0.75).abs() <= 1.0 && (held.1 - 10.0).abs() <= 1.0, "{when}: held at {held:?}");
    };
    assert_held(&fixture, from.x - 40.0, from.y + 30.0, "at once");
    // The client takes a moment to draw in its size.
    for step in 1..5 {
        let (x, y) = (from.x - 40.0 - 20.0 * step as f32, from.y + 30.0 + 10.0 * step as f32);
        go_to(&fixture, x, y);
        mock_elapsed_time(Duration::from_millis(20));
        assert_held(&fixture, x, y, "while the client is slow");
    }
    fixture.change_now(1, |toplevel| resize(toplevel, SIZE));
    fixture.settle();
    let (x, y) = (from.x - 200.0, from.y + 200.0);
    go_to(&fixture, x, y);
    assert_held(&fixture, x, y, "in its size");
    release(&fixture, x, y);
    fixture.settle();
    assert_held(&fixture, x, y, "let go");
    // From here on it is dragged like any other.
    let corner = fixture.at(1, 0.0, 0.0);
    move_window(&fixture, 1, LogicalPosition::new(corner.x + 30.0, corner.y + 20.0));
    assert_eq!(fixture.at(1, 0.0, 0.0), LogicalPosition::new(corner.x + 30.0, corner.y + 20.0));

    // Not in full screen mode, where every such window is maximized.
    let calls = fixture.click("Full screen");
    follow_states(&fixture, &calls);
    let from = fixture.at(1, 100.0, 10.0);
    press(&fixture, from);
    go_to(&fixture, from.x - 40.0, from.y + 30.0);
    assert_eq!(states(fixture.take()), [], "full screen mode");
    release(&fixture, from.x - 40.0, from.y + 30.0);
}

/// Whoever activates it, and in either direction.
fn tab_of_the_activated_window_comes_into_sight() {
    let fixture = Fixture::new(&[1, 2, 3, 4, 5, 6]);
    fixture.click("Full screen");
    fixture.ui.window().set_size(LogicalSize::new(640.0, SCREEN.1));
    fixture.settle();
    assert_eq!(fixture.find(&title(1)), None, "all tabs fit");
    for id in [1, 6, 3, 5, 2] {
        fixture.activate(id);
        assert_tab_in_row(&fixture, id, 640.0);
        fixture.take();
        // Up to its right end, where the button to close the window is.
        let mut position = fixture.find(&title(id)).unwrap();
        let mut calls = Vec::new();
        while calls.is_empty() || calls == [Activate(id)] {
            position.x += 16.0;
            assert!(position.x < 640.0, "no button to close {id}");
            fixture.click_at(position);
            calls = requests(fixture.take());
        }
        assert_eq!(calls, [Close(id)]);
    }
}

/// However many windows are minimized, a low screen shows a demo and one of the windows at least, beside the
/// button for the keyboard, which is there with a window that is not minimized.
fn minimized_windows_leave_room_for_the_demos() {
    let fixture = Fixture::new(&[1, 2, 3, 4, 5, 6, 7]);
    for id in 1..=6 {
        fixture.minimize(id);
    }
    fixture.activate(7);
    assert!(fixture.find("Keyboard").is_some());
    for height in [LOW_SCREEN.1, 410.0] {
        fixture.ui.window().set_size(LogicalSize::new(LOW_SCREEN.0, height));
        fixture.settle();
        assert_eq!(fixture.click(&title(1)), [Activate(1)], "at {height}");
        assert_eq!(fixture.click("First"), [Launch(0)], "at {height}");
    }
}

/// The marked demo is always one that can be seen, from the first to the last and back, and there is no
/// mark once a window has the keys.
fn marked_demo_is_in_sight() {
    let fixture = Fixture::new(&[]);
    let names: Vec<String> = (0..14).map(|index| format!("Demo {index}")).collect();
    let entry = |name: &String| LauncherEntry { title: name.into(), description: "A demo".into() };
    let entries: Vec<_> = names.iter().map(entry).collect();
    fixture.ui.global::<Launcher>().set_entries(ModelRc::new(VecModel::from(entries)));
    fixture.settle();
    assert_eq!(fixture.find(&names[13]), None, "all of them fit");
    // One step more than there are, at either end.
    let down: Vec<usize> = (1..=13).chain([13]).collect();
    let up: Vec<usize> = (0..13).rev().chain([0]).collect();
    for (key, steps) in [(Key::DownArrow, down), (Key::UpArrow, up)] {
        for index in steps {
            assert_eq!(fixture.type_key(key), []);
            let place = fixture.find(&names[index]).unwrap_or_else(|| panic!("{index} is out of sight"));
            // The end of the list is above the status line.
            assert!(place.y > 0.0 && place.y + 40.0 < SCREEN.1 - 24.0, "{index} is at {place:?}");
            assert_eq!(fixture.type_key(Key::Return), [Launch(index as i32)]);
        }
    }
    // The arrow keys go on from a demo that was tapped.
    fixture.click(&names[3]);
    fixture.type_key(Key::DownArrow);
    assert_eq!(fixture.type_key(Key::Return), [Launch(4)]);

    // What `main.rs` says about that is to be seen.
    let status = "Starting Demo 4 …";
    assert_eq!(fixture.find(status), None);
    fixture.ui.global::<Launcher>().set_status(status.into());
    assert!(fixture.find(status).is_some());

    // Its window takes the keys, and with them the mark. When the window goes, whoever is still typing into
    // it does not start the demo again.
    fixture.open(toplevel(1));
    fixture.activate(1);
    fixture.assert_keys_go_to_a_window();
    fixture.remove(1);
    assert_eq!(fixture.type_key(" "), []);
    assert_eq!(fixture.type_key(Key::Return), []);
}

/// The keyboard has moved a window up for its text field. Dragged by its title bar then, it goes with the
/// pointer and stays where it was let go, also when the keyboard goes.
fn window_dragged_while_moved_up_stays_where_it_is_let_go() {
    let fixture = Fixture::new(&[]);
    fixture.open(WaylandToplevel { server_decorated: true, ..toplevel(1) });
    fixture.activate(1);
    drag_pointer(&fixture, fixture.at(1, 100.0, -24.0), LogicalPosition::new(600.0, 300.0));
    move_up_for_a_text_field(&fixture, 1);
    let lifted = fixture.at(1, 0.0, 0.0);
    let from = fixture.at(1, 100.0, -24.0);
    drag_pointer(&fixture, from, LogicalPosition::new(from.x + 60.0, from.y + 40.0));
    let dragged = LogicalPosition::new(lifted.x + 60.0, lifted.y + 40.0);
    assert_eq!(fixture.at(1, 0.0, 0.0), dragged, "it does not go with the pointer");
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_text_input_active(false);
    global.set_text_input_toplevel(0);
    global.set_text_input_height(0.0);
    fixture.settle();
    assert_eq!(fixture.find("Space"), None, "the keyboard is still there");
    assert_eq!(fixture.at(1, 0.0, 0.0), dragged, "it moves when the keyboard goes");
}

const TESTS: &[(&str, fn())] = &[
    ("screen_reader_finds_and_activates_windows", screen_reader_finds_and_activates_windows),
    ("keys_while_a_window_is_out_of_its_frame", keys_while_a_window_is_out_of_its_frame),
    ("pointer_while_a_window_is_out_of_its_frame", pointer_while_a_window_is_out_of_its_frame),
    ("list_keeps_the_keys_while_a_window_is_out_of_its_frame", list_keeps_the_keys_while_a_window_is_out_of_its_frame),
    (
        "slow_client_keeps_its_size_when_it_fills_during_a_resize",
        slow_client_keeps_its_size_when_it_fills_during_a_resize,
    ),
    ("menu_over_the_keys_hides_them", menu_over_the_keys_hides_them),
    ("popup_with_a_text_field_is_not_cut_off_at_the_left", popup_with_a_text_field_is_not_cut_off_at_the_left),
    ("dragging_a_maximized_window_restores_it", dragging_a_maximized_window_restores_it),
    ("slow_client_keeps_its_size_when_maximized", slow_client_keeps_its_size_when_maximized),
    (
        "slow_client_keeps_its_size_in_full_screen_after_maximized",
        slow_client_keeps_its_size_in_full_screen_after_maximized,
    ),
    ("slow_client_keeps_its_size_in_full_screen_mode", slow_client_keeps_its_size_in_full_screen_mode),
    ("client_that_rounds_its_size_keeps_its_floating_one", client_that_rounds_its_size_keeps_its_floating_one),
    ("size_of_a_resize_by_the_user_is_kept", size_of_a_resize_by_the_user_is_kept),
    ("quick_client_goes_back_to_the_size_it_had", quick_client_goes_back_to_the_size_it_had),
    ("finger_is_the_left_button", finger_is_the_left_button),
    ("finger_scrolls", finger_scrolls),
    ("finger_clicks_with_the_right_button", finger_clicks_with_the_right_button),
    ("finger_that_scrolls_activates_with_a_tap", finger_that_scrolls_activates_with_a_tap),
    ("finger_that_scrolls_uses_a_menu", finger_that_scrolls_uses_a_menu),
    ("finger_scrolls_the_part_that_is_shown", finger_scrolls_the_part_that_is_shown),
    ("finger_types_with_an_input_method", finger_types_with_an_input_method),
    ("finger_types_where_the_keys_are", finger_types_where_the_keys_are),
    ("finger_goes_on_with_a_drag", finger_goes_on_with_a_drag),
    ("finger_scrolls_a_window_that_goes", finger_scrolls_a_window_that_goes),
    ("finger_keys_are_below_the_windows", finger_keys_are_below_the_windows),
    ("finger_reaches_the_keys_on_small_screens", finger_reaches_the_keys_on_small_screens),
    ("new_window_is_activated", new_window_is_activated),
    ("new_minimized_window_is_not_activated", new_minimized_window_is_not_activated),
    ("press_activates_and_raises", press_activates_and_raises),
    ("activated_window_is_raised", activated_window_is_raised),
    ("title_bar", title_bar),
    ("windows_have_a_name_of_one_line", windows_have_a_name_of_one_line),
    ("tiny_window_can_be_moved", tiny_window_can_be_moved),
    (
        "window_that_fills_the_area_fills_it_again_after_a_resize",
        window_that_fills_the_area_fills_it_again_after_a_resize,
    ),
    ("resized_window_stays_in_reach", resized_window_stays_in_reach),
    ("new_window_without_a_title_bar_is_on_a_narrow_screen", new_window_without_a_title_bar_is_on_a_narrow_screen),
    (
        "window_beyond_the_left_edge_stays_in_reach_when_it_gets_narrower",
        window_beyond_the_left_edge_stays_in_reach_when_it_gets_narrower,
    ),
    ("window_dragged_while_it_begins_to_float_stays_in_reach", window_dragged_while_it_begins_to_float_stays_in_reach),
    (
        "window_beyond_the_left_edge_is_in_reach_after_it_filled_the_area",
        window_beyond_the_left_edge_is_in_reach_after_it_filled_the_area,
    ),
    (
        "window_resized_beyond_the_top_is_back_after_it_filled_the_area",
        window_resized_beyond_the_top_is_back_after_it_filled_the_area,
    ),
    (
        "new_window_wider_than_the_space_beside_the_list_is_on_the_screen",
        new_window_wider_than_the_space_beside_the_list_is_on_the_screen,
    ),
    ("new_window_has_its_buttons_on_a_narrow_screen", new_window_has_its_buttons_on_a_narrow_screen),
    ("menu_is_closed_when_a_smaller_screen_cuts_it_off", menu_is_closed_when_a_smaller_screen_cuts_it_off),
    ("floating_window_is_made_to_fit_a_smaller_screen", floating_window_is_made_to_fit_a_smaller_screen),
    ("window_in_use_is_made_to_fit_a_smaller_screen_later", window_in_use_is_made_to_fit_a_smaller_screen_later),
    ("windows_come_along_with_a_smaller_screen", windows_come_along_with_a_smaller_screen),
    (
        "input_method_window_stays_at_the_bottom_of_another_screen",
        input_method_window_stays_at_the_bottom_of_another_screen,
    ),
    ("new_window_is_no_larger_than_the_screen", new_window_is_no_larger_than_the_screen),
    ("active_tab_stays_in_sight", active_tab_stays_in_sight),
    ("wheel_scrolls_the_tabs", wheel_scrolls_the_tabs),
    ("window_that_fits_is_not_moved_by_its_tab", window_that_fits_is_not_moved_by_its_tab),
    ("tab_shows_the_parts_of_a_wide_window", tab_shows_the_parts_of_a_wide_window),
    ("tab_shows_the_lower_parts_after_the_right_ones", tab_shows_the_lower_parts_after_the_right_ones),
    ("tab_of_another_window_moves_nothing", tab_of_another_window_moves_nothing),
    ("window_that_shrinks_shows_its_beginning", window_that_shrinks_shows_its_beginning),
    ("windows_mode_shows_the_beginning", windows_mode_shows_the_beginning),
    ("menu_leaves_the_list_free_in_a_later_part", menu_leaves_the_list_free_in_a_later_part),
    ("press_on_the_launcher_closes_a_menu", press_on_the_launcher_closes_a_menu),
    ("second_finger_on_the_launcher_closes_a_menu", second_finger_on_the_launcher_closes_a_menu),
    ("menu_reaches_over_the_tabs", menu_reaches_over_the_tabs),
    ("menu_is_not_cut_off_by_the_keyboard", menu_is_not_cut_off_by_the_keyboard),
    ("menu_does_not_leave_the_screen_with_its_window", menu_does_not_leave_the_screen_with_its_window),
    ("menu_does_not_leave_the_screen_when_keys_are_called_up", menu_does_not_leave_the_screen_when_keys_are_called_up),
    ("tabs_stay_in_reach_while_typing_with_a_popup", tabs_stay_in_reach_while_typing_with_a_popup),
    ("client_that_leaves_full_screen_is_sent_back", client_that_leaves_full_screen_is_sent_back),
    (
        "client_that_draws_its_title_bar_keeps_it_in_full_screen_mode",
        client_that_draws_its_title_bar_keeps_it_in_full_screen_mode,
    ),
    (
        "client_that_was_maximized_stays_so_after_full_screen_mode",
        client_that_was_maximized_stays_so_after_full_screen_mode,
    ),
    ("client_is_never_told_to_float_with_the_size_of_filling", client_is_never_told_to_float_with_the_size_of_filling),
    (
        "maximized_window_is_not_asked_to_float_when_the_mode_ends",
        maximized_window_is_not_asked_to_float_when_the_mode_ends,
    ),
    ("client_that_fills_the_area_again_at_once_gets_its_size", client_that_fills_the_area_again_at_once_gets_its_size),
    ("state_follows_the_decoration_in_full_screen_mode", state_follows_the_decoration_in_full_screen_mode),
    ("client_goes_full_screen_by_itself_in_full_screen_mode", client_goes_full_screen_by_itself_in_full_screen_mode),
    ("window_of_a_fixed_size_keeps_it_in_full_screen_mode", window_of_a_fixed_size_keeps_it_in_full_screen_mode),
    (
        "menu_that_takes_the_keyboard_does_not_resize_its_window",
        menu_that_takes_the_keyboard_does_not_resize_its_window,
    ),
    (
        "client_wider_than_the_area_is_asked_again_for_its_floating_size",
        client_wider_than_the_area_is_asked_again_for_its_floating_size,
    ),
    ("windows_do_not_make_the_launcher_grow", windows_do_not_make_the_launcher_grow),
    ("minimized_window_is_hidden", minimized_window_is_hidden),
    ("minimized_window_comes_back", minimized_window_comes_back),
    ("minimized_window_is_hidden_in_full_screen_mode", minimized_window_is_hidden_in_full_screen_mode),
    ("minimized_window_comes_back_by_its_tab", minimized_window_comes_back_by_its_tab),
    ("tabs", tabs),
    ("full_screen_mode_and_back", full_screen_mode_and_back),
    ("new_window_in_full_screen_mode", new_window_in_full_screen_mode),
    ("old_window_stays_until_it_is_covered", old_window_stays_until_it_is_covered),
    ("first_window_that_starts_out_larger_stays_too", first_window_that_starts_out_larger_stays_too),
    ("old_window_goes_when_it_is_not_covered", old_window_goes_when_it_is_not_covered),
    ("old_window_goes_meanwhile", old_window_goes_meanwhile),
    ("old_window_is_forgotten_with_the_mode", old_window_is_forgotten_with_the_mode),
    ("old_window_is_covered_above_the_keyboard", old_window_is_covered_above_the_keyboard),
    ("input_method_window_floats_in_full_screen_mode", input_method_window_floats_in_full_screen_mode),
    ("input_method_window_has_its_buttons_on_a_narrow_screen", input_method_window_has_its_buttons_on_a_narrow_screen),
    ("input_method_window_can_be_moved", input_method_window_can_be_moved),
    ("input_method_window_stays_on_top", input_method_window_stays_on_top),
    ("input_method_window_is_minimized_and_comes_back", input_method_window_is_minimized_and_comes_back),
    ("lonely_input_method_window_comes_back", lonely_input_method_window_comes_back),
    ("input_method_window_takes_no_place_among_the_tabs", input_method_window_takes_no_place_among_the_tabs),
    ("input_method_window_does_not_get_the_area", input_method_window_does_not_get_the_area),
    ("keys_on_a_low_screen_cover_the_tabs", keys_on_a_low_screen_cover_the_tabs),
    ("tabs_are_back_after_hide", tabs_are_back_after_hide),
    ("tabs_are_back_for_a_text_field", tabs_are_back_for_a_text_field),
    ("tabs_are_back_after_a_mode_switch", tabs_are_back_after_a_mode_switch),
    ("tabs_are_back_after_a_change_of_the_window", tabs_are_back_after_a_change_of_the_window),
    ("new_window_does_not_slide_over_the_tabs", new_window_does_not_slide_over_the_tabs),
    ("input_method_window_opens_in_the_place_of_the_keyboard", input_method_window_opens_in_the_place_of_the_keyboard),
    ("keys_leave_the_tabs_alone_where_there_is_room", keys_leave_the_tabs_alone_where_there_is_room),
    ("keys_go_to_the_list_after_the_last_window", keys_go_to_the_list_after_the_last_window),
    ("typing_after_the_last_window_starts_nothing", typing_after_the_last_window_starts_nothing),
    ("keys_start_what_they_marked", keys_start_what_they_marked),
    ("keys_stay_with_the_windows_that_are_left", keys_stay_with_the_windows_that_are_left),
    ("keys_go_to_the_list_beside_windows_without_keys", keys_go_to_the_list_beside_windows_without_keys),
    ("active_window_gets_the_keys_by_its_tab", active_window_gets_the_keys_by_its_tab),
    ("active_window_gets_the_keys_from_the_list", active_window_gets_the_keys_from_the_list),
    ("keys_are_given_to_no_other_window", keys_are_given_to_no_other_window),
    ("windows_of_a_demo_are_raised_together", windows_of_a_demo_are_raised_together),
    ("covered_active_window_is_raised", covered_active_window_is_raised),
    ("minimized_windows_of_a_demo_come_back", minimized_windows_of_a_demo_come_back),
    ("chosen_input_method_window_is_raised", chosen_input_method_window_is_raised),
    ("activations_by_the_compositor_are_told", activations_by_the_compositor_are_told),
    ("drags_do_not_reach_windows_that_are_only_tabs", drags_do_not_reach_windows_that_are_only_tabs),
    ("new_window_can_be_dropped_on", new_window_can_be_dropped_on),
    ("old_window_stays_in_place_until_it_is_covered", old_window_stays_in_place_until_it_is_covered),
    ("drag_opens_a_tab", drag_opens_a_tab),
    ("drag_opens_the_tab_of_a_minimized_window", drag_opens_the_tab_of_a_minimized_window),
    ("drag_opens_no_tab_out_of_sight", drag_opens_no_tab_out_of_sight),
    ("drag_opens_no_tab_below_a_window", drag_opens_no_tab_below_a_window),
    ("drag_opens_a_minimized_window", drag_opens_a_minimized_window),
    ("drag_opens_no_minimized_window_below_another", drag_opens_no_minimized_window_below_another),
    ("drag_opens_no_minimized_window_out_of_sight", drag_opens_no_minimized_window_out_of_sight),
    ("drags_do_not_reach_what_is_under_the_list", drags_do_not_reach_what_is_under_the_list),
    ("drags_do_not_reach_what_is_under_the_tabs", drags_do_not_reach_what_is_under_the_tabs),
    (
        "drags_do_not_reach_what_the_keyboard_moved_under_the_tabs",
        drags_do_not_reach_what_the_keyboard_moved_under_the_tabs,
    ),
    (
        "drags_do_not_reach_a_popup_of_a_maximized_window_under_the_list",
        drags_do_not_reach_a_popup_of_a_maximized_window_under_the_list,
    ),
    (
        "drags_do_not_go_through_the_title_bar_of_an_input_method",
        drags_do_not_go_through_the_title_bar_of_an_input_method,
    ),
    ("drags_do_not_go_through_title_bars", drags_do_not_go_through_title_bars),
    ("drag_opens_no_minimized_window_below_a_shadow", drag_opens_no_minimized_window_below_a_shadow),
    (
        "drags_reach_a_shadow_over_the_title_bar_of_a_lower_window",
        drags_reach_a_shadow_over_the_title_bar_of_a_lower_window,
    ),
    ("drags_do_not_go_between_an_input_method_and_its_menu", drags_do_not_go_between_an_input_method_and_its_menu),
    ("finger_scrolls_to_the_side", finger_scrolls_to_the_side),
    ("mouse_beside_a_finger_that_scrolls", mouse_beside_a_finger_that_scrolls),
    ("finger_that_scrolls_uses_a_menu_left_of_its_window", finger_that_scrolls_uses_a_menu_left_of_its_window),
    ("finger_that_scrolls_taps_twice", finger_that_scrolls_taps_twice),
    ("finger_that_scrolls_taps_and_goes_on", finger_that_scrolls_taps_and_goes_on),
    ("finger_that_scrolls_taps_a_window_that_goes", finger_that_scrolls_taps_a_window_that_goes),
    ("finger_scrolls_right_after_an_ordinary_tap", finger_scrolls_right_after_an_ordinary_tap),
    ("finger_sees_which_key_is_on", finger_sees_which_key_is_on),
    ("finger_reaches_the_keys_on_all_widths", finger_reaches_the_keys_on_all_widths),
    ("finger_keys_are_above_windows_and_below_the_list", finger_keys_are_above_windows_and_below_the_list),
    ("large_window_that_is_active_again_comes_to_rest", large_window_that_is_active_again_comes_to_rest),
    ("title_bar_stays_on_the_screen", title_bar_stays_on_the_screen),
    ("restore_ends_filling", restore_ends_filling),
    ("program_that_does_not_close_can_be_ended", program_that_does_not_close_can_be_ended),
    ("program_that_closes_in_time_is_not_in_question", program_that_closes_in_time_is_not_in_question),
    ("program_of_somebody_else_is_not_in_question", program_of_somebody_else_is_not_in_question),
    ("question_leaves_the_programs_own_dialog_alone", question_leaves_the_programs_own_dialog_alone),
    ("question_is_in_reach_on_small_screens", question_is_in_reach_on_small_screens),
    ("question_is_not_answered_by_a_tap_that_was_under_way", question_is_not_answered_by_a_tap_that_was_under_way),
    ("demo_is_closed_by_its_entry", demo_is_closed_by_its_entry),
    ("tab_of_the_activated_window_comes_into_sight", tab_of_the_activated_window_comes_into_sight),
    ("minimized_windows_leave_room_for_the_demos", minimized_windows_leave_room_for_the_demos),
    ("marked_demo_is_in_sight", marked_demo_is_in_sight),
    ("window_dragged_while_moved_up_stays_where_it_is_let_go", window_dragged_while_moved_up_stays_where_it_is_let_go),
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
