#!/bin/sh
# Shows the window of a client in examples/minimal on a private Xvfb and looks at the pixels.
#
#   scripts/smoke-test.sh
#
# The client is examples/minimal/examples/solid-window.rs: one window of one color, in shared
# memory. The test waits, for 30 s at the most, until that color fills exactly the place where
# ui/main.slint puts the first window: no pixel less, and none anywhere else on the screen. It
# then watches for 2 s more, for a panic in the output and for the compositor or the client to
# end, looks at the pixels once more, and only then passes.
# Slint renders with FemtoVG through GLX on a software rasterizer: this says nothing about
# buffers on the GPU.
#
# Needs what building the library needs, Xvfb with GLX (Mesa's software rasterizer), a font,
# python3, setsid, EGL, and the X11 libraries winit loads at run time (Debian: xvfb
# libgl1-mesa-dri libglx-mesa0 fonts-dejavu-core libegl1 libxkbcommon-x11-0 libx11-xcb1
# libxcursor1 libxi6). The test passes without EGL as well: the compositor then has its
# clients use shared memory.
#
# After a failure, target/smoke-test has a capture of the screen and what the programs
# printed. The output ends with the reason, below those logs.
set -e
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
target=${CARGO_TARGET_DIR:-$repo/target}
results=$repo/target/smoke-test

for program in Xvfb python3 setsid; do
    if ! command -v "$program" >/dev/null; then
        echo "smoke test: $program is not installed" >&2
        exit 1
    fi
done

# The compositor's socket is in the directory the test makes below TMPDIR, and the path of a
# Unix socket can have 107 bytes at the most. XXXXXX is as long as what mktemp puts there.
template=${TMPDIR:-/tmp}/st.XXXXXX
socket=$template/wayland-0
length=$(printf %s "$socket" | wc -c)
if [ "$length" -gt 107 ]; then
    echo "smoke test: TMPDIR is too long: the path of the Wayland socket would have $length bytes," \
        "107 is the most; set TMPDIR to a shorter directory than ${TMPDIR:-/tmp}" >&2
    exit 1
fi

cargo build --target-dir "$target" -p minimal --bin minimal --example solid-window

