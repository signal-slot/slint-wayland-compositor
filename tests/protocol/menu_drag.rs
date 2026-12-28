//! A drag that begins with a press inside a menu that has a grab. The client names the serial of that
//! press, not the one its menu was opened with. The menu closes with that, and nothing of its grab is
//! left: neither the keyboard nor the pointer, nor anything that gets the next menu refused.

use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::Proxy as _;
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use crate::client::PointerEvent::{Button, Enter, Leave};
use crate::client::{Client, PointerEvent, State};
use crate::{input_method_client, Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

const PRESS: PointerEvent = Button(BTN_LEFT, true);
const RELEASE: PointerEvent = Button(BTN_LEFT, false);
const TYPED: [(u32, bool); 2] = [(KEY_A, true), (KEY_A, false)];

/// The size of a menu, and where the first is in its window. A submenu is as far from its menu.
const SIZE: (i32, i32) = (60, 40);
const OFFSET: (i32, i32) = (20, 30);

type Menus = Arc<Mutex<Vec<(WlSurface, XdgSurface, XdgPopup)>>>;

/// Two windows of 200x100 next to each other, at 0,0 and 300,0. The first is active, was clicked on,
/// and has menus open, each in the one before.
struct Scene {
    fixture: Fixture,
    source: Client,
    one: Toplevel,
    target: Client,
    two: Toplevel,
    menus: Menus,
}

impl Scene {
    fn new(menus: usize) -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, 300.0, 0.0);
        fixture.compositor.activate(one.id);
        fixture.wait("the keyboard focus", || source.log(|log| log.keyboard_focus));
        let scene = Self { fixture, source, one, target, two, menus: Default::default() };
        scene.press_at(5.0, 5.0);
        scene.release();
        scene.open(menus);
        scene
    }

    /// Opens menus that have a grab, with the serial of the last press or release.
    fn open(&self, count: usize) {
        for _ in 0..count {
            let configured = || self.source.log(|log| log.popup_places.len());
            let (before, open) = (configured(), self.views());
            let menus = self.menus.clone();
            self.source.run(move |state, qh| {
                let mut menus = menus.lock().unwrap();
                let positioner = state.positioner(qh);
                positioner.set_size(SIZE.0, SIZE.1);
                positioner.set_anchor_rect(OFFSET.0, OFFSET.1, 1, 1);
                positioner.set_anchor(Anchor::TopLeft);
                positioner.set_gravity(Gravity::BottomRight);
                let (surface, xdg_surface) = state.new_xdg_surface(qh);
                let popup = state.make_popup_at(qh, &xdg_surface, menus.last().map(|(_, it, _)| it), &positioner);
                positioner.destroy();
                state.grab_for(&popup);
                surface.commit();
                menus.push((surface, xdg_surface, popup));
            });
            self.fixture.wait("the menu to be configured", || configured() > before);
            let menus = self.menus.clone();
            self.source.run(move |state, qh| state.draw_in(qh, &menus.lock().unwrap().last().unwrap().0, SIZE, None));
            self.fixture.wait("the menu to be shown", || self.views() > open);
        }
        let menu = self.menus.lock().unwrap().last().unwrap().0.id().protocol_id();
        self.fixture
            .wait("the menu to get the keyboard", || self.source.log(|log| log.keyboard_entered.last() == Some(&menu)));
    }

    /// Has the client destroy its menus, the last one first.
    fn destroy_menus(&self) {
        let menus = self.menus.clone();
        self.source.run(move |_, _| {
            for (surface, xdg_surface, popup) in menus.lock().unwrap().drain(..).rev() {
                popup.destroy();
                xdg_surface.destroy();
                surface.destroy();
            }
        });
        self.fixture.settle();
    }

    /// How many surfaces the first window shows, its menus included.
    fn views(&self) -> usize {
        self.fixture.toplevel("one").expect("the window").views.len()
    }

    /// Presses the button at a position of the first window, and returns the serial of that.
    fn press_at(&self, x: f32, y: f32) -> u32 {
        self.fixture.compositor.pointer_motion(self.one.id, x, y);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.wait("the press", || self.source.log(|log| log.pointer.last() == Some(&PRESS)));
        let serial = Arc::new(Mutex::new(0));
        let told = serial.clone();
        self.source.run(move |state, _| *told.lock().unwrap() = state.button_serial());
        self.fixture.settle();
        let serial = *serial.lock().unwrap();
        serial
    }

    fn release(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.settle();
    }

    /// Presses in the menu with this number, 10,10 from its corner.
    fn press_in(&self, menu: usize) -> u32 {
        let at = |offset: i32| ((menu as i32 + 1) * offset + 10) as f32;
        let serial = self.press_at(at(OFFSET.0), at(OFFSET.1));
        let entered = |event: &&PointerEvent| matches!(event, Enter(..));
        assert_eq!(self.source.log(|log| log.pointer.iter().rfind(entered).cloned()), Some(Enter(10.0, 10.0)));
        serial
    }

    /// Asks for a drag from a menu, or from the window if there is none.
    fn ask_for_drag(&self, serial: u32) {
        let menus = self.menus.clone();
        self.source.run(move |state, qh| {
            let origin = menus.lock().unwrap().last().map_or(state.surface().clone(), |(menu, ..)| menu.clone());
            state.start_drag_from(qh, "dragged", &origin, None, serial);
        });
        self.fixture.settle();
    }

    /// A drag that began in the last of these menus, with the serial of the press.
    fn dragging(menus: usize) -> Self {
        let scene = Self::new(menus);
        scene.ask_for_drag(scene.press_in(menus - 1));
        scene.expect_drag();
        scene
    }

    /// Expects a drag to be going on, and every menu to be closed.
    fn expect_drag(&self) {
        let menus = self.menus.lock().unwrap().len();
        assert!(self.fixture.drag.borrow().active, "the drag did not begin");
        assert!(self.source.log(|log| log.drag_ends.is_empty()));
        assert_eq!(self.source.log(|log| log.popups_done) as usize, menus, "the menus that were closed");
        assert_eq!(self.views(), 1);
        // Nothing can be told about a surface its client has destroyed.
        if menus > 0 {
            assert_eq!(self.source.log(|log| log.pointer.last().cloned()), Some(Leave));
        }
    }

    fn expect_no_drag(&self) {
        assert!(!self.fixture.drag.borrow().active, "a drag began");
        assert!(self.source.is_connected());
    }

    fn go_to_target(&self) {
        // The UI tells positions to the item that got the press.
        self.fixture.compositor.pointer_motion(self.one.id, 350.0, 60.0);
        self.fixture.wait("the drag over the target", || self.target.log(|log| !log.drag.is_empty()));
        self.fixture.settle();
    }

    fn drop_on_target(&self) {
        self.go_to_target();
        self.release();
        self.fixture.wait("the drop", || self.target.log(|log| !log.dropped.is_empty()));
        self.fixture.wait("the source to be told", || self.source.log(|log| log.drag_ends.len() == 2));
        assert_eq!(self.target.log(|log| log.dropped.clone()), ["dragged"]);
        assert_eq!(self.target.log(|log| log.drag.clone()), ["enter 50 60", "drop", "leave"]);
        assert_eq!(self.source.log(|log| log.drag_ends.clone()), ["performed", "finished"]);
        assert!(!self.fixture.drag.borrow().active);
        // It is over that window, whose client has seen nothing of the button.
        assert_eq!(self.target.log(|log| log.pointer.clone()), [Enter(50.0, 60.0)]);
    }

    /// Types a letter, which the window of this client is to get, and not one of its menus.
    fn expect_keys_go_to(&self, client: &Client, window: u32) {
        for client in [&self.source, &self.target] {
            client.log.lock().unwrap().keys.clear();
        }
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        self.fixture.settle();
        let got = [&self.source, &self.target].map(|client| client.log(|log| log.keys.clone()));
        let is_source = std::ptr::eq(client, &self.source);
        assert_eq!(got, if is_source { [TYPED.to_vec(), vec![]] } else { [vec![], TYPED.to_vec()] });
        assert_eq!(client.log(|log| log.keyboard_entered.last().copied()), Some(window));
    }

    /// The surface of the first window, which was the first to get the keyboard.
    fn window_of_source(&self) -> u32 {
        self.source.log(|log| log.keyboard_entered[0])
    }

    /// Clicks on the first window and opens a menu there, which gets the keyboard and the pointer
    /// and is closed by a click on the second window, like any other.
    fn expect_next_menu_works(&self) {
        let closed = self.source.log(|log| log.popups_done);
        self.press_at(5.0, 5.0);
        self.release();
        self.open(1);
        assert_eq!(self.source.log(|log| log.popups_done), closed, "the next menu was refused");
        self.press_in(0);
        self.release();
        assert_eq!(self.source.log(|log| log.pointer.last().cloned()), Some(RELEASE));
        self.fixture.compositor.pointer_motion(self.two.id, 10.0, 10.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.wait("the click", || self.target.log(|log| log.pointer.last() == Some(&PRESS)));
        self.release();
        self.fixture.wait("the menu to be closed", || self.source.log(|log| log.popups_done) == closed + 1);
        assert!(self.source.is_connected() && self.target.is_connected());
    }
}

