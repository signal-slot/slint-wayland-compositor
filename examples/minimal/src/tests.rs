//! Tests of what the example makes of its command line, and when it starts what is named there.
//!
//! What needs a compositor runs in a process of its own, with Slint's testing backend and a
//! runtime directory of its own: this test program, run again for one test only. No screen is
//! needed.

use std::cell::Cell;
use std::fs::File;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
use i_slint_core::platform::EventLoopProxy;
use i_slint_core::renderer::{Renderer, RendererSealed};
use i_slint_core::{InternalToken, SlintContextWeak};
use slint::platform::{Platform, WindowAdapter, WindowEvent};
use slint::{PhysicalSize, PlatformError};
use slint_wayland_compositor::Compositor;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, QueueHandle};

use super::*;

fn parse(arguments: &[&str]) -> Result<Vec<(&'static str, String)>, &'static str> {
    let starts = parse_arguments(arguments.iter().map(|argument| argument.to_string()))?;
    Ok(starts
        .into_iter()
        .map(|start| match start {
            Start::Client(command) => ("client", command),
            Start::InputMethod(command) => ("input method", command),
        })
        .collect())
}

#[test]
fn arguments_are_started_in_order() {
    assert_eq!(parse(&[]), Ok(Vec::new()));
    let expected = [("client", "one -a"), ("input method", "keyboard"), ("client", "two")];
    assert_eq!(
        parse(&["one -a", "--input-method", "keyboard", "two"]),
        Ok(expected.map(|(kind, command)| (kind, command.to_string())).to_vec())
    );
}

#[test]
fn input_method_needs_a_command() {
    assert!(parse(&["one", "--input-method"]).is_err());
}

/// Says what the other process is to do.
const CASE: &str = "MINIMAL_TEST_CASE";
/// What is expected to happen is waited for this long.
const PATIENCE: Duration = Duration::from_secs(30);
/// What the example says of a program that it could not start.
const CANNOT_START: &str = "cannot start a program";
/// Where the other process writes its standard error, in its runtime directory.
const STDERR: &str = "stderr";

/// Runs `in_another_process()` with this case. The example gets to see all of the command line,
/// that for the test runner included, and starts its words as clients, which fails.
fn run(case: &str, arguments: &[&str], look: impl FnOnce(&Path, Output)) {
    // The example would start this program again and again if it took its own name for a client.
    assert!(std::env::var_os(CASE).is_none(), "started by itself");
    // Sockets of the tests do not belong next to those of a session. The path of one is limited.
    // Tests run at the same time.
    static RUNS: AtomicU32 = AtomicU32::new(0);
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    let directory = std::env::temp_dir().join(format!("cm-{}-{run}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    // A file and no pipe, so that the other process can see what it has said so far.
    let stderr = directory.join(STDERR);
    let mut output = Command::new(std::env::current_exe().unwrap())
        .args(["tests::in_another_process", "--exact", "--ignored", "--nocapture", "--"])
        .args(arguments)
        .env(CASE, case)
        .env("XDG_RUNTIME_DIR", &directory)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .stderr(File::create(&stderr).unwrap())
        .output()
        .unwrap();
    output.stderr = std::fs::read(stderr).unwrap();
    print!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    look(&directory, output);
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
#[ignore = "for a process of its own, see run()"]
fn in_another_process() {
    match std::env::var(CASE).as_deref() {
        Ok("program") => {
            program(|directory| ["client", "input-method"].iter().all(|name| directory.join(name).exists()))
        }
        Ok("no-shell") => {
            std::env::set_var("PATH", "");
            program(|directory| std::fs::read_to_string(directory.join(STDERR)).unwrap().contains(CANNOT_START));
        }
        Ok("sizes") => sizes(),
        _ => {}
    }
}

/// The whole example, until what the test expects is `done` or `PATIENCE` is over. That counts
/// from when the event loop runs, however long it took to get there.
fn program(done: impl Fn(&Path) -> bool + 'static) {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let directory = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    let (timer, mut deadline) = (slint::Timer::default(), None);
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(10), move || {
        let deadline = *deadline.get_or_insert_with(|| Instant::now() + PATIENCE);
        if done(&directory) || Instant::now() > deadline {
            slint::quit_event_loop().unwrap();
        }
    });
    main().unwrap();
}

/// Both reach the compositor, and only the input method gets its connection from it.
#[test]
fn starts_programs() {
    let command = |name: &str| {
        format!(
            r#"cd "$XDG_RUNTIME_DIR" && echo "${{WAYLAND_DISPLAY:+display}} ${{WAYLAND_SOCKET:+socket}}" >{name}.new && mv {name}.new {name}"#
        )
    };
    run("program", &[&command("client"), "--input-method", &command("input-method")], |directory, output| {
        assert!(output.status.success(), "{}", output.status);
        let told = |name| std::fs::read_to_string(directory.join(name)).unwrap_or_else(|_| panic!("no {name}"));
        assert_eq!(told("client").trim_end(), "display");
        assert!(told("input-method").trim_end().ends_with("socket"));
    });
}

/// Without a shell in `PATH`. What cannot be started is told, and the example runs on.
#[test]
fn tells_what_cannot_be_started() {
    run("no-shell", &["one"], |_, output| {
        assert!(output.status.success(), "{}", output.status);
        assert!(String::from_utf8_lossy(&output.stderr).contains(CANNOT_START));
    });
}

#[test]
fn mistake_on_the_command_line_ends_the_example() {
    run("program", &["--input-method"], |_, output| {
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("--input-method needs a command"));
    });
}

#[test]
fn programs_start_with_the_size_of_the_window() {
    run("sizes", &[], |_, output| assert!(output.status.success(), "{}", output.status));
}

/// Slint's testing backend, with windows whose size the tests say: its own always have one.
struct Backend(TestingBackend);

struct SizedWindow {
    window: slint::Window,
    this: Weak<Self>,
    size: Cell<PhysicalSize>,
}

thread_local! {
    static MADE: Cell<Option<Rc<SizedWindow>>> = const { Cell::new(None) };
}

impl Platform for Backend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = Rc::new_cyclic(|weak: &Weak<SizedWindow>| SizedWindow {
            window: slint::Window::new(weak.clone()),
            this: weak.clone(),
            size: Default::default(),
        });
        MADE.set(Some(window.clone()));
        Ok(window)
    }

    fn bind_context(&self, context: SlintContextWeak, token: InternalToken) {
        self.0.bind_context(context, token);
    }

    fn run_event_loop(&self) -> Result<(), PlatformError> {
        self.0.run_event_loop()
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        self.0.new_event_loop_proxy()
    }

    fn duration_since_start(&self) -> Duration {
        self.0.duration_since_start()
    }
}

