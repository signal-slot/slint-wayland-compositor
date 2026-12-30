//! Random subsurfaces and popups, to find where what the UI is told is not what the client has
//! said: the size of the window, the area that takes input, the views in their order, and which
//! surface has a pointer that rests.
//!
//! One client with one window does what a list of operations says, which is made from a seed alone.
//! After each of them, all that is told is compared with [`Model`], which goes by the protocol and
//! by what CLAUDE.md says where smithay differs from that. The limit on shared memory, minimized
//! windows, grabs and repositioned popups, the edges of the output, scales, viewports and several
//! windows are left to other tests.
//!
//! Without settings a few seeds run, always the same. For a search, set (all are numbers):
//!
//! - `RANDOM_BOUNDS_SECONDS`: how long to run, one seed after the other.
//! - `RANDOM_BOUNDS_SEED`: the first seed.
//! - `RANDOM_BOUNDS_REPLAY`: run only this seed.
//! - `RANDOM_BOUNDS_REDUCE`: when set, look for a shorter list that still fails.
//!
//! ```sh
//! RANDOM_BOUNDS_SECONDS=600 RANDOM_BOUNDS_SEED=1000 cargo test --test protocol -- random_bounds
//! ```
//!
//! A failure prints the seed and its operations up to the one that failed. Surfaces go by numbers,
//! 0 is the window. A seed means the same only as long as this file stays the same.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wayland_client::protocol::{wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::{Proxy, QueueHandle};

use crate::client::{Client, PointerEvent, State};
use crate::Fixture;

/// The seeds that run without settings. Each of these made one of them fail: not measuring a window
/// again when a subsurface is destroyed (0), not looking for the pointer when a popup moves because of
/// that (8), going by the order of subsurfaces before the parent has committed it (9), and counting
/// surfaces that are not shown for the size (22).
const DEFAULT_SEEDS: std::ops::RangeInclusive<u64> = 0..=22;
/// How many operations a seed has.
const STEPS: usize = 50;
const TITLE: &str = "random";

/// Where something is, or its size.
type Pair = (i32, i32);
/// What was added (`true`) and subtracted, in this order.
type Region = Vec<(bool, Rect)>;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect(i32, i32, i32, i32);

impl Rect {
    fn new((x, y): Pair, (width, height): Pair) -> Self {
        Self(x, y, width, height)
    }

    fn moved(self, (x, y): Pair) -> Self {
        Self(self.0 + x, self.1 + y, self.2, self.3)
    }

    /// The smallest one with both in it.
    fn around(self, other: Self) -> Self {
        let (x, y) = (self.0.min(other.0), self.1.min(other.1));
        let end = |one: Self| (one.0 + one.2, one.1 + one.3);
        Self(x, y, end(self).0.max(end(other).0) - x, end(self).1.max(end(other).1) - y)
    }

    /// What both have in common, if that is anything.
    fn common(self, other: Self) -> Option<Self> {
        let (x, y) = (self.0.max(other.0), self.1.max(other.1));
        let width = (self.0 + self.2).min(other.0 + other.2) - x;
        let height = (self.1 + self.3).min(other.1 + other.3) - y;
        (width > 0 && height > 0).then_some(Self(x, y, width, height))
    }

    fn has(self, (x, y): (f64, f64)) -> bool {
        let within = |at: f64, start: i32, length: i32| at >= start.into() && at < (start + length).into();
        within(x, self.0, self.2) && within(y, self.1, self.3)
    }
}

#[derive(Clone, Debug)]
enum Op {
    /// Makes a surface, or one that has lost its role before, a subsurface at this place, and
    /// commits the parent. Without that commit the protocol shows nothing of it, but smithay does.
    Subsurface {
        surface: usize,
        parent: usize,
        place: Pair,
    },
    DestroyRole(usize),
    DestroySurface(usize),
    Move(usize, Pair),
    SetSync(usize, bool),
    /// Puts the first one right above (`true`) or below the second, which can be its parent. That
    /// waits for the commit of the parent.
    Stack(usize, usize, bool),
    /// A buffer of this size, or none. One of a single pixel does not need shared memory.
    Attach(usize, Option<Pair>),
    InputRegion(usize, Option<Region>),
    Commit(usize),
    /// The window geometry of the window or a popup, with a commit.
    Geometry(usize, Rect),
    /// Takes the content of the window away, and closes the popup, as the compositor asks for.
    Hide,
    /// Shows it again in this size.
    Show(Pair),
    /// Opens a popup at this place in the window, of this size.
    Popup(usize, Pair, Pair),
    ClosePopup(usize),
    /// The UI reports the pointer here, in halves of a pixel.
    Point(Pair),
}

