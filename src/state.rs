//! The Wayland side of the compositor: protocol state and smithay handlers.

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::Image;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::Format;
use smithay::backend::input::{Axis, AxisSource, ButtonState, KeyState};
use smithay::backend::renderer::utils::{
    on_commit_buffer_handler, with_renderer_surface_state, CommitCounter, RendererSurfaceState,
    RendererSurfaceStateUserData, SurfaceView,
};
use smithay::backend::renderer::{buffer_type, BufferType};
use smithay::desktop::{
    find_popup_root_surface, get_popup_toplevel_coords, PopupGrab, PopupKeyboardGrab, PopupKind, PopupManager,
    PopupUngrabStrategy,
};
use smithay::input::keyboard::{xkb, FilterResult, Keycode, Layout, XkbConfig};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, ClickGrab, CursorImageStatus, CursorImageSurfaceData, Focus, GrabStartData, MotionEvent,
    PointerGrab,
};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason, ObjectId};
use smithay::reexports::wayland_server::protocol::{
    wl_buffer::WlBuffer, wl_data_device_manager::DndAction, wl_data_source::WlDataSource, wl_seat::WlSeat,
    wl_surface::WlSurface,
};
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{Logical, Point, Rectangle, Serial, Size, Transform, SERIAL_COUNTER};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    add_pre_commit_hook, get_children, get_parent, get_role, is_sync_subsurface, send_surface_state, with_states,
    with_surface_tree_upward, Cacheable, CompositorClientState, CompositorHandler, CompositorState, RectangleKind,
    SurfaceAttributes, SurfaceData, TraversalAction,
};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::{
    DmabufFeedback, DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
};
use smithay::wayland::fractional_scale::{with_fractional_scale, FractionalScaleHandler, FractionalScaleManagerState};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, DnDGrab,
    ServerDndGrabHandler,
};
use smithay::wayland::selection::primary_selection::{
    clear_primary_selection, PrimarySelectionHandler, PrimarySelectionState,
};
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    PopupSurface, PositionerState, ShellClient, SurfaceCachedState, ToplevelSurface, XdgPopupSurfaceData,
    XdgPopupSurfaceRoleAttributes, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData,
    XdgToplevelSurfaceRoleAttributes, XDG_POPUP_ROLE,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::viewporter::ViewporterState;

use crate::activation::Activation;
use crate::backlog::{is_behind, next_look, Backlog, HeldPointer, MAX_SCROLLED};
use crate::buffer::{
    attached_buffers, has_whole_source, image_from_buffer, image_from_single_pixel, is_showable, is_small_enough,
    note_transforms, shm_layout, GpuPart, Previous, ShmLayout, ShmMemory, DEFAULT_SHM_MEMORY_LIMIT, SHM_FORMATS,
};
use crate::dmabuf_requests::DmabufPlanes;
use crate::drag_press::DragPress;
use crate::drag_targets::{can_take_drags, tell_own_client, DragOrigin};
use crate::fifo::{self, Fifo};
use crate::frames::{has_callbacks, FrameWait, Occasion, WHILE_MINIMIZED};
use crate::gpu::{could_be_imported, GpuImporter};
use crate::idle::IdleInhibit;
use crate::keymap::{is_character, on_same_keypad_key, KeyLocation, Keymap};
use crate::limits::{
    applied_damage, bound_applied_damage, forget_queued_commit, newly_applied_commits, KeptCopies, PoolSums,
    QueuedCommits, Regions, SelectionDevices, ShmPools,
};
use crate::measured::MeasuredWindow;
use crate::objects::{self, Objects};
use crate::popup_grab::PointerGrabOfPopup;
use crate::presentation::{track_surface, Presentation};
use crate::resting_pointer::MAX_TOLD;
use crate::text_input::TextInputs;
use crate::uncommitted::{self, place_subsurfaces};
use crate::view_rows::shown_in_frame;
use crate::waiting_buffers::{self, WaitingBuffers};
use crate::xdg_requests::limit_configures;
use crate::{BufferRefusal, Cursor, DragIcon, Event, RefusalReason, Toplevel, View};

/// Per client data required by smithay.
#[derive(Default)]
pub struct ClientState {
    compositor_state: CompositorClientState,
    /// What it was asked for and may not have read yet, see `crate::receive`.
    pub unread: Mutex<crate::receive::Unread>,
    /// The application lets this client be an input method, see `crate::input_method`.
    input_method: bool,
    /// The program that was started for this connection as an input method.
    started: Option<Process>,
    /// This is another connection of a program that was started as an input method, see
    /// [`State::is_beside_input_method`]. It may not be one, but its windows are treated like
    /// those of one. That stays so for as long as the connection lasts.
    beside_input_method: bool,
    /// The process, zero if it is not known. Whoever wants to know has to ask this and never
    /// `Client::get_credentials()`, see [`pid_of_peer`].
    pid: u32,
    /// How much shared memory it has, see `crate::limits`.
    pub shm_pools: Arc<PoolSums>,
    /// The planes of its dmabufs, see `crate::dmabuf_requests`.
    pub dmabuf_planes: Mutex<DmabufPlanes>,
    /// How many objects it has that smithay keeps in lists.
    pub objects: Objects,
    /// Its devices for the clipboard and the primary selection, see `crate::limits`.
    pub selection_devices: Mutex<SelectionDevices>,
    /// How much of what it was told it has not read, see `crate::backlog`.
    pub backlog: Backlog,
    /// How many of its commits wait for a barrier, see `crate::limits`.
    pub queued_commits: QueuedCommits,
    /// How much its commits have had copied, see `crate::limits`.
    pub kept_copies: KeptCopies,
}

impl ClientState {
    /// For a client by our end of the connection to it, which has to go to the display next.
    pub fn new(stream: &UnixStream) -> Self {
        Self { backlog: Backlog::new(stream), pid: pid_of_peer(stream), ..Self::default() }
    }

    /// For a client that may be an input method, and its process if the connection would name
    /// another one, as for a program that was just started.
    pub fn for_input_method(stream: &UnixStream, pid: Option<u32>) -> Self {
        let data = Self::new(stream);
        Self { input_method: true, started: pid.map(Process::new), pid: pid.unwrap_or(data.pid), ..data }
    }

    /// Whether the client may be an input method, and so learn what is typed.
    pub fn may_be_input_method(client: &Client) -> bool {
        client.get_data::<Self>().is_some_and(|data| data.input_method)
    }

    /// Whether the windows of the client are there to type into others.
    pub fn is_input_method(client: &Client) -> bool {
        client.get_data::<Self>().is_some_and(|data| data.input_method || data.beside_input_method)
    }
}

/// A process, told apart from a later one with the same number.
#[derive(Clone, Copy, PartialEq)]
struct Process {
    pid: u32,
    /// When it started, in ticks since the system did. `None` if /proc does not tell, as for one
    /// that is gone.
    start: Option<u64>,
}

impl Process {
    fn new(pid: u32) -> Self {
        Self::with_parent(pid).0
    }

    /// The process with this number, and the number of its parent.
    fn with_parent(pid: u32) -> (Self, Option<u32>) {
        // The name in there can have any bytes. Unlike the command line, this can be read without
        // waiting for the memory of the process.
        let stat = std::fs::read(format!("/proc/{pid}/stat")).unwrap_or_default();
        let (parent, start) = parent_and_start(&String::from_utf8_lossy(&stat)).unzip();
        (Self { pid, start }, parent)
    }

    /// Whether this is one of `others`, or was started by one or by what one started, as by the
    /// shell that runs a command. The parent of a process whose own is gone is another one, so
    /// one in between that has ended hides those before it.
    fn descends_from(mut pid: u32, others: &[Self]) -> bool {
        for _ in 0..MAX_ANCESTORS {
            // The compositor starts input methods and is never started by one, so there is no need
            // to look further up. Clients on a thread of the application end here at once.
            if pid == 0 || pid == std::process::id() {
                return false;
            }
            let (process, parent) = Self::with_parent(pid);
            if others.contains(&process) {
                return true;
            }
            let Some(parent) = parent else { return false };
            pid = parent;
        }
        false
    }
}

/// How many processes are looked at to find out whether a client belongs to an input method.
const MAX_ANCESTORS: usize = 32;

/// The parent and the start of a process, from its `stat` in /proc.
fn parent_and_start(stat: &str) -> Option<(u32, u64)> {
    // The name is in parentheses and can have some itself. After it come the state, the parent
    // and, as the 22nd field of all, the start.
    let mut fields = stat.rsplit_once(')')?.1.split_ascii_whitespace();
    Some((fields.nth(1)?.parse().ok()?, fields.nth(17)?.parse().ok()?))
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, reason: DisconnectReason) {
        self.backlog.disconnected(&reason);
    }
}

/// The process that made the connection to a client, or zero if that is not known.
///
/// The kernel says zero for a process this one cannot see, as it is in another PID namespace: that
/// of a client outside of the container the compositor runs in, for instance. The Rust
/// implementation of wayland-backend 0.3.17 must not be asked for the credentials of such a client:
/// rustix has a type for the process that cannot be zero, so what happens then is undefined
/// (<https://github.com/bytecodealliance/rustix/issues/1698>), and a panic is what was seen.
fn pid_of_peer(stream: &UnixStream) -> u32 {
    use std::os::fd::AsRawFd as _;

    let mut peer = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut length = std::mem::size_of_val(&peer) as libc::socklen_t;
    // SAFETY: the stream is borrowed, so its descriptor is open. The option is a `ucred`, whose
    // fields can have any value, and the size of one is passed.
    let result = unsafe {
        libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut peer).cast(), &mut length)
    };
    if result == 0 {
        known_pid(peer.pid)
    } else {
        0
    }
}

/// The number of a process as [`Toplevel::pid`] has it, where zero means that it is not known.
fn known_pid(pid: libc::pid_t) -> u32 {
    u32::try_from(pid).unwrap_or(0)
}

/// What the image of a surface was made of.
#[derive(Clone, PartialEq)]
struct Source {
    /// `None` if the damage since then does not tell what is different now, see
    /// [`State::note_commit`].
    commit: Option<CommitCounter>,
    /// If that was a wl_shm buffer.
    shm: Option<ShmLayout>,
    /// The buffer if that was one on the GPU, whose texture the image borrows, unless it is a copy.
    gpu: Option<ObjectId>,
    /// What tells whether the client can have drawn into that buffer since.
    drawings: Option<Drawings>,
    /// If the image is a copy of a part of that buffer, or upright unlike the buffer, or if that is
    /// in NV12: what was drawn.
    drawn: Option<GpuPart>,
}

/// How often a surface got a buffer, and how much damage. A client that draws into the buffer it has
/// says so with either: the commit counter of smithay 0.7.0 advances only with both.
#[derive(Clone, Copy, PartialEq)]
struct Drawings {
    buffers: usize,
    damage: u64,
}

impl Drawings {
    fn of(states: &SurfaceData) -> Self {
        Self { buffers: attached_buffers(states), damage: applied_damage(states) }
    }
}

impl Source {
    /// Whether an image made of this is what the source of a viewport names, if that is not all of
    /// the buffer.
    fn is_part(&self) -> bool {
        self.shm.is_some() || self.drawn.is_some()
    }
}

/// How many toplevels are looked at in search of the one a closed dialog belongs to.
const MAX_PARENTS: usize = 32;

struct ToplevelEntry {
    id: u32,
    /// The process on the other end of the connection the toplevel came through.
    pid: u32,
    window: MeasuredWindow,
    /// The client may be an input method, or belongs to one. Its toplevels are used
    /// while typing into others, so they never get the keyboard focus and never are the active one.
    input_method: bool,
    /// The surface has a buffer, as of its last commit. Without one there is nothing to use, be
    /// it that the client has not drawn yet or that it has hidden the toplevel.
    mapped: bool,
    /// The UI has been told about this toplevel, which happens once it has content.
    announced: bool,
    /// When the UI was first told about it, or told again after it was gone from there: the
    /// UI shows the toplevels in this order. Counts only while `announced`.
    appeared: u64,
    /// The toplevel was left because its buffer is refused, and its client was not looked at for
    /// that since, see `leave_what_is_refused()`.
    left_refused: bool,
    /// The toplevel this one belongs to, as a dialog does. If that is gone, the one it belonged to.
    /// Ask [`State::parent_of`].
    parent: Option<u32>,
    /// Until when pictures of the toplevel are held back while it is minimized, as some were
    /// converted, and whether any are, see [`State::hold_back_minimized`].
    next_pictures: Duration,
    holds_pictures: bool,
    /// The client asked for an interactive move that lasts until the button is released.
    moving: bool,
    /// What the client or the UI want the toplevel to be. Giving it the size that goes
    /// with it is up to the UI.
    maximized: bool,
    fullscreen: bool,
    minimized: bool,
    /// The size to ask the client for is one [`ToplevelEntry::keep_filled`] put there, not one
    /// of the UI.
    filled_in: bool,
    /// The size the toplevel had when its client asked to be maximized or fullscreen, which the UI
    /// is still told for a moment, and whether the timer has seen it. A client can commit a size
    /// of its own along with the request, and a UI saves the size it is told with the new state to
    /// go back to it. As with `ResizeSettling`, that is in a `changed` callback, so it takes two
    /// ticks of the timer. An answer of the UI does not end it: another callback may not have run.
    size_before_filling: Option<(Size<i32, Logical>, bool)>,
    /// The client asked to be maximized or fullscreen, or not to be anymore, and the UI has not
    /// answered with a size yet; whether the timer has seen that. Nothing is sent meanwhile, or the
    /// client would take the size that goes with the old state for the answer. The UI answers in a
    /// `changed` callback, too, which may run after a frame was rendered or a timer was due, so it
    /// takes two ticks of the timer to give up on an answer.
    unanswered: Option<bool>,
    /// The edges (values of `xdg_toplevel.resize_edge`) that follow the pointer, and after
    /// that until the client has caught up with the last size it was asked for.
    resize_edges: u32,
    /// The client may still have to catch up with the size the resize ended with.
    resize_settling: Option<ResizeSettling>,
    /// The size of the last commit, and the size asked for that the client has answered last,
    /// see `keep_size()`.
    drawn: Size<i32, Logical>,
    answered: Option<Size<i32, Logical>>,
    /// What `keep_size()` has made of commits whose buffers may still be refused.
    taken: Option<TakenSize>,
    frame: FrameWait,
    /// The surfaces of the views the UI knows, one for each row of its model.
    told_views: Vec<ObjectId>,
    /// The window geometry, the size and whether it is minimized, as the UI was told last, while it
    /// has the toplevel.
    told_area: Option<ToldArea>,
}

/// See [`ToplevelEntry::told_area`].
type ToldArea = (Rectangle<i32, Logical>, Size<i32, Logical>, bool);

/// An event for the UI, with what only [`crate::Compositor::bind`] gets to know.
pub struct QueuedEvent {
    pub event: Event,
    /// The surface of each view of an [`Event::ToplevelChanged`], and nothing for other events.
    pub surfaces: Vec<ObjectId>,
}

/// What a picture that is to be converted takes compared with the one that is shown.
#[derive(PartialEq)]
enum NewerPicture {
    /// Less memory, for which another surface may be refused if it is not freed at once.
    Smaller,
    AsLarge,
}

/// The user is resizing a toplevel at the request of its client.
struct ResizeGrab {
    id: u32,
    edges: u32,
    initial_size: Size<i32, Logical>,
}

/// A text field that lost the keyboard and got it back at once. Its client enables it anew.
struct InterruptedField {
    /// The surface with the keyboard.
    surface: WlSurface,
    /// What the UI still knows.
    before: crate::TextInput,
    /// When it is told how things are, measured like `State::start`.
    until: Duration,
}

/// The button that a toplevel was resized with is up, but `ToplevelEntry::resize_edges` still count.
struct ResizeSettling {
    /// The last size the client was asked for.
    size: Size<i32, Logical>,
    /// The first configure with that size after which none of the resize has another, once it is
    /// sent. An answer to it is one to the last size: the configure after the release often only
    /// says that the resize is over, and the client may not have read it yet.
    since: Option<Serial>,
    /// The configure before that. A client that has answered it, or a later one, has none left with
    /// another size, so the last size is not one it passes on its way when it draws in it.
    preceding: Option<Serial>,
    /// The last configure of the resize, once it is sent.
    serial: Option<Serial>,
    /// Until when the client may answer. Every answer to an older configure of the resize puts
    /// this off, up to the limit.
    deadline: Duration,
    limit: Duration,
    /// The configures the client had acknowledged, and committed with, when it was last looked at.
    seen: (Option<Serial>, Option<Serial>),
    /// The size the resize came to, once the client has answered the last size. The UI is told
    /// this one until the edges go, whatever the client makes of it: a size of its own must neither
    /// move the item nor hide the last step from it.
    reached: Option<Size<i32, Logical>>,
    /// The timer has seen that it is, or that the time is up. The edges go with the next tick:
    /// the item moves by a change of the size in a `changed` callback, which Slint runs after its
    /// timers, and it has to find the edges then.
    over: bool,
}

/// A size `ToplevelEntry::keep_size()` has put in the place of the one that was asked for. It rests on
/// an estimate of which surfaces will be shown (`State::counts()`), so this has what is needed to
/// make up for it, see `ToplevelEntry::settle_size()`.
#[derive(Clone, Copy)]
struct TakenSize {
    size: Size<i32, Logical>,
    /// The size asked for, and that of the window, before the first of the commits.
    asked: Size<i32, Logical>,
    drawn: Size<i32, Logical>,
}

/// The size in the last configure of a toplevel, and the first of those in a row that have it.
/// [`send_configure`] keeps it in the data of the surface.
struct AskedSize {
    size: Option<Size<i32, Logical>>,
    since: Serial,
    /// The configure before `since`.
    preceding: Option<Serial>,
    last: Serial,
}

/// The configure of a toplevel that a commit answers, and the size in that. smithay notes what is
/// acknowledged when the commit is applied, which can be later (fifo-v1), so this goes through its
/// queue with the commit.
#[derive(Clone, Copy, Default)]
struct AnsweredConfigure {
    serial: Option<Serial>,
    size: Option<Size<i32, Logical>>,
}

impl Cacheable for AnsweredConfigure {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        *into = self;
    }
}

impl AnsweredConfigure {
    /// Has to be called for every new surface.
    fn track_surface(surface: &WlSurface) {
        add_pre_commit_hook::<State, _>(surface, |_, _, surface| {
            with_states(surface, |states| {
                let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() else { return };
                let data = data.lock().unwrap();
                let size = data.last_acked.as_ref().and_then(|state| state.size);
                *states.cached_state.get::<Self>().pending() = Self { serial: data.configure_serial, size };
            });
        });
    }
}

/// What Slint calls the Escape key.
const ESCAPE: &str = "\u{1b}";

const EDGE_TOP: u32 = 1;
const EDGE_BOTTOM: u32 = 2;
const EDGE_LEFT: u32 = 4;
const EDGE_RIGHT: u32 = 8;
/// How long a client has to draw in the size a resize ended with, from the release of the button
/// and from each configure of the resize it answers after that.
const RESIZE_SETTLE_TIME: Duration = Duration::from_millis(500);
/// How long it has from the release at the most, however many it answers.
const RESIZE_SETTLE_LIMIT: Duration = Duration::from_secs(5);
/// How long a client has to enable its text field again after the keyboard was taken from it for a moment.
/// Until then the UI is not told that the field is gone.
const FIELD_RETURNS: Duration = Duration::from_millis(300);
/// How many [`Event::BufferRefused`] are kept while there is no handler.
const MAX_KEPT_REFUSALS: usize = 64;
/// How many globals of linux-dmabuf that were withdrawn are kept. Each has a file descriptor.
const MAX_WITHDRAWN_GLOBALS: usize = 8;
/// How many names of presses are kept whose releases are still to come.
const MAX_GONE_PRESSES: usize = 64;

impl ToplevelEntry {
    fn toplevel(&self) -> &ToplevelSurface {
        self.window.toplevel().expect("only xdg toplevels are tracked")
    }

    /// xdg_shell wants clients to take the size they get with the maximized and fullscreen
    /// states, and some abort on zero. While there is no size of the UI to go with them, the
    /// client is asked to stay as large as it is, or to be as large as the output if it has no
    /// size yet. When it leaves the states, that size is taken back.
    fn keep_filled(&mut self, output_size: (i32, i32)) {
        let current = self.window.geometry().size;
        let fallback = if current.w > 0 && current.h > 0 { current } else { output_size.into() };
        let mut filled_in = self.filled_in;
        self.toplevel().with_pending_state(|state| {
            let fills = state.states.contains(xdg_toplevel::State::Maximized)
                || state.states.contains(xdg_toplevel::State::Fullscreen);
            if fills && state.size.is_none() {
                state.size = Some(fallback);
                filled_in = true;
            } else if !fills && filled_in {
                state.size = None;
                filled_in = false;
            }
        });
        self.filled_in = filled_in;
    }

    fn surface(&self) -> &WlSurface {
        self.toplevel().wl_surface()
    }

    /// Whether a change waits for the size of the UI. Whatever else is to be told goes with it.
    fn is_held(&self) -> bool {
        self.unanswered.is_some() && self.toplevel().has_pending_changes()
    }

    /// [`send_configure`], if there is anything else to tell and it does not wait for the UI.
    fn send_pending_configure(&self, output_size: (i32, i32)) {
        if self.unanswered.is_none() && self.toplevel().has_pending_changes() {
            send_configure(self.toplevel(), output_size);
        }
    }

    /// Notes how far the client is with the configures of a resize that has ended. Called with each
    /// commit, before `keep_size()`, and by the timer, as a client that has the last size already
    /// may acknowledge the last configure and draw nothing.
    fn follow_settling(&mut self, now: Duration) {
        let (size, before) = (self.window.geometry().size, self.drawn);
        let toplevel = self.window.toplevel().expect("only xdg toplevels are tracked");
        let Some(last) = self.resize_settling.as_mut().filter(|last| last.reached.is_none()) else { return };
        let is_sent = !toplevel.has_pending_changes();
        let (sent, run, acknowledged, answered, waits) = with_states(toplevel.wl_surface(), |states| {
            let data = states.data_map.get::<XdgToplevelSurfaceData>().map(|data| data.lock().unwrap());
            let acknowledged = data.as_ref().and_then(|data| data.configure_serial);
            let sent = data.and_then(|data| data.pending_configures().last().map(|configure| configure.serial));
            let mut commits = states.cached_state.get::<AnsweredConfigure>();
            let answered = *commits.current();
            let asked = states.data_map.get::<Mutex<AskedSize>>().map(|asked| asked.lock().unwrap());
            let run = asked.filter(|asked| asked.size == Some(last.size)).map(|asked| (asked.since, asked.preceding));
            (sent.or(acknowledged), run, acknowledged, answered, commits.pending().serial != answered.serial)
        });
        if let (None, Some((since, preceding))) = (last.since, run) {
            (last.since, last.preceding) = (Some(since), preceding);
        }
        // It can wait for an answer of the UI to something else.
        if last.serial.is_none() && is_sent {
            last.serial = sent;
        }
        let is_from = |serial: Option<Serial>, first: Option<Serial>| {
            serial.zip(first).is_some_and(|(serial, first)| serial.is_no_older_than(&first))
        };
        let is_last = |serial| is_from(serial, last.serial);
        let has_last_size = |serial| is_from(serial, last.since.or(last.serial));
        let has_no_other_left = |serial| has_last_size(serial) || is_from(serial, last.preceding);
        if is_last(answered.serial) && answered.size != Some(last.size) {
            // The UI has asked for another size since, or for none, and that is not to move the item.
            last.reached = Some(before);
        } else if size == last.size && (has_no_other_left(answered.serial) || has_last_size(acknowledged) && !waits) {
            last.reached = Some(size);
        }
        // An answer in another size is not the end: some acknowledge first and draw later. But
        // after the last configure there is none left whose answer could give more time.
        let seen = std::mem::replace(&mut last.seen, (acknowledged, answered.serial));
        let goes_on = |seen, now| seen != now && !is_last(seen);
        if goes_on(seen.0, acknowledged) || goes_on(seen.1, answered.serial) {
            last.deadline = (now + RESIZE_SETTLE_TIME).min(last.limit);
        }
    }

    /// The size the UI is told.
    fn told_size(&self) -> Size<i32, Logical> {
        if let Some((size, _)) = self.size_before_filling {
            return size;
        }
        match &self.resize_settling {
            Some(ResizeSettling { reached: Some(size), .. }) => *size,
            _ => self.window.geometry().size,
        }
    }

    /// Whether this is the active toplevel. This is what the compositor decided last: a client
    /// may answer that late, or never if it draws nothing new for it.
    fn is_active(&self) -> bool {
        self.toplevel().with_pending_state(|state| state.states.contains(xdg_toplevel::State::Activated))
    }

    /// Called when the client has committed. If it changed its size by itself after it had
    /// answered the one it was asked for, the new one takes the place of that: every configure
    /// names a size, also one that is only about a state, and would undo the change. No size would
    /// not do: GTK 3 then goes back to one it remembers.
    ///
    /// This sends nothing, and changes what was sent last along with what is sent next, so that
    /// nothing else takes it for a change either.
    fn keep_size(&mut self) {
        let size = self.window.geometry().size;
        // Noted with every commit, whatever is made of it: a client that is asked for the size it
        // has already may acknowledge that and draw nothing.
        let before = std::mem::replace(&mut self.drawn, size);
        let (answered, taken) = (&mut self.answered, &mut self.taken);
        with_states(self.window.toplevel().expect("only xdg toplevels are tracked").wl_surface(), |states| {
            let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() else { return };
            let mut data = data.lock().unwrap();
            if !data.pending_configures().is_empty() || size.w <= 0 || size.h <= 0 {
                return;
            }
            let Some(told) = &mut data.last_acked else { return };
            // Without a size it is up to the client anyway.
            let Some(asked) = told.size else { return };
            // There the size is not the client's choice. What it commits next may still be large.
            let imposed =
                [xdg_toplevel::State::Maximized, xdg_toplevel::State::Fullscreen, xdg_toplevel::State::Resizing];
            if imposed.into_iter().any(|state| told.states.contains(state)) {
                *answered = None;
                return;
            }
            // The first commit after another size was asked for is the answer, unless the client
            // had that size before. It can be in a size the client prefers, or in the old one if it
            // draws later: both are no reason to forget what was asked for.
            let is_answer = *answered != Some(asked) && before != asked;
            *answered = Some(asked);
            if !is_answer && size != before {
                let first = taken.filter(|taken| taken.size == asked);
                *taken = Some(TakenSize { size, ..first.unwrap_or(TakenSize { size, asked, drawn: before }) });
                *answered = Some(size);
                told.size = Some(size);
                if let Some(next) = data.server_pending.as_mut().filter(|next| next.size == Some(asked)) {
                    next.size = Some(size);
                }
            }
        });
    }

    /// Called once it is known which surfaces of the window are shown. If the size `keep_size()` took
    /// over is not what came of it, as a buffer was refused, the size the window really has takes its
    /// place, or what was asked for before if the window is as large as it was.
    fn settle_size(&mut self) {
        let Some(taken) = self.taken.take() else { return };
        let size = self.window.geometry().size;
        let right = if size == taken.drawn { taken.asked } else { size };
        if right == taken.size || size.w <= 0 || size.h <= 0 {
            return;
        }
        if self.answered == Some(taken.size) {
            self.answered = Some(right);
        }
        with_states(self.surface(), |states| {
            let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() else { return };
            let mut data = data.lock().unwrap();
            // A configure that has gone out with that size already is followed by another one, which
            // `send_frames()` sends.
            let is_sent = data.pending_configures().last().is_some_and(|sent| sent.state.size == Some(taken.size));
            if is_sent && data.server_pending.is_none() {
                data.server_pending = Some(data.current_server_state().clone());
            }
            let XdgToplevelSurfaceRoleAttributes { last_acked, server_pending, .. } = &mut *data;
            for state in [last_acked, server_pending].into_iter().flatten() {
                if state.size == Some(taken.size) {
                    state.size = Some(right);
                }
            }
        });
    }

    /// The window turned out to have another size than was estimated with the last commit, before the
    /// UI was told of either. What was noted meanwhile goes by the real one from now on; for the size
    /// that is asked for see `settle_size()`. One that was filled in waits for the UI, and is filled in
    /// anew by the timer if that gives no answer.
    fn correct_size(&mut self, estimated: Size<i32, Logical>, size: Size<i32, Logical>) {
        if let Some((before, _)) = self.size_before_filling.as_mut().filter(|(before, _)| *before == estimated) {
            *before = size;
        }
        // It did not get to the last size of a resize after all, or not to that of its own.
        if let Some(last) = self.resize_settling.as_mut().filter(|last| last.reached == Some(estimated)) {
            last.reached = None;
        }
    }
}

/// Shift and AltGr as a character needs them, where the user holds them otherwise, or a layout of the
/// clients' keymap that is not the first.
struct Borrowed {
    /// The key that types the character.
    keycode: Keycode,
    /// The layout that is in use for it.
    layout: u32,
    /// Those that are down only for it.
    faked: Vec<Keycode>,
    /// Those that are up only for it.
    lifted: Vec<Keycode>,
}

/// Over how many lists the surfaces are spread.
const SURFACE_LISTS: usize = 64;

/// Makes the lists of surfaces. smithay makes two globals along with each: those of all but the
/// first are removed before there is a client that could see them.
fn compositor_states(display: &DisplayHandle) -> Vec<CompositorState> {
    let first = CompositorState::new::<State>(display);
    let others = (1..SURFACE_LISTS).map(|_| {
        let state = CompositorState::new::<State>(display);
        display.remove_global::<State>(state.compositor_global());
        display.remove_global::<State>(state.subcompositor_global());
        state
    });
    std::iter::once(first).chain(others).collect()
}

