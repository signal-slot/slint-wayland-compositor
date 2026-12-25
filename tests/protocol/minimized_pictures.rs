//! What a minimized window draws is converted about once per second, however often its client
//! commits, and is there as soon as the window is back.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use wayland_client::protocol::wl_shm::Format;

use crate::client::{Client, Damage};
use crate::{
    assert_shows, color_of, drawing, run_event_loop_for, Compositor, DamagedWindow, Event, Fixture, Handover,
    RefusalReason, Toplevel, BLUE, RED,
};

const GREEN: u32 = 0xff00ff00;
const SIZE: (i32, i32) = (100, 100);
/// A second, less what clocks and timers may be off by.
const NEARLY_A_SECOND: Duration = Duration::from_millis(950);

/// Minimizes a window and has it draw once. That is converted right away, and what the client
/// draws within the next second is held back.
fn minimize(fixture: &Fixture, client: &Client, id: u32) {
    fixture.compositor.set_minimized(id, true);
    client.run(|state, qh| state.paint(qh, SIZE.0, SIZE.1, GREEN));
    fixture.wait("the first picture", || color_of(&by_id(fixture, id)) == GREEN);
}

fn minimized_window() -> (Fixture, Client, u32) {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", SIZE.0, SIZE.1, RED);
    minimize(&fixture, &client, toplevel.id);
    (fixture, client, toplevel.id)
}

fn by_id(fixture: &Fixture, id: u32) -> Toplevel {
    fixture.toplevels.borrow().iter().find(|t| t.id == id).cloned().expect("the window")
}

/// Waits until the compositor has seen everything the client did.
fn wait_for_commits(fixture: &Fixture, client: &Client, id: u32) {
    let title = format!("after {}", by_id(fixture, id).title);
    let told = title.clone();
    client.run(move |state, _| state.set_title(&told));
    fixture.wait("the commits", || by_id(fixture, id).title == title);
}

/// Records from now on what the UI is told about toplevels, and when, in place of the fixture.
fn record(fixture: &Fixture) -> Rc<RefCell<Vec<(Instant, Toplevel)>>> {
    let told = Rc::new(RefCell::new(Vec::new()));
    let events = told.clone();
    fixture.compositor.set_event_handler(move |event| {
        if let Event::ToplevelChanged(toplevel) = event {
            events.borrow_mut().push((Instant::now(), toplevel));
        }
    });
    told
}

/// The color of each view, bottom most first.
fn colors(toplevel: &Toplevel) -> Vec<u32> {
    let color =
        |view: &slint_wayland_compositor::View| color_of(&Toplevel { views: vec![view.clone()], ..toplevel.clone() });
    toplevel.views.iter().map(color).collect()
}

pub fn many_commits_are_converted_once_per_second() {
    let (fixture, client, _) = minimized_window();
    let told = record(&fixture);
    let start = Instant::now();
    let mut commits = 0;
    while start.elapsed() < Duration::from_millis(2500) {
        commits += 1;
        client.run(move |state, qh| state.paint(qh, SIZE.0, SIZE.1, 0xff000000 | commits));
        run_event_loop_for(Duration::from_millis(10));
    }
    assert!(commits > 20, "only {commits} commits");

    let told = told.borrow();
    let mut pictures: Vec<&(Instant, Toplevel)> = told.iter().collect();
    pictures.dedup_by(|(_, next), (_, before)| next.views[0].image == before.views[0].image);
    // The first is the one from before.
    let pictures = &pictures[1..];
    assert!(pictures.len() >= 2, "{} pictures of {commits} commits", pictures.len());
    for pair in pictures.windows(2) {
        let pause = pair[1].0 - pair[0].0;
        assert!(pause >= NEARLY_A_SECOND, "{} pictures of {commits} commits, one after {pause:?}", pictures.len());
    }
}

