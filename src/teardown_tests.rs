//! What stays of dmabufs when Slint's rendering ends: the pictures of surfaces that wait for a frame,
//! and the global a client may be about to bind. Then what ends in windows that show such buffers, and
//! what comes back when Slint renders again. As in `gpu_part_tests`, whose windows these are, what
//! they show is made up. No dmabuf is imported here.

use std::os::fd::{AsFd as _, FromRawFd as _, OwnedFd};

use smithay::backend::allocator::Format;
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::{
    wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_keyboard, wl_pointer, wl_registry,
    wl_seat,
};
use wayland_client::{event_created_child, Dispatch, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner};

use super::*;
use crate::dmabuf_requests::tests::ANY_FILE_IS_A_DMABUF;

/// More of it, for what the tests here did not notice when it was broken.
#[path = "teardown_gap_tests.rs"]
mod teardown_gap_tests;

const SIZE: (u32, u32) = (WIDTH, HEIGHT);

/// What a window shows before it commits a dmabuf.
#[derive(Clone, Copy, Debug)]
enum Before {
    SharedMemory,
    SinglePixel,
}

const CASES: [(Before, Fourcc); 4] = [
    (Before::SharedMemory, Fourcc::Nv12),
    (Before::SharedMemory, Fourcc::Argb8888),
    (Before::SinglePixel, Fourcc::Nv12),
    (Before::SinglePixel, Fourcc::Argb8888),
];

