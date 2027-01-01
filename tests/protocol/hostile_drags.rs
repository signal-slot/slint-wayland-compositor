//! Drags that a client has no business starting, targets that keep changing what they would do with
//! what is dragged, and what the checks must leave alone.

use std::cell::RefCell;
use std::os::fd::AsFd;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use slint_wayland_compositor::Toplevel;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_offer::WlDataOffer;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::QueueHandle;

use crate::client::{Client, PointerEvent, State};
use crate::{drag_icon_geometry, run_event_loop_for, Fixture, BLUE, BTN_LEFT, RED};

/// Presses the button at a position of a window, and returns the serial its client got.
fn press_at(fixture: &Fixture, client: &Client, toplevel: &Toplevel, x: f32, y: f32) -> u32 {
    let events = client.log(|log| log.pointer.len());
    fixture.compositor.pointer_motion(toplevel.id, x, y);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    let pressed = PointerEvent::Button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer[events..].contains(&pressed)));
    ask(fixture, client, |state, _| state.button_serial())
}

/// Has a client do something and waits for what comes out of it.
fn ask<T: Send + 'static>(
    fixture: &Fixture,
    client: &Client,
    command: impl FnOnce(&mut State, &QueueHandle<State>) -> T + Send + 'static,
) -> T {
    let (send, answer) = channel();
    client.run(move |state, qh| send.send(command(state, qh)).unwrap());
    let result = RefCell::new(None);
    fixture.wait("the client", || {
        *result.borrow_mut() = answer.try_recv().ok();
        result.borrow().is_some()
    });
    result.into_inner().unwrap()
}

/// Releases the button and waits for the drag to end.
fn drop_it(fixture: &Fixture) {
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
}

/// Has a client ask for a drag from its window with this serial. Returns the surface that was to
/// be the icon.
fn ask_for_drag(fixture: &Fixture, client: &Client, serial: u32) -> WlSurface {
    ask(fixture, client, move |state, qh| {
        let (window, icon) = (state.surface().clone(), state.compositor().create_surface(qh, ()));
        state.start_drag_from(qh, "ignored", &window, Some(&icon), serial);
        icon
    })
}

/// A drag that is ignored leaves the surface of its icon without a role, so that it can be given
/// another one. For a surface that is an icon, this is a protocol error.
fn expect_no_role(fixture: &Fixture, client: &Client, icon: WlSurface) {
    client.run(move |state, qh| drop(state.make_subsurface(qh, &icon, state.surface())));
    fixture.settle();
    assert!(client.is_connected());
}

pub fn with_the_press_of_another_client() {
    let fixture = Fixture::new();
    let (victim, one) = fixture.client_with_window("one", 200, 100, RED);
    let (hostile, two) = fixture.client_with_window("two", 200, 100, BLUE);

    let serial = press_at(&fixture, &victim, &one, 10.0, 10.0);
    let icon = ask_for_drag(&fixture, &hostile, serial);
    fixture.settle();
    assert!(!fixture.drag.borrow().active);
    expect_no_role(&fixture, &hostile, icon);
    // The pointer is still with the client that got the press.
    assert_ne!(victim.log(|log| log.pointer.last().cloned()), Some(PointerEvent::Leave));

    // And it is the one that can use it.
    victim.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the drag", || fixture.drag.borrow().active);
    drop_it(&fixture);

    // With a press of its own, the other one can drag as well.
    press_at(&fixture, &hostile, &two, 10.0, 10.0);
    hostile.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the drag", || fixture.drag.borrow().active);
    drop_it(&fixture);
}

pub fn during_the_drag_of_another_client() {
    let fixture = Fixture::new();
    let (victim, one) = fixture.client_with_window("one", 200, 100, RED);
    let (hostile, _) = fixture.client_with_window("two", 200, 100, BLUE);

    let serial = press_at(&fixture, &victim, &one, 10.0, 10.0);
    victim.run(|state, qh| state.start_drag_with_icon(qh, "dragged", 40, 20, BLUE));
    fixture.wait("the icon", || fixture.drag.borrow().icon.is_some());
    let icon = ask_for_drag(&fixture, &hostile, serial);
    expect_drag_to_go_on(&fixture, &victim, &one);
    expect_no_role(&fixture, &hostile, icon);
}

