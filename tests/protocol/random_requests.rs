//! Clients that send random requests, to find what ends or stalls the compositor.
//!
//! A sequence is a list of operations made from a seed alone, so that a seed always gives the same
//! list: up to four clients, some of them input methods, send requests of every global, with
//! extreme values, to objects that are gone, without reading the answers, and leave in the middle,
//! while the UI does what it can do. After that a new client has to be served as if nothing had
//! happened. What only the compositor knows, like serials, is filled in when an operation runs;
//! one that needs something that never came is skipped.
//!
//! Without settings a few seeds run, always the same. For a search, set (all are numbers):
//!
//! - `RANDOM_REQUESTS_SECONDS`: how long to run, one seed after the other.
//! - `RANDOM_REQUESTS_SEED`: the first seed.
//! - `RANDOM_REQUESTS_REPLAY`: run only this seed, and print what became of the clients.
//! - `RANDOM_REQUESTS_REDUCE`: when set, look for a shorter list that still fails, not for hangs.
//!
//! ```sh
//! RANDOM_REQUESTS_SECONDS=600 RANDOM_REQUESTS_SEED=1000 cargo test --test protocol -- random_requests
//! ```
//!
//! A failure prints the seed and its operations up to the one that failed. A sequence that takes
//! longer than a minute ends the test program after printing the same. When the process dies
//! without a word, as from a stack overflow, the seed is one of the 20 from the last number that
//! was printed on. A seed means the same only as long as this file stays the same.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fmt::{self, Debug, Formatter};
use std::io::{ErrorKind::WouldBlock, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Model, PhysicalSize};
use slint_wayland_compositor::{ui, Compositor, Event, Toplevel};
use wayland_client::backend::protocol::{AllowNull, ArgumentType, Interface};
use wayland_client::protocol::{
    wl_callback::WlCallback, wl_compositor::WlCompositor, wl_data_device_manager::WlDataDeviceManager,
    wl_data_offer::WlDataOffer, wl_display::WlDisplay, wl_output::WlOutput, wl_registry::WlRegistry, wl_seat::WlSeat,
    wl_shm::WlShm, wl_subcompositor::WlSubcompositor,
};
use wayland_client::Proxy;
use wayland_protocols::wp::{
    color_representation::v1::client::wp_color_representation_manager_v1::WpColorRepresentationManagerV1,
    cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    fifo::v1::client::wp_fifo_manager_v1::WpFifoManagerV1,
    fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    idle_inhibit::zv1::client::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
    presentation_time::client::wp_presentation::WpPresentation,
    primary_selection::zv1::client::{
        zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
        zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1,
    },
    single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1,
    text_input::zv1::client::zwp_text_input_manager_v1::ZwpTextInputManagerV1,
    text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    viewporter::client::wp_viewporter::WpViewporter,
};
use wayland_protocols::xdg::{
    activation::v1::client::xdg_activation_v1::XdgActivationV1,
    decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    shell::client::xdg_wm_base::XdgWmBase, xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1,
};
use wayland_protocols_misc::zwp_input_method_v2::client::zwp_input_method_manager_v2::ZwpInputMethodManagerV2;

use crate::{run_event_loop_for, Drag, Fixture, BLUE, BTN_LEFT};

/// The seeds that run without settings. In some of them a drag is given up by Escape, handlers are
/// replaced from inside of each other up to the limit, and drag actions are held back and told later.
const DEFAULT_SEEDS: std::ops::RangeInclusive<u64> = 16..=44;
/// How long the new client may wait for each thing it is to be told.
/// Generous, as the machine may be busy.
const PATIENCE: Duration = Duration::from_secs(10);
/// How long a sequence may take. Usual are less than a second.
const LONGEST: Duration = Duration::from_secs(60);
/// The size of the memory the clients make their buffers of.
const MEMORY: i32 = 1 << 20;
/// One no mouse has.
const OTHER_BUTTON: u32 = u32::MAX;

/// What the compositor offers, with the version. `Peer::connect()` checks that nothing is missing.
fn globals() -> Vec<(Known, u32)> {
    fn known<I: Proxy>(version: u32) -> (Known, u32) {
        (Known(I::interface()), version)
    }
    vec![
        known::<WlCompositor>(5),
        known::<WlSubcompositor>(1),
        known::<WlShm>(2),
        known::<WlDataDeviceManager>(3),
        known::<WlOutput>(4),
        known::<ZxdgOutputManagerV1>(3),
        known::<XdgWmBase>(6),
        known::<ZxdgDecorationManagerV1>(1),
        known::<XdgActivationV1>(1),
        known::<WpViewporter>(1),
        known::<WpFractionalScaleManagerV1>(1),
        known::<WpCursorShapeManagerV1>(2),
        known::<WpSinglePixelBufferManagerV1>(1),
        known::<WpPresentation>(2),
        known::<WpFifoManagerV1>(1),
        known::<WpColorRepresentationManagerV1>(1),
        known::<ZwpPrimarySelectionDeviceManagerV1>(1),
        known::<ZwpIdleInhibitManagerV1>(1),
        known::<ZwpTextInputManagerV3>(1),
        known::<ZwpTextInputManagerV1>(1),
        known::<ZwpInputMethodManagerV2>(1),
        // After what makes something for a seat, as in the compositor.
        known::<WlSeat>(9),
    ]
}

/// An interface that is printed as its name: it refers to others, and those back to it.
#[derive(Clone, Copy)]
struct Known(&'static Interface);

impl Debug for Known {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        f.write_str(self.0.name)
    }
}

/// xorshift64*
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        // Neighbouring seeds are to have nothing in common, and zero would stay zero.
        Self(seed.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, end: usize) -> usize {
        ((self.next() >> 32) as usize) % end
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())].clone()
    }

    /// Mostly something a client could mean, or else what is likely to overflow.
    fn int(&mut self) -> i32 {
        const MAX: i32 = i32::MAX;
        match self.below(10) {
            0..=5 => self.below(420) as i32 - 20,
            6 => self.pick(&[-1, 0, 1, 2]),
            7 => self.pick(&[-65536, -65535, 65535, 65536]),
            8 => self.pick(&[1 << 24, 1 << 30, MAX - 1, MAX]),
            _ => self.pick(&[-MAX - 1, -MAX, MAX]),
        }
    }

    fn positive(&mut self) -> i32 {
        self.int().checked_abs().unwrap_or(i32::MAX).max(1)
    }

    fn length(&mut self) -> f32 {
        let usual = self.below(800) as f32 / 2.0 - 20.0;
        self.pick(&[usual, usual, usual, usual, usual, 0.0, -65535.0, 65535.0, -3e9, 3e9, f32::MAX, f32::NAN])
    }

    fn text(&mut self) -> String {
        let text =
            self.pick(&["", "a", "text/plain", "text/plain;charset=utf-8", "äöü漢字🎈", "\n\u{1b}\0", "@", "\u{10}"]);
        text.repeat(if self.chance(3) { 100 } else { 1 })
    }
}

/// An argument of a request. Objects go by numbers of the list, which are not those of the wire,
/// as an operation that is skipped makes none.
#[derive(Clone, Debug)]
enum Arg {
    Int(i32),
    Uint(u32),
    Fixed(i32),
    Text(Option<String>),
    Array(Vec<u8>),
    Object(u32),
    New(u32),
    /// The two arguments of `wl_registry.bind`.
    Bind(Known, u32, u32),
    /// A file with `MEMORY` bytes, and the end of a pipe.
    Memory,
    Pipe,
    /// The last serial of an input event.
    Serial,
    /// The last one of a configure of this `xdg_surface`.
    Configure(u32),
}

/// Stand for the objects the compositor made last for a client.
const LAST_OFFER: u32 = u32::MAX;
const LAST_PRIMARY_OFFER: u32 = u32::MAX - 1;

#[derive(Clone)]
struct Request {
    client: usize,
    object: u32,
    interface: Known,
    opcode: usize,
    args: Vec<Arg>,
    times: usize,
}

impl Debug for Request {
    fn fmt(&self, f: &mut Formatter) -> fmt::Result {
        let (interface, name) = (self.interface, self.interface.0.requests[self.opcode].name);
        write!(f, "client {}: {interface:?}#{}.{name}{:?}", self.client, self.object, self.args)?;
        write!(f, "{}", if self.times > 1 { format!(" {} times", self.times) } else { String::new() })
    }
}

