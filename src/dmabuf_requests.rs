//! Requests of linux-dmabuf that are checked before smithay sees them.
//!
//! smithay 0.7.0 posts an error for a size that is not positive, but goes on with it, and debug
//! builds panic over what it does then. It asks the file behind a descriptor for its size, which
//! takes as long as the client likes if that is on a filesystem of its own. So does closing it,
//! which is therefore left to `crate::pool_files` for a descriptor that is no dmabuf or comes for
//! parameters that were used. Planes that are dmabufs close at once, and are simply dropped where
//! no buffer is made of them. smithay keeps the descriptors of planes without a limit, and a
//! reference to every feedback object that was not destroyed by a request, also after its client is
//! gone.
//!
//! It also numbers the planes of a buffer in the order they were added in, whatever numbers the
//! client gave them, which can be any order. [`HeldPlanes`] therefore keeps them until a buffer is
//! asked for, and smithay gets them in the order of their numbers then.
//!
//! The interfaces that is about are dispatched by hand below. The rest of the file is what
//! `delegate_dmabuf!` stands for, without these interfaces.

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};

use smithay::backend::allocator::dmabuf::{self, Dmabuf, WeakDmabuf};
use smithay::backend::allocator::Fourcc;
use smithay::reexports::wayland_protocols::wp::linux_dmabuf::zv1::server::{
    zwp_linux_buffer_params_v1::{self, Error, Flags, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource, WEnum,
};
use smithay::wayland::dmabuf::{DmabufData, DmabufFeedbackData, DmabufGlobalData, DmabufParamsData, DmabufState};

use crate::limits::{count_sent_descriptor, end_client, identify};
use crate::state::{ClientState, State};
use crate::{nv12, pool_files};

/// How many planes the dmabufs of a client can have together, those included that are not a
/// buffer yet. Each takes a file descriptor, of which a process often can have no more than
/// 1024. A window takes three or four buffers, most of them with one plane.
const MAX_PLANES: usize = 256;

/// What a client did with an object for the parameters of a buffer.
#[derive(Default)]
struct Params {
    /// The numbers of the planes that no buffer was made of yet, see [`HeldPlanes`].
    planes: Vec<u32>,
    /// One of the planes is no dmabuf, and was not passed on.
    unusable: bool,
    /// A buffer was asked for, which is possible only once.
    used: bool,
}

/// Why no buffer can be made.
#[derive(Debug, PartialEq)]
enum Refusal {
    /// The client did something wrong and is disconnected.
    Error(Error, &'static str),
    /// A plane cannot be used, for which there is an event if the client can wait for it.
    Failed,
}

impl Params {
    /// What is wrong with a request to make a buffer of these planes.
    fn check(&self, width: i32, height: i32) -> Result<(), Refusal> {
        // smithay takes no index twice, so none is missing if all are below their number.
        let is_complete = self.planes.iter().all(|plane| (*plane as usize) < self.planes.len());
        if self.used {
            Err(Refusal::Error(Error::AlreadyUsed, "the parameters were used for a buffer before"))
        } else if width < 1 || height < 1 {
            Err(Refusal::Error(Error::InvalidDimensions, "the size of the buffer is not positive"))
        } else if self.unusable {
            Err(Refusal::Failed)
        } else if self.planes.is_empty() || !is_complete {
            Err(Refusal::Error(Error::Incomplete, "a plane is missing"))
        } else {
            Ok(())
        }
    }
}

/// The planes of the dmabufs of one client.
#[derive(Default)]
pub struct DmabufPlanes {
    params: HashMap<ObjectId, Params>,
    /// How many planes there are in `params`.
    waiting: usize,
    /// Buffers and how many planes they have. smithay has a buffer for as long as a surface
    /// shows it, also when the client has destroyed it.
    buffers: Vec<(WeakDmabuf, usize)>,
}

impl DmabufPlanes {
    /// Counts another plane, which is about to be held.
    fn add(&mut self, params: ObjectId, plane: u32) -> Result<(), &'static str> {
        self.params.entry(params).or_default().planes.push(plane);
        self.waiting += 1;
        self.buffers.retain(|(buffer, _)| !buffer.is_gone());
        if self.waiting + self.buffers.iter().map(|(_, planes)| planes).sum::<usize>() > MAX_PLANES {
            return Err("too many planes of dmabufs");
        }
        Ok(())
    }

    /// Checks a request for a buffer. If there is nothing wrong with it, the planes have to be
    /// taken out of [`HeldPlanes`] next: smithay lets go of them, or makes a buffer of them, see
    /// [`Self::add_buffer`]. If it is refused, they are held until the parameters are destroyed.
    fn create(&mut self, params: ObjectId, width: i32, height: i32) -> Result<(), Refusal> {
        let params = self.params.entry(params).or_default();
        let checked = params.check(width, height);
        params.used = true;
        if checked.is_ok() {
            self.waiting -= std::mem::take(&mut params.planes).len();
        }
        checked
    }

    /// Counts a buffer that was made, whose planes were counted with its parameters before.
    pub fn add_buffer(&mut self, buffer: &Dmabuf) {
        self.buffers.push((buffer.weak(), buffer.num_planes()));
    }

    fn params_destroyed(&mut self, params: &ObjectId) {
        self.waiting -= self.params.remove(params).map_or(0, |params| params.planes.len());
    }
}

/// A plane as the client described it.
struct Plane {
    fd: OwnedFd,
    number: u32,
    offset: u32,
    stride: u32,
    modifier: u64,
}

thread_local! {
    static HELD: RefCell<HeldPlanes> = RefCell::default();
}

/// The planes clients added to their parameters, until they ask for a buffer.
///
/// They go by where smithay's data of the parameters is, which tells the objects of all compositors
/// of the thread apart, and is the one thing that is still known in `destroyed()` when the client is
/// gone. [`ClientState`] is no place for them: it is out of reach then, and smithay can hold on to it,
/// and with it to the file descriptors.
#[derive(Default)]
struct HeldPlanes(HashMap<*const DmabufParamsData, Vec<Plane>>);

impl HeldPlanes {
    /// Holds another plane, or tells what smithay would find wrong with it at once.
    fn add(&mut self, params: &DmabufParamsData, version: u32, plane: Plane) -> Result<(), (Error, String)> {
        let number = plane.number;
        if number as usize >= dmabuf::MAX_PLANES {
            return Err((Error::PlaneIdx, format!("the plane number {number} is too high")));
        }
        let planes = self.0.entry(params).or_default();
        if planes.iter().any(|other| other.number == number) {
            return Err((Error::PlaneSet, format!("the plane {number} was added before")));
        }
        // Before version 5 of the protocol this was no error.
        if version >= 5 && planes.iter().any(|other| other.modifier != plane.modifier) {
            return Err((Error::InvalidFormat, "the planes have different modifiers".into()));
        }
        planes.push(plane);
        Ok(())
    }

    /// The planes in the order of their numbers, which are not held any longer.
    fn take(&mut self, params: &DmabufParamsData) -> Vec<Plane> {
        let mut planes = self.0.remove(&std::ptr::from_ref(params)).unwrap_or_default();
        planes.sort_by_key(|plane| plane.number);
        planes
    }
}

/// Whether a file descriptor is a dmabuf, without asking the file itself for anything. True if
/// that cannot be told, as without `/proc`.
fn is_dmabuf(fd: &OwnedFd) -> bool {
    #[cfg(test)]
    if tests::ANY_FILE_IS_A_DMABUF.get() {
        return true;
    }
    match std::fs::read(format!("/proc/self/fdinfo/{}", fd.as_raw_fd())) {
        // Only the kernel's dma-buf code writes this line. The name in another one is up to the
        // client, and need not be UTF-8.
        Ok(info) => info.split(|byte| *byte == b'\n').any(|line| line.starts_with(b"exp_name:")),
        // Without a free descriptor, which clients can bring about together, or this check could
        // be got around.
        Err(error) => !matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE)),
    }
}

/// Does something with what is known about the planes of a client, if it is still there. All of
/// that goes with the client.
///
/// Not by `Resource::client()`: libwayland-server does not tell the client of an object that is
/// being destroyed.
fn with_planes<R>(resource: &impl Resource, client: ClientId, f: impl FnOnce(&mut DmabufPlanes) -> R) -> Option<R> {
    let data = resource.handle().upgrade()?.get_client_data(client).ok()?;
    let mut planes = (*data).downcast_ref::<ClientState>()?.dmabuf_planes.lock().unwrap();
    Some(f(&mut planes))
}

