//! How many MIME types the clipboard, the primary selection and a drag can have, and what
//! becomes of the devices of clients that are gone.
//!
//! smithay keeps every type a client offers and sends all of them to the next client that
//! gets the keyboard focus or has something dragged over it. That client is disconnected if
//! they do not fit into its connection, so the client that offers them could end others.
//! The requests of sources are therefore looked at here before smithay gets them.
//!
//! smithay also keeps every device (`wl_data_device` and that of the primary selection) in a list
//! it goes through whenever the focus changes, and takes one off only when the client asks for
//! its destruction. Nearly all clients just disconnect. The devices that are gone are therefore
//! noted here, and smithay is told with the request the client did not send, also when the
//! compositor is dropped.
//!
//! A drag is only started for the client that got the press which is going on, and only one at a
//! time. smithay goes by the serial of the press alone.
//!
//! smithay does not notice when the source of a selection or a drag goes away. What came from it is
//! noted in `crate::receive::Offers`, and ended by `State::end_what_lost_its_source()`.
//!
//! smithay tells nobody about the selections, as it does not know who has the keyboard: that is done
//! by `crate::receive::Offers`, here after a client has set one and for a device that is made while
//! its client has the keyboard. A client that keeps too many of the offers it gets for what it does
//! is disconnected.
//!
//! That is all this module adds to `delegate_data_device!` and `delegate_primary_selection!`,
//! which it takes the place of.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use smithay::reexports::wayland_protocols::wp::primary_selection::zv1::server::{
    zwp_primary_selection_device_manager_v1::{self, ZwpPrimarySelectionDeviceManagerV1},
    zwp_primary_selection_device_v1::{self, ZwpPrimarySelectionDeviceV1},
    zwp_primary_selection_source_v1::{self, ZwpPrimarySelectionSourceV1},
};
use smithay::reexports::wayland_server::backend::protocol::Message;
use smithay::reexports::wayland_server::backend::{ClientId, DisconnectReason, ObjectId};
use smithay::reexports::wayland_server::protocol::{
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::{self, WlDataDeviceManager},
    wl_data_source::{self, WlDataSource},
};
use smithay::reexports::wayland_server::{
    delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource,
};
use smithay::wayland::selection::data_device::{DataDeviceState, DataDeviceUserData, DataSourceUserData};
use smithay::wayland::selection::primary_selection::{
    PrimaryDeviceManagerGlobalData, PrimaryDeviceUserData, PrimarySelectionState, PrimarySourceUserData,
};
use smithay::wayland::selection::SelectionTarget;

use crate::limits::{end_client, give_back, identify, SelectionDevices};
use crate::receive;
use crate::state::State;

/// How many MIME types a source can offer. Office programs offer some dozens.
pub const MAX_TYPES: usize = 256;

/// How many bytes the events that tell another client about the types of a source can take
/// together. The types of office programs take a few KiB. A connection holds about 200 KiB
/// for a client that is not reading (`net.core.wmem_default`), and a change of the focus
/// sends the types of two sources, clipboard and primary selection.
pub const MAX_BYTES: usize = 16 * 1024;

/// What a source has offered so far.
#[derive(Default)]
struct Offered {
    types: usize,
    bytes: usize,
}

/// What the sources that exist have offered. smithay knows it too, but does not let others
/// look at the types of a primary selection source.
#[derive(Default)]
pub struct SelectionSources(HashMap<ObjectId, Offered>);

impl SelectionSources {
    /// Counts another type of a source, if there is room for it.
    fn accept(&mut self, source: ObjectId, mime_type: &str) -> bool {
        let offered = self.0.entry(source).or_default();
        // The header of the message, the length of the string, and the string with its
        // terminator, filled up to a multiple of four.
        let bytes = offered.bytes + 8 + 4 + (mime_type.len() + 1).next_multiple_of(4);
        if offered.types == MAX_TYPES || bytes > MAX_BYTES {
            return false;
        }
        *offered = Offered { types: offered.types + 1, bytes };
        true
    }

