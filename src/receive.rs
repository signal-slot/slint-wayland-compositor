//! How often clients can ask for the clipboard, the primary selection or a drag of another
//! client that is not reading.
//!
//! Every `receive` of an offer becomes a `send` for the client the data comes from, with a file
//! descriptor. wayland-backend disconnects a client when an event does not fit into its
//! connection anymore, or when the system refuses the file descriptor because the user has more
//! of them on their way than one process can open (often 1024). So a client could end the one it
//! pastes from by asking thousands of times while that is busy.
//!
//! The offers of selections are made here, with [`CheckedOffer`] around their data. Those of drags
//! are smithay's own, which it neither lets others dispatch nor asks anybody about, so it is put
//! around their data once they were made. What is too much is not passed on: its file descriptor is
//! closed, and who asked reads nothing, as it does with a type that was not offered.
//!
//! That a client has read what it was sent is known from the answer to a ping of xdg_shell. There
//! is one on its way whenever there are requests that may not have been read.
//!
//! The clients are told the selections here as well, and not by smithay: whoever gets the keyboard,
//! whoever has it when a selection changes, and a device that is made meanwhile. smithay tells the
//! latter nothing, and what it offers the others would have to be searched for among all objects of
//! the client.
//!
//! One more thing about offers is done here because smithay does not: the source of a drag is told
//! which type the client below takes, also that it takes none once the drag has left it. These are events
//! another client causes, too, and count like requests. What is too much of what the source is to be
//! told about the type is kept back like an action: only the last, until the source has read, and at
//! the latest until the drop.
//!
//! So do the actions of a drag (`set_actions`), which smithay tells the source whenever the target
//! chooses another one. What is too much is kept back in [`DragActions`], and only the last one: it
//! is told when the source has read, and at the latest before the drop and before the target finishes.
//!
//! The file descriptor of a `receive` can be of any file, also of one that is slow to close, which
//! must not hold up the event loop. wayland-backend closes a copy of its own there once it was sent,
//! so such a file is not sent: the source gets a pipe, and a thread writes into the file what comes
//! out of it, see [`relay`].

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use smithay::reexports::wayland_protocols::wp::primary_selection::zv1::server::{
    zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
    zwp_primary_selection_offer_v1::{self, ZwpPrimarySelectionOfferV1},
    zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
};
use smithay::reexports::wayland_server::backend::protocol::{Argument, Message};
use smithay::reexports::wayland_server::backend::{ClientId, Handle, ObjectData, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_data_device::WlDataDevice;
use smithay::reexports::wayland_server::protocol::wl_data_device_manager::DndAction;
use smithay::reexports::wayland_server::protocol::wl_data_offer::{self, WlDataOffer};
use smithay::reexports::wayland_server::protocol::wl_data_source::{self, WlDataSource};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::selection::data_device::{with_source_metadata, DataDeviceHandler};
use smithay::wayland::selection::{SelectionSource, SelectionTarget};
use smithay::wayland::shell::xdg::ShellClient;

use crate::limits::SelectionDevices;
use crate::pool_files;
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

/// What a selection or a drag comes from.
struct Source {
    client: ClientId,
    /// The `wl_data_source`, or that of the primary selection.
    id: ObjectId,
    /// It was destroyed, by its client or with it. smithay does not look at that by itself.
    gone: bool,
    /// Tells the types of a selection. A drag has none here.
    types: Option<SelectionSource>,
}

impl Source {
    fn new(client: ClientId, id: ObjectId, types: Option<SelectionSource>) -> Self {
        Self { client, id, gone: false, types }
    }

    /// Makes an offer of this selection for the client of a device, and tells its types. `counts` says
    /// whether it is for something that client did, see [`SelectionDevices::check_offers`]. One that is
    /// not is not made if the client keeps too many of those.
    fn offer_to<Offer: Resource>(
        &self,
        display: &DisplayHandle,
        device: &impl Resource,
        counts: bool,
    ) -> Option<(Offer, Vec<String>)> {
        let types = self.types.clone().filter(|_| !self.gone)?;
        let mime_types = types.mime_types();
        let offer = Arc::new(SelectionOffer { source: self.id.clone(), types });
        let checked = Arc::new(CheckedOffer { offer, source: self.client.clone(), drag: None, counts });
        let client = device.client()?.id();
        let handle = display.backend_handle();
        if !counts && !with_devices(&handle, client.clone(), |devices| devices.can_be_given_offer())? {
            return None;
        }
        let id = handle.create_object::<State>(client.clone(), Offer::interface(), device.version(), checked).ok()?;
        with_devices(&handle, client, |devices| devices.add_offer(counts));
        Some((Offer::from_id(display, id).ok()?, mime_types))
    }
}

/// The clients that what is offered comes from, and who was told about it.
#[derive(Default)]
pub struct Offers {
    /// The client that was last given the keyboard, which is the one that can set a selection.
    focused: Option<ClientId>,
    /// That client is still to be told the primary selection, once it has the keyboard.
    primary_untold: bool,
    /// The source a client asks to make a selection, while smithay decides about that.
    asked_for: Option<ObjectId>,
    clipboard: Option<Source>,
    primary: Option<Source>,
    drag: Option<Source>,
    dragged: Option<WlDataSource>,
    /// What the source of the drag was last told that the client it is over takes, if anything.
    drag_target: Option<Option<String>>,
    /// The source was last told of a type, by whichever client.
    drag_taken: bool,
    /// What the source is to be told next about the type, once it has read enough for that.
    drag_held: Option<Option<String>>,
    /// That client has said that it takes none of the types. smithay counts what was not answered
    /// yet as accepted.
    drag_refused: bool,
    /// The surface the drag was over when its offers were last looked at.
    drag_over: Option<ObjectId>,
    /// What the client of that surface was offered for the drag.
    drag_offers: Vec<ObjectId>,
    /// The action that client chose.
    drag_actions: Option<Arc<DragActions>>,
}

impl Offers {
    /// To be called before smithay handles a request to set a selection, as it does not tell which
    /// source that is.
    pub fn selection_asked_for(&mut self, source: Option<ObjectId>) {
        self.asked_for = source;
    }

    /// The client that has the keyboard has set or cleared a selection.
    pub fn selection_changed(&mut self, target: SelectionTarget, types: Option<SelectionSource>) {
        let source = self.focused.clone().zip(self.asked_for.take()).map(|(client, id)| Source::new(client, id, types));
        match target {
            SelectionTarget::Clipboard => self.clipboard = source,
            SelectionTarget::Primary => self.primary = source,
        }
    }

    /// Takes note of a source that was destroyed, if it is that of a selection or of the drag.
    pub fn source_destroyed(&mut self, id: &ObjectId) {
        for source in [&mut self.clipboard, &mut self.primary, &mut self.drag].into_iter().flatten() {
            source.gone |= source.id == *id;
        }
    }

    /// Whether the source of this selection was destroyed. The selection is forgotten if so.
    pub fn take_lost_selection(&mut self, target: SelectionTarget) -> bool {
        let selection = match target {
            SelectionTarget::Clipboard => &mut self.clipboard,
            SelectionTarget::Primary => &mut self.primary,
        };
        selection.take_if(|source| source.gone).is_some()
    }

    /// Whether the source of the drag was destroyed before it was dropped.
    pub fn has_lost_drag(&self) -> bool {
        self.drag.as_ref().is_some_and(|source| source.gone)
    }

    /// The offers of the drag that the client it is over has.
    pub fn take_drag_offers(&mut self) -> Vec<ObjectId> {
        std::mem::take(&mut self.drag_offers)
    }

    /// Whether this client was the last one to be told about the selections, with nobody after it.
    pub fn is_focused(&self, client: Option<&Client>) -> bool {
        client.is_some_and(|client| self.focused.as_ref() == Some(&client.id()))
    }

    /// Tells the client that gets the keyboard about the clipboard. To be called before it gets it.
    /// [`Offers::keyboard_entered`] is to follow, for the primary selection.
    ///
    /// smithay is never told which client that is (`set_data_device_focus()`, `set_primary_focus()`),
    /// and so tells nobody about a selection: the offers it makes would have to be searched for among
    /// all objects of the client, see [`check_offers`].
    pub fn focus_changed(&mut self, display: &DisplayHandle, client: Option<&Client>) {
        self.focused = client.map(|client| client.id());
        self.primary_untold = client.is_some();
        // Not counted, and neither is the primary selection below: a client cannot help being given
        // the keyboard, and must not be ended for how often it was.
        self.tell_focused(display, SelectionTarget::Clipboard, false);
    }

    /// Tells the client that was given to [`Offers::focus_changed`] about the primary selection, if
    /// that was not done since. To be called once it was sent `wl_keyboard.enter`: GTK 3 drops a
    /// primary selection it is told while it does not have the keyboard.
    pub fn keyboard_entered(&mut self, display: &DisplayHandle) {
        if std::mem::take(&mut self.primary_untold) {
            self.tell_focused(display, SelectionTarget::Primary, false);
        }
    }

    /// Tells all devices of the client that has the keyboard what a selection is now. To be called
    /// after every change of one, as nobody else does. `counts` is that of [`Source::offer_to`], here
    /// and below: false only where the client is told because it gets the keyboard.
    pub fn tell_focused(&self, display: &DisplayHandle, target: SelectionTarget, counts: bool) {
        let Some(client) = self.focused.clone() else { return };
        let ids = with_devices(&display.backend_handle(), client, |devices| -> Vec<ObjectId> {
            match target {
                SelectionTarget::Clipboard => devices.data_device_ids().cloned().collect(),
                SelectionTarget::Primary => devices.primary_device_ids().cloned().collect(),
            }
        });
        for id in ids.unwrap_or_default() {
            match target {
                SelectionTarget::Clipboard => {
                    if let Ok(device) = WlDataDevice::from_id(display, id) {
                        self.tell_data_device(display, &device, counts);
                    }
                }
                SelectionTarget::Primary => {
                    if let Ok(device) = ZwpPrimarySelectionDeviceV1::from_id(display, id) {
                        self.tell_primary_device(display, &device, counts);
                    }
                }
            }
        }
    }

    /// Tells a device what the clipboard is. To be called for one that was made while its client has
    /// the keyboard: the others know it already, and to tell all of them again is, for a client that
    /// makes many, more than its connection holds.
    pub fn tell_data_device(&self, display: &DisplayHandle, device: &WlDataDevice, counts: bool) {
        let offer = self.clipboard.as_ref().and_then(|source| source.offer_to::<WlDataOffer>(display, device, counts));
        let Some((offer, mime_types)) = offer else { return device.selection(None) };
        device.data_offer(&offer);
        mime_types.into_iter().for_each(|mime_type| offer.offer(mime_type));
        device.selection(Some(&offer));
    }

    /// The same for the primary selection.
    pub fn tell_primary_device(&self, display: &DisplayHandle, device: &ZwpPrimarySelectionDeviceV1, counts: bool) {
        let offer = self.primary.as_ref().and_then(|source| source.offer_to(display, device, counts));
        let Some((offer, mime_types)): Option<(ZwpPrimarySelectionOfferV1, _)> = offer else {
            return device.selection(None);
        };
        device.data_offer(&offer);
        mime_types.into_iter().for_each(|mime_type| offer.offer(mime_type));
        device.selection(Some(&offer));
    }

    /// Tells the source of the drag which of its types the client it is over takes, if any, when that
    /// client says so about one of its offers. smithay keeps that to itself.
    ///
    /// Offers of a drag that has left, was dropped or lost its source are not in `drag_offers`. Only
    /// what is new is told.
    fn accepted(&mut self, handle: &Handle, offer: &ObjectId, mime_type: Option<String>) {
        let Some(source) = self.dragged.as_ref().filter(|source| source.is_alive()) else { return };
        if !self.drag_offers.contains(offer) {
            return;
        }
        let has = |mime_type: &String| {
            with_source_metadata(source, |source| source.mime_types.contains(mime_type)).unwrap_or(false)
        };
        let mime_type = mime_type.filter(has);
        // Whether the source can be told or not.
        self.drag_refused = mime_type.is_none();
        if self.drag_target.as_ref() == Some(&mime_type) {
            // What was to be told in place of it is out of date.
            self.drag_held = None;
            return;
        }
        self.tell_target(handle, mime_type);
    }

    /// Tells the source of the drag which type is taken now, or holds that back if it is too far
    /// behind in reading.
    fn tell_target(&mut self, handle: &Handle, mime_type: Option<String>) {
        let Some(client) = self.dragged.as_ref().and_then(Resource::client) else { return };
        let bytes = mime_type.as_ref().map_or(0, |mime_type| mime_type.len() + 1);
        if can_be_sent(handle, client.id(), bytes) {
            self.send_target(mime_type);
        } else {
            self.drag_held = Some(mime_type);
        }
    }

    fn send_target(&mut self, mime_type: Option<String>) {
        self.drag_held = None;
        let Some(source) = self.dragged.as_ref().filter(|source| source.is_alive()) else { return };
        source.target(mime_type.clone());
        self.drag_taken = mime_type.is_some();
        self.drag_target = Some(mime_type);
    }

    pub fn drag_started(&mut self, source: Option<&WlDataSource>) {
        self.drag = source.and_then(|source| Some(Source::new(source.client()?.id(), source.id(), None)));
        self.dragged = source.cloned();
        self.drag_target = None;
        self.drag_taken = false;
        self.drag_held = None;
        self.drag_refused = false;
        self.drag_over = None;
        self.drag_offers.clear();
        self.drag_actions = None;
    }

    /// The target got the drop, and is to say when it has finished. To be called before
    /// [`Offers::drag_ended`].
    pub fn drag_dropped(&self) {
        if let Some(actions) = &self.drag_actions {
            actions.chosen.lock().unwrap().dropped = true;
        }
    }

    /// It was dropped, or is over without that. What becomes of the source is up to its client then.
    pub fn drag_ended(&mut self) {
        self.drag = None;
        self.dragged = None;
        self.drag_held = None;
        self.drag_offers.clear();
        // The offers still have it, as the target can choose until it finishes.
        self.drag_actions = None;
    }

    /// Whether what was dragged last is offered to other clients. If not, only the client that
    /// drags it is told.
    pub fn drag_has_source(&self) -> bool {
        self.drag.is_some()
    }

    /// What would be done with what is dragged if it was dropped now, which is nothing if the drop
    /// was not taken. `None` without a drag, or for one that has no source.
    ///
    /// This is what smithay goes by at the drop: the target must have chosen an action, and not have
    /// refused the types. That holds for clients of old versions as well: those that know no actions
    /// are told nothing of a drag (`crate::drag_targets`), and with a source that names none there
    /// is none to choose.
    pub fn drop_action(&self) -> Option<DndAction> {
        self.drag.as_ref()?;
        let chosen = self.drag_actions.as_ref().filter(|_| !self.drag_refused).map(|actions| actions.action());
        Some(chosen.unwrap_or(DndAction::empty()))
    }

    /// To be called when smithay has told the client of a surface that a drag is over it. Offers
    /// are only made when that is another surface than before.
    pub fn drag_moved(&mut self, handle: &Handle, surface: Option<&WlSurface>) {
        let over = surface.map(Resource::id);
        if self.drag_over == over {
            return;
        }
        self.drag_over = over;
        // smithay tells the source nothing when the drag goes elsewhere. To be done before the
        // next client can answer.
        self.drag_held = None;
        if self.drag_taken {
            self.tell_target(handle, None);
        }
        self.drag_target = None;
        self.drag_refused = false;
        self.drag_offers.clear();
        if let Some(actions) = self.drag_actions.take() {
            actions.leave();
        }
        if let Some(client) = surface.and_then(Resource::client) {
            let source = self.drag.as_ref().map(|source| &source.client);
            self.drag_actions = self.dragged.clone().map(|source| Arc::new(DragActions::new(source)));
            self.drag_offers = check_offers::<WlDataOffer>(handle, &client, source, self.drag_actions.as_ref());
        }
    }
}

/// Does something with what is known of the devices and offers of a client, if it is still there.
pub fn with_devices<T>(handle: &Handle, client: ClientId, f: impl FnOnce(&mut SelectionDevices) -> T) -> Option<T> {
    let data = handle.get_client_data(client).ok()?;
    let mut devices = (*data).downcast_ref::<ClientState>()?.selection_devices.lock().unwrap();
    Some(f(&mut devices))
}

/// Puts the limit in front of the offers of a drag a client was just told about, and counts them. To
/// be called before any other request of it is handled.
///
/// smithay does not say which ones those are, but all others have a limit already. Returns those that
/// got one.
fn check_offers<Offer: Resource>(
    handle: &Handle,
    client: &Client,
    source: Option<&ClientId>,
    drag: Option<&Arc<DragActions>>,
) -> Vec<ObjectId> {
    let Some(source) = source else { return Vec::new() };
    let mut offers = Vec::new();
    let _ = handle.with_all_objects_for(client.id(), |object| {
        if object.interface().name == Offer::interface().name {
            offers.push(object);
        }
    });
    offers.retain(|id| {
        let Ok(offer) = handle.get_object_data::<State>(id.clone()) else { return false };
        if offer.is::<CheckedOffer>() {
            return false;
        }
        let checked = Arc::new(CheckedOffer { offer, source: source.clone(), drag: drag.cloned(), counts: true });
        handle.set_object_data::<State>(id.clone(), checked).is_ok()
    });
    with_devices(handle, client.id(), |devices| offers.iter().for_each(|_| devices.add_offer(true)));
    offers
}

/// Has smithay take the offers of a drag for not accepted, as if their client had said so. The end
/// of the drag is no drop then.
///
/// Moving the drag away from its target first has the same effect, as long as smithay looks for the
/// target then and does not end the drag instead, which it did before there was `crate::drag_press`.
pub fn refuse_drag(handle: &Handle, state: &mut State, offers: Vec<ObjectId>) {
    for id in offers {
        // The client may be gone, or done with it.
        let (Ok(offer), Ok(client)) = (handle.get_object_data::<State>(id.clone()), handle.get_client(id.clone()))
        else {
            continue;
        };
        // The serial, which smithay does not look at, and no MIME type.
        let args = [Argument::Uint(0), Argument::Str(None)].into_iter().collect();
        let accept_nothing = Message { sender_id: id, opcode: wl_data_offer::REQ_ACCEPT_OPCODE, args };
        offer.request(handle, state, client, accept_nothing);
    }
}

/// Whether a client can be sent another event because of what a different one asked for, for which it
/// is counted. The length is that of the string in it, with its terminator.
fn can_be_sent(handle: &Handle, client: ClientId, length: usize) -> bool {
    // The header of the event, the length of the string, and the string, filled up to a
    // multiple of four.
    let bytes = 8 + 4 + length.next_multiple_of(4);
    // Without the client, nothing is sent.
    let Ok(data) = handle.get_client_data(client) else { return true };
    (*data).downcast_ref::<ClientState>().is_none_or(|data| data.unread.lock().unwrap().accept(bytes))
}

/// Whether closing a file waits for nobody, without asking the file itself. That is so for pipes,
/// which nearly all programs use here, and which have to be closed soon: the reader waits for that.
/// It is not for a filesystem in user space, nor for a socket with `SO_LINGER`.
fn closes_at_once(file: BorrowedFd) -> bool {
    // SAFETY: a plain system call on a descriptor that is open.
    let is_pipe = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPIPE_SZ) } >= 0;
    is_pipe || pool_files::is_safe(file)
}