/// What a commit says about a surface, as far as it says anything.
#[derive(Clone, Default)]
struct Commit {
    size: Option<Option<Pair>>,
    region: Option<Option<Region>>,
    geometry: Option<Rect>,
    /// Where all of its subsurfaces are to be.
    places: Vec<(usize, Pair)>,
    /// These and the surface itself from the bottom to the top, each with its `times`.
    order: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Role {
    #[default]
    Subsurface,
    Window,
    /// Where it is, relative to the window geometry of the window.
    Popup(Pair),
}

#[derive(Clone, Default)]
struct Surface {
    role: Role,
    destroyed: bool,
    /// Whether there is a `wl_subsurface`, which can be there without a parent.
    has_object: bool,
    parent: Option<usize>,
    sync: bool,
    /// How often it has become a subsurface. A commit from before says nothing about the order of
    /// one that has become so anew.
    times: usize,
    /// The subsurfaces from the bottom to the top, and the surface itself among them: as they are
    /// shown, and as the client wants them with the next commit.
    order: Vec<usize>,
    wanted_order: Vec<usize>,
    /// Where the client wants it in its parent, and where it is.
    wanted_place: Pair,
    place: Pair,
    /// Whether a commit of the parent that knows it was applied.
    is_placed: bool,
    pending: Commit,
    /// The commits that are not applied, by their number, and the number of the last one.
    waiting: VecDeque<(usize, Commit)>,
    last: usize,
    /// Up to which of their commits this and the subsurfaces are applied with that of the parent.
    along: BTreeMap<usize, usize>,
    size: Option<Pair>,
    region: Option<Region>,
    geometry: Option<Rect>,
    /// Not after it was taken out of its window, until something above it commits.
    shown: bool,
}

impl Surface {
    fn new(number: usize) -> Self {
        Self { order: vec![number], wanted_order: vec![number], ..Default::default() }
    }
}

/// All that is compared.
#[derive(Debug, PartialEq)]
struct Told {
    /// Nothing while there is no window.
    window: Option<Window>,
    /// The surface with the pointer, and where on it.
    pointer: Option<(usize, (f64, f64))>,
}

#[derive(Debug, PartialEq)]
struct Window {
    size: Pair,
    input: Rect,
    /// The surfaces from the bottom to the top, and whether each belongs to a popup.
    views: Vec<(usize, Rect, bool)>,
}

/// What a client has said, and what is to be told because of it.
#[derive(Clone)]
struct Model {
    surfaces: BTreeMap<usize, Surface>,
    /// Where the UI has reported the pointer, relative to the window geometry.
    point: Option<(f64, f64)>,
    /// See `Model::after()`.
    shows_early: bool,
}

impl Model {
    fn new(size: Pair) -> Self {
        let window = Surface { role: Role::Window, size: Some(size), shown: true, ..Surface::new(0) };
        Self { surfaces: BTreeMap::from([(0, window)]), point: None, shows_early: false }
    }

    fn of(&mut self, surface: usize) -> &mut Surface {
        self.surfaces.get_mut(&surface).expect("a surface")
    }

    fn exists(&self, surface: usize) -> bool {
        self.surfaces.get(&surface).is_some_and(|surface| !surface.destroyed)
    }

    fn children(&self, surface: usize) -> Vec<usize> {
        self.surfaces[&surface].order.iter().copied().filter(|child| *child != surface).collect()
    }

    /// The surface and all that is in it, parents first.
    fn below(&self, surface: usize) -> Vec<usize> {
        let mut found = vec![surface];
        let mut next = 0;
        while let Some(parent) = found.get(next) {
            found.extend(self.children(*parent));
            next += 1;
        }
        found
    }

    fn root(&self, surface: usize) -> usize {
        self.surfaces[&surface].parent.map_or(surface, |parent| self.root(parent))
    }

    fn is_sync(&self, surface: usize) -> bool {
        let Surface { sync, parent, .. } = self.surfaces[&surface];
        sync || parent.is_some_and(|parent| self.is_sync(parent))
    }

    fn popup(&self) -> Option<usize> {
        let is_popup = |(_, surface): &(&usize, &Surface)| !surface.destroyed && matches!(surface.role, Role::Popup(_));
        self.surfaces.iter().find(is_popup).map(|(popup, _)| *popup)
    }

