//! What broken code for presses, resizes and maximized windows got past the other tests.

use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::PointerEvent;
use crate::{Fixture, BLUE, BTN_LEFT, RED, STATE_ACTIVATED};

const BTN_RIGHT: u32 = 0x111;

/// Another button that goes down and up again does not end what began with the first.
pub fn the_first_of_two_buttons_to_go_up_ends_nothing() {
    for resize in [false, true] {
        let fixture = Fixture::new();
        let (client, one) = fixture.client_with_window("one", 200, 100, RED);
        let compositor = &fixture.compositor;
        compositor.pointer_motion(one.id, 190.0, 90.0);
        let click_right = || {
            compositor.pointer_button(BTN_RIGHT, true);
            compositor.pointer_button(BTN_RIGHT, false);
            fixture.settle();
        };
        compositor.pointer_button(BTN_LEFT, true);
        click_right();
        // The press is still good for this.
        client.run(move |state, _| match resize {
            true => state.start_resize(ResizeEdge::BottomRight),
            false => state.start_move(0),
        });
        let is_going_on = || fixture.toplevel("one").is_some_and(|t| t.moving || t.resizing);
        fixture.wait("the move or resize", is_going_on);
        click_right();
        assert!(is_going_on(), "resize: {resize}");
        if resize {
            compositor.resize_drag(one.id, 20.0, 10.0);
            fixture.wait_for_toplevel("one", |t| (t.width, t.height) == (220.0, 110.0));
        }
        compositor.pointer_button(BTN_LEFT, false);
        fixture.wait("the end", || !is_going_on());
    }
}

/// Each direction has limits of its own.
pub fn a_resize_stays_above_the_minimum_size() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    client.run(|state, _| {
        state.toplevel().set_min_size(150, 60);
        state.commit();
    });
    compositor.pointer_motion(one.id, 190.0, 90.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.contains(&PointerEvent::Button(BTN_LEFT, true))));
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    fixture.wait_for_toplevel("one", |t| t.resizing);
    compositor.resize_drag(one.id, -500.0, -500.0);
    fixture.wait("the smallest size", || {
        client.log(|log| log.configures.last().is_some_and(|told| (told.0, told.1) == (150, 60)))
    });
}

/// What a client commits first after it was restored is its answer, not a size of its own choice, also
/// if it is restored to the size it had answered before it was maximized.
pub fn the_first_size_after_being_restored_is_no_choice() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    compositor.resize(one.id, 300.0, 150.0);
    fixture.wait_for_toplevel("one", |t| t.width == 300.0);
    fixture.settle();
    compositor.set_maximized(one.id, true);
    compositor.resize(one.id, 640.0, 480.0);
    fixture.wait_for_toplevel("one", |t| t.width == 640.0);
    fixture.settle();

    // One that gets to the size in steps.
    fixture.run_at_once(&client, |state, _| state.draw_when_configured = false);
    compositor.set_maximized(one.id, false);
    compositor.resize(one.id, 300.0, 150.0);
    fixture.settle();
    client.run(|state, qh| state.paint(qh, 500, 300, BLUE));
    fixture.wait_for_toplevel("one", |t| t.width == 500.0);
    compositor.activate(one.id);
    fixture.settle();
    let last = client.log(|log| log.configures.last().cloned());
    assert_eq!(last, Some((300, 150, vec![STATE_ACTIVATED])));
}

/// A window geometry that has nothing in common with the surface would leave nothing of the window.
pub fn a_window_geometry_beside_the_surface_is_none() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, _| state.set_window_geometry(10, 20, 50, 40));
    fixture.wait_for_toplevel("one", |t| (t.width, t.height) == (50.0, 40.0));
    client.run(|state, _| state.set_window_geometry(500, 500, 50, 40));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views[0].x != -10.0);
    assert_eq!((toplevel.width, toplevel.height), (200.0, 100.0));
    assert_eq!((toplevel.views[0].x, toplevel.views[0].y), (0.0, 0.0));
}
