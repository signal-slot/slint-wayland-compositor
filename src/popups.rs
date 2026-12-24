//! What a client has to fulfil for its popups: who may take the keyboard and the pointer with
//! one, and what can be the parent of one.

use smithay::input::Seat;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_wm_base::{Error, XdgWmBase};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource as _};
use smithay::wayland::compositor::{get_role, with_states};
use smithay::wayland::shell::xdg::{PopupSurface, XdgPopupSurfaceData, XDG_POPUP_ROLE};

use crate::activation::Activation;
use crate::state::State;

/// How many popups can be nested in each other. Smithay follows the parents of a popup again
/// and again, and takes its time for many of them.
const MAX_LEVELS: usize = 32;

/// Whether the client of a surface has the keyboard or the pointer, and so a reason to open a
/// menu, which takes the keyboard from whoever has it.
///
/// Neither is there after a tap on a touch screen if the press did not bring the keyboard, as the
/// pointer leaves with the finger. `State::grab()` therefore does not ask this about the client
/// of the active toplevel, nor about input methods, which never have the keyboard and whose
/// menus do not get it.
///
/// The serial the client names is no part of this. Smithay does not tell which presses and
/// keys a client got, and one that is not the last can be right: a submenu names what opened
/// its menu, and the user can be faster than the client.
pub fn has_input(seat: &Seat<State>, activation: &Activation, surface: &WlSurface) -> bool {
    let Some(client) = surface.client() else { return false };
    // The surface with the keyboard can be a popup that is gone already, whose client cannot
    // be looked up. That nobody has the keyboard is only known to smithay.
    let has_keyboard = activation.is_focused_client(&client.id())
        && seat.get_keyboard().is_some_and(|keyboard| keyboard.current_focus().is_some());
    has_keyboard
        || seat
            .get_pointer()
            .and_then(|pointer| pointer.current_focus())
            .is_some_and(|focus| focus.id().same_client_as(&surface.id()))
}

/// Checks a popup that was just made against all there are, itself included. If there is
/// something wrong with it, the client gets an error, which ends it, and the popup must not be
/// used.
///
/// Only new popups have to be checked, as nothing else gives a surface another parent. That none
/// of them has popups of its own yet is what keeps those from getting too deep, or into a circle,
/// afterwards.
pub fn check_new(display: &DisplayHandle, popup: &PopupSurface, all: &[PopupSurface]) -> bool {
    let surface = popup.wl_surface();
    let (error, message) = if all.iter().filter(|other| other.wl_surface() == surface).count() > 1 {
        (Error::Role, "the surface already is a popup")
    } else if all.iter().any(|other| other.get_parent_surface().as_ref() == Some(surface)) {
        (Error::InvalidPopupParent, "the surface already is the parent of a popup")
    } else if !is_within_levels(surface) {
        (Error::InvalidPopupParent, "too many popups are nested")
    } else {
        return true;
    };
    // Smithay has stored the parent, and would follow it until the client is gone.
    with_states(surface, |states| {
        if let Some(data) = states.data_map.get::<XdgPopupSurfaceData>() {
            data.lock().unwrap().parent = None;
        }
    });
    post_error(display, surface, error, message);
    false
}

/// Whether a popup and the popups it is in are not more than allowed.
fn is_within_levels(popup: &WlSurface) -> bool {
    let mut current = popup.clone();
    for _ in 0..MAX_LEVELS {
        let parent = with_states(&current, |states| {
            states.data_map.get::<XdgPopupSurfaceData>().and_then(|data| data.lock().unwrap().parent.clone())
        });
        match parent {
            Some(parent) if get_role(&parent) == Some(XDG_POPUP_ROLE) => current = parent,
            _ => return true,
        }
    }
    false
}

/// Ends the client of a surface with an error of `xdg_wm_base`. Smithay does not give away the
/// object the popup was made with, so it is one the client has.
pub fn post_error(display: &DisplayHandle, surface: &WlSurface, error: Error, message: &str) {
    let Some(client) = surface.client() else { return };
    let mut shell = None;
    let _ = display.backend_handle().with_all_objects_for(client.id(), |id| {
        if id.interface().name == XdgWmBase::interface().name {
            shell = Some(id);
        }
    });
    match shell.and_then(|id| XdgWmBase::from_id(display, id).ok()) {
        Some(shell) => shell.post_error(error, message),
        // The client may have destroyed it, although it must not.
        None => surface.post_error(error, message),
    }
}
