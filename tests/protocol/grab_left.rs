//! What is left when the grab of a menu ends in another way than by closing the menu: a move, a
//! resize or a drag that its client starts, a window that is closed or minimized. smithay counts
//! the open menus of all clients together, so one that is left would get the next client
//! disconnected that opens one. And presses that close a menu or lose their window.

use std::sync::{Arc, Mutex};

use wayland_client::Proxy as _;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::PointerEvent::{Button, Enter, Motion};
use crate::client::{Client, PointerEvent, State};
use crate::{input_method_client, Fixture, Toplevel, BLUE, BTN_LEFT, RED};

const PRESS: PointerEvent = Button(BTN_LEFT, true);
const RELEASE: PointerEvent = Button(BTN_LEFT, false);

/// Two clients with a window each, next to each other. The first window is active.
struct Two {
    fixture: Fixture,
    first: Client,
    one: Toplevel,
    second: Client,
    two: Toplevel,
}

impl Two {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, 300.0, 0.0);
        fixture.compositor.activate(one.id);
        fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
        Self { fixture, first, one, second, two }
    }

    /// The first client has a menu open, from 20,30 to 60,50.
    fn with_menu() -> Self {
        let two = Self::new();
        two.click_on(&two.first, &two.one);
        two.open_menu(&two.first, "one");
        two
    }

    fn wait_for_last(&self, client: &Client, event: PointerEvent) {
        self.fixture.wait(&format!("{event:?}"), || client.log(|log| log.pointer.last() == Some(&event)));
    }

    fn press_on(&self, client: &Client, toplevel: &Toplevel, x: f32, y: f32) {
        self.fixture.compositor.pointer_motion(toplevel.id, x, y);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.wait_for_last(client, PRESS);
    }

    fn click_on(&self, client: &Client, toplevel: &Toplevel) {
        self.press_on(client, toplevel, 10.0, 10.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.wait_for_last(client, RELEASE);
    }

    fn open_menu(&self, client: &Client, title: &str) {
        client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        self.fixture.wait_for_toplevel(title, |t| t.views.len() == 2);
    }

    /// The second client is used and opens a menu, like any client. It gets the keyboard for it.
    fn expect_second_can_open_a_menu(&self) {
        let Self { fixture, second, two, .. } = self;
        fixture.compositor.activate(two.id);
        fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
        self.click_on(second, two);
        self.expect_second_gets_a_menu();
    }

    fn expect_second_gets_a_menu(&self) {
        let Self { fixture, second, .. } = self;
        let entered = second.log(|log| log.keyboard_entered.len());
        second.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        let has_keyboard = || second.log(|log| log.keyboard_entered.len() > entered);
        fixture.wait("an answer to the menu", || {
            has_keyboard() || !second.is_connected() || second.log(|log| log.popups_done) > 0
        });
        assert!(second.is_connected(), "the second client was disconnected for its menu");
        assert_eq!(second.log(|log| log.popups_done), 0, "the menu was refused");
        fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
        assert!(second.is_connected() && self.first.is_connected());
    }

    fn expect_menu_of_first_is_closed(&self) {
        self.fixture.wait("the menu to be closed", || self.first.log(|log| log.popups_done) == 1);
    }

    /// An input method whose window has a menu open.
    fn input_method_with_menu(&self) -> (Client, Toplevel) {
        let (typist, keys) = self.input_method();
        self.open_menu(&typist, "keys");
        (typist, keys)
    }

    /// An input method whose window was clicked on.
    fn input_method(&self) -> (Client, Toplevel) {
        let typist = input_method_client(&self.fixture);
        typist.run(|state, qh| state.show(qh, "keys", 200, 100, BLUE));
        let keys = self.fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
        self.fixture.compositor.set_item_position(keys.id, 0.0, 300.0);
        self.click_on(&typist, &keys);
        (typist, keys)
    }

    /// The pointer gets to the second window without a click.
    fn expect_second_gets_the_pointer(&self) {
        self.fixture.compositor.pointer_motion(self.two.id, 10.0, 10.0);
        self.wait_for_last(&self.second, Enter(10.0, 10.0));
    }
}

fn clear_pointer_log(client: &Client) {
    client.log.lock().unwrap().pointer.clear();
}

pub fn by_a_move() {
    let two = Two::with_menu();
    two.press_on(&two.first, &two.one, 5.0, 5.0);
    two.first.run(|state, _| state.start_move(state.button_serial()));
    two.fixture.wait_for_toplevel("one", |t| t.moving);
    two.fixture.compositor.pointer_button(BTN_LEFT, false);
    two.fixture.wait_for_toplevel("one", |t| !t.moving);
    two.expect_second_can_open_a_menu();
    two.expect_menu_of_first_is_closed();
}

