//! How many MIME types the clipboard, the primary selection and a drag can have.
//!
//! smithay keeps every type a client offers and sends all of them to the next client that
//! gets the keyboard focus or has something dragged over it. That client is disconnected if
//! they do not fit into its connection, so the client that offers them could end others.
//! The requests of sources are therefore looked at here before smithay gets them, which is
//! all this module adds: what follows are `delegate_data_device!` and
//! `delegate_primary_selection!`, written out except for the sources.

use std::collections::HashMap;

use smithay::reexports::wayland_protocols::wp::primary_selection::zv1::server::{
    zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1,
    zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
    zwp_primary_selection_source_v1::{self, ZwpPrimarySelectionSourceV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::{
    wl_data_device::WlDataDevice,
    wl_data_device_manager::WlDataDeviceManager,
    wl_data_source::{self, WlDataSource},
};
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource,
};
use smithay::wayland::selection::data_device::{DataDeviceState, DataDeviceUserData, DataSourceUserData};
use smithay::wayland::selection::primary_selection::{
    PrimaryDeviceManagerGlobalData, PrimaryDeviceUserData, PrimarySelectionState, PrimarySourceUserData,
};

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
        <PrimarySelectionState as Dispatch<_, _, Self>>::destroyed(state, client, source, data);
    }
}

delegate_global_dispatch!(State: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_dispatch!(State: [WlDataDeviceManager: ()] => DataDeviceState);
delegate_dispatch!(State: [WlDataDevice: DataDeviceUserData] => DataDeviceState);

delegate_global_dispatch!(State: [
    ZwpPrimarySelectionDeviceManagerV1: PrimaryDeviceManagerGlobalData
] => PrimarySelectionState);
delegate_dispatch!(State: [ZwpPrimarySelectionDeviceManagerV1: ()] => PrimarySelectionState);
delegate_dispatch!(State: [ZwpPrimarySelectionDeviceV1: PrimaryDeviceUserData] => PrimarySelectionState);
