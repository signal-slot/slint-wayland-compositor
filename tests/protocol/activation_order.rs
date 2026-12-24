//! Who is activated when the active window is minimized or closed.

use crate::client::Client;
use crate::{Fixture, BLUE, RED};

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
