//! Tests of what a client hears of the pointer when windows change under it while it rests.

use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use i_slint_core::input::TouchPhase;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model};
use slint_wayland_compositor::Compositor;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use super::{bound_window, count_mouse_motions, move_to, run_event_loop_for, touch, wait};
use super::{Client, Grab, Heard, Shape, Shared, TestWindow, WaylandCompositor, HEIGHT, ITEM, WIDTH};

/// More than it takes for the pointer to be looked at again after a change.
const LONG: Duration = Duration::from_millis(500);
/// A place in the window of the client.
const PLACE: (f64, f64) = (150.0, 40.0);

fn place() -> (f32, f32) {
    (ITEM.0 + PLACE.0 as f32, ITEM.1 + PLACE.1 as f32)
}

fn heard(client: &Shared) -> Vec<Heard> {
    client.heard.lock().unwrap().clone()
}

/// What the client is told next, and that this is all.
fn hears(client: &Shared, expected: &[Heard]) {
    wait(&format!("{expected:?}"), || heard(client).len() >= expected.len());
    hears_only(client, expected);
}

/// Waits for longer than it takes to be told something.
fn hears_only(client: &Shared, expected: &[Heard]) {
    run_event_loop_for(LONG);
    assert_eq!(heard(client), expected);
    client.heard.lock().unwrap().clear();
}

fn resize_client(ui: &TestWindow, client: &Shared, width: i32, height: i32) {
    *client.size.lock().unwrap() = Some((width, height));
    wait("the new size", || {
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        let shown = toplevels.iter().any(|toplevel| (toplevel.width, toplevel.height) == (width as f32, height as f32));
        shown
    });
}

/// A client with the pointer at `PLACE`, which it knows.
fn entered(compositor: &Compositor) -> (std::sync::Arc<Shared>, TestWindow) {
    let client = Client::start(compositor);
    let ui = bound_window(compositor);
    move_to(&ui, place());
    hears(&client, &[Heard::Enter(PLACE.0, PLACE.1)]);
    (client, ui)
}

pub fn window_that_moves_under_the_pointer() {
    let compositor = Compositor::new().unwrap();
    let (client, ui) = entered(&compositor);
    ui.set_desk_x(-20.0);
    hears(&client, &[Heard::Motion(PLACE.0 + 20.0, PLACE.1)]);
    // Steps that follow each other are not told one by one.
    for step in 1..=10 {
        ui.set_desk_x(-20.0 + step as f32);
        run_event_loop_for(Duration::from_millis(10));
    }
    wait("the last step", || heard(&client).last() == Some(&Heard::Motion(PLACE.0 + 10.0, PLACE.1)));
    assert!(heard(&client).len() < 10);
    client.heard.lock().unwrap().clear();
    // Away from the pointer.
    ui.set_desk_x(400.0);
    hears(&client, &[Heard::Leave]);
}

pub fn window_that_shrinks_under_the_pointer() {
    let compositor = Compositor::new().unwrap();
    let (client, ui) = entered(&compositor);
    // The place on the window stays the same.
    resize_client(&ui, &client, WIDTH + 50, HEIGHT + 50);
    hears_only(&client, &[]);
    resize_client(&ui, &client, 100, HEIGHT);
    hears(&client, &[Heard::Leave]);
}

/// The pointer goes to the window that is there now, and only to that one.
pub fn another_window_comes_under_the_pointer() {
    let compositor = Compositor::new().unwrap();
    let (first, ui) = entered(&compositor);
    let second = Client::start(&compositor);
    wait("the second window", || ui.global::<WaylandCompositor>().get_toplevels().row_count() == 2);
    // The items are 300 apart.
    ui.set_desk_x(-300.0);
    hears(&second, &[Heard::Enter(PLACE.0, PLACE.1)]);
    hears_only(&first, &[Heard::Leave]);
    // It has the pointer for good: the next change is told as well.
    ui.set_desk_x(-310.0);
    hears(&second, &[Heard::Motion(PLACE.0 + 10.0, PLACE.1)]);
    hears_only(&first, &[]);
}

