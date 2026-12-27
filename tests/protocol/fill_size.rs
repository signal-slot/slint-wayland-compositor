//! A window that is maximized or fills the screen is never told to be of size zero.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use wayland_client::{Connection, Dispatch};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};

use super::client::State;
use super::*;

/// Width, height and states of a configure.
type Configure = (i32, i32, Vec<u32>);

/// The size and the states of the maximized and fullscreen kind that a client was told last.
fn last_of(client: &Client) -> (i32, i32, bool, bool) {
    client.log(|log| log.configures.last().map(told).expect("a configure"))
}

fn told((width, height, states): &Configure) -> (i32, i32, bool, bool) {
    (*width, *height, states.contains(&STATE_MAXIMIZED), states.contains(&STATE_FULLSCREEN))
}

/// Waits until the client is told this, and checks that it was never told to fill anything at
/// size zero on the way.
fn wait_to_be_told(fixture: &Fixture, client: &Client, expected: (i32, i32, bool, bool)) {
    fixture.wait(&format!("a configure of {expected:?}"), || {
        client.log(|log| log.configures.last().is_some_and(|c| told(c) == expected))
    });
    // Another one could follow once the timer gives up on an answer of the UI.
    fixture.settle_for_ticks();
    assert_eq!(last_of(client), expected);
    client.log(|log| assert_sizes(&log.configures));
}

fn assert_sizes(configures: &[Configure]) {
    for configure in configures {
        let (width, height, maximized, fullscreen) = told(configure);
        assert!(!(maximized || fullscreen) || (width > 0 && height > 0), "{configures:?}");
    }
}

pub fn states_of_the_ui_come_with_the_current_size() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;

    compositor.set_maximized(toplevel.id, true);
    wait_to_be_told(&fixture, &client, (200, 100, true, false));
    compositor.set_maximized(toplevel.id, false);
    wait_to_be_told(&fixture, &client, (0, 0, false, false));

    compositor.set_fullscreen(toplevel.id, true);
    wait_to_be_told(&fixture, &client, (200, 100, false, true));
    compositor.set_fullscreen(toplevel.id, false);
    wait_to_be_told(&fixture, &client, (0, 0, false, false));
}

pub fn states_of_the_client_come_with_the_current_size() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);

    client.run(|state, _| state.toplevel().set_fullscreen(None));
    wait_to_be_told(&fixture, &client, (200, 100, false, true));
    client.run(|state, _| state.toplevel().unset_fullscreen());
    wait_to_be_told(&fixture, &client, (0, 0, false, false));

    client.run(|state, _| state.toplevel().set_maximized());
    wait_to_be_told(&fixture, &client, (200, 100, true, false));
    client.run(|state, _| state.toplevel().unset_maximized());
    wait_to_be_told(&fixture, &client, (0, 0, false, false));
}

/// The size stays as long as one of the two states does.
pub fn size_stays_while_one_state_is_left() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);

    client.run(|state, _| state.toplevel().set_maximized());
    wait_to_be_told(&fixture, &client, (200, 100, true, false));
    client.run(|state, _| state.toplevel().set_fullscreen(None));
    wait_to_be_told(&fixture, &client, (200, 100, true, true));
    client.run(|state, _| state.toplevel().unset_maximized());
    wait_to_be_told(&fixture, &client, (200, 100, false, true));
    client.run(|state, _| state.toplevel().unset_fullscreen());
    wait_to_be_told(&fixture, &client, (0, 0, false, false));
}

/// Notes the configures of a window that has no content, and so no size.
struct Unsized(Arc<Mutex<Vec<Configure>>>);

impl Dispatch<XdgToplevel, Unsized> for State {
    fn event(
        _: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        noted: &Unsized,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Configure { width, height, states } = event {
            let states = states.as_chunks::<4>().0.iter().map(|s| u32::from_ne_bytes(*s)).collect();
            noted.0.lock().unwrap().push((width, height, states));
        }
    }
}

