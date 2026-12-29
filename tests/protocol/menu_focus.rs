//! Who has the keyboard once a menu, a popup with a grab, is gone.

use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Proxy as _, QueueHandle};
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use crate::client::{Client, PointerEvent, State};
use crate::{input_method_client, wait_for_text_input, Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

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
    // "enter" is the window made last. The activation has closed the menu, which the keyboard left.
    wait_for_text_input(&menu.fixture, &menu.first, &["enter", "leave", "enter another surface", "leave", "enter"]);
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
    // Before the menus are opened, as it would close them.
    menu.activate_second();
    // Each one with a press of its own.
    let menus = Menus::default();
    for _ in 0..3 {
        menu.click(&menu.one);
        open_nested(&menu.first, &menus);
        // Before the next press, and before the other window is activated.
        menu.catch_up();
        menu.fixture.settle();
    }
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
    // It had the keyboard before the menus were opened.
    menu.second.log.lock().unwrap().text_input.clear();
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

/// Menus by their number, `None` for those that were closed.
type NumberedMenus = Arc<Mutex<Vec<Option<(WlSurface, XdgSurface, XdgPopup)>>>>;

/// The menus of the first window, with the keys followed from surface to surface.
struct Submenus {
    menu: Menu,
    /// The ids of the surfaces of the window and of all menus, in the order they were opened.
    surfaces: Vec<u32>,
    open: NumberedMenus,
    /// The serials the menus were opened with.
    serials: Arc<Mutex<Vec<u32>>>,
}

/// What a menu names as the reason why it opens.
#[derive(Clone, Copy, Debug)]
enum Reason {
    /// A press that was made just for it.
    NewPress,
    /// The serial the menu with this number was opened with.
    SameAs(usize),
    /// The serial with which the pointer came to the client last.
    LastEnter,
    /// Any other one.
    Serial(u32),
}
use Reason::*;

const NAMES: [&str; 4] = ["window", "menu", "submenu", "third menu"];

impl Submenus {
    /// Opens a menu for a click on the window, and others in it.
    fn new(reasons: &[Reason]) -> Self {
        let menu = Menu::new();
        menu.first.run(|state, _| state.close_popup());
        menu.fixture.settle();
        menu.first.log.lock().unwrap().popups_done = 0;
        let window = menu.first.log(|log| log.keyboard_entered[0]);
        menu.click(&menu.one);
        let mut this = Self { menu, surfaces: vec![window], open: Default::default(), serials: Default::default() };
        this.open(None);
        for reason in reasons {
            this.open(Some(*reason));
        }
        this
    }

    fn open(&mut self, reason: Option<Reason>) {
        if let Some(NewPress) = reason {
            self.menu.click(&self.menu.one);
        }
        self.menu.first.run(self.opening(reason));
        self.menu.fixture.settle();
        self.note_opened();
    }

    /// What the client does to open a menu in the last one that is open.
    fn opening(&self, reason: Option<Reason>) -> impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static {
        let (open, serials) = (self.open.clone(), self.serials.clone());
        move |state, qh| {
            let (mut open, mut serials) = (open.lock().unwrap(), serials.lock().unwrap());
            let serial = match reason {
                Some(SameAs(menu)) => serials[menu],
                Some(LastEnter) => state.pointer_serial,
                Some(Serial(serial)) => serial,
                Some(NewPress) | None => state.button_serial(),
            };
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            let parent = open.iter().flatten().last().map(|(_, parent, _)| parent);
            let popup = state.make_popup(qh, &xdg_surface, parent);
            state.grab_with(&popup, serial);
            surface.commit();
            open.push(Some((surface, xdg_surface, popup)));
            serials.push(serial);
        }
    }

    fn note_opened(&mut self) {
        let id = self.open.lock().unwrap().last().unwrap().as_ref().unwrap().0.id().protocol_id();
        self.surfaces.push(id);
    }

    /// Has the client destroy menus, all in one go.
    fn close(&self, menus: &[usize]) {
        let (open, menus) = (self.open.clone(), menus.to_vec());
        self.menu.first.run(move |_, _| {
            for menu in menus {
                let (surface, xdg_surface, popup) = open.lock().unwrap()[menu].take().expect("an open menu");
                popup.destroy();
                xdg_surface.destroy();
                surface.destroy();
            }
        });
        self.menu.fixture.settle();
    }

    fn name(&self, surface: u32) -> &'static str {
        // The id of a surface that is gone can be that of a new one.
        self.surfaces.iter().rposition(|other| *other == surface).map_or("another surface", |index| NAMES[index])
    }

    /// Types a letter, and tells where it went.
    fn keys_go_to(&self) -> &'static str {
        match self.menu.type_a() {
            (first, second) if first == TYPED && second.is_empty() => {
                self.name(self.menu.first.log(|log| *log.keyboard_entered.last().unwrap()))
            }
            (first, second) if first.is_empty() && second == TYPED => "second window",
            (first, second) if first.is_empty() && second.is_empty() => "nobody",
            keys => panic!("{keys:?}"),
        }
    }

    /// The surfaces of the client the keyboard came to since the menus were opened.
    fn way_of_the_keyboard(&self) -> Vec<&'static str> {
        let entered = self.menu.first.log(|log| log.keyboard_entered.clone());
        // To the window, to the menu of `Menu::new()`, and back when that was closed.
        entered[3..].iter().map(|surface| self.name(*surface)).collect()
    }
}

