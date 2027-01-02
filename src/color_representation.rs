//! color-representation, with which clients say how the colors of their buffers are to be read: the
//! matrix and range that YCbCr was made with, and where its chroma samples are.
//!
//! smithay 0.7.0 has nothing for this protocol. What a client sets is double-buffered and goes through
//! smithay's queue with the commit, as [`Representation`]. That has to be in the list of
//! `crate::uncommitted`, or a commit of the parent applies what a synchronized subsurface has only half
//! said.
//!
//! Of alpha modes only the one that surfaces have by themselves is offered, so there is nothing to keep
//! of it. It has to be told all the same, as has identity with full range: GTK does without the protocol,
//! or stops handing over buffers, where one of them is missing.
//!
//! Matrix and range count for buffers in NV12, see [`Representation::matrix()`]. Where the chroma samples
//! are is taken from every client and has no effect yet.

use std::sync::Mutex;

use smithay::backend::allocator::{Buffer, Fourcc};
use smithay::reexports::wayland_protocols::wp::color_representation::v1::server::{
    wp_color_representation_manager_v1::{self, WpColorRepresentationManagerV1},
    wp_color_representation_surface_v1::{
        self, AlphaMode, ChromaLocation, Coefficients, Error, Range, WpColorRepresentationSurfaceV1,
    },
};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum, Weak,
};
use smithay::wayland::compositor::{
    add_pre_commit_hook, with_states, BufferAssignment, Cacheable, SurfaceAttributes, SurfaceData,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::shm::with_buffer_contents;
use smithay::wayland::single_pixel_buffer::get_single_pixel_buffer;

use crate::buffer::nv12_shm;
use crate::gpu_pass::Matrix;
use crate::state::State;

/// The matrices and ranges that are offered.
const COEFFICIENTS: [(Coefficients, Range); 5] = [
    (Coefficients::Identity, Range::Full),
    (Coefficients::Bt709, Range::Limited),
    (Coefficients::Bt709, Range::Full),
    (Coefficients::Bt601, Range::Limited),
    (Coefficients::Bt601, Range::Full),
];

/// What a client has said about the colors of a surface. `None` is what it has not said.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Representation {
    /// One of [`COEFFICIENTS`].
    pub coefficients: Option<(Coefficients, Range)>,
    pub chroma_location: Option<ChromaLocation>,
}

impl Cacheable for Representation {
    fn commit(&mut self, _: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _: &DisplayHandle) {
        *into = self;
    }
}

impl Representation {
    /// That of the last commit of a surface that was applied.
    pub fn current(states: &SurfaceData) -> Self {
        match states.cached_state.has::<Self>() {
            true => *states.cached_state.get::<Self>().current(),
            false => Self::default(),
        }
    }

    /// What YCbCr is to be converted by, or `None` if the client has not said: then the size of the buffer
    /// decides, see [`Matrix::for_size()`].
    pub fn matrix(&self) -> Option<Matrix> {
        match self.coefficients? {
            (Coefficients::Bt601, Range::Limited) => Some(Matrix::Bt601),
            (Coefficients::Bt601, Range::Full) => Some(Matrix::Bt601Full),
            (Coefficients::Bt709, Range::Limited) => Some(Matrix::Bt709),
            (Coefficients::Bt709, Range::Full) => Some(Matrix::Bt709Full),
            // Identity, which is for RGB. The others are not offered.
            _ => None,
        }
    }

    /// That of the next commit.
    fn pending(states: &SurfaceData) -> Self {
        match states.cached_state.has::<Self>() {
            true => *states.cached_state.get::<Self>().pending(),
            false => Self::default(),
        }
    }

    /// Whether content of this kind can be read this way, and if not, why.
    fn check(&self, format: PixelFormat) -> Result<(), &'static str> {
        let is_identity = self.coefficients.map(|(coefficients, _)| coefficients == Coefficients::Identity);
        match (format, is_identity) {
            (PixelFormat::Rgb, Some(false)) => Err("the buffer is in RGB, which needs no matrix"),
            (PixelFormat::YCbCr, Some(true)) => Err("the buffer is in YCbCr, which needs a matrix"),
            (PixelFormat::Rgb, _) if self.chroma_location.is_some() => {
                Err("the buffer is in RGB, which has no chroma samples")
            }
            _ => Ok(()),
        }
    }
}