/// How many files can be written to by [`relay`] at the same time. Each takes a thread and two
/// descriptors for as long as the source or the file likes.
const MAX_RELAYS: usize = 16;

/// How long to wait before writing again to a file that took nothing although it had room.
const WRITE_PAUSE: Duration = Duration::from_millis(10);

static RELAYS: AtomicUsize = AtomicUsize::new(0);

/// Returns a pipe for the source to write to in place of a file that may be slow to close. If there
/// cannot be another, the file is closed, and who asked reads nothing.
fn relay(file: OwnedFd) -> Option<OwnedFd> {
    let count = |relays| (relays < MAX_RELAYS).then_some(relays + 1);
    if RELAYS.try_update(Ordering::Relaxed, Ordering::Relaxed, count).is_err() {
        pool_files::close(file);
        return None;
    }
    // The thread gets the file once it runs: one that cannot be started would close it here.
    let (give, take) = channel::<OwnedFd>();
    let started = std::io::pipe().and_then(|(mut reader, writer)| {
        std::thread::Builder::new().name("writing a selection".into()).spawn(move || {
            if let Ok(file) = take.recv() {
                let mut file = File::from(file);
                // If the file takes no more, the source is told by the end of the pipe.
                let _ = write_all_of(&mut reader, &mut file);
                drop(reader);
                drop(file);
            }
            RELAYS.fetch_sub(1, Ordering::Relaxed);
        })?;
        Ok(writer)
    });
    match started {
        Ok(writer) => {
            // The thread waits for it.
            let _ = give.send(file);
            Some(writer.into())
        }
        Err(_) => {
            RELAYS.fetch_sub(1, Ordering::Relaxed);
            pool_files::close(file);
            None
        }
    }
}

