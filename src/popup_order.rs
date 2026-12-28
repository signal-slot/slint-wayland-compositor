//! Which popup is above which, and which surface is on top at a position.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::desktop::{PopupKind, PopupManager};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource as _;
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::compositor::{
    with_states, with_surface_tree_downward, with_surface_tree_upward, SurfaceAttributes, SurfaceData, TraversalAction,
};

use crate::measured::MeasuredWindow;

/// A popup, and where its window geometry is relative to that of its toplevel.
type Placed = (PopupKind, Point<i32, Logical>);

/// When the popup of a surface was made: the later, the higher the number.
#[derive(Default)]
struct Age(AtomicU64);

/// Notes that a surface has become a popup, which is above all made before it. To be called for
/// every new popup, also for one whose surface was a popup before.
pub fn note_new(popup: &WlSurface) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let age = NEXT.fetch_add(1, Ordering::Relaxed);
    with_states(popup, |states| {
        states.data_map.insert_if_missing_threadsafe(Age::default);
        if let Some(Age(noted)) = states.data_map.get::<Age>() {
            noted.store(age, Ordering::Relaxed);
        }
    });
}

fn age(popup: &WlSurface) -> u64 {
    with_states(popup, |states| states.data_map.get::<Age>().map_or(0, |Age(age)| age.load(Ordering::Relaxed)))
}

/// The popups of a toplevel from the bottom to the top. Every popup comes after its parent, and
/// what is in a popup comes right after it, so below whatever is above that popup. Those of one
/// parent are in the order they were made in ([`note_new`]), the last one on top.
///
/// The order smithay gives them in says nothing here. It has a submenu before its menu, and which
/// of two popups of one parent comes first differs between its versions.
#[allow(clippy::mutable_key_type)] // neither the hash nor `==` of an id read what can change
pub fn bottom_to_top(toplevel: &WlSurface) -> Vec<Placed> {
    let popups: Vec<Placed> = PopupManager::popups_for_surface(toplevel).collect();
    let known: HashSet<ObjectId> = popups.iter().map(|(popup, _)| popup.wl_surface().id()).collect();
    // By their parent. Smithay leaves out what is in a popup that is gone, so the parent should be
    // there. If it is not, the popup counts as one of the toplevel, as it does for smithay.
    let mut children: HashMap<ObjectId, Vec<Placed>> = HashMap::new();
    for (popup, location) in popups {
        let parent = match &popup {
            PopupKind::Xdg(popup) => popup.get_parent_surface().map(|parent| parent.id()),
            PopupKind::InputMethod(_) => None,
        };
        let parent = parent.filter(|parent| known.contains(parent)).unwrap_or_else(|| toplevel.id());
        children.entry(parent).or_default().push((popup, location));
    }
    for siblings in children.values_mut() {
        siblings.sort_by_cached_key(|(popup, _)| age(popup.wl_surface()));
    }
    // What is still to be placed, the next one last. The children of a popup are taken out when it
    // is placed, so this ends whatever the parents are.
    let mut ordered = Vec::with_capacity(known.len());
    let mut waiting = children.remove(&toplevel.id()).unwrap_or_default();
    waiting.reverse();
    while let Some(next) = waiting.pop() {
        let above = children.remove(&next.0.wl_surface().id()).unwrap_or_default();
        waiting.extend(above.into_iter().rev());
        ordered.push(next);
    }
    ordered
}

/// The window geometry of a popup: the part of what the client has set that its surfaces cover, as
/// xdg_shell has it. Without one, or if it is nowhere near them, it is all that they cover.
///
/// smithay does the same for a toplevel (`Window::geometry()`), but gives that of a popup the way
/// it was set, which can be some two billion pixels wide and high. Subsurfaces that do not count
/// are left out, see [`counted_bounds`].
pub fn popup_geometry(popup: &PopupKind, counts: impl Fn(&WlSurface, &SurfaceData) -> bool) -> Rectangle<i32, Logical> {
    let covered = counted_bounds(popup.wl_surface(), counts);
    popup.geometry().intersection(covered).filter(|geometry| !geometry.is_empty()).unwrap_or(covered)
}

/// What a window or a popup covers, relative to its main surface: that, whatever becomes of its
/// buffer, and the subsurfaces that count. One that is not shown does not (`State::counts()`), or
/// it would make the window larger, or move what is shown, by something nobody can see.
pub fn counted_bounds(root: &WlSurface, counts: impl Fn(&WlSurface, &SurfaceData) -> bool) -> Rectangle<i32, Logical> {
    bounds_of(root, Point::default(), |surface, states| surface == root || counts(surface, states)).unwrap_or_default()
}

