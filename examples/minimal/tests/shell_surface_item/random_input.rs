//! Random input for `ShellSurfaceItem`, for what no hand-written test thought of: a mouse or two
//! fingers, keys, what clients and the UI do meanwhile, and time that goes by. After every operation
//! what the items told is compared with what they should have, and once all is let go of, a click, a
//! key and a tap are tried on the windows. A seed means the same only as long as this file stays the
//! same.
//!
//! By itself this runs the first `SEEDS` seeds. `RANDOM_INPUT_SEED=1000` starts at another one, and
//! with `RANDOM_INPUT_SECONDS=600` it runs one after the other for that long. A failure prints a
//! reduced list of operations that still fails, and its seed, which `RANDOM_INPUT_SEED` runs first.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use super::*;

/// How many seeds are run if no time is given.
const SEEDS: u64 = 1000;

/// How often an operation had to release the buttons of an item that is gone, to tell how much a search
/// has looked at that.
static LOST: AtomicU64 = AtomicU64::new(0);
/// The same for windows that went with the pointer on them: all, those that went while buttons were
/// down of which one had gone up, and those while another one had the pointer by what was told.
static LEFT_BEHIND: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// How often a row above others went, and how often one moved: all, those while a button or a finger was
/// down, those while a key was, and those of the item with the press or with the keyboard then.
static ROWS: [[AtomicU64; 4]; 2] = [const { [const { AtomicU64::new(0) }; 4] }; 2];

#[derive(Clone, Copy, Debug)]
enum Op {
    Move(f32, f32),
    Press(usize),
    Release(usize),
    Exit,
    Wheel,
    KeyDown(usize),
    KeyUp(usize),
    TouchDown(i32, f32, f32),
    TouchMove(i32, f32, f32),
    TouchUp(i32),
    TouchCancel,
    /// The client draws in another size, that of the window that is resized if there is one.
    Size(usize, f32, f32),
    Menu(usize, f32, f32),
    CloseMenu(usize),
    /// Something else than a click activates the toplevel.
    Activated(usize),
    FocusElsewhere,
    RemoveLast,
    /// The same for any row: those after it move up, with their items.
    Remove(usize),
    /// The toplevel gets another row, as from a `SortModel`, and with it another item. The same row stands
    /// for a UI that keeps the places of its windows itself: the new item is where the old one was.
    MoveRow(usize, usize),
    /// Items that are made from now on take the keyboard, which is what they do unless told otherwise.
    FocusOnCreate,
    /// The client that got the press asks to be moved, or resized by these edges.
    StartMove,
    StartResize(i32),
    /// The edges of a resize that is over do not count anymore.
    Settled,
    Drag(bool),
    Time(u64),
}
use Op::*;

const BUTTONS: [(PointerEventButton, i32); 3] =
    [(PointerEventButton::Left, LEFT), (PointerEventButton::Right, RIGHT), (PointerEventButton::Back, BACK)];

/// Keys, the last four of which are both keys of two modifiers.
fn key(index: usize) -> SharedString {
    let modifier = [KeyName::Control, KeyName::ControlR, KeyName::Shift, KeyName::ShiftR];
    if index == 0 {
        "a".into()
    } else {
        modifier[index - 1].into()
    }
}

/// What the client sees go down: both keys of a modifier are the same here.
fn kind(text: &str) -> usize {
    (0..5).find(|index| key(*index) == text).map_or(9, |index| index.div_ceil(2))
}

fn operations(seed: u64) -> Vec<Op> {
    // xorshift64*
    let mut state = seed.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut below = |end: i32| {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        ((state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) % end as u64) as i32
    };
    let touch = below(2) == 0;
    let count = 3 + below(30);
    let mut operation = || {
        // The windows are between 100, 50 and 900, 150 at first.
        let (x, y) = ((60 + below(880)) as f32, (20 + below(190)) as f32);
        let (row, button, finger) = (below(3) as usize, [0, 0, 0, 1, 2][below(5) as usize], below(2));
        match (below(100), touch) {
            (0..=20, true) => TouchDown(finger, x, y),
            (21..=35, true) => TouchMove(finger, x, y),
            (36..=52, true) => TouchUp(finger),
            (53..=54, true) => TouchCancel,
            (0..=18, false) => Move(x, y),
            (19..=35, false) => Press(button),
            (36..=51, false) => Release(button),
            (52..=53, false) => Exit,
            (54, false) => Wheel,
            (55..=60, _) => KeyDown(below(5) as usize),
            (61..=64, _) => KeyUp(below(5) as usize),
            (65..=66, _) => MoveRow(row, below(3) as usize),
            (67..=71, _) => Size(row, (100 + below(300)) as f32, (50 + below(100)) as f32),
            (72..=74, _) => Menu(row, (below(200) - 40) as f32, (below(120) - 40) as f32),
            (75, _) => CloseMenu(row),
            (76..=77, _) => Activated(row),
            (78, _) => FocusElsewhere,
            (79, _) => RemoveLast,
            (80..=81, _) => StartMove,
            (82..=87, _) => StartResize([1, 2, 4, 5, 6, 8, 9, 10][below(8) as usize]),
            (88..=89, _) => Settled,
            (90..=93, _) => Drag(below(3) > 0),
            (94, _) => RemoveLast,
            (95, _) => Remove(row),
            _ => Time([100, 500, 1200][below(3) as usize]),
        }
    };
    let mut list: Vec<Op> = (0..count).map(|_| operation()).collect();
    if below(2) == 0 {
        list.insert(0, FocusOnCreate);
    }
    list
}

