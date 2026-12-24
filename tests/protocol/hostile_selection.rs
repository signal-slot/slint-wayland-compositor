//! Clients that offer more MIME types than another client could be told about.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wayland_client::backend::WaylandError;
use wayland_client::{Connection, QueueHandle};

use super::client::{Client, State};
use super::{run_event_loop_for, Fixture, BLUE, BTN_LEFT, RED};

/// How many types of a source the compositor passes on (`MAX_TYPES` in `src/selection.rs`).
const MAX_TYPES: usize = 256;
/// How many bytes they can take together (`MAX_BYTES` there).
const MAX_BYTES: usize = 16 * 1024;

/// More than a connection can hold.
fn thousands_of_long_types() -> Vec<String> {
    (0..4000).map(|i| format!("application/x-{i}-{}", "x".repeat(1000))).collect()
}

/// A roundtrip of a client that has just sent more than its connection holds, which can find
/// it still full.
fn roundtrip(connection: &Connection) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut result = connection.roundtrip().map(drop);
    while let Err(WaylandError::Io(error)) = &result {
        if error.kind() != std::io::ErrorKind::WouldBlock {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for the compositor to read what was sent");
        std::thread::sleep(Duration::from_millis(1));
        // Not another roundtrip before all of the last one is sent: each adds a request to the
        // buffer of libwayland, which gives up on the connection when that is full as well.
        result = connection.flush().and_then(|()| connection.roundtrip().map(drop));
    }
    result.expect("an answer of the compositor");
}

/// Has a client offer these types in addition to that of the text with what it does, and
/// returns when the compositor has got all of it.
fn offer_types(
    client: &Client,
    types: Vec<String>,
    offer: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static,
) {
    let connection = client.connection.clone();
    let arrived = Arc::new(AtomicBool::new(false));
    let done = arrived.clone();
    client.run(move |state, qh| {
        state.more_types = types;
        offer(state, qh);
        roundtrip(&connection);
        done.store(true, Ordering::Relaxed);
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while !arrived.load(Ordering::Relaxed) {
        assert!(Instant::now() < deadline, "timed out waiting for the types to be offered");
        run_event_loop_for(Duration::from_millis(5));
    }
}

/// Keeps a client from reading what it is told for a while, so that all of it has to fit into
/// its connection.
fn keep_busy(client: &Client) {
    client.run(|_, _| std::thread::sleep(Duration::from_millis(300)));
    run_event_loop_for(Duration::from_millis(50));
}

/// Two clients with a window each, of which the first one has the keyboard.
fn two_clients(fixture: &Fixture) -> (Client, Client, u32, u32) {
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    (first, second, one.id, two.id)
}

pub fn hostile_clipboard_leaves_the_next_client_connected() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    offer_types(&first, thousands_of_long_types(), |state, qh| state.copy(qh, "from one"));

    keep_busy(&second);
    fixture.compositor.activate(two);
    // What was offered first is still good.
    fixture.wait("the text to arrive", || second.log(|log| !log.clipboard.is_empty()));
    assert_eq!(second.log(|log| log.clipboard.clone()), ["from one"]);
    let bytes: usize = second.log(|log| log.offered_types.iter().map(String::len).sum());
    assert!((MAX_BYTES / 2..=MAX_BYTES).contains(&bytes), "{bytes} bytes of types");
    fixture.settle();
    assert!(first.is_connected() && second.is_connected());
}

pub fn hostile_primary_selection_leaves_the_next_client_connected() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    offer_types(&first, thousands_of_long_types(), |state, qh| state.select(qh, "selected in one"));

    keep_busy(&second);
    fixture.compositor.activate(two);
    fixture.wait("the text to arrive", || second.log(|log| !log.primary.is_empty()));
    assert_eq!(second.log(|log| log.primary.clone()), ["selected in one"]);
    fixture.settle();
    assert!(first.is_connected() && second.is_connected());
}

pub fn hostile_drag_leaves_its_target_connected() {
    let fixture = Fixture::new();
    let (first, second, one, two) = two_clients(&fixture);
    let compositor = &fixture.compositor;
    compositor.set_item_position(one, 0.0, 0.0);
    compositor.set_item_position(two, 300.0, 0.0);
    compositor.pointer_motion(one, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || first.log(|log| log.pointer.len() == 2));
    offer_types(&first, thousands_of_long_types(), |state, qh| state.start_drag(qh, "dragged"));

    keep_busy(&second);
    compositor.pointer_motion(one, 350.0, 60.0);
    fixture.wait("the drag over the target", || second.log(|log| !log.drag.is_empty()));
    fixture.settle();
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || second.log(|log| !log.dropped.is_empty()));
    assert_eq!(second.log(|log| log.dropped.clone()), ["dragged"]);
    assert!(first.is_connected() && second.is_connected());
}

/// The limit is on each source, and what is within it arrives as it was offered.
pub fn hostile_number_of_types_is_cut_for_each_source() {
    let fixture = Fixture::new();
    let (first, second, one, two) = two_clients(&fixture);
    let many: Vec<String> = (0..1000).map(|i| format!("x/{i}")).collect();
    offer_types(&first, many.clone(), |state, qh| state.copy(qh, "many"));
    fixture.compositor.activate(two);
    fixture.wait("the text to arrive", || second.log(|log| !log.clipboard.is_empty()));
    let offered = second.log(|log| log.offered_types.clone());
    // The first one is that of the text.
    assert_eq!(offered.len(), MAX_TYPES);
    assert_eq!(offered[1..], many[..MAX_TYPES - 1]);

    // As many and as long as those of an office program, from the same client.
    fixture.compositor.activate(one);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    let usual: Vec<String> = (0..60).map(|i| format!("application/x-office-{i};name=\"{}\"", "x".repeat(60))).collect();
    offer_types(&first, usual.clone(), |state, qh| state.copy(qh, "usual"));
    fixture.compositor.activate(two);
    fixture.wait("the second text to arrive", || second.log(|log| log.clipboard.len() == 2));
    assert_eq!(second.log(|log| log.offered_types[MAX_TYPES + 1..].to_vec()), usual);
}
