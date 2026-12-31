//! How much a client can have the compositor keep for its surfaces.
//!
//! smithay 0.7.0 keeps whatever clients pile up, and walks trees of surfaces with functions that
//! call themselves. The numbers here are far above what proper clients get to. Who goes beyond
//! one is disconnected: to leave a request out instead would show the client's content wrong, or
//! have it wait for an answer that never comes. Damage is the exception: more of it than was said
//! is never wrong, see [`MAX_DAMAGE_RECTANGLES`].

use std::any::Any;
use std::collections::HashMap;
use std::ffi::CString;
use std::hash::Hash;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::backend::protocol::Message;
use smithay::reexports::wayland_server::backend::{ClientId, Handle, ObjectData, ObjectId};
use smithay::reexports::wayland_server::protocol::{wl_region::WlRegion, wl_surface::WlSurface};
use smithay::reexports::wayland_server::{Client, DataInit, DisplayHandle, New, Resource};
use smithay::utils::Rectangle;
use smithay::wayland::compositor::{
    get_parent, with_states, with_surface_tree_upward, Cacheable, Damage, SurfaceAttributes, SurfaceData,
    TraversalAction,
};
use smithay::wayland::shell::xdg::{XdgPopupSurfaceData, XdgToplevelSurfaceData};

use crate::opaque::OpaquePieces;
use crate::pool_files;
use crate::requests::MAX_EXTENT;
use crate::state::{ClientState, State};
use crate::uncommitted::committed_along;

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

/// How many commits of a client can wait for the barriers of `crate::fifo`, over all its surfaces.
/// smithay goes through all of them with every commit of the client, so this is far less than
/// [`MAX_WAITING_COMMITS`]. Clients have a handful of them: one per buffer they draw into.
const MAX_QUEUED_COMMITS: usize = 512;

/// How many surfaces those commits can be about together. A commit takes the state of all
/// synchronized subsurfaces along, some hundred bytes for each. This is for a tree as large as
/// they get ([`MAX_TREE_SURFACES`]) with 16 commits that wait.
const MAX_QUEUED_SURFACES: usize = 1 << 14;

/// How many rectangles the regions of all these surfaces can have together: every one of the
/// commits has a copy of them.
const MAX_QUEUED_RECTANGLES: usize = MAX_WAITING_RECTANGLES as usize;

/// How many rectangles a region can be made of. Rounded corners take some dozens, a window of
/// any other shape one or two per row of pixels.
const MAX_REGION_RECTANGLES: usize = 4096;

/// How many damage rectangles of a commit are kept, and of the commits without a buffer that
/// follow each other. Toolkits send a handful, and those that say what changed piece by piece,
/// some hundreds. Every one costs time and memory, and a client that has more gets all of its
/// buffer taken for damaged.
const MAX_DAMAGE_RECTANGLES: usize = 4096;

/// How many copies of rectangles of regions, and of positions of subsurfaces, a client can have the
/// compositor keep, all its surfaces together: smithay copies both regions of a surface with every
/// commit, and `crate::uncommitted` where all of its subsurfaces are. Each takes 20 to 72 bytes.
/// This is four times what the commits of a single surface can wait with.
const MAX_KEPT: usize = 4 * MAX_WAITING_RECTANGLES as usize;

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

/// The process can run out of addresses before it runs out of memory.
const FEW_ADDRESSES: bool = cfg!(target_pointer_width = "32");

/// How many bytes the pools of shared memory of all clients can have together. smithay maps all of
/// a pool, whatever is behind it. Where a process has 2 to 4 GiB of addresses, one client could
/// take them all, and nothing can be allocated then: not the copy of a buffer, nor a thread.
const MAX_MAPPED: usize = if FEW_ADDRESSES { 1 << 30 } else { usize::MAX };

/// How many of these bytes one client can have. This is eight windows of 3840x2160 with two buffers.
const MAX_MAPPED_OF_CLIENT: usize = MAX_MAPPED / 2;

/// The bytes of the pools of all clients, of every compositor: addresses belong to the process.
static MAPPED: AtomicUsize = AtomicUsize::new(0);

