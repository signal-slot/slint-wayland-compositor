//! Tests of how the example handles windows, without a screen, a compositor or a client: the
//! toplevels are made up, window events are sent to the example's window on Slint's testing
//! backend, and what it calls in `WaylandCompositor` is compared with what it should.
//!
//! `cargo test -p minimal --test windows` runs all of them, with `-- <part of a name>` only
//! those whose name contains the argument.
//!
//! Nothing answers what the example asks for by itself: a test says when a toplevel becomes
//! active or maximized, and when its client draws in another size.

slint::include_modules!();

mod more_windows;
mod on_screen_keyboard;

use std::cell::RefCell;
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
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, VecModel};
use slint_wayland_compositor::ui::{WaylandToplevel, WaylandView};

/// The size of the example's window. Its desk ends above the task bar, which is 44 high.
const SCREEN: (f32, f32) = (1280.0, 800.0);
const DESK: (f32, f32) = (SCREEN.0, SCREEN.1 - 44.0);
/// The height of the title bar of a window that does not draw its own.
const BAR: f32 = 28.0;

/// A toplevel of this size that the example draws a title bar for.
fn toplevel(id: i32, width: f32, height: f32) -> WaylandToplevel {
    let mut toplevel =
        WaylandToplevel { id, title: format!("Client {id}").into(), server_decorated: true, ..Default::default() };
    resize(&mut toplevel, width, height);
    toplevel
}

/// The client draws in this size.
fn resize(toplevel: &mut WaylandToplevel, width: f32, height: f32) {
    let view = WaylandView { width, height, ..Default::default() };
    (toplevel.width, toplevel.height) = (width, height);
    (toplevel.input_width, toplevel.input_height) = (width, height);
    toplevel.views = ModelRc::new(VecModel::from(vec![view]));
}

struct Fixture {
    ui: MainWindow,
    toplevels: Rc<VecModel<WaylandToplevel>>,
    /// Where the content of each toplevel is in the window, as told last.
    positions: Rc<RefCell<HashMap<i32, (f32, f32)>>>,
    /// Higher is nearer to the user.
    stacking: Rc<RefCell<HashMap<i32, i32>>>,
    /// The sizes asked for.
    resizes: Rc<RefCell<Vec<(i32, f32, f32)>>>,
    /// The toplevels the pointer was told to be on.
    pointed: Rc<RefCell<Vec<i32>>>,
}

