//! Clients that pile up more on their surfaces than the compositor wants to keep, and others
//! that stay just below that. The limits are in `src/limits.rs`.

use std::ops::Range;
use std::os::fd::AsRawFd;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use wayland_client::backend::WaylandError;
use wayland_client::protocol::{wl_subcompositor, wl_surface::WlSurface};
use wayland_client::{Connection, QueueHandle};

use super::client::State;
use super::hostile_requests::Scene;
use super::{run_event_loop_for, BLUE};

const MAX_SUBSURFACE_DEPTH: usize = 32;
const MAX_TREE_SURFACES: usize = 1024;
const MAX_WAITING_COMMITS: usize = 4096;
const MAX_WAITING_RECTANGLES: usize = 1 << 18;
const MAX_REGION_RECTANGLES: usize = 4096;
const MAX_FRAME_CALLBACKS: usize = 4096;
const MAX_FEEDBACK: usize = 4096;
const MAX_SHM_POOLS: usize = 512;

/// How long the compositor may take to handle what the hostile client sends.
const LIMIT: Duration = Duration::from_secs(20);

/// Sends what there is to send. That can be more than the connection holds, so this waits for
/// the compositor to read. If the client was disconnected there is nothing to wait for.
pub fn flush(connection: &Connection) {
    while let Err(WaylandError::Io(error)) = connection.flush() {
        if error.kind() != std::io::ErrorKind::WouldBlock {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Waits until the compositor has handled all there is. The connection may still be full.
pub fn wait_until_handled(connection: &Connection) {
    while let Err(WaylandError::Io(error)) = connection.roundtrip() {
        if error.kind() != std::io::ErrorKind::WouldBlock {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Takes the error of a compositor that has hung up from the socket. It is `ECONNRESET` where
/// requests were left unread, and libwayland-client from 1.23 on loses for it what it has read
/// just before, the error it was sent included. Once there is something to read, hanging up
/// follows at once, or, with libwayland-server, maybe not at all.
fn take_reset(connection: &Connection) {
    let backend = connection.backend();
    let mut poll = libc::pollfd { fd: backend.poll_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let (mut error, mut size) = (0i32, size_of::<i32>() as libc::socklen_t);
    // SAFETY: the socket is open as long as there is the backend, and there is room for the number.
    unsafe {
        if libc::poll(&raw mut poll, 1, 1) > 0 {
            poll.events = 0;
            libc::poll(&raw mut poll, 1, 100);
        }
        libc::getsockopt(poll.fd, libc::SOL_SOCKET, libc::SO_ERROR, (&raw mut error).cast(), &raw mut size);
    }
}

/// Reads until the compositor has disconnected the client. Nothing may be sent meanwhile: that
/// fails when the compositor is faster, and then this is the error the connection remembers.
fn wait_for_error(connection: &Connection) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while connection.backend().last_error().is_none() && Instant::now() < deadline {
        take_reset(connection);
        match connection.prepare_read() {
            Some(guard) => drop(guard.read()),
            None => drop(connection.backend().dispatch_inner_queue()),
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl Scene {
    /// Has the hostile client do something that is allowed, and returns when the compositor has
    /// handled it.
    pub fn send(&self, command: impl FnOnce(&mut State, &QueueHandle<State>, &Connection) + Send + 'static) {
        self.send_within(LIMIT, command);
    }

    /// The same for what takes longer than most.
    pub fn send_within(
        &self,
        limit: Duration,
        command: impl FnOnce(&mut State, &QueueHandle<State>, &Connection) + Send + 'static,
    ) {
        self.run_and_wait(limit, command, wait_until_handled);
    }

    /// Has the hostile client do something it is disconnected for. That has to be the last
    /// request.
    pub fn send_too_much(&self, command: impl FnOnce(&mut State, &QueueHandle<State>, &Connection) + Send + 'static) {
        self.send_too_much_within(LIMIT, command);
    }

    /// The same for what takes longer than most.
    pub fn send_too_much_within(
        &self,
        limit: Duration,
        command: impl FnOnce(&mut State, &QueueHandle<State>, &Connection) + Send + 'static,
    ) {
        self.run_and_wait(limit, command, wait_for_error);
    }

    /// The same, but the client writes all of it before the compositor reads any. A client that
    /// writes on while the compositor reads can be disconnected before it is done, however late the
    /// request that is too much comes in the end, and then the error of the failed write takes the
    /// place of the one it was sent. What is sent has to fit into the socket, and `command` must not
    /// wait for the compositor.
    pub fn send_too_much_unread(
        &self,
        command: impl FnOnce(&mut State, &QueueHandle<State>, &Connection) + Send + 'static,
    ) {
        let connection = self.hostile.connection.clone();
        let (ready, is_ready) = channel();
        let (go, may_go) = channel();
        let (written, is_written) = channel();
        let (done, is_done) = channel();
        self.hostile.run(move |state, qh| {
            ready.send(()).unwrap();
            may_go.recv().unwrap();
            command(state, qh, &connection);
            flush(&connection);
            written.send(()).unwrap();
            wait_for_error(&connection);
            done.send(()).unwrap();
        });
        // The command starts after a round trip, for which the compositor has to run.
        let deadline = Instant::now() + LIMIT;
        while is_ready.try_recv().is_err() {
            assert!(Instant::now() < deadline, "timed out waiting for the client");
            run_event_loop_for(Duration::from_millis(5));
        }
        // It runs on this thread, so it reads nothing while this waits.
        go.send(()).unwrap();
        is_written.recv_timeout(LIMIT).expect("the requests to fit into the socket");
        while is_done.try_recv().is_err() {
            assert!(Instant::now() < deadline, "timed out waiting for the error");
            run_event_loop_for(Duration::from_millis(5));
        }
    }

    fn run_and_wait(
        &self,
        limit: Duration,
        command: impl FnOnce(&mut State, &QueueHandle<State>, &Connection) + Send + 'static,
        wait: fn(&Connection),
    ) {
        let connection = self.hostile.connection.clone();
        let (done, is_done) = channel();
        self.hostile.run(move |state, qh| {
            command(state, qh, &connection);
            // Otherwise the error of a failed write would take the place of the one there is.
            if connection.backend().last_error().is_none() {
                flush(&connection);
                wait(&connection);
            }
            done.send(()).unwrap();
        });
        let deadline = Instant::now() + limit;
        while is_done.try_recv().is_err() {
            assert!(Instant::now() < deadline, "timed out waiting for the requests to be handled");
            run_event_loop_for(Duration::from_millis(5));
        }
    }

    /// The hostile client is gone as it went beyond a limit its interface has no error for, and
    /// only that client.
    pub fn expect_no_memory(&self, interface: &str) {
        const NO_MEMORY: u32 = 2;
        self.fixture.wait("the hostile window to be removed", || self.fixture.toplevel("hostile").is_none());
        let error = || self.hostile.connection.backend().last_error();
        self.fixture.wait("the error", || error().is_some());
        match error().unwrap() {
            // libwayland-client makes an error number of this error of the wl_display.
            WaylandError::Io(error) => assert_eq!(error.raw_os_error(), Some(libc::ENOMEM), "{error:?}"),
            WaylandError::Protocol(error) => {
                // libwayland-server does not let the compositor name the wl_display.
                let interface = if cfg!(feature = "bind-wayland-display") { interface } else { "wl_display" };
                assert_eq!((error.object_interface.as_str(), error.code), (interface, NO_MEMORY), "{error:?}");
            }
        }
        self.expect_bystander_is_served();
    }

    /// The client is still there, and what it draws is shown.
    pub fn expect_not_disturbed(&self) {
        assert!(self.hostile.connection.backend().last_error().is_none());
        self.hostile.run(|state, qh| state.paint(qh, 90, 60, BLUE));
        self.fixture.wait_for_toplevel("hostile", |t| t.width == 90.0);
        self.expect_bystander_is_served();
    }
}

fn new_surface(state: &State, qh: &QueueHandle<State>) -> WlSurface {
    state.compositor().create_surface(qh, ())
}

/// Surfaces that are subsurfaces of each other, the outermost first.
fn chain(state: &State, qh: &QueueHandle<State>, length: usize, from_the_leaf: bool) -> Vec<WlSurface> {
    let surfaces: Vec<_> = (0..length).map(|_| new_surface(state, qh)).collect();
    let mut pairs: Vec<_> = surfaces.windows(2).collect();
    if from_the_leaf {
        pairs.reverse();
    }
    for pair in pairs {
        state.make_subsurface(qh, &pair[1], &pair[0]);
    }
    surfaces
}

const BAD_PARENT: u32 = wl_subcompositor::Error::BadParent as u32;

pub fn subsurfaces_nested_from_the_root_down() {
    let scene = Scene::new();
    // One surface more than there are levels, as the root is none.
    scene.send_too_much(|state, qh, _| drop(chain(state, qh, MAX_SUBSURFACE_DEPTH + 2, false)));
    scene.expect_error("wl_subcompositor", BAD_PARENT);
}

pub fn subsurfaces_nested_from_the_leaf_up() {
    let scene = Scene::new();
    scene.send_too_much(|state, qh, _| drop(chain(state, qh, MAX_SUBSURFACE_DEPTH + 2, true)));
    scene.expect_error("wl_subcompositor", BAD_PARENT);
}

pub fn subsurfaces_nested_by_joining_two_chains() {
    let scene = Scene::new();
    scene.send_too_much(|state, qh, _| {
        let upper = chain(state, qh, MAX_SUBSURFACE_DEPTH / 2 + 1, false);
        let lower = chain(state, qh, MAX_SUBSURFACE_DEPTH / 2 + 1, true);
        state.make_subsurface(qh, &lower[0], upper.last().unwrap());
    });
    scene.expect_error("wl_subcompositor", BAD_PARENT);
}

pub fn subsurfaces_nested_as_deep_as_allowed() {
    for from_the_leaf in [false, true] {
        let scene = Scene::new();
        scene.send(move |state, qh, _| {
            // The window is the root.
            let surfaces = chain(state, qh, MAX_SUBSURFACE_DEPTH, from_the_leaf);
            state.make_subsurface(qh, &surfaces[0], state.surface());
            surfaces.iter().rev().for_each(WlSurface::commit);
            state.commit();
        });
        scene.expect_not_disturbed();
    }
}

/// Puts as many subsurfaces next to each other into the window as it can have.
fn fill_tree(scene: &Scene) {
    scene.send(|state, qh, connection| {
        for _ in 0..MAX_TREE_SURFACES - 1 {
            state.empty_subsurface(qh).0.commit();
            flush(connection);
        }
        state.commit();
    });
}

pub fn subsurfaces_too_many_in_a_tree() {
    let scene = Scene::new();
    fill_tree(&scene);
    scene.send_too_much(|state, qh, _| drop(state.empty_subsurface(qh)));
    scene.expect_error("wl_subcompositor", BAD_PARENT);
}

pub fn subsurfaces_as_many_as_allowed() {
    let scene = Scene::new();
    fill_tree(&scene);
    scene.expect_not_disturbed();
}

/// All of both trees count, wherever they are joined.
pub fn subsurfaces_too_many_in_two_trees() {
    let subsurfaces = |state: &State, qh: &QueueHandle<State>, connection: &Connection, count| {
        let root = new_surface(state, qh);
        let below: Vec<_> = (0..count).map(|_| new_surface(state, qh)).collect();
        for surface in &below {
            state.make_subsurface(qh, surface, &root);
            flush(connection);
        }
        (root, below)
    };
    // One tree has the number of surfaces that are left in the other, or one more.
    for more in [0, 1] {
        let scene = Scene::new();
        let join = move |state: &mut State, qh: &QueueHandle<State>, connection: &Connection| {
            let (_, below) = subsurfaces(state, qh, connection, MAX_TREE_SURFACES / 2 - 1);
            let (root, _) = subsurfaces(state, qh, connection, MAX_TREE_SURFACES / 2 - 1 + more);
            state.make_subsurface(qh, &root, &below[0]);
        };
        if more == 0 {
            scene.send(join);
            scene.expect_not_disturbed();
        } else {
            scene.send_too_much(join);
            scene.expect_error("wl_subcompositor", BAD_PARENT);
        }
    }
}

/// The deepest one counts, whichever that is among those next to each other.
pub fn subsurfaces_nested_by_joining_a_tree_with_one_deep_branch() {
    for deepest in 0..3 {
        let scene = Scene::new();
        scene.send_too_much(move |state, qh, _| {
            let upper = chain(state, qh, MAX_SUBSURFACE_DEPTH / 2 + 1, false);
            let root = new_surface(state, qh);
            for branch in 0..3 {
                let length = if branch == deepest { MAX_SUBSURFACE_DEPTH / 2 } else { 1 };
                state.make_subsurface(qh, &chain(state, qh, length, false)[0], &root);
            }
            state.make_subsurface(qh, &root, upper.last().unwrap());
        });
        scene.expect_error("wl_subcompositor", BAD_PARENT);
    }
}

type Command = Box<dyn FnOnce(&mut State, &QueueHandle<State>, &Connection) + Send>;

/// Commits a synchronized subsurface this often, and the window between the rounds.
fn commit_subsurface(rounds: usize, count: usize) -> Command {
    Box::new(move |state, qh, connection| {
        let (surface, _) = state.empty_subsurface(qh);
        for round in 0..rounds {
            if round > 0 {
                state.commit();
            }
            for _ in 0..count {
                surface.commit();
                flush(connection);
            }
        }
    })
}

pub fn commits_that_wait_for_the_parent() {
    let scene = Scene::new();
    scene.send_too_much(commit_subsurface(1, MAX_WAITING_COMMITS + 1));
    scene.expect_no_memory("wl_surface");
}

pub fn commits_the_parent_takes_in_time() {
    let scene = Scene::new();
    scene.send(commit_subsurface(3, MAX_WAITING_COMMITS));
    scene.expect_not_disturbed();
}

/// Commits a synchronized subsurface with a region of the largest size.
fn commit_subsurface_with_region(rounds: usize, count: usize) -> Command {
    Box::new(move |state, qh, connection| {
        let (surface, _) = state.empty_subsurface(qh);
        let region = state.compositor().create_region(qh, ());
        for i in 0..MAX_REGION_RECTANGLES as i32 {
            region.add(0, i, 10, 1);
            flush(connection);
        }
        surface.set_input_region(Some(&region));
        for round in 0..rounds {
            if round > 0 {
                state.commit();
            }
            for _ in 0..count {
                surface.commit();
            }
        }
    })
}

pub fn regions_that_wait_with_commits() {
    let scene = Scene::new();
    scene.send_too_much(commit_subsurface_with_region(1, MAX_WAITING_RECTANGLES / MAX_REGION_RECTANGLES + 1));
    scene.expect_no_memory("wl_surface");
}

/// Opaque regions count as well, by the pieces that are kept of them.
pub fn opaque_regions_that_wait_with_commits() {
    const PIECES: usize = 256;
    for more in [0, 1] {
        let scene = Scene::new();
        let commit = move |state: &mut State, qh: &QueueHandle<State>, connection: &Connection| {
            let (surface, _) = state.empty_subsurface(qh);
            let region = state.compositor().create_region(qh, ());
            (0..PIECES as i32).for_each(|y| region.add(0, 2 * y, 1, 1));
            surface.set_opaque_region(Some(&region));
            for _ in 0..MAX_WAITING_RECTANGLES / PIECES + more {
                surface.commit();
                flush(connection);
            }
        };
        if more == 0 {
            scene.send(commit);
            scene.expect_not_disturbed();
        } else {
            scene.send_too_much(commit);
            scene.expect_no_memory("wl_surface");
        }
    }
}

pub fn regions_that_wait_within_the_limit() {
    let scene = Scene::new();
    scene.send(commit_subsurface_with_region(3, MAX_WAITING_RECTANGLES / MAX_REGION_RECTANGLES));
    scene.expect_not_disturbed();
}

/// Makes regions of this many rectangles, added and subtracted in turn.
fn make_regions(regions: usize, rectangles: usize) -> Command {
    Box::new(move |state, qh, connection| {
        for _ in 0..regions {
            let region = state.compositor().create_region(qh, ());
            for i in 0..rectangles as i32 {
                match i % 2 {
                    0 => region.add(0, i, 10, 1),
                    _ => region.subtract(5, i, 1, 1),
                }
                flush(connection);
            }
        }
    })
}

pub fn region_of_too_many_rectangles() {
    let scene = Scene::new();
    scene.send_too_much(make_regions(1, MAX_REGION_RECTANGLES + 1));
    scene.expect_no_memory("wl_region");
}

pub fn region_of_as_many_rectangles_as_allowed() {
    let scene = Scene::new();
    scene.send(make_regions(3, MAX_REGION_RECTANGLES));
    scene.expect_not_disturbed();
}

/// Asks for frame callbacks of a surface that is never shown, with a commit after so many.
fn ask_for_frames(subsurface: bool, count: usize, per_commit: usize) -> Command {
    Box::new(move |state, qh, connection| {
        let surface = if subsurface { state.empty_subsurface(qh).0 } else { new_surface(state, qh) };
        for i in 1..=count {
            surface.frame(qh, ());
            if i % per_commit == 0 {
                surface.commit();
            }
            flush(connection);
        }
    })
}

pub fn frame_callbacks_of_a_surface_that_is_not_shown() {
    // Not committed, applied, and waiting for the parent: all of them count.
    for (subsurface, per_commit) in [(false, usize::MAX), (false, 3), (true, 3)] {
        let scene = Scene::new();
        scene.send_too_much(ask_for_frames(subsurface, MAX_FRAME_CALLBACKS + 1, per_commit));
        scene.expect_no_memory("wl_surface");
    }
}

pub fn frame_callbacks_within_the_limit() {
    let scene = Scene::new();
    for (subsurface, per_commit) in [(false, usize::MAX), (false, 3), (true, 3)] {
        scene.send(ask_for_frames(subsurface, MAX_FRAME_CALLBACKS, per_commit));
    }
    // Those of a window are sent, and then there is room again.
    for _ in 0..3 {
        let before = scene.hostile.log(|log| log.frames);
        scene.send(|state, qh, connection| {
            for _ in 0..MAX_FRAME_CALLBACKS / 2 {
                state.surface().frame(qh, ());
                flush(connection);
            }
            state.commit();
        });
        let all = before + MAX_FRAME_CALLBACKS as u32 / 2;
        scene.fixture.wait("the frame callbacks", || scene.hostile.log(|log| log.frames >= all));
    }
    scene.expect_not_disturbed();
}

fn ask_for_feedback(rounds: usize, count: usize) -> Command {
    Box::new(move |state, qh, connection| {
        let surface = new_surface(state, qh);
        for round in 0..rounds {
            if round > 0 {
                surface.commit();
            }
            for _ in 0..count {
                state.ask_for_feedback_of(qh, &surface, round as u32);
                flush(connection);
            }
        }
    })
}

pub fn feedback_nobody_commits_for() {
    let scene = Scene::new();
    scene.send_too_much(ask_for_feedback(1, MAX_FEEDBACK + 1));
    scene.expect_no_memory("wp_presentation");
}

pub fn feedback_within_the_limit() {
    let scene = Scene::new();
    scene.send(ask_for_feedback(3, MAX_FEEDBACK));
    scene.expect_not_disturbed();
}

/// How a client can hold on to a pool.
#[derive(Clone, Copy)]
enum Hold {
    /// It keeps the pool.
    Pool,
    /// It destroys the pool and keeps a buffer.
    Buffer,
    /// It destroys the buffer, too, while a surface shows it.
    Surface,
    /// It does not, and only makes one after the other.
    Not,
}

/// Creates the pools of these numbers, counted from zero. The window of the client has one or two
/// as well, so when it is one too many has to be looked at.
fn make_pools(numbers: Range<usize>, hold: Hold) -> Command {
    Box::new(move |state, qh, connection| {
        for i in numbers {
            let pool = state.pool(qh);
            if !matches!(hold, Hold::Pool) {
                let buffer = state.small_buffer(qh, &pool);
                pool.destroy();
                if let Hold::Surface = hold {
                    let surface = new_surface(state, qh);
                    surface.attach(Some(&buffer), 0, 0);
                    surface.commit();
                }
                if !matches!(hold, Hold::Buffer) {
                    buffer.destroy();
                }
            }
            if i < MAX_SHM_POOLS - 10 {
                flush(connection);
            } else {
                wait_until_handled(connection);
                if connection.backend().last_error().is_some() {
                    return;
                }
            }
        }
    })
}

pub fn pools_beyond_the_limit() {
    /// The client is not reading while it makes them, and is disconnected for that if there are
    /// hundreds and the compositor sends each of its answers by itself.
    const AT_ONCE: usize = 200;
    for hold in [Hold::Pool, Hold::Buffer, Hold::Surface] {
        let scene = Scene::new();
        scene.send(make_pools(0..AT_ONCE, hold));
        scene.send(make_pools(AT_ONCE..2 * AT_ONCE, hold));
        scene.send_too_much(make_pools(2 * AT_ONCE..MAX_SHM_POOLS + 1, hold));
        scene.expect_no_memory("wl_shm");
    }
}

pub fn pools_within_the_limit() {
    for hold in [Hold::Pool, Hold::Buffer, Hold::Surface] {
        let scene = Scene::new();
        // Those that are gone do not count.
        scene.send(make_pools(0..3 * MAX_SHM_POOLS, Hold::Not));
        scene.send(make_pools(0..MAX_SHM_POOLS - 10, hold));
        scene.expect_not_disturbed();
    }
}

/// Any number of buffers can be made from one pool.
pub fn pools_with_many_buffers() {
    let scene = Scene::new();
    scene.send(|state, qh, connection| {
        let pool = state.pool(qh);
        for _ in 0..4 * MAX_SHM_POOLS {
            state.small_buffer(qh, &pool);
            flush(connection);
        }
        pool.destroy();
    });
    scene.send(make_pools(0..MAX_SHM_POOLS - 10, Hold::Pool));
    scene.expect_not_disturbed();
}
