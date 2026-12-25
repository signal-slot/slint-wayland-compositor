//! The part of a buffer in shared memory that the source of a viewport names is all that is
//! shown of it, and all that is copied.

use wayland_client::protocol::{wl_output::Transform, wl_shm::Format, wl_surface::WlSurface};
use wayland_protocols::wp::viewporter::client::wp_viewport;

use crate::client::{Damage, Extra};
use crate::hostile_requests::Scene;
use crate::*;

/// Position and size of a source, as the client says it.
type Source = (f64, f64, f64, f64);

const NO_SOURCE: Source = (-1.0, -1.0, -1.0, -1.0);
const EVERYTHING: Damage = Damage::Buffer(0, 0, i32::MAX, i32::MAX);

/// A drawing as it looks from a position in the buffer on.
fn drawing_from(number: u32, (left, top): (i32, i32)) -> impl Fn(i32, i32) -> u32 + Copy {
    move |x, y| drawing(number)(x + left, y + top)
}

/// What the next commit of the window is to show, 80 by 60 logical pixels large.
fn set_source(state: &mut client::State, qh: &QueueHandle<client::State>, (x, y, width, height): Source) {
    let viewport = state.window_viewport(qh);
    viewport.set_source(x, y, width, height);
    viewport.set_destination(80, 60);
}

impl DamagedWindow {
    /// Changes the source and nothing else, and returns the window once it shows a new image.
    fn show_part(&self, source: Source) -> Toplevel {
        let before = self.fixture.toplevel("one").expect("the window").views[0].image.clone();
        self.client.run(move |state, qh| {
            set_source(state, qh, source);
            state.commit();
        });
        self.fixture.wait_for_toplevel("one", |t| t.views[0].image != before)
    }
}

pub fn source_is_all_that_is_shown() {
    let window = DamagedWindow::new();
    window.client.run(|state, qh| set_source(state, qh, (10.0, 20.0, 40.0, 30.0)));
    let toplevel = window.paint(2, vec![EVERYTHING]);
    assert_eq!((toplevel.width, toplevel.height), (80.0, 60.0));
    assert_eq!((toplevel.views[0].width, toplevel.views[0].height), (80.0, 60.0));
    assert_shows(&toplevel, (40, 30), drawing_from(2, (10, 20)));
}

pub fn fractional_source_is_rounded_to_whole_pixels() {
    let window = DamagedWindow::new();
    for (source, position, size) in [
        // To the nearest edges, whatever that makes of the size.
        ((10.25, 20.75, 40.0, 29.5), (10, 21), (40, 29)),
        // Pixels that are half in the source are shown.
        ((10.5, 20.0, 40.25, 30.5), (10, 20), (41, 31)),
        // At least the pixel that is in the middle, also at the end of the buffer.
        ((30.125, 40.625, 0.25, 0.25), (30, 40), (1, 1)),
        ((99.75, 59.75, 0.25, 0.25), (99, 59), (1, 1)),
        // All of the buffer but for less than half a pixel.
        ((0.25, 0.25, 99.5, 59.5), (0, 0), DamagedWindow::SIZE),
    ] {
        assert_shows(&window.show_part(source), size, drawing_from(1, position));
    }
}

/// What weston-scaler does on an output with a scale of 2.
pub fn source_is_scaled_with_the_buffer() {
    let window = DamagedWindow::new();
    window.client.run(|state, qh| {
        state.surface().set_buffer_scale(2);
        set_source(state, qh, (5.25, 10.0, 20.0, 15.25));
    });
    // 10.5 to 50.5 by 20 to 50.5 in the buffer.
    let toplevel = window.paint(2, vec![EVERYTHING]);
    assert_shows(&toplevel, (41, 31), drawing_from(2, (10, 20)));
}

pub fn source_can_change_without_a_new_buffer() {
    let window = DamagedWindow::new();
    for (left, top) in [(10, 20), (11, 20), (60, 30), (0, 0)] {
        let toplevel = window.show_part((left.into(), top.into(), 40.0, 30.0));
        assert_shows(&toplevel, (40, 30), drawing_from(1, (left, top)));
    }
    // Without a source, all of the buffer is shown again, in the same size.
    let toplevel = window.show_part(NO_SOURCE);
    assert_shows(&toplevel, DamagedWindow::SIZE, drawing(1));
    assert_eq!((toplevel.width, toplevel.height), (80.0, 60.0));

    // Saying again what is shown already is nothing to convert.
    let image = toplevel.views[0].image.clone();
    window.client.run(|state, qh| {
        set_source(state, qh, (0.0, 0.0, 100.0, 60.0));
        state.set_title("same");
        state.commit();
    });
    let toplevel = window.fixture.wait_for_toplevel("same", |_| true);
    window.fixture.settle();
    assert!(toplevel.views[0].image == image && window.fixture.toplevel("same").unwrap().views[0].image == image);
}