/// The first number is that of the client.
#[derive(Clone, Debug)]
enum Op {
    /// Whether it may be an input method.
    Connect(usize, bool),
    Request(Request),
    /// Two requests in turn, over and over, this many times each.
    InTurn(Request, Request, usize),
    /// Words that are no request, after which the client may be disconnected or never answered.
    Garbage(usize, Vec<u32>),
    /// Whether the client reads what it is told, which it does at first.
    Reads(usize, bool),
    Disconnect(usize),
    /// Lets the compositor run until this `xdg_surface` was configured, which it soon is.
    AwaitConfigure(usize, u32),
    /// Hands over all requests since the last turn at once, and lets the compositor run for some
    /// milliseconds.
    Turn(u64),
    /// The index of a function in `UI`.
    Ui(usize, Input),
    /// Binds the compositor to a new component of this size, and drops that component.
    Bind(u32, u32),
    DropUi,
    /// Replaces the event handler. The new one replaces itself with its first event, after it has
    /// called a function in `UI`, and so does each that follows, for all of these. The last one
    /// goes on, or binds the compositor to a component of this size with its first event.
    Handlers(VecDeque<(usize, Input)>, Option<(u32, u32)>),
}

/// What the functions in `UI` choose from.
#[derive(Clone, Debug)]
struct Input {
    /// Counts the toplevels there are, and one more that never was. Or `NEWEST`, or the one before.
    which: usize,
    x: f32,
    y: f32,
    number: i32,
    on: bool,
    text: String,
}

const NEWEST: usize = usize::MAX;
const NEWEST_BUT_ONE: usize = NEWEST - 1;

type UiFunction = fn(&Compositor, u32, &Input);

/// What the UI does, with the id of the toplevel that is meant, and how often compared with others.
const UI: &[(&str, usize, UiFunction)] = &[
    ("pointer_motion", 6, |compositor, id, input| compositor.pointer_motion(id, input.x, input.y)),
    // Another place each time, or nobody is told.
    ("many motions", 1, |compositor, id, _| {
        (0..3000).for_each(|step| compositor.pointer_motion(id, (step % 7) as f32, 5.0));
    }),
    ("pointer_leave", 1, |compositor, _, _| compositor.pointer_leave()),
    ("left button", 3, |compositor, _, input| compositor.pointer_button(BTN_LEFT, input.on)),
    ("other button", 1, |compositor, _, input| compositor.pointer_button(OTHER_BUTTON, input.on)),
    ("pointer_axis", 1, |compositor, _, input| compositor.pointer_axis(input.x, input.y)),
    ("key", 3, |compositor, _, input| compositor.key(&input.text, input.on)),
    ("Escape", 1, |compositor, _, input| compositor.key("\u{1b}", input.on)),
    ("release_keys", 1, |compositor, _, _| compositor.release_keys()),
    ("activate", 3, |compositor, id, _| compositor.activate(id)),
    ("close", 1, |compositor, id, _| compositor.close(id)),
    ("set_minimized", 3, |compositor, id, input| compositor.set_minimized(id, input.on)),
    ("set_maximized", 1, |compositor, id, input| compositor.set_maximized(id, input.on)),
    ("set_fullscreen", 1, |compositor, id, input| compositor.set_fullscreen(id, input.on)),
    ("resize", 2, |compositor, id, input| compositor.resize(id, input.x, input.y)),
    ("resize_drag", 1, |compositor, id, input| compositor.resize_drag(id, input.x, input.y)),
    ("set_item_position", 3, |compositor, id, input| compositor.set_item_position(id, input.x, input.y)),
    ("set_item_stacking", 1, |compositor, id, input| compositor.set_item_stacking(id, input.number)),
    ("set_output_size", 1, |compositor, _, input| compositor.set_output_size(input.x as u32, input.number as u32)),
    ("set_output_scale", 1, |compositor, _, input| compositor.set_output_scale(input.x / 100.0)),
    // Enough for some of the windows, or none.
    ("set_shm_memory_limit", 1, |compositor, _, input| {
        compositor.set_shm_memory_limit((input.number as u32 as usize).saturating_mul(999))
    }),
    ("commit_text", 1, |compositor, _, input| compositor.commit_text(&input.text)),
    ("set_preedit_text", 1, |compositor, _, input| {
        compositor.set_preedit_text(&input.text, input.on.then_some(input.number as usize));
    }),
    ("delete_surrounding_text", 1, |compositor, _, input| {
        compositor.delete_surrounding_text(input.number as u32, input.x as u32);
    }),
];

struct Object {
    id: u32,
    interface: &'static Interface,
    version: u32,
    alive: bool,
}

struct Window {
    surface: u32,
    xdg_surface: u32,
    role: u32,
}

/// What a client has made, as far as the author of the list knows.
#[derive(Default)]
struct Side {
    objects: Vec<Object>,
    windows: Vec<Window>,
    pool: u32,
    /// The surfaces with a viewport, of which one can have only one.
    scaled: Vec<u32>,
    /// Surfaces that are used for nothing else.
    cursor: u32,
    icon: u32,
}

/// Requests that usually are an error for objects picked at random, and end the client: these come
/// in an order that makes sense, and only now and then from `anything()`.
const RISKY: &str = "wl_registry.bind wl_shm_pool.create_buffer wl_shm_pool.resize \
    wl_subcompositor.get_subsurface wl_surface.destroy wl_surface.attach wl_subsurface.place_above \
    wl_subsurface.place_below xdg_wm_base.destroy xdg_wm_base.get_xdg_surface xdg_surface.destroy \
    xdg_surface.get_toplevel xdg_surface.get_popup xdg_surface.ack_configure xdg_popup.destroy xdg_popup.grab \
    xdg_toplevel.destroy xdg_toplevel.set_parent wp_viewporter.get_viewport \
    wp_fractional_scale_manager_v1.get_fractional_scale wp_fifo_manager_v1.get_fifo \
    zxdg_decoration_manager_v1.get_toplevel_decoration zwp_input_method_v2.get_input_popup_surface \
    xdg_activation_token_v1.commit wl_data_source.set_actions wl_data_offer.finish wl_data_offer.set_actions";

/// Writes the list of operations for a seed.
struct Author {
    random: Random,
    ops: Vec<Op>,
    sides: Vec<Side>,
    /// The client that is acting.
    client: usize,
    next_id: u32,
}

fn write(seed: u64) -> Vec<Op> {
    let mut random = Random::new(seed);
    let clients = 1 + random.below(4);
    let steps = 40 + random.below(120);
    let mut author = Author { random, ops: Vec::new(), sides: Vec::new(), client: 0, next_id: 2 };
    for client in 0..clients {
        author.sides.push(Side::default());
        author.client = client;
        author.connect();
        author.window();
    }
    for _ in 0..steps {
        author.client = author.random.below(clients);
        author.step();
    }
    author.ops
}

impl Author {
    fn side(&mut self) -> &mut Side {
        &mut self.sides[self.client]
    }

    fn turn(&mut self) {
        let milliseconds = self.random.below(4) as u64;
        self.ops.push(Op::Turn(milliseconds));
    }

    fn ui(&mut self, name: &str) {
        let input = self.input();
        self.ui_with(name, input);
    }

    fn input(&mut self) -> Input {
        let (which, x, y) = (self.random.below(9), self.random.length(), self.random.length());
        let (number, on) = (self.random.int(), self.random.chance(50));
        let text = self.random.text();
        Input { which, x, y, number, on, text }
    }

    fn ui_with(&mut self, name: &str, input: Input) {
        self.ops.push(Op::Ui(ui_index(name), input));
    }

    /// For what only goes down and up.
    fn press_or_release(&mut self, name: &str, on: bool) {
        self.ui_with(name, Input { which: 0, x: 0.0, y: 0.0, number: 0, on, text: String::new() });
    }

    fn left_button(&mut self, on: bool) {
        self.press_or_release("left button", on);
    }

    /// Any object of this interface that still exists, preferably a new one, or 0.
    fn some(&mut self, interface: &str) -> u32 {
        let of_interface = |object: &&Object| object.alive && object.interface.name == interface;
        let skipped = if self.random.chance(60) { 0 } else { self.random.below(5) };
        let objects = &self.side().objects;
        objects.iter().rev().filter(of_interface).take(skipped + 1).last().map_or(0, |object| object.id)
    }

    /// Has the client make a request, and returns the object it makes, if any. Without an object
    /// that is needed, or in a version that does not have it, there is no request.
    fn ask(&mut self, object: u32, name: &str, args: Vec<Arg>) -> u32 {
        let Some(known) = self.side().objects.iter().find(|known| known.id == object) else { return 0 };
        let (interface, version) = (known.interface, known.version);
        let opcode = interface.requests.iter().position(|request| request.name == name).expect(name);
        self.request(
            version,
            Request { client: self.client, object, interface: Known(interface), opcode, args, times: 1 },
        )
    }

