// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Random input to the launcher, to find windows, text fields and keys that get lost.
//!
//! A sequence is a list of operations made from a seed alone, so that a seed always gives the same
//! list: windows open, close and change their size, clients have text fields and popups, and the user
//! taps, drags and types, on screens of several sizes. The toplevels are made up and given to the real
//! `LauncherWindow` on Slint's testing backend, as in `windows.rs` and `keyboard.rs`. `World` stands in
//! for the compositor and the clients, and answers what the launcher asks for. Whatever an operation
//! names is looked up when it runs, and it does nothing if there is no such thing.
//!
//! Now and then everything comes to rest. Then these rules have to hold, named as in the output:
//!
//! - `hidden`: the active window is to be seen, a minimized one is not, and neither is any but the
//!   active one in full screen mode.
//! - `below`: the active window is above the others.
//! - `lost`: a floating window can be reached: its upper edge is on the screen, and enough of its width.
//! - `place`: a window is drawn where the compositor was told it is.
//! - `field`: the text cursor is neither above the area for the windows nor behind the keyboard. Not
//!   judged once the user has moved or resized the window or tapped a tab, until the cursor moves.
//! - `down`: no button and no key is down.
//! - `keys`: text and keys come only from what was typed, and go only to the window in use.
//! - `restless`: the launcher does not go on asking for something without end.
//!
//! What a window with an open popup does is not judged by `lost` and `field`: it stays where it is.
//!
//! Without settings a few seeds run, always the same. For a search, set (all are numbers):
//!
//! - `LAUNCHER_RANDOM_SECONDS`: how long to run, one seed after the other.
//! - `LAUNCHER_RANDOM_SEED`: the first seed of that search.
//! - `LAUNCHER_RANDOM_REPLAY`: run only this seed, and print its operations also if it passes.
//! - `LAUNCHER_RANDOM_REDUCE`: when set, look for a shorter list that still breaks the same rule.
//!
//! ```sh
//! LAUNCHER_RANDOM_SECONDS=600 LAUNCHER_RANDOM_SEED=1000 cargo test -p launcher --test random
//! LAUNCHER_RANDOM_REPLAY=1234 cargo test -p launcher --test random
//! ```
//!
//! With `LAUNCHER_RANDOM_FINGERS` set, all of these are about the sequences of `random/fingers.rs`, whose
//! seeds mean something else: there fingers are put down, moved and lifted.
//!
//! A failure prints the seed and its operations up to the one that failed. Time is that of the testing
//! backend, so that a busy machine changes nothing. A seed means the same only as long as this file
//! stays the same.

slint::include_modules!();

#[path = "random/fingers.rs"]
mod fingers;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::time::{Duration, Instant};

use i_slint_backend_testing::mock_elapsed_time;
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::ImageItem;
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::window::WindowInner;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, Image, LogicalPosition, LogicalSize, Model, ModelRc, SharedPixelBuffer, VecModel};
use slint_wayland_compositor::ui::{WaylandToplevel, WaylandView};

/// The seeds that run without settings. Each of them breaks a rule when a fix is taken out.
///
/// - 2 to 435, of the launcher: windows without a title bar are placed on narrow screens, windows stay
///   in reach when they get narrower or were resized, a text field stays in sight when the mode changes,
///   a tab gives its window the keys, and a key that is held on the keyboard is released.
/// - 413499 to 470369: a `ShellSurfaceItem` that is out of sight for a moment keeps the keyboard.
/// - 1132 and 5000412, of this test: `keyboard_top()` finds the keyboard on its page to edit text, which
///   has no key for a space.
/// - 7200019 and 900025, of the launcher: on a low screen a window that fills the area goes down to the
///   keyboard, one without a title bar and one with that of the launcher.
/// - 9000284, of the launcher: a text field stays in sight that is back after a menu which a tap elsewhere
///   in its window opened.
/// - 8800004, of the launcher: a text field stays in sight that is back after another window was in use for a
///   moment after a tap.
const DEFAULT_SEEDS: [u64; 23] = [
    2, 3, 6, 9, 50, 75, 76, 115, 136, 151, 205, 258, 435, 413499, 420009, 433180, 470369, 1132, 5000412, 7200019,
    900025, 9000284, 8800004,
];
/// How often a sequence comes to rest.
const RESTS: usize = 40;
/// Longer than everything the launcher does by itself after something has changed, in milliseconds.
const REST: u64 = 2200;
/// Screens, some of them at a scale factor or in portrait.
const SCREENS: [Pair; 6] = [(1280, 800), (1024, 600), (853, 480), (640, 360), (720, 1280), (480, 854)];
/// What is tapped by its name. Others are found by the title of a window.
const LABELS: [&str; 13] = [
    "Full screen",
    "Full screen",
    "Windows",
    "Windows",
    "Minimize",
    "Close",
    "Restore",
    "Keyboard",
    "Hide",
    "Backspace",
    "a",
    "?123",
    "First",
];
/// The height of the title bars, and that of the tabs of full screen mode.
const BAR: f32 = 48.0;
const TABS: f32 = 52.0;
/// Where the list ends, and the tabs begin.
const BESIDE_LIST: f32 = 378.0;
const CURSOR_HEIGHT: f32 = 16.0;

/// A place in thousandths of the size of what it is in, or a size or distance in pixels.
type Pair = (i32, i32);

