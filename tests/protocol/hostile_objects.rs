//! Clients with so many objects that it would take long to remove them, and others that stay
//! just below that. The limit is in `src/limits.rs`.

use wayland_client::protocol::{wl_output::WlOutput, wl_seat::WlSeat};
use wayland_client::{Connection, QueueHandle};

use super::client::State;
use super::hostile_limits::wait_until_handled;
use super::hostile_requests::Scene;

const MAX_LISTED_OBJECTS: usize = 4096;

/// What a client with a window has: its surface, the seat, a pointer, a keyboard and the output.
const OF_THE_WINDOW: usize = 5;

type Destroy = Box<dyn FnOnce()>;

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
    ("wl_seat", |state, qh| {
        let keyboard = state.seat().get_keyboard(qh, ());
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
