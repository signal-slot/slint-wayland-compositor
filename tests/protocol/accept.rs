//! Accepting clients while the process has no file descriptors left, and what is forgotten
//! about toplevels that are gone.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::{Duration, Instant};

use super::program_start::AS_STARTER;
use super::{is_closed, run_event_loop_for, socket_path, Compositor, Fixture, RED};

/// Keeps the process from opening any file descriptor, until it is dropped.
pub(super) struct NoDescriptors(libc::rlimit);

impl NoDescriptors {
    pub(super) fn new() -> Self {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: the pointer is to a rlimit that lives for the call.
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0);
        // The standard streams take all that is below this. Unlike filling the table, this
        // holds whatever other threads close meanwhile.
        set_limit(&libc::rlimit { rlim_cur: 3, ..limit });
        Self(limit)
    }
}

impl Drop for NoDescriptors {
    fn drop(&mut self) {
        set_limit(&self.0);
    }
}

pub(super) fn set_limit(limit: &libc::rlimit) {
    // SAFETY: the pointer is to a rlimit that lives for the call.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, limit) }, 0);
}

/// The processor time this thread, which is that of the event loop, has used.
fn thread_time() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: the pointer is to a timespec that lives for the call.
    assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) }, 0);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

/// A client that waits to be accepted and has asked for an answer.
pub(super) fn waiting_client(compositor: &Compositor) -> UnixStream {
    let mut stream = UnixStream::connect(socket_path(compositor)).expect("connecting to the compositor");
    // wl_display.sync with 2 as the id of the callback: object, size and opcode, argument.
    let sync: Vec<u8> = [1u32, 12 << 16, 2].iter().flat_map(|word| word.to_ne_bytes()).collect();
    stream.write_all(&sync).unwrap();
    stream.set_nonblocking(true).unwrap();
    stream
}

pub(super) fn is_answered(mut stream: &UnixStream) -> bool {
    stream.read(&mut [0; 256]).is_ok_and(|length| length > 0)
}

pub(super) fn wait_for_answer(stream: &UnixStream) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !is_answered(stream) {
        assert!(Instant::now() < deadline, "timed out waiting for an answer");
        run_event_loop_for(Duration::from_millis(5));
    }
}

pub fn accept_pauses_while_descriptors_are_out() {
    let compositor = Compositor::new().expect("a compositor");
    // Twice, as the pause and the report have to work again after the first time.
    for _ in 0..2 {
        let first = waiting_client(&compositor);
        let second = waiting_client(&compositor);
        let none_left = NoDescriptors::new();
        let before = thread_time();
        run_event_loop_for(Duration::from_millis(600));
        let used = thread_time() - before;
        assert!(!is_answered(&first) && !is_closed(&first), "accepted without a descriptor");
        // A loop that does not pause takes all of the time.
        assert!(used < Duration::from_millis(150), "the event loop was busy for {used:?} of 600 ms");

        drop(none_left);
        wait_for_answer(&first);
        wait_for_answer(&second);
        wait_for_answer(&waiting_client(&compositor));
    }
}

/// The argument for `program_start::starter()` that ends up in [`run_nobody_waits()`].
pub const NOBODY_WAITS: &str = "accept-nobody-waits";

/// Leaves the compositor the descriptors of one client, and then has a second one wait. Tells
/// on standard error what it does meanwhile.
pub fn run_nobody_waits(compositor: &Compositor) {
    let several_attempts = || {
        let before = thread_time();
        run_event_loop_for(Duration::from_millis(350));
        let used = thread_time() - before;
        assert!(used < Duration::from_millis(100), "the event loop was busy for {used:?} of 350 ms");
    };
    let first = waiting_client(compositor);
    // What the compositor wants free to accept a client: one for the connection, and with
    // libwayland-server also `SPARE_FOR_A_CLIENT` of `src/lib.rs`.
    let one_client = if cfg!(feature = "bind-wayland-display") { 9 } else { 1 };
    let files: Vec<_> = (0..one_client).map(|_| std::fs::File::open("/dev/null").unwrap()).collect();
    let highest = std::os::fd::AsRawFd::as_raw_fd(files.last().unwrap()) as libc::rlim_t;
    drop(files);

    eprintln!("step: nobody waits");
    let restored = NoDescriptors::new();
    set_limit(&libc::rlimit { rlim_cur: highest + 1, ..restored.0 });
    wait_for_answer(&first);
    several_attempts();
    drop(restored);

    // It connects while the event loop does not run.
    let second = waiting_client(compositor);
    eprintln!("step: somebody waits");
    let none_left = NoDescriptors::new();
    several_attempts();
    assert!(!is_answered(&second) && !is_closed(&second), "the client does not go on waiting");
    drop(none_left);
    wait_for_answer(&second);
}

pub fn accept_failure_is_reported_only_while_a_client_waits() {
    let mut command = Command::new(std::env::current_exe().unwrap());
    let output = command.args([AS_STARTER, NOBODY_WAITS]).output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    let told: Vec<&str> = errors
        .lines()
        .filter_map(|line| match line.contains("cannot accept clients") {
            true => Some("report"),
            false => line.strip_prefix("step: "),
        })
        .collect();
    assert_eq!(told, ["nobody waits", "somebody waits", "report"], "{errors}");
}

/// The argument for `program_start::starter()` that ends up in [`run_out_from_the_start()`].
pub const OUT_FROM_THE_START: &str = "out-from-the-start";

/// Tries with more and more descriptors until there are enough. async-io would panic if it was
/// left to find out, and does so only the first time a process uses it.
pub fn run_out_from_the_start() {
    let limit = NoDescriptors::new().0;
    let mut failed = 0;
    for descriptors in 3..100 {
        set_limit(&libc::rlimit { rlim_cur: descriptors, ..limit });
        match Compositor::new() {
            Ok(_) => break,
            Err(_) => failed += 1,
        }
    }
    set_limit(&limit);
    assert!((1..97).contains(&failed), "{failed} failures");
}

pub fn too_few_descriptors_for_a_compositor_are_an_error() {
    let mut command = Command::new(std::env::current_exe().unwrap());
    let output = command.args([AS_STARTER, OUT_FROM_THE_START]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

pub fn accept_paused_compositor_goes_away_at_once() {
    let compositor = Compositor::new().expect("a compositor");
    let path = socket_path(&compositor);
    let waiting = waiting_client(&compositor);
    let none_left = NoDescriptors::new();
    run_event_loop_for(Duration::from_millis(30));
    drop(compositor);
    assert!(!path.exists());
    assert!(is_closed(&waiting), "the client is still waiting");
    drop(none_left);
    // What was left of the pause does no harm.
    run_event_loop_for(Duration::from_millis(150));
}

pub fn output_is_left_when_a_toplevel_goes_away() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    fixture.wait("the surface to enter the output", || client.log(|log| log.output_presence == [true]));
    // The surface stays, only its role goes.
    client.run(|state, _| state.destroy_toplevel_role());
    fixture.wait("the toplevel to be removed", || fixture.toplevel("one").is_none());
    fixture.wait("the surface to leave the output", || client.log(|log| log.output_presence == [true, false]));
}
