//! What broken code in the last fixes before the first release got past the other tests: a request to
//! fill the screen, activation that waits for a menu, and the size of windows with subsurfaces. What
//! that is with buffers on the GPU is tested in `src/gpu_part_tests.rs`.

use std::sync::mpsc::channel;
use std::time::Duration;

use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

use crate::uncommitted::Window;
use crate::{input_method_client, run_event_loop_for, Event, Fixture, Handover, BLUE, BTN_LEFT, RED, STATE_FULLSCREEN};

/// The UI answers after two ticks of the timer. The client is told of the state along with the size
/// of the answer, as `shell_change_waits_along_with_the_first_content` has it for maximized windows.
///
/// Also of a client that is behind in reading: what it asks for before its first content cannot be
/// told at the end of the turn then, and is held once the window is announced.
pub fn full_screen_waits_along_with_the_first_content() {
    for is_behind in [false, true] {
        let fixture = Fixture::new();
        let client = fixture.client();
        let other = is_behind.then(|| {
            client.run(|state, qh| state.show(qh, "other", 100, 100, BLUE));
            fixture.wait_for_toplevel("other", |t| !t.views.is_empty())
        });
        client.run(|state, qh| {
            state.show(qh, "one", 200, 100, RED);
            state.withhold_content();
        });
        fixture.wait("the first configure", || client.log(|log| !log.configures.is_empty()));
        fixture.settle();

        // The client does what it is told one step at a time, and reads nothing until the last.
        let (step, next_step) = channel::<()>();
        let (done, is_done) = channel();
        let connection = client.connection.clone();
        client.run(move |state, qh| {
            done.send(()).unwrap();
            next_step.recv().unwrap();
            state.toplevel().set_fullscreen(None);
            if is_behind {
                connection.flush().unwrap();
                done.send(()).unwrap();
                next_step.recv().unwrap();
            }
            state.paint(qh, 200, 100, RED);
            connection.flush().unwrap();
            next_step.recv().unwrap();
        });
        let wait_for_client = || fixture.wait("the client", || is_done.try_recv().is_ok());
        wait_for_client();
        let before = client.log(|log| log.configures.len());
        // Much more than the connection holds.
        if let Some(other) = &other {
            for n in 0..3000 {
                fixture.compositor.pointer_motion(other.id, (n % 90) as f32, 10.0);
            }
        }

        let compositor = fixture.compositor.clone();
        let reads = step.clone();
        let mut is_answered = false;
        fixture.compositor.set_event_handler(move |event| {
            let Event::ToplevelChanged(toplevel) = event else { return };
            if toplevel.fullscreen && !std::mem::replace(&mut is_answered, true) {
                reads.send(()).unwrap();
                // Both ticks are due by the time the event loop goes on. One is what a UI may be late.
                std::thread::sleep(Duration::from_millis(40));
                let (compositor, id) = (compositor.clone(), toplevel.id);
                slint::Timer::single_shot(Default::default(), move || compositor.resize(id, 640.0, 480.0));
            }
        });
        step.send(()).unwrap();
        if is_behind {
            wait_for_client();
            // The compositor reads the request before the content follows.
            run_event_loop_for(Duration::from_millis(50));
            step.send(()).unwrap();
        }
        fixture.wait("a configure", || client.log(|log| log.configures.len() > before));
        fixture.settle_for_ticks();
        let configures = client.log(|log| log.configures[before..].to_vec());
        assert_eq!(configures[0], (640, 480, vec![STATE_FULLSCREEN]), "behind: {is_behind}, of {configures:?}");
    }
}

