//! Tests of the logic of `ShellSurfaceItem`, without a screen, a compositor or a client: the
//! toplevels are made up, window events are sent to a window on Slint's testing backend, and what
//! the item calls in `WaylandCompositor` is compared with what it should.
//!
//! `cargo test -p minimal --test shell_surface_item` runs all of them, with `-- <part of a name>`
//! only those whose name contains the argument.
//!
//! Time is that of the testing backend. It stands still unless a test lets it go on.
//!
//! Slint follows a release, and the wheel, with a move to where the pointer is anyway. The item
//! passes that on like any other, which is why such a move is among what the tests expect.

#[path = "shell_surface_item/random_input.rs"]
mod random_input;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use i_slint_backend_testing::mock_elapsed_time;
use i_slint_backend_testing::testing_backend::TestingWindow;
use i_slint_core::cursor::MouseCursorInner;
use i_slint_core::input::TouchPhase;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::{BuiltInMouseCursor, ClippedImage, ImageItem};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use i_slint_core::window::WindowInner;
use slint::platform::{Key as KeyName, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Image, LogicalPosition, Model, ModelRc, SharedPixelBuffer, SharedString, VecModel};
use slint_wayland_compositor::ui::{WaylandToplevel, WaylandView};

// Written by the build script, apart from the UI of the example.
include!(concat!(env!("OUT_DIR"), "/shell_surface_item.rs"));

use Call::*;

/// What the item told, in `WaylandCompositor` or with a callback of its own.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    Activate(i32),
    PointerMoved(i32, f32, f32),
    PointerLeft,
    PointerButton(i32, bool),
    PointerScrolled(f32, f32),
    Key(String, bool),
    KeysReleased,
    ItemMoved(i32, f32, f32),
    ItemStacked(i32, i32),
    ResizeDragged(i32, f32, f32),
    /// The callbacks of the item.
    Pressed(i32),
    Dragged(i32, f32, f32),
}

const LEFT: i32 = 272;
const RIGHT: i32 = 273;
const MIDDLE: i32 = 274;
const BACK: i32 = 275;
const FORWARD: i32 = 276;

/// Where the item of the first toplevel is in the window, and that of the second.
const FIRST: (f32, f32) = (100.0, 50.0);
const SECOND: (f32, f32) = (400.0, 50.0);

/// A toplevel of 200 by 100 pixels without popups.
fn toplevel(id: i32) -> WaylandToplevel {
    WaylandToplevel {
        id,
        width: 200.0,
        height: 100.0,
        input_width: 200.0,
        input_height: 100.0,
        views: ModelRc::new(VecModel::from(vec![view(0.0, 0.0, 200.0, 100.0, false)])),
        ..Default::default()
    }
}

fn view(x: f32, y: f32, width: f32, height: f32, popup: bool) -> WaylandView {
    WaylandView { x, y, width, height, popup, ..Default::default() }
}

struct Fixture {
    ui: TestWindow,
    toplevels: Rc<VecModel<WaylandToplevel>>,
    calls: Rc<RefCell<Vec<Call>>>,
}

impl Fixture {
    /// A window that shows the toplevels, after what the items told when they were created.
    fn new(toplevels: Vec<WaylandToplevel>) -> Self {
        let fixture = Self::created(toplevels, |_| ());
        fixture.take();
        fixture
    }

    /// A window that shows the toplevels, with the calls made so far still to be taken.
    fn created(toplevels: Vec<WaylandToplevel>, set_up: impl FnOnce(&TestWindow)) -> Self {
        let ui = TestWindow::new().unwrap();
        // Slint has the modifiers in common for all windows, and a test may have left one down.
        WindowInner::from_pub(ui.window()).release_modifiers_not_held(Default::default());
        let toplevels = Rc::new(VecModel::from(toplevels));
        let calls = Rc::new(RefCell::new(Vec::new()));
        let record = |calls: &Rc<RefCell<Vec<Call>>>| {
            let calls = calls.clone();
            move |call| calls.borrow_mut().push(call)
        };

        let global = ui.global::<WaylandCompositor>();
        let push = record(&calls);
        global.on_activate(move |id| push(Activate(id)));
        let push = record(&calls);
        global.on_pointer_moved(move |id, x, y| push(PointerMoved(id, x, y)));
        let push = record(&calls);
        global.on_pointer_left(move || push(PointerLeft));
        let push = record(&calls);
        global.on_pointer_button(move |button, pressed| push(PointerButton(button, pressed)));
        let push = record(&calls);
        global.on_pointer_scrolled(move |x, y| push(PointerScrolled(x, y)));
        let push = record(&calls);
        global.on_key(move |text, pressed| push(Key(text.into(), pressed)));
        let push = record(&calls);
        global.on_keys_released(move || push(KeysReleased));
        let push = record(&calls);
        global.on_item_moved(move |id, x, y| push(ItemMoved(id, x, y)));
        let push = record(&calls);
        global.on_item_stacked(move |id, z| push(ItemStacked(id, z)));
        let push = record(&calls);
        global.on_resize_dragged(move |id, x, y| push(ResizeDragged(id, x, y)));
        let push = record(&calls);
        ui.on_pressed(move |id| push(Pressed(id)));
        let push = record(&calls);
        ui.on_dragged(move |id, x, y| push(Dragged(id, x, y)));

        set_up(&ui);
        global.set_toplevels(ModelRc::from(toplevels.clone()));
        ui.show().unwrap();
        // Focus is only taken by, and keys only go to, a window that is active.
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        let fixture = Self { ui, toplevels, calls };
        fixture.settle();
        fixture
    }

    /// Has Slint create items and run `changed` callbacks, without time going by.
    fn settle(&self) {
        // One callback can change what another one waits for.
        for _ in 0..3 {
            mock_elapsed_time(Duration::ZERO);
        }
    }

    /// What was called since the last time.
    fn take(&self) -> Vec<Call> {
        self.settle();
        self.calls.take()
    }

    /// Changes a toplevel the way the compositor does: its row is replaced, the item stays.
    fn change(&self, row: usize, change: impl FnOnce(&mut WaylandToplevel)) {
        let mut toplevel = self.toplevels.row_data(row).unwrap();
        change(&mut toplevel);
        self.toplevels.set_row_data(row, toplevel);
        self.settle();
    }

    fn send(&self, event: WindowEvent) {
        self.ui.window().dispatch_event(event);
    }

    /// Moves the mouse to a position relative to where an item was at first.
    fn move_to(&self, item: (f32, f32), x: f32, y: f32) {
        self.send(WindowEvent::PointerMoved { position: LogicalPosition::new(item.0 + x, item.1 + y) });
    }

    fn press(&self, item: (f32, f32), x: f32, y: f32, button: PointerEventButton) {
        self.send(WindowEvent::PointerPressed { position: LogicalPosition::new(item.0 + x, item.1 + y), button });
    }

    fn release(&self, item: (f32, f32), x: f32, y: f32, button: PointerEventButton) {
        self.send(WindowEvent::PointerReleased { position: LogicalPosition::new(item.0 + x, item.1 + y), button });
    }

    fn key(&self, text: &str, pressed: bool) {
        let text = text.into();
        self.send(if pressed { WindowEvent::KeyPressed { text } } else { WindowEvent::KeyReleased { text } });
    }

    /// What a finger does, at a position relative to where an item was at first.
    fn touch(&self, finger: i32, phase: TouchPhase, item: (f32, f32), x: f32, y: f32) {
        self.send(WindowEvent::internal(InternalEvent::Touch {
            id: finger,
            position: LogicalPoint::new(item.0 + x, item.1 + y),
            phase,
            event_time: None,
            history: Default::default(),
        }));
    }
}

/// An image that is told from others by its width in pixels.
fn picture(width: u32) -> Image {
    Image::from_rgba8(SharedPixelBuffer::new(width, 1))
}

/// Where the picture with this width in pixels is drawn in the window, and in what size. None if it is
/// not.
fn drawn(fixture: &Fixture, width: u32) -> Option<(f32, f32, f32, f32)> {
    fn find(item: &ItemRc, width: u32) -> Option<(f32, f32, f32, f32)> {
        let source = item.downcast::<ImageItem>().map(|image| image.as_pin_ref().source());
        let source = source.or_else(|| item.downcast::<ClippedImage>().map(|image| image.as_pin_ref().source()));
        if source.is_some_and(|source| source.size().width == width) {
            let geometry = item.geometry();
            let origin = item.map_to_window(geometry.origin);
            return Some((origin.x, origin.y, geometry.width(), geometry.height()));
        }
        std::iter::successors(item.first_child(), ItemRc::next_sibling).find_map(|child| find(&child, width))
    }
    fixture.settle();
    find(&ItemRc::new_root(WindowInner::from_pub(fixture.ui.window()).component()), width)
}

/// After a tap the pointer leaves by itself, once no other tap can make a double click of it.
fn leaves_after_a_while(fixture: &Fixture) {
    mock_elapsed_time(Duration::from_millis(499));
    assert_eq!(fixture.take(), [], "too early");
    mock_elapsed_time(Duration::from_millis(1));
    assert_eq!(fixture.take(), [PointerLeft]);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), [], "left twice");
}

/// What a press of a button makes the item tell.
fn press_calls(id: i32, x: f32, y: f32, button: i32) -> Vec<Call> {
    vec![Activate(id), Pressed(id), PointerMoved(id, x, y), PointerButton(button, true)]
}

fn click_and_motion() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.move_to(FIRST, 30.0, 40.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 30.0, 40.0)]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), press_calls(1, 30.0, 40.0, LEFT));
    // Outside of the item, too, while the button is down.
    fixture.move_to(FIRST, -7.0, 45.0);
    assert_eq!(fixture.take(), [PointerMoved(1, -7.0, 45.0)]);
    fixture.move_to(FIRST, 35.0, 45.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 35.0, 45.0)]);
    fixture.release(FIRST, 35.0, 45.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), PointerMoved(1, 35.0, 45.0)]);

    fixture.move_to(SECOND, 5.0, 6.0);
    // No PointerLeft, which would come last and take the pointer from the second one.
    assert_eq!(fixture.take(), [PointerMoved(2, 5.0, 6.0)]);
    // Where there is no item.
    fixture.move_to(SECOND, 5.0, 300.0);
    assert_eq!(fixture.take(), [PointerLeft]);
}

fn other_buttons() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    for (button, code) in [
        (PointerEventButton::Right, RIGHT),
        (PointerEventButton::Middle, MIDDLE),
        (PointerEventButton::Back, BACK),
        (PointerEventButton::Forward, FORWARD),
    ] {
        fixture.move_to(FIRST, 1.0, 2.0);
        fixture.take();
        fixture.press(FIRST, 1.0, 2.0, button);
        assert_eq!(fixture.take(), press_calls(1, 1.0, 2.0, code));
        fixture.release(FIRST, 1.0, 2.0, button);
        assert_eq!(fixture.take(), [PointerButton(code, false), PointerMoved(1, 1.0, 2.0)]);
    }
}

/// Positions stay relative to the window when a popup reaches out of it.
fn positions_with_a_popup() {
    let mut with_popup = toplevel(1);
    with_popup.views =
        ModelRc::new(VecModel::from(vec![view(0.0, 0.0, 200.0, 100.0, false), view(-20.0, -10.0, 50.0, 50.0, true)]));
    (with_popup.input_x, with_popup.input_y) = (-20.0, -10.0);
    (with_popup.input_width, with_popup.input_height) = (220.0, 110.0);
    let fixture = Fixture::new(vec![with_popup]);
    fixture.move_to(FIRST, -15.0, -5.0);
    assert_eq!(fixture.take(), [PointerMoved(1, -15.0, -5.0)]);
    fixture.move_to(FIRST, 30.0, 40.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 30.0, 40.0)]);
}

fn wheel() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.move_to(FIRST, 30.0, 40.0);
    fixture.take();
    let position = LogicalPosition::new(FIRST.0 + 30.0, FIRST.1 + 40.0);
    fixture.send(WindowEvent::PointerScrolled { position, delta_x: 3.0, delta_y: -60.0 });
    assert_eq!(fixture.take(), [PointerScrolled(3.0, -60.0), PointerMoved(1, 30.0, 40.0)]);
}

fn keys() {
    let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_focus_on_create(true));
    assert!(fixture.take().contains(&Activate(1)));
    fixture.key("a", true);
    assert_eq!(fixture.take(), [Key("a".into(), true)]);
    // Clients repeat keys on their own.
    fixture.send(WindowEvent::KeyPressRepeated { text: "a".into() });
    assert_eq!(fixture.take(), []);
    fixture.key("a", false);
    assert_eq!(fixture.take(), [Key("a".into(), false)]);
}

fn focus() {
    let fixture = Fixture::created(vec![toplevel(1)], |_| ());
    assert!(!fixture.take().contains(&Activate(1)), "activated without focus-on-create");
    fixture.key("a", true);
    fixture.key("a", false);
    assert_eq!(fixture.take(), [], "keys without the focus");

    // A click takes it.
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.take();
    fixture.key("b", true);
    assert_eq!(fixture.take(), [Key("b".into(), true)]);

    fixture.ui.invoke_focus_elsewhere();
    assert_eq!(fixture.take(), [KeysReleased]);
    fixture.key("b", false);
    assert_eq!(fixture.take(), []);

    // So does being activated by something else, which the item does not tell again.
    fixture.change(0, |toplevel| toplevel.activated = true);
    assert_eq!(fixture.take(), []);
    fixture.key("c", true);
    assert_eq!(fixture.take(), [Key("c".into(), true)]);
}

/// An input method leaves the focus with the window it types into.
fn focus_and_input_methods() {
    let mut keyboard = toplevel(2);
    keyboard.input_method = true;
    let fixture = Fixture::new(vec![toplevel(1), keyboard]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.take();
    fixture.press(SECOND, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(SECOND, 30.0, 40.0, PointerEventButton::Left);
    let calls = fixture.take();
    assert!(calls.contains(&PointerButton(LEFT, true)) && !calls.contains(&KeysReleased), "{calls:?}");
    fixture.key("a", true);
    assert_eq!(fixture.take(), [Key("a".into(), true)]);
}

/// The modifiers by the names of their left and their right key. Slint has one name for both Alt
/// keys.
fn modifiers() -> [(SharedString, SharedString); 4] {
    [
        (KeyName::Control.into(), KeyName::ControlR.into()),
        (KeyName::Shift.into(), KeyName::ShiftR.into()),
        (KeyName::Alt.into(), KeyName::Alt.into()),
        (KeyName::Meta.into(), KeyName::MetaR.into()),
    ]
}

/// Two toplevels, the first of which has the keyboard, and the mouse over the second.
fn first_has_the_keyboard() -> Fixture {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.move_to(SECOND, 5.0, 6.0);
    fixture.take();
    fixture
}

/// What a press on the second toplevel tells when it takes the keyboard from the first, with these
/// keys held.
fn press_with_modifiers(held: &[&str]) -> Vec<Call> {
    let mut calls = vec![KeysReleased, Activate(2)];
    calls.extend(held.iter().map(|key| Key(key.to_string(), true)));
    calls.extend([Pressed(2), PointerMoved(2, 5.0, 6.0), PointerButton(LEFT, true)]);
    calls
}

/// A click moves the keyboard while a modifier is held: the client learns about it before the
/// button, once, and about its release, whichever of the two keys it is.
fn modifiers_go_along_with_the_focus() {
    for (left, right) in modifiers() {
        for held in [&left, &right] {
            let fixture = first_has_the_keyboard();
            fixture.key(held, true);
            assert_eq!(fixture.take(), [Key(held.to_string(), true)]);
            fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
            assert_eq!(fixture.take(), press_with_modifiers(&[&left]));
            fixture.move_to(SECOND, 50.0, 60.0);
            assert_eq!(fixture.take(), [PointerMoved(2, 50.0, 60.0)]);
            fixture.release(SECOND, 50.0, 60.0, PointerEventButton::Left);
            assert_eq!(fixture.take(), [PointerButton(LEFT, false), PointerMoved(2, 50.0, 60.0)]);

            fixture.key(held, false);
            let calls = fixture.take();
            let released = calls.iter().filter(|call| **call == Key(left.to_string(), false)).count();
            assert_eq!(released, 1, "{calls:?}");
            assert!(!calls.iter().any(|call| matches!(call, Key(_, true))), "{calls:?}");
            // From here on it is a key like any other.
            fixture.key(held, true);
            fixture.key(held, false);
            assert_eq!(fixture.take(), [Key(held.to_string(), true), Key(held.to_string(), false)]);
        }
    }
}

/// The modifier went up before the click, or while the button is down.
fn modifiers_are_not_pressed_again() {
    let control: SharedString = KeyName::Control.into();
    let fixture = first_has_the_keyboard();
    fixture.key(&control, true);
    fixture.key(&control, false);
    fixture.take();
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), press_with_modifiers(&[]));

    let fixture = first_has_the_keyboard();
    fixture.key(&control, true);
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.take();
    fixture.key(&control, false);
    assert_eq!(fixture.take(), [Key(control.to_string(), false)]);
    fixture.move_to(SECOND, 50.0, 60.0);
    fixture.release(SECOND, 50.0, 60.0, PointerEventButton::Left);
    let calls = fixture.take();
    assert!(!calls.iter().any(|call| matches!(call, Key(..))), "{calls:?}");
}

/// Both keys of a modifier are held: it stays down until the last one goes up.
fn both_keys_of_a_modifier() {
    let (left, right): (SharedString, SharedString) = (KeyName::Control.into(), KeyName::ControlR.into());
    for (first, last) in [(&left, &right), (&right, &left)] {
        let fixture = first_has_the_keyboard();
        fixture.key(&left, true);
        fixture.key(&right, true);
        fixture.take();
        fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
        assert_eq!(fixture.take(), press_with_modifiers(&[&left]));
        fixture.key(first, false);
        assert!(!fixture.take().contains(&Key(left.to_string(), false)), "released with the first");
        fixture.key(last, false);
        assert!(fixture.take().contains(&Key(left.to_string(), false)), "not released with the last");
    }
}

