#!/bin/sh
# Checks that a crate outside of this workspace can use the packaged crate: packages the
# library, builds the documentation of the unpacked package, then makes a crate of the
# example in the package's README.md, builds it and starts it on an Xvfb of its own.
#
#   scripts/check-package.sh
#   scripts/check-package.sh --allow-dirty   with uncommitted changes
#
# The crate is four code blocks of the README: the one of toml that begins with
# "# Cargo.toml", the one of slint (ui/main.slint) and those of rust that begin with
# "// build.rs" and "// src/main.rs". Added are only a [package] header and, in place of
# the version of slint-wayland-compositor, the path to the unpacked package. The example
# starts weston-terminal: a script of that name in its PATH stands in, which asks the
# compositor for an answer. The program has to go on running after that. As it does not
# end by itself, a second binary with the same .slint file checks that it can end: it
# leaves the event loop at once and has to exit with status 0.
#
# Arguments go to `cargo package`. Needs what building the library needs, python3, Xvfb and
# the X11 libraries winit loads at run time (Debian: xvfb libxkbcommon-x11-0 libx11-xcb1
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
command -v python3 >/dev/null || fail "python3 is not installed"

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

readme=$work/$package/README.md
[ -f "$readme" ] || fail "the package has no README.md"

# Prints the code block of the README in the given language whose first line begins as
# given, or the block of that language if that is empty. There has to be exactly one.
block() { # <language> [<beginning of the first line>]
    awk -v fence="\`\`\`$1" -v first="$2" '
        !inside && $0 == fence { inside = 1; wanted = first == ""; lines = 0; body = ""; next }
        inside && $0 == "```" { inside = 0; if (wanted) { found++; kept = body }; next }
        inside {
            if (++lines == 1 && index($0, first) == 1) wanted = 1
            body = body $0 "\n"
        }
        END {
            if (found != 1) {
                print found + 0
                exit 1
            }
            printf "%s", kept
        }
    ' "$readme" >"$work/block" || fail "README.md of the package has $(cat "$work/block")" \
        "\`\`\`$1 blocks${2:+ that begin with \"$2\"}, not one"
    cat "$work/block"
}

consumer=$work/consumer
mkdir -p "$consumer/src/bin" "$consumer/ui"
# The tested versions of the dependencies, not whatever is newest today.
cp "$repo/Cargo.lock" "$consumer/Cargo.lock"

block toml '# Cargo.toml' >"$work/dependencies.toml"
block slint >"$consumer/ui/main.slint"
block rust '// build.rs' >"$consumer/build.rs"
block rust '// src/main.rs' >"$consumer/src/main.rs"

version_line='^slint-wayland-compositor *= *"[^"]*" *$'
[ "$(grep -c "$version_line" "$work/dependencies.toml")" = 1 ] ||
    fail "the Cargo.toml block of README.md needs one line like slint-wayland-compositor = \"0.1\""
{
    cat <<EOF
[package]
name = "check-package-consumer"
version = "0.0.0"
edition = "2024"

EOF
    sed "s|$version_line|slint-wayland-compositor = { path = \"../$package\" }|" "$work/dependencies.toml"
} >"$consumer/Cargo.toml"

# The script's own, not of the README: it ends by itself. It expects the MainWindow of the
# README's .slint file.
cat >"$consumer/src/bin/check-package-quit.rs" <<EOF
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

# In place of the terminal the example starts: waits until the compositor has answered a
# wl_display.sync, which it does from the event loop, and says so.
mkdir "$work/bin"
cat >"$work/bin/weston-terminal" <<'EOF'
#!/bin/sh
exec python3 -I - <<'PYTHON'
import os, socket, struct

wayland = socket.socket(socket.AF_UNIX)
wayland.settimeout(60)
wayland.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]))
# Object 1 is wl_display, its request 0 is sync, which here makes the wl_callback 2.
wayland.sendall(struct.pack("=III", 1, 12 << 16, 2))
reply = b""
while len(reply) < 8:
    received = wayland.recv(4096)
    if not received:
        raise SystemExit("weston-terminal stand-in: the compositor closed the connection")
    reply += received
sender, size_and_opcode = struct.unpack("=II", reply[:8])
if sender != 2 or size_and_opcode & 0xFFFF != 0:
    raise SystemExit("weston-terminal stand-in: not the answer to wl_display.sync")
open(os.environ["CHECK_PACKAGE_ANSWERED"], "w").close()
PYTHON
EOF
chmod +x "$work/bin/weston-terminal"

# The temporary directory has a new name every time, and so have the artifacts of the two
# crates in it: remove those of earlier runs, which would pile up.
cargo clean --quiet --manifest-path "$consumer/Cargo.toml" --target-dir "$target" \
    -p slint-wayland-compositor -p check-package-consumer ||
    fail "cargo does not take the Cargo.toml made of the README.md block (errors above)"

echo "check-package: documenting $package"
RUSTDOCFLAGS="-D warnings" cargo doc --manifest-path "$work/$package/Cargo.toml" \
    --target-dir "$target" --no-deps

echo "check-package: building the consumer"
cargo build --manifest-path "$consumer/Cargo.toml" --target-dir "$target" ||
    fail "the example of the package's README.md does not build (errors above): Cargo.toml," \
        "build.rs, ui/main.slint and src/main.rs are its code blocks, src/bin/ is the script's own"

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

# Starts a binary of the consumer on the Xvfb, in the background and to be waited for, so
# that a signal to the script is handled at once.
start() { # <binary> <log>
    env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u XAUTHORITY \
        DISPLAY=":$(cat "$work/display")" SLINT_BACKEND=winit-software XDG_RUNTIME_DIR="$work/runtime" \
        PATH="$work/bin:$PATH" CHECK_PACKAGE_ANSWERED="$work/answered" \
        timeout --kill-after=5 90 "$target/debug/$1" >"$2" 2>&1 &
    app=$!
}

# Ends the script if the README's program is gone.
still_running() { # <when>
    if kill -0 "$app" 2>/dev/null; then
        return
    fi
    status=0
    wait "$app" || status=$?
    app=
    cat "$work/consumer.log" >&2
    fail "the README's program exited with status $status $1"
}

start check-package-consumer "$work/consumer.log"
tries=0
until [ -f "$work/answered" ]; do
    still_running "before the compositor had answered the weston-terminal it starts"
    tries=$((tries + 1))
    if [ "$tries" -gt 600 ]; then
        cat "$work/consumer.log" >&2
        fail "no weston-terminal of the README's program had an answer of its compositor after 60 s"
    fi
    sleep 0.1
done
# Not a wait for anything: how long it is watched to go on running.
sleep 2
still_running "right after the compositor had answered its client"
kill "$app"
wait "$app" 2>/dev/null || true
app=
cat "$work/consumer.log"

start check-package-quit "$work/quit.log"
status=0
wait "$app" || status=$?
app=
cat "$work/quit.log"
[ "$status" = 0 ] || fail "the consumer that quits exited with status $status (124: timed out)"
grep -qxF "$marker" "$work/quit.log" || fail "the consumer that quits did not reach its event loop"

echo "check-package: OK, the example of the README.md of $package built, started and went on running"