/// Gives smithay the planes a buffer is to be made of, for which it has to be asked next. False if
/// there can be no such buffer: then the planes are closed, and smithay must not be asked.
fn pass_on_planes(
    state: &mut State,
    client: &Client,
    params: &ZwpLinuxBufferParamsV1,
    (format, flags): (u32, WEnum<Flags>),
    data: &DmabufParamsData,
    display: &DisplayHandle,
    data_init: &mut DataInit<'_, State>,
) -> bool {
    let planes = HELD.with_borrow_mut(|held| held.take(data));
    let modifiers = planes.iter().map(|plane| plane.modifier.into());
    if format == Fourcc::Nv12 as u32 && !nv12::can_be_shown(flags.into(), modifiers) {
        if let Some(message) = state.unshowable_nv12(flags.into()) {
            report!("slint-wayland-compositor: {message}");
        }
        return false;
    }
    for Plane { fd, number, offset, stride, modifier } in planes {
        let (modifier_hi, modifier_lo) = ((modifier >> 32) as u32, modifier as u32);
        let add = zwp_linux_buffer_params_v1::Request::Add {
            fd,
            plane_idx: number,
            offset,
            stride,
            modifier_hi,
            modifier_lo,
        };
        <DmabufState as Dispatch<_, _, State>>::request(state, client, params, add, data, display, data_init);
    }
    true
}

impl Dispatch<ZwpLinuxBufferParamsV1, DmabufParamsData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        params: &ZwpLinuxBufferParamsV1,
        request: zwp_linux_buffer_params_v1::Request,
        data: &DmabufParamsData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwp_linux_buffer_params_v1::Request;
        state.dmabuf_is_immediate = matches!(request, Request::CreateImmed { .. });
        let request = match request {
            Request::Add { fd, plane_idx, offset, stride, modifier_hi, modifier_lo } => {
                let known = with_planes(params, client.id(), |planes| {
                    planes.params.get(&params.id()).map(|params| (params.used, params.planes.is_empty()))
                });
                let (is_used, is_first) = known.flatten().unwrap_or((false, true));
                if is_used {
                    pool_files::close(fd);
                    return params.post_error(Error::AlreadyUsed, "the parameters were used for a buffer before");
                }
                if !is_dmabuf(&fd) {
                    pool_files::close(fd);
                    with_planes(params, client.id(), |planes| {
                        planes.params.entry(params.id()).or_default().unusable = true;
                    });
                    return;
                }
                let added = with_planes(params, client.id(), |planes| planes.add(params.id(), plane_idx));
                if let Some(Err(message)) = added {
                    return end_client(display, params, message);
                }
                let modifier = u64::from(modifier_hi) << 32 | u64::from(modifier_lo);
                let plane = Plane { fd, number: plane_idx, offset, stride, modifier };
                let held = HELD.with_borrow_mut(|held| {
                    if is_first {
                        // What was here before may never have been told that it is destroyed, if
                        // its display was dropped.
                        held.take(data);
                    }
                    held.add(data, params.version(), plane)
                });
                if let Err((error, message)) = held {
                    params.post_error(error, message);
                }
                return;
            }
            Request::Create { width, height, format, flags } => {
                match with_planes(params, client.id(), |planes| planes.create(params.id(), width, height)) {
                    Some(Err(Refusal::Error(error, message))) => return params.post_error(error, message),
                    Some(Err(Refusal::Failed)) => return params.failed(),
                    Some(Ok(())) | None => {}
                }
                if !pass_on_planes(state, client, params, (format, flags), data, display, data_init) {
                    return params.failed();
                }
                Request::Create { width, height, format, flags }
            }
            Request::CreateImmed { buffer_id, width, height, format, flags } => {
                // smithay does not initialize the buffer when it posts an error, either.
                let (buffer_id, _) = identify(buffer_id, data_init);
                match with_planes(params, client.id(), |planes| planes.create(params.id(), width, height)) {
                    Some(Err(Refusal::Error(error, message))) => return params.post_error(error, message),
                    Some(Err(Refusal::Failed)) => {
                        return params.post_error(Error::InvalidWlBuffer, "a plane is no dmabuf");
                    }
                    Some(Ok(())) | None => {}
                }
                if !pass_on_planes(state, client, params, (format, flags), data, display, data_init) {
                    return params.post_error(Error::InvalidWlBuffer, "a buffer like this cannot be shown");
                }
                Request::CreateImmed { buffer_id, width, height, format, flags }
            }
            other => other,
        };
        <DmabufState as Dispatch<_, _, Self>>::request(state, client, params, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, params: &ZwpLinuxBufferParamsV1, data: &DmabufParamsData) {
        with_planes(params, client.clone(), |planes| planes.params_destroyed(&params.id()));
        // Fails if the compositor goes with its thread, whose planes are closed already.
        let _ = HELD.try_with(|held| held.borrow_mut().take(data));
        <DmabufState as Dispatch<_, _, Self>>::destroyed(state, client, params, data);
    }
}

/// Feedback that is sent once. What is offered does not change while the global exists, so
/// nobody has to remember who asked, which smithay does without an end.
pub struct SentOnce;

impl Dispatch<ZwpLinuxDmabufV1, DmabufData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        dmabuf: &ZwpLinuxDmabufV1,
        request: zwp_linux_dmabuf_v1::Request,
        data: &DmabufData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use zwp_linux_dmabuf_v1::Request;
        match request {
            Request::GetDefaultFeedback { id } | Request::GetSurfaceFeedback { id, .. } => {
                let object = data_init.init(id, SentOnce);
                if let Some(feedback) = &state.dmabuf_feedback {
                    feedback.send(&object);
                    // The table of formats is in a file.
                    count_sent_descriptor(display, client, dmabuf);
                }
            }
            other => {
                <DmabufState as Dispatch<_, _, Self>>::request(state, client, dmabuf, other, data, display, data_init);
            }
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, dmabuf: &ZwpLinuxDmabufV1, data: &DmabufData) {
        <DmabufState as Dispatch<_, _, Self>>::destroyed(state, client, dmabuf, data);
    }
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, SentOnce> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ZwpLinuxDmabufFeedbackV1,
        _: zwp_linux_dmabuf_feedback_v1::Request,
        _: &SentOnce,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        // There is nothing but `destroy`.
    }
}

// The rest of `delegate_dmabuf!`.
delegate_global_dispatch!(State: [ZwpLinuxDmabufV1: DmabufGlobalData] => DmabufState);
delegate_dispatch!(State: [WlBuffer: Dmabuf] => DmabufState);
// Never made, but smithay's code asks for it.
delegate_dispatch!(State: [ZwpLinuxDmabufFeedbackV1: DmabufFeedbackData] => DmabufState);

/// A client that writes to its connection by hand, and the state it is served by. No GPU is
/// involved: what is tested comes before a dmabuf is imported, and nothing is imported here.
#[cfg(test)]
pub mod tests {
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    use smithay::backend::allocator::{dmabuf::DmabufFlags, Format, Fourcc, Modifier};
    use smithay::backend::egl::ffi::egl;
    use smithay::reexports::wayland_server::Display;

    use super::*;

    /// Objects of the client, in the order it makes them.
    const REGISTRY: u32 = 2;
    const DMABUF: u32 = 3;
    const PARAMS: u32 = 4;
    const NEXT: u32 = 5;

    /// Offered besides the linear modifier.
    const TILED: Modifier = Modifier::Broadcom_vc4_t_tiled;

    thread_local! {
        /// Has the files of the tests on this thread pass for dmabufs, which cannot be made
        /// everywhere.
        pub static ANY_FILE_IS_A_DMABUF: Cell<bool> = const { Cell::new(false) };
    }

    /// The sender, the opcode and the arguments.
    type Message = (u32, u32, Vec<u32>);

    struct Server {
        display: Display<State>,
        state: State,
    }

    impl Drop for Server {
        /// As a compositor does: EGL takes back what it offered in the display while there still is one.
        fn drop(&mut self) {
            crate::tear_down(&mut self.display, &mut self.state);
            self.state.drop_importer();
        }
    }

    struct TestClient {
        stream: UnixStream,
        client: Client,
    }

    fn memory() -> OwnedFd {
        // SAFETY: the name ends with a NUL byte, and the new descriptor belongs to nobody else.
        unsafe {
            let fd = libc::memfd_create(c"plane".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0 && libc::ftruncate(fd, 1 << 20) == 0, "{}", std::io::Error::last_os_error());
            std::os::fd::FromRawFd::from_raw_fd(fd)
        }
    }

    impl Server {
        fn new() -> Self {
            Self::with_device(Some(0))
        }

        fn with_device(device: Option<libc::dev_t>) -> Self {
            let display = Display::new().unwrap();
            let state = State::new(display.handle());
            let mut server = Self { display, state };
            server.offer(device);
            server
        }

