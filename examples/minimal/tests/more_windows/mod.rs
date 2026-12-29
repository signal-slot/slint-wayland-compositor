//! More tests of how `ui/main.slint` handles windows, for what somebody who changes it could break
//! without noticing: what presses, buttons and the task bar do, what is above what, and where a
//! window is and how large after it filled the screen.

use std::cell::RefCell;
use std::fmt::Debug;
use std::rc::Rc;

use slint::{ComponentHandle, LogicalSize, SharedString};

use super::{resize, toplevel, Fixture, WaylandCompositor, WaylandToplevel, BAR, DESK, SCREEN};

/// What a callback of `WaylandCompositor` was called with, in order.
struct Calls<T>(Rc<RefCell<Vec<T>>>);

impl<T: Debug + PartialEq + 'static> Calls<T> {
    fn new() -> (Self, impl Fn(T) + 'static) {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let told = calls.clone();
        (Self(calls), move |call| told.borrow_mut().push(call))
    }

    /// Those since the last time.
    fn take(&self) -> Vec<T> {
        self.0.take()
    }
}

impl Fixture {
    fn global(&self) -> WaylandCompositor<'_> {
        self.ui.global::<WaylandCompositor>()
    }

    fn activations(&self) -> Calls<i32> {
        let (calls, push) = Calls::new();
        self.global().on_activate(push);
        calls
    }

    /// The toplevel that gets the pointer there.
    fn window_at(&self, x: f32, y: f32) -> Option<i32> {
        self.pointer(SCREEN.0 - 1.0, 1.0);
        self.pointed.borrow_mut().clear();
        self.pointer(x, y);
        self.pointed.borrow().last().copied()
    }

    fn set_screen(&self, width: f32, height: f32) {
        self.ui.window().set_size(LogicalSize::new(width, height));
        self.settle();
    }

    /// The user drags with the mouse from here to there.
    fn drag(&self, from: (f32, f32), to: (f32, f32)) {
        self.press(from.0, from.1);
        self.pointer(to.0, to.1);
        self.release(to.0, to.1);
    }

    /// A window that fills the screen before the example has seen its floating size.
    fn open_maximized(&self) {
        let mut maximized = toplevel(1, SCREEN.0, SCREEN.1);
        maximized.maximized = true;
        self.open(maximized);
    }
}

fn set_resizing(toplevel: &mut WaylandToplevel, resizing: bool) {
    (toplevel.resizing, toplevel.resize_edges) = (resizing, if resizing { 8 } else { 0 });
}

fn title_bar_buttons_ask_for_the_right_thing() {
    let fixture = Fixture::new();
    let (minimized, push) = Calls::new();
    fixture.global().on_set_minimized(move |id, minimized| push((id, minimized)));
    let (maximized, push) = Calls::new();
    fixture.global().on_set_maximized(move |id, maximized| push((id, maximized)));
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.click(48.0 + 320.0 - 63.0, 62.0);
    assert_eq!(minimized.take(), [(1, true)]);
    fixture.click(48.0 + 320.0 - 39.0, 62.0);
    assert_eq!(maximized.take(), [(1, true)]);
    // The same button restores.
    fixture.maximize(1, true);
    fixture.draw(1, DESK.0, DESK.1 - BAR);
    fixture.click(DESK.0 - 39.0, BAR / 2.0);
    assert_eq!(maximized.take(), [(1, false)]);
}

/// A press on the title bar or the content activates a window and brings it to the front.
fn pressed_window_comes_to_the_front() {
    let fixture = Fixture::new();
    let activated = fixture.activations();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.open(toplevel(2, 320.0, 240.0));
    activated.take();
    let overlap = (200.0, 200.0);
    assert_eq!(fixture.window_at(overlap.0, overlap.1), Some(2));
    // Each at a place where the other one is not.
    for (id, what, (x, y)) in [
        (1, "title bar", (60.0, 62.0)),
        // Between the edge of the other window and the button to close this one.
        (2, "title bar", (377.0, 98.0)),
        (1, "content", (60.0, 200.0)),
        (2, "content", (390.0, 200.0)),
    ] {
        fixture.click(x, y);
        assert_eq!(activated.take(), [id], "{what} of {id}");
        assert!(fixture.above(id, 3 - id), "{what} of {id}");
        assert_eq!(fixture.window_at(overlap.0, overlap.1), Some(id), "{what} of {id}");
    }
}

