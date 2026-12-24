# Publishing 0.1.0

A checklist for the owner. **First draft**: what is marked *To be confirmed on the final tree*
depends on work that was not merged when this was written.

## 1. Before publishing

- [ ] Decide on [the API review](api-review.md). After publishing, a breaking change means 0.2.0.
- [ ] The repository is public and `main` is pushed: the links in `README.md`, which is also the
      page on crates.io, point there.
- [ ] CI is green on the commit to publish (Actions tab, workflow "CI").
      *To be confirmed on the final tree*: that CI runs `scripts/smoke-test.sh`, which it did not
      when this was written.
- [ ] Run locally, once the lock file update of section 2 is committed. Rust 1.95 or newer
      (*To be confirmed on the final tree*). Debian packages: those of the "System libraries" step in
      [`ci.yml`](../.github/workflows/ci.yml), a C compiler and `pkg-config`, plus what the
      scripts name at their top.

```sh
cargo build --workspace
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --lib
cargo test --test protocol
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p slint-wayland-compositor
cargo package -p slint-wayland-compositor      # no "warning:" lines
scripts/check-package.sh
scripts/smoke-test.sh
```

## 2. The lock file

`Cargo.lock` ships in the package, and `cargo package` warns about five yanked versions in it.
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
all pass, push and wait for CI:

```sh
git push origin main
```

- The `bindgen` commands print no "Updating" line but are needed: the updates before them move
  bindgen to `syn` 2, which does not compile with `prettyplease` 0.3.
- Do not update `owned_ttf_parser` alone: `ab_glyph` 0.2.32 stays and does not compile with it.

*To be confirmed on the final tree*: the list of yanked and affected versions.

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

- [ ] <https://docs.rs/crate/slint-wayland-compositor/0.1.0/builds> shows a successful build, and
      <https://docs.rs/slint-wayland-compositor/0.1.0> has the documentation.
- [ ] <https://crates.io/crates/slint-wayland-compositor>: the README, its links, keywords and
      category look right.
- [ ] Start the weekly job once by hand (Actions tab, "Newest Slint", "Run workflow", or the
      command below). Its schedule only works on the default branch.

```sh
gh workflow run slint-latest.yml --ref main
```

- [ ] `README.md` has no instructions that depend on the crate by path, so there are none to
      replace (*To be confirmed on the final tree*). It does not say how to add the dependency
      either; `cargo add slint-wayland-compositor` works from now on.

## 5. Open points

Yours to decide. None of them is decided by publishing this list.

- The Slint requirement: `"1.19"` (also allows 1.20 and later, which may break the
  `experimental-module-builds` feature) or `"~1.19"` (1.19.x only, a new release of this crate for
  every Slint minor release).
- `rust-version = "1.95"` has to be raised along with the Slint requirement, and CI does not test
  it. *To be confirmed on the final tree*: the value a freshly resolved build needs.
- A behaviour bug left alone because API and behaviour were frozen: `pointer-button` passes a
  negative button on as a large number (Q14 of the review). The other one noted there,
  `set_item_position()` keeping the position of an unknown id (Q13), is fixed.
- Slint's royalty-free licence does not cover embedded systems, while the README reports results
  on boards. Should it name the licence choices? See <https://slint.dev/pricing>.
- Nothing checks for security advisories or yanked dependencies on a schedule.
- `README.md` names a date and the newest Slint version of that date (1.19.1, 2026-12-23): update
  or drop it. *To be confirmed on the final tree*.
- `categories` is `["gui"]`. `"os::linux-apis"` and `"rendering"` are other valid slugs that
  could be argued for.
