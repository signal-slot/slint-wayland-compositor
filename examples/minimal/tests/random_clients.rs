//! Random Wayland clients in the real window of the example, for faults that need both: a client, and
//! Slint making and removing the elements of its windows.
//!
//! A compositor is bound to the example's `MainWindow`, in a window that renders when it is told to.
//! Up to three clients, each on a thread of its own, open, close, hide and show windows, popups and
//! subsurfaces, draw in random sizes, some of which a low limit on shared memory refuses, ask to be
//! minimized and to fill the screen, and disconnect. The UI gets the pointer and keys, minimizes,
//! activates and closes. Time goes by, and a frame is rendered now and then, so that several changes
//! meet in one. The rules:
//!
//! - nothing panics, and no client is disconnected,
//! - once nobody does anything, the model, the clients and the frames come to rest,
//! - with enough memory for all of them, the windows that have content are those that are shown, each
//!   with those of its subsurfaces that have some,
//! - a click on each of them, once the task bar has brought it up, reaches its client.
//!
//! Without settings a few seeds run, always the same. For a search, set (all are numbers):
//!
//! - `RANDOM_CLIENTS_SECONDS`: how long to run, one seed after the other.
//! - `RANDOM_CLIENTS_SEED`: the first seed.
//! - `RANDOM_CLIENTS_REPLAY`: run only this seed, and print each operation as it begins.
//! - `RANDOM_CLIENTS_REDUCE`: when set, look for a shorter list that still fails.
//! - `RANDOM_CLIENTS_REFUSED_IN_INIT`: when set, do not keep away from a known fault, see
//!   [`refused_in_init`].
//!
//! ```sh
//! RANDOM_CLIENTS_SECONDS=600 RANDOM_CLIENTS_SEED=1000 cargo test -p minimal --test random_clients
//! ```
//!
//! A failure prints the seed and its operations up to the one that failed, or all of them if that was
//! while everything came to rest and was clicked on afterwards. A seed always gives the
//! same operations as long as this file stays the same. The clients and the compositor go by the
//! clock, so what comes of them can differ, and a replay may have to be repeated.

slint::include_modules!();

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
use i_slint_core::accessibility::{AccessibilityAction, AccessibleStringProperty};
use i_slint_core::api::{RenderingNotifier, SetRenderingNotifierError};
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::AccessibleRole;
use i_slint_core::model::{ModelChangeListener, ModelChangeListenerContainer};
use i_slint_core::platform::EventLoopProxy;
use i_slint_core::renderer::{Renderer, RendererSealed};
use i_slint_core::window::WindowInner;
use i_slint_core::{InternalToken, SlintContextWeak};
use slint::platform::{Key, Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{
    ComponentHandle, GraphicsAPI, LogicalPosition, LogicalSize, Model, ModelRc, PhysicalSize, PlatformError,
    RenderingState,
};
use slint_wayland_compositor::ui::WaylandToplevel;
use slint_wayland_compositor::Compositor;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_subcompositor,
    wl_subsurface, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};

/// The seeds that run without settings.
const DEFAULT_SEEDS: std::ops::Range<u64> = 0..16;
/// How many operations a seed has, or a few more.
const STEPS: usize = 50;
const CLIENTS: usize = 3;
/// How many windows a client has at the most.
const SLOTS: usize = 3;
/// The size of the example's window, which ends with the task bar.
const SCREEN: (i32, i32) = (800, 600);
const TASK_BAR: f32 = 44.0;
/// No picture is larger than this in either direction.
const LARGEST: i32 = 1024;
/// How long to wait for what is to happen, which a busy machine does not need.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long nothing may happen for the compositor to be at rest, and before each click at the end.
const REST: Duration = Duration::from_millis(300);
const SHORT_REST: Duration = Duration::from_millis(50);
/// How long a seed may take. Usual are a few seconds.
const LONGEST: Duration = Duration::from_secs(180);
/// A limit on shared memory that refuses nothing here.
const ENOUGH: usize = 1 << 30;

/// Whether to do what is known to panic in Slint 1.19 (`model/repeater.rs`): `init` of
/// `ShellSurfaceItem` and of the example's `Frame` call the compositor, which looks at pictures of
/// minimized windows then that it had held back. If one is refused, the row of its window goes
/// while Slint makes the items of the rows, which ends in `index out of bounds` if the item of another new
/// row was still to be made. Unless this is set, the limit on shared memory is out of
/// force while a new window has no item yet and there is a minimized one (see [`Watch`]).
///
/// This switch, `Watch::keep_away()` and `Fixture::limit_again()` can go once nothing calls the
/// compositor from `init` anymore.
fn refused_in_init() -> bool {
    setting("REFUSED_IN_INIT").is_some()
}

fn setting(name: &str) -> Option<u64> {
    let value = std::env::var(format!("RANDOM_CLIENTS_{name}")).ok()?;
    Some(value.parse().unwrap_or_else(|_| panic!("RANDOM_CLIENTS_{name} is to be a number, not {value:?}")))
}

// What is done.

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    Minimize,
    Maximize(bool),
    Fullscreen(bool),
}

/// What a client does when the compositor asks for a size.
#[derive(Clone, Copy, Debug)]
enum Answer {
    /// Draws in that size.
    Draws,
    /// Only acknowledges it.
    Acknowledges,
    /// Nothing, except for the first time, or it could not draw at all.
    Nothing,
}

/// What a client does with one of its windows. What makes no sense by then is left out.
#[derive(Clone, Copy, Debug)]
enum Do {
    Open {
        size: (i32, i32),
        /// Leaves drawing the title bar to the compositor.
        decorated: bool,
        /// Before there is any content.
        ask: Option<Ask>,
        answer: Answer,
    },
    Close,
    /// Takes the content away, and draws again.
    Hide,
    Show,
    Draw((i32, i32)),
    Ask(Ask),
    Subsurface {
        size: (i32, i32),
        place: (i32, i32),
        below: bool,
        desync: bool,
    },
    /// Draws in a subsurface, and has that applied. Shows one that was hidden. Like the popups, they
    /// are counted from the newest on, and again from there after the last one.
    DrawSubsurface(usize, (i32, i32)),
    /// Takes the content of a subsurface away, which stays one, and has that applied.
    HideSubsurface(usize),
    CloseSubsurface,
    /// Opens a popup, in the one that is open if there is one.
    Popup {
        size: (i32, i32),
        place: (i32, i32),
        grab: bool,
    },
    /// Draws in a popup. One that was hidden is shown again.
    DrawPopup(usize, (i32, i32)),
    /// Takes the content of a popup away, which stays one. If nothing is left of a menu with a grab,
    /// the compositor closes it.
    HidePopup(usize),
    ClosePopup,
}

/// Where the pointer goes.
#[derive(Clone, Copy, Debug)]
enum Place {
    /// In the window of the UI.
    Screen(f32, f32),
    /// On the content of a window, as parts of its size. Less than zero is on the title bar.
    Content(usize, f32, f32),
    /// On the title bar, this far from the right end, where the buttons are.
    Buttons(usize, f32),
}

/// A window of the model is given by its row, counted anew from the first after the last one.
#[derive(Clone, Copy, Debug)]
enum Op {
    /// Connects the client first if it is not there.
    Client(usize, usize, Do),
    Disconnect(usize),
    Limit(usize),
    Point(Place),
    Leave,
    Button(bool),
    Click(Place),
    Key(usize, bool),
    Minimize(usize, bool),
    Maximize(usize, bool),
    Fullscreen(usize, bool),
    Activate(usize),
    /// A click on the entry in the task bar.
    Task(usize),
    AskToClose(usize),
    Frame,
    /// The event loop runs for so many milliseconds, without a frame.
    Time(u64),
    /// Nothing runs for so long, as while a slow frame is presented.
    Stall(u64),
    /// The clients have read and answered all there is.
    CatchUp,
}