impl Fixture {
    fn new() -> Self {
        let ui = MainWindow::new().unwrap();
        let toplevels = Rc::new(VecModel::<WaylandToplevel>::default());
        let (positions, stacking) = (Rc::<RefCell<HashMap<_, _>>>::default(), Rc::<RefCell<HashMap<_, _>>>::default());
        let (resizes, pointed) = (Rc::<RefCell<Vec<_>>>::default(), Rc::<RefCell<Vec<_>>>::default());

        let global = ui.global::<WaylandCompositor>();
        let told = positions.clone();
        global.on_item_moved(move |id, x, y| {
            told.borrow_mut().insert(id, (x, y));
        });
        let told = stacking.clone();
        global.on_item_stacked(move |id, z| {
            told.borrow_mut().insert(id, z);
        });
        let told = resizes.clone();
        global.on_resize(move |id, width, height| told.borrow_mut().push((id, width, height)));
        let told = pointed.clone();
        global.on_pointer_moved(move |id, _, _| told.borrow_mut().push(id));

        global.set_toplevels(ModelRc::from(toplevels.clone()));
        ui.window().set_size(LogicalSize::new(SCREEN.0, SCREEN.1));
        ui.show().unwrap();
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));

        let fixture = Self { ui, toplevels, positions, stacking, resizes, pointed };
        fixture.settle();
        fixture
    }

    /// Has Slint create items and run `changed` callbacks.
    fn settle(&self) {
        // One callback can change what another one waits for.
        for _ in 0..3 {
            mock_elapsed_time(Duration::ZERO);
        }
    }

    fn row(&self, id: i32) -> usize {
        self.toplevels.iter().position(|toplevel| toplevel.id == id).unwrap()
    }

    /// Changes a toplevel the way the compositor does: its row is replaced, the item stays.
    fn change(&self, id: i32, change: impl FnOnce(&mut WaylandToplevel)) {
        let row = self.row(id);
        let mut toplevel = self.toplevels.row_data(row).unwrap();
        change(&mut toplevel);
        self.toplevels.set_row_data(row, toplevel);
        self.settle();
    }

    /// A new window, which is the active one, as the compositor has it.
    fn open(&self, mut toplevel: WaylandToplevel) {
        for other in self.toplevels.iter().filter(|other| other.activated).collect::<Vec<_>>() {
            self.change(other.id, |other| other.activated = false);
        }
        toplevel.activated = true;
        self.toplevels.push(toplevel);
        self.settle();
    }

    /// The client draws in this size.
    fn draw(&self, id: i32, width: f32, height: f32) {
        self.change(id, |toplevel| resize(toplevel, width, height));
    }

    fn maximize(&self, id: i32, maximized: bool) {
        self.change(id, |toplevel| toplevel.maximized = maximized);
    }

    /// Where the top left corner of the frame of a decorated window is.
    fn frame(&self, id: i32) -> (f32, f32) {
        let (x, y) = self.positions.borrow()[&id];
        (x, y - BAR)
    }

    fn last_resize(&self) -> (i32, f32, f32) {
        *self.resizes.borrow().last().expect("no size was asked for")
    }

    fn send(&self, event: WindowEvent) {
        self.ui.window().dispatch_event(event);
        self.settle();
    }

    fn pointer(&self, x: f32, y: f32) {
        self.send(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
    }

    fn press(&self, x: f32, y: f32) {
        self.pointer(x, y);
        let position = LogicalPosition::new(x, y);
        self.send(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    }

    fn release(&self, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        self.send(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    }

    fn click(&self, x: f32, y: f32) {
        self.press(x, y);
        self.release(x, y);
    }

    fn touch(&self, finger: i32, phase: TouchPhase, (x, y): (f32, f32)) {
        self.send(WindowEvent::internal(InternalEvent::Touch {
            id: finger,
            position: LogicalPoint::new(x, y),
            phase,
            event_time: None,
            history: Default::default(),
        }));
    }

    /// Clicks on the entry of a toplevel in the task bar.
    fn click_task(&self, id: i32) {
        let (x, y) = self.position_of(&format!("Client {id}"), DESK.1);
        self.click(x, y);
    }

    /// The middle of the first text that is further down than `bottom`.
    fn position_of(&self, label: &str, bottom: f32) -> (f32, f32) {
        fn find(item: ItemRc, label: &str, bottom: f32) -> Option<(f32, f32)> {
            if item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label) {
                let middle = item.map_to_window(item.geometry().center());
                if middle.y > bottom {
                    return Some((middle.x, middle.y));
                }
            }
            let mut child = item.first_child();
            while let Some(item) = child {
                child = item.next_sibling();
                if let Some(found) = find(item, label, bottom) {
                    return Some(found);
                }
            }
            None
        }
        let root = ItemRc::new_root(WindowInner::from_pub(self.ui.window()).component());
        find(root, label, bottom).unwrap_or_else(|| panic!("there is no {label:?}"))
    }

    /// Does what a screen reader does with the thing that is shown with this role and label.
    fn accessible_action(&self, role: AccessibleRole, label: &str) {
        fn find(item: ItemRc, role: AccessibleRole, label: &str) -> Option<ItemRc> {
            if item.is_visible()
                && item.accessible_role() == role
                && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
            {
                return Some(item);
            }
            std::iter::successors(item.first_child(), ItemRc::next_sibling).find_map(|child| find(child, role, label))
        }
        let root = ItemRc::new_root(WindowInner::from_pub(self.ui.window()).component());
        let item = find(root, role, label).unwrap_or_else(|| panic!("there is no {role:?} {label:?}"));
        item.accessible_action(&AccessibilityAction::Default);
        self.settle();
    }

    fn above(&self, upper: i32, lower: i32) -> bool {
        let stacking = self.stacking.borrow();
        stacking[&upper] > stacking[&lower]
    }
}

fn screen_reader_finds_and_activates_windows() {
    let fixture = Fixture::new();
    let calls = pressed_buttons(&fixture);
    let global = fixture.ui.global::<WaylandCompositor>();
    let told = calls.clone();
    global.on_activate(move |id| told.borrow_mut().push(("activate", id)));
    let told = calls.clone();
    global.on_launch_program(move |_, _| told.borrow_mut().push(("launch", 0)));
    let told = calls.clone();
    global.on_commit_text(move |text| told.borrow_mut().push(("type", i32::from(text == "q"))));
    let told = calls.clone();
    global.on_key(move |_, pressed| told.borrow_mut().push(("key", i32::from(pressed))));
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.open(toplevel(2, 320.0, 240.0));
    let act = |role, label: &str| {
        calls.borrow_mut().clear();
        fixture.accessible_action(role, label);
        calls.take()
    };

    // The window itself, named by its title. It gets the keys, and is raised once it is active.
    assert_eq!(act(AccessibleRole::Groupbox, "Client 1"), [("activate", 1)]);
    fixture.change(2, |toplevel| toplevel.activated = false);
    fixture.change(1, |toplevel| toplevel.activated = true);
    assert!(fixture.above(1, 2));
    calls.borrow_mut().clear();
    fixture.send(WindowEvent::KeyPressed { text: "a".into() });
    assert_eq!(calls.take(), [("key", 1)]);

    // Its entry in the task bar and the buttons of the title bar.
    assert_eq!(act(AccessibleRole::Button, "Client 2"), [("activate", 2)]);
    for (label, call) in [("Minimize", "minimize"), ("Maximize", "maximize"), ("Close", "close")] {
        assert_eq!(act(AccessibleRole::Button, &format!("{label} Client 1")), [(call, 1)]);
    }
    assert_eq!(act(AccessibleRole::Button, "Start weston-terminal"), [("launch", 0)]);

    fixture.ui.global::<WaylandCompositor>().set_text_input_active(true);
    fixture.settle();
    assert_eq!(act(AccessibleRole::Button, "q"), [("type", 1)]);

    // Without a title the application id is the name.
    fixture.change(1, |toplevel| (toplevel.title, toplevel.app_id) = ("".into(), "org.example.App".into()));
    assert_eq!(act(AccessibleRole::Groupbox, "org.example.App"), [("activate", 1)]);
}

/// scripts/smoke-test.sh goes by this place.
fn small_first_window() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    assert_eq!(fixture.frame(1), (48.0, 48.0));
    // The cascade goes on for the next one.
    fixture.open(toplevel(2, 320.0, 240.0));
    assert_eq!(fixture.frame(2), (84.0, 84.0));
}

