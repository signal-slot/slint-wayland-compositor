//! Clients that make many devices for the clipboard and the primary selection, and leave them
//! behind when they disconnect. The limit is in `src/limits.rs`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use wayland_client::QueueHandle;

use super::client::State;
use super::hostile_requests::Scene;
use super::{Fixture, BLUE, RED};

/// How many devices of both kinds a client can have (`MAX_SELECTION_DEVICES`).
const MAX_SELECTION_DEVICES: usize = 256;
/// How many of them a client of these tests can make: it has one of each kind already.
const MORE_DEVICES: usize = MAX_SELECTION_DEVICES - 2;

/// Counts the bytes this process has allocated. What smithay remembers cannot be seen from
/// outside, but it takes memory.
struct CountingAllocator;

pub static ALLOCATED: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

// SAFETY: everything is left to the allocator of the system. `realloc()` and `alloc_zeroed()`
// call these two by default.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let memory = unsafe { System.alloc(layout) };
        if !memory.is_null() {
            ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed);
        }
        memory
    }

    unsafe fn dealloc(&self, memory: *mut u8, layout: Layout) {
        ALLOCATED.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(memory, layout) }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Clipboard,
    Primary,
    Both,
}

const KINDS: [(Kind, &str); 3] = [
    (Kind::Clipboard, "wl_data_device_manager"),
    (Kind::Primary, "zwp_primary_selection_device_manager_v1"),
    // The last one it makes is for the primary selection.
    (Kind::Both, "zwp_primary_selection_device_manager_v1"),
];

fn make_devices(state: &State, qh: &QueueHandle<State>, count: usize, kind: Kind, release: bool) {
    for i in 1..=count {
        if matches!(kind, Kind::Clipboard) || matches!(kind, Kind::Both) && i % 2 == 0 {
            let device = state.another_data_device(qh);
            if release {
                device.release();
            }
        } else {
            let device = state.another_primary_device(qh);
            if release {
                device.destroy();
            }
        }
    }
}

pub fn of_clients_that_left_are_forgotten() {
    const CLIENTS: usize = 20;
    /// What a device takes at the very least, on the side of the compositor.
    const BYTES: usize = 100;

    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 50, 50, RED);
    let (second, two) = fixture.client_with_window("two", 50, 50, BLUE);
    let visit = || {
        let (visitor, _) = fixture.client_with_window("visitor", 50, 50, RED);
        // The window changes its size when the compositor has handled what came before.
        visitor.run(|state, qh| {
            make_devices(state, qh, MORE_DEVICES, Kind::Both, false);
            state.paint(qh, 60, 60, RED);
        });
        fixture.wait_for_toplevel("visitor", |t| t.width == 60.0);
        drop(visitor);
        fixture.wait("the visitor to leave", || fixture.toplevel("visitor").is_none());
    };
    // Whatever is only allocated once is there after some. The devices of the last visitor are
    // remembered until somebody makes another one, here and at the end.
    (0..3).for_each(|_| visit());
    let before = ALLOCATED.load(Ordering::Relaxed);
    (0..CLIENTS).for_each(|_| visit());
    // The threads of the visitors may still be about to end.
    let limit = before + CLIENTS * MORE_DEVICES * BYTES / 2;
    fixture.wait("the memory of the devices to be freed", || ALLOCATED.load(Ordering::Relaxed) < limit);

    // The devices of those that stayed are still known.
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    first.run(|state, qh| {
        state.copy(qh, "copied");
        state.select(qh, "selected");
    });
    fixture.wait("the own selections", || first.log(|log| !log.clipboard.is_empty() && !log.primary.is_empty()));
    fixture.compositor.activate(two.id);
    fixture.wait("the selections", || second.log(|log| !log.clipboard.is_empty() && !log.primary.is_empty()));
}

pub fn beyond_the_limit() {
    for (kind, interface) in KINDS {
        let scene = Scene::new();
        scene.send(move |state, qh, _| make_devices(state, qh, MORE_DEVICES, kind, false));
        scene.expect_not_disturbed();
        scene.send_too_much(move |state, qh, _| make_devices(state, qh, 1, kind, false));
        scene.expect_no_memory(interface);
    }
}

pub fn that_were_released_do_not_count() {
    for (kind, _) in KINDS {
        let scene = Scene::new();
        scene.send(move |state, qh, _| make_devices(state, qh, 3 * MORE_DEVICES, kind, true));
        scene.send(move |state, qh, _| make_devices(state, qh, MORE_DEVICES, kind, false));
        scene.expect_not_disturbed();
    }
}
