//! Who gets the keys when a submenu opens with the same press as the menu it is in, so that both
//! popup grabs name the same serial, and who gets them once one or both are closed.
//!
//! Nothing here waits for a fixed time: `Menus::sync()` tells when the compositor has handled what
//! the client asked for. The menus have no content, as only their grabs matter.

use std::cell::Cell;
use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use crate::client::{Client, PointerEvent, State};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

const TYPED: [(u32, bool); 2] = [(KEY_A, true), (KEY_A, false)];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// The window the menus are in.
    Window,
    Menu,
    Submenu,
    /// The window of another client.
    OtherWindow,
}
use Place::*;

/// How the submenu comes to be.
#[derive(Clone, Copy, Debug)]
enum Opening {
    /// Together with the menu, in one go.
    AtOnce,
    /// Once the menu is there, with the button still down.
    WhilePressed,
    /// Once the menu is there and the button was released.
    AfterRelease,
}

const OPENINGS: [Opening; 3] = [Opening::AtOnce, Opening::WhilePressed, Opening::AfterRelease];

type Popups = Arc<Mutex<Vec<(WlSurface, XdgSurface, XdgPopup)>>>;

/// Two clients with a window each. The first has a menu and a submenu open, for one press.
struct Menus {
    fixture: Fixture,
    first: Client,
    second: Client,
    one: Toplevel,
    two: Toplevel,
    /// The menu and the submenu, without those that were closed.
    popups: Popups,
    /// The ids of the surfaces of the window, the menu and the submenu.
    surfaces: Vec<u32>,
    /// The serial of the press the menus open for. The client only knows the last one, which is
    /// that of the release later on.
    serial: u32,
    synced: Cell<u32>,
}

impl Menus {
    /// The window that is active when the menus open can be that of the other client.
    fn new(opening: Opening, active: Place) -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.activate(one.id);
        fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
        let window = first.log(|log| *log.keyboard_entered.last().unwrap());
        let mut this = Self {
            fixture,
            first,
            second,
            one,
            two,
            popups: Default::default(),
            surfaces: vec![window],
            serial: 0,
            synced: Cell::new(0),
        };
        if active == OtherWindow {
            this.fixture.compositor.activate(this.two.id);
        }
        this.expect_keys_go_to(active);

        let compositor = this.fixture.compositor.clone();
        this.press(Window);
        this.serial = this.last_serial();
        match opening {
            Opening::AtOnce => this.open(2),
            Opening::WhilePressed | Opening::AfterRelease => {
                this.open(1);
                this.expect_keys_go_to(Menu);
                if let Opening::AfterRelease = opening {
                    compositor.pointer_button(BTN_LEFT, false);
                }
                this.open(1);
            }
        }
        // Does nothing if it is up already.
        compositor.pointer_button(BTN_LEFT, false);
        this.expect_keys_go_to(Submenu);
        this.expect_closed_by_compositor(0);
        this
    }

    /// Opens menus in each other, with grabs that all name the serial of the one press.
    fn open(&mut self, count: usize) {
        let popups = self.popups.clone();
        let serial = self.serial;
        self.fixture.run_at_once(&self.first, move |state, qh| {
            let mut popups = popups.lock().unwrap();
            for _ in 0..count {
                let (surface, xdg_surface) = state.new_xdg_surface(qh);
                let popup = state.make_popup(qh, &xdg_surface, popups.last().map(|(_, parent, _)| parent));
                state.grab_with(&popup, serial);
                surface.commit();
                popups.push((surface, xdg_surface, popup));
            }
        });
        self.sync();
        let popups = self.popups.lock().unwrap();
        self.surfaces.truncate(1);
        self.surfaces.extend(popups.iter().map(|(surface, ..)| surface.id().protocol_id()));
    }

    /// The serial of the last press or release the first client was told about.
    fn last_serial(&self) -> u32 {
        let serial = Arc::new(Mutex::new(None));
        let result = serial.clone();
        self.first.run(move |state, _| *result.lock().unwrap() = Some(state.button_serial()));
        self.fixture.wait("the serial", || serial.lock().unwrap().is_some());
        let serial = serial.lock().unwrap().unwrap();
        serial
    }

    /// Presses the button in one of the windows, and waits until its client knows.
    fn press(&self, on: Place) {
        let (client, toplevel) = if on == OtherWindow { (&self.second, &self.two) } else { (&self.first, &self.one) };
        let presses = || {
            client.log(|log| log.pointer.iter().filter(|event| **event == PointerEvent::Button(BTN_LEFT, true)).count())
        };
        let before = presses();
        self.fixture.compositor.pointer_motion(toplevel.id, 100.0, 80.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.wait("the press", || presses() > before);
    }

    fn click(&self, on: Place) {
        self.press(on);
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
    }

    /// Has the client destroy this many of its menus, the last one first.
    fn close(&self, count: usize) {
        let popups = self.popups.clone();
        self.first.run(move |_, _| {
            for _ in 0..count {
                let (surface, xdg_surface, popup) = popups.lock().unwrap().pop().expect("an open menu");
                popup.destroy();
                xdg_surface.destroy();
                surface.destroy();
            }
        });
        self.sync();
    }

    /// Waits until the compositor has handled all requests of the first client: they are handled
    /// in order, and the title is the last.
    fn sync(&self) {
        self.synced.set(self.synced.get() + 1);
        let title = format!("one, synced {}", self.synced.get());
        let new_title = title.clone();
        self.first.run(move |state, _| state.set_title(&new_title));
        self.fixture.wait_for_toplevel(&title, |_| true);
    }

    /// Types a letter and looks who gets it, and on which surface: the last one the keyboard came
    /// to. That is also right after the client has closed menus, as the compositor moves the
    /// keyboard then, and does not leave it to smithay, which would with the next key only.
    fn expect_keys_go_to(&self, place: Place) {
        for client in [&self.first, &self.second] {
            client.log.lock().unwrap().keys.clear();
        }
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        let keys = || (self.first.log(|log| log.keys.clone()), self.second.log(|log| log.keys.clone()));
        self.fixture.wait("the keys", || keys().0.len() + keys().1.len() >= TYPED.len());
        let got = match keys() {
            (first, second) if first == TYPED && second.is_empty() => {
                let surface = self.first.log(|log| *log.keyboard_entered.last().unwrap());
                let index = self.surfaces.iter().position(|it| *it == surface).expect("a surface of the first client");
                [Window, Menu, Submenu][index]
            }
            (first, second) if first.is_empty() && second == TYPED => OtherWindow,
            keys => panic!("the keys of the two clients: {keys:?}"),
        };
        assert_eq!(got, place, "who got the keys");
    }

    /// How many menus the compositor has closed so far.
    fn expect_closed_by_compositor(&self, count: u32) {
        self.fixture.wait("the menus to be closed", || self.first.log(|log| log.popups_done >= count));
        assert_eq!(self.first.log(|log| log.popups_done), count);
    }
}

