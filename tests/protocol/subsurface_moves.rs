//! When subsurfaces move and go away. Their position is state of the parent, that they are
//! destroyed counts at once.

use wayland_client::protocol::{wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;

use crate::client::{Client, PointerEvent, State};
use crate::{Fixture, BLUE, RED};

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

/// A window that has set no window geometry is as large as all of its surfaces, also when one of
/// them is shown, changes or goes without a commit of the window.
pub fn window_follows_a_desynchronized_one() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let (surface, subsurface) = state.empty_subsurface(qh);
        subsurface.set_desync();
        subsurface.set_position(-30, -20);
        state.commit();
        sender.send((surface, subsurface)).unwrap();
    });
    // The client may need the compositor before it gets to this.
    fixture.settle();
    let (surface, subsurface) = receiver.recv().unwrap();
    let wait_for = |size: (f32, f32), expected: &[(f32, f32)]| {
        fixture.wait(&format!("a size of {size:?} and views at {expected:?}"), || {
            let toplevel = fixture.toplevel("one").unwrap();
            (toplevel.width, toplevel.height) == size && views(&fixture) == expected
        });
    };
    wait_for((200.0, 100.0), &[(0.0, 0.0)]);

    let shown = surface.clone();
    client.run(move |state, qh| paint(state, qh, &shown));
    wait_for((230.0, 120.0), &[(30.0, 20.0), (0.0, 0.0)]);

    let hidden = surface.clone();
    client.run(move |_, _| {
        hidden.attach(None, 0, 0);
        hidden.commit();
    });
    wait_for((200.0, 100.0), &[(0.0, 0.0)]);

    // What waited for the window is applied when the subsurface becomes desynchronized. The
    // position it is told meanwhile still waits.
    client.run(move |state, qh| {
        subsurface.set_sync();
        paint(state, qh, &surface);
        subsurface.set_position(-50, -40);
        subsurface.set_desync();
    });
    wait_for((230.0, 120.0), &[(30.0, 20.0), (0.0, 0.0)]);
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

/// What of a subsurface is destroyed. The rest is kept, and nothing is committed.
#[derive(Clone, Copy, Debug)]
enum Gone {
    Role,
    Surface,
}

impl Gone {
    fn destroy(self, client: &Client, (surface, subsurface): &(WlSurface, WlSubsurface)) {
        let (surface, subsurface) = (surface.clone(), subsurface.clone());
        client.run(move |_, _| match self {
            Gone::Role => subsurface.destroy(),
            Gone::Surface => surface.destroy(),
        });
    }
}

/// Puts a subsurface of 60x50 into the window, a popup or another subsurface, and commits that.
fn add_subsurface(
    fixture: &Fixture,
    client: &Client,
    position: (i32, i32),
    parent: impl FnOnce(&State) -> WlSurface + Send + 'static,
) -> (WlSurface, WlSubsurface) {
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let parent = parent(state);
        let (surface, subsurface) = state.subsurface_in(qh, &parent, position);
        state.paint_on(qh, &surface, (60, 50), |_, _| BLUE);
        parent.commit();
        sender.send((surface, subsurface)).unwrap();
    });
    // The client may need the compositor before it gets to this.
    fixture.settle();
    receiver.recv().unwrap()
}

/// Waits until the UI is told this size, this input area and views at these positions.
fn wait_for_window(fixture: &Fixture, size: (f32, f32), input: (f32, f32, f32, f32), expected: &[(f32, f32)]) {
    fixture.wait(&format!("a size of {size:?}, input in {input:?} and views at {expected:?}"), || {
        let t = fixture.toplevel("one").unwrap();
        (t.width, t.height) == size
            && (t.input_x, t.input_y, t.input_width, t.input_height) == input
            && views(fixture) == expected
    });
}

/// Without a window geometry, the window is as large as its surfaces: it shrinks when one that
/// reaches outside goes, and what is left moves back when that was at the left or top.
fn window_shrinks_without(gone: Gone) {
    for (position, size, before) in [
        ((180, 80), (240.0, 130.0), [(0.0, 0.0), (180.0, 80.0)]),
        ((-30, -20), (230.0, 120.0), [(30.0, 20.0), (0.0, 0.0)]),
    ] {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let subsurface = add_subsurface(&fixture, &client, position, |state| state.surface().clone());
        wait_for_window(&fixture, size, (0.0, 0.0, size.0, size.1), &before);

        gone.destroy(&client, &subsurface);
        wait_for_window(&fixture, (200.0, 100.0), (0.0, 0.0, 200.0, 100.0), &[(0.0, 0.0)]);
    }
}

