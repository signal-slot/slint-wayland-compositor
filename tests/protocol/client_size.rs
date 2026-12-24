//! The size a configure names after the client has changed its size by itself.

use std::sync::mpsc::channel;

use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::Client;
use crate::{Fixture, BLUE, BTN_LEFT, RED, STATE_ACTIVATED, STATE_FULLSCREEN, STATE_MAXIMIZED, STATE_RESIZING};

fn configures(client: &Client) -> Vec<(i32, i32, Vec<u32>)> {
    client.log(|log| log.configures.clone())
}

/// The size and the states the client was told last.
fn last(client: &Client) -> ((i32, i32), Vec<u32>) {
    let (width, height, states) = configures(client).pop().expect("a configure");
    ((width, height), states)
}

// What a client is to do with the next configures is set with run_at_once(), which waits until it is.

/// Two windows, "one" of which is active and was resized to 300x150 by the UI.
fn resized_window(fixture: &Fixture) -> (Client, u32, Client, u32) {
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let (other, two) = fixture.client_with_window("two", 50, 50, BLUE);
    fixture.compositor.activate(one.id);
    fixture.compositor.resize(one.id, 300.0, 150.0);
    fixture.wait_for_toplevel("one", |t| (t.width, t.height) == (300.0, 150.0));
    fixture.settle();
    (client, one.id, other, two.id)
}

/// Has the client draw in a size nobody asked for.
fn paint(fixture: &Fixture, client: &Client, width: i32, height: i32) {
    client.run(move |state, qh| state.paint(qh, width, height, RED));
    fixture.wait_for_toplevel("one", |t| (t.width, t.height) == (width as f32, height as f32));
    fixture.settle();
}

pub fn of_a_grown_client_stays() {
    let fixture = Fixture::new();
    let (client, one, _other, two) = resized_window(&fixture);
    let before = configures(&client).len();
    paint(&fixture, &client, 330, 160);
    assert_eq!(configures(&client).len(), before, "the client is not told what it did itself");

    // Every change of a state repeats the size.
    fixture.compositor.activate(two);
    fixture.settle();
    assert_eq!(last(&client), ((330, 160), vec![]));
    fixture.compositor.activate(one);
    fixture.settle();
    assert_eq!(last(&client), ((330, 160), vec![STATE_ACTIVATED]));
    fixture.compositor.set_minimized(one, true);
    fixture.settle();
    assert_eq!(last(&client), ((330, 160), vec![]));
    assert_eq!(configures(&client).len(), before + 3, "one for each change");
    assert_eq!(fixture.toplevel("one").unwrap().width, 330.0);

    // It can go on like that, and become smaller.
    paint(&fixture, &client, 250, 120);
    fixture.compositor.activate(one);
    fixture.settle();
    assert_eq!(last(&client).0, (250, 120));
}

/// What counts is the window geometry, not the size of the surface with its shadow.
pub fn is_that_of_the_window_geometry() {
    let fixture = Fixture::new();
    let (client, _, _other, two) = resized_window(&fixture);
    client.run(|state, qh| {
        state.set_window_geometry(10, 10, 330, 160);
        state.paint(qh, 350, 180, RED);
    });
    fixture.wait_for_toplevel("one", |t| t.width == 330.0);
    fixture.compositor.activate(two);
    fixture.settle();
    assert_eq!(last(&client).0, (330, 160));
}

pub fn that_was_never_asked_for_is_left_to_the_client() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    paint(&fixture, &client, 330, 160);
    fixture.compositor.activate(one.id);
    fixture.settle();
    assert_eq!(last(&client), ((0, 0), vec![STATE_ACTIVATED]));
}

pub fn that_is_not_answered_is_still_sent() {
    let fixture = Fixture::new();
    let (client, one, _other, two) = resized_window(&fixture);
    paint(&fixture, &client, 330, 160);

    // The client draws on in a size of its own and has not seen the new one.
    fixture.run_at_once(&client, |state, _| state.ignore_configures = true);
    fixture.compositor.resize(one, 400.0, 200.0);
    paint(&fixture, &client, 340, 170);
    fixture.compositor.activate(two);
    fixture.settle();
    assert_eq!(last(&client), ((400, 200), vec![]));

    // The same if it has seen it, but the first thing it commits is still in the old size.
    fixture.run_at_once(&client, |state, _| {
        state.ignore_configures = false;
        state.follow_size = false;
    });
    fixture.compositor.resize(one, 500.0, 250.0);
    fixture.settle();
    assert_eq!(fixture.toplevel("one").unwrap().width, 340.0);
    fixture.compositor.activate(one);
    fixture.settle();
    assert_eq!(last(&client), ((500, 250), vec![STATE_ACTIVATED]));
}