pub fn source_that_changes_and_changes_back_leaves_nothing_stale() {
    const SHOWN: Source = (10.0, 20.0, 40.0, 30.0);
    const OTHER: Source = (50.0, 0.0, 40.0, 30.0);
    let window = DamagedWindow::new();
    window.show_part(SHOWN);
    let mut before = window.fixture.toplevel("one").unwrap().views[0].image.clone();
    // The damage of the buffer in between is either none or in the part that it shows.
    for (number, damage) in [(2, vec![]), (3, vec![Damage::Surface(0, 0, 80, 60)])] {
        window.fixture.run_at_once(&window.client, move |state, qh| {
            set_source(state, qh, OTHER);
            state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, drawing(number), &damage);
            set_source(state, qh, SHOWN);
            state.commit();
        });
        let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views[0].image != before);
        assert_shows(&toplevel, (40, 30), drawing_from(number, (10, 20)));
        before = toplevel.views[0].image.clone();
    }
}

pub fn damage_is_moved_into_the_source() {
    const PART: (i32, i32) = (40, 30);
    let window = DamagedWindow::new();
    window.show_part((10.0, 20.0, 40.0, 30.0));
    // Inside, across the edges at the top left and at the bottom right, and outside of it.
    let rects = [(20, 30, 5, 5), (0, 0, 13, 24), (45, 48, 50, 10), (60, 0, 10, 60), (0, 55, 100, 5)];
    let damage = rects.map(|(x, y, width, height)| Damage::Buffer(x, y, width, height));
    let toplevel = window.paint(2, damage.to_vec());
    let after = move |x, y| drawing(if within(&rects, x, y) { 2 } else { 1 })(x, y);
    assert_shows(&toplevel, PART, |x, y| after(x + 10, y + 20));

    // Damage of the surface is where the viewport shows it: two pixels for each of the buffer.
    let toplevel = window.paint(3, vec![Damage::Surface(8, 4, 20, 10)]);
    let after = move |x, y| if within(&[(14, 22, 10, 5)], x, y) { drawing(3)(x, y) } else { after(x, y) };
    assert_shows(&toplevel, PART, |x, y| after(x + 10, y + 20));

    // Only outside: what is shown stays the same.
    let toplevel = window.paint(4, vec![Damage::Buffer(0, 0, 100, 20), Damage::Buffer(50, 0, 50, 60)]);
    assert_shows(&toplevel, PART, |x, y| after(x + 10, y + 20));

    // What the damage costs is compared with the part, not with the buffer.
    let areas = (0..5).map(|i| Damage::Buffer(10 + i, 20, 20, 10)).collect();
    assert_shows(&window.paint(5, areas), PART, drawing_from(5, (10, 20)));
}

pub fn part_with_a_pixel_for_each_of_the_output_is_shown_one_to_one() {
    let window = DamagedWindow::new();
    window.fixture.compositor.set_output_scale(1.5);
    // 41 by 21 logical pixels are 61.5 by 31.5 of the output, which clients round up or not.
    for size in [(62.0, 32.0), (61.5, 31.5)] {
        window.client.run(move |state, qh| {
            let viewport = state.window_viewport(qh);
            viewport.set_source(0.0, 0.0, size.0, size.1);
            viewport.set_destination(41, 21);
        });
        let toplevel = window.paint(2, vec![EVERYTHING]);
        assert_shows(&toplevel, (62, 32), drawing(2));
        assert_eq!((toplevel.width, toplevel.height), (41.0, 21.0));
        let view = &toplevel.views[0];
        assert!((view.width * 1.5 - 62.0).abs() < 0.001 && (view.height * 1.5 - 32.0).abs() < 0.001);
    }
    // In any other size the part fills what the client gave it.
    window.client.run(|state, qh| {
        set_source(state, qh, (0.0, 0.0, 62.0, 32.0));
        state.commit();
    });
    window.fixture.wait_for_toplevel("one", |t| (t.views[0].width, t.views[0].height) == (80.0, 60.0));
}

