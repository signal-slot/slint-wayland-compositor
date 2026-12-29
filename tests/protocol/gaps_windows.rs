//! What broken code for windows, menus, the pointer, the cursor and the limits got past the other
//! tests. Activation tokens and requests that are too old are tested in `src/activation.rs`, and
//! that the image of a destroyed surface is dropped in `src/state.rs`.

use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

use wayland_client::protocol::{wl_pointer, wl_seat, wl_shm};
use wayland_client::{Connection, Dispatch, Proxy as _, QueueHandle, WEnum};
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent, State};
use crate::{BufferRefusal, Cursor, Fixture, RefusalReason, BLUE, BTN_LEFT, KEY_A, RED};

/// What a pointer of its own was told, next to the one every client has.
#[derive(Default)]
struct Told {
    enter_serial: Option<u32>,
    /// Vertical is 0. The steps are whole notches.
    discrete: Vec<(u32, i32)>,
    /// The same with 120 for a notch.
    value120: Vec<(u32, i32)>,
}

impl Dispatch<wl_pointer::WlPointer, Arc<Mutex<Told>>> for State {
    fn event(
        _: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        told: &Arc<Mutex<Told>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap();
        match event {
            wl_pointer::Event::Enter { serial, .. } => told.enter_serial = Some(serial),
            wl_pointer::Event::AxisDiscrete { axis: WEnum::Value(axis), discrete } => {
                told.discrete.push((axis as u32, discrete));
            }
            wl_pointer::Event::AxisValue120 { axis: WEnum::Value(axis), value120 } => {
                told.value120.push((axis as u32, value120));
            }
            _ => {}
        }
    }
}

/// Another pointer of a client, of this version of the seat.
fn own_pointer(client: &Client, version: u32) -> (Arc<Mutex<Told>>, Arc<Mutex<Option<wl_pointer::WlPointer>>>) {
    let told = Arc::<Mutex<Told>>::default();
    let pointer = Arc::new(Mutex::new(None));
    let (data, made) = (told.clone(), pointer.clone());
    client.run(move |state, qh| {
        let seat: wl_seat::WlSeat = state.bind_again(qh, version);
        *made.lock().unwrap() = Some(seat.get_pointer(qh, data));
    });
    (told, pointer)
}

/// Runs something on the client's thread and waits until the compositor has answered it.
fn run_and_wait(
    fixture: &Fixture,
    client: &Client,
    command: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static,
) {
    let (done, is_done) = channel();
    client.run(move |state, qh| {
        command(state, qh);
        done.send(()).unwrap();
    });
    fixture.wait("the client", || is_done.try_recv().is_ok());
    fixture.settle();
}

/// Shows a buffer of any size in the window, without writing any of it: the file behind the pool
/// has that size and nothing in it.
fn paint_sparse(state: &mut State, qh: &QueueHandle<State>, width: i32, height: i32) {
    let size = i32::try_from(i64::from(width) * i64::from(height) * 4).expect("a pool of that size");
    // SAFETY: plain libc calls on a file descriptor that is owned right away.
    #[allow(clippy::useless_conversion)] // `off_t` is wider than `i32` on 64-bit targets only.
    let fd = unsafe {
        let fd = libc::memfd_create(c"test-sparse".as_ptr(), libc::MFD_CLOEXEC);
        assert!(fd >= 0, "memfd_create failed");
        let fd = OwnedFd::from_raw_fd(fd);
        assert_eq!(libc::ftruncate(fd.as_raw_fd(), size.into()), 0, "ftruncate failed");
        fd
    };
    let shm: wl_shm::WlShm = state.bind_again(qh, 1);
    let pool = shm.create_pool(fd.as_fd(), size, qh, ());
    let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    let surface = state.surface();
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, width, height);
    surface.commit();
}

