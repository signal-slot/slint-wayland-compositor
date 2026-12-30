//! Requests with values no proper client sends. The one who sends them may be disconnected,
//! everybody else is served as before.

use wayland_client::protocol::{wl_output::Transform, wl_shm, wl_subsurface, wl_surface::WlSurface};

use super::*;

const TRANSFORMS: [Transform; 8] = [
    Transform::Normal,
    Transform::_90,
    Transform::_180,
    Transform::_270,
    Transform::Flipped,
    Transform::Flipped90,
    Transform::Flipped180,
    Transform::Flipped270,
];

/// A compositor with a hostile client and one that has nothing to do with it.
pub struct Scene {
    pub fixture: Fixture,
    pub hostile: Client,
    bystander: Client,
}

impl Scene {
    pub fn new() -> Self {
        let fixture = Fixture::new();
        let (hostile, _) = fixture.client_with_window("hostile", 200, 100, RED);
        let (bystander, _) = fixture.client_with_window("bystander", 200, 100, RED);
        Self { fixture, hostile, bystander }
    }

    /// The hostile client is gone because of this error, and only that client.
    pub fn expect_error(&self, interface: &str, code: u32) {
        self.fixture.wait("the hostile window to be removed", || self.fixture.toplevel("hostile").is_none());
        self.fixture.wait("the error", || self.hostile.connection.protocol_error().is_some());
        let error = self.hostile.connection.protocol_error().unwrap();
        assert_eq!((error.object_interface.as_str(), error.code), (interface, code), "{error:?}");
        self.expect_bystander_is_served();
    }

    pub fn expect_bystander_is_served(&self) {
        let toplevel = self.fixture.toplevel("bystander").expect("the window of the bystander");
        self.fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
        self.fixture.wait("the pointer to enter", || self.bystander.log(|log| !log.pointer.is_empty()));
        self.bystander.run(|state, qh| state.paint(qh, 120, 80, BLUE));
        let toplevel = self.fixture.wait_for_toplevel("bystander", |t| t.width == 120.0);
        assert_eq!(color_of(&toplevel), BLUE);
    }

    /// The hostile client draws a square with this damage, and it shows.
    fn paint(
        &self,
        size: i32,
        color: u32,
        scale: i32,
        transform: Transform,
        damage: impl FnOnce(&WlSurface) + Send + 'static,
    ) {
        self.hostile.run(move |state, qh| {
            state.surface().set_buffer_transform(transform);
            state.surface().set_buffer_scale(scale);
            state.paint_with_damage(qh, size * scale, color, damage);
        });
        let shown = |t: &Toplevel| t.width == size as f32 && !t.views.is_empty() && color_of(t) == color;
        self.fixture.wait_for_toplevel("hostile", shown);
    }
}

pub fn hostile_pool_size_ends_only_the_client() {
    for size in [0, -1, i32::MIN] {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| state.resize_pool(qh, size));
        scene.expect_error("wl_shm_pool", wl_shm::Error::InvalidFd as u32);
    }
}

/// A viewport can leave a surface without a size. smithay computes a negative size for damage
/// that has none in it, and asserts against that.
pub fn hostile_empty_damage_with_a_viewport_does_no_harm() {
    for (position, length) in [(5, 0), (i32::MAX, i32::MAX), (0, 1), (5, 5)] {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| {
            state.window_viewport(qh).set_source(0.0, 0.0, 0.5, 0.5);
            state.paint_with_damage(qh, 10, BLUE, |surface| surface.damage(position, position, length, length));
        });
        scene.fixture.settle();
        scene.expect_bystander_is_served();
    }
}

pub fn hostile_stacking_on_itself_ends_only_the_client() {
    for above in [true, false] {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| {
            // The last one there is, so there is no place above it.
            let (surface, subsurface) = state.empty_subsurface(qh);
            if above {
                subsurface.place_above(&surface);
            } else {
                subsurface.place_below(&surface);
            }
        });
        scene.expect_error("wl_subsurface", wl_subsurface::Error::BadSurface as u32);
    }
}

