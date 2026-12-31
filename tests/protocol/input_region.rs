//! Input regions that go beyond the window geometry, which is where clients that decorate
//! themselves have the edges to resize their windows by.

use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent};
use crate::{Fixture, Toplevel, BTN_LEFT, RED, STATE_RESIZING};

/// A window of 160 by 60 with a shadow of 20 pixels on every side.
fn window_with_a_shadow(fixture: &Fixture) -> (Client, Toplevel) {
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, _| state.set_window_geometry(20, 20, 160, 60));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.width == 160.0);
    (client, toplevel)
}

/// Gives the window an input region made of these rectangles, after taking away these.
fn set_input_region(client: &Client, add: &'static [[i32; 4]], subtract: &'static [[i32; 4]]) {
    client.run(move |state, qh| {
        let region = state.compositor().create_region(qh, ());
        for &[x, y, width, height] in add {
            region.add(x, y, width, height);
        }
        for &[x, y, width, height] in subtract {
            region.subtract(x, y, width, height);
        }
        state.surface().set_input_region(Some(&region));
        state.surface().commit();
        region.destroy();
    });
}

fn input_area(toplevel: &Toplevel) -> (f32, f32, f32, f32) {
    (toplevel.input_x, toplevel.input_y, toplevel.input_width, toplevel.input_height)
}

fn wait_for_input_area(fixture: &Fixture, expected: (f32, f32, f32, f32)) {
    fixture.wait_for_toplevel("one", |t| input_area(t) == expected);
}

pub fn resize_in_the_shadow() {
    let fixture = Fixture::new();
    let (client, toplevel) = window_with_a_shadow(&fixture);
    let compositor = &fixture.compositor;
    // The window and 10 pixels around it, as GTK does it.
    set_input_region(&client, &[[10, 10, 180, 80]], &[]);
    wait_for_input_area(&fixture, (-10.0, -10.0, 180.0, 80.0));

    compositor.pointer_motion(toplevel.id, -5.0, 30.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    assert_eq!(
        client.log(|log| log.pointer.clone()),
        [PointerEvent::Enter(15.0, 50.0), PointerEvent::Button(BTN_LEFT, true)]
    );

    client.run(|state, _| state.start_resize(ResizeEdge::Left));
    let resizing = fixture.wait_for_toplevel("one", |t| t.resizing);
    assert_eq!(resizing.resize_edges, 4);
    compositor.resize_drag(toplevel.id, -30.0, 0.0);
    fixture.wait("the new size", || {
        client
            .log(|log| log.configures.last().is_some_and(|c| (c.0, c.1) == (190, 60) && c.2.contains(&STATE_RESIZING)))
    });
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.resizing);
}

pub fn area_without_a_region() {
    let fixture = Fixture::new();
    let (client, toplevel) = window_with_a_shadow(&fixture);
    // The whole surface takes input then, its shadow included.
    assert_eq!(input_area(&toplevel), (-20.0, -20.0, 200.0, 100.0));
    fixture.compositor.pointer_motion(toplevel.id, -5.0, 30.0);
    fixture.wait("the pointer", || client.log(|log| log.pointer == [PointerEvent::Enter(15.0, 50.0)]));

    set_input_region(&client, &[[20, 20, 160, 60]], &[]);
    wait_for_input_area(&fixture, (0.0, 0.0, 160.0, 60.0));
    client.run(|state, _| {
        state.surface().set_input_region(None);
        state.surface().commit();
    });
    wait_for_input_area(&fixture, (-20.0, -20.0, 200.0, 100.0));

    // A region within the window does not make the area smaller.
    set_input_region(&client, &[[0, 0, 200, 100]], &[]);
    wait_for_input_area(&fixture, (-20.0, -20.0, 200.0, 100.0));
    set_input_region(&client, &[[50, 40, 10, 10]], &[]);
    wait_for_input_area(&fixture, (0.0, 0.0, 160.0, 60.0));
}

pub fn area_is_cut_down_to_the_surface() {
    let fixture = Fixture::new();
    let (client, _) = window_with_a_shadow(&fixture);

    set_input_region(&client, &[[0, 0, 200, 100]], &[]);
    wait_for_input_area(&fixture, (-20.0, -20.0, 200.0, 100.0));
    // Rectangles that are empty or beyond the surface add nothing, wherever they are.
    set_input_region(
        &client,
        &[[5, 5, 0, 0], [5, 5, 0, 50], [200, 0, 50, 50], [-50, -50, 50, 50], [i32::MAX, i32::MAX, i32::MAX, i32::MAX]],
        &[],
    );
    wait_for_input_area(&fixture, (0.0, 0.0, 160.0, 60.0));

    // What is subtracted does not count, so the area stays the box around what was added.
    set_input_region(
        &client,
        &[[i32::MIN, i32::MIN, i32::MAX, i32::MAX], [0, 0, i32::MAX, i32::MAX]],
        &[[0, 0, 30, 100]],
    );
    wait_for_input_area(&fixture, (-20.0, -20.0, 200.0, 100.0));
    assert!(client.is_connected());
}
