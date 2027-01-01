//! Frame callbacks that are never answered, because their surface is destroyed first.
//!
//! The compositor has to destroy them, or a client that stays would leave some behind with every
//! surface. That shows in the ids of its objects: an id is free again when the compositor says
//! that the object is gone.

use std::sync::{Arc, Mutex};

use wayland_client::protocol::{wl_callback::WlCallback, wl_surface::WlSurface};
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::client::State;
use crate::{Fixture, RED};

const ROUNDS: usize = 100;

/// What `wl_callback_destroy` of libwayland does, so that the client can use the id again.
fn forget(callback: WlCallback) {
    let backend = callback.backend().upgrade().expect("the connection");
    // wayland-client has no request for this: wl_callback has none.
    let _ = backend.destroy_object(&callback.id());
}

/// Asks for one callback that is applied, or waits for the parent, and one that is not
/// committed.
fn ask_twice(surface: &WlSurface, qh: &QueueHandle<State>) -> [WlCallback; 2] {
    let first = surface.frame(qh, ());
    surface.commit();
    [first, surface.frame(qh, ())]
}

fn surface_of_its_own(state: &mut State, qh: &QueueHandle<State>) {
    let surface = state.compositor().create_surface(qh, ());
    let callbacks = ask_twice(&surface, qh);
    surface.destroy();
    callbacks.into_iter().for_each(forget);
}

/// A subsurface is synchronized until it says otherwise, and the window does not commit.
fn synchronized_subsurface(state: &mut State, qh: &QueueHandle<State>) {
    let (surface, subsurface) = state.empty_subsurface(qh);
    let callbacks = ask_twice(&surface, qh);
    subsurface.destroy();
    surface.destroy();
    callbacks.into_iter().for_each(forget);
}

/// All of a commit, and not only one of them.
fn several_in_a_commit(state: &mut State, qh: &QueueHandle<State>) {
    let surface = state.compositor().create_surface(qh, ());
    let callbacks = [(); 3].map(|()| surface.frame(qh, ()));
    surface.commit();
    surface.destroy();
    callbacks.into_iter().for_each(forget);
}

fn ids_do_not_climb(round: fn(&mut State, &QueueHandle<State>)) {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    // The id of an object that is made after each round.
    let ids = Arc::new(Mutex::new(Vec::new()));
    for done in 1..=ROUNDS {
        let noted = ids.clone();
        let connection: Connection = client.connection.clone();
        client.run(move |state, qh| {
            round(state, qh);
            // Twice, so that everything the compositor says about the round has arrived.
            for _ in 0..2 {
                connection.roundtrip().expect("the compositor");
            }
            let region = state.compositor().create_region(qh, ());
            noted.lock().unwrap().push(region.id().protocol_id());
            region.destroy();
        });
        fixture.wait("the round", || ids.lock().unwrap().len() == done);
    }
    let ids = ids.lock().unwrap();
    // The first rounds may still find their level.
    let (early, last) = (ids[9], ids[ROUNDS - 1]);
    assert!(last <= early + 10, "ids climb from {early} to {last}");
}

pub fn go_with_a_surface() {
    ids_do_not_climb(surface_of_its_own);
}

pub fn go_with_a_synchronized_subsurface() {
    ids_do_not_climb(synchronized_subsurface);
}

pub fn go_when_there_are_several_in_a_commit() {
    ids_do_not_climb(several_in_a_commit);
}

/// The surfaces of a client that leaves go in any order, its callbacks before or after them.
pub fn go_with_a_client() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        // So that there are free ids below the surfaces, which the callbacks then get.
        let regions: Vec<_> = (0..4).map(|_| state.compositor().create_region(qh, ())).collect();
        let surface = state.compositor().create_surface(qh, ());
        ask_twice(&surface, qh);
        let (subsurface, _) = state.empty_subsurface(qh);
        ask_twice(&subsurface, qh);
        regions.iter().for_each(|region| region.destroy());
    });
    let (again, _) = fixture.client_with_window("two", 50, 50, RED);
    client.run(|state, qh| {
        let surface = state.compositor().create_surface(qh, ());
        ask_twice(&surface, qh);
    });
    drop(client);
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    assert!(again.is_connected());
    let (_third, _) = fixture.client_with_window("three", 50, 50, RED);
}