fn click(fixture: &Fixture, id: u32) {
    fixture.compositor.activate(id);
    fixture.compositor.pointer_motion(id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
}

pub fn a_menu_with_a_grab_passes_scrolling_on() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    click(&fixture, one.id);
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    fixture.settle();

    let scrolled = || client.log(|log| log.pointer.iter().filter(|e| matches!(e, PointerEvent::Axis(..))).count());
    // Over the menu, and over the window next to it.
    for (count, (x, y)) in [(1, (25.0, 35.0)), (2, (150.0, 80.0))] {
        fixture.compositor.pointer_motion(one.id, x, y);
        fixture.compositor.pointer_axis(0.0, 60.0);
        fixture.wait("the wheel", || scrolled() == count);
    }
    assert_eq!(client.log(|log| log.popups_done), 0);
}

pub fn the_wheel_is_told_in_notches() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    // From version 8 of the seat on, notches are told in 120ths.
    let (old, _old_pointer) = own_pointer(&client, 5);
    let (new, _new_pointer) = own_pointer(&client, 8);
    fixture.settle();
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    // One notch of the wheel, and two sideways, as Slint reports them.
    fixture.compositor.pointer_axis(120.0, 60.0);

    let sorted = |mut steps: Vec<(u32, i32)>| {
        steps.sort_unstable();
        steps
    };
    fixture.wait("the wheel", || old.lock().unwrap().discrete.len() == 2 && new.lock().unwrap().value120.len() == 2);
    assert_eq!(sorted(old.lock().unwrap().discrete.clone()), [(0, -1), (1, -2)]);
    assert_eq!(sorted(new.lock().unwrap().value120.clone()), [(0, -120), (1, -240)]);
}

pub fn a_window_without_content_is_not_activated_next() {
    let fixture = Fixture::new();
    let (first, _) = fixture.client_with_window("a", 200, 100, RED);
    let (_second, b) = fixture.client_with_window("b", 200, 100, BLUE);
    // The newest window, which would be taken before one that is older and never activated.
    let empty = fixture.client();
    run_and_wait(&fixture, &empty, |state, qh| {
        state.show(qh, "empty", 50, 50, RED);
        state.withhold_content();
    });
    fixture.wait("the window without content", || empty.log(|log| !log.configures.is_empty()));
    fixture.compositor.activate(b.id);
    fixture.wait_for_toplevel("b", |t| t.activated);

    fixture.compositor.set_minimized(b.id, true);
    fixture.wait_for_toplevel("a", |t| t.activated);
    fixture.wait("the keyboard", || first.log(|log| log.keyboard_focus));
    assert!(!empty.log(|log| log.keyboard_focus));
}

pub fn a_window_activated_again_is_next_by_its_last_activation() {
    let fixture = Fixture::new();
    let (_first, a) = fixture.client_with_window("a", 200, 100, RED);
    let (_second, b) = fixture.client_with_window("b", 200, 100, BLUE);
    let (_third, c) = fixture.client_with_window("c", 200, 100, RED);
    for id in [a.id, b.id, a.id, c.id] {
        fixture.compositor.activate(id);
    }
    fixture.wait_for_toplevel("c", |t| t.activated);

    // Used last before "c" is "a", although "b" was first activated after it.
    fixture.compositor.set_minimized(c.id, true);
    fixture.wait_for_toplevel("a", |t| t.activated);
    assert!(!fixture.toplevel("b").unwrap().activated);
}

/// A menu that was made by hand, to open another one in it.
type Menus = Arc<Mutex<Vec<(u32, XdgSurface, XdgPopup)>>>;

/// Opens a menu with a grab in the last one, or in the window, for the last press.
fn open_menu(fixture: &Fixture, client: &Client, menus: &Menus) {
    let menus = menus.clone();
    run_and_wait(fixture, client, move |state, qh| {
        let mut menus = menus.lock().unwrap();
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        let popup = state.make_popup(qh, &xdg_surface, menus.last().map(|(_, parent, _)| parent));
        state.grab_for(&popup);
        surface.commit();
        menus.push((surface.id().protocol_id(), xdg_surface, popup));
    });
}

