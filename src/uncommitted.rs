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
//! [`SubsurfaceCachedState`]: smithay::wayland::compositor::SubsurfaceCachedState

use std::sync::Mutex;

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::compositor::{
    get_children, is_sync_subsurface, with_states, Cacheable, SurfaceAttributes, SurfaceData,
};
use smithay::wayland::presentation::PresentationFeedbackCachedState;
use smithay::wayland::viewporter::ViewportCachedState;

use crate::limits::Sent;

/// The states that requests of a client change before the commit they are for. One that only
/// changes while its surface commits, in a hook, has nothing in it that is not committed.
const STATES: [CachedState; 4] = [
    CachedState::of::<SurfaceAttributes>(),
    CachedState::of::<ViewportCachedState>(),
    CachedState::of::<PresentationFeedbackCachedState>(),
    // Counts along with the others, frame callbacks and feedback that were asked for included.
    CachedState::of::<Sent>(),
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
fn committed_along(surface: &WlSurface) -> Vec<WlSurface> {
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
}