/// Windows are chosen by a number, which counts around those there are. A press that is `true` is held
/// until the next one, or until everything comes to rest.
#[derive(Clone, Debug)]
enum Op {
    /// With the size, the least one, and how long the client takes to draw in a size it is asked for.
    Open {
        size: Pair,
        least: Pair,
        decorated: bool,
        input_method: bool,
        delay: u64,
    },
    Leave(usize),
    /// The client draws in another size by itself.
    Draw(usize, Pair),
    /// The client asks for one of these.
    Maximize(usize, bool),
    Fullscreen(usize, bool),
    Minimize(usize),
    /// The compositor activates a window, as with a token.
    Activate(usize),
    /// The active window has a text cursor there, or no text field anymore.
    Field(Option<Pair>),
    /// A popup of the active window with this place and size. A menu takes the keys from the text field.
    OpenPopup(Pair, Pair, bool),
    TapWindow(usize, Pair, bool),
    TapAt(Pair),
    /// Whichever there is with this label.
    TapLabel(&'static str, usize, bool),
    /// The tab of a window, its entry while it is minimized, or its title bar.
    TapTitle(usize),
    DragTitle(usize, Pair),
    /// By request of the client, with the edges of `xdg_toplevel.resize`, or none to move the window.
    Drag(usize, i32, Pair),
    Type,
    Screen(Pair),
    InputMethod(bool),
    Wait(u64),
    /// Not among the operations of `write()`.
    Touch(fingers::Act),
    Rest,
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
        ((self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) % end as u64) as usize
    }

    fn one_in(&mut self, times: usize) -> bool {
        self.below(times) == 0
    }

    fn within(&mut self, from: i32, to: i32) -> i32 {
        from + self.below((to - from) as usize) as i32
    }

    fn pair(&mut self, from: i32, to: i32) -> Pair {
        (self.within(from, to), self.within(from, to))
    }
}

/// The operations of a seed.
fn write(seed: u64) -> Vec<Op> {
    let random = &mut Random::new(seed);
    let mut ops = vec![Op::Screen(SCREENS[random.below(SCREENS.len())])];
    for _ in 0..RESTS {
        for _ in 0..=random.below(3) {
            ops.push(operation(random));
            if random.one_in(2) {
                ops.push(Op::Wait([0, 20, 100, 300, 800][random.below(5)]));
            }
        }
        ops.push(Op::Rest);
    }
    ops
}

fn operation(random: &mut Random) -> Op {
    let which = random.below(60);
    match random.below(100) {
        0..=11 => Op::Open {
            size: (random.within(60, 1000), random.within(60, 900)),
            least: if random.one_in(3) { random.pair(100, 700) } else { (60, 60) },
            decorated: random.one_in(2),
            input_method: random.one_in(8),
            delay: [0, 30, 300][random.below(3)],
        },
        12..=15 => Op::Leave(which),
        16..=18 => Op::Draw(which, random.pair(60, 1000)),
        19..=20 => Op::Maximize(which, !random.one_in(3)),
        21..=22 => Op::Fullscreen(which, !random.one_in(3)),
        23..=24 => Op::Minimize(which),
        25..=27 => Op::Activate(which),
        28..=39 => Op::Field((!random.one_in(4)).then(|| random.pair(0, 1000))),
        40..=45 => Op::OpenPopup(random.pair(0, 1000), random.pair(40, 400), !random.one_in(3)),
        46..=53 => Op::TapWindow(which, random.pair(0, 1000), random.one_in(4)),
        54..=57 => Op::TapAt(random.pair(0, 1000)),
        58..=73 => Op::TapLabel(LABELS[random.below(LABELS.len())], which, random.one_in(4)),
        74..=81 => Op::TapTitle(which),
        82..=86 => Op::DragTitle(which, random.pair(-1000, 1000)),
        87..=88 => Op::Drag(which, 0, random.pair(-1000, 1000)),
        89..=91 => Op::Drag(which, [1, 2, 4, 5, 6, 8, 9, 10][random.below(8)], random.pair(-400, 400)),
        92..=96 => Op::Type,
        97 => Op::Screen(SCREENS[random.below(SCREENS.len())]),
        _ => Op::InputMethod(random.one_in(2)),
    }
}

/// What the launcher called in `WaylandCompositor`, to be done once Slint is.
type Call = Box<dyn FnOnce(&mut World)>;

/// What a client knows about its window. The rest is in the model of the launcher.
struct Client {
    id: i32,
    /// It gets no smaller than this.
    least: (f32, f32),
    /// The narrowest it ever was: as much of it was on the screen when it got its place.
    narrowest: f32,
    /// How long it takes to draw in a size it is asked for.
    delay: u64,
    /// The sizes it was asked for and has not drawn in, with the time when it does.
    asked: Vec<(u64, f32, f32)>,
    field: Option<(f32, f32)>,
    /// The popup, and whether it is a menu.
    popup: Option<(WaylandView, bool)>,
}

