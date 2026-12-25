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

use smithay::reexports::wayland_server::protocol::wl_data_offer;
use smithay::reexports::wayland_server::Client;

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