pub fn by_a_resize() {
    let two = Two::with_menu();
    two.press_on(&two.first, &two.one, 5.0, 5.0);
    two.first.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    two.fixture.wait_for_toplevel("one", |t| t.resizing);
    two.fixture.compositor.pointer_button(BTN_LEFT, false);
    two.fixture.wait_for_toplevel("one", |t| !t.resizing);
    two.expect_second_can_open_a_menu();
    two.expect_menu_of_first_is_closed();
}

/// smithay starts a drag only with the serial of the grab, which is that of the menu.
pub fn by_a_drag() {
    let two = Two::new();
    two.click_on(&two.first, &two.one);
    let serial = Arc::new(Mutex::new(0));
    let kept = serial.clone();
    two.first.run(move |state, _| *kept.lock().unwrap() = state.button_serial());
    two.open_menu(&two.first, "one");
    two.press_on(&two.first, &two.one, 30.0, 40.0);
    let serial = *serial.lock().unwrap();
    two.first.run(move |state, qh| {
        let menu = state.popup_surface().clone();
        state.start_drag_from(qh, "dragged", &menu, None, serial);
    });
    two.fixture.wait("the drag", || two.fixture.drag.borrow().active);
    two.fixture.compositor.pointer_button(BTN_LEFT, false);
    two.fixture.wait("the drag to end", || !two.fixture.drag.borrow().active);
    two.expect_second_can_open_a_menu();
    two.expect_menu_of_first_is_closed();
}

/// The client keeps its menu, with the button down in there or not, and the surface of its window
/// or not.
pub fn by_a_closed_window() {
    for pressed in [false, true] {
        for close in [State::destroy_toplevel_role, State::close] {
            let two = Two::with_menu();
            if pressed {
                two.press_on(&two.first, &two.one, 30.0, 40.0);
            }
            two.first.run(move |state, _| close(state));
            two.fixture.wait("the window to go", || two.fixture.toplevel("one").is_none());
            two.expect_second_can_open_a_menu();
        }
    }
}

/// Nothing asks for the pointer after the window has gone, which would end the grab as well.
pub fn by_a_closed_window_without_the_pointer() {
    let two = Two::new();
    two.click_on(&two.second, &two.two);
    two.click_on(&two.first, &two.one);
    two.open_menu(&two.first, "one");
    two.fixture.compositor.pointer_motion(two.two.id, 10.0, 10.0);
    two.first.run(|state, _| state.close());
    two.fixture.wait("the keyboard focus", || two.second.log(|log| log.keyboard_focus));
    two.expect_second_gets_a_menu();
}

/// The client closes the window of its menu and opens a menu in another one in the same breath.
pub fn by_a_closed_window_for_the_next_menu() {
    let fixture = Fixture::new();
    let (client, other) = fixture.client_with_window("other", 200, 100, BLUE);
    let next = Arc::new(Mutex::new(None));
    let made = next.clone();
    // The client can only make popups of the window it opened last. The grab comes later.
    client.run(move |state, qh| {
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        let popup = state.make_popup(qh, &xdg_surface, None);
        *made.lock().unwrap() = Some((surface, xdg_surface, popup));
        state.show(qh, "one", 200, 100, RED);
    });
    let one = fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    let compositor = &fixture.compositor;
    compositor.activate(other.id);
    compositor.activate(one.id);
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || client.log(|log| log.pointer.last() == Some(&RELEASE)));
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    compositor.pointer_motion(other.id, 10.0, 10.0);
    let menu = Arc::new(Mutex::new(0));
    let id = menu.clone();
    client.run(move |state, _| {
        let next = next.lock().unwrap();
        let (surface, _, popup) = next.as_ref().unwrap();
        *id.lock().unwrap() = surface.id().protocol_id();
        state.close();
        state.grab_for(popup);
        surface.commit();
    });
    fixture.wait("the keyboard to be with the next menu", || {
        let menu = *menu.lock().unwrap();
        !client.is_connected() || client.log(|log| log.keyboard_entered.last() == Some(&menu))
    });
    assert!(client.is_connected(), "the client was disconnected for its next menu");
}

pub fn by_a_minimized_input_method() {
    let two = Two::new();
    let (typist, keys) = two.input_method_with_menu();
    two.fixture.compositor.set_minimized(keys.id, true);
    two.expect_second_gets_the_pointer();
    two.fixture.wait("the menu to be closed", || typist.log(|log| log.popups_done) == 1);
    two.expect_second_can_open_a_menu();
}

pub fn by_a_closed_input_method_window() {
    let two = Two::new();
    let (typist, _) = two.input_method_with_menu();
    typist.run(|state, _| state.destroy_toplevel_role());
    two.fixture.wait("the window to go", || two.fixture.toplevel("keys").is_none());
    two.expect_second_gets_the_pointer();
    two.expect_second_can_open_a_menu();
}

