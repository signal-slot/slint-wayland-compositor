//! xdg-output, which tells clients the logical position and size of the output. GTK 4.14 takes the
//! scale of an output for 1 without it, and draws blurred cursors on a scaled one.
//!
//! smithay's dispatch of xdg-output is not used: smithay 0.7.0 adds every `zxdg_output_v1` to the
//! list of the first one that was made on the output, but removes it from a list of its own, which
//! is empty for all others. A client that makes and destroys them would have the list, and the time
//! it takes to change the output, grow without limit, also after it is gone. The objects are
//! therefore kept here, in the user data of the output, and removed when they are destroyed. Those
//! a client has at once count towards the limit of `crate::objects`. Managers are in no list and are
//! not counted.
//!
//! [`tell_size()`] has to be called before every change of the output's mode or scale, as smithay
//! then ends with `wl_output.done`, which has to come after what is told here.
//! [`tell_size_again()`] has to follow a change at a fractional scale and every change of the scale:
//! GTK 3.24 takes the mode divided by the whole number of `wl_output.scale` for the size of the
//! output, also where it has an xdg-output, so the logical size has to come after the mode as well.
//! That number is another one than the scale at a fractional scale, and while the scale changes it
//! is still the one of the scale before, as the mode comes first. Only a change of nothing but the
//! size at a whole scale needs no second time.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

use smithay::output::{Output, WeakOutput};
use smithay::reexports::wayland_protocols::xdg::xdg_output::zv1::server::{
    zxdg_output_manager_v1::{self, ZxdgOutputManagerV1},
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_output;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, Weak,
};

use super::{count, forget};
use crate::state::State;

/// What is kept for an output.
#[derive(Default)]
struct XdgOutputs {
    /// The logical size [`tell_size()`] was given last.
    size: Option<(i32, i32)>,
    objects: HashMap<ObjectId, Weak<ZxdgOutputV1>>,
}

fn xdg_outputs(output: &Output) -> MutexGuard<'_, XdgOutputs> {
    let data = output.user_data();
    data.insert_if_missing_threadsafe(Mutex::<XdgOutputs>::default);
    data.get::<Mutex<XdgOutputs>>().expect("just inserted").lock().unwrap()
}

/// Offers `zxdg_output_manager_v1` to the clients of a display. The global stays for good.
pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZxdgOutputManagerV1, _>(3, ());
}

/// Tells the clients the logical size the output is about to have. See the comment of the module.
pub fn tell_size(output: &Output, width: i32, height: i32) {
    let mut outputs = xdg_outputs(output);
    outputs.size = Some((width, height));
    for object in outputs.objects.values().filter_map(|object| object.upgrade().ok()) {
        send_size(&object, width, height);
    }
}

/// Tells the logical size of [`tell_size()`] once more, after the change, and ends it with
/// `wl_output.done` for the clients that have an xdg-output. See the comment of the module.
pub fn tell_size_again(output: &Output) {
    let outputs = xdg_outputs(output);
    let Some((width, height)) = outputs.size else { return };
    let mut clients: Vec<Client> = Vec::new();
    for object in outputs.objects.values().filter_map(|object| object.upgrade().ok()) {
        send_size(&object, width, height);
        // Once for each client, however many it has.
        let new = object.client().filter(|client| clients.iter().all(|other| other.id() != client.id()));
        clients.extend(new);
    }
    for client in &clients {
        for wl_output in output.client_outputs(client) {
            if wl_output.version() >= wl_output::EVT_DONE_SINCE {
                wl_output.done();
            }
        }
    }
}

fn send_size(object: &ZxdgOutputV1, width: i32, height: i32) {
    object.logical_size(width, height);
    // From version 3 on, `wl_output.done` takes the place of this.
    if object.version() < 3 {
        object.done();
    }
}

