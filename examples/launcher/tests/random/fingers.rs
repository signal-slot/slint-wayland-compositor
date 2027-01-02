// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Random sequences for one and two fingers, in place of the taps with a mouse in `random.rs`.
//!
//! Fingers go down, move and lift, or all touches are cancelled, on windows, title bars, tabs, the list
//! and the keys, with what clients do and time in between. A finger stays down until an operation or a
//! rest lifts it. Beside the rules of `random.rs`, these hold after every callback and every 50 ms:
//!
//! - `moved`: a window does not move while its client has the press of a finger in it, unless the finger
//!   drags it. Not judged for a moment after something that places windows anew, like another mode.
//! - `stuck`: 700 ms after the last finger was lifted no button is down, and the client was told that the
//!   pointer has left.
//! - `phantom`: a button goes down in a client only where a finger is.
//! - `drag`: the keyboard does not appear while a client drags something.
//!
//! And these a second after all fingers were lifted, if only fingers and text fields did anything
//! for a while before that:
//!
//! - `late`: there is a keyboard for the text field in use, unless the user has put it away.
//! - `field`: as in `random.rs`.
//! - `size`: without a keyboard, the active window that fills the area was last asked for all of its height.
//!
//! To search, from one seed after the other, which `CARGO_PROFILE_TEST_OPT_LEVEL=1` makes about eight times
//! as fast:
//!
//! ```sh
//! LAUNCHER_RANDOM_FINGERS=1 LAUNCHER_RANDOM_SECONDS=300 LAUNCHER_RANDOM_SEED=1000 cargo test -p launcher --test random
//! LAUNCHER_RANDOM_FINGERS=1 LAUNCHER_RANDOM_REPLAY=1234 LAUNCHER_RANDOM_REDUCE=1 cargo test -p launcher --test random
//! ```
//!
//! A search finds faults that the default seeds leave out, until they are fixed:
//!
//! - A, `keys`: a finger rests where the keyboard comes up, a second one taps, and Slint then has the first
//!   one press the key below it.
//! - B, `moved`, `field`, `lost` or `hidden`: after two fingers the launcher takes one to be on a window that
//!   is not, or misses one that is, as `has-hover` stays set in Slint.
//! - C, `moved`: a window moves while two fingers slip on it, as their gesture takes its hover.
//! - D, `stuck`: the client keeps the pointer after a tap while fingers scroll.
//! - E, `stuck`: the client is not told that the pointer has left after a press that Slint made up.

use i_slint_core::input::TouchPhase;
use i_slint_core::platform::InternalEvent;

use super::*;

/// The seeds that run without settings. Together they notice when `under-finger` or `waits-for-drag` is
/// always false, when `reveal-waits` is not seen to, when no leave follows a tap while fingers scroll, and
/// when a window that fills the area is not asked for its size after the finger that kept it back.
pub const DEFAULT_SEEDS: [u64; 7] = [1, 72, 110, 610, 1055, 3042, 6000091];

const LEFT: i32 = 272;
/// How long a press can be held back for a second finger, and a leave for a double click, and some more.
const LET_GO: u64 = 700;
/// How long windows go on moving after another mode, a new size of the screen and the like.
const PLACED_ANEW: u64 = 1500;

/// What is touched by its name.
const KEYS: [&str; 16] = [
    "Scroll",
    "Scroll",
    "Right click",
    "Full screen",
    "Full screen",
    "Windows",
    "Keyboard",
    "Keyboard",
    "Hide",
    "Backspace",
    "a",
    "?123",
    "First",
    "Minimize",
    "Restore",
    "Close",
];

