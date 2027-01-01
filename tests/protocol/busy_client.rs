//! Clients that do not read for a while, because they load something or are stopped, while the
//! user goes on.

use std::sync::mpsc::channel;
use std::time::Duration;

use slint_wayland_compositor::Toplevel;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent};
use crate::{run_event_loop_for, Fixture, BLUE, BTN_LEFT, KEY_A, RED};

/// More of anything than a connection holds, which is less than 500.
const MANY: usize = 3000;
const CONTROL: &str = "\u{11}";
const KEY_LEFTCTRL: u32 = 29;

/// A client whose window has the pointer and the keyboard.
fn client_in_use(fixture: &Fixture) -> (Client, Toplevel) {
    let (client, toplevel) = fixture.client_with_window("busy", 400, 300, RED);
    fixture.compositor.activate(toplevel.id);
    fixture.compositor.pointer_motion(toplevel.id, 5.0, 5.0);
    fixture.wait("the focus", || client.log(|log| log.keyboard_focus && !log.pointer.is_empty()));
    (client, toplevel)
}

/// The timer of the compositor gets to run now and then, as it does when a user moves the mouse.
fn many_times(mut action: impl FnMut(f32)) {
    for n in 0..MANY {
        action((n % 200) as f32);
        if n % 100 == 0 {
            run_event_loop_for(Duration::from_millis(1));
        }
    }
}

fn wait_for_pointer(fixture: &Fixture, client: &Client, last: PointerEvent) {
    fixture.wait(&format!("{last:?}"), || client.log(|log| log.pointer.last() == Some(&last)));
}

fn scrolled(events: &[PointerEvent]) -> f64 {
    events.iter().map(|event| if let PointerEvent::Axis(0, distance) = event { *distance } else { 0.0 }).sum()
}

fn last_motion(events: &[PointerEvent]) -> Option<&PointerEvent> {
    events.iter().rfind(|event| matches!(event, PointerEvent::Motion(..)))
}

pub fn catches_up_with_everything() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);
    let busy = fixture.keep_busy(&client);
    many_times(|step| compositor.pointer_motion(toplevel.id, 10.0 + step, 20.0));
    many_times(|_| compositor.pointer_axis(0.0, -60.0));
    many_times(|step| compositor.resize(toplevel.id, 300.0 + step, 200.0));
    many_times(|step| {
        compositor.pointer_motion(toplevel.id, 10.0 + step, 20.0);
        compositor.pointer_axis(0.0, -60.0);
        compositor.resize(toplevel.id, 300.0 + step, 200.0);
    });
    compositor.pointer_motion(toplevel.id, 33.0, 44.0);
    compositor.resize(toplevel.id, 333.0, 222.0);

    drop(busy);
    fixture.wait_for_toplevel("busy", |t| (t.width, t.height) == (333.0, 222.0));
    let all = (2 * MANY) as f64 * 15.0;
    fixture.wait("all of the scrolling", || client.log(|log| scrolled(&log.pointer) == all));
    client.log(|log| {
        assert_eq!(last_motion(&log.pointer), Some(&PointerEvent::Motion(33.0, 44.0)));
        assert_eq!(log.configures.last().map(|c| (c.0, c.1)), Some((333, 222)));
        assert!(log.pointer.len() + log.configures.len() < 500, "{} and {}", log.pointer.len(), log.configures.len());
    });

    // Nothing is held back from now on.
    let before = client.log(|log| log.pointer.len());
    for x in 0..5 {
        compositor.pointer_motion(toplevel.id, x as f32, 8.0);
    }
    wait_for_pointer(&fixture, &client, PointerEvent::Motion(4.0, 8.0));
    assert_eq!(client.log(|log| log.pointer.len()), before + 5);
}

/// Without any other event that makes the compositor look, and each on its own.
pub fn is_told_the_last_of_all_by_itself() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);

    let busy = fixture.keep_busy(&client);
    many_times(|step| compositor.pointer_motion(toplevel.id, 10.0 + step, 20.0));
    compositor.pointer_motion(toplevel.id, 12.0, 34.0);
    fixture.settle();
    drop(busy);
    wait_for_pointer(&fixture, &client, PointerEvent::Motion(12.0, 34.0));

    let busy = fixture.keep_busy(&client);
    many_times(|_| compositor.pointer_axis(0.0, -60.0));
    fixture.settle();
    drop(busy);
    fixture.wait("the scrolling", || client.log(|log| scrolled(&log.pointer) == MANY as f64 * 15.0));

    let busy = fixture.keep_busy(&client);
    many_times(|step| compositor.resize(toplevel.id, 300.0 + step, 200.0));
    compositor.resize(toplevel.id, 333.0, 222.0);
    fixture.settle();
    drop(busy);
    fixture.wait_for_toplevel("busy", |t| (t.width, t.height) == (333.0, 222.0));
}