    /// Whether a client may do this. It is false for what refers to something that an operation
    /// before would have made, but that was left out.
    fn allows(&self, op: &Op) -> bool {
        let is_shown = self.surfaces[&0].size.is_some();
        // The window has to be configured again before it may have a buffer.
        let is_usable = |surface: usize| self.exists(surface) && (surface != 0 || is_shown);
        let is_subsurface = |surface: usize| self.exists(surface) && self.surfaces[&surface].has_object;
        let is_root = |surface: usize| is_usable(surface) && self.surfaces[&surface].role != Role::Subsurface;
        match op {
            Op::Subsurface { surface, parent, .. } => {
                let is_free = self.surfaces.get(surface).is_none_or(|known| {
                    let is_free = known.role == Role::Subsurface && !known.destroyed && !known.has_object;
                    let below = self.below(*surface);
                    // See `after()`.
                    let has_single_pixel = below.iter().any(|below| self.surfaces[below].size == Some((1, 1)));
                    is_free && !below.contains(parent) && !has_single_pixel
                });
                is_free && is_usable(*parent)
            }
            Op::DestroyRole(surface) | Op::Move(surface, _) | Op::SetSync(surface, _) => is_subsurface(*surface),
            Op::DestroySurface(surface) => self.exists(*surface) && self.surfaces[surface].role == Role::Subsurface,
            Op::Stack(surface, other, _) => {
                let parent = is_subsurface(*surface).then(|| self.surfaces[surface].parent).flatten();
                surface != other && parent.is_some_and(|parent| self.surfaces[&parent].order.contains(other))
            }
            // What xdg_shell wants of a window or popup that has none comes with `Hide` and `Show`.
            Op::Attach(surface, None) => self.exists(*surface) && !is_root(*surface) && *surface != 0,
            Op::Attach(surface, _) | Op::InputRegion(surface, _) | Op::Commit(surface) => is_usable(*surface),
            Op::Geometry(surface, _) => is_root(*surface),
            Op::Hide | Op::Point(_) => is_shown,
            Op::Show(_) => !is_shown,
            Op::Popup(surface, ..) => is_shown && !self.surfaces.contains_key(surface) && self.popup().is_none(),
            Op::ClosePopup(surface) => self.popup() == Some(*surface),
        }
    }

    /// What comes of an operation, if a client may do it and the compositor is known to follow. Left
    /// out is what makes it show a subsurface with content that got a new parent before the commit of
    /// that parent is applied. There are two ways to this:
    ///
    /// - The parent is synchronized, but in a desynchronized subsurface, and something above that one
    ///   commits. The subsurface is shown at 0,0 in its parent then.
    /// - The content is a single pixel buffer: `State::taken_out()` leaves the image of that, so it is
    ///   shown right away, where it was in its parent before. See `allows()` for this one.
    fn after(&self, op: &Op) -> Option<Self> {
        if !self.allows(op) {
            return None;
        }
        let mut after = self.clone();
        after.perform(op);
        (!after.shows_early).then_some(after)
    }

    fn perform(&mut self, op: &Op) {
        match op.clone() {
            Op::Subsurface { surface, parent, place } => {
                let known =
                    self.surfaces.entry(surface).or_insert_with(|| Surface { sync: true, ..Surface::new(surface) });
                (known.has_object, known.parent, known.wanted_place) = (true, Some(parent), place);
                known.is_placed = false;
                known.times += 1;
                self.of(parent).order.push(surface);
                self.of(parent).wanted_order.push(surface);
                self.commit(parent);
            }
            Op::DestroyRole(surface) => {
                self.take_out(surface);
                // It stays synchronized, so none of its commits is applied before it has a parent
                // again.
                (self.of(surface).has_object, self.of(surface).sync) = (false, true);
            }
            Op::DestroySurface(surface) | Op::ClosePopup(surface) => {
                self.take_out(surface);
                self.children(surface).into_iter().for_each(|child| self.take_out(child));
                self.of(surface).destroyed = true;
            }
            Op::Move(surface, place) => self.of(surface).wanted_place = place,
            Op::SetSync(surface, true) => self.of(surface).sync = true,
            Op::SetSync(surface, false) => self.desynchronize(surface),
            Op::Stack(surface, other, above) => {
                let parent = self.surfaces[&surface].parent.expect("a parent");
                let order = &mut self.of(parent).wanted_order;
                order.retain(|sibling| *sibling != surface);
                let index = order.iter().position(|sibling| *sibling == other).expect("a sibling or the parent");
                order.insert(index + usize::from(above), surface);
            }
            Op::Attach(surface, size) => self.of(surface).pending.size = Some(size),
            Op::InputRegion(surface, region) => self.of(surface).pending.region = Some(region),
            Op::Commit(surface) => self.commit(surface),
            Op::Geometry(surface, geometry) => {
                self.of(surface).pending.geometry = Some(geometry);
                self.commit(surface);
            }
            // The window geometry stays: the compositor keeps it, and xdg_surface does not say.
            Op::Hide => {
                self.of(0).pending.size = Some(None);
                self.commit(0);
                if let Some(popup) = self.popup() {
                    self.perform(&Op::ClosePopup(popup));
                }
                self.point = None;
            }
            Op::Show(size) => {
                self.of(0).pending.size = Some(Some(size));
                self.commit(0);
            }
            Op::Popup(surface, place, size) => {
                let popup = Surface { role: Role::Popup(place), ..Surface::new(surface) };
                self.surfaces.insert(surface, popup);
                self.of(surface).pending.size = Some(Some(size));
                self.commit(surface);
            }
            Op::Point((x, y)) => self.point = Some((f64::from(x) / 2.0, f64::from(y) / 2.0)),
        }
    }

