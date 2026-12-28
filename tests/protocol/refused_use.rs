//! What ends when the buffer of a window is refused: the use of the window goes with its item, and
//! its client cannot have others configured without end that way.

use std::cell::Cell;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::mpsc::channel;

use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::{wl_shm_pool::WlShmPool, wl_surface::WlSurface};
use wayland_client::QueueHandle;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent, State};
use crate::hostile_limits::wait_until_handled;
use crate::{Cursor, Event, Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED};

/// Wider than anything that is shown, in 80000 bytes.
const TOO_WIDE: (i32, i32) = (20000, 1);
const PRESS: PointerEvent = PointerEvent::Button(BTN_LEFT, true);
/// How many configures of a toplevel can wait for an answer.
const MAX_CONFIGURES: usize = 4096;
/// `xdg_wm_base.error.unresponsive`, which is newer than the version the client uses.
const UNRESPONSIVE: u32 = 6;

fn press_on(fixture: &Fixture, client: &Client, toplevel: &Toplevel) {
    client.log.lock().unwrap().pointer.clear();
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the press", || client.log(|log| log.pointer.last() == Some(&PRESS)));
}

/// Two clients with a window each. The second window is active.
struct Two {
    fixture: Fixture,
    first: Client,
    one: Toplevel,
    second: Client,
    two: Toplevel,
}

impl Two {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.activate(one.id);
        fixture.compositor.activate(two.id);
        fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
        Self { fixture, first, one, second, two }
    }

    fn refuse_second(&self) {
        self.second.run(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, BLUE));
        self.fixture.wait("the window to go", || self.fixture.toplevel("two").is_none());
    }

    fn wait_for_first_to_have_the_keyboard(&self) {
        self.fixture.wait_for_toplevel("one", |t| t.activated);
        self.fixture.wait("the keyboard focus", || self.first.log(|log| log.keyboard_focus));
        self.fixture.wait("the focus to be gone", || !self.second.log(|log| log.keyboard_focus));
    }
}

/// The item of the window is gone, so the UI may never tell that the button is up.
pub fn releases_the_button_of_its_press() {
    let two = Two::new();
    press_on(&two.fixture, &two.second, &two.two);
    two.refuse_second();
    two.fixture.wait("the pointer to leave", || two.second.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));
    // A release would make a click of the press.
    assert!(!two.second.log(|log| log.pointer.contains(&PointerEvent::Button(BTN_LEFT, false))));

    press_on(&two.fixture, &two.first, &two.one);
}

/// When the UI is told that the window is gone, it knows that its cursor is as well: there may be
/// nothing that has it told later.
pub fn takes_its_cursor_along() {
    let two = Two::new();
    press_on(&two.fixture, &two.second, &two.two);
    two.second.run(|state, qh| state.set_cursor(qh, Some((16, BLUE, 3))));
    two.fixture.wait("the cursor", || matches!(*two.fixture.cursor.borrow(), Some(Cursor::Image { .. })));

    let usual_cursor = Cell::new(false);
    let usual_when_gone = Rc::new(Cell::new(None));
    let (tell, id) = (usual_when_gone.clone(), two.two.id);
    two.fixture.compositor.set_event_handler(move |event| match event {
        Event::CursorChanged(cursor) => usual_cursor.set(matches!(cursor, Cursor::Named("default"))),
        Event::ToplevelRemoved(gone) if gone == id => tell.set(Some(usual_cursor.get())),
        _ => {}
    });
    two.second.run(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, BLUE));
    two.fixture.wait("the window to go", || usual_when_gone.get().is_some());
    assert_eq!(usual_when_gone.get(), Some(true));
}

