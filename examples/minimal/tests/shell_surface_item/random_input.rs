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
use std::time::Instant;

use super::*;

/// How many seeds are run if no time is given.
const SEEDS: u64 = 1000;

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
            (65..=71, _) => Size(row, (100 + below(300)) as f32, (50 + below(100)) as f32),
            (72..=74, _) => Menu(row, (below(200) - 40) as f32, (below(120) - 40) as f32),
            (75, _) => CloseMenu(row),
            (76..=77, _) => Activated(row),
            (78, _) => FocusElsewhere,
            (79, _) => RemoveLast,
            (80..=81, _) => StartMove,
            (82..=87, _) => StartResize([1, 2, 4, 5, 6, 8, 9, 10][below(8) as usize]),
            (88..=89, _) => Settled,
            (90..=93, _) => Drag(below(3) > 0),
            _ => Time([100, 500, 1200][below(3) as usize]),
        }
    };
    (0..count).map(|_| operation()).collect()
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
    /// The toplevel of the first button that went down.
    pressed: i32,
    /// Where the last button went down, in the window and in the item.
    grip: ((f32, f32), (f32, f32)),
    active: i32,
    focus: i32,
    at: BTreeMap<i32, (f32, f32)>,
    /// Where the items should be.
    expected: BTreeMap<i32, (f32, f32)>,
    /// One of several buttons went up, with which Slint stops to follow the pointer.
    let_go: bool,
    /// The release for a second finger can be held back.
    held: bool,
    /// The finger of the press, if a second one landed just before.
    first: Option<i32>,
    /// Something was dragged since the left button went down.
    dragged: bool,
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
            pressed: 0,
            grip: Default::default(),
            active: 0,
            focus: 0,
            expected: at.clone(),
            at,
            let_go: false,
            held: false,
            first: None,
            dragged: false,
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
            // The compositor releases what was pressed in a window that goes, which the stand-in does not.
            RemoveLast if count > 1 && self.down.is_empty() && !self.held => {
                let id = fixture.toplevels.remove(count - 1).id;
                self.pointer = self.pointer.filter(|(on, ..)| *on != id);
                if self.active == id {
                    (self.active, self.focus) = (0, 0);
                    self.keys_down.clear();
                }
            }
            StartMove | StartResize(_) if !self.down.is_empty() && !busy && !global.get_drag_active() => {
                let row = self.rows().iter().position(|toplevel| toplevel.id == self.pressed).unwrap();
                fixture.change(row, |toplevel| match op {
                    StartResize(edges) => (toplevel.resizing, toplevel.resize_edges) = (true, edges),
                    _ => (toplevel.moving, toplevel.resize_edges) = (true, 0),
                });
            }
            Settled if !busy => self.change_all(|toplevel| toplevel.resize_edges = 0),
            Drag(active) if !busy && (!active || !self.down.is_empty()) => {
                global.set_drag_active(active);
                self.dragged |= active;
            }
            Time(milliseconds) => mock_elapsed_time(Duration::from_millis(milliseconds)),
            _ => return false,
        }
        true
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
                PointerMoved(id, x, y) => self.pointer = Some((id, x, y)),
                PointerLeft => self.pointer = None,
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
                    if self.down.is_empty() {
                        self.change_all(|toplevel| (toplevel.moving, toplevel.resizing) = (false, false));
                        self.fixture.ui.global::<WaylandCompositor>().set_drag_active(false);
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
                _ => {}
            }
        }
        Ok(())
    }

    /// Does an operation and checks what must hold after it.
    fn step(&mut self, op: Op) -> Result<(), String> {
        let down = self.down.clone();
        let (focus, fingers, let_go, held) = (self.focus, self.fingers.len(), self.let_go, self.held);
        let idle = self.buttons.is_empty() && fingers == 0 && !held;
        let drag = self.fixture.ui.global::<WaylandCompositor>().get_drag_active();
        let gripped = self.rows().into_iter().find(|toplevel| toplevel.moving || toplevel.resizing);
        let place = match op {
            Move(x, y) | TouchDown(_, x, y) | TouchMove(_, x, y) => Some((x, y)),
            _ => self.place,
        };
        let hit = place.and_then(|place| self.hit(place));
        let (active, pressed) = (self.active, self.pressed);
        if !self.apply(op) {
            return Ok(());
        }
        self.let_go = !self.buttons.is_empty() && (let_go || matches!(op, Release(_)));
        self.held = match op {
            TouchDown(..) => held || fingers == 1,
            Time(1200) => self.fingers.len() == 2,
            _ => held,
        };
        let first = self.first.take();
        if let (TouchDown(finger, ..), false, true) = (op, held, fingers == 1 && gripped.is_none() && !down.is_empty())
        {
            self.first = Some(1 - finger);
        }
        let calls = self.without_repeated_press(self.fixture.take());
        let focused = matches!(op, Activated(_)).then_some(self.focus).filter(|_| self.active != active);
        self.listen(&calls)?;
        // The one that is activated takes the focus from another.
        self.focus = focused.unwrap_or(self.focus);
        let told = |call: &Call| calls.contains(call);
        let told_buttons = calls.iter().any(|call| matches!(call, PointerButton(..)));
        let wrong = |what: &str| Err(format!("{what}: {calls:?}"));

        // During a move, the place that was pressed stays below the pointer.
        let goes_up = matches!(op, Release(_) | TouchUp(_) | TouchCancel | Exit);
        let follows = !goes_up && !self.let_go && !held && self.fingers.len() < 2;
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
            if self.let_go || held || self.fingers.len() > 1 {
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
        let clicked = calls.contains(&Pressed(self.focus)) && self.focus != focus;
        if clicked
            && keys.contains(&1) | keys.contains(&2)
            && !keys.iter().all(|kind| *kind == 0 || self.keys_down.contains(kind))
        {
            return wrong("a modifier is missing");
        }

        match op {
            Move(..) if idle && self.pointer != hit => return wrong("not where the pointer is"),
            Wheel if idle && hit.is_some() != told(&PointerScrolled(3.0, 60.0)) => return wrong("the wheel"),
            Press(button) if idle && hit.is_some() != self.down.contains(&BUTTONS[button].1) => {
                return wrong("no press");
            }
            Release(button) if !held && self.down.contains(&BUTTONS[button].1) => return wrong("no release"),
            Move(..) | Wheel | KeyDown(_) | KeyUp(_) if !held && !let_go && self.down != down => {
                return wrong("a button without a cause");
            }
            Exit if !held && !let_go && gripped.is_none() && self.pointer.is_some() => {
                return wrong("the pointer is still there")
            }
            TouchDown(..) if fingers == 1 && !held && gripped.is_none() && told_buttons => {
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

    fn run(&mut self, list: &[Op]) -> Result<(), String> {
        list.iter().try_for_each(|op| self.step(*op))?;
        // Everything is let go of.
        let fingers: Vec<i32> = self.fingers.keys().copied().collect();
        fingers.into_iter().try_for_each(|finger| self.step(TouchUp(finger)))?;
        self.buttons.clone().into_iter().try_for_each(|button| self.step(Release(button)))?;
        self.keys.clone().into_iter().try_for_each(|index| self.step(KeyUp(index)))?;
        self.step(Time(1200))?;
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
            self.step(TouchUp(0))?;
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
            println!("{} seeds", seed - first);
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
