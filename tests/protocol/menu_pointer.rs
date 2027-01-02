//! Where the pointer goes when a menu, or another popup, is gone while it does not move, and what
//! the click that picked something in the menu is good for afterwards.

use crate::client::PointerEvent::{Axis, Button, Enter, Leave, Motion};
use crate::client::{Client, PointerEvent};
use crate::{input_method_client, Fixture, Handover, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

const PRESS: PointerEvent = Button(BTN_LEFT, true);
const RELEASE: PointerEvent = Button(BTN_LEFT, false);

/// Opens a popup of 40x20 at 20,30 in the only window of the client.
fn open_popup(fixture: &Fixture, client: &Client, title: &str, grab: bool) {
    client.run(move |state, qh| {
        state.grab_popups = grab;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    fixture.wait_for_toplevel(title, |t| t.views.len() == 2);
    fixture.settle();
    assert_eq!(client.log(|log| log.popups_done), 0);
}

fn close_popup(fixture: &Fixture, client: &Client, title: &str) {
    client.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel(title, |t| t.views.len() == 1);
    fixture.settle();
}

fn click(fixture: &Fixture, on: &Toplevel, x: f32, y: f32) {
    fixture.compositor.pointer_motion(on.id, x, y);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
}

/// Taps on the menu, upon which the client closes it once the finger is gone.
fn tap_and_close(fixture: &Fixture, client: &Client) {
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.compositor.pointer_leave();
    assert_eq!(told(fixture, client), [PRESS, RELEASE, Leave]);
    close_popup(fixture, client, "one");
    assert_eq!(told(fixture, client), []);
}

/// What the client was told about the pointer since the last time.
fn told(fixture: &Fixture, client: &Client) -> Vec<PointerEvent> {
    fixture.settle();
    std::mem::take(&mut client.log.lock().unwrap().pointer)
}

/// The first window is active, was clicked and has a popup, and the pointer is on that.
fn with_pointer_on_popup(grab: bool) -> Handover {
    let handover = Handover::new();
    let Handover { fixture, first, one, .. } = &handover;
    click(fixture, one, 10.0, 10.0);
    open_popup(fixture, first, "one", grab);
    fixture.compositor.pointer_motion(one.id, 30.0, 40.0);
    assert_eq!(told(fixture, first).last(), Some(&Enter(10.0, 10.0)));
    handover
}

/// Types a letter that only the second window gets.
fn expect_keys_in_second(handover: &Handover) {
    handover.expect_second_active();
    let Handover { fixture, first, second, .. } = handover;
    for client in [first, second] {
        client.log.lock().unwrap().keys.clear();
    }
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
    fixture.settle();
    assert_eq!(second.log(|log| log.keys.clone()), [(KEY_A, true), (KEY_A, false)]);
    assert_eq!(first.log(|log| log.keys.clone()), []);
}

pub fn returns_to_the_window() {
    for grab in [false, true] {
        let Handover { fixture, first, .. } = &with_pointer_on_popup(grab);
        close_popup(fixture, first, "one");
        // The surface of the popup is gone, so its client may not be told that the pointer left it.
        let events = told(fixture, first);
        let entered: Vec<_> = events.iter().filter(|event| **event != Leave).collect();
        assert_eq!(entered, [&Enter(30.0, 40.0)], "grab: {grab}");
    }
}

pub fn clicks_the_window_without_moving() {
    for grab in [false, true] {
        let Handover { fixture, first, .. } = &with_pointer_on_popup(grab);
        // Picks an item, upon which the client closes the menu.
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.compositor.pointer_button(BTN_LEFT, false);
        assert_eq!(told(fixture, first), [PRESS, RELEASE]);
        close_popup(fixture, first, "one");

        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.compositor.pointer_button(BTN_LEFT, false);
        let events = told(fixture, first);
        assert!(events.ends_with(&[Enter(30.0, 40.0), PRESS, RELEASE]), "grab: {grab}, {events:?}");
    }
}

pub fn waits_for_the_button() {
    for grab in [false, true] {
        let Handover { fixture, first, .. } = &with_pointer_on_popup(grab);
        fixture.compositor.pointer_button(BTN_LEFT, true);
        assert_eq!(told(fixture, first), [PRESS]);
        close_popup(fixture, first, "one");
        let events = told(fixture, first);
        assert!(!events.iter().any(|event| matches!(event, Enter(..) | Motion(..))), "grab: {grab}, {events:?}");
        fixture.compositor.pointer_button(BTN_LEFT, false);
        let events = told(fixture, first);
        assert_eq!(events.last(), Some(&Enter(30.0, 40.0)), "grab: {grab}, {events:?}");
    }
}

/// Like after a tap on a touch screen.
pub fn that_left_stays_away() {
    for grab in [false, true] {
        let Handover { fixture, first, .. } = &with_pointer_on_popup(grab);
        fixture.compositor.pointer_leave();
        assert_eq!(told(fixture, first), [Leave]);
        close_popup(fixture, first, "one");
        assert_eq!(told(fixture, first), [], "grab: {grab}");
    }
}

/// A finger that picks something in a menu leaves with the tap, and the client closes the menu afterwards. The
/// next tap comes with a single motion before it, and is where the finger is and not where it was.
pub fn next_tap_is_where_the_finger_is() {
    for grab in [false, true] {
        let Handover { fixture, first, one, .. } = &with_pointer_on_popup(grab);
        tap_and_close(fixture, first);
        click(fixture, one, 70.0, 5.0);
        assert_eq!(told(fixture, first), [Enter(70.0, 5.0), PRESS, RELEASE], "grab: {grab}");
    }
}

/// The same for the wheel, which goes to nobody before the pointer is somewhere again.
pub fn next_wheel_is_where_the_pointer_is() {
    for grab in [false, true] {
        let Handover { fixture, first, one, .. } = &with_pointer_on_popup(grab);
        tap_and_close(fixture, first);
        fixture.compositor.pointer_axis(0.0, -60.0);
        assert_eq!(told(fixture, first), [], "grab: {grab}");
        fixture.compositor.pointer_motion(one.id, 70.0, 5.0);
        fixture.compositor.pointer_axis(0.0, -60.0);
        assert_eq!(told(fixture, first), [Enter(70.0, 5.0), Axis(0, 15.0)], "grab: {grab}");
    }
}

pub fn stays_away_from_a_minimized_window() {
    for grab in [false, true] {
        let Handover { fixture, first, one, .. } = &with_pointer_on_popup(grab);
        fixture.compositor.set_minimized(one.id, true);
        close_popup(fixture, first, "one");
        let events = told(fixture, first);
        assert!(!events.iter().any(|event| matches!(event, Enter(..))), "grab: {grab}, {events:?}");
    }
}

/// The item follows the pointer during a move, so where it was on the window says nothing.
pub fn stays_away_after_a_move() {
    let Handover { fixture, first, one, .. } = &with_pointer_on_popup(false);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    assert_eq!(told(fixture, first).last(), Some(&PRESS));
    first.run(|state, _| state.start_move(state.button_serial()));
    fixture.wait_for_toplevel("one", |t| t.moving);
    close_popup(fixture, first, "one");
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.moving);
    let events = told(fixture, first);
    assert!(!events.iter().any(|event| matches!(event, Enter(..))), "{events:?}");
}

/// A menu keeps the pointer from the windows of other clients while it is open.
pub fn goes_to_the_window_it_is_over() {
    let Handover { fixture, first, second, two, .. } = &with_pointer_on_popup(true);
    fixture.compositor.pointer_motion(two.id, 5.0, 6.0);
    assert_eq!(told(fixture, first), [Leave]);
    assert_eq!(told(fixture, second), []);
    close_popup(fixture, first, "one");
    assert_eq!(told(fixture, second), [Enter(5.0, 6.0)]);
    assert_eq!(told(fixture, first), []);
}

/// The client takes down the menu while the button that closed it is still down.
pub fn stays_where_a_click_closed_the_menu() {
    let handover = with_pointer_on_popup(true);
    let Handover { fixture, first, second, two, .. } = &handover;
    fixture.compositor.activate(two.id);
    fixture.compositor.pointer_motion(two.id, 5.0, 5.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the menu to be closed", || first.log(|log| log.popups_done == 1));
    told(fixture, first);
    close_popup(fixture, first, "one");
    assert_eq!(told(fixture, second), [Enter(5.0, 5.0), PRESS]);

    // It is looked up again once the button is up, and is where it was.
    fixture.compositor.pointer_button(BTN_LEFT, false);
    assert_eq!(told(fixture, second), [RELEASE]);
    assert_eq!(told(fixture, first), []);
    expect_keys_in_second(&handover);
}

/// The application activates another window while the pointer is on the menu.
pub fn returns_without_the_keyboard() {
    let handover = with_pointer_on_popup(true);
    let Handover { fixture, first, two, .. } = &handover;
    fixture.compositor.activate(two.id);
    fixture.wait("the menu to be closed", || first.log(|log| log.popups_done == 1));
    close_popup(fixture, first, "one");
    assert_eq!(told(fixture, first).last(), Some(&Enter(30.0, 40.0)));
    expect_keys_in_second(&handover);
}

/// The same while a button is down on the window of an input method.
pub fn stays_with_an_input_method() {
    let handover = with_pointer_on_popup(true);
    let Handover { fixture, first, two, .. } = &handover;
    let typist = input_method_client(fixture);
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    fixture.compositor.activate(keys.id);
    fixture.compositor.pointer_motion(keys.id, 10.0, 20.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    assert_eq!(told(fixture, &typist), [Enter(10.0, 20.0), PRESS]);
    assert_eq!(first.log(|log| log.popups_done), 0);

    fixture.compositor.activate(two.id);
    fixture.wait("the menu to be closed", || first.log(|log| log.popups_done == 1));
    close_popup(fixture, first, "one");
    // The press goes on where it is, and the client is told nothing it knows.
    assert_eq!(told(fixture, &typist), []);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    assert_eq!(told(fixture, &typist), [RELEASE]);
    assert!(!typist.log(|log| log.keyboard_focus));
    expect_keys_in_second(&handover);
}

/// Some clients take a motion to where the pointer is for a new hover, and show a tooltip again.
pub fn pointer_that_did_not_move_is_not_told() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    assert_eq!(told(&fixture, &client), [Enter(10.0, 20.0)]);

    // As a UI does around a click.
    click(&fixture, &toplevel, 10.0, 20.0);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    assert_eq!(told(&fixture, &client), [PRESS, RELEASE]);

    fixture.compositor.pointer_motion(toplevel.id, 11.0, 20.0);
    assert_eq!(told(&fixture, &client), [Motion(11.0, 20.0)]);
}

pub fn surface_that_moves_below_the_pointer_is_told() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let (surface, subsurface) = state.empty_subsurface(qh);
        subsurface.set_position(10, 10);
        surface.attach(Some(&state.small_buffer(qh, &state.pool(qh))), 0, 0);
        surface.commit();
        state.commit();
        sender.send(subsurface).unwrap();
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let subsurface = receiver.recv().unwrap();
    fixture.compositor.pointer_motion(toplevel.id, 11.0, 12.0);
    assert_eq!(told(&fixture, &client), [Enter(1.0, 2.0)]);

    client.run(move |state, _| {
        subsurface.set_position(9, 9);
        state.commit();
    });
    fixture.wait_for_toplevel("one", |t| t.views[1].x == 9.0);
    fixture.compositor.pointer_motion(toplevel.id, 11.0, 12.0);
    assert_eq!(told(&fixture, &client), [Motion(2.0, 3.0)]);
}

pub fn pointer_that_comes_back_to_the_same_place_is_told() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    fixture.compositor.pointer_leave();
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    assert_eq!(told(&fixture, &client), [Enter(10.0, 20.0), Leave, Enter(10.0, 20.0)]);
}

// Tokens for the activation of another window. The menu has a grab, so the keyboard enters the
// window again when it closes, which is after the click.

/// Picks an item of the open menu, and closes it. The client then asks for a token.
fn pick(handover: &Handover) {
    let Handover { fixture, first, .. } = handover;
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    assert_eq!(told(fixture, first), [PRESS, RELEASE]);
    close_popup(fixture, first, "one");
}

fn activate_second_with_last_click(handover: &Handover) {
    let token = handover.token(&handover.first, |state| Some(state.button_serial()));
    handover.activate_second(token);
}

pub fn click_is_good_for_a_late_token() {
    let handover = with_pointer_on_popup(true);
    pick(&handover);
    handover.expect_first_active();
    let token = handover.token(&handover.first, |state| {
        assert!(state.button_serial() < state.keyboard_serial, "the keyboard came back after the click");
        Some(state.button_serial())
    });
    handover.activate_second(token);
    handover.expect_second_active();
}

/// A client that has only the pointer gets the keyboard with a menu, and not when that is closed.
pub fn click_is_no_good_without_the_keyboard() {
    let fixture = Fixture::new();
    // The names are those of Handover, in which the first window is the active one.
    let (second, two) = fixture.client_with_window("two", 200, 100, RED);
    let (first, one) = fixture.client_with_window("one", 200, 100, RED);
    let handover = Handover { fixture, first, one, second, two };
    handover.activate_first();
    let Handover { fixture, second, two, .. } = &handover;
    click(fixture, two, 10.0, 10.0);
    open_popup(fixture, second, "two", true);
    assert!(second.log(|log| log.keyboard_focus));
    click(fixture, two, 30.0, 40.0);
    close_popup(fixture, second, "two");
    let token = handover.token(second, |state| Some(state.button_serial()));
    handover.activate_second(token);
    fixture.settle();
    assert!(fixture.toplevel("one").unwrap().activated);
    assert!(!fixture.toplevel("two").unwrap().activated);
}

/// Another window had the keyboard after the click.
pub fn click_is_no_good_after_another_window() {
    let handover = with_pointer_on_popup(true);
    pick(&handover);
    handover.fixture.compositor.activate(handover.two.id);
    handover.expect_second_active();
    handover.activate_first();
    activate_second_with_last_click(&handover);
    handover.expect_first_active();
}

/// Nobody had the keyboard for a while after the click.
pub fn click_is_no_good_after_nobody() {
    let handover = with_pointer_on_popup(true);
    let Handover { fixture, first, one, two, .. } = &handover;
    pick(&handover);
    fixture.compositor.set_minimized(two.id, true);
    fixture.compositor.set_minimized(one.id, true);
    fixture.wait("the keyboard to go", || !first.log(|log| log.keyboard_focus));
    handover.activate_first();
    activate_second_with_last_click(&handover);
    handover.expect_first_active();
}