pub fn gets_the_position_before_a_press_and_a_key() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);
    let busy = fixture.keep_busy(&client);
    many_times(|step| compositor.pointer_motion(toplevel.id, 10.0 + step, 20.0));
    compositor.pointer_motion(toplevel.id, 33.0, 44.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    many_times(|step| compositor.pointer_motion(toplevel.id, 10.0 + step, 20.0));
    compositor.pointer_motion(toplevel.id, 55.0, 66.0);
    compositor.key("a", true);
    compositor.key("a", false);
    compositor.pointer_motion(toplevel.id, 77.0, 88.0);

    drop(busy);
    wait_for_pointer(&fixture, &client, PointerEvent::Motion(77.0, 88.0));
    client.log(|log| {
        let press = log.pointer.iter().position(|event| *event == PointerEvent::Button(BTN_LEFT, true)).unwrap();
        assert_eq!(log.pointer[press - 1], PointerEvent::Motion(33.0, 44.0));
        assert_eq!(log.pointer[press + 1], PointerEvent::Button(BTN_LEFT, false));
        assert_eq!(log.keys, [(KEY_A, true), (KEY_A, false)]);
        assert_eq!(log.pointer[log.pointer_before_keys[0] - 1], PointerEvent::Motion(55.0, 66.0));
    });
}

/// What replaces nothing has to fit in after all that the pointer did, or the client is ended.
pub fn has_room_for_what_is_typed_after_the_pointer_moved() {
    // More than fits into a socket in which the pointer was let take most of the room, with what the
    // backend keeps beyond that, and less than fits where it was held back in time.
    const KEYS: usize = 150;
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);
    let busy = fixture.keep_busy(&client);
    many_times(|step| compositor.pointer_motion(toplevel.id, 10.0 + step, 20.0));
    for _ in 0..KEYS {
        compositor.key("a", true);
        compositor.key("a", false);
    }
    drop(busy);
    fixture.wait("the keys", || client.log(|log| log.keys.len() >= 2 * KEYS));
    assert!(client.is_connected());
}

/// Scrolling with Ctrl is zooming in many programs.
pub fn gets_what_was_scrolled_with_a_modifier_before_it_is_released() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, _) = client_in_use(&fixture);
    let busy = fixture.keep_busy(&client);
    many_times(|_| compositor.pointer_axis(0.0, -60.0));
    compositor.key(CONTROL, true);
    many_times(|_| compositor.pointer_axis(0.0, 60.0));
    // What the UI calls when it takes the keyboard away.
    compositor.release_keys();
    many_times(|_| compositor.pointer_axis(0.0, -60.0));

    drop(busy);
    let distance = MANY as f64 * 15.0;
    let is_complete = |log: &crate::client::Log| {
        log.pointer_before_keys.len() == 2 && scrolled(&log.pointer[log.pointer_before_keys[1]..]) == distance
    };
    fixture.wait("the scrolling", || client.log(is_complete));
    client.log(|log| {
        assert_eq!(log.keys, [(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, false)]);
        let (press, release) = (log.pointer_before_keys[0], log.pointer_before_keys[1]);
        assert_eq!(scrolled(&log.pointer[..press]), distance);
        assert_eq!(scrolled(&log.pointer[press..release]), -distance);
    });
}

/// The same when the user lets go of it.
pub fn gets_what_was_scrolled_with_a_modifier_before_it_goes_up() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, _) = client_in_use(&fixture);
    let busy = fixture.keep_busy(&client);
    compositor.key(CONTROL, true);
    many_times(|_| compositor.pointer_axis(0.0, -60.0));
    compositor.key(CONTROL, false);

    drop(busy);
    let distance = MANY as f64 * 15.0;
    fixture.wait("the scrolling", || client.log(|log| log.keys.len() == 2 && scrolled(&log.pointer) == distance));
    client.log(|log| {
        assert_eq!(log.keys, [(KEY_LEFTCTRL, true), (KEY_LEFTCTRL, false)]);
        let (press, release) = (log.pointer_before_keys[0], log.pointer_before_keys[1]);
        assert_eq!(scrolled(&log.pointer[press..release]), distance);
    });
}

