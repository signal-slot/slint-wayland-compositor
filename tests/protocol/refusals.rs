//! What goes on around a buffer that is not shown, because it is too large or there is no room for
//! its copy.

use std::sync::mpsc::channel;

use crate::client::Client;
use crate::{
    color_of, input_method_client, BufferRefusal, Cursor, Fixture, RefusalReason, Toplevel, BLUE, BTN_LEFT, KEY_A, RED,
};

/// Two windows of this size are 160000 bytes.
const WINDOW: (i32, i32) = (200, 100);
/// Wider than anything that is shown, in 80000 bytes.
const TOO_WIDE: (i32, i32) = (20000, 1);

fn window(fixture: &Fixture, title: &'static str, color: u32) -> (Client, Toplevel) {
    fixture.client_with_window(title, WINDOW.0, WINDOW.1, color)
}

/// Types a letter, and waits until this client and no other of these has got it.
fn expect_keys_in(fixture: &Fixture, client: &Client, others: &[&Client]) {
    fixture.settle();
    for client in others.iter().chain([&client]) {
        client.log.lock().unwrap().keys.clear();
    }
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
    fixture.wait("the keys", || client.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
    for other in others {
        assert_eq!(other.log(|log| log.keys.clone()), []);
    }
}

pub fn lowering_the_limit_shows_what_fits_then() {
    let fixture = Fixture::new();
    fixture.compositor.set_shm_memory_limit(50_000);
    // 40000 bytes, and then 25600 which do not fit next to them.
    let (_large, _) = fixture.client_with_window("large", 100, 100, RED);
    let small = fixture.client();
    small.run(|state, qh| state.show(qh, "small", 80, 80, BLUE));
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());

    // Less than before, but enough for the small one once the large one is gone.
    fixture.compositor.set_shm_memory_limit(30_000);
    let shown = fixture.wait_for_toplevel("small", |t| !t.views.is_empty());
    assert_eq!(color_of(&shown), BLUE);
    assert!(fixture.toplevel("large").is_none());
}

pub fn a_buffer_that_is_too_large_is_said_to_be_so_without_room_too() {
    let fixture = Fixture::new();
    let (client, one) = window(&fixture, "one", RED);
    fixture.compositor.set_shm_memory_limit(1000);
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    fixture.refusals.borrow_mut().clear();

    client.run(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, RED));
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    let too_large = BufferRefusal { toplevel: Some(one.id), reason: RefusalReason::TooLarge };
    assert_eq!(*fixture.refusals.borrow(), [too_large]);
}

pub fn a_buffer_that_cannot_be_read_is_not_said_to_lack_room() {
    let fixture = Fixture::new();
    let (client, one) = window(&fixture, "one", RED);
    fixture.compositor.set_shm_memory_limit(1000);
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    fixture.refusals.borrow_mut().clear();

    // The client is ended for it, and must not read about that before it is looked at.
    let (go_on, may_go_on) = channel::<()>();
    let connection = client.connection.clone();
    client.run(move |state, qh| {
        state.paint_without_memory(qh, WINDOW.0, WINDOW.1);
        connection.flush().unwrap();
        let _ = may_go_on.recv();
    });
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    let unreadable = BufferRefusal { toplevel: Some(one.id), reason: RefusalReason::TooLarge };
    assert_eq!(*fixture.refusals.borrow(), [unreadable]);
    go_on.send(()).unwrap();
    fixture.wait("the client to be disconnected", || !client.is_connected());
}

pub fn the_focus_moves_on_from_a_window_that_is_refused() {
    let fixture = Fixture::new();
    let (first, one) = window(&fixture, "one", RED);
    let (second, two) = window(&fixture, "two", BLUE);
    fixture.compositor.activate(one.id);
    fixture.compositor.activate(two.id);
    expect_keys_in(&fixture, &second, &[&first]);

    second.run(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, BLUE));
    fixture.wait("the window to go", || fixture.toplevel("two").is_none());
    fixture.wait_for_toplevel("one", |t| t.activated);
    expect_keys_in(&fixture, &first, &[&second]);

    // Nobody has the keyboard without another window.
    first.run(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, RED));
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    fixture.wait("the keyboard to leave", || !first.log(|log| log.keyboard_focus));
    assert!(!second.log(|log| log.keyboard_focus));
}

