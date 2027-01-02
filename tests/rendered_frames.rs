//! What clients are told about the frames Slint renders: frame callbacks, turns of commits (fifo-v1)
//! and presentation feedback, and that nothing wakes the compositor when there is nothing to do. The
//! frames are drawn by Slint with OpenGL ES on EGL, without a screen, and the clients are those of
//! `tests/protocol`. Without an EGL for that this passes and says so, or fails if
//! `REQUIRE_GPU_PASS_TESTS` is set.
//!
//! There is no event loop. A test says when requests are handled, when timers run and when a frame is
//! rendered, so what a client is told can only come from what it has just let happen.
//!
//! A process has one Slint platform, and all of it is on one thread, so these tests have their own
//! runner. `cargo test --test rendered_frames -- <part of a name>` runs some of them.

#[allow(dead_code)] // Most of it is for the other tests.
#[path = "protocol/client.rs"]
mod client;
mod headless;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, ModelExt, ModelRc};
use slint_wayland_compositor::{ui, Compositor, Event};
use wayland_client::protocol::{wl_callback, wl_surface::WlSurface};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::fifo::v1::client::{wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1};

use client::{Client, PointerEvent, State};
use headless::{Headless, Shown};

const RED: u32 = 0xffff0000;
const BLUE: u32 = 0xff0000ff;
const BTN_LEFT: u32 = 0x110;
/// How long a client waits for a frame before it gets its callback without one.
const WITHOUT_FRAME: Duration = Duration::from_millis(100);
/// How long to wait for what is to happen, which is only spent on failures.
const PATIENCE: Duration = Duration::from_secs(20);

delegate_noop!(State: WpFifoManagerV1);
delegate_noop!(State: WpFifoV1);

/// A callback that is told from others, noted like presentation feedback that is `true`.
struct Label(u32);

impl Dispatch<wl_callback::WlCallback, Label> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        label: &Label,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.log.lock().unwrap().presentation.push((label.0, true));
    }
}

/// Asks for a callback with the next commit of a surface.
fn ask(qh: &QueueHandle<State>, surface: &WlSurface, label: u32) {
    surface.frame(qh, Label(label));
}

/// A compositor bound to a window that has rendered.
struct Screen {
    compositor: Compositor,
    shown: Shown,
}

impl Screen {
    fn new() -> Self {
        let compositor = Compositor::new().expect("a compositor");
        let shown = Shown::new();
        compositor.bind(&shown.component);
        let screen = Self { compositor, shown };
        screen.shown.render();
        screen
    }

    fn toplevels(&self) -> Vec<ui::WaylandToplevel> {
        self.shown.component.global::<ui::WaylandCompositor>().get_toplevels().iter().collect()
    }

    fn client(&self) -> Client {
        Client::connect(self.compositor.socket_name())
    }

    /// A client with a window of 50 by 50 pixels, which has had its first callback.
    fn client_with_window(&self) -> (Client, i32) {
        self.client_with_window_called("one")
    }

    fn client_with_window_called(&self, title: &'static str) -> (Client, i32) {
        let client = self.client();
        client.run(move |state, qh| state.show(qh, title, 50, 50, RED));
        let id = || self.toplevels().iter().find(|toplevel| toplevel.title == title).map(|toplevel| toplevel.id);
        wait("the window", || id().is_some());
        self.shown.render();
        wait("the first callback", || client.log(|log| log.frames) == 1);
        (client, id().unwrap())
    }

    /// Handles what the clients have been told to do, and lets them read what came of it. No timer
    /// runs and nothing is rendered.
    fn catch_up(&self) {
        for _ in 0..2 {
            let mut waiting = client::ask_all().0;
            wait("the clients", || {
                waiting.retain(|answer| answer.try_recv() == Err(std::sync::mpsc::TryRecvError::Empty));
                waiting.is_empty()
            });
        }
    }

    /// Renders a frame, and lets the clients read what they are told about it.
    fn frame(&self) {
        self.shown.render();
        self.catch_up();
    }

    /// Has a client send something that the compositor has not handled when this returns.
    fn send(&self, client: &Client, command: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static) {
        let (ready, is_ready) = channel();
        let (go, may_go) = channel::<()>();
        let (done, is_done) = channel();
        let connection = client.connection.clone();
        client.run(move |state, qh| {
            ready.send(()).unwrap();
            may_go.recv().unwrap();
            command(state, qh);
            connection.flush().expect("room for the requests");
            done.send(()).unwrap();
        });
        wait("the client", || is_ready.try_recv().is_ok());
        go.send(()).unwrap();
        is_done.recv_timeout(PATIENCE).expect("the client to be done");
    }

    /// The pointer goes to the window, and the client makes it a surface.
    fn give_cursor(&self, client: &Client, id: i32) {
        self.compositor.pointer_motion(id as u32, 5.0, 5.0);
        wait("the pointer", || client.log(|log| matches!(log.pointer.last(), Some(PointerEvent::Enter(..)))));
        client.run(|state, qh| state.set_cursor(qh, Some((16, BLUE, 0))));
        wait("the cursor", || self.global().get_cursor_width() == 16.0);
    }

