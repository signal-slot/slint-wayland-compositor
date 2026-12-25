//! A surface whose opaque region covers all of it is shown opaque, whatever alpha its pixels have.

use wayland_client::protocol::{wl_output::Transform, wl_shm::Format};

use crate::client::{self, Damage};
use crate::*;

const EVERYTHING: Damage = Damage::Buffer(0, 0, i32::MAX, i32::MAX);
const LITTLE: Damage = Damage::Buffer(0, 0, 2, 2);

/// Position and size of a rectangle of a region.
type Area = (i32, i32, i32, i32);

/// All of a [`DamagedWindow`].
const ALL: Area = (0, 0, 100, 60);

/// A drawing with an alpha of zero.
fn clear(number: u32) -> impl Fn(i32, i32) -> u32 + Copy + Send + 'static {
    move |x, y| drawing(number)(x, y) & 0x00ffffff
}

/// The same colors, opaque.
fn solid(number: u32) -> impl Fn(i32, i32) -> u32 + Copy {
    move |x, y| clear(number)(x, y) | 0xff000000
}

/// Gives the next commit of the window an opaque region, of rectangles that are added and then of
/// rectangles that are subtracted. Without any that are added it has no region.
fn set_region(state: &mut client::State, qh: &QueueHandle<client::State>, add: &[Area], subtract: &[Area]) {
    if add.is_empty() {
        state.surface().set_opaque_region(None);
        return;
    }
    let region = state.compositor().create_region(qh, ());
    for &(x, y, width, height) in add {
        region.add(x, y, width, height);
    }
    for &(x, y, width, height) in subtract {
        region.subtract(x, y, width, height);
    }
    state.surface().set_opaque_region(Some(&region));
    region.destroy();
}

impl DamagedWindow {
    /// Commits something and returns the window once it shows a new image.
    fn after(
        &self,
        command: impl FnOnce(&mut client::State, &QueueHandle<client::State>) + Send + 'static,
    ) -> Toplevel {
        let before = self.fixture.toplevel("one").expect("the window").views[0].image.clone();
        self.client.run(command);
        self.fixture.wait_for_toplevel("one", |t| t.views[0].image != before)
    }

    /// Draws with an alpha of zero, with the region.
    fn paint_clear(&self, number: u32, add: &'static [Area], subtract: &'static [Area]) -> Toplevel {
        self.after(move |state, qh| {
            set_region(state, qh, add, subtract);
            state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, clear(number), &[EVERYTHING]);
        })
    }
}

pub fn window_that_is_covered_whole_is_opaque() {
    let window = DamagedWindow::new();
    for (number, add, subtract) in [
        (2, &[ALL] as &[Area], &[] as &[Area]),
        // What clients say that do not want to follow the size of their window.
        (3, &[(0, 0, i32::MAX, i32::MAX)], &[]),
        // Several rectangles, which overlap.
        (4, &[(0, 0, 70, 60), (30, 0, 70, 30), (60, 20, 40, 40)], &[]),
        // What is subtracted lies outside of the window.
        (5, &[(0, 0, 200, 100)], &[(100, 0, 50, 50), (0, 60, 50, 50)]),
    ] {
        let toplevel = window.paint_clear(number, add, subtract);
        assert_shows(&toplevel, DamagedWindow::SIZE, solid(number));
    }
}

pub fn window_of_which_a_part_is_covered_keeps_its_alpha() {
    let window = DamagedWindow::new();
    for (number, add, subtract) in [
        (2, &[(0, 0, 100, 59)] as &[Area], &[] as &[Area]),
        (3, &[(1, 0, 99, 60)], &[]),
        // Rounded corners, of one pixel each.
        (4, &[(1, 0, 98, 60), (0, 1, 100, 58)], &[]),
        // As many pixels as the window has, but not where it has them.
        (5, &[(0, 0, 100, 30), (0, 0, 100, 30)], &[]),
        (6, &[ALL], &[(50, 30, 1, 1)]),
        (7, &[], &[]),
    ] {
        let toplevel = window.paint_clear(number, add, subtract);
        assert_shows(&toplevel, DamagedWindow::SIZE, clear(number));
    }
}

pub fn opaque_region_that_comes_and_goes_with_little_damage_counts_for_all_of_the_window() {
    let window = DamagedWindow::new();
    window.paint_clear(2, &[], &[]);
    for (number, add) in [(3, &[ALL] as &'static [Area]), (4, &[])] {
        let toplevel = window.after(move |state, qh| {
            set_region(state, qh, add, &[]);
            state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, clear(number), &[LITTLE]);
        });
        let expected = |x, y| if add.is_empty() { clear(number)(x, y) } else { solid(number)(x, y) };
        assert_shows(&toplevel, DamagedWindow::SIZE, expected);
    }
}