/// The order waits for a commit, but the error does not.
pub fn hostile_stacking_on_no_sibling_ends_only_the_client() {
    for above in [true, false] {
        for was_sibling in [true, false] {
            let scene = Scene::new();
            scene.hostile.run(move |state, qh| {
                let (_, subsurface) = state.empty_subsurface(qh);
                let other = if was_sibling {
                    let (other, role) = state.empty_subsurface(qh);
                    role.destroy();
                    other
                } else {
                    state.compositor().create_surface(qh, ())
                };
                if above {
                    subsurface.place_above(&other);
                } else {
                    subsurface.place_below(&other);
                }
            });
            scene.expect_error("wl_subsurface", wl_subsurface::Error::BadSurface as u32);
        }
    }
}

pub fn hostile_negative_damage_is_ignored() {
    let scene = Scene::new();
    // What is right in the same commit still counts.
    scene.paint(150, BLUE, 1, Transform::Normal, |surface| {
        for (width, height) in [(-1, 10), (10, -1), (i32::MIN, i32::MIN)] {
            surface.damage(10, 10, width, height);
            surface.damage_buffer(10, 10, width, height);
        }
        surface.damage(0, 0, 150, 150);
    });
    scene.expect_bystander_is_served();
}

pub fn hostile_regions_are_ignored_or_clipped() {
    let scene = Scene::new();
    scene.hostile.run(|state, qh| {
        let region = state.compositor().create_region(qh, ());
        // The left half of the window, said in a way that would overflow.
        region.add(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        region.add(-10, -10, i32::MAX, i32::MAX);
        region.subtract(100, i32::MIN, i32::MAX, i32::MAX);
        region.subtract(100, -10, i32::MAX, i32::MAX);
        for (width, height) in [(-1, 10), (10, -1), (i32::MIN, i32::MIN)] {
            region.add(150, 50, width, height);
            region.subtract(50, 50, width, height);
        }
        state.surface().set_input_region(Some(&region));
        state.surface().set_opaque_region(Some(&region));
        region.destroy();
        state.paint(qh, 200, 90, BLUE);
    });
    let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.height == 90.0);
    let pointer = || scene.hostile.log(|log| log.pointer.clone());
    scene.fixture.compositor.pointer_motion(toplevel.id, 149.0, 50.0);
    scene.fixture.settle();
    assert_eq!(pointer(), []);
    scene.fixture.compositor.pointer_motion(toplevel.id, 50.0, 50.0);
    scene.fixture.wait("the pointer to enter", || pointer() == [PointerEvent::Enter(50.0, 50.0)]);
    scene.expect_bystander_is_served();
}

pub fn hostile_damage_with_a_transform_does_no_harm() {
    let scene = Scene::new();
    for (index, transform) in TRANSFORMS.into_iter().enumerate() {
        // Another size each time, to tell when it was drawn.
        scene.paint(50 + index as i32, BLUE, 2, transform, |surface| {
            for position in [i32::MIN, i32::MIN + 1, -1, 1, i32::MAX] {
                for length in [0, 1, i32::MAX] {
                    surface.damage(position, position, length, length);
                    surface.damage_buffer(position, position, length, length);
                }
            }
            surface.damage(0, 0, 100, 100);
        });
    }
    scene.expect_bystander_is_served();
}

/// How far from its parent a subsurface can be.
const FAR: i32 = 65535;

/// Where a toplevel is and the area it takes input in, as (x, y, width, height).
fn input_of(t: &Toplevel) -> (f32, f32, f32, f32) {
    (t.input_x, t.input_y, t.input_width, t.input_height)
}

/// Where each view of a toplevel is.
fn positions_of(t: &Toplevel) -> Vec<(f32, f32)> {
    t.views.iter().map(|view| (view.x, view.y)).collect()
}

pub fn hostile_subsurface_far_away_is_brought_near() {
    // Where the client puts it, and where that is. The window has 200x100, the subsurface 10x10.
    let cases = [
        ((i32::MIN, i32::MIN), (-FAR, -FAR)),
        ((i32::MAX, i32::MAX), (FAR, FAR)),
        ((i32::MIN, i32::MAX), (-FAR, FAR)),
        ((i32::MAX, i32::MIN), (FAR, -FAR)),
        ((-FAR - 1, FAR + 1), (-FAR, FAR)),
        // Within the limit, and so left alone.
        ((-FAR, FAR), (-FAR, FAR)),
        ((-20, 30), (-20, 30)),
    ];
    for ((x, y), (kept_x, kept_y)) in cases {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| state.add_subsurface(qh, x, y, 10, 10, BLUE));
        let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 2);
        // Without a window geometry the window is what its surfaces cover.
        let (left, top) = (kept_x.min(0), kept_y.min(0));
        let size = ((kept_x + 10).max(200) - left, (kept_y + 10).max(100) - top);
        assert_eq!((toplevel.width, toplevel.height), (size.0 as f32, size.1 as f32), "at {x}, {y}");
        let window = (-left as f32, -top as f32);
        let subsurface = ((kept_x - left) as f32, (kept_y - top) as f32);
        assert_eq!(positions_of(&toplevel), [window, subsurface], "at {x}, {y}");
        assert_eq!(input_of(&toplevel), (0.0, 0.0, size.0 as f32, size.1 as f32), "at {x}, {y}");
        scene.expect_bystander_is_served();
    }
}