    fn global(&self) -> ui::WaylandCompositor<'_> {
        self.shown.component.global::<ui::WaylandCompositor>()
    }

    fn start_drag(&self, client: &Client, id: i32) {
        self.compositor.pointer_motion(id as u32, 5.0, 5.0);
        self.compositor.pointer_button(BTN_LEFT, true);
        wait("the button", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Button(BTN_LEFT, true))));
        client.run(|state, qh| state.start_drag_with_icon(qh, "dragged", 20, 20, BLUE));
        wait("the icon", || self.global().get_drag_icon_width() == 20.0);
    }
}

/// Handles requests until something is the case. No timer runs.
fn wait(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        headless::run_tasks();
        if condition() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The same with timers.
fn wait_with_timers(what: &str, mut condition: impl FnMut() -> bool) {
    wait(what, || {
        slint::platform::update_timers_and_animations();
        condition()
    });
}

/// What a client was told so far, sorted: labels, and whether that commit was presented.
fn told(client: &Client) -> Vec<(u32, bool)> {
    let mut told = client.log(|log| log.presentation.clone());
    told.sort();
    told
}

/// Everything that was there when the frame began gets its callback with the frame, and not before.
/// Without a frame it gets it all the same.
fn callbacks_come_with_the_frame() {
    let screen = Screen::new();
    let (client, id) = screen.client_with_window();
    client.run(|state, qh| {
        state.add_subsurface(qh, 0, 0, 10, 10, BLUE);
        state.open_popup(qh, 5, 5, 20, 20, BLUE);
    });
    wait("the views", || screen.toplevels()[0].views.row_count() == 3);
    screen.give_cursor(&client, id);
    screen.frame();
    client.run(|state, qh| {
        for (label, surface) in [state.subsurface(), state.popup_surface(), state.cursor_surface()].iter().enumerate() {
            ask(qh, surface, label as u32);
            surface.commit();
        }
        ask(qh, state.surface(), 3);
        state.commit();
    });
    screen.catch_up();
    assert_eq!(told(&client), []);
    screen.frame();
    assert_eq!(told(&client), [(0, true), (1, true), (2, true), (3, true)]);

    // Nor is anybody forgotten if no frame comes, whichever of them is the only one that waits.
    for (count, label) in (5..).zip(0..4) {
        client.run(move |state, qh| {
            let surfaces = [state.subsurface(), state.popup_surface(), state.cursor_surface(), state.surface()];
            ask(qh, surfaces[label], label as u32);
            surfaces[label].commit();
            // What a synchronized subsurface commits is applied with the window.
            state.commit();
        });
        wait_with_timers(&format!("callback {label} without a frame"), || told(&client).len() == count);
    }

    screen.start_drag(&client, id);
    screen.frame();
    client.run(|state, qh| {
        ask(qh, state.drag_icon_surface(), 4);
        state.drag_icon_surface().commit();
    });
    screen.catch_up();
    assert_eq!(told(&client).len(), 8);
    screen.frame();
    assert_eq!(told(&client).last(), Some(&(4, true)));
}

/// A commit that waits for a barrier is applied after the frame that showed the one before, for a
/// window as for a cursor.
fn barriers_are_cleared_with_the_frame() {
    let screen = Screen::new();
    let (client, id) = screen.client_with_window();
    screen.give_cursor(&client, id);
    screen.frame();
    client.run(|state, qh| {
        let manager: WpFifoManagerV1 = state.bind_again(qh, 1);
        for (surface, first) in [(state.surface(), 0), (state.cursor_surface(), 10)] {
            let fifo = manager.get_fifo(surface, qh, ());
            for label in first..first + 3 {
                ask(qh, surface, label);
                fifo.wait_barrier();
                fifo.set_barrier();
                surface.commit();
            }
        }
    });
    screen.catch_up();
    for shown in 0..3 {
        // The callbacks of what is applied only now are for the next frame.
        assert_eq!(told(&client).len(), 2 * shown as usize);
        screen.frame();
        assert!(told(&client).contains(&(shown, true)), "the window after frame {shown}");
        assert!(told(&client).contains(&(10 + shown, true)), "the cursor after frame {shown}");
    }
}

/// Clients wait for frames of the window that is bound, for as long as they should and not much
/// longer. Those of a window that was bound before show no client anymore, and when the OpenGL context
/// is gone there is nothing to wait for.
fn only_the_bound_window_counts() {
    let screen = Screen::new();
    let (client, _) = screen.client_with_window();
    let next = Cell::new(0);
    let ask_next = || {
        let label = next.replace(next.get() + 1);
        let (asked, when) = channel();
        client.run(move |state, qh| {
            // Not every time matters.
            let _ = asked.send(Instant::now());
            ask(qh, state.surface(), label);
            state.commit();
        });
        when
    };
    let is_told = || told(&client).len() == next.get() as usize;
    // The shortest time from when the client asked until it was told, of a few.
    let shortest = |rounds| {
        let round = || {
            let when = ask_next();
            wait_with_timers("the callback", is_told);
            when.recv().unwrap().elapsed()
        };
        (0..rounds).map(|_| round()).min().unwrap()
    };
    let while_rendering = shortest(3);
    assert!(while_rendering >= WITHOUT_FRAME, "after {while_rendering:?}");
    assert!(while_rendering < 5 * WITHOUT_FRAME, "after {while_rendering:?}");

    let Screen { compositor, shown: old } = &screen;
    let new = Shown::new();
    compositor.bind(&new.component);
    new.render();
    screen.catch_up();
    ask_next();
    screen.catch_up();
    old.render();
    screen.catch_up();
    assert!(!is_told(), "with a frame of the old window");
    new.render();
    screen.catch_up();
    assert!(is_told(), "with a frame of the new window");

    // Slint keeps a window that is shown.
    new.component.hide().unwrap();
    drop(new);
    // Once is enough, however busy the machine is.
    let without = shortest(20);
    assert!(without < WITHOUT_FRAME, "after {without:?}");
}

/// The output is what the bound window is, which is looked at before each of its frames. Those of a
/// window that was bound before change nothing about it.
fn output_is_as_large_as_the_bound_window() {
    let screen = Screen::new();
    let client = screen.client();
    let told = || client.log(|log| log.output_sizes.last().copied());
    wait("the output", || told() == Some((32, 32)));
    // No timer runs here, so only the frame can find this out.
    screen.shown.resize(64, 48);
    screen.frame();
    assert_eq!(told(), Some((64, 48)), "after a frame of the window that was resized");

    let new = Shown::new();
    new.resize(80, 60);
    screen.compositor.bind(&new.component);
    new.render();
    screen.catch_up();
    assert_eq!(told(), Some((80, 60)));
    screen.frame();
    assert_eq!(told(), Some((80, 60)), "after a frame of the window bound before");
}

/// Nothing else may make Slint draw the window again, which would go on to show what was there before.
fn binding_again_asks_for_a_frame() {
    let screen = Screen::new();
    let (_client, _) = screen.client_with_window();
    screen.frame();
    screen.shown.take_redraw_request();
    screen.compositor.bind(&screen.shown.component);
    let asked = screen.shown.take_redraw_request();
    // Until there is a frame, a timer looks at the window. It would go on into the tests after this one.
    screen.frame();
    assert!(asked);
}

/// Feedback for whatever a frame shows, with that frame.
fn feedback_tells_what_was_presented() {
    let screen = Screen::new();
    let (client, id) = screen.client_with_window();
    client.run(|state, qh| {
        state.add_subsurface(qh, 0, 0, 10, 10, BLUE);
        state.open_popup(qh, 5, 5, 20, 20, BLUE);
    });
    wait("the views", || screen.toplevels()[0].views.row_count() == 3);
    screen.give_cursor(&client, id);
    screen.frame();
    client.run(|state, qh| {
        for (label, surface) in [state.subsurface(), state.popup_surface(), state.cursor_surface()].iter().enumerate() {
            state.ask_for_feedback_of(qh, surface, label as u32);
            surface.commit();
        }
        state.ask_for_feedback(qh, 3);
        state.commit();
        // One that nothing shows.
        state.commit_stray_surface(qh, 9);
    });
    screen.catch_up();
    assert_eq!(told(&client), []);
    screen.frame();
    assert_eq!(told(&client), [(0, true), (1, true), (2, true), (3, true)]);

    screen.start_drag(&client, id);
    screen.frame();
    client.run(|state, qh| {
        state.ask_for_feedback_of(qh, state.drag_icon_surface(), 4);
        state.drag_icon_surface().commit();
    });
    screen.catch_up();
    screen.frame();
    assert!(told(&client).contains(&(4, true)), "{:?}", told(&client));
}

/// What the UI hears of only while Slint renders has no element in that frame. It is presented with
/// the one after, which has to be asked for, as nothing else may make Slint render.
fn what_appears_during_a_frame_is_presented_with_the_next() {
    let screen = Screen::new();
    let (client, id) = screen.client_with_window();
    // A view of a window that is there.
    screen.send(&client, |state, qh| {
        state.add_subsurface(qh, 0, 0, 10, 10, BLUE);
        state.ask_for_feedback_of(qh, state.subsurface(), 0);
        state.commit_subsurface(qh, None);
        state.commit();
    });
    screen.shown.render();
    assert_eq!(screen.toplevels()[0].views.row_count(), 2, "what was sent is read before the frame");
    screen.catch_up();
    assert_eq!(told(&client), []);
    screen.frame();
    assert_eq!(told(&client), [(0, true)]);

    // The first image of a cursor.
    screen.compositor.pointer_motion(id as u32, 5.0, 5.0);
    screen.catch_up();
    screen.send(&client, |state, qh| {
        state.set_cursor(qh, Some((16, BLUE, 0)));
        state.ask_for_feedback_of(qh, state.cursor_surface(), 1);
        state.cursor_surface().commit();
    });
    screen.shown.render();
    assert_eq!(screen.global().get_cursor_width(), 16.0);
    screen.catch_up();
    assert_eq!(told(&client).len(), 1);
    screen.frame();
    assert_eq!(told(&client).last(), Some(&(1, true)));

    // A window.
    let other = screen.client();
    other.run(|state, qh| {
        state.draw_when_configured = false;
        state.show(qh, "two", 40, 40, BLUE);
    });
    screen.catch_up();
    screen.send(&other, |state, qh| {
        ask(qh, state.surface(), 10);
        state.ask_for_feedback(qh, 11);
        state.paint(qh, 40, 40, BLUE);
    });
    headless::run_timers();
    screen.shown.take_redraw_request();
    screen.shown.render();
    assert_eq!(screen.toplevels().len(), 2);
    screen.catch_up();
    assert_eq!(told(&other), []);
    assert!(!screen.shown.take_redraw_request());
    headless::run_timers();
    assert!(screen.shown.take_redraw_request(), "nobody asks for the frame that shows the window");
    screen.frame();
    assert_eq!(told(&other), [(10, true), (11, true)]);
    // That is all there is to draw.
    headless::run_timers();
    assert!(!screen.shown.take_redraw_request());
}

/// Whether a frame asks for another one, if a client sends something that the compositor reads only
/// while Slint is about to render it. A subsurface commits along with the window.
fn asks_for_another(
    screen: &Screen,
    client: &Client,
    command: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static,
) -> bool {
    screen.catch_up();
    screen.send(client, command);
    headless::run_timers();
    screen.shown.take_redraw_request();
    screen.shown.render();
    // Slint is not told while it renders.
    assert!(!screen.shown.take_redraw_request());
    headless::run_timers();
    screen.shown.take_redraw_request()
}

/// A pixel of a view of the first window.
fn color_of(screen: &Screen, view: usize) -> [u8; 4] {
    let view = screen.toplevels()[0].views.row_data(view).expect("a view");
    let pixels = view.image.to_rgba8_premultiplied().expect("an image in memory");
    pixels.as_slice()[0].into()
}

/// A frame shows the new pictures of views that are there, so it is the only one: a video would be
/// drawn twice as often otherwise. Whatever else changes with it still gets another frame.
fn new_pictures_ask_for_no_further_frame() {
    const RED_PIXEL: [u8; 4] = [255, 0, 0, 255];
    const BLUE_PIXEL: [u8; 4] = [0, 0, 255, 255];
    let screen = Screen::new();
    let (client, _) = screen.client_with_window();
    let asks = |what, command: fn(&mut State, &QueueHandle<State>)| {
        assert!(asks_for_another(&screen, &client, command), "nobody asks for a frame after {what}");
    };
    let asks_not = |what, command: fn(&mut State, &QueueHandle<State>)| {
        assert!(!asks_for_another(&screen, &client, command), "a frame too many after {what}");
    };

    asks_not("a picture", |state, qh| state.paint(qh, 50, 50, BLUE));
    assert_eq!(color_of(&screen, 0), BLUE_PIXEL, "it is read before the frame");
    asks("a new view", |state, qh| state.add_subsurface(qh, 0, 0, 10, 10, BLUE));
    assert_eq!(screen.toplevels()[0].views.row_count(), 2);
    asks_not("a picture of each view", |state, qh| {
        state.paint_subsurface(qh, 10, 10, RED);
        state.paint(qh, 50, 50, RED);
    });
    assert_eq!([color_of(&screen, 0), color_of(&screen, 1)], [RED_PIXEL; 2]);

    asks("a view of another size", |state, qh| {
        state.paint_subsurface(qh, 12, 10, BLUE);
        state.commit();
    });
    asks("another view in the place of one", |state, qh| {
        state.destroy_subsurface();
        state.add_subsurface(qh, 5, 0, 12, 10, BLUE);
    });
    assert_eq!(screen.toplevels()[0].views.row_count(), 2);
    asks("a view less", |state, _| {
        state.destroy_subsurface();
        state.commit();
    });
    assert_eq!(screen.toplevels()[0].views.row_count(), 1);
    asks("a picture with more pixels in the same place", |state, qh| {
        state.surface().set_buffer_scale(2);
        state.paint_on(qh, state.surface(), (100, 100), |_, _| BLUE);
    });
    assert_eq!(screen.toplevels()[0].width, 50.0);
    asks("a window of another size", |state, qh| state.paint(qh, 120, 100, BLUE));
    asks("another title", |state, qh| {
        state.toplevel().set_title("other".into());
        state.paint(qh, 120, 100, RED);
    });
    asks_not("a picture after all of that", |state, qh| state.paint(qh, 120, 100, BLUE));

    let (made, role) = channel();
    client.run(move |state, qh| {
        let (surface, role) = state.subsurface_in(qh, state.surface(), (0, 0));
        state.paint_on(qh, &surface, (10, 10), |_, _| BLUE);
        state.commit();
        made.send(role).unwrap();
    });
    wait("the view", || screen.toplevels()[0].views.row_count() == 2);
    let role = role.recv().unwrap();
    let moves = move |state: &mut State, _: &QueueHandle<State>| {
        role.set_position(5, 0);
        state.commit();
    };
    assert!(asks_for_another(&screen, &client, moves), "nobody asks for a frame after a move");
    assert_eq!(screen.toplevels()[0].views.row_data(1).unwrap().x, 5.0);

    let other = screen.client();
    other.run(|state, qh| {
        state.draw_when_configured = false;
        state.show(qh, "two", 40, 40, BLUE);
    });
    assert!(asks_for_another(&screen, &other, |state, qh| state.paint(qh, 40, 40, BLUE)), "for a new window");
    assert_eq!(screen.toplevels().len(), 2);
    assert!(!asks_for_another(&screen, &other, |state, qh| state.paint(qh, 40, 40, RED)), "for its picture");
}

/// A UI that is bound later goes by what it was told itself, and what another handler does with a
/// picture is not known, so that one always gets another frame.
fn another_ui_or_handler_gets_its_frames() {
    let mut screen = Screen::new();
    let (client, _) = screen.client_with_window();
    let paint = |state: &mut State, qh: &QueueHandle<State>| state.paint(qh, 50, 50, BLUE);
    assert!(!asks_for_another(&screen, &client, paint));

    screen.shown = Shown::new();
    screen.compositor.bind(&screen.shown.component);
    assert_eq!(screen.toplevels().len(), 1, "it is told at once");
    screen.frame();
    // Its setup is told from a timer.
    headless::run_timers();
    screen.frame();
    assert!(!asks_for_another(&screen, &client, paint));
    assert!(asks_for_another(&screen, &client, |state, qh| state.add_subsurface(qh, 0, 0, 10, 10, RED)));
    assert_eq!(screen.toplevels()[0].views.row_count(), 2);

    let told = Rc::new(Cell::new(0));
    let count = told.clone();
    screen.compositor.set_event_handler(move |_| count.set(count.get() + 1));
    for pictures in 1..3 {
        assert!(asks_for_another(&screen, &client, paint), "for picture {pictures}");
        assert_eq!(told.get(), pictures);
    }
}

slint::slint! {
    #[edition = "1.19"]
    export struct Picture { x: length, y: length, width: length, height: length, image: image, popup: bool }

    // Shows the views of a window like `ShellSurfaceItem`, and goes by single rows, as `examples/launcher`
    // does. Slint then takes each row that is set for a change, also if it is set to what it was.
    export component Viewer inherits Window {
        in property <[string]> titles;
        in property <[Picture]> views;
        if titles[0] == "" || views[views.length - 1].popup: Rectangle { }
        for view in views: Image {
            x: view.x;
            y: view.y;
            width: view.width;
            height: view.height;
            source: view.image;
        }
    }
}

thread_local! {
    /// The global for the next [`Viewer`]. That has none of its own, as `slint!` cannot import
    /// `@wayland_compositor`.
    static GLOBAL_OF_VIEWER: RefCell<slint::Weak<ui::WaylandCompositor<'static>>> = RefCell::default();
}

impl<'a> slint::Global<'a, Viewer> for ui::WaylandCompositor<'a> {
    type StaticSelf = ui::WaylandCompositor<'static>;

    fn get(_: &'a Viewer) -> Self {
        GLOBAL_OF_VIEWER.with_borrow(|global| global.unwrap())
    }

    fn as_weak(&self) -> slint::Weak<Self::StaticSelf> {
        slint::Global::<ui::DragIcon>::as_weak(self)
    }
}

