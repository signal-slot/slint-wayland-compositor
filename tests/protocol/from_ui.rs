//! Values from the UI that are none.

use super::client::PointerEvent;
use super::{drag_with_icon, Fixture, RED};

/// What is no number does not get to a client, and does not replace what was told before.
pub fn distances_and_positions_that_are_no_numbers() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    let odd = [(f32::NAN, 60.0), (60.0, f32::NAN), (f32::INFINITY, 0.0), (0.0, f32::NEG_INFINITY)];

    compositor.set_item_position(toplevel.id, 100.0, 50.0);
    compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    for (x, y) in odd {
        compositor.set_item_position(toplevel.id, x, y);
        compositor.pointer_motion(toplevel.id, x, y);
        compositor.pointer_axis(x, y);
    }
    compositor.pointer_axis(0.0, -60.0);
    fixture.wait("the pointer", || client.log(|log| log.pointer.len() >= 2));
    fixture.settle();
    assert_eq!(client.log(|log| log.pointer.clone()), [PointerEvent::Enter(10.0, 20.0), PointerEvent::Axis(0, 15.0)]);

    // The drag starts at 10 10 in the window.
    drag_with_icon(&fixture, &client, &toplevel);
    assert_eq!(fixture.drag.borrow().position, Some((110.0, 60.0)));
}