/// Slint learned that a modifier is up without a release of the key, as it happens with winit: the
/// next event of any kind tells the client.
fn modifiers_that_go_without_a_release() {
    let shift: SharedString = KeyName::Shift.into();
    let released = Key(shift.to_string(), false);
    let click_with_shift = || {
        let fixture = first_has_the_keyboard();
        fixture.key(&shift, true);
        fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
        fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Left);
        fixture.take();
        WindowInner::from_pub(fixture.ui.window()).release_modifiers_not_held(Default::default());
        fixture
    };
    let fixture = click_with_shift();
    // Also over the window that does not have the keyboard.
    fixture.move_to(FIRST, 1.0, 2.0);
    assert_eq!(fixture.take()[0], released);

    let fixture = click_with_shift();
    fixture.key("a", true);
    assert_eq!(fixture.take(), [released.clone(), Key("a".into(), true)]);

    let fixture = click_with_shift();
    let position = LogicalPosition::new(SECOND.0 + 5.0, SECOND.1 + 6.0);
    fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 });
    assert_eq!(fixture.take()[..2], [released, PointerScrolled(0.0, 60.0)]);
}

/// The focus moves on while the modifier is held: to the next window with it, elsewhere without.
fn modifiers_and_the_next_focus() {
    let (control, shift): (SharedString, SharedString) = (KeyName::Control.into(), KeyName::Shift.into());
    let fixture = first_has_the_keyboard();
    fixture.key(&control, true);
    fixture.key(&shift, true);
    fixture.take();
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), press_with_modifiers(&[&control, &shift]));
    fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.key(&shift, false);
    fixture.take();

    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    let calls = fixture.take();
    let keys: Vec<&Call> = calls.iter().filter(|call| matches!(call, Key(..) | KeysReleased)).collect();
    assert_eq!(keys, [&KeysReleased, &Key(control.to_string(), true)]);

    fixture.ui.invoke_focus_elsewhere();
    assert_eq!(fixture.take(), [KeysReleased]);
    fixture.key(&control, false);
    fixture.move_to(FIRST, 31.0, 40.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 31.0, 40.0)]);
}

/// The keyboard goes from the first toplevel to the second without a click: because the first closes, or
/// because the second is activated.
fn keyboard_moves_on(fixture: &Fixture, closed: bool) {
    // What went to the first one.
    fixture.take();
    if closed {
        fixture.toplevels.remove(0);
        fixture.settle();
    } else {
        fixture.change(0, |toplevel| toplevel.activated = false);
    }
    fixture.change(if closed { 0 } else { 1 }, |toplevel| toplevel.activated = true);
    let calls = fixture.take();
    assert!(!calls.iter().any(|call| matches!(call, Key(..))), "{calls:?}");
}

/// The keyboard comes to a window without a click while a modifier is held: the next key comes after it,
/// and so does the next button. It is told once, and goes up once, whichever of the two keys it is.
fn modifiers_go_along_without_a_click() {
    for (left, right) in modifiers() {
        for (held, closed) in [(&left, false), (&left, true), (&right, false), (&right, true)] {
            let context = format!("{held:?}, closed: {closed}");
            let released = |calls: Vec<Call>| {
                let count = calls.iter().filter(|call| **call == Key(left.to_string(), false)).count();
                assert_eq!(count, 1, "{context}: {calls:?}");
                assert!(!calls.iter().any(|call| matches!(call, Key(_, true))), "{context}: {calls:?}");
            };
            let told = Key(left.to_string(), true);

            let fixture = first_has_the_keyboard();
            fixture.key(held, true);
            keyboard_moves_on(&fixture, closed);
            fixture.key("w", true);
            fixture.key("w", false);
            let w = [Key("w".into(), true), Key("w".into(), false)];
            assert_eq!(fixture.take(), [told.clone(), w[0].clone(), w[1].clone()], "{context}");
            fixture.key("w", true);
            fixture.key("w", false);
            assert_eq!(fixture.take(), w, "{context}");
            fixture.key(held, false);
            released(fixture.take());
            fixture.key("w", true);
            assert_eq!(fixture.take(), w[..1], "{context}");

            // The item of the second toplevel has the focus before the click, which moves nothing.
            let fixture = first_has_the_keyboard();
            fixture.key(held, true);
            keyboard_moves_on(&fixture, closed);
            let position = if closed { FIRST } else { SECOND };
            fixture.press(position, 5.0, 6.0, PointerEventButton::Left);
            let mut calls = press_calls(2, 5.0, 6.0, LEFT);
            calls.insert(1, told);
            assert_eq!(fixture.take(), calls, "{context}");
            fixture.key(held, false);
            released(fixture.take());
        }
    }
}

/// A key that is held while the keyboard moves on is not for the next window, however often Slint
/// repeats it there: only once it was let go and pressed again.
fn held_key_does_not_go_along() {
    let control: SharedString = KeyName::Control.into();
    for closed in [false, true] {
        let fixture = first_has_the_keyboard();
        fixture.key(&control, true);
        fixture.key("w", true);
        keyboard_moves_on(&fixture, closed);
        for _ in 0..3 {
            fixture.send(WindowEvent::KeyPressRepeated { text: "w".into() });
        }
        assert_eq!(fixture.take(), [], "closed: {closed}");
        fixture.key("w", false);
        fixture.take();
        fixture.key("w", true);
        assert_eq!(fixture.take(), [Key(control.to_string(), true), Key("w".into(), true)], "closed: {closed}");
    }
}

/// Modifiers that are held when the keyboard moves on and one that goes down afterwards: each is told
/// once, and nothing about those that went up before the next key.
fn more_modifiers_without_a_click() {
    let (control, shift): (SharedString, SharedString) = (KeyName::Control.into(), KeyName::Shift.into());
    let key = |name: &str, pressed| Key(name.to_string(), pressed);
    let fixture = first_has_the_keyboard();
    fixture.key(&control, true);
    keyboard_moves_on(&fixture, true);
    fixture.key(&shift, true);
    fixture.key("W", true);
    assert_eq!(fixture.take(), [key(&control, true), key(&shift, true), key("W", true)]);

    let fixture = first_has_the_keyboard();
    fixture.key(&control, true);
    keyboard_moves_on(&fixture, true);
    fixture.key(&control, false);
    fixture.take();
    fixture.key("w", true);
    assert_eq!(fixture.take(), [key("w", true)]);

    // Of two keys of one modifier, one goes up again: the other still holds it.
    let right: SharedString = KeyName::ControlR.into();
    let fixture = first_has_the_keyboard();
    fixture.key(&control, true);
    keyboard_moves_on(&fixture, true);
    fixture.key(&right, true);
    fixture.key(&right, false);
    fixture.take();
    fixture.key("w", true);
    assert_eq!(fixture.take(), [key(&control, true), key("w", true)]);
}

/// Ctrl with the wheel zooms: a window that got the keyboard without a click is told about the
/// modifiers that are held before it is scrolled, once, and about their release.
fn modifiers_go_along_with_the_wheel() {
    let position = LogicalPosition::new(SECOND.0 + 5.0, SECOND.1 + 6.0);
    let notch = WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 };
    let scrolled = [PointerScrolled(0.0, 60.0), PointerMoved(2, 5.0, 6.0)];
    for (left, right) in modifiers() {
        for held in [&left, &right] {
            let fixture = first_has_the_keyboard();
            fixture.key(held, true);
            keyboard_moves_on(&fixture, false);
            fixture.send(notch.clone());
            let mut calls = vec![Key(left.to_string(), true)];
            calls.extend(scrolled.clone());
            assert_eq!(fixture.take(), calls, "{held:?}");
            fixture.send(notch.clone());
            assert_eq!(fixture.take(), scrolled, "{held:?}");
            fixture.key(held, false);
            let calls = fixture.take();
            let released = calls.iter().filter(|call| **call == Key(left.to_string(), false)).count();
            assert_eq!(released, 1, "{held:?}: {calls:?}");
            assert!(!calls.iter().any(|call| matches!(call, Key(_, true))), "{held:?}: {calls:?}");
            fixture.send(notch.clone());
            assert_eq!(fixture.take(), scrolled, "{held:?}");
        }
    }
}

/// The wheel over a window that does not have the keyboard presses nothing, for that one or for the
/// one that has it.
fn wheel_without_the_keyboard_presses_nothing() {
    let control: SharedString = KeyName::Control.into();
    let position = LogicalPosition::new(SECOND.0 + 5.0, SECOND.1 + 6.0);
    let notch = WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 };
    let scrolled = [PointerScrolled(0.0, 60.0), PointerMoved(2, 5.0, 6.0)];
    let fixture = first_has_the_keyboard();
    fixture.key(&control, true);
    fixture.take();
    fixture.send(notch.clone());
    assert_eq!(fixture.take(), scrolled);

    // Nor after the keyboard has left all of them.
    fixture.ui.invoke_focus_elsewhere();
    fixture.take();
    fixture.send(notch);
    assert_eq!(fixture.take(), scrolled);
}

/// The only window is minimized and restored while a modifier is held. Its item has the focus all
/// along, but the compositor released the keys when it took the keyboard away from the client.
fn modifiers_go_along_after_minimizing() {
    let control: SharedString = KeyName::Control.into();
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.change(0, |toplevel| toplevel.activated = true);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.key(&control, true);
    fixture.change(0, |toplevel| (toplevel.minimized, toplevel.activated) = (true, false));
    fixture.change(0, |toplevel| (toplevel.minimized, toplevel.activated) = (false, true));
    fixture.take();
    fixture.key("w", true);
    assert_eq!(fixture.take(), [Key(control.to_string(), true), Key("w".into(), true)]);
    fixture.key(&control, false);
    assert_eq!(fixture.take(), [Key(control.to_string(), false)]);
}

/// The window of an input method gets no modifiers when it is activated, clicked or typed at, nor does
/// the one that keeps the keyboard get them again.
fn modifiers_and_input_methods() {
    let control: SharedString = KeyName::Control.into();
    let mut keyboard = toplevel(2);
    keyboard.input_method = true;
    let fixture = Fixture::new(vec![toplevel(1), keyboard]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.key(&control, true);
    fixture.move_to(SECOND, 5.0, 6.0);
    fixture.take();
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), press_calls(2, 5.0, 6.0, LEFT));
    fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.take();
    fixture.key("w", true);
    assert_eq!(fixture.take(), [Key("w".into(), true)]);

    // Nobody has the keyboard once the first is gone.
    fixture.toplevels.remove(0);
    fixture.take();
    fixture.key("x", true);
    fixture.press(FIRST, 5.0, 6.0, PointerEventButton::Left);
    let calls = fixture.take();
    assert!(!calls.iter().any(|call| matches!(call, Key(..))), "{calls:?}");
}

/// Nothing is told about modifiers where the focus stays: in the window that has it, and with a
/// click on an input method.
fn modifiers_where_the_focus_stays() {
    let control: SharedString = KeyName::Control.into();
    let mut keyboard = toplevel(2);
    keyboard.input_method = true;
    let fixture = Fixture::new(vec![toplevel(1), keyboard]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.key(&control, true);
    fixture.take();
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), press_calls(1, 30.0, 40.0, LEFT));
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.move_to(SECOND, 5.0, 6.0);
    fixture.take();
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), press_calls(2, 5.0, 6.0, LEFT));
    fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.take();
    fixture.key(&control, false);
    assert_eq!(fixture.take(), [Key(control.to_string(), false)]);
}

fn position_and_stacking() {
    let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_stacking(4));
    let calls = fixture.take();
    assert!(calls.contains(&ItemStacked(1, 4)), "{calls:?}");
    let last = calls.iter().rfind(|call| matches!(call, ItemMoved(..)));
    assert_eq!(last, Some(&ItemMoved(1, FIRST.0, FIRST.1)), "{calls:?}");

    // The position is that in the window, whatever it is that moves.
    fixture.ui.set_desk_x(25.0);
    assert_eq!(fixture.take(), [ItemMoved(1, FIRST.0 + 25.0, FIRST.1)]);

    fixture.ui.set_stacking(7);
    assert_eq!(fixture.take(), [ItemStacked(1, 7)]);
    // This tells nothing.
    fixture.ui.set_stacking(-1);
    assert_eq!(fixture.take(), []);
}

/// The client asked for the window to be moved: the item follows the pointer.
fn moving() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| toplevel.moving = true);
    fixture.take();
    fixture.move_to(FIRST, 42.0, 35.0);
    let calls = fixture.take();
    assert_eq!(calls[0], Dragged(1, 12.0, -5.0));
    assert_eq!(calls.last(), Some(&ItemMoved(1, FIRST.0 + 12.0, FIRST.1 - 5.0)));
    assert!(!calls.iter().any(|call| matches!(call, PointerMoved(..))), "{calls:?}");
    // From where the item is by now.
    fixture.move_to(FIRST, 43.0, 35.0);
    let calls = fixture.take();
    assert_eq!(calls, [Dragged(1, 1.0, 0.0), ItemMoved(1, FIRST.0 + 13.0, FIRST.1 - 5.0)]);

    fixture.release(FIRST, 43.0, 35.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| toplevel.moving = false);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), Dragged(1, 0.0, 0.0)]);
    fixture.move_to(FIRST, 43.0, 36.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 30.0, 41.0)]);
}

/// Without `move-enabled` the item only tells.
fn moving_is_up_to_the_ui() {
    let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_move_enabled(false));
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| toplevel.moving = true);
    fixture.take();
    fixture.move_to(FIRST, 42.0, 35.0);
    assert_eq!(fixture.take(), [Dragged(1, 12.0, -5.0)]);
}

/// The client asked for the window to be resized by its top left corner.
fn resizing() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 3.0, 4.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 5));
    fixture.take();
    fixture.move_to(FIRST, -7.0, -16.0);
    assert_eq!(fixture.take(), [ResizeDragged(1, -10.0, -20.0)]);

    // The client draws in the new size: the opposite corner stays.
    let grow = |toplevel: &mut WaylandToplevel| {
        (toplevel.width, toplevel.height) = (210.0, 120.0);
        (toplevel.input_width, toplevel.input_height) = (210.0, 120.0);
    };
    fixture.change(0, grow);
    let calls = fixture.take();
    assert!(calls.contains(&Dragged(1, -10.0, 0.0)) && calls.contains(&Dragged(1, 0.0, -20.0)), "{calls:?}");
    let last = calls.iter().rfind(|call| matches!(call, ItemMoved(..)));
    assert_eq!(last, Some(&ItemMoved(1, FIRST.0 - 10.0, FIRST.1 - 20.0)), "{calls:?}");

    // The distance is that from the press, although the item is elsewhere now.
    fixture.move_to(FIRST, -2.0, -6.0);
    assert_eq!(fixture.take(), [ResizeDragged(1, -5.0, -10.0)]);
    fixture.release(FIRST, -2.0, -6.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), ResizeDragged(1, -5.0, -10.0)]);
}

/// Resized by the bottom right corner, the item stays where it is.
fn resizing_away_from_the_origin() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 198.0, 97.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
    fixture.take();
    fixture.move_to(FIRST, 208.0, 117.0);
    assert_eq!(fixture.take(), [ResizeDragged(1, 10.0, 20.0)]);
    fixture.change(0, |toplevel| (toplevel.width, toplevel.height) = (210.0, 120.0));
    assert_eq!(fixture.take(), []);
}

/// The client asks to be resized when the pointer has gone all its way already, and does not move again.
fn resizing_after_the_last_motion() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 150.0, 60.0, PointerEventButton::Left);
    fixture.move_to(FIRST, 160.0, 80.0);
    fixture.take();
    fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
    assert_eq!(fixture.take(), [ResizeDragged(1, 10.0, 20.0)]);
    fixture.release(FIRST, 160.0, 80.0, PointerEventButton::Left);
    // Slint tells where the pointer is once more.
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), ResizeDragged(1, 10.0, 20.0)]);
}

/// The same for a move: the item goes where the pointer is, and counts from there afterwards.
fn moving_after_the_last_motion() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.move_to(FIRST, 42.0, 35.0);
    fixture.take();
    fixture.change(0, |toplevel| toplevel.moving = true);
    // The position is told once for either direction.
    let moved = ItemMoved(1, FIRST.0 + 12.0, FIRST.1 - 5.0);
    assert_eq!(fixture.take(), [Dragged(1, 12.0, -5.0), moved.clone(), moved]);
    fixture.move_to(FIRST, 43.0, 35.0);
    assert_eq!(fixture.take(), [Dragged(1, 1.0, 0.0), ItemMoved(1, FIRST.0 + 13.0, FIRST.1 - 5.0)]);
    fixture.release(FIRST, 43.0, 35.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), Dragged(1, 0.0, 0.0)]);
}

/// Without `move-enabled` the UI is told, which moves what the item is in.
fn moving_after_the_last_motion_is_up_to_the_ui() {
    let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_move_enabled(false));
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.move_to(FIRST, 42.0, 40.0);
    // The UI moves the window by itself, too, before the client asks.
    fixture.ui.set_desk_x(2.0);
    fixture.take();
    fixture.change(0, |toplevel| toplevel.moving = true);
    assert_eq!(fixture.take(), [Dragged(1, 10.0, 0.0)]);
    fixture.ui.set_desk_x(12.0);
    fixture.take();
    fixture.move_to(FIRST, 43.0, 40.0);
    assert_eq!(fixture.take(), [Dragged(1, 1.0, 0.0)]);
}

/// A move or resize that begins has nothing to tell where the pointer is still at the place of the press,
/// where no button is down, and in an item that did not get the press.
fn moves_and_resizes_that_begin_with_nothing_to_tell() {
    let begin = |toplevel: &mut WaylandToplevel, moving: bool| {
        (toplevel.moving, toplevel.resizing, toplevel.resize_edges) = (moving, !moving, if moving { 0 } else { 10 });
    };
    let far = |fixture: &Fixture| {
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.move_to(FIRST, 42.0, 35.0);
    };
    for moving in [true, false] {
        let begins = |what: &str, row, before: &dyn Fn(&Fixture)| {
            let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
            before(&fixture);
            fixture.take();
            fixture.change(row, |toplevel| begin(toplevel, moving));
            assert_eq!(fixture.take(), [], "{what}, moving: {moving}");
        };
        begins("not moved", 0, &|fixture| fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left));
        begins("never pressed", 0, &|fixture| fixture.move_to(FIRST, 42.0, 35.0));
        begins("released", 0, &|fixture| {
            far(fixture);
            fixture.release(FIRST, 42.0, 35.0, PointerEventButton::Left);
        });
        begins("cancelled", 0, &|fixture| {
            far(fixture);
            fixture.send(WindowEvent::PointerExited);
        });
        begins("pressed in the other one", 1, &|fixture| {
            // Where the pointer was in that one before does not count either.
            fixture.move_to(SECOND, 5.0, 6.0);
            far(fixture);
        });
        begins("held back for a second finger", 0, &|fixture| {
            fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
            fixture.touch(0, TouchPhase::Moved, FIRST, 42.0, 35.0);
            fixture.touch(1, TouchPhase::Started, FIRST, 150.0, 60.0);
        });
    }
}