pub struct State {
    /// The clients that were added, for [`Self::disconnect_clients`]. Those that are gone
    /// are taken out when the next one comes.
    clients: Vec<ClientId>,
    start: Instant,
    display_handle: DisplayHandle,
    /// smithay 0.7.0 searches the list of surfaces in one of these for each surface that goes, and
    /// uses it for nothing else. So the surfaces of all clients are spread over [`SURFACE_LISTS`]
    /// of them. Only the globals of the first are left, see [`compositor_states`].
    compositor_states: Vec<CompositorState>,
    /// Which of them has the surface that is being made or destroyed, see [`Self::use_list_of`].
    surface_list: usize,
    xdg_shell_state: XdgShellState,
    #[allow(dead_code)] // keeps the global alive
    xdg_decoration_state: XdgDecorationState,
    /// Tokens clients hand the focus over with, see `crate::activation`.
    pub activation: Activation,
    #[allow(dead_code)] // keeps the global alive
    cursor_shape_state: CursorShapeManagerState,
    #[allow(dead_code)] // keeps the global alive
    fractional_scale_state: FractionalScaleManagerState,
    #[allow(dead_code)] // keeps the global alive
    viewporter_state: ViewporterState,
    #[allow(dead_code)] // keeps the global alive
    single_pixel_buffer_state: SinglePixelBufferState,
    /// Inhibitors of idling, see `crate::idle`.
    pub idle: IdleInhibit,
    primary_selection_state: PrimarySelectionState,
    shm_state: ShmState,
    /// Whether clients may make buffers in NV12 in shared memory, see `crate::buffer::nv12_shm`.
    /// Stays on once dmabufs in NV12 were offered, see [`Self::note_nv12_support`].
    pub nv12_in_shm: bool,
    /// The pools of shared memory of the clients, see `crate::limits`.
    pub shm_pools: ShmPools,
    seat_state: SeatState<State>,
    data_device_state: DataDeviceState,
    /// What the sources of selections and drags offer, see `crate::selection`.
    pub selection_sources: crate::selection::SelectionSources,
    /// Devices for selections that smithay has to be told to forget, see `crate::selection`.
    pub gone_devices: crate::selection::GoneDevices,
    /// The size of the regions of clients, see `crate::limits`.
    pub regions: Regions,
    popups: PopupManager,
    known_popups: crate::popups::KnownPopups,
    seat: Seat<State>,
    output: Output,
    output_size: (i32, i32),
    scale: f64,
    /// What clients want the pointer to look like.
    cursor: CursorImageStatus,
    /// The UI has to be told about the cursor.
    cursor_changed: bool,
    /// What the UI was told last that the pointer looks like because of a drag, if it does.
    told_drag_cursor: Option<&'static str>,
    cursor_frame: FrameWait,
    /// Slint tells when it has rendered a frame, which is known once it did.
    follows_rendering: bool,
    resize: Option<ResizeGrab>,

    dmabuf_state: DmabufState,
    dmabuf_global: Option<DmabufGlobal>,
    /// Those from before, the oldest first. A client would be disconnected if one did not exist anymore
    /// that it binds, as it has not read of its end, or that it makes a buffer with (`create_immed`), as
    /// it does with the object it has for as long as it runs.
    withdrawn_globals: Vec<DmabufGlobal>,
    /// The client that is asking for a buffer does so with `create_immed`: there is no way to tell it
    /// that it does not get one but to disconnect it.
    pub dmabuf_is_immediate: bool,
    /// What clients are told about the dmabufs that are taken. It outlives the global, as those
    /// who have bound that may still ask. Nobody can ask where the device is unknown.
    pub dmabuf_feedback: Option<DmabufFeedback>,
    /// What was printed last about why there are no dmabufs.
    dmabufs_reported: Option<String>,
    /// Whether clients are offered dmabufs in NV12, or why not.
    pub nv12_in_dmabufs: Result<(), String>,
    /// What was printed last about why only NV12 is missing.
    nv12_reported: Option<String>,
    /// Present while Slint renders in a way that can show buffers on the GPU.
    importer: Option<GpuImporter>,
    /// Why clients cannot hand over buffers on the GPU.
    pub gpu_unavailable: Option<String>,
    /// The OpenGL context of Slint is current, as it is while Slint renders.
    rendering: bool,
    /// Surfaces showing a buffer on the GPU that has no texture yet, or that has to be drawn.
    pending_imports: Vec<WlSurface>,
    /// The buffer on the GPU that each surface shows, or will once it has a texture.
    gpu_buffers: HashMap<ObjectId, ObjectId>,
    /// Destroyed buffers whose textures are to be deleted after a frame, once no surface shows
    /// them anymore. What a surface shows is in `gpu_buffers` and, while it waits for the
    /// texture of that, in `images`, which has the image from before.
    dead_buffers: Vec<ObjectId>,
    /// The buffers on the GPU of commits that wait. Those of them that are destroyed are in here
    /// and not in `dead_buffers`.
    waiting_buffers: WaitingBuffers,
    /// Surfaces commit without their client's doing, see `crate::uncommitted::apply_waiting()`.
    pub applies_waiting: bool,
    /// Something changed that Slint does not see as a change of an image.
    pub needs_redraw: bool,

    keymap: Option<Keymap>,
    /// Keys that are down, by the text Slint reported when they went down.
    pressed_keys: HashMap<String, Keycode>,
    /// Whether the user held Shift and AltGr when these keys went down, by the same text. May
    /// have keys that are up again.
    pressed_with: HashMap<String, (bool, bool)>,
    /// What was done to Shift, AltGr and the layout for the key that went down last, until
    /// `give_back_modifiers()`.
    borrowed: Option<Borrowed>,
    /// The names of presses whose release is still to come and must not let go of another key:
    /// of those the keymap has no key for, and of the keys released without the user.
    gone_presses: HashSet<String>,
    /// The text fields of clients.
    pub text_inputs: TextInputs,
    /// Where the item of each toplevel is in the window of the UI, if the UI told.
    item_positions: HashMap<u32, (f32, f32)>,
    /// How near to the user each toplevel is, if the UI told. Only of toplevels that exist.
    item_stacking: HashMap<u32, i32>,
    /// The toplevels in the order they were activated in, the latest last: who is next when
    /// the active one is put aside, and the best guess at how those are stacked that the UI
    /// says nothing about.
    activation_order: Vec<u32>,
    /// The active toplevel was destroyed, and none has taken its place yet.
    destroyed_active: Option<u32>,
    /// The toplevel that one belonged to, if there still is one.
    destroyed_parent: Option<u32>,
    /// A client drags something around.
    dragging: bool,
    /// Whom the selections and what is dragged come from, see `crate::receive`.
    pub offers: crate::receive::Offers,
    /// The surface that follows the pointer meanwhile, and where its top left corner is
    /// relative to the pointer.
    drag_icon: Option<(WlSurface, Point<i32, Logical>)>,
    drag_icon_frame: FrameWait,
    /// The toplevel the pointer is over, and where on it, while a drag takes no notice of that
    /// because its client cannot be told, see `crate::drag_targets`.
    kept_from_drag: Option<(u32, f32, f32)>,
    /// Commits whose clients want to know when they are shown.
    pub presentation: Presentation,
    /// The barriers clients set to queue one commit per frame.
    pub fifo: Fifo,
    /// The UI has to be told about the drag or its icon.
    drag_changed: bool,
    /// A drag began, so where it is has to be told once the UI knows that.
    drag_started: bool,
    /// The position of the drag the UI was told last.
    told_drag_position: Option<(f32, f32)>,
    /// Where the pointer was last reported in the window of the UI, if the UI told where
    /// the item is that it was reported for.
    pointer_position: Option<(f32, f32)>,
    /// The toplevel the pointer was last reported to and where on it, until it leaves or is
    /// taken away for a move or resize.
    pointer_over: Option<(u32, f32, f32)>,
    /// If the item with the pointer moves, that does not tell where on it the pointer is by then: the
    /// UI said so with `pointer-is-finger`, for an item that is scaled or rotated or for a finger.
    pub pointer_stays_on_item: bool,
    /// What the pointer was on after it moved last, and where that is, as smithay does not tell
    /// the latter: the surface that has the pointer, and the one that is given it when a drag
    /// ends without another motion. Only `pointer_on()` is to ask this.
    pointer_origins: [Option<(WlSurface, Point<f64, Logical>)>; 2],
    /// What is under the pointer may be something else although it did not move, as a surface of
    /// the window it is on has committed or is gone: it has to be looked up again.
    look_under_pointer: bool,
    /// A toplevel the UI shows has another place or size than before, or there is one more or less
    /// to show, see `crate::resting_pointer`.
    pub window_changed: bool,
    /// The buttons were released for a toplevel that is gone, and the UI has told of none since: the
    /// user may still hold one.
    pub button_outlives_window: bool,
    /// The pointer is reported although it did not move, by `pointer_rests()`.
    at_rest: bool,
    /// The same by `follow_pointer()`.
    following: bool,
    /// How often the client with the pointer was told where it is, by either of them, since the
    /// user did something or the pointer came from another client. From `MAX_TOLD` on it is only
    /// told when the pointer gets to another surface.
    pub told_at_rest: u32,
    /// The client `told_at_rest` is about.
    told_client: Option<ClientId>,
    /// The buttons that are down. A set, so that a press or release that is reported twice
    /// or not at all cannot leave a move or resize going forever.
    buttons_down: HashSet<u32>,
    /// The toplevel that got the press the buttons that are down began with, be it in a
    /// popup or a subsurface. Only this one can be moved or resized by its client.
    pressed_toplevel: Option<u32>,
    /// The serial and the button of that press if a menu of the same client had a grab, which
    /// then has no grab of its own: see `detach_press()`. Until the button is up, or the press
    /// becomes a move or resize.
    menu_press: Option<(Serial, u32)>,
    /// The serial of that press, in a menu or not, for as long: see `press_named_by()`.
    press_serial: Option<Serial>,
    /// Who may open a menu because of the pointer.
    used_with_pointer: crate::popups::UsedWithPointer,
    /// The toplevel the pointer was taken from for a move or resize, until the pointer is
    /// reported anywhere again.
    pointer_taken_from: Option<u32>,
    /// The pointer was last reported to a toplevel that is minimized, hidden or refused.
    pointer_on_hidden: bool,
    /// The keyboard was taken from a text field for a moment, see `leave_ungrabbed_popups()`.
    interrupted_field: Option<InterruptedField>,
    /// What the client that has the pointer is told once it reads again.
    held_pointer: Option<HeldPointer>,
    /// The surface that was last told about the drag that is going on.
    drag_over: Option<WlSurface>,
    /// Where the last drag began, and its client.
    drag_origin: Option<DragOrigin>,
    /// What is dragged is about to be dropped, and its target has to know where.
    dropping: bool,
    /// A drag was given up while a button was down, see [`State::give_up_drag()`]. Until all
    /// buttons are up, no client gets the pointer.
    drag_given_up: bool,
    /// The press of Escape that gave up a drag went to no client, so neither does what follows of
    /// that key until it is up.
    escape_kept: bool,
    /// The client that was scrolled last, and what is left in either direction of what it was to
    /// be told in 120ths of a notch, which are whole.
    scrolled: (Option<ClientId>, [f32; 2]),

    toplevels: Vec<ToplevelEntry>,
    next_id: u32,
    /// The `ToplevelEntry::appeared` of the next toplevel that appears.
    next_appearance: u64,
    /// Contents of every surface that has a buffer.
    images: HashMap<ObjectId, (Source, Image)>,
    /// Surfaces that were committed and whose images are still those from before, in the
    /// order of their first commit, and which of them still exist.
    committed: (Vec<WlSurface>, HashSet<ObjectId>),
    /// The memory the copies of shm buffers take.
    shm_memory: ShmMemory,
    /// How much all of them together may take.
    shm_memory_limit: usize,
    /// Surfaces whose buffer is not shown, and why. Those that did not fit into the limit
    /// are tried again when there is room.
    refused: HashMap<ObjectId, (WlSurface, RefusalReason)>,
    /// Surfaces with a buffer on the GPU that is not shown for another reason: it got no texture, or
    /// is in NV12 and could not be converted. The UI is told no reason, and only another commit helps.
    unshown: HashSet<ObjectId>,
    /// Surfaces with a buffer on the GPU that show nothing because Slint has stopped to render. They
    /// are looked at again when it renders again, and are in here until they have an image.
    lost: HashMap<ObjectId, WlSurface>,
    /// The toplevels with surfaces that may count differently now for the size of their window, see
    /// [`State::measure_again`].
    to_measure: HashSet<u32>,
    /// The toplevels in which subsurfaces have committed since they were measured, see
    /// [`State::measure_noted`].
    unmeasured: HashSet<u32>,
    /// The same for the clients that have destroyed a surface or taken one out of its window.
    removed_from: HashSet<ClientId>,
    /// How many subsurfaces were looked at to measure windows.
    #[cfg(test)]
    looked_at: std::cell::Cell<usize>,
    /// There is more room for shm buffers than there was.
    shm_freed: bool,
    /// How much memory the buffers on the GPU may take, at four bytes per pixel.
    gpu_memory_limit: usize,
    /// There is more room for copies of buffers on the GPU than there was.
    gpu_freed: bool,
    /// Toplevels the UI has to be updated about.
    dirty: HashSet<u32>,
    /// All toplevels are to be taken for `dirty`.
    all_dirty: bool,
    /// Events waiting to be delivered to the UI, filled by [`State::queue`].
    pub events: Vec<QueuedEvent>,
    /// A handler has been set. Until then only what is current is kept of the events.
    pub has_handler: bool,
}

impl State {
    pub fn new(display_handle: DisplayHandle) -> Self {
        let dh = &display_handle;
        // Clients are told the globals in the order they are created in, and some toolkits set
        // up a seat as soon as they are told about it, with what they know by then. So what
        // hands out an object per seat comes before the seat: EFL 1.27 makes a data device
        // only if it knows the manager already, and has no clipboard and no drag and drop
        // otherwise. GTK and Qt cope with either order.
        let data_device_state = DataDeviceState::new::<State>(dh);
        let primary_selection_state = PrimarySelectionState::new::<State>(dh);
        let text_inputs = TextInputs::new(dh);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "seat0");
        // Without a usable xkb installation there is still a pointer. Without the directory
        // of the XKB data there is no context, which neither smithay nor xkbcommon-rs check.
        let has_context = !xkb::Context::new(xkb::CONTEXT_NO_FLAGS).get_raw_ptr().is_null();
        let keymap = if has_context && seat.add_keyboard(XkbConfig::default(), 400, 25).is_ok() {
            Keymap::new()
        } else {
            report!(
                "slint-wayland-compositor: no keyboard layout could be loaded, clients get no keyboard; \
                 check that the XKB data (xkeyboard-config) is installed and that files can be opened"
            );
            None
        };
        seat.add_pointer();