    /// Takes a surface from its parent, without a commit.
    fn take_out(&mut self, surface: usize) {
        for below in self.below(surface) {
            self.of(below).shown = false;
        }
        if let Some(parent) = self.of(surface).parent.take() {
            self.of(parent).order.retain(|child| *child != surface);
            self.of(parent).wanted_order.retain(|child| *child != surface);
        }
    }

    fn commit(&mut self, surface: usize) {
        let children = self.children(surface);
        let places = children.iter().map(|child| (*child, self.surfaces[child].wanted_place)).collect();
        let wanted = self.surfaces[&surface].wanted_order.iter();
        let order = wanted.map(|child| (*child, self.surfaces[child].times)).collect();
        let is_sync = self.is_sync(surface);
        let known = self.of(surface);
        known.last += 1;
        let commit = Commit { places, order, ..std::mem::take(&mut known.pending) };
        known.waiting.push_back((known.last, commit));
        for child in children {
            if is_sync {
                self.join(child, surface);
            } else if self.surfaces[&child].sync {
                self.join_all(child, surface);
            }
        }
        let known = self.of(surface);
        known.along.insert(surface, known.last);
        if !is_sync {
            self.apply(surface);
        }
    }

    /// What waits in a surface waits for its parent from now on.
    fn join(&mut self, surface: usize, parent: usize) {
        for (surface, last) in std::mem::take(&mut self.of(surface).along) {
            let known = self.of(parent).along.entry(surface).or_default();
            *known = last.max(*known);
        }
    }

    /// The same for all that waits further down. The protocol wants that to wait for the surface it
    /// is in, but smithay 0.7.0 applies it with the commit of the window.
    fn join_all(&mut self, surface: usize, parent: usize) {
        self.children(surface).into_iter().for_each(|child| self.join_all(child, surface));
        let known = self.of(surface);
        known.along.insert(surface, known.last);
        self.join(surface, parent);
    }

    /// Applies what waits for a surface, which is not synchronized.
    fn apply(&mut self, surface: usize) {
        for (changed, last) in std::mem::take(&mut self.of(surface).along) {
            while self.surfaces[&changed].waiting.front().is_some_and(|(number, _)| *number <= last) {
                let known = self.of(changed);
                let (_, commit) = known.waiting.pop_front().expect("a commit");
                known.size = commit.size.unwrap_or(known.size);
                known.region = commit.region.unwrap_or(known.region.take());
                known.geometry = commit.geometry.or(known.geometry);
                for (child, place) in commit.places {
                    if self.surfaces[&child].parent == Some(changed) {
                        (self.of(child).place, self.of(child).is_placed) = (place, true);
                    }
                }
                // Those that it does not know are above all others.
                let known = |(child, times): &(usize, usize)| {
                    let subsurface = &self.surfaces[child];
                    *child == changed || (subsurface.parent == Some(changed) && subsurface.times == *times)
                };
                let mut order: Vec<_> = commit.order.into_iter().filter(known).map(|(child, _)| child).collect();
                let new = self.surfaces[&changed].order.iter().filter(|child| !order.contains(child));
                order.extend(new.copied().collect::<Vec<_>>());
                self.of(changed).order = order;
            }
        }
        if self.surfaces[&self.root(surface)].role != Role::Subsurface {
            for below in self.below(surface) {
                self.of(below).shown = true;
                let known = &self.surfaces[&below];
                self.shows_early |= known.parent.is_some() && !known.is_placed && known.size.is_some();
            }
        }
    }

    /// What waited for the parent has nothing to wait for anymore, here and in the subsurfaces that
    /// are not synchronized any longer because of this.
    fn desynchronize(&mut self, surface: usize) {
        self.of(surface).sync = false;
        for below in self.below(surface) {
            if !self.is_sync(below) && !self.surfaces[&below].waiting.is_empty() {
                self.apply(below);
            }
        }
    }

    /// The surfaces of a window or popup that are shown, from the bottom to the top. Nothing is that
    /// is in a surface without content.
    fn shown(&self, surface: usize, (x, y): Pair) -> Vec<(usize, Rect)> {
        let known = &self.surfaces[&surface];
        let Some(size) = known.size else { return Vec::new() };
        let place = (x + known.place.0, y + known.place.1);
        let shown_in = |child: &usize| match *child == surface {
            true => known.shown.then_some((surface, Rect::new(place, size))).into_iter().collect(),
            false => self.shown(*child, place),
        };
        known.order.iter().flat_map(shown_in).collect()
    }