/// Puts one finger on the first toplevel and then another one, which Slint takes for a release.
fn two_fingers(fixture: &Fixture) {
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
    assert_eq!(fixture.take(), press_calls(1, 30.0, 40.0, LEFT));
    fixture.touch(1, TouchPhase::Started, FIRST, 150.0, 60.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 30.0, 40.0)], "the client was told about the second finger");
}

/// The second finger comes and goes: for the client, the first has been down all the time.
fn second_finger_does_not_click() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    two_fingers(&fixture);
    fixture.touch(1, TouchPhase::Ended, FIRST, 150.0, 60.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 30.0, 40.0)]);
    // Nothing is left that would end the press.
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
    fixture.touch(0, TouchPhase::Moved, FIRST, 31.0, 42.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 31.0, 42.0)]);
    fixture.touch(0, TouchPhase::Ended, FIRST, 31.0, 42.0);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), PointerMoved(1, 31.0, 42.0)]);
    leaves_after_a_while(&fixture);
}

/// The first finger is lifted while the second stays: its release comes before the new press.
fn first_finger_is_lifted() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    two_fingers(&fixture);
    fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
    let mut expected = vec![PointerButton(LEFT, false)];
    expected.extend(press_calls(1, 150.0, 60.0, LEFT));
    assert_eq!(fixture.take(), expected);
    fixture.touch(1, TouchPhase::Ended, FIRST, 150.0, 60.0);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), PointerMoved(1, 150.0, 60.0)]);
    leaves_after_a_while(&fixture);
}

/// Both fingers stay: after 500 ms the button is released, outside of the window for that not to
/// be a click.
fn held_press_ends() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    two_fingers(&fixture);
    mock_elapsed_time(Duration::from_millis(499));
    assert_eq!(fixture.take(), [], "too early");
    mock_elapsed_time(Duration::from_millis(1));
    // The left edge is the nearest.
    assert_eq!(fixture.take(), [PointerMoved(1, -10.0, 40.0), PointerButton(LEFT, false), PointerLeft]);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), [], "ended twice");
}

/// The toplevel goes while its press is held: the item of another one releases the button.
fn held_press_of_a_closed_toplevel() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    two_fingers(&fixture);
    fixture.toplevels.remove(0);
    fixture.take();
    mock_elapsed_time(Duration::from_millis(599));
    assert_eq!(fixture.take(), [], "too early");
    mock_elapsed_time(Duration::from_millis(1));
    assert_eq!(fixture.take(), [PointerMoved(1, -10.0, -10.0), PointerButton(LEFT, false), PointerLeft]);
}

/// The first finger moves on to another toplevel while the second is down, and the second lifts:
/// Slint presses again, for the first, in the item of that toplevel. Returns what is told then.
fn finger_moves_to_another_toplevel(fixture: &Fixture, drag: bool) -> Vec<Call> {
    two_fingers(fixture);
    fixture.ui.global::<WaylandCompositor>().set_drag_active(drag);
    fixture.touch(0, TouchPhase::Moved, SECOND, 5.0, 6.0);
    assert_eq!(fixture.take(), [], "moved while there are two fingers");
    fixture.touch(1, TouchPhase::Ended, FIRST, 150.0, 60.0);
    fixture.take()
}

/// During a drag the press of the client goes on in the other toplevel, without a release and a
/// second press.
fn finger_moves_on_during_a_drag() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    assert_eq!(finger_moves_to_another_toplevel(&fixture, true), [PointerMoved(2, 5.0, 6.0)]);
    // Nothing is left that would end the press.
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
    fixture.touch(0, TouchPhase::Ended, SECOND, 5.0, 6.0);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), PointerMoved(2, 5.0, 6.0), PointerLeft]);
}

/// Outside of a drag the press ends without a click, and the other toplevel gets one of its own.
fn finger_moves_on_without_a_drag() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    // The item of the second toplevel knows nothing about the first, hence the position.
    // The first item loses the keyboard focus to it before it is activated.
    let mut expected = vec![PointerMoved(1, -10.0, -10.0), PointerButton(LEFT, false), PointerLeft, KeysReleased];
    expected.extend(press_calls(2, 5.0, 6.0, LEFT));
    assert_eq!(finger_moves_to_another_toplevel(&fixture, false), expected);
}

/// A press on a menu is cancelled: the pointer goes to the corner of the window that is the
/// farthest from the finger, for the release not to choose the entry under it.
fn held_press_on_a_menu_ends() {
    // Where the menu of 60 by 50 pixels is, where the finger is on it, and the corner.
    for (menu, (x, y), (corner_x, corner_y)) in
        [((20.0, 30.0), (30.0, 40.0), (199.0, 99.0)), ((130.0, 40.0), (170.0, 70.0), (0.0, 0.0))]
    {
        let mut with_menu = toplevel(1);
        with_menu.views = ModelRc::new(VecModel::from(vec![
            view(0.0, 0.0, 200.0, 100.0, false),
            view(menu.0, menu.1, 60.0, 50.0, true),
        ]));
        let fixture = Fixture::new(vec![with_menu]);
        fixture.touch(0, TouchPhase::Started, FIRST, x, y);
        assert_eq!(fixture.take(), press_calls(1, x, y, LEFT));
        fixture.touch(1, TouchPhase::Started, FIRST, 100.0, 10.0);
        assert_eq!(fixture.take(), [PointerMoved(1, x, y)]);
        mock_elapsed_time(Duration::from_millis(500));
        assert_eq!(fixture.take(), [PointerMoved(1, corner_x, corner_y), PointerButton(LEFT, false), PointerLeft]);
    }
}

/// A press on a menu that reaches the farthest corner is cancelled: the release is not on the
/// menu, nor on any other popup.
fn held_press_on_a_large_menu_ends() {
    // Where a popup is, and its size.
    type Popup = (f32, f32, f32, f32);
    // The popups, bottom most first, and where the pointer goes.
    let cases: [(&[Popup], (f32, f32)); 5] = [
        (&[(20.0, 20.0, 180.0, 80.0)], (199.0, 0.0)),
        (&[(10.0, 10.0, 250.0, 150.0)], (199.0, 0.0)),
        // A submenu, with the farthest corner on the menu below it.
        (&[(20.0, 20.0, 180.0, 80.0), (10.0, 30.0, 60.0, 50.0)], (199.0, 0.0)),
        // Every corner is covered.
        (&[(0.0, 0.0, 250.0, 150.0)], (-10.0, -10.0)),
        // And the menu reaches out of the window.
        (&[(-20.0, -20.0, 250.0, 150.0)], (-30.0, -30.0)),
    ];
    for (popups, (to_x, to_y)) in cases {
        let mut with_menu = toplevel(1);
        let mut views = vec![view(0.0, 0.0, 200.0, 100.0, false)];
        for &(x, y, width, height) in popups {
            views.push(view(x, y, width, height, true));
            (with_menu.input_x, with_menu.input_y) = (with_menu.input_x.min(x), with_menu.input_y.min(y));
        }
        with_menu.views = ModelRc::new(VecModel::from(views));
        let fixture = Fixture::new(vec![with_menu]);
        fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
        assert_eq!(fixture.take(), press_calls(1, 30.0, 40.0, LEFT));
        fixture.touch(1, TouchPhase::Started, FIRST, 100.0, 40.0);
        assert_eq!(fixture.take(), [PointerMoved(1, 30.0, 40.0)]);
        mock_elapsed_time(Duration::from_millis(500));
        assert_eq!(
            fixture.take(),
            [PointerMoved(1, to_x, to_y), PointerButton(LEFT, false), PointerLeft],
            "{popups:?}"
        );
    }
}

/// Only what was told about buttons.
fn buttons(calls: Vec<Call>) -> Vec<Call> {
    calls.into_iter().filter(|call| matches!(call, PointerButton(..))).collect()
}

/// A window with a menu below it that is wider than the window, and closed by any press. The place
/// beside the window at 230, 50 is within the input area until then.
fn menu_that_closes_with_a_press(others: Vec<WaylandToplevel>) -> Fixture {
    let mut with_menu = toplevel(1);
    let views = Rc::new(VecModel::from(vec![view(0.0, 0.0, 200.0, 100.0, false), view(0.0, 100.0, 250.0, 60.0, true)]));
    with_menu.views = ModelRc::from(views.clone());
    (with_menu.input_width, with_menu.input_height) = (250.0, 160.0);
    let fixture = Fixture::new([vec![with_menu], others].concat());
    let (calls, toplevels) = (fixture.calls.clone(), fixture.toplevels.clone());
    // As the compositor does it: before the callback returns.
    fixture.ui.global::<WaylandCompositor>().on_pointer_button(move |button, pressed| {
        calls.borrow_mut().push(PointerButton(button, pressed));
        if pressed && views.row_count() == 2 {
            views.remove(1);
            let mut toplevel = toplevels.row_data(0).unwrap();
            (toplevel.input_width, toplevel.input_height) = (200.0, 100.0);
            toplevels.set_row_data(0, toplevel);
        }
    });
    fixture
}

/// The place that is pressed goes with the menu, and Slint cancels the press. The button comes up
/// once, wherever the pointer is when it does.
fn press_that_closes_a_menu_is_released_once() {
    // Not moved, to where there is no item, into the window, and to that of another toplevel.
    for to in [None, Some((230.0, 400.0)), Some((30.0, 40.0)), Some((330.0, 40.0))] {
        for (button, code) in [
            (PointerEventButton::Left, LEFT),
            (PointerEventButton::Right, RIGHT),
            (PointerEventButton::Middle, MIDDLE),
            (PointerEventButton::Back, BACK),
            (PointerEventButton::Forward, FORWARD),
        ] {
            let fixture = menu_that_closes_with_a_press(vec![toplevel(2)]);
            fixture.move_to(FIRST, 230.0, 50.0);
            fixture.take();
            fixture.press(FIRST, 230.0, 50.0, button);
            let mut calls = fixture.take();
            if let Some((x, y)) = to {
                fixture.move_to(FIRST, x, y);
            }
            let (x, y) = to.unwrap_or((230.0, 50.0));
            fixture.release(FIRST, x, y, button);
            calls.extend(fixture.take());
            assert_eq!(buttons(calls), [PointerButton(code, true), PointerButton(code, false)], "moved to {to:?}");

            // The next click is one like any other.
            fixture.move_to(FIRST, 30.0, 40.0);
            fixture.press(FIRST, 30.0, 40.0, button);
            fixture.release(FIRST, 30.0, 40.0, button);
            assert_eq!(buttons(fixture.take()), [PointerButton(code, true), PointerButton(code, false)]);
        }
    }
}

/// The same with a finger, and then another one: the release of the first is not held back, as it
/// was told already.
fn second_finger_after_a_cancelled_press() {
    let fixture = menu_that_closes_with_a_press(vec![]);
    // Slint only cancels the press if the item had the pointer before it.
    fixture.move_to(FIRST, 230.0, 50.0);
    fixture.touch(0, TouchPhase::Started, FIRST, 230.0, 50.0);
    assert_eq!(buttons(fixture.take()), [PointerButton(LEFT, true), PointerButton(LEFT, false)]);
    fixture.touch(1, TouchPhase::Started, FIRST, 150.0, 60.0);
    mock_elapsed_time(Duration::from_secs(2));
    // Nor is the pointer moved, as at the end of a press that is held back. It has left already.
    assert_eq!(fixture.take(), []);
}

/// Each of two buttons comes up once: with its own release, or when Slint cancels both.
fn two_buttons() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    let press_both = || {
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Right);
        assert_eq!(buttons(fixture.take()), [PointerButton(LEFT, true), PointerButton(RIGHT, true)]);
    };
    let release = |button| {
        fixture.release(FIRST, 30.0, 40.0, button);
        buttons(fixture.take())
    };
    press_both();
    assert_eq!(release(PointerEventButton::Right), [PointerButton(RIGHT, false)]);
    assert_eq!(release(PointerEventButton::Left), [PointerButton(LEFT, false)]);

    press_both();
    fixture.send(WindowEvent::PointerExited);
    assert_eq!(buttons(fixture.take()), [PointerButton(LEFT, false), PointerButton(RIGHT, false)]);
    assert_eq!(release(PointerEventButton::Right), []);
    assert_eq!(release(PointerEventButton::Left), []);
}

/// The button of a drag comes up when Slint cancels its press, but over nothing it could drop on.
fn cancelled_drag_drops_nothing() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.ui.global::<WaylandCompositor>().set_drag_active(true);
    fixture.take();
    fixture.send(WindowEvent::PointerExited);
    assert_eq!(fixture.take()[..2], [PointerLeft, PointerButton(LEFT, false)]);
}

/// In an item that is shown at half its size, the pointer goes twice as far on the client as in the
/// window, and the item, which moves with its left edge, half as far in the window as the client grows.
fn resize_in_a_scaled_item() {
    // The item is at 50, 25 in the window.
    let item = (50.0, 25.0);
    let resize = |toplevel: &mut WaylandToplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 4);
    let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_zoom(0.5));
    fixture.move_to(item, 2.0, 20.0);
    fixture.press(item, 2.0, 20.0, PointerEventButton::Left);
    fixture.change(0, resize);
    fixture.take();
    for step in 1..=3 {
        fixture.move_to(item, 2.0 - 10.0 * step as f32, 20.0);
        let grown = 20.0 * step as f32;
        assert_eq!(fixture.take(), [ResizeDragged(1, -grown, 0.0)]);
        fixture.change(0, |toplevel| toplevel.width = 200.0 + grown);
        assert_eq!(fixture.take(), [Dragged(1, -20.0, 0.0), ItemMoved(1, 50.0 - grown / 2.0, 25.0)]);
    }

    // The client asks when the pointer has gone all its way already, to be resized or moved.
    for (begin, told) in [
        (&resize as &dyn Fn(&mut WaylandToplevel), ResizeDragged(1, -20.0, 10.0)),
        (&|toplevel| toplevel.moving = true, Dragged(1, -20.0, 10.0)),
    ] {
        let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_zoom(0.5));
        fixture.press(item, 12.0, 20.0, PointerEventButton::Left);
        fixture.move_to(item, 2.0, 25.0);
        fixture.take();
        fixture.change(0, begin);
        assert_eq!(fixture.take()[0], told);
    }
}

/// Where the second item of the first toplevel is, with `twin`.
const TWIN: (f32, f32) = (100.0, 350.0);

/// The pointer goes from one item of a toplevel to another: it has not left the toplevel. The item
/// that has it is the one whose position counts, also once the other is gone.
fn pointer_in_two_items_of_a_toplevel() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.ui.set_twin(true);
    assert_eq!(fixture.take(), [ItemMoved(1, TWIN.0, TWIN.1)]);
    fixture.move_to(FIRST, 30.0, 40.0);
    assert_eq!(fixture.take(), [ItemMoved(1, FIRST.0, FIRST.1), PointerMoved(1, 30.0, 40.0)]);
    fixture.move_to(FIRST, 31.0, 40.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 31.0, 40.0)]);
    // The position of the item with the pointer stays when a drag begins.
    fixture.ui.global::<WaylandCompositor>().set_drag_active(true);
    assert_eq!(fixture.take(), []);
    fixture.ui.global::<WaylandCompositor>().set_drag_active(false);
    fixture.move_to(TWIN, 50.0, 60.0);
    assert_eq!(fixture.take(), [ItemMoved(1, TWIN.0, TWIN.1), PointerMoved(1, 50.0, 60.0)]);
    fixture.ui.set_twin(false);
    fixture.take();
    fixture.move_to(FIRST, 30.0, 40.0);
    assert_eq!(fixture.take(), [ItemMoved(1, FIRST.0, FIRST.1), PointerMoved(1, 30.0, 40.0)]);
}

/// The other items of a toplevel do not take the keyboard from the one that was clicked, and keys
/// still arrive when they are gone.
fn keyboard_in_two_items_of_a_toplevel() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.ui.set_twin(true);
    fixture.move_to(FIRST, 30.0, 40.0);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| toplevel.activated = true);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    assert!(!fixture.take().contains(&KeysReleased), "the other item took the keyboard");
    fixture.ui.set_twin(false);
    fixture.take();
    fixture.key("a", true);
    assert_eq!(fixture.take(), [Key("a".into(), true)]);
    // The compositor activates another toplevel, and this one again: one item takes the keyboard, the
    // one that has been there for longer.
    fixture.ui.set_twin(true);
    fixture.change(0, |toplevel| toplevel.activated = false);
    fixture.ui.invoke_focus_elsewhere();
    fixture.take();
    fixture.change(0, |toplevel| toplevel.activated = true);
    assert_eq!(fixture.take(), []);
    fixture.ui.set_twin(false);
    fixture.take();
    fixture.key("b", true);
    assert_eq!(fixture.take(), [Key("b".into(), true)]);
}

/// A Flickable takes a finger that has pressed the client: it pans, and that is no click for the
/// client, which gets the release across the nearest edge of its window.
fn panning_is_no_click() {
    let fixture = Fixture::new(vec![]);
    let listed = Rc::new(VecModel::from(vec![toplevel(1)]));
    fixture.ui.set_in_a_list(ModelRc::from(listed.clone()));
    fixture.settle();
    listed.set_row_data(0, WaylandToplevel { activated: true, ..toplevel(1) });
    fixture.settle();
    for _ in 0..10 {
        mock_elapsed_time(Duration::from_millis(100));
    }
    // It has scrolled to the window, which is at the top of the list now.
    let scrolled = fixture.ui.get_scrolled();
    let item = (0.0, 400.0);
    fixture.take();
    fixture.touch(0, TouchPhase::Started, item, 30.0, 40.0);
    // The Flickable holds a press back for 100 ms.
    mock_elapsed_time(Duration::from_millis(150));
    assert_eq!(fixture.take(), [Activate(1), PointerMoved(1, 30.0, 40.0), PointerButton(LEFT, true)]);
    fixture.touch(0, TouchPhase::Moved, item, 30.0, 20.0);
    let calls = fixture.take();
    assert_eq!(calls[..2], [PointerMoved(1, -10.0, 40.0), PointerButton(LEFT, false)], "{calls:?}");
    assert!(calls.contains(&PointerLeft), "{calls:?}");
    assert_ne!(fixture.ui.get_scrolled(), scrolled, "not panned");
}

