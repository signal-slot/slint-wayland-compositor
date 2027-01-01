//! Clients that queue one commit per frame (fifo-v1). Nothing is rendered here, so every tick of the
//! timer counts as a frame, about every 16 ms.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_shm::Format, wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::{delegate_noop, QueueHandle};
use wayland_protocols::wp::fifo::v1::client::{
    wp_fifo_manager_v1::{self, WpFifoManagerV1},
    wp_fifo_v1::{self, WpFifoV1},
};
use wayland_protocols::wp::viewporter::client::wp_viewport;

use crate::client::{Client, State};
use crate::hostile_devices::ALLOCATED;
use crate::hostile_limits::{flush, wait_until_handled};
use crate::hostile_requests::Scene;
use crate::{assert_shows, drawing, run_event_loop_for, Event, Fixture, Toplevel, BLUE, RED};

delegate_noop!(State: WpFifoManagerV1);
delegate_noop!(State: WpFifoV1);

/// Less than the shortest time between two frames, by what timers may be off.
const PART_OF_A_FRAME: Duration = Duration::from_millis(8);
const NEARLY_A_SECOND: Duration = Duration::from_millis(950);

/// A surface whose commits take turns.
#[derive(Clone)]
struct Queue {
    surface: WlSurface,
    fifo: WpFifoV1,
}

impl Queue {
    fn new(state: &State, qh: &QueueHandle<State>, surface: &WlSurface) -> Self {
        let manager: WpFifoManagerV1 = state.bind_again(qh, 1);
        let fifo = manager.get_fifo(surface, qh, ());
        manager.destroy();
        Self { surface: surface.clone(), fifo }
    }

    /// Commits, to be applied when the commit before has had its frame.
    fn commit(&self) {
        self.fifo.wait_barrier();
        self.fifo.set_barrier();
        self.surface.commit();
    }

    /// The same with new content of this width, by which the commits are told from each other.
    fn draw(&self, state: &State, qh: &QueueHandle<State>, width: i32) {
        attach(state, qh, &self.surface, width);
        self.commit();
    }
}

fn attach(state: &State, qh: &QueueHandle<State>, surface: &WlSurface, width: i32) {
    state.attach_pixels(qh, surface, (width, 10), |_, _| BLUE, (0, 0));
}

/// Has the client do something and return what it made. The compositor may not have seen it yet.
fn make<T: Send + 'static>(
    fixture: &Fixture,
    client: &Client,
    command: impl FnOnce(&mut State, &QueueHandle<State>) -> T + Send + 'static,
) -> T {
    let (sender, receiver) = channel();
    client.run(move |state, qh| sender.send(command(state, qh)).unwrap());
    let made = RefCell::new(None);
    fixture.wait("the client", || {
        *made.borrow_mut() = receiver.try_recv().ok();
        made.borrow().is_some()
    });
    made.take().unwrap()
}

/// A window of 100 by 10 pixels whose commits take turns.
fn window() -> (Fixture, Client, Queue) {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 100, 10, RED);
    let queue = make(&fixture, &client, |state, qh| Queue::new(state, qh, state.surface()));
    // The first callback.
    fixture.settle();
    (fixture, client, queue)
}

/// Every different value of something about the only window that the UI is told from now on, and
/// when it was. The fixture is told nothing meanwhile.
fn record<T: PartialEq + 'static>(
    fixture: &Fixture,
    value: impl Fn(&Toplevel) -> T + 'static,
) -> Rc<RefCell<Vec<(Instant, T)>>> {
    let told = Rc::new(RefCell::new(Vec::<(Instant, T)>::new()));
    let events = told.clone();
    fixture.compositor.set_event_handler(move |event| {
        let Event::ToplevelChanged(toplevel) = event else { return };
        let (value, mut events) = (value(&toplevel), events.borrow_mut());
        if events.last().is_none_or(|(_, last)| *last != value) {
            events.push((Instant::now(), value));
        }
    });
    told
}

fn values<T: Clone>(told: &RefCell<Vec<(Instant, T)>>) -> Vec<T> {
    told.borrow().iter().map(|(_, value)| value.clone()).collect()
}

/// The shortest and the longest time from one to the next.
fn pauses<T>(told: &RefCell<Vec<(Instant, T)>>) -> (Duration, Duration) {
    let told = told.borrow();
    let pauses = told.windows(2).map(|pair| pair[1].0 - pair[0].0);
    (pauses.clone().min().unwrap(), pauses.max().unwrap())
}

/// When each buffer of a client was released, until there are so many: a buffer is when the next
/// commit is applied.
fn releases(client: &Client, count: u32) -> Vec<Duration> {
    let start = Instant::now();
    let before = client.log(|log| log.shm_releases);
    let mut releases = Vec::new();
    while releases.len() < count as usize {
        assert!(start.elapsed() < Duration::from_secs(8), "stalled after {releases:?}");
        run_event_loop_for(Duration::from_millis(2));
        let now = client.log(|log| log.shm_releases) - before;
        releases.resize(now as usize, start.elapsed());
    }
    releases
}

