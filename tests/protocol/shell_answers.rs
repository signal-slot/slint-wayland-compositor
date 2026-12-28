//! What xdg_shell and xdg-decoration promise clients in answer to their requests.

use std::sync::{Arc, Mutex};

use slint::{ComponentHandle, Model};
use slint_wayland_compositor::ui;
use wayland_client::{Connection, Dispatch};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    zxdg_toplevel_decoration_v1::{Mode, ZxdgToplevelDecorationV1},
};
use wayland_protocols::xdg::shell::client::{
    xdg_positioner::{self, Anchor, Gravity},
    xdg_toplevel::{self, ResizeEdge, WmCapabilities, XdgToplevel},
    xdg_wm_base::XdgWmBase,
};

use super::client::{Popup, State};
use super::hostile_requests::Scene;
use super::*;

/// How many configures of a toplevel can wait for an answer.
const MAX_CONFIGURES: usize = 4096;

/// Width, height and states of a configure.
type Configure = (i32, i32, Vec<u32>);

/// Has the client ask for something, and returns the one configure it gets for that.
fn configure_for(
    fixture: &Fixture,
    client: &Client,
    request: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static,
) -> Configure {
    // Nothing of what was before is still on its way.
    fixture.settle_for_ticks();
    let before = client.log(|log| log.configures.len());
    client.run(request);
    fixture.wait("a configure", || client.log(|log| log.configures.len()) > before);
    // More would come right away, or with the timer that stands in for frames, which gives up on
    // an answer of the UI with its second tick.
    fixture.settle_for_ticks();
    let configures = client.log(|log| log.configures[before..].to_vec());
    assert_eq!(configures.len(), 1, "{configures:?}");
    configures[0].clone()
}

/// Has the client make the decoration object of its window, which leaves it to the compositor.
fn decorate(fixture: &Fixture, client: &Client) -> ZxdgToplevelDecorationV1 {
    let (made, is_made) = channel();
    client.run(move |state, qh| {
        let manager: ZxdgDecorationManagerV1 = state.bind_again(qh, 1);
        made.send(manager.get_toplevel_decoration(state.toplevel(), qh, ())).unwrap();
    });
    fixture.wait_for_toplevel("one", |t| t.server_decorated);
    is_made.recv().unwrap()
}

/// The UI answers every change of what a window is to be, before anything else happens.
fn answer_with(fixture: &Fixture, answer: impl Fn(&Compositor, &Toplevel) + 'static) {
    let compositor = fixture.compositor.clone();
    let mut last = (false, false);
    fixture.compositor.set_event_handler(move |event| {
        if let Event::ToplevelChanged(toplevel) = event {
            let now = (toplevel.maximized, toplevel.fullscreen);
            if std::mem::replace(&mut last, now) != now {
                answer(&compositor, &toplevel);
            }
        }
    });
}

/// Marks the toplevel whose capabilities are noted.
struct Capabilities(Arc<Mutex<Option<Vec<u32>>>>);

impl Dispatch<XdgToplevel, Capabilities> for State {
    fn event(
        _: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        noted: &Capabilities,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::WmCapabilities { capabilities } = event {
            let capabilities = capabilities.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c)).collect();
            *noted.0.lock().unwrap() = Some(capabilities);
        }
    }
}

pub fn window_menu_is_not_announced() {
    let fixture = Fixture::new();
    let client = fixture.client();
    let noted = Arc::new(Mutex::new(None));
    let capabilities = Capabilities(noted.clone());
    client.run(move |state, qh| {
        // The capabilities are newer than the version the client uses otherwise.
        let wm_base: XdgWmBase = state.bind_again(qh, 6);
        let surface = state.compositor().create_surface(qh, ());
        wm_base.get_xdg_surface(&surface, qh, Popup).get_toplevel(qh, capabilities);
        surface.commit();
    });
    fixture.wait("the capabilities", || noted.lock().unwrap().is_some());
    let mut told = noted.lock().unwrap().take().unwrap();
    told.sort();
    let expected = [WmCapabilities::Maximize, WmCapabilities::Fullscreen, WmCapabilities::Minimize];
    assert_eq!(told, expected.map(|capability| capability as u32));
}

