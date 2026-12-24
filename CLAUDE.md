# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

A Rust crate for writing Wayland compositors in Slint, in the spirit of Qt Quick Wayland Compositor. A Wayland server (smithay 0.7) lives in the Slint event loop and hands the windows of its clients to the UI as a model, which `.slint` code shows with `ShellSurfaceItem`.

## Commands

```sh
cargo build --workspace
cargo clippy --workspace --all-targets --all-features -- -D warnings   # clean
cargo fmt --check                                                      # clean; rustfmt.toml sets 120 columns
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p slint-wayland-compositor   # clean; every public item is documented

cargo test --lib                         # unit tests of the library; CI does not run them
cargo test --test protocol               # the compositor against a real Wayland client, no screen needed
cargo test --test protocol -- pointer    # only the tests whose name contains "pointer"

cargo run -p minimal -- weston-terminal        # arguments are shell commands started as clients
cargo run --release -p launcher                # lists the Slint demos it finds next to itself and in PATH
cargo run --release -p launcher -- --fill printerdemo   # full screen mode, start a demo right away

# Features of the library and of examples/launcher
cargo build -p launcher --features bind-wayland-display            # needs the system's libwayland-server
cargo build -p launcher --features backend-linuxkms-noseat,renderer-skia
```

`.github/workflows/ci.yml` runs fmt, clippy, the protocol tests, rustdoc, `scripts/check-package.sh` and `scripts/smoke-test.sh` (see Tests) on Ubuntu 24.04 with these commands.

- `scripts/check-package.sh` packages the library, builds the documentation of the unpacked package, then builds a crate outside of the workspace that imports `@wayland_compositor` and starts it on an Xvfb of its own (the script names the packages it needs). `cargo package` refuses uncommitted changes without `--allow-dirty`. Output goes to `target/check-package`.
- `scripts/test-latest-slint.sh` builds the workspace and runs the protocol tests against the newest published Slint, and puts `Cargo.lock` back afterwards. `.github/workflows/slint-latest.yml` runs it weekly. It needs `curl` and `jq`.

### Tests

`tests/protocol` runs a `Compositor` without UI on Slint's testing backend and talks to it with a real Wayland client on another thread (`tests/protocol/client.rs`). It needs no display, GPU or Wayland session, and uses a runtime directory of its own. It covers windows appearing and changing, frame callbacks without rendering, which presentation feedback is discarded, shared memory content, its damage and its conversion once per turn, single pixel buffers, subsurfaces and popups, pointer, keys, activation and its order, activation tokens, sizing, closing, moves and resizes asked for by clients, maximized/fullscreen/minimized, decoration, the cursor, the output scale, text input, input methods, clipboard, primary selection, drag and drop, its icon and the stacking it goes by, idle inhibition, starting programs, the socket and file descriptors of a compositor that is dropped, running out of file descriptors, hostile requests (`hostile_*.rs`), and the limits on buffers, on the MIME types of selections and drags, on what clients pile up on their surfaces and on what the UI can ask for. The unit tests cover who gets a frame callback (`FrameWait::is_due()`) and the search of the keymap for the key of a character (`src/keymap.rs`).

It has its own runner (`harness = false`) because the testing backend can be set up only once per process and everything has to happen on the thread of the event loop: a new test is a function added to `TESTS` in `tests/protocol/main.rs`. The `Io error` lines it prints are clients noticing that their compositor is gone, not failures.

`scripts/smoke-test.sh` is the one test of the `.slint` side. It builds `examples/minimal` and its client `examples/minimal/examples/solid-window.rs` (one window of 320x240 in `#ff00ff`, in shared memory), starts them on a private Xvfb with a screen of 1280x800 and reads the pixels of that screen.

- It waits, for 30 s at the most, until `#ff00ff` fills exactly 48,76 to 367,315 (every pixel of it, and none anywhere else on the screen) and the compositor has printed its `Clients …` line. It then watches for 2 s for a panic in the output and for the compositor or the client to end, and looks at the pixels once more.
- It needs `Xvfb` with GLX on Mesa's software rasterizer, the libraries winit loads at run time, a font, `python3` and `setsid`; the `apt-get` line of `ci.yml` has the packages. After a failure, `target/smoke-test` keeps a capture of the screen and what Xvfb and the programs printed (only what there is by then).
- `TMPDIR` has to be short: the Wayland socket is below it, and with a path of about 70 characters or more its name is too long for a socket.
- Slint renders through GLX there and the client uses shared memory: it says nothing about buffers on the GPU.
- It depends on `examples/minimal`: the position of the first window (48,48), its 28 px title bar, the window of 1280x800 and the output line starting with `Clients `. The size and color of the client's window are written in both `solid-window.rs` and the script.

It covers that `ShellSurfaceItem` draws the window of a client. Not covered, and to be verified by running an example and looking at it: input through the item, resizing, popups, `examples/launcher`, frame callbacks after rendering, commits that are presented (`weston-presentation-shm` prints what it is told) and buffers on the GPU.

The demos the launcher starts are not part of this repository. `scripts/slint-demos.sh` clones the Slint release the library is built against into `target/slint` (or uses the checkout `SLINT_DIR` names) and builds them into `target/slint-demos/release`; put that directory in `PATH` when starting the launcher. In Slint, `demos/` and `examples/` are workspaces of their own, not members of the root workspace.
`scripts/slint-demos.sh --bevy` adds the three examples that combine Slint and Bevy (`bevy_example`, `bevy_hosts_slint`, `bevy_hosts_slint_gpu`). They draw with wgpu, so they need the compositor to take dmabufs: a real GPU, which means a board, not Xvfb.

```sh
scripts/slint-demos.sh
PATH=$PWD/target/slint-demos/release:$PATH cargo run --release -p launcher
```

### Running an example to verify a change

Where to show the example depends on where the session runs:

