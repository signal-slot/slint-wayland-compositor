//! Random pointer, touch, wheel and key input for `ShellSurfaceItem`, to find what it tells the
//! compositor wrongly.
//!
//! A sequence is a list of operations made from a seed alone, so that a seed always gives the same
//! list. The toplevels are made up and shown by `shell_surface_item.slint`, and a made-up compositor
//! answers the callbacks the way the real one does: a press activates and can close a menu, and the
//! last release ends a move, a resize or a drag. A model of where the windows are and of what Slint
//! does with an event (`World`) says what the item should have told, and the first rule that is
//! broken ends the sequence. There is no screen, compositor or client, and time is that of Slint's
//! testing backend, which only goes on when an operation says so.
//!
//! The rules (`World::broken` names them):
//!
//! - button: a client gets a press only when the button goes down, and one release for it, also when
//!   a second finger lands or Slint cancels the press. The item may tell the press that goes on after a
//!   second finger again, which the compositor ignores (`World::is_told_again()`).
//! - button stays down, key stays down: nothing is down once all is lifted and 700 ms went by, which
//!   is longer than a press is held back for a finger.
//! - pointer, wheel: they go to the toplevel under the pointer or to the one that was pressed, at the
//!   right place. The pointer goes elsewhere only for the release of a press that is given up.
//! - tap: after a tap the pointer stays for 500 ms, the time of a double click, and no longer. A second
//!   tap on the same item within that time comes without a leave (`World::leaving`).
//! - click: a press that is given up is not released on the window, nor on a menu while one is open.
//! - focus, key: keys go to the toplevel that was clicked or activated last, and to no other.
//! - position, resize, stacking: the item is where it should be and tells so, also while it is moved
//!   or resized.
//!
//! Not held against the item is what neither it nor Slint 1.19 can do better, or what is open:
//!
//! - Of two buttons that are down, the one released last stays down if that happens beside all
//!   items: Slint lets go of the item with the first release.
//! - When the toplevel of a press goes, the compositor ends the press by itself.
//! - When a toplevel goes that is resized, and one of two buttons went up over another one before, the
//!   wheel is not for that one until the pointer moves: the compositor took no notice of the pointer
//!   during the resize, and nothing tells it again (`World::untold`). For a move, only this model is
//!   like that.
//! - A mouse that moves or scrolls while a press is held back is ignored, as the item cannot tell it
//!   from the end of a gesture of two fingers. The mouse here waits until the press is given up.
//! - A modifier that is held while the keyboard moves on without a click is not told to the next
//!   client.
//!
//! Without settings a few seeds run, always the same. For a search, set (all are numbers):
//!
//! - `ITEM_RANDOM_SECONDS`: how long to run, one seed after the other.
//! - `ITEM_RANDOM_SEED`: the first seed.
//! - `ITEM_RANDOM_REPLAY`: run only this seed, and print its operations and what the item told.
//!
//! ```sh
//! ITEM_RANDOM_SECONDS=600 ITEM_RANDOM_SEED=1000 cargo test -p minimal --test random_input
//! ITEM_RANDOM_REPLAY=1234 cargo test -p minimal --test random_input
//! ```
//!
//! A failure prints the seed, the rule and a shorter list of operations that still breaks it. A seed
//! means the same only as long as this file stays the same.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::time::{Duration, Instant};

use i_slint_backend_testing::mock_elapsed_time;
use i_slint_core::input::TouchPhase;
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use i_slint_core::window::WindowInner;
use slint::platform::{Key as KeyName, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, ModelRc, SharedString, VecModel};
use slint_wayland_compositor::ui::{WaylandToplevel, WaylandView};

// Written by the build script, apart from the UI of the example.
include!(concat!(env!("OUT_DIR"), "/shell_surface_item.rs"));

/// The seeds that run without settings.
const DEFAULT_SEEDS: std::ops::Range<u64> = 0..450;
/// Seeds that run after those, for a case none of them reaches: one of two buttons goes up while a
/// window is moved, which follows the pointer once more and gets away from under it, so that its item
/// lets go of the other button (`left` at `Event::Release` in `Fixture::follow()`). Without that in the
/// model both break the rule "pointer". When the operations of a seed change, look for others that do.
const MOVE_ENDS_EARLY_SEEDS: [u64; 2] = [1919, 3887];
/// Seeds that run after those, too: a window that is off the screen keeps the keyboard, as the
/// `FocusScope` of its item reaches out of every clip while it has the focus. Without that 480 breaks
/// the rule "key" and 670 the rule "focus", and none of the seeds above fails. When the operations of
/// a seed change, look for others that do.
const OFF_SCREEN_SEEDS: [u64; 2] = [480, 670];
/// The operations of a sequence.
const STEPS: usize = 300;
/// How many failures of a search are made shorter, which takes longer than finding them.
const SHORTENED: usize = 10;
/// The window of the UI.
const SCREEN: (f32, f32) = (1000.0, 600.0);
/// What `TestWindow` shows above the items when `panel` is set.
const PANEL: Rect = Rect { x: 100.0, y: 50.0, width: 100.0, height: 100.0 };

const BUTTONS: [(PointerEventButton, i32); 5] = [
    (PointerEventButton::Left, LEFT),
    (PointerEventButton::Right, 273),
    (PointerEventButton::Middle, 274),
    (PointerEventButton::Back, 275),
    (PointerEventButton::Forward, 276),
];
const LEFT: i32 = 272;

/// The keys that are pressed: some that are no modifier, then the modifiers in pairs that count as
/// the same. Slint has one name for both Alt keys.
const PLAIN_KEYS: usize = 4;
fn keys() -> [SharedString; 12] {
    [
        "a".into(),
        "b".into(),
        KeyName::Tab.into(),
        KeyName::Escape.into(),
        KeyName::Control.into(),
        KeyName::ControlR.into(),
        KeyName::Shift.into(),
        KeyName::ShiftR.into(),
        KeyName::Alt.into(),
        KeyName::Alt.into(),
        KeyName::Meta.into(),
        KeyName::MetaR.into(),
    ]
}

/// xorshift64*
struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        // Neighbouring seeds are to have nothing in common, and zero would stay zero.
        Self(seed.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as usize) % end
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    /// A whole number of pixels.
    fn between(&mut self, from: i32, to: i32) -> f32 {
        (from + self.below((to - from + 1) as usize) as i32) as f32
    }

    /// In the middle of a pixel, so never on the edge of a window, and mostly on one.
    fn position(&mut self) -> (f32, f32) {
        if self.chance(90) {
            (self.between(60, 939) + 0.5, self.between(20, 419) + 0.5)
        } else {
            (self.between(0, 999) + 0.5, self.between(0, 599) + 0.5)
        }
    }
}

/// How a sequence is set up.
#[derive(Clone, Copy, Debug)]
struct Setup {
    focus_on_create: bool,
    move_enabled: bool,
}

/// One thing that happens. Toplevels are named by a number that is taken modulo how many there are.
/// What makes no sense at the time, like lifting a button that is not down, is skipped.
#[derive(Clone, Debug)]
enum Op {
    /// The mouse.
    Move(f32, f32),
    Press(usize),
    Release(usize),
    Wheel(f32),
    /// The mouse leaves the window of the UI.
    Exit,
    /// A finger, by its number.
    Touch(i32, f32, f32),
    Slide(i32, f32, f32),
    Lift(i32),
    CancelTouch(i32),
    KeyDown(usize),
    KeyUp(usize),
    KeyRepeat(usize),
    /// Time goes by, in milliseconds.
    Elapse(u64),
    /// All is lifted, and 700 ms go by.
    Rest,
    /// A new toplevel, with its size.
    Open {
        width: f32,
        height: f32,
        input_method: bool,
    },
    Close(usize),
    /// Something else than the item activates a toplevel.
    Activate(usize),
    /// The answer to the next press on a toplevel is to activate another one, like its dialog.
    GiveBack(usize),
    /// Something of the UI takes the keyboard, or its window is not the active one for a moment.
    FocusElsewhere,
    WindowInactive,
    /// A menu opens, with its place in the window and its size, and closes. `closes` is that any
    /// press closes it.
    Menu {
        toplevel: usize,
        rect: Rect,
        closes: bool,
    },
    CloseMenu(usize),
    /// What the client of the toplevel that was pressed asks for.
    AskMove,
    AskResize(i32),
    AskDrag,
    /// A client draws in the size it was asked for last, or in one of its own.
    Draw,
    DrawAnother(usize, f32, f32),
    /// The end of a resize was answered.
    ResizeSettled,
    Desk(f32),
    Panel(bool),
    Stacking(i32),
}