pub fn commits_are_applied_one_per_frame() {
    let (fixture, client, queue) = window();
    let told = record(&fixture, |t| t.width as i32);
    client.run(move |state, qh| (101..=110).for_each(|width| queue.draw(state, qh, width)));
    fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, width)| *width == 110));
    assert_eq!(values(&told), (101..=110).collect::<Vec<_>>());
    let (shortest, longest) = pauses(&told);
    assert!(shortest >= PART_OF_A_FRAME, "{shortest:?}");
    assert!(longest < Duration::from_millis(500), "{longest:?}");
}

/// Only what asks to wait does.
pub fn commit_without_a_wait_is_applied_at_once() {
    let (fixture, client, queue) = window();
    let told = record(&fixture, |t| t.width as i32);
    fixture.run_at_once(&client, move |state, qh| {
        for width in 101..=103 {
            attach(state, qh, &queue.surface, width);
            queue.fifo.set_barrier();
            queue.surface.commit();
        }
        // Waits for the last barrier. The next one waits as well, as it comes after that.
        attach(state, qh, &queue.surface, 104);
        queue.fifo.wait_barrier();
        queue.surface.commit();
        attach(state, qh, &queue.surface, 105);
        queue.surface.commit();
    });
    fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, width)| *width == 105));
    assert_eq!(values(&told), [103, 105]);
}

/// Such commits give the UI nothing to draw. Each asks for a callback, to see when it is applied.
pub fn commits_that_change_nothing_go_on() {
    let (fixture, client, queue) = window();
    let frames = || client.log(|log| log.frames);
    let before = frames();
    client.run(move |state, qh| {
        for _ in 0..10 {
            queue.surface.frame(qh, ());
            queue.commit();
        }
        queue.draw(state, qh, 120);
    });
    let start = Instant::now();
    fixture.wait_for_toplevel("one", |t| t.width == 120.0);
    assert!(start.elapsed() >= 9 * PART_OF_A_FRAME, "{:?}", start.elapsed());
    fixture.wait("the callbacks", || frames() == before + 10);
}

/// A commit that only waits, without a barrier of its own.
pub fn commits_that_only_wait_go_on() {
    let (fixture, client, queue) = window();
    client.run(move |state, qh| {
        queue.fifo.set_barrier();
        queue.surface.commit();
        for width in [101, 102, 103] {
            attach(state, qh, &queue.surface, width);
            queue.fifo.wait_barrier();
            queue.surface.commit();
        }
    });
    fixture.wait_for_toplevel("one", |t| t.width == 103.0);
}

pub fn minimized_window_gets_a_turn_per_second() {
    let (fixture, client, queue) = window();
    let id = fixture.toplevel("one").unwrap().id;
    fixture.compositor.set_minimized(id, true);
    let window = queue.clone();
    client.run(move |state, qh| (101..=104).for_each(|width| window.draw(state, qh, width)));
    // The first commit does not have to wait.
    let times = releases(&client, 4);
    assert!(times[0] < Duration::from_millis(500), "{times:?}");
    for pair in times.windows(2) {
        let pause = pair[1] - pair[0];
        assert!(pause >= NEARLY_A_SECOND && pause < Duration::from_secs(2), "{times:?}");
    }

    // The window is back with commits that wait: they do not have to wait for a second anymore.
    client.run(move |state, qh| (111..=120).for_each(|width| queue.draw(state, qh, width)));
    fixture.settle();
    fixture.compositor.set_minimized(id, false);
    let start = Instant::now();
    fixture.wait_for_toplevel("one", |t| t.width == 120.0);
    assert!(start.elapsed() < Duration::from_millis(900), "{:?}", start.elapsed());
}

/// Nothing is kept of a barrier that is over, or a client that animates for days has the compositor
/// grow with every frame.
pub fn barriers_do_not_pile_up() {
    const COMMITS: usize = 500;
    let (fixture, client, queue) = window();
    let commit = |times: usize| {
        for _ in 0..times {
            let (queue, connection) = (queue.clone(), client.connection.clone());
            make(&fixture, &client, move |_, _| {
                for _ in 0..COMMITS {
                    // Each is applied at once, and its barrier takes the place of the one before.
                    queue.fifo.set_barrier();
                    queue.surface.commit();
                }
                flush(&connection);
                wait_until_handled(&connection);
            });
        }
        fixture.settle();
        ALLOCATED.load(Ordering::Relaxed)
    };
    // Whatever is only allocated once is there after some.
    let before = commit(4);
    let grown = commit(20).saturating_sub(before);
    // One barrier alone takes more than this.
    assert!(grown < 20 * COMMITS * 10, "{grown} bytes more after {} commits", 20 * COMMITS);
}

