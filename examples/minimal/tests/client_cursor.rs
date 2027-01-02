//! Tests that `ShellSurfaceItem` shows the cursor a client asks for without another movement of
//! the pointer: a compositor bound to a window on Slint's testing backend, which tells what
//! cursor Slint gave it, and a real Wayland client that names its cursor in answer to motions.
//! `resting_pointer/` has tests of what such a client hears of the pointer when windows change
//! under it, and `resize_frames/` of what the frames show while it is resized or has commits that
//! take turns, which take the same.
//!
//! `cargo test -p minimal --test client_cursor` runs all of them, with `-- <part of a name>`
//! only those whose name contains the argument.

mod resize_frames;
mod resting_pointer;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use i_slint_backend_testing::testing_backend::TestingWindow;
use i_slint_core::cursor::MouseCursorInner;
use i_slint_core::input::TouchPhase;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::{BuiltInMouseCursor, ClippedImage, ImageItem};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::platform::InternalEvent;
use i_slint_core::window::WindowInner;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, ModelRc};
use slint_wayland_compositor::ui::WaylandToplevel;
use slint_wayland_compositor::Compositor;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_pointer, wl_registry, wl_seat,
    wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, event_created_child, Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fifo::v1::client::{wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

// Written by the build script, apart from the UI of the example.
include!(concat!(env!("OUT_DIR"), "/shell_surface_item.rs"));

/// The UI of the example.
mod example {
    slint::include_modules!();
}

/// The size of the client's window.
const WIDTH: i32 = 200;
const HEIGHT: i32 = 100;
/// Where the item of the only toplevel is in the window.
const ITEM: (f32, f32) = (100.0, 50.0);
/// Where nothing is.
const NOWHERE: (f32, f32) = (20.0, 20.0);
/// The width and height of the picture of a cursor, and where in it the pointer is.
const CURSOR: i32 = 10;
const HOTSPOT: (i32, i32) = (3, 2);
/// Which cursor the client wants depends on the half of its window.
const TEXT: (f32, f32) = (ITEM.0 + 30.0, ITEM.1 + 40.0);
const CROSSHAIR: (f32, f32) = (ITEM.0 + 150.0, ITEM.1 + 40.0);
/// How long to wait for what is to happen. A wait ends as soon as it has happened, so this is
/// only spent on failures, and it is far more than a machine that is busy with other things needs.
const PATIENCE: Duration = Duration::from_secs(60);

/// What the client is told about the pointer, with the position on its surface.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Heard {
    Enter(f64, f64),
    Motion(f64, f64),
    Leave,
    Button(bool),
    DragEnter,
    DragMotion,
    DragLeave,
}

/// What the client asks for with the next press.
#[derive(Clone, Copy)]
enum Grab {
    Drag,
    Resize(xdg_toplevel::ResizeEdge),
}

/// What the client got and is to do, for both threads.
#[derive(Default)]
struct Shared {
    enters: AtomicU32,
    motions: AtomicU32,
    /// How often it named a cursor.
    answers: AtomicU32,
    /// Name another cursor with every motion.
    alternate: Mutex<bool>,
    /// Name this one now.
    now: Mutex<Option<Shape>>,
    heard: Mutex<Vec<Heard>>,
    /// Take the content away now, or draw it again.
    shown: Mutex<Option<bool>>,
    /// Draw in this size now.
    size: Mutex<Option<(i32, i32)>>,
    /// Draw in these sizes now, each to be applied once the one before had its frame.
    queue: Mutex<Vec<(i32, i32)>>,
    /// The size of the last commit that answered a configure and was sent.
    committed: Mutex<(i32, i32)>,
    grab: Mutex<Option<Grab>>,
    /// Have the window begin elsewhere on the surface after every motion.
    evasive: AtomicBool,
    /// Do not answer when the compositor asks for a size.
    ignores_configures: AtomicBool,
    /// Acknowledge what it asks for and draw nothing.
    only_acknowledges: AtomicBool,
    /// Destroy the window now.
    close: AtomicBool,
    /// Destroy it when a button goes down on it.
    closes_on_press: AtomicBool,
    /// Make a picture the cursor now.
    picture: AtomicBool,
}

struct Client {
    shared: Arc<Shared>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    shapes: Option<WpCursorShapeManagerV1>,
    device: Option<WpCursorShapeDeviceV1>,
    surface: Option<wl_surface::WlSurface>,
    xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    drags: Option<wl_data_device_manager::WlDataDeviceManager>,
    fifos: Option<WpFifoManagerV1>,
    data_device: Option<wl_data_device::WlDataDevice>,
    serial: u32,
    size: (i32, i32),
}

