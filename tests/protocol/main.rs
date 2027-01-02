//! Tests of the compositor against a real Wayland client, without any window on a screen.
//!
//! `cargo test --test protocol` runs all of them, `cargo test --test protocol -- <part of a name>`
//! only those whose name contains the argument.

mod accept;
mod activated_state;
mod activation_order;
mod activation_timing;
mod address_space;
mod app_calls;
mod border_subsurfaces;
mod bound_all;
mod bound_ui;
mod bounds;
mod brackets;
mod broken_stderr;
mod client;
mod client_size;
mod color_representation;
mod commit_cost;
mod cursor_scale;
mod damage_limit;
mod dialog_parent;
mod drag_escape;
mod drag_feedback;
mod drag_goes_on;
mod drag_leave;
mod drag_rest;
mod drag_serial;
mod dropping;
mod fill_size;
mod fixed_size;
mod from_ui;
mod hostile_configures;
mod hostile_devices;
mod hostile_drags;
mod hostile_files;
mod hostile_limits;
mod hostile_moves;
mod hostile_objects;
mod hostile_opaque;
mod hostile_piles;
mod hostile_popups;
mod hostile_receive;
mod hostile_requests;
mod hostile_selection;
mod hostile_sizes;
mod input_region;
mod kept_offers;
mod key_levels;
mod keyboard_layouts;
mod keypad_release;
mod late_faults;
mod late_handler;
mod late_pointer;
mod look_under;
mod lost_source;
mod menu_activation;
mod menu_drag;
mod menu_focus;
mod menu_other_window;
mod menu_pointer;
mod menu_switch;
mod menu_without_grab;
mod minimized_use;
mod old_drags;
mod opaque;
mod pid_namespace;
mod refusals;
mod refused_use;
mod scale;
mod shm_formats;
mod submenu;
mod subsurface_moves;
mod taken_out;
mod text_input_again;
mod text_input_old;
mod transforms;
mod uncommitted;
mod uncommitted_desync;
mod unmap;
mod viewport;
mod viewport_children;

mod busy_client;

use std::cell::RefCell;
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::mpsc::{channel, TryRecvError};
use std::time::{Duration, Instant};

use client::{Client, Damage, Held, PointerEvent};
use slint_wayland_compositor::{
    BufferRefusal, Compositor, Cursor, DragIcon, Event, RefusalReason, TextCursor, TextInput, TextInputHints,
    TextInputPurpose, Toplevel,
};
use wayland_client::protocol::{wl_output::Transform, wl_shm::Format};
use wayland_client::QueueHandle;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{ChangeCause, ContentHint, ContentPurpose};
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

mod calls_back;
mod drag_target_gone;
mod dropped_seat;
mod event_handler;
mod fifo;
mod frame_callbacks;
mod gaps;
mod gaps_buffers;
mod gaps_focus;
mod gaps_late;
mod gaps_more;
mod gaps_pointer;
mod gaps_requests;
mod gaps_text;
mod gaps_windows;
mod globals_order;
mod grab_left;
mod hostile_xdg;
mod hover_menu;
mod idle_timers;
mod images_gone;
mod minimized_pictures;
mod pointer_late;
mod pointer_order;
mod popup_edges;
mod popup_order;
mod program_start;
mod random_bounds;
mod random_requests;
mod rebind;
mod resize_drift;
mod scrolling;
mod selection_told;
mod several_windows;
mod shell_answers;
mod stale_keys;
mod view_rows;
mod window_measure;
mod xdg_output;

/// A compositor without UI, and what it would have told one.
struct Fixture {
    compositor: Compositor,
    toplevels: Rc<RefCell<Vec<Toplevel>>>,
    cursor: Rc<RefCell<Option<Cursor>>>,
    text_input: Rc<RefCell<TextInput>>,
    drag: Rc<RefCell<Drag>>,
    refusals: Rc<RefCell<Vec<BufferRefusal>>>,
    /// Every change of whether an input method is connected.
    input_method: Rc<RefCell<Vec<bool>>>,
    /// Every change of whether idling is inhibited.
    idle: Rc<RefCell<Vec<bool>>>,
}

/// What a UI knows about a drag.
#[derive(Clone, Default)]
struct Drag {
    active: bool,
    icon: Option<DragIcon>,
    position: Option<(f32, f32)>,
}

impl Fixture {
    fn new() -> Self {
        let compositor = Compositor::new().expect("a compositor");
        let toplevels = Rc::new(RefCell::new(Vec::<Toplevel>::new()));
        let model = toplevels.clone();
        let cursor = Rc::new(RefCell::new(None));
        let shown = cursor.clone();
        let text_input = Rc::new(RefCell::new(TextInput::default()));
        let field = text_input.clone();
        let drag = Rc::new(RefCell::new(Drag::default()));
        let dragged = drag.clone();
        let refusals = Rc::new(RefCell::new(Vec::new()));
        let refused = refusals.clone();
        let input_method = Rc::new(RefCell::new(Vec::new()));
        let connected = input_method.clone();
        let idle = Rc::new(RefCell::new(Vec::new()));
        let inhibited = idle.clone();
        compositor.set_event_handler(move |event| {
            let mut toplevels = model.borrow_mut();
            match event {
                Event::ToplevelChanged(toplevel) => match toplevels.iter_mut().find(|t| t.id == toplevel.id) {
                    Some(known) => *known = toplevel,
                    None => toplevels.push(toplevel),
                },
                Event::ToplevelRemoved(id) => toplevels.retain(|t| t.id != id),
                Event::CursorChanged(cursor) => *shown.borrow_mut() = Some(cursor),
                Event::DragChanged { active, icon } => {
                    let mut drag = dragged.borrow_mut();
                    (drag.active, drag.icon) = (active, icon);
                }
                Event::DragMoved { x, y } => dragged.borrow_mut().position = Some((x, y)),
                Event::IdleInhibitedChanged(idle) => inhibited.borrow_mut().push(idle),
                Event::InputMethodConnectedChanged(changed) => connected.borrow_mut().push(changed),
                Event::TextInputChanged(changed) => {
                    assert_ne!(*field.borrow(), changed, "told without a change");
                    *field.borrow_mut() = changed;
                }
                Event::BufferRefused(refusal) => refused.borrow_mut().push(refusal),
            }
        });
        Self { compositor, toplevels, cursor, text_input, drag, refusals, input_method, idle }
    }

    fn client(&self) -> Client {
        Client::connect(self.compositor.socket_name())
    }

    /// A client with a window, and that window as the compositor sees it.
    fn client_with_window(&self, title: &'static str, width: i32, height: i32, color: u32) -> (Client, Toplevel) {
        let client = self.client();
        client.run(move |state, qh| state.show(qh, title, width, height, color));
        let toplevel = self.wait_for_toplevel(title, |t| t.width == width as f32 && !t.views.is_empty());
        (client, toplevel)
    }

    fn toplevel(&self, title: &str) -> Option<Toplevel> {
        self.toplevels.borrow().iter().find(|t| t.title == title).cloned()
    }

    fn wait_for_toplevel(&self, title: &str, condition: impl Fn(&Toplevel) -> bool) -> Toplevel {
        self.wait(&format!("toplevel {title:?}"), || self.toplevel(title).is_some_and(|t| condition(&t)));
        self.toplevel(title).unwrap()
    }

    /// Lets the event loop run until something is the case.
    fn wait(&self, what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            run_event_loop_for(Duration::from_millis(1));
        }
    }

    /// Has a client do something while the compositor is busy, which then finds all the
    /// requests at once.
    fn run_at_once(
        &self,
        client: &Client,
        command: impl FnOnce(&mut client::State, &QueueHandle<client::State>) + Send + 'static,
    ) {
        let (ready, is_ready) = channel();
        let (go, may_go) = channel::<()>();
        let (done, is_done) = channel();
        let connection = client.connection.clone();
        client.run(move |state, qh| {
            ready.send(()).unwrap();
            may_go.recv().unwrap();
            command(state, qh);
            connection.flush().expect("room for all the requests");
            done.send(()).unwrap();
        });
        // The client may be waiting for an answer of the compositor until then.
        self.wait("the client", || is_ready.try_recv().is_ok());
        go.send(()).unwrap();
        is_done.recv_timeout(Duration::from_secs(5)).expect("the client to be done");
    }

    /// Keeps a client from reading until the result is dropped, and waits until it is busy.
    fn keep_busy(&self, client: &Client) -> Held {
        let (held, is_busy) = client.hold();
        self.wait("the client to be busy", || is_busy.try_recv().is_ok());
        held
    }

    /// Has a client disconnect, and waits until the compositor has noticed. For tests that look at
    /// what does not happen then: `settle()` knows nothing of clients that were dropped.
    fn disconnect(&self, client: Client) {
        let thread = client.leave();
        self.wait("the client to close its connection", || thread.is_finished());
        // The compositor looks at all connections at once. By the time it has answered a client
        // that asks from now on, it has seen that this one is closed.
        let witness = self.client();
        self.catch_up();
        drop(witness);
    }

    /// Lets the event loop run for things that are expected not to happen. The clients have done
    /// what they were told before, and know what came of it after. So does the compositor: what
    /// it leaves to the next tick of its timer is done as well, but not what takes more than one
    /// tick, see `settle_for_ticks()`.
    fn settle(&self) {
        // More than the 16 ms from one tick to the next. Nobody knows when a client that is held
        // would be done, so there is a longer pause for that.
        const TICK: Duration = Duration::from_millis(20);
        const WHILE_HELD: Duration = Duration::from_millis(150);
        // Twice, as a client may answer what it reads with requests of its own.
        let all = self.catch_up() && self.catch_up();
        run_event_loop_for(if all { TICK } else { WHILE_HELD });
        self.catch_up();
    }

    /// The same for what the compositor does with the second tick of its timer or later: the edges
    /// of a resize that is over are forgotten, and changes the UI has not answered are told, along
    /// with the size a window had before.
    fn settle_for_ticks(&self) {
        self.settle();
        // Three ticks.
        run_event_loop_for(Duration::from_millis(50));
        self.settle();
    }

    /// Lets the event loop run until the clients have run their commands and read what the
    /// compositor sent them. Those that are held are left out, and then this returns `false`. A
    /// client that a command keeps busy by other means has to be done within 30 s.
    fn catch_up(&self) -> bool {
        let (mut waiting, all) = client::ask_all();
        let deadline = Instant::now() + Duration::from_secs(30);
        while !waiting.is_empty() {
            assert!(Instant::now() < deadline, "timed out waiting for the clients to catch up");
            run_event_loop_for(Duration::from_millis(1));
            waiting.retain(|answer| answer.try_recv() == Err(TryRecvError::Empty));
        }
        all
    }
}

fn run_event_loop_for(duration: Duration) {
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, duration, || slint::quit_event_loop().unwrap());
    slint::run_event_loop_until_quit().unwrap();
}

/// The color of the first pixel of what a toplevel shows, as 0xAARRGGBB.
fn color_of(toplevel: &Toplevel) -> u32 {
    let pixels = toplevel.views[0].image.to_rgba8_premultiplied().expect("an image with pixels");
    let pixel = pixels.as_slice()[0];
    u32::from_be_bytes([pixel.a, pixel.r, pixel.g, pixel.b])
}

const RED: u32 = 0xffff0000;
const BLUE: u32 = 0xff0000ff;
/// Linux input event codes.
const BTN_LEFT: u32 = 0x110;
const KEY_A: u32 = 30;
const KEY_LEFTSHIFT: u32 = 42;
/// Values of `xdg_toplevel.state`.
const STATE_MAXIMIZED: u32 = 1;
const STATE_FULLSCREEN: u32 = 2;
const STATE_RESIZING: u32 = 3;
const STATE_ACTIVATED: u32 = 4;

fn window_appears_with_its_content() {
    let fixture = Fixture::new();
    let (_client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    assert_eq!((toplevel.width, toplevel.height), (200.0, 100.0));
    assert_eq!(toplevel.app_id, "test");
    // The test client is a thread of this process.
    assert_eq!(toplevel.pid, std::process::id());
    assert_eq!(toplevel.views.len(), 1);
    let view = &toplevel.views[0];
    assert_eq!((view.x, view.y, view.width, view.height), (0.0, 0.0, 200.0, 100.0));
    assert!(!view.popup);
    assert_eq!(color_of(&toplevel), RED);
    assert_eq!(
        (toplevel.input_x, toplevel.input_y, toplevel.input_width, toplevel.input_height),
        (0.0, 0.0, 200.0, 100.0)
    );
}

fn window_follows_what_the_client_draws() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| state.paint(qh, 120, 80, BLUE));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.width == 120.0);
    assert_eq!(toplevel.height, 80.0);
    assert_eq!(color_of(&toplevel), BLUE);

    client.run(|state, _| state.set_title("renamed"));
    fixture.wait_for_toplevel("renamed", |_| true);
    assert!(fixture.toplevel("one").is_none());
}

fn client_gets_frame_callbacks() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    fixture.wait("a frame callback", || client.log(|log| log.frames >= 1));
}

fn idle_inhibitor_of_a_visible_toplevel_is_told() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    assert!(!fixture.compositor.idle_inhibited());

    client.run(|state, qh| state.inhibit_idle(qh));
    fixture.wait("idling to be inhibited", || fixture.compositor.idle_inhibited());
    // Only changes are told, not every frame.
    client.run(|state, qh| state.paint(qh, 60, 60, BLUE));
    fixture.wait_for_toplevel("one", |t| t.width == 60.0);
    assert_eq!(*fixture.idle.borrow(), [true]);

    client.run(|state, _| state.destroy_idle_inhibitor());
    fixture.wait("idling to be allowed", || !fixture.compositor.idle_inhibited());
    assert_eq!(*fixture.idle.borrow(), [true, false]);
}

fn idle_inhibitor_counts_once_its_window_shows() {
    let fixture = Fixture::new();
    let client = fixture.client();
    // The inhibitor is there before the window has content.
    client.run(|state, qh| {
        state.show(qh, "one", 50, 50, RED);
        state.inhibit_idle(qh);
    });
    fixture.wait("idling to be inhibited", || fixture.compositor.idle_inhibited());
    assert!(fixture.toplevel("one").is_some());

    client.run(|state, _| state.close());
    fixture.wait("idling to be allowed", || !fixture.compositor.idle_inhibited());
}

fn idle_is_not_inhibited_by_a_minimized_toplevel() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| state.inhibit_idle(qh));
    fixture.wait("idling to be inhibited", || fixture.compositor.idle_inhibited());

    fixture.compositor.set_minimized(toplevel.id, true);
    assert!(!fixture.compositor.idle_inhibited());
    fixture.compositor.activate(toplevel.id);
    assert!(fixture.compositor.idle_inhibited());
    assert_eq!(*fixture.idle.borrow(), [true, false, true]);
}

fn idle_inhibitors_end_with_their_client() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| state.inhibit_idle(qh));
    fixture.wait("idling to be inhibited", || fixture.compositor.idle_inhibited());

    drop(client);
    fixture.wait("idling to be allowed", || !fixture.compositor.idle_inhibited());
    assert_eq!(*fixture.idle.borrow(), [true, false]);
}

fn idle_stays_inhibited_while_one_of_two_inhibitors_is_left() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.inhibit_idle(qh);
        state.inhibit_idle(qh);
    });
    fixture.wait("idling to be inhibited", || fixture.compositor.idle_inhibited());

    client.run(|state, _| state.destroy_idle_inhibitor());
    fixture.settle();
    assert_eq!(*fixture.idle.borrow(), [true]);

    client.run(|state, _| state.destroy_idle_inhibitor());
    fixture.wait("idling to be allowed", || !fixture.compositor.idle_inhibited());
}

fn idle_is_inhibited_by_a_popup() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| {
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
        state.inhibit_idle_from_popup(qh);
    });
    fixture.wait("idling to be inhibited", || fixture.compositor.idle_inhibited());

    fixture.compositor.set_minimized(toplevel.id, true);
    assert!(!fixture.compositor.idle_inhibited());
}

/// A client with a window that asks for a frame callback whenever it got one.
fn client_that_keeps_asking(fixture: &Fixture) -> (Client, Toplevel) {
    let client = fixture.client();
    client.run(|state, qh| {
        state.keep_asking = true;
        state.show(qh, "one", 50, 50, RED);
    });
    let toplevel = fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    (client, toplevel)
}

fn frame_callbacks_go_on_without_rendering() {
    let fixture = Fixture::new();
    let (client, _) = client_that_keeps_asking(&fixture);
    fixture.wait("frame callbacks", || client.log(|log| log.frames >= 10));

    // Also when nobody has asked for a while.
    client.run(|state, _| state.keep_asking = false);
    fixture.settle();
    let before = client.log(|log| log.frames);
    client.run(|state, qh| state.paint(qh, 50, 50, BLUE));
    fixture.wait("another frame callback", || client.log(|log| log.frames > before));
}

fn minimized_window_gets_few_frame_callbacks() {
    let fixture = Fixture::new();
    let (client, toplevel) = client_that_keeps_asking(&fixture);
    let frames = || client.log(|log| log.frames);
    let frames_in_a_while = || {
        let before = frames();
        run_event_loop_for(Duration::from_millis(1200));
        frames() - before
    };
    fixture.wait("a frame callback", || frames() >= 1);
    let visible = frames_in_a_while();

    fixture.compositor.set_minimized(toplevel.id, true);
    fixture.settle();
    let minimized = frames_in_a_while();
    assert!(minimized * 4 < visible, "{minimized} callbacks while minimized, {visible} while visible");
    // Few, but it is not left waiting.
    let before = frames();
    fixture.wait("a frame callback while minimized", || frames() > before);

    // Visible again, it does not have to wait for its turn as a minimized one.
    let before = frames();
    let activated = Instant::now();
    fixture.compositor.activate(toplevel.id);
    fixture.wait("frame callbacks after activation", || frames() >= before + 5);
    assert!(activated.elapsed() < Duration::from_secs(2), "took {:?}", activated.elapsed());
}

fn presentation_clock_is_told() {
    let fixture = Fixture::new();
    let client = fixture.client();
    fixture.wait("the clock", || client.log(|log| log.presentation_clock.is_some()));
    assert_eq!(client.log(|log| log.presentation_clock), Some(libc::CLOCK_MONOTONIC as u32));
}

/// Waits for the first feedback, which is to be that the commit with label 1 was not shown.
/// Whoever waits for its frame for too long is told the same, so tests that expect this for
/// another reason commit something else first, that would be told before.
fn expect_first_to_be_discarded(fixture: &Fixture, client: &Client) {
    fixture.wait("feedback", || client.log(|log| !log.presentation.is_empty()));
    assert_eq!(client.log(|log| log.presentation.clone()), [(1, false)]);
}

fn presentation_of_a_replaced_commit_is_discarded() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.commit_stray_surface(qh, 3);
        state.ask_for_feedback(qh, 1);
        state.paint(qh, 50, 50, BLUE);
        state.ask_for_feedback(qh, 2);
        state.paint(qh, 50, 50, RED);
    });
    expect_first_to_be_discarded(&fixture, &client);
}

fn presentation_of_a_commit_replaced_without_asking_is_discarded() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.commit_stray_surface(qh, 2);
        state.ask_for_feedback(qh, 1);
        state.paint(qh, 50, 50, BLUE);
        state.paint(qh, 50, 50, RED);
    });
    expect_first_to_be_discarded(&fixture, &client);
}

fn presentation_is_discarded_with_the_surface() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.commit_stray_surface(qh, 2);
        state.ask_for_feedback(qh, 1);
        state.paint(qh, 50, 50, BLUE);
        state.close();
    });
    expect_first_to_be_discarded(&fixture, &client);
}

fn presentation_asked_for_without_a_commit_is_discarded_with_the_surface() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.ask_for_feedback(qh, 1);
        state.close();
    });
    expect_first_to_be_discarded(&fixture, &client);
}

fn presentation_of_a_subsurface_goes_by_its_own_commits() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.add_subsurface(qh, 10, 10, 20, 20, BLUE);
        state.commit_stray_surface(qh, 2);
        state.commit_subsurface(qh, Some(1));
        state.commit();
        // The parent applies the state of the subsurface, in which there is nothing new.
        state.commit();
    });
    fixture.settle();
    assert_eq!(client.log(|log| log.presentation.clone()), []);

    // Replaced before it was applied.
    client.run(|state, qh| {
        state.commit_subsurface(qh, Some(3));
        state.commit_subsurface(qh, None);
        state.commit();
    });
    fixture.wait("feedback", || client.log(|log| log.presentation.len() >= 2));
    let mut told = client.log(|log| log.presentation.clone());
    told.sort_unstable();
    assert_eq!(told, [(1, false), (3, false)]);
}

/// The commits of a synchronized subsurface wait for its parent to commit.
fn presentation_of_an_unapplied_commit_is_discarded_with_the_surface() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.add_subsurface(qh, 10, 10, 20, 20, BLUE);
        state.commit_stray_surface(qh, 2);
        state.commit_subsurface(qh, Some(1));
        state.destroy_subsurface();
    });
    expect_first_to_be_discarded(&fixture, &client);
}

fn presentation_of_all_unapplied_commits_is_discarded_with_the_surface() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.add_subsurface(qh, 10, 10, 20, 20, BLUE);
        state.nest_subsurface(qh);
        state.commit_stray_surface(qh, 100);
        // Each commit of the parent, which is not applied either, keeps the one before it
        // from being replaced by the next.
        for label in 0..3 {
            state.commit_subsurface(qh, Some(label));
            state.commit_outer_subsurface();
        }
        state.commit_subsurface(qh, Some(3));
    });
    client.run(|state, _| state.destroy_subsurface());
    fixture.wait("feedback", || client.log(|log| log.presentation.len() >= 4));
    assert_eq!(client.log(|log| log.presentation.clone()), (0..4).map(|label| (label, false)).collect::<Vec<_>>());
}

fn presentation_of_an_unapplied_commit_is_discarded_after_the_parent_is_gone() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        state.add_subsurface(qh, 10, 10, 20, 20, BLUE);
        state.commit_stray_surface(qh, 2);
        state.commit_subsurface(qh, Some(1));
        state.close();
        state.destroy_subsurface();
    });
    expect_first_to_be_discarded(&fixture, &client);
}

fn presentation_is_not_claimed_without_rendering() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, qh| {
        (0..100).for_each(|label| state.ask_for_feedback(qh, label));
        state.paint(qh, 50, 50, BLUE);
    });
    fixture.wait("feedback", || client.log(|log| log.presentation.len() >= 100));
    let told = client.log(|log| log.presentation.clone());
    assert_eq!(told, (0..100).map(|label| (label, false)).collect::<Vec<_>>());
}

fn presentation_does_not_pile_up_while_minimized() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 50, 50, RED);
    fixture.compositor.set_minimized(toplevel.id, true);
    client.run(|state, qh| {
        state.commit_stray_surface(qh, 100);
        for label in 0..10 {
            state.ask_for_feedback(qh, label);
            state.paint(qh, 50, 50, BLUE);
        }
    });
    fixture.wait("feedback", || client.log(|log| log.presentation.len() >= 9));
    // One commit is left, which is the only one that can still be shown.
    assert_eq!(client.log(|log| log.presentation.clone()), (0..9).map(|label| (label, false)).collect::<Vec<_>>());
    fixture.wait("the last feedback", || client.log(|log| log.presentation.contains(&(9, false))));
}

fn configure_nobody_answered_is_sent_without_a_frame() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 50, 50, RED);
    let has_state = |state: u32| client.log(|log| log.configures.last().is_some_and(|c| c.2.contains(&state)));

    // Nobody waits for a callback anymore when the client asks.
    fixture.settle();
    client.run(|state, _| state.toplevel().set_maximized());
    fixture.wait("the client to be told", || has_state(STATE_MAXIMIZED));

    // The slow pace of a minimized window is that of its callbacks only.
    fixture.compositor.set_minimized(toplevel.id, true);
    fixture.settle();
    client.run(|state, _| state.toplevel().set_fullscreen(None));
    fixture.wait("the minimized client to be told", || has_state(STATE_FULLSCREEN));
}

fn window_goes_away() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    client.run(|state, _| state.close());
    fixture.wait("the toplevel to be removed", || fixture.toplevel("one").is_none());

    // A client that disappears takes its windows with it.
    let (client, _) = fixture.client_with_window("two", 50, 50, RED);
    drop(client);
    fixture.wait("the toplevel of the gone client to be removed", || fixture.toplevel("two").is_none());
}

fn socket_goes_away_with_the_compositor() {
    let name = Fixture::new().compositor.socket_name().to_string();
    // It is free for the next one.
    assert_eq!(Fixture::new().compositor.socket_name(), name);
}

/// Whether the compositor has closed a connection, without letting the event loop run.
fn is_closed(mut stream: &std::os::unix::net::UnixStream) -> bool {
    use std::io::Read;
    stream.set_nonblocking(true).unwrap();
    loop {
        match stream.read(&mut [0; 256]) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(error) => return error.kind() != std::io::ErrorKind::WouldBlock,
        }
    }
}

/// A connection the compositor has accepted and answered on.
fn answered_connection(path: &std::path::Path) -> std::os::unix::net::UnixStream {
    use std::io::{Read, Write};
    let mut stream = std::os::unix::net::UnixStream::connect(path).expect("connecting to the compositor");
    // wl_display.sync with 2 as the id of the callback: object, size and opcode, argument.
    let sync: Vec<u8> = [1u32, 12 << 16, 2].iter().flat_map(|word| word.to_ne_bytes()).collect();
    stream.write_all(&sync).unwrap();
    stream.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !stream.read(&mut [0; 256]).is_ok_and(|length| length > 0) {
        assert!(Instant::now() < deadline, "timed out waiting for an answer");
        run_event_loop_for(Duration::from_millis(5));
    }
    stream
}

fn socket_path(compositor: &Compositor) -> std::path::PathBuf {
    std::path::Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join(compositor.socket_name())
}

fn socket_and_connections_end_with_the_last_handle() {
    let compositor = Compositor::new().expect("a compositor");
    let path = socket_path(&compositor);
    let lock = path.with_extension("lock");
    let connected = answered_connection(&path);
    // Still in the queue of the socket, as the event loop does not get to run.
    let waiting = std::os::unix::net::UnixStream::connect(&path).unwrap();
    assert!(path.exists() && lock.exists());

    drop(compositor);
    assert!(!path.exists() && !lock.exists());
    assert!(is_closed(&connected), "the client is still connected");
    assert!(is_closed(&waiting), "the client that was not accepted yet is still connected");
}

fn socket_stays_while_there_is_another_handle() {
    let compositor = Compositor::new().expect("a compositor");
    let path = socket_path(&compositor);
    let connected = answered_connection(&path);

    let other = compositor.clone();
    drop(compositor);
    run_event_loop_for(Duration::from_millis(50));
    assert!(path.exists());
    assert!(!is_closed(&connected));
    answered_connection(&path);

    drop(other);
    assert!(!path.exists());
    assert!(is_closed(&connected));
}

fn socket_goes_away_when_an_event_handler_drops_the_compositor() {
    let compositor = Compositor::new().expect("a compositor");
    let path = socket_path(&compositor);
    let connected = answered_connection(&path);
    let client = Client::connect(compositor.socket_name());

    // The handler runs within a task of the compositor, which is busy with a request.
    let last = Rc::new(RefCell::new(None));
    let handle = last.clone();
    compositor.set_event_handler(move |event| {
        if let Event::ToplevelChanged(_) = event {
            drop(handle.take());
        }
    });
    last.replace(Some(compositor));
    client.run(|state, qh| state.show(qh, "one", 50, 50, RED));

    let deadline = Instant::now() + Duration::from_secs(5);
    while last.borrow().is_some() {
        assert!(Instant::now() < deadline, "timed out waiting for the toplevel");
        run_event_loop_for(Duration::from_millis(5));
    }
    assert!(!path.exists());
    assert!(is_closed(&connected));
}

fn socket_and_other_file_descriptors_are_closed() {
    let open = || std::fs::read_dir("/proc/self/fd").unwrap().count();
    let make_and_drop = |run: bool| {
        let compositor = Compositor::new().expect("a compositor");
        if run {
            answered_connection(&socket_path(&compositor));
        }
    };
    // What the process opens once and keeps is there after the first one.
    make_and_drop(true);
    let before = open();
    // The tasks of some never got to run, those of others wait when their compositor goes.
    for run in [false, true] {
        for _ in 0..10 {
            make_and_drop(run);
        }
        // Fewer is fine: clients of earlier tests are threads that may end only now.
        let after = open();
        assert!(after <= before, "{before} file descriptors before, {after} after, event loop running: {run}");
    }
}

fn pointer_reaches_the_client() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;

    compositor.pointer_motion(toplevel.id, 10.0, 20.0);
    compositor.pointer_motion(toplevel.id, 30.0, 40.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    // What Slint reports for one notch of the wheel away from the user.
    compositor.pointer_axis(0.0, 60.0);
    compositor.pointer_leave();

    fixture.wait("the pointer to leave", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));
    assert_eq!(
        client.log(|log| log.pointer.clone()),
        [
            PointerEvent::Enter(10.0, 20.0),
            PointerEvent::Motion(30.0, 40.0),
            PointerEvent::Button(BTN_LEFT, true),
            PointerEvent::Button(BTN_LEFT, false),
            PointerEvent::Axis(0, -15.0),
            PointerEvent::Leave,
        ]
    );
}

fn pointer_outside_of_the_window_is_not_on_it() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 250.0, 20.0);
    fixture.settle();
    assert_eq!(client.log(|log| log.pointer.clone()), []);
}

fn keys_reach_the_active_window() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;

    // Nobody listens before a window is active.
    compositor.key("a", true);
    compositor.key("a", false);
    fixture.settle();
    assert_eq!(client.log(|log| log.keys.clone()), []);

    compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    compositor.key("a", true);
    compositor.key("a", false);
    fixture.wait("the key", || client.log(|log| log.keys.len() == 2));
    assert_eq!(client.log(|log| log.keys.clone()), [(KEY_A, true), (KEY_A, false)]);
}

fn nul_types_nothing() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));

    // What Slint reports for a key it has no name for. The "a" after it shows that keys arrive.
    compositor.key("\0", true);
    compositor.key("\0", false);
    compositor.key("a", true);
    compositor.key("a", false);
    fixture.wait("the keys", || client.log(|log| log.keys.len() == 2));
    assert_eq!(client.log(|log| log.keys.clone()), [(KEY_A, true), (KEY_A, false)]);
}

fn shift_is_added_for_text_that_needs_it() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));

    // An upper case letter without the user holding Shift: what a caps lock or another
    // keyboard layout of the host leads to.
    compositor.key("A", true);
    compositor.key("A", false);
    fixture.wait("the keys", || client.log(|log| log.keys.len() == 4));
    assert_eq!(
        client.log(|log| log.keys.clone()),
        [(KEY_LEFTSHIFT, true), (KEY_A, true), (KEY_A, false), (KEY_LEFTSHIFT, false)]
    );

    // With Shift held by the user, nothing is added.
    client.log.lock().unwrap().keys.clear();
    compositor.key("\u{10}", true);
    compositor.key("A", true);
    compositor.key("A", false);
    compositor.key("\u{10}", false);
    fixture.wait("the keys", || client.log(|log| log.keys.len() == 4));
    assert_eq!(
        client.log(|log| log.keys.clone()),
        [(KEY_LEFTSHIFT, true), (KEY_A, true), (KEY_A, false), (KEY_LEFTSHIFT, false)]
    );
}

/// A client with an active window and a text input that is enabled, and what follows the
/// `enter` in its log.
fn client_with_text_field(fixture: &Fixture) -> (Client, Toplevel) {
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| state.add_text_input(qh));
    fixture.compositor.activate(toplevel.id);
    wait_for_text_input(fixture, &client, &["enter"]);
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    client.log.lock().unwrap().text_input.clear();
    (client, toplevel)
}

/// Waits until this is all the text inputs of a client were told.
fn wait_for_text_input(fixture: &Fixture, client: &Client, expected: &[&str]) {
    let told = || client.log(|log| log.text_input.iter().map(|(_, event)| event.clone()).collect::<Vec<_>>());
    let deadline = Instant::now() + Duration::from_secs(5);
    while told().len() < expected.len() && Instant::now() < deadline {
        run_event_loop_for(Duration::from_millis(5));
    }
    fixture.settle();
    assert_eq!(told(), expected);
}

fn text_input_follows_the_keyboard_focus() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 200, 100, RED);
    let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    first.run(|state, qh| state.add_text_input(qh));
    fixture.settle();
    assert_eq!(first.log(|log| log.text_input.clone()), []);

    fixture.compositor.activate(one.id);
    wait_for_text_input(&fixture, &first, &["enter"]);
    // Whoever comes later is told as well.
    first.run(|state, qh| state.add_text_input(qh));
    fixture.wait("the second text input", || first.log(|log| log.text_input.contains(&(1, "enter".into()))));
    second.run(|state, qh| state.add_text_input(qh));
    fixture.settle();
    assert_eq!(second.log(|log| log.text_input.clone()), []);

    // The focus takes the text field with it, which the UI is told.
    first.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    assert_eq!(fixture.text_input.borrow().toplevel, Some(one.id));
    fixture.compositor.activate(two.id);
    wait_for_text_input(&fixture, &second, &["enter"]);
    assert_eq!(*fixture.text_input.borrow(), TextInput::default());
    // The two clients learn about it independently of each other.
    let leaves = || first.log(|log| log.text_input.iter().filter(|(_, event)| event == "leave").count());
    fixture.wait("the first client to be left", || leaves() >= 2);
    assert_eq!(leaves(), 2);

    // Nobody without the focus gets to enable one.
    first.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.settle();
    assert!(!fixture.text_input.borrow().enabled);

    // Nobody has the focus after the last window was put aside.
    second.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    first.run(|state, _| state.close());
    fixture.wait("the toplevel to be removed", || fixture.toplevel("one").is_none());
    fixture.compositor.set_minimized(two.id, true);
    fixture.wait("the text field to go", || !fixture.text_input.borrow().enabled);
    wait_for_text_input(&fixture, &second, &["enter", "leave"]);
}

fn text_input_tells_about_the_text_field() {
    let fixture = Fixture::new();
    let (client, toplevel) = client_with_text_field(&fixture);
    let told = || *fixture.text_input.borrow();
    assert_eq!(told(), TextInput { enabled: true, toplevel: Some(toplevel.id), ..TextInput::default() });

    // Nothing counts before it is committed.
    client.run(|state, _| {
        state.text_inputs[0].set_content_type(ContentHint::HiddenText | ContentHint::Latin, ContentPurpose::Email);
        state.text_inputs[0].set_cursor_rectangle(50, 40, 2, 16);
    });
    fixture.settle();
    assert_eq!((told().purpose, told().cursor), (TextInputPurpose::Normal, None));
    client.run(|state, _| state.text_inputs[0].commit());
    fixture.wait("the purpose", || told().purpose == TextInputPurpose::Email);
    assert_eq!(told().hints, TextInputHints { hidden_text: true, latin: true, ..TextInputHints::default() });
    assert!(told().is_sensitive());
    assert_eq!(told().cursor, Some(TextCursor { x: 50.0, y: 40.0, width: 2.0, height: 16.0 }));

    // The client draws a shadow around its window: positions are relative to the window
    // without it. The client does not have to say anything about the text field for that.
    client.run(|state, _| state.set_window_geometry(10, 20, 150, 70));
    fixture.wait("the position in the window", || told().cursor.is_some_and(|cursor| cursor.x == 40.0));
    assert_eq!(told().cursor, Some(TextCursor { x: 40.0, y: 20.0, width: 2.0, height: 16.0 }));

    // Enabling again is another text field, of which nothing is known.
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.wait("another text field", || told().cursor.is_none());
    assert_eq!(told(), TextInput { enabled: true, toplevel: Some(toplevel.id), ..TextInput::default() });

    client.run(|state, _| {
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field to go", || !told().enabled);
    assert_eq!(told(), TextInput::default());
}

fn text_input_in_a_popup_is_placed_in_its_window() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| {
        state.set_window_geometry(10, 20, 150, 70);
        state.add_text_input(qh);
    });
    fixture.wait_for_toplevel("one", |t| t.width == 150.0);
    fixture.compositor.activate(toplevel.id);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    fixture.compositor.pointer_button(BTN_LEFT, false);

    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 30, 40, 100, 60, BLUE);
    });
    let view = fixture.wait_for_toplevel("one", |t| t.views.len() == 2).views[1].clone();
    wait_for_text_input(&fixture, &client, &["enter", "leave", "enter another surface"]);
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].set_cursor_rectangle(5, 6, 1, 10);
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    let told = *fixture.text_input.borrow();
    assert_eq!(told.toplevel, Some(toplevel.id));
    assert_eq!(told.cursor, Some(TextCursor { x: view.x + 5.0, y: view.y + 6.0, width: 1.0, height: 10.0 }));
}