/// The first of two buttons goes up, and Slint stops following the pointer: the other one is released
/// when the pointer leaves the window for a place without one, as its own release comes nowhere.
fn second_button_goes_up_elsewhere() {
    let press_both = || {
        let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
        fixture.move_to(FIRST, 30.0, 40.0);
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Right);
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.take();
        fixture
    };
    // To where there is no item.
    let fixture = press_both();
    fixture.move_to(FIRST, 30.0, 300.0);
    assert_eq!(fixture.take(), [PointerButton(RIGHT, false), PointerLeft]);
    fixture.release(FIRST, 30.0, 300.0, PointerEventButton::Right);
    assert_eq!(fixture.take(), []);

    // To another one, which gets the release.
    let fixture = press_both();
    fixture.move_to(SECOND, 5.0, 6.0);
    assert_eq!(fixture.take(), [PointerMoved(2, 5.0, 6.0)]);
    fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Right);
    assert_eq!(buttons(fixture.take()), [PointerButton(RIGHT, false)]);

    // Over another one to where there is none.
    let fixture = press_both();
    fixture.move_to(SECOND, 5.0, 6.0);
    fixture.take();
    fixture.move_to(SECOND, 5.0, 300.0);
    assert_eq!(fixture.take(), [PointerButton(RIGHT, false), PointerLeft]);

    // The first one went down where there is none.
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 30.0, 300.0, PointerEventButton::Left);
    fixture.move_to(FIRST, 30.0, 40.0);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Right);
    fixture.move_to(FIRST, 30.0, 300.0);
    assert_eq!(buttons(fixture.take()), [PointerButton(RIGHT, true)]);
    fixture.release(FIRST, 30.0, 300.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 300.0, PointerEventButton::Right);
    assert_eq!(fixture.take(), [PointerButton(RIGHT, false), PointerLeft]);

    // What is dragged is not dropped.
    let fixture = press_both();
    fixture.ui.global::<WaylandCompositor>().set_drag_active(true);
    fixture.move_to(FIRST, 30.0, 300.0);
    assert_eq!(fixture.take(), [PointerLeft, PointerButton(RIGHT, false), PointerLeft]);
}

/// The window something is dragged out of closes: the drag goes on, over other windows and where there
/// is none, until the button goes up.
fn drag_from_a_closed_toplevel_goes_on() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.press(SECOND, 30.0, 40.0, PointerEventButton::Left);
    fixture.ui.global::<WaylandCompositor>().set_drag_active(true);
    fixture.toplevels.remove(1);
    fixture.take();
    fixture.move_to(FIRST, 5.0, 6.0);
    fixture.move_to(FIRST, 5.0, 300.0);
    assert_eq!(buttons(fixture.take()), []);
    fixture.move_to(FIRST, 5.0, 6.0);
    fixture.take();
    fixture.release(FIRST, 5.0, 6.0, PointerEventButton::Left);
    assert_eq!(fixture.take()[0], PointerButton(LEFT, false));
}

/// The item with the press goes, as when its window closes or a model that sorts the toplevels moves
/// its row, and the release reaches no item: the next event of the pointer brings it, and no click is
/// lost.
fn press_of_an_item_that_goes() {
    // Another item for the toplevel comes, or none.
    for stays in [false, true] {
        for (button, code) in [(PointerEventButton::Left, LEFT), (PointerEventButton::Right, RIGHT)] {
            let press_goes = || {
                let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
                fixture.press(FIRST, 30.0, 40.0, button);
                let row = fixture.toplevels.remove(0);
                if stays {
                    fixture.toplevels.push(row);
                }
                fixture.take();
                fixture
            };
            // The second toplevel is in the first place by now.
            let click = [press_calls(2, 5.0, 6.0, code), vec![PointerButton(code, false), PointerMoved(2, 5.0, 6.0)]];
            let clicks = |fixture: &Fixture| {
                fixture.press(FIRST, 5.0, 6.0, button);
                fixture.release(FIRST, 5.0, 6.0, button);
            };

            let fixture = press_goes();
            fixture.release(FIRST, 30.0, 300.0, button);
            assert_eq!(fixture.take(), []);
            fixture.move_to(FIRST, 5.0, 6.0);
            assert_eq!(fixture.take(), [PointerButton(code, false), PointerMoved(2, 5.0, 6.0)], "stays: {stays}");
            clicks(&fixture);
            assert_eq!(fixture.take(), click.concat(), "stays: {stays}");

            // A press without a motion before it, as that of a finger.
            let fixture = press_goes();
            fixture.release(FIRST, 30.0, 300.0, button);
            clicks(&fixture);
            let calls = fixture.take();
            assert_eq!(calls[0], PointerButton(code, false), "stays: {stays}");
            assert_eq!(calls[1..], click.concat(), "stays: {stays}");

            // The button is still down when the pointer gets there: it is told to be up once.
            let fixture = press_goes();
            fixture.move_to(FIRST, 5.0, 6.0);
            fixture.release(FIRST, 5.0, 6.0, button);
            assert_eq!(buttons(fixture.take()), [PointerButton(code, false)], "stays: {stays}");
        }
    }
}

/// The same for the item the toplevel gets in the place of the one that is gone: the press was not its
/// own, although it is that of its toplevel.
fn press_of_an_item_that_is_made_anew() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    let row = fixture.toplevels.remove(0);
    fixture.toplevels.push(row);
    fixture.release(FIRST, 30.0, 300.0, PointerEventButton::Left);
    fixture.take();
    fixture.move_to(SECOND, 5.0, 6.0);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), PointerMoved(1, 5.0, 6.0)]);
}

/// Of two buttons one went up, and the item with the presses goes. The other one is released at once: its
/// own release reaches only an item that is under the pointer by then, and there may be none.
fn second_button_of_an_item_that_goes() {
    let press_goes = || {
        let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Right);
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.take();
        fixture.toplevels.remove(0);
        // The item that went had the keyboard as well.
        let gone = [PointerButton(RIGHT, false), PointerLeft, KeysReleased, ItemMoved(2, FIRST.0, FIRST.1)];
        assert_eq!(fixture.take(), gone);
        fixture
    };
    // It is not told again.
    let fixture = press_goes();
    fixture.move_to(FIRST, 5.0, 6.0);
    fixture.release(FIRST, 5.0, 6.0, PointerEventButton::Right);
    assert_eq!(buttons(fixture.take()), []);

    let fixture = press_goes();
    fixture.release(FIRST, 30.0, 300.0, PointerEventButton::Right);
    fixture.press(FIRST, 5.0, 6.0, PointerEventButton::Right);
    fixture.release(FIRST, 5.0, 6.0, PointerEventButton::Right);
    let [up, down] = [false, true].map(|pressed| PointerButton(RIGHT, pressed));
    assert_eq!(buttons(fixture.take()), [down, up]);
}

/// Of two buttons one went up over another window, and that window goes: the other button is released,
/// as its own release reaches no item. That holds as well if another window comes with the same update,
/// and for windows that are scaled or shown twice.
fn window_below_a_button_that_is_adrift_goes() {
    for (another, twin, zoom) in [(false, false, 1.0), (true, false, 1.0), (false, true, 1.0), (false, false, 0.5)] {
        let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
        fixture.ui.set_twin(twin);
        fixture.ui.set_zoom(zoom);
        fixture.settle();
        let [first, second] = [FIRST, SECOND].map(|(x, y)| (x * zoom, y * zoom));
        fixture.press(first, 5.0, 6.0, PointerEventButton::Back);
        fixture.press(first, 5.0, 6.0, PointerEventButton::Left);
        fixture.move_to(second, 5.0, 6.0);
        fixture.release(second, 5.0, 6.0, PointerEventButton::Left);
        assert!(!fixture.take().contains(&PointerButton(BACK, false)));
        fixture.toplevels.remove(1);
        if another {
            fixture.toplevels.push(toplevel(3));
        }
        fixture.release(second, 5.0, 6.0, PointerEventButton::Back);
        fixture.move_to(first, 5.0, 6.0);
        let context = format!("another: {another}, twin: {twin}, zoom: {zoom}");
        assert_eq!(buttons(fixture.take()), [PointerButton(BACK, false)], "{context}");
    }
}

/// A window goes that told of a resize and not of the pointer, which another window has by what was told
/// last: the pointer leaves that.
fn window_that_was_resized_goes_below_the_pointer() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Right);
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
    fixture.move_to(FIRST, 5.0, 6.0);
    fixture.release(FIRST, 5.0, 6.0, PointerEventButton::Left);
    fixture.move_to(SECOND, 5.0, 6.0);
    fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Right);
    fixture.take();
    fixture.toplevels.remove(1);
    fixture.move_to(SECOND, 5.0, 300.0);
    // The item that went had the keyboard as well.
    assert_eq!(fixture.take(), [PointerLeft, KeysReleased]);
}

/// The window with the pointer stays: nothing is told when another one goes, nor when the item is made
/// anew, as by a model that sorts the toplevels. The pointer is not taken from a drag either, whose
/// window goes, before that is over.
fn pointer_stays_when_another_window_goes() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    let told = |fixture: &Fixture| {
        fixture.take().into_iter().filter(|call| !matches!(call, ItemMoved(..))).collect::<Vec<_>>()
    };
    fixture.move_to(FIRST, 5.0, 6.0);
    fixture.take();
    fixture.toplevels.remove(1);
    assert_eq!(told(&fixture), []);
    fixture.toplevels.insert(0, toplevel(3));
    assert_eq!(told(&fixture), []);
    // The same with a button down: its release, over the new item, is still a click.
    fixture.toplevels.remove(0);
    fixture.press(FIRST, 5.0, 6.0, PointerEventButton::Left);
    fixture.take();
    let row = fixture.toplevels.remove(0);
    fixture.toplevels.push(row);
    // The item that went had the keyboard, which the new one does not take.
    assert_eq!(told(&fixture), [KeysReleased]);
    fixture.release(FIRST, 5.0, 6.0, PointerEventButton::Left);
    assert_eq!(told(&fixture)[0], PointerButton(LEFT, false));

    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.ui.global::<WaylandCompositor>().set_drag_active(true);
    fixture.take();
    fixture.toplevels.remove(1);
    // Only the keys of the item that went are told to be up: it had the keyboard.
    assert_eq!(told(&fixture), [KeysReleased]);
    fixture.ui.global::<WaylandCompositor>().set_drag_active(false);
    assert_eq!(told(&fixture), [PointerLeft]);
}

/// The window something is dragged out of closes: no motion drops it, nor does another button. If the
/// button went up where no item is, its next press ends the drag, and that drops nothing either.
fn drag_from_a_closed_toplevel_is_not_dropped() {
    let drag = || {
        let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
        fixture.press(SECOND, 30.0, 40.0, PointerEventButton::Left);
        fixture.ui.global::<WaylandCompositor>().set_drag_active(true);
        fixture.toplevels.remove(1);
        fixture.take();
        fixture.move_to(FIRST, 5.0, 6.0);
        assert_eq!(fixture.take(), [PointerMoved(1, 5.0, 6.0)]);
        fixture
    };
    let fixture = drag();
    fixture.press(FIRST, 5.0, 6.0, PointerEventButton::Right);
    fixture.release(FIRST, 5.0, 6.0, PointerEventButton::Right);
    fixture.move_to(FIRST, 7.0, 8.0);
    assert_eq!(buttons(fixture.take()), [PointerButton(RIGHT, true), PointerButton(RIGHT, false)]);

    let fixture = drag();
    fixture.move_to(FIRST, 5.0, 300.0);
    fixture.release(FIRST, 5.0, 300.0, PointerEventButton::Left);
    fixture.move_to(FIRST, 5.0, 6.0);
    assert_eq!(buttons(fixture.take()), []);
    fixture.press(FIRST, 5.0, 6.0, PointerEventButton::Left);
    let calls = fixture.take();
    assert_eq!(calls[..2], [PointerLeft, PointerButton(LEFT, false)]);
    assert_eq!(calls[2..], press_calls(1, 5.0, 6.0, LEFT));
}

/// A press on something of the UI that is no `ShellSurfaceItem` releases nothing and is not told.
fn press_beside_the_items() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.ui.set_panel(true);
    // On what takes the pointer, and where nothing does.
    for y in [40.0, 300.0] {
        fixture.press(FIRST, 30.0, y, PointerEventButton::Left);
        fixture.move_to(FIRST, 150.0, 40.0);
        fixture.release(FIRST, 150.0, 40.0, PointerEventButton::Left);
        fixture.move_to(FIRST, 151.0, 40.0);
        assert_eq!(buttons(fixture.take()), [], "pressed at {y}");
    }
}

/// Another button goes down while the window is resized: the pointer still counts from the first
/// press.
fn another_button_during_a_resize() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 198.0, 97.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
    fixture.move_to(FIRST, 208.0, 117.0);
    fixture.press(FIRST, 208.0, 117.0, PointerEventButton::Right);
    fixture.take();
    fixture.move_to(FIRST, 209.0, 118.0);
    assert_eq!(fixture.take(), [ResizeDragged(1, 11.0, 21.0)]);
}

/// The same while it is moved: the item keeps the place under the pointer it was taken by.
fn another_button_during_a_move() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| toplevel.moving = true);
    // The pointer is 5 further by the time of the second press, and the item has not followed yet.
    fixture.press(FIRST, 35.0, 40.0, PointerEventButton::Right);
    fixture.take();
    fixture.move_to(FIRST, 42.0, 40.0);
    assert_eq!(fixture.take()[0], Dragged(1, 12.0, 0.0));
}

/// Another window comes under a pointer that rests: the wheel is for that one, from the first notch
/// on.
fn wheel_over_a_window_that_just_came() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.move_to(FIRST, 30.0, 40.0);
    fixture.ui.set_desk_x(-300.0);
    fixture.take();
    let position = LogicalPosition::new(FIRST.0 + 30.0, FIRST.1 + 40.0);
    let notch = || fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 });
    notch();
    assert_eq!(fixture.take(), [PointerMoved(2, 30.0, 40.0), PointerScrolled(0.0, 60.0)]);
    notch();
    assert_eq!(fixture.take(), [PointerScrolled(0.0, 60.0), PointerMoved(2, 30.0, 40.0)]);
}

/// The wheel over a panel that lets it through scrolls nothing in the window below, and nothing is
/// left for when the pointer gets there.
fn wheel_over_a_panel_above() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.ui.set_panel(true);
    fixture.move_to(FIRST, 150.0, 40.0);
    fixture.move_to(FIRST, 30.0, 40.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 150.0, 40.0), PointerLeft]);
    let position = LogicalPosition::new(FIRST.0 + 30.0, FIRST.1 + 40.0);
    fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 });
    // No time goes by before this.
    fixture.move_to(FIRST, 150.0, 40.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 150.0, 40.0)]);
}

/// The pointer was taken from the window at the end of a press that was held back: the wheel has it
/// told where the pointer is first.
fn wheel_after_a_held_press() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    two_fingers(&fixture);
    mock_elapsed_time(Duration::from_millis(500));
    fixture.take();
    let position = LogicalPosition::new(FIRST.0 + 30.0, FIRST.1 + 40.0);
    fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 });
    assert_eq!(fixture.take(), [PointerMoved(1, 30.0, 40.0), PointerScrolled(0.0, 60.0)]);
}

/// The UI answers a click by activating the window before, like a dialog of the one that was
/// clicked: that one has the keyboard, also when the window that was clicked closes.
fn click_that_activates_the_window_before() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.change(0, |toplevel| toplevel.activated = true);
    let activate = |toplevels: &Rc<VecModel<WaylandToplevel>>, id| {
        for row in 0..toplevels.row_count() {
            let mut toplevel = toplevels.row_data(row).unwrap();
            toplevel.activated = toplevel.id == id;
            toplevels.set_row_data(row, toplevel);
        }
    };
    let toplevels = fixture.toplevels.clone();
    fixture.ui.global::<WaylandCompositor>().on_activate(move |id| activate(&toplevels, id));
    let toplevels = fixture.toplevels.clone();
    fixture.ui.on_pressed(move |_| activate(&toplevels, 1));
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.settle();
    fixture.toplevels.remove(1);
    fixture.take();
    fixture.key("a", true);
    assert_eq!(fixture.take(), [Key("a".into(), true)]);
}

/// A window closes under the finger that pressed it: over another window that finger is no second
/// one.
fn finger_of_a_closed_toplevel_lifts_elsewhere() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
    fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
    fixture.touch(1, TouchPhase::Started, SECOND, 5.0, 6.0);
    fixture.toplevels.remove(1);
    fixture.take();
    fixture.touch(1, TouchPhase::Moved, FIRST, 50.0, 60.0);
    fixture.take();
    fixture.touch(1, TouchPhase::Ended, FIRST, 50.0, 60.0);
    assert_eq!(fixture.take().last(), Some(&PointerLeft));
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
}

/// A press that is held back is over once its release was told, whoever told it.
fn held_press_is_over_with_its_release() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    two_fingers(&fixture);
    fixture.touch(0, TouchPhase::Cancelled, FIRST, 30.0, 40.0);
    fixture.touch(0, TouchPhase::Started, FIRST, 50.0, 60.0);
    assert_eq!(buttons(fixture.take()), [PointerButton(LEFT, false)]);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
}

/// The same with the release in the item of another toplevel: the first one is not clicked, and the
/// pointer does not stay on it.
fn held_press_is_released_over_another_toplevel() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    two_fingers(&fixture);
    fixture.touch(0, TouchPhase::Cancelled, FIRST, 30.0, 40.0);
    fixture.touch(0, TouchPhase::Started, SECOND, 5.0, 6.0);
    assert_eq!(fixture.take(), [PointerMoved(1, -10.0, -10.0), PointerButton(LEFT, false), PointerLeft]);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
}

/// The toplevel of a held press is gone: of the other items only one ends it.
fn held_press_of_a_closed_toplevel_ends_once() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2), toplevel(3)]);
    two_fingers(&fixture);
    fixture.toplevels.remove(0);
    fixture.take();
    mock_elapsed_time(Duration::from_millis(600));
    assert_eq!(fixture.take(), [PointerMoved(1, -10.0, -10.0), PointerButton(LEFT, false), PointerLeft]);
}