impl Window {
    /// The buffer of 4x4 pixels in shared memory of the surface that comes with the fixture.
    fn shared_memory(&self) -> WlBuffer {
        with_renderer_surface_state(&self.f.surface, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap()
    }

    fn show(&mut self, part: &Part, before: Before) {
        match before {
            Before::SharedMemory => self.put(&part.server, &self.shared_memory()),
            Before::SinglePixel => {
                let qh = self.queue.handle();
                let pixels: WpSinglePixelBufferManagerV1 = self.globals.bind(&qh, 1..=1, ()).unwrap();
                let pixel = pixels.create_u32_rgba_buffer(0, 0, 0, u32::MAX, &qh, ());
                part.client.attach(Some(&pixel), 0, 0);
                part.client.commit();
                // Which applies the commit of a subsurface.
                self.main.client.commit();
                self.dispatch();
            }
        }
    }

    /// A buffer that has no texture before the next frame.
    fn waiting_buffer(&mut self, format: Fourcc) -> WlBuffer {
        if format == Fourcc::Nv12 {
            self.f.nv12(SIZE, 1)
        } else {
            self.f.buffer_without_texture()
        }
    }

    fn has_image(&self, surface: &WlSurface) -> bool {
        self.f.state.images.contains_key(&surface.id())
    }
}

#[test]
fn a_window_that_waited_for_its_texture_goes_with_its_old_picture() {
    for (before, format) in CASES {
        let Some(mut w) = Window::new() else { return };
        let (main, other) = (w.main.server.clone(), w.another_window());
        let shm = w.shared_memory();
        w.put(&other, &shm);
        let part = Part { client: w.main.client.clone(), server: main.clone() };
        w.show(&part, before);
        w.f.state.refresh();
        let id = w.id_of(&main);
        w.f.state.activate(id);
        w.f.state.pointer_motion(id, 0.0, 0.0);
        w.f.state.refresh();
        assert_eq!(w.f.state.seat.get_pointer().unwrap().current_focus(), Some(main.clone()));

        let dmabuf = w.waiting_buffer(format);
        w.put(&main, &dmabuf);
        w.f.state.refresh();
        assert_eq!(w.f.state.pending_imports, std::slice::from_ref(&main));
        assert!(w.has_image(&main) && w.is_active(&main), "{before:?}, {format:?}: until there is a frame");
        w.f.state.events.clear();

        w.f.state.rendering_teardown();
        w.f.state.refresh();
        assert!(!w.has_image(&main), "{before:?}, {format:?}: an old picture is left");
        assert_eq!(w.f.state.shm_memory.of(&main), 0);
        let events = std::mem::take(&mut w.f.state.events);
        assert!(events.iter().any(|queued| matches!(queued.event, Event::ToplevelRemoved(gone) if gone == id)));
        assert!(!events.iter().any(|queued| matches!(queued.event, Event::BufferRefused(_))));
        // The keyboard and the pointer do not go on into what is gone.
        assert!(!w.is_active(&main) && w.is_active(&other), "{before:?}, {format:?}");
        assert_eq!(w.keyboard_focus(), Some(other.clone()), "{before:?}, {format:?}");
        assert_eq!(w.f.state.seat.get_pointer().unwrap().current_focus(), None, "{before:?}, {format:?}");
        assert!(w.has_image(&other), "a window in shared memory stays");

        // It is a window like any other with its next commit.
        w.put(&main, &shm);
        w.f.state.refresh();
        assert!(w.has_image(&main) && w.f.state.unshown.is_empty() && w.f.state.lost.is_empty());
        w.f.state.activate(id);
        assert_eq!(w.keyboard_focus(), Some(main.clone()));
    }
}

#[test]
fn a_subsurface_that_waited_leaves_the_size_of_its_window() {
    for (before, format) in CASES {
        let Some(mut w) = Window::new() else { return };
        w.show(&Part { client: w.main.client.clone(), server: w.main.server.clone() }, Before::SharedMemory);
        let part = w.subsurface(&w.main.client.clone(), 2, 2);
        w.show(&part, before);
        w.commit();
        assert_eq!(surfaces(&w.told()), [w.main.server.id(), part.server.id()]);
        let dmabuf = w.waiting_buffer(format);
        w.put(&part.server, &dmabuf);
        w.commit();
        w.told();
        assert_eq!(w.size(), (2 + WIDTH as i32, 2 + HEIGHT as i32));

        w.f.state.rendering_teardown();
        assert_eq!(surfaces(&w.told()), [w.main.server.id()], "{before:?}, {format:?}");
        assert_eq!(w.size(), (4, 4), "{before:?}, {format:?}");
    }
}

/// It is still in the list of those that wait.
#[test]
fn a_surface_that_got_another_buffer_meanwhile_keeps_its_picture() {
    for format in [Fourcc::Nv12, Fourcc::Argb8888] {
        let Some(mut w) = Window::new() else { return };
        let main = w.main.server.clone();
        let (dmabuf, shm) = (w.waiting_buffer(format), w.shared_memory());
        for buffer in [&shm, &dmabuf, &shm] {
            w.put(&main, buffer);
            w.f.state.refresh();
        }
        assert!(w.f.state.pending_imports.contains(&main));
        w.f.state.events.clear();
        w.f.state.rendering_teardown();
        assert_eq!(surfaces(&w.told()), [main.id()], "{format:?}");
        assert!(w.f.state.lost.is_empty() && w.f.state.shm_memory.of(&main) > 0);
    }
}

/// What a client is told that asks for a buffer.
#[derive(Default)]
struct Asker {
    failed: usize,
    created: usize,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Asker {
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

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for Asker {
    fn event(
        asker: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_buffer_params_v1::Event::Failed => asker.failed += 1,
            _ => asker.created += 1,
        }
    }

    event_created_child!(Asker, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE =>
            (wayland_client::protocol::wl_buffer::WlBuffer, ()),
    ]);
}

delegate_noop!(Asker: ignore ZwpLinuxDmabufV1);
delegate_noop!(Asker: ignore wayland_client::protocol::wl_buffer::WlBuffer);

/// A client that knows the globals there were when it connected, and has read nothing since.
type Late = (GlobalList, EventQueue<Asker>);

impl Fixture {
    fn offer(&mut self) {
        let format = Format { code: Fourcc::Xrgb8888, modifier: Modifier::Linear };
        self.state.offer_dmabufs(Some(0), vec![format]).unwrap();
    }

    fn connect(&mut self) -> Late {
        let (ours, theirs) = UnixStream::pair().unwrap();
        self.display.handle().insert_client(ours, Arc::new(ClientState::default())).unwrap();
        let client = std::thread::spawn(move || {
            let connection = Connection::from_socket(theirs).unwrap();
            registry_queue_init::<Asker>(&connection).unwrap()
        });
        serve(&mut self.display, &mut self.state, client)
    }

