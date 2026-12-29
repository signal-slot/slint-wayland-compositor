# Faults in other projects, to report

Written on 2026-12-29 by an agent. **Nothing here was posted.** Before you post one, check it against
the newest version of that day: the code and the trackers move.

The programs were built and run again on 2026-12-29 with the versions of `Cargo.lock` (Slint
1.19.0, wayland-backend 0.3.17, wayland-server 0.31.14, wayland-client 0.31.15, rustix 1.1.6), with
rustc 1.100.1 on Linux 6.8. Each is the `src/main.rs` of a crate of its own, edition 2024, outside
this workspace; pin the dependencies it names to those versions. Slint warns that `slint!` has no
`#[edition]`. "1.19.1" was the newest released Slint, "master" is `eb7a6e9a14` (2026-12-28). Line
numbers in Slint and wayland-rs are of 1.19.0 and 0.3.17 unless another is named.

**AI policies.** smithay and wayland-rs ask people not to use generative AI to write comments or
descriptions on their issue tracker ([AI.md](https://github.com/Smithay/smithay/blob/master/AI.md)).
Their entries here have facts and programs only: **write the text yourself**, and do not paste what
is below. rustix allows AI tools if a person reads, understands and answers for the text
([policy](https://github.com/bytecodealliance/governance/blob/main/AI_TOOL_POLICY.md)). No such rule
for those who report was found at Slint: in its entries, what comes before "This crate" can serve as
the text of an issue, once the notes on how and when something was tried or searched are edited.

[releasing.md](releasing.md#upstream) has more, not repeated here: the drafts for smithay and Slint
of an earlier task, and a wayland-backend fault with incomplete messages. Older versions of that list
(commit `f18744b`) also name two points for Slint, which were not run for this file (generated code
ignores a renamed dependency; "Cannot find requested import" does not mention a missing direct
dependency), and [slint#15233](https://github.com/slint-ui/slint/issues/15233), the late cursor, still
open. None of the faults named for this file is one of smithay's.

| # | Project | Fault | Importance for this crate |
|---|---|---|---|
| 1 | wayland-rs (cause in rustix) | Panic over a client of another PID namespace | **high** |
| 2 | Slint | Panic when `init` removes rows of the model | medium to high |
| 3 | Slint | A cancelled touch press is pressed again and can click | medium (touch) |
| 4 | Slint | With two buttons down, the second release can be lost | medium |
| 5 | Slint | `SLINT_LIVE_PREVIEW` application with a library does not start | medium (developers) |
| 6 | wayland-rs | A client leaves slowly while another holds many registries | low to medium |
| 7 | Slint | Model adapters: two faults and one wish | low |
| 8 | Slint | FemtoVG on X11: opaque gradient background drawn wrong | low |
| 9 | Slint | A hidden item gets the pointer at one point | low |

## 1. wayland-rs: panic over a client of another PID namespace

**Versions.** wayland-backend 0.3.17 (the newest), its own server implementation. `master` at
`daec126` (2026-12-09) panics too (run by an earlier task, not again; still the head on 2026-12-29).
From reading only, 0.3.3 and later call `expect` on rustix here.

**What happens.** A server in a PID namespace that cannot see its client asks
`Client::get_credentials()`. The kernel reports pid 0, rustix cannot hold that, and
`src/rs/server_impl/client.rs:314` calls `expect()` on the result:

```text
panicked at wayland-backend-0.3.17/src/rs/server_impl/client.rs:314:65:
getsockopt failed!?: Os { code: -1000, kind: Uncategorized, message: "Unknown error -1000" }
```

The error number can differ, as rustix's behaviour there is undefined. The process exits with 101.
With the `system` feature (libwayland) the same program prints `Ok((0, 1000, 1000))` and goes on.

**Expected.** `Ok` with pid 0, as with libwayland, or an error.

**Program** (`wayland-server`, and a feature `system = ["wayland-server/system"]`):

```rust
//! `pidns SOCKET` is a server that asks for the credentials of one client; `pidns SOCKET connect` is that client.
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use wayland_server::Display;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = &args[1];
    if args.len() > 2 {
        let _stream = UnixStream::connect(path).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(3));
        return;
    }
    let display = Display::<()>::new().unwrap();
    let mut handle = display.handle();
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    println!("listening");
    let (stream, _) = listener.accept().unwrap();
    let client = handle.insert_client(stream, Arc::new(())).unwrap();
    println!("{:?}", client.get_credentials(&handle).map(|c| (c.pid, c.uid, c.gid)));
    println!("still running");
}
```

Run the server in a new PID namespace and the client outside of it (`setpriv` keeps your user, or the
client cannot connect):

```sh
sudo unshare --pid --fork --mount-proc setpriv --reuid=$(id -u) --regid=$(id -g) --clear-groups ./pidns /path/sock &
./pidns /path/sock connect
```

**Known upstream?** The cause is: [rustix#1698](https://github.com/bytecodealliance/rustix/issues/1698),
open. No wayland-rs issue or pull request was found (searched on 2026-12-28).

**Hint for a fix.** Reading `SO_PEERCRED` with `libc` instead of rustix worked when an earlier task
tried it.

**This crate.** Affected at commit `317acd8`: `src/state.rs` calls `get_credentials()` for every new
toplevel of a client it did not start as an input method. The crate itself was not run in this set-up.
The planned fix (item `pid-namespace`) is to read the credentials with `libc`; catching the panic is
not one.

**Importance: high.** One ordinary client ends the compositor and all its clients, if the compositor
runs in a container or sandbox and the client outside of it.

## 2. Slint: repeater panics when `init` removes a row of its model

**Versions.** 1.19.0, 1.19.1 and master.

**What happens.** An element's `init` calls Rust code that removes a row from the model the element is
made for. The process panics:

```text
panicked at i-slint-core-1.19.0/model/repeater.rs:633:41:
index out of bounds: the len is 1 but the index is 1
```

**Expected.** No panic, and the elements match the model.

**Program** (`slint` with default features; needs a display):

```rust
use slint::{Model, VecModel};
use std::rc::Rc;

slint::slint! {
    export component Demo inherits Window {
        in property <[int]> model;
        callback act();
        for x in root.model: Rectangle {
            init => { root.act(); }
        }
    }
}

fn main() {
    let ui = Demo::new().unwrap();
    let model = Rc::new(VecModel::from(vec![1, 2]));
    ui.set_model(model.clone().into());
    ui.on_act(move || {
        if model.row_count() == 2 {
            model.remove(1);
        }
    });
    ui.run().unwrap();
}
```

**Cause.** `init` runs inside the repeater's update pass, and the removal shrinks `instances` at once,
while `update_all_instances` still loops up to the old row count. `ListView` panics the same way in
`height` / `listview_layout`, as `update_visible_instances` keeps row indices across the call.
`VecModel::set_vec` triggers it too. Doing the change from a `changed` callback does not, and neither
does `set_model` (tried by an earlier task with a longer program, not run again).

**Possible change.** A bounds check in the loop of `update_all_instances` fixes the plain `for`, not
`ListView`. Collecting the new instances and calling their `init` after the pass fixed both in an
earlier task's trial on master (i-slint-core unit tests and the interpreter test driver passed; C++
not covered). It changes when `init` runs.

**Known upstream?** No report or fix was found (searched on 2026-12-28).

**This crate.** No workaround. Whether a `Compositor` call made from `init` (`ShellSurfaceItem` calls
`activate()` there) can remove rows at once was not checked. Describing calls from callbacks is
planned (item `docs-calls-back`).

**Importance: medium to high.** It ends the application, and a compositor's UI changes windows from
callbacks. A `changed` callback or a zero `slint::Timer` avoids it.

## 3. Slint: a cancelled touch press is pressed again when a second finger lifts, and can click

**Versions.** 1.19.0 and master (simulated touches on the testing backend; no touch screen).

**What happens.** A finger is down and its press was cancelled (here a `Flickable` took it over for a
flick). A second finger touches anywhere and lifts. Slint sends a new press for the first finger,
which never left the screen: the `TouchArea` gets `down`, and `clicked` when that finger lifts. The
program prints, in part:

```text
row 2 cancel
finger 1 Ended at 250,250
row 2 down          <- nobody pressed
finger 0 Ended at 50,60
row 2 CLICKED       <- the end of a flick
```

**Expected.** A cancelled press stays cancelled until its finger lifts.

**Program** (`slint`, `i-slint-backend-testing`, `i-slint-core`, all of one version; touches have no
public event, so it sends the internal one that the winit and linuxkms backends send):

```rust
use i_slint_core::input::TouchPhase::{self, Ended, Moved, Started};
use i_slint_core::{lengths::LogicalPoint, platform::InternalEvent};
use slint::{ComponentHandle, platform::WindowEvent};

slint::slint! {
    export component List inherits Window {
        width: 300px; height: 300px;
        Flickable {
            content-height: 1000px;
            for i in 5: TouchArea {
                y: i * 100px; height: 100px;
                pointer-event(e) => { debug("row", i, e.kind); }
                clicked => { debug("row", i, "CLICKED"); }
            }
        }
    }
}

fn main() {
    i_slint_backend_testing::init_no_event_loop();
    let list = List::new().unwrap();
    list.show().unwrap();
    // Touches have no public API: this is the event Slint's backends send.
    let touch = |id: i32, phase: TouchPhase, x: f32, y: f32| {
        eprintln!("finger {id} {phase:?} at {x},{y}");
        list.window().dispatch_event(WindowEvent::internal(InternalEvent::Touch {
            id, position: LogicalPoint::new(x, y), phase, event_time: None, history: Default::default(),
        }));
        // Longer than the Flickable holds a press back.
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(500));
    };
    touch(0, Started, 50.0, 250.0);
    for y in [220.0, 180.0, 120.0, 60.0] {
        touch(0, Moved, 50.0, y); // the Flickable takes the press: the row gets `cancel`
    }
    touch(1, Started, 250.0, 250.0); // a second finger taps somewhere
    touch(1, Ended, 250.0, 250.0);
    touch(0, Ended, 50.0, 60.0);
}
```

**Cause.** `TouchState` in `internal/core/input.rs` tracks which fingers are down, not what became of
the press, and presses for the remaining finger whenever one of two is lifted (`process_ended`,
line 2625; master 2858).

**Possible changes, neither tried.** Do not press for the finger that stays; or mark that press as a
resumption, which `TouchArea` does not click for, as with `is_activation_click` on master.

**Known upstream?** No report found (searched on 2026-12-28, not all discussions). Related:
[#10843](https://github.com/slint-ui/slint/pull/10843) added the new press,
[#14876](https://github.com/slint-ui/slint/issues/14876) is about touches the system cancels,
[#834](https://github.com/slint-ui/slint/issues/834) asks for multi touch.

**This crate.** Nothing for this case, at commit `317acd8`: from reading, `ShellSurfaceItem` passes the
new press on to the client. Not run with the crate.

**Importance: medium.** A click in a client program cannot be taken back; only touch screens have it.

## 4. Slint: with two buttons down, the first release ends the grab, and the second can be lost

**Versions.** 1.19.0 and master (testing backend).

**What happens.** Press left and right on a `TouchArea` and release one. The `TouchArea` loses its
grab although a button is down. When the pointer then leaves it, the other release does not reach it:
no `up`, no `cancel`. A `TouchArea` under the pointer gets an `up` without a `down`:

```text
PointerMoved { position: LogicalPosition { x: 200.0, y: 50.0 } }
A pressed false        <- left is still down; no cancel
PointerReleased { position: LogicalPosition { x: 200.0, y: 50.0 }, button: Left }
B up left false        <- B never got a down
```

**Expected.** The `TouchArea` that got the presses keeps the pointer until the last button is up, as
it does while both are held.

**Program** (`slint` and `i-slint-backend-testing`):

```rust
use slint::platform::{PointerEventButton as Button, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};

slint::slint! {
    export component App inherits Window {
        width: 300px; height: 100px;
        for name[i] in ["A", "B"]: TouchArea {
            x: i * 150px; width: 150px;
            pointer-event(e) => { if e.kind != PointerEventKind.move { debug(name, e.kind, e.button, self.pressed); } }
            changed pressed => { debug(name, "pressed", self.pressed); }
        }
    }
}

fn main() {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    app.show().unwrap();
    let in_a = LogicalPosition::new(50.0, 50.0);
    let in_b = LogicalPosition::new(200.0, 50.0);
    let send = |event: WindowEvent| {
        eprintln!("{event:?}");
        app.window().dispatch_event(event);
        // Run the `changed` callbacks.
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
    };
    send(WindowEvent::PointerMoved { position: in_a });
    send(WindowEvent::PointerPressed { position: in_a, button: Button::Left });
    send(WindowEvent::PointerPressed { position: in_a, button: Button::Right });
    send(WindowEvent::PointerReleased { position: in_a, button: Button::Right });
    send(WindowEvent::PointerMoved { position: in_b });
    send(WindowEvent::PointerReleased { position: in_b, button: Button::Left });
}
```

**Cause.** Any release makes `TouchArea` answer `EventAccepted`, and `handle_mouse_grab` in
`internal/core/input.rs` (line 1602; master 1812) then ends the grab, whatever else is down.

**Possible change, not tried.** Keep the set of buttons that are down with the grab, end the grab only
when it is empty, and clear it on `Exit`.

**Known upstream?** No report found (searched on 2026-12-28).
[#15630](https://github.com/slint-ui/slint/pull/15630) fixed this only where the winit backend forwards
events for popups.

**This crate.** The items share which buttons are down (`ButtonsDown`), so from reading, a release
that lands on another `ShellSurfaceItem` is still passed on, and the button stays down only if it
lands on none. Work on two buttons is under way (item `chord-button`).

**Importance: medium.** A client keeps a button down, for example goes on selecting text.

## 5. Slint: an application built with `SLINT_LIVE_PREVIEW` that imports a library does not start

**Versions.** 1.19.0, 1.19.1 and master.

**What happens.** An application imports `@livelib`, a library found through the `DEP_*` metadata of a
dependency (`links`, `as_library()`, `experimental-module-builds`). Built with `SLINT_LIVE_PREVIEW=1`
and the `live-preview` feature of `slint`, it builds, and at start:

```text
error: Cannot find requested import "@livelib" in the library search path
thread 'main' panicked at liveapp/src/main.rs:
called `Result::unwrap()` on an `Err` value: Could not compile .../liveapp/ui/main.slint
```

Built without the variable, the same application runs.

**Expected.** It starts, as it does without live preview.

**Program.** Two crates next to each other. `livelib/Cargo.toml`, `build.rs`, `ui/livelib.slint` and
`src/lib.rs`:

```toml
[package]
name = "livelib"
version = "0.0.0"
edition = "2024"
publish = false
links = "livelib"

[dependencies]
slint = "=1.19.0"

[build-dependencies]
slint-build = { version = "=1.19.0", features = ["experimental-module-builds"] }
```

```rust
fn main() {
    let config = slint_build::CompilerConfiguration::new().as_library("livelib").rust_module("ui");
    slint_build::compile_with_config("ui/livelib.slint", config).unwrap();
}
```

```slint
export component Hello inherits Rectangle {
    background: #ff00ff;
}
```

```rust
pub mod ui {
    slint::include_modules!();
}
```

`liveapp/Cargo.toml`, `build.rs`, `ui/main.slint` and `src/main.rs`:

```toml
[package]
name = "liveapp"
version = "0.0.0"
edition = "2024"
publish = false

[dependencies]
livelib = { path = "../livelib" }
slint = { version = "=1.19.0", features = ["live-preview"] }

[build-dependencies]
slint-build = { version = "=1.19.0", features = ["experimental-module-builds"] }
```

```rust
fn main() {
    slint_build::compile("ui/main.slint").unwrap();
}
```

```slint
import { Hello } from "@livelib";

export component Main inherits Window {
    width: 100px;
    height: 100px;
    Hello {}
}
```

```rust
use livelib as _;
use slint::ComponentHandle;

slint::include_modules!();

fn main() {
    let ui = Main::new().unwrap();
    slint::Timer::single_shot(std::time::Duration::from_secs(2), || {
        println!("started and ran for 2 s");
        slint::quit_event_loop().unwrap();
    });
    ui.run().unwrap();
}
```

Then, with a display:

```sh
SLINT_LIVE_PREVIEW=1 cargo run -p liveapp    # with both crates in one workspace
```

**Cause.** `internal/compiler/generator/rust_live_preview.rs` (line 169; master 147) puts only
`compiler_config.library_paths` into the application. What the compiler found through `DEP_*` while
building is not among them, and the running program has no such variables.

**Hint.** The application's build script can name the path itself: read
`DEP_LIVELIB_SLINT_LIBRARY_SOURCE` and pass it to `CompilerConfiguration::with_library_paths` under
the name `livelib` (tried by an earlier task with this crate, not run again).

**Known upstream?** This fault was not found (searched on 2026-12-29).
[#14812](https://github.com/slint-ui/slint/issues/14812), open, is about another one of live preview
with libraries: globals that are exported again are missing and the build fails.

**This crate.** Nothing yet; `README.md` is to show the build script lines (item `docs-app-guides`),
with `DEP_WAYLAND_COMPOSITOR_SLINT_LIBRARY_SOURCE` and `wayland_compositor`.

**Importance: medium.** Every user of the crate who turns on live preview hits it. Releases are not
affected.

## 6. wayland-rs: a client leaves slowly while another holds many registries

**Versions.** wayland-backend 0.3.17, its own server implementation. `master` at `daec126` too (run by
an earlier task, not again). From reading only: 0.3.12 and later.

**What happens.** `Registry::cleanup()` in `src/rs/server_impl/registry.rs` compares every known
`wl_registry` with every object being destroyed. There is no request to destroy a registry, so one
client can pile them up, and the server then stands still while any other client with many objects
leaves. Release build, best of 5, a client with 50000 regions leaving:

| Registries of the other client | 1 | 1000 | 10000 |
|---|---|---|---|
| wayland-backend's own | 7.4 ms | 37 ms | 296 ms |
| `system` (libwayland 1.22) | 14 ms | 14 ms | 16 ms |

**Expected.** The time to leave does not depend on what other clients hold.

**Program** (`wayland-server`, `wayland-client`, and a feature `system = ["wayland-server/system"]`;
build with `--release`):

```rust
//! Times how long the server takes to let go of a client with REGIONS objects, while another client has
//! made a number of wl_registry objects.
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_compositor, wl_region as c_region, wl_registry};
use wayland_server::protocol::{wl_compositor::WlCompositor, wl_region::WlRegion};
use wayland_server::{Client, DataInit, Display, DisplayHandle, New};

const REGIONS: usize = 50_000;

struct Server;

impl wayland_server::GlobalDispatch<WlCompositor, ()> for Server {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, new: New<WlCompositor>, _: &(), init: &mut DataInit<'_, Self>) {
        init.init(new, ());
    }
}
impl wayland_server::Dispatch<WlCompositor, ()> for Server {
    fn request(
        _: &mut Self, _: &Client, _: &WlCompositor,
        request: wayland_server::protocol::wl_compositor::Request,
        _: &(), _: &DisplayHandle, init: &mut DataInit<'_, Self>,
    ) {
        if let wayland_server::protocol::wl_compositor::Request::CreateRegion { id } = request {
            init.init(id, ());
        }
    }
}
impl wayland_server::Dispatch<WlRegion, ()> for Server {
    fn request(
        _: &mut Self, _: &Client, _: &WlRegion, _: wayland_server::protocol::wl_region::Request,
        _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>,
    ) {
    }
}

struct App;
macro_rules! ignore {
    ($($t:ty),*) => {$(
        impl wayland_client::Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(),
                     _: &wayland_client::Connection, _: &wayland_client::QueueHandle<Self>) {}
        }
    )*};
}
ignore!(wl_registry::WlRegistry, wl_compositor::WlCompositor, c_region::WlRegion);

/// Dispatches until the client thread sets `done`.
fn serve(display: &mut Display<Server>, done: &AtomicBool) {
    while !done.load(Ordering::SeqCst) {
        display.dispatch_clients(&mut Server).unwrap();
        display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_micros(200));
    }
    display.dispatch_clients(&mut Server).unwrap();
}

/// Connects a client, runs `make` on another thread while serving it, and hands the connection back.
fn client(
    display: &mut Display<Server>,
    make: impl FnOnce(&wayland_client::Connection, &wayland_client::QueueHandle<App>) + Send + 'static,
) -> wayland_client::Connection {
    let (ours, theirs) = UnixStream::pair().unwrap();
    display.handle().insert_client(theirs, Arc::new(())).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let thread = std::thread::spawn(move || {
        let connection = wayland_client::Connection::from_socket(ours).unwrap();
        let mut queue = connection.new_event_queue::<App>();
        make(&connection, &queue.handle());
        queue.roundtrip(&mut App).unwrap();
        flag.store(true, Ordering::SeqCst);
        connection
    });
    serve(display, &done);
    thread.join().unwrap()
}

fn time_to_leave(registries: usize) -> Duration {
    let mut display = Display::<Server>::new().unwrap();
    display.handle().create_global::<Server, WlCompositor, ()>(1, ());

    let other = client(&mut display, move |connection, qh| {
        for i in 0..registries {
            connection.display().get_registry(qh, ());
            if i % 100 == 99 {
                connection.new_event_queue::<App>().roundtrip(&mut App).unwrap();
            }
        }
    });
    let leaving = client(&mut display, |connection, qh| {
        let registry = connection.display().get_registry(qh, ());
        // wl_compositor is the only global: name 1.
        let compositor: wl_compositor::WlCompositor = registry.bind(1, 1, qh, ());
        for i in 0..REGIONS {
            compositor.create_region(qh, ());
            if i % 100 == 99 {
                connection.new_event_queue::<App>().roundtrip(&mut App).unwrap();
            }
        }
    });

    drop(leaving);
    let start = Instant::now();
    display.dispatch_clients(&mut Server).unwrap();
    let took = start.elapsed();
    drop(other);
    took
}

fn main() {
    for registries in [1, 1_000, 10_000] {
        let best = (0..5).map(|_| time_to_leave(registries)).min().unwrap();
        println!("{registries:6} registries of another client: {REGIONS} objects left in {best:?}");
    }
}
```

**Hint for a fix.** Picking the `wl_registry` objects out of the destroyed ones before comparing made
the time independent of the other client when an earlier task tried it (0.3.17 and master; wayland-rs's tests were not
run).

**Known upstream?** Not found (searched on 2026-12-28).
[wayland-rs#994](https://github.com/Smithay/wayland-rs/issues/994), a client that floods requests, is a
different fault.

**This crate.** It cannot fix this. What else makes leaving slow is being looked at (item
`leave-cost`).

**Importance: low to medium.** It takes a hostile client, and it delays the others without ending
anything.

## 7. Slint: `FilterModel`, `SortModel` and `MapModel`

**Versions.** 1.19.0, 1.19.1 and master, all three points.

**a) Fault, small: a closure that changes the source model panics.** `FilterModel` and `SortModel`
(on a row change), and a `for` over a `MapModel`, have a `RefCell` borrowed while the closure runs:
"RefCell already borrowed" at `model/adapters.rs:311`, `:701` and `model/repeater.rs:762`. Changing the
model from such a closure is unusual, and at the least the documentation could forbid it (no such
note was seen next to the three). Expected: the change is taken in, or a documented rule.

**b) Fault, small: `FilterModel::new` misses changes made by its own filter.** It runs the filter over
all rows before it starts to listen. A row that the filter changes after it was looked at stays as it
was judged: the program prints `source [4, 2, 3]` and `odd    [4, 3]`, with the even 4 among the odd
numbers. Expected: `[3]`.

**c) Wish: a notification for a row that moves.** `SortModel` tells a changed place as a removal and
an insertion, as `ModelNotify` has nothing else, so a `for` makes a new element and what the old one
held is lost. That is how it is designed, not a bug: the program prints "element made for 4" after
"element made for 1, 2, 3".

**Program** (`slint` and `i-slint-backend-testing`; run with `filter`, `sort`, `map`, `missed` or
`moved`):

```rust
//! `adapters filter|sort|map`: a closure that changes its source model. `adapters missed`: a change
//! made by the filter while FilterModel::new runs it. `adapters moved`: what SortModel does to the
//! element of a row that changes its place.
use slint::{ComponentHandle, FilterModel, MapModel, Model, ModelRc, SortModel, VecModel};
use std::cell::Cell;
use std::rc::Rc;

slint::slint! {
    export component App inherits Window {
        width: 100px; height: 100px;
        in property <[int]> model;
        callback created(int);
        for x in root.model: Rectangle {
            init => { root.created(x); }
        }
    }
}

fn main() {
    i_slint_backend_testing::init_no_event_loop();
    let rows = Rc::new(VecModel::from(vec![1, 2, 3]));
    let armed = Rc::new(Cell::new(false));
    let change = {
        let (rows, armed) = (rows.clone(), armed.clone());
        move || {
            if armed.replace(false) {
                rows.set_row_data(0, 10);
            }
        }
    };
    match std::env::args().nth(1).as_deref() {
        Some("filter") => {
            let model = FilterModel::new(rows.clone(), move |_| {
                change();
                true
            });
            model.row_count();
            armed.set(true);
            rows.set_row_data(1, 20);
        }
        Some("sort") => {
            let model = SortModel::new(rows.clone(), move |a: &i32, b: &i32| {
                change();
                a.cmp(b)
            });
            model.row_data(0); // SortModel sorts when it is first read
            armed.set(true);
            rows.set_row_data(1, 20);
        }
        Some("map") => {
            let model = Rc::new(MapModel::new(rows.clone(), move |x| {
                change();
                x
            }));
            let ui = App::new().unwrap();
            ui.set_model(ModelRc::from(model));
            ui.show().unwrap();
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
            armed.set(true);
            rows.set_row_data(1, 20);
            i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
        }
        Some("missed") => {
            // Keeps the odd numbers. While it looks at the last row, it makes the first one even.
            let source = rows.clone();
            let model = FilterModel::new(rows.clone(), move |x: &i32| {
                if *x == 3 && source.row_data(0) == Some(1) {
                    source.set_row_data(0, 4);
                }
                x % 2 == 1
            });
            println!("source {:?}", rows.iter().collect::<Vec<_>>());
            println!("odd    {:?}", model.iter().collect::<Vec<_>>());
        }
        Some("moved") => {
            let ui = App::new().unwrap();
            ui.on_created(|x| println!("element made for {x}"));
            ui.set_model(ModelRc::new(SortModel::new(rows.clone(), |a: &i32, b: &i32| a.cmp(b))));
            ui.show().unwrap();
            // An event has Slint make the elements the model asks for.
            let settle = || {
                let position = slint::LogicalPosition::new(1.0, 1.0);
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
                i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(1));
            };
            settle();
            println!("row of 1 becomes 4");
            rows.set_row_data(0, 4);
            settle();
        }
        _ => panic!("filter, sort, map, missed or moved"),
    }
}
```

**Known upstream?** None of the three was found (searched on 2026-12-29).

**This crate.** The compositor is where a closure could change the model: from a closure,
`Compositor::activate()` or `set_minimized()` can lead to (a), seen by an earlier task with this crate.
With `SortModel` over the toplevels, a window that moves gets a new item and loses its position (c).
Telling users is planned (item `docs-app-guides`).

**Importance: low.**

## 8. Slint: FemtoVG on X11 draws an opaque gradient window background wrong at first

**Versions.** 1.19.0, run again. 1.19.1 and master showed the same to an earlier task. Seen on Xvfb
with Mesa's software renderer only, not on a real X server or GPU.

**What happens.** With a scale factor above 1 (winit, X11, FemtoVG), the first frames are shifted up
and the bottom of the window is black. The shift is the physical height less the logical one. It stays
until something draws the window again several times, or it is resized. 4 s after the start, 300x200
window, pixels of the middle column:

| Scale | Gradient on | Top | Middle | Bottom |
|---|---|---|---|---|
| 1 | `Window` | `#fe0000` | `#7f0080` | `#0100fe` |
| 2 | `Window` | `#800080` | `#000000` | `#000000` |
| 2 | `Rectangle` | `#ff0001` | `#800080` | `#0000fe` |
| 1.5 | `Window` | `#a90055` | `#2a00d5` | `#000000` |

**Expected.** Red at the top and blue at the bottom from the first frame.

**Program** (`slint` with `default-features = false` and `std`, `compat-1-2`, `backend-winit-x11`,
`renderer-femtovg`):

```rust
slint::slint! {
    export component Ten inherits Window {
        in property <brush> fill: @linear-gradient(180deg, #ff0000 0%, #0000ff 100%);
        in property <bool> in-rectangle;
        preferred-width: 300px;
        preferred-height: 200px;
        background: in-rectangle ? black : fill;
        if in-rectangle: Rectangle { background: fill; }
    }
}

/// `gradient [rectangle]`: the gradient is the Window's background, or with the argument a Rectangle's.
fn main() {
    let ui = Ten::new().unwrap();
    ui.set_in_rectangle(std::env::args().any(|a| a == "rectangle"));
    ui.run().unwrap();
}
```

```sh
Xvfb :97 -screen 0 800x600x24 &
env -u WAYLAND_DISPLAY DISPLAY=:97 SLINT_SCALE_FACTOR=2 ./gradient &
sleep 4; ffmpeg -f x11grab -video_size 800x600 -i :97 -frames:v 1 shot.png
```

**Cause.** In `internal/renderers/femtovg/lib.rs` no `clear_rect` is issued for an opaque gradient
(`clear_color` is `None`). That the X11 drawable then keeps the window's first size until a clear is
an inference, not traced.

**Possible change.** Returning transparent black there instead of `None`, so that every frame begins
with a clear, made the first frame right when an earlier task tried it.

**Known upstream?** No issue found (searched on 2026-12-28). Commit
[`b3f4fc383`](https://github.com/slint-ui/slint/commit/b3f4fc383), in 1.19.0, added the clear for
gradients that are *not* opaque.

**This crate.** `examples/minimal` draws its background in a `Rectangle`, which avoids it. The library
is not concerned.

**Importance: low.**

## 9. Slint: a hidden item gets the pointer at its parent's top left point

**Versions.** 1.19.0, 1.19.1 and master (testing backend; no real pointer).

**What happens.** An item with `visible: false` that covers the point 0,0 of its parent gets a press
at exactly that point, and the item seen there does not. Half a pixel further it does not happen. A
hidden item elsewhere does not get its own top left pixel. The program prints, in part:

```text
press at 0,0
  HIDDEN item at 0,0 got it
press at 0.5,0
  the area below got it
```

**Expected.** A hidden item gets no input.

**Program** (`slint` and `i-slint-backend-testing`):

```rust
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};

slint::slint! {
    export component App inherits Window {
        width: 300px; height: 100px;
        TouchArea {
            pointer-event(e) => { if e.kind == PointerEventKind.down { debug("  the area below got it"); } }
        }
        // one hidden item in the corner of its parent
        TouchArea {
            x: 0px; y: 0px; width: 50px; height: 50px;
            visible: false;
            pointer-event(e) => { if e.kind == PointerEventKind.down { debug("  HIDDEN item at 0,0 got it"); } }
        }
        // and one elsewhere
        TouchArea {
            x: 100px; y: 20px; width: 50px; height: 50px;
            visible: false;
            pointer-event(e) => { if e.kind == PointerEventKind.down { debug("  HIDDEN item at 100,20 got it"); } }
        }
        // and a child in the corner of a hidden parent
        Rectangle {
            x: 200px; y: 20px; width: 50px; height: 50px;
            visible: false;
            TouchArea {
                pointer-event(e) => { if e.kind == PointerEventKind.down { debug("  child of HIDDEN parent at 200,20 got it"); } }
            }
        }
    }
}

fn main() {
    i_slint_backend_testing::init_no_event_loop();
    let app = App::new().unwrap();
    app.show().unwrap();
    for (x, y) in [(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (0.0, 1.0), (100.0, 20.0), (101.0, 21.0), (200.0, 20.0), (201.0, 21.0)] {
        let position = LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        eprintln!("press at {x},{y}");
        app.window().dispatch_event(WindowEvent::PointerMoved { position });
        app.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        app.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        app.window().dispatch_event(WindowEvent::PointerExited);
    }
}
```

**Cause, from reading.** `visible: false` wraps the item in a clip without a size
(`passes/visible.rs` of the compiler), and `Clip`'s filter in `internal/core/items.rs` lets a
position pass unless it is beyond the size (`>`), so the point 0,0 of a clip of size zero is inside.

**Known upstream?** Not found (searched on 2026-12-29).

**This crate.** Nothing. `examples/minimal` and `examples/launcher` hide minimized windows with
`visible: false`, so from reading, one that covers that point could get a press there. Not run with
them.

**Importance: low.** One point, in the corner of the parent.
