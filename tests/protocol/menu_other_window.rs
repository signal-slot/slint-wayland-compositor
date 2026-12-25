//! A menu in one window of a client while another window of that client is closed or hidden, or
//! asks to be moved.
//!
//! The test client can only change the window it opened last. The menu is therefore made a popup
//! of the first window before the second one is opened, and gets its grab afterwards, once it is
//! settled which window is active. It has no content, as only its grab matters.

use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::Proxy as _;
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use crate::client::{Client, PointerEvent};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

const TYPED: [(u32, bool); 2] = [(KEY_A, true), (KEY_A, false)];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// The window the menu is in.
    Window,
    Menu,
    /// The other window of the same client.
    Sibling,
    /// The window of another client.
    Stranger,
}
use Place::*;

/// The windows that can be active while the menu is open. A UI need not activate a window for a
/// press in it, so it can be another one than that of the menu.
const ACTIVE: [Place; 3] = [Window, Sibling, Stranger];

type Popup = Arc<Mutex<Option<(WlSurface, XdgSurface, XdgPopup)>>>;

/// A client with the windows "one" and "two" and a menu in "one", and another client with a window.
struct Setup {
    fixture: Fixture,
    client: Client,
    stranger: Client,
    one: Toplevel,
    popup: Popup,
    /// The ids of the surfaces of the window of the menu and of the menu.
    surfaces: [u32; 2],
}

impl Setup {
    /// The button stays down after the press the menu opens for.
    fn new(active: Place) -> Self {
        let fixture = Fixture::new();
        let (stranger, other) = fixture.client_with_window("other", 200, 100, BLUE);
        let (client, one) = fixture.client_with_window("one", 200, 100, RED);

        let popup = Popup::default();
        let ids = Arc::new(Mutex::new(None));
        let (made, result) = (popup.clone(), ids.clone());
        client.run(move |state, qh| {
            let window = state.surface().id().protocol_id();
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            let popup = state.make_popup(qh, &xdg_surface, None);
            *result.lock().unwrap() = Some([window, surface.id().protocol_id()]);
            *made.lock().unwrap() = Some((surface, xdg_surface, popup));
            state.show(qh, "two", 200, 100, BLUE);
        });
        let two = fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
        let surfaces = ids.lock().unwrap().expect("the surfaces");

        let compositor = &fixture.compositor;
        // The window of the menu is the one that was used before the others.
        match active {
            Window => compositor.activate(one.id),
            Sibling => {
                compositor.activate(one.id);
                compositor.activate(two.id);
            }
            Stranger => compositor.activate(other.id),
            Menu => unreachable!("a menu is not activated"),
        }
        fixture.wait("the keyboard focus", || {
            let has_focus = |client: &Client| client.log(|log| log.keyboard_focus);
            has_focus(&stranger) == (active == Stranger) && has_focus(&client) == (active != Stranger)
        });

        let this = Self { fixture, client, stranger, one, popup, surfaces };
        this.press_in_one();
        let menu = this.popup.clone();
        this.client.run(move |state, _| {
            let menu = menu.lock().unwrap();
            let (surface, _, popup) = menu.as_ref().expect("the menu");
            state.grab_with(popup, state.button_serial());
            surface.commit();
        });
        this.expect_open();
        this
    }