fn check_submenu(reason: Reason) {
    let open = || {
        let submenus = Submenus::new(&[reason]);
        assert_eq!(submenus.keys_go_to(), "submenu");
        assert_eq!(submenus.way_of_the_keyboard(), ["menu", "submenu"]);
        submenus
    };
    // One after the other.
    let submenus = open();
    submenus.close(&[1]);
    assert_eq!(submenus.keys_go_to(), "menu");
    submenus.close(&[0]);
    assert_eq!(submenus.keys_go_to(), "window");
    assert_eq!(submenus.way_of_the_keyboard(), ["menu", "submenu", "menu", "window"]);
    // Both at once.
    let submenus = open();
    submenus.close(&[1, 0]);
    assert_eq!(submenus.keys_go_to(), "window");
    // The wrong way round, which the protocol forbids and smithay lets pass.
    let submenus = open();
    submenus.close(&[0]);
    assert_eq!(submenus.keys_go_to(), "submenu");
    submenus.close(&[1]);
    assert_eq!(submenus.keys_go_to(), "window");
    let submenus = open();
    submenus.close(&[0, 1]);
    assert_eq!(submenus.keys_go_to(), "window");
    // A click into another window closes both.
    let submenus = open();
    submenus.menu.activate_second();
    submenus.menu.click(&submenus.menu.two);
    assert_eq!(submenus.keys_go_to(), "second window");
    assert_eq!(submenus.menu.first.log(|log| log.popups_done), 2);
}

pub fn is_with_a_submenu_of_a_new_press() {
    check_submenu(NewPress);
}

/// What opens a submenu when the pointer is moved to its item: there is no press for it, so
/// the client names the one that opened the menu.
pub fn is_with_a_submenu_of_the_same_press() {
    check_submenu(SameAs(0));
}

pub fn is_with_the_next_submenu() {
    for reason in [NewPress, SameAs(0)] {
        let mut submenus = Submenus::new(&[reason]);
        submenus.close(&[1]);
        submenus.open(Some(reason));
        assert_eq!(submenus.keys_go_to(), "third menu", "{reason:?}");
        submenus.close(&[2]);
        assert_eq!(submenus.keys_go_to(), "menu", "{reason:?}");
        submenus.close(&[0]);
        assert_eq!(submenus.keys_go_to(), "window", "{reason:?}");
    }
}

pub fn is_with_the_last_of_three_menus() {
    for reasons in [[NewPress, NewPress], [SameAs(0), SameAs(0)], [NewPress, SameAs(1)], [NewPress, SameAs(0)]] {
        let submenus = Submenus::new(&reasons);
        assert_eq!(submenus.keys_go_to(), "third menu", "{reasons:?}");
        for (menu, next) in [(2, "submenu"), (1, "menu"), (0, "window")] {
            submenus.close(&[menu]);
            assert_eq!(submenus.keys_go_to(), next, "{reasons:?}");
        }
    }
}