    /// The window geometry of a window or popup: as much of what the client has set as there is, or
    /// else all there is.
    fn geometry(&self, surface: usize) -> Rect {
        let all = self.shown(surface, (0, 0)).into_iter().map(|(_, rect)| rect);
        let all = all.reduce(Rect::around).unwrap_or(Rect(0, 0, 0, 0));
        self.surfaces[&surface].geometry.and_then(|set| set.common(all)).unwrap_or(all)
    }

    /// The window and its popup with what is shown of them, relative to the window geometry.
    fn trees(&self) -> Vec<Vec<(usize, Rect)>> {
        let window = self.geometry(0);
        let popup = self.popup().map(|popup| {
            let Role::Popup(place) = self.surfaces[&popup].role else { unreachable!() };
            let geometry = self.geometry(popup);
            self.shown(popup, (place.0 - geometry.0, place.1 - geometry.1))
        });
        [self.shown(0, (-window.0, -window.1))].into_iter().chain(popup).collect()
    }

    /// Where the UI is to take the pointer for the window. What was subtracted from a region does not
    /// count here.
    fn input(&self) -> Rect {
        let Rect(.., width, height) = self.geometry(0);
        let mut input = Rect(0, 0, width, height);
        let trees = self.trees();
        for (surface, rect) in &trees[0] {
            match &self.surfaces[surface].region {
                // The shadow of the window takes none unless the client says so.
                None if *surface == 0 => {}
                None => input = input.around(*rect),
                Some(region) => {
                    let added = region.iter().filter(|(added, _)| *added);
                    let parts = added.filter_map(|(_, part)| part.moved((rect.0, rect.1)).common(*rect));
                    input = parts.fold(input, Rect::around);
                }
            }
        }
        if let Some(popup) = self.popup() {
            let Role::Popup(place) = self.surfaces[&popup].role else { unreachable!() };
            let Rect(.., width, height) = self.geometry(popup);
            let shown = trees[1].iter().map(|(_, rect)| *rect).reduce(Rect::around);
            if let Some(area) = shown.and_then(|shown| shown.common(Rect::new(place, (width, height)))) {
                input = input.around(area);
            }
        }
        input
    }

    /// The topmost surface under the pointer that takes input there.
    fn pointer(&self) -> Option<(usize, (f64, f64))> {
        let point = self.point?;
        let trees = self.trees();
        trees.iter().rev().flat_map(|tree| tree.iter().rev()).find_map(|(surface, rect)| {
            let on_it = (point.0 - f64::from(rect.0), point.1 - f64::from(rect.1));
            let takes = self.surfaces[surface].region.as_ref().is_none_or(|region| {
                region.iter().rev().find(|(_, part)| part.has(on_it)).is_some_and(|(added, _)| *added)
            });
            (rect.has(point) && takes).then_some((*surface, on_it))
        })
    }

    fn told(&self) -> Told {
        let Rect(.., width, height) = self.geometry(0);
        let views = |(index, tree): (usize, Vec<(usize, Rect)>)| {
            tree.into_iter().map(move |(surface, rect)| (surface, rect, index > 0))
        };
        let window = self.surfaces[&0].size.map(|_| Window {
            size: (width, height),
            input: self.input(),
            views: self.trees().into_iter().enumerate().flat_map(views).collect(),
        });
        Told { window, pointer: self.pointer() }
    }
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

    fn between(&mut self, start: i32, end: i32) -> i32 {
        start + self.below((end - start) as usize) as i32
    }

    fn place(&mut self) -> Pair {
        (self.between(-30, 60), self.between(-30, 60))
    }

    fn size(&mut self) -> Pair {
        match self.below(8) {
            0 => (1, 1),
            _ => (self.between(5, 70), self.between(5, 70)),
        }
    }

    fn rect(&mut self) -> Rect {
        Rect::new(self.place(), self.size())
    }

    fn region(&mut self) -> Option<Region> {
        let count = self.below(5);
        (count < 4).then(|| (0..count).map(|_| (self.below(3) > 0, self.rect())).collect())
    }

    /// A place in halves of a pixel, mostly on something that is shown.
    fn point(&mut self, model: &Model) -> Pair {
        let shown: Vec<_> = model.trees().into_iter().rev().find(|_| self.below(3) > 0).unwrap_or_default();
        if shown.is_empty() {
            return (self.between(-60, 180), self.between(-60, 180));
        }
        let (_, Rect(x, y, width, height)) = shown[self.below(shown.len())];
        (self.between(2 * x, 2 * (x + width)), self.between(2 * y, 2 * (y + height)))
    }