/// The first window is active and has a menu open. Its client has asked for the activation of another
/// window it has, `sibling`, which waits for the end of the menu. The second window, which is of
/// another client, was active before the first. Returns another token of the first client.
fn with_waiting_activation() -> (Handover, String) {
    let handover = Handover::new();
    let Handover { fixture, first, one, two, .. } = &handover;
    fixture.compositor.activate(two.id);
    handover.expect_second_active();
    handover.activate_first();
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    first.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let token = handover.token(first, |state| Some(state.button_serial()));
    let another = handover.token(first, |state| Some(state.button_serial()));
    first.run(|state, qh| state.show(qh, "sibling", 100, 100, BLUE));
    fixture.wait_for_toplevel("sibling", |t| !t.views.is_empty());
    first.run(move |state, _| state.activate(token));
    fixture.settle();
    assert!(fixture.toplevel("one").unwrap().activated, "it did not wait for the menu");
    (handover, another)
}

fn is_active(handover: &Handover, title: &str) -> bool {
    handover.fixture.toplevel(title).expect("the window").activated
}

/// The client asks for the window it wants last, which is the one that is active already.
pub fn a_later_request_for_the_active_window_replaces_one_that_waits() {
    let (handover, token) = with_waiting_activation();
    handover.first.run(move |state, qh| {
        let activation: XdgActivationV1 = state.bind_again(qh, 1);
        activation.activate(token, state.popup_surface());
    });
    handover.fixture.settle();
    handover.first.run(|state, _| state.close_popup());
    handover.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    handover.fixture.settle();
    assert!(is_active(&handover, "one") && !is_active(&handover, "sibling"));
}

/// The window with the menu is minimized. That the compositor activates the one used before is no
/// choice of the user, so the window that was asked for still gets the focus.
pub fn a_request_outlasts_the_window_that_is_active_next() {
    let (handover, _) = with_waiting_activation();
    handover.fixture.compositor.set_minimized(handover.one.id, true);
    handover.fixture.wait_for_toplevel("sibling", |t| t.activated);
    handover.fixture.settle();
    assert!(is_active(&handover, "sibling") && !is_active(&handover, "two"));
}

/// Activating the on-screen keyboard of an input method, or a window that is gone, gives neither the
/// focus: the user has not turned to another window.
pub fn a_request_outlasts_activations_that_give_no_focus() {
    let (handover, _) = with_waiting_activation();
    let Handover { fixture, first, .. } = &handover;
    let typist = input_method_client(fixture);
    typist.run(|state, qh| state.show(qh, "keys", 200, 100, RED));
    let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    fixture.compositor.activate(keys.id);
    fixture.compositor.activate(12345);
    fixture.settle();
    assert!(is_active(&handover, "one"));
    first.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("sibling", |t| t.activated);
}

/// The size of the window, which has no window geometry and so is as large as all of its surfaces that
/// are shown, once its client has done what it was told.
#[track_caller]
fn expect_size(window: &Window, expected: (f32, f32)) {
    window.fixture.settle();
    assert_eq!(window.fixture.toplevel("one").map(|t| (t.width, t.height)), Some(expected));
}

/// The subsurface is there all the time, and only its size changes. Its client commits nothing else.
pub fn a_window_follows_the_size_of_a_desynchronized_subsurface() {
    let window = Window::new();
    let outer = window.outer.clone();
    window.client.run(move |state, _| {
        outer.role.set_desync();
        state.commit();
    });
    expect_size(&window, (200.0, 100.0));
    // It is at 5,6.
    for (width, expected) in [(300, 305.0), (250, 255.0), (40, 200.0)] {
        let outer = window.outer.clone();
        window.client.run(move |_, _| {
            outer.set_width(width);
            outer.surface.commit();
        });
        expect_size(&window, (expected, 100.0));
    }
}

