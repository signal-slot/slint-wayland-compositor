//! How much a client can have the compositor keep for its surfaces.
//!
//! smithay 0.7.0 keeps whatever clients pile up, and walks trees of surfaces with functions that
//! call themselves. The numbers here are far above what proper clients get to. Who goes beyond
//! one is disconnected: to leave a request out instead would show the client's content wrong, or
//! have it wait for an answer that never comes.

use std::any::Any;
use std::collections::HashMap;
use std::ffi::CString;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use smithay::reexports::wayland_server::backend::protocol::Message;
use smithay::reexports::wayland_server::backend::{ClientId, Handle, ObjectData, ObjectId};
use smithay::reexports::wayland_server::protocol::{wl_region::WlRegion, wl_surface::WlSurface};
use smithay::reexports::wayland_server::{DataInit, DisplayHandle, New, Resource};
use smithay::wayland::compositor::{
    get_parent, with_states, with_surface_tree_upward, Cacheable, SurfaceAttributes, SurfaceData, TraversalAction,
};
use smithay::wayland::shell::xdg::{XdgPopupSurfaceData, XdgToplevelSurfaceData};

use crate::opaque::OpaquePieces;
use crate::state::State;

/// How many subsurfaces can be nested in each other. Toolkits use two or three levels.
const MAX_SUBSURFACE_DEPTH: usize = 32;

/// How many surfaces a tree of subsurfaces can have, the one at its root included. All of them
/// are visited with every commit. Browsers use some dozens.
const MAX_TREE_SURFACES: usize = 1024;

/// How many commits of a synchronized subsurface can wait for its parent to commit. That is
/// more than a minute of a video with 60 frames per second in a window that does nothing.
const MAX_WAITING_COMMITS: u64 = 4096;

/// How many rectangles the regions of the commits that wait can have together, for each surface.
/// Every commit has a copy of both regions of its surface, with 20 bytes per rectangle.
const MAX_WAITING_RECTANGLES: u64 = 1 << 18;

/// How many rectangles a region can be made of. Rounded corners take some dozens, a window of
/// any other shape one or two per row of pixels.
const MAX_REGION_RECTANGLES: usize = 4096;

/// How many frame callbacks of a surface can wait. Clients ask for one per frame and most wait
/// for it before they draw the next. A minimized toplevel gets its callbacks once per second,
/// a surface that is no part of anything never does. All of them can be sent at once without
/// filling the connection.
const MAX_FRAME_CALLBACKS: usize = 4096;

/// How often a client can ask when a surface is presented (presentation-time) before that is
/// applied with a commit. Clients ask once per commit, so this is as many as can wait.
const MAX_FEEDBACK: u64 = MAX_WAITING_COMMITS;

/// How many pools of shared memory a client can have. Each takes a file descriptor, of which a
/// process often can have no more than 1024. Many toolkits make one for every buffer, which
/// is two to four per window, and video players have some dozens.
const MAX_SHM_POOLS: usize = 512;

/// How many surfaces, seats, pointers, keyboards, touches and outputs a client can have, all
/// together, see `crate::objects`. Toolkits have one or two surfaces per window, and a handful of
/// the others. This is four times [`MAX_TREE_SURFACES`], so several windows have room for far more
/// subsurfaces than any is known to use. To remove as many takes about as long as a frame.
pub const MAX_LISTED_OBJECTS: usize = 4096;

/// How many configures of a toplevel or a popup can be without an answer when its client asks
/// for something that leads to another one. smithay keeps all of them until they are answered.
/// Clients answer within a frame or two, and one that is busy while the user resizes its window
/// has some hundreds of them.
const MAX_CONFIGURES: usize = 4096;

/// How many devices for the clipboard and the primary selection a client can have together.
/// smithay goes through those of all clients whenever the focus changes. Toolkits make one of
/// each per seat.
const MAX_SELECTION_DEVICES: usize = 256;

/// `wl_display.error.no_memory`. There is no Rust type for the interface on the server side.
const NO_MEMORY: u32 = 2;

/// Ends a client that went beyond a limit the interface has no error for.
///
/// If the request creates an object, that has to be initialized before, see [`identify`].
pub fn end_client(display: &DisplayHandle, resource: &impl Resource, message: &str) {
    end_client_of(display, resource.id(), message);
}

