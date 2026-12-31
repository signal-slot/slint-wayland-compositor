//! What a client has to fulfil for its popups: who may take the keyboard and the pointer with
//! one, and what can be the parent of one.

use std::collections::HashMap;

use smithay::desktop::PopupManager;
use smithay::input::pointer::PointerHandle;
use smithay::input::Seat;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_wm_base::{Error, XdgWmBase};
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource as _};
use smithay::wayland::compositor::{get_role, with_states};
use smithay::wayland::shell::xdg::{PopupSurface, XdgPopupSurfaceData, XDG_POPUP_ROLE};

use crate::activation::Activation;
use crate::popup_grab::PointerGrabOfPopup;
use crate::state::State;

/// How many popups can be nested in each other. Smithay follows the parents of a popup again
/// and again, and takes its time for many of them.
const MAX_LEVELS: usize = 32;

/// The client that has the pointer and was used with it since it came, and since a window of another
/// client was activated: something was pressed or dropped there. One the pointer only passes over,
/// or still rests on after the user has turned to another window, has no reason to open a menu.
#[derive(Default)]
pub struct UsedWithPointer(Option<ClientId>);

impl UsedWithPointer {
    /// A button went down on this surface, or something was dropped on it.
    pub fn used(&mut self, surface: Option<&WlSurface>) {
        self.0 = surface.and_then(|surface| surface.client()).map(|client| client.id());
    }

    /// The pointer was moved, maybe away from the client. All its surfaces are the same here, and
    /// so is everything as long as a menu of it is open: on the way from one menu to the next the
    /// pointer can be outside of both. Not to be called by a grab of the pointer.
    pub fn moved(&mut self, pointer: &PointerHandle<State>) {
        let client = |surface: WlSurface| surface.client().map(|client| client.id());
        if self.0.is_none() || pointer.current_focus().and_then(client) == self.0 {
            return;
        }
        let menu = pointer.with_grab(|_, grab| grab.downcast_ref::<PointerGrabOfPopup>()?.open_menu()).flatten();
        if menu.and_then(|menu| menu.current_grab()).and_then(client) != self.0 {
            self.0 = None;
        }
    }

    /// The toplevel of this surface was activated. What another client was used for before does not
    /// count anymore: a menu of it that is open is closed for the same reason. Not to be called for
    /// a toplevel of an input method, which is not what the user turns to.
    pub fn activated(&mut self, surface: &WlSurface) {
        if !self.is_client_of(surface) {
            self.0 = None;
        }
    }

    fn is_client_of(&self, surface: &WlSurface) -> bool {
        self.0.is_some() && self.0 == surface.client().map(|client| client.id())
    }
}

/// Whether the client of a surface has the keyboard, or the pointer and was used with it, and so
/// a reason to open a menu, which takes the keyboard from whoever has it.
///
/// Neither may be there on a touch screen if the press did not bring the keyboard, as the pointer
/// leaves with the finger. `ShellSurfaceItem` tells that at once after a finger that dragged,
/// moved or resized something, and after a tap 500 ms later, unless another tap on the same item
/// takes the place of that leave or another pointer event or the wheel comes first. `State::grab()`
/// therefore does not ask this about the client of the active toplevel, nor about input methods,
/// which never have the keyboard and whose menus do not get it.
///
/// The serial the client names is no part of this. Smithay does not tell which presses and
/// keys a client got, and one that is not the last can be right: a submenu names what opened
/// its menu, and the user can be faster than the client.
pub fn has_input(seat: &Seat<State>, activation: &Activation, used: &UsedWithPointer, surface: &WlSurface) -> bool {
    let Some(client) = surface.client() else { return false };
    // The surface with the keyboard can be a popup that is gone already, whose client cannot
    // be looked up. That nobody has the keyboard is only known to smithay.
    let has_keyboard = activation.is_focused_client(&client.id())
        && seat.get_keyboard().is_some_and(|keyboard| keyboard.current_focus().is_some());
    let has_pointer = || {
        let focus = seat.get_pointer().and_then(|pointer| pointer.current_focus());
        focus.is_some_and(|focus| focus.id().same_client_as(&surface.id()))
    };
    has_keyboard || (used.is_client_of(surface) && has_pointer())
}

