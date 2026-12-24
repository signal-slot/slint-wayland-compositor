//! How often clients can ask for the clipboard, the primary selection or a drag of another
//! client that is not reading.
//!
//! Every `receive` of an offer becomes a `send` for the client the data comes from, with a file
//! descriptor. wayland-backend disconnects a client when an event does not fit into its
//! connection anymore, or when the system refuses the file descriptor because the user has more
//! of them on their way than one process can open (often 1024). So a client could end the one it
//! pastes from by asking thousands of times while that is busy.
//!
//! The objects of offers are smithay's own, which it neither lets others dispatch nor asks
//! anybody about. [`CheckedOffer`] is therefore put around their data once they were made. What
//! is too much is not passed on: its file descriptor is closed, and who asked reads nothing, as
//! it does with a type that was not offered.
//!
//! That a client has read what it was sent is known from the answer to a ping of xdg_shell. There
//! is one on its way whenever there are requests that may not have been read.

use std::os::fd::OwnedFd;
use std::sync::Arc;

use smithay::reexports::wayland_protocols::wp::primary_selection::zv1::server::zwp_primary_selection_offer_v1::{
    self, ZwpPrimarySelectionOfferV1,
};
use smithay::reexports::wayland_server::backend::protocol::{Argument, Message};
use smithay::reexports::wayland_server::backend::{ClientId, Handle, ObjectData, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_data_offer::{self, WlDataOffer};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::shell::xdg::ShellClient;

use crate::selection::{MAX_BYTES, MAX_TYPES};
use crate::state::{ClientState, State};

/// How many requests a client is sent that it may not have read, and how many bytes they take.
/// It is what asking once for every type a source can have takes.
const MAX_REQUESTS: usize = MAX_TYPES;
const MAX_REQUEST_BYTES: usize = MAX_BYTES;

/// Requests for data that a client was sent.
#[derive(Default)]
struct Sent {
    requests: usize,
    bytes: usize,
}

impl Sent {
    fn add(&mut self, bytes: usize) {
        self.requests += 1;
        self.bytes += bytes;
    }
}

/// What the client data comes from may not have read yet.
#[derive(Default)]
pub struct Unread {
    all: Sent,
    /// Those of them that were sent after a ping that was not answered yet.
    since_ping: Option<Sent>,
    /// To ping the client with.
    shell: Option<ShellClient>,
}

impl Unread {
    /// Asks the client to tell when it has read what it was sent until now.
    fn ping(&mut self) {
        let sent = self.shell.as_ref().is_some_and(|shell| shell.send_ping(SERIAL_COUNTER.next_serial()).is_ok());
        self.since_ping = sent.then(Sent::default);
    }

    /// Whether the client can be sent another request, which it is counted for.
    fn accept(&mut self, bytes: usize) -> bool {
        if self.since_ping.is_none() {
            self.ping();
        }
        if self.all.requests == MAX_REQUESTS || self.all.bytes + bytes > MAX_REQUEST_BYTES {
            return false;
        }
        self.all.add(bytes);
        if let Some(sent) = &mut self.since_ping {
            sent.add(bytes);
        }
        true
    }

    /// The client has read everything up to the ping.
    fn answered(&mut self) {
        let Some(sent) = self.since_ping.take() else { return };
        self.all = sent;
        if self.all.requests > 0 {
            self.ping();
        }
    }
}

/// Notes how to reach a client that has made a toplevel, without which it can offer nothing.
pub fn note_shell(client: &Client, shell: ShellClient) {
    let Some(data) = client.get_data::<ClientState>() else { return };
    // What answers a ping is only told as the shell.
    let _ = shell.with_data(|data| data.insert_if_missing_threadsafe(|| client.id()));
    let mut unread = data.unread.lock().unwrap();
    if !unread.shell.as_ref().is_some_and(ShellClient::alive) {
        // A ping of the one before will not be answered anymore.
        unread.since_ping = None;
        unread.shell = Some(shell);
    }
}

/// A client has answered a ping.
pub fn answered(handle: &Handle, shell: &ShellClient) {
    let Ok(Some(client)) = shell.with_data(|data| data.get::<ClientId>().cloned()) else { return };
    let Ok(data) = handle.get_client_data(client) else { return };
    if let Some(data) = (*data).downcast_ref::<ClientState>() {
        data.unread.lock().unwrap().answered();
    }
}

/// The clients that what is offered comes from, and who was told about it.
#[derive(Default)]
pub struct Offers {
    /// The client that was last given the keyboard, which is the one that can set a selection.
    focused: Option<ClientId>,
    clipboard: Option<ClientId>,
    primary: Option<ClientId>,
    drag: Option<ClientId>,
    /// The surface the drag was over when its offers were last looked at.
    drag_over: Option<ObjectId>,
}

impl Offers {
    /// The client that has the keyboard has set or cleared a selection.
    pub fn selection_changed(&mut self, target: SelectionTarget, is_set: bool) {
        let source = self.focused.clone().filter(|_| is_set);
        match target {
            SelectionTarget::Clipboard => self.clipboard = source,
            SelectionTarget::Primary => self.primary = source,
        }
    }

    /// To be called when smithay has told the client that gets the keyboard about the selections.
    pub fn focus_changed(&mut self, handle: &Handle, client: Option<&Client>) {
        self.focused = client.map(|client| client.id());
        if let Some(client) = client {
            check_offers::<WlDataOffer>(handle, client, self.clipboard.as_ref());
            check_offers::<ZwpPrimarySelectionOfferV1>(handle, client, self.primary.as_ref());
        }
    }

    pub fn drag_started(&mut self, source: Option<Client>) {
        self.drag = source.map(|client| client.id());
        self.drag_over = None;
    }

    /// Whether what was dragged last is offered to other clients. If not, only the client that
    /// drags it is told.
    pub fn drag_has_source(&self) -> bool {
        self.drag.is_some()
    }

    /// To be called when smithay has told the client of a surface that a drag is over it. Offers
    /// are only made when that is another surface than before.
    pub fn drag_moved(&mut self, handle: &Handle, surface: Option<&WlSurface>) {
        let over = surface.map(Resource::id);
        if self.drag_over == over {
            return;
        }
        self.drag_over = over;
        if let Some(client) = surface.and_then(Resource::client) {
            check_offers::<WlDataOffer>(handle, &client, self.drag.as_ref());
        }
    }
}

/// Puts the limit in front of the offers a client was just told about. To be called before any
/// other request of it is handled.
///
/// smithay does not say which ones those are. Of the others, only those of the client's own
/// selection have no limit yet: they get one here, too, which does no harm.
fn check_offers<Offer: Resource>(handle: &Handle, client: &Client, source: Option<&ClientId>) {
    let Some(source) = source else { return };
    let mut offers = Vec::new();
    let _ = handle.with_all_objects_for(client.id(), |object| {
        if object.interface().name == Offer::interface().name {
            offers.push(object);
        }
    });
    for id in offers {
        let Ok(offer) = handle.get_object_data::<State>(id.clone()) else { continue };
        if !offer.is::<CheckedOffer>() {
            let _ = handle.set_object_data::<State>(id, Arc::new(CheckedOffer { offer, source: source.clone() }));
        }
    }
}

/// The data of an offer, with the limit in front of it.
struct CheckedOffer {
    offer: Arc<dyn ObjectData<State>>,
    source: ClientId,
}

impl CheckedOffer {
    /// Whether the request can be passed on.
    fn accepts(&self, handle: &Handle, request: &Message<ObjectId, OwnedFd>) -> bool {
        let receive = if request.sender_id.interface().name == WlDataOffer::interface().name {
            wl_data_offer::REQ_RECEIVE_OPCODE
        } else {
            zwp_primary_selection_offer_v1::REQ_RECEIVE_OPCODE
        };
        let (true, Some(Argument::Str(Some(mime_type)))) = (request.opcode == receive, request.args.first()) else {
            return true;
        };
        // The header of the event, the length of the string, and the string with its
        // terminator, filled up to a multiple of four.
        let bytes = 8 + 4 + mime_type.as_bytes_with_nul().len().next_multiple_of(4);
        // Without the client, smithay sends nothing.
        let Ok(data) = handle.get_client_data(self.source.clone()) else { return true };
        (*data).downcast_ref::<ClientState>().is_none_or(|data| data.unread.lock().unwrap().accept(bytes))
    }
}

impl ObjectData<State> for CheckedOffer {
    fn request(
        self: Arc<Self>,
        handle: &Handle,
        state: &mut State,
        client: ClientId,
        request: Message<ObjectId, OwnedFd>,
    ) -> Option<Arc<dyn ObjectData<State>>> {
        if !self.accepts(handle, &request) {
            return None;
        }
        self.offer.clone().request(handle, state, client, request)
    }

    fn destroyed(self: Arc<Self>, handle: &Handle, state: &mut State, client: ClientId, offer: ObjectId) {
        self.offer.clone().destroyed(handle, state, client, offer);
    }
}
