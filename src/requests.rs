//! Requests of `wl_compositor` and `wl_shm` objects that are checked before smithay sees them.
//!
//! smithay 0.7.0 panics over some values a client can send here. A panic in a request handler
//! ends the compositor, and with it every other client. It also keeps whatever a client piles
//! up, for which `crate::limits` has the limits. The interfaces that is about are dispatched by
//! hand below: what is wrong with a request is dealt with, and everything else is forwarded. The
//! rest of the file is what `delegate_compositor!` and `delegate_shm!` stand for, without these
//! interfaces.
//!
//! smithay also leaves the frame callbacks of a surface that is destroyed in the client's table of
//! objects, where they stay for as long as the client does. They are destroyed with the surface
//! here.

use std::os::fd::AsFd;
use std::sync::Mutex;

use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::WlCallback,
    wl_compositor::{self, WlCompositor},
    wl_region::{self, WlRegion},
    wl_shm::{self, WlShm},
    wl_shm_pool::{self, WlShmPool},
    wl_subcompositor::{self, WlSubcompositor},
    wl_subsurface::{self, WlSubsurface},
    wl_surface::{self, WlSurface},
};
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New,
    Resource, WEnum,
};
use smithay::wayland::compositor::{
    get_children, is_sync_subsurface, with_states, CompositorState, RegionUserData, SubsurfaceUserData,
    SurfaceAttributes, SurfaceUserData,
};
use smithay::wayland::shm::{ShmBufferUserData, ShmPoolUserData, ShmState};

use crate::buffer::{nv12_shm, SHM_FORMATS};
use crate::limits::{self, end_client, identify};
use crate::objects;
use crate::pool_files;
use crate::state::{ClientState, State};
use crate::uncommitted::{apply_waiting, keep_during_commit, note_role};
use crate::MAX_SIZE;

/// Where damage and regions end, in both directions. No surface gets anywhere near it, and what
/// is within it can still be multiplied by a buffer scale of up to 127 without overflowing.
pub const MAX_EXTENT: i32 = 1 << 24;

/// Cuts a rectangle down to the part a surface can have: from its origin to [`MAX_EXTENT`].
/// Returns `false` if nothing is left of it, or if its size is negative.
///
/// Damage without a size must not get to smithay: with a viewport that leaves the surface
/// without one, it computes a negative size for such damage and asserts against that. In a region
/// a rectangle without a size contains no point, so nothing is lost there.
///
/// With both edges of a rectangle in that range, the transforms of smithay cannot overflow:
/// they subtract the position and the size from the size of the surface, one after the other.
fn clip(x: &mut i32, y: &mut i32, width: &mut i32, height: &mut i32) -> bool {
    if *width < 0 || *height < 0 {
        return false;
    }
    for (position, length) in [(x, &mut *width), (y, &mut *height)] {
        let end = position.saturating_add(*length).clamp(0, MAX_EXTENT);
        *position = (*position).clamp(0, MAX_EXTENT);
        *length = end - *position;
    }
    *width > 0 && *height > 0
}

/// The frame callbacks a surface was asked for, also those of commits that wait for the parent,
/// which smithay does not show. Answered ones stay in here until the list is full.
/// `crate::limits` bounds how many are not answered.
#[derive(Default)]
struct Callbacks(Mutex<Vec<WlCallback>>);

/// Notes the frame callback that was just added to a surface.
fn note_callback(surface: &WlSurface) {
    with_states(surface, |states| {
        let added = states.cached_state.get::<SurfaceAttributes>().pending().frame_callbacks.last().cloned();
        states.data_map.insert_if_missing_threadsafe(Callbacks::default);
        let mut callbacks = states.data_map.get::<Callbacks>().unwrap().0.lock().unwrap();
        // Only when the list is full, and with room for as many again afterwards, so that a
        // callback costs the same however many there are.
        if callbacks.len() == callbacks.capacity() {
            callbacks.retain(Resource::is_alive);
            let len = callbacks.len();
            callbacks.reserve(len + 1);
        }
        callbacks.extend(added);
    });
}

