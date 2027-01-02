//! What broken code for content in shared memory got past the other tests: memory that counts on for
//! what is not shown anymore, buffers that are refused, and opaque regions that hardly change.

use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::sync::atomic::Ordering;

use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::QueueHandle;

use crate::client::{Client, State};
use crate::hostile_devices::ALLOCATED;
use crate::hostile_limits::wait_until_handled;
use crate::{assert_shows, drawing, BufferRefusal, DamagedWindow, Fixture, RefusalReason, BLUE, RED};

/// Wider than anything that is shown, in 80000 bytes.
const TOO_WIDE: (i32, i32) = (20000, 1);

/// A window of 100 by 100, and room for one like it. That of a second client was refused.
fn one_of_two() -> (Fixture, Client, Client) {
    let fixture = Fixture::new();
    fixture.compositor.set_shm_memory_limit(50_000);
    let (first, _) = fixture.client_with_window("one", 100, 100, RED);
    let second = fixture.client();
    second.run(|state, qh| state.show(qh, "two", 100, 100, BLUE));
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    assert!(fixture.toplevel("two").is_none());
    (fixture, first, second)
}

pub fn a_window_that_is_hidden_makes_room() {
    let (fixture, first, _second) = one_of_two();
    first.run(|state, _| {
        state.withhold_content();
        state.surface().attach(None, 0, 0);
        state.commit();
    });
    // Its client does nothing for that.
    fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    assert!(fixture.toplevel("one").is_none());
}

pub fn a_window_that_gets_too_large_makes_room() {
    let (fixture, first, _second) = one_of_two();
    first.run(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, RED));
    fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    assert!(fixture.toplevel("one").is_none());
}

pub fn a_limit_that_is_just_met_refuses_nothing() {
    let fixture = Fixture::new();
    let (_small, _) = fixture.client_with_window("small", 50, 50, RED);
    let (_large, _) = fixture.client_with_window("large", 100, 100, BLUE);
    let image = fixture.toplevel("large").unwrap().views[0].image.clone();
    fixture.compositor.set_shm_memory_limit(50_000);
    fixture.settle();
    // One that was refused and found room at once again would have another image.
    assert_eq!(*fixture.refusals.borrow(), []);
    assert!(fixture.toplevel("large").unwrap().views[0].image == image);

    // One byte less, and the large one goes.
    fixture.compositor.set_shm_memory_limit(49_999);
    fixture.wait("the large window to go", || fixture.toplevel("large").is_none());
    assert!(fixture.toplevel("small").is_some());
}

/// Commits a buffer of 100 by 100 in the window, of whose memory only the first half is there.
fn paint_with_half_the_memory(state: &State, qh: &QueueHandle<State>) {
    const SIZE: i32 = 100 * 100 * 4;
    // SAFETY: plain libc calls on a file descriptor that is owned right away.
    #[allow(clippy::useless_conversion)] // `off_t` is wider than `i32` on 64-bit targets only.
    let fd = unsafe {
        let fd = libc::memfd_create(c"test-half".as_ptr(), libc::MFD_CLOEXEC);
        assert!(fd >= 0, "memfd_create failed");
        assert_eq!(libc::ftruncate(fd, (SIZE / 2).into()), 0, "ftruncate failed");
        OwnedFd::from_raw_fd(fd)
    };
    let pool = state.bind_again::<WlShm>(qh, 1).create_pool(fd.as_fd(), SIZE, qh, ());
    let buffer = pool.create_buffer(0, 100, 100, 400, Format::Argb8888, qh, ());
    state.surface().attach(Some(&buffer), 0, 0);
    state.surface().damage_buffer(0, 0, 100, 100);
    state.surface().commit();
}