/// Runs a test for every way to open the menus, while their window is active and while that of the
/// other client is, which must not get the keys of the menus.
fn for_all(test: impl Fn(Menus, Place)) {
    for active in [Window, OtherWindow] {
        for opening in OPENINGS {
            println!("{opening:?}, active: {active:?}");
            test(Menus::new(opening, active), active);
        }
    }
}

pub fn gets_the_keys() {
    for_all(|menus, _| {
        // Not only the first ones, and also when the pointer moves on in the window.
        menus.fixture.compositor.pointer_motion(menus.one.id, 50.0, 50.0);
        menus.expect_keys_go_to(Submenu);
        menus.expect_closed_by_compositor(0);
    });
}

pub fn closed_by_its_client_leaves_the_keys_to_the_menu() {
    for_all(|menus, active| {
        menus.close(1);
        menus.expect_keys_go_to(Menu);
        menus.close(1);
        menus.expect_keys_go_to(active);
        menus.expect_closed_by_compositor(0);
    });
}

pub fn closed_with_its_menu_leaves_the_keys_to_the_active_window() {
    for_all(|menus, active| {
        menus.close(2);
        menus.expect_keys_go_to(active);
        menus.expect_closed_by_compositor(0);
    });
}

/// A press in another surface of the client is for the client, which closes what it wants to.
pub fn closed_for_a_press_in_its_window_leaves_the_keys_to_the_menu() {
    for_all(|menus, active| {
        menus.click(Window);
        menus.expect_keys_go_to(Submenu);
        menus.close(1);
        menus.expect_keys_go_to(Menu);
        menus.click(Window);
        menus.expect_keys_go_to(Menu);
        menus.close(1);
        menus.expect_keys_go_to(active);
        menus.expect_closed_by_compositor(0);
    });
}

/// Nobody activates the other window for the press here, so that it is not what moves the keys.
pub fn closed_with_its_menu_by_a_press_elsewhere() {
    for_all(|menus, active| {
        menus.click(OtherWindow);
        menus.expect_closed_by_compositor(2);
        menus.expect_keys_go_to(active);
        menus.close(2);
        menus.expect_keys_go_to(active);
    });
}

pub fn closed_before_a_press_elsewhere_closes_its_menu() {
    for_all(|menus, active| {
        menus.close(1);
        menus.expect_keys_go_to(Menu);
        menus.click(OtherWindow);
        menus.expect_closed_by_compositor(1);
        menus.expect_keys_go_to(active);
        menus.close(1);
        menus.expect_keys_go_to(active);
    });
}

/// The surface that had the keyboard when a `wl_display.sync` was answered, once it was.
type AtSync = Arc<Mutex<Option<Option<u32>>>>;