    /// Something a client may do.
    fn op(&mut self, model: &Model) -> Op {
        let all: Vec<usize> = model.surfaces.keys().copied().collect();
        // There is more to go wrong in a popup, as it moves with what is in it.
        let in_popup = model.popup().map(|popup| model.below(popup));
        // Those that have lost their role. They have their content back only with a commit of the new
        // parent that is applied.
        let is_free =
            |surface: &&Surface| surface.role == Role::Subsurface && !surface.has_object && !surface.destroyed;
        let free: Vec<_> = model.surfaces.iter().filter(|(_, known)| is_free(known)).map(|(free, _)| *free).collect();
        loop {
            let from = in_popup.as_ref().filter(|_| self.below(2) == 0).unwrap_or(&all);
            let (new, surface, other) = (all.len(), from[self.below(from.len())], from[self.below(from.len())]);
            let op = match self.below(100) {
                0..=11 => Op::Subsurface { surface: new, parent: surface, place: self.place() },
                12..=17 if !free.is_empty() => {
                    let surface = free[self.below(free.len())];
                    Op::Subsurface { surface, parent: other, place: self.place() }
                }
                12..=20 => Op::DestroyRole(surface),
                21..=25 => Op::DestroySurface(surface),
                26..=32 => Op::Move(surface, self.place()),
                33..=37 => Op::SetSync(surface, self.below(3) == 0),
                38..=41 => Op::Stack(surface, other, self.below(2) == 0),
                42..=50 => Op::Attach(surface, (self.below(6) > 0).then(|| self.size())),
                51..=55 => Op::InputRegion(surface, self.region()),
                56..=68 => Op::Commit(surface),
                69..=72 => Op::Commit(0),
                73..=74 => Op::Geometry(surface, self.rect()),
                75 => Op::Hide,
                76..=79 => Op::Show(self.size()),
                80..=84 => Op::Popup(new, self.place(), self.size()),
                85 => Op::ClosePopup(surface),
                _ => Op::Point(self.point(model)),
            };
            if model.after(&op).is_some() {
                return op;
            }
        }
    }
}

fn write(seed: u64) -> Vec<Op> {
    let mut random = Random::new(seed);
    let mut model = Model::new(WINDOW);
    let mut ops = Vec::new();
    while ops.len() < STEPS {
        let op = random.op(&model);
        let mut next = vec![op.clone()];
        // Most subsurfaces get content at once, or there would seldom be any to see.
        if let Op::Subsurface { surface, parent, .. } = op {
            if random.below(4) > 0 {
                next.extend([Op::Attach(surface, Some(random.size())), Op::Commit(surface), Op::Commit(parent)]);
            }
        }
        // Many of the others are not committed before something else happens to them.
        if let Op::Stack(surface, ..) = op {
            if random.below(2) == 0 {
                next.extend(model.surfaces[&surface].parent.map(Op::Commit));
            }
        }
        for op in next {
            if let Some(after) = model.after(&op) {
                model = after;
                ops.push(op);
            }
        }
    }
    ops
}

const WINDOW: Pair = (60, 50);

/// What tells the surfaces apart: the first pixel of each has its number.
fn color_of(surface: usize) -> u32 {
    0xff00_0000 | surface as u32
}

/// The objects of the client.
type Objects = Arc<Mutex<HashMap<usize, (WlSurface, Option<WlSubsurface>)>>>;

struct World {
    model: Model,
    fixture: Fixture,
    client: Client,
    objects: Objects,
    id: u32,
}

impl World {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (client, toplevel) = fixture.client_with_window(TITLE, WINDOW.0, WINDOW.1, color_of(0));
        // The window is configured when it becomes the active one, and the client draws again.
        fixture.settle();
        let objects = Objects::default();
        let made = objects.clone();
        client.run(move |state, _| {
            // From here on only the operations commit anything.
            state.draw_when_configured = false;
            made.lock().unwrap().insert(0, (state.surface().clone(), None));
        });
        Self { model: Model::new(WINDOW), fixture, client, objects, id: toplevel.id }
    }

    /// Has the client do something with its objects.
    fn run(
        &self,
        command: impl FnOnce(&mut State, &QueueHandle<State>, &mut HashMap<usize, (WlSurface, Option<WlSubsurface>)>)
            + Send
            + 'static,
    ) {
        let objects = self.objects.clone();
        self.client.run(move |state, qh| command(state, qh, &mut objects.lock().unwrap()));
    }

