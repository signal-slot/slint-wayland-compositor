//! What a client has said about a synchronized subsurface but not committed, while the surface
//! above it commits. smithay 0.7.0 would apply it. The tests of buffers and viewports are in
//! `viewport.rs`.

use wayland_client::protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use crate::client::State;
use crate::hostile_requests::Scene;
use crate::*;

/// A subsurface, 40 by 30 pixels large, whose viewport shows what it is told in the width.
#[derive(Clone)]
pub struct Sub {
    pub surface: WlSurface,
    pub role: WlSubsurface,
    viewport: WpViewport,
}

impl Sub {
    pub fn new(state: &State, qh: &QueueHandle<State>, parent: &WlSurface) -> Self {
        let (surface, role) = state.subsurface_in(qh, parent, (5, 6));
        let viewport = state.new_viewport(qh, &surface);
        state.attach_pixels(qh, &surface, (40, 30), drawing(1), (0, 0));
        Self { surface, role, viewport }
    }

    pub fn set_width(&self, width: i32) {
        self.viewport.set_destination(width, 30);
    }
}

pub struct Window {
    pub fixture: Fixture,
    pub client: Client,
    pub outer: Sub,
    /// A subsurface of the outer one.
    pub inner: Sub,
}

impl Window {
    pub fn new() -> Self {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let (sender, receiver) = channel();
        client.run(move |state, qh| {
            let outer = Sub::new(state, qh, state.surface());
            let inner = Sub::new(state, qh, &outer.surface);
            inner.surface.commit();
            outer.surface.commit();
            state.commit();
            sender.send((outer, inner)).unwrap();
        });
        fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
        let (outer, inner) = receiver.recv().unwrap();
        Self { fixture, client, outer, inner }
    }

    /// Has the client do something and commit the window, and returns the widths of the outer and
    /// the inner subsurface then.
    #[track_caller]
    fn widths_after(&self, change: impl FnOnce(&Sub, &Sub) + Send + 'static) -> (f32, f32) {
        let (outer, inner) = (self.outer.clone(), self.inner.clone());
        self.client.run(move |state, _| {
            state.set_title("changing");
            change(&outer, &inner);
            state.set_title("changed");
            state.commit();
        });
        let toplevel = self.fixture.wait_for_toplevel("changed", |_| true);
        self.client.run(|state, _| state.set_title("one"));
        self.fixture.wait_for_toplevel("one", |_| true);
        (toplevel.views[1].width, toplevel.views[2].width)
    }
}

pub fn state_of_a_nested_subsurface_waits_for_its_commit() {
    let window = Window::new();
    let widths = window.widths_after(|outer, inner| {
        outer.set_width(50);
        inner.set_width(60);
    });
    assert_eq!(widths, (40.0, 40.0));
    // Its own commit is all that counts, whatever the one it is in has committed.
    assert_eq!(window.widths_after(|outer, _| outer.surface.commit()), (50.0, 40.0));
    let widths = window.widths_after(|outer, inner| {
        inner.surface.commit();
        inner.set_width(70);
        outer.surface.commit();
        outer.set_width(80);
    });
    assert_eq!(widths, (50.0, 60.0));
    // What was put aside is still there.
    let widths = window.widths_after(|outer, inner| {
        inner.surface.commit();
        outer.surface.commit();
    });
    assert_eq!(widths, (80.0, 70.0));
}

pub fn state_waits_in_a_desynchronized_subsurface() {
    let window = Window::new();
    let widths = window.widths_after(|outer, inner| {
        outer.role.set_desync();
        inner.set_width(60);
        outer.set_width(50);
        outer.surface.commit();
    });
    assert_eq!(widths, (50.0, 40.0));
    let widths = window.widths_after(|outer, inner| {
        inner.surface.commit();
        outer.surface.commit();
    });
    assert_eq!(widths, (50.0, 60.0));

    // Desynchronized, but in one that is not.
    let widths = window.widths_after(|outer, inner| {
        outer.role.set_sync();
        inner.role.set_desync();
        inner.set_width(70);
    });
    assert_eq!(widths, (50.0, 60.0));
    assert_eq!(window.widths_after(|_, inner| inner.surface.commit()), (50.0, 70.0));
}

pub fn state_waits_when_a_subsurface_becomes_synchronized() {
    let window = Window::new();
    let widths = window.widths_after(|outer, _| {
        outer.role.set_desync();
        outer.set_width(50);
        outer.surface.commit();
        outer.set_width(60);
        outer.role.set_sync();
    });
    assert_eq!(widths, (50.0, 40.0));
    assert_eq!(window.widths_after(|outer, _| outer.surface.commit()), (60.0, 40.0));
}

pub fn state_waits_when_a_subsurface_becomes_desynchronized() {
    let window = Window::new();
    // Put aside while it is synchronized, and still pending afterwards.
    assert_eq!(window.widths_after(|outer, _| outer.set_width(50)), (40.0, 40.0));
    assert_eq!(window.widths_after(|outer, _| outer.role.set_desync()), (40.0, 40.0));
    let outer = window.outer.clone();
    window.client.run(move |_, _| outer.surface.commit());
    window.fixture.wait_for_toplevel("one", |t| t.views[1].width == 50.0);

    // The other way around between two commits of the window.
    let widths = window.widths_after(|outer, _| {
        outer.set_width(60);
        outer.role.set_sync();
        outer.surface.commit();
        outer.set_width(70);
    });
    assert_eq!(widths, (60.0, 40.0));
}

