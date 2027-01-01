//! Clients whose shared memory takes up the addresses of a 32-bit compositor. The compositor and
//! the clients of these tests are one process, but the clients do not map what they share. The
//! limits are in `src/limits.rs`.

use std::os::fd::{AsFd, FromRawFd, OwnedFd};

use wayland_client::protocol::{wl_shm::Format, wl_shm_pool::WlShmPool};
use wayland_client::QueueHandle;

use super::client::State;
use super::hostile_limits::wait_until_handled;
use super::hostile_requests::Scene;
use super::BLUE;

const MIB: i32 = 1 << 20;

/// Shared memory that is all zero, and takes memory only where it is looked at.
pub fn sparse_pool(state: &State, qh: &QueueHandle<State>, size: i32) -> WlShmPool {
    // SAFETY: plain libc calls on a file descriptor that is owned right away.
    let fd = unsafe {
        let fd = libc::memfd_create(c"test-sparse".as_ptr(), libc::MFD_CLOEXEC);
        assert!(fd >= 0, "memfd_create failed");
        assert_eq!(libc::ftruncate(fd, size as libc::off_t), 0, "ftruncate failed");
        OwnedFd::from_raw_fd(fd)
    };
    state.shm().create_pool(fd.as_fd(), size, qh, ())
}

/// The numbers of the files of such pools that this process has open, those of the compositor included.
#[cfg(target_pointer_width = "32")]
pub fn sparse_files() -> Vec<i32> {
    let files = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
    // Reading the link asks no filesystem.
    let is_sparse = |path: &std::path::Path| {
        std::fs::read_link(path).is_ok_and(|name| name.to_string_lossy().starts_with("/memfd:test-sparse"))
    };
    files
        .filter(|file| is_sparse(&file.path()))
        .map(|file| file.file_name().to_str().unwrap().parse().unwrap())
        .collect()
}

/// The sizes to fill the addresses with, down to what a thread or a small allocation needs.
#[cfg(target_pointer_width = "32")]
const SIZES: [i32; 6] = [512 * MIB, 64 * MIB, 8 * MIB, MIB, MIB / 4, MIB / 16];

/// Whether this process has as many addresses left in one piece.
#[cfg(target_pointer_width = "32")]
fn has_room_for(size: i32) -> bool {
    // SAFETY: a new mapping that nothing uses is made and removed.
    unsafe {
        let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
        let address = libc::mmap(std::ptr::null_mut(), size as usize, libc::PROT_NONE, flags, -1, 0);
        address != libc::MAP_FAILED && libc::munmap(address, size as usize) == 0
    }
}

/// One client maps all there is, which is not to keep others from being served.
#[cfg(target_pointer_width = "32")]
pub fn pools_that_take_all_addresses() {
    let scene = Scene::new();
    scene.send_too_much(|state, qh, connection| {
        for size in SIZES {
            while connection.backend().last_error().is_none() && has_room_for(size) {
                sparse_pool(state, qh, size);
                wait_until_handled(connection);
            }
        }
    });
    scene.expect_bystander_is_served();
    scene.expect_no_memory("wl_shm");
}

/// The same with one pool after the other growing.
#[cfg(target_pointer_width = "32")]
pub fn pools_that_grow_to_take_all_addresses() {
    let scene = Scene::new();
    scene.send_too_much(|state, qh, connection| {
        for size in SIZES {
            while connection.backend().last_error().is_none() && has_room_for(size) {
                // Has 4096 bytes behind it, which does not matter to who only maps it.
                state.resize_pool(qh, size);
                wait_until_handled(connection);
            }
        }
    });
    scene.expect_bystander_is_served();
    scene.expect_no_memory("wl_shm_pool");
}

/// Pools of what a desktop full of windows needs, two buffers of 3840x2160 for each of four.
pub fn pools_of_large_windows() {
    let scene = Scene::new();
    scene.send(|state, qh, connection| {
        for _ in 0..8 {
            sparse_pool(state, qh, 3840 * 2160 * 4);
            wait_until_handled(connection);
        }
    });
    scene.expect_not_disturbed();
    // What is gone does not count.
    scene.send(|state, qh, connection| {
        for _ in 0..40 {
            sparse_pool(state, qh, 128 * MIB).destroy();
            wait_until_handled(connection);
        }
    });
    scene.expect_not_disturbed();
}

/// What a client is ended for is not mapped, so it does not count towards what all clients have.
pub fn refused_pools_leave_room() {
    const SIZE: i32 = 400 * MIB;
    let read_only = |state: &State, qh: &QueueHandle<State>| {
        let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        state.shm().create_pool(file.as_fd(), SIZE, qh, ());
    };
    // The pool goes with its client, and so does the buffer that is refused.
    let bad_buffer = |state: &State, qh: &QueueHandle<State>| {
        sparse_pool(state, qh, SIZE).create_buffer(0, 100, 100, 1, Format::Argb8888, qh, ());
    };
    for request in [read_only as fn(&State, &QueueHandle<State>), bad_buffer] {
        let scene = Scene::new();
        // Together they would take more than there is for all clients.
        for title in ["one", "two", "three"] {
            let (client, _) = scene.fixture.client_with_window(title, 50, 50, BLUE);
            client.run(move |state, qh| request(state, qh));
            scene.fixture.wait("the client to be ended", || scene.fixture.toplevel(title).is_none());
        }
        scene.send(|state, qh, _| drop(sparse_pool(state, qh, SIZE)));
        scene.expect_not_disturbed();
    }
}

/// Only what a pool grows by counts, as clients can make one larger for every image they load.
pub fn pool_that_grows_counts_once() {
    let scene = Scene::new();
    scene.send(|state, qh, _| {
        let pool = sparse_pool(state, qh, 300 * MIB);
        (1..=20).for_each(|step| pool.resize((300 + step) * MIB));
    });
    scene.expect_not_disturbed();
}

/// Pools whose buffers are gone do not count, nor do those that smithay is still about to unmap.
pub fn pools_that_were_just_destroyed_leave_room() {
    for with_buffer in [true, false] {
        let scene = Scene::new();
        // All at once, so that the thread that unmaps them is behind.
        scene.send(move |state, qh, _| {
            for _ in 0..20 {
                let pool = sparse_pool(state, qh, 200 * MIB);
                if with_buffer {
                    state.small_buffer(qh, &pool).destroy();
                }
                pool.destroy();
            }
        });
        scene.expect_not_disturbed();
    }
}