/// All touches are cancelled while a press is held back, and a finger goes down where no item is and
/// up where there is one by then: the press ends without a click, whichever toplevel is there and
/// whatever number the finger has.
fn lift_over_a_toplevel_during_a_held_press() {
    for finger in [0, 1] {
        for same in [false, true] {
            let fixture = Fixture::new(vec![toplevel(1)]);
            two_fingers(&fixture);
            fixture.touch(0, TouchPhase::Cancelled, FIRST, 30.0, 40.0);
            fixture.touch(1, TouchPhase::Cancelled, FIRST, 150.0, 60.0);
            fixture.touch(finger, TouchPhase::Started, SECOND, 5.0, 6.0);
            if same {
                fixture.ui.set_desk_x(SECOND.0 - FIRST.0);
            } else {
                fixture.toplevels.push(toplevel(2));
            }
            fixture.take();
            fixture.touch(finger, TouchPhase::Ended, SECOND, 5.0, 6.0);
            // Across the nearest edge, or simply outside if the item is not that of the press.
            let outside = if same { PointerMoved(1, -10.0, 6.0) } else { PointerMoved(1, -10.0, -10.0) };
            assert_eq!(
                fixture.take(),
                [outside, PointerButton(LEFT, false), PointerLeft],
                "finger {finger}, same toplevel: {same}"
            );
            mock_elapsed_time(Duration::from_secs(2));
            assert_eq!(fixture.take(), []);
        }
    }
}

/// The window something is dragged out of closes, and the finger goes on over another one: a second
/// finger drops nothing there.
fn second_finger_during_a_drag_from_a_closed_toplevel() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.touch(0, TouchPhase::Started, SECOND, 30.0, 40.0);
    fixture.ui.global::<WaylandCompositor>().set_drag_active(true);
    fixture.toplevels.remove(1);
    fixture.take();
    fixture.touch(0, TouchPhase::Moved, FIRST, 5.0, 6.0);
    fixture.take();
    fixture.touch(1, TouchPhase::Started, FIRST, 150.0, 60.0);
    assert_eq!(buttons(fixture.take()), []);
    fixture.touch(1, TouchPhase::Ended, FIRST, 150.0, 60.0);
    assert_eq!(buttons(fixture.take()), []);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
    fixture.touch(0, TouchPhase::Ended, FIRST, 5.0, 6.0);
    assert_eq!(fixture.take()[0], PointerButton(LEFT, false));
}

/// A window closes under a finger that lifts where there is none, and another finger comes over a
/// window from there: without a drag it is no second finger, and the window does not keep the pointer.
fn next_finger_after_a_closed_toplevel() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.touch(0, TouchPhase::Started, SECOND, 5.0, 6.0);
    fixture.toplevels.remove(1);
    fixture.take();
    fixture.touch(0, TouchPhase::Ended, SECOND, 5.0, 6.0);
    fixture.touch(1, TouchPhase::Started, FIRST, 50.0, 300.0);
    fixture.touch(1, TouchPhase::Moved, FIRST, 50.0, 60.0);
    fixture.take();
    fixture.touch(1, TouchPhase::Ended, FIRST, 50.0, 60.0);
    assert_eq!(fixture.take().last(), Some(&PointerLeft));
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
}

/// Taps with a finger, and returns what is told then.
fn tap(fixture: &Fixture, item: (f32, f32), x: f32, y: f32) -> Vec<Call> {
    fixture.touch(0, TouchPhase::Started, item, x, y);
    fixture.touch(0, TouchPhase::Ended, item, x, y);
    fixture.take()
}

/// What a tap makes the item tell, without the leave that comes later.
fn tap_calls(id: i32, x: f32, y: f32) -> Vec<Call> {
    let mut calls = press_calls(id, x, y, LEFT);
    calls.extend([PointerButton(LEFT, false), PointerMoved(id, x, y)]);
    calls
}

/// Two taps within the time of a double click: the pointer does not leave between them, and once after
/// the last, counted from there.
fn double_tap_without_a_leave() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    assert_eq!(tap(&fixture, FIRST, 30.0, 40.0), tap_calls(1, 30.0, 40.0));
    mock_elapsed_time(Duration::from_millis(400));
    assert_eq!(tap(&fixture, FIRST, 32.0, 41.0), tap_calls(1, 32.0, 41.0));
    leaves_after_a_while(&fixture);
    // A second tap that comes too late is one of its own.
    assert_eq!(tap(&fixture, FIRST, 30.0, 40.0), tap_calls(1, 30.0, 40.0));
    leaves_after_a_while(&fixture);
    // While the finger is down nothing leaves, however long that is.
    tap(&fixture, FIRST, 30.0, 40.0);
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), press_calls(1, 30.0, 40.0, LEFT));
}

/// A client made with Slint that is told what the item tells takes two taps for a double click.
fn double_tap_is_a_double_click_in_slint() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    let client = SlintClient::new().unwrap();
    client.show().unwrap();
    let mut position = LogicalPosition::default();
    let mut tell = |calls: Vec<Call>| {
        for call in calls {
            let button = PointerEventButton::Left;
            client.window().dispatch_event(match call {
                PointerMoved(_, x, y) => {
                    position = LogicalPosition::new(x, y);
                    WindowEvent::PointerMoved { position }
                }
                PointerButton(LEFT, true) => WindowEvent::PointerPressed { position, button },
                PointerButton(LEFT, false) => WindowEvent::PointerReleased { position, button },
                PointerLeft => WindowEvent::PointerExited,
                _ => continue,
            });
        }
        client.get_double_clicks()
    };
    assert_eq!(tell(tap(&fixture, FIRST, 30.0, 40.0)), 0);
    mock_elapsed_time(Duration::from_millis(200));
    assert_eq!(tell(tap(&fixture, FIRST, 30.0, 40.0)), 1, "two taps are no double click");
    // Too late for another one.
    mock_elapsed_time(Duration::from_millis(600));
    assert_eq!(tell(tap(&fixture, FIRST, 30.0, 40.0)), 1);
    client.hide().unwrap();
}

/// Another window is tapped, or the place beside all windows, while the leave waits.
fn tap_elsewhere_after_a_tap() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    tap(&fixture, FIRST, 30.0, 40.0);
    let calls = tap(&fixture, SECOND, 5.0, 6.0);
    assert_eq!(calls[0], PointerLeft, "{calls:?}");
    assert!(!calls[1..].contains(&PointerLeft), "{calls:?}");
    assert_eq!(calls.last(), Some(&PointerMoved(2, 5.0, 6.0)));
    assert_eq!(buttons(calls), [PointerButton(LEFT, true), PointerButton(LEFT, false)]);
    leaves_after_a_while(&fixture);

    tap(&fixture, FIRST, 30.0, 40.0);
    mock_elapsed_time(Duration::from_millis(100));
    tap(&fixture, FIRST, 30.0, 300.0);
    mock_elapsed_time(Duration::from_millis(399));
    assert_eq!(fixture.take(), [], "too early");
    mock_elapsed_time(Duration::from_millis(1));
    assert_eq!(fixture.take(), [PointerLeft]);
}

/// The toplevel or the item with the timer goes while the leave waits, also the last one.
fn window_goes_after_a_tap() {
    for others in [vec![], vec![toplevel(2)]] {
        let fixture = Fixture::new([vec![toplevel(1)], others.clone()].concat());
        tap(&fixture, FIRST, 30.0, 40.0);
        fixture.toplevels.remove(0);
        if others.is_empty() {
            // The compositor takes the pointer from a toplevel that is gone by itself.
            leaves_after_a_while(&fixture);
        } else {
            assert!(fixture.take().contains(&PointerLeft));
            mock_elapsed_time(Duration::from_secs(2));
            assert_eq!(fixture.take(), []);
        }
    }

    // Only the item goes, with another one that shows the same toplevel, or none.
    for twin in [false, true] {
        let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_twin(true));
        fixture.take();
        tap(&fixture, TWIN, 30.0, 40.0);
        fixture.ui.set_twin(false);
        if !twin {
            // As many toplevels as before, so nobody asks for the one with the pointer.
            fixture.ui.global::<WaylandCompositor>().set_toplevels(Default::default());
        }
        fixture.settle();
        mock_elapsed_time(Duration::from_millis(500));
        let calls = fixture.take();
        assert_eq!(calls.iter().filter(|call| **call == PointerLeft).count(), 1, "{calls:?}");
        mock_elapsed_time(Duration::from_secs(2));
        assert_eq!(fixture.take(), []);
    }
}

/// The window is minimized, and its item hidden, while the leave waits.
fn window_is_minimized_after_a_tap() {
    let fixture = Fixture::created(vec![toplevel(1), toplevel(2)], |ui| ui.set_hides_minimized(true));
    fixture.take();
    tap(&fixture, FIRST, 30.0, 40.0);
    fixture.change(0, |toplevel| toplevel.minimized = true);
    assert_eq!(fixture.take(), [KeysReleased]);
    leaves_after_a_while(&fixture);
}

/// A mouse leaves at once, also where the pointer counts as a finger, on an item that is scaled.
fn mouse_leaves_at_once() {
    for zoom in [1.0, 0.5] {
        let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_zoom(zoom));
        let item = (FIRST.0 * zoom, FIRST.1 * zoom);
        let (x, y) = (30.0 * zoom, 40.0 * zoom);
        fixture.move_to(item, x, y);
        fixture.press(item, x, y, PointerEventButton::Left);
        fixture.release(item, x, y, PointerEventButton::Left);
        fixture.take();
        assert_eq!(fixture.ui.global::<WaylandCompositor>().get_pointer_is_finger(), zoom != 1.0);
        fixture.send(WindowEvent::PointerExited);
        assert_eq!(fixture.take(), [PointerLeft], "at {zoom}");

        fixture.move_to(item, x, y);
        fixture.take();
        fixture.move_to(item, x, 300.0);
        assert_eq!(fixture.take(), [PointerLeft], "at {zoom}");
        mock_elapsed_time(Duration::from_secs(2));
        assert_eq!(fixture.take(), []);
    }
}

/// A mouse comes while the leave waits: the client hears that the finger is gone, and the mouse leaves
/// at once. The wheel counts where the mouse is.
fn mouse_after_a_tap() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    tap(&fixture, FIRST, 30.0, 40.0);
    assert!(fixture.ui.global::<WaylandCompositor>().get_pointer_is_finger());
    fixture.move_to(FIRST, 50.0, 60.0);
    assert_eq!(fixture.take(), [PointerLeft, PointerMoved(1, 50.0, 60.0)]);
    assert!(!fixture.ui.global::<WaylandCompositor>().get_pointer_is_finger());
    // The time of the tap is over with it.
    mock_elapsed_time(Duration::from_secs(1));
    assert_eq!(fixture.take(), []);
    fixture.send(WindowEvent::PointerExited);
    assert_eq!(fixture.take(), [PointerLeft]);

    tap(&fixture, FIRST, 30.0, 40.0);
    fixture.move_to(SECOND, 5.0, 6.0);
    assert_eq!(fixture.take(), [PointerLeft, PointerMoved(2, 5.0, 6.0)]);
    mock_elapsed_time(Duration::from_secs(1));
    assert_eq!(fixture.take(), []);

    tap(&fixture, FIRST, 30.0, 40.0);
    let position = LogicalPosition::new(FIRST.0 + 50.0, FIRST.1 + 60.0);
    fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 });
    assert_eq!(fixture.take(), [PointerLeft, PointerMoved(1, 50.0, 60.0), PointerScrolled(0.0, 60.0)]);
}

/// A second finger with the second tap is held back as ever, and ends the press once.
fn second_finger_after_a_tap() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    tap(&fixture, FIRST, 30.0, 40.0);
    two_fingers(&fixture);
    mock_elapsed_time(Duration::from_millis(500));
    assert_eq!(fixture.take(), [PointerMoved(1, -10.0, 40.0), PointerButton(LEFT, false), PointerLeft]);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
}

/// A gesture beside the window ends while the leave waits. If Slint puts a mouse between the fingers, on
/// the window, that does not stay there.
fn gesture_after_a_tap() {
    let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_gestures(true));
    tap(&fixture, FIRST, 30.0, 40.0);
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, -40.0);
    fixture.touch(1, TouchPhase::Started, FIRST, 30.0, 120.0);
    fixture.touch(1, TouchPhase::Moved, FIRST, 30.0, 160.0);
    fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 160.0);
    fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, -40.0);
    mock_elapsed_time(Duration::from_millis(500));
    let calls = fixture.take();
    assert_eq!(calls.last(), Some(&PointerLeft), "{calls:?}");
    assert_eq!(buttons(calls), []);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);
}

/// What a finger dragged, moved or resized is no tap: the pointer leaves at once.
fn no_tap_leaves_at_once() {
    for what in ["drag", "move", "resize"] {
        let fixture = Fixture::new(vec![toplevel(1)]);
        fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
        fixture.take();
        match what {
            "drag" => fixture.ui.global::<WaylandCompositor>().set_drag_active(true),
            "move" => fixture.change(0, |toplevel| toplevel.moving = true),
            _ => fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10)),
        }
        fixture.settle();
        fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
        assert_eq!(fixture.take().last(), Some(&PointerLeft), "{what}");
        mock_elapsed_time(Duration::from_secs(2));
        assert_eq!(fixture.take(), [], "{what}");
    }
}

/// One finger rests on an empty part of a Flickable, and another one taps a window. Slint keeps the press
/// of the first one for the Flickable, and presses again for the second once the first is lifted, but
/// tells the item neither a move nor that the pointer is gone when that one is lifted, too. The pointer
/// leaves like after any other tap, or a drag, a move or a resize, and once.
fn tap_beside_a_finger_on_a_flickable() {
    let tap_beside = |fixture: &Fixture, meanwhile: &dyn Fn()| {
        fixture.touch(0, TouchPhase::Started, (0.0, 400.0), 150.0, 50.0);
        // The Flickable waits for 100 ms before it lets a press through.
        mock_elapsed_time(Duration::from_millis(200));
        fixture.touch(1, TouchPhase::Started, FIRST, 30.0, 40.0);
        assert_eq!(fixture.take(), [], "told of a finger that Slint does not tell about");
        fixture.touch(0, TouchPhase::Ended, (0.0, 400.0), 150.0, 50.0);
        assert_eq!(fixture.take(), press_calls(1, 30.0, 40.0, LEFT));
        meanwhile();
        fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 40.0);
    };
    let new = || {
        let fixture = Fixture::new(vec![toplevel(1)]);
        fixture.ui.set_in_a_list(ModelRc::new(VecModel::from(vec![toplevel(2)])));
        fixture.take();
        fixture
    };

    let fixture = new();
    tap_beside(&fixture, &|| ());
    assert_eq!(fixture.take(), [PointerButton(LEFT, false)]);
    leaves_after_a_while(&fixture);

    // Another tap within the time makes a double click.
    let fixture = new();
    tap_beside(&fixture, &|| ());
    fixture.take();
    mock_elapsed_time(Duration::from_millis(400));
    assert_eq!(fixture.take(), []);
    let calls = tap(&fixture, FIRST, 30.0, 40.0);
    assert!(!calls.contains(&PointerLeft), "no double click: {calls:?}");
    assert_eq!(buttons(calls), [PointerButton(LEFT, true), PointerButton(LEFT, false)]);
    leaves_after_a_while(&fixture);

    // A mouse that comes meanwhile is told after the leave.
    let fixture = new();
    tap_beside(&fixture, &|| ());
    fixture.take();
    fixture.move_to(FIRST, 50.0, 60.0);
    assert_eq!(fixture.take(), [PointerLeft, PointerMoved(1, 50.0, 60.0)]);
    mock_elapsed_time(Duration::from_secs(1));
    assert_eq!(fixture.take(), []);

    for what in ["drag", "move", "resize"] {
        let fixture = new();
        tap_beside(&fixture, &|| {
            match what {
                "drag" => fixture.ui.global::<WaylandCompositor>().set_drag_active(true),
                "move" => fixture.change(0, |toplevel| toplevel.moving = true),
                _ => fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10)),
            }
            fixture.take();
        });
        mock_elapsed_time(Duration::from_secs(2));
        let calls = fixture.take();
        assert_eq!(buttons(calls.clone()), [PointerButton(LEFT, false)], "{what}");
        assert_eq!((count(&calls, PointerLeft), calls.last()), (1, Some(&PointerLeft)), "{what}: {calls:?}");
    }
}

/// A menu opens or closes with a tap: the next one within the time comes without a leave.
fn menu_and_a_double_tap() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    let main = view(0.0, 0.0, 200.0, 100.0, false);
    let menu = view(20.0, 30.0, 80.0, 60.0, true);
    tap(&fixture, FIRST, 30.0, 40.0);
    fixture.change(0, |toplevel| toplevel.views = ModelRc::new(VecModel::from(vec![main.clone(), menu])));
    assert_eq!(fixture.take(), []);
    assert_eq!(tap(&fixture, FIRST, 30.0, 40.0), tap_calls(1, 30.0, 40.0));
    fixture.change(0, |toplevel| toplevel.views = ModelRc::new(VecModel::from(vec![main])));
    assert_eq!(fixture.take(), []);
    leaves_after_a_while(&fixture);
}

/// One finger on the window and a second one beside it, both lifted, the first one first. The next
/// tap is one of its own, although Slint gives its finger the same number.
fn tap_after_a_second_finger_beside_the_window() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
    fixture.touch(1, TouchPhase::Started, FIRST, 30.0, 300.0);
    fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
    fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 300.0);
    fixture.take();
    fixture.touch(0, TouchPhase::Started, FIRST, 150.0, 60.0);
    let calls = fixture.take();
    // The press before ends without a click first, across the edge that is nearest by now.
    assert_eq!(calls[..3], [PointerMoved(1, 150.0, 110.0), PointerButton(LEFT, false), PointerLeft]);
    assert_eq!(calls[3..], press_calls(1, 150.0, 60.0, LEFT));
    fixture.touch(0, TouchPhase::Ended, FIRST, 150.0, 60.0);
    assert_eq!(fixture.take(), [PointerButton(LEFT, false), PointerMoved(1, 150.0, 60.0)]);
}