/// Drops what is dragged out of the last of these menus on the other window.
fn is_dropped(menus: usize) {
    let scene = Scene::dragging(menus);
    let window = scene.window_of_source();
    scene.expect_keys_go_to(&scene.source, window);
    scene.drop_on_target();
    scene.expect_keys_go_to(&scene.source, window);
    scene.destroy_menus();
    scene.expect_keys_go_to(&scene.source, window);
    scene.expect_next_menu_works();
}

pub fn is_dropped_on_another_window() {
    is_dropped(1);
}

pub fn from_a_submenu_is_dropped_on_another_window() {
    is_dropped(2);
}

/// Gives up what is dragged out of the last of these menus over the other window.
fn is_cancelled(menus: usize) {
    let scene = Scene::dragging(menus);
    let Scene { fixture, source, target, .. } = &scene;
    scene.go_to_target();
    fixture.compositor.key("\u{1b}", true);
    fixture.compositor.key("\u{1b}", false);
    fixture.wait("the source to be told", || source.log(|log| !log.drag_ends.is_empty()));
    fixture.settle();
    assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled"]);
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "leave"]);
    assert!(!fixture.drag.borrow().active);
    // The button is still down, so nobody gets the pointer.
    assert!(target.log(|log| log.pointer.is_empty()));
    scene.release();
    assert_eq!(target.log(|log| log.pointer.clone()), [Enter(50.0, 60.0)]);
    assert!(target.log(|log| log.dropped.is_empty()));
    assert_eq!(source.log(|log| log.pointer.last().cloned()), Some(Leave));
    scene.expect_keys_go_to(source, scene.window_of_source());
    scene.destroy_menus();
    scene.expect_next_menu_works();
}

