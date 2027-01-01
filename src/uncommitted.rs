//! Keeps what a client has not committed yet from being applied.
//!
//! When a surface commits that is not a synchronized subsurface, smithay 0.7.0 commits all
//! synchronized subsurfaces below it as well, with whatever their client has said about them so
//! far. A client that is in the middle of describing a subsurface is shown half of it then, or is
//! disconnected for a source that does not fit the buffer it was about to replace.
//!
//! For such a commit, what is pending on these subsurfaces therefore makes way for what is left
//! of their own last commit, which smithay then commits once more without changing anything. Not
//! so their position ([`SubsurfaceCachedState`]), which is applied with a commit of the parent.
//!
//! The other way around, smithay leaves what was committed waiting when a subsurface becomes
//! desynchronized, although there is nothing to wait for anymore. [`apply_waiting()`] has it
//! applied, with one more commit that says nothing new.
//!
//! Where a subsurface is, smithay takes from what is pending when the subsurface commits, and not
//! from the commit of the parent that said so. That one may still wait, for its own parent or for
//! a barrier, or not be made yet. [`place_subsurfaces()`] therefore goes by [`Positions`].
//!
//! Which subsurface is above which is state of the parent as well, but smithay changes the order
//! of its list with the request. That list is what the next commit of the parent says, and
//! [`Positions`] takes it along. What is shown, and what has the pointer, goes by the order of the
//! last commit that was applied: [`walk_upward()`] and [`walk_downward()`] go through a tree in it.
//!
//! That a surface is a subsurface at all takes effect with the commit of its parent, too. Until one
//! that knows it is applied, it is not shown, and neither is what is in it: see [`is_placed()`].

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_subsurface::{self, WlSubsurface};
use smithay::reexports::wayland_server::protocol::wl_surface::{self, WlSurface};
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, Resource, Weak};
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{
    add_pre_commit_hook, get_children, get_parent, get_role, is_sync_subsurface, with_states, with_surface_tree_upward,
    Cacheable, CompositorState, SubsurfaceCachedState, SubsurfaceUserData, SurfaceAttributes, SurfaceData,
    SurfaceUserData, TraversalAction, SUBSURFACE_ROLE,
};
use smithay::wayland::fifo::FifoCachedState;
use smithay::wayland::presentation::PresentationFeedbackCachedState;
use smithay::wayland::viewporter::ViewportCachedState;

use crate::limits::{has_waiting_commits, Kept, KeptRegions, Sent};
use crate::state::State;

// Here only until the protocol is offered: then it moves to `src/lib.rs`, where the other modules are.
#[path = "color_representation.rs"]
mod color_representation;

/// The states that requests of a client change before the commit they are for. One that only
/// changes while its surface commits, in a hook, has nothing in it that is not committed.
const STATES: [CachedState; 7] = [
    CachedState::of::<SurfaceAttributes>(),
    CachedState::of::<ViewportCachedState>(),
    CachedState::of::<PresentationFeedbackCachedState>(),
    CachedState::of::<FifoCachedState>(),
    CachedState::of::<color_representation::Representation>(),
    // Counts along with the others, frame callbacks and feedback that were asked for included.
    CachedState::of::<Sent>(),
    // Counts the regions in the attributes.
    CachedState::of::<KeptRegions>(),
];

/// What there is to do with a cached state, whatever its type.
struct CachedState {
    note_commit: fn(&SurfaceData, &DisplayHandle),
    swap: fn(&SurfaceData),
}

/// What is left of a cached state when its surface has committed: what counts until the client
/// says something else, and nothing of what is for a single commit, like the buffer. While a
/// parent commits, this has what is pending instead.
#[derive(Default)]
struct Committed<T>(Mutex<T>);

impl CachedState {
    const fn of<T: Cacheable + Default + Send + 'static>() -> Self {
        Self { note_commit: note_commit::<T>, swap: swap::<T> }
    }
}

