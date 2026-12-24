//! Who has the keyboard when the user leaves a window whose menu, a popup with a grab, is open,
//! without a click that would close the menu: another window is activated from a task bar, or the
//! window of the menu is minimized or closed.

use std::sync::{Arc, Mutex};

use crate::client::Client;
use crate::{input_method_client, Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

/// Key codes and whether they were pressed.
type Keys = Vec<(u32, bool)>;

const TYPED: [(u32, bool); 2] = [(KEY_A, true), (KEY_A, false)];

/// Two clients with a window each. The first window is active.
struct Windows {
    fixture: Fixture,
    first: Client,
    second: Client,
    one: Toplevel,
    two: Toplevel,
}

impl Windows {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.activate(one.id);
        fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
        Self { fixture, first, second, one, two }
    }

    /// The same with an open menu in the first window.
    fn with_menu() -> Self {
        let windows = Self::new();
        windows.open_menu(&windows.first, &windows.one);
        assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]), "the menu has the keyboard");
        windows
    }

    fn click(&self, toplevel: &Toplevel) {
        let compositor = &self.fixture.compositor;
        compositor.pointer_motion(toplevel.id, 10.0, 10.0);
        compositor.pointer_button(BTN_LEFT, true);
        compositor.pointer_button(BTN_LEFT, false);
        self.fixture.settle();
    }

    /// Opens a menu with a click, which leaves the pointer on the window.
    fn open_menu(&self, client: &Client, toplevel: &Toplevel) {
        self.click(toplevel);
        client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        self.fixture.wait_for_toplevel(&toplevel.title, |t| t.views.len() == 2);
        self.fixture.settle();
    }

    /// Ends the connection of the first client: its thread ends with the handle, and the
    /// connection with the thread.
    fn disconnect_first(&mut self) {
        let idle = self.fixture.client();
        drop(std::mem::replace(&mut self.first, idle));
        self.fixture.wait("the window to go", || self.fixture.toplevel("one").is_none());
    }

    fn close_second(&self) {
        self.second.run(|state, _| state.close());
        self.fixture.wait("the second window to go", || self.fixture.toplevel("two").is_none());
    }

    /// Types a letter, and tells which keys the clients got of it.
    fn type_a(&self) -> (Keys, Keys) {
        self.fixture.settle();
        self.first.log.lock().unwrap().keys.clear();
        self.second.log.lock().unwrap().keys.clear();
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        self.fixture.settle();
        (self.first.log(|log| log.keys.clone()), self.second.log(|log| log.keys.clone()))
    }

    fn expect_second_has_the_keyboard(&self) {
        assert_eq!(self.type_a(), (vec![], TYPED.to_vec()), "the keys of the first and the second window");
        assert!(self.fixture.toplevel("two").unwrap().activated);
        assert!(self.second.log(|log| log.keyboard_focus));
    }

    fn expect_nobody_has_the_keyboard(&self) {
        assert_eq!(self.type_a(), (vec![], vec![]), "the keys of the first and the second window");
    }

    /// The client is told that its menu is closed, and taking it down changes nothing anymore.
    fn expect_menu_is_closed(&self) {
        assert_eq!(self.first.log(|log| log.popups_done), 1);
        assert!(!self.first.log(|log| log.keyboard_focus));
        self.first.run(|state, _| state.close_popup());
        self.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    }
}

// Another window is activated by the application.

pub fn activated_window_gets_the_keys() {
    let windows = Windows::with_menu();
    windows.fixture.compositor.activate(windows.two.id);
    windows.expect_second_has_the_keyboard();
    windows.expect_menu_is_closed();
    windows.expect_second_has_the_keyboard();

    // Nothing is left of the grab: the second window can open a menu, and go back.
    windows.open_menu(&windows.second, &windows.two);
    assert_eq!(windows.second.log(|log| log.popups_done), 0);
    windows.expect_second_has_the_keyboard();
    windows.fixture.compositor.activate(windows.one.id);
    assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]));
    assert_eq!(windows.second.log(|log| log.popups_done), 1);
}