pub fn ends_a_move_and_a_resize() {
    for resize in [false, true] {
        let two = Two::new();
        press_on(&two.fixture, &two.second, &two.two);
        two.second.run(move |state, _| match resize {
            true => state.start_resize(ResizeEdge::BottomRight),
            false => state.start_move(0),
        });
        two.fixture.wait_for_toplevel("two", |t| if resize { t.resizing } else { t.moving });
        two.refuse_second();

        two.fixture.compositor.pointer_motion(two.one.id, 20.0, 20.0);
        let entered = [PointerEvent::Enter(20.0, 20.0)];
        two.fixture.wait("the pointer", || two.first.log(|log| log.pointer == entered));
        press_on(&two.fixture, &two.first, &two.one);
    }
}

/// With and without another motion before the drop.
pub fn leaves_its_drag_going() {
    for with_motion in [false, true] {
        let two = Two::new();
        let compositor = &two.fixture.compositor;
        compositor.set_item_position(two.one.id, 300.0, 0.0);
        compositor.set_item_position(two.two.id, 0.0, 0.0);
        press_on(&two.fixture, &two.second, &two.two);
        two.second.run(|state, qh| state.start_drag(qh, "dragged"));
        two.fixture.wait("the drag", || two.fixture.drag.borrow().active);
        compositor.pointer_motion(two.two.id, 350.0, 60.0);
        two.fixture.wait("the drag over the target", || !two.first.log(|log| log.drag.is_empty()));
        // The target answers by saying that it takes the text.
        two.fixture.settle();

        two.refuse_second();
        assert!(two.fixture.drag.borrow().active);
        if with_motion {
            // An application may go on reporting the pointer for the window it was pressed in.
            compositor.pointer_motion(two.two.id, 360.0, 60.0);
        }
        compositor.pointer_button(BTN_LEFT, false);
        two.fixture.wait("the drop", || two.first.log(|log| log.dropped == ["dragged"]));
        assert!(!two.fixture.drag.borrow().active);
    }
}

/// The UI can hold on to the id of a window that is gone.
pub fn is_not_activated() {
    let two = Two::new();
    two.refuse_second();
    two.wait_for_first_to_have_the_keyboard();

    two.fixture.compositor.activate(two.two.id);
    two.fixture.settle();
    for client in [&two.first, &two.second] {
        client.log.lock().unwrap().keys.clear();
    }
    two.fixture.compositor.key("a", true);
    two.fixture.compositor.key("a", false);
    two.fixture.wait("the keys", || two.first.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
    assert_eq!(two.second.log(|log| log.keys.clone()), []);
    assert!(two.fixture.toplevel("one").unwrap().activated);

    // Drawn in a size that is shown, it can be used again.
    two.second.run(|state, qh| state.paint(qh, 200, 100, BLUE));
    two.fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    two.fixture.compositor.activate(two.two.id);
    two.fixture.wait("the keyboard focus", || two.second.log(|log| log.keyboard_focus));
}

/// One pool for all buffers, as there is a limit on those, too.
fn pool(state: &State, qh: &QueueHandle<State>, size: i32) -> WlShmPool {
    // SAFETY: plain libc calls on a file descriptor that is owned right away.
    #[allow(clippy::useless_conversion)] // `off_t` is wider than `i32` on 64-bit targets only.
    let fd = unsafe {
        let fd = libc::memfd_create(c"test-refused".as_ptr(), libc::MFD_CLOEXEC);
        assert!(fd >= 0, "memfd_create failed");
        assert_eq!(libc::ftruncate(fd, size.into()), 0, "ftruncate failed");
        OwnedFd::from_raw_fd(fd)
    };
    state.bind_again::<WlShm>(qh, 1).create_pool(fd.as_fd(), size, qh, ())
}

/// Shows a part of the pool in a surface.
fn show(qh: &QueueHandle<State>, pool: &WlShmPool, surface: &WlSurface, (width, height): (i32, i32)) {
    let buffer = pool.create_buffer(0, width, height, width * 4, Format::Argb8888, qh, ());
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, width, height);
    surface.commit();
    buffer.destroy();
}