        let output = Output::new(
            "slint-0".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Slint".into(),
                model: "Window".into(),
            },
        );
        let _global = output.create_global::<State>(dh);
        // GTK 4.14 takes the scale of an output for 1 without xdg-output. No toolkit that was
        // tried depends on its place here: next to the output, which a client then knows by the
        // time it is told of the manager. The manager hands out nothing per seat.
        objects::xdg_output::create_global(dh);

        let mut state = Self {
            clients: Vec::new(),
            start: Instant::now(),
            compositor_states: compositor_states(dh),
            surface_list: 0,
            // Without the window menu, which nobody would show.
            xdg_shell_state: XdgShellState::new_with_capabilities::<State>(
                dh,
                [
                    xdg_toplevel::WmCapabilities::Fullscreen,
                    xdg_toplevel::WmCapabilities::Maximize,
                    xdg_toplevel::WmCapabilities::Minimize,
                ],
            ),
            xdg_decoration_state: XdgDecorationState::new::<State>(dh),
            activation: Activation::new(dh),
            cursor_shape_state: CursorShapeManagerState::new::<State>(dh),
            fractional_scale_state: FractionalScaleManagerState::new::<State>(dh),
            viewporter_state: ViewporterState::new::<State>(dh),
            single_pixel_buffer_state: SinglePixelBufferState::new::<State>(dh),
            idle: IdleInhibit::new(dh),
            primary_selection_state,
            // With the format NV12 gets to smithay as, which `crate::requests` does not list.
            shm_state: ShmState::new::<State>(dh, SHM_FORMATS.into_iter().chain([crate::buffer::nv12_shm::STAND_IN])),
            nv12_in_shm: false,
            shm_pools: ShmPools::default(),
            data_device_state,
            selection_sources: Default::default(),
            gone_devices: Default::default(),
            seat_state,
            regions: Regions::default(),
            popups: PopupManager::default(),
            known_popups: Default::default(),
            seat,
            output,
            output_size: (1920, 1080),
            scale: 1.0,
            cursor: CursorImageStatus::default_named(),
            cursor_changed: false,
            told_drag_cursor: None,
            cursor_frame: FrameWait::default(),
            follows_rendering: false,
            resize: None,
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            withdrawn_globals: Vec::new(),
            dmabuf_is_immediate: false,
            dmabuf_feedback: None,
            dmabufs_reported: None,
            nv12_in_dmabufs: Err("Slint has not started to render".into()),
            nv12_reported: None,
            importer: None,
            gpu_unavailable: Some(Self::NOT_TOLD_OF_RENDERING.into()),
            rendering: false,
            pending_imports: Vec::new(),
            gpu_buffers: HashMap::new(),
            dead_buffers: Vec::new(),
            waiting_buffers: WaitingBuffers::default(),
            applies_waiting: false,
            needs_redraw: false,
            keymap,
            pressed_keys: HashMap::new(),
            pressed_with: HashMap::new(),
            borrowed: None,
            gone_presses: HashSet::new(),
            text_inputs,
            item_positions: HashMap::new(),
            item_stacking: HashMap::new(),
            activation_order: Vec::new(),
            destroyed_active: None,
            destroyed_parent: None,
            dragging: false,
            offers: Default::default(),
            drag_icon: None,
            drag_icon_frame: FrameWait::default(),
            kept_from_drag: None,
            presentation: Presentation::new(dh),
            fifo: Fifo::new(dh),
            drag_changed: false,
            drag_started: false,
            told_drag_position: None,
            pointer_position: None,
            pointer_over: None,
            pointer_stays_on_item: false,
            pointer_origins: [None, None],
            look_under_pointer: false,
            window_changed: false,
            button_outlives_window: false,
            at_rest: false,
            following: false,
            told_at_rest: 0,
            told_client: None,
            buttons_down: HashSet::new(),
            pressed_toplevel: None,
            menu_press: None,
            press_serial: None,
            used_with_pointer: Default::default(),
            pointer_taken_from: None,
            pointer_on_hidden: false,
            interrupted_field: None,
            held_pointer: None,
            drag_over: None,
            drag_origin: None,
            dropping: false,
            drag_given_up: false,
            escape_kept: false,
            scrolled: (None, [0.0; 2]),
            toplevels: Vec::new(),
            next_id: 1,
            next_appearance: 0,
            images: HashMap::new(),
            committed: Default::default(),
            shm_memory: ShmMemory::default(),
            shm_memory_limit: DEFAULT_SHM_MEMORY_LIMIT,
            refused: HashMap::new(),
            unshown: HashSet::new(),
            lost: HashMap::new(),
            to_measure: HashSet::new(),
            unmeasured: HashSet::new(),
            removed_from: HashSet::new(),
            #[cfg(test)]
            looked_at: Default::default(),
            shm_freed: false,
            gpu_memory_limit: crate::gpu::DEFAULT_GPU_MEMORY_LIMIT,
            gpu_freed: false,
            dirty: HashSet::new(),
            all_dirty: false,
            events: Vec::new(),
            has_handler: false,
            display_handle,
        };
        state.update_output();
        state
    }

    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn entry(&self, id: u32) -> Option<&ToplevelEntry> {
        self.toplevels.iter().find(|t| t.id == id)
    }

    /// Checks all toplevels of the client that has this object, see [`limit_configures`]. What a
    /// client asks for one of them can lead to a configure of another: when a toplevel is
    /// minimized, activated or closed, another one becomes or was the active one.
    ///
    /// This is for request handlers. With libwayland-server, a client that is ended elsewhere
    /// only goes with its next request.
    pub fn limit_configures_of_client(&self, object: &ObjectId) {
        for entry in self.toplevels.iter().filter(|t| t.surface().id().same_client_as(object)) {
            limit_configures(&self.display_handle, entry.surface());
        }
    }

    /// The toplevel a surface belongs to, be it as subsurface or through a popup.
    pub fn toplevel_of(&self, surface: &WlSurface) -> Option<u32> {
        let mut root = root_surface(surface);
        if let Some(popup) = self.popups.find_popup(&root) {
            root = find_popup_root_surface(&popup).ok()?;
        }
        self.toplevels.iter().find(|t| *t.surface() == root).map(|t| t.id)
    }

    /// The same for what is asked with every commit and for every surface that is converted:
    /// `PopupManager::find_popup()` copies the list of all popups of all clients. This also finds the
    /// toplevel of a popup that was closed and that its client has not destroyed yet.
    fn toplevel_around(&self, surface: &WlSurface) -> Option<u32> {
        let mut root = root_surface(surface);
        // This ends: `popups::check_new()` lets no popup be in itself.
        while get_role(&root) == Some(XDG_POPUP_ROLE) {
            // One that is destroyed has none.
            root = with_popup_data(&root, |popup| popup.parent.clone()).flatten()?;
        }
        self.toplevels.iter().find(|t| *t.surface() == root).map(|t| t.id)
    }

    /// Has the window a surface is in measured anew, if that is a toplevel. Without a window geometry
    /// it is as large as all of its surfaces, and desynchronized ones move and change without a commit
    /// of the window. Those that are not shown are left out, see [`State::counts`].
    ///
    /// For the window itself this is done at once, as `keep_size()` goes by the size. A subsurface only
    /// has it noted: all surfaces are looked at, and all of them can commit in one turn.
    /// [`State::measure_noted`] has to come before anything else asks for the size.
    pub fn update_bounds(&mut self, surface: &WlSurface) {
        let root = root_surface(surface);
        let Some(index) = self.toplevels.iter().position(|t| *t.surface() == root) else { return };
        if root == *surface {
            self.measure(index);
        } else {
            self.unmeasured.insert(self.toplevels[index].id);
        }
    }

    fn measure(&mut self, index: usize) {
        let entry = &self.toplevels[index];
        self.unmeasured.remove(&entry.id);
        let bounds = crate::popup_order::counted_bounds(entry.surface(), |surface, states| {
            #[cfg(test)]
            self.looked_at.set(self.looked_at.get() + 1);
            self.counts(surface, states)
        });
        self.toplevels[index].window.set_bounds(bounds);
    }

    /// Measures the windows once each in which subsurfaces have committed since, and those of the
    /// clients that have destroyed a surface or a subsurface. Which window that was in cannot be told
    /// anymore. The client has changed the size itself, so unlike in `measure_again()` it is left to
    /// `keep_size()` to see that with the next commit of the window.
    ///
    /// `refresh()` and `before_rendering()` do this before they look at anything. A request handler
    /// that goes by the size or the place of a window has to call it, too.
    #[allow(clippy::mutable_key_type)] // neither the hash nor `==` of an id read what can change
    fn measure_noted(&mut self) {
        let (noted, clients) = (std::mem::take(&mut self.unmeasured), std::mem::take(&mut self.removed_from));
        if noted.is_empty() && clients.is_empty() {
            return;
        }
        for index in 0..self.toplevels.len() {
            let entry = &self.toplevels[index];
            let id = entry.id;
            let is_of_them = entry.surface().client().is_some_and(|client| clients.contains(&client.id()));
            if !noted.contains(&id) && !is_of_them {
                continue;
            }
            // A popup without a window geometry begins somewhere else once a subsurface in it is gone,
            // which the size of the window does not tell.
            self.look_under_pointer |= is_of_them && self.pointer_over.is_some_and(|(over, ..)| over == id);
            let before = entry.window.geometry();
            self.measure(index);
            if self.toplevels[index].window.geometry() != before {
                self.dirty.insert(id);
                // The pointer is told relative to where the window begins.
                self.look_under_pointer |= self.pointer_over.is_some_and(|(over, ..)| over == id);
            }
        }
    }

    /// Whether a subsurface counts for the size of its window or popup, and for where that begins:
    /// if it is shown, or is about to be. Of a buffer that was just committed that is an estimate, as
    /// it is converted only later, but the size is needed with the commit (`keep_size()`). One that
    /// waits for its texture counts from the start, or the window would change its size again with
    /// the next frame, but not if the buffer before was not shown: this one may well not be, either.
    /// One that no commit of its parent has placed yet does not count, whatever it has.
    fn counts(&self, surface: &WlSurface, states: &SurfaceData) -> bool {
        if !uncommitted::is_placed(states) {
            return false;
        }
        let id = surface.id();
        if !self.committed.1.contains(&id) {
            return self.waits_for_texture(surface) || self.images.contains_key(&id);
        }
        let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else { return false };
        let data = data.lock().unwrap();
        let Some(buffer) = data.buffer() else { return false };
        match buffer_type(buffer) {
            Some(BufferType::Shm) => {
                let size = shm_layout(&data).and_then(|layout| layout.bytes()).filter(|_| is_small_enough(buffer));
                // Others may be about to need less, as with the same commit, so what they take now says
                // little. One that is refused after all is taken out by `measure_again()`, and
                // `settle_size()` puts the size that is asked for right. If it was refused before, it may
                // well be again.
                let others = if self.refused.contains_key(&id) { self.shm_memory.of_others(surface) } else { 0 };
                size.is_some_and(|size| others.saturating_add(size) <= self.shm_memory_limit)
            }
            Some(BufferType::SinglePixel) => true,
            _ => self.importer.is_some() && !self.cannot_be_seen(surface),
        }
    }

    /// Measures the windows anew in which a surface is shown now that was not, or the other way
    /// round. No client has changed its size by that, so `keep_size()` must not take it for one that
    /// did with the next commit.
    ///
    /// `after_commit` says that this is about what was just committed: the size from before is then
    /// an estimate that was wrong.
    fn measure_again(&mut self, after_commit: bool) {
        for id in std::mem::take(&mut self.to_measure) {
            let Some(entry) = self.entry(id) else { continue };
            let (surface, before) = (entry.surface().clone(), entry.window.geometry());
            self.update_bounds(&surface);
            let Some(entry) = self.toplevels.iter_mut().find(|t| t.id == id) else { continue };
            let now = entry.window.geometry();
            if now == before {
                continue;
            }
            if entry.drawn == before.size {
                entry.drawn = now.size;
            }
            if after_commit {
                entry.correct_size(before.size, now.size);
                if let Some(grab) = self.resize.as_mut().filter(|grab| grab.id == id) {
                    if grab.initial_size == before.size {
                        grab.initial_size = now.size;
                    }
                }
            }
            self.dirty.insert(id);
            // The pointer is told relative to where the window begins.
            self.look_under_pointer |= self.pointer_over.is_some_and(|(over, ..)| over == id);
        }
    }

    /// Notes that a client has destroyed a surface or the role of a subsurface, which may have made
    /// one of its windows smaller without a commit.
    pub fn surface_removed(&mut self, client: ClientId) {
        self.removed_from.insert(client);
    }

    /// Lets go of what a surface and its subsurfaces show, as it was taken out of its window, or got
    /// a parent that has not committed yet: a surface without a role can have content already. It is
    /// not to be shown before a parent commits, and gets its image anew then.
    /// smithay applies no commit of such a surface, so its client could not free what the image takes
    /// by taking the content away. The surface keeps its buffer, and so the texture of one on the GPU
    /// stays (`gpu_buffers`): the UI may still have it, and the content of a driver's buffer that is
    /// destroyed could not be had again.
    ///
    /// This is called while the objects of a client are destroyed: nothing can be sent to it.
    pub fn taken_out(&mut self, surface: &WlSurface) {
        let mut below = vec![surface.clone()];
        while let Some(surface) = below.pop() {
            below.extend(get_children(&surface));
            let id = surface.id();
            self.shm_freed |= self.shm_memory.remove(&surface);
            // It can be that of a buffer before the one the surface has now, which is kept for nobody
            // else if its client has destroyed it.
            let on_gpu = self.images.remove(&id).is_some_and(|(source, _)| source.gpu.is_some());
            self.needs_redraw |= on_gpu && !self.dead_buffers.is_empty();
            self.forget_unused_copies(&id);
        }
    }

    /// Measures again what was just converted or got its texture, and has the sizes that clients are
    /// asked for follow, except for windows with surfaces that still wait for either.
    fn settle_sizes(&mut self) {
        self.measure_again(true);
        let settled = |entry: &&ToplevelEntry| entry.taken.is_some() && !entry.holds_pictures;
        let mut settled: Vec<u32> = self.toplevels.iter().filter(settled).map(|entry| entry.id).collect();
        if settled.is_empty() {
            return;
        }
        let waiting: HashSet<u32> = self.pending_imports.iter().filter_map(|s| self.toplevel_of(s)).collect();
        settled.retain(|id| !waiting.contains(id));
        for entry in self.toplevels.iter_mut().filter(|entry| settled.contains(&entry.id)) {
            entry.settle_size();
        }
    }

    /// Where a popup is to be, relative to the window geometry of its parent. If the UI told where
    /// the toplevel is, the popup is kept within the output in the ways its client allows.
    fn place_popup(&self, surface: &PopupSurface, positioner: PositionerState) -> Rectangle<i32, Logical> {
        let popup = PopupKind::Xdg(surface.clone());
        // This has to come first: get_popup_toplevel_coords() panics where this is an error, which
        // is when a popup further up has no parent.
        let root = find_popup_root_surface(&popup).ok();
        // One that is hidden has no item. The position is from before, and the UI may place it anew.
        let toplevel = root.and_then(|root| self.toplevels.iter().find(|t| t.announced && *t.surface() == root));
        let Some(&(x, y)) = toplevel.and_then(|toplevel| self.item_positions.get(&toplevel.id)) else {
            return positioner.get_geometry();
        };
        // The item is where the window geometry is. The limit is for the sums here and in smithay:
        // a popup that is moved back to the output can get as far from its parent as that is from
        // the output. With parents that are moved in turn, this could double with every level.
        let parent = get_popup_toplevel_coords(&popup);
        let limit = f64::from(crate::MAX_SIZE);
        let from_parent = |item: f32, parent: i32| -(f64::from(item) + f64::from(parent)).round().clamp(-limit, limit);
        let origin = Point::from((from_parent(x, parent.x) as i32, from_parent(y, parent.y) as i32));
        positioner.get_unconstrained_geometry(Rectangle::new(origin, self.output_size.into()))
    }

    /// Queues an event for the UI.
    ///
    /// Until there is a handler, nothing takes the events, and each frame of a client would
    /// stay in memory with its [`Event::ToplevelChanged`]. What a new event outdates is
    /// dropped therefore. Nobody has been told anything yet, so a toplevel that is gone needs
    /// no [`Event::ToplevelRemoved`]. With a handler, nothing is dropped: events that are
    /// queued while it runs are all for it to get.
    fn queue(&mut self, event: Event) {
        self.queue_with_surfaces(QueuedEvent { event, surfaces: Vec::new() });
    }

    fn queue_with_surfaces(&mut self, event: QueuedEvent) {
        if self.has_handler {
            return self.events.push(event);
        }
        // Takes the place of the queued event that matches, or goes to the end.
        let in_place =
            |events: &mut Vec<QueuedEvent>, event: QueuedEvent, matches: &dyn Fn(&Event) -> bool| match events
                .iter_mut()
                .find(|queued| matches(&queued.event))
            {
                Some(queued) => *queued = event,
                None => events.push(event),
            };
        match &event.event {
            // In its place, so that toplevels stay in the order they appeared in, ahead of
            // what names them.
            Event::ToplevelChanged(new) => {
                let id = new.id;
                return in_place(
                    &mut self.events,
                    event,
                    &|queued| matches!(queued, Event::ToplevelChanged(old) if old.id == id),
                );
            }
            Event::ToplevelRemoved(id) => {
                return self
                    .events
                    .retain(|queued| !matches!(&queued.event, Event::ToplevelChanged(old) if old.id == *id));
            }
            // In its place, so that it stays ahead of where the drag is.
            Event::DragChanged { active, .. } => {
                if !active {
                    self.events.retain(|queued| !matches!(&queued.event, Event::DragMoved { .. }));
                }
                return in_place(&mut self.events, event, &|queued| matches!(queued, Event::DragChanged { .. }));
            }
            // These tell how something is now. The last one goes to the end, after whatever
            // toplevel it names.
            Event::CursorChanged(_)
            | Event::IdleInhibitedChanged(_)
            | Event::TextInputChanged(_)
            | Event::InputMethodConnectedChanged(_)
            | Event::DragMoved { .. } => {
                let kind = std::mem::discriminant(&event.event);
                self.events.retain(|queued| std::mem::discriminant(&queued.event) != kind);
            }
            // This tells what happened. Clients can have it happen without end, so the same
            // one is kept once, and of different ones only the latest.
            Event::BufferRefused(new) => {
                let new = *new;
                self.events.retain(|queued| !matches!(&queued.event, Event::BufferRefused(old) if *old == new));
                let refusals =
                    self.events.iter().filter(|queued| matches!(&queued.event, Event::BufferRefused(_))).count();
                if refusals >= MAX_KEPT_REFUSALS {
                    if let Some(oldest) = self.events.iter().position(|q| matches!(&q.event, Event::BufferRefused(_))) {
                        self.events.remove(oldest);
                    }
                }
            }
        }
        self.events.push(event);
    }

    /// Has the next `refresh()` look at all toplevels. A client can cause this any number of times in
    /// one go, so it must not take longer with more toplevels.
    pub fn mark_all_dirty(&mut self) {
        self.all_dirty = true;
    }

    /// Queues events that tell how everything is, for a UI that was just bound: it would not
    /// learn about what does not change. Refused buffers are left out, as they are only
    /// reported, which was done when it happened.
    pub fn tell_everything(&mut self) {
        self.mark_all_dirty();
        self.cursor_changed = true;
        self.drag_changed = true;
        // It gets as long to answer, and to save the size from before, as the one before had.
        for entry in &mut self.toplevels {
            entry.unanswered = entry.unanswered.map(|_| false);
            entry.size_before_filling = entry.size_before_filling.map(|(size, _)| (size, false));
        }
        self.refresh();
        if self.dragging {
            self.tell_drag_position();
        }
        // `refresh()` tells these only when they change.
        self.queue(Event::IdleInhibitedChanged(self.idle.inhibited()));
        let interrupted = self.interrupted_field.as_ref().map(|field| field.before);
        self.queue(Event::TextInputChanged(interrupted.unwrap_or(self.text_inputs.told())));
        self.queue(Event::InputMethodConnectedChanged(self.text_inputs.input_method.connected()));
    }

    /// Sizes the output clients see, which they use to size maximized or fullscreen content.
    pub fn set_output_size(&mut self, width: i32, height: i32) {
        // The one place every way to set the size comes through.
        let size = (width.clamp(1, crate::MAX_SIZE), height.clamp(1, crate::MAX_SIZE));
        if size != self.output_size {
            self.output_size = size;
            self.update_output();
        }
    }

    /// Sets the size and the scale of a window in one go. With one after the other, clients would
    /// be told the new size along with the old scale first, as that of a screen that never was.
    pub fn set_output(&mut self, width: i32, height: i32, scale: f64) {
        let (size, told_scale) = (self.output_size, self.scale);
        // Told by `set_output_scale()` if the scale changes, and below otherwise.
        self.output_size = (width.clamp(1, crate::MAX_SIZE), height.clamp(1, crate::MAX_SIZE));
        self.set_output_scale(scale);
        if self.scale == told_scale && self.output_size != size {
            self.update_output();
        }
    }

    /// Sets how many pixels of a buffer make up a logical pixel, which is what clients
    /// draw for. Sizes and positions stay logical everywhere.
    pub fn set_output_scale(&mut self, scale: f64) {
        let scale = if scale.is_finite() { scale.clamp(0.5, 8.0) } else { 1.0 };
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        self.update_output();
        for surface in self.all_root_surfaces() {
            self.send_scale(&surface);
        }
        // The sizes of views, the cursor and the icon of a drag depend on the scale, see
        // shown_size().
        self.mark_all_dirty();
        self.cursor_changed = true;
        self.drag_changed |= self.drag_icon.is_some();
        self.look_at_copies();
    }

    /// Has the surfaces looked at again whose image is a copy, as if they had been committed: it is
    /// drawn for the scale of the output, and the client may be paused.
    fn look_at_copies(&mut self) {
        let Self { images, committed: (surfaces, known), display_handle, .. } = self;
        for (id, _) in images.iter().filter(|(_, (source, _))| source.drawn.is_some()) {
            let Ok(surface) = WlSurface::from_id(display_handle, id.clone()) else { continue };
            if known.insert(id.clone()) {
                surfaces.push(surface);
            }
        }
    }

    fn update_output(&mut self) {
        // The mode is in pixels, the size the UI gives in logical pixels.
        let (width, height) = self.output_size;
        let pixels = |length: i32| ((length as f64 * self.scale).round() as i32).max(1);
        let mode = Mode { size: (pixels(width), pixels(height)).into(), refresh: 60_000 };
        let scale =
            if self.scale.fract() == 0.0 { Scale::Integer(self.scale as i32) } else { Scale::Fractional(self.scale) };
        let previous = self.output.current_mode().filter(|previous| *previous != mode);
        let scale_changes = self.output.current_scale().fractional_scale() != self.scale;
        // First, as smithay ends what follows with wl_output.done.
        objects::xdg_output::tell_size(&self.output, width, height);
        // No transform and no location: smithay would send wl_output.geometry again for them, over
        // which SDL 2.30 crashes. The output starts with the ones it keeps.
        self.output.change_current_state(Some(mode), None, Some(scale), None);
        // Again after the mode, which GTK 3 takes for the size otherwise, see `xdg_output`.
        if scale_changes || self.scale.fract() != 0.0 {
            objects::xdg_output::tell_size_again(&self.output);
        }
        self.output.set_preferred(mode);
        // There is one mode, the one of the window.
        if let Some(previous) = previous {
            self.output.delete_mode(previous);
        }
    }

    /// The surfaces at the root of everything that is shown: toplevels, popups, the cursor,
    /// the icon of a drag.
    fn all_root_surfaces(&self) -> Vec<WlSurface> {
        let mut surfaces = Vec::new();
        for entry in &self.toplevels {
            surfaces.push(entry.surface().clone());
            surfaces
                .extend(PopupManager::popups_for_surface(entry.surface()).map(|(popup, _)| popup.wl_surface().clone()));
        }
        if let CursorImageStatus::Surface(surface) = &self.cursor {
            surfaces.push(surface.clone());
        }
        if let Some((surface, _)) = &self.drag_icon {
            surfaces.push(surface.clone());
        }
        surfaces
    }

    /// Tells the surfaces of a tree which scale to draw for, in the ways they understand.
    fn send_scale(&self, surface: &WlSurface) {
        let scale = self.scale;
        // A surface that lost its role can still be committed, but is not on the output.
        let on_output =
            self.toplevel_around(surface).is_some() || self.is_cursor(surface) || self.is_drag_icon(surface);
        // SDL 2 takes a window that enters before it has content for one that is full screen
        // already, and does not ask for that. GTK 3 then drops a size it was about to take and
        // opens at 200x200; going by traces, it takes the early enter for a configure.
        let empty_window = Some(surface).filter(|surface| {
            self.toplevels.iter().any(|entry| entry.surface() == *surface)
                && !with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false)
        });
        with_surface_tree_upward(
            surface,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |surface, states, _| {
                // Some clients go by the scale of the outputs each surface is on.
                if on_output && empty_window != Some(surface) {
                    self.output.enter(surface);
                }
                send_surface_state(surface, states, scale.ceil() as i32, Transform::Normal);
                with_fractional_scale(states, |fractional| fractional.set_preferred_scale(scale));
            },
            |_, _, _| true,
        );
    }

    /// Takes the surfaces of a tree off the output, which would otherwise remember them until
    /// it changes.
    fn leave_output(&self, surface: &WlSurface) {
        with_surface_tree_upward(
            surface,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |surface, _, _| self.output.leave(surface),
            |_, _, _| true,
        );
    }

    /// What tells the user whether what is dragged can be dropped where it is. No client can show
    /// that, as none has the pointer during a drag. A drag without a source is left to its client,
    /// which alone knows where it can go.
    fn drag_cursor(&self) -> Option<&'static str> {
        let action = self.offers.drop_action()?;
        Some(match action {
            DndAction::Copy | DndAction::Ask => "copy",
            DndAction::Move => "grabbing",
            _ => "no-drop",
        })
    }

    /// What the pointer is to look like while it is over a toplevel, or while something is dragged.
    fn describe_cursor(&self) -> Cursor {
        if let Some(name) = self.drag_cursor() {
            return Cursor::Named(name);
        }
        match &self.cursor {
            CursorImageStatus::Hidden => Cursor::Hidden,
            CursorImageStatus::Named(icon) => Cursor::Named(icon.name()),
            CursorImageStatus::Surface(surface) => {
                let Some(shown @ (_, image)) = self.images.get(&surface.id()) else {
                    // A picture that is not shown must not take the pointer away.
                    let unseen = self.is_out_of_sight(surface);
                    return if unseen { Cursor::Named("default") } else { Cursor::Hidden };
                };
                with_states(surface, |states| {
                    let hotspot = states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .map(|data| data.lock().unwrap().hotspot)
                        .unwrap_or_default();
                    let (width, height) = self.surface_shown_size(states, shown).unwrap_or_default();
                    Cursor::Image {
                        image: image.clone(),
                        hotspot_x: hotspot.x as f32,
                        hotspot_y: hotspot.y as f32,
                        width,
                        height,
                    }
                })
            }
        }
    }

    fn is_cursor(&self, surface: &WlSurface) -> bool {
        matches!(&self.cursor, CursorImageStatus::Surface(cursor) if cursor == surface)
    }

    /// What follows the pointer while something is dragged. Nothing while the surface has
    /// no buffer, or one that is not shown.
    fn describe_drag_icon(&self) -> Option<DragIcon> {
        let (surface, offset) = self.drag_icon.as_ref()?;
        let shown @ (_, image) = self.images.get(&surface.id())?;
        let (width, height) = with_states(surface, |states| self.surface_shown_size(states, shown))?;
        Some(DragIcon { image: image.clone(), offset_x: offset.x as f32, offset_y: offset.y as f32, width, height })
    }

    fn is_drag_icon(&self, surface: &WlSurface) -> bool {
        self.drag_icon.as_ref().is_some_and(|(icon, _)| icon == surface)
    }

    /// Moves the hotspot of the cursor by the offset the client gave with its last commit.
    fn commit_cursor(&mut self, surface: &WlSurface) {
        if !self.is_cursor(surface) {
            return;
        }
        self.cursor_changed = true;
        with_states(surface, |states| {
            let delta = states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take();
            if let (Some(delta), Some(data)) = (delta, states.data_map.get::<CursorImageSurfaceData>()) {
                let hotspot = &mut data.lock().unwrap().hotspot;
                hotspot.x = hotspot.x.saturating_sub(delta.x);
                hotspot.y = hotspot.y.saturating_sub(delta.y);
            }
        });
    }

    /// Moves the icon of a drag by what the client asked for with its last commit.
    fn commit_drag_icon(&mut self, surface: &WlSurface) {
        let Some((_, offset)) = self.drag_icon.as_mut().filter(|(icon, _)| icon == surface) else { return };
        let delta = with_states(surface, |states| {
            states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take().unwrap_or_default()
        });
        offset.x = offset.x.saturating_add(delta.x);
        offset.y = offset.y.saturating_add(delta.y);
        self.drag_changed = true;
    }

    /// Turns everything that changed since the last call into events for the UI.
    pub fn refresh(&mut self) {
        // Before anything looks at what the surfaces show.
        self.apply_released();
        self.measure_noted();
        // Before anything else asks for the pointer.
        self.end_what_lost_its_source();
        self.popups.cleanup();
        self.follow_destroyed();
        self.end_grab_without_popup();
        // First of all, as the rest goes by what has an image.
        self.convert_committed();
        self.follow_pointer();
        self.follow_activation();
        if std::mem::take(&mut self.shm_freed) | std::mem::take(&mut self.gpu_freed) {
            self.retry_refused();
            // What is shown again may be under the pointer.
            self.follow_pointer();
        }
        // Before the cursor is told, which changes when the pointer is taken from a window.
        self.leave_what_is_refused();
        // Compared here, as much can change it: the target, its answers and the end of the drag,
        // after which the cursor of the client under the pointer is back.
        let drag_cursor = self.drag_cursor();
        self.cursor_changed |= std::mem::replace(&mut self.told_drag_cursor, drag_cursor) != drag_cursor;
        if std::mem::take(&mut self.cursor_changed) {
            self.queue(Event::CursorChanged(self.describe_cursor()));
        }
        if std::mem::take(&mut self.drag_changed) {
            self.queue(Event::DragChanged { active: self.dragging, icon: self.describe_drag_icon() });
        }
        if std::mem::take(&mut self.drag_started) && self.dragging {
            // The pointer may not move for a while.
            self.tell_drag_position();
        }
        if std::mem::take(&mut self.all_dirty) {
            self.dirty.extend(self.toplevels.iter().map(|t| t.id));
        }
        let mut dirty: Vec<u32> = self.dirty.drain().collect();
        // In the order they appeared in, which `tell_everything()` has to keep. Those that
        // appear now come last, in the order they were made.
        // Ids start over at some point, so it is the place in the list that tells which was made first.
        dirty.sort_by_cached_key(|&id| {
            let index = self.toplevels.iter().position(|t| t.id == id);
            let entry = index.map(|index| &self.toplevels[index]).filter(|entry| entry.announced);
            (entry.map_or(u64::MAX, |entry| entry.appeared), index)
        });
        for id in dirty {
            let Some(index) = self.toplevels.iter().position(|t| t.id == id) else { continue };
            let mapped = self.images.contains_key(&self.toplevels[index].surface().id());
            if mapped {
                let (info, surfaces) = self.describe(&self.toplevels[index]);
                if !std::mem::replace(&mut self.toplevels[index].announced, true) {
                    self.toplevels[index].appeared = self.next_appearance;
                    self.next_appearance += 1;
                    // What its client asked for just before or along with its first content is
                    // for the UI to answer, too, which hears of it only now.
                    let entry = &mut self.toplevels[index];
                    let toplevel = entry.toplevel();
                    let pending = toplevel.is_initial_configure_sent() && toplevel.has_pending_changes();
                    if pending && (entry.maximized || entry.fullscreen) {
                        entry.unanswered = Some(false);
                    }
                }
                self.toplevels[index].told_views.clone_from(&surfaces);
                let entry = &mut self.toplevels[index];
                let area = (entry.window.geometry(), entry.told_size(), entry.minimized);
                self.window_changed |= entry.told_area.replace(area) != Some(area);
                self.queue_with_surfaces(QueuedEvent { event: Event::ToplevelChanged(info), surfaces });
            } else if std::mem::take(&mut self.toplevels[index].announced) {
                self.toplevels[index].told_area = None;
                self.window_changed = true;
                self.toplevels[index].told_views.clear();
                self.queue(Event::ToplevelRemoved(id));
            }
        }
        let inhibited = self.idle.surfaces().any(|surface| self.is_visible(surface));
        if let Some(inhibited) = self.idle.update(inhibited) {
            self.queue(Event::IdleInhibitedChanged(inhibited));
        }
        // What a text field is relative to changes without its client saying a word about it.
        let place = self.text_inputs.active().and_then(|(surface, _)| self.position_in_toplevel(surface));
        let change = self.text_inputs.changes(place);
        if let Some(text_input) = self.without_interruption(change) {
            self.queue(Event::TextInputChanged(text_input));
        }
        let input_method = self.text_inputs.input_method.connection_change();
        if let Some(connected) = input_method {
            self.queue(Event::InputMethodConnectedChanged(connected));
        }
        self.note_gone_driver_buffers();
        self.answer_without_content();
    }

    /// Tells toplevels that still have no content at the end of the turn what they asked to be. The
    /// UI does not know them, so nobody else answers, and a client may take the size it has been
    /// told by the end of its next round trip for that of its first content, as SDL 2 does. What is
    /// asked for along with the first content waits for the UI: it has content by now.
    fn answer_without_content(&mut self) {
        for entry in self.toplevels.iter_mut().filter(|entry| !entry.mapped) {
            entry.unanswered = None;
            // For a client that is behind, `send_frames()` does it.
            if entry.toplevel().is_initial_configure_sent() && !is_behind(entry.surface()) {
                entry.send_pending_configure(self.output_size);
            }
        }
    }

    /// Keys and the pointer must not go on into what cannot be seen, because its buffer is
    /// refused or cannot be shown, or because Slint has stopped to render: a window hands the focus
    /// on, like one that is minimized, and a menu is closed. A press, move or resize ends with the
    /// item that got it.
    ///
    /// Handing on the focus configures windows, and a client can have that again and again. It
    /// cannot be ended here, see [`State::limit_configures_of_client`]: its next commit is.
    fn leave_what_is_refused(&mut self) {
        let gone: Vec<u32> = self
            .toplevels
            .iter()
            // One that was activated while it waited for its first texture was never announced.
            .filter(|entry| (entry.announced || entry.is_active()) && self.is_out_of_sight(entry.surface()))
            .map(|entry| entry.id)
            .collect();
        for entry in self.toplevels.iter_mut().filter(|entry| gone.contains(&entry.id)) {
            entry.left_refused = true;
        }
        for &id in &gone {
            self.deactivate(id, None);
        }
        self.close_refused_menu();
        for id in gone {
            self.end_pointer_use(id);
        }
    }

    /// Whether the last buffer of a surface that was looked at is not shown, be it refused or not.
    fn cannot_be_seen(&self, surface: &WlSurface) -> bool {
        self.refused.contains_key(&surface.id()) || self.unshown.contains(&surface.id())
    }

    /// Whether nothing of a surface can be seen although it has a buffer: that is not shown, or was
    /// lost when Slint stopped to render. Not for one that waits for its first texture.
    fn is_out_of_sight(&self, surface: &WlSurface) -> bool {
        self.cannot_be_seen(surface) || self.lost.contains_key(&surface.id())
    }

    /// Closes the menu that has a grab if it cannot be seen, or what it is a menu of.
    fn close_refused_menu(&mut self) {
        if self.refused.is_empty() && self.unshown.is_empty() && self.lost.is_empty() {
            return;
        }
        let Some(popup) = self.open_menu() else { return };
        // From the menu that has the keyboard down to the window, until something cannot be seen.
        let Some(mut part) = popup.current_grab() else { return };
        while !self.is_out_of_sight(&part) {
            let parent = match self.popups.find_popup(&part) {
                Some(PopupKind::Xdg(menu)) => menu.get_parent_surface(),
                _ => None,
            };
            let Some(parent) = parent else { return };
            part = parent;
        }
        self.close_menu(popup);
    }

    /// Closes the menu that has a grab if this popup, whose client has just taken its content away,
    /// was the last of it that is shown. Until then the keyboard stays with the client.
    fn close_emptied_menu(&mut self, emptied: &WlSurface) {
        let Some(popup) = self.open_menu() else { return };
        // From the menu that has the keyboard down to the window.
        let mut part = popup.current_grab();
        let mut is_part = false;
        while let Some(PopupKind::Xdg(menu)) = part.as_ref().and_then(|surface| self.popups.find_popup(surface)) {
            if has_content(menu.wl_surface()) {
                return;
            }
            is_part |= menu.wl_surface() == emptied;
            part = menu.get_parent_surface();
        }
        if is_part {
            self.close_menu(popup);
        }
    }

    /// The grab of the menu that is open.
    fn open_menu(&self) -> Option<PopupGrab<State>> {
        let pointer = self.seat.get_pointer()?;
        pointer.with_grab(|_, grab| grab.downcast_ref::<PointerGrabOfPopup>()?.open_menu()).flatten()
    }

    fn close_menu(&mut self, mut popup: PopupGrab<State>) {
        // Before the menu is closed, so that keys that are down are released in there.
        self.end_keyboard_grab(&popup);
        popup.ungrab(PopupUngrabStrategy::All);
        let Some(pointer) = self.seat.get_pointer() else { return };
        if !self.keep_press() {
            let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
            pointer.unset_grab(self, serial, time);
        }
        pointer.frame(self);
        // Its views go with it, and the pointer may be on one of them.
        self.mark_all_dirty();
        self.look_under_pointer = true;
    }

    /// Whether a surface is on display: it has content, as has every surface it is a part
    /// of, and it belongs to a toplevel that is announced and not put aside.
    fn is_visible(&self, surface: &WlSurface) -> bool {
        let mut current = Some(surface.clone());
        while let Some(part) = current {
            if !self.images.contains_key(&part.id()) {
                return false;
            }
            current = get_parent(&part);
        }
        let entry = self.toplevel_of(surface).and_then(|id| self.entry(id));
        entry.is_some_and(|entry| entry.announced && !entry.minimized)
    }

    /// The toplevel that a toplevel's or popup's surface belongs to, and where the surface is
    /// relative to it.
    fn position_in_toplevel(&self, surface: &WlSurface) -> Option<(u32, Point<i32, Logical>)> {
        let entry = self.entry(self.toplevel_of(surface)?)?;
        if entry.surface() == surface {
            return Some((entry.id, Point::default() - entry.window.geometry().loc));
        }
        let (popup, location) =
            PopupManager::popups_for_surface(entry.surface()).find(|(popup, _)| popup.wl_surface() == surface)?;
        // The same as in describe(), which places what the popup shows.
        Some((entry.id, location - crate::popup_order::popup_geometry(&popup, |s, states| self.counts(s, states)).loc))
    }

    /// What the UI is told about a toplevel, and the surface of each of its views.
    fn describe(&self, entry: &ToplevelEntry) -> (Toplevel, Vec<ObjectId>) {
        let toplevel = entry.toplevel();
        let surface = toplevel.wl_surface();
        let geometry = entry.window.geometry();
        let told_size = entry.told_size();

        // Everything is positioned relative to the origin of the window geometry, so that
        // client side shadows end up outside of the item showing the toplevel.
        let (mut views, mut surfaces) = (Vec::new(), Vec::new());
        let mut add = |surface: &WlSurface, view| {
            views.push(view);
            surfaces.push(surface.id());
        };
        self.collect_views(surface, Point::default() - geometry.loc, false, &mut add);
        for (popup, location) in crate::popup_order::bottom_to_top(surface) {
            let origin = location - crate::popup_order::popup_geometry(&popup, |s, states| self.counts(s, states)).loc;
            self.collect_views(popup.wl_surface(), origin, true, &mut add);
        }
        let input = self.input_area(entry);

        let (title, app_id) = with_states(surface, |states| {
            let role = states
                .data_map
                .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                .map(|data| data.lock().unwrap());
            match role {
                Some(role) => (role.title.clone().unwrap_or_default(), role.app_id.clone().unwrap_or_default()),
                None => Default::default(),
            }
        });
        let current = toplevel.current_state();

        let told = Toplevel {
            id: entry.id,
            pid: entry.pid,
            title,
            app_id,
            width: told_size.w as f32,
            height: told_size.h as f32,
            activated: entry.is_active(),
            input_method: entry.input_method,
            server_decorated: current.decoration_mode == Some(DecorationMode::ServerSide),
            moving: entry.moving,
            maximized: entry.maximized,
            fullscreen: entry.fullscreen,
            minimized: entry.minimized,
            resizing: self.resize.as_ref().is_some_and(|grab| grab.id == entry.id),
            resize_edges: entry.resize_edges,
            input_x: input.loc.x as f32,
            input_y: input.loc.y as f32,
            input_width: input.size.w as f32,
            input_height: input.size.h as f32,
            views,
        };
        (told, surfaces)
    }

    /// Where the item of a toplevel takes the pointer, relative to the window geometry: one rectangle
    /// around the window geometry, the popups, the subsurfaces and what the input region of the main
    /// surface adds, within the surface, or all of that surface if it has no input region. Clients
    /// that decorate themselves have the edges to resize the window by outside of the geometry: in the
    /// shadow, like those of GTK, or in subsurfaces around the window, like foot. What is subtracted
    /// from a region is not looked at, and neither are gaps: where the client takes no input within
    /// the rectangle, a press still goes to this toplevel and not to a window behind it.
    fn input_area(&self, entry: &ToplevelEntry) -> Rectangle<i32, Logical> {
        let surface = entry.surface();
        let geometry = entry.window.geometry();
        let mut input = Rectangle::from_size(geometry.size);
        let is_shown = |s: &WlSurface| self.images.contains_key(&s.id());
        with_states(surface, |states| {
            let renderer = states.data_map.get::<RendererSurfaceStateUserData>();
            let size = renderer.and_then(|data| data.lock().unwrap().surface_size());
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let Some(size) = size else { return };
            let Some(region) = &attributes.current().input_region else {
                // Without a region the whole surface takes input, shadows and all. Avalonia has
                // the edges to resize its windows by there and says nothing about it.
                let mut whole = Rectangle::from_size(size);
                whole.loc -= geometry.loc;
                // Like for the pointer, what is not shown takes nothing: the size of a refused
                // buffer can be anything.
                if let Some(whole) = within_limits(whole).filter(|_| is_shown(surface)) {
                    input = input.merge(whole);
                }
                return;
            };
            for (kind, area) in &region.rects {
                let added = area.intersection(Rectangle::from_size(size)).filter(|area| !area.is_empty());
                if let (RectangleKind::Add, Some(mut area)) = (kind, added) {
                    area.loc -= geometry.loc;
                    input = input.merge(area);
                }
            }
        });
        add_subsurface_input(surface, Point::default() - geometry.loc, is_shown, &mut input);
        for (popup, location) in crate::popup_order::bottom_to_top(surface) {
            let popup_geometry = crate::popup_order::popup_geometry(&popup, |s, states| self.counts(s, states));
            let origin = location - popup_geometry.loc;
            // Only as far as there is something to see of it, and that within the limits, as
            // popups in popups can get ever further away.
            let shown = crate::popup_order::shown_bounds(popup.wl_surface(), origin, is_shown);
            let area = Rectangle::new(location, popup_geometry.size);
            if let Some(area) = shown.and_then(|shown| area.intersection(shown)).and_then(within_limits) {
                input = input.merge(area);
            }
        }
        input
    }

    /// [`State::shown_size()`] of what a surface shows, if it shows anything.
    fn surface_shown_size(&self, states: &SurfaceData, shown: &(Source, Image)) -> Option<(f32, f32)> {
        let data = states.data_map.get::<RendererSurfaceStateUserData>()?.lock().unwrap();
        let view = data.view()?;
        Some(self.shown_size(&data, &view, shown))
    }

    /// The size to show the image of a surface in, in logical pixels. A client that draws for
    /// a fractional scale rounds its buffer to whole pixels. Those are shown one to one then,
    /// as fitting them into the logical size would resample and blur all of them.
    fn shown_size(
        &self,
        surface: &RendererSurfaceState,
        view: &SurfaceView,
        (source, image): &(Source, Image),
    ) -> (f32, f32) {
        let logical = (view.dst.w as f32, view.dst.h as f32);
        let pixels = image.size();
        // The scale can come from an f32 and be a little less than what the client was told:
        // half a pixel is still to be rounded up.
        let drawn = |length: i32| (length as f64 * self.scale + 0.001).round();
        if surface.buffer_scale() != 1
            // The size is that of a part the client shows with a viewport, which the image is not.
            || !source.is_part() && !has_whole_source(surface)
            || (pixels.width as f32, pixels.height as f32) == logical
            || (pixels.width as f64, pixels.height as f64) != (drawn(view.dst.w), drawn(view.dst.h))
        {
            return logical;
        }
        ((pixels.width as f64 / self.scale) as f32, (pixels.height as f64 / self.scale) as f32)
    }

    /// Whether a surface shows a buffer on the GPU that gets its texture when Slint renders. One that
    /// waited and then got a buffer in shared memory is still in `pending_imports`, but not in
    /// `gpu_buffers`. One whose buffer before was not shown does not count as waiting: this one may well
    /// not be shown, either, and a row that comes and goes with every commit helps nobody.
    fn waits_for_texture(&self, surface: &WlSurface) -> bool {
        self.gpu_buffers.contains_key(&surface.id())
            && self.pending_imports.contains(surface)
            && !self.cannot_be_seen(surface)
    }

    /// Hands out the surfaces of a surface tree, bottom most first.
    ///
    /// One that has shown nothing yet and waits for its texture has an empty image. The texture is
    /// made when Slint is about to render, and a row that is added only then has no element in that
    /// frame, while an image that is set in a row still counts for it.
    fn collect_views(
        &self,
        surface: &WlSurface,
        origin: Point<i32, Logical>,
        popup: bool,
        add: &mut dyn FnMut(&WlSurface, View),
    ) {
        let view_of = |states: &smithay::wayland::compositor::SurfaceData| {
            states.data_map.get::<RendererSurfaceStateUserData>().and_then(|data| data.lock().unwrap().view())
        };
        uncommitted::walk_upward(
            surface,
            &origin,
            &mut |_, states, location| view_of(states).map(|view| *location + view.offset),
            &mut |surface, states, location| {
                let Some(view) = view_of(states) else { return ControlFlow::Continue(()) };
                let shown = self.images.get(&surface.id());
                if shown.is_none() && !self.waits_for_texture(surface) {
                    return ControlFlow::Continue(());
                }
                let location = *location + view.offset;
                let (width, height) = states
                    .data_map
                    .get::<RendererSurfaceStateUserData>()
                    .zip(shown)
                    .map(|(data, shown)| self.shown_size(&data.lock().unwrap(), &view, shown))
                    .unwrap_or((view.dst.w as f32, view.dst.h as f32));
                let image = shown.map(|(_, image)| image.clone()).unwrap_or_default();
                let view = View { x: location.x as f32, y: location.y as f32, width, height, image, popup };
                add(surface, view);
                ControlFlow::Continue(())
            },
        );
    }

    /// Sets how much the copies of all shm buffers may take. With less room than is in
    /// use, the largest buffers go first; they come back when there is room again.
    pub fn set_shm_memory_limit(&mut self, bytes: usize) {
        // Nothing changes, and a UI that sets this in every event has to come to rest.
        if bytes == self.shm_memory_limit {
            return;
        }
        let more = bytes > self.shm_memory_limit;
        self.shm_memory_limit = bytes;
        let used = self.shm_memory.total();
        for surface in self.shm_memory.largest_first() {
            if self.shm_memory.total() <= bytes {
                break;
            }
            self.images.remove(&surface.id());
            self.shm_memory.remove(&surface);
            self.refuse(&surface, RefusalReason::MemoryLimit);
            self.drag_changed |= self.is_drag_icon(&surface);
            self.cursor_changed |= self.is_cursor(&surface);
        }
        self.mark_all_dirty();
        self.to_measure.extend(self.toplevels.iter().map(|t| t.id));
        self.measure_again(false);
        // What is not shown anymore does not keep the pointer.
        self.look_under_pointer = true;
        // Dropping a large buffer can make room for a smaller one that was refused before.
        self.shm_freed |= more || self.shm_memory.total() < used;
    }

    /// Takes our end of the connection to a client. All clients have to come in here.
    pub fn add_client(&mut self, stream: UnixStream, mut data: ClientState) -> std::io::Result<()> {
        let handle = self.display_handle.backend_handle();
        self.clients.retain(|client| handle.get_client_data(client.clone()).is_ok());
        data.beside_input_method = !data.input_method && self.is_beside_input_method(data.pid);
        self.shm_pools.drop_released();
        let client = self.display_handle.insert_client(stream, Arc::new(data))?;
        self.clients.push(client.id());
        Ok(())
    }

    /// Whether a client that connects belongs to a program that was started as an input method.
    ///
    /// `WAYLAND_SOCKET` is good for one connection, so a program that types through that one and
    /// shows its window through another makes the other like any client. That window must not take
    /// the keyboard from the text field that is typed into, or nothing can be typed. The connection
    /// is still not offered the protocol: this goes by the process, which is no proof of anything.
    ///
    /// Whatever else the input method starts is taken for a part of it too, as nothing tells a
    /// helper that draws its keys from an ordinary program: a window for its settings, say, gets
    /// the pointer but no keys.
    ///
    /// This counts only while the connection the program was started with is there, and nothing is
    /// read from /proc without one. A process of another PID namespace that this one cannot see
    /// (zero) belongs to none.
    fn is_beside_input_method(&self, pid: u32) -> bool {
        let handle = self.display_handle.backend_handle();
        let data = self.clients.iter().filter_map(|client| handle.get_client_data(client.clone()).ok());
        let started: Vec<Process> = data.filter_map(|data| data.downcast_arc::<ClientState>().ok()?.started).collect();
        !started.is_empty() && Process::descends_from(pid, &started)
    }

    /// Takes a client as a unit test makes it, and notes it for `crate::tear_down()`.
    #[cfg(test)]
    pub fn insert_test_client(&mut self, stream: UnixStream, data: ClientState) -> Client {
        let client = self.display_handle.insert_client(stream, Arc::new(data)).unwrap();
        self.clients.push(client.id());
        client
    }

    /// Ends all connections and returns one of those that were ended, if there were any. The
    /// destructors are called by the next dispatch for it.
    pub fn disconnect_clients(&mut self) -> Option<ClientId> {
        let handle = self.display_handle.backend_handle();
        // `with_all_clients()` of the handle does not return with libwayland
        // (wayland-backend 0.3.17), so they are kept track of here.
        for client in &self.clients {
            // Does nothing for one that is gone.
            handle.kill_client(client.clone(), DisconnectReason::ConnectionClosed);
        }
        std::mem::take(&mut self.clients).pop()
    }

    /// Sets how much the buffers on the GPU may take. Buffers that exist stay.
    pub fn set_gpu_memory_limit(&mut self, bytes: usize) {
        self.gpu_freed |= bytes > self.gpu_memory_limit;
        self.gpu_memory_limit = bytes;
        if let Some(importer) = &mut self.importer {
            importer.set_memory_limit(bytes);
        }
    }

    /// Remembers that the buffer of a surface is not shown, and tells the UI once.
    fn refuse(&mut self, surface: &WlSurface, reason: RefusalReason) {
        let known = self.refused.insert(surface.id(), (surface.clone(), reason));
        if known.is_none_or(|(_, before)| before != reason) {
            let toplevel = self.toplevel_of(surface);
            self.queue(Event::BufferRefused(BufferRefusal { toplevel, reason }));
        }
    }

    /// Looks again at the buffers that did not fit when they were committed. A surface
    /// keeps its buffer until the next commit, so there is something to look at.
    fn retry_refused(&mut self) {
        let waiting: Vec<WlSurface> = self
            .refused
            .values()
            .filter(|(_, reason)| *reason == RefusalReason::MemoryLimit)
            .map(|(surface, _)| surface.clone())
            .collect();
        for surface in waiting {
            if surface.is_alive() {
                self.update_image(&surface);
                self.dirty.extend(self.toplevel_of(&surface));
                self.drag_changed |= self.is_drag_icon(&surface);
                self.cursor_changed |= self.is_cursor(&surface);
            }
        }
        self.measure_again(false);
    }

    /// Remembers the surfaces of a tree that was committed for [`State::convert_committed`].
    /// A client can commit any number of times until then, and only the last one is shown.
    fn note_commit(&mut self, surface: &WlSurface) {
        let Self { images, committed: (surfaces, known), .. } = self;
        with_surface_tree_upward(
            surface,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |surface, states, _| {
                bound_applied_damage(states);
                let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else { return };
                let data = data.lock().unwrap();
                let id = surface.id();
                let waited = newly_applied_commits(states) > 1;
                if let Some((seen, _)) = images.get_mut(&id) {
                    // Damage says what differs from the image as long as all buffers since have
                    // had the same layout. This has to be looked at with every commit: the last
                    // one can have the layout of the image again, and smithay does not advance
                    // its counter for a buffer without damage, whatever its size or format.
                    //
                    // Commits that waited for the parent are applied as one, so those in between
                    // are not seen here, and smithay takes the damage of all of them for that of
                    // the last, in its coordinates.
                    if seen.shm != shm_layout(&data) || (waited && seen.shm.is_some()) {
                        seen.commit = None;
                    }
                }
                if known.insert(id) {
                    surfaces.push(surface.clone());
                }
            },
            |_, _, _| true,
        );
    }

    /// Converts the buffers of the surfaces that were committed into images. smithay releases
    /// a buffer when a commit replaces it, so those that are converted are still held.
    fn convert_committed(&mut self) {
        let (surfaces, known) = &mut self.committed;
        let mut surfaces = std::mem::take(surfaces);
        surfaces.retain(|surface| known.remove(&surface.id()));
        let mut surfaces = self.hold_back_minimized(surfaces);
        // Buffers that take less memory than before make room for those that take more. If
        // there is room for what is shown in the end, nothing is refused on the way there.
        surfaces.sort_by_cached_key(|surface| {
            let size = with_states(surface, |states| {
                let data = states.data_map.get::<RendererSurfaceStateUserData>()?;
                shm_layout(&data.lock().unwrap())?.bytes()
            });
            size.unwrap_or(0) > self.shm_memory.of(surface)
        });
        for surface in surfaces {
            self.update_image(&surface);
        }
        self.settle_sizes();
    }

    /// Returns those of the surfaces that are to be converted now. The others stay in `committed`:
    /// a client that does not wait for frame callbacks can draw a minimized toplevel thousands of
    /// times per second, so what such a toplevel shows is converted at the pace of its callbacks,
    /// popups and subsurfaces along with it. `frames_waiting()` has the timer come back for them.
    fn hold_back_minimized(&mut self, surfaces: Vec<WlSurface>) -> Vec<WlSurface> {
        for entry in &mut self.toplevels {
            entry.holds_pictures = false;
        }
        if !self.toplevels.iter().any(|entry| entry.minimized) {
            return surfaces;
        }
        let now = self.start.elapsed();
        let (mut due, mut served) = (Vec::new(), HashSet::new());
        for surface in surfaces {
            let newer = self.newer_picture(&surface);
            let id = self.toplevel_around(&surface).filter(|_| newer.is_some());
            let Some(entry) = self.toplevels.iter_mut().find(|t| t.minimized && Some(t.id) == id) else {
                due.push(surface);
                continue;
            };
            if now >= entry.next_pictures {
                served.insert(entry.id);
                due.push(surface);
            } else if newer == Some(NewerPicture::Smaller) {
                due.push(surface);
            } else {
                entry.holds_pictures = true;
                self.keep_held_buffer(&surface);
                self.committed.1.insert(surface.id());
                self.committed.0.push(surface);
            }
        }
        for entry in self.toplevels.iter_mut().filter(|entry| served.contains(&entry.id)) {
            entry.next_pictures = now + WHILE_MINIMIZED;
        }
        // The commits may be long ago.
        self.dirty.extend(served);
        due
    }

    /// Has a buffer on the GPU whose picture is held back, or whose surface is not to be shown yet,
    /// stay until that is drawn, also if its client destroys it before.
    fn keep_held_buffer(&mut self, surface: &WlSurface) {
        let Some(importer) = &self.importer else { return };
        let content = with_renderer_surface_state(surface, |data| {
            let buffer = data.buffer()?;
            let on_gpu = !matches!(buffer_type(buffer), Some(BufferType::Shm | BufferType::SinglePixel));
            on_gpu.then(|| importer.content_of(buffer.id()))
        });
        let content = content.flatten();
        let before = match &content {
            Some(content) => self.gpu_buffers.insert(surface.id(), content.clone()),
            None => self.gpu_buffers.remove(&surface.id()),
        };
        // Only a frame frees one that was held back before and is not needed anymore. This is called in
        // every `refresh()` while the picture waits, so for the same buffer again each frame would ask
        // for the next.
        let replaced = before.filter(|before| content.as_ref() != Some(before));
        self.needs_redraw |= replaced.is_some_and(|replaced| self.dead_buffers.contains(&replaced));
    }

    /// The picture that is to take the place of one a surface shows, if there is one and it takes
    /// work: if what is shown was converted from shared memory, or drawn from a buffer on the GPU. A
    /// surface that shows nothing yet, or something else, has none to hold on to.
    fn newer_picture(&self, surface: &WlSurface) -> Option<NewerPicture> {
        let (seen, _) = self.images.get(&surface.id())?;
        with_states(surface, |states| {
            let data = states.data_map.get::<RendererSurfaceStateUserData>()?.lock().unwrap();
            let is_new = seen.commit != Some(data.current_commit());
            if seen.drawn.is_some() {
                let buffer = data.buffer()?;
                if matches!(buffer_type(buffer), Some(BufferType::SinglePixel)) {
                    return None;
                }
                // Of a buffer that has no texture yet it is not known what is to be drawn, but it is
                // another one then. Nor is it known whether that takes less memory.
                let importer = self.importer.as_ref()?;
                let part = importer.part_to_draw(&importer.content_of(buffer.id()), &data, self.scale);
                let is_new = is_new || part != seen.drawn || seen.drawings != Some(Drawings::of(states));
                return is_new.then_some(NewerPicture::AsLarge);
            }
            let before = seen.shm?;
            let layout = shm_layout(&data)?;
            let is_newer = layout != before || is_new;
            let is_smaller = layout.bytes() < before.bytes();
            is_newer.then_some(if is_smaller { NewerPicture::Smaller } else { NewerPicture::AsLarge })
        })
    }

    /// Converts the buffer of a surface into its image, unless that is what it shows.
    fn update_image(&mut self, surface: &WlSurface) {
        // Nobody is to see it, and what it takes could not always be freed, see `taken_out()`. The
        // commit of the parent that places it comes back here. A buffer on the GPU has to last until
        // then.
        if !uncommitted::is_shown_in_root(surface) {
            self.keep_held_buffer(surface);
            return;
        }
        let was_shown = self.images.contains_key(&surface.id());
        let needed = self.needed_buffers(surface);
        let Self {
            images,
            importer,
            rendering,
            pending_imports,
            gpu_buffers,
            dead_buffers,
            needs_redraw,
            shm_memory,
            shm_memory_limit,
            shm_freed,
            scale,
            ..
        } = self;
        // Whether the buffer is refused. `None` if that is as it was.
        let shown = with_states(surface, |states| {
            let data = states.data_map.get::<RendererSurfaceStateUserData>()?.lock().unwrap();
            let id = surface.id();
            // Set again below if that is what the surface shows.
            gpu_buffers.remove(&id);
            let Some(buffer) = data.buffer() else {
                images.remove(&id);
                *shm_freed |= shm_memory.remove(surface);
                return Some(Ok(()));
            };

            let kind = buffer_type(buffer);
            let on_gpu = !matches!(kind, Some(BufferType::Shm | BufferType::SinglePixel));
            // Not the buffer itself if that stands in for one that was destroyed while it waited.
            let content = importer.as_ref().map_or_else(|| buffer.id(), |importer| importer.content_of(buffer.id()));
            let mut source = Source {
                commit: Some(data.current_commit()),
                shm: shm_layout(&data),
                gpu: on_gpu.then(|| content.clone()),
                drawings: on_gpu.then(|| Drawings::of(states)),
                drawn: None,
            };
            if matches!(kind, Some(BufferType::SinglePixel)) {
                // One pixel that says it all: nothing to import, and too small to
                // count towards what the copies of shm buffers take.
                let was_shm = shm_memory.remove(surface);
                *shm_freed |= was_shm;
                if was_shm || !images.get(&id).is_some_and(|(seen, _)| *seen == source) {
                    match image_from_single_pixel(buffer) {
                        Some(image) => images.insert(id, (source, image)),
                        None => images.remove(&id),
                    };
                }
                Some(Ok(()))
            } else if on_gpu {
                // A buffer on the GPU. Its texture shows what the client draws without
                // further ado. A buffer that comes back, or that the client has drawn into, is
                // the same image to Slint though, so it has to be told.
                let mut image = match importer {
                    Some(importer) if *rendering => {
                        let knew = importer.knows(&content);
                        if importer.import(buffer) {
                            gpu_buffers.insert(id.clone(), content.clone());
                        }
                        // One from before a teardown, whose client may have destroyed it since:
                        // nobody tells of that again.
                        if !knew && importer.knows(&content) && !buffer.is_alive() {
                            dead_buffers.push(content.clone());
                        }
                        importer.image(&content)
                    }
                    Some(importer) => {
                        gpu_buffers.insert(id.clone(), content.clone());
                        importer.image(&content)
                    }
                    None => None,
                };
                if let Some(importer) = importer {
                    // Only of a surface that does not show all of its buffer the way it is, or NV12.
                    let part = importer.part_to_draw(&content, &data, *scale);
                    source.drawn = part;
                    // Nothing new, as when the parent has committed or an idle client goes on
                    // committing: a frame would show the same. What has no image, or was to be a copy
                    // and could not be drawn, is not the same and is tried again.
                    if images.get(&id).is_some_and(|(seen, _)| *seen == source) {
                        return None;
                    }
                    *needs_redraw |= !*rendering;
                    if !*rendering && (image.is_none() || part.is_some()) {
                        // Textures can only be created and drawn into while Slint renders. Until
                        // then the surface keeps showing what it showed. It is the surface that
                        // waits, not this buffer: what gets imported is what the surface shows
                        // when Slint renders, and commits that were replaced before that are
                        // never shown.
                        if !pending_imports.contains(surface) {
                            pending_imports.push(surface.clone());
                        }
                        // Damage of a later shm buffer is relative to this one.
                        if let Some((seen, _)) = images.get_mut(&id) {
                            seen.shm = None;
                        }
                        return None;
                    }
                    if let Some(part) = part {
                        match importer.draw_copy(&id, &content, &part) {
                            Ok(copy) => image = Some(copy),
                            Err(Some(reason)) => {
                                *shm_freed |= shm_memory.remove(surface);
                                images.remove(&id);
                                return Some(Err(reason));
                            }
                            // Shown whole and the way it is, which is better than nothing.
                            Err(None) if image.is_some() => source.drawn = None,
                            // Nothing else can be shown of NV12: as if the import had failed.
                            Err(None) => {
                                gpu_buffers.remove(&id);
                            }
                        }
                    }
                }
                *shm_freed |= shm_memory.remove(surface);
                match image {
                    Some(image) => images.insert(id, (source, image)),
                    None => images.remove(&id),
                };
                Some(Ok(()))
            } else if !images.get(&id).is_some_and(|(seen, _)| *seen == source) {
                // Every surface of every client counts towards what the copies may
                // take in total. A buffer that does not fit anymore is not shown.
                let before = shm_memory.of(surface);
                let size = source.shm.and_then(|layout| layout.bytes());
                let fits =
                    size.is_some_and(|size| shm_memory.of_others(surface).saturating_add(size) <= *shm_memory_limit);
                let previous = images.get(&id).and_then(|(seen, image)| Some((seen.commit?, image)));
                let damage = previous.map(|(commit, _)| data.damage_since(Some(commit)));
                let previous = previous.zip(damage.as_deref()).map(|((_, image), damage)| Previous { image, damage });
                let layout = source.shm.filter(|_| fits);
                let image = layout.and_then(|layout| image_from_buffer(buffer, &layout, previous));
                match size.zip(image) {
                    Some((size, image)) => {
                        *shm_freed |= size < before;
                        shm_memory.set(surface, size);
                        images.insert(id, (source, image));
                        Some(Ok(()))
                    }
                    None => {
                        *shm_freed |= shm_memory.remove(surface);
                        images.remove(&id);
                        // More room would not help one that is too large or cannot be read.
                        let lacks_room = !fits && is_showable(buffer);
                        Some(Err(if lacks_room { RefusalReason::MemoryLimit } else { RefusalReason::TooLarge }))
                    }
                }
            } else {
                None
            }
        });
        if let Some(shown) = shown {
            self.unshown.remove(&surface.id());
            self.lost.remove(&surface.id());
            match shown {
                Err(reason) => self.refuse(surface, reason),
                Ok(()) => {
                    self.refused.remove(&surface.id());
                    if !self.images.contains_key(&surface.id()) && has_content(surface) {
                        if self.importer.is_some() {
                            self.unshown.insert(surface.id());
                        } else {
                            self.lost.insert(surface.id(), surface.clone());
                        }
                    }
                }
            }
        }
        // Only a frame can free what is kept for a buffer that its client has destroyed. One that the
        // surface goes on showing stays, however often it is committed.
        let still_needed = self.needed_buffers(surface);
        let mut left = needed.iter().flatten().filter(|buffer| !still_needed.iter().flatten().any(|b| b == *buffer));
        self.needs_redraw |= left.any(|buffer| self.dead_buffers.contains(buffer));
        self.forget_unused_copies(&surface.id());
        // A popup or subsurface takes the pointer only while it is shown, and this can change without a
        // commit: its texture was made, or there is room for it again. Only for the toplevel the
        // pointer is on: the first image of the icon of a drag, say, would otherwise have the drag
        // told of its target before the pointer moved.
        let is_shown = self.images.contains_key(&surface.id());
        if was_shown && is_shown {
            return;
        }
        // Also if it was not shown before either: it may have counted until now.
        let toplevel = self.toplevel_around(surface);
        self.to_measure.extend(toplevel);
        if was_shown != is_shown {
            self.look_under_pointer |= self.pointer_over.is_some_and(|(over, ..)| toplevel == Some(over));
        }
    }

    /// The buffers on the GPU that have to stay for a surface: the one it shows or is to show, and that
    /// of its image, which is the one before while the other waits.
    fn needed_buffers(&self, surface: &WlSurface) -> [Option<ObjectId>; 2] {
        let id = surface.id();
        [self.gpu_buffers.get(&id).cloned(), self.images.get(&id).and_then(|(source, _)| source.gpu.clone())]
    }

    /// Lets go of the copies of a surface whose image is none of them, or that has no image. They
    /// are freed after the next frame, as the UI may still have an image of one until then.
    fn forget_unused_copies(&mut self, surface: &ObjectId) {
        let uses_copies = self.images.get(surface).is_some_and(|(source, _)| source.drawn.is_some());
        if let Some(importer) = self.importer.as_mut().filter(|_| !uses_copies) {
            self.needs_redraw |= importer.forget_copies(surface);
        }
    }

    /// The `gpu_unavailable` of a window of which the rendering notifier has told nothing yet. It
    /// stays where Slint never calls that, so it has to be true there as well.
    pub const NOT_TOLD_OF_RENDERING: &str = "Slint has not told of rendering with OpenGL yet";

    /// Starts to take buffers on the GPU from clients, if the OpenGL context that is current
    /// can show them.
    ///
    /// # Safety
    ///
    /// See [`GpuImporter::new`]. The context has to be current in `before_rendering()` as well.
    pub unsafe fn rendering_setup(&mut self, get_proc_address: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void) {
        self.rendering_teardown();
        let mut importer = match GpuImporter::new(get_proc_address) {
            Ok(importer) => importer,
            Err(reason) => {
                self.gpu_unavailable = Some(reason);
                return;
            }
        };

        let dmabuf = importer.dmabuf_support().and_then(|support| {
            self.offer_dmabufs(support.device, support.formats)?;
            Ok(support.nv12)
        });
        self.note_nv12_support(dmabuf.clone().flatten());
        let dmabuf = dmabuf.map(|_| ());
        let driver = importer.bind_wayland_display(&self.display_handle);
        if let Some(message) = self.note_gpu_support(dmabuf, driver) {
            report!("slint-wayland-compositor: {message}");
        }
        importer.set_memory_limit(self.gpu_memory_limit);
        self.importer = Some(importer);
        self.look_at_lost();
    }

    /// Has the surfaces shown again that were lost when Slint stopped to render: their clients may
    /// have no reason to commit anything. They get their textures with the next frame.
    fn look_at_lost(&mut self) {
        for surface in self.lost.values().cloned().collect::<Vec<_>>() {
            self.update_image(&surface);
            self.dirty.extend(self.toplevel_of(&surface));
        }
        self.measure_again(false);
    }

    /// Notes whether clients are offered dmabufs in NV12. While they are, `wl_shm` lists the format as
    /// well (`crate::requests`). Buffers of it in shared memory are taken for good from then on: a client
    /// that was told of the format may use it also after the dmabufs were withdrawn, and would be
    /// disconnected for it.
    pub fn note_nv12_support(&mut self, offered: Result<(), String>) {
        self.nv12_in_shm |= offered.is_ok();
        self.nv12_in_dmabufs = offered;
    }

    /// Notes whether clients can hand over buffers on the GPU in one of the two ways. Returns what is
    /// to be printed, unless that was the last to be printed about the same: `gpu_unavailable` tells only if they can in neither, and nothing else tells
    /// of what is missing beside something that works. [`Self::nv12_in_dmabufs`] has to be known before.
    ///
    /// Where NV12 is all that is offered and the driver has no protocol, this counts as buffers on the
    /// GPU, as clients can use them for video then. Those that draw in RGB use shared memory all the same.
    pub fn note_gpu_support(&mut self, dmabuf: Result<(), String>, driver: Result<(), String>) -> Option<String> {
        let (unavailable, message) = match (dmabuf, driver) {
            (Err(dmabuf), Err(driver)) => {
                (Some(format!("no dmabufs ({dmabuf}), no protocol of the driver ({driver})")), None)
            }
            (Err(dmabuf), Ok(())) => {
                let message = format!("clients cannot use linux-dmabuf, only the protocol of the driver: {dmabuf}");
                (None, news(&mut self.dmabufs_reported, message))
            }
            (Ok(()), _) => {
                let missing = self.nv12_in_dmabufs.as_ref().err();
                let message =
                    missing.map(|reason| format!("clients cannot use linux-dmabuf for video (NV12): {reason}"));
                (None, message.and_then(|message| news(&mut self.nv12_reported, message)))
            }
        };
        self.gpu_unavailable = unavailable;
        message
    }

    /// What to print about NV12 that is refused before smithay gets its planes, see
    /// [`GpuImporter::unshowable_nv12`].
    pub fn unshowable_nv12(&self, flags: u32) -> Option<String> {
        self.importer.as_ref()?.unshowable_nv12(flags)
    }

    /// Creates the global of linux-dmabuf. Without a device that is version 3, the last that does not
    /// have to name one.
    pub fn offer_dmabufs(&mut self, device: Option<libc::dev_t>, formats: Vec<Format>) -> Result<(), String> {
        let Some(device) = device else {
            self.dmabuf_global = Some(self.dmabuf_state.create_global::<State>(&self.display_handle, formats));
            return Ok(());
        };
        let feedback = DmabufFeedbackBuilder::new(device, formats).build().map_err(|e| e.to_string())?;
        let global = self.dmabuf_state.create_global_with_default_feedback::<State>(&self.display_handle, &feedback);
        self.dmabuf_global = Some(global);
        self.dmabuf_feedback = Some(feedback);
        Ok(())
    }

    /// Does what had to wait for the OpenGL context of Slint to be current.
    pub fn before_rendering(&mut self) {
        // What clients have drawn just now belongs into the frame, and decides which textures
        // of buffers that are gone are still needed.
        self.apply_released();
        self.measure_noted();
        self.convert_committed();
        // Including those the clients destroyed just now, which make room for new ones. Their
        // textures only go after the frame: the images that are replaced below still borrow
        // them, and OpenGL would give their names to the new ones.
        self.note_gone_driver_buffers();
        let Some(importer) = &mut self.importer else { return };
        importer.make_room(&self.dead_buffers, &self.gpu_buffers);
        self.rendering = true;
        for surface in std::mem::take(&mut self.pending_imports) {
            if surface.is_alive() {
                self.update_image(&surface);
                self.dirty.extend(self.toplevel_of(&surface));
                self.drag_changed |= self.is_drag_icon(&surface);
                self.cursor_changed |= self.is_cursor(&surface);
            }
        }
        self.rendering = false;
        self.settle_sizes();
    }

    /// Frees the destroyed buffers and the copies that no surface shows anymore. This is for when
    /// Slint has rendered a frame: the UI was told before it what the surfaces show instead.
    pub fn free_dead_buffers(&mut self) {
        let Some(importer) = &mut self.importer else { return };
        let borrowed = self.images.values().filter_map(|(source, _)| source.gpu.as_ref());
        self.gpu_freed |= importer.forget_unshown(&mut self.dead_buffers, &self.gpu_buffers, borrowed);
    }

    /// Does for buffers of the driver's own protocol what `buffer_destroyed()` does for
    /// dmabufs: nobody calls that for them, so they have to be looked at.
    fn note_gone_driver_buffers(&mut self) {
        let Some(importer) = &mut self.importer else { return };
        let gone = importer.take_gone_driver_buffers();
        self.needs_redraw |= !gone.is_empty();
        self.dead_buffers.extend(gone);
        self.needs_redraw |= self.waiting_buffers.sort_out(&mut self.dead_buffers);
    }

    /// The OpenGL context that is current is about to go away, which can be that of a window
    /// the compositor was bound to before.
    pub fn context_ends(&mut self) {
        if self.importer.as_ref().is_none_or(GpuImporter::is_current) {
            self.rendering_teardown();
        }
    }

    /// Lets go of what is kept for buffers on the GPU, for when everything ends. The
    /// `wl_display` must still exist: the EGL of the driver may have a protocol of its own on
    /// it, which it takes back.
    pub fn drop_importer(&mut self) {
        self.images.retain(|_, (source, _)| source.gpu.is_none());
        self.importer = None;
    }

    /// Stops to take buffers on the GPU, because the OpenGL context is about to go away or the
    /// window it belongs to does not show the clients anymore. It need not be current.
    pub fn rendering_teardown(&mut self) {
        // Until the next frame, if there is one.
        self.follows_rendering = false;
        self.nv12_in_dmabufs = Err("Slint has stopped to render".into());
        if let Some(global) = self.dmabuf_global.take() {
            self.withdraw_global(global);
        }
        if self.importer.is_some() {
            // The textures go, and with them what the images refer to.
            self.drop_importer();
            self.drop_outdated_images();
            self.mark_all_dirty();
            self.look_under_pointer = true;
            self.cursor_changed = true;
            self.drag_changed |= self.drag_icon.is_some();
            self.gpu_unavailable = Some("Slint has stopped to render".into());
        }
        self.pending_imports.clear();
        // Including those that waited for a texture.
        for id in std::mem::take(&mut self.gpu_buffers).into_keys() {
            if let Ok(surface) = WlSurface::from_id(&self.display_handle, id.clone()) {
                self.lost.insert(id, surface);
            }
        }
        self.dead_buffers.clear();
        self.waiting_buffers.clear();
        // Also for those that waited.
        self.to_measure.extend(self.toplevels.iter().map(|t| t.id));
        self.measure_again(false);
    }

    /// Drops the images from before of the surfaces whose buffer was to get its texture with the next
    /// frame. They are lost like those that showed theirs, see [`State::rendering_teardown`].
    fn drop_outdated_images(&mut self) {
        // One that got another buffer since may still be in `pending_imports`.
        for surface in self.pending_imports.iter().filter(|surface| self.gpu_buffers.contains_key(&surface.id())) {
            if self.images.remove(&surface.id()).is_some() {
                self.shm_freed |= self.shm_memory.remove(surface);
            }
        }
    }

    /// Takes a global of linux-dmabuf back. It is only destroyed once there are too many: what clients
    /// do with it still has to be answered, see `dmabuf_imported()`.
    fn withdraw_global(&mut self, global: DmabufGlobal) {
        self.dmabuf_state.disable_global::<State>(&self.display_handle, &global);
        self.withdrawn_globals.push(global);
        let too_many = self.withdrawn_globals.len().saturating_sub(MAX_WITHDRAWN_GLOBALS);
        for global in self.withdrawn_globals.drain(..too_many) {
            self.dmabuf_state.destroy_global::<State>(&self.display_handle, global);
        }
    }

    /// Slint begins to render a frame, which shows the toplevels the UI knows by now. One
    /// that is announced while Slint renders gets its item in the frame after.
    pub fn begin_frame(&mut self) {
        for entry in &mut self.toplevels {
            entry.frame.in_frame = entry.announced && !entry.minimized;
        }
        self.cursor_frame.in_frame = true;
        self.drag_icon_frame.in_frame = self.drag_icon.is_some();
        self.presentation.cursor_in_frame = matches!(self.describe_cursor(), Cursor::Image { .. });
        self.presentation.drag_icon_in_frame = self.dragging && self.describe_drag_icon().is_some();
    }

    /// Works out which commits the frame shows that Slint is rendering, for the clients that
    /// want to know. This comes after everything that can change what the frame shows, and
    /// before `refresh()` tells the UI about it: a view the UI did not know before gets its
    /// element in the frame after.
    pub fn note_shown_commits(&mut self) {
        if !self.presentation.is_waiting() {
            return;
        }
        self.popups.cleanup();
        let mut shown = Vec::new();
        for entry in self.toplevels.iter().filter(|entry| entry.frame.in_frame && !entry.minimized) {
            // In the order of describe().
            let mut surfaces = Vec::new();
            let mut add = |surface: &WlSurface, _| surfaces.push(surface.id());
            self.collect_views(entry.surface(), Point::default(), false, &mut add);
            for (popup, _) in crate::popup_order::bottom_to_top(entry.surface()) {
                self.collect_views(popup.wl_surface(), Point::default(), true, &mut add);
            }
            shown.extend(shown_in_frame(&entry.told_views, &surfaces));
        }
        if let (true, CursorImageStatus::Surface(surface)) = (self.presentation.cursor_in_frame, &self.cursor) {
            shown.extend(self.images.contains_key(&surface.id()).then(|| surface.id()));
        }
        if let (true, Some((surface, _))) = (self.presentation.drag_icon_in_frame, &self.drag_icon) {
            shown.extend(self.images.contains_key(&surface.id()).then(|| surface.id()));
        }
        // These still show what was committed before.
        let not_yet: Vec<ObjectId> = self.pending_imports.iter().map(|surface| surface.id()).collect();
        self.presentation.set_frame_content(&shown, &not_yet);
    }

    /// Has to be called before the clients are flushed. The backend does not tell when a socket
    /// takes no more, and does not try again by itself. The timer does, see `frames_waiting()`.
    pub fn note_full_sockets(&self) {
        self.for_each_backlog(Backlog::before_flush);
    }

    fn for_each_backlog(&self, mut f: impl FnMut(&Backlog)) {
        let handle = self.display_handle.backend_handle();
        for client in &self.clients {
            let Ok(data) = handle.get_client_data(client.clone()) else { continue };
            let Some(data) = data.downcast_ref::<ClientState>() else { continue };
            f(&data.backlog);
        }
    }

    /// How long until there is something for the timer to do, if there is anything: flushing the
    /// clients again, or what `send_frames()` does. Zero is for what has to be looked at again and
    /// again. What is kept for a client until it reads is looked at more and more rarely while it
    /// reads nothing. This is also what notes since when callbacks are waiting, and clients silent.
    pub fn frames_waiting(&mut self) -> Option<Duration> {
        let now = self.start.elapsed();
        let follows = self.follows_rendering;
        let again = self.presentation.is_waiting() || self.text_inputs.is_waiting();
        let mut next = again.then_some(Duration::ZERO);
        let mut add = |due: Option<Duration>| next = next.into_iter().chain(due).min();
        add(self.held_pointer.as_ref().map(|held| next_look(&held.surface, now)));
        for entry in &mut self.toplevels {
            let callbacks = has_callbacks(entry.surface())
                || PopupManager::popups_for_surface(entry.surface())
                    .any(|(popup, _)| has_callbacks(popup.wl_surface()));
            entry.frame.note(callbacks, now);
            add(entry.frame.due_in(now, follows, entry.minimized));
            add(entry.holds_pictures.then(|| entry.next_pictures.saturating_sub(now)));
            let pending = entry.toplevel().is_initial_configure_sent() && entry.toplevel().has_pending_changes();
            let holding =
                entry.resize_settling.is_some() || entry.size_before_filling.is_some() || entry.unanswered.is_some();
            add(holding.then_some(Duration::ZERO));
            // `send_frames()` sends it, unless the client is behind.
            add(pending.then(|| next_look(entry.surface(), now)));
        }
        let callbacks = matches!(&self.cursor, CursorImageStatus::Surface(surface) if has_callbacks(surface));
        self.cursor_frame.note(callbacks, now);
        add(self.cursor_frame.due_in(now, follows, false));
        let callbacks = self.drag_icon.as_ref().is_some_and(|(surface, _)| has_callbacks(surface));
        self.drag_icon_frame.note(callbacks, now);
        add(self.drag_icon_frame.due_in(now, follows, false));
        add(self.interrupted_field.as_ref().map(|field| field.until.saturating_sub(now)));
        let any_minimized = self.toplevels.iter().any(|entry| entry.minimized);
        for (surface, wait) in self.fifo.held() {
            let minimized = any_minimized && self.frame_of(surface).1;
            next = next.into_iter().chain(wait.due_in(now, follows, minimized)).min();
        }
        self.for_each_backlog(|backlog| {
            if backlog.is_unflushed() {
                next = next.into_iter().chain([backlog.next_look(now)]).min();
            }
            backlog.forget_unless_kept();
        });
        next
    }

    /// Whether what a surface is a part of was in the latest frame, and whether it is minimized.
    fn frame_of(&self, surface: &WlSurface) -> (bool, bool) {
        let root = root_surface(surface);
        if self.is_cursor(&root) {
            return (self.cursor_frame.in_frame, false);
        }
        if self.is_drag_icon(&root) {
            return (self.drag_icon_frame.in_frame, false);
        }
        let entry = self.toplevel_of(&root).and_then(|id| self.entry(id));
        entry.map_or((false, false), |entry| (entry.frame.in_frame, entry.minimized))
    }

    /// Clears the barriers of commits that had their frame, or have waited long enough for one,
    /// which is decided like for frame callbacks, and applies the commits that waited for them.
    fn clear_barriers(&mut self, occasion: Occasion) {
        let now = self.start.elapsed();
        let due: Vec<WlSurface> = self
            .fifo
            .held()
            .filter(|(surface, wait)| {
                let (in_frame, minimized) = self.frame_of(surface);
                wait.is_due_in(in_frame, now, occasion, self.follows_rendering, minimized)
            })
            .map(|(surface, _)| surface.clone())
            .collect();
        for surface in due {
            self.fifo.clear(&surface);
        }
        self.apply_released();
    }

    /// Applies the commits that waited for barriers that are cleared.
    ///
    /// This can be outside of a request handler. With libwayland-server, a client that is ended by
    /// one of its commits then only goes with its next request, but until then nothing more can come
    /// of it than of the commits that wait already.
    pub fn apply_released(&mut self) {
        for client in self.fifo.take_released() {
            let Some(data) = client.get_data::<ClientState>() else { continue };
            let display = self.display_handle.clone();
            data.compositor_state.blocker_cleared(self, &display);
        }
    }

    /// Tells the clients whose turn it is that it is a good time to draw the next frame.
    pub fn send_frames(&mut self, occasion: Occasion) {
        match occasion {
            Occasion::Rendered => self.presentation.rendered(&self.output),
            Occasion::Timer => {
                self.presentation.discard_expired();
                self.text_inputs.tick();
            }
        }
        if self.held_pointer.as_ref().is_some_and(|held| !is_behind(&held.surface)) {
            self.release_pointer();
        }
        let time = self.start.elapsed();
        self.follows_rendering |= occasion == Occasion::Rendered;
        for entry in &mut self.toplevels {
            if entry.frame.is_due(time, occasion, self.follows_rendering, entry.minimized) {
                entry.window.send_frame(&self.output, time, Some(Duration::ZERO), |_, _| Some(self.output.clone()));
            }
            if let (Occasion::Timer, Some(seen)) = (occasion, &mut entry.unanswered) {
                if std::mem::replace(seen, true) {
                    entry.unanswered = None;
                    // The client may have drawn in another size since it asked.
                    if std::mem::take(&mut entry.filled_in) {
                        entry.toplevel().with_pending_state(|state| state.size = None);
                        entry.keep_filled(self.output_size);
                    }
                }
            }
            // What a client asked for and the UI did not answer with a size of its own, and the
            // last size for one that was behind.
            if entry.toplevel().is_initial_configure_sent() && !is_behind(entry.surface()) {
                entry.send_pending_configure(self.output_size);
            }
            // Not after rendering: the size may have been told just before it, and no callback of
            // the item has run since.
            if occasion == Occasion::Timer {
                entry.follow_settling(time);
            }
            if let (Occasion::Timer, Some(last)) = (occasion, &mut entry.resize_settling) {
                if last.over {
                    entry.resize_settling = None;
                    entry.resize_edges = 0;
                    self.dirty.insert(entry.id);
                } else {
                    last.over = last.reached.is_some() || time >= last.deadline;
                }
            }
            if let (Occasion::Timer, Some((_, seen))) = (occasion, &mut entry.size_before_filling) {
                if std::mem::replace(seen, true) {
                    entry.size_before_filling = None;
                    self.dirty.insert(entry.id);
                }
            }
        }
        let cursor = match &self.cursor {
            CursorImageStatus::Surface(surface) => Some((surface, &self.cursor_frame)),
            _ => None,
        };
        let drag_icon = self.drag_icon.as_ref().map(|(surface, _)| (surface, &self.drag_icon_frame));
        for (surface, frame) in cursor.into_iter().chain(drag_icon) {
            if frame.is_due(time, occasion, self.follows_rendering, false) {
                let output = &self.output;
                smithay::desktop::utils::send_frames_surface_tree(
                    surface,
                    output,
                    time,
                    Some(Duration::ZERO),
                    |_, _| Some(output.clone()),
                );
            }
        }
        // Last, as what is applied now was not in the frame.
        self.clear_barriers(occasion);
    }

    // Requests from the UI

    /// Tells where the item that shows a toplevel is in the window of the UI.
    pub fn set_item_position(&mut self, id: u32, x: f32, y: f32) {
        // Nothing is kept for an id that is not a toplevel, as nothing would forget it.
        if self.entry(id).is_some() {
            let before = self.item_positions.insert(id, (x, y));
            self.window_changed |= before.is_some_and(|before| before != (x, y));
        }
    }

    /// Tells how near to the user a toplevel is. Higher is nearer.
    pub fn set_item_stacking(&mut self, id: u32, z: i32) {
        // Nothing is kept for an id that is not a toplevel, as nothing would forget it.
        if self.entry(id).is_some() {
            self.item_stacking.insert(id, z);
        }
    }

    /// Tells how all toplevels are stacked, bottom most first.
    pub fn set_stacking_order(&mut self, ids: &[u32]) {
        self.item_stacking.clear();
        for (z, &id) in (0..=i32::MAX).zip(ids) {
            self.set_item_stacking(id, z);
        }
    }

    /// The toplevel at a position in the window of the UI, and the position relative to
    /// it. Of toplevels that overlap, it is the one the UI told to be on top; one it told
    /// about is above one it did not. Otherwise it is the one that was activated last.
    ///
    /// A toplevel is where its window is, and where a popup or something else of it that takes the
    /// pointer reaches out of that. The latter only within what its item covers, as without a drag.
    fn toplevel_at(&self, x: f32, y: f32) -> Option<(u32, f32, f32)> {
        let recency = |id: u32| self.activation_order.iter().rposition(|other| *other == id);
        self.toplevels
            .iter()
            // One that is being hidden still has the size it had, see `follow_mapping()`.
            .filter(|entry| entry.announced && entry.mapped && !entry.minimized)
            .filter(|entry| !self.is_out_of_sight(entry.surface()))
            .filter_map(|entry| {
                let (left, top) = *self.item_positions.get(&entry.id)?;
                let geometry = entry.window.geometry();
                let (x, y) = (x - left, y - top);
                let inside = x >= 0.0 && y >= 0.0 && x < geometry.size.w as f32 && y < geometry.size.h as f32;
                let reaches_out = || {
                    let position = Point::<f64, Logical>::from((x as f64, y as f64));
                    let is_shown = |surface: &WlSurface| self.images.contains_key(&surface.id());
                    let in_surface = position + geometry.loc.to_f64();
                    crate::popup_order::surface_under(&entry.window, in_surface, is_shown, |s, states| {
                        self.counts(s, states)
                    })
                    .is_some()
                        && self.input_area(entry).to_f64().contains(position)
                };
                (inside || reaches_out()).then_some((entry.id, x, y))
            })
            // `None`, which is what was not told, orders below every `Some`.
            .max_by_key(|(id, ..)| (self.item_stacking.get(id).copied(), recency(*id)))
    }

    pub fn pointer_motion(&mut self, mut id: u32, mut x: f32, mut y: f32) {
        self.kept_from_drag = None;
        self.pointer_on_hidden = false;
        self.pointer_position = self.item_positions.get(&id).map(|(left, top)| (left + x, top + y));
        // What is dragged stays where it is when only what is below it is looked up again.
        // Nor is the same position told again, or a UI that reports it in answer never comes to rest.
        if self.dragging && !self.following && self.pointer_position != self.told_drag_position {
            self.tell_drag_position();
        }
        // While a button is down, the UI reports the pointer to the toplevel the button
        // went down in. What is dragged is meant for the toplevel the pointer is over.
        if self.dragging || self.drag_given_up {
            if let Some((left, top)) = self.item_positions.get(&id) {
                match self.toplevel_at(left + x, top + y) {
                    Some(target) => (id, x, y) = target,
                    None => return self.pointer_leave(),
                }
            }
        }
        // The button of a drag that was given up is still down. A client that got the pointer now
        // would get the release of a press it never saw: it has to wait for that.
        if self.drag_given_up {
            self.pointer_over = Some((id, x, y));
            self.look_under_pointer = true;
            return;
        }
        let Some(entry) = self.entry(id) else { return };
        if entry.moving || self.resize.is_some() {
            return;
        }
        // An application may go on reporting the pointer for a window that is gone from the UI.
        if !entry.mapped || entry.minimized || self.is_out_of_sight(entry.surface()) {
            self.pointer_leave();
            self.pointer_on_hidden = true;
            return;
        }
        // Popups and subsurfaces are of the same client.
        if self.is_kept_from_drag(entry.surface()) {
            self.pointer_leave();
            self.kept_from_drag = Some((id, x, y));
            return;
        }
        // The UI works relative to the window geometry, smithay relative to the surface.
        let offset = entry.window.geometry().loc.to_f64();
        let location = Point::<f64, Logical>::from((x as f64, y as f64));
        let focus = crate::popup_order::surface_under(
            &entry.window,
            location + offset,
            |s| self.images.contains_key(&s.id()),
            |s, states| self.counts(s, states),
        )
        .map(|(surface, origin)| (surface, origin.to_f64() - offset));
        self.pointer_over = Some((id, x, y));
        self.move_pointer(focus, location);
    }

    /// The same for a pointer that did not move, after windows did. Nobody is told what is known
    /// already, also while a menu has the pointer.
    pub fn pointer_rests(&mut self, id: u32, x: f32, y: f32) {
        self.at_rest = true;
        self.pointer_motion(id, x, y);
        self.at_rest = false;
    }

    /// The user is about to press or release a button or to scroll. That has to come where the
    /// pointer is, also if the client has not been told anymore.
    pub fn catch_up_with_pointer(&mut self) {
        if std::mem::take(&mut self.told_at_rest) >= MAX_TOLD {
            self.follow_pointer();
        }
    }

    /// Whether no button is down, and nothing is moved or resized.
    pub fn is_pointer_free(&self) -> bool {
        self.buttons_down.is_empty() && self.resize.is_none() && !self.toplevels.iter().any(|entry| entry.moving)
    }

    /// Whether the UI shows no toplevel with this id anymore: it is closed, hidden or minimized.
    pub fn is_put_away(&self, id: u32) -> bool {
        !self.entry(id).is_some_and(|entry| entry.announced && !entry.minimized)
    }

    /// Whether a toplevel is about to change: its client has not answered yet or not drawn in the
    /// size it was asked for, or the UI is still told a size from before.
    pub fn is_changing(&self, id: u32) -> bool {
        self.entry(id).is_some_and(|entry| {
            let drawn = entry.window.geometry().size;
            let unanswered = with_states(entry.surface(), |states| {
                let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() else { return false };
                let data = data.lock().unwrap();
                let acked = data.last_acked.as_ref().and_then(|state| state.size);
                // The last commit answered another size. `keep_size()` changes what was
                // acknowledged to what is drawn, which is nothing to wait for.
                !data.pending_configures().is_empty()
                    || (acked.is_some() && acked != data.current.size && acked != Some(drawn))
            });
            unanswered || entry.resize_settling.is_some() || entry.size_before_filling.is_some()
        })
    }

    /// Whether the client knows that the pointer is there. It is told positions on the surface.
    fn knows_pointer(&self, focus: Option<&(WlSurface, Point<f64, Logical>)>, location: Point<f64, Logical>) -> bool {
        let Some(pointer) = self.seat.get_pointer() else { return true };
        if self.held_pointer.as_ref().is_some_and(|held| held.motion.is_some()) {
            return false;
        }
        let on = self.motion_target().map(|(surface, _)| surface);
        match (focus, &self.pointer_origins[0]) {
            (None, _) => on.is_none(),
            (Some((surface, origin)), Some((known, at))) => {
                on.as_ref() == Some(surface)
                    && known == surface
                    && location - *origin == pointer.current_location() - *at
            }
            _ => false,
        }
    }

    /// Gives the pointer to what is under it once something in the window it is on has moved, has
    /// changed or is gone, without waiting for it to move. While a button is down it stays with the
    /// surface that got the press. That of a drag belongs to no surface: the target of the drag is
    /// what is under the pointer, and is told when that is another surface than before. If nothing is
    /// different, the client is told nothing, and neither is one that has changed its window in
    /// answer too often, see `MAX_TOLD`.
    fn follow_pointer(&mut self) {
        let stays = !self.buttons_down.is_empty() && !self.has_drag_grab();
        if stays || !std::mem::take(&mut self.look_under_pointer) {
            return;
        }
        let Some((id, mut x, mut y)) = self.pointer_over.or(self.kept_from_drag) else { return };
        // The item may have moved since the pointer was reported, which did not move. If the item
        // did not either, rounding must not make another position of it. Below a drag, `toplevel_at()`
        // worked the place out from those of the items, so it changes with them in any case.
        let item_tells = !self.pointer_stays_on_item || self.has_drag_grab();
        if let (Some((at_x, at_y)), Some((left, top))) = (self.pointer_position, self.item_positions.get(&id)) {
            if item_tells && (left + x, top + y) != (at_x, at_y) {
                (x, y) = (at_x - left, at_y - top);
            }
        }
        // The item of a toplevel that was put aside may be gone without a word about the pointer.
        if self.entry(id).is_some_and(|entry| entry.announced && !entry.minimized) {
            self.following = true;
            self.pointer_motion(id, x, y);
            self.following = false;
        }
    }

    /// The toplevel that has the pointer, and where the pointer is in the window of the UI if
    /// the UI told where the item is. Nothing while something is moved or resized. During a drag,
    /// and until the button is up after one that was given up, it is the toplevel the button went
    /// down in, whose item the UI reports the pointer to: the cursor changes then, too.
    pub fn pointer_on_item(&self) -> Option<(u32, (f32, f32))> {
        let in_drag = self.dragging || self.drag_given_up;
        let id = if in_drag { self.pressed_toplevel? } else { self.pointer_over?.0 };
        Some((id, self.pointer_position?))
    }

    /// Takes a drag off a surface that is about to be destroyed, while the surface still says
    /// which client it is of. smithay cannot send `leave` afterwards with libwayland-server.
    /// `follow_pointer()` then tells what is under the drag.
    pub fn leave_drag_target(&mut self, gone: &WlSurface) {
        if !self.has_drag_grab() || self.drag_over.as_ref() != Some(gone) {
            return;
        }
        let Some(pointer) = self.seat.get_pointer() else { return };
        self.look_under_pointer = true;
        self.send_motion(None, pointer.current_location());
    }

    /// Has the pointer looked up again, as a subsurface was taken out of its tree.
    pub fn subsurface_removed(&mut self) {
        self.look_under_pointer = true;
    }

    /// Has the pointer looked up again if it, or what is dragged, is on a surface that is about to
    /// be destroyed, or on a subsurface below that one, which goes from the window with it.
    fn look_again_if_under_pointer(&mut self, gone: &WlSurface) {
        let mut under = self.motion_target().map(|(surface, _)| surface);
        while let Some(surface) = under {
            if surface == *gone {
                self.look_under_pointer = true;
                return;
            }
            under = get_parent(&surface);
        }
    }

    /// Tells the UI where in its window to draw what is dragged.
    fn tell_drag_position(&mut self) {
        self.told_drag_position = self.pointer_position;
        if let Some((x, y)) = self.pointer_position {
            self.queue(Event::DragMoved { x, y });
        }
    }

    pub fn pointer_leave(&mut self) {
        self.pointer_over = None;
        self.pointer_on_hidden = false;
        let Some(pointer) = self.seat.get_pointer() else { return };
        let held = self.held_pointer.as_ref().and_then(|held| held.motion.as_ref());
        let location = held.map_or_else(|| pointer.current_location(), |(_, location)| *location);
        self.move_pointer(None, location);
        self.kept_from_drag = None;
    }

    /// Whether something is dragged that the client of this surface must not be told about. A
    /// drag without a source is only told to the client it is from, without any offer.
    fn is_kept_from_drag(&self, surface: &WlSurface) -> bool {
        if !self.has_drag_grab() {
            return false;
        }
        let Some(client) = surface.client() else { return true };
        if !self.offers.drag_has_source() {
            // smithay does not tell another client that such a drag is over it, but at the end that
            // it has left.
            return self.drag_origin.as_ref().map(|origin| &origin.client) != Some(&client.id());
        }
        !can_take_drags(&client)
    }

    fn move_pointer(&mut self, focus: Option<(WlSurface, Point<f64, Logical>)>, location: Point<f64, Logical>) {
        if self.at_rest || self.following {
            let on = self.motion_target().map(|(surface, _)| surface);
            let same = on.as_ref() == focus.as_ref().map(|(surface, _)| surface);
            // The target of a drag is told of another place on the same surface with the next motion
            // of the user only. Many draw whenever they are told, which would never end. The drop has
            // to come where the drag is, and is the last that is told.
            let is_news = self.dropping && !self.knows_pointer(focus.as_ref(), location);
            if same && self.has_drag_grab() && !is_news {
                // After the drag, the pointer is given the right place.
                self.look_under_pointer = true;
                return;
            }
            if !self.knows_pointer(focus.as_ref(), location) {
                // What one client was told is not held against the next. The pointer may have been
                // on nothing in between.
                let client = focus.as_ref().and_then(|(surface, _)| surface.client()).map(|client| client.id());
                if client.is_some() && client != self.told_client {
                    self.told_at_rest = 0;
                    self.told_client = client;
                }
                if same && on.is_some() && self.told_at_rest >= MAX_TOLD {
                    // To be told once the user does something.
                    self.look_under_pointer = true;
                    return;
                }
                self.told_at_rest = self.told_at_rest.saturating_add(1);
            } else if self.at_rest {
                return;
            }
        }
        self.pointer_taken_from = None;
        if let Some((surface, stays)) = self.motion_target() {
            let stays = stays || focus.as_ref().is_some_and(|(to, _)| *to == surface);
            if stays && is_behind(&surface) {
                self.hold_pointer(surface).motion = Some((focus, location));
                return;
            }
        }
        // This motion takes the place of the one before it, which leaves what was scrolled.
        if let Some(held) = &mut self.held_pointer {
            held.motion = None;
        }
        self.release_pointer();
        self.send_motion(focus, location);
    }

    /// The surface that is told when the pointer moves on it, and whether it also is when the
    /// pointer moves elsewhere, as it is while a button is down.
    fn motion_target(&self) -> Option<(WlSurface, bool)> {
        let pointer = self.seat.get_pointer()?;
        let grab = |_, grab: &dyn PointerGrab<Self>| {
            (grab.downcast_ref::<DnDGrab<Self>>().is_some(), pressed_surface(grab).is_some())
        };
        // During a drag no surface has the pointer.
        match pointer.with_grab(grab) {
            Some((true, _)) => self.drag_over.clone().map(|surface| (surface, false)),
            click => pointer.current_focus().map(|surface| (surface, click == Some((false, true)))),
        }
    }

    /// What is kept for the client of the surface that is told about the pointer.
    fn hold_pointer(&mut self, surface: WlSurface) -> &mut HeldPointer {
        if self.held_pointer.as_ref().is_some_and(|held| held.surface != surface) {
            self.held_pointer = None;
        }
        self.held_pointer.get_or_insert(HeldPointer { surface, motion: None, scrolled: (0.0, 0.0) })
    }

    /// Tells the client that has the pointer what was kept for it, be it that it reads again or
    /// that something follows that has to come after this. Not to be called by a grab of the
    /// pointer, like everything else that asks the pointer for something.
    fn release_pointer(&mut self) {
        let Some(held) = self.held_pointer.take() else { return };
        // The pointer can have been taken from the surface, for a drag or because it is gone.
        if self.motion_target().is_none_or(|(surface, _)| surface != held.surface) {
            return;
        }
        if let Some((focus, location)) = held.motion {
            if focus.as_ref().is_none_or(|(surface, _)| surface.is_alive()) {
                self.send_motion(focus, location);
            }
        }
        if held.scrolled != (0.0, 0.0) {
            self.send_axis(held.scrolled.0, held.scrolled.1);
        }
    }

    /// The same before the client with the keyboard gets a key: scrolling means something else
    /// with Ctrl. Another client is not told about keys, so typing must not fill its connection.
    fn release_pointer_before_key(&mut self) {
        let Some(held) = &self.held_pointer else { return };
        let focus = self.seat.get_keyboard().and_then(|keyboard| keyboard.current_focus());
        if focus.is_some_and(|focus| focus.id().same_client_as(&held.surface.id())) {
            self.release_pointer();
        }
    }

    fn send_motion(&mut self, focus: Option<(WlSurface, Point<f64, Logical>)>, location: Point<f64, Logical>) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        // What the client has been told is not told again: some take that for a new hover. A grab
        // of the pointer may still repeat it, except that of an open menu, which would only pass it
        // on: the client may draw in the meantime, see follow_pointer().
        let passes_on = |_, grab: &dyn PointerGrab<Self>| {
            grab.downcast_ref::<PointerGrabOfPopup>().is_some_and(|grab| grab.open_menu().is_some())
        };
        let told = pointer.with_grab(passes_on).unwrap_or(true)
            && focus.as_ref().is_some_and(|(surface, _)| pointer.current_focus().as_ref() == Some(surface))
            && self.pointer_origins[0] == focus
            && pointer.current_location() == location;
        if told {
            // This never counts as use of the pointer, it only takes that from who lost it.
            self.used_with_pointer.moved(&pointer);
            return;
        }
        let event = MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time: self.time() };
        let surface = focus.as_ref().map(|(surface, _)| surface.clone());
        pointer.motion(self, focus.clone(), &event);
        // While a button is down, the pointer stays with what got the press, and where that was.
        let pressed = pointer.with_grab(|_, grab| pressed_surface(grab));
        self.pointer_origins = [pressed.flatten().unwrap_or_else(|| focus.clone()), focus.clone()];
        self.used_with_pointer.moved(&pointer);
        pointer.frame(self);
        // Not `dragging`, which goes by the last drag that ended or began.
        if pointer.with_grab(|_, grab| grab.downcast_ref::<DnDGrab<Self>>().is_some()) == Some(true) {
            self.offers.drag_moved(&self.display_handle.backend_handle(), surface.as_ref());
            if let Some(origin) = self.drag_origin.as_ref().filter(|_| !self.offers.drag_has_source()) {
                tell_own_client(&self.display_handle, origin, self.drag_over.as_ref(), focus.as_ref(), &event);
            }
            self.drag_over = surface;
        }
    }

    /// Tells a client what is held back about the pointer before it gets another `wl_pointer`,
    /// which would otherwise enter at a position that is not the last.
    pub fn release_pointer_of(&mut self, client: &Client) {
        if self.held_pointer.as_ref().is_some_and(|held| held.surface.client().as_ref() == Some(client)) {
            self.release_pointer();
        }
    }

    /// The surface of this client the pointer is on, where on it, and the serial it entered with.
    pub fn pointer_on(&self, client: &Client) -> Option<(WlSurface, Point<f64, Logical>, Serial)> {
        let pointer = self.seat.get_pointer()?;
        let surface = pointer.current_focus().filter(|surface| surface.client().as_ref() == Some(client))?;
        let (_, origin) = self.pointer_origins.iter().flatten().find(|(known, _)| *known == surface)?;
        Some((surface, pointer.current_location() - *origin, pointer.last_enter()?))
    }

    /// Ends the drag and the selections whose source was destroyed, by its client, which is how
    /// some cancel a drag, or with it. Nothing is dropped, and the client that has the keyboard is
    /// told that there is nothing to paste anymore.
    fn end_what_lost_its_source(&mut self) {
        if self.offers.has_lost_drag() || self.has_lost_drag_client() {
            self.give_up_drag();
        }
        if self.offers.take_lost_selection(SelectionTarget::Clipboard) {
            clear_data_device_selection(&self.display_handle, &self.seat);
            self.offers.tell_focused(&self.display_handle, SelectionTarget::Clipboard, true);
        }
        if self.offers.take_lost_selection(SelectionTarget::Primary) {
            clear_primary_selection(&self.display_handle, &self.seat);
            self.offers.tell_focused(&self.display_handle, SelectionTarget::Primary, true);
        }
    }

    /// Whether the client that drags something is gone. Without a source, nothing else tells.
    fn has_lost_drag_client(&self) -> bool {
        let handle = self.display_handle.backend_handle();
        let is_gone = |origin: &DragOrigin| handle.get_client_data(origin.client.clone()).is_err();
        self.dragging && self.drag_origin.as_ref().is_some_and(is_gone)
    }

    /// Ends the drag that is going on without a drop, and tells whether there was one. Its target
    /// gets `leave`, its source `cancelled` if it still exists, and the icon goes.
    ///
    /// The button is still down then. Its press became the drag, so no client is to see it go up,
    /// or anything else of the pointer before that.
    fn give_up_drag(&mut self) -> bool {
        let Some(pointer) = self.seat.get_pointer().filter(|_| self.has_drag_grab()) else { return false };
        // Or smithay would take the end for a drop, wherever the pointer is by then.
        let offers = self.offers.take_drag_offers();
        crate::receive::refuse_drag(&self.display_handle.backend_handle(), self, offers);
        // Away from the target, or it would get the pointer with the end of the drag.
        self.move_pointer(None, pointer.current_location());
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
        pointer.unset_grab(self, serial, time);
        pointer.frame(self);
        self.offers.drag_ended();
        // What is under the pointer gets it once the button is up. A window that was kept from the
        // drag is not known to have it: kept_from_drag stays for pointer_button() to find.
        self.look_under_pointer = true;
        self.drag_given_up = !self.buttons_down.is_empty();
        // The press is over for the clients, see has_press(), but its window is still the one whose
        // item tells when the button goes up: if it goes first, end_pointer_use() has to find it.
        // If it went along with the drag, follow_destroyed() must not take that for a press that
        // is left and release the button, or what is below would get the pointer right away.
        if self.pressed_toplevel.is_some_and(|id| self.entry(id).is_none()) {
            self.pressed_toplevel = None;
        }
        true
    }

    /// The surface of the toplevel that was activated last, if it still is the active one.
    fn active_surface(&self) -> Option<&WlSurface> {
        self.toplevels.iter().find(|entry| entry.is_active()).map(ToplevelEntry::surface)
    }

    pub fn is_active_toplevel(&self, id: u32) -> bool {
        self.entry(id).is_some_and(ToplevelEntry::is_active)
    }

    /// Whether the active toplevel is of the client of this surface. The keyboard can be
    /// elsewhere: a client that has only the pointer can open a menu, which takes it.
    fn has_active_toplevel(&self, surface: &WlSurface) -> bool {
        self.active_surface().is_some_and(|active| active.id().same_client_as(&surface.id()))
    }

    /// Ends the keyboard's part of the grab of a popup, and gives the keyboard to the active
    /// toplevel, which need not be that of the popup. Does nothing if there is no such part, or
    /// if it is that of another popup by now.
    ///
    /// Called by the grab of the pointer, which must not be asked for anything here.
    pub fn end_keyboard_grab(&mut self, popup: &PopupGrab<State>) {
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        // The same as smithay looks at.
        if !keyboard.has_grab(popup.serial()) && !popup.previous_serial().is_some_and(|it| keyboard.has_grab(it)) {
            return;
        }
        keyboard.unset_grab(self);
        let Some(active) = self.active_surface().cloned() else {
            // Not clear_keyboard_focus(), which asks the pointer.
            self.send_key_releases();
            self.unset_keyboard_focus();
            return;
        };
        if popup.keyboard_grab_start_data().focus.as_ref() != Some(&active) {
            // Keys that are down belong to the window they were pressed in, menus included.
            self.send_key_releases();
        }
        self.give_back_modifiers();
        self.tell_selections(active.client());
        keyboard.set_focus(self, Some(active), SERIAL_COUNTER.next_serial());
    }

    /// Whether the client of an object has the keyboard.
    pub fn client_has_keyboard(&self, object: &impl Resource) -> bool {
        self.seat.get_keyboard().is_some_and(|keyboard| keyboard.client_of_object_has_focus(&object.id()))
    }

    /// Tells a client what the clipboard is, unless it was the last one to be told. To be called
    /// before it gets the keyboard, as the protocol has it: `focus_changed()` comes after, and tells
    /// the primary selection. Without a client, the next one is told in any case.
    fn tell_selections(&mut self, client: Option<Client>) {
        if self.offers.is_focused(client.as_ref()) {
            return;
        }
        self.offers.focus_changed(&self.display_handle, client.as_ref());
    }

    /// Ends the keyboard's part of the grab of popups that are gone. Smithay would notice with
    /// the next key only, which it would still send to the toplevel the popups belonged to.
    fn end_grab_without_popup(&mut self) {
        let ended = self.seat.get_pointer().and_then(|pointer| {
            pointer.with_grab(|_, grab| grab.downcast_ref::<PointerGrabOfPopup>()?.without_popup()).flatten()
        });
        if let Some(mut popup) = ended {
            self.end_keyboard_grab(&popup);
            // The client can have kept a popup whose window is gone, which smithay would still count.
            popup.ungrab(PopupUngrabStrategy::All);
            // Otherwise the pointer's part ends with the next motion or button.
            self.keep_press();
        }
    }

    /// Puts a grab for the press that is going on in the place of that of a menu that is closed, as any
    /// other press has one: the pointer stays with the window that has it until the button is up, and
    /// comes to nobody if it was in the menu or has left the client. Tells whether there is a press.
    fn keep_press(&mut self) -> bool {
        let (Some(pointer), Some(serial)) = (self.seat.get_pointer(), self.press_serial) else { return false };
        let Some(&button) = self.buttons_down.iter().next() else { return false };
        let pressed = self.pressed_toplevel.and_then(|id| self.entry(id)).map(|entry| entry.surface().clone());
        let on = pointer.current_focus().filter(|on| pressed.as_ref() == Some(&root_surface(on)));
        let focus = self.pointer_origins.iter().flatten().find(|(surface, _)| on.as_ref() == Some(surface)).cloned();
        let press = GrabStartData { focus, button, location: pointer.current_location() };
        pointer.set_grab(self, DragPress::after_menu(press), serial, Focus::Keep);
        true
    }

    /// Gives the keyboard back when a client has closed a popup of the menu that is open: to the
    /// menu a submenu was in, or to the active toplevel if nothing of the menu is left. smithay
    /// would do so with the next key only, but the popup on top has the keyboard at any time.
    ///
    /// Not only in `refresh()`, which comes after the answers to the other requests that were read
    /// along: Qt asks for a `wl_display.sync` when it closes a popup, and closes every other one,
    /// that which it opens in its place included, if it has not got the keyboard by the answer.
    pub fn return_keyboard_from_popup(&mut self) {
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        // Menus of input methods never have the keyboard. Nothing else grabs it.
        if !keyboard.is_grabbed() {
            return;
        }
        // Which window is active counts here, as in `grab()`.
        self.follow_destroyed();
        self.end_grab_without_popup();
        if !keyboard.is_grabbed() {
            return;
        }
        let Some(popup) = self.open_menu() else { return };
        let Some(menu) = popup.current_grab() else { return };
        if keyboard.current_focus().as_ref() != Some(&menu) && self.popups.find_popup(&menu).is_some() {
            // With the grab on, the first key that goes back would already take the keyboard to the
            // menu, which would be told of the others as down.
            keyboard.unset_grab(self);
            self.give_back_modifiers();
            self.tell_selections(menu.client());
            keyboard.set_focus(self, Some(menu), SERIAL_COUNTER.next_serial());
            keyboard.set_grab(self, PopupKeyboardGrab::new(&popup), popup.serial());
        }
    }

    /// Closes the menu that has the keyboard if this is so for the surface of its toplevel, and
    /// gives the keyboard to the active toplevel. While the menu is open, it ignores a new focus.
    ///
    /// Menus of input methods never have the keyboard, and are left open: see `close_menu_of()`.
    fn close_menu_if(&mut self, is_to_close: impl FnOnce(&WlSurface) -> bool) {
        // The keyboard is only ever grabbed for popups. Without that the pointer must not be asked
        // for anything, as it may be its grab that is just ending.
        let grab = self.seat.get_keyboard().and_then(|keyboard| keyboard.grab_start_data());
        if !grab.and_then(|grab| grab.focus).is_some_and(|toplevel| is_to_close(&toplevel)) {
            return;
        }
        if let Some(popup) = self.open_menu() {
            self.close_menu(popup);
        }
    }

    /// Closes the menu that is open if this is so for the surface of its toplevel, also one of an
    /// input method. Not to be called by a grab of the pointer.
    fn close_menu_of(&mut self, is_to_close: impl FnOnce(&WlSurface) -> bool) {
        let Some(menu) = self.open_menu() else { return };
        if menu.keyboard_grab_start_data().focus.as_ref().is_some_and(is_to_close) {
            self.close_menu(menu);
        }
    }

    /// Something was pressed that belongs to no client. Menus without a grab, like those of Firefox and
    /// Chromium, are closed by their clients when the keyboard leaves the window, so that is taken
    /// from the active one for a moment if it has a popup. Nobody can tell a menu from a tooltip.
    ///
    /// Apart from that, all is to be as before. The keyboard never was with anybody else, so
    /// `Activation` hears nothing of it, and the serials the client has stay good for a token.
    /// Modifiers stay down, as the UI does not press them again for the same window: the client is
    /// told of them with the `enter`.
    fn leave_ungrabbed_popups(&mut self) {
        // A menu with a grab is closed by the press itself.
        let Some(keyboard) = self.seat.get_keyboard().filter(|keyboard| !keyboard.is_grabbed()) else { return };
        let Some(active) = self.active_surface().cloned() else { return };
        // A client that does not read would only have more and more to read with every press.
        if keyboard.current_focus().as_ref() != Some(&active) || is_behind(&active) {
            return;
        }
        if !PopupManager::popups_for_surface(&active).any(|(p, _)| self.images.contains_key(&p.wl_surface().id())) {
            return;
        }
        self.release_all_but_modifiers();
        let before = self.interrupted_field.take().map_or(self.text_inputs.told(), |field| field.before);
        if before.enabled {
            let until = self.start.elapsed() + FIELD_RETURNS;
            self.interrupted_field = Some(InterruptedField { surface: active.clone(), before, until });
        }
        keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
        // As in unset_keyboard_focus().
        self.text_inputs.set_focus(None);
        self.tell_selections(None);
        self.tell_selections(active.client());
        keyboard.set_focus(self, Some(active), SERIAL_COUNTER.next_serial());
    }

    /// Keeps from the UI that a text field is gone while its client may be about to enable it again,
    /// or an on-screen keyboard would go away and come back. Takes and returns what is to be told.
    ///
    /// Chromium names the cursor of a field nobody has typed into only when it enables it for the second
    /// time. An on-screen keyboard may wait for that, and is not to come for a press on nothing, so the
    /// UI hears of such a cursor with the next change.
    fn without_interruption(&mut self, change: Option<crate::TextInput>) -> Option<crate::TextInput> {
        let Some(field) = &self.interrupted_field else { return change };
        let now = self.text_inputs.told();
        // Until the client has said where the cursor is, not all is known again.
        let is_back = now.enabled && now.cursor.is_some();
        let has_keyboard = self.text_inputs.focus.as_ref() == Some(&field.surface);
        if has_keyboard && !is_back && self.start.elapsed() < field.until {
            return None;
        }
        let before = self.interrupted_field.take()?.before;
        let known = crate::TextInput { cursor: now.cursor.filter(|_| before.cursor.is_some()), ..now };
        (known != before).then_some(now)
    }

    /// Whether a popup has a grab that is not of the client of this surface.
    fn popup_of_another_client_grabs(&self, surface: &WlSurface) -> bool {
        let is_of_another = |_, grab: &dyn PointerGrab<State>| {
            grab.downcast_ref::<PointerGrabOfPopup>().is_some_and(|grab| grab.is_of_another_client(surface))
        };
        self.seat.get_pointer().and_then(|pointer| pointer.with_grab(is_of_another)).unwrap_or(false)
    }

    /// Keeps the pointer from the clients while the UI moves or resizes the window of this surface.
    fn take_pointer_from(&mut self, surface: &WlSurface) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        self.menu_press = None;
        self.press_serial = None;
        self.release_pointer();
        // The popup with the text field stays when it is the on-screen keyboard that is moved.
        if !self.popup_of_another_client_grabs(surface) {
            let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
            pointer.unset_grab(self, serial, time);
        }
        self.pointer_leave();
        self.pointer_taken_from = self.toplevel_of(surface);
    }

    pub fn pointer_button(&mut self, button: u32, pressed: bool) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        // The button of a drag goes down again. The item that would have told that it was up is gone,
        // with the window of the press or with one the drag went on to: this must not have the next
        // click end in a drop. Without a drag this does nothing.
        if pressed && self.buttons_down.contains(&button) {
            self.give_up_drag();
        }
        // Nobody tells when the button of a drag that was given up goes up if its window is gone, with
        // the item that would have. Another button that goes down is not to wait for that, and one
        // that goes down again was up meanwhile: this is a press like any other.
        if pressed && self.drag_given_up {
            let untold = self.pressed_toplevel.is_none();
            for down in self.buttons_down.clone() {
                if untold || down == button {
                    self.pointer_button(down, false);
                }
            }
            self.follow_pointer();
        }
        // Clients are only told about changes.
        let changed = if pressed { self.buttons_down.insert(button) } else { self.buttons_down.remove(&button) };
        if !changed {
            return;
        }
        self.release_pointer();
        // A click with Shift means something else.
        self.give_back_modifiers();
        if pressed {
            self.text_inputs.pressed(true);
            // smithay would close it as well, but the press would then get no grab, unlike any other.
            let focus = pointer.current_focus();
            let closed = |_, grab: &dyn PointerGrab<Self>| {
                grab.downcast_ref::<PointerGrabOfPopup>()?.closed_by_press(focus.as_ref())
            };
            if let Some(menu) = pointer.with_grab(closed).flatten() {
                self.close_menu(menu);
            } else if self.buttons_down.len() == 1 && focus.is_none() && self.pointer_taken_from.is_none() {
                self.leave_ungrabbed_popups();
            }
        }
        if self.buttons_down.is_empty() && self.has_drag_grab() {
            // The target can have moved what is below the drag since the last motion.
            self.dropping = true;
            self.follow_pointer();
            self.dropping = false;
            // Whether the target reads or not.
            self.release_pointer();
        }
        if self.buttons_down.is_empty() {
            // This drops what is dragged.
            crate::receive::tell_last_action(&self.display_handle.backend_handle(), self);
        }
        let state = if pressed { ButtonState::Pressed } else { ButtonState::Released };
        let event = ButtonEvent { button, state, serial: SERIAL_COUNTER.next_serial(), time: self.time() };
        pointer.button(self, &event);
        pointer.frame(self);

        if pressed {
            self.turned_to(pointer.current_focus().as_ref());
        }
        if pressed && self.buttons_down.len() == 1 {
            // Asked for after the press, which may have ended the grab of a popup and so have
            // given the pointer to another surface. Nobody has it when the button goes down
            // again after a move or resize without any motion in between.
            let focus = pointer.current_focus();
            let in_menu = self.open_menu().is_some()
                && focus.as_ref().is_some_and(|surface| !self.popup_of_another_client_grabs(surface));
            self.menu_press = in_menu.then_some((event.serial, button));
            self.press_serial = Some(event.serial);
            self.pressed_toplevel = focus.map_or(self.pointer_taken_from, |surface| self.toplevel_of(&surface));
        }
        if self.buttons_down.is_empty() {
            self.text_inputs.pressed(false);
            self.pressed_toplevel = None;
            self.menu_press = None;
            self.press_serial = None;
            self.drag_given_up = false;
            for entry in self.toplevels.iter_mut().filter(|t| t.moving) {
                entry.moving = false;
                self.dirty.insert(entry.id);
            }
            self.end_resize();
        }
        // After a drag, smithay gives the pointer to what the drag was over. It knows nothing of
        // a window that was left out.
        if !self.has_drag_grab() {
            if let Some((id, x, y)) = self.kept_from_drag.take() {
                self.pointer_motion(id, x, y);
            }
        }
        // The UI can minimize a window for a press before it tells of that. It was given to nobody, and
        // ends as if it had come first, see end_pointer_use(): nobody may tell that the button is up.
        if pressed && self.pointer_on_hidden && self.buttons_down.len() == 1 {
            self.pointer_button(button, false);
        }
    }

    /// Follows the pointer with the edges a client asked to be resized by. The distance
    /// is how far the pointer is from where the button went down.
    pub fn resize_drag(&mut self, id: u32, dx: i32, dy: i32) {
        let Some(grab) = self.resize.as_ref().filter(|grab| grab.id == id) else { return };
        let (edges, initial) = (grab.edges, grab.initial_size);
        let Some(entry) = self.toplevels.iter_mut().find(|t| t.id == id) else { return };
        // From here on the size is the user's.
        (entry.filled_in, entry.taken) = (false, None);

        let mut size = initial;
        if edges & EDGE_LEFT != 0 {
            size.w = size.w.saturating_sub(dx);
        } else if edges & EDGE_RIGHT != 0 {
            size.w = size.w.saturating_add(dx);
        }
        if edges & EDGE_TOP != 0 {
            size.h = size.h.saturating_sub(dy);
        } else if edges & EDGE_BOTTOM != 0 {
            size.h = size.h.saturating_add(dy);
        }
        let (min, max) = with_states(entry.surface(), |states| {
            let mut cached = states.cached_state.get::<SurfaceCachedState>();
            let current = cached.current();
            (current.min_size, current.max_size)
        });
        let limit = |length: i32, min: i32, max: i32| {
            let length = length.clamp(min.clamp(1, crate::MAX_SIZE), crate::MAX_SIZE);
            if max > 0 {
                length.min(max)
            } else {
                length
            }
        };
        size.w = limit(size.w, min.w, max.w);
        size.h = limit(size.h, min.h, max.h);

        let toplevel = entry.toplevel();
        toplevel.with_pending_state(|state| {
            state.size = Some(size);
            state.states.set(xdg_toplevel::State::Resizing);
        });
        // For a client that is behind, the last size is sent with `send_frames()`.
        if !is_behind(entry.surface()) {
            entry.send_pending_configure(self.output_size);
        }
    }

    /// Whether an item moves by what the size of its toplevel changes, to keep the opposite edge in
    /// place. It does so in `changed` callbacks. Slint runs them before it calls the notifier with
    /// `BeforeRendering`, so a size the UI is told in there is shown before the item has moved.
    pub fn moves_with_size(&self) -> bool {
        self.toplevels.iter().any(|entry| entry.resize_edges & (EDGE_TOP | EDGE_LEFT) != 0)
    }

    fn end_resize(&mut self) {
        let Some(grab) = self.resize.take() else { return };
        let Some(entry) = self.toplevels.iter_mut().find(|t| t.id == grab.id) else { return };
        let toplevel = entry.toplevel();
        let size = toplevel.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Resizing);
            state.size
        });
        entry.send_pending_configure(self.output_size);
        // The item showing the toplevel keeps the opposite edges in place until the client has
        // drawn in the last size and the item has moved by it. It may not have, even if the
        // client has the size already.
        let drawn = entry.window.geometry().size;
        let size = size.unwrap_or(drawn);
        let now = self.start.elapsed();
        entry.resize_settling = Some(ResizeSettling {
            size,
            since: None,
            preceding: None,
            serial: None,
            deadline: now + RESIZE_SETTLE_TIME,
            limit: now + RESIZE_SETTLE_LIMIT,
            seen: (None, None),
            reached: None,
            over: false,
        });
        entry.follow_settling(now);
        self.dirty.insert(grab.id);
    }

    /// Scrolls by a distance in logical pixels, in the direction Slint reports it.
    pub fn pointer_axis(&mut self, delta_x: f32, delta_y: f32) {
        if delta_x == 0.0 && delta_y == 0.0 {
            return;
        }
        // Without a surface that has the pointer, as during a drag, nobody is told.
        let Some(surface) = self.seat.get_pointer().and_then(|pointer| pointer.current_focus()) else { return };
        // Zooming, for instance, goes by the modifiers. Also before scrolling that is held back,
        // which keys are not: the client may read again before the next key.
        self.give_back_modifiers();
        if is_behind(&surface) {
            let scrolled = &mut self.hold_pointer(surface).scrolled;
            let add = |sum: f32, delta: f32| (sum + delta).clamp(-MAX_SCROLLED, MAX_SCROLLED);
            *scrolled = (add(scrolled.0, delta_x), add(scrolled.1, delta_y));
            return;
        }
        self.release_pointer();
        self.send_axis(delta_x, delta_y);
    }

    fn send_axis(&mut self, delta_x: f32, delta_y: f32) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        // What is left over of one client's scrolling is none of another's.
        let client = pointer.current_focus().and_then(|surface| surface.client()).map(|client| client.id());
        if self.scrolled.0 != client {
            self.scrolled = (client, [0.0; 2]);
        }
        // Slint reports 60 pixels per wheel notch and how far the content moves.
        // Wayland wants 15 units per notch and how far the view moves.
        let mut frame = AxisFrame::new(self.time()).source(AxisSource::Wheel);
        let axes = [(Axis::Horizontal, delta_x), (Axis::Vertical, delta_y)];
        for ((axis, delta), rest) in axes.into_iter().zip(&mut self.scrolled.1) {
            if delta != 0.0 {
                // Many small steps have to add up to whole notches.
                *rest += -delta * 2.0;
                let v120 = rest.round();
                *rest -= v120;
                frame = frame.value(axis, -delta as f64 / 4.0).v120(axis, v120 as i32);
            }
        }
        pointer.axis(self, frame);
        pointer.frame(self);
    }

    /// Whether the user holds Shift and AltGr.
    fn held_levels(&self, keymap: &Keymap) -> (bool, bool) {
        let level3 = keymap.level3();
        let held = |is: &dyn Fn(Keycode) -> bool| self.pressed_keys.values().any(|k| is(*k));
        (held(&|k| keymap.is_shift(k)), held(&|k| Some(k) == level3))
    }

    /// Which of the keys that are down a release is about, by the text they were pressed with.
    ///
    /// Slint names a key by what it types at that moment. After Shift or AltGr went down or up
    /// while a key was down, its release has another text than its press, and maybe that of
    /// another key. Something that types always goes up for the release of a character, as the
    /// client would repeat a key that is left down without end. If it is the wrong one of two
    /// keys, the other follows with the next release.
    ///
    /// NumLock does the same to the keys of a keypad. No modifier held here tells about that.
    fn released_keys(&self, keymap: &Keymap, text: &str) -> Vec<String> {
        let name = text.to_lowercase();
        if self.pressed_keys.contains_key(&name) {
            return vec![name];
        }
        // The same key at another level.
        if let Some(resolved) = keymap.resolve(text) {
            let keycode = resolved.location.keycode;
            if let Some((name, _)) = self.pressed_keys.iter().find(|(_, k)| **k == keycode) {
                return vec![name.clone()];
            }
        }
        // Keys pressed with the Shift and AltGr of now would have been released with their name,
        // unless they are of a keypad and NumLock changed.
        let held = self.held_levels(keymap);
        let renamed: Vec<&String> =
            self.pressed_keys.keys().filter(|name| self.pressed_with.get(*name) != Some(&held)).collect();
        if let Some(name) = renamed.iter().find(|name| on_same_keypad_key(name, text)) {
            return vec![name.to_string()];
        }
        // The other name of a keypad key after NumLock changed, which may be any key that is down.
        // It can also be that of another key, like End: if that is down, it was taken above, and
        // its release then finds the keypad key here.
        let keypad = self.pressed_keys.keys().find(|name| on_same_keypad_key(name, text));
        if !is_character(text) {
            return keypad.into_iter().cloned().collect();
        }
        // The text is what the key types on a layout of the host that differs from the keymap of
        // the clients. Which key that is cannot be told. Space can be renamed, too: some layouts
        // have a no-break space on another level.
        let types = |name: &&String| is_character(name) || *name == " ";
        let typed: Vec<String> = renamed.into_iter().filter(types).cloned().collect();
        if !typed.is_empty() {
            return typed;
        }
        // The release of a press that left nothing down is about none of the keys that type. One
        // of a keypad still goes up, as it may be the other name of this: a release that Slint
        // never sent leaves the name here, and must not keep that key down.
        if self.gone_presses.contains(&name) {
            return keypad.into_iter().cloned().collect();
        }
        // Not every backend tells about AltGr. So what was released can be a key that types as well
        // as one of a keypad, and neither may stay down: both go up.
        keypad.into_iter().chain(self.pressed_keys.keys().filter(types)).cloned().collect()
    }

    pub fn key(&mut self, text: &str, pressed: bool) {
        // Escape gives up a drag, which clients do not do themselves: they get the key and ignore
        // it. Whoever has the keyboard is not told about a key that was used up like this, be it
        // its press, its repetition or its release. An Escape that a client has as down since
        // before the drag is that client's: its repetition gives up nothing, and it goes up there.
        if text == ESCAPE {
            if pressed && !self.pressed_keys.contains_key(ESCAPE) && self.give_up_drag() {
                self.escape_kept = true;
            }
            if self.escape_kept {
                self.escape_kept = pressed;
                return;
            }
        }
        if pressed {
            self.text_inputs.key(text);
        }
        let Some(keymap) = &self.keymap else { return };
        if !pressed {
            let released = self.released_keys(keymap, text);
            self.gone_presses.remove(&text.to_lowercase());
            for name in released {
                if let Some(keycode) = self.pressed_keys.remove(&name) {
                    self.release_pointer_before_key();
                    // What the user does with Shift and AltGr goes by how they really are. The
                    // layout is not the user's, and a key that is still down goes on needing it.
                    if self.keymap.as_ref().is_some_and(|it| it.is_shift(keycode) || it.level3() == Some(keycode)) {
                        self.give_back_levels();
                    }
                    self.send_key(keycode, false);
                    if self.borrowed.as_ref().is_some_and(|borrowed| borrowed.keycode == keycode) {
                        self.give_back_modifiers();
                    }
                }
            }
            return;
        }

        let caps_lock = self.seat.get_keyboard().is_some_and(|keyboard| keyboard.modifier_state().caps_lock);
        // Whether a letter of a shortcut is a capital says nothing: that can come from Caps Lock.
        // What counts is the Shift the user holds.
        let with_shortcut_modifier = self.pressed_keys.values().any(|k| keymap.is_shortcut_modifier(*k));
        let shortcut = text.chars().all(char::is_alphabetic) && with_shortcut_modifier;
        let wanted = keymap.resolve(text).and_then(|resolved| {
            // Only for characters Shift and AltGr are changed.
            let enforced = resolved.printable && !shortcut;
            let add_shift = shortcut && keymap.wants_shift_in_shortcut(text, resolved.location, caps_lock);
            let by_level = (resolved.location, add_shift, resolved.location.level >= 2);
            let reached = if enforced { keymap.reach(text, self.held_levels(keymap).0, caps_lock)? } else { by_level };
            Some((resolved.printable, reached))
        });
        let Some((printable, (location, wants_shift, wants_level3))) = wanted else {
            // No shortcut is made with a dead key.
            let composed =
                if with_shortcut_modifier { None } else { keymap.compose(text, self.held_levels(keymap).0, caps_lock) };
            // Slint names the release of a composed letter by what its key types alone.
            let alone = composed.and_then(|keys| keymap.typed_alone(keys[1].0));
            self.note_gone_press(text.to_lowercase());
            if let Some(name) = alone {
                self.note_gone_press(name);
            }
            if let Some(keys) = composed {
                self.tap(keys);
            }
            return;
        };
        let keycode = location.keycode;
        if self.pressed_keys.values().any(|k| *k == keycode) {
            return;
        }
        self.release_pointer_before_key();
        self.give_back_modifiers();
        // Caps Lock can move a letter to another key while it is held and repeated. The one before
        // would stay down, as there is one release for both.
        if let Some(before) = self.pressed_keys.remove(&text.to_lowercase()) {
            self.send_key(before, false);
        }
        let Some(keymap) = &self.keymap else { return };
        let held = self.held_levels(keymap);
        // Until something else is done or the key is up: clients repeat a key with the modifiers
        // of the moment.
        let (lifted, faked) =
            if printable { self.fake_levels(wants_shift, wants_level3, shortcut) } else { Default::default() };
        self.pressed_with.retain(|name, _| self.pressed_keys.contains_key(name));
        self.pressed_with.insert(text.to_lowercase(), held);
        self.pressed_keys.insert(text.to_lowercase(), keycode);
        self.gone_presses.remove(&text.to_lowercase());
        self.use_layout(location.layout);
        self.send_key(keycode, true);
        if !faked.is_empty() || !lifted.is_empty() || location.layout != 0 {
            self.borrowed = Some(Borrowed { keycode, layout: location.layout, faked, lifted });
        }
    }

    /// Presses and releases a dead key and the key after it, each with whether it needs Shift and
    /// AltGr. The client composes a character of them. Neither stays down: a client would repeat
    /// the second one without its accent, and Slint names the release of it by what it types alone.
    fn tap(&mut self, keys: [(KeyLocation, bool, bool); 2]) {
        self.release_pointer_before_key();
        self.give_back_modifiers();
        for (KeyLocation { keycode, .. }, wants_shift, wants_level3) in keys {
            let is_down = self.pressed_keys.iter().find(|(_, down)| **down == keycode).map(|(name, _)| name.clone());
            if let Some(name) = is_down {
                self.pressed_keys.remove(&name);
                self.note_gone_press(name);
                self.send_key(keycode, false);
            }
            let (lifted, faked) = self.fake_levels(wants_shift, wants_level3, false);
            self.use_layout(0);
            self.send_key(keycode, true);
            self.send_key(keycode, false);
            self.borrowed = Some(Borrowed { keycode, layout: 0, faked, lifted });
            self.give_back_modifiers();
        }
    }

    /// Releases and presses Shift and AltGr as a character needs them, and returns the keys that
    /// went up and those that went down for it.
    ///
    /// The window showing the compositor may use another keyboard layout than the keymap the
    /// clients got. Then the character needs a different state of these than the user is holding.
    fn fake_levels(&mut self, wants_shift: bool, wants_level3: bool, shortcut: bool) -> (Vec<Keycode>, Vec<Keycode>) {
        let Some(keymap) = &self.keymap else { return Default::default() };
        let shift_keys: Vec<Keycode> = self.pressed_keys.values().copied().filter(|k| keymap.is_shift(*k)).collect();
        let fake_shift = keymap.shift().filter(|_| wants_shift && shift_keys.is_empty());
        let lift_shift = !wants_shift && !shortcut;
        let level3 = keymap.level3();
        let level3_key = self.pressed_keys.values().copied().find(|k| Some(*k) == level3);
        let fake_level3 = level3.filter(|_| wants_level3 && level3_key.is_none());
        let lift_level3 = level3_key.filter(|_| !wants_level3 && !shortcut);

        let lifted: Vec<Keycode> = shift_keys.into_iter().filter(|_| lift_shift).chain(lift_level3).collect();
        let faked: Vec<Keycode> = fake_shift.into_iter().chain(fake_level3).collect();
        for key in &lifted {
            self.send_key(*key, false);
        }
        for key in &faked {
            self.send_key(*key, true);
        }
        (lifted, faked)
    }

    /// Has a layout of the clients' keymap count for the key that comes next, as `Keymap` found it
    /// there. The client is told at once if that is not in use: it is the first one, unless keys were
    /// what switched it, as they do with options like `grp:alt_shift_toggle`, also a Shift that is
    /// faked.
    fn use_layout(&mut self, layout: u32) {
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        if keyboard.modifier_state().serialized.layout_effective != layout {
            keyboard.with_xkb_state(self, |mut context| context.set_layout(Layout(layout)));
        }
    }

    /// Puts Shift and AltGr back to how the user holds them, and the first layout if a key had
    /// another, for what comes next. A key that is still down for its character then repeats what it
    /// types with those. Asks the pointer for nothing, as a grab of it can lead here.
    fn give_back_modifiers(&mut self) {
        self.give_back_levels();
        if self.borrowed.take().is_some_and(|borrowed| borrowed.layout != 0) {
            self.use_layout(0);
        }
    }

    /// The part of it that is about Shift and AltGr.
    fn give_back_levels(&mut self) {
        let Some(borrowed) = &mut self.borrowed else { return };
        let (faked, lifted) = (std::mem::take(&mut borrowed.faked), std::mem::take(&mut borrowed.lifted));
        for key in faked {
            self.send_key(key, false);
        }
        for key in lifted {
            self.send_key(key, true);
        }
    }

    /// Releases every key that is down, as the user's keyboard is busy elsewhere from now
    /// on and nobody would tell the client that the keys went up.
    pub fn release_keys(&mut self) {
        if !self.pressed_keys.is_empty() {
            self.release_pointer_before_key();
        }
        self.send_key_releases();
    }

    /// The part of it that a grab of the pointer can ask for.
    fn send_key_releases(&mut self) {
        // The release of Escape may come to another item of the UI, or never.
        self.escape_kept = false;
        self.give_back_modifiers();
        let keys: Vec<(String, Keycode)> = self.pressed_keys.drain().collect();
        for (name, keycode) in keys {
            self.note_gone_press(name);
            self.send_key(keycode, false);
        }
    }

    /// Releases the keys that are down, except for Shift, Control and the like.
    fn release_all_but_modifiers(&mut self) {
        self.give_back_modifiers();
        let Some(keymap) = &self.keymap else { return };
        let is_modifier =
            |key| keymap.is_shift(key) || keymap.is_shortcut_modifier(key) || keymap.level3() == Some(key);
        let keys: Vec<(String, Keycode)> = self
            .pressed_keys
            .iter()
            .filter(|(_, key)| !is_modifier(**key))
            .map(|(name, key)| (name.clone(), *key))
            .collect();
        for (name, keycode) in keys {
            self.pressed_keys.remove(&name);
            self.note_gone_press(name);
            self.send_key(keycode, false);
        }
    }

    fn note_gone_press(&mut self, name: String) {
        // Only the releases of characters can be taken for those of other keys.
        if !is_character(&name) {
            return;
        }
        // Slint does not send every release, and an application may pass on any text. Forgetting
        // names only brings back what a release does without them.
        if self.gone_presses.len() >= MAX_GONE_PRESSES {
            self.gone_presses.clear();
        }
        self.gone_presses.insert(name);
    }

    fn send_key(&mut self, keycode: Keycode, pressed: bool) {
        let Some(keyboard) = self.seat.get_keyboard() else { return };
        let state = if pressed { KeyState::Pressed } else { KeyState::Released };
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
        keyboard.input::<(), _>(self, keycode, state, serial, time, |_, _, _| FilterResult::Forward);
    }

    /// Activates a toplevel for the UI. If the keyboard comes to it with that, the user has turned
    /// to it, and a client that asked for another one before does not get that anymore once its
    /// menu is closed. One that has shown nothing yet does: a program that was started takes its
    /// time, whatever the user does meanwhile.
    pub fn activate(&mut self, id: u32) {
        let before = self.activation.focused_toplevel();
        self.activate_toplevel(id);
        let is_new = before != Some(id) && self.activation.focused_toplevel() == Some(id);
        if is_new && self.activation.requested().is_some_and(|requested| self.has_image(requested)) {
            self.activation.done();
        }
    }

    /// Gives a toplevel the keyboard focus and makes it the one that looks active. One of an
    /// input method only comes back from being minimized: the focus stays in the text field
    /// it types into.
    fn activate_toplevel(&mut self, id: u32) {
        // An id of a toplevel that is gone, hidden or refused must not take the focus from the one
        // that has it.
        let Some(index) = self.toplevels.iter().position(|t| t.id == id) else { return };
        if !self.toplevels[index].mapped || self.is_out_of_sight(self.toplevels[index].surface()) {
            return;
        }
        let entry = &mut self.toplevels[index];
        let for_typing = entry.input_method;
        if for_typing && std::mem::take(&mut entry.minimized) {
            self.dirty.insert(id);
        }
        self.activation_order.retain(|other| *other != id);
        self.activation_order.push(id);
        if for_typing {
            return;
        }
        let mut focus = None;
        for entry in &mut self.toplevels {
            let active = entry.id == id;
            if active && std::mem::take(&mut entry.minimized) {
                self.dirty.insert(entry.id);
            }
            let changed = entry.toplevel().with_pending_state(|state| {
                if active {
                    state.states.set(xdg_toplevel::State::Activated)
                } else {
                    state.states.unset(xdg_toplevel::State::Activated)
                }
            });
            if changed {
                self.dirty.insert(entry.id);
            }
            if changed && entry.toplevel().is_initial_configure_sent() {
                entry.send_pending_configure(self.output_size);
            }
            if active {
                focus = Some(entry.surface().clone());
            }
        }
        self.close_menu_if(|toplevel| Some(toplevel) != focus.as_ref());
        if let Some(focus) = &focus {
            self.used_with_pointer.activated(focus);
        }
        if let (Some(keyboard), Some(focus)) = (self.seat.get_keyboard(), focus) {
            // What still has a grab is a menu of this toplevel, which keeps the keyboard, or one
            // that is gone, which end_grab_without_popup() makes up for.
            if !keyboard.is_grabbed() && keyboard.current_focus().as_ref() != Some(&focus) {
                // Keys that are down belong to the window they were pressed in.
                self.release_keys();
                self.tell_selections(focus.client());
                keyboard.set_focus(self, Some(focus), SERIAL_COUNTER.next_serial());
            }
        }
    }

    /// Something was pressed or dropped on this surface. If the window of another client waits to be
    /// activated, that is not followed anymore: it would take the focus from what the user has just
    /// turned to, and with it the menu that this client may be about to open. As in `activate()`, one
    /// that has shown nothing yet goes on waiting. Input methods are not what the user turns to, and
    /// their own windows take the focus from nobody.
    fn turned_to(&mut self, surface: Option<&WlSurface>) {
        self.used_with_pointer.used(surface);
        let Some(client) = surface.and_then(|surface| surface.client()) else { return };
        let waiting = self.activation.requested().and_then(|id| self.entry(id));
        let gives_way = waiting.is_some_and(|entry| {
            !entry.input_method
                && self.images.contains_key(&entry.surface().id())
                && entry.surface().client().as_ref() != Some(&client)
        });
        if gives_way && !ClientState::is_input_method(&client) {
            self.activation.done();
        }
    }

    /// Whether a toplevel has something to show.
    fn has_image(&self, id: u32) -> bool {
        self.entry(id).is_some_and(|entry| self.images.contains_key(&entry.surface().id()))
    }

    /// Activates the toplevel a client asked for with a valid token, once it has something to
    /// show and nothing is going on that needs the focus to stay where it is.
    fn follow_activation(&mut self) {
        self.activation.forget_expired();
        let Some(id) = self.activation.requested() else { return };
        let has_content = self.has_image(id);
        let busy = self.dragging || self.resize.is_some() || self.toplevels.iter().any(|entry| entry.moving);
        let menu_is_open = self.seat.get_keyboard().is_some_and(|keyboard| keyboard.is_grabbed());
        if !has_content || busy || menu_is_open {
            return;
        }
        self.activation.done();
        self.activate_toplevel(id);
        // What was held back while it was minimized is told along with its return.
        self.convert_committed();
    }

    pub fn close(&mut self, id: u32) {
        if let Some(entry) = self.entry(id) {
            entry.toplevel().send_close();
        }
    }

    /// Asks for a size, or leaves the size to the client if there is none to ask for. A
    /// toplevel that is maximized or fullscreen gets one all the same, see
    /// [`ToplevelEntry::keep_filled`].
    pub fn resize(&mut self, id: u32, width: i32, height: i32) {
        let output_size = self.output_size;
        let Some(entry) = self.toplevels.iter_mut().find(|t| t.id == id) else { return };
        let size = (width > 0 && height > 0).then(|| (width, height).into());
        entry.toplevel().with_pending_state(|state| state.size = size);
        (entry.filled_in, entry.taken) = (false, None);
        // The last size of a resize that ended while the change waited was never sent. The client
        // draws in this one instead, and the item must not move by what that changes. If it was
        // sent, `follow_settling()` tells the answer to it from that to this one.
        let answered = entry.unanswered.take().is_some();
        if answered && entry.resize_settling.as_ref().is_some_and(|last| last.since.or(last.serial).is_none()) {
            (entry.resize_edges, entry.resize_settling) = (0, None);
            self.dirty.insert(id);
        }
        entry.keep_filled(output_size);
        // For a client that is behind, the last size is sent with `send_frames()`.
        if entry.toplevel().is_initial_configure_sent() && !is_behind(entry.surface()) {
            entry.send_pending_configure(self.output_size);
        }
    }

    /// Tells the client whether its toplevel is all there is to see, so that it can drop
    /// its decoration. The size to fill is asked for with `resize()`.
    pub fn set_fullscreen(&mut self, id: u32, fullscreen: bool) {
        self.set_toplevel_state(id, xdg_toplevel::State::Fullscreen, fullscreen, true);
    }

    /// The same for a toplevel that fills what is left of the screen, upon which clients
    /// keep their decoration but drop shadows and rounded corners.
    ///
    /// A window of one fixed size is not maximized, as its client would not take the size.
    pub fn set_maximized(&mut self, id: u32, maximized: bool) {
        if maximized && self.toplevels.iter().any(|t| t.id == id && has_fixed_size(t.surface())) {
            return;
        }
        self.set_toplevel_state(id, xdg_toplevel::State::Maximized, maximized, true);
    }

    /// Marks a toplevel as put aside. Clients are not told, it is the UI that hides it.
    pub fn set_minimized(&mut self, id: u32, minimized: bool) {
        let Some(entry) = self.toplevels.iter_mut().find(|t| t.id == id) else { return };
        if std::mem::replace(&mut entry.minimized, minimized) != minimized {
            self.dirty.insert(id);
        }
        if minimized {
            let surface = entry.surface().clone();
            self.deactivate(id, None);
            // One that was not active can have a menu with the keyboard, too.
            self.close_menu_of(|toplevel| *toplevel == surface);
            self.end_pointer_use(id);
        }
    }

    /// Takes the keyboard away from a toplevel that is not to be used for now, and gives
    /// it to the one that comes next, see `activate_next()`.
    fn deactivate(&mut self, id: u32, parent: Option<u32>) {
        let Some(entry) = self.entry(id) else { return };
        let toplevel = entry.toplevel();
        if !toplevel.with_pending_state(|state| state.states.unset(xdg_toplevel::State::Activated)) {
            return;
        }
        if toplevel.is_initial_configure_sent() {
            entry.send_pending_configure(self.output_size);
        }
        self.dirty.insert(id);
        self.activate_next(id, parent);
    }

    /// The toplevel this one belongs to, as its client says, or the nearest above it that still
    /// exists.
    fn parent_of(&self, entry: &ToplevelEntry) -> Option<u32> {
        // smithay does not tell when a client names the surface it named before, although that may
        // have become another toplevel since.
        let named = entry.toplevel().parent();
        let named = named.and_then(|parent| self.toplevels.iter().find(|t| *t.surface() == parent));
        named.map(|t| t.id).or(entry.parent)
    }

    /// Activates the toplevel that takes the place of the one with this id, if there is one: the
    /// nearest of `parent` and those above it that can be used, or else the one used last.
    fn activate_next(&mut self, id: u32, parent: Option<u32>) {
        let can_be_active = |t: &&ToplevelEntry| {
            let unseen = self.is_out_of_sight(t.surface());
            t.id != id && t.announced && t.mapped && !t.minimized && !t.input_method && !unseen
        };
        // `None`, one that was never activated, orders below every `Some`, and of those the
        // newest is taken.
        let last_used = |t: &&ToplevelEntry| self.activation_order.iter().position(|other| *other == t.id);
        // A client can make long chains, and circles by destroying what is between two windows.
        let parents = std::iter::successors(parent.and_then(|id| self.entry(id)), |entry| {
            self.parent_of(entry).and_then(|id| self.entry(id))
        });
        let parent = parents.take(MAX_PARENTS).find(can_be_active);
        let next = parent.or_else(|| self.toplevels.iter().filter(can_be_active).max_by_key(last_used));
        match next.map(|t| t.id) {
            Some(next) => self.activate_toplevel(next),
            None => self.clear_keyboard_focus(),
        }
    }

    /// The id for a new toplevel. They count up to `i32::MAX`, as the UI has them as `int` and takes
    /// zero for none, and then start over at 1, passing over those that are still in use.
    fn new_id(&mut self) -> u32 {
        loop {
            let id = self.next_id;
            self.next_id = if id >= i32::MAX as u32 { 1 } else { id + 1 };
            if !self.is_id_in_use(id) {
                return id;
            }
        }
    }

    /// Whether a toplevel has this id, or one that is gone still goes by it: some of what refers to
    /// a destroyed toplevel is only dealt with later, and would take a new one for it.
    fn is_id_in_use(&self, id: u32) -> bool {
        let with_pointer = [self.pointer_over, self.kept_from_drag].map(|over| over.map(|(id, ..)| id));
        let noted = [self.destroyed_active, self.pressed_toplevel, self.pointer_taken_from];
        self.entry(id).is_some()
            || with_pointer.into_iter().chain(noted).any(|other| other == Some(id))
            || self.activation.refers_to(id)
    }

    /// Makes up for toplevels that were destroyed: the one it belongs to or that was used before
    /// becomes the active one, a menu does not outlive its window, and neither does a press.
    ///
    /// Not to be called while the objects of a client are destroyed. The focus leaves a surface of
    /// that client, or comes to its next window, and telling it so panics with libwayland-server
    /// (`bind-wayland-display`), which ends the compositor.
    fn follow_destroyed(&mut self) {
        let parent = self.destroyed_parent.take();
        if let Some(id) = self.destroyed_active.take() {
            if self.active_surface().is_none() {
                self.activate_next(id, parent);
            }
        }
        let windows: Vec<WlSurface> = self.toplevels.iter().map(|entry| entry.surface().clone()).collect();
        self.close_menu_of(|toplevel| !windows.contains(toplevel));
        let [over, kept] = [self.pointer_over, self.kept_from_drag].map(|over| over.map(|(id, ..)| id));
        let with_pointer = [self.pressed_toplevel, over, kept, self.pointer_taken_from];
        for id in with_pointer.into_iter().flatten() {
            if self.entry(id).is_none() {
                self.end_pointer_use(id);
            }
        }
    }

    /// Notes whether a toplevel has content after a commit of its surface. Tells whether this
    /// commit has taken it away, which hides the toplevel until it is drawn again.
    fn follow_mapping(&mut self, surface: &WlSurface) -> bool {
        let Some(entry) = self.toplevels.iter_mut().find(|t| t.surface() == surface) else { return false };
        let mapped = with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false);
        let unmapped = std::mem::replace(&mut entry.mapped, mapped) && !mapped;
        if unmapped {
            let id = entry.id;
            self.unmap(id);
            // Another toplevel of the client may have become the active one.
            self.limit_configures_of_client(&surface.id());
        }
        unmapped
    }

    /// Ends everything that goes on with a toplevel whose client has hidden it, and returns it to
    /// the state of a new one, as xdg_shell has it. Kept are title, app id and size limits, which
    /// clients may not send again, where its item was, and a drag that began in it.
    fn unmap(&mut self, id: u32) {
        let Some(entry) = self.toplevels.iter_mut().find(|t| t.id == id) else { return };
        let surface = entry.surface().clone();
        (entry.moving, entry.maximized, entry.fullscreen, entry.minimized) = (false, false, false, false);
        (entry.resize_edges, entry.resize_settling) = (0, None);
        (entry.size_before_filling, entry.unanswered) = (None, None);
        // No size is asked for anymore, so none was answered or filled in either.
        (entry.answered, entry.taken, entry.filled_in) = (None, None, false);
        // It is configured again when the client asks for that with its next commit, and not
        // before. smithay notices only then that the content is gone.
        entry.toplevel().reset_initial_configure_sent();
        entry.toplevel().with_pending_state(|state| {
            state.size = None;
            for which in
                [xdg_toplevel::State::Maximized, xdg_toplevel::State::Fullscreen, xdg_toplevel::State::Resizing]
            {
                state.states.unset(which);
            }
        });
        if self.resize.as_ref().is_some_and(|grab| grab.id == id) {
            self.resize = None;
        }

        let parent = self.entry(id).and_then(|entry| self.parent_of(entry));
        self.deactivate(id, parent);
        self.activation_order.retain(|other| *other != id);
        // One that was not active can have a menu, too, and so can one of an input method, whose
        // menus do not have the keyboard.
        self.close_menu_of(|toplevel| *toplevel == surface);
        let popups: Vec<PopupKind> = PopupManager::popups_for_surface(&surface).map(|(popup, _)| popup).collect();
        for popup in &popups {
            // Fails only if the surface is gone.
            let _ = PopupManager::dismiss_popup(&surface, popup);
        }
        self.end_pointer_use(id);
    }

    /// Looks at the configures of a client that had a toplevel refused since it was last looked at.
    fn limit_configures_of_refused(&mut self, object: &ObjectId) {
        let mut left = false;
        for entry in self.toplevels.iter_mut().filter(|t| t.left_refused && t.surface().id().same_client_as(object)) {
            entry.left_refused = false;
            left = true;
        }
        if left {
            self.limit_configures_of_client(object);
        }
    }

    /// Takes the pointer from a toplevel that is minimized, hidden, refused or gone, and ends the
    /// press that was given to it, or to nobody where it takes no input: the item that got it is gone
    /// as well, so the UI may never tell that the button is up, and the next press would be taken for
    /// this one. If it does tell, that changes nothing.
    ///
    /// A drag that began with the press goes on, and needs its release.
    fn end_pointer_use(&mut self, id: u32) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        // What is behind the toplevel may be looked up, which goes by the sizes of windows.
        self.measure_noted();
        // A press where the toplevel takes no input was given to nobody, but its item got it all the same.
        let is_untold = self.pressed_toplevel.is_none()
            && self.pointer_over.is_some_and(|(over, ..)| over == id)
            && !self.buttons_down.is_empty()
            && !self.has_drag_grab()
            && !self.drag_given_up;
        // First, so that the grab of the press does not give the pointer back when it ends.
        // One that is left out of a drag would get the pointer when the drag is over.
        if [self.pointer_over, self.kept_from_drag].iter().flatten().any(|(over, ..)| *over == id) {
            self.pointer_leave();
            // What is behind it is below the drag now, or gets the pointer once the button is up. The
            // UI tells nothing of that, as it reports to the item that got the press.
            if self.has_drag_grab() || self.drag_given_up {
                self.pointer_over = self.pointer_position.and_then(|(x, y)| self.toplevel_at(x, y));
                self.look_under_pointer = true;
            }
        }
        if self.pointer_taken_from == Some(id) {
            self.pointer_taken_from = None;
        }
        if self.pressed_toplevel != Some(id) && !is_untold {
            return;
        }
        self.pressed_toplevel = None;
        let (is_press, is_drag) = pointer
            .with_grab(|_, grab| (pressed_surface(grab).is_some(), grab.downcast_ref::<DnDGrab<Self>>().is_some()))
            .unwrap_or_default();
        let over = self.pointer_over;
        // After a drag that was given up nobody has the pointer until the button is up.
        if !is_drag && !self.drag_given_up {
            // The UI can have reported the pointer to another window last, which would now get it, and
            // then the release of a press it never saw.
            self.pointer_leave();
            self.release_pointer();
        }
        if is_press {
            // The client must not see the release, which would make a click of this.
            let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
            pointer.unset_grab(self, serial, time);
            pointer.frame(self);
        }
        if !is_drag {
            self.button_outlives_window |= !self.buttons_down.is_empty();
            for button in self.buttons_down.clone() {
                self.pointer_button(button, false);
            }
            // That window gets the pointer now that no button is down.
            self.pointer_over = over;
            self.look_under_pointer = true;
        }
    }

    /// Nobody gets keys anymore, and none is down. A menu that is open is closed.
    fn clear_keyboard_focus(&mut self) {
        self.close_menu_if(|_| true);
        self.release_keys();
        self.unset_keyboard_focus();
    }

    /// The part of it that a grab of the pointer can ask for.
    fn unset_keyboard_focus(&mut self) {
        if let Some(keyboard) = self.seat.get_keyboard() {
            // The grab of a menu that is gone is left to end_grab_without_popup().
            if !keyboard.is_grabbed() {
                keyboard.set_focus(self, None, SERIAL_COUNTER.next_serial());
                // smithay calls focus_changed() only when there is a new focus.
                self.text_inputs.set_focus(None);
                self.activation.focus_lost();
                // A device its client makes until it gets the keyboard back is not told either.
                self.tell_selections(None);
            }
        }
    }

    /// Sets what a toplevel is to be. Without `send` the client learns about it together
    /// with the size the UI answers with, or with the second tick of the timer from then on if there
    /// is no answer. With `send`, it is told right away unless such a request still waits. A toplevel
    /// without content is told at the end of the turn, see [`State::answer_without_content`].
    ///
    /// Clients are promised a configure for each of these requests. If nothing is left that it
    /// could go out with, it is sent here: the client asked for what is the case already, or it
    /// asked for a change (`waiting`) and the UI takes that back.
    fn set_toplevel_state(&mut self, id: u32, which: xdg_toplevel::State, on: bool, send: bool) {
        self.measure_noted();
        let output_size = self.output_size;
        let Some(entry) = self.toplevels.iter_mut().find(|t| t.id == id) else { return };
        let told = |entry: &ToplevelEntry| (entry.maximized, entry.fullscreen, entry.told_size());
        let before = told(entry);
        // Only a request of a client is not sent right away. Before it is announced, the UI has no
        // size to save.
        if on && !send && entry.announced && !entry.maximized && !entry.fullscreen {
            entry.size_before_filling = Some((entry.told_size(), false));
        }
        match which {
            xdg_toplevel::State::Fullscreen => entry.fullscreen = on,
            xdg_toplevel::State::Maximized => entry.maximized = on,
            _ => {}
        }
        if send || !(entry.maximized || entry.fullscreen) {
            entry.size_before_filling = None;
        }
        let waiting = entry.toplevel().has_pending_changes();
        entry
            .toplevel()
            .with_pending_state(|state| if on { state.states.set(which) } else { state.states.unset(which) });
        entry.keep_filled(output_size);
        let toplevel = entry.toplevel();
        let is_pending = toplevel.has_pending_changes();
        let is_changed = (before.0, before.1) != (entry.maximized, entry.fullscreen);
        if !is_pending {
            entry.unanswered = None;
        } else if !send && is_changed && toplevel.is_initial_configure_sent() {
            // The UI is told, so it can answer. Asking for the same again does not put it off.
            // A window it does not know yet is held, too: an activation or a decoration mode that
            // comes with the first content would send the change ahead of the announcement.
            entry.unanswered = Some(false);
        }
        let toplevel = entry.toplevel();
        let due = if is_pending { send && !entry.is_held() } else { waiting || !send };
        if due && toplevel.is_initial_configure_sent() {
            send_configure(toplevel, self.output_size);
        }
        // Or a UI that sets a state whenever it is told of a change would never come to rest.
        if told(entry) != before {
            self.dirty.insert(id);
        }
    }

    /// Whether the press that is going on was given to this toplevel, its popups or subsurfaces.
    /// All of those are of one client, so this also tells that no other client is asking.
    ///
    /// The serial of the request is not looked at: smithay only compares it with that of the
    /// grab, which is another one while a popup has the grab and gone after a move.
    fn has_press(&self, toplevel: &ToplevelSurface) -> bool {
        // The press of a drag that was given up is over, though its button is still down. That of one
        // that goes on is the drag's: a move or resize would take the pointer from it, which smithay
        // takes for a drop.
        !self.drag_given_up
            && !self.has_drag_grab()
            && self.pressed_toplevel.is_some()
            && self.pressed_toplevel == self.id_of(toplevel)
    }

    /// Whether a client can start a drag from this surface of its own: only with the press that is
    /// going on in one of its toplevels, and only if nothing is being dragged yet and that press
    /// did not become a drag that was given up.
    ///
    /// Unlike for a move, the surface need not be part of the toplevel with the press: a menu may
    /// have closed since. smithay looks at the serial, which is no secret and stays that of the
    /// press during a drag. A second drag would take the place of the first, which then tells the
    /// UI that dragging is over.
    pub fn can_start_drag(&self, origin: &WlSurface) -> bool {
        let pressed = self.pressed_toplevel.and_then(|id| self.entry(id));
        let own = pressed.is_some_and(|entry| entry.surface().id().same_client_as(&origin.id()));
        // Not with the press of a drag that was given up either.
        own && !self.drag_given_up && !self.has_drag_grab()
    }

    /// The serial of the press that is going on, for a request that names one from since then: GTK
    /// names that of the last event it got, which can be a key. Not for one from before the press, nor
    /// for one that nobody was told yet. Which client got that event is not known, so this is only for
    /// requests of the client with the press.
    fn press_named_by(&self, serial: Serial) -> Option<Serial> {
        let is_since = |press: &Serial| serial.is_no_older_than(press) && serial < SERIAL_COUNTER.next_serial();
        self.press_serial.filter(is_since)
    }

    /// Has the press that is going on forget its surface, which a client is about to start a drag
    /// with, see `crate::drag_press`. With the wrong serial it is left alone, as smithay does not
    /// start the drag then.
    ///
    /// A press in a menu that has a grab gets none of its own, and smithay would only take the
    /// serial the menu was opened with. The client names that of the press, as the protocol has it.
    /// The grab of the menu ends, which closes it: it promises the client the pointer, which it does
    /// not get during a drag.
    ///
    /// A serial from since the press will do as well (`press_named_by()`): the grab made here has the serial
    /// of the request, which is what smithay compares.
    pub fn detach_press(&mut self, origin: &WlSurface, serial: Serial) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        // Nothing if its client has closed the menu since, and the pointer has moved.
        let of_menu = pointer.with_grab(|_, grab| grab.downcast_ref::<PointerGrabOfPopup>().is_some());
        let named = if pointer.has_grab(serial) { serial } else { self.press_named_by(serial).unwrap_or(serial) };
        let press = if pointer.has_grab(named) {
            pointer.grab_start_data()
        } else {
            // An input method can have opened a menu of its own since, which is left alone.
            let is_free = of_menu != Some(false) && !self.popup_of_another_client_grabs(origin);
            let press = self.menu_press.filter(|(pressed, _)| *pressed == named && is_free);
            press.map(|(_, button)| GrabStartData { focus: None, button, location: pointer.current_location() })
        };
        let Some(press) = press else { return };
        pointer.set_grab(self, DragPress::new(press), serial, Focus::Keep);
        // The pointer was on the menu, and may not move before the button is released.
        self.look_under_pointer |= of_menu == Some(true);
        self.drag_origin = origin.client().map(|client| DragOrigin { client: client.id(), surface: origin.id() });
    }

    /// Whether the pointer is that of a drag.
    fn has_drag_grab(&self) -> bool {
        let is_drag = |_, grab: &dyn PointerGrab<State>| grab.downcast_ref::<DnDGrab<State>>().is_some();
        self.seat.get_pointer().and_then(|pointer| pointer.with_grab(is_drag)).unwrap_or(false)
    }

    fn id_of(&self, toplevel: &ToplevelSurface) -> Option<u32> {
        self.toplevels.iter().find(|t| t.toplevel() == toplevel).map(|t| t.id)
    }
}