struct World {
    ui: LauncherWindow,
    toplevels: Rc<VecModel<WaylandToplevel>>,
    calls: Rc<RefCell<Vec<Call>>>,
    /// Where the content of each toplevel is in the window, and which is above which, as told last.
    positions: HashMap<i32, (f32, f32)>,
    stacking: HashMap<i32, i32>,
    /// Those with a window. The one that was used last is the last.
    clients: Vec<Client>,
    next_id: i32,
    now: u64,
    screen: (f32, f32),
    /// The toplevel with the pointer.
    pointer: Option<i32>,
    buttons: BTreeSet<i32>,
    keys: BTreeSet<String>,
    /// Where the user holds the button down.
    held: Option<LogicalPosition>,
    /// Something is being typed, here or on the keyboard of the launcher.
    typing: bool,
    /// The active window was pressed or activated last, and nothing beside it since: it has the keys.
    has_keys: bool,
    /// The user has moved the window since the text cursor was told.
    moved: bool,
    /// Where the size of a window that is being resized began.
    resized_from: (f32, f32),
    fingers: fingers::Fingers,
}

/// A window that is shown stays alive, and time would go by for it as well.
impl Drop for World {
    fn drop(&mut self) {
        let _ = self.ui.hide();
    }
}

fn title(id: i32) -> String {
    format!("Client {id}")
}

/// A place in something of this size.
fn within(size: (f32, f32), at: Pair) -> (f32, f32) {
    ((size.0 * at.0 as f32 / 1000.0).floor(), (size.1 * at.1 as f32 / 1000.0).floor())
}