#[derive(Clone, Copy, Debug)]
pub enum Place {
    /// In the client's part of a window, in thousandths of its size.
    Window(usize, Pair),
    /// In the title bar the launcher draws for a window.
    Bar(usize),
    /// The tab of a window, or its entry while it is minimized.
    Title(usize),
    /// Whichever there is with this label.
    Label(&'static str, usize),
    At(Pair),
}

/// What fingers do, and what clients do with their press.
#[derive(Clone, Copy, Debug)]
pub enum Act {
    Down(usize, Place),
    /// Goes this far, in steps of a few pixels.
    Slide(usize, Pair),
    Up(usize),
    Tap(usize, Place),
    /// The system takes all touches away.
    Cancel,
    /// The client with the press asks to be moved, or to be resized by these edges.
    Grab(i32),
    /// The client with the press drags something.
    Drag,
    /// The active window has a text cursor where the client has the pointer.
    FieldHere,
    /// All fingers are lifted, and a second later the text cursor is in sight.
    Look,
}

/// The state of the fingers, and what the clients know of them.
#[derive(Default)]
pub struct Fingers {
    /// For each finger that is down where it went down and where it is.
    down: BTreeMap<usize, (LogicalPosition, LogicalPosition)>,
    /// Those that went down on the keyboard or were moved there. One that comes up below a finger is not
    /// typed on.
    typing: BTreeSet<usize>,
    /// Where the windows were when it went down.
    landed: [HashMap<i32, (f32, f32)>; 2],
    /// When the last one was lifted.
    lifted: Option<u64>,
    /// The window with the press, and where it was when that began.
    pressed: Option<(i32, (f32, f32))>,
    /// The finger that made the press.
    presser: usize,
    /// The window that was pressed where no finger is, unless it is at another place by now.
    doubted: Option<i32>,
    /// There were two since the first one went down.
    paired: bool,
    /// The finger that made the press was seen on something else since.
    slid_off: bool,
    /// Where each window was before the event at hand.
    before: HashMap<i32, (f32, f32)>,
    /// Where the pointer was told to be, in its window.
    pointer: (f32, f32),
    /// Where fingers went down and where they were with the event at hand.
    seen: Vec<(usize, LogicalPosition, LogicalPosition)>,
    /// The press moves or resizes its window.
    grabbed: bool,
    /// The window that was resized last. It stays where that left it, also if the client says later that
    /// the text cursor has moved with it.
    resized: Option<i32>,
    /// Something is dragged, and whether there was a keyboard when that began.
    dragging: Option<bool>,
    /// Until when windows may move by themselves.
    placed_anew: u64,
    filled: bool,
    /// When something else than a finger or a text field did something last.
    busy: u64,
    /// The user has put the keyboard away, and it was not there since.
    put_away: bool,
    /// The height each window was asked for last.
    asked: HashMap<i32, f32>,
}

/// The operations of a seed.
pub fn write(seed: u64) -> Vec<Op> {
    let random = &mut Random::new(seed);
    let mut ops = vec![Op::Screen(SCREENS[random.below(SCREENS.len())])];
    for _ in 0..=random.below(3) {
        ops.push(open(random));
    }
    if random.one_in(2) {
        ops.push(Op::Touch(Act::Tap(0, Place::Label("Full screen", 0))));
    }
    ops.push(Op::Rest);
    for _ in 0..RESTS / 2 {
        for _ in 0..=random.below(8) {
            ops.push(if random.one_in(3) { client(random) } else { Op::Touch(act(random)) });
            if random.one_in(2) {
                ops.push(Op::Wait([0, 20, 100, 300, 600, 1200][random.below(6)]));
            }
        }
        if random.one_in(2) {
            ops.push(Op::Touch(Act::Look));
        }
        ops.push(Op::Rest);
    }
    ops
}

fn open(random: &mut Random) -> Op {
    Op::Open {
        size: (random.within(100, 1000), random.within(100, 900)),
        least: if random.one_in(3) { random.pair(100, 700) } else { (60, 60) },
        decorated: random.one_in(2),
        input_method: random.one_in(10),
        delay: [0, 30, 300][random.below(3)],
    }
}

/// What happens beside the fingers.
fn client(random: &mut Random) -> Op {
    let which = random.below(60);
    match random.below(100) {
        0..=5 => open(random),
        6..=8 => Op::Leave(which),
        9..=14 => Op::Draw(which, random.pair(60, 1000)),
        15..=17 => Op::Maximize(which, !random.one_in(3)),
        18..=19 => Op::Fullscreen(which, !random.one_in(3)),
        20..=22 => Op::Minimize(which),
        23..=27 => Op::Activate(which),
        28..=64 => Op::Field((!random.one_in(4)).then(|| random.pair(0, 1000))),
        65..=84 => Op::OpenPopup(random.pair(0, 1000), random.pair(40, 400), !random.one_in(3)),
        85..=91 => Op::Type,
        92..=94 => Op::Screen(SCREENS[random.below(SCREENS.len())]),
        _ => Op::InputMethod(random.one_in(2)),
    }
}

fn place(random: &mut Random) -> Place {
    let which = random.below(60);
    match random.below(100) {
        0..=49 => Place::Window(which, random.pair(0, 1000)),
        50..=57 => Place::Bar(which),
        58..=65 => Place::Title(which),
        66..=89 => Place::Label(KEYS[random.below(KEYS.len())], which),
        _ => Place::At(random.pair(0, 1000)),
    }
}

fn act(random: &mut Random) -> Act {
    // The second one comes less often.
    let finger = random.one_in(4) as usize;
    match random.below(100) {
        0..=27 => Act::Down(finger, place(random)),
        28..=47 => {
            let far = [30, 200, 700][random.below(3)];
            Act::Slide(finger, random.pair(-far, far))
        }
        48..=64 => Act::Up(finger),
        65..=82 => Act::Tap(finger, place(random)),
        83..=85 => Act::Cancel,
        86..=89 => Act::Grab([0, 0, 1, 2, 4, 5, 6, 8, 9, 10][random.below(10)]),
        90..=91 => Act::Drag,
        _ => Act::FieldHere,
    }
}

impl World {
    /// To be called before every operation. Says what the rules are not to judge for a while.
    pub fn note_operation(&mut self, op: &Op) {
        if !matches!(op, Op::Touch(_) | Op::Field(_) | Op::Wait(_) | Op::Rest | Op::Type) {
            self.fingers.busy = self.now;
        }
        if matches!(op, Op::Screen(_) | Op::Maximize(..) | Op::Fullscreen(..) | Op::Draw(..)) {
            self.place_anew();
        }
    }

