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
//! They get no `DISPLAY`, so that none opens its window on an X server, outside of the launcher.

slint::include_modules!();

mod closing;
mod window_name;

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use slint_wayland_compositor::ui::WaylandToplevel;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Read;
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

/// The environment variable that marks what one start of the launcher began: a program passes it
/// on to those it starts, whatever becomes of their parents.
const MARK: &str = "SLINT_LAUNCHER_START";

/// `NAME=value`, as `env` takes it and as it is in `/proc/<pid>/environ`.
fn mark(start: u32) -> String {
    format!("{MARK}={}.{start}", std::process::id())
}

/// The environment `pid` was started with, or `None` if the process may not be looked at or is
/// gone.
///
/// This reads the memory of the process on the thread of the event loop. Linux does not wait for
/// files there, which a process could make never answer (`FOLL_ANON`), but a process can say that
/// its environment is gigabytes long (`PR_SET_MM_MAP`), hence the limit. No environment a program
/// is started with is as long as that.
fn environment(pid: u32) -> Option<Vec<u8>> {
    let mut environment = Vec::new();
    std::fs::File::open(format!("/proc/{pid}/environ")).ok()?.take(8 << 20).read_to_end(&mut environment).ok()?;
    Some(environment)
}

/// A process the launcher started. The system gives the id of one that is gone to another
/// sooner or later, which the start time tells apart.
#[derive(Clone, Copy, PartialEq)]
struct Process {
    pid: u32,
    started_at: Option<u64>,
    /// Which of the launcher's starts this was, see `mark()`.
    start: u32,
}

impl Process {
    fn new(pid: u32, start: u32) -> Self {
        Self { pid, started_at: started_at(pid), start }
    }

    fn is_running(self) -> bool {
        self.started_at.is_some() && started_at(self.pid) == self.started_at
    }

    /// Whether `pid` is this process or one that comes from it. Not told for a process that may
    /// not be looked at, like one of another user.
    fn began(self, pid: u32) -> bool {
        let mark = mark(self.start);
        environment(pid)
            .is_some_and(|environment| environment.split(|&byte| byte == 0).any(|variable| variable == mark.as_bytes()))
    }

    /// Whether this process still runs, or one that comes from it: a script may start the program
    /// in the background and end.
    fn is_alive(self) -> bool {
        let found = || {
            std::fs::read_dir("/proc").is_ok_and(|processes| {
                processes.flatten().any(|entry| {
                    entry.file_name().to_str().and_then(|name| name.parse().ok()).is_some_and(|pid| self.began(pid))
                })
            })
        };
        // Looked for twice: a process tells no environment while it executes another program.
        self.is_running() || found() || found()
    }

    /// The ids of the toplevels of this process. If it has none, those of the processes that come
    /// from it: a script may run the program as a process of its own. Not both, or what is started
    /// in a terminal would count as the terminal's.
    fn windows(self, toplevels: &impl Model<Data = WaylandToplevel>) -> Vec<i32> {
        let of = |test: &dyn Fn(u32) -> bool| -> Vec<i32> {
            toplevels.iter().filter(|toplevel| test(toplevel.pid as u32)).map(|toplevel| toplevel.id).collect()
        };
        let own = of(&|pid| pid == self.pid && self.is_running());
        if !own.is_empty() {
            return own;
        }
        of(&|pid| self.began(pid))
    }
}

impl Process {
    /// How long the program has to clean up behind itself.
    const GRACE: Duration = Duration::from_secs(1);

    /// Ends this process and, if `all`, every one that has the mark of its start: a script and
    /// what it started. No other process that has one of their ids by now.
    ///
    /// SIGTERM comes first: programs that wait for it remove their temporary files and locks, and
    /// for the others it is as good. One that is stopped or hangs in what it does about the
    /// signal, as the driver of the STM32MP257F-DK can, is left to SIGKILL.
    fn end(self, all: bool) -> std::io::Result<()> {
        let result = self.signal(all, rustix::process::Signal::TERM);
        slint::Timer::single_shot(Self::GRACE, move || {
            // Looked for anew: a script may have started something meanwhile. What has gone, as it
            // should have, is not found.
            if let Err(error) = self.signal(all, rustix::process::Signal::KILL) {
                eprintln!("launcher: cannot end process {}: {error}", self.pid);
            }
        });
        result
    }

    /// When `pid` was started, if it is one to be ended: this process, or with `all` one that has
    /// the mark of its start. Never the launcher.
    fn to_be_ended(self, pid: u32, all: bool) -> Option<u64> {
        let started = started_at(pid)?;
        let this = pid == self.pid && self.started_at == Some(started);
        (pid != std::process::id() && (this || all && self.began(pid))).then_some(started)
    }

    /// Sends the signal to what `end()` is to end. Goes on after a process that cannot be sent it,
    /// and returns the first such error.
    fn signal(self, all: bool, signal: rustix::process::Signal) -> std::io::Result<()> {
        use rustix::process::{pidfd_open, pidfd_send_signal, Pid, PidfdFlags};
        let pids: Vec<u32> = if all {
            let processes = std::fs::read_dir("/proc")?.flatten();
            processes.filter_map(|entry| entry.file_name().to_str()?.parse().ok()).collect()
        } else {
            vec![self.pid]
        };
        let mut result = Ok(());
        for pid in pids {
            let Some(started) = self.to_be_ended(pid, all) else { continue };
            let Some(id) = Pid::from_raw(pid as i32) else { continue };
            // Stands for whichever process has the id now, also after that is gone. So what is
            // found out about the id from here on is true for the signal.
            let sent = pidfd_open(id, PidfdFlags::empty()).and_then(|process| {
                if self.to_be_ended(pid, all) != Some(started) {
                    return Ok(());
                }
                pidfd_send_signal(&process, signal)
            });
            if let Err(error) = sent {
                // It may have ended just now.
                if error != rustix::io::Errno::SRCH && result.is_ok() {
                    result = Err(error.into());
                }
            }
        }
        result
    }
}