fn text_input_takes_text() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let compositor = &fixture.compositor;

    compositor.commit_text("hé");
    // The serial is the number of commits.
    wait_for_text_input(&fixture, &client, &["commit hé", "done 1"]);
    client.run(|state, _| {
        state.text_inputs[0].commit();
        state.text_inputs[0].commit();
    });
    fixture.settle();

    // The cursor is counted in characters here and in bytes there.
    client.log.lock().unwrap().text_input.clear();
    compositor.set_preedit_text("日本語", Some(2));
    compositor.set_preedit_text("日本語", None);
    compositor.set_preedit_text("日本語", Some(100));
    compositor.set_preedit_text("", Some(0));
    wait_for_text_input(
        &fixture,
        &client,
        &[
            "preedit \"日本語\" 6 6",
            "done 3",
            "preedit \"日本語\" -1 -1",
            "done 3",
            "preedit \"日本語\" 9 9",
            "done 3",
            "preedit \"\" 0 0",
            "done 3",
        ],
    );

    // What cannot be sent is left out.
    client.log.lock().unwrap().text_input.clear();
    compositor.commit_text("");
    compositor.commit_text("\0");
    compositor.commit_text("a\0b");
    compositor.set_preedit_text("é\0é", Some(2));
    wait_for_text_input(&fixture, &client, &["commit ab", "done 3", "preedit \"éé\" 2 2", "done 3"]);
}

fn text_input_deletes_characters() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let compositor = &fixture.compositor;
    let surround = |text: &'static str, cursor: i32, anchor: i32| {
        client.log.lock().unwrap().text_input.clear();
        client.run(move |state, _| {
            state.text_inputs[0].set_surrounding_text(text.into(), cursor, anchor);
            state.text_inputs[0].commit();
        });
        fixture.settle();
    };

    // Nobody knows how many bytes that would be.
    compositor.delete_surrounding_text(1, 1);
    wait_for_text_input(&fixture, &client, &[]);

    // "aé日|ñb": the client may well be asked again before it has told how the text looks
    // after the first time. At the ends of the text, there is less to delete than asked for.
    surround("aé日ñb", 6, 6);
    compositor.delete_surrounding_text(1, 1);
    compositor.delete_surrounding_text(1, 0);
    compositor.commit_text("ü");
    compositor.delete_surrounding_text(1, 0);
    compositor.delete_surrounding_text(10, u32::MAX);
    compositor.delete_surrounding_text(1, 1);
    wait_for_text_input(
        &fixture,
        &client,
        &[
            "delete 3 2",
            "done 2",
            "delete 2 0",
            "done 2",
            "commit ü",
            "done 2",
            "delete 2 0",
            "done 2",
            "delete 1 1",
            "done 2",
        ],
    );

    // What is selected ("日", from either end) is not what is around it.
    for (cursor, anchor) in [(3, 6), (6, 3)] {
        surround("aé日ñb", cursor, anchor);
        let done = if cursor == 3 { "done 3" } else { "done 4" };
        compositor.delete_surrounding_text(1, 1);
        wait_for_text_input(&fixture, &client, &["delete 2 2", done]);
    }

    // Positions that are none leave nothing to count with.
    for (cursor, anchor) in [(2, 2), (3, 5), (-1, 0), (0, -1), (100, 0), (i32::MAX, i32::MIN)] {
        surround("aé日ñb", cursor, anchor);
        compositor.delete_surrounding_text(1, 1);
        fixture.settle();
        assert_eq!(client.log(|log| log.text_input.clone()), []);
    }
}

fn text_input_that_is_disabled_gets_nothing() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let type_something = || {
        fixture.compositor.commit_text("a");
        fixture.compositor.set_preedit_text("b", Some(1));
        fixture.compositor.delete_surrounding_text(1, 1);
    };

    // One at a time: a second one is ignored, and cannot disable the first.
    client.run(|state, qh| {
        state.add_text_input(qh);
        let second = &state.text_inputs[1];
        second.enable();
        second.set_cursor_rectangle(1, 2, 3, 4);
        second.commit();
        second.disable();
        second.commit();
    });
    fixture.settle();
    assert!(fixture.text_input.borrow().enabled && fixture.text_input.borrow().cursor.is_none());
    client.log.lock().unwrap().text_input.clear();
    fixture.compositor.commit_text("a");
    fixture.settle();
    assert_eq!(client.log(|log| log.text_input.clone()), [(0, "commit a".to_string()), (0, "done 1".to_string())]);

    client.run(|state, _| {
        state.text_inputs[0].set_surrounding_text("text".into(), 2, 2);
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field to go", || !fixture.text_input.borrow().enabled);
    client.log.lock().unwrap().text_input.clear();
    type_something();
    fixture.settle();
    assert_eq!(client.log(|log| log.text_input.clone()), []);

    // A text input that is destroyed is disabled.
    client.run(|state, _| {
        state.text_inputs[1].enable();
        state.text_inputs[1].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    client.run(|state, _| state.text_inputs[1].destroy());
    fixture.wait("the text field to go", || !fixture.text_input.borrow().enabled);
    type_something();
}

fn text_input_takes_no_harm_from_odd_values() {
    let fixture = Fixture::new();
    let (client, toplevel) = client_with_text_field(&fixture);
    let told = || *fixture.text_input.borrow();

    // Numbers no enum has. Of the hints, those that exist count.
    let connection = client.connection.clone();
    client.run(move |state, _| {
        state.send_raw_text_input_enums(&connection, 0x8000_0080, 1234, 99);
        state.text_inputs[0].set_cursor_rectangle(i32::MAX, i32::MIN, -5, i32::MAX);
        state.text_inputs[0].commit();
    });
    fixture.wait("the hint", || told().hints.sensitive_data);
    assert_eq!(told().hints, TextInputHints { sensitive_data: true, ..TextInputHints::default() });
    assert_eq!(told().purpose, TextInputPurpose::Normal);
    assert_eq!(told().cursor.map(|cursor| cursor.width), Some(0.0));
    client.run(|state, _| state.set_window_geometry(10, 20, 150, 70));
    fixture.wait("the geometry", || told().cursor.is_some_and(|cursor| cursor.y == i32::MIN as f32));

    // More than a message holds arrives in pieces that are characters, each applied before
    // the next one replaces it.
    let long = "a日".repeat(3000);
    fixture.compositor.commit_text(&long);
    fixture.wait("the text", || client.log(|log| log.text_input.len() == 6));
    let pieces: Vec<String> = client.log(|log| {
        assert!(log.text_input.iter().skip(1).step_by(2).all(|(_, event)| event == "done 2"));
        log.text_input.iter().step_by(2).map(|(_, event)| event.strip_prefix("commit ").unwrap().into()).collect()
    });
    assert!(pieces.iter().all(|piece| piece.len() <= 4000));
    assert_eq!(pieces.concat(), long);

    // Preedit text is cut, and the cursor with it.
    client.log.lock().unwrap().text_input.clear();
    fixture.compositor.set_preedit_text(&"日".repeat(3000), Some(2999));
    wait_for_text_input(&fixture, &client, &[&format!("preedit {:?} 3999 3999", "日".repeat(1333)), "done 2"]);

    // More text around the cursor than allowed is as good as none.
    client.log.lock().unwrap().text_input.clear();
    client.run(|state, _| {
        state.text_inputs[0].set_surrounding_text("a".repeat(4050), 10, 10);
        state.text_inputs[0].commit();
    });
    fixture.settle();
    fixture.compositor.delete_surrounding_text(1, 0);
    wait_for_text_input(&fixture, &client, &[]);

    // More text inputs than anybody needs are not served, and everything works as before.
    client.run(|state, qh| (0..100).for_each(|_| state.add_text_input(qh)));
    fixture.settle();
    assert_eq!(client.log(|log| log.text_input.iter().filter(|(_, event)| event == "enter").count()), 63);
    client.log.lock().unwrap().text_input.clear();
    fixture.compositor.commit_text("ok");
    wait_for_text_input(&fixture, &client, &["commit ok", "done 3"]);
    assert_eq!(told().toplevel, Some(toplevel.id));
}

/// A client that may be the input method, and is it if there is no other.
fn input_method_client(fixture: &Fixture) -> Client {
    let (ours, theirs) = UnixStream::pair().unwrap();
    fixture.compositor.add_input_method(ours).unwrap();
    let client = Client::from_stream(theirs);
    client.run(|state, qh| state.add_input_method(qh));
    client
}

/// Waits until this is all the input methods of a client were told, and forgets it.
fn wait_for_input_method(fixture: &Fixture, client: &Client, expected: &[&str]) {
    let told = || client.log(|log| log.input_method.iter().map(|(_, event)| event.clone()).collect::<Vec<_>>());
    let deadline = Instant::now() + Duration::from_secs(5);
    while told().len() < expected.len() && Instant::now() < deadline {
        run_event_loop_for(Duration::from_millis(5));
    }
    fixture.settle();
    assert_eq!(told(), expected);
    client.log.lock().unwrap().input_method.clear();
}

/// Waits until this is all the text inputs of a client were told, and forgets it.
fn take_text_input(fixture: &Fixture, client: &Client, expected: &[&str]) {
    wait_for_text_input(fixture, client, expected);
    client.log.lock().unwrap().text_input.clear();
}

fn input_method_types_into_the_text_field() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let typist = input_method_client(&fixture);
    // The text field was there first.
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);

    // Nothing happens before the commit, and all of it at once then, in the order of the
    // protocol. Of two requests of a kind, the last one counts.
    typist.run(|state, _| {
        state.input_methods[0].set_preedit_string("日本".into(), 0, 3);
        state.input_methods[0].commit_string("nothing".into());
        state.input_methods[0].commit_string("hé".into());
    });
    fixture.settle();
    take_text_input(&fixture, &client, &[]);
    typist.run(|state, _| state.input_methods[0].commit(1));
    take_text_input(&fixture, &client, &["commit hé", "preedit \"日本\" 0 3", "done 1"]);

    // None of it is left for the next one, which takes the preedit text away.
    typist.run(|state, _| state.input_methods[0].commit(1));
    take_text_input(&fixture, &client, &["done 1"]);

    // Cursors that are none, or are inside of a character.
    typist.run(|state, _| {
        for (begin, end) in [(-1, -1), (i32::MIN, 2), (4, i32::MAX)] {
            state.input_methods[0].set_preedit_string("日本".into(), begin, end);
            state.input_methods[0].commit(1);
        }
    });
    take_text_input(
        &fixture,
        &client,
        &["preedit \"日本\" -1 -1", "done 1", "preedit \"日本\" -1 -1", "done 1", "preedit \"日本\" 3 6", "done 1"],
    );

    // Nobody knows what would be deleted.
    typist.run(|state, _| {
        state.input_methods[0].delete_surrounding_text(1, 1);
        state.input_methods[0].commit_string("a".into());
        state.input_methods[0].commit(1);
    });
    take_text_input(&fixture, &client, &["commit a", "done 1"]);

    // "aé日|ñb": lengths are in bytes, end where the text does, and leave characters whole.
    client.run(|state, _| {
        state.text_inputs[0].set_surrounding_text("aé日ñb".into(), 6, 6);
        state.text_inputs[0].commit();
    });
    wait_for_input_method(
        &fixture,
        &typist,
        &["surrounding \"aé日ñb\" 6 6", "cause InputMethod", "type 0 Normal", "done"],
    );
    typist.run(|state, _| {
        state.input_methods[0].commit_string("x".into());
        state.input_methods[0].delete_surrounding_text(3, 2);
        state.input_methods[0].commit(2);
        // Now it is "aéx|b".
        state.input_methods[0].delete_surrounding_text(2, 0);
        state.input_methods[0].commit(2);
        state.input_methods[0].delete_surrounding_text(u32::MAX, u32::MAX);
        state.input_methods[0].commit(2);
    });
    take_text_input(
        &fixture,
        &client,
        &["delete 3 2", "commit x", "done 2", "delete 1 0", "done 2", "delete 3 1", "done 2"],
    );
}

fn input_method_is_told_about_the_text_field() {
    let fixture = Fixture::new();
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &[]);

    let (client, one) = client_with_text_field(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    client.run(|state, _| {
        state.text_inputs[0].set_surrounding_text("some text".into(), 5, 9);
        state.text_inputs[0].set_text_change_cause(ChangeCause::Other);
        state.text_inputs[0].set_content_type(ContentHint::Latin, ContentPurpose::Email);
        state.text_inputs[0].commit();
    });
    let all = |cause| ["surrounding \"some text\" 5 9", cause, "type 256 Email", "done"];
    wait_for_input_method(&fixture, &typist, &all("cause Other"));

    // Where the cursor is on the screen does not concern it, and would only make what it is
    // about to commit obsolete.
    client.run(|state, _| {
        state.text_inputs[0].set_cursor_rectangle(5, 6, 1, 10);
        state.text_inputs[0].commit();
    });
    wait_for_input_method(&fixture, &typist, &[]);
    // That the user did something does, also with the same text around the cursor.
    client.run(|state, _| {
        state.text_inputs[0].set_text_change_cause(ChangeCause::Other);
        state.text_inputs[0].commit();
    });
    wait_for_input_method(&fixture, &typist, &all("cause Other"));

    // Another text field of the same client.
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    client.run(|state, _| {
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    wait_for_input_method(&fixture, &typist, &["deactivate", "done"]);

    // The focus takes the text field with it, also when nobody gets the focus.
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    fixture.compositor.set_minimized(one.id, true);
    wait_for_input_method(&fixture, &typist, &["deactivate", "done"]);

    // More text than fits into a message, as typing makes it, is told in part.
    fixture.compositor.activate(one.id);
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].set_surrounding_text("é".repeat(2000), 0, 0);
        state.text_inputs[0].commit();
    });
    fixture.wait("the text", || typist.log(|log| log.input_method.len() == 5));
    fixture.compositor.commit_text(&"日".repeat(1500));
    client.run(|state, _| state.text_inputs[0].commit());
    fixture.wait("the text", || typist.log(|log| log.input_method.len() == 9));
    let told = typist.log(|log| log.input_method[5].1.clone());
    let (text, positions) = told.strip_prefix("surrounding \"").unwrap().split_once("\" ").unwrap();
    assert!(text.len() <= 4000);
    let cursor: usize = positions.split(' ').next().unwrap().parse().unwrap();
    assert!(text[..cursor].chars().all(|c| c == '日') && text[cursor..].chars().all(|c| c == 'é'));
    assert!(cursor > 1000 && text.len() - cursor > 1000);
}

fn input_method_commit_with_another_serial_is_dropped() {
    let fixture = Fixture::new();
    let typist = input_method_client(&fixture);
    let type_with = |text: &'static str, serial: u32| {
        typist.run(move |state, _| {
            state.input_methods[0].commit_string(text.into());
            state.input_methods[0].commit(serial);
        })
    };
    // What is typed without a text field does not turn up in the next one.
    type_with("early", 0);
    typist.run(|state, _| state.input_methods[0].commit_string("pending".into()));
    fixture.settle();
    let (client, _) = client_with_text_field(&fixture);
    fixture.wait("the activation", || typist.log(|log| log.input_method.len() == 3));
    typist.run(|state, _| state.input_methods[0].commit(1));
    take_text_input(&fixture, &client, &["done 1"]);

    // Neither does what was meant for the state before, or for one that is made up.
    type_with("old", 0);
    type_with("new", 2);
    type_with("odd", u32::MAX);
    take_text_input(&fixture, &client, &[]);
    type_with("right", 1);
    take_text_input(&fixture, &client, &["commit right", "done 1"]);

    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.wait("another text field", || typist.log(|log| log.input_method.len() == 6));
    type_with("for the first", 1);
    type_with("for the second", 2);
    take_text_input(&fixture, &client, &["commit for the second", "done 2"]);
}

fn second_input_method_is_unavailable() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let first = input_method_client(&fixture);
    wait_for_input_method(&fixture, &first, &["activate", "type 0 Normal", "done"]);
    let second = input_method_client(&fixture);
    wait_for_input_method(&fixture, &second, &["unavailable"]);
    first.run(|state, qh| state.add_input_method(qh));
    fixture.wait("the answer", || first.log(|log| log.input_method == [(1, "unavailable".to_string())]));

    // It has no say, whatever serial it tries, and does not disturb the first when it goes.
    second.run(|state, qh| {
        state.add_input_popup(qh, false);
        state.grab_keyboard(qh);
        for serial in 0..3 {
            state.input_methods[0].commit_string("no".into());
            state.input_methods[0].commit(serial);
        }
        state.input_methods[0].destroy();
    });
    first.run(|state, _| state.input_methods[1].destroy());
    fixture.settle();
    first.run(|state, _| {
        state.input_methods[0].commit_string("yes".into());
        state.input_methods[0].commit(1);
    });
    take_text_input(&fixture, &client, &["commit yes", "done 1"]);

    // Whoever asks after the first is gone is the next one.
    first.run(|state, _| state.input_methods[0].destroy());
    fixture.settle();
    second.log.lock().unwrap().input_method.clear();
    second.run(|state, qh| state.add_input_method(qh));
    wait_for_input_method(&fixture, &second, &["activate", "type 0 Normal", "done"]);
}

fn input_method_is_only_who_was_chosen() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &[]);
    let is_offered = |client: &Client| {
        assert!(client.log(|log| log.globals.iter().any(|name| name == "zwp_text_input_manager_v3")));
        client.log(|log| log.globals.iter().any(|name| name == "zwp_input_method_manager_v2"))
    };
    assert!(!is_offered(&client));
    assert!(is_offered(&typist));
    assert!(!toplevel.input_method);
}

fn input_method_that_disconnects_leaves_typing_to_the_ui() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    fixture.compositor.commit_text("both");
    take_text_input(&fixture, &client, &["commit both", "done 1"]);

    typist.run(|state, _| {
        state.input_methods[0].set_preedit_string("unfinished".into(), 0, 0);
        state.input_methods[0].commit(1);
    });
    take_text_input(&fixture, &client, &["preedit \"unfinished\" 0 0", "done 1"]);
    // What it was composing goes with it.
    drop(typist);
    take_text_input(&fixture, &client, &["done 1"]);
    assert!(fixture.text_input.borrow().enabled);
    fixture.compositor.commit_text("alone");
    take_text_input(&fixture, &client, &["commit alone", "done 1"]);

    let next = input_method_client(&fixture);
    wait_for_input_method(&fixture, &next, &["activate", "type 0 Normal", "done"]);
}

fn input_method_that_is_connected_is_told() {
    let fixture = Fixture::new();
    fixture.settle();
    assert!(!fixture.compositor.input_method_connected());
    assert!(fixture.input_method.borrow().is_empty());

    // Being allowed to be one is not being one.
    let (ours, theirs) = UnixStream::pair().unwrap();
    fixture.compositor.add_input_method(ours).unwrap();
    let typist = Client::from_stream(theirs);
    fixture.settle();
    assert!(!fixture.compositor.input_method_connected());

    typist.run(|state, qh| state.add_input_method(qh));
    fixture.wait("the input method", || fixture.compositor.input_method_connected());
    assert_eq!(*fixture.input_method.borrow(), [true]);

    // One that is turned away changes nothing, also when it goes.
    let second = input_method_client(&fixture);
    wait_for_input_method(&fixture, &second, &["unavailable"]);
    fixture.disconnect(second);
    assert!(fixture.compositor.input_method_connected());
    assert_eq!(*fixture.input_method.borrow(), [true]);

    typist.run(|state, _| state.input_methods[0].destroy());
    fixture.wait("the input method to be gone", || !fixture.compositor.input_method_connected());
    assert_eq!(*fixture.input_method.borrow(), [true, false]);
}

fn input_method_that_disconnects_is_not_connected_anymore() {
    let fixture = Fixture::new();
    let typist = input_method_client(&fixture);
    fixture.wait("the input method", || fixture.compositor.input_method_connected());
    drop(typist);
    fixture.wait("the input method to be gone", || !fixture.compositor.input_method_connected());
    assert_eq!(*fixture.input_method.borrow(), [true, false]);
}

fn input_method_window_leaves_the_focus_to_the_text_field() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, one) = client_with_text_field(&fixture);
    let typist = input_method_client(&fixture);
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    assert!(keys.input_method);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);

    let type_and_check = |text: &'static str| {
        typist.run(move |state, _| {
            state.input_methods[0].commit_string(text.into());
            state.input_methods[0].commit(1);
        });
        take_text_input(&fixture, &client, &[&format!("commit {text}"), "done 1"]);
        assert!(client.log(|log| log.keyboard_focus) && !typist.log(|log| log.keyboard_focus));
        assert_eq!(fixture.text_input.borrow().toplevel, Some(one.id));
        assert!(fixture.toplevel("one").unwrap().activated);
        assert!(!fixture.toplevel("keys").unwrap().activated);
    };

    // What ShellSurfaceItem does when it appears and when it is pressed.
    compositor.activate(keys.id);
    type_and_check("a");
    compositor.activate(keys.id);
    compositor.pointer_motion(keys.id, 10.0, 20.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || typist.log(|log| log.pointer.len() == 3));
    assert_eq!(
        typist.log(|log| log.pointer.clone()),
        [PointerEvent::Enter(10.0, 20.0), PointerEvent::Button(BTN_LEFT, true), PointerEvent::Button(BTN_LEFT, false),]
    );
    type_and_check("b");
    // The keys of a real keyboard go on to the text field as well.
    compositor.key("a", true);
    compositor.key("a", false);
    fixture.wait("the key", || client.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));

    // A menu of it does not take the keyboard either.
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || typist.log(|log| log.pointer.len() == 4));
    typist.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 10, 40, 20, RED);
    });
    fixture.wait_for_toplevel("keys", |t| t.views.len() == 2);
    compositor.pointer_button(BTN_LEFT, false);
    type_and_check("c");

    compositor.set_minimized(keys.id, true);
    fixture.wait_for_toplevel("keys", |t| t.minimized);
    type_and_check("d");
    compositor.activate(keys.id);
    fixture.wait_for_toplevel("keys", |t| !t.minimized);
    type_and_check("e");
    // It is not what the focus falls back to.
    compositor.set_minimized(one.id, true);
    fixture.wait("the focus to go", || !client.log(|log| log.keyboard_focus));
    assert!(!fixture.toplevel("keys").unwrap().activated);
    let (other, two) = fixture.client_with_window("two", 50, 50, RED);
    compositor.activate(two.id);
    fixture.wait("the focus", || other.log(|log| log.keyboard_focus));
    other.run(|state, _| state.close());
    fixture.wait("the toplevel to be removed", || fixture.toplevel("two").is_none());
    fixture.settle();
    assert!(!typist.log(|log| log.keyboard_focus));
    assert!(!fixture.toplevel("keys").unwrap().activated);
}

fn input_method_window_leaves_the_popup_with_the_text_field_open() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, one) = client_with_text_field(&fixture);
    let (other, two) = fixture.client_with_window("two", 50, 50, RED);
    let typist = input_method_client(&fixture);
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    compositor.activate(one.id);

    // A popover with a text field, opened by a click.
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 30, 40, 100, 60, BLUE);
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the focus of the popup", || {
        client.log(|log| log.text_input.last().is_some_and(|(_, event)| event == "enter another surface"))
    });
    client.run(|state, _| {
        state.text_inputs[0].enable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field", || fixture.text_input.borrow().enabled);
    fixture.settle();
    client.log.lock().unwrap().text_input.clear();
    let type_and_check = |text: &'static str| {
        let serial = typist.log(|log| log.input_method.iter().filter(|(_, event)| event == "done").count() as u32);
        typist.run(move |state, _| {
            state.input_methods[0].commit_string(text.into());
            state.input_methods[0].commit(serial);
        });
        fixture.wait("the text", || {
            client.log(|log| log.text_input.iter().any(|(_, event)| *event == format!("commit {text}")))
        });
        assert_eq!(client.log(|log| log.popups_done), 0);
        assert_eq!(fixture.toplevel("one").unwrap().views.len(), 2);
    };

    // Other windows do not get the pointer meanwhile, the on-screen keyboard does.
    compositor.pointer_motion(two.id, 5.0, 5.0);
    fixture.settle();
    assert_eq!(other.log(|log| log.pointer.clone()), []);
    compositor.activate(keys.id);
    compositor.pointer_motion(keys.id, 10.0, 20.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || typist.log(|log| log.pointer.len() == 3));
    assert_eq!(
        typist.log(|log| log.pointer.clone()),
        [PointerEvent::Enter(10.0, 20.0), PointerEvent::Button(BTN_LEFT, true), PointerEvent::Button(BTN_LEFT, false)]
    );
    type_and_check("a");

    // There is one grab, so a menu of the keyboard does not get another, and no error for it.
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || typist.log(|log| log.pointer.len() == 4));
    typist.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 10, 40, 20, RED);
    });
    fixture.wait("the menu to be closed", || typist.log(|log| log.popups_done == 1));
    compositor.pointer_button(BTN_LEFT, false);
    type_and_check("b");
    assert!(typist.is_connected());

    // The keyboard can be moved and resized.
    compositor.pointer_button(BTN_LEFT, true);
    typist.run(|state, _| state.start_move(0));
    fixture.wait_for_toplevel("keys", |t| t.moving);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("keys", |t| !t.moving);
    type_and_check("c");
    compositor.pointer_motion(keys.id, 10.0, 20.0);
    compositor.pointer_button(BTN_LEFT, true);
    typist.run(|state, _| state.start_resize(ResizeEdge::Right));
    fixture.wait_for_toplevel("keys", |t| t.resizing);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("keys", |t| !t.resizing);
    type_and_check("d");

    // A click into any other window still closes the popup.
    compositor.pointer_motion(two.id, 5.0, 5.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the popup to be closed", || client.log(|log| log.popups_done == 1));
    compositor.pointer_button(BTN_LEFT, false);
}

fn popup_opened_while_the_input_method_has_a_menu_is_closed() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, one) = client_with_text_field(&fixture);
    let typist = input_method_client(&fixture);
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    compositor.pointer_motion(keys.id, 10.0, 20.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || typist.log(|log| log.pointer.len() == 2));
    typist.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 10, 40, 20, RED);
    });
    fixture.wait_for_toplevel("keys", |t| t.views.len() == 2);
    compositor.pointer_button(BTN_LEFT, false);

    // The text field has the keyboard all the time, so its client may well open something.
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 30, 40, 100, 60, BLUE);
    });
    fixture.wait("the popup to be closed", || client.log(|log| log.popups_done == 1));
    fixture.settle();
    assert!(client.is_connected());
    assert_eq!(typist.log(|log| log.popups_done), 0);
    // A click elsewhere closes the menu like any other.
    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the menu to be closed", || typist.log(|log| log.popups_done == 1));
    compositor.pointer_button(BTN_LEFT, false);
}

fn input_method_popup_and_keyboard_grab_do_nothing() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let typist = input_method_client(&fixture);
    wait_for_input_method(&fixture, &typist, &["activate", "type 0 Normal", "done"]);
    typist.run(|state, qh| {
        state.add_input_popup(qh, false);
        state.grab_keyboard(qh);
    });
    wait_for_input_method(&fixture, &typist, &["repeat 0 0"]);
    assert_eq!(fixture.toplevels.borrow().len(), 1);
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
    fixture.wait("the key", || client.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
    wait_for_input_method(&fixture, &typist, &[]);

    // The surface of a window cannot be a popup, too.
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
    typist.run(|state, qh| state.add_input_popup(qh, true));
    fixture.wait("the client to be disconnected", || !typist.is_connected());
    fixture.wait("its window to go", || fixture.toplevel("keys").is_none());
    fixture.compositor.commit_text("fine");
    take_text_input(&fixture, &client, &["commit fine", "done 1"]);
}

/// The argument that makes this program the client that a test starts.
const AS_INPUT_METHOD: &str = "--as-input-method";

fn input_method_is_started_with_its_own_connection() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let program = std::env::current_exe().unwrap();
    let pid = fixture.compositor.spawn_input_method(program, [AS_INPUT_METHOD]).unwrap();
    take_text_input(&fixture, &client, &["commit from afar", "done 1"]);
    let toplevel = fixture.wait_for_toplevel("keys", |_| true);
    assert_eq!((toplevel.pid, toplevel.input_method), (pid, true));
    assert_ne!(pid, std::process::id());
    assert!(fixture.compositor.spawn_input_method("/nonexistent/program", [""; 0]).is_err());
}

/// What the process does that the test above starts.
fn run_as_input_method() {
    let fd: i32 = std::env::var("WAYLAND_SOCKET").expect("a connection").parse().expect("a file descriptor");
    // SAFETY: the descriptor was opened for this, and nobody else in this process knows it.
    let client = Client::from_stream(unsafe { UnixStream::from_raw_fd(fd) });
    client.run(|state, qh| {
        state.show(qh, "keys", 300, 80, BLUE);
        state.add_input_method(qh);
    });
    let mut typed = false;
    while client.is_connected() {
        if !typed && client.log(|log| log.input_method.last().is_some_and(|(_, event)| event == "done")) {
            typed = true;
            client.run(|state, _| {
                state.input_methods[0].commit_string("from afar".into());
                state.input_methods[0].commit(1);
            });
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The argument that makes this program one that types through the connection it is started with,
/// and shows its window through another.
const AS_INPUT_METHOD_BESIDE: &str = "--as-input-method-beside";

fn input_method_window_of_another_connection_leaves_the_focus() {
    for through_shell in [false, true] {
        let fixture = Fixture::new();
        let (client, one) = client_with_text_field(&fixture);
        let program = std::env::current_exe().unwrap();
        let started = if through_shell {
            // With something left to do, the shell stays and has the program as its child.
            let line = format!("'{}' {AS_INPUT_METHOD_BESIDE}; true", program.display());
            fixture.compositor.spawn_input_method("sh", ["-c", &line])
        } else {
            fixture.compositor.spawn_input_method(program, [AS_INPUT_METHOD_BESIDE])
        };
        let pid = started.unwrap();
        let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
        assert!(keys.input_method, "through a shell: {through_shell}");
        assert_eq!(keys.pid != pid, through_shell);
        fixture.compositor.activate(keys.id);
        fixture.settle();
        assert!(client.log(|log| log.keyboard_focus));
        assert_eq!(fixture.text_input.borrow().toplevel, Some(one.id));

        // A click has the program type, which works only while the text field is in use. It types
        // something else if its second connection could be an input method as well.
        let click = || {
            fixture.compositor.pointer_motion(keys.id, 10.0, 20.0);
            fixture.compositor.pointer_button(BTN_LEFT, true);
            fixture.compositor.pointer_button(BTN_LEFT, false);
        };
        click();
        take_text_input(&fixture, &client, &["commit from beside", "done 1"]);

        // What the application starts by itself is no part of the input method.
        fixture.compositor.spawn_program(std::env::current_exe().unwrap(), [AS_ORDINARY]).unwrap();
        let ordinary = fixture.wait_for_toplevel("ordinary", |t| !t.views.is_empty());
        assert!(!ordinary.input_method);

        // With the second click the program ends the connection it types through. Its window stays
        // what it was, and what it connects with from then on is a client like any other. The shell
        // has the connection as well, and keeps it open.
        if through_shell {
            continue;
        }
        click();
        let late = fixture.wait_for_toplevel("late", |t| !t.views.is_empty());
        assert!(!late.input_method);
        fixture.compositor.activate(one.id);
        fixture.compositor.activate(keys.id);
        fixture.settle();
        assert!(client.log(|log| log.keyboard_focus));
    }
}

/// What the process does that the test above starts as an input method.
fn run_as_input_method_beside() {
    let fd: i32 = std::env::var("WAYLAND_SOCKET").expect("a connection").parse().expect("a file descriptor");
    // SAFETY: the descriptor was opened for this, and nobody else in this process knows it.
    let typist = Client::from_stream(unsafe { UnixStream::from_raw_fd(fd) });
    typist.run(|state, qh| state.add_input_method(qh));
    let socket = std::env::var("WAYLAND_DISPLAY").expect("a socket");
    let window = Client::connect(&socket);
    window.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    let wait_for_clicks = |count| {
        let clicks = |log: &client::Log| {
            log.pointer.iter().filter(|event| **event == PointerEvent::Button(BTN_LEFT, false)).count()
        };
        while window.is_connected() && window.log(clicks) < count {
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    wait_for_clicks(1);
    let is_offered = window.log(|log| log.globals.iter().any(|name| name == "zwp_input_method_manager_v2"));
    let text = if is_offered { "offered twice" } else { "from beside" };
    typist.run(move |state, _| {
        state.input_methods[0].commit_string(text.into());
        state.input_methods[0].commit(1);
    });
    wait_for_clicks(2);
    if !window.is_connected() {
        return;
    }
    typist.leave().join().unwrap();
    // As in `Fixture::disconnect()`: once it has answered the other client, the compositor knows.
    for answered in client::ask_all().0 {
        answered.recv().unwrap();
    }
    run_as_ordinary(&socket, "late");
}

/// The argument that makes this program one with a window and nothing else.
const AS_ORDINARY: &str = "--as-ordinary";

fn run_as_ordinary(socket: &str, title: &'static str) {
    let client = Client::connect(socket);
    client.run(move |state, qh| state.show(qh, title, 100, 100, RED));
    while client.is_connected() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn only_one_window_is_active() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    let is_active = |client: &Client| {
        client.log(|log| log.configures.last().is_some_and(|(_, _, states)| states.contains(&STATE_ACTIVATED)))
    };

    fixture.compositor.activate(one.id);
    fixture.wait_for_toplevel("one", |t| t.activated);
    fixture.wait("the first client to be told", || is_active(&first));
    // The configure comes before the enter of the keyboard, so the client may not have that yet.
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    // Time for the second client to be told what it should not be.
    fixture.settle();
    assert!(!is_active(&second));
    assert!(!second.log(|log| log.keyboard_focus));

    fixture.compositor.activate(two.id);
    fixture.wait_for_toplevel("two", |t| t.activated);
    fixture.wait_for_toplevel("one", |t| !t.activated);
    fixture.wait("the clients to be told", || is_active(&second) && !is_active(&first));
    fixture.wait("the keyboard focus to move", || {
        second.log(|log| log.keyboard_focus) && !first.log(|log| log.keyboard_focus)
    });

    // When the active window goes away, the one used before is active again.
    second.run(|state, _| state.close());
    fixture.wait_for_toplevel("one", |t| t.activated);
}

fn compositor_sizes_and_closes_windows() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;

    compositor.set_fullscreen(toplevel.id, true);
    compositor.resize(toplevel.id, 300.0, 250.0);
    let toplevel = fixture.wait_for_toplevel("one", |t| t.width == 300.0);
    assert_eq!(toplevel.height, 250.0);
    assert!(client.log(|log| log.configures.last().unwrap().2.contains(&STATE_FULLSCREEN)));

    // No size leaves it to the client again.
    compositor.set_fullscreen(toplevel.id, false);
    compositor.resize(toplevel.id, 0.0, 0.0);
    fixture.wait("the size to be left to the client", || {
        client
            .log(|log| log.configures.last().is_some_and(|c| (c.0, c.1) == (0, 0) && !c.2.contains(&STATE_FULLSCREEN)))
    });

    compositor.close(toplevel.id);
    fixture.wait("the client to be asked to close", || client.log(|log| log.close_requested));
}

fn client_asks_to_be_moved() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;

    compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    client.run(|state, _| state.start_move(0));
    fixture.wait_for_toplevel("one", |t| t.moving);
    // The UI drags the window now, and the client is not told about the pointer.
    fixture.wait("the pointer to leave", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));
    compositor.pointer_motion(toplevel.id, 50.0, 50.0);

    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.moving);
    fixture.settle();
    assert_eq!(client.log(|log| log.pointer.last().cloned()), Some(PointerEvent::Leave));

    // A move that no button press led to is ignored.
    client.run(|state, _| state.start_move(0));
    fixture.settle();
    assert!(!fixture.toplevel("one").unwrap().moving);
}

fn client_asks_to_be_resized() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    let id = toplevel.id;
    let has_state = |state: u32| client.log(|log| log.configures.last().is_some_and(|c| c.2.contains(&state)));

    // Without a button being down there is nothing to resize with.
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    fixture.settle();
    assert!(!fixture.toplevel("one").unwrap().resizing);

    compositor.pointer_motion(id, 190.0, 90.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.resizing);
    assert_eq!(toplevel.resize_edges, 10);
    fixture.wait("the pointer to leave", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));

    compositor.resize_drag(id, 20.0, 10.0);
    compositor.resize_drag(id, 50.0, 30.0);
    let toplevel = fixture.wait_for_toplevel("one", |t| t.width == 250.0);
    assert_eq!(toplevel.height, 130.0);
    assert!(has_state(STATE_RESIZING));

    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.resizing && t.resize_edges == 0);
    fixture.wait("the client to be told that it is over", || !has_state(STATE_RESIZING));
    compositor.resize_drag(id, 300.0, 300.0);
    fixture.settle();
    assert_eq!(fixture.toplevel("one").unwrap().width, 250.0);

    // By the top left corner, the window grows as the pointer goes up and left. The edges
    // stay known until the client has drawn in the last size.
    compositor.pointer_button(BTN_LEFT, true);
    client.run(|state, _| state.start_resize(ResizeEdge::TopLeft));
    fixture.wait_for_toplevel("one", |t| t.resizing && t.resize_edges == 5);
    compositor.resize_drag(id, -20.0, -10.0);
    compositor.pointer_button(BTN_LEFT, false);
    let toplevel = fixture.toplevel("one").unwrap();
    assert_eq!((toplevel.resizing, toplevel.resize_edges, toplevel.width), (false, 5, 250.0));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.resize_edges == 0);
    assert_eq!((toplevel.width, toplevel.height), (270.0, 140.0));
}

