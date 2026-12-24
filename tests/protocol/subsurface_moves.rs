//! When subsurfaces move and go away. Their position is state of the parent, that they are
//! destroyed counts at once.

use wayland_client::protocol::{wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;

use crate::client::{Client, State};
use crate::{Fixture, RED};

/// Shows a few pixels in a surface.
fn paint(state: &State, qh: &QueueHandle<State>, surface: &WlSurface) {
    surface.attach(Some(&state.small_buffer(qh, &state.pool(qh))), 0, 0);
    surface.commit();
}

/// A window with a subsurface at (10, 10).
fn window_with_subsurface(fixture: &Fixture, desync: bool) -> (Client, WlSurface, WlSubsurface) {
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let (surface, subsurface) = state.empty_subsurface(qh);
        if desync {
            subsurface.set_desync();
        }
        subsurface.set_position(10, 10);
        paint(state, qh, &surface);
        state.commit();
        sender.send((surface, subsurface)).unwrap();
    });
    wait_for_views(fixture, &[(0.0, 0.0), (10.0, 10.0)]);
    let (surface, subsurface) = receiver.recv().unwrap();
    (client, surface, subsurface)
}

fn views(fixture: &Fixture) -> Vec<(f32, f32)> {
    fixture.toplevel("one").map(|t| t.views.iter().map(|view| (view.x, view.y)).collect()).unwrap_or_default()
}

fn wait_for_views(fixture: &Fixture, expected: &[(f32, f32)]) {
    fixture.wait(&format!("views at {expected:?}"), || views(fixture) == expected);
}

pub fn desynchronized_with_a_commit_of_the_parent() {
    let fixture = Fixture::new();
    let (client, _, subsurface) = window_with_subsurface(&fixture, true);

    client.run(move |_, _| subsurface.set_position(30, 20));
    fixture.settle();
    assert_eq!(views(&fixture), [(0.0, 0.0), (10.0, 10.0)], "moved before the parent committed");

    client.run(|state, _| state.commit());
    wait_for_views(&fixture, &[(0.0, 0.0), (30.0, 20.0)]);
}

/// The parent does not have to be the window.
pub fn desynchronized_with_a_commit_of_an_outer_subsurface() {
    let fixture = Fixture::new();
    let (client, outer, _) = window_with_subsurface(&fixture, true);

    let parent = outer.clone();
    client.run(move |state, qh| {
        let surface = state.compositor().create_surface(qh, ());
        let subsurface = state.bind_again::<WlSubcompositor>(qh, 1).get_subsurface(&surface, &parent, qh, ());
        subsurface.set_desync();
        paint(state, qh, &surface);
        subsurface.set_position(5, 5);
        parent.commit();
    });
    wait_for_views(&fixture, &[(0.0, 0.0), (10.0, 10.0), (15.0, 15.0)]);
}

pub fn synchronized_only_with_a_commit_of_the_parent() {
    let fixture = Fixture::new();
    let (client, surface, subsurface) = window_with_subsurface(&fixture, false);

    client.run(move |_, _| {
        subsurface.set_position(30, 20);
        surface.commit();
    });
    fixture.settle();
    assert_eq!(views(&fixture), [(0.0, 0.0), (10.0, 10.0)], "moved before the parent committed");

    client.run(|state, _| state.commit());
    wait_for_views(&fixture, &[(0.0, 0.0), (30.0, 20.0)]);
}

/// In a synchronized subsurface, one that is set to be desynchronized is synchronized as well:
/// the commit of its parent waits for that of the window, and so does its position.
pub fn nested_in_a_synchronized_one_only_with_the_window() {
    let fixture = Fixture::new();
    let (client, outer, _) = window_with_subsurface(&fixture, false);

    let (sender, receiver) = std::sync::mpsc::channel();
    let parent = outer.clone();
    client.run(move |state, qh| {
        let surface = state.compositor().create_surface(qh, ());
        let subsurface = state.bind_again::<WlSubcompositor>(qh, 1).get_subsurface(&surface, &parent, qh, ());
        subsurface.set_desync();
        paint(state, qh, &surface);
        parent.commit();
        state.commit();
        sender.send(subsurface).unwrap();
    });
    wait_for_views(&fixture, &[(0.0, 0.0), (10.0, 10.0), (10.0, 10.0)]);

    let subsurface = receiver.recv().unwrap();
    client.run(move |_, _| {
        subsurface.set_position(5, 5);
        outer.commit();
    });
    fixture.settle();
    assert_eq!(views(&fixture), [(0.0, 0.0), (10.0, 10.0), (10.0, 10.0)], "moved before the window committed");

    client.run(|state, _| state.commit());
    wait_for_views(&fixture, &[(0.0, 0.0), (10.0, 10.0), (15.0, 15.0)]);
}

/// The surface stays, only its role as a subsurface goes, and nothing is committed.
pub fn destroyed_leaves_at_once() {
    for desync in [true, false] {
        let fixture = Fixture::new();
        let (client, _surface, subsurface) = window_with_subsurface(&fixture, desync);
        client.run(move |_, _| subsurface.destroy());
        wait_for_views(&fixture, &[(0.0, 0.0)]);
    }
}
