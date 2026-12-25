//! What a client is told about scrolling, in particular about distances that are very large, very
//! small or nothing at all.

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use slint_wayland_compositor::MAX_SIZE;
use wayland_client::protocol::{wl_pointer, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};

use crate::client::{Client, PointerEvent, State};
use crate::{run_event_loop_for, Fixture, BLUE, RED};

/// The events of a pointer of a seat of version 8, which has notches in 120ths.
#[derive(Default)]
struct Wheel(Vec<wl_pointer::Event>);

impl Dispatch<wl_pointer::WlPointer, Arc<Mutex<Wheel>>> for State {
    fn event(
        _: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        wheel: &Arc<Mutex<Wheel>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        wheel.lock().unwrap().0.push(event);
    }
}

/// Another pointer of a client, next to the one of version 5 that every client has.
fn wheel_of(fixture: &Fixture, client: &Client) -> Arc<Mutex<Wheel>> {
    let wheel = Arc::<Mutex<Wheel>>::default();
    let data = wheel.clone();
    client.run(move |state, qh| {
        let seat: wl_seat::WlSeat = state.bind_again(qh, 8);
        seat.get_pointer(qh, data);
    });
    fixture.settle();
    wheel
}

/// The vertical distances in 120ths of a notch.
fn value120(wheel: &Mutex<Wheel>) -> Vec<i32> {
    let vertical = |event: &wl_pointer::Event| match event {
        wl_pointer::Event::AxisValue120 { axis: WEnum::Value(wl_pointer::Axis::VerticalScroll), value120 } => {
            Some(*value120)
        }
        _ => None,
    };
    wheel.lock().unwrap().0.iter().filter_map(vertical).collect()
}

fn vertical(client: &Client) -> Vec<f64> {
    let distance = |event: &PointerEvent| match event {
        PointerEvent::Axis(0, distance) => Some(*distance),
        _ => None,
    };
    client.log(|log| log.pointer.iter().filter_map(distance).collect())
}

/// smithay adds up the 120ths for clients with a `wl_seat` older than version 8 until they make a
/// whole notch. Here a rest of 32 is left of the first distance.
pub fn extreme_distances_do_no_harm() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    for distance in [-16.0, -1e30, f32::MAX, f32::MIN] {
        fixture.compositor.pointer_axis(distance, distance);
    }
    let limit = f64::from(MAX_SIZE) / 4.0;
    fixture.wait("all distances", || vertical(&client).len() >= 4);
    assert_eq!(vertical(&client), [4.0, limit, -limit, limit]);
}

/// What is kept for a client that does not read is told at once, and added up by smithay to
/// what is left of the step before.
pub fn what_is_kept_for_a_busy_client_stays_in_bounds() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, toplevel) = fixture.client_with_window("busy", 400, 300, RED);
    compositor.pointer_motion(toplevel.id, 5.0, 5.0);
    compositor.pointer_axis(0.0, -16.0);
    fixture.wait("the first step", || vertical(&client).len() == 1);

    let (go_on, may_go_on) = channel::<()>();
    let (busy, is_busy) = channel();
    client.run(move |_, _| {
        busy.send(()).unwrap();
        let _ = may_go_on.recv();
    });
    fixture.wait("the client to be busy", || is_busy.try_recv().is_ok());
    // More than the connection holds.
    for n in 0..3000 {
        compositor.pointer_motion(toplevel.id, 10.0 + (n % 200) as f32, 20.0);
        if n % 100 == 0 {
            run_event_loop_for(Duration::from_millis(1));
        }
    }
    // Far more than fits into an i32 in 120ths of a notch.
    for _ in 0..20_000 {
        compositor.pointer_axis(0.0, f32::MIN);
    }
    drop(go_on);

    fixture.wait("the rest", || vertical(&client).len() == 2);
    assert_eq!(vertical(&client), [4.0, f64::from(1 << 22)]);
}

pub fn small_steps_add_up_to_whole_notches() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let wheel = wheel_of(&fixture, &client);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    // A notch in pieces of 1.2 of its 120ths.
    // Each step is read before the next, or the client counts as behind and gets the rest in one.
    for step in 1..=100 {
        fixture.compositor.pointer_axis(0.0, -0.6);
        fixture.wait("the step", || vertical(&client).len() == step);
    }
    fixture.settle();
    assert_eq!(value120(&wheel).iter().sum::<i32>(), 120);
}

pub fn what_is_left_over_is_not_for_the_next_client() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 200, 100, RED);
    let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let wheel = wheel_of(&fixture, &second);
    // 0.4 of a 120th each, which makes one if both count.
    for (client, id) in [(&first, one.id), (&second, two.id)] {
        fixture.compositor.pointer_motion(id, 10.0, 10.0);
        fixture.compositor.pointer_axis(0.0, -0.2);
        fixture.wait("the step", || vertical(client).len() == 1);
    }
    fixture.settle();
    assert_eq!(value120(&wheel), []);
}

pub fn scrolling_by_nothing_sends_nothing() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let wheel = wheel_of(&fixture, &client);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.settle();
    let before = wheel.lock().unwrap().0.len();
    fixture.compositor.pointer_axis(0.0, 0.0);
    fixture.compositor.pointer_axis(-0.0, 0.0);
    fixture.settle();
    let wheel = wheel.lock().unwrap();
    assert_eq!(wheel.0.len(), before, "{:?}", wheel.0);
}