/// What kind of colors a buffer has.
#[derive(Clone, Copy, Debug, PartialEq)]
enum PixelFormat {
    Rgb,
    YCbCr,
}

impl PixelFormat {
    /// `None` for a buffer of a driver's own protocol, which does not tell, and for one that cannot be
    /// read. Nothing may be held against the client then.
    fn of(buffer: &WlBuffer) -> Option<Self> {
        let is_nv12 = if let Ok(dmabuf) = get_dmabuf(buffer) {
            dmabuf.format().code == Fourcc::Nv12
        } else if get_single_pixel_buffer(buffer).is_ok() {
            false
        } else {
            with_buffer_contents(buffer, |_, _, data| data.format == nv12_shm::STAND_IN).ok()?
        };
        Some(if is_nv12 { Self::YCbCr } else { Self::Rgb })
    }
}

/// The kind of content a surface has as of its last commit, applied or not. `None` without content or
/// if it is not known.
#[derive(Default)]
struct Content(Mutex<Option<PixelFormat>>);

/// The object a surface has for this protocol.
#[derive(Default)]
struct Object(Mutex<Option<Weak<WpColorRepresentationSurfaceV1>>>);

/// Has to be called for every new surface, before its first commit: ends a client whose commit has
/// content that does not go with what was said about it.
pub fn track_surface(surface: &WlSurface) {
    add_pre_commit_hook::<State, _>(surface, |state, _, surface| {
        // This is no commit of the client, and has nothing new.
        if state.applies_waiting {
            return;
        }
        let wrong = with_states(surface, |states| {
            // Also without an object: one can come later, and the content stays.
            let mut content = states.data_map.get_or_insert_threadsafe(Content::default).0.lock().unwrap();
            match &states.cached_state.get::<SurfaceAttributes>().pending().buffer {
                Some(BufferAssignment::NewBuffer(buffer)) => *content = PixelFormat::of(buffer),
                Some(BufferAssignment::Removed) => *content = None,
                None => {}
            }
            let message = Representation::pending(states).check((*content)?).err()?;
            // There is one as long as anything is set, see `Request::Destroy` below.
            let object = states.data_map.get::<Object>()?.0.lock().unwrap().as_ref()?.upgrade().ok()?;
            Some((object, message))
        });
        if let Some((object, message)) = wrong {
            object.post_error(Error::PixelFormat, message);
        }
    });
}

/// Offers `wp_color_representation_manager_v1` to the clients of a display. The global stays for good.
pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpColorRepresentationManagerV1, _>(1, ());
}

impl GlobalDispatch<WpColorRepresentationManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _display: &DisplayHandle,
        _client: &Client,
        manager: New<WpColorRepresentationManagerV1>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(manager, ());
        manager.supported_alpha_mode(AlphaMode::PremultipliedElectrical);
        for (coefficients, range) in COEFFICIENTS {
            manager.supported_coefficients_and_ranges(coefficients, range);
        }
        manager.done();
    }
}

impl Dispatch<WpColorRepresentationManagerV1, ()> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        manager: &WpColorRepresentationManagerV1,
        request: wp_color_representation_manager_v1::Request,
        _data: &(),
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wp_color_representation_manager_v1::{Error, Request};
        let Request::GetSurface { id, surface } = request else { return };
        // Also before an error is posted, or wayland-backend panics.
        let new = data_init.init(id, surface.downgrade());
        let is_first = with_states(&surface, |states| {
            let mut object = states.data_map.get_or_insert_threadsafe(Object::default).0.lock().unwrap();
            let is_first = object.is_none();
            object.get_or_insert_with(|| new.downgrade());
            is_first
        });
        if !is_first {
            manager.post_error(Error::SurfaceExists, "the surface has a color representation object already");
        }
    }
}