impl WindowAdapter for SizedWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        self.size.get()
    }

    fn renderer(&self) -> &dyn Renderer {
        self
    }
}

impl RendererSealed for SizedWindow {
    fn set_window_adapter(&self, _: &Rc<dyn WindowAdapter>) {}

    fn window_adapter(&self) -> Option<Rc<dyn WindowAdapter>> {
        self.this.upgrade().map(|window| window as _)
    }

    fn supports_transformations(&self) -> bool {
        true
    }
}

/// What a client is told about its screen: the size in pixels, and the scale.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Screen {
    size: (i32, i32),
    scale: i32,
}

impl Screen {
    fn ask(socket: PathBuf) -> Self {
        let connection = Connection::from_socket(UnixStream::connect(socket).unwrap()).unwrap();
        let mut queue = connection.new_event_queue();
        connection.display().get_registry(&queue.handle(), ());
        let mut screen = Self::default();
        for _ in 0..2 {
            queue.roundtrip(&mut screen).unwrap();
        }
        screen
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Screen {
    fn event(
        _: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { name, interface, .. } = event {
            if interface == "wl_output" {
                registry.bind::<wl_output::WlOutput, _, _>(name, 2, handle, ());
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Screen {
    fn event(
        screen: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_output::Event::Mode { width, height, .. } => screen.size = (width, height),
            wl_output::Event::Scale { factor } => screen.scale = factor,
            _ => {}
        }
    }
}

/// After this long, or a little less, the example no longer waits for a window without a size.
const GIVES_UP: Duration = Duration::from_millis(1900);

/// Has a client connect as soon as programs are started. `after` is called once, when the window has
/// had no size for a while. Returns what the client is told, and how long it took.
fn first_client(size: PhysicalSize, scale: f32, after: impl FnOnce(&SizedWindow) + 'static) -> (Screen, Duration) {
    let ui = MainWindow::new().unwrap();
    let window = MADE.take().unwrap();
    window.size.set(size);
    ui.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
    let compositor = Compositor::new().unwrap();
    let socket = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(compositor.socket_name());

    let (started, begin) = (Rc::new(Cell::new(None)), Instant::now());
    let (told, screen) = std::sync::mpsc::channel();
    let at = started.clone();
    let waiting = when_window_is_sized(&ui, &compositor, move || {
        at.set(Some(begin.elapsed()));
        std::thread::spawn(move || {
            told.send(Screen::ask(socket)).unwrap();
            slint::quit_event_loop().unwrap();
        });
    });
    let before = started.clone();
    // Dropped with this run: a later one must not be ended or looked at by them.
    let (change, patience) = (slint::Timer::default(), slint::Timer::default());
    let mut after = Some(after);
    change.start(slint::TimerMode::SingleShot, Duration::from_millis(300), move || {
        if size.width == 0 {
            // On a machine that stood still, the example may have given up by now.
            let early = before.get().filter(|after| *after < GIVES_UP);
            assert_eq!(early, None, "started before the window had a size");
        }
        if let Some(after) = after.take() {
            after(&window);
        }
    });
    patience.start(slint::TimerMode::SingleShot, PATIENCE, || slint::quit_event_loop().unwrap());
    slint::run_event_loop_until_quit().unwrap();
    assert!(!waiting.running(), "it goes on looking at the size");
    (screen.try_recv().expect("nothing was started"), started.get().unwrap())
}

fn sizes() {
    let backend = TestingBackend::new(TestingBackendOptions { mock_time: false, threading: true });
    slint::platform::set_platform(Box::new(Backend(backend))).unwrap();

    let (screen, _) = first_client(PhysicalSize::new(1000, 500), 2.0, |_| {});
    assert_eq!(screen, Screen { size: (1000, 500), scale: 2 });
    // The window gets its size late. If the example gave up on it first, the machine stood still
    // and the run says nothing: it is made again.
    let (late, begin) = (Screen { size: (640, 400), scale: 1 }, Instant::now());
    loop {
        let (screen, after) =
            first_client(PhysicalSize::default(), 1.0, |window| window.size.set(PhysicalSize::new(640, 400)));
        if screen == late || after < GIVES_UP || begin.elapsed() > PATIENCE {
            assert_eq!(screen, late);
            break;
        }
    }
    // It never does.
    let (_, after) = first_client(PhysicalSize::default(), 1.0, |_| {});
    assert!(after >= GIVES_UP, "started after {after:?}");
}