pub fn opaque_region_counts_without_a_new_buffer() {
    let window = DamagedWindow::new();
    window.paint_clear(2, &[], &[]);
    // Also once the client has destroyed the buffer.
    window.after(|state, qh| state.paint_and_destroy(qh, DamagedWindow::SIZE, clear(3)));
    for (add, subtract) in
        [(&[ALL] as &'static [Area], &[] as &'static [Area]), (&[ALL], &[ALL]), (&[ALL], &[]), (&[], &[])]
    {
        let toplevel = window.after(move |state, qh| {
            set_region(state, qh, add, subtract);
            state.commit();
        });
        let expected = |x, y| if !add.is_empty() && subtract.is_empty() { solid(3)(x, y) } else { clear(3)(x, y) };
        assert_shows(&toplevel, DamagedWindow::SIZE, expected);
    }
}

pub fn opaque_region_is_in_the_coordinates_of_the_surface() {
    let window = DamagedWindow::new();
    // A part of the buffer, 40 by 30, shown twice as large.
    window.client.run(|state, qh| {
        let viewport = state.window_viewport(qh);
        viewport.set_source(10.0, 20.0, 40.0, 30.0);
        viewport.set_destination(80, 60);
    });
    let part = |color: fn(i32, i32) -> u32| move |x, y| color(x + 10, y + 20);
    let toplevel = window.paint_clear(2, &[(0, 0, 40, 30)], &[]);
    assert_shows(&toplevel, (40, 30), part(|x, y| clear(2)(x, y)));
    let toplevel = window.paint_clear(3, &[(0, 0, 80, 60)], &[]);
    assert_shows(&toplevel, (40, 30), part(|x, y| solid(3)(x, y)));

    // Two pixels of the buffer for each of the surface.
    let window = DamagedWindow::new();
    window.client.run(|state, _| state.surface().set_buffer_scale(2));
    let toplevel = window.paint_clear(2, &[(0, 0, 50, 30)], &[]);
    assert_eq!((toplevel.width, toplevel.height), (50.0, 30.0));
    assert_shows(&toplevel, DamagedWindow::SIZE, solid(2));

    // Turned, the surface is 60 by 100.
    let window = DamagedWindow::new();
    window.client.run(|state, _| state.surface().set_buffer_transform(Transform::_180));
    let toplevel = window.paint_clear(2, &[ALL], &[]);
    transforms::assert_upright(&toplevel, Transform::_180, solid(2));
    window.client.run(|state, _| state.surface().set_buffer_transform(Transform::_90));
    let toplevel = window.paint_clear(3, &[ALL], &[]);
    transforms::assert_upright(&toplevel, Transform::_90, clear(3));
    let toplevel = window.paint_clear(4, &[(0, 0, 60, 100)], &[]);
    transforms::assert_upright(&toplevel, Transform::_90, solid(4));
}

pub fn opaque_region_of_a_subsurface_counts_with_the_commit_of_its_parent() {
    let window = DamagedWindow::new();
    window.client.run(|state, qh| {
        state.add_subsurface(qh, 0, 0, 10, 10, 0x00102030);
        state.commit();
    });
    let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let pixels = toplevel.views[1].image.to_rgba8_premultiplied().unwrap();
    assert!(pixels.as_slice().iter().all(|pixel| pixel.a == 0));

    let before = toplevel.views[1].image.clone();
    window.client.run(|state, qh| {
        let surface = state.subsurface_surface().clone();
        let region = state.compositor().create_region(qh, ());
        region.add(0, 0, 10, 10);
        surface.set_opaque_region(Some(&region));
        region.destroy();
        surface.commit();
        state.commit();
    });
    let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views[1].image != before);
    let pixels = toplevel.views[1].image.to_rgba8_premultiplied().unwrap();
    assert!(pixels.as_slice().iter().all(|pixel| pixel.a == 255));
}

/// As many rectangles as a region can have: covering the window, and cutting it into more pieces
/// than are added up.
pub fn opaque_region_of_the_most_rectangles_is_looked_at() {
    let window = DamagedWindow::new();
    let toplevel = window.after(|state, qh| {
        let rows: Vec<Area> = (0..4096).map(|i| (0, i % 60, 100, 1)).collect();
        set_region(state, qh, &rows, &[]);
        state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, clear(2), &[EVERYTHING]);
    });
    assert_shows(&toplevel, DamagedWindow::SIZE, solid(2));

    // Lines across and then down, each of which is cut by all of those across.
    let size = (400, 400);
    let toplevel = window.after(move |state, qh| {
        let lines: Vec<Area> = (0..200).map(|i| (0, 2 * i, 400, 1)).chain((0..400).map(|i| (i, 0, 1, 400))).collect();
        set_region(state, qh, &lines, &[]);
        state.paint_pixels(qh, size, Format::Argb8888, clear(3), &[EVERYTHING]);
    });
    assert_shows(&toplevel, size, clear(3));
}