/// Writes all there is to read into a file, and waits whenever it takes no more for now, as the source
/// would. The file may be non-blocking, which has to stay: that is shared with the client it is from.
fn write_all_of(reader: &mut impl Read, file: &mut File) -> std::io::Result<()> {
    let mut buffer = vec![0; 1 << 16];
    loop {
        let mut rest = match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(length) => &buffer[..length],
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let mut has_waited = false;
        while !rest.is_empty() {
            match file.write(rest) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(length) => {
                    rest = &rest[length..];
                    has_waited = false;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => (),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    // A filesystem in user space can say that there is room and still take nothing.
                    if has_waited {
                        std::thread::sleep(WRITE_PAUSE);
                    }
                    wait_for_room(file.as_fd())?;
                    has_waited = true;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// Waits until a file can be written to, or until writing would fail.
fn wait_for_room(file: BorrowedFd) -> std::io::Result<()> {
    let mut poll = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
    // SAFETY: one entry is passed, which lives for the call, and its descriptor is open.
    if unsafe { libc::poll(&mut poll, 1, -1) } >= 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == ErrorKind::Interrupted {
        Ok(())
    } else {
        Err(error)
    }
}

/// Replaces the file of a request if it may be slow to close, or returns `None` if that cannot be.
fn with_quick_file(request: Message<ObjectId, OwnedFd>) -> Option<Message<ObjectId, OwnedFd>> {
    let Message { sender_id, opcode, args } = request;
    let replace = |argument: Argument<ObjectId, OwnedFd>| match argument {
        Argument::Fd(file) if !closes_at_once(file.as_fd()) => relay(file).map(Argument::Fd),
        other => Some(other),
    };
    Some(Message { sender_id, opcode, args: args.into_iter().map(replace).collect::<Option<_>>()? })
}

/// Closes the file of a request that is not passed on.
fn close_file(request: Message<ObjectId, OwnedFd>) {
    for argument in request.args {
        match argument {
            Argument::Fd(file) if !closes_at_once(file.as_fd()) => pool_files::close(file),
            _ => (),
        }
    }
}

/// The action the target of a drag chose, which all of its offers for one stay of the drag share.
struct DragActions {
    source: WlDataSource,
    chosen: Mutex<Chosen>,
}

struct Chosen {
    /// What smithay knows, and has told the source and the target.
    told: DndAction,
    /// What the source is too far behind in reading to be told.
    held: Option<HeldAction>,
    /// The drag has left the client without a drop: what it says does not matter anymore.
    left: bool,
    /// The target got the drop, and the source waits to hear what became of it.
    dropped: bool,
    /// The target takes one of the types, as far as smithay knows: it counts what was not answered yet
    /// as accepted.
    accepted: bool,
    /// The source was told that the target has finished, and is to hear nothing after that.
    finished: bool,
}

/// A request that smithay has not seen yet, and what is needed to pass it on.
struct HeldAction {
    action: DndAction,
    offer: Arc<dyn ObjectData<State>>,
    client: ClientId,
    request: Message<ObjectId, OwnedFd>,
}

impl DragActions {
    fn new(source: WlDataSource) -> Self {
        let chosen = Chosen {
            told: DndAction::empty(),
            held: None,
            left: false,
            dropped: false,
            accepted: true,
            finished: false,
        };
        Self { source, chosen: Mutex::new(chosen) }
    }

    /// What the target chose last, also if the source is not told yet.
    fn action(&self) -> DndAction {
        let chosen = self.chosen.lock().unwrap();
        chosen.held.as_ref().map_or(chosen.told, |held| held.action)
    }

    /// Whether the source can be told another action, for which it is counted.
    fn can_be_told(&self, handle: &Handle) -> bool {
        // An action takes as much as a string without anything in it.
        self.source.client().is_none_or(|client| can_be_sent(handle, client.id(), 0))
    }

    /// Returns a `set_actions` if it is to be passed on, and otherwise holds it back if it changes
    /// anything.
    ///
    /// What is chosen is worked out like smithay does. Nothing is passed on uncounted that could have
    /// it tell the source.
    fn choose(
        &self,
        handle: &Handle,
        state: &mut State,
        offer: &Arc<dyn ObjectData<State>>,
        client: &ClientId,
        request: Message<ObjectId, OwnedFd>,
    ) -> Option<Message<ObjectId, OwnedFd>> {
        let [Argument::Uint(actions), Argument::Uint(preferred)] = request.args[..] else { return Some(request) };
        let [actions, preferred] =
            [actions, preferred].map(|bits| DndAction::from_bits(bits).unwrap_or(DndAction::empty()));
        if preferred.bits().count_ones() > 1 {
            // An error of the client, which smithay tells it.
            return Some(request);
        }
        let allowed = with_source_metadata(&self.source, |source| source.dnd_action).unwrap_or(DndAction::empty());
        let action = state.action_choice(allowed & actions, preferred);
        let mut chosen = self.chosen.lock().unwrap();
        // smithay would tell the source of an action even after the target has finished.
        if chosen.left || chosen.finished {
            return None;
        }
        chosen.held = None;
        if action == chosen.told {
            return None;
        }
        if self.can_be_told(handle) {
            chosen.told = action;
            return Some(request);
        }
        chosen.held = Some(HeldAction { action, offer: offer.clone(), client: client.clone(), request });
        None
    }

    /// Passes on what is held back.
    fn tell_held(&self, handle: &Handle, state: &mut State) {
        let held = {
            let mut chosen = self.chosen.lock().unwrap();
            let Some(held) = chosen.held.take() else { return };
            chosen.told = held.action;
            held
        };
        held.offer.request(handle, state, held.client, held.request);
    }

    /// Takes note of the type the target takes, before smithay hears of it.
    fn accept(&self, mime_type: Option<&String>) {
        let has = |mime_type| with_source_metadata(&self.source, |source| source.mime_types.contains(mime_type));
        self.chosen.lock().unwrap().accepted = mime_type.is_some_and(|mime_type| has(mime_type).unwrap_or(false));
    }

    /// To be called before smithay hears that the target has finished. The source has to know the
    /// action by then, whether it reads or not. It is only once that this goes beyond the limit.
    ///
    /// Without a drop, a type or an action, finishing is an error that ends the target. smithay tells
    /// the source nothing then, so it still waits, for [`DragActions::offer_gone`].
    fn finish(&self, handle: &Handle, state: &mut State) {
        if self.chosen.lock().unwrap().finished {
            return;
        }
        self.tell_held(handle, state);
        let mut chosen = self.chosen.lock().unwrap();
        chosen.finished = chosen.dropped && chosen.accepted && !chosen.told.is_empty();
    }

    fn leave(&self) {
        let mut chosen = self.chosen.lock().unwrap();
        chosen.left = true;
        chosen.held = None;
    }

    /// To be called when an offer of this client was destroyed. smithay tells the source that nothing
    /// comes of the drop if the client asks for that, but not if it disconnects or is ended for an error.
    fn offer_gone(&self, client: &ClientId) {
        let mut chosen = self.chosen.lock().unwrap();
        let is_waiting = std::mem::take(&mut chosen.dropped) && !chosen.finished;
        // Not if the source goes with it, nor one that does not know of these events.
        let to_be_told = self.source.client().is_some_and(|source| source.id() != *client)
            && self.source.version() >= wl_data_source::EVT_DND_DROP_PERFORMED_SINCE;
        if is_waiting && to_be_told {
            self.source.cancelled();
        }
    }
}

/// Tells the source of the drag the type and the action that were held back, as far as it has read
/// enough for that. To be called when a client has answered a ping.
pub fn tell_held_action(handle: &Handle, state: &mut State) {
    if let Some(mime_type) = state.offers.drag_held.take() {
        state.offers.tell_target(handle, mime_type);
    }
    let Some(actions) = state.offers.drag_actions.clone() else { return };
    let is_held = actions.chosen.lock().unwrap().held.is_some();
    if is_held && actions.can_be_told(handle) {
        actions.tell_held(handle, state);
    }
}

/// The same whether it has read or not. To be called when the drag is about to be dropped, for which
/// smithay has to know the action as well, and after which the source is told of no type anymore.
pub fn tell_last_action(handle: &Handle, state: &mut State) {
    if let Some(mime_type) = state.offers.drag_held.take() {
        state.offers.send_target(mime_type);
    }
    if let Some(actions) = state.offers.drag_actions.clone() {
        actions.tell_held(handle, state);
    }
}

/// The data of an offer made by [`Source::offer_to`], which does what that of smithay does.
struct SelectionOffer {
    /// The `wl_data_source`, or that of the primary selection.
    source: ObjectId,
    types: SelectionSource,
}

impl ObjectData<State> for SelectionOffer {
    fn request(
        self: Arc<Self>,
        handle: &Handle,
        _: &mut State,
        _: ClientId,
        request: Message<ObjectId, OwnedFd>,
    ) -> Option<Arc<dyn ObjectData<State>>> {
        let display = DisplayHandle::from(handle.clone());
        let has = |mime_type: &String| self.types.mime_types().contains(mime_type);
        // Nothing is sent to a source that is gone. The other requests need no answer.
        if request.sender_id.interface().name == WlDataOffer::interface().name {
            if let Ok((_, wl_data_offer::Request::Receive { mime_type, fd })) =
                WlDataOffer::parse_request(&display, request)
            {
                if let (true, Ok(source)) = (has(&mime_type), WlDataSource::from_id(&display, self.source.clone())) {
                    source.send(mime_type, fd.as_fd());
                }
            }
        } else if let Ok((_, zwp_primary_selection_offer_v1::Request::Receive { mime_type, fd })) =
            ZwpPrimarySelectionOfferV1::parse_request(&display, request)
        {
            let source = ZwpPrimarySelectionSourceV1::from_id(&display, self.source.clone());
            if let (true, Ok(source)) = (has(&mime_type), source) {
                source.send(mime_type, fd.as_fd());
            }
        }
        None
    }

    fn destroyed(self: Arc<Self>, _: &Handle, _: &mut State, _: ClientId, _: ObjectId) {}
}

/// The data of an offer, with the limit in front of it.
struct CheckedOffer {
    offer: Arc<dyn ObjectData<State>>,
    source: ClientId,
    /// If it was made for a drag.
    drag: Option<Arc<DragActions>>,
    /// It is one of those `SelectionDevices::check_offers()` counts, and not one the client was given
    /// with the keyboard.
    counts: bool,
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
        can_be_sent(handle, self.source.clone(), mime_type.as_bytes_with_nul().len())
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
            close_file(request);
            return None;
        }
        let request = with_quick_file(request)?;
        let request = match (&self.drag, request.opcode) {
            (Some(drag), wl_data_offer::REQ_SET_ACTIONS_OPCODE) => {
                drag.choose(handle, state, &self.offer, &client, request)?
            }
            (Some(drag), wl_data_offer::REQ_FINISH_OPCODE) => {
                drag.finish(handle, state);
                request
            }
            (Some(drag), wl_data_offer::REQ_DESTROY_OPCODE) => {
                // smithay tells the source.
                drag.chosen.lock().unwrap().dropped = false;
                request
            }
            _ => request,
        };
        let is_answer = request.sender_id.interface().name == WlDataOffer::interface().name
            && request.opcode == wl_data_offer::REQ_ACCEPT_OPCODE;
        if let (true, Some(Argument::Str(mime_type))) = (is_answer, request.args.get(1)) {
            // Like smithay reads it.
            let mime_type = mime_type.as_ref().map(|mime_type| mime_type.to_string_lossy().into_owned());
            if let Some(drag) = &self.drag {
                drag.accept(mime_type.as_ref());
            }
            state.offers.accepted(handle, &request.sender_id, mime_type);
        }
        self.offer.clone().request(handle, state, client, request)
    }

    fn destroyed(self: Arc<Self>, handle: &Handle, state: &mut State, client: ClientId, offer: ObjectId) {
        self.offer.clone().destroyed(handle, state, client.clone(), offer);
        with_devices(handle, client.clone(), |devices| devices.remove_offer(self.counts));
        if let Some(drag) = &self.drag {
            drag.offer_gone(&client);
        }
    }
}
