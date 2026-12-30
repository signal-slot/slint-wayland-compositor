//! Methods of `Compositor` that are called from within an event it tells about, and what the
//! order of the events and the getters are then.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint::{ComponentHandle, Model};
use slint_wayland_compositor::{ui, Event};

use super::client::{Client, PointerEvent};
use super::{Fixture, BLUE, BTN_LEFT, RED};

/// A handler that goes on without end would keep the test from failing.
const ENOUGH: usize = 100;

/// Setting the limit that is set already changes nothing, so it must not lead to another event:
/// `deliver_events()` would never return.
pub fn the_same_memory_limit_in_every_event_comes_to_rest() {
    let fixture = Fixture::new();
    let (_one, one) = fixture.client_with_window("one", 50, 50, RED);
    let (_two, _) = fixture.client_with_window("two", 50, 50, BLUE);
    let calls = Rc::new(Cell::new(0));
    let (count, compositor) = (calls.clone(), fixture.compositor.clone());
    fixture.compositor.set_event_handler(move |event| {
        if matches!(event, Event::ToplevelChanged(_)) && count.get() < ENOUGH {
            count.set(count.get() + 1);
            compositor.set_shm_memory_limit(100 << 20);
        }
    });
    fixture.compositor.set_maximized(one.id, true);
    // One for the window, and one for each of the two when the limit changes for the first time.
    assert!(calls.get() <= 3, "called {} times", calls.get());
    // The handler holds the compositor.
    fixture.compositor.set_event_handler(|_| {});
}

/// What the handler is told about drags, in the order it is told.
fn log_drags(fixture: &Fixture) -> Rc<RefCell<Vec<String>>> {
    let told = Rc::new(RefCell::new(Vec::new()));
    let log = told.clone();
    fixture.compositor.set_event_handler(move |event| match event {
        Event::DragChanged { active, .. } => log.borrow_mut().push(format!("active {active}")),
        Event::DragMoved { x, y } => log.borrow_mut().push(format!("at {x} {y}")),
        _ => {}
    });
    told
}

/// Presses where the pointer is and has the client start a drag with that press.
fn press_and_drag(fixture: &Fixture, client: &Client) {
    // The last event the client has read can be an earlier press, whose serial starts no drag.
    let events = client.log(|log| log.pointer.len());
    fixture.compositor.pointer_button(BTN_LEFT, true);
    let pressed = PointerEvent::Button(BTN_LEFT, true);
    fixture.wait("the press", || client.log(|log| log.pointer[events..].contains(&pressed)));
    client.run(|state, qh| state.start_drag(qh, "dragged"));
}

/// What is told about a drag that begins: that it does, and then where it is.
pub fn a_drag_is_told_before_its_position() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let told = log_drags(&fixture);
    fixture.compositor.set_item_position(one.id, 100.0, 50.0);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    press_and_drag(&fixture, &client);
    fixture.wait("the drag", || told.borrow().len() >= 2);
    fixture.settle();
    assert_eq!(*told.borrow(), ["active true", "at 110 60"]);
}

/// The pointer is where it was: nothing has moved.
pub fn the_same_position_of_a_drag_is_told_once() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.set_item_position(one.id, 0.0, 0.0);
    super::drag_with_icon(&fixture, &client, &one);
    let calls = Rc::new(Cell::new(0));
    let (count, compositor) = (calls.clone(), fixture.compositor.clone());
    fixture.compositor.set_event_handler(move |event| {
        if matches!(event, Event::DragMoved { .. }) && count.get() < ENOUGH {
            count.set(count.get() + 1);
            compositor.pointer_motion(one.id, 20.0, 20.0);
        }
    });
    fixture.compositor.pointer_motion(one.id, 20.0, 20.0);
    assert_eq!(calls.get(), 1);
    fixture.compositor.set_event_handler(|_| {});
}

/// What the getters say can be newer than the event that is told. The events that are left come
/// in the end, and what the last one says is the case.
pub fn getters_can_be_ahead_of_events() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 50, 50, RED);
    let told = Rc::new(RefCell::new(Vec::new()));
    let (log, compositor, first) = (told.clone(), fixture.compositor.clone(), Cell::new(true));
    fixture.compositor.set_event_handler(move |event| match event {
        Event::ToplevelChanged(_) if first.take() => compositor.set_minimized(one.id, true),
        Event::IdleInhibitedChanged(now) => log.borrow_mut().push((now, compositor.idle_inhibited())),
        _ => {}
    });
    fixture.run_at_once(&client, |state, qh| {
        state.inhibit_idle(qh);
        state.paint(qh, 60, 60, BLUE);
    });
    fixture.wait("both changes", || told.borrow().len() == 2);
    assert_eq!(*told.borrow(), [(true, false), (false, false)]);
    fixture.compositor.set_event_handler(|_| {});
}

/// The position of each drag is told when it begins, also the one that was told last.
pub fn a_second_drag_where_the_first_ended_is_told_its_position() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let told = log_drags(&fixture);
    // In which order is for the test above.
    let is_told = |what: &str| told.borrow().iter().any(|told| told == what);
    fixture.compositor.set_item_position(one.id, 100.0, 50.0);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    press_and_drag(&fixture, &client);
    fixture.wait("the first drag", || is_told("active true"));
    fixture.compositor.pointer_motion(one.id, 20.0, 20.0);
    assert!(is_told("at 120 70"));
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the end of the first drag", || is_told("active false"));

    told.borrow_mut().clear();
    fixture.compositor.pointer_motion(one.id, 20.0, 20.0);
    press_and_drag(&fixture, &client);
    fixture.wait("the second drag", || is_told("active true"));
    fixture.settle();
    assert!(is_told("at 120 70"), "{:?}", told.borrow());
}

/// The component calls `activate()`, which a handler that was set after `bind()` answers with
/// another `bind()`. Slint panics when the handler of a callback is set while that runs.
pub fn binds_from_a_callback_of_the_component() {
    let fixture = Fixture::new();
    let (_one, one) = fixture.client_with_window("one", 50, 50, RED);
    let (_two, two) = fixture.client_with_window("two", 50, 50, BLUE);
    fixture.compositor.activate(one.id);
    let component = ui::DragIcon::new().unwrap();
    fixture.compositor.bind(&component);
    let (compositor, weak) = (fixture.compositor.clone(), component.as_weak());
    fixture.compositor.set_event_handler(move |_| compositor.bind(&weak.unwrap()));

    let global = component.global::<ui::WaylandCompositor>();
    let is_active = |id: u32| global.get_toplevels().iter().any(|t| t.id == id as i32 && t.activated);
    global.invoke_activate(two.id as i32);
    assert!(is_active(two.id));
    fixture.settle();
    // The callbacks work as before.
    global.invoke_activate(one.id as i32);
    assert!(is_active(one.id));
}
