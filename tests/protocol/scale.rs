//! The size buffers are shown in at a scale, and which surfaces are told that they are on the
//! output, whose scale some clients go by.

use wayland_client::protocol::wl_output::Transform;
use wayland_client::protocol::wl_shm::Format;
use wayland_client::WEnum;

use crate::client::{Client, Damage};
use crate::{drag_with_icon, Fixture, BLUE, BTN_LEFT, RED};

/// How a client draws its window.
#[derive(Clone, Copy)]
struct Drawn {
    /// The size of the buffer.
    pixels: (i32, i32),
    buffer_scale: i32,
    /// The part of the buffer a viewport shows, from its top left corner.
    source: Option<(f64, f64)>,
    /// The size a viewport shows it in.
    destination: Option<(i32, i32)>,
}

/// Has a new client draw its window like that, and tells the size of the view.
fn view_of(fixture: &Fixture, scale: f32, drawn: Drawn) -> (f32, f32) {
    fixture.compositor.set_output_scale(scale);
    let (_client, size) = client_that_drew(fixture, drawn);
    size
}

fn client_that_drew(fixture: &Fixture, drawn: Drawn) -> (Client, (f32, f32)) {
    let Drawn { pixels, buffer_scale, source, destination } = drawn;
    // In a size no test draws in.
    let (client, _) = fixture.client_with_window("scaled", 77, 77, RED);
    client.run(move |state, qh| {
        // Or the next configure would have it draw the window as it was.
        state.withhold_content();
        if let Some((width, height)) = destination {
            let viewport = state.window_viewport(qh);
            viewport.set_destination(width, height);
            if let Some((width, height)) = source {
                viewport.set_source(0.0, 0.0, width, height);
            }
        }
        state.surface().set_buffer_scale(buffer_scale);
        let everything = [Damage::Buffer(0, 0, pixels.0, pixels.1)];
        state.paint_pixels(qh, pixels, Format::Argb8888, |_, _| BLUE, &everything);
    });
    // The image is of the part that is shown.
    let shown = source.unwrap_or((pixels.0.into(), pixels.1.into()));
    let expected = (shown.0 as u32, shown.1 as u32);
    let toplevel = fixture.wait_for_toplevel("scaled", |t| {
        t.views.first().is_some_and(|view| (view.image.size().width, view.image.size().height) == expected)
    });
    // The window has a whole number of logical pixels, however its content is shown.
    let logical = destination.unwrap_or((pixels.0 / buffer_scale, pixels.1 / buffer_scale));
    assert_eq!((toplevel.width, toplevel.height), (logical.0 as f32, logical.1 as f32));
    let view = &toplevel.views[0];
    (client, (view.width, view.height))
}

/// What a client draws that knows about fractional scales.
fn fractional(pixels: (i32, i32), destination: (i32, i32)) -> Drawn {
    Drawn { pixels, buffer_scale: 1, source: None, destination: Some(destination) }
}

fn assert_one_to_one(view: (f32, f32), scale: f32, pixels: (i32, i32)) {
    let shown = (view.0 * scale, view.1 * scale);
    let close = |shown: f32, pixels: i32| (shown - pixels as f32).abs() < 0.001;
    assert!(close(shown.0, pixels.0) && close(shown.1, pixels.1), "{pixels:?} pixels are shown in {shown:?}");
}

pub fn rounded_buffer_is_shown_one_to_one() {
    // The last one is 11.5 by 34.5 pixels, and 1.15 a little less than that as an f32.
    for (scale, logical, pixels) in [
        (1.5, (321, 241), (482, 362)),
        (1.25, (321, 241), (401, 301)),
        (1.5, (320, 240), (480, 360)),
        (1.15, (10, 30), (12, 35)),
    ] {
        let fixture = Fixture::new();
        assert_one_to_one(view_of(&fixture, scale, fractional(pixels, logical)), scale, pixels);
    }
    // All of the buffer is all of it, also when the client says so.
    let fixture = Fixture::new();
    let drawn = Drawn { source: Some((482.0, 362.0)), ..fractional((482, 362), (321, 241)) };
    assert_one_to_one(view_of(&fixture, 1.5, drawn), 1.5, (482, 362));
}

pub fn other_buffers_keep_their_logical_size() {
    let plain = |pixels, buffer_scale| Drawn { pixels, buffer_scale, source: None, destination: None };
    for (what, scale, drawn, logical) in [
        ("a pixel too many", 1.5, fractional((483, 362), (321, 241)), (321.0, 241.0)),
        ("a pixel too few", 1.5, fractional((482, 361), (321, 241)), (321.0, 241.0)),
        ("only the width fits", 1.5, fractional((482, 100), (321, 241)), (321.0, 241.0)),
        ("drawn for scale 1", 1.5, plain((321, 241), 1), (321.0, 241.0)),
        ("drawn for scale 2", 1.5, plain((642, 482), 2), (321.0, 241.0)),
        // Rounding makes these the pixels of 1.5 and 1.25 as well.
        ("tiny, drawn for scale 2", 1.5, plain((2, 2), 2), (1.0, 1.0)),
        ("tiny, drawn for scale 1", 1.25, plain((1, 1), 1), (1.0, 1.0)),
        (
            "a part of the buffer",
            1.5,
            Drawn { source: Some((400.0, 300.0)), ..fractional((482, 362), (321, 241)) },
            (321.0, 241.0),
        ),
        ("scale 1", 1.0, plain((321, 241), 1), (321.0, 241.0)),
        ("a viewport at scale 1", 1.0, fractional((482, 362), (321, 241)), (321.0, 241.0)),
        ("scale 2", 2.0, plain((642, 482), 2), (321.0, 241.0)),
        ("a viewport at scale 2", 2.0, fractional((642, 482), (321, 241)), (321.0, 241.0)),
    ] {
        let fixture = Fixture::new();
        assert_eq!(view_of(&fixture, scale, drawn), logical, "{what}");
    }
}