/// Nobody ever shows it.
pub fn surface_without_a_role_goes_on() {
    let (_fixture, client, _) = window();
    client.run(|state, qh| {
        let queue = Queue::new(state, qh, &state.compositor().create_surface(qh, ()));
        (1..=6).for_each(|width| queue.draw(state, qh, width));
    });
    let times = releases(&client, 5);
    assert!(times[4] - times[0] >= 4 * PART_OF_A_FRAME, "{times:?}");
}

pub fn cursor_goes_on() {
    let (fixture, client, _) = window();
    let id = fixture.toplevel("one").unwrap().id;
    fixture.compositor.pointer_motion(id, 5.0, 5.0);
    fixture.wait("the pointer", || client.log(|log| !log.pointer.is_empty()));
    client.run(|state, qh| {
        state.set_cursor(qh, Some((16, BLUE, 3)));
        let queue = Queue::new(state, qh, state.cursor_surface());
        (17..=25).for_each(|width| queue.draw(state, qh, width));
    });
    let width = || match &*fixture.cursor.borrow() {
        Some(crate::Cursor::Image { width, .. }) => *width,
        _ => 0.0,
    };
    fixture.wait("the last cursor", || width() == 25.0);
}

/// A subsurface of the window, with content that is applied, and its role.
fn add_subsurface(fixture: &Fixture, client: &Client, desync: bool) -> (Queue, WlSubsurface) {
    let before = fixture.toplevel("one").unwrap().views.len();
    let made = make(fixture, client, move |state, qh| {
        let (surface, role) = state.subsurface_in(qh, state.surface(), (10, 10));
        if desync {
            role.set_desync();
        }
        attach(state, qh, &surface, 20);
        surface.commit();
        state.commit();
        (Queue::new(state, qh, &surface), role)
    });
    // It may be there already.
    fixture.wait_for_toplevel("one", |t| t.views.len() == before + 1);
    made
}

fn width_of_subsurface(toplevel: &Toplevel) -> i32 {
    toplevel.views[1].width as i32
}

/// The constraint does not count for it: all is applied with the parent, and at once.
pub fn synchronized_subsurface_does_not_wait() {
    let (fixture, client, _) = window();
    let (queue, _) = add_subsurface(&fixture, &client, false);
    let told = record(&fixture, width_of_subsurface);
    fixture.run_at_once(&client, move |state, qh| {
        for width in 21..=24 {
            queue.draw(state, qh, width);
            queue.draw(state, qh, width + 10);
            state.commit();
        }
    });
    fixture.wait("the subsurface", || !told.borrow().is_empty());
    fixture.settle();
    assert_eq!(values(&told), [34]);
}

pub fn desynchronized_subsurface_takes_turns() {
    let (fixture, client, _) = window();
    let (queue, _) = add_subsurface(&fixture, &client, true);
    let told = record(&fixture, width_of_subsurface);
    client.run(move |state, qh| (21..=26).for_each(|width| queue.draw(state, qh, width)));
    fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, width)| *width == 26));
    assert_eq!(values(&told), (21..=26).collect::<Vec<_>>());
}

/// The barrier of a commit that is applied together with the one that would wait for it. With the
/// hook of smithay 0.7.0, that is never.
pub fn subsurface_that_becomes_desynchronized_goes_on() {
    for commit_of_parent in [false, true] {
        let (fixture, client, _) = window();
        let (queue, role) = add_subsurface(&fixture, &client, false);
        let told = record(&fixture, width_of_subsurface);
        fixture.run_at_once(&client, move |state, qh| {
            queue.draw(state, qh, 21);
            if commit_of_parent {
                state.commit();
            }
            role.set_desync();
            (22..=25).for_each(|width| queue.draw(state, qh, width));
        });
        fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, width)| *width == 25));
        // The first of them had no barrier to wait for.
        assert_eq!(values(&told), [22, 23, 24, 25]);
    }
}

/// And back again, with commits of its own that still wait. Nothing gets stuck, and nothing is
/// shown out of order.
pub fn subsurface_that_becomes_synchronized_goes_on() {
    let (fixture, client, _) = window();
    let (queue, role) = add_subsurface(&fixture, &client, true);
    let told = record(&fixture, width_of_subsurface);
    fixture.run_at_once(&client, move |state, qh| {
        (21..=24).for_each(|width| queue.draw(state, qh, width));
        role.set_sync();
        queue.draw(state, qh, 25);
        state.commit();
    });
    fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, width)| *width == 25));
    assert!(values(&told).is_sorted(), "{:?}", values(&told));
}