/// The message, unless it is the one that was `last` printed.
fn news(last: &mut Option<String>, message: String) -> Option<String> {
    (last.as_ref() != Some(&message)).then(|| last.insert(message).clone())
}

/// What the pointer stays on while the grab is that of a press, `None` if it is another one.
#[allow(clippy::option_option)]
fn pressed_surface(grab: &dyn PointerGrab<State>) -> Option<Option<(WlSurface, Point<f64, Logical>)>> {
    let is_press = grab.downcast_ref::<ClickGrab<State>>().is_some() || grab.downcast_ref::<DragPress>().is_some();
    is_press.then(|| grab.start_data().focus.clone())
}

/// Whether the client of a toplevel committed a minimum and a maximum size that allow one size only.
/// Zero means no limit.
fn has_fixed_size(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let current = cached.current();
        let (min, max) = (current.min_size, current.max_size);
        min == max && min.w > 0 && min.h > 0
    })
}

/// Whether a surface has a buffer, be it shown, refused or still to be converted.
fn has_content(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false)
}

/// The part of an area that is within [`crate::MAX_SIZE`] in either direction, if it is any.
fn within_limits(area: Rectangle<i32, Logical>) -> Option<Rectangle<i32, Logical>> {
    let limit = |x: i32| x.clamp(-crate::MAX_SIZE, crate::MAX_SIZE);
    let end = area.loc + Point::from((area.size.w, area.size.h));
    let start = Point::<i32, Logical>::from((limit(area.loc.x), limit(area.loc.y)));
    let size = Size::from((limit(end.x) - start.x, limit(end.y) - start.y));
    Some(Rectangle::new(start, size)).filter(|area| !area.is_empty())
}

