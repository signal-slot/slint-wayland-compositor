# Publishing 0.1.0

A checklist for the owner, brought up to commit `27bd90d` on 2026-12-25, on Rust 1.100.1. All
commands of step 2 passed there, and with the lock file update of step 1
`cargo package --no-verify` printed no warning.

**A published version cannot be replaced or deleted**, and a breaking change after it means 0.2.0.
Make the [decisions](#2-decide-before-publishing) first: they can change the code.

## 1. Publish and tag

You need a crates.io account with a verified email address and an API token with the `publish-new`
scope (<https://crates.io/settings/tokens>). Trusted Publishing cannot publish the first version.

### Step 1: update the lock file

`Cargo.lock` ships in the package, and `cargo package` warns about five yanked versions in it.
These are all the warnings it prints (`scripts/check-package.sh` prints the same five):

```text
warning: package `serde_core v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `serde v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `serde_derive v1.0.229` in Cargo.lock is yanked in registry `crates-io`
warning: package `owned_ttf_parser v0.25.1` in Cargo.lock is yanked in registry `crates-io`
warning: package `pin-project-lite v0.2.17` in Cargo.lock is yanked in registry `crates-io`
```

Users of the library resolve their own versions, so this is about whoever builds this repository.
Run in this order:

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

## 2. Decide before publishing

"Holds up: yes" means that 0.1.0 should not go out before you have decided.

- **The API review**, [docs/api-review.md](api-review.md#decisions-worth-making-before-publishing):
  its seven main decisions; the rename of `stacking` ([Q9](api-review.md#q9-stacking-that-cannot-be-taken-back))
  and the type of `pid` ([Q12](api-review.md#q12-starting-programs)), which it wants done before
  0.1.0; and [Q20](api-review.md#q20-a-toplevel-whose-buffer-is-refused), what happens to a window
  whose buffer is refused. For [Q2](api-review.md#q2-bind-and-set_event_handler) you also have to
  decide what a later handler learns about existing windows: `bind()` shows them all and the first
  handler gets what is current, but a handler that replaces one is not told. *Holds up: yes.*
- **The surface that gets frozen.** Since `9cd222c` (the move to Slint 1.19), work on text input,
  input methods, idle inhibition, stacking and drag icons added:
  - `Compositor`: `idle_inhibited`, `set_item_stacking`, `set_stacking_order`, `commit_text`,
    `set_preedit_text`, `delete_surrounding_text`, `add_input_method`, `spawn_input_method`,
    `input_method_connected`.
  - The types `TextInput`, `TextCursor`, `TextInputHints`, `TextInputPurpose` and `DragIcon`, the
    field `Toplevel::input_method`, and of `Event` the variants `IdleInhibitedChanged`,
    `TextInputChanged`, `InputMethodConnectedChanged`, `DragChanged` and `DragMoved`.
  - `.slint`: the component `DragIcon`, `ShellSurfaceItem.stacking`,
    `WaylandToplevel.input-method`, and in `WaylandCompositor` the properties `idle-inhibited`,
    `input-method-connected`, `text-input-*` and `drag-*` and the callbacks `item-stacked`,
    `commit-text`, `set-preedit-text` and `delete-surrounding-text`.
  - `impl Debug for Compositor`, `TextInput::is_sensitive`, `TextInputPurpose::name`, and `From`
    impls that make `TextInputHints` and `TextInputPurpose` from the protocol's types
    ([Q4](api-review.md#q4-from-for-protocol-types)).
- **Removed:** the Rust type `ui::ShellSurfaceItem` is gone, with its getters, setters, `on_` and
  `invoke_` methods and `impl slint::Global<ui::ShellSurfaceItem> for ui::WaylandCompositor`.
  `ui::DragIcon` is there instead: Slint generates such a type only for the last exported component.
  Exporting another one after `DragIcon` would change that again
  ([Q5](api-review.md#q5-the-module-ui)). Publishing freezes what is
  listed here. *Holds up: yes, look at it once.*
- **The Slint requirement:** `"1.19"` (also allows 1.20 and later, which may break
  `experimental-module-builds`) or `"~1.19"` (for `slint`, `slint-build` and
  `i-slint-backend-testing`; `scripts/test-latest-slint.sh` then fails on purpose once 1.20 is
  out). Slint's development branch (1.20.0, commit `8c40384`) passed on 2026-12-24 with an earlier
  commit of this repository; it moves Slint's own licence option from Software License 3.0 to 4.0.
  *Holds up: yes.*
- **Closing a client's menu from the desktop needs new API.** A menu stays open and keeps the keys
  when the user clicks the empty desktop, a title bar or a task bar. `README.md` has a workaround;
  the proposed `dismiss_popups()`
  ([Q16](api-review.md#q16-closing-a-menu-from-outside-of-the-toplevels)) can also come in 0.1.x.
  *Holds up: no.*
- **Lowest dependency versions** in `Cargo.toml` could be stated more accurately: those of five
  direct requirements do not resolve together. The bounds that would: `libc` 0.2.183, `async-io`
  2.3.2, `wayland-client` 0.31.10, `wayland-protocols` 0.32.8, `wayland-protocols-misc` 0.3.8.
  *Holds up: no.*
- **Licence note:** Slint's royalty-free licence does not permit distributing an application that
  exposes Slint's APIs. `README.md` does not mention this, although it matters to who builds a
  compositor whose users can extend it with `.slint` code. *Holds up: no.*
- **Category:** `categories` is `["gui"]`; `"os::linux-apis"` and `"rendering"` are other valid
  slugs. *Holds up: no.*

## 3. Known faults and open points

In my judgement none has to hold up publishing; the first is the one to weigh. A name like
`fix-drag-grabs` is an item of plan #745 that had not been merged at the commit above: when it is,
delete the point.

### Drags

- A client can drop what it drags on another client while the button is still down, by asking for a
  move, a resize or a menu during the drag, so data arrives where the user did not drop it
  (`fix-drag-grabs`). *Holds up: your call.*
- A drag whose window or menu closes ends at the next pointer motion, with the button still down,
  and is dropped if a window there accepts it (`fix-drag-grabs`). *Holds up: no.*
- A drag whose window unmaps, released where no window is, stays on until the next click.
  *Holds up: no.*
- Programs with version 1 or 2 of `wl_data_device_manager` take no part in drags with other
  programs, in either direction (smithay; `README.md` does not say it). *Holds up: no.*
- smithay sends a `leave` or `drop` to some clients that the drag never entered. *Holds up: no.*
- The cursor does not show whether a drop would be accepted (`fix-drag-feedback`), and the dragged
  icon is drawn over it. *Holds up: no.*
- Non-ASCII text dragged from Qt 6.4 arrives garbled in GTK; the fault is Qt's. *Holds up: no.*

### Clients

- One program can stall or use up the compositor: connections are not limited, and a client that
  sends requests without a break, or keeps making and releasing objects, takes the event loop's
  time. *Holds up: no, unless you run untrusted programs.*
- A client that does not read is still ended by many keys, buttons or focus changes. *Holds up: no.*
- A client that has the pointer and was clicked into since it came can take the keys with a new
  menu although another window is active. *Holds up: no.*
- A key can keep repeating in the client if Shift or AltGr turns it into a dead key while it is
  held. *Holds up: no.*
- Characters that the clients' keymap has no key for are dropped, as `README.md` says.
  *Holds up: no.*
- Input methods that require the virtual-keyboard protocol, like fcitx5 and phosh-osk-stub, do not
  become the input method; it can be added later. *Holds up: no.*
- Firefox, started maximized, was restored 52 pixels larger each way. *Holds up: no.*
- GTK 4.14 draws blurred cursors on a scaled output, as xdg-output is not offered; it can be added
  later. Without a cursor theme it shows a shifted arrow everywhere, which is GTK's doing.
  *Holds up: no.*
- Several clients that are pasted from while they do not read can together reach the system's limit
  on file descriptors in flight (often 1024 per user). *Holds up: no.*
- `mpv --vo=wlshm` may be disconnected at the limit of 512 shared memory pools after a stall of
  about 11 seconds (extrapolated, not tried). *Holds up: no.*

### Application side

- `Compositor::new()` panics, instead of returning an error, when the process cannot start another
  thread (in `async-io`). *Holds up: no.*
- On 32-bit targets, clients that share very much memory can use up the addresses of the process
  and end the compositor (`shm-32bit`); without it, do not use them with untrusted clients. Tried
  on i686 only. *Holds up: no.*
- With Slint's software renderers, `gpu_buffers_unavailable_reason()` says "Slint has not started
  to render" also while it renders. Prepared, not applied: *Holds up: no.*

```diff
--- a/src/state.rs
+++ b/src/state.rs
@@ -606 +606 @@
-            gpu_unavailable: Some("Slint has not started to render".into()),
+            gpu_unavailable: Some("Slint has not started to render, or its renderer does not tell when it does".into()),
```

- `WaylandCompositor.pointer-button` passes a negative button on as a large number, as its comment
  says ([Q14](api-review.md#q14-raw-input-in-the-global)). *Holds up: no.*

### Documentation, CI and tests

None of these holds up publishing.

- The comment on `WaylandToplevel.activated` does not say that `changed` does not fire for a window
  that is active from the start: raise it in `init` too, as `examples/minimal` does.
- The examples in the crate's documentation are marked `ignore`, so the doc tests check nothing.
- A mutation run found 71 changes to the library that no test noticed; 54 have a test now, and the
  rest are mostly exact limits, memory that is not released and timeouts.
- CI does not test with `bind-wayland-display` (`ci-libwayland`), where one test
  (`late_handler_gets_nothing_of_a_toplevel_that_is_gone`) failed now and then.
- Some protocol tests can fail on a loaded machine (`slow-client-tests`): run them again.
- Stopping `scripts/smoke-test.sh` alone while it builds leaves `cargo` running.
- The documentation of `Compositor` still says that dropping one with a clipboard client connected
  leaves its seat in memory, which `7a2d6d3` set out to fix.
- `ci.yml`, unlike `slint-latest.yml`, restricts neither `permissions` nor `persist-credentials`.
- Nothing recurring notices a broken fresh resolution (the weekly job updates Slint only), an
  advisory, a yanked version or a higher minimum Rust version.
- To raise upstream, optionally: drafts for smithay and Slint are in the report of
  `upstream-texts`; smithay's `AI.md` asks not to post generated text, so reword them.