/// The user presses, moves to the item of the submenu and lets go there.
pub fn is_with_a_submenu_while_the_button_is_down() {
    let mut submenus = Submenus::new(&[]);
    submenus.close(&[0]);
    let compositor = submenus.menu.fixture.compositor.clone();
    compositor.pointer_motion(submenus.menu.one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    submenus.menu.fixture.settle();
    submenus.open(None);
    submenus.open(Some(SameAs(1)));
    assert_eq!(submenus.keys_go_to(), "third menu");
    compositor.pointer_button(BTN_LEFT, false);
    submenus.menu.fixture.settle();
    assert_eq!(submenus.keys_go_to(), "third menu");
    submenus.close(&[2, 1]);
    assert_eq!(submenus.keys_go_to(), "window");
}

/// Menus that open after the other window was activated, which the client can do once it is
/// pressed again. The keys of a menu must not end up in a window of somebody else.
pub fn is_with_menus_opened_while_another_window_is_active() {
    let mut submenus = Submenus::new(&[]);
    submenus.close(&[0]);
    submenus.menu.activate_second();
    submenus.open(Some(NewPress));
    assert_eq!(submenus.keys_go_to(), "submenu");
    submenus.open(Some(SameAs(0)));
    assert_eq!(submenus.keys_go_to(), "third menu");
    submenus.close(&[2, 1]);
    assert_eq!(submenus.keys_go_to(), "second window");
}

impl Submenus {
    /// One menu in the first window, closed as the second one is activated. The client is told, but
    /// keeps it. The pointer is over the first window, which was pressed.
    fn with_a_closed_menu() -> Self {
        let submenus = Self::new(&[]);
        submenus.menu.activate_second();
        submenus.press_first();
        assert_eq!(submenus.keys_go_to(), "second window");
        assert_eq!(submenus.popups_done(), 1);
        submenus
    }

    /// Which is enough for a client to be allowed a menu, while the other window stays active.
    fn press_first(&self) {
        let compositor = &self.menu.fixture.compositor;
        compositor.pointer_motion(self.menu.one.id, 10.0, 10.0);
        compositor.pointer_button(BTN_LEFT, true);
        compositor.pointer_button(BTN_LEFT, false);
        self.menu.fixture.settle();
    }

    fn popups_done(&self) -> u32 {
        self.menu.first.log(|log| log.popups_done)
    }
}

pub fn is_not_taken_by_a_submenu_of_a_closed_menu() {
    for reason in [SameAs(0), LastEnter, Serial(1)] {
        let mut submenus = Submenus::with_a_closed_menu();
        submenus.open(Some(reason));
        assert_eq!(submenus.keys_go_to(), "second window", "{reason:?}");
        assert_eq!(submenus.popups_done(), 2, "{reason:?}");
        // Nor by one in that one.
        submenus.open(Some(reason));
        assert_eq!(submenus.keys_go_to(), "second window", "{reason:?}");
        assert_eq!(submenus.popups_done(), 3, "{reason:?}");
        submenus.close(&[2, 1, 0]);
        assert_eq!(submenus.keys_go_to(), "second window", "{reason:?}");
    }
}

pub fn is_not_taken_by_way_of_a_popup_without_a_grab() {
    let mut submenus = Submenus::with_a_closed_menu();
    let open = submenus.open.clone();
    submenus.menu.first.run(move |state, qh| {
        let mut open = open.lock().unwrap();
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        let popup = state.make_popup(qh, &xdg_surface, open[0].as_ref().map(|(_, parent, _)| parent));
        surface.commit();
        open.push(Some((surface, xdg_surface, popup)));
    });
    submenus.menu.fixture.settle();
    submenus.open(Some(SameAs(0)));
    assert_eq!(submenus.keys_go_to(), "second window");
    assert_eq!(submenus.popups_done(), 2);
}

/// The client does nothing wrong: it has asked for the submenu before it could know that the menu
/// is closed.
pub fn follows_while_a_submenu_is_on_its_way() {
    let mut submenus = Submenus::new(&[]);
    submenus.menu.fixture.run_at_once(&submenus.menu.first, submenus.opening(Some(SameAs(0))));
    let compositor = submenus.menu.fixture.compositor.clone();
    compositor.activate(submenus.menu.two.id);
    compositor.pointer_motion(submenus.menu.two.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    submenus.press_first();
    submenus.note_opened();
    assert_eq!(submenus.keys_go_to(), "second window");
    assert_eq!(submenus.popups_done(), 2);
    submenus.close(&[1, 0]);
    assert_eq!(submenus.keys_go_to(), "second window");
    // It can go on as before.
    compositor.activate(submenus.menu.one.id);
    submenus.open(Some(NewPress));
    assert_eq!(submenus.keys_go_to(), "third menu");
    assert_eq!(submenus.popups_done(), 2);
}

/// Like the menus of a menu bar, and one that is opened again on the same surface.
pub fn is_with_a_menu_opened_again_right_away() {
    for (was_closed, same_surface) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut submenus = Submenus::new(&[]);
        if was_closed {
            submenus.menu.click(&submenus.menu.two);
            assert_eq!(submenus.popups_done(), 1);
            submenus.menu.click(&submenus.menu.one);
        }
        let open = submenus.open.clone();
        submenus.menu.fixture.run_at_once(&submenus.menu.first, move |state, qh| {
            let mut open = open.lock().unwrap();
            let (surface, xdg_surface, popup) = open[0].take().expect("the menu");
            popup.destroy();
            xdg_surface.destroy();
            let (surface, xdg_surface) = if same_surface {
                surface.attach(None, 0, 0);
                surface.commit();
                let xdg_surface = state.xdg_surface_of(qh, &surface);
                (surface, xdg_surface)
            } else {
                surface.destroy();
                state.new_xdg_surface(qh)
            };
            let popup = state.make_popup(qh, &xdg_surface, None);
            state.grab_for(&popup);
            surface.commit();
            open.push(Some((surface, xdg_surface, popup)));
        });
        submenus.menu.fixture.settle();
        submenus.note_opened();
        let case = format!("was closed: {was_closed}, same surface: {same_surface}");
        assert_eq!(submenus.keys_go_to(), "submenu", "{case}");
        submenus.open(Some(SameAs(0)));
        assert_eq!(submenus.keys_go_to(), "third menu", "{case}");
        assert_eq!(submenus.popups_done(), u32::from(was_closed), "{case}");
        submenus.close(&[2, 1]);
        assert_eq!(submenus.keys_go_to(), "window", "{case}");
    }
}

/// The user has turned to the other window since the press, by whatever way, and the pointer still
/// rests on the first one. Its client opens a menu that nobody asked for.
pub fn is_not_taken_by_a_client_used_before_the_other_window() {
    type Way = fn(&Submenus);
    let ways: [(&str, Way); 4] = [
        ("activated by the UI", |submenus| submenus.menu.activate_second()),
        ("activated with a token", |submenus| {
            let first = &submenus.menu.first;
            first.run(|state, qh| state.request_activation_token(qh, Some(state.keyboard_serial)));
            submenus.menu.fixture.wait("a token", || first.log(|log| !log.activation_tokens.is_empty()));
            let token = first.log(|log| log.activation_tokens[0].clone());
            submenus.menu.second.run(move |state, _| state.activate(token));
            submenus.menu.fixture.wait_for_toplevel("two", |t| t.activated);
        }),
        // The first window was pressed while that of a third program was the active one.
        ("next after one that closed", |submenus| {
            let fixture = &submenus.menu.fixture;
            submenus.menu.activate_second();
            let (third, three) = fixture.client_with_window("three", 200, 100, BLUE);
            fixture.compositor.activate(three.id);
            submenus.press_first();
            third.run(|state, _| state.close());
            fixture.wait_for_toplevel("two", |t| t.activated);
        }),
        ("activated while the button is down", |submenus| {
            let compositor = &submenus.menu.fixture.compositor;
            compositor.pointer_button(BTN_LEFT, true);
            submenus.menu.activate_second();
            compositor.pointer_button(BTN_LEFT, false);
        }),
    ];
    for (name, turn_to_second) in ways {
        println!("{name}");
        let mut submenus = Submenus::new(&[]);
        submenus.close(&[0]);
        turn_to_second(&submenus);
        assert_eq!(submenus.keys_go_to(), "second window", "{name}");
        for popups_done in 1..=2 {
            // In the window, and in the menu that was refused, which is still there.
            submenus.open(Some(SameAs(0)));
            assert_eq!(submenus.keys_go_to(), "second window", "{name}");
            assert_eq!(submenus.popups_done(), popups_done, "{name}");
        }
        submenus.close(&[2, 1]);
        // Moving the pointer is no reason either, but the next press is.
        submenus.menu.fixture.compositor.pointer_motion(submenus.menu.one.id, 20.0, 20.0);
        submenus.open(Some(LastEnter));
        assert_eq!(submenus.keys_go_to(), "second window", "{name}");
        submenus.close(&[3]);
        submenus.press_first();
        submenus.open(None);
        assert_eq!(submenus.popups_done(), 3, "{name}");
        let last = submenus.surfaces.last().copied();
        assert_eq!(submenus.menu.type_a(), (TYPED.to_vec(), vec![]), "{name}");
        assert_eq!(submenus.menu.first.log(|log| log.keyboard_entered.last().copied()), last, "{name}");
    }
}

/// When the UI activates a window for a press in it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Activated {
    BeforePress,
    AfterPress,
    AfterRelease,
    Never,
}