pub fn states_that_are_the_case_are_answered() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let has = |configure: &Configure, state: u32| configure.2.contains(&state);

    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().unset_maximized());
    assert!(!has(&configure, STATE_MAXIMIZED));
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().unset_fullscreen());
    assert!(!has(&configure, STATE_FULLSCREEN));

    fixture.compositor.set_maximized(toplevel.id, true);
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().set_maximized());
    assert!(has(&configure, STATE_MAXIMIZED));

    fixture.compositor.set_fullscreen(toplevel.id, true);
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().set_fullscreen(None));
    assert!(has(&configure, STATE_FULLSCREEN));

    // The UI has nobody to answer.
    let before = client.log(|log| log.configures.len());
    fixture.compositor.set_fullscreen(toplevel.id, true);
    fixture.settle();
    assert_eq!(client.log(|log| log.configures.len()), before);
}

pub fn decoration_modes_that_are_the_case_are_answered() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let decoration = decorate(&fixture, &client);

    let object = decoration.clone();
    configure_for(&fixture, &client, move |_, _| object.set_mode(Mode::ServerSide));
    let object = decoration.clone();
    configure_for(&fixture, &client, move |_, _| object.unset_mode());
    assert!(fixture.toplevel("one").unwrap().server_decorated);

    let object = decoration.clone();
    configure_for(&fixture, &client, move |_, _| object.set_mode(Mode::ClientSide));
    assert!(!fixture.toplevel("one").unwrap().server_decorated);
    configure_for(&fixture, &client, move |_, _| decoration.set_mode(Mode::ClientSide));
    assert!(!fixture.toplevel("one").unwrap().server_decorated);
}

pub fn changes_are_answered_with_the_size_of_the_ui() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let decoration = decorate(&fixture, &client);
    answer_with(&fixture, |compositor, toplevel| {
        let (width, height) = match (toplevel.maximized, toplevel.fullscreen) {
            (_, true) => (800.0, 600.0),
            (true, false) => (640.0, 480.0),
            (false, false) => (300.0, 150.0),
        };
        compositor.resize(toplevel.id, width, height);
    });

    let expect = |configure: Configure, size: (i32, i32), maximized: bool, fullscreen: bool| {
        assert_eq!((configure.0, configure.1), size);
        assert_eq!(configure.2.contains(&STATE_MAXIMIZED), maximized);
        assert_eq!(configure.2.contains(&STATE_FULLSCREEN), fullscreen);
    };
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().set_maximized());
    expect(configure, (640, 480), true, false);
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().set_fullscreen(None));
    expect(configure, (800, 600), true, true);
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().unset_fullscreen());
    expect(configure, (640, 480), true, false);
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().unset_maximized());
    expect(configure, (300, 150), false, false);

    // A decoration mode that is the case does not send the change ahead, without its size.
    let configure = configure_for(&fixture, &client, move |state, _| {
        state.toplevel().set_maximized();
        decoration.set_mode(Mode::ServerSide);
    });
    expect(configure, (640, 480), true, false);

    // The handler has a handle to the compositor.
    fixture.compositor.set_event_handler(|_| {});
}

/// The UI of a `.slint` file answers in a `changed` callback, which Slint runs after its timers: one
/// of the compositor that is due by then must not send the change ahead, with the size that goes
/// with the old state.
pub fn change_waits_for_an_answer_that_comes_after_a_timer() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    answer_with(&fixture, |compositor, toplevel| {
        let (width, height) = if toplevel.maximized { (640.0, 480.0) } else { (300.0, 150.0) };
        // Longer than a tick, so that the one the request started is due before the answer is.
        std::thread::sleep(Duration::from_millis(40));
        answer_later(compositor, toplevel.id, width, height);
    });

    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().set_maximized());
    assert_eq!((configure.0, configure.1), (640, 480));
    assert!(configure.2.contains(&STATE_MAXIMIZED));
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().unset_maximized());
    assert_eq!((configure.0, configure.1), (300, 150));
    assert!(!configure.2.contains(&STATE_MAXIMIZED));

    // The handler has a handle to the compositor.
    fixture.compositor.set_event_handler(|_| {});
}

/// Gives a toplevel its size once the timers that are due have run.
fn answer_later(compositor: &Compositor, id: u32, width: f32, height: f32) {
    let compositor = compositor.clone();
    slint::Timer::single_shot(Duration::ZERO, move || compositor.resize(id, width, height));
}