/// Makes the area in which a toplevel takes the pointer large enough for its subsurfaces: what
/// each takes input in, which is all of it without an input region and nothing with an empty one, or
/// if it is not shown. `origin` is where the main surface is in the area's coordinates.
///
/// Positions and rectangles are whatever clients like. The sums of smithay's points saturate,
/// and nothing gets beyond [`crate::MAX_SIZE`] in either direction. The tree and each region are
/// limited by `crate::limits`, so the worst is some four million rectangles for one toplevel: a
/// thousand subsurfaces that are not within the area, with a full region each. That took 10 ms
/// in a release build in a virtual machine.
fn add_subsurface_input(
    surface: &WlSurface,
    origin: Point<i32, Logical>,
    is_shown: impl Fn(&WlSurface) -> bool,
    input: &mut Rectangle<i32, Logical>,
) {
    let view_of = |states: &SurfaceData| {
        states.data_map.get::<RendererSurfaceStateUserData>().and_then(|data| data.lock().unwrap().view())
    };
    with_surface_tree_upward(
        surface,
        origin,
        |_, states, location| match view_of(states) {
            Some(view) => TraversalAction::DoChildren(*location + view.offset),
            None => TraversalAction::SkipChildren,
        },
        |child, states, location| {
            // The main surface is done by the caller.
            // What is not shown takes nothing, but what is in it may.
            if child == surface || !is_shown(child) {
                return;
            }
            let Some(view) = view_of(states) else { return };
            let location = *location + view.offset;
            // The part of a rectangle of the surface that is within the limits, if it is any.
            let placed = |area: Rectangle<i32, Logical>| within_limits(Rectangle::new(location + area.loc, area.size));
            let bounds = Rectangle::from_size(view.dst);
            // Nothing in a surface that is within the area makes that larger, so that the
            // rectangles of those inside of the window, like videos, are not looked at.
            let Some(whole) = placed(bounds).filter(|whole| !input.contains_rect(*whole)) else { return };
            match &states.cached_state.get::<SurfaceAttributes>().current().input_region {
                None => *input = input.merge(whole),
                Some(region) => {
                    for (kind, area) in &region.rects {
                        if matches!(kind, RectangleKind::Add) {
                            if let Some(area) = area.intersection(bounds).and_then(placed) {
                                *input = input.merge(area);
                            }
                        }
                    }
                }
            }
        },
        |_, _, _| true,
    );
}

