//! Content that a client has drawn rotated or flipped into shared memory, and says so, is shown
//! upright.

use wayland_client::protocol::{wl_output::Transform, wl_shm::Format};
use wayland_protocols::wp::viewporter::client::wp_viewport;

use crate::client::Damage;
use crate::hostile_requests::Scene;
use crate::*;

const EVERYTHING: Damage = Damage::Buffer(0, 0, i32::MAX, i32::MAX);
const LITTLE: Damage = Damage::Surface(0, 0, 2, 2);

/// All of them, as the protocol describes them: whether the content is flipped from left to
/// right, and how often it is turned by 90 degrees counterclockwise after that.
const TRANSFORMS: [(Transform, bool, u32); 8] = [
    (Transform::Normal, false, 0),
    (Transform::_90, false, 1),
    (Transform::_180, false, 2),
    (Transform::_270, false, 3),
    (Transform::Flipped, true, 0),
    (Transform::Flipped90, true, 1),
    (Transform::Flipped180, true, 2),
    (Transform::Flipped270, true, 3),
];

/// The size of the content in a buffer, or of the buffer for some content.
fn turned_size(transform: Transform, (width, height): (i32, i32)) -> (i32, i32) {
    let (_, _, turns) = TRANSFORMS[transform as usize];
    if turns % 2 == 0 {
        (width, height)
    } else {
        (height, width)
    }
}

/// Where a client puts a pixel of its content of that size.
fn drawn_at(transform: Transform, (mut x, mut y): (i32, i32), (mut width, mut height): (i32, i32)) -> (i32, i32) {
    let (which, flipped, turns) = TRANSFORMS[transform as usize];
    assert_eq!(which, transform);
    if flipped {
        x = width - 1 - x;
    }
    for _ in 0..turns {
        // What was at the top is on the left, and what was on the right is at the top.
        (x, y) = (y, width - 1 - x);
        (width, height) = (height, width);
    }
    (x, y)
}

/// The content from a position on, of which a buffer of that size with those colors was made.
fn content(
    transform: Transform,
    buffer: (i32, i32),
    (left, top): (i32, i32),
    color: impl Fn(i32, i32) -> u32,
) -> impl Fn(i32, i32) -> u32 {
    let size = turned_size(transform, buffer);
    move |x, y| {
        let (x, y) = drawn_at(transform, (x + left, y + top), size);
        color(x, y)
    }
}

/// Checks that a [`DamagedWindow`] shows all of the content of its buffer.
#[track_caller]
pub fn assert_upright(toplevel: &Toplevel, transform: Transform, color: impl Fn(i32, i32) -> u32) {
    let size = turned_size(transform, DamagedWindow::SIZE);
    assert_shows(toplevel, size, content(transform, DamagedWindow::SIZE, (0, 0), color));
}

impl DamagedWindow {
    /// Changes the transform and nothing else, and returns the window once it shows a new image.
    fn turn(&self, transform: Transform) -> Toplevel {
        let before = self.fixture.toplevel("one").expect("the window").views[0].image.clone();
        self.client.run(move |state, _| {
            state.surface().set_buffer_transform(transform);
            state.commit();
        });
        self.fixture.wait_for_toplevel("one", |t| t.views[0].image != before)
    }
}

fn logical_size(toplevel: &Toplevel) -> (i32, i32) {
    let view = &toplevel.views[0];
    assert_eq!((toplevel.width, toplevel.height), (view.width, view.height));
    (view.width as i32, view.height as i32)
}

/// Shows all of a buffer with every transform.
fn turn_all(scale: i32) {
    for (transform, ..) in TRANSFORMS {
        let window = DamagedWindow::new();
        // As much as the pixels take, whichever way round they are.
        window.fixture.compositor.set_shm_memory_limit(100 * 60 * 4);
        window.client.run(move |state, _| {
            state.surface().set_buffer_scale(scale);
            state.surface().set_buffer_transform(transform);
        });
        let toplevel = window.paint(2, vec![EVERYTHING]);
        assert_upright(&toplevel, transform, drawing(2));
        let (width, height) = turned_size(transform, DamagedWindow::SIZE);
        assert_eq!(logical_size(&toplevel), (width / scale, height / scale), "{transform:?}");
    }
}

pub fn every_transform_is_undone() {
    turn_all(1);
}

pub fn every_transform_with_a_buffer_scale() {
    turn_all(2);
}

