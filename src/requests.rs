//! Requests of `wl_compositor` and `wl_shm` objects that are checked before smithay sees them.
//!
//! smithay 0.7.0 panics over some values a client can send here. A panic in a request handler
//! ends the compositor, and with it every other client. The interfaces that is about are
//! dispatched by hand below: what is wrong with a request is dealt with, and everything else is
//! forwarded. The rest of the file is what `delegate_compositor!` and `delegate_shm!` stand for,
//! without these interfaces.

use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::{
    wl_buffer::WlBuffer,
    wl_callback::WlCallback,
    wl_compositor::WlCompositor,
    wl_region::{self, WlRegion},
    wl_shm::{self, WlShm},
    wl_shm_pool::{self, WlShmPool},
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::{self, WlSubsurface},
    wl_surface::{self, WlSurface},
};
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource as _,
};
use smithay::wayland::compositor::{CompositorState, RegionUserData, SubsurfaceUserData, SurfaceUserData};
use smithay::wayland::shm::{ShmBufferUserData, ShmPoolUserData, ShmState};

use crate::state::State;

/// Where damage and regions end, in both directions. No surface gets anywhere near it, and what
/// is within it can still be multiplied by a buffer scale of up to 127 without overflowing.
const MAX_EXTENT: i32 = 1 << 24;

/// Cuts a rectangle down to the part a surface can have: from its origin to [`MAX_EXTENT`].
/// Returns `false` for a negative size, which is no rectangle.
///
/// With both edges of a rectangle in that range, the transforms of smithay cannot overflow:
/// they subtract the position and the size from the size of the surface, one after the other.
fn clip(x: &mut i32, y: &mut i32, width: &mut i32, height: &mut i32) -> bool {
    if *width < 0 || *height < 0 {
        return false;
    }
    for (position, length) in [(x, width), (y, height)] {
        let end = position.saturating_add(*length).clamp(0, MAX_EXTENT);
        *position = (*position).clamp(0, MAX_EXTENT);
        *length = end - *position;
    }
    true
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
            if !clip(x, y, width, height) {
                return;
            }
        }
        <CompositorState as Dispatch<_, _, Self>>::request(state, client, surface, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, surface: &WlSurface, data: &SurfaceUserData) {
        <CompositorState as Dispatch<_, _, Self>>::destroyed(state, client, surface, data);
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
        }
        <CompositorState as Dispatch<_, _, Self>>::request(state, client, region, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, region: &WlRegion, data: &RegionUserData) {
        <CompositorState as Dispatch<_, _, Self>>::destroyed(state, client, region, data);
    }
}

impl Dispatch<WlSubsurface, SubsurfaceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        subsurface: &WlSubsurface,
        request: wl_subsurface::Request,
        data: &SubsurfaceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_subsurface::Request;
        // smithay takes the surface out of the list of siblings and then looks for its place
        // relative to itself, which can be beyond the end of the list.
        if let Request::PlaceAbove { sibling } | Request::PlaceBelow { sibling } = &request {
            if sibling == data.surface() {
                subsurface.post_error(wl_subsurface::Error::BadSurface, "a surface is not a sibling of itself");
                return;
            }
        }
        <CompositorState as Dispatch<_, _, Self>>::request(
            state, client, subsurface, request, data, display, data_init,
        );
    }

    fn destroyed(state: &mut Self, client: ClientId, subsurface: &WlSubsurface, data: &SubsurfaceUserData) {
        <CompositorState as Dispatch<_, _, Self>>::destroyed(state, client, subsurface, data);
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
        // smithay posts the same error, but goes on with the size.
        if let wl_shm_pool::Request::Resize { size: ..=0 } = request {
            pool.post_error(wl_shm::Error::InvalidFd, "invalid wl_shm_pool size");
            return;
        }
        <ShmState as Dispatch<_, _, Self>>::request(state, client, pool, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, pool: &WlShmPool, data: &ShmPoolUserData) {
        <ShmState as Dispatch<_, _, Self>>::destroyed(state, client, pool, data);
    }
}

// The rest of `delegate_compositor!`.
delegate_global_dispatch!(State: [WlCompositor: ()] => CompositorState);
delegate_global_dispatch!(State: [WlSubcompositor: ()] => CompositorState);
delegate_dispatch!(State: [WlCompositor: ()] => CompositorState);
delegate_dispatch!(State: [WlCallback: ()] => CompositorState);
delegate_dispatch!(State: [WlSubcompositor: ()] => CompositorState);

// The rest of `delegate_shm!`.
delegate_global_dispatch!(State: [WlShm: ()] => ShmState);
delegate_dispatch!(State: [WlShm: ()] => ShmState);
delegate_dispatch!(State: [WlBuffer: ShmBufferUserData] => ShmState);