/// Two fingers on the window, the first of which the system takes away, and two more: the last has the
/// number of the first one and lands elsewhere. It is another tap, and drags nothing there from where
/// the first one was.
fn tap_after_more_fingers_during_a_held_press() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
    fixture.touch(2, TouchPhase::Started, FIRST, 100.0, 60.0);
    fixture.take();
    fixture.touch(0, TouchPhase::Cancelled, FIRST, 30.0, 40.0);
    fixture.touch(1, TouchPhase::Started, FIRST, 120.0, 20.0);
    fixture.touch(0, TouchPhase::Started, FIRST, 180.0, 90.0);
    fixture.touch(2, TouchPhase::Ended, FIRST, 100.0, 60.0);
    let calls = fixture.take();
    let released = calls.iter().position(|call| *call == PointerButton(LEFT, false));
    let there = calls.iter().position(|call| *call == PointerMoved(1, 180.0, 90.0));
    assert!(released.is_some() && there.is_none_or(|there| released < Some(there)), "dragged there: {calls:?}");
}

/// A press that is held back ends in the item of another toplevel, while a menu reaches out of the
/// window with the press to the top left: the release is beyond that menu, also if it opened after the
/// second finger had landed, and if the window is gone by then.
fn held_press_ends_elsewhere_beside_a_menu() {
    let with_menu = |toplevel: &mut WaylandToplevel| {
        let views = vec![view(0.0, 0.0, 200.0, 100.0, false), view(-20.0, -40.0, 60.0, 70.0, true)];
        toplevel.views = ModelRc::new(VecModel::from(views));
        (toplevel.input_x, toplevel.input_y) = (-20.0, -40.0);
        (toplevel.input_width, toplevel.input_height) = (220.0, 140.0);
    };
    let ended = [PointerMoved(1, -30.0, -50.0), PointerButton(LEFT, false), PointerLeft];
    for opens_late in [false, true] {
        let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
        if !opens_late {
            fixture.change(0, with_menu);
        }
        fixture.touch(0, TouchPhase::Started, FIRST, 100.0, 60.0);
        fixture.touch(0, TouchPhase::Moved, SECOND, 5.0, 6.0);
        fixture.touch(1, TouchPhase::Started, SECOND, 150.0, 60.0);
        if opens_late {
            fixture.change(0, with_menu);
        }
        fixture.take();
        fixture.touch(1, TouchPhase::Ended, SECOND, 150.0, 60.0);
        assert_eq!(fixture.take()[..3], ended, "the menu opens late: {opens_late}");
    }

    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.change(0, with_menu);
    fixture.touch(0, TouchPhase::Started, FIRST, 100.0, 60.0);
    fixture.touch(1, TouchPhase::Started, FIRST, 150.0, 60.0);
    fixture.toplevels.remove(0);
    fixture.take();
    mock_elapsed_time(Duration::from_millis(600));
    assert_eq!(fixture.take(), ended);
}

/// A resize ends with the second of two buttons, after which Slint reports no motion. The compositor has
/// taken the pointer from the client for the resize: it is told where that is, or the wheel would do
/// nothing.
fn wheel_after_a_resize_with_two_buttons() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Right);
    fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
    fixture.take();
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    let calls = fixture.take();
    assert!(!calls.iter().any(|call| matches!(call, PointerMoved(..))), "it goes on: {calls:?}");
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Right);
    assert_eq!(fixture.take(), [PointerButton(RIGHT, false), PointerMoved(1, 30.0, 40.0)]);
    fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    let position = LogicalPosition::new(FIRST.0 + 30.0, FIRST.1 + 40.0);
    fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 });
    assert_eq!(fixture.take(), [PointerScrolled(0.0, 60.0), PointerMoved(1, 30.0, 40.0)]);
}

/// The second window is moved or resized with two buttons, of which the left one goes up over the first
/// window.
fn left_button_goes_up_over_the_first(moving: bool) -> Fixture {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.press(SECOND, 150.0, 80.0, PointerEventButton::Right);
    fixture.press(SECOND, 150.0, 80.0, PointerEventButton::Left);
    fixture.change(1, |toplevel| {
        (toplevel.moving, toplevel.resizing) = (moving, !moving);
        toplevel.resize_edges = if moving { 0 } else { 10 };
    });
    // Or the window would follow the pointer to there.
    fixture.ui.set_move_enabled(false);
    fixture.move_to(FIRST, 5.0, 6.0);
    fixture.release(FIRST, 5.0, 6.0, PointerEventButton::Left);
    assert_eq!(fixture.take().last(), Some(&PointerMoved(1, 5.0, 6.0)));
    fixture
}

/// The window that is resized goes, or is minimized, while the pointer is on another one: the compositor
/// took no notice of that one during the resize, and has to be told again, or the wheel does nothing.
fn window_that_is_resized_goes_beside_the_pointer() {
    // The button that went up can go down again there.
    for (again, minimized) in [(false, false), (true, false), (false, true)] {
        let context = format!("again: {again}, minimized: {minimized}");
        let fixture = left_button_goes_up_over_the_first(false);
        if again {
            fixture.press(FIRST, 5.0, 6.0, PointerEventButton::Left);
        }
        fixture.take();
        if minimized {
            fixture.change(1, |toplevel| (toplevel.resizing, toplevel.minimized) = (false, true));
        } else {
            fixture.toplevels.remove(1);
        }
        // The item that went had the keyboard as well, unless the first was pressed since.
        let keys = if minimized || again { vec![] } else { vec![KeysReleased] };
        assert_eq!(fixture.take(), [keys, vec![PointerMoved(1, 5.0, 6.0)]].concat(), "{context}");
        let position = LogicalPosition::new(FIRST.0 + 5.0, FIRST.1 + 6.0);
        fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 });
        assert_eq!(fixture.take()[0], PointerScrolled(0.0, 60.0), "{context}");
    }
}

/// The pointer goes back to the window that is moved from another one, which had it: that one is left,
/// as the compositor is told of no pointer on a window that is moved. The wheel and another button would
/// be for the other one.
fn pointer_goes_back_to_a_window_that_is_moved() {
    let fixture = left_button_goes_up_over_the_first(true);
    fixture.move_to(SECOND, 150.0, 80.0);
    assert_eq!(fixture.take(), [PointerLeft, Dragged(2, 0.0, 0.0)]);
    fixture.move_to(SECOND, 151.0, 80.0);
    assert_eq!(fixture.take(), [Dragged(2, 1.0, 0.0)], "left once");

    // Without a motion before the press.
    let fixture = left_button_goes_up_over_the_first(true);
    fixture.press(SECOND, 150.0, 80.0, PointerEventButton::Left);
    let calls = fixture.take();
    let place = |call| calls.iter().position(|other| *other == call);
    assert!(place(PointerLeft).is_some_and(|left| Some(left) < place(PointerButton(LEFT, true))), "{calls:?}");
}

/// A window that is moved, and has become smaller than where it was taken by, comes under a pointer that
/// rests. Slint follows the wheel with a motion, with which the window is away again: the pointer comes
/// and goes within one event, and the button that is left goes up.
fn smaller_window_follows_away_from_the_wheel() {
    let fixture = left_button_goes_up_over_the_first(true);
    fixture.ui.set_move_enabled(true);
    fixture.change(1, |toplevel| {
        (toplevel.width, toplevel.height) = (100.0, 60.0);
        (toplevel.input_width, toplevel.input_height) = (100.0, 60.0);
    });
    // The pointer is 50, 6 from the corner of the second window then, and beside the first one.
    fixture.ui.set_desk_x(-345.0);
    fixture.take();
    let position = LogicalPosition::new(FIRST.0 + 5.0, FIRST.1 + 6.0);
    fixture.send(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: 60.0 });
    let calls = fixture.take();
    assert!(calls.contains(&Dragged(2, -100.0, -74.0)), "{calls:?}");
    assert_eq!(buttons(calls.clone()), [PointerButton(RIGHT, false)], "{calls:?}");
    let left = calls.iter().rposition(|call| *call == PointerLeft);
    assert!(left > calls.iter().position(|call| *call == PointerButton(RIGHT, false)), "{calls:?}");
}

/// Two fingers on the window move together, which is no gesture to Slint, and the second lifts: the
/// first has been down all the time, however far it is by now.
fn two_fingers_move_together() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    two_fingers(&fixture);
    // In steps, as Slint compares the distance of the fingers after each.
    for step in 1..=12 {
        let x = 5.0 * step as f32;
        fixture.touch(0, TouchPhase::Moved, FIRST, 30.0 + x, 40.0);
        fixture.touch(1, TouchPhase::Moved, FIRST, 150.0 + x, 60.0);
    }
    assert_eq!(fixture.take(), []);
    fixture.touch(1, TouchPhase::Ended, FIRST, 210.0, 60.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 90.0, 40.0)]);
}

/// The fingers pinch, with the middle between them beside the window, and the second lifts: the
/// first has hardly moved and goes on.
fn pinch_with_a_finger_beside_the_window() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
    fixture.touch(1, TouchPhase::Started, FIRST, 30.0, 300.0);
    fixture.touch(1, TouchPhase::Moved, FIRST, 30.0, 330.0);
    fixture.take();
    fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 330.0);
    // It cannot be told from another tap. The press is told again for that case.
    assert_eq!(fixture.take(), [PointerMoved(1, 30.0, 40.0), PointerButton(LEFT, true)]);
}

/// The application has a handler for gestures. When one ends, Slint moves a mouse to between the
/// fingers: the client, for which the first finger is still down, hears nothing of that.
fn gesture_ends_without_a_motion() {
    for (lifted, phase) in
        [(1, TouchPhase::Ended), (0, TouchPhase::Ended), (1, TouchPhase::Cancelled), (0, TouchPhase::Cancelled)]
    {
        let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_gestures(true));
        fixture.take();
        two_fingers(&fixture);
        fixture.touch(1, TouchPhase::Moved, FIRST, 170.0, 60.0);
        assert_eq!(fixture.take(), []);
        let x = if lifted == 0 { 30.0 } else { 170.0 };
        fixture.touch(lifted, phase, FIRST, x, 50.0);
        let calls = fixture.take();
        assert!(!calls.contains(&PointerMoved(1, 100.0, 50.0)), "{lifted} {phase:?}: {calls:?}");
        assert!(fixture.ui.global::<WaylandCompositor>().get_pointer_is_finger(), "{lifted} {phase:?}: a mouse");
    }
}

/// What the client is told about the left button, by the rules of the compositor: only what is a change, and
/// only while the pointer is on the window, which it does not leave while the button is down.
fn told_of_the_button(calls: &[Call]) -> Vec<bool> {
    let (mut on_window, mut down, mut told) = (false, false, vec![]);
    for call in calls {
        match *call {
            PointerMoved(..) => on_window = true,
            PointerLeft => on_window &= down,
            PointerButton(LEFT, pressed) if pressed != down => {
                down = pressed;
                if on_window {
                    told.push(pressed);
                }
            }
            _ => {}
        }
    }
    told
}

/// A finger on the window is lifted while another one is beside it, which has the application close the menu of
/// the client: it releases the button, and presses and releases it on nothing. A tap right after that is one
/// like any other, wherever it is, although Slint gives its finger the number of the first.
fn tap_after_the_application_closed_a_menu() {
    let (left, press, release) = (PointerLeft, PointerButton(LEFT, true), PointerButton(LEFT, false));
    let three = vec![left.clone(), press.clone(), release.clone()];
    let five = [vec![left, release], three.clone()].concat();
    for close in [three, five] {
        for x in [30.0, 50.0, 150.0] {
            let fixture = Fixture::new(vec![toplevel(1)]);
            fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
            fixture.touch(1, TouchPhase::Started, FIRST, 30.0, 300.0);
            fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
            let global = fixture.ui.global::<WaylandCompositor>();
            for call in &close {
                match *call {
                    PointerButton(button, pressed) => global.invoke_pointer_button(button, pressed),
                    _ => global.invoke_pointer_left(),
                }
            }
            fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 300.0);
            let mut calls = fixture.take();
            assert_eq!(told_of_the_button(&calls), [true, false], "the first tap: {calls:?}");
            fixture.touch(0, TouchPhase::Started, FIRST, x, 40.0);
            fixture.touch(0, TouchPhase::Ended, FIRST, x, 40.0);
            mock_elapsed_time(Duration::from_secs(2));
            calls.extend(fixture.take());
            assert_eq!(told_of_the_button(&calls), [true, false, true, false], "at {x}: {calls:?}");
        }
    }
}

/// A second finger that comes and goes makes no click of its own, whether Slint takes the pointer from the item
/// meanwhile or not, and a drag goes on over it. That holds also for a drag that was given up, as with Escape: the
/// compositor takes another press for a new one then.
fn brief_second_finger_is_no_press() {
    for pinch in [false, true] {
        for (drag, given_up) in [(false, false), (true, false), (true, true)] {
            let what = format!("pinch: {pinch}, drag: {drag}, given up: {given_up}");
            let fixture = Fixture::new(vec![toplevel(1)]);
            let set_drag = |active| {
                fixture.ui.global::<WaylandCompositor>().set_drag_active(active);
                fixture.settle();
            };
            fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
            set_drag(drag);
            set_drag(drag && !given_up);
            fixture.touch(1, TouchPhase::Started, FIRST, 30.0, 300.0);
            if pinch {
                fixture.touch(1, TouchPhase::Moved, FIRST, 30.0, 330.0);
            }
            let mut calls = fixture.take();
            fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 330.0);
            let resumed = fixture.take();
            if drag {
                assert_eq!(buttons(resumed.clone()), [], "{what}");
            }
            calls.extend(resumed);
            // Nothing is left that would end the press.
            mock_elapsed_time(Duration::from_secs(2));
            calls.extend(fixture.take());
            assert_eq!(told_of_the_button(&calls), [true], "{what}: {calls:?}");
            fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
            calls.extend(fixture.take());
            assert_eq!(told_of_the_button(&calls), [true, false], "{what}: {calls:?}");

            // What was dragged before does not matter to the next press.
            set_drag(false);
            fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
            fixture.touch(1, TouchPhase::Started, FIRST, 30.0, 300.0);
            fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
            fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 300.0);
            fixture.take();
            fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
            assert_eq!(buttons(fixture.take()), [PointerButton(LEFT, true)], "{what}");
        }
    }
}

/// The first of two toplevels has the keyboard, in something that cuts off what is outside of it.
fn first_in_a_clip() -> Fixture {
    let fixture = first_has_the_keyboard();
    fixture.ui.set_clips(true);
    fixture.change(0, |toplevel| toplevel.activated = true);
    fixture.take();
    fixture
}

/// Moves the items by this much. They are out of sight with more than 1000 in either direction.
fn shift(fixture: &Fixture, shift: f32) {
    fixture.ui.set_shift(shift);
    fixture.take();
}

fn typed(text: &str) -> [Call; 2] {
    [Key(text.into(), true), Key(text.into(), false)]
}

fn type_key(fixture: &Fixture, text: &str) -> Vec<Call> {
    fixture.key(text, true);
    fixture.key(text, false);
    fixture.take()
}

/// Slint takes the focus from an item that is clipped away when the next key comes.
fn keys_while_clipped_away() {
    for away in [-5000.0, 5000.0] {
        let fixture = first_in_a_clip();
        shift(&fixture, away);
        assert_eq!(type_key(&fixture, "a"), typed("a"), "out of sight");
        shift(&fixture, 0.0);
        assert_eq!(type_key(&fixture, "b"), typed("b"), "in sight again");
    }
}

/// Beyond the left or the upper edge of the window, Slint does so without any clip.
fn keys_while_out_of_the_window() {
    let fixture = first_in_a_clip();
    fixture.ui.set_clips(false);
    shift(&fixture, -5000.0);
    assert_eq!(type_key(&fixture, "a"), typed("a"), "out of sight");
    shift(&fixture, 0.0);
    assert_eq!(type_key(&fixture, "b"), typed("b"), "in sight again");
}

/// The window of the UI is not the active one for a while, and the pointer moves over it.
fn inactive_while_clipped_away() {
    let fixture = first_in_a_clip();
    shift(&fixture, -5000.0);
    fixture.send(WindowEvent::WindowActiveChanged(false));
    assert_eq!(fixture.take(), [KeysReleased]);
    fixture.move_to((0.0, 0.0), 500.0, 20.0);
    fixture.take();
    fixture.send(WindowEvent::WindowActiveChanged(true));
    shift(&fixture, 0.0);
    assert_eq!(type_key(&fixture, "a"), typed("a"));
}

/// The pointer does the same as a key.
fn pointer_while_clipped_away() {
    let fixture = first_in_a_clip();
    shift(&fixture, -5000.0);
    fixture.move_to((0.0, 0.0), 500.0, 20.0);
    assert_eq!(fixture.take(), [PointerLeft]);
    shift(&fixture, 0.0);
    assert_eq!(type_key(&fixture, "a"), typed("a"));
}

/// It goes up when it is released, and not before.
fn held_key_while_clipped_away() {
    let fixture = first_in_a_clip();
    fixture.key("a", true);
    fixture.take();
    shift(&fixture, -5000.0);
    fixture.move_to((0.0, 0.0), 500.0, 20.0);
    assert_eq!(fixture.take(), [PointerLeft]);
    fixture.key("a", false);
    assert_eq!(fixture.take(), [Key("a".into(), false)]);
}

/// Without the focus anywhere, Slint would give it to the next item that takes it.
fn tab_while_clipped_away() {
    let fixture = first_in_a_clip();
    shift(&fixture, -5000.0);
    let tab = SharedString::from(KeyName::Tab);
    assert_eq!(type_key(&fixture, &tab), typed(&tab));
    shift(&fixture, 0.0);
    assert_eq!(type_key(&fixture, "a"), typed("a"));
}

/// An item that has had the focus since it was created.
fn clipped_away_after_its_creation() {
    let fixture = Fixture::created(vec![toplevel(1)], |ui| ui.set_focus_on_create(true));
    fixture.ui.set_clips(true);
    shift(&fixture, -5000.0);
    assert_eq!(type_key(&fixture, "a"), typed("a"));
}

/// Whoever took the keyboard meanwhile keeps it.
fn clipped_away_without_the_keyboard() {
    let fixture = first_in_a_clip();
    shift(&fixture, -5000.0);
    fixture.ui.invoke_focus_elsewhere();
    assert_eq!(fixture.take(), [KeysReleased]);
    assert_eq!(type_key(&fixture, "a"), [], "out of sight");
    shift(&fixture, 0.0);
    fixture.move_to(FIRST, 30.0, 40.0);
    fixture.take();
    assert_eq!(type_key(&fixture, "a"), [], "in sight again");
}