/// The operations of a seed.
fn write(seed: u64) -> (Setup, Vec<Op>) {
    let mut random = Random::new(seed);
    let setup = Setup { focus_on_create: random.chance(50), move_enabled: !random.chance(25) };
    let open = |random: &mut Random| Op::Open {
        width: random.between(100, 420),
        height: random.between(80, 350),
        input_method: random.chance(12),
    };
    let mut ops = vec![open(&mut random), open(&mut random)];
    // Mouse and fingers take turns, or hardly anything would come of either.
    let mut fingers = random.chance(50);
    while ops.len() < STEPS {
        let r = &mut random;
        if r.chance(3) {
            fingers = !fingers;
        }
        let (x, y) = r.position();
        let which = r.below(4);
        let op = match r.below(100) {
            0..50 if fingers => {
                let finger = r.below(3) as i32;
                match r.below(100) {
                    0..34 => Op::Touch(finger, x, y),
                    34..60 => Op::Slide(finger, x, y),
                    60..94 => Op::Lift(finger),
                    _ => Op::CancelTouch(finger),
                }
            }
            0..50 => {
                let button = if r.chance(60) { 0 } else { r.below(BUTTONS.len()) };
                match r.below(100) {
                    0..36 => Op::Move(x, y),
                    36..61 => Op::Press(button),
                    61..86 => Op::Release(button),
                    86..97 => Op::Wheel(if r.chance(50) { 60.0 } else { -60.0 }),
                    _ => Op::Exit,
                }
            }
            50..57 => Op::KeyDown(r.below(keys().len())),
            57..65 => Op::KeyUp(r.below(keys().len())),
            65 => Op::KeyRepeat(r.below(PLAIN_KEYS)),
            66..69 => Op::Elapse(1 + r.below(700) as u64),
            69..72 => Op::Rest,
            72..75 => open(r),
            75..77 => Op::Close(which),
            77..80 => Op::Activate(which),
            80 => Op::GiveBack(which),
            81 => Op::FocusElsewhere,
            82 => Op::WindowInactive,
            83..86 => {
                let rect = Rect {
                    x: r.between(-60, 200),
                    y: r.between(-60, 200),
                    width: r.between(30, 250),
                    height: r.between(30, 200),
                };
                Op::Menu { toplevel: which, rect, closes: r.chance(60) }
            }
            86 => Op::CloseMenu(which),
            87..89 => Op::AskMove,
            89..92 => Op::AskResize([1, 2, 4, 8, 5, 6, 9, 10][r.below(8)]),
            92 => Op::AskDrag,
            93..95 => Op::Draw,
            95 => Op::DrawAnother(which, r.between(100, 420), r.between(80, 350)),
            96 => Op::ResizeSettled,
            97 => Op::Desk(r.between(-3, 3) * 50.0),
            98 => Op::Panel(r.chance(40)),
            _ => Op::Stacking(r.below(5) as i32 - 1),
        };
        ops.push(op);
    }
    ops.push(Op::Rest);
    (setup, ops)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Rect {
    fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }

    fn union(&self, other: &Rect) -> Rect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect {
            x,
            y,
            width: (self.x + self.width).max(other.x + other.width) - x,
            height: (self.y + self.height).max(other.y + other.height) - y,
        }
    }

    fn moved(&self, (x, y): (f32, f32)) -> Rect {
        Rect { x: self.x + x, y: self.y + y, ..*self }
    }
}

fn is_near(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
}

/// What the item told.
#[derive(Clone, Debug, PartialEq)]
enum Call {
    Activate(i32),
    Pressed(i32),
    PointerMoved(i32, f32, f32),
    PointerLeft,
    PointerButton(i32, bool),
    PointerScrolled(f32, f32),
    Key(String, bool),
    KeysReleased,
    ItemMoved(i32, f32, f32),
    ItemStacked(i32, i32),
    ResizeDragged(i32, f32, f32),
}

/// A rule that was broken, and how.
#[derive(Clone, Debug)]
struct Broken {
    rule: &'static str,
    what: String,
}

/// A toplevel, and where its item should be.
#[derive(Clone, Debug)]
struct Window {
    id: i32,
    width: f32,
    height: f32,
    input_method: bool,
    menu: Option<Rect>,
    menu_closes: bool,
    moving: bool,
    resizing: bool,
    edges: i32,
    /// The size at the beginning of a resize, and the one the client was asked for.
    resized_from: (f32, f32),
    asked: Option<(f32, f32)>,
    /// Where the item has moved itself to within the desk. Until then the UI says where it is.
    own_place: Option<(f32, f32)>,
    /// Where the last press was, in the item and in the window of the UI.
    pressed_at: ((f32, f32), (f32, f32)),
}

impl Window {
    /// The area that takes the pointer, relative to the item.
    fn input(&self) -> Rect {
        let window = Rect { x: 0.0, y: 0.0, width: self.width, height: self.height };
        self.menu.map_or(window, |menu| window.union(&menu))
    }

    fn toplevel(&self, active: bool) -> WaylandToplevel {
        let view = |rect: Rect, popup| WaylandView {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            popup,
            ..Default::default()
        };
        let mut views = vec![view(Rect { x: 0.0, y: 0.0, width: self.width, height: self.height }, false)];
        views.extend(self.menu.map(|menu| view(menu, true)));
        let input = self.input();
        WaylandToplevel {
            id: self.id,
            width: self.width,
            height: self.height,
            input_x: input.x,
            input_y: input.y,
            input_width: input.width,
            input_height: input.height,
            input_method: self.input_method,
            activated: active,
            moving: self.moving,
            resizing: self.resizing,
            resize_edges: self.edges,
            views: ModelRc::new(VecModel::from(views)),
            ..Default::default()
        }
    }
}

/// What gets an event in Slint.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Item(i32),
    Panel,
    Nothing,
}

/// An event as Slint handles it, which is what a touch becomes first.
#[derive(Clone, Copy, Debug)]
enum Event {
    /// With the number of the finger, if it is one.
    Press {
        at: (f32, f32),
        button: i32,
        finger: Option<i32>,
    },
    Release {
        at: (f32, f32),
        button: i32,
    },
    Move {
        at: (f32, f32),
    },
    Wheel {
        at: (f32, f32),
        delta: f32,
    },
    /// A gesture of two fingers. No item takes it.
    Gesture,
    Exit,
}

/// How Slint makes events of a mouse out of touches (`TouchState` in its `input.rs`).
#[derive(Default)]
struct Touches {
    /// In the order Slint has them, which swaps the last one into the place of one that goes.
    down: Vec<(i32, (f32, f32))>,
    primary: Option<i32>,
    /// The two fingers that could make a gesture, with their distance and their angle at first.
    pair: Option<(i32, i32, f32, f32)>,
    pinching: bool,
}

impl Touches {
    fn at(&self, finger: i32) -> Option<(f32, f32)> {
        self.down.iter().find(|(id, _)| *id == finger).map(|(_, at)| *at)
    }

    fn geometry(&self, a: i32, b: i32) -> (f32, f32) {
        let (a, b) = (self.at(a).unwrap(), self.at(b).unwrap());
        let (x, y) = (b.0 - a.0, b.1 - a.1);
        (x.hypot(y), y.atan2(x).to_degrees())
    }

    fn start(&mut self, finger: i32, at: (f32, f32)) -> Vec<Event> {
        self.down.push((finger, at));
        match self.down.len() {
            1 => {
                self.primary = Some(finger);
                vec![Event::Press { at, button: LEFT, finger: Some(finger) }]
            }
            2 => {
                let (a, b) = (self.down[0].0, self.down[1].0);
                let (distance, angle) = self.geometry(a, b);
                self.pair = Some((a, b, distance, angle));
                self.pinching = false;
                let at = self.primary.and_then(|primary| self.at(primary)).unwrap_or(at);
                vec![Event::Release { at, button: LEFT }]
            }
            _ => vec![],
        }
    }

    fn slide(&mut self, finger: i32, at: (f32, f32)) -> Vec<Event> {
        self.down.iter_mut().find(|(id, _)| *id == finger).unwrap().1 = at;
        match self.pair {
            None if self.primary == Some(finger) => vec![Event::Move { at }],
            Some((a, b, distance, angle)) if finger == a || finger == b => {
                let now = self.geometry(a, b);
                let turned = (now.1 - angle + 540.0).rem_euclid(360.0) - 180.0;
                if self.pinching || (now.0 - distance).abs() > 8.0 || turned.abs() > 5.0 {
                    self.pinching = true;
                    vec![Event::Gesture]
                } else {
                    vec![]
                }
            }
            _ => vec![],
        }
    }