    fn perform(&mut self, op: &Op) {
        let Some(after) = self.model.after(op) else { return };
        let popup = self.model.popup();
        self.model = after;
        match op.clone() {
            Op::Point((x, y)) => self.fixture.compositor.pointer_motion(self.id, x as f32 / 2.0, y as f32 / 2.0),
            Op::Show(size) => {
                let configures = || self.client.log(|log| log.configures.len());
                let before = configures();
                self.run(|_, _, objects| objects[&0].0.commit());
                self.fixture.wait("a configure", || configures() > before);
                self.run(move |state, qh, objects| {
                    attach(state, qh, &objects[&0].0, 0, Some(size));
                    objects[&0].0.commit();
                });
            }
            op => {
                let closes = popup.filter(|_| matches!(op, Op::Hide));
                self.run(move |state, qh, objects| {
                    request(&op, state, qh, objects);
                    closes.inspect(|_| state.close_popup());
                });
            }
        }
        self.check();
    }

    /// Waits until everything is as it should be, but not for long.
    fn check(&self) {
        let expected = self.model.told();
        // A popup takes a few turns to appear.
        for _ in 0..4 {
            self.fixture.catch_up();
            if self.told() == expected {
                // Clients are told a few times only what changes under a pointer that rests, until
                // the user does something.
                if let Some((x, y)) = self.model.point {
                    self.fixture.compositor.pointer_motion(self.id, x as f32, y as f32);
                }
                return;
            }
        }
        self.settled(&expected);
    }

    /// The same when nothing is to come anymore.
    fn settled(&self, expected: &Told) {
        self.fixture.settle();
        let told = self.told();
        assert!(told == *expected, "expected {expected:#?}\ntold {told:#?}");
    }

    fn told(&self) -> Told {
        let window = self.fixture.toplevel(TITLE).map(|toplevel| {
            let whole = |x: f32, y: f32, width: f32, height: f32| {
                let numbers = [x, y, width, height];
                assert!(numbers.iter().all(|number| number.fract() == 0.0), "{numbers:?} are no whole pixels");
                Rect(x as i32, y as i32, width as i32, height as i32)
            };
            let views = toplevel.views.iter().map(|view| {
                let pixels = view.image.to_rgba8_premultiplied().expect("an image with pixels");
                let pixel = pixels.as_slice()[0];
                let surface = u32::from_be_bytes([0, pixel.r, pixel.g, pixel.b]) as usize;
                (surface, whole(view.x, view.y, view.width, view.height), view.popup)
            });
            let slint_wayland_compositor::Toplevel {
                width, height, input_x, input_y, input_width, input_height, ..
            } = toplevel;
            let Rect(.., width, height) = whole(0.0, 0.0, width, height);
            Window {
                size: (width, height),
                input: whole(input_x, input_y, input_width, input_height),
                views: views.collect(),
            }
        });
        let pointer = self.client.log(|log| {
            // Nobody is told that the pointer has left a surface that is destroyed.
            let on = log.pointer_on.as_ref().filter(|surface| surface.is_alive())?;
            let objects = self.objects.lock().unwrap();
            let surface = *objects.iter().find(|(_, (surface, _))| surface == on).expect("a surface of the client").0;
            let place = log.pointer.iter().rev().find_map(|event| match event {
                PointerEvent::Enter(x, y) | PointerEvent::Motion(x, y) => Some((*x, *y)),
                _ => None,
            });
            Some((surface, place.expect("a place")))
        });
        Told { window, pointer }
    }
}

fn attach(state: &State, qh: &QueueHandle<State>, surface: &WlSurface, number: usize, size: Option<Pair>) {
    let buffer = size.map(|size| match size {
        (1, 1) => state.single_pixel_buffer(qh, color_of(number)),
        (width, height) => state.buffer(qh, width, height, color_of(number)),
    });
    surface.attach(buffer.as_ref(), 0, 0);
    surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
}

