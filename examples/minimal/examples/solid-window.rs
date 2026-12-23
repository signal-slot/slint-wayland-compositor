//! A Wayland client with one window of a fixed size and a single color, in shared memory.
//!
//! `scripts/smoke-test.sh` starts it in the `minimal` compositor and looks for the color on
//! the screen. It runs until its window is closed or the compositor is gone.

use std::io::Write;
use std::os::fd::AsFd;

use wayland_client::protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

// The script knows these as well.
const WIDTH: i32 = 320;
const HEIGHT: i32 = 240;
const COLOR: u32 = 0xffff00ff;

#[derive(Default)]
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    decoration_manager: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    surface: Option<wl_surface::WlSurface>,
    drawn: bool,
    closed: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let connection = Connection::connect_to_env()?;
    let mut queue = connection.new_event_queue::<State>();
    let qh = queue.handle();
    connection.display().get_registry(&qh, ());
    let mut state = State::default();
    queue.roundtrip(&mut state)?;

    let surface = state.compositor.as_ref().ok_or("no wl_compositor")?.create_surface(&qh, ());
    let xdg_surface = state.wm_base.as_ref().ok_or("no xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title("solid-window".into());
    // The title bar is up to the compositor.
    let manager = state.decoration_manager.as_ref().ok_or("no zxdg_decoration_manager_v1")?;
    manager.get_toplevel_decoration(&toplevel, &qh, ()).set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
    surface.commit();
    state.surface = Some(surface);

    while !state.closed {
        queue.blocking_dispatch(&mut state)?;
    }
    Ok(())
}

impl State {
    fn create_buffer(&self, qh: &QueueHandle<Self>) -> std::io::Result<wl_buffer::WlBuffer> {
        // A file without a name in the directory that is there for such things.
        let directory = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, Into::into);
        let path = directory.join(format!("solid-window-{}", std::process::id()));
        let mut file = std::fs::File::options().read(true).write(true).create_new(true).open(&path)?;
        std::fs::remove_file(&path)?;
        file.write_all(&COLOR.to_le_bytes().repeat((WIDTH * HEIGHT) as usize))?;

        let shm = self.shm.as_ref().ok_or_else(|| std::io::Error::other("no wl_shm"))?;
        let pool = shm.create_pool(file.as_fd(), WIDTH * HEIGHT * 4, qh, ());
        let buffer = pool.create_buffer(0, WIDTH, HEIGHT, WIDTH * 4, wl_shm::Format::Argb8888, qh, ());
        pool.destroy();
        Ok(buffer)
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
        let wl_registry::Event::Global { name, interface, .. } = event else { return };
        match interface.as_str() {
            "wl_compositor" => state.compositor = Some(registry.bind(name, 1, qh, ())),
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, qh, ())),
            "zxdg_decoration_manager_v1" => state.decoration_manager = Some(registry.bind(name, 1, qh, ())),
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
        let xdg_surface::Event::Configure { serial } = event else { return };
        xdg_surface.ack_configure(serial);
        let surface = state.surface.as_ref().expect("configures follow the first commit");
        if !state.drawn {
            // The size stays the same whatever the compositor asks for, and so does the buffer.
            let buffer = state.create_buffer(qh).expect("creating the buffer");
            surface.attach(Some(&buffer), 0, 0);
            surface.damage(0, 0, WIDTH, HEIGHT);
            state.drawn = true;
        }
        surface.commit();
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
        if let xdg_toplevel::Event::Close = event {
            state.closed = true;
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(State: ignore zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);
