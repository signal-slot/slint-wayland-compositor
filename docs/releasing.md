# Publishing 0.1.0

A checklist for the owner. What it says about the tree was checked at commit `1b5af10` on
2026-12-24. There `cargo fmt`, clippy, the protocol tests (320), the unit tests (23), the item
tests (19), rustdoc, `cargo package`, `scripts/check-package.sh` and `scripts/smoke-test.sh`
passed, on Rust 1.100.1. The public API, the open points and the warnings of `cargo package` were
checked again at `b4642c0`.

## 1. Before publishing

- [ ] Decide on [the API review](api-review.md). After publishing, a breaking change means 0.2.0.
- [ ] The repository is public and `main` is pushed: the links in `README.md`, which is also the
      page on crates.io, point there.
- [ ] The newest run of the workflow "CI" on `main` (Actions tab) is green. On 2026-12-24 it was
      for `aa05e03` (run 351); later runs had not finished. "Newest Slint" has never run.
- [ ] Start the weekly job once by hand (Actions tab, "Newest Slint", "Run workflow", or
      `gh workflow run slint-latest.yml --ref main`) and see it pass.
- [ ] `README.md`, under "What does not", is out of date in two places: buffers of a driver's own
      protocol are freed since `b9ff751` (not tried on a board), and an open menu no longer keeps
      the keyboard when the application activates another window or minimizes its window
      (`eed9382`).
- [ ] Run locally, once the lock file update of section 2 is committed. Rust 1.96 or newer
      (`rust-version` in `Cargo.toml`). Debian packages: those of the "System libraries" step in
      [`ci.yml`](../.github/workflows/ci.yml), a C compiler and `pkg-config`, plus what the
      scripts name at their top.

```sh
cargo build --workspace
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --lib
cargo test --test protocol
cargo test -p minimal                          # the item tests, which CI does not run
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p slint-wayland-compositor
cargo package -p slint-wayland-compositor      # no "warning:" lines
scripts/check-package.sh
scripts/smoke-test.sh
```

## 2. The lock file

`Cargo.lock` ships in the package, and `cargo package` warns about five yanked versions in it.
These are all the warnings it printed, word for word (`scripts/check-package.sh` shows the same
five, in another order):

```text
warning: package `pin-project-lite v0.2.17` in Cargo.lock is yanked in registry `crates-io`
  |
  = help: consider updating to a version that is not yanked
warning: package `serde v1.0.229` in Cargo.lock is yanked in registry `crates-io`
  |
  = help: consider updating to a version that is not yanked
warning: package `serde_core v1.0.229` in Cargo.lock is yanked in registry `crates-io`
  |
  = help: consider updating to a version that is not yanked
warning: package `serde_derive v1.0.229` in Cargo.lock is yanked in registry `crates-io`
  |
  = help: consider updating to a version that is not yanked
warning: package `owned_ttf_parser v0.25.1` in Cargo.lock is yanked in registry `crates-io`
  |
  = help: consider updating to a version that is not yanked
```

Users of the library resolve their own versions: this is about the warnings and about whoever
builds this repository. Run in this order:

```sh
cargo update -p ab_glyph@0.2.32 --precise 0.2.33          # also moves owned_ttf_parser
cargo update -p pin-project-lite@0.2.17 --precise 0.2.19
cargo update -p serde@1.0.229 --precise 1.0.230
cargo update -p bindgen@0.73.2 --precise 0.73.2
```

Optional, for the advisories the dependency audit reported: RUSTSEC-2026-0649, -0650 and -0659
(`serde_json` 1.0.154) and RUSTSEC-2026-0592 (`url` 2.5.8):

```sh
cargo update -p serde_json@1.0.154 --precise 1.0.157
cargo update -p url@2.5.8 --precise 2.5.9
cargo update -p bindgen@0.73.2 --precise 0.73.2
```

Then check, and commit before running anything else: `cargo package`, and with it
`scripts/check-package.sh`, refuses uncommitted changes.

```sh
sed -n '/^name = "bindgen"$/,/^]/p' Cargo.lock | grep syn          # "syn 3.x", not 2.x
grep -A1 '^name = "prettyplease"$' Cargo.lock                      # 0.3.0
git commit -m "Update yanked dependencies in Cargo.lock" Cargo.lock
```

