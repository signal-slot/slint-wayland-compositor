//! Who becomes active when a dialog closes: the window it belongs to, as its client says with
//! `xdg_toplevel.set_parent`, also if a window of another client was used in between.

use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

use crate::client::Client;
use crate::{Fixture, BLUE, KEY_A, RED};

/// A window of a client: the test client itself only keeps the one it opened last.
#[derive(Clone)]
struct Window {
    title: &'static str,
    id: u32,
    toplevel: XdgToplevel,
    surface: WlSurface,
}

/// A program with a main window and dialogs, and another one with one window.
struct Two {
    fixture: Fixture,
    program: Client,
    other: Client,
    other_id: u32,
}

impl Two {
    fn new() -> Self {
        let fixture = Fixture::new();
        let program = fixture.client();
        let (other, window) = fixture.client_with_window("other", 200, 100, BLUE);
        Self { fixture, program, other, other_id: window.id }
    }

    /// Opens a window of the program, which belongs to `parent`.
    fn open(&self, title: &'static str, parent: Option<&Window>) -> Window {
        let parent = parent.map(|parent| parent.toplevel.clone());
        let made = Arc::new(Mutex::new(None));
        let to_tell = made.clone();
        self.program.run(move |state, qh| {
            state.show(qh, title, 200, 100, RED);
            state.toplevel().set_parent(parent.as_ref());
            *to_tell.lock().unwrap() = Some((state.toplevel().clone(), state.surface().clone()));
        });
        let id = self.fixture.wait_for_toplevel(title, |t| !t.views.is_empty()).id;
        let (toplevel, surface) = made.lock().unwrap().take().expect("the window");
        Window { title, id, toplevel, surface }
    }

    /// The user goes from the program to the other one and back to this window.
    fn use_other_before(&self, window: &Window) {
        self.fixture.compositor.activate(self.other_id);
        self.fixture.compositor.activate(window.id);
        self.expect_active(window.title);
    }

    fn destroy(&self, window: &Window) {
        let toplevel = window.toplevel.clone();
        self.program.run(move |_, _| toplevel.destroy());
        self.wait_until_gone(window);
    }

    fn hide(&self, window: &Window) {
        let surface = window.surface.clone();
        self.program.run(move |state, _| {
            state.withhold_content();
            surface.attach(None, 0, 0);
            surface.commit();
        });
        self.wait_until_gone(window);
    }

    fn wait_until_gone(&self, window: &Window) {
        self.fixture.wait("the window to go", || self.fixture.toplevel(window.title).is_none());
    }