pub fn activated_window_gets_the_keys_from_nested_menus() {
    for press_for_each in [true, false] {
        let windows = Windows::with_menu();
        windows.first.run(|state, _| state.close_popup());
        let parent = Arc::new(Mutex::new(None));
        for _ in 0..2 {
            if press_for_each {
                windows.click(&windows.one);
            }
            let parent = parent.clone();
            windows.first.run(move |state, qh| {
                let mut parent = parent.lock().unwrap();
                let (surface, xdg_surface) = state.new_xdg_surface(qh);
                state.grab_for(&state.make_popup(qh, &xdg_surface, parent.as_ref()));
                surface.commit();
                *parent = Some(xdg_surface);
            });
            windows.fixture.settle();
        }
        assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]));
        assert_eq!(windows.first.log(|log| log.popups_done), 0);
        windows.fixture.compositor.activate(windows.two.id);
        windows.expect_second_has_the_keyboard();
        assert_eq!(windows.first.log(|log| log.popups_done), 2);
    }
}

pub fn activated_window_of_the_same_client_gets_the_keys() {
    let windows = Windows::with_menu();
    windows.first.run(|state, qh| state.show(qh, "three", 100, 100, BLUE));
    let three = windows.fixture.wait_for_toplevel("three", |t| !t.views.is_empty());
    windows.fixture.compositor.activate(three.id);
    windows.fixture.wait_for_toplevel("three", |t| t.activated);
    // The keys do not tell which of its surfaces has them, but an open menu would.
    windows.fixture.wait("the menu to be closed", || windows.first.log(|log| log.popups_done == 1));
    assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]));
}

pub fn activated_window_keeps_its_own_menu() {
    let windows = Windows::with_menu();
    windows.fixture.compositor.activate(windows.one.id);
    assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]));
    assert_eq!(windows.first.log(|log| log.popups_done), 0);

    // Also when it was not the active one: a client with nothing but the pointer can open a menu.
    windows.first.run(|state, _| state.close_popup());
    windows.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    windows.fixture.compositor.activate(windows.two.id);
    windows.open_menu(&windows.first, &windows.one);
    windows.fixture.compositor.activate(windows.one.id);
    assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]));
    assert_eq!(windows.first.log(|log| log.popups_done), 0);
}

pub fn keys_are_released_in_the_menu() {
    let windows = Windows::with_menu();
    windows.first.log.lock().unwrap().keys.clear();
    windows.fixture.compositor.key("a", true);
    windows.fixture.wait("the key", || windows.first.log(|log| log.keys == [(KEY_A, true)]));
    windows.fixture.compositor.activate(windows.two.id);
    windows.fixture.wait("the release", || windows.first.log(|log| log.keys == TYPED));
    // Which the second window has nothing to do with.
    windows.fixture.compositor.key("a", false);
    windows.fixture.settle();
    assert_eq!(windows.second.log(|log| log.keys.clone()), []);
    assert_eq!(windows.first.log(|log| log.keys.clone()), TYPED);
    windows.expect_second_has_the_keyboard();
}

pub fn menu_of_an_input_method_stays_open() {
    let windows = Windows::new();
    let compositor = &windows.fixture.compositor;
    let typist = input_method_client(&windows.fixture);
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    let keys = windows.fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    windows.open_menu(&typist, &keys);
    let expect_menu_is_open = || {
        assert_eq!(typist.log(|log| log.popups_done), 0);
        assert_eq!(windows.fixture.toplevel("keys").unwrap().views.len(), 2);
    };

    compositor.activate(windows.two.id);
    windows.expect_second_has_the_keyboard();
    expect_menu_is_open();
    compositor.set_minimized(windows.two.id, true);
    assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]));
    expect_menu_is_open();
    compositor.set_minimized(windows.one.id, true);
    windows.expect_nobody_has_the_keyboard();
    expect_menu_is_open();
}

// The window of the menu is minimized.

pub fn minimized_window_hands_on_the_keys() {
    let windows = Windows::with_menu();
    windows.fixture.compositor.set_minimized(windows.one.id, true);
    windows.expect_second_has_the_keyboard();
    windows.expect_menu_is_closed();
    windows.expect_second_has_the_keyboard();
}

pub fn minimized_only_window_gets_no_keys() {
    let windows = Windows::with_menu();
    windows.close_second();
    windows.fixture.compositor.set_minimized(windows.one.id, true);
    windows.expect_nobody_has_the_keyboard();
    windows.expect_menu_is_closed();
    windows.expect_nobody_has_the_keyboard();

    // It gets them again when it comes back.
    windows.fixture.compositor.activate(windows.one.id);
    assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]));
}

pub fn minimized_window_that_is_not_active_gets_no_keys() {
    let windows = Windows::new();
    windows.fixture.compositor.activate(windows.two.id);
    windows.open_menu(&windows.first, &windows.one);
    assert_eq!(windows.type_a(), (TYPED.to_vec(), vec![]), "the menu has the keyboard");
    windows.fixture.compositor.set_minimized(windows.one.id, true);
    windows.expect_second_has_the_keyboard();
    windows.expect_menu_is_closed();
}

