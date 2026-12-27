//! A window of one fixed size is not maximized for the UI.

use super::*;

type Size = (i32, i32);

/// Has the client commit a minimum and a maximum size, and waits until the compositor has seen
/// that commit, which also changes the size of the window.
fn limit(fixture: &Fixture, client: &Client, min: Size, max: Size) {
    client.run(move |state, _| {
        state.toplevel().set_min_size(min.0, min.1);
        state.toplevel().set_max_size(max.0, max.1);
        state.set_window_geometry(0, 0, 190, 90);
    });
    fixture.wait_for_toplevel("one", |t| t.width == 190.0);
}

fn is_told_maximized(client: &Client) -> bool {
    client.log(|log| log.configures.last().is_some_and(|c| c.2.contains(&STATE_MAXIMIZED)))
}

/// Asks for the window to be maximized and checks that nothing comes of it. The size asked for
/// after that gives the client a configure to wait for.
fn assert_ignored(fixture: &Fixture, client: &Client, id: u32) {
    fixture.compositor.set_maximized(id, true);
    assert!(!fixture.toplevel("one").unwrap().maximized);
    fixture.compositor.resize(id, 300.0, 200.0);
    fixture.wait("the size", || client.log(|log| log.configures.last().is_some_and(|c| (c.0, c.1) == (300, 200))));
    client.log(|log| {
        assert!(log.configures.iter().all(|c| !c.2.contains(&STATE_MAXIMIZED)), "{:?}", log.configures);
    });
    assert!(!fixture.toplevel("one").unwrap().maximized);
}

pub fn is_not_maximized_by_the_ui() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    limit(&fixture, &client, (200, 100), (200, 100));
    assert_ignored(&fixture, &client, toplevel.id);
}

pub fn needs_both_directions() {
    let limits: [(Size, Size); 6] = [
        ((0, 0), (0, 0)),
        ((200, 100), (400, 300)),
        ((200, 100), (200, 300)),
        ((200, 100), (400, 100)),
        ((200, 0), (200, 0)),
        ((0, 100), (0, 100)),
    ];
    for (min, max) in limits {
        let fixture = Fixture::new();
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        limit(&fixture, &client, min, max);
        fixture.compositor.set_maximized(toplevel.id, true);
        fixture.wait_for_toplevel("one", |t| t.maximized);
        fixture.wait(&format!("maximized with {min:?} to {max:?}"), || is_told_maximized(&client));
    }
}

pub fn client_that_asks_is_answered() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    limit(&fixture, &client, (200, 100), (200, 100));

    client.run(|state, _| state.toplevel().set_maximized());
    fixture.wait_for_toplevel("one", |t| t.maximized);
    fixture.wait("the configure", || is_told_maximized(&client));

    fixture.compositor.set_maximized(toplevel.id, false);
    fixture.wait_for_toplevel("one", |t| !t.maximized);
    fixture.wait("the state to end", || !is_told_maximized(&client));
}

pub fn while_maximized_can_end_it() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.set_maximized(toplevel.id, true);
    fixture.wait("the state", || is_told_maximized(&client));
    limit(&fixture, &client, (200, 100), (200, 100));

    fixture.compositor.set_maximized(toplevel.id, false);
    fixture.wait_for_toplevel("one", |t| !t.maximized);
    fixture.wait("the state to end", || !is_told_maximized(&client));
}