/// The pools smithay has dropped that may still be mapped, with their bytes, which are in
/// [`MAPPED`]. smithay unmaps them in a thread of its own, one after the other, and closing the
/// file of one can take that thread a while. Only used with [`FEW_ADDRESSES`].
static LEAVING: Mutex<Vec<(PoolFile, usize)>> = Mutex::new(Vec::new());

/// How long to wait for that thread before a client is refused what it asks for.
const UNMAP_PATIENCE: Duration = Duration::from_secs(1);

/// How many surfaces, seats, pointers, keyboards, touches and outputs a client can have, all
/// together, see `crate::objects`. Toolkits have one or two surfaces per window, and a handful of
/// the others. This is four times [`MAX_TREE_SURFACES`], so several windows have room for far more
/// subsurfaces than any is known to use.
///
/// To remove as many blocks the event loop. In a release build on a virtual machine, 4000 surfaces
/// took 9 ms, and 11 ms with libwayland-server; while three other clients had as many each, 10 and
/// 27 ms. 4000 toplevels without content took 44 and 50 ms, then 45 and 69 ms; only up to about
/// 1000 of them is it less than a frame. smithay searches a list for each surface, which is one of
/// 64 (`State::use_list_of()`): with a single list, 4000 surfaces took 1.1 s with libwayland-server
/// and the three others. A client that makes 63 other objects between any two surfaces has them all
/// in the same list, and then 4000 take 62 and 265 ms by themselves.
pub const MAX_LISTED_OBJECTS: usize = 4096;

/// How many toplevels and popups a client can have, whether or not their surfaces still exist, see
/// `crate::objects`. Programs have as many as there are windows and menus on the screen.
pub const MAX_ROLES: usize = 4096;

/// How many file descriptors a client can be sent because it asked and leave unread: the keymap of
/// every new keyboard, and the table of formats of every feedback object of linux-dmabuf. Linux
/// limits those that were sent and not read yet per user, over all processes, to the open file
/// limit of whoever sends one, which often is 1024. Beyond that every other client that is sent
/// one stalls or is disconnected.
///
/// Clients make a keyboard or a few. Mesa asks for feedback once or twice per window, with EGL and
/// with Vulkan, and waits for the answer each time, so windows do not add up.
const MAX_UNREAD_DESCRIPTORS: usize = 128;

/// How many configures of a toplevel or a popup can be without an answer when its client asks
/// for something that leads to another one. smithay keeps all of them until they are answered.
/// Clients answer within a frame or two, and one that is busy while the user resizes its window
/// has some hundreds of them.
const MAX_CONFIGURES: usize = 4096;

/// How many devices for the clipboard and the primary selection a client can have together.
/// smithay goes through those of all clients whenever the focus changes. Toolkits make one of
/// each per seat.
const MAX_SELECTION_DEVICES: usize = 256;

/// How many offers of selections and drags a client can have that it did not destroy. It is made one
/// per device for each change of a selection while it has the keyboard, one for each device it makes
/// then, and one per device for each of its surfaces a drag gets to. Toolkits destroy an offer as soon
/// as another takes its place. Those it is made only because it gets the keyboard do not count, but see
/// [`MAX_GIVEN_OFFERS`].
const MAX_OFFERS: usize = 4096;

/// How many of the offers a client is made because it gets the keyboard it can keep. Beyond that it is
/// told that there is nothing to paste, until it destroys some: it cannot help getting the keyboard, so
/// it is not disconnected. Clients can pass the keyboard to and fro without the user, though, with menus
/// or activation tokens, and wayland-backend searches all objects it made for a client for a free id.
/// GTK 3 kept one each time while it was told the primary selection too early.
const MAX_GIVEN_OFFERS: usize = 16384;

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

