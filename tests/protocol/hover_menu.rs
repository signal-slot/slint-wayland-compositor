//! Menus, which are popups with a grab, of a window that is not the active one. If the pointer is
//! merely over it, the keys stay with the window in use.

use std::sync::{Arc, Mutex};

use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use crate::client::{Client, PointerEvent};
use crate::{input_method_client, Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

/// Two clients with a window each. The second one is active, and the pointer is over the first.
struct Hover {
    fixture: Fixture,
    first: Client,
    second: Client,
    one: Toplevel,
    two: Toplevel,
}

/// Where a letter that is typed arrives.
#[derive(Debug, PartialEq)]
enum Keys {
    First,
    Second,
}

impl Hover {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.activate(two.id);
        fixture.wait("the keyboard", || second.log(|log| log.keyboard_focus));
        let hover = Self { fixture, first, second, one, two };
        hover.move_to(&hover.one, 10.0);
        let entered = |log: &crate::client::Log| matches!(log.pointer.last(), Some(PointerEvent::Enter(..)));
        hover.fixture.wait("the pointer", || hover.first.log(entered));
        assert_eq!(hover.keys(), Keys::Second);
        hover
    }

    /// With the first window pressed, which this UI does not activate for it.
    fn pressed() -> Self {
        let hover = Self::new();
        hover.click();
        hover
    }

    fn move_to(&self, toplevel: &Toplevel, position: f32) {
        self.fixture.compositor.pointer_motion(toplevel.id, position, position);
    }

    fn button(&self, pressed: bool) {
        self.fixture.compositor.pointer_button(BTN_LEFT, pressed);
        self.fixture.settle();
    }

    fn click(&self) {
        self.button(true);
        self.button(false);
    }

    fn open_menu(&self, client: &Client) {
        client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        self.fixture.settle();
    }

    fn keys(&self) -> Keys {
        self.fixture.settle();
        for client in [&self.first, &self.second] {
            client.log.lock().unwrap().keys.clear();
        }
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        self.fixture.settle();
        let typed = |client: &Client| match client.log(|log| log.keys.clone()).as_slice() {
            [] => false,
            [(KEY_A, true), (KEY_A, false)] => true,
            keys => panic!("{keys:?}"),
        };
        match (typed(&self.first), typed(&self.second)) {
            (true, false) => Keys::First,
            (false, true) => Keys::Second,
            typed => panic!("{typed:?}"),
        }
    }

    fn menus_closed(&self) -> u32 {
        self.first.log(|log| log.popups_done)
    }

    /// The first client asks for a menu, and gets it with the keys.
    fn expect_menu(&self) {
        self.open_menu(&self.first);
        assert_eq!((self.keys(), self.menus_closed()), (Keys::First, 0));
    }

    /// The first client asks for a menu, and is told that it is closed.
    fn expect_no_menu(&self) {
        let before = self.menus_closed();
        self.open_menu(&self.first);
        assert_eq!((self.keys(), self.menus_closed()), (Keys::Second, before + 1));
        assert!(self.first.is_connected());
    }
}

/// The keys are with the active window, whether the menu was refused or opened after a press.
fn after_both(close: impl Fn(&mut Hover)) {
    for pressed in [false, true] {
        let mut hover = if pressed { Hover::pressed() } else { Hover::new() };
        hover.open_menu(&hover.first);
        close(&mut hover);
        assert_eq!(hover.keys(), Keys::Second, "pressed: {pressed}");
        assert!(hover.second.log(|log| log.keyboard_focus));
    }
}

pub fn gets_no_keys() {
    let hover = Hover::new();
    hover.expect_no_menu();
    // Asking again does not help, nor does moving the pointer.
    hover.first.run(|state, _| state.close_popup());
    hover.move_to(&hover.one, 50.0);
    hover.expect_no_menu();
}

pub fn leaves_the_keys_when_the_client_closes_it() {
    after_both(|hover| hover.first.run(|state, _| state.close_popup()));
}

pub fn leaves_the_keys_after_a_press_elsewhere() {
    after_both(|hover| {
        hover.move_to(&hover.two, 10.0);
        hover.click();
        assert_eq!(hover.menus_closed(), 1);
    });
}

pub fn leaves_the_keys_when_the_client_leaves() {
    after_both(|hover| {
        // Its thread ends with the handle, and the connection with the thread.
        let idle = hover.fixture.client();
        drop(std::mem::replace(&mut hover.first, idle));
        hover.fixture.wait("the window to go", || hover.fixture.toplevel("one").is_none());
    });
}

pub fn opens_on_a_press() {
    let hover = Hover::new();
    hover.button(true);
    hover.expect_menu();
    hover.button(false);
    assert_eq!((hover.keys(), hover.menus_closed()), (Keys::First, 0));
}

pub fn opens_after_the_release() {
    let hover = Hover::pressed();
    // The hand is not that still.
    hover.move_to(&hover.one, 12.0);
    hover.expect_menu();
}

pub fn needs_a_press_since_the_pointer_came() {
    // Away to another window, and to where there is none.
    for elsewhere in [true, false] {
        let hover = Hover::pressed();
        if elsewhere {
            hover.move_to(&hover.two, 10.0);
        } else {
            hover.fixture.compositor.pointer_leave();
        }
        hover.move_to(&hover.one, 10.0);
        hover.expect_no_menu();
        hover.first.run(|state, _| state.close_popup());
        hover.fixture.settle();
        hover.click();
        hover.open_menu(&hover.first);
        assert_eq!((hover.keys(), hover.menus_closed()), (Keys::First, 1));
    }
}

