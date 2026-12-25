//! Borders that are subsurfaces around the window, outside of its window geometry, which is where
//! clients that decorate themselves have the edges to resize their windows by (foot, libdecor).

use std::cell::RefCell;
use std::sync::mpsc::channel;

use wayland_client::protocol::{wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent, State};
use crate::{Fixture, Toplevel, BTN_LEFT, RED, STATE_RESIZING};

/// The area of the window without any border.
const WINDOW: (f32, f32, f32, f32) = (0.0, 0.0, 200.0, 100.0);

/// A window of 200 by 100 that says so, which keeps its subsurfaces out of its geometry.
fn window(fixture: &Fixture) -> (Client, Toplevel) {
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, _| state.set_window_geometry(0, 0, 200, 100));
    (client, toplevel)
}

/// A rectangle as position and size.
type Rect = [i32; 4];

/// A synchronized subsurface of the window or of another one, which shows a few pixels stretched
/// to the size. It and its place show with the next commit of its parent, which this does too.
/// `region` is the input region, if it gets one, as rectangles that are added.
fn border(
    fixture: &Fixture,
    client: &Client,
    parent: Option<&WlSurface>,
    place: Rect,
    region: Option<&'static [Rect]>,
) -> (WlSurface, WlSubsurface) {
    let parent = parent.cloned();
    let (sender, receiver) = channel();
    client.run(move |state, qh| {
        let parent = parent.unwrap_or_else(|| state.surface().clone());
        let surface = state.compositor().create_surface(qh, ());
        let subsurface = state.bind_again::<WlSubcompositor>(qh, 1).get_subsurface(&surface, &parent, qh, ());
        let [x, y, width, height] = place;
        subsurface.set_position(x, y);
        state.bind_again::<WpViewporter>(qh, 1).get_viewport(&surface, qh, ()).set_destination(width, height);
        surface.attach(Some(&state.small_buffer(qh, &state.pool(qh))), 0, 0);
        set_region(state, qh, &surface, region);
        surface.commit();
        parent.commit();
        // A nested one waits for the window as well.
        state.commit();
        sender.send((surface, subsurface)).unwrap();
    });
    // The client needs the event loop of the compositor to get to the command.
    let made = RefCell::new(None);
    fixture.wait("the border", || {
        let mut made = made.borrow_mut();
        *made = made.take().or_else(|| receiver.try_recv().ok());
        made.is_some()
    });
    made.into_inner().unwrap()
}

/// Gives a surface the input region made of these rectangles, or none, with its next commit.
fn set_region(state: &State, qh: &QueueHandle<State>, surface: &WlSurface, region: Option<&[Rect]>) {
    let region = region.map(|rects| {
        let region = state.compositor().create_region(qh, ());
        for &[x, y, width, height] in rects {
            region.add(x, y, width, height);
        }
        region
    });
    surface.set_input_region(region.as_ref());
    if let Some(region) = region {
        region.destroy();
    }
}

/// Changes the input region of a border and commits it and the window.
fn change_region(client: &Client, surface: &WlSurface, region: Option<&'static [Rect]>) {
    let surface = surface.clone();
    client.run(move |state, qh| {
        set_region(state, qh, &surface, region);
        surface.commit();
        state.commit();
    });
}

fn input_area(toplevel: &Toplevel) -> (f32, f32, f32, f32) {
    (toplevel.input_x, toplevel.input_y, toplevel.input_width, toplevel.input_height)
}

fn wait_for_input_area(fixture: &Fixture, expected: (f32, f32, f32, f32)) {
    fixture.wait(&format!("the input area {expected:?}"), || {
        fixture.toplevel("one").is_some_and(|t| input_area(&t) == expected)
    });
}

pub fn without_a_region() {
    let fixture = Fixture::new();
    let (client, _) = window(&fixture);
    border(&fixture, &client, None, [-10, 0, 10, 100], None);
    wait_for_input_area(&fixture, (-10.0, 0.0, 210.0, 100.0));
    border(&fixture, &client, None, [-10, -20, 220, 20], None);
    border(&fixture, &client, None, [200, 0, 5, 100], None);
    border(&fixture, &client, None, [0, 100, 200, 8], None);
    wait_for_input_area(&fixture, (-10.0, -20.0, 220.0, 128.0));
    // The window itself is as before.
    let toplevel = fixture.toplevel("one").unwrap();
    assert_eq!((toplevel.width, toplevel.height), (200.0, 100.0));
}

pub fn with_a_region() {
    let fixture = Fixture::new();
    let (client, _) = window(&fixture);
    // Only a part of the border takes input, and that is cut down to its surface.
    let (surface, _) = border(&fixture, &client, None, [-20, 0, 20, 100], Some(&[[10, 0, 10, 100]]));
    wait_for_input_area(&fixture, (-10.0, 0.0, 210.0, 100.0));
    change_region(&client, &surface, Some(&[[i32::MIN, 0, i32::MAX, i32::MAX], [0, 0, i32::MAX, 100]]));
    wait_for_input_area(&fixture, (-20.0, 0.0, 220.0, 100.0));
    change_region(&client, &surface, Some(&[[15, -50, 100, 500], [20, 0, 50, 50], [5, 5, 0, 0]]));
    wait_for_input_area(&fixture, (-5.0, 0.0, 205.0, 100.0));
    change_region(&client, &surface, None);
    wait_for_input_area(&fixture, (-20.0, 0.0, 220.0, 100.0));
    assert!(client.is_connected());
}

