//! Sizes and positions in requests of xdg_shell that are checked before smithay sees them.
//!
//! smithay 0.7.0 makes sizes of what clients send without looking at the sign, and adds up what
//! is in an `xdg_positioner` without looking at the range. Debug builds panic over that, which
//! ends the compositor and with it every other client; in release builds the values wrap around.
//! The interfaces that is about are dispatched by hand below: what the protocol forbids is a
//! protocol error, what is only extreme is cut down, and everything else is forwarded. The rest
//! of the file is what `delegate_xdg_shell!` stands for, without these interfaces.
//!
//! Clients that ask for one configure after the other and answer none are ended here, too, and
//! those with too many toplevels and popups.
//!
//! `delegate_xdg_decoration!` is written out as well, because smithay does nothing about the
//! toplevel when its decoration object is destroyed.

use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::{
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
    zxdg_toplevel_decoration_v1::{self, ZxdgToplevelDecorationV1},
};
use smithay::reexports::wayland_protocols::xdg::shell::server::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::{self, XdgPositioner},
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource as _,
};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationManagerGlobalData, XdgDecorationState};
use smithay::wayland::shell::xdg::{
    ToplevelSurface, XdgPositionerUserData, XdgShellState, XdgShellSurfaceUserData, XdgSurfaceUserData,
    XdgWmBaseUserData,
};

use crate::limits::count_configures;
use crate::objects;
use crate::popups::post_error;
use crate::state::State;
use crate::MAX_SIZE;

/// Ends the client of a toplevel or a popup if too many configures wait for its answer.
///
/// This is only for requests of the client itself. Nobody looks when the UI is the reason for a
/// configure: a client that hangs must not be disconnected because its window is resized.
pub fn limit_configures(display: &DisplayHandle, surface: &WlSurface) {
    if let Err(message) = count_configures(surface) {
        post_error(display, surface, xdg_wm_base::Error::Unresponsive, message);
    }
}

/// Cuts a stretch that is not empty down to the part between `-MAX_SIZE` and `MAX_SIZE`, of
/// which at least one pixel is left. An empty or negative one stays what it is.
fn clip(position: &mut i32, length: &mut i32) {
    if *length > 0 {
        let end = position.saturating_add(*length);
        *position = (*position).clamp(-MAX_SIZE, MAX_SIZE - 1);
        *length = end.clamp(*position + 1, MAX_SIZE) - *position;
    }
}

/// Cuts down what a positioner is told, so that no sum of it gets anywhere near the end of an
/// `i32`. A size that is not allowed is still not allowed afterwards.
///
/// An anchor rectangle may be empty, but smithay takes that for an error as well: it gets one
/// pixel instead, which puts a popup at its right or bottom edge one pixel off.
fn limit(request: &mut xdg_positioner::Request) {
    use xdg_positioner::Request;
    match request {
        Request::SetSize { width, height } | Request::SetParentSize { parent_width: width, parent_height: height } => {
            *width = (*width).min(MAX_SIZE);
            *height = (*height).min(MAX_SIZE);
        }
        Request::SetAnchorRect { x, y, width, height } => {
            if *width >= 0 && *height >= 0 {
                (*width, *height) = ((*width).max(1), (*height).max(1));
            }
            clip(x, width);
            clip(y, height);
        }
        Request::SetOffset { x, y } => {
            *x = (*x).clamp(-MAX_SIZE, MAX_SIZE);
            *y = (*y).clamp(-MAX_SIZE, MAX_SIZE);
        }
        _ => {}
    }
}

impl Dispatch<XdgPositioner, XdgPositionerUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        positioner: &XdgPositioner,
        mut request: xdg_positioner::Request,
        data: &XdgPositionerUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        // The size and the anchor rectangle are checked by smithay.
        if let xdg_positioner::Request::SetParentSize { parent_width, parent_height } = request {
            if parent_width < 0 || parent_height < 0 {
                positioner.post_error(xdg_positioner::Error::InvalidInput, "the size of the parent is negative");
                return;
            }
        }
        limit(&mut request);
        <XdgShellState as Dispatch<_, _, Self>>::request(state, client, positioner, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, positioner: &XdgPositioner, data: &XdgPositionerUserData) {
        <XdgShellState as Dispatch<_, _, Self>>::destroyed(state, client, positioner, data);
    }
}