const KEYS: [Key; 3] = [Key::Space, Key::Shift, Key::Escape];

/// xorshift64*
struct Random {
    state: u64,
    /// The client and the window the last operation of a client was for.
    last: (usize, usize),
    /// So many operations are to come before the UI does anything and a frame is rendered, which is when
    /// Slint makes the items of new windows: more of them are new then, and more has changed.
    quiet: i32,
}

impl Random {
    fn below(&mut self, end: i32) -> i32 {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        ((self.state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) % end as u64) as i32
    }

    fn one_in(&mut self, count: i32) -> bool {
        self.below(count) == 0
    }

    /// Most are small, and some are refused by most of the limits.
    fn size(&mut self) -> (i32, i32) {
        match self.below(4) {
            0 => (500 + self.below(500), 400 + self.below(500)),
            _ => (40 + self.below(360), 30 + self.below(270)),
        }
    }

    fn ask(&mut self) -> Ask {
        match self.below(6) {
            0..=2 => Ask::Minimize,
            3 => Ask::Maximize(!self.one_in(3)),
            _ => Ask::Fullscreen(!self.one_in(3)),
        }
    }

    fn open(&mut self) -> Do {
        let ask = if self.one_in(4) { Some(self.ask()) } else { None };
        let answer = match self.below(6) {
            0 => Answer::Acknowledges,
            1 => Answer::Nothing,
            _ => Answer::Draws,
        };
        Do::Open { size: self.size(), decorated: !self.one_in(4), ask, answer }
    }

    fn client(&mut self) -> Op {
        let place = (self.below(300) - 60, self.below(240) - 60);
        let doing = match self.below(100) {
            0..=17 => self.open(),
            18..=22 => Do::Close,
            23..=27 => Do::Hide,
            28..=33 => Do::Show,
            34..=55 => Do::Draw(self.size()),
            56..=67 => Do::Ask(self.ask()),
            68..=73 => Do::Subsurface { size: self.size(), place, below: self.one_in(3), desync: self.one_in(2) },
            74..=79 => Do::DrawSubsurface(self.below(3) as usize, self.size()),
            80..=83 => Do::HideSubsurface(self.below(3) as usize),
            84..=85 => Do::CloseSubsurface,
            86..=91 => Do::Popup { size: self.size(), place, grab: !self.one_in(3) },
            92..=94 => Do::DrawPopup(self.below(3) as usize, self.size()),
            95..=97 => Do::HidePopup(self.below(3) as usize),
            _ => Do::ClosePopup,
        };
        // Often for the same window again, as much takes more than one thing done to it.
        if self.one_in(2) {
            self.last = (self.below(CLIENTS as i32) as usize, self.below(SLOTS as i32) as usize);
        }
        Op::Client(self.last.0, self.last.1, doing)
    }

    fn place(&mut self) -> Place {
        let row = self.below(8) as usize;
        match self.below(6) {
            0 => Place::Screen(self.below(SCREEN.0) as f32, self.below(SCREEN.1) as f32),
            1 => Place::Buttons(row, self.below(90) as f32),
            _ => Place::Content(row, self.below(100) as f32 / 100.0, self.below(110) as f32 / 100.0 - 0.1),
        }
    }

    fn limit(&mut self) -> Op {
        Op::Limit([1 << 19, 1 << 20, 2 << 20, 4 << 20, ENOUGH][self.below(5) as usize])
    }

    /// A client goes on drawing in a window that it has minimized, as a video player does, and opens
    /// others or has them opened by other clients meanwhile.
    fn drawing_while_minimized(&mut self) -> Vec<Op> {
        let (client, slot) = (self.below(CLIENTS as i32) as usize, self.below(SLOTS as i32) as usize);
        let mut ops = vec![Op::Client(client, slot, self.open()), Op::CatchUp];
        // Slint makes an item for it first, or none of this is shown before the next frame.
        if self.one_in(2) {
            ops.push(Op::Frame);
        }
        ops.extend([Op::Client(client, slot, Do::Ask(Ask::Minimize)), Op::CatchUp]);
        for _ in 0..2 + self.below(2) {
            ops.extend([Op::Client(client, slot, Do::Draw(self.size())), Op::CatchUp]);
        }
        for _ in 0..1 + self.below(3) {
            let (client, slot) = (self.below(CLIENTS as i32) as usize, self.below(SLOTS as i32) as usize);
            ops.extend([Op::Client(client, slot, self.open()), Op::CatchUp]);
        }
        if self.one_in(3) {
            ops.push(Op::Stall(1100));
        }
        ops.push(Op::Frame);
        ops
    }

    /// A client hides a subsurface or a popup and shows it again, while the window stays. Each can
    /// meet the one before in a frame, or in what the compositor reads at once.
    fn hiding_a_part(&mut self) -> Vec<Op> {
        let (client, slot) = (self.below(CLIENTS as i32) as usize, self.below(SLOTS as i32) as usize);
        let place = (self.below(200) - 40, self.below(160) - 40);
        // Nothing is opened in the place of a window that is there, and nothing drawn in one without content.
        let mut ops = vec![Op::Client(client, slot, self.open()), Op::CatchUp, Op::Client(client, slot, Do::Show)];
        let is_popup = self.one_in(2);
        let part = if is_popup {
            Do::Popup { size: self.size(), place, grab: self.one_in(3) }
        } else {
            Do::Subsurface { size: self.size(), place, below: self.one_in(3), desync: self.one_in(2) }
        };
        ops.extend([Op::CatchUp, Op::Client(client, slot, part), Op::CatchUp]);
        for _ in 0..1 + self.below(2) {
            let (hide, draw) = if is_popup {
                (Do::HidePopup(0), Do::DrawPopup(0, self.size()))
            } else {
                (Do::HideSubsurface(0), Do::DrawSubsurface(0, self.size()))
            };
            for doing in [hide, draw] {
                ops.push(Op::Client(client, slot, doing));
                if !self.one_in(4) {
                    ops.push(Op::CatchUp);
                }
                if self.one_in(2) {
                    ops.push(Op::Frame);
                }
            }
        }
        ops
    }

    fn op(&mut self) -> Op {
        let row = self.below(8) as usize;
        if self.quiet == 0 && self.one_in(12) {
            self.quiet = 5 + self.below(20);
        }
        if self.quiet > 0 {
            self.quiet -= 1;
            return match self.below(20) {
                0..=10 => self.client(),
                11..=17 => Op::CatchUp,
                18 => Op::Minimize(row, true),
                _ => Op::Stall(1100),
            };
        }
        match self.below(100) {
            0..=42 => self.client(),
            43 => Op::Disconnect(self.below(CLIENTS as i32) as usize),
            44..=47 => self.limit(),
            48..=50 => Op::Point(self.place()),
            51 => Op::Leave,
            52..=53 => Op::Button(true),
            54..=55 => Op::Button(false),
            56..=59 => Op::Click(self.place()),
            60..=61 => Op::Key(self.below(KEYS.len() as i32) as usize, self.one_in(2)),
            62..=65 => Op::Minimize(row, !self.one_in(3)),
            66 => Op::Maximize(row, self.one_in(2)),
            67 => Op::Fullscreen(row, self.one_in(2)),
            68..=69 => Op::Activate(row),
            70..=72 => Op::Task(row),
            73 => Op::AskToClose(row),
            74..=82 => Op::Frame,
            83..=90 => Op::Time([0, 5, 20, 120][self.below(4) as usize]),
            91 => Op::Time(1100),
            92 => Op::Stall(30),
            93 => Op::Stall(1100),
            _ => Op::CatchUp,
        }
    }
}