/// What a client has said about a synchronized subsurface and not committed is not used up by a
/// commit of the parent.
pub fn wait_that_is_not_committed_is_kept() {
    let (fixture, client, _) = window();
    let (queue, role) = add_subsurface(&fixture, &client, true);
    let told = record(&fixture, width_of_subsurface);
    fixture.run_at_once(&client, move |state, qh| {
        queue.draw(state, qh, 21);
        role.set_sync();
        queue.fifo.wait_barrier();
        state.commit();
        role.set_desync();
        attach(state, qh, &queue.surface, 22);
        queue.surface.commit();
    });
    fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, width)| *width == 22));
    assert_eq!(values(&told), [21, 22]);
}

/// What a synchronized subsurface commits goes with the commit of the parent, also if that waits.
pub fn synchronized_subsurface_waits_with_its_parent() {
    let (fixture, client, window) = window();
    let (queue, _) = add_subsurface(&fixture, &client, false);
    let told = record(&fixture, |t| (t.width as i32, width_of_subsurface(t)));
    client.run(move |state, qh| {
        for step in 1..=5 {
            attach(state, qh, &queue.surface, 20 + step);
            queue.surface.commit();
            window.draw(state, qh, 100 + step);
        }
    });
    fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, (width, _))| *width == 105));
    assert_eq!(values(&told), (1..=5).map(|step| (100 + step, 20 + step)).collect::<Vec<_>>());
}

/// Commits of a child that are tied to commits of a parent which are never applied. With the hook
/// of smithay 0.7.0, the child waits forever.
pub fn child_goes_on_when_its_parent_is_destroyed() {
    let (fixture, client, _) = window();
    let (outer, _) = add_subsurface(&fixture, &client, true);
    let before = client.log(|log| log.shm_releases);
    let child = make(&fixture, &client, move |state, qh| {
        let (surface, role) = state.subsurface_in(qh, &outer.surface, (0, 0));
        let child = Queue::new(state, qh, &surface);
        child.draw(state, qh, 5);
        outer.draw(state, qh, 21);
        child.draw(state, qh, 6);
        outer.draw(state, qh, 22);
        outer.draw(state, qh, 23);
        role.set_desync();
        // Behind those of the parent that wait.
        child.draw(state, qh, 7);
        outer.fifo.destroy();
        outer.surface.destroy();
        child.draw(state, qh, 8);
        child
    });
    fixture.wait("the first commits of the child", || client.log(|log| log.shm_releases) >= before + 3);
    fixture.settle();
    client.run(move |state, qh| (1..=6).for_each(|width| child.draw(state, qh, width)));
    releases(&client, 6);
}

/// The same when nothing comes after that. A commit of the client would have the compositor look at
/// all that waits.
pub fn child_goes_on_by_itself_when_its_parent_is_destroyed() {
    let (fixture, client, _) = window();
    let (outer, _) = add_subsurface(&fixture, &client, true);
    fixture.run_at_once(&client, move |state, qh| {
        let (surface, role) = state.subsurface_in(qh, &outer.surface, (0, 0));
        outer.commit();
        // Waits with this commit of the parent.
        surface.commit();
        outer.commit();
        role.set_desync();
        state.ask_for_feedback_of(qh, &surface, 1);
        surface.commit();
        outer.fifo.destroy();
        outer.surface.destroy();
    });
    // No frame shows the child, which it is told a while after the commit is applied.
    fixture.wait("the feedback of the child", || client.log(|log| log.presentation == [(1, false)]));
}

/// Where a subsurface is belongs to the commit of the parent, not to what the client has said since
/// and not to a commit of the subsurface.
pub fn subsurface_moves_with_the_commit_that_waits() {
    for desync in [true, false] {
        let (fixture, client, window) = window();
        let (queue, role) = add_subsurface(&fixture, &client, desync);
        let told = record(&fixture, |t| (t.width as i32, t.views[1].x as i32));
        fixture.run_at_once(&client, move |state, qh| {
            window.draw(state, qh, 101);
            for step in 2..=5 {
                role.set_position(10 * step, 10);
                window.draw(state, qh, 100 + step);
                // Neither of them has the parent committed yet.
                attach(state, qh, &queue.surface, 30);
                queue.surface.commit();
            }
            role.set_position(90, 10);
            queue.surface.commit();
        });
        fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, (width, _))| *width == 105));
        fixture.settle();
        let expected = [(101, 10), (102, 20), (103, 30), (104, 40), (105, 50)];
        assert_eq!(values(&told), expected, "desynchronized: {desync}");
        client.run(|state, _| state.commit());
        fixture.wait("the last position", || told.borrow().last().is_some_and(|(_, (_, x))| *x == 90));
    }
}

