# slint-wayland-compositor

Write Wayland compositors in [Slint](https://slint.dev), in the spirit of Qt Quick Wayland Compositor.

A Wayland server lives in the Slint event loop and hands the windows of its clients to the user
interface as a model. `.slint` code shows them with `ShellSurfaceItem`, wherever and however it
likes: floating with a title bar, filling the screen, on a tab.

A compositor needs these four files, and the system libraries under [Requirements](#requirements).
`cargo run` in an X11 or Wayland session shows it as a window of that session, with a terminal inside.
`weston-terminal` may print `could not load cursor 'dnd-move'` and the like, which is harmless.

```toml
# Cargo.toml
[dependencies]
slint = "1.19"
slint-wayland-compositor = "0.1"

[build-dependencies]
slint-build = { version = "1.19", features = ["experimental-module-builds"] }
```

```slint
// ui/main.slint
import { ShellSurfaceItem, WaylandCompositor } from "@wayland_compositor";
export { WaylandCompositor }

export component MainWindow inherits Window {
    for toplevel in WaylandCompositor.toplevels: ShellSurfaceItem {
        toplevel: toplevel;
    }
}
```

```rust
// build.rs: nothing special, depending on the crate makes the import work
fn main() {
    slint_build::compile("ui/main.slint").unwrap();
}
```

```rust
// src/main.rs
slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ui = MainWindow::new()?;
    let compositor = slint_wayland_compositor::Compositor::new()?;
    compositor.bind(&ui);
    compositor.spawn_program("weston-terminal", [""; 0])?;
    ui.run()?;
    Ok(())
}
```

The example starts `weston-terminal` (package `weston`; on Alpine install both `weston-terminal` and
`weston`, which has the images of the window frame: without them `weston-terminal` crashes as it
opens). If it is not installed, `spawn_program()` returns an error and the program ends with
`Error: Os { code: 2, kind: NotFound, message: "No such file or directory" }`, which does not name
the program.

The crate and the build script of its user need the `experimental-module-builds` feature of
`slint-build`, which is what makes `@wayland_compositor` importable. It is experimental in Slint,
and so is this crate.

With Slint 1.19 a `.slint` file can have only one `import` statement from `@wayland_compositor`: two
in the same file fail to build, with the errors E0124 and E0062 in the generated code. Several files
can have one each.

In a Wayland session, `run()` returns an error when the display server goes away, with the window
still shown, and Slint then keeps the window and with it the compositor: call `hide()` on your
component after `run()`, also when it failed, before you leave `main()`, or the socket files stay in
`XDG_RUNTIME_DIR`.

### Project layouts

A package whose build script compiles `.slint` code that imports `@wayland_compositor` has to depend
on `slint-wayland-compositor` itself, under that name:

- A dependency through another crate of yours is not enough for the import. A package that only
  uses what that crate compiled needs no dependency of its own: the crate can
  `pub use slint_wayland_compositor;` for it.
- If that crate is itself a Slint library (it has a `links` key and is compiled with `as_library()`)
  whose `.slint` file imports `@wayland_compositor`, depend on both it and
  `slint-wayland-compositor`, and import `WaylandCompositor` from `@wayland_compositor` in your own
  `.slint` file, not through the library. With Slint 1.19 a global that a library passes on does not
  compile (`unresolved import` of `InnerWaylandCompositor`).
- Do not rename the dependency. The code Slint generates refers to `slint_wayland_compositor`, so it
  does not compile. If you have to rename it, say to `compositor`, add
  `extern crate compositor as slint_wayland_compositor;` to your crate root.
- The `slint!` macro cannot import `@wayland_compositor`. Put the code in a `.slint` file and compile
  it in `build.rs`, as above.

Without the direct dependency, and with the macro, the build fails with
`Cannot find requested import "@wayland_compositor" in the library search path`, which does not say
why.

### Editors, viewer and preview

`slint-lsp`, its live preview and `slint-viewer` do not run cargo, so they do not know where
`@wayland_compositor` is and report `Cannot find requested import`. Tell them with a
`slint-project.json` next to your `Cargo.toml`:

```json
{
    "edition": "1.19",
    "main": "ui/main.slint",
    "library-paths": { "wayland_compositor": "wayland-compositor.slint" }
}
```

and a link to the library's file, which you make again after updating the crate (keep it out of
version control, and do not edit what it points to):

```sh
ln -sfn "$(cargo metadata --format-version 1 | jq -r '.packages[] | select(.name == "slint-wayland-compositor") | .manifest_path | rtrimstr("Cargo.toml")')ui/wayland-compositor.slint" wayland-compositor.slint
```

The language server finds the project file by itself if the folder your editor has open contains
it. The viewer has to be told: `slint-viewer .`, or `slint-viewer --project-root . ui/other.slint`.
No windows of clients are shown there. Your build does not change.

Without a project file, give the absolute path of `ui/wayland-compositor.slint`:
`slint-viewer -L wayland_compositor=/path/to/it`, `slint-lsp -L wayland_compositor=/path/to/it`, or
in VS Code the setting `slint.libraryPaths`, `{"wayland_compositor": "/path/to/it"}` (from the
extension's source; not tried in VS Code itself).

To run your application with Slint's live preview (`SLINT_LIVE_PREVIEW=1` when building, and
Slint's `live-preview` feature), its build script has to pass the path on, or the application builds
and then fails to start with the same `Cannot find requested import`:

```rust
// For the live preview, in build.rs
fn main() {
    println!("cargo:rerun-if-env-changed=DEP_WAYLAND_COMPOSITOR_SLINT_LIBRARY_SOURCE");
    let library = std::env::var_os("DEP_WAYLAND_COMPOSITOR_SLINT_LIBRARY_SOURCE").unwrap();
    let paths = std::collections::HashMap::from([("wayland_compositor".to_string(), library.into())]);
    let config = slint_build::CompilerConfiguration::new().with_library_paths(paths);
    slint_build::compile_with_config("ui/main.slint", config).unwrap();
}
```

## Requirements

The crate is for Linux and needs Rust 1.96 or newer: Slint 1.19 declares less, but some of the
newest versions of its dependencies, which a project without a lock file gets, need 1.96. To build
it you need a C compiler, `pkg-config` and two system libraries, here with their Debian package
names: `libfontconfig1-dev` and `libxkbcommon-dev`.

Optional features need more. Slint's linuxkms backend, which runs a compositor without a windowing
system (`backend-linuxkms` of the launcher), needs `libinput-dev`, `libudev-dev`, `libgbm-dev` and
`libseat-dev`, the last one not in the `noseat` variant. `bind-wayland-display` needs nothing more
to build, only a library at run time (see below).

With Skia (`renderer-skia`) and an existing lock file, the build may stop in `bindgen` because
`syn::file::File` does not implement `syn::parse_quote::ParseQuote`: the lock file has `bindgen` and
`prettyplease` on different major versions of `syn`. `cargo update` helps. Updating only
`prettyplease` may not.

At run time a compositor needs the libraries it is linked to, `libfontconfig1`, `libxkbcommon0` and
GCC's `libgcc_s`. It needs a font, too: without one no text is drawn and nothing says why (seen on
X11 with FemtoVG). And it needs others that it only loads while it runs, so that neither the build
nor `ldd` asks for them.
Buffers of clients on the GPU need libEGL (`libegl1`, with a driver like Mesa's `libegl-mesa0`). A
compositor on X11 also runs without `libEGL.so.1`, with Slint rendering with GLX from `libgl1` and
`libglx-mesa0`: clients then use shared memory. In a Wayland session Slint's OpenGL renderers need
libEGL themselves, and a compositor does not start without it. On X11 it also needs `libx11-6`,
`libx11-xcb1`, `libxcursor1`, `libxi6` and `libxkbcommon-x11-0`, in a Wayland session
`libwayland-client0` and `libwayland-egl1`, and with `bind-wayland-display` `libwayland-server0`.
These are what Slint's winit backend was seen to load.

A launcher on the linuxkms backend, on the reTerminal, is linked to `libinput10`, `libxkbcommon0`,
`libudev1`, `libgbm1`, `libfontconfig1`, `libc6` and `libgcc-s1`, and with Skia to `libfreetype6`
and `libstdc++6`. While it runs it loads `libegl1`, `libx11-6` and `libx11-xcb1`, and through EGL
`libegl-mesa0`; these and Mesa bring in more (FemtoVG and
Skia alike, 2026-12-30, commit 20782ec, Slint 1.19.0, ten entries in its list). A font is needed
there too: with an empty font configuration a program without a font of its own ran, drew no text
and said nothing (the launcher brings one).

In a Wayland session whose compositor does not offer the cursor-shape protocol, install a cursor
theme, such as `adwaita-icon-theme` of Debian and Ubuntu: without one, the pointer can stay
invisible after it was over a client that draws or hides its own cursor, because winit then loads
cursors from an XCursor theme (a Slint program without this crate does the same after hiding its
cursor).

Programs the compositor starts run with its user and groups. Where it runs as root, or in the groups
`video`, `render` and `input` for the linuxkms backend, so do they, and they can open those devices.
They inherit its environment as well, `DISPLAY` and `SLINT_BACKEND` included, with
`WAYLAND_DISPLAY` set to its socket and without `WAYLAND_SOCKET`, and its standard input, output
and error and its process group: `kill 0` in a shell command therefore signals the application too.
Nothing ends the programs with the compositor.

The names on other distributions:

| | Fedora | Arch Linux | Alpine |
|---|---|---|---|
| Build | `gcc pkgconf-pkg-config fontconfig-devel libxkbcommon-devel` | `gcc pkgconf fontconfig libxkbcommon` | `gcc musl-dev pkgconf fontconfig-dev libxkbcommon-dev` |
| Run, on X11 | `fontconfig libxkbcommon libX11 libX11-xcb libXcursor libXi libxkbcommon-x11 libglvnd-glx mesa-libGL` | `fontconfig libxkbcommon libx11 libxcursor libxi libxkbcommon-x11 libglvnd mesa` | `fontconfig libxkbcommon libgcc libx11 libxcursor libxi libxkbcommon-x11 mesa-gl` |
| libEGL | `libglvnd-egl mesa-libEGL` | `libglvnd mesa` | `mesa-egl` |
| Wayland session | `libwayland-client libwayland-egl` | `wayland` | `wayland-libs-client wayland-libs-egl` |
| `bind-wayland-display`, run | `libwayland-server` | `wayland` | `wayland-libs-server` |
| linuxkms, build | `libinput-devel systemd-devel mesa-libgbm-devel libseat-devel` | `libinput systemd-libs mesa seatd` | `libinput-dev eudev-dev mesa-dev libseat-dev` |

Arch Linux and Alpine install no font by themselves: add `ttf-dejavu` on Arch Linux and `font-dejavu`
on Alpine.

With these, and the Debian packages named above, the packaged crate was built on Debian 13,
Fedora 45, Arch Linux (20261220) and Alpine 3.25.1, x86_64, on 2026-12-28 (commit 6f09a93, Rust
1.101.0), and a program made of the example above ran in a Wayland session of each distribution's
Weston (14.0.2, 15.0.2, 16.0.93 and 16.0.0, headless), with FemtoVG on Mesa's software rasterizer:
`weston-terminal` and `weston-simple-shm` were shown in it. On 2026-12-24 it was also started on
Xvfb on the four. The linuxkms backend was not run there, and it and `bind-wayland-display` were only
built, on 2026-12-24.

On Alpine, and other systems with musl, turn off the static linking that Rust does by default there,
in `.cargo/config.toml` of your project:

```toml
[target.'cfg(target_env = "musl")']
rustflags = ["-C", "target-feature=-crt-static"]
```

Without it the build does not find `-lxkbcommon`, `-lfontconfig` and `-lfreetype`. A statically linked compositor
is no option, as it cannot load the libraries of the window system.

On 32-bit targets, where a process has few addresses, the shared memory pools of one connection may
take 512 MiB and those of all connections 1 GiB, and one that asks for more is disconnected (so two
can take all of it, and others that then ask are disconnected while the compositor goes on); the
default of `Compositor::set_shm_memory_limit()` is 512 MiB instead of 1 GiB, and an application
that raises it can still run out of addresses. i686 was run on a 64-bit kernel, with the unit and
protocol tests of the library, without a Slint renderer, a GPU driver or `bind-wayland-display`;
the rendered tests and those of the examples also passed there, with Mesa's software rasterizer
(commit 083333b).
32-bit ARM (`armv7-unknown-linux-gnueabihf`) ran on the reTerminal, as a 32-bit process on its
64-bit kernel: the unit and protocol tests of the library, and the launcher on linuxkms with Skia
and with FemtoVG, whose clients used dmabufs at about 60 frames per second (2026-12-30, commit
88e9d8e, Slint 1.19.0, ten entries in the launcher's list). At commit 145ff82 the unit tests
passed there, and a few protocol tests failed for faults of the tests, which are in
[docs/releasing.md](https://github.com/signal-slot/slint-wayland-compositor/blob/main/docs/releasing.md#ci-and-tests).
Nothing was run on 32-bit hardware or a 32-bit kernel.

## Showing the windows

`ShellSurfaceItem` can go where other elements go, with these rules:

- **Overviews.** For small pictures of the windows, draw an `Image` for each of `toplevel.views`,
  scaled: such pictures take no input and disturb nothing. If the small windows are to be used too,
  show them in second `ShellSurfaceItem`s with `focus-on-create: false`, or each activates its window
  as it is made. When the item that has the keyboard goes, the keys that are down are released and no
  other item takes the keyboard by itself: call `activate()` of one that stays.
- **Scaling and rotating.** Put `transform-scale` and `transform-rotation` on an element around the
  item, not on the item itself. Clicks, menus, moving and resizing then work. Dragging something into
  or out of such a window does not, menus can be placed wrongly near the edges of the output, and a
  cursor the client names while the pointer rests is shown with the next movement.
- **Scrolling.** In a `Flickable`, set `mouse-drag-pan-enabled: false`, or dragging with the mouse in
  a window can scroll instead (`ScrollView` has it off already). A press that the `Flickable` takes
  over to scroll is not a click for the client. The wheel over a window goes to the client. Slint
  scrolls a window into view when it gets the keyboard, and one that is scrolled out keeps it. Menus
  are cut off at the edge of the `Flickable`.
- **Clipping.** `clip: true` around an item cuts off its menus and shadows as well. Rounded corners
  cut the picture only: the pointer still reaches the client there.
- **Closing.** An item goes with the row of its toplevel, so there is no time for a closing animation
  of the window.
- **One Slint window.** A compositor serves the window given to `bind()` last. In windows of other
  components `WaylandCompositor.toplevels` is empty. Do not put a `ShellSurfaceItem` in a
  `PopupWindow`: clicks and keys work there, but menus, drags and cursors go wrong.
- **Tabs.** Make only the item of the window that is shown, and follow `activated`, as the compositor
  activates another window when one closes:

```slint excerpt
// In MainWindow
property <int> current;

for toplevel in WaylandCompositor.toplevels: Rectangle {
    property <bool> activated: toplevel.activated;
    changed activated => {
        if self.activated {
            root.current = toplevel.id;
        }
    }
    init => { root.current = toplevel.id; }
    if toplevel.id == root.current: ShellSurfaceItem { toplevel: toplevel; }
}
```

  A window without an item goes on drawing at full speed, and something dragged can still be dropped
  into it where its item last was. `set-minimized()` ends both, but the compositor never activates a
  minimized window, so your UI then has to choose what to show when the shown one closes. With
  `visible` instead of `if`, set `focus-on-create: false` and call the item's `activate()` when the
  tab changes.

## Sorting and filtering the windows

`WaylandCompositor.toplevels` works with Slint's model adapters. Make them in a pure callback of
your window, and they are made anew when `bind()` sets another list; one made earlier stays empty.

```slint excerpt
// In MainWindow. Import WaylandToplevel from "@wayland_compositor" as well.
pure callback sorted([WaylandToplevel]) -> [WaylandToplevel];

VerticalLayout {
    for toplevel in root.sorted(WaylandCompositor.toplevels): Text {
        text: toplevel.title;
    }
}
```

```rust
// In main(), before ui.run()
use slint::{ModelExt, ModelRc};
use slint_wayland_compositor::ui::WaylandToplevel;

ui.on_sorted(|toplevels| {
    ModelRc::new(toplevels.sort_by(|a: &WaylandToplevel, b: &WaylandToplevel| a.title.cmp(&b.title)))
});
```

- Use `SortModel` for task bars and lists, not for `ShellSurfaceItem`. When a row changes its place,
  Slint makes its element anew: the window loses its position and, with `focus-on-create`, takes
  the keyboard. Without `focus-on-create` it loses the keyboard, with the keys that are down
  released, until it is clicked or `activate()` is called. To change which window is on top, set
  `z` and `stacking` instead.
- `FilterModel`, `MapModel` and `ReverseModel` keep the elements of the rows that stay. A window
  that is filtered out and comes back gets a new element, so hide minimized windows with `visible`
  instead of filtering them out.
- The closures should only read. What changes a window, like `activate()` or `set_minimized()`, can
  make Slint panic there: call it from `slint::Timer::single_shot()` with a duration of zero, and not
  for every row that changes, or it never ends.

## Slint versions

The crate works with Slint 1.19. The workspace build (the library and the examples, which import
`@wayland_compositor`) and the protocol tests pass with Slint 1.19.0 and with 1.19.1, the newest
release as of 2026-12-28. 1.18 and older do not satisfy the requirement.

The requirement in `Cargo.toml` is `"1.19"`, which also lets cargo pick 1.20 and any later 1.x
release. Those are not tested before they are published, and `experimental-module-builds`, which
makes `@wayland_compositor` importable, is experimental: **it may break with any Slint minor
release**. If it does, stay on the last version that worked: keep your `Cargo.lock`, or require
that version exactly in your own `Cargo.toml` (`slint = "=1.19.1"` and `slint-build = "=1.19.1"`).

A [weekly job](https://github.com/signal-slot/slint-wayland-compositor/blob/main/.github/workflows/slint-latest.yml)
builds the workspace and runs the protocol tests, the unit tests of the library, the tests of the
examples and those that render without a screen with the newest published Slint to notice such a
break. It runs
[`scripts/test-latest-slint.sh`](https://github.com/signal-slot/slint-wayland-compositor/blob/main/scripts/test-latest-slint.sh),
which you can run yourself; it leaves `Cargo.lock` as it was.

## Slint backends

The crate is made for Slint's winit backend, which is the default, and its linuxkms backend.

The Qt backend (feature `backend-qt` of `slint`) works with limits. Clients use shared memory only.
Their frame callbacks come from a timer at about 60 per second, whatever Slint renders, and no commit
is ever said to have been shown. One notch of a mouse wheel scrolls two in clients. Accents typed
with dead keys are lost. At a scale factor other than 1, clients are told a smaller screen at scale 1
and are enlarged, so they look blurry. (Seen with Slint 1.19.0 and Qt 6.4.2 on Xvfb.)

Slint 1.19 builds the Qt backend only with that feature, and then picks it without being asked if it
finds Qt. Any crate in your dependency tree can turn the feature on:
`cargo tree -e features -i i-slint-backend-qt` shows which one did, and finds no such package if the
feature is off. To use winit all the same, call
`slint::BackendSelector::new().backend_name("winit".into()).select()?` before you create your window,
or set `SLINT_BACKEND=winit`, which the programs the compositor starts inherit.
`SLINT_DEBUG_PERFORMANCE=refresh_lazy,console` prints which backend runs.

The crate turns Slint's default features on, so `default-features = false` in your project has no
effect. You can add renderers to them. With Slint's `renderer-femtovg-wgpu`, `renderer-vello` and
software renderers, clients use shared memory only, and so they do when Skia renders through wgpu,
which `renderer-skia` does where it can use Vulkan. Skia on wgpu also does not tell when it has
rendered (unless Slint's `unstable-wgpu-29` or `unstable-wgpu-30` feature is on): frame callbacks then
come from a timer, and no commit is said to have been shown. Choose `renderer-skia-opengl` instead of
`renderer-skia`, or start with `SLINT_BACKEND=winit-skia-opengl`.
`Compositor::gpu_buffers_unavailable_reason()` says why clients have to use shared memory.

## Screen readers

Screen readers find each `ShellSurfaceItem` as a group named by the window's title (or its app id),
which they can activate. Give your own title bars and task bar an `accessible-role` and an
`accessible-label`. Clients with accessibility of their own appear beside the compositor, without
their positions on the screen.

## Clients in containers and sandboxes

A client in a container or sandbox connects like any other, once it can reach the socket,
`$XDG_RUNTIME_DIR/` followed by `socket_name()`: mount it into the container and set
`WAYLAND_DISPLAY` to where it is there. Who can connect is a matter of file permissions: the socket
gets its own from your umask (with 022 only your user may write to it, which connecting needs), and
`XDG_RUNTIME_DIR` is usually closed to other users. Root connects all the same, also from a
container. `Toplevel::pid` is 0 for a client the compositor cannot see, as it is outside of the
compositor's PID namespace. Shared memory in a file can be refused, see [What does not](#what-does-not).

## Try it

Run these in a clone of the repository, as the published package does not have the examples or the
scripts:

```sh
cargo run -p minimal -- weston-terminal     # a small desktop with floating windows

scripts/slint-demos.sh                      # fetches Slint and builds its demos
PATH=$PWD/target/slint-demos/release:$PATH cargo run --release -p launcher
```

[`examples/minimal`](https://github.com/signal-slot/slint-wayland-compositor/tree/main/examples/minimal)
shows a small on-screen keyboard while a text field of a client has the focus:
[`keyboard.slint`](https://github.com/signal-slot/slint-wayland-compositor/blob/main/examples/minimal/ui/keyboard.slint)
has its keys, and `main.slint` next to it shows it, also for a quarter of a second after the text
field is gone, as there is none for a moment on the way from one to the next. It stays away while an
input method client is connected, which is expected to bring a keyboard of its own:
`--input-method <command>` starts one.

It is a small example. The windows it decorates cannot be resized by their borders, its task bar
covers the bottom of popups and tall dialogs, and its on-screen keyboard can cover them too, as well
as text fields and the lower edge of windows. The
keyboard can also appear over SDL programs, which turn text input on. A window without a title bar
of the example, such as one that draws its own decoration, cannot be closed or minimized by the
example.

[`examples/launcher`](https://github.com/signal-slot/slint-wayland-compositor/tree/main/examples/launcher)
is the demo launcher of Slint turned into a compositor: the demos it starts are Wayland clients that
show up inside it. Its on-screen keyboard can be put away, types into programs without text fields
of their own when its button calls it up, and repeats Backspace and the arrows while they are held.
To clients a finger is the left button of a mouse; two keys let it scroll them (Scroll) and open
their context menus (Right click).
The launcher also runs without a windowing system on Slint's linuxkms backend, see its README.

## What works

- xdg-shell windows with subsurfaces and popups, server side and client side decoration
  (xdg-decoration). Programs that use libdecor, as SDL and GLFW programs can, get server side
  decoration from it too and draw no borders of their own (seen with libdecor 0.2.2).
- Pointer and keyboard, the cursor of clients, as an image of theirs or by name (cursor-shape),
  moving and resizing started by clients.
- Typing into the text fields of clients from the user interface (text-input-v3), as an on-screen
  keyboard written in `.slint` does: `WaylandCompositor.text-input-active` and its neighbours tell
  about the text field, `commit-text()`, `set-preedit-text()` and `delete-surrounding-text()` type.
  When the user goes from one text field straight to another, `text-input-active` can be false for a
  few hundredths of a second, so that a keyboard that was put away can come back: one that is shown
  should outlast that.
  Programs that only know the older text-input-v1, like those of Qt 6.4 to 6.6, are served as well.
  GTK 3 and GTK 4 use text-input-v3 by default, and Qt from 6.7 on (6.12.1 was run, 6.4.2 does not
  have it). A client whose `GTK_IM_MODULE` or `QT_IM_MODULE` selects another input method may use
  neither, and programs the compositor starts inherit these variables from it.
- The same from a client that is an input method (input-method-v2) and needs no other protocol for
  it, such as an on-screen keyboard in an ordinary window. The input methods tried from Ubuntu 24.04
  (fcitx5, phosh-osk-stub, Maliit, ibus-wayland) do not work this way, and no well-known input method
  program is known to. The small keyboard keyb does (its commit 431e62e, seen to type and
  delete in a GTK 3 field on Xvfb, with a trial version of the handling of its second connection
  that the crate now has). As an input method learns
  what is typed and can type anything, only clients the application chose may be one: a program
  started with `Compositor::spawn_input_method()`, or a connection handed to
  `Compositor::add_input_method()`. The first of them to ask is the input method. Its windows are
  shown and clicked like others, and so are, and treated like them, those of further connections
  that a program started this way opens, or that what it starts opens, while its first one is
  there. They never take the keyboard focus from the text field, and a
  click on them does not close the popup it may be in.
  `WaylandCompositor.input-method-connected` says whether there is one, so that the user interface
  can leave its own keyboard away.
- Maximized, fullscreen and minimized, as state the user interface reacts to.
- xdg-activation: the client that has the keyboard can hand the focus to another window, such as
  the first one of a program it starts. Others cannot take it that way. A new window still gets the
  focus, unless `focus-on-create` of its `ShellSurfaceItem` is false.
- Clipboard, primary selection and drag and drop between clients. What is dragged follows the
  pointer: put a `DragIcon` on top of everything in the window. There it also covers a cursor that
  is an image of the client's.
  During a drag that other programs can take, the pointer shows whether a drop would be accepted,
  and Escape gives a drag up. A drag also begins when the program asks for it with a key pressed since
  the button went down, as GTK 3 does after Ctrl.
- idle-inhibit: the user interface knows whether a visible client wants the screen to stay on
  (`WaylandCompositor.idle-inhibited`). Blanking or suspending is up to the application.
- Client buffers in shared memory, and, where Slint renders with OpenGL ES on EGL, on the GPU
  without a copy (but see viewports, transforms and video): linux-dmabuf, and with the `bind-wayland-display` feature the protocol of drivers
  that have their own (Vivante). How much memory either kind may take is limited
  (`Compositor::set_shm_memory_limit()` and `set_gpu_memory_limit()`). Buffers on the GPU were seen
  to work on boards of the table below; the protocol tests have no GPU.
- Viewports: a client can have its buffer scaled, and show only a part of it
  (`wp_viewport.set_source`). A part that begins or ends within a pixel of the buffer is rounded to
  whole ones.
- Buffer transforms: what a client has drawn rotated or flipped, and says so with
  `wl_surface.set_buffer_transform`, is shown upright.
- For buffers on the GPU, such a part or transform takes a copy on the GPU: up to two textures for each
  such surface, no larger than it is shown on the output (nor than the part of the buffer that is shown).
  Video in NV12 on the GPU always takes such a copy. The textures count towards
  `set_gpu_memory_limit()` with the size of that part, however small they are. A user interface that
  enlarges such a surface, as with `transform-scale`, gets no more detail than the copy has: the
  compositor is not told at which size a surface is shown. Buffers that are shown without a copy, and
  those in shared memory, are not affected. On the
  Raspberry Pi 5 (V3D 7.1) cropped and turned dmabufs were right with the launcher on Skia and on
  FemtoVG, at 60 fps for a 1920x1080 picture, the copy taking about 2.2 ms of GPU time per frame
  (2026-12-25, commit ba9950e, Slint 1.19.0, when the copy still had the size of the part). They were right on the reTerminal (V3D 4.2) and, with
  the protocol of its driver, on the STM32MP257F-DK, too, with both renderers
  ([figures](https://github.com/signal-slot/slint-wayland-compositor/blob/main/docs/gpu-buffer-geometry.md#on-the-other-boards)),
  and so were popups, subsurfaces, cursors and drag icons beside them. Translucent buffers on the GPU
  are too dark there, with the copy as without it.
  The copy costs that board frames: for a 1280x720 picture shown cropped or turned in 902x668 on a
  1280x720 output in full screen mode, use Skia and expect 46 to 49 frames per second, not 60 (2026-12-30, commit a2a6a0b,
  Slint 1.19.0, ten entries in the launcher's list). If OpenGL cannot draw the copy, the buffer is
  shown whole and the way it is, and that is reported once.
- Video in NV12 (two planes of YUV), where buffers on the GPU are offered and the GPU can take each
  plane as a texture: in linear dmabufs, which are drawn into a copy in RGB on the GPU (nothing is
  shown if that fails), and, while those are offered, in shared memory, which the CPU converts. A
  driver that does not name its device is offered this format alone in linux-dmabuf. Colours are taken
  for limited range, BT.709 for buffers from 1280 pixels wide or more than 576 high and BT.601
  otherwise, whatever the video says. See [Video](#video) for what was played.
- single-pixel-buffer: the areas of one color that clients make of one pixel and a viewport.
- An output that follows the size and scale of the Slint window. Clients can draw for scales that
  are not whole numbers (fractional-scale and viewporter), and learn the output's logical position
  and size (xdg-output). Tried under Xvfb at scales 1, 1.5 and 2, Qt 5 and 6, SDL 3 and GTK 4 got
  the right screen size (commit df479d4), and GTK 3 at 1.5 also after the compositor's window was resized (commit 0f21521);
  after a change of the scale down to 1, GTK 3 can take half the size (commit 145ff82).
- Clients draw at the pace Slint renders at: they get their frame callbacks after a frame was
  rendered, or after a moment if there is none, and about once per second while minimized. With
  renderers of Slint that do not tell when they have rendered, a timer of about 60 Hz does it.
  The protocol tests render nothing, so they cover what happens without a frame;
  `tests/rendered_frames.rs` covers what follows one, without a screen. On the STM32MP257F-DK and
  the reTerminal of the table below, clients got one round of callbacks per rendered frame, also
  below 60 Hz. On the Raspberry Pi 5 they got one per page flip at 60 and 50 Hz, and one per second
  while minimized (2026-12-31, commit 145ff82, Slint 1.19.0, launcher on Skia and on FemtoVG,
  1920x1080, windows mode); 30 Hz was not tried, for want of a monitor that offers it.
- fifo-v1: a client can queue frames that are shown one after the other, each for one that is
  rendered, or at the pace of the frame callbacks where there is none. SDL 3 only starts as a Wayland
  client by itself where this is offered, and otherwise prefers X11. SDL 2 programs that load GLEW,
  like SuperTux 0.6.3, ask SDL for X11 whatever the session: start them with `SDL_VIDEODRIVER=wayland`.
- presentation-time: clients learn which of their commits were shown and which were not. The time
  is when Slint had rendered the frame, see below. The protocol tests cover which commits are
  discarded; what is reported as shown was seen on the STM32MP257F-DK, where every commit got one
  answer, and on the Raspberry Pi 5, where every commit was answered but for the last one of a
  client that was killed as it sent it, and new dmabufs were on the screen only after they were said
  to be presented (2026-12-31, commit 145ff82, Slint 1.19.0, launcher on Skia and on FemtoVG,
  1920x1080, windows mode).
- What a client can pile up on its surfaces is limited: how deep and how large trees of subsurfaces
  are, the commits that wait for the parent of a subsurface or for their turn (fifo-v1), the
  rectangles of regions and the copies of them that are kept, frame callbacks, presentation
  feedback, pools of shared memory, toplevels and popups, and offers of the clipboard, the primary
  selection and drags. The
  limits are far above what toolkits need. A client that goes beyond one is disconnected, the
  others are served as before.
- Some of what clients should not do is checked: a number of invalid values end the client or are
  ignored, a popup gets the keyboard only if its client is in use, only the client that got the
  press can start a move or resize, and no more than 256 MIME types (16 KiB of names) of a
  selection or a drag are passed on.
- When no client can be accepted, for example because the process is out of file descriptors, that
  is reported once and tried again every 100 ms.

Tested with Slint 1.19 (see [Slint versions](#slint-versions)) on a desktop, and without a
windowing system on:

| Board | GPU | Result |
|---|---|---|
| Raspberry Pi 5 | V3D 7.1, Mesa | 60 fps at 1280x720 and 1920x1080 for the launcher alone and with a Slint demo as client, with FemtoVG and with Skia |
| STM32MP257F-DK | Vivante | Launcher on Skia, 1280x720: 60 fps alone; with a Slint demo drawing with Skia and redrawing every frame, about 40 to 45 in a window and 40 to 59 in full screen mode; 34 and 30 with energy-monitor on FemtoVG. 1920x1080 with energy-monitor on Skia: 30 in a window, 23 in full screen mode |
| reTerminal (Raspberry Pi CM4) | V3D 4.2, Mesa | 1280x720 (rotated panel), launcher on Skia: 59 fps with one Slint demo, at scale factors 1 and 1.5; with three demos redrawing, 59 to 60 at 1 and 39 at 1.5. Launcher on FemtoVG: 59 in full screen mode; one window 59 at 1 and 44 to 45 at 1.5. Touch was tried with uinput only, not with a finger; can be set up to boot into the launcher |

All with Slint 1.19.0. Raspberry Pi 5: 2026-12-25, commit 79af26a, nine entries in the launcher's
list (three demos and six placeholders), the demo in full screen mode. STM32MP257F-DK: 2026-12-25,
commit 18f8187, ten entries in the list (three demos and seven placeholder scripts), but for the rates
with a demo drawing with Skia at 1280x720: 2026-12-30, commit e3b53dd, the same list. reTerminal:
2026-12-25, commit 27bd90d, ten demos in the list, the demos built with Skia, with an HDMI display
connected, but for one window on FemtoVG at 1.5: 2026-12-29, commit cda0ebf.

### Video

On the STM32MP257F-DK, H.264 is played by GStreamer with the board's hardware decoder, as a client of
the launcher (run it with the launcher's `WAYLAND_DISPLAY`):

```sh
gst-launch-1.0 filesrc location=clip.mp4 ! qtdemux ! h264parse ! v4l2slh264dec ! waylandsink
```

The frames go to the compositor as linear NV12 dmabufs, without a copy on the CPU. For the best rate,
run the launcher on Skia at 1280x720
(`SLINT_BACKEND=linuxkms-skia-opengl SLINT_DRM_MODE=1280x720`), in full screen mode (started with
`--fill`). Page flips per second for clips of 30 fps (2026-12-30, commit 20782ec, Slint 1.19.0,
GStreamer 1.22.12 of ST's image, ten entries in the launcher's list), a 720p clip / a 1080p clip:

| Launcher | 1280x720, windows | 1280x720, full screen | 1920x1080, windows | 1920x1080, full screen |
|---|---|---|---|---|
| Skia | 29.6 / 24.5 | 29.9 / 30.0 | 20.3 / 14.8 | 20.2 / 20.1 |
| FemtoVG | 15.5 / 15.7 | 24.5 / 23.6 | 13.9 / 8.1 | 12.3 / 11.9 |

Every flip showed a new picture of the video. In full screen mode the launcher's list stays beside the
video, which is about 900x506 on a 1280x720 output. The player took 2 to 3 % and the launcher 7 to
22 % of one of the two cores. Weston, at 1920x1080, showed 30 for both clips (commit 7867e7a).
Colours were right by pixel value with both renderers (at most 2 of 255 off, commit bc59e82), and so
were the pictures after seeking, full screen and minimizing (bc59e82) and resizing (20782ec).

When a dmabuf is refused for what it is, the compositor prints why, once for each kind of fault (a
limit is told to the UI instead, and what smithay refuses itself prints nothing). Where only
linux-dmabuf, or only NV12 in it, is not offered, it prints why, and again when the reason changes.
Where buffers on the GPU cannot be used at all, `Compositor::gpu_buffers_unavailable_reason()` says
why.

GStreamer before 1.24.1, like that of the board, uses its decoder's dmabufs only if NV12 is listed
for shared memory as well, which it is while NV12 dmabufs are offered. A program that connects before
Slint has set up its rendering is not told, so start players once the compositor shows its window.

On the Raspberry Pi 5, linear NV12 dmabufs of the test client
[`nv12-window`](https://github.com/signal-slot/slint-wayland-compositor/blob/main/examples/minimal/examples/nv12-window.rs)
(`nv12-window --size 1920x1080 --animate 3`) ran at 60 frames per second with the launcher on Skia
and on FemtoVG, with its color patches within 1 of 255 (commit 7bced24, Mesa 26.2.2, Slint 1.19.0,
1920x1080, ten entries in the launcher's list). No video player was tried there, and the board's own
HEVC decoder gives a format that is not taken (see below).

## What does not

- **Any client that can connect can end a default build, and all its clients with it**, by sending
  certain malformed messages: wayland-backend 0.3.17, which parses them before any code of this crate
  runs, panics (on 32-bit targets a wrong length does it as well), and no release of it has a fix
  (2027-01-02).
  Where clients are not trusted, turn on the feature `bind-wayland-display`
  (`slint-wayland-compositor = { version = "0.1", features = ["bind-wayland-display"] }`), with which
  libwayland-server reads the messages: the machine that runs the compositor then needs
  `libwayland-server.so.0` (Debian's `libwayland-server0`), or `Compositor::new()` returns an error.
- Translucent parts of buffers on the GPU come out too dark, with the FemtoVG and with the Skia
  renderer: both take borrowed textures for not premultiplied. Buffers in shared memory are right. On
  the Raspberry Pi 5 colours were up to 64 of 255 too dark with both (2026-12-24, commit 3cbe5ee,
  Slint 1.19.0).
- The opaque region of a surface (`wl_surface.set_opaque_region`) is not looked at for buffers on
  the GPU. Of a buffer in shared memory, the alpha is ignored only where the region covers all of
  the surface, not where it covers a part.
- Touch arrives as a pointer: Slint has no public way to send or receive more than one finger,
  though it recognises two-finger gestures inside, so there is no `wl_touch`. Clients see
  one finger at a time, as the left button of a mouse, with which most programs neither scroll nor
  open a context menu (the launcher has keys for both). A second finger does not make a click for the client while the first is
  down, but it can cost one: a press during which a second finger stays down for more than half a
  second ends without a click, and so does a tap when the second finger is on something that is not
  the window of a client. If the first finger is still down when the second lifts after that half
  second, it counts as a new press. This was checked with simulated touches, on the reTerminal with a
  uinput device in place of its touch screen, and never with fingers.
- Input methods that compose text from the keys of a keyboard, such as fcitx5 and IBus, do not work
  over input-method-v2: their popups (`zwp_input_popup_surface_v2`), like lists of candidates, are
  not shown, a keyboard grab gets no keys (they go on to the focused client), and there is no
  virtual-keyboard protocol, without which fcitx5 does not ask to be the input method. fcitx5 does
  work through its GTK and Qt modules, which talk to it over D-Bus: run it as an ordinary client in
  a D-Bus session and set `GTK_IM_MODULE=fcitx` or `QT_IM_MODULE=fcitx` for the other clients. Their
  text fields then do not use text input, so a keyboard of the user interface does not appear.
- On-screen keyboards that need layer-shell do not start. wvkbd and squeekboard need it, and
  virtual-keyboard as well, which is not offered either.
- While a popup of a client grabs the pointer, a menu of another client that asks for a grab as well
  is closed right away. This concerns on-screen keyboards that open menus while typing into a popup.
- A menu of a client stays open, and keeps the keyboard, when the user interface is clicked outside
  of the windows of clients, like on an empty desktop, or on a title bar or a task bar where that
  click activates no other window; a click on a window of another client closes it, unless that
  client is an input method. Until there is a call for this, a user interface can do it on such a
  press with
  `WaylandCompositor.pointer-left()`, `pointer-button(272, false)`, `pointer-left()` once more,
  `pointer-button(272, true)` and `pointer-button(272, false)`: a click of the left button (272) on
  nothing, after the end of a press that may count as going on for a finger that was lifted. Both
  examples do this for a press beside the windows.
- The clipboard and the primary selection are gone when the client they were copied in exits.
- There is no data-control protocol, so clipboard managers and `wl-paste --watch` do not work.
  `wl-copy` and `wl-paste` (wl-clipboard 2.2.1) do, by opening a window of their own for a moment to
  get the keyboard focus, which the user interface is told about like any other.
- Not every client deletes what an input method asks it to (`delete_surrounding_text`): Slint 1.19
  programs ignore it, as winit 0.30 does not pass it on, Chrome 159 did not delete as asked, and
  Firefox 162 deleted too little after the cursor had been moved with keys in text with accented
  letters.
- A compositor that runs as a client has a clipboard of its own: Weston 13 and cage 0.1.5 make no
  `wl_data_device` on the compositor they run in, so what is copied outside cannot be pasted inside
  them, nor the other way round.
- Drag and drop between programs needs version 3 of `wl_data_device_manager` on both ends. A drag
  passes over the windows of a program with an older version and reaches nothing there, not even a
  window behind them, so nothing can be dropped there; what such a program drags cannot be dropped
  in another one. Of the programs tried on Ubuntu 24.04, kitty 0.32 and one using GLFW 3.3 bind
  version 1, and their clipboard works. Dragging to an EFL 1.27 test program did not work either;
  its clipboard does.
- A drag that begins in a menu holding a grab closes that menu; a program that expects it to stay
  open may open it again after the drop, as lxqt-panel 1.4 does for a search result, and a click
  elsewhere closes it.
- The user interface is not told the minimum or maximum size of a window. A request of its to
  maximize a window that allows one size only is ignored. It can still maximize one whose maximum
  size is smaller than the room there is, and the client may keep to that size. SDL 2 (seen with
  2.30) tells no size limits for a window that cannot be resized while the compositor offers
  xdg-decoration, until, for instance, it has been full screen: a maximize button then maximizes
  such a game, which may draw in a part of the window only. See
  [docs/api-review.md](https://github.com/signal-slot/slint-wayland-compositor/blob/main/docs/api-review.md).
- Popups, like menus, are kept within the window of the user interface when they open or their client
  places them again, if the client allows it and the user interface tells where the windows are, as
  `ShellSurfaceItem` does. They do not follow a window that moves, and they are not kept within what
  the user interface leaves free, so a task bar can cover the end of a menu.
- Scrolling with a touchpad moves clients a quarter as far as it should, because Slint does not say
  whether a wheel scrolled.
- With Slint's winit backend on X11, one notch of a wheel made with XTEST, as `xdotool` does, can
  scroll twice: winit reports it twice.
- Which window a dialog belongs to (`xdg_toplevel.set_parent`) is not told to the user interface, so
  the dialog is neither placed over that window nor kept above it.
  The examples place it like any new window, and one that was opened before its main window ends up
  behind it (seen with VLC). See [docs/api-review.md](https://github.com/signal-slot/slint-wayland-compositor/blob/main/docs/api-review.md).
- There is no window menu: `xdg_toplevel.show_window_menu` does nothing, and clients are told that
  there is none (`wm_capabilities`).
- There is no pointer-constraints or relative-pointer: the pointer cannot be locked, and browsers
  tell the page that it is. Mouse look in games does not work: Slint can neither lock the pointer
  nor tell how far the mouse moved.
- There is no tearing-control: Vulkan programs get the present modes FIFO and MAILBOX, not IMMEDIATE.
- Shared memory has to be in memory, as with `memfd_create()` or a tmpfs, or in a file on a
  filesystem that is mounted where the compositor runs and is not FUSE: a FUSE filesystem could stop
  the compositor for good, so a client that makes a pool of a file on one is disconnected. A file of
  another mount namespace, as of a container or a sandbox, is accepted if its filesystem is mounted
  where the compositor runs too. It is still refused on btrfs, on an overlay that is not mounted
  there, and on Linux before 5.10. Where `/proc/self/mountinfo` cannot be read, every file that is
  not in memory is refused. So is a client whose pool is in huge pages (`memfd_create()` with
  `MFD_HUGETLB`, or a file on hugetlbfs), or that makes or resizes one to more memory than the kernel
  would grant the compositor at that moment (`RLIMIT_DATA` counts, too): if the client then made the
  file smaller, smithay could not put other memory in its place, which would end the compositor.
- A cursor that a client draws itself is part of its `ShellSurfaceItem`, so what the user interface
  puts above that window covers it.
- With Slint's linuxkms backend, every cursor a client asks for by name, like that of a text field,
  is drawn as the same arrow (seen on the STM32MP257F-DK).
- Media keys do not reach clients, as Slint has no name for them, and neither do F13 to F24: the
  keymap clients get has no key for them, with any of the layouts tried.
- With Slint's winit backend, a keypad 5 that is held while Num Lock is switched off is not released
  for the client, which may go on repeating it: winit and Slint have no name for what the key is
  then, and the release is lost.
- Keys are found by the text Slint reports for them, not by key code, which Slint does not report.
  The keymap clients get is xkbcommon's default, a US layout unless `XKB_DEFAULT_LAYOUT` and its
  neighbours, like `XKB_DEFAULT_VARIANT`, are set for the compositor: set it to the layout of your
  keyboard. With the US layout every accented letter and every letter of scripts like Cyrillic is
  dropped, and so are the Ctrl and Alt shortcuts typed on a Cyrillic layout. In detail:
  - For a layout without Latin letters, add one that has them as the second, as in
    `XKB_DEFAULT_LAYOUT=ru,us`: Latin letters then arrive too, and programs understand shortcuts like
    Ctrl+С as Ctrl+C. All layouts are searched, the first before the others, and the crate picks the
    one for each key, so options that switch layouts, like `grp:alt_shift_toggle`, have no lasting
    effect.
  - A character that no key has is sent as a dead key and another key, for the client to compose,
    where the first layout has such a dead key and the compositor's locale composes the two (not with
    Ctrl, Alt or Super held): the ê of a French keyboard, or `^` with a German layout, as its dead
    key twice. That takes the compose tables of libX11 (`/usr/share/X11/locale`, on Debian in
    `libx11-data`) and the same locale for compositor and clients. A program that does not compose
    types the letter without its accent, holding the key does not repeat it, and what takes two dead
    keys, like ǟ, is dropped, as is any other character without a key.
  - Characters that need more than Shift and AltGr, as on the fifth and higher levels of Neo,
    `de(e1)` or `ca(multix)`, are dropped unless a dead key composes them.
  - Space is passed on with the Shift and AltGr that are held: where the clients' layout has another
    character there, like a no-break space, they get that. Only where a layout has Space on nothing
    but Shift, as Khmer does, is Shift added.
  - If a character is on two keys, a shortcut with it may arrive as the other key.
  - With Slint's winit backend a dead key followed by space types a space. That backend does not
    report Caps Lock either, so it does not reach clients: a capital typed with it arrives with
    Shift. One that only Caps Lock makes, like É on a French layout, is composed with a dead key as
    above, and lost where no dead key of the first layout composes it. Num Lock never reaches them.
  - Keys of the keypad arrive as the main keys: a digit as that of the top row, Enter as Return.
    Right Alt arrives as Left Alt where the host's layout has it as an Alt, as Slint has no name of
    its own for it.
- A tab dragged out of Chrome gets a window of its own only when the button is released: no window
  follows the pointer before that, as the compositor offers no `xdg_toplevel_drag_v1`.
- Where windows overlap, what is dragged goes to the one the UI says is on top: the `stacking`
  property of `ShellSurfaceItem`, `Compositor::set_item_stacking()` or
  `Compositor::set_stacking_order()`. A UI that says nothing leaves it to a guess: the window that
  was activated last.
- What presentation-time tells is not when a frame reached the display, as Slint does not say:
  the time is taken before the frame is handed to the display, without refresh rate, counter and
  the flags that would promise more. On the STM32MP257F-DK it was a median of 12 to 27 ms before
  the picture could be on the screen. On the Raspberry Pi 5 new dmabufs reached the screen 13 to
  20 ms after that time (2026-12-31, commit 145ff82, Slint 1.19.0, launcher on Skia and on FemtoVG,
  1920x1080, windows mode). With renderers of Slint that do not tell when they have
  rendered (its software renderer, Skia's software surface), no commit is ever said to have been
  shown, and clients that pace themselves by this, like `weston-presentation-shm -p`, get only
  about two answers per second. A queued fifo-v1 commit can be skipped now and then there.
- Video: of YUV only 8-bit NV12 is taken, as a linear dmabuf or in shared memory (see [Video](#video)).
  Other formats, like 10-bit P010, are not, nor is NV12 in a tiled or column layout or interlaced
  NV12; buffers of clients otherwise have to be RGB (ARGB8888, XRGB8888, ABGR8888 and XBGR8888). The
  HEVC decoder of the Raspberry Pi 5 hands over only NV12 and 10-bit P030 in columns (SAND128), so
  its frames are not taken: players have to convert them themselves, on the GPU or on the CPU.
- Clients cannot say which matrix and range a video has (`wp_color_representation_manager_v1` is not
  offered). The matrix goes by the size of the buffer and limited range is assumed, so full range
  video, as of many MJPEG cameras, and high definition video scaled down to standard definition show
  wrong colours.
- mpv's `--vo=dmabuf-wayland` needs version 4 of linux-dmabuf, which a driver that does not name its
  device, like that of the STM32MP257F-DK, is not offered (it gets version 3). This was read in mpv's
  source, not run.
- GStreamer's `waylandsink` fails for video in software with an odd height once NV12 is listed for
  shared memory: it cannot make its own buffer. `videoconvert ! video/x-raw,format=BGRx ! waylandsink`
  works around it. This was seen with GStreamer 1.24.2 on a desktop, with NV12 listed for the test.
- Where clients have to use shared memory, as with Slint rendering with GLX on X11, start mpv with
  `mpv --vo=wlshm FILE` and VLC 3.0 with `vlc --no-qt-video-autoresize --vout=wl_shm FILE`; `cvlc`
  shows no window. Their usual video outputs can fail there for reasons outside this crate (libva before
  2.21 crashes, `mpv --vo=gpu` refuses a software renderer), and VLC 3.0.20 can crash at random, which
  the command above avoided in 12 of 12 runs but cannot rule out.
- Firefox (seen with 162) that starts maximized, as after it was closed that way, is 52 pixels wider
  and higher than it was once it is unmaximized. This is not particular to this compositor: it does
  the same under Weston.
- No layer-shell, no XWayland, one output.
  X11 programs can be used today through an X server that is a Wayland client:
  xwayland-satellite (tried with 0.8.3) shows each X11 window as a window of its own, with menus,
  dialogs and the clipboard, and `Xwayland -decorate` or `Xwayland -fullscreen` shows a whole X
  screen in one window, which needs a window manager of its own and does not share the clipboard.
  Start X11 programs with the `DISPLAY` of that server, and GTK programs with `GDK_BACKEND=x11`
  as well.
- Client buffers go through the GPU. Showing them on hardware planes needs support in Slint's
  linuxkms backend that does not exist yet.

## Tests

The scripts below are only in the repository, not in the published package.

```sh
cargo test --test protocol
cargo test --lib
scripts/check-package.sh
scripts/smoke-test.sh
```

The first runs the compositor against a real Wayland client, without a screen, GPU or Wayland
session, the second the unit tests of the library.
[`scripts/check-package.sh`](https://github.com/signal-slot/slint-wayland-compositor/blob/main/scripts/check-package.sh)
packages the library and builds and starts a crate outside of the workspace that uses it, and
[`scripts/smoke-test.sh`](https://github.com/signal-slot/slint-wayland-compositor/blob/main/scripts/smoke-test.sh)
checks that `examples/minimal` shows the window of a client. Both use an Xvfb of their own; each
names what it needs at its top.

## License

MIT, see [LICENSE](LICENSE). Slint is not under this license: you choose between GPL-3.0-only,
[Slint's royalty-free license](https://github.com/slint-ui/slint/blob/v1.19.0/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md),
which requires attribution and does not permit use in embedded systems, and a
[commercial license](https://slint.dev/pricing). Slint's royalty-free and commercial licences also
say that they do not permit distributing an application that exposes Slint's APIs, which may matter
to a compositor whose users can extend it with `.slint` code.

`examples/launcher` is derived from `demos/launcher` of Slint (MIT) and contains the Inter font
(OFL-1.1) and two background images that are brand material of Slint (CC-BY-ND-4.0, unmodified);
see its README. These files are not in the published package of the library.