fn large_window_is_moved_inside() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 1260.0, 700.0));
    assert_eq!(fixture.frame(1), (DESK.0 - 1260.0, DESK.1 - 700.0 - BAR));
    // One that only reaches over the bottom edge keeps its place from left to right.
    fixture.open(toplevel(2, 320.0, 700.0));
    assert_eq!(fixture.frame(2), (84.0, DESK.1 - 700.0 - BAR));
    // Without a title bar of ours there is none to count.
    let mut own = toplevel(3, 1250.0, 750.0);
    own.server_decorated = false;
    fixture.open(own);
    assert_eq!(fixture.positions.borrow()[&3], (30.0, 6.0));
}

fn window_larger_than_the_desk() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 1500.0, 900.0));
    assert_eq!(fixture.frame(1), (0.0, 0.0));
}

/// What the buttons of title bars have called, in order.
fn pressed_buttons(fixture: &Fixture) -> Rc<RefCell<Vec<(&'static str, i32)>>> {
    let pressed = Rc::<RefCell<Vec<_>>>::default();
    let global = fixture.ui.global::<WaylandCompositor>();
    let told = pressed.clone();
    global.on_set_minimized(move |id, _| told.borrow_mut().push(("minimize", id)));
    let told = pressed.clone();
    global.on_set_maximized(move |id, _| told.borrow_mut().push(("maximize", id)));
    let told = pressed.clone();
    global.on_close(move |id| told.borrow_mut().push(("close", id)));
    pressed
}

