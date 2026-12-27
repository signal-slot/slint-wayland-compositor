//! What a handler gets that is set late, after things have happened.

use std::cell::RefCell;
use std::rc::Rc;

use slint_wayland_compositor::{Compositor, Event};

use super::client::Client;
use super::{color_of, input_method_client, run_event_loop_for, Fixture, BLUE, BTN_LEFT, RED};

/// A fixture whose compositor has no handler, so what it keeps of the events is not looked at
/// before [`set_handler`].
fn without_handler() -> Fixture {
    Fixture {
        compositor: Compositor::new().expect("a compositor"),
        toplevels: Default::default(),
        cursor: Default::default(),
        text_input: Default::default(),
        drag: Default::default(),
        refusals: Default::default(),
        input_method: Default::default(),
        idle: Default::default(),
    }
}

/// Sets a handler and returns what it got right away, and goes on to get.
fn set_handler(fixture: &Fixture) -> Rc<RefCell<Vec<Event>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let got = events.clone();
    fixture.compositor.set_event_handler(move |event| got.borrow_mut().push(event));
    events
}

/// Has the client wait for a frame callback, after which the compositor has seen what it drew.
fn drawn(fixture: &Fixture, client: &Client, frames: u32) {
    fixture.wait("a frame callback", || client.log(|log| log.frames >= frames));
}

fn open(fixture: &Fixture, title: &'static str, color: u32) -> Client {
    let client = fixture.client();
    client.run(move |state, qh| state.show(qh, title, 50, 50, color));
    drawn(fixture, &client, 1);
    client
}

/// The title of each `ToplevelChanged`, and the name of every other event.
fn names(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|event| match event {
            Event::ToplevelChanged(toplevel) => toplevel.title.clone(),
            Event::ToplevelRemoved(_) => "removed".into(),
            Event::CursorChanged(_) => "cursor".into(),
            Event::IdleInhibitedChanged(_) => "idle".into(),
            Event::TextInputChanged(_) => "text input".into(),
            Event::InputMethodConnectedChanged(_) => "input method".into(),
            Event::DragChanged { .. } => "drag".into(),
            Event::DragMoved { .. } => "drag moved".into(),
            Event::BufferRefused(_) => "refused".into(),
        })
        .collect()
}

pub fn gets_the_last_frame_of_each_toplevel() {
    let fixture = without_handler();
    let one = open(&fixture, "one", RED);
    let _two = open(&fixture, "two", BLUE);
    for frame in 1..=100u32 {
        one.run(move |state, qh| state.paint(qh, 50, 50, 0xff00_0000 | frame));
        drawn(&fixture, &one, 1 + frame);
    }

    let events = set_handler(&fixture);
    let events = events.borrow();
    // In the order they appeared in, not that of their last frames.
    assert_eq!(names(&events), ["one", "two"]);
    let Event::ToplevelChanged(toplevel) = &events[0] else { unreachable!() };
    assert_eq!(color_of(toplevel), 0xff00_0064);
}

pub fn gets_nothing_of_a_toplevel_that_is_gone() {
    let fixture = without_handler();
    let one = open(&fixture, "one", RED);
    let two = open(&fixture, "two", BLUE);
    one.run(|state, _| state.close());
    // Without a handler nothing here tells when the window is gone.
    fixture.disconnect(two);
    fixture.settle();

    let events = set_handler(&fixture);
    assert_eq!(names(&events.borrow()), [""; 0]);
}