/// The rectangle around those surfaces of a tree that are shown, with the root at `origin`. None
/// if none is. A surface that is not shown can have subsurfaces that are.
pub fn shown_bounds(
    root: &WlSurface,
    origin: Point<i32, Logical>,
    is_shown: impl Fn(&WlSurface) -> bool,
) -> Option<Rectangle<i32, Logical>> {
    bounds_of(root, origin, |surface, _| is_shown(surface))
}

fn bounds_of(
    root: &WlSurface,
    origin: Point<i32, Logical>,
    is_in: impl Fn(&WlSurface, &SurfaceData) -> bool,
) -> Option<Rectangle<i32, Logical>> {
    let mut bounds: Option<Rectangle<i32, Logical>> = None;
    with_surface_tree_upward(
        root,
        origin,
        |_, states, location| match shown_area(states, *location) {
            Some(area) => TraversalAction::DoChildren(area.loc),
            None => TraversalAction::SkipChildren,
        },
        |surface, states, location| {
            let Some(area) = shown_area(states, *location).filter(|_| is_in(surface, states)) else { return };
            bounds = Some(bounds.map_or(area, |bounds| bounds.merge(area)));
        },
        |_, _, _| true,
    );
    bounds
}

/// The surface of a window or its popups that takes the pointer at a position, and where that
/// surface is, both relative to the main surface. Of those that overlap it is the one that is
/// drawn on top, among popups as well as among subsurfaces. What `is_shown` denies takes nothing:
/// a client can keep a popup or a subsurface whose buffer is refused. `counts` is for where the
/// popups are, see [`popup_geometry`].
///
/// `Window::surface_under()` takes the lower one of two popups with the same parent, and a
/// subsurface that is below its parent rather than the parent.
pub fn surface_under(
    window: &MeasuredWindow,
    point: Point<f64, Logical>,
    is_shown: impl Fn(&WlSurface) -> bool,
    counts: impl Fn(&WlSurface, &SurfaceData) -> bool,
) -> Option<(WlSurface, Point<i32, Logical>)> {
    let toplevel = window.toplevel()?.wl_surface();
    let in_popup = bottom_to_top(toplevel).into_iter().rev().find_map(|(popup, location)| {
        let origin = window.geometry().loc + location - popup_geometry(&popup, &counts).loc;
        surface_in_tree(popup.wl_surface(), point, origin, &is_shown)
    });
    in_popup.or_else(|| surface_in_tree(toplevel, point, Point::default(), &is_shown))
}

/// The same for a surface at `origin` and its subsurfaces.
///
/// It goes through them from the top to the bottom and ends at the first that takes the pointer.
/// This runs for every motion, and a tree can have as many surfaces as `crate::limits` allows.
fn surface_in_tree(
    root: &WlSurface,
    point: Point<f64, Logical>,
    origin: Point<i32, Logical>,
    is_shown: &dyn Fn(&WlSurface) -> bool,
) -> Option<(WlSurface, Point<i32, Logical>)> {
    let found = RefCell::new(None);
    with_surface_tree_downward(
        root,
        origin,
        |_, states, location| {
            // Smithay asks after a surface and all of its children whether to go on, but what is
            // below a surface can be among its children.
            if found.borrow().is_some() {
                return TraversalAction::Break;
            }
            match shown_area(states, *location) {
                Some(area) => TraversalAction::DoChildren(area.loc),
                // Nothing that is in a surface without content is shown.
                None => TraversalAction::SkipChildren,
            }
        },
        |surface, states, location| {
            if found.borrow().is_some() {
                return;
            }
            let Some(area) = shown_area(states, *location) else { return };
            if area.to_f64().contains(point) && takes_input(states, point - area.loc.to_f64()) && is_shown(surface) {
                *found.borrow_mut() = Some((surface.clone(), area.loc));
            }
        },
        |_, _, _| found.borrow().is_none(),
    );
    found.into_inner()
}

/// Where a surface is, given where its parent is (or itself, if it has none), if it has content.
fn shown_area(states: &SurfaceData, parent: Point<i32, Logical>) -> Option<Rectangle<i32, Logical>> {
    let view = states.data_map.get::<RendererSurfaceStateUserData>()?.lock().unwrap().view()?;
    Some(Rectangle::new(parent + view.offset, view.dst))
}

/// Whether the input region of a surface has a position within it. Without a region all of it has.
fn takes_input(states: &SurfaceData, point: Point<f64, Logical>) -> bool {
    let mut attributes = states.cached_state.get::<SurfaceAttributes>();
    // Rounded down, as a region has the whole of its pixels: 9.6 is in one from 0 to 10.
    attributes.current().input_region.as_ref().is_none_or(|region| region.contains(point.to_i32_floor::<i32>()))
}