    /// Forgets a source that is gone.
    fn forget(&mut self, source: &ObjectId) {
        self.0.remove(source);
        give_back(&mut self.0);
    }
}

/// Sources of the clipboard and of drags.
impl Dispatch<WlDataSource, DataSourceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        source: &WlDataSource,
        request: wl_data_source::Request,
        data: &DataSourceUserData,
        display_handle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wl_data_source::Request::Offer { mime_type } = &request {
            if !state.selection_sources.accept(source.id(), mime_type) {
                return;
            }
        }
        <DataDeviceState as Dispatch<_, _, Self>>::request(
            state,
            client,
            source,
            request,
            data,
            display_handle,
            data_init,
        );
    }

    /// Also called when the client disconnects.
    fn destroyed(state: &mut Self, client: ClientId, source: &WlDataSource, data: &DataSourceUserData) {
        state.selection_sources.forget(&source.id());
        state.offers.source_destroyed(&source.id());
        <DataDeviceState as Dispatch<_, _, Self>>::destroyed(state, client, source, data);
    }
}

impl Dispatch<ZwpPrimarySelectionSourceV1, PrimarySourceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        source: &ZwpPrimarySelectionSourceV1,
        request: zwp_primary_selection_source_v1::Request,
        data: &PrimarySourceUserData,
        display_handle: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwp_primary_selection_source_v1::Request::Offer { mime_type } = &request {
            if !state.selection_sources.accept(source.id(), mime_type) {
                return;
            }
        }
        <PrimarySelectionState as Dispatch<_, _, Self>>::request(
            state,
            client,
            source,
            request,
            data,
            display_handle,
            data_init,
        );
    }

    /// Also called when the client disconnects.
    fn destroyed(
        state: &mut Self,
        client: ClientId,
        source: &ZwpPrimarySelectionSourceV1,
        data: &PrimarySourceUserData,
    ) {
        state.selection_sources.forget(&source.id());
        state.offers.source_destroyed(&source.id());
        <PrimarySelectionState as Dispatch<_, _, Self>>::destroyed(state, client, source, data);
    }
}

/// Devices that are gone, but may still be in the list of smithay. Those a client released itself
/// are not; to have smithay look for them once more does no harm.
#[derive(Default)]
pub struct GoneDevices {
    clipboard: Vec<WlDataDevice>,
    primary: Vec<ZwpPrimarySelectionDeviceV1>,
}

/// Does something with the number of devices of a client, if it is still there.
fn with_devices<T>(
    resource: &impl Resource,
    client: ClientId,
    f: impl FnOnce(&mut SelectionDevices) -> T,
) -> Option<T> {
    receive::with_devices(&resource.handle().upgrade()?, client, f)
}

/// To be called when a client was made offers for what it has just asked for.
fn limit_offers(client: &Client, object: &impl Resource, display: &DisplayHandle) {
    if let Some(Err(message)) = with_devices(object, client.id(), |devices| devices.check_offers()) {
        end_client(display, object, message);
    }
}

/// Has smithay forget the devices that are gone.
///
/// This cannot be done as soon as a device is gone, as a request can only be forwarded while one is
/// handled. Which client that is from does not matter to smithay here.
fn forget_gone_devices(
    state: &mut State,
    client: &Client,
    display: &DisplayHandle,
    data_init: &mut DataInit<'_, State>,
) {
    let gone = std::mem::take(&mut state.gone_devices);
    for device in gone.clipboard {
        let Some(data) = device.data::<DataDeviceUserData>() else { continue };
        let release = wl_data_device::Request::Release;
        <DataDeviceState as Dispatch<_, _, State>>::request(state, client, &device, release, data, display, data_init);
    }
    for device in gone.primary {
        let Some(data) = device.data::<PrimaryDeviceUserData>() else { continue };
        let destroy = zwp_primary_selection_device_v1::Request::Destroy;
        <PrimarySelectionState as Dispatch<_, _, State>>::request(
            state, client, &device, destroy, data, display, data_init,
        );
    }
}