    /// Windows go to another place, which takes a moment.
    pub fn place_anew(&mut self) {
        self.fingers.placed_anew = self.now + PLACED_ANEW;
    }

    fn find_place(&self, place: Place) -> Option<LogicalPosition> {
        match place {
            Place::Window(which, at) => {
                let toplevel = self.choose(which)?;
                self.is_shown(&toplevel).then(|| self.in_window(&toplevel, at))
            }
            Place::Bar(which) => {
                let toplevel = self.choose(which).filter(|it| self.floats(it) && it.server_decorated)?;
                let (left, top) = self.positions[&toplevel.id];
                Some(LogicalPosition::new(left.max(0.0) + 10.0, top - BAR / 2.0))
            }
            Place::Title(which) => self.find(&title(self.id(which))).first().copied(),
            Place::Label(label, which) => {
                let places = self.find(label);
                (!places.is_empty()).then(|| places[which % places.len()])
            }
            Place::At(at) => {
                let (x, y) = within(self.screen, at);
                Some(LogicalPosition::new(x, y))
            }
        }
    }

    fn is_on(&self, label: &str, place: LogicalPosition) -> bool {
        self.visible_items().into_iter().any(|(item, from)| {
            let size = item.geometry().size;
            item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label)
                && (from.x..from.x + size.width).contains(&place.x)
                && (from.y..from.y + size.height).contains(&place.y)
        })
    }

    fn is_on_screen(&self, place: LogicalPosition) -> bool {
        place.x.min(place.y) >= 0.0 && place.x < self.screen.0 && place.y < self.screen.1
    }