pub fn content_of_a_new_subsurface_waits_for_its_commit() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let (sender, receiver) = channel();
    client.run(move |state, qh| {
        let sub = Sub::new(state, qh, state.surface());
        sub.set_width(50);
        state.set_title("two");
        state.commit();
        sender.send(sub).unwrap();
    });
    assert_eq!(fixture.wait_for_toplevel("two", |_| true).views.len(), 1);

    let sub = receiver.recv().unwrap();
    client.run(move |state, _| {
        sub.surface.commit();
        state.commit();
    });
    let toplevel = fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    assert_eq!(toplevel.views[1].width, 50.0);
}

/// The area of the window that takes input reaches as far as that of the subsurface.
pub fn regions_wait_for_their_commit() {
    let fixture = Fixture::new();
    let (client, before) = fixture.client_with_window("one", 50, 50, RED);
    let (sender, receiver) = channel();
    client.run(move |state, qh| {
        let sub = Sub::new(state, qh, state.surface());
        sub.role.set_position(50, 0);
        let nothing = state.compositor().create_region(qh, ());
        sub.surface.set_input_region(Some(&nothing));
        sub.surface.commit();
        sub.surface.set_input_region(None);
        // Without one, the window is as large as all of its surfaces.
        state.set_window_geometry(0, 0, 50, 50);
        state.set_title("two");
        state.commit();
        sender.send(sub).unwrap();
    });
    let toplevel = fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    assert_eq!(toplevel.input_width, before.input_width);

    let sub = receiver.recv().unwrap();
    client.run(move |state, _| {
        sub.surface.commit();
        state.commit();
    });
    fixture.wait_for_toplevel("two", |t| t.input_width == 90.0);
}

pub fn position_goes_with_the_parent() {
    let window = Window::new();
    let (outer, inner) = (window.outer.clone(), window.inner.clone());
    window.client.run(move |state, _| {
        outer.role.set_position(20, 21);
        inner.role.set_position(30, 31);
        outer.set_width(50);
        outer.surface.commit();
        state.commit();
    });
    let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views[1].width == 50.0);
    assert_eq!((toplevel.views[1].x, toplevel.views[1].y), (20.0, 21.0));
    assert_eq!((toplevel.views[2].x, toplevel.views[2].y), (50.0, 52.0));
}

/// smithay 0.7.0 would apply the position with the commit of the window.
pub fn position_in_a_subsurface_waits_for_the_commit_of_that() {
    let window = Window::new();
    // Relative to the window. The outer one is at 5, 6 and the inner one at 5, 6 in that.
    let place_after = |change: fn(&Sub, &Sub)| {
        window.widths_after(change);
        let toplevel = window.fixture.toplevel("one").unwrap();
        (toplevel.views[2].x, toplevel.views[2].y)
    };
    assert_eq!(place_after(|_, inner| inner.role.set_position(30, 31)), (10.0, 12.0), "the outer one did not commit");
    assert_eq!(place_after(|_, inner| inner.surface.commit()), (10.0, 12.0), "its own commit does not count");
    assert_eq!(place_after(|outer, _| outer.surface.commit()), (35.0, 37.0));
}

pub fn frame_callback_waits_for_its_commit() {
    let window = Window::new();
    // The window has asked for a callback of its own when it was drawn.
    window.fixture.settle();
    let frames = || window.client.log(|log| log.frames);
    let before = frames();
    let surface = window.inner.surface.clone();
    window.client.run(move |state, qh| {
        surface.frame(qh, ());
        state.commit();
    });
    window.fixture.settle();
    assert_eq!(frames(), before, "nobody has committed it");

    let (outer, inner) = (window.outer.clone(), window.inner.clone());
    window.client.run(move |state, _| {
        inner.surface.commit();
        outer.surface.commit();
        state.commit();
    });
    window.fixture.wait("the frame callback", || frames() == before + 1);
}

/// Nothing is rendered here, so feedback is only told when it is discarded.
pub fn feedback_waits_for_its_commit() {
    let window = Window::new();
    let surface = window.outer.surface.clone();
    window.client.run(move |state, qh| {
        state.ask_for_feedback_of(qh, &surface, 1);
        state.commit();
    });
    // Longer than a commit waits for its frame.
    run_event_loop_for(Duration::from_millis(1200));
    assert_eq!(window.client.log(|log| log.presentation.clone()), [], "nobody has committed it");

    // Now it is of the first of these commits, which the second replaces.
    let surface = window.outer.surface.clone();
    window.client.run(move |state, qh| {
        state.commit_stray_surface(qh, 2);
        surface.commit();
        state.commit();
        surface.commit();
        state.commit();
    });
    window.fixture.wait("feedback", || window.client.log(|log| !log.presentation.is_empty()));
    assert_eq!(window.client.log(|log| log.presentation.clone()), [(1, false)]);
}

pub fn frame_callbacks_count_although_the_parent_commits() {
    // The limit is in `src/limits.rs`.
    const MAX_FRAME_CALLBACKS: usize = 4096;
    let ask = |count: usize| {
        move |state: &mut State, qh: &QueueHandle<State>, connection: &wayland_client::Connection| {
            let (surface, _) = state.empty_subsurface(qh);
            for i in 1..=count {
                surface.frame(qh, ());
                if i % 1000 == 0 {
                    state.commit();
                    hostile_limits::wait_until_handled(connection);
                }
            }
        }
    };
    let scene = Scene::new();
    scene.send(ask(MAX_FRAME_CALLBACKS));
    scene.expect_not_disturbed();
    scene.send_too_much(ask(MAX_FRAME_CALLBACKS + 1));
    scene.expect_no_memory("wl_surface");
}
