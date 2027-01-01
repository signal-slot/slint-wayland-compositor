//! Clients with so many objects that it would take long to remove them, and others that stay
//! just below that. The limit is in `src/limits.rs`.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use wayland_client::backend::protocol::Message;
use wayland_client::backend::{Backend, ObjectData, ObjectId};
use wayland_client::protocol::wl_keyboard::WlKeyboard;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Proxy, QueueHandle};

use super::client::State;
use super::hostile_devices::ALLOCATED;
use super::hostile_limits::wait_until_handled;
use super::hostile_requests::Scene;
use super::Fixture;

const MAX_LISTED_OBJECTS: usize = 4096;
const MAX_UNREAD_DESCRIPTORS: usize = 128;

/// What a client with a window has: its surface, the seat, a pointer, a keyboard and the output.
const OF_THE_WINDOW: usize = 5;

type Destroy = Box<dyn FnOnce()>;

/// For objects whose events nobody wants: they are dropped as they are read. Every new keyboard
/// is sent the keymap in a file, and an event that waits in a queue keeps its file open. With the
/// client and the compositor in one process, those of thousands of keyboards would be more than
/// the usual limit of 1024 open files.
struct Discard;

impl ObjectData for Discard {
    fn event(self: Arc<Self>, _: &Backend, _: Message<ObjectId, std::os::fd::OwnedFd>) -> Option<Arc<dyn ObjectData>> {
        None
    }

    fn destroyed(&self, _: ObjectId) {}
}

/// Makes one more object, and returns what destroys it.
type Make = fn(&State, &QueueHandle<State>) -> Destroy;

/// How to make every kind of object that counts, with the interface of the request.
const KINDS: [(&str, Make); 6] = [
    ("wl_surface", |state, qh| {
        let surface = state.compositor().create_surface(qh, ());
        Box::new(move || surface.destroy())
    }),
    ("wl_seat", |state, qh| {
        let seat: WlSeat = state.bind_again(qh, 5);
        Box::new(move || seat.release())
    }),
    ("wl_seat", |state, qh| {
        let pointer = state.seat().get_pointer(qh, ());
        Box::new(move || pointer.release())
    }),
    ("wl_seat", |state, _| {
        let request = wl_seat::Request::GetKeyboard {};
        let keyboard: WlKeyboard = match state.seat().send_constructor(request, Arc::new(Discard)) {
            Ok(keyboard) => keyboard,
            // As what `get_keyboard()` returns once the client is disconnected.
            Err(_) => return Box::new(|| {}),
        };
        Box::new(move || keyboard.release())
    }),
    ("wl_seat", |state, qh| {
        let touch = state.seat().get_touch(qh, ());
        Box::new(move || touch.release())
    }),
    ("wl_output", |state, qh| {
        let output: WlOutput = state.bind_again(qh, 3);
        Box::new(move || output.release())
    }),
];

/// Does something this often. The compositor answers some requests, so what it says is read now
/// and then, or the connection would be full.
fn repeat(connection: &Connection, times: usize, mut what: impl FnMut()) {
    for i in 0..times {
        what();
        if i % 50 == 49 {
            wait_until_handled(connection);
        }
    }
}

pub fn as_many_as_allowed_and_one_more() {
    for (interface, make) in KINDS {
        let scene = Scene::new();
        scene.send(move |state, qh, connection| {
            repeat(connection, MAX_LISTED_OBJECTS - OF_THE_WINDOW, || drop(make(state, qh)));
        });
        assert!(scene.hostile.connection.backend().last_error().is_none(), "{interface}");
        scene.send_too_much(move |state, qh, _| drop(make(state, qh)));
        scene.expect_no_memory(interface);
    }
}

/// Makes keyboards whose events are dropped as they are read. All the requests fit into the
/// connection, so nothing is read before they are sent.
fn make_keyboards(state: &State, count: usize, release: bool) {
    for _ in 0..count {
        let request = wl_seat::Request::GetKeyboard {};
        let keyboard: WlKeyboard = state.seat().send_constructor(request, Arc::new(Discard)).unwrap();
        if release {
            keyboard.release();
        }
    }
}