- In a worker VM, use the VM's own display and take the screenshot inside the VM. Its GPU is virtual, so this shows how things look, not how real drivers behave.
- On a board or real GPU, capture its output from outside (HDMI capture or camera), as on the board below.
- On the developer's own machine, do not open windows on the desktop. Use a private display and capture that:

  - `Xvfb :97 -screen 0 1280x800x24` with `DISPLAY=:97` and `WAYLAND_DISPLAY` unset. Input can be driven with `xdotool` (without a window manager, run `xdotool windowfocus --sync <window>` before typing), the screen recorded with `ffmpeg -f x11grab`. Slint renders through GLX there, so clients fall back to shared memory: this does not exercise the GPU buffer path.
  - Do not start a second compositor (`kwin_wayland --virtual`, a nested Weston) on that machine either. What needs a real GPU, like buffers on the GPU and clients that draw with wgpu, is verified on a board.

The on-screen keyboard of `examples/minimal` (`ui/keyboard.slint`) was verified under Xvfb with `xdotool` and two throwaway clients that are not in the repository:

- A Slint 1.19 application with a `LineEdit`, started with `SLINT_BACKEND=winit-software` (shared memory) and `WAYLAND_DEBUG=1`, which shows `zwp_text_input_v3.enable()` and the `commit_string` events. The keyboard appears when the line edit is clicked, types into it, and goes away when `weston-terminal`, which has no text input, gets the focus. Clicking a `Button` in the same client is not enough: it leaves the focus with the line edit.
- A raw Wayland client made of `tests/protocol/client.rs` for a field with the purpose `number`, as winit cannot ask for that: the keyboard shows digits, above a fullscreen window.

`pkill -f <pattern>` in a command line that itself contains the pattern kills the shell running it. Use `pkill -x`.

## Architecture

### How the `.slint` side reaches users

`ui/wayland-compositor.slint` is compiled by `build.rs` as a library (`as_library("wayland_compositor")`, `rust_module("ui")`), and `Cargo.toml` has `links = "wayland_compositor"`. slint-build passes the location of the file on through the metadata of the `links` key, so a crate that depends on this one can `import { … } from "@wayland_compositor"` with a plain `slint_build::compile()` in its `build.rs`. The generated Rust types are included as `slint_wayland_compositor::ui`.

This relies on the `experimental-module-builds` feature of slint-build, in the library and in the build script of whoever imports it. Consequences:

- The library name must be a Rust identifier, hence the underscore in `@wayland_compositor`.
- `Compositor::bind()` is generic over the component and requires `ui::WaylandCompositor: slint::Global<Component>`. Slint 1.19 generates that impl in the user's crate if the component uses the global (itself, in a child or through `ShellSurfaceItem` or `DragIcon`) or exports it (`export { WaylandCompositor }`); only importing it is not enough. Exporting it is still good advice, as Rust code of the user can then name the global. The documentation of `bind()` says the same: keep the two in agreement.
- A `.slint` file can have only one `import` from `@wayland_compositor`: with two, the Rust code Slint 1.19 generates does not compile. Several files can have one each.

### Rust side

`Compositor` is a handle to `Inner`, which owns the smithay `Display` and `State` (`src/state.rs`) behind a `RefCell`.

- **Event loop**: two futures spawned with `slint::spawn_local` wait with `async-io` for the display's poll fd and the listening socket. Everything runs on the thread of the Slint event loop. Slint keeps a task until it ends or nothing can wake it anymore, and `abort()` only takes effect when something wakes it, so a task must not own what has to go away with the compositor. The listening socket (there are 33 names) and the file descriptors the tasks wait for belong to `Inner`; the tasks have a weak reference to it and borrow it only while they are polled (`readable()` in `src/lib.rs`, which takes being woken for being ready: asking `Async::poll_readable()` again after a wake-up can miss the event). Dropping `Inner` therefore closes everything at once, whether the event loop runs or not, and takes the waiting tasks with it.
- **A failed `accept()`** that is not about the one connection (`is_of_one_connection()`), like being out of file descriptors (which a client can cause), leaves the socket readable, so the task must not wait for that: it waits for `ACCEPT_PAUSE` (100 ms) with `Inner::accept_pause`, a `slint::Timer`, and holds nothing but its weak reference meanwhile. The error is reported once, and again only after all waiting clients have been accepted in between. An `async_io::Timer` would wake the task from the thread of async-io, also after the compositor is gone.
- **Frame callbacks** follow what Slint renders. `State::send_frames()` runs after rendering (`AfterRendering` of the notifier `bind()` takes, which is just before Slint presents the frame) and from a 16 ms `slint::Timer`; `FrameWait::is_due()` in `src/frames.rs` is the one place that decides who gets a callback:
  - After rendering: the toplevels that were announced and not minimized when the frame began (`State::begin_frame()`), with their popups, the cursor and the icon of a drag. A toplevel announced while Slint renders gets its item, and its callback, with the frame after.
  - From the timer: whoever has waited for 100 ms without a frame, as nothing makes Slint render when a client asks for a callback without changing anything. Minimized toplevels only get them this way, after a second.
  - Slint is known to tell about its frames once it did (`State::follows_rendering`), until `RenderingTeardown`. Without that (no `bind()`, or a renderer that never calls the notifier: Slint's software renderer refuses it, Skia's software surface takes it and stays silent) every tick of the timer serves everybody but minimized toplevels.
  - `send_frames()` also sends the configures the UI did not answer, and ends the wait for a client to draw in the last size of a resize (500 ms, whatever the frame rate), for all toplevels each time.
  - The timer runs only while there is something to do or to wait for (`State::frames_waiting()`): it stops itself, and `Inner::with()` starts it again. What `send_frames()` is to do from the timer has to be known to `frames_waiting()`, or it may never happen.