pub fn gets_how_things_are_and_not_how_they_were() {
    let fixture = without_handler();
    let client = open(&fixture, "one", RED);
    for minimized in [true, false, true] {
        fixture.compositor.set_minimized(1, minimized);
    }
    fixture.compositor.activate(1);
    for _ in 0..3 {
        client.run(|state, qh| state.inhibit_idle(qh));
        fixture.wait("idling to be inhibited", || fixture.compositor.idle_inhibited());
        client.run(|state, _| state.destroy_idle_inhibitor());
        fixture.wait("idling to be allowed", || !fixture.compositor.idle_inhibited());
    }
    fixture.compositor.pointer_motion(1, 10.0, 10.0);
    fixture.wait("the pointer", || client.log(|log| !log.pointer.is_empty()));
    for _ in 0..2 {
        client.run(|state, qh| state.set_cursor(qh, None));
        run_event_loop_for(std::time::Duration::from_millis(50));
    }
    let _typist = input_method_client(&fixture);
    fixture.wait("the input method", || fixture.compositor.input_method_connected());

    let events = set_handler(&fixture);
    let events = events.borrow();
    let mut told = names(&events);
    told.sort();
    assert_eq!(told, ["cursor", "idle", "input method", "one"]);
    assert!(events.iter().any(|event| matches!(event, Event::IdleInhibitedChanged(false))));
    assert!(events.iter().any(|event| matches!(event, Event::ToplevelChanged(t) if t.activated && !t.minimized)));
}

pub fn gets_one_position_of_a_drag_and_none_once_it_ended() {
    for ended in [false, true] {
        let fixture = without_handler();
        let client = open(&fixture, "one", RED);
        fixture.compositor.set_item_position(1, 100.0, 50.0);
        fixture.compositor.pointer_motion(1, 10.0, 10.0);
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.settle();
        client.run(|state, qh| state.start_drag_with_icon(qh, "dragged", 40, 20, BLUE));
        fixture.settle();
        for x in 11..20 {
            fixture.compositor.pointer_motion(1, x as f32, 10.0);
        }
        if ended {
            fixture.compositor.pointer_button(BTN_LEFT, false);
            fixture.settle();
        }

        let events = set_handler(&fixture);
        let events = events.borrow();
        let drag: Vec<&Event> =
            events.iter().filter(|e| matches!(e, Event::DragChanged { .. } | Event::DragMoved { .. })).collect();
        match drag[..] {
            [Event::DragChanged { active: false, icon: None }] if ended => {}
            [Event::DragChanged { active: true, icon: Some(_) }, Event::DragMoved { x, y }] if !ended => {
                assert_eq!((*x, *y), (119.0, 60.0));
            }
            _ => panic!("told {drag:?}"),
        }
    }
}

pub fn gets_each_refusal_once_and_not_without_end() {
    let fixture = without_handler();
    fixture.compositor.set_shm_memory_limit(1);
    let _client = open(&fixture, "one", RED);
    // Shown after all, and refused again: the same is told twice.
    fixture.compositor.set_shm_memory_limit(1 << 20);
    fixture.compositor.set_shm_memory_limit(1);
    let events = set_handler(&fixture);
    assert_eq!(names(&events.borrow()), ["refused"]);

    // Different ones add up to a limit: every window that never showed is one.
    let fixture = without_handler();
    fixture.compositor.set_shm_memory_limit(1);
    for _ in 0..70 {
        open(&fixture, "refused", RED).run(|state, _| state.close());
    }
    let events = set_handler(&fixture);
    let toplevels: Vec<Option<u32>> = events
        .borrow()
        .iter()
        .map(|event| match event {
            Event::BufferRefused(refusal) => refusal.toplevel,
            _ => panic!("told {event:?}"),
        })
        .collect();
    assert_eq!(toplevels, (7..=70).map(Some).collect::<Vec<_>>());
}

/// With a handler, what is queued while it runs is not thinned out.
pub fn a_handler_gets_every_change_it_causes() {
    let fixture = without_handler();
    let _client = open(&fixture, "one", RED);
    let compositor = fixture.compositor.clone();
    let told = Rc::new(RefCell::new(Vec::new()));
    let got = told.clone();
    fixture.compositor.set_event_handler(move |event| {
        let Event::ToplevelChanged(toplevel) = event else { return };
        got.borrow_mut().push(toplevel.maximized);
        if got.borrow().len() == 1 {
            compositor.set_maximized(toplevel.id, true);
            compositor.set_maximized(toplevel.id, false);
        }
    });
    assert_eq!(*told.borrow(), [false, true, false]);
    // The handler holds the compositor.
    fixture.compositor.set_event_handler(|_| {});
}
