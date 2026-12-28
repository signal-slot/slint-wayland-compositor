//! Which clients can be told that something is dragged over them.
//!
//! smithay 0.7.0 sends `wl_data_offer.source_actions` with every offer of a drag. It exists since
//! version 3 only, and libwayland aborts a program that gets an event its version does not have:
//! one client could end another by dragging something over it. Programs made with GLFW 3.3 are of
//! that kind. They could not take a drop either, as smithay waits for them to choose an action,
//! which came with the same version.
//!
//! smithay offers no way to leave out that one event, and wayland-backend passes on what it is
//! told to send whatever the version. So a drag takes no notice of the windows of such clients,
//! as if nothing were there.
//!
//! A drag without a source is told to nobody but the client it is from. smithay knows that one by the
//! surface the drag began on, and libwayland-server no longer tells whose that is once it is
//! destroyed: the client would hear nothing anymore. [`tell_own_client()`] tells it then.

use smithay::input::pointer::MotionEvent;
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_data_device::WlDataDevice;
use smithay::reexports::wayland_server::protocol::wl_data_offer;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{Logical, Point};

use crate::state::ClientState;

/// Whether a client can be told about something that another client, or itself, drags.
///
/// smithay tells all devices of a client, so a single old one is enough to end it. Without any
/// there is nobody to be told. That is to be no as well: a device made while the drag is over the
/// client would be told how the pointer moves, but never that it entered.
///
/// This is asked with every motion, as a client can make another device during the drag. The
/// devices are therefore noted as they are made and destroyed (`crate::selection`): to look
/// through all objects of the client would take as long as it pleases.
pub fn can_take_drags(client: &Client) -> bool {
    let Some(data) = client.get_data::<ClientState>() else { return false };
    let devices = data.selection_devices.lock().unwrap();
    // An offer has the version of the device it is made for.
    let mut versions = devices.data_devices();
    versions.len() > 0 && versions.all(|version| version >= wl_data_offer::EVT_SOURCE_ACTIONS_SINCE)
}

/// Where a drag without a source comes from.
pub struct DragOrigin {
    pub client: ClientId,
    /// The surface it began on, which may be gone.
    pub surface: ObjectId,
}

/// Tells the client of a drag without a source that the drag went from one of its surfaces to
/// another, or moved on the same one, as far as smithay did not. The end is left to smithay, which
/// does not look at where the drag began for its last `leave`.
pub fn tell_own_client(
    display: &DisplayHandle,
    origin: &DragOrigin,
    from: Option<&WlSurface>,
    to: Option<&(WlSurface, Point<f64, Logical>)>,
    event: &MotionEvent,
) {
    // What smithay asks before each of these events. With wayland-backend's own implementation the
    // answer stays the same when the surface is gone, and nothing is left to be told here.
    let untold = |surface: &WlSurface| !origin.surface.same_client_as(&surface.id());
    let stays = from == to.map(|(surface, _)| surface);
    let left = from.is_some_and(|surface| !stays && untold(surface));
    let to = to.filter(|(surface, _)| untold(surface));
    if !left && to.is_none() {
        return;
    }
    let Ok(data) = display.backend_handle().get_client_data(origin.client.clone()) else { return };
    let Some(data) = (*data).downcast_ref::<ClientState>() else { return };
    let devices: Vec<_> = data.selection_devices.lock().unwrap().data_device_ids().cloned().collect();
    for device in devices.into_iter().filter_map(|id| WlDataDevice::from_id(display, id).ok()) {
        if left {
            device.leave();
        }
        let Some((surface, location)) = to else { continue };
        let (x, y) = (event.location - *location).into();
        if stays {
            device.motion(event.time, x, y);
        } else {
            device.enter(event.serial.into(), surface, x, y, None);
        }
    }
}