/// Shows a part of the content with every transform. What is shown of it is given as position and
/// size in pixels.
fn crop_all(scale: i32, source: (f64, f64, f64, f64), position: (i32, i32), size: (i32, i32)) {
    for (transform, ..) in TRANSFORMS {
        let window = DamagedWindow::new();
        // Only what is shown counts.
        window.fixture.compositor.set_shm_memory_limit((size.0 * size.1 * 4) as usize);
        window.client.run(move |state, qh| {
            state.surface().set_buffer_scale(scale);
            state.surface().set_buffer_transform(transform);
            let viewport = state.window_viewport(qh);
            viewport.set_source(source.0, source.1, source.2, source.3);
            viewport.set_destination(90, 70);
            let everything = [EVERYTHING];
            state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, drawing(2), &everything);
        });
        let shown = |t: &Toplevel| t.views.first().is_some_and(|view| view.width == 90.0);
        let toplevel = window.fixture.wait_for_toplevel("one", shown);
        assert_shows(&toplevel, size, content(transform, DamagedWindow::SIZE, position, drawing(2)));
        assert_eq!(logical_size(&toplevel), (90, 70));
    }
}

pub fn every_transform_with_a_viewport_source() {
    crop_all(1, (10.0, 5.0, 20.0, 30.0), (10, 5), (20, 30));
    // To the nearest edges.
    crop_all(1, (10.25, 8.75, 20.0, 30.5), (10, 9), (20, 30));
    // Pixels that are half in the source are shown, on either side.
    crop_all(1, (10.5, 5.0, 20.0, 30.5), (10, 5), (21, 31));
}

pub fn every_transform_with_a_scale_and_a_source() {
    crop_all(2, (4.0, 5.0, 10.0, 15.0), (8, 10), (20, 30));
    // 6.5 to 27.5 by 11 to 25.5 pixels.
    crop_all(2, (3.25, 5.5, 10.5, 7.25), (6, 11), (22, 15));
}

pub fn every_transform_is_converted_whole_whatever_the_damage() {
    for (transform, ..) in &TRANSFORMS[1..] {
        let window = DamagedWindow::new();
        window.turn(*transform);
        for (number, damage) in [(2, LITTLE), (3, Damage::Buffer(98, 58, 2, 2)), (4, LITTLE)] {
            assert_upright(&window.paint(number, vec![damage]), *transform, drawing(number));
        }
        // Without one, the damage counts again after the first buffer.
        window.turn(Transform::Normal);
        let toplevel = window.paint(1, vec![LITTLE]);
        assert_upright(&toplevel, Transform::Normal, |x, y| drawing(if x < 2 && y < 2 { 1 } else { 4 })(x, y));
    }
}

pub fn every_transform_without_its_alpha() {
    for (transform, ..) in TRANSFORMS {
        let window = DamagedWindow::new();
        window.client.run(move |state, _| state.surface().set_buffer_transform(transform));
        let toplevel = window.paint_as(DamagedWindow::SIZE, Format::Xrgb8888, 2, vec![EVERYTHING]);
        assert_upright(&toplevel, transform, |x, y| drawing(2)(x, y) | 0xff000000);
    }
}

pub fn transform_changes_without_a_new_buffer() {
    let window = DamagedWindow::new();
    for (transform, ..) in TRANSFORMS.into_iter().rev() {
        let toplevel = window.turn(transform);
        assert_upright(&toplevel, transform, drawing(1));
        assert_eq!(logical_size(&toplevel), turned_size(transform, DamagedWindow::SIZE));
    }
    // The client still has only this buffer in use, and what it draws next is shown.
    window.turn(Transform::_90);
    assert_upright(&window.paint(2, vec![EVERYTHING]), Transform::_90, drawing(2));

    // Saying again what is shown already is nothing to convert.
    let image = window.fixture.toplevel("one").unwrap().views[0].image.clone();
    window.client.run(|state, _| {
        state.surface().set_buffer_transform(Transform::_90);
        state.set_title("same");
        state.commit();
    });
    window.fixture.wait_for_toplevel("same", |_| true);
    window.fixture.settle();
    assert!(window.fixture.toplevel("same").unwrap().views[0].image == image);
}