pub fn is_cancelled_over_another_window() {
    is_cancelled(1);
}

pub fn from_a_submenu_is_cancelled_over_another_window() {
    is_cancelled(2);
}

/// The press is in the menu below the submenu, which both are closed for.
pub fn from_a_menu_with_an_open_submenu() {
    let scene = Scene::new(2);
    scene.ask_for_drag(scene.press_in(0));
    scene.expect_drag();
    scene.drop_on_target();
    scene.expect_keys_go_to(&scene.source, scene.window_of_source());
}

/// Released where it began, without a motion: the window is there now, and not the menu, which its
/// client has not destroyed.
pub fn leaves_the_pointer_to_the_window_below_the_menu() {
    let scene = Scene::dragging(1);
    scene.release();
    assert!(!scene.fixture.drag.borrow().active);
    assert_eq!(scene.source.log(|log| log.pointer.last().cloned()), Some(Enter(30.0, 40.0)));
}

/// The other window was activated by the UI, and a menu opened by a click that did not activate its
/// own window. The keys go to the active one then.
pub fn leaves_the_keys_to_the_active_window() {
    let scene = Scene::new(1);
    scene.fixture.compositor.activate(scene.two.id);
    scene.fixture.wait("the keyboard focus", || scene.target.log(|log| log.keyboard_focus));
    scene.destroy_menus();
    scene.source.log.lock().unwrap().popups_done = 0;
    let window = scene.target.log(|log| log.keyboard_entered[0]);
    scene.press_at(5.0, 5.0);
    scene.release();
    scene.open(1);
    scene.ask_for_drag(scene.press_in(0));
    scene.expect_drag();
    scene.expect_keys_go_to(&scene.target, window);
    scene.drop_on_target();
    scene.expect_keys_go_to(&scene.target, window);
}

