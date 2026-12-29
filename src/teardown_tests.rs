//! What stays of dmabufs when Slint's rendering ends: the pictures of surfaces that wait for a frame,
//! and the global a client may be about to bind. As in `gpu_part_tests`, whose windows these are, what
//! they show is made up. No dmabuf is imported here.

use std::os::fd::{AsFd as _, FromRawFd as _, OwnedFd};

use smithay::backend::allocator::Format;
use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::wl_registry;
use wayland_client::{Dispatch, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;

use super::*;
use crate::dmabuf_requests::tests::ANY_FILE_IS_A_DMABUF;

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
        assert!(w.has_image(&main) && w.f.state.unshown.is_empty());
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
        assert!(w.f.state.unshown.is_empty() && w.f.state.shm_memory.of(&main) > 0);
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

    wayland_client::event_created_child!(Asker, ZwpLinuxBufferParamsV1, [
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
    fn ask(&mut self, (globals, mut queue): Late) -> Option<Asker> {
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
            let width = crate::buffer::MAX_DIMENSION as i32 + 1;
            params.add(fd.as_fd(), 0, 0, width as u32 * 4, 0, 0);
            params.create(width, 1, Fourcc::Xrgb8888 as u32, zwp_linux_buffer_params_v1::Flags::empty());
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

#[test]
fn withdrawn_globals_do_not_pile_up() {
    let Some(mut f) = Fixture::new() else { return };
    // However fast they follow each other.
    for number in 1..=5 * MAX_WITHDRAWN_GLOBALS {
        f.offer();
        f.state.rendering_teardown();
        assert_eq!(f.state.withdrawn_globals.len(), number.min(MAX_WITHDRAWN_GLOBALS));
    }
    // And once clients had the time to read of it, the next one takes all of them along.
    f.offer();
    let late = f.connect();
    f.state.rendering_teardown();
    f.state.start -= KEEP_WITHDRAWN_GLOBALS;
    f.offer();
    f.state.rendering_teardown();
    assert_eq!(f.state.withdrawn_globals.len(), 1);
    assert!(f.ask(late).is_none(), "the global still exists");
}