fn client_asks_to_be_maximized() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    let has_state = |state: u32| client.log(|log| log.configures.last().is_some_and(|c| c.2.contains(&state)));

    // The UI is told, and answers with the size that goes with it.
    client.run(|state, _| state.toplevel().set_maximized());
    fixture.wait_for_toplevel("one", |t| t.maximized);
    compositor.resize(toplevel.id, 640.0, 480.0);
    let sized = fixture.wait_for_toplevel("one", |t| t.width == 640.0);
    assert_eq!(sized.height, 480.0);
    assert!(has_state(STATE_MAXIMIZED));

    // Without an answer the client is told all the same.
    client.run(|state, _| state.toplevel().unset_maximized());
    fixture.wait_for_toplevel("one", |t| !t.maximized);
    fixture.wait("the client to be told", || !has_state(STATE_MAXIMIZED));

    client.run(|state, _| state.toplevel().set_fullscreen(None));
    fixture.wait_for_toplevel("one", |t| t.fullscreen);
    fixture.wait("the client to be told", || has_state(STATE_FULLSCREEN));
    client.run(|state, _| state.toplevel().unset_fullscreen());
    fixture.wait_for_toplevel("one", |t| !t.fullscreen);

    // The UI can do the same on its own.
    compositor.set_maximized(toplevel.id, true);
    fixture.wait_for_toplevel("one", |t| t.maximized);
    fixture.wait("the client to be told", || has_state(STATE_MAXIMIZED));

    // A window that is put aside is not the one keys go to anymore.
    compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    client.run(|state, _| state.toplevel().set_minimized());
    fixture.wait_for_toplevel("one", |t| t.minimized && !t.activated);
    fixture.wait("the keyboard focus to go", || !client.log(|log| log.keyboard_focus));
    compositor.activate(toplevel.id);
    fixture.wait_for_toplevel("one", |t| !t.minimized && t.activated);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
}

fn client_sets_the_cursor() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.wait("the pointer to enter", || client.log(|log| !log.pointer.is_empty()));

    client.run(|state, qh| state.set_cursor(qh, Some((16, BLUE, 3))));
    fixture.wait("the cursor image", || matches!(&*fixture.cursor.borrow(), Some(Cursor::Image { .. })));
    let Some(Cursor::Image { image, hotspot_x, hotspot_y, width, height }) = fixture.cursor.borrow().clone() else {
        unreachable!()
    };
    assert_eq!((hotspot_x, hotspot_y, width, height), (3.0, 3.0, 16.0, 16.0));
    let pixel = image.to_rgba8_premultiplied().unwrap().as_slice()[0];
    assert_eq!((pixel.r, pixel.g, pixel.b, pixel.a), (0, 0, 255, 255));

    client.run(|state, qh| state.set_cursor(qh, None));
    fixture.wait("the cursor to be hidden", || matches!(&*fixture.cursor.borrow(), Some(Cursor::Hidden)));

    // Away from the client, the pointer is nothing special anymore.
    fixture.compositor.pointer_leave();
    fixture.wait("the usual cursor", || matches!(&*fixture.cursor.borrow(), Some(Cursor::Named("default"))));
}

fn clients_draw_for_the_scale_of_the_output() {
    let fixture = Fixture::new();
    fixture.compositor.set_output_scale(2.0);
    let client = fixture.client();
    fixture.wait("the scale", || client.log(|log| log.output_scale == 2));

    // Twice the pixels are still the same size.
    client.run(|state, qh| {
        state.buffer_scale = 2;
        state.show(qh, "one", 200, 100, RED);
    });
    let toplevel = fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    assert_eq!((toplevel.width, toplevel.height), (200.0, 100.0));
    let view = &toplevel.views[0];
    assert_eq!((view.width, view.height), (200.0, 100.0));
    let size = view.image.size();
    assert_eq!((size.width, size.height), (400, 200));

    fixture.compositor.set_output_scale(1.0);
    fixture.wait("the scale", || client.log(|log| log.output_scale == 1));
}

fn clipboard_goes_from_client_to_client() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);

    // Copying is for the client that has the keyboard.
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    first.run(|state, qh| state.copy(qh, "from one"));
    fixture.settle();

    // The selection is offered to whoever gets the keyboard next.
    fixture.compositor.activate(two.id);
    fixture.wait("the text to arrive", || second.log(|log| !log.clipboard.is_empty()));
    assert_eq!(second.log(|log| log.clipboard.clone()), ["from one"]);
}

fn primary_selection_goes_from_client_to_client() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);

    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    first.run(|state, qh| state.select(qh, "selected in one"));
    fixture.settle();

    fixture.compositor.activate(two.id);
    fixture.wait("the text to arrive", || second.log(|log| !log.primary.is_empty()));
    assert_eq!(second.log(|log| log.primary.clone()), ["selected in one"]);
    // It is not the clipboard.
    assert!(second.log(|log| log.clipboard.is_empty()));
}

fn text_is_dragged_from_window_to_window() {
    let fixture = Fixture::new();
    let (source, one) = fixture.client_with_window("one", 200, 100, RED);
    let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let compositor = &fixture.compositor;

    compositor.pointer_motion(one.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || source.log(|log| log.pointer.len() == 2));
    source.run(|state, qh| state.start_drag(qh, "dragged"));

    // Over its own window first, where it could be dropped as well.
    // The pointer is the drag's while it lasts.
    fixture.wait("the drag to begin", || source.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));
    compositor.pointer_motion(one.id, 30.0, 40.0);
    compositor.pointer_motion(one.id, 35.0, 45.0);
    fixture.wait("the drag over the source", || source.log(|log| log.drag.len() == 2));
    assert_eq!(source.log(|log| log.drag.clone()), ["enter 30 40", "motion 35 45"]);

    // A UI keeps reporting the pointer to the window the button went down in. With the
    // items at these places, 350 60 in the first window is 50 60 in the second.
    compositor.set_item_position(one.id, 0.0, 0.0);
    compositor.set_item_position(two.id, 300.0, 0.0);
    compositor.pointer_motion(one.id, 350.0, 60.0);
    fixture.wait("the drag to change windows", || source.log(|log| log.drag.last().is_some_and(|d| d == "leave")));
    fixture.wait("the drag over the target", || target.log(|log| !log.drag.is_empty()));
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60"]);
    // The target answers the enter by saying that it takes the text. A drop before the
    // compositor has heard that is a drag that was cancelled.
    fixture.settle();

    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || target.log(|log| !log.dropped.is_empty()));
    assert_eq!(target.log(|log| log.dropped.clone()), ["dragged"]);
    // The drag is over for the target once it got the drop.
    fixture.wait("the drag to end", || target.log(|log| log.drag.last().is_some_and(|d| d == "leave")));
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "drop", "leave"]);
}

/// A window that drags text, and two that lie on top of each other where it is dragged to.
struct OverlappingTargets {
    fixture: Fixture,
    source: Client,
    one: Toplevel,
    first: Client,
    two: Toplevel,
    second: Client,
    three: Toplevel,
    /// Where the pointer was moved to last, in the window of the first one.
    x: std::cell::Cell<f32>,
}

impl OverlappingTargets {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (first, two) = fixture.client_with_window("two", 200, 100, BLUE);
        let (second, three) = fixture.client_with_window("three", 200, 100, BLUE);
        let x = std::cell::Cell::new(350.0);
        Self { fixture, source, one, first, two, second, three, x }
    }

    /// Starts to drag from the first window, with the other two at the same place.
    fn start_drag(&self) {
        let compositor = &self.fixture.compositor;
        compositor.set_item_position(self.one.id, 0.0, 0.0);
        compositor.set_item_position(self.two.id, 300.0, 0.0);
        compositor.set_item_position(self.three.id, 300.0, 0.0);
        compositor.pointer_motion(self.one.id, 10.0, 10.0);
        compositor.pointer_button(BTN_LEFT, true);
        self.fixture.wait("the button", || self.source.log(|log| log.pointer.len() == 2));
        self.source.run(|state, qh| state.start_drag(qh, "dragged"));
        self.fixture
            .wait("the drag to begin", || self.source.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));
    }

    /// Moves what is dragged over the two, and expects it to be over one of them.
    fn expect_drag_over(&self, title: &str) {
        let (over, other) = match title {
            "two" => (&self.first, &self.second),
            _ => (&self.second, &self.first),
        };
        let is_over = |client: &Client| client.log(|log| log.drag.last().is_some_and(|d| d != "leave"));
        let heard = over.log(|log| log.drag.len());
        self.x.set(self.x.get() + 1.0);
        self.fixture.compositor.pointer_motion(self.one.id, self.x.get(), 60.0);
        self.fixture.wait(&format!("the drag over {title:?}"), || {
            over.log(|log| log.drag.len() > heard) && is_over(over) && !is_over(other)
        });
    }
}

fn drag_goes_by_the_stacking_of_items() {
    let targets = OverlappingTargets::new();
    let (compositor, two, three) = (&targets.fixture.compositor, targets.two.id, targets.three.id);
    compositor.activate(two);
    compositor.activate(three);
    targets.start_drag();

    // Nothing is told: the one that was activated last.
    targets.expect_drag_over("three");
    // One that is told about is above one that is not, however low it is.
    compositor.set_item_stacking(two, i32::MIN);
    targets.expect_drag_over("two");
    compositor.set_item_stacking(three, 1);
    targets.expect_drag_over("three");
    compositor.set_item_stacking(two, 2);
    targets.expect_drag_over("two");
    // Of two that are equally high, the one that was activated last again.
    compositor.set_item_stacking(three, 2);
    targets.expect_drag_over("three");
    compositor.set_item_stacking(two, 3);
    targets.expect_drag_over("two");

    // The drop goes where the drag is.
    targets.fixture.settle();
    compositor.pointer_button(BTN_LEFT, false);
    targets.fixture.wait("the drop", || targets.first.log(|log| !log.dropped.is_empty()));
    assert!(targets.second.log(|log| log.dropped.is_empty()));
}

fn stacking_order_replaces_what_was_told() {
    let targets = OverlappingTargets::new();
    let (compositor, two, three) = (&targets.fixture.compositor, targets.two.id, targets.three.id);
    compositor.activate(three);
    compositor.activate(two);
    targets.start_drag();

    compositor.set_stacking_order(&[two, three]);
    targets.expect_drag_over("three");
    compositor.set_stacking_order(&[three, two]);
    targets.expect_drag_over("two");
    // What was told about a window that is left out is forgotten.
    compositor.set_item_stacking(two, 100);
    compositor.set_stacking_order(&[three]);
    targets.expect_drag_over("three");
    compositor.set_stacking_order(&[]);
    targets.expect_drag_over("two");
}

fn stacking_of_unknown_toplevels_does_no_harm() {
    let targets = OverlappingTargets::new();
    let (compositor, two, three) = (&targets.fixture.compositor, targets.two.id, targets.three.id);
    compositor.set_stacking_order(&[1000, three, u32::MAX, two]);
    compositor.set_item_stacking(1000, 5);
    compositor.activate(three);
    targets.start_drag();
    targets.expect_drag_over("two");

    // Nothing is kept for an id that is not a toplevel yet: the window that gets it later
    // is one nothing was told about.
    compositor.set_stacking_order(&[]);
    let next = three + 1;
    compositor.set_item_stacking(next, 10);
    let (_late, four) = targets.fixture.client_with_window("four", 200, 100, RED);
    assert_eq!(four.id, next);
    compositor.set_item_position(four.id, 300.0, 0.0);
    compositor.set_item_stacking(two, 0);
    targets.expect_drag_over("two");
}

/// Has a client drag something with an icon of 40x20, from 10 10 in its window. Returns when
/// the UI knows the icon.
fn drag_with_icon(fixture: &Fixture, client: &Client, toplevel: &Toplevel) {
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Button(BTN_LEFT, true))));
    client.run(|state, qh| state.start_drag_with_icon(qh, "dragged", 40, 20, BLUE));
    fixture.wait("the icon", || fixture.drag.borrow().icon.is_some());
}

/// Offset and size of the icon that is shown.
fn drag_icon_geometry(fixture: &Fixture) -> Option<(f32, f32, f32, f32)> {
    fixture.drag.borrow().icon.as_ref().map(|icon| (icon.offset_x, icon.offset_y, icon.width, icon.height))
}

fn drag_icon_is_shown() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.set_item_position(toplevel.id, 100.0, 50.0);
    assert!(!fixture.drag.borrow().active);
    // The callback of the window itself is not the one of the icon.
    fixture.wait("the frame callback of the window", || client.log(|log| log.frames >= 1));
    fixture.settle();
    let frames = client.log(|log| log.frames);
    drag_with_icon(&fixture, &client, &toplevel);

    // At the pointer, which has not moved since the drag began.
    let drag = fixture.drag.borrow().clone();
    assert!(drag.active);
    assert_eq!(drag.position, Some((110.0, 60.0)));
    assert_eq!(drag_icon_geometry(&fixture), Some((0.0, 0.0, 40.0, 20.0)));
    let pixel = drag.icon.unwrap().image.to_rgba8_premultiplied().unwrap().as_slice()[0];
    assert_eq!((pixel.r, pixel.g, pixel.b, pixel.a), (0, 0, 255, 255));
    // An icon can be animated like anything else.
    fixture.wait("a frame callback for the icon", || client.log(|log| log.frames > frames));

    // Without content there is nothing to show, but the drag goes on.
    client.run(|state, _| state.remove_drag_icon(false));
    fixture.wait("the icon to go", || fixture.drag.borrow().icon.is_none());
    assert!(fixture.drag.borrow().active);
    client.run(|state, qh| state.paint_drag_icon(qh, (0, 0), 30, 30, RED));
    fixture.wait("the icon to come back", || drag_icon_geometry(&fixture) == Some((0.0, 0.0, 30.0, 30.0)));
    client.run(|state, _| state.remove_drag_icon(true));
    fixture.wait("the icon to go", || fixture.drag.borrow().icon.is_none());
    assert!(fixture.drag.borrow().active);
}

fn drag_icon_is_moved_by_its_client() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    drag_with_icon(&fixture, &client, &toplevel);

    // Every commit moves it from where it was.
    client.run(|state, qh| state.paint_drag_icon(qh, (-5, -7), 40, 20, BLUE));
    fixture.wait("the offset", || drag_icon_geometry(&fixture) == Some((-5.0, -7.0, 40.0, 20.0)));
    client.run(|state, qh| state.paint_drag_icon(qh, (2, -3), 50, 25, BLUE));
    fixture.wait("the next offset", || drag_icon_geometry(&fixture) == Some((-3.0, -10.0, 50.0, 25.0)));
    client.run(|state, qh| state.paint_drag_icon(qh, (0, 0), 60, 30, BLUE));
    fixture.wait("the same offset", || drag_icon_geometry(&fixture) == Some((-3.0, -10.0, 60.0, 30.0)));

    // There is no way to get it beyond what a number holds.
    for size in [10, 11] {
        client.run(move |state, qh| state.paint_drag_icon(qh, (i32::MAX, i32::MIN), size, size, BLUE));
        fixture.wait("the icon", || drag_icon_geometry(&fixture).is_some_and(|(.., height)| height == size as f32));
    }
    let limits = (i32::MAX as f32, i32::MIN as f32, 11.0, 11.0);
    assert_eq!(drag_icon_geometry(&fixture), Some(limits));

    // The next drag starts at the pointer again.
    fixture.compositor.pointer_button(BTN_LEFT, false);
    drag_with_icon(&fixture, &client, &toplevel);
    assert_eq!(drag_icon_geometry(&fixture), Some((0.0, 0.0, 40.0, 20.0)));
}

fn drag_icon_follows_the_pointer_across_windows() {
    let fixture = Fixture::new();
    let (source, one) = fixture.client_with_window("one", 200, 100, RED);
    let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let compositor = &fixture.compositor;
    compositor.set_item_position(one.id, 20.0, 30.0);
    compositor.set_item_position(two.id, 300.0, 40.0);

    // Nobody needs to know where the pointer is without a drag.
    compositor.pointer_motion(one.id, 5.0, 5.0);
    assert_eq!(fixture.drag.borrow().position, None);
    drag_with_icon(&fixture, &source, &one);
    let position = || fixture.drag.borrow().position;
    assert_eq!(position(), Some((30.0, 40.0)));

    // All reported to the window the button went down in: over that window, over nothing,
    // over the other window.
    compositor.pointer_motion(one.id, 50.0, 60.0);
    assert_eq!(position(), Some((70.0, 90.0)));
    compositor.pointer_motion(one.id, 230.0, 60.0);
    assert_eq!(position(), Some((250.0, 90.0)));
    compositor.pointer_motion(one.id, 350.0, 60.0);
    assert_eq!(position(), Some((370.0, 90.0)));
    fixture.wait("the drag over the target", || target.log(|log| !log.drag.is_empty()));
    assert_eq!(target.log(|log| log.drag.clone()), ["enter 70 50"]);
    // The icon stays what it is through all of that.
    assert_eq!(drag_icon_geometry(&fixture), Some((0.0, 0.0, 40.0, 20.0)));
    fixture.settle();

    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || target.log(|log| !log.dropped.is_empty()));
    let drag = fixture.drag.borrow().clone();
    assert!(!drag.active && drag.icon.is_none());
    compositor.pointer_motion(one.id, 10.0, 10.0);
    assert_eq!(position(), Some((370.0, 90.0)));
}

fn drag_icon_goes_when_the_drag_is_over() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.set_item_position(toplevel.id, 0.0, 0.0);

    // Dropped where nobody takes it.
    drag_with_icon(&fixture, &client, &toplevel);
    fixture.compositor.pointer_motion(toplevel.id, 500.0, 500.0);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    let drag = fixture.drag.borrow().clone();
    assert!(!drag.active && drag.icon.is_none());
    // What the client still draws into the icon does not bring it back.
    client.run(|state, qh| state.paint_drag_icon(qh, (0, 0), 30, 30, RED));
    fixture.settle();
    assert!(fixture.drag.borrow().icon.is_none());

    // The client disappears in the middle of a drag.
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    drag_with_icon(&fixture, &client, &toplevel);
    drop(client);
    fixture.wait("the icon to go", || fixture.drag.borrow().icon.is_none());
    fixture.compositor.pointer_button(BTN_LEFT, false);
    assert!(!fixture.drag.borrow().active);
}

fn drag_icon_counts_towards_the_limit_of_shared_memory() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 20, 20, RED);
    drag_with_icon(&fixture, &client, &toplevel);

    // The icon is the larger one of the two, there is room for the window only.
    fixture.compositor.set_shm_memory_limit(2000);
    assert!(fixture.drag.borrow().icon.is_none());
    assert_eq!(fixture.refusals.borrow().last().map(|r| r.reason), Some(RefusalReason::MemoryLimit));
    assert!(fixture.toplevel("one").is_some());
    fixture.compositor.set_shm_memory_limit(1 << 20);
    assert_eq!(drag_icon_geometry(&fixture), Some((0.0, 0.0, 40.0, 20.0)));
}

fn keys_are_released_when_the_keyboard_goes_elsewhere() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    let compositor = &fixture.compositor;

    compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    compositor.key("a", true);
    // Another window becomes the active one while the key is down.
    compositor.activate(two.id);
    fixture.wait("the keyboard focus to move", || second.log(|log| log.keyboard_focus));
    // The two clients learn about it independently of each other.
    fixture.wait("the key to be released", || first.log(|log| log.keys.len() == 2));
    assert_eq!(first.log(|log| log.keys.clone()), [(KEY_A, true), (KEY_A, false)]);
    compositor.key("a", false);

    // The same when the UI takes the keyboard for itself.
    compositor.key("a", true);
    compositor.release_keys();
    compositor.key("a", false);
    fixture.wait("the keys", || second.log(|log| log.keys.len() == 2));
    fixture.settle();
    assert_eq!(second.log(|log| log.keys.clone()), [(KEY_A, true), (KEY_A, false)]);
}

fn activating_a_window_that_is_gone_changes_nothing() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 100, 100, RED);
    let compositor = &fixture.compositor;
    compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));

    // What a UI does when it acts on a toplevel that went away in the meantime.
    compositor.activate(toplevel.id + 1000);
    fixture.settle();
    assert!(fixture.toplevel("one").unwrap().activated);
    assert!(client.log(|log| log.keyboard_focus));
    compositor.key("a", true);
    compositor.key("a", false);
    fixture.wait("the keys", || client.log(|log| log.keys.len() == 2));
}

/// A window that has the keyboard, and one that another client wants to be activated.
struct Handover {
    fixture: Fixture,
    first: Client,
    one: Toplevel,
    second: Client,
    two: Toplevel,
}

impl Handover {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        let handover = Self { fixture, first, one, second, two };
        handover.activate_first();
        handover
    }

    fn activate_first(&self) {
        self.fixture.compositor.activate(self.one.id);
        self.fixture.wait_for_toplevel("one", |t| t.activated);
        self.fixture.wait("the keyboard focus", || {
            self.first.log(|log| log.keyboard_focus) && !self.second.log(|log| log.keyboard_focus)
        });
    }

    /// Presses the button in the first window and keeps it down.
    fn press_in_first(&self) {
        self.fixture.compositor.pointer_motion(self.one.id, 10.0, 10.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        let pressed = PointerEvent::Button(BTN_LEFT, true);
        self.fixture.wait("the button", || self.first.log(|log| log.pointer.contains(&pressed)));
    }

    /// The token a client gets with a serial it picks. It always gets one.
    fn token(&self, client: &Client, serial: impl FnOnce(&client::State) -> Option<u32> + Send + 'static) -> String {
        let count = client.log(|log| log.activation_tokens.len());
        client.run(move |state, qh| {
            let serial = serial(state);
            state.request_activation_token(qh, serial);
        });
        self.fixture.wait("a token", || client.log(|log| log.activation_tokens.len() > count));
        let token = client.log(|log| log.activation_tokens.last().cloned().unwrap());
        assert!(!token.is_empty());
        token
    }

    /// A token that hands over the focus.
    fn valid_token(&self) -> String {
        self.token(&self.first, |state| Some(state.keyboard_serial))
    }

    fn activate_second(&self, token: String) {
        self.second.run(move |state, _| state.activate(token));
    }

    fn expect_second_active(&self) {
        self.fixture.wait_for_toplevel("two", |t| t.activated && !t.minimized);
        self.fixture.wait_for_toplevel("one", |t| !t.activated);
        self.fixture.wait("the keyboard focus to move", || {
            self.second.log(|log| log.keyboard_focus) && !self.first.log(|log| log.keyboard_focus)
        });
    }

    fn expect_first_active(&self) {
        self.fixture.settle();
        assert!(self.fixture.toplevel("one").unwrap().activated);
        assert!(!self.fixture.toplevel("two").unwrap().activated);
        assert!(self.first.log(|log| log.keyboard_focus));
        assert!(!self.second.log(|log| log.keyboard_focus));
    }
}

fn activation_token_hands_over_the_focus() {
    let handover = Handover::new();
    let token = handover.valid_token();
    handover.activate_second(token);
    handover.expect_second_active();

    // The serial of a button is as good as that of the focus.
    handover.activate_first();
    handover.press_in_first();
    handover.fixture.compositor.pointer_button(BTN_LEFT, false);
    let token = handover.token(&handover.first, |state| Some(state.button_serial()));
    handover.activate_second(token);
    handover.expect_second_active();
}

fn activation_token_brings_back_a_minimized_toplevel() {
    let handover = Handover::new();
    handover.fixture.compositor.set_minimized(handover.two.id, true);
    handover.fixture.wait_for_toplevel("two", |t| t.minimized);
    let token = handover.valid_token();
    handover.activate_second(token);
    handover.expect_second_active();
}

fn activation_token_needs_the_focus() {
    let handover = Handover::new();
    // A click in a window that does not get the keyboard for it: the serial is a recent one.
    handover.fixture.compositor.pointer_motion(handover.two.id, 10.0, 10.0);
    handover.fixture.compositor.pointer_button(BTN_LEFT, true);
    handover.fixture.compositor.pointer_button(BTN_LEFT, false);
    handover.fixture.wait("the button", || handover.second.log(|log| log.pointer.len() == 3));
    let token = handover.token(&handover.second, |state| Some(state.button_serial()));
    handover.activate_second(token);
    handover.expect_first_active();

    // Nor does it help to have had the keyboard when nobody has it anymore.
    let compositor = &handover.fixture.compositor;
    compositor.set_minimized(handover.two.id, true);
    compositor.set_minimized(handover.one.id, true);
    handover.fixture.wait("the keyboard focus to go", || !handover.first.log(|log| log.keyboard_focus));
    let token = handover.valid_token();
    handover.activate_second(token);
    handover.fixture.settle();
    assert!(handover.fixture.toplevel("two").unwrap().minimized);
    assert!(!handover.second.log(|log| log.keyboard_focus));
}

fn activation_token_needs_a_serial_of_the_client() {
    let handover = Handover::new();
    let token = handover.token(&handover.first, |_| None);
    handover.activate_second(token);
    handover.expect_first_active();

    // Made up ones, and one from the future.
    for serial in [0, u32::MAX, u32::MAX / 2] {
        let token = handover.token(&handover.first, move |_| Some(serial));
        handover.activate_second(token);
    }
    let token = handover.token(&handover.first, |state| Some(state.keyboard_serial + 10_000));
    handover.activate_second(token);
    handover.expect_first_active();

    // One from before the keyboard was elsewhere.
    let (sender, receiver) = std::sync::mpsc::channel();
    handover.first.run(move |state, _| sender.send(state.keyboard_serial).unwrap());
    // The client may be waiting for the compositor, which runs on this thread.
    let old = std::cell::Cell::new(0);
    handover.fixture.wait("the serial", || receiver.try_recv().map(|serial| old.set(serial)).is_ok());
    let old = old.get();
    handover.fixture.compositor.activate(handover.two.id);
    handover.expect_second_active();
    handover.activate_first();
    let token = handover.token(&handover.first, move |_| Some(old));
    handover.activate_second(token);
    handover.expect_first_active();
}

fn activation_token_works_once() {
    let handover = Handover::new();
    let token = handover.valid_token();
    handover.activate_second(token.clone());
    handover.expect_second_active();
    handover.activate_first();
    handover.activate_second(token);
    handover.expect_first_active();
}

fn activation_token_that_is_invented_does_nothing() {
    let handover = Handover::new();
    // There is a valid one, which is not the one that is used.
    let token = handover.valid_token();
    handover.activate_second("invented".into());
    handover.activate_second(String::new());
    handover.activate_second(token.to_lowercase() + "x");
    handover.expect_first_active();
}

fn activation_tokens_are_limited_in_number() {
    let handover = Handover::new();
    let first = handover.valid_token();
    let mut last = String::new();
    for _ in 0..32 {
        last = handover.valid_token();
    }
    handover.activate_second(first);
    handover.expect_first_active();
    handover.activate_second(last);
    handover.expect_second_active();
}

fn activation_token_waits_for_the_window_to_show() {
    let handover = Handover::new();
    let token = handover.valid_token();
    // What a program that was started with a token does, except that it takes its time to
    // draw. Until then the keyboard stays where it is.
    let third = handover.fixture.client();
    third.run(move |state, qh| {
        state.show(qh, "three", 100, 100, BLUE);
        state.withhold_content();
        state.activate(token);
    });
    handover.fixture.wait("a configure", || third.log(|log| !log.configures.is_empty()));
    handover.expect_first_active();
    third.run(|state, qh| state.paint(qh, 100, 100, BLUE));
    handover.fixture.wait_for_toplevel("three", |t| t.activated);
    handover.fixture.wait("the keyboard focus", || third.log(|log| log.keyboard_focus));
}

fn activation_token_does_not_end_the_grab_of_a_popup() {
    let handover = Handover::new();
    handover.press_in_first();
    handover.fixture.compositor.pointer_button(BTN_LEFT, false);
    handover.first.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    handover.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let token = handover.token(&handover.first, |state| Some(state.button_serial()));
    handover.activate_second(token);
    handover.expect_first_active();
    assert_eq!(handover.fixture.toplevel("one").unwrap().views.len(), 2);

    // Without any input in between.
    handover.first.run(|state, _| state.close_popup());
    handover.fixture.wait_for_toplevel("two", |t| t.activated);
    // The first client is not told that the keyboard left a surface it has destroyed.
    handover.fixture.wait("the keyboard focus", || handover.second.log(|log| log.keyboard_focus));
    handover.fixture.compositor.key("a", true);
    handover.fixture.compositor.key("a", false);
    handover.fixture.wait("the keys", || handover.second.log(|log| log.keys.len() == 2));
}

fn activation_token_does_not_end_a_move_or_resize() {
    let handover = Handover::new();
    let compositor = &handover.fixture.compositor;
    handover.press_in_first();
    let token = handover.valid_token();
    handover.first.run(|state, _| state.start_move(0));
    handover.fixture.wait_for_toplevel("one", |t| t.moving);
    handover.activate_second(token);
    handover.expect_first_active();
    assert!(handover.fixture.toplevel("one").unwrap().moving);
    compositor.pointer_button(BTN_LEFT, false);
    handover.expect_second_active();

    handover.activate_first();
    let token = handover.valid_token();
    compositor.pointer_button(BTN_LEFT, true);
    handover.first.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    handover.fixture.wait_for_toplevel("one", |t| t.resizing);
    handover.activate_second(token);
    handover.expect_first_active();
    compositor.resize_drag(handover.one.id, 50.0, 30.0);
    handover.fixture.wait_for_toplevel("one", |t| t.resizing && t.width == 250.0);
    compositor.pointer_button(BTN_LEFT, false);
    handover.expect_second_active();
}

fn activation_token_does_not_end_a_drag() {
    let handover = Handover::new();
    let compositor = &handover.fixture.compositor;
    let token = handover.valid_token();
    handover.press_in_first();
    handover.first.run(|state, qh| state.start_drag(qh, "dragged"));
    let left = || handover.first.log(|log| log.pointer.last() == Some(&PointerEvent::Leave));
    handover.fixture.wait("the drag to begin", left);
    handover.activate_second(token);
    handover.expect_first_active();

    compositor.pointer_motion(handover.two.id, 20.0, 20.0);
    handover.fixture.wait("the drag over the target", || handover.second.log(|log| !log.drag.is_empty()));
    // As in `text_is_dragged_from_window_to_window`.
    handover.fixture.settle();
    compositor.pointer_button(BTN_LEFT, false);
    handover.fixture.wait("the drop", || handover.second.log(|log| !log.dropped.is_empty()));
    handover.expect_second_active();
}

fn last_window_takes_the_keyboard_with_it() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let compositor = &fixture.compositor;
    compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));

    // The only window goes away while a key is down.
    compositor.key("a", true);
    fixture.wait("the key", || first.log(|log| log.keys.len() == 1));
    first.run(|state, _| state.close());
    fixture.wait("the toplevel to be removed", || fixture.toplevel("one").is_none());

    // The key is not down for whoever comes next: it can be pressed.
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    fixture.settle();
    assert!(!second.log(|log| log.keyboard_focus));
    compositor.activate(two.id);
    fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
    compositor.key("a", true);
    compositor.key("a", false);
    fixture.wait("the keys", || second.log(|log| log.keys.len() == 2));
    assert_eq!(second.log(|log| log.keys.clone()), [(KEY_A, true), (KEY_A, false)]);
}

fn button_reported_twice_is_down_once() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;

    compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() >= 2));
    client.run(|state, _| state.start_move(0));
    fixture.wait_for_toplevel("one", |t| t.moving);

    // One release ends the move, and a second one is not passed on.
    compositor.pointer_button(BTN_LEFT, false);
    fixture.wait_for_toplevel("one", |t| !t.moving);
    compositor.pointer_motion(toplevel.id, 20.0, 20.0);
    compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    let buttons: Vec<_> =
        client.log(|log| log.pointer.iter().filter(|e| matches!(e, PointerEvent::Button(..))).cloned().collect());
    assert_eq!(buttons, [PointerEvent::Button(BTN_LEFT, true)]);
}

fn client_with_an_impossible_buffer_is_disconnected() {
    let fixture = Fixture::new();
    let (bad, _) = fixture.client_with_window("bad", 200, 100, RED);
    let (good, toplevel) = fixture.client_with_window("good", 200, 100, BLUE);

    // Rows that are shorter than the width needs never make it to a buffer: the client
    // is gone, and its window with it.
    bad.run(|state, qh| state.paint_with_short_rows(qh, 200, 100));
    fixture.wait("the toplevel to be removed", || fixture.toplevel("bad").is_none());

    // Everybody else is served as before.
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.wait("the pointer to enter", || good.log(|log| !log.pointer.is_empty()));
    good.run(|state, qh| state.paint(qh, 120, 80, RED));
    fixture.wait_for_toplevel("good", |t| t.width == 120.0);
}

fn subsurface_is_a_view_of_its_window() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);

    client.run(|state, qh| state.add_subsurface(qh, 30, 40, 50, 20, BLUE));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    // On top of the window, where the client put it, and not a popup.
    let view = &toplevel.views[1];
    assert_eq!((view.x, view.y, view.width, view.height, view.popup), (30.0, 40.0, 50.0, 20.0, false));
    let pixel = view.image.to_rgba8_premultiplied().unwrap().as_slice()[0];
    assert_eq!((pixel.r, pixel.g, pixel.b), (0, 0, 255));
    assert_eq!((toplevel.width, toplevel.height), (200.0, 100.0));
}

fn single_pixel_window_has_the_size_of_its_viewport() {
    let fixture = Fixture::new();
    let client = fixture.client();
    client.run(|state, qh| {
        state.single_pixel = true;
        // Channels that differ, to notice if they get mixed up.
        state.show(qh, "one", 200, 100, 0xff336699);
    });
    let toplevel = fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    assert_eq!((toplevel.width, toplevel.height), (200.0, 100.0));
    let view = &toplevel.views[0];
    assert_eq!((view.x, view.y, view.width, view.height), (0.0, 0.0, 200.0, 100.0));
    assert_eq!((view.image.size().width, view.image.size().height), (1, 1));
    assert_eq!(color_of(&toplevel), 0xff336699);

    // A commit without a new buffer keeps the image.
    client.run(|state, _| state.set_title("renamed"));
    let renamed = fixture.wait_for_toplevel("renamed", |_| true);
    assert!(renamed.views[0].image == toplevel.views[0].image);

    // Another buffer replaces it, and the compositor gives the old one back.
    client.run(|state, qh| state.paint(qh, 120, 80, BLUE));
    let toplevel = fixture.wait_for_toplevel("renamed", |t| t.width == 120.0);
    assert_eq!(toplevel.height, 80.0);
    assert_eq!(color_of(&toplevel), BLUE);
    fixture.wait("the buffer to be released", || client.log(|log| log.single_pixel_releases >= 1));
}

fn single_pixel_subsurface_stays_premultiplied() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);

    // Red at half opacity.
    client.run(|state, qh| state.add_single_pixel_subsurface(qh, 30, 40, 50, 20, 0x80800000));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let view = &toplevel.views[1];
    assert_eq!((view.x, view.y, view.width, view.height), (30.0, 40.0, 50.0, 20.0));
    let pixel = view.image.to_rgba8_premultiplied().unwrap().as_slice()[0];
    assert_eq!((pixel.r, pixel.g, pixel.b, pixel.a), (0x80, 0, 0, 0x80));
}

fn single_pixel_buffer_frees_shared_memory() {
    let fixture = Fixture::new();
    // Room for one window of 100x100 with 4 bytes per pixel, and a bit.
    fixture.compositor.set_shm_memory_limit(50_000);
    let (first, _) = fixture.client_with_window("one", 100, 100, RED);
    let second = fixture.client();
    second.run(|state, qh| state.show(qh, "two", 100, 100, BLUE));
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    assert!(fixture.toplevel("two").is_none());

    // The first window stays as large as it was, without its copy: the second shows up.
    first.run(|state, qh| {
        state.single_pixel = true;
        state.paint(qh, 100, 100, BLUE);
    });
    fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    let one = fixture.wait_for_toplevel("one", |t| !t.views.is_empty() && color_of(t) == BLUE);
    assert_eq!((one.width, one.height), (100.0, 100.0));

    // A single pixel needs no room, even if there is none.
    fixture.compositor.set_shm_memory_limit(0);
    fixture.wait("the second window to go", || fixture.toplevel("two").is_none());
    assert!(fixture.toplevel("one").is_some());
}