impl GlobalDispatch<ZxdgOutputManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _display: &DisplayHandle,
        _client: &Client,
        manager: New<ZxdgOutputManagerV1>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(manager, ());
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for State {
    fn request(
        _state: &mut Self,
        client: &Client,
        _manager: &ZxdgOutputManagerV1,
        request: zxdg_output_manager_v1::Request,
        _data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let zxdg_output_manager_v1::Request::GetXdgOutput { id, output: wl_output } = request else { return };
        // There is one for as long as there is a `State`. The object has to be initialized anyway.
        let output = Output::from_resource(&wl_output);
        let object = data_init.init(id, output.as_ref().map(Output::downgrade));
        count(display, client, object.id());
        let Some(output) = output else { return };

        let mut outputs = xdg_outputs(&output);
        let position = output.current_location();
        object.logical_position(position.x, position.y);
        // Without a size that was told, it comes from the mode, which is rounded to whole pixels.
        let size = outputs.size.or_else(|| {
            let scale = output.current_scale().fractional_scale();
            let size = output.current_mode()?.size.to_f64().to_logical(scale).to_i32_round();
            Some((size.w, size.h))
        });
        if let Some((width, height)) = size {
            object.logical_size(width, height);
        }
        if object.version() >= zxdg_output_v1::EVT_NAME_SINCE {
            object.name(output.name());
            object.description(output.description());
        }
        if object.version() < 3 {
            object.done();
        }
        if wl_output.version() >= wl_output::EVT_DONE_SINCE {
            wl_output.done();
        }
        outputs.objects.insert(object.id(), object.downgrade());
    }
}