/// Binds the compositor of a screen to a [`Viewer`] of its first window, which uses the global of the screen.
fn view_first_window(screen: &Screen) -> Shown<Viewer> {
    GLOBAL_OF_VIEWER.set(slint::Global::<ui::DragIcon>::as_weak(&screen.global()));
    let viewer = Shown::of(Viewer::new().unwrap());
    screen.compositor.bind(&viewer.component);
    let toplevels = screen.global().get_toplevels();
    let views = toplevels.row_data(0).expect("a window").views;
    viewer.component.set_titles(ModelRc::new(toplevels.map(|toplevel| toplevel.title)));
    viewer.component.set_views(ModelRc::new(views.map(|view| Picture {
        x: view.x,
        y: view.y,
        width: view.width,
        height: view.height,
        image: view.image,
        popup: view.popup,
    })));
    // The setup is told from a timer.
    for _ in 0..3 {
        viewer.render();
        screen.catch_up();
        headless::run_timers();
    }
    viewer.take_redraw_request();
    viewer
}

/// Whether a frame was asked for by now, or is by a timer.
fn asks_for_a_frame(screen: &Screen, viewer: &Shown<Viewer>) -> bool {
    screen.catch_up();
    headless::run_timers();
    viewer.take_redraw_request()
}

/// Programs were seen to commit many times per second while nothing happens. What they wait for comes from
/// the timer then.
fn commits_that_change_nothing_ask_for_no_frame() {
    let screen = Screen::new();
    let (client, _) = screen.client_with_window();
    client.run(|state, qh| state.add_subsurface(qh, 0, 0, 10, 10, BLUE));
    wait("the view", || screen.toplevels()[0].views.row_count() == 2);
    let viewer = view_first_window(&screen);
    for _ in 0..3 {
        client.run(|state, _| state.commit());
        assert!(!asks_for_a_frame(&screen, &viewer), "for a commit of the window");
        client.run(|state, _| {
            state.subsurface().commit();
            state.commit();
        });
        assert!(!asks_for_a_frame(&screen, &viewer), "for one of the subsurface as well");
    }

    let started = Instant::now();
    client.run(|state, qh| {
        ask(qh, state.surface(), 0);
        state.commit();
    });
    wait_with_timers("the callback", || told(&client) == [(0, true)]);
    assert!(started.elapsed() >= WITHOUT_FRAME, "after {:?}", started.elapsed());

    client.run(|state, qh| {
        let manager: WpFifoManagerV1 = state.bind_again(qh, 1);
        let fifo = manager.get_fifo(state.surface(), qh, ());
        for label in 1..4 {
            ask(qh, state.surface(), label);
            fifo.wait_barrier();
            fifo.set_barrier();
            state.commit();
        }
    });
    wait_with_timers("the commits that take turns", || told(&client).len() == 4);

    client.run(|state, qh| {
        state.ask_for_feedback(qh, 4);
        state.commit();
    });
    wait_with_timers("the feedback", || told(&client).len() == 5);
    assert_eq!(told(&client)[4], (4, false), "nothing was presented");
    assert!(!viewer.take_redraw_request(), "for what came from the timer");
}