/// Every new keyboard is sent a file descriptor, and the user can only have so many of them that
/// were not read. Releasing the keyboard does not take it back.
pub fn keyboards_whose_keymaps_are_not_read() {
    for release in [false, true] {
        let scene = Scene::new();
        scene.send_too_much(move |state, _, _| make_keyboards(state, MAX_UNREAD_DESCRIPTORS + 1, release));
        scene.expect_no_memory("wl_seat");
    }
}

/// What was read does not count, however much it was. The compositor sees that only when the client
/// has nothing else to read either, like a frame callback that has just come, so what is read in one
/// go is far less than the limit.
pub fn keyboards_whose_keymaps_are_read() {
    for release in [false, true] {
        let scene = Scene::new();
        scene.send(move |state, _, connection| {
            for _ in 0..16 {
                make_keyboards(state, MAX_UNREAD_DESCRIPTORS / 4, release);
                wait_until_handled(connection);
            }
        });
        scene.expect_not_disturbed();
    }
}

/// Objects that are gone do not count, however many there were.
pub fn made_and_destroyed_one_after_the_other() {
    let scene = Scene::new();
    for (_, make) in KINDS {
        scene.send(move |state, qh, connection| {
            repeat(connection, MAX_LISTED_OBJECTS + 100, || make(state, qh)());
        });
    }
    scene.expect_not_disturbed();
}

/// The same when all of them are there at once before they are destroyed.
pub fn made_and_destroyed_all_at_once() {
    let scene = Scene::new();
    for _ in 0..3 {
        scene.send(|state, qh, connection| {
            let mut surfaces = Vec::new();
            repeat(connection, MAX_LISTED_OBJECTS - OF_THE_WINDOW, || surfaces.push(KINDS[0].1(state, qh)));
            let mut surfaces = surfaces.into_iter();
            repeat(connection, MAX_LISTED_OBJECTS - OF_THE_WINDOW, || surfaces.next().unwrap()());
        });
    }
    scene.expect_not_disturbed();
}

/// Surfaces of several clients, whose ids are the same, go in any order: one by one, some with
/// their client, and while others are made. smithay lists them all, and what stays in a list
/// keeps the memory of its surface.
pub fn surfaces_of_several_clients() {
    const CLIENTS: usize = 3;
    const SURFACES: usize = 600;
    /// What a surface takes at the very least, on the side of the compositor.
    const BYTES: usize = 200;

    let fixture = Fixture::new();
    let round = || {
        let clients: Vec<_> = (0..CLIENTS).map(|_| fixture.client()).collect();
        for (which, client) in clients.iter().enumerate() {
            let connection = client.connection.clone();
            client.run(move |state, qh| {
                let make = || state.compositor().create_surface(qh, ());
                let mut surfaces = Vec::new();
                repeat(&connection, SURFACES, || surfaces.push(make()));
                match which {
                    0 => {}
                    1 => surfaces.reverse(),
                    // 7 and the number of surfaces have no common divisor.
                    _ => surfaces = (0..SURFACES).map(|i| surfaces[i * 7 % SURFACES].clone()).collect(),
                }
                // A third of them goes with the client.
                let mut going = surfaces.into_iter().take(SURFACES * 2 / 3);
                repeat(&connection, SURFACES / 3, || {
                    going.next().unwrap().destroy();
                    // Takes an id that was used before.
                    make().destroy();
                    going.next().unwrap().destroy();
                });
            });
        }
        // All of them have made their surfaces before the first one leaves.
        fixture.catch_up();
        clients.into_iter().rev().for_each(|client| fixture.disconnect(client));
    };
    // Whatever is only allocated once is there after some.
    (0..2).for_each(|_| round());
    let before = ALLOCATED.load(Ordering::Relaxed);
    const ROUNDS: usize = 4;
    (0..ROUNDS).for_each(|_| round());
    // Half of what would stay if those that go with their client were not taken out of the lists.
    let limit = before + ROUNDS * CLIENTS * SURFACES / 3 * BYTES / 2;
    fixture.wait("the memory of the surfaces to be freed", || ALLOCATED.load(Ordering::Relaxed) < limit);
}