/// Counts a file descriptor a client was just sent because of a request on this object, and ends
/// the client if it leaves too many unread. The number of objects does not tell: one that is
/// destroyed leaves its descriptor behind. What the request creates has to be initialized.
pub fn count_sent_descriptor(display: &DisplayHandle, client: &Client, object: &impl Resource) {
    let Some(state) = client.get_data::<ClientState>() else { return };
    if state.backlog.count_descriptor() > MAX_UNREAD_DESCRIPTORS {
        end_client(display, object, "too many file descriptors that were not read");
    }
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

    fn destroyed(self: Arc<Self>, _: &Handle, state: &mut State, _: ClientId, object: ObjectId) {
        state.shm_pools.refused(&object);
    }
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
    /// The damage rectangles of the commits.
    damage: u64,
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

/// Damage for all of any buffer. In pixels of the buffer, as smithay 0.7.0 gets damage in surface
/// coordinates wrong for some buffer transforms.
fn all_damaged() -> Damage {
    Damage::Buffer(Rectangle::from_size((MAX_EXTENT, MAX_EXTENT).into()))
}

/// Puts one rectangle for everything in the place of the damage.
fn damage_all(damage: &mut Vec<Damage>) {
    // A new list: smithay keeps this one with a commit that waits, and whatever it has room for.
    *damage = vec![all_damaged()];
}

/// Makes room for another damage rectangle of the commit a client is preparing. Returns `false`
/// if that is not to be kept, as there are too many and all is damaged instead.
pub fn take_damage(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let damage = &mut attributes.pending().damage;
        if damage.first() == Some(&all_damaged()) {
            return false;
        }
        if damage.len() < MAX_DAMAGE_RECTANGLES {
            return true;
        }
        damage_all(damage);
        false
    })
}

/// Puts one rectangle for everything in the place of the damage that was applied to a surface, if
/// that is too much. smithay 0.7.0 adds the damage of every commit to it until a buffer comes,
/// which commits without one do not bring.
pub fn bound_applied_damage(states: &SurfaceData) {
    let mut attributes = states.cached_state.get::<SurfaceAttributes>();
    let damage = &mut attributes.current().damage;
    if damage.len() > MAX_DAMAGE_RECTANGLES {
        damage_all(damage);
    }
}

/// Counts a commit, which is about to be made.
pub fn count_commit(surface: &WlSurface) -> Result<(), &'static str> {
    with_states(surface, |states| {
        let rectangles = count_rectangles(states) as u64;
        let mut sent = states.cached_state.get::<Sent>();
        let applied = *sent.current();
        let pending = sent.pending();
        let damage = {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let attributes = attributes.pending();
            // smithay puts the damage of the commits that wait into one list. Once that is full,
            // each of them brings a single rectangle.
            let waiting = pending.damage - applied.damage;
            let own = attributes.damage.len() as u64;
            if own > 0 && waiting + own > MAX_DAMAGE_RECTANGLES as u64 {
                damage_all(&mut attributes.damage);
            }
            attributes.damage.len() as u64
        };
        pending.commits += 1;
        pending.rectangles += rectangles;
        pending.damage += damage;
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

/// How many copies of rectangles and positions there are of one client.
#[derive(Default)]
pub struct KeptCopies(Arc<AtomicUsize>);

/// What one copy adds to that, until this is dropped. It goes wherever the copy goes.
#[derive(Default)]
pub struct Kept {
    count: usize,
    all: Option<Arc<AtomicUsize>>,
}

impl Kept {
    pub fn new(surface: &WlSurface, count: usize) -> Self {
        let all = surface.client().and_then(|client| Some(client.get_data::<ClientState>()?.kept_copies.0.clone()));
        Self::counted(count, all)
    }

    fn counted(count: usize, all: Option<Arc<AtomicUsize>>) -> Self {
        if let Some(all) = &all {
            all.fetch_add(count, Ordering::Relaxed);
        }
        Self { count, all }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        if let Some(all) = &self.all {
            all.fetch_sub(self.count, Ordering::Relaxed);
        }
    }
}

/// Goes along with the regions in [`SurfaceAttributes`], which are copied by a commit and stay
/// pending as well.
#[derive(Default)]
pub struct KeptRegions(Kept);

impl Cacheable for KeptRegions {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        Self(Kept::counted(self.0.count, self.0.all.clone()))
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        *into = self;
    }
}

/// Counts the regions a surface has after it was given one, or lost it.
pub fn count_regions(surface: &WlSurface) {
    let kept = Kept::new(surface, with_states(surface, count_rectangles));
    with_states(surface, |states| states.cached_state.get::<KeptRegions>().pending().0 = kept);
}

/// To be asked after what makes such copies.
pub fn check_kept(client: &Client) -> Result<(), &'static str> {
    match client.get_data::<ClientState>() {
        Some(data) if data.kept_copies.0.load(Ordering::Relaxed) > MAX_KEPT => {
            Err("too many copies of regions and of positions of subsurfaces")
        }
        _ => Ok(()),
    }
}