pub fn subsurface_shows_its_source() {
    let window = DamagedWindow::new();
    window.client.run(|state, qh| {
        state.add_subsurface(qh, 5, 6, 10, 10, BLUE);
        state.paint_part(qh, Extra::Subsurface, (50, 40), drawing(2), (7.0, 8.0, 20.0, 10.0), (30, 15));
        state.commit();
    });
    let mut toplevel = window.fixture.wait_for_toplevel("one", |t| t.views.len() == 2 && t.views[1].width == 30.0);
    let view = toplevel.views.remove(1);
    assert_eq!((view.x, view.y, view.height), (5.0, 6.0, 15.0));
    assert_shows(&toplevel, DamagedWindow::SIZE, drawing(1));
    toplevel.views[0] = view;
    assert_shows(&toplevel, (20, 10), drawing_from(2, (7, 8)));
}

pub fn cursor_shows_its_source() {
    let window = DamagedWindow::new();
    let fixture = &window.fixture;
    fixture.compositor.pointer_motion(fixture.toplevel("one").unwrap().id, 10.0, 10.0);
    fixture.wait("the pointer to enter", || window.client.log(|log| !log.pointer.is_empty()));
    window.client.run(|state, qh| {
        state.set_cursor(qh, Some((16, BLUE, 3)));
        state.paint_part(qh, Extra::Cursor, (48, 32), drawing(2), (16.0, 8.0, 12.0, 14.0), (24, 28));
    });
    let shown = || match &*fixture.cursor.borrow() {
        Some(Cursor::Image { image, width, height, .. }) if (*width, *height) == (24.0, 28.0) => Some(image.clone()),
        _ => None,
    };
    fixture.wait("the cursor", || shown().is_some());
    let mut toplevel = fixture.toplevel("one").unwrap();
    toplevel.views[0].image = shown().unwrap();
    assert_shows(&toplevel, (12, 14), drawing_from(2, (16, 8)));
}

pub fn only_the_source_counts_towards_the_memory_limit() {
    let window = DamagedWindow::new();
    let fixture = &window.fixture;
    let refusals = || fixture.refusals.borrow().len();
    // Four bytes per pixel: all of the buffer takes 24000, the part 4800.
    window.show_part((10.0, 20.0, 40.0, 30.0));
    fixture.compositor.set_shm_memory_limit(10_000);
    fixture.settle();
    assert_shows(&fixture.toplevel("one").unwrap(), (40, 30), drawing_from(1, (10, 20)));
    assert_eq!(refusals(), 0);

    // What is left is room for another part of that size, but not for a third.
    let (other, _) = fixture.client_with_window("other", 40, 30, RED);
    let third = fixture.client();
    third.run(|state, qh| state.show(qh, "third", 40, 30, BLUE));
    fixture.wait("the refusal", || refusals() == 1);

    // A smaller part makes room for it, although the buffer stays.
    window.show_part((10.0, 20.0, 10.0, 10.0));
    fixture.wait_for_toplevel("third", |t| !t.views.is_empty());
    other.run(|state, _| state.close());
    third.run(|state, _| state.close());
    fixture.wait("the others to go", || fixture.toplevels.borrow().len() == 1);

    // All of the buffer does not fit, and a part does again, without a new buffer.
    window.client.run(|state, qh| {
        set_source(state, qh, NO_SOURCE);
        state.commit();
    });
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    assert_eq!(fixture.refusals.borrow().last().unwrap().reason, RefusalReason::MemoryLimit);
    window.client.run(|state, qh| {
        set_source(state, qh, (50.0, 10.0, 40.0, 30.0));
        state.commit();
    });
    let toplevel = fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    assert_shows(&toplevel, (40, 30), drawing_from(1, (50, 10)));

    // The limit of a single buffer is about all of it.
    window.client.run(|state, qh| {
        state.paint_pixels(qh, (20000, 60), Format::Argb8888, drawing(2), &[EVERYTHING]);
    });
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    assert_eq!(fixture.refusals.borrow().last().unwrap().reason, RefusalReason::TooLarge);
}