/// By the compositor, as when another window closes or a program hands on the focus.
fn activated_window_comes_to_the_front() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.open(toplevel(2, 320.0, 240.0));
    for (from, to) in [(2, 1), (1, 2)] {
        fixture.change(from, |toplevel| toplevel.activated = false);
        fixture.change(to, |toplevel| toplevel.activated = true);
        assert!(fixture.above(to, from));
        assert_eq!(fixture.window_at(200.0, 200.0), Some(to));
    }
}

fn minimized_window_is_hidden() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.open(toplevel(2, 320.0, 240.0));
    fixture.change(2, |toplevel| toplevel.minimized = true);
    assert_eq!(fixture.window_at(200.0, 200.0), Some(1), "under the minimized window");
    assert_eq!(fixture.window_at(390.0, 200.0), None);
    fixture.change(2, |toplevel| toplevel.minimized = false);
    assert_eq!(fixture.window_at(200.0, 200.0), Some(2));
}

/// It types into the window it lies above, full screen or not, and is never the active one.
fn input_method_window_stays_on_top() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    let mut input_method = toplevel(2, 320.0, 240.0);
    input_method.input_method = true;
    fixture.toplevels.push(input_method);
    fixture.settle();
    fixture.click(60.0, 200.0);
    assert_eq!(fixture.window_at(200.0, 200.0), Some(2), "above a window that was raised");
    fixture.change(1, |toplevel| toplevel.fullscreen = true);
    fixture.draw(1, SCREEN.0, SCREEN.1);
    assert_eq!(fixture.window_at(200.0, 200.0), Some(2), "above a full screen window");
}

/// The bottom edge of the screen calls the task bar over a full screen window, and it stays while
/// the pointer is on it.
fn task_bar_over_a_full_screen_window() {
    let fixture = Fixture::new();
    let activated = fixture.activations();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.open(toplevel(2, 320.0, 240.0));
    fixture.change(2, |toplevel| toplevel.fullscreen = true);
    fixture.draw(2, SCREEN.0, SCREEN.1);
    let (x, y) = fixture.position_of("Client 1", DESK.1);

    // The window covers the task bar as long as nobody has called it.
    assert_eq!(fixture.window_at(x, y), Some(2));
    assert_eq!(fixture.window_at(x, 0.5), Some(2), "the top edge calls nothing");
    assert_eq!(fixture.window_at(x, SCREEN.1 - 1.0), None, "the bottom edge");
    fixture.pointer(x, y);
    fixture.settle();
    activated.take();
    fixture.click(x, y);
    assert_eq!(activated.take(), [1]);
    // It goes with the pointer.
    fixture.pointer(x, 400.0);
    assert_eq!(fixture.window_at(x, y), Some(2));
}

fn launch_buttons() {
    let fixture = Fixture::new();
    let (launched, push) = Calls::new();
    fixture.global().on_launch_program(move |program, _| push(program));
    for program in ["weston-terminal", "konsole"] {
        let (x, y) = fixture.position_of(program, DESK.1);
        fixture.click(x, y);
        assert_eq!(launched.take(), [SharedString::from(program)]);
    }
}

/// Some programs name themselves only by their app id.
fn window_without_a_title() {
    let fixture = Fixture::new();
    fixture.open(WaylandToplevel { app_id: "org.example".into(), ..toplevel(1, 320.0, 240.0) });
    fixture.position_of("Client 1", 0.0);
    fixture.position_of("Client 1", DESK.1);
    fixture.change(1, |toplevel| toplevel.title = "".into());
    assert!(fixture.position_of("org.example", 0.0).1 < DESK.1, "in the title bar");
    fixture.position_of("org.example", DESK.1);
}

/// The cascade begins anew before it leaves the screen.
fn ninth_window_opens_where_the_first_did() {
    let fixture = Fixture::new();
    for id in 1..=9 {
        fixture.open(toplevel(id, 320.0, 240.0));
    }
    assert_eq!(fixture.frame(8), (300.0, 300.0));
    assert_eq!(fixture.frame(9), (48.0, 48.0));
}