impl Dispatch<WpColorRepresentationSurfaceV1, Weak<WlSurface>> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        object: &WpColorRepresentationSurfaceV1,
        request: wp_color_representation_surface_v1::Request,
        surface: &Weak<WlSurface>,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wp_color_representation_surface_v1::Request;
        let Ok(surface) = surface.upgrade() else {
            if !matches!(request, Request::Destroy) {
                object.post_error(Error::Inert, "the surface is destroyed");
            }
            return;
        };
        let set = |change: &dyn Fn(&mut Representation)| {
            with_states(&surface, |states| change(states.cached_state.get::<Representation>().pending()));
        };
        match request {
            Request::Destroy => with_states(&surface, |states| {
                if let Some(Object(noted)) = states.data_map.get() {
                    *noted.lock().unwrap() = None;
                }
                // What was said goes with the next commit.
                if states.cached_state.has::<Representation>() {
                    *states.cached_state.get::<Representation>().pending() = Representation::default();
                }
            }),
            Request::SetAlphaMode { alpha_mode } => {
                // The only one there is, which every surface has anyway.
                if alpha_mode != WEnum::Value(AlphaMode::PremultipliedElectrical) {
                    object.post_error(Error::AlphaMode, "the alpha mode is not supported");
                }
            }
            Request::SetCoefficientsAndRange { coefficients, range } => match (coefficients, range) {
                (WEnum::Value(coefficients), WEnum::Value(range)) if COEFFICIENTS.contains(&(coefficients, range)) => {
                    set(&|pending| pending.coefficients = Some((coefficients, range)));
                }
                _ => object.post_error(Error::Coefficients, "the coefficients and range are not supported"),
            },
            // There is no event that tells which are supported, so every one that exists is taken.
            Request::SetChromaLocation { chroma_location } => match chroma_location {
                WEnum::Value(location) => set(&|pending| pending.chroma_location = Some(location)),
                WEnum::Unknown(_) => object.post_error(Error::ChromaLocation, "there is no such chroma location"),
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::net::UnixStream;

    use smithay::backend::allocator::{Format, Modifier};
    use smithay::reexports::wayland_server::protocol::wl_shm;
    use smithay::reexports::wayland_server::Display;

    use super::*;
    use crate::dmabuf_requests::tests::ANY_FILE_IS_A_DMABUF;
    use crate::state::ClientState;

    /// Objects every client has, in the order it makes them.
    const REGISTRY: u32 = 2;
    const COMPOSITOR: u32 = 3;
    const SUBCOMPOSITOR: u32 = 4;
    const SHM: u32 = 5;
    const MANAGER: u32 = 6;

    /// Requests of `wp_color_representation_surface_v1`.
    const DESTROY: u32 = 0;
    const SET_ALPHA_MODE: u32 = 1;
    const SET_COEFFICIENTS: u32 = 2;
    const SET_CHROMA_LOCATION: u32 = 3;

    /// Values of the protocol, as they are on the wire.
    const IDENTITY: u32 = 1;
    const BT709: u32 = 2;
    const BT601: u32 = 4;
    const FULL: u32 = 1;
    const LIMITED: u32 = 2;

    const EXISTS: u32 = 1;
    const ALPHA_MODE: u32 = 1;
    const COEFFICIENTS: u32 = 2;
    const PIXEL_FORMAT: u32 = 3;
    const INERT: u32 = 4;
    const CHROMA_LOCATION: u32 = 5;

    /// The sender, the opcode and the arguments.
    type Message = (u32, u32, Vec<u32>);

    /// A server and its client, on the same thread.
    struct Fixture {
        display: Display<State>,
        state: State,
        client: Client,
        stream: UnixStream,
        next: u32,
        globals: Vec<Message>,
        /// What the client was told when it had bound its globals, and since.
        read: Vec<Message>,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            crate::tear_down(&mut self.display, &mut self.state);
        }
    }

    impl Fixture {
        fn new() -> Self {
            let display = Display::<State>::new().unwrap();
            let mut state = State::new(display.handle());
            state.nv12_in_shm = true;
            let (stream, server) = UnixStream::pair().unwrap();
            stream.set_nonblocking(true).unwrap();
            let data = ClientState::new(&server);
            let client = state.insert_test_client(server, data);
            let mut f = Self { display, state, client, stream, next: REGISTRY, globals: Vec::new(), read: Vec::new() };
            let registry = f.new_id();
            f.send(1, 1, &[registry]);
            f.dispatch();
            f.globals = std::mem::take(&mut f.read);
            for (interface, version, id) in [
                ("wl_compositor", 4, COMPOSITOR),
                ("wl_subcompositor", 1, SUBCOMPOSITOR),
                ("wl_shm", 1, SHM),
                ("wp_color_representation_manager_v1", 1, MANAGER),
            ] {
                assert_eq!(f.bind(interface, version), id);
            }
            f.dispatch();
            f
        }

        fn new_id(&mut self) -> u32 {
            self.next += 1;
            self.next - 1
        }

        fn send(&self, object: u32, opcode: u32, args: &[u32]) {
            self.send_with(object, opcode, args, None);
        }

        fn send_with(&self, object: u32, opcode: u32, args: &[u32], fd: Option<&OwnedFd>) {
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

        fn bind(&mut self, interface: &str, version: u32) -> u32 {
            let mut bytes = [interface.as_bytes(), b"\0"].concat();
            let length = bytes.len() as u32;
            bytes.resize(bytes.len().next_multiple_of(4), 0);
            let words: Vec<u32> = bytes.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
            let is_it = |args: &[u32]| args[1] == length && args[2..].starts_with(&words);
            let global = self.globals.iter().find(|(object, _, args)| *object == REGISTRY && is_it(args));
            let name = global.unwrap_or_else(|| panic!("no global {interface}")).2[0];
            let id = self.new_id();
            self.send(REGISTRY, 0, &[&[name, length][..], &words, &[version, id]].concat());
            id
        }

        /// Has the requests handled and reads the answers.
        fn dispatch(&mut self) {
            // libwayland-server does not read everything at once, see `crate::dmabuf_requests`.
            for _ in 0..6 {
                self.display.dispatch_clients(&mut self.state).unwrap();
            }
            self.display.flush_clients().unwrap();
            let mut bytes = Vec::new();
            // Ends with an error, as there is nothing more to read, or with the connection.
            let _ = self.stream.read_to_end(&mut bytes);
            let words: Vec<u32> = bytes.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
            let mut rest = &words[..];
            while let [object, header, ..] = *rest {
                let (message, others) = rest.split_at(header as usize >> 18);
                self.read.push((object, header & 0xffff, message[2..].to_vec()));
                rest = others;
            }
        }

        /// The object and the code of the error the client was disconnected with, if it was.
        fn error(&mut self) -> Option<(u32, u32)> {
            self.dispatch();
            let error = self.read.iter().find(|(object, opcode, _)| (*object, *opcode) == (1, 0));
            error.map(|(_, _, args)| (args[0], args[1]))
        }

        fn server_surface(&self, surface: u32) -> WlSurface {
            self.client.object_from_protocol_id(&self.display.handle(), surface).expect("the surface")
        }

        fn surface(&mut self) -> u32 {
            let surface = self.new_id();
            self.send(COMPOSITOR, 0, &[surface]);
            self.dispatch();
            surface
        }

        fn subsurface(&mut self, parent: u32) -> u32 {
            let (surface, subsurface) = (self.surface(), self.new_id());
            self.send(SUBCOMPOSITOR, 1, &[subsurface, surface, parent]);
            surface
        }

        /// The object of this protocol for a surface.
        fn object(&mut self, surface: u32) -> u32 {
            let object = self.new_id();
            self.send(MANAGER, 1, &[object, surface]);
            object
        }

        /// A buffer of 16x16 pixels in shared memory.
        fn shm_buffer(&mut self, format: wl_shm::Format) -> u32 {
            let (pool, buffer) = (self.new_id(), self.new_id());
            self.send_with(SHM, 0, &[pool, 4096], Some(&memory()));
            self.send(pool, 0, &[buffer, 0, 16, 16, 64, format as u32]);
            buffer
        }

        /// The same in a dmabuf, or what passes for one. `dmabuf` is the global.
        fn dmabuf(&mut self, dmabuf: u32, format: Fourcc) -> u32 {
            let (params, buffer) = (self.new_id(), self.new_id());
            self.send(dmabuf, 1, &[params]);
            let file = memory();
            let planes = if format == Fourcc::Nv12 { 2 } else { 1 };
            for plane in 0..planes {
                self.send_with(params, 1, &[plane, plane * 2048, 64, 0, 0], Some(&file));
            }
            self.send(params, 3, &[buffer, 16, 16, format as u32, 0]);
            buffer
        }

        fn attach(&self, surface: u32, buffer: u32) {
            self.send(surface, 1, &[buffer, 0, 0]);
        }

        fn commit(&self, surface: u32) {
            self.send(surface, 6, &[]);
        }

        /// What counts for a surface now. The client must not have been disconnected.
        fn current(&mut self, surface: u32) -> Representation {
            assert_eq!(self.error(), None);
            with_states(&self.server_surface(surface), Representation::current)
        }
    }

    fn memory() -> OwnedFd {
        // SAFETY: the name ends with a NUL byte, and the new descriptor belongs to nobody else.
        unsafe {
            let fd = libc::memfd_create(c"buffer".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0 && libc::ftruncate(fd, 4096) == 0, "{}", std::io::Error::last_os_error());
            OwnedFd::from_raw_fd(fd)
        }
    }

    fn says(coefficients: Option<(Coefficients, Range)>, chroma_location: Option<ChromaLocation>) -> Representation {
        Representation { coefficients, chroma_location }
    }

    const NOTHING: Representation = Representation { coefficients: None, chroma_location: None };
    const LIMITED_709: Option<(Coefficients, Range)> = Some((Coefficients::Bt709, Range::Limited));
    const FULL_601: Option<(Coefficients, Range)> = Some((Coefficients::Bt601, Range::Full));

    #[test]
    fn a_new_manager_is_told_what_is_supported() {
        let f = Fixture::new();
        let told: Vec<_> = f.read.iter().filter(|(object, _, _)| *object == MANAGER).cloned().collect();
        let pair = |coefficients, range| (MANAGER, 1, vec![coefficients, range]);
        let expected = [
            (MANAGER, 0, vec![0]),
            pair(IDENTITY, FULL),
            pair(BT709, LIMITED),
            pair(BT709, FULL),
            pair(BT601, LIMITED),
            pair(BT601, FULL),
            (MANAGER, 2, vec![]),
        ];
        assert_eq!(told, expected);
    }

    #[test]
    fn what_is_supported_can_be_set_and_nothing_else() {
        let set = |opcode, args: &[u32]| {
            let mut f = Fixture::new();
            let surface = f.surface();
            let object = f.object(surface);
            f.send(object, opcode, args);
            f.commit(surface);
            f.error().map(|(sender, code)| {
                assert_eq!(sender, object);
                code
            })
        };
        for mode in [0, 1, 2, 3, u32::MAX] {
            assert_eq!(set(SET_ALPHA_MODE, &[mode]), (mode != 0).then_some(ALPHA_MODE), "{mode}");
        }
        let supported = [(IDENTITY, FULL), (BT709, LIMITED), (BT709, FULL), (BT601, LIMITED), (BT601, FULL)];
        for coefficients in (0..10).chain([u32::MAX]) {
            for range in [0, FULL, LIMITED, 3, u32::MAX] {
                let expected = (!supported.contains(&(coefficients, range))).then_some(COEFFICIENTS);
                assert_eq!(set(SET_COEFFICIENTS, &[coefficients, range]), expected, "{coefficients}, {range}");
            }
        }
        for location in (0..8).chain([u32::MAX]) {
            let expected = (!(1..=6).contains(&location)).then_some(CHROMA_LOCATION);
            assert_eq!(set(SET_CHROMA_LOCATION, &[location]), expected, "{location}");
        }
    }

    #[test]
    fn a_surface_has_one_object_at_a_time() {
        let mut f = Fixture::new();
        let (surface, other) = (f.surface(), f.surface());
        let object = f.object(surface);
        f.object(other);
        assert_eq!(f.error(), None, "another surface");
        f.send(object, DESTROY, &[]);
        f.object(surface);
        assert_eq!(f.error(), None, "the first is destroyed");
        f.object(surface);
        assert_eq!(f.error(), Some((MANAGER, EXISTS)));
    }

    #[test]
    fn nothing_can_be_set_once_the_surface_is_gone() {
        let requests: [(u32, &[u32]); 5] = [
            (SET_ALPHA_MODE, &[0]),
            (SET_COEFFICIENTS, &[BT709, LIMITED]),
            (SET_CHROMA_LOCATION, &[1]),
            // That it is inert comes before what is wrong with the values.
            (SET_COEFFICIENTS, &[0, 0]),
            (SET_CHROMA_LOCATION, &[0]),
        ];
        for (opcode, args) in requests {
            let mut f = Fixture::new();
            let surface = f.surface();
            let object = f.object(surface);
            f.send(surface, 0, &[]);
            assert_eq!(f.error(), None);
            f.send(object, opcode, args);
            assert_eq!(f.error(), Some((object, INERT)), "{opcode}, {args:?}");
        }

        let mut f = Fixture::new();
        let surface = f.surface();
        let object = f.object(surface);
        f.send(surface, 0, &[]);
        f.send(object, DESTROY, &[]);
        assert_eq!(f.error(), None, "it can be destroyed");
    }

    #[test]
    fn what_is_set_counts_with_the_next_commit() {
        let mut f = Fixture::new();
        let surface = f.surface();
        let object = f.object(surface);
        f.send(object, SET_COEFFICIENTS, &[BT709, LIMITED]);
        assert_eq!(f.current(surface), NOTHING);
        f.commit(surface);
        assert_eq!(f.current(surface), says(LIMITED_709, None));

        f.send(object, SET_CHROMA_LOCATION, &[1]);
        assert_eq!(f.current(surface), says(LIMITED_709, None));
        f.commit(surface);
        assert_eq!(f.current(surface), says(LIMITED_709, Some(ChromaLocation::Type0)));
        f.commit(surface);
        assert_eq!(f.current(surface), says(LIMITED_709, Some(ChromaLocation::Type0)), "it stays");

        f.send(object, SET_COEFFICIENTS, &[BT709, FULL]);
        f.send(object, SET_COEFFICIENTS, &[BT601, FULL]);
        f.commit(surface);
        assert_eq!(f.current(surface), says(FULL_601, Some(ChromaLocation::Type0)), "the last one counts");
    }

    #[test]
    fn what_was_set_goes_with_the_commit_after_the_object() {
        let mut f = Fixture::new();
        let surface = f.surface();
        let object = f.object(surface);
        f.send(object, SET_COEFFICIENTS, &[BT709, LIMITED]);
        f.send(object, SET_CHROMA_LOCATION, &[1]);
        f.commit(surface);
        f.send(object, DESTROY, &[]);
        assert_eq!(f.current(surface), says(LIMITED_709, Some(ChromaLocation::Type0)));
        // A new one begins with nothing.
        let object = f.object(surface);
        f.send(object, SET_CHROMA_LOCATION, &[2]);
        f.commit(surface);
        assert_eq!(f.current(surface), says(None, Some(ChromaLocation::Type1)));
        f.send(object, DESTROY, &[]);
        f.commit(surface);
        assert_eq!(f.current(surface), NOTHING);
    }

    /// See `crate::uncommitted`: smithay commits the subsurface along with its parent.
    #[test]
    fn a_commit_of_the_parent_applies_only_what_was_committed() {
        let mut f = Fixture::new();
        let parent = f.surface();
        let child = f.subsurface(parent);
        let object = f.object(child);
        f.send(object, SET_COEFFICIENTS, &[BT709, LIMITED]);
        f.commit(parent);
        assert_eq!(f.current(child), NOTHING, "the child has not committed");
        f.commit(child);
        assert_eq!(f.current(child), NOTHING, "the parent has not committed since");
        f.commit(parent);
        assert_eq!(f.current(child), says(LIMITED_709, None));

        f.send(object, SET_COEFFICIENTS, &[BT601, FULL]);
        f.commit(parent);
        assert_eq!(f.current(child), says(LIMITED_709, None));
        f.commit(child);
        f.commit(parent);
        assert_eq!(f.current(child), says(FULL_601, None), "what was set is not lost");

        f.send(object, DESTROY, &[]);
        f.commit(parent);
        assert_eq!(f.current(child), says(FULL_601, None));
        f.commit(child);
        f.commit(parent);
        assert_eq!(f.current(child), NOTHING);
    }

    /// What may be said about each kind of content.
    const ALLOWED: [(u32, &[u32], bool, bool); 6] = [
        // The request and its arguments, and whether it goes with RGB and with YCbCr.
        (SET_ALPHA_MODE, &[0], true, true),
        (SET_COEFFICIENTS, &[IDENTITY, FULL], true, false),
        (SET_COEFFICIENTS, &[BT709, LIMITED], false, true),
        (SET_COEFFICIENTS, &[BT601, FULL], false, true),
        (SET_CHROMA_LOCATION, &[1], false, true),
        (SET_CHROMA_LOCATION, &[6], false, true),
    ];

    /// Commits such content to a surface that something is said about, and checks that the client goes
    /// if that is wrong.
    fn check_content(is_ycbcr: bool, mut make: impl FnMut(&mut Fixture) -> u32) {
        for (opcode, args, with_rgb, with_ycbcr) in ALLOWED {
            let mut f = Fixture::new();
            let buffer = make(&mut f);
            let surface = f.surface();
            let object = f.object(surface);
            f.send(object, opcode, args);
            f.commit(surface);
            assert_eq!(f.error(), None, "there is no content");
            f.attach(surface, buffer);
            assert_eq!(f.error(), None, "there is no commit");
            f.commit(surface);
            let is_allowed = if is_ycbcr { with_ycbcr } else { with_rgb };
            assert_eq!(f.error(), (!is_allowed).then_some((object, PIXEL_FORMAT)), "{opcode}, {args:?}");
        }
    }

    #[test]
    fn content_in_shared_memory_has_to_go_with_what_is_said() {
        check_content(false, |f| f.shm_buffer(wl_shm::Format::Xrgb8888));
        check_content(true, |f| f.shm_buffer(wl_shm::Format::Nv12));
    }

    #[test]
    fn content_in_dmabufs_has_to_go_with_what_is_said() {
        ANY_FILE_IS_A_DMABUF.set(true);
        for (format, is_ycbcr) in [(Fourcc::Xrgb8888, false), (Fourcc::Nv12, true)] {
            check_content(is_ycbcr, |f| {
                let format_of = |code| Format { code, modifier: Modifier::Linear };
                f.state.offer_dmabufs(None, [Fourcc::Xrgb8888, Fourcc::Nv12].map(format_of).to_vec()).unwrap();
                f.dispatch();
                f.globals.append(&mut f.read);
                let dmabuf = f.bind("zwp_linux_dmabuf_v1", 3);
                f.dispatch();
                // From here on buffers are taken without a GPU to import them.
                f.state.rendering_teardown();
                f.dmabuf(dmabuf, format)
            });
        }
    }

    #[test]
    fn a_single_pixel_is_rgb() {
        check_content(false, |f| {
            let manager = f.bind("wp_single_pixel_buffer_manager_v1", 1);
            let buffer = f.new_id();
            f.send(manager, 1, &[buffer, 0, 0, 0, u32::MAX]);
            buffer
        });
    }

    #[test]
    fn content_from_before_has_to_go_with_what_is_said() {
        for (waits, is_removed) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut f = Fixture::new();
            let buffer = f.shm_buffer(wl_shm::Format::Xrgb8888);
            let parent = f.surface();
            // With a parent, the content is committed and not applied.
            let surface = if waits { f.subsurface(parent) } else { parent };
            f.attach(surface, buffer);
            f.commit(surface);
            if is_removed {
                f.attach(surface, 0);
                f.commit(surface);
            }
            // The object may come after the content.
            let object = f.object(surface);
            f.send(object, SET_COEFFICIENTS, &[BT709, LIMITED]);
            assert_eq!(f.error(), None);
            f.commit(surface);
            let expected = (!is_removed).then_some((object, PIXEL_FORMAT));
            assert_eq!(f.error(), expected, "waits: {waits}, removed: {is_removed}");
        }
    }

    /// As for a client that changes from video to something else.
    #[test]
    fn content_can_change_along_with_what_is_said() {
        let mut f = Fixture::new();
        let (rgb, nv12) = (f.shm_buffer(wl_shm::Format::Xrgb8888), f.shm_buffer(wl_shm::Format::Nv12));
        let surface = f.surface();
        for _ in 0..2 {
            let object = f.object(surface);
            f.send(object, SET_COEFFICIENTS, &[BT709, LIMITED]);
            f.send(object, SET_CHROMA_LOCATION, &[1]);
            f.attach(surface, nv12);
            f.commit(surface);
            assert_eq!(f.current(surface), says(LIMITED_709, Some(ChromaLocation::Type0)));
            f.send(object, DESTROY, &[]);
            f.attach(surface, rgb);
            f.commit(surface);
            assert_eq!(f.current(surface), NOTHING);
        }
    }
}