    /// The same with arguments a client could choose.
    fn usual(&mut self, object: u32, name: &str) -> u32 {
        let Some(known) = self.side().objects.iter().find(|known| known.id == object) else { return 0 };
        let interface = known.interface;
        let opcode = interface.requests.iter().position(|request| request.name == name).expect(name);
        let args = self.arguments(object, interface, opcode, true);
        self.ask(object, name, args)
    }

    /// The same for an object of this interface.
    fn ask_some(&mut self, interface: &str, name: &str, args: Vec<Arg>) -> u32 {
        let object = self.some(interface);
        self.ask(object, name, args)
    }

    /// The same for a request that is written already, but for the object it makes.
    fn request(&mut self, version: u32, mut request: Request) -> u32 {
        let Request { object, interface, opcode, ref mut args, .. } = request;
        let description = &interface.0.requests[opcode];
        let mut new = 0;
        if let Some(position) = description.signature.iter().position(|kind| *kind == ArgumentType::NewId) {
            if let Some(child) = description.child_interface {
                (new, self.next_id) = (self.next_id, self.next_id + 1);
                args.insert(position, Arg::New(new));
                self.side().objects.push(Object { id: new, interface: child, version, alive: true });
            }
        }
        let missing = |(kind, arg): (&ArgumentType, &Arg)| {
            *kind == ArgumentType::Object(AllowNull::No) && matches!(arg, Arg::Object(0))
        };
        if description.since > version || description.signature.iter().zip(&*args).any(missing) {
            if new != 0 {
                self.side().objects.pop();
            }
            return 0;
        }
        if description.is_destructor {
            self.side().objects.iter_mut().filter(|known| known.id == object).for_each(|known| known.alive = false);
        }
        self.ops.push(Op::Request(request));
        new
    }

    /// A client in the place of the one that was there, which knows all globals.
    fn connect(&mut self) {
        let input_method = self.random.chance(20);
        self.ops.push(Op::Connect(self.client, input_method));
        let registry = Object { id: 2, interface: WlRegistry::interface(), version: 1, alive: true };
        let display = Object { id: 1, interface: WlDisplay::interface(), version: 1, alive: true };
        *self.side() = Side { objects: vec![display, registry], ..Default::default() };
        self.next_id = self.next_id.max(3);
        for (interface, version) in globals() {
            if input_method || interface.0.name != "zwp_input_method_manager_v2" {
                let version =
                    if self.random.chance(90) { version } else { 1 + self.random.below(version as usize) as u32 };
                self.bind(interface, version);
            }
        }
        let seat = self.some("wl_seat");
        self.ask(seat, "get_pointer", vec![]);
        self.ask(seat, "get_keyboard", vec![]);
        for (manager, request) in [
            ("wl_data_device_manager", "get_data_device"),
            ("zwp_primary_selection_device_manager_v1", "get_device"),
            ("zwp_text_input_manager_v3", "get_text_input"),
            ("zwp_input_method_manager_v2", "get_input_method"),
        ] {
            self.ask_some(manager, request, vec![Arg::Object(seat)]);
        }
        self.ask_some("zwp_text_input_manager_v1", "create_text_input", vec![]);
        let pool = self.ask_some("wl_shm", "create_pool", vec![Arg::Memory, Arg::Int(MEMORY)]);
        let cursor = self.ask_some("wl_compositor", "create_surface", vec![]);
        let icon = self.ask_some("wl_compositor", "create_surface", vec![]);
        let side = self.side();
        (side.pool, side.cursor, side.icon) = (pool, cursor, icon);
        self.turn();
    }

    fn bind(&mut self, interface: Known, version: u32) {
        let id = self.next_id;
        self.next_id += 1;
        self.side().objects.push(Object { id, interface: interface.0, version, alive: true });
        let registry = Known(WlRegistry::interface());
        let args = vec![Arg::Bind(interface, version, id)];
        let client = self.client;
        self.ops.push(Op::Request(Request { client, object: 2, interface: registry, opcode: 0, args, times: 1 }));
    }

    fn step(&mut self) {
        match self.random.below(100) {
            0..=3 => self.connect(),
            4..=6 => self.window(),
            7..=15 => self.menu(),
            16..=20 => self.child(),
            21..=34 => {
                let surface = self.some("wl_surface");
                self.draw(surface);
            }
            35..=38 => self.select(),
            39..=43 => self.drag(),
            44..=46 => self.type_text(),
            47..=49 => self.extra(),
            50..=51 => self.window_goes(),
            52..=71 => (0..1 + self.random.below(4)).for_each(|_| self.anything()),
            72..=88 => self.ui_acts(),
            89 => match self.random.below(4) {
                0 => self.ops.push(Op::Disconnect(self.client)),
                1 => {
                    let words = (0..1 + self.random.below(5)).map(|_| self.random.int() as u32).collect();
                    self.ops.push(Op::Garbage(self.client, words));
                }
                _ => self.ops.push(Op::Reads(self.client, false)),
            },
            90 => self.ops.push(Op::Reads(self.client, true)),
            91..=92 if self.random.chance(70) => {
                let size = (1 + self.random.below(2000) as u32, 1 + self.random.below(2000) as u32);
                self.ops.push(Op::Bind(size.0, size.1));
            }
            91..=92 => self.ops.push(Op::DropUi),
            93 => self.handlers(),
            _ => self.turn(),
        }
    }

    fn window(&mut self) {
        let surface = self.ask_some("wl_compositor", "create_surface", vec![]);
        let xdg_surface = self.ask_some("xdg_wm_base", "get_xdg_surface", vec![Arg::Object(surface)]);
        let role = self.ask(xdg_surface, "get_toplevel", vec![]);
        if self.random.chance(30) {
            self.tamed(role);
        }
        self.show(Window { surface, xdg_surface, role });
        self.ui("set_item_position");
    }

    /// Gives a window or a menu its first content.
    fn show(&mut self, window: Window) {
        let (surface, xdg_surface) = (window.surface, window.xdg_surface);
        if window.role == 0 {
            return;
        }
        self.side().windows.push(window);
        self.ask(surface, "commit", vec![]);
        self.ops.push(Op::AwaitConfigure(self.client, xdg_surface));
        self.ask(xdg_surface, "ack_configure", vec![Arg::Configure(xdg_surface)]);
        self.draw(surface);
        if self.random.chance(50) {
            self.turn();
        }
    }

    fn menu(&mut self) {
        let count = self.side().windows.len();
        if count == 0 {
            return self.window();
        }
        let nth = count - 1 - self.random.below(count.min(3));
        let parent = self.side().windows[nth].xdg_surface;
        let positioner = self.ask_some("xdg_wm_base", "create_positioner", vec![]);
        self.usual(positioner, "set_size");
        self.usual(positioner, "set_anchor_rect");
        (0..self.random.below(6)).for_each(|_| self.tamed(positioner));
        self.usual(positioner, "set_constraint_adjustment");
        if self.random.chance(30) {
            self.ui("set_item_position");
        }
        let surface = self.ask_some("wl_compositor", "create_surface", vec![]);
        let xdg_surface = self.ask_some("xdg_wm_base", "get_xdg_surface", vec![Arg::Object(surface)]);
        let role = self.ask(xdg_surface, "get_popup", vec![Arg::Object(parent), Arg::Object(positioner)]);
        if self.random.chance(50) {
            let seat = self.some("wl_seat");
            self.ask(role, "grab", vec![Arg::Object(seat), Arg::Serial]);
        }
        self.show(Window { surface, xdg_surface, role });
    }

    fn child(&mut self) {
        let parent = self.some("wl_surface");
        let surface = self.ask_some("wl_compositor", "create_surface", vec![]);
        let args = vec![Arg::Object(surface), Arg::Object(parent)];
        let subsurface = self.ask_some("wl_subcompositor", "get_subsurface", args);
        (0..self.random.below(4)).for_each(|_| self.tamed(subsurface));
        self.draw(surface);
        if self.random.chance(60) {
            self.ask(parent, "commit", vec![]);
        }
    }