/// The commits of one client that wait for a barrier, or for another commit that does.
#[derive(Default)]
pub struct QueuedCommits(Arc<Queued>);

#[derive(Default)]
struct Queued {
    commits: AtomicUsize,
    surfaces: AtomicUsize,
    rectangles: AtomicUsize,
}

/// What one of them adds to that, until this is dropped. It goes through smithay's queue with the
/// commit.
struct QueuedCommit {
    all: Arc<Queued>,
    surfaces: usize,
    rectangles: usize,
}

impl Drop for QueuedCommit {
    fn drop(&mut self) {
        self.all.commits.fetch_sub(1, Ordering::Relaxed);
        self.all.surfaces.fetch_sub(self.surfaces, Ordering::Relaxed);
        self.all.rectangles.fetch_sub(self.rectangles, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct QueuedState(Option<QueuedCommit>);

impl Cacheable for QueuedState {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        std::mem::take(self)
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        if self.0.is_some() {
            *into = self;
        }
    }
}

/// Counts a commit that is about to be made of a surface that is no synchronized subsurface.
/// `waits` says that it has to wait for a barrier. If not, it still has to if any other does:
/// which of them it depends on is not looked at.
pub fn count_queued_commit(surface: &WlSurface, waits: bool) -> Result<(), &'static str> {
    let Some(client) = surface.client() else { return Ok(()) };
    let Some(data) = client.get_data::<ClientState>() else { return Ok(()) };
    let all = &data.queued_commits.0;
    if !waits && all.commits.load(Ordering::Relaxed) == 0 {
        return Ok(());
    }
    let mut along = committed_along(surface);
    along.push(surface.clone());
    let rectangles = |surface: &WlSurface| with_states(surface, count_rectangles);
    let commit =
        QueuedCommit { all: all.clone(), surfaces: along.len(), rectangles: along.iter().map(rectangles).sum() };
    let commits = all.commits.fetch_add(1, Ordering::Relaxed) + 1;
    let surfaces = all.surfaces.fetch_add(commit.surfaces, Ordering::Relaxed) + commit.surfaces;
    let rectangles = all.rectangles.fetch_add(commit.rectangles, Ordering::Relaxed) + commit.rectangles;
    with_states(surface, |states| states.cached_state.get::<QueuedState>().pending().0 = Some(commit));
    if commits > MAX_QUEUED_COMMITS {
        Err("too many commits wait for a barrier")
    } else if surfaces > MAX_QUEUED_SURFACES {
        Err("too many surfaces in commits that wait for a barrier")
    } else if rectangles > MAX_QUEUED_RECTANGLES {
        Err("too many rectangles in commits that wait for a barrier")
    } else {
        Ok(())
    }
}

/// The state of a surface was applied, so its commit does not wait anymore.
pub fn forget_queued_commit(surface: &WlSurface) {
    with_states(surface, |states| {
        if states.cached_state.has::<QueuedState>() {
            states.cached_state.get::<QueuedState>().current().0 = None;
        }
    });
}

/// How many rectangles there are in the regions the next commit of a surface has.
fn count_rectangles(states: &SurfaceData) -> usize {
    let mut attributes = states.cached_state.get::<SurfaceAttributes>();
    let pending = attributes.pending();
    let regions = [&pending.opaque_region, &pending.input_region];
    regions.into_iter().flatten().map(|region| region.rects.len()).sum()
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

/// How many damage rectangles came with the commits of a surface that were applied. This also grows with
/// damage that comes without a buffer, of which smithay 0.7.0 tells only once there is another buffer.
pub fn applied_damage(states: &SurfaceData) -> u64 {
    states.cached_state.get::<Sent>().current().damage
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
        give_back(&mut self.0);
    }
}

/// Gives back most of the memory of a map that once had far more in it than now. To be called when
/// something was removed.
pub fn give_back<K: Eq + Hash, V>(map: &mut HashMap<K, V>) {
    // What is left takes as many again, so the cost of moving it is spread over many calls.
    if map.capacity() > 1024 && map.len() < map.capacity() / 8 {
        map.shrink_to(2 * map.len());
    }
}

/// The devices for selections one client has.
#[derive(Default)]
pub struct SelectionDevices {
    /// How many there are, of both kinds.
    count: usize,
    /// The version of each `wl_data_device`, which drags ask with every motion, see
    /// `crate::drag_targets`. By its id, as a device that is destroyed no longer tells its
    /// version with libwayland-server. In the order they were made in, in which they are told.
    data_devices: Vec<(ObjectId, u32)>,
    /// The devices for the primary selection, in the same order.
    primary_devices: Vec<ObjectId>,
    /// How many offers there are that the client did not destroy, see [`MAX_OFFERS`].
    offers: usize,
    /// The same for those that do not count for that, see [`MAX_GIVEN_OFFERS`].
    given_offers: usize,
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
        self.data_devices.push((device, version));
    }

