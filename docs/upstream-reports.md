# Faults in other projects, to report

Written on 2026-12-29 by an agent. **Nothing here was posted.** Before you post one, check it against
the newest version of that day: the code and the trackers move.

The programs were built and run again on 2026-12-29 with the versions of `Cargo.lock` (Slint
1.19.0, wayland-backend 0.3.17, wayland-server 0.31.14, wayland-client 0.31.15, rustix 1.1.6), with
rustc 1.100.1 on Linux 6.8. Each is the `src/main.rs` of a crate of its own, edition 2024, outside
this workspace; pin the dependencies it names to those versions. Slint warns that `slint!` has no
`#[edition]`. "1.19.1" was the newest released Slint, "master" is `eb7a6e9a14` (2026-12-28). Line
numbers in Slint and wayland-rs are of 1.19.0 and 0.3.17 unless another is named.

Entries 10 to 14 were added later the same day, with the same Slint and rustc. For them "master" is
`8f3b324291` (2026-12-29).

Entry 15, the one of smithay, was added on 2026-12-30, with the same rustc and Linux. Its program ran
with smithay 0.7.0 and the same Wayland crates, and with the `master` of smithay that it names. Line
numbers in smithay are of 0.7.0 unless another is named.

Entry 16, one of Slint, was added on 2026-12-30 as well, with the same Slint, rustc and Linux. For it
"1.19.1" is still the newest release and "master" is `69d3b9a4a7` (2026-12-30). The board figures in
it are from two sessions, of 2026-12-30 and 2026-12-31, and each is marked in the entry.

Entry 17, another of smithay, was added on 2026-12-31, with the same rustc and Linux. Its program ran
with smithay 0.7.0, the same Wayland crates and wayland-protocols 0.32.13, and, to compare, with 0.7.1
and the `master` of smithay that it names.

Entry 18, one of winit, was added on 2027-01-01, with rustc 1.100.1 on Linux 6.8 and Xvfb 21.1.12.
Its programs ran with winit 0.30.13, that of `Cargo.lock`, with 0.31.0-beta.5, the newest release,
and with `master` at `c96635f1` (2027-01-01).

Entry 19, another of wayland-rs, was added on 2027-01-02, with rustc 1.100.1 on Linux 6.8 and
libwayland 1.22.0. Its program ran with wayland-backend 0.3.17, wayland-server 0.31.14 and
wayland-sys 0.31.11, and with the `master` of wayland-rs that it names.

Entry 20, one of Slint, was added on 2027-01-02 as well, with rustc 1.100.1 on Linux 6.8. Its program
ran with Slint 1.19.0 and with 1.19.1, the newest release. "master" there is `7fe9d64` (2027-01-01),
read only.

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
open. Of smithay's faults only those of entries 15 and 17 are here; the drafts of `releasing.md` are
about others.

| # | Project | Fault | Importance for this crate |
|---|---|---|---|
| 1 | wayland-rs (cause in rustix) | Panic over a client of another PID namespace | **high** (worked around here) |
| 2 | Slint | Panic when `init` removes rows of the model | medium to high |
| 3 | Slint | A cancelled touch press is pressed again and can click | medium (touch) |
| 4 | Slint | With two buttons down, the second release can be lost | medium |
| 5 | Slint | `SLINT_LIVE_PREVIEW` application with a library does not start | medium (developers) |
| 6 | wayland-rs | A client leaves slowly while another holds many registries | low to medium |
| 7 | Slint | Model adapters: two faults and one wish | low |
| 8 | Slint | FemtoVG on X11: opaque gradient background drawn wrong | low |
| 9 | Slint | A hidden item gets the pointer at one point | low |
| 10 | Slint | A screen reader's Focus on a button moves the keyboard elsewhere | medium (screen readers) |
| 11 | Slint | FemtoVG: a layer stays cut to the size its clip had | low to medium |
| 12 | Slint | Qt backend: one notch of the wheel is 120, with winit 60 | low (Qt backend) |
| 13 | Slint | Qt backend: `Window` tells a logical size and scale 1 | low (Qt backend) |
| 14 | Slint | Qt backend: a `FocusScope` does not get letters composed with dead keys | low (Qt backend) |
| 15 | smithay | A client with many surfaces leaves slowly, more so when others have many | low to medium (partly worked around) |
| 16 | Slint | Skia keeps textures of images that are gone, up to 256 MiB | low to medium (memory, small boards) |
| 17 | smithay | Destroyed xdg-output objects are never forgotten (fixed on `master`, not released) | low (worked around here) |
| 18 | winit | X11: no redraw while user events keep coming (0.30; 0.31 has no user events) | medium (X11 only) |
| 19 | wayland-rs | With libwayland-server, every `Display` leaks its timer (88 bytes) | very low |
| 20 | Slint | A timer can go on firing although its `running` is false | medium |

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

**This crate.** Worked around since commit `a90477c`: `pid_of_peer()` in `src/state.rs` reads
`SO_PEERCRED` with `libc` when a client is added, and the crate does not call `get_credentials()`. A
process id that is not known is zero. `tests/protocol/pid_namespace.rs` tests it; not run again for this
file.

**Importance: high** for a compositor that asks for credentials, this crate no longer among them. One
ordinary client ends the compositor and all its clients, if the compositor runs in a container or
sandbox and the client outside of it.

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

