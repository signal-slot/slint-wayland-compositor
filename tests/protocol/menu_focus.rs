//! Who has the keyboard once a menu, a popup with a grab, is gone.

use std::sync::{Arc, Mutex};

use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use crate::client::{Client, PointerEvent};
use crate::{wait_for_text_input, Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

const BTN_RIGHT: u32 = 0x111;

/// Two clients with a window and a text input each. The first one has a menu open.
struct Menu {
    fixture: Fixture,
    first: Client,
    second: Client,
    one: Toplevel,
    two: Toplevel,
}

impl Menu {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        for client in [&first, &second] {
            client.run(|state, qh| state.add_text_input(qh));
        }
        fixture.compositor.activate(one.id);
        wait_for_text_input(&fixture, &first, &["enter"]);
        let menu = Self { fixture, first, second, one, two };
        menu.click(&menu.one);
        menu.open(&menu.first, "one");
        wait_for_text_input(&menu.fixture, &menu.first, &["enter", "leave", "enter another surface"]);
        menu
    }

    fn click(&self, on: &Toplevel) {
        let compositor = &self.fixture.compositor;
        compositor.pointer_motion(on.id, 10.0, 10.0);
        compositor.pointer_button(BTN_LEFT, true);
        compositor.pointer_button(BTN_LEFT, false);
        // The press is what a menu is opened for, and tells the client of a menu to close it.
        self.catch_up();
        self.fixture.settle();
    }

    /// Waits until the compositor has done what the clients were told to do, and the clients
    /// know all it has told them until then. A busy machine can take longer than any pause.
    fn catch_up(&self) {
        for client in [&self.first, &self.second] {
            // The answer comes after everything that was sent before it: that a commit will
            // not be shown, as its surface is gone. This takes no window.
            let answers = client.log(|log| log.presentation.len());
            client.run(|state, qh| {
                let (surface, xdg_surface) = state.new_xdg_surface(qh);
                state.ask_for_feedback_of(qh, &surface, 0);
                surface.commit();
                xdg_surface.destroy();
                surface.destroy();
            });
            self.fixture.wait("the client to catch up", || client.log(|log| log.presentation.len()) > answers);
        }
    }

    fn open(&self, client: &Client, title: &str) {
        client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        self.fixture.wait_for_toplevel(title, |t| t.views.len() == 2);
        self.fixture.settle();
    }

    fn activate_second(&self) {
        self.fixture.compositor.activate(self.two.id);
        self.fixture.wait_for_toplevel("two", |t| t.activated);
    }

    /// Types a letter, and tells which keys the clients got of it.
    fn type_a(&self) -> (Keys, Keys) {
        // Whatever the end of the menu leads to has happened then.
        self.catch_up();
        self.fixture.settle();
        let clear = |client: &Client| client.log.lock().unwrap().keys.clear();
        clear(&self.first);
        clear(&self.second);
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        self.catch_up();
        self.fixture.settle();
        (self.first.log(|log| log.keys.clone()), self.second.log(|log| log.keys.clone()))
    }

    fn expect_second_has_the_keyboard(&self) {
        assert_eq!(self.type_a(), (vec![], TYPED.to_vec()), "the keys of the first and the second window");
        assert!(self.second.log(|log| log.keyboard_focus));
        wait_for_text_input(&self.fixture, &self.second, &["enter"]);
    }
}

/// Key codes and whether they were pressed.
type Keys = Vec<(u32, bool)>;

const TYPED: [(u32, bool); 2] = [(KEY_A, true), (KEY_A, false)];

pub fn follows_a_click_on_another_window() {
    let menu = Menu::new();
    menu.activate_second();
    menu.click(&menu.two);
    assert_eq!(menu.first.log(|log| log.popups_done), 1);
    menu.expect_second_has_the_keyboard();
    // It went there right away, and not by way of the window of the menu.
    wait_for_text_input(&menu.fixture, &menu.first, &["enter", "leave", "enter another surface", "leave"]);
    // The click that closes the menu counts for the window it goes to.
    let buttons = menu.second.log(|log| {
        log.pointer.iter().filter(|event| matches!(event, PointerEvent::Button(..))).cloned().collect::<Vec<_>>()
    });
    assert_eq!(buttons, [PointerEvent::Button(BTN_LEFT, true), PointerEvent::Button(BTN_LEFT, false)]);
}

