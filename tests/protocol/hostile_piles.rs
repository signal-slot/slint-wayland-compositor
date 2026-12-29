//! Clients that have the compositor copy a lot with small requests, keep objects whose surface is
//! gone, or leave a lot behind when they go. The limits are in `src/limits.rs`.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_data_device_manager::WlDataDeviceManager, wl_surface::WlSurface};
use wayland_client::{Connection, QueueHandle};

use super::client::State;
use super::hostile_devices::ALLOCATED;
use super::hostile_limits::{flush, wait_until_handled};
use super::hostile_requests::Scene;
use super::{run_event_loop_for, Fixture, BLUE, RED};

/// How many rectangles and positions can be copied (`MAX_KEPT`), and those of a region.
const MAX_KEPT: usize = 1 << 20;
const MAX_REGION_RECTANGLES: usize = 4096;
/// Those that are pending, those of the last commit, and those that `src/uncommitted.rs` keeps.
const COPIES_PER_SURFACE: usize = 3;
/// How many surfaces can have a region of the largest size.
const SURFACES: usize = MAX_KEPT / MAX_REGION_RECTANGLES / COPIES_PER_SURFACE;
/// Toplevels and popups. The window is one of them.
const MAX_ROLES: usize = 4096;

/// Does something this often. The compositor answers some requests, so what it says is read now
/// and then, or the connection would be full.
fn repeat(connection: &Connection, times: usize, mut what: impl FnMut()) {
    for i in 0..times {
        what();
        if i % 50 == 49 {
            wait_until_handled(connection);
        }
    }
}

/// Commits surfaces with a region of the largest size. `is_gone` has only their roles stay.
fn commit_with_regions(scene: &Scene, surfaces: usize, is_gone: bool) {
    scene.send(move |state, qh, connection| {
        let region = state.compositor().create_region(qh, ());
        for i in 0..MAX_REGION_RECTANGLES as i32 {
            region.add(0, i, 10, 1);
            flush(connection);
        }
        for _ in 0..surfaces {
            let (surface, _) = state.empty_subsurface(qh);
            surface.set_input_region(Some(&region));
            surface.commit();
            if is_gone {
                surface.destroy();
            }
        }
    });
}

fn regions(is_gone: bool) {
    let scene = Scene::new();
    commit_with_regions(&scene, SURFACES, is_gone);
    scene.expect_not_disturbed();

    let scene = Scene::new();
    commit_with_regions(&scene, SURFACES, is_gone);
    scene.send_too_much(|state, qh, connection| {
        let region = state.compositor().create_region(qh, ());
        for i in 0..MAX_REGION_RECTANGLES as i32 {
            region.add(0, i, 10, 1);
            flush(connection);
        }
        let surface = state.compositor().create_surface(qh, ());
        surface.set_input_region(Some(&region));
        surface.commit();
    });
    scene.expect_no_memory("wl_surface");
}

pub fn copies_of_regions() {
    regions(false);
}

pub fn copies_of_regions_of_surfaces_that_are_gone() {
    regions(true);
}

/// Every commit that waits has the position of every subsurface.
pub fn copies_of_positions() {
    const CHILDREN: usize = 1000;
    fn parent(state: &State, qh: &QueueHandle<State>) -> WlSurface {
        let (parent, _) = state.empty_subsurface(qh);
        for _ in 0..CHILDREN {
            state.make_subsurface(qh, &state.compositor().create_surface(qh, ()), &parent);
        }
        parent
    }
    let scene = Scene::new();
    scene.send(|state, qh, connection| {
        let parent = parent(state, qh);
        // They are given back when they are applied.
        for _ in 0..2 {
            repeat(connection, MAX_KEPT / CHILDREN, || parent.commit());
            state.commit();
        }
    });
    scene.expect_not_disturbed();

    let scene = Scene::new();
    scene.send_too_much(|state, qh, connection| {
        let parent = parent(state, qh);
        repeat(connection, MAX_KEPT / CHILDREN, || parent.commit());
        assert!(connection.backend().last_error().is_none());
        parent.commit();
    });
    scene.expect_no_memory("wl_surface");
}