pub fn window_shrinks_without_a_role() {
    window_shrinks_without(Gone::Role);
}

pub fn window_shrinks_without_a_surface() {
    window_shrinks_without(Gone::Surface);
}

/// Only the inner one reaches outside, and it goes with the one it is in.
pub fn window_shrinks_without_nested_ones() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let outer = add_subsurface(&fixture, &client, (10, 10), |state| state.surface().clone());
        let parent = outer.0.clone();
        let _inner = add_subsurface(&fixture, &client, (-40, -30), move |_| parent);
        client.run(|state, _| state.commit());
        let before = [(30.0, 20.0), (40.0, 30.0), (0.0, 0.0)];
        wait_for_window(&fixture, (230.0, 120.0), (0.0, 0.0, 230.0, 120.0), &before);

        gone.destroy(&client, &outer);
        wait_for_window(&fixture, (200.0, 100.0), (0.0, 0.0, 200.0, 100.0), &[(0.0, 0.0)]);
    }
}

/// Where a popup begins is worked out whenever it is needed, not kept like the size of a window.
pub fn popup_moves_back_without_one() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        client.run(|state, qh| state.open_popup(qh, 170, 70, 80, 60, BLUE));
        let all = (0.0, 0.0, 250.0, 130.0);
        wait_for_window(&fixture, (200.0, 100.0), all, &[(0.0, 0.0), (170.0, 70.0)]);
        let subsurface = add_subsurface(&fixture, &client, (-30, -20), |state| state.popup_surface().clone());
        let before = [(0.0, 0.0), (200.0, 90.0), (170.0, 70.0)];
        wait_for_window(&fixture, (200.0, 100.0), (0.0, 0.0, 280.0, 150.0), &before);

        gone.destroy(&client, &subsurface);
        wait_for_window(&fixture, (200.0, 100.0), all, &[(0.0, 0.0), (170.0, 70.0)]);
    }
}

/// The client has made its window smaller by itself, so it is not asked for the size from before
/// when another window is activated.
pub fn smaller_window_is_asked_for() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (_other, two) = fixture.client_with_window("two", 50, 50, BLUE);
        let (client, one) = fixture.client_with_window("one", 200, 100, RED);
        fixture.compositor.activate(one.id);
        let subsurface = add_subsurface(&fixture, &client, (180, 80), |state| state.surface().clone());
        fixture.wait_for_toplevel("one", |t| t.width == 240.0);
        client.run(|state, _| state.follow_size = false);
        fixture.settle();
        let asked = || client.log(|log| log.configures.last().map(|(width, height, _)| (*width, *height)).unwrap());
        fixture.compositor.resize(one.id, 250.0, 140.0);
        fixture.wait("the configure", || asked() == (250, 140));
        // The answer: it stays as large as it is.
        client.run(|state, _| state.commit());
        fixture.settle();

        gone.destroy(&client, &subsurface);
        fixture.settle();
        client.run(|state, _| state.commit());
        fixture.settle();
        fixture.compositor.activate(two.id);
        fixture.wait("the size it has now", || asked() == (200, 100));
    }
}

/// The pointer rests on the window, which begins somewhere else once the subsurface is gone.
pub fn pointer_follows_the_smaller_window() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (client, one) = fixture.client_with_window("one", 200, 100, RED);
        let subsurface = add_subsurface(&fixture, &client, (-30, -20), |state| state.surface().clone());
        fixture.wait_for_toplevel("one", |t| t.width == 230.0);
        fixture.compositor.pointer_motion(one.id, 100.0, 90.0);
        fixture.wait("the pointer", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Enter(70.0, 70.0))));

        gone.destroy(&client, &subsurface);
        fixture.wait("the new position", || {
            client.log(|log| log.pointer.last() == Some(&PointerEvent::Motion(100.0, 90.0)))
        });
    }
}