/// The frame is asked for by the picture, and nothing asks for another one.
fn a_new_picture_gets_one_frame() {
    let screen = Screen::new();
    let (client, _) = screen.client_with_window();
    client.run(|state, qh| state.add_subsurface(qh, 0, 0, 10, 10, BLUE));
    wait("the view", || screen.toplevels()[0].views.row_count() == 2);
    let viewer = view_first_window(&screen);
    for color in [BLUE, RED, BLUE] {
        for is_part in [false, true] {
            client.run(move |state, qh| {
                if is_part {
                    state.paint_subsurface(qh, 10, 10, color);
                    state.commit();
                } else {
                    state.paint(qh, 50, 50, color);
                }
            });
            assert!(asks_for_a_frame(&screen, &viewer), "nobody asks for the frame, subsurface: {is_part}");
            viewer.render();
            assert!(!asks_for_a_frame(&screen, &viewer), "a frame too many, subsurface: {is_part}");
        }
    }
}

/// What a client asks for is up to the UI to answer, which it does in a `changed` callback that may
/// run only after a frame was rendered. However many frames there are, it takes the timer to give up on
/// that.
fn frames_do_not_answer_for_the_ui() {
    let screen = Screen::new();
    let (client, id) = screen.client_with_window();
    client.run(|state, _| state.toplevel().set_maximized());
    wait("the request", || screen.toplevels()[0].maximized);
    let before = client.log(|log| log.configures.len());
    for _ in 0..5 {
        screen.frame();
    }
    assert_eq!(client.log(|log| log.configures.len()), before, "told before the UI has answered");
    screen.compositor.resize(id as u32, 300.0, 200.0);
    screen.catch_up();
    assert_eq!(client.log(|log| log.configures[before..].iter().map(|c| (c.0, c.1)).collect::<Vec<_>>()), [(300, 200)]);
}