fn popup_is_a_view_that_takes_the_pointer() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);

    // A menu that sticks out of the window at the bottom.
    client.run(|state, qh| state.open_popup(qh, 150, 80, 100, 60, BLUE));
    let with_popup = fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let view = &with_popup.views[1];
    assert_eq!((view.x, view.y, view.width, view.height, view.popup), (150.0, 80.0, 100.0, 60.0, true));
    // The window is as large as it was, the area that takes the pointer covers both.
    assert_eq!((with_popup.width, with_popup.height), (200.0, 100.0));
    assert_eq!(
        (with_popup.input_x, with_popup.input_y, with_popup.input_width, with_popup.input_height),
        (0.0, 0.0, 250.0, 140.0)
    );

    // Outside of the window, on the popup: positions are relative to the popup.
    fixture.compositor.pointer_motion(toplevel.id, 220.0, 120.0);
    fixture.wait("the pointer to enter", || client.log(|log| !log.pointer.is_empty()));
    assert_eq!(client.log(|log| log.pointer.clone()), [PointerEvent::Enter(70.0, 40.0)]);
}

fn decoration_follows_what_was_agreed() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    // A client that does not know the protocol decorates itself.
    assert!(!toplevel.server_decorated);

    // Asked who is to decorate, the compositor says it is the UI.
    client.run(|state, qh| state.set_decoration(qh, None));
    fixture.wait_for_toplevel("one", |t| t.server_decorated);

    // The client can insist on either, while its window is shown.
    client.run(|state, qh| state.set_decoration(qh, Some(true)));
    fixture.wait_for_toplevel("one", |t| !t.server_decorated);
    client.run(|state, qh| state.set_decoration(qh, Some(false)));
    fixture.wait_for_toplevel("one", |t| t.server_decorated);
}

fn buffer_that_is_too_large_is_not_shown() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);

    // Wider than anything that gets copied. The client may have it, it is just not shown,
    // and the UI is told why, once.
    let id = fixture.toplevel("one").unwrap().id;
    client.run(|state, qh| state.paint(qh, 20000, 4, RED));
    fixture.wait("the toplevel to be removed", || fixture.toplevel("one").is_none());
    client.run(|state, qh| state.paint(qh, 20000, 4, BLUE));
    fixture.settle();
    assert_eq!(*fixture.refusals.borrow(), [BufferRefusal { toplevel: Some(id), reason: RefusalReason::TooLarge }]);

    client.run(|state, qh| state.paint(qh, 200, 100, BLUE));
    let toplevel = fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    assert_eq!(color_of(&toplevel), BLUE);
}

fn shared_memory_of_all_clients_is_limited() {
    let fixture = Fixture::new();
    // Room for one window of 100x100 with 4 bytes per pixel, and a bit.
    fixture.compositor.set_shm_memory_limit(50_000);
    let (first, _) = fixture.client_with_window("one", 100, 100, RED);

    // Each buffer is small enough on its own, together they are too much: the second
    // window is not shown, the first one is not touched, and the UI is told.
    let second = fixture.client();
    second.run(|state, qh| state.show(qh, "two", 100, 100, BLUE));
    fixture.wait("the refusal", || !fixture.refusals.borrow().is_empty());
    assert_eq!(fixture.refusals.borrow()[0].reason, RefusalReason::MemoryLimit);
    fixture.settle();
    assert!(fixture.toplevel("two").is_none());
    assert_eq!(color_of(&fixture.toplevel("one").unwrap()), RED);

    // Redrawing in the size it has replaces what a surface holds, which always fits.
    first.run(|state, qh| state.paint(qh, 100, 100, BLUE));
    fixture.wait_for_toplevel("one", |t| color_of(t) == BLUE);

    // When the first window is gone, there is room for the second, which shows up
    // without its client doing anything.
    first.run(|state, _| state.close());
    fixture.wait("the toplevel to be removed", || fixture.toplevel("one").is_none());
    fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
}

fn limit_of_shared_memory_can_be_changed() {
    let fixture = Fixture::new();
    let (_small, _) = fixture.client_with_window("small", 50, 50, RED);
    let (_large, _) = fixture.client_with_window("large", 100, 100, BLUE);
    let compositor = &fixture.compositor;

    // With room for the small window only, the large one goes.
    compositor.set_shm_memory_limit(20_000);
    fixture.wait("the large window to go", || fixture.toplevel("large").is_none());
    assert!(fixture.toplevel("small").is_some());
    assert_eq!(fixture.refusals.borrow().last().map(|r| r.reason), Some(RefusalReason::MemoryLimit));

    // With no room at all, nothing is shown.
    compositor.set_shm_memory_limit(0);
    fixture.wait("the small window to go", || fixture.toplevel("small").is_none());

    // With room again, both come back as they were, without their clients drawing.
    compositor.set_shm_memory_limit(1 << 20);
    let large = fixture.wait_for_toplevel("large", |t| !t.views.is_empty());
    let small = fixture.wait_for_toplevel("small", |t| !t.views.is_empty());
    assert_eq!((color_of(&large), color_of(&small)), (BLUE, RED));
}

/// A color for every pixel of a buffer, another one for each number of a drawing. The first
/// byte is the alpha.
fn drawing(number: u32) -> impl Fn(i32, i32) -> u32 + Copy + Send + 'static {
    move |x, y| 0x80000000 | (number * 50) << 16 | (x as u32 % 251) << 8 | (y as u32 % 251)
}

/// Checks every pixel of the image a window shows.
#[track_caller]
fn assert_shows(toplevel: &Toplevel, (width, height): (i32, i32), expected: impl Fn(i32, i32) -> u32) {
    let pixels = toplevel.views[0].image.to_rgba8_premultiplied().expect("an image with pixels");
    assert_eq!((pixels.width(), pixels.height()), (width as u32, height as u32));
    for (index, pixel) in pixels.as_slice().iter().enumerate() {
        let (x, y) = (index as i32 % width, index as i32 / width);
        let shown = u32::from_be_bytes([pixel.a, pixel.r, pixel.g, pixel.b]);
        assert_eq!(shown, expected(x, y), "{shown:#x} instead of {:#x} at {x}, {y}", expected(x, y));
    }
}

/// Whether a pixel is in one of some rectangles of a buffer.
fn within(rects: &[(i32, i32, i32, i32)], x: i32, y: i32) -> bool {
    rects
        .iter()
        .any(|(left, top, width, height)| (*left..left + width).contains(&x) && (*top..top + height).contains(&y))
}

/// A window that has shown a drawing, and draws others with damage that is not true, to see
/// what the compositor reads from the buffer.
struct DamagedWindow {
    fixture: Fixture,
    client: Client,
}

impl DamagedWindow {
    const SIZE: (i32, i32) = (100, 60);

    /// Shows the first drawing.
    fn new() -> Self {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 100, 60, RED);
        let window = Self { fixture, client };
        let toplevel = window.paint(1, vec![Damage::Buffer(0, 0, 100, 60)]);
        assert_shows(&toplevel, Self::SIZE, drawing(1));
        window
    }

    /// Commits a drawing and returns the window once it shows a new image.
    fn paint(&self, number: u32, damage: Vec<Damage>) -> Toplevel {
        self.paint_as(Self::SIZE, Format::Argb8888, number, damage)
    }

    fn paint_as(&self, size: (i32, i32), format: Format, number: u32, damage: Vec<Damage>) -> Toplevel {
        let before = self.fixture.toplevel("one").expect("the window").views[0].image.clone();
        self.client.run(move |state, qh| state.paint_pixels(qh, size, format, drawing(number), &damage));
        // Slint draws an image again only if it is not equal to the one before.
        self.fixture.wait_for_toplevel("one", |t| t.views[0].image != before)
    }
}

fn buffer_damage_is_all_that_is_converted() {
    let window = DamagedWindow::new();
    // In the middle, a single pixel in a corner, and one that overlaps the first.
    let rects = [(10, 20, 30, 10), (99, 59, 1, 1), (35, 25, 10, 10)];
    let damage = rects.map(|(x, y, width, height)| Damage::Buffer(x, y, width, height));
    let toplevel = window.paint(2, damage.to_vec());
    let after = move |x, y| if within(&rects, x, y) { drawing(2)(x, y) } else { drawing(1)(x, y) };
    assert_shows(&toplevel, DamagedWindow::SIZE, after);

    // The next one goes on from there.
    let toplevel = window.paint(3, vec![Damage::Buffer(0, 0, 20, 60)]);
    assert_shows(&toplevel, DamagedWindow::SIZE, |x, y| if x < 20 { drawing(3)(x, y) } else { after(x, y) });
}

fn surface_damage_is_scaled_with_the_buffer() {
    let window = DamagedWindow::new();
    // Both in one commit: pixels of the buffer, and two of them for each of the surface.
    window.client.run(|state, _| state.surface().set_buffer_scale(2));
    let toplevel = window.paint(2, vec![Damage::Surface(5, 10, 15, 5), Damage::Buffer(90, 2, 3, 3)]);
    assert_eq!((toplevel.width, toplevel.height), (50.0, 30.0));
    assert_shows(&toplevel, DamagedWindow::SIZE, |x, y| {
        let changed = within(&[(10, 20, 30, 10), (90, 2, 3, 3)], x, y);
        drawing(if changed { 2 } else { 1 })(x, y)
    });
}

fn surface_damage_goes_through_the_viewport() {
    let window = DamagedWindow::new();
    // A part of the buffer, shown twice as large.
    window.client.run(|state, qh| {
        let viewport = state.window_viewport(qh);
        viewport.set_source(10.0, 20.0, 40.0, 30.0);
        viewport.set_destination(80, 60);
    });
    let toplevel = window.paint(2, vec![Damage::Surface(8, 4, 20, 10)]);
    assert_eq!((toplevel.width, toplevel.height), (80.0, 60.0));
    // The source is new, so all of it is converted. What damage does after that is in viewport.rs.
    assert_shows(&toplevel, (40, 30), |x, y| drawing(2)(x + 10, y + 20));
}

fn buffer_of_another_size_with_little_damage_is_shown_whole() {
    let window = DamagedWindow::new();
    // As many pixels as before, in another shape, then more of them.
    for (number, size) in [(2, (60, 100)), (3, (120, 100))] {
        let toplevel = window.paint_as(size, Format::Argb8888, number, vec![Damage::Buffer(0, 0, 2, 2)]);
        assert_shows(&toplevel, size, drawing(number));
    }
}

fn buffer_of_another_size_without_damage_is_shown() {
    let window = DamagedWindow::new();
    let toplevel = window.paint_as((60, 100), Format::Argb8888, 2, vec![]);
    assert_eq!((toplevel.width, toplevel.height), (60.0, 100.0));
    assert_shows(&toplevel, (60, 100), drawing(2));
    // Damage of the next one is relative to it.
    let toplevel = window.paint_as((60, 100), Format::Argb8888, 3, vec![Damage::Buffer(0, 0, 10, 10)]);
    assert_shows(&toplevel, (60, 100), |x, y| drawing(if x < 10 && y < 10 { 3 } else { 2 })(x, y));
}

fn buffer_of_another_format_is_shown_whole_whatever_its_damage() {
    let window = DamagedWindow::new();
    let opaque = |number| move |x, y| drawing(number)(x, y) | 0xff000000;
    let little = || vec![Damage::Buffer(0, 0, 10, 10)];
    let toplevel = window.paint_as(DamagedWindow::SIZE, Format::Xrgb8888, 2, little());
    assert_shows(&toplevel, DamagedWindow::SIZE, opaque(2));
    // Within the format, the damage counts again.
    let toplevel = window.paint_as(DamagedWindow::SIZE, Format::Xrgb8888, 3, little());
    assert_shows(&toplevel, DamagedWindow::SIZE, |x, y| opaque(if x < 10 && y < 10 { 3 } else { 2 })(x, y));
    let toplevel = window.paint_as(DamagedWindow::SIZE, Format::Argb8888, 4, little());
    assert_shows(&toplevel, DamagedWindow::SIZE, drawing(4));
    // Also without any damage.
    let toplevel = window.paint_as(DamagedWindow::SIZE, Format::Xrgb8888, 1, vec![]);
    assert_shows(&toplevel, DamagedWindow::SIZE, opaque(1));
}

fn buffer_with_a_transform_is_shown_whole_whatever_its_damage() {
    let window = DamagedWindow::new();
    for (number, transform) in [(2, Transform::_90), (3, Transform::_180), (4, Transform::Flipped)] {
        window.client.run(move |state, _| state.surface().set_buffer_transform(transform));
        let toplevel = window.paint(number, vec![Damage::Surface(0, 0, 10, 10)]);
        transforms::assert_upright(&toplevel, transform, drawing(number));
    }
    window.client.run(|state, _| state.surface().set_buffer_transform(Transform::Normal));
    let toplevel = window.paint(1, vec![Damage::Surface(0, 0, 10, 10)]);
    assert_shows(&toplevel, DamagedWindow::SIZE, drawing(1));
    // Without a transform before and after, the damage counts again.
    let toplevel = window.paint(4, vec![Damage::Surface(0, 0, 10, 10)]);
    assert_shows(&toplevel, DamagedWindow::SIZE, |x, y| drawing(if x < 10 && y < 10 { 4 } else { 1 })(x, y));
}

fn damage_outside_of_the_buffer_does_no_harm() {
    let window = DamagedWindow::new();
    let toplevel = window.paint(
        2,
        vec![
            Damage::Buffer(95, 55, i32::MAX, i32::MAX),
            Damage::Buffer(-10, -10, 15, 15),
            Damage::Buffer(100, 0, 10, 60),
            Damage::Buffer(i32::MAX, i32::MAX, i32::MAX, i32::MAX),
            Damage::Buffer(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
            Damage::Buffer(20, 20, -5, -5),
            Damage::Surface(50, -1000, 3, 1002),
        ],
    );
    assert_shows(&toplevel, DamagedWindow::SIZE, |x, y| {
        drawing(if within(&[(95, 55, 5, 5), (0, 0, 5, 5), (50, 0, 3, 2)], x, y) { 2 } else { 1 })(x, y)
    });
    // What clients send that do not know better.
    for (number, damage) in
        [(3, Damage::Buffer(0, 0, i32::MAX, i32::MAX)), (4, Damage::Surface(0, 0, i32::MAX, i32::MAX))]
    {
        assert_shows(&window.paint(number, vec![damage]), DamagedWindow::SIZE, drawing(number));
    }
}

fn flood_of_damage_costs_no_more_than_the_whole_buffer() {
    let window = DamagedWindow::new();
    // Nothing, very often, does not count.
    let mut damage = vec![Damage::Buffer(5, 5, 0, 0); 5000];
    damage.push(Damage::Buffer(0, 0, 10, 10));
    let toplevel = window.paint(2, damage);
    assert_shows(&toplevel, DamagedWindow::SIZE, |x, y| drawing(if x < 10 && y < 10 { 2 } else { 1 })(x, y));

    // The same areas again and again add up, and so do single pixels: all is converted once,
    // which shows where there was no damage.
    let areas = (0..200).map(|i| Damage::Buffer(i % 2, 0, 10, 10)).collect();
    assert_shows(&window.paint(3, areas), DamagedWindow::SIZE, drawing(3));
    let pixels = (0..5000).map(|i| Damage::Buffer(i % 50, 0, 1, 1)).collect();
    assert_shows(&window.paint(4, pixels), DamagedWindow::SIZE, drawing(4));
}

fn first_buffer_after_a_refusal_is_shown_whole_whatever_its_damage() {
    let window = DamagedWindow::new();
    let fixture = &window.fixture;
    let paint = |size, number| {
        window.client.run(move |state, qh| {
            state.paint_pixels(qh, size, Format::Argb8888, drawing(number), &[Damage::Buffer(0, 0, 2, 2)]);
        });
    };
    let gone = || fixture.wait("the window to go", || fixture.toplevel("one").is_none());

    // One that is too large in between.
    paint((20000, 1), 2);
    gone();
    paint(DamagedWindow::SIZE, 3);
    let toplevel = fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    assert_shows(&toplevel, DamagedWindow::SIZE, drawing(3));

    // One that there was no room for, and that is shown once there is.
    fixture.compositor.set_shm_memory_limit(0);
    gone();
    paint(DamagedWindow::SIZE, 4);
    fixture.settle();
    fixture.compositor.set_shm_memory_limit(1 << 20);
    let toplevel = fixture.wait_for_toplevel("one", |t| !t.views.is_empty());
    assert_shows(&toplevel, DamagedWindow::SIZE, drawing(4));
}

fn shared_memory_after_a_single_pixel_is_shown_whole_whatever_its_damage() {
    let window = DamagedWindow::new();
    window.client.run(|state, qh| {
        state.single_pixel = true;
        state.paint(qh, 100, 60, BLUE);
    });
    window.fixture.wait_for_toplevel("one", |t| t.views[0].image.size().width == 1);
    let toplevel = window.paint(2, vec![Damage::Buffer(0, 0, 2, 2)]);
    assert_shows(&toplevel, DamagedWindow::SIZE, drawing(2));
}

fn commits_handled_together_are_converted_once() {
    let window = DamagedWindow::new();
    let (fixture, client) = (&window.fixture, &window.client);
    let releases = || client.log(|log| log.shm_releases);
    fixture.wait("the first buffer to be released", || releases() == 1);

    // Each says that other rows have changed than the one before. Had any but the last been
    // converted, these rows would show what is in that buffer.
    let paint = |numbers: std::ops::RangeInclusive<u32>| {
        fixture.run_at_once(client, move |state, qh| {
            for number in numbers {
                let damage = [Damage::Buffer(0, number as i32, 100, 1)];
                state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, move |_, _| number, &damage);
            }
        });
    };
    paint(11..=13);
    let toplevel = fixture.wait_for_toplevel("one", |t| color_of(t) == drawing(1)(0, 0) && releases() >= 4);
    assert_shows(&toplevel, DamagedWindow::SIZE, |x, y| if (11..=13).contains(&y) { 13 } else { drawing(1)(x, y) });
    fixture.settle();
    // The one from before and the two that were replaced, but not the one that is shown.
    assert_eq!(releases(), 4);

    // The damage of that many commits is not known anymore.
    paint(1..=50);
    let toplevel = fixture.wait_for_toplevel("one", |t| color_of(t) == 50);
    assert_shows(&toplevel, DamagedWindow::SIZE, |_, _| 50);
    fixture.settle();
    assert_eq!(releases(), 54);
}

fn damage_of_commits_handled_together_adds_up() {
    let window = DamagedWindow::new();
    let left = |x, y| drawing(if x < 10 { 2 } else { 1 })(x, y);
    let both = move |x, y| if y >= 50 { drawing(3)(x, y) } else { left(x, y) };
    window.fixture.run_at_once(&window.client, move |state, qh| {
        state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, left, &[Damage::Buffer(0, 0, 10, 60)]);
        state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, both, &[Damage::Buffer(0, 50, 100, 10)]);
        // This one changes nothing.
        state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, both, &[]);
    });
    let toplevel = window.fixture.wait_for_toplevel("one", |t| color_of(t) == drawing(2)(0, 0));
    assert_shows(&toplevel, DamagedWindow::SIZE, both);
}

fn other_buffer_in_between_voids_the_damage() {
    let window = DamagedWindow::new();
    let little = [Damage::Surface(0, 0, 2, 2)];
    let between = [
        ((60, 100), Format::Argb8888, Transform::Normal),
        (DamagedWindow::SIZE, Format::Xrgb8888, Transform::Normal),
        (DamagedWindow::SIZE, Format::Argb8888, Transform::_180),
    ];
    let mut shown = 1;
    for (size, format, transform) in between {
        // Without damage smithay does not even count the commits. A transform only matters
        // for what the damage means.
        let damages: &[&[Damage]] = if transform == Transform::Normal { &[&[], &little] } else { &[&little] };
        for damage in damages {
            // In the end the buffer is like the one that is shown, with other content.
            let number = 5 - shown;
            let before = window.fixture.toplevel("one").unwrap().views[0].image.clone();
            let damage = damage.to_vec();
            window.fixture.run_at_once(&window.client, move |state, qh| {
                state.surface().set_buffer_transform(transform);
                state.paint_pixels(qh, size, format, drawing(2), &damage);
                state.surface().set_buffer_transform(Transform::Normal);
                state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, drawing(number), &damage);
            });
            let toplevel = window.fixture.wait_for_toplevel("one", |t| t.views[0].image != before);
            assert_shows(&toplevel, DamagedWindow::SIZE, drawing(number));
            shown = number;
        }
    }
}

fn buffer_that_was_replaced_is_not_refused() {
    let window = DamagedWindow::new();
    let whole = [Damage::Buffer(0, 0, i32::MAX, i32::MAX)];
    window.fixture.run_at_once(&window.client, move |state, qh| {
        state.paint_pixels(qh, (20000, 1), Format::Argb8888, drawing(2), &whole);
        state.paint_pixels(qh, DamagedWindow::SIZE, Format::Argb8888, drawing(3), &whole);
    });
    let toplevel = window.fixture.wait_for_toplevel("one", |t| color_of(t) == drawing(3)(0, 0));
    assert_shows(&toplevel, DamagedWindow::SIZE, drawing(3));
    assert_eq!(*window.fixture.refusals.borrow(), []);
}

fn surfaces_can_swap_their_shared_memory() {
    let fixture = Fixture::new();
    // Room for 100x100 and 20x20 pixels, and a bit.
    fixture.compositor.set_shm_memory_limit(50_000);
    let (client, _) = fixture.client_with_window("one", 100, 100, RED);
    client.run(|state, qh| state.add_subsurface(qh, 0, 0, 20, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);

    // Whichever of them is looked at first, there is room for both in the end.
    for (window, subsurface) in [(20, 100), (100, 20)] {
        client.run(move |state, qh| {
            state.paint_subsurface(qh, subsurface, subsurface, BLUE);
            state.paint(qh, window, window, RED);
        });
        fixture.wait_for_toplevel("one", |t| {
            t.views.iter().map(|view| view.image.size().width).eq([window as u32, subsurface as u32])
        });
        assert_eq!(*fixture.refusals.borrow(), []);
    }
}

fn client_without_the_memory_of_its_buffer_is_disconnected() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 100, 60, RED);
    // The client does not send anything after that: it has to be told by itself.
    let (go_on, may_go_on) = channel::<()>();
    let connection = client.connection.clone();
    let _held = client.mark_held();
    client.run(move |state, qh| {
        state.paint_without_memory(qh, 100, 60);
        connection.flush().unwrap();
        let _ = may_go_on.recv();
    });
    fixture.wait("the window to go", || fixture.toplevel("one").is_none());
    fixture.settle();
    // Fails with what it is told, or because there is nothing to read.
    let _ = client.connection.prepare_read().unwrap().read();
    assert!(client.connection.protocol_error().is_some(), "the client is not told");
    go_on.send(()).unwrap();
    fixture.wait("the client to be disconnected", || !client.is_connected());

    let (_other, other) = fixture.client_with_window("other", 50, 50, BLUE);
    assert_eq!(color_of(&other), BLUE);
}

fn sizes_that_are_no_sizes_do_no_harm() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let compositor = &fixture.compositor;
    // The client must not try to draw what it is asked for here: wait until it knows.
    client.run(|state, _| state.follow_size = false);
    fixture.settle();
    let asked = || client.log(|log| log.configures.last().map(|c| (c.0, c.1)));

    // Larger than any screen is as large as it gets.
    compositor.resize(toplevel.id, 1.0e30, 1.0e30);
    fixture.wait("the largest size", || asked() == Some((65535, 65535)));
    // What is not a finite number is no size, which leaves it to the client.
    compositor.resize(toplevel.id, f32::NAN, 100.0);
    fixture.wait("no size", || asked() == Some((0, 0)));
    compositor.resize(toplevel.id, 300.0, 200.0);
    fixture.wait("a size", || asked() == Some((300, 200)));
    compositor.resize(toplevel.id, 100.0, f32::INFINITY);
    fixture.wait("no size", || asked() == Some((0, 0)));

    // The same for the distance of a resize, which is added to the size.
    compositor.pointer_motion(toplevel.id, 190.0, 90.0);
    compositor.pointer_motion(toplevel.id, f32::NAN, f32::INFINITY);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    fixture.wait_for_toplevel("one", |t| t.resizing);
    compositor.resize_drag(toplevel.id, 1.0e30, f32::NAN);
    fixture.wait("the largest width", || asked() == Some((65535, 100)));
    compositor.resize_drag(toplevel.id, -1.0e30, -1.0e30);
    fixture.wait("the smallest size", || asked() == Some((1, 1)));
    compositor.resize_drag(toplevel.id, f32::INFINITY, f32::NEG_INFINITY);
    fixture.wait("the size it had", || asked() == Some((200, 100)));
    compositor.pointer_button(BTN_LEFT, false);
    compositor.pointer_axis(f32::NAN, 60.0);
    fixture.wait_for_toplevel("one", |t| !t.resizing);
}

fn programs_are_started_without_a_shell() {
    let fixture = Fixture::new();
    // What a shell would run as two commands is one argument here.
    let pid = fixture.compositor.spawn_program("true", ["; exit 1"]).expect("true exists");
    assert!(pid > 0);
    assert!(fixture.compositor.spawn_program("/nonexistent/program", [""; 0]).is_err());
}

fn dropped_compositor_frees_its_socket() {
    // More than there are socket names, and without the event loop getting to run.
    let name = Compositor::new().expect("a compositor").socket_name().to_string();
    for _ in 0..40 {
        assert_eq!(Compositor::new().expect("a compositor").socket_name(), name);
    }
    // One that has served a client goes away just the same.
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    drop(fixture);
    let fixture = Fixture::new();
    assert_eq!(fixture.compositor.socket_name(), name);
    drop(client);
    // The name leads to the new one.
    fixture.client_with_window("two", 50, 50, RED);
}

