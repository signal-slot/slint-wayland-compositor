//! Clients that ask for the data of another client while that does not read what it is sent.

use std::sync::mpsc::{channel, Sender};

use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::{Connection, Dispatch, QueueHandle};

use super::client::{self, Client, PointerEvent};
use super::{Fixture, BLUE, BTN_LEFT, RED};

/// How many requests a client gets that it has not read (`MAX_REQUESTS` in `src/receive.rs`).
const MAX_REQUESTS: usize = 256;
/// More than a connection holds, which is about 3100 with the usual size of a socket.
const TOO_MANY: usize = 5000;
/// The type the test client always offers.
const TEXT: &str = "text/plain;charset=utf-8";

/// Two clients with a window each, next to each other. The first one has the keyboard.
fn two_clients(fixture: &Fixture) -> (Client, Client, u32, u32) {
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    fixture.compositor.set_item_position(one.id, 0.0, 0.0);
    fixture.compositor.set_item_position(two.id, 300.0, 0.0);
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    (first, second, one.id, two.id)
}

/// Told when the sync of `answer_pings()` is done.
impl Dispatch<WlCallback, Sender<()>> for client::State {
    fn event(
        _: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        done: &Sender<()>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            // The test may have stopped waiting.
            let _ = done.send(());
        }
    }
}

/// Waits until the compositor has a client's answer to every ping it sent. Until then, what the
/// client was sent after a ping still counts against its limit.
///
/// A sync on the queue of the client's events is done after the client has answered the pings sent
/// before. The next one reaches the compositor behind that answer. One answer can bring one more
/// ping, for what was sent after the first: the third round follows the answer to that one.
fn answer_pings(fixture: &Fixture, client: &Client) {
    for _ in 0..3 {
        let (done, is_done) = channel();
        let display = client.connection.display();
        client.run(move |_, qh| {
            display.sync(qh, done);
        });
        fixture.wait("the client to have its events", || is_done.try_recv().is_ok());
    }
}

/// Keeps a client from reading until the sender is dropped.
fn keep_busy(fixture: &Fixture, client: &Client) -> Sender<()> {
    let (go, wait) = channel::<()>();
    let (busy, is_busy) = channel();
    client.run(move |_, _| {
        busy.send(()).unwrap();
        let _ = wait.recv();
    });
    fixture.wait("the client to be busy", || is_busy.try_recv().is_ok());
    go
}

/// Waits until a client has done everything it was told to before, and the compositor has read
/// all of its requests.
fn finish(fixture: &Fixture, client: &Client) {
    let (done, is_done) = channel();
    let connection = client.connection.clone();
    client.run(move |_, _| {
        connection.roundtrip().expect("the client to be connected");
        done.send(()).unwrap();
    });
    fixture.wait("the client to be done", || is_done.try_recv().is_ok());
}

/// Lets the source go on after it was asked too often, and expects it to still be there and to
/// have been asked as often as it can be.
fn expect_alive(fixture: &Fixture, source: &Client, busy: Sender<()>, asked_before: usize) {
    drop(busy);
    fixture.wait("the requests", || source.log(|log| log.asked >= asked_before + MAX_REQUESTS));
    fixture.settle();
    assert_eq!(source.log(|log| log.asked) - asked_before, MAX_REQUESTS);
    assert!(source.is_connected());
}

pub fn clipboard() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    first.run(|state, qh| state.copy(qh, "from one"));
    finish(&fixture, &first);
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.clipboard == ["from one"]));
    fixture.settle();

    answer_pings(&fixture, &first);
    let asked = first.log(|log| log.asked);
    let busy = keep_busy(&fixture, &first);
    second.run(|state, _| state.ask_for_clipboard(TOO_MANY));
    finish(&fixture, &second);
    expect_alive(&fixture, &first, busy, asked);

    // It has read all of it, so it can be asked again.
    second.run(|state, _| state.paste_as(vec![TEXT.into()]));
    fixture.wait("the text once more", || second.log(|log| log.clipboard == ["from one", "from one"]));
    assert!(second.is_connected());
}

pub fn primary_selection() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    first.run(|state, qh| state.select(qh, "selected in one"));
    finish(&fixture, &first);
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.primary == ["selected in one"]));
    fixture.settle();

    answer_pings(&fixture, &first);
    let asked = first.log(|log| log.asked);
    let busy = keep_busy(&fixture, &first);
    second.run(|state, _| state.ask_for_primary(TOO_MANY));
    finish(&fixture, &second);
    expect_alive(&fixture, &first, busy, asked);
    assert!(second.is_connected());
}

/// Drags something from the first window over the second.
fn drag(fixture: &Fixture, first: &Client, second: &Client, one: u32) {
    let compositor = &fixture.compositor;
    compositor.pointer_motion(one, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || first.log(|log| log.pointer.last() == Some(&PointerEvent::Button(BTN_LEFT, true))));
    first.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the drag", || fixture.drag.borrow().active);
    drag_over(fixture, second, one);
}