/// Notes what is left of a state right after it was committed.
fn note_commit<T: Cacheable + Default + Send + 'static>(states: &SurfaceData, display: &DisplayHandle) {
    // As long as there is no such state, nothing in it differs from the default.
    if states.cached_state.has::<T>() {
        let committed = states.cached_state.get::<T>().pending().commit(display);
        *states.data_map.get_or_insert_threadsafe(Committed::<T>::default).0.lock().unwrap() = committed;
    }
}

/// Exchanges what is pending with what is left of the last commit. If there was none, that is
/// the default.
fn swap<T: Cacheable + Default + Send + 'static>(states: &SurfaceData) {
    if states.cached_state.has::<T>() {
        let mut committed = states.data_map.get_or_insert_threadsafe(Committed::<T>::default).0.lock().unwrap();
        std::mem::swap(states.cached_state.get::<T>().pending(), &mut committed);
    }
}

/// The subsurfaces whose pending state smithay commits together with a surface.
pub fn committed_along(surface: &WlSurface) -> Vec<WlSurface> {
    if is_sync_subsurface(surface) {
        return Vec::new();
    }
    let mut found: Vec<_> = get_children(surface).into_iter().filter(is_sync_subsurface).collect();
    let mut next = 0;
    // Whatever is in a synchronized subsurface is synchronized, too.
    while let Some(parent) = found.get(next) {
        found.extend(get_children(parent));
        next += 1;
    }
    found
}

/// Runs the commit of a surface without what its client has not committed for the subsurfaces
/// below it. Every commit has to go through this.
pub fn keep_during_commit(surface: &WlSurface, display: &DisplayHandle, commit: impl FnOnce()) {
    let swap_all = |surfaces: &[WlSurface]| {
        for surface in surfaces {
            with_states(surface, |states| STATES.iter().for_each(|state| (state.swap)(states)));
        }
    };
    let subsurfaces = committed_along(surface);
    swap_all(&subsurfaces);
    commit();
    swap_all(&subsurfaces);
    with_states(surface, |states| STATES.iter().for_each(|state| (state.note_commit)(states, display)));
    note_positions(surface);
}

/// What makes a surface a subsurface.
struct Role {
    subsurface: Weak<WlSubsurface>,
    /// No other has the same, also not one the surface had before.
    number: u64,
    /// Where the last commit of its parent put it, if there was any since it is a subsurface. The
    /// position is state of the parent, but smithay has it go along with the commits of the
    /// subsurface.
    position: Option<Point<i32, Logical>>,
    /// The same for the last commit of the parent that was applied. None until there is one that
    /// knows this role.
    applied: Option<Point<i32, Logical>>,
}

/// Has to be called for every new subsurface.
pub fn note_role(surface: &WlSurface, subsurface: &WlSubsurface) {
    // Weak, as the object has a reference to the surface.
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let role = Role { subsurface: subsurface.downgrade(), number, position: None, applied: None };
    with_states(surface, |states| {
        *states.data_map.get_or_insert_threadsafe(Mutex::<Option<Role>>::default).lock().unwrap() = Some(role);
    });
    // It begins on top, also if the parent had it further down before.
    if let Some(parent) = get_parent(surface) {
        let mut order = applied_order(&parent);
        order.retain(|child| child != surface);
        order.push(surface.clone());
        set_applied_order(&parent, &order);
    }
}

fn with_role<T>(surface: &WlSurface, f: impl FnOnce(&mut Role) -> T) -> Option<T> {
    with_states(surface, |states| states.data_map.get::<Mutex<Option<Role>>>()?.lock().unwrap().as_mut().map(f))
}

/// Whether a surface is where its parent has it: a commit of the parent was applied since it is a
/// subsurface of that. Always true for a surface that never was one. Before that, neither the surface
/// nor what is in it may be shown or count for anything.
///
/// This is about the surface alone. Those it is in may not be placed either, see [`is_shown_in_root()`].
pub fn is_placed(states: &SurfaceData) -> bool {
    let Some(role) = states.data_map.get::<Mutex<Option<Role>>>() else { return true };
    role.lock().unwrap().as_ref().is_none_or(|role| role.applied.is_some())
}