    fn end(&mut self, finger: i32, cancelled: bool) -> Vec<Event> {
        let index = self.down.iter().position(|(id, _)| *id == finger).unwrap();
        let (_, at) = self.down.swap_remove(index);
        match self.pair {
            None if self.primary == Some(finger) => {
                self.primary = None;
                vec![Event::Release { at, button: LEFT }, Event::Exit]
            }
            Some((a, b, ..)) if finger == a || finger == b => {
                self.pair = None;
                let mut events = if self.pinching { vec![Event::Gesture] } else { vec![] };
                let left = self.down.first().copied().filter(|_| !cancelled);
                self.primary = left.map(|(id, _)| id);
                events.push(left.map_or(Event::Exit, |(id, at)| Event::Press { at, button: LEFT, finger: Some(id) }));
                events
            }
            _ => vec![],
        }
    }
}

/// The made-up compositor, and the model of what the item should do.
struct World {
    setup: Setup,
    model: Rc<VecModel<WaylandToplevel>>,
    ui: slint::Weak<TestWindow>,
    windows: Vec<Window>,
    next_id: i32,
    desk: f32,
    panel: bool,
    stacking: i32,

    /// The toplevel that is active, those that were before, and whether an item should have the
    /// keyboard: that of `keyboard`. `keyboard_of` is the item that took it last.
    active: i32,
    activated_before: Vec<i32>,
    keyboard: Option<i32>,
    keyboard_of: i32,
    give_back: Option<usize>,

    /// What the item told, last of each kind.
    pointer: Option<(i32, f32, f32)>,
    /// The toplevel the pointer was reported to in vain, while another one was moved or resized.
    untold: Option<i32>,
    /// The buttons that are down for the compositor, and those it released by itself, for which a
    /// release may still come.
    buttons: Vec<i32>,
    released_already: HashSet<i32>,
    pressed: Option<i32>,
    drag: bool,
    /// Something was dragged since the left button went down. If that was given up, the compositor
    /// takes a press that is told again for a new one.
    dragged: bool,
    keys: HashSet<String>,
    places: HashMap<i32, (f32, f32)>,
    stackings: HashMap<i32, (i32, i32)>,

    /// The event that is being handled, and what has the pointer in Slint: what it sends events to
    /// until a release, and what it reported the pointer to last.
    event: Option<Event>,
    /// Where the last press or motion was in the window of the UI.
    last_at: (f32, f32),
    grab: Option<Target>,
    /// Slint has cancelled the press, but the next event goes to that item still.
    grab_cancelled: bool,
    hovered: Target,
    /// A second finger was there, so a press can still be held back.
    holds_back: bool,
    /// The finger with the press the client knows of, whether it was lifted since, and where it was
    /// when a second one landed.
    pressed_finger: Option<i32>,
    finger_lifted: bool,
    held_at: Option<(f32, f32)>,
    /// The item that is to tell when the left button goes up.
    left_in: i32,
    /// The events are those of a finger.
    is_finger: bool,
    /// A finger was lifted from a toplevel that has the pointer still: in how many milliseconds that
    /// has to leave.
    leaving: Option<u64>,
    /// The pointer was told to be where it is not, which only a release can be the reason for.
    pointed_away: bool,

    calls: Vec<Call>,
    broken: Option<Broken>,
}

impl World {
    fn broken(&mut self, rule: &'static str, what: String) {
        self.broken.get_or_insert(Broken { rule, what });
    }

    fn window(&self, id: i32) -> Option<&Window> {
        self.windows.iter().find(|window| window.id == id)
    }

    fn window_mut(&mut self, id: i32) -> Option<&mut Window> {
        self.windows.iter_mut().find(|window| window.id == id)
    }

    /// Where the item of a toplevel is in the window of the UI.
    fn place(&self, id: i32) -> Option<(f32, f32)> {
        let row = self.windows.iter().position(|window| window.id == id)?;
        let (x, y) = self.windows[row].own_place.unwrap_or((100.0 + 300.0 * row as f32, 50.0));
        Some((x + self.desk, y))
    }

    fn within(&self, id: i32, at: (f32, f32)) -> (f32, f32) {
        let place = self.place(id).unwrap();
        (at.0 - place.0, at.1 - place.1)
    }

    /// The item that takes the pointer there. Later toplevels are above.
    fn item_at(&self, at: (f32, f32)) -> Target {
        let mut from_top = self.windows.iter().rev();
        let found = from_top.find(|window| window.input().moved(self.place(window.id).unwrap()).contains(at));
        found.map_or(Target::Nothing, |window| Target::Item(window.id))
    }

    fn target_at(&self, at: (f32, f32)) -> Target {
        if self.panel && PANEL.contains(at) {
            Target::Panel
        } else {
            self.item_at(at)
        }
    }

    /// Tells the UI about all toplevels, without replacing an item.
    fn show(&self) {
        for (row, window) in self.windows.iter().enumerate() {
            self.model.set_row_data(row, window.toplevel(window.id == self.active));
        }
    }

    /// Makes a toplevel the active one, or none with zero, as the compositor does.
    fn activate(&mut self, id: i32) {
        if self.window(id).is_some_and(|window| window.input_method) {
            return;
        }
        if id != self.active || (id != 0 && id != self.keyboard_of) {
            self.keyboard = (id != 0).then_some(id);
            if id != 0 {
                self.keyboard_of = id;
            }
        }
        if id != self.active {
            self.active = id;
            self.activated_before.retain(|before| *before != id);
            if id != 0 {
                self.activated_before.push(id);
            }
            // The compositor releases the keys for the client that loses them.
            self.keys.clear();
        }
        self.show();
    }

    fn set_drag(&mut self, drag: bool) {
        self.drag = drag;
        self.dragged |= drag;
        self.ui.unwrap().global::<WaylandCompositor>().set_drag_active(drag);
    }

    /// No button is down anymore.
    fn end_press(&mut self) {
        self.pressed = None;
        for window in &mut self.windows {
            (window.moving, window.resizing) = (false, false);
        }
        self.show();
        self.set_drag(false);
    }

    /// The left button is told to be down although it is, for the finger that has pressed it: once a
    /// second one was there, the item cannot tell that finger from another tap.
    fn is_told_again(&self, call: &Call) -> bool {
        let same = |event| match event {
            Event::Press { finger, .. } => finger.is_some() && finger == self.pressed_finger,
            _ => false,
        };
        *call == Call::PointerButton(LEFT, true)
            && self.buttons.contains(&LEFT)
            && self.holds_back
            && !self.dragged
            && !self.pointed_away
            && self.event.is_some_and(same)
    }

    /// The item tells something.
    fn call(&mut self, call: Call) {
        if self.is_told_again(&call) {
            return;
        }
        self.calls.push(call.clone());
        if self.pointed_away && !matches!(call, Call::PointerButton(_, false)) {
            self.broken("pointer", format!("{call:?} after the pointer was sent away, and no release"));
        }
        self.pointed_away = false;
        match call {
            Call::Activate(id) => {
                if self.window(id).is_none() {
                    self.broken("focus", format!("{id} is activated and does not exist"));
                } else if !self.window(id).unwrap().input_method {
                    // The item takes the keyboard whether or not the toplevel was active.
                    self.activate(id);
                    (self.keyboard, self.keyboard_of) = (Some(id), id);
                }
            }
            Call::Pressed(id) => {
                if let Some(other) = self.give_back.take() {
                    let others: Vec<i32> = self.windows.iter().map(|window| window.id).filter(|o| *o != id).collect();
                    if !others.is_empty() {
                        self.activate(others[other % others.len()]);
                    }
                }
            }
            Call::PointerMoved(id, x, y) => {
                self.leaving = None;
                self.pointer_moved(id, x, y);
            }
            Call::PointerLeft => (self.pointer, self.leaving) = (None, None),
            Call::PointerButton(button, true) => self.button_pressed(button),
            Call::PointerButton(button, false) => self.button_released(button),
            Call::PointerScrolled(..) => match self.event {
                // The compositor does nothing with the wheel while a window is moved or resized.
                Some(Event::Wheel { .. }) if self.in_hand() => (),
                Some(Event::Wheel { at, .. }) => {
                    let on = self.pointer.map(|(id, ..)| Target::Item(id));
                    let expected = self.grab.unwrap_or_else(|| self.item_at(at));
                    let untold = on.is_none() && self.untold.map(Target::Item) == Some(expected);
                    if !self.grab_cancelled && !untold && on != Some(expected) {
                        self.broken("wheel", format!("scrolled with the pointer on {on:?}"));
                    }
                }
                event => self.broken("wheel", format!("scrolled by {event:?}")),
            },
            Call::Key(key, true) => {
                self.keys.insert(key);
            }
            Call::Key(key, false) => {
                self.keys.remove(&key);
            }
            Call::KeysReleased => self.keys.clear(),
            Call::ItemMoved(id, x, y) => {
                self.places.insert(id, (x, y));
            }
            Call::ItemStacked(id, z) => {
                self.stackings.entry(id).or_insert((i32::MIN, i32::MIN)).1 = z;
            }
            Call::ResizeDragged(id, x, y) => self.resize_dragged(id, x, y),
        }
    }

