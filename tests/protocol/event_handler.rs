//! A handler that sets another one while it runs.
//!
//! What a handler gets that is set late, and that one may call back into the compositor, is
//! tested in `late_handler.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use slint_wayland_compositor::Event;

use super::{Fixture, RED};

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
