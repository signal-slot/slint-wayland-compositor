//! A handler that sets another one while it runs.
//!
//! Such a handler may also call `bind()`, for which `ui::DragIcon` stands in for the component
//! of an application, like in `rebind.rs`.
//!
//! What a handler gets that is set late, and that one may call back into the compositor, is
//! tested in `late_handler.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::time::Duration;

use slint::{ComponentHandle, Model, PhysicalSize};
use slint_wayland_compositor::{ui, Compositor, Event};
use wayland_client::QueueHandle;

use super::client::{self, Client};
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

type Command = Box<dyn FnOnce(&mut client::State, &QueueHandle<client::State>) + Send>;

/// Has several clients do something while the compositor is busy, which then finds all the
/// requests at once, and tells about everything that results in one batch.
fn all_at_once(fixture: &Fixture, commands: Vec<(&Client, Command)>) {
    let waiting: Vec<_> = commands
        .into_iter()
        .map(|(client, command)| {
            let (ready, is_ready) = channel();
            let (go, may_go) = channel::<()>();
            let (done, is_done) = channel();
            let connection = client.connection.clone();
            client.run(move |state, qh| {
                ready.send(()).unwrap();
                may_go.recv().unwrap();
                command(state, qh);
                connection.flush().expect("room for all the requests");
                done.send(()).unwrap();
            });
            (is_ready, go, is_done)
        })
        .collect();
    // A client may be waiting for an answer of the compositor until then.
    for (is_ready, ..) in &waiting {
        fixture.wait("a client", || is_ready.try_recv().is_ok());
    }
    for (_, go, is_done) in waiting {
        go.send(()).unwrap();
        is_done.recv_timeout(Duration::from_secs(5)).expect("the client to be done");
    }
}

/// The handler calls `bind()` while windows that appeared, changed and went are still to be
/// told about. The bound model ends up with each window once, as it is now, and in the order
/// they showed up.
pub fn binds_while_it_runs() {
    let fixture = Fixture::new();
    let (first_gone, _) = fixture.client_with_window("gone first", 50, 50, RED);
    let (_one, _) = fixture.client_with_window("one", 50, 50, RED);
    let (two, _) = fixture.client_with_window("two", 50, 50, RED);
    let (three, renamed) = fixture.client_with_window("three", 50, 50, RED);
    let (second_gone, _) = fixture.client_with_window("gone second", 50, 50, RED);
    // A window that only needs its content to appear.
    let new = fixture.client();
    new.run(|state, qh| {
        state.draw_when_configured = false;
        state.show(qh, "new", 50, 50, RED);
    });
    // Nothing is to be told about "one": the focus stays where it is, and the windows that go
    // keep their surfaces, as a surface that goes has all windows told about again.
    fixture.compositor.activate(renamed.id);
    fixture.settle();

    let ui = ui::DragIcon::new().expect("a component");
    ui.window().set_size(PhysicalSize::new(800, 600));
    let calls = Rc::new(Cell::new(0));
    let (count, compositor, component) = (calls.clone(), fixture.compositor.clone(), ui.clone_strong());
    fixture.compositor.set_event_handler(move |_| {
        count.set(count.get() + 1);
        compositor.bind(&component);
    });

    all_at_once(
        &fixture,
        vec![
            (&first_gone, Box::new(|state, _| state.destroy_toplevel_role())),
            (&two, Box::new(|state, qh| state.paint(qh, 70, 80, BLUE))),
            (&three, Box::new(|state, _| state.set_title("renamed"))),
            (&new, Box::new(|state, qh| state.paint(qh, 60, 40, BLUE))),
            (&second_gone, Box::new(|state, _| state.destroy_toplevel_role())),
        ],
    );
    // Asked every time, as `bind()` sets the model.
    let told = || {
        ui.global::<ui::WaylandCompositor>()
            .get_toplevels()
            .iter()
            .map(|t| (t.title.to_string(), t.width, t.height, t.views.row_count()))
            .collect::<Vec<_>>()
    };
    fixture.wait("the handler", || calls.get() > 0);
    let expected = [("one", 50.0, 50.0), ("two", 70.0, 80.0), ("renamed", 50.0, 50.0), ("new", 60.0, 40.0)]
        .map(|(title, width, height)| (title.to_string(), width, height, 1));
    assert_eq!(told(), expected);
    fixture.settle();
    assert_eq!(told(), expected);
    assert_eq!(calls.get(), 1);

    // The model goes on to follow the clients.
    two.run(|state, qh| state.paint(qh, 90, 30, RED));
    fixture.wait("the new size", || told()[1] == ("two".to_string(), 90.0, 30.0, 1));
}