pub fn hostile_sources_end_only_the_client() {
    const FAR: f64 = 8388607.0;
    let (bad_value, outside) = (wp_viewport::Error::BadValue as u32, wp_viewport::Error::OutOfBuffer as u32);
    for (source, code) in [
        ((-1.0, 0.0, 10.0, 10.0), bad_value),
        ((0.0, 0.0, 0.0, 10.0), bad_value),
        ((0.0, 0.0, 10.0, -FAR), bad_value),
        ((0.0, 0.0, 100.5, 60.0), outside),
        ((100.0, 60.0, 1.0, 1.0), outside),
        ((FAR, FAR, FAR, FAR), outside),
        ((0.0, 0.0, FAR, FAR), outside),
        ((FAR, 0.0, 0.00390625, 0.00390625), outside),
    ] {
        for scale in [1, i32::MAX] {
            let scene = Scene::new();
            scene.hostile.run(move |state, qh| {
                state.surface().set_buffer_scale(scale);
                set_source(state, qh, source);
                state.paint_pixels(qh, (100, 60), Format::Argb8888, drawing(1), &[EVERYTHING]);
            });
            scene.expect_error("wp_viewport", code);
        }
    }

    // A source that was right until the buffer got smaller.
    let scene = Scene::new();
    scene.hostile.run(|state, qh| {
        set_source(state, qh, (150.0, 50.0, 50.0, 50.0));
        state.commit();
        state.paint_pixels(qh, (100, 60), Format::Argb8888, drawing(1), &[EVERYTHING]);
    });
    scene.expect_error("wp_viewport", outside);
}

/// A synchronized subsurface of 40 by 30 pixels with the first drawing, and its viewport.
fn window_with_subsurface() -> (DamagedWindow, WlSurface, wp_viewport::WpViewport) {
    let window = DamagedWindow::new();
    let (sender, receiver) = channel();
    window.client.run(move |state, qh| {
        let (surface, _) = state.subsurface_in(qh, state.surface(), (5, 6));
        state.attach_pixels(qh, &surface, (40, 30), drawing(1), (0, 0));
        let viewport = state.new_viewport(qh, &surface);
        surface.commit();
        state.commit();
        sender.send((surface, viewport)).unwrap();
    });
    window.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let (surface, viewport) = receiver.recv().unwrap();
    (window, surface, viewport)
}

/// Checks what the subsurface shows, and in which size.
#[track_caller]
fn assert_subsurface_shows(
    mut toplevel: Toplevel,
    size: (f32, f32),
    pixels: (i32, i32),
    expected: impl Fn(i32, i32) -> u32,
) {
    toplevel.views.remove(0);
    assert_eq!((toplevel.views[0].width, toplevel.views[0].height), size);
    assert_shows(&toplevel, pixels, expected);
}

/// smithay commits what is pending on a synchronized subsurface when the window commits.
pub fn uncommitted_state_of_a_subsurface_waits_for_its_commit() {
    let (window, surface, viewport) = window_with_subsurface();
    let fixture = &window.fixture;
    let shown = |title| fixture.wait_for_toplevel(title, |_| true);

    window.client.run(move |state, _| {
        viewport.set_source(12.0, 3.0, 5.0, 6.0);
        state.set_title("source");
        state.commit();
    });
    assert_subsurface_shows(shown("source"), (40.0, 30.0), (40, 30), drawing(1));

    let changed = surface.clone();
    window.client.run(move |state, qh| {
        state.attach_pixels(qh, &changed, (100, 60), drawing(2), (0, 0));
        state.set_title("buffer");
        state.commit();
    });
    assert_subsurface_shows(shown("buffer"), (40.0, 30.0), (40, 30), drawing(1));

    // All of it counts once it is committed.
    let changed = surface.clone();
    window.client.run(move |state, _| {
        changed.commit();
        state.set_title("committed");
        state.commit();
    });
    assert_subsurface_shows(shown("committed"), (5.0, 6.0), (5, 6), drawing_from(2, (12, 3)));
}

/// The scale counts together with a buffer, so there is one that is committed, but not with it.
pub fn uncommitted_scale_of_a_subsurface_waits_for_its_commit() {
    let (window, surface, _) = window_with_subsurface();
    let changed = surface.clone();
    window.client.run(move |state, qh| {
        state.attach_pixels(qh, &changed, (100, 60), drawing(2), (0, 0));
        changed.commit();
        changed.set_buffer_scale(2);
        changed.set_buffer_transform(Transform::_90);
        state.set_title("two");
        state.commit();
    });
    let toplevel = window.fixture.wait_for_toplevel("two", |_| true);
    assert_subsurface_shows(toplevel, (100.0, 60.0), (100, 60), drawing(2));

    window.client.run(move |state, qh| {
        state.attach_pixels(qh, &surface, (100, 60), drawing(3), (0, 0));
        surface.commit();
        state.set_title("three");
        state.commit();
    });
    let toplevel = window.fixture.wait_for_toplevel("three", |_| true);
    assert_eq!((toplevel.views[1].width, toplevel.views[1].height), (30.0, 50.0));
}

