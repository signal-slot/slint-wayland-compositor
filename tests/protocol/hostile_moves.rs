//! Moves and resizes that a client has no business asking for, or asks for with odd sizes.

use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{self, PointerEvent};
use crate::{Fixture, BLUE, BTN_LEFT, RED};

/// While the button is down in the window of one client, another one asks for something.
fn ask_while_another_has_the_button(request: fn(&mut client::State)) {
    let fixture = Fixture::new();
    let (victim, one) = fixture.client_with_window("one", 200, 100, RED);
    let (hostile, _) = fixture.client_with_window("two", 200, 100, BLUE);
    let compositor = &fixture.compositor;

    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    let pressed = PointerEvent::Button(BTN_LEFT, true);
    fixture.wait("the button", || victim.log(|log| log.pointer.last() == Some(&pressed)));

    hostile.run(move |state, _| request(state));
    fixture.settle();
    let two = fixture.toplevel("two").unwrap();
    assert_eq!((two.moving, two.resizing, two.resize_edges), (false, false, 0));
    // The pointer is still with the client that got the press.
    assert_eq!(victim.log(|log| log.pointer.last().cloned()), Some(pressed));
    let events = victim.log(|log| log.pointer.len());
    compositor.pointer_motion(one.id, 20.0, 20.0);
    fixture.wait("the motion", || victim.log(|log| log.pointer.len() > events));
    assert_ne!(victim.log(|log| log.pointer.last().cloned()), Some(PointerEvent::Leave));

    // And it is the one that can use it.
    victim.run(|state, _| state.start_move(0));
    fixture.wait_for_toplevel("one", |t| t.moving);
    hostile.run(move |state, _| request(state));
    fixture.settle();
    let two = fixture.toplevel("two").unwrap();
    assert_eq!((two.moving, two.resizing), (false, false));
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.moving);
}

pub fn hostile_client_cannot_move_its_window() {
    ask_while_another_has_the_button(|state| state.start_move(0));
}

pub fn hostile_client_cannot_resize_its_window() {
    ask_while_another_has_the_button(|state| state.start_resize(ResizeEdge::BottomRight));
}

/// The press has to be in the window that is to be moved, not just in one of its client.
pub fn hostile_move_of_a_window_without_the_press() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    // From here on, the client asks for this window.
    client.run(|state, qh| state.show(qh, "two", 200, 100, BLUE));
    let two = fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    let compositor = &fixture.compositor;

    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    client.run(|state, _| {
        state.start_move(0);
        state.start_resize(ResizeEdge::BottomRight);
    });
    fixture.settle();
    let toplevel = fixture.toplevel("two").unwrap();
    assert_eq!((toplevel.moving, toplevel.resizing), (false, false));
    compositor.pointer_button(BTN_LEFT, false);

    // With the press in the window it is fine.
    compositor.pointer_motion(two.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    client.run(|state, _| state.start_move(0));
    fixture.wait_for_toplevel("two", |t| t.moving);
    compositor.pointer_button(BTN_LEFT, false);
}

/// What the checks must not break: decorations drawn in subsurfaces, menus, and a window that
/// was not the active one.
pub fn hostile_checks_let_subsurfaces_and_popups_move() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let (_other, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let compositor = &fixture.compositor;
    compositor.activate(two.id);
    fixture.wait_for_toplevel("one", |t| !t.activated);
    let press_at = |x: f32, y: f32| {
        let events = client.log(|log| log.pointer.len());
        compositor.pointer_motion(one.id, x, y);
        compositor.pointer_button(BTN_LEFT, true);
        let pressed = PointerEvent::Button(BTN_LEFT, true);
        fixture.wait("the button", || client.log(|log| log.pointer[events..].contains(&pressed)));
    };

    client.run(|state, qh| state.add_subsurface(qh, 0, 0, 200, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    press_at(10.0, 10.0);
    client.run(|state, _| state.start_move(0));
    fixture.wait_for_toplevel("one", |t| t.moving);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.moving);

    // The entry of a menu, which has closed by the time the client asks.
    client.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    press_at(30.0, 40.0);
    client.run(|state, _| {
        state.close_popup();
        state.start_resize(ResizeEdge::BottomRight);
    });
    fixture.wait_for_toplevel("one", |t| t.resizing);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.resizing);
}

pub fn hostile_minimum_size_does_no_harm() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    client.run(|state, _| {
        // Nobody could draw what is asked for here.
        state.follow_size = false;
        state.toplevel().set_min_size(70000, 70000);
        state.surface().commit();
    });
    fixture.settle();

    compositor.pointer_motion(toplevel.id, 190.0, 90.0);
    compositor.pointer_button(BTN_LEFT, true);
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    fixture.wait_for_toplevel("one", |t| t.resizing);
    compositor.resize_drag(toplevel.id, 10.0, 10.0);
    let asked = || client.log(|log| log.configures.last().map(|c| (c.0, c.1)));
    fixture.wait("the largest size there is", || asked() == Some((65535, 65535)));
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.resizing);
    assert!(client.is_connected());
}