    fn in_hand(&self) -> bool {
        self.windows.iter().any(|window| window.moving || window.resizing)
    }

    fn pointer_moved(&mut self, id: i32, x: f32, y: f32) {
        // The compositor takes no notice while a window is moved or resized.
        if !self.in_hand() {
            (self.pointer, self.untold) = (Some((id, x, y)), None);
        } else if !self.window(id).is_some_and(|window| window.moving || window.resizing) {
            self.untold = Some(id);
        }
        let at = match self.event {
            Some(
                Event::Press { at, .. } | Event::Release { at, .. } | Event::Move { at } | Event::Wheel { at, .. },
            ) => Some(at),
            _ => None,
        };
        if self.window(id).is_some() && at.is_some_and(|at| is_near(self.within(id, at), (x, y))) {
            return;
        }
        // Away from the place of a press that is given up.
        self.pointed_away = true;
        // Slint cancels one of any button with these, the latter if it closes the menu it is on.
        // The item does not know which ones the compositor has released by itself.
        let may_be_down = !self.buttons.is_empty() || !self.released_already.is_empty();
        let cancelled = matches!(self.event, Some(Event::Exit | Event::Press { .. })) && may_be_down;
        if !cancelled && !self.buttons.contains(&LEFT) && !self.released_already.contains(&LEFT) {
            self.broken("pointer", format!("on {id} at {x}, {y} by {:?}, with no press to give up", self.event));
        }
        if let Some(window) = self.window(id) {
            let on_window = Rect { x: 0.0, y: 0.0, width: window.width, height: window.height }.contains((x, y));
            if window.menu.map_or(on_window, |menu| menu.contains((x, y))) {
                self.broken("click", format!("a press that is given up clicks {id} at {x}, {y}"));
            }
        }
    }

    fn button_pressed(&mut self, button: i32) {
        self.released_already.remove(&button);
        if self.buttons.contains(&button) {
            self.broken("button", format!("{button} pressed twice"));
        }
        if !matches!(self.event, Some(Event::Press { button: b, .. }) if b == button) {
            self.broken("button", format!("{button} pressed by {:?}", self.event));
        }
        if self.buttons.is_empty() {
            self.pressed = self.pointer.map(|(id, ..)| id);
        }
        self.buttons.push(button);
        self.dragged &= button != LEFT;
        // A menu closes with a press, before the item knows that it was told.
        let mut closed = false;
        for window in &mut self.windows {
            if window.menu_closes && window.menu.take().is_some() {
                window.menu_closes = false;
                closed = true;
            }
        }
        if closed {
            self.show();
        }
    }

    fn button_released(&mut self, button: i32) {
        if !self.buttons.contains(&button) {
            if !self.released_already.remove(&button) {
                self.broken("button", format!("{button} released, but it is not down"));
            }
            return;
        }
        // Slint cancels a press with this, and an item gives one up after a while: nothing is lifted.
        if self.drag && self.pointer.is_some() && matches!(self.event, Some(Event::Exit) | None) {
            self.broken("button", format!("a drag that is given up drops on {:?}", self.pointer));
        }
        self.buttons.retain(|down| *down != button);
        if self.buttons.is_empty() {
            // From here on the item can tell where the pointer is, and has to.
            self.untold = None;
            self.end_press();
        }
    }

    fn resize_dragged(&mut self, id: i32, x: f32, y: f32) {
        let at = match self.event {
            Some(Event::Move { at } | Event::Release { at, .. } | Event::Wheel { at, .. }) => at,
            event => return self.broken("resize", format!("{id} is resized by {event:?}")),
        };
        let Some(window) = self.window_mut(id).filter(|window| window.resizing) else {
            return self.broken("resize", format!("{id} is resized, which nobody asked for"));
        };
        let (_, from) = window.pressed_at;
        let edges = window.edges;
        let length = |size: f32, distance: f32, start: i32, end: i32| {
            let grows = if edges & start != 0 {
                -distance
            } else if edges & end != 0 {
                distance
            } else {
                0.0
            };
            (size + grows).clamp(60.0, 500.0)
        };
        window.asked =
            Some((length(window.resized_from.0, x, 4, 8).round(), length(window.resized_from.1, y, 1, 2).round()));
        if !is_near((at.0 - from.0, at.1 - from.1), (x, y)) {
            self.broken("resize", format!("{id} by {x}, {y}, pressed at {from:?} and now at {at:?}"));
        }
    }

    /// The pointer moves on the item of a toplevel, which follows it while it is moved.
    fn motion(&mut self, id: i32, at: (f32, f32)) {
        let ((x, y), within) = (self.place(id).unwrap(), self.within(id, at));
        let (desk, follows) = (self.desk, self.setup.move_enabled);
        let window = self.window_mut(id).unwrap();
        if window.moving && follows {
            let (from, _) = window.pressed_at;
            window.own_place = Some((x - desk + within.0 - from.0, y + within.1 - from.1));
        }
    }

    /// A toplevel that was being moved follows the pointer once more. Whether that takes it from under
    /// the pointer, as when it became smaller: its item then lets go of the buttons, which ends the move.
    fn moves_away(&mut self, id: i32, at: (f32, f32)) -> bool {
        // The model has ended the move if the item has let go already.
        let moving = std::mem::replace(&mut self.window_mut(id).unwrap().moving, true);
        self.motion(id, at);
        self.window_mut(id).unwrap().moving = moving;
        self.target_at(at) != Target::Item(id)
    }

    /// Slint looks for what is under the pointer, which no item has taken.
    fn look_anew(&mut self, at: (f32, f32), last: bool) {
        self.hovered = self.target_at(at);
        if let Target::Item(id) = self.hovered {
            self.motion(id, at);
            if last {
                self.expect_pointer(id, at);
            }
        } else if last {
            self.expect_no_pointer();
        }
    }

    /// The size of a toplevel changes. One that is resized by its left or top edge moves with that.
    fn draw(&mut self, id: i32, (width, height): (f32, f32)) {
        let ((x, y), desk, follows) = (self.place(id).unwrap(), self.desk, self.setup.move_enabled);
        let window = self.window_mut(id).unwrap();
        let by_x = if window.edges & 4 != 0 { window.width - width } else { 0.0 };
        let by_y = if window.edges & 1 != 0 { window.height - height } else { 0.0 };
        if follows && (by_x, by_y) != (0.0, 0.0) {
            window.own_place = Some((x - desk + by_x, y + by_y));
        }
        (window.width, window.height) = (width, height);
        self.show();
    }
}

/// How things were before an event of the pointer.
struct Before {
    /// What Slint gives each of the events to.
    targets: Vec<Target>,
    hovered: Target,
    keyboard: Option<i32>,
    buttons: Vec<i32>,
    pressed: Option<i32>,
    pointer: Option<(i32, f32, f32)>,
    /// A window was moved or resized, which a second finger ends.
    in_hand: bool,
    /// The one that was moved.
    moving: Option<i32>,
}

/// A window on the testing backend, and the hands of the user.
struct Fixture {
    ui: TestWindow,
    world: Rc<RefCell<World>>,
    touches: Touches,
    mouse: (f32, f32),
    buttons: Vec<usize>,
    keys: Vec<usize>,
}