/// Some programs close the menu first. The grab of it goes with the next motion.
pub fn begins_after_the_menu_was_closed() {
    for moves in [false, true] {
        let scene = Scene::new(1);
        let serial = scene.press_in(0);
        scene.destroy_menus();
        if moves {
            scene.fixture.compositor.pointer_motion(scene.one.id, 32.0, 42.0);
            scene.fixture.settle();
        }
        scene.ask_for_drag(serial);
        scene.expect_drag();
        scene.drop_on_target();
        scene.expect_keys_go_to(&scene.source, scene.window_of_source());
        scene.expect_next_menu_works();
    }
}

/// The serial of a press is no good once the button is up, in whichever way the menu is left.
pub fn needs_the_button_to_be_down() {
    let scene = Scene::new(1);
    let serial = scene.press_in(0);
    scene.release();
    scene.ask_for_drag(serial);
    scene.expect_no_drag();
    assert_eq!((scene.source.log(|log| log.popups_done), scene.views()), (0, 2));
    scene.destroy_menus();
    scene.ask_for_drag(serial);
    scene.expect_no_drag();
    // Nor with another press.
    scene.press_at(5.0, 5.0);
    scene.ask_for_drag(serial);
    scene.expect_no_drag();
}

/// The menu stays open for a request that is ignored, and the press is still the client's.
pub fn needs_the_right_serial() {
    let scene = Scene::new(1);
    let serial = scene.press_in(0);
    scene.ask_for_drag(serial.wrapping_add(1));
    scene.expect_no_drag();
    assert_eq!((scene.source.log(|log| log.popups_done), scene.views()), (0, 2));
    scene.release();
    assert_eq!(scene.source.log(|log| log.pointer.last().cloned()), Some(RELEASE));
}

/// Another client that knows the serial of the press gets nothing for it.
pub fn is_not_for_another_client() {
    let scene = Scene::new(1);
    let serial = scene.press_in(0);
    scene.target.run(move |state, qh| {
        let window = state.surface().clone();
        state.start_drag_from(qh, "stolen", &window, None, serial);
    });
    scene.fixture.settle();
    scene.expect_no_drag();
    assert_eq!((scene.source.log(|log| log.popups_done), scene.views()), (0, 2));
}

/// The press became a move or a drag that was given up, and is none that a drag could begin with.
pub fn needs_a_press_that_became_nothing_else() {
    let scene = Scene::new(1);
    let serial = scene.press_in(0);
    scene.source.run(move |state: &mut State, _| state.start_move(serial));
    scene.fixture.wait_for_toplevel("one", |window| window.moving);
    scene.ask_for_drag(serial);
    scene.expect_no_drag();
    assert!(scene.fixture.toplevel("one").unwrap().moving);

    let scene = Scene::new(1);
    let serial = scene.press_in(0);
    scene.ask_for_drag(serial);
    scene.expect_drag();
    scene.fixture.compositor.key("\u{1b}", true);
    scene.fixture.wait("the drag to end", || !scene.fixture.drag.borrow().active);
    scene.ask_for_drag(serial);
    scene.expect_no_drag();
}

/// An on-screen keyboard opened a menu after the one with the press was closed. It stays open.
pub fn leaves_the_menu_of_an_input_method_alone() {
    let scene = Scene::new(1);
    let typist = input_method_client(&scene.fixture);
    typist.run(|state, qh| state.show(qh, "keys", 200, 100, BLUE));
    scene.fixture.wait_for_toplevel("keys", |window| !window.views.is_empty());
    let serial = scene.press_in(0);
    scene.destroy_menus();
    typist.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, RED);
    });
    scene.fixture.wait_for_toplevel("keys", |window| window.views.len() == 2);
    scene.ask_for_drag(serial);
    scene.expect_no_drag();
    assert_eq!(typist.log(|log| log.popups_done), 0);
    assert!(typist.is_connected());
}