    /// Forgets the version of a `wl_data_device` that is gone.
    pub fn remove_data_device(&mut self, device: &ObjectId) {
        self.data_devices.retain(|(known, _)| known != device);
    }

    /// Notes a device for the primary selection that was made, and counted by [`Self::add`].
    pub fn add_primary_device(&mut self, device: ObjectId) {
        self.primary_devices.push(device);
    }

    /// Forgets a device for the primary selection that is gone.
    pub fn remove_primary_device(&mut self, device: &ObjectId) {
        self.primary_devices.retain(|known| known != device);
    }

    /// The versions of the `wl_data_device` objects the client has.
    pub fn data_devices(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.data_devices.iter().map(|(_, version)| *version)
    }

    /// The `wl_data_device` objects the client has.
    pub fn data_device_ids(&self) -> impl Iterator<Item = &ObjectId> {
        self.data_devices.iter().map(|(device, _)| device)
    }

    /// The devices for the primary selection the client has.
    pub fn primary_device_ids(&self) -> impl Iterator<Item = &ObjectId> {
        self.primary_devices.iter()
    }

    /// The number of offers that count for [`Self::check_offers`], or of the others.
    fn offers_that_count(&mut self, counts: bool) -> &mut usize {
        if counts {
            &mut self.offers
        } else {
            &mut self.given_offers
        }
    }

    /// Notes an offer that was made for the client. It does not count if the client is told only
    /// because it gets the keyboard.
    pub fn add_offer(&mut self, counts: bool) {
        *self.offers_that_count(counts) += 1;
    }

    /// Forgets an offer that is gone, with what it was noted with.
    pub fn remove_offer(&mut self, counts: bool) {
        let offers = self.offers_that_count(counts);
        *offers = offers.saturating_sub(1);
    }

    /// Whether the client can be made another offer because it gets the keyboard.
    pub fn can_be_given_offer(&self) -> bool {
        self.given_offers < MAX_GIVEN_OFFERS
    }

    /// Whether the client has destroyed enough of its offers, without those it was made because it got
    /// the keyboard. To be asked only for what the client itself does, as others can have it told about
    /// selections and drags.
    pub fn check_offers(&self) -> Result<(), &'static str> {
        if self.offers > MAX_OFFERS {
            return Err("too many offers that were not destroyed");
        }
        Ok(())
    }
}