/// As [`crate::refusals::a_buffer_that_cannot_be_read_is_not_said_to_lack_room`] has it for one
/// without any memory.
pub fn a_buffer_that_can_be_read_in_part_is_not_said_to_lack_room() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 100, 100, RED);
    fixture.compositor.set_shm_memory_limit(1000);
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    fixture.refusals.borrow_mut().clear();

    // The client is ended for it, and must not read about that before it is looked at.
    let (go_on, may_go_on) = std::sync::mpsc::channel::<()>();
    let connection = client.connection.clone();
    client.run(move |state, qh| {
        paint_with_half_the_memory(state, qh);
        connection.flush().unwrap();
        let _ = may_go_on.recv();
    });
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    let unreadable = BufferRefusal { toplevel: Some(one.id), reason: RefusalReason::TooLarge };
    assert_eq!(*fixture.refusals.borrow(), [unreadable]);
    go_on.send(()).unwrap();
    fixture.wait("the client to be disconnected", || !client.is_connected());
}

/// A client can have as many surfaces refused as it likes, one after the other.
pub fn nothing_is_kept_for_refused_surfaces_that_are_gone() {
    const SURFACES: usize = 400;
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    let refuse = |count: usize| {
        let connection = client.connection.clone();
        let before = fixture.refusals.borrow().len();
        client.run(move |state, qh| {
            let buffer = state.buffer(qh, TOO_WIDE.0, TOO_WIDE.1, RED);
            for _ in 0..count {
                let surface = state.compositor().create_surface(qh, ());
                surface.attach(Some(&buffer), 0, 0);
                surface.commit();
                // Not all in one go, or the surface is gone before it is looked at.
                wait_until_handled(&connection);
                surface.destroy();
            }
            buffer.destroy();
        });
        fixture.wait("the refusals", || fixture.refusals.borrow().len() == before + count);
        fixture.refusals.borrow_mut().clear();
        fixture.settle();
    };
    // Whatever is only allocated once is there after some.
    refuse(SURFACES);
    let before = ALLOCATED.load(Ordering::Relaxed);
    refuse(SURFACES);
    let kept = ALLOCATED.load(Ordering::Relaxed).saturating_sub(before);
    println!("{kept} bytes kept for {SURFACES} surfaces");
    assert!(kept < SURFACES * 200, "{kept} bytes kept for {SURFACES} surfaces");
}

/// Position and size of a rectangle, and whether it is added or subtracted.
type Part = (bool, (i32, i32, i32, i32));

/// Regions of as many rectangles as the one before, of which a single value differs, and no new
/// buffer: the window becomes opaque and transparent again with that.
pub fn an_opaque_region_that_hardly_changes_counts_without_a_new_buffer() {
    const ALL: (i32, i32, i32, i32) = (0, 0, 100, 60);
    const PIXEL: (i32, i32, i32, i32) = (50, 30, 1, 1);
    // What of the two is not opaque all over, and what is.
    let pairs: [[&[Part]; 2]; 5] = [
        [&[(true, ALL), (false, PIXEL)], &[(true, ALL), (true, PIXEL)]],
        [&[(true, (1, 0, 100, 60))], &[(true, ALL)]],
        [&[(true, (0, 1, 100, 60))], &[(true, ALL)]],
        [&[(true, (0, 0, 99, 60))], &[(true, ALL)]],
        [&[(true, (0, 0, 100, 59))], &[(true, ALL)]],
    ];
    let clear = |x, y| drawing(2)(x, y) & 0x00ffffff;
    let solid = |x, y| drawing(2)(x, y) | 0xff000000;
    for [partly, wholly] in pairs {
        let window = DamagedWindow::new();
        let commit = |parts: &'static [Part], with_buffer: bool| {
            let before = window.fixture.toplevel("one").expect("the window").views[0].image.clone();
            window.client.run(move |state, qh| {
                let region = state.compositor().create_region(qh, ());
                for &(is_added, (x, y, width, height)) in parts {
                    if is_added {
                        region.add(x, y, width, height);
                    } else {
                        region.subtract(x, y, width, height);
                    }
                }
                state.surface().set_opaque_region(Some(&region));
                region.destroy();
                if with_buffer {
                    state.paint_and_destroy(qh, DamagedWindow::SIZE, clear);
                } else {
                    state.commit();
                }
            });
            window.fixture.wait_for_toplevel("one", |t| t.views[0].image != before)
        };
        assert_shows(&commit(partly, true), DamagedWindow::SIZE, clear);
        assert_shows(&commit(wholly, false), DamagedWindow::SIZE, solid);
        assert_shows(&commit(partly, false), DamagedWindow::SIZE, clear);
    }
}