/// It is for what is there, whatever the item with the keyboard does to keep that.
fn press_beside_the_window_with_the_keyboard() {
    let fixture = first_in_a_clip();
    fixture.press(SECOND, 5.0, 300.0, PointerEventButton::Left);
    fixture.release(SECOND, 5.0, 300.0, PointerEventButton::Left);
    // What lies below the items takes the focus with a click.
    assert_eq!(fixture.take(), [KeysReleased, PointerLeft]);
    assert_eq!(type_key(&fixture, "a"), []);
    // Also while the window of the UI is not the active one, as the press can come before it is.
    let fixture = first_in_a_clip();
    fixture.send(WindowEvent::WindowActiveChanged(false));
    fixture.press(SECOND, 5.0, 300.0, PointerEventButton::Left);
    fixture.release(SECOND, 5.0, 300.0, PointerEventButton::Left);
    fixture.send(WindowEvent::WindowActiveChanged(true));
    fixture.take();
    assert_eq!(type_key(&fixture, "a"), []);
    // The other toplevel, which is below the first one.
    let fixture = first_in_a_clip();
    fixture.change(0, |toplevel| toplevel.activated = false);
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    assert_eq!(fixture.take(), [vec![KeysReleased], press_calls(2, 5.0, 6.0, LEFT)].concat());
}

/// Slint scrolls to what gets the focus.
fn window_in_a_list_is_scrolled_to() {
    let fixture = Fixture::new(vec![]);
    let listed = Rc::new(VecModel::from(vec![toplevel(1)]));
    fixture.ui.set_in_a_list(ModelRc::from(listed.clone()));
    fixture.settle();
    assert_eq!(fixture.ui.get_scrolled(), 0.0);
    listed.set_row_data(0, WaylandToplevel { activated: true, ..toplevel(1) });
    fixture.settle();
    for _ in 0..10 {
        mock_elapsed_time(Duration::from_millis(100));
    }
    assert_eq!(fixture.ui.get_scrolled(), -500.0);
    fixture.take();
    assert_eq!(type_key(&fixture, "a"), typed("a"));
}

/// Every view is drawn where the model says, in its size there and not that of its picture.
fn views_are_drawn_where_the_model_says() {
    let mut shown = toplevel(1);
    let shadow = WaylandView { image: picture(2), ..view(-10.0, -8.0, 220.0, 120.0, false) };
    let menu = WaylandView { image: picture(3), ..view(20.0, 90.0, 60.0, 50.0, true) };
    shown.views = ModelRc::new(VecModel::from(vec![shadow, menu]));
    let fixture = Fixture::new(vec![shown]);
    assert_eq!(drawn(&fixture, 2), Some((FIRST.0 - 10.0, FIRST.1 - 8.0, 220.0, 120.0)));
    assert_eq!(drawn(&fixture, 3), Some((FIRST.0 + 20.0, FIRST.1 + 90.0, 60.0, 50.0)));
}

/// The names a client has for cursors are those of Slint, or the nearest there is.
fn check_cursor_names(fixture: &Fixture) {
    use BuiltInMouseCursor::*;
    let names = [
        ("none", None),
        ("", None),
        ("default", Default),
        ("something-new", Default),
        ("help", Help),
        ("context-menu", Help),
        ("pointer", Pointer),
        ("progress", Progress),
        ("wait", Wait),
        ("crosshair", Crosshair),
        ("cell", Crosshair),
        ("text", Text),
        ("vertical-text", Text),
        ("alias", Alias),
        ("copy", Copy),
        ("dnd-ask", Copy),
        ("move", Move),
        ("all-scroll", Move),
        ("all-resize", Move),
        ("no-drop", NoDrop),
        ("not-allowed", NotAllowed),
        ("grab", Grab),
        ("grabbing", Grabbing),
        ("col-resize", ColResize),
        ("row-resize", RowResize),
        ("n-resize", NResize),
        ("e-resize", EResize),
        ("s-resize", SResize),
        ("w-resize", WResize),
        ("ne-resize", NeResize),
        ("nw-resize", NwResize),
        ("se-resize", SeResize),
        ("sw-resize", SwResize),
        ("ew-resize", EwResize),
        ("ns-resize", NsResize),
        ("nesw-resize", NeswResize),
        ("nwse-resize", NwseResize),
        ("zoom-in", Default),
        ("zoom-out", Default),
    ];
    let adapter = WindowInner::from_pub(fixture.ui.window()).window_adapter();
    let window = adapter.internal(i_slint_core::InternalToken).unwrap() as &dyn std::any::Any;
    let window = window.downcast_ref::<TestingWindow>().expect("the testing backend");
    for (name, expected) in names {
        fixture.ui.global::<WaylandCompositor>().set_cursor_name(name.into());
        // Slint applies it with an event only.
        fixture.move_to(FIRST, 30.0, 40.0);
        assert_eq!(window.mouse_cursor(), MouseCursorInner::BuiltIn(expected), "{name:?}");
    }
}

/// The cursor a client names is that of the window. One that is a picture of the client is drawn
/// instead of it, with its hotspot at the pointer, in the size the client gave it, while the pointer is
/// over the window and the window is neither moved nor resized.
fn names_and_picture_of_the_cursor() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_cursor_image(picture(2));
    global.set_cursor_width(24.0);
    global.set_cursor_height(16.0);
    global.set_cursor_hotspot_x(3.0);
    global.set_cursor_hotspot_y(5.0);
    global.set_cursor_name("".into());
    assert_eq!(drawn(&fixture, 2), None, "the pointer is elsewhere");
    fixture.move_to(FIRST, 30.0, 40.0);
    let at_the_pointer = Some((FIRST.0 + 27.0, FIRST.1 + 35.0, 24.0, 16.0));
    assert_eq!(drawn(&fixture, 2), at_the_pointer);
    // The window moves under a pointer that rests.
    fixture.ui.set_desk_x(-10.0);
    fixture.ui.set_desk_y(-15.0);
    assert_eq!(drawn(&fixture, 2), at_the_pointer);

    global.set_cursor_name("text".into());
    assert_eq!(drawn(&fixture, 2), None, "the cursor has a name");
    global.set_cursor_name("".into());
    fixture.change(0, |toplevel| toplevel.moving = true);
    assert_eq!(drawn(&fixture, 2), None, "the window is moved");
    fixture.change(0, |toplevel| (toplevel.moving, toplevel.resizing) = (false, true));
    assert_eq!(drawn(&fixture, 2), None, "the window is resized");
    fixture.change(0, |toplevel| toplevel.resizing = false);
    check_cursor_names(&fixture);
}

/// What is dragged is drawn at the pointer, wherever `DragIcon` is, and only during a drag.
fn picture_of_a_drag() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_drag_icon(picture(2));
    global.set_drag_icon_width(24.0);
    global.set_drag_icon_height(16.0);
    global.set_drag_icon_offset_x(3.0);
    global.set_drag_icon_offset_y(-5.0);
    global.set_drag_x(300.0);
    global.set_drag_y(200.0);
    assert_eq!(drawn(&fixture, 2), None, "nothing is dragged");
    global.set_drag_active(true);
    assert_eq!(drawn(&fixture, 2), Some((303.0, 195.0, 24.0, 16.0)));
    global.set_drag_x(310.0);
    global.set_drag_y(220.0);
    assert_eq!(drawn(&fixture, 2), Some((313.0, 215.0, 24.0, 16.0)));
}

/// At a fractional scale the pictures of the cursor and of a drag are drawn on whole physical
/// pixels, or they would be smoothed: wherever the pointer is, and also where the item begins between
/// two pixels. Halves go up, the same way for every position.
fn pictures_on_whole_pixels() {
    const SCALE: f32 = 1.5;
    // The physical pixel at which a picture begins.
    let pixel = |fixture: &Fixture| {
        let (x, y, ..) = drawn(fixture, 2).expect("drawn");
        let pixel = (x * SCALE, y * SCALE);
        assert!((pixel.0 - pixel.0.round()).abs() < 0.01 && (pixel.1 - pixel.1.round()).abs() < 0.01, "{pixel:?}");
        (pixel.0.round() as i32, pixel.1.round() as i32)
    };
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.send(WindowEvent::ScaleFactorChanged { scale_factor: SCALE });
    let global = fixture.ui.global::<WaylandCompositor>();
    global.set_cursor_image(picture(2));
    global.set_cursor_width(48.0);
    global.set_cursor_height(48.0);
    // Four and a half and seven and a half physical pixels.
    global.set_cursor_hotspot_x(3.0);
    global.set_cursor_hotspot_y(5.0);
    global.set_cursor_name("".into());
    // The item at a whole pixel, and between two.
    for desk in [0.0, 1.0] {
        fixture.ui.set_desk_x(desk);
        fixture.ui.set_desk_y(desk);
        for step in 0..12 {
            // Where a mouse can be: on a physical pixel.
            let (x, y) = (200 + step, 130 + 7 * step);
            let position = LogicalPosition::new(x as f32 / SCALE, y as f32 / SCALE);
            fixture.send(WindowEvent::PointerMoved { position });
            assert_eq!(pixel(&fixture), (x - 4, y - 7), "cursor at {x}, {y} with the desk at {desk}");
        }
    }

    // A whole logical position that is odd lies between two physical pixels, as a finger or a turned
    // screen can report it.
    fixture.send(WindowEvent::PointerMoved { position: LogicalPosition::new(201.0, 131.0) });
    global.set_cursor_hotspot_x(0.0);
    global.set_cursor_hotspot_y(0.0);
    assert_eq!(pixel(&fixture), (302, 197));

    // Nothing else is to be told by this width.
    global.set_cursor_name("text".into());
    global.set_drag_icon(picture(2));
    global.set_drag_icon_width(48.0);
    global.set_drag_icon_height(48.0);
    global.set_drag_icon_offset_x(-3.0);
    global.set_drag_icon_offset_y(-5.0);
    global.set_drag_active(true);
    for step in 0..12 {
        let (x, y) = (600 + step, 300 + 7 * step);
        global.set_drag_x(x as f32 / SCALE);
        global.set_drag_y(y as f32 / SCALE);
        assert_eq!(pixel(&fixture), (x - 4, y - 7), "drag icon at {x}, {y}");
    }
}

/// Whatever edge or corner is dragged, the opposite one stays, also with the second size.
fn resizing_by_each_edge() {
    // The edges, and how much of what the window grows by goes to the left and to the top.
    for (edges, left, top) in [
        (1, 0.0, 1.0),
        (2, 0.0, 0.0),
        (4, 1.0, 0.0),
        (8, 0.0, 0.0),
        (5, 1.0, 1.0),
        (6, 1.0, 0.0),
        (9, 0.0, 1.0),
        (10, 0.0, 0.0),
    ] {
        let fixture = Fixture::new(vec![toplevel(1)]);
        fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, edges));
        for (width, height) in [(210.0, 120.0), (190.0, 95.0)] {
            let before = fixture.toplevels.row_data(0).unwrap();
            let grown = (width - before.width, height - before.height);
            fixture.change(0, |toplevel| (toplevel.width, toplevel.height) = (width, height));
            let moved = fixture.take().iter().fold((0.0, 0.0), |sum, call| match call {
                Dragged(1, x, y) => (sum.0 + x, sum.1 + y),
                _ => sum,
            });
            assert_eq!(moved, (-grown.0 * left, -grown.1 * top), "edges {edges}, {width} by {height}");
        }
    }
}

/// A window that moves up or down tells where it is as well, and the lowest place that can be told is
/// zero.
fn position_from_top_and_lowest_stacking() {
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.ui.set_desk_y(25.0);
    assert_eq!(fixture.take(), [ItemMoved(1, FIRST.0, FIRST.1 + 25.0)]);
    fixture.ui.set_stacking(0);
    assert_eq!(fixture.take(), [ItemStacked(1, 0)]);
}

/// Keys end at the item, also Tab, by which Slint would move the focus on. The item says whether it
/// has the keyboard, takes it when asked to, and leaves it where it is when its window stops being the
/// active one.
fn keyboard_as_the_ui_sees_it() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.ui.set_focus_asked(1);
    fixture.settle();
    assert_eq!(fixture.ui.get_focused(), 1);
    let tab: SharedString = KeyName::Tab.into();
    for text in [tab.as_str(), "a"] {
        fixture.key(text, true);
        fixture.key(text, false);
        assert_eq!(fixture.take(), [Key(text.into(), true), Key(text.into(), false)]);
    }
    assert_eq!(fixture.ui.get_focused(), 1);

    fixture.change(1, |toplevel| toplevel.activated = true);
    assert_eq!(fixture.ui.get_focused(), 2);
    fixture.ui.invoke_focus_elsewhere();
    fixture.take();
    fixture.change(1, |toplevel| toplevel.activated = false);
    assert_eq!(fixture.ui.get_focused(), 0, "taken by a window that is not active anymore");
    fixture.key("a", true);
    assert_eq!(fixture.take(), []);
}

/// The same as in `click_that_activates_the_window_before`, with a window that got the keyboard by
/// being activated after a click on the other one.
fn click_that_activates_the_window_before_again() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.change(0, |toplevel| toplevel.activated = true);
    assert_eq!(fixture.ui.get_focused(), 1);
    // The compositor activates the second one with the click, and the UI the first one again: for the
    // items nothing has changed.
    fixture.press(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.release(SECOND, 5.0, 6.0, PointerEventButton::Left);
    fixture.settle();
    assert_eq!(fixture.ui.get_focused(), 1);
}

/// The end of a held press does not choose from a menu below many views of other popups, and takes
/// whichever corner of the window is left.
fn held_press_with_many_popups_ends() {
    for above in (0..=8).chain([15, 16, 24, 32, 40, 48, 56, 62]) {
        let mut with_menu = toplevel(1);
        let mut views = vec![view(0.0, 0.0, 200.0, 100.0, false), view(20.0, 20.0, 180.0, 80.0, true)];
        views.resize(2 + above, view(50.0, 50.0, 10.0, 10.0, true));
        with_menu.views = ModelRc::new(VecModel::from(views));
        let fixture = Fixture::new(vec![with_menu]);
        two_fingers(&fixture);
        mock_elapsed_time(Duration::from_millis(500));
        // The farthest corner, at the bottom right, is on the menu.
        assert_eq!(fixture.take()[0], PointerMoved(1, 199.0, 0.0), "{above} views above the menu");
    }

    let mut with_menus = toplevel(1);
    // The nearest corner is the only one without a menu.
    with_menus.views = ModelRc::new(VecModel::from(vec![
        view(0.0, 0.0, 200.0, 100.0, false),
        view(0.0, 60.0, 200.0, 60.0, true),
        view(150.0, 0.0, 60.0, 50.0, true),
    ]));
    let fixture = Fixture::new(vec![with_menus]);
    two_fingers(&fixture);
    mock_elapsed_time(Duration::from_millis(500));
    assert_eq!(fixture.take(), [PointerMoved(1, 0.0, 0.0), PointerButton(LEFT, false), PointerLeft]);
}

/// A finger drags something to another toplevel, where a second one lands again: nothing is dropped,
/// neither then nor when the press is given up. A window that is moved or resized is let go of at once.
fn second_finger_during_a_drag_a_move_and_a_resize() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    finger_moves_to_another_toplevel(&fixture, true);
    fixture.touch(1, TouchPhase::Started, FIRST, 150.0, 60.0);
    assert_eq!(buttons(fixture.take()), [], "dropped by the second finger");
    mock_elapsed_time(Duration::from_millis(500));
    assert_eq!(fixture.take(), [PointerLeft, PointerButton(LEFT, false), PointerLeft]);

    for moving in [true, false] {
        let fixture = Fixture::new(vec![toplevel(1)]);
        fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
        fixture.change(0, |toplevel| (toplevel.moving, toplevel.resizing) = (moving, !moving));
        fixture.take();
        fixture.touch(1, TouchPhase::Started, FIRST, 150.0, 60.0);
        assert_eq!(buttons(fixture.take()), [PointerButton(LEFT, false)], "moving: {moving}");
    }
}

/// A gesture of two fingers says nothing about the next two, which may move together as far as they
/// like. After one, a tap further down is not the finger that was there before.
fn fingers_after_a_gesture() {
    let pinch = |fixture: &Fixture| {
        fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
        fixture.touch(1, TouchPhase::Started, FIRST, 30.0, 300.0);
        fixture.touch(1, TouchPhase::Moved, FIRST, 30.0, 330.0);
    };
    let fixture = Fixture::new(vec![toplevel(1)]);
    pinch(&fixture);
    fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 330.0);
    fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
    fixture.take();
    two_fingers_move_on(&fixture);

    let fixture = Fixture::new(vec![toplevel(1)]);
    pinch(&fixture);
    fixture.touch(0, TouchPhase::Ended, FIRST, 30.0, 40.0);
    fixture.touch(1, TouchPhase::Ended, FIRST, 30.0, 330.0);
    fixture.take();
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 90.0);
    assert_eq!(buttons(fixture.take()), [PointerButton(LEFT, false), PointerButton(LEFT, true)]);
}

/// Two fingers move by 60 pixels, and the second lifts: the press of the first goes on.
fn two_fingers_move_on(fixture: &Fixture) {
    two_fingers(fixture);
    for step in 1..=12 {
        let x = 5.0 * step as f32;
        fixture.touch(0, TouchPhase::Moved, FIRST, 30.0 + x, 40.0);
        fixture.touch(1, TouchPhase::Moved, FIRST, 150.0 + x, 60.0);
    }
    fixture.touch(1, TouchPhase::Ended, FIRST, 210.0, 60.0);
    assert_eq!(fixture.take(), [PointerMoved(1, 90.0, 40.0)]);
}

/// Moves the row of a toplevel, as a sorted model does: the toplevel stays and gets another item.
fn move_row(fixture: &Fixture, from: usize, to: usize) {
    let toplevel = fixture.toplevels.remove(from);
    fixture.toplevels.insert(to, toplevel);
    fixture.settle();
}

fn count(calls: &[Call], call: Call) -> usize {
    calls.iter().filter(|told| **told == call).count()
}