pub fn states_before_the_first_size_come_with_that_of_the_output() {
    for fullscreen in [false, true] {
        let fixture = Fixture::new();
        fixture.compositor.set_output_size(800, 600);
        let client = fixture.client();
        let noted = Arc::new(Mutex::new(Vec::new()));
        let events = Unsized(noted.clone());
        let (made, is_made) = channel();
        client.run(move |state, qh| {
            let surface = state.compositor().create_surface(qh, ());
            let toplevel = state.xdg_surface_of(qh, &surface).get_toplevel(qh, events);
            if fullscreen {
                toplevel.set_fullscreen(None);
            } else {
                toplevel.set_maximized();
            }
            surface.commit();
            made.send(toplevel).unwrap();
        });
        fixture.wait("a configure", || !noted.lock().unwrap().is_empty());
        fixture.settle_for_ticks();
        let configures = noted.lock().unwrap().clone();
        assert_sizes(&configures);
        assert_eq!(told(configures.last().unwrap()), (800, 600, !fullscreen, fullscreen));

        // The window never had a size of the UI and is free to choose its own again.
        let toplevel: XdgToplevel = is_made.recv().unwrap();
        client.run(move |_, _| {
            if fullscreen {
                toplevel.unset_fullscreen();
            } else {
                toplevel.unset_maximized();
            }
        });
        fixture
            .wait("the state to end", || noted.lock().unwrap().last().is_some_and(|c| told(c) == (0, 0, false, false)));
    }
}

pub fn size_of_the_ui_wins() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);

    client.run(|state, _| state.toplevel().set_maximized());
    fixture.wait_for_toplevel("one", |t| t.maximized);
    fixture.compositor.resize(toplevel.id, 640.0, 480.0);
    fixture.wait_for_toplevel("one", |t| (t.width, t.height) == (640.0, 480.0));
    wait_to_be_told(&fixture, &client, (640, 480, true, false));

    // It is one the UI asked for, so it is not taken back.
    client.run(|state, _| state.toplevel().unset_maximized());
    wait_to_be_told(&fixture, &client, (640, 480, false, false));
}

/// A UI that leaves the size to the client does not have it told zero either.
pub fn no_size_of_the_ui_is_not_zero() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;

    compositor.set_maximized(toplevel.id, true);
    compositor.resize(toplevel.id, 640.0, 480.0);
    wait_to_be_told(&fixture, &client, (640, 480, true, false));
    fixture.wait_for_toplevel("one", |t| t.width == 640.0);
    compositor.resize(toplevel.id, 0.0, 0.0);
    wait_to_be_told(&fixture, &client, (640, 480, true, false));
    compositor.set_maximized(toplevel.id, false);
    wait_to_be_told(&fixture, &client, (0, 0, false, false));
}

/// A client can commit a size of its own along with the request, like Weston without the frame it
/// is about to drop. A UI saves the size it is told with the new state to go back to it, so that
/// has to be the one from before.
pub fn size_from_before_the_request_is_told_with_it() {
    for (fullscreen, answer) in [(false, true), (false, false), (true, true), (true, false)] {
        let fixture = Fixture::new();
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        // Every time the UI is told: the size, and whether the window is to fill anything.
        let told = Rc::new(RefCell::new(Vec::new()));
        let log = told.clone();
        fixture.compositor.set_event_handler(move |event| {
            if let Event::ToplevelChanged(t) = event {
                log.borrow_mut().push((t.width, t.height, t.maximized || t.fullscreen));
            }
        });
        fixture.settle();
        told.borrow_mut().clear();
        let before = (200.0, 100.0, true);
        let after = (180.0, 80.0, true);

        fixture.run_at_once(&client, move |state, _| {
            if fullscreen {
                state.toplevel().set_fullscreen(None);
            } else {
                state.toplevel().set_maximized();
            }
            state.set_window_geometry(0, 0, 180, 80);
        });
        fixture.wait("the state", || told.borrow().iter().any(|t| t.2));
        assert_eq!(told.borrow().iter().find(|t| t.2), Some(&before));
        if answer {
            fixture.compositor.resize(toplevel.id, 640.0, 480.0);
            assert_eq!(told.borrow().last(), Some(&before));
        }
        // What the client has made of it follows.
        fixture.wait("the size of the client", || told.borrow().last() == Some(&after));
        // The size from before is told until the second tick of the timer.
        fixture.settle_for_ticks();
        assert_eq!(told.borrow().last(), Some(&after));
    }
}
