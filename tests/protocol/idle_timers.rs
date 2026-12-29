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

use crate::client::Client;
use crate::{client_that_keeps_asking, Fixture, BLUE, KEY_A, RED};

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