struct World {
    fixture: Fixture,
    // What the devices do. The place is that of the mouse, or of the only finger.
    place: Option<(f32, f32)>,
    buttons: BTreeSet<usize>,
    fingers: BTreeMap<i32, (f32, f32)>,
    keys: BTreeSet<usize>,
    // What the compositor was told.
    down: BTreeSet<i32>,
    keys_down: BTreeSet<usize>,
    pointer: Option<(i32, f32, f32)>,
    /// The toplevel whose item told last that the pointer moved. That can be with a move or a resize,
    /// which leaves `pointer` where it was.
    on: Option<i32>,
    /// The toplevel of the first button that went down.
    pressed: i32,
    /// Where the last button went down, in the window and in the item.
    grip: ((f32, f32), (f32, f32)),
    active: i32,
    focus: i32,
    at: BTreeMap<i32, (f32, f32)>,
    /// Where the items should be.
    expected: BTreeMap<i32, (f32, f32)>,
    /// Toplevels whose items have moved themselves, and stay there when their row becomes another one.
    placed: BTreeSet<i32>,
    /// One of several buttons went up, with which Slint stops to follow the pointer.
    let_go: bool,
    /// The release for a second finger can be held back.
    held: bool,
    /// The finger of the press, if a second one landed just before.
    first: Option<i32>,
    /// Something was dragged since the left button went down.
    dragged: bool,
    /// The toplevel whose item got the last press.
    last_press: i32,
    /// Slint follows the pointer for that item, from the press to the first release.
    followed: bool,
    /// Buttons were down when it got a release: `ButtonsDown.adrift`.
    adrift: bool,
    /// Buttons that were down when the item with the press went, which only another item can release.
    orphaned: BTreeSet<i32>,
    /// Toplevels that got another item while buttons were down, which has not got a press since. Which item
    /// got the last press does not tell: the window that is moved or resized is that of the first one.
    renewed: BTreeSet<i32>,
    /// A drag ended while buttons were down, after which the compositor lets no client move or resize
    /// its window, or drag, until they are up.
    given_up: bool,
    /// Toplevels that were removed.
    gone: BTreeSet<i32>,
    /// A finger was lifted and the pointer has not left yet: how many milliseconds later it has to.
    leaving: Option<u64>,
    /// How often the pointer was told to have left.
    left: usize,
    /// The item with the pointer was made anew, and no item has told of the pointer since. A fault of the
    /// item: if the pointer then goes to where no item is, or the finger is lifted, nobody tells that it
    /// left. So that is not asked for, until an item tells of the pointer again.
    unwatched: bool,
}

/// The input area is the window with its popups.
fn show(toplevel: &mut WaylandToplevel, menu: Option<WaylandView>) {
    let mut views = vec![view(0.0, 0.0, toplevel.width, toplevel.height, false)];
    views.extend(menu);
    let edge = |of: fn(&WaylandView) -> f32| views.iter().map(of).fold(0.0, f32::max);
    let (right, bottom) = (edge(|view| view.x + view.width), edge(|view| view.y + view.height));
    toplevel.input_x = views.iter().map(|view| view.x).fold(0.0, f32::min);
    toplevel.input_y = views.iter().map(|view| view.y).fold(0.0, f32::min);
    (toplevel.input_width, toplevel.input_height) = (right - toplevel.input_x, bottom - toplevel.input_y);
    toplevel.views = ModelRc::new(VecModel::from(views));
}

impl World {
    fn new() -> Self {
        let fixture = Fixture::created(vec![toplevel(1), toplevel(2), toplevel(3)], |_| ());
        // As the compositor does, the stand-in says who is activated while it is asked to activate.
        let ui = fixture.ui.as_weak();
        let calls = fixture.calls.clone();
        fixture.ui.global::<WaylandCompositor>().on_activate(move |id| {
            calls.borrow_mut().push(Activate(id));
            let toplevels = ui.unwrap().global::<WaylandCompositor>().get_toplevels();
            for row in 0..toplevels.row_count() {
                let mut toplevel = toplevels.row_data(row).unwrap();
                if toplevel.activated != (toplevel.id == id) {
                    toplevel.activated = toplevel.id == id;
                    toplevels.set_row_data(row, toplevel);
                }
            }
        });
        // As the compositor does, it ends a move, a resize or a drag with the last button, while it is
        // told: an item can go on with the same event.
        let ui = fixture.ui.as_weak();
        let calls = fixture.calls.clone();
        let down = RefCell::new(BTreeSet::new());
        fixture.ui.global::<WaylandCompositor>().on_pointer_button(move |button, pressed| {
            calls.borrow_mut().push(PointerButton(button, pressed));
            let mut down = down.borrow_mut();
            if pressed {
                down.insert(button);
            } else if down.remove(&button) && down.is_empty() {
                let ui = ui.unwrap();
                let global = ui.global::<WaylandCompositor>();
                let toplevels = global.get_toplevels();
                for row in 0..toplevels.row_count() {
                    let mut toplevel = toplevels.row_data(row).unwrap();
                    if toplevel.moving || toplevel.resizing {
                        (toplevel.moving, toplevel.resizing) = (false, false);
                        toplevels.set_row_data(row, toplevel);
                    }
                }
                global.set_drag_active(false);
            }
        });
        // The modifiers are those of the backend, which outlives the sequence before.
        (1..5).for_each(|index| fixture.key(&key(index), false));
        fixture.take();
        let at: BTreeMap<i32, (f32, f32)> = (1..4).map(|id| (id, (300.0 * id as f32 - 200.0, 50.0))).collect();
        World {
            fixture,
            place: None,
            buttons: BTreeSet::new(),
            fingers: BTreeMap::new(),
            keys: BTreeSet::new(),
            down: BTreeSet::new(),
            keys_down: BTreeSet::new(),
            pointer: None,
            leaving: None,
            left: 0,
            unwatched: false,
            on: None,
            pressed: 0,
            grip: Default::default(),
            active: 0,
            focus: 0,
            expected: at.clone(),
            placed: BTreeSet::new(),
            at,
            let_go: false,
            held: false,
            first: None,
            dragged: false,
            last_press: 0,
            followed: false,
            adrift: false,
            orphaned: BTreeSet::new(),
            renewed: BTreeSet::new(),
            given_up: false,
            gone: BTreeSet::new(),
        }
    }