/// The source is outside of the buffer that is shown, and inside of the one that is to come.
pub fn preparing_a_larger_buffer_for_a_subsurface_is_no_error() {
    let (window, surface, viewport) = window_with_subsurface();
    window.client.run(move |state, qh| {
        viewport.set_source(100.0, 80.0, 20.0, 10.0);
        state.commit();
        state.attach_pixels(qh, &surface, (120, 90), drawing(2), (0, 0));
        state.commit();
        surface.commit();
        state.set_title("two");
        state.commit();
    });
    window.fixture.wait("the end of the commits", || {
        window.fixture.toplevel("two").is_some() || window.client.connection.protocol_error().is_some()
    });
    assert!(window.client.connection.protocol_error().is_none(), "{:?}", window.client.connection.protocol_error());
    let toplevel = window.fixture.toplevel("two").unwrap();
    assert_subsurface_shows(toplevel, (20.0, 10.0), (20, 10), drawing_from(2, (100, 80)));
}

/// Waits until the window has a title, or its client was disconnected, which must not be.
#[track_caller]
fn titled(window: &DamagedWindow, title: &str) -> Toplevel {
    let error = || window.client.connection.protocol_error();
    window.fixture.wait("the commit", || window.fixture.toplevel(title).is_some() || error().is_some());
    assert!(error().is_none(), "{:?}", error());
    window.fixture.toplevel(title).unwrap()
}

fn size_of_window(toplevel: &Toplevel) -> (f32, f32) {
    assert_eq!((toplevel.views[0].width, toplevel.views[0].height), (toplevel.width, toplevel.height));
    (toplevel.width, toplevel.height)
}

pub fn scale_changes_without_a_new_buffer() {
    let window = DamagedWindow::new();
    let image = window.fixture.toplevel("one").unwrap().views[0].image.clone();
    for (scale, title, size) in [(2, "two", (50.0, 30.0)), (4, "four", (25.0, 15.0)), (1, "again", (100.0, 60.0))] {
        window.client.run(move |state, _| {
            state.surface().set_buffer_scale(scale);
            // This commits.
            state.set_title(title);
        });
        let toplevel = titled(&window, title);
        assert_eq!(size_of_window(&toplevel), size);
        assert!(toplevel.views[0].image == image, "there is nothing to convert");
    }
}

/// With the scale from before, the source would be outside of the buffer.
pub fn scale_and_source_change_without_a_new_buffer() {
    let window = DamagedWindow::new();
    window.client.run(|state, _| state.surface().set_buffer_scale(2));
    assert_eq!(size_of_window(&window.paint(2, vec![EVERYTHING])), (50.0, 30.0));
    window.client.run(|state, qh| {
        state.surface().set_buffer_scale(1);
        state.window_viewport(qh).set_source(60.0, 40.0, 40.0, 20.0);
        state.set_title("one to one");
    });
    let toplevel = titled(&window, "one to one");
    assert_eq!(size_of_window(&toplevel), (40.0, 20.0));
    assert_shows(&toplevel, (40, 20), drawing_from(2, (60, 40)));

    window.client.run(|state, qh| {
        state.surface().set_buffer_scale(2);
        state.window_viewport(qh).set_source(30.0, 20.0, 20.0, 10.0);
        state.set_title("two to one");
    });
    let toplevel = titled(&window, "two to one");
    assert_eq!(size_of_window(&toplevel), (20.0, 10.0));
    assert_shows(&toplevel, (40, 20), drawing_from(2, (60, 40)));
}

pub fn scale_and_source_of_a_single_pixel_change_without_a_new_buffer() {
    let window = DamagedWindow::new();
    window.client.run(|state, qh| {
        state.surface().set_buffer_scale(2);
        state.window_viewport(qh).set_destination(80, 60);
        state.surface().attach(Some(&state.single_pixel_buffer(qh, BLUE)), 0, 0);
        state.set_title("pixel");
    });
    assert_eq!(size_of_window(&titled(&window, "pixel")), (80.0, 60.0));
    window.client.run(|state, qh| {
        state.surface().set_buffer_scale(1);
        state.window_viewport(qh).set_source(0.0, 0.0, 1.0, 1.0);
        state.set_title("all of it");
    });
    let toplevel = titled(&window, "all of it");
    assert_eq!(size_of_window(&toplevel), (80.0, 60.0));
    assert_shows(&toplevel, (1, 1), |_, _| BLUE);
}

