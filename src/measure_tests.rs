//! How many surfaces are looked at to measure windows when many of their subsurfaces commit. This
//! counts instead of taking the time, which is up to the machine.

use std::os::fd::{AsFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::net::UnixStream;

use smithay::reexports::wayland_server::Display;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use super::tests::serve;
use super::*;

/// The client, which acknowledges what it is told.
struct Player;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Player {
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

impl Dispatch<xdg_surface::XdgSurface, ()> for Player {
    fn event(
        _: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
        }
    }
}

delegate_noop!(Player: ignore wl_compositor::WlCompositor);
delegate_noop!(Player: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(Player: ignore wl_subsurface::WlSubsurface);
delegate_noop!(Player: ignore wl_surface::WlSurface);
delegate_noop!(Player: ignore wl_shm::WlShm);
delegate_noop!(Player: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Player: ignore wl_buffer::WlBuffer);
delegate_noop!(Player: ignore xdg_wm_base::XdgWmBase);
delegate_noop!(Player: ignore xdg_toplevel::XdgToplevel);

/// What the client keeps: its connection, a buffer of 4x4 and the subsurfaces.
struct Shown {
    queue: EventQueue<Player>,
    buffer: wl_buffer::WlBuffer,
    subsurfaces: Vec<wl_surface::WlSurface>,
}

/// Shows a window with desynchronized subsurfaces in a row, which have no content yet.
fn show(stream: UnixStream, count: i32) -> Shown {
    let connection = Connection::from_socket(stream).unwrap();
    let (globals, mut queue) = registry_queue_init::<Player>(&connection).unwrap();
    let qh = queue.handle();
    let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 1..=1, ()).unwrap();
    let subcompositor: wl_subcompositor::WlSubcompositor = globals.bind(&qh, 1..=1, ()).unwrap();
    let shell: xdg_wm_base::XdgWmBase = globals.bind(&qh, 1..=1, ()).unwrap();
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).unwrap();
    // SAFETY: plain libc calls on a file descriptor that is owned right away.
    let fd = unsafe {
        let fd = libc::memfd_create(c"test-measure".as_ptr(), libc::MFD_CLOEXEC);
        assert!(fd >= 0, "memfd_create failed");
        assert_eq!(libc::ftruncate(fd, 64), 0, "ftruncate failed");
        OwnedFd::from_raw_fd(fd)
    };
    let pool = shm.create_pool(fd.as_fd(), 64, &qh, ());
    let buffer = pool.create_buffer(0, 4, 4, 16, wl_shm::Format::Argb8888, &qh, ());

    let window = compositor.create_surface(&qh, ());
    shell.get_xdg_surface(&window, &qh, ()).get_toplevel(&qh, ());
    window.commit();
    queue.roundtrip(&mut Player).unwrap();
    let subsurfaces = (0..count).map(|index| {
        let surface = compositor.create_surface(&qh, ());
        let subsurface = subcompositor.get_subsurface(&surface, &window, &qh, ());
        subsurface.set_position(4 * index, 0);
        subsurface.set_desync();
        surface
    });
    let subsurfaces = subsurfaces.collect();
    window.attach(Some(&buffer), 0, 0);
    window.commit();
    queue.roundtrip(&mut Player).unwrap();
    Shown { queue, buffer, subsurfaces }
}

/// How many subsurfaces are looked at in a turn in which each of them gets content, and in one in
/// which each commits once more.
fn looked_at(count: i32) -> [usize; 2] {
    let mut display = Display::<State>::new().unwrap();
    let mut state = State::new(display.handle());
    let (ours, theirs) = UnixStream::pair().unwrap();
    state.insert_test_client(ours, ClientState::default());
    let client = std::thread::spawn(move || show(theirs, count));
    let mut shown = Some(serve(&mut display, &mut state, client));
    state.refresh();
    let mut turn = || {
        let before = state.looked_at.get();
        // All that arrives until `refresh()` is one turn, however often it is dispatched.
        let mut client = shown.take().unwrap();
        let client = std::thread::spawn(move || {
            for surface in &client.subsurfaces {
                surface.attach(Some(&client.buffer), 0, 0);
                surface.commit();
            }
            client.queue.roundtrip(&mut Player).unwrap();
            client
        });
        shown = Some(serve(&mut display, &mut state, client));
        state.refresh();
        // Whatever it took, the window is as large as all of them.
        assert_eq!(state.toplevels[0].window.geometry().size, Size::from((4 * count, 4)));
        state.looked_at.get() - before
    };
    let looked_at = [turn(), turn()];
    crate::tear_down(&mut display, &mut state);
    looked_at
}

#[test]
fn a_window_is_measured_once_when_all_of_its_subsurfaces_commit() {
    for count in [1, 16, 128] {
        let all = count as usize;
        // Content that is new is looked at again once it is known to be shown.
        assert_eq!(looked_at(count), [2 * all, all], "{count} subsurfaces");
    }
}