/// The pools of shared memory of one client, in numbers.
#[derive(Default)]
pub struct PoolSums {
    pools: AtomicUsize,
    bytes: AtomicUsize,
}

/// The file descriptor smithay has for a pool. It closes that after it has unmapped the pool.
///
/// The number can be that of any other file later, also of one that has just come from a client and
/// that `pool_files::is_safe()` has not seen. To ask such a file for its device and inode, with
/// `stat()` or `fstat()`, can wait for a filesystem of the client that never answers, which would
/// stop the event loop for good. So the file is told by what the kernel knows by itself.
#[derive(Clone, Copy)]
struct PoolFile {
    number: RawFd,
    file: FileId,
}

/// Tells files that are open apart.
#[derive(Clone, Copy, Debug, PartialEq)]
enum FileId {
    /// Mount and inode as /proc/self/fdinfo has them, which asks no filesystem.
    Fdinfo { mount: u64, inode: u64 },
    /// Device and inode of a file that is safe to ask, for kernels before 5.14, whose fdinfo does
    /// not have the inode.
    Stat { device: u64, inode: u64 },
}

impl FileId {
    /// Takes what /proc says about a descriptor. `stat` is called only if that does not tell and
    /// `is_safe` says that the file can be asked.
    fn new(fdinfo: &str, is_safe: impl FnOnce() -> bool, stat: impl FnOnce() -> Option<Self>) -> Option<Self> {
        // The kernel's own lines come before those of the file.
        let field = |name| fdinfo.lines().find_map(|line| line.strip_prefix(name)?.trim().parse().ok());
        match (field("mnt_id:"), field("ino:")) {
            (Some(mount), Some(inode)) => Some(Self::Fdinfo { mount, inode }),
            _ if is_safe() => stat(),
            _ => None,
        }
    }

    /// Of the file that has this number now, which can be any. `None` is one that is not safe, and
    /// so not that of a pool. The error is `NotFound` if there is no such file.
    fn of(number: RawFd) -> io::Result<Option<Self>> {
        let fdinfo = std::fs::read(format!("/proc/self/fdinfo/{number}"))?;
        // Between the two, smithay's thread may close the file, but what clients send arrives on
        // this thread only.
        let is_safe = || pool_files::is_safe(number);
        let stat = || {
            let metadata = std::fs::metadata(format!("/proc/self/fd/{number}")).ok()?;
            Some(Self::Stat { device: metadata.dev(), inode: metadata.ino() })
        };
        Ok(Self::new(&String::from_utf8_lossy(&fdinfo), is_safe, stat))
    }
}

