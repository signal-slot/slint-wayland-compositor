//! The compositor sleeps while nothing is due, and has to wake up by itself for what is.
//!
//! Without `Compositor::bind()` there is no timer that looks at the window now and then, as there
//! is none once Slint has told about a frame: these tests see only what the frame timer does.

use std::os::fd::AsRawFd;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, PhysicalSize};
use slint_wayland_compositor::ui;
use wayland_client::Connection;

use crate::client::{Client, PointerEvent};
use crate::{client_that_keeps_asking, run_event_loop_for, Fixture, BLUE, KEY_A, RED};

/// How many bytes wait in the socket of a client.
fn unread(client: &Client) -> libc::c_int {
    let mut bytes: libc::c_int = 0;
    let backend = client.connection.backend();
    // SAFETY: FIONREAD writes an int.
    assert_eq!(unsafe { libc::ioctl(backend.poll_fd().as_raw_fd(), libc::FIONREAD, &mut bytes) }, 0);
    bytes
}

/// Reads as many events, unless nothing comes for a second, and returns how many there were. The
/// client says nothing meanwhile, unlike after a command, when it asks for a roundtrip: that makes
/// the compositor write what it still has.
fn read_only(connection: &Connection, expected: usize) -> usize {
    let mut events = 0;
    while events < expected {
        let guard = connection.prepare_read().expect("nobody else reads");
        let mut ready = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: the pointer is to one pollfd that lives for the call.
        if unsafe { libc::poll(&mut ready, 1, 1000) } != 1 {
            break;
        }
        events += guard.read().expect("the compositor");
    }
    events
}

/// What did not fit into the socket of a client arrives once it reads again, although nothing
/// happens by then that makes the compositor write.
pub fn slow_client_gets_the_rest() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("slow", 50, 50, RED);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard", || client.log(|log| log.keyboard_focus));
    // Nothing that the client is waiting for keeps the timer running.
    fixture.settle();
    let (go_on, may_go_on) = channel();
    let (told, is_told) = channel();
    let connection = client.connection.clone();
    let _held = client.mark_held();
    client.run(move |_, _| {
        told.send(0).unwrap();
        let expected = may_go_on.recv().unwrap();
        told.send(read_only(&connection, expected)).unwrap();
    });
    fixture.wait("the client to be busy", || is_told.try_recv().is_ok());

    let mut keys = Vec::new();
    let mut press_and_release = || {
        for pressed in [true, false] {
            fixture.compositor.key("a", pressed);
            keys.push((KEY_A, pressed));
        }
    };
    loop {
        let before = unread(&client);
        press_and_release();
        if unread(&client) == before {
            break;
        }
    }
    // The socket is full. These wait in the compositor, which has room for 4096 bytes.
    (0..10).for_each(|_| press_and_release());
    fixture.settle();

    go_on.send(keys.len()).unwrap();
    let events = std::cell::Cell::new(0);
    fixture.wait("the client to have read", || is_told.try_recv().is_ok_and(|read| events.replace(read) == 0));
    assert_eq!(events.get(), keys.len());
    fixture.wait("the keys", || client.log(|log| log.keys.len()) == keys.len());
    assert_eq!(client.log(|log| log.keys.clone()), keys);
    assert!(client.is_connected());
}

/// The last size a client was asked for while it was behind arrives once it reads again, although it
/// does nothing that would have the compositor look at it.
pub fn slow_client_gets_its_last_size() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("slow", 50, 50, RED);
    client.run(|state, _| state.ignore_configures = true);
    // Nothing that the client is waiting for keeps the timer running.
    fixture.settle();
    let busy = fixture.keep_busy(&client);
    let mut width = 100;
    loop {
        let before = unread(&client);
        width += 1;
        fixture.compositor.resize(toplevel.id, width as f32, 100.0);
        if unread(&client) == before {
            break;
        }
    }
    let size = || client.log(|log| log.configures.last().map(|configure| (configure.0, configure.1)));
    drop(busy);
    fixture.wait("the last size", || size() == Some((width, 100)));
}