/// Whether a surface and all it is in are placed, up to one that is no subsurface. It is false for a
/// surface that was taken out of its window, and for those in it.
pub fn is_shown_in_root(surface: &WlSurface) -> bool {
    let mut part = surface.clone();
    while let Some(parent) = get_parent(&part) {
        if !with_states(&part, is_placed) {
            return false;
        }
        part = parent;
    }
    get_role(&part) != Some(SUBSURFACE_ROLE)
}

fn with_position<T>(surface: &WlSurface, f: impl FnOnce(&mut SubsurfaceCachedState) -> T) -> T {
    with_states(surface, |states| f(states.cached_state.get::<SubsurfaceCachedState>().current()))
}

/// The subsurfaces of a surface and the surface itself, each with its place from the bottom to the
/// top, as the last commit of the surface that was applied has them. Those that are gone since stay
/// in here until the next one.
#[derive(Default)]
struct AppliedOrder(Mutex<HashMap<ObjectId, usize>>);

#[allow(clippy::mutable_key_type)] // neither the hash nor `==` of an id read what can change
fn set_applied_order(parent: &WlSurface, order: &[WlSurface]) {
    let places = order.iter().enumerate().map(|(place, child)| (child.id(), place)).collect();
    with_states(parent, |states| {
        *states.data_map.get_or_insert_threadsafe(AppliedOrder::default).0.lock().unwrap() = places;
    });
}

/// The subsurfaces of a surface and the surface itself from the bottom to the top, as they are
/// to be shown.
fn applied_order(parent: &WlSurface) -> Vec<WlSurface> {
    let mut order = get_children(parent);
    order.insert(0, parent.clone());
    if order.len() > 1 {
        with_states(parent, |states| {
            if let Some(AppliedOrder(places)) = states.data_map.get() {
                let places = places.lock().unwrap();
                // Every subsurface got a place when it was made, see `note_role()`.
                order.sort_by_cached_key(|child| places.get(&child.id()).copied().unwrap_or(usize::MAX));
            }
        });
    }
    order
}

/// The same as the client wants it, which is how the next commit of the surface has it.
fn wanted_order(parent: &WlSurface) -> Vec<WlSurface> {
    let mut order = Vec::new();
    with_surface_tree_upward(
        parent,
        (),
        |surface, _, _| match surface == parent {
            true => TraversalAction::DoChildren(()),
            false => TraversalAction::SkipChildren,
        },
        |surface, _, _| order.push(surface.clone()),
        |_, _, _| true,
    );
    order
}

/// What is worked out for the subsurfaces of a surface from what was for that, or `None` to leave
/// them out.
type Descend<'a, T> = &'a mut dyn FnMut(&WlSurface, &SurfaceData, &T) -> Option<T>;
type Visit<'a, T> = &'a mut dyn FnMut(&WlSurface, &SurfaceData, &T) -> ControlFlow<()>;

/// Visits a surface and its subsurfaces from the bottom to the top, in the order they are shown in.
/// smithay's `with_surface_tree_upward()` does so in the order the client wants after its next
/// commit: that is for what does not depend on the order. Each surface is visited with what
/// `descend` gave for its parent. Subsurfaces that are not placed are left out with all that is in
/// them. `crate::limits` bounds how deep this goes.
pub fn walk_upward<T>(root: &WlSurface, initial: &T, descend: Descend<T>, visit: Visit<T>) {
    let _ = walk(root, initial, false, descend, visit);
}

/// The same from the top to the bottom.
pub fn walk_downward<T>(root: &WlSurface, initial: &T, descend: Descend<T>, visit: Visit<T>) {
    let _ = walk(root, initial, true, descend, visit);
}