impl PoolFile {
    /// `None` without /proc. An error means that there is no telling, as when the process has no
    /// file descriptor left.
    fn new(fd: BorrowedFd<'_>) -> io::Result<Option<Self>> {
        let number = fd.as_raw_fd();
        match FileId::of(number) {
            Ok(file) => Ok(file.map(|file| Self { number, file })),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn is_open(&self) -> bool {
        match FileId::of(self.number) {
            Ok(file) => file == Some(self.file),
            // If it cannot be looked at, it may still be there.
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        }
    }
}

/// Takes the pools that are not mapped anymore off [`MAPPED`], and returns the bytes of those
/// that may be. A file descriptor that has just come from a client was closed before, even if it
/// is one of the same file.
fn drop_unmapped(leaving: &mut Vec<(PoolFile, usize)>, new: Option<PoolFile>) -> usize {
    leaving.retain(|(file, size)| {
        let is_mapped = new.is_none_or(|new| new.number != file.number) && file.is_open();
        if !is_mapped {
            MAPPED.fetch_sub(*size, Ordering::Relaxed);
        }
        is_mapped
    });
    leaving.iter().map(|(_, size)| size).sum()
}

/// Stands for a pool whose memory and file descriptor smithay still has. It is shared by the
/// `wl_shm_pool` and the buffers made from it, as smithay's pool is. The sums have it from when it
/// is made until it is dropped.
struct Pool {
    size: AtomicUsize,
    of_client: Arc<PoolSums>,
    /// With [`FEW_ADDRESSES`], to tell when it is unmapped.
    file: Option<PoolFile>,
}

impl Pool {
    fn new(of_client: Arc<PoolSums>, file: Option<PoolFile>, size: usize) -> Self {
        of_client.pools.fetch_add(1, Ordering::Relaxed);
        let pool = Self { size: AtomicUsize::new(0), of_client, file };
        pool.grow(size);
        pool
    }

    fn grow(&self, bytes: usize) {
        for sum in [&self.size, &self.of_client.bytes, &MAPPED] {
            sum.fetch_add(bytes, Ordering::Relaxed);
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        let size = *self.size.get_mut();
        self.of_client.pools.fetch_sub(1, Ordering::Relaxed);
        self.of_client.bytes.fetch_sub(size, Ordering::Relaxed);
        let Some(file) = self.file else {
            MAPPED.fetch_sub(size, Ordering::Relaxed);
            return;
        };
        let mut leaving = LEAVING.lock().unwrap();
        if leaving.len() == leaving.capacity() {
            drop_unmapped(&mut leaving, None);
            // So that it takes as many again until the next time.
            let more = leaving.len().max(64);
            leaving.reserve(more);
        }
        leaving.push((file, size));
    }
}

/// The pools of shared memory of all clients.
///
/// They are not kept with the data of their client: that is out of reach while the objects of a
/// client that is gone are destroyed, and smithay can hold on to it for good. To let go of them
/// when the client is disconnected would be too early, as their memory is mapped until the
/// objects are destroyed, which is after the requests of other clients.
#[derive(Default)]
pub struct ShmPools {
    pools: HashMap<ObjectId, Arc<Pool>>,
    buffers: HashMap<ObjectId, Arc<Pool>>,
    /// Buffers that were destroyed. smithay may still have them, as what a surface shows.
    destroyed: Vec<(Weak<dyn Any + Send + Sync>, Arc<Pool>)>,
}

impl ShmPools {
    /// Counts another pool of this size. If that is not positive, smithay refuses the pool.
    pub fn add_pool(
        &mut self,
        client: &Arc<PoolSums>,
        pool: ObjectId,
        fd: BorrowedFd<'_>,
        size: i32,
    ) -> Result<(), &'static str> {
        let is_full = || client.pools.load(Ordering::Relaxed) >= MAX_SHM_POOLS;
        if is_full() {
            self.drop_released();
        }
        if is_full() {
            return Err("too many pools of shared memory");
        }
        let size = usize::try_from(size).unwrap_or(0);
        let file = if FEW_ADDRESSES {
            PoolFile::new(fd).map_err(|_| "no file descriptor left to look at shared memory")?
        } else {
            None
        };
        if file.is_some() {
            drop_unmapped(&mut LEAVING.lock().unwrap(), file);
        }
        self.make_room(client, size)?;
        self.pools.insert(pool, Arc::new(Pool::new(client.clone(), file, size)));
        Ok(())
    }

    /// Counts what a pool grows by. smithay refuses to make one smaller.
    pub fn resize_pool(&mut self, pool: &ObjectId, size: i32) -> Result<(), &'static str> {
        let Some(pool) = self.pools.get(pool).cloned() else { return Ok(()) };
        let more = usize::try_from(size).unwrap_or(0).saturating_sub(pool.size.load(Ordering::Relaxed));
        self.make_room(&pool.of_client, more)?;
        pool.grow(more);
        Ok(())
    }

    /// Whether a client can have as many bytes mapped in addition.
    fn make_room(&mut self, client: &PoolSums, bytes: usize) -> Result<(), &'static str> {
        // Whether there is, once this many bytes are not mapped anymore.
        let has_room_without = |leaving: usize| {
            let fits = |sum: usize, limit| sum.saturating_add(bytes) <= limit;
            fits(client.bytes.load(Ordering::Relaxed), MAX_MAPPED_OF_CLIENT)
                && fits(MAPPED.load(Ordering::Relaxed).saturating_sub(leaving), MAX_MAPPED)
        };
        let has_room = || has_room_without(0);
        if !has_room() {
            self.drop_released();
        }
        let deadline = Instant::now() + UNMAP_PATIENCE;
        while !has_room() {
            let leaving = drop_unmapped(&mut LEAVING.lock().unwrap(), None);
            if has_room() {
                break;
            }
            if !has_room_without(leaving) || Instant::now() > deadline {
                return Err("too much shared memory");
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        Ok(())
    }

    /// The bytes of a pool, which are those smithay has mapped of it. `None` if there is no such
    /// pool.
    pub fn pool_size(&self, pool: &ObjectId) -> Option<usize> {
        self.pools.get(pool).map(|pool| pool.size.load(Ordering::Relaxed))
    }

    pub fn pool_destroyed(&mut self, pool: &ObjectId) {
        self.pools.remove(pool);
        give_back(&mut self.pools);
    }

    pub fn add_buffer(&mut self, buffer: ObjectId, pool: &ObjectId) {
        if let Some(pool) = self.pools.get(pool) {
            self.buffers.insert(buffer, pool.clone());
        }
    }

    pub fn buffer_destroyed(&mut self, buffer: &impl Resource) {
        let Some(pool) = self.buffers.remove(&buffer.id()) else { return };
        give_back(&mut self.buffers);
        let Some(data) = buffer.object_data() else { return };
        if self.destroyed.len() == self.destroyed.capacity() {
            self.drop_released();
            // So that it takes as many again until the next time.
            self.destroyed.reserve(self.destroyed.len() + 1);
        }
        self.destroyed.push((Arc::downgrade(data), pool));
    }

    /// Forgets a pool or a buffer that smithay refused to make.
    fn refused(&mut self, object: &ObjectId) {
        self.pools.remove(object);
        self.buffers.remove(object);
    }

    /// Lets go of the pools of buffers that smithay has let go of.
    pub fn drop_released(&mut self) {
        self.destroyed.retain(|(data, _)| data.strong_count() > 0);
        self.destroyed.shrink_to(2 * self.destroyed.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsFd, FromRawFd};

    #[test]
    fn files_are_told_by_fdinfo_alone() {
        let id = |fdinfo| FileId::new(fdinfo, || panic!("looked at the file"), || panic!("asked the filesystem"));
        let file = id("pos:\t0\nflags:\t02\nmnt_id:\t22\nino:\t5\n");
        assert_eq!(file, Some(FileId::Fdinfo { mount: 22, inode: 5 }));
        assert_ne!(file, id("pos:\t0\nflags:\t02\nmnt_id:\t22\nino:\t6\n"));
        assert_ne!(file, id("pos:\t0\nflags:\t02\nmnt_id:\t23\nino:\t5\n"));
    }

    #[test]
    fn only_safe_files_are_asked_on_old_kernels() {
        let fdinfo = "pos:\t0\nflags:\t02\nmnt_id:\t22\n";
        assert_eq!(FileId::new(fdinfo, || false, || panic!("asked the filesystem")), None);
        let stat = Some(FileId::Stat { device: 1, inode: 5 });
        assert_eq!(FileId::new(fdinfo, || true, || stat), stat);
    }

    #[test]
    fn a_number_that_another_file_has_now_is_closed() {
        // SAFETY: plain system call, whose new descriptor is owned right away.
        let file = unsafe {
            let number = libc::memfd_create(c"test-pool".as_ptr(), libc::MFD_CLOEXEC);
            assert!(number >= 0, "memfd_create failed");
            OwnedFd::from_raw_fd(number)
        };
        let pool = PoolFile::new(file.as_fd()).unwrap().unwrap();
        assert!(pool.is_open());
        // A pipe is not safe, like a file of a client that was not looked at yet.
        let (other, _writer) = io::pipe().unwrap();
        // SAFETY: plain system call on two descriptors that are open. `file` owns the new one.
        assert_eq!(unsafe { libc::dup2(other.as_raw_fd(), file.as_raw_fd()) }, file.as_raw_fd());
        assert!(!pool.is_open());
        drop(file);
        assert!(!pool.is_open());
    }
}