/// All demos that were started, by their titles. More than `Launching::running` has: a demo can be
/// started again while a process of it is left.
#[derive(Default)]
struct Started(RefCell<Vec<(&'static str, Process)>>);

impl Started {
    fn add(&self, title: &'static str, process: Process) {
        let mut started = self.0.borrow_mut();
        started.retain(|(_, process)| process.is_alive());
        started.push((title, process));
    }

    /// The demo this window is one of, as `Process::windows()` tells: by its own process, or by
    /// the mark of its start if that has no window, like a script. So not by what was started in
    /// a terminal that has a window.
    fn find(
        &self,
        toplevel: &WaylandToplevel,
        toplevels: &impl Model<Data = WaylandToplevel>,
    ) -> Option<(&'static str, Process)> {
        let has_window = |process: Process| process.windows(toplevels).contains(&toplevel.id);
        self.0.borrow().iter().copied().find(|&(_, process)| has_window(process))
    }

    /// The ids of the toplevels of a demo.
    fn windows(&self, title: &str, toplevels: &impl Model<Data = WaylandToplevel>) -> Vec<i32> {
        let started = self.0.borrow();
        started
            .iter()
            .filter(|(other, _)| *other == title)
            .flat_map(|(_, process)| process.windows(toplevels))
            .collect()
    }
}

/// The demos, as programs that can be ended.
struct Demos {
    started: Rc<Started>,
    /// For its windows, which tell what is a demo's.
    ui: slint::Weak<LauncherWindow>,
}

impl Demos {
    fn find(&self, toplevel: &WaylandToplevel) -> Option<(&'static str, Process)> {
        let toplevels = self.ui.upgrade()?.global::<WaylandCompositor>().get_toplevels();
        self.started.find(toplevel, &toplevels)
    }
}

impl closing::Programs for Demos {
    fn name(&self, toplevel: &WaylandToplevel) -> Option<slint::SharedString> {
        self.find(toplevel).map(|(title, _)| title.into())
    }

    /// Of a window of the process that was started, ends that process alone. What it started is
    /// left to it: a terminal hangs up on its shell as it goes, and programs with windows of their
    /// own, which the question did not name, stay. A window of another process of the start means
    /// that the start is a script, or what one left, and all of it is ended.
    fn end(&self, toplevel: &WaylandToplevel) {
        let Some((title, process)) = self.find(toplevel) else { return };
        let own = toplevel.pid as u32 == process.pid && process.is_running();
        if let Err(error) = process.end(!own) {
            eprintln!("launcher: cannot end {title}: {error}");
        }
    }
}

/// The demos that were started and have no window yet, and what went wrong last: all that the
/// status line tells.
#[derive(Default)]
struct Progress {
    /// With when they were started. The one asked for last is at the end.
    demos: Vec<(&'static str, Process, Instant)>,
    /// An error, and until when it is shown.
    error: Option<(String, Instant)>,
}

impl Progress {
    /// How long an error is shown, unless another demo is started before that. It hides which
    /// demos are still starting meanwhile.
    const ERROR_SHOWN: Duration = Duration::from_secs(5);

    /// How long a demo is waited for. One that hangs before its first window can then be
    /// started again. Twice the slowest first buffer CLAUDE.md records: 30.5 s on a Raspberry
    /// Pi 5 after a boot.
    const PATIENCE: Duration = Duration::from_secs(60);

    fn add(&mut self, title: &'static str, process: Process, now: Instant) {
        // Asking again for the same process does not put the end of the wait off.
        let started = self.demos.iter().find(|&&(_, other, _)| other == process).map_or(now, |&(.., started)| started);
        // What became of an earlier start of this demo is of no interest anymore.
        self.demos.retain(|&(other_title, other, _)| other_title != title && other.pid != process.pid);
        self.demos.push((title, process, started));
        self.error = None;
    }

    fn fail(&mut self, error: String, now: Instant) {
        self.error = Some((error, now + Self::ERROR_SHOWN));
    }

    /// Whether the process has yet to show its first window. One that had a window and closed
    /// it does not count: it may be about to end, or stay without a window for good.
    fn waits_for(&self, process: Process) -> bool {
        self.demos.iter().any(|&(_, other, _)| other == process)
    }

    /// Forgets the demos that have a window by now, those that ended without one or showed none
    /// for too long, which is an error, and an error that was shown for long enough.
    fn update(&mut self, now: Instant, has_window: impl Fn(Process) -> bool, is_running: impl Fn(Process) -> bool) {
        self.error.take_if(|(_, until)| *until <= now);
        let mut error = None;
        self.demos.retain(|&(title, process, started)| {
            if has_window(process) {
                return false;
            }
            if !is_running(process) {
                error = Some(format!("{title} ended without showing a window"));
                return false;
            }
            if now.duration_since(started) >= Self::PATIENCE {
                error = Some(format!("{title} shows no window. Tap it to start it again."));
                return false;
            }
            true
        });
        if let Some(error) = error {
            self.fail(error, now);
        }
    }

    /// Whether `update()` has nothing to do until something is added.
    fn is_settled(&self) -> bool {
        self.demos.is_empty() && self.error.is_none()
    }

    fn status(&self) -> String {
        match (&self.error, self.demos.last()) {
            (Some((error, _)), _) => error.clone(),
            (None, Some((title, ..))) => format!("Starting {title} …"),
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
        self.progress.borrow_mut().add(title, process, Instant::now());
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
        let has_window = |process: Process| !process.windows(&toplevels).is_empty();
        self.progress.borrow_mut().update(Instant::now(), has_window, Process::is_alive);
        if self.progress.borrow().is_settled() {
            self.timer.stop();
        }
        self.show(ui);
    }

    fn show(&self, ui: &LauncherWindow) {
        ui.global::<Launcher>().set_status(self.progress.borrow().status().into());
    }
}

/// Removes the ids of toplevels that are gone from a list of ids, and keeps the order of the
/// others.
fn forget_closed(ids: &mut Vec<i32>, toplevels: &impl Model<Data = WaylandToplevel>) {
    ids.retain(|id| toplevels.iter().any(|toplevel| toplevel.id == *id));
}

/// Brings the windows of a demo to the front, and remembers in which order windows were used
/// to do that: the one used last ends up on top.
struct Windows {
    compositor: slint_wayland_compositor::Compositor,
    /// The ids of the toplevels, the one used last at the end.
    used: RefCell<Vec<i32>>,
}

impl Windows {
    fn new(compositor: slint_wayland_compositor::Compositor) -> Self {
        Self { compositor, used: Default::default() }
    }

    fn record(&self, id: i32) {
        let mut used = self.used.borrow_mut();
        used.retain(|other| *other != id);
        used.push(id);
    }

    /// Without this the list would grow with every window that was ever used.
    fn forget_closed(&self, ui: &LauncherWindow) {
        forget_closed(&mut self.used.borrow_mut(), &ui.global::<WaylandCompositor>().get_toplevels());
    }

    fn activate(&self, id: i32) {
        self.record(id);
        self.compositor.activate(id as u32);
    }

    /// Raises all toplevels of a process and of what comes from it, brings back those that are
    /// minimized, and gives the keyboard to the one used last. Returns false if it has none.
    fn raise(&self, ui: &LauncherWindow, process: Process) -> bool {
        self.forget_closed(ui);
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();

        let mut ids = process.windows(&toplevels);
        // Those that were never used go to the bottom.
        ids.sort_by_key(|id| self.used.borrow().iter().position(|other| other == id));
        let Some(&last) = ids.last() else { return false };

        // Before anything is activated, which can change the rows.
        let places: Vec<i32> = toplevels
            .iter()
            .map(|toplevel| ids.iter().position(|id| *id == toplevel.id).map_or(0, |place| place as i32 + 1))
            .collect();
        ui.invoke_raise_all(ModelRc::new(VecModel::from(places)));
        // All of them, in this order: when the last is closed, the compositor activates the one
        // before it. The UI only gets to see the last become active.
        for id in ids {
            self.activate(id);
        }
        ui.global::<Launcher>().invoke_give_keys(last);
        true
    }

    /// Notes the windows the compositor activates by itself, too: after one is closed, or when a
    /// client asks for it.
    fn note_activations(self: &Rc<Self>, ui: &LauncherWindow) {
        let (used, weak) = (self.clone(), ui.as_weak());
        ui.global::<Launcher>().on_activated(move |id| {
            used.forget_closed(&weak.unwrap());
            used.record(id);
        });
    }
}

/// What a tap on an entry of the list does: it brings up the demo, or starts it.
struct Launching {
    windows: Rc<Windows>,
    starting: Rc<Starting>,
    /// The process each entry was started as, to switch to it instead of starting another.
    running: RefCell<HashMap<&'static str, Process>>,
    started: Rc<Started>,
    client_backend: String,
    /// How many demos were started.
    starts: Cell<u32>,
}

impl Launching {
    fn launch(&self, ui: &LauncherWindow, entry: &CatalogEntry, path: &std::path::Path) {
        let started = self.running.borrow().get(entry.binary).copied();
        if let Some(process) = started.filter(|process| process.is_alive()) {
            if self.windows.raise(ui, process) {
                return;
            }
            if self.starting.waits_for(process) {
                self.starting.add(ui, entry.title, process);
                return;
            }
            // It closed its window and may never open another: start the demo anew.
        }
        let start = self.starts.get() + 1;
        self.starts.set(start);
        let arguments = client_arguments(&self.client_backend, start, path, entry.args);
        match self.windows.compositor.spawn_program("env", arguments) {
            Ok(pid) => {
                let process = Process::new(pid, start);
                self.running.borrow_mut().insert(entry.binary, process);
                self.started.add(entry.title, process);
                self.starting.add(ui, entry.title, process);
            }
            Err(error) => {
                self.starting.fail(ui, format!("Failed to start {}: {error}", entry.binary));
            }
        }
    }
}

/// What `env` is run with to start a demo, without a shell in between.
fn client_arguments(backend: &str, start: u32, path: &std::path::Path, args: &[&str]) -> Vec<std::ffi::OsString> {
    // Without `DISPLAY`: there is no XWayland, and a program that takes X11 would open its window
    // on the X server the launcher itself runs on, if any, where the launcher knows nothing of it.
    let mut arguments: Vec<std::ffi::OsString> = vec!["-u".into(), "DISPLAY".into()];
    arguments.push(mark(start).into());
    // The backend of the client, not that of the launcher.
    arguments.push(format!("SLINT_BACKEND={backend}").into());
    arguments.push(path.into());
    arguments.extend(args.iter().map(std::ffi::OsString::from));
    arguments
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

/// Prints whether clients can use GPU buffers, as soon as that is known.
///
/// The answer comes with the first frame, which on a slow start under Wayland can be after the
/// timer has asked for the first time: it asks until the answer changes. With some renderers that
/// never happens, so the tenth answer is printed whatever it is. Waiting ends when the returned
/// timer is dropped.
fn report_gpu_buffers(compositor: &slint_wayland_compositor::Compositor) -> std::rc::Rc<slint::Timer> {
    let timer = std::rc::Rc::new(slint::Timer::default());
    let not_yet = compositor.gpu_buffers_unavailable_reason();
    let (compositor, weak, mut tries) = (compositor.clone(), std::rc::Rc::downgrade(&timer), 0);
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(2), move || {
        let reason = compositor.gpu_buffers_unavailable_reason();
        tries += 1;
        if reason == not_yet && tries < 10 {
            return;
        }
        if let Some(timer) = weak.upgrade() {
            timer.stop();
        }
        match reason {
            None => eprintln!("Clients can use GPU buffers"),
            Some(reason) => eprintln!("Clients have to use shared memory: {reason}"),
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
    // On Wayland the window has no name for the compositor around it otherwise.
    slint::set_xdg_app_id(env!("CARGO_PKG_NAME"))?;
    let compositor = slint_wayland_compositor::Compositor::new()?;
    compositor.bind(&ui);

    let _reporting = report_gpu_buffers(&compositor);

    let launcher = ui.global::<Launcher>();
    launcher.set_entries(ModelRc::new(
        installed
            .iter()
            .map(|(entry, _)| LauncherEntry { title: entry.title.into(), description: entry.description.into() })
            .collect::<VecModel<_>>(),
    ));

    launcher.on_window_name(|title, app_id| window_name::window_name(&title, &app_id).into());

    let output = compositor.clone();
    let client_backend = std::env::var("SLINT_CLIENT_BACKEND").unwrap_or_else(|_| "winit".into());
    // The callback `bind()` set does no more than to activate: this also notes the order in
    // which windows are used.
    let windows = Rc::new(Windows::new(compositor.clone()));
    let (used, weak) = (windows.clone(), ui.as_weak());
    ui.global::<WaylandCompositor>().on_activate(move |id| {
        used.forget_closed(&weak.unwrap());
        used.activate(id);
    });
    windows.note_activations(&ui);

    let starting = Rc::new(Starting::default());
    let starting_input_method = starting.clone();
    let started = Rc::new(Started::default());
    let closer = compositor.clone();
    let programs = Demos { started: started.clone(), ui: ui.as_weak() };
    closing::Closing::connect(&ui, programs, move |id| closer.close(id as u32));
    let titles: Vec<&'static str> = installed.iter().map(|(entry, _)| entry.title).collect();
    let (demos, weak) = (started.clone(), ui.as_weak());
    launcher.on_close_demo(move |index| {
        let ui = weak.unwrap();
        let compositor = ui.global::<WaylandCompositor>();
        for id in demos.windows(titles[index as usize], &compositor.get_toplevels()) {
            compositor.invoke_close(id);
        }
    });
    let titles: Vec<&'static str> = installed.iter().map(|(entry, _)| entry.title).collect();
    let (demos, weak) = (started.clone(), ui.as_weak());
    launcher.on_windows_changed(move || {
        let ui = weak.unwrap();
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        let closable = titles.iter().map(|title| !demos.windows(title, &toplevels).is_empty());
        ui.global::<Launcher>().set_closable(ModelRc::new(closable.collect::<VecModel<_>>()));
    });
    let launching = Launching {
        windows,
        starting,
        running: Default::default(),
        started,
        client_backend,
        starts: Default::default(),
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

    let weak = ui.as_weak();
    launcher.on_launch(move |index| {
        if let Some((entry, path)) = installed.get(index as usize) {
            launching.launch(&weak.unwrap(), entry, path);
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

    const PUZZLE: Process = Process { pid: 10, started_at: Some(100), start: 1 };
    const CAROUSEL: Process = Process { pid: 11, started_at: Some(110), start: 2 };

    fn after(seconds: u64, start: Instant) -> Instant {
        start + Duration::from_secs(seconds)
    }

    /// How long a busy machine gets to do what a test waits for. Shorter than every `sleep` of
    /// the tests, so that none ends by itself and counts as ended by what is tested.
    const LIMIT: Duration = Duration::from_secs(20);

    /// Whether the condition holds within `LIMIT`.
    fn waited(mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + LIMIT;
        while !condition() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    fn is_stopped(pid: u32) -> bool {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
        stat.is_ok_and(|stat| stat.rsplit_once(") ").is_some_and(|(_, fields)| fields.starts_with('T')))
    }

    /// Whether the process, which `stop()` stopped, was sent neither SIGTERM nor SIGKILL since.
    /// SIGKILL wakes it as that is sent. SIGTERM does not: it stays pending, and the process
    /// stays stopped.
    fn was_not_signalled(pid: u32) -> bool {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let pending =
            status.lines().find_map(|line| u64::from_str_radix(line.strip_prefix("ShdPnd:")?.trim(), 16).ok());
        let term = 1 << (rustix::process::Signal::TERM.as_raw() - 1);
        is_stopped(pid) && pending.is_some_and(|pending| pending & term == 0)
    }

    /// Stops the process and waits for that: SIGTERM would still end it before.
    fn stop(pid: u32) {
        assert!(std::process::Command::new("kill").args(["-STOP", &pid.to_string()]).status().unwrap().success());
        assert!(waited(|| is_stopped(pid)), "{pid} did not stop");
    }

    /// A script that waits for the program, and one that starts it in the background and ends.
    #[test]
    fn finds_the_window_of_a_program_that_a_script_starts() {
        use std::io::BufRead;
        let window = |id, pid: u32| WaylandToplevel { id, pid: pid as i32, ..Default::default() };
        let scripts = [("sleep 30 & echo $!; wait", true), ("sleep 30 >/dev/null & echo $!", false)];
        for (start, (script, waits)) in (100..).zip(scripts) {
            let mut shell = std::process::Command::new("env")
                .args([&mark(start), "sh", "-c", script])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let process = Process::new(shell.id(), start);
            let mut line = String::new();
            std::io::BufReader::new(shell.stdout.take().unwrap()).read_line(&mut line).unwrap();
            let program: u32 = line.trim().parse().unwrap();
            if !waits {
                shell.wait().unwrap();
            }
            // The shell tells the id before its child has executed `sleep`, and there is no
            // environment to read while it does.
            let executed = || {
                std::fs::read_to_string(format!("/proc/{program}/comm")).is_ok_and(|name| name == "sleep\n")
                    && environment(program).is_some_and(|environment| !environment.is_empty())
            };
            assert!(waited(executed), "{script}");
            let toplevels = VecModel::from(vec![window(1, program), window(2, std::process::id())]);
            let found = (process.windows(&toplevels), process.is_alive());
            // A window of its own counts, and then what it started does not.
            let both = VecModel::from(vec![window(1, program), window(3, shell.id())]);
            let own = process.windows(&both);
            std::process::Command::new("kill").arg(program.to_string()).status().unwrap();
            shell.wait().unwrap();
            assert_eq!(found, (vec![1], true), "{script}");
            assert_eq!(own, if waits { vec![3] } else { vec![1] }, "{script}");
            // The program is no child of this one: somebody else reaps it, soon.
            assert!(waited(|| !process.is_alive()), "{script}");
            assert!(process.windows(&toplevels).is_empty(), "{script}");
        }
    }

    #[test]
    fn keeps_demos_away_from_an_x_server() {
        let printed = &["DISPLAY", "SLINT_BACKEND", MARK];
        let arguments = client_arguments("winit", 7, std::path::Path::new("printenv"), printed);
        let output = std::process::Command::new("env").args(arguments).env("DISPLAY", ":7").output().unwrap();
        let expected = format!("winit\n{}.7\n", std::process::id());
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
    }

    #[test]
    fn forgets_closed_windows_and_keeps_the_order_of_the_others() {
        let toplevels =
            |ids: &[i32]| VecModel::from_iter(ids.iter().map(|&id| WaylandToplevel { id, ..Default::default() }));
        let mut used = vec![4, 1, 3, 2];
        // The model is in the order the windows were made, not that of their use.
        forget_closed(&mut used, &toplevels(&[1, 2, 4, 5]));
        assert_eq!(used, [4, 1, 2]);
        forget_closed(&mut used, &toplevels(&[]));
        assert!(used.is_empty());
    }

    #[test]
    fn waits_only_for_the_first_window() {
        let now = Instant::now();
        let mut progress = Progress::default();
        progress.add("Puzzle", PUZZLE, now);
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
        progress.add("Puzzle", PUZZLE, Instant::now());
        assert!(!progress.waits_for(Process { started_at: Some(200), ..PUZZLE }));
    }

    #[test]
    fn asking_again_keeps_one_entry_and_tells_it() {
        let mut progress = Progress::default();
        let now = Instant::now();
        progress.add("Puzzle", PUZZLE, now);
        progress.add("Carousel", CAROUSEL, now);
        progress.add("Puzzle", PUZZLE, now);
        assert_eq!(progress.demos.len(), 2);
        assert_eq!(progress.status(), "Starting Puzzle …");
    }

    #[test]
    fn gives_up_on_a_demo_that_shows_no_window() {
        let start = Instant::now();
        let mut progress = Progress::default();
        progress.add("Puzzle", PUZZLE, start);
        progress.update(after(59, start), |_| false, |_| true);
        assert!(progress.waits_for(PUZZLE));
        // Tapped again: that does not extend the wait.
        progress.add("Puzzle", PUZZLE, after(59, start));
        progress.update(after(60, start), |_| false, |_| true);
        assert!(!progress.waits_for(PUZZLE));
        assert_eq!(progress.status(), "Puzzle shows no window. Tap it to start it again.");
        progress.update(after(65, start), |_| false, |_| true);
        assert_eq!(progress.status(), "");
        assert!(progress.is_settled());
    }

    #[test]
    fn an_error_hides_what_is_starting_only_for_a_while() {
        // Whichever was started first.
        for order in [[("Puzzle", PUZZLE), ("Carousel", CAROUSEL)], [("Carousel", CAROUSEL), ("Puzzle", PUZZLE)]] {
            let start = Instant::now();
            let mut progress = Progress::default();
            for (title, process) in order {
                progress.add(title, process, start);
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
        let now = Instant::now();
        progress.fail("Failed".into(), now);
        progress.add("Puzzle", PUZZLE, now);
        assert_eq!(progress.status(), "Starting Puzzle …");
    }

    #[test]
    fn tells_options_from_demos() {
        let parse = |arguments: &[&str]| parse_arguments(arguments.iter().map(|&argument| argument.into()));
        let parsed = parse(&["--fill", "gallery", "--input-method", "keyboard --small", "todo"]);
        assert!(matches!(
            parsed.as_deref(),
            Ok([Argument::Fill, Argument::Demo(first), Argument::InputMethod(command), Argument::Demo(second)])
                if first == "gallery" && command == "keyboard --small" && second == "todo"
        ));
        assert_eq!(parse(&["--input-method"]).err(), Some("--input-method needs a command to start"));
    }

    /// The first directory that has the program counts, and what cannot be executed is none.
    #[test]
    fn finds_programs_in_the_order_of_the_directories() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("launcher-test-{}", std::process::id()));
        let dirs = ["directory", "text", "first", "second"].map(|name| root.join(name));
        for dir in &dirs {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::create_dir(dirs[0].join("demo")).unwrap();
        for (dir, mode) in [(&dirs[1], 0o644), (&dirs[2], 0o755), (&dirs[3], 0o755)] {
            std::fs::write(dir.join("demo"), "").unwrap();
            std::fs::set_permissions(dir.join("demo"), PermissionsExt::from_mode(mode)).unwrap();
        }
        let (found, missing) = (find_binary("demo", &dirs), find_binary("other", &dirs));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found, Some(dirs[2].join("demo")));
        assert_eq!(missing, None);
    }

    #[test]
    fn a_demo_runs_until_it_ends_and_its_id_is_not_enough() {
        let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let process = Process::new(child.id(), 1);
        let running = process.is_running();
        // The system has given the id to a program that was started at another time.
        let successor = Process { started_at: process.started_at.map(|time| time + 1), ..process };
        let successor_running = successor.is_running();
        child.kill().unwrap();
        // It is gone although nobody has waited for it yet, which is when its id is free again.
        let ended = waited(|| !process.is_running());
        child.wait().unwrap();
        assert!(running && !successor_running && ended, "{running}, {successor_running}, {ended}");
        assert!(process.started_at > Some(0), "not a time: {:?}", process.started_at);
    }

    /// All tests that need a compositor: it needs an event loop, though not that it runs, and only
    /// one test per process can have one.
    #[test]
    fn with_a_compositor() {
        i_slint_backend_testing::init_integration_test_with_mock_time();
        // For the socket of the compositor. No other test looks at the variable.
        let runtime_dir = std::env::temp_dir().join(format!("launcher-{}", std::process::id()));
        std::fs::create_dir_all(&runtime_dir).unwrap();
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir) };
        let compositor = slint_wayland_compositor::Compositor::new().unwrap();
        std::fs::remove_dir_all(&runtime_dir).unwrap();

        windows_of_a_demo_are_raised_in_the_order_of_their_use(&compositor);
        windows_the_compositor_activates_are_noted_as_used(&compositor);
        a_tap_on_a_demo_that_runs_or_starts_starts_no_other(&compositor);
        a_demo_that_a_script_starts_is_told_apart_by_what_it_inherits(&compositor);
        a_program_that_is_stopped_is_ended_and_no_other();
        all_of_a_script_is_ended_and_of_a_terminal_only_itself();
    }

    /// Whether the child ends soon.
    fn ends_soon(child: &mut std::process::Child) -> bool {
        waited(|| child.try_wait().unwrap().is_some())
    }

    /// SIGTERM is enough for a program that runs, and one that is stopped is ended a second later. With an
    /// id that was given to another process nothing is ended.
    fn a_program_that_is_stopped_is_ended_and_no_other() {
        let start = || std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let (mut running, mut stopped, mut other) = (start(), start(), start());
        let process = |child: &std::process::Child| Process::new(child.id(), 1);
        // `other` is stopped too, which shows without waiting that it was not signalled.
        // A stopped one does not end by itself, should something fail.
        let _leftovers = Leftovers(vec![process(&stopped), process(&other)]);
        stop(stopped.id());
        stop(other.id());
        let successor = Process { started_at: process(&other).started_at.map(|time| time - 1), ..process(&other) };

        for process in [process(&running), process(&stopped), successor] {
            process.end(false).unwrap();
        }
        let by_sigterm = [ends_soon(&mut running), !is_stopped(stopped.id())];
        i_slint_backend_testing::mock_elapsed_time(Process::GRACE);
        let by_sigkill = ends_soon(&mut stopped);
        let other_signalled = !was_not_signalled(other.id());
        for child in [&mut running, &mut stopped, &mut other] {
            let _ = child.kill();
            child.wait().unwrap();
        }
        assert_eq!((by_sigterm, by_sigkill, other_signalled), ([true, false], true, false));
    }

    /// Kills what is left when a test is over, also when it failed.
    struct Leftovers(Vec<Process>);

    impl Drop for Leftovers {
        fn drop(&mut self) {
            for process in &self.0 {
                let _ = process.signal(true, rustix::process::Signal::KILL);
            }
        }
    }

    /// The processes that run `sleep` and have the mark of this start, once there are as many.
    fn sleepers(start: Process, count: usize) -> Vec<Process> {
        let mut found: Vec<Process> = Vec::new();
        waited(|| {
            found = std::fs::read_dir("/proc")
                .unwrap()
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
                .filter(|&pid| {
                    std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|name| name == "sleep\n")
                        && start.began(pid)
                })
                .map(|pid| Process::new(pid, start.start))
                .collect();
            found.len() == count
        });
        assert_eq!(found.len(), count, "start {}", start.start);
        found
    }

    /// Whether the process ends soon. Somebody else may have to reap it, which does not count.
    fn is_gone(process: Process) -> bool {
        waited(|| !process.is_running())
    }

    /// The window in question is that of a program that is stopped. A script that waits for it,
    /// or has ended, goes with it, and so does what the script starts meanwhile. A program with a
    /// window of its own that started another goes alone. Processes without the mark of the start
    /// stay.
    fn all_of_a_script_is_ended_and_of_a_terminal_only_itself() {
        use closing::Programs;
        // The script, how many programs it starts, and whether it has ended then.
        let scripts = [
            ("waits", "sleep 60 & wait", 1, false),
            ("ends", "sleep 60 >/dev/null &", 1, true),
            ("starts another", "trap 'sleep 60 & wait' TERM; sleep 60 & wait", 1, false),
            ("terminal", "sleep 60 & wait", 1, false),
        ];
        for (start, (name, script, count, ends)) in (200..).zip(scripts) {
            let spawn = |mark: &str| std::process::Command::new("env").args([mark, "sh", "-c", script]).spawn();
            let mut shell = spawn(&mark(start)).unwrap();
            let process = Process::new(shell.id(), start);
            let mut leftovers = Leftovers(vec![process]);
            let program = sleepers(process, count)[0];
            if ends {
                shell.wait().unwrap();
            }
            // Without a mark, and of another start.
            let mut unmarked = std::process::Command::new("sleep").arg("60").spawn().unwrap();
            let mut other = std::process::Command::new("env").args([&mark(start + 50), "sleep", "60"]).spawn().unwrap();
            // It has its mark once `env` has executed `sleep`, which a stopped one might never do.
            assert!(waited(|| Process::new(other.id(), start + 50).began(other.id())));
            // A stopped one does not end by itself, should an assertion fail.
            leftovers.0.extend([Process::new(unmarked.id(), start + 50), Process::new(other.id(), start + 50)]);
            // Stopped, all of them show without waiting that they were not signalled.
            for pid in [program.pid, unmarked.id(), other.id()] {
                stop(pid);
            }

            let (ui, toplevels) = launcher_with_toplevels();
            let window = |id, pid: u32| WaylandToplevel { id, pid: pid as i32, ..Default::default() };
            let terminal = name == "terminal";
            if terminal {
                toplevels.push(window(1, shell.id()));
            }
            toplevels.push(window(2, program.pid));
            toplevels.push(window(3, unmarked.id()));
            let started = Rc::new(Started::default());
            started.add("Puzzle", process);
            let demos = Demos { started, ui: ui.as_weak() };
            let names: Vec<_> = toplevels.iter().map(|toplevel| demos.name(&toplevel)).collect();
            // The window the user was asked about: that of the terminal, or of the program.
            demos.end(&toplevels.row_data(0).unwrap());
            // Whoever is to answer SIGTERM has done so. The script that starts another stays.
            let by_sigterm = terminal || ends || name == "starts another" || is_gone(process);
            let later = (name == "starts another").then(|| sleepers(process, 2));
            i_slint_backend_testing::mock_elapsed_time(Process::GRACE);

            if terminal {
                assert!(ends_soon(&mut shell), "{name}: the terminal stays");
                assert!(was_not_signalled(program.pid), "{name}: what was started in it went");
                // Without the terminal's window it counts as the demo's.
                assert_eq!(names, [Some("Puzzle".into()), None, None], "{name}");
            } else {
                assert_eq!(names, [Some("Puzzle".into()), None], "{name}");
                assert!(by_sigterm, "{name}: SIGTERM did not end the script");
                for process in [process, program].into_iter().chain(later.into_iter().flatten()) {
                    assert!(is_gone(process), "{name}: {} stays", process.pid);
                }
                let _ = shell.wait();
                assert!(!process.is_alive(), "{name}");
            }
            for child in [&mut unmarked, &mut other] {
                assert!(was_not_signalled(child.id()), "{name}: ended what is not of this start");
                child.kill().unwrap();
                child.wait().unwrap();
            }
        }
    }

    /// The process that was started has a window that puts it in question, and so has one it
    /// started while it has none itself.
    #[test]
    fn the_program_of_a_window_is_what_a_start_of_it_began() {
        let mut child = std::process::Command::new("env").args([&mark(41), "sleep", "60"]).spawn().unwrap();
        let mut from_it = std::process::Command::new("env").args([&mark(41), "sleep", "60"]).spawn().unwrap();
        let process = Process::new(child.id(), 41);
        let window = |id, pid: u32| WaylandToplevel { id, pid: pid as i32, ..Default::default() };
        let name = |process, pids: &[u32]| {
            let started = Started::default();
            started.add("Puzzle", process);
            let toplevels = VecModel::from_iter((1..).zip(pids).map(|(id, &pid)| window(id, pid)));
            let last = toplevels.row_data(pids.len() - 1).unwrap();
            started.find(&last, &toplevels).map(|(title, _)| title)
        };
        // A shell tells the id of a child before that has its environment: look for it.
        // Neither has the mark before `env` has executed `sleep`.
        assert!(waited(|| process.began(child.id()) && process.began(from_it.id())));
        let own = name(process, &[child.id()]);
        let inherited = name(process, &[from_it.id()]);
        let beside_own = name(process, &[child.id(), from_it.id()]);
        let stranger = name(process, &[std::process::id()]);
        let successor = Process { started_at: process.started_at.map(|time| time - 1), start: 43, ..process };
        let successor = name(successor, &[child.id()]);
        // What is closed by the entry is all that belongs to the demo, also of an earlier start of it.
        let started = Started::default();
        started.add("Puzzle", process);
        started.add("Puzzle", Process::new(std::process::id(), 42));
        started.add("Carousel", CAROUSEL);
        let toplevels = VecModel::from(vec![window(1, child.id()), window(2, std::process::id()), window(3, 1)]);
        let windows = started.windows("Puzzle", &toplevels);
        for child in [&mut child, &mut from_it] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert_eq!((own, inherited), (Some("Puzzle"), Some("Puzzle")));
        assert_eq!((beside_own, stranger, successor), (None, None, None));
        assert_eq!(windows, [1, 2]);
        assert_eq!(name(process, &[process.pid]), None, "after it has ended");
    }

    /// A window of the launcher, and the model that stands for the windows of its clients.
    fn launcher_with_toplevels() -> (LauncherWindow, Rc<VecModel<WaylandToplevel>>) {
        let ui = LauncherWindow::new().unwrap();
        let toplevels = Rc::new(VecModel::<WaylandToplevel>::default());
        ui.global::<WaylandCompositor>().set_toplevels(ModelRc::from(toplevels.clone()));
        (ui, toplevels)
    }

    /// Lets the UI run what a change of its properties calls for.
    fn settle() {
        (0..3).for_each(|_| i_slint_backend_testing::mock_elapsed_time(Duration::ZERO));
    }

    /// The windows of a demo come up in the order in which they were used, the last one on top and with the
    /// keyboard, whatever order they were made in. Another process has none of them.
    fn windows_of_a_demo_are_raised_in_the_order_of_their_use(compositor: &slint_wayland_compositor::Compositor) {
        let windows = Windows::new(compositor.clone());
        let ui = LauncherWindow::new().unwrap();
        // This process and one that is not there.
        let (own, other) = (std::process::id() as i32, i32::MAX);
        let toplevels = [(1, own), (2, other), (3, own), (4, own)];
        let toplevels = toplevels.map(|(id, pid)| WaylandToplevel { id, pid, ..Default::default() });
        ui.global::<WaylandCompositor>().set_toplevels(ModelRc::new(VecModel::from_iter(toplevels)));
        let stacking = Rc::new(RefCell::new(HashMap::new()));
        let told = stacking.clone();
        ui.global::<WaylandCompositor>().on_item_stacked(move |id, z| {
            told.borrow_mut().insert(id, z);
        });
        ui.show().unwrap();
        settle();

        // The first was never used, and the third twice.
        for id in [3, 4, 2, 3] {
            windows.record(id);
        }
        assert!(windows.raise(&ui, Process::new(own as u32, 1)));
        settle();
        let mut stacked = [1, 2, 3, 4];
        stacked.sort_by_key(|id| stacking.borrow()[id]);
        assert_eq!(stacked, [2, 1, 4, 3]);
        assert_eq!(ui.global::<Launcher>().get_chosen(), 3);
        assert_eq!(*windows.used.borrow(), [2, 1, 4, 3]);
        assert!(!windows.raise(&ui, Process::new(i32::MAX as u32 - 1, 1)));
        ui.hide().unwrap();
    }

    /// As the launcher hears of it: a row of the model becomes the active one.
    fn windows_the_compositor_activates_are_noted_as_used(compositor: &slint_wayland_compositor::Compositor) {
        let windows = Rc::new(Windows::new(compositor.clone()));
        let (ui, toplevels) = launcher_with_toplevels();
        windows.note_activations(&ui);
        for id in [1, 2] {
            toplevels.push(WaylandToplevel { id, ..Default::default() });
        }
        ui.show().unwrap();
        settle();

        for (row, id) in [(1, 2), (0, 1)] {
            toplevels.set_row_data(row, WaylandToplevel { id, activated: true, ..Default::default() });
            settle();
            toplevels.set_row_data(row, WaylandToplevel { id, ..Default::default() });
            settle();
        }
        assert_eq!(*windows.used.borrow(), [2, 1]);
        ui.hide().unwrap();
    }

    fn a_tap_on_a_demo_that_runs_or_starts_starts_no_other(compositor: &slint_wayland_compositor::Compositor) {
        const DEMO: CatalogEntry = CatalogEntry { binary: "sleep", title: "Sleep", description: "", args: &["60"] };
        let launching = Launching {
            windows: Rc::new(Windows::new(compositor.clone())),
            starting: Default::default(),
            running: Default::default(),
            started: Default::default(),
            client_backend: "winit".into(),
            starts: Default::default(),
        };
        let (ui, toplevels) = launcher_with_toplevels();
        let tap = || {
            launching.launch(&ui, &DEMO, std::path::Path::new(DEMO.binary));
            launching.running.borrow()[DEMO.binary]
        };

        let first = tap();
        // It has no window yet.
        let while_starting = tap();
        toplevels.push(WaylandToplevel { id: 7, pid: first.pid as i32, ..Default::default() });
        // The launcher sees the window and waits no longer.
        launching.starting.look(&ui);
        let waited_for = launching.starting.waits_for(first);
        let while_running = tap();
        for pid in [first.pid, while_starting.pid, while_running.pid] {
            let _ = std::process::Command::new("kill").arg(pid.to_string()).status();
        }

        assert_eq!(while_starting.pid, first.pid, "started again while it was starting");
        assert!(!waited_for);
        assert_eq!(while_running.pid, first.pid, "started again while it was running");
        assert_eq!(ui.global::<Launcher>().get_chosen(), 7, "not raised");
    }

    /// The entry is a script that waits for the program, or one that starts it in the background
    /// and ends: the status line, a second tap and the raising all go by the program's window.
    fn a_demo_that_a_script_starts_is_told_apart_by_what_it_inherits(
        compositor: &slint_wayland_compositor::Compositor,
    ) {
        const WAITS: CatalogEntry =
            CatalogEntry { binary: "waits", title: "Waits", description: "", args: &["-c", "sleep 30 & wait"] };
        const ENDS: CatalogEntry =
            CatalogEntry { binary: "ends", title: "Ends", description: "", args: &["-c", "sleep 30 &"] };
        // Each with a start of its own: what an earlier test or entry has killed may not be gone
        // yet, and must not be taken for the program of this one.
        for (start, entry) in (300..).zip([&WAITS, &ENDS]) {
            let launching = Launching {
                windows: Rc::new(Windows::new(compositor.clone())),
                starting: Default::default(),
                running: Default::default(),
                started: Default::default(),
                client_backend: "winit".into(),
                starts: Cell::new(start),
            };
            let (ui, toplevels) = launcher_with_toplevels();
            let tap = || {
                launching.launch(&ui, entry, std::path::Path::new("sh"));
                launching.running.borrow()[entry.binary]
            };

            let script = tap();
            // The `sleep` of this start, once it has been executed.
            let find = || {
                std::fs::read_dir("/proc").unwrap().flatten().find_map(|process| {
                    let pid: u32 = process.file_name().to_str()?.parse().ok()?;
                    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
                    (name == "sleep\n" && script.began(pid)).then_some(pid)
                })
            };
            let mut found = None;
            waited(|| {
                found = find();
                found.is_some()
            });
            let program = found.expect("the script has not started the program");
            if entry.binary == ENDS.binary {
                assert!(waited(|| !script.is_running()), "the script has not ended");
            }

            launching.starting.look(&ui);
            let before = ui.global::<Launcher>().get_status();
            let while_starting = tap();
            toplevels.push(WaylandToplevel { id: 9, pid: program as i32, ..Default::default() });
            launching.starting.look(&ui);
            let after = ui.global::<Launcher>().get_status();
            let while_running = tap();
            // With what a second start would have left: everything that has the mark of one.
            for started in [script, while_starting, while_running] {
                for process in std::fs::read_dir("/proc").unwrap().flatten() {
                    let pid = process.file_name().to_str().and_then(|name| name.parse().ok());
                    if let Some(pid) = pid.filter(|&pid| started.began(pid)) {
                        let _ = std::process::Command::new("kill").arg(pid.to_string()).status();
                    }
                }
            }

            let title = entry.title;
            assert_eq!(before, format!("Starting {title} …"), "{title}");
            assert_eq!(while_starting.pid, script.pid, "{title} started again while it was starting");
            assert_eq!(after, "", "{title}");
            assert_eq!(while_running.pid, script.pid, "{title} started again while it was running");
            assert_eq!(ui.global::<Launcher>().get_chosen(), 9, "{title} not raised");
        }
    }

    /// The timer is that of the launcher, which looks every 200 ms.
    #[test]
    fn status_line_tells_of_a_demo_until_its_own_window_is_there() {
        i_slint_backend_testing::init_no_event_loop();
        let ui = LauncherWindow::new().unwrap();
        let toplevels = Rc::new(VecModel::<WaylandToplevel>::default());
        ui.global::<WaylandCompositor>().set_toplevels(ModelRc::from(toplevels.clone()));
        let starting = Rc::new(Starting::default());
        let open = |pid| toplevels.push(WaylandToplevel { id: 1, pid, ..Default::default() });
        let look = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(250));
            ui.global::<Launcher>().get_status()
        };
        // A process that runs for as long as the test.
        let process = Process::new(std::process::id(), 1);
        starting.add(&ui, "Puzzle", process);
        assert_eq!(ui.global::<Launcher>().get_status(), "Starting Puzzle …");
        open(process.pid as i32 + 1);
        assert_eq!(look(), "Starting Puzzle …", "after the window of another program");
        open(process.pid as i32);
        assert_eq!(look(), "");
        // An idle launcher sleeps.
        assert!(!starting.timer.running());
    }
}
