//! Clients that have the compositor configure their windows and popups, and never answer. The
//! limit is in `src/limits.rs`.

use wayland_client::protocol::{wl_shm_pool::WlShmPool, wl_surface::WlSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

use super::client::State;
use super::hostile_limits::wait_until_handled;
use super::hostile_requests::Scene;
use super::*;

/// How many configures of a toplevel or a popup can wait for an answer.
const MAX_CONFIGURES: usize = 4096;

/// `xdg_wm_base.error.unresponsive`, which is newer than the version the client uses.
const UNRESPONSIVE: u32 = 6;

impl Scene {
    /// Has the hostile client do something many times, and returns when the compositor has
    /// handled it. The client reads in between, or its connection would be full.
    pub fn repeat(&self, times: usize, what: impl Fn(&mut State, &QueueHandle<State>, usize) + Clone + Send + 'static) {
        const AT_ONCE: usize = 256;
        for start in (0..times).step_by(AT_ONCE) {
            let what = what.clone();
            let connection = self.hostile.connection.clone();
            let (done, is_done) = channel();
            self.hostile.run(move |state, qh| {
                (start..times.min(start + AT_ONCE)).for_each(|i| what(state, qh, i));
                wait_until_handled(&connection);
                done.send(connection.backend().last_error().is_none()).unwrap();
            });
            let connected = std::cell::Cell::new(false);
            self.fixture.wait("the requests to be handled", || match is_done.try_recv() {
                Ok(result) => {
                    connected.set(result);
                    true
                }
                Err(_) => false,
            });
            assert!(connected.get(), "disconnected before the limit was reached");
        }
    }

    fn configures(&self) -> usize {
        self.hostile.log(|log| log.configures.len())
    }

    /// Changes the decoration of the first window as often as given, each time with a
    /// configure. An even number leaves it to the compositor.
    fn change_decoration(&self, times: usize) {
        assert_eq!(times % 2, 0);
        self.repeat(times, |state, qh, i| state.set_decoration(qh, Some(i % 2 == 0)));
    }

    /// The object and its first mode come with a configure each, which are answered.
    pub fn start_to_decorate(&self) {
        let before = self.configures();
        self.hostile.run(|state, qh| state.set_decoration(qh, Some(false)));
        self.fixture.wait("the first configures", || self.configures() >= before + 2);
    }

    /// The window has as many configures without an answer as are allowed.
    pub fn fill(&self) {
        self.hostile.run(|state, _| state.ignore_configures = true);
        self.change_decoration(MAX_CONFIGURES);
    }

    /// The UI asks for another size, which counts for nothing.
    fn resize_from_the_ui(&self) {
        let id = self.fixture.toplevel("hostile").expect("the hostile window").id;
        for width in 300..400 {
            self.fixture.compositor.resize(id, width as f32, 100.0);
        }
        self.expect_connected();
    }

    pub fn expect_connected(&self) {
        // A roundtrip, as an error may still be on its way.
        self.repeat(1, |_, _, _| {});
    }

    /// Has the hostile client stop answering, and make the surface and the pool for a test.
    fn prepare(
        &self,
        make: impl FnOnce(&mut State, &QueueHandle<State>) -> (WlSurface, WlShmPool) + Send + 'static,
    ) -> (WlSurface, WlShmPool) {
        let (tell, told) = channel();
        self.hostile.run(move |state, qh| {
            state.ignore_configures = true;
            tell.send(make(state, qh)).unwrap();
        });
        let made = RefCell::new(None);
        self.fixture.wait("the surface", || {
            *made.borrow_mut() = told.try_recv().ok();
            made.borrow().is_some()
        });
        made.take().unwrap()
    }

    /// Has the client send its last request, which is the one too much.
    pub fn expect_end(&self, last: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static) {
        self.hostile.run(last);
        self.fixture.wait("the hostile window to be removed", || self.fixture.toplevel("hostile").is_none());
        self.fixture.wait("the client to be disconnected", || !self.hostile.is_connected());
        // The error is lost if the client was sending something when the connection was closed.
        if let Some(error) = self.hostile.connection.protocol_error() {
            assert_eq!((error.object_interface.as_str(), error.code), ("xdg_wm_base", UNRESPONSIVE), "{error:?}");
        }
        self.expect_bystander_is_served();
    }
}

pub fn decoration_modes_without_an_answer() {
    let scene = Scene::new();
    scene.start_to_decorate();
    scene.fill();
    scene.expect_connected();
    scene.expect_end(|state, qh| state.set_decoration(qh, Some(true)));
}

pub fn positions_of_a_popup_without_an_answer() {
    let scene = Scene::new();
    scene.hostile.run(|state, qh| state.open_popup(qh, 10, 10, 20, 20, BLUE));
    scene.fixture.wait_for_toplevel("hostile", |t| t.views.len() == 2);
    scene.hostile.run(|state, _| state.ignore_configures = true);
    let reposition = |state: &mut State, qh: &QueueHandle<State>, _: usize| {
        let positioner = state.positioner(qh);
        positioner.set_size(20, 20);
        positioner.set_anchor_rect(0, 0, 10, 10);
        state.popup().reposition(&positioner, 0);
        positioner.destroy();
    };
    scene.repeat(MAX_CONFIGURES, reposition);
    scene.expect_connected();
    scene.expect_end(move |state, qh| reposition(state, qh, 0));
}

/// Takes the content of a surface away and draws again, as often as is allowed and then once
/// more. A surface that has lost its content is configured like a new one.
///
/// All the buffers are made of one pool: a pool counts until the client gets to destroy what was
/// made of it, and there are limits on those as well.
fn come_and_go(scene: &Scene, (surface, pool): (WlSurface, WlShmPool), configures_before: usize) {
    let come_and_go = move |state: &mut State, qh: &QueueHandle<State>, _: usize| {
        surface.attach(None, 0, 0);
        surface.commit();
        surface.attach(Some(&state.small_buffer(qh, &pool)), 0, 0);
        surface.commit();
    };
    scene.repeat(MAX_CONFIGURES - configures_before, come_and_go.clone());
    scene.expect_connected();
    scene.expect_end(move |state, qh| come_and_go(state, qh, 0));
}

pub fn windows_that_come_and_go_without_an_answer() {
    let scene = Scene::new();
    let window = scene.prepare(|state, qh| (state.surface().clone(), state.pool(qh)));
    come_and_go(&scene, window, 0);
}

pub fn popups_that_come_and_go_without_an_answer() {
    let scene = Scene::new();
    let popup = scene.prepare(|state, qh| {
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        state.make_popup(qh, &xdg_surface, None);
        let pool = state.pool(qh);
        // This is the first configure.
        surface.commit();
        surface.attach(Some(&state.small_buffer(qh, &pool)), 0, 0);
        surface.commit();
        (surface, pool)
    });
    come_and_go(&scene, popup, 1);
}

/// These are answered by the UI or with the next frame, so the configures they lead to cannot
/// be counted when they are asked for, but those there are can.
pub fn states_without_an_answer() {
    let requests: [fn(&XdgToplevel); 5] = [
        |toplevel| toplevel.set_maximized(),
        |toplevel| toplevel.unset_maximized(),
        |toplevel| toplevel.set_fullscreen(None),
        |toplevel| toplevel.unset_fullscreen(),
        |toplevel| toplevel.set_minimized(),
    ];
    for request in requests {
        let scene = Scene::new();
        scene.start_to_decorate();
        scene.fill();
        scene.resize_from_the_ui();
        scene.expect_end(move |state, _| request(state.toplevel()));
    }
}

/// What a client does with its second window, which is active, once too many configures of the
/// first one wait. All of it is configured together with the first.
fn with_a_second_window(last: impl FnOnce(&mut State, String) + Send + 'static) {
    let scene = Scene::new();
    let (fixture, hostile) = (&scene.fixture, &scene.hostile);
    scene.start_to_decorate();
    hostile.run(|state, qh| state.show(qh, "second", 50, 50, BLUE));
    let second = fixture.wait_for_toplevel("second", |t| !t.views.is_empty());
    fixture.compositor.activate(second.id);
    fixture.wait_for_toplevel("second", |t| t.activated);
    fixture.wait("the keyboard focus", || hostile.log(|log| log.keyboard_focus));
    hostile.run(|state, qh| state.request_activation_token(qh, Some(state.keyboard_serial)));
    fixture.wait("a token", || hostile.log(|log| !log.activation_tokens.is_empty()));
    let token = hostile.log(|log| log.activation_tokens[0].clone());

    scene.fill();
    scene.resize_from_the_ui();
    scene.expect_end(move |state, _| last(state, token));
    assert!(fixture.toplevel("second").is_none());
}

pub fn another_window_is_minimized() {
    with_a_second_window(|state, _| state.toplevel().set_minimized());
}

pub fn another_window_is_closed() {
    with_a_second_window(|state, _| state.close());
}

pub fn another_window_is_activated() {
    with_a_second_window(|state, token| state.activate(token));
}

/// More changes than can wait do no harm when the client answers now and then.
pub fn answers_leave_the_client_connected() {
    let scene = Scene::new();
    scene.start_to_decorate();
    // What is answered is not drawn, as nothing but the configures counts here.
    scene.hostile.run(|state, _| state.withhold_content());
    for _ in 0..4 {
        let before = scene.configures();
        scene.change_decoration(MAX_CONFIGURES / 2);
        // It answers when it gets to what it was told.
        scene.fixture.wait("the answers", || scene.configures() >= before + MAX_CONFIGURES / 2);
    }
    scene.expect_connected();
    scene.hostile.run(|state, qh| state.paint(qh, 120, 80, BLUE));
    scene.fixture.wait_for_toplevel("hostile", |t| t.width == 120.0);
    scene.expect_bystander_is_served();
}

/// A client that hangs is not disconnected for what the UI does with its window.
pub fn of_the_ui_are_not_limited() {
    let scene = Scene::new();
    scene.hostile.run(|state, _| state.ignore_configures = true);
    let id = scene.fixture.toplevel("hostile").expect("the hostile window").id;
    for i in 0..MAX_CONFIGURES + 100 {
        scene.fixture.compositor.resize(id, 100.0 + (i % 2) as f32, 100.0);
        // So that the client can read, or it would get the last of the sizes only.
        if i % 32 == 0 {
            scene.expect_connected();
        }
    }
    scene.expect_connected();
    assert!(scene.configures() > MAX_CONFIGURES);
    scene.expect_bystander_is_served();
}