- **Presentation feedback** (presentation-time, `src/presentation.rs`) is told by `send_frames()` as well: a commit is presented after the frame that showed it was rendered, and discarded when the next commit of its surface replaces it, with its surface, or after a second without such a frame. The protocol tests cover what is discarded; nothing is rendered in them, so what is presented is to be seen by running an example.
  - `State::note_shown_commits()` decides what the frame shows, at the end of `BeforeRendering` but before `refresh()`: views of toplevels that were in the frame, as far as the UI knew them before it (`told_views`, a count, as rows of the model have no identity but their place), the cursor and the icon of a drag, and nothing that waits in `pending_imports`. Like for frame callbacks, a toplevel, cursor or icon counts as shown if the UI was told about it: whether the UI really shows it, or something covers it, is not known.
  - A commit that changes nothing makes Slint render nothing. If nothing else does, its feedback is discarded.
  - smithay keeps the feedback of a commit when the next one does not ask for any, and would tell that the first was shown when the second was. `CommitFeedback` is a cached state of our own that knows whether there was a commit; a pre-commit hook on every surface (`track_surface()`) moves the feedback there. It has to be a cached state because the commits of synchronized subsurfaces are applied later, and because `CompositorHandler::commit()` is also called for subsurfaces that committed nothing.
  - What is cached but not applied when its surface is destroyed is neither visible from outside nor dropped by smithay. `Presentation::unapplied` has weak references to the feedback in there, so that `forget()` can discard it.
  - The time is `CLOCK_MONOTONIC` when `AfterRendering` comes, before the buffers are swapped. Refresh and counter are zero and no flag is set, because Slint does not tell. For real values it would have to notify when a frame has reached the display, saying which frame that was (one that was rendered can still be on its way when the next is), with the time of the vertical blank and its clock, the counter of the display, the refresh interval (or that it varies), and whether time and completion come from the hardware. The linuxkms backend gets time and counter with the page flip event of DRM; winit on Wayland would have to ask the host compositor with this same protocol.
- **Globals** offered to clients: `wl_compositor`, `wl_subcompositor`, `wl_shm`, `wl_seat` (pointer and keyboard), `wl_output`, `wl_data_device_manager`, `xdg_wm_base`, `zxdg_decoration_manager_v1`, `xdg_activation_v1`, `wp_viewporter`, `wp_fractional_scale_manager_v1`, `wp_cursor_shape_manager_v1`, `wp_single_pixel_buffer_manager_v1`, `wp_presentation`, `zwp_primary_selection_device_manager_v1`, `zwp_idle_inhibit_manager_v1`, `zwp_text_input_manager_v3` and, for input methods only, `zwp_input_method_manager_v2`. While Slint renders with OpenGL ES on EGL, `zwp_linux_dmabuf_v1` and, with `bind-wayland-display`, the driver's `wl_drm` or the like.
- **`Inner::with()`** is the only way into the state. It runs a closure, then `State::refresh()`, flushes the clients, releases the borrow and only then delivers events to the UI and requests a redraw. Handlers in `State` never call into the UI; they queue `Event`s and mark toplevels dirty.
- **`Inner::with_deferred()`** is used from the rendering notifier's setup and teardown. Updating models from there makes Slint panic (`RefCell already mutably borrowed` in the winit backend), so the UI is told from a zero-length timer instead.
- **`ToplevelModel`** (`src/lib.rs`) turns events into the model of `WaylandToplevel`. Rows and the nested model of views are updated in place and never replaced, so that the item showing a toplevel survives every update with its state (position, pointer grab, focus).

### Requests that are checked before smithay sees them (`src/requests.rs`)

smithay 0.7.0 panics over some values a client can send, and a panic in a request handler ends the compositor with all its clients. `src/requests.rs` therefore takes the place of `delegate_compositor!` and `delegate_shm!`: it implements `Dispatch` by hand for the interfaces to be checked and forwards to smithay's implementation, and has the lines the macros stand for for the others. `destroyed()` has to be forwarded as well.

- `wl_shm_pool.resize` to zero or less, and `wl_subsurface.place_above`/`place_below` with the surface itself, are protocol errors: post it and do not forward.
- Rectangles of `wl_surface.damage`, `damage_buffer`, `wl_region.add` and `subtract` are ignored when their size is negative, and otherwise cut down to 0..`MAX_EXTENT` (2^24) in both directions. smithay asserts and overflows on them only in debug builds, but in release builds, too, damage of `INT32_MAX` by `INT32_MAX`, which clients send for "everything", came to nothing with a buffer scale and a transform.
- The tests are in `tests/protocol/hostile_requests.rs`, with `hostile` in their names.

### What a client can pile up on its surfaces (`src/limits.rs`)

smithay 0.7.0 keeps everything a client piles up, and walks trees of surfaces recursively. `src/limits.rs` has the limits as constants, `src/requests.rs` and the `Dispatch` for `wp_presentation` in `src/presentation.rs` (which takes the place of `delegate_presentation!`) ask it. A client that goes beyond one is disconnected. The tests are in `tests/protocol/hostile_limits.rs` and repeat the numbers.

| Limit | Constant | Value | Error |
|---|---|---|---|
| Subsurfaces nested below the root | `MAX_SUBSURFACE_DEPTH` | 32 | `wl_subcompositor.bad_parent` |
| Surfaces in a tree, root included | `MAX_TREE_SURFACES` | 1024 | `wl_subcompositor.bad_parent` |
| Commits of a surface that wait for its parent | `MAX_WAITING_COMMITS` | 4096 | `wl_display.no_memory` |
| Rectangles in the regions of those commits | `MAX_WAITING_RECTANGLES` | 262144 | `wl_display.no_memory` |
| Rectangles of a region | `MAX_REGION_RECTANGLES` | 4096 | `wl_display.no_memory` |
| Frame callbacks of a surface | `MAX_FRAME_CALLBACKS` | 4096 | `wl_display.no_memory` |
| Presentation feedback of a surface that is not applied | `MAX_FEEDBACK` | 4096 | `wl_display.no_memory` |
| Pools of shared memory of a client | `MAX_SHM_POOLS` | 512 | `wl_display.no_memory` |