fn window_that_fills_the_screen_is_not_moved() {
    for fullscreen in [false, true] {
        let fixture = Fixture::new();
        fixture.open(toplevel(1, 320.0, 240.0));
        let size = if fullscreen { SCREEN } else { (DESK.0, DESK.1 - BAR) };
        fixture.change(1, |toplevel| (toplevel.maximized, toplevel.fullscreen) = (!fullscreen, fullscreen));
        fixture.draw(1, size.0, size.1);
        let place = fixture.positions.borrow()[&1];
        fixture.drag((400.0, 14.0), (500.0, 114.0));
        assert_eq!(fixture.positions.borrow()[&1], place, "by its title bar, fullscreen: {fullscreen}");
        // The client asks for it, as one with a title bar of its own does.
        fixture.press(400.0, 200.0);
        fixture.change(1, |toplevel| toplevel.moving = true);
        fixture.pointer(500.0, 300.0);
        assert_eq!(fixture.positions.borrow()[&1], place, "by its client, fullscreen: {fullscreen}");
    }
}

/// Once a window that started maximized floats, the user can be faster than its client: where it
/// was put it stays when the client draws in its floating size.
fn moved_before_the_client_has_drawn() {
    let floating = || {
        let fixture = Fixture::new();
        fixture.open_maximized();
        fixture.maximize(1, false);
        assert_eq!(fixture.frame(1), (48.0, 48.0));
        fixture
    };
    let fixture = floating();
    fixture.drag((100.0, 62.0), (150.0, 92.0));
    fixture.draw(1, 320.0, 240.0);
    assert_eq!(fixture.frame(1), (98.0, 78.0), "moved by the title bar");

    let fixture = floating();
    fixture.press(100.0, 200.0);
    fixture.change(1, |toplevel| toplevel.moving = true);
    fixture.pointer(150.0, 230.0);
    fixture.change(1, |toplevel| toplevel.moving = false);
    fixture.release(150.0, 230.0);
    fixture.draw(1, 320.0, 240.0);
    assert_eq!(fixture.frame(1), (98.0, 78.0), "moved by the client");

    // This size would not fit where the window is, and have it placed further left and up.
    let fixture = floating();
    fixture.change(1, |toplevel| set_resizing(toplevel, true));
    fixture.change(1, |toplevel| set_resizing(toplevel, false));
    fixture.draw(1, 1260.0, 700.0);
    assert_eq!(fixture.frame(1), (48.0, 48.0), "resized");
}

/// When such a window is placed, and by which size.
fn placed_by_the_first_floating_size() {
    // The answer to being maximized comes late, and is not that size.
    let fixture = Fixture::new();
    fixture.open_maximized();
    fixture.maximize(1, false);
    fixture.draw(1, DESK.0, DESK.1 - BAR);
    fixture.draw(1, 1260.0, 700.0);
    assert_eq!(fixture.frame(1), (20.0, 28.0), "a late answer");

    // Only the height is another one.
    let fixture = Fixture::new();
    fixture.open_maximized();
    fixture.draw(1, DESK.0, DESK.1 - BAR);
    fixture.maximize(1, false);
    fixture.draw(1, DESK.0, 400.0);
    assert_eq!(fixture.frame(1), (0.0, 48.0), "as wide as the desk");

    // A resize that began and ended while it was maximized says nothing about its place.
    let fixture = Fixture::new();
    fixture.open_maximized();
    fixture.change(1, |toplevel| set_resizing(toplevel, true));
    fixture.change(1, |toplevel| set_resizing(toplevel, false));
    fixture.maximize(1, false);
    fixture.draw(1, 1260.0, 700.0);
    assert_eq!(fixture.frame(1), (20.0, 28.0), "after a resize");
}

/// What the client shows may be a size of filling the screen, which is not one to go back to.
fn sizes_that_are_not_floating_ones() {
    let floating = (1, 400.0, 300.0);
    let open = || {
        let fixture = Fixture::new();
        fixture.open(toplevel(1, floating.1, floating.2));
        fixture
    };
    // Fills the screen again before the client has drawn, and goes back.
    let again = |fixture: &Fixture| {
        fixture.maximize(1, true);
        fixture.maximize(1, false);
        fixture.last_resize()
    };

    let fixture = open();
    fixture.maximize(1, true);
    fixture.draw(1, 1000.0, 500.0);
    fixture.maximize(1, false);
    assert_eq!(again(&fixture), floating, "the client made another size of being maximized");

    let fixture = open();
    fixture.maximize(1, true);
    fixture.maximize(1, false);
    fixture.draw(1, DESK.0 - 7.0, DESK.1 - BAR - 12.0);
    assert_eq!(again(&fixture), floating, "a client with a grid of characters that is slow");

    // The last but two is that of the full screen, for a client that is far behind.
    let fixture = open();
    fixture.change(1, |toplevel| toplevel.fullscreen = true);
    fixture.change(1, |toplevel| toplevel.fullscreen = false);
    fixture.maximize(1, true);
    fixture.change(1, |toplevel| toplevel.server_decorated = false);
    fixture.maximize(1, false);
    fixture.draw(1, SCREEN.0, SCREEN.1);
    assert_eq!(again(&fixture), floating, "an answer that is far behind");

    // The user lets go of the edge only once the window is maximized.
    let fixture = open();
    fixture.change(1, |toplevel| set_resizing(toplevel, true));
    fixture.maximize(1, true);
    fixture.draw(1, DESK.0, DESK.1 - BAR);
    fixture.change(1, |toplevel| set_resizing(toplevel, false));
    fixture.maximize(1, false);
    assert_eq!(again(&fixture), floating, "a resize that ended while it was maximized");
}