const TESTS: &[(&str, fn())] = &[
    ("window_appears_with_its_content", window_appears_with_its_content),
    ("globals_of_a_seat_are_announced_before_it", globals_order::seat_comes_last),
    ("globals_are_each_told_once", globals_order::each_is_told_once),
    ("random_requests", random_requests::random_requests),
    ("hostile_request_without_its_file", random_requests::missing_file),
    ("random_bounds", random_bounds::random_bounds),
    ("pid_namespace_ordinary_client_has_its_process", pid_namespace::ordinary_client_has_its_process),
    ("pid_namespace_client_from_another_one_is_shown", pid_namespace::client_from_another_one_is_shown),
    ("window_follows_what_the_client_draws", window_follows_what_the_client_draws),
    ("window_that_is_covered_whole_is_opaque", opaque::window_that_is_covered_whole_is_opaque),
    ("window_of_which_a_part_is_covered_keeps_its_alpha", opaque::window_of_which_a_part_is_covered_keeps_its_alpha),
    (
        "opaque_region_that_comes_and_goes_with_little_damage_counts_for_all_of_the_window",
        opaque::opaque_region_that_comes_and_goes_with_little_damage_counts_for_all_of_the_window,
    ),
    ("opaque_region_counts_without_a_new_buffer", opaque::opaque_region_counts_without_a_new_buffer),
    ("opaque_region_is_in_the_coordinates_of_the_surface", opaque::opaque_region_is_in_the_coordinates_of_the_surface),
    (
        "opaque_region_of_a_subsurface_counts_with_the_commit_of_its_parent",
        opaque::opaque_region_of_a_subsurface_counts_with_the_commit_of_its_parent,
    ),
    ("opaque_region_of_the_most_rectangles_is_looked_at", opaque::opaque_region_of_the_most_rectangles_is_looked_at),
    ("hostile_opaque_region_does_not_block_other_clients", hostile_opaque::region_does_not_block_other_clients),
    ("hostile_opaque_region_keeps_what_was_subtracted", hostile_opaque::region_keeps_what_was_subtracted),
    ("hostile_opaque_region_is_whole_for_input", hostile_opaque::region_is_whole_for_input),
    ("late_handler_gets_the_last_frame_of_each_toplevel", late_handler::gets_the_last_frame_of_each_toplevel),
    ("late_handler_gets_nothing_of_a_toplevel_that_is_gone", late_handler::gets_nothing_of_a_toplevel_that_is_gone),
    ("late_handler_gets_how_things_are_and_not_how_they_were", late_handler::gets_how_things_are_and_not_how_they_were),
    (
        "late_handler_gets_one_position_of_a_drag_and_none_once_it_ended",
        late_handler::gets_one_position_of_a_drag_and_none_once_it_ended,
    ),
    (
        "late_handler_gets_each_refusal_once_and_not_without_end",
        late_handler::gets_each_refusal_once_and_not_without_end,
    ),
    ("late_handler_a_handler_gets_every_change_it_causes", late_handler::a_handler_gets_every_change_it_causes),
    ("event_handler_replaced_while_it_runs_gets_no_more", event_handler::replaced_while_it_runs_gets_no_more),
    (
        "event_handler_replaced_while_it_runs_leaves_the_rest_to_the_new_one",
        event_handler::replaced_while_it_runs_leaves_the_rest_to_the_new_one,
    ),
    ("client_gets_frame_callbacks", client_gets_frame_callbacks),
    ("output_size_beyond_the_largest_does_not_wrap_around", gaps_more::output_size_does_not_wrap_around),
    ("accept_failure_is_reported_once_while_it_lasts", gaps_more::accept_failure_is_reported_once_while_it_lasts),
    ("receive_after_the_shell_was_replaced", gaps_more::a_replaced_shell_can_still_be_pasted_from),
    ("key_no_shift_is_faked_while_the_right_one_is_held", gaps_more::no_shift_is_faked_while_the_right_one_is_held),
    ("frame_callbacks_go_on_without_rendering", frame_callbacks_go_on_without_rendering),
    ("minimized_window_gets_few_frame_callbacks", minimized_window_gets_few_frame_callbacks),
    (
        "minimized_pictures_many_commits_are_converted_once_per_second",
        minimized_pictures::many_commits_are_converted_once_per_second,
    ),
    (
        "minimized_pictures_last_picture_arrives_without_another_commit",
        minimized_pictures::last_picture_arrives_without_another_commit,
    ),
    (
        "minimized_pictures_restored_window_shows_the_last_picture_at_once",
        minimized_pictures::restored_window_shows_the_last_picture_at_once,
    ),
    (
        "minimized_pictures_window_restored_by_a_token_shows_the_last_picture_at_once",
        minimized_pictures::window_restored_by_a_token_shows_the_last_picture_at_once,
    ),
    ("minimized_pictures_first_picture_is_shown_right_away", minimized_pictures::first_picture_is_shown_right_away),
    ("minimized_pictures_damage_adds_up_while_minimized", minimized_pictures::damage_adds_up_while_minimized),
    ("minimized_pictures_smaller_picture_makes_room_at_once", minimized_pictures::smaller_picture_makes_room_at_once),
    (
        "minimized_pictures_limit_of_memory_counts_for_what_is_held_back",
        minimized_pictures::limit_of_memory_counts_for_what_is_held_back,
    ),
    ("idle_timers_slow_client_gets_the_rest", idle_timers::slow_client_gets_the_rest),
    ("idle_timers_slow_client_gets_its_last_size", idle_timers::slow_client_gets_its_last_size),
    ("idle_timers_hanging_client_is_looked_at_rarely", idle_timers::hanging_client_is_looked_at_rarely),
    ("idle_timers_hanging_client_does_not_delay_a_slow_one", idle_timers::hanging_client_does_not_delay_a_slow_one),
    ("idle_timers_sleep_ends_early_for_another_client", idle_timers::sleep_ends_early_for_another_client),
    ("idle_timers_sleep_is_not_put_off_by_other_things", idle_timers::sleep_is_not_put_off_by_other_things),
    ("idle_timers_window_is_followed_after_binding_twice", idle_timers::window_is_followed_after_binding_twice),
    (
        "uncommitted_state_of_a_nested_subsurface_waits_for_its_commit",
        uncommitted::state_of_a_nested_subsurface_waits_for_its_commit,
    ),
    ("uncommitted_state_waits_in_a_desynchronized_subsurface", uncommitted::state_waits_in_a_desynchronized_subsurface),
    (
        "uncommitted_state_waits_when_a_subsurface_becomes_synchronized",
        uncommitted::state_waits_when_a_subsurface_becomes_synchronized,
    ),
    (
        "uncommitted_state_waits_when_a_subsurface_becomes_desynchronized",
        uncommitted::state_waits_when_a_subsurface_becomes_desynchronized,
    ),
    (
        "uncommitted_content_of_a_new_subsurface_waits_for_its_commit",
        uncommitted::content_of_a_new_subsurface_waits_for_its_commit,
    ),
    ("uncommitted_regions_wait_for_their_commit", uncommitted::regions_wait_for_their_commit),
    ("uncommitted_position_goes_with_the_parent", uncommitted::position_goes_with_the_parent),
    (
        "uncommitted_position_in_a_subsurface_waits_for_the_commit_of_that",
        uncommitted::position_in_a_subsurface_waits_for_the_commit_of_that,
    ),
    ("uncommitted_frame_callback_waits_for_its_commit", uncommitted::frame_callback_waits_for_its_commit),
    ("uncommitted_feedback_waits_for_its_commit", uncommitted::feedback_waits_for_its_commit),
    (
        "uncommitted_frame_callbacks_count_although_the_parent_commits",
        uncommitted::frame_callbacks_count_although_the_parent_commits,
    ),
    ("uncommitted_desync_content_that_waited_is_shown", uncommitted_desync::content_that_waited_is_shown),
    ("uncommitted_desync_what_was_not_committed_is_kept", uncommitted_desync::what_was_not_committed_is_kept),
    (
        "uncommitted_desync_waits_for_a_synchronized_one_above_it",
        uncommitted_desync::waits_for_a_synchronized_one_above_it,
    ),
    ("uncommitted_desync_applies_what_waited_below", uncommitted_desync::applies_what_waited_below),
    (
        "uncommitted_desync_synchronized_one_below_waits_for_its_parent",
        uncommitted_desync::synchronized_one_below_waits_for_its_parent,
    ),
    (
        "uncommitted_desync_position_of_one_below_goes_with_its_parent",
        uncommitted_desync::position_of_one_below_goes_with_its_parent,
    ),
    (
        "uncommitted_desync_position_in_one_that_still_waits_stays",
        uncommitted_desync::position_in_one_that_still_waits_stays,
    ),
    (
        "uncommitted_desync_new_one_is_shown_where_it_is_going_to_be",
        uncommitted_desync::new_one_is_shown_where_it_is_going_to_be,
    ),
    ("uncommitted_desync_frame_callback_is_answered_once", uncommitted_desync::frame_callback_is_answered_once),
    ("uncommitted_desync_feedback_is_told_once", uncommitted_desync::feedback_is_told_once),
    (
        "uncommitted_desync_commits_that_waited_do_not_count_anymore",
        uncommitted_desync::commits_that_waited_do_not_count_anymore,
    ),
    (
        "uncommitted_desync_hostile_surface_that_is_gone_commits_nothing",
        uncommitted_desync::surface_that_is_gone_commits_nothing,
    ),
    ("frame_callbacks_go_with_a_surface", frame_callbacks::go_with_a_surface),
    ("frame_callbacks_go_with_a_synchronized_subsurface", frame_callbacks::go_with_a_synchronized_subsurface),
    ("frame_callbacks_go_when_there_are_several_in_a_commit", frame_callbacks::go_when_there_are_several_in_a_commit),
    ("answered_frame_callbacks_are_forgotten", gaps_requests::answered_frame_callbacks_are_forgotten),
    ("destroyed_regions_are_forgotten", gaps_requests::destroyed_regions_are_forgotten),
    ("destroyed_buffers_are_forgotten", gaps_requests::destroyed_buffers_are_forgotten),
    (
        "destroyed_objects_of_seats_and_outputs_are_forgotten",
        gaps_requests::destroyed_objects_of_seats_and_outputs_are_forgotten,
    ),
    ("a_parent_size_of_zero_is_no_error", gaps_requests::a_parent_size_of_zero_is_no_error),
    ("an_offset_to_the_left_and_up_moves_a_popup", gaps_requests::an_offset_to_the_left_and_up_moves_a_popup),
    (
        "anchor_rectangle_is_cut_down_to_what_is_within_the_limits",
        gaps_requests::anchor_rectangle_is_cut_down_to_what_is_within_the_limits,
    ),
    ("frame_callbacks_go_with_a_client", frame_callbacks::go_with_a_client),
    ("configure_nobody_answered_is_sent_without_a_frame", configure_nobody_answered_is_sent_without_a_frame),
    ("presentation_clock_is_told", presentation_clock_is_told),
    ("bounds_are_told_with_the_first_configure", bounds::are_told_with_the_first_configure),
    ("bounds_follow_the_output_with_the_next_configure", bounds::follow_the_output_with_the_next_configure),
    ("presentation_of_a_replaced_commit_is_discarded", presentation_of_a_replaced_commit_is_discarded),
    (
        "presentation_of_a_commit_replaced_without_asking_is_discarded",
        presentation_of_a_commit_replaced_without_asking_is_discarded,
    ),
    ("presentation_is_discarded_with_the_surface", presentation_is_discarded_with_the_surface),
    (
        "presentation_asked_for_without_a_commit_is_discarded_with_the_surface",
        presentation_asked_for_without_a_commit_is_discarded_with_the_surface,
    ),
    ("presentation_of_a_subsurface_goes_by_its_own_commits", presentation_of_a_subsurface_goes_by_its_own_commits),
    (
        "presentation_of_an_unapplied_commit_is_discarded_with_the_surface",
        presentation_of_an_unapplied_commit_is_discarded_with_the_surface,
    ),
    (
        "presentation_of_all_unapplied_commits_is_discarded_with_the_surface",
        presentation_of_all_unapplied_commits_is_discarded_with_the_surface,
    ),
    (
        "presentation_of_an_unapplied_commit_is_discarded_after_the_parent_is_gone",
        presentation_of_an_unapplied_commit_is_discarded_after_the_parent_is_gone,
    ),
    ("presentation_is_not_claimed_without_rendering", presentation_is_not_claimed_without_rendering),
    ("presentation_does_not_pile_up_while_minimized", presentation_does_not_pile_up_while_minimized),
    ("window_goes_away", window_goes_away),
    ("several_windows_all_go_with_their_client", several_windows::all_go_with_their_client),
    (
        "several_windows_closing_the_active_one_leaves_one_active",
        several_windows::closing_the_active_one_leaves_one_active,
    ),
    ("several_windows_keys_follow_the_activation", several_windows::keys_follow_the_activation),
    (
        "several_windows_typing_reaches_a_popup_and_then_its_window",
        several_windows::typing_reaches_a_popup_and_then_its_window,
    ),
    ("several_windows_a_popup_stays_with_its_window", several_windows::a_popup_stays_with_its_window),
    (
        "menu_other_window_stays_when_the_other_window_is_closed",
        menu_other_window::stays_when_the_other_window_is_closed,
    ),
    (
        "menu_other_window_stays_when_the_other_window_is_hidden",
        menu_other_window::stays_when_the_other_window_is_hidden,
    ),
    (
        "menu_other_window_stays_when_the_other_window_asks_to_be_moved",
        menu_other_window::stays_when_the_other_window_asks_to_be_moved,
    ),
    ("idle_inhibitor_of_a_visible_toplevel_is_told", idle_inhibitor_of_a_visible_toplevel_is_told),
    ("idle_inhibitor_counts_once_its_window_shows", idle_inhibitor_counts_once_its_window_shows),
    ("idle_is_not_inhibited_by_a_minimized_toplevel", idle_is_not_inhibited_by_a_minimized_toplevel),
    ("idle_inhibitors_end_with_their_client", idle_inhibitors_end_with_their_client),
    (
        "idle_stays_inhibited_while_one_of_two_inhibitors_is_left",
        idle_stays_inhibited_while_one_of_two_inhibitors_is_left,
    ),
    ("idle_is_inhibited_by_a_popup", idle_is_inhibited_by_a_popup),
    ("socket_goes_away_with_the_compositor", socket_goes_away_with_the_compositor),
    ("socket_and_connections_end_with_the_last_handle", socket_and_connections_end_with_the_last_handle),
    ("socket_stays_while_there_is_another_handle", socket_stays_while_there_is_another_handle),
    (
        "socket_goes_away_when_an_event_handler_drops_the_compositor",
        socket_goes_away_when_an_event_handler_drops_the_compositor,
    ),
    ("images_gone_cursor_is_empty_without_its_image", images_gone::cursor_is_empty_without_its_image),
    ("images_gone_drag_icon_is_empty_after_the_drag", images_gone::drag_icon_is_empty_after_the_drag),
    ("images_gone_views_go_with_their_toplevel", images_gone::views_go_with_their_toplevel),
    ("rebind_same_component_keeps_quiet_windows", rebind::same_component_keeps_quiet_windows),
    ("rebind_other_component_takes_over", rebind::other_component_takes_over),
    ("rebind_new_component_after_the_first_is_gone", rebind::new_component_after_the_first_is_gone),
    ("rebind_component_learns_about_everything_that_goes_on", rebind::component_learns_about_everything_that_goes_on),
    ("rebind_keeps_the_order_the_windows_appeared_in", rebind::keeps_the_order_the_windows_appeared_in),
    ("rebind_scale_and_size_are_told_together", rebind::scale_and_size_are_told_together),
    ("broken_stderr_does_not_end_the_compositor", broken_stderr::does_not_end_the_compositor),
    ("event_handler_binds_while_it_runs", event_handler::binds_while_it_runs),
    ("event_handler_binds_after_a_change_of_its_own", event_handler::binds_after_a_change_of_its_own),
    (
        "event_handler_replaced_by_every_handler_does_not_nest_without_end",
        event_handler::replaced_by_every_handler_does_not_nest_without_end,
    ),
    ("socket_and_other_file_descriptors_are_closed", socket_and_other_file_descriptors_are_closed),
    ("dropped_seat_after_the_clients_left", dropped_seat::after_the_clients_left),
    ("dropped_seat_with_clients_connected", dropped_seat::with_clients_connected),
    ("dropped_seat_from_the_event_handler", dropped_seat::from_the_event_handler),
    ("dropped_seat_during_a_drag", dropped_seat::during_a_drag),
    ("dropped_seat_during_a_drag_without_a_source", dropped_seat::during_a_drag_without_a_source),
    ("dropped_seat_during_a_resize", dropped_seat::during_a_resize),
    ("dropped_seat_with_a_menu_open", dropped_seat::with_a_menu_open),
    ("dropped_seat_with_one_kind_of_device", dropped_seat::with_one_kind_of_device),
    ("dropping_lets_go_of_client_memory", dropping::lets_go_of_client_memory),
    ("dropping_lets_go_of_the_memory_of_every_client", dropping::lets_go_of_the_memory_of_every_client),
    ("dropping_lets_go_from_the_event_handler", dropping::lets_go_from_the_event_handler),
    ("dropping_lets_go_during_a_drag", dropping::lets_go_during_a_drag),
    ("dropping_lets_go_of_requests_nobody_read", dropping::lets_go_of_requests_nobody_read),
    ("dropping_lets_go_before_the_event_loop_ran_again", dropping::lets_go_before_the_event_loop_ran_again),
    ("dropping_tells_the_event_handler_nothing", dropping::tells_the_event_handler_nothing),
    ("accept_pauses_while_descriptors_are_out", accept::accept_pauses_while_descriptors_are_out),
    ("accept_paused_compositor_goes_away_at_once", accept::accept_paused_compositor_goes_away_at_once),
    ("accept_output_is_left_when_a_toplevel_goes_away", accept::output_is_left_when_a_toplevel_goes_away),
    (
        "accept_failure_is_reported_only_while_a_client_waits",
        accept::accept_failure_is_reported_only_while_a_client_waits,
    ),
    (
        "gaps_pointer_first_of_two_buttons_to_go_up_ends_nothing",
        gaps_pointer::the_first_of_two_buttons_to_go_up_ends_nothing,
    ),
    ("gaps_pointer_resize_stays_above_the_minimum_size", gaps_pointer::a_resize_stays_above_the_minimum_size),
    (
        "gaps_pointer_first_size_after_being_restored_is_no_choice",
        gaps_pointer::the_first_size_after_being_restored_is_no_choice,
    ),
    (
        "gaps_pointer_window_geometry_beside_the_surface_is_none",
        gaps_pointer::a_window_geometry_beside_the_surface_is_none,
    ),
    ("gaps_windows_a_menu_with_a_grab_passes_scrolling_on", gaps_windows::a_menu_with_a_grab_passes_scrolling_on),
    ("gaps_windows_the_wheel_is_told_in_notches", gaps_windows::the_wheel_is_told_in_notches),
    (
        "gaps_windows_a_window_without_content_is_not_activated_next",
        gaps_windows::a_window_without_content_is_not_activated_next,
    ),
    (
        "gaps_windows_a_window_activated_again_is_next_by_its_last_activation",
        gaps_windows::a_window_activated_again_is_next_by_its_last_activation,
    ),
    (
        "gaps_windows_a_submenu_of_a_menu_that_kept_the_keyboard_gets_its_grab",
        gaps_windows::a_submenu_of_a_menu_that_kept_the_keyboard_gets_its_grab,
    ),
    (
        "gaps_windows_a_press_on_nothing_after_a_move_counts_for_no_window",
        gaps_windows::a_press_on_nothing_after_a_move_counts_for_no_window,
    ),
    (
        "gaps_windows_a_position_told_for_no_window_is_not_kept_for_a_later_one",
        gaps_windows::a_position_told_for_no_window_is_not_kept_for_a_later_one,
    ),
    ("gaps_windows_a_resize_ends_with_its_window", gaps_windows::a_resize_ends_with_its_window),
    ("gaps_windows_a_buffer_that_is_too_high_is_not_taken", gaps_windows::a_buffer_that_is_too_high_is_not_taken),
    ("gaps_windows_a_buffer_of_too_many_pixels_is_not_taken", gaps_windows::a_buffer_of_too_many_pixels_is_not_taken),
    (
        "gaps_windows_the_memory_of_a_destroyed_surface_is_free_again",
        gaps_windows::the_memory_of_a_destroyed_surface_is_free_again,
    ),
    (
        "gaps_windows_a_destroyed_cursor_surface_leaves_the_default_cursor",
        gaps_windows::a_destroyed_cursor_surface_leaves_the_default_cursor,
    ),
    (
        "gaps_windows_a_cursor_that_was_refused_shows_when_a_window_makes_room",
        gaps_windows::a_cursor_that_was_refused_shows_when_a_window_makes_room,
    ),
    ("gaps_windows_pools_of_released_buffers_do_not_count", gaps_windows::pools_of_released_buffers_do_not_count),
    ("border_subsurfaces_without_a_region", border_subsurfaces::without_a_region),
    ("border_subsurfaces_with_a_region", border_subsurfaces::with_a_region),
    ("border_subsurfaces_with_an_empty_region", border_subsurfaces::with_an_empty_region),
    ("border_subsurfaces_far_away", border_subsurfaces::far_away),
    ("border_subsurfaces_nested", border_subsurfaces::nested),
    ("border_subsurfaces_moved_and_removed", border_subsurfaces::moved_and_removed),
    ("border_subsurfaces_press_resizes_the_window", border_subsurfaces::press_resizes_the_window),
    ("pointer_reaches_the_client", pointer_reaches_the_client),
    ("pointer_outside_of_the_window_is_not_on_it", pointer_outside_of_the_window_is_not_on_it),
    ("input_region_lets_a_window_be_resized_in_its_shadow", input_region::resize_in_the_shadow),
    ("input_region_that_is_not_set_takes_all_of_the_surface", input_region::area_without_a_region),
    ("input_region_is_cut_down_to_the_surface", input_region::area_is_cut_down_to_the_surface),
    (
        "key_levels_no_key_stays_down_when_shift_or_alt_gr_changes",
        key_levels::no_key_stays_down_when_shift_or_alt_gr_changes,
    ),
    ("key_levels_only_the_renamed_key_goes_up", key_levels::only_the_renamed_key_goes_up),
    ("key_levels_two_keys_that_are_renamed_both_go_up", key_levels::two_keys_that_are_renamed_both_go_up),
    ("key_levels_keypad_keys_go_up_when_shift_changes", key_levels::keypad_keys_go_up_when_shift_changes),
    ("key_levels_space_goes_up_when_it_is_renamed", key_levels::space_goes_up_when_it_is_renamed),
    ("key_levels_caps_lock_and_shift_give_a_small_letter", key_levels::caps_lock_and_shift_give_a_small_letter),
    (
        "key_levels_letters_arrive_as_they_are_without_caps_lock",
        key_levels::letters_arrive_as_they_are_without_caps_lock,
    ),
    ("key_levels_shortcuts_keep_the_shift_that_is_held", key_levels::shortcuts_keep_the_shift_that_is_held),
    ("key_levels_alt_gr_of_another_keymap", key_levels::alt_gr_of_another_keymap),
    (
        "key_levels_letters_with_an_accent_arrive_as_a_dead_key_and_the_letter",
        key_levels::letters_with_an_accent_arrive_as_a_dead_key_and_the_letter,
    ),
    (
        "key_levels_a_composed_letter_is_not_held_and_leaves_other_keys_alone",
        key_levels::a_composed_letter_is_not_held_and_leaves_other_keys_alone,
    ),
    (
        "key_levels_the_release_of_a_composed_letter_leaves_held_keys_down",
        key_levels::the_release_of_a_composed_letter_leaves_held_keys_down,
    ),
    ("key_levels_a_letter_goes_up_after_it_was_composed_with", key_levels::a_letter_goes_up_after_it_was_composed_with),
    (
        "key_levels_nothing_is_composed_with_control_or_without_dead_keys",
        key_levels::nothing_is_composed_with_control_or_without_dead_keys,
    ),
    (
        "key_levels_composed_letters_get_the_modifiers_and_the_layout_they_need",
        key_levels::composed_letters_get_the_modifiers_and_the_layout_they_need,
    ),
    ("key_levels_repeated_presses_and_released_keys", key_levels::repeated_presses_and_released_keys),
    ("key_levels_modifiers_stay_with_keys_and_shortcuts", key_levels::modifiers_stay_with_keys_and_shortcuts),
    ("key_levels_caps_lock_and_letters_with_alt_gr", key_levels::caps_lock_and_letters_with_alt_gr),
    ("key_levels_characters_named_by_another_keysym_arrive", key_levels::characters_named_by_another_keysym_arrive),
    ("key_levels_capitals_only_caps_lock_makes_arrive", key_levels::capitals_only_caps_lock_makes_arrive),
    ("key_levels_a_held_letter_that_caps_lock_moves_goes_up", key_levels::a_held_letter_that_caps_lock_moves_goes_up),
    (
        "key_levels_keys_count_in_the_first_layout_of_the_keymap",
        key_levels::keys_count_in_the_first_layout_of_the_keymap,
    ),
    ("key_levels_a_held_key_repeats_what_it_typed", key_levels::a_held_key_repeats_what_it_typed),
    (
        "key_levels_clicks_and_the_wheel_have_the_modifiers_of_the_user",
        key_levels::clicks_and_the_wheel_have_the_modifiers_of_the_user,
    ),
    (
        "key_levels_a_menu_and_another_window_get_the_modifiers_of_the_user",
        key_levels::a_menu_and_another_window_get_the_modifiers_of_the_user,
    ),
    (
        "key_levels_menus_and_submenus_are_entered_with_the_modifiers_of_the_user",
        key_levels::menus_and_submenus_are_entered_with_the_modifiers_of_the_user,
    ),
    ("key_levels_escape_in_a_drag_leaves_a_held_key_alone", key_levels::escape_in_a_drag_leaves_a_held_key_alone),
    ("keyboard_layouts_whole", keyboard_layouts::the_whole_keyboard_arrives),
    ("keyboard_layouts_second", keyboard_layouts::characters_of_a_second_layout_arrive),
    ("keyboard_layouts_first_wins", keyboard_layouts::the_first_layout_wins),
    ("keyboard_layouts_held", keyboard_layouts::a_held_key_goes_on_typing_its_character),
    ("keyboard_layouts_release", keyboard_layouts::keys_go_up_whatever_their_release_is_called),
    ("keyboard_layouts_shortcuts", keyboard_layouts::shortcuts_with_letters_of_a_second_layout),
    ("keyboard_layouts_caps_lock", keyboard_layouts::caps_lock_counts_in_every_layout),
    ("keyboard_layouts_levels", keyboard_layouts::shift_and_alt_gr_of_a_second_layout),
    ("keyboard_layouts_shift", keyboard_layouts::shift_is_added_where_only_that_has_the_key),
    ("keyboard_layouts_shift_not_for_case", keyboard_layouts::no_shift_is_added_for_the_other_case_of_a_letter),
    ("keyboard_layouts_one", keyboard_layouts::one_layout_is_told_as_ever),
    ("keyboard_layouts_focus", keyboard_layouts::the_next_client_is_told_the_first_layout),
    ("keypad_release_after_num_lock_went_off", keypad_release::keypad_release_after_num_lock_went_off),
    ("keypad_release_after_num_lock_went_on", keypad_release::keypad_release_after_num_lock_went_on),
    ("keypad_release_of_5", keypad_release::keypad_release_of_5),
    ("keypad_release_with_end_and_1_held", keypad_release::keypad_release_with_end_and_1_held),
    ("keypad_release_with_point_and_comma_held", keypad_release::keypad_release_with_point_and_comma_held),
    ("keypad_release_leaves_a_key_held_with_another", keypad_release::keypad_release_leaves_a_key_held_with_another),
    ("keypad_release_with_alt_gr_that_is_not_told", keypad_release::keypad_release_with_alt_gr_that_is_not_told),
    ("keys_reach_the_active_window", keys_reach_the_active_window),
    ("nul_types_nothing", nul_types_nothing),
    (
        "release_of_a_key_released_elsewhere_keeps_the_others",
        stale_keys::release_of_a_key_released_elsewhere_keeps_the_others,
    ),
    (
        "release_of_a_key_the_keymap_lacks_keeps_the_others",
        stale_keys::release_of_a_key_the_keymap_lacks_keeps_the_others,
    ),
    (
        "release_of_a_renamed_key_after_one_that_never_came",
        stale_keys::release_of_a_renamed_key_after_one_that_never_came,
    ),
    ("release_of_a_key_whose_name_was_gone_before", stale_keys::release_of_a_key_whose_name_was_gone_before),
    ("shift_is_added_for_text_that_needs_it", shift_is_added_for_text_that_needs_it),
    ("brackets_go_up_when_shift_is_released_first", brackets::go_up_when_shift_is_released_first),
    ("brackets_go_up_on_another_layout_of_the_host", brackets::go_up_on_another_layout_of_the_host),
    ("brackets_lift_alt_gr_the_keymap_does_not_want", brackets::lift_alt_gr_the_keymap_does_not_want),
    ("brackets_add_alt_gr_for_text_that_needs_it", brackets::add_alt_gr_for_text_that_needs_it),
    ("text_input_follows_the_keyboard_focus", text_input_follows_the_keyboard_focus),
    ("text_input_tells_about_the_text_field", text_input_tells_about_the_text_field),
    ("text_input_in_a_popup_is_placed_in_its_window", text_input_in_a_popup_is_placed_in_its_window),
    ("text_input_takes_text", text_input_takes_text),
    ("text_input_deletes_characters", text_input_deletes_characters),
    ("text_input_that_is_disabled_gets_nothing", text_input_that_is_disabled_gets_nothing),
    ("text_input_takes_no_harm_from_odd_values", text_input_takes_no_harm_from_odd_values),
    ("text_input_old_follows_the_keyboard_focus", text_input_old::follows_the_keyboard_focus),
    ("text_input_old_needs_the_keyboard", text_input_old::needs_the_keyboard),
    ("text_input_old_last_activated_counts", text_input_old::last_activated_counts),
    ("text_input_old_last_activated_comes_back", text_input_old::last_activated_comes_back),
    ("text_input_old_activated_again_in_the_same_turn", text_input_old::activated_again_in_the_same_turn),
    ("text_input_old_counts_from_the_cursor", text_input_old::counts_from_the_cursor),
    ("text_input_old_tells_about_the_text_field", text_input_old::tells_about_the_text_field),
    ("text_input_old_takes_text", text_input_old::takes_text),
    ("text_input_old_deletes_characters", text_input_old::deletes_characters),
    ("text_input_old_deletes_the_way_qt_counts", text_input_old::deletes_the_way_qt_counts),
    ("text_input_old_takes_text_of_an_input_method", text_input_old::takes_text_of_an_input_method),
    ("text_input_old_reset_voids_what_is_being_typed", text_input_old::reset_voids_what_is_being_typed),
    ("text_input_old_typed_text_has_the_serial_that_was_read", text_input_old::typed_text_has_the_serial_that_was_read),
    (
        "text_input_old_reset_voids_what_was_typed_in_the_same_turn",
        text_input_old::reset_voids_what_was_typed_in_the_same_turn,
    ),
    ("text_input_old_makes_way_for_version_3", text_input_old::makes_way_for_version_3),
    ("text_input_is_asked_where_the_cursor_is", text_input_again::is_asked_where_the_cursor_is),
    ("text_input_another_field_is_told", text_input_again::another_field_is_told),
    ("text_input_same_field_is_not_told_as_another", text_input_again::same_field_is_not_told_as_another),
    ("text_input_another_field_is_not_told_while_typing", text_input_again::another_field_is_not_told_while_typing),
    ("text_input_typed_between_two_fields", text_input_again::typed_between_two_fields),
    ("text_input_first_field_of_qt_is_asked_for", text_input_again::first_field_of_qt_is_asked_for),
    ("text_input_straight_field_of_qt_is_asked_for", text_input_again::straight_field_of_qt_is_asked_for),
    ("text_input_qt_is_not_asked_within_a_field", text_input_again::qt_is_not_asked_within_a_field),
    ("text_input_commits_of_others_that_say_nothing", text_input_again::commits_of_others_that_say_nothing),
    ("text_input_straight_fields_in_a_row", text_input_again::straight_fields_in_a_row),
    ("text_input_first_field_of_others_is_believed", text_input_again::first_field_of_others_is_believed),
    ("text_input_is_asked_with_the_old_protocol", text_input_again::is_asked_with_the_old_protocol),
    ("text_input_is_asked_while_an_input_method_types", text_input_again::is_asked_while_an_input_method_types),
    (
        "text_input_is_asked_while_an_input_method_types_into_an_old_one",
        text_input_again::is_asked_while_an_input_method_types_into_an_old_one,
    ),
    ("text_input_is_asked_while_the_ui_types", text_input_again::is_asked_while_the_ui_types),
    ("text_input_preedit_text_is_not_left_behind", text_input_again::preedit_text_is_not_left_behind),
    ("text_input_question_without_an_answer", text_input_again::question_without_an_answer),
    ("text_input_field_of_a_press_is_asked_for", text_input_again::field_of_a_press_is_asked_for),
    (
        "text_input_field_of_a_press_is_not_asked_for_while_typing",
        text_input_again::field_of_a_press_is_not_asked_for_while_typing,
    ),
    ("text_input_field_of_a_press_is_believed_of_others", text_input_again::field_of_a_press_is_believed_of_others),
    ("text_input_field_of_a_press_with_an_input_method", text_input_again::field_of_a_press_with_an_input_method),
    ("text_input_is_not_asked_forever", text_input_again::is_not_asked_forever),
    ("text_input_old_follows_a_menu", text_input_old::follows_a_menu),
    ("text_input_old_surface_is_destroyed", text_input_old::surface_is_destroyed),
    ("text_input_old_hostile_values", text_input_old::hostile_values),
    ("input_method_types_into_the_text_field", input_method_types_into_the_text_field),
    ("input_method_is_told_about_the_text_field", input_method_is_told_about_the_text_field),
    ("input_method_commit_with_another_serial_is_dropped", input_method_commit_with_another_serial_is_dropped),
    ("second_input_method_is_unavailable", second_input_method_is_unavailable),
    ("input_method_that_is_connected_is_told", input_method_that_is_connected_is_told),
    ("input_method_that_disconnects_is_not_connected_anymore", input_method_that_disconnects_is_not_connected_anymore),
    ("input_method_is_only_who_was_chosen", input_method_is_only_who_was_chosen),
    ("input_method_that_disconnects_leaves_typing_to_the_ui", input_method_that_disconnects_leaves_typing_to_the_ui),
    ("input_method_window_leaves_the_focus_to_the_text_field", input_method_window_leaves_the_focus_to_the_text_field),
    (
        "input_method_window_leaves_the_popup_with_the_text_field_open",
        input_method_window_leaves_the_popup_with_the_text_field_open,
    ),
    (
        "popup_opened_while_the_input_method_has_a_menu_is_closed",
        popup_opened_while_the_input_method_has_a_menu_is_closed,
    ),
    ("input_method_popup_and_keyboard_grab_do_nothing", input_method_popup_and_keyboard_grab_do_nothing),
    ("input_method_is_started_with_its_own_connection", input_method_is_started_with_its_own_connection),
    (
        "input_method_window_of_another_connection_leaves_the_focus",
        input_method_window_of_another_connection_leaves_the_focus,
    ),
    ("gaps_text_passwords_and_sensitive_data_are_sensitive", gaps_text::passwords_and_sensitive_data_are_sensitive),
    ("gaps_text_destroyed_text_inputs_do_not_count", gaps_text::destroyed_text_inputs_do_not_count),
    (
        "gaps_text_pending_text_input_state_does_not_survive_leaving",
        gaps_text::pending_text_input_state_does_not_survive_leaving,
    ),
    ("gaps_text_enable_drops_pending_text_input_state", gaps_text::enable_drops_pending_text_input_state),
    ("gaps_text_input_method_deletes_no_part_of_a_character", gaps_text::input_method_deletes_no_part_of_a_character),
    (
        "gaps_text_kept_surrounding_text_does_not_grow_without_limit",
        gaps_text::kept_surrounding_text_does_not_grow_without_limit,
    ),
    (
        "gaps_text_preedit_text_replaces_the_selection_in_the_kept_text",
        gaps_text::preedit_text_replaces_the_selection_in_the_kept_text,
    ),
    ("gaps_text_preedit_cursor_does_not_count_nul_bytes", gaps_text::preedit_cursor_does_not_count_nul_bytes),
    ("gaps_text_empty_cursor_rectangle_is_not_told", gaps_text::empty_cursor_rectangle_is_not_told),
    ("gaps_text_unavailable_input_method_gets_no_role_error", gaps_text::unavailable_input_method_gets_no_role_error),
    ("gaps_text_unavailable_input_method_types_nothing", gaps_text::unavailable_input_method_types_nothing),
    ("gaps_text_commits_without_the_keyboard_count", gaps_text::commits_without_the_keyboard_count),
    ("gaps_text_dropped_input_method_commit_leaves_nothing", gaps_text::dropped_input_method_commit_leaves_nothing),
    ("gaps_text_input_in_a_popup_with_a_shadow", gaps_text::text_input_in_a_popup_with_a_shadow),
    ("only_one_window_is_active", only_one_window_is_active),
    ("compositor_sizes_and_closes_windows", compositor_sizes_and_closes_windows),
    ("client_asks_to_be_moved", client_asks_to_be_moved),
    ("client_asks_to_be_resized", client_asks_to_be_resized),
    ("resize_drift_last_size_after_the_release", resize_drift::last_size_after_the_release),
    ("resize_drift_release_right_after_the_last_size", resize_drift::release_right_after_the_last_size),
    ("resize_drift_bottom_right_corner_moves_nothing", resize_drift::bottom_right_corner_moves_nothing),
    ("resize_drift_own_size_right_after_moves_nothing", resize_drift::own_size_right_after_moves_nothing),
    (
        "resize_drift_own_size_before_the_release_is_read",
        resize_drift::own_size_before_the_release_is_read_moves_nothing,
    ),
    ("resize_drift_own_size_before_anything_is_read", resize_drift::own_size_before_anything_is_read_moves_nothing),
    ("resize_drift_own_size_after_the_item_moved", resize_drift::own_size_after_the_item_moved_moves_nothing),
    (
        "resize_drift_own_size_after_the_item_moved_before_the_release_is_read",
        resize_drift::own_size_after_the_item_moved_before_the_release_is_read,
    ),
    ("resize_drift_size_that_never_comes_moves_nothing", resize_drift::size_that_never_comes_moves_nothing),
    ("resize_drift_subsurfaces_that_swap_sizes_move_nothing", resize_drift::subsurfaces_that_swap_sizes_move_nothing),
    ("resize_drift_refused_subsurface_is_not_the_last_size", resize_drift::refused_subsurface_is_not_the_last_size),
    ("late_client_ends_its_resize_with_the_last_size_twice", resize_drift::late_client_with_the_last_size_twice),
    ("late_client_ends_its_resize_with_a_new_last_size", resize_drift::late_client_with_a_new_last_size),
    ("late_client_ends_its_resize_within_the_limit", resize_drift::late_client_that_never_gets_there),
    ("late_client_ends_its_resize_without_an_answer", resize_drift::late_client_that_answers_nothing),
    ("late_client_ends_its_resize_with_an_acknowledgement", resize_drift::late_client_that_only_acknowledges_the_last),
    ("late_client_ends_its_resize_before_another_size", resize_drift::late_client_that_is_asked_for_another_size),
    ("late_client_ends_its_resize_by_another_size", resize_drift::late_client_that_skips_to_another_size),
    ("late_client_ends_its_resize_by_its_own_size", resize_drift::late_client_that_may_choose_its_size),
    ("late_client_ends_its_resize_while_maximized", resize_drift::late_client_that_is_maximized),
    (
        "late_client_ends_its_resize_while_maximized_before_the_release",
        resize_drift::late_client_that_is_maximized_before_the_release,
    ),
    ("late_client_ends_its_resize_by_hiding", resize_drift::late_client_that_hides),
    ("late_client_ends_its_resize_and_begins_another", resize_drift::late_client_that_is_resized_again),
    ("late_client_ends_its_resize_with_commits_that_wait", resize_drift::late_client_whose_commits_wait),
    ("client_size_of_a_grown_client_stays", client_size::of_a_grown_client_stays),
    ("client_size_is_that_of_the_window_geometry", client_size::is_that_of_the_window_geometry),
    (
        "client_size_that_was_never_asked_for_is_left_to_the_client",
        client_size::that_was_never_asked_for_is_left_to_the_client,
    ),
    ("client_size_that_is_not_answered_is_still_sent", client_size::that_is_not_answered_is_still_sent),
    ("client_size_of_a_maximized_or_fullscreen_window_stays", client_size::of_a_maximized_or_fullscreen_window_stays),
    ("client_size_follows_a_resize_by_the_pointer", client_size::follows_a_resize_by_the_pointer),
    ("client_size_can_be_asked_for_again", client_size::can_be_asked_for_again),
    ("client_size_that_the_client_rounds_is_asked_for_once", client_size::that_the_client_rounds_is_asked_for_once),
    ("client_size_that_the_client_rounds_is_not_corrected", client_size::that_the_client_rounds_is_not_corrected),
    ("client_size_drawn_in_during_a_resize_needs_no_answer", client_size::drawn_in_during_a_resize_needs_no_answer),
    (
        "client_size_drawn_in_before_it_is_asked_for_needs_no_answer",
        client_size::drawn_in_before_it_is_asked_for_needs_no_answer,
    ),
    ("client_size_drawn_in_while_maximized_needs_no_answer", client_size::drawn_in_while_maximized_needs_no_answer),
    ("hostile_client_cannot_move_its_window", hostile_moves::hostile_client_cannot_move_its_window),
    ("hostile_client_cannot_resize_its_window", hostile_moves::hostile_client_cannot_resize_its_window),
    ("hostile_move_of_a_window_without_the_press", hostile_moves::hostile_move_of_a_window_without_the_press),
    ("hostile_checks_let_subsurfaces_and_popups_move", hostile_moves::hostile_checks_let_subsurfaces_and_popups_move),
    ("hostile_minimum_size_does_no_harm", hostile_moves::hostile_minimum_size_does_no_harm),
    ("drag_escape_gives_up_a_drag", drag_escape::gives_up_a_drag),
    ("drag_escape_is_kept_from_clients_until_it_is_up", drag_escape::is_kept_from_clients_until_it_is_up),
    ("drag_escape_gives_up_a_drag_without_a_source", drag_escape::gives_up_a_drag_without_a_source),
    ("drag_escape_is_a_key_without_a_drag", drag_escape::is_a_key_without_a_drag),
    ("drag_escape_window_of_the_press_goes_after_it", drag_escape::window_of_the_press_goes_after_it),
    ("drag_escape_window_of_the_press_goes_after_the_source", drag_escape::window_of_the_press_goes_after_the_source),
    ("drag_escape_window_of_the_press_goes_before_it", drag_escape::window_of_the_press_goes_before_it),
    ("drag_escape_leaves_no_press_to_move_or_drag_with", drag_escape::leaves_no_press_to_move_or_drag_with),
    (
        "drag_escape_gives_the_pointer_back_to_a_window_kept_from_the_drag",
        drag_escape::gives_the_pointer_back_to_a_window_kept_from_the_drag,
    ),
    (
        "drag_escape_held_since_before_the_drag_stays_with_its_client",
        drag_escape::held_since_before_the_drag_stays_with_its_client,
    ),
    ("drag_escape_is_forgotten_when_the_keys_are_released", drag_escape::is_forgotten_when_the_keys_are_released),
    ("drag_feedback_follows_the_answers_of_the_target", drag_feedback::follows_the_answers_of_the_target),
    ("drag_feedback_follows_the_pointer", drag_feedback::follows_the_pointer),
    ("drag_feedback_of_actions_the_source_does_not_allow", drag_feedback::of_actions_the_source_does_not_allow),
    ("drag_feedback_over_a_target_with_an_old_device", drag_feedback::over_a_target_with_an_old_device),
    ("drag_feedback_of_a_source_with_an_old_device", drag_feedback::of_a_source_with_an_old_device),
    ("drag_feedback_does_not_wait_for_a_busy_source", drag_feedback::does_not_wait_for_a_busy_source),
    ("drag_feedback_leaves_a_drag_without_a_source_alone", drag_feedback::leaves_a_drag_without_a_source_alone),
    ("drag_feedback_ends_with_the_drag", drag_feedback::ends_with_the_drag),
    ("drag_target_gone_subsurface", drag_target_gone::subsurface),
    ("drag_target_gone_surface_of_a_subsurface", drag_target_gone::surface_of_a_subsurface),
    ("drag_target_gone_popup", drag_target_gone::popup),
    ("drag_target_gone_redrawing_target_is_told_nothing", drag_target_gone::redrawing_target_is_told_nothing),
    (
        "drag_target_gone_target_that_moves_its_content_is_told_with_the_next_motion",
        drag_target_gone::target_that_moves_its_content_is_told_with_the_next_motion,
    ),
    (
        "drag_target_gone_window_of_the_press_leaves_other_buttons",
        drag_target_gone::window_of_the_press_leaves_other_buttons,
    ),
    (
        "drag_target_gone_subsurface_of_the_press_with_a_busy_source",
        drag_target_gone::subsurface_of_the_press_with_a_busy_source,
    ),
    ("drag_target_gone_window_of_a_drag_without_a_source", drag_target_gone::window_of_a_drag_without_a_source),
    (
        "drag_target_gone_window_of_a_drag_without_a_source_that_is_elsewhere",
        drag_target_gone::window_of_a_drag_without_a_source_that_is_elsewhere,
    ),
    ("drag_goes_on_when_its_client_asks_for_a_move", drag_goes_on::when_its_client_asks_for_a_move),
    ("drag_goes_on_when_its_client_asks_for_a_resize", drag_goes_on::when_its_client_asks_for_a_resize),
    ("drag_goes_on_when_its_client_opens_a_menu", drag_goes_on::when_its_client_opens_a_menu),
    ("drag_goes_on_when_its_window_closes", drag_goes_on::when_its_window_closes),
    ("drag_goes_on_when_the_popup_it_is_from_closes", drag_goes_on::when_the_popup_it_is_from_closes),
    (
        "drag_goes_on_until_the_next_press_if_nobody_tells_of_the_release",
        drag_goes_on::until_the_next_press_if_nobody_tells_of_the_release,
    ),
    ("drag_goes_on_until_the_next_press_if_its_target_closes", drag_goes_on::until_the_next_press_if_its_target_closes),
    (
        "drag_goes_on_not_without_a_source_when_its_client_disconnects",
        drag_goes_on::not_without_a_source_when_its_client_disconnects,
    ),
    ("drag_goes_on_without_a_source_until_the_release", drag_goes_on::without_a_source_until_the_release),
    ("drag_goes_on_not_if_it_never_began", drag_goes_on::not_if_it_never_began),
    ("drag_goes_on_not_with_the_wrong_serial", drag_goes_on::not_with_the_wrong_serial),
    ("drag_leave_for_another_client", drag_leave::for_another_client),
    ("drag_leave_for_a_client_that_does_not_answer", drag_leave::for_a_client_that_does_not_answer),
    ("drag_leave_for_no_client", drag_leave::for_no_client),
    ("drag_leave_not_after_a_refusal", drag_leave::not_after_a_refusal),
    ("drag_leave_often_with_a_busy_source", drag_leave::often_with_a_busy_source),
    ("drag_leave_told_once_a_busy_source_reads", drag_leave::told_once_a_busy_source_reads),
    ("drag_leave_told_before_the_drop_over_nothing", drag_leave::told_before_the_drop_over_nothing),
    ("drag_leave_overtaken_before_the_drop", drag_leave::overtaken_before_the_drop),
    ("drag_leave_late_refusal_over_another_client", drag_leave::late_refusal_over_another_client),
    ("drag_leave_late_acceptance_over_nothing", drag_leave::late_acceptance_over_nothing),
    ("drag_rest_window_behind_one_that_closes", drag_rest::window_behind_one_that_closes),
    ("drag_rest_window_behind_one_that_is_minimized", drag_rest::window_behind_one_that_is_minimized),
    ("drag_rest_window_behind_one_that_hides_itself", drag_rest::window_behind_one_that_hides_itself),
    ("drag_rest_window_behind_one_that_is_refused", drag_rest::window_behind_one_that_is_refused),
    (
        "drag_rest_window_behind_one_with_an_old_device_that_closes",
        drag_rest::window_behind_one_with_an_old_device_that_closes,
    ),
    (
        "drag_rest_window_behind_one_with_an_old_device_that_hides_itself",
        drag_rest::window_behind_one_with_an_old_device_that_hides_itself,
    ),
    (
        "drag_rest_window_behind_one_with_an_old_device_that_is_refused",
        drag_rest::window_behind_one_with_an_old_device_that_is_refused,
    ),
    ("drag_rest_window_behind_a_popup_with_an_old_device", drag_rest::window_behind_a_popup_with_an_old_device),
    (
        "drag_rest_pointer_after_the_window_below_an_escaped_drag_closes",
        drag_rest::pointer_after_the_window_below_an_escaped_drag_closes,
    ),
    (
        "drag_rest_pointer_after_the_window_below_an_escaped_drag_hides_itself",
        drag_rest::pointer_after_the_window_below_an_escaped_drag_hides_itself,
    ),
    (
        "drag_rest_pointer_after_the_window_below_an_escaped_drag_is_refused",
        drag_rest::pointer_after_the_window_below_an_escaped_drag_is_refused,
    ),
    ("drag_rest_popup_that_reaches_out_of_its_window", drag_rest::popup_that_reaches_out_of_its_window),
    ("drag_rest_window_behind_a_shadow", drag_rest::window_behind_a_shadow),
    ("drag_rest_window_behind_the_shadow_of_a_popup", drag_rest::window_behind_the_shadow_of_a_popup),
    ("drag_rest_border_in_a_shadow", drag_rest::border_in_a_shadow),
    ("drag_rest_shadow_without_an_input_region", drag_rest::shadow_without_an_input_region),
    ("drag_rest_without_a_source_is_no_business_of_others", drag_rest::without_a_source_is_no_business_of_others),
    ("drag_rest_without_a_source_from_a_popup_that_closes", drag_rest::without_a_source_from_a_popup_that_closes),
    ("drag_rest_target_that_disconnects_after_the_drop", drag_rest::target_that_disconnects_after_the_drop),
    (
        "drag_rest_target_that_gives_up_the_offer_after_the_drop",
        drag_rest::target_that_gives_up_the_offer_after_the_drop,
    ),
    ("drag_rest_target_that_disconnects_after_it_finished", drag_rest::target_that_disconnects_after_it_finished),
    (
        "drag_rest_client_that_disconnects_after_a_drop_on_itself",
        drag_rest::client_that_disconnects_after_a_drop_on_itself,
    ),
    ("drag_rest_drop_on_a_busy_target_whose_window_moved", drag_rest::drop_on_a_busy_target_whose_window_moved),
    ("drag_rest_drop_on_a_target_that_moved_its_content", drag_rest::drop_on_a_target_that_moved_its_content),
    ("hostile_drags_with_the_press_of_another_client", hostile_drags::with_the_press_of_another_client),
    ("hostile_drags_during_the_drag_of_another_client", hostile_drags::during_the_drag_of_another_client),
    ("hostile_drags_twice_with_one_press", hostile_drags::twice_with_one_press),
    ("hostile_drags_checks_let_subsurfaces_and_popups_drag", hostile_drags::checks_let_subsurfaces_and_popups_drag),
    ("hostile_drags_checks_let_the_pointer_leave_first", hostile_drags::checks_let_the_pointer_leave_first),
    ("hostile_drags_actions_to_a_busy_source", hostile_drags::actions_to_a_busy_source),
    ("hostile_drags_last_action_before_the_drop", hostile_drags::last_action_before_the_drop),
    ("hostile_drags_actions_after_the_drop", hostile_drags::actions_after_the_drop),
    ("hostile_drags_actions_of_a_window_that_is_left", hostile_drags::actions_of_a_window_that_is_left),
    ("hostile_drags_checks_let_the_action_change", hostile_drags::checks_let_the_action_change),
    ("hostile_drags_late_action_of_a_window_that_is_left", hostile_drags::late_action_of_a_window_that_is_left),
    ("hostile_drags_last_action_before_the_end", hostile_drags::last_action_before_the_end),
    ("client_asks_to_be_maximized", client_asks_to_be_maximized),
    ("shell_window_menu_is_not_announced", shell_answers::window_menu_is_not_announced),
    ("shell_states_that_are_the_case_are_answered", shell_answers::states_that_are_the_case_are_answered),
    (
        "shell_decoration_modes_that_are_the_case_are_answered",
        shell_answers::decoration_modes_that_are_the_case_are_answered,
    ),
    ("shell_changes_are_answered_with_the_size_of_the_ui", shell_answers::changes_are_answered_with_the_size_of_the_ui),
    (
        "shell_change_waits_for_an_answer_that_comes_after_a_timer",
        shell_answers::change_waits_for_an_answer_that_comes_after_a_timer,
    ),
    ("shell_change_waits_when_the_window_is_activated", shell_answers::change_waits_when_the_window_is_activated),
    (
        "shell_change_waits_when_another_window_is_activated",
        shell_answers::change_waits_when_another_window_is_activated,
    ),
    ("shell_change_waits_when_the_window_is_minimized", shell_answers::change_waits_when_the_window_is_minimized),
    ("shell_change_waits_when_the_decoration_changes", shell_answers::change_waits_when_the_decoration_changes),
    ("shell_change_waits_when_the_ui_sets_the_state", shell_answers::change_waits_when_the_ui_sets_the_state),
    ("shell_change_waits_while_the_window_is_resized", shell_answers::change_waits_while_the_window_is_resized),
    ("shell_change_waits_when_a_resize_ends", shell_answers::change_waits_when_a_resize_ends),
    ("shell_change_before_the_first_content_is_answered", shell_answers::change_before_the_first_content_is_answered),
    ("shell_changes_without_an_answer_are_told", shell_answers::changes_without_an_answer_are_told),
    ("shell_change_of_a_window_that_goes_leaves_nothing", shell_answers::change_of_a_window_that_goes_leaves_nothing),
    ("shell_change_the_ui_takes_back_is_answered", shell_answers::change_the_ui_takes_back_is_answered),
    ("shell_change_waits_along_with_the_first_content", shell_answers::change_waits_along_with_the_first_content),
    (
        "shell_change_waits_for_a_ui_that_is_bound_meanwhile",
        shell_answers::change_waits_for_a_ui_that_is_bound_meanwhile,
    ),
    (
        "shell_change_waits_whatever_comes_with_the_first_content",
        shell_answers::change_waits_whatever_comes_with_the_first_content,
    ),
    (
        "shell_size_before_filling_is_told_to_a_ui_that_is_bound_meanwhile",
        shell_answers::size_before_filling_is_told_to_a_ui_that_is_bound_meanwhile,
    ),
    ("shell_edges_go_before_the_size_of_the_answer", shell_answers::edges_go_before_the_size_of_the_answer),
    (
        "shell_unanswered_change_comes_with_the_size_drawn_last",
        shell_answers::unanswered_change_comes_with_the_size_drawn_last,
    ),
    ("shell_answers_that_change_nothing_are_limited", shell_answers::answers_that_change_nothing_are_limited),
    ("shell_decoration_goes_with_its_object", shell_answers::decoration_goes_with_its_object),
    ("shell_empty_anchor_rectangle_is_allowed", shell_answers::empty_anchor_rectangle_is_allowed),
    ("shell_negative_anchor_rectangle_is_an_error", shell_answers::negative_anchor_rectangle_is_an_error),
    ("client_sets_the_cursor", client_sets_the_cursor),
    ("fill_states_of_the_ui_come_with_the_current_size", fill_size::states_of_the_ui_come_with_the_current_size),
    (
        "fill_states_of_the_client_come_with_the_current_size",
        fill_size::states_of_the_client_come_with_the_current_size,
    ),
    ("fill_size_stays_while_one_state_is_left", fill_size::size_stays_while_one_state_is_left),
    (
        "fill_states_before_the_first_size_come_with_that_of_the_output",
        fill_size::states_before_the_first_size_come_with_that_of_the_output,
    ),
    ("fill_size_from_before_the_request_is_told_with_it", fill_size::size_from_before_the_request_is_told_with_it),
    ("fill_size_of_the_ui_wins", fill_size::size_of_the_ui_wins),
    ("fill_no_size_of_the_ui_is_not_zero", fill_size::no_size_of_the_ui_is_not_zero),
    ("fixed_size_is_not_maximized_by_the_ui", fixed_size::is_not_maximized_by_the_ui),
    ("fixed_size_needs_both_directions", fixed_size::needs_both_directions),
    ("fixed_size_client_that_asks_is_answered", fixed_size::client_that_asks_is_answered),
    ("fixed_size_while_maximized_can_end_it", fixed_size::while_maximized_can_end_it),
    ("clients_draw_for_the_scale_of_the_output", clients_draw_for_the_scale_of_the_output),
    ("scale_rounded_buffer_is_shown_one_to_one", scale::rounded_buffer_is_shown_one_to_one),
    ("scale_leaves_other_buffers_at_their_logical_size", scale::other_buffers_keep_their_logical_size),
    ("scale_change_is_followed_without_a_commit", scale::change_is_followed_without_a_commit),
    ("scale_output_geometry_is_told_once", scale::geometry_is_told_once),
    ("color_representation_says_what_is_supported", color_representation::says_what_is_supported),
    (
        "color_representation_second_object_ends_only_the_client",
        color_representation::second_object_ends_only_the_client,
    ),
    (
        "color_representation_unsupported_value_ends_only_the_client",
        color_representation::unsupported_value_ends_only_the_client,
    ),
    (
        "color_representation_unknown_chroma_location_ends_only_the_client",
        color_representation::unknown_chroma_location_ends_only_the_client,
    ),
    (
        "color_representation_request_without_the_surface_ends_only_the_client",
        color_representation::request_without_the_surface_ends_only_the_client,
    ),
    (
        "color_representation_commit_of_rgb_as_video_ends_only_the_client",
        color_representation::commit_of_rgb_as_video_ends_only_the_client,
    ),
    ("color_representation_of_rgb_changes_nothing", color_representation::of_rgb_changes_nothing),
    ("xdg_output_is_offered", xdg_output::global_is_offered),
    ("xdg_output_follows_the_output", xdg_output::logical_position_and_size_follow_the_output),
    ("xdg_output_logical_size_comes_after_the_mode", xdg_output::logical_size_comes_after_the_mode),
    (
        "xdg_output_logical_size_comes_after_a_change_of_the_scale",
        xdg_output::logical_size_comes_after_a_change_of_the_scale,
    ),
    ("xdg_output_geometry_is_told_once", xdg_output::geometry_is_told_once),
    ("xdg_output_client_with_too_many_is_disconnected", xdg_output::client_with_too_many_is_disconnected),
    ("scale_window_enters_the_output_with_its_content", scale::window_enters_the_output_with_its_content),
    (
        "scale_window_enters_the_output_with_a_single_pixel_at_scale_2",
        scale::window_enters_the_output_with_a_single_pixel_at_scale_2,
    ),
    ("scale_popup_and_subsurface_enter_the_output", scale::popup_and_subsurface_enter_the_output),
    ("scale_popup_without_its_role_leaves_the_output", scale::popup_without_its_role_leaves_the_output),
    ("scale_drag_icon_leaves_the_output", scale::drag_icon_leaves_the_output),
    ("clipboard_goes_from_client_to_client", clipboard_goes_from_client_to_client),
    ("cursor_scale_fractional_cursor_is_one_to_one", cursor_scale::fractional_cursor_is_shown_one_to_one),
    ("cursor_scale_fractional_drag_icon_is_one_to_one", cursor_scale::fractional_drag_icon_is_shown_one_to_one),
    ("cursor_scale_change_tells_both_again", cursor_scale::change_of_the_scale_tells_both_again),
    ("cursor_scale_whole_scale_keeps_the_logical_size", cursor_scale::whole_scale_keeps_the_logical_size),
    ("late_pointer_enters_once_where_the_pointer_is", late_pointer::enters_once_where_the_pointer_is),
    ("late_pointer_enters_a_subsurface", late_pointer::enters_a_subsurface),
    ("late_pointer_old_one_enters_without_a_frame", late_pointer::old_one_enters_without_a_frame),
    ("late_pointer_of_another_client_is_told_nothing", late_pointer::of_another_client_is_told_nothing),
    ("late_pointer_enters_outside_of_the_window_with_a_press", late_pointer::enters_outside_of_the_window_with_a_press),
    ("late_pointer_enters_after_a_drag", late_pointer::enters_after_a_drag),
    (
        "late_pointer_of_a_busy_client_enters_at_the_last_position",
        late_pointer::of_a_busy_client_enters_at_the_last_position,
    ),
    ("late_pointer_offset_moves_the_hotspot", late_pointer::offset_moves_the_hotspot),
    ("late_pointer_offset_of_a_buffer_moves_the_hotspot", late_pointer::offset_of_a_buffer_moves_the_hotspot),
    ("primary_selection_goes_from_client_to_client", primary_selection_goes_from_client_to_client),
    (
        "hostile_clipboard_leaves_the_next_client_connected",
        hostile_selection::hostile_clipboard_leaves_the_next_client_connected,
    ),
    (
        "hostile_primary_selection_leaves_the_next_client_connected",
        hostile_selection::hostile_primary_selection_leaves_the_next_client_connected,
    ),
    ("hostile_drag_leaves_its_target_connected", hostile_selection::hostile_drag_leaves_its_target_connected),
    (
        "hostile_number_of_types_is_cut_for_each_source",
        hostile_selection::hostile_number_of_types_is_cut_for_each_source,
    ),
    ("hostile_devices_of_clients_that_left_are_forgotten", hostile_devices::of_clients_that_left_are_forgotten),
    ("hostile_devices_beyond_the_limit", hostile_devices::beyond_the_limit),
    ("hostile_devices_that_were_released_do_not_count", hostile_devices::that_were_released_do_not_count),
    ("lost_source_drag_ends_when_its_source_is_destroyed", lost_source::drag_ends_when_its_source_is_destroyed),
    ("lost_source_drag_ends_when_its_client_disconnects", lost_source::drag_ends_when_its_client_disconnects),
    ("lost_source_drag_ends_over_the_window_it_is_from", lost_source::drag_ends_over_the_window_it_is_from),
    ("lost_source_drag_ends_over_nothing", lost_source::drag_ends_over_nothing),
    (
        "lost_source_drag_goes_on_when_another_source_is_destroyed",
        lost_source::drag_goes_on_when_another_source_is_destroyed,
    ),
    (
        "lost_source_drop_arrives_when_the_source_is_destroyed_after_it",
        lost_source::drop_arrives_when_the_source_is_destroyed_after_it,
    ),
    (
        "lost_source_source_hears_of_a_target_that_finishes_without_a_type",
        lost_source::source_hears_of_a_target_that_finishes_without_a_type,
    ),
    (
        "lost_source_source_hears_of_a_target_that_finishes_without_an_action",
        lost_source::source_hears_of_a_target_that_finishes_without_an_action,
    ),
    (
        "lost_source_source_hears_of_a_target_that_prefers_two_actions",
        lost_source::source_hears_of_a_target_that_prefers_two_actions,
    ),
    (
        "lost_source_source_hears_of_a_target_that_goes_without_finishing",
        lost_source::source_hears_of_a_target_that_goes_without_finishing,
    ),
    (
        "lost_source_source_hears_nothing_more_of_a_target_that_finishes_twice",
        lost_source::source_hears_nothing_more_of_a_target_that_finishes_twice,
    ),
    (
        "lost_source_source_hears_nothing_more_of_a_target_that_goes_on_after_it_finished",
        lost_source::source_hears_nothing_more_of_a_target_that_goes_on_after_it_finished,
    ),
    (
        "lost_source_source_hears_once_of_a_target_that_finishes_before_the_drop",
        lost_source::source_hears_once_of_a_target_that_finishes_before_the_drop,
    ),
    (
        "lost_source_clipboard_is_empty_when_its_source_is_destroyed",
        lost_source::clipboard_is_empty_when_its_source_is_destroyed,
    ),
    (
        "lost_source_clipboard_is_empty_when_its_client_disconnects",
        lost_source::clipboard_is_empty_when_its_client_disconnects,
    ),
    (
        "lost_source_primary_selection_is_empty_when_its_source_is_destroyed",
        lost_source::primary_selection_is_empty_when_its_source_is_destroyed,
    ),
    (
        "lost_source_primary_selection_is_empty_when_its_client_disconnects",
        lost_source::primary_selection_is_empty_when_its_client_disconnects,
    ),
    (
        "lost_source_selection_stays_when_another_source_is_destroyed",
        lost_source::selection_stays_when_another_source_is_destroyed,
    ),
    (
        "lost_source_both_selections_are_empty_when_a_windowless_owner_destroys_its_sources",
        lost_source::both_selections_are_empty_when_a_windowless_owner_destroys_its_sources,
    ),
    (
        "lost_source_both_selections_are_empty_when_a_windowless_owner_disconnects",
        lost_source::both_selections_are_empty_when_a_windowless_owner_disconnects,
    ),
    (
        "lost_source_newer_selections_of_the_next_client_stay_when_the_old_sources_are_destroyed",
        lost_source::newer_selections_of_the_next_client_stay_when_the_old_sources_are_destroyed,
    ),
    (
        "lost_source_newer_selections_of_the_next_client_stay_when_the_old_owner_disconnects",
        lost_source::newer_selections_of_the_next_client_stay_when_the_old_owner_disconnects,
    ),
    (
        "lost_source_newer_selections_of_a_third_client_stay_when_the_old_sources_are_destroyed",
        lost_source::newer_selections_of_a_third_client_stay_when_the_old_sources_are_destroyed,
    ),
    (
        "lost_source_newer_selections_of_a_third_client_stay_when_the_old_owner_disconnects",
        lost_source::newer_selections_of_a_third_client_stay_when_the_old_owner_disconnects,
    ),
    ("text_is_dragged_from_window_to_window", text_is_dragged_from_window_to_window),
    ("selection_told_to_a_device_made_with_the_keyboard", selection_told::to_a_device_made_with_the_keyboard),
    ("selection_told_to_no_device_made_without_the_keyboard", selection_told::to_no_device_made_without_the_keyboard),
    ("selection_told_when_the_same_client_gets_the_keyboard_back", selection_told::when_the_keyboard_comes_back),
    ("selection_told_to_as_many_devices_as_allowed", selection_told::to_as_many_devices_as_allowed),
    ("selection_told_before_the_keyboard", selection_told::before_the_keyboard),
    ("selection_told_primary_after_the_keyboard", selection_told::primary_after_the_keyboard),
    ("selection_told_before_a_menu_gets_the_keyboard_back", selection_told::before_a_menu_gives_the_keyboard_back),
    ("selection_told_target_of_a_drag", selection_told::target_of_a_drag),
    ("selection_told_no_target_after_the_drop", selection_told::no_target_after_the_drop),
    ("selection_told_no_target_to_a_source_that_is_gone", selection_told::no_target_to_a_source_that_is_gone),
    ("selection_told_targets_to_a_busy_source", selection_told::targets_to_a_busy_source),
    ("old_drags_old_client_is_told_nothing_of_a_drag", old_drags::old_client_is_told_nothing_of_a_drag),
    ("old_drags_old_device_next_to_a_new_one_is_enough", old_drags::old_device_next_to_a_new_one_is_enough),
    ("old_drags_old_device_made_during_a_drag", old_drags::old_device_made_during_a_drag),
    ("old_drags_client_with_many_objects", old_drags::client_with_many_objects),
    (
        "old_drags_client_without_a_device_can_make_one_during_a_drag",
        old_drags::client_without_a_device_can_make_one_during_a_drag,
    ),
    ("old_drags_old_client_drags_to_others_but_not_to_itself", old_drags::old_client_drags_to_others_but_not_to_itself),
    (
        "old_drags_drag_without_a_source_is_told_to_its_old_client",
        old_drags::drag_without_a_source_is_told_to_its_old_client,
    ),
    (
        "old_drags_pointer_that_left_does_not_come_back_after_a_drag",
        old_drags::pointer_that_left_does_not_come_back_after_a_drag,
    ),
    ("drag_serial_begins_with_a_key_since_the_press", drag_serial::begins_with_a_key_since_the_press),
    (
        "drag_serial_begins_with_a_key_since_the_press_in_a_menu",
        drag_serial::begins_with_a_key_since_the_press_in_a_menu,
    ),
    ("drag_serial_older_than_the_press", drag_serial::older_than_the_press),
    ("drag_serial_from_the_future", drag_serial::from_the_future),
    ("drag_serial_after_the_release", drag_serial::after_the_release),
    ("drag_serial_of_a_client_without_the_press", drag_serial::of_a_client_without_the_press),
    ("drag_serial_of_a_press_that_became_a_move", drag_serial::of_a_press_that_became_a_move),
    ("drag_goes_by_the_stacking_of_items", drag_goes_by_the_stacking_of_items),
    ("stacking_order_replaces_what_was_told", stacking_order_replaces_what_was_told),
    ("stacking_of_unknown_toplevels_does_no_harm", stacking_of_unknown_toplevels_does_no_harm),
    ("drag_icon_is_shown", drag_icon_is_shown),
    ("drag_icon_is_moved_by_its_client", drag_icon_is_moved_by_its_client),
    ("drag_icon_follows_the_pointer_across_windows", drag_icon_follows_the_pointer_across_windows),
    ("drag_icon_goes_when_the_drag_is_over", drag_icon_goes_when_the_drag_is_over),
    ("drag_icon_counts_towards_the_limit_of_shared_memory", drag_icon_counts_towards_the_limit_of_shared_memory),
    ("activated_without_commit_follows_every_switch", activated_state::follows_every_switch),
    ("activated_without_commit_goes_on_when_the_active_window_closes", activated_state::goes_on_when_closed),
    ("activated_without_commit_ends_when_the_only_window_is_minimized", activated_state::ends_when_minimized),
    ("keys_are_released_when_the_keyboard_goes_elsewhere", keys_are_released_when_the_keyboard_goes_elsewhere),
    ("activating_a_window_that_is_gone_changes_nothing", activating_a_window_that_is_gone_changes_nothing),
    ("activation_order_decides_who_follows_a_minimized_window", activation_order::follows_a_minimized_window),
    ("activation_order_decides_who_follows_a_closed_window", activation_order::follows_a_closed_window),
    ("activation_order_ends_with_windows_never_activated", activation_order::ends_with_windows_never_activated),
    (
        "activation_order_follows_a_client_that_left_without_answering",
        activation_order::follows_a_client_that_left_without_answering,
    ),
    (
        "activation_order_follows_a_window_closed_before_it_answered",
        activation_order::follows_a_window_closed_before_it_answered,
    ),
    (
        "activation_order_stays_when_the_window_used_before_closes_without_answering",
        activation_order::stays_when_the_window_used_before_closes_without_answering,
    ),
    (
        "activation_order_activates_nothing_after_a_window_put_aside_closes_without_answering",
        activation_order::activates_nothing_after_a_window_put_aside_closes_without_answering,
    ),
    ("dialog_parent_follows_a_destroyed_dialog", dialog_parent::follows_a_destroyed_dialog),
    ("dialog_parent_follows_a_hidden_dialog", dialog_parent::follows_a_hidden_dialog),
    ("dialog_parent_does_not_follow_a_minimized_dialog", dialog_parent::does_not_follow_a_minimized_dialog),
    ("dialog_parent_that_is_minimized_stays_so", dialog_parent::that_is_minimized_stays_so),
    (
        "dialog_parent_that_went_before_the_dialog_is_passed_over",
        dialog_parent::that_went_before_the_dialog_is_passed_over,
    ),
    ("dialog_parent_of_a_dialog_is_a_dialog", dialog_parent::of_a_dialog_is_a_dialog),
    (
        "dialog_parent_that_cannot_be_active_gives_way_to_its_own",
        dialog_parent::that_cannot_be_active_gives_way_to_its_own,
    ),
    (
        "dialog_parent_that_goes_along_with_the_dialog_gives_way_to_its_own",
        dialog_parent::that_goes_along_with_the_dialog_gives_way_to_its_own,
    ),
    ("dialog_parent_that_is_made_again_counts", dialog_parent::that_is_made_again_counts),
    ("dialog_parent_in_a_circle_ends_the_search", dialog_parent::in_a_circle_ends_the_search),
    ("dialog_parent_in_a_plain_circle_is_an_error", dialog_parent::in_a_plain_circle_is_an_error),
    ("activation_timing_menu_opens_after_a_drop", activation_timing::menu_opens_after_a_drop),
    ("activation_timing_next_menu_opens_after_a_press", activation_timing::next_menu_opens_after_a_press),
    ("activation_timing_menu_opens_after_a_press_elsewhere", activation_timing::menu_opens_after_a_press_elsewhere),
    (
        "activation_timing_use_of_the_client_that_asked_keeps_its_request",
        activation_timing::use_of_the_client_that_asked_keeps_its_request,
    ),
    (
        "activation_timing_menu_that_activates_itself_brings_its_window",
        activation_timing::menu_that_activates_itself_brings_its_window,
    ),
    ("activation_timing_started_program_outlasts_a_drop", activation_timing::started_program_outlasts_a_drop),
    (
        "activation_timing_press_on_an_input_method_keeps_the_request",
        activation_timing::press_on_an_input_method_keeps_the_request,
    ),
    ("activation_timing_drop_on_nothing_keeps_the_request", activation_timing::drop_on_nothing_keeps_the_request),
    (
        "activation_timing_asked_for_after_the_press_is_followed",
        activation_timing::asked_for_after_the_press_is_followed,
    ),
    ("activation_token_hands_over_the_focus", activation_token_hands_over_the_focus),
    ("activation_token_brings_back_a_minimized_toplevel", activation_token_brings_back_a_minimized_toplevel),
    ("activation_token_needs_the_focus", activation_token_needs_the_focus),
    ("activation_token_needs_a_serial_of_the_client", activation_token_needs_a_serial_of_the_client),
    ("activation_token_works_once", activation_token_works_once),
    ("activation_token_that_is_invented_does_nothing", activation_token_that_is_invented_does_nothing),
    ("activation_tokens_are_limited_in_number", activation_tokens_are_limited_in_number),
    ("activation_token_waits_for_the_window_to_show", activation_token_waits_for_the_window_to_show),
    ("activation_token_does_not_end_the_grab_of_a_popup", activation_token_does_not_end_the_grab_of_a_popup),
    ("activation_token_does_not_end_a_move_or_resize", activation_token_does_not_end_a_move_or_resize),
    ("activation_token_does_not_end_a_drag", activation_token_does_not_end_a_drag),
    ("menu_focus_follows_a_click_on_another_window", menu_focus::follows_a_click_on_another_window),
    ("menu_focus_follows_when_the_client_closes_the_menu", menu_focus::follows_when_the_client_closes_the_menu),
    ("menu_focus_follows_when_the_client_disconnects", menu_focus::follows_when_the_client_disconnects),
    ("menu_focus_follows_to_another_window_of_the_client", menu_focus::follows_to_another_window_of_the_client),
    ("menu_focus_follows_when_a_move_ends_the_grab", menu_focus::follows_when_a_move_ends_the_grab),
    ("menu_focus_stays_without_another_activation", menu_focus::stays_without_another_activation),
    (
        "menu_focus_is_with_nobody_after_minimizing_the_only_window",
        menu_focus::is_with_nobody_after_minimizing_the_only_window,
    ),
    ("menu_focus_releases_keys_where_they_were_pressed", menu_focus::releases_keys_where_they_were_pressed),
    ("menu_focus_is_with_a_submenu_of_a_new_press", menu_focus::is_with_a_submenu_of_a_new_press),
    ("menu_focus_is_with_a_submenu_of_the_same_press", menu_focus::is_with_a_submenu_of_the_same_press),
    ("menu_focus_is_with_the_next_submenu", menu_focus::is_with_the_next_submenu),
    ("menu_focus_is_with_the_last_of_three_menus", menu_focus::is_with_the_last_of_three_menus),
    ("menu_focus_is_with_a_submenu_while_the_button_is_down", menu_focus::is_with_a_submenu_while_the_button_is_down),
    (
        "menu_focus_is_with_menus_opened_while_another_window_is_active",
        menu_focus::is_with_menus_opened_while_another_window_is_active,
    ),
    ("submenu_gets_the_keys", submenu::gets_the_keys),
    (
        "submenu_closed_by_its_client_leaves_the_keys_to_the_menu",
        submenu::closed_by_its_client_leaves_the_keys_to_the_menu,
    ),
    (
        "submenu_closed_with_its_menu_leaves_the_keys_to_the_active_window",
        submenu::closed_with_its_menu_leaves_the_keys_to_the_active_window,
    ),
    (
        "submenu_closed_for_a_press_in_its_window_leaves_the_keys_to_the_menu",
        submenu::closed_for_a_press_in_its_window_leaves_the_keys_to_the_menu,
    ),
    (
        "submenu_closed_by_its_client_gives_the_keyboard_back_at_once",
        submenu::closed_by_its_client_gives_the_keyboard_back_at_once,
    ),
    (
        "submenu_menu_replaced_by_the_next_gives_the_keyboard_back_in_between",
        submenu::menu_replaced_by_the_next_gives_the_keyboard_back_in_between,
    ),
    ("submenu_closed_with_its_menu_by_a_press_elsewhere", submenu::closed_with_its_menu_by_a_press_elsewhere),
    (
        "submenu_closed_before_a_press_elsewhere_closes_its_menu",
        submenu::closed_before_a_press_elsewhere_closes_its_menu,
    ),
    ("submenu_repeated_menus_do_not_end_a_busy_client", submenu::repeated_menus_do_not_end_a_busy_client),
    ("menu_focus_is_not_taken_by_a_submenu_of_a_closed_menu", menu_focus::is_not_taken_by_a_submenu_of_a_closed_menu),
    (
        "menu_focus_is_not_taken_by_way_of_a_popup_without_a_grab",
        menu_focus::is_not_taken_by_way_of_a_popup_without_a_grab,
    ),
    ("menu_focus_follows_while_a_submenu_is_on_its_way", menu_focus::follows_while_a_submenu_is_on_its_way),
    ("menu_focus_is_with_a_menu_opened_again_right_away", menu_focus::is_with_a_menu_opened_again_right_away),
    (
        "menu_focus_is_not_taken_by_a_client_used_before_the_other_window",
        menu_focus::is_not_taken_by_a_client_used_before_the_other_window,
    ),
    (
        "menu_focus_is_with_a_menu_for_a_press_in_a_window_that_was_not_active",
        menu_focus::is_with_a_menu_for_a_press_in_a_window_that_was_not_active,
    ),
    (
        "menu_focus_is_with_a_menu_after_activating_a_window_of_no_other_program",
        menu_focus::is_with_a_menu_after_activating_a_window_of_no_other_program,
    ),
    ("menu_focus_leaves_the_submenu_of_an_input_method_open", menu_focus::leaves_the_submenu_of_an_input_method_open),
    ("menu_without_grab_is_left_by_a_press_on_nothing", menu_without_grab::is_left_by_a_press_on_nothing),
    ("menu_without_grab_is_not_left_by_a_press_after_a_move", menu_without_grab::is_not_left_by_a_press_after_a_move),
    ("menu_without_grab_does_not_change_those_with_a_grab", menu_without_grab::does_not_change_those_with_a_grab),
    ("menu_without_grab_keeps_the_text_field", menu_without_grab::keeps_the_text_field),
    (
        "menu_without_grab_does_not_tell_of_a_cursor_that_was_unknown",
        menu_without_grab::does_not_tell_of_a_cursor_that_was_unknown,
    ),
    ("menu_without_grab_text_field_is_gone_with_the_keyboard", menu_without_grab::text_field_is_gone_with_the_keyboard),
    (
        "menu_without_grab_keeps_the_text_field_of_the_old_protocol",
        menu_without_grab::keeps_the_text_field_of_the_old_protocol,
    ),
    ("menu_without_grab_input_method_goes_on", menu_without_grab::input_method_goes_on),
    ("menu_without_grab_keys_that_are_held", menu_without_grab::keys_that_are_held),
    ("menu_without_grab_selections_are_told_once", menu_without_grab::selections_are_told_once),
    (
        "menu_without_grab_click_from_before_is_good_for_a_token",
        menu_without_grab::click_from_before_is_good_for_a_token,
    ),
    (
        "menu_without_grab_does_not_fill_the_connection_of_a_busy_client",
        menu_without_grab::does_not_fill_the_connection_of_a_busy_client,
    ),
    ("menu_focus_follows_after_nested_menus", menu_focus::follows_after_nested_menus),
    ("menu_focus_is_not_held_by_a_menu_that_was_closed", menu_focus::is_not_held_by_a_menu_that_was_closed),
    ("menu_focus_is_not_held_by_a_menu_that_was_refused", menu_focus::is_not_held_by_a_menu_that_was_refused),
    ("pointer_that_did_not_move_is_not_told", menu_pointer::pointer_that_did_not_move_is_not_told),
    ("surface_that_moves_below_the_pointer_is_told", menu_pointer::surface_that_moves_below_the_pointer_is_told),
    (
        "pointer_that_comes_back_to_the_same_place_is_told",
        menu_pointer::pointer_that_comes_back_to_the_same_place_is_told,
    ),
    ("menu_drag_is_dropped_on_another_window", menu_drag::is_dropped_on_another_window),
    ("menu_drag_from_a_submenu_is_dropped_on_another_window", menu_drag::from_a_submenu_is_dropped_on_another_window),
    ("menu_drag_is_cancelled_over_another_window", menu_drag::is_cancelled_over_another_window),
    (
        "menu_drag_from_a_submenu_is_cancelled_over_another_window",
        menu_drag::from_a_submenu_is_cancelled_over_another_window,
    ),
    ("menu_drag_from_a_menu_with_an_open_submenu", menu_drag::from_a_menu_with_an_open_submenu),
    (
        "menu_drag_leaves_the_pointer_to_the_window_below_the_menu",
        menu_drag::leaves_the_pointer_to_the_window_below_the_menu,
    ),
    ("menu_drag_leaves_the_keys_to_the_active_window", menu_drag::leaves_the_keys_to_the_active_window),
    ("menu_drag_begins_after_the_menu_was_closed", menu_drag::begins_after_the_menu_was_closed),
    ("menu_drag_needs_the_button_to_be_down", menu_drag::needs_the_button_to_be_down),
    ("menu_drag_needs_the_right_serial", menu_drag::needs_the_right_serial),
    ("menu_drag_is_not_for_another_client", menu_drag::is_not_for_another_client),
    ("menu_drag_needs_a_press_that_became_nothing_else", menu_drag::needs_a_press_that_became_nothing_else),
    ("menu_drag_leaves_the_menu_of_an_input_method_alone", menu_drag::leaves_the_menu_of_an_input_method_alone),
    (
        "menu_activation_of_the_menu_itself_does_not_undo_a_click_elsewhere",
        menu_activation::of_the_menu_itself_does_not_undo_a_click_elsewhere,
    ),
    (
        "menu_activation_of_the_menu_itself_does_not_bring_back_a_minimized_window",
        menu_activation::of_the_menu_itself_does_not_bring_back_a_minimized_window,
    ),
    (
        "menu_activation_of_another_window_does_not_undo_a_click_elsewhere",
        menu_activation::of_another_window_does_not_undo_a_click_elsewhere,
    ),
    (
        "menu_activation_of_another_window_outlasts_a_click_in_the_same_one",
        menu_activation::of_another_window_outlasts_a_click_in_the_same_one,
    ),
    ("menu_activation_asked_for_after_the_click_is_followed", menu_activation::asked_for_after_the_click_is_followed),
    (
        "menu_activation_of_a_started_program_outlasts_a_click_elsewhere",
        menu_activation::of_a_started_program_outlasts_a_click_elsewhere,
    ),
    ("menu_pointer_returns_to_the_window", menu_pointer::returns_to_the_window),
    ("menu_pointer_clicks_the_window_without_moving", menu_pointer::clicks_the_window_without_moving),
    ("menu_pointer_waits_for_the_button", menu_pointer::waits_for_the_button),
    ("menu_pointer_that_left_stays_away", menu_pointer::that_left_stays_away),
    ("menu_pointer_next_tap_is_where_the_finger_is", menu_pointer::next_tap_is_where_the_finger_is),
    ("menu_pointer_next_wheel_is_where_the_pointer_is", menu_pointer::next_wheel_is_where_the_pointer_is),
    ("menu_pointer_stays_away_from_a_minimized_window", menu_pointer::stays_away_from_a_minimized_window),
    ("menu_pointer_stays_away_after_a_move", menu_pointer::stays_away_after_a_move),
    ("menu_pointer_goes_to_the_window_it_is_over", menu_pointer::goes_to_the_window_it_is_over),
    ("menu_pointer_stays_where_a_click_closed_the_menu", menu_pointer::stays_where_a_click_closed_the_menu),
    ("menu_pointer_returns_without_the_keyboard", menu_pointer::returns_without_the_keyboard),
    ("menu_pointer_stays_with_an_input_method", menu_pointer::stays_with_an_input_method),
    ("menu_pointer_click_is_good_for_a_late_token", menu_pointer::click_is_good_for_a_late_token),
    ("menu_pointer_click_is_no_good_without_the_keyboard", menu_pointer::click_is_no_good_without_the_keyboard),
    ("menu_pointer_click_is_no_good_after_another_window", menu_pointer::click_is_no_good_after_another_window),
    ("menu_pointer_click_is_no_good_after_nobody", menu_pointer::click_is_no_good_after_nobody),
    ("unmap_hands_on_the_focus", unmap::hands_on_the_focus),
    ("unmap_of_the_only_window_leaves_the_focus_with_nobody", unmap::of_the_only_window_leaves_the_focus_with_nobody),
    ("unmap_closes_the_menu", unmap::closes_the_menu),
    ("unmap_closes_other_popups", unmap::closes_other_popups),
    ("unmap_starts_the_window_over", unmap::starts_the_window_over),
    ("unmap_forgets_that_a_size_was_answered", unmap::forgets_that_a_size_was_answered),
    ("unmap_takes_the_pointer", unmap::takes_the_pointer),
    ("unmap_releases_the_button_of_its_press", unmap::releases_the_button_of_its_press),
    ("unmap_ends_a_move_and_a_resize", unmap::ends_a_move_and_a_resize),
    ("unmap_of_a_drag_target_is_not_dropped_on", unmap::of_a_drag_target_is_not_dropped_on),
    ("unmap_of_a_drag_source_leaves_the_drag_going", unmap::of_a_drag_source_leaves_the_drag_going),
    ("unmap_of_an_input_method_ends_its_press_and_menu", unmap::of_an_input_method_ends_its_press_and_menu),
    ("unmap_refuses_a_menu_in_the_hidden_window", unmap::refuses_a_menu_in_the_hidden_window),
    ("unmap_keeps_a_popup_in_the_hidden_window_from_view", unmap::keeps_a_popup_in_the_hidden_window_from_view),
    ("destroyed_window_releases_the_button_of_its_press", unmap::destroyed_window_releases_the_button_of_its_press),
    ("destroyed_window_leaves_its_drag_going", unmap::destroyed_window_leaves_its_drag_going),
    ("menu_switch_activated_window_gets_the_keys", menu_switch::activated_window_gets_the_keys),
    (
        "menu_switch_activated_window_gets_the_keys_from_nested_menus",
        menu_switch::activated_window_gets_the_keys_from_nested_menus,
    ),
    (
        "menu_switch_activated_window_of_the_same_client_gets_the_keys",
        menu_switch::activated_window_of_the_same_client_gets_the_keys,
    ),
    ("menu_switch_activated_window_keeps_its_own_menu", menu_switch::activated_window_keeps_its_own_menu),
    ("menu_switch_keys_are_released_in_the_menu", menu_switch::keys_are_released_in_the_menu),
    ("menu_switch_menu_of_an_input_method_stays_open", menu_switch::menu_of_an_input_method_stays_open),
    ("menu_switch_minimized_window_hands_on_the_keys", menu_switch::minimized_window_hands_on_the_keys),
    ("menu_switch_minimized_only_window_gets_no_keys", menu_switch::minimized_only_window_gets_no_keys),
    (
        "menu_switch_minimized_window_that_is_not_active_gets_no_keys",
        menu_switch::minimized_window_that_is_not_active_gets_no_keys,
    ),
    ("minimized_window_ends_a_press", minimized_use::ends_a_press),
    ("minimized_window_ends_a_move", minimized_use::ends_a_move),
    ("minimized_window_ends_a_resize", minimized_use::ends_a_resize),
    ("minimized_window_is_not_scrolled", minimized_use::is_not_scrolled),
    ("minimized_window_leaves_no_press_when_it_closes", minimized_use::leaves_no_press_when_it_closes),
    ("minimized_window_leaves_its_drag_going", minimized_use::leaves_its_drag_going),
    ("minimized_window_gets_no_pointer_after_a_drag_over_it", minimized_use::gets_no_pointer_after_a_drag_over_it),
    (
        "refused_window_gets_no_pointer_after_a_drag_over_it",
        minimized_use::refused_gets_no_pointer_after_a_drag_over_it,
    ),
    ("minimized_window_opens_no_menu", minimized_use::opens_no_menu),
    (
        "minimized_window_opens_no_menu_while_another_window_of_its_client_is_active",
        minimized_use::opens_no_menu_while_another_window_of_its_client_is_active,
    ),
    ("menu_without_content_gives_the_keyboard_back", minimized_use::menu_without_content_gives_the_keyboard_back),
    (
        "submenu_without_content_leaves_the_keyboard_to_its_menu",
        minimized_use::submenu_without_content_leaves_the_keyboard_to_its_menu,
    ),
    ("menu_that_is_refused_closes_its_submenu", minimized_use::menu_that_is_refused_closes_its_submenu),
    ("menu_switch_closed_window_hands_on_the_keys", menu_switch::closed_window_hands_on_the_keys),
    (
        "menu_switch_closed_window_that_leaves_its_menu_hands_on_the_keys",
        menu_switch::closed_window_that_leaves_its_menu_hands_on_the_keys,
    ),
    (
        "menu_switch_closed_only_window_leaves_the_keys_to_the_next",
        menu_switch::closed_only_window_leaves_the_keys_to_the_next,
    ),
    (
        "menu_switch_closed_window_that_is_not_active_hands_on_the_keys",
        menu_switch::closed_window_that_is_not_active_hands_on_the_keys,
    ),
    (
        "menu_switch_closed_window_that_leaves_its_surface_hands_on_the_keys",
        menu_switch::closed_window_that_leaves_its_surface_hands_on_the_keys,
    ),
    ("menu_switch_disconnected_window_hands_on_the_keys", menu_switch::disconnected_window_hands_on_the_keys),
    (
        "menu_switch_disconnected_only_window_leaves_the_keys_to_the_next",
        menu_switch::disconnected_only_window_leaves_the_keys_to_the_next,
    ),
    ("menu_switch_disconnected_windows_hand_on_the_keys", menu_switch::disconnected_windows_hand_on_the_keys),
    ("grab_left_by_a_move", grab_left::by_a_move),
    ("grab_left_by_a_resize", grab_left::by_a_resize),
    ("grab_left_by_a_drag", grab_left::by_a_drag),
    ("grab_left_by_a_closed_window", grab_left::by_a_closed_window),
    ("grab_left_by_a_closed_window_without_the_pointer", grab_left::by_a_closed_window_without_the_pointer),
    ("grab_left_by_a_closed_window_for_the_next_menu", grab_left::by_a_closed_window_for_the_next_menu),
    ("grab_left_by_a_minimized_input_method", grab_left::by_a_minimized_input_method),
    ("grab_left_by_a_closed_input_method_window", grab_left::by_a_closed_input_method_window),
    ("grab_left_to_a_submenu_of_an_input_method", grab_left::to_a_submenu_of_an_input_method),
    ("grab_left_pointer_leaves_a_menu_without_content", grab_left::pointer_leaves_a_menu_without_content),
    ("grab_left_minimized_window_is_not_given_the_pointer", grab_left::minimized_window_is_not_given_the_pointer),
    (
        "grab_left_press_of_a_minimized_window_is_not_released_elsewhere",
        grab_left::press_of_a_minimized_window_is_not_released_elsewhere,
    ),
    (
        "grab_left_press_in_the_menu_of_a_minimized_window_is_not_released_elsewhere",
        grab_left::press_in_the_menu_of_a_minimized_window_is_not_released_elsewhere,
    ),
    ("grab_left_press_that_closes_a_menu_gets_its_release", grab_left::press_that_closes_a_menu_gets_its_release),
    ("grab_left_press_that_closes_a_menu_can_drag", grab_left::press_that_closes_a_menu_can_drag),
    ("last_window_takes_the_keyboard_with_it", last_window_takes_the_keyboard_with_it),
    ("button_reported_twice_is_down_once", button_reported_twice_is_down_once),
    ("client_with_an_impossible_buffer_is_disconnected", client_with_an_impossible_buffer_is_disconnected),
    ("hostile_pool_size_ends_only_the_client", hostile_requests::hostile_pool_size_ends_only_the_client),
    (
        "hostile_stacking_on_itself_ends_only_the_client",
        hostile_requests::hostile_stacking_on_itself_ends_only_the_client,
    ),
    (
        "hostile_stacking_on_no_sibling_ends_only_the_client",
        hostile_requests::hostile_stacking_on_no_sibling_ends_only_the_client,
    ),
    ("hostile_negative_damage_is_ignored", hostile_requests::hostile_negative_damage_is_ignored),
    (
        "hostile_empty_damage_with_a_viewport_does_no_harm",
        hostile_requests::hostile_empty_damage_with_a_viewport_does_no_harm,
    ),
    ("hostile_regions_are_ignored_or_clipped", hostile_requests::hostile_regions_are_ignored_or_clipped),
    ("hostile_subsurface_far_away_is_brought_near", hostile_requests::hostile_subsurface_far_away_is_brought_near),
    (
        "hostile_subsurface_far_from_a_window_geometry_is_brought_near",
        hostile_requests::hostile_subsurface_far_from_a_window_geometry_is_brought_near,
    ),
    ("hostile_nested_subsurfaces_far_away_add_up", hostile_requests::hostile_nested_subsurfaces_far_away_add_up),
    (
        "hostile_subsurface_of_a_popup_far_away_is_brought_near",
        hostile_requests::hostile_subsurface_of_a_popup_far_away_is_brought_near,
    ),
    ("hostile_damage_with_a_transform_does_no_harm", hostile_requests::hostile_damage_with_a_transform_does_no_harm),
    (
        "hostile_damage_limit_leaves_everything_damaged",
        hostile_requests::hostile_damage_limit_leaves_everything_damaged,
    ),
    ("hostile_files_that_are_not_read_end_only_the_client", hostile_files::that_are_not_read_end_only_the_client),
    ("hostile_files_that_are_not_closed_end_only_the_client", hostile_files::that_are_not_closed_end_only_the_client),
    #[cfg(target_pointer_width = "32")]
    ("hostile_files_with_the_number_of_a_pool_do_no_harm", hostile_files::with_the_number_of_a_pool_do_no_harm),
    ("hostile_files_checks_let_files_on_a_disk_be_shown", hostile_files::checks_let_files_on_a_disk_be_shown),
    ("hostile_files_checks_let_files_in_a_tmpfs_be_shown", hostile_files::checks_let_files_in_a_tmpfs_be_shown),
    ("hostile_files_of_huge_pages_end_only_the_client", hostile_files::of_huge_pages_end_only_the_client),
    ("hostile_files_of_a_mount_elsewhere_end_only_the_client", hostile_files::of_a_mount_elsewhere_end_only_the_client),
    (
        "hostile_files_that_are_mounted_elsewhere_end_only_the_client",
        hostile_files::that_are_mounted_elsewhere_end_only_the_client,
    ),
    (
        "hostile_files_below_an_overlay_elsewhere_end_only_the_client",
        hostile_files::below_an_overlay_elsewhere_end_only_the_client,
    ),
    (
        "hostile_files_checks_let_files_of_a_mount_elsewhere_be_shown",
        hostile_files::checks_let_files_of_a_mount_elsewhere_be_shown,
    ),
    (
        "hostile_files_that_cannot_be_replaced_end_only_the_client",
        hostile_files::that_cannot_be_replaced_end_only_the_client,
    ),
    (
        "hostile_files_that_grow_until_they_cannot_be_replaced_end_only_the_client",
        hostile_files::that_grow_until_they_cannot_be_replaced_end_only_the_client,
    ),
    ("hostile_files_checks_let_pools_grow_with_few_addresses", hostile_files::checks_let_pools_grow_with_few_addresses),
    (
        "hostile_files_that_are_not_closed_can_get_the_clipboard",
        hostile_files::that_are_not_closed_can_get_the_clipboard,
    ),
    ("hostile_files_that_are_not_closed_can_be_too_many", hostile_files::that_are_not_closed_can_be_too_many),
    (
        "hostile_files_that_are_not_closed_can_get_the_primary_selection",
        hostile_files::that_are_not_closed_can_get_the_primary_selection,
    ),
    ("hostile_files_that_are_not_closed_can_get_a_drag", hostile_files::that_are_not_closed_can_get_a_drag),
    ("hostile_files_checks_let_sockets_get_the_clipboard", hostile_files::checks_let_sockets_get_the_clipboard),
    (
        "hostile_files_checks_let_slow_sockets_get_all_of_the_clipboard",
        hostile_files::checks_let_slow_sockets_get_all_of_the_clipboard,
    ),
    ("subsurface_is_a_view_of_its_window", subsurface_is_a_view_of_its_window),
    (
        "subsurface_moves_desynchronized_with_a_commit_of_the_parent",
        subsurface_moves::desynchronized_with_a_commit_of_the_parent,
    ),
    (
        "subsurface_moves_desynchronized_with_a_commit_of_an_outer_subsurface",
        subsurface_moves::desynchronized_with_a_commit_of_an_outer_subsurface,
    ),
    (
        "subsurface_moves_synchronized_only_with_a_commit_of_the_parent",
        subsurface_moves::synchronized_only_with_a_commit_of_the_parent,
    ),
    (
        "subsurface_moves_nested_in_a_synchronized_one_only_with_the_window",
        subsurface_moves::nested_in_a_synchronized_one_only_with_the_window,
    ),
    ("subsurface_moves_window_follows_a_desynchronized_one", subsurface_moves::window_follows_a_desynchronized_one),
    ("subsurface_moves_destroyed_leaves_at_once", subsurface_moves::destroyed_leaves_at_once),
    ("subsurface_moves_window_shrinks_without_a_role", subsurface_moves::window_shrinks_without_a_role),
    ("subsurface_moves_window_shrinks_without_a_surface", subsurface_moves::window_shrinks_without_a_surface),
    ("subsurface_moves_window_shrinks_without_nested_ones", subsurface_moves::window_shrinks_without_nested_ones),
    ("subsurface_moves_popup_moves_back_without_one", subsurface_moves::popup_moves_back_without_one),
    (
        "subsurface_moves_placed_above_only_with_a_commit_of_the_parent",
        subsurface_moves::placed_above_only_with_a_commit_of_the_parent,
    ),
    (
        "subsurface_moves_placed_below_only_with_a_commit_of_the_parent",
        subsurface_moves::placed_below_only_with_a_commit_of_the_parent,
    ),
    (
        "subsurface_moves_restacked_in_a_synchronized_one_only_with_the_window",
        subsurface_moves::restacked_in_a_synchronized_one_only_with_the_window,
    ),
    (
        "subsurface_moves_restacked_several_times_before_a_commit",
        subsurface_moves::restacked_several_times_before_a_commit,
    ),
    ("subsurface_moves_restacked_next_to_one_that_is_gone", subsurface_moves::restacked_next_to_one_that_is_gone),
    ("subsurface_moves_made_anew_begins_on_top", subsurface_moves::made_anew_begins_on_top),
    ("subsurface_moves_smaller_window_is_asked_for", subsurface_moves::smaller_window_is_asked_for),
    ("subsurface_moves_pointer_follows_the_smaller_window", subsurface_moves::pointer_follows_the_smaller_window),
    ("commit_cost_size_as_a_window_is_maximized", commit_cost::size_as_a_window_is_maximized),
    ("commit_cost_size_as_a_resize_begins", commit_cost::size_as_a_resize_begins),
    ("commit_cost_size_as_a_subsurface_goes", commit_cost::size_as_a_subsurface_goes),
    ("commit_cost_size_of_what_is_behind_a_minimized_window", commit_cost::size_of_what_is_behind_a_minimized_window),
    ("taken_out_popup_moves_under_the_pointer", taken_out::popup_moves_under_the_pointer),
    ("taken_out_menu_moves_under_the_pointer", taken_out::menu_moves_under_the_pointer),
    ("taken_out_popup_moves_too_often", taken_out::popup_moves_too_often),
    ("taken_out_nothing_moves_under_the_pointer", taken_out::nothing_moves_under_the_pointer),
    ("taken_out_popup_moves_under_a_drag", taken_out::popup_moves_under_a_drag),
    ("taken_out_role_gives_its_memory_back", taken_out::role_gives_its_memory_back),
    ("taken_out_role_makes_room_for_what_was_refused", taken_out::role_makes_room_for_what_was_refused),
    ("taken_out_nested_gives_its_memory_back", taken_out::nested_gives_its_memory_back),
    ("taken_out_shown_again_with_a_new_role", taken_out::shown_again_with_a_new_role),
    ("taken_out_new_one_is_shown_with_a_commit_of_its_parent", taken_out::new_one_is_shown_with_a_commit_of_its_parent),
    (
        "taken_out_content_from_before_the_role_waits_for_the_parent",
        taken_out::content_from_before_the_role_waits_for_the_parent,
    ),
    (
        "taken_out_single_pixel_moves_with_the_commit_of_its_new_parent",
        taken_out::single_pixel_moves_with_the_commit_of_its_new_parent,
    ),
    (
        "taken_out_nested_moves_with_the_commit_of_its_new_parent",
        taken_out::nested_moves_with_the_commit_of_its_new_parent,
    ),
    (
        "taken_out_made_anew_waits_for_another_commit_of_its_parent",
        taken_out::made_anew_waits_for_another_commit_of_its_parent,
    ),
    ("pointer_order_subsurface_below_its_parent", pointer_order::subsurface_below_its_parent),
    ("pointer_order_subsurface_above_its_parent", pointer_order::subsurface_above_its_parent),
    ("look_under_pointer_when_the_role_is_destroyed", look_under::when_the_role_is_destroyed),
    ("look_under_pointer_when_a_subsurface_moves", look_under::when_a_subsurface_moves),
    ("look_under_pointer_when_a_subsurface_moves_below_it", look_under::when_a_subsurface_moves_below_it),
    ("look_under_pointer_when_the_content_is_taken_away", look_under::when_the_content_is_taken_away),
    ("look_under_pointer_when_the_geometry_changes", look_under::when_the_geometry_changes),
    ("look_under_pointer_when_the_geometry_changes_too_often", look_under::when_the_geometry_changes_too_often),
    (
        "look_under_pointer_when_the_geometry_changes_with_the_wheel",
        look_under::when_the_geometry_changes_with_the_wheel,
    ),
    ("look_under_pointer_when_the_geometry_changes_with_a_key", look_under::when_the_geometry_changes_with_a_key),
    ("look_under_pointer_after_a_press", look_under::after_a_press),
    ("look_under_pointer_repeats_nothing", look_under::repeats_nothing),
    ("look_under_pointer_repeats_nothing_in_a_menu", look_under::repeats_nothing_in_a_menu),
    ("pointer_order_two_that_overlap", pointer_order::two_that_overlap),
    ("pointer_order_restacked", pointer_order::restacked),
    ("pointer_order_nested", pointer_order::nested),
    ("pointer_order_input_regions", pointer_order::input_regions),
    ("pointer_order_popup_with_subsurfaces", pointer_order::popup_with_subsurfaces),
    ("pointer_order_popup_without_a_geometry", pointer_order::popup_without_a_geometry),
    ("pointer_late_destroyed_subsurface_gives_way", pointer_late::destroyed_subsurface_gives_way),
    ("pointer_late_destroyed_subsurface_with_the_button_down", pointer_late::destroyed_subsurface_with_the_button_down),
    ("pointer_late_closed_popup_over_an_item_that_moved", pointer_late::closed_popup_over_an_item_that_moved),
    ("pointer_late_refused_window_is_not_given_the_pointer", pointer_late::refused_window_is_not_given_the_pointer),
    ("single_pixel_window_has_the_size_of_its_viewport", single_pixel_window_has_the_size_of_its_viewport),
    ("single_pixel_subsurface_stays_premultiplied", single_pixel_subsurface_stays_premultiplied),
    ("single_pixel_buffer_frees_shared_memory", single_pixel_buffer_frees_shared_memory),
    ("popup_is_a_view_that_takes_the_pointer", popup_is_a_view_that_takes_the_pointer),
    ("popup_order_submenu_is_above_its_menu", popup_order::submenu_is_above_its_menu),
    ("popup_order_three_levels_are_above_each_other", popup_order::three_levels_are_above_each_other),
    ("popup_order_the_later_of_two_is_on_top", popup_order::the_later_of_two_is_on_top),
    ("popup_order_a_submenu_stays_below_the_next_popup", popup_order::a_submenu_stays_below_the_next_popup),
    ("popup_order_is_kept_when_a_popup_closes", popup_order::is_kept_when_a_popup_closes),
    ("popup_order_does_not_depend_on_which_is_shown_first", popup_order::does_not_depend_on_which_is_shown_first),
    ("popup_order_of_three_the_middle_one_can_close", popup_order::of_three_the_middle_one_can_close),
    ("popup_order_is_kept_when_a_popup_is_shown_again", popup_order::is_kept_when_a_popup_is_shown_again),
    ("popup_order_a_surface_used_again_is_on_top", popup_order::a_surface_used_again_is_on_top),
    ("popup_edges_flips", popup_edges::flips),
    ("popup_edges_slides", popup_edges::slides),
    ("popup_edges_is_resized", popup_edges::is_resized),
    ("popup_edges_stays_where_there_is_room", popup_edges::stays_where_there_is_room),
    ("popup_edges_stays_when_nothing_is_allowed", popup_edges::stays_when_nothing_is_allowed),
    ("popup_edges_stays_without_a_told_position", popup_edges::stays_without_a_told_position),
    ("popup_edges_nested_goes_by_its_parent", popup_edges::nested_goes_by_its_parent),
    ("popup_edges_repositioned_is_adjusted", popup_edges::repositioned_is_adjusted),
    ("popup_edges_is_shown_where_it_was_told_to_be", popup_edges::is_shown_where_it_was_told_to_be),
    ("popup_edges_extreme_values_do_no_harm", popup_edges::extreme_values_do_no_harm),
    ("popup_edges_in_a_popup_without_a_parent_does_no_harm", popup_edges::in_a_popup_without_a_parent_does_no_harm),
    ("popup_edges_far_from_the_output_goes_only_so_far", popup_edges::far_from_the_output_goes_only_so_far),
    ("hostile_popup_does_not_get_the_keys", hostile_popups::does_not_get_the_keys),
    ("hostile_popup_checks_leave_menus_alone", hostile_popups::checks_leave_menus_alone),
    (
        "hostile_popup_checks_leave_menus_of_input_methods_alone",
        hostile_popups::checks_leave_menus_of_input_methods_alone,
    ),
    ("hostile_popup_checks_leave_menus_after_a_tap_alone", hostile_popups::checks_leave_menus_after_a_tap_alone),
    ("hostile_popup_is_its_own_parent", hostile_popups::is_its_own_parent),
    ("hostile_popups_are_the_parents_of_each_other", hostile_popups::are_the_parents_of_each_other),
    ("hostile_popups_are_nested_too_deep", hostile_popups::are_nested_too_deep),
    ("hostile_popups_are_moved_below_others", hostile_popups::are_moved_below_others),
    ("hostile_popup_is_made_twice", hostile_popups::is_made_twice),
    ("hostile_popups_are_made_again", hostile_popups::are_made_again),
    ("hostile_popups_are_refused", hostile_popups::are_refused),
    ("hostile_popup_without_a_surface_is_its_own_parent", hostile_popups::without_a_surface_is_its_own_parent),
    ("hostile_popups_of_clients_that_left_are_forgotten", hostile_popups::of_clients_that_left_are_forgotten),
    ("hover_menu_gets_no_keys", hover_menu::gets_no_keys),
    ("hover_menu_leaves_the_keys_when_the_client_closes_it", hover_menu::leaves_the_keys_when_the_client_closes_it),
    ("hover_menu_leaves_the_keys_after_a_press_elsewhere", hover_menu::leaves_the_keys_after_a_press_elsewhere),
    ("hover_menu_leaves_the_keys_when_the_client_leaves", hover_menu::leaves_the_keys_when_the_client_leaves),
    ("hover_menu_opens_on_a_press", hover_menu::opens_on_a_press),
    ("hover_menu_opens_after_the_release", hover_menu::opens_after_the_release),
    ("hover_menu_needs_a_press_since_the_pointer_came", hover_menu::needs_a_press_since_the_pointer_came),
    ("hover_menu_opens_after_a_tap", hover_menu::opens_after_a_tap),
    ("hover_menu_opens_submenus_without_a_press", hover_menu::opens_submenus_without_a_press),
    ("hover_menu_opens_the_next_menu_without_a_press", hover_menu::opens_the_next_menu_without_a_press),
    ("hover_menu_opens_with_a_key", hover_menu::opens_with_a_key),
    ("hover_menu_opens_in_an_input_method", hover_menu::opens_in_an_input_method),
    ("hover_menu_opens_in_windows_of_the_same_client", hover_menu::opens_in_windows_of_the_same_client),
    ("hover_menu_opens_after_a_drop", hover_menu::opens_after_a_drop),
    ("hover_menu_is_no_matter_without_a_grab", hover_menu::is_no_matter_without_a_grab),
    ("decoration_follows_what_was_agreed", decoration_follows_what_was_agreed),
    ("hostile_configures_decoration_modes_without_an_answer", hostile_configures::decoration_modes_without_an_answer),
    (
        "hostile_configures_positions_of_a_popup_without_an_answer",
        hostile_configures::positions_of_a_popup_without_an_answer,
    ),
    (
        "hostile_configures_windows_that_come_and_go_without_an_answer",
        hostile_configures::windows_that_come_and_go_without_an_answer,
    ),
    (
        "hostile_configures_popups_that_come_and_go_without_an_answer",
        hostile_configures::popups_that_come_and_go_without_an_answer,
    ),
    ("hostile_configures_states_without_an_answer", hostile_configures::states_without_an_answer),
    ("hostile_configures_another_window_is_minimized", hostile_configures::another_window_is_minimized),
    ("hostile_configures_another_window_is_closed", hostile_configures::another_window_is_closed),
    ("hostile_configures_another_window_is_activated", hostile_configures::another_window_is_activated),
    ("hostile_configures_answers_leave_the_client_connected", hostile_configures::answers_leave_the_client_connected),
    ("hostile_configures_of_the_ui_are_not_limited", hostile_configures::of_the_ui_are_not_limited),
    ("buffer_that_is_too_large_is_not_shown", buffer_that_is_too_large_is_not_shown),
    ("shared_memory_of_all_clients_is_limited", shared_memory_of_all_clients_is_limited),
    ("limit_of_shared_memory_can_be_changed", limit_of_shared_memory_can_be_changed),
    ("refused_lowering_the_limit_shows_what_fits_then", refusals::lowering_the_limit_shows_what_fits_then),
    (
        "refused_a_buffer_that_is_too_large_is_said_to_be_so_without_room_too",
        refusals::a_buffer_that_is_too_large_is_said_to_be_so_without_room_too,
    ),
    (
        "refused_a_buffer_that_cannot_be_read_is_not_said_to_lack_room",
        refusals::a_buffer_that_cannot_be_read_is_not_said_to_lack_room,
    ),
    (
        "refused_the_focus_moves_on_from_a_window_that_is_refused",
        refusals::the_focus_moves_on_from_a_window_that_is_refused,
    ),
    (
        "refused_the_focus_does_not_move_to_what_is_refused_or_types",
        refusals::the_focus_does_not_move_to_what_is_refused_or_types,
    ),
    ("refused_a_cursor_that_is_refused_leaves_a_pointer", refusals::a_cursor_that_is_refused_leaves_a_pointer),
    ("refused_a_menu_that_is_refused_is_closed", refusals::a_menu_that_is_refused_is_closed),
    (
        "refused_the_menu_of_a_window_that_is_refused_is_closed",
        refusals::the_menu_of_a_window_that_is_refused_is_closed,
    ),
    ("refused_window_releases_the_button_of_its_press", refused_use::releases_the_button_of_its_press),
    ("refused_window_takes_its_cursor_along", refused_use::takes_its_cursor_along),
    ("refused_window_ends_a_move_and_a_resize", refused_use::ends_a_move_and_a_resize),
    ("refused_window_leaves_its_drag_going", refused_use::leaves_its_drag_going),
    ("refused_window_is_not_activated", refused_use::is_not_activated),
    ("refused_windows_in_turn_without_an_answer_to_configures", refused_use::in_turn_without_an_answer),
    ("refused_windows_shown_by_freed_memory_without_an_answer", refused_use::shown_by_freed_memory_without_an_answer),
    ("buffer_damage_is_all_that_is_converted", buffer_damage_is_all_that_is_converted),
    ("damage_of_commits_without_a_buffer_does_not_pile_up", damage_limit::of_commits_without_a_buffer_does_not_pile_up),
    (
        "damage_of_commits_without_a_buffer_of_a_subsurface_does_not_pile_up",
        damage_limit::of_commits_without_a_buffer_of_a_subsurface_does_not_pile_up,
    ),
    (
        "damage_up_to_the_limit_is_converted_alone_and_beyond_it_all_is",
        damage_limit::up_to_the_limit_is_converted_alone_and_beyond_it_all_is,
    ),
    (
        "damage_of_commits_that_wait_for_the_parent_does_not_pile_up",
        damage_limit::of_commits_that_wait_for_the_parent_does_not_pile_up,
    ),
    ("damage_that_is_not_committed_does_not_pile_up", damage_limit::that_is_not_committed_does_not_pile_up),
    ("surface_damage_is_scaled_with_the_buffer", surface_damage_is_scaled_with_the_buffer),
    ("surface_damage_goes_through_the_viewport", surface_damage_goes_through_the_viewport),
    ("viewport_source_is_all_that_is_shown", viewport::source_is_all_that_is_shown),
    ("viewport_fractional_source_is_rounded_to_whole_pixels", viewport::fractional_source_is_rounded_to_whole_pixels),
    ("viewport_source_is_scaled_with_the_buffer", viewport::source_is_scaled_with_the_buffer),
    ("viewport_source_can_change_without_a_new_buffer", viewport::source_can_change_without_a_new_buffer),
    (
        "viewport_source_that_changes_and_changes_back_leaves_nothing_stale",
        viewport::source_that_changes_and_changes_back_leaves_nothing_stale,
    ),
    ("viewport_damage_is_moved_into_the_source", viewport::damage_is_moved_into_the_source),
    (
        "viewport_part_with_a_pixel_for_each_of_the_output_is_shown_one_to_one",
        viewport::part_with_a_pixel_for_each_of_the_output_is_shown_one_to_one,
    ),
    ("viewport_subsurface_shows_its_source", viewport::subsurface_shows_its_source),
    (
        "viewport_uncommitted_state_of_a_subsurface_waits_for_its_commit",
        viewport::uncommitted_state_of_a_subsurface_waits_for_its_commit,
    ),
    (
        "viewport_uncommitted_scale_of_a_subsurface_waits_for_its_commit",
        viewport::uncommitted_scale_of_a_subsurface_waits_for_its_commit,
    ),
    (
        "viewport_preparing_a_larger_buffer_for_a_subsurface_is_no_error",
        viewport::preparing_a_larger_buffer_for_a_subsurface_is_no_error,
    ),
    ("viewport_scale_changes_without_a_new_buffer", viewport::scale_changes_without_a_new_buffer),
    ("viewport_scale_and_source_change_without_a_new_buffer", viewport::scale_and_source_change_without_a_new_buffer),
    (
        "viewport_scale_and_source_of_a_single_pixel_change_without_a_new_buffer",
        viewport::scale_and_source_of_a_single_pixel_change_without_a_new_buffer,
    ),
    ("viewport_scale_of_a_subsurface_changes_with_the_parent", viewport::scale_of_a_subsurface_changes_with_the_parent),
    (
        "viewport_damage_of_commits_that_waited_is_not_misplaced",
        viewport::damage_of_commits_that_waited_is_not_misplaced,
    ),
    (
        "viewport_source_that_changes_back_while_it_waits_leaves_nothing_stale",
        viewport::source_that_changes_back_while_it_waits_leaves_nothing_stale,
    ),
    (
        "viewport_one_commit_that_waited_is_converted_by_its_damage",
        viewport::one_commit_that_waited_is_converted_by_its_damage,
    ),
    ("viewport_cursor_shows_its_source", viewport::cursor_shows_its_source),
    (
        "viewport_only_the_source_counts_towards_the_memory_limit",
        viewport::only_the_source_counts_towards_the_memory_limit,
    ),
    ("viewport_popup_source_without_destination", viewport_children::popup::without_destination),
    ("viewport_popup_source_with_destination", viewport_children::popup::with_destination),
    ("viewport_popup_source_changes_alone", viewport_children::popup::changes_alone),
    ("viewport_popup_source_is_taken_back", viewport_children::popup::is_taken_back),
    ("viewport_popup_source_with_fractions", viewport_children::popup::with_fractions),
    ("viewport_popup_source_with_a_buffer_scale", viewport_children::popup::with_a_buffer_scale),
    ("viewport_popup_subsurface_source_without_destination", viewport_children::popup_subsurface::without_destination),
    ("viewport_popup_subsurface_source_with_destination", viewport_children::popup_subsurface::with_destination),
    ("viewport_popup_subsurface_source_changes_alone", viewport_children::popup_subsurface::changes_alone),
    ("viewport_popup_subsurface_source_is_taken_back", viewport_children::popup_subsurface::is_taken_back),
    ("viewport_popup_subsurface_source_with_fractions", viewport_children::popup_subsurface::with_fractions),
    ("viewport_popup_subsurface_source_with_a_buffer_scale", viewport_children::popup_subsurface::with_a_buffer_scale),
    ("viewport_cursor_source_without_destination", viewport_children::cursor::without_destination),
    ("viewport_cursor_source_with_destination", viewport_children::cursor::with_destination),
    ("viewport_cursor_source_changes_alone", viewport_children::cursor::changes_alone),
    ("viewport_cursor_source_is_taken_back", viewport_children::cursor::is_taken_back),
    ("viewport_cursor_source_with_fractions", viewport_children::cursor::with_fractions),
    ("viewport_cursor_source_with_a_buffer_scale", viewport_children::cursor::with_a_buffer_scale),
    ("viewport_drag_icon_source_without_destination", viewport_children::drag_icon::without_destination),
    ("viewport_drag_icon_source_with_destination", viewport_children::drag_icon::with_destination),
    ("viewport_drag_icon_source_changes_alone", viewport_children::drag_icon::changes_alone),
    ("viewport_drag_icon_source_is_taken_back", viewport_children::drag_icon::is_taken_back),
    ("viewport_drag_icon_source_with_fractions", viewport_children::drag_icon::with_fractions),
    ("viewport_drag_icon_source_with_a_buffer_scale", viewport_children::drag_icon::with_a_buffer_scale),
    ("viewport_drag_icon_offset_is_of_the_surface", viewport_children::offset_is_of_the_surface),
    ("viewport_cursor_offset_is_of_the_surface", viewport_children::hotspot_offset_is_of_the_surface),
    ("viewport_hostile_sources_end_only_the_client", viewport::hostile_sources_end_only_the_client),
    (
        "buffer_of_another_size_with_little_damage_is_shown_whole",
        buffer_of_another_size_with_little_damage_is_shown_whole,
    ),
    ("buffer_of_another_size_without_damage_is_shown", buffer_of_another_size_without_damage_is_shown),
    (
        "buffer_of_another_format_is_shown_whole_whatever_its_damage",
        buffer_of_another_format_is_shown_whole_whatever_its_damage,
    ),
    (
        "buffer_with_a_transform_is_shown_whole_whatever_its_damage",
        buffer_with_a_transform_is_shown_whole_whatever_its_damage,
    ),
    (
        "shm_formats_colors_and_alpha_are_where_the_format_has_them",
        shm_formats::colors_and_alpha_are_where_the_format_has_them,
    ),
    ("shm_formats_only_the_damage_is_converted", shm_formats::only_the_damage_is_converted),
    ("shm_formats_only_the_source_of_a_viewport_is_shown", shm_formats::only_the_source_of_a_viewport_is_shown),
    ("shm_formats_transform_is_undone", shm_formats::transform_is_undone),
    (
        "shm_formats_another_format_is_converted_whole_whatever_its_damage",
        shm_formats::another_format_is_converted_whole_whatever_its_damage,
    ),
    ("shm_formats_opaque_region_hides_the_alpha", shm_formats::opaque_region_hides_the_alpha),
    ("every_transform_is_undone", transforms::every_transform_is_undone),
    ("every_transform_with_a_buffer_scale", transforms::every_transform_with_a_buffer_scale),
    ("every_transform_with_a_viewport_source", transforms::every_transform_with_a_viewport_source),
    ("every_transform_with_a_scale_and_a_source", transforms::every_transform_with_a_scale_and_a_source),
    (
        "every_transform_is_converted_whole_whatever_the_damage",
        transforms::every_transform_is_converted_whole_whatever_the_damage,
    ),
    ("every_transform_without_its_alpha", transforms::every_transform_without_its_alpha),
    ("transform_changes_without_a_new_buffer", transforms::transform_changes_without_a_new_buffer),
    (
        "transform_of_a_subsurface_changes_with_the_parent",
        transforms::transform_of_a_subsurface_changes_with_the_parent,
    ),
    (
        "transform_that_changes_and_changes_back_leaves_nothing_stale",
        transforms::transform_that_changes_and_changes_back_leaves_nothing_stale,
    ),
    (
        "transform_that_moves_the_source_out_of_the_buffer",
        transforms::transform_that_moves_the_source_out_of_the_buffer,
    ),
    ("transform_of_a_drag_icon", transforms::transform_of_a_drag_icon),
    ("transform_of_a_cursor", transforms::transform_of_a_cursor),
    ("transform_of_a_single_pixel_changes_nothing", transforms::transform_of_a_single_pixel_changes_nothing),
    (
        "transform_is_shown_one_to_one_at_a_fractional_scale",
        transforms::transform_is_shown_one_to_one_at_a_fractional_scale,
    ),
    ("transform_keeps_the_logical_size_at_other_scales", transforms::transform_keeps_the_logical_size_at_other_scales),
    ("damage_outside_of_the_buffer_does_no_harm", damage_outside_of_the_buffer_does_no_harm),
    ("flood_of_damage_costs_no_more_than_the_whole_buffer", flood_of_damage_costs_no_more_than_the_whole_buffer),
    (
        "first_buffer_after_a_refusal_is_shown_whole_whatever_its_damage",
        first_buffer_after_a_refusal_is_shown_whole_whatever_its_damage,
    ),
    (
        "shared_memory_after_a_single_pixel_is_shown_whole_whatever_its_damage",
        shared_memory_after_a_single_pixel_is_shown_whole_whatever_its_damage,
    ),
    ("commits_handled_together_are_converted_once", commits_handled_together_are_converted_once),
    ("damage_of_commits_handled_together_adds_up", damage_of_commits_handled_together_adds_up),
    ("other_buffer_in_between_voids_the_damage", other_buffer_in_between_voids_the_damage),
    ("buffer_that_was_replaced_is_not_refused", buffer_that_was_replaced_is_not_refused),
    ("surfaces_can_swap_their_shared_memory", surfaces_can_swap_their_shared_memory),
    (
        "client_without_the_memory_of_its_buffer_is_disconnected",
        client_without_the_memory_of_its_buffer_is_disconnected,
    ),
    ("sizes_that_are_no_sizes_do_no_harm", sizes_that_are_no_sizes_do_no_harm),
    ("busy_client_catches_up_with_everything", busy_client::catches_up_with_everything),
    ("busy_client_is_told_the_last_of_all_by_itself", busy_client::is_told_the_last_of_all_by_itself),
    ("busy_client_gets_the_position_before_a_press_and_a_key", busy_client::gets_the_position_before_a_press_and_a_key),
    (
        "busy_client_gets_what_was_scrolled_with_a_modifier_before_it_is_released",
        busy_client::gets_what_was_scrolled_with_a_modifier_before_it_is_released,
    ),
    (
        "busy_client_gets_what_was_scrolled_with_a_modifier_before_it_goes_up",
        busy_client::gets_what_was_scrolled_with_a_modifier_before_it_goes_up,
    ),
    ("busy_client_survives_keys_that_repeat_or_go_elsewhere", busy_client::survives_keys_that_repeat_or_go_elsewhere),
    (
        "busy_client_gets_what_was_scrolled_before_the_pointer_moves_on",
        busy_client::gets_what_was_scrolled_before_the_pointer_moves_on,
    ),
    (
        "busy_client_has_room_for_what_is_typed_after_the_pointer_moved",
        busy_client::has_room_for_what_is_typed_after_the_pointer_moved,
    ),
    ("busy_client_keeps_the_pointer_while_a_button_is_down", busy_client::keeps_the_pointer_while_a_button_is_down),
    ("busy_client_catches_up_with_a_drag", busy_client::catches_up_with_a_drag),
    ("busy_client_does_not_keep_a_drag", busy_client::does_not_keep_a_drag),
    ("busy_client_has_a_menu_open", busy_client::has_a_menu_open),
    (
        "busy_client_starts_a_drag_from_a_menu_of_a_window_that_was_never_active",
        busy_client::starts_a_drag_from_a_menu_of_a_window_that_was_never_active,
    ),
    ("busy_client_is_resized_by_its_edge", busy_client::is_resized_by_its_edge),
    ("busy_client_window_goes_with_a_client_that_is_ended", busy_client::window_goes_with_a_client_that_is_ended),
    ("programs_are_started_without_a_shell", programs_are_started_without_a_shell),
    ("scrolling_by_extreme_distances_does_no_harm", scrolling::extreme_distances_do_no_harm),
    ("scrolling_kept_for_a_busy_client_stays_in_bounds", scrolling::what_is_kept_for_a_busy_client_stays_in_bounds),
    ("scrolling_in_small_steps_adds_up_to_whole_notches", scrolling::small_steps_add_up_to_whole_notches),
    ("scrolling_leaves_nothing_over_for_the_next_client", scrolling::what_is_left_over_is_not_for_the_next_client),
    ("scrolling_by_nothing_sends_nothing", scrolling::scrolling_by_nothing_sends_nothing),
    ("late_faults_focus_within_a_client_with_many_objects", late_faults::focus_within_a_client_with_many_objects),
    ("late_faults_many_subsurfaces_destroyed", late_faults::many_subsurfaces_destroyed_next_to_many_toplevels),
    ("late_faults_popup_of_a_hidden_window", late_faults::popup_of_a_window_that_was_hidden_goes_by_no_old_position),
    ("late_faults_ui_comes_to_rest", late_faults::ui_that_sets_a_state_in_every_event_comes_to_rest),
    ("late_faults_client_gets_its_answer", late_faults::client_gets_its_answer_from_a_ui_that_sets_the_same_state),
    ("bound_ui_rows_are_updated_in_place", bound_ui::rows_are_updated_in_place),
    ("bound_ui_row_goes_with_its_window", bound_ui::row_goes_with_its_window),
    ("view_rows_added_at_the_bottom", view_rows::added_at_the_bottom),
    ("view_rows_added_in_the_middle", view_rows::added_in_the_middle),
    ("view_rows_added_on_top", view_rows::added_on_top),
    ("view_rows_added_below_a_popup", view_rows::added_below_a_popup),
    ("view_rows_two_added_at_once", view_rows::two_added_at_once),
    ("view_rows_removed_in_the_middle", view_rows::removed_in_the_middle),
    ("view_rows_replaced_by_another", view_rows::replaced_by_another),
    ("view_rows_in_a_new_order", view_rows::in_a_new_order),
    ("bound_ui_rows_tell_what_the_window_is_like", bound_ui::rows_tell_what_the_window_is_like),
    ("bound_ui_callbacks_reach_the_clients", bound_ui::callbacks_reach_the_clients),
    ("bound_ui_negative_numbers_for_text_fields", bound_ui::negative_numbers_for_text_fields),
    ("bound_ui_sizes_come_with_the_bounds_of_the_window", bound_ui::sizes_come_with_the_bounds_of_the_window),
    ("app_calls_sizes_are_rounded_and_limited", app_calls::sizes_are_rounded_and_limited),
    ("app_calls_output_is_what_the_bound_window_is", app_calls::output_is_what_the_bound_window_is),
    ("app_calls_starting_a_program_changes_nothing_here", app_calls::starting_a_program_changes_nothing_here),
    ("app_calls_connection_goes_with_the_input_method", app_calls::connection_goes_with_the_input_method),
    (
        "app_calls_program_gets_the_environment_of_the_application",
        app_calls::program_gets_the_environment_of_the_application,
    ),
    ("app_calls_what_goes_wrong_is_reported", app_calls::what_goes_wrong_is_reported),
    (
        "app_calls_runtime_directory_that_does_not_do_is_explained",
        app_calls::runtime_directory_that_does_not_do_is_explained,
    ),
    ("app_calls_gpu_limit_is_not_that_of_shared_memory", app_calls::gpu_limit_is_not_that_of_shared_memory),
    (
        "app_calls_refusal_is_reported_although_the_handler_binds",
        app_calls::refusal_is_reported_although_the_handler_binds,
    ),
    ("bound_all_keys_go_down_and_up", bound_all::keys_go_down_and_up),
    ("bound_all_rows_tell_whose_the_window_is", bound_all::rows_tell_whose_the_window_is),
    ("bound_all_the_row_that_goes_is_that_of_the_window", bound_all::the_row_that_goes_is_that_of_the_window),
    ("bound_all_rows_tell_what_is_done_with_the_window", bound_all::rows_tell_what_is_done_with_the_window),
    ("bound_all_cursor_is_told_with_its_size_and_hotspot", bound_all::cursor_is_told_with_its_size_and_hotspot),
    (
        "bound_all_text_field_is_told_with_its_place_and_purpose",
        bound_all::text_field_is_told_with_its_place_and_purpose,
    ),
    ("bound_all_drag_is_told_with_the_place_of_its_icon", bound_all::drag_is_told_with_the_place_of_its_icon),
    ("bound_all_callbacks_about_windows_reach_the_clients", bound_all::callbacks_about_windows_reach_the_clients),
    ("bound_all_pointer_callbacks_reach_the_clients", bound_all::pointer_callbacks_reach_the_clients),
    ("bound_all_items_that_move_and_are_stacked", bound_all::items_that_move_and_are_stacked),
    ("bound_all_text_callbacks_reach_the_text_field", bound_all::text_callbacks_reach_the_text_field),
    ("bound_all_shell_command_is_launched", bound_all::shell_command_is_launched),
    ("bound_ui_says_why_there_are_no_buffers_on_the_gpu", bound_ui::says_why_there_are_no_buffers_on_the_gpu),
    ("from_ui_distances_and_positions_that_are_no_numbers", from_ui::distances_and_positions_that_are_no_numbers),
    (
        "accept_too_few_descriptors_for_a_compositor_are_an_error",
        accept::too_few_descriptors_for_a_compositor_are_an_error,
    ),
    ("program_start_ended_program_leaves_no_zombie", program_start::ended_program_leaves_no_zombie),
    ("hostile_receive_of_a_long_type", hostile_receive::long_type),
    (
        "program_does_not_get_the_wayland_socket_of_the_application",
        program_start::program_does_not_get_the_wayland_socket_of_the_application,
    ),
    (
        "program_is_not_started_without_a_thread_to_wait_for_it",
        program_start::program_is_not_started_without_a_thread_to_wait_for_it,
    ),
    (
        "program_that_cannot_be_executed_is_an_error_with_sigchld_ignored",
        program_start::program_that_cannot_be_executed_is_an_error_with_sigchld_ignored,
    ),
    ("program_of_a_shell_command_is_not_read_as_options", program_start::shell_command_is_not_read_as_options),
    ("threads_missing_for_a_new_compositor_are_an_error", program_start::compositor_without_threads_is_an_error),
    ("threads_missing_later_do_not_matter_to_a_pool", program_start::first_pool_goes_without_another_thread),
    ("hostile_xdg_window_geometry_without_a_size", hostile_xdg::window_geometry_without_a_size),
    ("hostile_xdg_window_geometry_of_extreme_size", hostile_xdg::window_geometry_of_extreme_size),
    ("hostile_xdg_negative_minimum_and_maximum_size", hostile_xdg::negative_minimum_and_maximum_size),
    ("hostile_xdg_checks_leave_sizes_of_zero_alone", hostile_xdg::checks_leave_sizes_of_zero_alone),
    ("hostile_xdg_positioner_with_forbidden_sizes", hostile_xdg::positioner_with_forbidden_sizes),
    ("hostile_xdg_positioner_with_extreme_values", hostile_xdg::positioner_with_extreme_values),
    (
        "hostile_xdg_extreme_positioner_places_the_popup_at_the_limit",
        hostile_xdg::extreme_positioner_places_the_popup_at_the_limit,
    ),
    ("hostile_sizes_popup_geometry_ends_with_its_surfaces", hostile_sizes::popup_geometry_ends_with_its_surfaces),
    ("hostile_sizes_checks_leave_popups_with_shadows_alone", hostile_sizes::checks_leave_popups_with_shadows_alone),
    (
        "hostile_sizes_checks_leave_popups_with_subsurfaces_alone",
        hostile_sizes::checks_leave_popups_with_subsurfaces_alone,
    ),
    ("hostile_sizes_destination_of_a_window_is_cut_down", hostile_sizes::destination_of_a_window_is_cut_down),
    (
        "hostile_sizes_destination_of_other_surfaces_is_cut_down",
        hostile_sizes::destination_of_other_surfaces_is_cut_down,
    ),
    ("hostile_sizes_destination_and_geometry_of_a_popup", hostile_sizes::destination_and_geometry_of_a_popup),
    (
        "hostile_sizes_destination_with_a_source_and_a_transform",
        hostile_sizes::destination_with_a_source_and_a_transform,
    ),
    ("hostile_sizes_destination_of_a_part_of_a_subsurface", hostile_sizes::destination_of_a_part_of_a_subsurface),
    ("hostile_sizes_destination_of_a_single_pixel_buffer", hostile_sizes::destination_of_a_single_pixel_buffer),
    (
        "hostile_sizes_destination_without_a_size_is_still_an_error",
        hostile_sizes::destination_without_a_size_is_still_an_error,
    ),
    ("hostile_sizes_source_without_a_size_is_still_an_error", hostile_sizes::source_without_a_size_is_still_an_error),
    ("hostile_sizes_destination_can_be_unset", hostile_sizes::destination_can_be_unset),
    ("hostile_sizes_popup_that_is_too_wide_takes_no_input", hostile_sizes::popup_that_is_too_wide_takes_no_input),
    ("hostile_sizes_popup_that_is_too_high_takes_no_input", hostile_sizes::popup_that_is_too_high_takes_no_input),
    (
        "hostile_sizes_popup_counts_again_when_there_is_room_for_it",
        hostile_sizes::popup_counts_again_when_there_is_room_for_it,
    ),
    (
        "hostile_sizes_resting_pointer_follows_what_is_shown_of_a_popup",
        hostile_sizes::resting_pointer_follows_what_is_shown_of_a_popup,
    ),
    (
        "hostile_sizes_popup_that_is_not_shown_counts_for_its_subsurfaces",
        hostile_sizes::popup_that_is_not_shown_counts_for_its_subsurfaces,
    ),
    (
        "hostile_sizes_subsurface_of_a_popup_that_is_not_shown_takes_no_input",
        hostile_sizes::subsurface_of_a_popup_that_is_not_shown_takes_no_input,
    ),
    (
        "hostile_sizes_submenu_of_a_menu_that_is_not_shown_counts",
        hostile_sizes::submenu_of_a_menu_that_is_not_shown_counts,
    ),
    ("hostile_sizes_popups_in_popups_end_at_the_limit", hostile_sizes::popups_in_popups_end_at_the_limit),
    (
        "hostile_sizes_popup_is_not_moved_by_a_subsurface_that_is_not_shown",
        hostile_sizes::popup_is_not_moved_by_a_subsurface_that_is_not_shown,
    ),
    (
        "hostile_sizes_subsurface_that_is_not_shown_takes_no_input",
        hostile_sizes::subsurface_that_is_not_shown_takes_no_input,
    ),
    (
        "hostile_sizes_subsurface_that_is_not_shown_makes_no_window_larger",
        hostile_sizes::subsurface_that_is_not_shown_makes_no_window_larger,
    ),
    ("hostile_sizes_window_geometry_ends_with_what_is_shown", hostile_sizes::window_geometry_ends_with_what_is_shown),
    (
        "hostile_sizes_window_follows_the_limit_that_hides_its_subsurface",
        hostile_sizes::window_follows_the_limit_that_hides_its_subsurface,
    ),
    (
        "hostile_sizes_subsurface_in_one_that_is_not_shown_counts",
        hostile_sizes::subsurface_in_one_that_is_not_shown_counts,
    ),
    (
        "hostile_sizes_subsurface_that_is_not_shown_changes_no_size_that_is_asked_for",
        hostile_sizes::subsurface_that_is_not_shown_changes_no_size_that_is_asked_for,
    ),
    ("hostile_objects_as_many_as_allowed_and_one_more", hostile_objects::as_many_as_allowed_and_one_more),
    ("hostile_objects_keyboards_whose_keymaps_are_not_read", hostile_objects::keyboards_whose_keymaps_are_not_read),
    ("hostile_objects_keyboards_whose_keymaps_are_read", hostile_objects::keyboards_whose_keymaps_are_read),
    ("hostile_objects_made_and_destroyed_one_by_one", hostile_objects::made_and_destroyed_one_after_the_other),
    ("hostile_objects_made_and_destroyed_all_at_once", hostile_objects::made_and_destroyed_all_at_once),
    ("hostile_objects_surfaces_of_several_clients", hostile_objects::surfaces_of_several_clients),
    ("hostile_piles_copies_of_regions", hostile_piles::copies_of_regions),
    (
        "hostile_piles_copies_of_regions_of_surfaces_that_are_gone",
        hostile_piles::copies_of_regions_of_surfaces_that_are_gone,
    ),
    ("hostile_piles_copies_of_positions", hostile_piles::copies_of_positions),
    ("hostile_piles_copies_that_are_gone_do_not_count", hostile_piles::copies_that_are_gone_do_not_count),
    ("hostile_piles_toplevels_on_one_surface", hostile_piles::toplevels_on_one_surface),
    ("hostile_piles_popups_without_a_surface", hostile_piles::popups_without_a_surface),
    ("hostile_piles_roles_that_are_gone_do_not_count", hostile_piles::roles_that_are_gone_do_not_count),
    ("hostile_piles_offers_that_are_kept", hostile_piles::offers_that_are_kept),
    ("hostile_piles_offers_that_are_gone_do_not_count", hostile_piles::offers_that_are_gone_do_not_count),
    ("kept_offers_given_with_the_keyboard", kept_offers::given_with_the_keyboard),
    ("kept_offers_given_by_the_menus_of_another_client", kept_offers::given_by_the_menus_of_another_client),
    ("hostile_piles_selections_with_many_objects", hostile_piles::selections_with_many_objects),
    ("hostile_piles_own_selections_are_told_at_once", hostile_piles::own_selections_are_told_at_once),
    ("hostile_piles_maps_after_a_client_that_left", hostile_piles::maps_after_a_client_that_left),
    ("views_leave_the_shadow_outside", gaps::views_leave_the_shadow_outside),
    ("frame_callbacks_of_subsurfaces_and_cursors", gaps::frame_callbacks_of_subsurfaces_and_cursors),
    ("fifo_commits_are_applied_one_per_frame", fifo::commits_are_applied_one_per_frame),
    ("fifo_commit_without_a_wait_is_applied_at_once", fifo::commit_without_a_wait_is_applied_at_once),
    ("fifo_commits_that_change_nothing_go_on", fifo::commits_that_change_nothing_go_on),
    ("fifo_commits_that_only_wait_go_on", fifo::commits_that_only_wait_go_on),
    ("fifo_minimized_window_gets_a_turn_per_second", fifo::minimized_window_gets_a_turn_per_second),
    ("fifo_barriers_do_not_pile_up", fifo::barriers_do_not_pile_up),
    ("fifo_surface_without_a_role_goes_on", fifo::surface_without_a_role_goes_on),
    ("fifo_cursor_goes_on", fifo::cursor_goes_on),
    ("fifo_synchronized_subsurface_does_not_wait", fifo::synchronized_subsurface_does_not_wait),
    ("fifo_desynchronized_subsurface_takes_turns", fifo::desynchronized_subsurface_takes_turns),
    ("fifo_subsurface_that_becomes_desynchronized_goes_on", fifo::subsurface_that_becomes_desynchronized_goes_on),
    ("fifo_subsurface_that_becomes_synchronized_goes_on", fifo::subsurface_that_becomes_synchronized_goes_on),
    ("fifo_wait_that_is_not_committed_is_kept", fifo::wait_that_is_not_committed_is_kept),
    ("fifo_synchronized_subsurface_waits_with_its_parent", fifo::synchronized_subsurface_waits_with_its_parent),
    ("fifo_child_goes_on_when_its_parent_is_destroyed", fifo::child_goes_on_when_its_parent_is_destroyed),
    (
        "fifo_child_goes_on_by_itself_when_its_parent_is_destroyed",
        fifo::child_goes_on_by_itself_when_its_parent_is_destroyed,
    ),
    ("fifo_subsurface_moves_with_the_commit_that_waits", fifo::subsurface_moves_with_the_commit_that_waits),
    (
        "fifo_subsurfaces_are_restacked_with_the_commit_that_waits",
        fifo::subsurfaces_are_restacked_with_the_commit_that_waits,
    ),
    (
        "fifo_new_subsurface_is_shown_with_the_commit_that_waits",
        fifo::new_subsurface_is_shown_with_the_commit_that_waits,
    ),
    ("fifo_damage_of_commits_that_waited", fifo::damage_of_commits_that_waited),
    ("fifo_destroyed_buffer_of_a_commit_that_waits_is_shown", fifo::destroyed_buffer_of_a_commit_that_waits_is_shown),
    ("fifo_feedback_of_commits_that_wait", fifo::feedback_of_commits_that_wait),
    ("fifo_surfaces_go_while_commits_wait", fifo::surfaces_go_while_commits_wait),
    ("fifo_client_goes_while_commits_wait", fifo::client_goes_while_commits_wait),
    ("hostile_fifo_second_object_of_a_surface", fifo::hostile_second_object_of_a_surface),
    ("hostile_fifo_barriers_of_a_destroyed_surface", fifo::hostile_barriers_of_a_destroyed_surface),
    ("hostile_fifo_commit_that_waits_ends_only_the_client", fifo::hostile_commit_that_waits_ends_only_the_client),
    ("hostile_fifo_configures_of_commits_that_wait", fifo::hostile_configures_of_commits_that_wait),
    ("hostile_fifo_limits_commits_that_wait_for_a_barrier", fifo::hostile_limits_commits_that_wait_for_a_barrier),
    ("hostile_fifo_limits_commits_that_wait_within_the_limit", fifo::hostile_limits_commits_that_wait_within_the_limit),
    ("hostile_fifo_limits_surfaces_of_commits_that_wait", fifo::hostile_limits_surfaces_of_commits_that_wait),
    ("hostile_fifo_limits_rectangles_of_commits_that_wait", fifo::hostile_limits_rectangles_of_commits_that_wait),
    ("hostile_fifo_limits_commits_made_by_changing_the_mode", fifo::hostile_limits_commits_made_by_changing_the_mode),
    (
        "fifo_subsurface_with_a_new_parent_stays_when_the_old_one_commits",
        fifo::subsurface_with_a_new_parent_stays_when_the_old_one_commits,
    ),
    ("fifo_commits_that_have_waited_do_not_count", fifo::commits_that_have_waited_do_not_count),
    ("fifo_commit_without_a_barrier_does_not_count", fifo::commit_without_a_barrier_does_not_count),
    ("fifo_last_commits_of_surfaces_do_not_count", fifo::last_commits_of_surfaces_do_not_count),
    ("hostile_fifo_limits_rectangles_of_many_surfaces", fifo::hostile_limits_rectangles_of_many_surfaces),
    ("fifo_others_are_served_while_commits_wait", fifo::others_are_served_while_commits_wait),
    ("drag_over_nothing_leaves", gaps::drag_over_nothing_leaves),
    ("keys_are_not_left_down", gaps::keys_are_not_left_down),
    ("resize_stays_within_its_rules", gaps::resize_stays_within_its_rules),
    ("output_follows_size_and_scale", gaps::output_follows_size_and_scale),
    ("shared_memory_limit_is_exact", gaps::shared_memory_limit_is_exact),
    ("destroyed_objects_are_gone", gaps::destroyed_objects_are_gone),
    ("popup_of_a_client_without_input", gaps::popup_of_a_client_without_input),
    ("popup_reposition_is_answered", gaps::popup_reposition_is_answered),
    (
        "gaps_late_full_screen_waits_along_with_the_first_content",
        gaps_late::full_screen_waits_along_with_the_first_content,
    ),
    (
        "gaps_late_a_later_request_for_the_active_window_replaces_one_that_waits",
        gaps_late::a_later_request_for_the_active_window_replaces_one_that_waits,
    ),
    (
        "gaps_late_a_request_outlasts_the_window_that_is_active_next",
        gaps_late::a_request_outlasts_the_window_that_is_active_next,
    ),
    (
        "gaps_late_a_request_outlasts_activations_that_give_no_focus",
        gaps_late::a_request_outlasts_activations_that_give_no_focus,
    ),
    (
        "gaps_late_a_window_follows_the_size_of_a_desynchronized_subsurface",
        gaps_late::a_window_follows_the_size_of_a_desynchronized_subsurface,
    ),
    (
        "gaps_late_a_window_keeps_its_size_while_its_subsurface_is_drawn_anew",
        gaps_late::a_window_keeps_its_size_while_its_subsurface_is_drawn_anew,
    ),
    (
        "gaps_late_a_window_does_not_count_a_subsurface_that_found_no_room",
        gaps_late::a_window_does_not_count_a_subsurface_that_found_no_room,
    ),
    (
        "gaps_late_a_size_the_client_chose_outlasts_a_lower_limit",
        gaps_late::a_size_the_client_chose_outlasts_a_lower_limit,
    ),
    ("gaps_buffers_a_window_that_is_hidden_makes_room", gaps_buffers::a_window_that_is_hidden_makes_room),
    ("gaps_buffers_a_window_that_gets_too_large_makes_room", gaps_buffers::a_window_that_gets_too_large_makes_room),
    ("gaps_buffers_a_limit_that_is_just_met_refuses_nothing", gaps_buffers::a_limit_that_is_just_met_refuses_nothing),
    (
        "gaps_buffers_a_buffer_that_can_be_read_in_part_is_not_said_to_lack_room",
        gaps_buffers::a_buffer_that_can_be_read_in_part_is_not_said_to_lack_room,
    ),
    (
        "gaps_buffers_nothing_is_kept_for_refused_surfaces_that_are_gone",
        gaps_buffers::nothing_is_kept_for_refused_surfaces_that_are_gone,
    ),
    (
        "gaps_buffers_an_opaque_region_that_hardly_changes_counts_without_a_new_buffer",
        gaps_buffers::an_opaque_region_that_hardly_changes_counts_without_a_new_buffer,
    ),
    (
        "gaps_focus_activating_the_active_window_again_releases_no_key",
        gaps_focus::activating_the_active_window_again_releases_no_key,
    ),
    ("gaps_focus_the_last_of_two_requests_is_followed", gaps_focus::the_last_of_two_requests_is_followed),
    (
        "gaps_focus_a_request_for_the_active_window_ends_an_earlier_one",
        gaps_focus::a_request_for_the_active_window_ends_an_earlier_one,
    ),
    ("gaps_focus_activating_an_input_method_keeps_a_request", gaps_focus::activating_an_input_method_keeps_a_request),
    (
        "gaps_focus_a_menu_gets_the_pointer_where_it_is_shown_beside_a_shadow",
        gaps_focus::a_menu_gets_the_pointer_where_it_is_shown_beside_a_shadow,
    ),
    (
        "gaps_focus_a_window_activated_with_a_token_can_be_minimized",
        gaps_focus::a_window_activated_with_a_token_can_be_minimized,
    ),
    (
        "gaps_focus_a_press_on_an_input_method_after_a_menu_gets_its_release",
        gaps_focus::a_press_on_an_input_method_after_a_menu_gets_its_release,
    ),
    (
        "gaps_focus_a_menu_left_behind_does_not_hold_the_keys_of_another",
        gaps_focus::a_menu_left_behind_does_not_hold_the_keys_of_another,
    ),
    (
        "gaps_focus_a_menu_left_behind_does_not_hold_the_pointer",
        gaps_focus::a_menu_left_behind_does_not_hold_the_pointer,
    ),
    (
        "gaps_focus_a_menu_left_behind_refuses_no_menu_of_another",
        gaps_focus::a_menu_left_behind_refuses_no_menu_of_another,
    ),
    ("hostile_limits_subsurfaces_nested_from_the_root_down", hostile_limits::subsurfaces_nested_from_the_root_down),
    ("hostile_limits_subsurfaces_nested_from_the_leaf_up", hostile_limits::subsurfaces_nested_from_the_leaf_up),
    (
        "hostile_limits_subsurfaces_nested_by_joining_two_chains",
        hostile_limits::subsurfaces_nested_by_joining_two_chains,
    ),
    ("hostile_limits_subsurfaces_nested_as_deep_as_allowed", hostile_limits::subsurfaces_nested_as_deep_as_allowed),
    ("hostile_limits_subsurfaces_too_many_in_a_tree", hostile_limits::subsurfaces_too_many_in_a_tree),
    ("hostile_limits_subsurfaces_as_many_as_allowed", hostile_limits::subsurfaces_as_many_as_allowed),
    ("hostile_limits_subsurfaces_too_many_in_two_trees", hostile_limits::subsurfaces_too_many_in_two_trees),
    (
        "hostile_limits_subsurfaces_nested_by_joining_a_tree_with_one_deep_branch",
        hostile_limits::subsurfaces_nested_by_joining_a_tree_with_one_deep_branch,
    ),
    ("hostile_limits_commits_that_wait_for_the_parent", hostile_limits::commits_that_wait_for_the_parent),
    ("hostile_limits_commits_the_parent_takes_in_time", hostile_limits::commits_the_parent_takes_in_time),
    ("hostile_limits_regions_that_wait_with_commits", hostile_limits::regions_that_wait_with_commits),
    ("hostile_limits_regions_that_wait_within_the_limit", hostile_limits::regions_that_wait_within_the_limit),
    ("hostile_limits_opaque_regions_that_wait_with_commits", hostile_limits::opaque_regions_that_wait_with_commits),
    ("hostile_limits_region_of_too_many_rectangles", hostile_limits::region_of_too_many_rectangles),
    ("hostile_limits_region_of_as_many_rectangles_as_allowed", hostile_limits::region_of_as_many_rectangles_as_allowed),
    (
        "hostile_limits_frame_callbacks_of_a_surface_that_is_not_shown",
        hostile_limits::frame_callbacks_of_a_surface_that_is_not_shown,
    ),
    ("hostile_limits_frame_callbacks_within_the_limit", hostile_limits::frame_callbacks_within_the_limit),
    ("hostile_limits_feedback_nobody_commits_for", hostile_limits::feedback_nobody_commits_for),
    ("hostile_limits_feedback_within_the_limit", hostile_limits::feedback_within_the_limit),
    ("hostile_limits_pools_beyond_the_limit", hostile_limits::pools_beyond_the_limit),
    #[cfg(target_pointer_width = "32")]
    ("address_space_pools_that_take_all_addresses", address_space::pools_that_take_all_addresses),
    #[cfg(target_pointer_width = "32")]
    ("address_space_pools_that_grow_to_take_all_addresses", address_space::pools_that_grow_to_take_all_addresses),
    ("address_space_pools_of_large_windows", address_space::pools_of_large_windows),
    ("address_space_refused_pools_leave_room", address_space::refused_pools_leave_room),
    ("address_space_pool_that_grows_counts_once", address_space::pool_that_grows_counts_once),
    (
        "address_space_pools_that_were_just_destroyed_leave_room",
        address_space::pools_that_were_just_destroyed_leave_room,
    ),
    ("hostile_limits_pools_within_the_limit", hostile_limits::pools_within_the_limit),
    ("hostile_limits_pools_with_many_buffers", hostile_limits::pools_with_many_buffers),
    ("hostile_receive_of_the_clipboard", hostile_receive::clipboard),
    ("hostile_receive_of_the_primary_selection", hostile_receive::primary_selection),
    ("hostile_receive_of_a_drag", hostile_receive::drag_before_the_drop),
    ("hostile_receive_of_a_drop", hostile_receive::drop_of_a_drag),
    ("hostile_receive_every_type_of_a_busy_client", hostile_receive::every_type_of_a_busy_client),
    ("hostile_receive_again_and_again", hostile_receive::again_and_again),
    (
        "calls_back_the_same_memory_limit_in_every_event_comes_to_rest",
        calls_back::the_same_memory_limit_in_every_event_comes_to_rest,
    ),
    ("calls_back_a_drag_is_told_before_its_position", calls_back::a_drag_is_told_before_its_position),
    ("calls_back_the_same_position_of_a_drag_is_told_once", calls_back::the_same_position_of_a_drag_is_told_once),
    ("calls_back_binds_from_a_callback_of_the_component", calls_back::binds_from_a_callback_of_the_component),
    ("calls_back_getters_can_be_ahead_of_events", calls_back::getters_can_be_ahead_of_events),
    (
        "calls_back_a_second_drag_where_the_first_ended_is_told_its_position",
        calls_back::a_second_drag_where_the_first_ended_is_told_its_position,
    ),
    ("window_measure_subsurfaces_swap_sizes", window_measure::subsurfaces_swap_sizes),
    ("window_measure_swapped_size_is_asked_for", window_measure::swapped_size_is_asked_for),
    ("window_measure_size_with_new_content_is_asked_for", window_measure::size_with_new_content_is_asked_for),
    ("window_measure_refused_subsurface_changes_nothing", window_measure::refused_subsurface_changes_nothing),
    ("window_measure_first_refusal_keeps_the_asked_size", window_measure::first_refusal_keeps_the_asked_size),
    ("window_measure_refusal_of_a_shown_subsurface", window_measure::refusal_of_a_shown_subsurface),
    ("window_measure_refusal_after_a_configure", window_measure::refusal_after_a_configure),
    ("window_measure_refusal_that_never_came", window_measure::refusal_that_never_came),
    ("window_measure_refusal_after_being_minimized", window_measure::refusal_after_being_minimized),
    (
        "window_measure_too_large_subsurface_of_a_minimized_window",
        window_measure::too_large_subsurface_of_a_minimized_window,
    ),
    ("window_measure_refused_subsurface_gets_room", window_measure::refused_subsurface_gets_room),
    ("window_measure_refusal_with_a_request_to_be_maximized", window_measure::refusal_with_a_request_to_be_maximized),
    ("window_measure_refusal_as_a_resize_begins", window_measure::refusal_as_a_resize_begins),
    ("window_measure_press_nobody_was_given_ends", window_measure::press_nobody_was_given_ends),
    ("dropped_compositor_frees_its_socket", dropped_compositor_frees_its_socket),
];