/// Destroys the frame callbacks of a surface that nobody is going to answer anymore.
fn destroy_callbacks(surface: &WlSurface) {
    let Some(handle) = surface.handle().upgrade() else { return };
    let callbacks = with_states(surface, |states| {
        states.data_map.get::<Callbacks>().map(|callbacks| std::mem::take(&mut *callbacks.0.lock().unwrap()))
    });
    for callback in callbacks.into_iter().flatten().filter(Resource::is_alive) {
        // Fails only if the client is gone, and the callback with it.
        let _ = handle.destroy_object::<State>(&callback.id());
    }
}

impl Dispatch<WlCompositor, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        compositor: &WlCompositor,
        mut request: wl_compositor::Request,
        data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_compositor::Request;
        if let Request::CreateSurface { id } = request {
            let (id, surface) = identify(id, data_init);
            state.use_list_of(&surface);
            request = Request::CreateSurface { id };
        }
        <CompositorState as Dispatch<_, _, Self>>::request(
            state, client, compositor, request, data, display, data_init,
        );
    }

    fn destroyed(state: &mut Self, client: ClientId, compositor: &WlCompositor, data: &()) {
        <CompositorState as Dispatch<_, _, Self>>::destroyed(state, client, compositor, data);
    }
}

impl Dispatch<WlSurface, SurfaceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        surface: &WlSurface,
        mut request: wl_surface::Request,
        data: &SurfaceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_surface::Request;
        if let Request::Damage { x, y, width, height } | Request::DamageBuffer { x, y, width, height } = &mut request {
            if !clip(x, y, width, height) || !limits::take_damage(surface) {
                return;
            }
        }
        if let Request::Commit = &request {
            if let Err(message) = limits::count_commit(surface) {
                return end_client(display, surface, message);
            }
        }
        // Before smithay marks it as gone: with libwayland-server nobody can be told of it then.
        if let Request::Destroy = &request {
            state.leave_drag_target(surface);
        }
        let is_callback = matches!(request, Request::Frame { .. });
        let is_commit = matches!(request, Request::Commit);
        let is_region = matches!(request, Request::SetOpaqueRegion { .. } | Request::SetInputRegion { .. });
        let opaque_region = match &request {
            Request::SetOpaqueRegion { region } => region.clone(),
            _ => None,
        };
        let forward = || {
            <CompositorState as Dispatch<_, _, Self>>::request(
                state, client, surface, request, data, display, data_init,
            )
        };
        if is_commit {
            keep_during_commit(surface, display, forward);
        } else {
            forward();
        }
        // Not before, as smithay is what copies the region.
        if let Some(region) = opaque_region {
            state.regions.bound_opaque_region(&region, surface);
        }
        if is_region {
            limits::count_regions(surface);
        }
        if is_region || is_commit {
            if let Err(message) = limits::check_kept(client) {
                return end_client(display, surface, message);
            }
        }
        // Not before, as smithay is what initializes the callback.
        if is_callback {
            note_callback(surface);
            if let Err(message) = limits::count_callback(surface) {
                end_client(display, surface, message);
            }
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, surface: &WlSurface, data: &SurfaceUserData) {
        objects::forget(surface, client.clone());
        destroy_callbacks(surface);
        // Before smithay takes them from it.
        let subsurfaces = get_children(surface);
        state.use_list_of(&surface.id());
        <CompositorState as Dispatch<_, _, Self>>::destroyed(state, client.clone(), surface, data);
        subsurfaces.iter().for_each(|subsurface| state.taken_out(subsurface));
        state.surface_removed(client);
    }
}

impl Dispatch<WlRegion, RegionUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        region: &WlRegion,
        mut request: wl_region::Request,
        data: &RegionUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_region::Request;
        if let Request::Add { x, y, width, height } | Request::Subtract { x, y, width, height } = &mut request {
            if !clip(x, y, width, height) {
                return;
            }
            if let Err(message) = state.regions.count_rectangle(region) {
                return end_client(display, region, message);
            }
        }
        <CompositorState as Dispatch<_, _, Self>>::request(state, client, region, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, region: &WlRegion, data: &RegionUserData) {
        state.regions.forget(region);
        <CompositorState as Dispatch<_, _, Self>>::destroyed(state, client, region, data);
    }
}