/// The window "one", whose client asks to be maximized while something else happens to it.
struct Held {
    fixture: Fixture,
    client: Client,
    one: u32,
    two: u32,
    _other: Client,
}

impl Held {
    /// The window "two" is the active one.
    fn new() -> Self {
        let fixture = Fixture::new();
        let (client, one) = fixture.client_with_window("one", 200, 100, RED);
        let (other, two) = fixture.client_with_window("two", 50, 50, BLUE);
        Self { fixture, client, one: one.id, two: two.id, _other: other }
    }

    /// Has the user resize the window by its corner.
    fn start_resize(&self) {
        let compositor = &self.fixture.compositor;
        compositor.pointer_motion(self.one, 190.0, 90.0);
        compositor.pointer_button(BTN_LEFT, true);
        self.client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
        self.fixture.wait_for_toplevel("one", |t| t.resizing);
        compositor.resize_drag(self.one, 20.0, 10.0);
    }
}

/// What happens between the request and the answer must not send the change ahead, and must be told
/// along with it. That has to come if there is no answer, too. The states are those that come with
/// `maximized`.
fn expect_one_configure(
    prepare: impl Fn(&Held),
    request: fn(&mut State, &QueueHandle<State>),
    meanwhile: fn(&Compositor, u32, u32),
    states: &[u32],
) {
    for is_answered in [true, false] {
        let held = Held::new();
        prepare(&held);
        let two = held.two;
        answer_with(&held.fixture, move |compositor, toplevel| {
            meanwhile(compositor, toplevel.id, two);
            if is_answered {
                answer_later(compositor, toplevel.id, 640.0, 480.0);
            }
        });
        let (width, height, mut told) = configure_for(&held.fixture, &held.client, request);
        told.sort();
        let mut expected = [&[STATE_MAXIMIZED], states].concat();
        expected.sort();
        assert_eq!(told, expected, "answered: {is_answered}");
        assert_eq!((width, height) == (640, 480), is_answered, "{width}x{height}");
        held.fixture.compositor.set_event_handler(|_| {});
    }
}

fn maximize(state: &mut State, _: &QueueHandle<State>) {
    state.toplevel().set_maximized();
}

pub fn change_waits_when_the_window_is_activated() {
    expect_one_configure(|_| {}, maximize, |compositor, one, _| compositor.activate(one), &[STATE_ACTIVATED]);
}

pub fn change_waits_when_another_window_is_activated() {
    let prepare = |held: &Held| held.fixture.compositor.activate(held.one);
    expect_one_configure(prepare, maximize, |compositor, _, two| compositor.activate(two), &[]);
}

pub fn change_waits_when_the_window_is_minimized() {
    let prepare = |held: &Held| held.fixture.compositor.activate(held.one);
    expect_one_configure(prepare, maximize, |compositor, one, _| compositor.set_minimized(one, true), &[]);
}

pub fn change_waits_when_the_decoration_changes() {
    let request = |state: &mut State, qh: &QueueHandle<State>| {
        state.toplevel().set_maximized();
        state.set_decoration(qh, Some(true));
    };
    expect_one_configure(|_| {}, request, |_, _, _| {}, &[]);
}

/// The UI may set the state itself before it gives the size.
pub fn change_waits_when_the_ui_sets_the_state() {
    expect_one_configure(|_| {}, maximize, |compositor, one, _| compositor.set_maximized(one, true), &[]);
}

pub fn change_waits_while_the_window_is_resized() {
    let meanwhile = |compositor: &Compositor, one, _| compositor.resize_drag(one, 30.0, 20.0);
    expect_one_configure(Held::start_resize, maximize, meanwhile, &[STATE_RESIZING]);
}

pub fn change_waits_when_a_resize_ends() {
    let meanwhile = |compositor: &Compositor, _, _| compositor.pointer_button(BTN_LEFT, false);
    expect_one_configure(Held::start_resize, maximize, meanwhile, &[]);
}