/// Sends a configure and tells with it how large the output is, which is the most the client
/// should choose for itself (`xdg_toplevel.configure_bounds`, for clients of version 4; smithay
/// leaves it out for older ones and when it has not changed). A UI may leave less room than that,
/// which the compositor does not know.
///
/// Every configure of a toplevel goes through here, most of them by way of
/// [`ToplevelEntry::send_pending_configure`]. A change of the bounds alone is not sent: some clients
/// take any configure to change their size, so it waits for the next one.
fn send_configure(toplevel: &ToplevelSurface, output_size: (i32, i32)) {
    // `set_output_size()` keeps both above zero, which would mean that the bounds are unknown.
    toplevel.with_pending_state(|state| state.bounds = Some(output_size.into()));
    // What was asked for before is not always what was sent, see `ToplevelEntry::keep_size()`.
    let before = with_states(toplevel.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
        let size = data.lock().unwrap().current_server_state().size;
        size
    });
    let size = toplevel.with_pending_state(|state| state.size);
    let serial = toplevel.send_configure();
    with_states(toplevel.wl_surface(), |states| {
        let new = || Mutex::new(AskedSize { size, since: serial, preceding: None, last: serial });
        states.data_map.insert_if_missing_threadsafe(new);
        let mut asked = states.data_map.get::<Mutex<AskedSize>>().expect("just added").lock().unwrap();
        if size != before || size != asked.size {
            *asked = AskedSize { size, since: serial, preceding: Some(asked.last), last: serial };
        }
        asked.last = serial;
    });
}