/// The commit that waits has a subsurface somewhere that got another parent since.
pub fn subsurface_with_a_new_parent_stays_when_the_old_one_commits() {
    let (fixture, client, _) = window();
    let (outer, _) = add_subsurface(&fixture, &client, true);
    let parent = outer.surface.clone();
    let (inner, role) = make(&fixture, &client, move |state, qh| {
        let (surface, role) = state.subsurface_in(qh, &parent, (1, 1));
        role.set_desync();
        attach(state, qh, &surface, 5);
        surface.commit();
        parent.commit();
        (surface, role)
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    let moved = inner.clone();
    fixture.run_at_once(&client, move |state, qh| {
        outer.draw(state, qh, 21);
        role.set_position(2, 2);
        outer.draw(state, qh, 22);
        role.destroy();
        let role = state.make_subsurface(qh, &inner, state.surface());
        role.set_position(50, 60);
        role.set_desync();
        inner.commit();
        state.commit();
    });
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views.iter().any(|view| view.width == 22.0));
    let place = |toplevel: &Toplevel, width| {
        let view = toplevel.views.iter().find(|view| view.width == width).expect("the subsurface that was moved");
        (view.x, view.y)
    };
    assert_eq!(place(&toplevel, 5.0), (50.0, 60.0));
    // Its own commit has smithay look where it is.
    client.run(move |state, qh| {
        attach(state, qh, &moved, 6);
        moved.commit();
    });
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views.iter().any(|view| view.width == 6.0));
    assert_eq!(place(&toplevel, 6.0), (50.0, 60.0));
}

/// So does which of them is above the other.
pub fn subsurfaces_are_restacked_with_the_commit_that_waits() {
    for desync in [true, false] {
        let (fixture, client, window) = window();
        let (first, role) = add_subsurface(&fixture, &client, desync);
        let first_role = role.clone();
        client.run(move |state, _| {
            first_role.set_position(50, 0);
            state.commit();
        });
        let (second, _second_role) = add_subsurface(&fixture, &client, desync);
        fixture.wait_for_toplevel("one", |t| t.views.len() == 3 && t.views[1].x == 50.0);
        // Where the first one is in the order: 0 is below the window.
        let told = record(&fixture, |t| (t.width as i32, t.views.iter().position(|view| view.x == 50.0)));
        fixture.run_at_once(&client, move |state, qh| {
            window.draw(state, qh, 101);
            role.place_above(&second.surface);
            window.draw(state, qh, 102);
            // None of them has the parent committed yet.
            role.place_below(&window.surface);
            first.surface.commit();
            window.draw(state, qh, 103);
            role.place_above(&window.surface);
            window.draw(state, qh, 104);
            role.place_above(&second.surface);
            first.surface.commit();
        });
        fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, (width, _))| *width == 104));
        fixture.settle();
        let expected = [(101, Some(1)), (102, Some(2)), (103, Some(0)), (104, Some(1))];
        assert_eq!(values(&told), expected, "desynchronized: {desync}");
        client.run(|state, _| state.commit());
        fixture.wait("the last order", || told.borrow().last().is_some_and(|(_, (_, place))| *place == Some(2)));
    }
}

/// A new one is not shown before the commit that knows it had its turn.
pub fn new_subsurface_is_shown_with_the_commit_that_waits() {
    let (fixture, client, window) = window();
    let told = record(&fixture, |t| (t.width as i32, t.views.len()));
    fixture.run_at_once(&client, move |state, qh| {
        window.draw(state, qh, 101);
        window.draw(state, qh, 102);
        let (surface, role) = state.subsurface_in(qh, &window.surface, (0, 0));
        role.set_desync();
        attach(state, qh, &surface, 10);
        surface.commit();
        window.draw(state, qh, 103);
    });
    fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, (width, _))| *width == 103));
    fixture.settle();
    assert_eq!(values(&told), [(101, 1), (102, 1), (103, 2)]);
}

/// Damage counts from the commit before, also of those that waited.
pub fn damage_of_commits_that_waited() {
    let (fixture, client, queue) = window();
    let before = client.log(|log| log.frames);
    let shown = move |x: i32, y: i32| drawing(if x < 40 { 1 + x as u32 / 10 } else { 5 })(x, y);
    client.run(move |state, qh| {
        for step in (0..5).rev() {
            let content = move |x: i32, y: i32| {
                let number = 1 + x as u32 / 10;
                drawing(if number > step { number.min(5) } else { 5 })(x, y)
            };
            let pixels = (0..1000).flat_map(|i| content(i % 100, i / 100).to_le_bytes()).collect();
            queue.surface.attach(Some(&state.buffer_of(qh, 100, 10, Format::Argb8888, pixels)), 0, 0);
            if step == 4 {
                queue.surface.damage_buffer(0, 0, 100, 10);
            } else {
                queue.surface.damage_buffer(10 * step as i32, 0, 10, 10);
            }
            queue.commit();
        }
        queue.surface.frame(qh, ());
        queue.commit();
    });
    // The callback of the last commit, which changes nothing.
    fixture.wait("the last commit", || client.log(|log| log.frames) > before);
    assert_shows(&fixture.toplevel("one").unwrap(), (100, 10), shown);
}