**This crate.** No workaround. A `Compositor` call made from `init` can remove rows at once. The
rustdoc of `Compositor::bind()` (`src/lib.rs`) says not to call `bind()` from the `init` of an element
made for a toplevel or a view, nor whatever else can take one away, like `set_shm_memory_limit()`,
or, while a menu is open, `activate()` and `set_minimized()`, and to use a zero `slint::Timer`
instead. `ShellSurfaceItem` itself calls `activate()` from its `init` where `focus-on-create` is set.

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
[#834](https://github.com/slint-ui/slint/issues/834) asks for multi touch. #14876 is fixed on master
by [#14881](https://github.com/slint-ui/slint/pull/14881) (`3b5c4e6d5d`, merged 2026-11-11), which
neither 1.19.0 nor 1.19.1 has: there a cancelled single touch ends as a lift, and a `TouchArea` gets
`up` and `clicked`, never `cancel`. With the fix, too, a second finger that lands releases the first,
which clicks.

**This crate.** Nothing for this case, at commit `316e111`, also after the changes to how
`ShellSurfaceItem` treats a second finger (commit `b5eca6f`): from reading, it passes the new press on
to the client. Not run with the crate.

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

**This crate.** Worked around since commit `b5eca6f`: the items share which buttons are down
(`ButtonsDown`), a release that lands on another `ShellSurfaceItem` is passed on, and the buttons that
are still down are released when the pointer leaves for a place without an item. From reading; not run
again for this file.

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

**This crate.** Nothing.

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

**This crate.** It cannot fix this. An earlier task looked at what else makes leaving slow and found
most of it in smithay and in this crate, not in wayland-backend. The part for surfaces in smithay is
entry 15, which has what the crate does about it.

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

## 10. Slint: the accessibility action Focus on a button moves the keyboard to another item

**Versions.** 1.19.0 and 1.19.1 (winit, X11, AccessKit 0.25.2, AT-SPI 2.52). Master could not be run:
its winit backend builds without AccessKit for now (`enable_accesskit` is `false` in its `build.rs`);
the code named below is still there.

**What happens.** A screen reader or another accessibility client asks for the focus on an element that
takes no keyboard focus, here a `Rectangle` with `accessible-role: button`. Slint offers the action
(the call returns true), takes the focus from the item that had it and gives it to the next item that
takes it. The program prints:

```text
first got a
first lost the focus
second got b
```

**Expected.** The keyboard stays where it is: `first got a`, `first got b`. Or the action is not
offered for such an element.

**Program** (`slint` with default features):

```rust
//! Type `a`, have an accessibility client call `grabFocus()` on "Tool", type `b`.
slint::slint! {
    export component App inherits Window {
        width: 300px;
        height: 170px;
        title: "focus-repro";
        forward-focus: first;
        first := FocusScope {
            y: 0;
            height: 50px;
            key-pressed(e) => {
                debug("first got " + e.text);
                accept
            }
            focus-lost => { debug("first lost the focus"); }
        }
        Rectangle {
            y: 60px;
            height: 40px;
            background: gray;
            accessible-role: button;
            accessible-label: "Tool";
            accessible-action-default => { }
        }
        second := FocusScope {
            y: 120px;
            height: 50px;
            key-pressed(e) => {
                debug("second got " + e.text);
                accept
            }
        }
    }
}

fn main() {
    App::new().unwrap().run().unwrap();
}
```

**The client**, `grab.py` (Debian and Ubuntu: `python3-pyatspi`):

```python
import sys, time, pyatspi
def find(node, name, depth=0):
    if node is None: return None
    if node.name == name: return node
    for child in node:
        found = find(child, name, depth + 1)
        if found: return found
for i in range(100):
    tool = find(pyatspi.Registry.getDesktop(0), "Tool")
    if tool: break
    time.sleep(0.1)
print("found:", tool.getRoleName(), tool.name, flush=True)
print("grabFocus:", tool.queryComponent().grabFocus(), flush=True)
```

Run both on a display of their own, with a session bus on which accessibility is switched on and a
runtime directory of their own, or the accessibility bus of a desktop gets in the way (also needed:
`at-spi2-core`, `dbus`, `xdotool`):

```sh
Xvfb :97 -screen 0 800x600x24 &
env -u WAYLAND_DISPLAY DISPLAY=:97 XDG_RUNTIME_DIR="$(mktemp -d)" dbus-run-session -- sh -c '
  /usr/libexec/at-spi-bus-launcher --launch-immediately & sleep 1
  gdbus call --session -d org.a11y.Bus -o /org/a11y/bus -m org.freedesktop.DBus.Properties.Set \
      org.a11y.Status IsEnabled "<true>"
  ./focus & sleep 3
  xdotool search --name focus-repro windowfocus --sync
  xdotool key a; sleep 1
  python3 grab.py; sleep 1
  xdotool key b; sleep 1
  kill $!'
```

**Cause.** The AccessKit code adds `Action::Focus` by role, `Button` among them, whether or not the
element takes the focus (`internal/backends/winit/accesskit.rs`, line 823; master
`internal/core/accessibility/accesskit_tree.rs`). The request calls `set_focus_item()`, and
`move_focus()` in `internal/core/window.rs` walks on from an item that refuses until one accepts,
after the old item has lost the focus.

**Possible changes, neither tried.** Offer the action only where the item takes the focus; or leave the
focus where it is when the item asked for refuses it.

**Known upstream?** Not found (searched on 2026-12-29).
[#15340](https://github.com/slint-ui/slint/issues/15340), closed, is about the list of roles that get
the action: a role missing from it.

**This crate.** Its API cannot prevent this. In `examples/launcher`, focusing the "Keyboard" button this
way took the keys from the client until it was clicked again (seen by an earlier task at commit
`cecc425`, not run again). Other controls of the examples have the role `button` as well (in
`examples/minimal/ui/` and `examples/launcher/ui/`) and take no keyboard focus, so the action is offered
on them too (see Cause). What it does to the keys on those was not checked for this file.

**Importance: medium.** Only for users of screen readers and other accessibility tools, who then type
into nothing or into the wrong place.

## 11. Slint: FemtoVG draws a layer with the size its clip had when it was first drawn

**Versions.** 1.19.0, 1.19.1 and master (winit, X11, Mesa's software renderer on Xvfb; no GPU). Master
shows the first case below and not the second.

**What happens.** An element that Slint draws through a layer of its own, here a translucent one, is
inside a `clip: true` element that grows. The layer keeps the size the clip had: of the 300 px wide red
rectangle only 20 px show, for good. It also happens when the clip has round corners and is itself
translucent (1.19). The width need not be animated.

| Run as | 1.19.0 | 1.19.1 | master |
|---|---|---|---|
| `layer` | 20 px | 20 px | 20 px |
| `layer rounded` | 20 px | 20 px | 300 px |
| `layer opaque` | 300 px | 300 px | 300 px |

With `SLINT_BACKEND=winit-software`, 1.19.0 drew 300 px in all three.

**Expected.** 300 px of red, 4 s after the start and later.

**Program** (`slint` with default features):

```rust
//! A clip grows from 20px to 300px after 1s. The red rectangle in it is 300px wide all along.
//! `layer`: the element around the red one is translucent and 20px wide.
//! `layer rounded`: the clip has round corners and is translucent itself.
//! `layer opaque`: nothing is translucent.
slint::slint! {
    export component App inherits Window {
        width: 340px;
        height: 240px;
        background: black;
        in property <float> clip-alpha: 1.0;
        in property <length> radius: 0px;
        in property <float> inner-alpha: 0.9;
        in property <length> inner-width: 20px;
        property <bool> wide;
        Timer {
            interval: 1s;
            running: !root.wide;
            triggered => { root.wide = true; }
        }
        Rectangle {
            x: 20px;
            y: 20px;
            height: 200px;
            width: root.wide ? 300px : 20px;
            clip: true;
            border-radius: root.radius;
            opacity: root.clip-alpha;
            Rectangle {
                x: 0;
                width: root.inner-width;
                height: 200px;
                opacity: root.inner-alpha;
                Rectangle {
                    x: 0;
                    width: 300px;
                    height: 200px;
                    background: red;
                }
            }
        }
    }
}

fn main() {
    let ui = App::new().unwrap();
    match std::env::args().nth(1).as_deref() {
        Some("rounded") => {
            ui.set_clip_alpha(0.6);
            ui.set_radius(40.0);
            ui.set_inner_alpha(1.0);
            ui.set_inner_width(300.0);
        }
        Some("opaque") => ui.set_inner_alpha(1.0),
        _ => {}
    }
    ui.run().unwrap();
}
```

**Cause.** `render_layer()` in `internal/core/item_rendering.rs` takes the bounds of a layer from the
item's children, cut to the current clip and the item's own size, and reads them untracked. The layer
is drawn again only when something read while drawing its content changes, which the size of a clip
around it is not. A change in the content, like another colour of the red rectangle, draws it right
(seen with `layer rounded` in a variant of the program). Master's FemtoVG clips round corners without a
layer (commit [`1b43aba34`](https://github.com/slint-ui/slint/commit/1b43aba34), for
[#15025](https://github.com/slint-ui/slint/issues/15025)), which removes the second case only.

**Possible change, not tried.** Keep the bounds a layer was drawn with, and draw it again when they
differ.

**Known upstream?** Not found (searched on 2026-12-29).

**This crate.** The library clips nothing and makes nothing translucent. An earlier task put a
`ShellSurfaceItem` into a translucent `Rectangle` with `clip: true`, `border-radius` and an animated
width, and only a part of the window was drawn until the pointer moved (commit `317acd8`, not run
again). That this is the second case is an inference: that task also saw it go away with the item in
an `if`, which changed nothing in a variant of the program here.

**Importance: low to medium.** Part of a window stays invisible until something in it changes.

## 12. Slint: the Qt backend passes 120 for a notch of the wheel, winit 60

**Versions.** 1.19.0, 1.19.1 and master; Qt 6.4.2, X11 (Xvfb, the wheel made with `xdotool`; no real
wheel).

**What happens.** One `xdotool click 5` with the program below:

| Backend | `scroll-event` | `Flickable` moves by |
|---|---|---|
| Qt | once, `delta-y` -120 | 120 px |
| winit (`SLINT_BACKEND=winit-femtovg`) | twice, `delta-y` -60 | 120 px |

winit 0.30.13 reports a notch made with XTEST twice
([winit#4823](https://github.com/rust-windowing/winit/pull/4823)), so a notch is 60 there and 120 with
Qt, which reports the XTEST notch once.

**Expected.** The same delta for a notch with every backend.

**Program** (`slint` with `features = ["backend-qt"]`, and Qt's development files to build):

```rust
//! Prints what a TouchArea gets for the wheel, and how far a Flickable scrolled.
slint::slint! {
    export component App inherits Window {
        width: 300px;
        height: 300px;
        title: "wheel-repro";
        TouchArea {
            x: 0;
            width: 150px;
            scroll-event(e) => {
                debug("scroll-event delta-y", e.delta-y / 1px);
                accept
            }
        }
        Flickable {
            x: 150px;
            width: 150px;
            content-height: 3000px;
            changed content-y => { debug("Flickable content-y", self.content-y / 1px); }
            Rectangle { height: 3000px; background: gray; }
        }
    }
}

fn main() {
    App::new().unwrap().run().unwrap();
}
```

```sh
Xvfb :97 -screen 0 800x600x24 &
export DISPLAY=:97; unset WAYLAND_DISPLAY
./wheel & sleep 3
xdotool mousemove 75 150; sleep 1; xdotool click 5; sleep 2     # the TouchArea
xdotool mousemove 225 150; sleep 1; xdotool click 5; sleep 2    # the Flickable
```

**Cause.** `wheelEvent()` in `internal/backends/qt/qt_window.rs` (line 263) takes `pixelDelta()` and,
where that is empty, passes `angleDelta()` on as it is. That is in eighths of a degree, 120 for a notch,
not in pixels. The winit backend makes 60 px of a line (`winitwindowadapter.rs`, line 1712; master
1895).

**Possible change, not tried.** Halve `angleDelta()`.

**Known upstream?** Not found (searched on 2026-12-29).

**This crate.** `ShellSurfaceItem` passes the delta on, and the compositor takes 60 for a notch, so a
client gets two notches for one. It cannot tell which backend it has.

**Importance: low.** Only with the Qt backend, which Slint builds only with `backend-qt`.

## 13. Slint: with the Qt backend, `Window` tells a logical size and a scale factor of 1

**Versions.** 1.19.0, 1.19.1 and master; Qt 6.4.2, X11 (Xvfb).

**What happens.** A window of 300x200 logical pixels with `QT_SCALE_FACTOR=1.5` is 450x300 on the
screen (`xdotool getwindowgeometry`), and the program prints:

```text
Window::size() 300x200 physical, scale_factor() 1, width x height in .slint 300x200
```

With winit and `SLINT_SCALE_FACTOR=1.5` it prints `450x300 physical, scale_factor() 1.5`, on a window
of 450x300. With Qt, `SLINT_SCALE_FACTOR` changes nothing.

**Expected.** `Window::size()` is documented as "in physical screen coordinates": 450x300, and a scale
factor of 1.5.

**Program** (`slint` with `features = ["backend-qt"]`):

```rust
//! Prints what `Window` says about a window of 300x200 logical pixels.
use slint::ComponentHandle;

slint::slint! {
    export component App inherits Window {
        preferred-width: 300px;
        preferred-height: 200px;
        title: "scale-repro";
        out property <length> w: self.width;
        out property <length> h: self.height;
    }
}

fn main() {
    let ui = App::new().unwrap();
    let weak = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_secs(6), move || {
        let ui = weak.unwrap();
        let size = ui.window().size();
        println!(
            "Window::size() {}x{} physical, scale_factor() {}, width x height in .slint {}x{}",
            size.width,
            size.height,
            ui.window().scale_factor(),
            ui.get_w(),
            ui.get_h(),
        );
        slint::quit_event_loop().unwrap();
    });
    ui.run().unwrap();
}
```

```sh
Xvfb :97 -screen 0 800x600x24 &
export DISPLAY=:97; unset WAYLAND_DISPLAY
QT_SCALE_FACTOR=1.5 ./scale & sleep 3
xdotool search --name scale-repro getwindowgeometry
wait
```

**Cause.** `size()` in `internal/backends/qt/qt_window.rs` (line 2684; master 2734) returns
`QWidget::size()`, which Qt gives in device independent pixels, as a `PhysicalSize`. No
`ScaleFactorChanged` was found to be dispatched there, so the factor of `Window` stays 1.

**Known upstream?** Partly: [#671](https://github.com/slint-ui/slint/issues/671), open, says that the
factor is always 1 with Qt and that setting it has no effect. It does not say that `size()` is not
physical.

**This crate.** `bind()` takes the output's size and scale for clients from `Window`, so they are told
the logical size at scale 1, draw without scaling and are enlarged by Qt: they look blurry (seen by an
earlier task with `examples/minimal`, not run again).

**Importance: low.** Only with the Qt backend and a scale factor other than 1.

## 14. Slint: with the Qt backend, a `FocusScope` does not get letters composed with dead keys

**Versions.** 1.19.0, 1.19.1 and master; Qt 6.4.2, X11 (Xvfb), German layout, `LANG=C.UTF-8`.

**What happens.** The dead acute accent, then `e`:

| Focus on | Qt | winit (1.19.0) |
|---|---|---|
| `FocusScope` | a key with the text `""`, then `"e"` | `"é"` |
| `TextInput` | `é` | `é` |

**Expected.** The `FocusScope` gets `é`, as with winit.

**Program** (`slint` with `features = ["backend-qt"]`; `dead` for the `FocusScope`, `dead textinput` for
the `TextInput`):

```rust
//! Prints the keys a FocusScope gets. With the argument `textinput`, a TextInput has the focus and
//! its text is printed.
slint::slint! {
    export component App inherits Window {
        width: 300px;
        height: 100px;
        title: "dead-repro";
        in property <bool> in-text-input;
        callback got(string, string);
        if !root.in-text-input: FocusScope {
            init => { self.focus(); }
            key-pressed(e) => {
                root.got("FocusScope got", e.text);
                accept
            }
        }
        if root.in-text-input: TextInput {
            init => { self.focus(); }
            edited => { root.got("TextInput has", self.text); }
        }
    }
}

fn main() {
    let ui = App::new().unwrap();
    ui.set_in_text_input(std::env::args().any(|a| a == "textinput"));
    ui.on_got(|what, text| println!("{what} {:?}", text.as_str()));
    ui.run().unwrap();
}
```

The layout has to be set on every device once the program runs, or the keys `xdotool` presses stay
US keys (also needed: `xinput`, `x11-xkb-utils`):

```sh
Xvfb :97 -screen 0 800x600x24 &
export DISPLAY=:97 LANG=C.UTF-8; unset WAYLAND_DISPLAY
./dead & sleep 3
for id in $(xinput list --id-only); do setxkbmap -device $id -layout de; done; sleep 1
xdotool search --name dead-repro windowfocus --sync
xdotool key dead_acute; sleep 1; xdotool key e; sleep 1
kill $!
```

**Cause, partly inferred.** The Qt backend sets `WA_InputMethodEnabled` only while a text input has the
focus (`input_method_request()` in `internal/backends/qt/qt_window.rs`). That Qt composes only for
widgets that have it fits what was seen; Qt's code was not read.

**Known upstream?** Not found (searched on 2026-12-29).
[#10891](https://github.com/slint-ui/slint/pull/10891), an open draft, is about dead keys in shortcuts
on several backends.

**This crate.** `ShellSurfaceItem` takes keys with a `FocusScope`, so with the Qt backend a client gets
`e` without the accent (seen by an earlier task with `examples/minimal`, not run again).

**Importance: low.** Only with the Qt backend; accented letters are lost there.

## 15. smithay: a client with many surfaces leaves slowly, more so when others have many

**Versions.** smithay 0.7.0, with either implementation of wayland-server. `master` at `0bb29c0e67`
(2026-12-29) does the same (read, and the program run).

**What happens.** `CompositorState` keeps the surfaces of all clients in one `Vec`. When a
`wl_surface` is destroyed, `src/wayland/compositor/handlers.rs:359` (`master` 372) goes through all of
it: `surfaces.retain(|s| s.id() != surface.id())`. A client that leaves with n surfaces costs n times
the surfaces of all clients, and nothing else is dispatched meanwhile. As far as the source shows,
the list is used for nothing else: the field is private, and only `handlers.rs` adds to it (line 87)
and removes from it.

The dispatch in which a client with 4000 surfaces goes, release build, best of 5 (virtual machine,
8 cores; the other clients have 4000 surfaces each):

| Other clients | 0 | 1 | 3 |
|---|---|---|---|
| wayland-backend's own | 8.5 ms | 13 ms | 25 ms |
| `system` (libwayland 1.22) | 145 ms | 442 ms | 1.0 s |

**Expected.** The time to leave grows with what the client has, not with what other clients hold.

**Program** (`smithay` with `default-features = false` and the feature `wayland_frontend`,
`wayland-server`, `wayland-client`, and a feature `system = ["wayland-server/system"]`; build with
`--release`):

```rust
//! Times the dispatch in which a smithay compositor lets go of a client with SURFACES surfaces that
//! has closed its connection, while a number of other clients have as many.
use smithay::wayland::compositor::{CompositorClientState, CompositorHandler, CompositorState};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_compositor, wl_registry, wl_surface};
use wayland_server::backend::ClientData;
use wayland_server::protocol::wl_surface::WlSurface;
use wayland_server::{Client, Display};

const SURFACES: usize = 4000;

struct Server {
    compositor: CompositorState,
    destroyed: usize,
}

#[derive(Default)]
struct PerClient(CompositorClientState);
impl ClientData for PerClient {}

impl CompositorHandler for Server {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<PerClient>().unwrap().0
    }
    fn commit(&mut self, _: &WlSurface) {}
    fn destroyed(&mut self, _: &WlSurface) {
        self.destroyed += 1;
    }
}
smithay::delegate_compositor!(Server);

struct App;
macro_rules! ignore {
    ($($t:ty),*) => {$(
        impl wayland_client::Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(),
                     _: &wayland_client::Connection, _: &wayland_client::QueueHandle<Self>) {}
        }
    )*};
}
ignore!(wl_registry::WlRegistry, wl_compositor::WlCompositor, wl_surface::WlSurface);

/// Connects a client that makes SURFACES surfaces on another thread, serves it until it is done
/// and hands its connection back.
fn client(display: &mut Display<Server>, server: &mut Server) -> wayland_client::Connection {
    let (ours, theirs) = UnixStream::pair().unwrap();
    display.handle().insert_client(theirs, Arc::new(PerClient::default())).unwrap();
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    let thread = std::thread::spawn(move || {
        let connection = wayland_client::Connection::from_socket(ours).unwrap();
        let mut queue = connection.new_event_queue::<App>();
        let qh = queue.handle();
        let registry = connection.display().get_registry(&qh, ());
        // wl_compositor is the first of the two globals: name 1.
        let compositor: wl_compositor::WlCompositor = registry.bind(1, 1, &qh, ());
        for i in 0..SURFACES {
            compositor.create_surface(&qh, ());
            if i % 100 == 99 {
                queue.roundtrip(&mut App).unwrap();
            }
        }
        queue.roundtrip(&mut App).unwrap();
        flag.store(true, Ordering::SeqCst);
        connection
    });
    while !done.load(Ordering::SeqCst) {
        display.dispatch_clients(server).unwrap();
        display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_micros(200));
    }
    thread.join().unwrap()
}

fn time_to_leave(others: usize) -> Duration {
    let mut display = Display::<Server>::new().unwrap();
    let compositor = CompositorState::new::<Server>(&display.handle());
    let mut server = Server { compositor, destroyed: 0 };

    let others: Vec<_> = (0..others).map(|_| client(&mut display, &mut server)).collect();
    let leaving = client(&mut display, &mut server);
    assert_eq!(server.destroyed, 0);

    drop(leaving);
    let start = Instant::now();
    display.dispatch_clients(&mut server).unwrap();
    let took = start.elapsed();
    assert_eq!(server.destroyed, SURFACES, "not all surfaces went in one dispatch");
    drop(others);
    took
}

fn main() {
    for others in [0, 1, 3] {
        let mut times: Vec<_> = (0..5).map(|_| time_to_leave(others)).collect();
        times.sort();
        println!(
            "{others} other clients with {SURFACES} surfaces each: {SURFACES} surfaces left in {:.1?} (best of 5), {:.1?} (median)",
            times[0], times[2]
        );
    }
}
```

For `master`, the line `smithay::delegate_compositor!(Server);` becomes
`smithay::delegate_dispatch2!(Server);`.

Its output with smithay 0.7.0, first as it is and then with `--features system`:

```text
0 other clients with 4000 surfaces each: 4000 surfaces left in 8.5ms (best of 5), 8.6ms (median)
1 other clients with 4000 surfaces each: 4000 surfaces left in 12.8ms (best of 5), 13.0ms (median)
3 other clients with 4000 surfaces each: 4000 surfaces left in 25.1ms (best of 5), 26.1ms (median)
```

```text
0 other clients with 4000 surfaces each: 4000 surfaces left in 145.4ms (best of 5), 151.8ms (median)
1 other clients with 4000 surfaces each: 4000 surfaces left in 441.5ms (best of 5), 448.8ms (median)
3 other clients with 4000 surfaces each: 4000 surfaces left in 1.0s (best of 5), 1.1s (median)
```

With `master`, best of 5: 9.3, 14 and 25 ms, and with `system` 155 and 451 ms and 1.2 s.

**Measured with a compositor made with this crate**, not with the program above, by an earlier task
at commit `3667c2a`, release build, virtual machine with 8 cores, not run again.
The figures are the longest gap in the event loop when a client with 4000 plain surfaces closes its
connection. By itself: about 26 ms with wayland-backend's own implementation and 104 ms with
libwayland-server. In a separate series with 0, 1 and 3 other clients holding 4000 surfaces each:
29, 45 and 80 ms with the former, 107, 307 and 669 ms with the latter.

**Hint for a fix.** In the same task, with smithay patched to keep the surfaces in a hash set, and
with `swap_remove` for the two lists named below, the case with libwayland-server and no other
clients went from 109 to 9 ms.

**Smaller, of the same kind.** `known_toplevels.remove()`
(`src/wayland/shell/xdg/handlers/surface/toplevel.rs:171`, `master` 190) and `known_popups.remove()`
(`popup.rs:79` there, `master` 85) move the rest of their lists. `swap_remove` is probably no good
answer for these two, as a client's objects tend to go in the order they were made, and the search
for the next one would then go further (inferred, not measured by itself). The program above makes
no toplevels or popups.

**Known upstream?** No report found in smithay's issues and pull requests (searched by keywords on
2026-12-30).

**This crate.** Worked around in part since commit `2119b93`: the surfaces are spread over 64
`CompositorState`, so over 64 of these lists. `State::use_list_of()` in `src/state.rs`, called from
`src/requests.rs`, picks one by the protocol id of the surface right before smithay makes or destroys
it. The comment on `MAX_LISTED_OBJECTS` in `src/limits.rs`, which limits a client to 4096 surfaces and
some other objects together, has its figures (release build, virtual machine): with three other clients,
4000 surfaces take 10 ms with wayland-backend's own implementation and 27 ms with libwayland-server,
where one list took 1.1 s with the latter. A client that makes 63 other objects between any two surfaces
has them all in one list, and then 4000 take 62 and 265 ms by themselves. Nothing is done about the
lists of toplevels and popups.

**Importance: low to medium.** It takes thousands of surfaces to notice, and it delays the other
clients without ending anything. With the workaround, mostly a client that spaces its ids on purpose
still gets a long stall.

## 16. Slint: the Skia renderer keeps textures of images that are gone, up to 256 MiB

**Versions.** 1.19.0, 1.19.1 and master; run with 1.19.0 only (skia-safe 0.157.0, which all three
name). This belongs to [slint#13834](https://github.com/slint-ui/slint/issues/13834), see "Known
upstream?": post it as a comment there, not as a new issue.

**What happens.** A program that shows images of ever new sizes one after the other keeps the textures
of those that are gone in Skia's resource cache until that reaches its limit, 256 MiB by default. It
is bounded, not a leak, but it is not given back. A Wayland compositor does this with the windows of
its clients.

**Measured on a board** (Raspberry Pi 5, V3D, Mesa 26.2.2, Slint 1.19.0, Skia on OpenGL, linuxkms at
1920x1080, a compositor written with Slint; a session on 2026-12-30, not repeated for this text):

- After 150 clients in turn with windows of random sizes, half in shared memory and half in dmabufs,
  the process had 294 MB of GPU memory, and it levelled off at about 330 MB after 200 to 400 clients.
  With dmabufs only, which are borrowed textures, it had 77 MB.
- A build that logs the cache printed `bytes 268244400 purgeable 255686744 limit 268435456`: nearly
  all of it could have been freed.
- In a test build that calls `gr_context.perform_deferred_cleanup(Duration::from_secs(5), None)`
  before `swap_buffers` in `opengl_surface.rs`, the same work stayed at 119 to 128 MB.

A later session on the same board (2026-12-31, commit `53f900a`, Slint 1.19.0, Mesa 26.2.2,
1920x1080, scale 1, windows mode) ran 600 clients in three rounds of 200, mixing shared memory and
dmabufs. With Skia, GPU memory went from 56864 kB at the start to 305200, 306000 and 304144 kB after
the three rounds; with FemtoVG, from 64112 kB to 64160 kB after each. Skia's cache then held
268089328 bytes of its limit of 268435456, and emptying it took the process to 46560 kB, below its
start.

**Run on a desktop** (virtual machine, 8 cores, Xvfb, Mesa 25.2.8's software rasterizer, no GPU). The
rasterizer keeps textures in the memory of the process, so `RssAnon` shows them. This is not GPU
memory.

**Program** (`slint = { version = "=1.19.0", default-features = false, features = ["std",
"compat-1-2", "backend-winit-x11", "renderer-skia-opengl"] }`):

```rust
//! Shows images made from pixel data, a new size every 100 ms for 20 s, then one size for 15 s,
//! and prints the process's anonymous memory every 5 s.
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

slint::slint! {
    #[edition = "1.19"]
    export component App inherits Window {
        width: 1280px;
        height: 800px;
        in property <image> picture;
        Image {
            x: 0;
            y: 0;
            width: self.source.width * 1px;
            height: self.source.height * 1px;
            source: root.picture;
        }
    }
}

fn picture(width: u32, height: u32, shade: u8) -> Image {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    buffer.make_mut_slice().fill(Rgba8Pixel::new(shade, 128, 128, 255));
    Image::from_rgba8(buffer)
}

fn rss_mib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("RssAnon:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse::<u64>().unwrap() / 1024
}

fn main() {
    let app = App::new().unwrap();
    let weak = app.as_weak();
    let (mut step, mut random) = (0u32, 1u32);
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(100), move || {
        let app = weak.unwrap();
        let mut next = |from: u32, to: u32| {
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            from + (random >> 16) % (to - from)
        };
        if step % 50 == 0 {
            println!("after {:2} s: RssAnon {} MiB", step / 10, rss_mib());
        }
        match step {
            0..200 => app.set_picture(picture(next(400, 1200), next(300, 800), step as u8)),
            200..350 => app.set_picture(picture(800, 550, step as u8)),
            _ => slint::quit_event_loop().unwrap(),
        }
        step += 1;
    });
    app.run().unwrap();
}
```

```sh
Xvfb :97 -screen 0 1280x800x24 &
export DISPLAY=:97; unset WAYLAND_DISPLAY
SLINT_BACKEND=winit-skia-opengl ./skia-cache
```

It printed (a second run was within 4 MiB at every line):

```text
after  0 s: RssAnon 28 MiB
after  5 s: RssAnon 131 MiB
after 10 s: RssAnon 222 MiB
after 15 s: RssAnon 306 MiB
after 20 s: RssAnon 319 MiB
after 25 s: RssAnon 319 MiB
after 30 s: RssAnon 319 MiB
after 35 s: RssAnon 319 MiB
```

A scratch copy of the 1.19.0 renderer then printed `resource_cache_usage()`, the purgeable bytes and
the limit every 50 frames, and made the call of the change below, or none, before `swap_buffers`. One
run of the program each:

| Call | Cache at the end of the new sizes (20 s) | at the end (35 s) | `RssAnon` at the end |
|---|---|---|---|
| none | 267049172 | 267197668 (263101668 purgeable) | 316 MiB |
| `None` (all resources) | 94635796 | 7648768 | 82 MiB |
| `ScratchResourcesOnly` | 94635796 | 7648768 | 84 MiB |

The limit printed was 268435456.

**Cause** (read in the source). No Skia surface ever asks Skia to drop what has not been used for a
while, or sets the cache's limit: there is no call of `perform_deferred_cleanup`,
`purge_unlocked_resources` or `set_resource_cache_limit` in `internal/renderers/skia/`, in 1.19.0,
1.19.1 or master. So Skia's default applies (`kDefaultMaxSize`, 256 MiB, `GrResourceCache.h` of
Skia's `chrome/m157`), and Skia purges only to stay within it.

- OpenGL: `render()` in `opengl_surface.rs` draws and calls `swap_buffers` (line 148; the same line in
  1.19.1 and master). The context is made in line 294 with no limit set.
- Vulkan, Metal and Direct3D 12 go through wgpu and have the same question (read only, none was
  run): `wgpu_29_surface.rs:464` and `wgpu_30_surface.rs:491` call `flush_and_submit` and no cleanup
  (the same lines in 1.19.1; master has `wgpu_30_surface.rs:524` and `wgpu_31_surface.rs:489`).
  `wgpu_renderer.rs`, which draws into a texture of the application, has no cleanup either.
- The software surface has no such context.
- The one call that frees anything is `free_gpu_resources()`, which the winit backend uses on iOS
  when a window is shown again (`renderer/skia.rs:205`) and the Android backend when memory is low.
  `slint` has no API for an application to do the same.

**Possible change.** In each of these `render()` functions, before `swap_buffers` or after
`flush_and_submit`:

```rust
gr_context.perform_deferred_cleanup(std::time::Duration::from_secs(5), None);
```

The signature fits skia-safe 0.157.0: `perform_deferred_cleanup(&mut self, not_used: Duration, opts:
impl Into<Option<PurgeResourceOptions>>)`, where `None` means all resources. It compiled and ran in
the OpenGL surface; the wgpu surfaces were not compiled with it.

- **Drawback:** an image that comes back after more than the 5 s has to be uploaded again.
- `Some(skia_safe::gpu::PurgeResourceOptions::ScratchResourcesOnly)` in place of `None` is documented
  by Skia to leave unlocked resources "with persistent data", such as the textures of images that
  still exist, so it should avoid that drawback. It freed as much in the runs above. The uploads were
  not counted, and it was not run on the board.
- The call runs only when a frame is rendered: a window that then stays still keeps what it had.
- Its cost per frame was not measured.
- When trying it, draw more frames before reading the kernel's figure: Mesa keeps freed buffers and
  lets go of old ones only when another buffer is released. In the session of 2026-12-31 the figure
  was still 305200 kB 0.5 s after the cache was emptied, and fell only after more frames were drawn.

**Known upstream?** Yes, in part: [#13834](https://github.com/slint-ui/slint/issues/13834), open, is
about layers for `opacity` that stay in the same cache up to the same limit. A maintainer wrote there
on 2026-10-13: "We're indeed missing handling for Skia's resource cache, purging it as needed or
setting limits (or both)." [PR #14307](https://github.com/slint-ui/slint/pull/14307), an open draft,
makes those layers smaller and, going by a summary of its page, changes nothing about the cache. No
issue about images in the cache, and no pull request that purges or limits it, was found in Slint's
issues and pull requests (searched by keywords on 2026-12-30).

**This crate.** The board figures are of `examples/launcher` at commit `80cd6ed` on
`linuxkms-skia-opengl`. The launcher and `examples/minimal` are what is affected with Skia; the crate
does nothing about it and cannot, as it has no access to Skia's context.

**Importance: low to medium.** Nothing fails, but up to 256 MiB matters on a board with 1 or 2 GB.

## 17. smithay: destroyed xdg-output objects are never forgotten

**Versions.** smithay 0.7.0 and 0.7.1 (the newest release), with either implementation of
wayland-server. **`master` has the fix** since commit `4e83feb9` (2026-08-10, "Don't create an extra
XdgOutput struct on get_xdg_output", [PR #2116](https://github.com/Smithay/smithay/pull/2116)); run
at `0bb29c0e67` (2026-12-29). No release has it, so what there is to ask for is a release.

**What happens.** The `request()` of `ZxdgOutputManagerV1` in `src/wayland/output/handlers.rs` makes
an `XdgOutput` for every `get_xdg_output` (line 183). The first one is kept in the output (line 186),
and `add_instance()` adds every `zxdg_output_v1` to that one's `instances` (line 199,
`src/wayland/output/xdg.rs:88`). Each object's user data holds the `XdgOutput` made with it, though,
and the `destroyed()` of `ZxdgOutputV1` removes it from the list of that one (line 241). For every
object but the first one ever made on the output, that list is empty, so nothing is removed.

The entry stays after the client has gone, also for an object the client did not destroy before it
left (the program below holds the same bytes with its `.destroy()` taken out). So an ordinary program
that asks for an xdg-output, except the very first, leaves one behind each time it runs. The list takes memory, and every
`Output::change_current_state()` goes through all of it.

**Expected.** A destroyed object is taken off the list.

**Program** (`smithay` with `default-features = false` and the feature `wayland_frontend`,
`wayland-server`, `wayland-client`, `wayland-protocols` with the feature `client`, and a feature
`system = ["wayland-server/system"]`; build with `--release`):

```rust
//! A client makes and destroys zxdg_output_v1 objects and leaves. Then it prints how much more
//! memory the server holds than before that client, and how long a change of the scale takes.
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::wayland::compositor::{CompositorClientState, CompositorHandler, CompositorState};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use std::alloc::{GlobalAlloc, Layout, System};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::wl_surface::WlSurface;
use wayland_server::{Client, Display};

/// Counts the bytes that are allocated (in Rust, not in libwayland).
struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size(), Ordering::SeqCst);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::SeqCst);
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct Server {
    compositor: CompositorState,
}

static GONE: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
struct PerClient(CompositorClientState);
impl ClientData for PerClient {
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {
        GONE.fetch_add(1, Ordering::SeqCst);
    }
}

impl CompositorHandler for Server {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<PerClient>().unwrap().0
    }
    fn commit(&mut self, _: &WlSurface) {}
}
impl OutputHandler for Server {}
smithay::delegate_compositor!(Server);
smithay::delegate_output!(Server);

struct App;
macro_rules! ignore {
    ($($t:ty),*) => {$(
        impl wayland_client::Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(),
                     _: &wayland_client::Connection, _: &wayland_client::QueueHandle<Self>) {}
        }
    )*};
}
ignore!(
    wl_registry::WlRegistry,
    wl_output::WlOutput,
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::ZxdgOutputV1
);

/// Makes and destroys `objects` xdg-outputs, one after the other, and closes the connection.
fn client(stream: UnixStream, objects: usize) {
    let connection = wayland_client::Connection::from_socket(stream).unwrap();
    let mut queue = connection.new_event_queue::<App>();
    let qh = queue.handle();
    let registry = connection.display().get_registry(&qh, ());
    // The globals in the order the server makes them: names 3 and 4, after the two of the compositor.
    let output: wl_output::WlOutput = registry.bind(3, 4, &qh, ());
    let manager: zxdg_output_manager_v1::ZxdgOutputManagerV1 = registry.bind(4, 3, &qh, ());
    for i in 0..objects {
        manager.get_xdg_output(&output, &qh, ()).destroy();
        if i % 100 == 99 {
            queue.roundtrip(&mut App).unwrap();
        }
    }
    queue.roundtrip(&mut App).unwrap();
}

fn run(objects: usize) {
    let mut display = Display::<Server>::new().unwrap();
    let handle = display.handle();
    let mut server = Server {
        compositor: CompositorState::new::<Server>(&handle),
    };

    let properties = PhysicalProperties {
        size: (0, 0).into(),
        subpixel: Subpixel::Unknown,
        make: "make".into(),
        model: "model".into(),
    };
    let output = Output::new("output".into(), properties);
    let mode = Mode {
        size: (1920, 1080).into(),
        refresh: 60_000,
    };
    output.change_current_state(Some(mode), None, Some(Scale::Integer(1)), None);
    output.create_global::<Server>(&handle);
    let _manager = OutputManagerState::new_with_xdg_output::<Server>(&handle);

    let (ours, theirs) = UnixStream::pair().unwrap();
    let gone = GONE.load(Ordering::SeqCst);
    let before = LIVE.load(Ordering::SeqCst);
    display
        .handle()
        .insert_client(theirs, Arc::new(PerClient::default()))
        .unwrap();
    let thread = std::thread::spawn(move || client(ours, objects));
    while GONE.load(Ordering::SeqCst) == gone {
        display.dispatch_clients(&mut server).unwrap();
        display.flush_clients().unwrap();
        std::thread::sleep(Duration::from_micros(200));
    }
    thread.join().unwrap();
    // Lets wayland-server free what belonged to the client.
    display.dispatch_clients(&mut server).unwrap();
    display.flush_clients().unwrap();
    let held = LIVE.load(Ordering::SeqCst) as isize - before as isize;

    let mut times: Vec<_> = (0..11)
        .map(|i| {
            let scale = Scale::Integer(2 - i % 2);
            let start = Instant::now();
            output.change_current_state(None, None, Some(scale), None);
            start.elapsed()
        })
        .collect();
    times.sort();
    println!(
        "{objects:6} objects made and destroyed, their client gone: {held:8} bytes more held, \
         a change of scale takes {:.1?} (median of 11)",
        times[5]
    );
}

fn main() {
    for objects in [1, 1000, 10_000, 100_000] {
        run(objects);
    }
}
```

For `master`, the two `delegate_` lines become `smithay::delegate_dispatch2!(Server);`, and
`PhysicalProperties` gets `serial_number: "serial".into(),`.

Its output with smithay 0.7.0, first as it is and then with `--features system`:

```text
     1 objects made and destroyed, their client gone:     1539 bytes more held, a change of scale takes 60.0ns (median of 11)
  1000 objects made and destroyed, their client gone:    42339 bytes more held, a change of scale takes 8.3µs (median of 11)
 10000 objects made and destroyed, their client gone:   656739 bytes more held, a change of scale takes 131.8µs (median of 11)
100000 objects made and destroyed, their client gone:  5244259 bytes more held, a change of scale takes 1.1ms (median of 11)
```

```text
     1 objects made and destroyed, their client gone:      547 bytes more held, a change of scale takes 120.0ns (median of 11)
  1000 objects made and destroyed, their client gone:    73483 bytes more held, a change of scale takes 24.2µs (median of 11)
 10000 objects made and destroyed, their client gone:  1026763 bytes more held, a change of scale takes 188.0µs (median of 11)
100000 objects made and destroyed, their client gone:  8691787 bytes more held, a change of scale takes 2.3ms (median of 11)
```

With `master`, and likewise with a scratch copy of 0.7.0 that has the change below, every line has
1539 bytes held (547 with `system`), and a change of scale takes 60 to 130 ns. 0.7.1 holds the same
bytes as 0.7.0, with and without `system`, and after 100000 objects a change took 0.8 and 2.0 ms.

Run again on another virtual machine, all of these gave the same bytes. The times of those that grow
were higher there: after 100000 objects, 1.9 to 3.1 ms.

**Fix.** That of `4e83feb9`, whose change applies to 0.7.0 with `patch -p1`: make the `XdgOutput` only
if the output has none, and put that one into the user data of every object.

```diff
-                let xdg_output = XdgOutput::new(&inner);
-
                 if inner.xdg_output.is_none() {
-                    inner.xdg_output = Some(xdg_output.clone());
+                    inner.xdg_output = Some(XdgOutput::new(&inner));
                 }
+                let xdg_output = inner.xdg_output.as_ref().unwrap();
 
                 let client_scale = state.client_compositor_state(client).clone_client_scale();
                 let id = data_init.init(
                     id,
                     XdgOutputUserData {
-                        xdg_output,
+                        xdg_output: xdg_output.clone(),
                         last_client_scale: AtomicF64::new(client_scale.load(Ordering::Acquire)),
                         client_scale,
                     },
                 );
 
-                inner.xdg_output.as_ref().unwrap().add_instance(&id, &wl_output);
+                xdg_output.add_instance(&id, &wl_output);
```

**Known upstream?** Yes, and fixed: PR #2116 above. 0.7.1 (2026-12-17) came after it without it.
[#2024](https://github.com/Smithay/smithay/issues/2024), open, asks for more frequent patch releases.
No issue asking for a release with this fix was found (titles with "release" searched on 2026-12-31).

**This crate.** Not affected: it does not use smithay's dispatch of xdg-output. `src/xdg_output.rs`
keeps the objects itself and removes each when it is destroyed.

**Importance: low.** A compositor on a released smithay that offers xdg-output grows by some tens of
bytes for every such object a program ever had. A change of the output took 0.1 to 0.3 ms after 10000
objects and 1 to 3 ms after 100000.

## 18. winit: on X11 a redraw waits for as long as user events keep coming

**Versions.** 0.30.13, that of `Cargo.lock`, the newest stable release and the head of the branch
`v0.30.x`: **has the fault**. 0.31.0-beta.5, the newest release of all, and `master` at `c96635f1`
(2027-01-01): **winit no longer has the loop**, as 0.31 has no user events. A program that handles its
own messages until none waits still gets no redraw, see below.

**What happens.** On X11, `single_iteration()` in `src/platform_impl/linux/x11/mod.rs` handles user
events until their channel is empty, and delivers `RedrawRequested` after that:

```rust
// Empty the user event buffer
{
    while let Ok(event) = self.user_receiver.try_recv() {
        callback(Event::UserEvent(event), &self.event_processor.target);
    }
}
// Empty the redraw requests, below
```

If handling one event takes longer than it takes another thread to send the next, the queue does not
run empty, and a requested redraw is not delivered for as long as that goes on. Timers
(`AboutToWait`, and `NewEvents` of the next iteration) wait as well.

**Expected.** A redraw that was asked for comes after a bounded time, however fast events are sent.

**Program** (`winit = "=0.30.13"`, default features; `cargo build --release`):

```rust
//! A thread sends a user event every 5 ms for 2 s, handling one takes 20 ms, and the window asks for
//! a redraw with each. Prints every redraw: when it came and how long after the one before.
use std::thread;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowId};

const SEND_EVERY: Duration = Duration::from_millis(5);
const HANDLING_TAKES: Duration = Duration::from_millis(20);
const SENT: u32 = 400;

struct App {
    window: Option<Window>,
    start: Instant,
    last: Instant,
    handled: u32,
}

impl ApplicationHandler<()> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.window = Some(event_loop.create_window(Window::default_attributes()).unwrap());
    }

    fn user_event(&mut self, _: &ActiveEventLoop, _: ()) {
        thread::sleep(HANDLING_TAKES);
        self.handled += 1;
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if event == WindowEvent::RedrawRequested {
            let now = Instant::now();
            println!(
                "redraw at {:6} ms, {:6} ms after the one before, {:3} events handled",
                (now - self.start).as_millis(),
                (now - self.last).as_millis(),
                self.handled
            );
            self.last = now;
            if self.handled == SENT {
                event_loop.exit();
            }
        }
    }
}

fn main() {
    let event_loop = EventLoop::<()>::with_user_event().build().unwrap();
    let proxy = event_loop.create_proxy();
    thread::spawn(move || {
        // Lets the window open first.
        thread::sleep(Duration::from_millis(500));
        for _ in 0..SENT {
            let _ = proxy.send_event(());
            thread::sleep(SEND_EVERY);
        }
    });
    let now = Instant::now();
    event_loop.run_app(&mut App { window: None, start: now, last: now, handled: 0 }).unwrap();
}
```

Run on a private X server, without a window manager:

```sh
Xvfb :97 -screen 0 1280x800x24 &
DISPLAY=:97 env -u WAYLAND_DISPLAY ./target/release/redraw
```

Its output with winit 0.30.13. The first line is the window's first redraw. The thread starts to send
0.5 s later and has sent all 400 events after little more than 2 s; no redraw comes until the last of
them is handled, 8 s after the first. A second run printed 8545 ms.

```text
redraw at      0 ms,      0 ms after the one before,   0 events handled
redraw at   8546 ms,   8546 ms after the one before, 400 events handled
```

**Wayland, from reading, not run.** `single_iteration()` in `wayland/event_loop/mod.rs` handles the
events that the dispatch before it had collected (`pending_user_events`), and then the redraws. Events
sent while it handles them wait for the next iteration.

**Newer winit.** In 0.31, `EventLoopProxy::wake_up()` only sets a flag, and X11's `single_iteration()`
(`winit-x11/src/event_loop.rs`) calls `proxy_wake_up()` once before the redraws. What the application
does in that call is up to it. The documentation of `proxy_wake_up()` shows
`for i in self.receiver.try_iter()`, which goes on for as long as messages come. The same program
for 0.31 (`winit = "=0.31.0-beta.5"`, or `path = ".../winit/winit"` in a checkout of `master`):

```rust
//! The same for winit 0.31, which has no user events: a thread sends a message and wakes the loop
//! every 5 ms for 2 s, and `proxy_wake_up` handles what waits, 20 ms each.
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowAttributes, WindowId};

const SEND_EVERY: Duration = Duration::from_millis(5);
const HANDLING_TAKES: Duration = Duration::from_millis(20);
const SENT: u32 = 400;
/// How many messages one `proxy_wake_up` handles at the most.
const AT_MOST: usize = 16;

struct App {
    window: Option<Box<dyn Window>>,
    messages: Receiver<()>,
    proxy: EventLoopProxy,
    start: Instant,
    last: Instant,
    handled: u32,
}

impl App {
    fn handle(&mut self) {
        thread::sleep(HANDLING_TAKES);
        self.handled += 1;
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.window = Some(event_loop.create_window(WindowAttributes::default()).unwrap());
    }

    fn proxy_wake_up(&mut self, _: &dyn ActiveEventLoop) {
        for _ in 0..AT_MOST {
            if self.messages.try_recv().is_err() {
                return;
            }
            self.handle();
        }
        self.proxy.wake_up();
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if event == WindowEvent::RedrawRequested {
            let now = Instant::now();
            println!(
                "redraw at {:6} ms, {:6} ms after the one before, {:3} events handled",
                (now - self.start).as_millis(),
                (now - self.last).as_millis(),
                self.handled
            );
            self.last = now;
            if self.handled == SENT {
                event_loop.exit();
            }
        }
    }
}

fn main() {
    let event_loop = EventLoop::new().unwrap();
    let proxy = event_loop.create_proxy();
    let (sender, messages) = channel();
    let own_proxy = proxy.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(500));
        for _ in 0..SENT {
            let _ = sender.send(());
            proxy.wake_up();
            thread::sleep(SEND_EVERY);
        }
    });
    let now = Instant::now();
    let app = App { window: None, messages, proxy: own_proxy, start: now, last: now, handled: 0 };
    event_loop.run_app(Box::new(app)).unwrap();
}
```

With `AT_MOST` at 16, as printed, both printed 26 lines, here those of 0.31.0-beta.5 in part:

```text
redraw at      0 ms,      0 ms after the one before,   0 events handled
redraw at    821 ms,    821 ms after the one before,  16 events handled
redraw at   1143 ms,    321 ms after the one before,  32 events handled
redraw at   1464 ms,    321 ms after the one before,  48 events handled
...
redraw at   8540 ms,    321 ms after the one before, 400 events handled
```

With `usize::MAX`, so that it handles until none waits, both printed two lines, here of beta.5:

```text
redraw at      0 ms,      0 ms after the one before,   0 events handled
redraw at   8540 ms,   8540 ms after the one before, 400 events handled
```

**Proposed fix for 0.30.x.** Stop handling user events after a short time, and leave the rest for the
next iteration. That one follows at once: `has_pending()` sees what is left and polls without waiting.
Tried in a scratch copy of 0.30.13; the 10 ms are a choice:

```diff
         // Empty the user event buffer
         {
+            let began = Instant::now();
             while let Ok(event) = self.user_receiver.try_recv() {
                 callback(Event::UserEvent(event), &self.event_processor.target);
+                // What is left waits for the next iteration, which follows at once.
+                if began.elapsed() >= Duration::from_millis(10) {
+                    break;
+                }
             }
         }
```

The program then printed a redraw after each event, 20 ms apart, 401 lines to the end at 8556 ms.
Events that are quick to handle are still handled many to a redraw.

Two other changes of that loop were tried with the same program:

- **At most 16 events** (`for _ in 0..16`): a redraw every 321 ms. The bound is a number of events, so
  the time between redraws grows with what one takes.
- **Only as many as waited when the loop began** (collected first, then handled), which is what the
  Wayland loop does: redraws at 520, 580, 821, 1786, 5583 and 8538 ms. Where events come faster than
  they are handled for good, each batch is about four times the one before here, and so is the time
  to the next redraw. It does help where a handler causes the next event itself and no queue builds
  up (from reading, not run).

None of them keeps the queue from growing while events come faster than they are handled; only the
sender can.

**Known upstream?** No issue or pull request about this was found (titles and texts searched by
keywords on 2027-01-01 with GitHub's search, and on the web). Nearest by subject, and about other
things: [#4668](https://github.com/rust-windowing/winit/issues/4668) (Wayland, no frames) and
[#4653](https://github.com/rust-windowing/winit/pull/4653) (redraws starve on Windows with several
windows). The loop went from 0.31 with
[#3694](https://github.com/rust-windowing/winit/pull/3694), which removed user events.

**This crate.** Its compositor runs in a task that a client can wake again and again, and with Slint's
winit backend such a wake is a user event. A video player that committed faster than its pictures were
converted left an old picture on the screen for up to 15.8 s (seen in a session of an agent under
X11, not run again for this entry). The crate's workaround, a pause in that task so that the queue
runs empty, is under way and not in the code at commit `58cbf07`.

**Importance: medium, on X11 only** for an application whose user events can arrive faster than it
handles them: its window stops changing although it is still busy drawing. 0.30 is what Slint 1.19.0
uses.

## 19. wayland-rs: with libwayland-server, every `Display` leaks its timer

**Versions.** wayland-backend 0.3.17 (the newest release, of 2026-08-14), its `system` implementation
of the server, with libwayland 1.22.0. The branch of the 0.3 releases, `v0.31.x` at `a76035e4`
(2026-09-24), and `master` at `6034b4fa` (2026-12-28) have the same code (line numbers there: timer
added at 358 and 388, display destroyed at 451 and 477). `master` was run, `v0.31.x` only read.

**What happens.** `InnerBackend::new()` in `src/sys/server_impl/mod.rs` adds a timer to the display's
event loop (line 356 of 0.3.17), and nothing removes it: `Drop for State` destroys the clients, the
globals and the display. `wl_display_destroy()` destroys the loop, and `wl_event_loop_destroy()` frees
only the sources that were removed before (`src/event-loop.c`). Its documentation, in 1.22.0: "one must
call wl_event_source_remove() on all event sources before destroying the event loop context".

**Expected.** Dropping a `Display` frees what creating it allocated.

**Program** (`wayland-server = { version = "=0.31.14", features = ["system"] }`, and for a backtrace
with line numbers `debug = true` in `[profile.release]`):

```rust
//! `timerleak N` makes and drops N displays, one after the other.
use wayland_server::Display;

fn main() {
    let n: usize = std::env::args().nth(1).map_or(1000, |n| n.parse().unwrap());
    for _ in 0..n {
        drop(Display::<()>::new().unwrap());
    }
    println!("{n} displays made and dropped");
}
```

Run with GCC's LeakSanitizer, preloaded, as it needs no nightly compiler:

```sh
cargo build --release
LD_PRELOAD=$(gcc -print-file-name=liblsan.so.0) target/release/timerleak 1000
```

Before the fix, 1000 displays (backtrace cut after the frame of wayland-backend; the exit status
is 23):

```text
1000 displays made and dropped

=================================================================
==4752==ERROR: LeakSanitizer: detected memory leaks

Direct leak of 88000 byte(s) in 1000 object(s) allocated from:
    #0 0x735ebaa17f77 in calloc ../../../../src/libsanitizer/lsan/lsan_interceptors.cpp:90
    #1 0x735ebb01e213 in wl_event_loop_add_timer (/lib/x86_64-linux-gnu/libwayland-server.so.0+0xa213)
    #2 0x5fd7d843e070 in [...]InnerBackend[...]new [...]/wayland-backend-0.3.17/src/sys/server_impl/mod.rs:356
    [...]

SUMMARY: LeakSanitizer: 88000 byte(s) leaked in 1000 allocation(s).
```

The leak grows with the number of displays:

| Displays made and dropped | 1 | 100 | 1000 | 10000 |
|---|---|---|---|---|
| Bytes leaked, 0.3.17 | 88 | 8800 | 88000 | 880000 |
| Bytes leaked, with the fix | 0 | 0 | 0 | 0 |

`master` (wayland-server as a `path` dependency on a clone, which builds wayland-backend from it),
without the fix: 88 bytes for 1 display and 88000 for 1000, from line 386.

**Fix.** Remove the source before the display is destroyed. Tried in a copy of 0.3.17, put in place
with `[patch.crates-io]`; wayland-rs's tests were not run, nor was the fix tried on `master`:

```diff
         unsafe {
+            // libwayland frees an event source only if it was removed before its loop is destroyed
+            ffi_dispatch!(wayland_server_handle(), wl_event_source_remove, self.timer_source);
             ffi_dispatch!(wayland_server_handle(), wl_display_destroy, self.display);
         }
```

After it, with 1000 displays the program printed only this and exited with 0:

```text
1000 displays made and dropped
```

`InnerBackend::new()` does not check that `wl_event_loop_add_timer()` returned a source. It returns
NULL when it cannot make one, which the added line would pass on (from reading; the existing
`wl_event_source_timer_update()` would too).

**Known upstream?** No issue or pull request about this was found (2027-01-02: GitHub's search for
`wl_event_source_remove`, `wl_event_loop_add_timer` and "timer leak", the titles of the open pull
requests and of what a search for "leak" lists, and a web search).
[wayland-rs#448](https://github.com/Smithay/wayland-rs/issues/448), a closed audit with valgrind, names
no timer.

**This crate.** With `bind-wayland-display`, every `Compositor` that is made and dropped leaks these 88
bytes (found with LeakSanitizer at commit `77da4f1`). It has no workaround.

**Importance: very low.** It matters little to a program with one compositor, which loses 88 bytes
once. It takes a program that keeps making displays, and it shows in leak checks.

## 20. Slint: a timer can go on firing although its `running` is false

**Versions.** 1.19.0 and 1.19.1 (the newest release): run, with the same output. The source files
named below are the same in both (compared); line numbers are of 1.19.0.
`master` at `7fe9d64` (2027-01-01) has the same two change callbacks and the same `update_timers()`;
its change tracker has a queue for each `SlintContext`, and fills and runs it in the same order (read,
not run).

**What happens.** A `Timer` whose `running` is a binding can be started and never be stopped: its
`triggered` goes on being called while `running` reads false. It takes four things in one pass of the
`changed` handlers:

1. another timer of the same component changes its `running` or `interval`, which has Slint set all
   timers of that component from their `running`;
2. this happens while the `running` of the timer in question is true;
3. a `changed` handler that runs after that makes it false again;
4. Slint's change tracker of the timer's own `running` has not run before that handler in this pass.
   If it has, it has seen true, the handler marks it again, and it stops the timer.

The fourth depends on what ran in earlier passes. The steps `py = true` and `py = false` of the program
are there for it: they look as if they did nothing, but without them `b` does not fire at all (0 times
in 1 s, with both releases).

**Expected.** A timer whose `running` is false does not fire.

**Program** (`slint = "=1.19.0"` and `i-slint-backend-testing = "=1.19.0"`, and the same with
`=1.19.1`):

```rust
use std::time::Duration;

slint::slint! {
    #[edition = "1.19"]
    export component Demo inherits Window {
        in property <bool> px; in property <bool> py; property <bool> done;
        out property <int> fired; out property <bool> b-running: b.running;
        changed py => { root.done = root.py; }
        a := Timer { interval: 3600s; running: root.px; triggered => {} }
        b := Timer { interval: 1ms; running: root.py && !root.done; triggered => { root.fired += 1; } }
    }
}

/// Lets 50 ms of mock time pass in steps of 1 ms, running timers and `changed` handlers.
fn pass(ui: &Demo, what: &str) {
    let before = ui.get_fired();
    for _ in 0..50 {
        i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(1));
    }
    println!("{what}: b.running = {}, b fired {} times in 50 ms", ui.get_b_running(), ui.get_fired() - before);
}

fn main() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = Demo::new().unwrap();
    pass(&ui, "start");
    // Needed: these two steps change the order in which the `changed` handlers run later.
    ui.set_py(true);
    pass(&ui, "py = true");
    ui.set_py(false);
    pass(&ui, "py = false");
    ui.set_py(true);
    ui.set_px(true);
    pass(&ui, "py = true, px = true");
    pass(&ui, "later");
}
```

Its output with 1.19.0:

```text
start: b.running = false, b fired 0 times in 50 ms
py = true: b.running = false, b fired 0 times in 50 ms
py = false: b.running = false, b fired 0 times in 50 ms
py = true, px = true: b.running = false, b fired 49 times in 50 ms
later: b.running = false, b fired 50 times in 50 ms
```

and with 1.19.1:

```text
start: b.running = false, b fired 0 times in 50 ms
py = true: b.running = false, b fired 0 times in 50 ms
py = false: b.running = false, b fired 0 times in 50 ms
py = true, px = true: b.running = false, b fired 49 times in 50 ms
later: b.running = false, b fired 50 times in 50 ms
```

**Other cases**, changes of the program, each with the two `py` steps kept, run with 1.19.0 and 1.19.1:

- `px` set before `py`: `b` never fires. The order decides which `changed` handler runs first, see below.
- The two `py` steps left out, also from the two cases below: `b` never fires.
- `a` running from the start and stopped (`px = false`) together with `py = true`: the fault, 999
  calls in 1 s. So it is with `a.interval` bound to a property that is changed together with
  `py = true`, while `a` never runs.
- After the fault of the program, `px = false`: `b` fires once more and stops.

**Cause** (read in the source; the cases above agree with it).

- `internal/compiler/passes/lower_timers.rs:96-98` gives every `Timer` a change callback for `running`
  and one for `interval`. Both call `UpdateTimers`, which is about all timers of the component, not
  that one.
- `internal/compiler/generator/rust.rs:1993-2018` generates it: `update_timers()` reads the `running`
  of every timer of the generated component, starts those that are to run and do not, and calls
  `stop()` on the others (line 2014). It is also called once at initialization. The timers of inlined
  components are among them (`passes/inlining.rs:437`).
- A change callback is a `ChangeTracker`, which calls its handler only if the value differs from the
  one it saw last (`internal/core/properties/change_tracker.rs:131`).
- Trackers that were marked are run in one round, the one marked last first
  (`run_change_handlers_once()`, `change_tracker.rs:248`; `append()` puts a node at the front,
  `internal/core/properties.rs:189`).
- The order of marking follows from earlier evaluations. A tracker, and a binding that is evaluated
  again, drops what it had registered and registers anew with each property it reads, at the front of
  that property's list (`change_tracker.rs:122`, `properties.rs:779` and `477`). A change of the
  property marks from the front, a binding passing it on at once to what depends on it
  (`mark_dependencies_dirty()`, `properties.rs:861`). So of the trackers that one property leads to, the
  one whose registration with it is the oldest is marked last and runs first.

For `py` these are the tracker of `changed py`, which reads it, and that of `b.running`, which depends
on it through the binding of `b.running`. A copy of `i-slint-core` 1.19.0 that printed each tracker it
ran showed:

- The first `py = true`: the tracker of `b.running` runs first. It sees true and calls
  `update_timers()`. Then `changed py` sets `done`, and the tracker of `b.running` runs again, sees
  false and stops `b`. In that second run the binding registers with `py` anew, so that the tracker of
  `changed py` now has the older registration.
- `py = false`: `changed py` runs first, and `done` is false again.
- `py = true` with `px = true`: `px` was set last, so the tracker of `a.running` runs first. Its
  `update_timers()` finds `py && !done` true and starts `b`. Then `changed py` runs and sets `done`.
  Then the tracker of `b.running` reads false, as it did the last time, and calls nothing.

Nothing stops `b` until `update_timers()` is called again, by a change of `running` or `interval` of
some timer of the component, or `b.running` is seen to be true and then false.

**Possible fix** (not written or compiled). One change tracker for each timer, over the pair of its
`running` and `interval`, whose handler starts, restarts or stops that timer alone. Then nothing but
that tracker starts the timer after initialization, so the value it saw last is the one the timer was
set from, and a handler that changes it back later in the pass marks it again and it sees the
difference. Giving each timer its own update function but keeping the two trackers would not be enough:
a change of `interval` while `running` is true for the moment would still start a timer that the
tracker of `running` does not know of.

**Known upstream?** No issue about this was found (Slint's issues and pull requests searched by
keywords, "Timer running false", "Timer keeps firing" and "update_timers changed", on 2027-01-02 with
GitHub's search, titles of the first 30 results of each read).

**This crate.** `examples/launcher` had such a timer: one of 1 ms that ran while a window that covers
the area from the start was not noted yet. In full screen mode it could be started when another timer
of the window ended, and went on every millisecond. It does that work in a one-time timer now (commit
`afccffb`).

**Importance: medium.** It takes a particular order, but then `triggered` is called although the
program says it is not to be, and a short interval keeps the processor busy without anything to show
for it.