pub fn follows_when_the_client_closes_the_menu() {
    let menu = Menu::new();
    menu.activate_second();
    menu.first.run(|state, _| state.close_popup());
    menu.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    menu.expect_second_has_the_keyboard();
}

pub fn follows_when_the_client_disconnects() {
    // Whether the other window was active before, or is because the one of the menu is gone.
    for activate in [true, false] {
        let mut menu = Menu::new();
        if activate {
            menu.activate_second();
        }
        // Its thread ends with the handle, and the connection with the thread.
        let idle = menu.fixture.client();
        drop(std::mem::replace(&mut menu.first, idle));
        menu.fixture.wait("the window to go", || menu.fixture.toplevel("one").is_none());
        menu.expect_second_has_the_keyboard();
    }
}

pub fn follows_to_another_window_of_the_client() {
    let menu = Menu::new();
    menu.first.run(|state, qh| state.show(qh, "three", 100, 100, BLUE));
    let three = menu.fixture.wait_for_toplevel("three", |t| !t.views.is_empty());
    menu.fixture.compositor.activate(three.id);
    menu.click(&three);
    menu.first.run(|state, _| state.close_popup());
    // "enter" is the window made last. That the keyboard left a surface it has destroyed is
    // nothing the client is told.
    wait_for_text_input(&menu.fixture, &menu.first, &["enter", "leave", "enter another surface", "enter"]);
    assert_eq!(menu.type_a(), (TYPED.to_vec(), vec![]));
}

/// The menu stays open, but the grab ends as the client has its window moved.
pub fn follows_when_a_move_ends_the_grab() {
    let menu = Menu::new();
    let compositor = &menu.fixture.compositor;
    compositor.pointer_motion(menu.one.id, 25.0, 35.0);
    compositor.pointer_button(BTN_LEFT, true);
    menu.fixture.settle();
    menu.activate_second();
    menu.first.run(|state, _| state.start_move(state.button_serial()));
    menu.fixture.wait_for_toplevel("one", |t| t.moving);
    compositor.pointer_button(BTN_LEFT, false);
    menu.expect_second_has_the_keyboard();
}

pub fn stays_without_another_activation() {
    let menu = Menu::new();
    assert_eq!(menu.type_a(), (TYPED.to_vec(), vec![]));
    // The key that closes the menu is still down then, and goes up in the window.
    menu.fixture.compositor.key("b", true);
    menu.fixture.wait("the key", || menu.first.log(|log| log.keys.len() == 3));
    menu.first.run(|state, _| state.close_popup());
    // The surface the text input was in is gone, which it is not told about.
    menu.fixture.wait("the text input", || menu.first.log(|log| log.text_input.last().unwrap().1 == "enter"));
    menu.fixture.settle();
    assert_eq!(menu.first.log(|log| log.keys.len()), 3);
    menu.fixture.compositor.key("b", false);
    menu.fixture.wait("the release", || menu.first.log(|log| log.keys.len() == 4));
    assert_eq!(menu.type_a(), (TYPED.to_vec(), vec![]));
    assert!(menu.first.log(|log| log.keyboard_focus));
}

pub fn is_with_nobody_after_minimizing_the_only_window() {
    let menu = Menu::new();
    menu.second.run(|state, _| state.close());
    menu.fixture.wait("the window to go", || menu.fixture.toplevel("two").is_none());
    menu.first.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    menu.fixture.wait("the text field", || menu.fixture.text_input.borrow().enabled);

    menu.fixture.compositor.set_minimized(menu.one.id, true);
    menu.first.run(|state, _| state.close_popup());
    menu.fixture.wait("the text field to be gone", || !menu.fixture.text_input.borrow().enabled);
    assert_eq!(menu.type_a(), (vec![], vec![]));
    assert!(!menu.first.log(|log| log.text_input.last().unwrap().1 == "enter"));

    menu.fixture.compositor.activate(menu.one.id);
    assert_eq!(menu.type_a(), (TYPED.to_vec(), vec![]));
}