/// The client may destroy the buffer of a commit that waits.
pub fn destroyed_buffer_of_a_commit_that_waits_is_shown() {
    let (fixture, client, queue) = window();
    let told = record(&fixture, |t| t.width as i32);
    client.run(move |state, qh| {
        for width in 101..=104 {
            let pixels = vec![0xff; width as usize * 40];
            let buffer = state.buffer_of(qh, width, 10, Format::Argb8888, pixels);
            queue.surface.attach(Some(&buffer), 0, 0);
            queue.commit();
            buffer.destroy();
        }
    });
    fixture.wait("the last commit", || told.borrow().last().is_some_and(|(_, width)| *width == 104));
    assert_eq!(values(&told), [101, 102, 103, 104]);
}

/// Feedback is told in order, for commits that waited as for others, and discarded with the surface.
pub fn feedback_of_commits_that_wait() {
    let (fixture, client, queue) = window();
    client.run(move |state, qh| {
        for label in 1..=3 {
            state.ask_for_feedback(qh, label);
            queue.draw(state, qh, 100 + label as i32);
        }
    });
    fixture.wait_for_toplevel("one", |t| t.width == 103.0);
    fixture.wait("the feedback", || client.log(|log| log.presentation.len() >= 2));
    assert_eq!(client.log(|log| log.presentation[..2].to_vec()), [(1, false), (2, false)]);

    client.run(|state, qh| {
        let surface = state.compositor().create_surface(qh, ());
        let queue = Queue::new(state, qh, &surface);
        for label in 11..=13 {
            state.ask_for_feedback_of(qh, &surface, label);
            queue.commit();
        }
        queue.fifo.destroy();
        surface.destroy();
    });
    let discarded = |label| client.log(|log| log.presentation.contains(&(label, false)));
    fixture.wait("the rest to be discarded", || (11..=13).all(discarded));
}

/// Such commits are gone with the surface, and do not count anymore.
pub fn surfaces_go_while_commits_wait() {
    let scene = Scene::new();
    for _ in 0..5 {
        scene.send(|state, qh, _| {
            let surface = state.compositor().create_surface(qh, ());
            let queue = Queue::new(state, qh, &surface);
            (0..200).for_each(|_| queue.commit());
            queue.fifo.destroy();
            surface.destroy();
        });
    }
    // Neither do others of the client wait for them.
    scene.hostile.run(|state, qh| {
        let queue = Queue::new(state, qh, state.surface());
        (101..=105).for_each(|width| queue.draw(state, qh, width));
    });
    scene.fixture.wait_for_toplevel("hostile", |t| t.width == 105.0);
    scene.expect_not_disturbed();
}

pub fn client_goes_while_commits_wait() {
    let (fixture, client, queue) = window();
    let other = fixture.client_with_window("other", 50, 50, RED).0;
    let connection = client.connection.clone();
    make(&fixture, &client, move |state, qh| {
        (101..=300).for_each(|width| queue.draw(state, qh, width));
        flush(&connection);
    });
    drop(client);
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    fixture.settle();
    other.run(|state, qh| state.paint(qh, 60, 50, BLUE));
    fixture.wait_for_toplevel("other", |t| t.width == 60.0);
}

pub fn hostile_second_object_of_a_surface() {
    let scene = Scene::new();
    scene.hostile.run(|state, qh| {
        // One after the other is allowed.
        for _ in 0..3 {
            Queue::new(state, qh, state.surface()).fifo.destroy();
        }
        let queue = Queue::new(state, qh, state.surface());
        (101..=103).for_each(|width| queue.draw(state, qh, width));
    });
    scene.fixture.wait_for_toplevel("hostile", |t| t.width == 103.0);
    scene.hostile.run(|state, qh| {
        let manager: WpFifoManagerV1 = state.bind_again(qh, 1);
        manager.get_fifo(state.surface(), qh, ());
    });
    scene.expect_error("wp_fifo_manager_v1", wp_fifo_manager_v1::Error::AlreadyExists as u32);
}

pub fn hostile_barriers_of_a_destroyed_surface() {
    for request in [WpFifoV1::set_barrier, WpFifoV1::wait_barrier] {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| {
            let surface = state.compositor().create_surface(qh, ());
            let queue = Queue::new(state, qh, &surface);
            surface.destroy();
            request(&queue.fifo);
        });
        scene.expect_error("wp_fifo_v1", wp_fifo_v1::Error::SurfaceDestroyed as u32);
    }
}

