// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

//! Tests of the launcher's window with real Wayland clients: a compositor is bound to it on Slint's
//! testing backend, and each client runs on a thread of its own. No screen is needed.
//!
//! `cargo test -p launcher --test real_clients` runs all of them, with `-- <part of a name>` only
//! those whose name contains the argument.

slint::include_modules!();

use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use i_slint_core::window::WindowInner;
use slint::{ComponentHandle, LogicalSize, Model};
use slint_wayland_compositor::Compositor;
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// The size of the launcher's window.
const SCREEN: (f32, f32) = (640.0, 480.0);
/// How long to wait for what is to happen, which a busy machine does not need.
const PATIENCE: Duration = Duration::from_secs(60);

/// How a client opens its window.
#[derive(Clone, Copy, Debug)]
struct Opens {
    size: (i32, i32),
    /// It asks for full screen before it draws.
    fullscreen: bool,
    /// It is an input method.
    input_method: bool,
}

const SMALL: Opens = Opens { size: (200, 100), fullscreen: false, input_method: false };

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    surface: Option<wl_surface::WlSurface>,
}

/// Draws in the sizes it is sent, and says when the compositor has read that.
struct Handle {
    sizes: Sender<(i32, i32)>,
    drawn: Receiver<()>,
}

impl Handle {
    fn draw(&self, size: (i32, i32)) {
        self.sizes.send(size).unwrap();
        wait("the client to draw", || self.drawn.try_recv().is_ok());
    }
}

impl Client {
    /// Runs a client with a window until the compositor or its handle is gone.
    fn start(compositor: &Compositor, opens: Opens) -> Handle {
        let stream = if opens.input_method {
            let (ours, theirs) = UnixStream::pair().unwrap();
            compositor.add_input_method(theirs).unwrap();
            ours
        } else {
            UnixStream::connect(runtime_dir().join(compositor.socket_name())).unwrap()
        };
        let connection = Connection::from_socket(stream).unwrap();
        let (sizes, to_draw) = channel();
        let (tell_drawn, drawn) = channel();
        std::thread::spawn(move || {
            let mut queue = connection.new_event_queue();
            // It ends with its connection, as that of the compositor does with each try.
            let _ = Self::default().run(&connection, &mut queue, opens, &to_draw, &tell_drawn);
        });
        Handle { sizes, drawn }
    }

    fn run(
        mut self,
        connection: &Connection,
        queue: &mut EventQueue<Self>,
        opens: Opens,
        to_draw: &Receiver<(i32, i32)>,
        drawn: &Sender<()>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let qh = queue.handle();
        connection.display().get_registry(&qh, ());
        queue.roundtrip(&mut self)?;
        let surface = self.compositor.as_ref().expect("wl_compositor").create_surface(&qh, ());
        self.surface = Some(surface.clone());
        let xdg_surface = self.wm_base.as_ref().expect("xdg_wm_base").get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());
        if opens.fullscreen {
            toplevel.set_fullscreen(None);
        }
        surface.commit();
        // The configure, which has to be there before any content.
        queue.roundtrip(&mut self)?;
        self.draw(&qh, opens.size);
        loop {
            queue.roundtrip(&mut self)?;
            match to_draw.recv_timeout(Duration::from_millis(1)) {
                Ok(size) => {
                    self.draw(&qh, size);
                    queue.roundtrip(&mut self)?;
                    drawn.send(())?;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn draw(&self, qh: &QueueHandle<Self>, (width, height): (i32, i32)) {
        // No other client has a file of this name, as each is a thread.
        let path = runtime_dir().join(format!("pixels-{:?}", std::thread::current().id()));
        let mut file = std::fs::File::options().read(true).write(true).create_new(true).open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        file.write_all(&vec![0xff; (width * height * 4) as usize]).unwrap();
        let pool = self.shm.as_ref().expect("wl_shm").create_pool(file.as_fd(), width * height * 4, qh, ());
        let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Xrgb8888, qh, ());
        let surface = self.surface.as_ref().expect("a window");
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, width, height);
        surface.commit();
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
        _: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // It keeps its size whatever it is asked for.
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
        }
    }
}

delegate_noop!(Client: wl_compositor::WlCompositor);
delegate_noop!(Client: wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);

