//! Clients that hand the focus to another toplevel (xdg_activation_v1). The client that has
//! the keyboard gets a token, which is passed on to whoever activates a toplevel with it: a
//! program it started, or another window of its own.

use std::time::{Duration, Instant};

use smithay::input::Seat;
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource as _};
use smithay::utils::{Serial, SERIAL_COUNTER};
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};

use crate::state::State;

/// How long a token can be used, and how long a toplevel that was activated with one has
/// until it shows something. Programs take seconds to start on slow boards.
const LIFETIME: Duration = Duration::from_secs(10);
/// How many tokens there are at most. A further one takes the place of the oldest.
const MAX_TOKENS: usize = 32;

pub struct Activation {
    /// Has the tokens that can still be used. Smithay keeps them until they are removed.
    tokens: XdgActivationState,
    /// The client that was last given the keyboard. It may have been taken away since.
    focused_client: Option<ClientId>,
    /// The toplevel that has the keyboard, itself or with a menu, and a serial from when it got
    /// it. The keyboard has been nowhere else since.
    focused_toplevel: Option<(u32, Serial)>,
    /// The toplevel a client activated with a token, and when, until `State` follows. The
    /// last request wins.
    requested: Option<(u32, Instant)>,
}

impl Activation {
    pub fn new(display_handle: &DisplayHandle) -> Self {
        Self {
            tokens: XdgActivationState::new::<State>(display_handle),
            focused_client: None,
            focused_toplevel: None,
            requested: None,
        }
    }

    /// Tells which client got the keyboard, and with which of its toplevels or a menu of it.
    pub fn focus_changed(&mut self, client: Option<ClientId>, toplevel: Option<u32>) {
        self.focused_client = client;
        if self.focused_toplevel.map(|(id, _)| id) != toplevel {
            // Not the serial of the enter: for a menu, that is one the client picked.
            self.focused_toplevel = toplevel.map(|id| (id, SERIAL_COUNTER.next_serial()));
        }
    }

    /// Tells that nobody has the keyboard anymore.
    pub fn focus_lost(&mut self) {
        self.focused_toplevel = None;
    }

    /// Whether this client was the last to get the keyboard.
    pub fn is_focused_client(&self, client: &ClientId) -> bool {
        self.focused_client.as_ref() == Some(client)
    }

    /// The toplevel that has the keyboard, itself or with a menu.
    pub fn focused_toplevel(&self) -> Option<u32> {
        self.focused_toplevel.map(|(id, _)| id)
    }

    /// The toplevel that is to be activated as soon as that is possible.
    pub fn requested(&self) -> Option<u32> {
        self.requested.map(|(id, _)| id)
    }

    /// Whether a request or the focus is still noted for the toplevel with this id.
    pub fn refers_to(&self, id: u32) -> bool {
        self.requested() == Some(id) || self.focused_toplevel() == Some(id)
    }

    #[cfg(test)]
    pub fn refer_to(&mut self, requested: Option<u32>, focused: Option<u32>) {
        self.requested = requested.map(|id| (id, Instant::now()));
        self.focused_toplevel = focused.map(|id| (id, SERIAL_COUNTER.next_serial()));
    }

    /// The request was followed, or the user has chosen another toplevel since.
    pub fn done(&mut self) {
        self.requested = None;
    }

    /// Forgets tokens nobody used and requests that could not be followed in time.
    pub fn forget_expired(&mut self) {
        self.tokens.retain_tokens(|_, data| data.timestamp.elapsed() < LIFETIME);
        self.requested = self.requested.filter(|(_, since)| since.elapsed() < LIFETIME);
    }