    /// Commits a buffer, or only something about the one there is.
    fn draw(&mut self, surface: u32) {
        let new = !self.side().scaled.contains(&surface);
        if self.random.chance(20) && new {
            self.side().scaled.push(surface);
            let viewport = self.ask_some("wp_viewporter", "get_viewport", vec![Arg::Object(surface)]);
            (0..2).for_each(|_| self.tamed(viewport));
        }
        let mut buffer = 0;
        if self.random.chance(80) {
            if self.random.chance(10) {
                let color = (0..4).map(|_| Arg::Uint(self.random.next() as u32)).collect();
                buffer = self.ask_some("wp_single_pixel_buffer_manager_v1", "create_u32_rgba_buffer", color);
            } else {
                // A multiple of every scale that is common here.
                let (width, height) = (6 * (1 + self.random.below(60)) as i32, 6 * (1 + self.random.below(60)) as i32);
                let format = self.random.below(2) as u32;
                let args = [0, width, height, width * 4].map(Arg::Int).into_iter().chain([Arg::Uint(format)]);
                let pool = self.side().pool;
                buffer = self.ask(pool, "create_buffer", args.collect());
            }
        }
        if buffer != 0 || self.random.chance(20) {
            self.ask(surface, "attach", vec![Arg::Object(buffer), Arg::Int(0), Arg::Int(0)]);
        }
        for _ in 0..self.random.below(5) {
            let name = self.random.pick(&["damage", "damage_buffer"]);
            self.usual(surface, name);
        }
        (0..self.random.below(3)).for_each(|_| self.tamed(surface));
        if self.random.chance(40) {
            self.ask(surface, "frame", vec![]);
        }
        if self.random.chance(20) {
            self.ask_some("wp_presentation", "feedback", vec![Arg::Object(surface)]);
        }
        self.ask(surface, "commit", vec![]);
        if self.random.chance(30) {
            self.ask(buffer, "destroy", vec![]);
        }
    }

    /// A press in a window, so that the client gets a serial it can use.
    fn press(&mut self) {
        let (which, x, y) = (self.random.below(9), self.random.below(100) as f32, self.random.below(100) as f32);
        self.ui_with("pointer_motion", Input { which, x, y, number: 0, on: false, text: String::new() });
        self.left_button(true);
        self.ops.push(Op::Turn(2));
    }

    /// The source of a selection or a drag, with a few types.
    fn source(&mut self, manager: &str, request: &str) -> u32 {
        let source = self.ask_some(manager, request, vec![]);
        for _ in 0..self.random.below(4) {
            self.usual(source, "offer");
        }
        source
    }

    fn select(&mut self) {
        if self.random.chance(50) {
            self.press();
        }
        let (manager, make, device) = self.random.pick(&[
            ("wl_data_device_manager", "create_data_source", "wl_data_device"),
            ("zwp_primary_selection_device_manager_v1", "create_source", "zwp_primary_selection_device_v1"),
        ]);
        let source = self.source(manager, make);
        self.ask_some(device, "set_selection", vec![Arg::Object(source), Arg::Serial]);
        self.turn();
        self.left_button(false);
        if self.random.chance(20) {
            self.ask(source, "destroy", vec![]);
        }
    }

    fn drag(&mut self) {
        if self.random.chance(40) {
            return self.undecided_drag();
        }
        self.press();
        let source =
            if self.random.chance(85) { self.source("wl_data_device_manager", "create_data_source") } else { 0 };
        if self.random.chance(60) {
            // Copy and move, so that the target has a choice.
            self.ask(source, "set_actions", vec![Arg::Uint(3)]);
        } else {
            self.usual(source, "set_actions");
        }
        let from = self.client;
        let origin = self.some("wl_surface");
        let icon = if self.random.chance(50) { self.side().icon } else { 0 };
        let args = [source, origin, icon].map(Arg::Object).into_iter().chain([Arg::Serial]).collect();
        self.ask_some("wl_data_device", "start_drag", args);
        self.draw(icon);
        for _ in 0..self.random.below(5) {
            self.ui("pointer_motion");
            self.turn();
            self.client = self.random.below(self.sides.len());
            if self.random.chance(40) {
                self.changes_its_mind(from);
            } else {
                self.offered();
            }
            if self.random.chance(10) {
                self.press_or_release("Escape", true);
                if self.random.chance(70) {
                    self.press_or_release("Escape", false);
                }
            }
        }
        if self.random.chance(80) {
            self.left_button(false);
        }
    }

    /// A drag from one new window to another, whose client changes its mind all the time.
    fn undecided_drag(&mut self) {
        let from = self.client;
        let to = self.random.below(self.sides.len());
        for client in [to, from] {
            self.client = client;
            self.window();
        }
        self.ops.push(Op::Turn(2));
        // Side by side, or the pointer would be on the one that was told to be above.
        let at = |which, x| Input { which, x, y: 5.0, number: 0, on: false, text: String::new() };
        self.ui_with("set_item_position", at(NEWEST, 0.0));
        self.ui_with("set_item_position", at(NEWEST_BUT_ONE, 1000.0));
        self.ui_with("pointer_motion", at(NEWEST, 5.0));
        self.left_button(true);
        self.ops.push(Op::Turn(2));
        let source = self.source("wl_data_device_manager", "create_data_source");
        self.ask(source, "offer", vec![Arg::Text(Some("text/plain".to_string()))]);
        self.ask(source, "set_actions", vec![Arg::Uint(3)]);
        let origin = self.side().windows.last().map_or(0, |window| window.surface);
        let args = [source, origin, 0].map(Arg::Object).into_iter().chain([Arg::Serial]).collect();
        self.ask_some("wl_data_device", "start_drag", args);
        self.ops.push(Op::Turn(2));
        self.ui_with("pointer_motion", at(NEWEST_BUT_ONE, 5.0));
        self.ops.push(Op::Turn(2));
        self.client = to;
        (0..1 + self.random.below(2)).for_each(|_| self.changes_its_mind(from));
        match self.random.below(10) {
            0..=1 => self.press_or_release("Escape", true),
            2..=7 => self.left_button(false),
            _ => {}
        }
    }

    /// Has the target of a drag choose another action or type more often than its source, the
    /// client `from`, is told before it has read. The source may also stop reading for a while.
    fn changes_its_mind(&mut self, from: usize) {
        let device = self.some("wl_data_device");
        let version = self.side().objects.iter().find(|known| known.id == device).map_or(0, |known| known.version);
        if version < 3 {
            return;
        }
        let reads = self.random.chance(70);
        if !reads {
            self.ops.push(Op::Reads(from, false));
        }
        let (name, args) = if self.random.chance(70) {
            ("set_actions", [1, 2].map(|action| vec![Arg::Uint(action), Arg::Uint(action)]))
        } else {
            ("accept", [Some("text/plain".to_string()), None].map(|text| vec![Arg::Serial, Arg::Text(text)]))
        };
        let interface = Known(WlDataOffer::interface());
        let opcode = interface.0.requests.iter().position(|request| request.name == name).expect(name);
        let client = self.client;
        let [one, other] = args.map(|args| Request { client, object: LAST_OFFER, interface, opcode, args, times: 1 });
        let times = 100 + self.random.below(200);
        self.ops.push(Op::InTurn(one.clone(), other, times));
        if self.random.chance(50) {
            // The last choice the source was told may be the other one. Then this one is kept for it.
            self.ops.push(Op::Request(one));
        }
        if self.random.chance(60) {
            self.turn();
        }
        if !reads && self.random.chance(70) {
            self.ops.push(Op::Reads(from, true));
        }
    }

    /// Does something with what another client offers.
    fn offered(&mut self) {
        let (object, interface) = self.random.pick(&[
            (LAST_OFFER, WlDataOffer::interface()),
            (LAST_PRIMARY_OFFER, ZwpPrimarySelectionOfferV1::interface()),
        ]);
        let opcode = self.random.below(interface.requests.len());
        let args = self.arguments(object, interface, opcode, true);
        let (client, interface) = (self.client, Known(interface));
        self.request(interface.0.version, Request { client, object, interface, opcode, args, times: 1 });
    }

    fn type_text(&mut self) {
        let (interface, first, last) = self.random.pick(&[
            ("zwp_text_input_v3", "enable", "commit"),
            ("zwp_text_input_v1", "activate", "commit_state"),
            ("zwp_input_method_v2", "commit_string", "commit"),
        ]);
        let object = self.some(interface);
        self.usual(object, first);
        (0..self.random.below(5)).for_each(|_| self.tamed(object));
        self.usual(object, last);
    }

    /// Something that goes with a surface, of which there can mostly be one only.
    fn extra(&mut self) {
        let (manager, request, on) = self.random.pick(&[
            ("wp_fractional_scale_manager_v1", "get_fractional_scale", "wl_surface"),
            ("wp_fifo_manager_v1", "get_fifo", "wl_surface"),
            ("wp_color_representation_manager_v1", "get_surface", "wl_surface"),
            ("zwp_idle_inhibit_manager_v1", "create_inhibitor", "wl_surface"),
            ("zxdg_decoration_manager_v1", "get_toplevel_decoration", "xdg_toplevel"),
            ("wp_cursor_shape_manager_v1", "get_pointer", "wl_pointer"),
        ]);
        let on = self.some(on);
        let new = self.ask_some(manager, request, vec![Arg::Object(on)]);
        (0..self.random.below(4)).for_each(|_| self.tamed(new));
    }