impl Dispatch<ZxdgOutputV1, Option<WeakOutput>> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _object: &ZxdgOutputV1,
        _request: zxdg_output_v1::Request,
        _output: &Option<WeakOutput>,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        // There is only `destroy`.
    }

    fn destroyed(_state: &mut Self, client: ClientId, object: &ZxdgOutputV1, output: &Option<WeakOutput>) {
        forget(object, client);
        if let Some(output) = output.as_ref().and_then(WeakOutput::upgrade) {
            xdg_outputs(&output).objects.remove(&object.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;

    use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
    use smithay::reexports::wayland_server::Display;

    use super::*;
    use crate::limits::MAX_LISTED_OBJECTS;
    use crate::state::ClientState;

    /// Objects of the client, in the order it makes them.
    const REGISTRY: u32 = 2;
    const WL_OUTPUT: u32 = 3;
    const MANAGER: u32 = 4;
    const XDG_OUTPUT: u32 = 5;

    /// Events of `zxdg_output_v1`.
    const POSITION: u32 = 0;
    const SIZE: u32 = 1;
    const XDG_DONE: u32 = 2;
    const NAME: u32 = 3;
    const DESCRIPTION: u32 = 4;
    /// Events of `wl_output`.
    const GEOMETRY: u32 = 0;
    const DONE: u32 = 2;

    /// A change of the output, the logical size it leads to and how often that is told.
    type Change = (fn(&mut Server), [i32; 2], usize);

    /// The sender, the opcode and the arguments.
    type Message = (u32, u32, Vec<u32>);

    struct Server {
        display: Display<State>,
        state: State,
        /// The output, from the first client on.
        output: Option<Output>,
    }

    struct TestClient {
        /// The client as the server sees it.
        client: Client,
        stream: UnixStream,
        /// Every message this client has read.
        read: Vec<Message>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            crate::tear_down(&mut self.display, &mut self.state);
        }
    }

    impl Server {
        fn new() -> Self {
            let display = Display::new().unwrap();
            let state = State::new(display.handle());
            Self { display, state, output: None }
        }

        /// How many objects are kept for the output.
        fn kept(&self) -> usize {
            xdg_outputs(self.output.as_ref().expect("a client")).objects.len()
        }

        /// A client that has bound the output and the manager, in these versions.
        fn connect(&mut self, output_version: u32, manager_version: u32) -> TestClient {
            let (stream, server) = UnixStream::pair().unwrap();
            stream.set_nonblocking(true).unwrap();
            let data = ClientState::new(&server);
            let server = self.state.insert_test_client(server, data);
            let mut client = TestClient { client: server, stream, read: Vec::new() };
            client.send(1, 1, &[REGISTRY]);
            let globals = self.dispatch(&mut client);
            client.bind(&globals, "wl_output", output_version, WL_OUTPUT);
            client.bind(&globals, "zxdg_output_manager_v1", manager_version, MANAGER);
            self.dispatch(&mut client);
            let bound: WlOutput =
                client.client.object_from_protocol_id(&self.display.handle(), WL_OUTPUT).expect("the wl_output");
            self.output = Output::from_resource(&bound);
            client
        }

        /// Has the requests handled, and returns what this client is told.
        fn dispatch(&mut self, client: &mut TestClient) -> Vec<Message> {
            // libwayland-server does not read everything at once.
            for _ in 0..4 {
                self.display.dispatch_clients(&mut self.state).unwrap();
                self.display.flush_clients().unwrap();
            }
            client.read()
        }
    }

    impl TestClient {
        fn send(&mut self, object: u32, opcode: u32, args: &[u32]) {
            let size = 8 + 4 * args.len() as u32;
            let words = [&[object, size << 16 | opcode], args].concat();
            let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_ne_bytes()).collect();
            // A client that was ended cannot be written to, which the test sees in what it reads.
            let _ = self.stream.write_all(&bytes);
        }

        fn bind(&mut self, globals: &[Message], interface: &str, version: u32, id: u32) {
            let mut bytes = [interface.as_bytes(), b"\0"].concat();
            let length = bytes.len() as u32;
            bytes.resize(bytes.len().next_multiple_of(4), 0);
            let words: Vec<u32> = bytes.chunks(4).map(|c| u32::from_ne_bytes(c.try_into().unwrap())).collect();
            let name = globals
                .iter()
                .find(|(object, _, args)| *object == REGISTRY && args[1] == length && args[2..].starts_with(&words))
                .unwrap_or_else(|| panic!("no global {interface}"))
                .2[0];
            self.send(REGISTRY, 0, &[&[name, length][..], &words, &[version, id]].concat());
        }

        fn get_xdg_output(&mut self, id: u32) {
            self.send(MANAGER, 1, &[id, WL_OUTPUT]);
        }

        fn destroy_xdg_output(&mut self, id: u32) {
            self.send(id, 0, &[]);
        }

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
            self.read.extend_from_slice(&messages);
            messages
        }

        /// The code of the error the client was disconnected with.
        fn error(&self) -> Option<u32> {
            self.read.iter().find(|(object, opcode, _)| (*object, *opcode) == (1, 0)).map(|(_, _, args)| args[1])
        }
    }

    /// The events of the xdg-output and `done` of the `wl_output`, without the arguments of strings.
    fn told(messages: &[Message]) -> Vec<Message> {
        messages
            .iter()
            .filter(|(object, opcode, _)| *object == XDG_OUTPUT || (*object, *opcode) == (WL_OUTPUT, DONE))
            .map(|(object, opcode, args)| {
                let is_string = *object == XDG_OUTPUT && matches!(*opcode, NAME | DESCRIPTION);
                (*object, *opcode, if is_string { Vec::new() } else { args.clone() })
            })
            .collect()
    }

    fn event(opcode: u32, args: &[i32]) -> Message {
        (XDG_OUTPUT, opcode, args.iter().map(|arg| *arg as u32).collect())
    }

    fn output_done() -> Message {
        (WL_OUTPUT, DONE, Vec::new())
    }

    /// The logical size the client was told last among these messages.
    fn size(messages: &[Message]) -> (i32, i32) {
        let (_, _, args) = messages
            .iter()
            .rfind(|(object, opcode, _)| (*object, *opcode) == (XDG_OUTPUT, SIZE))
            .expect("a logical size");
        (args[0] as i32, args[1] as i32)
    }

    #[test]
    fn a_new_xdg_output_is_told_the_output_as_it_is() {
        for version in [1, 2, 3] {
            let mut server = Server::new();
            server.state.set_output_size(1280, 800);
            server.state.set_output_scale(2.0);
            let mut client = server.connect(4, version);
            client.get_xdg_output(XDG_OUTPUT);
            let mut expected = vec![event(POSITION, &[0, 0]), event(SIZE, &[1280, 800])];
            if version >= 2 {
                expected.extend([event(NAME, &[]), event(DESCRIPTION, &[])]);
            }
            if version < 3 {
                expected.push(event(XDG_DONE, &[]));
            }
            expected.push(output_done());
            assert_eq!(told(&server.dispatch(&mut client)), expected, "version {version}");
        }
    }

    /// `wl_output` 1 has no `done`, which smithay sends it all the same for its own xdg-outputs.
    #[test]
    fn an_old_wl_output_is_not_sent_done() {
        for version in [1, 2, 3] {
            let mut server = Server::new();
            let mut client = server.connect(1, version);
            client.get_xdg_output(XDG_OUTPUT);
            let messages = server.dispatch(&mut client);
            assert_eq!(size(&messages), (1920, 1080));
            server.state.set_output_size(800, 600);
            // With a new scale the size is told twice.
            server.state.set_output_scale(1.5);
            let messages = [messages, server.dispatch(&mut client)].concat();
            assert_eq!(size(&messages), (800, 600));
            assert!(!told(&messages).contains(&output_done()), "version {version}");
        }
    }

    #[test]
    fn changes_of_size_and_scale_are_told_and_done() {
        for version in [1, 2, 3] {
            let mut server = Server::new();
            let mut client = server.connect(4, version);
            client.get_xdg_output(XDG_OUTPUT);
            server.dispatch(&mut client);
            // And how often: at a fractional scale and with a new scale once more, after the mode.
            let changes: [Change; 7] = [
                (|server| server.state.set_output_size(1280, 800), [1280, 800], 1),
                (|server| server.state.set_output_scale(1.5), [1280, 800], 2),
                (|server| server.state.set_output_size(1000, 650), [1000, 650], 2),
                (|server| server.state.set_output_size(1000, 650), [1000, 650], 0),
                (|server| server.state.set_output_scale(1.0), [1000, 650], 2),
                (|server| server.state.set_output_scale(2.0), [1000, 650], 2),
                (|server| server.state.set_output_size(1280, 800), [1280, 800], 1),
            ];
            for (change, size, times) in changes {
                change(&mut server);
                let mut expected = vec![event(SIZE, &size)];
                if version < 3 {
                    expected.push(event(XDG_DONE, &[]));
                }
                expected.push(output_done());
                assert_eq!(told(&server.dispatch(&mut client)), vec![expected; times].concat(), "version {version}");
            }
        }
    }

    #[test]
    fn the_logical_size_is_the_size_that_was_set() {
        let mut server = Server::new();
        let mut client = server.connect(4, 3);
        client.get_xdg_output(XDG_OUTPUT);
        server.dispatch(&mut client);
        let scales = [0.5, 0.75, 1.0, 1.25, 4.0 / 3.0, 1.5, 1.75, 2.0, 2.5, 3.0, 8.0];
        let scales = scales.into_iter().chain((121..=360).map(|parts| f64::from(parts) / 120.0));
        for scale in scales {
            server.state.set_output_scale(scale);
            for (width, height) in [(1920, 1080), (801, 601), (1367, 767), (1, 3)] {
                server.state.set_output_size(width, height);
                server.dispatch(&mut client);
                assert_eq!(size(&client.read), (width, height), "scale {scale}");
                // Nor one that is made now.
                client.get_xdg_output(XDG_OUTPUT + 1);
                client.destroy_xdg_output(XDG_OUTPUT + 1);
                let messages = server.dispatch(&mut client);
                let (_, _, args) = messages
                    .iter()
                    .find(|(object, opcode, _)| (*object, *opcode) == (XDG_OUTPUT + 1, SIZE))
                    .expect("a logical size");
                assert_eq!(args[..], [width as u32, height as u32], "scale {scale}");
            }
        }
        assert_eq!(client.error(), None);
    }

    #[test]
    fn geometry_is_sent_once() {
        for version in [1, 2, 3] {
            let mut server = Server::new();
            let mut client = server.connect(4, version);
            client.get_xdg_output(XDG_OUTPUT);
            server.dispatch(&mut client);
            for (width, scale) in [(800, 1.0), (800, 2.0), (1280, 2.0), (1280, 1.25), (640, 0.5)] {
                server.state.set_output_size(width, 600);
                server.state.set_output_scale(scale);
                server.dispatch(&mut client);
            }
            client.get_xdg_output(XDG_OUTPUT + 1);
            server.dispatch(&mut client);
            let geometry = |(object, opcode, _): &&Message| (*object, *opcode) == (WL_OUTPUT, GEOMETRY);
            assert_eq!(client.read.iter().filter(geometry).count(), 1, "version {version}");
        }
    }

    #[test]
    fn the_wl_output_can_be_released_before_the_xdg_output() {
        for version in [1, 2, 3] {
            let mut server = Server::new();
            let mut client = server.connect(4, version);
            client.get_xdg_output(XDG_OUTPUT);
            client.send(WL_OUTPUT, 0, &[]);
            server.dispatch(&mut client);
            server.state.set_output_size(800, 600);
            let messages = server.dispatch(&mut client);
            assert_eq!(size(&messages), (800, 600), "version {version}");
            assert!(!messages.iter().any(|(object, _, _)| *object == WL_OUTPUT));
            client.destroy_xdg_output(XDG_OUTPUT);
            server.dispatch(&mut client);
            server.state.set_output_size(640, 480);
            assert_eq!(server.dispatch(&mut client), []);
            assert_eq!(client.error(), None);
        }
    }

    #[test]
    fn the_xdg_output_can_be_destroyed_before_the_wl_output() {
        for version in [1, 2, 3] {
            let mut server = Server::new();
            let mut client = server.connect(4, version);
            client.get_xdg_output(XDG_OUTPUT);
            client.destroy_xdg_output(XDG_OUTPUT);
            server.dispatch(&mut client);
            server.state.set_output_size(800, 600);
            let messages = server.dispatch(&mut client);
            assert!(messages.iter().all(|(object, _, _)| *object == WL_OUTPUT), "{messages:?}");
            client.send(WL_OUTPUT, 0, &[]);
            server.dispatch(&mut client);
            server.state.set_output_size(640, 480);
            assert_eq!(server.dispatch(&mut client), []);
            assert_eq!(client.error(), None);
        }
    }

    #[test]
    fn a_client_with_too_many_xdg_outputs_is_disconnected() {
        let mut server = Server::new();
        let mut client = server.connect(4, 3);
        let mut other = server.connect(4, 3);
        // The wl_output counts as well.
        let most = MAX_LISTED_OBJECTS as u32 - 1;
        for first in (0..most).step_by(32) {
            for number in first..most.min(first + 32) {
                client.get_xdg_output(XDG_OUTPUT + number);
            }
            server.dispatch(&mut client);
        }
        assert_eq!(client.error(), None);
        client.get_xdg_output(XDG_OUTPUT + most);
        server.dispatch(&mut client);
        // wl_display.no_memory.
        assert_eq!(client.error(), Some(2));
        server.dispatch(&mut other);
        assert_eq!(server.kept(), 0);

        other.get_xdg_output(XDG_OUTPUT);
        assert_eq!(size(&server.dispatch(&mut other)), (1920, 1080));
        assert_eq!(other.error(), None);
    }

    #[test]
    fn nothing_is_kept_for_xdg_outputs_that_are_destroyed() {
        let mut server = Server::new();
        for _ in 0..3 {
            let mut client = server.connect(4, 3);
            // The list is the one that is told of changes.
            for number in 0..3 {
                client.get_xdg_output(XDG_OUTPUT + number);
            }
            server.dispatch(&mut client);
            assert_eq!(server.kept(), 3);
            // Not the first first: smithay removes only that one from its list.
            for number in [2, 0, 1] {
                client.destroy_xdg_output(XDG_OUTPUT + number);
            }
            server.dispatch(&mut client);
            assert_eq!(server.kept(), 0);
            // More than a client may have at once.
            for _ in 0..3 * MAX_LISTED_OBJECTS / 32 {
                for _ in 0..32 {
                    client.get_xdg_output(XDG_OUTPUT);
                    client.destroy_xdg_output(XDG_OUTPUT);
                }
                server.dispatch(&mut client);
            }
            assert_eq!(client.error(), None);
            assert_eq!(server.kept(), 0);
        }
    }

    #[test]
    fn nothing_is_kept_for_the_xdg_outputs_of_a_client_that_is_gone() {
        let mut server = Server::new();
        let mut staying = server.connect(4, 3);
        staying.get_xdg_output(XDG_OUTPUT);
        server.dispatch(&mut staying);
        for _ in 0..3 {
            let mut client = server.connect(4, 3);
            for number in 0..100 {
                client.get_xdg_output(XDG_OUTPUT + number);
            }
            server.dispatch(&mut client);
            assert_eq!(server.kept(), 101);
            drop(client);
            server.dispatch(&mut staying);
            assert_eq!(server.kept(), 1);
        }
    }

    /// Events of `wl_output` with a string.
    const OUTPUT_NAME: u32 = 4;
    const OUTPUT_DESCRIPTION: u32 = 5;

    #[test]
    fn every_xdg_output_is_told_of_a_change() {
        let mut server = Server::new();
        let mut clients = [server.connect(4, 3), server.connect(4, 2)];
        for client in &mut clients {
            for number in 0..3 {
                client.get_xdg_output(XDG_OUTPUT + number);
            }
            server.dispatch(client);
        }
        server.state.set_output_size(800, 600);
        for client in &mut clients {
            let messages = server.dispatch(client);
            for object in XDG_OUTPUT..XDG_OUTPUT + 3 {
                let told = messages.iter().any(|(sender, opcode, _)| (*sender, *opcode) == (object, SIZE));
                assert!(told, "object {object}: {messages:?}");
            }
        }
    }

    #[test]
    fn name_and_description_are_those_of_the_wl_output() {
        let mut server = Server::new();
        let mut client = server.connect(4, 3);
        client.get_xdg_output(XDG_OUTPUT);
        server.dispatch(&mut client);
        // What follows the string up to the next word can be anything.
        let string = |sender: u32, opcode: u32| {
            let message = client.read.iter().find(|message| (message.0, message.1) == (sender, opcode));
            let (length, words) = message.expect("a string").2.split_first().expect("a length");
            let bytes = words.iter().flat_map(|word| word.to_ne_bytes()).take(*length as usize);
            String::from_utf8(bytes.collect()).expect("UTF-8")
        };
        assert_eq!(string(XDG_OUTPUT, NAME), string(WL_OUTPUT, OUTPUT_NAME));
        assert_eq!(string(XDG_OUTPUT, DESCRIPTION), string(WL_OUTPUT, OUTPUT_DESCRIPTION));
    }

    /// `done` came with version 2 of `wl_output`.
    #[test]
    fn every_wl_output_that_knows_done_is_sent_it() {
        for output_version in [2, 3, 4] {
            let mut server = Server::new();
            let mut client = server.connect(output_version, 3);
            client.get_xdg_output(XDG_OUTPUT);
            assert!(told(&server.dispatch(&mut client)).contains(&output_done()), "version {output_version}");
        }
    }

    #[test]
    fn done_goes_to_the_wl_output_that_was_named() {
        const SECOND: u32 = XDG_OUTPUT;
        let mut server = Server::new();
        let mut client = server.connect(4, 3);
        let globals = client.read.clone();
        // One that has no `done`, and would not know what to make of it.
        client.bind(&globals, "wl_output", 1, SECOND);
        server.dispatch(&mut client);
        client.get_xdg_output(SECOND + 1);
        let messages = server.dispatch(&mut client);
        assert!(messages.iter().all(|(sender, _, _)| *sender != SECOND), "{messages:?}");
        assert!(messages.contains(&output_done()));
    }

    #[test]
    fn xdg_outputs_stay_when_their_manager_is_destroyed() {
        let mut server = Server::new();
        let mut client = server.connect(4, 3);
        client.get_xdg_output(XDG_OUTPUT);
        client.send(MANAGER, 0, &[]);
        server.dispatch(&mut client);
        server.state.set_output_size(800, 600);
        assert_eq!(size(&server.dispatch(&mut client)), (800, 600));
        assert_eq!(client.error(), None);
    }

    #[test]
    fn a_client_without_an_xdg_output_is_sent_done_once() {
        let mut server = Server::new();
        let mut with = server.connect(4, 3);
        let mut without = server.connect(4, 3);
        with.get_xdg_output(XDG_OUTPUT);
        server.dispatch(&mut with);
        server.state.set_output_scale(1.5);
        assert_eq!(told(&server.dispatch(&mut with)).iter().filter(|message| **message == output_done()).count(), 2);
        assert_eq!(told(&server.dispatch(&mut without)), [output_done()]);
    }

    /// As when a window moves to a screen with twice the pixels per length.
    #[test]
    fn a_change_that_leaves_the_mode_as_it_is_is_told() {
        for version in [1, 2, 3] {
            let mut server = Server::new();
            let mut client = server.connect(4, version);
            client.get_xdg_output(XDG_OUTPUT);
            server.dispatch(&mut client);
            server.state.set_output(960, 540, 2.0);
            assert_eq!(size(&server.dispatch(&mut client)), (960, 540), "version {version}");
        }
    }
}
