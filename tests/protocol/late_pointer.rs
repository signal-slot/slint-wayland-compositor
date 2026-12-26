//! Pointers a client makes while the pointer is over it already, and the offset of a cursor.

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use slint_wayland_compositor::Cursor;
use wayland_client::protocol::{wl_compositor, wl_pointer, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};

use crate::client::{Client, PointerEvent, State};
use crate::{drag_with_icon, run_event_loop_for, Fixture, BLUE, BTN_LEFT, RED};

/// What a pointer was told.
#[derive(Clone, Debug, PartialEq)]
enum Told {
    /// The serial, the id of the surface, and where on it.
    Enter(u32, u32, f64, f64),
    Leave,
    Motion(f64, f64),
    Button(bool),
    Frame,
}

type Record = Arc<Mutex<Vec<Told>>>;

impl Dispatch<wl_pointer::WlPointer, Record> for State {
    fn event(
        _: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        record: &Record,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_pointer::Event;
        let told = match event {
            Event::Enter { serial, surface, surface_x, surface_y } => {
                Told::Enter(serial, surface.id().protocol_id(), surface_x, surface_y)
            }
            Event::Leave { .. } => Told::Leave,
            Event::Motion { surface_x, surface_y, .. } => Told::Motion(surface_x, surface_y),
            Event::Button { state: WEnum::Value(state), .. } => Told::Button(state == wl_pointer::ButtonState::Pressed),
            Event::Frame => Told::Frame,
            _ => return,
        };
        record.lock().unwrap().push(told);
    }
}

/// Has the client make another pointer, and tells what that is told, also from then on.
fn late_pointer(fixture: &Fixture, client: &Client) -> Record {
    let record = Record::default();
    let events = record.clone();
    client.run(move |state, qh| {
        state.seat().get_pointer(qh, events);
    });
    fixture.settle();
    record
}

fn told(record: &Record) -> Vec<Told> {
    record.lock().unwrap().clone()
}

/// The serial of the last enter the first pointer of the client got, and the id of the window's
/// surface and that of its subsurface, if it has one.
fn ids(fixture: &Fixture, client: &Client, has_subsurface: bool) -> (u32, u32, u32) {
    let (tell, ids) = channel();
    client.run(move |state, _| {
        let subsurface = if has_subsurface { state.subsurface().id().protocol_id() } else { 0 };
        tell.send((state.pointer_serial, state.surface().id().protocol_id(), subsurface)).unwrap();
    });
    let result = std::cell::Cell::new(None);
    fixture.wait("the ids", || {
        result.set(result.get().or(ids.try_recv().ok()));
        result.get().is_some()
    });
    result.get().unwrap()
}

/// How often the first pointer of the client was told that it entered.
fn enters_of_the_first(client: &Client) -> usize {
    client.log(|log| log.pointer.iter().filter(|event| matches!(event, PointerEvent::Enter(..))).count())
}

pub fn enters_once_where_the_pointer_is() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    // Positions of the UI are relative to the window geometry, those of a client to its surface.
    client.run(|state, _| state.set_window_geometry(5, 7, 190, 90));
    fixture.wait_for_toplevel("one", |t| t.width == 190.0);
    fixture.compositor.pointer_motion(toplevel.id, 1.0, 1.0);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    fixture.wait("the motion", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Motion(15.0, 27.0))));
    let (serial, surface, _) = ids(&fixture, &client, false);

    let late = late_pointer(&fixture, &client);
    assert_eq!(told(&late), [Told::Enter(serial, surface, 15.0, 27.0), Told::Frame]);
    assert_eq!(client.log(|log| log.pointer.len()), 2, "the first pointer was told something");

    fixture.compositor.pointer_motion(toplevel.id, 11.0, 21.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.compositor.pointer_leave();
    fixture.settle();
    let rest = [
        Told::Motion(16.0, 28.0),
        Told::Frame,
        Told::Button(true),
        Told::Frame,
        Told::Button(false),
        Told::Frame,
        Told::Leave,
        Told::Frame,
    ];
    assert_eq!(told(&late)[2..], rest);
    assert_eq!(enters_of_the_first(&client), 1);
}