impl Client {
    /// Runs a client with a window on a thread of its own until the compositor is gone.
    fn start(compositor: &Compositor) -> Arc<Shared> {
        let shared = Arc::new(Shared::default());
        let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(compositor.socket_name());
        let connection = Connection::from_socket(UnixStream::connect(path).unwrap()).unwrap();
        let mut client = Self {
            shared: shared.clone(),
            compositor: None,
            shm: None,
            wm_base: None,
            seat: None,
            shapes: None,
            device: None,
            surface: None,
            xdg_surface: None,
            toplevel: None,
            drags: None,
            fifos: None,
            data_device: None,
            serial: 0,
            size: (WIDTH, HEIGHT),
        };
        std::thread::spawn(move || {
            let mut queue = connection.new_event_queue::<Self>();
            let qh = queue.handle();
            connection.display().get_registry(&qh, ());
            if queue.roundtrip(&mut client).is_err() {
                return;
            }
            let surface = client.compositor.as_ref().expect("wl_compositor").create_surface(&qh, ());
            let xdg_surface = client.wm_base.as_ref().expect("xdg_wm_base").get_xdg_surface(&surface, &qh, ());
            let toplevel = xdg_surface.get_toplevel(&qh, ());
            toplevel.set_title("cursor".into());
            surface.commit();
            (client.surface, client.xdg_surface, client.toplevel) = (Some(surface), Some(xdg_surface), Some(toplevel));
            let seat = client.seat.as_ref().expect("wl_seat");
            let drags = client.drags.as_ref().expect("wl_data_device_manager");
            client.data_device = Some(drags.get_data_device(seat, &qh, ()));
            let pointer = client.seat.as_ref().expect("wl_seat").get_pointer(&qh, ());
            client.device = Some(client.shapes.as_ref().expect("cursor shapes").get_pointer(&pointer, &qh, ()));
            let fifo = client.fifos.as_ref().expect("fifo").get_fifo(client.surface.as_ref().unwrap(), &qh, ());
            while queue.roundtrip(&mut client).is_ok() {
                let sizes = std::mem::take(&mut *client.shared.queue.lock().unwrap());
                for size in sizes {
                    client.size = size;
                    fifo.wait_barrier();
                    fifo.set_barrier();
                    client.draw(&qh);
                }
                if let Some(shape) = client.shared.now.lock().unwrap().take() {
                    client.name(shape);
                }
                let size = client.shared.size.lock().unwrap().take();
                if let Some(size) = size {
                    client.size = size;
                    client.draw(&qh);
                }
                let shown = client.shared.shown.lock().unwrap().take();
                if let Some(shown) = shown {
                    let surface = client.surface.as_ref().expect("a window");
                    if !shown {
                        surface.attach(None, 0, 0);
                    }
                    // Without content this asks for a configure, which `Client` answers by drawing.
                    surface.commit();
                }
                if client.shared.picture.swap(false, SeqCst) {
                    let cursor = client.compositor.as_ref().expect("wl_compositor").create_surface(&qh, ());
                    pointer.set_cursor(client.serial, Some(&cursor), HOTSPOT.0, HOTSPOT.1);
                    cursor.attach(Some(&client.buffer(&qh, CURSOR, CURSOR)), 0, 0);
                    cursor.commit();
                }
                if client.shared.close.swap(false, SeqCst) {
                    client.close();
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        shared
    }

    fn close(&self) {
        self.toplevel.as_ref().expect("a window").destroy();
        self.xdg_surface.as_ref().expect("a window").destroy();
        self.surface.as_ref().expect("a window").destroy();
    }

    fn name(&self, shape: Shape) {
        self.device.as_ref().expect("a pointer").set_shape(self.serial, shape);
        self.shared.answers.fetch_add(1, SeqCst);
    }

    fn hears(&self, heard: Heard) {
        self.shared.heard.lock().unwrap().push(heard);
        if self.shared.evasive.load(SeqCst) && matches!(heard, Heard::Motion(..)) {
            let inset = self.shared.heard.lock().unwrap().len() as i32 % 2 * 10;
            let (width, height) = self.size;
            self.xdg_surface.as_ref().expect("a window").set_window_geometry(inset, 0, width - inset, height);
            self.surface.as_ref().expect("a window").commit();
        }
    }

    fn answer(&self, x: f64) {
        let left = if *self.shared.alternate.lock().unwrap() {
            self.shared.answers.load(SeqCst) & 1 == 0
        } else {
            x < f64::from(WIDTH) / 2.0
        };
        self.name(if left { Shape::Text } else { Shape::Crosshair });
    }

    fn draw(&self, qh: &QueueHandle<Self>) {
        let (width, height) = self.size;
        let buffer = self.buffer(qh, width, height);
        let surface = self.surface.as_ref().expect("a window");
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
    }

    /// A white buffer.
    fn buffer(&self, qh: &QueueHandle<Self>, width: i32, height: i32) -> wl_buffer::WlBuffer {
        // A file of its own for each buffer, as clients can draw at the same time.
        static BUFFERS: AtomicU32 = AtomicU32::new(0);
        let name = format!("pixels-{}", BUFFERS.fetch_add(1, SeqCst));
        let path = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap()).join(name);
        let mut file = std::fs::File::options().read(true).write(true).create_new(true).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        file.write_all(&vec![0xff; (width * height * 4) as usize]).unwrap();
        let pool = self.shm.as_ref().expect("wl_shm").create_pool(file.as_fd(), width * height * 4, qh, ());
        pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Xrgb8888, qh, ())
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(
        client: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global { name, interface, .. } = event else { return };
        match interface.as_str() {
            "wl_compositor" => client.compositor = Some(registry.bind(name, 4, qh, ())),
            "wl_shm" => client.shm = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => client.wm_base = Some(registry.bind(name, 1, qh, ())),
            "wl_seat" => client.seat = Some(registry.bind(name, 5, qh, ())),
            "wl_data_device_manager" => client.drags = Some(registry.bind(name, 3, qh, ())),
            "wp_fifo_manager_v1" => client.fifos = Some(registry.bind(name, 1, qh, ())),
            "wp_cursor_shape_manager_v1" => client.shapes = Some(registry.bind(name, 2, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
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

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(
        client: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        connection: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            if client.shared.ignores_configures.load(SeqCst) {
                return;
            }
            xdg_surface.ack_configure(serial);
            if client.shared.only_acknowledges.load(SeqCst) {
                return;
            }
            client.draw(qh);
            let _ = connection.flush();
            *client.shared.committed.lock().unwrap() = client.size;
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(
        client: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter { serial, surface_x, surface_y, .. } => {
                client.hears(Heard::Enter(surface_x, surface_y));
                client.serial = serial;
                client.shared.enters.fetch_add(1, SeqCst);
                client.answer(surface_x);
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => {
                client.hears(Heard::Motion(surface_x, surface_y));
                client.shared.motions.fetch_add(1, SeqCst);
                client.answer(surface_x);
            }
            wl_pointer::Event::Leave { .. } => client.hears(Heard::Leave),
            wl_pointer::Event::Button { serial, state, .. } => {
                let pressed = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
                client.hears(Heard::Button(pressed));
                if pressed && client.shared.closes_on_press.load(SeqCst) {
                    client.close();
                }
                let grab = client.shared.grab.lock().unwrap().take();
                match grab {
                    Some(Grab::Drag) => {
                        let surface = client.surface.as_ref().expect("a window");
                        client.data_device.as_ref().unwrap().start_drag(None, surface, None, serial);
                    }
                    Some(Grab::Resize(edge)) => {
                        let seat = client.seat.as_ref().expect("wl_seat");
                        client.toplevel.as_ref().unwrap().resize(seat, serial, edge);
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Client {
    fn event(
        client: &mut Self,
        _: &wl_data_device::WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_device::Event::Enter { .. } => client.hears(Heard::DragEnter),
            wl_data_device::Event::Motion { .. } => client.hears(Heard::DragMotion),
            wl_data_device::Event::Leave => client.hears(Heard::DragLeave),
            _ => {}
        }
    }

    event_created_child!(Self, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(
        client: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure { width, height, .. } if width > 0 && height > 0 => {
                client.size = (width, height);
            }
            _ => {}
        }
    }
}

delegate_noop!(Client: wl_compositor::WlCompositor);
delegate_noop!(Client: wl_shm_pool::WlShmPool);
delegate_noop!(Client: WpCursorShapeManagerV1);
delegate_noop!(Client: WpCursorShapeDeviceV1);
delegate_noop!(Client: WpFifoManagerV1);
delegate_noop!(Client: WpFifoV1);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_seat::WlSeat);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(Client: ignore wl_data_offer::WlDataOffer);

fn run_event_loop_for(duration: Duration) {
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::SingleShot, duration, || slint::quit_event_loop().unwrap());
    slint::run_event_loop_until_quit().unwrap();
}

/// Runs the event loop until the condition holds. False if it did not within [`PATIENCE`].
fn holds_in_time(condition: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while !condition() {
        if Instant::now() >= deadline {
            return false;
        }
        run_event_loop_for(Duration::from_millis(5));
    }
    true
}

fn wait(what: &str, condition: impl Fn() -> bool) {
    assert!(holds_in_time(condition), "timed out waiting for {what}");
}

thread_local! {
    /// The windows of the test that runs.
    static SHOWN: RefCell<Vec<slint::Weak<TestWindow>>> = const { RefCell::new(Vec::new()) };
}

/// Hides the windows of a test that is over. One that is shown is kept by Slint, and with it its
/// compositor, whose socket has one of 33 names.
fn hide_windows() {
    for ui in SHOWN.take().iter().filter_map(slint::Weak::upgrade) {
        ui.hide().unwrap();
    }
}

/// A window that shows the toplevels of the compositor.
fn bound_window(compositor: &Compositor) -> TestWindow {
    let ui = TestWindow::new().unwrap();
    compositor.bind(&ui);
    ui.show().unwrap();
    SHOWN.with_borrow_mut(|shown| shown.push(ui.as_weak()));
    wait("the window of the client", || {
        ui.global::<WaylandCompositor>().get_toplevels().iter().any(|toplevel| toplevel.width == WIDTH as f32)
    });
    ui
}

fn move_to(ui: &TestWindow, (x, y): (f32, f32)) {
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
}

/// What the only finger does.
fn touch(ui: &TestWindow, phase: TouchPhase, position: (f32, f32)) {
    touch_with(ui, 0, phase, position);
}

/// What one of several fingers does.
fn touch_with(ui: &TestWindow, id: i32, phase: TouchPhase, (x, y): (f32, f32)) {
    ui.window().dispatch_event(WindowEvent::internal(InternalEvent::Touch {
        id,
        position: LogicalPoint::new(x, y),
        phase,
        event_time: None,
        history: Default::default(),
    }));
}

/// Counts the motions of a mouse that Slint handles from now on, made up or not. After the first
/// one, the linuxkms backend shows an arrow. What a finger does is none.
fn count_mouse_motions() -> Rc<Cell<u32>> {
    let motions = Rc::new(Cell::new(0));
    let count = motions.clone();
    let hook: i_slint_core::context::WindowEventHook = Box::new(move |_, event, _| {
        if matches!(event, WindowEvent::PointerMoved { .. }) {
            count.set(count.get() + 1);
        }
    });
    i_slint_core::context::set_window_event_hook(Some(hook)).unwrap();
    motions
}

/// The cursor Slint gave the window.
fn cursor(ui: &TestWindow) -> MouseCursorInner {
    let adapter = WindowInner::from_pub(ui.window()).window_adapter();
    let window = adapter.internal(i_slint_core::InternalToken).unwrap() as &dyn Any;
    window.downcast_ref::<TestingWindow>().expect("the testing backend").mouse_cursor()
}

fn wait_for_cursor(ui: &TestWindow, expected: BuiltInMouseCursor) {
    let expected = MouseCursorInner::BuiltIn(expected);
    // The name tells whether the cursor of the client did not arrive or Slint did not apply it.
    assert!(
        holds_in_time(|| cursor(ui) == expected),
        "timed out waiting for {expected:?}: the window has {:?}, the UI was told {:?}",
        cursor(ui),
        ui.global::<WaylandCompositor>().get_cursor_name(),
    );
}

fn cursor_follows_the_client() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    move_to(&ui, NOWHERE);
    // Entering is one movement, each of the others one more.
    move_to(&ui, TEXT);
    wait_for_cursor(&ui, BuiltInMouseCursor::Text);
    move_to(&ui, CROSSHAIR);
    wait_for_cursor(&ui, BuiltInMouseCursor::Crosshair);
    move_to(&ui, TEXT);
    wait_for_cursor(&ui, BuiltInMouseCursor::Text);
    // The pointer rests.
    *client.now.lock().unwrap() = Some(Shape::Help);
    wait_for_cursor(&ui, BuiltInMouseCursor::Help);
    run_event_loop_for(Duration::from_millis(100));
    assert_eq!((client.enters.load(SeqCst), client.motions.load(SeqCst)), (1, 2));
    // Neither a client that is out of reach nor a made-up motion brings its cursor back.
    move_to(&ui, NOWHERE);
    *client.now.lock().unwrap() = Some(Shape::Text);
    run_event_loop_for(Duration::from_millis(100));
    assert_eq!(cursor(&ui), MouseCursorInner::BuiltIn(BuiltInMouseCursor::Default));
}

/// The shapes that the cursor-shape protocol adds to those of CSS.
fn cursor_shows_the_names_css_does_not_have() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    move_to(&ui, TEXT);
    wait_for_cursor(&ui, BuiltInMouseCursor::Text);
    *client.now.lock().unwrap() = Some(Shape::AllResize);
    wait_for_cursor(&ui, BuiltInMouseCursor::Move);
    *client.now.lock().unwrap() = Some(Shape::DndAsk);
    wait_for_cursor(&ui, BuiltInMouseCursor::Copy);
}

fn cursor_follows_while_a_button_is_down() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    move_to(&ui, TEXT);
    wait_for_cursor(&ui, BuiltInMouseCursor::Text);
    let position = LogicalPosition::new(TEXT.0, TEXT.1);
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    *client.now.lock().unwrap() = Some(Shape::Grabbing);
    wait_for_cursor(&ui, BuiltInMouseCursor::Grabbing);
}

fn alternating_client_comes_to_rest() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    *client.alternate.lock().unwrap() = true;
    let ui = bound_window(&compositor);
    move_to(&ui, TEXT);
    wait("the client to be entered", || client.enters.load(SeqCst) == 1);
    for step in 1..=3 {
        move_to(&ui, (TEXT.0 + step as f32, TEXT.1));
        wait("the motion", || client.motions.load(SeqCst) == step);
    }
    run_event_loop_for(Duration::from_millis(500));
    assert_eq!((client.enters.load(SeqCst), client.motions.load(SeqCst)), (1, 3));
    // The fourth answer.
    wait_for_cursor(&ui, BuiltInMouseCursor::Crosshair);
}

/// A client that names cursors, and a window that changes, while a finger is on it do not get the
/// device a mouse arrow.
fn finger_brings_up_no_mouse() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    let motions = count_mouse_motions();
    let told = |name: &str| {
        wait(name, || ui.global::<WaylandCompositor>().get_cursor_name() == name);
        run_event_loop_for(Duration::from_millis(100));
        assert_eq!(motions.get(), 0, "a mouse was made up for {name}");
    };
    touch(&ui, TouchPhase::Started, TEXT);
    told("text");
    touch(&ui, TouchPhase::Moved, CROSSHAIR);
    told("crosshair");
    *client.now.lock().unwrap() = Some(Shape::Help);
    told("help");
    ui.set_desk_x(-20.0);
    run_event_loop_for(Duration::from_millis(300));
    assert_eq!(motions.get(), 0, "a mouse was made up for the window");
    touch(&ui, TouchPhase::Ended, CROSSHAIR);
    ui.set_desk_x(-40.0);
    run_event_loop_for(Duration::from_millis(300));
    assert_eq!(motions.get(), 0, "a mouse was made up after the finger");
}

/// Neither does a gesture of two fingers that is cancelled, in an application with a handler for
/// those: the client is over the middle between them and would name another cursor there.
fn gesture_brings_up_no_mouse() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    ui.set_gestures(true);
    let motions = count_mouse_motions();
    touch(&ui, TouchPhase::Started, TEXT);
    wait("the name", || ui.global::<WaylandCompositor>().get_cursor_name() == "text");
    let beside = (TEXT.0 + 270.0, TEXT.1);
    touch_with(&ui, 1, TouchPhase::Started, beside);
    touch_with(&ui, 1, TouchPhase::Moved, (beside.0 + 20.0, beside.1));
    touch_with(&ui, 1, TouchPhase::Cancelled, (beside.0 + 20.0, beside.1));
    wait("the end of the press", || client.heard.lock().unwrap().contains(&Heard::Leave));
    run_event_loop_for(Duration::from_millis(100));
    assert_eq!(motions.get(), 0, "a mouse was made up after the gesture");
}

/// With both a mouse and a touch screen, what was used last counts.
fn mouse_after_a_finger() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    touch(&ui, TouchPhase::Started, TEXT);
    wait("the finger", || client.enters.load(SeqCst) == 1);
    touch(&ui, TouchPhase::Ended, TEXT);
    run_event_loop_for(Duration::from_millis(100));

    move_to(&ui, CROSSHAIR);
    wait_for_cursor(&ui, BuiltInMouseCursor::Crosshair);
    *client.now.lock().unwrap() = Some(Shape::Help);
    wait_for_cursor(&ui, BuiltInMouseCursor::Help);

    let motions = count_mouse_motions();
    touch(&ui, TouchPhase::Started, TEXT);
    wait("the name", || ui.global::<WaylandCompositor>().get_cursor_name() == "text");
    run_event_loop_for(Duration::from_millis(100));
    assert_eq!(motions.get(), 0);
}

fn only_the_window_bound_last_is_moved_in() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let first = bound_window(&compositor);
    move_to(&first, TEXT);
    wait_for_cursor(&first, BuiltInMouseCursor::Text);
    let second = bound_window(&compositor);
    let before = cursor(&first);
    *client.now.lock().unwrap() = Some(Shape::Help);
    wait("the new name", || second.global::<WaylandCompositor>().get_cursor_name() == "help");
    run_event_loop_for(Duration::from_millis(100));
    assert_eq!(cursor(&first), before);

    move_to(&second, CROSSHAIR);
    wait_for_cursor(&second, BuiltInMouseCursor::Crosshair);
    // The same window again: its items are new, and so is all that is known about the pointer.
    compositor.bind(&second);
    move_to(&second, TEXT);
    wait_for_cursor(&second, BuiltInMouseCursor::Text);
}

/// A client that names another cursor on each half of its window keeps the pointer, although where the
/// compositor would look for that is not where it is: the item is scaled, or another one shows the same
/// toplevel.
fn keeps_the_pointer(ui: &TestWindow, client: &Shared, zoom: f32) {
    let at = |(x, y): (f32, f32)| (x * zoom, y * zoom);
    client.heard.lock().unwrap().clear();
    move_to(ui, at(TEXT));
    wait("the first cursor", || client.answers.load(SeqCst) == 1);
    run_event_loop_for(Duration::from_millis(300));
    move_to(ui, at(CROSSHAIR));
    wait("the second cursor", || client.answers.load(SeqCst) == 2);
    run_event_loop_for(Duration::from_millis(300));
    assert_eq!(*client.heard.lock().unwrap(), [Heard::Enter(30.0, 40.0), Heard::Motion(150.0, 40.0)]);
}

fn scaled_item_keeps_the_pointer() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    ui.set_zoom(0.5);
    run_event_loop_for(Duration::from_millis(50));
    keeps_the_pointer(&ui, &client, 0.5);
}

fn item_with_a_twin_keeps_the_pointer() {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let ui = bound_window(&compositor);
    ui.set_twin(true);
    run_event_loop_for(Duration::from_millis(50));
    keeps_the_pointer(&ui, &client, 1.0);
}

/// The picture of that size among an item and what is in it.
fn picture_of(item: &ItemRc, (width, height): (i32, i32)) -> Option<ItemRc> {
    let size = item.geometry().size;
    let picture = item.downcast::<ImageItem>().is_some() || item.downcast::<ClippedImage>().is_some();
    if picture && (size.width, size.height) == (width as f32, height as f32) {
        return Some(item.clone());
    }
    std::iter::successors(item.first_child(), ItemRc::next_sibling)
        .find_map(|child| picture_of(&child, (width, height)))
}

/// Where in the window a place in a picture of that size is.
fn place_in(ui: &TestWindow, size: (i32, i32), (x, y): (i32, i32)) -> (f32, f32) {
    let window = WindowInner::from_pub(ui.window());
    // Has Slint make the items that are due, as drawing a frame does.
    window.draw_contents(|_, _| ());
    let root = ItemRc::new_root(window.component());
    let picture = picture_of(&root, size).unwrap_or_else(|| panic!("a picture of {size:?}"));
    let origin = picture.geometry().origin;
    let place = picture.map_to_window(LogicalPoint::new(origin.x + x as f32, origin.y + y as f32));
    (place.x, place.y)
}

/// The picture of a client for its cursor stays at a pointer that rests while the item under it is
/// scaled or rotated and moves, or while that changes how it is scaled.
fn picture_of_the_cursor_stays_at_the_pointer() {
    // How what the item is in is scaled and turned, and how the item itself is scaled.
    for (zoom, turn, item_zoom) in
        [(1.0, 0.0, 1.0), (0.5, 0.0, 1.0), (2.0, 0.0, 1.0), (1.0, 30.0, 1.0), (1.0, 0.0, 0.5)]
    {
        let compositor = Compositor::new().unwrap();
        let client = Client::start(&compositor);
        let ui = bound_window(&compositor);
        ui.set_zoom(zoom);
        ui.set_turn(turn);
        ui.set_item_zoom(item_zoom);
        run_event_loop_for(Duration::from_millis(50));
        let pointer = place_in(&ui, (WIDTH, HEIGHT), (30, 40));
        move_to(&ui, pointer);
        // Slint shows the named cursor of a scaled item with the next motion only.
        wait("the name", || ui.global::<WaylandCompositor>().get_cursor_name() == "text");
        client.picture.store(true, SeqCst);
        wait("the picture", || {
            let compositor = ui.global::<WaylandCompositor>();
            compositor.get_cursor_name() == "" && compositor.get_cursor_width() == CURSOR as f32
        });
        let stays = |when: &str| {
            run_event_loop_for(Duration::from_millis(300));
            let hotspot = place_in(&ui, (CURSOR, CURSOR), HOTSPOT);
            assert!(
                (hotspot.0 - pointer.0).abs() < 0.01 && (hotspot.1 - pointer.1).abs() < 0.01,
                "{when}, zoom {zoom}, turn {turn}, item zoom {item_zoom}: the hotspot is at {hotspot:?}, \
                 the pointer at {pointer:?}"
            );
        };
        stays("at first");
        // An item that is not scaled has its client told, which then names a cursor again.
        if (zoom, turn, item_zoom) != (1.0, 0.0, 1.0) {
            ui.set_desk_x(-20.0);
            ui.set_desk_y(10.0);
            stays("moved");
            ui.set_zoom(zoom * 0.8);
            stays("zoomed");
        }
        hide_windows();
    }
}

/// A minimized window has drawn what does not fit into the memory limit, and the compositor has held that
/// back. What an item tells it may have it look at that, and takes the row of the window out of the model:
/// Slint 1.19 panics if that happens while the items of other windows are being made.
fn window_that_is_refused_when_its_item_is_made() {
    // The item of the minimized window activates it, which ends its being minimized: what was held back is
    // looked at right away. Any other call looks at it once a second is over.
    for (focus_on_create, pause) in [(true, Duration::ZERO), (false, Duration::from_millis(1100))] {
        // What is to be held back is not anymore if the machine was too slow.
        let held_back = (0..20).any(|_| {
            let all_there = refused_while_items_are_made(focus_on_create, pause);
            hide_windows();
            all_there
        });
        assert!(held_back, "the machine is too slow, focus-on-create {focus_on_create}");
    }
}

/// One try. False if the window was refused before the items were made.
fn refused_while_items_are_made(focus_on_create: bool, pause: Duration) -> bool {
    let compositor = Compositor::new().unwrap();
    let client = Client::start(&compositor);
    let (ui, window) = resize_frames::rendering_window(&compositor);
    // No item is made before the frame at the end, that of the minimized window included.
    ui.set_focus_on_create(focus_on_create);
    let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
    refused_in_the_next_frame(&compositor, &client, &toplevels, &window, pause, |_| ())
}

/// The same for the windows of the example, which have a size to ask for when they are made if they fill
/// the screen.
fn window_that_is_refused_when_the_example_makes_its_windows() {
    let held_back = (0..20).any(|_| {
        let compositor = Compositor::new().unwrap();
        let client = Client::start(&compositor);
        let (ui, window) = resize_frames::rendering(example::MainWindow::new);
        compositor.bind(&ui);
        ui.show().unwrap();
        let toplevels = ui.global::<example::WaylandCompositor>().get_toplevels();
        wait("the window of the client", || toplevels.row_count() == 1);
        let maximize = |id| compositor.set_maximized(id, true);
        let pause = Duration::from_millis(1100);
        let all_there = refused_in_the_next_frame(&compositor, &client, &toplevels, &window, pause, maximize);
        ui.hide().unwrap();
        all_there
    });
    assert!(held_back, "the machine is too slow");
}

/// Minimizes the only window, has its client draw what is refused, opens two others and renders the first
/// frame. `prepare` is called with the id of each of the others before that. False if the window was
/// refused before the frame.
fn refused_in_the_next_frame(
    compositor: &Compositor,
    client: &Shared,
    toplevels: &ModelRc<WaylandToplevel>,
    window: &resize_frames::RenderingWindow,
    pause: Duration,
    prepare: impl Fn(u32),
) -> bool {
    // Enough for the small windows, and not for one of 300x300.
    compositor.set_shm_memory_limit(300_000);
    let minimized = toplevels.row_data(0).unwrap().id;
    compositor.set_minimized(minimized as u32, true);
    *client.size.lock().unwrap() = Some((WIDTH + 1, HEIGHT));
    wait("the first picture", || toplevels.iter().any(|toplevel| toplevel.width == (WIDTH + 1) as f32));
    // By the second time the compositor has read the first.
    for _ in 0..2 {
        *client.size.lock().unwrap() = Some((300, 300));
        wait("the client to draw", || client.size.lock().unwrap().is_none());
    }
    let clients = [Client::start(compositor), Client::start(compositor)];
    let others = || toplevels.iter().map(|toplevel| toplevel.id).filter(|id| *id != minimized).collect::<Vec<_>>();
    wait("the other windows", || others().len() == 2);
    // None of them is to draw in a size it is asked for, which could be refused as well.
    clients.iter().for_each(|client| client.ignores_configures.store(true, SeqCst));
    others().into_iter().for_each(|id| prepare(id as u32));
    if toplevels.row_count() != 3 {
        return false;
    }
    std::thread::sleep(pause);
    window.render();
    let left: Vec<_> = toplevels.iter().map(|toplevel| toplevel.id).collect();
    assert!(left.len() == 2 && !left.contains(&minimized), "{left:?} are left, {minimized} was minimized");
    true
}

const TESTS: &[(&str, fn())] = &[
    ("window_that_is_refused_when_its_item_is_made", window_that_is_refused_when_its_item_is_made),
    (
        "window_that_is_refused_when_the_example_makes_its_windows",
        window_that_is_refused_when_the_example_makes_its_windows,
    ),
    ("picture_of_the_cursor_stays_at_the_pointer", picture_of_the_cursor_stays_at_the_pointer),
    ("scaled_item_keeps_the_pointer", scaled_item_keeps_the_pointer),
    ("item_with_a_twin_keeps_the_pointer", item_with_a_twin_keeps_the_pointer),
    ("cursor_follows_the_client", cursor_follows_the_client),
    ("cursor_shows_the_names_css_does_not_have", cursor_shows_the_names_css_does_not_have),
    ("cursor_follows_while_a_button_is_down", cursor_follows_while_a_button_is_down),
    ("alternating_client_comes_to_rest", alternating_client_comes_to_rest),
    ("finger_brings_up_no_mouse", finger_brings_up_no_mouse),
    ("gesture_brings_up_no_mouse", gesture_brings_up_no_mouse),
    ("mouse_after_a_finger", mouse_after_a_finger),
    ("only_the_window_bound_last_is_moved_in", only_the_window_bound_last_is_moved_in),
    ("window_that_moves_under_the_pointer", resting_pointer::window_that_moves_under_the_pointer),
    ("scaled_window_that_moves_and_changes", resting_pointer::scaled_window_that_moves_and_changes),
    ("window_that_shrinks_under_the_pointer", resting_pointer::window_that_shrinks_under_the_pointer),
    ("another_window_comes_under_the_pointer", resting_pointer::another_window_comes_under_the_pointer),
    ("window_that_opens_under_a_resting_pointer", resting_pointer::window_that_opens_under_a_resting_pointer),
    ("window_that_closes_under_a_resting_pointer", resting_pointer::window_that_closes_under_a_resting_pointer),
    (
        "window_that_is_minimized_under_a_resting_pointer",
        resting_pointer::window_that_is_minimized_under_a_resting_pointer,
    ),
    (
        "window_that_hides_itself_under_a_resting_pointer",
        resting_pointer::window_that_hides_itself_under_a_resting_pointer,
    ),
    ("window_that_comes_back_under_a_resting_pointer", resting_pointer::window_that_comes_back_under_a_resting_pointer),
    ("window_that_closes_from_under_a_finger", resting_pointer::window_that_closes_from_under_a_finger),
    ("window_that_closes_when_it_is_pressed", resting_pointer::window_that_closes_when_it_is_pressed),
    ("pointer_that_left_is_not_looked_for", resting_pointer::pointer_that_left_is_not_looked_for),
    (
        "pointer_that_leaves_after_its_window_closed_is_not_looked_for",
        resting_pointer::pointer_that_leaves_after_its_window_closed_is_not_looked_for,
    ),
    (
        "window_is_waited_for_after_the_one_with_the_pointer_went",
        resting_pointer::window_is_waited_for_after_the_one_with_the_pointer_went,
    ),
    (
        "last_window_that_closes_leaves_nothing_to_look_for",
        resting_pointer::last_window_that_closes_leaves_nothing_to_look_for,
    ),
    ("window_that_opens_while_a_button_is_down", resting_pointer::window_that_opens_while_a_button_is_down),
    ("window_that_opens_during_a_drag", resting_pointer::window_that_opens_during_a_drag),
    ("window_that_opens_without_a_frame", resting_pointer::window_that_opens_without_a_frame),
    ("nothing_for_a_finger", resting_pointer::nothing_for_a_finger),
    ("nothing_while_a_button_is_down", resting_pointer::nothing_while_a_button_is_down),
    ("nothing_during_a_drag", resting_pointer::nothing_during_a_drag),
    ("another_window_comes_under_what_a_finger_drags", resting_pointer::another_window_comes_under_what_a_finger_drags),
    ("nothing_during_a_resize", resting_pointer::nothing_during_a_resize),
    (
        "client_that_moves_away_from_the_pointer_comes_to_rest",
        resting_pointer::client_that_moves_away_from_the_pointer_comes_to_rest,
    ),
    ("another_window_comes_after_too_many_changes", resting_pointer::another_window_comes_after_too_many_changes),
    ("one_look_after_the_last_of_many_changes", resting_pointer::one_look_after_the_last_of_many_changes),
    ("client_that_does_not_answer_is_waited_for", resting_pointer::client_that_does_not_answer_is_waited_for),
    ("resize_opposite_corner_stays_in_every_frame", resize_frames::opposite_corner_stays_in_every_frame),
    ("resize_opposite_edge_stays_in_every_frame", resize_frames::opposite_edge_stays_in_every_frame),
    ("bound_again_while_a_frame_is_rendered", resize_frames::bound_again_while_a_frame_is_rendered),
    ("resize_other_edges_show_the_size_at_once", resize_frames::other_edges_show_the_size_at_once),
    ("resize_motion_before_the_request_counts", resize_frames::motion_before_the_request_counts),
    ("resize_ends_during_slow_frames", resize_frames::resize_ends_during_slow_frames),
    ("queued_commits_survive_slow_frames", resize_frames::queued_commits_survive_slow_frames),
    ("queued_commits_go_on_without_frames", resize_frames::queued_commits_go_on_without_frames),
];

fn main() {
    // Sockets of the tests do not belong next to those of a session. The path of one is limited.
    let runtime_dir = std::env::temp_dir().join(format!("cc-{}", std::process::id()));
    std::fs::create_dir_all(&runtime_dir).unwrap();
    // SAFETY: no other thread is running yet.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir) };
    slint::platform::set_platform(Box::new(resize_frames::Backend::new())).unwrap();

    let filter: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    let mut failed = Vec::new();
    let mut count = 0;
    for (name, test) in TESTS {
        if !filter.is_empty() && !filter.iter().any(|part| name.contains(part.as_str())) {
            continue;
        }
        count += 1;
        let result = std::panic::catch_unwind(test);
        hide_windows();
        match result {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed.push(*name);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&runtime_dir);

    println!("\n{} passed, {} failed", count - failed.len(), failed.len());
    if !failed.is_empty() {
        println!("failed: {}", failed.join(", "));
        std::process::exit(1);
    }
}
