//! Activation asked for with a token while a menu, a popup with a grab, is open. It waits until the
//! menu is closed, by when the user may have turned to another window.
//!
//! That it is followed when the client closes the menu without that is tested by
//! `activation_token_does_not_end_the_grab_of_a_popup`.

use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

use crate::client::{Client, PointerEvent};
use crate::{Handover, BLUE, BTN_LEFT, KEY_A};

/// The first window is active and has a menu open. The token of its client was made since.
fn with_menu() -> (Handover, String) {
    let handover = Handover::new();
    handover.press_in_first();
    handover.fixture.compositor.pointer_button(BTN_LEFT, false);
    let released = PointerEvent::Button(BTN_LEFT, false);
    handover.fixture.wait("the release", || handover.first.log(|log| log.pointer.contains(&released)));
    handover.first.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    handover.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let token = handover.token(&handover.first, |state| Some(state.button_serial()));
    (handover, token)
}

/// What Qt does whenever it opens a menu.
fn activate_menu(handover: &Handover, token: String) {
    handover.first.run(move |state, qh| {
        let activation: XdgActivationV1 = state.bind_again(qh, 1);
        activation.activate(token, state.popup_surface());
    });
    handover.fixture.settle();
}

/// Opens another window of the client with the menu, and has the client ask for its activation.
fn activate_sibling(handover: &Handover, token: String) {
    handover.first.run(|state, qh| state.show(qh, "sibling", 100, 100, BLUE));
    handover.fixture.wait_for_toplevel("sibling", |t| !t.views.is_empty());
    handover.first.run(move |state, _| state.activate(token));
    handover.fixture.settle();
    assert!(!handover.fixture.toplevel("sibling").unwrap().activated, "it did not wait for the menu");
}

/// Waits for the end of the menu, which its client then destroys, as programs do.
fn wait_for_closed_menu(handover: &Handover) {
    handover.fixture.wait("the menu to be closed", || handover.first.log(|log| log.popups_done == 1));
    handover.first.run(|state, _| state.close_popup());
    handover.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
}

fn type_into(handover: &Handover, client: &Client) {
    let typed = client.log(|log| log.keys.len());
    handover.fixture.compositor.key("a", true);
    handover.fixture.compositor.key("a", false);
    handover.fixture.wait("the keys", || client.log(|log| log.keys.len() == typed + 2));
    assert_eq!(client.log(|log| log.keys[typed..].to_vec()), [(KEY_A, true), (KEY_A, false)]);
}

/// The second window was chosen by the user, and stays the active one with the keyboard.
fn expect_second_stays(handover: &Handover) {
    handover.expect_second_active();
    handover.fixture.settle();
    handover.expect_second_active();
    type_into(handover, &handover.second);
}

pub fn of_the_menu_itself_does_not_undo_a_click_elsewhere() {
    let (handover, token) = with_menu();
    activate_menu(&handover, token);
    handover.fixture.compositor.activate(handover.two.id);
    wait_for_closed_menu(&handover);
    expect_second_stays(&handover);
}

/// Here no activation by the UI ends the request.
pub fn of_the_menu_itself_does_not_bring_back_a_minimized_window() {
    let (handover, token) = with_menu();
    activate_menu(&handover, token);
    handover.fixture.compositor.set_minimized(handover.one.id, true);
    wait_for_closed_menu(&handover);
    expect_second_stays(&handover);
    assert!(handover.fixture.toplevel("one").unwrap().minimized);
}

pub fn of_another_window_does_not_undo_a_click_elsewhere() {
    let (handover, token) = with_menu();
    activate_sibling(&handover, token);
    handover.fixture.compositor.activate(handover.two.id);
    wait_for_closed_menu(&handover);
    expect_second_stays(&handover);
    assert!(!handover.fixture.toplevel("sibling").unwrap().activated);
}

/// A press in the window of the menu, or in the menu, has the UI activate that window again.
pub fn of_another_window_outlasts_a_click_in_the_same_one() {
    let (handover, token) = with_menu();
    activate_sibling(&handover, token);
    handover.fixture.compositor.activate(handover.one.id);
    handover.fixture.settle();
    assert!(handover.fixture.toplevel("one").unwrap().activated);
    handover.first.run(|state, _| state.close_popup());
    handover.fixture.wait_for_toplevel("sibling", |t| t.activated);
    handover.fixture.wait_for_toplevel("one", |t| !t.activated);
}