/// Has the client send what an operation is about.
fn request(
    op: &Op,
    state: &mut State,
    qh: &QueueHandle<State>,
    objects: &mut HashMap<usize, (WlSurface, Option<WlSubsurface>)>,
) {
    let role = |surface: &usize| objects[surface].1.as_ref().expect("a wl_subsurface");
    match op {
        Op::Subsurface { surface, parent, place } => {
            let parent = objects[parent].0.clone();
            let (made, role) = match objects.get(surface) {
                Some((known, _)) => {
                    let subcompositor = state.bind_again::<WlSubcompositor>(qh, 1);
                    (known.clone(), subcompositor.get_subsurface(known, &parent, qh, ()))
                }
                None => state.subsurface_in(qh, &parent, *place),
            };
            role.set_position(place.0, place.1);
            objects.insert(*surface, (made, Some(role)));
            parent.commit();
        }
        Op::DestroyRole(surface) => role(surface).destroy(),
        Op::DestroySurface(surface) => objects[surface].0.destroy(),
        Op::Move(surface, (x, y)) => role(surface).set_position(*x, *y),
        Op::SetSync(surface, true) => role(surface).set_sync(),
        Op::SetSync(surface, false) => role(surface).set_desync(),
        Op::Stack(surface, other, true) => role(surface).place_above(&objects[other].0),
        Op::Stack(surface, other, false) => role(surface).place_below(&objects[other].0),
        Op::Attach(surface, size) => attach(state, qh, &objects[surface].0, *surface, *size),
        Op::InputRegion(surface, region) => {
            let region = region.as_ref().map(|parts| {
                let region = state.compositor().create_region(qh, ());
                for (added, Rect(x, y, width, height)) in parts {
                    match added {
                        true => region.add(*x, *y, *width, *height),
                        false => region.subtract(*x, *y, *width, *height),
                    }
                }
                region
            });
            objects[surface].0.set_input_region(region.as_ref());
            region.iter().for_each(|region| region.destroy());
        }
        Op::Commit(surface) => objects[surface].0.commit(),
        Op::Geometry(0, Rect(x, y, width, height)) => state.set_window_geometry(*x, *y, *width, *height),
        Op::Geometry(_, Rect(x, y, width, height)) => state.set_popup_geometry(*x, *y, *width, *height),
        Op::Hide => {
            attach(state, qh, &objects[&0].0, 0, None);
            objects[&0].0.commit();
        }
        Op::Popup(surface, place, size) => {
            state.open_popup(qh, place.0, place.1, size.0, size.1, color_of(*surface));
            objects.insert(*surface, (state.popup_surface().clone(), None));
        }
        Op::ClosePopup(_) => state.close_popup(),
        Op::Show(_) | Op::Point(_) => unreachable!("done by the test"),
    }
}

/// Plays a list. Returns how many operations had begun when it failed.
fn play(seed: u64, ops: &[Op], loud: bool) -> Option<usize> {
    let begun = std::cell::Cell::new(0);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut world = World::new();
        for op in ops {
            begun.set(begun.get() + 1);
            world.perform(op);
        }
        world.settled(&world.model.told());
    }));
    let begun = begun.get();
    if result.is_ok() {
        return None;
    }
    if loud {
        let mut text = format!("random_bounds: seed {seed} failed, after these operations:\n");
        for (index, op) in ops[..begun].iter().enumerate() {
            text += &format!("{index:4} {op:?}\n");
        }
        eprint!("{text}");
    }
    Some(begun)
}

/// Leaves out what the failure does not need: ever smaller pieces, as long as it still fails.
fn reduce(seed: u64, mut ops: Vec<Op>) {
    let mut piece = ops.len() / 2;
    while piece > 0 {
        let (mut start, before) = (0, ops.len());
        while start < ops.len() {
            let mut fewer = ops.clone();
            fewer.drain(start..(start + piece).min(ops.len()));
            match play(seed, &fewer, false) {
                Some(begun) => {
                    fewer.truncate(begun);
                    ops = fewer;
                }
                None => start += piece,
            }
        }
        // Something may not be needed anymore once what comes after it is gone.
        if piece > 1 || ops.len() == before {
            piece /= 2;
        }
    }
    play(seed, &ops, true);
}

fn setting(name: &str) -> Option<u64> {
    let value = std::env::var(format!("RANDOM_BOUNDS_{name}")).ok()?;
    Some(value.parse().unwrap_or_else(|_| panic!("RANDOM_BOUNDS_{name} is to be a number, not {value:?}")))
}

pub fn random_bounds() {
    let replay = setting("REPLAY");
    let first = replay.or(setting("SEED")).unwrap_or(*DEFAULT_SEEDS.start());
    let seconds = setting("SECONDS").filter(|_| replay.is_none());
    let began = Instant::now();
    let mut failed = Vec::new();
    let mut count = 0;
    while match seconds {
        Some(seconds) => began.elapsed() < Duration::from_secs(seconds),
        None => count < if replay.is_some() { 1 } else { DEFAULT_SEEDS.count() as u64 },
    } {
        let seed = first + count;
        count += 1;
        let ops = write(seed);
        if let Some(begun) = play(seed, &ops, true) {
            failed.push(seed);
            if setting("REDUCE").is_some() {
                reduce(seed, ops[..begun].to_vec());
            }
        }
    }
    if replay.is_some() || seconds.is_some() {
        eprintln!("random_bounds: {count} seeds from {first} on, {} failed, in {:?}", failed.len(), began.elapsed());
    }
    let some = &failed[..failed.len().min(20)];
    assert!(failed.is_empty(), "{} of {count} seeds failed: {some:?}", failed.len());
}