impl World {
    fn new() -> Self {
        let ui = LauncherWindow::new().unwrap();
        let toplevels = Rc::new(VecModel::<WaylandToplevel>::default());
        let calls = Rc::new(RefCell::new(Vec::<Call>::new()));
        let global = ui.global::<WaylandCompositor>();
        macro_rules! on {
            ($set:ident, $world:ident, ($($argument:ident),*), $answer:expr) => {
                let queue = calls.clone();
                global.$set(move |$($argument),*| queue.borrow_mut().push(Box::new(move |$world| $answer)));
            };
        }
        on!(on_activate, world, (id), world.activate(Some(id)));
        on!(on_close, world, (id), world.leave(id));
        on!(on_resize, world, (id, width, height), world.ask_for_size(id, width, height));
        on!(on_set_fullscreen, world, (id, on), world.set_filling(id, |toplevel| toplevel.fullscreen = on));
        on!(on_set_maximized, world, (id, on), world.set_filling(id, |toplevel| toplevel.maximized = on));
        on!(on_set_minimized, world, (id, _on), world.minimize(id));
        on!(on_pointer_moved, world, (id, x, y), world.pointer_moved(id, x, y));
        on!(on_pointer_left, world, (), world.pointer = None);
        on!(on_pointer_button, world, (button, pressed), world.button(button, pressed));
        on!(on_resize_dragged, world, (id, x, y), world.resize_by(id, x, y));
        on!(on_key, world, (text, pressed), world.key(text.into(), pressed));
        on!(on_keys_released, world, (), world.keys.clear());
        on!(on_commit_text, world, (text), world.commit_text(&text));
        on!(on_item_moved, world, (id, x, y), {
            world.positions.insert(id, (x, y));
        });
        on!(on_item_stacked, world, (id, z), {
            world.stacking.insert(id, z);
        });

        ui.global::<Launcher>().on_window_name(|title, _| title);
        let entries = ["First", "Second"].map(|title| LauncherEntry { title: title.into(), description: "".into() });
        ui.global::<Launcher>().set_entries(ModelRc::new(VecModel::from(entries.to_vec())));
        global.set_toplevels(ModelRc::from(toplevels.clone()));
        ui.window().set_size(LogicalSize::new(1280.0, 800.0));
        ui.show().unwrap();
        // Keys only go to a window that is active.
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));

        Self {
            ui,
            toplevels,
            calls,
            positions: HashMap::new(),
            stacking: HashMap::new(),
            clients: Vec::new(),
            next_id: 1,
            now: 0,
            screen: (1280.0, 800.0),
            pointer: None,
            buttons: BTreeSet::new(),
            keys: BTreeSet::new(),
            held: None,
            typing: false,
            has_keys: false,
            moved: false,
            resized_from: (0.0, 0.0),
            fingers: Default::default(),
        }
    }

    // The state of the windows.

    fn get(&self, id: i32) -> Option<WaylandToplevel> {
        self.toplevels.iter().find(|toplevel| toplevel.id == id)
    }

    fn change(&self, id: i32, change: impl FnOnce(&mut WaylandToplevel)) {
        let Some(row) = self.toplevels.iter().position(|toplevel| toplevel.id == id) else { return };
        let mut toplevel = self.toplevels.row_data(row).unwrap();
        change(&mut toplevel);
        self.toplevels.set_row_data(row, toplevel);
    }

    fn set_filling(&mut self, id: i32, change: impl FnOnce(&mut WaylandToplevel)) {
        self.place_anew();
        self.change(id, change);
    }

    fn client(&mut self, id: i32) -> Option<&mut Client> {
        self.clients.iter_mut().find(|client| client.id == id)
    }

    fn choose(&self, which: usize) -> Option<WaylandToplevel> {
        self.toplevels.row_data(which % self.toplevels.row_count().max(1))
    }

    /// The id of that one, or one that no window has.
    fn id(&self, which: usize) -> i32 {
        self.choose(which).map_or(0, |toplevel| toplevel.id)
    }

    fn active(&self) -> Option<WaylandToplevel> {
        self.toplevels.iter().find(|toplevel| toplevel.activated)
    }

    fn fills(&self, toplevel: &WaylandToplevel) -> bool {
        !toplevel.input_method && (self.ui.get_fill_mode() || toplevel.maximized || toplevel.fullscreen)
    }

    fn floats(&self, toplevel: &WaylandToplevel) -> bool {
        !toplevel.minimized && !self.fills(toplevel)
    }

    // What the compositor does.

    /// Makes a window the active one, or none.
    fn activate(&mut self, id: Option<i32>) {
        let before = self.active().map(|toplevel| toplevel.id);
        if let Some(id) = id {
            let Some(place) = self.clients.iter().position(|client| client.id == id) else { return };
            self.change(id, |toplevel| toplevel.minimized = false);
            if self.get(id).unwrap().input_method {
                return;
            }
            let client = self.clients.remove(place);
            self.clients.push(client);
        }
        if before != id {
            self.activation_changed();
            if let Some(before) = before {
                self.close_popup(before);
                self.change(before, |toplevel| toplevel.activated = false);
            }
            if let Some(id) = id {
                self.change(id, |toplevel| toplevel.activated = true);
            }
            self.keys.clear();
            self.has_keys = id.is_some();
            self.moved = false;
        }
    }

    /// The active window is about to go: the one that was used before it takes its place.
    fn hand_on(&mut self, id: i32) {
        self.close_popup(id);
        if self.pointer == Some(id) {
            self.pointer = None;
            self.buttons.clear();
            self.end_press();
        }
        if self.active().is_some_and(|active| active.id == id) {
            let usable = |other: &i32| {
                *other != id && self.get(*other).is_some_and(|toplevel| !toplevel.minimized && !toplevel.input_method)
            };
            let next = self.clients.iter().map(|client| client.id).rev().find(usable);
            self.activate(next);
        }
    }

    fn minimize(&mut self, id: i32) {
        if self.is_dragged_from(id) {
            return;
        }
        self.hand_on(id);
        self.change(id, |toplevel| toplevel.minimized = true);
    }

    fn leave(&mut self, id: i32) {
        if self.is_dragged_from(id) {
            return;
        }
        self.hand_on(id);
        self.clients.retain(|client| client.id != id);
        if let Some(row) = self.toplevels.iter().position(|toplevel| toplevel.id == id) {
            self.toplevels.remove(row);
        }
        self.positions.remove(&id);
        self.stacking.remove(&id);
    }

    /// The client draws its window, and its popup if it has one.
    fn draw(&mut self, id: i32, width: f32, height: f32) {
        let Some(client) = self.client(id) else { return };
        let (width, height) = (width.max(client.least.0), height.max(client.least.1));
        client.narrowest = client.narrowest.min(width);
        let popup = client.popup.as_ref().map(|(view, _)| view.clone());
        self.change(id, |toplevel| {
            (toplevel.width, toplevel.height) = (width, height);
            // The size of the image tells whose it is.
            let image = Image::from_rgba8(SharedPixelBuffer::new(id as u32, 1));
            let views = toplevel.views.as_any().downcast_ref::<VecModel<WaylandView>>().unwrap();
            let window = WaylandView { width, height, image, ..Default::default() };
            let (mut left, mut top, mut right, mut bottom) = (0.0f32, 0.0f32, width, height);
            if let Some(view) = &popup {
                (left, top) = (left.min(view.x), top.min(view.y));
                (right, bottom) = (right.max(view.x + view.width), bottom.max(view.y + view.height));
            }
            views.set_row_data(0, window);
            if views.row_count() > 1 {
                views.remove(1);
            }
            popup.into_iter().for_each(|view| views.push(view));
            (toplevel.input_x, toplevel.input_y) = (left, top);
            (toplevel.input_width, toplevel.input_height) = (right - left, bottom - top);
        });
    }

    fn close_popup(&mut self, id: i32) {
        if self.client(id).is_some_and(|client| client.popup.take().is_some()) {
            let toplevel = self.get(id).unwrap();
            self.draw(id, toplevel.width, toplevel.height);
        }
    }

    /// Tells the launcher about the text field of the active window.
    fn tell_field(&mut self) {
        let active = self.active();
        let cursor = active.as_ref().and_then(|active| {
            let client = self.clients.iter().find(|client| client.id == active.id)?;
            let (x, y) = client.field.filter(|_| !client.popup.as_ref().is_some_and(|(_, menu)| *menu))?;
            // A client keeps it within its window, and says so.
            Some((x.min(active.width - 10.0), y.min(active.height - CURSOR_HEIGHT - 4.0)))
        });
        let global = self.ui.global::<WaylandCompositor>();
        let before = (global.get_text_input_active(), global.get_text_input_x(), global.get_text_input_y());
        let (x, y) = cursor.unwrap_or_default();
        if before != (cursor.is_some(), x, y) {
            self.moved = false;
        }
        global.set_text_input_toplevel(if cursor.is_some() { active.unwrap().id } else { 0 });
        global.set_text_input_x(x);
        global.set_text_input_y(y);
        global.set_text_input_height(if cursor.is_some() { CURSOR_HEIGHT } else { 0.0 });
        global.set_text_input_active(cursor.is_some());
    }

    fn ask_for_size(&mut self, id: i32, width: f32, height: f32) {
        let now = self.now;
        self.note_asked(id, height);
        if let Some(client) = self.client(id) {
            client.asked.push((now + client.delay, width, height));
        }
    }

    fn button(&mut self, button: i32, pressed: bool) {
        if !pressed {
            if self.buttons.remove(&button) {
                self.button_changed(button, false);
            }
            return;
        }
        if self.buttons.insert(button) {
            self.button_changed(button, true);
        }
        let active = self.active().map(|active| active.id);
        self.has_keys |= active.is_some() && self.pointer == active;
        // A press beside a menu closes it, and one in it chooses something.
        let pointer = self.pointer;
        let closed =
            |client: &&Client| client.popup.as_ref().is_some_and(|(_, menu)| *menu || pointer == Some(client.id));
        if let Some(id) = self.clients.iter().find(closed).map(|client| client.id) {
            self.close_popup(id);
        }
    }

    fn resize_by(&mut self, id: i32, x: f32, y: f32) {
        let Some(edges) = self.get(id).map(|toplevel| toplevel.resize_edges as usize) else { return };
        let (width, height) = self.resized_from;
        self.draw(id, width + [0.0, -x, x][edges / 4], height + [0.0, -y, y][edges % 4]);
    }

    fn key(&mut self, text: String, pressed: bool) {
        if pressed {
            assert!(self.typing, "keys: {text:?} without anybody typing");
            assert!(self.active().is_some(), "keys: {text:?} without an active window");
            self.keys.insert(text);
        } else {
            self.keys.remove(&text);
        }
    }

    fn commit_text(&self, text: &str) {
        assert!(self.typing, "keys: the text {text:?} without anybody typing");
        let has_field = self.ui.global::<WaylandCompositor>().get_text_input_active();
        assert!(has_field, "keys: the text {text:?} without a text field");
    }

    /// Runs the callbacks and answers what they ask for, until there is nothing more.
    fn turn(&mut self) {
        for _ in 0..50 {
            self.tell_field();
            // One callback can change what another one waits for.
            for _ in 0..3 {
                mock_elapsed_time(Duration::ZERO);
            }
            let calls = self.calls.take();
            if calls.is_empty() {
                self.check_fingers();
                return;
            }
            calls.into_iter().for_each(|call| call(self));
        }
        panic!("restless: the launcher goes on calling");
    }

    /// Lets time go by in small steps, as a timer runs once per step at the most.
    fn wait(&mut self, duration: u64) {
        self.turn();
        let end = self.now + duration;
        while self.now < end {
            let step = (end - self.now).min(50);
            self.now += step;
            mock_elapsed_time(Duration::from_millis(step));
            let now = self.now;
            for id in self.clients.iter().map(|client| client.id).collect::<Vec<_>>() {
                let asked = &mut self.client(id).unwrap().asked;
                let due = asked.iter().take_while(|(due, ..)| *due <= now).count();
                let last = asked.drain(..due).next_back();
                if let Some((_, width, height)) = last {
                    self.draw(id, width, height);
                }
            }
            self.turn();
        }
    }

    // What the user does.

    /// The items that are neither hidden nor clipped away nor out of the window, with where they begin.
    fn visible_items(&self) -> Vec<(ItemRc, LogicalPoint)> {
        fn collect(item: ItemRc, items: &mut Vec<(ItemRc, LogicalPoint)>) {
            let mut child = item.first_child();
            while let Some(item) = child {
                child = item.next_sibling();
                collect(item, items);
            }
            if item.is_visible() {
                let place = item.map_to_window(item.geometry().origin);
                items.push((item, place));
            }
        }
        let mut items = Vec::new();
        collect(ItemRc::new_root(WindowInner::from_pub(self.ui.window()).component()), &mut items);
        items
    }

    /// The middle of everything with this label that is to be seen.
    fn find(&self, label: &str) -> Vec<LogicalPosition> {
        let is_labelled =
            |item: &ItemRc| item.accessible_string_property(AccessibleStringProperty::Label).as_deref() == Some(label);
        let items = self.visible_items().into_iter().filter(|(item, _)| is_labelled(item));
        let middle = |(item, place): (ItemRc, LogicalPoint)| {
            let size = item.geometry().size;
            LogicalPosition::new(place.x + size.width / 2.0, place.y + size.height / 2.0)
        };
        items.map(middle).collect()
    }

    /// Where the keyboard begins, if there is one: above one of the keys in its first row. The page
    /// to edit text with has no key for a space.
    fn keyboard_top(&self) -> Option<f32> {
        self.find("Space").first().or(self.find("Undo").first())?;
        let first = ["Esc", "q", "Q", "1", "Undo"].iter().find_map(|label| self.find(label).first().copied());
        // Half a key, which is lower on a low screen, and the gap above it.
        let half = if self.screen.1 < 480.0 { 20.0 } else { 24.0 };
        Some(first.expect("a first row of keys").y - half - 6.0)
    }

    fn send(&mut self, event: WindowEvent) {
        self.ui.window().dispatch_event(event);
        self.turn();
    }

    /// Does nothing beside the screen, where a part of a window can be.
    fn press(&mut self, position: LogicalPosition) {
        if position.x.min(position.y) < 0.0 || position.x >= self.screen.0 || position.y >= self.screen.1 {
            return;
        }
        self.send(WindowEvent::PointerMoved { position });
        self.typing = self.on_keyboard(position);
        self.held = Some(position);
        self.note_launcher_used(position);
        self.send(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    }

    fn on_keyboard(&self, position: LogicalPosition) -> bool {
        // It leaves the list free where there is room for that.
        let left = self.screen.0 - (self.screen.0 - BESIDE_LIST).max(560.0);
        position.x >= left && self.keyboard_top().is_some_and(|top| position.y >= top)
    }

    fn drag_to(&mut self, position: LogicalPosition) {
        self.held = Some(position);
        self.send(WindowEvent::PointerMoved { position });
    }

    /// What a press and the release after it can do that get to no client.
    fn note_launcher_used(&mut self, position: LogicalPosition) {
        // A tap on a tab can show another part of the window.
        self.moved |= self.ui.get_fill_mode() && position.y < TABS && position.x >= BESIDE_LIST;
        // The list can take the keys.
        self.has_keys &= self.typing || !self.buttons.is_empty();
    }

    fn release(&mut self) {
        if let Some(position) = self.held.take() {
            self.note_launcher_used(position);
            self.send(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        }
        self.typing = false;
    }

    fn tap(&mut self, position: LogicalPosition, hold: bool) {
        self.press(position);
        if !hold {
            self.release();
        }
    }

    fn in_window(&self, toplevel: &WaylandToplevel, at: Pair) -> LogicalPosition {
        let (left, top) = self.positions[&toplevel.id];
        let (x, y) = within((toplevel.width, toplevel.height), at);
        LogicalPosition::new(left + x, top + y)
    }

    /// Goes there in two steps, and lets go.
    fn drag_by(&mut self, from: LogicalPosition, by: Pair) {
        if self.held.is_none() {
            return;
        }
        for part in [0.5, 1.0] {
            self.drag_to(LogicalPosition::new(from.x + by.0 as f32 * part, from.y + by.1 as f32 * part));
            self.wait(20);
        }
        self.release();
        self.moved = true;
    }

    fn perform(&mut self, op: &Op) {
        use Op::{Drag, DragTitle, TapAt, TapLabel, TapTitle, TapWindow};
        if matches!(op, Drag(..) | DragTitle(..) | TapAt(_) | TapLabel(..) | TapTitle(_) | TapWindow(..)) {
            // First, as that can move what is to be pressed next.
            self.release();
        }
        self.note_operation(op);
        if matches!(op, Op::Screen(_)) {
            // One could be beyond the edge of a smaller screen.
            self.lift_all();
        }
        match *op {
            Op::Open { size, least, decorated, input_method, delay } => {
                let connected = self.ui.global::<WaylandCompositor>().get_input_method_connected();
                if self.clients.len() == 6 || (input_method && !connected) {
                    return;
                }
                let id = self.next_id;
                self.next_id += 1;
                let least = (least.0 as f32, least.1 as f32);
                let (narrowest, asked, field, popup) = (f32::MAX, Vec::new(), None, None);
                // First, as the others were used after it until it becomes the active one.
                self.clients.insert(0, Client { id, least, narrowest, delay, asked, field, popup });
                self.toplevels.push(WaylandToplevel {
                    id,
                    title: title(id).into(),
                    server_decorated: decorated,
                    input_method,
                    views: ModelRc::new(VecModel::from(vec![WaylandView::default()])),
                    ..Default::default()
                });
                // Before the launcher gets to see it.
                self.draw(id, size.0 as f32, size.1 as f32);
            }
            Op::Leave(which) => self.leave(self.id(which)),
            Op::Draw(which, (width, height)) => self.draw(self.id(which), width as f32, height as f32),
            Op::Maximize(which, on) => self.change(self.id(which), |toplevel| toplevel.maximized = on),
            Op::Fullscreen(which, on) => self.change(self.id(which), |toplevel| toplevel.fullscreen = on),
            Op::Minimize(which) => self.minimize(self.id(which)),
            Op::Activate(which) => self.activate(Some(self.id(which))),
            Op::Field(at) => {
                if let Some(active) = self.active() {
                    let field = at.map(|at| within((active.width, active.height), at));
                    self.client(active.id).unwrap().field = field;
                }
            }
            Op::OpenPopup(at, size, menu) => {
                let Some(active) = self.active().filter(|_| self.held.is_none()) else { return };
                // The compositor keeps it on the screen.
                let (left, top) = self.positions[&active.id];
                let place = self.in_window(&active, at);
                let (width, height) = (size.0 as f32, (size.1 as f32).min(self.screen.1));
                let x = place.x.min(self.screen.0 - width).max(0.0) - left;
                let y = place.y.min(self.screen.1 - height).max(0.0) - top;
                let view = WaylandView { x, y, width, height, popup: true, ..Default::default() };
                self.client(active.id).unwrap().popup = Some((view, menu));
                self.draw(active.id, active.width, active.height);
            }
            Op::TapWindow(which, at, hold) => {
                if let Some(toplevel) = self.choose(which).filter(|toplevel| !toplevel.minimized) {
                    self.tap(self.in_window(&toplevel, at), hold);
                }
            }
            Op::TapAt(at) => {
                let (x, y) = within(self.screen, at);
                self.tap(LogicalPosition::new(x, y), false);
            }
            Op::TapLabel(label, which, hold) => {
                let places = self.find(label);
                if !places.is_empty() {
                    self.tap(places[which % places.len()], hold);
                }
            }
            Op::TapTitle(which) => {
                let id = self.id(which);
                let Some(position) = self.find(&title(id)).first().copied() else { return };
                // A tab gives its window the keys, unless something else is above it.
                let covers = |other: &WaylandToplevel| other.input_method || other.views.row_count() > 1;
                let is_tab = self.ui.get_fill_mode() && !self.toplevels.iter().any(|other| covers(&other));
                self.tap(position, false);
                self.has_keys |= is_tab && self.active().is_some_and(|active| active.id == id);
            }
            Op::DragTitle(which, by) => {
                let Some(toplevel) = self.choose(which).filter(|toplevel| self.floats(toplevel)) else { return };
                if toplevel.server_decorated {
                    let (left, top) = self.positions[&toplevel.id];
                    let from = LogicalPosition::new(left.max(0.0) + 10.0, top - BAR / 2.0);
                    self.press(from);
                    self.drag_by(from, by);
                }
            }
            Op::Drag(which, edges, by) => {
                let Some(toplevel) = self.choose(which).filter(|toplevel| self.floats(toplevel)) else { return };
                let (id, from) = (toplevel.id, self.in_window(&toplevel, (300, 300)));
                self.press(from);
                // Another window can be above it there.
                if self.pointer == Some(id) && !self.buttons.is_empty() {
                    self.resized_from = (toplevel.width, toplevel.height);
                    let (moving, resizing) = (edges == 0, edges != 0);
                    self.change(id, |toplevel| {
                        (toplevel.moving, toplevel.resizing, toplevel.resize_edges) = (moving, resizing, edges);
                    });
                    self.drag_by(from, by);
                    self.change(id, |toplevel| (toplevel.moving, toplevel.resizing) = (false, false));
                    self.turn();
                    // The edges outlast that until the client has drawn in the last size.
                    self.change(id, |toplevel| toplevel.resize_edges = 0);
                }
                self.release();
            }
            Op::Type => {
                self.typing = true;
                self.keys.clear();
                self.ui.window().dispatch_event(WindowEvent::KeyPressed { text: "x".into() });
                self.turn();
                let arrived = self.keys.contains("x");
                assert!(arrived || !self.has_keys, "keys: \"x\" did not get to the window in use");
                self.send(WindowEvent::KeyReleased { text: "x".into() });
                self.typing = self.held.is_some();
            }
            Op::Screen((width, height)) => {
                self.screen = (width as f32, height as f32);
                self.ui.window().set_size(LogicalSize::new(self.screen.0, self.screen.1));
            }
            Op::InputMethod(connected) => {
                self.ui.global::<WaylandCompositor>().set_input_method_connected(connected);
                while let Some(window) = self.toplevels.iter().find(|other| other.input_method && !connected) {
                    self.leave(window.id);
                }
            }
            Op::Wait(duration) => self.wait(duration),
            Op::Touch(act) => self.touch(act),
            Op::Rest => {
                self.lift_all();
                self.release();
                self.wait(REST);
                self.check();
            }
        }
        self.turn();
    }

    // The rules, with their names in front of what is wrong.

    fn check(&self) {
        assert!(self.buttons.is_empty(), "down: the buttons {:?}", self.buttons);
        assert!(self.keys.is_empty(), "down: the keys {:?}", self.keys);

        let drawn: HashMap<i32, LogicalPoint> = self
            .visible_items()
            .into_iter()
            .filter_map(|(item, place)| {
                let size = item.downcast::<ImageItem>()?.as_pin_ref().source().size();
                (size.height == 1).then_some((size.width as i32, place))
            })
            .collect();
        let fill_mode = self.ui.get_fill_mode();
        for toplevel in self.toplevels.iter() {
            let id = toplevel.id;
            let (left, top) = self.positions[&id];
            let has_popup = toplevel.views.row_count() > 1;
            let may_show = !toplevel.minimized && (toplevel.activated || toplevel.input_method || !fill_mode);
            assert!(may_show || !drawn.contains_key(&id), "hidden: {id} is to be seen");
            if let Some(place) = drawn.get(&id) {
                let distance = (place.x - left).abs().max((place.y - top).abs());
                assert!(distance < 1.0, "place: {id} is at {place:?}, told is {left},{top}");
            }
            let is_typed_into = toplevel.activated && self.keyboard_top().is_some();
            if self.floats(&toplevel) && !has_popup && !is_typed_into {
                let edge = top - if toplevel.server_decorated { BAR } else { 0.0 };
                assert!(
                    (-1.0..=self.screen.1 - BAR + 1.0).contains(&edge),
                    "lost: the upper edge of {id} is at {edge}"
                );
                let seen = (left + toplevel.width).min(self.screen.0) - left.max(0.0);
                let client = self.clients.iter().find(|client| client.id == id).unwrap();
                assert!(seen >= client.narrowest.min(120.0) - 1.0, "lost: {seen} of the width of {id}, from {left}");
            }
        }

        let Some(active) = self.active() else { return };
        for other in self.toplevels.iter().filter(|other| other.id != active.id && !other.input_method) {
            assert!(self.stacking[&other.id] < self.stacking[&active.id], "below: {} is below {}", active.id, other.id);
        }
        let has_popup = active.views.row_count() > 1;
        assert!(has_popup || drawn.contains_key(&active.id), "hidden: the active window {}", active.id);
        self.check_field(&active, has_popup);
    }

    fn check_field(&self, active: &WaylandToplevel, has_popup: bool) {
        let global = self.ui.global::<WaylandCompositor>();
        let Some(bottom) = self.keyboard_top() else { return };
        assert!(!global.get_input_method_connected(), "keys: a keyboard beside an input method");
        if !global.get_text_input_active() || has_popup || self.moved || self.is_cursor_doubted(active.id) {
            return;
        }
        let top = match self.fills(active) {
            true if self.ui.get_fill_mode() => TABS,
            true if active.fullscreen || active.server_decorated => BAR,
            _ => 0.0,
        };
        let cursor = self.positions[&active.id].1 + global.get_text_input_y();
        assert!(
            cursor >= top - 1.0 && cursor + CURSOR_HEIGHT <= bottom + 1.0,
            "field: the text cursor of {} is at {cursor}, to be seen is {top} to {bottom}",
            active.id
        );
    }
}

/// Plays a sequence. Returns how many operations had begun when it failed, and what was wrong.
fn play(ops: &[Op]) -> Result<(), (usize, String)> {
    let mut begun = 0;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut world = World::new();
        for op in ops {
            begun += 1;
            world.perform(op);
        }
    }));
    result.map_err(|panic| {
        let text = panic.downcast_ref::<String>().cloned();
        (begun, text.or(panic.downcast_ref::<&str>().map(|text| text.to_string())).unwrap_or_default())
    })
}