    /// Destroys a window or a menu, in the right order, or some of it.
    fn window_goes(&mut self) {
        let count = self.side().windows.len();
        if count == 0 {
            return;
        }
        let Window { surface, xdg_surface, role } = self.side().windows.remove(count - 1);
        let parts = if self.random.chance(80) { 3 } else { 1 + self.random.below(2) };
        for object in [role, xdg_surface, surface].into_iter().take(parts) {
            self.ask(object, "destroy", vec![]);
        }
    }

    /// Any request to any object, rarely one that is gone.
    fn anything(&mut self) {
        if self.random.chance(10) {
            return self.offered();
        }
        let gone = self.random.chance(3);
        let candidates: Vec<u32> =
            self.side().objects.iter().filter(|object| object.alive != gone).map(|object| object.id).collect();
        if !candidates.is_empty() {
            // Of the globals there is one each, of the rest there soon are many.
            let recent = candidates.len().saturating_sub(40);
            let from = if self.random.chance(50) { recent } else { 0 };
            let object = self.random.pick(&candidates[from..]);
            let wild = self.random.chance(2);
            self.random_request(object, wild);
        }
    }

    /// A request to this object that a client could make.
    fn tamed(&mut self, object: u32) {
        self.random_request(object, false);
    }

    fn random_request(&mut self, object: u32, wild: bool) {
        let Some(known) = self.side().objects.iter().find(|known| known.id == object) else { return };
        let (interface, version) = (known.interface, known.version);
        let may_destroy = self.random.chance(8);
        let candidates: Vec<usize> = (0..interface.requests.len())
            .filter(|opcode| {
                let request = &interface.requests[*opcode];
                let name = format!("{}.{}", interface.name, request.name);
                let risky = RISKY.split(' ').any(|risky| risky == name) || (request.is_destructor && !may_destroy);
                request.since <= version && (wild || !risky)
            })
            .collect();
        // Another registry would tell its globals once more, and nothing else is new with it.
        if candidates.is_empty() || interface.name == "wl_registry" || (interface.name == "wl_display" && !wild) {
            return;
        }
        let opcode = self.random.pick(&candidates);
        let args = self.arguments(object, interface, opcode, !wild);
        let makes_objects = interface.requests[opcode].child_interface.is_some();
        let destroys = interface.requests[opcode].is_destructor;
        let times = if makes_objects || destroys || !self.random.chance(2) { 1 } else { 300 };
        let (client, interface) = (self.client, Known(interface));
        self.request(version, Request { client, object, interface, opcode, args, times });
    }

    /// Arguments for all but the new object.
    fn arguments(&mut self, object: u32, interface: &Interface, opcode: usize, tame: bool) -> Vec<Arg> {
        let request = &interface.requests[opcode];
        let mut interfaces = request.arg_interfaces.iter();
        let mut args = Vec::new();
        for kind in request.signature {
            args.push(match kind {
                ArgumentType::Int => Arg::Int(self.random.int()),
                ArgumentType::Uint if self.random.chance(30) => Arg::Serial,
                ArgumentType::Uint if self.random.chance(80) => Arg::Uint(self.random.below(12) as u32),
                ArgumentType::Uint => Arg::Uint(self.random.int() as u32),
                ArgumentType::Fixed => Arg::Fixed(self.random.int()),
                ArgumentType::Str(null) if *null == AllowNull::Yes && self.random.chance(20) => Arg::Text(None),
                ArgumentType::Str(_) => Arg::Text(Some(self.random.text())),
                ArgumentType::Object(null) => {
                    let interface = interfaces.next().expect("the interface of an argument").name;
                    let none = *null == AllowNull::Yes && self.random.chance(30);
                    Arg::Object(if none { 0 } else { self.some(interface) })
                }
                ArgumentType::NewId => continue,
                ArgumentType::Array => Arg::Array((0..self.random.below(9)).map(|byte| byte as u8).collect()),
                ArgumentType::Fd if interface.name == "wl_shm" => Arg::Memory,
                ArgumentType::Fd => Arg::Pipe,
            });
        }
        if tame {
            self.tame(interface.name, request.name, &mut args);
            if (interface.name, request.name) == ("xdg_surface", "ack_configure") {
                args = vec![Arg::Configure(object)];
            }
        }
        args
    }

    /// Replaces what would be a protocol error by something allowed.
    fn tame(&mut self, interface: &str, request: &str, args: &mut [Arg]) {
        let mut uint = |end| Arg::Uint(self.random.below(end) as u32);
        match (interface, request) {
            ("wl_surface", "attach") => args[1..].fill(Arg::Int(0)),
            ("wl_surface", "set_buffer_transform") => args[0] = Arg::Int(self.random.below(8) as i32),
            ("wl_surface", "set_buffer_scale") => args[0] = Arg::Int(self.random.pick(&[1, 1, 2, 3])),
            ("wl_shm", "create_pool") => args[1] = Arg::Int(self.random.positive()),
            ("wl_pointer", "set_cursor") => {
                args[1] = Arg::Object(self.random.pick(&[0, self.sides[self.client].cursor]))
            }
            ("wl_data_device", "start_drag") => args[2] = Arg::Object(0),
            ("wl_data_source" | "wl_data_offer", "set_actions") => {
                args[0] = uint(8);
                if let Some(preferred) = args.get_mut(1) {
                    *preferred = Arg::Uint(self.random.pick(&[0, 1, 2, 4]));
                }
            }
            // The number of states an input method was told.
            ("zwp_input_method_v2", "commit") => args[0] = uint(4),
            ("xdg_positioner", "set_anchor" | "set_gravity") => args[0] = uint(9),
            ("xdg_positioner", "set_constraint_adjustment") => args[0] = uint(64),
            ("xdg_positioner", "set_size" | "set_parent_size")
            | ("xdg_positioner", "set_anchor_rect")
            | ("xdg_surface", "set_window_geometry") => {
                let position = args.len() - 2;
                args[position..].fill_with(|| Arg::Int(self.random.positive()));
            }
            ("xdg_toplevel", "set_max_size") => args.fill_with(|| Arg::Int(self.random.positive())),
            ("xdg_toplevel", "set_min_size") => args.fill_with(|| Arg::Int(self.random.below(300) as i32)),
            ("xdg_toplevel", "resize") => args[2] = Arg::Uint(self.random.pick(&[0, 1, 2, 4, 5, 6, 8, 9, 10])),
            ("wp_viewport", "set_destination") if self.random.chance(20) => args.fill(Arg::Int(-1)),
            ("wp_viewport", "set_destination") => args.fill_with(|| Arg::Int(self.random.positive())),
            ("wp_viewport", "set_source") if self.random.chance(20) => args.fill(Arg::Fixed(-256)),
            // In 256th of a pixel. Half a pixel is an error unless there is a destination, and leaves
            // the surface without a size until the client is gone.
            ("wp_viewport", "set_source") => {
                let lengths = self.random.pick(&[[128, 128], [256, 256], [512, 1024]]);
                args[..2].fill_with(|| Arg::Fixed(self.random.below(3) as i32 * 128));
                args[2..].fill_with(|| Arg::Fixed(self.random.pick(&lengths)));
            }
            ("zxdg_toplevel_decoration_v1", "set_mode") => args[0] = Arg::Uint(1 + self.random.below(2) as u32),
            ("wp_color_representation_surface_v1", "set_alpha_mode") => args[0] = Arg::Uint(0),
            // Mostly identity with full range: nobody is offered NV12 here, and the others are an error
            // with content in RGB.
            ("wp_color_representation_surface_v1", "set_coefficients_and_range") => {
                let pair = self.random.pick(&[[1, 1], [1, 1], [1, 1], [2, 1], [2, 2], [4, 1], [4, 2]]);
                args.clone_from_slice(&pair.map(Arg::Uint));
            }
            ("wp_color_representation_surface_v1", "set_chroma_location") => {
                args[0] = Arg::Uint(1 + self.random.below(6) as u32)
            }
            ("wp_cursor_shape_device_v1", "set_shape") => args[1] = Arg::Uint(1 + self.random.below(34) as u32),
            _ => {}
        }
    }

    fn ui_acts(&mut self) {
        let name = self.ui_name();
        self.ui(name);
    }

    fn ui_name(&mut self) -> &'static str {
        let weights = UI.iter().flat_map(|(name, weight, _)| std::iter::repeat_n(*name, *weight));
        self.random.pick(&weights.collect::<Vec<_>>())
    }

    /// Sometimes more handlers than run one within another, which are 16.
    fn handlers(&mut self) {
        let count = if self.random.chance(30) { 17 + self.random.below(8) } else { self.random.below(4) };
        // What is new each time makes an event each time, for the next handler.
        let same = self.random.chance(60).then(|| self.input());
        let acts = (0..count).map(|nth| match &same {
            Some(input) => (ui_index("set_maximized"), Input { on: nth % 2 == 0, ..input.clone() }),
            None => (ui_index(self.ui_name()), self.input()),
        });
        let acts = acts.collect();
        let size = (1 + self.random.below(2000) as u32, 1 + self.random.below(2000) as u32);
        let bind = self.random.chance(30).then_some(size);
        self.ops.push(Op::Handlers(acts, bind));
    }
}