pub fn enters_a_subsurface() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| {
        state.add_subsurface(qh, 30, 40, 50, 50, BLUE);
        state.commit();
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    fixture.compositor.pointer_motion(toplevel.id, 35.0, 46.0);
    fixture.settle();
    let (serial, _, subsurface) = ids(&fixture, &client, true);
    let late = late_pointer(&fixture, &client);
    assert_eq!(told(&late), [Told::Enter(serial, subsurface, 5.0, 6.0), Told::Frame]);
}

/// The event `frame` came with version 5.
pub fn old_one_enters_without_a_frame() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    fixture.settle();
    let (serial, surface, _) = ids(&fixture, &client, false);
    let late = Record::default();
    let events = late.clone();
    client.run(move |state, qh| {
        state.bind_again::<wl_seat::WlSeat>(qh, 4).get_pointer(qh, events);
    });
    fixture.settle();
    assert_eq!(told(&late), [Told::Enter(serial, surface, 10.0, 20.0)]);
}

pub fn of_another_client_is_told_nothing() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let (other, _) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    fixture.settle();
    assert_eq!(told(&late_pointer(&fixture, &other)), []);
    assert_eq!(enters_of_the_first(&client), 1);

    // Neither is one of the client the pointer has left.
    fixture.compositor.pointer_leave();
    assert_eq!(told(&late_pointer(&fixture, &client)), []);
}

/// The pointer stays with the window that got the press, wherever it moves, and also when the
/// button goes up, until it moves again.
pub fn enters_outside_of_the_window_with_a_press() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_motion(toplevel.id, -30.0, 120.0);
    fixture.settle();
    let (serial, surface, _) = ids(&fixture, &client, false);
    let entered = [Told::Enter(serial, surface, -30.0, 120.0), Told::Frame];
    assert_eq!(told(&late_pointer(&fixture, &client)), entered);

    fixture.compositor.pointer_button(BTN_LEFT, false);
    assert_eq!(told(&late_pointer(&fixture, &client)), entered);
    assert_eq!(enters_of_the_first(&client), 1);
}

/// While something is dragged no surface has the pointer. It goes to the one below when that is
/// dropped, without another motion.
pub fn enters_after_a_drag() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    drag_with_icon(&fixture, &client, &toplevel);
    let during = late_pointer(&fixture, &client);
    assert_eq!(told(&during), []);

    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    let (serial, surface, _) = ids(&fixture, &client, false);
    let entered = Told::Enter(serial, surface, 10.0, 10.0);
    assert_eq!(told(&during).iter().filter(|told| matches!(told, Told::Enter(..))).collect::<Vec<_>>(), [&entered]);
    assert_eq!(told(&late_pointer(&fixture, &client)), [entered, Told::Frame]);
}

/// The position that is held back for a client that does not read is the one to enter at.
pub fn of_a_busy_client_enters_at_the_last_position() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 400, 300, RED);
    fixture.compositor.pointer_motion(toplevel.id, 5.0, 5.0);
    fixture.settle();
    let (serial, surface, _) = ids(&fixture, &client, false);

    let late = Record::default();
    let events = late.clone();
    let (busy, is_busy) = channel();
    let (make, may_make) = channel::<()>();
    let (made, is_made) = channel();
    let (read, may_read) = channel::<()>();
    let connection = client.connection.clone();
    let held = client.mark_held();
    client.run(move |state, qh| {
        busy.send(()).unwrap();
        may_make.recv().unwrap();
        state.seat().get_pointer(qh, events);
        connection.flush().unwrap();
        made.send(()).unwrap();
        may_read.recv().unwrap();
    });
    fixture.wait("the client to be busy", || is_busy.try_recv().is_ok());
    // More than a connection holds.
    for n in 0..3000 {
        fixture.compositor.pointer_motion(toplevel.id, 10.0 + (n % 200) as f32, 20.0);
        if n % 100 == 0 {
            run_event_loop_for(Duration::from_millis(1));
        }
    }
    fixture.compositor.pointer_motion(toplevel.id, 33.0, 44.0);
    make.send(()).unwrap();
    fixture.wait("the pointer to be made", || is_made.try_recv().is_ok());
    fixture.settle();
    read.send(()).unwrap();
    drop(held);
    fixture.settle();

    assert_eq!(told(&late), [Told::Enter(serial, surface, 33.0, 44.0), Told::Frame]);
    client.log(|log| {
        assert_eq!(log.pointer.last(), Some(&PointerEvent::Motion(33.0, 44.0)));
        assert!(log.pointer.len() < 500, "nothing was held back");
    });
    assert_eq!(enters_of_the_first(&client), 1);
}

