//! What programs started by the compositor are started with, and when starting them fails.
//!
//! What is about the whole process (its environment, its limits, its signals) is tried in a
//! process of its own: this test program, run again with [`AS_STARTER`].

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use slint_wayland_compositor::Compositor;

use super::{Fixture, RED};

/// The argument that makes this program a compositor in a process of its own. What follows
/// says which case.
pub const AS_STARTER: &str = "--as-starter";

/// Runs `starter()` in a new process, with what `prepare` changes about it.
pub fn run_starter(case: &str, prepare: impl FnOnce(&mut Command)) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    // The case with the limit counts on threads having stacks of the usual size.
    command.args([AS_STARTER, case]).env_remove("RUST_MIN_STACK");
    prepare(&mut command);
    let status = command.status().unwrap();
    assert!(status.success(), "{case}: {status}");
}

/// A file for a program to create, in the runtime directory of the tests, which goes with them.
fn marker(name: &str) -> PathBuf {
    Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join(format!("{name}-{}", std::process::id()))
}

/// Waits for a program to have created a file, and removes it.
fn wait_for_file(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::fs::remove_file(path).is_err() {
        assert!(Instant::now() < deadline, "{} was not created", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// What the process does that `run_starter()` starts.
pub fn starter(case: &str) {
    i_slint_backend_testing::init_integration_test_with_system_time();
    if case == super::accept::OUT_FROM_THE_START {
        return super::accept::run_out_from_the_start();
    }
    if case.starts_with(super::hostile_files::REPLACED) {
        return super::hostile_files::run_replaced(case);
    }
    if case == super::app_calls::NO_SOCKET {
        return super::app_calls::run_no_socket();
    }
    match case {
        NO_THREADS => return run_no_threads(),
        NO_THREADS_LATER => return run_no_threads_later(),
        super::broken_stderr::CASE => return super::broken_stderr::run(),
        _ => {}
    }
    let compositor = Compositor::new().expect("a compositor");
    let file = marker(case);
    let name = file.to_str().unwrap();
    match case {
        "wayland-socket" => {
            let script = r#"test -z "${WAYLAND_SOCKET+set}" && test -n "$WAYLAND_DISPLAY" && : > "$0""#;
            compositor.spawn_program("sh", ["-c", script, name]).unwrap();
            wait_for_file(&file);
        }
        "thread-limit" => {
            // No room for the stack of another thread, room enough to start a program.
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            let size = status.lines().find_map(|line| line.strip_prefix("VmSize:")).unwrap();
            let kib: libc::rlim_t = size.trim().trim_end_matches(" kB").parse().unwrap();
            let limit = libc::rlimit { rlim_cur: (kib + 1024) * 1024, rlim_max: libc::RLIM_INFINITY };
            // SAFETY: the limit is a valid one.
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) }, 0);
            assert!(compositor.spawn_program("touch", [name]).is_err());
            // Time for a program that was started all the same to show.
            std::thread::sleep(Duration::from_millis(200));
            assert!(!file.exists(), "the program was started all the same");
        }
        "sigchld-ignored" => {
            // SAFETY: ignoring a signal installs no handler.
            unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
            assert!(compositor.spawn_program("/nonexistent/program", [""; 0]).is_err());
            // This prints the message of a panic of the standard library.
            assert!(compositor.spawn_input_method("/nonexistent/program", [""; 0]).is_err());
        }
        super::app_calls::ENVIRONMENT => super::app_calls::run_environment(&compositor),
        super::app_calls::REFUSAL_IS_KEPT => super::app_calls::run_refusal_is_kept(&compositor),
        super::app_calls::REPORTS => super::app_calls::run_reports(&compositor),
        super::gaps_more::ACCEPT_REPORTS => super::gaps_more::run_accept_reports(&compositor),
        super::accept::NOBODY_WAITS => super::accept::run_nobody_waits(&compositor),
        _ => panic!("no such case"),
    }
}

pub fn program_does_not_get_the_wayland_socket_of_the_application() {
    run_starter("wayland-socket", |command| {
        command.env("WAYLAND_SOCKET", "0");
    });
}

pub fn program_is_not_started_without_a_thread_to_wait_for_it() {
    run_starter("thread-limit", |_| {});
}