/// Clicks where the three buttons are in a title bar that ends at `end`, and expects them.
fn assert_buttons(fixture: &Fixture, pressed: &RefCell<Vec<(&'static str, i32)>>, id: i32, end: f32) {
    let y = fixture.frame(id).1 + BAR / 2.0;
    for (from_end, button) in [(63.0, "minimize"), (39.0, "maximize"), (15.0, "close")] {
        pressed.borrow_mut().clear();
        fixture.click(end - from_end, y);
        assert_eq!(*pressed.borrow(), [(button, id)], "{button} of a title bar that ends at {end}");
    }
}

fn buttons_of_a_window_that_fits_are_at_its_right_edge() {
    let fixture = Fixture::new();
    let pressed = pressed_buttons(&fixture);
    fixture.open(toplevel(1, 320.0, 240.0));
    assert_buttons(&fixture, &pressed, 1, 48.0 + 320.0);
    // Narrower than the least width of a title bar.
    fixture.draw(1, 100.0, 240.0);
    assert_buttons(&fixture, &pressed, 1, 48.0 + 100.0);
}

fn buttons_of_a_wide_window_are_on_the_screen() {
    let fixture = Fixture::new();
    let pressed = pressed_buttons(&fixture);
    fixture.open(toplevel(1, 1600.0, 1000.0));
    assert_eq!(fixture.frame(1), (0.0, 0.0));
    assert_buttons(&fixture, &pressed, 1, DESK.0);

    // Restored from maximized, where it is as wide as the desk.
    fixture.maximize(1, true);
    fixture.draw(1, DESK.0, DESK.1 - BAR);
    assert_buttons(&fixture, &pressed, 1, DESK.0);
    fixture.maximize(1, false);
    fixture.draw(1, 1600.0, 1000.0);
    assert_buttons(&fixture, &pressed, 1, DESK.0);
}

fn buttons_stay_on_the_screen_while_a_window_is_moved() {
    let fixture = Fixture::new();
    let pressed = pressed_buttons(&fixture);
    fixture.open(toplevel(1, 1600.0, 900.0));

    // Taken just left of the buttons, which come to be under the pointer on the way.
    let taken = DESK.0 - 80.0;
    fixture.press(taken, 14.0);
    fixture.pointer(taken + 50.0, 14.0);
    assert_eq!(fixture.frame(1), (50.0, 0.0));
    // The drag goes on, and letting go over a button does not press it.
    fixture.pointer(taken + 60.0, 114.0);
    assert_eq!(fixture.frame(1), (60.0, 100.0));
    fixture.release(taken + 60.0, 114.0);
    assert_eq!(*pressed.borrow(), []);
    assert_buttons(&fixture, &pressed, 1, DESK.0);

    // To the left, past where the whole window fits and back over the left edge.
    fixture.press(200.0, 114.0);
    fixture.pointer(100.0, 114.0);
    fixture.release(100.0, 114.0);
    assert_eq!(fixture.frame(1), (-40.0, 100.0));
    assert_buttons(&fixture, &pressed, 1, DESK.0);
    fixture.press(600.0, 114.0);
    fixture.pointer(100.0, 114.0);
    fixture.release(100.0, 114.0);
    assert_eq!(fixture.frame(1), (-540.0, 100.0));
    assert_buttons(&fixture, &pressed, 1, 1600.0 - 540.0);

    // So far to the right that the least width of the title bar is left.
    fixture.press(100.0, 114.0);
    fixture.pointer(100.0 + 540.0 + DESK.0 - 130.0, 114.0);
    fixture.release(100.0 + 540.0 + DESK.0 - 130.0, 114.0);
    assert_eq!(fixture.frame(1), (DESK.0 - 130.0, 100.0));
    assert_buttons(&fixture, &pressed, 1, DESK.0);
}

fn a_window_does_not_jump() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    // By itself.
    fixture.draw(1, 1260.0, 700.0);
    assert_eq!(fixture.frame(1), (48.0, 48.0));

    // Moved by the user, by its title bar.
    fixture.draw(1, 320.0, 240.0);
    fixture.press(100.0, 62.0);
    fixture.pointer(600.0, 362.0);
    fixture.release(600.0, 362.0);
    assert_eq!(fixture.frame(1), (548.0, 348.0));
    fixture.draw(1, 1260.0, 700.0);
    assert_eq!(fixture.frame(1), (548.0, 348.0));

    // It goes back to where it was after filling the screen.
    fixture.maximize(1, true);
    assert_eq!(fixture.frame(1), (0.0, 0.0));
    fixture.draw(1, DESK.0, DESK.1 - BAR);
    fixture.maximize(1, false);
    fixture.draw(1, 1260.0, 700.0);
    assert_eq!(fixture.frame(1), (548.0, 348.0));
}

fn window_that_starts_maximized() {
    for (natural, expected) in [((1260.0, 700.0), (20.0, 28.0)), ((320.0, 240.0), (48.0, 48.0))] {
        let fixture = Fixture::new();
        // The client is told the size of the output before the example has heard of it.
        let mut maximized = toplevel(1, SCREEN.0, SCREEN.1);
        maximized.maximized = true;
        fixture.open(maximized);
        assert_eq!(fixture.frame(1), (0.0, 0.0));
        assert_eq!(fixture.last_resize(), (1, DESK.0, DESK.1 - BAR));
        fixture.draw(1, DESK.0, DESK.1 - BAR);

        fixture.maximize(1, false);
        assert_eq!(fixture.last_resize(), (1, 0.0, 0.0));
        fixture.draw(1, natural.0, natural.1);
        assert_eq!(fixture.frame(1), expected, "{natural:?}");

        // Once placed it stays.
        fixture.draw(1, 1000.0, 740.0);
        assert_eq!(fixture.frame(1), expected, "{natural:?}");
    }
}

/// The same, with the client drawing its floating size along with leaving the maximized state.
fn window_that_starts_maximized_and_draws_at_once() {
    let fixture = Fixture::new();
    let mut maximized = toplevel(1, DESK.0, DESK.1 - BAR);
    maximized.maximized = true;
    fixture.open(maximized);
    fixture.change(1, |toplevel| {
        toplevel.maximized = false;
        resize(toplevel, 1260.0, 700.0);
    });
    assert_eq!(fixture.frame(1), (20.0, 28.0));
}

/// b0c2914: a window that is active from the start never changes to being active.
fn new_active_window_is_raised() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.open(toplevel(2, 320.0, 240.0));
    assert!(fixture.above(2, 1));

    // Nor does one that is asked for in the task bar while it is active already.
    fixture.click(380.0, 340.0);
    fixture.click(60.0, 62.0);
    assert!(fixture.above(1, 2));
    fixture.click_task(2);
    assert!(fixture.above(2, 1));
}