impl Fixture {
    fn new(setup: Setup) -> Self {
        let ui = TestWindow::new().unwrap();
        let model = Rc::new(VecModel::default());
        let world = Rc::new(RefCell::new(World {
            setup,
            model: model.clone(),
            ui: ui.as_weak(),
            windows: vec![],
            next_id: 1,
            desk: 0.0,
            panel: false,
            stacking: -1,
            active: 0,
            activated_before: vec![],
            keyboard: None,
            keyboard_of: 0,
            give_back: None,
            pointer: None,
            untold: None,
            buttons: vec![],
            released_already: HashSet::new(),
            pressed: None,
            drag: false,
            dragged: false,
            keys: HashSet::new(),
            places: HashMap::new(),
            stackings: HashMap::new(),
            event: None,
            last_at: Default::default(),
            grab: None,
            grab_cancelled: false,
            hovered: Target::Nothing,
            holds_back: false,
            leaving: None,
            pressed_finger: None,
            finger_lifted: false,
            held_at: None,
            left_in: 0,
            is_finger: false,
            pointed_away: false,
            calls: vec![],
            broken: None,
        }));

        let tell = || {
            let world = world.clone();
            move |call| world.borrow_mut().call(call)
        };
        let global = ui.global::<WaylandCompositor>();
        let call = tell();
        global.on_activate(move |id| call(Call::Activate(id)));
        let call = tell();
        global.on_pointer_moved(move |id, x, y| call(Call::PointerMoved(id, x, y)));
        let call = tell();
        global.on_pointer_left(move || call(Call::PointerLeft));
        let call = tell();
        global.on_pointer_button(move |button, pressed| call(Call::PointerButton(button, pressed)));
        let call = tell();
        global.on_pointer_scrolled(move |x, y| call(Call::PointerScrolled(x, y)));
        let call = tell();
        global.on_key(move |text, pressed| call(Call::Key(text.into(), pressed)));
        let call = tell();
        global.on_keys_released(move || call(Call::KeysReleased));
        let call = tell();
        global.on_item_moved(move |id, x, y| call(Call::ItemMoved(id, x, y)));
        let call = tell();
        global.on_item_stacked(move |id, z| call(Call::ItemStacked(id, z)));
        let call = tell();
        global.on_resize_dragged(move |id, x, y| call(Call::ResizeDragged(id, x, y)));
        let call = tell();
        ui.on_pressed(move |id| call(Call::Pressed(id)));

        ui.set_focus_on_create(setup.focus_on_create);
        ui.set_move_enabled(setup.move_enabled);
        global.set_toplevels(ModelRc::from(model));
        ui.show().unwrap();
        // Slint has one state of the modifiers for all windows, which this resets.
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(false));
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        let fixture = Self { ui, world, touches: Touches::default(), mouse: (0.5, 0.5), buttons: vec![], keys: vec![] };
        fixture.settle();
        fixture
    }

    /// Has Slint create items and run `changed` callbacks, without time going by.
    fn settle(&self) {
        for _ in 0..3 {
            mock_elapsed_time(Duration::ZERO);
        }
    }

    /// The toplevel an operation names.
    fn nth(&self, number: usize) -> Option<i32> {
        let world = self.world.borrow();
        (!world.windows.is_empty()).then(|| world.windows[number % world.windows.len()].id)
    }

    fn send(&self, event: WindowEvent) {
        self.ui.window().dispatch_event(event);
    }

    /// Has Slint handle something of the mouse or a finger, which it takes for these events.
    fn pointer(&self, window_event: WindowEvent, events: Vec<Event>, is_finger: bool) {
        let before = {
            let mut world = self.world.borrow_mut();
            world.is_finger = is_finger;
            // Of a release and an exit, the first is what the item tells about.
            world.event = events.iter().copied().find(|event| !matches!(event, Event::Gesture));
            if let Some(Event::Press { at, .. } | Event::Move { at }) = world.event {
                world.last_at = at;
            }
            Before {
                // The first event can change what is where, but nothing the second one goes by.
                targets: events.iter().map(|event| world.target_of(event)).collect(),
                hovered: world.hovered,
                keyboard: world.keyboard,
                buttons: world.buttons.clone(),
                pressed: world.pressed,
                pointer: world.pointer,
                in_hand: world.in_hand(),
                moving: world.windows.iter().find(|window| window.moving).map(|window| window.id),
            }
        };
        let calls_before = self.world.borrow().calls.len();
        let (waited, no_tap) = {
            let world = self.world.borrow();
            (world.leaving.is_some(), world.dragged || world.holds_back || before.in_hand)
        };
        self.send(window_event);
        // The rest comes with the `changed` callbacks.
        let told = self.world.borrow().calls[calls_before..].to_vec();
        self.settle();
        let world = &mut *self.world.borrow_mut();
        let left = told.contains(&Call::PointerLeft) || world.pointer.is_none();
        match (&events[..], &before.targets[..]) {
            // Only the end of a press by the finger that is lifted waits for another tap.
            (&[Event::Release { at, .. }, Event::Exit], &[target @ Target::Item(id), _]) if is_finger => {
                let is_tap = before.buttons == [LEFT] && before.pointer.is_some_and(|(on, ..)| on == id) && !no_tap;
                let stays = world.window(id).is_some() && world.target_at(at) == target;
                if is_tap && stays && left {
                    world.broken("tap", format!("the pointer leaves {id} at once"));
                }
                if is_tap && world.pointer.is_some() {
                    world.leaving = Some(500);
                }
            }
            (&[Event::Press { .. }], &[Target::Item(id)])
                if is_finger
                    && waited
                    && before.pointer.is_some_and(|(on, ..)| on == id)
                    && told
                        .iter()
                        .take_while(|call| !matches!(call, Call::PointerButton(..)))
                        .any(|c| *c == Call::PointerLeft) =>
            {
                world.broken("tap", format!("{id} is left between two taps"));
            }
            _ => {}
        }
        for (index, event) in events.iter().enumerate() {
            self.follow(world, *event, before.targets[index], &before, &told, index + 1 == events.len());
        }
        world.event = None;
        world.check_modifiers(&held_modifiers(&self.keys));
    }

    /// Goes on with the model, and compares what was told with what the event should make the item
    /// tell. Where the pointer is in the end is only known after the last event.
    fn follow(&self, world: &mut World, event: Event, target: Target, before: &Before, told: &[Call], mut last: bool) {
        match event {
            Event::Press { at, button, finger } => {
                let presses = told.iter().filter(|call| **call == Call::PointerButton(button, true)).count();
                let Target::Item(id) = target else {
                    world.hovered = target;
                    if target == Target::Panel {
                        world.grab = Some(target);
                    } else {
                        // The background takes the keyboard, but does not keep the pointer.
                        world.keyboard = None;
                    }
                    if presses != 0 {
                        world.broken("button", format!("{button} goes down on {target:?} and is told"));
                    }
                    return world.expect_no_pointer();
                };
                let told_button = told.iter().any(|call| matches!(call, Call::PointerButton(..)));
                // The finger the client knows of is the one that stays: its press goes on.
                let same = finger.is_some() && finger == world.pressed_finger && before.buttons.contains(&button);
                let goes_on = same && !told_button;
                let near = world.held_at.is_some_and(|(x, y)| (at.0 - x).abs() < 40.0 && (at.1 - y).abs() < 40.0);
                if same && near && !world.finger_lifted && before.pressed == Some(id) && told_button {
                    world.broken("button", format!("{button} is told again on {id} after a second finger"));
                } else if goes_on && world.finger_lifted && !near && !world.drag {
                    // Slint gives the number of a finger that was lifted to the next one.
                    world.broken("button", format!("{button} goes on {id} with another tap, at {at:?}"));
                } else if presses != 1 && !goes_on {
                    world.broken("button", format!("{button} goes down on {id} and is told {presses} times"));
                }
                if button == LEFT {
                    (world.pressed_finger, world.finger_lifted) = (finger, false);
                    world.left_in = id;
                }
                let within = world.within(id, at);
                let window = world.window_mut(id).unwrap();
                if !goes_on && !window.moving && !window.resizing {
                    window.pressed_at = (within, at);
                }
                // The place can go with a menu that closes. Slint then tells the item that the
                // pointer left, if it had the pointer before.
                let gone = !window.input().contains(within);
                world.grab_cancelled = gone && world.grab.is_none() && before.hovered == target;
                world.grab = Some(target);
                if world.grab_cancelled {
                    world.hovered = Target::Nothing;
                    if world.buttons.contains(&button) {
                        world.broken("button", format!("{button} is cancelled and stays down"));
                    }
                    world.expect_no_pointer();
                } else {
                    world.hovered = target;
                    world.expect_pointer(id, at);
                }
                // The client learns with the click which modifiers are held.
                if !goes_on && before.keyboard != Some(id) && world.keyboard == Some(id) {
                    for pair in held_modifiers(&self.keys) {
                        if !world.holds(pair) {
                            world.broken("key", format!("{id} is not told of {:?} with the click", keys()[pair]));
                        }
                    }
                }
            }
            Event::Release { at, button } => {
                let is_down = world.buttons.contains(&button);
                let on_item = matches!(target, Target::Item(_));
                if world.is_finger && self.touches.pair.is_some() {
                    // A second finger landed. Slint says that the first was lifted.
                    if on_item && world.pressed.map(Target::Item) == Some(target) {
                        world.held_at = Some(at);
                    }
                    let was_down = before.buttons.contains(&button) && world.grab.is_some() && on_item;
                    if was_down && !is_down && !world.grab_cancelled && !before.in_hand {
                        world.broken("button", format!("{button} is released by a second finger"));
                    }
                } else if is_down && !(world.is_finger && world.holds_back) {
                    if on_item {
                        world.broken("button", format!("{button} is lifted over {target:?} and stays down"));
                    }
                    // Beside all items, which is what can become of the second of two buttons.
                    world.forget_button(button);
                    // For the compositor the window was still in hand when it was told.
                    last &= !before.in_hand;
                }
                let grabbed = world.grab.take().is_some();
                world.grab_cancelled = false;
                // The window follows once more. If that takes it from under the pointer, its item lets
                // go of the buttons that are left, which ends the move.
                let others = before.buttons.iter().any(|down| *down != button);
                let moved = before
                    .moving
                    .filter(|id| grabbed && others && target == Target::Item(*id) && world.target_at(at) == target);
                let left = moved.filter(|id| world.moves_away(*id, at));
                if left.is_some() {
                    if !world.buttons.is_empty() {
                        world.broken("button", format!("{:?} stay down on a window that moved away", world.buttons));
                    }
                    world.hovered = Target::Nothing;
                    world.expect_no_pointer();
                } else if grabbed {
                    if moved.is_some()
                        && told.iter().any(|c| matches!(c, Call::PointerButton(b, false) if *b != button))
                    {
                        world.broken("button", format!("a button is released with {button} on a window that stays"));
                    }
                    world.look_anew(at, last);
                } else {
                    // Without a motion after the release, no item is told where the pointer is.
                    world.hovered = target;
                    if world.pointer.is_some_and(|(id, ..)| Target::Item(id) != target) {
                        world.expect_no_pointer();
                    }
                }
            }
            Event::Move { at } => {
                if world.grab.is_none() || world.grab_cancelled {
                    (world.grab, world.grab_cancelled) = (None, false);
                    let moved = before.moving.filter(|id| target == Target::Item(*id));
                    if moved.is_some_and(|id| world.moves_away(id, at)) {
                        world.hovered = Target::Nothing;
                        return world.expect_no_pointer();
                    }
                    return world.look_anew(at, last);
                }
                let Target::Item(id) = target else { return };
                let is_resized = world.window(id).unwrap().resizing;
                if is_resized && !told.iter().any(|call| matches!(call, Call::ResizeDragged(..))) {
                    world.broken("resize", format!("{id} is not told of the pointer at {at:?}"));
                }
                world.motion(id, at);
                world.expect_pointer(id, at);
            }
            Event::Wheel { at, delta } => {
                let scrolled: Vec<&Call> = told.iter().filter(|c| matches!(c, Call::PointerScrolled(..))).collect();
                if world.grab_cancelled {
                    // That item still gets the wheel from Slint, and the pointer has left it.
                } else if let Target::Item(id) = target {
                    if scrolled != [&Call::PointerScrolled(0.0, delta)] {
                        world.broken("wheel", format!("over {id} by {delta}, told {scrolled:?}"));
                    }
                } else if !scrolled.is_empty()
                    && (target != Target::Panel || before.pointer.is_none() && !before.in_hand)
                {
                    // The panel can have come above an item that has the pointer still. While a window is
                    // moved or resized the compositor knows of no pointer, and ignores the wheel.
                    world.broken("wheel", format!("over {target:?}, told {scrolled:?}"));
                }
                if world.grab.is_none() || world.grab_cancelled {
                    (world.grab, world.grab_cancelled) = (None, false);
                    world.look_anew(at, last);
                }
            }
            Event::Gesture => world.hovered = Target::Nothing,
            Event::Exit => {
                let grabbed = matches!(world.grab, Some(Target::Item(_))) && !world.grab_cancelled;
                if grabbed && !world.buttons.is_empty() {
                    world.broken("button", format!("{:?} stay down when Slint cancels the press", world.buttons));
                }
                (world.grab, world.grab_cancelled, world.hovered) = (None, false, Target::Nothing);
                world.expect_no_pointer();
            }
        }
    }

    fn perform(&mut self, op: &Op) {
        let no_touch = self.touches.down.is_empty();
        if matches!(op, Op::Move(..) | Op::Wheel(..)) && no_touch && self.world.borrow().holds_back {
            self.elapse(600);
        }
        match *op {
            Op::Move(x, y) if no_touch => {
                self.mouse = (x, y);
                let position = LogicalPosition::new(x, y);
                self.pointer(WindowEvent::PointerMoved { position }, vec![Event::Move { at: (x, y) }], false);
            }
            Op::Press(button) if no_touch && !self.buttons.contains(&button) => {
                self.buttons.push(button);
                let position = LogicalPosition::new(self.mouse.0, self.mouse.1);
                let (button, code) = BUTTONS[button];
                let event = Event::Press { at: self.mouse, button: code, finger: None };
                self.pointer(WindowEvent::PointerPressed { position, button }, vec![event], false);
            }
            Op::Release(button) if self.buttons.contains(&button) => {
                self.buttons.retain(|down| *down != button);
                let position = LogicalPosition::new(self.mouse.0, self.mouse.1);
                let (button, code) = BUTTONS[button];
                let event = Event::Release { at: self.mouse, button: code };
                self.pointer(WindowEvent::PointerReleased { position, button }, vec![event], false);
            }
            Op::Wheel(delta) if no_touch => {
                let position = LogicalPosition::new(self.mouse.0, self.mouse.1);
                let event = Event::Wheel { at: self.mouse, delta };
                let window_event = WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y: delta };
                self.pointer(window_event, vec![event], false);
            }
            Op::Exit if no_touch => self.pointer(WindowEvent::PointerExited, vec![Event::Exit], false),
            Op::Touch(finger, x, y) if self.buttons.is_empty() && self.touches.at(finger).is_none() => {
                let events = self.touches.start(finger, (x, y));
                if self.touches.down.len() > 1 {
                    self.world.borrow_mut().holds_back = true;
                }
                self.touch(finger, TouchPhase::Started, (x, y), events);
            }
            Op::Slide(finger, x, y) if self.touches.at(finger).is_some() => {
                let events = self.touches.slide(finger, (x, y));
                self.touch(finger, TouchPhase::Moved, (x, y), events);
            }
            Op::Lift(finger) | Op::CancelTouch(finger) if self.touches.at(finger).is_some() => {
                let cancelled = matches!(op, Op::CancelTouch(_));
                let at = self.touches.at(finger).unwrap();
                if self.world.borrow().pressed_finger == Some(finger) {
                    self.world.borrow_mut().finger_lifted = true;
                }
                let events = self.touches.end(finger, cancelled);
                self.touch(finger, if cancelled { TouchPhase::Cancelled } else { TouchPhase::Ended }, at, events);
            }
            Op::KeyDown(key) if !self.keys.contains(&key) && self.is_for_items(key) => self.key(key, true),
            Op::KeyUp(key) if self.keys.contains(&key) => self.key(key, false),
            Op::KeyRepeat(key) if self.keys.contains(&key) && self.is_for_items(key) => {
                let calls_before = self.world.borrow().calls.len();
                self.send(WindowEvent::KeyPressRepeated { text: keys()[key].clone() });
                self.settle();
                let world = &mut *self.world.borrow_mut();
                // A modifier can still go up with it, of which no item knew without the keyboard.
                let told = |call: &Call| matches!(call, Call::Key(text, pressed) if *pressed || keys()[key] == *text);
                if world.calls[calls_before..].iter().any(told) {
                    world.broken("key", format!("a repeated key is told: {:?}", world.calls));
                }
            }
            Op::Elapse(time) => self.elapse(time),
            Op::Rest => self.rest(),
            _ => self.change(op),
        }
        self.check();
    }

    fn touch(&self, id: i32, phase: TouchPhase, (x, y): (f32, f32), events: Vec<Event>) {
        let position = LogicalPoint::new(x, y);
        let touch = InternalEvent::Touch { id, position, phase, event_time: None, history: Default::default() };
        self.pointer(WindowEvent::internal(touch), events, true);
    }

    /// Without an item that takes it, Tab is for Slint: it gives the focus to one.
    fn is_for_items(&self, key: usize) -> bool {
        let world = self.world.borrow();
        world.keyboard.is_some() || keys()[key] != SharedString::from(KeyName::Tab)
    }

    fn key(&mut self, key: usize, pressed: bool) {
        let text = keys()[key].clone();
        if pressed {
            self.keys.push(key);
        } else {
            self.keys.retain(|down| *down != key);
            // Both Alt keys have the same name, and Slint knows of one.
            if self.keys.iter().any(|down| keys()[*down] == text) {
                return;
            }
        }
        let calls_before = self.world.borrow().calls.len();
        self.send(match pressed {
            true => WindowEvent::KeyPressed { text: text.clone() },
            false => WindowEvent::KeyReleased { text: text.clone() },
        });
        self.settle();
        let world = &mut *self.world.borrow_mut();
        world.check_modifiers(&held_modifiers(&self.keys));
        let modifiers = &keys()[PLAIN_KEYS..];
        let is_plain = |call: &&Call| matches!(call, Call::Key(key, _) if !modifiers.iter().any(|m| m == key));
        let calls = world.calls[calls_before..].to_vec();
        let plain: Vec<Call> = calls.iter().filter(is_plain).cloned().collect();
        let told = Call::Key(text.to_string(), pressed);
        let expected = if world.keyboard.is_some() && key < PLAIN_KEYS { vec![told.clone()] } else { vec![] };
        if plain != expected {
            world.broken("key", format!("{told:?} with the keyboard on {:?}, told {plain:?}", world.keyboard));
        }
        if key >= PLAIN_KEYS && pressed && world.keyboard.is_some() && !calls.contains(&told) {
            world.broken("key", format!("{told:?} is not told to {:?}", world.keyboard));
        }
    }

    fn elapse(&self, time: u64) {
        let leaving = self.world.borrow().leaving;
        mock_elapsed_time(Duration::from_millis(time));
        self.settle();
        let world = &mut *self.world.borrow_mut();
        if let Some(left) = leaving {
            if time < left && world.leaving.is_none() {
                world.broken("tap", format!("the pointer leaves {} ms too early", left - time));
            } else if time >= left && world.pointer.is_some() {
                world.broken("tap", format!("the pointer is on {:?} {time} ms after a tap", world.pointer));
            }
            world.leaving = world.leaving.map(|left| left.saturating_sub(time));
        }
        if time >= 600 {
            // No press is held back for longer.
            if world.holds_back && world.grab.is_none() && self.buttons.is_empty() && !world.buttons.is_empty() {
                world.broken("button stays down", format!("{:?}, {time} ms after a second finger", world.buttons));
            }
            // Without a toplevel there is no item whose timer would give up a press.
            world.holds_back = self.touches.pair.is_some() || world.holds_back && world.windows.is_empty();
        }
    }

    fn rest(&mut self) {
        while let Some(&button) = self.buttons.last() {
            self.perform(&Op::Release(button));
        }
        while let Some(&(finger, _)) = self.touches.down.last() {
            self.perform(&Op::Lift(finger));
        }
        while let Some(&key) = self.keys.last() {
            self.perform(&Op::KeyUp(key));
        }
        self.elapse(700);
        let world = &mut *self.world.borrow_mut();
        if !world.buttons.is_empty() {
            world.broken("button stays down", format!("{:?}", world.buttons));
        }
        if !world.keys.is_empty() {
            world.broken("key stays down", format!("{:?}", world.keys));
        }
        if world.hovered == Target::Nothing {
            world.expect_no_pointer();
        }
    }

    /// What the compositor, the clients or the UI do.
    fn change(&mut self, op: &Op) {
        let pressed = {
            // Only while the item that was pressed has the pointer in Slint.
            let world = self.world.borrow();
            let goes_on = world.drag || world.in_hand();
            let pressed = world.pressed.filter(|id| world.window(*id).is_some() && !goes_on);
            pressed.filter(|id| world.grab == Some(Target::Item(*id)) && !world.grab_cancelled)
        };
        match *op {
            Op::Open { width, height, input_method } => {
                let world = &mut *self.world.borrow_mut();
                if world.windows.len() == 4 {
                    return;
                }
                let id = world.next_id;
                world.next_id += 1;
                let window = Window {
                    id,
                    width,
                    height,
                    input_method,
                    menu: None,
                    menu_closes: false,
                    moving: false,
                    resizing: false,
                    edges: 0,
                    resized_from: (width, height),
                    asked: None,
                    own_place: None,
                    pressed_at: Default::default(),
                };
                world.model.push(window.toplevel(false));
                world.windows.push(window);
                if world.stacking >= 0 {
                    world.stackings.insert(id, (world.stacking, i32::MIN));
                }
            }
            Op::Close(number) => {
                let Some(id) = self.nth(number) else { return };
                self.close(id);
            }
            Op::Activate(number) => {
                if let Some(id) = self.nth(number) {
                    self.world.borrow_mut().activate(id);
                }
            }
            Op::GiveBack(number) => self.world.borrow_mut().give_back = Some(number),
            Op::FocusElsewhere => {
                self.ui.invoke_focus_elsewhere();
                let world = &mut *self.world.borrow_mut();
                world.keyboard = None;
            }
            Op::WindowInactive => {
                self.send(WindowEvent::WindowActiveChanged(false));
                // What goes up meanwhile goes up elsewhere.
                self.keys.clear();
                self.settle();
                let down = self.world.borrow().keys.clone();
                if !down.is_empty() {
                    let what = format!("{down:?} when the window is not the active one anymore");
                    self.world.borrow_mut().broken("key stays down", what);
                }
                self.send(WindowEvent::WindowActiveChanged(true));
            }
            Op::Menu { toplevel, rect, closes } => {
                let Some(id) = self.nth(toplevel) else { return };
                let world = &mut *self.world.borrow_mut();
                let window = world.window_mut(id).unwrap();
                (window.menu, window.menu_closes) = (Some(rect), closes);
                world.show();
            }
            Op::CloseMenu(number) => {
                let Some(id) = self.nth(number) else { return };
                let world = &mut *self.world.borrow_mut();
                world.window_mut(id).unwrap().menu = None;
                world.show();
            }
            Op::AskMove | Op::AskResize(_) => {
                let Some(id) = pressed else { return };
                let mut guard = self.world.borrow_mut();
                let world = &mut *guard;
                let window = world.window_mut(id).unwrap();
                if let Op::AskResize(edges) = *op {
                    (window.resizing, window.edges, window.asked) = (true, edges, None);
                    window.resized_from = (window.width, window.height);
                } else {
                    (window.moving, window.edges) = (true, 0);
                }
                // Afterwards no client has the pointer until it moves.
                world.pointer = None;
                world.show();
                // The way the pointer went since the press counts at once, like a motion to where it is.
                let at = world.last_at;
                if at != world.window(id).unwrap().pressed_at.1 {
                    world.event = Some(Event::Move { at });
                    world.motion(id, at);
                }
                let calls_before = world.calls.len();
                drop(guard);
                self.settle();
                let world = &mut *self.world.borrow_mut();
                let is_told = world.calls[calls_before..].iter().any(|call| matches!(call, Call::ResizeDragged(..)));
                if world.event.take().is_some() && matches!(op, Op::AskResize(_)) && !is_told {
                    world.broken("resize", format!("{id} is not told of the way to {at:?} before the request"));
                }
            }
            Op::AskDrag if pressed.is_some() => self.world.borrow_mut().set_drag(true),
            Op::Draw => {
                let world = &mut *self.world.borrow_mut();
                let sizes: Vec<_> = world.windows.iter().filter_map(|w| Some((w.id, w.asked?))).collect();
                for (id, size) in sizes {
                    world.draw(id, size);
                }
            }
            Op::DrawAnother(number, width, height) => {
                if let Some(id) = self.nth(number) {
                    self.world.borrow_mut().draw(id, (width, height));
                }
            }
            Op::ResizeSettled => {
                let world = &mut *self.world.borrow_mut();
                for window in world.windows.iter_mut().filter(|window| !window.resizing) {
                    (window.edges, window.asked) = (0, None);
                }
                world.show();
            }
            Op::Desk(x) => {
                self.world.borrow_mut().desk = x;
                self.ui.set_desk_x(x);
            }
            Op::Panel(shown) => {
                self.ui.set_panel(shown);
                let world = &mut *self.world.borrow_mut();
                if world.panel && !shown {
                    if world.grab == Some(Target::Panel) {
                        world.grab = None;
                    }
                    if world.hovered == Target::Panel {
                        world.hovered = Target::Nothing;
                    }
                }
                world.panel = shown;
            }
            Op::Stacking(z) => {
                let world = &mut *self.world.borrow_mut();
                if z >= 0 && z != world.stacking {
                    for window in &world.windows {
                        let told = world.stackings.get(&window.id).map_or(i32::MIN, |(_, told)| *told);
                        world.stackings.insert(window.id, (z, told));
                    }
                }
                world.stacking = z;
                self.ui.set_stacking(z);
            }
            _ => return,
        }
        self.settle();
    }

    /// A toplevel goes, and the press it got ends.
    fn close(&self, id: i32) {
        let world = &mut *self.world.borrow_mut();
        let row = world.windows.iter().position(|window| window.id == id).unwrap();
        world.windows.remove(row);
        world.model.remove(row);
        world.places.remove(&id);
        world.stackings.remove(&id);
        world.activated_before.retain(|before| *before != id);
        if world.pointer.is_some_and(|(on, ..)| on == id) {
            (world.pointer, world.leaving) = (None, None);
        }
        if world.hovered == Target::Item(id) {
            world.hovered = Target::Nothing;
        }
        let had_the_pointer = world.grab == Some(Target::Item(id));
        if had_the_pointer {
            (world.grab, world.grab_cancelled) = (None, false);
        }
        // Something that is dragged can be with another item by now, which goes on with the press.
        let moved_on = world.drag && world.left_in != id && world.window(world.left_in).is_some();
        if had_the_pointer || world.pressed == Some(id) && !moved_on {
            // The item that would tell the release is gone.
            for button in std::mem::take(&mut world.buttons) {
                world.released_already.insert(button);
            }
            world.end_press();
        } else if world.pressed == Some(id) {
            world.pressed = None;
        }
        if world.active == id {
            let next = world.activated_before.last().copied().unwrap_or(0);
            world.activate(next);
        }
    }

    /// What holds after every operation.
    fn check(&self) {
        let world = &mut *self.world.borrow_mut();
        let ids: Vec<i32> = world.windows.iter().map(|window| window.id).collect();
        for id in ids {
            let (place, told) = (world.place(id).unwrap(), world.places.get(&id).copied());
            if !told.is_some_and(|told| is_near(told, place)) {
                world.broken("position", format!("{id} is at {place:?} and told {told:?}"));
            }
            if let Some(&(expected, told)) = world.stackings.get(&id).filter(|(expected, told)| expected != told) {
                world.broken("stacking", format!("{id} is at {expected} and told {told}"));
            }
        }
        if world.keyboard.is_none() && !world.keys.is_empty() {
            world.broken("key stays down", format!("{:?} while no item has the keyboard", world.keys));
        }

        let window = WindowInner::from_pub(self.ui.window());
        let focused = window.focus_item.borrow().upgrade().map(|item| {
            let (geometry, origin) = (item.geometry(), item.map_to_window(LogicalPoint::default()));
            let place = (origin.x, origin.y);
            // The scope of an item that has the focus reaches as far beyond the item on every side.
            (place, (geometry.size.width + 2.0 * geometry.origin.x, geometry.size.height + 2.0 * geometry.origin.y))
        });
        let expected = world.keyboard.map(|id| {
            let window = world.window(id).unwrap();
            (world.place(id).unwrap(), (window.width, window.height))
        });
        let is_right = match (focused, expected) {
            (Some((place, size)), Some((expected_place, expected_size))) => {
                is_near(place, expected_place) && is_near(size, expected_size)
            }
            // The background has the size of the window.
            (Some((_, size)), None) => is_near(size, SCREEN),
            (None, expected) => expected.is_none(),
        };
        if !is_right {
            let what = format!("{:?} should have the keyboard, at {expected:?}, not {focused:?}", world.keyboard);
            world.broken("focus", what);
        }
    }
}