Now run the commands of section 1. If one fails, fix it and commit before running them again. When
all pass, push, then do the two checks of section 1 on GitHub:

```sh
git push origin main
```

- The `bindgen` commands print no "Updating" line but are needed: the updates before them move
  bindgen to `syn` 2, which does not compile with `prettyplease` 0.3.
- Do not update `owned_ttf_parser` alone: `ab_glyph` 0.2.32 stays and does not compile with it.

Tried on 2026-12-24 at `1b5af10` on a scratch clone, both blocks: `prettyplease` stayed at 0.3.0,
clippy with all features, the protocol and the unit tests passed, and `cargo package --no-verify`
printed no warning.

## 3. Publish and tag

Needs a crates.io account with a verified email address and an API token with the `publish-new`
scope (<https://crates.io/settings/tokens>). Trusted Publishing cannot publish the first version.

Just before publishing, look at two things again:

- The name: <https://index.crates.io/sl/in/slint-wayland-compositor> answered 404, that is free,
  on 2026-12-24.
- A fresh build on the minimum Rust version, as a new release of any dependency can raise it. It
  passed on 1.96 on 2026-12-24 (Slint 1.19.1, smithay 0.7.1). In a clone that is thrown away:

```sh
git clone https://github.com/signal-slot/slint-wayland-compositor fresh && cd fresh
rm Cargo.lock
rustup toolchain install 1.96
cargo +1.96 build -p slint-wayland-compositor -p minimal
```

**A published version cannot be replaced or deleted.** It can be yanked, which keeps new
projects from picking it; the code stays downloadable and the number stays used.

```sh
git switch main
git pull --ff-only
git status --porcelain                    # prints nothing
published=$(git rev-parse HEAD)           # the commit with the green CI run

cargo login                               # paste the token when asked
cargo publish -p slint-wayland-compositor # packages, builds the package, uploads

git tag -a v0.1.0 -m "slint-wayland-compositor 0.1.0" "$published"
git push origin v0.1.0
```

Should the version have to be withdrawn (`--undo` reverses it):

```sh
cargo yank --version 0.1.0 slint-wayland-compositor
```

## 4. After publishing

- [ ] <https://docs.rs/crate/slint-wayland-compositor/0.1.0/builds> shows a successful build (it
      passed offline in the docs.rs image with nightly 2026-12-22), and
      <https://docs.rs/slint-wayland-compositor/0.1.0> has the documentation.
- [ ] <https://crates.io/crates/slint-wayland-compositor>: the README, its links, keywords and
      category look right.

## 5. Open points

Yours to decide, faults first. Publishing this list decides none of them.

### Faults

- A program can still use up the compositor without limit: the limits are per connection, the
  number of connections is not limited, and a client that keeps making and releasing objects takes
  the event loop's time. No fix is prepared, and the report that found it does not say whether to
  fix it before publishing. The other ways a client could end the compositor or
  make it grow that the checks for hostile requests and long runs found are fixed (`6cbb55c`,
  `f803006`, `9a2f719`, `9c040c6`).
- A client can start a drag with the serial of a press in another client's window, and a second
  `start_drag` with one press makes the UI be told that no drag is going on. A fix is connected's
  plan #745, item `drag-starts`, not in this tree.