pub fn transform_of_a_subsurface_changes_with_the_parent() {
    let window = DamagedWindow::new();
    let fixture = &window.fixture;
    window.client.run(|state, qh| {
        state.add_subsurface(qh, 5, 6, 10, 10, BLUE);
        state.paint_on(qh, state.subsurface_surface(), (50, 40), drawing(2));
        state.commit();
    });
    let shows = |size: (u32, u32)| {
        move |t: &Toplevel| {
            t.views.len() == 2 && (t.views[1].image.size().width, t.views[1].image.size().height) == size
        }
    };
    fixture.wait_for_toplevel("one", shows((50, 40)));

    window.client.run(|state, _| {
        state.subsurface_surface().set_buffer_transform(Transform::Flipped90);
        state.subsurface_surface().commit();
    });
    fixture.settle();
    assert!(shows((50, 40))(&fixture.toplevel("one").unwrap()));

    window.client.run(|state, _| state.commit());
    let mut toplevel = fixture.wait_for_toplevel("one", shows((40, 50)));
    assert_upright(&toplevel, Transform::Normal, drawing(1));
    let view = toplevel.views.remove(1);
    assert_eq!((view.x, view.y, view.width, view.height), (5.0, 6.0, 40.0, 50.0));
    toplevel.views[0] = view;
    assert_shows(&toplevel, (40, 50), content(Transform::Flipped90, (50, 40), (0, 0), drawing(2)));
}

pub fn transform_that_changes_and_changes_back_leaves_nothing_stale() {
    for (shown, other) in [
        (Transform::Normal, Transform::_180),
        (Transform::Normal, Transform::_90),
        (Transform::Flipped, Transform::Normal),
        (Transform::_90, Transform::_270),
    ] {
        let window = DamagedWindow::new();
        if shown != Transform::Normal {
            window.turn(shown);
        }
        let mut before = window.fixture.toplevel("one").unwrap().views[0].image.clone();
        // The buffer in between has another content, and too little damage or none.
        for (number, damage) in [(2, vec![]), (3, vec![LITTLE])] {
            window.fixture.run_at_once(&window.client, move |state, qh| {
                state.surface().set_buffer_transform(other);
                state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, drawing(4), &damage);
                state.surface().set_buffer_transform(shown);
                state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, drawing(number), &damage);
            });
            let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views[0].image != before);
            assert_upright(&toplevel, shown, drawing(number));
            before = toplevel.views[0].image.clone();
        }
        // The same without a buffer for the way back.
        window.fixture.run_at_once(&window.client, move |state, qh| {
            state.surface().set_buffer_transform(other);
            state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, drawing(4), &[]);
            state.surface().set_buffer_transform(shown);
            state.commit();
        });
        let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views[0].image != before);
        assert_upright(&toplevel, shown, drawing(4));
    }
}

pub fn transform_that_moves_the_source_out_of_the_buffer() {
    let paint = |scene: &Scene, source: (f64, f64, f64, f64)| {
        scene.hostile.run(move |state, qh| {
            state.window_viewport(qh).set_source(source.0, source.1, source.2, source.3);
            state.window_viewport(qh).set_destination(30, 30);
            state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, drawing(1), &[EVERYTHING]);
            state.surface().set_buffer_transform(Transform::_90);
            state.commit();
        });
    };
    let scene = Scene::new();
    paint(&scene, (70.0, 0.0, 30.0, 30.0));
    scene.expect_error("wp_viewport", wp_viewport::Error::OutOfBuffer as u32);

    // Together with the source, the transform is right.
    let window = DamagedWindow::new();
    let before = window.fixture.toplevel("one").unwrap().views[0].image.clone();
    window.client.run(|state, qh| {
        state.surface().set_buffer_transform(Transform::_90);
        state.window_viewport(qh).set_source(0.0, 70.0, 20.0, 30.0);
        state.window_viewport(qh).set_destination(20, 30);
        state.commit();
    });
    let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views[0].image != before);
    assert_shows(&toplevel, (20, 30), content(Transform::_90, DamagedWindow::SIZE, (0, 70), drawing(1)));
}

pub fn transform_of_a_drag_icon() {
    let window = DamagedWindow::new();
    let fixture = &window.fixture;
    let mut toplevel = fixture.toplevel("one").unwrap();
    drag_with_icon(fixture, &window.client, &toplevel);
    window.client.run(|state, qh| {
        state.drag_icon_surface().set_buffer_transform(Transform::_270);
        state.paint_on(qh, state.drag_icon_surface(), (50, 30), drawing(2));
    });
    let icon = || fixture.drag.borrow().icon.clone().filter(|icon| (icon.width, icon.height) == (30.0, 50.0));
    fixture.wait("the icon", || icon().is_some());
    toplevel.views[0].image = icon().unwrap().image;
    assert_shows(&toplevel, (30, 50), content(Transform::_270, (50, 30), (0, 0), drawing(2)));
    fixture.compositor.pointer_button(BTN_LEFT, false);
}