impl Dispatch<WlSubcompositor, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        subcompositor: &WlSubcompositor,
        request: wl_subcompositor::Request,
        data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_subcompositor::Request;
        let mut added = None;
        let request = match request {
            Request::GetSubsurface { id, surface, parent } => {
                if let Err(message) = limits::check_subsurface(&surface, &parent) {
                    let _ = identify(id, data_init);
                    return subcompositor.post_error(wl_subcompositor::Error::BadParent, message);
                }
                let (id, subsurface) = identify(id, data_init);
                added = Some((surface.clone(), subsurface));
                Request::GetSubsurface { id, surface, parent }
            }
            other => other,
        };
        <CompositorState as Dispatch<_, _, Self>>::request(
            state,
            client,
            subcompositor,
            request,
            data,
            display,
            data_init,
        );
        if let Some((surface, id)) = added {
            if let Ok(subsurface) = WlSubsurface::from_id(display, id) {
                note_role(&surface, &subsurface);
                // It may have had content before, which is not to be shown nor to take anything until
                // its parent commits. No window had it, so none has to be measured or told.
                state.taken_out(&surface);
            }
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, subcompositor: &WlSubcompositor, data: &()) {
        <CompositorState as Dispatch<_, _, Self>>::destroyed(state, client, subcompositor, data);
    }
}

impl Dispatch<WlSubsurface, SubsurfaceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        subsurface: &WlSubsurface,
        mut request: wl_subsurface::Request,
        data: &SubsurfaceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_subsurface::Request;
        // smithay adds positions up without overflowing, so that one far away makes a window of
        // some two billion pixels. From here on, the sum of all of them down a tree fits, too.
        if let Request::SetPosition { x, y } = &mut request {
            (*x, *y) = ((*x).clamp(-MAX_SIZE, MAX_SIZE), (*y).clamp(-MAX_SIZE, MAX_SIZE));
        }
        // smithay takes the surface out of the list of siblings and then looks for its place
        // relative to itself, which can be beyond the end of the list.
        if let Request::PlaceAbove { sibling } | Request::PlaceBelow { sibling } = &request {
            if sibling == data.surface() {
                subsurface.post_error(wl_subsurface::Error::BadSurface, "a surface is not a sibling of itself");
                return;
            }
        }
        let waits = matches!(request, Request::SetDesync) && is_sync_subsurface(data.surface());
        <CompositorState as Dispatch<_, _, Self>>::request(
            state, client, subsurface, request, data, display, data_init,
        );
        // It still does if a surface above is a synchronized subsurface.
        if waits && !is_sync_subsurface(data.surface()) {
            apply_waiting(state, client, data.surface(), display, data_init);
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, subsurface: &WlSubsurface, data: &SubsurfaceUserData) {
        <CompositorState as Dispatch<_, _, Self>>::destroyed(state, client.clone(), subsurface, data);
        // The surface is gone from its parent at once, without a commit, and cannot be traced back
        // to its toplevel anymore.
        state.mark_all_dirty();
        state.subsurface_removed();
        state.taken_out(data.surface());
        state.surface_removed(client);
    }
}

impl Dispatch<WlShm, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        shm: &WlShm,
        request: wl_shm::Request,
        data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_shm::Request;
        let request = match request {
            Request::CreatePool { id, fd, size } => {
                let (id, pool) = identify(id, data_init);
                if !pool_files::is_safe(fd.as_fd()) {
                    pool_files::close(fd);
                    return shm.post_error(wl_shm::Error::InvalidFd, "wl_shm takes no files of FUSE or unknown mounts");
                }
                let sums = &client.get_data::<ClientState>().expect("clients are created with ClientState").shm_pools;
                if let Err(message) = state.shm_pools.add_pool(sums, pool, fd.as_fd(), size) {
                    return end_client(display, shm, message);
                }
                // After the above, which waits for pools that are about to be unmapped. smithay
                // refuses a size that is not positive.
                if size > 0 && !pool_files::is_replaceable(fd.as_fd(), size as usize) {
                    pool_files::close(fd);
                    return shm
                        .post_error(wl_shm::Error::InvalidFd, "wl_shm cannot use this many bytes, or huge pages");
                }
                Request::CreatePool { id, fd, size }
            }
            other => other,
        };
        <ShmState as Dispatch<_, _, Self>>::request(state, client, shm, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, shm: &WlShm, data: &()) {
        <ShmState as Dispatch<_, _, Self>>::destroyed(state, client, shm, data);
    }
}

