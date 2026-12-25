//! Opaque regions of so many rectangles that smithay would take seconds for each commit.
//! What a proper region does is in `opaque.rs`.

use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_region::WlRegion, wl_shm::Format};
use wayland_client::QueueHandle;

use super::client::{self, Damage};
use super::hostile_requests::Scene;
use super::{assert_shows, DamagedWindow, Fixture, RED};

/// As many as a region can have, see `src/limits.rs`.
const MAX_REGION_RECTANGLES: i32 = 4096;

/// How far lines reach that cross each other.
const LENGTH: i32 = 8192;

/// Gives the window an opaque region for the next commit.
fn set_region(state: &client::State, qh: &QueueHandle<client::State>, describe: impl FnOnce(&WlRegion)) {
    let region = state.compositor().create_region(qh, ());
    describe(&region);
    state.surface().set_opaque_region(Some(&region));
    region.destroy();
}

pub fn region_does_not_block_other_clients() {
    let half = MAX_REGION_RECTANGLES / 2;
    let added = move |region: &WlRegion| {
        (0..half).for_each(|i| region.add(0, 2 * i, LENGTH, 1));
        (0..half).for_each(|i| region.add(2 * i, 0, 1, LENGTH));
    };
    let subtracted = move |region: &WlRegion| {
        region.add(0, 0, LENGTH, LENGTH);
        (0..half).for_each(|i| region.subtract(0, 2 * i, LENGTH, 1));
        (0..half - 1).for_each(|i| region.subtract(2 * i, 0, 1, LENGTH));
    };
    for describe in [Box::new(added) as Box<dyn Fn(&WlRegion) + Send>, Box::new(subtracted)] {
        let scene = Scene::new();
        let start = Instant::now();
        scene.hostile.run(move |state, qh| {
            // The buffer is small, what counts is the size of the surface.
            state.window_viewport(qh).set_destination(LENGTH, LENGTH);
            set_region(state, qh, describe);
            for _ in 0..5 {
                state.paint_pixels(qh, (1, 1), Format::Argb8888, |_, _| 0, &[Damage::Buffer(0, 0, 1, 1)]);
            }
        });
        scene.expect_bystander_is_served();
        scene.fixture.wait_for_toplevel("hostile", |t| t.width == LENGTH as f32);
        // One such commit took more than this in a release build.
        assert!(start.elapsed() < Duration::from_secs(4), "it took {:?}", start.elapsed());
    }
}

pub fn region_keeps_what_was_subtracted() {
    let window = DamagedWindow::new();
    const CLEAR: u32 = 0x00102030;
    const SOLID: u32 = 0xff102030;
    // The same with and without the last rectangle.
    for (subtract, color) in [(false, SOLID), (true, CLEAR)] {
        let before = window.fixture.toplevel("one").expect("the window").views[0].image.clone();
        window.client.run(move |state, qh| {
            set_region(state, qh, |region| {
                (1..MAX_REGION_RECTANGLES).for_each(|_| region.add(0, 0, 100, 60));
                if subtract {
                    region.subtract(50, 30, 1, 1);
                }
            });
            state.paint_pixels(
                qh,
                DamagedWindow::SIZE,
                Format::Argb8888,
                |_, _| CLEAR,
                &[Damage::Buffer(0, 0, 100, 60)],
            );
        });
        let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views[0].image != before);
        assert_shows(&toplevel, DamagedWindow::SIZE, |_, _| color);
    }
}

/// One region for both: only what is opaque may be cut down.
pub fn region_is_whole_for_input() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 100, 1000, RED);
    client.run(|state, qh| {
        let region = state.compositor().create_region(qh, ());
        (0..500).for_each(|i| region.add(0, 2 * i, 100, 1));
        state.surface().set_opaque_region(Some(&region));
        state.surface().set_input_region(Some(&region));
        region.destroy();
        state.paint(qh, 90, 1000, RED);
    });
    let toplevel = fixture.wait_for_toplevel("one", |t| t.width == 90.0);
    // Between two rectangles, and then on the last one.
    fixture.compositor.pointer_motion(toplevel.id, 50.0, 997.5);
    super::run_event_loop_for(Duration::from_millis(50));
    assert!(client.log(|log| log.pointer.is_empty()));
    fixture.compositor.pointer_motion(toplevel.id, 50.0, 998.5);
    fixture.wait("the pointer to enter", || client.log(|log| !log.pointer.is_empty()));
}