pub fn scale_of_a_subsurface_changes_with_the_parent() {
    let (window, surface, _) = window_with_subsurface();
    window.client.run(move |state, _| {
        surface.set_buffer_scale(2);
        state.set_title("pending");
        // Waits for the next commit of the window.
        surface.commit();
    });
    let toplevel = titled(&window, "pending");
    window.fixture.settle();
    assert_subsurface_shows(toplevel, (40.0, 30.0), (40, 30), drawing(1));
    window.client.run(|state, _| state.set_title("two"));
    assert_subsurface_shows(titled(&window, "two"), (20.0, 15.0), (40, 30), drawing(1));
}

/// Attaches a drawing of 40 by 30 pixels to the subsurface, with damage that need not be true.
fn attach(state: &client::State, qh: &QueueHandle<client::State>, to: &WlSurface, number: u32, damage: &[Damage]) {
    let pixels = (0..40 * 30).flat_map(|i| drawing(number)(i % 40, i / 40).to_le_bytes()).collect();
    to.attach(Some(&state.buffer_of(qh, 40, 30, Format::Argb8888, pixels)), 0, 0);
    for damage in damage {
        match *damage {
            Damage::Buffer(x, y, width, height) => to.damage_buffer(x, y, width, height),
            Damage::Surface(x, y, width, height) => to.damage(x, y, width, height),
        }
    }
}

/// smithay takes the damage of all commits that waited for that of the last one. All damage here
/// is true, in the coordinates of its own commit.
pub fn damage_of_commits_that_waited_is_not_misplaced() {
    let (window, surface, viewport) = window_with_subsurface();
    let changed = surface.clone();
    window.client.run(move |state, qh| {
        attach(state, qh, &changed, 2, &[Damage::Surface(0, 0, 40, 30)]);
        changed.commit();
        viewport.set_destination(400, 300);
        changed.commit();
        state.set_title("viewport");
    });
    assert_subsurface_shows(titled(&window, "viewport"), (400.0, 300.0), (40, 30), drawing(2));

    // Two buffers, the last with little damage of its own.
    let (window, surface, _) = window_with_subsurface();
    window.client.run(move |state, qh| {
        surface.set_buffer_scale(2);
        attach(state, qh, &surface, 2, &[Damage::Surface(0, 0, 20, 15)]);
        surface.commit();
        surface.set_buffer_scale(1);
        attach(state, qh, &surface, 2, &[Damage::Surface(0, 0, 1, 1)]);
        surface.commit();
        state.set_title("scale");
    });
    assert_subsurface_shows(titled(&window, "scale"), (40.0, 30.0), (40, 30), drawing(2));
}

pub fn source_that_changes_back_while_it_waits_leaves_nothing_stale() {
    let (window, surface, viewport) = window_with_subsurface();
    // All that is on the surface is damaged, which leaves out what is not in the source.
    for (number, damage) in [(2, Some(Damage::Surface(0, 0, 10, 10))), (3, None)] {
        let (surface, viewport) = (surface.clone(), viewport.clone());
        window.client.run(move |state, qh| {
            viewport.set_source(0.0, 0.0, 10.0, 10.0);
            attach(state, qh, &surface, number, damage.as_slice());
            surface.commit();
            viewport.set_source(-1.0, -1.0, -1.0, -1.0);
            surface.commit();
            state.set_title(&format!("drawing {number}"));
        });
        let toplevel = titled(&window, &format!("drawing {number}"));
        assert_subsurface_shows(toplevel, (40.0, 30.0), (40, 30), drawing(number));
    }
}

/// Like a video. The damage is not true, so that it shows what is read from the buffer.
pub fn one_commit_that_waited_is_converted_by_its_damage() {
    let (window, surface, _) = window_with_subsurface();
    // The columns that were damaged so far, by the number of their drawing.
    let mut columns = [1; 40];
    for (step, number) in [2, 3, 4, 2, 3].into_iter().enumerate() {
        let (surface, title, left) = (surface.clone(), format!("frame {step}"), step as i32 * 5);
        let told = title.clone();
        window.client.run(move |state, qh| {
            attach(state, qh, &surface, number, &[Damage::Buffer(left, 0, 5, 30)]);
            surface.commit();
            state.set_title(&told);
            // smithay commits the subsurface again with each of these.
            state.commit();
            state.commit();
        });
        columns[left as usize..][..5].fill(number);
        let toplevel = titled(&window, &title);
        assert_subsurface_shows(toplevel, (40.0, 30.0), (40, 30), |x, y| drawing(columns[x as usize])(x, y));
    }
}