/// 1dac812: a full screen window covers the task bar, but not its dialogs.
fn dialogs_of_a_full_screen_window() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.change(1, |toplevel| toplevel.fullscreen = true);
    assert_eq!(fixture.last_resize(), (1, SCREEN.0, SCREEN.1));
    fixture.draw(1, SCREEN.0, SCREEN.1);
    assert!(fixture.stacking.borrow()[&1] > 1_000_000, "the task bar is above the full screen window");

    fixture.open(toplevel(2, 320.0, 240.0));
    assert!(fixture.above(2, 1));
    fixture.pointed.borrow_mut().clear();
    fixture.pointer(200.0, 200.0);
    assert_eq!(fixture.pointed.borrow().last(), Some(&2));
}

/// 0e4136e: a window that fills the screen again before its client has drawn in the floating size
/// does not remember the filled size as that.
fn floating_size_of_a_slow_client() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 400.0, 300.0));
    fixture.maximize(1, true);
    fixture.draw(1, DESK.0, DESK.1 - BAR);
    fixture.maximize(1, false);
    assert_eq!(fixture.last_resize(), (1, 400.0, 300.0));
    // Still in the filled size.
    fixture.maximize(1, true);
    fixture.maximize(1, false);
    assert_eq!(fixture.last_resize(), (1, 400.0, 300.0));
}

/// A client that draws its own edges may ask to be resized by them although it fills the screen.
fn window_that_fills_the_screen_fills_it_again_after_a_resize() {
    let (before, place) = ((400.0, 300.0), (48.0, 48.0));
    for (fullscreen, area, bar) in [(false, (DESK.0, DESK.1 - BAR), BAR), (true, SCREEN, 0.0)] {
        // Smaller by the bottom right corner, and larger by the top left one.
        for (edges, drag) in [(10, (-300.0, -200.0)), (5, (100.0, 60.0))] {
            let what = format!("full screen {fullscreen}, dragged by {drag:?}");
            let fixture = Fixture::new();
            let set = |filling: bool| {
                fixture.change(1, |toplevel| {
                    if fullscreen {
                        toplevel.fullscreen = filling;
                    } else {
                        toplevel.maximized = filling;
                    }
                });
            };
            fixture.open(toplevel(1, before.0, before.1));
            set(true);
            fixture.draw(1, area.0, area.1);

            fixture.resizes.borrow_mut().clear();
            fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, edges));
            // More sizes on the way than are remembered of filling the screen.
            for step in 1..=10 {
                let part = step as f32 / 10.0;
                fixture.draw(1, area.0 + drag.0 * part, area.1 + drag.1 * part);
            }
            // The button is up, and the client has not drawn in the last size yet.
            fixture.change(1, |toplevel| toplevel.resizing = false);
            assert_eq!(*fixture.resizes.borrow(), [], "{what}");
            fixture.change(1, |toplevel| toplevel.resize_edges = 0);
            assert_eq!(*fixture.resizes.borrow(), [(1, area.0, area.1)], "{what}");
            assert_eq!(fixture.positions.borrow()[&1], (0.0, bar), "{what}");

            // Left while the client still shows the size of the drag, and once more like that.
            for _ in 0..2 {
                set(false);
                assert_eq!(fixture.last_resize(), (1, before.0, before.1), "{what}");
                assert_eq!(fixture.frame(1), place, "{what}");
                set(true);
                assert_eq!(fixture.last_resize(), (1, area.0, area.1), "{what}");
            }
            // And after the client has done as asked.
            fixture.draw(1, area.0, area.1);
            set(false);
            assert_eq!(fixture.last_resize(), (1, before.0, before.1), "{what}");
            fixture.draw(1, before.0, before.1);
            assert_eq!(fixture.frame(1), place, "{what}");
        }
    }
}

/// The buttons take the right end of the title bar.
fn dragged_window_stays_in_reach() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    // The title bar is taken 52 from the left and 14 from the top.
    fixture.press(100.0, 62.0);
    for (pointer, expected) in [
        ((-300.0, 200.0), (130.0 - 320.0, 186.0)),
        ((1279.0, 200.0), (DESK.0 - 130.0, 186.0)),
        ((300.0, -100.0), (248.0, 0.0)),
        ((300.0, 799.0), (248.0, DESK.1 - BAR)),
        // It is back at the pointer when that comes back.
        ((300.0, 200.0), (248.0, 186.0)),
    ] {
        fixture.pointer(pointer.0, pointer.1);
        assert_eq!(fixture.frame(1), expected, "{pointer:?}");
    }
    fixture.release(300.0, 200.0);

    // The same when the client asks for the move, which starts 20 from the left and 40 from the top.
    fixture.press(268.0, 254.0);
    fixture.change(1, |toplevel| toplevel.moving = true);
    fixture.pointer(268.0, 799.0);
    assert_eq!(fixture.frame(1), (248.0, DESK.1 - BAR));
}

