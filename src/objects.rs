//! Counts the objects of a client that smithay keeps in lists.
//!
//! smithay 0.7.0 has lists of the surfaces, seats, pointers, keyboards, touches and outputs of
//! all clients, and searches a whole list for each object that is to be removed. When a client
//! leaves with n of them, that takes n times as many steps as all clients have objects in that list,
//! and nobody else is served meanwhile. Whoever has far more than a proper client is therefore
//! disconnected, `crate::limits` has the number. The surfaces are spread over several lists, see
//! `State::use_list_of()`.
//!
//! Toplevels and popups have a number of their own. smithay lists and searches them as well, and so
//! does `State`, but `crate::xdg_requests` counts them: any number can be made for one surface, or
//! outlive theirs, so that the number of surfaces does not bound them.
//!
//! Surfaces are counted by `State::new_surface()` and `crate::requests`. The other interfaces
//! are dispatched by hand below, which is what `delegate_seat!` and `delegate_output!` stand
//! for. What that has for xdg-output is replaced by [`xdg_output`], which counts its objects here
//! as well.

use std::sync::atomic::{AtomicUsize, Ordering};

use smithay::input::SeatState;
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::{
    wl_keyboard::{self, WlKeyboard},
    wl_output::{self, WlOutput},
    wl_pointer::{self, WlPointer},
    wl_seat::{self, WlSeat},
    wl_touch::{self, WlTouch},
};
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};
use smithay::wayland::output::{OutputManagerState, OutputUserData, WlOutputData};
use smithay::wayland::seat::{KeyboardUserData, PointerUserData, SeatGlobalData, SeatUserData, TouchUserData};

use crate::limits::{count_sent_descriptor, end_client_of, identify, MAX_LISTED_OBJECTS, MAX_ROLES};
use crate::state::{ClientState, State};

#[path = "xdg_output.rs"]
pub mod xdg_output;

/// How many objects in smithay's lists a client has.
#[derive(Default)]
pub struct Objects {
    listed: AtomicUsize,
    /// Toplevels and popups.
    roles: AtomicUsize,
}

/// Counts an object a client has just made, and ends the client if that is one too many. The
/// object has to be initialized. `object` is that or any other one of the client.
pub fn count(display: &DisplayHandle, client: &Client, object: ObjectId) {
    let Some(state) = client.get_data::<ClientState>() else { return };
    if state.objects.listed.fetch_add(1, Ordering::Relaxed) >= MAX_LISTED_OBJECTS {
        end_client_of(display, object, "too many surfaces, outputs and objects of seats");
    }
}

/// The same for a toplevel or a popup.
pub fn count_role(display: &DisplayHandle, client: &Client, object: ObjectId) {
    let Some(state) = client.get_data::<ClientState>() else { return };
    if state.objects.roles.fetch_add(1, Ordering::Relaxed) >= MAX_ROLES {
        end_client_of(display, object, "too many toplevels and popups");
    }
}

/// Counts an object that is gone. If its client is gone as well, so is the count.
pub fn forget(resource: &impl Resource, client: ClientId) {
    count_down(resource, client, |objects| &objects.listed);
}

/// The same for a toplevel or a popup.
pub fn forget_role(resource: &impl Resource, client: ClientId) {
    count_down(resource, client, |objects| &objects.roles);
}

fn count_down(resource: &impl Resource, client: ClientId, count: fn(&Objects) -> &AtomicUsize) {
    let data = resource.handle().upgrade().and_then(|handle| handle.get_client_data(client).ok());
    if let Some(state) = data.as_ref().and_then(|data| (**data).downcast_ref::<ClientState>()) {
        count(&state.objects).fetch_sub(1, Ordering::Relaxed);
    }
}

impl GlobalDispatch<WlSeat, SeatGlobalData<State>> for State {
    fn bind(
        state: &mut Self,
        display: &DisplayHandle,
        client: &Client,
        seat: New<WlSeat>,
        data: &SeatGlobalData<State>,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let (seat, id) = identify(seat, data_init);
        <SeatState<State> as GlobalDispatch<_, _, Self>>::bind(state, display, client, seat, data, data_init);
        count(display, client, id);
    }
}

impl Dispatch<WlSeat, SeatUserData<State>> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        seat: &WlSeat,
        request: wl_seat::Request,
        data: &SeatUserData<State>,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        use wl_seat::Request;
        let makes_object =
            matches!(request, Request::GetPointer { .. } | Request::GetKeyboard { .. } | Request::GetTouch { .. });
        let makes_keyboard = matches!(request, Request::GetKeyboard { .. });
        let mut new_pointer = None;
        let request = match request {
            Request::GetPointer { id } => {
                state.release_pointer_of(client);
                let (id, pointer) = identify(id, data_init);
                new_pointer = Some(pointer);
                Request::GetPointer { id }
            }
            other => other,
        };
        <SeatState<State> as Dispatch<_, _, Self>>::request(state, client, seat, request, data, display, data_init);
        // Not before, as smithay is what initializes the object.
        if makes_object {
            count(display, client, seat.id());
        }
        // smithay has sent it the keymap.
        if makes_keyboard {
            count_sent_descriptor(display, client, seat);
        }
        // smithay tells a new keyboard that it has the focus, but not a new pointer.
        let pointer = new_pointer.and_then(|id| WlPointer::from_id(display, id).ok());
        if let (Some(pointer), Some((surface, position, serial))) = (pointer, state.pointer_on(client)) {
            pointer.enter(serial.into(), &surface, position.x, position.y);
            if pointer.version() >= wl_pointer::EVT_FRAME_SINCE {
                pointer.frame();
            }
        }
    }

    fn destroyed(state: &mut Self, client: ClientId, seat: &WlSeat, data: &SeatUserData<State>) {
        forget(seat, client.clone());
        <SeatState<State> as Dispatch<_, _, Self>>::destroyed(state, client, seat, data);
    }
}

impl GlobalDispatch<WlOutput, WlOutputData> for State {
    fn bind(
        state: &mut Self,
        display: &DisplayHandle,
        client: &Client,
        output: New<WlOutput>,
        data: &WlOutputData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let (output, id) = identify(output, data_init);
        <OutputManagerState as GlobalDispatch<_, _, Self>>::bind(state, display, client, output, data, data_init);
        count(display, client, id);
    }
}

/// Forwards everything to smithay, and notes when an object is gone.
macro_rules! forget_destroyed {
    ($interface:ty, $request:ty, $data:ty => $smithay:ty) => {
        impl Dispatch<$interface, $data> for State {
            fn request(
                state: &mut Self,
                client: &Client,
                object: &$interface,
                request: $request,
                data: &$data,
                display: &DisplayHandle,
                data_init: &mut DataInit<'_, Self>,
            ) {
                <$smithay as Dispatch<_, _, Self>>::request(state, client, object, request, data, display, data_init);
            }

            fn destroyed(state: &mut Self, client: ClientId, object: &$interface, data: &$data) {
                forget(object, client.clone());
                <$smithay as Dispatch<_, _, Self>>::destroyed(state, client, object, data);
            }
        }
    };
}

forget_destroyed!(WlPointer, wl_pointer::Request, PointerUserData<State> => SeatState<State>);
forget_destroyed!(WlKeyboard, wl_keyboard::Request, KeyboardUserData<State> => SeatState<State>);
forget_destroyed!(WlTouch, wl_touch::Request, TouchUserData<State> => SeatState<State>);
forget_destroyed!(WlOutput, wl_output::Request, OutputUserData => OutputManagerState);