/// The handler changes a window before it calls `bind()`. That the window changed is still to be told
/// then, and must not put it before those that showed up earlier.
pub fn binds_after_a_change_of_its_own() {
    let fixture = Fixture::new();
    let (one, _) = fixture.client_with_window("one", 50, 50, RED);
    let (_two, two) = fixture.client_with_window("two", 50, 50, RED);
    let ui = ui::DragIcon::new().expect("a component");
    ui.window().set_size(PhysicalSize::new(800, 600));
    let (compositor, component) = (fixture.compositor.clone(), ui.clone_strong());
    fixture.compositor.set_event_handler(move |_| {
        compositor.set_minimized(two.id, true);
        compositor.bind(&component);
    });
    one.run(|state, _| state.set_title("renamed"));
    let told = || {
        let toplevels = ui.global::<ui::WaylandCompositor>().get_toplevels();
        toplevels.iter().map(|t| (t.title.to_string(), t.minimized)).collect::<Vec<_>>()
    };
    fixture.wait("the model", || told().len() == 2);
    assert_eq!(told(), [("renamed".to_string(), false), ("two".to_string(), true)]);
}

/// A handler that sets another one with every event it gets. Each of those gets the next event
/// while the one before still runs, but not without end: a client decides how many events there
/// are at once, and each level takes some of the stack.
pub fn replaced_by_every_handler_does_not_nest_without_end() {
    const WINDOWS: usize = 40;
    let fixture = Fixture::new();
    let client = fixture.client();
    for index in 0..WINDOWS {
        client.run(|state, qh| {
            state.single_pixel = true;
            state.show(qh, "one of many", 10, 10, RED);
        });
        fixture.wait("the window", || fixture.toplevels.borrow().len() == index + 1);
    }
    let windows: Vec<u32> = fixture.toplevels.borrow().iter().map(|t| t.id).collect();

    #[derive(Clone, Default)]
    struct Seen {
        removed: Rc<RefCell<Vec<u32>>>,
        depth: Rc<Cell<usize>>,
        deepest: Rc<Cell<usize>>,
    }
    fn handler(compositor: Compositor, seen: Seen) -> impl FnMut(Event) {
        move |event| {
            if let Event::ToplevelRemoved(id) = event {
                seen.removed.borrow_mut().push(id);
            }
            seen.depth.set(seen.depth.get() + 1);
            seen.deepest.set(seen.deepest.get().max(seen.depth.get()));
            compositor.set_event_handler(handler(compositor.clone(), seen.clone()));
            seen.depth.set(seen.depth.get() - 1);
        }
    }
    let seen = Seen::default();
    fixture.compositor.set_event_handler(handler(fixture.compositor.clone(), seen.clone()));

    // All windows go with their client.
    drop(client);
    fixture.wait("the windows to go", || seen.removed.borrow().len() == WINDOWS);
    let mut removed = seen.removed.borrow().clone();
    removed.sort_unstable();
    assert_eq!(removed, windows);
    assert!((2..=16).contains(&seen.deepest.get()), "nested {} deep", seen.deepest.get());
    // The last handler holds the compositor.
    fixture.compositor.set_event_handler(|_| {});
}