fn walk<T>(surface: &WlSurface, given: &T, downward: bool, descend: Descend<T>, visit: Visit<T>) -> ControlFlow<()> {
    let Some(inner) = with_states(surface, |states| descend(surface, states, given)) else {
        return with_states(surface, |states| visit(surface, states, given));
    };
    let mut order = applied_order(surface);
    if downward {
        order.reverse();
    }
    for child in &order {
        if child == surface {
            with_states(surface, |states| visit(surface, states, given))?;
        } else if with_states(child, is_placed) {
            walk(child, &inner, downward, descend, visit)?;
        }
    }
    ControlFlow::Continue(())
}

/// A subsurface in the commit of its parent, or the parent itself between those below and above it.
struct Placed {
    surface: Weak<WlSurface>,
    /// The number of what made it one. The parent has none here, even if it is a subsurface itself.
    role: Option<u64>,
    /// Says nothing for the parent.
    position: Point<i32, Logical>,
}

/// Where a commit of a surface puts the subsurfaces it has, and which is above which. It goes
/// through smithay's queue with the commit. The last one there is has all of them.
#[derive(Default)]
struct Positions {
    /// From the bottom to the top.
    all: Vec<Placed>,
    /// Counts the subsurfaces.
    _kept: Kept,
}

impl Cacheable for Positions {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        if !self.all.is_empty() {
            *into = self;
        }
    }
}

/// Has to be called for every new surface.
pub fn track_surface(surface: &WlSurface) {
    add_pre_commit_hook::<State, _>(surface, |state, _, surface| {
        // This is no commit of the client, which may have said something else since its last one.
        if state.applies_waiting {
            return;
        }
        let count = get_children(surface).len();
        if count == 0 {
            return;
        }
        let placed = |child: &WlSurface| Placed {
            surface: child.downgrade(),
            role: with_role(child, |role| role.number).filter(|_| child != surface),
            position: with_states(child, |states| {
                states.cached_state.get::<SubsurfaceCachedState>().pending().location
            }),
        };
        let all = wanted_order(surface).iter().map(placed).collect();
        let positions = Positions { all, _kept: Kept::new(surface, count) };
        with_states(surface, |states| *states.cached_state.get::<Positions>().pending() = positions);
    });
}

/// The state of a surface was applied: puts its subsurfaces where that has them, in its order, and
/// itself where its parent has it. This has to come before smithay looks at the positions.
#[allow(clippy::mutable_key_type)] // neither the hash nor `==` of an id read what can change
pub fn place_subsurfaces(surface: &WlSurface) {
    // A synchronized one, too: with the commit of the window, smithay applies the pending position
    // of those further down, although their parent has not committed.
    if let Some(position) = with_role(surface, |role| role.applied).flatten() {
        with_position(surface, |state| state.location = position);
    }
    let positions = with_states(surface, |states| {
        if states.cached_state.has::<Positions>() {
            std::mem::take(states.cached_state.get::<Positions>().current()).all
        } else {
            Default::default()
        }
    });
    if positions.is_empty() {
        return;
    }
    let mut order = Vec::with_capacity(positions.len());
    for Placed { surface: child, role: noted, position } in positions {
        if child == *surface {
            order.push(surface.clone());
            continue;
        }
        // It may have got another parent since.
        let Some(child) = child.upgrade().ok().filter(|child| get_parent(child).as_ref() == Some(surface)) else {
            continue;
        };
        // One that has become a subsurface anew is unknown to this commit, and stays on top and out
        // of sight until the parent says something else.
        let was_it = with_role(&child, |role| {
            let was_it = noted == Some(role.number);
            if was_it {
                role.applied = Some(position);
            }
            was_it
        });
        if was_it == Some(true) {
            with_position(&child, |state| state.location = position);
            order.push(child);
        }
    }
    // As are all that were made since that commit.
    let known: HashSet<ObjectId> = order.iter().map(Resource::id).collect();
    order.extend(applied_order(surface).into_iter().filter(|child| !known.contains(&child.id())));
    set_applied_order(surface, &order);
}

/// Notes where a surface that has committed has its subsurfaces.
fn note_positions(surface: &WlSurface) {
    for child in get_children(surface) {
        let position =
            with_states(&child, |states| states.cached_state.get::<SubsurfaceCachedState>().pending().location);
        with_role(&child, |role| role.position = Some(position));
    }
}