/// A subsurface that is drawn anew is shown all the time, and the window is as large as before: with
/// a buffer of a single pixel, and with one that takes all the shared memory there may be. The window
/// itself is a single pixel, so that the subsurface is all there is in shared memory.
pub fn a_window_keeps_its_size_while_its_subsurface_is_drawn_anew() {
    for single_pixel in [true, false] {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        client.run(|state, qh| {
            state.new_viewport(qh, state.surface()).set_destination(200, 100);
            state.surface().attach(Some(&state.single_pixel_buffer(qh, RED)), 0, 0);
            state.surface().damage_buffer(0, 0, 1, 1);
            state.commit();
        });
        fixture.settle();
        // 50 by 10 pixels.
        fixture.compositor.set_shm_memory_limit(500 * 4);
        let (send, receive) = channel();
        client.run(move |state, qh| {
            let (surface, role) = state.subsurface_in(qh, state.surface(), (180, 0));
            role.set_desync();
            state.new_viewport(qh, &surface).set_destination(50, 10);
            state.commit();
            send.send(surface).unwrap();
        });
        fixture.settle();
        let surface = receive.recv().unwrap();
        for color in [RED, BLUE, RED] {
            let surface = surface.clone();
            client.run(move |state, qh| {
                if single_pixel {
                    surface.attach(Some(&state.single_pixel_buffer(qh, color)), 0, 0);
                    surface.damage_buffer(0, 0, 1, 1);
                    surface.commit();
                } else {
                    state.paint_on(qh, &surface, (50, 10), |_, _| color);
                }
            });
            fixture.settle();
            assert_eq!(fixture.toplevel("one").map(|t| (t.width, t.height)), Some((230.0, 100.0)));
        }
        assert_eq!(*fixture.refusals.borrow(), []);
    }
}

/// A subsurface grows and another one appears with the same commit. Each fits into the limit by itself,
/// but not both: the one that is refused does not make the window larger.
pub fn a_window_does_not_count_a_subsurface_that_found_no_room() {
    let window = Window::new();
    let (send, receive) = channel();
    window.client.run(move |state, qh| {
        let (surface, _) = state.subsurface_in(qh, state.surface(), (0, 0));
        state.paint_on(qh, &surface, (10, 10), |_, _| BLUE);
        state.commit();
        send.send(surface).unwrap();
    });
    window.fixture.wait_for_toplevel("one", |t| t.views.len() == 4);
    // For one of 100 by 100 pixels, and one of 10 by 10, next to the window of 200 by 100 and two
    // subsurfaces of 40 by 30.
    window.fixture.compositor.set_shm_memory_limit((20_000 + 2 * 1200 + 10_000 + 100) * 4);
    let grows = receive.recv().unwrap();
    window.client.run(move |state, qh| {
        state.paint_on(qh, &grows, (100, 100), |_, _| BLUE);
        let (appears, _) = state.subsurface_in(qh, state.surface(), (150, 50));
        state.paint_on(qh, &appears, (100, 100), |_, _| BLUE);
        state.commit();
    });
    expect_size(&window, (200.0, 100.0));
    assert_eq!(window.fixture.toplevel("one").unwrap().views[3].width, 100.0);
    assert_eq!(window.fixture.refusals.borrow().len(), 1);
}

/// The client has made its window larger by a subsurface. That this is hidden by a lower limit is no
/// size the client chose, also once it has committed again: a configure asks for the larger one.
pub fn a_size_the_client_chose_outlasts_a_lower_limit() {
    let window = Window::new();
    let Window { fixture, client, .. } = &window;
    let id = fixture.toplevel("one").unwrap().id;
    fixture.run_at_once(client, |state, _| state.follow_size = false);
    // The client is asked for a size, and answers in the one it has.
    fixture.compositor.resize(id, 190.0, 90.0);
    fixture.settle();
    client.run(|state, qh| {
        let (surface, _) = state.subsurface_in(qh, state.surface(), (150, 50));
        state.paint_on(qh, &surface, (160, 140), |_, _| BLUE);
        state.commit();
    });
    expect_size(&window, (310.0, 190.0));
    // The largest picture is the first to go.
    fixture.compositor.set_shm_memory_limit(100_000);
    expect_size(&window, (200.0, 100.0));
    client.run(|state, _| state.commit());
    fixture.settle();
    fixture.compositor.activate(id);
    fixture.settle();
    let asked = client.log(|log| log.configures.last().map(|(width, height, _)| (*width, *height)));
    assert_eq!(asked, Some((310, 190)));
}
