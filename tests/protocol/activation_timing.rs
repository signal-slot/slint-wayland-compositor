//! A window that asked to be activated during a drag or while a menu is open, and the press or drop
//! that ends that: the user has turned to a client with it, which then may open a menu.
//!
//! What waits longer because it has shown nothing yet is not affected, see also `menu_activation.rs`.

use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

use crate::client::{Client, Log, PointerEvent};
use crate::{input_method_client, Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

/// Three clients with a window of 200x100 each, next to each other. The first is active, and has made
/// the token the third is to ask with, as when it opens a link in a browser that is running.
struct Scene {
    fixture: Fixture,
    first: Client,
    one: Toplevel,
    second: Client,
    two: Toplevel,
    third: Client,
    token: String,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        let (third, three) = fixture.client_with_window("three", 200, 100, RED);
        for (toplevel, x) in [(&one, 0.0), (&two, 300.0), (&three, 600.0)] {
            fixture.compositor.set_item_position(toplevel.id, x, 0.0);
        }
        fixture.compositor.activate(one.id);
        fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
        let mut scene = Self { fixture, first, one, second, two, third, token: String::new() };
        scene.press(&scene.one, &scene.first);
        scene.release();
        scene.first.run(|state, qh| state.request_activation_token(qh, Some(state.button_serial())));
        scene.fixture.wait("a token", || scene.first.log(|log| !log.activation_tokens.is_empty()));
        scene.token = scene.first.log(|log| log.activation_tokens[0].clone());
        scene
    }

    /// Without activating the window, which is up to the UI.
    fn press(&self, toplevel: &Toplevel, client: &Client) {
        self.fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        let pressed = Some(PointerEvent::Button(BTN_LEFT, true));
        self.fixture.wait("the press", || client.log(|log| log.pointer.last().cloned() == pressed));
    }

    fn release(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.settle();
    }

    /// The first client drags something over the window of the second, which takes it.
    fn drag_to_second(&self) {
        self.press(&self.one, &self.first);
        self.first.run(|state, qh| state.start_drag(qh, "dragged"));
        let left = |log: &Log| log.pointer.last() == Some(&PointerEvent::Leave);
        self.fixture.wait("the drag to begin", || self.first.log(left));
        // As a UI reports it, to the window the button went down in.
        self.fixture.compositor.pointer_motion(self.one.id, 320.0, 20.0);
        self.fixture.wait("the drag over the target", || self.second.log(|log| !log.drag.is_empty()));
        self.fixture.settle();
    }

    fn drop_on_second(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the drop", || self.second.log(|log| !log.dropped.is_empty()));
        self.fixture.settle();
    }

    /// Opens a menu with the serial of the last button.
    fn open_menu(&self, client: &Client) {
        client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        self.fixture.settle();
    }

    fn close_menu(&self, client: &Client) {
        client.run(|state, _| state.close_popup());
        self.fixture.settle();
    }

    /// A client asks for its window, which has to wait.
    fn ask(&self, client: &Client) {
        let token = self.token.clone();
        client.run(move |state, _| state.activate(token));
        self.fixture.settle();
        assert!(self.active("one"), "it did not wait");
    }

    fn active(&self, title: &str) -> bool {
        self.fixture.toplevel(title).unwrap().activated
    }

    /// The client has a menu that is open and gets the keys.
    fn expect_menu(&self, client: &Client) {
        assert_eq!(client.log(|log| log.popups_done), 0, "the menu was refused");
        let typed = client.log(|log| log.keys.len());
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        self.fixture.wait("the keys", || client.log(|log| log.keys.len() == typed + 2));
        assert_eq!(client.log(|log| log.keys[typed..].to_vec()), [(KEY_A, true), (KEY_A, false)]);
    }
}

/// File managers ask with a menu whether to copy or to move.
pub fn menu_opens_after_a_drop() {
    let scene = Scene::new();
    scene.drag_to_second();
    scene.ask(&scene.third);
    scene.drop_on_second();
    scene.open_menu(&scene.second);
    scene.expect_menu(&scene.second);
    // Nor does it come back once the menu is closed.
    scene.close_menu(&scene.second);
    assert!(scene.active("one") && !scene.active("three"));
}

/// The press goes to the window of the menu, as on the next entry of a menu bar. Its client closes the
/// menu and asks for the next one only after that has arrived.
pub fn next_menu_opens_after_a_press() {
    let scene = Scene::new();
    scene.open_menu(&scene.first);
    scene.ask(&scene.third);
    // As ShellSurfaceItem does it.
    scene.fixture.compositor.activate(scene.one.id);
    scene.press(&scene.one, &scene.first);
    scene.close_menu(&scene.first);
    scene.open_menu(&scene.first);
    scene.expect_menu(&scene.first);
    scene.release();
    scene.close_menu(&scene.first);
    assert!(scene.active("one") && !scene.active("three"));
}