pub fn a_submenu_of_a_menu_that_kept_the_keyboard_gets_its_grab() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 200, 100, RED);
    let (_second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.activate(two.id);
    fixture.wait_for_toplevel("two", |t| t.activated);

    // A window that is not active opens a menu for a press, which takes the keyboard.
    let compositor = &fixture.compositor;
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the press", || first.log(|log| log.pointer.len() == 3));
    let menus = Menus::default();
    open_menu(&fixture, &first, &menus);

    // The menu keeps the keyboard, and the pointer is nowhere: the keyboard is all that says
    // that the user is dealing with this client.
    compositor.pointer_leave();
    fixture.wait("the pointer to leave", || first.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));
    open_menu(&fixture, &first, &menus);
    assert!(fixture.toplevel("two").unwrap().activated);

    assert_eq!(first.log(|log| log.popups_done), 0);
    let submenu = menus.lock().unwrap().last().unwrap().0;
    assert_eq!(first.log(|log| log.keyboard_entered.last().copied()), Some(submenu));
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
    fixture.wait("the keys", || first.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
}

pub fn a_press_on_nothing_after_a_move_counts_for_no_window() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    client.run(|state, _| state.start_move(0));
    fixture.wait_for_toplevel("one", |t| t.moving);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.moving);

    // The pointer is reported to be elsewhere, and pressed there.
    compositor.pointer_leave();
    compositor.pointer_button(BTN_LEFT, true);
    run_and_wait(&fixture, &client, |state, _| state.start_move(0));
    assert!(!fixture.toplevel("one").unwrap().moving);
    compositor.pointer_button(BTN_LEFT, false);
}

pub fn a_position_told_for_no_window_is_not_kept_for_a_later_one() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    compositor.set_item_position(one.id, 0.0, 0.0);
    compositor.set_item_position(one.id + 1, 300.0, 0.0);
    let (late, two) = fixture.client_with_window("two", 200, 100, BLUE);
    assert_eq!(two.id, one.id + 1);

    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    client.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the drag", || fixture.drag.borrow().active);
    // Nothing is where "two" would be if the position had been kept.
    compositor.pointer_motion(one.id, 310.0, 10.0);
    fixture.settle();
    assert_eq!(late.log(|log| log.drag.clone()), Vec::<String>::new());

    // It is a target once its position is told.
    compositor.set_item_position(two.id, 300.0, 0.0);
    compositor.pointer_motion(one.id, 311.0, 10.0);
    fixture.wait("the drag to enter", || late.log(|log| log.drag.first().map(String::as_str) == Some("enter 11 10")));
}

pub fn a_resize_ends_with_its_window() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 200, 100, RED);
    let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let compositor = &fixture.compositor;
    compositor.pointer_motion(one.id, 190.0, 90.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || first.log(|log| log.pointer.len() == 2));
    first.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    fixture.wait_for_toplevel("one", |t| t.resizing);
    first.run(|state, _| state.close());
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());

    // The button is still down.
    compositor.pointer_motion(two.id, 20.0, 20.0);
    fixture.wait("the pointer", || second.log(|log| log.pointer.contains(&PointerEvent::Enter(20.0, 20.0))));
    compositor.pointer_button(BTN_LEFT, false);
}

/// Waits until a buffer was refused for its size, and nothing else was.
fn expect_too_large(fixture: &Fixture, id: u32) {
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    let refusal = BufferRefusal { toplevel: Some(id), reason: RefusalReason::TooLarge };
    assert_eq!(*fixture.refusals.borrow(), [refusal]);
}

pub fn a_buffer_that_is_too_high_is_not_taken() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| paint_sparse(state, qh, 1, 16384));
    fixture.wait_for_toplevel("one", |t| t.height == 16384.0);
    client.run(|state, qh| paint_sparse(state, qh, 1, 16385));
    expect_too_large(&fixture, one.id);
    assert!(fixture.toplevel("one").is_none());
}

pub fn a_buffer_of_too_many_pixels_is_not_taken() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 50, 50, RED);
    // No room for it either, so that nothing of this size is allocated if it were taken for one
    // that is only too much for now.
    fixture.compositor.set_shm_memory_limit(1 << 20);
    // Within the limit in either direction, and one row more than 8192 x 8192.
    client.run(|state, qh| paint_sparse(state, qh, 16384, 4097));
    expect_too_large(&fixture, one.id);
}

