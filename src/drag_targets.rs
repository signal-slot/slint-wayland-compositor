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

use smithay::reexports::wayland_server::backend::{ClientId, Handle};
use smithay::reexports::wayland_server::protocol::wl_data_device::WlDataDevice;
use smithay::reexports::wayland_server::protocol::wl_data_offer;
use smithay::reexports::wayland_server::Resource;

/// Whether a client can be told about something that another client, or itself, drags.
///
/// smithay tells all devices of a client, so a single old one is enough to end it. Without any
/// there is nobody to be told. That is to be no as well: a device made while the drag is over the
/// client would be told how the pointer moves, but never that it entered.
///
/// The devices are looked up each time, as a client can make another one during the drag.
pub fn can_take_drags(handle: &Handle, client: ClientId) -> bool {
    let mut devices = Vec::new();
    let _ = handle.with_all_objects_for(client, |object| {
        if object.interface().name == WlDataDevice::interface().name {
            devices.push(object);
        }
    });
    // An offer has the version of the device it is made for.
    let is_new =
        |device| handle.object_info(device).is_ok_and(|info| info.version >= wl_data_offer::EVT_SOURCE_ACTIONS_SINCE);
    !devices.is_empty() && devices.into_iter().all(is_new)
}