/// Surfaces that are gone altogether, and regions that others took the place of.
pub fn copies_that_are_gone_do_not_count() {
    let scene = Scene::new();
    scene.send(|state, qh, connection| {
        let region = state.compositor().create_region(qh, ());
        for i in 0..MAX_REGION_RECTANGLES as i32 {
            region.add(0, i, 10, 1);
            flush(connection);
        }
        // They only go at the end of the turn, so not all in one.
        repeat(connection, 3 * SURFACES, || {
            let surface = state.compositor().create_surface(qh, ());
            surface.set_input_region(Some(&region));
            surface.commit();
            surface.destroy();
        });
        let surface = state.compositor().create_surface(qh, ());
        for _ in 0..3 * SURFACES {
            surface.set_input_region(Some(&region));
            surface.commit();
        }
    });
    scene.expect_not_disturbed();
}

pub fn toplevels_on_one_surface() {
    let scene = Scene::new();
    let make = |state: &State, qh: &QueueHandle<State>, surface: &WlSurface| {
        drop(state.xdg_surface_of(qh, surface).get_toplevel(qh, ()));
    };
    scene.send_too_much(move |state, qh, connection| {
        let surface = state.compositor().create_surface(qh, ());
        repeat(connection, MAX_ROLES - 1, || make(state, qh, &surface));
        assert!(connection.backend().last_error().is_none());
        make(state, qh, &surface);
    });
    scene.expect_no_memory("xdg_surface");
}

pub fn popups_without_a_surface() {
    let scene = Scene::new();
    scene.send_too_much(|state, qh, connection| {
        let make = |is_last: bool| {
            let surface = state.compositor().create_surface(qh, ());
            state.make_popup(qh, &state.xdg_surface_of(qh, &surface), None);
            if !is_last {
                surface.destroy();
            }
        };
        repeat(connection, MAX_ROLES - 1, || make(false));
        assert!(connection.backend().last_error().is_none());
        make(true);
    });
    scene.expect_no_memory("xdg_surface");
}

/// Toplevels and popups that were destroyed, with their surface or before it.
pub fn roles_that_are_gone_do_not_count() {
    let scene = Scene::new();
    scene.send(|state, qh, connection| {
        let surface = state.compositor().create_surface(qh, ());
        repeat(connection, MAX_ROLES, || {
            let xdg_surface = state.xdg_surface_of(qh, &surface);
            xdg_surface.get_toplevel(qh, ()).destroy();
            xdg_surface.destroy();
        });
        repeat(connection, MAX_ROLES, || {
            let surface = state.compositor().create_surface(qh, ());
            let xdg_surface = state.xdg_surface_of(qh, &surface);
            let popup = state.make_popup(qh, &xdg_surface, None);
            surface.destroy();
            popup.destroy();
            xdg_surface.destroy();
        });
    });
    scene.expect_not_disturbed();
}

/// Makes objects of one kind, this often.
type Make = fn(&State, &QueueHandle<State>, &Connection, usize);

/// What is noted about the objects of a client does not take memory for good.
pub fn maps_after_a_client_that_left() {
    const OBJECTS: usize = 100_000;
    let kinds: [(&str, Make); 3] = [
        ("regions", |state, qh, connection, times| {
            repeat(connection, times, || state.compositor().create_region(qh, ()).add(0, 0, 1, 1));
        }),
        ("sources", |state, qh, connection, times| {
            let manager: WlDataDeviceManager = state.bind_again(qh, 3);
            repeat(connection, times, || manager.create_data_source(qh, ()).offer("text/plain".into()));
        }),
        ("buffers", |state, qh, connection, times| {
            let pool = state.pool(qh);
            repeat(connection, times, || drop(state.small_buffer(qh, &pool)));
        }),
    ];
    let fixture = Fixture::new();
    let (_other, _) = fixture.client_with_window("other", 50, 50, BLUE);
    let visit = |make: Make, times: usize| {
        let (visitor, _) = fixture.client_with_window("visitor", 50, 50, RED);
        let connection = visitor.connection.clone();
        visitor.run(move |state, qh| {
            make(state, qh, &connection, times);
            state.set_title("made");
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        while fixture.toplevel("made").is_none() {
            assert!(Instant::now() < deadline);
            run_event_loop_for(Duration::from_millis(5));
        }
        drop(visitor);
        fixture.wait("the visitor to leave", || fixture.toplevel("made").is_none());
    };
    for (kind, make) in kinds {
        (0..3).for_each(|_| visit(make, 1));
        let before = ALLOCATED.load(Ordering::Relaxed);
        visit(make, OBJECTS);
        // Buffers that are gone are let go of when another client comes.
        visit(make, 1);
        // The thread of the visitor may still be about to end.
        let what = format!("the memory of the {kind} to be freed");
        fixture.wait(&what, || ALLOCATED.load(Ordering::Relaxed) < before + 10 * OBJECTS);
    }
}