/// Expects the drag with an icon of 40x20 to be the one that is going on, until it is dropped in
/// the window of its own client.
fn expect_drag_to_go_on(fixture: &Fixture, client: &Client, toplevel: &Toplevel) {
    fixture.settle();
    assert!(fixture.drag.borrow().active);
    assert_eq!(drag_icon_geometry(fixture), Some((0.0, 0.0, 40.0, 20.0)));
    fixture.compositor.pointer_motion(toplevel.id, 50.0, 60.0);
    fixture.wait("the drag over the window", || client.log(|log| !log.drag.is_empty()));
    // The client accepts what is dragged, and the compositor has to know before the drop.
    fixture.settle();
    drop_it(fixture);
    fixture.wait("the drop", || client.log(|log| !log.dropped.is_empty()));
    assert!(fixture.drag.borrow().icon.is_none());
    assert_eq!(client.log(|log| log.drag.clone()), ["enter 50 60", "drop", "leave"]);
    assert!(client.is_connected());
}

pub fn twice_with_one_press() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);

    let serial = press_at(&fixture, &client, &one, 10.0, 10.0);
    client.run(|state, qh| state.start_drag_with_icon(qh, "dragged", 40, 20, BLUE));
    fixture.wait("the icon", || fixture.drag.borrow().icon.is_some());
    let icon = ask_for_drag(&fixture, &client, serial);
    expect_drag_to_go_on(&fixture, &client, &one);
    expect_no_role(&fixture, &client, icon);

    // The next press is good for another drag.
    press_at(&fixture, &client, &one, 10.0, 10.0);
    client.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the next drag", || fixture.drag.borrow().active);
    drop_it(&fixture);
}

