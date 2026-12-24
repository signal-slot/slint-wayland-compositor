//! What a mutation run found no other test to notice.

use wayland_client::protocol::wl_shm;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use super::*;

/// A client with shadows around its window says which part of its surface the window is.
pub fn views_leave_the_shadow_outside() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, _| state.set_window_geometry(10, 20, 150, 70));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.width == 150.0);
    let view = &toplevel.views[0];
    assert_eq!((view.x, view.y, view.width, view.height), (-10.0, -20.0, 200.0, 100.0));
}

/// A subsurface and a cursor get their frame callbacks although the window asks for none.
pub fn frame_callbacks_of_subsurfaces_and_cursors() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.wait("the first callback", || client.log(|log| log.frames == 1));

    client.run(|state, qh| state.add_subsurface(qh, 10, 10, 20, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    // Nothing else is left to run the timer for.
    fixture.settle();
    client.run(|state, qh| state.ask_for_frame_of_subsurface(qh));
    fixture.wait("the callback of the subsurface", || client.log(|log| log.frames == 2));

    fixture.compositor.pointer_motion(toplevel.id, 50.0, 50.0);
    fixture.wait("the pointer to enter", || client.log(|log| !log.pointer.is_empty()));
    client.run(|state, qh| state.set_cursor(qh, Some((16, BLUE, 3))));
    fixture.wait("the cursor", || matches!(&*fixture.cursor.borrow(), Some(Cursor::Image { .. })));
    fixture.settle();
    client.run(|state, qh| state.ask_for_frame_of_cursor(qh));
    fixture.wait("the callback of the cursor", || client.log(|log| log.frames == 3));
}

/// A drag that moves off a window leaves it, and nothing is dropped on a window that is not there.
pub fn drag_over_nothing_leaves() {
    let fixture = Fixture::new();
    let (source, one) = fixture.client_with_window("one", 200, 100, RED);
    let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let compositor = &fixture.compositor;
    compositor.set_item_position(one.id, 0.0, 0.0);
    compositor.set_item_position(two.id, 300.0, 0.0);
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || source.log(|log| log.pointer.len() == 2));
    source.run(|state, qh| state.start_drag(qh, "dragged"));
    fixture.wait("the drag to begin", || source.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));

    let last = || target.log(|log| log.drag.last().cloned());
    let move_to = |x: f32, expected: &str| {
        compositor.pointer_motion(one.id, x, 60.0);
        fixture.wait(expected, || last().is_some_and(|event| event.starts_with(expected)));
    };
    move_to(350.0, "enter");
    move_to(250.0, "leave");
    move_to(350.0, "enter");
    compositor.set_minimized(two.id, true);
    move_to(351.0, "leave");

    fixture.settle();
    compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert!(target.log(|log| log.dropped.is_empty()));
}

/// No key is pressed twice or left down, whatever the layout of the host does with Shift.
pub fn keys_are_not_left_down() {
    const KEY_1: u32 = 2;
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    let expect = |keys: &[(u32, bool)]| {
        fixture.settle();
        assert_eq!(client.log(|log| log.keys.clone()), keys);
        client.log.lock().unwrap().keys.clear();
    };

    // A second press of a key that is down is none.
    compositor.key("a", true);
    compositor.key("a", true);
    compositor.key("a", false);
    expect(&[(KEY_A, true), (KEY_A, false)]);

    // Another layout of the host: a character that takes Shift there and none here.
    compositor.key("\u{10}", true);
    compositor.key("1", true);
    expect(&[(KEY_LEFTSHIFT, true), (KEY_LEFTSHIFT, false), (KEY_1, true), (KEY_LEFTSHIFT, true)]);
    // The release can have the text of the other shift level.
    compositor.key("!", false);
    compositor.key("\u{10}", false);
    expect(&[(KEY_1, false), (KEY_LEFTSHIFT, false)]);
}