- `check_subsurface()` counts the levels above the new parent and those below the surface that becomes a child, as chains can be built from both ends. It walks both trees, which is fine because they were within the limits before.
- smithay does not show the commits that wait. `Sent` is a cached state with running totals, which goes through the same queue: pending minus current is what waits. Whatever else is to be limited per surface until it is applied can be counted there.
- smithay keeps the memory and the file descriptor of a pool as long as the pool or any buffer made from it, and a buffer the client has destroyed as long as a surface shows it. `ShmPools` (in `ClientState`, so that it goes with the client) therefore has a token per pool that is shared by its buffers, and weak references to the data of destroyed buffers. Those are only looked at when the limit is reached.
- `identify()` tells the id of an object that is being created, for which there is no other way: it initializes the object with a placeholder, which smithay then replaces. It also is what has to be done before an error is posted without forwarding a request that creates an object.
- wayland-server has no type for `wl_display`: `end_client()` looks the object up. libwayland-server (`bind-wayland-display`) does not give it away, then the error is posted on the object of the request, with the same code.
- The limits are per surface, except for the pools. The number of surfaces, of regions and of buffers of a client and the damage of a commit are not limited.
- In the tests, the request that is too much has to be the last one: a client that writes after it was disconnected may only see that writing failed. libwayland-client reports `wl_display.no_memory` as `ENOMEM`.

### Geometry and input

- A toplevel is a list of views (main surface, subsurfaces, popups), bottom most first, positioned relative to the origin of the xdg window geometry. Client side shadows therefore end up outside of the item.
- `ShellSurfaceItem` has one `TouchArea` covering the window geometry plus its popups (`input-*` in `WaylandToplevel`). It forwards positions; hit testing happens in `State::pointer_motion()` with smithay's `Window::surface_under()`.
- Sizes and positions in requests of xdg_shell are checked in `src/xdg_requests.rs`, which takes the place of `delegate_xdg_shell!`: smithay 0.7.0 panics over some of them in debug builds, which ends the compositor, and wraps around in release builds. It implements `Dispatch` by hand for `xdg_surface`, `xdg_toplevel` and `xdg_positioner` and forwards to smithay's implementation, `destroyed()` included, and has the lines the macro stands for for the others. The tests are in `tests/protocol/hostile_xdg.rs`.
  - Protocol errors: a window geometry whose width or height is not positive (`xdg_surface.invalid_size`), a negative minimum or maximum size (`xdg_toplevel.invalid_size`; zero means none), a negative parent size (`xdg_positioner.invalid_input`; the protocol names no error for it). smithay itself refuses a size and an anchor rectangle of a positioner that are not positive, although the protocol allows an anchor rectangle of zero.
  - What a positioner is told is cut down to `MAX_SIZE` in every direction, the anchor rectangle by its edges, so that no sum of it can overflow. An extreme window geometry is left alone: smithay cuts it down to what the surfaces cover, with saturating sums.
- Slint key events carry text, not keycodes. `src/keymap.rs` searches the keymap that clients get for a key producing that text; `State::key()` fakes or lifts Shift around the key press when the character needs a different shift level than the user is holding, which happens when the host layout differs from the client keymap.
- Text fields of clients (text-input-v3) are in `src/text_input.rs`: `TextInputs` follows the keyboard focus, keeps what the client committed about the one text input that is active, and changes its text with `edit()`, which takes bytes and does not care where the text comes from. `State::refresh()` compares what the UI knows with what is the case (`changes()`) and queues `Event::TextInputChanged`, so the handlers mark nothing dirty and the cursor rectangle follows the window geometry and popups. `bind()` turns the event into `WaylandCompositor.text-input-*`.
  - smithay's own delegate (`TextInputManagerState`) is not used, and must not be created next to it: it discards every request while no input-method-v2 client exists, the functions to get around that are private to smithay, and it unwraps enum values clients send, so that a client can panic the compositor.
  - `SeatHandler::focus_changed()` is not called by smithay when the focus goes to nobody. Whatever sets the keyboard focus to `None` has to tell `TextInputs::set_focus()` as well, as `clear_keyboard_focus()` does.
  - The UI counts in characters (`char`), the protocol in bytes. Deleting converts with the surrounding text of the client and does nothing without it. That text is changed along with every edit, because a key can be repeated before the client has told how its text looks now; what the client says replaces it.
  - A `commit_string` replaces the one before it until `done`, so every piece of a long text gets its own `done`. A string with a NUL byte panics in wayland-scanner's code: they are removed where text enters.
- Input methods that are clients (input-method-v2) are in `src/input_method.rs`, on the wire types smithay re-exports, for the same reasons text-input-v3 is. `TextInputs` owns the `InputMethod`: what changes the active text input there calls `InputMethod::update()` right away and not from `refresh()`, as a commit in the same batch of requests must not end up in another text field. What it types goes through `TextInputs::apply_typed()` to the same `edit()` the UI uses, and both can type at any time.
  - Whether there is one is in `WaylandCompositor.input-method-connected` and `Compositor::input_method_connected()`: the instance that is in use, not those told `unavailable`. `State::refresh()` queues `Event::InputMethodConnectedChanged` when it differs from what was told last. `examples/minimal` leaves its keyboard away while it is true.
  - A commit whose serial is not the number of `done` events is dropped as a whole. Every `done` thus voids what the input method is about to commit, so none is sent for a commit of the client that changes nothing of interest (Slint clients move the cursor rectangle with every character). A new `enable` is a new `session`, told with another `activate`.
  - Who may be one is a flag in `ClientState`, set for connections made by `Compositor::spawn_input_method()` (`WAYLAND_SOCKET`) and `add_input_method()`; `can_view()` hides the global from everybody else. The process id is no proof of anything and not looked at.
  - Toplevels of such clients (`ToplevelEntry::input_method`, `input-method` in the model) never get the keyboard focus, are never activated and never the next to be: it would disable the text field they type into. `State::activate()` only ends their being minimized, and popup grabs of theirs leave the keyboard alone. `ShellSurfaceItem` does not take the Slint focus for them: nothing would give it back when they close, and keys would go nowhere. Whatever else moves the keyboard focus has to spare them, too.
  - The text field may be in a popup with a grab, which smithay's `PopupPointerGrab` closes on a click into another client. `PointerGrabOfPopup` (`src/popup_grab.rs`) wraps it and lets the pointer through to windows of input methods; `State::take_pointer_from()` leaves the grab alone when such a window is moved or resized. Two clients can want a popup grab at the same time because of this. smithay disconnects the second for it, so `State::grab()` sends it `popup_done` before smithay gets to see the request.
  - `zwp_input_popup_surface_v2` and the keyboard grab are accepted without effect.
  - `DataInit::post_error()` does nothing in a request handler, and wayland-backend panics when an object the client asked for was not initialized. Initialize it first, then post the error on the object the request was for.