    fn rows(&self) -> Vec<WaylandToplevel> {
        self.fixture.toplevels.iter().collect()
    }

    fn change_all(&self, change: impl Fn(&mut WaylandToplevel)) {
        (0..self.fixture.toplevels.row_count()).for_each(|row| self.fixture.change(row, &change));
    }

    /// The toplevel at a place, and the place in it. Later ones are above.
    fn hit(&self, place: (f32, f32)) -> Option<(i32, f32, f32)> {
        self.rows().iter().rev().find_map(|toplevel| {
            let at = self.at[&toplevel.id];
            let (x, y) = (place.0 - at.0, place.1 - at.1);
            let (right, bottom) = (toplevel.input_x + toplevel.input_width, toplevel.input_y + toplevel.input_height);
            (x >= toplevel.input_x && x < right && y >= toplevel.input_y && y < bottom).then_some((toplevel.id, x, y))
        })
    }

    /// Does an operation, unless it makes no sense now.
    fn apply(&mut self, op: Op) -> bool {
        let count = self.fixture.toplevels.row_count();
        let fixture = &self.fixture;
        let global = fixture.ui.global::<WaylandCompositor>();
        let position = |(x, y)| LogicalPosition::new(x, y);
        let busy = self.rows().iter().any(|toplevel| toplevel.moving || toplevel.resizing);
        match op {
            Move(x, y) => {
                self.place = Some((x, y));
                fixture.send(WindowEvent::PointerMoved { position: position((x, y)) });
            }
            Press(button) => {
                let Some(place) = self.place.filter(|_| !self.buttons.contains(&button)) else { return false };
                self.buttons.insert(button);
                fixture.press((0.0, 0.0), place.0, place.1, BUTTONS[button].0);
            }
            Release(button) => {
                if !self.buttons.remove(&button) {
                    return false;
                }
                let place = self.place.unwrap_or((-1.0, -1.0));
                fixture.release((0.0, 0.0), place.0, place.1, BUTTONS[button].0);
            }
            Exit => {
                self.place = None;
                fixture.send(WindowEvent::PointerExited);
            }
            Wheel => {
                let Some(place) = self.place else { return false };
                fixture.send(WindowEvent::PointerScrolled { position: position(place), delta_x: 3.0, delta_y: 60.0 });
            }
            KeyDown(index) if self.keys.insert(index) => fixture.key(&key(index), true),
            KeyUp(index) if self.keys.remove(&index) => fixture.key(&key(index), false),
            TouchDown(finger, x, y) if !self.fingers.contains_key(&finger) => {
                self.fingers.insert(finger, (x, y));
                fixture.touch(finger, TouchPhase::Started, (0.0, 0.0), x, y);
            }
            TouchMove(finger, x, y) if self.fingers.contains_key(&finger) => {
                self.fingers.insert(finger, (x, y));
                fixture.touch(finger, TouchPhase::Moved, (0.0, 0.0), x, y);
            }
            TouchUp(finger) => {
                let Some((x, y)) = self.fingers.remove(&finger) else { return false };
                fixture.touch(finger, TouchPhase::Ended, (0.0, 0.0), x, y);
            }
            TouchCancel => {
                for (finger, (x, y)) in std::mem::take(&mut self.fingers) {
                    fixture.touch(finger, TouchPhase::Cancelled, (0.0, 0.0), x, y);
                }
            }
            Size(row, width, height) if row < count => {
                let row = self.rows().iter().position(|toplevel| toplevel.resizing).unwrap_or(row);
                let before = fixture.toplevels.row_data(row).unwrap();
                let menu = before.views.iter().nth(1);
                fixture.change(row, |toplevel| {
                    (toplevel.width, toplevel.height) = (width, height);
                    show(toplevel, menu);
                });
                // The corner opposite to the one that is dragged stays.
                let expected = self.expected.get_mut(&before.id).unwrap();
                expected.0 += if before.resize_edges & 4 != 0 { before.width - width } else { 0.0 };
                expected.1 += if before.resize_edges & 1 != 0 { before.height - height } else { 0.0 };
            }
            Menu(row, x, y) if row < count => {
                fixture.change(row, |toplevel| show(toplevel, Some(view(x, y, 90.0, 60.0, true))));
            }
            CloseMenu(row) if row < count => fixture.change(row, |toplevel| show(toplevel, None)),
            Activated(row) if row < count => {
                let id = fixture.toplevels.row_data(row).unwrap().id;
                if self.active != id {
                    self.change_all(|toplevel| toplevel.activated = toplevel.id == id);
                    (self.active, self.focus) = (id, id);
                }
            }
            FocusElsewhere => fixture.ui.invoke_focus_elsewhere(),
            // The compositor releases what was pressed in a window that goes. The stand-in does not, as for
            // an item that goes while its toplevel stays: the other items have to.
            RemoveLast | Remove(_) if count > 1 && !matches!(op, Remove(row) if row >= count) => {
                let row = if let Remove(row) = op { row } else { count - 1 };
                let id = fixture.toplevels.row_data(row).unwrap().id;
                if row < count - 1 {
                    self.count_row(0, id);
                }
                self.fixture.toplevels.remove(row);
                self.gone.insert(id);
                self.lose_item(id);
                self.pointer = self.pointer.filter(|(on, ..)| *on != id);
                if self.active == id {
                    (self.active, self.focus) = (0, 0);
                    self.keys_down.clear();
                }
            }
            MoveRow(from, to) if from.max(to) < count => {
                let id = fixture.toplevels.row_data(from).unwrap().id;
                // Left out for faults of the item. Nobody releases the keys that are down when the item with
                // the keyboard is made anew, unless the new one takes the keyboard.
                if self.focus == id && !self.keys_down.is_empty() && !fixture.ui.get_focus_on_create() {
                    return false;
                }
                // And while a button is adrift: if the item with the pointer is made anew, the button stays
                // down when the pointer goes to where no item is. That of a window that is moved or resized
                // takes its corner, or that of the UI, for the place that was pressed, so the window jumps,
                // also while a press is held back for a second finger, and once a button is adrift that went
                // down in another window, which Slint follows the pointer for until then.
                let grips = self.rows()[from].moving || self.rows()[from].resizing;
                let adrift = self.adrift && !self.down.is_empty();
                let elsewhere = self.followed && self.last_press != id;
                if (self.on == Some(id) || grips) && adrift || grips && (self.held || elsewhere) {
                    return false;
                }
                self.count_row(1, id);
                let toplevel = self.fixture.toplevels.remove(from);
                self.fixture.toplevels.insert(to, toplevel);
                self.lose_item(id);
                if !self.down.is_empty() {
                    self.renewed.insert(id);
                }
                // The new item has the keyboard once it asks for it.
                if self.focus == id {
                    self.focus = 0;
                }
                self.unwatched |= self.on == Some(id);
            }
            FocusOnCreate => fixture.ui.set_focus_on_create(true),
            StartMove | StartResize(_)
                if !self.down.is_empty()
                    && self.has_press()
                    && !self.given_up
                    && !busy
                    && !global.get_drag_active()
                    && self.rows().iter().any(|toplevel| toplevel.id == self.pressed) =>
            {
                let row = self.rows().iter().position(|toplevel| toplevel.id == self.pressed).unwrap();
                fixture.change(row, |toplevel| match op {
                    StartResize(edges) => (toplevel.resizing, toplevel.resize_edges) = (true, edges),
                    _ => (toplevel.moving, toplevel.resize_edges) = (true, 0),
                });
            }
            Settled if !busy => self.change_all(|toplevel| toplevel.resize_edges = 0),
            // Left out for a fault of the item, which needs no row that moves: when a drag from a window that
            // is gone is given up while another button is down in a window that is there, the button of the
            // drag stays down after that one went up, until the pointer leaves the windows.
            Drag(false) if global.get_drag_active() && !self.orphaned.is_empty() && self.followed => return false,
            // A client whose window is gone starts none.
            Drag(active) if !busy && (!active || !self.down.is_empty() && !self.given_up && self.has_press()) => {
                self.given_up |= !active && global.get_drag_active() && !self.down.is_empty();
                global.set_drag_active(active);
                self.dragged |= active;
            }
            Time(milliseconds) => mock_elapsed_time(Duration::from_millis(milliseconds)),
            _ => return false,
        }
        true
    }