    /// The client binds the global and asks for a buffer that is too large, which the UI is told if an
    /// importer gets to see it. Returns what the client is told, or `None` if it is disconnected.
    fn ask(&mut self, late: Late) -> Option<Asker> {
        self.ask_for(late, crate::buffer::MAX_DIMENSION as i32 + 1, false)
    }

    /// The same with a buffer of this width, in one of the two ways.
    fn ask_for(&mut self, (globals, mut queue): Late, width: i32, immediately: bool) -> Option<Asker> {
        let client = std::thread::spawn(move || {
            let qh = queue.handle();
            let dmabuf: ZwpLinuxDmabufV1 = globals.bind(&qh, 3..=3, ()).unwrap();
            let params = dmabuf.create_params(&qh, ());
            // SAFETY: the name ends with a NUL byte, and the new descriptor belongs to nobody else.
            let fd = unsafe {
                let fd = libc::memfd_create(c"plane".as_ptr(), libc::MFD_CLOEXEC);
                assert!(fd >= 0 && libc::ftruncate(fd, 1 << 20) == 0, "no memory for the plane");
                OwnedFd::from_raw_fd(fd)
            };
            params.add(fd.as_fd(), 0, 0, width as u32 * 4, 0, 0);
            let (format, flags) = (Fourcc::Xrgb8888 as u32, zwp_linux_buffer_params_v1::Flags::empty());
            if immediately {
                params.create_immed(width, 1, format, flags, &qh, ());
            } else {
                params.create(width, 1, format, flags);
            }
            let mut asker = Asker::default();
            queue.roundtrip(&mut asker).ok().map(|_| asker)
        });
        serve(&mut self.display, &mut self.state, client)
    }