/// A right click or a tap on the first window, which was used before the second one.
pub fn is_with_a_menu_for_a_press_in_a_window_that_was_not_active() {
    use Activated::*;
    for activated in [BeforePress, AfterPress, AfterRelease, Never] {
        for (on_release, by_touch) in [(false, false), (true, false), (true, true)] {
            // The pointer leaves with the finger. What is left of a tap is the active window.
            if by_touch && activated == Never {
                continue;
            }
            // The menu opens before the button goes up.
            if !on_release && activated == AfterRelease {
                continue;
            }
            let case = format!("activated: {activated:?}, on release: {on_release}, by touch: {by_touch}");
            println!("{case}");
            let mut submenus = Submenus::new(&[]);
            submenus.close(&[0]);
            submenus.menu.activate_second();
            assert_eq!(submenus.keys_go_to(), "second window", "{case}");
            let compositor = submenus.menu.fixture.compositor.clone();
            let one = submenus.menu.one.id;
            let button = if by_touch { BTN_LEFT } else { BTN_RIGHT };
            let activate = |now: Activated| {
                if now == activated {
                    compositor.activate(one);
                }
            };
            compositor.pointer_leave();
            compositor.pointer_motion(one, 10.0, 10.0);
            activate(BeforePress);
            compositor.pointer_button(button, true);
            activate(AfterPress);
            if on_release {
                compositor.pointer_button(button, false);
                if by_touch {
                    compositor.pointer_leave();
                }
                activate(AfterRelease);
            }
            submenus.menu.fixture.settle();
            submenus.open(None);
            assert_eq!(submenus.keys_go_to(), "submenu", "{case}");
            compositor.pointer_button(button, false);
            // By hovering, for the press that opened the menu.
            submenus.open(Some(SameAs(1)));
            assert_eq!(submenus.keys_go_to(), "third menu", "{case}");
            assert_eq!(submenus.popups_done(), 0, "{case}");
            submenus.close(&[2, 1]);
            let active = if activated == Never { "second window" } else { "window" };
            assert_eq!(submenus.keys_go_to(), active, "{case}");
            // Opened again without another press.
            submenus.open(Some(SameAs(1)));
            assert_eq!(submenus.popups_done(), 0, "{case}");
            assert_eq!(submenus.menu.type_a(), (TYPED.to_vec(), vec![]), "{case}");
        }
    }
}