/// What smithay knows about a surface as a popup, if it is one or was.
fn with_popup_data<T>(surface: &WlSurface, f: impl FnOnce(&XdgPopupSurfaceRoleAttributes) -> T) -> Option<T> {
    with_states(surface, |states| states.data_map.get::<XdgPopupSurfaceData>().map(|data| f(&data.lock().unwrap())))
}

fn root_surface(surface: &WlSurface) -> WlSurface {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    root
}

impl State {
    /// Has smithay use the list this surface belongs in. To be called right before smithay makes
    /// or destroys a surface, which are the only times it asks for `compositor_state()`. Surfaces
    /// of several clients can have the same number and then share a list, in which smithay tells
    /// them apart by their whole id.
    pub fn use_list_of(&mut self, surface: &ObjectId) {
        self.surface_list = surface.protocol_id() as usize % SURFACE_LISTS;
    }
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_states[self.surface_list]
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().expect("clients are created with ClientState").compositor_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        track_surface(surface);
        fifo::track_surface(surface);
        AnsweredConfigure::track_surface(surface);
        uncommitted::track_surface(surface);
        // Before the next hook, which is about buffers that something is kept for.
        crate::gpu::hold_committed_buffers(surface, |state: &mut Self, buffer| {
            if let Some(importer) = &mut state.importer {
                importer.hold(buffer);
            }
        });
        waiting_buffers::track_surface(surface, |state: &mut Self, buffer| {
            state.importer.as_ref()?.knows(buffer).then_some(&mut state.waiting_buffers)
        });
        if let Some(client) = surface.client() {
            objects::count(&self.display_handle, &client, surface.id());
        }
    }

    fn commit(&mut self, surface: &WlSurface) {
        self.limit_configures_of_refused(&surface.id());
        let had_content = has_content(surface);
        self.presentation.commit(surface);
        self.fifo.commit(surface, self.start.elapsed());
        forget_queued_commit(surface);
        place_subsurfaces(surface);
        note_transforms(surface);
        // smithay would show nothing of a driver's buffer that was destroyed while it waited.
        if let Some(importer) = &mut self.importer {
            importer.stand_in_for_destroyed::<Self>(surface, &self.display_handle);
        }
        on_commit_buffer_handler::<Self>(surface);
        // The state of a synchronized subsurface is applied when its parent commits.
        if !is_sync_subsurface(surface) {
            self.note_commit(surface);
            self.update_bounds(surface);
        }
        self.popups.commit(surface);
        if had_content && !has_content(surface) {
            self.close_emptied_menu(surface);
        }
        let unmapped = self.follow_mapping(surface);
        self.send_scale(surface);
        self.commit_cursor(surface);
        self.commit_drag_icon(surface);

        if let Some(entry) = self.toplevels.iter_mut().find(|t| t.surface() == surface) {
            // The commit that hides a toplevel is not the one that asks to be configured again.
            if !unmapped && !entry.toplevel().is_initial_configure_sent() {
                send_configure(entry.toplevel(), self.output_size);
                // A client can have this again and again by taking the content away.
                limit_configures(&self.display_handle, surface);
            } else {
                entry.follow_settling(self.start.elapsed());
                entry.keep_size();
            }
        } else if with_popup_data(surface, |popup| popup.initial_configure_sent) == Some(false) {
            if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface) {
                // Fails only if the popup is gone already.
                let _ = popup.send_configure();
                limit_configures(&self.display_handle, surface);
            }
        }

        if let Some(id) = self.toplevel_around(surface) {
            self.dirty.insert(id);
            // Subsurfaces, the window geometry or input regions may be different now.
            self.look_under_pointer |= self.pointer_over.is_some_and(|(over, ..)| over == id);
        }
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        // Before smithay takes its subsurfaces from it.
        self.look_again_if_under_pointer(surface);
        self.output.leave(surface);
        self.images.remove(&surface.id());
        self.needs_redraw |= self.gpu_buffers.remove(&surface.id()).is_some() && !self.dead_buffers.is_empty();
        self.forget_unused_copies(&surface.id());
        self.committed.1.remove(&surface.id());
        self.shm_freed |= self.shm_memory.remove(surface);
        self.refused.remove(&surface.id());
        self.unshown.remove(&surface.id());
        self.lost.remove(&surface.id());
        self.idle.forget(surface);
        self.presentation.forget(surface);
        self.waiting_buffers.forget(surface);
        self.fifo.forget(surface);
        self.text_inputs.surface_destroyed(surface);
        self.pending_imports.retain(|pending| pending != surface);
        if self.is_cursor(surface) {
            self.cursor = CursorImageStatus::default_named();
            self.cursor_changed = true;
        }
        if self.is_drag_icon(surface) {
            self.drag_icon = None;
            self.drag_changed = true;
        }
        // The surface cannot be traced back to its toplevel anymore.
        self.mark_all_dirty();
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, buffer: &WlBuffer) {
        if self.importer.as_ref().is_some_and(|importer| importer.knows(&buffer.id())) {
            self.dead_buffers.push(buffer.id());
            self.needs_redraw = true;
        }
    }
}