    /// The item of this toplevel is gone, and with it what it knew of the press. The other items are
    /// where their row has them, except those that have moved themselves.
    fn lose_item(&mut self, id: i32) {
        if id == self.last_press {
            self.orphaned.extend(&self.down);
            self.followed = false;
        }
        self.placed.remove(&id);
        for (row, toplevel) in self.rows().iter().enumerate() {
            if !self.placed.contains(&toplevel.id) {
                self.expected.insert(toplevel.id, (100.0 + 300.0 * row as f32, 50.0));
            }
        }
    }

    /// A client can ask for something with the press: its window is there, if maybe with another item.
    /// That is left out where such an item would have the window jump, see `MoveRow`.
    fn has_press(&self) -> bool {
        let jumps = self.renewed.contains(&self.pressed) && (self.adrift || self.held || self.followed);
        !jumps && (self.orphaned.is_empty() || self.followed || !self.gone.contains(&self.pressed))
    }

    fn count_row(&self, kind: usize, id: i32) {
        let (button, key) = (!self.down.is_empty() || !self.fingers.is_empty(), !self.keys_down.is_empty());
        let own = !self.down.is_empty() && self.last_press == id || key && self.focus == id;
        for (count, counts) in ROWS[kind].iter().zip([true, button, key, own]) {
            count.fetch_add(counts as u64, Ordering::Relaxed);
        }
    }

    /// Leaves out the press of a finger that is told again after a second one, as the compositor ignores
    /// it while the button is down. After a drag it might not, so there it stays, and is an error.
    fn without_repeated_press(&self, calls: Vec<Call>) -> Vec<Call> {
        let mut down = self.down.contains(&LEFT);
        let mut kept: Vec<Call> = vec![];
        for call in calls {
            if call == PointerButton(LEFT, true) {
                if down && self.held && !self.dragged && matches!(kept.last(), Some(PointerMoved(..))) {
                    continue;
                }
                down = true;
            } else if call == PointerButton(LEFT, false) {
                down = false;
            }
            kept.push(call);
        }
        kept
    }