pub fn of_a_maximized_or_fullscreen_window_stays() {
    let fixture = Fixture::new();
    let (client, one, _other, two) = resized_window(&fixture);
    let compositor = &fixture.compositor;
    type Set = fn(&slint_wayland_compositor::Compositor, u32, bool);
    let kinds: [(u32, Set); 2] = [
        (STATE_MAXIMIZED, |compositor, id, on| compositor.set_maximized(id, on)),
        (STATE_FULLSCREEN, |compositor, id, on| compositor.set_fullscreen(id, on)),
    ];
    for (state, set) in kinds {
        compositor.activate(one);
        set(compositor, one, true);
        compositor.resize(one, 640.0, 480.0);
        fixture.wait_for_toplevel("one", |t| t.width == 640.0);
        fixture.settle();

        // Whatever the client draws, this is what it is to fill.
        paint(&fixture, &client, 700, 500);
        compositor.activate(two);
        fixture.settle();
        assert_eq!(last(&client), ((640, 480), vec![state]));

        // A client that acknowledges being restored before it draws in the size for that still
        // has the large one.
        fixture.run_at_once(&client, |state, _| state.follow_size = false);
        set(compositor, one, false);
        compositor.resize(one, 300.0, 150.0);
        fixture.settle();
        compositor.activate(one);
        fixture.settle();
        assert_eq!(last(&client), ((300, 150), vec![STATE_ACTIVATED]));

        fixture.run_at_once(&client, |state, _| state.follow_size = true);
        paint(&fixture, &client, 300, 150);
        paint(&fixture, &client, 330, 160);
        compositor.activate(two);
        fixture.settle();
        assert_eq!(last(&client), ((330, 160), vec![]));
    }
}

pub fn follows_a_resize_by_the_pointer() {
    let fixture = Fixture::new();
    let (client, one, _other, two) = resized_window(&fixture);
    let compositor = &fixture.compositor;
    paint(&fixture, &client, 330, 160);

    compositor.pointer_motion(one, 320.0, 150.0);
    compositor.pointer_button(BTN_LEFT, true);
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    fixture.wait_for_toplevel("one", |t| t.resizing);
    compositor.resize_drag(one, 20.0, 10.0);
    fixture.wait_for_toplevel("one", |t| t.width == 350.0);
    assert_eq!(last(&client), ((350, 170), vec![STATE_ACTIVATED, STATE_RESIZING]));

    // The last size is told again when it ends, although the client has not drawn in it yet.
    fixture.run_at_once(&client, |state, _| state.follow_size = false);
    compositor.resize_drag(one, 50.0, 30.0);
    fixture.settle();
    compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert_eq!(last(&client), ((380, 190), vec![STATE_ACTIVATED]));
    compositor.activate(two);
    fixture.settle();
    assert_eq!(last(&client), ((380, 190), vec![]));

    paint(&fixture, &client, 380, 190);
    paint(&fixture, &client, 390, 200);
    compositor.activate(one);
    fixture.settle();
    assert_eq!(last(&client), ((390, 200), vec![STATE_ACTIVATED]));
}

/// The UI gets the size it asked for before, if the client has another one by now.
pub fn can_be_asked_for_again() {
    let fixture = Fixture::new();
    let (client, one, _other, _) = resized_window(&fixture);
    let before = configures(&client).len();
    fixture.compositor.resize(one, 300.0, 150.0);
    fixture.settle();
    assert_eq!(configures(&client).len(), before, "the client has this size");

    paint(&fixture, &client, 330, 160);
    fixture.compositor.resize(one, 300.0, 150.0);
    fixture.wait_for_toplevel("one", |t| t.width == 300.0);
    fixture.settle();
    assert_eq!(last(&client).0, (300, 150));
    assert_eq!(configures(&client).len(), before + 1);
}

/// Like a terminal that rounds to its cells, with a UI that asks for its size at every change.
pub fn that_the_client_rounds_is_asked_for_once() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    fixture.run_at_once(&client, |state, _| state.follow_size = false);
    let compositor = fixture.compositor.clone();
    let (changed, changes) = channel();
    fixture.compositor.set_event_handler(move |event| {
        if let slint_wayland_compositor::Event::ToplevelChanged(toplevel) = event {
            compositor.resize(toplevel.id, 300.0, 150.0);
            let _ = changed.send(toplevel.width);
        }
    });

    let before = configures(&client).len();
    fixture.compositor.resize(one.id, 300.0, 150.0);
    fixture.settle();
    assert_eq!(configures(&client).len(), before + 1);
    // The client draws in the size it makes of that. The first commit was still in the old one,
    // so this can be taken for a change of its own once, but not again and again.
    client.run(|state, qh| state.paint(qh, 296, 148, RED));
    fixture.settle();
    fixture.settle();
    let sent = configures(&client).len() - before;
    assert!(sent <= 2, "{sent} configures");
    assert_eq!(changes.try_iter().last(), Some(296.0));

    // From then on, nothing the client draws in this size leads to another one.
    for _ in 0..5 {
        client.run(|state, qh| state.paint(qh, 296, 148, BLUE));
        fixture.settle();
    }
    assert_eq!(configures(&client).len() - before, sent);

    // The handler has a handle to the compositor.
    fixture.compositor.set_event_handler(|_| {});
}