/// SDL 2 asks for full screen before it draws, waits for one round trip and then draws in the size
/// it knows. No UI knows the window by then. The same goes for one that has hidden itself.
pub fn change_before_the_first_content_is_answered() {
    for (fullscreen, was_shown) in [(true, false), (false, false), (true, true), (false, true)] {
        let fixture = Fixture::new();
        fixture.compositor.set_output_size(800, 600);
        let client = fixture.client();
        let connection = client.connection.clone();
        let (done, is_done) = channel();
        client.run(move |state, _| {
            // A queue of its own, so that this can wait for a round trip like SDL.
            let mut queue = connection.new_event_queue::<State>();
            let qh = queue.handle();
            state.draw_when_configured = false;
            state.show(&qh, "one", 200, 100, RED);
            queue.roundtrip(state).unwrap();
            if was_shown {
                state.paint(&qh, 200, 100, RED);
                queue.roundtrip(state).unwrap();
                state.surface().attach(None, 0, 0);
                state.commit();
                state.commit();
                queue.roundtrip(state).unwrap();
            }
            let count = |state: &State| state.log.lock().unwrap().configures.len();
            let before = count(state);
            let ask = |state: &State, on: bool| match (fullscreen, on) {
                (true, true) => state.toplevel().set_fullscreen(None),
                (true, false) => state.toplevel().unset_fullscreen(),
                (false, true) => state.toplevel().set_maximized(),
                (false, false) => state.toplevel().unset_maximized(),
            };
            for on in [true, false, true] {
                ask(state, on);
                queue.roundtrip(state).unwrap();
            }
            let answers = state.log.lock().unwrap().configures[before..].to_vec();
            // Nothing is left to be told once the window is shown.
            state.paint(&qh, 800, 600, RED);
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(20));
                queue.roundtrip(state).unwrap();
            }
            let bounds = state.log.lock().unwrap().bounds.last().copied();
            done.send((answers, count(state) - before, bounds)).unwrap();
        });
        let result = RefCell::new(None);
        fixture.wait("the client", || {
            *result.borrow_mut() = is_done.try_recv().ok();
            result.borrow().is_some()
        });
        let (answers, count, bounds) = result.take().unwrap();
        let case = format!("fullscreen: {fullscreen}, was shown: {was_shown}");
        let filling = (800, 600, vec![if fullscreen { STATE_FULLSCREEN } else { STATE_MAXIMIZED }]);
        assert_eq!(answers, [filling.clone(), (0, 0, vec![]), filling], "{case}");
        assert_eq!(count, 3, "{case}");
        assert_eq!(bounds.map(|(_, width, height)| (width, height)), Some((800, 600)), "{case}");
        // The UI is told with the content.
        fixture.wait_for_toplevel("one", |t| (t.maximized, t.fullscreen, t.width) == (!fullscreen, fullscreen, 800.0));
    }
}

pub fn changes_without_an_answer_are_told() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let expect = |request: fn(&XdgToplevel), maximized: bool, fullscreen: bool| {
        let configure = configure_for(&fixture, &client, move |state, _| request(state.toplevel()));
        assert_eq!(configure.2.contains(&STATE_MAXIMIZED), maximized);
        assert_eq!(configure.2.contains(&STATE_FULLSCREEN), fullscreen);
    };
    expect(|toplevel| toplevel.set_maximized(), true, false);
    expect(|toplevel| toplevel.set_fullscreen(None), true, true);
    expect(|toplevel| toplevel.unset_fullscreen(), true, false);
    expect(|toplevel| toplevel.unset_maximized(), false, false);

    // Asking again and again does not put it off. What is the case by then is answered at once.
    let before = client.log(|log| log.configures.len());
    let connection = client.connection.clone();
    client.run(move |state, _| {
        for _ in 0..30 {
            state.toplevel().set_maximized();
            connection.flush().unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    fixture.wait("a configure", || client.log(|log| log.configures.len()) > before);
    fixture.settle();
    assert!(client.log(|log| log.configures.len()) > before + 1);
}

pub fn change_of_a_window_that_goes_leaves_nothing() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let before = client.log(|log| log.configures.len());
    fixture.run_at_once(&client, |state, _| {
        state.toplevel().set_maximized();
        state.withhold_content();
        state.surface().attach(None, 0, 0);
        state.commit();
    });
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    // The change would be told without an answer by then.
    fixture.settle_for_ticks();
    assert_eq!(client.log(|log| log.configures.len()), before);

    // It comes back like a new one, and what it asks for then is answered.
    let configure = configure_for(&fixture, &client, |state, _| state.commit());
    assert_eq!((configure.0, configure.1), (0, 0));
    assert!(!configure.2.contains(&STATE_MAXIMIZED));
    client.run(|state, qh| state.paint(qh, 200, 100, RED));
    fixture.wait_for_toplevel("one", |t| !t.views.is_empty() && !t.maximized);
    fixture.settle();
    let configure = configure_for(&fixture, &client, maximize);
    assert!(configure.2.contains(&STATE_MAXIMIZED));

    // One that is destroyed takes the change along.
    fixture.run_at_once(&client, |state, _| {
        state.toplevel().unset_maximized();
        state.close();
    });
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    fixture.settle_for_ticks();
    client.run(|state, qh| state.show(qh, "two", 50, 50, BLUE));
    fixture.wait_for_toplevel("two", |t| !t.views.is_empty() && !t.maximized);
    let configure = configure_for(&fixture, &client, maximize);
    assert!(configure.2.contains(&STATE_MAXIMIZED));
}

pub fn change_the_ui_takes_back_is_answered() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    answer_with(&fixture, |compositor, toplevel| {
        if toplevel.maximized {
            compositor.set_maximized(toplevel.id, false);
        }
        if toplevel.fullscreen {
            compositor.set_fullscreen(toplevel.id, false);
        }
    });

    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().set_maximized());
    assert!(!configure.2.contains(&STATE_MAXIMIZED));
    let configure = configure_for(&fixture, &client, |state, _| state.toplevel().set_fullscreen(None));
    assert!(!configure.2.contains(&STATE_FULLSCREEN));

    fixture.compositor.set_event_handler(|_| {});
}