/// Raises the soft limit on open files, as far as the hard limit allows: the clients and the
/// compositor share this process, and the usual 1024 are not enough for all tests.
fn raise_file_limit() {
    const WANTED: libc::rlim_t = 8192;
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: the pointer is to a rlimit that lives for the call.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0);
    if limit.rlim_max < WANTED {
        eprintln!("The hard limit on open files is {}, below {WANTED}: tests may run out of them.", limit.rlim_max);
    }
    limit.rlim_cur = limit.rlim_cur.max(limit.rlim_max.min(WANTED));
    // SAFETY: as above.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
}

fn main() {
    if std::env::args().any(|argument| argument == hostile_files::AS_FILESYSTEM) {
        return hostile_files::filesystem();
    }
    if std::env::args().any(|argument| argument == pid_namespace::AS_CLIENT) {
        return pid_namespace::run_as_client();
    }
    if std::env::args().any(|argument| argument == pid_namespace::AS_COMPOSITOR) {
        return pid_namespace::run_as_compositor();
    }
    if std::env::args().any(|argument| argument == AS_INPUT_METHOD_BESIDE) {
        return run_as_input_method_beside();
    }
    if std::env::args().any(|argument| argument == AS_ORDINARY) {
        return run_as_ordinary(&std::env::var("WAYLAND_DISPLAY").expect("a socket"), "ordinary");
    }
    if std::env::args().any(|argument| argument == AS_INPUT_METHOD) {
        return run_as_input_method();
    }
    if let Some(case) = std::env::args().skip_while(|argument| argument != program_start::AS_STARTER).nth(1) {
        return program_start::starter(&case);
    }
    // Sockets of the tests do not belong next to those of a session.
    // The name is short, as the path of a socket in it is limited.
    let runtime_dir = std::env::temp_dir().join(format!("swc-{}", std::process::id()));
    // What a `sockaddr_un` holds, without the NUL at the end.
    const MAX_SOCKET_PATH: usize = 107;
    // The longest name the compositor may give its socket.
    let socket = runtime_dir.join("wayland-32");
    let length = socket.as_os_str().len();
    if length > MAX_SOCKET_PATH {
        eprintln!(
            "The path of a socket of the tests would be {length} bytes long, the limit is {MAX_SOCKET_PATH}: {}\n\
             Set TMPDIR to a shorter directory.",
            socket.display()
        );
        std::process::exit(1);
    }
    std::fs::create_dir_all(&runtime_dir).unwrap();
    raise_file_limit();
    // SAFETY: no other thread is running yet.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir) };
    i_slint_backend_testing::init_integration_test_with_system_time();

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