/// The first of each pair of modifiers of which one is held.
fn held_modifiers(down: &[usize]) -> Vec<usize> {
    (PLAIN_KEYS..keys().len()).step_by(2).filter(|first| down.iter().any(|key| key - key % 2 == *first)).collect()
}

impl World {
    /// What Slint gives an event to.
    fn target_of(&self, event: &Event) -> Target {
        match *event {
            Event::Press { at, .. } | Event::Release { at, .. } | Event::Move { at } | Event::Wheel { at, .. } => {
                self.grab.unwrap_or_else(|| self.target_at(at))
            }
            Event::Gesture | Event::Exit => Target::Nothing,
        }
    }

    /// The client has one key of a pair of modifiers down.
    fn holds(&self, pair: usize) -> bool {
        keys()[pair..pair + 2].iter().any(|key| self.keys.contains(key.as_str()))
    }

    fn check_modifiers(&mut self, held: &[usize]) {
        for pair in (PLAIN_KEYS..keys().len()).step_by(2) {
            if self.holds(pair) && !held.contains(&pair) {
                self.broken("key stays down", format!("{:?}, which nobody holds", keys()[pair]));
            }
        }
    }

    fn expect_pointer(&mut self, id: i32, at: (f32, f32)) {
        if self.window(id).is_none() || self.in_hand() {
            return;
        }
        let (x, y) = self.within(id, at);
        if !self.pointer.is_some_and(|(on, told_x, told_y)| on == id && is_near((told_x, told_y), (x, y))) {
            self.broken("pointer", format!("should be on {id} at {x}, {y}, and was told as {:?}", self.pointer));
        }
        let is_finger = self.ui.unwrap().global::<WaylandCompositor>().get_pointer_is_finger();
        if is_finger != self.is_finger {
            self.broken("pointer", format!("told as that of a finger: {is_finger}"));
        }
    }