/// The configures that change nothing count like all others that are not answered.
pub fn answers_that_change_nothing_are_limited() {
    let scene = Scene::new();
    scene.hostile.run(|state, _| state.ignore_configures = true);
    scene.repeat(MAX_CONFIGURES, |state, _, _| state.toplevel().unset_maximized());
    scene.expect_connected();
    scene.expect_end(|state, _| state.toplevel().unset_maximized());

    let scene = Scene::new();
    scene.start_to_decorate();
    scene.hostile.run(|state, _| state.ignore_configures = true);
    scene.repeat(MAX_CONFIGURES, |state, qh, _| state.set_decoration(qh, Some(false)));
    scene.expect_connected();
    scene.expect_end(|state, qh| state.set_decoration(qh, Some(false)));
}

pub fn decoration_goes_with_its_object() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let decoration = decorate(&fixture, &client);
    client.run(move |_, _| decoration.destroy());
    fixture.wait_for_toplevel("one", |t| !t.server_decorated);

    // It can have another one.
    let decoration = decorate(&fixture, &client);

    // One that is left over when its window is gone does no harm.
    client.run(move |state, _| {
        state.close();
        decoration.destroy();
    });
    fixture.wait("the toplevel to be removed", || fixture.toplevel("one").is_none());
    client.run(|state, qh| state.show(qh, "two", 50, 50, BLUE));
    fixture.wait_for_toplevel("two", |t| !t.views.is_empty() && !t.server_decorated);
}

pub fn empty_anchor_rectangle_is_allowed() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    for (width, height) in [(0, 0), (0, 30), (30, 0)] {
        client.run(move |state, qh| {
            let positioner = state.positioner(qh);
            positioner.set_size(20, 10);
            positioner.set_anchor_rect(15, 25, width, height);
            positioner.set_anchor(Anchor::TopLeft);
            positioner.set_gravity(Gravity::BottomRight);
            state.open_popup_at(qh, &positioner, 20, 10, BLUE);
        });
        let toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
        assert_eq!((toplevel.views[1].x, toplevel.views[1].y), (15.0, 25.0));
        client.run(|state, _| state.close_popup());
        fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    }
}

pub fn negative_anchor_rectangle_is_an_error() {
    for (width, height) in [(-1, 0), (0, -1), (-1, 10), (i32::MIN, i32::MIN)] {
        let scene = Scene::new();
        scene.hostile.run(move |state, qh| state.positioner(qh).set_anchor_rect(0, 0, width, height));
        scene.expect_error("xdg_positioner", xdg_positioner::Error::InvalidInput as u32);
    }
}

