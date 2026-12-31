//! What broken code for menus, the keyboard focus and activation got past the other tests.

use crate::client::{Client, PointerEvent};
use crate::{input_method_client, Fixture, Handover, BLUE, BTN_LEFT, KEY_A, RED};

const PRESS: PointerEvent = PointerEvent::Button(BTN_LEFT, true);
const RELEASE: PointerEvent = PointerEvent::Button(BTN_LEFT, false);

/// The first window is active, was clicked and has a menu of 40x20 open at 20,30.
fn with_menu() -> Handover {
    let handover = Handover::new();
    handover.press_in_first();
    handover.fixture.compositor.pointer_button(BTN_LEFT, false);
    handover.fixture.wait("the release", || handover.first.log(|log| log.pointer.last() == Some(&RELEASE)));
    handover.first.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    handover.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    handover.fixture.wait("the keyboard", || handover.first.log(|log| log.keyboard_entered.len() == 2));
    handover
}

/// A good token of the first client, whose menu is open.
fn token(handover: &Handover) -> String {
    handover.token(&handover.first, |state| Some(state.button_serial()))
}

fn activate(handover: &Handover, client: &Client, token: String) {
    client.run(move |state, _| state.activate(token));
    handover.fixture.settle();
}

fn close_menu(handover: &Handover) {
    handover.first.run(|state, _| state.close_popup());
    handover.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
}

/// `ShellSurfaceItem` activates its window with every press, also while Shift or another key is held.
pub fn activating_the_active_window_again_releases_no_key() {
    for menu in [false, true] {
        let handover = if menu { with_menu() } else { Handover::new() };
        let Handover { fixture, first, one, .. } = &handover;
        fixture.compositor.key("a", true);
        fixture.wait("the key", || first.log(|log| log.keys == [(KEY_A, true)]));
        let entered = first.log(|log| log.keyboard_entered.len());

        fixture.compositor.activate(one.id);
        fixture.settle();
        assert_eq!(first.log(|log| log.keys.clone()), [(KEY_A, true)], "with a menu: {menu}");
        assert_eq!(first.log(|log| (log.keyboard_entered.len(), log.popups_done)), (entered, 0), "with a menu: {menu}");
        fixture.compositor.key("a", false);
        fixture.wait("the release", || first.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
    }
}

/// Two windows are to be activated while a menu is open. The one asked for last is, once it is closed.
pub fn the_last_of_two_requests_is_followed() {
    let handover = with_menu();
    let (third, _) = handover.fixture.client_with_window("three", 100, 100, RED);
    let tokens = [token(&handover), token(&handover)];
    for (client, token) in [&handover.second, &third].into_iter().zip(tokens) {
        activate(&handover, client, token);
    }
    close_menu(&handover);
    handover.fixture.wait_for_toplevel("three", |t| t.activated);
    handover.fixture.settle();
    assert!(!handover.second.log(|log| log.keyboard_focus) && third.log(|log| log.keyboard_focus));
}

/// The last request is for the window that is active already, which has nothing to wait for but
/// takes the place of the one before.
pub fn a_request_for_the_active_window_ends_an_earlier_one() {
    let handover = with_menu();
    let tokens = [token(&handover), token(&handover)];
    for (client, token) in [&handover.second, &handover.first].into_iter().zip(tokens) {
        activate(&handover, client, token);
    }
    close_menu(&handover);
    handover.expect_first_active();
}

/// The UI activates the window of an on-screen keyboard for a press on it, like any other window. That
/// moves no focus, so it is no reason to forget what waits for a menu to close.
pub fn activating_an_input_method_keeps_a_request() {
    let handover = with_menu();
    let typist = input_method_client(&handover.fixture);
    typist.run(|state, qh| state.show(qh, "keys", 50, 50, BLUE));
    let keys = handover.fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    let token = token(&handover);
    activate(&handover, &handover.second, token);

    handover.fixture.compositor.activate(keys.id);
    handover.fixture.settle();
    assert_eq!(handover.first.log(|log| log.popups_done), 0);
    close_menu(&handover);
    handover.expect_second_active();
}

/// Programs that draw their own shadow have the window geometry begin within their surface, and a menu
/// is placed relative to that.
pub fn a_menu_gets_the_pointer_where_it_is_shown_beside_a_shadow() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, _| state.set_window_geometry(30, 20, 160, 70));
    let window = fixture.wait_for_toplevel("one", |t| t.width == 160.0);
    client.run(|state, qh| state.open_popup(qh, 40, 30, 40, 20, BLUE));
    let shown = fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let menu = shown.views.iter().find(|view| view.popup).unwrap();
    assert_eq!((menu.x, menu.y), (40.0, 30.0));

    // Its first and its last pixel, and right beside those. The window is told of its own positions.
    for ((x, y), expected) in [
        ((40.0, 30.0), (0.0, 0.0)),
        ((79.0, 49.0), (39.0, 19.0)),
        ((39.0, 30.0), (69.0, 50.0)),
        ((79.0, 50.0), (109.0, 70.0)),
    ] {
        fixture.compositor.pointer_leave();
        fixture.settle();
        client.log.lock().unwrap().pointer.clear();
        fixture.compositor.pointer_motion(window.id, x, y);
        let entered = [PointerEvent::Enter(expected.0, expected.1)];
        fixture.wait("the pointer", || client.log(|log| !log.pointer.is_empty()));
        assert_eq!(client.log(|log| log.pointer.clone()), entered, "at {x},{y}");
    }
}