    /// Whether a client may hand over the focus: it has the keyboard, and refers to
    /// something that happened since it got it.
    ///
    /// The keyboard goes from a window to its menu and back with an enter each. What happened
    /// before the last of them still counts, as the client had the keyboard all along: a menu
    /// is often closed before the program is started that was picked in it with a click.
    fn is_valid(&self, data: &XdgActivationTokenData) -> bool {
        let Some((serial, seat)) = &data.serial else { return false };
        // There is no serial of the last enter while nobody has the keyboard.
        let Some(enter) = Seat::<State>::from_resource(seat)
            .and_then(|seat| seat.get_keyboard())
            .and_then(|keyboard| keyboard.last_enter())
        else {
            return false;
        };
        let has_focus = data.client_id.is_some() && data.client_id == self.focused_client;
        let since = self.focused_toplevel.map(|(_, since)| since.into());
        has_focus && is_recent((*serial).into(), SERIAL_COUNTER.next_serial().into(), enter.into(), since)
    }
}

/// Whether `serial` was handed out before `now`, and no earlier than the older of `enter` and
/// `since`.
///
/// Compares ages, as smithay's order of serials turns around once two are 2^31 apart, and a window
/// can keep the keyboard for longer than that: every motion of the pointer takes a serial.
fn is_recent(serial: u32, now: u32, enter: u32, since: Option<u32>) -> bool {
    let age = |serial| now.wrapping_sub(serial);
    let oldest = since.map_or(age(enter), |since| age(enter).max(age(since)));
    (1..=oldest).contains(&age(serial))
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation.tokens
    }

    /// Smithay sends the token to the client in any case. One that is not valid is not
    /// kept, so it is like one the client made up.
    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        if !self.activation.is_valid(&data) {
            return false;
        }
        self.activation.forget_expired();
        let tokens = &mut self.activation.tokens;
        while tokens.tokens().count() >= MAX_TOKENS {
            let oldest = tokens.tokens().min_by_key(|(_, data)| data.timestamp).map(|(token, _)| token.clone());
            oldest.map(|token| tokens.remove_token(&token));
        }
        true
    }

    /// Called for tokens that are kept only.
    fn request_activation(&mut self, token: XdgActivationToken, data: XdgActivationTokenData, surface: WlSurface) {
        self.activation.tokens.remove_token(&token);
        // follow_activation() configures the toplevel and the one that was active until then.
        self.limit_configures_of_client(&surface.id());
        if data.timestamp.elapsed() >= LIFETIME {
            return;
        }
        if let Some(id) = self.toplevel_of(&surface) {
            // One that is active already has nothing to wait for. Qt asks for this whenever it opens
            // a menu, and by the time that is closed, the user may have turned to another window.
            // It still is the last request, which takes the place of an earlier one.
            self.activation.requested = (!self.is_active_toplevel(id)).then(|| (id, Instant::now()));
        }
    }
}

smithay::delegate_xdg_activation!(State);

