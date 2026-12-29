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

use std::sync::Mutex;

use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::reexports::wayland_server::protocol::wl_subsurface::{self, WlSubsurface};
use smithay::reexports::wayland_server::protocol::wl_surface::{self, WlSurface};
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, Resource, Weak};
use smithay::utils::{Logical, Point};
use smithay::wayland::compositor::{
    add_pre_commit_hook, get_children, get_parent, is_sync_subsurface, with_states, Cacheable, CompositorState,
    SubsurfaceCachedState, SubsurfaceUserData, SurfaceAttributes, SurfaceData, SurfaceUserData,
};
use smithay::wayland::fifo::FifoCachedState;
use smithay::wayland::presentation::PresentationFeedbackCachedState;
use smithay::wayland::viewporter::ViewportCachedState;

use crate::limits::{has_waiting_commits, Kept, KeptRegions, Sent};
use crate::state::State;

/// The states that requests of a client change before the commit they are for. One that only
/// changes while its surface commits, in a hook, has nothing in it that is not committed.
const STATES: [CachedState; 6] = [
    CachedState::of::<SurfaceAttributes>(),
    CachedState::of::<ViewportCachedState>(),
    CachedState::of::<PresentationFeedbackCachedState>(),
    CachedState::of::<FifoCachedState>(),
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
    /// Where the last commit of its parent put it, if there was any since it is a subsurface. The
    /// position is state of the parent, but smithay has it go along with the commits of the
    /// subsurface.
    position: Option<Point<i32, Logical>>,
    /// The same for the last commit of the parent that was applied.
    applied: Option<Point<i32, Logical>>,
}

/// Has to be called for every new subsurface.
pub fn note_role(surface: &WlSurface, subsurface: &WlSubsurface) {
    // Weak, as the object has a reference to the surface.
    let role = Role { subsurface: subsurface.downgrade(), position: None, applied: None };
    with_states(surface, |states| {
        *states.data_map.get_or_insert_threadsafe(Mutex::<Option<Role>>::default).lock().unwrap() = Some(role);
    });
}

fn with_role<T>(surface: &WlSurface, f: impl FnOnce(&mut Role) -> T) -> Option<T> {
    with_states(surface, |states| states.data_map.get::<Mutex<Option<Role>>>()?.lock().unwrap().as_mut().map(f))
}

fn with_position<T>(surface: &WlSurface, f: impl FnOnce(&mut SubsurfaceCachedState) -> T) -> T {
    with_states(surface, |states| f(states.cached_state.get::<SubsurfaceCachedState>().current()))
}

/// Where a commit of a surface puts the subsurfaces it has. It goes through smithay's queue with
/// the commit. The last one there is has all of them.
#[derive(Default)]
struct Positions {
    all: Vec<(Weak<WlSurface>, Point<i32, Logical>)>,
    /// Counts them.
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
        let children = get_children(surface);
        if children.is_empty() {
            return;
        }
        let position = |child: &WlSurface| {
            with_states(child, |states| states.cached_state.get::<SubsurfaceCachedState>().pending().location)
        };
        let all = children.iter().map(|child| (child.downgrade(), position(child))).collect();
        let positions = Positions { all, _kept: Kept::new(surface, children.len()) };
        with_states(surface, |states| *states.cached_state.get::<Positions>().pending() = positions);
    });
}

/// The state of a surface was applied: puts its subsurfaces where that has them, and itself where
/// its parent has it. This has to come before smithay looks at the positions.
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
    for (child, position) in positions {
        // It may have got another parent since.
        let Some(child) = child.upgrade().ok().filter(|child| get_parent(child).as_ref() == Some(surface)) else {
            continue;
        };
        with_role(&child, |role| role.applied = Some(position));
        with_position(&child, |state| state.location = position);
    }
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
    // parent does not know yet is shown nevertheless, as with any commit of its own, and then
    // rather where it is going to be.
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
