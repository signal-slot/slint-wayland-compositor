//! Who is activated when the active window is minimized or closed.

use std::sync::mpsc::{channel, Sender};

use crate::client::{Client, State};
use crate::{Fixture, BLUE, KEY_A, RED};

/// Waits until this window is the active one and its client has the keyboard.
fn wait_until_active(fixture: &Fixture, title: &str, client: &Client) {
    fixture.wait_for_toplevel(title, |t| t.activated);
    fixture.wait(&format!("the keyboard focus of {title:?}"), || client.log(|log| log.keyboard_focus));
}

/// Windows created in the order a, b, c and activated in the order c, a, b. Once b is put
/// aside, the one used before it is a, although c is newer.
fn a_follows(put_b_aside: impl FnOnce(&Fixture, &Client, u32)) {
    let fixture = Fixture::new();
    let (first, a) = fixture.client_with_window("a", 200, 100, RED);
    let (second, b) = fixture.client_with_window("b", 200, 100, BLUE);
    let (_third, c) = fixture.client_with_window("c", 200, 100, RED);
    for id in [c.id, a.id, b.id] {
        fixture.compositor.activate(id);
    }
    wait_until_active(&fixture, "b", &second);

    put_b_aside(&fixture, &second, b.id);
    wait_until_active(&fixture, "a", &first);
    assert!(!fixture.toplevel("c").unwrap().activated);
}

pub fn follows_a_minimized_window() {
    a_follows(|fixture, _, id| fixture.compositor.set_minimized(id, true));
}

pub fn follows_a_closed_window() {
    a_follows(|_, client, _| client.run(|state, _| state.close()));
}

/// A window the UI never activated comes after all that were, and is not forgotten.
pub fn ends_with_windows_never_activated() {
    let fixture = Fixture::new();
    let (first, a) = fixture.client_with_window("a", 200, 100, RED);
    let (second, b) = fixture.client_with_window("b", 200, 100, BLUE);
    let (third, _) = fixture.client_with_window("never", 200, 100, RED);
    fixture.compositor.activate(a.id);
    fixture.compositor.activate(b.id);
    wait_until_active(&fixture, "b", &second);

    fixture.compositor.set_minimized(b.id, true);
    wait_until_active(&fixture, "a", &first);
    fixture.compositor.set_minimized(a.id, true);
    wait_until_active(&fixture, "never", &third);
}

/// Keeps a client from reading and answering what the compositor tells it, until the returned
/// sender is used or dropped. It then does what `then` says before it reads anything.
fn stall(fixture: &Fixture, client: &Client, then: impl FnOnce(&mut State) + Send + 'static) -> Sender<()> {
    let (ready, is_ready) = channel();
    let (go, may_go) = channel::<()>();
    client.run(move |state, _| {
        ready.send(()).unwrap();
        let _ = may_go.recv();
        then(state);
    });
    fixture.wait("the client", || is_ready.try_recv().is_ok());
    go
}

fn assert_gets_the_keys(fixture: &Fixture, client: &Client) {
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
    fixture.wait("the keys", || client.log(|log| log.keys.len() == 2));
    assert_eq!(client.log(|log| log.keys.clone()), [(KEY_A, true), (KEY_A, false)]);
}

/// The window "b" is activated after "a", and goes before its client has answered that. The
/// window "c" is newer than "a", but was used before it.
fn a_follows_a_window_that_never_answered(
    then: impl FnOnce(&mut State) + Send + 'static,
    go_away: impl FnOnce(Client, Sender<()>) -> Option<Client>,
) {
    let fixture = Fixture::new();
    let (first, a) = fixture.client_with_window("a", 200, 100, RED);
    let (_third, c) = fixture.client_with_window("c", 200, 100, RED);
    let (second, b) = fixture.client_with_window("b", 200, 100, BLUE);
    fixture.compositor.activate(c.id);
    fixture.compositor.activate(a.id);
    wait_until_active(&fixture, "a", &first);

    let go = stall(&fixture, &second, then);
    fixture.compositor.activate(b.id);
    fixture.wait("the keyboard to leave \"a\"", || !first.log(|log| log.keyboard_focus));

    let _second = go_away(second, go);
    fixture.wait("\"b\" to be gone", || fixture.toplevel("b").is_none());
    wait_until_active(&fixture, "a", &first);
    assert!(!fixture.toplevel("c").unwrap().activated);
    assert_gets_the_keys(&fixture, &first);
}

pub fn follows_a_client_that_left_without_answering() {
    a_follows_a_window_that_never_answered(
        |_| {},
        |client, go| {
            // With its handle gone, the client closes the connection instead of reading on.
            drop(client);
            drop(go);
            None
        },
    );
}

pub fn follows_a_window_closed_before_it_answered() {
    a_follows_a_window_that_never_answered(State::close, |client, go| {
        go.send(()).unwrap();
        Some(client)
    });
}

/// The window "a" goes before its client has answered that "b" is the active one now.
pub fn stays_when_the_window_used_before_closes_without_answering() {
    let fixture = Fixture::new();
    let (first, a) = fixture.client_with_window("a", 200, 100, RED);
    let (second, b) = fixture.client_with_window("b", 200, 100, BLUE);
    let (third, c) = fixture.client_with_window("c", 200, 100, RED);
    fixture.compositor.activate(c.id);
    fixture.compositor.activate(a.id);
    wait_until_active(&fixture, "a", &first);

    let go = stall(&fixture, &first, State::close);
    fixture.compositor.activate(b.id);
    wait_until_active(&fixture, "b", &second);
    go.send(()).unwrap();
    fixture.wait("\"a\" to be gone", || fixture.toplevel("a").is_none());
    fixture.settle();

    assert!(fixture.toplevel("b").unwrap().activated);
    assert!(!fixture.toplevel("c").unwrap().activated);
    assert!(!third.log(|log| log.keyboard_focus));
    assert_gets_the_keys(&fixture, &second);
}

/// The window "a" is minimized with nothing else to activate, and goes before its client has
/// answered that. Nobody was active, so nobody takes its place.
pub fn activates_nothing_after_a_window_put_aside_closes_without_answering() {
    let fixture = Fixture::new();
    let (first, a) = fixture.client_with_window("a", 200, 100, RED);
    let (second, b) = fixture.client_with_window("b", 200, 100, BLUE);
    fixture.compositor.set_minimized(b.id, true);
    fixture.compositor.activate(a.id);
    wait_until_active(&fixture, "a", &first);

    let go = stall(&fixture, &first, State::close);
    fixture.compositor.set_minimized(a.id, true);
    fixture.compositor.set_minimized(b.id, false);
    go.send(()).unwrap();
    fixture.wait("\"a\" to be gone", || fixture.toplevel("a").is_none());
    fixture.settle();

    assert!(!fixture.toplevel("b").unwrap().activated);
    assert!(!second.log(|log| log.keyboard_focus));
}