/// A resize a client asks for has an edge, is the only one, has the pointer, keeps to the maximum
/// size and ends although the client never draws in the last size.
pub fn resize_stays_within_its_rules() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    let id = toplevel.id;
    client.run(|state, _| {
        state.toplevel().set_max_size(240, 120);
        state.commit();
    });
    let press = || {
        compositor.pointer_motion(id, 190.0, 90.0);
        compositor.pointer_button(BTN_LEFT, true);
        fixture.settle();
    };

    // No edge, no resize.
    press();
    client.run(|state, _| state.start_resize(ResizeEdge::None));
    fixture.settle();
    assert!(!fixture.toplevel("one").unwrap().resizing);
    compositor.pointer_button(BTN_LEFT, false);

    press();
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    fixture.wait_for_toplevel("one", |t| t.resizing);
    // One at a time.
    client.run(|state, _| state.start_resize(ResizeEdge::TopLeft));
    fixture.settle();
    assert_eq!(fixture.toplevel("one").unwrap().resize_edges, 10);
    // The pointer is the compositor's meanwhile.
    compositor.pointer_motion(id, 50.0, 50.0);
    fixture.settle();
    assert_eq!(client.log(|log| log.pointer.last().cloned()), Some(PointerEvent::Leave));
    compositor.resize_drag(id, 100.0, 100.0);
    fixture.wait_for_toplevel("one", |t| (t.width, t.height) == (240.0, 120.0));
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| t.resize_edges == 0);

    // A client that never draws in the last size is not waited for.
    press();
    client.run(|state, _| {
        state.follow_size = false;
        state.start_resize(ResizeEdge::BottomRight);
    });
    fixture.wait_for_toplevel("one", |t| t.resizing);
    compositor.resize_drag(id, -40.0, 0.0);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.resizing && t.resize_edges == 0);
}

/// Clients are told every size of the output, and a late one the current one alone.
pub fn output_follows_size_and_scale() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let early = fixture.client();
    let last = |client: &Client| client.log(|log| log.output_sizes.last().copied());

    compositor.set_output_size(800, 600);
    fixture.wait("the size", || last(&early) == Some((800, 600)));
    compositor.set_output_size(640, 480);
    fixture.wait("the next size", || last(&early) == Some((640, 480)));
    compositor.set_output_scale(0.5);
    fixture.wait("the pixels", || last(&early) == Some((320, 240)));

    // The sizes before are no modes of the output anymore.
    let late = fixture.client();
    fixture.wait("the mode", || last(&late).is_some());
    fixture.settle();
    assert_eq!(late.log(|log| log.output_sizes.clone()), [(320, 240)]);
}

/// All of the shared memory limit can be used, and what fits again is shown.
pub fn shared_memory_limit_is_exact() {
    let fixture = Fixture::new();
    let limit = 100 * 100 * 4;
    fixture.compositor.set_shm_memory_limit(limit);
    let refusals = || fixture.refusals.borrow().len();
    // All of the limit can be used, also when it is set once more.
    let (first, _) = fixture.client_with_window("one", 100, 100, RED);
    fixture.compositor.set_shm_memory_limit(limit);
    assert!(!fixture.toplevel("one").unwrap().views.is_empty());
    assert_eq!(refusals(), 0);

    let second = fixture.client();
    second.run(|state, qh| state.show(qh, "two", 50, 50, BLUE));
    fixture.wait("the refusal", || refusals() == 1);
    // A surface that shrinks makes room.
    first.run(|state, qh| state.paint(qh, 50, 50, RED));
    fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    // What is refused again is reported again.
    second.run(|state, qh| state.paint_pixels(qh, (100, 100), wl_shm::Format::Argb8888, |_, _| BLUE, &[]));
    fixture.wait("the second refusal", || refusals() == 2);
}

/// A destroyed wl_subsurface is not shown, and a client that is gone offers no selection.
pub fn destroyed_objects_are_gone() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    first.run(|state, qh| state.add_subsurface(qh, 10, 10, 20, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    first.run(|state, _| state.destroy_subsurface_role());
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);

    // Selections go with the client that offered them.
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    first.run(|state, qh| {
        state.copy(qh, "copied");
        state.select(qh, "selected");
    });
    fixture.settle();
    // Nobody has the keyboard while the client goes away.
    fixture.compositor.set_minimized(one.id, true);
    drop(first);
    fixture.wait("its window to go", || fixture.toplevel("one").is_none());
    fixture.settle();
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    fixture.compositor.activate(two.id);
    fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
    fixture.settle();
    assert_eq!(second.log(|log| (log.clipboard.clone(), log.primary.clone())), (vec![], vec![]));
}

/// A client that has neither the keyboard nor the pointer gets no popup grab, whoever else does.
pub fn popup_of_a_client_without_input() {
    let fixture = Fixture::new();
    let (_client, one) = fixture.client_with_window("one", 50, 50, RED);
    let (other, _) = fixture.client_with_window("two", 50, 50, RED);
    // The pointer is on the window of somebody else, nobody has the keyboard.
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    other.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 5, 5, 20, 20, BLUE);
    });
    fixture.wait("the popup to be closed", || other.log(|log| log.popups_done == 1));
}

/// xdg_popup.reposition is answered with the token it was asked with.
pub fn popup_reposition_is_answered() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    client.run(|state, qh| {
        let positioner = state.positioner(qh);
        positioner.set_size(40, 20);
        positioner.set_anchor_rect(60, 30, 1, 1);
        state.popup().reposition(&positioner, 7);
    });
    fixture.wait("the answer", || client.log(|log| log.repositioned == [7]));
}