/// A window that changes under a finger, or just before it is lifted, has no mouse made up. For
/// the cursor that is `finger_brings_up_no_mouse`, which fails without what prevents it:
/// here the button that is down is reason enough.
pub fn nothing_for_a_finger() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    let motions = count_mouse_motions();
    // The client names no other cursor from here on, for which there could be a motion as well.
    touch(&ui, TouchPhase::Started, place());
    hears(&client, &[Heard::Enter(PLACE.0, PLACE.1), Heard::Button(true)]);
    motions.set(0);
    ui.set_desk_x(-20.0);
    resize_client(&ui, &client, WIDTH + 50, HEIGHT);
    hears_only(&client, &[]);
    assert_eq!(motions.get(), 0, "while the finger was down");
    // The time to look comes after the release.
    ui.set_desk_x(-10.0);
    run_event_loop_for(Duration::from_millis(20));
    touch(&ui, TouchPhase::Ended, place());
    // The motion is that of the finger, which Slint reports again with the release.
    hears(&client, &[Heard::Button(false), Heard::Motion(PLACE.0 + 10.0, PLACE.1), Heard::Leave]);
    assert_eq!(motions.get(), 0, "after the finger was lifted");

    // A mouse that comes to rest is looked for as ever.
    move_to(&ui, place());
    hears(&client, &[Heard::Enter(PLACE.0 + 10.0, PLACE.1)]);
    ui.set_desk_x(-20.0);
    hears(&client, &[Heard::Motion(PLACE.0 + 20.0, PLACE.1)]);
}

fn press(ui: &TestWindow) {
    let position = LogicalPosition::new(place().0, place().1);
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
}

fn release(ui: &TestWindow, (x, y): (f32, f32)) {
    let position = LogicalPosition::new(x, y);
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
}

pub fn nothing_while_a_button_is_down() {
    let compositor = Compositor::new().unwrap();
    let (client, ui) = entered(&compositor);
    press(&ui);
    hears_only(&client, &[Heard::Button(true)]);
    ui.set_desk_x(-20.0);
    resize_client(&ui, &client, WIDTH + 50, HEIGHT);
    hears_only(&client, &[]);
    release(&ui, place());
    hears(&client, &[Heard::Button(false), Heard::Motion(PLACE.0 + 20.0, PLACE.1)]);
}

pub fn nothing_during_a_drag() {
    let compositor = Compositor::new().unwrap();
    let (client, ui) = entered(&compositor);
    *client.grab.lock().unwrap() = Some(Grab::Drag);
    press(&ui);
    wait("the drag", || ui.global::<WaylandCompositor>().get_drag_active());
    move_to(&ui, (place().0 + 1.0, place().1));
    wait("the drag to enter", || heard(&client).contains(&Heard::DragEnter));
    run_event_loop_for(LONG);
    client.heard.lock().unwrap().clear();
    ui.set_desk_x(-20.0);
    resize_client(&ui, &client, WIDTH + 50, HEIGHT);
    hears_only(&client, &[]);
}

pub fn nothing_during_a_resize() {
    let compositor = Compositor::new().unwrap();
    let (client, ui) = entered(&compositor);
    *client.grab.lock().unwrap() = Some(Grab::Resize(ResizeEdge::Right));
    press(&ui);
    wait("the pointer to be taken for the resize", || heard(&client).contains(&Heard::Leave));
    run_event_loop_for(LONG);
    client.heard.lock().unwrap().clear();
    for step in 1..=3 {
        // The client draws in the size it is asked for.
        let by = 10 * step;
        move_to(&ui, (place().0 + by as f32, place().1));
        wait("the size", || {
            let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
            let shown = toplevels.iter().any(|toplevel| toplevel.width == (WIDTH + by) as f32);
            shown
        });
        ui.set_desk_x(-by as f32);
    }
    hears_only(&client, &[]);
}