impl Dispatch<XdgSurface, XdgSurfaceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        surface: &XdgSurface,
        request: xdg_surface::Request,
        data: &XdgSurfaceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        // An extreme geometry needs no limit: it is cut down to what the surfaces cover, with sums
        // that cannot overflow, by `MeasuredWindow::geometry()` for a toplevel and by
        // `popup_geometry()` for a popup.
        if let xdg_surface::Request::SetWindowGeometry { width, height, .. } = request {
            if width <= 0 || height <= 0 {
                surface.post_error(xdg_surface::Error::InvalidSize, "the size of the window geometry is not positive");
                return;
            }
        }
        let makes_role =
            matches!(request, xdg_surface::Request::GetToplevel { .. } | xdg_surface::Request::GetPopup { .. });
        let is_gone = matches!(request, xdg_surface::Request::Destroy);
        <XdgShellState as Dispatch<_, _, Self>>::request(state, client, surface, request, data, display, data_init);
        // Not before, as smithay is what initializes the object. Where it makes none, it has ended the
        // client.
        if makes_role {
            objects::count_role(display, client, surface.id());
        }
        if is_gone {
            // Its popup went before it. Not from `refresh()`, which comes after the answers to the
            // other requests that were read along with this one, and not from `destroyed()`, as the
            // client may be going away then.
            state.return_keyboard_from_popup();
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, surface: &XdgSurface, data: &XdgSurfaceUserData) {
        <XdgShellState as Dispatch<_, _, Self>>::destroyed(state, client, surface, data);
    }
}

impl Dispatch<XdgToplevel, XdgShellSurfaceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        toplevel: &XdgToplevel,
        request: xdg_toplevel::Request,
        data: &XdgShellSurfaceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use xdg_toplevel::Request;
        if let Request::SetMinSize { width, height } | Request::SetMaxSize { width, height } = request {
            if width < 0 || height < 0 {
                toplevel.post_error(xdg_toplevel::Error::InvalidSize, "the minimum or maximum size is negative");
                return;
            }
        }
        // Most of these configures are sent later, with the answer of the UI or the second tick of
        // the timer.
        // Those the requests before led to are what is counted then.
        let leads_to_configure = matches!(
            request,
            Request::SetMaximized
                | Request::UnsetMaximized
                | Request::SetFullscreen { .. }
                | Request::UnsetFullscreen
                | Request::SetMinimized
        );
        <XdgShellState as Dispatch<_, _, Self>>::request(state, client, toplevel, request, data, display, data_init);
        if leads_to_configure {
            state.limit_configures_of_client(&toplevel.id());
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, toplevel: &XdgToplevel, data: &XdgShellSurfaceUserData) {
        objects::forget_role(toplevel, client.clone());
        <XdgShellState as Dispatch<_, _, Self>>::destroyed(state, client, toplevel, data);
    }
}

/// Forwards everything to smithay, and notes when a popup is gone.
impl Dispatch<XdgPopup, XdgShellSurfaceUserData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        popup: &XdgPopup,
        request: xdg_popup::Request,
        data: &XdgShellSurfaceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        <XdgShellState as Dispatch<_, _, Self>>::request(state, client, popup, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, popup: &XdgPopup, data: &XdgShellSurfaceUserData) {
        objects::forget_role(popup, client.clone());
        <XdgShellState as Dispatch<_, _, Self>>::destroyed(state, client, popup, data);
    }
}

impl Dispatch<ZxdgToplevelDecorationV1, ToplevelSurface> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        decoration: &ZxdgToplevelDecorationV1,
        request: zxdg_toplevel_decoration_v1::Request,
        toplevel: &ToplevelSurface,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let destroy = matches!(request, zxdg_toplevel_decoration_v1::Request::Destroy);
        <XdgDecorationState as Dispatch<_, _, Self>>::request(
            state, client, decoration, request, toplevel, display, data_init,
        );
        // Without the object nobody but the client decorates the toplevel.
        if destroy && toplevel.alive() {
            state.set_decoration_mode(toplevel.clone(), None);
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, decoration: &ZxdgToplevelDecorationV1, data: &ToplevelSurface) {
        <XdgDecorationState as Dispatch<_, _, Self>>::destroyed(state, client, decoration, data);
    }
}

// The rest of `delegate_xdg_shell!`.
delegate_global_dispatch!(State: [XdgWmBase: ()] => XdgShellState);
delegate_dispatch!(State: [XdgWmBase: XdgWmBaseUserData] => XdgShellState);

// The rest of `delegate_xdg_decoration!`.
delegate_global_dispatch!(State: [ZxdgDecorationManagerV1: XdgDecorationManagerGlobalData] => XdgDecorationState);
delegate_dispatch!(State: [ZxdgDecorationManagerV1: ()] => XdgDecorationState);
