#!/bin/sh
# Checks that a crate outside of this workspace can use the packaged crate: packages the
# library, builds the documentation of the unpacked package, then generates a small crate
# that imports "@wayland_compositor", builds it and starts it on an Xvfb of its own.
#
#   scripts/check-package.sh
#   scripts/check-package.sh --allow-dirty   with uncommitted changes
#
# Arguments go to `cargo package`. Needs what building the library needs, Xvfb, and the
# X11 libraries winit loads at run time (Debian: xvfb libxkbcommon-x11-0 libx11-xcb1
# libxcursor1 libxi6).
#
# The package is unpacked and the consumer generated in a directory below TMPDIR, which is
# removed again. TMPDIR must not be inside of a cargo workspace, this repository included.
# Build output stays in target/check-package for the next run.
set -e
repo=$(cd "$(dirname "$0")/.." && pwd)
target=$repo/target/check-package
marker="check-package: consumer started"

work=
xvfb=
app=
cleanup() {
    status=$?
    trap '' INT TERM HUP
    for pid in $app $xvfb; do
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    done
    if [ -n "$work" ]; then
        rm -rf "$work"
    fi
    if [ "$status" != 0 ]; then
        echo "check-package: FAILED" >&2
    fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

fail() {
    echo "check-package: $*" >&2
    exit 1
}

command -v Xvfb >/dev/null || fail "Xvfb is not installed"

work=$(mktemp -d "${TMPDIR:-/tmp}/check-package.XXXXXX")
work=$(cd "$work" && pwd)

# Packages of other versions from earlier runs would be in the way.
rm -f "$target"/package/*.crate
cargo package --manifest-path "$repo/Cargo.toml" --target-dir "$target" \
    -p slint-wayland-compositor --no-verify "$@"

set -- "$target"/package/*.crate
[ -f "$1" ] || fail "cargo package left no .crate in $target/package"
package=$(basename "$1" .crate)
tar -xzf "$1" -C "$work"

# No debug info and nothing incremental: the result is only run once.
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0

# The consumer depends on the same Slint as the repository: these are its own lines.
dependency() { # <name>
    line=$(sed -n '/^\[workspace\.dependencies\]/,/^\[/p' "$repo/Cargo.toml" | grep "^$1 *=") ||
        fail "no $1 in [workspace.dependencies] of Cargo.toml"
    printf '%s\n' "$line"
}
slint=$(dependency slint)
slint_build=$(dependency slint-build)
case $slint_build in
    *experimental-module-builds*) ;;
    *) fail "slint-build in Cargo.toml lacks the experimental-module-builds feature" ;;
esac

consumer=$work/consumer
mkdir -p "$consumer/src" "$consumer/ui"
# The tested versions of the dependencies, not whatever is newest today.
cp "$repo/Cargo.lock" "$consumer/Cargo.lock"

cat >"$consumer/Cargo.toml" <<EOF
[package]
name = "check-package-consumer"
version = "0.0.0"
edition = "2021"
publish = false

# Not a member of any workspace.
[workspace]

[dependencies]
$slint
slint-wayland-compositor = { path = "../$package" }

[build-dependencies]
$slint_build
EOF

cat >"$consumer/build.rs" <<'EOF'
fn main() {
    slint_build::compile("ui/main.slint").unwrap();
}
EOF

cat >"$consumer/ui/main.slint" <<'EOF'
import { ShellSurfaceItem, WaylandCompositor } from "@wayland_compositor";
export { WaylandCompositor }

export component MainWindow inherits Window {
    for toplevel in WaylandCompositor.toplevels: ShellSurfaceItem {
        toplevel: toplevel;
    }
}
EOF

cat >"$consumer/src/main.rs" <<EOF
slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let ui = MainWindow::new()?;
    let compositor = slint_wayland_compositor::Compositor::new()?;
    compositor.bind(&ui);

    slint::Timer::single_shot(std::time::Duration::ZERO, || {
        println!("$marker");
        slint::quit_event_loop().unwrap();
    });

    ui.run()?;
    Ok(())
}
EOF

# The temporary directory has a new name every time, and so have the artifacts of the two
# crates in it: remove those of earlier runs, which would pile up.
cargo clean --quiet --manifest-path "$consumer/Cargo.toml" --target-dir "$target" \
    -p slint-wayland-compositor -p check-package-consumer

echo "check-package: documenting $package"
RUSTDOCFLAGS="-D warnings" cargo doc --manifest-path "$work/$package/Cargo.toml" \
    --target-dir "$target" --no-deps

echo "check-package: building the consumer"
cargo build --manifest-path "$consumer/Cargo.toml" --target-dir "$target"

echo "check-package: starting the consumer"
mkdir -m 700 "$work/runtime"
# Xvfb picks a free display and writes its number once it accepts clients. The redirections of
# a command in the background are made by its own process: what is read while it starts has to
# be there before.
: >"$work/display"
Xvfb -displayfd 3 -screen 0 800x600x24 -nolisten tcp 3>"$work/display" >"$work/xvfb.log" 2>&1 &
xvfb=$!
tries=0
until [ "$(wc -l <"$work/display")" -ge 1 ]; do
    # The shell has reaped it by now if it is gone, as it does while it waits for sleep.
    if ! kill -0 "$xvfb" 2>/dev/null; then
        status=0
        wait "$xvfb" || status=$?
        # Its process ID is free again: the clean-up must not kill whoever has it then.
        xvfb=
        cat "$work/xvfb.log" >&2
        fail "Xvfb exited with status $status before it was ready"
    fi
    tries=$((tries + 1))
    if [ "$tries" -gt 300 ]; then
        cat "$work/xvfb.log" >&2
        fail "Xvfb was not ready after 30 s"
    fi
    sleep 0.1
done

# In the background and waited for, so that a signal to the script is handled at once.
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u XAUTHORITY \
    DISPLAY=":$(cat "$work/display")" SLINT_BACKEND=winit-software XDG_RUNTIME_DIR="$work/runtime" \
    timeout --kill-after=5 60 "$target/debug/check-package-consumer" >"$work/consumer.log" 2>&1 &
app=$!
status=0
wait "$app" || status=$?
app=
cat "$work/consumer.log"
[ "$status" = 0 ] || fail "the consumer exited with status $status (124: timed out)"
grep -qxF "$marker" "$work/consumer.log" || fail "the consumer did not reach its event loop"

echo "check-package: OK, the consumer of $package built and started"