    /// Waits until this window is the only active one, and its client is the one that gets keys.
    fn expect_active(&self, title: &str) {
        self.fixture.settle();
        let active: Vec<_> =
            self.fixture.toplevels.borrow().iter().filter(|t| t.activated).map(|t| t.title.clone()).collect();
        assert_eq!(active, [title]);

        let (with, without) =
            if title == "other" { (&self.other, &self.program) } else { (&self.program, &self.other) };
        for client in [with, without] {
            client.log.lock().unwrap().keys.clear();
        }
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        self.fixture.wait("the keys", || with.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
        assert_eq!(without.log(|log| log.keys.clone()), []);
    }
}

fn main_window_follows(put_dialog_aside: impl FnOnce(&Two, &Window)) {
    let two = Two::new();
    let main = two.open("main", None);
    let dialog = two.open("dialog", Some(&main));
    two.fixture.compositor.activate(main.id);
    two.use_other_before(&dialog);
    put_dialog_aside(&two, &dialog);
    two.expect_active("main");
}

pub fn follows_a_destroyed_dialog() {
    main_window_follows(Two::destroy);
}

pub fn follows_a_hidden_dialog() {
    main_window_follows(Two::hide);
}

/// The user has put the dialog aside, not finished with it: that goes by the last use.
pub fn does_not_follow_a_minimized_dialog() {
    let two = Two::new();
    let main = two.open("main", None);
    let dialog = two.open("dialog", Some(&main));
    two.fixture.compositor.activate(main.id);
    two.use_other_before(&dialog);
    two.fixture.compositor.set_minimized(dialog.id, true);
    two.expect_active("other");
}

/// Closing a dialog brings no window back that the user has put aside.
pub fn that_is_minimized_stays_so() {
    for put_aside in [Two::destroy, Two::hide] {
        let two = Two::new();
        let main = two.open("main", None);
        let dialog = two.open("dialog", Some(&main));
        // Used last, but for being minimized.
        two.fixture.compositor.activate(two.other_id);
        two.fixture.compositor.activate(main.id);
        two.fixture.compositor.set_minimized(main.id, true);
        two.fixture.compositor.activate(dialog.id);
        two.expect_active("dialog");
        put_aside(&two, &dialog);
        two.expect_active("other");
        assert!(two.fixture.toplevel("main").unwrap().minimized);
    }
}

/// With nothing above the parent that is gone, the last use decides.
pub fn that_went_before_the_dialog_is_passed_over() {
    let two = Two::new();
    // Newer than the other window, but not used.
    let main = two.open("main", None);
    let _unused = two.open("unused", None);
    let dialog = two.open("dialog", Some(&main));
    two.use_other_before(&dialog);
    two.destroy(&main);
    two.expect_active("dialog");
    two.destroy(&dialog);
    two.expect_active("other");
}

/// A dialog of a dialog, which close one after the other.
pub fn of_a_dialog_is_a_dialog() {
    for put_aside in [Two::destroy, Two::hide] {
        let two = Two::new();
        let main = two.open("main", None);
        let outer = two.open("outer", Some(&main));
        let inner = two.open("inner", Some(&outer));
        two.use_other_before(&inner);
        put_aside(&two, &inner);
        two.expect_active("outer");
        two.use_other_before(&outer);
        put_aside(&two, &outer);
        two.expect_active("main");
    }
}

/// The main window follows if the dialog in between is minimized, hidden or gone.
pub fn that_cannot_be_active_gives_way_to_its_own() {
    let minimize = |two: &Two, window: &Window| two.fixture.compositor.set_minimized(window.id, true);
    for put_outer_aside in [minimize, Two::hide, Two::destroy] {
        let two = Two::new();
        let main = two.open("main", None);
        let outer = two.open("outer", Some(&main));
        let inner = two.open("inner", Some(&outer));
        two.use_other_before(&inner);
        put_outer_aside(&two, &outer);
        two.expect_active("inner");
        two.destroy(&inner);
        two.expect_active("main");
    }
}

/// The compositor reads that both dialogs are gone before it activates another window.
pub fn that_goes_along_with_the_dialog_gives_way_to_its_own() {
    let two = Two::new();
    let main = two.open("main", None);
    let outer = two.open("outer", Some(&main));
    let inner = two.open("inner", Some(&outer));
    two.use_other_before(&inner);
    let dialogs = [inner.toplevel.clone(), outer.toplevel.clone()];
    two.fixture.run_at_once(&two.program, move |_, _| dialogs.iter().for_each(XdgToplevel::destroy));
    two.wait_until_gone(&outer);
    two.expect_active("main");
}

/// A window that is closed and opened again on its old surface, and named as the parent again.
pub fn that_is_made_again_counts() {
    let two = Two::new();
    let dialog = two.open("dialog", None);
    let main = two.open("main", None);
    let (child, parent) = (dialog.toplevel.clone(), main.toplevel.clone());
    two.program.run(move |_, _| child.set_parent(Some(&parent)));
    two.hide(&main);

    let child = dialog.toplevel.clone();
    two.program.run(move |state, qh| {
        state.destroy_toplevel_role();
        let surface = state.surface().clone();
        let toplevel = state.xdg_surface_of(qh, &surface).get_toplevel(qh, ());
        toplevel.set_title("again".into());
        child.set_parent(Some(&toplevel));
        surface.commit();
    });
    two.fixture.settle();
    two.program.run(|state, qh| state.paint(qh, 200, 100, RED));
    two.fixture.wait_for_toplevel("again", |t| !t.views.is_empty());

    two.use_other_before(&dialog);
    two.destroy(&dialog);
    two.expect_active("again");
}

/// Windows that belong to each other in a circle: `a` to `b` to `c`, and once `b` is gone and `a`
/// belongs to `c`, `c` to `a`. None of them can be active.
pub fn in_a_circle_ends_the_search() {
    let two = Two::new();
    let c = two.open("c", None);
    let b = two.open("b", Some(&c));
    let a = two.open("a", Some(&b));
    let dialog = two.open("dialog", Some(&a));
    two.destroy(&b);
    let (child, parent) = (c.toplevel.clone(), a.toplevel.clone());
    two.program.run(move |_, _| child.set_parent(Some(&parent)));
    two.fixture.settle();
    assert!(two.program.is_connected());

    two.use_other_before(&dialog);
    for window in [&a, &c] {
        two.fixture.compositor.set_minimized(window.id, true);
    }
    two.destroy(&dialog);
    two.expect_active("other");
}

/// A circle that a client asks for outright is a protocol error, which leaves the others alone.
pub fn in_a_plain_circle_is_an_error() {
    let two = Two::new();
    let main = two.open("main", None);
    let dialog = two.open("dialog", Some(&main));
    two.use_other_before(&dialog);
    let (child, parent) = (main.toplevel.clone(), dialog.toplevel.clone());
    two.program.run(move |_, _| child.set_parent(Some(&parent)));
    two.fixture.wait("the client to be ended", || two.fixture.toplevel("dialog").is_none());
    two.fixture.wait_for_toplevel("other", |t| t.activated);
    two.fixture.wait("the keyboard focus", || two.other.log(|log| log.keyboard_focus));
}