    /// Sends what one finger does, and lets some time go by, as fingers are not that fast.
    fn send_touch(&mut self, finger: usize, phase: TouchPhase, position: LogicalPosition) {
        let began = match self.fingers.down.get(&finger) {
            Some((began, _)) => *began,
            None => position,
        };
        self.fingers.paired &= !self.fingers.down.is_empty();
        self.fingers.paired |= self.fingers.down.keys().any(|other| *other != finger);
        self.note_slid_off();
        self.fingers.down.insert(finger, (began, position));
        self.fingers.seen = self.fingers.down.iter().map(|(finger, (began, at))| (*finger, *began, *at)).collect();
        self.fingers.before = self.positions.clone();
        if matches!(phase, TouchPhase::Started | TouchPhase::Moved) && self.on_keyboard(position) {
            self.fingers.typing.insert(finger);
        }
        self.typing = !self.fingers.typing.is_empty();
        if phase != TouchPhase::Moved {
            self.note_launcher_used(position);
        } else if self.fingers.down.len() == 1 && self.buttons.is_empty() {
            // It drags a title bar, for all that is known here.
            self.moved = true;
        }
        self.moved |= self.fingers.grabbed;
        let lifts = matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled);
        if lifts {
            self.fingers.down.remove(&finger);
            self.fingers.lifted = Some(self.now);
            // As the one that is left is told to press there.
            self.fingers.put_away |= self.fingers.paired && self.is_on("Hide", position);
            // Slint has the finger that is left press what is below it by now, which can be the list.
            self.has_keys &= self.fingers.down.is_empty();
        }
        self.send(WindowEvent::internal(InternalEvent::Touch {
            id: finger as i32,
            position: LogicalPoint::new(position.x, position.y),
            phase,
            event_time: None,
            history: Default::default(),
        }));
        if lifts {
            // The one that is left is told to press now.
            for finger in self.fingers.down.keys() {
                self.fingers.landed[*finger] = self.positions.clone();
            }
            self.fingers.typing.remove(&finger);
        }
        self.typing = !self.fingers.typing.is_empty();
        self.wait(20);
    }

    fn finger_down(&mut self, finger: usize, place: Place) {
        if self.fingers.down.contains_key(&finger) {
            return;
        }
        let Some(position) = self.find_place(place).filter(|position| self.is_on_screen(*position)) else { return };
        self.fingers.put_away |= self.is_on("Hide", position);
        self.fingers.landed[finger] = self.positions.clone();
        self.send_touch(finger, TouchPhase::Started, position);
    }

    fn finger_up(&mut self, finger: usize) {
        if let Some((_, position)) = self.fingers.down.get(&finger).copied() {
            self.send_touch(finger, TouchPhase::Ended, position);
        }
    }

    pub fn lift_all(&mut self) {
        while let Some(finger) = self.fingers.down.keys().next().copied() {
            self.finger_up(finger);
        }
    }

    pub fn touch(&mut self, act: Act) {
        match act {
            Act::Down(finger, place) => self.finger_down(finger, place),
            Act::Up(finger) => self.finger_up(finger),
            Act::Slide(finger, (x, y)) => {
                let Some((_, from)) = self.fingers.down.get(&finger).copied() else { return };
                for part in 1..=4 {
                    let part = part as f32 / 4.0;
                    // The panel ends where the screen does.
                    let x = (from.x + x as f32 * part).clamp(0.0, self.screen.0 - 1.0);
                    let y = (from.y + y as f32 * part).clamp(0.0, self.screen.1 - 1.0);
                    self.send_touch(finger, TouchPhase::Moved, LogicalPosition::new(x, y));
                }
            }
            Act::Tap(finger, place) => {
                if !self.fingers.down.contains_key(&finger) {
                    self.finger_down(finger, place);
                    self.wait(40);
                    self.finger_up(finger);
                }
            }
            Act::Cancel => {
                // Slint takes the first one for all of them.
                self.fingers.slid_off = true;
                while let Some((finger, (_, position))) = self.fingers.down.iter().next().map(|(f, p)| (*f, *p)) {
                    self.send_touch(finger, TouchPhase::Cancelled, position);
                }
            }
            Act::Grab(edges) => {
                let Some((id, _)) = self.fingers.pressed.filter(|_| self.fingers.dragging.is_none()) else { return };
                let toplevel = self.get(id).unwrap();
                if self.fingers.grabbed || (edges != 0 && self.fills(&toplevel)) {
                    return;
                }
                self.fingers.grabbed = true;
                self.resized_from = (toplevel.width, toplevel.height);
                self.change(id, |toplevel| {
                    (toplevel.moving, toplevel.resizing, toplevel.resize_edges) = (edges == 0, edges != 0, edges);
                });
            }
            Act::Drag => {
                // Windows of input methods go with their client, whatever is dragged.
                let from = self.fingers.pressed.and_then(|(id, _)| self.get(id));
                if from.is_some_and(|from| !from.input_method)
                    && !self.fingers.grabbed
                    && self.fingers.dragging.is_none()
                {
                    self.fingers.dragging = Some(self.keyboard_top().is_some());
                    self.tell_drag();
                    self.ui.global::<WaylandCompositor>().set_drag_active(true);
                }
            }
            Act::FieldHere => {
                let Some(active) = self.active().filter(|active| self.pointer == Some(active.id)) else { return };
                let (x, y) = self.fingers.pointer;
                if (0.0..active.width).contains(&x) && (0.0..active.height).contains(&y) {
                    self.client(active.id).unwrap().field = Some((x, (y - CURSOR_HEIGHT / 2.0).max(0.0)));
                }
            }
            Act::Look => {
                self.lift_all();
                let quiet = self.now >= self.fingers.busy + 1500 && self.now >= self.fingers.placed_anew;
                self.wait(1000);
                if quiet {
                    self.check_soon();
                }
            }
        }
    }

    pub fn note_asked(&mut self, id: i32, height: f32) {
        self.fingers.asked.insert(id, height);
    }

    /// Another window is the active one.
    pub fn activation_changed(&mut self) {
        self.fingers.resized = None;
    }

    /// The window stays where a resize left it, wherever its text cursor is said to be.
    pub fn is_cursor_doubted(&self, id: i32) -> bool {
        self.fingers.resized == Some(id)
    }

    // What the launcher tells the compositor.

    fn tell_drag(&mut self) {
        if let Some((left, top)) = self.pointer.and_then(|id| self.positions.get(&id)) {
            let global = self.ui.global::<WaylandCompositor>();
            global.set_drag_x(left + self.fingers.pointer.0);
            global.set_drag_y(top + self.fingers.pointer.1);
        }
    }

    pub fn pointer_moved(&mut self, id: i32, x: f32, y: f32) {
        self.pointer = Some(id);
        self.fingers.pointer = (x, y);
        if self.fingers.dragging.is_some() {
            self.tell_drag();
        }
    }

    /// The pointer is where that is on the screen, if the window is here.
    fn points_at(&self, window: (f32, f32), finger: &LogicalPosition) -> bool {
        let (x, y) = self.fingers.pointer;
        (window.0 + x - finger.x).abs() <= 1.0 && (window.1 + y - finger.y).abs() <= 1.0
    }

    /// A button changed that was not that way before.
    pub fn button_changed(&mut self, button: i32, pressed: bool) {
        if pressed {
            // Without a pointer it is to close a menu.
            let Some(id) = self.pointer.filter(|_| !self.fingers.seen.is_empty()) else { return };
            let before = self.fingers.before.get(&id).copied().unwrap_or_default();
            let seen = &self.fingers.seen;
            // While fingers scroll, a tap goes to what the finger landed on, wherever that is by now.
            let on_landing = |(finger, began, _): &&(usize, LogicalPosition, LogicalPosition)| {
                self.fingers.landed[*finger].get(&id).is_some_and(|window| self.points_at(*window, began))
            };
            let presser = seen.iter().find(|(_, _, at)| self.points_at(before, at)).or(seen.iter().find(on_landing));
            // The window may just have gone to another place, which the launcher tells after this.
            let doubted = presser.is_none().then_some(id);
            self.fingers.presser = presser.unwrap_or(&seen[0]).0;
            self.fingers.doubted = doubted;
            self.fingers.resized = None;
            // With other buttons, and where taps are told late, the press is over at once.
            if button == LEFT && !self.fingers.down.is_empty() {
                self.fingers.pressed = Some((id, before));
                self.fingers.slid_off = false;
            }
        } else if button == LEFT {
            self.end_press();
        }
    }

    /// The compositor ends what goes on with the press as well.
    pub fn end_press(&mut self) {
        let Some((id, _)) = self.fingers.pressed.take() else { return };
        if std::mem::take(&mut self.fingers.grabbed) {
            self.moved = true;
            self.fingers.resized = Some(id);
            self.change(id, |toplevel| (toplevel.moving, toplevel.resizing) = (false, false));
            // The edges outlast that until the client has drawn in the last size.
            self.calls.borrow_mut().push(Box::new(move |world| {
                world.change(id, |toplevel| toplevel.resize_edges = 0);
            }));
        }
        if self.fingers.dragging.take().is_some() {
            self.ui.global::<WaylandCompositor>().set_drag_active(false);
        }
    }

    /// Something is dragged out of this window: here it stays until that is over.
    pub fn is_dragged_from(&self, id: i32) -> bool {
        self.fingers.dragging.is_some() && self.fingers.pressed.is_some_and(|(pressed, _)| pressed == id)
    }

    // The rules.

    /// The finger that pressed this window is still on it to the eye. When a second finger lands or lifts, Slint
    /// looks again at what is below the first: that can be another window by then, the keyboard that came up, or
    /// what was behind a menu that the press closed. The press then ends without a click.
    fn is_over(&self, id: i32, place: (f32, f32), at: LogicalPosition) -> bool {
        let is_there = self.get(id).is_some_and(|toplevel| self.is_shown(&toplevel));
        if !self.fingers.paired || !is_there {
            return is_there;
        }
        let covers = |toplevel: &WaylandToplevel, (left, top): (f32, f32)| {
            // A press on the title bar of the window itself is not the client's.
            let has_bar = toplevel.id != id && toplevel.server_decorated && self.floats(toplevel);
            let above = if has_bar { BAR } else { 0.0 };
            self.is_shown(toplevel)
                && (left..left + toplevel.width).contains(&at.x)
                && (top - above..top + toplevel.height).contains(&at.y)
        };
        let Some(toplevel) = self.get(id) else { return false };
        let above = |other: &WaylandToplevel| {
            self.stacking.get(&other.id) > self.stacking.get(&id) && covers(other, self.positions[&other.id])
        };
        let beside = self.fills(&toplevel) && (at.x < BESIDE_LIST || (self.ui.get_fill_mode() && at.y < TABS));
        // What the keyboard has covered stays cut off until the finger is lifted.
        let on_keyboard = self.on_keyboard(at) || self.fingers.typing.contains(&self.fingers.presser);
        let keys = ["Keyboard", "Scroll", "Right click"].iter().any(|label| self.is_on(label, at));
        let has_bar = toplevel.server_decorated && toplevel.maximized && !self.ui.get_fill_mode();
        let on_bar = (has_bar || toplevel.fullscreen) && at.y < BAR;
        covers(&toplevel, place)
            && !beside
            && !on_bar
            && !keys
            && !on_keyboard
            && !self.toplevels.iter().any(|it| above(&it))
    }

    fn note_slid_off(&mut self) {
        let Some((id, before)) = self.fingers.pressed else { return };
        let on = |(_, at): &(LogicalPosition, LogicalPosition)| self.is_over(id, before, *at);
        self.fingers.slid_off |= !self.fingers.down.get(&self.fingers.presser).is_some_and(on);
    }

    /// It is to be seen, or parts of it.
    fn is_shown(&self, toplevel: &WaylandToplevel) -> bool {
        !toplevel.minimized && (toplevel.activated || toplevel.input_method || !self.ui.get_fill_mode())
    }

    /// What holds at any time, once Slint and the launcher have settled.
    pub fn check_fingers(&mut self) {
        if self.fingers.lifted.is_none() && self.fingers.down.is_empty() {
            return;
        }
        let fill_mode = self.ui.get_fill_mode();
        if fill_mode != self.fingers.filled {
            self.fingers.filled = fill_mode;
            self.place_anew();
            self.fingers.busy = self.now;
        }
        let doubted = self.fingers.doubted.take().filter(|_| self.now >= self.fingers.placed_anew);
        if let Some((id, place)) = doubted.and_then(|id| Some((id, *self.positions.get(&id)?))) {
            let (at, seen) = (self.fingers.pointer, &self.fingers.seen);
            let is_there = seen.iter().any(|(_, _, finger)| self.points_at(place, finger));
            assert!(is_there, "phantom: {id}, at {place:?}, is pressed at {at:?}, the fingers are at {seen:?}");
        }
        if let Some((id, before)) = self.fingers.pressed {
            let place = self.positions.get(&id).copied().unwrap_or(before);
            let may_move = self.fingers.grabbed || self.fingers.dragging.is_some();
            if may_move || self.now < self.fingers.placed_anew {
                self.fingers.pressed = Some((id, place));
            } else {
                self.note_slid_off();
                let far = (place.0 - before.0).abs().max((place.1 - before.1).abs());
                let moved = far > 1.0 && !self.fingers.slid_off;
                assert!(!moved, "moved: {id} went from {before:?} to {place:?} under the finger");
            }
        }
        if self.fingers.dragging == Some(false) {
            assert!(self.keyboard_top().is_none(), "drag: the keyboard appears during a drag");
        }
        let over = self.fingers.lifted.is_some_and(|lifted| self.now >= lifted + LET_GO);
        if self.fingers.down.is_empty() && over {
            assert!(self.buttons.is_empty(), "stuck: the buttons {:?} without a finger", self.buttons);
            assert!(self.pointer.is_none(), "stuck: the pointer on {:?} without a finger", self.pointer);
        }
    }

    /// What holds a moment after all fingers were lifted.
    fn check_soon(&mut self) {
        let Some(active) = self.active() else { return };
        let has_popup = self.toplevels.iter().any(|toplevel| toplevel.views.row_count() > 1);
        let global = self.ui.global::<WaylandCompositor>();
        let wanted = global.get_text_input_active() && !global.get_input_method_connected() && !has_popup;
        let shown = self.keyboard_top().is_some();
        self.fingers.put_away &= !shown;
        assert!(shown || !wanted || self.fingers.put_away, "late: no keyboard for the text field of {}", active.id);
        self.check_field(&active, has_popup);
        self.check_size(&active, has_popup);
    }

    /// What waited for a menu to close and for the finger to be lifted has been done.
    fn check_size(&self, active: &WaylandToplevel, has_popup: bool) {
        if has_popup || active.input_method || !self.fills(active) || self.keyboard_top().is_some() {
            return;
        }
        let Some(asked) = self.fingers.asked.get(&active.id) else { return };
        let above = match self.ui.get_fill_mode() {
            true => TABS,
            false if active.fullscreen || active.server_decorated => BAR,
            false => 0.0,
        };
        let whole = self.screen.1 - above;
        assert!((asked - whole).abs() <= 1.0, "size: {} was asked for a height of {asked}, not {whole}", active.id);
    }
}