/// A request is over once it was followed: the window can be put aside right after.
pub fn a_window_activated_with_a_token_can_be_minimized() {
    let handover = Handover::new();
    let token = handover.valid_token();
    handover.activate_second(token);
    handover.expect_second_active();
    handover.fixture.compositor.set_minimized(handover.two.id, true);
    handover.fixture.wait_for_toplevel("one", |t| t.activated);
    handover.expect_first_active();
    assert!(handover.fixture.toplevel("two").unwrap().minimized);
}

/// The pointer is on an on-screen keyboard when the client closes its menu, as after a key that was
/// typed there. The next key is held while the finger slides off, and must not stay down.
pub fn a_press_on_an_input_method_after_a_menu_gets_its_release() {
    let handover = with_menu();
    let Handover { fixture, .. } = &handover;
    let typist = input_method_client(fixture);
    typist.run(|state, qh| state.show(qh, "keys", 50, 50, BLUE));
    let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    fixture.compositor.pointer_motion(keys.id, 10.0, 10.0);
    fixture.wait("the pointer", || typist.log(|log| log.pointer == [PointerEvent::Enter(10.0, 10.0)]));
    close_menu(&handover);
    fixture.settle();

    fixture.compositor.pointer_motion(keys.id, 12.0, 12.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the press", || typist.log(|log| log.pointer.last() == Some(&PRESS)));
    fixture.compositor.pointer_motion(keys.id, 12.0, 80.0);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert!(typist.log(|log| log.pointer.contains(&RELEASE)), "{:?}", typist.log(|log| log.pointer.clone()));
}

/// Has the first client keep its menu, which is closed, and the second one open and close a menu of its
/// own while the first window is active.
fn with_a_menu_left_behind() -> Handover {
    let handover = with_menu();
    let Handover { fixture, first, one, second, two, .. } = &handover;
    fixture.compositor.activate(two.id);
    fixture.wait("the menu to be closed", || first.log(|log| log.popups_done == 1));
    fixture.compositor.activate(one.id);
    // This UI does not activate a window for a press.
    fixture.compositor.pointer_motion(two.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || second.log(|log| log.pointer.last() == Some(&RELEASE)));
    let entered = second.log(|log| log.keyboard_entered.len());
    second.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, RED);
    });
    fixture.wait("the keyboard", || second.log(|log| log.keyboard_entered.len() > entered));
    fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    second.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("two", |t| t.views.len() == 1);
    fixture.settle();
    handover
}

/// A client that keeps a menu that was closed is of no concern to the menus of others, although smithay
/// counts them together: the keys go back to the active window.
pub fn a_menu_left_behind_does_not_hold_the_keys_of_another() {
    let handover = with_a_menu_left_behind();
    let Handover { fixture, first, second, .. } = &handover;
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
    fixture.wait("the keys", || first.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
    assert_eq!(second.log(|log| log.keys.clone()), []);
}

/// Nor does it hold the pointer, which would be tied to the client with the last menu until the next
/// press: other windows would get no hover and no wheel, and could open no menu with a key.
pub fn a_menu_left_behind_does_not_hold_the_pointer() {
    let handover = with_a_menu_left_behind();
    let Handover { fixture, one, first, .. } = &handover;
    fixture.compositor.pointer_motion(one.id, 15.0, 15.0);
    fixture.wait("the pointer", || first.log(|log| log.pointer.last() == Some(&PointerEvent::Enter(15.0, 15.0))));
}

/// The same for a menu that a third client opens with a key, without the pointer.
pub fn a_menu_left_behind_refuses_no_menu_of_another() {
    let handover = with_a_menu_left_behind();
    let Handover { fixture, .. } = &handover;
    let (third, three) = fixture.client_with_window("three", 200, 100, RED);
    fixture.compositor.activate(three.id);
    fixture.wait("the keyboard", || third.log(|log| log.keyboard_focus));
    third.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    fixture.wait("an answer", || third.log(|log| log.keyboard_entered.len() == 2 || log.popups_done > 0));
    assert_eq!(third.log(|log| log.popups_done), 0, "the menu was refused");
}