- A client can start a move or resize only for the toplevel that got the press which is going on, in its own surface, a subsurface or a popup (`State::has_press()`); any other request is ignored, or a client in the background could take the pointer from the one in use. `pointer_button()` notes the toplevel (`pressed_toplevel`) when the first button goes down, so that a popup that closes on the press does not matter. After a move or resize no surface has the pointer until it moves; a press before that counts for the toplevel the pointer was taken from. The serial is not checked: the client that got the press knows it anyway, and smithay only compares it with the grab, which need not be that of the press.
- Client initiated moves set `moving` on the toplevel; the item then follows the pointer itself (or emits `dragged`) instead of forwarding motion.
- Client initiated resizes set `resizing` and `resize-edges`. The item sends how far the pointer is from where the button went down (`resize-dragged`), `State::resize_drag()` turns that into configures, within the minimum and maximum size of the client. Those can be any number: the minimum is limited to `MAX_SIZE` first, as `clamp()` panics when it is above the maximum. `resize-edges` outlives `resizing` until the client has drawn in the last size, because the item moves itself by what the size changes when the top or left edge is dragged.
- `maximized`, `fullscreen` and `minimized` say what the client or the UI want; placing the toplevel and answering with `resize()` is up to the UI (see `Frame` in `examples/minimal`). A request of a client is not sent back to it right away: it goes out with the size the UI answers with, or with the next frame if there is no answer. Clients do not restore their size on their own when they are told a size of zero after being maximized, so the UI has to remember it.
- Nothing is kept for a toplevel that is gone: its item position and stacking are forgotten, those told for an id that is none are ignored, and its surface leaves the output (`Output::leave()`), which smithay would otherwise remember until the output changes.
- Globals of `.slint` cannot have their callbacks handled by `.slint` code that imports them. Whatever the UI has to react to is therefore data in the model or a property of the global, not a callback.
- Whether a client inhibits idling is in `WaylandCompositor.idle-inhibited` and `Compositor::idle_inhibited()`. `src/idle.rs` counts the inhibitors of each surface: smithay calls `uninhibit()` when an inhibitor is destroyed, but not when its client disconnects, so `destroyed()` of the surface drops it. `State::refresh()` works out whether such a surface is visible (`State::is_visible()`).
- The cursor clients ask for is in `WaylandCompositor.cursor-*`: a CSS name that `ShellSurfaceItem` maps to a `MouseCursor`, or an image the item draws at the pointer.
- The icon of a drag is in `WaylandCompositor.drag-*` and drawn by `DragIcon`, which applications put above everything: inside of the `ShellSurfaceItem` that keeps the pointer, other windows would cover it. `State` marks it with `drag_changed`, and `refresh()` makes one `Event::DragChanged` of that; the position is an event of its own (`Event::DragMoved`), so that motion does not carry the image. The position is relative to the window of the UI and comes from the item positions, without which there is none. The offset is the sum of what `wl_surface.attach` and `offset` gave since the drag began (`SurfaceAttributes::buffer_delta`, which smithay hands over per commit and does not use itself). Subsurfaces of the icon are not shown, like those of the cursor.
- Another client is told every MIME type of a selection or a drag, and disconnected if they do not fit into its connection. `src/selection.rs` therefore handles the requests of the sources (`wl_data_source`, which is for the clipboard and for drags, and that of the primary selection) before smithay does and drops the types beyond `MAX_TYPES` or `MAX_BYTES` per source; the client is not told. It stands in for `delegate_data_device!` and `delegate_primary_selection!`: do not add them again, and compare it with what they expand to when smithay is updated. The count is kept in `State::selection_sources`, as smithay does not let others look at the types of a primary selection source, and ends with the source (`destroyed()`, also called when the client disconnects).
- `Compositor::bind()` keeps the output's size and scale what they are for the window (checked before every frame and by a timer, as Slint does not tell). Sizes and positions are logical everywhere; clients draw their buffers larger.
- Keys that are down are released when another toplevel is activated and when the item loses the focus (`keys-released`), as Slint delivers the releases elsewhere from then on.
- `src/popups.rs` has what a client must fulfil for its popups, `tests/protocol/hostile_popups.rs` tests it with clients that do not.
  - A popup grab takes the keyboard, and `activate()` does not move the keyboard while there is one. When the grab ends, `State::end_keyboard_grab()` gives the keyboard to the active toplevel, or to nobody if there is none, and releases the keys that are down unless that is the toplevel of the popup. Left to itself, smithay gives it to the toplevel of the popup, so what is typed after a click into another window ends up in the old one. `PointerGrabOfPopup` calls it wherever smithay is about to do that (a press elsewhere, `unset()`), and `refresh()` when no popup of the grab is left, as smithay would notice that with the next key only, and still send that key to the toplevel of the popup. `PopupGrab::has_ended()` does not tell: all grabs of a seat share their popups, and one that was closed counts until its client destroys it. The keyboard is grabbed for a popup only together with the pointer, `refresh()` looks at the grab of the pointer. The tests are in `tests/protocol/menu_focus.rs`.
  - `State::grab()` refuses a grab, with `popup_done`, to a client that has neither the keyboard nor the pointer (`has_input()`) nor the active toplevel. Focus alone is not enough to go by, because on a touch screen the pointer leaves with the finger, before a menu that opens on release asks for its grab, and `activate()` leaves the keyboard with a menu that is still open, although another toplevel is active. Input methods are exempt: they never have the keyboard, and their grabs do not take it. The serial is not checked: smithay does not tell which presses and keys a client got, and a serial that is not the last can be right (submenus name what opened their menu, and more input can be on its way when a client asks).
  - smithay follows the parents of a popup without a limit, forever if they form a circle. `check_new()` runs before `PopupManager` gets to see a popup, and ends the client if more than 32 are nested, if the surface already is the parent of a popup, or if it already is a popup. The last two keep popups that were checked from getting deeper afterwards: `get_popup` is the only request that sets a parent (`reposition` does not), but a surface can be used for it again. A refused popup loses its parent, as smithay has stored it by then and `refresh()` still looks at it before the client is gone.