/// Keys the client is not told about do not make it get what is held back.
pub fn survives_keys_that_repeat_or_go_elsewhere() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);
    let busy = fixture.keep_busy(&client);
    // A key that is held down is reported again and again.
    many_times(|step| {
        compositor.key("a", true);
        compositor.pointer_motion(toplevel.id, 10.0 + step, 20.0);
    });
    let (other, two) = fixture.client_with_window("two", 100, 100, BLUE);
    compositor.activate(two.id);
    // The user types into one window while the pointer is on another one.
    for n in 0..1000_usize {
        compositor.key("a", true);
        compositor.pointer_motion(toplevel.id, 10.0 + (n % 200) as f32, 20.0);
        compositor.key("a", false);
        run_event_loop_for(Duration::ZERO);
        // Keys cannot be left out: a client that falls behind with them is ended, and the rest
        // would go to the busy one.
        if n % 100 == 99 {
            fixture.wait("the keys", || other.log(|log| log.keys.len() == 2 * (n + 1)));
        }
    }
    compositor.pointer_motion(toplevel.id, 12.0, 34.0);

    drop(busy);
    wait_for_pointer(&fixture, &client, PointerEvent::Motion(12.0, 34.0));
    assert_eq!(client.log(|log| log.keys.clone()), [(KEY_A, true), (KEY_A, false)]);
}

pub fn gets_what_was_scrolled_before_the_pointer_moves_on() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);
    let (other, two) = fixture.client_with_window("two", 100, 100, BLUE);
    let busy = fixture.keep_busy(&client);
    many_times(|step| {
        compositor.pointer_motion(toplevel.id, 10.0 + step, 20.0);
        compositor.pointer_axis(0.0, -60.0);
    });
    // The other window does not have to wait for the one that is busy.
    compositor.pointer_motion(two.id, 7.0, 8.0);
    compositor.pointer_axis(0.0, -60.0);
    wait_for_pointer(&fixture, &other, PointerEvent::Axis(0, 15.0));
    assert_eq!(other.log(|log| log.pointer.clone()), [PointerEvent::Enter(7.0, 8.0), PointerEvent::Axis(0, 15.0)]);

    drop(busy);
    wait_for_pointer(&fixture, &client, PointerEvent::Leave);
    assert_eq!(client.log(|log| scrolled(&log.pointer)), MANY as f64 * 15.0);
    fixture.settle();
    assert_eq!(client.log(|log| log.pointer.last().cloned()), Some(PointerEvent::Leave));
}

/// The pointer stays with the window the button went down in, wherever it is.
pub fn keeps_the_pointer_while_a_button_is_down() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);
    let busy = fixture.keep_busy(&client);
    compositor.pointer_button(BTN_LEFT, true);
    many_times(|step| compositor.pointer_motion(toplevel.id, 500.0 + step, 44.0));
    compositor.pointer_motion(toplevel.id, 1499.0, 44.0);
    // This has no position of its own.
    compositor.pointer_leave();
    compositor.pointer_button(BTN_LEFT, false);

    drop(busy);
    wait_for_pointer(&fixture, &client, PointerEvent::Button(BTN_LEFT, false));
    client.log(|log| {
        assert_eq!(log.pointer[log.pointer.len() - 2], PointerEvent::Motion(1499.0, 44.0));
        assert!(!log.pointer.contains(&PointerEvent::Leave));
    });
}