/// The token is as good as before, only what waited is dropped.
pub fn asked_for_after_the_click_is_followed() {
    let (handover, token) = with_menu();
    let later = handover.token(&handover.first, |state| Some(state.button_serial()));
    activate_sibling(&handover, token);
    handover.fixture.compositor.activate(handover.two.id);
    wait_for_closed_menu(&handover);
    handover.expect_second_active();
    handover.first.run(move |state, _| state.activate(later));
    handover.fixture.wait_for_toplevel("sibling", |t| t.activated);
    handover.fixture.wait_for_toplevel("two", |t| !t.activated);
}

/// It takes its time to draw, and the user turns to another window meanwhile.
pub fn of_a_started_program_outlasts_a_click_elsewhere() {
    let (handover, token) = with_menu();
    let program = handover.fixture.client();
    program.run(move |state, qh| {
        state.show(qh, "program", 100, 100, BLUE);
        state.withhold_content();
        state.activate(token);
    });
    handover.fixture.wait("a configure", || program.log(|log| !log.configures.is_empty()));
    handover.fixture.compositor.activate(handover.two.id);
    wait_for_closed_menu(&handover);
    expect_second_stays(&handover);

    program.run(|state, qh| state.paint(qh, 100, 100, BLUE));
    handover.fixture.wait_for_toplevel("program", |t| t.activated);
    handover.fixture.wait("the keyboard focus", || program.log(|log| log.keyboard_focus));
    type_into(&handover, &program);
}

/// The second window is minimized after its activation was asked for: by the user, or by its client.
pub fn of_a_window_minimized_since_does_not_bring_it_back() {
    for by_client in [false, true] {
        let (handover, token) = with_menu();
        let Handover { fixture, first, second, two, .. } = &handover;
        handover.activate_second(token);
        fixture.settle();
        if by_client {
            second.run(|state, _| state.toplevel().set_minimized());
        } else {
            fixture.compositor.set_minimized(two.id, true);
        }
        fixture.wait_for_toplevel("two", |t| t.minimized);
        first.run(|state, _| state.close_popup());
        fixture.settle();
        assert!(fixture.toplevel("two").unwrap().minimized, "minimized by its client: {by_client}");
        handover.expect_first_active();
    }
}

/// The second window is hidden by its client after its activation was asked for, and shown again after
/// the user has turned to a third one, which the UI activates or which is only pressed. It is not that
/// of a program that is starting.
pub fn of_a_window_hidden_since_does_not_undo_a_choice() {
    for by_press in [false, true] {
        let (handover, token) = with_menu();
        let Handover { fixture, first, second, .. } = &handover;
        let (third, three) = fixture.client_with_window("three", 200, 100, BLUE);
        handover.activate_second(token);
        fixture.settle();
        second.run(|state, _| {
            state.withhold_content();
            state.surface().attach(None, 0, 0);
            state.commit();
        });
        fixture.wait("the window to go", || fixture.toplevel("two").is_none());
        let (active, client) = if by_press { ("one", first) } else { ("three", &third) };
        if by_press {
            fixture.compositor.pointer_motion(three.id, 10.0, 10.0);
            fixture.compositor.pointer_button(BTN_LEFT, true);
            fixture.compositor.pointer_button(BTN_LEFT, false);
        } else {
            fixture.compositor.activate(three.id);
        }
        wait_for_closed_menu(&handover);
        fixture.wait_for_toplevel(active, |t| t.activated);

        let configures = second.log(|log| log.configures.len());
        second.run(|state, _| state.commit());
        fixture.wait("the configure", || second.log(|log| log.configures.len()) > configures);
        second.run(|state, qh| state.paint(qh, 200, 100, BLUE));
        fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
        fixture.settle();
        assert!(fixture.toplevel(active).unwrap().activated, "only pressed: {by_press}");
        assert!(client.log(|log| log.keyboard_focus) && !second.log(|log| log.keyboard_focus));
    }
}
