//! What broken code in the modules that check and count the requests of clients got past the other
//! tests: `src/requests.rs`, `src/limits.rs` and those next to them.

use std::sync::atomic::Ordering;

use wayland_client::protocol::{wl_output::WlOutput, wl_seat::WlSeat};
use wayland_client::QueueHandle;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};

use super::client::State;
use super::hostile_devices::ALLOCATED;
use super::hostile_limits::{flush, wait_until_handled};
use super::hostile_requests::Scene;
use super::BLUE;

/// How many objects a client makes at a time.
const AT_ONCE: usize = 1000;

/// Does the same again and again, 50 times after a few to find its level. What each object of
/// that leaves behind has to be less than 16 bytes on average.
fn leaves_nothing_behind(scene: &Scene, round: impl Fn()) {
    const OBJECTS: usize = 50 * AT_ONCE;
    let run = |rounds| {
        (0..rounds).for_each(|_| round());
        scene.fixture.settle();
        ALLOCATED.load(Ordering::Relaxed)
    };
    let before = run(5);
    let kept = run(OBJECTS / AT_ONCE).saturating_sub(before);
    assert!(kept < 16 * OBJECTS, "{kept} bytes kept for {OBJECTS} objects");
    scene.expect_bystander_is_served();
}

/// A video player asks for one with every frame, for as long as it runs.
pub fn answered_frame_callbacks_are_forgotten() {
    let scene = Scene::new();
    leaves_nothing_behind(&scene, || {
        let before = scene.hostile.log(|log| log.frames);
        scene.send(|state, qh, _| {
            for _ in 0..AT_ONCE {
                state.surface().frame(qh, ());
            }
            state.surface().commit();
        });
        scene.fixture.wait("the callbacks", || scene.hostile.log(|log| log.frames) >= before + AT_ONCE as u32);
    });
}

/// Toolkits make regions whenever a window changes its size.
pub fn destroyed_regions_are_forgotten() {
    let scene = Scene::new();
    leaves_nothing_behind(&scene, || {
        scene.send(|state, qh, _| {
            for _ in 0..AT_ONCE {
                let region = state.compositor().create_region(qh, ());
                region.add(0, 0, 1, 1);
                region.destroy();
            }
        });
    });
}

/// Some programs make a new buffer for every frame.
pub fn destroyed_buffers_are_forgotten() {
    let scene = Scene::new();
    leaves_nothing_behind(&scene, || {
        scene.send(|state, qh, connection| {
            let pool = state.pool(qh);
            for _ in 0..AT_ONCE {
                state.small_buffer(qh, &pool).destroy();
                flush(connection);
            }
            pool.destroy();
        });
    });
}

/// smithay has lists of these, which it goes through whenever one is to be told something.
pub fn destroyed_objects_of_seats_and_outputs_are_forgotten() {
    let of_a_seat = |state: &State, qh: &QueueHandle<State>| {
        state.seat().get_pointer(qh, ()).release();
        state.seat().get_touch(qh, ()).release();
    };
    let globals = |state: &State, qh: &QueueHandle<State>| {
        state.bind_again::<WlSeat>(qh, 5).release();
        state.bind_again::<WlOutput>(qh, 3).release();
    };
    for make_two in [of_a_seat as fn(&State, &QueueHandle<State>), globals] {
        let scene = Scene::new();
        leaves_nothing_behind(&scene, || {
            scene.send(move |state, qh, connection| {
                for _ in 0..AT_ONCE / 50 {
                    (0..25).for_each(|_| make_two(state, qh));
                    // Reads what these are told, or the connection would be full.
                    wait_until_handled(connection);
                }
            });
        });
    }
}

/// Of a rectangle that is partly within the limits, that part is what a popup is placed by, and of
/// one that is beyond them a pixel is left, as smithay takes an empty one for an error.
pub fn anchor_rectangle_is_cut_down_to_what_is_within_the_limits() {
    let limit = slint_wayland_compositor::MAX_SIZE;
    for (position, length, end) in [(100, i32::MAX, limit), (i32::MIN, 10, 1 - limit)] {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| {
            let positioner = state.positioner(qh);
            positioner.set_size(20, 10);
            positioner.set_anchor_rect(position, position, length, length);
            positioner.set_anchor(Anchor::BottomRight);
            positioner.set_gravity(Gravity::BottomRight);
            state.open_popup_at(qh, &positioner, 20, 10, BLUE);
        });
        let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 2);
        assert_eq!((toplevel.views[1].x, toplevel.views[1].y), (end as f32, end as f32));
        scene.expect_bystander_is_served();
    }
}

/// Nothing forbids it, and it says no more than that the parent has no size yet.
pub fn a_parent_size_of_zero_is_no_error() {
    let scene = Scene::new();
    scene.hostile.run(|state, qh| {
        let positioner = state.positioner(qh);
        positioner.set_size(20, 10);
        positioner.set_anchor_rect(0, 0, 10, 10);
        positioner.set_parent_size(0, 0);
        state.open_popup_at(qh, &positioner, 20, 10, BLUE);
    });
    scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 2);
}

pub fn an_offset_to_the_left_and_up_moves_a_popup() {
    let scene = Scene::new();
    scene.hostile.run(|state, qh| {
        let positioner = state.positioner(qh);
        positioner.set_size(20, 10);
        positioner.set_anchor_rect(50, 40, 10, 10);
        positioner.set_anchor(Anchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_offset(-7, -5);
        state.open_popup_at(qh, &positioner, 20, 10, BLUE);
    });
    let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 2);
    assert_eq!((toplevel.views[1].x, toplevel.views[1].y), (43.0, 35.0));
}
