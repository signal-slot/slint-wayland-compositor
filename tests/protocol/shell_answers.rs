//! What xdg_shell and xdg-decoration promise clients in answer to their requests.

use std::sync::{Arc, Mutex};

use wayland_client::{Connection, Dispatch};
use wayland_protocols::xdg::decoration::zv1::client::{
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    zxdg_toplevel_decoration_v1::{Mode, ZxdgToplevelDecorationV1},
};
use wayland_protocols::xdg::shell::client::{
    xdg_positioner::{self, Anchor, Gravity},
    xdg_toplevel::{self, WmCapabilities, XdgToplevel},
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
    fixture.settle();
    let before = client.log(|log| log.configures.len());
    client.run(request);
    fixture.wait("a configure", || client.log(|log| log.configures.len()) > before);
    // More would come right away, or with the timer that stands in for frames.
    fixture.settle();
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