/// The tap activates the window, and the pointer leaves with the finger.
pub fn opens_after_a_tap() {
    let hover = Hover::new();
    hover.fixture.compositor.pointer_leave();
    hover.fixture.compositor.activate(hover.one.id);
    hover.move_to(&hover.one, 10.0);
    hover.fixture.compositor.pointer_button(BTN_LEFT, true);
    hover.fixture.compositor.pointer_button(BTN_LEFT, false);
    hover.fixture.compositor.pointer_leave();
    hover.fixture.settle();
    hover.expect_menu();
}

/// The menus that are open, the last one in the one before.
type Menus = Arc<Mutex<Vec<(XdgSurface, XdgPopup)>>>;

/// Opens a menu in the last one, or in the window, with the serial of the last press.
fn open_nested(hover: &Hover, menus: &Menus) {
    let menus = menus.clone();
    hover.first.run(move |state, qh| {
        let mut menus = menus.lock().unwrap();
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        let popup = state.make_popup(qh, &xdg_surface, menus.last().map(|(parent, _)| parent));
        state.grab_for(&popup);
        surface.commit();
        menus.push((xdg_surface, popup));
    });
    hover.fixture.settle();
}

fn close_last(hover: &Hover, menus: &Menus) {
    let menus = menus.clone();
    hover.first.run(move |_, _| {
        let (xdg_surface, popup) = menus.lock().unwrap().pop().expect("a menu");
        popup.destroy();
        xdg_surface.destroy();
    });
    hover.fixture.settle();
}

pub fn opens_submenus_without_a_press() {
    let hover = Hover::pressed();
    let menus = Menus::default();
    open_nested(&hover, &menus);
    for _ in 0..2 {
        // To the item of the submenu, the second time by way of the other window.
        hover.move_to(&hover.one, 15.0);
        open_nested(&hover, &menus);
        assert_eq!((hover.keys(), hover.menus_closed()), (Keys::First, 0));
        close_last(&hover, &menus);
        hover.move_to(&hover.two, 10.0);
    }
    close_last(&hover, &menus);
    assert_eq!(hover.keys(), Keys::Second);
}

/// What a menu bar does when the pointer moves on to its next item. The keys are with the active
/// window between the menus.
pub fn opens_the_next_menu_without_a_press() {
    let hover = Hover::pressed();
    let menus = Menus::default();
    open_nested(&hover, &menus);
    // Outside of the client while the menu is open.
    hover.move_to(&hover.two, 10.0);
    hover.move_to(&hover.one, 40.0);
    close_last(&hover, &menus);
    assert_eq!(hover.keys(), Keys::Second);
    open_nested(&hover, &menus);
    assert_eq!((hover.keys(), hover.menus_closed()), (Keys::First, 0));
    // Not once the pointer has left without a menu.
    close_last(&hover, &menus);
    hover.move_to(&hover.two, 10.0);
    hover.move_to(&hover.one, 40.0);
    open_nested(&hover, &menus);
    assert_eq!((hover.keys(), hover.menus_closed()), (Keys::Second, 1));
}

/// In the active window, while the pointer is over the other one.
pub fn opens_with_a_key() {
    let hover = Hover::new();
    hover.fixture.compositor.key("a", true);
    hover.fixture.compositor.key("a", false);
    hover.open_menu(&hover.second);
    assert_eq!(hover.keys(), Keys::Second);
    assert_eq!(hover.second.log(|log| log.popups_done), 0);
    hover.fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
}

/// It does not get the keys in any case.
pub fn opens_in_an_input_method() {
    let hover = Hover::new();
    let typist = input_method_client(&hover.fixture);
    typist.run(|state, qh| state.show(qh, "keys", 50, 50, BLUE));
    let keys = hover.fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    hover.move_to(&keys, 10.0);
    hover.open_menu(&typist);
    assert_eq!(hover.keys(), Keys::Second);
    assert_eq!(typist.log(|log| (log.popups_done, log.keys.len())), (0, 0));
}

pub fn opens_in_windows_of_the_same_client() {
    // Pressed in one window, and opened in the other one the pointer went to.
    let hover = Hover::pressed();
    hover.first.run(|state, qh| state.show(qh, "three", 200, 100, RED));
    let three = hover.fixture.wait_for_toplevel("three", |t| !t.views.is_empty());
    hover.move_to(&three, 10.0);
    hover.expect_menu();

    // Another window of the client is the active one.
    let hover = Hover::new();
    hover.first.run(|state, qh| state.show(qh, "three", 200, 100, RED));
    let three = hover.fixture.wait_for_toplevel("three", |t| !t.views.is_empty());
    hover.fixture.compositor.activate(hover.one.id);
    hover.move_to(&three, 10.0);
    hover.expect_menu();
}

/// File managers ask what to do with what was dropped on them.
pub fn opens_after_a_drop() {
    let hover = Hover::new();
    hover.move_to(&hover.two, 10.0);
    hover.button(true);
    hover.second.run(|state, qh| state.start_drag(qh, "dragged"));
    hover.fixture.settle();
    // As a UI reports it, to the window the button went down in.
    hover.fixture.compositor.set_item_position(hover.one.id, 0.0, 0.0);
    hover.fixture.compositor.set_item_position(hover.two.id, 300.0, 0.0);
    hover.fixture.compositor.pointer_motion(hover.two.id, -250.0, 60.0);
    hover.fixture.wait("the drag", || hover.first.log(|log| !log.drag.is_empty()));
    // The target answers that it takes the text.
    hover.fixture.settle();
    hover.button(false);
    hover.fixture.wait("the drop", || hover.first.log(|log| !log.dropped.is_empty()));
    hover.expect_menu();
}

/// Like a tooltip.
pub fn is_no_matter_without_a_grab() {
    let hover = Hover::new();
    hover.first.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    hover.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    assert_eq!((hover.keys(), hover.menus_closed()), (Keys::Second, 0));
}
