# Publishing 0.1.0

A checklist for the owner. What it says about the tree was checked at commit `934fc60` on
2026-12-25, on Rust 1.100.1. All commands of step 2 passed there, and with the lock file update of
step 1 `cargo package --no-verify` printed no warning.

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
cargo test --test protocol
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
  on 2026-12-24).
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

- **The API review**, [docs/api-review.md](api-review.md#decisions-worth-making-before-publishing):
  its seven main decisions; the rename of `stacking` ([Q9](api-review.md#q9-stacking-that-cannot-be-taken-back))
  and the type of `pid` ([Q12](api-review.md#q12-starting-programs)), which it wants done before
  0.1.0; and [Q20](api-review.md#q20-a-toplevel-whose-buffer-is-refused), what happens to a window
  whose buffer is refused. For [Q2](api-review.md#q2-bind-and-set_event_handler) you also have to decide what
  a later handler learns about existing windows: another `bind()` now shows them all, and the first
  handler gets what is current, but a handler that replaces one is not told.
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
  ([Q5](api-review.md#q5-the-module-ui)).
- **The Slint requirement:** `"1.19"` (also allows 1.20 and later, which may break
  `experimental-module-builds`) or `"~1.19"` (for `slint`, `slint-build` and
  `i-slint-backend-testing`; `scripts/test-latest-slint.sh` then fails on purpose once 1.20 is
  out). Slint's development branch (1.20.0, commit `8c40384`) passed unchanged on 2026-12-24 with
  an earlier commit of this repository. It moves Slint's own licence option from Software License
  3.0 to 4.0.
- **Licence note:** Slint's royalty-free licence does not permit distributing an application that
  exposes Slint's APIs. `README.md` does not mention this, although it matters to who builds a
  compositor whose users can extend it with `.slint` code.
- **Category:** `categories` is `["gui"]`; `"os::linux-apis"` and `"rendering"` are other valid
  slugs.

## 3. Known faults and open points

None of these blocks publishing unless you say so.

### Faults

- One program can stall or use up the compositor: the limits are per connection, the number of
  connections is not limited, and a client that keeps making and releasing objects takes the event
  loop's time. No fix is prepared.
- A menu stays open and keeps the keys when the user clicks the empty desktop, a title bar or a
  task bar. `README.md` has a workaround; a diff adding `dismiss_popups()` is in the report of plan
  #745, item `popup-dismiss` ([Q16](api-review.md#q16-closing-a-menu-from-outside-of-the-toplevels)),
  and can also come in 0.1.x.
- A client that has the pointer and was clicked into since it came can still take the keys with a
  new menu although another window is active. No fix is prepared.
- A key can keep repeating in the client if Shift or AltGr turns it into a dead key while it is
  held. No fix is prepared.
- Characters that the clients' keymap (a US layout unless `XKB_DEFAULT_LAYOUT` and its neighbours
  say otherwise) has no key for are dropped, as `README.md` says.
- Several clients that are pasted from while they do not read can together reach the system's limit
  on file descriptors in flight (often 1024 per user), which the limit per client does not prevent.
- `mpv --vo=wlshm` makes new shared memory pools while the compositor does not read from it, and
  may be disconnected at the limit of 512 after a stall of about 11 seconds (extrapolated from 220
  pools after 5 seconds, not tried).
- `Compositor::new()` panics, instead of returning an error, when the process cannot start another
  thread (in `async-io`). No fix is prepared.
- With `bind-wayland-display`, a `Compositor::new()` that runs out of file descriptors can panic,
  or make every later one in the process fail. Item `libwayland-descriptors` of plan #745 is working
  on that.
- With Slint's software renderers, `gpu_buffers_unavailable_reason()` says "Slint has not started
  to render" also while it renders. Cosmetic; prepared, not applied:

```diff
--- a/src/state.rs
+++ b/src/state.rs
@@ -540 +540 @@
-            gpu_unavailable: Some("Slint has not started to render".into()),
+            gpu_unavailable: Some("Slint has not started to render, or its renderer does not tell when it does".into()),
```

- `WaylandCompositor.pointer-button` passes a negative button on as a large number. The comment
  says so; it can be fixed without an API change
  ([Q14](api-review.md#q14-raw-input-in-the-global)).

### Dependencies and Slint

- The lowest versions that five direct requirements allow do not resolve together; optional bounds:
  `libc` 0.2.183, `async-io` 2.3.2, `wayland-client` 0.31.10, `wayland-protocols` 0.32.8,
  `wayland-protocols-misc` 0.3.8. They can wait for a 0.1.x.
- A new user gets smithay 0.7.1, `Cargo.lock` has 0.7.0. Neither file has to change: what this
  crate compiles of smithay was found to be the same in both. Optional:
  `cargo update -p smithay --precise 0.7.1`.
- Nothing recurring notices that a fresh resolution broke (the weekly job updates Slint only), an
  advisory or a yanked version, or a higher minimum Rust version.
- Optional, to raise with Slint: generated code ignores a renamed dependency, and "Cannot find
  requested import" does not mention a missing direct dependency (`README.md` covers both). The
  late cursor, which this crate works around, is Slint issue #15233. Drafts for more points, also
  for smithay (whose `AI.md` asks not to post generated text: reword them), are in the report of
  plan #745, item `upstream-texts`.

### Documentation, CI and tests

- The comment on `WaylandToplevel.activated` does not say that `changed` does not fire for a window
  that is active from the start: raise it in `init` too, as `examples/minimal` does.
- The examples in the crate's documentation are marked `ignore`, so the doc tests check nothing.
- `ci.yml`, unlike `slint-latest.yml`, restricts neither `permissions` nor `persist-credentials`;
  `slint-latest.yml` installs `clippy` and `rustfmt` without using them.
- Stopping `scripts/smoke-test.sh` alone while it builds leaves `cargo` running.