pub fn change_is_followed_without_a_commit() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_scale(1.5);
    let (_client, view) = client_that_drew(&fixture, fractional((482, 362), (321, 241)));
    assert_one_to_one(view, 1.5, (482, 362));
    fixture.compositor.set_output_scale(1.0);
    fixture.wait_for_toplevel("scaled", |t| (t.views[0].width, t.views[0].height) == (321.0, 241.0));
}

/// Waits for the surfaces of a client to be told that they entered (true) or left the output.
fn expect_presence(fixture: &Fixture, client: &Client, expected: &'static [bool]) {
    fixture.wait(&format!("enter and leave to be {expected:?}"), || client.log(|log| log.output_presence == expected));
}

pub fn popup_and_subsurface_enter_the_output() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    expect_presence(&fixture, &client, &[true]);
    client.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    expect_presence(&fixture, &client, &[true, true]);
    client.run(|state, qh| state.add_subsurface(qh, 10, 10, 20, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    expect_presence(&fixture, &client, &[true, true, true]);

    // Each is told once, however often it draws.
    client.run(|state, qh| {
        state.paint_subsurface(qh, 20, 20, RED);
        state.paint(qh, 200, 100, BLUE);
    });
    fixture.settle();
    expect_presence(&fixture, &client, &[true, true, true]);

    // Surfaces that are gone do no harm to those that are left.
    client.run(|state, _| {
        state.destroy_subsurface();
        state.close_popup();
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    fixture.compositor.set_output_scale(1.5);
    client.run(|state, _| state.destroy_toplevel_role());
    fixture.wait("the window to leave", || client.log(|log| log.output_presence.last() == Some(&false)));
    assert!(client.is_connected());
}

pub fn popup_without_its_role_leaves_the_output() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    expect_presence(&fixture, &client, &[true]);
    client.run(|state, qh| {
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        let popup = state.make_popup(qh, &xdg_surface, None);
        surface.commit();
        popup.destroy();
        xdg_surface.destroy();
        // Without a role it is not shown, and does not come back.
        surface.commit();
    });
    expect_presence(&fixture, &client, &[true, true, false]);
    fixture.settle();
    expect_presence(&fixture, &client, &[true, true, false]);
}

pub fn drag_icon_leaves_the_output() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    expect_presence(&fixture, &client, &[true]);
    drag_with_icon(&fixture, &client, &toplevel);
    expect_presence(&fixture, &client, &[true, true]);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    expect_presence(&fixture, &client, &[true, true, false]);
    // The surface is still there, but not an icon anymore.
    client.run(|state, _| state.remove_drag_icon(false));
    fixture.settle();
    expect_presence(&fixture, &client, &[true, true, false]);
}

/// SDL 2.30 frees its `wl_output` when it is told the geometry a second time, and crashes.
pub fn geometry_is_told_once() {
    let fixture = Fixture::new();
    let once = [(0, 0, WEnum::Value(Transform::Normal))];
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.set_output_size(800, 600);
    fixture.compositor.set_output_scale(2.0);
    fixture.compositor.set_output_size(640, 480);
    fixture.wait("the last size", || client.log(|log| log.output_sizes.last() == Some(&(1280, 960))));
    assert_eq!(client.log(|log| log.output_geometries.clone()), once);

    // Whoever comes later is told as well, and also once.
    let (later, _) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.set_output_scale(1.5);
    fixture.wait("the last size", || later.log(|log| log.output_sizes.last() == Some(&(960, 720))));
    assert_eq!(later.log(|log| log.output_geometries.clone()), once);
}

/// SDL 2 takes a window that enters before it has content for one that is full screen already.
pub fn window_enters_the_output_with_its_content() {
    let fixture = Fixture::new();
    let client = fixture.client();
    client.run(|state, qh| {
        state.show(qh, "one", 200, 100, RED);
        state.withhold_content();
    });
    fixture.wait("the first configure", || client.log(|log| !log.configures.is_empty()));
    // Neither a commit without content nor another scale brings it there.
    client.run(|state, _| state.surface().commit());
    fixture.compositor.set_output_scale(2.0);
    fixture.settle();
    expect_presence(&fixture, &client, &[]);

    client.run(|state, qh| state.paint(qh, 200, 100, RED));
    expect_presence(&fixture, &client, &[true]);

    // A window that hides itself and comes back has been there, and is not told again.
    client.run(|state, _| {
        state.withhold_content();
        state.surface().attach(None, 0, 0);
        state.surface().commit();
    });
    fixture.wait("the window to be hidden", || fixture.toplevel("one").is_none());
    let configured = client.log(|log| log.configures.len());
    client.run(|state, _| state.surface().commit());
    fixture.wait("another configure", || client.log(|log| log.configures.len() > configured));
    client.run(|state, qh| state.paint(qh, 200, 100, BLUE));
    fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    fixture.settle();
    expect_presence(&fixture, &client, &[true]);
}

pub fn window_enters_the_output_with_a_single_pixel_at_scale_2() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_scale(2.0);
    let client = fixture.client();
    client.run(|state, qh| {
        state.single_pixel = true;
        state.show(qh, "one", 200, 100, RED);
        state.withhold_content();
    });
    fixture.wait("the first configure", || client.log(|log| !log.configures.is_empty()));
    client.run(|state, _| state.surface().commit());
    fixture.settle();
    expect_presence(&fixture, &client, &[]);

    client.run(|state, qh| state.paint(qh, 200, 100, RED));
    fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    expect_presence(&fixture, &client, &[true]);
}
