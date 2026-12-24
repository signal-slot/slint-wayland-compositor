# Publishing 0.1.0

A checklist for the owner. What it says about the tree was checked at commit `4c719f0` on
2026-12-24. There `cargo fmt`, clippy, the protocol tests (231), the unit tests (13), rustdoc,
`cargo package`, `scripts/check-package.sh` and `scripts/smoke-test.sh` passed, on Rust 1.100.1.

Decide before publishing about the menu that keeps the keyboard, the first of the
[open points](#5-open-points).

## 1. Before publishing

- [ ] Decide on [the API review](api-review.md). After publishing, a breaking change means 0.2.0.
- [ ] The repository is public and `main` is pushed: the links in `README.md`, which is also the
      page on crates.io, point there.
- [ ] The newest run of the workflow "CI" on `main` (Actions tab) is green. Agents have not seen
      a run of the workflows on GitHub.
- [ ] Start the weekly job once by hand (Actions tab, "Newest Slint", "Run workflow", or
      `gh workflow run slint-latest.yml --ref main`) and see it pass.
- [ ] Run locally, once the lock file update of section 2 is committed. Rust 1.96 or newer
      (`rust-version` in `Cargo.toml`). Debian packages: those of the "System libraries" step in
      [`ci.yml`](../.github/workflows/ci.yml), a C compiler and `pkg-config`, plus what the
      scripts name at their top. The protocol tests need more open files than the usual limit of
      1024, with which 5 of them fail.

```sh
ulimit -n 8192
cargo build --workspace
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --lib
cargo test --test protocol
cargo test --lib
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

Tried on 2026-12-24 on a scratch clone, both blocks: `prettyplease` stayed at 0.3.0, clippy with
all features and the protocol tests (231) passed, and `cargo package` printed no warning.

## 3. Publish and tag

Needs a crates.io account with a verified email address and an API token that may publish new
crates (<https://crates.io/settings/tokens>).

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

- **Decide before publishing: an open menu of a client can keep the keyboard.** When the
  application activates another window without a click there (a task bar, a new window that takes
  the focus) or minimizes the only window, what is typed, which can be a password, still goes to
  the menu, where it may be lost, until the menu closes (a click on another client's window does
  that).
  - A click on another window is right since `d3936b3`. The other cases were reproduced at
    `4c719f0`.
  - A fix without API change is connected's commit `8cbe775` (plan #745, item `fix-menu-switch`),
    which was in review and not in this tree. If your tree has `tests/protocol/menu_switch.rs`, it
    is in. With it, a window that opens and takes the focus closes an open menu.
  - The earlier patch of about 26 lines, made for `a83d9f8`, predates `d3936b3`: do not use it.
- A menu stays open when the empty desktop is clicked; closing it may need new API
  ([Q16](api-review.md#q16-closing-a-menu-from-outside-of-the-toplevels)).
- The cursor can change one pointer event late, as Slint applies it on pointer events only.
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
  `wayland-protocols-misc` 0.3.8.
- `scripts/check-package.sh` uses the repository's lock file, so nothing notices when a fresh
  resolution breaks; there is no recurring check for advisories or yanked versions, and no CI job
  for the minimum Rust version (1.96 is what resolution gave on 2026-12-24).

### API and package

- The decisions of [the API review](api-review.md#decisions-worth-making-before-publishing). After
  publishing, a breaking change means 0.2.0.
- `categories` is `["gui"]`; `"os::linux-apis"` and `"rendering"` are other valid slugs.

### Scripts, CI and tests

- `scripts/slint-demos.sh` splits extra cargo arguments at spaces, and `cross/cargo.sh` breaks on
  repository or `CROSS_WORKDIR` paths with spaces.
- `scripts/slint-demos.sh --cross` fails with a relative `SLINT_DIR`, and a `SLINT_REF` that names
  a branch fails on the second run, one that names a commit on the first.
- `ci.yml`, unlike `slint-latest.yml`, restricts neither `permissions` nor `persist-credentials`;
  `slint-latest.yml` installs `clippy` and `rustfmt` without using them.
- `ci.yml` does not name `libegl1`, which the smoke test loads where it is there (it passes without),
  and the comment at the top of `scripts/smoke-test.sh` names neither EGL nor the X11 libraries.
- Stopping `scripts/smoke-test.sh` alone while it builds leaves `cargo` running.
- The examples in the crate's documentation are marked `ignore`, so the doc tests check nothing,
  and CI does not run `cargo test --lib`.