/// The press goes to another client, which closes the menu, and the UI does not activate its window.
pub fn menu_opens_after_a_press_elsewhere() {
    let scene = Scene::new();
    scene.open_menu(&scene.first);
    scene.ask(&scene.third);
    scene.press(&scene.two, &scene.second);
    scene.fixture.wait("the menu to close", || scene.first.log(|log| log.popups_done == 1));
    scene.fixture.settle();
    scene.open_menu(&scene.second);
    scene.expect_menu(&scene.second);
}

/// It is that window the user has turned to.
pub fn use_of_the_client_that_asked_keeps_its_request() {
    let scene = Scene::new();
    scene.drag_to_second();
    scene.ask(&scene.second);
    scene.drop_on_second();
    scene.fixture.wait_for_toplevel("two", |t| t.activated);
    scene.open_menu(&scene.second);
    scene.expect_menu(&scene.second);

    // Another window of the client whose menu is open.
    let scene = Scene::new();
    scene.open_menu(&scene.first);
    scene.first.run(|state, qh| state.show(qh, "sibling", 100, 100, BLUE));
    scene.fixture.wait_for_toplevel("sibling", |t| !t.views.is_empty());
    scene.ask(&scene.first);
    scene.press(&scene.one, &scene.first);
    scene.close_menu(&scene.first);
    scene.fixture.wait_for_toplevel("sibling", |t| t.activated);
}

/// Qt activates every menu it opens. The press that picks an entry of it changes nothing about that.
pub fn menu_that_activates_itself_brings_its_window() {
    let scene = Scene::new();
    scene.drag_to_second();
    scene.ask(&scene.third);
    scene.drop_on_second();
    scene.open_menu(&scene.second);
    // The menu has the keyboard, so the token is good.
    scene.second.run(|state, qh| state.request_activation_token(qh, Some(state.keyboard_serial)));
    scene.fixture.wait("a token", || scene.second.log(|log| !log.activation_tokens.is_empty()));
    let token = scene.second.log(|log| log.activation_tokens[0].clone());
    scene.second.run(move |state, qh| {
        let activation: XdgActivationV1 = state.bind_again(qh, 1);
        activation.activate(token, state.popup_surface());
    });
    scene.fixture.settle();
    assert!(scene.active("one"), "it did not wait for the menu");
    scene.fixture.compositor.pointer_motion(scene.two.id, 30.0, 40.0);
    scene.fixture.compositor.pointer_button(BTN_LEFT, true);
    scene.release();
    scene.close_menu(&scene.second);
    scene.fixture.wait_for_toplevel("two", |t| t.activated);
    assert!(!scene.active("three"));
}

/// It has shown nothing when something is dropped, and is activated as soon as it has.
pub fn started_program_outlasts_a_drop() {
    let scene = Scene::new();
    let program = scene.fixture.client();
    let token = scene.token.clone();
    scene.drag_to_second();
    program.run(move |state, qh| {
        state.show(qh, "program", 100, 100, BLUE);
        state.withhold_content();
        state.activate(token);
    });
    scene.fixture.wait("a configure", || program.log(|log| !log.configures.is_empty()));
    scene.drop_on_second();
    // It does not end the menu that was opened meanwhile either.
    scene.open_menu(&scene.second);
    program.run(|state, qh| state.paint(qh, 100, 100, BLUE));
    scene.fixture.wait_for_toplevel("program", |t| !t.views.is_empty());
    scene.expect_menu(&scene.second);
    scene.close_menu(&scene.second);
    scene.fixture.wait_for_toplevel("program", |t| t.activated);
}

/// A key of an on-screen keyboard is no other window to turn to.
pub fn press_on_an_input_method_keeps_the_request() {
    let scene = Scene::new();
    let typist = input_method_client(&scene.fixture);
    typist.run(|state, qh| state.show(qh, "keys", 50, 50, BLUE));
    let keys = scene.fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    scene.open_menu(&scene.first);
    scene.ask(&scene.third);
    scene.press(&keys, &typist);
    scene.release();
    assert_eq!(scene.first.log(|log| log.popups_done), 0);
    scene.close_menu(&scene.first);
    scene.fixture.wait_for_toplevel("three", |t| t.activated);
}

/// Dropped where nobody takes it, which leads to no menu.
pub fn drop_on_nothing_keeps_the_request() {
    let scene = Scene::new();
    scene.drag_to_second();
    scene.ask(&scene.third);
    scene.fixture.compositor.pointer_motion(scene.one.id, 250.0, 20.0);
    scene.fixture.settle();
    scene.release();
    scene.fixture.wait_for_toplevel("three", |t| t.activated);
}

/// The user has turned to nobody else since.
pub fn asked_for_after_the_press_is_followed() {
    let scene = Scene::new();
    scene.open_menu(&scene.first);
    scene.press(&scene.one, &scene.first);
    scene.ask(&scene.third);
    scene.release();
    scene.close_menu(&scene.first);
    scene.fixture.wait_for_toplevel("three", |t| t.activated);
}