    fn expect_no_pointer(&mut self) {
        if !self.holds_back && self.leaving.is_none() && self.pointer.is_some() {
            self.broken("pointer", format!("should be on no toplevel, and was told as {:?}", self.pointer));
        }
    }

    /// The button is up, although nobody could tell.
    fn forget_button(&mut self, button: i32) {
        self.buttons.retain(|down| *down != button);
        self.released_already.insert(button);
        if self.buttons.is_empty() {
            self.end_press();
        }
    }
}

/// Runs the operations. If a rule is broken, returns how, and how many operations that took.
fn play(setup: Setup, ops: &[Op], loud: bool) -> Option<(Broken, usize)> {
    let begun = Cell::new(0);
    let played = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let mut fixture = Fixture::new(setup);
        for op in ops {
            begun.set(begun.get() + 1);
            fixture.world.borrow_mut().calls.clear();
            if loud {
                println!("{:4} {op:?}", begun.get());
            }
            fixture.perform(op);
            let world = fixture.world.borrow();
            if loud {
                for call in &world.calls {
                    println!("         {call:?}");
                }
            }
            if world.broken.is_some() {
                return world.broken.clone();
            }
        }
        fixture.ui.hide().unwrap();
        None
    }));
    let broken = played.unwrap_or_else(|panic| {
        let text = panic.downcast_ref::<String>().cloned();
        let what = text.or(panic.downcast_ref::<&str>().map(|text| text.to_string())).unwrap_or_default();
        Some(Broken { rule: "panic", what })
    });
    broken.map(|broken| (broken, begun.get()))
}