/// What a client asks for right before or after its first content is for the UI to answer, too,
/// which hears of it in the same turn.
pub fn change_waits_along_with_the_first_content() {
    for is_ahead in [true, false] {
        let fixture = Fixture::new();
        answer_with(&fixture, |compositor, toplevel| {
            // As in `change_waits_for_an_answer_that_comes_after_a_timer()`.
            std::thread::sleep(Duration::from_millis(40));
            answer_later(compositor, toplevel.id, 640.0, 480.0);
        });
        let client = fixture.client();
        client.run(|state, qh| {
            state.show(qh, "one", 200, 100, RED);
            state.withhold_content();
        });
        fixture.wait("the first configure", || client.log(|log| !log.configures.is_empty()));
        let configure = configure_for(&fixture, &client, move |state, qh| {
            if is_ahead {
                state.toplevel().set_maximized();
            }
            state.paint(qh, 200, 100, RED);
            if !is_ahead {
                state.toplevel().set_maximized();
            }
        });
        assert_eq!(configure, (640, 480, vec![STATE_MAXIMIZED]));
        fixture.compositor.set_event_handler(|_| {});
    }
}

/// A request that comes before the window has content waits for the UI from the start: what else
/// comes before the UI knows the window, like an activation or a decoration mode, must not send it
/// ahead.
pub fn change_waits_whatever_comes_with_the_first_content() {
    for is_activated in [true, false] {
        let fixture = Fixture::new();
        // The token is of another client, which has the keyboard.
        let token = is_activated.then(|| {
            let (other, two) = fixture.client_with_window("two", 50, 50, BLUE);
            fixture.compositor.activate(two.id);
            fixture.wait("the keyboard focus", || other.log(|log| log.keyboard_focus));
            other.run(|state, qh| state.request_activation_token(qh, Some(state.keyboard_serial)));
            fixture.wait("a token", || other.log(|log| !log.activation_tokens.is_empty()));
            (other.log(|log| log.activation_tokens[0].clone()), other)
        });
        answer_with(&fixture, |compositor, toplevel| {
            if toplevel.maximized {
                // As in `change_waits_for_an_answer_that_comes_after_a_timer()`.
                std::thread::sleep(Duration::from_millis(40));
                answer_later(compositor, toplevel.id, 640.0, 480.0);
            }
        });
        let client = fixture.client();
        client.run(|state, qh| {
            state.show(qh, "one", 200, 100, RED);
            state.withhold_content();
        });
        fixture.wait("the first configure", || client.log(|log| !log.configures.is_empty()));
        fixture.settle_for_ticks();

        let count = || client.log(|log| log.configures.len());
        let before = count();
        let activation = token.as_ref().map(|(token, _)| token.clone());
        fixture.run_at_once(&client, |state, qh| {
            state.toplevel().set_maximized();
            match activation {
                Some(token) => state.activate(token),
                None => state.set_decoration(qh, Some(true)),
            }
            state.paint(qh, 200, 100, RED);
        });
        fixture.wait("a configure", || count() > before);
        fixture.settle_for_ticks();
        let (width, height, mut states) = client.log(|log| log.configures[before].clone());
        states.sort();
        let expected = if is_activated { vec![STATE_MAXIMIZED, STATE_ACTIVATED] } else { vec![STATE_MAXIMIZED] };
        assert_eq!((width, height, states), (640, 480, expected), "activated: {is_activated}");
        fixture.compositor.set_event_handler(|_| {});
    }
}

/// A UI that is bound right after such a request has as long to save the size the window had before
/// as the one before had, whatever the client drew meanwhile.
pub fn size_before_filling_is_told_to_a_ui_that_is_bound_meanwhile() {
    // The timer may have ticked twice before the second `bind()`, if the machine is slow.
    for _ in 0..10 {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let uis = [(); 2].map(|_| ui::DragIcon::new().unwrap());
        fixture.compositor.bind(&uis[0]);
        fixture.settle();
        fixture.run_at_once(&client, |state, qh| {
            state.toplevel().set_maximized();
            state.paint(qh, 400, 300, BLUE);
        });
        let toplevels = uis[0].global::<ui::WaylandCompositor>().get_toplevels();
        fixture.wait("the request", || toplevels.iter().any(|toplevel| toplevel.maximized));
        run_event_loop_for(Duration::from_millis(16));
        if toplevels.row_data(0).unwrap().width != 200.0 {
            continue;
        }
        fixture.compositor.bind(&uis[1]);
        std::thread::sleep(Duration::from_millis(40));
        let toplevels = uis[1].global::<ui::WaylandCompositor>().get_toplevels();
        let width = move || toplevels.row_data(0).unwrap().width;
        let (told, is_told) = channel();
        let read = width.clone();
        // After the timer of the compositor, which is due by now.
        slint::Timer::single_shot(Duration::ZERO, move || told.send(read()).unwrap());
        run_event_loop_for(Duration::from_millis(1));
        assert_eq!(is_told.try_recv(), Ok(200.0));
        fixture.settle_for_ticks();
        assert_eq!(width(), 400.0);
        return;
    }
    panic!("the timer was always faster");
}