/// Has a client with two windows that answers no configure do something with them until it is
/// ended for it. The other window there is belongs to another client and is minimized.
fn expect_end_of(
    memory: Option<usize>,
    turn: impl Fn(&mut State, &QueueHandle<State>, &WlShmPool, [&WlSurface; 2], &dyn Fn()) + Clone + Send + 'static,
) {
    /// Short enough for a wait, and far more than it takes in all.
    const AT_ONCE: usize = 100;
    const TURNS: usize = 2 * MAX_CONFIGURES + 400;

    let fixture = Fixture::new();
    let (bystander, other) = fixture.client_with_window("bystander", 50, 50, RED);
    fixture.compositor.set_minimized(other.id, true);
    let (client, _) = fixture.client_with_window("one", 4, 4, RED);
    let (tell, told) = channel();
    client.run(move |state, qh| {
        tell.send((state.surface().clone(), pool(state, qh, 80_000))).unwrap();
        state.show(qh, "two", 4, 4, BLUE);
    });
    let two = fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    fixture.compositor.activate(two.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    client.run(|state, _| state.ignore_configures = true);
    if let Some(bytes) = memory {
        fixture.compositor.set_shm_memory_limit(bytes);
    }
    let (first, pool) = told.recv().unwrap();

    let ended = Cell::new(false);
    for start in (0..TURNS).step_by(AT_ONCE) {
        let (first, pool, turn, connection) = (first.clone(), pool.clone(), turn.clone(), client.connection.clone());
        let (done, is_done) = channel();
        client.run(move |state, qh| {
            let second = state.surface().clone();
            for i in start..start + AT_ONCE {
                if connection.backend().last_error().is_some() {
                    break;
                }
                let windows = if i % 2 == 0 { [&first, &second] } else { [&second, &first] };
                turn(state, qh, &pool, windows, &|| wait_until_handled(&connection));
            }
            done.send(connection.backend().last_error().is_some()).unwrap();
        });
        fixture.wait("the requests to be handled", || is_done.try_recv().map(|end| ended.set(end)).is_ok());
        if ended.get() {
            break;
        }
    }
    assert!(ended.get(), "still connected with {} configures", client.log(|log| log.configures.len()));
    let error = client.connection.protocol_error().expect("a protocol error");
    assert_eq!((error.object_interface.as_str(), error.code), ("xdg_wm_base", UNRESPONSIVE), "{error:?}");
    // Not before each of the two windows got about what is allowed.
    let configures = client.log(|log| log.configures.len());
    assert!((MAX_CONFIGURES..2 * MAX_CONFIGURES + 100).contains(&configures), "{configures} configures");
    fixture.wait("the windows to go", || fixture.toplevel("one").is_none() && fixture.toplevel("two").is_none());
    fixture.compositor.activate(other.id);
    fixture.wait("the other client", || bystander.log(|log| log.keyboard_focus));
}

/// One window is shown again and the other refused, which hands on the focus each time.
pub fn in_turn_without_an_answer() {
    expect_end_of(None, |_, qh, pool, [shown, refused], wait| {
        show(qh, pool, shown, (4, 4));
        wait();
        show(qh, pool, refused, TOO_WIDE);
        wait();
    });
}

/// The same with a window that comes back without a commit, as another surface of the client made
/// room for it. Nothing is refused while the client commits.
pub fn shown_by_freed_memory_without_an_answer() {
    const LARGE: (i32, i32) = (50, 50);
    // Room for the 10000 bytes of the bystander and one large buffer, but not for two.
    expect_end_of(Some(21_000), |state, qh, pool, [_, refused], wait| {
        let filler = state.compositor().create_surface(qh, ());
        show(qh, pool, &filler, LARGE);
        wait();
        show(qh, pool, refused, LARGE);
        wait();
        filler.destroy();
        wait();
        show(qh, pool, refused, (4, 4));
        wait();
    });
}
