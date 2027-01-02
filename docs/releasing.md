# Publishing 0.1.0

The owner's list. The commands to publish and tag are in [section 1](#1-publish-and-tag). What is
open before that is in [section 2](#2-before-publishing): the "Decide" parts and the "Do" parts.
[Section 3](#3-open-for-later) can wait. On 2026-12-30 `cargo package` and the lock file commands
were run at commit `24408ee` with Rust 1.100.1. The known faults of section 3 were compared with the
code of `6f09a93` on 2026-12-28, as far as reading it can tell (none was reproduced). A statement
with an older commit or date was not checked again.

**A published version cannot be replaced or deleted**, and a breaking change after it means 0.2.0.
Run the commands of section 1 only when section 2 is done: its decisions can change the code.

## 1. Publish and tag

You need a crates.io account with a verified email address and an API token with the `publish-new`
scope (<https://crates.io/settings/tokens>). Trusted Publishing cannot publish the first version.
In your checkout, not in the `fresh` clone of section 2:

```sh
git switch main
git pull --ff-only
git status --porcelain                    # prints nothing
published=$(git rev-parse HEAD)           # the commit with the green runs

cargo login                               # paste the token when asked
cargo publish -p slint-wayland-compositor # packages, builds the package, uploads

git tag -a v0.1.0 -m "slint-wayland-compositor 0.1.0" "$published"
git push origin v0.1.0
```

To withdraw the version (`--undo` reverses it). The code stays downloadable and the number used:

```sh
cargo yank --version 0.1.0 slint-wayland-compositor
```

Then look:

- [ ] <https://docs.rs/crate/slint-wayland-compositor/0.1.0/builds> shows a successful build, and
      <https://docs.rs/slint-wayland-compositor/0.1.0> has the documentation.
- [ ] <https://crates.io/crates/slint-wayland-compositor>: the README, its links, keywords and
      category look right.

## 2. Before publishing

### Decide: messages that end a default build

In the default build any client that can connect can end the compositor with all its clients:
wayland-backend 0.3.17's own server panics over certain malformed messages, on 32-bit targets also
over a wrong length. No code of this crate runs before a message is parsed, so it cannot prevent
that. With `bind-wayland-display`, libwayland-server parses, and the messages known on 64-bit end at
most the client that sent them. On 32-bit, libwayland-server was only tried with a small server of
its own and not for every case, never with this crate. 0.3.17 (2026-08-14) was still the newest
release on crates.io on 2027-01-02, and the faults were still on wayland-rs's `master` on 2026-12-29.

| Choice | What it costs |
|---|---|
| **(a)** Keep the default; `README.md` names the risk and recommends the feature (done) | Nothing breaks. Whoever does not read it or turn it on stays open to it |
| **(b)** Make the feature a default (**recommended**) | Running needs `libwayland-server.so.0`, without which `Compositor::new()` returns an error; 2 file descriptors per client instead of 1 |
| **(c)** Wait for a fixed wayland-backend before publishing | No date. `master` has breaking changes, so the fix has to come in a 0.3.x release for smithay 0.7 to take it |
| **(d)** Check the messages in this crate | Not complete without a relay between client and compositor, an estimated several hundred lines, not built. Catching the panic does not cover every case |

**Recommended: (b), before 0.1.0.** It is the one choice that closes this for everybody now, CI
already runs the unit and protocol tests with that backend, and removing a default feature later
would break users. It also ends the fault of section 3 that a client which sends without a break
keeps others from being served. Besides, libwayland prints a line on standard error when it ends a
client, and where Slint uses EGL the driver's own buffer protocol is tried (not run on a GPU as a
default). Anybody can opt out with `default-features = false`, unless another crate of theirs uses
the defaults.

**It conflicts with "Slint's default features" below.** Today Slint's winit backend has
libwayland-server loaded at run time. With both changes, a build without winit links it, and fails
where `libwayland-dev` is missing. A dependency of this crate on `wayland-sys` with its `dlopen`
feature might solve that; it was not tried.

The diff for (b). Only the hunk of `Cargo.toml` changes what users get; the others let the examples
opt out and keep the other backend tested:

```diff
diff --git a/.github/workflows/ci.yml b/.github/workflows/ci.yml
index 09c6fa8..2d73b17 100644
--- a/.github/workflows/ci.yml
+++ b/.github/workflows/ci.yml
@@ -28,12 +28,12 @@ jobs:
         env:
           # The tests of src/gpu_pass.rs fail instead of being skipped where nothing can be drawn.
           REQUIRE_GPU_PASS_TESTS: 1
-      - run: cargo test --lib --features bind-wayland-display
+      - run: cargo test --lib --no-default-features
         env:
           REQUIRE_GPU_PASS_TESTS: 1
       - run: cargo test --test protocol
-      # The build for drivers' own buffers, with libwayland-server: wayland-backend behaves differently there.
-      - run: cargo test --test protocol --features bind-wayland-display
+      # Without libwayland-server, for who opts out: wayland-backend behaves differently there.
+      - run: cargo test --test protocol --no-default-features
       - run: cargo test -p minimal --test shell_surface_item
       - run: cargo test -p minimal --test client_cursor
       - run: cargo test -p minimal --test windows
diff --git a/Cargo.toml b/Cargo.toml
index 6069bf5..850f684 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -33,6 +33,8 @@ repository.workspace = true
 targets = ["x86_64-unknown-linux-gnu"]
 
 [features]
+default = ["bind-wayland-display"]
+
 ## Show the GPU buffers of clients whose driver hands them over with a protocol of its own
 ## (`EGL_WL_bind_wayland_display`), like the drivers of Vivante GPUs do. This uses the
 ## system's libwayland-server, which is what such a driver talks to. It is loaded when the
diff --git a/examples/launcher/Cargo.toml b/examples/launcher/Cargo.toml
index 14326b0..64e3e9c 100644
--- a/examples/launcher/Cargo.toml
+++ b/examples/launcher/Cargo.toml
@@ -7,6 +7,7 @@ publish = false
 description = "The Slint demo launcher as a Wayland compositor: the demos it starts show up inside its window"
 
 [features]
+default = ["bind-wayland-display"]
 ## Own the screen, without a windowing system: `SLINT_BACKEND=linuxkms`
 backend-linuxkms = ["slint/backend-linuxkms"]
 ## The same without libseat, for when the launcher runs as root
@@ -19,7 +20,7 @@ bind-wayland-display = ["slint-wayland-compositor/bind-wayland-display"]
 
 [dependencies]
 slint = { workspace = true }
-slint-wayland-compositor = { path = "../.." }
+slint-wayland-compositor = { path = "../..", default-features = false }
 # To end a demo that hangs, and no other process that has its id by then.
 rustix = { version = "1", features = ["process"] }
 
diff --git a/examples/minimal/Cargo.toml b/examples/minimal/Cargo.toml
index eb32ec1..b7280a5 100644
--- a/examples/minimal/Cargo.toml
+++ b/examples/minimal/Cargo.toml
@@ -5,9 +5,14 @@ edition.workspace = true
 license.workspace = true
 publish = false
 
+[features]
+default = ["bind-wayland-display"]
+## Serve clients with the system's libwayland-server, as the library does by default
+bind-wayland-display = ["slint-wayland-compositor/bind-wayland-display"]
+
 [dependencies]
 slint = { workspace = true }
-slint-wayland-compositor = { path = "../.." }
+slint-wayland-compositor = { path = "../..", default-features = false }
 
 [build-dependencies]
 slint-build = { workspace = true }
diff --git a/scripts/test-latest-slint.sh b/scripts/test-latest-slint.sh
index 010e127..3388365 100755
--- a/scripts/test-latest-slint.sh
+++ b/scripts/test-latest-slint.sh
@@ -4,7 +4,7 @@
 # rendered_frames and second_window. None of them needs a screen, but the last two render with
 # OpenGL ES on EGL (Mesa's software rasterizer will do). Where nothing can be drawn they print SKIPPED
 # and pass, unless REQUIRE_GPU_PASS_TESTS is set, which makes them fail, and with them the unit tests
-# that draw with OpenGL ES. Not run: the smoke test, the tests with --features bind-wayland-display and
+# that draw with OpenGL ES. Not run: the smoke test, the tests with --no-default-features and
 # the unit tests of the client examples/minimal/examples/nv12-window.rs.
 #
 # Only slint, slint-build and i-slint-backend-testing are updated. Slint's internal crates require
diff --git a/scripts/test-real-dmabufs.sh b/scripts/test-real-dmabufs.sh
index 57392aa..e149c16 100755
--- a/scripts/test-real-dmabufs.sh
+++ b/scripts/test-real-dmabufs.sh
@@ -52,10 +52,10 @@ trap 'exit 130' INT
 trap 'exit 143' TERM
 
 left_out=
-for features in "" bind-wayland-display; do
-    with=${features:-no features}
+for features in --no-default-features ""; do
+    with=${features:-default features}
     echo "Tests with real dmabufs, $with:"
-    set -- test --locked -p slint-wayland-compositor --lib ${features:+--features "$features"}
+    set -- test --locked -p slint-wayland-compositor --lib ${features:+"$features"}
 
     # $filters is split into one argument for each.
     list=$(cargo "$@" -- --list $filters) || fail "could not list the tests ($with)"
```

`cargo check --locked --workspace --all-targets` passed with it on 2027-01-02, and without default
features for the three crates; `Cargo.lock` stays. The changes to the manifests were also tested at
`cecc425` on x86_64 Ubuntu 24.04 (2026-12-29): unit and protocol tests, the item, cursor and window
tests of `minimal`, the launcher's unit, window and keyboard tests, the smoke test and the package
check passed with the feature as default, and all but the package check without it. The changed lines
of CI and the scripts were not run. If you take it, also
move `libwayland-server0` in `README.md` to what is always needed at run time, name the opt-out and
its risk there, say in the documentation of `Compositor::new()` that it fails without the library, and
change the commands in `CLAUDE.md` and in this file that use `--features bind-wayland-display`.

**Whatever you choose, send the report to wayland-rs.** An agent prepared a private report, with a
reproduction and a patch. Keep both out of this repository until a release has a fix. The text is in
the session of the connected agent `01a2bf32-d819-772d-9552-bba618737c9f` (plan 124, item
`upstream-panic-text`); the final report that connected shows for it has the results of the runs and
the recipients but not the text itself, so take it from the session or ask that agent to repeat it.
Send it to Ian Douglas Scott (System76), cc Elinor Berger, the maintainers of wayland-rs: GitHub's
private reporting is off there. No existing issue or advisory covered these faults on 2026-12-29.
wayland-rs asks people not to use generative AI to write comments or issues
([upstream-reports.md](upstream-reports.md)), so take the report as facts to check and write it in
your own words.

### Decide: update the lock file

`Cargo.lock` ships in the package, and `cargo package` warns about six yanked versions in it. These
are all the warnings it prints (`24408ee`, 2026-12-30, clean checkout, in no fixed order):

```text
warning: package `serde_core v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `serde v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `serde_derive v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `owned_ttf_parser v0.25.1` in Cargo.lock is yanked in registry `crates-io`
warning: package `pin-project-lite v0.2.17` in Cargo.lock is yanked in registry `crates-io`
warning: package `field-offset v0.3.6` in Cargo.lock is yanked in registry `crates-io`
```

The choice is yours, and no agent updates the lock file:

- **Publish as it is.** These are warnings, and users of the library resolve their own versions.
  Whoever builds this repository keeps the yanked versions, and those of `serde_json`, `url`,
  `zbus` and `zvariant` with vulnerabilities.
- **Update first** (recommended), with the commands below. The first removes the warning about
  `owned_ttf_parser`, the fourth those about all three `serde` packages, the second and third one
  each. `prettyplease` has to stay at 0.3 (see `CLAUDE.md`).

Run in a scratch clone at `24408ee` (2026-12-30), the commands left `cargo package` without a
warning, clippy over the workspace with all targets and features was clean, and `cargo audit` found
no vulnerability. The tests were not run with `zbus` 5.19.2. They last ran on a lock file with
`zbus` 5.19.1 and otherwise these commands, at `1408348` (2026-12-28, Rust 1.100.1): the build, fmt,
clippy, the unit tests of the library (without `bind-wayland-display`), the protocol tests with and
without it (982 each), the tests of `minimal` and `launcher`, rustdoc, `cargo package` (no warnings)
and both scripts passed. One unit test that imports a dmabuf was skipped, as `/dev/udmabuf` could
not be used; Rust 1.96 and boards were not tried. Run the commands in this order:

```sh
git switch main && git pull --ff-only
cargo update -p ab_glyph@0.2.32 --precise 0.2.33          # also moves owned_ttf_parser
cargo update -p pin-project-lite@0.2.17 --precise 0.2.19
cargo update -p field-offset@0.3.6 --precise 0.3.8
cargo update -p serde@1.0.229 --precise 1.0.230
cargo update -p serde_json@1.0.154 --precise 1.0.157      # RUSTSEC-2026-0649, -0650, -0659
cargo update -p url@2.5.8 --precise 2.5.9                 # RUSTSEC-2026-0592
cargo update -p bindgen@0.73.2 --precise 0.73.2           # once: brings bindgen back to syn 3
cargo update -p zbus@5.19.0 --precise 5.19.2              # RUSTSEC-2026-0724, -0740, -0741; after bindgen
sed -n '/^name = "bindgen"$/,/^]/p' Cargo.lock | grep syn # "syn 3.x", not 2.x
grep -A1 '^name = "prettyplease"$' Cargo.lock             # 0.3.0
git commit -m "Update yanked dependencies in Cargo.lock" Cargo.lock
```

The `bindgen` command names no package in its output but is needed: the `serde` command moves
bindgen to `syn` 2, which does not compile with `prettyplease` 0.3. Each run of the `bindgen`
command switches between `syn` 2 and 3, so run it once; if the `sed` line then prints `syn` 2, run
it once more, and commit only when it prints `syn` 3. Do not update `owned_ttf_parser` alone:
`ab_glyph` 0.2.32 stays and does not compile with it. The `zbus` command also moves `zvariant` to
5.15.2, which `-0741` is about. It comes after the `bindgen`
command, never before it, or `bindgen` ends on `syn` 2.

Some advisories stay, with no version to move to: `cgmath` (unmaintained, and its `swap_columns` is
unsound, which neither smithay nor this crate calls), `chrono`, `pin-utils`, `ttf-parser`,
`zbus_names`, `zvariant` and `zvariant_derive` (unmaintained), and `bincode` (unmaintained; in the
lock file but not built). **Look at the advisories again right before publishing** (`cargo audit`):
nothing scheduled does, and two of those the `zbus` command is about are dated 2026-12-29.

### Do: check

Rust 1.96 or newer. Debian packages: those of the "System libraries" step in
[`ci.yml`](../.github/workflows/ci.yml), a C compiler and `pkg-config`, plus what the scripts name
at their top. `cargo package` refuses uncommitted changes.

```sh
cargo build --workspace
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
REQUIRE_GPU_PASS_TESTS=1 cargo test --lib     # as CI does, which fails what would be skipped
REQUIRE_GPU_PASS_TESTS=1 cargo test --lib --features bind-wayland-display   # as CI does
cargo test --test protocol                     # takes five to eight minutes
cargo test --test protocol --features bind-wayland-display   # as CI does
cargo test -p minimal
cargo test -p minimal --example nv12-window
cargo test -p launcher
cargo test --test second_window
cargo test --test rendered_frames
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p slint-wayland-compositor
cargo package -p slint-wayland-compositor      # no "warning:" lines if you updated the lock file
scripts/check-package.sh
scripts/smoke-test.sh
```

The protocol tests with files that can block need `/dev/fuse` and `fusermount3` (Debian: `fuse3`);
without them they print `SKIPPED` and count as passed.

### Do: push and see GitHub pass

The last runs of "CI" on GitHub recorded here were seen on 2026-12-27: it passed for `e811e32` and
`1364d57`. Code, tests and `ci.yml` have changed since, and GitHub was not looked at again. It has
to pass for what you publish. On 2026-12-27 "Newest Slint" had never run there.

The `run` steps of `ci.yml` and `slint-latest.yml` were also rehearsed locally, at `6f09a93`
(2026-12-28), as a non-root user in a clean `ubuntu:24.04` container with Rust 1.101.0, and every one
exited 0; `actions/checkout` and `Swatinem/rust-cache` were not run. Steps added since were not part
of it, and neither was what `scripts/test-latest-slint.sh` has gained since.

```sh
git push origin main
gh workflow run slint-latest.yml --ref main
```

- [ ] The run of "CI" for this commit is green (Actions tab).
- [ ] The run of "Newest Slint" you just started is green.

### Do: two last looks

- The name is free if <https://index.crates.io/sl/in/slint-wayland-compositor> answers 404 (it did
  on 2026-12-27).
- A new release of any dependency can raise the minimum Rust version. Without a lock file, this
  built on 1.96 on 2026-12-28 (Slint 1.19.1, smithay 0.7.1). The same day, at `872dd05` with every
  dependency updated to what `Cargo.toml` allows (those versions, Rust 1.100.1), clippy with all
  features, the library's unit and protocol tests with and without `bind-wayland-display`, the tests
  of both examples, the smoke test and the package check passed (the one unit test that needs
  `/dev/udmabuf` under `sudo`); smithay 0.7.1 differs from 0.7.0 only in its DRM compositor, which
  this crate does not use. To try 1.96, in a clone that is thrown away, outside your checkout, where
  `git status` would list it:

```sh
git clone https://github.com/signal-slot/slint-wayland-compositor ../fresh && cd ../fresh
rm Cargo.lock
rustup toolchain install 1.96
cargo +1.96 build -p slint-wayland-compositor -p minimal
```

### Do, if you have a board: buffers on the GPU

Textures that were deleted while shown, or used with another window's OpenGL context or after the
display, are fixed. No test draws buffers on the GPU with a real Slint renderer. These were checked
on boards, with Slint 1.19.0, on Skia and on FemtoVG:

- A dmabuf client that destroys the buffer it shows keeps its picture: reTerminal, 100 of 100
  pictures, also with the buffer destroyed a few milliseconds after its commit (2026-12-30, commit
  `20782ec`, ten entries in the launcher's list). With the driver's own protocol on the
  STM32MP257F-DK, 20 of 20 in each of nine cases (2026-12-30, `db18da8`, ten entries).
- Many clients and sizes do not make GPU memory grow without end: after 100 clients and 200 sizes
  the reTerminal was back near its figure for one client once another window had opened
  (`20782ec`), and the STM32MP257F-DK right after (`db18da8`), both with ten entries in the list.
- STM32MP257F-DK with `bind-wayland-display`, on linuxkms (commit `4855dea`, 2026-12-29 by the
  board's clock, one entry in the list):
  - **Exits:** all ended as expected, without a crash or a hang. Per renderer: 50 quits of the event
    loop (by a scratch addition, as the launcher has none) each with no client, a client showing a
    buffer, one committing all the time and one that had destroyed what is shown, and 20 SIGHUP each
    with no client and with a client. SIGTERM was not tried.
  - **Memory checkers:** AddressSanitizer (120 quits on Skia and FemtoVG, leak detection off) and
    valgrind 3.22 (five quits) found no memory error in this crate. With leak detection on, each of
    16 rounds found 104 bytes that wayland-backend 0.3.17 and the crate `input` keep. Valgrind also
    reported what is in the driver, and uninitialised reads in `new_toplevel` and in comparisons of
    `WaylandToplevel`. Those come from optimised code, which reads an `Option`'s value before its tag
    and then masks the result: reproduced without the board with the launcher of that commit under
    memcheck on aarch64 (qemu), and shown from its machine code. Memcheck found no uninitialised read
    in this crate in debug builds on x86-64 (library tests, `rendered_frames`, 292 protocol tests,
    `145ff82`).
  - **Client starts:** 300 of 300 full-size clients were shown per renderer at 1280x720, every third
    one killed, and at 1920x1080 on Skia. Descriptors and GPU memory levelled off and no buffer was
    refused.

### Not verified

Nothing was run on a board or a GPU for this list itself. The latest board checks `CLAUDE.md` and
`docs/gpu-buffer-geometry.md` record include those of cropped and turned buffers (reTerminal at
`20782ec` and `b9ab86a`, STM32MP257F-DK at `db18da8`, `a2a6a0b` and `df479d4`), of exits and client
starts (`4855dea`), of frame callbacks and presentation-time (Raspberry Pi 5, `145ff82`), of
xdg-output and idle clients (reTerminal, `e4579e4`) and of 32-bit ARM (the launcher at `88e9d8e` and
the tests at `145ff82`, as 32-bit processes on the reTerminal's 64-bit kernel, not 32-bit hardware).
Of these, only the 32-bit tests at `145ff82` covered the damage limit (`e811e32`) and the fixes to
drags and menus made by then, through the protocol tests, with no screen or real input. The other
checks named here were not about them.

### Decide: Slint's default features

The library depends on `slint` with its default features, so every user gets winit, FemtoVG, the
software renderer, accessibility and the system tray. **Recommended: change it now.** Afterwards
it can break users who rely on those defaults, and would need 0.2.0. In `Cargo.toml`, leaving the
workspace lines to the examples:

```toml
[dependencies]
slint = { version = "1.19", default-features = false, features = ["std", "compat-1-2"] }

[build-dependencies]
slint-build = { version = "1.19", default-features = false, features = ["compat-1-18", "experimental-module-builds"] }
```

A user with a plain `slint = "1.19"` gets the same features and crates as before. One with
`default-features = false` and no backend still builds, but the program fails at start with "No
default Slint platform was selected"; winit without a renderer does not compile. Today one who asks
for the software renderer alone gets FemtoVG. All local checks passed with the change at `d999c35`
(2026-12-28) and `Cargo.lock` stayed as it was; the packaged lock file then no longer has
`owned_ttf_parser`, so of the six warnings above `cargo package` prints the other five. If you take
it, `README.md` has to say that with `default-features = false` one chooses a backend and a renderer
oneself.

### Decide: the public API

- [docs/api-review.md](api-review.md#decisions-worth-making-before-publishing): its seven main
  decisions; the rename of `stacking` ([Q9](api-review.md#q9-stacking-that-cannot-be-taken-back))
  and the type of `pid` ([Q12](api-review.md#q12-starting-programs)), which it wants done before
  0.1.0; and [Q20](api-review.md#q20-a-toplevel-whose-buffer-is-refused), what happens to a window
  whose buffer is refused. It also wants [Q22](api-review.md#q22-copy-on-textinput), `Copy` on
  `TextInput`, decided before 0.1.0, and so [Q23](api-review.md#q23-an-identity-for-view), whether
  `View` gets an identity, unless it becomes `#[non_exhaustive]` ([Q1](api-review.md#q1-non_exhaustive)).
  For [Q2](api-review.md#q2-bind-and-set_event_handler) you also have to decide what a later handler
  learns about existing windows: `bind()` shows them all and the first handler gets what is current,
  but a handler that replaces one is not told.
- The work that prepared this release (plan #745) began after `2b969d2`. Its packaging,
  documentation and test commits leave behaviour alone. Its later fixes change behaviour. It adds to
  the public API `impl Debug for Compositor`, from a documentation commit, and the in-out property
  `WaylandCompositor.pointer-is-finger`, from a fix (`e260866`): a UI that calls `pointer-moved` by
  itself is to set it. Other work landed meanwhile and is in the list below, such as
  `input_method_connected` (`8a9bada`).
- Look once at what gets frozen. Since `9cd222cf8ac9` (the move to Slint 1.19) other work added:
  - `Compositor`: `idle_inhibited`, `set_item_stacking`, `set_stacking_order`, `commit_text`,
    `set_preedit_text`, `delete_surrounding_text`, `add_input_method`, `spawn_input_method`,
    `input_method_connected`.
  - The types `TextInput`, `TextCursor`, `TextInputHints`, `TextInputPurpose` and `DragIcon`, the
    field `Toplevel::input_method`, and of `Event` the variants `IdleInhibitedChanged`,
    `TextInputChanged`, `InputMethodConnectedChanged`, `DragChanged` and `DragMoved`.
  - `TextInput::is_sensitive`, `TextInputPurpose::name`, and `From` impls that make
    `TextInputHints` and `TextInputPurpose` from the protocol's types
    ([Q4](api-review.md#q4-from-for-protocol-types)).
  - `.slint`: the component `DragIcon`, `ShellSurfaceItem.stacking`,
    `WaylandToplevel.input-method`, and in `WaylandCompositor` the properties `idle-inhibited`,
    `input-method-connected`, `text-input-*`, `drag-*` and `pointer-is-finger`, and the callbacks
    `item-stacked`, `commit-text`, `set-preedit-text` and `delete-surrounding-text`.
- **Removed:** the Rust type `ui::ShellSurfaceItem`, with its getters, setters, `on_` and
  `invoke_` methods and `impl slint::Global<ui::ShellSurfaceItem> for ui::WaylandCompositor`.
  `ui::DragIcon` is there instead, as Slint generates such a type only for the last exported
  component. Exporting another one after `DragIcon` would change that again
  ([Q5](api-review.md#q5-the-module-ui)).
- **Changed under the same names:** `ShellSurfaceItem` sends the back and forward buttons of a
  mouse as `BTN_SIDE` and `BTN_EXTRA` (275 and 276), no longer as `BTN_BACK` and `BTN_FORWARD`
  (278 and 277), and `ShellSurfaceItem.activate()` leaves the keyboard where it is for the window
  of an input method.

### Decide: the Slint requirement

`"1.19"` also allows 1.20 and later, which may break `experimental-module-builds`. If you prefer
`"~1.19"`, `slint-build` and `i-slint-backend-testing` need it too, and the weekly job against the
newest Slint then fails on purpose, before it builds, as soon as there is a 1.20 (simulated at
`d999c35`; with 1.19.1 it passed). An application that needs a later Slint then cannot use this
version of the crate at all, and `README.md`'s section "Slint versions" has to say so. Slint's
development branch (1.20.0, commit `8c40384`) passed on 2026-12-24 with an earlier commit of this repository.

### Decide: started programs

- Whether the programs the compositor starts should get `DISPLAY` and `SLINT_*` removed from their
  environment. Today they inherit both, and changing that after publishing changes behaviour.
- Whether they should get a process group of their own. Today `kill 0` in a shell command signals
  the compositor too, but Ctrl+C in the terminal reaches them.
- Whether a method that takes a `std::process::Command` is wanted. Adding it later breaks nothing.

### To look at: licences

- Slint's royalty-free licence says it does not permit distributing an application that exposes
  Slint's APIs, which may matter to a compositor whose users can extend it with `.slint` code.
  That is in section 3, "Limitations", of the licence; `README.md` says so under "License". This is
  an agent's reading, not legal advice.
- `README.md` says what licences Slint is offered under. Slint's development branch moves to
  version 4.0 of its Software License, so check that statement again with the next Slint.
- Two dependencies ship protocol XML marked LGPL-2.1-or-later although their licence field says
  MIT: `wayland-protocols-plasma` 0.3.12 (through Slint's winit) and `wayland-protocols-misc` 0.3.12
  (`server-decoration.xml`, through smithay and Slint's winit). Neither is part of this package.

## 3. Open for later

Nothing here has to be decided or done before publishing.

### Questions for you

- Should shared memory pools in regular files be refused? Reading them can wait for the disk.
- Should `MAX_TREE_SURFACES` (`src/limits.rs`, 1024) be lowered to 256 or 128? That would bound the
  cost of commits in a window with many subsurfaces (see below), but a program beyond the limit is
  disconnected. The most seen in one tree in the programs that were tried was 5, by Firefox
  (2026-12-24, a debug build of `examples/minimal` on Xvfb, shared memory only; the report names no
  commit).
- Is 8192x8192 pixels a good limit for shared memory buffers?

### Known faults that stay

`README.md` ("What does not") has these: touchpad scrolling moves a quarter as far as it should;
dialogs are not tied to their windows (`set_parent` needs new API); a menu stays open after a click
on the desktop, and after one on a title bar or a task bar only if the UI activates no other window
on that click (the examples work around it on a press beside the windows; `dismiss_popups()`,
[Q16](api-review.md#q16-closing-a-menu-from-outside-of-the-toplevels)); programs with less than
version 3 of `wl_data_device_manager` can neither be dropped on nor drag to other programs (a drag
passes over their windows); there is no pointer lock although browsers
claim it; characters without a key in the clients' keymap that dead keys do not compose are lost; a tab dragged out of Chrome
gets its window only when the button is released, as smithay 0.7.0 does not implement
`xdg_toplevel_drag_v1`; dragging to an EFL 1.27 test program did not work (not tried again).

It does not have these:

- A client that does not read is still ended by many keys, buttons or focus changes. Only a larger
  socket buffer would help, which takes a dependency on `wayland-server`.
- A client that was clicked into while another window is active, and that the UI does not activate
  for that, can take the keys with a new menu.
- Drags: a drag whose window unmaps, released where no window is, stays on until the next click,
  which ends it without a drop; the dragged icon is drawn over the cursor; non-ASCII text from
  Qt 6.4 arrives garbled in GTK (Qt's fault).
- Ctrl held during a drag does not make it a copy: with Thunar, a file dragged onto a folder with
  Ctrl held was still moved.
- From reading only: with two `wl_data_device` objects a client gets two offers for one drag, and
  the source may then be told `cancelled` twice, or `cancelled` and then `dnd_finished`.
- With `bind-wayland-display`, wayland-backend 0.3.17 keeps 88 bytes for every `Compositor` that was
  made, as it does not remove a timer of its event loop (valgrind, commit `7464fd3`, which found no
  memory error).
- After a drag that ends where no window is, the pointer can keep the shape it had until it moves.
- After the output's scale changes, some programs stay as they were, for faults of their own
  (`145ff82`, Xvfb, shared memory): Qt 6.4.2 and `weston-terminal` 13 stay blurry at a larger scale
  (Qt 6.12.1 does not), GTK 4.14.5 reports a wrong screen size after 1.25 to 1, and SDL 2.30.0 keeps
  the screen size it began with.
- A compositor once stopped answering as a drag started. An agent's handoff note puts it down to
  waiting for pages of memory (`filemap_fault` in `/proc/<pid>/stack`) on a machine short of memory
  or with a slow disk, not to the drag. It was not reproduced.
- Firefox was reported to open 200 pixels high. Six starts of Firefox 162 did not show it
  (2026-12-28), and no cause is known.
- A client that sends requests without a break keeps the compositor from serving anybody else while
  it does: the read loop of wayland-backend 0.3.17 has no limit.
- 32-bit targets: one connection may have 512 MiB of shared memory pools and all together 1 GiB, so
  two can take all of it and others that then ask are disconnected, while the compositor goes on. An
  application that raises `set_shm_memory_limit()` (512 MiB by default there) can still have Slint
  panic for want of addresses. On i686, on a 64-bit kernel, the unit and protocol tests of the
  library ran without a Slint renderer or a GPU driver (all 978 protocol tests passed with the
  change of `2cf4cb8`), and at `083333b` `rendered_frames`, `second_window` and the tests of both
  examples passed with Mesa's llvmpipe. armv7 ran on the reTerminal, as a 32-bit process on a
  64-bit kernel: the unit and protocol tests (at `145ff82`, see "CI and tests"), and the launcher on
  linuxkms with dmabuf clients (2026-12-30, commit `88e9d8e`, Slint 1.19.0, Skia and FemtoVG, ten
  entries in the list). At `083333b` the rendered tests and the tests of the examples also ran as
  armv7 programs under qemu-user 8.2.2 with llvmpipe: all passed but
  `tells_what_cannot_be_started` of `--bin minimal`, as qemu does not report a program that fails to
  start (the launcher's unit tests need a `kill` program, from `procps` in a slim container). No
  32-bit hardware or kernel was tried, nor, on either target, a driver with a buffer protocol of its
  own.
- A key can keep repeating if Shift or AltGr turns it into a dead key while it is held.
- A key that is held can go up early: if Shift or AltGr changes after it was pressed, and then the
  release comes of a press that left nothing down (a character the clients' keymap lacks, or a key
  that was released for them already). Looking for such a release earlier could leave a renamed key
  down, which the client would repeat.
- The popups of one client cost the square of their number in steps: an agent measured about 0.3 s
  for 2000 in a release build. The limits of 4096 toplevels and popups and of 4096 surfaces and
  other listed objects per client bound them.
- Commits of a window with very many subsurfaces are slow. 1000 empty commits of the window in one
  go held the event loop for 1.6 s with 1023 desynchronized subsurfaces, 5.7 s with synchronized
  ones and 6 ms without any (medians at `3667c2a`, release build, 8-core virtual machine, Rust
  backend). `ba8f742` measures a window once per turn when its subsurfaces commit, not when the
  window itself does: when all of 1023 desynchronized subsurfaces commit, the longest gap in the
  event loop fell from about 265 ms to 25 ms (release builds on an idle machine, its branch before
  and after). A further change was tried that, with `ba8f742`, brought the 1.6 s and 5.7 s to 62 ms
  and 0.57 s. It was left out of 0.1.0, as it changes how every commit is followed and was tried
  with neither real programs nor buffers on the GPU. Its diff is in the report of item
  `window-commit-cost` of connected plan 124 (agent `01a2bef5-69cc-7658-b9ae-bce5ffff42e6`).
- With Mesa before 26.2.4 clients get no dmabufs, and use shared memory, if another window of the
  application was created before the first one that is bound has rendered, as Mesa forgets the
  device of its display (fixed there in `996dfc21d3d6`). Seen on Mesa's software renderer only.
- A client that has run since before the window of the UI was hidden or replaced more than eight
  times is disconnected when it next creates a dmabuf with `create_immed`.
- fcitx5 and phosh-osk-stub do not become the input method without virtual-keyboard. Do not add
  that global on its own.
- Linux limits the file descriptors in flight (sent and not read yet) per user, over all processes,
  to the sender's open-file limit, often 1024. One connection can leave at most 128 keymaps and
  dmabuf feedback tables unread, but the limit is per connection, so several together still reach
  1024, and so can several clients that are pasted from while they do not read. Clients that are
  then sent a descriptor stall or are disconnected. Any program of the same user can cause the same
  without the compositor, so it cannot be prevented here. It is over once those programs read or
  end, but clients that were disconnected meanwhile stay gone. Measured for keymaps at commit
  `7464fd3` on Ubuntu 24.04 with kernel 6.8: with a trial limit of 128 per connection, seven
  connections were harmless and nine were not. `wl_seat` versions 5, 7 and 9 are affected alike.
- `mpv --vo=wlshm` may hit the limit of 512 pools after a stall of about 11 seconds (extrapolated).
- Slint 1.19 panics when rows of a model go while the elements for them are made, so `bind()`, and
  whatever else can take away a toplevel or a view, must not be called from the `init` of such an
  element, also not through an event handler that runs there. The documentation of `bind()` says so.
  It is Slint's fault to report: [upstream-reports.md](upstream-reports.md), entry 2.

### Not tried

- `ci.yml` as it is now has not been seen to run on GitHub, with its cache or without (section 2,
  "push and see GitHub pass").
- Debian 13, Fedora, Arch Linux and Alpine: no run of the packaged crate without a font on Slint's
  linuxkms backend. (`examples/minimal` without a font ran on linuxkms on the reTerminal and drew no
  text.)

### `Cargo.toml`

- Five direct requirements do not resolve together at their lowest versions. Bounds that would:
  `libc` 0.2.183, `async-io` 2.3.2, `wayland-client` 0.31.10, `wayland-protocols` 0.32.8,
  `wayland-protocols-misc` 0.3.8. For the whole workspace to resolve, `examples/minimal` needs
  those of `libc`, `wayland-client` and `wayland-protocols` too. With them the unit and protocol
  tests of the library passed at those versions (`d999c35`, 2026-12-28).
- `categories` is `["gui"]`; `"os::linux-apis"` and `"rendering"` are other valid slugs (checked
  2026-12-28).

### CI and tests

- `ci.yml` could have `permissions: contents: read` and `persist-credentials: false`, as
  `slint-latest.yml` has.
- CI does not run the protocol tests in a release build. By hand at `18f8187` (2026-12-25,
  rustc 1.100.1): `cargo test --release --test protocol`, three runs, 756 passed each.
- CI neither lints nor tests a 32-bit target. On i686, clippy over the workspace and all targets
  was clean with the change of `2cf4cb8`.
- CI does not run `examples/minimal/tests/random_input.rs` (random input to `ShellSurfaceItem`);
  `cargo test -p minimal` in section 2 does.
- The client that sends random requests found nothing in 16268 seeds with wayland-backend's own
  implementation and 14694 with libwayland-server (`525d441`, 30 minutes each, four processes). It
  reaches neither buffers on the GPU nor rendered frames.
- `target/smoke-test` could be uploaded after a failure.
- When the window is not drawn, `scripts/smoke-test.sh` takes about 90 s after the build to fail: it
  waits that long for the window.
- No scheduled run resolves the dependencies afresh, so nothing notices a broken resolution, an
  advisory, a yanked version or a higher minimum Rust version. Nor does any check build with Skia
  from a fresh resolution.
- A protocol test can fail now and then, more likely on a loaded machine: run it again.
- The unit tests of the library passed on the reTerminal (V3D 4.2, Mesa 25.0.7-2+rpt3, 64-bit
  release builds) with the change of `24408ee`, built on `d1893a1`: 409 without features and 424
  with `bind-wayland-display`, none failed, one ignored in each. At `145ff82` they passed there as
  32-bit ARM programs (release builds, Debian trixie armhf with Mesa 25.0.7, a 64-bit kernel) on
  V3D and with software rendering: 436 without the feature and 451 with it, one ignored. The five
  NV12 pixel tests that failed with software rendering at `88e9d8e` are among them.
- Protocol tests can fail on that board because of the tests themselves (`145ff82`, 32-bit release
  builds, three full runs each with and without `bind-wayland-display`: two or three failures a
  run). Not fixed:
  - `hostile_fifo_limits_commits_that_wait_for_a_barrier` and `..._made_by_changing_the_mode` get
    `ECONNRESET` instead of the protocol error, as libwayland-client 1.23 and later lose the error
    they have just read. Debian trixie has 1.23, and 64-bit programs fail alike.
  - `hostile_piles_offers_that_are_gone_do_not_count` fails every time it runs right after
    `offers_that_are_kept`, whose client still holds thousands of pipes, and
    `hostile_piles_selections_with_many_objects` failed in 2 of 6 runs for the same reason.
    `eece262` has since changed how the latter measures time; it was not run on the board again.
  - `late_faults_many_subsurfaces_destroyed` allows a fixed 100 ms, which a loaded board does not
    keep (3 of 3 full runs without the feature, none with it).
  - The unit test `a_file_that_is_cut_short_ends_its_client` failed once at `b9ab86a`, most likely
    as the fifo tests do; not reproduced.
- AddressSanitizer found no memory error at `1c8de48` on Mesa's llvmpipe: the unit tests with and
  without `bind-wayland-display`, `rendered_frames`, `second_window`, the tests with real dmabufs
  and ten minutes of `random_gpu` (seeds 130000000 to 130002678). No real driver took part, and it
  does not find reads of uninitialised memory. With leak detection on, the unit tests, which now take
  their compositor down as `Drop for Inner` does (`ce0f27c`), all pass, and what is left is 1056 bytes
  of a test's wayland-client and, with the feature, the timer of wayland-backend, which is suppressed.
- The end of `cursor_follows_the_client` (`examples/minimal/tests/client_cursor.rs`) waits only
  100 ms before it checks that the cursor did not change. *Holds up: no* (on a stalled machine it
  can pass wrongly, but it does not fail wrongly).
- Stopping `scripts/smoke-test.sh` alone while it builds leaves `cargo` running.
- CI builds with stable Rust only, so nothing checks `rust-version` (1.96).
- Mutation runs found changes to the library that no test notices.

### Rare faults and later work

- `Compositor::new()` returns an error when the two threads of async-io and smithay cannot be
  started, but panics if others take the last threads between its check and their start.
- Memory for a shared memory pool is only tried when the pool is created or resized. If it runs out
  later, as it can with strict overcommit, a client that then makes its file smaller can still end
  the compositor.
- The library ignores that standard error cannot be written, but wayland-backend's own server, with
  `WAYLAND_DEBUG` set, prints with `eprint!`, which panics then, for instance on a pipe whose reader
  is gone.
- There is no limit on connections per program.
- A pool that its client shrank is reported as `RefusalReason::TooLarge`; a reason of its own would
  be new API.
- The cost of an event grows with the number of windows, at most about 35 microseconds with twenty.
- With Skia drawing in software, or on wgpu without Slint's `unstable-wgpu` features,
  `gpu_buffers_unavailable_reason()` says "Slint has not told of rendering with OpenGL yet" also
  while it renders.
- `WaylandCompositor.pointer-button` passes a negative button on as a large number, as documented
  ([Q14](api-review.md#q14-raw-input-in-the-global)).
- The examples in the crate's documentation are marked `ignore`, so doc tests check nothing.
- An application that installs a `SIGBUS` handler after a client's first shared memory buffer
  removes smithay's protection against shrunk pools. So does a handler that was installed before and
  repairs a fault of the application's own (measured): at such a fault after that first buffer,
  smithay 0.7.0 puts the handler back for good, and the next client that shrinks its pool ends the
  compositor.
- The times of events are milliseconds in 32 bits (`State::time()`), which wrap after 49.7 days, as
  the protocol allows. The protocol tests, with the clock started shortly before the wrap in a
  scratch build (`3667c2a`, x86_64, debug builds), showed no harm to the compositor. No real toolkit
  was tried across the wrap.

### Upstream

[upstream-reports.md](upstream-reports.md) has faults of other projects with programs that show
them. It was written later than what follows and does not repeat it.

Drafts of issue texts for smithay and Slint were written by an agent. They are in the report of
that agent's task, not in this repository. smithay asks people not to use generative AI for the
text of issues (its `AI.md`): take the smithay drafts as facts to check and rewrite in your own
words, not to paste. smithay's main branch fixes much of what this crate works around, unreleased,
so keep the workarounds for 0.7.x.

A point for wayland-rs that no draft covers, for you to check and post: wayland-backend 0.3.17's own
server (`src/rs/server_impl/client.rs`, `next_request()`) takes a message whose stated length has
arrived, but whose arguments are missing from it, as incomplete and waits for more. Such a client
gets no more answers instead of being disconnected, and so does one whose request lacks its file
descriptor. Other clients are served, so this crate needs no change.