fn ui_index(name: &str) -> usize {
    UI.iter().position(|function| function.0 == name).expect(name)
}

/// A connection that is written by hand, as wayland-client would refuse most of this.
#[derive(Default)]
struct Peer {
    /// Until the compositor has closed it.
    stream: Option<UnixStream>,
    output: Vec<u8>,
    files: Vec<OwnedFd>,
    input: Vec<u8>,
    ignoring: bool,
    /// Whether the client sent what is no request: it need not get an answer anymore.
    garbage: bool,
    next_id: u32,
    /// The ids on the wire of the numbers in the list, and what these objects are.
    ids: HashMap<u32, u32>,
    interfaces: HashMap<u32, &'static Interface>,
    globals: Vec<(u32, String, u32)>,
    answered: HashSet<u32>,
    serial: u32,
    configures: HashMap<u32, u32>,
}

impl Peer {
    fn connect(compositor: &Compositor, input_method: bool) -> Self {
        let (mut stream, server) = UnixStream::pair().unwrap();
        if input_method {
            compositor.add_input_method(server).unwrap();
        } else {
            stream = UnixStream::connect(crate::socket_path(compositor)).expect("connecting to the compositor");
        }
        stream.set_nonblocking(true).unwrap();
        let mut peer = Self { stream: Some(stream), next_id: 3, ..Default::default() };
        peer.ids.extend([(1, 1), (2, 2)]);
        peer.interfaces.extend([(1, WlDisplay::interface()), (2, WlRegistry::interface())]);
        peer.message(1, 1, &[2]);
        peer.expect_answer("the globals");
        let known = globals();
        for (_, name, version) in &peer.globals {
            let same = known.iter().any(|(interface, known)| interface.0.name == name && version == known);
            assert!(same, "{name} is offered in version {version}: globals() in this file does not say so");
        }
        peer
    }

    fn message(&mut self, object: u32, opcode: u32, args: &[u32]) {
        let header = [object, (8 + 4 * args.len() as u32) << 16 | opcode];
        self.output.extend(header.iter().chain(args).flat_map(|word| word.to_ne_bytes()));
    }

    /// Fails if this client, which did nothing wrong, gets no answer.
    fn expect_answer(&mut self, what: &str) {
        let callback = self.next_id;
        self.next_id += 1;
        self.message(1, 0, &[callback]);
        self.interfaces.insert(callback, WlCallback::interface());
        let deadline = Instant::now() + PATIENCE;
        while self.stream.is_some() && !self.answered.contains(&callback) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.exchange();
            run_event_loop_for(Duration::from_millis(1));
        }
    }

    /// Queues a request, or returns `false` if something it needs is not there.
    fn request(&mut self, request: &Request, memory: &OwnedFd) -> bool {
        let Some(&object) = self.ids.get(&request.object) else { return false };
        let mut args = Vec::new();
        let mut files = Vec::new();
        let mut new = None;
        let bytes = |args: &mut Vec<u32>, bytes: &[u8]| {
            args.push(bytes.len() as u32);
            args.extend(bytes.chunks(4).map(|chunk| {
                let mut word = [0; 4];
                word[..chunk.len()].copy_from_slice(chunk);
                u32::from_ne_bytes(word)
            }));
        };
        for arg in &request.args {
            match arg {
                Arg::Int(value) | Arg::Fixed(value) => args.push(*value as u32),
                Arg::Uint(value) => args.push(*value),
                Arg::Text(None) | Arg::Object(0) => args.push(0),
                Arg::Text(Some(text)) => bytes(&mut args, format!("{text}\0").as_bytes()),
                Arg::Array(array) => bytes(&mut args, array),
                Arg::Object(object) => match self.ids.get(object) {
                    Some(id) => args.push(*id),
                    None => return false,
                },
                Arg::New(id) => {
                    let child = request.interface.0.requests[request.opcode].child_interface;
                    new = Some((*id, child.expect("what is made")));
                    args.push(self.next_id);
                }
                Arg::Bind(interface, version, id) => {
                    let global = self.globals.iter().find(|(_, name, _)| name == interface.0.name);
                    let Some((global, ..)) = global else { return false };
                    new = Some((*id, interface.0));
                    args.push(*global);
                    bytes(&mut args, format!("{}\0", interface.0.name).as_bytes());
                    args.extend([*version, self.next_id]);
                }
                Arg::Memory => files.push(memory.try_clone().unwrap()),
                Arg::Pipe => files.push(std::io::pipe().unwrap().1.into()),
                Arg::Serial => args.push(self.serial),
                Arg::Configure(surface) => match self.ids.get(surface).and_then(|id| self.configures.get(id)) {
                    Some(serial) => args.push(*serial),
                    None => return false,
                },
            }
        }
        if let Some((id, interface)) = new {
            self.ids.insert(id, self.next_id);
            self.interfaces.insert(self.next_id, interface);
            self.next_id += 1;
        }
        for _ in 0..request.times {
            self.message(object, request.opcode as u32, &args);
            self.files.extend(files.iter().map(|file| file.try_clone().unwrap()));
        }
        // The compositor gives the id of an offer that is destroyed to what it makes next, which
        // may be of another interface. That would read a request to the old offer as one of its
        // own, and wayland-backend waits for good if that lacks a file or some bytes.
        let offer = matches!(request.object, LAST_OFFER | LAST_PRIMARY_OFFER);
        if offer && request.interface.0.requests[request.opcode].is_destructor {
            self.ids.remove(&request.object);
        }
        true
    }

    /// Writes what there is room for, and reads what has come.
    fn exchange(&mut self) {
        let Some(stream) = &mut self.stream else { return };
        while !self.output.is_empty() {
            // The compositor takes 28 files at once. The rest goes with the next few bytes.
            let count = self.files.len().min(20);
            let length = if count < self.files.len() { 4 } else { self.output.len() };
            match send(stream, &self.output[..length], &self.files[..count]) {
                Ok(written) => {
                    self.output.drain(..written);
                    self.files.drain(..count);
                }
                Err(error) if error.kind() == WouldBlock => break,
                Err(_) => self.output.clear(),
            }
        }
        if self.ignoring {
            return;
        }
        // This closes the files that come with it, and ends with an error unless the connection did.
        let closed = stream.read_to_end(&mut self.input).map_or_else(|error| error.kind() != WouldBlock, |_| true);
        let words = self.input.as_chunks().0.iter().map(|word| u32::from_ne_bytes(*word));
        let words: Vec<u32> = words.collect();
        let mut rest = &words[..];
        while let [object, header, ..] = *rest {
            let size = (header >> 18) as usize;
            assert!(size >= 2, "an event without a header");
            if rest.len() < size {
                break;
            }
            self.event(object, (header & 0xffff) as usize, &rest[2..size]);
            rest = &rest[size..];
        }
        let handled = (words.len() - rest.len()) * 4;
        self.input.drain(..handled);
        if closed {
            self.stream = None;
        }
    }

    fn event(&mut self, object: u32, opcode: usize, args: &[u32]) {
        let Some(interface) = self.interfaces.get(&object).copied() else { return };
        let event = &interface.events[opcode];
        match (interface.name, event.name) {
            ("wl_display", "error") => {
                let interface = self.interfaces.get(&args[0]).map_or("an unknown object", |interface| interface.name);
                // Without the numbers most of them end with.
                let message: String = text(&args[2..]).chars().take_while(|c| !c.is_ascii_digit()).collect();
                let error = format!("{interface} {}: {message}", args[1]);
                REPORT.with_borrow_mut(|report| *report.errors.entry(error).or_default() += 1);
            }
            ("wl_registry", "global") => {
                self.globals.push((args[0], text(&args[1..]), *args.last().unwrap()));
            }
            ("wl_callback", "done") => {
                self.answered.insert(object);
            }
            ("xdg_wm_base", "ping") => self.message(object, 3, &args[..1]),
            ("xdg_surface", "configure") => {
                self.configures.insert(object, args[0]);
            }
            ("wl_pointer", "enter" | "button")
            | ("wl_keyboard", "enter" | "key" | "modifiers")
            | ("wl_data_device", "enter") => self.serial = args[0],
            ("wl_data_device" | "zwp_primary_selection_device_v1", "data_offer") => {
                let last = if interface.name == "wl_data_device" { LAST_OFFER } else { LAST_PRIMARY_OFFER };
                self.ids.insert(last, args[0]);
                self.interfaces.insert(args[0], event.child_interface.expect("an offer"));
            }
            _ => {}
        }
    }
}