pub fn transform_of_a_cursor() {
    let window = DamagedWindow::new();
    let fixture = &window.fixture;
    let mut toplevel = fixture.toplevel("one").unwrap();
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.wait("the pointer to enter", || window.client.log(|log| !log.pointer.is_empty()));
    window.client.run(|state, qh| {
        state.set_cursor(qh, Some((16, BLUE, 3)));
        state.cursor_surface().set_buffer_transform(Transform::Flipped270);
        state.paint_on(qh, state.cursor_surface(), (48, 32), drawing(2));
    });
    let shown = |size: (f32, f32)| match &*fixture.cursor.borrow() {
        Some(Cursor::Image { image, width, height, .. }) if (*width, *height) == size => Some(image.clone()),
        _ => None,
    };
    fixture.wait("the cursor", || shown((32.0, 48.0)).is_some());
    toplevel.views[0].image = shown((32.0, 48.0)).unwrap();
    assert_shows(&toplevel, (32, 48), content(Transform::Flipped270, (48, 32), (0, 0), drawing(2)));

    // The transform alone turns it as well.
    window.client.run(|state, _| {
        state.cursor_surface().set_buffer_transform(Transform::_180);
        state.cursor_surface().commit();
    });
    fixture.wait("the cursor to turn", || shown((48.0, 32.0)).is_some());
    toplevel.views[0].image = shown((48.0, 32.0)).unwrap();
    assert_shows(&toplevel, (48, 32), content(Transform::_180, (48, 32), (0, 0), drawing(2)));
}

pub fn transform_of_a_single_pixel_changes_nothing() {
    for (transform, ..) in TRANSFORMS {
        let fixture = Fixture::new();
        let client = fixture.client();
        client.run(move |state, qh| {
            state.single_pixel = true;
            state.show(qh, "pixel", 200, 100, RED);
            state.surface().set_buffer_transform(transform);
        });
        let toplevel = fixture.wait_for_toplevel("pixel", |t| !t.views.is_empty());
        assert_eq!(logical_size(&toplevel), (200, 100));
        assert_shows(&toplevel, (1, 1), |_, _| RED);
        // Nor does one that comes later.
        client.run(|state, _| {
            state.surface().set_buffer_transform(Transform::_90);
            state.commit();
        });
        fixture.settle();
        let toplevel = fixture.toplevel("pixel").unwrap();
        assert_eq!(logical_size(&toplevel), (200, 100));
        assert_shows(&toplevel, (1, 1), |_, _| RED);
    }
}

/// The size of the view of a buffer that a viewport shows in 321 by 241.
fn view_at(scale: f32, transform: Transform, pixels: (i32, i32)) -> (f32, f32) {
    let window = DamagedWindow::new();
    window.fixture.compositor.set_output_scale(scale);
    window.client.run(move |state, qh| {
        state.surface().set_buffer_transform(transform);
        state.window_viewport(qh).set_destination(321, 241);
    });
    let toplevel = window.paint_as(pixels, Format::Argb8888, 2, vec![EVERYTHING]);
    let size = turned_size(transform, pixels);
    assert_shows(&toplevel, size, content(transform, pixels, (0, 0), drawing(2)));
    assert_eq!((toplevel.width, toplevel.height), (321.0, 241.0));
    (toplevel.views[0].width, toplevel.views[0].height)
}

pub fn transform_is_shown_one_to_one_at_a_fractional_scale() {
    for (transform, ..) in TRANSFORMS {
        // 481.5 by 361.5 pixels of the output, rounded up.
        let (width, height) = view_at(1.5, transform, turned_size(transform, (482, 362)));
        assert!((width * 1.5 - 482.0).abs() < 0.001 && (height * 1.5 - 362.0).abs() < 0.001, "{transform:?}");
    }
}

pub fn transform_keeps_the_logical_size_at_other_scales() {
    // The pixels would fit if they were not turned.
    assert_eq!(view_at(1.5, Transform::_90, (482, 362)), (321.0, 241.0));
    assert_eq!(view_at(1.0, Transform::_90, (241, 321)), (321.0, 241.0));
    assert_eq!(view_at(2.0, Transform::_270, (482, 642)), (321.0, 241.0));
}