/// The commit is an error only when it is applied, which is not while a request is handled.
pub fn hostile_commit_that_waits_ends_only_the_client() {
    let mut scene = Scene::new();
    // Nothing is sent while the commit waits, or the error may be lost.
    scene.send_too_much(|state, qh, _| {
        let queue = Queue::new(state, qh, state.surface());
        queue.draw(state, qh, 101);
        queue.draw(state, qh, 102);
        state.window_viewport(qh).set_source(0.0, 0.0, 500.0, 500.0);
        queue.draw(state, qh, 103);
    });
    let error = scene.hostile.connection.protocol_error().expect("the error");
    assert_eq!((error.object_interface.as_str(), error.code), ("wp_viewport", wp_viewport::Error::OutOfBuffer as u32));
    // libwayland-server lets go of it only when it hangs up.
    scene.hostile = scene.fixture.client();
    scene.fixture.wait("the hostile window to be removed", || scene.fixture.toplevel("hostile").is_none());
    scene.expect_bystander_is_served();
}

/// The same for a commit that has a configure sent, which is one too many. The limit is in
/// `src/limits.rs`.
pub fn hostile_configures_of_commits_that_wait() {
    let scene = Scene::new();
    scene.start_to_decorate();
    scene.fill();
    let queue = make(&scene.fixture, &scene.hostile, |state, qh| {
        let queue = Queue::new(state, qh, state.surface());
        queue.commit();
        queue
    });
    // Until then the client is within the limit.
    scene.expect_connected();
    scene.expect_end(move |_, _| {
        queue.commit();
        queue.surface.attach(None, 0, 0);
        queue.commit();
        // Asks to be configured again, once without content.
        queue.commit();
    });
}

const MAX_QUEUED_COMMITS: usize = 512;
const MAX_QUEUED_SURFACES: usize = 1 << 14;
const MAX_QUEUED_RECTANGLES: usize = 1 << 18;

/// Has a client pile up commits on so many surfaces that take turns, after a first one on each.
/// All that is needed is sent at once, so that no frame comes in between.
fn pile_up(state: &State, qh: &QueueHandle<State>, surfaces: usize, commits: usize) {
    let queues: Vec<_> =
        (0..surfaces).map(|_| Queue::new(state, qh, &state.compositor().create_surface(qh, ()))).collect();
    // This one does not have to wait.
    queues.iter().for_each(Queue::commit);
    (0..commits).for_each(|i| queues[i % surfaces].commit());
}

/// Barriers are cleared while this goes on, so it is more than would do.
pub fn hostile_limits_commits_that_wait_for_a_barrier() {
    for surfaces in [1, 32] {
        let scene = Scene::new();
        scene.send_too_much_unread(move |state, qh, _| pile_up(state, qh, surfaces, 3 * MAX_QUEUED_COMMITS));
        scene.expect_no_memory("wl_surface");
    }
}

pub fn hostile_limits_commits_that_wait_within_the_limit() {
    for surfaces in [1, 32] {
        let scene = Scene::new();
        // The window needs some for itself.
        scene.send(move |state, qh, _| pile_up(state, qh, surfaces, MAX_QUEUED_COMMITS - 10));
        scene.expect_not_disturbed();
    }
}

/// Commits that take along so many subsurfaces, each with a region of so many rectangles. The first
/// does not wait.
fn commit_trees(state: &State, qh: &QueueHandle<State>, subsurfaces: usize, rectangles: usize, commits: usize) {
    let root = state.compositor().create_surface(qh, ());
    let queue = Queue::new(state, qh, &root);
    let region = state.compositor().create_region(qh, ());
    (0..rectangles as i32).for_each(|y| region.add(0, 2 * y, 1, 1));
    for _ in 0..subsurfaces {
        let surface = state.compositor().create_surface(qh, ());
        state.make_subsurface(qh, &surface, &root);
        surface.set_input_region((rectangles > 0).then_some(&region));
        surface.commit();
    }
    (0..commits + 1).for_each(|_| queue.commit());
}

pub fn hostile_limits_surfaces_of_commits_that_wait() {
    const SUBSURFACES: usize = 1023;
    let most = MAX_QUEUED_SURFACES / (SUBSURFACES + 1);
    let scene = Scene::new();
    scene.send(move |state, qh, _| commit_trees(state, qh, SUBSURFACES, 0, most - 1));
    scene.expect_not_disturbed();
    let scene = Scene::new();
    scene.send_too_much_unread(move |state, qh, _| commit_trees(state, qh, SUBSURFACES, 0, 8 * most));
    scene.expect_no_memory("wl_surface");
}

pub fn hostile_limits_rectangles_of_commits_that_wait() {
    const SUBSURFACES: usize = 16;
    const RECTANGLES: usize = 1024;
    let most = MAX_QUEUED_RECTANGLES / (SUBSURFACES * RECTANGLES);
    let scene = Scene::new();
    scene.send(move |state, qh, _| commit_trees(state, qh, SUBSURFACES, RECTANGLES, most));
    scene.expect_not_disturbed();
    let scene = Scene::new();
    // Not many more, or there are too many copies of the regions, which ends the client as well.
    scene.send_too_much_unread(move |state, qh, _| commit_trees(state, qh, SUBSURFACES, RECTANGLES, 2 * most));
    scene.expect_no_memory("wl_surface");
}