    /// Takes note of what was told, and answers it as the compositor would.
    fn listen(&mut self, calls: &[Call]) -> Result<(), String> {
        for (index, call) in calls.iter().enumerate() {
            match *call {
                // A press that is held back ends away from its window, also if that is gone: beyond the
                // top left of where it took the pointer, menus included.
                PointerMoved(id, x, y)
                    if x < 0.0
                        && y < 0.0
                        && self.gone.contains(&id)
                        && calls.get(index + 1) == Some(&PointerButton(LEFT, false)) => {}
                PointerMoved(id, ..) | Activate(id) if !self.rows().iter().any(|toplevel| toplevel.id == id) => {
                    return Err(format!("for a toplevel that is not there: {call:?}"));
                }
                Activate(id) => {
                    if self.active != id {
                        // Keys that are down go up.
                        self.keys_down.clear();
                    }
                    (self.active, self.focus) = (id, id);
                }
                PointerMoved(id, x, y) => {
                    (self.pointer, self.on, self.unwatched) = (Some((id, x, y)), Some(id), false);
                    self.leaving = None;
                }
                PointerLeft => {
                    (self.pointer, self.on, self.unwatched) = (None, None, false);
                    self.leaving = None;
                    self.left += 1;
                }
                PointerButton(button, true) => {
                    let Some((id, x, y)) = self.pointer else { return Err("a press without a pointer".into()) };
                    if !matches!(calls[..index].last(), Some(PointerMoved(..))) || !self.down.insert(button) {
                        return Err(format!("the press of {button}"));
                    }
                    self.dragged &= button != LEFT;
                    if self.down.len() == 1 {
                        self.pressed = id;
                    }
                    if !self.rows().iter().any(|toplevel| toplevel.moving || toplevel.resizing) {
                        self.grip = ((self.at[&id].0 + x, self.at[&id].1 + y), (x, y));
                    }
                }
                PointerButton(button, false) => {
                    if !self.down.remove(&button) {
                        return Err(format!("the release of {button}, which is up"));
                    }
                }
                Key(ref text, pressed) => {
                    let _ =
                        if pressed { self.keys_down.insert(kind(text)) } else { self.keys_down.remove(&kind(text)) };
                }
                KeysReleased => {
                    self.keys_down.clear();
                    self.focus = 0;
                }
                ItemMoved(id, x, y) => {
                    self.at.insert(id, (x, y));
                }
                Dragged(id, ..) => {
                    self.placed.insert(id);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Does an operation and checks what must hold after it.
    fn step(&mut self, op: Op) -> Result<(), String> {
        let down = self.down.clone();
        let (focus, fingers, let_go, held) = (self.focus, self.fingers.len(), self.let_go, self.held);
        let (on, told_on, adrift) = (self.on, self.pointer.map(|(id, ..)| id), self.adrift && !down.is_empty());
        let idle = self.buttons.is_empty() && fingers == 0 && !held;
        let drag = self.fixture.ui.global::<WaylandCompositor>().get_drag_active();
        let gripped = self.rows().into_iter().find(|toplevel| toplevel.moving || toplevel.resizing);
        let place = match op {
            Move(x, y) | TouchDown(_, x, y) | TouchMove(_, x, y) => Some((x, y)),
            _ => self.place,
        };
        let hit = place.and_then(|place| self.hit(place));
        // After a drag was given up, the press is that of the item it was carried to.
        let (active, pressed) = (self.active, if self.given_up { self.last_press } else { self.pressed });
        let (orphaned, followed) = (!self.orphaned.is_empty(), self.followed);
        let renewed = gripped.as_ref().is_some_and(|gripped| self.renewed.contains(&gripped.id));
        // No item follows the press anymore, so the next one that the pointer moves or presses on
        // releases the buttons, unless one of them went up in the item that is gone.
        let lost = orphaned && !followed && !self.adrift && !held;
        // What brings such an event: Slint follows the wheel with a move. A release on an item that did
        // not get the press brings none.
        let reaches = hit.is_some()
            && match op {
                Move(..) | Press(_) | Wheel => true,
                TouchDown(..) => fingers == 0,
                TouchMove(..) => fingers == 1,
                _ => false,
            };
        if !self.apply(op) {
            return Ok(());
        }
        self.let_go = !self.buttons.is_empty() && (let_go || matches!(op, Release(_)));
        self.held = match op {
            TouchDown(..) => held || fingers == 1,
            Time(1200) => self.fingers.len() == 2,
            // During a drag, any item takes the finger of a press whose item is gone for a second one
            // when another finger lifts there, and holds the press back.
            TouchUp(_) if !self.orphaned.is_empty() && drag => true,
            _ => held,
        };
        let first = self.first.take();
        if let (TouchDown(finger, ..), false, true) = (op, held, fingers == 1 && gripped.is_none() && !down.is_empty())
        {
            self.first = Some(1 - finger);
        }
        let calls = self.without_repeated_press(self.fixture.take());
        let focused = matches!(op, Activated(_)).then_some(self.focus).filter(|_| self.active != active);
        let leaving = self.leaving;
        self.listen(&calls)?;
        // After a tap the pointer stays for the time of a double click, and no longer.
        if let (Time(passed), Some(left)) = (op, leaving) {
            if passed < left && calls.contains(&PointerLeft) {
                return Err(format!("left {} ms too early: {calls:?}", left - passed));
            } else if passed >= left && self.pointer.is_some() {
                return Err(format!("the pointer is there {passed} ms after a tap: {calls:?}"));
            }
            self.leaving = self.leaving.map(|left| left.saturating_sub(passed));
        }
        if matches!(op, TouchUp(_) | TouchCancel) && self.fingers.is_empty() && self.down.is_empty() {
            self.leaving = self.pointer.filter(|_| !self.unwatched).map(|_| 500);
        }
        // Slint follows a release and the wheel with a motion as well.
        if matches!(op, Move(..) | Release(_) | Wheel | TouchDown(..) | TouchMove(..) | TouchUp(_)) {
            // An item that is moved tells nothing else.
            let moved = calls.iter().rev().find_map(|call| match *call {
                PointerMoved(id, ..) | ResizeDragged(id, ..) | Dragged(id, ..) => Some(id),
                _ => None,
            });
            self.on = self.on.and(moved).or(self.on);
        }
        // Which item Slint follows the pointer for. A second finger has it release the first one.
        if matches!(op, Release(_) | TouchUp(_) | TouchCancel | Exit) || matches!(op, TouchDown(..) if fingers == 1) {
            if followed {
                self.adrift = !self.down.is_empty();
            }
            self.followed = false;
        }
        // Of a press, the item tells with `pressed`, except when a press that was held back goes on.
        let goes_on = held
            && matches!(op, TouchDown(..) | TouchUp(_))
            && !calls.iter().any(|call| matches!(call, PointerButton(..)));
        let press = calls.iter().rev().find_map(|call| match *call {
            Pressed(id) => Some(id),
            PointerMoved(id, ..) if goes_on => Some(id),
            _ => None,
        });
        if let Some(id) = press {
            (self.last_press, self.followed, self.adrift) = (id, true, false);
            self.renewed.remove(&id);
        }
        if self.down.is_empty() {
            self.renewed.clear();
        }
        self.given_up &= !self.down.is_empty();
        self.orphaned.retain(|button| self.down.contains(button) && !calls.contains(&PointerButton(*button, false)));
        // A second finger can bring the release of a lost press, after which the other has no press that
        // could go on.
        self.first = self.first.filter(|_| !self.down.is_empty());
        // Such an event releases the buttons before the item does anything else with it.
        let released = lost && reaches && !drag;
        // The one that is activated takes the focus from another.
        self.focus = focused.unwrap_or(self.focus);
        let told = |call: &Call| calls.contains(call);
        let told_buttons = calls.iter().any(|call| matches!(call, PointerButton(..)));
        let wrong = |what: &str| Err(format!("{what}: {calls:?}"));

        // A window that goes tells nothing, so the others say that the pointer has left it, and release
        // what is down if one of several buttons went up before. That gives up a drag, which otherwise
        // goes on without the window. A press that is held back has an end of its own.
        let is_gone = |id: &i32| self.gone.contains(id);
        let drags = self.fixture.ui.global::<WaylandCompositor>().get_drag_active();
        if self.on.as_ref().is_some_and(is_gone) && !held && !self.held && !drags {
            return wrong("the pointer is on a window that is gone");
        }
        if let (RemoveLast | Remove(_), false, Some(on)) = (op, held, on) {
            if !is_gone(&on) || drag && !adrift {
                if told_buttons || told(&PointerLeft) {
                    return wrong("another window went");
                }
            } else {
                let swapped = told_on.is_some_and(|id| id != on);
                for (count, counts) in LEFT_BEHIND.iter().zip([true, adrift, swapped]) {
                    count.fetch_add(counts as u64, Ordering::Relaxed);
                }
                if !told(&PointerLeft) || self.down != if adrift { BTreeSet::new() } else { down.clone() } {
                    return wrong("the window with the pointer went");
                }
                // Nothing is dropped.
                if drag
                    && calls.iter().find(|call| matches!(call, PointerLeft | PointerButton(..))) != Some(&PointerLeft)
                {
                    return wrong("dropped by a window that went");
                }
            }
        }

        // A toplevel that only gets another item keeps the pointer and its press.
        if let MoveRow(_, to) = op {
            let id = self.fixture.toplevels.row_data(to).unwrap().id;
            let takes = self.fixture.ui.get_focus_on_create();
            if told_buttons || told(&PointerLeft) || told(&Activate(id)) != takes || told(&KeysReleased) && !takes {
                return wrong("a row moved");
            }
        }
        // The new item of a window that is moved or resized knows nothing of the press, so it must not go by
        // it.
        let points = matches!(op, Move(..) | Press(_) | TouchDown(..) | TouchMove(..));
        if renewed && points && calls.iter().any(|call| matches!(call, Dragged(..) | ResizeDragged(..))) {
            return wrong("moved or resized by an item without the press");
        }

        // During a move, the place that was pressed stays below the pointer.
        let goes_up = matches!(op, Release(_) | TouchUp(_) | TouchCancel | Exit);
        // Once the item with the press has gone, what the windows were gripped by counts no more.
        let follows = !goes_up && !orphaned && !self.let_go && !held && self.fingers.len() < 2;
        if let (Some(gripped), Move(x, y) | TouchMove(_, x, y)) = (&gripped, op) {
            let (from, within) = self.grip;
            if gripped.moving && follows {
                self.expected.insert(gripped.id, (x - within.0, y - within.1));
            } else if gripped.resizing && follows && !told(&ResizeDragged(gripped.id, x - from.0, y - from.1)) {
                return wrong("resized by something else");
            }
        }
        // The request comes after the pointer has gone its way: it counts from the press.
        if matches!(op, StartMove | StartResize(_)) {
            let toplevel = self.rows().into_iter().find(|toplevel| toplevel.moving || toplevel.resizing);
            let toplevel = toplevel.expect("the request was made");
            let finger = self.fingers.values().next().copied();
            let ((from, within), place) = (self.grip, self.place.or(finger));
            // Whether the item still follows the press cannot be told from here in these.
            if self.let_go || held || self.fingers.len() > 1 || orphaned {
                self.expected.insert(toplevel.id, self.at[&toplevel.id]);
            } else if let Some((x, y)) = place.filter(|place| *place != from) {
                if toplevel.moving {
                    self.expected.insert(toplevel.id, (x - within.0, y - within.1));
                } else if !told(&ResizeDragged(toplevel.id, x - from.0, y - from.1)) {
                    return wrong("resized by something else");
                }
            } else if calls.iter().any(|call| matches!(call, ResizeDragged(..))) {
                return wrong("resized without having moved");
            }
        }
        for toplevel in self.rows() {
            if gripped.as_ref().is_some_and(|gripped| gripped.id == toplevel.id && !follows) {
                self.expected.insert(toplevel.id, self.at[&toplevel.id]);
            }
            if self.expected[&toplevel.id] != self.at[&toplevel.id] {
                return Err(format!("{} is at {:?}: {calls:?}", toplevel.id, self.at[&toplevel.id]));
            }
        }

        let keys: BTreeSet<usize> = self.keys.iter().map(|index| index.div_ceil(2)).collect();
        if !self.keys_down.is_subset(&keys) {
            return wrong("a key is still down");
        }
        // The keys go to the item that took the keyboard last, and to none once that is gone.
        if let KeyDown(index) = op {
            if self.keys_down.contains(&index.div_ceil(2)) != (self.focus != 0) {
                return wrong("a key for the wrong one");
            }
        }
        let clicked = calls.contains(&Pressed(self.focus)) && self.focus != focus;
        if clicked
            && keys.contains(&1) | keys.contains(&2)
            && !keys.iter().all(|kind| *kind == 0 || self.keys_down.contains(kind))
        {
            return wrong("a modifier is missing");
        }

        if lost && reaches && !drag {
            LOST.fetch_add(1, Ordering::Relaxed);
            // Before what the event tells by itself.
            let new = calls.iter().position(|call| matches!(call, PointerButton(_, true))).unwrap_or(calls.len());
            if !down.iter().all(|button| calls[..new].contains(&PointerButton(*button, false))) {
                return wrong("a button of an item that is gone stays down");
            }
        }
        // Of several buttons of which one went up, the others are released when the pointer leaves for
        // where there is no item. During a drag the pointer is taken away first, so nothing is dropped.
        let first_told = calls.iter().find(|call| matches!(call, PointerLeft | PointerButton(..)));
        let left_first = first_told == Some(&PointerLeft);
        // What is dragged out of a window that closes is not dropped by a motion.
        let moves = matches!(op, Move(..) | Wheel | KeyDown(_) | KeyUp(_));
        if orphaned && drag && !held && moves && self.down != down && !left_first {
            return wrong("dropped by a motion");
        }
        let left = orphaned && calls.contains(&PointerLeft) && matches!(op, Move(..)) && hit.is_none();

        match op {
            // Beside the windows, a mouse does not end the wait for another tap.
            Move(..) if idle && self.pointer != hit && (hit.is_some() || self.leaving.is_none() && !self.unwatched) => {
                return wrong("not where the pointer is")
            }
            Wheel if idle && hit.is_some() != told(&PointerScrolled(3.0, 60.0)) => return wrong("the wheel"),
            Press(button) if idle && hit.is_some() != told(&PointerButton(BUTTONS[button].1, true)) => {
                return wrong("no press");
            }
            // Without the item of the press, a release where no item is reaches none.
            Release(button) if !held && (!orphaned || hit.is_some()) && self.down.contains(&BUTTONS[button].1) => {
                return wrong("no release")
            }
            Move(..) | Wheel | KeyDown(_) | KeyUp(_) if !held && !let_go && !released && !left && self.down != down => {
                return wrong("a button without a cause");
            }
            Exit if !held
                && !let_go
                && gripped.is_none()
                && self.pointer.is_some()
                && self.leaving.is_none()
                && !self.unwatched =>
            {
                return wrong("the pointer is still there")
            }
            // A button of an item that is gone may be released by this.
            TouchDown(..)
                if fingers == 1
                    && !held
                    && gripped.is_none()
                    && told_buttons
                    && (!orphaned || calls.iter().any(|call| matches!(call, PointerButton(_, true)))) =>
            {
                return wrong("a click for a second finger");
            }
            TouchUp(finger) if first.is_some() => {
                // The press goes on if the second finger went up, or else ends, and a new one begins.
                let stays = self.fingers.values().next().and_then(|place| self.hit(*place));
                let goes_on = first != Some(finger) && stays.is_some_and(|(id, ..)| drag || id == pressed);
                if stays.is_some() && (told_buttons == goes_on || self.pointer != stays) {
                    return wrong("the other finger");
                }
            }
            TouchDown(..) | TouchMove(..)
                if self.pointer.is_some()
                    && told_buttons
                    && !self.fixture.ui.global::<WaylandCompositor>().get_pointer_is_finger() =>
            {
                return wrong("a mouse for a finger");
            }
            _ => {}
        }
        // What ends a press that nobody ended is neither a click nor a drop.
        if let (Time(_), Some(index)) = (op, calls.iter().position(|call| *call == PointerButton(LEFT, false))) {
            let before = calls[..index].last();
            let harmless = match before {
                Some(&PointerMoved(id, x, y)) => {
                    !self.rows().iter().filter(|toplevel| toplevel.id == id).any(|toplevel| {
                        let over = |view: &WaylandView| {
                            x >= view.x && x < view.x + view.width && y >= view.y && y < view.y + view.height
                        };
                        let views: Vec<_> = toplevel.views.iter().collect();
                        over(views.last().unwrap())
                    })
                }
                _ => before == Some(&PointerLeft),
            };
            if !harmless || (drag && before != Some(&PointerLeft)) {
                return wrong("a click nobody made");
            }
        }
        Ok(())
    }

    /// Buttons of an item that went can still be down when all are let go of, as nothing came to
    /// another item since. A motion brings their release, or during a drag a press of one of them.
    fn come_back(&mut self, list: &[Op]) -> Result<(), String> {
        if self.orphaned.is_empty() {
            return Ok(());
        }
        let place = self.rows().iter().find_map(|toplevel| {
            let at = self.at[&toplevel.id];
            let (x, y) = (at.0 + 20.0, at.1 + 20.0);
            let reached = self.hit((x, y)).is_some() && (0.0..1000.0).contains(&x) && (0.0..600.0).contains(&y);
            reached.then_some((x, y))
        });
        // Items can be where the pointer does not get to.
        let Some((x, y)) = place else {
            self.down.clear();
            return Ok(());
        };
        if list.iter().any(|op| matches!(op, TouchDown(..))) {
            return [TouchDown(0, x, y), TouchUp(0)].into_iter().try_for_each(|op| self.step(op));
        }
        let drag = self.fixture.ui.global::<WaylandCompositor>().get_drag_active();
        let button = BUTTONS.iter().position(|(_, code)| self.orphaned.contains(code));
        match button {
            Some(button) if drag => {
                [Move(x, y), Press(button), Release(button)].into_iter().try_for_each(|op| self.step(op))
            }
            _ => self.step(Move(x, y)),
        }
    }

    fn run(&mut self, list: &[Op]) -> Result<(), String> {
        list.iter().try_for_each(|op| self.step(*op))?;
        // Everything is let go of.
        let fingers: Vec<i32> = self.fingers.keys().copied().collect();
        fingers.into_iter().try_for_each(|finger| self.step(TouchUp(finger)))?;
        self.buttons.clone().into_iter().try_for_each(|button| self.step(Release(button)))?;
        self.keys.clone().into_iter().try_for_each(|index| self.step(KeyUp(index)))?;
        self.step(Time(1200))?;
        self.come_back(list)?;
        if !self.down.is_empty() || !self.keys_down.is_empty() {
            return Err(format!("still down at the end: {:?}, {:?}", self.down, self.keys_down));
        }
        // A click, a key and a tap arrive as if nothing had happened.
        for toplevel in self.rows() {
            let at = self.at[&toplevel.id];
            let (x, y) = (at.0 + 20.0, at.1 + 20.0);
            if self.hit((x, y)) != Some((toplevel.id, 20.0, 20.0))
                || !(0.0..1000.0).contains(&x)
                || !(0.0..600.0).contains(&y)
            {
                continue;
            }
            [Move(x, y), Press(0), Release(0), KeyDown(0)].into_iter().try_for_each(|op| self.step(op))?;
            if !self.keys_down.contains(&0) {
                return Err(format!("{} got no key", toplevel.id));
            }
            [KeyUp(0), TouchDown(0, x, y)].into_iter().try_for_each(|op| self.step(op))?;
            if !self.down.contains(&LEFT) {
                return Err(format!("{} got no tap", toplevel.id));
            }
            // Another tap comes without a leave, which the last one gets later.
            let left = self.left;
            [TouchUp(0), Time(450), TouchDown(0, x, y), TouchUp(0)].into_iter().try_for_each(|op| self.step(op))?;
            if self.left != left && !self.rows().iter().any(|toplevel| toplevel.moving || toplevel.resizing) {
                return Err(format!("{} was left between two taps", toplevel.id));
            }
            self.step(Time(500))?;
            if self.pointer.is_some() || !self.down.is_empty() {
                return Err(format!("{} still has the finger", toplevel.id));
            }
        }
        Ok(())
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // Slint keeps a window that is shown.
        let _ = self.fixture.ui.hide();
    }
}

fn run(list: &[Op]) -> Result<(), String> {
    std::panic::catch_unwind(|| World::new().run(list)).unwrap_or_else(|_| Err("a panic".into()))
}

pub fn random_input() {
    let number = |name| std::env::var(name).ok().map(|text| text.parse::<u64>().expect(name));
    let (first, seconds) = (number("RANDOM_INPUT_SEED").unwrap_or(0), number("RANDOM_INPUT_SECONDS"));
    let started = Instant::now();
    for seed in first.. {
        if seconds.map_or(seed >= first + SEEDS, |seconds| started.elapsed() >= Duration::from_secs(seconds)) {
            let [all, adrift, swapped] = LEFT_BEHIND.each_ref().map(|count| count.load(Ordering::Relaxed));
            println!("{} seeds, {} releases of lost buttons", seed - first, LOST.load(Ordering::Relaxed));
            for (what, counts) in ["rows went from above others", "rows moved"].iter().zip(&ROWS) {
                let [all, button, key, own] = counts.each_ref().map(|count| count.load(Ordering::Relaxed));
                println!(
                    "{all} {what}, {button} with a button or finger down, {key} with a key, {own} of the item with it"
                );
            }
            println!("{all} windows went below the pointer, {adrift} with a button adrift, {swapped} untold");
            return;
        }
        let mut list = operations(seed);
        if run(&list).is_ok() {
            continue;
        }
        // Twice, as one that is gone can make another superfluous.
        for index in (0..list.len()).rev().chain((0..list.len()).rev()) {
            let mut shorter = list.clone();
            if index < list.len() {
                shorter.remove(index);
            }
            if run(&shorter).is_err() {
                list = shorter;
            }
        }
        let error = run(&list).unwrap_err();
        panic!(
            "seed {seed}: {error}\nwith {list:?}\nRun it again with RANDOM_INPUT_SEED={seed} cargo test -p minimal \
             --test shell_surface_item -- random_input"
        );
    }
}
