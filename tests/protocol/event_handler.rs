//! A handler that sets another one while it runs.
//!
//! What a handler gets that is set late, and that one may call back into the compositor, is
//! tested in `late_handler.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint_wayland_compositor::Event;

use super::{Fixture, BLUE, RED};

pub fn replaced_while_it_runs_gets_no_more() {
    let fixture = Fixture::new();
    let (_client, toplevel) = fixture.client_with_window("one", 50, 50, RED);
    fixture.settle();

    let calls = Rc::new(Cell::new(0));
    // What the second handler is told the window is.
    let told = Rc::new(RefCell::new(Vec::new()));
    let (count, got) = (calls.clone(), told.clone());
    let compositor = fixture.compositor.clone();
    fixture.compositor.set_event_handler(move |_| {
        count.set(count.get() + 1);
        let got = got.clone();
        compositor.set_event_handler(move |event| {
            if let Event::ToplevelChanged(toplevel) = event {
                got.borrow_mut().push(toplevel.maximized);
            }
        });
    });

    fixture.compositor.set_maximized(toplevel.id, true);
    assert_eq!(calls.get(), 1);
    fixture.compositor.set_maximized(toplevel.id, false);
    assert_eq!(calls.get(), 1);
    assert_eq!(*told.borrow(), [false]);
}

/// One call can queue several events. Those the first handler has not received when it is
/// replaced go to the new one, ahead of what was queued later.
pub fn replaced_while_it_runs_leaves_the_rest_to_the_new_one() {
    let fixture = Fixture::new();
    let (_one, one) = fixture.client_with_window("one", 50, 50, RED);
    let (_two, two) = fixture.client_with_window("two", 50, 50, BLUE);
    fixture.compositor.activate(two.id);
    fixture.settle();

    // Who was told about which window, and whether that is active and maximized.
    let log = Rc::new(RefCell::new(Vec::new()));
    let logger = |who: &'static str| {
        let log = log.clone();
        move |event| {
            if let Event::ToplevelChanged(t) = event {
                log.borrow_mut().push((who, t.title, t.activated, t.maximized));
            }
        }
    };
    let (old, mut new) = (logger("old"), Some(logger("new")));
    let compositor = fixture.compositor.clone();
    fixture.compositor.set_event_handler(move |event| {
        old(event);
        if let Some(new) = new.take() {
            compositor.set_maximized(one.id, true);
            compositor.set_event_handler(new);
        }
    });
    assert!(log.borrow().is_empty());

    fixture.compositor.activate(one.id);
    let expected = [("old", "one", true, false), ("new", "two", false, false), ("new", "one", true, true)];
    assert_eq!(*log.borrow(), expected.map(|(who, title, active, max)| (who, title.to_string(), active, max)));
}