/// What waited does not count anymore, or a video player would be ended after some minutes.
pub fn commits_that_have_waited_do_not_count() {
    for (subsurfaces, rectangles) in [(1000, 0), (16, 1024)] {
        let commits = MAX_QUEUED_SURFACES / 1024 - 2;
        let scene = Scene::new();
        let queue = make(&scene.fixture, &scene.hostile, move |state, qh| {
            let region = state.compositor().create_region(qh, ());
            (0..rectangles).for_each(|y| region.add(0, 2 * y, 1, 1));
            for _ in 0..subsurfaces {
                let (surface, _) = state.empty_subsurface(qh);
                surface.set_input_region((rectangles > 0).then_some(&region));
                surface.commit();
            }
            Queue::new(state, qh, state.surface())
        });
        for width in 101..105 {
            let queue = queue.clone();
            scene.send(move |state, qh, _| {
                (0..commits).for_each(|_| queue.commit());
                queue.draw(state, qh, width);
            });
            scene.fixture.wait_for_toplevel("hostile", |t| t.width as i32 == width);
        }
        scene.expect_not_disturbed();
    }
}

/// The same if each is the last one of its surface, which nothing replaces.
pub fn last_commits_of_surfaces_do_not_count() {
    const SURFACES: usize = 200;
    let scene = Scene::new();
    for _ in 0..=MAX_QUEUED_COMMITS / SURFACES {
        scene.fixture.settle();
        let before = scene.hostile.log(|log| log.frames);
        scene.send(|state, qh, connection| {
            for _ in 0..SURFACES {
                let (surface, role) = state.subsurface_in(qh, state.surface(), (0, 0));
                role.set_desync();
                let queue = Queue::new(state, qh, &surface);
                queue.commit();
                surface.frame(qh, ());
                queue.commit();
                flush(connection);
            }
        });
        let all = before + SURFACES as u32;
        scene.fixture.wait("the last commits to be applied", || scene.hostile.log(|log| log.frames >= all));
    }
    scene.expect_not_disturbed();
}

/// Nor does a commit that has nothing to wait for, whatever it takes along.
pub fn commit_without_a_barrier_does_not_count() {
    let scene = Scene::new();
    scene.send(|state, qh, connection| {
        let region = state.compositor().create_region(qh, ());
        for y in 0..4096 {
            region.add(0, 2 * y, 1, 1);
            flush(connection);
        }
        for _ in 0..=MAX_QUEUED_RECTANGLES / 4096 {
            let (surface, _) = state.empty_subsurface(qh);
            surface.set_input_region(Some(&region));
            surface.commit();
        }
        state.commit();
    });
    scene.expect_not_disturbed();
}

/// Those in the regions of the surfaces that commit count, not only those of their subsurfaces. No
/// surface alone goes beyond a limit here.
pub fn hostile_limits_rectangles_of_many_surfaces() {
    const RECTANGLES: i32 = 4096;
    let scene = Scene::new();
    scene.send_too_much(|state, qh, connection| {
        let region = state.compositor().create_region(qh, ());
        for y in 0..RECTANGLES {
            region.add(0, 2 * y, 1, 1);
            flush(connection);
        }
        let queues = [(); 8].map(|()| Queue::new(state, qh, &state.compositor().create_surface(qh, ())));
        queues.iter().for_each(|queue| queue.surface.set_input_region(Some(&region)));
        // Five times the limit, as barriers are cleared meanwhile.
        (0..40).for_each(|_| queues.iter().for_each(Queue::commit));
    });
    scene.expect_no_memory("wl_surface");
}

/// Becoming synchronized and back has what waits applied with another commit, which counts, too.
pub fn hostile_limits_commits_made_by_changing_the_mode() {
    let scene = Scene::new();
    scene.send_too_much_unread(|state, qh, _| {
        let (surface, role) = state.subsurface_in(qh, state.surface(), (0, 0));
        role.set_desync();
        let queue = Queue::new(state, qh, &surface);
        // Enough to wait until all is handled, and still within the limit.
        (0..MAX_QUEUED_COMMITS / 2).for_each(|_| queue.commit());
        for _ in 0..4 * MAX_QUEUED_COMMITS {
            role.set_sync();
            role.set_desync();
        }
    });
    scene.expect_no_memory("wl_surface");
}

/// A client that keeps as many waiting as it can, while others are served.
pub fn others_are_served_while_commits_wait() {
    let scene = Scene::new();
    let connection = scene.hostile.connection.clone();
    make(&scene.fixture, &scene.hostile, move |state, qh| {
        pile_up(state, qh, 1, MAX_QUEUED_COMMITS - 10);
        wait_until_handled(&connection);
    });
    let start = Instant::now();
    scene.expect_bystander_is_served();
    assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
}