/// In how long the next timer is due, `None` if none is.
fn next_timer() -> Option<Duration> {
    slint::platform::duration_until_next_timer_update()
}

/// No timer runs once every client has what it asked for, whether there are frames or not, and only
/// seldom for a minimized window.
fn compositor_sleeps_while_nothing_is_due() {
    let screen = Screen::new();
    let (client, id) = screen.client_with_window();
    let no_timer = |what| wait_with_timers(what, || next_timer().is_none());
    no_timer("no timer after a frame");
    client.run(|state, qh| {
        ask(qh, state.surface(), 0);
        state.ask_for_feedback(qh, 1);
        state.commit();
    });
    wait_with_timers("the callback and the feedback", || told(&client).len() == 2);
    no_timer("no timer after a callback without a frame");

    // Nothing is due for a second for a minimized window, neither its callback nor the picture that
    // is held back, nor the commits that wait.
    screen.compositor.set_minimized(id as u32, true);
    no_timer("no timer for a minimized window");
    let long = Duration::from_millis(500);
    client.run(|state, qh| {
        state.paint(qh, 50, 50, BLUE);
        state.paint(qh, 50, 50, RED);
    });
    screen.catch_up();
    client.run(|state, qh| state.paint(qh, 50, 50, BLUE));
    wait_with_timers("a long sleep", || next_timer().is_some_and(|next| next > long));
    no_timer("no timer after the last picture");
    client.run(|state, qh| {
        let manager: WpFifoManagerV1 = state.bind_again(qh, 1);
        let fifo = manager.get_fifo(state.surface(), qh, ());
        for _ in 0..4 {
            fifo.wait_barrier();
            fifo.set_barrier();
            state.commit();
        }
    });
    screen.catch_up();
    wait_with_timers("a long sleep between commits", || next_timer().is_some_and(|next| next > long));
    no_timer("no timer after the last commit");

    // The timer has slept for a second, and must not do so for a window that is seen.
    let other = screen.client();
    other.run(|state, qh| state.show(qh, "two", 50, 50, RED));
    wait("the other window", || screen.toplevels().len() == 2);
    screen.frame();
    no_timer("no timer for the other window");
    client.run(|state, qh| {
        ask(qh, state.surface(), 2);
        state.commit();
    });
    wait_with_timers("the callback while minimized", || told(&client).len() == 3);
    other.run(|state, qh| {
        ask(qh, state.surface(), 0);
        state.commit();
    });
    screen.catch_up();
    assert!(next_timer().is_some_and(|next| next <= WITHOUT_FRAME), "the next timer is due in {:?}", next_timer());
}