/// Leaves out what breaking the same rule does not need: ever smaller pieces.
fn shorten(setup: Setup, mut ops: Vec<Op>, rule: &str) -> Vec<Op> {
    let mut piece = ops.len() / 2;
    while piece > 0 {
        let (mut start, before) = (0, ops.len());
        while start < ops.len() {
            let mut fewer = ops.clone();
            fewer.drain(start..(start + piece).min(ops.len()));
            match play(setup, &fewer, false).filter(|(broken, _)| broken.rule == rule) {
                Some((_, begun)) => {
                    fewer.truncate(begun);
                    ops = fewer;
                }
                None => start += piece,
            }
        }
        // Without one operation, another one may not be needed either.
        if piece > 1 || ops.len() == before {
            piece /= 2;
        }
    }
    ops
}

fn setting(name: &str) -> Option<u64> {
    let value = std::env::var(format!("ITEM_RANDOM_{name}")).ok()?;
    Some(value.parse().unwrap_or_else(|_| panic!("ITEM_RANDOM_{name} is to be a number, not {value:?}")))
}

fn main() {
    // Nothing here needs the event loop: the time and what depends on it go on when a test says so.
    i_slint_backend_testing::init_no_event_loop();

    // `cargo test -- <part of a name>` runs this program, too.
    let filter: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    if !filter.is_empty() && !filter.iter().any(|part| "random_input".contains(part.as_str())) {
        return;
    }

    let replay = setting("REPLAY");
    let seconds = setting("SECONDS").filter(|_| replay.is_none());
    let chosen = replay.or(setting("SEED"));
    let first = chosen.unwrap_or(DEFAULT_SEEDS.start);
    let last = match (replay, seconds) {
        (Some(seed), _) => seed,
        (None, Some(_)) => u64::MAX,
        (None, None) => first.saturating_add(DEFAULT_SEEDS.end - DEFAULT_SEEDS.start - 1),
    };
    let more = if chosen.is_none() && seconds.is_none() {
        [MOVE_ENDS_EARLY_SEEDS, OFF_SCREEN_SEEDS].concat()
    } else {
        Vec::new()
    };
    let began = Instant::now();
    let (mut count, mut steps) = (0, 0);
    let mut failed: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for seed in (first..=last).chain(more.iter().copied()) {
        if seconds.is_some_and(|seconds| began.elapsed() >= Duration::from_secs(seconds)) {
            break;
        }
        count += 1;
        let (setup, ops) = write(seed);
        let Some((broken, begun)) = play(setup, &ops, replay.is_some()) else {
            steps += ops.len();
            continue;
        };
        steps += begun;
        println!("seed {seed} breaks the rule \"{}\" at operation {begun}: {}", broken.rule, broken.what);
        if failed.values().map(Vec::len).sum::<usize>() < SHORTENED {
            let ops = shorten(setup, ops[..begun].to_vec(), broken.rule);
            println!("These operations are enough, with {setup:?}:");
            play(setup, &ops, true);
        }
        failed.entry(broken.rule).or_default().push(seed);
    }

    let and_more = if more.is_empty() { String::new() } else { format!(" and {more:?}") };
    let took = began.elapsed();
    println!("random_input: {count} seeds, from {first} on{and_more}, {steps} operations, in {took:?}");
    for (rule, seeds) in &failed {
        println!("{rule}: {} seeds, {:?}", seeds.len(), &seeds[..seeds.len().min(20)]);
    }
    if !failed.is_empty() {
        std::process::exit(1);
    }
}