pub fn catches_up_with_a_drag() {
    // Whether the client reads again before the drop.
    for reads_before in [true, false] {
        let fixture = Fixture::new();
        let compositor = &fixture.compositor;
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 400, 300, BLUE);
        compositor.set_item_position(one.id, 0.0, 0.0);
        compositor.set_item_position(two.id, 300.0, 0.0);
        compositor.pointer_motion(one.id, 10.0, 10.0);
        compositor.pointer_button(BTN_LEFT, true);
        wait_for_pointer(&fixture, &source, PointerEvent::Button(BTN_LEFT, true));
        source.run(|state, qh| state.start_drag(qh, "dragged"));
        fixture.wait("the drag", || fixture.drag.borrow().active);
        compositor.pointer_motion(one.id, 350.0, 60.0);
        fixture.wait("the drag over the target", || target.log(|log| log.drag == ["enter 50 60"]));
        // The target has to have said that it takes the text.
        fixture.settle();

        let busy = fixture.keep_busy(&target);
        many_times(|step| {
            compositor.pointer_motion(one.id, 310.0 + step, 20.0);
            // Nobody is told about this during a drag.
            compositor.pointer_axis(0.0, -60.0);
        });
        compositor.pointer_motion(one.id, 333.0, 44.0);
        // The icon is not held back.
        assert_eq!(fixture.drag.borrow().position, Some((333.0, 44.0)));
        let mut busy = Some(busy);
        if reads_before {
            busy = None;
            fixture.wait("the last position", || {
                target.log(|log| log.drag.last().is_some_and(|last| last == "motion 33 44"))
            });
        }
        compositor.pointer_button(BTN_LEFT, false);
        drop(busy);
        fixture.wait("the drop", || target.log(|log| log.dropped == ["dragged"]));
        target.log(|log| {
            assert!(log.drag.len() < 500, "{} events", log.drag.len());
            assert_eq!(log.drag[log.drag.len() - 3..], ["motion 33 44", "drop", "leave"]);
        });
    }
}

pub fn has_a_menu_open() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);
    let (other, two) = fixture.client_with_window("two", 100, 100, BLUE);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    wait_for_pointer(&fixture, &client, PointerEvent::Button(BTN_LEFT, false));
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 250, 100, BLUE);
    });
    fixture.wait_for_toplevel("busy", |t| t.views.len() == 2);
    compositor.pointer_motion(toplevel.id, 30.0, 40.0);
    wait_for_pointer(&fixture, &client, PointerEvent::Enter(10.0, 10.0));

    let busy = fixture.keep_busy(&client);
    many_times(|step| {
        compositor.pointer_motion(toplevel.id, 30.0 + step, 40.0);
        compositor.pointer_axis(0.0, -60.0);
    });
    compositor.pointer_motion(toplevel.id, 33.0, 44.0);
    // A click on an entry comes where the pointer is, and one elsewhere closes the menu.
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    many_times(|step| compositor.pointer_motion(toplevel.id, 30.0 + step, 40.0));
    compositor.pointer_motion(two.id, 7.0, 8.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    wait_for_pointer(&fixture, &other, PointerEvent::Button(BTN_LEFT, false));

    drop(busy);
    fixture.wait("the menu to be closed", || client.log(|log| log.popups_done == 1));
    client.log(|log| {
        let press = log.pointer.iter().rposition(|event| *event == PointerEvent::Button(BTN_LEFT, true)).unwrap();
        assert_eq!(last_motion(&log.pointer[..press]), Some(&PointerEvent::Motion(13.0, 14.0)));
        assert_eq!(scrolled(&log.pointer[..press]), MANY as f64 * 15.0);
        assert_eq!(log.pointer.last(), Some(&PointerEvent::Leave));
    });
}

/// The drag ends the grab of the menu from inside of smithay, which holds the lock of the pointer
/// then: asking the pointer for anything there would stop the compositor for good.
pub fn starts_a_drag_from_a_menu_of_a_window_that_was_never_active() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    // No toplevel is active. The window has the pointer, so its menu gets the keyboard.
    let (client, toplevel) = fixture.client_with_window("busy", 400, 300, RED);
    compositor.pointer_motion(toplevel.id, 5.0, 5.0);
    compositor.pointer_button(BTN_LEFT, true);
    wait_for_pointer(&fixture, &client, PointerEvent::Button(BTN_LEFT, true));
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 250, 100, BLUE);
    });
    fixture.wait_for_toplevel("busy", |t| t.views.len() == 2);
    compositor.pointer_motion(toplevel.id, 30.0, 40.0);
    wait_for_pointer(&fixture, &client, PointerEvent::Enter(10.0, 10.0));
    compositor.key("a", true);
    fixture.wait("the key", || client.log(|log| log.keys == [(KEY_A, true)]));

    let (start, may_start) = channel::<()>();
    let (go_on, may_go_on) = channel::<()>();
    let (busy, is_busy) = channel();
    let connection = client.connection.clone();
    client.run(move |state, qh| {
        busy.send(()).unwrap();
        let _ = may_start.recv();
        state.start_drag(qh, "dragged");
        connection.flush().unwrap();
        let _ = may_go_on.recv();
    });
    fixture.wait("the client to be busy", || is_busy.try_recv().is_ok());
    many_times(|step| {
        compositor.pointer_motion(toplevel.id, 30.0 + step, 40.0);
        compositor.pointer_axis(0.0, -60.0);
    });
    start.send(()).unwrap();
    fixture.wait("the drag", || fixture.drag.borrow().active);

    // Another client is served while this one still does not read.
    let (other, two) = fixture.client_with_window("two", 100, 100, BLUE);
    compositor.pointer_button(BTN_LEFT, false);
    compositor.pointer_motion(two.id, 7.0, 8.0);
    wait_for_pointer(&fixture, &other, PointerEvent::Enter(7.0, 8.0));
    drop(go_on);
    fixture.wait("the key to go up", || client.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
    assert!(client.is_connected());
}