impl Dispatch<WlShmPool, ShmPoolUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        pool: &WlShmPool,
        request: wl_shm_pool::Request,
        data: &ShmPoolUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_shm_pool::Request;
        let request = match request {
            // smithay posts the same error, but goes on with the size.
            Request::Resize { size: ..=0 } => {
                return pool.post_error(wl_shm::Error::InvalidFd, "invalid wl_shm_pool size");
            }
            Request::Resize { size } => {
                if let Err(message) = state.shm_pools.resize_pool(&pool.id(), size) {
                    return end_client(display, pool, message);
                }
                if !pool_files::is_mappable(size as usize) {
                    return pool.post_error(wl_shm::Error::InvalidFd, "wl_shm_pool cannot have this many bytes");
                }
                Request::Resize { size }
            }
            Request::CreateBuffer { id, offset, width, height, stride, format } => {
                let (id, buffer) = identify(id, data_init);
                let format = match format {
                    // smithay refuses every buffer in NV12, so it is checked here and gets there as
                    // one of another format with the same numbers.
                    WEnum::Value(wl_shm::Format::Nv12) if state.nv12_in_shm => {
                        let size = state.shm_pools.pool_size(&pool.id()).unwrap_or(0);
                        if let Err(message) = nv12_shm::check(offset, width, height, stride, size) {
                            return pool.post_error(wl_shm::Error::InvalidStride, message);
                        }
                        WEnum::Value(nv12_shm::STAND_IN)
                    }
                    // smithay knows this format only for the above.
                    WEnum::Value(nv12_shm::STAND_IN) => {
                        let message = format!("format {:?} not supported", nv12_shm::STAND_IN);
                        return pool.post_error(wl_shm::Error::InvalidFormat, message);
                    }
                    other => other,
                };
                state.shm_pools.add_buffer(buffer, &pool.id());
                Request::CreateBuffer { id, offset, width, height, stride, format }
            }
            other => other,
        };
        <ShmState as Dispatch<_, _, Self>>::request(state, client, pool, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, pool: &WlShmPool, data: &ShmPoolUserData) {
        state.shm_pools.pool_destroyed(&pool.id());
        <ShmState as Dispatch<_, _, Self>>::destroyed(state, client, pool, data);
    }
}

impl Dispatch<WlBuffer, ShmBufferUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        buffer: &WlBuffer,
        request: wl_buffer::Request,
        data: &ShmBufferUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        <ShmState as Dispatch<_, _, Self>>::request(state, client, buffer, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, buffer: &WlBuffer, data: &ShmBufferUserData) {
        state.shm_pools.buffer_destroyed(buffer);
        <ShmState as Dispatch<_, _, Self>>::destroyed(state, client, buffer, data);
    }
}

// The rest of `delegate_compositor!`.
delegate_global_dispatch!(State: [WlCompositor: ()] => CompositorState);
delegate_global_dispatch!(State: [WlSubcompositor: ()] => CompositorState);
delegate_dispatch!(State: [WlCallback: ()] => CompositorState);

/// What `delegate_shm!` leaves to smithay, which would list every format it takes: one of them
/// only stands in for another, see `crate::buffer::nv12_shm`.
impl GlobalDispatch<WlShm, ()> for State {
    fn bind(
        state: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        shm: New<WlShm>,
        _: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let shm = data_init.init(shm, ());
        for format in SHM_FORMATS {
            shm.format(format);
        }
        // GStreamer's waylandsink before 1.24.1 uses dmabufs in NV12 only if it is listed here as well.
        // Not listed without them: programs that decode in software would switch to it from RGB, and
        // converting it costs more here than it saves them. Who has bound wl_shm before the dmabufs were
        // offered, which is when Slint sets up its rendering, is not told later.
        if state.nv12_in_dmabufs.is_ok() {
            shm.format(wl_shm::Format::Nv12);
        }
    }
}