fn hotspot(fixture: &Fixture) -> Option<(f32, f32)> {
    match &*fixture.cursor.borrow() {
        Some(Cursor::Image { hotspot_x, hotspot_y, .. }) => Some((*hotspot_x, *hotspot_y)),
        _ => None,
    }
}

pub fn offset_moves_the_hotspot() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    fixture.settle();
    // `wl_surface.offset` came with version 5, the other surfaces of the client are older.
    let (tell, cursor) = channel();
    client.run(move |state, qh| {
        let surface = state.bind_again::<wl_compositor::WlCompositor>(qh, 5).create_surface(qh, ());
        let pointer = state.seat().get_pointer(qh, Record::default());
        pointer.set_cursor(state.pointer_serial, Some(&surface), 8, 8);
        state.draw_in(qh, &surface, (16, 16), None);
        tell.send((pointer, surface, state.pointer_serial)).unwrap();
    });
    fixture.wait("the cursor", || hotspot(&fixture) == Some((8.0, 8.0)));
    let (pointer, surface, serial) = cursor.try_recv().unwrap();

    let after = |offset: Option<(i32, i32)>| {
        let surface = surface.clone();
        client.run(move |_, _| {
            if let Some((x, y)) = offset {
                surface.offset(x, y);
            }
            surface.commit();
        });
        fixture.settle();
        assert!(client.is_connected());
        hotspot(&fixture).expect("a cursor")
    };
    assert_eq!(after(Some((3, -2))), (5.0, 10.0));
    // It counts once.
    assert_eq!(after(None), (5.0, 10.0));
    assert_eq!(after(Some((-1, 1))), (6.0, 9.0));

    // Asking for a cursor again says where its hotspot is, whatever the offsets were.
    let same = surface.clone();
    client.run(move |_, _| pointer.set_cursor(serial, Some(&same), 4, 4));
    fixture.wait("the new hotspot", || hotspot(&fixture) == Some((4.0, 4.0)));
    assert_eq!(after(Some((1, 1))), (3.0, 3.0));

    let (least, most) = (i32::MIN as f32, i32::MAX as f32);
    assert_eq!(after(Some((i32::MIN, i32::MAX))), (most, (3 - i32::MAX) as f32));
    assert_eq!(after(Some((i32::MIN, i32::MAX))), (most, least));
    assert_eq!(after(Some((i32::MAX, i32::MIN))), (0.0, 0.0));
}

/// Before version 5 the offset comes with the buffer.
pub fn offset_of_a_buffer_moves_the_hotspot() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    fixture.settle();
    client.run(|state, qh| state.set_cursor(qh, Some((16, BLUE, 8))));
    fixture.wait("the cursor", || hotspot(&fixture) == Some((8.0, 8.0)));
    client.run(|state, qh| {
        let buffer = state.small_buffer(qh, &state.pool(qh));
        state.cursor_surface().attach(Some(&buffer), 3, -2);
        state.cursor_surface().commit();
    });
    fixture.wait("the hotspot to move", || hotspot(&fixture) == Some((5.0, 10.0)));
}
