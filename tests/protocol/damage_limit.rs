//! Commits with more damage rectangles than the compositor keeps, see `MAX_DAMAGE_RECTANGLES` in
//! `src/limits.rs`.

use std::sync::atomic::Ordering;

use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_shm::Format, wl_surface::WlSurface};

use super::client::{Client, Damage};
use super::hostile_devices::ALLOCATED;
use super::*;

const MAX_DAMAGE_RECTANGLES: usize = 4096;

/// Large enough that converting this many single pixels one by one is less work than all of it.
const SIZE: (i32, i32) = (400, 300);

/// Commits a new buffer with a color for every pixel and these damage rectangles, however many.
fn paint(client: &Client, size: (i32, i32), number: u32, damage: Vec<Damage>) {
    let connection = client.connection.clone();
    client.run(move |state, qh| {
        let color = drawing(number);
        let pixels = (0..size.0 * size.1).flat_map(|i| color(i % size.0, i / size.0).to_le_bytes()).collect();
        let buffer = state.buffer_of(qh, size.0, size.1, Format::Argb8888, pixels);
        let surface = state.surface();
        surface.attach(Some(&buffer), 0, 0);
        for (index, damage) in damage.iter().enumerate() {
            match *damage {
                Damage::Buffer(x, y, width, height) => surface.damage_buffer(x, y, width, height),
                Damage::Surface(x, y, width, height) => surface.damage(x, y, width, height),
            }
            // Before the buffer of 4 KiB is full: a request fails if it cannot be flushed.
            if index % 128 == 0 {
                flush(&connection);
            }
        }
        surface.commit();
        flush(&connection);
    });
}

/// Sends what there is to send, which can be more than the connection holds.
fn flush(connection: &wayland_client::Connection) {
    while let Err(WaylandError::Io(error)) = connection.flush() {
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The same pixel in the corner again and again.
fn corner(count: usize) -> Vec<Damage> {
    vec![Damage::Buffer(0, 0, 1, 1); count]
}

/// Paints the window and returns it once it shows a new image.
fn show(fixture: &Fixture, client: &Client, number: u32, damage: Vec<Damage>) -> Toplevel {
    let image = fixture.toplevel("one").expect("the window").views[0].image.clone();
    paint(client, SIZE, number, damage);
    fixture.wait_for_toplevel("one", |t| t.views[0].image != image)
}

pub fn up_to_the_limit_is_converted_alone_and_beyond_it_all_is() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", SIZE.0, SIZE.1, RED);
    let other = [(200, 150, 1, 1)];
    let pixel = Damage::Buffer(200, 150, 1, 1);

    // As many as are kept: nothing but what they name is read from the buffer.
    let mut damage = corner(MAX_DAMAGE_RECTANGLES - 1);
    damage.push(pixel);
    let toplevel = show(&fixture, &client, 1, damage);
    let named = |x, y| (x, y) == (0, 0) || within(&other, x, y);
    assert_shows(&toplevel, SIZE, move |x, y| if named(x, y) { drawing(1)(x, y) } else { RED });

    // One more, of either kind, and more after it: what none of those kept names is shown, too.
    for (number, extra) in [(2, pixel), (3, Damage::Surface(200, 150, 1, 1))] {
        let mut damage = corner(MAX_DAMAGE_RECTANGLES);
        damage.push(extra);
        damage.extend(corner(2 * MAX_DAMAGE_RECTANGLES));
        let toplevel = show(&fixture, &client, number, damage);
        assert_shows(&toplevel, SIZE, drawing(number));
    }

    // The next commit starts anew.
    let toplevel = show(&fixture, &client, 4, corner(1));
    assert_shows(&toplevel, SIZE, |x, y| if (x, y) == (0, 0) { drawing(4)(x, y) } else { drawing(3)(x, y) });
}

/// smithay puts the damage of all commits of a synchronized subsurface into one list until the
/// parent commits.
pub fn of_commits_that_wait_for_the_parent_does_not_pile_up() {
    const COMMITS: usize = 100;
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", SIZE.0, SIZE.1, RED);
    let (send, surfaces) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let (surface, _) = state.empty_subsurface(qh);
        state.attach_pixels(qh, &surface, SIZE, drawing(1), (0, 0));
        surface.commit();
        state.commit();
        send.send(surface).unwrap();
    });
    // The compositor has to run for the client to get there.
    let surface = RefCell::new(None);
    fixture.wait("the subsurface", || {
        let mut surface = surface.borrow_mut();
        *surface = surface.take().or_else(|| surfaces.try_recv().ok());
        surface.is_some()
    });
    let surface: WlSurface = surface.into_inner().unwrap();
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let image = toplevel.views[1].image.clone();
    fixture.settle();
    let before = ALLOCATED.load(Ordering::Relaxed);

    let connection = client.connection.clone();
    let waiting = surface.clone();
    client.run(move |state, qh| {
        state.attach_pixels(qh, &waiting, SIZE, drawing(2), (0, 0));
        for _ in 0..COMMITS {
            for index in 0..MAX_DAMAGE_RECTANGLES {
                waiting.damage_buffer(0, 0, 1, 1);
                if index % 128 == 0 {
                    flush(&connection);
                }
            }
            waiting.commit();
        }
        flush(&connection);
    });
    // This runs once the compositor has answered what came before.
    let (send, handled) = std::sync::mpsc::channel();
    client.run(move |_, _| send.send(()).unwrap());
    fixture.wait("the commits", || handled.try_recv().is_ok());
    fixture.settle();
    let kept = ALLOCATED.load(Ordering::Relaxed).saturating_sub(before);
    // All of them would be 8 MB.
    assert!(kept < 2_000_000, "{kept} bytes kept for commits that wait");

    client.run(|state, _| state.commit());
    let mut toplevel = fixture.wait_for_toplevel("one", |t| t.views[1].image != image);
    toplevel.views.remove(0);
    assert_shows(&toplevel, SIZE, drawing(2));
}

/// What is dropped is not kept until the commit comes either.
pub fn that_is_not_committed_does_not_pile_up() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", SIZE.0, SIZE.1, RED);
    fixture.settle();
    let before = ALLOCATED.load(Ordering::Relaxed);

    let connection = client.connection.clone();
    client.run(move |state, _| {
        for index in 0..100 * MAX_DAMAGE_RECTANGLES {
            state.surface().damage_buffer(0, 0, 1, 1);
            if index % 128 == 0 {
                flush(&connection);
            }
        }
        flush(&connection);
    });
    // This runs once the compositor has answered what came before.
    let (send, handled) = std::sync::mpsc::channel();
    client.run(move |_, _| send.send(()).unwrap());
    fixture.wait("the damage", || handled.try_recv().is_ok());
    fixture.settle();
    let kept = ALLOCATED.load(Ordering::Relaxed).saturating_sub(before);
    // All of it would be 8 MB.
    assert!(kept < 2_000_000, "{kept} bytes kept for damage that is not committed");
}