/// A client that changes its window so that the pointer is elsewhere on it whenever it is told
/// where the pointer is.
pub fn client_that_moves_away_from_the_pointer_comes_to_rest() {
    let compositor = Compositor::new().unwrap();
    let (client, ui) = entered(&compositor);
    client.evasive.store(true, SeqCst);
    move_to(&ui, (place().0 + 1.0, place().1));
    // The motion of the user, and three that nobody made.
    let settles = || {
        wait("the motions", || heard(&client).len() >= 4);
        run_event_loop_for(Duration::from_millis(1000));
        assert_eq!(heard(&client).len(), 4, "it goes on");
        client.heard.lock().unwrap().clear();
    };
    settles();
    move_to(&ui, (place().0 + 2.0, place().1));
    settles();
}

/// What the first client used up is not missing for the second.
pub fn another_window_comes_after_too_many_changes() {
    let compositor = Compositor::new().unwrap();
    let (first, ui) = entered(&compositor);
    first.evasive.store(true, SeqCst);
    move_to(&ui, (place().0 + 1.0, place().1));
    wait("the motions", || heard(&first).len() >= 4);
    run_event_loop_for(LONG);
    assert_eq!(heard(&first).len(), 4, "it goes on");
    first.evasive.store(false, SeqCst);
    // The cursor of a window without the pointer: leaving it is then no change of the cursor,
    // for which Slint would be given a motion as well.
    *first.now.lock().unwrap() = Some(Shape::Default);
    wait("the cursor", || ui.global::<WaylandCompositor>().get_cursor_name() == "default");
    first.heard.lock().unwrap().clear();

    let second = Client::start(&compositor);
    wait("the second window", || ui.global::<WaylandCompositor>().get_toplevels().row_count() == 2);
    ui.set_desk_x(-300.0);
    hears(&second, &[Heard::Enter(PLACE.0 + 1.0, PLACE.1)]);
    hears_only(&first, &[Heard::Leave]);
    // More changes than would be left if those of the first counted.
    for by in [10.0, 20.0] {
        ui.set_desk_x(-300.0 - by);
        hears(&second, &[Heard::Motion(PLACE.0 + 1.0 + by as f64, PLACE.1)]);
    }
    hears_only(&first, &[]);
}

/// Slint gets one motion, once the windows have kept still for a while, and none after that.
pub fn one_look_after_the_last_of_many_changes() {
    // The changes have to follow each other sooner than the compositor looks, which is after 100 ms. A
    // busy machine may not manage that at the first attempt. Each starts over, as what a client was
    // told in one would not be told again in the next.
    let steps = 20;
    let in_time = (0..20).any(|_| {
        let compositor = Compositor::new().unwrap();
        let (client, ui) = entered(&compositor);
        let motions = count_mouse_motions();
        let mut longest = Duration::ZERO;
        for step in 1..=steps {
            let begin = Instant::now();
            ui.set_desk_x(-step as f32);
            run_event_loop_for(Duration::from_millis(20));
            longest = longest.max(begin.elapsed());
        }
        if longest >= Duration::from_millis(70) {
            return false;
        }
        assert_eq!(motions.get(), 0, "looked before the last change");
        run_event_loop_for(LONG);
        assert_eq!(motions.get(), 1);
        hears_only(&client, &[Heard::Motion(PLACE.0 + steps as f64, PLACE.1)]);
        true
    });
    assert!(in_time, "the machine is too busy");
}

/// What a window is like is known once its client has drawn in the size it was asked for. One that
/// never does is waited for only so long, and anew with the next change.
pub fn client_that_does_not_answer_is_waited_for() {
    for only_acknowledges in [false, true] {
        let compositor = Compositor::new().unwrap();
        let (client, ui) = entered(&compositor);
        let flag = if only_acknowledges { &client.only_acknowledges } else { &client.ignores_configures };
        flag.store(true, SeqCst);
        let id = ui.global::<WaylandCompositor>().get_toplevels().row_data(0).unwrap().id;
        compositor.resize(id as u32, (WIDTH + 50) as f32, HEIGHT as f32);
        for by in [10.0, 20.0] {
            ui.set_desk_x(-by);
            // Five times as long as for one that has answered.
            hears_only(&client, &[]);
            hears(&client, &[Heard::Motion(PLACE.0 + by as f64, PLACE.1)]);
        }
    }
}