/// Applies the commits that waited for the parent of a subsurface that has just become
/// desynchronized, and those of the subsurfaces below that became so with it. What was not
/// committed, and what waits for a surface that has not committed since, is left as it is.
pub fn apply_waiting(
    state: &mut State,
    client: &Client,
    surface: &WlSurface,
    display: &DisplayHandle,
    data_init: &mut DataInit<'_, State>,
) {
    // The role object can outlive the surface. smithay applies no commit of a surface that is
    // gone but keeps each, so they would pile up without a limit.
    if !surface.is_alive() {
        return;
    }
    let mut below = vec![surface.clone()];
    let mut next = 0;
    while let Some(surface) = below.get(next) {
        below.extend(get_children(surface));
        next += 1;
    }
    let waited: Vec<_> = below.iter().filter(|surface| has_waiting_commits(surface)).cloned().collect();
    if waited.is_empty() {
        return;
    }

    // What waited for a barrier that is cleared must not be taken for a part of this.
    state.apply_released();
    state.applies_waiting = true;
    // Parents come first: what waited in their commits is older than what still waits below.
    for surface in below.iter().filter(|surface| !is_sync_subsurface(surface)) {
        // It may have been applied with the one above, or be gone, if that ended the client.
        if surface.is_alive() && has_waiting_commits(surface) {
            commit_again(state, client, surface, display, data_init);
        }
    }
    state.applies_waiting = false;

    // With all of a surface applied, its subsurfaces are where its last commit had them.
    for surface in waited.iter().filter(|surface| !has_waiting_commits(surface)) {
        for child in get_children(surface) {
            if let Some(position) = with_role(&child, |role| role.position).flatten() {
                with_position(&child, |state| state.location = position);
            }
        }
    }
    // The commits had smithay look at the positions before they were put right.
    on_commit_buffer_handler::<State>(surface);
    state.update_bounds(surface);
}

/// Commits what is left of the last commit of a surface once more, which has smithay apply those
/// that waited.
fn commit_again(
    state: &mut State,
    client: &Client,
    surface: &WlSurface,
    display: &DisplayHandle,
    data_init: &mut DataInit<'_, State>,
) {
    // smithay would also apply what waits in the synchronized subsurfaces, which may have been
    // committed after this surface was. It leaves out those that are not synchronized.
    let synchronized: Vec<WlSubsurface> = get_children(surface)
        .iter()
        .filter(|child| is_sync_subsurface(child))
        .filter_map(|child| with_role(child, |role| role.subsurface.upgrade().ok()).flatten())
        .collect();
    let request_all =
        |state: &mut State, data_init: &mut DataInit<'_, State>, request: fn() -> wl_subsurface::Request| {
            for subsurface in &synchronized {
                let Some(data) = subsurface.data::<SubsurfaceUserData>() else { continue };
                <CompositorState as Dispatch<_, _, State>>::request(
                    state,
                    client,
                    subsurface,
                    request(),
                    data,
                    display,
                    data_init,
                );
            }
        };
    let swap_all = || with_states(surface, |states| STATES.iter().for_each(|state| (state.swap)(states)));
    // The parent has not committed, so the surface stays where that has put it. One that the
    // parent does not know yet is nowhere, and is placed with the commit that does.
    let was_placed = with_role(surface, |role| role.position.is_some()).unwrap_or(false);
    let position = was_placed.then(|| with_position(surface, |state| state.location));

    request_all(state, data_init, || wl_subsurface::Request::SetDesync);
    swap_all();
    if let Some(data) = surface.data::<SurfaceUserData>() {
        let request = wl_surface::Request::Commit;
        <CompositorState as Dispatch<_, _, State>>::request(state, client, surface, request, data, display, data_init);
    }
    swap_all();
    request_all(state, data_init, || wl_subsurface::Request::SetSync);
    if let Some(position) = position {
        with_position(surface, |state| state.location = position);
    }
}