        fn offer(&mut self, device: Option<libc::dev_t>) {
            let format = |modifier| Format { code: Fourcc::Xrgb8888, modifier };
            self.state.offer_dmabufs(device, vec![format(Modifier::Linear), format(TILED)]).unwrap();
        }

        /// A client with an object for the parameters of a buffer.
        fn connect(&mut self) -> TestClient {
            self.connect_with_version(5)
        }

        fn connect_with_version(&mut self, version: u32) -> TestClient {
            let (client, _, events) = self.bind(version);
            // What is offered is told by feedback from version 4 on.
            assert!(version < 4 || events.is_empty(), "{events:?}");
            client
        }

        /// The same, with the version of the global and what the client is told when it binds it.
        fn bind(&mut self, version: u32) -> (TestClient, u32, Vec<Message>) {
            let (stream, server) = UnixStream::pair().unwrap();
            stream.set_nonblocking(true).unwrap();
            let data = ClientState::new(&server);
            let client = self.state.insert_test_client(server, data);
            let mut client = TestClient { stream, client };

            client.send(1, 1, &[REGISTRY], None);
            let interface = b"zwp_linux_dmabuf_v1\0";
            let words: Vec<u32> = interface.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
            let events = self.dispatch(&mut client);
            let global = events.iter().rfind(|(_, _, args)| args[2..].starts_with(&words)).expect("the global");
            let bind = [&[global.2[0], interface.len() as u32][..], &words, &[version, DMABUF]].concat();
            client.send(REGISTRY, 0, &bind, None);
            client.send(DMABUF, 1, &[PARAMS], None);
            let told = self.dispatch(&mut client);
            (client, *global.2.last().unwrap(), told)
        }

        /// Has the requests handled and returns the answers to this client.
        fn dispatch(&mut self, client: &mut TestClient) -> Vec<Message> {
            self.handle(client);
            client.read()
        }

        /// Has the requests handled and the answers sent, which this client does not read yet.
        fn handle(&mut self, client: &TestClient) {
            // libwayland reads once each time, and a message with a file descriptor ends that:
            // four planes and the request for a buffer take five times.
            for _ in 0..6 {
                self.display.dispatch_clients(&mut self.state).unwrap();
            }
            // As `State::note_full_sockets()` does. A client that was ended has no data.
            if let Some(data) = client.client.get_data::<ClientState>() {
                data.backlog.before_flush();
            }
            self.display.flush_clients().unwrap();
        }
    }

    impl TestClient {
        fn read(&mut self) -> Vec<Message> {
            let mut bytes = Vec::new();
            // Ends with an error, as there is nothing more to read, or with the connection.
            let _ = self.stream.read_to_end(&mut bytes);
            let words: Vec<u32> = bytes.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
            let mut rest = &words[..];
            let mut messages = Vec::new();
            while let [object, header, ..] = *rest {
                let (message, others) = rest.split_at(header as usize >> 18);
                messages.push((object, header & 0xffff, message[2..].to_vec()));
                rest = others;
            }
            messages
        }

        fn send(&self, object: u32, opcode: u32, args: &[u32], fd: Option<&OwnedFd>) {
            let size = 8 + 4 * args.len() as u32;
            let mut words = [&[object, size << 16 | opcode], args].concat();
            // SAFETY: the message refers to buffers that live for the call, and the control data
            // has room for one file descriptor.
            unsafe {
                let mut iov = libc::iovec { iov_base: words.as_mut_ptr().cast(), iov_len: size as usize };
                let mut control = [0u64; 4];
                let mut message: libc::msghdr = std::mem::zeroed();
                (message.msg_iov, message.msg_iovlen) = (&mut iov, 1);
                if let Some(fd) = fd {
                    message.msg_control = control.as_mut_ptr().cast();
                    message.msg_controllen = libc::CMSG_SPACE(4) as _;
                    let header = libc::CMSG_FIRSTHDR(&message);
                    ((*header).cmsg_level, (*header).cmsg_type) = (libc::SOL_SOCKET, libc::SCM_RIGHTS);
                    (*header).cmsg_len = libc::CMSG_LEN(4) as _;
                    libc::CMSG_DATA(header).cast::<i32>().write_unaligned(fd.as_raw_fd());
                }
                assert_eq!(libc::sendmsg(self.stream.as_raw_fd(), &message, 0), size as isize);
            }
        }

        fn add_plane(&self, offset: u32, stride: u32) {
            self.add_numbered_plane(0, offset, stride, Modifier::Linear);
        }

        fn add_numbered_plane(&self, number: u32, offset: u32, stride: u32, modifier: Modifier) {
            self.add_plane_of(&memory(), number, offset, stride, modifier);
        }

        /// A plane in this file, which can have others.
        fn add_plane_of(&self, file: &OwnedFd, number: u32, offset: u32, stride: u32, modifier: Modifier) {
            let modifier = u64::from(modifier);
            let args = [number, offset, stride, (modifier >> 32) as u32, modifier as u32];
            self.send(PARAMS, 1, &args, Some(file));
        }

        /// Asks for a buffer, in one of the two ways.
        fn create(&self, width: i32, height: i32, immediately: bool) {
            self.create_with(width, height, Fourcc::Xrgb8888, DmabufFlags::empty(), immediately);
        }

        fn create_with(&self, width: i32, height: i32, format: Fourcc, flags: DmabufFlags, immediately: bool) {
            let args = [NEXT, width as u32, height as u32, format as u32, flags.bits()];
            let (opcode, args) = if immediately { (3, &args[..]) } else { (2, &args[1..]) };
            self.send(PARAMS, opcode, args, None);
        }

        fn planes<R>(&self, f: impl FnOnce(&mut DmabufPlanes) -> R) -> R {
            f(&mut self.client.get_data::<ClientState>().unwrap().dmabuf_planes.lock().unwrap())
        }
    }

    /// The object and the code of the error a client was disconnected with.
    fn error(messages: &[Message]) -> Option<(u32, u32)> {
        messages.iter().find(|(object, opcode, _)| (*object, *opcode) == (1, 0)).map(|(_, _, args)| (args[0], args[1]))
    }

    /// What a client is told that adds these planes, by offset and stride, and asks for a buffer.
    fn answer(planes: &[(u32, u32)], width: i32, height: i32, immediately: bool) -> Vec<Message> {
        let mut server = Server::new();
        let mut client = server.connect();
        let mut other = server.connect();
        for (offset, stride) in planes {
            client.add_plane(*offset, *stride);
        }
        client.create(width, height, immediately);
        let answer = server.dispatch(&mut client);

        // Whoever was there and whoever comes is still served.
        for client in [&mut other, &mut server.connect()] {
            client.send(DMABUF, 2, &[NEXT], None);
            assert_eq!(server.dispatch(client).last(), Some(&(NEXT, 0, vec![])));
        }
        answer
    }

    fn check_sizes(sizes: &[(i32, i32)], offset: u32, stride: u32) {
        for (width, height) in sizes {
            for immediately in [false, true] {
                let answer = answer(&[(offset, stride)], *width, *height, immediately);
                let expected = Some((PARAMS, Error::InvalidDimensions as u32));
                assert_eq!(error(&answer), expected, "{width}x{height}, {offset}, {stride}, {immediately}");
            }
        }
    }

    #[test]
    fn size_of_zero_ends_only_the_client() {
        check_sizes(&[(0, 64), (64, 0), (0, 0)], 0, 0);
    }

    #[test]
    fn negative_size_ends_only_the_client() {
        check_sizes(&[(-1, 64), (64, -1), (i32::MIN, 64), (64, i32::MIN), (-1, -1)], 0, 0);
    }

    #[test]
    fn overflow_of_offset_and_stride_ends_only_the_client() {
        // Only without a height smithay gets to add them up.
        check_sizes(&[(64, 0)], 1, u32::MAX);
    }

    #[test]
    fn buffer_without_planes_ends_only_the_client() {
        for immediately in [false, true] {
            assert_eq!(error(&answer(&[], 64, 64, immediately)), Some((PARAMS, Error::Incomplete as u32)));
        }
    }

    #[test]
    fn file_that_is_no_dmabuf_is_refused() {
        // Beyond the end of the file, which would be another error if anybody asked the file.
        let offset = 2 << 20;
        // The event `failed`.
        assert_eq!(answer(&[(offset, 256)], 64, 64, false), [(PARAMS, 1, vec![])]);
        let answer = answer(&[(offset, 256)], 64, 64, true);
        assert_eq!(error(&answer), Some((PARAMS, Error::InvalidWlBuffer as u32)));
    }

