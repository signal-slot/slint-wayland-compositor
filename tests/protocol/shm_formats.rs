//! Shared memory with red first (Abgr8888 and Xbgr8888) is shown like that with blue first.

use wayland_client::protocol::{wl_output::Transform, wl_shm::Format};

use crate::client::Damage;
use crate::*;

const EVERYTHING: Damage = Damage::Buffer(0, 0, i32::MAX, i32::MAX);
const LITTLE: Damage = Damage::Buffer(10, 20, 30, 10);
const RED_FIRST: [Format; 2] = [Format::Abgr8888, Format::Xbgr8888];
const ALL_FORMATS: [Format; 4] = [Format::Argb8888, Format::Xrgb8888, Format::Abgr8888, Format::Xbgr8888];

/// What a client writes for a color (0xAARRGGBB) in a format: the client writes the bytes of a
/// number from the lowest on.
fn stored(format: Format, color: impl Fn(i32, i32) -> u32) -> impl Fn(i32, i32) -> u32 {
    move |x, y| {
        let color = color(x, y);
        match format {
            Format::Abgr8888 | Format::Xbgr8888 => color & 0xff00ff00 | (color >> 16 & 0xff) | (color & 0xff) << 16,
            _ => color,
        }
    }
}

/// What is shown of a color that was drawn in a format.
fn shown(format: Format, color: impl Fn(i32, i32) -> u32) -> impl Fn(i32, i32) -> u32 {
    let alpha = if matches!(format, Format::Xrgb8888 | Format::Xbgr8888) { 0xff000000 } else { 0 };
    move |x, y| color(x, y) | alpha
}

impl DamagedWindow {
    /// Commits a drawing in a format and returns the window once it shows a new image.
    fn paint_in(&self, format: Format, number: u32, damage: Damage) -> Toplevel {
        let before = self.fixture.toplevel("one").expect("the window").views[0].image.clone();
        self.client.run(move |state, qh| {
            state.paint_pixels(qh, DamagedWindow::SIZE, format, stored(format, drawing(number)), &[damage]);
        });
        self.fixture.wait_for_toplevel("one", |t| t.views[0].image != before)
    }
}

pub fn colors_and_alpha_are_where_the_format_has_them() {
    for format in RED_FIRST {
        let window = DamagedWindow::new();
        let toplevel = window.paint_in(format, 2, EVERYTHING);
        assert_shows(&toplevel, DamagedWindow::SIZE, shown(format, drawing(2)));
    }
}

pub fn only_the_damage_is_converted() {
    for format in RED_FIRST {
        let window = DamagedWindow::new();
        window.paint_in(format, 2, EVERYTHING);
        let toplevel = window.paint_in(format, 3, LITTLE);
        let after = |x, y| drawing(if within(&[(10, 20, 30, 10)], x, y) { 3 } else { 2 })(x, y);
        assert_shows(&toplevel, DamagedWindow::SIZE, shown(format, after));
    }
}

pub fn only_the_source_of_a_viewport_is_shown() {
    for format in RED_FIRST {
        let window = DamagedWindow::new();
        window.client.run(|state, qh| {
            let viewport = state.window_viewport(qh);
            viewport.set_source(10.0, 20.0, 40.0, 30.0);
            viewport.set_destination(80, 60);
        });
        let toplevel = window.paint_in(format, 2, EVERYTHING);
        assert_shows(&toplevel, (40, 30), shown(format, |x, y| drawing(2)(x + 10, y + 20)));
        // Damage goes into the part.
        let toplevel = window.paint_in(format, 3, LITTLE);
        let after = |x, y| drawing(if within(&[(10, 20, 30, 10)], x, y) { 3 } else { 2 })(x, y);
        assert_shows(&toplevel, (40, 30), shown(format, |x, y| after(x + 10, y + 20)));
    }
}

pub fn transform_is_undone() {
    for format in RED_FIRST {
        for transform in [Transform::_90, Transform::_180] {
            let window = DamagedWindow::new();
            window.client.run(move |state, _| state.surface().set_buffer_transform(transform));
            let toplevel = window.paint_in(format, 2, EVERYTHING);
            transforms::assert_upright(&toplevel, transform, shown(format, drawing(2)));
        }
    }
}

pub fn another_format_is_converted_whole_whatever_its_damage() {
    let window = DamagedWindow::new();
    let mut number = 1;
    // Every format after every other one.
    for first in ALL_FORMATS {
        for second in ALL_FORMATS.into_iter().filter(|&second| second != first) {
            for format in [first, second] {
                number = number % 4 + 1;
                let toplevel = window.paint_in(format, number, EVERYTHING);
                assert_shows(&toplevel, DamagedWindow::SIZE, shown(format, drawing(number)));
            }
            number = number % 4 + 1;
            let toplevel = window.paint_in(first, number, LITTLE);
            assert_shows(&toplevel, DamagedWindow::SIZE, shown(first, drawing(number)));
        }
    }
}

pub fn opaque_region_hides_the_alpha() {
    let window = DamagedWindow::new();
    window.client.run(|state, qh| {
        let region = state.compositor().create_region(qh, ());
        region.add(0, 0, 100, 60);
        state.surface().set_opaque_region(Some(&region));
        region.destroy();
    });
    let toplevel = window.paint_in(Format::Abgr8888, 2, EVERYTHING);
    assert_shows(&toplevel, DamagedWindow::SIZE, shown(Format::Xbgr8888, drawing(2)));
}