/// Which surfaces are popups, and which are the parent of one: what smithay has in its list of
/// popups and in the data of their surfaces, without going through all of them for every new one.
///
/// It has only the ids of surfaces. They keep nothing alive, no surface gets that of another one
/// again, and they can still be told apart when the objects of a client that left are destroyed, in
/// whatever order. An entry goes with the `xdg_popup` it is about, which outlives its surface if the
/// client destroys that first.
#[derive(Default)]
pub struct KnownPopups {
    /// By their surface.
    popups: HashMap<ObjectId, KnownPopup>,
    /// How many popups have this surface as their parent, which need not be a popup or exist.
    children: HashMap<ObjectId, usize>,
}

#[derive(Default)]
struct KnownPopup {
    /// How many `xdg_popup` the surface has. More than one ends the client.
    objects: usize,
    parent: Option<ObjectId>,
}

impl KnownPopups {
    fn add(&mut self, popup: &PopupSurface) {
        let surface = popup.wl_surface().id();
        self.popups.entry(surface.clone()).or_default().objects += 1;
        self.set_parent(&surface, popup.get_parent_surface().map(|parent| parent.id()));
    }

    /// An `xdg_popup` is destroyed, by its client or with it. To be called for each that
    /// `check_new()` was, also if it was refused. Smithay forgets the parent then as well.
    pub fn remove(&mut self, popup: &PopupSurface) {
        let surface = popup.wl_surface().id();
        self.set_parent(&surface, None);
        if let Some(known) = self.popups.get_mut(&surface) {
            known.objects -= 1;
            if known.objects == 0 {
                self.popups.remove(&surface);
            }
        }
    }

    fn set_parent(&mut self, surface: &ObjectId, parent: Option<ObjectId>) {
        let Some(known) = self.popups.get_mut(surface) else { return };
        if let Some(parent) = &parent {
            *self.children.entry(parent.clone()).or_default() += 1;
        }
        let Some(before) = std::mem::replace(&mut known.parent, parent) else { return };
        if let Some(count) = self.children.get_mut(&before) {
            *count -= 1;
            if *count == 0 {
                self.children.remove(&before);
            }
        }
    }

    fn is_popup_twice(&self, surface: &WlSurface) -> bool {
        self.popups.get(&surface.id()).is_some_and(|known| known.objects > 1)
    }

    fn is_parent(&self, surface: &WlSurface) -> bool {
        self.children.contains_key(&surface.id())
    }
}

/// Checks a popup that was just made against all there are, itself included. If there is
/// something wrong with it, the client gets an error, which ends it, and the popup must not be
/// used.
///
/// Only new popups have to be checked, as nothing else gives a surface another parent. That none
/// of them has popups of its own yet is what keeps those from getting too deep, or into a circle,
/// afterwards.
pub fn check_new(display: &DisplayHandle, popup: &PopupSurface, known: &mut KnownPopups) -> bool {
    known.add(popup);
    let surface = popup.wl_surface();
    let (error, message) = if known.is_popup_twice(surface) {
        (Error::Role, "the surface already is a popup")
    } else if known.is_parent(surface) {
        (Error::InvalidPopupParent, "the surface already is the parent of a popup")
    } else if !is_within_levels(surface) {
        (Error::InvalidPopupParent, "too many popups are nested")
    } else {
        return true;
    };
    // Smithay has stored the parent, and would follow it until the client is gone.
    known.set_parent(&surface.id(), None);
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
        match popup_around(&current) {
            Some(parent) => current = parent,
            None => return true,
        }
    }
    false
}

/// The popup another one is in, if it is not one of a toplevel.
fn popup_around(popup: &WlSurface) -> Option<WlSurface> {
    let parent = with_states(popup, |states| {
        states.data_map.get::<XdgPopupSurfaceData>().and_then(|data| data.lock().unwrap().parent.clone())
    });
    parent.filter(|parent| get_role(parent) == Some(XDG_POPUP_ROLE))
}

/// Whether a popup is in one that was closed, on whatever level. Its client was told, but may
/// not know yet, or not care.
///
/// Smithay itself only looks for that while another popup has a grab. `PopupManager` forgets a
/// popup when it is closed, and knows all others.
pub fn is_in_closed(popups: &PopupManager, popup: &WlSurface) -> bool {
    std::iter::successors(popup_around(popup), popup_around).any(|parent| popups.find_popup(&parent).is_none())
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