/// The same with the id of any object of the client.
pub fn end_client_of(display: &DisplayHandle, object: ObjectId, message: &str) {
    let handle = display.backend_handle();
    let Ok(client) = handle.get_client(object.clone()) else { return };
    let mut wl_display = None;
    let _ = handle.with_all_objects_for(client, |id| {
        if id.protocol_id() == 1 {
            wl_display = Some(id);
        }
    });
    // libwayland-server, which is in use with the feature `bind-wayland-display`, does not give
    // away the wl_display. What counts is that the client goes, and the message.
    let id = wl_display.unwrap_or(object);
    handle.post_error(id, NO_MEMORY, CString::new(message).unwrap_or_default());
}

/// Stands in for the data of an object until smithay sets it, or for good if the client is
/// about to be disconnected.
struct Placeholder;

impl ObjectData<State> for Placeholder {
    fn request(
        self: Arc<Self>,
        _: &Handle,
        _: &mut State,
        _: ClientId,
        _: Message<ObjectId, OwnedFd>,
    ) -> Option<Arc<dyn ObjectData<State>>> {
        None
    }

    fn destroyed(self: Arc<Self>, _: &Handle, _: &mut State, _: ClientId, _: ObjectId) {}
}

/// Tells the id of an object a client is creating, and initializes it, so that an error can be
/// posted instead of forwarding the request. What this returns can be initialized again.
///
/// smithay does not tell which object it made of a `New`, nor does that. `New::wrap()` is not in
/// the documentation of wayland-server, but the code that wayland-scanner generates relies on it.
pub fn identify<I: Resource + 'static>(new: New<I>, data_init: &mut DataInit<'_, State>) -> (New<I>, ObjectId) {
    let object = data_init.custom_init(new, Arc::new(Placeholder));
    let id = object.id();
    (New::wrap(object), id)
}

/// Whether a surface can become a subsurface of another one, and if not, why.
///
/// Trees can grow at both ends: the new parent can be deep in one already, and the surface can
/// have subsurfaces of its own. As this is asked for every new subsurface, neither tree is
/// larger than allowed before, so looking at them does not take long.
pub fn check_subsurface(surface: &WlSurface, parent: &WlSurface) -> Result<(), &'static str> {
    let mut root = parent.clone();
    let mut depth = 1;
    while let Some(next) = get_parent(&root) {
        root = next;
        depth += 1;
    }
    let (surfaces, levels) = measure_tree(surface);
    if depth + levels > MAX_SUBSURFACE_DEPTH {
        return Err("too many subsurfaces are nested");
    }
    if measure_tree(&root).0 + surfaces > MAX_TREE_SURFACES {
        return Err("too many subsurfaces in one tree");
    }
    Ok(())
}

/// The number of surfaces in the tree below a surface, itself included, and of levels below it.
fn measure_tree(surface: &WlSurface) -> (usize, usize) {
    let (mut surfaces, mut levels) = (0, 0);
    with_surface_tree_upward(
        surface,
        0,
        |_, _, level| TraversalAction::DoChildren(level + 1),
        |_, _, level| {
            surfaces += 1;
            levels = levels.max(*level);
        },
        |_, _, _| true,
    );
    (surfaces, levels)
}

/// What a client has sent for a surface since that exists.
///
/// smithay does not let others see the commits that wait to be applied. This goes through the
/// same queue as they do, so the difference between what is pending and what is current is what
/// waits.
#[derive(Clone, Copy, Default)]
pub struct Sent {
    commits: u64,
    /// In the regions of the commits.
    rectangles: u64,
    callbacks: u64,
    feedback: u64,
}

impl Cacheable for Sent {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        *into = self;
    }
}

/// Whether there are commits of a surface that are not applied, as they wait for its parent.
pub fn has_waiting_commits(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        let mut sent = states.cached_state.get::<Sent>();
        sent.pending().commits != sent.current().commits
    })
}