/// Sizes that have something in common with one of filling the screen, but are the user's.
fn sizes_that_are_floating_ones() {
    for (drawn, floating) in [
        // As wide as the desk, or nearly, but not as high.
        ((DESK.0, DESK.1 - BAR), (DESK.0 - 10.0, 300.0)),
        // As high.
        ((DESK.0, DESK.1 - BAR), (500.0, DESK.1 - BAR)),
        // A little less than what the client had made of being maximized.
        ((1000.0, 500.0), (990.0, 490.0)),
    ] {
        let fixture = Fixture::new();
        fixture.open(toplevel(1, 400.0, 300.0));
        fixture.maximize(1, true);
        fixture.draw(1, drawn.0, drawn.1);
        fixture.maximize(1, false);
        fixture.draw(1, floating.0, floating.1);
        fixture.maximize(1, true);
        fixture.maximize(1, false);
        assert_eq!(fixture.last_resize(), (1, floating.0, floating.1), "{drawn:?}");
    }
}

fn screen_changes_its_width() {
    let fixture = Fixture::new();
    fixture.open(toplevel(1, 320.0, 240.0));
    fixture.drag((100.0, 62.0), (1000.0, 62.0));
    assert_eq!(fixture.frame(1), (948.0, 48.0));
    fixture.set_screen(800.0, SCREEN.1);
    assert_eq!(fixture.frame(1), (800.0 - 130.0, 48.0), "out of reach");

    fixture.maximize(1, true);
    fixture.resizes.borrow_mut().clear();
    fixture.set_screen(1000.0, SCREEN.1);
    assert_eq!(fixture.last_resize(), (1, 1000.0, DESK.1 - BAR));
    // As with a scale factor like 1.25: clients are told whole pixels.
    fixture.set_screen(1024.4, SCREEN.1 + 0.4);
    assert_eq!(fixture.last_resize(), (1, 1024.0, DESK.1 - BAR));
}

/// The client draws in a new size along with the start of a resize.
fn resize_that_begins_with_a_size() {
    let fixture = Fixture::new();
    fixture.open_maximized();
    fixture.maximize(1, false);
    fixture.change(1, |toplevel| {
        set_resizing(toplevel, true);
        resize(toplevel, 1260.0, 700.0);
    });
    assert_eq!(fixture.frame(1), (48.0, 48.0));
}

pub const TESTS: &[(&str, fn())] = &[
    ("title_bar_buttons_ask_for_the_right_thing", title_bar_buttons_ask_for_the_right_thing),
    ("pressed_window_comes_to_the_front", pressed_window_comes_to_the_front),
    ("activated_window_comes_to_the_front", activated_window_comes_to_the_front),
    ("minimized_window_is_hidden", minimized_window_is_hidden),
    ("input_method_window_stays_on_top", input_method_window_stays_on_top),
    ("task_bar_over_a_full_screen_window", task_bar_over_a_full_screen_window),
    ("launch_buttons", launch_buttons),
    ("window_without_a_title", window_without_a_title),
    ("ninth_window_opens_where_the_first_did", ninth_window_opens_where_the_first_did),
    ("window_that_fills_the_screen_is_not_moved", window_that_fills_the_screen_is_not_moved),
    ("moved_before_the_client_has_drawn", moved_before_the_client_has_drawn),
    ("placed_by_the_first_floating_size", placed_by_the_first_floating_size),
    ("sizes_that_are_not_floating_ones", sizes_that_are_not_floating_ones),
    ("sizes_that_are_floating_ones", sizes_that_are_floating_ones),
    ("screen_changes_its_width", screen_changes_its_width),
    ("resize_that_begins_with_a_size", resize_that_begins_with_a_size),
];