    fn press_in_one(&self) {
        let presses = || {
            self.client.log(|log| log.pointer.iter().filter(|it| **it == PointerEvent::Button(BTN_LEFT, true)).count())
        };
        let before = presses();
        self.fixture.compositor.pointer_motion(self.one.id, 100.0, 80.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.wait("the press", || presses() > before);
    }

    fn release(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
    }

    /// Waits until the compositor has done what the client was told to do, and the client knows
    /// all it was told until then: the answer, that a commit will not be shown as its surface is
    /// gone, comes after that.
    fn catch_up(&self) {
        let answers = self.client.log(|log| log.presentation.len());
        self.client.run(|state, qh| {
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            state.ask_for_feedback_of(qh, &surface, 0);
            surface.commit();
            xdg_surface.destroy();
            surface.destroy();
        });
        self.fixture.wait("the client to catch up", || self.client.log(|log| log.presentation.len()) > answers);
    }

    /// The menu has not been closed, and gets what is typed.
    fn expect_open(&self) {
        self.catch_up();
        self.expect_keys_go_to(Menu);
        assert_eq!(self.client.log(|log| log.popups_done), 0, "the menu was closed");
    }

    /// Types a letter and looks who gets it.
    fn expect_keys_go_to(&self, place: Place) {
        for client in [&self.client, &self.stranger] {
            client.log.lock().unwrap().keys.clear();
        }
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        let keys = || (self.client.log(|log| log.keys.clone()), self.stranger.log(|log| log.keys.clone()));
        self.fixture.wait("the keys", || keys().0.len() + keys().1.len() >= TYPED.len());
        let got = match keys() {
            (client, stranger) if client == TYPED && stranger.is_empty() => {
                let surface = self.client.log(|log| *log.keyboard_entered.last().unwrap());
                match self.surfaces.iter().position(|it| *it == surface) {
                    Some(0) => Window,
                    Some(_) => Menu,
                    // There is no other one.
                    None => Sibling,
                }
            }
            (client, stranger) if client.is_empty() && stranger == TYPED => Stranger,
            keys => panic!("the keys of the two clients: {keys:?}"),
        };
        assert_eq!(got, place, "who got the keys");
    }

    /// Has the client close the menu, and expects the keys in the window that is active.
    fn close_menu(&self, active: &str) {
        let menu = self.popup.clone();
        self.client.run(move |_, _| {
            let (surface, xdg_surface, popup) = menu.lock().unwrap().take().expect("the menu");
            popup.destroy();
            xdg_surface.destroy();
            surface.destroy();
        });
        self.catch_up();
        self.fixture.wait_for_toplevel(active, |t| t.activated);
        self.expect_keys_go_to(match active {
            "one" => Window,
            "two" => Sibling,
            _ => Stranger,
        });
    }

    /// The other window goes while the menu is open, with the button still down or released.
    fn goes(goes: impl Fn(&Setup)) {
        for active in ACTIVE {
            for released in [false, true] {
                println!("active: {active:?}, released: {released}");
                let setup = Setup::new(active);
                if released {
                    setup.release();
                }
                goes(&setup);
                setup.fixture.wait("the window to go", || setup.fixture.toplevel("two").is_none());
                setup.expect_open();
                setup.release();
                setup.expect_open();
                // If the window that went was the active one, the one used before it takes its place.
                setup.close_menu(if active == Stranger { "other" } else { "one" });
            }
        }
    }
}

pub fn stays_when_the_other_window_is_closed() {
    Setup::goes(|setup| setup.client.run(|state, _| state.close()));
}

pub fn stays_when_the_other_window_is_hidden() {
    Setup::goes(|setup| {
        setup.client.run(|state, _| {
            state.withhold_content();
            state.surface().attach(None, 0, 0);
            state.commit();
        });
    });
}

/// The press is in the window of the menu, or there is none anymore.
pub fn stays_when_the_other_window_asks_to_be_moved() {
    for active in ACTIVE {
        for released in [false, true] {
            println!("active: {active:?}, released: {released}");
            let setup = Setup::new(active);
            if released {
                setup.release();
            }
            setup.catch_up();
            setup.client.log.lock().unwrap().pointer.clear();
            setup.client.run(|state, _| state.start_move(state.button_serial()));
            setup.expect_open();
            assert!(!setup.fixture.toplevel("two").expect("the window").moving);
            // A move would have taken the pointer from the client.
            assert!(!setup.client.log(|log| log.pointer.contains(&PointerEvent::Leave)));
            setup.release();
            setup.expect_open();
            setup.close_menu(match active {
                Window => "one",
                Sibling => "two",
                _ => "other",
            });
        }
    }
}
