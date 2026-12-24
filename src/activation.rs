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

    /// The toplevel that is to be activated as soon as that is possible.
    pub fn requested(&self) -> Option<u32> {
        self.requested.map(|(id, _)| id)
    }

    /// The request was followed.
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
        let is_recent = serial.is_no_older_than(&enter)
            || self.focused_toplevel.is_some_and(|(_, since)| serial.is_no_older_than(&since));
        has_focus && is_recent && *serial < SERIAL_COUNTER.next_serial()
    }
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
            self.activation.requested = Some((id, Instant::now()));
        }
    }
}

smithay::delegate_xdg_activation!(State);