/// The name of a rule, or `panic` for whatever else ended a sequence.
fn rule(what: &str) -> &str {
    #[rustfmt::skip]
    let names = ["hidden", "below", "lost", "place", "field", "down", "keys", "restless", "moved", "stuck", "phantom", "drag", "late", "size"];
    what.split(':').next().filter(|name| names.contains(name)).unwrap_or("panic")
}

fn print(seed: u64, what: &str, ops: &[Op]) {
    let list: String = ops.iter().enumerate().map(|(index, op)| format!("{index:4} {op:?}\n")).collect();
    println!("random: seed {seed} {what}, operations:\n{list}");
}

/// Leaves out what the failure does not need: ever smaller pieces, as long as it still fails.
fn reduce(seed: u64, mut ops: Vec<Op>, mut what: String) {
    let mut piece = ops.len() / 2;
    while piece > 0 {
        let mut start = 0;
        while start < ops.len() {
            let mut fewer = ops.clone();
            fewer.drain(start..(start + piece).min(ops.len()));
            match play(&fewer) {
                Err((begun, other)) if rule(&other) == rule(&what) => {
                    fewer.truncate(begun);
                    (ops, what) = (fewer, other);
                }
                _ => start += piece,
            }
        }
        piece /= 2;
    }
    print(seed, &format!("reduced, {what}"), &ops);
}