    /// A connection that waits for a minute when its last descriptor is closed, as the other end
    /// does not read what is still to be sent. The wait is over when the other end is dropped.
    fn lingering() -> (OwnedFd, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        stream.set_nonblocking(true).unwrap();
        while stream.write(&[0; 1 << 16]).is_ok() {}
        let linger = libc::linger { l_onoff: 1, l_linger: 60 };
        let size = size_of::<libc::linger>() as libc::socklen_t;
        // SAFETY: the option is as large as said, and lives for the call.
        let set = unsafe {
            libc::setsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER, (&raw const linger).cast(), size)
        };
        assert_eq!(set, 0);
        (stream.into(), listener.accept().unwrap().0)
    }

    #[test]
    fn planes_that_take_long_to_close_hold_up_nobody() {
        for is_used in [false, true] {
            let mut server = Server::new();
            let mut client = server.connect();
            if is_used {
                client.add_plane(0, 256);
                client.create(64, 64, false);
                assert_eq!(server.dispatch(&mut client), [(PARAMS, 1, vec![])]);
            }
            let (plane, _other_end) = lingering();
            client.send(PARAMS, 1, &[0, 0, 256, 0, 0], Some(&plane));
            drop(plane);
            let started = Instant::now();
            server.dispatch(&mut client);
            // Far less than closing takes, and far more than a busy machine can hold this up.
            assert!(started.elapsed() < Duration::from_secs(30), "took {:?}, {is_used}", started.elapsed());
        }
    }

    #[test]
    fn refused_parameters_cannot_be_used_again() {
        for add in [false, true] {
            let mut server = Server::new();
            let mut client = server.connect();
            client.add_plane(0, 256);
            client.create(64, 64, false);
            assert_eq!(server.dispatch(&mut client), [(PARAMS, 1, vec![])]);
            if add {
                client.add_plane(0, 256);
            } else {
                client.create(64, 64, false);
            }
            let answer = server.dispatch(&mut client);
            assert_eq!(error(&answer), Some((PARAMS, Error::AlreadyUsed as u32)));
        }
    }

    #[test]
    fn only_dmabufs_are_dmabufs() {
        assert!(!is_dmabuf(&memory()));
        assert!(!is_dmabuf(&std::fs::File::open("/dev/null").unwrap().into()));
        assert!(!is_dmabuf(&std::io::pipe().unwrap().0.into()));
    }

    #[test]
    fn planes_have_to_be_complete() {
        let check = |planes: &[u32]| Params { planes: planes.to_vec(), ..Params::default() }.check(64, 64);
        let is_incomplete = |planes| matches!(check(planes), Err(Refusal::Error(Error::Incomplete, _)));
        assert_eq!(check(&[0]), Ok(()));
        assert_eq!(check(&[2, 0, 1]), Ok(()));
        assert!(is_incomplete(&[]) && is_incomplete(&[1]) && is_incomplete(&[0, 2]));
    }

    /// The text of the error a client was disconnected with.
    fn error_text(messages: &[Message]) -> Option<String> {
        let (_, _, args) = messages.iter().find(|(object, opcode, _)| (*object, *opcode) == (1, 0))?;
        let bytes: Vec<u8> = args[3..].iter().flat_map(|word| word.to_ne_bytes()).collect();
        Some(String::from_utf8(bytes[..args[2] as usize - 1].to_vec()).unwrap())
    }

    #[test]
    fn nv12_planes_reach_smithay_in_the_order_of_their_numbers() {
        ANY_FILE_IS_A_DMABUF.set(true);
        // smithay looks at the planes in the order it is going to number them in, and tells the
        // number the client gave the first with something wrong. Here that is every plane.
        let beyond_the_end = 2 << 20;
        for numbers in [&[0, 1][..], &[1, 0], &[2, 1, 0], &[1, 2, 0], &[3, 0, 2, 1]] {
            for immediately in [false, true] {
                let mut server = Server::new();
                let mut client = server.connect();
                for number in numbers {
                    // So that the text has the offset of the plane, too.
                    client.add_numbered_plane(*number, beyond_the_end + number, 256, Modifier::Linear);
                }
                client.create(64, 64, immediately);
                let answer = server.dispatch(&mut client);
                assert_eq!(error(&answer), Some((PARAMS, Error::OutOfBounds as u32)));
                let expected = format!("Invalid offset {beyond_the_end} for plane 0.");
                assert_eq!(error_text(&answer), Some(expected), "{numbers:?}, {immediately}");
            }
        }
    }

    #[test]
    fn nv12_that_is_interlaced_or_not_linear_is_refused() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let (linear, tiled) = (Modifier::Linear, Modifier::Broadcom_vc4_t_tiled);
        let (none, interlaced) = (DmabufFlags::empty(), DmabufFlags::INTERLACED);
        // The modifier of the second plane, the flags and whether smithay gets to see the request. This
        // server offers no NV12, for which smithay has an answer of its own.
        for (modifier, flags, is_passed_on) in [
            (linear, none, true),
            (linear, DmabufFlags::Y_INVERT, true),
            (linear, interlaced, false),
            (linear, interlaced | DmabufFlags::BOTTOM_FIRST, false),
            (tiled, none, false),
        ] {
            for (immediately, one_file) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut server = Server::new();
                // The last version in which each plane can have a modifier of its own.
                let mut client = server.connect_with_version(4);
                let luma = memory();
                let chroma = if one_file { luma.try_clone().unwrap() } else { memory() };
                client.add_plane_of(&luma, 0, 0, 64, linear);
                client.add_plane_of(&chroma, 1, 64 * 64, 64, modifier);
                client.create_with(64, 64, Fourcc::Nv12, flags, immediately);
                let answer = server.dispatch(&mut client);
                let case = format!("{modifier:?}, {flags:?}, {immediately}, one file: {one_file}");
                if is_passed_on {
                    assert_eq!(error(&answer), Some((PARAMS, Error::InvalidFormat as u32)), "{case}");
                } else if immediately {
                    assert_eq!(error(&answer), Some((PARAMS, Error::InvalidWlBuffer as u32)), "{case}");
                } else {
                    // The event `failed`, and nothing is left behind.
                    assert_eq!(answer, [(PARAMS, 1, vec![])], "{case}");
                    assert_eq!(client.planes(|planes| planes.waiting), 0, "{case}");
                }
            }
        }
    }

    #[test]
    fn planes_that_cannot_be_added_end_the_client_at_once() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let (linear, tiled) = (Modifier::Linear, Modifier::Broadcom_vc4_t_tiled);
        for (first, second, expected) in [
            ((0, linear), (4, linear), Error::PlaneIdx),
            ((0, linear), (u32::MAX, linear), Error::PlaneIdx),
            ((0, linear), (0, linear), Error::PlaneSet),
            ((1, linear), (1, linear), Error::PlaneSet),
            ((1, linear), (0, tiled), Error::InvalidFormat),
        ] {
            let mut server = Server::new();
            let mut client = server.connect();
            client.add_numbered_plane(first.0, 0, 256, first.1);
            assert_eq!(server.dispatch(&mut client), []);
            client.add_numbered_plane(second.0, 0, 256, second.1);
            assert_eq!(error(&server.dispatch(&mut client)), Some((PARAMS, expected as u32)), "{second:?}");
        }
    }

    /// Fails unless reading from the pipe ends, which is when its last writer is closed. That is not
    /// always at once: a test on another thread that starts a program has a copy of every writer until
    /// that program runs.
    pub fn assert_ends(reader: &mut (impl Read + AsRawFd), held: &str) {
        let mut end = libc::pollfd { fd: reader.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one structure, which lives for the call.
        assert_eq!(unsafe { libc::poll(&mut end, 1, 30_000) }, 1, "{held}");
        assert_eq!(reader.read(&mut [0]).unwrap(), 0, "{held}");
    }

    #[test]
    fn held_planes_are_closed_with_their_parameters_or_client() {
        ANY_FILE_IS_A_DMABUF.set(true);
        for disconnects in [false, true] {
            let mut server = Server::new();
            let mut client = server.connect();
            // Reading ends when the last writer is closed.
            let (mut reader, writer) = std::io::pipe().unwrap();
            client.send(PARAMS, 1, &[1, 0, 256, 0, 0], Some(&writer.into()));
            assert_eq!(server.dispatch(&mut client), []);
            // As if smithay had it for longer than the client is there.
            let _data = client.client.get_data::<ClientState>().unwrap();
            // SAFETY: the descriptor is open, and only gets a flag.
            assert_eq!(unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }, 0);
            assert!(reader.read(&mut [0]).is_err(), "the plane is not held");
            if disconnects {
                client.stream.shutdown(std::net::Shutdown::Both).unwrap();
            } else {
                client.send(PARAMS, 0, &[], None);
            }
            server.dispatch(&mut client);
            assert_ends(&mut reader, &format!("the plane is still held, {disconnects}"));
        }
    }

    #[test]
    fn planes_are_limited_until_their_buffers_are_gone() {
        // Any object does.
        let id = ObjectId::null();
        let mut planes = DmabufPlanes::default();
        let mut builder = Dmabuf::builder((1, 1), Fourcc::Xrgb8888, Modifier::Linear, DmabufFlags::empty());
        assert!(builder.add_plane(memory(), 0, 0, 4) && builder.add_plane(memory(), 1, 0, 4));
        let buffer = builder.build().unwrap();
        planes.add_buffer(&buffer);
        for plane in 0..MAX_PLANES as u32 - 2 {
            assert_eq!(planes.add(id.clone(), plane), Ok(()));
        }
        assert!(planes.add(id.clone(), 0).is_err());
        drop(buffer);
        assert_eq!(planes.add(id, 0), Ok(()));
    }

    #[test]
    fn planes_count_until_smithay_lets_go_of_them() {
        let id = ObjectId::null();
        let mut planes = DmabufPlanes::default();
        planes.add(id.clone(), 0).unwrap();
        assert_eq!(planes.create(id.clone(), 64, 64), Ok(()));
        assert_eq!(planes.waiting, 0);
        planes.params_destroyed(&id);

        // Refused for another plane, so smithay does not hear of the request.
        planes.add(id.clone(), 0).unwrap();
        planes.params.get_mut(&id).unwrap().unusable = true;
        assert_eq!(planes.create(id.clone(), 64, 64), Err(Refusal::Failed));
        assert_eq!(planes.waiting, 1);
        planes.params_destroyed(&id);
        assert_eq!(planes.waiting, 0);
    }

    #[test]
    fn client_with_too_many_planes_goes() {
        let mut server = Server::new();
        let mut client = server.connect();
        // As a dmabuf cannot be made everywhere, this is asked for what a client may still add.
        let (display, params) = (server.display.handle(), ObjectId::null());
        client.planes(|planes| (0..MAX_PLANES as u32).for_each(|plane| planes.add(params.clone(), plane).unwrap()));
        let message = client.planes(|planes| planes.add(params, 0)).unwrap_err();
        let object = client.client.object_from_protocol_id::<ZwpLinuxBufferParamsV1>(&display, PARAMS).unwrap();
        end_client(&display, &object, message);
        assert_eq!(error(&server.dispatch(&mut client)).map(|(_, code)| code), Some(2));
    }

    #[test]
    fn plane_that_is_one_too_many_ends_the_client() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let mut server = Server::new();
        let mut client = server.connect();
        // As if it had other parameters with all planes but one.
        let others = ObjectId::null();
        client.planes(|planes| (1..MAX_PLANES as u32).for_each(|plane| planes.add(others.clone(), plane).unwrap()));
        client.add_plane(0, 256);
        assert_eq!(server.dispatch(&mut client), []);
        client.add_numbered_plane(1, 0, 256, Modifier::Linear);
        // `wl_display.no_memory`.
        assert_eq!(error(&server.dispatch(&mut client)).map(|(_, code)| code), Some(2));
    }

    /// Clients can take all descriptors, and one could then have smithay ask a file of its own for the
    /// size. The limit is that of the process, so this runs in one of its own.
    #[test]
    fn no_file_passes_for_a_dmabuf_without_a_free_descriptor() {
        const CHILD: &str = "DMABUF_DESCRIPTOR_TEST";
        if std::env::var_os(CHILD).is_none() {
            let name = std::thread::current().name().unwrap().to_owned();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            let output = child.args([&name, "--exact", "--nocapture"]).env(CHILD, "1").output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        let file = memory();
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: the pointers are those of a structure of the right type.
        let set = |limit| assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, limit) }, 0);
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0);
        set(&libc::rlimit { rlim_cur: 0, ..limit });
        let passes = is_dmabuf(&file);
        set(&limit);
        assert!(!passes);
    }

    #[test]
    fn destroyed_parameters_are_forgotten() {
        let mut server = Server::new();
        let mut client = server.connect();
        client.add_plane(0, 256);
        assert_eq!(server.dispatch(&mut client), []);
        assert_eq!(client.planes(|planes| planes.params.len()), 1);
        client.send(PARAMS, 0, &[], None);
        assert_eq!(error(&server.dispatch(&mut client)), None);
        assert_eq!(client.planes(|planes| planes.params.len()), 0);
    }

    #[test]
    fn without_a_device_version_3_tells_the_formats() {
        let format = Fourcc::Xrgb8888 as u32;
        let modifier = |modifier| {
            let modifier = u64::from(modifier);
            (DMABUF, 1, vec![format, (modifier >> 32) as u32, modifier as u32])
        };
        // From version 3 on a client is told the modifiers, before that only the format.
        let told = [
            (1, vec![(DMABUF, 0, vec![format])]),
            (3, vec![modifier(Modifier::Linear), modifier(TILED)]),
            (4, vec![]),
            (5, vec![]),
        ];
        for (device, version) in [(None, 3), (Some(0), 5)] {
            let mut server = Server::with_device(device);
            assert_eq!(server.state.dmabuf_feedback.is_some(), device.is_some());
            for (bound, expected) in told.iter().filter(|(bound, _)| *bound <= version) {
                let (_, announced, events) = server.bind(*bound);
                assert_eq!((announced, &events), (version, expected), "{device:?}, version {bound}");
            }
        }
    }

    #[test]
    fn missing_dmabufs_are_reported_once() {
        let display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        let no = |reason: &str| Err(reason.to_string());

        // This can be asked for.
        assert_eq!(state.note_gpu_support(no("one"), no("other")), None);
        assert_eq!(state.gpu_unavailable.as_deref(), Some("no dmabufs (one), no protocol of the driver (other)"));

        state.nv12_in_dmabufs = Ok(());
        assert_eq!(state.note_gpu_support(Ok(()), no("other")), None);
        assert_eq!(state.gpu_unavailable, None);
        state.nv12_in_dmabufs = no("no NV12");

        let message = state.note_gpu_support(no("the reason"), Ok(())).unwrap();
        assert!(message.ends_with(": the reason"), "{message}");
        assert_eq!(state.gpu_unavailable, None);
        assert_eq!(state.note_gpu_support(no("the reason"), Ok(())), None);
    }

    #[test]
    fn missing_nv12_is_reported_once() {
        let display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        assert!(state.nv12_in_dmabufs.is_err(), "nothing is offered yet");

        // With dmabufs in RGB, whether or not the driver has a protocol.
        for driver in [Ok(()), Err("other".to_string())] {
            state = State::new(display.handle());
            state.nv12_in_dmabufs = Err("the reason".into());
            let message = state.note_gpu_support(Ok(()), driver.clone()).unwrap();
            assert!(message.contains("NV12") && message.ends_with(": the reason"), "{message}");
            assert_eq!(state.gpu_unavailable, None);
            assert_eq!(state.note_gpu_support(Ok(()), driver), None);
        }

        // Nothing is offered once Slint has stopped to render.
        state.nv12_in_dmabufs = Ok(());
        state.rendering_teardown();
        assert!(state.nv12_in_dmabufs.is_err());
    }

    #[test]
    fn another_reason_for_what_is_missing_is_told() {
        let display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        let no = |reason: &str| Err::<(), _>(reason.to_string());
        // Why NV12 is missing, and what else there is to say about dmabufs.
        for only_nv12 in [true, false] {
            let mut told = |reason: &str| {
                state.nv12_in_dmabufs = no(reason);
                let dmabuf = if only_nv12 { Ok(()) } else { no(reason) };
                state.note_gpu_support(dmabuf, Ok(()))
            };
            // As when Slint renders in software, and then in another window that lacks something.
            for reason in ["Slint renders in software", "EGL has no modifiers"] {
                let message = told(reason).unwrap();
                assert!(message.ends_with(&format!(": {reason}")), "{message}");
                assert_eq!(told(reason), None);
            }
        }
    }

    /// NV12 that smithay never gets the planes of is said to be refused, once for each reason.
    #[test]
    fn nv12_that_is_not_passed_on_is_told() {
        let Some(_context) = crate::gpu_pass::tests::Context::new() else { return };
        ANY_FILE_IS_A_DMABUF.set(true);
        let mut server = Server::new();
        // SAFETY: the context is current until the server is gone, and these are its functions.
        unsafe { server.state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
        // Which withdrew what was offered.
        server.offer(Some(0));
        let interlaced = DmabufFlags::INTERLACED.bits();
        let mut client = server.connect_with_version(4);
        client.add_numbered_plane(0, 0, 64, Modifier::Linear);
        client.add_numbered_plane(1, 64 * 64, 64, Modifier::Linear);
        client.create_with(64, 64, Fourcc::Nv12, DmabufFlags::INTERLACED, false);
        assert_eq!(server.dispatch(&mut client), [(PARAMS, 1, vec![])]);
        assert_eq!(server.state.unshowable_nv12(interlaced), None, "it was said");
        let message = server.state.unshowable_nv12(0).unwrap();
        assert!(message.contains("NV12") && message.ends_with(": it is not linear"), "{message}");
        assert_eq!(server.state.unshowable_nv12(0), None);
    }

    #[test]
    fn requests_are_checked_the_same_without_a_device() {
        type Planes<'a> = &'a [(u32, u32, Modifier)];
        ANY_FILE_IS_A_DMABUF.set(true);
        let linear = Modifier::Linear;
        let (rgb, nv12, none) = (Fourcc::Xrgb8888, Fourcc::Nv12, DmabufFlags::empty());
        let cases: [(Planes, _, _, _, _); 8] = [
            (&[(0, 0, linear)], (0, 64), rgb, none, Error::InvalidDimensions),
            (&[(0, 0, linear)], (64, -1), rgb, none, Error::InvalidDimensions),
            (&[], (64, 64), rgb, none, Error::Incomplete),
            (&[(1, 0, linear)], (64, 64), rgb, none, Error::Incomplete),
            (&[(0, 0, linear), (0, 0, linear)], (64, 64), rgb, none, Error::PlaneSet),
            (&[(0, 2 << 20, linear)], (64, 64), rgb, none, Error::OutOfBounds),
            (&[(0, 0, linear)], (64, 64), Fourcc::Abgr8888, none, Error::InvalidFormat),
            (&[(0, 0, linear), (1, 0, linear)], (64, 64), nv12, DmabufFlags::INTERLACED, Error::InvalidWlBuffer),
        ];
        for (device, version) in [(None, 3), (Some(0), 5)] {
            for (planes, (width, height), format, flags, expected) in cases {
                let mut server = Server::with_device(device);
                let mut client = server.connect_with_version(version);
                for (number, offset, modifier) in planes {
                    client.add_numbered_plane(*number, *offset, 256, *modifier);
                }
                client.create_with(width, height, format, flags, true);
                let answer = error(&server.dispatch(&mut client));
                assert_eq!(answer, Some((PARAMS, expected as u32)), "{device:?}, {planes:?}, {width}x{height}");
            }
        }
    }

    #[test]
    fn file_that_is_no_dmabuf_is_refused_without_a_device() {
        let mut server = Server::with_device(None);
        let mut client = server.connect_with_version(3);
        client.add_plane(0, 256);
        client.create(64, 64, false);
        assert_eq!(server.dispatch(&mut client), [(PARAMS, 1, vec![])]);
    }

    #[test]
    fn feedback_cannot_be_asked_for_without_a_device() {
        let mut server = Server::with_device(None);
        let mut client = server.connect_with_version(3);
        client.send(DMABUF, 2, &[NEXT], None);
        // `wl_display.invalid_method`, for which the implementations name different objects.
        assert_eq!(error(&server.dispatch(&mut client)).map(|(_, code)| code), Some(1));
        // The others are still served.
        assert_eq!(server.bind(3).1, 3);
    }

    #[test]
    fn global_can_change_its_version_with_the_context() {
        for (before, after) in [(None, None), (None, Some(0)), (Some(0), None)] {
            let version = |device: Option<_>| if device.is_some() { 5 } else { 3 };
            let mut server = Server::with_device(before);
            let mut early = server.connect_with_version(version(before));
            server.state.rendering_teardown();
            server.offer(after);
            let (mut late, announced, _) = server.bind(version(after));
            assert_eq!(announced, version(after));

            // Who has bound the global that is gone may still use it.
            for (client, device) in [(&mut early, before), (&mut late, after)] {
                server.dispatch(client);
                if device.is_some() {
                    client.send(DMABUF, 2, &[NEXT], None);
                    // The event `done`.
                    assert_eq!(server.dispatch(client).last(), Some(&(NEXT, 0, vec![])), "{before:?}, {after:?}");
                }
                client.add_plane(0, 256);
                client.create(64, 64, false);
                assert_eq!(server.dispatch(client), [(PARAMS, 1, vec![])], "{before:?}, {after:?}");
            }
        }
    }

    /// How many buffers smithay has of the client, and how many planes have none.
    fn counted(client: &TestClient) -> (usize, usize) {
        client.planes(|planes| {
            planes.buffers.retain(|(buffer, _)| !buffer.is_gone());
            (planes.buffers.len(), planes.waiting)
        })
    }

    /// Mesa makes its buffers this way, and there is no answer to it but the end of the client. Nor does
    /// it bind another global when Slint renders again.
    #[test]
    fn client_that_makes_a_buffer_while_nothing_renders_stays() {
        ANY_FILE_IS_A_DMABUF.set(true);
        for device in [None, Some(0)] {
            // How often rendering has ended, and whether something is offered again.
            for (times, is_offered_again) in [(1, false), (1, true), (2, false), (2, true)] {
                let mut server = Server::with_device(device);
                let mut client = server.connect_with_version(if device.is_some() { 5 } else { 3 });
                for time in 0..times {
                    if time > 0 {
                        server.offer(device);
                    }
                    server.state.rendering_teardown();
                }
                if is_offered_again {
                    server.offer(device);
                }
                client.add_plane(0, 256);
                client.create(64, 64, true);
                let case = format!("{device:?}, {times}, {is_offered_again}");
                assert_eq!(error(&server.dispatch(&mut client)), None, "{case}");
                assert_eq!(counted(&client), (1, 0), "{case}");
                client.send(NEXT, 0, &[], None);
                assert_eq!(error(&server.dispatch(&mut client)), None, "{case}");
                assert_eq!(counted(&client), (0, 0), "{case}");
            }
        }
    }

    /// `create` has an answer for it, upon which clients can use shared memory.
    #[test]
    fn client_that_can_be_told_gets_no_buffer_while_nothing_renders() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let mut server = Server::new();
        let mut client = server.connect();
        server.state.rendering_teardown();
        client.add_plane(0, 256);
        client.create(64, 64, false);
        // After the end of the global.
        assert_eq!(server.dispatch(&mut client).last(), Some(&(PARAMS, 1, vec![])));
        assert_eq!(counted(&client), (0, 0));
    }

    /// What no GPU would be asked to import is refused as ever.
    #[test]
    fn buffer_that_could_never_be_shown_is_refused_while_nothing_renders() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let side = crate::buffer::MAX_DIMENSION as i32;
        // The files have 1 MiB. smithay does not compare the width with the stride.
        for (size, stride, limit, is_taken) in [
            ((64, 64), 256, 64 * 64, true),
            ((64, 64), 256, 64 * 64 - 1, false),
            // Less memory than its pixels take.
            ((1024, 512), 256, usize::MAX / 4, false),
            ((side + 1, 1), (side as u32 + 1) * 4, usize::MAX / 4, false),
            ((i32::MAX, 1), 4, usize::MAX / 4, false),
        ] {
            let mut server = Server::new();
            server.state.set_gpu_memory_limit(limit * 4);
            let mut client = server.connect();
            server.state.rendering_teardown();
            client.add_plane(0, stride);
            client.create(size.0, size.1, true);
            let expected = (!is_taken).then_some((PARAMS, Error::InvalidWlBuffer as u32));
            assert_eq!(error(&server.dispatch(&mut client)), expected, "{size:?}, {stride}, {limit}");
        }
    }

    /// Their descriptors are what they cost.
    #[test]
    fn buffers_made_while_nothing_renders_are_limited() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let mut server = Server::new();
        let mut client = server.connect();
        server.state.rendering_teardown();
        let others = ObjectId::null();
        client.planes(|planes| (1..MAX_PLANES as u32).for_each(|plane| planes.add(others.clone(), plane).unwrap()));
        client.add_plane(0, 256);
        client.create(64, 64, true);
        assert_eq!(error(&server.dispatch(&mut client)), None);
        assert_eq!(counted(&client), (1, MAX_PLANES - 1));
        // Another object with parameters.
        client.send(DMABUF, 1, &[NEXT + 1], None);
        client.send(NEXT + 1, 1, &[0, 0, 256, 0, 0], Some(&memory()));
        // `wl_display.no_memory`.
        assert_eq!(error(&server.dispatch(&mut client)).map(|(_, code)| code), Some(2));
    }

    #[test]
    fn feedback_is_told_every_time() {
        let mut server = Server::new();
        let mut client = server.connect();
        for feedback in NEXT..NEXT + 3 {
            client.send(DMABUF, 2, &[feedback], None);
            // The event `done`.
            assert_eq!(server.dispatch(&mut client).last(), Some(&(feedback, 0, vec![])));
            client.send(feedback, 0, &[], None);
        }
        assert_eq!(error(&server.dispatch(&mut client)), None);
    }

    /// Asks for feedback this often, for a surface or not, and destroys the objects if told so.
    /// `next` is the first object that was not used before. All of it is sent at once.
    fn ask_for_feedback(client: &TestClient, next: &mut u32, times: u32, surface: Option<u32>, destroy: bool) {
        for _ in 0..times {
            match surface {
                Some(surface) => client.send(DMABUF, 3, &[*next, surface], None),
                None => client.send(DMABUF, 2, &[*next], None),
            }
            if destroy {
                client.send(*next, 0, &[], None);
            }
            *next += 1;
        }
    }

    /// A surface of the client, which takes three objects.
    fn make_surface(server: &mut Server, client: &mut TestClient, next: &mut u32) -> u32 {
        let (registry, compositor, surface) = (*next, *next + 1, *next + 2);
        *next += 3;
        let interface: Vec<u32> =
            b"wl_compositor\0\0\0".chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
        // Another registry is told the globals once more.
        client.send(1, 1, &[registry], None);
        let globals = server.dispatch(client);
        let global = globals.iter().find(|(_, _, args)| args[2..].starts_with(&interface)).expect("wl_compositor");
        client.send(REGISTRY, 0, &[&[global.2[0], 14][..], &interface, &[4, compositor]].concat(), None);
        client.send(compositor, 0, &[surface], None);
        assert_eq!(error(&server.dispatch(client)), None);
        surface
    }

    /// `MAX_UNREAD_DESCRIPTORS` in `crate::limits`. Every feedback comes with a file descriptor.
    const MAX_UNREAD: u32 = 128;
    const NO_MEMORY: u32 = 2;

    #[test]
    fn client_that_does_not_read_its_feedback_goes() {
        for (of_a_surface, destroy) in [(false, false), (false, true), (true, false)] {
            // At once, and with a flush in between, which the client does not read either.
            for first in [MAX_UNREAD, 50] {
                let mut server = Server::new();
                let mut client = server.connect();
                let mut other = server.connect();
                let mut next = NEXT;
                let surface = of_a_surface.then(|| make_surface(&mut server, &mut client, &mut next));

                ask_for_feedback(&client, &mut next, first, surface, destroy);
                server.handle(&client);
                ask_for_feedback(&client, &mut next, MAX_UNREAD - first, surface, destroy);
                server.handle(&client);
                assert!(client.client.get_data::<ClientState>().is_some(), "{of_a_surface}, {destroy}, {first}");

                ask_for_feedback(&client, &mut next, 1, surface, false);
                let error = error(&server.dispatch(&mut client)).expect("an error");
                // libwayland-server does not let the compositor name the wl_display.
                let object = if cfg!(feature = "bind-wayland-display") { DMABUF } else { 1 };
                assert_eq!(error, (object, NO_MEMORY), "{of_a_surface}, {destroy}, {first}");

                other.send(DMABUF, 2, &[NEXT], None);
                assert_eq!(server.dispatch(&mut other).last(), Some(&(NEXT, 0, vec![])));
            }
        }
    }

    #[test]
    fn client_that_reads_its_feedback_can_ask_for_more() {
        let mut server = Server::new();
        let mut client = server.connect();
        let mut next = NEXT;
        for _ in 0..4 {
            ask_for_feedback(&client, &mut next, MAX_UNREAD, None, false);
            let answer = server.dispatch(&mut client);
            assert_eq!(answer.last(), Some(&(next - 1, 0, vec![])));
        }
    }

    /// Mesa asks for the feedback of a surface, which is the same here.
    #[test]
    fn feedback_for_a_surface_is_that_for_all() {
        let mut server = Server::new();
        let mut client = server.connect();
        let mut next = NEXT;
        let surface = make_surface(&mut server, &mut client, &mut next);
        let (default, of_surface) = (next, next + 1);
        client.send(DMABUF, 2, &[default], None);
        client.send(DMABUF, 3, &[of_surface, surface], None);
        let events = server.dispatch(&mut client);
        let told = |object| -> Vec<_> {
            events.iter().filter(|(of, ..)| *of == object).map(|(_, opcode, args)| (opcode, args)).collect()
        };
        assert!(told(default).len() > 1, "{events:?}");
        assert_eq!(told(of_surface), told(default));
    }

    /// Adds two planes for 64x64 in NV12 with these halves of their modifier.
    fn add_nv12_planes(client: &TestClient, one_file: bool, chroma: u32, (high, low): (u32, u32)) {
        let file = memory();
        for (number, offset) in [(0, 0), (1, chroma)] {
            let own = (!one_file).then(memory);
            client.send(PARAMS, 1, &[number, offset, 64, high, low], Some(own.as_ref().unwrap_or(&file)));
        }
    }

    /// Neither of these is linear, although half of it is zero.
    #[test]
    fn both_halves_of_the_modifier_of_nv12_count() {
        ANY_FILE_IS_A_DMABUF.set(true);
        for (halves, one_file) in [((0, 1), false), ((0, 1), true), ((1, 0), false), ((1, 0), true)] {
            let mut server = Server::new();
            let mut client = server.connect();
            add_nv12_planes(&client, one_file, 64 * 64, halves);
            client.create_with(64, 64, Fourcc::Nv12, DmabufFlags::empty(), false);
            // The event `failed`: smithay, which would disconnect the client, is not asked.
            assert_eq!(server.dispatch(&mut client), [(PARAMS, 1, vec![])], "{halves:?}, one file: {one_file}");
        }
    }

    /// What is refused for NV12 is up to the GPU for the others: smithay gets to see it, and here there is
    /// no GPU.
    #[test]
    fn other_formats_can_be_tiled_or_interlaced() {
        ANY_FILE_IS_A_DMABUF.set(true);
        for (modifier, flags) in
            [(Modifier::Broadcom_vc4_t_tiled, DmabufFlags::empty()), (Modifier::Linear, DmabufFlags::INTERLACED)]
        {
            let mut server = Server::new();
            let mut client = server.connect();
            client.add_numbered_plane(0, 0, 256, modifier);
            client.create_with(64, 64, Fourcc::Xrgb8888, flags, true);
            let text = error_text(&server.dispatch(&mut client)).unwrap();
            assert!(text.contains("create_immed failed"), "{modifier:?}, {flags:?}: {text}");
        }
    }

    #[test]
    fn planes_of_refused_nv12_are_closed_at_once() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let mut server = Server::new();
        let mut client = server.connect();
        // Reading ends when the last writer is closed.
        let mut readers = Vec::new();
        for number in [0, 1] {
            let (reader, writer) = std::io::pipe().unwrap();
            // SAFETY: the descriptor is open, and only gets a flag.
            assert_eq!(unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }, 0);
            client.send(PARAMS, 1, &[number, 0, 64, 0, 0], Some(&writer.into()));
            readers.push(reader);
        }
        assert_eq!(server.dispatch(&mut client), []);
        assert!(readers.iter_mut().all(|reader| reader.read(&mut [0]).is_err()), "they are held");
        client.create_with(64, 64, Fourcc::Nv12, DmabufFlags::INTERLACED, false);
        assert_eq!(server.dispatch(&mut client), [(PARAMS, 1, vec![])]);
        // The client still has the object with the parameters.
        readers.iter_mut().for_each(|reader| assert_ends(reader, "a plane is still held"));
    }

    /// A server that offers NV12 and draws with this context, which has to outlive it.
    fn nv12_server(context: &crate::gpu_pass::tests::Context) -> Server {
        nv12_server_with_device(context, Some(0))
    }

    fn nv12_server_with_device(_context: &crate::gpu_pass::tests::Context, device: Option<libc::dev_t>) -> Server {
        use smithay::backend::egl::ffi::egl;
        let display = Display::new().unwrap();
        let mut state = State::new(display.handle());
        // SAFETY: the context is current, and these are its functions.
        unsafe { state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
        // After what the context may have offered: a client takes the last.
        let format = Format { code: Fourcc::Nv12, modifier: Modifier::Linear };
        state.offer_dmabufs(device, vec![format]).unwrap();
        assert_eq!(state.events.len(), 0);
        Server { display, state }
    }

    /// What is wrong is found before anything is imported.
    #[test]
    fn malformed_nv12_ends_or_refuses_only_its_client() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let Some(context) = crate::gpu_pass::tests::Context::new() else { return };
        let (linear, tiled) = (Modifier::Linear, Modifier::Broadcom_vc4_t_tiled);
        // All of it is 64x64 in files of 1 MiB, all planes in one or each in its own. The offset, the stride and the modifier of each plane, and
        // the error for `create`, or that it is answered with the event `failed`.
        type Planes<'a> = &'a [(u32, u32, Modifier)];
        let (luma, chroma, end) = ((0, 64, linear), (4096, 64, linear), 1 << 20);
        let cases: [(&str, Planes, Option<Error>); 16] = [
            ("no plane", &[], Some(Error::Incomplete)),
            ("one plane", &[luma], None),
            ("three planes", &[luma, chroma, chroma], None),
            ("four planes", &[luma, chroma, chroma, chroma], None),
            ("rows of luma overlap", &[(0, 63, linear), chroma], None),
            ("rows of chroma overlap", &[luma, (4096, 62, linear)], None),
            ("no rows", &[(0, 0, linear), (4096, 0, linear)], None),
            ("odd stride of chroma", &[luma, (4096, 65, linear)], None),
            ("odd offset of chroma", &[luma, (4097, 64, linear)], None),
            ("a byte of luma is missing", &[(end - 4096 + 1, 64, linear), chroma], Some(Error::OutOfBounds)),
            ("a row of chroma is missing", &[luma, (end - 2048 + 2, 64, linear)], None),
            ("chroma is beyond the end", &[luma, (2 * end, 64, linear)], Some(Error::OutOfBounds)),
            ("the largest numbers", &[luma, (u32::MAX - 1, u32::MAX - 1, linear)], Some(Error::OutOfBounds)),
            ("tiled", &[(0, 64, tiled), (4096, 64, tiled)], None),
            ("no modifier", &[(0, 64, Modifier::Invalid), (4096, 64, Modifier::Invalid)], None),
            ("only chroma is tiled", &[luma, (4096, 64, tiled)], None),
        ];
        for (device, version) in [(None, 3), (Some(0), 4)] {
            let mut server = nv12_server_with_device(&context, device);
            let mut other = server.connect_with_version(version);
            for (name, planes, expected) in cases {
                for (immediately, one_file) in [(false, false), (false, true), (true, false), (true, true)] {
                    let mut client = server.connect_with_version(version);
                    let file = memory();
                    for (number, (offset, stride, modifier)) in (0..).zip(planes) {
                        let own = (!one_file).then(memory);
                        let file = own.as_ref().unwrap_or(&file);
                        client.add_plane_of(file, number, *offset, *stride, *modifier);
                    }
                    client.create_with(64, 64, Fourcc::Nv12, DmabufFlags::empty(), immediately);
                    let answer = server.dispatch(&mut client);
                    let case = format!("{name}, {device:?}, {immediately}, one file: {one_file}");
                    match (expected, immediately) {
                        (None, false) => assert_eq!(answer, [(PARAMS, 1, vec![])], "{case}"),
                        // There is no event for it, so this ends the client.
                        (None, true) => {
                            assert_eq!(error(&answer), Some((PARAMS, Error::InvalidWlBuffer as u32)), "{case}");
                        }
                        (Some(expected), _) => {
                            assert_eq!(error(&answer), Some((PARAMS, expected as u32)), "{case}");
                        }
                    }
                    // `wl_display.sync`, which the others get their answer to.
                    for client in [&mut other, &mut server.connect_with_version(version)] {
                        client.send(1, 0, &[NEXT], None);
                        let answer = server.dispatch(client);
                        assert!(answer.iter().any(|(object, ..)| *object == NEXT), "{case}: {answer:?}");
                        assert_eq!(error(&answer), None, "{case}");
                    }
                }
            }
        }
    }

    /// Nothing is imported: all of this is known before.
    #[test]
    fn nv12_that_is_too_much_is_refused_and_told_to_the_ui() {
        use crate::{Event, RefusalReason};
        ANY_FILE_IS_A_DMABUF.set(true);
        let Some(context) = crate::gpu_pass::tests::Context::new() else { return };
        let (too_large, limit) = (Some(RefusalReason::TooLarge), Some(RefusalReason::MemoryLimit));
        let side = crate::buffer::MAX_DIMENSION as i32;
        for (width, height, limit_in_pixels, chroma, expected) in [
            (side + 2, 2, 1 << 20, 0, too_large),
            // This one also lacks a row of chroma: its size comes first.
            (side + 2, 4, 1 << 20, (1 << 20) - side as u32 - 2, too_large),
            (64, 64, 64 * 64 - 1, 0, limit),
            // A byte less than chroma takes, which is no news for the UI.
            (64, 64, 64 * 64, (1 << 20) - 64 * 32 + 1, None),
        ] {
            let mut server = nv12_server(&context);
            server.state.set_gpu_memory_limit(limit_in_pixels * 4);
            let mut client = server.connect();
            for (number, offset) in [(0, 0), (1, chroma)] {
                client.add_numbered_plane(number, offset, width as u32, Modifier::Linear);
            }
            client.create_with(width, height, Fourcc::Nv12, DmabufFlags::empty(), false);
            assert_eq!(server.dispatch(&mut client), [(PARAMS, 1, vec![])], "{expected:?}");
            let told = server.state.events.iter().find_map(|queued| match &queued.event {
                Event::BufferRefused(refusal) => Some(refusal.reason),
                _ => None,
            });
            assert_eq!(told, expected);
        }
    }

    /// EGL stands aside, whose functions are the same for all threads: this runs in a process of its own.
    #[test]
    fn both_planes_of_nv12_count_until_the_buffer_is_gone() {
        use smithay::backend::egl::ffi::egl;
        use std::ffi::c_void;
        unsafe extern "system" fn create(
            _: *const c_void,
            _: *const c_void,
            _: u32,
            _: *mut c_void,
            _: *const i32,
        ) -> *const c_void {
            std::ptr::dangling()
        }
        unsafe extern "system" fn destroy(_: *const c_void, _: *const c_void) -> u32 {
            egl::TRUE
        }
        const CHILD: &str = "NV12_COUNT_TEST";
        if std::env::var_os(CHILD).is_none() {
            let name = std::thread::current().name().unwrap().to_owned();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            let output = child.args([&name, "--exact", "--nocapture"]).env(CHILD, "1").output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        ANY_FILE_IS_A_DMABUF.set(true);
        let Some(context) = crate::gpu_pass::tests::Context::new() else { return };
        crate::egl_planes::tests::EGL_STANDS_ASIDE.set(true);
        egl::CreateImageKHR::load_with(|_| create as *const c_void);
        egl::DestroyImageKHR::load_with(|_| destroy as *const c_void);
        let mut server = nv12_server(&context);
        let mut client = server.connect();
        for number in [0, 1] {
            client.add_numbered_plane(number, number << 15, 256, Modifier::Linear);
        }
        client.create_with(64, 64, Fourcc::Nv12, DmabufFlags::empty(), false);
        let answer = server.dispatch(&mut client);
        // The event `created`, with the buffer.
        let [(PARAMS, 0, buffer)] = &answer[..] else { panic!("{answer:?}") };
        let counted = |client: &TestClient| {
            client.planes(|planes| {
                planes.buffers.retain(|(buffer, _)| !buffer.is_gone());
                (planes.waiting, planes.buffers.iter().map(|(_, planes)| *planes).collect::<Vec<_>>())
            })
        };
        assert_eq!(counted(&client), (0, vec![2]));
        client.send(buffer[0], 0, &[], None);
        assert_eq!(error(&server.dispatch(&mut client)), None);
        assert_eq!(counted(&client), (0, vec![]));
    }

    /// A compositor that was dropped may have left planes behind where the parameters of another are now.
    #[test]
    fn planes_somebody_left_behind_are_not_of_the_next() {
        ANY_FILE_IS_A_DMABUF.set(true);
        let mut server = Server::new();
        let mut client = server.connect();
        let params = client.client.object_from_protocol_id(&server.display.handle(), PARAMS);
        let params: ZwpLinuxBufferParamsV1 = params.unwrap();
        let left = Plane { fd: memory(), number: 1, offset: 0, stride: 64, modifier: 0 };
        HELD.with_borrow_mut(|held| held.add(params.data().unwrap(), 5, left)).unwrap();
        for number in [0, 1] {
            client.add_numbered_plane(number, 0, 64, Modifier::Linear);
        }
        assert_eq!(server.dispatch(&mut client), []);
    }
}