/// A frame that answers a callback leaves no timer behind that was to answer it without one, while
/// one that somebody still needs stays.
fn frame_ends_the_wait_for_it() {
    let screen = Screen::new();
    let (client, _) = screen.client_with_window();
    let (other, minimized) = screen.client_with_window_called("two");
    let ask_for = |client: &Client, label| {
        client.run(move |state, qh| {
            ask(qh, state.surface(), label);
            state.commit();
        });
        screen.catch_up();
    };
    wait_with_timers("no timer", || next_timer().is_none());
    ask_for(&client, 0);
    assert!(next_timer().is_some(), "nobody would answer without a frame");
    screen.frame();
    assert_eq!(told(&client), [(0, true)]);
    assert_eq!(next_timer(), None);

    screen.compositor.set_minimized(minimized as u32, true);
    wait_with_timers("no timer for a minimized window", || next_timer().is_none());
    ask_for(&other, 0);
    ask_for(&client, 1);
    screen.frame();
    assert_eq!(told(&client).len(), 2);
    assert_eq!(told(&other), []);
    assert!(next_timer().is_some(), "the minimized window is forgotten");
    wait_with_timers("the callback while minimized", || told(&other).len() == 1);
}

/// A client that goes on asking for things, faster than they are done, leaves the event loop time to
/// render all the same: winit does that on X11 only once no task waits.
fn busy_client_leaves_time_to_render() {
    let compositor = Compositor::new().expect("a compositor");
    let changes = Rc::new(Cell::new(0));
    let count = changes.clone();
    compositor.set_event_handler(move |event| {
        if matches!(event, Event::ToplevelChanged(_)) {
            count.set(count.get() + 1);
            // As if a large picture was converted.
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let client = Client::connect(compositor.socket_name());
    client.run(|state, qh| state.show(qh, "one", 50, 50, RED));
    wait("the window", || changes.get() > 0);

    let (stop, is_stopped) = channel::<()>();
    let connection = client.connection.clone();
    client.run(move |state, _| {
        for title in 0.. {
            // Also when the test has panicked.
            if is_stopped.try_recv() != Err(std::sync::mpsc::TryRecvError::Empty) {
                break;
            }
            state.toplevel().set_title(title.to_string());
            connection.flush().expect("room for the requests");
            // So that the next one comes before the event loop has been seen to have nothing to do.
            std::thread::sleep(Duration::from_micros(300));
        }
    });
    let before = changes.get();
    wait("the first title", || changes.get() > before);
    let before = changes.get();
    let chances =
        (0..20).take_while(|_| headless::run_tasks_until_none_waits(Instant::now() + Duration::from_millis(500)));
    let chances = chances.count();
    let handled = changes.get() - before;
    drop(stop);
    assert_eq!(chances, 20, "a task waited for 500 ms on end");
    assert!(handled > 0, "the client was not busy");
}

/// The file descriptors of this process.
fn descriptors() -> HashSet<i32> {
    let listed = std::fs::read_dir("/proc/self/fd").unwrap();
    listed.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok()).collect()
}

/// Asks for a `wl_display.sync` and has it handled, by one task and not more.
fn have_a_request_handled(mut stream: &UnixStream, callback: u32) {
    let request = [1, 12 << 16, callback].map(u32::to_ne_bytes).concat();
    stream.write_all(&request).unwrap();
    let deadline = Instant::now() + PATIENCE;
    loop {
        headless::run_task();
        match stream.read(&mut [0; 256]) {
            Ok(length) => return assert!(length > 0, "the client was disconnected"),
            Err(error) => assert_eq!(error.kind(), ErrorKind::WouldBlock),
        }
        assert!(Instant::now() < deadline, "timed out waiting for the answer");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A compositor that is dropped while the task that handles requests pauses is gone at once. What
/// wakes the task afterwards, from another thread, does no harm, whether the event loop goes on or not.
fn dropped_while_requests_pause() {
    // The first one of a process has async-io open descriptors, which stay.
    drop(Compositor::new().expect("a compositor"));
    for is_over in [false, true, false] {
        // Of compositors before this one.
        wait("nothing to do", || {
            std::thread::sleep(Duration::from_millis(20));
            headless::waiting_tasks() == 0
        });
        let before = descriptors();
        let compositor = Compositor::new().expect("a compositor");
        let path = std::path::Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join(compositor.socket_name());
        let mut stream = UnixStream::connect(&path).unwrap();
        stream.set_nonblocking(true).unwrap();
        let ours = std::os::fd::AsRawFd::as_raw_fd(&stream);
        have_a_request_handled(&stream, 2);
        // For longer than the task goes on without a pause.
        std::thread::sleep(Duration::from_millis(20));
        headless::run_tasks();
        std::thread::sleep(Duration::from_millis(20));
        have_a_request_handled(&stream, 3);

        let opened: HashSet<i32> = descriptors().difference(&before).copied().filter(|fd| *fd != ours).collect();
        assert!(opened.len() >= 3, "the display, the socket and the client have {opened:?}");
        let refused = headless::refused_tasks();
        headless::set_over(is_over);
        drop(compositor);
        let left: Vec<i32> = descriptors().intersection(&opened).copied().collect();
        assert_eq!(left, [], "file descriptors that are still open");
        assert!(!path.exists());
        assert!(matches!(stream.read(&mut [0; 256]), Ok(0)), "the client is still connected");

        // Only the end of the pause wakes a task now.
        let deadline = Instant::now() + PATIENCE;
        while headless::waiting_tasks() == 0 && headless::refused_tasks() == refused {
            assert!(Instant::now() < deadline, "there was no pause");
            std::thread::sleep(Duration::from_millis(1));
        }
        headless::set_over(false);
        assert_eq!(headless::refused_tasks() > refused, is_over);
        assert_eq!(headless::run_task(), !is_over);
        std::thread::sleep(Duration::from_millis(20));
        assert!(!headless::run_task(), "the task goes on without its compositor");
    }
}

const TESTS: &[(&str, fn())] = &[
    ("callbacks_come_with_the_frame", callbacks_come_with_the_frame),
    ("barriers_are_cleared_with_the_frame", barriers_are_cleared_with_the_frame),
    ("only_the_bound_window_counts", only_the_bound_window_counts),
    ("output_is_as_large_as_the_bound_window", output_is_as_large_as_the_bound_window),
    ("binding_again_asks_for_a_frame", binding_again_asks_for_a_frame),
    ("feedback_tells_what_was_presented", feedback_tells_what_was_presented),
    ("what_appears_during_a_frame_is_presented_with_the_next", what_appears_during_a_frame_is_presented_with_the_next),
    ("new_pictures_ask_for_no_further_frame", new_pictures_ask_for_no_further_frame),
    ("another_ui_or_handler_gets_its_frames", another_ui_or_handler_gets_its_frames),
    ("commits_that_change_nothing_ask_for_no_frame", commits_that_change_nothing_ask_for_no_frame),
    ("a_new_picture_gets_one_frame", a_new_picture_gets_one_frame),
    ("frames_do_not_answer_for_the_ui", frames_do_not_answer_for_the_ui),
    ("compositor_sleeps_while_nothing_is_due", compositor_sleeps_while_nothing_is_due),
    ("frame_ends_the_wait_for_it", frame_ends_the_wait_for_it),
    ("busy_client_leaves_time_to_render", busy_client_leaves_time_to_render),
    ("dropped_while_requests_pause", dropped_while_requests_pause),
];

fn main() {
    if let Err(reason) = headless::Context::new() {
        assert!(std::env::var_os("REQUIRE_GPU_PASS_TESTS").is_none(), "nothing can be drawn: {reason}");
        return println!("SKIPPED, nothing was drawn: {reason}");
    }
    // Sockets of the tests do not belong next to those of a session. The path of one is limited.
    let runtime_dir = std::env::temp_dir().join(format!("rf-{}", std::process::id()));
    std::fs::create_dir_all(&runtime_dir).unwrap();
    // SAFETY: no other thread is running yet.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir) };
    slint::platform::set_platform(Box::new(Headless)).unwrap();

    let filter: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    let mut failed = Vec::new();
    let mut count = 0;
    for (name, test) in TESTS {
        if !filter.is_empty() && !filter.iter().any(|part| name.contains(part.as_str())) {
            continue;
        }
        count += 1;
        match std::panic::catch_unwind(test) {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed.push(*name);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&runtime_dir);
    println!("\n{} passed, {} failed", count - failed.len(), failed.len());
    if !failed.is_empty() {
        println!("failed: {}", failed.join(", "));
        std::process::exit(1);
    }
}