/// Counts a commit, which is about to be made.
pub fn count_commit(surface: &WlSurface) -> Result<(), &'static str> {
    with_states(surface, |states| {
        let rectangles = {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let pending = attributes.pending();
            let regions = [&pending.opaque_region, &pending.input_region];
            regions.into_iter().flatten().map(|region| region.rects.len() as u64).sum::<u64>()
        };
        let mut sent = states.cached_state.get::<Sent>();
        let applied = *sent.current();
        let pending = sent.pending();
        pending.commits += 1;
        pending.rectangles += rectangles;
        // The one that is about to be made may be applied right away, but it is one that
        // waits until then.
        if pending.commits - applied.commits > MAX_WAITING_COMMITS {
            Err("too many commits wait for the parent of a subsurface")
        } else if pending.rectangles - applied.rectangles > MAX_WAITING_RECTANGLES {
            Err("too many rectangles in commits that wait for the parent of a subsurface")
        } else {
            Ok(())
        }
    })
}

/// The commits of a surface that were applied when it was last asked for them, see
/// [`newly_applied_commits`].
#[derive(Default)]
struct SeenCommits(AtomicU64);

/// How many commits of a surface have been applied since this was last asked. It is more than one
/// at once only if they waited for the parent of a subsurface.
///
/// smithay commits a synchronized subsurface once more with its parent, which does not count.
pub fn newly_applied_commits(states: &SurfaceData) -> u64 {
    let applied = states.cached_state.get::<Sent>().current().commits;
    let seen = states.data_map.get_or_insert_threadsafe(SeenCommits::default);
    applied.saturating_sub(seen.0.swap(applied, Ordering::Relaxed))
}

/// Counts a frame callback that was added to a surface.
pub fn count_callback(surface: &WlSurface) -> Result<(), &'static str> {
    with_states(surface, |states| {
        // Those that were applied stay in the current state until they are sent.
        let applied = states.cached_state.get::<SurfaceAttributes>().current().frame_callbacks.len();
        let mut sent = states.cached_state.get::<Sent>();
        sent.pending().callbacks += 1;
        let unapplied = sent.pending().callbacks - sent.current().callbacks;
        if applied as u64 + unapplied > MAX_FRAME_CALLBACKS as u64 {
            return Err("too many frame callbacks of a surface");
        }
        Ok(())
    })
}

/// Counts a presentation feedback that was asked for. What was applied does not count: that is
/// the feedback of one commit per surface, see `crate::presentation`.
pub fn count_feedback(surface: &WlSurface) -> Result<(), &'static str> {
    with_states(surface, |states| {
        let mut sent = states.cached_state.get::<Sent>();
        sent.pending().feedback += 1;
        if sent.pending().feedback - sent.current().feedback > MAX_FEEDBACK {
            return Err("too many presentation feedbacks of a surface");
        }
        Ok(())
    })
}

/// Looks at the configures of a toplevel or a popup that its client has not answered.
pub fn count_configures(surface: &WlSurface) -> Result<(), &'static str> {
    let waiting = with_states(surface, |states| {
        // A surface is only ever one of them.
        let toplevel = states.data_map.get::<XdgToplevelSurfaceData>();
        let popup = states.data_map.get::<XdgPopupSurfaceData>();
        toplevel.map_or(0, |data| data.lock().unwrap().pending_configures().len())
            + popup.map_or(0, |data| data.lock().unwrap().pending_configures().len())
    });
    if waiting > MAX_CONFIGURES {
        return Err("too many configures without an answer");
    }
    Ok(())
}

/// What is known about a region besides its rectangles, of which smithay only hands out copies.
#[derive(Default)]
struct Region {
    /// How many rectangles it is made of.
    rectangles: usize,
    /// It cut apart, if it was made the opaque region of a surface.
    opaque: OpaquePieces,
}

/// The regions that exist and have rectangles.
#[derive(Default)]
pub struct Regions(HashMap<ObjectId, Region>);