fn operations(seed: u64) -> Vec<Op> {
    // Neighbouring seeds are to have nothing in common, and zero would stay zero.
    let state = seed.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut random = Random { state, last: (0, 0), quiet: 0 };
    // Something to begin with.
    let mut ops = vec![random.limit()];
    ops.extend((0..CLIENTS).map(|client| Op::Client(client, 0, random.open())));
    ops.extend([Op::CatchUp, Op::Frame]);
    while ops.len() < STEPS {
        if random.one_in(40) {
            ops.extend(random.drawing_while_minimized());
        } else if random.one_in(40) {
            ops.extend(random.hiding_a_part());
        } else {
            ops.push(random.op());
        }
    }
    ops
}

// The clients.

/// What a client tells the test.
#[derive(Default)]
struct Told {
    /// How many commands are carried out and sent, and how many of them had their answer.
    done: u64,
    synced: u64,
    /// How often it was told anything.
    heard: u64,
    /// The titles of the windows with content, and how many of their subsurfaces have some.
    drawn: BTreeMap<String, usize>,
    /// The titles of the windows in which a button went down.
    pressed: Vec<String>,
    /// Why the connection ended.
    ended: Option<String>,
}

enum Command {
    Do(usize, Do),
    /// Closes the popups of all windows.
    ClosePopups,
    Sync,
    Disconnect,
}

/// A client as the test has it.
struct Handle {
    told: Arc<Mutex<Told>>,
    commands: Sender<Command>,
    /// Wakes the client, which waits for its connection as well.
    wake: UnixStream,
    sent: u64,
}

impl Handle {
    fn told(&self) -> MutexGuard<'_, Told> {
        self.told.lock().unwrap()
    }

    /// Returns when the requests are on their way.
    fn send(&mut self, command: Command) -> Result<(), String> {
        self.sent += 1;
        let gone = self.commands.send(command).is_err() || std::io::Write::write_all(&mut self.wake, &[0]).is_err();
        let deadline = Instant::now() + PATIENCE;
        while !gone && self.told().done < self.sent && self.told().ended.is_none() {
            if Instant::now() > deadline {
                return Err("rest: a client does not carry out its commands".into());
            }
            std::thread::sleep(Duration::from_micros(50));
        }
        Ok(())
    }
}

struct Popup {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    popup: xdg_popup::XdgPopup,
    size: (i32, i32),
    grabs: bool,
    content: Content,
    /// It was hidden, and is asked to be shown again.
    returns: bool,
}

/// What a popup shows. Like when it is new, one that was hidden has to ask for a configure, with a
/// commit, and may have content again after it.
#[derive(PartialEq)]
enum Content {
    /// It was hidden.
    None,
    /// It comes with the next configure.
    Asked,
    Drawn,
}

struct Subsurface {
    surface: wl_surface::WlSurface,
    role: wl_subsurface::WlSubsurface,
    has_content: bool,
}

/// How often subsurfaces and popups were hidden, and shown again after that.
static SUBSURFACES_HIDDEN: AtomicU64 = AtomicU64::new(0);
static SUBSURFACES_SHOWN_AGAIN: AtomicU64 = AtomicU64::new(0);
static POPUPS_HIDDEN: AtomicU64 = AtomicU64::new(0);
static POPUPS_SHOWN_AGAIN: AtomicU64 = AtomicU64::new(0);

/// The one that is meant by a number counted from the newest on.
fn from_newest<T>(all: &mut [T], which: usize) -> Option<&mut T> {
    let which = which % all.len().max(1);
    all.iter_mut().rev().nth(which)
}

struct Window {
    title: String,
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
    decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    answer: Answer,
    size: (i32, i32),
    /// What the configure that is being told asks for.
    asked: (i32, i32),
    /// It has been configured and may have content.
    configured: bool,
    /// Its content was taken away, and configures from before that may still arrive, which are not
    /// for the content to come.
    leaving: bool,
    /// Its content is to come back once they have.
    returns: bool,
    subsurfaces: Vec<Subsurface>,
    popups: Vec<Popup>,
}

/// Each has a number, which is never used again.
type Number = usize;

/// The end of a roundtrip, of the test or of a window that was hidden.
enum Roundtrip {
    Test,
    Hidden(Number),
}

struct Client {
    number: usize,
    told: Arc<Mutex<Told>>,
    connection: Connection,
    qh: QueueHandle<Self>,
    compositor: Option<wl_compositor::WlCompositor>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    decorations: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    /// All pictures are the same memory.
    pool: Option<wl_shm_pool::WlShmPool>,
    windows: BTreeMap<Number, Window>,
    /// The windows by the number the operations have for them.
    slots: [Option<Number>; SLOTS],
    next: Number,
    /// The surface with the pointer, and the last press.
    pointer_on: Option<wl_surface::WlSurface>,
    serial: u32,
}

impl Client {
    fn start(number: usize, compositor: &Compositor) -> Handle {
        let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(compositor.socket_name());
        let connection = Connection::from_socket(UnixStream::connect(path).unwrap()).unwrap();
        let told = Arc::new(Mutex::new(Told::default()));
        let (commands, receiver) = channel();
        let (wake, woken) = UnixStream::pair().unwrap();
        woken.set_nonblocking(true).unwrap();
        let (client_told, ended_told) = (told.clone(), told.clone());
        std::thread::spawn(move || {
            let mut queue = connection.new_event_queue::<Self>();
            let mut client = Self {
                number,
                told: client_told,
                connection: connection.clone(),
                qh: queue.handle(),
                compositor: None,
                subcompositor: None,
                shm: None,
                wm_base: None,
                decorations: None,
                seat: None,
                pool: None,
                windows: BTreeMap::new(),
                slots: [None; SLOTS],
                next: 0,
                pointer_on: None,
                serial: 0,
            };
            let result = client.run(&connection, &mut queue, &receiver, &woken);
            let why = connection.protocol_error().map(|error| error.to_string());
            let mut told = ended_told.lock().unwrap();
            told.drawn.clear();
            told.ended = Some(why.or(result.err()).unwrap_or_else(|| "as it was told to".into()));
        });
        Handle { told, commands, wake, sent: 0 }
    }