pub fn program_that_cannot_be_executed_is_an_error_with_sigchld_ignored() {
    run_starter("sigchld-ignored", |_| {});
}

pub fn shell_command_is_not_read_as_options() {
    let fixture = Fixture::new();
    let file = marker("dash");
    let command = format!("-no-such-command 2>/dev/null; : > '{}'", file.display());
    fixture.compositor.spawn_shell_command(&command).unwrap();
    wait_for_file(&file);
}

/// The process of a program that has ended is there until somebody asks how it ended.
pub fn ended_program_leaves_no_zombie() {
    let fixture = Fixture::new();
    let pid = fixture.compositor.spawn_program("true", [""; 0]).unwrap();
    let process = PathBuf::from(format!("/proc/{pid}"));
    fixture.wait("the process to be gone", || !process.exists());
}

/// The arguments for `starter()` that end up in [`run_no_threads()`] and [`run_no_threads_later()`].
const NO_THREADS: &str = "no-threads";
const NO_THREADS_LATER: &str = "no-threads-later";

/// Keeps the process from starting threads. Returns the limit from before, or `None` if that has no
/// effect, as for root.
fn forbid_threads() -> Option<libc::rlimit> {
    let mut before = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: the pointer is to a rlimit that lives for the call.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NPROC, &mut before) }, 0);
    set_thread_limit(&libc::rlimit { rlim_cur: 1, ..before });
    if std::thread::Builder::new().spawn(|| {}).is_ok() {
        println!("SKIPPED, nothing was tested: the limit on threads has no effect for this user");
        return None;
    }
    Some(before)
}

fn set_thread_limit(limit: &libc::rlimit) {
    // SAFETY: the pointer is to a rlimit that lives for the call.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NPROC, limit) }, 0);
}

fn run_no_threads() {
    let Some(before) = forbid_threads() else { return };
    let error = Compositor::new().expect_err("a compositor without threads").to_string();
    assert!(error.contains("thread"), "{error}");
    // Nothing is left of the attempt that would be in the way of the next one.
    set_thread_limit(&before);
    Compositor::new().expect("a compositor once there can be threads");
}

/// What the file descriptors of this process are of, without what tells those of a kind apart.
fn descriptors() -> Vec<String> {
    let links = std::fs::read_dir("/proc/self/fd").unwrap();
    let targets = links.filter_map(|link| std::fs::read_link(link.unwrap().path()).ok());
    // The directory that is being read is among them.
    let mut kinds: Vec<_> = targets
        .filter(|target| !target.ends_with("fd"))
        .map(|target| target.to_string_lossy().split('[').next().unwrap().to_owned())
        .collect();
    kinds.sort();
    kinds
}

fn run_no_threads_later() {
    // async-io keeps what it opens when it is first used, so that is left out here.
    let without_async_io = |mut kinds: Vec<String>| {
        kinds.retain(|kind| !kind.starts_with("anon_inode:"));
        kinds
    };
    let before = without_async_io(descriptors());
    let first = Compositor::new().expect("a compositor");
    let with_first = descriptors();
    drop(first);
    assert_eq!(without_async_io(descriptors()), before, "left by the first compositor");

    // Only the first one starts threads, so this has nothing more of its own.
    let second = Compositor::new().expect("a second compositor");
    assert_eq!(descriptors(), with_first, "the first compositor had something else open");
    drop(second);

    // The client has a thread of its own.
    let fixture = Fixture::new();
    let client = fixture.client();
    fixture.catch_up();
    if forbid_threads().is_none() {
        return;
    }
    client.run(|state, qh| state.pool(qh).destroy());
    fixture.settle();
    client.run(|state, qh| state.show(qh, "after the pool", 50, 50, RED));
    fixture.wait_for_toplevel("after the pool", |toplevel| !toplevel.views.is_empty());
    // This one needs no thread anymore.
    Compositor::new().expect("another compositor without another thread");
}

pub fn compositor_without_threads_is_an_error() {
    run_starter(NO_THREADS, |_| {});
}

pub fn first_pool_goes_without_another_thread() {
    run_starter(NO_THREADS_LATER, |_| {});
}