/// How often the thread of the event loop has gone to sleep.
fn sleeps() -> libc::c_long {
    // SAFETY: all of it is numbers, for which zero is fine, and the call writes one of them.
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        assert_eq!(libc::getrusage(libc::RUSAGE_THREAD, &mut usage), 0);
        usage.ru_nvcsw
    }
}

/// A client that hangs, maybe for good, does not keep the compositor awake with what is kept for it,
/// and still gets that when it goes on.
pub fn hanging_client_is_looked_at_rarely() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("hangs", 400, 300, RED);
    let compositor = &fixture.compositor;
    compositor.pointer_motion(toplevel.id, 5.0, 5.0);
    fixture.wait("the pointer", || client.log(|log| !log.pointer.is_empty()));

    let hangs = fixture.keep_busy(&client);
    (0..1000).for_each(|n| compositor.pointer_motion(toplevel.id, (n % 100) as f32, 20.0));
    compositor.pointer_motion(toplevel.id, 12.0, 34.0);
    compositor.resize(toplevel.id, 333.0, 222.0);
    run_event_loop_for(Duration::from_secs(2));
    let before = sleeps();
    run_event_loop_for(Duration::from_secs(1));
    let slept = sleeps() - before;
    assert!(slept < 20, "woke up {slept} times in a second");

    drop(hangs);
    let last = PointerEvent::Motion(12.0, 34.0);
    fixture.wait("the last motion", || client.log(|log| log.pointer.last() == Some(&last)));
    fixture.wait_for_toplevel("hangs", |t| (t.width, t.height) == (333.0, 222.0));
}

/// Asks for larger and larger sizes until the client is behind, and returns the last width, which is
/// kept for it. Nothing else is told meanwhile.
fn resize_until_behind(fixture: &Fixture, client: &Client, id: u32) -> i32 {
    for width in 101.. {
        let before = unread(client);
        fixture.compositor.resize(id, width as f32, 100.0);
        if unread(client) == before {
            return width;
        }
    }
    unreachable!()
}