rm -rf "$results"
work=$(mktemp -d "$template")
xvfb=
minimal=
check=
cleanup() {
    trap '' INT TERM HUP
    if [ -n "$check" ]; then
        kill "$check" 2>/dev/null || true
    fi
    if [ -n "$minimal" ]; then
        # It leads a process group with the client in it. The group does not exist yet when
        # setsid did not get to run.
        kill -KILL "$minimal" 2>/dev/null || true
        kill -KILL "-$minimal" 2>/dev/null || true
    fi
    if [ -n "$xvfb" ]; then
        # Not killed the hard way, for it to remove its lock file and socket.
        kill "$xvfb" 2>/dev/null || true
    fi
    wait 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

fail() { # <message>
    mkdir -p "$results"
    for output in xvfb.log minimal.log check.log screen.png; do
        if [ -f "$work/$output" ]; then
            cp "$work/$output" "$results/"
        fi
    done
    for log in xvfb.log minimal.log; do
        if [ -f "$work/$log" ]; then
            echo "--- $log" >&2
            # Without what SLINT_DEBUG_PERFORMANCE prints every second.
            grep -v '^average frames per second' "$work/$log" >&2 || true
        fi
    done
    echo "--- kept in $results" >&2
    # The reason comes last, for the logs not to push it out of sight.
    if [ -f "$work/check.log" ]; then
        cat "$work/check.log" >&2
    fi
    echo "smoke test FAILED: $1" >&2
    exit 1
}

# Xvfb picks a free display and writes its number once it accepts clients. With -fbdir the
# screen is a file in the format of xwd.
mkdir "$work/screen"
# The redirections of a command in the background are made by its own process: what is read
# while it starts has to be there before.
: >"$work/display"
: >"$work/minimal.log"
Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp -noreset -fbdir "$work/screen" \
    3>"$work/display" >"$work/xvfb.log" 2>&1 &
xvfb=$!
tries=0
while [ "$(wc -l <"$work/display")" -eq 0 ]; do
    tries=$((tries + 1))
    # The shell has reaped it by now if it is gone, as it does while it waits for sleep.
    if ! kill -0 "$xvfb" 2>/dev/null; then
        status=0
        wait "$xvfb" || status=$?
        xvfb=
        fail "Xvfb exited with status $status before it was ready"
    fi
    if [ "$tries" -gt 300 ]; then
        fail "Xvfb was not ready after 30 s"
    fi
    sleep 0.1
done
display=:$(cat "$work/display")

# The compositor gets the command line as it is, so that the path needs no quoting for its
# shell. The renderer is named for Slint not to fall back to another one, and
# SLINT_DEBUG_PERFORMANCE makes it print what it renders with. The client gets all of this
# as well, and WAYLAND_DISPLAY from the compositor. Its end is told in the output.
env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u SLINT_FULLSCREEN \
    DISPLAY="$display" XDG_RUNTIME_DIR="$work" LIBGL_ALWAYS_SOFTWARE=1 \
    SLINT_BACKEND=winit-femtovg SLINT_SCALE_FACTOR=1 SLINT_DEBUG_PERFORMANCE=refresh_lazy,console \
    SMOKE_TEST_CLIENT="$target/debug/examples/solid-window" \
    setsid "$target/debug/minimal" '"$SMOKE_TEST_CLIENT"; echo "client exited with status $?"' >"$work/minimal.log" 2>&1 &
minimal=$!

# In the background, as a shell handles signals during `wait` but not during a command.
python3 -I - "$work/screen/Xvfb_screen0" "$minimal" "$work/minimal.log" "$work/screen.png" 2>"$work/check.log" <<'PYTHON' &
import struct
import sys
import time
import zlib

screen_path, pid, log_path, png_path = sys.argv[1:]

TIMEOUT = 30
# How long things have to stay as they are after the window was first seen.
WATCH = 2
SCREEN = (1280, 800)
# What solid-window draws: its size and color.
WIDTH, HEIGHT = 320, 240
COLOR = (0xFF, 0x00, 0xFF)
# Where ui/main.slint puts the first window, below the 28 px of its title bar. There is no
# window manager that could move the window of the compositor away from 0,0.
LEFT, TOP = 48, 48 + 28
RIGHT, BOTTOM = LEFT + WIDTH - 1, TOP + HEIGHT - 1

INSIDE = [(x, y) for x in (LEFT + 2, RIGHT - 2) for y in (TOP + 2, BOTTOM - 2)]
INSIDE.append((LEFT + WIDTH // 2, TOP + HEIGHT // 2))
OUTSIDE = [(x, y) for x in (LEFT - 2, RIGHT + 2) for y in (TOP + 2, BOTTOM - 2)]
OUTSIDE += [(x, y) for x in (LEFT + 2, RIGHT - 2) for y in (TOP - 2, BOTTOM + 2)]


class Screen:
    """A capture in the format of xwd: a header of 32 bit words, a color map, the pixels."""

    def __init__(self, data):
        for order in "><":
            header = struct.unpack_from(order + "25I", data)
            if header[1] == 7:
                break
        else:
            raise ValueError("not an XWD file of version 7")
        (header_size, _, pixmap_format, _, self.width, self.height, _, byte_order) = header[:8]
        (bits, self.stride, _, *masks) = header[11:17]
        colors = header[19]
        if pixmap_format != 2 or bits not in (24, 32) or not all(masks):
            raise ValueError(f"unexpected XWD format: {header}")
        self.order = "big" if byte_order else "little"
        self.bytes = bits // 8
        # For each of red, green and blue: how far to shift it, and its largest value.
        self.channels = []
        for mask in masks:
            shift = (mask & -mask).bit_length() - 1
            self.channels.append((shift, mask >> shift))
        # An entry of the color map takes 12 bytes.
        self.data = data[header_size + colors * 12 :]
        if len(self.data) < self.stride * self.height:
            raise ValueError("the XWD file is too short")

    def pixel(self, x, y):
        at = y * self.stride + x * self.bytes
        value = int.from_bytes(self.data[at : at + self.bytes], self.order)
        return tuple(((value >> shift) & largest) * 255 // largest for shift, largest in self.channels)

    def write_png(self, path):
        rows = b"".join(
            b"\0" + b"".join(bytes(self.pixel(x, y)) for x in range(self.width)) for y in range(self.height)
        )

        def chunk(kind, content):
            return struct.pack(">I", len(content)) + kind + content + struct.pack(">I", zlib.crc32(kind + content))

        with open(path, "wb") as png:
            png.write(b"\x89PNG\r\n\x1a\n")
            png.write(chunk(b"IHDR", struct.pack(">2I5B", self.width, self.height, 8, 2, 0, 0, 0)))
            png.write(chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def capture():
    with open(screen_path, "rb") as file:
        return Screen(file.read())


def name(color):
    return "#%02x%02x%02x" % color


def wrong_pixels(screen):
    if (screen.width, screen.height) != SCREEN:
        return [f"the screen is {screen.width}x{screen.height}, expected {SCREEN[0]}x{SCREEN[1]}"]
    wrong = []
    for x, y in INSIDE:
        if screen.pixel(x, y) != COLOR:
            wrong.append(f"{x},{y} in the window: expected {name(COLOR)}, found {name(screen.pixel(x, y))}")
    for x, y in OUTSIDE:
        if screen.pixel(x, y) == COLOR:
            wrong.append(f"{x},{y} outside of the window: expected another color than {name(COLOR)}")
    # The samples are 2 px from the edges. Looking at every pixel takes a second, so only now.
    if not wrong:
        count, bounds = colored(screen)
        if count != WIDTH * HEIGHT or bounds != (LEFT, TOP, RIGHT, BOTTOM):
            wrong.append(f"expected exactly the {WIDTH * HEIGHT} pixels of the window in {name(COLOR)}")
    return wrong


def colored(screen):
    """How many pixels of the screen have the color, and the left, top, right and bottom of them."""
    places = [(x, y) for y in range(screen.height) for x in range(screen.width) if screen.pixel(x, y) == COLOR]
    if not places:
        return 0, None
    columns, rows = zip(*places)
    return len(places), (min(columns), min(rows), max(columns), max(rows))


def running():
    try:
        with open(f"/proc/{pid}/stat") as stat:
            # The state follows the name of the program, which is in parentheses.
            return stat.read().rpartition(")")[2].split()[0] not in "ZX"
    except (FileNotFoundError, ProcessLookupError):
        return False


def ended():
    """What has gone wrong that waiting cannot change."""
    # Before looking at the output, for that to be complete when it is not running.
    alive = running()
    lines = output()
    if any("panicked at" in line for line in lines):
        return ["there is a panic in the output"]
    if not alive:
        return ["the compositor is not running anymore"]
    return [line for line in lines if line.startswith("client exited")]


def output():
    with open(log_path, errors="replace") as log:
        return log.read().splitlines()


def fail(found):
    print(f"expected {name(COLOR)} from {LEFT},{TOP} to {RIGHT},{BOTTOM}", file=sys.stderr)
    for problem in found:
        print(f"  {problem}", file=sys.stderr)
    # A compositor that panics is about to end.
    if any("panicked at" in line for line in output()):
        end = time.monotonic() + 2
        while running() and time.monotonic() < end:
            time.sleep(0.1)
    screen = capture()
    # Without the compositor, its window is gone from the screen as well.
    if running():
        count, bounds = colored(screen)
        where = f"the color {name(COLOR)} was not found on the screen"
        if bounds:
            where = "found {} on the screen: {} pixels, from {},{} to {},{}".format(name(COLOR), count, *bounds)
        print(where, file=sys.stderr)
    screen.write_png(png_path)
    sys.exit(1)


deadline = time.monotonic() + TIMEOUT
while True:
    if found := ended():
        fail(found)
    found = wrong_pixels(capture())
    # minimal prints this from a timer after a second: its event loop is still running then.
    if not any(line.startswith("Clients ") for line in output()):
        found.append("the compositor has not told yet which buffers clients can use")
    if not found:
        break
    if time.monotonic() > deadline:
        fail(found + [f"gave up after {TIMEOUT} s"])
    time.sleep(0.1)

end = time.monotonic() + WATCH
while time.monotonic() < end:
    if found := ended():
        fail(found)
    time.sleep(0.1)
found = wrong_pixels(capture())
# Asked after the pixels, as what has ended is the better explanation for them.
if found := ended() or found:
    fail(found)
print(f"{name(COLOR)} fills {LEFT},{TOP} to {RIGHT},{BOTTOM} and nothing else, and still did {WATCH} s later")
PYTHON
check=$!
if ! wait "$check"; then
    check=
    fail "the window of the client is not shown as expected"
fi
check=

grep -E '^Slint: Build config|^Clients ' "$work/minimal.log" || true
echo "smoke test passed"