impl Dispatch<WlCallback, AtSync> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        _: wl_callback::Event,
        at_sync: &AtSync,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let log = state.log.lock().unwrap();
        let focus = log.keyboard_entered.last().copied().filter(|_| log.keyboard_focus);
        *at_sync.lock().unwrap() = Some(focus);
    }
}

impl Menus {
    /// Closes the last menu and opens others in one go, in what is left, the way Qt does: it asks for a
    /// `wl_display.sync` right after, and goes by who has the keyboard when the answer comes. Tells
    /// which surface that is.
    fn close_as_qt(&mut self, opened: usize) -> Option<u32> {
        let at_sync = AtSync::default();
        let (popups, connection, answer) = (self.popups.clone(), self.first.connection.clone(), at_sync.clone());
        let serial = self.serial;
        // As for Qt, a surface that is destroyed has no keyboard, whether the client is told or not.
        self.first.log.lock().unwrap().keyboard_focus = false;
        self.fixture.run_at_once(&self.first, move |state, qh| {
            let mut popups = popups.lock().unwrap();
            let (old, xdg_surface, popup) = popups.pop().expect("an open menu");
            popup.destroy();
            xdg_surface.destroy();
            connection.display().sync(qh, answer);
            old.destroy();
            for _ in 0..opened {
                let (surface, xdg_surface) = state.new_xdg_surface(qh);
                let popup = state.make_popup(qh, &xdg_surface, popups.last().map(|(_, parent, _)| parent));
                state.grab_with(&popup, serial);
                surface.commit();
                popups.push((surface, xdg_surface, popup));
            }
        });
        self.fixture.wait("the answer", || at_sync.lock().unwrap().is_some());
        self.sync();
        self.surfaces.truncate(1);
        self.surfaces.extend(self.popups.lock().unwrap().iter().map(|(surface, ..)| surface.id().protocol_id()));
        let focus = at_sync.lock().unwrap().unwrap();
        focus
    }
}

/// Qt 5 closes the menu as well if that has not got the keyboard by the answer. No key is needed for it.
pub fn closed_by_its_client_gives_the_keyboard_back_at_once() {
    for_all(|mut menus, _| {
        let menu = menus.surfaces[1];
        assert_eq!(menus.close_as_qt(0), Some(menu), "the menu has the keyboard");
        menus.expect_keys_go_to(Menu);
        menus.expect_closed_by_compositor(0);
    });
}

/// As when the pointer moves on to the next entry of a menu bar.
pub fn menu_replaced_by_the_next_gives_the_keyboard_back_in_between() {
    for_all(|mut menus, active| {
        menus.close(1);
        let window = menus.surfaces[0];
        for _ in 0..3 {
            let expected = (active == Window).then_some(window);
            assert_eq!(menus.close_as_qt(1), expected, "the window has the keyboard, if it is the active one");
            menus.expect_keys_go_to(Menu);
        }
        menus.expect_closed_by_compositor(0);
        assert_eq!(menus.close_as_qt(0), (active == Window).then_some(window), "after the last menu");
        menus.expect_keys_go_to(active);
    });
}

/// Where the UI activates no window for a press, each menu takes the keyboard from the window of
/// another client, and gives it back when it is closed.
pub fn repeated_menus_do_not_end_a_busy_client() {
    let mut menus = Menus::new(Opening::AtOnce, OtherWindow);
    menus.close(2);
    menus.expect_keys_go_to(OtherWindow);
    let held = menus.fixture.keep_busy(&menus.second);
    let serial = menus.serial;
    for _ in 0..10 {
        menus.fixture.run_at_once(&menus.first, move |state, qh| {
            for _ in 0..400 {
                let (surface, xdg_surface) = state.new_xdg_surface(qh);
                let popup = state.make_popup(qh, &xdg_surface, None);
                state.grab_with(&popup, serial);
                popup.destroy();
                xdg_surface.destroy();
                surface.destroy();
            }
        });
        menus.sync();
    }
    drop(held);
    menus.fixture.settle();
    assert!(menus.fixture.toplevel("two").is_some(), "a client ended another one");
    menus.expect_keys_go_to(OtherWindow);

    // It has read everything, so menus open again.
    let closed = menus.first.log(|log| log.popups_done);
    menus.open(1);
    menus.expect_keys_go_to(Menu);
    let held = menus.fixture.keep_busy(&menus.second);
    // Enough for it to be behind, and less than ends it.
    for _ in 0..100 {
        menus.fixture.compositor.close(menus.two.id);
    }
    // It is told nothing of a submenu, as the keyboard is with the menu already.
    menus.open(1);
    menus.expect_keys_go_to(Submenu);
    menus.expect_closed_by_compositor(closed);
    menus.close(2);
    // The next menu would take the keyboard from it.
    menus.open(1);
    menus.expect_closed_by_compositor(closed + 1);
    drop(held);
    menus.expect_keys_go_to(OtherWindow);
}
