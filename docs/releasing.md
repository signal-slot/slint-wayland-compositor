# Publishing 0.1.0

A checklist for the owner, brought up to commit `567ad3a` on 2026-12-26. There
`cargo package -p slint-wayland-compositor`, `scripts/check-package.sh` and `scripts/smoke-test.sh`
passed on Rust 1.100.1; the other commands of step 2 were not repeated for this list.

**A published version cannot be replaced or deleted**, and a breaking change after it means 0.2.0.
Go through [what to decide or do first](#2-before-publishing): it can change the code. What
[can wait](#3-can-wait) comes last.

## 1. Publish and tag

You need a crates.io account with a verified email address and an API token with the `publish-new`
scope (<https://crates.io/settings/tokens>). Trusted Publishing cannot publish the first version.

### Step 1: update the lock file

`Cargo.lock` ships in the package, and `cargo package` warns about five yanked versions in it.
These are all the warnings it prints (`scripts/check-package.sh` prints the same five). The
lock file is as it was, as the agents that prepared this list were not allowed to run
`cargo update` on it:

```text
warning: package `serde_core v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `serde v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `serde_derive v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `owned_ttf_parser v0.25.1` in Cargo.lock is yanked in registry `crates-io`
warning: package `pin-project-lite v0.2.17` in Cargo.lock is yanked in registry `crates-io`
```

Users of the library resolve their own versions, so this is about whoever builds this repository.
The commands below left no warning when one tried them at `530050f`; `Cargo.lock` has not changed
since. Run in this order:

```sh
git switch main && git pull --ff-only
cargo update -p ab_glyph@0.2.32 --precise 0.2.33          # also moves owned_ttf_parser
cargo update -p pin-project-lite@0.2.17 --precise 0.2.19
cargo update -p serde@1.0.229 --precise 1.0.230
cargo update -p serde_json@1.0.154 --precise 1.0.157      # RUSTSEC-2026-0649, -0650, -0659
cargo update -p url@2.5.8 --precise 2.5.9                 # RUSTSEC-2026-0592
cargo update -p bindgen@0.73.2 --precise 0.73.2           # last: brings bindgen back to syn 3
sed -n '/^name = "bindgen"$/,/^]/p' Cargo.lock | grep syn # "syn 3.x", not 2.x
grep -A1 '^name = "prettyplease"$' Cargo.lock             # 0.3.0
git commit -m "Update yanked dependencies in Cargo.lock" Cargo.lock
```

The `bindgen` update prints no "Updating" line but is needed: the others move bindgen to `syn` 2,
which does not compile with `prettyplease` 0.3. Do not update `owned_ttf_parser` alone:
`ab_glyph` 0.2.32 stays and does not compile with it.

### Step 2: check

Rust 1.96 or newer. Debian packages: those of the "System libraries" step in
[`ci.yml`](../.github/workflows/ci.yml), a C compiler and `pkg-config`, plus what the scripts name
at their top. `cargo package` refuses uncommitted changes.

```sh
cargo build --workspace
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --lib
cargo test --test protocol                     # takes several minutes
cargo test -p minimal
cargo test -p launcher
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p slint-wayland-compositor
cargo package -p slint-wayland-compositor      # no "warning:" lines after step 1
scripts/check-package.sh
scripts/smoke-test.sh
```

### Step 3: push and see GitHub pass

```sh
git push origin main
gh workflow run slint-latest.yml --ref main
```

- [ ] The run of "CI" for this commit is green (Actions tab).
- [ ] The run of "Newest Slint" you just started is green.
- [ ] The repository is public: the links in `README.md`, which is also the page on crates.io,
      point there.

### Step 4: two last looks

- The name is free if <https://index.crates.io/sl/in/slint-wayland-compositor> answers 404 (it did
  on 2026-12-25).
- A new release of any dependency can raise the minimum Rust version. Without a lock file, this
  built on 1.96 on 2026-12-25 (Slint 1.19.1, smithay 0.7.1). In a clone that is thrown away:

```sh
git clone https://github.com/signal-slot/slint-wayland-compositor fresh && cd fresh
rm Cargo.lock
rustup toolchain install 1.96
cargo +1.96 build -p slint-wayland-compositor -p minimal
```

### Step 5: publish and tag

In the checkout of step 1, not in `fresh`:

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

### After publishing

- [ ] <https://docs.rs/crate/slint-wayland-compositor/0.1.0/builds> shows a successful build, and
      <https://docs.rs/slint-wayland-compositor/0.1.0> has the documentation.
- [ ] <https://crates.io/crates/slint-wayland-compositor>: the README, its links, keywords and
      category look right.

## 2. Before publishing

The steps above include two things to **do**: update the lock file (step 1) and see CI pass on
GitHub (step 3). CI has never run there with these changes, so wait for a green run of your push.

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

Nobody with a plain `slint = "1.19"` notices. All local checks passed with it at `618fe06`; at
`567ad3a` the library and the workspace still build, with the same `Cargo.lock`. If you take it,
`README.md` has to say that with `default-features = false` one chooses a backend and a renderer
oneself.

### Decide: the public API

- [docs/api-review.md](api-review.md#decisions-worth-making-before-publishing): its seven main
  decisions; the rename of `stacking` ([Q9](api-review.md#q9-stacking-that-cannot-be-taken-back))
  and the type of `pid` ([Q12](api-review.md#q12-starting-programs)), which it wants done before
  0.1.0; and [Q20](api-review.md#q20-a-toplevel-whose-buffer-is-refused), what happens to a window
  whose buffer is refused. For [Q2](api-review.md#q2-bind-and-set_event_handler) you also have to
  decide what a later handler learns about existing windows: `bind()` shows them all and the first
  handler gets what is current, but a handler that replaces one is not told.
- Look once at what gets frozen. Since `9cd222cf8ac9` (the move to Slint 1.19) this was added:
  - `Compositor`: `idle_inhibited`, `set_item_stacking`, `set_stacking_order`, `commit_text`,
    `set_preedit_text`, `delete_surrounding_text`, `add_input_method`, `spawn_input_method`,
    `input_method_connected`, and `impl Debug`.
  - The types `TextInput`, `TextCursor`, `TextInputHints`, `TextInputPurpose` and `DragIcon`, the
    field `Toplevel::input_method`, and of `Event` the variants `IdleInhibitedChanged`,
    `TextInputChanged`, `InputMethodConnectedChanged`, `DragChanged` and `DragMoved`.
  - `TextInput::is_sensitive`, `TextInputPurpose::name`, and `From` impls that make
    `TextInputHints` and `TextInputPurpose` from the protocol's types
    ([Q4](api-review.md#q4-from-for-protocol-types)).
  - `.slint`: the component `DragIcon`, `ShellSurfaceItem.stacking`,
    `WaylandToplevel.input-method`, and in `WaylandCompositor` the properties `idle-inhibited`,
    `input-method-connected`, `text-input-*` and `drag-*` and the callbacks `item-stacked`,
    `commit-text`, `set-preedit-text` and `delete-surrounding-text`.
- **Removed:** the Rust type `ui::ShellSurfaceItem`, with its getters, setters, `on_` and
  `invoke_` methods and `impl slint::Global<ui::ShellSurfaceItem> for ui::WaylandCompositor`.
  `ui::DragIcon` is there instead, as Slint generates such a type only for the last exported
  component. Exporting another one after `DragIcon` would change that again
  ([Q5](api-review.md#q5-the-module-ui)).

### Decide: the Slint requirement

`"1.19"` also allows 1.20 and later, which may break `experimental-module-builds`. If you prefer
`"~1.19"`, `slint-build` and `i-slint-backend-testing` need it too, and the weekly job against the
newest Slint then fails on purpose as soon as there is a 1.20. Slint's development branch (1.20.0,
commit `8c40384`) passed on 2026-12-24 with an earlier commit of this repository.

### Decide: two drag faults

Fixed in a change that was not yet merged at `567ad3a` (`drag-target-gone` of plan #745); delete
this if it has landed.

- A drag that rests on a subsurface or popup which goes away is dropped on what is gone.
- After Escape gave up a drag whose window had closed, other buttons, hovering and scrolling can
  reach no client until the left button is clicked again.

### Do: licences

- `README.md` says what licences Slint is offered under. Slint's development branch moves to
  version 4.0 of its Software License, so check that statement again with the next Slint.
- Slint's royalty-free licence forbids distributing an application that exposes Slint's APIs,
  which matters to a compositor whose users can extend it with `.slint` code. `README.md` does not
  say it: decide whether it should.
- `wayland-protocols-plasma` 0.3.12, a dependency through Slint's winit, ships protocol XML under
  LGPL-2.1 or later. It is not part of this package.

### Do, if you have a board: buffers on the GPU

Textures that were deleted while shown, or used with another window's OpenGL context or after the
display, are fixed, but were tried on Mesa's software renderer only, and no test draws with a real
Slint renderer. To confirm:

- Any board: a client that destroys the buffer it shows keeps its picture, and resizing and
  closing windows many times does not make GPU memory grow.
- STM32MP257F-DK with `bind-wayland-display`: the same for the driver's own buffers; the launcher
  exits cleanly on linuxkms, best under a memory checker; and about 270 starts of full-size
  clients no longer use up the buffers.

## 3. Can wait

Nothing here has to be decided or done before publishing.

### Known faults that stay

`README.md` ("What does not") has these: touchpad scrolling moves a quarter as far as it should;
dialogs are not tied to their windows (`set_parent` needs new API); a menu stays open after a click
on the desktop (`dismiss_popups()`,
[Q16](api-review.md#q16-closing-a-menu-from-outside-of-the-toplevels)); a drag passes over clients
with less than version 3 of `wl_data_device_manager`; there is no pointer lock although browsers
claim it; characters without a key in the clients' keymap are lost.

It does not have these:

- Tabs cannot be pulled out of Chrome into a new window (no `xdg_toplevel_drag_v1`).
- VLC 3.0 and `mpv --vo=gpu` can crash by their own or libva's fault, and `cvlc` shows no window.
  `mpv --vo=wlshm` and `vlc --no-qt-video-autoresize --vout=wl_shm` worked.
- A client that does not read is still ended by many keys, buttons or focus changes. Only a larger
  socket buffer would help, which takes a dependency on `wayland-server`.
- A client that has the pointer and was clicked into since it came can take the keys with a new
  menu although another window is active.
- Drags: programs with version 1 or 2 of `wl_data_device_manager` cannot drag to other programs
  either; a drag whose window unmaps, released where no window is, stays on until the next click;
  smithay sends a `leave` or `drop` to some clients the drag never entered; the dragged icon is
  drawn over the cursor; non-ASCII text from Qt 6.4 arrives garbled in GTK (Qt's fault).
- A client that sends requests without a break keeps others from being served.
- A key can keep repeating if Shift or AltGr turns it into a dead key while it is held.
- fcitx5 and phosh-osk-stub do not become the input method without virtual-keyboard. Do not add
  that global on its own.
- GTK 4.14 draws blurred cursors on a scaled output, as xdg-output is not offered.
- Several clients that are pasted from while they do not read can together reach the system's
  limit of file descriptors in flight; `mpv --vo=wlshm` may hit the limit of 512 pools after a
  stall of about 11 seconds (extrapolated).

### Started programs

Adding to these later breaks nobody; changing what programs inherit does change behaviour.

- Whether they go on getting the application's `DISPLAY` and `SLINT_*`.
- Whether they get a process group of their own: today `kill 0` in a shell command signals the
  compositor too, but Ctrl+C in the terminal reaches them.
- A way to start a program from a `std::process::Command`.

### `Cargo.toml`

- Five direct requirements do not resolve together at their lowest versions. Bounds that would:
  `libc` 0.2.183, `async-io` 2.3.2, `wayland-client` 0.31.10, `wayland-protocols` 0.32.8,
  `wayland-protocols-misc` 0.3.8.
- `categories` is `["gui"]`; `"os::linux-apis"` and `"rendering"` are other valid slugs.

### CI and tests

- `ci.yml` could have `permissions: contents: read` and `persist-credentials: false`, as
  `slint-latest.yml` has.
- CI does not run the protocol tests with `--all-features` (so not with `bind-wayland-display`).
- `target/smoke-test` could be uploaded after a failure.
- No scheduled run resolves the dependencies afresh, so nothing notices a broken resolution, an
  advisory, a yanked version or a higher minimum Rust version.
- A protocol test can fail on a loaded machine (`text_input_old_tells_about_the_text_field` did
  once): run it again.
- Stopping `scripts/smoke-test.sh` alone while it builds leaves `cargo` running.
- Mutation runs found changes to the library that no test notices.

### Rare faults and later work

- `Compositor::new()` panics when no thread can be made (`async-io`).
- There is no limit on connections per program.
- A pool that its client shrank is reported as `RefusalReason::TooLarge`; a reason of its own would
  be new API.
- The cost of an event grows with the number of windows, at most about 35 microseconds with twenty.
- With Slint's software renderers, `gpu_buffers_unavailable_reason()` says "Slint has not started
  to render" also while it renders (the text is in `src/state.rs`).
- A second window got no dmabufs on Mesa's software renderer; nobody looked why.
- `WaylandCompositor.pointer-button` passes a negative button on as a large number, as documented
  ([Q14](api-review.md#q14-raw-input-in-the-global)).
- The comment on `WaylandToplevel.activated` does not say that `changed` does not fire for a window
  that is active from the start.
- The examples in the crate's documentation are marked `ignore`, so doc tests check nothing.
- An application that installs a `SIGBUS` handler after a client's first buffer removes smithay's
  protection against shrunk pools.

### Upstream

Drafts for smithay and Slint are in the report of `upstream-texts`. smithay asks people not to use
generative AI for the text of issues (its `AI.md`): take the smithay drafts as facts to check and
rewrite in your own words, not to paste. smithay's main branch fixes much of what this crate works
around, unreleased, so keep the workarounds for 0.7.x.