/// Slint tells no item when the pointer goes on from an item that is gone to where none is: the pointer
/// has left when the item goes.
fn pointer_leaves_an_item_whose_row_moved() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.move_to(SECOND, 37.0, 69.0);
    assert_eq!(fixture.take(), [PointerMoved(2, 37.0, 69.0)]);
    move_row(&fixture, 1, 0);
    assert_eq!(count(&fixture.take(), PointerLeft), 1);
    fixture.move_to(SECOND, 316.0, 150.0);
    assert_eq!(fixture.take(), [], "where no item is");
    fixture.move_to(FIRST, 5.0, 6.0);
    assert_eq!(fixture.take(), [PointerMoved(2, 5.0, 6.0)]);
    fixture.move_to(SECOND, 316.0, 150.0);
    assert_eq!(fixture.take(), [PointerLeft]);

    // The item of another toplevel goes: the pointer stays.
    fixture.move_to(FIRST, 5.0, 6.0);
    fixture.take();
    move_row(&fixture, 1, 1);
    assert_eq!(count(&fixture.take(), PointerLeft), 0);

    // The only item there is.
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.move_to(FIRST, 37.0, 69.0);
    fixture.take();
    move_row(&fixture, 0, 0);
    assert_eq!(count(&fixture.take(), PointerLeft), 1);
    mock_elapsed_time(Duration::from_secs(2));
    assert_eq!(fixture.take(), []);

    // After a tap, for which the leave waits. It comes once.
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.touch(0, TouchPhase::Started, SECOND, 37.0, 69.0);
    fixture.touch(0, TouchPhase::Ended, SECOND, 37.0, 69.0);
    assert_eq!(count(&fixture.take(), PointerLeft), 0);
    move_row(&fixture, 1, 0);
    let mut calls = fixture.take();
    mock_elapsed_time(Duration::from_secs(2));
    calls.extend(fixture.take());
    assert_eq!(count(&calls, PointerLeft), 1, "{calls:?}");

    // A second item of the toplevel is made while the first has the pointer.
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.move_to(FIRST, 37.0, 69.0);
    fixture.take();
    fixture.ui.set_twin(true);
    assert_eq!(count(&fixture.take(), PointerLeft), 0);
    fixture.move_to(FIRST, 37.0, 250.0);
    assert_eq!(fixture.take(), [PointerLeft]);
}

/// The item with the keyboard goes while its toplevel stays: the keys that are down are told to be up, as
/// no item would release them. The new item does not take the keyboard for that, which is for the UI to
/// decide (`focus-on-create`).
fn keys_of_an_item_whose_row_moved() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.change(0, |toplevel| toplevel.activated = true);
    fixture.key("a", true);
    assert_eq!(fixture.take(), [Key("a".into(), true)]);
    move_row(&fixture, 0, 1);
    let calls = fixture.take();
    assert_eq!(count(&calls, KeysReleased), 1, "{calls:?}");
    assert!(!calls.contains(&Activate(1)), "{calls:?}");
    fixture.key("a", false);
    fixture.key("b", true);
    fixture.key("b", false);
    assert_eq!(fixture.take(), [], "no item has the keyboard");
    // They are told to be up once.
    move_row(&fixture, 1, 0);
    move_row(&fixture, 0, 0);
    assert_eq!(count(&fixture.take(), KeysReleased), 0);

    // The row of another toplevel changes nothing.
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.change(0, |toplevel| toplevel.activated = true);
    fixture.key("b", true);
    fixture.take();
    move_row(&fixture, 1, 1);
    assert_eq!(count(&fixture.take(), KeysReleased), 0);
    fixture.key("b", false);
    assert_eq!(fixture.take(), [Key("b".into(), false)]);

    // With `focus-on-create` the new item takes the keyboard, and the key that is down is released there.
    let fixture = Fixture::created(vec![toplevel(1), toplevel(2)], |ui| ui.set_focus_on_create(true));
    fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
    fixture.key("a", true);
    assert_eq!(fixture.take().last(), Some(&Key("a".into(), true)));
    move_row(&fixture, 0, 1);
    let calls = fixture.take();
    assert!(calls.contains(&Activate(1)), "{calls:?}");
    fixture.key("a", false);
    let calls = [calls, fixture.take()].concat();
    assert!(calls.contains(&KeysReleased) || calls.contains(&Key("a".into(), false)), "{calls:?}");

    // A second item of the toplevel is made while the first has the keyboard.
    let fixture = Fixture::new(vec![toplevel(1)]);
    fixture.change(0, |toplevel| toplevel.activated = true);
    fixture.key("a", true);
    fixture.take();
    fixture.ui.set_twin(true);
    assert_eq!(fixture.take().iter().filter(|call| !matches!(call, ItemMoved(..))).count(), 0);
    fixture.key("a", false);
    assert_eq!(fixture.take(), [Key("a".into(), false)]);
}

/// The item with the keyboard goes and none is left to notice, the UI gives the focus to something else,
/// and only then the toplevel gets an item again, as in a UI that filters its windows: that item does not
/// take the keyboard, and what is typed stays with the UI.
fn item_made_again_leaves_the_keyboard_alone() {
    // Whether the toplevel was the active one or only clicked, and with another item left or none.
    for (active, others) in [(false, false), (true, false), (false, true), (true, true)] {
        let case = format!("active: {active}, others: {others}");
        let mut toplevels = vec![toplevel(1)];
        toplevels.extend(others.then(|| toplevel(2)));
        let fixture = Fixture::new(toplevels);
        if active {
            fixture.change(0, |toplevel| toplevel.activated = true);
        }
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.release(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.key("a", true);
        assert_eq!(fixture.take().last(), Some(&Key("a".into(), true)), "{case}");
        let row = fixture.toplevels.remove(0);
        fixture.settle();
        fixture.ui.invoke_focus_elsewhere();
        fixture.settle();
        fixture.key("a", false);
        mock_elapsed_time(Duration::from_secs(2));
        let mut calls = fixture.take();
        fixture.toplevels.push(row);
        fixture.settle();
        mock_elapsed_time(Duration::from_secs(2));
        calls.extend(fixture.take());
        assert!(!calls.contains(&Activate(1)), "{case}: {calls:?}");
        assert!(count(&calls, KeysReleased) <= 1, "{case}: {calls:?}");
        fixture.key("b", true);
        fixture.key("b", false);
        assert_eq!(fixture.take(), [], "{case}: a key of the UI");
    }
}

/// One of two buttons is up, after which Slint follows the pointer for no item, and the item below the
/// pointer goes: the other button is released then, as its release may reach no item.
fn button_adrift_of_an_item_whose_row_moved() {
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.move_to(SECOND, 97.0, 76.0);
    fixture.press(SECOND, 97.0, 76.0, PointerEventButton::Left);
    fixture.press(SECOND, 97.0, 76.0, PointerEventButton::Back);
    fixture.release(SECOND, 97.0, 76.0, PointerEventButton::Left);
    assert_eq!(buttons(fixture.take()).last(), Some(&PointerButton(LEFT, false)));
    move_row(&fixture, 1, 0);
    let mut calls = fixture.take();
    fixture.move_to(FIRST, 151.0, -18.0);
    fixture.release(FIRST, 151.0, -18.0, PointerEventButton::Back);
    fixture.move_to(FIRST, 20.0, 20.0);
    calls.extend(fixture.take());
    assert_eq!(buttons(calls.clone()), [PointerButton(BACK, false)], "{calls:?}");
    assert_eq!(calls.last(), Some(&PointerMoved(2, 20.0, 20.0)));
}

/// The new item of a window that is moved or resized has not got the press, and so does not know where
/// the window is held: it leaves the window where it is.
fn moved_window_whose_row_moved_does_not_jump() {
    let grip = |calls: &[Call]| calls.iter().any(|call| matches!(call, Dragged(..) | ResizeDragged(..)));
    // With a button adrift, the pointer is reported to the item below it.
    for moving in [true, false] {
        let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
        fixture.move_to(FIRST, 30.0, 40.0);
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Left);
        fixture.press(FIRST, 30.0, 40.0, PointerEventButton::Right);
        fixture.change(0, |toplevel| (toplevel.moving, toplevel.resizing) = (moving, !moving));
        fixture.move_to(FIRST, 35.0, 40.0);
        assert!(grip(&fixture.take()), "the item with the press, moving: {moving}");
        fixture.release(FIRST, 35.0, 40.0, PointerEventButton::Right);
        fixture.take();
        move_row(&fixture, 0, 1);
        fixture.take();
        fixture.move_to(SECOND, 50.0, 60.0);
        fixture.move_to(SECOND, 55.0, 65.0);
        let calls = fixture.take();
        assert!(!grip(&calls), "moving: {moving}, {calls:?}");
    }
    // While a press is held back for a second finger, the finger that is left is a new press for Slint.
    let fixture = Fixture::new(vec![toplevel(1), toplevel(2)]);
    fixture.touch(0, TouchPhase::Started, FIRST, 30.0, 40.0);
    fixture.touch(1, TouchPhase::Started, FIRST, 150.0, 300.0);
    fixture.change(0, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 10));
    fixture.take();
    move_row(&fixture, 0, 1);
    fixture.touch(1, TouchPhase::Ended, FIRST, 150.0, 300.0);
    fixture.touch(0, TouchPhase::Moved, SECOND, 50.0, 60.0);
    fixture.touch(0, TouchPhase::Moved, SECOND, 55.0, 65.0);
    let calls = fixture.take();
    assert!(!grip(&calls), "{calls:?}");
}

const TESTS: &[(&str, fn())] = &[
    ("keys_while_clipped_away", keys_while_clipped_away),
    ("keys_while_out_of_the_window", keys_while_out_of_the_window),
    ("inactive_while_clipped_away", inactive_while_clipped_away),
    ("pointer_while_clipped_away", pointer_while_clipped_away),
    ("held_key_while_clipped_away", held_key_while_clipped_away),
    ("tab_while_clipped_away", tab_while_clipped_away),
    ("clipped_away_after_its_creation", clipped_away_after_its_creation),
    ("clipped_away_without_the_keyboard", clipped_away_without_the_keyboard),
    ("press_beside_the_window_with_the_keyboard", press_beside_the_window_with_the_keyboard),
    ("window_in_a_list_is_scrolled_to", window_in_a_list_is_scrolled_to),
    ("click_and_motion", click_and_motion),
    ("other_buttons", other_buttons),
    ("positions_with_a_popup", positions_with_a_popup),
    ("wheel", wheel),
    ("keys", keys),
    ("focus", focus),
    ("focus_and_input_methods", focus_and_input_methods),
    ("modifiers_go_along_with_the_focus", modifiers_go_along_with_the_focus),
    ("modifiers_are_not_pressed_again", modifiers_are_not_pressed_again),
    ("both_keys_of_a_modifier", both_keys_of_a_modifier),
    ("modifiers_that_go_without_a_release", modifiers_that_go_without_a_release),
    ("modifiers_and_the_next_focus", modifiers_and_the_next_focus),
    ("modifiers_go_along_without_a_click", modifiers_go_along_without_a_click),
    ("held_key_does_not_go_along", held_key_does_not_go_along),
    ("more_modifiers_without_a_click", more_modifiers_without_a_click),
    ("modifiers_and_input_methods", modifiers_and_input_methods),
    ("modifiers_go_along_with_the_wheel", modifiers_go_along_with_the_wheel),
    ("wheel_without_the_keyboard_presses_nothing", wheel_without_the_keyboard_presses_nothing),
    ("modifiers_go_along_after_minimizing", modifiers_go_along_after_minimizing),
    ("modifiers_where_the_focus_stays", modifiers_where_the_focus_stays),
    ("position_and_stacking", position_and_stacking),
    ("moving", moving),
    ("moving_is_up_to_the_ui", moving_is_up_to_the_ui),
    ("resizing", resizing),
    ("resizing_away_from_the_origin", resizing_away_from_the_origin),
    ("resizing_after_the_last_motion", resizing_after_the_last_motion),
    ("moving_after_the_last_motion", moving_after_the_last_motion),
    ("moving_after_the_last_motion_is_up_to_the_ui", moving_after_the_last_motion_is_up_to_the_ui),
    ("moves_and_resizes_that_begin_with_nothing_to_tell", moves_and_resizes_that_begin_with_nothing_to_tell),
    ("second_finger_does_not_click", second_finger_does_not_click),
    ("first_finger_is_lifted", first_finger_is_lifted),
    ("held_press_ends", held_press_ends),
    ("held_press_of_a_closed_toplevel", held_press_of_a_closed_toplevel),
    ("finger_moves_on_during_a_drag", finger_moves_on_during_a_drag),
    ("finger_moves_on_without_a_drag", finger_moves_on_without_a_drag),
    ("held_press_on_a_menu_ends", held_press_on_a_menu_ends),
    ("held_press_on_a_large_menu_ends", held_press_on_a_large_menu_ends),
    ("press_that_closes_a_menu_is_released_once", press_that_closes_a_menu_is_released_once),
    ("second_finger_after_a_cancelled_press", second_finger_after_a_cancelled_press),
    ("two_buttons", two_buttons),
    ("cancelled_drag_drops_nothing", cancelled_drag_drops_nothing),
    ("panning_is_no_click", panning_is_no_click),
    ("resize_in_a_scaled_item", resize_in_a_scaled_item),
    ("pointer_in_two_items_of_a_toplevel", pointer_in_two_items_of_a_toplevel),
    ("keyboard_in_two_items_of_a_toplevel", keyboard_in_two_items_of_a_toplevel),
    ("second_button_goes_up_elsewhere", second_button_goes_up_elsewhere),
    ("drag_from_a_closed_toplevel_goes_on", drag_from_a_closed_toplevel_goes_on),
    ("press_of_an_item_that_goes", press_of_an_item_that_goes),
    ("press_of_an_item_that_is_made_anew", press_of_an_item_that_is_made_anew),
    ("second_button_of_an_item_that_goes", second_button_of_an_item_that_goes),
    ("window_below_a_button_that_is_adrift_goes", window_below_a_button_that_is_adrift_goes),
    ("window_that_was_resized_goes_below_the_pointer", window_that_was_resized_goes_below_the_pointer),
    ("pointer_stays_when_another_window_goes", pointer_stays_when_another_window_goes),
    ("drag_from_a_closed_toplevel_is_not_dropped", drag_from_a_closed_toplevel_is_not_dropped),
    ("press_beside_the_items", press_beside_the_items),
    ("another_button_during_a_resize", another_button_during_a_resize),
    ("another_button_during_a_move", another_button_during_a_move),
    ("wheel_over_a_window_that_just_came", wheel_over_a_window_that_just_came),
    ("wheel_over_a_panel_above", wheel_over_a_panel_above),
    ("wheel_after_a_held_press", wheel_after_a_held_press),
    ("click_that_activates_the_window_before", click_that_activates_the_window_before),
    ("finger_of_a_closed_toplevel_lifts_elsewhere", finger_of_a_closed_toplevel_lifts_elsewhere),
    ("held_press_is_over_with_its_release", held_press_is_over_with_its_release),
    ("held_press_is_released_over_another_toplevel", held_press_is_released_over_another_toplevel),
    ("held_press_of_a_closed_toplevel_ends_once", held_press_of_a_closed_toplevel_ends_once),
    ("lift_over_a_toplevel_during_a_held_press", lift_over_a_toplevel_during_a_held_press),
    ("second_finger_during_a_drag_from_a_closed_toplevel", second_finger_during_a_drag_from_a_closed_toplevel),
    ("next_finger_after_a_closed_toplevel", next_finger_after_a_closed_toplevel),
    ("tap_after_a_second_finger_beside_the_window", tap_after_a_second_finger_beside_the_window),
    ("tap_after_more_fingers_during_a_held_press", tap_after_more_fingers_during_a_held_press),
    ("held_press_ends_elsewhere_beside_a_menu", held_press_ends_elsewhere_beside_a_menu),
    ("wheel_after_a_resize_with_two_buttons", wheel_after_a_resize_with_two_buttons),
    ("window_that_is_resized_goes_beside_the_pointer", window_that_is_resized_goes_beside_the_pointer),
    ("pointer_goes_back_to_a_window_that_is_moved", pointer_goes_back_to_a_window_that_is_moved),
    ("smaller_window_follows_away_from_the_wheel", smaller_window_follows_away_from_the_wheel),
    ("two_fingers_move_together", two_fingers_move_together),
    ("pinch_with_a_finger_beside_the_window", pinch_with_a_finger_beside_the_window),
    ("gesture_ends_without_a_motion", gesture_ends_without_a_motion),
    ("tap_after_the_application_closed_a_menu", tap_after_the_application_closed_a_menu),
    ("brief_second_finger_is_no_press", brief_second_finger_is_no_press),
    ("views_are_drawn_where_the_model_says", views_are_drawn_where_the_model_says),
    ("names_and_picture_of_the_cursor", names_and_picture_of_the_cursor),
    ("picture_of_a_drag", picture_of_a_drag),
    ("pictures_on_whole_pixels", pictures_on_whole_pixels),
    ("resizing_by_each_edge", resizing_by_each_edge),
    ("position_from_top_and_lowest_stacking", position_from_top_and_lowest_stacking),
    ("keyboard_as_the_ui_sees_it", keyboard_as_the_ui_sees_it),
    ("click_that_activates_the_window_before_again", click_that_activates_the_window_before_again),
    ("held_press_with_many_popups_ends", held_press_with_many_popups_ends),
    ("second_finger_during_a_drag_a_move_and_a_resize", second_finger_during_a_drag_a_move_and_a_resize),
    ("fingers_after_a_gesture", fingers_after_a_gesture),
    ("double_tap_without_a_leave", double_tap_without_a_leave),
    ("double_tap_is_a_double_click_in_slint", double_tap_is_a_double_click_in_slint),
    ("tap_elsewhere_after_a_tap", tap_elsewhere_after_a_tap),
    ("window_goes_after_a_tap", window_goes_after_a_tap),
    ("window_is_minimized_after_a_tap", window_is_minimized_after_a_tap),
    ("mouse_leaves_at_once", mouse_leaves_at_once),
    ("mouse_after_a_tap", mouse_after_a_tap),
    ("second_finger_after_a_tap", second_finger_after_a_tap),
    ("gesture_after_a_tap", gesture_after_a_tap),
    ("no_tap_leaves_at_once", no_tap_leaves_at_once),
    ("tap_beside_a_finger_on_a_flickable", tap_beside_a_finger_on_a_flickable),
    ("menu_and_a_double_tap", menu_and_a_double_tap),
    ("pointer_leaves_an_item_whose_row_moved", pointer_leaves_an_item_whose_row_moved),
    ("keys_of_an_item_whose_row_moved", keys_of_an_item_whose_row_moved),
    ("item_made_again_leaves_the_keyboard_alone", item_made_again_leaves_the_keyboard_alone),
    ("button_adrift_of_an_item_whose_row_moved", button_adrift_of_an_item_whose_row_moved),
    ("moved_window_whose_row_moved_does_not_jump", moved_window_whose_row_moved_does_not_jump),
    ("random_input", random_input::random_input),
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
