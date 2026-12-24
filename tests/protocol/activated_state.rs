//! `activated` says what the compositor decided, also when clients do not commit anything for it.

use crate::client::Client;
use crate::{Fixture, BLUE, RED, STATE_ACTIVATED};

/// A client with a window that from now on acknowledges every configure and commits nothing.
fn client_that_only_acknowledges(fixture: &Fixture, title: &'static str, color: u32) -> (Client, u32) {
    let (client, toplevel) = fixture.client_with_window(title, 100, 100, color);
    // This waits for the client to have done so, before anything else configures it.
    fixture.run_at_once(&client, |state, _| state.draw_when_configured = false);
    (client, toplevel.id)
}

/// Checks that these windows are the active ones, right now and after the clients have had
/// their time to answer.
fn assert_active(fixture: &Fixture, expected: &[&str]) {
    let active = || {
        let toplevels = fixture.toplevels.borrow();
        toplevels.iter().filter(|t| t.activated).map(|t| t.title.clone()).collect::<Vec<_>>()
    };
    assert_eq!(active(), expected, "before the clients have answered");
    fixture.settle();
    assert_eq!(active(), expected, "after the clients have answered");
}

/// Whether the client was told last that its window is the active one.
fn is_told_active(client: &Client) -> bool {
    client.log(|log| log.configures.last().is_some_and(|(_, _, states)| states.contains(&STATE_ACTIVATED)))
}

pub fn follows_every_switch() {
    let fixture = Fixture::new();
    let (first, a) = client_that_only_acknowledges(&fixture, "a", RED);
    let (second, b) = client_that_only_acknowledges(&fixture, "b", BLUE);
    assert_active(&fixture, &[]);

    for (id, title) in [(a, "a"), (b, "b"), (a, "a")] {
        fixture.compositor.activate(id);
        assert_active(&fixture, &[title]);
        assert_eq!((is_told_active(&first), is_told_active(&second)), (id == a, id == b));
    }
}

pub fn goes_on_when_closed() {
    let fixture = Fixture::new();
    let (first, a) = client_that_only_acknowledges(&fixture, "a", RED);
    let (second, b) = client_that_only_acknowledges(&fixture, "b", BLUE);
    fixture.compositor.activate(a);
    fixture.compositor.activate(b);
    fixture.wait("the client to be told", || is_told_active(&second));

    second.run(|state, _| state.close());
    fixture.wait("\"b\" to be gone", || fixture.toplevel("b").is_none());
    assert_active(&fixture, &["a"]);
    assert!(is_told_active(&first) && first.log(|log| log.keyboard_focus));
}

pub fn ends_when_minimized() {
    let fixture = Fixture::new();
    let (client, id) = client_that_only_acknowledges(&fixture, "only", RED);
    fixture.compositor.activate(id);
    assert_active(&fixture, &["only"]);

    fixture.compositor.set_minimized(id, true);
    assert_active(&fixture, &[]);
    assert!(!is_told_active(&client));

    fixture.compositor.activate(id);
    assert_active(&fixture, &["only"]);
}