/// Has a client that is held by the result of `mark_held()` read all there is once it is told to, and
/// then tells how long it took until more came, if it did within a second. The client says nothing.
fn read_and_wait(connection: &Connection) -> Option<Duration> {
    let is_ready = |timeout| {
        let backend = connection.backend();
        let mut ready = libc::pollfd { fd: backend.poll_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: the pointer is to one pollfd that lives for the call.
        unsafe { libc::poll(&mut ready, 1, timeout) == 1 }
    };
    while is_ready(0) {
        connection.prepare_read().expect("nobody else reads").read().expect("the compositor");
    }
    let done = Instant::now();
    is_ready(1000).then(|| done.elapsed())
}

/// While one client hangs, another that is behind for a moment gets what was kept for it as soon as
/// ever: how rarely the first is looked at is about that one alone.
pub fn hanging_client_does_not_delay_a_slow_one() {
    const LONG: Duration = Duration::from_millis(300);
    let fixture = Fixture::new();
    let (hanging, first) = fixture.client_with_window("hangs", 50, 50, RED);
    let (slow, second) = fixture.client_with_window("slow", 50, 50, BLUE);
    for client in [&hanging, &slow] {
        client.run(|state, _| state.ignore_configures = true);
    }
    fixture.settle();
    let hangs = fixture.keep_busy(&hanging);
    let kept = resize_until_behind(&fixture, &hanging, first.id);
    run_event_loop_for(Duration::from_secs(4));

    // Right after a look at the one that hangs, or the next one might come in time by chance.
    let next_timer = || slint::platform::duration_until_next_timer_update().expect("nobody looks at the client");
    let mut delays = Vec::new();
    // A machine that is busy can be late, but not every time.
    let was_prompt = (0..5).any(|_| {
        fixture.wait("a long sleep", || next_timer() > LONG);
        let (go_on, may_go_on) = channel();
        let (told, is_told) = channel();
        let connection = slow.connection.clone();
        let held = slow.mark_held();
        slow.run(move |_, _| {
            told.send(None).unwrap();
            may_go_on.recv().unwrap();
            told.send(read_and_wait(&connection)).unwrap();
        });
        fixture.wait("the slow client to be busy", || is_told.try_recv().is_ok());
        let width = resize_until_behind(&fixture, &slow, second.id);
        let next = next_timer();
        go_on.send(()).unwrap();
        let delay = std::cell::Cell::new(None);
        fixture.wait("the slow client to have read", || {
            is_told.try_recv().is_ok_and(|told| {
                delay.set(told);
                true
            })
        });
        let delay = delay.get();
        drop(held);
        let size = || slow.log(|log| log.configures.last().map(|configure| (configure.0, configure.1)));
        fixture.wait("the last size", || size() == Some((width, 100)));
        delays.push((next, delay));
        next < LONG / 4 && delay.is_some_and(|delay| delay < LONG / 2)
    });
    assert!(was_prompt, "when the compositor was to look, and when the size came: {delays:?}");

    assert!(hanging.log(|log| log.configures.iter().all(|configure| configure.0 != kept)));
    drop(hangs);
    let size = || hanging.log(|log| log.configures.last().map(|configure| (configure.0, configure.1)));
    fixture.wait("the size kept for the client that hung", || size() == Some((kept, 100)));
}

/// The timer sleeps for up to a second because of a minimized window. That must not keep others
/// waiting that ask in the meantime.
pub fn sleep_ends_early_for_another_client() {
    let fixture = Fixture::new();
    let (minimized, toplevel) = client_that_keeps_asking(&fixture);
    let (other, _) = fixture.client_with_window("two", 50, 50, RED);
    fixture.compositor.set_minimized(toplevel.id, true);
    fixture.settle();
    let frames = |client: &Client| client.log(|log| log.frames);

    // It asks for the next one right away, and has all of its second to wait then.
    let before = frames(&minimized);
    fixture.wait("a callback while minimized", || frames(&minimized) > before);
    let (before, asked) = (frames(&other), Instant::now());
    other.run(|state, qh| state.paint(qh, 50, 50, BLUE));
    fixture.wait("a callback of the other client", || frames(&other) > before);
    assert!(asked.elapsed() < Duration::from_millis(500), "took {:?}", asked.elapsed());
}

/// Everything that goes on looks at when the timer has to tick, and must not put it off.
pub fn sleep_is_not_put_off_by_other_things() {
    let fixture = Fixture::new();
    let (minimized, toplevel) = client_that_keeps_asking(&fixture);
    let (_other, other) = fixture.client_with_window("two", 50, 50, RED);
    fixture.compositor.set_minimized(toplevel.id, true);
    fixture.settle();
    let before = minimized.log(|log| log.frames);
    fixture.wait("callbacks while the pointer moves", || {
        fixture.compositor.pointer_motion(other.id, 5.0, 5.0);
        minimized.log(|log| log.frames) >= before + 2
    });
}

/// The testing backend tells nothing about its frames, so it is the timer of the latest `bind()`
/// that follows the window here.
pub fn window_is_followed_after_binding_twice() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    let component = ui::DragIcon::new().expect("a component");
    component.window().set_size(PhysicalSize::new(300, 200));
    fixture.compositor.bind(&component);
    fixture.compositor.bind(&component);
    let size = || client.log(|log| log.output_sizes.last().copied());
    fixture.wait("the size of the window", || size() == Some((300, 200)));
    component.window().set_size(PhysicalSize::new(310, 210));
    fixture.wait("the new size of the window", || size() == Some((310, 210)));
}