/// The window then keeps its size, and only the area it takes input in grows. That ends at
/// `MAX_SIZE` anyway, so a subsurface that begins there adds nothing.
pub fn hostile_subsurface_far_from_a_window_geometry_is_brought_near() {
    for (position, input) in [(i32::MIN, (-FAR, FAR + 200, FAR + 100)), (i32::MAX, (0, 200, 100))] {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| {
            state.set_window_geometry(0, 0, 200, 100);
            state.add_subsurface(qh, position, position, 10, 10, BLUE);
        });
        let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 2);
        assert_eq!((toplevel.width, toplevel.height), (200.0, 100.0));
        let kept = position.clamp(-FAR, FAR) as f32;
        assert_eq!(positions_of(&toplevel), [(0.0, 0.0), (kept, kept)]);
        let (start, width, height) = input;
        assert_eq!(input_of(&toplevel), (start as f32, start as f32, width as f32, height as f32));
        scene.expect_bystander_is_served();
    }
}

/// As many as `MAX_SUBSURFACE_DEPTH` in `src/limits.rs` allows, each as far from its parent as
/// it can be: the sum must not overflow.
pub fn hostile_nested_subsurfaces_far_away_add_up() {
    const LEVELS: usize = 32;
    for position in [i32::MIN, i32::MAX] {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| {
            state.nest_subsurfaces_at(qh, state.surface(), LEVELS, (position, position), BLUE);
        });
        let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == LEVELS + 1);
        let step = position.clamp(-FAR, FAR);
        let leaf = LEVELS as i32 * step;
        let size = ((leaf + 10).max(200) - leaf.min(0), (leaf + 10).max(100) - leaf.min(0));
        assert_eq!((toplevel.width, toplevel.height), (size.0 as f32, size.1 as f32));
        let expected: Vec<_> =
            (0..=LEVELS as i32).map(|level| (level * step - leaf.min(0)) as f32).map(|at| (at, at)).collect();
        assert_eq!(positions_of(&toplevel), expected);
        scene.expect_bystander_is_served();
    }
}

/// A popup without a window geometry is placed by what its surfaces cover.
pub fn hostile_subsurface_of_a_popup_far_away_is_brought_near() {
    for position in [i32::MIN, i32::MAX] {
        let scene = Scene::new();
        scene.hostile.run(|state, qh| state.open_popup(qh, 10, 20, 50, 40, BLUE));
        scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 2);
        scene.hostile.run(move |state, qh| {
            state.nest_subsurfaces_at(qh, state.popup_surface(), 1, (position, position), BLUE);
        });
        let toplevel = scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 3);
        let kept = position.clamp(-FAR, FAR);
        // The popup is at 10, 20, and what it covers begins there.
        let origin = (10 - kept.min(0), 20 - kept.min(0));
        let subsurface = ((origin.0 + kept) as f32, (origin.1 + kept) as f32);
        assert_eq!(positions_of(&toplevel)[1..], [(origin.0 as f32, origin.1 as f32), subsurface]);
        scene.expect_bystander_is_served();
    }
}

/// Not hostile but common, and what must not suffer from the limits.
pub fn hostile_damage_limit_leaves_everything_damaged() {
    let scene = Scene::new();
    for scale in [1, 2, 3] {
        for transform in TRANSFORMS {
            // Of the same size, so that it is only the damage that makes the color change.
            scene.paint(60, RED, scale, transform, |surface| surface.damage(0, 0, i32::MAX, i32::MAX));
            scene.paint(60, BLUE, scale, transform, |surface| surface.damage(0, 0, i32::MAX, i32::MAX));
            scene.paint(60, RED, scale, transform, |surface| surface.damage_buffer(0, 0, i32::MAX, i32::MAX));
        }
    }
}