- A menu stays open when the empty desktop, a title bar or the task bar entry of its own window
  is clicked. A UI can close it by faking a press that hits nothing; a call for it would be an
  addition, which can also come in 0.1.x
  ([Q16](api-review.md#q16-closing-a-menu-from-outside-of-the-toplevels)).
- A window that only has the pointer over it, not the keyboard, can take the keyboard by opening
  a menu (seen at `674011a`; the check that allows it is unchanged).
- The cursor can change one pointer event late, as Slint applies it on pointer events only.
- With Slint's software renderers, `gpu_buffers_unavailable_reason()` stays "Slint has not started
  to render", which is misleading. Its documentation says so. Cosmetic; not applied:

```diff
--- a/src/state.rs
+++ b/src/state.rs
@@ -393,3 +393,3 @@ impl State {
             importer: None,
-            gpu_unavailable: Some("Slint has not started to render".into()),
+            gpu_unavailable: Some("Slint has not started to render, or its renderer does not tell when it does".into()),
             rendering: false,
```

- `pointer-button` passes a negative button on as a large number
  ([Q14](api-review.md#q14-raw-input-in-the-global)); this can be fixed without an API change.

### Dependencies and Slint

- The Slint requirement: `"1.19"` (also allows 1.20 and later, which may break
  `experimental-module-builds`) or `"~1.19"` (apply it to `slint`, `slint-build` and
  `i-slint-backend-testing`; `scripts/test-latest-slint.sh` then fails on purpose once 1.20 is out).
- Slint's development branch (1.20.0, commit `8c40384`) passed unchanged on 2026-12-24, at an
  earlier commit of this repository, and needs Rust 1.96. It moves Slint's own licence option from
  Software License 3.0 to 4.0.
- A user with an old lock file who adds Slint's `renderer-skia` can get `prettyplease` 0.2 with
  `syn` 3, which does not compile; `cargo update prettyplease --precise 0.3.0` solves it.
- The lowest versions that five direct requirements allow do not resolve together; optional
  bounds: `libc` 0.2.183, `async-io` 2.3.2, `wayland-client` 0.31.10, `wayland-protocols` 0.32.8,
  `wayland-protocols-misc` 0.3.8. They can wait for a 0.1.x.
- A new user gets smithay 0.7.1, `Cargo.lock` has 0.7.0. Neither file has to change: what this
  crate compiles of smithay is the same in both. Optional:
  `cargo update -p smithay --precise 0.7.1`.
- `scripts/check-package.sh` uses the repository's lock file, so nothing notices when a fresh
  resolution breaks (the weekly job updates Slint only, not smithay); there is no recurring check
  for advisories or yanked versions, and no CI job for the minimum Rust version (1.96 is what
  resolution gave on 2026-12-24).
- Optional after publishing: a weekly run for smithay like the one for Slint, as a later 0.7.x
  reaches users without a change here. It was not asked for, and changes to `.github` were kept
  small.
- Optional, to raise with Slint: generated code ignores a renamed dependency, and "Cannot find
  requested import" does not mention a missing direct dependency (`README.md` covers both). The
  late cursor is Slint issue #15233, where you could comment. Drafts for more points, also for
  smithay (whose `AI.md` asks not to post generated text: reword them), are in the report of plan
  #745, item `upstream-texts`.

### API and package

- The decisions of [the API review](api-review.md#decisions-worth-making-before-publishing). After
  publishing, a breaking change means 0.2.0. [Q2](api-review.md#q2-bind-and-set_event_handler)
  needs a decision on what happens to windows that exist already: since `aac0606` another `bind()`
  shows them all, and the first handler gets what is current (`6caf248`), but a later handler, as
  one next to `bind()` would be, is not told. The event of
  [Q8](api-review.md#q8-gpu_buffers_unavailable_reason) reaches applications that call `bind()`
  only together with Q2.
- What gets frozen is the present surface. Since `9cd222c` (the move to Slint 1.19), work on text
  input, input methods, idle inhibition, stacking and drag icons added:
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
- The Rust type `ui::ShellSurfaceItem` is gone and `ui::DragIcon` is there instead: Slint generates
  one only for the last exported component. Exporting another one after `DragIcon` would change
  that again, so decide before publishing
  ([Q5](api-review.md#q5-the-module-ui)).
- The comment on `WaylandToplevel.activated` does not say that `changed` does not fire for a window
  that is active from the start: raise it in `init` too, as `examples/minimal` does.
- `categories` is `["gui"]`; `"os::linux-apis"` and `"rendering"` are other valid slugs.
- Licence: Slint's royalty-free licence does not permit distributing an application that exposes
  Slint's APIs. `README.md` does not mention this, although it matters to who builds a compositor
  whose users can extend it with `.slint` code.

### Scripts, CI and tests

- `ci.yml`, unlike `slint-latest.yml`, restricts neither `permissions` nor `persist-credentials`;
  `slint-latest.yml` installs `clippy` and `rustfmt` without using them.
- Stopping `scripts/smoke-test.sh` alone while it builds leaves `cargo` running.
- The examples in the crate's documentation are marked `ignore`, so the doc tests check nothing
  (they built and ran when copied into a crate of their own, at `2e90b95`).
- CI does not run the item tests (`cargo test -p minimal`).