/// The string an event has at the beginning of these words.
fn text(words: &[u32]) -> String {
    let bytes: Vec<u8> = words[1..].iter().flat_map(|word| word.to_ne_bytes()).collect();
    String::from_utf8_lossy(&bytes[..(words[0] as usize).saturating_sub(1)]).into_owned()
}

/// Sends the files with the first of the bytes.
fn send(stream: &UnixStream, bytes: &[u8], files: &[OwnedFd]) -> std::io::Result<usize> {
    let files: Vec<i32> = files.iter().map(|file| file.as_raw_fd()).collect();
    let size = std::mem::size_of_val(&files[..]) as u32;
    let mut control = [0u64; 16];
    // SAFETY: the message refers to buffers that live for the call, and the control data has room
    // for more than the 20 descriptors there are at the most.
    let sent = unsafe {
        let mut iov = libc::iovec { iov_base: bytes.as_ptr().cast_mut().cast(), iov_len: bytes.len() };
        let mut message: libc::msghdr = std::mem::zeroed();
        (message.msg_iov, message.msg_iovlen) = (&mut iov, 1);
        if !files.is_empty() {
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(size) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            ((*header).cmsg_level, (*header).cmsg_type) = (libc::SOL_SOCKET, libc::SCM_RIGHTS);
            (*header).cmsg_len = libc::CMSG_LEN(size) as _;
            libc::CMSG_DATA(header).copy_from_nonoverlapping(files.as_ptr().cast(), size as usize);
        }
        libc::sendmsg(stream.as_raw_fd(), &message, libc::MSG_NOSIGNAL)
    };
    usize::try_from(sent).map_err(|_| std::io::Error::last_os_error())
}

/// What happened, over all sequences.
#[derive(Default)]
struct Report {
    requests: usize,
    skipped: usize,
    /// How many clients were disconnected with each protocol error.
    errors: BTreeMap<String, usize>,
}

/// The compositor with the UI it is bound to, if any, and what the event handlers were told.
///
/// The handlers have weak references to it only: the compositor would keep itself alive.
struct Host {
    compositor: Compositor,
    ui: RefCell<Option<ui::DragIcon>>,
    /// Those of the fixture, whose handler is the first.
    toplevels: Rc<RefCell<Vec<Toplevel>>>,
    drag: Rc<RefCell<Drag>>,
}

impl Host {
    /// The toplevels the UI knows, by id and title, and whether they show something.
    fn toplevels(&self) -> Vec<(u32, String, bool)> {
        match &*self.ui.borrow() {
            Some(ui) => {
                let toplevels = ui.global::<ui::WaylandCompositor>().get_toplevels();
                toplevels.iter().map(|t| (t.id as u32, t.title.to_string(), t.views.row_count() > 0)).collect()
            }
            None => {
                let toplevels = self.toplevels.borrow();
                toplevels.iter().map(|t| (t.id, t.title.clone(), !t.views.is_empty())).collect()
            }
        }
    }

    /// Calls a function in `UI`.
    fn act(&self, index: usize, input: &Input) {
        let toplevels = self.toplevels();
        let nth = match input.which {
            NEWEST_BUT_ONE.. => toplevels.len().wrapping_sub(NEWEST - input.which + 1),
            which => which % (toplevels.len() + 1),
        };
        let id = toplevels.get(nth).map_or(u32::MAX, |toplevel| toplevel.0);
        UI[index].2(&self.compositor, id, input);
    }

    fn bind(&self, width: u32, height: u32) {
        let component = ui::DragIcon::new().expect("a component");
        component.window().set_size(PhysicalSize::new(width, height));
        self.compositor.bind(&component);
        drop(self.ui.replace(Some(component)));
    }

    /// See `Op::Handlers`.
    fn set_handlers(self: &Rc<Self>, mut acts: VecDeque<(usize, Input)>, mut bind: Option<(u32, u32)>) {
        let host = Rc::downgrade(self);
        self.compositor.set_event_handler(move |event| {
            let Some(host) = host.upgrade() else { return };
            host.note(event);
            if let Some((index, input)) = acts.pop_front() {
                host.act(index, &input);
                host.set_handlers(std::mem::take(&mut acts), bind.take());
            } else if let Some((width, height)) = bind.take() {
                host.bind(width, height);
            }
        });
    }

    fn note(&self, event: Event) {
        let mut toplevels = self.toplevels.borrow_mut();
        match event {
            Event::ToplevelChanged(toplevel) => match toplevels.iter_mut().find(|known| known.id == toplevel.id) {
                Some(known) => *known = toplevel,
                None => toplevels.push(toplevel),
            },
            Event::ToplevelRemoved(id) => toplevels.retain(|known| known.id != id),
            Event::DragChanged { active, icon } => {
                let mut drag = self.drag.borrow_mut();
                (drag.active, drag.icon) = (active, icon);
            }
            _ => {}
        }
    }
}

/// The compositor of one sequence, with its clients.
struct World {
    peers: Vec<Option<Peer>>,
    host: Rc<Host>,
    /// Whether there may be another handler than that of the fixture, and whether it may have
    /// been that of a UI.
    replaced: bool,
    was_bound: bool,
    memory: OwnedFd,
    fixture: Fixture,
}

impl World {
    fn new() -> Self {
        // SAFETY: the name ends with a NUL byte, and the new descriptor belongs to nobody else.
        #[allow(clippy::useless_conversion)] // `off_t` is wider than `i32` on 64-bit targets only.
        let memory = unsafe {
            let fd = libc::memfd_create(c"random".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0 && libc::ftruncate(fd, MEMORY.into()) == 0, "{}", std::io::Error::last_os_error());
            OwnedFd::from_raw_fd(fd)
        };
        let peers = (0..4).map(|_| None).collect();
        let fixture = Fixture::new();
        let host = Rc::new(Host {
            compositor: fixture.compositor.clone(),
            ui: RefCell::default(),
            toplevels: fixture.toplevels.clone(),
            drag: fixture.drag.clone(),
        });
        Self { peers, host, replaced: false, was_bound: false, memory, fixture }
    }

    fn turn(&mut self, duration: Duration) {
        self.peers.iter_mut().flatten().for_each(Peer::exchange);
        run_event_loop_for(duration);
        self.peers.iter_mut().flatten().for_each(Peer::exchange);
    }

    fn perform(&mut self, op: &Op) {
        match op {
            Op::Connect(client, input_method) => {
                self.peers[*client] = None;
                self.peers[*client] = Some(Peer::connect(&self.fixture.compositor, *input_method));
            }
            Op::Request(request) => self.request(request),
            Op::InTurn(one, other, times) => {
                for _ in 0..*times {
                    self.request(one);
                    self.request(other);
                }
            }
            Op::Garbage(client, words) => {
                if let Some(peer) = &mut self.peers[*client] {
                    peer.garbage = true;
                    peer.output.extend(words.iter().flat_map(|word| word.to_ne_bytes()));
                }
            }
            Op::Reads(client, reads) => self.peers[*client].iter_mut().for_each(|peer| peer.ignoring = !reads),
            Op::Disconnect(client) => {
                // What it said last arrives with the end of the connection.
                self.peers[*client].iter_mut().for_each(Peer::exchange);
                self.peers[*client] = None;
            }
            Op::AwaitConfigure(client, surface) => {
                let deadline = Instant::now() + Duration::from_millis(100);
                while Instant::now() < deadline {
                    self.turn(Duration::from_millis(1));
                    let Some(peer) = &self.peers[*client] else { break };
                    let known = peer.ids.get(surface).is_none_or(|id| peer.configures.contains_key(id));
                    if peer.stream.is_none() || peer.ignoring || known {
                        break;
                    }
                }
            }
            Op::Turn(milliseconds) => self.turn(Duration::from_millis(*milliseconds)),
            Op::Ui(index, input) => self.host.act(*index, input),
            Op::Bind(width, height) => {
                self.host.bind(*width, *height);
                self.was_bound = true;
            }
            Op::DropUi => drop(self.host.ui.take()),
            Op::Handlers(acts, bind) => {
                self.replaced = true;
                self.was_bound |= bind.is_some();
                // What it shows would not follow anymore.
                drop(self.host.ui.take());
                self.host.set_handlers(acts.clone(), *bind);
            }
        }
    }

    fn request(&mut self, request: &Request) {
        let sent = self.peers[request.client]
            .as_mut()
            .is_some_and(|peer| peer.stream.is_some() && peer.request(request, &self.memory));
        REPORT.with_borrow_mut(|report| {
            *(if sent { &mut report.requests } else { &mut report.skipped }) += request.times;
        });
    }