    /// Returns when the client is to disconnect, which it does without a word.
    fn run(
        &mut self,
        connection: &Connection,
        queue: &mut EventQueue<Self>,
        commands: &Receiver<Command>,
        mut woken: &UnixStream,
    ) -> Result<(), String> {
        connection.display().get_registry(&self.qh, ());
        queue.roundtrip(self).map_err(|error| error.to_string())?;
        let memory = (LARGEST * LARGEST * 4) as usize;
        // SAFETY: the name is a C string, and nobody else has the new descriptor.
        let file = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"pictures".as_ptr(), libc::MFD_CLOEXEC)) };
        std::fs::File::from(file.try_clone().unwrap()).set_len(memory as u64).unwrap();
        self.pool = Some(self.shm.as_ref().expect("wl_shm").create_pool(file.as_fd(), memory as i32, &self.qh, ()));
        self.seat.as_ref().expect("wl_seat").get_pointer(&self.qh, ());
        loop {
            queue.dispatch_pending(self).map_err(|error| error.to_string())?;
            let mut carried_out = 0;
            while let Ok(command) = commands.try_recv() {
                carried_out += 1;
                match command {
                    Command::Do(slot, doing) => self.carry_out(slot, doing),
                    Command::ClosePopups => self.windows.values_mut().for_each(|window| window.close_popups(0)),
                    Command::Sync => drop(connection.display().sync(&self.qh, Roundtrip::Test)),
                    Command::Disconnect => return Ok(()),
                }
            }
            let is_full = match queue.flush() {
                Ok(()) => false,
                Err(wayland_client::backend::WaylandError::Io(error))
                    if error.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    true
                }
                Err(error) => return Err(error.to_string()),
            };
            self.told.lock().unwrap().done += carried_out;
            // Without one there are events to be dispatched already.
            let Some(reading) = queue.prepare_read() else { continue };
            let events = if is_full { libc::POLLIN | libc::POLLOUT } else { libc::POLLIN };
            let connection_fd = reading.connection_fd().as_raw_fd();
            let mut fds = [(connection_fd, events), (woken.as_raw_fd(), libc::POLLIN)]
                .map(|(fd, events)| libc::pollfd { fd, events, revents: 0 });
            // SAFETY: there are as many as said, and the descriptors are open.
            unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
            let _ = std::io::Read::read(&mut woken, &mut [0; 64]);
            if fds[0].revents & !libc::POLLOUT != 0 {
                match reading.read() {
                    Err(wayland_client::backend::WaylandError::Io(error))
                        if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error.to_string()),
                    Ok(_) => {}
                }
            }
        }
    }

    fn surface(&self) -> wl_surface::WlSurface {
        self.compositor.as_ref().expect("wl_compositor").create_surface(&self.qh, ())
    }

    /// Gives a surface a picture of this size. It is there with the next commit.
    fn paint(&self, surface: &wl_surface::WlSurface, (width, height): (i32, i32)) {
        let (width, height) = (width.clamp(1, LARGEST), height.clamp(1, LARGEST));
        let pool = self.pool.as_ref().expect("memory");
        let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Xrgb8888, &self.qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
    }

    /// Draws a window, if it may have content by now.
    fn draw(&self, number: Number) {
        let window = &self.windows[&number];
        if window.configured {
            self.paint(&window.surface, window.size);
            window.surface.commit();
            self.tell_drawn(window);
        }
    }

    fn tell_drawn(&self, window: &Window) {
        let subsurfaces = window.subsurfaces.iter().filter(|subsurface| subsurface.has_content).count();
        self.told.lock().unwrap().drawn.insert(window.title.clone(), subsurfaces);
    }

    fn carry_out(&mut self, slot: usize, doing: Do) {
        if let Do::Open { size, decorated, ask, answer } = doing {
            if self.slots[slot].is_none() {
                self.open(slot, size, decorated, ask, answer);
            }
            return;
        }
        let Some(number) = self.slots[slot] else { return };
        let (surface, subsurface) = (self.surface(), self.subcompositor.clone().expect("wl_subcompositor"));
        let qh = self.qh.clone();
        let mut others = self.windows.iter().filter(|(other, _)| **other != number);
        let another_grabs = others.any(|(_, window)| window.popups.iter().any(|popup| popup.grabs));
        let window = self.windows.get_mut(&number).expect("a window");
        match doing {
            Do::Open { .. } => unreachable!("see above"),
            Do::Close => self.close(number),
            Do::Hide if window.configured => {
                window.close_popups(0);
                window.surface.attach(None, 0, 0);
                window.surface.commit();
                (window.configured, window.leaving) = (false, true);
                self.told.lock().unwrap().drawn.remove(&window.title);
                // Answered after all that was sent before the content went.
                self.connection.display().sync(&qh, Roundtrip::Hidden(number));
            }
            Do::Show if window.leaving => window.returns = true,
            // Without content this asks for the configure that allows some.
            Do::Show if !window.configured => window.surface.commit(),
            Do::Draw(size) => {
                window.size = size;
                self.draw(number);
            }
            Do::Ask(ask) => window.ask(ask),
            Do::Subsurface { size, place, below, desync } => {
                let role = subsurface.get_subsurface(&surface, &window.surface, &qh, ());
                role.set_position(place.0, place.1);
                if below {
                    role.place_below(&window.surface);
                }
                if desync {
                    role.set_desync();
                }
                window.subsurfaces.push(Subsurface { surface: surface.clone(), role, has_content: true });
                self.paint(&surface, size);
                surface.commit();
                self.apply(number);
                return;
            }
            Do::DrawSubsurface(which, size) => {
                if let Some(subsurface) = from_newest(&mut window.subsurfaces, which) {
                    if !std::mem::replace(&mut subsurface.has_content, true) {
                        SUBSURFACES_SHOWN_AGAIN.fetch_add(1, SeqCst);
                    }
                    let surface = subsurface.surface.clone();
                    self.paint(&surface, size);
                    surface.commit();
                    self.apply(number);
                }
            }
            Do::HideSubsurface(which) => {
                if let Some(subsurface) = from_newest(&mut window.subsurfaces, which).filter(|one| one.has_content) {
                    subsurface.has_content = false;
                    subsurface.surface.attach(None, 0, 0);
                    subsurface.surface.commit();
                    SUBSURFACES_HIDDEN.fetch_add(1, SeqCst);
                    self.apply(number);
                }
            }
            Do::CloseSubsurface => {
                if let Some(Subsurface { surface, role, .. }) = window.subsurfaces.pop() {
                    role.destroy();
                    surface.destroy();
                    self.apply(number);
                }
            }
            Do::Popup { size, place, grab } if window.configured => {
                let wm_base = self.wm_base.as_ref().expect("xdg_wm_base");
                let positioner = wm_base.create_positioner(&qh, ());
                positioner.set_size(size.0, size.1);
                positioner.set_anchor_rect(place.0, place.1, 1, 1);
                positioner.set_constraint_adjustment(xdg_positioner::ConstraintAdjustment::all());
                let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, number);
                let parent = window.popups.last();
                let role = xdg_surface.get_popup(
                    Some(parent.map_or(&window.xdg_surface, |popup| &popup.xdg_surface)),
                    &positioner,
                    &qh,
                    number,
                );
                positioner.destroy();
                // The parent of one with a grab has to be the topmost of those, of all windows of the client:
                // smithay ends a client that opens a menu in one window before that of another is closed.
                let may_grab = !another_grabs && parent.is_none_or(|parent| parent.grabs);
                let grabs = grab && self.serial != 0 && may_grab;
                if grabs {
                    role.grab(self.seat.as_ref().expect("wl_seat"), self.serial);
                }
                surface.commit();
                let content = Content::Asked;
                window.popups.push(Popup { surface, xdg_surface, popup: role, size, grabs, content, returns: false });
                return;
            }
            Do::DrawPopup(which, size) => {
                if let Some(popup) = from_newest(&mut window.popups, which) {
                    popup.size = size;
                    match popup.content {
                        Content::None => {
                            popup.content = Content::Asked;
                            popup.surface.commit();
                            popup.returns = true;
                        }
                        // In this size then.
                        Content::Asked => {}
                        Content::Drawn => {
                            let surface = popup.surface.clone();
                            self.paint(&surface, size);
                            surface.commit();
                        }
                    }
                }
            }
            Do::HidePopup(which) => {
                let popup = from_newest(&mut window.popups, which);
                if let Some(popup) = popup.filter(|popup| popup.content == Content::Drawn) {
                    popup.content = Content::None;
                    popup.surface.attach(None, 0, 0);
                    popup.surface.commit();
                    POPUPS_HIDDEN.fetch_add(1, SeqCst);
                }
            }
            Do::ClosePopup => window.close_popups(window.popups.len().saturating_sub(1)),
            Do::Hide | Do::Show | Do::Popup { .. } => {}
        }
        // It was not needed.
        surface.destroy();
    }

    /// Commits a window for the sake of its subsurfaces.
    fn apply(&self, number: Number) {
        let window = &self.windows[&number];
        // Without content it would ask to be configured.
        if window.configured {
            window.surface.commit();
            self.tell_drawn(window);
        }
    }

    fn open(&mut self, slot: usize, size: (i32, i32), decorated: bool, ask: Option<Ask>, answer: Answer) {
        let number = self.next;
        self.next += 1;
        let title = format!("client {} window {number}", self.number);
        let surface = self.surface();
        let wm_base = self.wm_base.as_ref().expect("xdg_wm_base");
        let xdg_surface = wm_base.get_xdg_surface(&surface, &self.qh, number);
        let toplevel = xdg_surface.get_toplevel(&self.qh, number);
        toplevel.set_title(title.clone());
        let decorations = self.decorations.as_ref().filter(|_| decorated);
        let decoration = decorations.map(|manager| manager.get_toplevel_decoration(&toplevel, &self.qh, ()));
        let window = Window {
            title,
            surface,
            xdg_surface,
            toplevel,
            decoration,
            answer,
            size,
            asked: (0, 0),
            configured: false,
            leaving: false,
            returns: false,
            subsurfaces: Vec::new(),
            popups: Vec::new(),
        };
        if let Some(ask) = ask {
            window.ask(ask);
        }
        window.surface.commit();
        self.windows.insert(number, window);
        self.slots[slot] = Some(number);
    }

    fn close(&mut self, number: Number) {
        let Some(mut window) = self.windows.remove(&number) else { return };
        window.close_popups(0);
        for Subsurface { surface, role, .. } in window.subsurfaces {
            role.destroy();
            surface.destroy();
        }
        if let Some(decoration) = window.decoration {
            decoration.destroy();
        }
        window.toplevel.destroy();
        window.xdg_surface.destroy();
        window.surface.destroy();
        self.told.lock().unwrap().drawn.remove(&window.title);
        for slot in self.slots.iter_mut().filter(|slot| **slot == Some(number)) {
            *slot = None;
        }
    }

    /// The title of the window a surface is in.
    fn title_of(&self, surface: &wl_surface::WlSurface) -> Option<String> {
        let is_in = |window: &&Window| {
            window.surface == *surface
                || window.subsurfaces.iter().any(|subsurface| subsurface.surface == *surface)
                || window.popups.iter().any(|popup| popup.surface == *surface)
        };
        self.windows.values().find(is_in).map(|window| window.title.clone())
    }

    fn hears(&self) {
        self.told.lock().unwrap().heard += 1;
    }
}