/// Counts the planes of a buffer that a client is about to get.
fn count_planes(notifier: &ImportNotifier, dmabuf: &Dmabuf) {
    if let Some(client) = notifier.client() {
        if let Some(data) = client.get_data::<ClientState>() {
            data.dmabuf_planes.lock().unwrap().add_buffer(dmabuf);
        }
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(&mut self, global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        // What a global that was withdrawn has offered says nothing about the importer there is now.
        if self.dmabuf_global.as_ref() != Some(global) {
            // One that offers no dmabufs is not to get any, as when Slint renders in software now.
            let may_be_shown = self.importer.is_none() || self.dmabuf_global.is_some();
            if !self.dmabuf_is_immediate || !may_be_shown || !could_be_imported(&dmabuf, self.gpu_memory_limit) {
                return notifier.failed();
            }
            // The buffer is imported when it is to be shown, like one from before a teardown, and counts
            // towards the limits of the importer from then on (`GpuImporter::import()`). Until then it
            // costs the descriptors of its planes, which are limited for each client.
            count_planes(&notifier, &dmabuf);
            // Fails only if the client is gone.
            let _ = notifier.successful::<State>();
            return;
        }
        let Some(importer) = &mut self.importer else { return notifier.failed() };
        let image = match importer.check_dmabuf(&dmabuf) {
            Ok(image) => image,
            Err(reason) => {
                // The client is told that it cannot have this buffer, the UI why.
                if let Some(reason) = reason {
                    self.queue(Event::BufferRefused(BufferRefusal { toplevel: None, reason }));
                }
                return notifier.failed();
            }
        };
        count_planes(&notifier, &dmabuf);
        match notifier.successful::<State>() {
            Ok(buffer) => importer.register_dmabuf(buffer.id(), image, &dmabuf),
            Err(_) => importer.destroy_image(image),
        }
    }
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn client_pong(&mut self, client: ShellClient) {
        let handle = self.display_handle.backend_handle();
        crate::receive::answered(&handle, &client);
        crate::receive::tell_held_action(&handle, self);
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let id = self.new_id();
        let client = self.display_handle.get_client(surface.wl_surface().id()).ok();
        if let Some(client) = &client {
            crate::receive::note_shell(client, surface.client());
        }
        let input_method = client.as_ref().is_some_and(ClientState::is_input_method);
        let pid = client.as_ref().and_then(|client| client.get_data::<ClientState>()).map_or(0, |data| data.pid);
        self.toplevels.push(ToplevelEntry {
            id,
            pid,
            window: MeasuredWindow::new(surface),
            input_method,
            mapped: false,
            announced: false,
            appeared: 0,
            left_refused: false,
            parent: None,
            next_pictures: Duration::ZERO,
            holds_pictures: false,
            moving: false,
            maximized: false,
            fullscreen: false,
            minimized: false,
            filled_in: false,
            size_before_filling: None,
            unanswered: None,
            resize_edges: 0,
            resize_settling: None,
            drawn: Size::default(),
            answered: None,
            taken: None,
            frame: FrameWait::default(),
            told_views: Vec::new(),
            told_area: None,
        });
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        let parent = surface.parent();
        let parent = self.toplevels.iter().find(|t| Some(t.surface()) == parent.as_ref()).map(|t| t.id);
        if let Some(entry) = self.toplevels.iter_mut().find(|t| *t.toplevel() == surface) {
            entry.parent = parent;
        }
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let Some(index) = self.toplevels.iter().position(|t| *t.toplevel() == surface) else { return };
        let entry = self.toplevels.remove(index);
        // What belonged to it belongs to its own parent now, which smithay forgets.
        let parent = self.parent_of(&entry);
        let children = self.toplevels.iter_mut().map(|t| &mut t.parent).chain([&mut self.destroyed_parent]);
        for child in children.filter(|child| **child == Some(entry.id)) {
            *child = parent;
        }
        self.leave_output(surface.wl_surface());
        self.item_positions.remove(&entry.id);
        self.item_stacking.remove(&entry.id);
        self.activation_order.retain(|other| *other != entry.id);
        if self.resize.as_ref().is_some_and(|grab| grab.id == entry.id) {
            self.resize = None;
        }
        if entry.announced {
            self.window_changed = true;
            self.queue(Event::ToplevelRemoved(entry.id));
        }
        // What the compositor decided, whether or not the client has answered it.
        let was_active =
            entry.toplevel().with_pending_state(|state| state.states.contains(xdg_toplevel::State::Activated));
        if !was_active {
            return;
        }
        // Not now, as the client may be going away with all it has: see follow_destroyed().
        self.destroyed_active = Some(entry.id);
        self.destroyed_parent = parent;
        self.limit_configures_of_client(&surface.wl_surface().id());
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        if !crate::popups::check_new(&self.display_handle, &surface, &mut self.known_popups) {
            return;
        }
        let geometry = self.place_popup(&surface, positioner);
        surface.with_pending_state(|state| state.geometry = geometry);
        crate::popup_order::note_new(surface.wl_surface());
        // Popups that are gone must not get this one as a child, if their surface is used again.
        self.popups.cleanup();
        let _ = self.popups.track_popup(PopupKind::Xdg(surface));
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        self.known_popups.remove(&surface);
        self.leave_output(surface.wl_surface());
        self.look_under_pointer = true;
        self.mark_all_dirty();
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        let geometry = self.place_popup(&surface, positioner);
        surface.with_pending_state(|state| {
            state.geometry = geometry;
            state.positioner = positioner;
        });
        surface.send_repositioned(token);
        limit_configures(&self.display_handle, surface.wl_surface());
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<State>::from_resource(&seat) else { return };
        // Nothing can be opened in a menu that is closed, or its client could go on with it, and
        // take the keyboard from the window that the user has turned to.
        if crate::popups::is_in_closed(&self.popups, surface.wl_surface()) {
            return surface.send_popup_done();
        }
        // It would take the pointer from the drag, which smithay takes for a drop.
        if self.has_drag_grab() {
            return surface.send_popup_done();
        }
        // Which window is active counts below, and a menu whose window is gone does not.
        self.follow_destroyed();
        self.end_grab_without_popup();
        let for_typing = surface.wl_surface().client().is_some_and(|client| ClientState::is_input_method(&client));
        // A menu gets the keyboard for as long as it is open. One of a client that the user is
        // not dealing with would take the keys from the window they are meant for. Those of input
        // methods never get it, and their client may have no focus: a touch leaves none behind.
        if !for_typing
            && !self.has_active_toplevel(surface.wl_surface())
            && !crate::popups::has_input(&seat, &self.activation, &self.used_with_pointer, surface.wl_surface())
        {
            return surface.send_popup_done();
        }
        // The keyboard leaves another client for the menu, and comes back when it is closed, which can be
        // repeated without end: one that does not read would be ended for being told. A submenu takes
        // it from its menu, of which the other client hears nothing.
        let is_kept_waiting =
            |focus: WlSurface| !focus.id().same_client_as(&surface.wl_surface().id()) && is_behind(&focus);
        if !for_typing && seat.get_keyboard().and_then(|it| it.current_focus()).is_some_and(is_kept_waiting) {
            return surface.send_popup_done();
        }
        // Both can be in use at once when one of them types into the other. There is one grab, and
        // smithay takes a second one for an error of the client, which would disconnect it.
        if self.popup_of_another_client_grabs(surface.wl_surface()) {
            return surface.send_popup_done();
        }
        let popup = PopupKind::Xdg(surface.clone());
        let Ok(root) = find_popup_root_surface(&popup) else { return };
        // A menu of a window without content, or that is put aside, is not shown, and must not take the keys.
        if self.toplevels.iter().any(|entry| *entry.surface() == root && (!entry.mapped || entry.minimized)) {
            return surface.send_popup_done();
        }
        let Ok(mut grab) = self.popups.grab_popup(root, popup, &seat, serial) else { return };

        let previous = grab.previous_serial().unwrap_or(serial);
        // A menu of an on-screen keyboard is closed by a click elsewhere like any other, but
        // must not take the keyboard from the text field.
        let keyboard = seat.get_keyboard().filter(|_| !for_typing);
        let pointer = seat.get_pointer();
        let keyboard_is_taken = keyboard.as_ref().is_some_and(|keyboard| {
            keyboard.is_grabbed() && !(keyboard.has_grab(serial) || keyboard.has_grab(previous))
        });
        // An input method can open one during a press in a menu that has closed, see `keep_press()`.
        let nobody_has_press = |_, grab: &dyn PointerGrab<State>| {
            grab.downcast_ref::<DragPress>().is_some_and(|press| press.start_data().focus.is_none())
        };
        let is_press = |_, grab: &dyn PointerGrab<State>| grab.downcast_ref::<DragPress>().is_some();
        let pointer_is_taken = pointer.as_ref().is_some_and(|pointer| {
            pointer.is_grabbed()
                && !pointer.has_grab(serial)
                // Not a press that is left of the menu with that serial.
                && !(pointer.has_grab(previous) && pointer.with_grab(is_press) == Some(false))
                && !(for_typing && pointer.with_grab(nobody_has_press) == Some(true))
        });
        // Both or none: the grab of the keyboard ends with that of the pointer.
        if keyboard_is_taken || pointer_is_taken {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        if let Some(keyboard) = keyboard {
            let focus = grab.current_grab();
            // The grab of the menu this one opens in would take the keyboard here with the first
            // key that goes back.
            keyboard.unset_grab(self);
            self.give_back_modifiers();
            self.tell_selections(focus.as_ref().and_then(Resource::client));
            keyboard.set_focus(self, focus, serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        if let Some(pointer) = pointer {
            // Of the menu this one opens in, if there is one, which stays open.
            pointer.with_grab(|_, grab| grab.downcast_ref::<PointerGrabOfPopup>().map(|grab| grab.hand_over()));
            pointer.set_grab(self, PointerGrabOfPopup::new(grab), serial, Focus::Keep);
        }
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, _serial: Serial) {
        if !self.has_press(&surface) {
            return;
        }
        let Some(entry) = self.toplevels.iter_mut().find(|t| *t.toplevel() == surface) else { return };
        entry.moving = true;
        self.dirty.insert(entry.id);

        // The UI drags the toplevel around from here on. Like in any other compositor,
        // the client does not see the pointer until that is over.
        self.take_pointer_from(surface.wl_surface());
    }

    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        _seat: WlSeat,
        _serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        let edges = edges as u32;
        if !self.has_press(&surface) || edges == 0 || self.resize.is_some() {
            return;
        }
        self.measure_noted();
        let Some(entry) = self.toplevels.iter_mut().find(|t| *t.toplevel() == surface) else { return };
        entry.resize_edges = edges;
        entry.resize_settling = None;
        let id = entry.id;
        self.resize = Some(ResizeGrab { id, edges, initial_size: entry.window.geometry().size });
        self.dirty.insert(id);

        // As with a move, the pointer is none of the client's business meanwhile.
        self.take_pointer_from(surface.wl_surface());
    }

    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.id_of(&surface) {
            self.set_toplevel_state(id, xdg_toplevel::State::Maximized, true, false);
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.id_of(&surface) {
            self.set_toplevel_state(id, xdg_toplevel::State::Maximized, false, false);
        }
    }

    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        _output: Option<smithay::reexports::wayland_server::protocol::wl_output::WlOutput>,
    ) {
        if let Some(id) = self.id_of(&surface) {
            self.set_toplevel_state(id, xdg_toplevel::State::Fullscreen, true, false);
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.id_of(&surface) {
            self.set_toplevel_state(id, xdg_toplevel::State::Fullscreen, false, false);
        }
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(id) = self.id_of(&surface) {
            self.set_minimized(id, true);
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.dirty.extend(self.toplevel_of(surface.wl_surface()));
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.dirty.extend(self.toplevel_of(surface.wl_surface()));
    }
}

impl XdgDecorationHandler for State {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        // Leave decorating to the UI for every client that is able to go without.
        self.set_decoration_mode(toplevel, Some(DecorationMode::ServerSide));
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        self.set_decoration_mode(toplevel, Some(mode));
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        self.set_decoration_mode(toplevel, Some(DecorationMode::ServerSide));
    }
}

impl State {
    /// Without a mode it is up to the client whether the toplevel is decorated.
    ///
    /// Clients are promised a configure for every request, also for one that changes nothing.
    /// Only if a change waits for the answer of the UI, that is sent with it and is enough, also
    /// for a mode that is another one.
    pub fn set_decoration_mode(&mut self, toplevel: ToplevelSurface, mode: Option<DecorationMode>) {
        let waiting = toplevel.has_pending_changes();
        let changed = toplevel.with_pending_state(|state| std::mem::replace(&mut state.decoration_mode, mode) != mode);
        let is_held = self.toplevels.iter().any(|entry| *entry.toplevel() == toplevel && entry.is_held());
        if toplevel.is_initial_configure_sent() {
            if !is_held && (changed || !waiting) {
                send_configure(&toplevel, self.output_size);
            }
            limit_configures(&self.display_handle, toplevel.wl_surface());
        }
    }
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, _seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|surface| self.display_handle.get_client(surface.id()).ok());
        let toplevel = focused.and_then(|surface| self.toplevel_of(surface));
        self.activation.focus_changed(client.as_ref().map(|client| client.id()), toplevel);
        // Whatever gives the keyboard has done this before, unless smithay did it by itself.
        self.tell_selections(client);
        // smithay has sent wl_keyboard.enter by now.
        self.offers.keyboard_entered(&self.display_handle);
        self.text_inputs.set_focus(focused);
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor = image;
        if let CursorImageStatus::Surface(surface) = &self.cursor {
            let surface = surface.clone();
            self.send_scale(&surface);
        }
        self.cursor_changed = true;
    }
}

impl TabletSeatHandler for State {}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self.scale;
        with_states(&surface, |states| {
            with_fractional_scale(states, |fractional| fractional.set_preferred_scale(scale));
        });
    }
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

impl SelectionHandler for State {
    type SelectionUserData = ();

    /// Called for the client that has the keyboard only.
    fn new_selection(&mut self, target: SelectionTarget, source: Option<SelectionSource>, _seat: Seat<Self>) {
        self.offers.selection_changed(target, source);
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for State {
    fn started(&mut self, source: Option<WlDataSource>, icon: Option<WlSurface>, _seat: Seat<Self>) {
        self.dragging = true;
        self.drag_over = None;
        // The icon starts at the pointer, whatever was committed to the surface before.
        self.drag_icon = icon.clone().map(|icon| (icon, Point::default()));
        if let Some(icon) = &icon {
            self.send_scale(icon);
        }
        self.drag_changed = true;
        // Where it is follows in `refresh()`, after what tells that there is a drag.
        self.drag_started = true;
        self.offers.drag_started(source.as_ref());
    }

    fn dropped(&mut self, target: Option<WlSurface>, validated: bool, _seat: Seat<Self>) {
        self.dragging = false;
        if validated {
            self.offers.drag_dropped();
        }
        self.offers.drag_ended();
        // File managers ask with a menu what to do with it. The pointer comes back after this.
        if validated {
            self.turned_to(target.as_ref());
        }
        if let Some((icon, _)) = self.drag_icon.take() {
            self.leave_output(&icon);
        }
        self.drag_changed = true;
    }
}
impl ServerDndGrabHandler for State {}
impl OutputHandler for State {}

// wl_compositor and wl_shm are in `crate::requests`, linux-dmabuf is in `crate::dmabuf_requests`.
// xdg_shell and its decoration are in `crate::xdg_requests`.
// wl_seat and what is made with it, and wl_output, are in `crate::objects`.
smithay::delegate_cursor_shape!(State);
smithay::delegate_fractional_scale!(State);
// wp_viewporter is in `crate::viewport_requests`.
smithay::delegate_single_pixel_buffer!(State);

#[cfg(test)]
#[path = "gpu_part_tests.rs"]
mod gpu_part_tests;

/// Buffers in NV12 in shared memory, from the request to the pixels.
#[cfg(test)]
#[path = "nv12_shm_tests.rs"]
mod nv12_shm_tests;

/// How much work it is to measure windows.
#[cfg(test)]
#[path = "measure_tests.rs"]
mod measure_tests;

/// What only shows in here: no client and no UI can tell that the image of a surface that is gone
/// is kept, as it does not count towards the memory limit anymore.
#[cfg(test)]
mod tests {
    use std::os::fd::{AsFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::thread::JoinHandle;
    use std::time::Duration;

    use smithay::reexports::wayland_server::Display;
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface};
    use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};

    use super::*;

    /// The client of the test below, which has nothing to do with what it is told.
    pub struct Picture;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Picture {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(Picture: ignore wl_compositor::WlCompositor);
    delegate_noop!(Picture: ignore wl_surface::WlSurface);
    delegate_noop!(Picture: ignore wl_shm::WlShm);
    delegate_noop!(Picture: ignore wl_shm_pool::WlShmPool);
    delegate_noop!(Picture: ignore wl_buffer::WlBuffer);

    /// Makes a surface that shows a buffer in shared memory.
    pub fn show(stream: UnixStream) -> (EventQueue<Picture>, wl_surface::WlSurface) {
        let connection = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<Picture>(&connection).unwrap();
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=1, ()).unwrap();
        let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
        // SAFETY: plain libc calls on a file descriptor that is owned right away.
        let fd = unsafe {
            let fd = libc::memfd_create(c"test-picture".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0, "memfd_create failed");
            assert_eq!(libc::ftruncate(fd, 64), 0, "ftruncate failed");
            OwnedFd::from_raw_fd(fd)
        };
        let pool = shm.create_pool(fd.as_fd(), 64, &qh, ());
        let surface = compositor.create_surface(&qh, ());
        surface.attach(Some(&pool.create_buffer(0, 4, 4, 16, wl_shm::Format::Argb8888, &qh, ())), 0, 0);
        surface.commit();
        queue.roundtrip(&mut Picture).unwrap();
        (queue, surface)
    }

    /// Answers a client until its thread is done.
    pub fn serve<T>(display: &mut Display<State>, state: &mut State, client: JoinHandle<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !client.is_finished() {
            assert!(Instant::now() < deadline, "the client is not done");
            display.dispatch_clients(state).unwrap();
            display.flush_clients().unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        client.join().unwrap()
    }

    #[test]
    fn the_image_of_a_destroyed_surface_is_dropped() {
        let mut display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        let (ours, theirs) = UnixStream::pair().unwrap();
        state.insert_test_client(ours, ClientState::default());

        let client = std::thread::spawn(move || show(theirs));
        let (mut queue, surface) = serve(&mut display, &mut state, client);
        state.refresh();
        assert_eq!(state.images.len(), 1);

        // The connection stays, so that nothing but the surface goes.
        let client = std::thread::spawn(move || {
            surface.destroy();
            queue.roundtrip(&mut Picture).unwrap();
            queue
        });
        let _queue = serve(&mut display, &mut state, client);
        assert!(state.images.is_empty());
        crate::tear_down(&mut display, &mut state);
    }

    /// Has a client of its own make toplevels, and returns their ids and the connection.
    fn open_windows(display: &mut Display<State>, state: &mut State, count: usize) -> (Vec<u32>, Connection) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        state.insert_test_client(ours, ClientState::default());
        let before = state.toplevels.len();
        let client = std::thread::spawn(move || crate::activation::tests::open_windows(theirs, count));
        let connection = serve(display, state, client);
        (state.toplevels[before..].iter().map(|entry| entry.id).collect(), connection)
    }

    #[test]
    fn ids_start_over_without_taking_one_that_is_in_use() {
        let mut display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        let (first, _first) = open_windows(&mut display, &mut state, 1);
        assert_eq!(first, [1]);

        state.next_id = i32::MAX as u32 - 1;
        let (ids, _second) = open_windows(&mut display, &mut state, 4);
        assert_eq!(ids, [i32::MAX as u32 - 1, i32::MAX as u32, 2, 3]);

        // All of them appear at once: in the order they were made, not in that of their ids.
        for entry in &state.toplevels {
            let source = Source { commit: None, shm: None, gpu: None, drawings: None, drawn: None };
            state.images.insert(entry.surface().id(), (source, Image::default()));
        }
        state.mark_all_dirty();
        state.refresh();
        let told: Vec<u32> = state
            .events
            .iter()
            .filter_map(|queued| match &queued.event {
                Event::ToplevelChanged(toplevel) => Some(toplevel.id),
                _ => None,
            })
            .collect();
        assert_eq!(told, [1, i32::MAX as u32 - 1, i32::MAX as u32, 2, 3]);
        crate::tear_down(&mut display, &mut state);
    }

    /// What is left of a toplevel that is gone must not be taken to mean a new one.
    #[test]
    fn ids_that_are_still_referred_to_are_passed_over() {
        let mut display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        state.destroyed_active = Some(1);
        state.pressed_toplevel = Some(2);
        state.pointer_over = Some((3, 0.0, 0.0));
        state.kept_from_drag = Some((4, 0.0, 0.0));
        state.pointer_taken_from = Some(5);
        state.activation.refer_to(Some(6), Some(7));
        let (ids, _connection) = open_windows(&mut display, &mut state, 1);
        assert_eq!(ids, [8]);
        crate::tear_down(&mut display, &mut state);
    }

    #[test]
    fn the_process_of_a_client_is_the_one_that_connected() {
        let (ours, _theirs) = UnixStream::pair().unwrap();
        assert_eq!(ClientState::new(&ours).pid, std::process::id());
        assert_eq!(ClientState::for_input_method(&ours, None).pid, std::process::id());
        // A program that was given its end of the connection is not the one that made it.
        assert_eq!(ClientState::for_input_method(&ours, Some(7)).pid, 7);
    }

    #[test]
    fn a_process_the_kernel_does_not_name_is_not_known() {
        assert_eq!([0, -1, libc::pid_t::MIN].map(known_pid), [0, 0, 0]);
        assert_eq!([1, libc::pid_t::MAX].map(known_pid), [1, libc::pid_t::MAX as u32]);

        // For a socket without a peer the kernel says zero, as for a peer in another PID namespace.
        // SAFETY: this takes any numbers.
        let socket = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
        assert!(socket >= 0, "socket failed");
        // SAFETY: the descriptor was just made, and nothing else owns it.
        assert_eq!(pid_of_peer(&unsafe { UnixStream::from_raw_fd(socket) }), 0);
        // What is no socket cannot be asked.
        let file = std::fs::File::open("/dev/null").unwrap();
        assert_eq!(pid_of_peer(&UnixStream::from(OwnedFd::from(file))), 0);
    }

    #[test]
    fn the_name_of_a_process_does_not_hide_its_parent_and_start() {
        let rest = "S 41 5 5 0 -1 4194560 1 2 3 4 5 6 7 8 20 0 1 0 987654 10 11";
        for name in ["sh", "a) R 1 (b", "\n) "] {
            assert_eq!(parent_and_start(&format!("42 ({name}) {rest}")), Some((41, 987654)), "{name:?}");
        }
        assert_eq!(parent_and_start(""), None);
        assert_eq!(parent_and_start("42 (sh) S 41"), None);
    }

    #[test]
    fn a_process_belongs_to_those_it_descends_from() {
        // The shell waits for its child, which is the process that is asked about.
        let mut shell = std::process::Command::new("sh")
            .args(["-c", "sh -c 'echo $$; read line'; true"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(shell.stdout.take().unwrap()), &mut line).unwrap();
        let child: u32 = line.trim().parse().unwrap();
        let started = Process::new(shell.id());
        assert!(started.start.is_some());
        let before = Process { start: started.start.map(|start| start - 1), ..started };
        let gone = Process { start: None, ..started };
        let found = [
            Process::descends_from(child, &[started]),
            Process::descends_from(shell.id(), &[started]),
            // The number is that of a process that is gone, and was used again.
            Process::descends_from(child, &[before]),
            Process::descends_from(shell.id(), &[gone]),
            // The application has started both, and is not an input method for that.
            Process::descends_from(child, &[Process::new(std::process::id())]),
            // The kernel says zero for a process of another PID namespace.
            Process::descends_from(0, &[started, Process::new(0)]),
        ];
        drop(shell.stdin.take());
        shell.wait().unwrap();
        assert_ne!(child, started.pid);
        assert_eq!(found, [true, true, false, false, false, false]);
    }
}