    fn wait(&mut self, what: &str, condition: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !condition(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.turn(Duration::from_millis(2));
        }
    }

    fn wait_for_the_end(&mut self, peer: &mut Peer) {
        let deadline = Instant::now() + PATIENCE;
        while peer.stream.is_some() {
            assert!(Instant::now() < deadline, "timed out waiting for the end of the client");
            peer.exchange();
            run_event_loop_for(Duration::from_millis(2));
        }
    }

    /// Whoever behaved gets an answer, and a new client everything a client can expect.
    fn check(&mut self) {
        // Nothing the handlers were still to do comes in between.
        if self.replaced {
            self.host.set_handlers(VecDeque::new(), None);
        }
        // The user lets go of everything, and there is a screen and memory again.
        let compositor = &self.fixture.compositor;
        compositor.pointer_button(BTN_LEFT, false);
        compositor.pointer_button(OTHER_BUTTON, false);
        compositor.release_keys();
        compositor.pointer_leave();
        compositor.set_shm_memory_limit(1 << 30);
        compositor.set_output_size(1280, 800);
        compositor.set_output_scale(1.0);
        if self.was_bound {
            self.host.bind(1280, 800);
        }
        for client in 0..self.peers.len() {
            let Some(mut peer) = self.peers[client].take() else { continue };
            if !peer.ignoring && !peer.garbage {
                peer.expect_answer("the answer to a client that is there already");
            }
            self.peers[client] = Some(peer);
        }

        let new = self.fixture.client();
        let (answer, answered) = channel();
        // Runs once the client got the answer to its first `wl_display.sync`.
        new.run(move |_, _| answer.send(()).unwrap());
        self.wait("the answer to the new client", |_| answered.try_recv().is_ok());
        new.run(|state, qh| state.show(qh, "new", 200, 100, BLUE));
        let shown =
            |world: &Self| world.host.toplevels().into_iter().find(|(_, title, shown)| title == "new" && *shown);
        self.wait("the window of the new client", |world| shown(world).is_some());
        let id = shown(self).expect("the window").0;
        self.wait("a frame callback", |_| new.log(|log| log.frames > 0));
        self.fixture.compositor.activate(id);
        self.wait("the keyboard", |_| new.log(|log| log.keyboard_focus));
        // A click elsewhere is what closes the menu of an input method, which keeps the pointer.
        self.fixture.compositor.pointer_motion(id, 10.0, 10.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.compositor.pointer_motion(id, 20.0, 20.0);
        self.wait("the pointer", |_| new.log(|log| !log.pointer.is_empty()));
    }
}

thread_local! {
    static REPORT: std::cell::RefCell<Report> = Default::default();
}

/// Prints a sequence that did not end well.
struct Record {
    seed: u64,
    ops: Vec<Op>,
    /// How many operations have begun.
    begun: AtomicUsize,
}

impl Record {
    fn print(&self, what: &str) {
        let begun = self.begun.load(Ordering::Relaxed);
        let mut text = format!("random_requests: seed {} {what}, after these operations:\n", self.seed);
        for (index, op) in self.ops.iter().take(begun).enumerate() {
            match op {
                Op::Request(request) => text += &format!("{index:4} {request:?}\n"),
                Op::Ui(function, input) => text += &format!("{index:4} {} {input:?}\n", UI[*function].0),
                op => text += &format!("{index:4} {op:?}\n"),
            }
        }
        if begun > self.ops.len() {
            text += "     and what is checked in the end\n";
        }
        eprint!("{text}");
    }
}

/// Plays a sequence. Returns how many operations had begun when it failed.
fn play(record: &Arc<Record>, loud: bool) -> Option<usize> {
    // Somebody has to notice if the thread of the event loop is stuck.
    let (done, is_done) = channel::<()>();
    let watched = record.clone();
    let watchdog = std::thread::spawn(move || {
        if is_done.recv_timeout(LONGEST) == Err(RecvTimeoutError::Timeout) {
            watched.print(&format!("is not done after {LONGEST:?}"));
            std::process::abort();
        }
    });
    let result = std::panic::catch_unwind(|| {
        let mut world = World::new();
        for op in &record.ops {
            record.begun.fetch_add(1, Ordering::Relaxed);
            world.perform(op);
        }
        record.begun.fetch_add(1, Ordering::Relaxed);
        world.check();
        // Clients can also be there still when the compositor goes.
        let peers = if record.seed.is_multiple_of(2) { std::mem::take(&mut world.peers) } else { Vec::new() };
        drop(world);
        drop(peers);
    });
    drop(done);
    watchdog.join().unwrap();
    if result.is_ok() {
        return None;
    }
    if loud {
        record.print("failed");
    }
    Some(record.begun.load(Ordering::Relaxed).min(record.ops.len()))
}

fn record(seed: u64, ops: Vec<Op>) -> Arc<Record> {
    Arc::new(Record { seed, ops, begun: AtomicUsize::new(0) })
}

/// Leaves out what the failure does not need: ever smaller pieces, as long as it still fails.
fn reduce(seed: u64, mut ops: Vec<Op>) {
    let mut piece = ops.len() / 2;
    while piece > 0 {
        let mut start = 0;
        while start < ops.len() {
            let mut fewer = ops.clone();
            fewer.drain(start..(start + piece).min(ops.len()));
            match play(&record(seed, fewer.clone()), false) {
                Some(begun) => {
                    fewer.truncate(begun);
                    ops = fewer;
                }
                None => start += piece,
            }
        }
        piece /= 2;
    }
    play(&record(seed, ops), true);
}

/// A request whose file does not come. wayland-backend waits for the file and holds back all that
/// the client sends after it, until that fills the 4096 bytes it reads into; libwayland-server
/// ends the client at once. Nobody else notices either way.
pub fn missing_file() {
    let mut world = World::new();
    let mut peer = Peer::connect(&world.fixture.compositor, false);
    let shm = peer.globals.iter().find(|(_, name, _)| name == "wl_shm").expect("wl_shm").0;
    let name = [u32::from_ne_bytes(*b"wl_s"), u32::from_ne_bytes(*b"hm\0\0")];
    let first = peer.next_id;
    peer.message(2, 0, &[shm, 7, name[0], name[1], 1, first]);
    // wl_shm.create_pool, without the file, and what would be answered after it.
    peer.message(first, 0, &[first + 1, 4096]);
    peer.message(1, 0, &[first + 2]);
    peer.interfaces.insert(first + 2, WlCallback::interface());
    peer.exchange();
    // Includes many round trips of another client.
    world.check();
    peer.exchange();
    assert!(!peer.answered.contains(&(first + 2)), "the client is answered");
    // More than those 4096 bytes.
    for id in first + 3..first + 500 {
        peer.message(1, 0, &[id]);
    }
    world.wait_for_the_end(&mut peer);
}

fn setting(name: &str) -> Option<u64> {
    let value = std::env::var(format!("RANDOM_REQUESTS_{name}")).ok()?;
    Some(value.parse().unwrap_or_else(|_| panic!("RANDOM_REQUESTS_{name} is to be a number, not {value:?}")))
}

pub fn random_requests() {
    let replay = setting("REPLAY");
    let first = replay.or(setting("SEED")).unwrap_or(*DEFAULT_SEEDS.start());
    let seconds = setting("SECONDS").filter(|_| replay.is_none());
    let began = Instant::now();
    let mut failed = Vec::new();
    let mut count = 0;
    loop {
        let more = match seconds {
            Some(seconds) => began.elapsed() < Duration::from_secs(seconds),
            None => count < if replay.is_some() { 1 } else { DEFAULT_SEEDS.count() as u64 },
        };
        if !more {
            break;
        }
        let seed = first + count;
        if seconds.is_some() && count.is_multiple_of(20) {
            eprintln!("random_requests: seed {seed}, {} failed", failed.len());
        }
        count += 1;
        let ops = write(seed);
        assert_eq!(format!("{ops:?}"), format!("{:?}", write(seed)), "a seed always gives the same operations");
        if let Some(begun) = play(&record(seed, ops.clone()), true) {
            failed.push(seed);
            if setting("REDUCE").is_some() {
                reduce(seed, ops[..begun].to_vec());
            }
        }
    }
    if replay.is_some() || seconds.is_some() {
        REPORT.with_borrow(|report| {
            let Report { requests, skipped, errors } = report;
            eprintln!("{count} sequences, {requests} requests, {skipped} skipped, in {:?}", began.elapsed());
            eprintln!("Clients disconnected with a protocol error: {errors:#?}");
        });
    }
    let some = &failed[..failed.len().min(20)];
    assert!(failed.is_empty(), "{} of {count} sequences failed, those of the seeds {some:?}", failed.len());
}