impl Window {
    fn ask(&self, ask: Ask) {
        match ask {
            Ask::Minimize => self.toplevel.set_minimized(),
            Ask::Maximize(true) => self.toplevel.set_maximized(),
            Ask::Maximize(false) => self.toplevel.unset_maximized(),
            Ask::Fullscreen(true) => self.toplevel.set_fullscreen(None),
            Ask::Fullscreen(false) => self.toplevel.unset_fullscreen(),
        }
    }

    /// Closes all but the first `left`, the topmost one first, as the protocol wants it.
    fn close_popups(&mut self, left: usize) {
        while self.popups.len() > left {
            let popup = self.popups.pop().expect("a popup");
            popup.popup.destroy();
            popup.xdg_surface.destroy();
            popup.surface.destroy();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        client: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global { name, interface, .. } = event else { return };
        match interface.as_str() {
            "wl_compositor" => client.compositor = Some(registry.bind(name, 4, qh, ())),
            "wl_subcompositor" => client.subcompositor = Some(registry.bind(name, 1, qh, ())),
            "wl_shm" => client.shm = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => client.wm_base = Some(registry.bind(name, 1, qh, ())),
            "zxdg_decoration_manager_v1" => client.decorations = Some(registry.bind(name, 1, qh, ())),
            "wl_seat" => client.seat = Some(registry.bind(name, 5, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, Roundtrip> for Client {
    fn event(
        client: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        roundtrip: &Roundtrip,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match roundtrip {
            Roundtrip::Test => client.told.lock().unwrap().synced += 1,
            Roundtrip::Hidden(number) => {
                let Some(window) = client.windows.get_mut(number) else { return };
                window.leaving = false;
                if std::mem::take(&mut window.returns) {
                    window.surface.commit();
                }
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, Number> for Client {
    fn event(
        client: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        number: &Number,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        client.hears();
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } => {
                if let Some(window) = client.windows.get_mut(number) {
                    window.asked = (width, height);
                }
            }
            xdg_toplevel::Event::Close => client.close(*number),
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, Number> for Client {
    fn event(
        client: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        number: &Number,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let xdg_surface::Event::Configure { serial } = event else { return };
        client.hears();
        let Some(window) = client.windows.get_mut(number) else { return };
        if window.xdg_surface != *xdg_surface {
            if let Some(popup) = window.popups.iter_mut().find(|popup| popup.xdg_surface == *xdg_surface) {
                xdg_surface.ack_configure(serial);
                if popup.content != Content::Asked {
                    return;
                }
                popup.content = Content::Drawn;
                if std::mem::take(&mut popup.returns) {
                    POPUPS_SHOWN_AGAIN.fetch_add(1, SeqCst);
                }
                let (surface, size) = (popup.surface.clone(), popup.size);
                client.paint(&surface, size);
                surface.commit();
            }
            return;
        }
        let is_first = !window.configured;
        if window.leaving || (!is_first && matches!(window.answer, Answer::Nothing)) {
            return;
        }
        xdg_surface.ack_configure(serial);
        window.configured = true;
        if matches!(window.answer, Answer::Draws) && window.asked.0 > 0 && window.asked.1 > 0 {
            window.size = window.asked;
        }
        if is_first || matches!(window.answer, Answer::Draws) {
            client.draw(*number);
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, Number> for Client {
    fn event(
        client: &mut Self,
        popup: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        number: &Number,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        client.hears();
        let (xdg_popup::Event::PopupDone, Some(window)) = (event, client.windows.get_mut(number)) else { return };
        // Those it has opened go with it.
        if let Some(index) = window.popups.iter().position(|open| open.popup == *popup) {
            window.close_popups(index);
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(
        client: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        client.hears();
        match event {
            wl_pointer::Event::Enter { surface, .. } => client.pointer_on = Some(surface),
            wl_pointer::Event::Leave { .. } => client.pointer_on = None,
            wl_pointer::Event::Button { serial, state: WEnum::Value(wl_pointer::ButtonState::Pressed), .. } => {
                client.serial = serial;
                if let Some(title) = client.pointer_on.as_ref().and_then(|surface| client.title_of(surface)) {
                    client.told.lock().unwrap().pressed.push(title);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for Client {
    fn event(
        _: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // It was released, and each is used once.
        buffer.destroy();
    }
}

delegate_noop!(Client: wl_compositor::WlCompositor);
delegate_noop!(Client: wl_subcompositor::WlSubcompositor);
delegate_noop!(Client: wl_subsurface::WlSubsurface);
delegate_noop!(Client: wl_shm_pool::WlShmPool);
delegate_noop!(Client: xdg_positioner::XdgPositioner);
delegate_noop!(Client: zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(Client: ignore zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_seat::WlSeat);
delegate_noop!(Client: ignore wl_surface::WlSurface);

// The window of the UI.

thread_local! {
    static MADE: RefCell<Option<Rc<RenderingWindow>>> = const { RefCell::new(None) };
}

/// Slint's testing backend, with windows that take a rendering notifier and render when they are told
/// to, as in `resize_frames/`.
struct Backend(TestingBackend);

impl Platform for Backend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = Rc::new_cyclic(|weak: &Weak<RenderingWindow>| RenderingWindow {
            window: slint::Window::new(weak.clone()),
            this: weak.clone(),
            notifier: RefCell::new(None),
            wanted: Cell::new(false),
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

struct RenderingWindow {
    window: slint::Window,
    this: Weak<Self>,
    notifier: RefCell<Option<Box<dyn RenderingNotifier>>>,
    /// A frame was asked for since the last one.
    wanted: Cell<bool>,
}

impl RenderingWindow {
    /// Renders a frame, which draws nothing.
    fn render(&self) {
        self.wanted.set(false);
        let notify = |state| {
            let api = GraphicsAPI::NativeOpenGL { get_proc_address: &|_| std::ptr::null() };
            self.notifier.borrow_mut().as_mut().expect("a bound compositor").notify(state, &api);
        };
        WindowInner::from_pub(&self.window).draw_contents(|_, _| {
            notify(RenderingState::BeforeRendering);
            notify(RenderingState::AfterRendering);
        });
    }
}

impl WindowAdapter for RenderingWindow {
    fn window(&self) -> &slint::Window {
        &self.window
    }

    fn size(&self) -> PhysicalSize {
        PhysicalSize::new(SCREEN.0 as u32, SCREEN.1 as u32)
    }

    fn request_redraw(&self) {
        self.wanted.set(true);
    }

    fn renderer(&self) -> &dyn Renderer {
        self
    }
}

impl RendererSealed for RenderingWindow {
    fn set_rendering_notifier(&self, notifier: Box<dyn RenderingNotifier>) -> Result<(), SetRenderingNotifierError> {
        self.notifier.replace(Some(notifier));
        Ok(())
    }

    fn set_window_adapter(&self, _: &Rc<dyn WindowAdapter>) {}

    fn window_adapter(&self) -> Option<Rc<dyn WindowAdapter>> {
        self.this.upgrade().map(|window| window as _)
    }

    fn supports_transformations(&self) -> bool {
        true
    }
}

/// Counts the changes of the model, and keeps away from the fault of [`refused_in_init`].
struct Watch {
    changes: Cell<u64>,
    toplevels: ModelRc<WaylandToplevel>,
    compositor: Compositor,
    /// A row was added whose item may not be made yet.
    is_new: Cell<bool>,
    /// The limit on shared memory is out of force.
    unlimited: Cell<bool>,
}

impl Watch {
    fn keep_away(&self) {
        let is_known_fault = self.is_new.get() && self.toplevels.iter().any(|toplevel| toplevel.minimized);
        if is_known_fault && !refused_in_init() && !self.unlimited.replace(true) {
            self.compositor.set_shm_memory_limit(ENOUGH);
        }
    }

    fn changed(&self) {
        self.changes.set(self.changes.get() + 1);
        self.keep_away();
    }
}

impl ModelChangeListener for Watch {
    fn row_changed(self: Pin<&Self>, _: usize) {
        self.changed();
    }

    fn row_added(self: Pin<&Self>, _: usize, _: usize) {
        self.is_new.set(true);
        self.changed();
    }

    fn row_removed(self: Pin<&Self>, _: usize, _: usize) {
        self.changed();
    }

    fn reset(self: Pin<&Self>) {
        self.changed();
    }
}

// The test.

/// What the seeds have looked at, to tell whether a search is worth anything.
#[derive(Default, Debug)]
struct Seen {
    /// Rows that were there at the end, those a click was tried on, and those out of reach for one.
    rows: u64,
    clicked: u64,
    out_of_reach: u64,
    /// How often the limit on shared memory was taken out of force.
    kept_away: u64,
    /// Changes of the model.
    changes: u64,
    /// The frames among the operations, and those of them that had new windows to make items for.
    frames: u64,
    frames_with_new: u64,
}

thread_local! {
    static SEEN: RefCell<Seen> = RefCell::default();
}

fn see(what: impl FnOnce(&mut Seen)) {
    SEEN.with_borrow_mut(what);
}

fn run_event_loop_for(duration: Duration) {
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, duration, || slint::quit_event_loop().unwrap());
    slint::run_event_loop_until_quit().unwrap();
}

struct Fixture {
    clients: [Option<Handle>; CLIENTS],
    window: Rc<RenderingWindow>,
    watch: Pin<Box<ModelChangeListenerContainer<Watch>>>,
    limit: usize,
    /// Where the pointer is, and the keys and buttons that are down.
    pointer: LogicalPosition,
    is_down: bool,
    keys: BTreeSet<usize>,
    /// The last, as it has the callbacks that the others refer to.
    ui: MainWindow,
    compositor: Compositor,
}

impl Fixture {
    fn new() -> Self {
        let compositor = Compositor::new().unwrap();
        let ui = MainWindow::new().unwrap();
        let window = MADE.take().expect("a window that renders");
        compositor.bind(&ui);
        // A click on a button of the task bar is not to start a program of this machine.
        ui.global::<WaylandCompositor>().on_launch_program(|_, _| {});
        ui.show().unwrap();
        let size = LogicalSize::new(SCREEN.0 as f32, SCREEN.1 as f32);
        ui.window().dispatch_event(WindowEvent::Resized { size });
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
        let watch = Box::pin(ModelChangeListenerContainer::new(Watch {
            changes: Cell::new(0),
            toplevels: toplevels.clone(),
            compositor: compositor.clone(),
            is_new: Cell::new(false),
            unlimited: Cell::new(false),
        }));
        toplevels.model_tracker().attach_peer(watch.as_ref().model_peer());
        let fixture = Self {
            clients: Default::default(),
            window,
            watch,
            limit: ENOUGH,
            pointer: LogicalPosition::default(),
            is_down: false,
            keys: BTreeSet::new(),
            ui,
            compositor,
        };
        // What follows rendering does so from now on.
        fixture.window.render();
        fixture
    }

    fn global(&self) -> WaylandCompositor<'_> {
        self.ui.global::<WaylandCompositor>()
    }

    fn rows(&self) -> Vec<WaylandToplevel> {
        self.global().get_toplevels().iter().collect()
    }

    fn row(&self, row: usize) -> Option<WaylandToplevel> {
        let rows = self.rows();
        rows.get(row % rows.len().max(1)).cloned()
    }

    /// What is shown with this role and label.
    fn item(&self, role: AccessibleRole, label: &str) -> Option<ItemRc> {
        fn find(item: ItemRc, role: AccessibleRole, label: &str) -> Option<ItemRc> {
            if item.accessible_role() == role
                && item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
            {
                return Some(item);
            }
            std::iter::successors(item.first_child(), ItemRc::next_sibling).find_map(|child| find(child, role, label))
        }
        find(ItemRc::new_root(WindowInner::from_pub(self.ui.window()).component()), role, label)
    }

    /// Left, top, width and height of the content of a toplevel in the window.
    fn content(&self, title: &str) -> Option<(f32, f32, f32, f32)> {
        let item = self.item(AccessibleRole::Groupbox, title)?;
        let geometry = item.geometry();
        let origin = item.map_to_window(geometry.origin);
        Some((origin.x, origin.y, geometry.width(), geometry.height()))
    }

    /// Has the limit on shared memory count again once every window has its item.
    fn limit_again(&self) {
        let watch = self.watch.as_ref().get();
        if watch.is_new.get() && self.rows().iter().all(|row| self.item(AccessibleRole::Groupbox, &row.title).is_some())
        {
            watch.is_new.set(false);
            if watch.unlimited.replace(false) {
                see(|seen| seen.kept_away += 1);
                self.compositor.set_shm_memory_limit(self.limit);
            }
        }
    }

    fn send(&self, event: WindowEvent) {
        self.ui.window().dispatch_event(event);
    }

    fn point(&mut self, place: Place) -> bool {
        let of = |row| self.row(row).and_then(|toplevel| self.content(&toplevel.title));
        let position = match place {
            Place::Screen(x, y) => Some((x, y)),
            Place::Content(row, x, y) => of(row).map(|(left, top, width, height)| (left + x * width, top + y * height)),
            Place::Buttons(row, x) => of(row).map(|(left, top, width, _)| (left + width - x, top - 14.0)),
        };
        let Some((x, y)) = position else { return false };
        self.pointer = LogicalPosition::new(x, y);
        self.send(WindowEvent::PointerMoved { position: self.pointer });
        true
    }

    fn button(&mut self, down: bool) {
        if std::mem::replace(&mut self.is_down, down) != down {
            let (position, button) = (self.pointer, PointerEventButton::Left);
            self.send(if down {
                WindowEvent::PointerPressed { position, button }
            } else {
                WindowEvent::PointerReleased { position, button }
            });
        }
    }

    fn key(&mut self, key: usize, down: bool) {
        if down {
            self.keys.insert(key);
            self.send(WindowEvent::KeyPressed { text: KEYS[key].into() });
        } else if self.keys.remove(&key) {
            self.send(WindowEvent::KeyReleased { text: KEYS[key].into() });
        }
    }

    /// Clicks on the entry of a toplevel in the task bar, if it has one yet.
    fn click_task(&self, title: &str) -> bool {
        let entry = self.item(AccessibleRole::Button, title);
        entry.map(|entry| entry.accessible_action(&AccessibilityAction::Default)).is_some()
    }

    /// Has a client carry out something. One that is gone is connected first for a window to open.
    fn client(&mut self, number: usize, command: Command) -> Result<(), String> {
        if self.clients[number].is_none() && matches!(command, Command::Do(_, Do::Open { .. })) {
            // So that no title is used again.
            static CONNECTED: AtomicU64 = AtomicU64::new(0);
            let client = CONNECTED.fetch_add(1, SeqCst) as usize;
            self.clients[number] = Some(Client::start(client, &self.compositor));
            self.catch_up()?;
        }
        self.clients[number].as_mut().map_or(Ok(()), |client| client.send(command))
    }

    /// Runs the event loop until the clients have read and answered what there was.
    fn catch_up(&mut self) -> Result<(), String> {
        // What they answer first can lead to more.
        for _ in 0..2 {
            let mut waiting = Vec::new();
            for client in self.clients.iter_mut().flatten() {
                let synced = client.told().synced;
                client.sent += 1;
                let _ = client.commands.send(Command::Sync);
                let _ = std::io::Write::write_all(&mut client.wake, &[0]);
                waiting.push((client.told.clone(), synced));
            }
            let is_waiting = |(told, synced): &(Arc<Mutex<Told>>, u64)| {
                let told = told.lock().unwrap();
                told.synced <= *synced && told.ended.is_none()
            };
            let deadline = Instant::now() + PATIENCE;
            while waiting.iter().any(is_waiting) {
                if Instant::now() > deadline {
                    return Err("rest: a client gets no answer".into());
                }
                run_event_loop_for(Duration::from_millis(1));
            }
        }
        Ok(())
    }

    fn perform(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::Client(client, slot, doing) => self.client(client, Command::Do(slot, doing))?,
            Op::Disconnect(client) => {
                if let Some(mut client) = self.clients[client].take() {
                    client.send(Command::Disconnect)?;
                }
            }
            Op::Limit(limit) => {
                self.limit = limit;
                if !self.watch.as_ref().get().unlimited.get() {
                    self.compositor.set_shm_memory_limit(limit);
                }
            }
            Op::Point(place) => {
                self.point(place);
            }
            Op::Leave => self.send(WindowEvent::PointerExited),
            Op::Button(down) => self.button(down),
            Op::Click(place) => {
                self.button(false);
                if self.point(place) {
                    self.button(true);
                    self.button(false);
                }
            }
            Op::Key(key, down) => self.key(key, down),
            Op::Frame => {
                let without = |row: &&WaylandToplevel| self.item(AccessibleRole::Groupbox, &row.title).is_none();
                let new = self.rows().iter().filter(without).count();
                see(|seen| {
                    seen.frames += 1;
                    seen.frames_with_new += u64::from(new > 0);
                });
                self.window.render();
            }
            Op::Time(milliseconds) => run_event_loop_for(Duration::from_millis(milliseconds)),
            Op::Stall(milliseconds) => std::thread::sleep(Duration::from_millis(milliseconds)),
            Op::CatchUp => self.catch_up()?,
            Op::Minimize(row, _)
            | Op::Maximize(row, _)
            | Op::Fullscreen(row, _)
            | Op::Activate(row)
            | Op::Task(row)
            | Op::AskToClose(row) => {
                let Some(WaylandToplevel { id, title, .. }) = self.row(row) else { return Ok(()) };
                let global = self.global();
                match op {
                    Op::Minimize(_, minimized) => global.invoke_set_minimized(id, minimized),
                    Op::Maximize(_, maximized) => global.invoke_set_maximized(id, maximized),
                    Op::Fullscreen(_, fullscreen) => global.invoke_set_fullscreen(id, fullscreen),
                    Op::Activate(_) => global.invoke_activate(id),
                    Op::Task(_) => drop(self.click_task(&title)),
                    _ => global.invoke_close(id),
                }
            }
        }
        self.limit_again();
        self.check_clients()
    }

    fn check_clients(&self) -> Result<(), String> {
        let ended = self.clients.iter().flatten().find_map(|client| client.told().ended.clone());
        ended.map_or(Ok(()), |why| Err(format!("disconnected: {why}")))
    }

    fn changes(&self) -> (u64, u64) {
        let heard = self.clients.iter().flatten().map(|client| client.told().heard).sum();
        (self.watch.as_ref().get().changes.get(), heard)
    }

    /// Renders what is asked for until nothing changes anymore.
    fn come_to_rest(&mut self, rest: Duration) -> Result<(), String> {
        let began = Instant::now();
        self.window.render();
        let mut rendered = self.watch.as_ref().get().changes.get();
        self.catch_up()?;
        let (mut last, mut since) = (self.changes(), Instant::now());
        let (first, mut frames) = (last, 0);
        while since.elapsed() < rest {
            run_event_loop_for(Duration::from_millis(10));
            // Slint asks for a frame when the model changes what the last one has drawn, which nothing
            // is here. For what changes while one is rendered, the compositor has to ask.
            let is_wanted = self.window.wanted.get() || self.watch.as_ref().get().changes.get() != rendered;
            if is_wanted {
                self.window.render();
                frames += 1;
                rendered = self.watch.as_ref().get().changes.get();
            }
            self.limit_again();
            let changes = self.changes();
            if is_wanted || changes != last {
                (last, since) = (changes, Instant::now());
            }
            if began.elapsed() > PATIENCE {
                let (model, heard) = (last.0 - first.0, last.1 - first.1);
                return Err(format!(
                    "rest: after {PATIENCE:?} there were {model} changes of the model, {heard} events and {frames} frames"
                ));
            }
        }
        self.check_clients()
    }

    /// Lets go of everything, and looks at what is left.
    fn finish(&mut self) -> Result<(), String> {
        self.button(false);
        for key in 0..KEYS.len() {
            self.key(key, false);
        }
        self.send(WindowEvent::PointerExited);
        for client in 0..CLIENTS {
            self.client(client, Command::ClosePopups)?;
        }
        self.limit = ENOUGH;
        self.compositor.set_shm_memory_limit(ENOUGH);
        self.come_to_rest(REST)?;

        let drawn: BTreeMap<String, usize> =
            self.clients.iter().flatten().flat_map(|client| client.told().drawn.clone()).collect();
        // The window itself is a view, too, and the popups are closed.
        let views = |toplevel: &WaylandToplevel| toplevel.views.row_count().saturating_sub(1);
        let shown: BTreeMap<String, usize> =
            self.rows().iter().map(|toplevel| (toplevel.title.to_string(), views(toplevel))).collect();
        if drawn != shown {
            return Err(format!("windows: with so many subsurfaces {drawn:?} have content, and {shown:?} are shown"));
        }
        see(|seen| seen.rows += shown.len() as u64);
        shown.keys().try_for_each(|title| self.click_reaches(title))?;
        // Also after the clicks.
        self.come_to_rest(REST)
    }

    /// Brings a window up by the task bar, as a user would, and clicks on what is in sight of it.
    fn click_reaches(&mut self, title: &str) -> Result<(), String> {
        if !self.click_task(title) {
            return Err(format!("windows: {title:?} is not in the task bar"));
        }
        self.come_to_rest(SHORT_REST)?;
        let toplevel = self.rows().into_iter().find(|toplevel| toplevel.title == title);
        let Some(toplevel) = toplevel.filter(|toplevel| toplevel.activated && !toplevel.minimized) else {
            return Err(format!("click: {title:?} is not active after a click in the task bar"));
        };
        let (left, top, ..) = self.content(title).ok_or_else(|| format!("windows: {title:?} has no item"))?;
        let (width, height) = (SCREEN.0 as f32, SCREEN.1 as f32 - TASK_BAR);
        // The middle of what is in sight of the first view of which something is.
        let middle = toplevel.views.iter().find_map(|view| {
            let (x, y) = (left + view.x, top + view.y);
            let (right, bottom) = ((x + view.width).min(width), (y + view.height).min(height));
            let (x, y) = (x.max(0.0), y.max(0.0));
            (right - x >= 1.0 && bottom - y >= 1.0).then_some(((x + right) / 2.0, (y + bottom) / 2.0))
        });
        let Some((x, y)) = middle else {
            see(|seen| seen.out_of_reach += 1);
            return Ok(());
        };
        let presses = |fixture: &Self| -> Vec<String> {
            fixture.clients.iter().flatten().flat_map(|client| client.told().pressed.clone()).collect()
        };
        for client in self.clients.iter().flatten() {
            client.told().pressed.clear();
        }
        self.perform(Op::Click(Place::Screen(x, y)))?;
        self.catch_up()?;
        see(|seen| seen.clicked += 1);
        let pressed = presses(self);
        if pressed != [title] {
            return Err(format!("click: one on {title:?} at {x}, {y} reached {pressed:?}"));
        }
        Ok(())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // One that is shown is kept by Slint, and with it its compositor, whose socket has one of 33
        // names. After a panic Slint may not be able to do this anymore.
        let hidden = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.ui.hide()));
        if !matches!(hidden, Ok(Ok(()))) {
            println!("The window of a seed that failed stays");
        }
        for client in self.clients.iter_mut().flatten() {
            let _ = client.commands.send(Command::Disconnect);
            let _ = std::io::Write::write_all(&mut client.wake, &[0]);
        }
        see(|seen| seen.changes += self.watch.as_ref().get().changes.get());
    }
}

/// The seed that runs, for what ends the process or hangs.
static RUNNING: Mutex<Option<(u64, usize, Instant)>> = Mutex::new(None);

/// How a seed failed, which begins with the rule, and how many of its operations that took.
type Broken = (String, usize);

fn play(seed: u64, ops: &[Op], loud: bool) -> Option<Broken> {
    let begun = Cell::new(0);
    let played = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        *RUNNING.lock().unwrap() = Some((seed, 0, Instant::now()));
        let mut fixture = Fixture::new();
        for op in ops {
            begun.set(begun.get() + 1);
            if let Some((_, operation, _)) = &mut *RUNNING.lock().unwrap() {
                *operation = begun.get();
            }
            if loud {
                println!("{:4} {op:?}", begun.get());
            }
            fixture.perform(*op)?;
        }
        if loud {
            let rows = fixture.rows();
            println!("The end, with {:?}", rows.iter().map(|toplevel| &toplevel.title).collect::<Vec<_>>());
        }
        fixture.finish()
    }));
    *RUNNING.lock().unwrap() = None;
    let result = played.unwrap_or_else(|panic| {
        let text = panic.downcast_ref::<String>().cloned();
        let text = text.or(panic.downcast_ref::<&str>().map(|text| text.to_string()));
        Err(format!("panic: {}", text.unwrap_or_default()))
    });
    result.err().map(|what| (what, begun.get()))
}

/// Leaves out what breaking the same rule does not need: ever smaller pieces.
fn shorten(seed: u64, mut ops: Vec<Op>, what: &str) -> Vec<Op> {
    let rule = |what: &str| what.split(':').next().map(str::to_string);
    let mut piece = ops.len() / 2;
    while piece > 0 {
        let mut start = 0;
        while start < ops.len() {
            let mut fewer = ops.clone();
            fewer.drain(start..(start + piece).min(ops.len()));
            match play(seed, &fewer, false).filter(|(other, _)| rule(other) == rule(what)) {
                Some((_, begun)) => {
                    fewer.truncate(begun);
                    ops = fewer;
                }
                None => start += piece,
            }
        }
        piece /= 2;
    }
    ops
}

fn main() {
    // `cargo test -- <part of a name>` runs this program, too.
    let filter: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    if !filter.is_empty() && !filter.iter().any(|part| "random_clients".contains(part.as_str())) {
        return;
    }
    // Sockets of the tests do not belong next to those of a session. The path of one is limited.
    let runtime_dir = std::env::temp_dir().join(format!("rc-{}", std::process::id()));
    std::fs::create_dir_all(&runtime_dir).unwrap();
    // SAFETY: no other thread is running yet.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir) };
    slint::platform::set_platform(Box::new(Backend(TestingBackend::new(TestingBackendOptions {
        mock_time: false,
        threading: true,
    }))))
    .unwrap();

    // A second panic while the first one unwinds ends the process: the seed is told with each.
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(Some((seed, operation, _))) = RUNNING.try_lock().as_deref() {
            println!("A panic in seed {seed}, operation {operation}");
        }
        print(info);
    }));
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(1));
        if let Some((seed, operation, began)) = *RUNNING.lock().unwrap() {
            if began.elapsed() > LONGEST {
                println!("Seed {seed} hangs at operation {operation}: {:#?}", operations(seed));
                std::process::exit(1);
            }
        }
    });

    let replay = setting("REPLAY");
    let seconds = setting("SECONDS").filter(|_| replay.is_none());
    let first = replay.or(setting("SEED")).unwrap_or(DEFAULT_SEEDS.start);
    let last = match (replay, seconds) {
        (Some(seed), _) => seed,
        (None, Some(_)) => u64::MAX,
        (None, None) => first.saturating_add(DEFAULT_SEEDS.end - DEFAULT_SEEDS.start - 1),
    };
    let began = Instant::now();
    let mut next = first;
    let mut failed: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for seed in first..=last {
        if seconds.is_some_and(|seconds| began.elapsed() >= Duration::from_secs(seconds)) {
            break;
        }
        next = seed.saturating_add(1);
        let ops = operations(seed);
        let Some((what, begun)) = play(seed, &ops, replay.is_some()) else { continue };
        println!("seed {seed} failed at operation {begun}: {what}");
        let mut ops = ops[..begun].to_vec();
        if setting("REDUCE").is_some() {
            ops = shorten(seed, ops, &what);
            println!("These operations are enough:");
        }
        ops.iter().for_each(|op| println!("    {op:?}"));
        failed.entry(what).or_default().push(seed);
    }
    let _ = std::fs::remove_dir_all(&runtime_dir);

    println!("random_clients: seeds {first} to {} in {:?}, {:?}", next - 1, began.elapsed(), SEEN.take());
    println!(
        "{} subsurfaces were hidden and {} shown again, {} popups hidden and {} shown again",
        SUBSURFACES_HIDDEN.load(SeqCst),
        SUBSURFACES_SHOWN_AGAIN.load(SeqCst),
        POPUPS_HIDDEN.load(SeqCst),
        POPUPS_SHOWN_AGAIN.load(SeqCst),
    );
    for (what, seeds) in &failed {
        println!("{} seeds, {:?}: {what}", seeds.len(), &seeds[..seeds.len().min(20)]);
    }
    if !failed.is_empty() {
        std::process::exit(1);
    }
}