fn setting(name: &str) -> Option<u64> {
    let value = std::env::var(format!("LAUNCHER_RANDOM_{name}")).ok()?;
    Some(value.parse().unwrap_or_else(|_| panic!("LAUNCHER_RANDOM_{name} is to be a number, not {value:?}")))
}

fn main() {
    // `cargo test -p launcher -- <part of a name>` is for the tests of the other files.
    let filter: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    if !filter.is_empty() && !filter.iter().any(|part| "random".contains(part.as_str())) {
        return;
    }
    i_slint_backend_testing::init_no_event_loop();

    let replay = setting("REPLAY");
    let seconds = setting("SECONDS").filter(|_| replay.is_none());
    // With the seeds whether they are for fingers.
    let fingers = setting("FINGERS").is_some();
    let seeds: Box<dyn Iterator<Item = (bool, u64)>> = match (replay, seconds) {
        (Some(seed), _) => Box::new(std::iter::once((fingers, seed))),
        (_, Some(_)) => Box::new((setting("SEED").unwrap_or(0)..).map(move |seed| (fingers, seed))),
        _ => Box::new(
            DEFAULT_SEEDS.map(|seed| (false, seed)).into_iter().chain(fingers::DEFAULT_SEEDS.map(|seed| (true, seed))),
        ),
    };
    let began = Instant::now();
    let mut broken = BTreeMap::<String, Vec<u64>>::new();
    let mut played = Vec::new();
    let mut rests = 0;
    for (fingers, seed) in seeds {
        if seconds.is_some_and(|seconds| began.elapsed() >= Duration::from_secs(seconds)) {
            break;
        }
        played.push(seed);
        let ops = if fingers { fingers::write(seed) } else { write(seed) };
        if replay.is_some() {
            print(seed, "is played", &ops);
        }
        let result = play(&ops);
        let done = result.as_ref().map_or_else(|(begun, _)| *begun, |_| ops.len());
        rests += ops[..done].iter().filter(|op| matches!(op, Op::Rest)).count();
        if let Err((begun, what)) = result {
            print(seed, &format!("failed, {what}"), &ops[..begun]);
            broken.entry(rule(&what).to_string()).or_default().push(seed);
            if setting("REDUCE").is_some() {
                reduce(seed, ops[..begun].to_vec(), what);
            }
        }
    }
    let (first, last) = (played.first().copied().unwrap_or(0), played.last().copied().unwrap_or(0));
    println!("random: {} seeds, {first} to {last}, {rests} rests, in {:.1?}", played.len(), began.elapsed());
    if !broken.is_empty() {
        println!("random: FAILED, the seeds by the rule they broke: {broken:?}");
        std::process::exit(1);
    }
}