/// A UI that is bound while a change waits has as long to answer as the one before had.
pub fn change_waits_for_a_ui_that_is_bound_meanwhile() {
    // The timer may have ticked twice before the second `bind()`, if the machine is slow.
    for _ in 0..10 {
        let fixture = Fixture::new();
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        let uis = [(); 2].map(|_| ui::DragIcon::new().unwrap());
        fixture.compositor.bind(&uis[0]);
        fixture.settle();
        let count = || client.log(|log| log.configures.len());
        let before = count();
        fixture.run_at_once(&client, |state, _| state.toplevel().set_maximized());
        let toplevels = uis[0].global::<ui::WaylandCompositor>().get_toplevels();
        fixture.wait("the request", || toplevels.iter().any(|toplevel| toplevel.maximized));
        run_event_loop_for(Duration::from_millis(16));
        // A configure that was sent may not have been read yet: once the client has read what is
        // sent now, it has read that as well. The timer cannot tick meanwhile.
        fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
        let deadline = Instant::now() + Duration::from_secs(30);
        while client.log(|log| log.pointer.is_empty()) {
            assert!(Instant::now() < deadline, "timed out waiting for the pointer");
            std::thread::sleep(Duration::from_millis(1));
        }
        if count() > before {
            continue;
        }
        fixture.compositor.bind(&uis[1]);
        std::thread::sleep(Duration::from_millis(40));
        answer_later(&fixture.compositor, toplevel.id, 640.0, 480.0);
        fixture.wait("a configure", || count() > before);
        fixture.settle_for_ticks();
        let configures = client.log(|log| log.configures[before..].to_vec());
        assert_eq!(configures, [(640, 480, vec![STATE_MAXIMIZED])]);
        return;
    }
    panic!("the timer was always faster");
}

/// The last size of a resize that ends while a change waits is never sent, so what the UI answers
/// is no step of that resize: an item that is told the edges with it would move by the difference.
pub fn edges_go_before_the_size_of_the_answer() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let (id, compositor) = (toplevel.id, &fixture.compositor);
    compositor.pointer_motion(id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    client.run(|state, _| state.start_resize(ResizeEdge::TopLeft));
    fixture.wait_for_toplevel("one", |t| t.resizing);

    let edges = Rc::new(RefCell::new(None));
    let (told, handle, mut is_answered) = (edges.clone(), compositor.clone(), false);
    compositor.set_event_handler(move |event| {
        let Event::ToplevelChanged(toplevel) = event else { return };
        if toplevel.maximized && !std::mem::replace(&mut is_answered, true) {
            handle.resize_drag(id, -40.0, -20.0);
            handle.pointer_button(BTN_LEFT, false);
            answer_later(&handle, id, 640.0, 480.0);
        }
        if toplevel.width == 640.0 {
            told.borrow_mut().get_or_insert(toplevel.resize_edges);
        }
    });
    client.run(|state, _| state.toplevel().set_maximized());
    fixture.wait("the size of the answer", || edges.borrow().is_some());
    fixture.compositor.set_event_handler(|_| {});
    assert_eq!(*edges.borrow(), Some(0));
}

/// Without an answer the client is asked to stay as large as it is by then, not as it was.
pub fn unanswered_change_comes_with_the_size_drawn_last() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, _| state.draw_when_configured = false);
    let configure = configure_for(&fixture, &client, |state, qh| {
        state.toplevel().set_maximized();
        state.paint(qh, 400, 300, BLUE);
    });
    assert_eq!(configure, (400, 300, vec![STATE_MAXIMIZED]));
}