/// Without being dragged.
fn window_stays_in_reach_when_sizes_change() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 600.0, 240.0));
    fixture.press(100.0, 62.0);
    fixture.pointer(-300.0, 700.0);
    fixture.release(-300.0, 700.0);
    let place = (-352.0, 686.0);
    assert_eq!(fixture.frame(1), place);
    // The client makes it narrower.
    fixture.draw(1, 300.0, 240.0);
    assert_eq!(fixture.frame(1), (130.0 - 300.0, place.1));

    // The screen gets smaller, also while the window fills it.
    fixture.ui.window().set_size(LogicalSize::new(1280.0, 600.0));
    fixture.settle();
    assert_eq!(fixture.frame(1), (130.0 - 300.0, 600.0 - 44.0 - BAR));
    fixture.maximize(1, true);
    fixture.ui.window().set_size(LogicalSize::new(1280.0, 500.0));
    fixture.settle();
    fixture.maximize(1, false);
    assert_eq!(fixture.frame(1), (130.0 - 300.0, 500.0 - 44.0 - BAR));

    // The top edge is dragged out of the screen, which counts when it is let go.
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 1));
    fixture.draw(1, 320.0, 340.0);
    assert_eq!(fixture.frame(1), (48.0, -52.0));
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    assert_eq!(fixture.frame(1), (48.0, 0.0));
}

/// The client starts to draw its own title bar, or stops, while the window fills the screen.
fn maximized_window_that_changes_its_decoration() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.maximize(1, true);
    assert_eq!(fixture.last_resize(), (1, DESK.0, DESK.1 - BAR));
    fixture.change(1, |toplevel| toplevel.server_decorated = false);
    assert_eq!(fixture.last_resize(), (1, DESK.0, DESK.1));
    fixture.change(1, |toplevel| toplevel.server_decorated = true);
    assert_eq!(fixture.last_resize(), (1, DESK.0, DESK.1 - BAR));
}

/// The size of the screen, which the client was told first, is none to go back to.
fn window_that_starts_maximized_and_is_slow() {
    let fixture = Fixture::new();
    let mut maximized = toplevel(1, SCREEN.0, SCREEN.1);
    maximized.maximized = true;
    fixture.open(maximized);
    fixture.maximize(1, false);
    fixture.maximize(1, true);
    fixture.maximize(1, false);
    assert_eq!(fixture.last_resize(), (1, 0.0, 0.0));
}

/// The client has not answered to being maximized yet when the user takes an edge of the window.
fn resize_of_a_slow_client() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 400.0, 300.0));
    fixture.maximize(1, true);
    fixture.maximize(1, false);
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 8));
    fixture.draw(1, DESK.0, DESK.1 - BAR);
    fixture.maximize(1, true);
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    fixture.maximize(1, false);
    assert_eq!(fixture.last_resize(), (1, 400.0, 300.0));

    // What the user resizes it to counts, also if it is a size of filling.
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (true, 8));
    fixture.change(1, |toplevel| (toplevel.resizing, toplevel.resize_edges) = (false, 0));
    fixture.maximize(1, true);
    fixture.maximize(1, false);
    assert_eq!(fixture.last_resize(), (1, DESK.0, DESK.1 - BAR));
}

/// The task bar is the only way back to a minimized window.
fn task_bar_has_room_for_all_windows() {
    let fixture = Fixture::new();
    let activated = Rc::<RefCell<Vec<i32>>>::default();
    let told = activated.clone();
    fixture.ui.global::<WaylandCompositor>().on_activate(move |id| told.borrow_mut().push(id));
    for (width, count) in [(SCREEN.0, 12), (480.0, 8)] {
        fixture.ui.window().set_size(LogicalSize::new(width, SCREEN.1));
        fixture.toplevels.set_vec(Vec::new());
        fixture.settle();
        for id in 1..=count {
            fixture.open(toplevel(id, 320.0, 240.0));
            fixture.change(id, |toplevel| toplevel.minimized = true);
        }
        for id in 1..=count {
            activated.borrow_mut().clear();
            let (x, _) = fixture.position_of(&format!("Client {id}"), DESK.1);
            assert!(x < width, "{id} is at {x} of {width}");
            fixture.click_task(id);
            assert_eq!(*activated.borrow(), [id], "{width}");
        }
    }
}