/// The grab of the submenu takes the place of that of the menu, which must not close the menu.
pub fn to_a_submenu_of_an_input_method() {
    let two = Two::new();
    let (typist, keys) = two.input_method();
    let menus = Arc::new(Mutex::new(Vec::new()));
    for title in ["menu", "submenu"] {
        let menus = menus.clone();
        typist.run(move |state, qh| {
            let mut menus = menus.lock().unwrap();
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            let popup = state.make_popup(qh, &xdg_surface, menus.last().map(|(parent, _)| parent));
            state.grab_for(&popup);
            surface.commit();
            menus.push((xdg_surface, popup));
            state.toplevel().set_title(title.into());
        });
        two.fixture.wait_for_toplevel(title, |_| true);
    }
    // The client is told of this click after all that opening the submenu led to.
    two.click_on(&typist, &keys);
    assert_eq!(typist.log(|log| log.popups_done), 0);
    // And both are still closed by a click elsewhere.
    two.click_on(&two.second, &two.two);
    two.fixture.wait("both menus to be closed", || typist.log(|log| log.popups_done) == 2);
    assert!(menus.lock().unwrap().iter().all(|(_, popup)| popup.is_alive()));
}

pub fn pointer_leaves_a_menu_without_content() {
    let two = Two::with_menu();
    two.fixture.compositor.pointer_motion(two.one.id, 30.0, 40.0);
    two.wait_for_last(&two.first, Enter(10.0, 10.0));
    two.first.run(|state, _| {
        let menu = state.popup_surface();
        menu.attach(None, 0, 0);
        menu.commit();
    });
    two.wait_for_last(&two.first, Enter(30.0, 40.0));
}

pub fn minimized_window_is_not_given_the_pointer() {
    let two = Two::new();
    let compositor = &two.fixture.compositor;
    compositor.pointer_motion(two.one.id, 10.0, 10.0);
    two.wait_for_last(&two.first, Enter(10.0, 10.0));
    compositor.set_minimized(two.one.id, true);
    two.wait_for_last(&two.first, PointerEvent::Leave);
    clear_pointer_log(&two.first);
    compositor.pointer_motion(two.one.id, 12.0, 12.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    // The first thing it hears of is what comes after its return.
    compositor.set_minimized(two.one.id, false);
    compositor.pointer_motion(two.one.id, 15.0, 15.0);
    two.wait_for_last(&two.first, Enter(15.0, 15.0));
    assert_eq!(two.first.log(|log| log.pointer.clone()), [Enter(15.0, 15.0)]);
}

/// The UI has reported the pointer to another window than that of the press, which it then hides.
fn minimize_with_the_pointer_elsewhere(two: &Two) {
    let compositor = &two.fixture.compositor;
    compositor.pointer_motion(two.two.id, 20.0, 20.0);
    compositor.set_minimized(two.one.id, true);
    // The other window has the pointer now, without the button that is still down.
    two.wait_for_last(&two.second, Enter(20.0, 20.0));
    compositor.pointer_button(BTN_LEFT, false);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    two.wait_for_last(&two.second, RELEASE);
    let buttons = |event: &PointerEvent| matches!(event, Button(..));
    let told: Vec<_> = two.second.log(|log| log.pointer.iter().filter(|event| buttons(event)).cloned().collect());
    assert_eq!(told, [PRESS, RELEASE]);
}

pub fn press_of_a_minimized_window_is_not_released_elsewhere() {
    let two = Two::new();
    two.press_on(&two.first, &two.one, 10.0, 10.0);
    minimize_with_the_pointer_elsewhere(&two);
}

pub fn press_in_the_menu_of_a_minimized_window_is_not_released_elsewhere() {
    let two = Two::with_menu();
    two.press_on(&two.first, &two.one, 30.0, 40.0);
    minimize_with_the_pointer_elsewhere(&two);
}

pub fn press_that_closes_a_menu_gets_its_release() {
    let two = Two::with_menu();
    two.press_on(&two.second, &two.two, 10.0, 10.0);
    two.expect_menu_of_first_is_closed();
    // Below the window.
    two.fixture.compositor.pointer_motion(two.two.id, 10.0, 150.0);
    two.fixture.compositor.pointer_button(BTN_LEFT, false);
    two.fixture.wait("the pointer to leave", || two.second.log(|log| log.pointer.contains(&PointerEvent::Leave)));
    let told = two.second.log(|log| log.pointer.clone());
    assert_eq!(told, [Enter(10.0, 10.0), PRESS, Motion(10.0, 150.0), RELEASE, PointerEvent::Leave]);
}

pub fn press_that_closes_a_menu_can_drag() {
    let two = Two::with_menu();
    two.press_on(&two.second, &two.two, 10.0, 10.0);
    two.second.run(|state, qh| state.start_drag(qh, "dragged"));
    two.fixture.wait("the drag", || two.fixture.drag.borrow().active);
}