pub fn the_focus_does_not_move_to_what_is_refused_or_types() {
    let fixture = Fixture::new();
    // The window of the input method is the newest one that has room.
    let (small, _) = fixture.client_with_window("small", 50, 50, RED);
    let (first, one) = window(&fixture, "one", RED);
    let (second, two) = window(&fixture, "two", BLUE);
    let typist = input_method_client(&fixture);
    typist.run(|state, qh| state.show(qh, "keys", 40, 40, BLUE));
    fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    fixture.compositor.activate(one.id);
    fixture.compositor.activate(two.id);
    expect_keys_in(&fixture, &second, &[&first, &small]);

    // Both large ones go at once.
    fixture.compositor.set_shm_memory_limit(30_000);
    fixture.wait_for_toplevel("small", |t| t.activated);
    assert!(fixture.toplevel("one").is_none() && fixture.toplevel("two").is_none());
    assert!(!fixture.toplevel("keys").unwrap().activated);
    expect_keys_in(&fixture, &small, &[&first, &second, &typist]);
    // Neither of them was made active on the way.
    assert!(!first.log(|log| log.keyboard_focus));
}

pub fn a_cursor_that_is_refused_leaves_a_pointer() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 100, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.wait("the pointer to enter", || client.log(|log| !log.pointer.is_empty()));
    let cursor = || fixture.cursor.borrow().clone();

    // Room for the window and not for 64 x 64 pixels of a cursor.
    fixture.compositor.set_shm_memory_limit(50_000);
    client.run(|state, qh| state.set_cursor(qh, Some((64, BLUE, 3))));
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    fixture.settle();
    assert!(matches!(cursor(), Some(Cursor::Named("default"))), "{:?}", cursor());

    fixture.compositor.set_shm_memory_limit(1 << 20);
    fixture.wait("the cursor image", || matches!(cursor(), Some(Cursor::Image { .. })));

    // The same for one that was shown until the limit was lowered. It is the smaller one here,
    // so the window goes as well.
    fixture.compositor.set_shm_memory_limit(10_000);
    fixture.wait("the usual pointer", || matches!(cursor(), Some(Cursor::Named("default"))));
}

/// Opens a menu in the window of a client, with a click for it.
fn open_menu(fixture: &Fixture, client: &Client, on: &Toplevel, (width, height): (i32, i32)) {
    fixture.compositor.activate(on.id);
    fixture.compositor.pointer_motion(on.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    client.run(move |state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, width, height, BLUE);
    });
}

pub fn a_menu_that_is_refused_is_closed() {
    let fixture = Fixture::new();
    let (first, one) = window(&fixture, "one", RED);
    let (second, _) = window(&fixture, "two", BLUE);
    // There is no room left for the 40000 bytes of a menu.
    fixture.compositor.set_shm_memory_limit(170_000);
    open_menu(&fixture, &first, &one, (100, 100));
    fixture.wait("the menu to be closed", || first.log(|log| log.popups_done == 1));
    assert_eq!(fixture.refusals.borrow().last().map(|r| r.reason), Some(RefusalReason::MemoryLimit));
    expect_keys_in(&fixture, &first, &[&second]);
    assert!(fixture.toplevel("one").unwrap().activated);
}

pub fn the_menu_of_a_window_that_is_refused_is_closed() {
    // With and without another window for the keyboard.
    for with_another in [true, false] {
        let fixture = Fixture::new();
        let other = with_another.then(|| window(&fixture, "two", BLUE).0);
        let (first, one) = window(&fixture, "one", RED);
        open_menu(&fixture, &first, &one, (40, 20));
        fixture.wait_for_toplevel("one", |t| t.views.len() == 2);

        // The menu itself could be shown.
        first.run(|state, qh| state.paint(qh, TOO_WIDE.0, TOO_WIDE.1, RED));
        fixture.wait("the window to go", || fixture.toplevel("one").is_none());
        fixture.wait("the menu to be closed", || first.log(|log| log.popups_done == 1));
        match &other {
            Some(other) => {
                fixture.wait_for_toplevel("two", |t| t.activated);
                expect_keys_in(&fixture, other, &[&first]);
            }
            None => fixture.wait("the keyboard to leave", || !first.log(|log| log.keyboard_focus)),
        }
    }
}
