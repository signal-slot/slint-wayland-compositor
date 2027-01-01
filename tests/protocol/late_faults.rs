//! What a change of the focus and a destroyed subsurface may cost, where a popup goes that is opened
//! together with a window that was hidden, and a UI that sets a state whenever it is told something.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use slint_wayland_compositor::{Compositor, Event};
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

use super::client::Client;
use super::{run_event_loop_for, Fixture, BLUE, RED, STATE_FULLSCREEN, STATE_MAXIMIZED};

/// How often what is compared is measured, in turn. The fastest counts: whatever else the machine
/// does only adds time.
const ROUNDS: usize = 5;

/// Waits for something that takes a client a while.
fn wait_for_toplevel(fixture: &Fixture, title: &str) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while fixture.toplevel(title).is_none() {
        assert!(Instant::now() < deadline, "timed out waiting for {title:?}");
        run_event_loop_for(Duration::from_millis(5));
    }
}

/// While there is a selection, the offers of the client that gets the keyboard are searched for
/// among all of its objects. That is not to be done when the focus stays with the same client.
pub fn focus_within_a_client_with_many_objects() {
    const REGIONS: usize = 100_000;
    const CHANGES: usize = 50;
    let fixture = Fixture::new();
    let (owner, own) = fixture.client_with_window("owner", 100, 100, RED);
    fixture.compositor.activate(own.id);
    fixture.wait("the keyboard focus", || owner.log(|log| log.keyboard_focus));
    owner.run(|state, qh| {
        state.copy(qh, "offered");
        state.select(qh, "offered");
    });
    fixture.settle();

    let client_with_two = |first: &'static str, second: &'static str| {
        let (client, one) = fixture.client_with_window(first, 100, 100, BLUE);
        client.run(move |state, qh| state.show(qh, second, 100, 100, BLUE));
        let two = fixture.wait_for_toplevel(second, |t| !t.views.is_empty());
        (client, [one.id, two.id])
    };
    let (few, windows_of_few) = client_with_two("few 1", "few 2");
    let (many, windows_of_many) = client_with_two("many 1", "many 2");
    let connection = many.connection.clone();
    many.run(move |state, qh| {
        for made in 1..=REGIONS {
            state.compositor().create_region(qh, ());
            if made % 100 == 0 {
                while connection.flush().is_err() {
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
        state.set_title("done");
    });
    wait_for_toplevel(&fixture, "done");

    let time_between = |[one, two]: [u32; 2]| {
        // This is where the focus comes to another client.
        fixture.compositor.activate(two);
        let start = Instant::now();
        for change in 0..CHANGES {
            fixture.compositor.activate(if change % 2 == 0 { one } else { two });
        }
        let taken = start.elapsed();
        fixture.settle();
        taken
    };
    let (mut in_few, mut in_many) = (Duration::MAX, Duration::MAX);
    for _ in 0..ROUNDS {
        in_few = in_few.min(time_between(windows_of_few));
        in_many = in_many.min(time_between(windows_of_many));
    }
    for client in [&few, &many] {
        assert!(client.is_connected());
        // The focus did change, and the client was told what is offered.
        assert!(client.log(|log| log.keyboard_entered.len()) >= CHANGES);
        assert!(client.log(|log| log.clipboard.contains(&"offered".into()) && log.primary.contains(&"offered".into())));
    }
    assert!(
        in_many < 5 * in_few + Duration::from_millis(50),
        "{CHANGES} changes took {in_many:?} in a client with many objects, {in_few:?} in one with few"
    );
}

/// How long the compositor takes when a client destroys the roles of this many subsurfaces at once.
fn time_to_destroy_roles(fixture: &Fixture, client: &Client, count: usize) -> Duration {
    let (sender, made) = channel();
    client.run(move |state, qh| {
        sender.send((0..count).map(|_| state.empty_subsurface(qh)).collect::<Vec<_>>()).unwrap();
        state.set_title("made");
    });
    wait_for_toplevel(fixture, "made");
    let (surfaces, roles): (Vec<_>, Vec<_>) = made.recv().unwrap().into_iter().unzip();
    fixture.settle();
    fixture.run_at_once(client, move |state, _| {
        roles.iter().for_each(|role| role.destroy());
        state.set_title("destroyed");
    });
    let start = Instant::now();
    wait_for_toplevel(fixture, "destroyed");
    let taken = start.elapsed();
    // Not measured: this is only so that surfaces do not pile up.
    client.run(|state, _| {
        surfaces.into_iter().for_each(|surface| surface.destroy());
        state.set_title("ready");
    });
    wait_for_toplevel(fixture, "ready");
    taken
}

/// The UI has to be told about every toplevel then, as it is not known which one the subsurface
/// was of. Once for all of them is enough.
pub fn many_subsurfaces_destroyed_next_to_many_toplevels() {
    const TOPLEVELS: usize = 4000;
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 100, 100, RED);
    let fastest = |count| (0..ROUNDS).map(|_| time_to_destroy_roles(&fixture, &client, count)).min().unwrap();
    let next_to_none = fastest(1000);

    let (other, _) = fixture.client_with_window("other", 100, 100, BLUE);
    other.run(|state, qh| {
        for _ in 0..TOPLEVELS {
            state.new_xdg_surface(qh).1.get_toplevel(qh, ());
        }
        state.set_title("done");
    });
    wait_for_toplevel(&fixture, "done");
    // Being told of all toplevels once takes its time on a slow machine.
    let one_next_to_many = fastest(1);
    let next_to_many = fastest(1000);
    assert!(client.is_connected() && other.is_connected());
    assert!(
        next_to_many < 5 * next_to_none + 2 * one_next_to_many + Duration::from_millis(100),
        "took {next_to_many:?} next to {TOPLEVELS} toplevels, {one_next_to_many:?} for a single one there, \
         {next_to_none:?} without them"
    );
}

/// A window that is hidden has no item, and where that was says nothing about where the next one
/// will be.
pub fn popup_of_a_window_that_was_hidden_goes_by_no_old_position() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_size(1000, 800);
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.set_item_position(toplevel.id, 700.0, 650.0);

    client.run(|state, _| {
        state.withhold_content();
        state.surface().attach(None, 0, 0);
        state.commit();
    });
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    let configures = client.log(|log| log.configures.len());
    client.run(|state, _| state.commit());
    fixture.wait("the configure", || client.log(|log| log.configures.len()) > configures);
    fixture.settle();

    // Both at once, so that the UI learns of the window only when the popup has its place.
    fixture.run_at_once(&client, |state, qh| {
        state.paint(qh, 200, 100, BLUE);
        let positioner = state.positioner(qh);
        positioner.set_size(100, 120);
        positioner.set_anchor_rect(10, 50, 20, 20);
        positioner.set_anchor(Anchor::BottomLeft);
        positioner.set_gravity(Gravity::BottomRight);
        positioner.set_constraint_adjustment(ConstraintAdjustment::FlipY);
        state.open_popup_at(qh, &positioner, 100, 120, RED);
    });
    fixture.wait("the place of the popup", || client.log(|log| !log.popup_places.is_empty()));
    assert_eq!(client.log(|log| log.popup_places.clone()), [(10, 70, 100, 120)]);
}

/// Has a UI answer every event about a toplevel with this, and returns the count of those events.
fn answer_every_change(fixture: &Fixture, answer: fn(&Compositor, u32)) -> Rc<Cell<usize>> {
    /// Far more than there are changes. Without an end, a UI that never comes to rest would
    /// keep the test from failing.
    const ENOUGH: usize = 200;
    let count = Rc::new(Cell::new(0));
    let (counted, compositor) = (count.clone(), fixture.compositor.clone());
    fixture.compositor.set_event_handler(move |event| {
        if let Event::ToplevelChanged(toplevel) = event {
            counted.set(counted.get() + 1);
            if counted.get() < ENOUGH {
                answer(&compositor, toplevel.id);
            }
        }
    });
    count
}

pub fn ui_that_sets_a_state_in_every_event_comes_to_rest() {
    type Set = fn(&Compositor, u32);
    let states: [(&str, Set); 4] = [
        ("maximized", |compositor, id| compositor.set_maximized(id, true)),
        ("not maximized", |compositor, id| compositor.set_maximized(id, false)),
        ("fullscreen", |compositor, id| compositor.set_fullscreen(id, true)),
        ("minimized", |compositor, id| compositor.set_minimized(id, true)),
    ];
    for (name, set) in states {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let count = answer_every_change(&fixture, set);
        client.run(|state, _| state.set_title("renamed"));
        fixture.wait("the event", || count.get() > 0);
        // Long enough for events that go on with the timer.
        fixture.settle_for_ticks();
        // The title, the state, and what the client draws in answer to that.
        assert!(count.get() <= 10, "{} events with a UI that sets {name}", count.get());
        // Or the handler would keep the compositor.
        fixture.compositor.set_event_handler(|_| {});
    }
}

/// That the state is what it was is no reason to leave a client without the answer it was promised.
pub fn client_gets_its_answer_from_a_ui_that_sets_the_same_state() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    answer_every_change(&fixture, |compositor, id| {
        compositor.set_maximized(id, true);
        compositor.set_fullscreen(id, false);
    });
    fixture.compositor.set_maximized(toplevel.id, true);
    fixture.settle();
    let told = || client.log(|log| log.configures.clone());
    let requests: [fn(&XdgToplevel); 4] =
        [|it| it.set_maximized(), |it| it.unset_maximized(), |it| it.set_fullscreen(None), |it| it.unset_fullscreen()];
    for request in requests {
        let before = told().len();
        client.run(move |state, _| request(state.toplevel()));
        fixture.wait("a configure", || told().len() > before);
        // The timer may tell more once it gives up on an answer of the UI.
        fixture.settle_for_ticks();
        let (_, _, states) = told().pop().unwrap();
        assert!(states.contains(&STATE_MAXIMIZED) && !states.contains(&STATE_FULLSCREEN), "{states:?}");
    }
    fixture.compositor.set_event_handler(|_| {});
}
