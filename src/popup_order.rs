//! Which popup is above which.

use std::collections::{HashMap, HashSet};

use smithay::desktop::utils::under_from_surface_tree;
use smithay::desktop::{PopupKind, PopupManager, Window, WindowSurfaceType};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource as _;
use smithay::utils::{Logical, Point};

/// A popup, and where its window geometry is relative to that of its toplevel.
type Placed = (PopupKind, Point<i32, Logical>);

/// The popups of a toplevel from the bottom to the top. Every popup comes after its parent, and
/// what is in a popup comes right after it, so below whatever is above that popup. Those of one
/// parent are in the order smithay has them, the one that was made last on top.
///
/// Smithay gives them the other way round where they are nested: a submenu before its menu.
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

/// The surface of a window or its popups that takes the pointer at a position, and where that
/// surface is, both relative to the main surface. Of popups that overlap it is the one on top.
///
/// `Window::surface_under()` takes the lower one of two popups with the same parent.
pub fn surface_under(window: &Window, point: Point<f64, Logical>) -> Option<(WlSurface, Point<i32, Logical>)> {
    let toplevel = window.toplevel()?.wl_surface();
    let in_popup = bottom_to_top(toplevel).into_iter().rev().find_map(|(popup, location)| {
        let origin = window.geometry().loc + location - popup.geometry().loc;
        under_from_surface_tree(popup.wl_surface(), point, origin, WindowSurfaceType::ALL)
    });
    in_popup.or_else(|| window.surface_under(point, WindowSurfaceType::TOPLEVEL | WindowSurfaceType::SUBSURFACE))
}
