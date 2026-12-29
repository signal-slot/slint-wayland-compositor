//! Lets clients queue one commit per frame (fifo-v1).
//!
//! A commit can set a barrier, which holds from when the commit is applied until a frame has shown
//! it, and a later one can wait for that. smithay 0.7.0 keeps the commits that wait and applies them
//! in order. When a barrier is cleared is decided where frame callbacks are, see
//! `State::clear_barriers()`, and at the same pace, so that no client waits for a frame that never
//! comes.
//!
//! The "managed" mode of smithay is not used, as its hook lets clients wait forever: for a barrier
//! that a synchronized subsurface set, once that is desynchronized, and in a subsurface whose parent
//! is destroyed while the commit of that waits. [`track_surface()`] has a hook of our own.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_protocols::wp::fifo::v1::server::{
    wp_fifo_manager_v1::{self, WpFifoManagerV1},
    wp_fifo_v1::{self, WpFifoV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource, Weak,
};
use smithay::wayland::compositor::{
    add_blocker, add_pre_commit_hook, is_sync_subsurface, with_states, Barrier, Cacheable,
};
use smithay::wayland::fifo::{FifoCachedState, FifoManagerState};

use crate::frames::FrameWait;
use crate::limits::{count_queued_commit, end_client, identify};
use crate::state::State;

/// The barrier a commit sets. It goes through smithay's queue with the commit.
#[derive(Default)]
struct SetBarrier(Option<Barrier>);

impl Cacheable for SetBarrier {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        if self.0.is_some() {
            *into = self;
        }
    }
}

/// Has to be called for every new surface.
pub fn track_surface(surface: &WlSurface) {
    add_pre_commit_hook::<State, _>(surface, |state, display, surface| {
        // There the constraint is to be ignored. A barrier would be of no use either: it is applied
        // with the parent, and the first commit that could wait for it may be what applies it.
        if is_sync_subsurface(surface) {
            return;
        }
        let asked = with_states(surface, |states| {
            if states.cached_state.has::<FifoCachedState>() {
                *states.cached_state.get::<FifoCachedState>().pending()
            } else {
                FifoCachedState::default()
            }
        });
        let barrier = asked.wait_barrier.then(|| state.fifo.last_barrier(surface)).flatten();
        let waits = barrier.is_some();
        if let Some(barrier) = barrier {
            add_blocker(surface, barrier);
        }
        if asked.set_barrier {
            let barrier = state.fifo.new_barrier(surface);
            with_states(surface, |states| states.cached_state.get::<SetBarrier>().pending().0 = Some(barrier));
        }
        // Also the commits of others in the queue can be what this one waits for.
        if let Err(message) = count_queued_commit(surface, waits) {
            end_client(display, surface, message);
        }
    });
}

/// A barrier whose commit is applied.
struct Held {
    surface: WlSurface,
    barrier: Barrier,
    /// Since when it is.
    wait: FrameWait,
    /// The same, for [`Fifo::put_off_late`].
    applied: Instant,
}

/// The barriers of a surface that are not cleared, in the order they were set, also those of commits
/// that wait. Some may be cleared already.
struct Barriers {
    /// libwayland-server does not tell it anymore when the surface is destroyed.
    client: Option<Client>,
    set: Vec<Barrier>,
}

pub struct Fifo {
    #[allow(dead_code)] // keeps the global alive
    state: FifoManagerState,
    barriers: HashMap<ObjectId, Barriers>,
    /// At most one per surface.
    held: HashMap<ObjectId, Held>,
    /// Clients that have commits which waited for a barrier that is cleared.
    released: HashMap<ClientId, Client>,
}

impl Fifo {
    pub fn new(display: &DisplayHandle) -> Self {
        Self {
            state: FifoManagerState::unmanaged::<State>(display),
            barriers: HashMap::new(),
            held: HashMap::new(),
            released: HashMap::new(),
        }
    }

    /// The barrier the next commit of a surface has to wait for, if any. That is the last one: what
    /// waited for those before is applied by then.
    fn last_barrier(&self, surface: &WlSurface) -> Option<Barrier> {
        self.barriers.get(&surface.id())?.set.last().filter(|barrier| !barrier.is_signaled()).cloned()
    }

    fn new_barrier(&mut self, surface: &WlSurface) -> Barrier {
        let new = || Barriers { client: surface.client(), set: Vec::new() };
        let barriers = &mut self.barriers.entry(surface.id()).or_insert_with(new).set;
        // There are no more than commits can wait, see `crate::limits`.
        barriers.retain(|barrier| !barrier.is_signaled());
        let barrier = Barrier::new(false);
        barriers.push(barrier.clone());
        barrier
    }