/// Tokens and requests that are too old. The protocol tests cannot make any old without waiting.
#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::net::UnixStream;

    use smithay::reexports::wayland_server::Display;
    use smithay::wayland::shell::xdg::XdgShellHandler as _;
    use wayland_client::globals::{registry_queue_init, GlobalListContents};
    use wayland_client::protocol::{wl_compositor, wl_registry, wl_surface};
    use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
    use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

    use super::*;
    use crate::state::ClientState;

    fn made(ago: Duration) -> XdgActivationTokenData {
        let timestamp = Instant::now().checked_sub(ago).expect("a machine that is up for that long");
        XdgActivationTokenData { timestamp, ..Default::default() }
    }

    /// A second more than allowed, and two less.
    const OLD: Duration = Duration::from_secs(11);
    const YOUNG: Duration = Duration::from_secs(8);

    /// Runs `run` with the data of something that was made `YOUNG` ago, again until it was over
    /// before that reached its lifetime: the library measures the age itself, so only then is it
    /// certain to have seen something young, however long the machine stood still.
    fn while_young<T>(mut run: impl FnMut(XdgActivationTokenData) -> T) -> T {
        assert!(YOUNG < LIFETIME, "nothing is young");
        loop {
            let data = made(YOUNG);
            let timestamp = data.timestamp;
            let seen = run(data);
            if timestamp.elapsed() < LIFETIME {
                return seen;
            }
        }
    }

    #[test]
    fn tokens_and_requests_are_forgotten_after_their_lifetime() {
        let display = Display::<State>::new().unwrap();
        let mut activation = State::new(display.handle()).activation;
        let old = activation.tokens.create_external_token(made(OLD)).0.clone();
        activation.requested = Some((1, made(OLD).timestamp));
        activation.forget_expired();
        assert_eq!(activation.requested(), None);
        assert!(activation.tokens.data_for_token(&old).is_none());

        let (young_is_kept, requested) = while_young(|data| {
            let young = activation.tokens.create_external_token(data.clone()).0.clone();
            activation.requested = Some((1, data.timestamp));
            activation.forget_expired();
            (activation.tokens.data_for_token(&young).is_some(), activation.requested())
        });
        assert!(young_is_kept);
        assert_eq!(requested, Some(1));
    }

    /// The client of the test below, which has nothing to do with what it is told.
    struct Window;

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Window {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    delegate_noop!(Window: ignore wl_compositor::WlCompositor);
    delegate_noop!(Window: ignore wl_surface::WlSurface);
    delegate_noop!(Window: ignore xdg_wm_base::XdgWmBase);
    delegate_noop!(Window: ignore xdg_surface::XdgSurface);
    delegate_noop!(Window: ignore xdg_toplevel::XdgToplevel);

    /// Makes toplevels, and returns the connection, which has to stay open.
    pub fn open_windows(stream: UnixStream, count: usize) -> Connection {
        let connection = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<Window>(&connection).unwrap();
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=1, ()).unwrap();
        let shell: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).unwrap();
        for _ in 0..count {
            let surface = compositor.create_surface(&qh, ());
            shell.get_xdg_surface(&surface, &qh, ()).get_toplevel(&qh, ());
        }
        queue.roundtrip(&mut Window).unwrap();
        connection
    }

    #[test]
    fn serials_are_compared_by_their_age() {
        // Wherever the counter is, also just after it has started over.
        for now in [5, 1 << 30, 1 << 31, u32::MAX] {
            let before = |age: u32| now.wrapping_sub(age);
            for age in [1, 1 << 30, 1 << 31, 3 << 30] {
                // The keyboard has been here all that time, with an enter from then on or since.
                assert!(is_recent(before(1), now, before(age), None), "{now} {age}");
                assert!(is_recent(before(age), now, before(age), None), "{now} {age}");
                assert!(is_recent(before(age), now, before(1), Some(before(age))), "{now} {age}");
                // Older than the focus.
                assert!(!is_recent(before(age + 1), now, before(age), Some(before(age))), "{now} {age}");
            }
            // Not handed out yet.
            for ahead in [0, 1, 1000] {
                assert!(!is_recent(now.wrapping_add(ahead), now, before(1000), Some(before(2000))), "{now} {ahead}");
            }
        }
    }

    /// The token itself is too old when it is used, which `forget_expired()` may not have seen:
    /// nothing calls it while a compositor has nothing to do.
    #[test]
    fn a_token_that_is_too_old_activates_nothing() {
        let mut display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        let (ours, theirs) = UnixStream::pair().unwrap();
        state.insert_test_client(ours, ClientState::default());

        let client = std::thread::spawn(move || open_windows(theirs, 1));
        // No deadline: how long this takes is up to the machine. A client that fails ends its
        // thread, too, and join() tells.
        while !client.is_finished() {
            display.dispatch_clients(&mut state).unwrap();
            display.flush_clients().unwrap();
            std::thread::sleep(Duration::from_millis(1));
        }
        let _connection = client.join().unwrap();
        let surface = state.xdg_shell_state().toplevel_surfaces()[0].wl_surface().clone();

        let window = state.toplevel_of(&surface);
        assert!(window.is_some());
        let token = || XdgActivationToken::from(String::new());

        state.request_activation(token(), made(OLD), surface.clone());
        assert_eq!(state.activation.requested(), None);
        let requested = while_young(|data| {
            state.request_activation(token(), data, surface.clone());
            state.activation.requested()
        });
        assert_eq!(requested, window);
        drop(surface);
        crate::tear_down(&mut display, &mut state);
    }
}