/// The subsurface and the popup go with their window, so that no picture is of parts that do not
/// belong together.
pub fn last_picture_arrives_without_another_commit() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", SIZE.0, SIZE.1, RED);
    client.run(|state, qh| {
        state.add_subsurface(qh, 10, 10, 20, 20, RED);
        state.open_popup(qh, 20, 20, 30, 30, RED);
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    // No callback is left to come that would wake the compositor.
    fixture.settle();
    fixture.compositor.set_minimized(toplevel.id, true);
    let told = record(&fixture);
    for color in [GREEN, 0xff102030, BLUE] {
        fixture.run_at_once(&client, move |state, qh| {
            let popup = state.popup_surface().clone();
            state.attach_pixels(qh, &popup, (30, 30), |_, _| color, (0, 0));
            popup.commit();
            state.paint_subsurface(qh, 20, 20, color);
            // Without asking for a frame callback, which would come at the same pace.
            state.paint_pixels(qh, SIZE, Format::Argb8888, |_, _| color, &[Damage::Buffer(0, 0, SIZE.0, SIZE.1)]);
        });
    }
    // Neither does the client from now on, which otherwise asks for an answer again and again.
    let (_go_on, may_go_on) = channel::<()>();
    client.run(move |_, _| {
        let _ = may_go_on.recv();
    });
    let since = |color: u32| told.borrow().iter().find(|(_, t)| colors(t).contains(&color)).map(|(at, _)| *at);
    fixture.wait("the last picture", || since(BLUE).is_some());
    let pause = since(BLUE).unwrap() - told.borrow().iter().find(|(_, t)| color_of(t) != RED).unwrap().0;
    assert!(pause >= NEARLY_A_SECOND, "after {pause:?}");
    assert!(pause < Duration::from_secs(2), "after {pause:?}");
    for (_, toplevel) in told.borrow().iter() {
        assert!(colors(toplevel).windows(2).all(|pair| pair[0] == pair[1]), "{:x?}", colors(toplevel));
    }
}

pub fn restored_window_shows_the_last_picture_at_once() {
    let (fixture, client, id) = minimized_window();
    let compositor = &fixture.compositor;
    let ways: [fn(&Compositor, u32); 2] = [|c, id| c.set_minimized(id, false), |c, id| c.activate(id)];
    for restore in ways {
        minimize(&fixture, &client, id);
        client.run(|state, qh| state.paint(qh, SIZE.0, SIZE.1, BLUE));
        wait_for_commits(&fixture, &client, id);
        let told = record(&fixture);
        restore(compositor, id);
        // Told by the time the call returns, and with nothing else before.
        let (_, toplevel) = told.borrow().first().cloned().expect("an update");
        assert!(!toplevel.minimized);
        assert_eq!(color_of(&toplevel), BLUE);

        // Visible, it does not have to wait for its next turn.
        client.run(|state, qh| state.paint(qh, SIZE.0, SIZE.1, RED));
        let painted = Instant::now();
        fixture.wait("the next picture", || told.borrow().last().is_some_and(|(_, t)| color_of(t) == RED));
        assert!(painted.elapsed() < Duration::from_millis(800), "after {:?}", painted.elapsed());
        return_to_fixture(&fixture, told.take().pop().unwrap().1);
    }
}

/// Has the fixture follow the only window again after `record()`.
fn return_to_fixture(fixture: &Fixture, toplevel: Toplevel) {
    *fixture.toplevels.borrow_mut() = vec![toplevel];
    let toplevels = fixture.toplevels.clone();
    fixture.compositor.set_event_handler(move |event| {
        if let Event::ToplevelChanged(toplevel) = event {
            *toplevels.borrow_mut() = vec![toplevel];
        }
    });
}

/// The compositor finds out by itself that such a window comes back, after it has converted.
pub fn window_restored_by_a_token_shows_the_last_picture_at_once() {
    let handover = Handover::new();
    let (fixture, id) = (&handover.fixture, handover.two.id);
    minimize(fixture, &handover.second, id);
    let token = handover.valid_token();
    handover.second.run(|state, qh| state.paint(qh, SIZE.0, SIZE.1, BLUE));
    wait_for_commits(fixture, &handover.second, id);
    let told = record(fixture);
    handover.activate_second(token);
    let restored = || told.borrow().iter().find(|(_, t)| t.id == id && !t.minimized).map(|(_, t)| t.clone());
    fixture.wait("the window to be restored", || restored().is_some());
    assert_eq!(color_of(&restored().unwrap()), BLUE);
}

pub fn first_picture_is_shown_right_away() {
    let (fixture, client, id) = minimized_window();
    let told = record(&fixture);
    // The window has to wait for its turn, its new subsurface does not.
    fixture.run_at_once(&client, |state, qh| {
        state.paint(qh, SIZE.0, SIZE.1, BLUE);
        state.add_subsurface(qh, 10, 10, 20, 20, RED);
    });
    let first = || told.borrow().iter().find(|(_, t)| t.views.len() == 2).map(|(_, t)| t.clone());
    fixture.wait("the subsurface", || first().is_some());
    assert_eq!(color_of(&first().unwrap()), GREEN);
    return_to_fixture(&fixture, told.take().pop().unwrap().1);
    fixture.wait("the window", || color_of(&by_id(&fixture, id)) == BLUE);

    // A window that is minimized before it has drawn anything.
    let other = fixture.client();
    let told = record(&fixture);
    other.run(|state, qh| {
        state.show(qh, "other", 50, 50, RED);
        state.toplevel().set_minimized();
    });
    let first = || told.borrow().iter().find(|(_, t)| t.title == "other").map(|(_, t)| t.clone());
    fixture.wait("the other window", || first().is_some());
    let first = first().unwrap();
    assert!(first.minimized);
    assert_eq!(color_of(&first), RED);
}

/// Every commit changes a part of the picture and says so, and nothing of that is lost, although
/// most of the commits are never converted.
pub fn damage_adds_up_while_minimized() {
    type Layer = ((i32, i32, i32, i32), u32);
    const WINDOW: (i32, i32) = DamagedWindow::SIZE;
    const ALL: (i32, i32, i32, i32) = (0, 0, WINDOW.0, WINDOW.1);
    let rects = [(0, 0, 10, 10), (50, 20, 7, 30), (99, 59, 1, 1), (5, 5, 20, 3), (30, 0, 3, 60), (0, 40, 100, 2)];
    let picture = |layers: Vec<Layer>| {
        move |x, y| {
            let on = |((left, top, width, height), _): &&Layer| {
                (*left..left + width).contains(&x) && (*top..top + height).contains(&y)
            };
            drawing(layers.iter().rev().find(on).expect("a layer that is everywhere").1)(x, y)
        }
    };
    // smithay remembers the damage of a few commits, so there are more and fewer than that.
    for (commits, larger) in [(1, None), (3, None), (3, Some(1)), (rects.len(), None)] {
        let window = DamagedWindow::new();
        let (fixture, client) = (&window.fixture, &window.client);
        let id = fixture.toplevel("one").unwrap().id;
        fixture.compositor.set_minimized(id, true);
        let mut layers = vec![(ALL, 2)];
        let first = picture(layers.clone());
        window.paint(2, vec![Damage::Buffer(0, 0, WINDOW.0, WINDOW.1)]);
        assert_shows(&by_id(fixture, id), WINDOW, first);
        for (index, rect) in rects.into_iter().take(commits).enumerate() {
            // A picture of another size is another one everywhere, and need not say so.
            let is_larger = larger == Some(index);
            layers.push((if is_larger { ALL } else { rect }, 3 + index as u32 % 3));
            let picture = picture(layers.clone());
            client.run(move |state, qh| {
                if is_larger {
                    let everywhere = move |x: i32, y| picture(x.min(WINDOW.0 - 1), y);
                    state.paint_pixels(qh, (WINDOW.0 + 20, WINDOW.1), Format::Argb8888, everywhere, &[]);
                } else {
                    let damage = [Damage::Buffer(rect.0, rect.1, rect.2, rect.3)];
                    state.paint_pixels(qh, WINDOW, Format::Argb8888, picture, &damage);
                }
            });
            wait_for_commits(fixture, client, id);
        }
        fixture.compositor.set_minimized(id, false);
        assert_shows(&by_id(fixture, id), WINDOW, picture(layers));
    }
}

/// Memory that a minimized window does not need anymore is there for others at once.
pub fn smaller_picture_makes_room_at_once() {
    let (fixture, client, id) = minimized_window();
    // 40000 bytes, which become 10000, and 25600 for the other window.
    fixture.compositor.set_shm_memory_limit(50_000);
    client.run(|state, qh| state.paint(qh, 50, 50, BLUE));
    wait_for_commits(&fixture, &client, id);
    fixture.client_with_window("two", 80, 80, RED);
    assert!(fixture.refusals.borrow().is_empty());
}

pub fn limit_of_memory_counts_for_what_is_held_back() {
    let (fixture, client, id) = minimized_window();
    let gone = || fixture.toplevels.borrow().is_empty();
    // The picture that is shown has to go, and the one that was held back comes in its place.
    client.run(|state, qh| state.paint(qh, SIZE.0, SIZE.1, BLUE));
    wait_for_commits(&fixture, &client, id);
    fixture.compositor.set_shm_memory_limit(1000);
    assert!(gone());
    fixture.compositor.set_shm_memory_limit(50_000);
    assert_eq!(color_of(&by_id(&fixture, id)), BLUE);
    fixture.settle();
    assert_eq!(fixture.refusals.borrow_mut().drain(..).count(), 1);

    // One that does not fit is refused when its turn comes.
    client.run(|state, qh| {
        state.paint(qh, SIZE.0, SIZE.1, GREEN);
        state.paint(qh, 120, 120, RED);
    });
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    assert!(gone());
    assert_eq!(fixture.refusals.borrow()[0].reason, RefusalReason::MemoryLimit);
    // Without a picture there is nothing to hold on to.
    client.run(|state, qh| state.paint(qh, SIZE.0, SIZE.1, BLUE));
    fixture.wait("the window", || !gone() && color_of(&by_id(&fixture, id)) == BLUE);
}