pub fn is_resized_by_its_edge() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = client_in_use(&fixture);
    compositor.pointer_button(BTN_LEFT, true);
    wait_for_pointer(&fixture, &client, PointerEvent::Button(BTN_LEFT, true));
    client.run(|state, _| state.start_resize(ResizeEdge::TopLeft));
    fixture.wait_for_toplevel("busy", |t| t.resizing);
    let busy = fixture.keep_busy(&client);
    many_times(|step| compositor.resize_drag(toplevel.id, -step, -step));
    compositor.resize_drag(toplevel.id, -33.0, -22.0);
    compositor.pointer_button(BTN_LEFT, false);
    // The edges are known until the client has drawn in the last size, if that is soon.
    drop(busy);
    let toplevel = fixture.wait_for_toplevel("busy", |t| (t.width, t.height) == (433.0, 322.0));
    assert!(!toplevel.resizing);
    fixture.wait_for_toplevel("busy", |t| t.resize_edges == 0);
    assert!(client.log(|log| log.configures.len()) < 500);
}

/// Keys cannot be left out. When a client is ended for that, its window goes as well, without
/// another client that has something to say.
pub fn window_goes_with_a_client_that_is_ended() {
    let fixture = Fixture::new();
    let (client, _) = client_in_use(&fixture);
    let busy = fixture.keep_busy(&client);
    for _ in 0..MANY {
        fixture.compositor.key("a", true);
        fixture.compositor.key("a", false);
    }
    // libwayland only ends a client that fell behind when it is back.
    let _busy = (!cfg!(feature = "bind-wayland-display")).then_some(busy);
    fixture.wait("the window to go", || fixture.toplevel("busy").is_none());
}

/// A client that hangs below a drag does not keep it: whatever comes next is told right away.
pub fn does_not_keep_a_drag() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (source, one) = fixture.client_with_window("one", 200, 100, RED);
    let (target, two) = fixture.client_with_window("two", 400, 300, BLUE);
    let (next, three) = fixture.client_with_window("three", 200, 100, RED);
    compositor.set_item_position(one.id, 0.0, 0.0);
    compositor.set_item_position(two.id, 300.0, 0.0);
    compositor.set_item_position(three.id, 800.0, 0.0);
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    wait_for_pointer(&fixture, &source, PointerEvent::Button(BTN_LEFT, true));
    source.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the drag", || fixture.drag.borrow().active);
    compositor.pointer_motion(one.id, 350.0, 60.0);
    fixture.wait("the drag over the target", || target.log(|log| log.drag == ["enter 50 60"]));
    fixture.settle();

    let busy = fixture.keep_busy(&target);
    many_times(|step| compositor.pointer_motion(one.id, 310.0 + step, 20.0));
    compositor.pointer_motion(one.id, 850.0, 60.0);
    fixture.wait("the drag over the next window", || next.log(|log| log.drag == ["enter 50 60"]));
    // Its answer has to be there before the drop.
    fixture.settle();
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || next.log(|log| log.dropped == ["dragged"]));
    drop(busy);
    fixture.wait("the drag to leave", || target.log(|log| log.drag.last().is_some_and(|last| last == "leave")));
    assert!(target.is_connected() && target.log(|log| log.dropped.is_empty()));
}
