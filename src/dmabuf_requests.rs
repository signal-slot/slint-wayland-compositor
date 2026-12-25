//! Requests of linux-dmabuf that are checked before smithay sees them.
//!
//! smithay 0.7.0 posts an error for a size that is not positive, but goes on with it, and debug
//! builds panic over what it does then. It asks the file behind a descriptor for its size, which
//! takes as long as the client likes if that is on a filesystem of its own. So does closing it,
//! which is therefore left to `crate::pool_files` for what is not passed on. smithay keeps the
//! descriptors of planes without a limit, and a reference to every feedback object that was not
//! destroyed by a request, also after its client is gone.
//!
//! The interfaces that is about are dispatched by hand below. The rest of the file is what
//! `delegate_dmabuf!` stands for, without these interfaces.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};

use smithay::backend::allocator::dmabuf::{Dmabuf, WeakDmabuf};
use smithay::reexports::wayland_protocols::wp::linux_dmabuf::zv1::server::{
    zwp_linux_buffer_params_v1::{self, Error, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource,
};
use smithay::wayland::dmabuf::{DmabufData, DmabufFeedbackData, DmabufGlobalData, DmabufParamsData, DmabufState};

use crate::limits::{end_client, identify};
use crate::pool_files;
use crate::state::{ClientState, State};

/// How many planes the dmabufs of a client can have together, those included that are not a
/// buffer yet. Each takes a file descriptor, of which a process often can have no more than
/// 1024. A window takes three or four buffers, most of them with one plane.
const MAX_PLANES: usize = 256;

/// What a client did with an object for the parameters of a buffer.
#[derive(Default)]
struct Params {
    /// The planes smithay was given and has not made a buffer of.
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
    /// Counts another plane, which smithay is about to get.
    fn add(&mut self, params: ObjectId, plane: u32) -> Result<(), &'static str> {
        self.params.entry(params).or_default().planes.push(plane);
        self.waiting += 1;
        self.buffers.retain(|(buffer, _)| !buffer.is_gone());
        if self.waiting + self.buffers.iter().map(|(_, planes)| planes).sum::<usize>() > MAX_PLANES {
            return Err("too many planes of dmabufs");
        }
        Ok(())
    }

    /// Checks a request for a buffer. If there is nothing wrong with it, smithay has to get it
    /// next: it lets go of the planes, or makes a buffer of them, see [`Self::add_buffer`]. If
    /// it is refused, smithay keeps the planes until the parameters are destroyed.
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

/// Whether a file descriptor is a dmabuf, without asking the file itself for anything. True if
/// that cannot be told, as without `/proc`.
fn is_dmabuf(fd: &OwnedFd) -> bool {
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
        let request = match request {
            Request::Add { fd, plane_idx, offset, stride, modifier_hi, modifier_lo } => {
                let is_used = with_planes(params, client.id(), |planes| {
                    planes.params.get(&params.id()).is_some_and(|params| params.used)
                });
                if is_used == Some(true) {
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
                Request::Add { fd, plane_idx, offset, stride, modifier_hi, modifier_lo }
            }
            Request::Create { width, height, format, flags } => {
                match with_planes(params, client.id(), |planes| planes.create(params.id(), width, height)) {
                    Some(Err(Refusal::Error(error, message))) => return params.post_error(error, message),
                    Some(Err(Refusal::Failed)) => return params.failed(),
                    Some(Ok(())) | None => Request::Create { width, height, format, flags },
                }
            }
            Request::CreateImmed { buffer_id, width, height, format, flags } => {
                // smithay does not initialize the buffer when it posts an error, either.
                let (buffer_id, _) = identify(buffer_id, data_init);
                match with_planes(params, client.id(), |planes| planes.create(params.id(), width, height)) {
                    Some(Err(Refusal::Error(error, message))) => return params.post_error(error, message),
                    Some(Err(Refusal::Failed)) => {
                        return params.post_error(Error::InvalidWlBuffer, "a plane is no dmabuf");
                    }
                    Some(Ok(())) | None => Request::CreateImmed { buffer_id, width, height, format, flags },
                }
            }
            other => other,
        };
        <DmabufState as Dispatch<_, _, Self>>::request(state, client, params, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, params: &ZwpLinuxBufferParamsV1, data: &DmabufParamsData) {
        with_planes(params, client.clone(), |planes| planes.params_destroyed(&params.id()));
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
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use smithay::backend::allocator::{dmabuf::DmabufFlags, Format, Fourcc, Modifier};
    use smithay::reexports::wayland_server::Display;

    use super::*;

    /// Objects of the client, in the order it makes them.
    const REGISTRY: u32 = 2;
    const DMABUF: u32 = 3;
    const PARAMS: u32 = 4;
    const NEXT: u32 = 5;

    /// The sender, the opcode and the arguments.
    type Message = (u32, u32, Vec<u32>);

    struct Server {
        display: Display<State>,
        state: State,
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
            let display = Display::new().unwrap();
            let mut state = State::new(display.handle());
            let format = Format { code: Fourcc::Xrgb8888, modifier: Modifier::Linear };
            state.offer_dmabufs(0, vec![format]).unwrap();
            Self { display, state }
        }

        /// A client with an object for the parameters of a buffer.
        fn connect(&mut self) -> TestClient {
            let (stream, server) = UnixStream::pair().unwrap();
            stream.set_nonblocking(true).unwrap();
            let client = self.display.handle().insert_client(server, Arc::new(ClientState::default())).unwrap();
            let mut client = TestClient { stream, client };

            client.send(1, 1, &[REGISTRY], None);
            let interface = b"zwp_linux_dmabuf_v1\0";
            let words: Vec<u32> = interface.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
            let events = self.dispatch(&mut client);
            let global = events.iter().find(|(_, _, args)| args[2..].starts_with(&words)).expect("the global");
            let bind = [&[global.2[0], interface.len() as u32][..], &words, &[5, DMABUF]].concat();
            client.send(REGISTRY, 0, &bind, None);
            client.send(DMABUF, 1, &[PARAMS], None);
            assert_eq!(self.dispatch(&mut client), []);
            client
        }

        /// Has the requests handled and returns the answers to this client.
        fn dispatch(&mut self, client: &mut TestClient) -> Vec<Message> {
            // libwayland reads once each time, and a message with a file descriptor ends that.
            for _ in 0..4 {
                self.display.dispatch_clients(&mut self.state).unwrap();
            }
            self.display.flush_clients().unwrap();
            let mut bytes = Vec::new();
            // Ends with an error, as there is nothing more to read, or with the connection.
            let _ = client.stream.read_to_end(&mut bytes);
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
    }

    impl TestClient {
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
            self.send(PARAMS, 1, &[0, offset, stride, 0, 0], Some(&memory()));
        }

        /// Asks for a buffer, in one of the two ways.
        fn create(&self, width: i32, height: i32, immediately: bool) {
            let args = [NEXT, width as u32, height as u32, Fourcc::Xrgb8888 as u32, 0];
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

    /// A connection that waits for five seconds when its last descriptor is closed, as the other
    /// end does not read what is still to be sent.
    fn lingering() -> (OwnedFd, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        stream.set_nonblocking(true).unwrap();
        while stream.write(&[0; 1 << 16]).is_ok() {}
        let linger = libc::linger { l_onoff: 1, l_linger: 5 };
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
            assert!(started.elapsed() < Duration::from_secs(2), "took {:?}, {is_used}", started.elapsed());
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
}