/// A finger on a key, another one beside the keyboard, and the first is lifted before that: when it
/// comes back to the key, it types again.
fn second_finger_beside_the_keyboard() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    let typed = Rc::<RefCell<String>>::default();
    let global = fixture.ui.global::<WaylandCompositor>();
    let told = typed.clone();
    global.on_commit_text(move |text| told.borrow_mut().push_str(&text));
    global.set_text_input_active(true);
    fixture.settle();
    let key = fixture.position_of("a", 0.0);
    let task = fixture.position_of("Client 1", DESK.1);
    for (what, place) in [
        ("content", (100.0, 200.0)),
        ("title bar", (100.0, 62.0)),
        ("button in the title bar", (48.0 + 320.0 - 39.0, 62.0)),
        ("task", task),
        ("task bar", (SCREEN.0 - 10.0, SCREEN.1 - 20.0)),
        ("background", (SCREEN.0 - 10.0, 10.0)),
    ] {
        fixture.touch(0, TouchPhase::Started, key);
        fixture.touch(1, TouchPhase::Started, place);
        fixture.touch(0, TouchPhase::Ended, key);
        fixture.touch(1, TouchPhase::Ended, place);
        fixture.touch(0, TouchPhase::Started, key);
        fixture.touch(0, TouchPhase::Ended, key);
        assert_eq!(typed.take(), "aa", "{what}");

        // The first one that stays does not type again.
        fixture.touch(0, TouchPhase::Started, key);
        fixture.touch(1, TouchPhase::Started, place);
        fixture.touch(1, TouchPhase::Ended, place);
        fixture.touch(0, TouchPhase::Ended, key);
        assert_eq!(typed.take(), "a", "{what}");
    }
}

/// What the example calls in `WaylandCompositor` for the pointer, the keyboard and what is typed.
fn told_of_presses(fixture: &Fixture) -> Rc<RefCell<Vec<&'static str>>> {
    let calls = Rc::<RefCell<Vec<&str>>>::default();
    let global = fixture.ui.global::<WaylandCompositor>();
    let told = calls.clone();
    global.on_pointer_left(move || told.borrow_mut().push("left"));
    let told = calls.clone();
    global.on_pointer_button(move |_, pressed| told.borrow_mut().push(if pressed { "press" } else { "release" }));
    let told = calls.clone();
    global.on_activate(move |_| told.borrow_mut().push("activate"));
    let told = calls.clone();
    global.on_commit_text(move |_| told.borrow_mut().push("text"));
    calls
}

/// The client opens a menu on top of its window.
fn open_menu(toplevel: &mut WaylandToplevel) {
    resize(toplevel, toplevel.width, toplevel.height);
    let window = toplevel.views.row_data(0).unwrap();
    let menu = WaylandView { y: 20.0, width: 100.0, height: 30.0, popup: true, ..Default::default() };
    toplevel.views = ModelRc::new(VecModel::from(vec![window, menu]));
}

/// What closes a menu, also while a finger that was lifted from a window counts as down still.
const CLOSE: [&str; 5] = ["left", "release", "left", "press", "release"];

/// The example keeps a press beside the windows to itself, so it has to tell the compositor about it: as
/// one on no window, before anything else happens. A menu would stay open, and get the keys.
fn press_beside_the_windows_closes_a_menu() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    let calls = told_of_presses(&fixture);
    fixture.ui.global::<WaylandCompositor>().set_text_input_active(true);
    fixture.settle();

    let press = |(x, y): (f32, f32)| {
        fixture.pointer(x, y);
        calls.borrow_mut().clear();
        let position = LogicalPosition::new(x, y);
        fixture.send(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        let told = calls.take();
        // Away from what was pressed, for nothing to be clicked.
        fixture.pointer(SCREEN.0 - 1.0, 1.0);
        fixture.release(SCREEN.0 - 1.0, 1.0);
        told
    };
    let places = [
        ("background", (SCREEN.0 - 10.0, 10.0)),
        ("title bar", (100.0, 62.0)),
        ("button in the title bar", (48.0 + 320.0 - 39.0, 62.0)),
        ("task", fixture.position_of("Client 1", DESK.1)),
        ("task bar", (SCREEN.0 - 10.0, SCREEN.1 - 20.0)),
    ];
    let key = fixture.position_of("a", 0.0);
    let frame = fixture.frame(1);
    // Once more without the menu at the end: it is gone again then.
    for menu in [false, true, false] {
        fixture.change(1, |toplevel| if menu { open_menu(toplevel) } else { resize(toplevel, 320.0, 240.0) });
        for (what, place) in places {
            let told = press(place);
            assert_eq!(told.starts_with(&CLOSE), menu, "{what}, menu {menu}: {told:?}");
            assert_eq!(told.contains(&"press"), menu, "{what}, menu {menu}: {told:?}");
        }
        // The keyboard types into what is open, which may be a popup with a text field.
        assert_eq!(press(key), ["text"], "menu {menu}");
        // The title bar was dragged by the way.
        fixture.press(fixture.frame(1).0 + 52.0, fixture.frame(1).1 + 14.0);
        fixture.pointer(frame.0 + 52.0, frame.1 + 14.0);
        fixture.release(frame.0 + 52.0, frame.1 + 14.0);
        assert_eq!(fixture.frame(1), frame);
    }

    // A window that has nothing to show has no popup.
    fixture.change(1, |toplevel| toplevel.views = ModelRc::new(VecModel::<WaylandView>::default()));
    assert_eq!(press(places[0].1), [""; 0]);
    // A menu of any window counts, and it is gone with its window.
    fixture.change(1, open_menu);
    fixture.open(toplevel(2, 320.0, 240.0));
    assert_eq!(press(places[0].1), CLOSE);
    fixture.toplevels.remove(fixture.row(1));
    fixture.settle();
    assert_eq!(press(places[0].1), [""; 0]);
}

