//! What an application gets from the functions it calls, and what a compositor tells on standard
//! error for whoever wonders why something does not show up.

use std::cell::Cell;
use std::path::Path;
use std::process::{Command, Output};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, ModelRc, PhysicalSize, SharedString};
use slint_wayland_compositor::{ui, Compositor, Error, MAX_SIZE};

use super::client::Client;
use super::program_start::AS_STARTER;
use super::{color_of, Fixture, BLUE, RED};

/// Runs a case of `program_start::starter()` in a process of its own, for what it prints.
fn output_of(case: &str, prepare: impl FnOnce(&mut Command)) -> Output {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([AS_STARTER, case]);
    prepare(&mut command);
    command.output().unwrap()
}

/// What is asked for is whole pixels, within limits, or nothing at all.
pub fn sizes_are_rounded_and_limited() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    // Nobody could draw some of these.
    client.run(|state, _| state.ignore_configures = true);
    let last = || client.log(|log| log.configures.last().map(|(width, height, _)| (*width, *height)));
    for ((width, height), expected) in [
        ((100.6, 50.4), (101, 50)),
        ((f32::NAN, 60.0), (0, 0)),
        ((1e9, 70.0), (MAX_SIZE, 70)),
        ((f32::INFINITY, 80.0), (0, 0)),
        ((0.4, 90.0), (0, 0)),
        ((30.0, 40.0), (30, 40)),
    ] {
        fixture.compositor.resize(one.id, width, height);
        fixture.wait(&format!("{width}x{height} to become {expected:?}"), || last() == Some(expected));
    }
}

/// The output is as large as the window in logical pixels, from the start and with its scale.
pub fn output_is_what_the_bound_window_is() {
    let compositor = Compositor::new().expect("a compositor");
    let ui = ui::DragIcon::new().expect("a component");
    ui.window().set_size(PhysicalSize::new(600, 300));
    compositor.bind(&ui);
    // Right after `bind()`, which is before the timer looks for the first time.
    let client = Client::connect(compositor.socket_name());
    let deadline = Instant::now() + Duration::from_secs(5);
    let wait = |what: &str, condition: &dyn Fn() -> bool| {
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            super::run_event_loop_for(Duration::from_millis(1));
        }
    };
    wait("the output", &|| client.log(|log| !log.output_sizes.is_empty()));
    assert_eq!(client.log(|log| log.output_sizes.clone()), [(600, 300)]);

    client.run(|state, qh| state.show(qh, "one", 100, 50, RED));
    let configured = || client.log(|log| log.bounds.last().map(|(_, width, height)| (*width, *height)));
    wait("the bounds", &|| configured() == Some((600, 300)));
    ui.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
    ui.window().set_size(PhysicalSize::new(640, 320));
    wait("the scale", &|| client.log(|log| log.output_scale == 2));
    // Any configure has them.
    compositor.activate(1);
    wait("the logical size", &|| configured() == Some((320, 160)));

    // A window that has no size yet, or not anymore, changes nothing.
    let told = client.log(|log| log.output_sizes.len());
    ui.window().set_size(PhysicalSize::new(700, 0));
    super::run_event_loop_for(Duration::from_millis(450));
    assert_eq!(client.log(|log| log.output_sizes[told..].to_vec()), [(0, 0); 0]);
}