/// Shadows are made like that: they are larger than the window and take nothing.
pub fn with_an_empty_region() {
    let fixture = Fixture::new();
    let (client, _) = window(&fixture);
    let (shadow, _) = border(&fixture, &client, None, [-30, -30, 260, 160], Some(&[]));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    assert_eq!(input_area(&fixture.toplevel("one").unwrap()), WINDOW);

    change_region(&client, &shadow, None);
    wait_for_input_area(&fixture, (-30.0, -30.0, 260.0, 160.0));
    change_region(&client, &shadow, Some(&[]));
    wait_for_input_area(&fixture, WINDOW);
}

/// A subsurface can be anywhere. The area ends at the largest size there is, 65535.
pub fn far_away() {
    let fixture = Fixture::new();
    let (client, _) = window(&fixture);
    border(&fixture, &client, None, [i32::MAX, i32::MAX, 10, 10], None);
    border(&fixture, &client, None, [-1_000_000, -1_000_000, 10, 10], None);
    let (outer, _) = border(&fixture, &client, None, [i32::MAX, 0, 10, 10], None);
    border(&fixture, &client, Some(&outer), [i32::MAX, 0, 10, 10], None);
    fixture.wait_for_toplevel("one", |t| t.views.len() == 5);
    // The one up and to the left is brought to -65535 and counts from there. The others begin
    // where the area ends, or beyond.
    assert_eq!(input_area(&fixture.toplevel("one").unwrap()), (-65535.0, -65535.0, 65735.0, 65635.0));

    border(&fixture, &client, None, [65530, 0, 10, 10], None);
    wait_for_input_area(&fixture, (-65535.0, -65535.0, 131070.0, 65635.0));
    assert!(client.is_connected());
}

pub fn nested() {
    let fixture = Fixture::new();
    let (client, _) = window(&fixture);
    // The outer one takes nothing itself, which says nothing about what is in it.
    let (outer, _) = border(&fixture, &client, None, [-10, 0, 10, 100], Some(&[]));
    border(&fixture, &client, Some(&outer), [-10, -5, 10, 10], None);
    wait_for_input_area(&fixture, (-20.0, -5.0, 220.0, 105.0));
}

pub fn moved_and_removed() {
    let fixture = Fixture::new();
    let (client, _) = window(&fixture);
    let (surface, subsurface) = border(&fixture, &client, None, [-10, 0, 10, 100], None);
    wait_for_input_area(&fixture, (-10.0, 0.0, 210.0, 100.0));

    // The position is state of the parent.
    let moved = subsurface.clone();
    client.run(move |state, _| {
        moved.set_position(200, 0);
        state.commit();
    });
    wait_for_input_area(&fixture, (0.0, 0.0, 210.0, 100.0));

    // Without content there is nothing to take the pointer.
    let unmapped = surface.clone();
    client.run(move |state, _| {
        unmapped.attach(None, 0, 0);
        unmapped.commit();
        state.commit();
    });
    wait_for_input_area(&fixture, WINDOW);

    let (_, second) = border(&fixture, &client, None, [0, -10, 200, 10], None);
    wait_for_input_area(&fixture, (0.0, -10.0, 200.0, 110.0));
    client.run(move |_, _| second.destroy());
    wait_for_input_area(&fixture, WINDOW);

    let (third, _) = border(&fixture, &client, None, [0, 100, 200, 10], None);
    wait_for_input_area(&fixture, (0.0, 0.0, 200.0, 110.0));
    client.run(move |_, _| third.destroy());
    wait_for_input_area(&fixture, WINDOW);
}

pub fn press_resizes_the_window() {
    let fixture = Fixture::new();
    let (client, toplevel) = window(&fixture);
    let compositor = &fixture.compositor;
    border(&fixture, &client, None, [-10, 0, 10, 100], None);
    wait_for_input_area(&fixture, (-10.0, 0.0, 210.0, 100.0));

    compositor.pointer_motion(toplevel.id, -4.0, 30.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    // The position is in the border, whose left edge is 10 left of the window.
    assert_eq!(
        client.log(|log| log.pointer.clone()),
        [PointerEvent::Enter(6.0, 30.0), PointerEvent::Button(BTN_LEFT, true)]
    );

    client.run(|state, _| state.start_resize(ResizeEdge::Left));
    let resizing = fixture.wait_for_toplevel("one", |t| t.resizing);
    assert_eq!(resizing.resize_edges, 4);
    compositor.resize_drag(toplevel.id, -30.0, 0.0);
    fixture.wait("the new size", || {
        client
            .log(|log| log.configures.last().is_some_and(|c| (c.0, c.1) == (230, 100) && c.2.contains(&STATE_RESIZING)))
    });
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.resizing);
}