/// What the compositor makes of this. A press is one only if the button counts as up, and the pointer leaves
/// no window while the button is down. Returns how often a window was pressed and whether a press on
/// nothing came, which closes a menu.
fn presses(calls: &[&str]) -> (usize, bool) {
    let (mut down, mut on_window, mut on_windows, mut on_nothing) = (false, false, 0, false);
    for call in calls {
        match *call {
            "moved" => on_window = true,
            "left" if !down => on_window = false,
            "press" if !down => {
                down = true;
                if on_window {
                    on_windows += 1;
                } else {
                    on_nothing = true;
                }
            }
            "release" => down = false,
            _ => {}
        }
    }
    assert!(!down, "the button stays down: {calls:?}");
    (on_windows, on_nothing)
}

/// A finger is on a window, another one lands beside it and the first is lifted. Slint tells that as a
/// press of the second, while the item still holds back the release of the first.
fn second_finger_beside_the_windows_closes_a_menu() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    let calls = told_of_presses(&fixture);
    let told = calls.clone();
    fixture.ui.global::<WaylandCompositor>().on_pointer_moved(move |_, _, _| told.borrow_mut().push("moved"));
    fixture.change(1, open_menu);
    // On the window, and on its menu.
    for first in [(250.0, 250.0), (60.0, 100.0)] {
        for second in [(SCREEN.0 - 10.0, 10.0), (100.0, 62.0), (SCREEN.0 - 10.0, SCREEN.1 - 20.0)] {
            calls.borrow_mut().clear();
            fixture.touch(0, TouchPhase::Started, first);
            fixture.touch(1, TouchPhase::Started, second);
            fixture.touch(0, TouchPhase::Ended, first);
            fixture.touch(1, TouchPhase::Ended, second);
            // The item gives up waiting for the first finger.
            mock_elapsed_time(Duration::from_millis(700));
            let calls = calls.take();
            assert_eq!(presses(&calls), (1, true), "{first:?}, {second:?}: {calls:?}");
        }
    }
}

const TESTS: &[(&str, fn())] = &[
    ("screen_reader_finds_and_activates_windows", screen_reader_finds_and_activates_windows),
    ("small_first_window", small_first_window),
    ("large_window_is_moved_inside", large_window_is_moved_inside),
    ("window_larger_than_the_desk", window_larger_than_the_desk),
    ("buttons_of_a_window_that_fits_are_at_its_right_edge", buttons_of_a_window_that_fits_are_at_its_right_edge),
    ("buttons_of_a_wide_window_are_on_the_screen", buttons_of_a_wide_window_are_on_the_screen),
    ("buttons_stay_on_the_screen_while_a_window_is_moved", buttons_stay_on_the_screen_while_a_window_is_moved),
    ("a_window_does_not_jump", a_window_does_not_jump),
    ("window_that_starts_maximized", window_that_starts_maximized),
    ("window_that_starts_maximized_and_draws_at_once", window_that_starts_maximized_and_draws_at_once),
    ("new_active_window_is_raised", new_active_window_is_raised),
    ("dialogs_of_a_full_screen_window", dialogs_of_a_full_screen_window),
    ("floating_size_of_a_slow_client", floating_size_of_a_slow_client),
    ("dragged_window_stays_in_reach", dragged_window_stays_in_reach),
    ("window_stays_in_reach_when_sizes_change", window_stays_in_reach_when_sizes_change),
    ("maximized_window_that_changes_its_decoration", maximized_window_that_changes_its_decoration),
    ("window_that_starts_maximized_and_is_slow", window_that_starts_maximized_and_is_slow),
    ("resize_of_a_slow_client", resize_of_a_slow_client),
    (
        "window_that_fills_the_screen_fills_it_again_after_a_resize",
        window_that_fills_the_screen_fills_it_again_after_a_resize,
    ),
    ("task_bar_has_room_for_all_windows", task_bar_has_room_for_all_windows),
    ("second_finger_beside_the_keyboard", second_finger_beside_the_keyboard),
    ("press_beside_the_windows_closes_a_menu", press_beside_the_windows_closes_a_menu),
    ("second_finger_beside_the_windows_closes_a_menu", second_finger_beside_the_windows_closes_a_menu),
];

fn main() {
    // Nothing here needs the event loop: the time and what depends on it go on when a test says so.
    i_slint_backend_testing::init_no_event_loop();

    let filter: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    let mut failed = Vec::new();
    let mut count = 0;
    for (name, test) in TESTS.iter().chain(more_windows::TESTS).chain(on_screen_keyboard::TESTS) {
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
