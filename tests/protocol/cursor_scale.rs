//! The sizes of the cursor and the icon of a drag at a scale. A client that draws for a
//! fractional one rounds its buffer to whole pixels, which are to be shown one to one.

use slint_wayland_compositor::{Cursor, Toplevel};

use crate::client::Client;
use crate::{drag_with_icon, Fixture, BLUE, BTN_LEFT, RED};

/// What a client draws for 1.25 that is 40 by 30 logical pixels: 37.5 rows are rounded up.
const PIXELS: (i32, i32) = (50, 38);
const LOGICAL: (i32, i32) = (40, 30);
/// The size that shows each of these pixels in one of the screen.
const ONE_TO_ONE: (f32, f32) = (40.0, 30.4);

fn window_under_the_pointer(fixture: &Fixture) -> (Client, Toplevel) {
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.wait("the pointer", || client.log(|log| !log.pointer.is_empty()));
    (client, toplevel)
}

/// The size of the cursor, if it is an image of so many pixels.
fn cursor_size(fixture: &Fixture, pixels: (i32, i32)) -> Option<(f32, f32)> {
    match &*fixture.cursor.borrow() {
        Some(Cursor::Image { image, width, height, .. })
            if (image.size().width, image.size().height) == (pixels.0 as u32, pixels.1 as u32) =>
        {
            Some((*width, *height))
        }
        _ => None,
    }
}

/// The same for the icon of a drag.
fn icon_size(fixture: &Fixture, pixels: (i32, i32)) -> Option<(f32, f32)> {
    let drag = fixture.drag.borrow();
    let icon = drag.icon.as_ref()?;
    let size = icon.image.size();
    ((size.width, size.height) == (pixels.0 as u32, pixels.1 as u32)).then_some((icon.width, icon.height))
}

/// Has the client draw its cursor, and tells the size that is reported.
fn draw_cursor(fixture: &Fixture, client: &Client, pixels: (i32, i32), destination: Option<(i32, i32)>) -> (f32, f32) {
    client.run(move |state, qh| {
        state.set_cursor(qh, Some((8, BLUE, 0)));
        state.draw_in(qh, state.cursor_surface(), pixels, destination);
    });
    fixture.wait("the cursor", || cursor_size(fixture, pixels).is_some());
    cursor_size(fixture, pixels).unwrap()
}

/// The same for the icon of a drag, which starts for it.
fn draw_icon(
    fixture: &Fixture,
    client: &Client,
    toplevel: &Toplevel,
    pixels: (i32, i32),
    destination: Option<(i32, i32)>,
) -> (f32, f32) {
    drag_with_icon(fixture, client, toplevel);
    client.run(move |state, qh| state.draw_in(qh, state.drag_icon_surface(), pixels, destination));
    fixture.wait("the icon", || icon_size(fixture, pixels).is_some());
    icon_size(fixture, pixels).unwrap()
}

pub fn fractional_cursor_is_shown_one_to_one() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_scale(1.25);
    let (client, _) = window_under_the_pointer(&fixture);
    assert_eq!(draw_cursor(&fixture, &client, PIXELS, Some(LOGICAL)), ONE_TO_ONE);
}

pub fn fractional_drag_icon_is_shown_one_to_one() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_scale(1.25);
    let (client, toplevel) = window_under_the_pointer(&fixture);
    assert_eq!(draw_icon(&fixture, &client, &toplevel, PIXELS, Some(LOGICAL)), ONE_TO_ONE);
    fixture.compositor.pointer_button(BTN_LEFT, false);
}

/// Changes the scale away from 1.25 and back while the client commits nothing.
fn follows_the_scale(fixture: &Fixture, what: &str, size: impl Fn() -> Option<(f32, f32)>) {
    for (scale, expected) in [(1.0, (40.0, 30.0)), (1.25, ONE_TO_ONE)] {
        fixture.compositor.set_output_scale(scale);
        fixture.wait(&format!("the {what} at {scale}"), || size() == Some(expected));
    }
}

pub fn change_of_the_scale_tells_both_again() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_scale(1.25);
    let (client, toplevel) = window_under_the_pointer(&fixture);
    draw_cursor(&fixture, &client, PIXELS, Some(LOGICAL));
    follows_the_scale(&fixture, "cursor", || cursor_size(&fixture, PIXELS));
    // A drag takes the cursor of the client away, so the icon comes after it.
    draw_icon(&fixture, &client, &toplevel, PIXELS, Some(LOGICAL));
    follows_the_scale(&fixture, "icon", || icon_size(&fixture, PIXELS));
    fixture.compositor.pointer_button(BTN_LEFT, false);
}

pub fn whole_scale_keeps_the_logical_size() {
    for scale in [1, 2] {
        let fixture = Fixture::new();
        fixture.compositor.set_output_scale(scale as f32);
        let (client, toplevel) = window_under_the_pointer(&fixture);
        let pixels = (LOGICAL.0 * scale, LOGICAL.1 * scale);
        let logical = (LOGICAL.0 as f32, LOGICAL.1 as f32);
        // With a viewport, as clients draw that know about fractional scales.
        assert_eq!(draw_cursor(&fixture, &client, pixels, Some(LOGICAL)), logical, "cursor at {scale}");
        assert_eq!(draw_icon(&fixture, &client, &toplevel, pixels, Some(LOGICAL)), logical, "icon at {scale}");
        fixture.compositor.pointer_button(BTN_LEFT, false);
    }
}