pub fn releases_keys_where_they_were_pressed() {
    let menu = Menu::new();
    menu.fixture.compositor.key("a", true);
    menu.fixture.wait("the key", || menu.first.log(|log| log.keys == [(KEY_A, true)]));
    menu.activate_second();
    menu.click(&menu.two);
    menu.fixture.wait("the release", || menu.first.log(|log| log.keys == TYPED));
    // Which the second window has nothing to do with.
    menu.fixture.compositor.key("a", false);
    menu.fixture.settle();
    assert_eq!(menu.second.log(|log| log.keys.clone()), []);
    menu.expect_second_has_the_keyboard();
}

/// Menus that are open in each other, the first one in the window.
type Menus = Arc<Mutex<Vec<(XdgSurface, XdgPopup)>>>;

/// Opens a menu in the last one, for the last press.
fn open_nested(client: &Client, menus: &Menus) {
    let menus = menus.clone();
    client.run(move |state, qh| {
        let mut menus = menus.lock().unwrap();
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        let popup = state.make_popup(qh, &xdg_surface, menus.last().map(|(parent, _)| parent));
        state.grab_for(&popup);
        surface.commit();
        menus.push((xdg_surface, popup));
    });
}

pub fn follows_after_nested_menus() {
    let menu = Menu::new();
    menu.first.run(|state, _| state.close_popup());
    menu.fixture.settle();
    // Each one with a press of its own.
    let menus = Menus::default();
    for _ in 0..3 {
        menu.click(&menu.one);
        open_nested(&menu.first, &menus);
        // Before the next press, and before the other window is activated.
        menu.catch_up();
        menu.fixture.settle();
    }
    menu.activate_second();
    let close_last = || {
        let menus = menus.clone();
        menu.first.run(move |_, _| {
            let (xdg_surface, popup) = menus.lock().unwrap().pop().unwrap();
            popup.destroy();
            xdg_surface.destroy();
        });
    };
    // As long as there is one, it has the keyboard.
    for _ in 0..2 {
        close_last();
        assert_eq!(menu.type_a(), (TYPED.to_vec(), vec![]));
    }
    close_last();
    menu.expect_second_has_the_keyboard();
    assert_eq!(menu.first.log(|log| log.popups_done), 0);
}

/// A client that was told that its menu is closed can take its time to destroy it, which is
/// of no concern to the menus of others.
pub fn is_not_held_by_a_menu_that_was_closed() {
    let menu = Menu::new();
    menu.activate_second();
    menu.click(&menu.two);
    menu.open(&menu.second, "two");
    menu.fixture.compositor.activate(menu.one.id);
    menu.second.run(|state, _| state.close_popup());
    menu.fixture.wait_for_toplevel("two", |t| t.views.len() == 1);
    assert_eq!(menu.type_a(), (TYPED.to_vec(), vec![]));
}

/// The grab is refused because the button that is down was not pressed for it.
pub fn is_not_held_by_a_menu_that_was_refused() {
    let menu = Menu::new();
    let compositor = &menu.fixture.compositor;
    menu.first.run(|state, _| state.close_popup());
    menu.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    // Smithay keeps the pointer's part of the grab until then.
    compositor.pointer_motion(menu.one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_RIGHT, true);
    menu.fixture.settle();
    menu.first.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    menu.fixture.wait("the menu to be refused", || menu.first.log(|log| log.popups_done == 1));
    compositor.pointer_button(BTN_LEFT, false);
    compositor.pointer_button(BTN_RIGHT, false);
    menu.activate_second();
    menu.expect_second_has_the_keyboard();
}