- Clients hand over the focus with tokens (xdg-activation, `src/activation.rs`). A token is good if its client has the keyboard and names a serial that is not older than the last `wl_keyboard.enter` and not from the future; whichever surface it names does not matter. For anything else the client gets a token that is not kept. Smithay removes no token by itself: they go when used, after ten seconds, and when there are more than `MAX_TOKENS` (oldest first).
  - `request_activation()` only notes the toplevel, the last request wins, and `State::follow_activation()` calls `activate()` from `refresh()`: as soon as the toplevel has content (a started program activates its window before it draws) and no popup grab, drag, move or resize is going on. A request that has waited for ten seconds is dropped. Surfaces that belong to no toplevel at the time of the request are ignored, the token is used up all the same.
  - `focus_changed()` tells which client has the keyboard, because the surface that has it can be a popup that is gone already, whose client cannot be looked up in every backend. That nobody has it is only visible in `KeyboardHandle::last_enter()`.
- Slint has no multi touch events: touch arrives as a pointer, there is no `wl_touch`.
  - When a second finger lands, Slint (1.19, `TouchState` in `input.rs` of i-slint-core) releases the button at the first finger, with the `touch-finger-id` of the second. When one of the two lifts, it presses the button again for the finger that is left, with the id of that one. Passed on as it is, that is a click nobody made.
  - `ShellSurfaceItem` therefore does not pass on a release whose finger is not that of the press (`press-finger`). It notes the toplevel and the finger in the global `HeldPress`, which all items share, as the next press can come in the item of another toplevel. That press decides: with the same finger, the press of the client goes on, without a release and a second press (in another toplevel only during a drag); with another finger, the first was lifted and its release is passed on before the new press. A mouse has the id zero and is never held back. A move or resize is not held either, it ends.
  - The next press may never reach an item: the touches were cancelled, the fingers stay, or the finger that is left is on something else. The item of the toplevel gives up after 500 ms, those of the others after 600 ms in case that it is gone (`cancel-held-press()`). Wayland cannot take a press back, so the pointer is moved away before the release, and most clients then do not count it as a click: across the nearest edge of the window, to its farthest corner while a menu is open (whose grab only gets the release while the pointer is on its client), to a position outside if another item does it, and out of everything during a drag, so that nothing is dropped. If a finger is left on a window after that, Slint's press for it is a new press for the client, and a click when it lifts.
  - The timers live in the items: if the last item goes while a press is held, the button counts as down (`State::buttons_down`) until 600 ms after there is an item again. The farthest corner can be inside of a large menu, whose entry there the release could then choose (from reading the code, not tried).
  - The protocol tests do not cover this. It was checked with simulated touches (`InternalEvent::Touch` on Slint's testing backend, looking at the callbacks of `WaylandCompositor`), not on a touch screen.
- While a button is down, Slint keeps delivering the pointer to the `TouchArea` that got the press, so `ShellSurfaceItem` reports positions outside of its own toplevel. For something a client drags to reach another window, every item tells where it is in the window of the UI (`item-moved`, `Compositor::set_item_position()`), and while a drag lasts `State::pointer_motion()` looks up the toplevel at the pointer itself (`toplevel_at()`). Where they overlap it takes the one the UI told to be highest (`stacking` of `ShellSurfaceItem`, reported through `item-stacked`; `Compositor::set_item_stacking()` and `set_stacking_order()`); a told one is above one that was not, and among equal or not told ones the one activated last wins. The compositor cannot find out the order by itself, and a `z` is only kept for toplevels that exist. Outside of a drag the pointer stays with the toplevel it was reported to.

### Client buffers (`src/buffer.rs`, `src/gpu.rs`)

- `wl_shm` buffers are copied into a new `slint::Image`, once per turn of the event loop and not once per commit (see below). Buffers beyond `MAX_DIMENSION` or `MAX_SHM_PIXELS` (`src/buffer.rs`) are not shown, and neither is one that would take the copies of all surfaces of all clients beyond `Compositor::set_shm_memory_limit()` (1 GiB by default), so that clients cannot have the compositor copy without limit. A surface whose buffer did not fit is remembered in `State::refused` and looked at again when memory was freed or the limit raised (`shm_freed`, in `refresh()`): a surface keeps its buffer until its next commit. Lowering the limit below what is in use drops the largest copies first. The client is not told; the UI gets `Event::BufferRefused` once per surface and reason, which `bind()` prints. Buffers with an impossible stride never arrive: smithay disconnects the client for them.
- The commit handler converts nothing. `State::note_commit()` remembers the surfaces of the tree, and `State::convert_committed()` converts what they show in the end: a client can send hundreds of commits that are dispatched in one go, and only the last one can be seen (300 commits of 4096x4096 took 9.5 s in a task machine, now 0.04 s).
  - It runs first in `refresh()`, and in `before_rendering()`, because `note_shown_commits()` and the import of textures come before `refresh()` there. Whatever asks `State::images` in a request handler sees the state before the turn. That is why the cursor is marked with `cursor_changed`, like the icon of a drag, and described in `refresh()`.
  - smithay releases a buffer when a commit replaces it, and holds the one the surface shows, so what is converted has not been released. A client that destroys the `wl_buffer` right after the commit does no harm: its data lives as long as smithay has it.
  - Commits that were replaced in the same turn are not looked at, so nothing is refused because of them. Surfaces that need less memory than before are converted first: if there is room for what is shown in the end, nothing is refused on the way there. `ShmMemory` (`src/buffer.rs`) keeps the total.
  - If a buffer has less memory behind it than the client said, smithay ends the client when the buffer is converted. That is not while requests are dispatched: the client is told at once, but its surfaces only go with the next dispatch, at the latest when it closes the connection.
- Only the damaged part of a `wl_shm` buffer is converted (`image_from_buffer()`): the pixels of the surface's previous image are copied in bulk (`SharedPixelBuffer::clone_from_slice()` of its bytes), the damage since the commit it was made of (`RendererSurfaceState::damage_since()`, in buffer coordinates) is converted into the copy, and a new image is made of that. A client that reports too little damage therefore shows stale pixels.
  - The new allocation is needed, as Slint compares images by the pointer to their pixels. `clone()` with `make_mut_slice()` copies element by element and is five to six times slower. No second copy is kept per surface.
  - The whole buffer is converted when there is no previous image made of a `wl_shm` buffer (first commit, after a refusal, an unmap, a buffer on the GPU or a single pixel buffer), when size or format differ from it (`Source` in `src/state.rs` remembers them with the commit; Xrgb8888 needs an alpha of 255 everywhere), when the buffer has a transform (smithay 0.7.0 gets surface damage wrong at 90 and 270 degrees), and when converting the rectangles one by one is no less work (`damaged_areas()`: their areas, plus `ROW_COST` pixels per row so that many tiny ones count). Clients can send any number of rectangles, this bounds what a commit costs.
  - smithay does not advance the commit counter for a buffer without damage. Such a buffer is ignored if size and format are the same, and converted whole if they are not.
  - `damage_since()` covers the commits that were not converted, and gives the whole buffer after more than four. What it cannot tell is that one of them had another size, format or a transform, when the last one is like the image again. `note_commit()` therefore compares with every commit, and sets `Source::commit` to `None`, which has the whole buffer converted.
  - Slint still uploads the whole image to the renderer, whatever the damage; that cannot be changed from here. What is saved is the conversion: measured on a desktop CPU (Ryzen 9 9955HX, release build, 1920x1080), a commit with small damage took about 0.2 ms instead of 1.3 to 1.4 ms. In a virtual machine on the same CPU, with a client that commits a new buffer each time, it was 1.0 ms instead of 3.4. It was not measured on a board.
- `wp_single_pixel_buffer` buffers become a `slint::Image` of one pixel (premultiplied, as all Wayland colors); clients give it its size with a viewport. No GPU or rendering is needed, and it does not count towards the shm memory limit: the number of surfaces bounds these images. `State::update_image()` has to tell them apart before the GPU branch, which takes every buffer that is not `wl_shm`.
- Buffers on the GPU become an `EGLImage`, then a texture in the OpenGL context Slint renders with, handed to Slint as a borrowed texture. Two ways in: linux-dmabuf (Mesa), and with the `bind-wayland-display` feature the driver's own protocol via `EGL_WL_bind_wayland_display` (the only way with Vivante drivers, whose clients crash without it).
- The memory of a buffer on the GPU is the client's; what the importer keeps per buffer is an `EGLImage` and a texture. It takes at most `MAX_GPU_BUFFERS` buffers of `MAX_DIMENSION`, which together stay below `Compositor::set_gpu_memory_limit()` (2 GiB by default, counted as four bytes per pixel); buffers of the driver's own protocol count as well. A dmabuf beyond that fails to be created, which the client is told by the protocol. A texture is dropped when OpenGL reports an error while binding the image to it.
- A commit that waits for its texture is remembered by its surface, not by its buffer: what gets imported is what the surface shows when Slint renders. Commits that were replaced before that are never shown, by design.
- `Compositor::bind()` takes the window's rendering notifier for this. A component cannot use the notifier for something else.
- Textures can only be created while Slint's context is current. A commit with a buffer that has no texture yet is queued in `pending_imports` and imported in `before_rendering()`. A buffer that comes back is the same image to Slint, so `needs_redraw` forces a redraw.
- FemtoVG takes borrowed textures for not premultiplied, while Wayland buffers are: translucent parts of buffers on the GPU come out too dark with it. Slint has no way to say otherwise; Skia and shared memory buffers are fine.
- The importer needs Slint on EGL with OpenGL ES (winit on Wayland, linuxkms; FemtoVG or Skia OpenGL). Otherwise nothing is advertised and clients use shared memory. `Compositor::gpu_buffers_unavailable_reason()` tells which, except with a renderer that never calls the notifier: the reason then stays what it was before the first frame and does not name the renderer.
- libEGL.so.1 may be missing where Slint renders with GLX. smithay loads it on first use and panics if that fails, `egl_ffi::make_sure_egl_is_loaded()` included, so `load_egl()` in `src/gpu.rs` loads it first: nothing may reach smithay's EGL before that.

## Things that are easy to get wrong

- What comes from the UI or the application is validated where it enters, in `src/lib.rs`: lengths go through `pixels()` (not finite counts as zero, clamped to `MAX_SIZE`), positions that are not finite are dropped. What comes from clients is checked with checked arithmetic.
- `server-decorated` is read from the state the client has acknowledged and committed, so it follows a change of the decoration mode with the commit that answers it. Marking the toplevel dirty when the mode is requested would not change what is read.
- `Compositor::spawn_program()` and `WaylandCompositor.launch-program()` start a program with arguments. `spawn_shell_command()` and `launch-shell-command()` run a shell command line and are named for it: they are for text the application made up itself.

- `.slint` has no hexadecimal number literals, and a component must be declared before the component that uses it.
- `cargo update` may resolve bindgen (built for Skia) with syn 3 and prettyplease 0.2, which do not fit together and break `--all-features`. The lock file has prettyplease 0.3; keep it there.
- The user's global git ignore contains `build`: a directory of that name is silently not tracked.
- `examples/launcher` is derived from `demos/launcher` of Slint and carries its copyright header. The font and the background images in `ui/assets` come from the Slint repository; see the README there. The images are brand material of Slint (CC-BY-ND-4.0): they stay byte for byte what they are in Slint.

## Embedded targets

What was measured on the boards below is from before frame callbacks followed rendering, and there was no presentation-time then: neither has been tried on a board.

`cross/cargo.sh` runs cargo for `aarch64-unknown-linux-gnu` in a container (`cross/Dockerfile`: Debian bookworm with the cross toolchain and the arm64 libraries Slint's linuxkms backend links to; needs Docker; the image is built on first use, and again when the minimum Rust version (`rust-version` in `Cargo.toml`) or the Dockerfile changes, and old images stay on disk). Results are in `target/cross/aarch64-unknown-linux-gnu/release`.

```sh
cross/cargo.sh build --release -p launcher --features backend-linuxkms-noseat,bind-wayland-display,renderer-skia
scripts/slint-demos.sh --cross                                   # the demos, for the board
scripts/slint-demos.sh --cross --features slint/renderer-skia    # the same with Skia
```

The launcher has been run this way without X11 or Weston on an STM32MP257F-DK (Vivante GPU) and on a Raspberry Pi 5 (V3D, Mesa).

What a board needs at run time (Debian names; Raspberry Pi OS Lite has none of it, and Slint panics in fontique when fontconfig finds no font at all):

```sh
sudo apt-get install --no-install-recommends libegl1 libgles2 libgbm1 libgl1-mesa-dri \
    libinput10 libxkbcommon0 libwayland-client0 libwayland-egl1 libwayland-cursor0 libwayland-server0 \
    libfontconfig1 fonts-dejavu-core
sudo apt-get install --no-install-recommends mesa-vulkan-drivers    # for clients that draw with wgpu, like the Bevy examples
```

### STM32MP257F-DK

- `SLINT_BACKEND=linuxkms-skia-opengl`, and `SLINT_DRM_MODE=<index>` to pick a mode (`list` prints them). Clients are started with `SLINT_BACKEND` set to `SLINT_CLIENT_BACKEND` (default `winit`), because the launcher's backend does not suit them. Demos built with Skia need `SLINT_CLIENT_BACKEND=winit-skia-opengl` there: left to itself, Skia picks wgpu and the client crashes in the driver.
- That GPU is slow at filling the screen. FemtoVG at 1920x1080 gives single digit frame rates; Skia at 1280x720 gives 60 for the launcher alone. With a Slint demo animating as a client in full screen mode, the client runs at 38 (printerdemo) to 46 (energy-monitor) frames per second when it draws with Skia and at 30 with FemtoVG, and the launcher keeps up with it when it redraws every frame as well (measured 2026-11-15). The launcher's background is drawn into a cached layer and clipped to what the windows leave visible for this reason: avoid adding full screen layers or animations.
- Slint demos take several seconds to show their first frame on that board, also under Weston.

### Raspberry Pi 5

Raspberry Pi OS Lite (trixie, glibc 2.41, kernel 6.18, Mesa 26.2). Display and GPU are separate DRM devices (`vc4-drm` and `v3d`); Slint's linuxkms backend finds the display by itself and EGL on its GBM device renders with V3D. `backend-linuxkms-noseat` works as a user in the `video`, `render` and `input` groups, with the kernel console on the screen before and after.

- Clients use linux-dmabuf (seen with `WAYLAND_DEBUG=1`: `zwp_linux_buffer_params_v1.create_immed`, no `wl_shm` buffers); `bind-wayland-display` is not needed.
- The monitor's preferred mode may be 3840x2160 at 30 Hz: pick one with `SLINT_DRM_MODE` (`list` shows them).
- With the launcher redrawing every frame and a Slint demo animating as a client, both run at 60 fps at 1280x720 and 1920x1080 with FemtoVG and with Skia, on either side. At 2560x1440 Skia stays at 60, FemtoVG drops to 48.
- The display has more than twenty planes (the HVS scales and blends), one in use.
- The Bevy examples: `bevy_hosts_slint_gpu` runs (Vulkan through V3DV) and brings the launcher down to about 22 fps at 1920x1080, with or without hardware planes: it is the client's own drawing that uses up the GPU. `bevy_example` of Slint 1.18.1 shows no window and no error. It asks wgpu for the default limits, of which V3DV does not meet `max_inter_stage_shader_variables` (16, V3DV has 15), so creating the device fails; and the winit backend of 1.18.1 keeps that error to itself and goes on without a window. With the limit lowered to 15 in the example it runs. Slint's master reports the error, but its example still asks for the same limits.
- No input device is attached to the board the measurements were made on. A pointer and a keyboard made with uinput (absolute axes for the pointer; relative motion goes through libinput's acceleration) reach the launcher and its clients: clicks start demos and operate them, typed keys end up in a line edit of the widgets gallery.

### reTerminal (Raspberry Pi CM4)

Raspberry Pi OS trixie, V3D 4.2 with Mesa 25.0, a 720x1280 DSI panel with a touch screen (`seeed-tp`). The desktop has been purged from it (`rpd-*`, lightdm, labwc, browsers, with autoremove; network-manager, ssh, Mesa, libinput, xkbcommon, Wayland, fontconfig and ffmpeg marked as manually installed first) and it boots to `multi-user.target`.

- The launcher starts at boot: `examples/launcher/deploy/reterminal/` has the systemd unit (user `pi`, on tty1 instead of its getty, binaries in `/opt/slint-demo`, which the launcher lists) and the udev rule for touches. It is up 18 s after the kernel. `sudo systemctl stop slint-launcher` frees the display for experiments.
- `SLINT_KMS_ROTATION=90` gives the 1280x720 landscape the case is made for. Launcher and a Slint demo run at 60 fps, the client with dmabufs.
- `SLINT_KMS_ROTATION` rotates what is drawn, not where touches are. libinput has to rotate those: `LIBINPUT_CALIBRATION_MATRIX="0 1 0 -1 0 1"` as udev property of the touch screen, for this rotation on this panel.
- What the panel shows is read back from the display controller: `sudo ffmpeg -device /dev/dri/by-path/platform-gpu-card -f kmsgrab -i - -vf hwdownload,format=bgr0 -frames:v 1 shot.png`, in the panel's orientation. Which of `card0` and `card1` is the display changes between boots; the by-path name does not.
- Vulkan of V3D 4.2 leaves the fourth byte of XRGB8888 buffers at zero. Shown as alpha, that made Bevy's window invisible; `GpuImporter` reads alpha as one for formats without alpha.
- Bevy 0.19 draws no meshes on V3D 4.2, here and under labwc alike, with Slint drawing on the GPU or in software, without MSAA and without shadow maps, and without any warning: `bevy_hosts_slint_gpu` shows its background and its text, not the cube. Its OpenGL ES backend is not built into the examples. Not investigated further.