// The window of the menu closes.

pub fn closed_window_hands_on_the_keys() {
    let windows = Windows::with_menu();
    windows.first.run(|state, _| {
        state.close_popup();
        state.close();
    });
    windows.fixture.wait("the window to go", || windows.fixture.toplevel("one").is_none());
    windows.expect_second_has_the_keyboard();
}

/// Which the client must not do.
pub fn closed_window_that_leaves_its_menu_hands_on_the_keys() {
    let windows = Windows::with_menu();
    windows.first.run(|state, _| state.close());
    windows.fixture.wait("the window to go", || windows.fixture.toplevel("one").is_none());
    windows.expect_second_has_the_keyboard();
}

pub fn closed_only_window_leaves_the_keys_to_the_next() {
    let windows = Windows::with_menu();
    windows.close_second();
    windows.first.run(|state, _| {
        state.close_popup();
        state.close();
    });
    windows.fixture.wait("the window to go", || windows.fixture.toplevel("one").is_none());
    windows.expect_nobody_has_the_keyboard();

    windows.second.run(|state, qh| state.show(qh, "two", 200, 100, BLUE));
    let two = windows.fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    windows.fixture.compositor.activate(two.id);
    windows.expect_second_has_the_keyboard();
}

pub fn closed_window_that_is_not_active_hands_on_the_keys() {
    let windows = Windows::new();
    windows.fixture.compositor.activate(windows.two.id);
    windows.open_menu(&windows.first, &windows.one);
    windows.first.run(|state, _| {
        state.close_popup();
        state.close();
    });
    windows.fixture.wait("the window to go", || windows.fixture.toplevel("one").is_none());
    windows.expect_second_has_the_keyboard();
}

/// The surface stays, without being a window anymore, and so does the menu.
pub fn closed_window_that_leaves_its_surface_hands_on_the_keys() {
    for is_active in [true, false] {
        let windows = Windows::new();
        if !is_active {
            windows.fixture.compositor.activate(windows.two.id);
        }
        windows.open_menu(&windows.first, &windows.one);
        windows.first.run(|state, _| state.toplevel().destroy());
        windows.fixture.wait("the window to go", || windows.fixture.toplevel("one").is_none());
        windows.expect_second_has_the_keyboard();
    }
}

// The client of the menu is gone. With libwayland-server (`bind-wayland-display`), sending it
// anything while its objects are destroyed one by one ends the compositor.

/// With and without a key that is down.
pub fn disconnected_window_hands_on_the_keys() {
    for key in [false, true] {
        let mut windows = Windows::with_menu();
        if key {
            windows.fixture.compositor.key("b", true);
            windows.fixture.settle();
        }
        windows.disconnect_first();
        windows.expect_second_has_the_keyboard();
    }
}

pub fn disconnected_only_window_leaves_the_keys_to_the_next() {
    for key in [false, true] {
        let mut windows = Windows::with_menu();
        windows.close_second();
        if key {
            windows.fixture.compositor.key("b", true);
            windows.fixture.settle();
        }
        windows.disconnect_first();
        windows.expect_nobody_has_the_keyboard();

        windows.second.run(|state, qh| state.show(qh, "two", 200, 100, BLUE));
        let two = windows.fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
        windows.fixture.compositor.activate(two.id);
        windows.expect_second_has_the_keyboard();
    }
}

/// Of two windows of the client, the one that is left when the other is destroyed would be next.
pub fn disconnected_windows_hand_on_the_keys() {
    for with_menu in [false, true] {
        for first_is_active in [false, true] {
            let mut windows = Windows::new();
            windows.first.run(|state, qh| state.show(qh, "three", 200, 100, BLUE));
            let three = windows.fixture.wait_for_toplevel("three", |t| !t.views.is_empty());
            let (before, active) = if first_is_active { (&three, &windows.one) } else { (&windows.one, &three) };
            windows.fixture.compositor.activate(before.id);
            windows.fixture.compositor.activate(active.id);
            if with_menu {
                // The client opens it in the window it made last, whichever is active.
                windows.open_menu(&windows.first, &three);
            }
            windows.disconnect_first();
            windows.fixture.wait("the other window to go", || windows.fixture.toplevel("three").is_none());
            windows.expect_second_has_the_keyboard();
        }
    }
}