impl Regions {
    /// Counts another rectangle of a region.
    pub fn count_rectangle(&mut self, region: &WlRegion) -> Result<(), &'static str> {
        let rectangles = &mut self.0.entry(region.id()).or_default().rectangles;
        *rectangles += 1;
        if *rectangles > MAX_REGION_RECTANGLES {
            return Err("too many rectangles in a region");
        }
        Ok(())
    }

    /// Makes the opaque region that a surface was just given small enough for smithay. The next
    /// commit takes it along.
    pub fn bound_opaque_region(&mut self, region: &WlRegion, surface: &WlSurface) {
        // Without an entry it has no rectangles.
        let Some(known) = self.0.get_mut(&region.id()) else { return };
        with_states(surface, |states| {
            if let Some(region) = &mut states.cached_state.get::<SurfaceAttributes>().pending().opaque_region {
                known.opaque.replace(region);
            }
        });
    }

    /// Forgets a region that is gone.
    pub fn forget(&mut self, region: &WlRegion) {
        self.0.remove(&region.id());
    }
}

/// The devices for selections one client has.
#[derive(Default)]
pub struct SelectionDevices {
    /// How many there are, of both kinds.
    count: usize,
    /// The version of each `wl_data_device`, which drags ask with every motion, see
    /// `crate::drag_targets`. By its id, as a device that is destroyed no longer tells its
    /// version with libwayland-server.
    data_devices: HashMap<ObjectId, u32>,
}

impl SelectionDevices {
    /// Counts another device.
    pub fn add(&mut self) -> Result<(), &'static str> {
        if self.count == MAX_SELECTION_DEVICES {
            return Err("too many devices for selections");
        }
        self.count += 1;
        Ok(())
    }

    /// Forgets a device that is gone.
    pub fn remove(&mut self) {
        self.count = self.count.saturating_sub(1);
    }

    /// Notes the version of a `wl_data_device` that was made, and counted by [`Self::add`].
    pub fn add_data_device(&mut self, device: ObjectId, version: u32) {
        self.data_devices.insert(device, version);
    }

    /// Forgets the version of a `wl_data_device` that is gone.
    pub fn remove_data_device(&mut self, device: &ObjectId) {
        self.data_devices.remove(device);
    }

    /// The versions of the `wl_data_device` objects the client has.
    pub fn data_devices(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.data_devices.values().copied()
    }
}

/// Stands for a pool whose memory and file descriptor smithay still has. It is shared by the
/// `wl_shm_pool` and the buffers made from it, as smithay's pool is.
struct Pool {
    /// One more reference to [`ShmPools::count`].
    _counted: Arc<()>,
}

/// The pools of shared memory of one client.
#[derive(Default)]
pub struct ShmPools {
    /// Every [`Pool`] has a reference to this.
    count: Arc<()>,
    pools: HashMap<ObjectId, Arc<Pool>>,
    buffers: HashMap<ObjectId, Arc<Pool>>,
    /// Buffers the client has destroyed. smithay may still have them, as what a surface shows.
    destroyed: Vec<(Weak<dyn Any + Send + Sync>, Arc<Pool>)>,
}

impl ShmPools {
    /// Counts another pool.
    pub fn add_pool(&mut self, pool: ObjectId) -> Result<(), &'static str> {
        if Arc::strong_count(&self.count) > MAX_SHM_POOLS {
            self.drop_released();
        }
        if Arc::strong_count(&self.count) > MAX_SHM_POOLS {
            return Err("too many pools of shared memory");
        }
        self.pools.insert(pool, Arc::new(Pool { _counted: self.count.clone() }));
        Ok(())
    }

    pub fn pool_destroyed(&mut self, pool: &ObjectId) {
        self.pools.remove(pool);
    }

    pub fn add_buffer(&mut self, buffer: ObjectId, pool: &ObjectId) {
        if let Some(pool) = self.pools.get(pool) {
            self.buffers.insert(buffer, pool.clone());
        }
    }

    pub fn buffer_destroyed(&mut self, buffer: &impl Resource) {
        let Some(pool) = self.buffers.remove(&buffer.id()) else { return };
        let Some(data) = buffer.object_data() else { return };
        if self.destroyed.len() == self.destroyed.capacity() {
            self.drop_released();
            // So that it takes as many again until the next time.
            self.destroyed.reserve(self.destroyed.len() + 1);
        }
        self.destroyed.push((Arc::downgrade(data), pool));
    }

    /// Lets go of the pools of buffers that smithay has let go of.
    fn drop_released(&mut self) {
        self.destroyed.retain(|(data, _)| data.strong_count() > 0);
    }
}