/// To be called before smithay makes a device: has it forget those that are gone, so that they do
/// not pile up, and counts the new one.
fn before_new_device(
    state: &mut State,
    client: &Client,
    manager: &impl Resource,
    display: &DisplayHandle,
    data_init: &mut DataInit<'_, State>,
) -> Result<(), &'static str> {
    forget_gone_devices(state, client, display, data_init);
    with_devices(manager, client.id(), SelectionDevices::add).unwrap_or(Ok(()))
}

/// Marks the device of `forget_devices_for_good()`, which smithay does not know.
struct Forgetting;

impl Dispatch<WlDataDevice, Forgetting> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        _device: &WlDataDevice,
        _request: wl_data_device::Request,
        _data: &Forgetting,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        forget_gone_devices(state, client, display, data_init);
    }
}

/// Has smithay forget the devices of all clients once those are disconnected, for a compositor that
/// is dropped. The seat has the list, a device in it has its `wl_seat`, and that has the seat: with a
/// device left, the seat would stay for good, with the keyboard and the file of its keymap.
///
/// No client is there anymore whose request could be handled, so one of our own makes one. It is
/// not sent, but given to the object it is for. Without file descriptors for the client, the seat
/// stays.
pub fn forget_devices_for_good(state: &mut State, display: &DisplayHandle) {
    if state.gone_devices.clipboard.is_empty() && state.gone_devices.primary.is_empty() {
        return;
    }
    let Ok((ours, _theirs)) = UnixStream::pair() else { return };
    let Ok(client) = display.clone().insert_client(ours, Arc::new(())) else { return };
    let handle = display.backend_handle();
    if let Ok(device) = client.create_resource::<WlDataDevice, _, State>(display, 3, Forgetting) {
        if let Ok(data) = handle.get_object_data::<State>(device.id()) {
            let opcode = wl_data_device::REQ_RELEASE_OPCODE;
            let release = Message { sender_id: device.id(), opcode, args: Default::default() };
            data.request(&handle, state, client.id(), release);
        }
    }
    handle.kill_client(client.id(), DisconnectReason::ConnectionClosed);
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        manager: &WlDataDeviceManager,
        request: wl_data_device_manager::Request,
        data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_data_device_manager::Request;
        let mut made = None;
        let request = match request {
            Request::GetDataDevice { id, seat } => {
                if let Err(message) = before_new_device(state, client, manager, display, data_init) {
                    let _ = identify(id, data_init);
                    return end_client(display, manager, message);
                }
                let (id, device) = identify(id, data_init);
                made = Some(device);
                Request::GetDataDevice { id, seat }
            }
            other => other,
        };
        <DataDeviceState as Dispatch<_, _, Self>>::request(state, client, manager, request, data, display, data_init);
        if let Some(device) = made.and_then(|id| WlDataDevice::from_id(display, id).ok()) {
            let (id, version) = (device.id(), device.version());
            with_devices(manager, client.id(), |devices| devices.add_data_device(id, version));
            if state.client_has_keyboard(&device) {
                state.offers.tell_data_device(display, &device, true);
                limit_offers(client, manager, display);
            }
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, manager: &WlDataDeviceManager, data: &()) {
        <DataDeviceState as Dispatch<_, _, Self>>::destroyed(state, client, manager, data);
    }
}