pub fn checks_let_subsurfaces_and_popups_drag() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);

    client.run(|state, qh| state.add_subsurface(qh, 0, 0, 200, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let serial = press_at(&fixture, &client, &one, 10.0, 10.0);
    client.run(move |state, qh| {
        let origin = state.subsurface().clone();
        state.start_drag_from(qh, "dragged", &origin, None, serial);
    });
    fixture.wait("the drag from the subsurface", || fixture.drag.borrow().active);
    drop_it(&fixture);

    client.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    let serial = press_at(&fixture, &client, &one, 30.0, 40.0);
    client.run(move |state, qh| {
        let origin = state.popup_surface().clone();
        state.start_drag_from(qh, "dragged", &origin, None, serial);
    });
    fixture.wait("the drag from the popup", || fixture.drag.borrow().active);
    drop_it(&fixture);

    // The popup may have closed by the time the client asks.
    let serial = press_at(&fixture, &client, &one, 30.0, 40.0);
    client.run(move |state, qh| {
        state.close_popup();
        let origin = state.surface().clone();
        state.start_drag_from(qh, "dragged", &origin, None, serial);
    });
    fixture.wait("the drag from the closed popup", || fixture.drag.borrow().active);
    drop_it(&fixture);
}

pub fn checks_let_the_pointer_leave_first() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let (_other, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let compositor = &fixture.compositor;
    compositor.set_item_position(one.id, 0.0, 0.0);
    compositor.set_item_position(two.id, 300.0, 0.0);

    press_at(&fixture, &client, &one, 10.0, 10.0);
    // Over the other window, which the UI reports to the one with the press.
    compositor.pointer_motion(one.id, 350.0, 50.0);
    compositor.pointer_leave();
    fixture.settle();
    client.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the drag", || fixture.drag.borrow().active);
    drop_it(&fixture);
}

/// How many events a client gets that it has not read (`MAX_REQUESTS` in `src/receive.rs`).
const MAX_UNREAD: usize = 256;
/// How often the target changes from copying to moving: 20000 changes, of which a connection holds
/// much less.
const CHANGES: usize = 10_000;
/// What the source is told about them.
const COPY: &str = "action 1";
const MOVE: &str = "action 2";

/// Something that can be copied and moved is dragged from the first of two windows over the second,
/// which copies it. Returns the source, the target and the window of the source.
fn drag_over_second(fixture: &Fixture) -> (Client, Client, Toplevel) {
    let (source, one) = fixture.client_with_window("one", 200, 100, RED);
    let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.set_item_position(one.id, 0.0, 0.0);
    fixture.compositor.set_item_position(two.id, 300.0, 0.0);
    press_at(fixture, &source, &one, 10.0, 10.0);
    source.run(|state, qh| {
        state.drag_actions = DndAction::Copy | DndAction::Move;
        state.start_drag(qh, "dragged");
    });
    fixture.wait("the drag", || fixture.drag.borrow().active);
    fixture.compositor.pointer_motion(one.id, 350.0, 60.0);
    fixture.wait("the action", || told(&source) == [COPY]);
    (source, target, one)
}

/// What the source of a drag was told, but for the types.
fn told(source: &Client) -> Vec<String> {
    source.log(|log| log.source.clone())
}

/// The source is not ended, and is told the last action once it reads, without another request.
pub fn actions_to_a_busy_source() {
    let fixture = Fixture::new();
    let (source, target, _) = drag_over_second(&fixture);
    let busy = fixture.keep_busy(&source);
    // It ends with moving.
    change_action_in_parts(&fixture, &target, |_| (), |_| ());
    drop(busy);
    fixture.wait("the source to read", || told(&source).len() >= MAX_UNREAD || !source.is_connected());
    fixture.settle();
    assert!(source.is_connected(), "the source of the drag is disconnected");
    let events = told(&source);
    assert_eq!(events.last().unwrap(), MOVE);
    assert!(events.len() <= MAX_UNREAD + 2, "{} events", events.len());

    // Whatever comes now is told again, and the drop works.
    target.run(|state, _| state.set_drag_action(DndAction::Copy));
    fixture.wait("another action", || told(&source).last().unwrap() == COPY);
    drop_it(&fixture);
    fixture.wait("the drop", || target.log(|log| log.dropped == ["dragged"]));
    fixture.wait("the end", || told(&source).last().unwrap() == "finished");
    assert!(target.is_connected());
}

/// The same with a source that only reads after the drop.
pub fn last_action_before_the_drop() {
    let fixture = Fixture::new();
    let (source, target, _) = drag_over_second(&fixture);
    let busy = fixture.keep_busy(&source);
    change_action_in_parts(&fixture, &target, |_| (), |_| ());
    drop_it(&fixture);
    // The compositor has the end of it before the source reads.
    fixture.wait("the drop", || target.log(|log| log.drag.iter().any(|event| event == "drop")));
    fixture.settle();
    drop(busy);
    fixture.wait("the end", || told(&source).last().unwrap() == "finished" || !source.is_connected());
    assert!(source.is_connected(), "the source of the drag is disconnected");
    let events = told(&source);
    assert_eq!(events[events.len() - 3..], [MOVE, "drop performed", "finished"]);
    // The target has used up what the source can be sent, so it was not asked for the text.
    fixture.wait("the answer", || target.log(|log| log.dropped == [""]));
    assert!(target.is_connected());
}

/// A target can still choose after the drop, as long as it has not finished.
pub fn actions_after_the_drop() {
    let fixture = Fixture::new();
    let (source, target, _) = drag_over_second(&fixture);
    // What the client does by itself about a drop would be all in one go, so it is done from here.
    let offer = keep_offer(&fixture, &target);
    let busy = fixture.keep_busy(&source);
    drop_it(&fixture);
    fixture.wait("the drop", || target.log(|log| log.drag.iter().any(|event| event == "drop")));
    let (_read, write) = std::io::pipe().expect("a pipe");
    change_action_in_parts(
        &fixture,
        &target,
        move |state| {
            offer.receive("text/plain;charset=utf-8".into(), write.as_fd());
            state.drag_offer = Some(offer);
        },
        |state| state.drag_offer.take().expect("a drag").finish(),
    );
    fixture.settle();
    drop(busy);
    fixture.wait("the end", || told(&source).last().unwrap() == "finished" || !source.is_connected());
    assert!(source.is_connected(), "the source of the drag is disconnected");
    let events = told(&source);
    assert_eq!(events[..2], [COPY, "drop performed"]);
    assert_eq!(events[events.len() - 2..], [MOVE, "finished"]);
    assert!(target.is_connected());
}

/// What a client said last while the drag was over it is not told once it is over another.
pub fn actions_of_a_window_that_is_left() {
    let fixture = Fixture::new();
    let (source, target, one) = drag_over_second(&fixture);
    let busy = fixture.keep_busy(&source);
    change_action_in_parts(&fixture, &target, |_| (), |_| ());
    // Over the window of the source, which copies.
    fixture.compositor.pointer_motion(one.id, 30.0, 40.0);
    drop(busy);
    fixture.wait("the drag over its own window", || {
        source.log(|log| log.drag.iter().any(|event| event.starts_with("enter 30"))) || !source.is_connected()
    });
    fixture.settle();
    assert!(source.is_connected(), "the source of the drag is disconnected");
    assert_eq!(told(&source).last().unwrap(), COPY);
    drop_it(&fixture);
    fixture.wait("the drop", || source.log(|log| log.dropped == ["dragged"]));
    assert!(target.log(|log| log.dropped.is_empty()));
}

/// Like `change_drag_action(CHANGES)` with `ask_at_length()`, but with a limit on each part: all of
/// it takes many round trips of the client, which take as long as the machine likes. What is to be
/// done `before` and `after` the changes is done in the same command.
fn change_action_in_parts(
    fixture: &Fixture,
    target: &Client,
    before: impl FnOnce(&mut State) + Send + 'static,
    after: impl FnOnce(&mut State) + Send + 'static,
) {
    const PART: usize = 100;
    let (send, done) = channel();
    target.run(move |state, _| {
        before(state);
        for _ in 0..CHANGES / PART {
            state.change_drag_action(PART);
            send.send(()).unwrap();
        }
        after(state);
        send.send(()).unwrap();
    });
    for _ in 0..CHANGES / PART + 1 {
        fixture.wait("the client to change the action", || done.try_recv().is_ok());
    }
}

/// Someone presses and releases a modifier, which some clients answer with every motion.
pub fn checks_let_the_action_change() {
    let fixture = Fixture::new();
    let (source, target, _) = drag_over_second(&fixture);
    // More often than what may be unread, but the source reads.
    let mut expected = vec![COPY];
    for _ in 0..MAX_UNREAD {
        for (action, event) in [(DndAction::Move, MOVE), (DndAction::Copy, COPY)] {
            target.run(move |state, _| (0..3).for_each(|_| state.set_drag_action(action)));
            expected.push(event);
            fixture.wait("the action", || told(&source).len() >= expected.len());
        }
    }
    target.run(|state, _| state.set_drag_action(DndAction::None));
    target.run(|state, _| state.set_drag_action(DndAction::Move));
    expected.extend(["action 0", MOVE]);
    fixture.wait("the action", || told(&source).len() >= expected.len());
    drop_it(&fixture);
    expected.extend(["drop performed", "finished"]);
    fixture.wait("the end", || told(&source).len() >= expected.len());
    assert_eq!(told(&source), expected);
    fixture.wait("the text", || target.log(|log| log.dropped == ["dragged"]));
}

/// Takes the offer from a client, which then does nothing by itself about a drop.
fn keep_offer(fixture: &Fixture, client: &Client) -> WlDataOffer {
    ask(fixture, client, |state, _| state.drag_offer.take().expect("a drag"))
}

/// A client may choose an action before it has read that the drag has left it. A source
/// that is told of a move deletes what another client only copied.
pub fn late_action_of_a_window_that_is_left() {
    let fixture = Fixture::new();
    let (source, target, one) = drag_over_second(&fixture);
    let (third, three) = fixture.client_with_window("three", 200, 100, RED);
    fixture.compositor.set_item_position(three.id, 600.0, 0.0);
    let offer = keep_offer(&fixture, &target);
    fixture.compositor.pointer_motion(one.id, 650.0, 60.0);
    fixture.wait("the drag over the third", || third.log(|log| !log.drag.is_empty()));
    fixture.settle();
    let before = told(&source);
    assert_eq!(before.last().unwrap(), COPY);

    target.run(move |_, _| offer.set_actions(DndAction::Move, DndAction::Move));
    fixture.settle();
    assert_eq!(told(&source), before);
    drop_it(&fixture);
    fixture.wait("the end", || told(&source).last().unwrap() == "finished");
    assert_eq!(told(&source)[before.len()..], ["drop performed", "finished"]);
    assert!(target.is_connected() && target.log(|log| log.dropped.is_empty()));
}

/// Like `ask()`, but waits as long as `Fixture::catch_up()`: 5 s can be too few for many requests
/// on a busy machine.
fn ask_at_length(client: &Client, command: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static) {
    let (send, done) = channel();
    client.run(move |state, qh| {
        command(state, qh);
        send.send(()).unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    while done.try_recv().is_err() {
        assert!(Instant::now() < deadline, "timed out waiting for the client");
        run_event_loop_for(Duration::from_millis(1));
    }
}

/// What the target chose last is what the source is told before the end, whichever it is and
/// whichever the source was told before it had too much to read.
pub fn last_action_before_the_end() {
    for (last, event) in [(DndAction::Copy, COPY), (DndAction::Move, MOVE)] {
        let fixture = Fixture::new();
        let (source, target, _) = drag_over_second(&fixture);
        let offer = keep_offer(&fixture, &target);
        let busy = fixture.keep_busy(&source);
        drop_it(&fixture);
        fixture.wait("the drop", || target.log(|log| log.drag.iter().any(|event| event == "drop")));
        let connection = target.connection.clone();
        ask_at_length(&target, move |_, _| {
            for _ in 0..MAX_UNREAD {
                offer.set_actions(DndAction::Copy, DndAction::Copy);
                offer.set_actions(DndAction::Move, DndAction::Move);
            }
            offer.set_actions(last, last);
            offer.finish();
            connection.roundtrip().expect("the target to be connected");
        });
        drop(busy);
        fixture.wait("the end", || told(&source).last().unwrap() == "finished" || !source.is_connected());
        assert!(source.is_connected(), "the source of the drag is disconnected");
        let events = told(&source);
        assert_eq!(events[events.len() - 2..], [event, "finished"]);
    }
}
