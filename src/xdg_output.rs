//! xdg-output, which tells clients the logical position and size of the output. GTK 4.14 takes the
//! scale of an output for 1 without it, and draws blurred cursors on a scaled one.
//!
//! The dispatch is what `delegate_output!` has for xdg-output, with a limit on the objects: smithay
//! 0.7.0 searches all `zxdg_output_v1` of all clients when one is removed, so they count towards
//! those `crate::objects` limits. Managers are in no list and are not counted.
//!
//! smithay works the logical size out of the mode, which is `State::update_output()`'s size times
//! the scale, rounded to whole pixels, divided by the scale again and rounded. From a scale of 1 on
//! that is the size that was set. Below, it can be up to half of `1 / scale` off, which rounds to
//! one logical pixel: at a scale of 0.5 a width of 801 is told as 802.

use smithay::reexports::wayland_protocols::xdg::xdg_output::zv1::server::{
    zxdg_output_manager_v1::{self, ZxdgOutputManagerV1},
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};
use smithay::wayland::output::{OutputManagerState, XdgOutputUserData};

use super::{count, forget};
use crate::state::State;

/// Offers `zxdg_output_manager_v1` to the clients of a display. The global stays for good.
// Only tests call this so far: xdg-output-connect removes the mark when it offers the global.
#[cfg_attr(not(test), expect(dead_code))]
pub fn create_global(display: &DisplayHandle) {
    OutputManagerState::new_with_xdg_output::<State>(display);
}

impl GlobalDispatch<ZxdgOutputManagerV1, ()> for State {
    fn bind(
        state: &mut Self,
        display: &DisplayHandle,
        client: &Client,
        manager: New<ZxdgOutputManagerV1>,
        data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        <OutputManagerState as GlobalDispatch<_, _, Self>>::bind(state, display, client, manager, data, data_init);
    }
}

impl Dispatch<ZxdgOutputManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        manager: &ZxdgOutputManagerV1,
        request: zxdg_output_manager_v1::Request,
        data: &(),
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let makes_object = matches!(request, zxdg_output_manager_v1::Request::GetXdgOutput { .. });
        <OutputManagerState as Dispatch<_, _, Self>>::request(
            state, client, manager, request, data, display, data_init,
        );
        // Not before, as smithay is what initializes the object.
        if makes_object {
            count(display, client, manager.id());
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, manager: &ZxdgOutputManagerV1, data: &()) {
        <OutputManagerState as Dispatch<_, _, Self>>::destroyed(state, client, manager, data);
    }
}

impl Dispatch<ZxdgOutputV1, XdgOutputUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        output: &ZxdgOutputV1,
        request: zxdg_output_v1::Request,
        data: &XdgOutputUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        <OutputManagerState as Dispatch<_, _, Self>>::request(state, client, output, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, output: &ZxdgOutputV1, data: &XdgOutputUserData) {
        forget(output, client.clone());
        <OutputManagerState as Dispatch<_, _, Self>>::destroyed(state, client, output, data);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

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

    /// The sender, the opcode and the arguments.
    type Message = (u32, u32, Vec<u32>);

    struct Server {
        display: Display<State>,
        state: State,
    }

    struct TestClient {
        stream: UnixStream,
        /// Every message this client has read.
        read: Vec<Message>,
    }

    impl Server {
        fn new() -> Self {
            let display = Display::new().unwrap();
            let state = State::new(display.handle());
            create_global(&display.handle());
            Self { display, state }
        }

        /// A client that has bound the output and the manager, in these versions.
        fn connect(&mut self, output_version: u32, manager_version: u32) -> TestClient {
            let (stream, server) = UnixStream::pair().unwrap();
            stream.set_nonblocking(true).unwrap();
            let data = Arc::new(ClientState::new(&server));
            self.display.handle().insert_client(server, data).unwrap();
            let mut client = TestClient { stream, read: Vec::new() };
            client.send(1, 1, &[REGISTRY]);
            let globals = self.dispatch(&mut client);
            client.bind(&globals, "wl_output", output_version, WL_OUTPUT);
            client.bind(&globals, "zxdg_output_manager_v1", manager_version, MANAGER);
            self.dispatch(&mut client);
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

    #[test]
    fn changes_of_size_and_scale_are_told_and_done() {
        for version in [1, 2, 3] {
            let mut server = Server::new();
            let mut client = server.connect(4, version);
            client.get_xdg_output(XDG_OUTPUT);
            server.dispatch(&mut client);
            let changes: [fn(&mut State); 3] = [
                |state| state.set_output_size(1280, 800),
                |state| state.set_output_scale(1.5),
                |state| state.set_output_scale(1.0),
            ];
            for change in changes {
                change(&mut server.state);
                let mut expected = vec![event(SIZE, &[1280, 800])];
                if version < 3 {
                    expected.push(event(XDG_DONE, &[]));
                }
                expected.push(output_done());
                assert_eq!(told(&server.dispatch(&mut client)), expected, "version {version}");
            }
        }
    }

    #[test]
    fn the_logical_size_is_the_size_that_was_set() {
        let mut server = Server::new();
        let mut client = server.connect(4, 3);
        client.get_xdg_output(XDG_OUTPUT);
        server.dispatch(&mut client);
        let scales = [1.0, 1.25, 4.0 / 3.0, 1.5, 1.75, 2.0, 2.5, 3.0, 8.0];
        let scales = scales.into_iter().chain((121..=360).map(|parts| f64::from(parts) / 120.0));
        for scale in scales {
            server.state.set_output_scale(scale);
            for (width, height) in [(1920, 1080), (801, 601), (1367, 767), (1, 3)] {
                server.state.set_output_size(width, height);
                server.dispatch(&mut client);
                // Nothing is told when nothing changes, so what was told last counts.
                assert_eq!(size(&client.read), (width, height), "scale {scale}");
            }
        }
        assert_eq!(client.error(), None);
    }

    /// See the comment of the module.
    #[test]
    fn below_a_scale_of_one_the_logical_size_can_be_a_pixel_off() {
        let mut server = Server::new();
        let mut client = server.connect(4, 3);
        client.get_xdg_output(XDG_OUTPUT);
        server.dispatch(&mut client);
        for (scale, set, told) in [(0.5, (800, 601), (800, 602)), (0.75, (801, 2), (801, 3))] {
            server.state.set_output_scale(scale);
            server.state.set_output_size(set.0, set.1);
            assert_eq!(size(&server.dispatch(&mut client)), told, "scale {scale}");
        }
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

        other.get_xdg_output(XDG_OUTPUT);
        assert_eq!(size(&server.dispatch(&mut other)), (1920, 1080));
        assert_eq!(other.error(), None);
    }

    #[test]
    fn xdg_outputs_that_are_destroyed_do_not_count() {
        let mut server = Server::new();
        let mut client = server.connect(4, 3);
        for _ in 0..3 * MAX_LISTED_OBJECTS / 32 {
            for _ in 0..32 {
                client.get_xdg_output(XDG_OUTPUT);
                client.destroy_xdg_output(XDG_OUTPUT);
            }
            server.dispatch(&mut client);
        }
        assert_eq!(client.error(), None);
        client.get_xdg_output(XDG_OUTPUT);
        assert_eq!(size(&server.dispatch(&mut client)), (1920, 1080));
    }
}