impl Dispatch<WlDataDevice, DataDeviceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        device: &WlDataDevice,
        request: wl_data_device::Request,
        data: &DataDeviceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wl_data_device::Request::StartDrag { origin, serial, .. } = &request {
            // Ignored like smithay ignores a drag with the wrong serial: the icon gets no role, and
            // the source is told nothing.
            if !state.can_start_drag(origin) {
                return;
            }
            state.detach_press(origin, (*serial).into());
        }
        let is_selection = matches!(request, wl_data_device::Request::SetSelection { .. });
        if let wl_data_device::Request::SetSelection { source, .. } = &request {
            state.offers.selection_asked_for(source.as_ref().map(Resource::id));
        }
        <DataDeviceState as Dispatch<_, _, Self>>::request(state, client, device, request, data, display, data_init);
        if is_selection && state.offers.is_focused(Some(client)) {
            state.offers.tell_focused(display, SelectionTarget::Clipboard, true);
            limit_offers(client, device, display);
        }
    }

    /// Also called when the client disconnects.
    fn destroyed(state: &mut Self, client: ClientId, device: &WlDataDevice, data: &DataDeviceUserData) {
        with_devices(device, client.clone(), |devices| {
            devices.remove_data_device(&device.id());
            devices.remove();
        });
        state.gone_devices.clipboard.push(device.clone());
        <DataDeviceState as Dispatch<_, _, Self>>::destroyed(state, client, device, data);
    }
}

impl Dispatch<ZwpPrimarySelectionDeviceManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        manager: &ZwpPrimarySelectionDeviceManagerV1,
        request: zwp_primary_selection_device_manager_v1::Request,
        data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwp_primary_selection_device_manager_v1::Request;
        let mut made = None;
        let request = match request {
            Request::GetDevice { id, seat } => {
                if let Err(message) = before_new_device(state, client, manager, display, data_init) {
                    let _ = identify(id, data_init);
                    return end_client(display, manager, message);
                }
                let (id, device) = identify(id, data_init);
                made = Some(device);
                Request::GetDevice { id, seat }
            }
            other => other,
        };
        <PrimarySelectionState as Dispatch<_, _, Self>>::request(
            state, client, manager, request, data, display, data_init,
        );
        if let Some(device) = made.and_then(|id| ZwpPrimarySelectionDeviceV1::from_id(display, id).ok()) {
            with_devices(manager, client.id(), |devices| devices.add_primary_device(device.id()));
            if state.client_has_keyboard(&device) {
                state.offers.tell_primary_device(display, &device, true);
                limit_offers(client, manager, display);
            }
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, manager: &ZwpPrimarySelectionDeviceManagerV1, data: &()) {
        <PrimarySelectionState as Dispatch<_, _, Self>>::destroyed(state, client, manager, data);
    }
}

impl Dispatch<ZwpPrimarySelectionDeviceV1, PrimaryDeviceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        device: &ZwpPrimarySelectionDeviceV1,
        request: zwp_primary_selection_device_v1::Request,
        data: &PrimaryDeviceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let is_selection = matches!(request, zwp_primary_selection_device_v1::Request::SetSelection { .. });
        if let zwp_primary_selection_device_v1::Request::SetSelection { source, .. } = &request {
            state.offers.selection_asked_for(source.as_ref().map(Resource::id));
        }
        <PrimarySelectionState as Dispatch<_, _, Self>>::request(
            state, client, device, request, data, display, data_init,
        );
        if is_selection && state.offers.is_focused(Some(client)) {
            state.offers.tell_focused(display, SelectionTarget::Primary, true);
            limit_offers(client, device, display);
        }
    }

    /// Also called when the client disconnects.
    fn destroyed(
        state: &mut Self,
        client: ClientId,
        device: &ZwpPrimarySelectionDeviceV1,
        data: &PrimaryDeviceUserData,
    ) {
        with_devices(device, client.clone(), |devices| {
            devices.remove_primary_device(&device.id());
            devices.remove();
        });
        state.gone_devices.primary.push(device.clone());
        <PrimarySelectionState as Dispatch<_, _, Self>>::destroyed(state, client, device, data);
    }
}

delegate_global_dispatch!(State: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_global_dispatch!(State: [
    ZwpPrimarySelectionDeviceManagerV1: PrimaryDeviceManagerGlobalData
] => PrimarySelectionState);