/// The program runs on, and the application goes on as it was.
pub fn starting_a_program_changes_nothing_here() {
    let fixture = Fixture::new();
    let display = std::env::var_os("WAYLAND_DISPLAY");
    let started = Instant::now();
    let pid = fixture.compositor.spawn_program("sleep", ["3"]).unwrap();
    assert!(started.elapsed() < Duration::from_secs(2), "waited for the program");
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(std::env::var_os("WAYLAND_DISPLAY"), display, "windows of the application would open in it");
    // SAFETY: this only sends a signal, to a process that is ours to end.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}

/// When a program that was to be the input method ends, its connection is closed.
pub fn connection_goes_with_the_input_method() {
    let fixture = Fixture::new();
    fixture.settle();
    let sockets = || {
        let files = std::fs::read_dir("/proc/self/fd").unwrap();
        let links = files.filter_map(|file| std::fs::read_link(file.ok()?.path()).ok());
        links.filter(|link| link.to_string_lossy().starts_with("socket:")).count()
    };
    let before = sockets();
    for _ in 0..3 {
        // The argument says how it ends: one that is lost would have the shell wait for input.
        fixture.compositor.spawn_input_method("sh", ["-c", "test -S /proc/self/fd/$WAYLAND_SOCKET"]).unwrap();
    }
    fixture.wait("the connections to be closed", || sockets() <= before);
}

pub const ENVIRONMENT: &str = "environment";

/// In a process that has something in its environment.
pub fn run_environment(compositor: &Compositor) {
    let file = Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join(format!("env-{}", std::process::id()));
    let script = r#"test "$OF_THE_APPLICATION" = passed && test "$WAYLAND_DISPLAY" = "$1" && : > "$0""#;
    compositor.spawn_program("sh", ["-c", script, file.to_str().unwrap(), compositor.socket_name()]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::fs::remove_file(&file).is_err() {
        assert!(Instant::now() < deadline, "the program did not get its environment");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn program_gets_the_environment_of_the_application() {
    let output = output_of(ENVIRONMENT, |command| {
        command.env("OF_THE_APPLICATION", "passed").env("WAYLAND_DISPLAY", "of-another-compositor");
    });
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

pub const REPORTS: &str = "reports";

/// Has a bound UI ask for programs that do not exist, and a client show too much.
pub fn run_reports(compositor: &Compositor) {
    let ui = ui::DragIcon::new().expect("a component");
    ui.window().set_size(PhysicalSize::new(800, 600));
    compositor.bind(&ui);
    let global = ui.global::<ui::WaylandCompositor>();
    global.invoke_launch_program("/nonexistent/program".into(), ModelRc::<SharedString>::default());
    // SAFETY: no thread of this process looks at the environment now.
    unsafe { std::env::set_var("PATH", "/nonexistent") };
    global.invoke_launch_shell_command("some-command".into());
    compositor.set_shm_memory_limit(1);
    let client = Client::connect(compositor.socket_name());
    client.run(|state, qh| state.show(qh, "one", 50, 50, RED));
    super::run_event_loop_for(Duration::from_millis(500));
}

pub fn what_goes_wrong_is_reported() {
    let output = output_of(REPORTS, |_| {});
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    for part in [
        "cannot launch \"/nonexistent/program\": ",
        "cannot start sh to launch some-command: ",
        "a buffer of toplevel 1 is not shown: MemoryLimit",
    ] {
        assert_eq!(errors.matches(part).count(), 1, "{part:?} in {errors}");
    }
}

pub const NO_SOCKET: &str = "no-socket";

/// Tells why there is no compositor.
pub fn run_no_socket() {
    let Err(error) = Compositor::new() else { panic!("there is a socket") };
    assert!(matches!(error, Error::Socket(_)), "{error:?}");
    println!("{error}");
}

pub fn runtime_directory_that_does_not_do_is_explained() {
    let told = |dir: Option<&str>| {
        let output = output_of(NO_SOCKET, |command| {
            command.env_remove("XDG_RUNTIME_DIR");
            command.envs(dir.map(|dir| ("XDG_RUNTIME_DIR", dir)));
        });
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(told(None).contains("XDG_RUNTIME_DIR is not set"));
    assert!(told(Some("/nonexistent/directory")).contains("cannot create a lock file in XDG_RUNTIME_DIR (/nonexistent"));
    let long = Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join("x".repeat(100));
    std::fs::create_dir(&long).unwrap();
    assert!(told(long.to_str()).contains("is too long for the path of a socket"));
}

/// The two limits are about different memory.
pub fn gpu_limit_is_not_that_of_shared_memory() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.set_gpu_memory_limit(1);
    fixture.settle();
    assert_eq!(fixture.toplevel("one").map(|t| t.views.len()), Some(1));
    client.run(|state, qh| state.paint(qh, 210, 110, BLUE));
    fixture.wait_for_toplevel("one", |t| t.width == 210.0 && color_of(t) == BLUE);
}

pub const REFUSAL_IS_KEPT: &str = "refusal-is-kept";

/// The handler calls `bind()` while it is still to be told that a window is not shown.
pub fn run_refusal_is_kept(compositor: &Compositor) {
    let client = Client::connect(compositor.socket_name());
    client.run(|state, qh| state.show(qh, "one", 50, 50, RED));
    super::run_event_loop_for(Duration::from_millis(300));
    let ui = ui::DragIcon::new().expect("a component");
    ui.window().set_size(PhysicalSize::new(800, 600));
    let (to_bind, bound) = (compositor.clone(), Rc::new(Cell::new(false)));
    let done = bound.clone();
    compositor.set_event_handler(move |_| {
        // Of the first event, whichever that is. Nothing refuses a buffer before that.
        to_bind.set_shm_memory_limit(1);
        done.set(true);
        to_bind.bind(&ui);
    });
    client.run(|state, _| state.set_title("renamed"));
    super::run_event_loop_for(Duration::from_millis(500));
    assert!(bound.get());
}

pub fn refusal_is_reported_although_the_handler_binds() {
    let output = output_of(REFUSAL_IS_KEPT, |_| {});
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    assert_eq!(errors.matches("a buffer of toplevel 1 is not shown: MemoryLimit").count(), 1, "{errors}");
}