pub fn the_memory_of_a_destroyed_surface_is_free_again() {
    let fixture = Fixture::new();
    // Room for one window of 40000 bytes.
    fixture.compositor.set_shm_memory_limit(50_000);
    let (client, _) = fixture.client_with_window("one", 100, 100, RED);
    for title in ["two", "three"] {
        client.run(move |state, qh| {
            state.close();
            state.show(qh, title, 100, 100, BLUE);
        });
        fixture.wait_for_toplevel(title, |t| !t.views.is_empty());
    }
    assert_eq!(*fixture.refusals.borrow(), []);
}

pub fn a_destroyed_cursor_surface_leaves_the_default_cursor() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 100, 100, RED);
    let (told, pointer) = own_pointer(&client, 5);
    fixture.settle();
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.wait("the pointer to enter", || told.lock().unwrap().enter_serial.is_some());

    let surface = Arc::new(Mutex::new(None));
    let made = surface.clone();
    client.run(move |state, qh| {
        let cursor = state.compositor().create_surface(qh, ());
        let serial = told.lock().unwrap().enter_serial.unwrap();
        pointer.lock().unwrap().as_ref().unwrap().set_cursor(serial, Some(&cursor), 0, 0);
        let pool = state.pool(qh);
        cursor.attach(Some(&state.small_buffer(qh, &pool)), 0, 0);
        cursor.commit();
        pool.destroy();
        *made.lock().unwrap() = Some(cursor);
    });
    let cursor = || fixture.cursor.borrow().clone();
    fixture.wait("the cursor image", || matches!(cursor(), Some(Cursor::Image { .. })));

    client.run(move |_, _| surface.lock().unwrap().take().unwrap().destroy());
    fixture.wait("the usual pointer", || matches!(cursor(), Some(Cursor::Named("default"))));
}

pub fn a_cursor_that_was_refused_shows_when_a_window_makes_room() {
    let fixture = Fixture::new();
    // Two windows of 40000 bytes, and no room for 64 x 64 pixels of a cursor.
    fixture.compositor.set_shm_memory_limit(90_000);
    let (client, one) = fixture.client_with_window("one", 100, 100, RED);
    let (other, _) = fixture.client_with_window("two", 100, 100, RED);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.wait("the pointer to enter", || client.log(|log| !log.pointer.is_empty()));
    client.run(|state, qh| state.set_cursor(qh, Some((64, BLUE, 3))));
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());

    other.run(|state, _| state.close());
    fixture.wait("the cursor image", || matches!(*fixture.cursor.borrow(), Some(Cursor::Image { .. })));
}

pub fn pools_of_released_buffers_do_not_count() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    let surfaces = Arc::new(Mutex::new(Vec::new()));
    let shown = surfaces.clone();
    let connection = client.connection.clone();
    // Surfaces that show buffers the client has destroyed, which keeps their pools.
    run_and_wait(&fixture, &client, move |state, qh| {
        for index in 0..400 {
            let pool = state.pool(qh);
            let buffer = state.small_buffer(qh, &pool);
            let surface = state.compositor().create_surface(qh, ());
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
            buffer.destroy();
            pool.destroy();
            shown.lock().unwrap().push(surface);
            // Not more file descriptors at once than the connection takes.
            if index % 20 == 19 {
                connection.flush().expect("room for the requests");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    });
    run_and_wait(&fixture, &client, move |_, _| surfaces.lock().unwrap().drain(..).for_each(|s| s.destroy()));
    // Together with those, these would be more than a client may have.
    let connection = client.connection.clone();
    run_and_wait(&fixture, &client, move |state, qh| {
        for index in 0..200 {
            state.pool(qh);
            if index % 20 == 19 {
                connection.flush().expect("room for the requests");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    });
    client.run(|state, qh| state.paint(qh, 60, 60, BLUE));
    fixture.wait_for_toplevel("one", |t| t.width == 60.0);
    assert!(client.is_connected());
}