/// The same for one that answers with its rounded size right away, and a UI that asks once.
pub fn that_the_client_rounds_is_not_corrected() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    // The answer has the size and the acknowledgment in one commit.
    client.run(|state, qh| {
        state.follow_size = false;
        state.paint(qh, 296, 148, RED);
    });
    fixture.wait_for_toplevel("one", |t| t.width == 296.0);
    let before = configures(&client).len();
    fixture.compositor.resize(one.id, 300.0, 150.0);
    fixture.settle();
    assert_eq!(configures(&client).len(), before + 1);
    for _ in 0..5 {
        client.run(|state, qh| state.paint(qh, 296, 148, BLUE));
        fixture.settle();
        fixture.compositor.resize(one.id, 300.0, 150.0);
        fixture.settle();
    }
    assert_eq!(configures(&client).len(), before + 1, "nothing after the answer");
}

// Clients that have the size they are asked for, acknowledge that and draw nothing. What they
// commit next is not the answer, but a change of their own.

pub fn drawn_in_during_a_resize_needs_no_answer() {
    let fixture = Fixture::new();
    let (client, one, _other, two) = resized_window(&fixture);
    let compositor = &fixture.compositor;
    compositor.pointer_motion(one, 290.0, 140.0);
    compositor.pointer_button(BTN_LEFT, true);
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    fixture.wait_for_toplevel("one", |t| t.resizing);
    compositor.resize_drag(one, 20.0, 10.0);
    fixture.wait_for_toplevel("one", |t| (t.width, t.height) == (320.0, 160.0));
    fixture.settle();

    fixture.run_at_once(&client, |state, _| state.draw_when_configured = false);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert_eq!(last(&client), ((320, 160), vec![STATE_ACTIVATED]));
    paint(&fixture, &client, 400, 200);
    compositor.activate(two);
    fixture.settle();
    assert_eq!(last(&client), ((400, 200), vec![]));
}

pub fn drawn_in_before_it_is_asked_for_needs_no_answer() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let one = one.id;
    let compositor = &fixture.compositor;
    fixture.run_at_once(&client, |state, _| state.draw_when_configured = false);

    // No size was asked for before.
    compositor.resize(one, 200.0, 100.0);
    fixture.settle();
    assert_eq!(last(&client).0, (200, 100));
    paint(&fixture, &client, 330, 160);
    compositor.activate(one);
    fixture.settle();
    assert_eq!(last(&client), ((330, 160), vec![STATE_ACTIVATED]));

    // The client has answered another size with the one it is asked for then.
    compositor.resize(one, 300.0, 150.0);
    fixture.settle();
    paint(&fixture, &client, 296, 148);
    compositor.resize(one, 296.0, 148.0);
    fixture.settle();
    assert_eq!(last(&client).0, (296, 148));
    paint(&fixture, &client, 350, 170);
    compositor.set_minimized(one, true);
    fixture.settle();
    assert_eq!(last(&client), ((350, 170), vec![]));

    // It draws in the size by itself before it has seen that it is asked for it.
    fixture.run_at_once(&client, |state, _| state.ignore_configures = true);
    compositor.resize(one, 400.0, 200.0);
    paint(&fixture, &client, 400, 200);
    fixture.run_at_once(&client, |state, _| state.ignore_configures = false);
    compositor.activate(one);
    fixture.settle();
    assert_eq!(last(&client), ((400, 200), vec![STATE_ACTIVATED]));
    paint(&fixture, &client, 450, 220);
    compositor.set_minimized(one, true);
    fixture.settle();
    assert_eq!(last(&client), ((450, 220), vec![]));
}

pub fn drawn_in_while_maximized_needs_no_answer() {
    let fixture = Fixture::new();
    let (client, one, _other, two) = resized_window(&fixture);
    let compositor = &fixture.compositor;
    compositor.set_maximized(one, true);
    compositor.resize(one, 640.0, 480.0);
    fixture.wait_for_toplevel("one", |t| t.width == 640.0);
    fixture.settle();

    // The UI lets the window have the size it has.
    fixture.run_at_once(&client, |state, _| state.draw_when_configured = false);
    compositor.set_maximized(one, false);
    compositor.resize(one, 640.0, 480.0);
    fixture.settle();
    assert_eq!(last(&client), ((640, 480), vec![STATE_ACTIVATED]));
    paint(&fixture, &client, 700, 500);
    compositor.activate(two);
    fixture.settle();
    assert_eq!(last(&client), ((700, 500), vec![]));
}