    fn is_told_of_a_refusal(&self) -> bool {
        self.state.events.iter().any(|queued| matches!(queued.event, Event::BufferRefused(_)))
    }
}

#[test]
fn a_client_that_binds_the_global_too_late_stays_and_gets_no_buffer() {
    ANY_FILE_IS_A_DMABUF.set(true);
    for is_set_up_again in [false, true] {
        let Some(mut f) = Fixture::new() else { return };
        f.offer();
        let (early, late) = (f.connect(), f.connect());
        f.ask(early).unwrap();
        assert!(f.is_told_of_a_refusal(), "the importer is asked while there is one");
        f.state.events.clear();

        f.state.rendering_teardown();
        if is_set_up_again {
            // SAFETY: the context is current, and these are its functions.
            let importer = unsafe { GpuImporter::new(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
            f.state.importer = Some(importer.unwrap());
            f.offer();
        }
        let asker = f.ask(late).expect("it was disconnected");
        assert_eq!((asker.failed, asker.created), (1, 0), "{is_set_up_again}");
        assert!(!f.is_told_of_a_refusal(), "another importer was asked");

        // Nobody is told of the global that is gone.
        let (globals, _queue) = f.connect();
        let offered = globals.contents().clone_list();
        let offered = offered.iter().filter(|global| global.interface == "zwp_linux_dmabuf_v1").count();
        assert_eq!(offered, usize::from(is_set_up_again));
    }
}

/// For `create_immed` there is no answer but to disconnect the client.
#[test]
fn a_late_client_gets_a_buffer_at_once_where_dmabufs_may_be_shown() {
    ANY_FILE_IS_A_DMABUF.set(true);
    // Whether Slint renders again, and whether dmabufs are offered then: not if it does so in software.
    for (renders, offers, stays) in [(false, false, true), (true, true, true), (true, false, false)] {
        let Some(mut f) = Fixture::new() else { return };
        f.offer();
        let late = f.connect();
        f.state.rendering_teardown();
        if renders {
            // SAFETY: the context is current, and these are its functions.
            let importer = unsafe { GpuImporter::new(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
            f.state.importer = Some(importer.unwrap());
        }
        if offers {
            f.offer();
        }
        assert_eq!(f.ask_for(late, 64, true).is_some(), stays, "{renders}, {offers}");
        assert!(f.state.importer.as_ref().is_none_or(|importer| importer.counted() == (0, 0)), "imported already");
    }
}

#[test]
fn withdrawn_globals_do_not_pile_up() {
    let Some(mut f) = Fixture::new() else { return };
    // However fast they follow each other.
    for number in 1..=5 * MAX_WITHDRAWN_GLOBALS {
        f.offer();
        f.state.rendering_teardown();
        assert_eq!(f.state.withdrawn_globals.len(), number.min(MAX_WITHDRAWN_GLOBALS));
    }
}

/// Clients use the object they have for as long as they run, and smithay ends one that makes a buffer
/// with it once its global does not exist anymore.
#[test]
fn a_withdrawn_global_is_there_for_long() {
    let Some(mut f) = Fixture::new() else { return };
    f.offer();
    let late = f.connect();
    for _ in 1..MAX_WITHDRAWN_GLOBALS {
        f.state.rendering_teardown();
        f.offer();
    }
    f.state.rendering_teardown();
    assert!(f.ask(late).is_some(), "the global does not exist anymore");
}

const BUTTON: u32 = 0x110;

delegate_noop!(Picture: ignore wl_seat::WlSeat);
delegate_noop!(Picture: ignore wl_pointer::WlPointer);
delegate_noop!(Picture: ignore wl_keyboard::WlKeyboard);
delegate_noop!(Picture: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(Picture: ignore wl_data_source::WlDataSource);
delegate_noop!(Picture: ignore wl_data_offer::WlDataOffer);
delegate_noop!(Picture: ignore xdg_positioner::XdgPositioner);
delegate_noop!(Picture: ignore xdg_popup::XdgPopup);

impl Dispatch<wl_data_device::WlDataDevice, ()> for Picture {
    fn event(
        _: &mut Self,
        _: &wl_data_device::WlDataDevice,
        _: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(Picture, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

/// A window of a client, which shows a buffer on the GPU or one in shared memory.
struct Shown {
    id: u32,
    client: wl_surface::WlSurface,
    server: WlSurface,
    role: xdg_surface::XdgSurface,
    toplevel: xdg_toplevel::XdgToplevel,
}

/// Three windows of one client. That in shared memory was active first, then the two on the GPU.
struct Desk {
    f: Fixture,
    globals: GlobalList,
    queue: EventQueue<Picture>,
    seat: wl_seat::WlSeat,
    /// In shared memory.
    memory: Shown,
    /// On the GPU, and used before `active`.
    before: Shown,
    /// On the GPU, and active.
    active: Shown,
    buffers: [WlBuffer; 2],
}

impl Fixture {
    fn put_buffer(&mut self, surface: &WlSurface, buffer: &WlBuffer) {
        self.commit_to(surface, |attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        });
    }
}

impl Desk {
    fn new() -> Option<Self> {
        let mut f = Fixture::new()?;
        f.state.has_handler = true;
        let (ours, theirs) = UnixStream::pair().unwrap();
        f.display.handle().insert_client(ours, Arc::new(ClientState::default())).unwrap();
        let client = std::thread::spawn(move || {
            let connection = Connection::from_socket(theirs).unwrap();
            let (globals, mut queue) = registry_queue_init::<Picture>(&connection).unwrap();
            let qh = queue.handle();
            let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=1, ()).unwrap();
            let shell: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).unwrap();
            let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=5, ()).unwrap();
            seat.get_pointer(&qh, ());
            seat.get_keyboard(&qh, ());
            let windows = [(); 3].map(|()| {
                let surface = compositor.create_surface(&qh, ());
                let role = shell.get_xdg_surface(&surface, &qh, ());
                let toplevel = role.get_toplevel(&qh, ());
                surface.commit();
                (surface, role, toplevel)
            });
            queue.roundtrip(&mut Picture).unwrap();
            (globals, queue, seat, windows)
        });
        let (globals, queue, seat, windows) = serve(&mut f.display, &mut f.state, client);
        let shm = with_renderer_surface_state(&f.surface, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap();
        let buffers = [f.buffer(1, false), f.buffer(2, false)];
        let mut index = 0;
        let [memory, before, active] = windows.map(|(client, role, toplevel)| {
            let entry = &f.state.toplevels[index];
            let (id, server) = (entry.id, entry.surface().clone());
            let buffer = if index == 0 { &shm } else { &buffers[index - 1] };
            f.put_buffer(&server, buffer);
            f.state.refresh();
            f.state.activate(id);
            index += 1;
            Shown { id, client, server, role, toplevel }
        });
        let mut desk = Self { f, globals, queue, seat, memory, before, active, buffers };
        desk.settle();
        desk.events();
        assert!(desk.f.state.is_active_toplevel(desk.active.id));
        assert_eq!(desk.keyboard(), Some(desk.active.server.clone()));
        Some(desk)
    }

    fn shared_memory(&self) -> WlBuffer {
        with_renderer_surface_state(&self.memory.server, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap()
    }

    /// Has the compositor handle what the client asked for.
    fn settle(&mut self) {
        self.queue.flush().unwrap();
        self.f.display.dispatch_clients(&mut self.f.state).unwrap();
        self.f.state.refresh();
        self.f.display.flush_clients().unwrap();
    }

    fn events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.f.state.events).into_iter().map(|queued| queued.event).collect()
    }

    fn keyboard(&self) -> Option<WlSurface> {
        self.f.state.seat.get_keyboard().unwrap().current_focus()
    }

    fn pointer(&self) -> Option<WlSurface> {
        self.f.state.seat.get_pointer().unwrap().current_focus()
    }

    fn press(&mut self) {
        self.f.state.pointer_motion(self.active.id, 2.0, 2.0);
        self.f.state.pointer_button(BUTTON, true);
        assert_eq!(self.pointer(), Some(self.active.server.clone()));
    }

    /// The serial of the press or menu that is going on.
    fn serial(&self) -> u32 {
        self.f.state.seat.get_pointer().unwrap().with_grab(|serial, _| serial.into()).unwrap()
    }

    /// Rendering ends, as when the window of the UI is hidden. Returns the windows the UI is told
    /// to be gone.
    fn tear_down(&mut self) -> Vec<u32> {
        self.f.state.rendering_teardown();
        self.settle();
        let gone = |event| if let Event::ToplevelRemoved(id) = event { Some(id) } else { None };
        self.events().into_iter().filter_map(gone).collect()
    }

    /// What has to be so without the windows on the GPU, whatever went on in one of them.
    fn assert_left(&mut self) {
        let mut gone = self.tear_down();
        gone.sort();
        assert_eq!(gone, [self.before.id, self.active.id]);
        self.assert_memory_is_used();
    }

    fn assert_memory_is_used(&mut self) {
        let state = &self.f.state;
        let active: Vec<u32> = state.toplevels.iter().filter(|entry| entry.is_active()).map(|entry| entry.id).collect();
        assert_eq!(active, [self.memory.id], "the active window");
        assert_eq!(self.keyboard(), Some(self.memory.server.clone()), "the keyboard");
        assert!(self.f.state.open_menu().is_none(), "a menu is open");
        assert!(self.f.state.buttons_down.is_empty(), "a button is down");
        // The window that is left can be used.
        self.f.state.pointer_motion(self.memory.id, 1.0, 1.0);
        assert_eq!(self.pointer(), Some(self.memory.server.clone()), "the pointer");
    }

    /// Slint renders again, with a new context.
    fn set_up(&mut self) {
        // SAFETY: the context is current, and these are its functions.
        unsafe { self.f.state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
        assert!(self.f.state.importer.is_some());
        self.settle();
    }

    /// A menu of the active window with a grab. It shows a buffer on the GPU, or one in shared memory.
    fn open_menu(&mut self, buffer: &WlBuffer) -> WlSurface {
        self.press();
        self.f.state.pointer_button(BUTTON, false);
        let window = self.active.role.clone();
        self.open_popup(&window, buffer).1
    }

    /// A menu like that of `open_menu()`, or a submenu if the parent is a menu.
    fn open_popup(
        &mut self,
        parent: &xdg_surface::XdgSurface,
        buffer: &WlBuffer,
    ) -> (xdg_surface::XdgSurface, WlSurface) {
        let qh = self.queue.handle();
        let compositor: wl_compositor::WlCompositor = self.globals.bind(&qh, 1..=1, ()).unwrap();
        let shell: xdg_wm_base::XdgWmBase = self.globals.bind(&qh, 1..=1, ()).unwrap();
        let positioner = shell.create_positioner(&qh, ());
        positioner.set_size(4, 4);
        positioner.set_anchor_rect(0, 0, 1, 1);
        positioner.set_anchor(Anchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        let popup = compositor.create_surface(&qh, ());
        let role = shell.get_xdg_surface(&popup, &qh, ());
        role.get_popup(Some(parent), &positioner, &qh, ()).grab(&self.seat, 0);
        popup.commit();
        self.settle();
        let owner = self.active.server.client().unwrap();
        let server: WlSurface =
            owner.object_from_protocol_id(&self.f.display.handle(), popup.id().protocol_id()).unwrap();
        self.f.put_buffer(&server, buffer);
        self.settle();
        assert!(self.f.state.open_menu().is_some());
        assert_eq!(self.keyboard(), Some(server.clone()));
        self.events();
        (role, server)
    }
}

/// The pointer and the keyboard would otherwise stay with a window the UI does not have anymore.
#[test]
fn the_focus_goes_to_a_window_that_is_still_shown() {
    let Some(mut d) = Desk::new() else { return };
    d.assert_left();
    // Nor does it come back by an id the UI may still know.
    d.f.state.activate(d.active.id);
    d.assert_memory_is_used();
    // The next one to be active is one that is shown, too.
    d.f.state.set_minimized(d.memory.id, true);
    assert_eq!(d.keyboard(), None);
}

#[test]
fn a_menu_of_a_window_that_is_gone_is_closed() {
    let Some(mut d) = Desk::new() else { return };
    let buffer = d.buffers[0].clone();
    d.open_menu(&buffer);
    d.assert_left();
}

/// The menu goes, the window stays.
#[test]
fn a_menu_that_is_gone_gives_the_keyboard_to_its_window() {
    let Some(mut d) = Desk::new() else { return };
    let shm = d.shared_memory();
    let window = d.active.server.clone();
    d.f.put_buffer(&window, &shm);
    d.settle();
    let buffer = d.buffers[0].clone();
    d.open_menu(&buffer);
    assert_eq!(d.tear_down(), [d.before.id]);
    assert!(d.f.state.open_menu().is_none());
    assert_eq!(d.keyboard(), Some(window));
    assert!(d.f.state.is_active_toplevel(d.active.id));
}

#[test]
fn a_press_on_a_window_that_is_gone_ends() {
    let Some(mut d) = Desk::new() else { return };
    d.press();
    d.assert_left();
}

#[test]
fn a_move_of_a_window_that_is_gone_ends() {
    let Some(mut d) = Desk::new() else { return };
    d.press();
    d.active.toplevel._move(&d.seat, d.serial());
    d.settle();
    let moving = |d: &Desk| d.f.state.toplevels.iter().any(|entry| entry.moving);
    assert!(moving(&d));
    d.assert_left();
    assert!(!moving(&d));
}

#[test]
fn a_resize_of_a_window_that_is_gone_ends() {
    let Some(mut d) = Desk::new() else { return };
    d.press();
    d.active.toplevel.resize(&d.seat, d.serial(), xdg_toplevel::ResizeEdge::BottomRight);
    d.settle();
    assert!(d.f.state.resize.is_some());
    d.assert_left();
    assert!(d.f.state.resize.is_none());
}

/// As for a window that is minimized or refused: what is dragged can still be dropped elsewhere.
#[test]
fn a_drag_out_of_a_window_that_is_gone_goes_on() {
    let Some(mut d) = Desk::new() else { return };
    let qh = d.queue.handle();
    let manager: wl_data_device_manager::WlDataDeviceManager = d.globals.bind(&qh, 3..=3, ()).unwrap();
    let (device, source) = (manager.get_data_device(&d.seat, &qh, ()), manager.create_data_source(&qh, ()));
    source.offer("text/plain".into());
    source.set_actions(wl_data_device_manager::DndAction::Copy);
    d.f.state.set_item_position(d.memory.id, 100.0, 0.0);
    d.f.state.set_item_position(d.active.id, 0.0, 0.0);
    d.press();
    device.start_drag(Some(&source), &d.active.client, None, d.serial());
    d.settle();
    assert!(d.f.state.dragging);
    d.tear_down();
    assert!(d.f.state.dragging, "given up");
    assert_eq!(d.keyboard(), Some(d.memory.server.clone()));
    d.f.state.pointer_motion(d.active.id, 101.0, 1.0);
    d.f.state.pointer_button(BUTTON, false);
    d.settle();
    assert!(!d.f.state.dragging);
    d.assert_memory_is_used();
}

/// Without a commit of their clients, which may be waiting for a reason to draw.
#[test]
fn the_windows_come_back_when_rendering_does() {
    let Some(mut d) = Desk::new() else { return };
    d.tear_down();
    d.set_up();
    // The importer is another one, and the textures of the last one are gone.
    let buffers = d.buffers.clone();
    for (number, buffer) in buffers.iter().enumerate() {
        d.f.make_texture(buffer, number as u8, false);
    }
    assert!(d.f.state.needs_redraw, "a frame has to come");
    d.f.state.before_rendering();
    d.settle();
    let shown: Vec<u32> = d
        .events()
        .into_iter()
        .filter_map(|event| if let Event::ToplevelChanged(toplevel) = event { Some(toplevel.id) } else { None })
        .collect();
    assert!(shown.contains(&d.before.id) && shown.contains(&d.active.id), "{shown:?}");
    d.f.state.activate(d.active.id);
    assert_eq!(d.keyboard(), Some(d.active.server.clone()));
}

/// Nor does it matter whether the client draws while nothing is rendered, or what it did before.
#[test]
fn a_window_that_was_drawn_while_nothing_rendered_comes_back() {
    let Some(mut d) = Desk::new() else { return };
    let (window, shm) = (d.active.server.clone(), d.shared_memory());
    // One that waits, and has shown something else before.
    let waits = d.f.buffer_without_texture();
    d.f.put_buffer(&window, &shm);
    d.settle();
    d.f.put_buffer(&window, &waits);
    d.assert_left();
    assert!(d.f.state.lost.contains_key(&window.id()));
    // What is drawn meanwhile is lost as well, and no reason to have the focus.
    let next = d.f.buffer_without_texture();
    d.f.put_buffer(&window, &next);
    d.settle();
    assert_eq!(d.events().len(), 0);
    d.assert_memory_is_used();

    d.set_up();
    d.f.make_texture(&next, 3, false);
    d.f.state.before_rendering();
    d.settle();
    assert!(d.f.state.images[&window.id()].1 == d.f.importer().image(&next.id()).unwrap());
    assert!(!d.f.state.lost.contains_key(&window.id()));
}

/// How a window of [`Desk`] comes to an end while it waits for its first texture.
#[derive(Clone, Copy, Debug)]
enum End {
    /// The texture cannot be made.
    Import,
    /// There is no room for the copy that is drawn of it.
    Room,
    /// Slint stops to render.
    Teardown,
}

/// The UI does not know a window that waits for its first texture, but an application can activate it
/// by the id it had before its client hid it.
#[test]
fn a_window_that_never_gets_its_first_texture_hands_on_the_keyboard() {
    for end in [End::Import, End::Room, End::Teardown] {
        let Some(mut d) = Desk::new() else { return };
        let (id, window) = (d.active.id, d.active.server.clone());
        d.f.commit_to(&window, |attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
        d.settle();
        // Configured anew, as one that was just made.
        d.active.client.commit();
        d.settle();
        assert_eq!(d.keyboard(), Some(d.before.server.clone()), "{end:?}");

        let buffer = if let End::Room = end { d.f.buffer(3, false) } else { d.f.buffer_without_texture() };
        d.f.commit_to(&window, |attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.buffer_transform = WlTransform::_180;
        });
        d.settle();
        d.f.state.activate(id);
        // Waiting is no reason to lose the focus, however long it takes.
        for _ in 0..3 {
            d.settle();
            assert!(d.f.state.is_active_toplevel(id) && d.keyboard() == Some(window.clone()), "{end:?}");
        }
        assert_eq!(d.f.state.pending_imports, std::slice::from_ref(&window), "{end:?}");

        let left = match end {
            End::Import => d.before.server.clone(),
            End::Room => {
                d.f.state.set_gpu_memory_limit(PIXELS * 4);
                d.before.server.clone()
            }
            End::Teardown => d.memory.server.clone(),
        };
        if let End::Teardown = end {
            d.tear_down();
        } else {
            d.f.frame();
            // What is refused for want of room is tried once more.
            d.f.frame();
        }
        assert!(!d.f.state.is_active_toplevel(id), "{end:?}");
        assert_eq!(d.keyboard(), Some(left), "{end:?}");

        if let End::Teardown = end {
            continue;
        }
        // Nor does it go on being tried, or have Slint render for it.
        for _ in 0..3 {
            d.f.state.refresh();
            assert!(!d.f.state.needs_redraw && d.f.state.pending_imports.is_empty(), "{end:?}");
            d.f.frame();
        }
    }
}

/// The same for one that is shown, whose next buffer gets no texture: it is tried once.
#[test]
fn a_failed_import_is_not_tried_with_every_frame() {
    let Some(mut d) = Desk::new() else { return };
    let (window, next) = (d.active.server.clone(), d.f.buffer_without_texture());
    d.f.put_buffer(&window, &next);
    d.settle();
    assert_eq!(d.keyboard(), Some(window.clone()), "until there is a frame");
    d.f.frame();
    assert_eq!(d.keyboard(), Some(d.before.server.clone()));
    // It would be shown now if it was looked at again.
    d.f.make_texture(&next, 3, false);
    for _ in 0..3 {
        d.f.state.refresh();
        assert!(!d.f.state.needs_redraw && d.f.state.pending_imports.is_empty());
        d.f.frame();
        assert!(!d.f.state.images.contains_key(&window.id()));
    }
    // With the next commit it is.
    d.f.commit_to(&window, |_, _| ());
    d.f.frame();
    assert!(d.f.state.images.contains_key(&window.id()));
}

/// Its row has to be there before the frame that shows it, as for a new one.
#[test]
fn a_subsurface_that_comes_back_has_a_row_before_its_texture() {
    let Some(mut w) = Window::new() else { return };
    let main = w.main.server.clone();
    let shm = w.shared_memory();
    w.put(&main, &shm);
    let part = w.subsurface(&w.main.client.clone(), 2, 2);
    let buffer = w.f.buffer(1, false);
    w.put(&part.server, &buffer);
    w.commit();
    let size = w.size();
    assert_eq!(surfaces(&w.told()), [main.id(), part.server.id()]);

    w.f.state.rendering_teardown();
    assert_eq!(surfaces(&w.told()), [main.id()]);
    assert_ne!(w.size(), size);
    // SAFETY: the context is current, and these are its functions.
    unsafe { w.f.state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
    let waiting = w.told();
    assert_eq!(surfaces(&waiting), [main.id(), part.server.id()]);
    assert_waits(&waiting[1], &part.server);
    assert_eq!(w.size(), size);
    w.f.make_texture(&buffer, 1, false);
    let shown = w.frame();
    w.assert_shows(&shown[1], &part.server, &buffer);
}

/// The pointer does not vanish with it.
#[test]
fn a_cursor_that_is_gone_leaves_the_default_one_until_it_comes_back() {
    let Some(mut f) = Fixture::new() else { return };
    f.state.cursor = CursorImageStatus::Surface(f.surface.clone());
    let buffer = f.buffer(1, false);
    f.attach(&buffer);
    f.frame();
    assert!(matches!(f.state.describe_cursor(), Cursor::Image { .. }));
    f.state.rendering_teardown();
    f.state.refresh();
    assert!(matches!(f.state.describe_cursor(), Cursor::Named("default")));
    // SAFETY: the context is current, and these are its functions.
    unsafe { f.state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
    f.make_texture(&buffer, 1, false);
    f.frame();
    assert!(matches!(f.state.describe_cursor(), Cursor::Image { .. }));
}

#[test]
fn a_lost_surface_that_goes_is_not_remembered() {
    for is_destroyed in [false, true] {
        let Some(mut f) = Fixture::new() else { return };
        let buffer = f.buffer(1, false);
        f.attach(&buffer);
        f.state.rendering_teardown();
        f.state.refresh();
        assert!(f.state.lost.contains_key(&f.surface.id()));
        if is_destroyed {
            let surface = f.surface.clone();
            CompositorHandler::destroyed(&mut f.state, &surface);
        } else {
            f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
        }
        assert!(f.state.lost.is_empty());
    }
}
