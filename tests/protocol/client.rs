//! A Wayland client for the tests. It lives on a thread of its own, does what the test
//! tells it to and writes down what the compositor tells it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use wayland_client::backend::WaylandError;
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source,
    wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_subcompositor,
    wl_subsurface, wl_surface, wl_touch,
};
use wayland_client::{
    delegate_noop, event_created_child, Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::wp::idle_inhibit::zv1::client::{zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1};
use wayland_protocols::wp::presentation_time::client::{wp_presentation, wp_presentation_feedback};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1 as primary_manager, zwp_primary_selection_device_v1 as primary_device,
    zwp_primary_selection_offer_v1 as primary_offer, zwp_primary_selection_source_v1 as primary_source,
};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1;
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3 as text_input_manager, zwp_text_input_v3 as text_input,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_keyboard_grab_v2 as input_method_grab, zwp_input_method_manager_v2 as input_method_manager,
    zwp_input_method_v2 as input_method, zwp_input_popup_surface_v2 as input_popup,
};

#[derive(Clone, Debug, PartialEq)]
pub enum PointerEvent {
    Enter(f64, f64),
    Leave,
    Motion(f64, f64),
    Button(u32, bool),
    /// Axis (0 is vertical) and distance.
    Axis(u32, f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyboardEvent {
    /// Key code and whether it was pressed.
    Key(u32, bool),
    /// The modifiers that are depressed, latched and locked, and the layout.
    Modifiers(u32, u32, u32, u32),
}

/// What the compositor told the client.
#[derive(Default, Debug)]
pub struct Log {
    /// The interfaces of the globals the client was offered.
    pub globals: Vec<String>,
    /// Size and states of every configure of the toplevel.
    pub configures: Vec<(i32, i32, Vec<u32>)>,
    /// Every `configure_bounds` of the toplevel: how many configures had arrived before it,
    /// and the bounds.
    pub bounds: Vec<(usize, i32, i32)>,
    pub close_requested: bool,
    /// How many single pixel buffers the compositor gave back.
    pub single_pixel_releases: u32,
    /// The same for buffers in shared memory.
    pub shm_releases: u32,
    /// Every activation token the client got, whatever it is good for.
    pub activation_tokens: Vec<String>,
    pub pointer: Vec<PointerEvent>,
    /// The surface the pointer came to last, until it leaves that.
    pub pointer_on: Option<wl_surface::WlSurface>,
    /// Key code and whether it was pressed.
    pub keys: Vec<(u32, bool)>,
    /// The layout of the keymap that counted for each of them, and the one that counts now.
    pub key_layouts: Vec<u32>,
    pub layout: u32,
    /// The keys with everything the client was told about modifiers and the layout in between.
    pub keyboard: Vec<KeyboardEvent>,
    /// How many events of the pointer were there before each of them.
    pub pointer_before_keys: Vec<usize>,
    pub keyboard_focus: bool,
    /// Every surface the keyboard came to, by the id of its object.
    pub keyboard_entered: Vec<u32>,
    /// The modifiers that were down as the keyboard came to each of those surfaces.
    pub entered_with: Vec<u32>,
    /// What the text inputs were told, in words, and which of them it was.
    pub text_input: Vec<(usize, String)>,
    /// The same for the input methods, and "repeat rate delay" from a keyboard grab.
    pub input_method: Vec<(usize, String)>,
    pub frames: u32,
    /// How many popups were closed by the compositor.
    pub popups_done: u32,
    /// Every place a popup was told to have in its parent: x, y, width and height.
    pub popup_places: Vec<(i32, i32, i32, i32)>,
    /// The clock presentation feedback refers to.
    pub presentation_clock: Option<u32>,
    /// What became of the commits feedback was asked for: their labels, and whether they
    /// were presented.
    pub presentation: Vec<(u32, bool)>,
    /// The token of every `xdg_popup.repositioned`.
    pub repositioned: Vec<u32>,
    /// The scale the output was last said to have.
    pub output_scale: i32,
    /// Every time the output told its geometry: its place and its transform.
    pub output_geometries: Vec<(i32, i32, WEnum<wl_output::Transform>)>,
    /// Every size of the screen the client was told, in pixels.
    pub output_sizes: Vec<(i32, i32)>,
    /// How often a surface was told that it entered an output (`true`) or left it.
    pub output_presence: Vec<bool>,
    /// Every selection another client offered and that was read.
    pub clipboard: Vec<String>,
    /// The same for the primary selection.
    pub primary: Vec<String>,
    /// How often this client was told that there is no clipboard, and no primary selection.
    pub no_clipboard: usize,
    pub no_primary: usize,
    /// Whenever this client was told a selection, be there one or not, or got the keyboard:
    /// "clipboard", "primary" and "keyboard".
    pub selections_and_keyboard: Vec<&'static str>,
    /// What this client was told about the types its drags are taken as.
    pub targets: Vec<Option<String>>,
    /// What else this client was told about its drags: "action" with the bits of the action,
    /// "drop performed", "finished" and "cancelled".
    pub source: Vec<String>,
    /// The MIME types of the clipboards and drags of others, in the order they were told.
    pub offered_types: Vec<String>,
    /// What this client was told became of what it dragged: "cancelled", "performed" for
    /// `dnd_drop_performed` and "finished" for `dnd_finished`.
    pub drag_ends: Vec<&'static str>,
    /// What happened to this client as the target of a drag: "enter x y", "motion x y",
    /// "leave" and "drop".
    pub drag: Vec<String>,
    /// Events of what is dragged that the version of this client does not have.
    pub too_new: Vec<String>,
    /// How often this client was asked for what it offers.
    pub asked: usize,
    /// What was dropped on this client.
    pub dropped: Vec<String>,
}

pub struct State {
    pub log: Arc<Mutex<Log>>,
    /// The registry, and the names of the globals with their interfaces.
    registry: Option<(wl_registry::WlRegistry, Vec<(u32, String)>)>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    /// What makes the surface of the popup one.
    popup_role: Option<(xdg_surface::XdgSurface, xdg_popup::XdgPopup)>,
    /// Size and color to draw when the compositor has configured the toplevel.
    content: Option<(i32, i32, u32)>,
    /// Draw whenever the compositor has configured the toplevel. Without this the client only
    /// acknowledges that and commits nothing, as one may that looks the same in every state.
    pub draw_when_configured: bool,
    /// Draw the window as a single pixel buffer that a viewport scales to its size.
    pub single_pixel: bool,
    single_pixel_manager: Option<wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    /// The viewport of the window.
    viewport: Option<wp_viewport::WpViewport>,
    /// Pixels of the buffer per logical pixel.
    pub buffer_scale: i32,
    pointer: Option<wl_pointer::WlPointer>,
    /// Serial of the last time the pointer entered.
    pub pointer_serial: u32,
    cursor: Option<wl_surface::WlSurface>,
    /// Serial of the last time the keyboard came to the window.
    pub keyboard_serial: u32,
    /// Serial of the last key that went down or up.
    pub key_serial: u32,
    activation: Option<xdg_activation_v1::XdgActivationV1>,
    data_device_manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    data_device: Option<wl_data_device::WlDataDevice>,
    /// What this client offers as selection.
    selection: Option<String>,
    /// All it has made to copy and drag from, and to select from.
    pub sources: Vec<wl_data_source::WlDataSource>,
    pub primary_sources: Vec<primary_source::ZwpPrimarySelectionSourceV1>,
    /// MIME types to offer in addition to that of the text.
    pub more_types: Vec<String>,
    /// The actions this client allows for what it drags.
    pub drag_actions: wl_data_device_manager::DndAction,
    /// File descriptors that have to live until the compositor got them.
    in_flight: Vec<OwnedFd>,
    /// Serial of the last button press, which is what a drag has to refer to.
    button_serial: u32,
    /// What follows the pointer while this client drags something.
    drag_icon: Option<wl_surface::WlSurface>,
    /// What is being dragged over this client.
    pub drag_offer: Option<wl_data_offer::WlDataOffer>,
    /// The clipboard and the primary selection, of whichever client.
    pub offer: Option<wl_data_offer::WlDataOffer>,
    pub primary_offer: Option<primary_offer::ZwpPrimarySelectionOfferV1>,
    /// All of them, as this client destroys none by itself.
    pub offers: Vec<wl_data_offer::WlDataOffer>,
    pub primary_offers: Vec<primary_offer::ZwpPrimarySelectionOfferV1>,
    /// How often to ask for what is dropped, before the usual once.
    pub requests_on_drop: usize,
    primary_manager: Option<primary_manager::ZwpPrimarySelectionDeviceManagerV1>,
    primary_device: Option<primary_device::ZwpPrimarySelectionDeviceV1>,
    text_input_manager: Option<text_input_manager::ZwpTextInputManagerV3>,
    pub text_inputs: Vec<text_input::ZwpTextInputV3>,
    input_method_manager: Option<input_method_manager::ZwpInputMethodManagerV2>,
    pub input_methods: Vec<input_method::ZwpInputMethodV2>,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    decoration_manager: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    decoration: Option<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1>,
    /// Draw in the size the compositor asks for, like a real client. Tests that ask for
    /// sizes nobody could draw turn this off.
    pub follow_size: bool,
    /// Do not answer when the compositor configures a window or a popup, nor draw for it.
    pub ignore_configures: bool,
    /// The serials and sizes of what was ignored for the window, for [`State::answer_next`].
    pub ignored: std::collections::VecDeque<(u32, i32, i32)>,
    /// Ask for the next frame callback in each one, without drawing anything new.
    pub keep_asking: bool,
    /// A popup and the size and color it draws once it is configured.
    popup: Option<(wl_surface::WlSurface, i32, i32, u32)>,
    idle_manager: Option<zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1>,
    inhibitors: Vec<zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1>,
    /// Popups take the keyboard, like menus do.
    pub grab_popups: bool,
    presentation: Option<wp_presentation::WpPresentation>,
    /// What makes the surface added last by `add_subsurface()` a subsurface.
    subsurface_role: Option<wl_subsurface::WlSubsurface>,
    /// The subsurface made last.
    subsurface: Option<wl_surface::WlSurface>,
    /// The subsurface that one is in, if it is not in the window itself.
    outer_subsurface: Option<wl_surface::WlSurface>,
    /// Who waits to be told that this client is up to date.
    catching_up: Vec<Sender<()>>,
}

/// The surfaces besides the window that [`State::paint_part`] draws.
pub enum Extra {
    Cursor,
    Subsurface,
}

/// Where a client says that its window has changed: x, y, width and height.
#[derive(Clone, Copy, Debug)]
pub enum Damage {
    /// In pixels of the buffer.
    Buffer(i32, i32, i32, i32),
    /// In coordinates of the surface.
    Surface(i32, i32, i32, i32),
}

/// Marks the xdg_surface of a popup.
pub struct Popup;

/// Marks a single pixel buffer.
pub struct SinglePixel;

/// What the tests with odd sizes and positions in xdg_shell are made of.
impl State {
    pub fn positioner(&self, qh: &QueueHandle<Self>) -> xdg_positioner::XdgPositioner {
        self.wm_base.as_ref().expect("xdg_wm_base").create_positioner(qh, ())
    }

    /// Opens a popup of one color where the positioner says. It draws in the size given here.
    pub fn open_popup_at(
        &mut self,
        qh: &QueueHandle<Self>,
        positioner: &xdg_positioner::XdgPositioner,
        width: i32,
        height: i32,
        color: u32,
    ) {
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        let xdg_surface = self.wm_base.as_ref().expect("xdg_wm_base").get_xdg_surface(&surface, qh, Popup);
        let popup = xdg_surface.get_popup(self.xdg_surface.as_ref(), positioner, qh, ());
        surface.commit();
        self.popup = Some((surface, width, height, color));
        self.popup_role = Some((xdg_surface, popup));
    }

    pub fn popup(&self) -> &xdg_popup::XdgPopup {
        &self.popup_role.as_ref().expect("a popup").1
    }
}

const TEXT: &str = "text/plain;charset=utf-8";

impl State {
    /// Opens a window that shows one color (0xAARRGGBB).
    pub fn show(&mut self, qh: &QueueHandle<Self>, title: &str, width: i32, height: i32, color: u32) {
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        let xdg_surface = self.wm_base.as_ref().expect("xdg_wm_base").get_xdg_surface(&surface, qh, ());
        let toplevel = xdg_surface.get_toplevel(qh, ());
        toplevel.set_title(title.into());
        toplevel.set_app_id("test".into());
        surface.commit();
        self.surface = Some(surface);
        self.xdg_surface = Some(xdg_surface);
        self.toplevel = Some(toplevel);
        self.content = Some((width, height, color));
    }

    /// Draws the window again, in another size or color.
    pub fn paint(&mut self, qh: &QueueHandle<Self>, width: i32, height: i32, color: u32) {
        self.content = Some((width, height, color));
        self.draw(qh);
    }

    /// Acknowledges the oldest configure that was ignored, and tells the size in it.
    pub fn acknowledge_next(&mut self) -> (i32, i32) {
        let (serial, width, height) = self.ignored.pop_front().expect("a configure that was ignored");
        self.xdg_surface.as_ref().expect("a window").ack_configure(serial);
        (width, height)
    }

    /// The same, and draws in that size.
    pub fn answer_next(&mut self, qh: &QueueHandle<Self>) {
        let (width, height) = self.acknowledge_next();
        self.paint(qh, width, height, 0xff0000ff);
    }

    pub fn set_title(&mut self, title: &str) {
        self.toplevel.as_ref().expect("a window").set_title(title.into());
        self.surface.as_ref().expect("a window").commit();
    }

    /// Leaves the window without content until it is painted.
    pub fn withhold_content(&mut self) {
        self.content = None;
    }

    /// Asks for a token to hand over the focus with, which ends up in the log.
    pub fn request_activation_token(&mut self, qh: &QueueHandle<Self>, serial: Option<u32>) {
        let token = self.activation.as_ref().expect("xdg_activation_v1").get_activation_token(qh, ());
        if let Some(serial) = serial {
            token.set_serial(serial, self.seat.as_ref().expect("wl_seat"));
        }
        token.set_surface(self.surface.as_ref().expect("a window"));
        token.commit();
    }

    /// The serial of the last button press or release.
    pub fn button_serial(&self) -> u32 {
        self.button_serial
    }

    /// Asks for the window to be activated.
    pub fn activate(&mut self, token: String) {
        self.activation.as_ref().expect("xdg_activation_v1").activate(token, self.surface.as_ref().expect("a window"));
    }

    /// Asks the compositor to move the window with the pointer.
    pub fn start_move(&mut self, serial: u32) {
        self.toplevel.as_ref().expect("a window")._move(self.seat.as_ref().expect("wl_seat"), serial);
    }

    /// Asks the compositor to resize the window with the pointer.
    pub fn start_resize(&mut self, edges: xdg_toplevel::ResizeEdge) {
        self.toplevel.as_ref().expect("a window").resize(self.seat.as_ref().expect("wl_seat"), 0, edges);
    }

    pub fn toplevel(&self) -> &xdg_toplevel::XdgToplevel {
        self.toplevel.as_ref().expect("a window")
    }

    /// Makes the pointer a square of one color, or hides it.
    pub fn set_cursor(&mut self, qh: &QueueHandle<Self>, cursor: Option<(i32, u32, i32)>) {
        let pointer = self.pointer.as_ref().expect("wl_pointer");
        let Some((size, color, hotspot)) = cursor else {
            return pointer.set_cursor(self.pointer_serial, None, 0, 0);
        };
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        pointer.set_cursor(self.pointer_serial, Some(&surface), hotspot, hotspot);
        let buffer = self.buffer(qh, size, size, color);
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        self.cursor = Some(surface);
    }

    /// Offers the types the test wants in addition to that of the text. There can be more than
    /// the connection holds, so this waits for the compositor to read them.
    fn offer_more_types(&self, source: &impl Proxy, offer: impl Fn(String)) {
        let backend = source.backend().upgrade().expect("a connection");
        for mime_type in &self.more_types {
            offer(mime_type.clone());
            while let Err(WaylandError::Io(error)) = backend.flush() {
                assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// Asks for the clipboard that many times, without wanting an answer.
    pub fn ask_for_clipboard(&self, times: usize) {
        let offer = self.offer.as_ref().expect("a clipboard");
        ask_often(offer, times, |fd| offer.receive(TEXT.into(), fd));
    }

    /// The same for the primary selection.
    pub fn ask_for_primary(&self, times: usize) {
        let offer = self.primary_offer.as_ref().expect("a primary selection");
        ask_often(offer, times, |fd| offer.receive(TEXT.into(), fd));
    }

    /// The same for what is dragged over this client.
    pub fn ask_for_drag(&self, times: usize) {
        let offer = self.drag_offer.as_ref().expect("a drag");
        ask_often(offer, times, |fd| offer.receive(TEXT.into(), fd));
    }

    /// Says as which type this client takes what is dragged over it.
    pub fn accept_drag(&self, mime_type: Option<&str>) {
        self.drag_offer.as_ref().expect("a drag").accept(0, mime_type.map(String::from));
    }

    /// Says what this client would do with what is dragged over it, and nothing else.
    pub fn set_drag_action(&self, action: wl_data_device_manager::DndAction) {
        self.drag_offer.as_ref().expect("a drag").set_actions(action, action);
    }

    /// Changes that many times from copying what is dragged over this client to moving it.
    pub fn change_drag_action(&self, times: usize) {
        change_action_often(self.drag_offer.as_ref().expect("a drag"), times);
    }

    /// Reads the clipboard once as each of these types.
    pub fn paste_as(&mut self, types: Vec<String>) {
        let offer = self.offer.as_ref().expect("a clipboard");
        for mime_type in types {
            let write = read_into(self.log.clone(), |log, text| log.clipboard.push(text));
            offer.receive(mime_type, write.as_fd());
            self.in_flight.push(write);
        }
    }

    /// Offers text as the selection, like copying it does.
    pub fn copy(&mut self, qh: &QueueHandle<Self>, text: &str) {
        let source = self.data_device_manager.as_ref().expect("wl_data_device_manager").create_data_source(qh, ());
        source.offer(TEXT.into());
        self.data_device.as_ref().expect("wl_data_device").set_selection(Some(&source), 0);
        // Not before, as the compositor tells this client about its own selection as well.
        self.offer_more_types(&source, |mime_type| source.offer(mime_type));
        self.selection = Some(text.into());
        self.sources.push(source);
    }

    /// Offers text as the primary selection, like selecting it does.
    pub fn select(&mut self, qh: &QueueHandle<Self>, text: &str) {
        let source = self.primary_manager.as_ref().expect("primary selection").create_source(qh, ());
        source.offer(TEXT.into());
        self.primary_device.as_ref().expect("primary selection device").set_selection(Some(&source), 0);
        // Not before, as the compositor tells this client about its own selection as well.
        self.offer_more_types(&source, |mime_type| source.offer(mime_type));
        self.selection = Some(text.into());
        self.primary_sources.push(source);
    }

    /// Leaves nothing to paste, neither in the clipboard nor in the primary selection.
    pub fn clear_selections(&self) {
        self.data_device.as_ref().expect("wl_data_device").set_selection(None, 0);
        self.primary_device.as_ref().expect("primary selection device").set_selection(None, 0);
    }

    /// Another device for the clipboard, next to the one every client here has.
    pub fn another_data_device(&self, qh: &QueueHandle<Self>) -> wl_data_device::WlDataDevice {
        let manager = self.data_device_manager.as_ref().expect("wl_data_device_manager");
        manager.get_data_device(self.seat.as_ref().expect("wl_seat"), qh, ())
    }

    /// The same for the primary selection.
    pub fn another_primary_device(&self, qh: &QueueHandle<Self>) -> primary_device::ZwpPrimarySelectionDeviceV1 {
        let manager = self.primary_manager.as_ref().expect("primary selection");
        manager.get_device(self.seat.as_ref().expect("wl_seat"), qh, ())
    }

    /// Makes a device for the clipboard and drags with another version of its manager.
    pub fn add_data_device(&self, qh: &QueueHandle<Self>, version: u32) {
        let manager: wl_data_device_manager::WlDataDeviceManager = self.bind_again(qh, version);
        manager.get_data_device(self.seat.as_ref().expect("wl_seat"), qh, ());
    }

    /// Gives up the device every client here has. This client can neither copy nor drag then.
    pub fn release_data_device(&mut self) {
        self.data_device.as_ref().expect("wl_data_device").release();
    }

    /// Replaces the manager and the device every client here has, as if the client knew this
    /// version only.
    pub fn use_data_device_version(&mut self, qh: &QueueHandle<Self>, version: u32) {
        self.release_data_device();
        let manager: wl_data_device_manager::WlDataDeviceManager = self.bind_again(qh, version);
        self.data_device = Some(manager.get_data_device(self.seat.as_ref().expect("wl_seat"), qh, ()));
        self.data_device_manager = Some(manager);
    }

    /// Starts a drag that offers nothing to other clients.
    pub fn start_drag_within(&self) {
        let surface = self.surface.as_ref().expect("a window");
        self.data_device.as_ref().expect("wl_data_device").start_drag(None, surface, None, self.button_serial);
    }

    /// Starts to drag text from the window, with the button that is down.
    pub fn start_drag(&mut self, qh: &QueueHandle<Self>, text: &str) {
        self.start_drag_with(qh, text, None);
    }

    /// The same with an icon of one color, that is drawn once the drag has started.
    pub fn start_drag_with_icon(&mut self, qh: &QueueHandle<Self>, text: &str, width: i32, height: i32, color: u32) {
        let icon = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        self.start_drag_with(qh, text, Some(&icon));
        self.drag_icon = Some(icon);
        self.paint_drag_icon(qh, (0, 0), width, height, color);
    }

    /// Draws the icon again, with its top left corner moved by an offset.
    pub fn paint_drag_icon(&mut self, qh: &QueueHandle<Self>, offset: (i32, i32), width: i32, height: i32, color: u32) {
        let buffer = self.buffer(qh, width, height, color);
        let icon = self.drag_icon.as_ref().expect("an icon");
        icon.frame(qh, ());
        icon.attach(Some(&buffer), offset.0, offset.1);
        icon.commit();
    }

    /// Takes the content of the icon away, or the icon itself.
    pub fn remove_drag_icon(&mut self, destroy: bool) {
        if destroy {
            self.drag_icon.take().expect("an icon").destroy();
        } else {
            let icon = self.drag_icon.as_ref().expect("an icon");
            icon.attach(None, 0, 0);
            icon.commit();
        }
    }

    fn start_drag_with(&mut self, qh: &QueueHandle<Self>, text: &str, icon: Option<&wl_surface::WlSurface>) {
        let surface = self.surface.clone().expect("a window");
        self.start_drag_from(qh, text, &surface, icon, self.button_serial);
    }

    /// The same from any surface and with any serial.
    pub fn start_drag_from(
        &mut self,
        qh: &QueueHandle<Self>,
        text: &str,
        origin: &wl_surface::WlSurface,
        icon: Option<&wl_surface::WlSurface>,
        serial: u32,
    ) {
        let source = self.data_device_manager.as_ref().expect("wl_data_device_manager").create_data_source(qh, ());
        source.offer(TEXT.into());
        self.offer_more_types(&source, |mime_type| source.offer(mime_type));
        if source.version() >= wl_data_source::REQ_SET_ACTIONS_SINCE {
            source.set_actions(self.drag_actions);
        }
        self.data_device.as_ref().expect("wl_data_device").start_drag(Some(&source), origin, icon, serial);
        self.selection = Some(text.into());
        self.sources.push(source);
    }

    /// The surface of the popup opened last.
    pub fn popup_surface(&self) -> &wl_surface::WlSurface {
        &self.popup.as_ref().expect("a popup").0
    }

    /// The surface of the subsurface made last.
    pub fn subsurface(&self) -> &wl_surface::WlSurface {
        self.subsurface.as_ref().expect("a subsurface")
    }

    /// Creates another text input, which is what a text field is typed into with.
    pub fn add_text_input(&mut self, qh: &QueueHandle<Self>) {
        let manager = self.text_input_manager.as_ref().expect("zwp_text_input_manager_v3");
        let index = self.text_inputs.len();
        self.text_inputs.push(manager.get_text_input(self.seat.as_ref().expect("wl_seat"), qh, index));
    }

    /// Offers to be the input method, which takes a client that is allowed to.
    pub fn add_input_method(&mut self, qh: &QueueHandle<Self>) {
        let manager = self.input_method_manager.as_ref().expect("zwp_input_method_manager_v2");
        let index = self.input_methods.len();
        self.input_methods.push(manager.get_input_method(self.seat.as_ref().expect("wl_seat"), qh, index));
    }

    /// Makes a popup of the first input method, of a new surface or of that of the window.
    pub fn add_input_popup(&mut self, qh: &QueueHandle<Self>, of_window: bool) {
        let surface = match &self.surface {
            Some(surface) if of_window => surface.clone(),
            _ => self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ()),
        };
        self.input_methods[0].get_input_popup_surface(&surface, qh, ());
        if !of_window {
            surface.attach(Some(&self.buffer(qh, 30, 30, 0xff00ff00)), 0, 0);
            surface.commit();
        }
    }

    /// Asks for the keys to go to the first input method.
    pub fn grab_keyboard(&mut self, qh: &QueueHandle<Self>) {
        self.input_methods[0].grab_keyboard(qh, ());
    }

    /// Sends a content type and a change cause with any numbers, like no proper client does.
    pub fn send_raw_text_input_enums(&mut self, connection: &Connection, hint: u32, purpose: u32, cause: u32) {
        use wayland_client::backend::protocol::{Argument, Message};
        let id = self.text_inputs[0].id();
        for (opcode, values) in [
            (text_input::REQ_SET_CONTENT_TYPE_OPCODE, vec![hint, purpose]),
            (text_input::REQ_SET_TEXT_CHANGE_CAUSE_OPCODE, vec![cause]),
        ] {
            let args = values.into_iter().map(Argument::Uint).collect();
            connection.backend().send_request(Message { sender_id: id.clone(), opcode, args }, None, None).unwrap();
        }
    }

    /// Says which part of the window is not shadow.
    pub fn set_window_geometry(&mut self, x: i32, y: i32, width: i32, height: i32) {
        self.xdg_surface.as_ref().expect("a window").set_window_geometry(x, y, width, height);
        self.surface.as_ref().expect("a window").commit();
    }

    /// The same for the popup opened last.
    pub fn set_popup_geometry(&mut self, x: i32, y: i32, width: i32, height: i32) {
        self.popup_role.as_ref().expect("a popup").0.set_window_geometry(x, y, width, height);
        self.popup_surface().commit();
    }

    /// Says who is to decorate the window: the client, the compositor, or whoever the
    /// compositor prefers.
    pub fn set_decoration(&mut self, qh: &QueueHandle<Self>, client_side: Option<bool>) {
        use zxdg_toplevel_decoration_v1::Mode;
        if self.decoration.is_none() {
            let manager = self.decoration_manager.as_ref().expect("zxdg_decoration_manager_v1");
            self.decoration = Some(manager.get_toplevel_decoration(self.toplevel.as_ref().expect("a window"), qh, ()));
        }
        let decoration = self.decoration.as_ref().unwrap();
        match client_side {
            Some(true) => decoration.set_mode(Mode::ClientSide),
            Some(false) => decoration.set_mode(Mode::ServerSide),
            None => decoration.unset_mode(),
        }
    }

    /// Asks for a buffer whose rows are shorter than its width needs, which is a protocol
    /// error.
    pub fn paint_with_short_rows(&mut self, qh: &QueueHandle<Self>, width: i32, height: i32) {
        let size = (width * height * 4) as usize;
        // SAFETY: plain libc calls on a file descriptor that is owned right away.
        let fd = unsafe {
            let fd = libc::memfd_create(c"test-buffer".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0, "memfd_create failed");
            assert_eq!(libc::ftruncate(fd, size as libc::off_t), 0, "ftruncate failed");
            OwnedFd::from_raw_fd(fd)
        };
        let pool = self.shm.as_ref().expect("wl_shm").create_pool(fd.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(0, width, height, width * 2, wl_shm::Format::Argb8888, qh, ());
        pool.destroy();
        let surface = self.surface.as_ref().expect("a window");
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
    }

    /// Puts a surface of one color on top of the window, at a position relative to it.
    pub fn add_subsurface(&mut self, qh: &QueueHandle<Self>, x: i32, y: i32, width: i32, height: i32, color: u32) {
        let parent = self.surface.as_ref().expect("a window");
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        let subsurface =
            self.subcompositor.as_ref().expect("wl_subcompositor").get_subsurface(&surface, parent, qh, ());
        subsurface.set_position(x, y);
        let buffer = self.buffer(qh, width, height, color);
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        // Position and stacking of a subsurface are state of its parent.
        parent.commit();
        self.subsurface = Some(surface);
        self.subsurface_role = Some(subsurface);
    }

    /// Destroys the wl_subsurface of the one `add_subsurface()` added last, and keeps its surface.
    pub fn destroy_subsurface_role(&mut self) {
        self.subsurface_role.take().expect("a subsurface").destroy();
        self.commit();
    }

    /// Asks for a frame callback for the subsurface alone.
    pub fn ask_for_frame_of_subsurface(&self, qh: &QueueHandle<Self>) {
        let surface = self.subsurface.as_ref().expect("a subsurface");
        surface.frame(qh, ());
        surface.commit();
        self.commit();
    }

    /// Asks for a frame callback for the cursor alone.
    pub fn ask_for_frame_of_cursor(&self, qh: &QueueHandle<Self>) {
        let surface = self.cursor.as_ref().expect("a cursor");
        surface.frame(qh, ());
        surface.commit();
    }

    /// Asks when the next commit of the window is shown. The label is for the log.
    pub fn ask_for_feedback(&self, qh: &QueueHandle<Self>, label: u32) {
        self.ask_for_feedback_of(qh, self.surface.as_ref().expect("a window"), label);
    }

    pub fn ask_for_feedback_of(&self, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface, label: u32) {
        self.presentation.as_ref().expect("wp_presentation").feedback(surface, qh, label);
    }

    /// Asks when a commit is shown of a surface that is no part of anything.
    pub fn commit_stray_surface(&self, qh: &QueueHandle<Self>, label: u32) {
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        self.ask_for_feedback_of(qh, &surface, label);
        surface.commit();
    }

    /// Commits the subsurface, with or without asking when that is shown.
    pub fn commit_subsurface(&self, qh: &QueueHandle<Self>, label: Option<u32>) {
        let surface = self.subsurface.as_ref().expect("a subsurface");
        if let Some(label) = label {
            self.ask_for_feedback_of(qh, surface, label);
        }
        surface.commit();
    }

    /// Puts another subsurface, without content, into the one made last.
    pub fn nest_subsurface(&mut self, qh: &QueueHandle<Self>) {
        let parent = self.subsurface.take().expect("a subsurface");
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        self.subcompositor.as_ref().expect("wl_subcompositor").get_subsurface(&surface, &parent, qh, ());
        self.subsurface = Some(surface);
        self.outer_subsurface = Some(parent);
    }

    /// Commits the subsurface the last one was put into.
    pub fn commit_outer_subsurface(&self) {
        self.outer_subsurface.as_ref().expect("a nested subsurface").commit();
    }

    /// Destroys the surface of the subsurface made last.
    pub fn destroy_subsurface(&mut self) {
        self.subsurface.take().expect("a subsurface").destroy();
    }

    /// Commits the window without changing anything.
    pub fn commit(&self) {
        self.surface.as_ref().expect("a window").commit();
    }

    /// Opens a popup of one color at a position relative to the window.
    pub fn open_popup(&mut self, qh: &QueueHandle<Self>, x: i32, y: i32, width: i32, height: i32, color: u32) {
        let wm_base = self.wm_base.as_ref().expect("xdg_wm_base");
        let positioner = wm_base.create_positioner(qh, ());
        positioner.set_size(width, height);
        positioner.set_anchor_rect(x, y, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, qh, Popup);
        let popup = xdg_surface.get_popup(self.xdg_surface.as_ref(), &positioner, qh, ());
        if self.grab_popups {
            popup.grab(self.seat.as_ref().expect("wl_seat"), self.button_serial);
        }
        positioner.destroy();
        surface.commit();
        self.popup = Some((surface, width, height, color));
        self.popup_role = Some((xdg_surface, popup));
    }

    /// A new surface that can become a popup, or the parent of one.
    pub fn new_xdg_surface(&self, qh: &QueueHandle<Self>) -> (wl_surface::WlSurface, xdg_surface::XdgSurface) {
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        let xdg_surface = self.xdg_surface_of(qh, &surface);
        (surface, xdg_surface)
    }

    pub fn xdg_surface_of(&self, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface) -> xdg_surface::XdgSurface {
        self.wm_base.as_ref().expect("xdg_wm_base").get_xdg_surface(surface, qh, Popup)
    }

    /// Makes a surface a popup of another one, or of the window, whether that is allowed or not.
    pub fn make_popup(
        &self,
        qh: &QueueHandle<Self>,
        xdg_surface: &xdg_surface::XdgSurface,
        parent: Option<&xdg_surface::XdgSurface>,
    ) -> xdg_popup::XdgPopup {
        let positioner = self.wm_base.as_ref().expect("xdg_wm_base").create_positioner(qh, ());
        positioner.set_size(20, 20);
        positioner.set_anchor_rect(1, 1, 1, 1);
        let popup = xdg_surface.get_popup(parent.or(self.xdg_surface.as_ref()), &positioner, qh, ());
        positioner.destroy();
        popup
    }

    /// The same where a positioner says.
    pub fn make_popup_at(
        &self,
        qh: &QueueHandle<Self>,
        xdg_surface: &xdg_surface::XdgSurface,
        parent: Option<&xdg_surface::XdgSurface>,
        positioner: &xdg_positioner::XdgPositioner,
    ) -> xdg_popup::XdgPopup {
        xdg_surface.get_popup(parent.or(self.xdg_surface.as_ref()), positioner, qh, ())
    }

    /// Asks for the keyboard and the pointer for a popup, with the serial of the last press.
    pub fn grab_for(&self, popup: &xdg_popup::XdgPopup) {
        self.grab_with(popup, self.button_serial);
    }

    /// The same with any serial.
    pub fn grab_with(&self, popup: &xdg_popup::XdgPopup, serial: u32) {
        popup.grab(self.seat.as_ref().expect("wl_seat"), serial);
    }

    pub fn close_popup(&mut self) {
        let (xdg_surface, popup) = self.popup_role.take().expect("a popup");
        popup.destroy();
        xdg_surface.destroy();
        self.popup.take().expect("a popup").0.destroy();
    }

    /// Puts one more idle inhibitor on the surface of the window.
    pub fn inhibit_idle(&mut self, qh: &QueueHandle<Self>) {
        let surface = self.surface.as_ref().expect("a window");
        let manager = self.idle_manager.as_ref().expect("zwp_idle_inhibit_manager_v1");
        self.inhibitors.push(manager.create_inhibitor(surface, qh, ()));
    }

    /// The same for the surface of the popup.
    pub fn inhibit_idle_from_popup(&mut self, qh: &QueueHandle<Self>) {
        let (surface, ..) = self.popup.as_ref().expect("a popup");
        let manager = self.idle_manager.as_ref().expect("zwp_idle_inhibit_manager_v1");
        self.inhibitors.push(manager.create_inhibitor(surface, qh, ()));
    }

    /// The same for any surface.
    pub fn inhibit_idle_from(&mut self, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface) {
        let manager = self.idle_manager.as_ref().expect("zwp_idle_inhibit_manager_v1");
        self.inhibitors.push(manager.create_inhibitor(surface, qh, ()));
    }

    /// Destroys the idle inhibitor made last.
    pub fn destroy_idle_inhibitor(&mut self) {
        self.inhibitors.pop().expect("an idle inhibitor").destroy();
    }

    /// Destroys the toplevel and keeps its surface.
    pub fn destroy_toplevel_role(&mut self) {
        self.toplevel.take().expect("a window").destroy();
        self.xdg_surface.take().expect("a window").destroy();
    }

    pub fn close(&mut self) {
        if let Some(toplevel) = self.toplevel.take() {
            toplevel.destroy();
        }
        if let Some(xdg_surface) = self.xdg_surface.take() {
            xdg_surface.destroy();
        }
        if let Some(surface) = self.surface.take() {
            surface.destroy();
        }
    }

    /// A buffer of one pixel of one color (0xAARRGGBB, premultiplied).
    pub fn single_pixel_buffer(&self, qh: &QueueHandle<Self>, color: u32) -> wl_buffer::WlBuffer {
        let manager = self.single_pixel_manager.as_ref().expect("wp_single_pixel_buffer_manager_v1");
        // Every byte repeated over the 32 bits of a channel.
        let [a, r, g, b] = color.to_be_bytes().map(|channel| u32::from(channel) * 0x0101_0101);
        manager.create_u32_rgba_buffer(r, g, b, a, qh, SinglePixel)
    }

    fn viewport(&self, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface) -> wp_viewport::WpViewport {
        self.viewporter.as_ref().expect("wp_viewporter").get_viewport(surface, qh, ())
    }

    /// Like [`State::add_subsurface`], with a single pixel buffer scaled to the size.
    pub fn add_single_pixel_subsurface(
        &mut self,
        qh: &QueueHandle<Self>,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        color: u32,
    ) {
        let parent = self.surface.as_ref().expect("a window");
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(qh, ());
        let subsurface =
            self.subcompositor.as_ref().expect("wl_subcompositor").get_subsurface(&surface, parent, qh, ());
        subsurface.set_position(x, y);
        self.viewport(qh, &surface).set_destination(width, height);
        surface.attach(Some(&self.single_pixel_buffer(qh, color)), 0, 0);
        surface.damage_buffer(0, 0, 1, 1);
        surface.commit();
        parent.commit();
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let (Some(surface), Some((width, height, color))) = (&self.surface, self.content) else { return };
        if self.single_pixel {
            if self.viewport.is_none() {
                self.viewport = Some(self.viewport(qh, surface));
            }
            self.viewport.as_ref().unwrap().set_destination(width, height);
            surface.set_buffer_scale(1);
            surface.frame(qh, ());
            surface.attach(Some(&self.single_pixel_buffer(qh, color)), 0, 0);
            surface.damage_buffer(0, 0, 1, 1);
            surface.commit();
            return;
        }
        let scale = self.buffer_scale;
        let buffer = self.buffer(qh, width * scale, height * scale, color);
        surface.set_buffer_scale(scale);
        surface.frame(qh, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width * scale, height * scale);
        surface.commit();
    }

    /// The surface of the window, for state that the next commit takes along.
    pub fn surface(&self) -> &wl_surface::WlSurface {
        self.surface.as_ref().expect("a window")
    }

    /// The viewport of the window, likewise.
    pub fn window_viewport(&mut self, qh: &QueueHandle<Self>) -> &wp_viewport::WpViewport {
        if self.viewport.is_none() {
            self.viewport = Some(self.viewport(qh, self.surface()));
        }
        self.viewport.as_ref().unwrap()
    }

    /// Shows a part of a new buffer, given as position and size, in the cursor or subsurface made
    /// last. Can be done only once for each of them.
    pub fn paint_part(
        &self,
        qh: &QueueHandle<Self>,
        extra: Extra,
        (width, height): (i32, i32),
        color: impl Fn(i32, i32) -> u32,
        source: (f64, f64, f64, f64),
        destination: (i32, i32),
    ) {
        let surface = match extra {
            Extra::Cursor => self.cursor.as_ref().expect("a cursor"),
            Extra::Subsurface => self.subsurface.as_ref().expect("a subsurface"),
        };
        let viewport = self.viewport(qh, surface);
        viewport.set_source(source.0, source.1, source.2, source.3);
        viewport.set_destination(destination.0, destination.1);
        let pixels = (0..width * height).flat_map(|i| color(i % width, i / width).to_le_bytes()).collect();
        surface.attach(Some(&self.buffer_of(qh, width, height, wl_shm::Format::Argb8888, pixels)), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
    }

    /// Shows a new buffer in the window, with a color (0xAARRGGBB) for every pixel of it, and
    /// says that only the damage has changed, whether that is true or not.
    pub fn paint_pixels(
        &mut self,
        qh: &QueueHandle<Self>,
        (width, height): (i32, i32),
        format: wl_shm::Format,
        color: impl Fn(i32, i32) -> u32,
        damage: &[Damage],
    ) {
        let pixels = (0..width * height).flat_map(|i| color(i % width, i / width).to_le_bytes()).collect();
        let buffer = self.buffer_of(qh, width, height, format, pixels);
        let surface = self.surface();
        surface.attach(Some(&buffer), 0, 0);
        for damage in damage {
            match *damage {
                Damage::Buffer(x, y, width, height) => surface.damage_buffer(x, y, width, height),
                Damage::Surface(x, y, width, height) => surface.damage(x, y, width, height),
            }
        }
        surface.commit();
    }

    /// Draws the subsurface made last again. It shows with the next commit of the window.
    pub fn paint_subsurface(&self, qh: &QueueHandle<Self>, width: i32, height: i32, color: u32) {
        let surface = self.subsurface.as_ref().expect("a subsurface");
        surface.attach(Some(&self.buffer(qh, width, height, color)), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
    }

    /// Shows a buffer whose memory is missing: the file behind it is empty.
    pub fn paint_without_memory(&self, qh: &QueueHandle<Self>, width: i32, height: i32) {
        // SAFETY: plain libc calls on a file descriptor that is owned right away.
        let fd = unsafe {
            let fd = libc::memfd_create(c"test-empty".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0, "memfd_create failed");
            OwnedFd::from_raw_fd(fd)
        };
        let pool = self.shm.as_ref().expect("wl_shm").create_pool(fd.as_fd(), width * height * 4, qh, ());
        let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Argb8888, qh, ());
        let surface = self.surface();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
    }

    pub fn buffer(&self, qh: &QueueHandle<Self>, width: i32, height: i32, color: u32) -> wl_buffer::WlBuffer {
        let pixels = color.to_le_bytes().repeat((width * height) as usize);
        self.buffer_of(qh, width, height, wl_shm::Format::Argb8888, pixels)
    }

    pub fn buffer_of(
        &self,
        qh: &QueueHandle<Self>,
        width: i32,
        height: i32,
        format: wl_shm::Format,
        pixels: Vec<u8>,
    ) -> wl_buffer::WlBuffer {
        let size = pixels.len();
        // SAFETY: plain libc calls on a file descriptor that is owned right away.
        let fd = unsafe {
            let fd = libc::memfd_create(c"test-buffer".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0, "memfd_create failed");
            OwnedFd::from_raw_fd(fd)
        };
        // SAFETY: `size` is the length of `pixels`, which lives for the call.
        let written = unsafe { libc::write(std::os::fd::AsRawFd::as_raw_fd(&fd), pixels.as_ptr().cast(), size) };
        assert_eq!(written, size as isize, "writing the buffer failed");

        let pool = self.shm.as_ref().expect("wl_shm").create_pool(fd.as_fd(), size as i32, qh, ());
        let buffer = pool.create_buffer(0, width, height, width * 4, format, qh, ());
        pool.destroy();
        buffer
    }
}

/// What the tests of viewports on popups, cursors and drag icons are made of.
impl State {
    /// Puts a surface without content into another one, as its subsurface.
    pub fn subsurface_in(
        &self,
        qh: &QueueHandle<Self>,
        parent: &wl_surface::WlSurface,
        (x, y): (i32, i32),
    ) -> (wl_surface::WlSurface, wl_subsurface::WlSubsurface) {
        let surface = self.compositor().create_surface(qh, ());
        let subcompositor = self.subcompositor.as_ref().expect("wl_subcompositor");
        let subsurface = subcompositor.get_subsurface(&surface, parent, qh, ());
        subsurface.set_position(x, y);
        (surface, subsurface)
    }

    /// The viewport of a surface that has none yet.
    pub fn new_viewport(&self, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface) -> wp_viewport::WpViewport {
        self.viewport(qh, surface)
    }

    /// Attaches a new buffer with a color for every pixel, moved by an offset, and damages all
    /// of it. The commit is up to the caller.
    pub fn attach_pixels(
        &self,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        (width, height): (i32, i32),
        color: impl Fn(i32, i32) -> u32,
        offset: (i32, i32),
    ) {
        let pixels = (0..width * height).flat_map(|i| color(i % width, i / width).to_le_bytes()).collect();
        let buffer = self.buffer_of(qh, width, height, wl_shm::Format::Argb8888, pixels);
        surface.attach(Some(&buffer), offset.0, offset.1);
        surface.damage_buffer(0, 0, width, height);
    }

    /// Says again which point of the cursor is where the pointer is.
    pub fn set_hotspot(&self, x: i32, y: i32) {
        let pointer = self.pointer.as_ref().expect("wl_pointer");
        pointer.set_cursor(self.pointer_serial, self.cursor.as_ref(), x, y);
    }
}

/// For cursors and icons that are drawn for a fractional scale.
impl State {
    /// The surface of the subsurface made last.
    pub fn subsurface_surface(&self) -> &wl_surface::WlSurface {
        self.subsurface.as_ref().expect("a subsurface")
    }

    /// Shows a new buffer in a surface, with a color for every pixel of it.
    pub fn paint_on(
        &self,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        (width, height): (i32, i32),
        color: impl Fn(i32, i32) -> u32,
    ) {
        let pixels = (0..width * height).flat_map(|i| color(i % width, i / width).to_le_bytes()).collect();
        surface.attach(Some(&self.buffer_of(qh, width, height, wl_shm::Format::Argb8888, pixels)), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
    }

    pub fn cursor_surface(&self) -> &wl_surface::WlSurface {
        self.cursor.as_ref().expect("a cursor")
    }

    pub fn drag_icon_surface(&self) -> &wl_surface::WlSurface {
        self.drag_icon.as_ref().expect("an icon")
    }

    /// Shows a buffer of so many pixels, in the size a viewport gives it if there is one. Can
    /// give a surface a viewport only once.
    pub fn draw_in(
        &self,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        (width, height): (i32, i32),
        destination: Option<(i32, i32)>,
    ) {
        if let Some((width, height)) = destination {
            self.viewport(qh, surface).set_destination(width, height);
        }
        surface.attach(Some(&self.buffer(qh, width, height, 0xff0000ff)), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
    }
}

/// What the tests with requests no proper client sends are made of.
impl State {
    pub fn compositor(&self) -> &wl_compositor::WlCompositor {
        self.compositor.as_ref().expect("wl_compositor")
    }

    pub fn seat(&self) -> &wl_seat::WlSeat {
        self.seat.as_ref().expect("wl_seat")
    }

    /// Binds a global once more.
    pub fn bind_again<I>(&self, qh: &QueueHandle<Self>, version: u32) -> I
    where
        I: Proxy + 'static,
        Self: Dispatch<I, ()>,
    {
        let (registry, globals) = self.registry.as_ref().expect("the registry");
        let (name, _) = globals.iter().find(|(_, interface)| interface == I::interface().name).expect("the global");
        registry.bind(*name, version, qh, ())
    }

    /// Destroys the `xdg_wm_base` and binds another one. Whatever was made with it has to be gone.
    pub fn replace_wm_base(&mut self, qh: &QueueHandle<Self>) {
        self.wm_base.take().expect("xdg_wm_base").destroy();
        self.wm_base = Some(self.bind_again(qh, 4));
    }

    /// Draws a square in the window. The damage is up to the caller, sizes are in pixels.
    pub fn paint_with_damage(
        &mut self,
        qh: &QueueHandle<Self>,
        size: i32,
        color: u32,
        damage: impl FnOnce(&wl_surface::WlSurface),
    ) {
        let buffer = self.buffer(qh, size, size, color);
        let surface = self.surface();
        surface.attach(Some(&buffer), 0, 0);
        damage(surface);
        surface.commit();
    }

    /// A subsurface of the window that is above all others, without content.
    pub fn empty_subsurface(&self, qh: &QueueHandle<Self>) -> (wl_surface::WlSurface, wl_subsurface::WlSubsurface) {
        let surface = self.compositor().create_surface(qh, ());
        let subcompositor = self.subcompositor.as_ref().expect("wl_subcompositor");
        let subsurface = subcompositor.get_subsurface(&surface, self.surface(), qh, ());
        (surface, subsurface)
    }

    /// Makes a surface a subsurface of another one, whether that is allowed or not.
    pub fn make_subsurface(
        &self,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        parent: &wl_surface::WlSurface,
    ) -> wl_subsurface::WlSubsurface {
        self.subcompositor.as_ref().expect("wl_subcompositor").get_subsurface(surface, parent, qh, ())
    }

    /// A chain of subsurfaces below a surface, each at this position in the one above it and
    /// with a square of one color. The surface is committed, too.
    pub fn nest_subsurfaces_at(
        &self,
        qh: &QueueHandle<Self>,
        root: &wl_surface::WlSurface,
        levels: usize,
        position: (i32, i32),
        color: u32,
    ) {
        let subcompositor = self.subcompositor.as_ref().expect("wl_subcompositor");
        let mut surfaces = vec![root.clone()];
        for _ in 0..levels {
            let surface = self.compositor().create_surface(qh, ());
            let subsurface = subcompositor.get_subsurface(&surface, surfaces.last().unwrap(), qh, ());
            subsurface.set_position(position.0, position.1);
            surface.attach(Some(&self.buffer(qh, 10, 10, color)), 0, 0);
            surfaces.push(surface);
        }
        // What a commit of a subsurface has waits for its parent, so from the leaf up.
        for surface in surfaces.iter().rev() {
            surface.commit();
        }
    }

    pub fn shm(&self) -> &wl_shm::WlShm {
        self.shm.as_ref().expect("wl_shm")
    }

    /// Creates a pool of shared memory and says it has another size now.
    pub fn resize_pool(&self, qh: &QueueHandle<Self>, size: i32) {
        self.pool(qh).resize(size);
    }

    /// A buffer of a few pixels.
    pub fn small_buffer(&self, qh: &QueueHandle<Self>, pool: &wl_shm_pool::WlShmPool) -> wl_buffer::WlBuffer {
        pool.create_buffer(0, 4, 4, 16, wl_shm::Format::Argb8888, qh, ())
    }

    /// Creates a pool of 4096 bytes of shared memory.
    pub fn pool(&self, qh: &QueueHandle<Self>) -> wl_shm_pool::WlShmPool {
        // SAFETY: plain libc calls on a file descriptor that is owned right away.
        let fd = unsafe {
            let fd = libc::memfd_create(c"test-pool".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0, "memfd_create failed");
            assert_eq!(libc::ftruncate(fd, 4096), 0, "ftruncate failed");
            OwnedFd::from_raw_fd(fd)
        };
        self.shm.as_ref().expect("wl_shm").create_pool(fd.as_fd(), 4096, qh, ())
    }
}

type Command = Box<dyn FnOnce(&mut State, &QueueHandle<State>) + Send>;

/// The handle a test has on a client.
pub struct Client {
    /// Shared only with `CatchUp`, weakly: the thread of the client ends with this handle.
    commands: Arc<Sender<Command>>,
    /// Whether the test keeps the client busy, see `hold()`.
    held: Arc<AtomicBool>,
    pub connection: Connection,
    pub log: Arc<Mutex<Log>>,
    thread: JoinHandle<()>,
}

thread_local! {
    /// Every client this thread has made, for `ask_all()`.
    static CLIENTS: RefCell<Vec<CatchUp>> = const { RefCell::new(Vec::new()) };
}

/// Asks all clients that are left whether they are up to date, see `CatchUp::ask()`. Also returns
/// whether that is all of them, or some are held and were not asked.
pub fn ask_all() -> (Vec<Receiver<()>>, bool) {
    CLIENTS.with_borrow_mut(|clients| {
        clients.retain(|client| client.commands.strong_count() > 0);
        let answers: Vec<_> = clients.iter().filter_map(CatchUp::ask).collect();
        let all = answers.len() == clients.len();
        (answers, all)
    })
}

/// Asks a client whether it is up to date.
struct CatchUp {
    commands: Weak<Sender<Command>>,
    held: Arc<AtomicBool>,
}

impl CatchUp {
    /// The answer comes, or the channel closes, once the client has run all it was told to do
    /// before, and has read all the compositor sent until it handled that. `None` if the client was
    /// dropped, or is held, as it cannot answer then.
    fn ask(&self) -> Option<Receiver<()>> {
        if self.held.load(Ordering::Relaxed) {
            return None;
        }
        let commands = self.commands.upgrade()?;
        let (answer, answered) = channel();
        // Fails if the thread of the client has ended, which closes the channel.
        let _ =
            commands.send(Box::new(move |state: &mut State, _: &QueueHandle<State>| state.catching_up.push(answer)));
        Some(answered)
    }
}

/// Keeps a client busy until this is dropped.
pub struct Held {
    /// Dropping it ends the command of `hold()` that waits for it.
    _go_on: Option<Sender<()>>,
    held: Arc<AtomicBool>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.held.store(false, Ordering::Relaxed);
    }
}

impl Client {
    pub fn connect(socket_name: &str) -> Self {
        let path = std::path::Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join(socket_name);
        Self::from_stream(UnixStream::connect(path).expect("connecting to the compositor"))
    }

    /// Runs on a connection that exists already.
    pub fn from_stream(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).expect("a Wayland connection");
        // While there are threads and file descriptors to be had.
        LazyLock::force(&PIPES);
        let log = Arc::new(Mutex::new(Log::default()));
        let (commands, receiver) = channel::<Command>();

        let handle = connection.clone();
        let mut state = State {
            log: log.clone(),
            registry: None,
            compositor: None,
            shm: None,
            wm_base: None,
            seat: None,
            surface: None,
            xdg_surface: None,
            toplevel: None,
            popup_role: None,
            content: None,
            draw_when_configured: true,
            single_pixel: false,
            single_pixel_manager: None,
            viewporter: None,
            viewport: None,
            buffer_scale: 1,
            pointer: None,
            pointer_serial: 0,
            cursor: None,
            keyboard_serial: 0,
            key_serial: 0,
            activation: None,
            data_device_manager: None,
            data_device: None,
            selection: None,
            sources: Vec::new(),
            primary_sources: Vec::new(),
            more_types: Vec::new(),
            drag_actions: wl_data_device_manager::DndAction::Copy,
            in_flight: Vec::new(),
            button_serial: 0,
            drag_icon: None,
            drag_offer: None,
            offer: None,
            primary_offer: None,
            offers: Vec::new(),
            primary_offers: Vec::new(),
            requests_on_drop: 0,
            primary_manager: None,
            primary_device: None,
            text_input_manager: None,
            text_inputs: Vec::new(),
            input_method_manager: None,
            input_methods: Vec::new(),
            subcompositor: None,
            decoration_manager: None,
            decoration: None,
            follow_size: true,
            ignore_configures: false,
            ignored: Default::default(),
            keep_asking: false,
            popup: None,
            idle_manager: None,
            inhibitors: Vec::new(),
            grab_popups: false,
            presentation: None,
            subsurface_role: None,
            subsurface: None,
            outer_subsurface: None,
            catching_up: Vec::new(),
        };
        let thread = std::thread::spawn(move || {
            let mut queue = connection.new_event_queue::<State>();
            let qh = queue.handle();
            connection.display().get_registry(&qh, ());
            // What came while the client had nothing to do.
            let mut next: Option<Command> = None;
            // Ends when the compositor is gone or the test dropped its handle.
            loop {
                // First of all this is what makes the globals known.
                if roundtrip(&mut queue, &mut state).is_err() {
                    return;
                }
                state.in_flight.clear();
                if !state.catching_up.is_empty() {
                    // Once more, for what was sent in answer to what the client just said.
                    if roundtrip(&mut queue, &mut state).is_err() {
                        return;
                    }
                    for answer in state.catching_up.drain(..) {
                        // The test may have stopped waiting.
                        let _ = answer.send(());
                    }
                }
                if let (None, Some(manager), Some(seat)) = (&state.data_device, &state.data_device_manager, &state.seat)
                {
                    state.data_device = Some(manager.get_data_device(seat, &qh, ()));
                }
                if let (None, Some(manager), Some(seat)) = (&state.primary_device, &state.primary_manager, &state.seat)
                {
                    state.primary_device = Some(manager.get_device(seat, &qh, ()));
                }
                if let Some(command) = next.take() {
                    command(&mut state, &qh);
                }
                loop {
                    match receiver.try_recv() {
                        Ok(command) => command(&mut state, &qh),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    }
                }
                // A command ends the pause, and runs after the next round trip like all others.
                match receiver.recv_timeout(Duration::from_millis(2)) {
                    Ok(command) => next = Some(command),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        let client = Self { commands: Arc::new(commands), held: Default::default(), connection: handle, log, thread };
        let catch_up = CatchUp { commands: Arc::downgrade(&client.commands), held: client.held.clone() };
        CLIENTS.with_borrow_mut(|clients| clients.push(catch_up));
        client
    }

    /// Lets go of the client like dropping it does. Its connection is closed once the thread that
    /// is returned has finished, unless the test has kept something of it.
    pub fn leave(self) -> JoinHandle<()> {
        self.thread
    }

    /// For a command that keeps the client busy by itself, until the test says so: nobody waits
    /// for the client to catch up until the result is dropped.
    pub fn mark_held(&self) -> Held {
        self.held.store(true, Ordering::Relaxed);
        Held { _go_on: None, held: self.held.clone() }
    }

    /// Keeps the client busy, not reading what the compositor sends, until the result is dropped.
    /// The receiver has something once it is.
    pub fn hold(&self) -> (Held, Receiver<()>) {
        let mut held = self.mark_held();
        let (go_on, may_go_on) = channel::<()>();
        let (busy, is_busy) = channel();
        held._go_on = Some(go_on);
        self.run(move |_, _| {
            let _ = busy.send(());
            let _ = may_go_on.recv();
        });
        (held, is_busy)
    }

    /// Runs something on the thread of the client.
    pub fn run(&self, command: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static) {
        self.commands.send(Box::new(command)).expect("the client is running");
    }

    /// Whether the compositor and the connection to it are still there.
    pub fn is_connected(&self) -> bool {
        self.commands.send(Box::new(|_, _| {})).is_ok()
    }

    pub fn log<R>(&self, read: impl FnOnce(&Log) -> R) -> R {
        read(&self.log.lock().unwrap())
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global { name, interface, version } = event else { return };
        state.log.lock().unwrap().globals.push(interface.clone());
        state.registry.get_or_insert_with(|| (registry.clone(), Vec::new())).1.push((name, interface.clone()));
        match interface.as_str() {
            "wl_compositor" => state.compositor = Some(registry.bind(name, version.min(4), qh, ())),
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "wp_single_pixel_buffer_manager_v1" => state.single_pixel_manager = Some(registry.bind(name, 1, qh, ())),
            "wp_viewporter" => state.viewporter = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => state.wm_base = Some(registry.bind(name, version.min(4), qh, ())),
            "xdg_activation_v1" => state.activation = Some(registry.bind(name, 1, qh, ())),
            "wl_seat" => state.seat = Some(registry.bind(name, version.min(5), qh, ())),
            "zwp_primary_selection_device_manager_v1" => state.primary_manager = Some(registry.bind(name, 1, qh, ())),
            "zxdg_decoration_manager_v1" => state.decoration_manager = Some(registry.bind(name, 1, qh, ())),
            "zwp_idle_inhibit_manager_v1" => state.idle_manager = Some(registry.bind(name, 1, qh, ())),
            "zwp_text_input_manager_v3" => state.text_input_manager = Some(registry.bind(name, 1, qh, ())),
            "zwp_input_method_manager_v2" => state.input_method_manager = Some(registry.bind(name, 1, qh, ())),
            "wp_presentation" => state.presentation = Some(registry.bind(name, version.min(2), qh, ())),
            "wl_subcompositor" => state.subcompositor = Some(registry.bind(name, 1, qh, ())),
            "wl_output" => {
                registry.bind::<wl_output::WlOutput, _, _>(name, version.min(2), qh, ());
            }
            "wl_data_device_manager" => state.data_device_manager = Some(registry.bind(name, version.min(3), qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            let asked = state.log.lock().unwrap().configures.last().map(|(w, h, _)| (*w, *h));
            if state.ignore_configures {
                state.ignored.extend(asked.map(|(width, height)| (serial, width, height)));
                return;
            }
            xdg_surface.ack_configure(serial);
            // Like a real client, follow the size the compositor asks for.
            if let (Some((width, height)), Some(content)) = (asked, &mut state.content) {
                if width > 0 && height > 0 && state.follow_size {
                    (content.0, content.1) = (width, height);
                }
            }
            if state.draw_when_configured {
                state.draw(qh);
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut log = state.log.lock().unwrap();
        match event {
            xdg_toplevel::Event::Configure { width, height, states } => {
                let states = states.as_chunks::<4>().0.iter().map(|s| u32::from_ne_bytes(*s)).collect();
                log.configures.push((width, height, states));
            }
            xdg_toplevel::Event::ConfigureBounds { width, height } => {
                let before = log.configures.len();
                log.bounds.push((before, width, height));
            }
            xdg_toplevel::Event::Close => log.close_requested = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        // Those a test binds in addition are left alone.
        if state.seat.as_ref() != Some(seat) {
            return;
        }
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(capabilities) } = event {
            if capabilities.contains(wl_seat::Capability::Pointer) {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
            if capabilities.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let event = match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                state.pointer_serial = serial;
                state.log.lock().unwrap().pointer_on = Some(surface);
                PointerEvent::Enter(surface_x, surface_y)
            }
            wl_pointer::Event::Leave { .. } => {
                state.log.lock().unwrap().pointer_on = None;
                PointerEvent::Leave
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => PointerEvent::Motion(surface_x, surface_y),
            wl_pointer::Event::Button { serial, button, state: WEnum::Value(button_state), .. } => {
                state.button_serial = serial;
                PointerEvent::Button(button, button_state == wl_pointer::ButtonState::Pressed)
            }
            wl_pointer::Event::Axis { axis: WEnum::Value(axis), value, .. } => PointerEvent::Axis(axis as u32, value),
            _ => return,
        };
        state.log.lock().unwrap().pointer.push(event);
    }
}

delegate_noop!(State: ignore xdg_activation_v1::XdgActivationV1);

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for State {
    fn event(
        state: &mut Self,
        activation_token: &xdg_activation_token_v1::XdgActivationTokenV1,
        event: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            activation_token.destroy();
            state.log.lock().unwrap().activation_tokens.push(token);
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut log = state.log.lock().unwrap();
        match event {
            wl_keyboard::Event::Enter { serial, surface, .. } => {
                state.keyboard_serial = serial;
                log.keyboard_entered.push(surface.id().protocol_id());
                log.keyboard_focus = true;
                log.selections_and_keyboard.push("keyboard");
            }
            wl_keyboard::Event::Leave { .. } => log.keyboard_focus = false,
            wl_keyboard::Event::Key { serial, key, state: WEnum::Value(key_state), .. } => {
                state.key_serial = serial;
                log.keys.push((key, key_state == wl_keyboard::KeyState::Pressed));
                let layout = log.layout;
                log.key_layouts.push(layout);
                log.keyboard.push(KeyboardEvent::Key(key, key_state == wl_keyboard::KeyState::Pressed));
                let before = log.pointer.len();
                log.pointer_before_keys.push(before);
            }
            wl_keyboard::Event::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => {
                log.layout = group;
                log.keyboard.push(KeyboardEvent::Modifiers(mods_depressed, mods_latched, mods_locked, group));
                // The first ones after `enter` belong to it.
                if log.entered_with.len() < log.keyboard_entered.len() {
                    log.entered_with.push(mods_depressed);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<text_input::ZwpTextInputV3, usize> for State {
    fn event(
        state: &mut Self,
        _: &text_input::ZwpTextInputV3,
        event: text_input::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let event = match event {
            text_input::Event::Enter { surface } if Some(&surface) == state.surface.as_ref() => "enter".into(),
            text_input::Event::Enter { .. } => "enter another surface".into(),
            text_input::Event::Leave { .. } => "leave".into(),
            text_input::Event::PreeditString { text, cursor_begin, cursor_end } => {
                format!("preedit {:?} {cursor_begin} {cursor_end}", text.unwrap_or_default())
            }
            text_input::Event::CommitString { text } => format!("commit {}", text.unwrap_or_default()),
            text_input::Event::DeleteSurroundingText { before_length, after_length } => {
                format!("delete {before_length} {after_length}")
            }
            text_input::Event::Done { serial } => format!("done {serial}"),
            other => format!("{other:?}"),
        };
        state.log.lock().unwrap().text_input.push((*index, event));
    }
}

delegate_noop!(State: ignore text_input_manager::ZwpTextInputManagerV3);

impl Dispatch<input_method::ZwpInputMethodV2, usize> for State {
    fn event(
        state: &mut Self,
        _: &input_method::ZwpInputMethodV2,
        event: input_method::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let event = match event {
            input_method::Event::Activate => "activate".into(),
            input_method::Event::Deactivate => "deactivate".into(),
            input_method::Event::SurroundingText { text, cursor, anchor } => {
                format!("surrounding {text:?} {cursor} {anchor}")
            }
            input_method::Event::TextChangeCause { cause: WEnum::Value(cause) } => format!("cause {cause:?}"),
            input_method::Event::ContentType { hint: WEnum::Value(hint), purpose: WEnum::Value(purpose) } => {
                format!("type {} {purpose:?}", hint.bits())
            }
            input_method::Event::Done => "done".into(),
            input_method::Event::Unavailable => "unavailable".into(),
            other => format!("{other:?}"),
        };
        state.log.lock().unwrap().input_method.push((*index, event));
    }
}

impl Dispatch<input_method_grab::ZwpInputMethodKeyboardGrabV2, ()> for State {
    fn event(
        state: &mut Self,
        _: &input_method_grab::ZwpInputMethodKeyboardGrabV2,
        event: input_method_grab::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let event = match event {
            input_method_grab::Event::RepeatInfo { rate, delay } => format!("repeat {rate} {delay}"),
            other => format!("{other:?}"),
        };
        state.log.lock().unwrap().input_method.push((0, event));
    }
}

delegate_noop!(State: ignore input_method_manager::ZwpInputMethodManagerV2);
delegate_noop!(State: ignore input_popup::ZwpInputPopupSurfaceV2);
impl Dispatch<wp_presentation::WpPresentation, ()> for State {
    fn event(
        state: &mut Self,
        _: &wp_presentation::WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            state.log.lock().unwrap().presentation_clock = Some(clk_id);
        }
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, u32> for State {
    fn event(
        state: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        label: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let presented = match event {
            wp_presentation_feedback::Event::Presented { .. } => true,
            wp_presentation_feedback::Event::Discarded => false,
            _ => return,
        };
        state.log.lock().unwrap().presentation.push((*label, presented));
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.log.lock().unwrap().frames += 1;
            if let (true, Some(surface)) = (state.keep_asking, &state.surface) {
                surface.frame(qh, ());
                surface.commit();
            }
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for State {
    fn event(
        state: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            state.log.lock().unwrap().shm_releases += 1;
            buffer.destroy();
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, SinglePixel> for State {
    fn event(
        state: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        _: &SinglePixel,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            state.log.lock().unwrap().single_pixel_releases += 1;
            buffer.destroy();
        }
    }
}

delegate_noop!(State: ignore wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1);
delegate_noop!(State: ignore wp_viewporter::WpViewporter);
delegate_noop!(State: ignore wp_viewport::WpViewport);
delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_region::WlRegion);

impl Dispatch<wl_surface::WlSurface, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_surface::WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_surface::Event::Enter { .. } => state.log.lock().unwrap().output_presence.push(true),
            wl_surface::Event::Leave { .. } => state.log.lock().unwrap().output_presence.push(false),
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_output::Event::Scale { factor } => state.log.lock().unwrap().output_scale = factor,
            wl_output::Event::Geometry { x, y, transform, .. } => {
                state.log.lock().unwrap().output_geometries.push((x, y, transform));
            }
            wl_output::Event::Mode { width, height, .. } => {
                state.log.lock().unwrap().output_sizes.push((width, height));
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_data_device_manager::DndAction;
        if let wl_data_device::Event::Selection { .. } = event {
            state.log.lock().unwrap().selections_and_keyboard.push("clipboard");
        }
        match event {
            // Paste right away whatever becomes the selection.
            wl_data_device::Event::Selection { id: Some(offer) } => {
                let write = read_into(state.log.clone(), |log, text| log.clipboard.push(text));
                offer.receive(TEXT.into(), write.as_fd());
                state.in_flight.push(write);
                state.offers.push(offer.clone());
                state.offer = Some(offer);
            }
            wl_data_device::Event::Selection { id: None } => state.log.lock().unwrap().no_clipboard += 1,
            wl_data_device::Event::Enter { serial, x, y, id: Some(offer), .. } => {
                offer.accept(serial, Some(TEXT.into()));
                if offer.version() >= wl_data_offer::REQ_SET_ACTIONS_SINCE {
                    offer.set_actions(DndAction::Copy, DndAction::Copy);
                }
                state.drag_offer = Some(offer);
                state.log.lock().unwrap().drag.push(format!("enter {x} {y}"));
            }
            wl_data_device::Event::Enter { x, y, id: None, .. } => {
                state.log.lock().unwrap().drag.push(format!("enter {x} {y} without an offer"));
            }
            wl_data_device::Event::Motion { x, y, .. } => {
                state.log.lock().unwrap().drag.push(format!("motion {x} {y}"));
            }
            wl_data_device::Event::Leave => {
                state.drag_offer = None;
                state.log.lock().unwrap().drag.push("leave".into());
            }
            wl_data_device::Event::Drop => {
                state.log.lock().unwrap().drag.push("drop".into());
                if let Some(offer) = state.drag_offer.take() {
                    ask_often(&offer, state.requests_on_drop, |fd| offer.receive(TEXT.into(), fd));
                    let write = read_into(state.log.clone(), |log, text| log.dropped.push(text));
                    offer.receive(TEXT.into(), write.as_fd());
                    offer.finish();
                    state.in_flight.push(write);
                }
            }
            _ => {}
        }
    }

    event_created_child!(State, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_data_source::WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let end = match &event {
            wl_data_source::Event::Cancelled => Some("cancelled"),
            wl_data_source::Event::DndDropPerformed => Some("performed"),
            wl_data_source::Event::DndFinished => Some("finished"),
            _ => None,
        };
        state.log.lock().unwrap().drag_ends.extend(end);
        if let wl_data_source::Event::Target { mime_type } = &event {
            state.log.lock().unwrap().targets.push(mime_type.clone());
        }
        let told = match &event {
            wl_data_source::Event::Action { dnd_action } => Some(format!("action {}", u32::from(*dnd_action))),
            wl_data_source::Event::DndDropPerformed => Some("drop performed".into()),
            wl_data_source::Event::DndFinished => Some("finished".into()),
            wl_data_source::Event::Cancelled => Some("cancelled".into()),
            _ => None,
        };
        state.log.lock().unwrap().source.extend(told);
        if let wl_data_source::Event::Send { fd, .. } = event {
            state.log.lock().unwrap().asked += 1;
            let text = state.selection.clone().unwrap_or_default();
            write_patiently(fd, text.as_bytes());
        }
    }
}

delegate_noop!(State: ignore wl_data_device_manager::WlDataDeviceManager);

impl Dispatch<wl_data_offer::WlDataOffer, ()> for State {
    fn event(
        state: &mut Self,
        offer: &wl_data_offer::WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // libwayland aborts the program for these, this library lets them through.
        let too_new = match event {
            wl_data_offer::Event::SourceActions { .. } => offer.version() < wl_data_offer::EVT_SOURCE_ACTIONS_SINCE,
            wl_data_offer::Event::Action { .. } => offer.version() < wl_data_offer::EVT_ACTION_SINCE,
            _ => false,
        };
        if too_new {
            state.log.lock().unwrap().too_new.push(format!("{event:?} for version {}", offer.version()));
        }
        if let wl_data_offer::Event::Offer { mime_type } = event {
            state.log.lock().unwrap().offered_types.push(mime_type);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, Popup> for State {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &Popup,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            if state.ignore_configures {
                return;
            }
            xdg_surface.ack_configure(serial);
            if let Some((surface, width, height, color)) = &state.popup {
                let buffer = state.buffer(qh, *width, *height, *color);
                surface.attach(Some(&buffer), 0, 0);
                surface.commit();
            }
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_popup::XdgPopup,
        event: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut log = state.log.lock().unwrap();
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => log.popup_places.push((x, y, width, height)),
            xdg_popup::Event::PopupDone => log.popups_done += 1,
            xdg_popup::Event::Repositioned { token } => log.repositioned.push(token),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(State: ignore wl_subsurface::WlSubsurface);
delegate_noop!(State: ignore wl_touch::WlTouch);
delegate_noop!(State: ignore zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1);
delegate_noop!(State: ignore zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1);
delegate_noop!(State: ignore xdg_positioner::XdgPositioner);
delegate_noop!(State: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(State: ignore zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);

/// Has the source of an offer asked for its data many times, with nobody to read it.
fn ask_often(offer: &impl Proxy, times: usize, receive: impl Fn(BorrowedFd)) {
    let connection = Connection::from_backend(offer.backend().upgrade().expect("a connection"));
    let nowhere = std::fs::File::options().write(true).open("/dev/null").unwrap();
    for asked in 1..=times {
        receive(nowhere.as_fd());
        // Neither the connection nor the system takes all of the file descriptors at once.
        if asked % 100 == 0 {
            connection.roundtrip().expect("the compositor to read the requests");
        }
    }
}

/// Like that of the queue, which fails if the connection has no room for its request. That is so
/// when a command has just sent more than the compositor has read, and then this waits for it.
fn roundtrip(queue: &mut EventQueue<State>, state: &mut State) -> Result<(), DispatchError> {
    let is_full = |error: &WaylandError| match error {
        WaylandError::Io(error) => error.kind() == std::io::ErrorKind::WouldBlock,
        _ => false,
    };
    loop {
        match queue.roundtrip(state) {
            Err(DispatchError::Backend(error)) if is_full(&error) => {}
            result => return result.map(|_| ()),
        }
        while queue.flush().is_err_and(|error| is_full(&error)) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

/// Says first to copy and then to move what is offered, many times. The last one is to move it.
fn change_action_often(offer: &wl_data_offer::WlDataOffer, times: usize) {
    use wl_data_device_manager::DndAction;
    let connection = Connection::from_backend(offer.backend().upgrade().expect("a connection"));
    for changed in 1..=times {
        offer.set_actions(DndAction::Copy, DndAction::Copy);
        offer.set_actions(DndAction::Move, DndAction::Move);
        if changed % 10 == 0 {
            connection.roundtrip().expect("the compositor to read the requests");
        }
    }
}

/// Writes everything, also into a file that is non-blocking, as programs do that poll it.
fn write_patiently(fd: OwnedFd, mut data: &[u8]) {
    let mut file = std::fs::File::from(fd);
    while !data.is_empty() {
        match std::io::Write::write(&mut file, data) {
            Ok(length) => data = &data[length..],
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => return,
        }
    }
}

/// The pipes that selections come through. One thread reads them for all clients of the process:
/// thousands can be waiting at once, and that many threads cannot always be started.
struct Pipes {
    epoll: OwnedFd,
    /// By the number that epoll gives back, which none is given twice.
    waiting: Mutex<(u64, HashMap<u64, Pipe>)>,
}

/// One that the other side has not closed yet.
struct Pipe {
    read: std::fs::File,
    content: Vec<u8>,
    log: Arc<Mutex<Log>>,
    store: fn(&mut Log, String),
}

static PIPES: LazyLock<Pipes> = LazyLock::new(|| {
    // SAFETY: plain libc call, the file descriptor is owned right away.
    let epoll = unsafe {
        let fd = libc::epoll_create1(libc::EPOLL_CLOEXEC);
        assert!(fd >= 0, "epoll_create1 failed");
        OwnedFd::from_raw_fd(fd)
    };
    // It waits in deref() for this to be done.
    std::thread::Builder::new().spawn(|| PIPES.read()).expect("the thread that reads selections");
    Pipes { epoll, waiting: Default::default() }
});

impl Pipes {
    fn add(&self, pipe: Pipe) {
        let mut waiting = self.waiting.lock().unwrap();
        let (last, pipes) = &mut *waiting;
        *last += 1;
        let mut event = libc::epoll_event { events: libc::EPOLLIN as u32, u64: *last };
        let fd = pipe.read.as_raw_fd();
        // SAFETY: both file descriptors are open, and the event lives for the call.
        let added = unsafe { libc::epoll_ctl(self.epoll.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut event) };
        assert_eq!(added, 0, "epoll_ctl failed: {}", std::io::Error::last_os_error());
        pipes.insert(*last, pipe);
    }

    /// Never waits for any one pipe: one whose writer says nothing or does not close it only
    /// stays where it is, and one that is written without end gets a piece read in its turn.
    fn read(&self) {
        let mut events = [libc::epoll_event { events: 0, u64: 0 }; 64];
        let mut piece = vec![0; 64 * 1024];
        loop {
            // SAFETY: there is room for as many events as are asked for.
            let ready =
                unsafe { libc::epoll_wait(self.epoll.as_raw_fd(), events.as_mut_ptr(), events.len() as i32, -1) };
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                assert_eq!(error.kind(), ErrorKind::Interrupted, "epoll_wait failed: {error}");
                continue;
            }
            for event in &events[..ready as usize] {
                let number = event.u64;
                let Some(mut pipe) = self.waiting.lock().unwrap().1.remove(&number) else { continue };
                match pipe.read.read(&mut piece) {
                    Ok(0) => pipe.finish(&self.epoll),
                    Ok(length) => {
                        pipe.content.extend_from_slice(&piece[..length]);
                        self.waiting.lock().unwrap().1.insert(number, pipe);
                    }
                    Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                        self.waiting.lock().unwrap().1.insert(number, pipe);
                    }
                    Err(_) => pipe.finish(&self.epoll),
                }
            }
        }
    }
}

impl Pipe {
    fn finish(self, epoll: &OwnedFd) {
        // Closing it is not enough while a program that is being started still has a copy.
        // SAFETY: both file descriptors are open, and no event is needed to remove one.
        unsafe { libc::epoll_ctl(epoll.as_raw_fd(), libc::EPOLL_CTL_DEL, self.read.as_raw_fd(), std::ptr::null_mut()) };
        // What is not text reads as nothing.
        let text = String::from_utf8(self.content).unwrap_or_default();
        // A test that failed while it looked at its log must not end this thread for all others.
        (self.store)(&mut self.log.lock().unwrap_or_else(PoisonError::into_inner), text);
    }
}

/// A pipe whose content ends up in the log once the other side has written it. Returns
/// the end to write to, which has to live until the compositor got it.
fn read_into(log: Arc<Mutex<Log>>, store: fn(&mut Log, String)) -> OwnedFd {
    let mut fds = [0; 2];
    // SAFETY: plain libc call, the file descriptors are owned right away.
    let (read, write) = unsafe {
        assert_eq!(libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC), 0, "pipe2 failed");
        (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))
    };
    // Only this end: who writes may expect to be made to wait.
    // SAFETY: plain libc call on an open file descriptor.
    let set = unsafe { libc::fcntl(read.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
    assert_eq!(set, 0, "fcntl failed");
    PIPES.add(Pipe { read: read.into(), content: Vec::new(), log, store });
    write
}

impl Dispatch<primary_device::ZwpPrimarySelectionDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &primary_device::ZwpPrimarySelectionDeviceV1,
        event: primary_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let primary_device::Event::Selection { .. } = event {
            state.log.lock().unwrap().selections_and_keyboard.push("primary");
        }
        match event {
            primary_device::Event::Selection { id: Some(offer) } => {
                let write = read_into(state.log.clone(), |log, text| log.primary.push(text));
                offer.receive(TEXT.into(), write.as_fd());
                state.in_flight.push(write);
                state.primary_offers.push(offer.clone());
                state.primary_offer = Some(offer);
            }
            primary_device::Event::Selection { id: None } => state.log.lock().unwrap().no_primary += 1,
            _ => {}
        }
    }

    event_created_child!(State, primary_device::ZwpPrimarySelectionDeviceV1, [
        primary_device::EVT_DATA_OFFER_OPCODE => (primary_offer::ZwpPrimarySelectionOfferV1, ()),
    ]);
}

impl Dispatch<primary_source::ZwpPrimarySelectionSourceV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &primary_source::ZwpPrimarySelectionSourceV1,
        event: primary_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let primary_source::Event::Send { fd, .. } = event {
            state.log.lock().unwrap().asked += 1;
            let text = state.selection.clone().unwrap_or_default();
            write_patiently(fd, text.as_bytes());
        }
    }
}

delegate_noop!(State: ignore primary_manager::ZwpPrimarySelectionDeviceManagerV1);
delegate_noop!(State: ignore primary_offer::ZwpPrimarySelectionOfferV1);

/// For content that is looked at again after its buffer is gone.
impl State {
    /// Shows a new buffer in the window and destroys it right after the commit.
    pub fn paint_and_destroy(
        &self,
        qh: &QueueHandle<Self>,
        (width, height): (i32, i32),
        color: impl Fn(i32, i32) -> u32,
    ) {
        let pixels = (0..width * height).flat_map(|i| color(i % width, i / width).to_le_bytes()).collect();
        let buffer = self.buffer_of(qh, width, height, wl_shm::Format::Argb8888, pixels);
        let surface = self.surface();
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
        buffer.destroy();
    }
}