/// The window that is activated after the press is of the same client, or is that of an on-screen
/// keyboard, which never gets the keys.
pub fn is_with_a_menu_after_activating_a_window_of_no_other_program() {
    let mut submenus = Submenus::new(&[]);
    submenus.close(&[0]);
    submenus.menu.first.run(|state, qh| state.show(qh, "three", 100, 100, BLUE));
    let three = submenus.menu.fixture.wait_for_toplevel("three", |t| !t.views.is_empty());
    let typist = input_method_client(&submenus.menu.fixture);
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    let keys = submenus.menu.fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    let compositor = submenus.menu.fixture.compositor.clone();

    submenus.menu.activate_second();
    submenus.press_first();
    compositor.activate(keys.id);
    submenus.open(Some(SameAs(0)));
    assert_eq!(submenus.keys_go_to(), "submenu");
    submenus.close(&[1]);
    assert_eq!(submenus.keys_go_to(), "second window");

    compositor.activate(three.id);
    submenus.open(Some(SameAs(0)));
    assert_eq!(submenus.popups_done(), 0);
    assert_eq!(submenus.menu.type_a(), (TYPED.to_vec(), vec![]));
    let menu = submenus.surfaces.last().copied();
    assert_eq!(submenus.menu.first.log(|log| log.keyboard_entered.last().copied()), menu);
}

pub fn leaves_the_submenu_of_an_input_method_open() {
    let fixture = Fixture::new();
    let (client, window) = fixture.client_with_window("one", 200, 100, RED);
    let typist = input_method_client(&fixture);
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    let compositor = &fixture.compositor;
    compositor.activate(window.id);
    compositor.pointer_motion(keys.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    let menus = Menus::default();
    for _ in 0..2 {
        open_nested(&typist, &menus);
        fixture.settle();
    }
    assert_eq!(typist.log(|log| log.popups_done), 0);
    compositor.key("a", true);
    compositor.key("a", false);
    fixture.wait("the keys", || client.log(|log| log.keys == TYPED));
}
