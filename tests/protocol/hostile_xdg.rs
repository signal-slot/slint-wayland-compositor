//! Sizes and positions no proper client sends through xdg_shell. The one who sends them may be
//! disconnected, everybody else is served as before.

use slint_wayland_compositor::MAX_SIZE;
use wayland_protocols::xdg::shell::client::{
    xdg_positioner::{self, Anchor, Gravity, XdgPositioner},
    xdg_surface, xdg_toplevel,
};

use super::*;

/// A compositor with a hostile client and one that has nothing to do with it.
struct Scene {
    fixture: Fixture,
    hostile: Client,
    bystander: Client,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (hostile, _) = fixture.client_with_window("hostile", 200, 100, RED);
        let (bystander, _) = fixture.client_with_window("bystander", 200, 100, RED);
        Self { fixture, hostile, bystander }
    }

    /// The hostile client is gone because of this error, and only that client.
    fn expect_error(&self, interface: &str, code: u32) {
        self.fixture.wait("the hostile window to be removed", || self.fixture.toplevel("hostile").is_none());
        self.fixture.wait("the error", || self.hostile.connection.protocol_error().is_some());
        let error = self.hostile.connection.protocol_error().unwrap();
        assert_eq!((error.object_interface.as_str(), error.code), (interface, code), "{error:?}");
        self.expect_bystander_is_served();
    }

    /// The hostile client did nothing that is forbidden, and both are served.
    fn expect_no_error(&self) {
        self.hostile.run(|state, qh| state.paint(qh, 90, 70, BLUE));
        self.fixture.wait_for_toplevel("hostile", |t| color_of(t) == BLUE);
        self.expect_bystander_is_served();
    }

    fn expect_bystander_is_served(&self) {
        let toplevel = self.fixture.toplevel("bystander").expect("the window of the bystander");
        self.fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
        self.fixture.wait("the pointer to enter", || self.bystander.log(|log| !log.pointer.is_empty()));
        self.bystander.run(|state, qh| state.paint(qh, 120, 80, BLUE));
        let toplevel = self.fixture.wait_for_toplevel("bystander", |t| t.width == 120.0);
        assert_eq!(color_of(&toplevel), BLUE);
    }
}

pub fn window_geometry_without_a_size() {
    for (width, height) in [(-1, 10), (10, -1), (i32::MIN, i32::MIN), (0, 10), (10, 0)] {
        let scene = Scene::new();
        scene.hostile.run(move |state, _| state.set_window_geometry(0, 0, width, height));
        scene.expect_error("xdg_surface", xdg_surface::Error::InvalidSize as u32);
    }
}

pub fn window_geometry_of_extreme_size() {
    let scene = Scene::new();
    // Beyond the window on all sides, so all of it is left.
    scene.hostile.run(|state, _| state.set_window_geometry(-5, -5, i32::MAX, i32::MAX));
    scene.fixture.settle();
    let toplevel = scene.fixture.toplevel("hostile").unwrap();
    assert_eq!((toplevel.width, toplevel.height), (200.0, 100.0));
    // And nowhere near it.
    for position in [i32::MIN, i32::MAX] {
        scene.hostile.run(move |state, _| state.set_window_geometry(position, position, i32::MAX, i32::MAX));
        scene.fixture.settle();
    }
    scene.expect_no_error();
}

pub fn negative_minimum_and_maximum_size() {
    for (width, height) in [(-1, 10), (10, -1), (i32::MIN, i32::MIN)] {
        for minimum in [true, false] {
            let scene = Scene::new();
            scene.hostile.run(move |state, _| {
                if minimum {
                    state.toplevel().set_min_size(width, height);
                } else {
                    state.toplevel().set_max_size(width, height);
                }
            });
            scene.expect_error("xdg_toplevel", xdg_toplevel::Error::InvalidSize as u32);
        }
    }
}

/// Zero means that there is none, which is not an error.
pub fn checks_leave_sizes_of_zero_alone() {
    let scene = Scene::new();
    scene.hostile.run(|state, _| {
        state.toplevel().set_min_size(0, 0);
        state.toplevel().set_max_size(0, 0);
    });
    scene.expect_no_error();
}

pub fn positioner_with_forbidden_sizes() {
    let requests: [fn(&XdgPositioner); 6] = [
        |positioner| positioner.set_parent_size(-1, 10),
        |positioner| positioner.set_parent_size(10, i32::MIN),
        |positioner| positioner.set_size(0, 10),
        |positioner| positioner.set_size(10, i32::MIN),
        |positioner| positioner.set_anchor_rect(0, 0, -1, 10),
        |positioner| positioner.set_anchor_rect(i32::MAX, i32::MIN, 10, i32::MIN),
    ];
    for request in requests {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| request(&state.positioner(qh)));
        scene.expect_error("xdg_positioner", xdg_positioner::Error::InvalidInput as u32);
    }
}

pub fn positioner_with_extreme_values() {
    const SIDES: [(Anchor, Gravity); 9] = [
        (Anchor::None, Gravity::None),
        (Anchor::Top, Gravity::Top),
        (Anchor::Bottom, Gravity::Bottom),
        (Anchor::Left, Gravity::Left),
        (Anchor::Right, Gravity::Right),
        (Anchor::TopLeft, Gravity::TopLeft),
        (Anchor::BottomLeft, Gravity::BottomLeft),
        (Anchor::TopRight, Gravity::TopRight),
        (Anchor::BottomRight, Gravity::BottomRight),
    ];
    let scene = Scene::new();
    scene.hostile.run(|state, qh| {
        for position in [i32::MIN, -1, i32::MAX] {
            for offset in [i32::MIN, i32::MAX] {
                for (anchor, gravity) in SIDES {
                    let positioner = state.positioner(qh);
                    positioner.set_size(i32::MAX, i32::MAX);
                    positioner.set_anchor_rect(position, position, i32::MAX, i32::MAX);
                    positioner.set_offset(offset, offset);
                    positioner.set_parent_size(i32::MAX, i32::MAX);
                    positioner.set_anchor(anchor);
                    positioner.set_gravity(gravity);
                    state.open_popup_at(qh, &positioner, 20, 10, BLUE);
                    state.popup().reposition(&positioner, 1);
                    state.close_popup();
                }
            }
        }
    });
    scene.expect_no_error();
}

pub fn extreme_positioner_places_the_popup_at_the_limit() {
    let scene = Scene::new();
    scene.hostile.run(|state, qh| {
        let positioner = state.positioner(qh);
        positioner.set_size(20, 10);
        positioner.set_anchor_rect(i32::MAX, i32::MIN, i32::MAX, i32::MAX);
        positioner.set_offset(i32::MAX, i32::MIN);
        positioner.set_anchor(Anchor::BottomRight);
        positioner.set_gravity(Gravity::BottomRight);
        state.open_popup_at(qh, &positioner, 20, 10, BLUE);
    });
    let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 2);
    let limit = MAX_SIZE as f32;
    // The anchor rectangle ends beyond the limit on the right, and at -1 at the bottom, which is
    // within it and stays. The offset is at the limit in both directions.
    assert_eq!((toplevel.views[1].x, toplevel.views[1].y), (2.0 * limit, -1.0 - limit));
    scene.expect_no_error();
}
