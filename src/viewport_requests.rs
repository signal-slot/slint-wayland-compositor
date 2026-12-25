//! Requests of `wp_viewport` objects that are checked before smithay sees them.
//!
//! The destination of a viewport is the size of its surface, and smithay 0.7.0 takes any that is
//! positive: a window of one pixel can be some two billion wide and high, and its item then takes
//! the pointer everywhere. A destination is cut down to [`MAX_SIZE`] in each direction below, and
//! everything else is forwarded. That is no error in the protocol, so the client is not told.
//!
//! The rest of the file is what `delegate_viewporter!` stands for, without that interface.

use smithay::reexports::wayland_protocols::wp::viewporter::server::{
    wp_viewport::{self, WpViewport},
    wp_viewporter::WpViewporter,
};
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle,
};
use smithay::wayland::viewporter::{ViewportState, ViewporterState};

use crate::state::State;
use crate::MAX_SIZE;

impl Dispatch<WpViewport, ViewportState> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        viewport: &WpViewport,
        mut request: wp_viewport::Request,
        data: &ViewportState,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        // What is not positive stays what it is: smithay unsets the destination for -1 by -1 and
        // posts the error for the others.
        if let wp_viewport::Request::SetDestination { width, height } = &mut request {
            (*width, *height) = ((*width).min(MAX_SIZE), (*height).min(MAX_SIZE));
        }
        <ViewportState as Dispatch<_, _, Self>>::request(state, client, viewport, request, data, display, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, viewport: &WpViewport, data: &ViewportState) {
        <ViewportState as Dispatch<_, _, Self>>::destroyed(state, client, viewport, data);
    }
}

// The rest of `delegate_viewporter!`.
delegate_global_dispatch!(State: [WpViewporter: ()] => ViewporterState);
delegate_dispatch!(State: [WpViewporter: ()] => ViewporterState);
