// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! The Slint demo launcher as a Wayland compositor.
//!
//! Derived from `demos/launcher` of Slint, which lists the Slint demos and examples that are
//! installed and starts them. Here they do not open windows of their own: they are clients
//! of the compositor this launcher is, and show up inside its window.
//!
//! The demos are looked for next to this binary and in `PATH`.
//!
//! Arguments name demos to start right away, by their binary name, which is of use on
//! devices without anything to click with. `--fill` starts in full screen mode.
//!
//! `--input-method <command>` starts a shell command line as a client that may be the input
//! method, such as an on-screen keyboard that speaks input-method-v2:
//! `cargo run -p launcher -- --input-method my-keyboard`. Such a client learns what is typed
//! into text fields, passwords included. It gets its connection in `WAYLAND_SOCKET`, which only
//! programs that connect through libwayland or look at that variable themselves use. The
//! programs the command line starts inherit it until one of them connects. While an input
//! method is connected, the keyboard of the launcher stays away.
//!
//! The demos run with `SLINT_BACKEND` set to the value of `SLINT_CLIENT_BACKEND`, or `winit`
//! if that is not set, because what suits the launcher (like `linuxkms`) does not suit them.

slint::include_modules!();

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

struct CatalogEntry {
    binary: &'static str,
    title: &'static str,
    description: &'static str,
    args: &'static [&'static str],
}

/// The demos and examples this launcher knows about, by installed binary name.
/// Only the ones found in PATH (or next to the launcher) are shown.
const CATALOG: &[CatalogEntry] = &[
    CatalogEntry {
        binary: "printerdemo",
        title: "Printer Demo",
        description: "A fictional user interface for the touch screen of a printer.",
        args: &[],
    },
    CatalogEntry {
        binary: "energy-monitor",
        title: "Energy Monitor",
        description: "A fictional user interface of a device that monitors energy consumption in a building.",
        args: &[],
    },
    CatalogEntry {
        binary: "home-automation",
        title: "Home Automation",
        description: "A fictional user interface of a device that automates the control of a home.",
        args: &[],
    },
    CatalogEntry {
        binary: "usecases",
        title: "Usecases",
        description: "Different example use cases in one app.",
        args: &[],
    },
    CatalogEntry {
        binary: "gallery",
        title: "Widgets Gallery",
        description: "A gallery of the standard widgets that come with Slint.",
        args: &[],
    },
    CatalogEntry { binary: "todo", title: "Todo", description: "A simple todo list application.", args: &[] },
    CatalogEntry {
        binary: "memory",
        title: "Memory Game",
        description: "The memory game from the Slint tutorial.",
        args: &[],
    },
    CatalogEntry {
        binary: "slide_puzzle",
        title: "Slide Puzzle",
        description: "A sliding tile puzzle game.",
        args: &[],
    },
    CatalogEntry {
        binary: "carousel",
        title: "Carousel",
        description: "A custom carousel widget that can be controlled by touch, mouse, and keyboard.",
        args: &[],
    },
    CatalogEntry {
        binary: "speedometer",
        title: "Speedometer",
        description: "A dashboard with an animated speedometer.",
        args: &[],
    },
    // Slint and Bevy together: these draw with wgpu, and a lot more than the others.
    CatalogEntry {
        binary: "bevy_example",
        title: "Slint hosts Bevy",
        description: "A 3D scene rendered by Bevy, shown inside a Slint user interface.",
        args: &[],
    },
    CatalogEntry {
        binary: "bevy_hosts_slint",
        title: "Bevy hosts Slint",
        description: "A Slint user interface on a cube in a Bevy scene, drawn by the software renderer.",
        args: &[],
    },
    CatalogEntry {
        binary: "bevy_hosts_slint_gpu",
        title: "Bevy hosts Slint (GPU)",
        description: "The same with Skia drawing the user interface on the GPU.",
        args: &[],
    },
    // Clients do not have to be written with Slint.
    CatalogEntry {
        binary: "weston-terminal",
        title: "Terminal",
        description: "Not a Slint application: the terminal of Weston.",
        args: &[],
    },
];