    /// The state of a surface was applied, at this time.
    pub fn commit(&mut self, surface: &WlSurface, now: Duration) {
        let barrier = with_states(surface, |states| {
            let has_set = states.cached_state.has::<SetBarrier>();
            has_set.then(|| states.cached_state.get::<SetBarrier>().current().0.take()).flatten()
        });
        let Some(barrier) = barrier else { return };
        let mut wait = FrameWait::default();
        wait.note(true, now);
        let held = Held { surface: surface.clone(), barrier, wait, applied: Instant::now() };
        if let Some(before) = self.held.insert(surface.id(), held) {
            // Whatever waited for that one is applied, or this commit would not be.
            before.barrier.signal();
        }
    }

    /// The surfaces with a barrier that holds, and since when it does.
    pub fn held(&self) -> impl Iterator<Item = (&WlSurface, &FrameWait)> {
        self.held.values().map(|held| (&held.surface, &held.wait))
    }

    /// The timer is about to look which barriers have held for long enough. Each that has gets one
    /// more tick: a frame that shows its commit may be about to be rendered, and to clear it now
    /// would replace that commit with the next, which nobody would ever see then.
    pub fn put_off_late(&mut self) {
        for held in self.held.values_mut() {
            held.wait.put_off(held.applied.elapsed());
        }
    }

    /// Clears the barrier of a surface. What waited for it is to be applied next, see
    /// [`Self::take_released`].
    pub fn clear(&mut self, surface: &WlSurface) {
        if let Some(held) = self.held.remove(&surface.id()) {
            held.barrier.signal();
            self.note_released(surface.client());
        }
    }

    /// A surface is gone. Its commits may be tied to those of others that are not: of subsurfaces
    /// that were synchronized to it.
    pub fn forget(&mut self, surface: &WlSurface) {
        self.held.remove(&surface.id());
        if let Some(barriers) = self.barriers.remove(&surface.id()) {
            barriers.set.iter().for_each(Barrier::signal);
            self.note_released(barriers.client);
        }
    }

    fn note_released(&mut self, client: Option<Client>) {
        // Without a client, there is nobody left whose commits could wait.
        if let Some(client) = client {
            self.released.insert(client.id(), client);
        }
    }

    pub fn take_released(&mut self) -> impl Iterator<Item = Client> {
        std::mem::take(&mut self.released).into_values()
    }
}

/// Whether a surface has a `wp_fifo_v1`.
#[derive(Default)]
struct HasFifo(AtomicBool);

fn set_has_fifo(surface: &WlSurface, has: bool) -> bool {
    with_states(surface, |states| {
        states.data_map.get_or_insert_threadsafe(HasFifo::default).0.swap(has, Ordering::Relaxed)
    })
}

// What follows is what `delegate_fifo!` stands for. smithay posts the error about a second object on
// the surface instead of the manager, and leaves the new object without data, for which
// wayland-backend panics unless the client is gone by then.

impl Dispatch<WpFifoManagerV1, bool> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        manager: &WpFifoManagerV1,
        request: wp_fifo_manager_v1::Request,
        data: &bool,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wp_fifo_manager_v1::{Error, Request};
        let request = match request {
            Request::GetFifo { id, surface } => {
                let (id, _) = identify(id, data_init);
                if set_has_fifo(&surface, true) {
                    return manager.post_error(Error::AlreadyExists, "the surface has a fifo object already");
                }
                Request::GetFifo { id, surface }
            }
            other => other,
        };
        <FifoManagerState as Dispatch<_, _, Self>>::request(state, client, manager, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, manager: &WpFifoManagerV1, data: &bool) {
        <FifoManagerState as Dispatch<_, _, Self>>::destroyed(state, client, manager, data);
    }
}

impl Dispatch<WpFifoV1, Weak<WlSurface>> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        fifo: &WpFifoV1,
        request: wp_fifo_v1::Request,
        surface: &Weak<WlSurface>,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let (wp_fifo_v1::Request::Destroy, Ok(surface)) = (&request, surface.upgrade()) {
            set_has_fifo(&surface, false);
        }
        <FifoManagerState as Dispatch<_, _, Self>>::request(state, client, fifo, request, surface, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, fifo: &WpFifoV1, surface: &Weak<WlSurface>) {
        <FifoManagerState as Dispatch<_, _, Self>>::destroyed(state, client, fifo, surface);
    }
}

delegate_global_dispatch!(State: [WpFifoManagerV1: bool] => FifoManagerState);