fn runtime_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap())
}

/// Runs the event loop until the condition holds.
fn wait(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        slint::Timer::single_shot(Duration::from_millis(5), || slint::quit_event_loop().unwrap());
        slint::run_event_loop_until_quit().unwrap();
    }
}

/// A minimized window has drawn what does not fit into the memory limit, and the compositor has held that
/// back. Any call may have it look at that, and takes the row of the window out of the model: Slint 1.19
/// panics if that happens while the launcher's items for the windows are being made.
fn window_that_is_refused_when_the_windows_are_made(fill_mode: bool, opens: Opens) {
    // What is to be held back is not anymore if the machine was too slow.
    let held_back = (0..20).any(|_| refused_while_windows_are_made(fill_mode, opens));
    assert!(held_back, "the machine is too slow");
}

/// One try. False if the window was refused before the items were made.
fn refused_while_windows_are_made(fill_mode: bool, opens: Opens) -> bool {
    let compositor = Compositor::new().unwrap();
    // Enough for the other windows, and not for one of 300x300.
    compositor.set_shm_memory_limit(300_000);
    let ui = LauncherWindow::new().unwrap();
    ui.set_fill_mode(fill_mode);
    ui.window().set_size(LogicalSize::new(SCREEN.0, SCREEN.1));
    compositor.bind(&ui);
    // Slint makes no items before the window is shown.
    let toplevels = ui.global::<WaylandCompositor>().get_toplevels();
    let client = Client::start(&compositor, SMALL);
    wait("the first window", || toplevels.row_count() == 1);
    let minimized = toplevels.row_data(0).unwrap().id;
    compositor.set_minimized(minimized as u32, true);
    client.draw((201, 100));
    client.draw((300, 300));
    let _others = [Client::start(&compositor, opens), Client::start(&compositor, opens)];
    wait("the other windows", || toplevels.iter().filter(|toplevel| toplevel.id != minimized).count() == 2);
    if toplevels.row_count() != 3 {
        return false;
    }
    // By then it looks at what it has held back.
    std::thread::sleep(Duration::from_millis(1100));
    ui.show().unwrap();
    WindowInner::from_pub(ui.window()).ensure_tree_instantiated();
    let left: Vec<_> = toplevels.iter().map(|toplevel| toplevel.id).collect();
    ui.hide().unwrap();
    assert!(left.len() == 2 && !left.contains(&minimized), "{left:?} are left, {minimized} was minimized");
    true
}

const TESTS: &[(&str, fn())] = &[
    ("refused_when_windows_are_made", || window_that_is_refused_when_the_windows_are_made(false, SMALL)),
    ("refused_when_windows_larger_than_the_screen_are_made", || {
        window_that_is_refused_when_the_windows_are_made(false, Opens { size: (700, 20), ..SMALL });
    }),
    ("refused_when_windows_that_fill_the_area_are_made", || {
        window_that_is_refused_when_the_windows_are_made(false, Opens { fullscreen: true, ..SMALL });
    }),
    ("refused_when_windows_are_made_in_full_screen_mode", || {
        window_that_is_refused_when_the_windows_are_made(true, SMALL);
    }),
    ("refused_when_windows_of_input_methods_are_made", || {
        let opens = Opens { fullscreen: true, input_method: true, ..SMALL };
        window_that_is_refused_when_the_windows_are_made(false, opens);
    }),
];

fn main() {
    // Sockets of the tests do not belong next to those of a session. The path of one is limited.
    let runtime_dir = std::env::temp_dir().join(format!("lc-{}", std::process::id()));
    std::fs::create_dir_all(&runtime_dir).unwrap();
    // SAFETY: no other thread is running yet.
    unsafe { std::env::set_var("XDG_RUNTIME_DIR", &runtime_dir) };
    i_slint_backend_testing::init_integration_test_with_system_time();

    let filter: Vec<String> = std::env::args().skip(1).filter(|argument| !argument.starts_with('-')).collect();
    let mut failed = Vec::new();
    let mut count = 0;
    for (name, test) in TESTS {
        if !filter.is_empty() && !filter.iter().any(|part| name.contains(part.as_str())) {
            continue;
        }
        count += 1;
        match std::panic::catch_unwind(test) {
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