/// Search for `binary` in `search_dirs` and return the first match.
fn find_binary(binary: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    search_dirs
        .iter()
        .map(|dir| dir.join(binary))
        .find(|candidate| candidate.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
}

/// When the process with this id was started, in ticks since boot. `None` once it is gone or
/// waits to be reaped.
fn started_at(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The fields after the name, which may hold spaces and parentheses, from the third on.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if matches!(fields.next()?, "Z" | "X") {
        return None;
    }
    fields.nth(18)?.parse().ok()
}

/// A process the launcher started. The system gives the id of one that is gone to another
/// sooner or later, which the start time tells apart.
#[derive(Clone, Copy, PartialEq)]
struct Process {
    pid: u32,
    started_at: Option<u64>,
}

impl Process {
    fn new(pid: u32) -> Self {
        Self { pid, started_at: started_at(pid) }
    }

    fn is_running(self) -> bool {
        self.started_at.is_some() && started_at(self.pid) == self.started_at
    }
}

/// The demos that were started and have no window yet, and what went wrong last: all that the
/// status line tells.
#[derive(Default)]
struct Progress {
    /// The one asked for last is at the end.
    demos: Vec<(&'static str, Process)>,
    /// An error, and until when it is shown.
    error: Option<(String, Instant)>,
}

impl Progress {
    /// How long an error is shown, unless another demo is started before that. It hides which
    /// demos are still starting meanwhile.
    const ERROR_SHOWN: Duration = Duration::from_secs(5);

    fn add(&mut self, title: &'static str, process: Process) {
        // What became of an earlier start of this demo is of no interest anymore.
        self.demos.retain(|&(other_title, other)| other_title != title && other.pid != process.pid);
        self.demos.push((title, process));
        self.error = None;
    }

    fn fail(&mut self, error: String, now: Instant) {
        self.error = Some((error, now + Self::ERROR_SHOWN));
    }

    /// Whether the process has yet to show its first window. One that had a window and closed
    /// it does not count: it may be about to end, or stay without a window for good.
    fn waits_for(&self, process: Process) -> bool {
        self.demos.iter().any(|&(_, other)| other == process)
    }

    /// Forgets the demos that have a window by now, those that ended without one, which is an
    /// error, and an error that was shown for long enough.
    fn update(&mut self, now: Instant, has_window: impl Fn(Process) -> bool, is_running: impl Fn(Process) -> bool) {
        self.error.take_if(|(_, until)| *until <= now);
        let mut ended = None;
        self.demos.retain(|&(title, process)| {
            if has_window(process) {
                return false;
            }
            let running = is_running(process);
            if !running {
                ended = Some(title);
            }
            running
        });
        if let Some(title) = ended {
            self.fail(format!("{title} ended without showing a window"), now);
        }
    }

    /// Whether `update()` has nothing to do until something is added.
    fn is_settled(&self) -> bool {
        self.demos.is_empty() && self.error.is_none()
    }

    fn status(&self) -> String {
        match (&self.error, self.demos.last()) {
            (Some((error, _)), _) => error.clone(),
            (None, Some((title, _))) => format!("Starting {title} …"),
            (None, None) => String::new(),
        }
    }
}

/// Keeps the status line in step with the demos that are starting.
#[derive(Default)]
struct Starting {
    progress: RefCell<Progress>,
    // Runs only while there is something to wait for, so that an idle launcher sleeps.
    timer: slint::Timer,
}

impl Starting {
    fn add(self: &Rc<Self>, ui: &LauncherWindow, title: &'static str, process: Process) {
        self.progress.borrow_mut().add(title, process);
        self.watch(ui);
    }

    fn fail(self: &Rc<Self>, ui: &LauncherWindow, error: String) {
        self.progress.borrow_mut().fail(error, Instant::now());
        self.watch(ui);
    }

    fn waits_for(&self, process: Process) -> bool {
        self.progress.borrow().waits_for(process)
    }

    fn watch(self: &Rc<Self>, ui: &LauncherWindow) {
        self.show(ui);
        if self.timer.running() {
            return;
        }
        let starting = Rc::downgrade(self);
        let ui = ui.as_weak();
        self.timer.start(slint::TimerMode::Repeated, Duration::from_millis(200), move || {
            if let (Some(starting), Some(ui)) = (starting.upgrade(), ui.upgrade()) {
                starting.look(&ui);
            }
        });
    }

    fn look(&self, ui: &LauncherWindow) {
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        let has_window = |process: Process| toplevels.iter().any(|toplevel| toplevel.pid == process.pid as i32);
        self.progress.borrow_mut().update(Instant::now(), has_window, Process::is_running);
        if self.progress.borrow().is_settled() {
            self.timer.stop();
        }
        self.show(ui);
    }

    fn show(&self, ui: &LauncherWindow) {
        ui.global::<Launcher>().set_status(self.progress.borrow().status().into());
    }
}

/// Brings the windows of a demo to the front, and remembers in which order windows were used
/// to do that: the one used last ends up on top.
///
/// The UI raises a window when it sees it become the active one. Activated all at once, only
/// the last would be seen to, so they are activated one after the other.
struct Windows {
    compositor: slint_wayland_compositor::Compositor,
    /// The ids of the toplevels, the one used last at the end.
    used: RefCell<Vec<i32>>,
    /// Those that are still to be raised.
    queue: RefCell<VecDeque<i32>>,
    /// The one being raised: its id, for how many ticks, and whether the UI has seen it.
    raising: std::cell::Cell<Option<(i32, u32, bool)>>,
    // Runs only while windows are being raised.
    timer: slint::Timer,
}

impl Windows {
    /// How often to look whether the UI has seen a window become active.
    const TICK: Duration = Duration::from_millis(20);
    /// How long a client gets to answer, in ticks, before the next window is raised.
    const PATIENCE: u32 = 25;

    fn new(compositor: slint_wayland_compositor::Compositor) -> Self {
        Self {
            compositor,
            used: Default::default(),
            queue: Default::default(),
            raising: Default::default(),
            timer: Default::default(),
        }
    }

    fn record(&self, id: i32) {
        let mut used = self.used.borrow_mut();
        used.retain(|other| *other != id);
        used.push(id);
    }

    /// The UI activated a toplevel, on a press or for a new window.
    fn activated_by_ui(&self, id: i32) {
        // Somebody wants another window: leave it at that.
        if self.raising.get().is_some_and(|(raising, ..)| raising != id) {
            self.queue.borrow_mut().clear();
            self.raising.set(None);
            self.timer.stop();
        }
        self.record(id);
        self.compositor.activate(id as u32);
    }

    /// Raises all toplevels of a process, and brings back those that are minimized. Returns
    /// false if it has none.
    fn raise(self: &Rc<Self>, ui: &LauncherWindow, pid: u32) -> bool {
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        // The compositor activates windows by itself, too: after one is closed, or when a
        // client asks for it.
        let mut active = toplevels.iter().filter(|toplevel| toplevel.activated);
        if let (Some(toplevel), None) = (active.next(), active.next()) {
            self.record(toplevel.id);
        }
        self.used.borrow_mut().retain(|id| toplevels.iter().any(|toplevel| toplevel.id == *id));

        let mut ids: Vec<i32> =
            toplevels.iter().filter(|toplevel| toplevel.pid == pid as i32).map(|toplevel| toplevel.id).collect();
        if ids.is_empty() {
            return false;
        }
        // Those that were never used go to the bottom.
        ids.sort_by_key(|id| self.used.borrow().iter().position(|other| other == id));
        *self.queue.borrow_mut() = ids.into();
        self.raise_next(ui);

        let windows = Rc::downgrade(self);
        let ui = ui.as_weak();
        self.timer.start(slint::TimerMode::Repeated, Self::TICK, move || {
            if let (Some(windows), Some(ui)) = (windows.upgrade(), ui.upgrade()) {
                windows.tick(&ui);
            }
        });
        true
    }

    fn raise_next(&self, ui: &LauncherWindow) {
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        loop {
            let Some(id) = self.queue.borrow_mut().pop_front() else {
                self.raising.set(None);
                self.timer.stop();
                return;
            };
            // It may have been closed meanwhile.
            if toplevels.iter().any(|toplevel| toplevel.id == id) {
                self.raising.set(Some((id, 0, false)));
                self.record(id);
                self.compositor.activate(id as u32);
                return;
            }
        }
    }

    fn tick(&self, ui: &LauncherWindow) {
        let Some((id, ticks, seen)) = self.raising.get() else { return self.timer.stop() };
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        let Some(pid) = toplevels.iter().find(|toplevel| toplevel.id == id).map(|toplevel| toplevel.pid) else {
            return self.raise_next(ui);
        };
        // It is the only active one of its client: what follows is a change the UI notices.
        let active = toplevels.iter().filter(|t| t.pid == pid).all(|t| t.activated == (t.id == id));
        // One more tick for the UI to act on it.
        if (active && seen) || ticks >= Self::PATIENCE {
            self.raise_next(ui);
        } else {
            self.raising.set(Some((id, ticks + 1, active)));
        }
    }
}

/// What an argument asks for.
enum Argument {
    Fill,
    InputMethod(String),
    /// The binary name of a demo to start.
    Demo(String),
}

fn parse_arguments(mut arguments: impl Iterator<Item = String>) -> Result<Vec<Argument>, &'static str> {
    let mut parsed = Vec::new();
    while let Some(argument) = arguments.next() {
        parsed.push(match argument.as_str() {
            "--fill" => Argument::Fill,
            "--input-method" => {
                Argument::InputMethod(arguments.next().ok_or("--input-method needs a command to start")?)
            }
            _ => Argument::Demo(argument),
        });
    }
    Ok(parsed)
}

/// What the command line asks to be started.
enum Start {
    /// A demo, by its place in the list.
    Demo(i32),
    InputMethod(String),
}

/// Calls `start` once the window has a size, which clients are then told is that of their
/// screen. A program that connects earlier would choose its size for a screen of 1920x1080.
///
/// The window gets its size when it is created, soon after the event loop starts, whether or
/// not it is ever drawn. Should it have none after two seconds, `start` is called all the same.
/// Waiting ends when the returned timer is dropped.
fn when_window_is_sized<C: slint::ComponentHandle + 'static>(
    ui: &C,
    compositor: &slint_wayland_compositor::Compositor,
    start: impl FnOnce() + 'static,
) -> std::rc::Rc<slint::Timer> {
    let timer = std::rc::Rc::new(slint::Timer::default());
    let (ui, compositor) = (ui.as_weak(), compositor.clone());
    let (weak, mut start) = (std::rc::Rc::downgrade(&timer), Some(start));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(10), move || {
        let Some(ui) = ui.upgrade() else { return };
        let (size, scale) = (ui.window().size(), ui.window().scale_factor());
        if size.width > 0 && size.height > 0 {
            // `bind()` gets to this with the next frame or a little later only.
            let logical = size.to_logical(scale);
            compositor.set_output_size(logical.width.round() as u32, logical.height.round() as u32);
            compositor.set_output_scale(scale);
        } else if std::time::Instant::now() < deadline {
            return;
        }
        if let Some(timer) = weak.upgrade() {
            timer.stop();
        }
        if let Some(start) = start.take() {
            start();
        }
    });
    timer
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Before the window opens: a mistake on the command line ends the program right away.
    let arguments = parse_arguments(std::env::args().skip(1)).unwrap_or_else(|error| {
        eprintln!("launcher: {error}");
        std::process::exit(2);
    });

    let mut search_dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        search_dirs.extend(exe.parent().map(PathBuf::from));
    }
    if let Some(path) = std::env::var_os("PATH") {
        search_dirs.extend(std::env::split_paths(&path));
    }
    let installed: Vec<(&'static CatalogEntry, PathBuf)> =
        CATALOG.iter().filter_map(|entry| find_binary(entry.binary, &search_dirs).map(|path| (entry, path))).collect();

    let ui = LauncherWindow::new()?;
    let compositor = slint_wayland_compositor::Compositor::new()?;
    compositor.bind(&ui);

    let status = compositor.clone();
    slint::Timer::single_shot(std::time::Duration::from_secs(2), move || {
        match status.gpu_buffers_unavailable_reason() {
            None => eprintln!("Clients can use GPU buffers"),
            Some(reason) => eprintln!("Clients have to use shared memory: {reason}"),
        }
    });

    let launcher = ui.global::<Launcher>();
    launcher.set_entries(ModelRc::new(
        installed
            .iter()
            .map(|(entry, _)| LauncherEntry { title: entry.title.into(), description: entry.description.into() })
            .collect::<VecModel<_>>(),
    ));

    let output = compositor.clone();
    let client_backend = std::env::var("SLINT_CLIENT_BACKEND").unwrap_or_else(|_| "winit".into());
    // The callback `bind()` set does no more than to activate: this also notes the order in
    // which windows are used.
    let windows = Rc::new(Windows::new(compositor.clone()));
    let used = windows.clone();
    ui.global::<WaylandCompositor>().on_activate(move |id| used.activated_by_ui(id));

    // The process each entry was started as, to switch to it instead of starting another.
    let running = RefCell::new(HashMap::<&str, Process>::new());
    let starting = Rc::new(Starting::default());
    let starting_input_method = starting.clone();
    let launch = {
        let ui = ui.as_weak();
        move |entry: &CatalogEntry, path: &std::path::Path| {
            let ui = ui.unwrap();
            let started = running.borrow().get(entry.binary).copied();
            if let Some(process) = started.filter(|process| process.is_running()) {
                if windows.raise(&ui, process.pid) {
                    return;
                }
                if starting.waits_for(process) {
                    starting.add(&ui, entry.title, process);
                    return;
                }
                // It closed its window and may never open another: start the demo anew.
            }
            // `env` sets the backend of the client, without a shell in between.
            let mut arguments = vec![std::ffi::OsString::from(format!("SLINT_BACKEND={client_backend}"))];
            arguments.push(path.into());
            arguments.extend(entry.args.iter().map(std::ffi::OsString::from));
            match compositor.spawn_program("env", arguments) {
                Ok(pid) => {
                    let process = Process::new(pid);
                    running.borrow_mut().insert(entry.binary, process);
                    starting.add(&ui, entry.title, process);
                }
                Err(error) => {
                    starting.fail(&ui, format!("Failed to start {}: {error}", entry.binary));
                }
            }
        }
    };

    let mut starts = Vec::new();
    for argument in arguments {
        match argument {
            Argument::Fill => ui.set_fill_mode(true),
            Argument::InputMethod(command) => starts.push(Start::InputMethod(command)),
            Argument::Demo(name) => match installed.iter().position(|(entry, _)| entry.binary == name) {
                Some(index) => starts.push(Start::Demo(index as i32)),
                None => eprintln!("{name} is not a demo that is installed"),
            },
        }
    }

    launcher.on_launch(move |index| {
        if let Some((entry, path)) = installed.get(index as usize) {
            launch(entry, path);
        }
    });

    let weak = ui.as_weak();
    let spawner = output.clone();
    let _starting = when_window_is_sized(&ui, &output, move || {
        let Some(ui) = weak.upgrade() else { return };
        for start in starts {
            match start {
                Start::Demo(index) => ui.global::<Launcher>().invoke_launch(index),
                // The user's own command line: this is what running it in a shell is for.
                Start::InputMethod(command) => {
                    if let Err(error) = spawner.spawn_input_method("sh", ["-c", &command]) {
                        let error = format!("Cannot start the input method: {error}");
                        eprintln!("launcher: {error}");
                        starting_input_method.fail(&ui, error);
                    }
                }
            }
        }
    });

    let result = ui.run();
    // When the display server went away, run() fails with the window still shown. Slint keeps a
    // window that is shown, and with it the compositor, whose socket would stay behind.
    let _ = ui.hide();
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PUZZLE: Process = Process { pid: 10, started_at: Some(100) };
    const CAROUSEL: Process = Process { pid: 11, started_at: Some(110) };

    fn after(seconds: u64, start: Instant) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn waits_only_for_the_first_window() {
        let now = Instant::now();
        let mut progress = Progress::default();
        progress.add("Puzzle", PUZZLE);
        progress.update(now, |_| false, |_| true);
        assert!(progress.waits_for(PUZZLE));
        assert_eq!(progress.status(), "Starting Puzzle …");

        progress.update(now, |_| true, |_| true);
        assert!(!progress.waits_for(PUZZLE));
        assert!(progress.is_settled());
        // The window is closed, the process still runs.
        progress.update(now, |_| false, |_| true);
        assert!(!progress.waits_for(PUZZLE));
        assert_eq!(progress.status(), "");
    }

    #[test]
    fn does_not_wait_for_another_process_with_the_same_id() {
        let mut progress = Progress::default();
        progress.add("Puzzle", PUZZLE);
        assert!(!progress.waits_for(Process { started_at: Some(200), ..PUZZLE }));
    }

    #[test]
    fn asking_again_keeps_one_entry_and_tells_it() {
        let mut progress = Progress::default();
        progress.add("Puzzle", PUZZLE);
        progress.add("Carousel", CAROUSEL);
        progress.add("Puzzle", PUZZLE);
        assert_eq!(progress.demos.len(), 2);
        assert_eq!(progress.status(), "Starting Puzzle …");
    }

    #[test]
    fn an_error_hides_what_is_starting_only_for_a_while() {
        // Whichever was started first.
        for order in [[("Puzzle", PUZZLE), ("Carousel", CAROUSEL)], [("Carousel", CAROUSEL), ("Puzzle", PUZZLE)]] {
            let start = Instant::now();
            let mut progress = Progress::default();
            for (title, process) in order {
                progress.add(title, process);
            }
            let is_running = |process| process == PUZZLE;
            progress.update(start, |_| false, is_running);
            assert_eq!(progress.status(), "Carousel ended without showing a window");
            progress.update(after(4, start), |_| false, is_running);
            assert_eq!(progress.status(), "Carousel ended without showing a window");
            progress.update(after(5, start), |_| false, is_running);
            assert_eq!(progress.status(), "Starting Puzzle …");
            progress.update(after(6, start), |process| process == PUZZLE, is_running);
            assert_eq!(progress.status(), "");
            assert!(progress.is_settled());
        }
    }

    #[test]
    fn an_error_goes_although_nothing_else_is_starting() {
        let start = Instant::now();
        let mut progress = Progress::default();
        progress.fail("Failed".into(), start);
        progress.update(after(4, start), |_| false, |_| false);
        assert_eq!(progress.status(), "Failed");
        assert!(!progress.is_settled());
        progress.update(after(5, start), |_| false, |_| false);
        assert_eq!(progress.status(), "");
        assert!(progress.is_settled());
    }

    #[test]
    fn starting_a_demo_replaces_an_error() {
        let mut progress = Progress::default();
        progress.fail("Failed".into(), Instant::now());
        progress.add("Puzzle", PUZZLE);
        assert_eq!(progress.status(), "Starting Puzzle …");
    }
}