fn drag_over(fixture: &Fixture, second: &Client, one: u32) {
    let entered =
        |client: &Client| client.log(|log| log.drag.iter().filter(|event| event.starts_with("enter")).count());
    let before = entered(second);
    fixture.compositor.pointer_motion(one, 350.0, 60.0);
    fixture.wait("the drag over the target", || entered(second) > before);
    // Without its answer to that, a drop would be cancelled.
    finish(fixture, second);
}

pub fn drag_before_the_drop() {
    let fixture = Fixture::new();
    let (first, second, one, _) = two_clients(&fixture);
    drag(&fixture, &first, &second, one);
    // Whenever the drag comes back there is a new offer, which has a limit as well.
    fixture.compositor.pointer_motion(one, 200.0, 60.0);
    drag_over(&fixture, &second, one);
    fixture.settle();
    // The source was told which type the target takes, which counts like a request until it has
    // answered the ping.
    answer_pings(&fixture, &first);

    let busy = keep_busy(&fixture, &first);
    second.run(|state, _| state.ask_for_drag(TOO_MANY));
    finish(&fixture, &second);
    expect_alive(&fixture, &first, busy, 0);

    // The drop still works.
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || second.log(|log| log.dropped == ["dragged"]));
    assert!(second.is_connected());
}

pub fn drop_of_a_drag() {
    let fixture = Fixture::new();
    let (first, second, one, _) = two_clients(&fixture);
    // The second drag ends over the same surface as the first.
    drag(&fixture, &first, &second, one);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the first drop", || second.log(|log| log.dropped == ["dragged"]));
    drag(&fixture, &first, &second, one);
    fixture.settle();

    second.run(|state, _| state.requests_on_drop = TOO_MANY);
    finish(&fixture, &second);
    answer_pings(&fixture, &first);
    let asked = first.log(|log| log.asked);
    let busy = keep_busy(&fixture, &first);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || second.log(|log| log.drag.iter().filter(|event| *event == "drop").count() == 2));
    finish(&fixture, &second);
    expect_alive(&fixture, &first, busy, asked);
    assert!(second.is_connected());
}

/// Every type there can be is read once from a client that is busy just then, whatever it was
/// asked for before.
pub fn every_type_of_a_busy_client() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    let mut types: Vec<String> = (1..MAX_REQUESTS).map(|i| format!("application/x-office-{i}")).collect();
    let offered = types.clone();
    first.run(move |state, qh| {
        state.more_types = offered;
        state.copy(qh, "x");
    });
    types.push(TEXT.into());
    finish(&fixture, &first);
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.clipboard.len() == 1));
    second.run(|state, _| state.paste_as(vec![TEXT.into(); 100]));
    fixture.wait("the answers", || second.log(|log| log.clipboard.len() == 101));
    fixture.settle();
    answer_pings(&fixture, &first);

    let busy = keep_busy(&fixture, &first);
    second.run(move |state, _| state.paste_as(types));
    finish(&fixture, &second);
    drop(busy);
    fixture.wait("all of them", || second.log(|log| log.clipboard.len() == 101 + MAX_REQUESTS));
    assert!(second.log(|log| log.clipboard.iter().all(|text| text == "x")));
}

/// There is no limit on how often a client that reads can be asked.
pub fn again_and_again() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    first.run(|state, qh| state.copy(qh, "x"));
    finish(&fixture, &first);
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.clipboard.len() == 1));
    for round in 1..=20 {
        second.run(|state, _| state.paste_as(vec![TEXT.into(); 60]));
        fixture.wait("the answers", || second.log(|log| log.clipboard.len() == 1 + 60 * round));
    }
    assert!(second.log(|log| log.clipboard.iter().all(|text| text == "x")));
}

/// Few requests are too much for a connection as well if each of them names a long type.
pub fn long_type() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    // A message can have 4096 bytes.
    let long = "x".repeat(4000);
    let offered = long.clone();
    first.run(move |state, qh| {
        state.more_types = vec![offered];
        state.copy(qh, "x");
    });
    finish(&fixture, &first);
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.clipboard.len() == 1));
    fixture.settle();

    let asked = first.log(|log| log.asked);
    let busy = keep_busy(&fixture, &first);
    // More than a connection holds, which is about 200 KiB, and fewer than `MAX_REQUESTS`.
    for _ in 0..12 {
        let types = vec![long.clone(); 20];
        second.run(move |state, _| state.paste_as(types));
        finish(&fixture, &second);
    }
    drop(busy);
    // All that were not refused take 16 KiB together.
    fixture.wait("the requests", || first.log(|log| log.asked >= asked + 4) || !first.is_connected());
    assert!(first.is_connected(), "the client that was busy is disconnected");
    fixture.settle();
    assert_eq!(first.log(|log| log.asked) - asked, 4);
    assert!(second.is_connected());
}
