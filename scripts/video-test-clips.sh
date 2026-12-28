#!/bin/sh
# Makes video clips with known colors, to play them in the compositor and to compare what is on
# the screen with what it should be.
#
#   scripts/video-test-clips.sh [<directory>]
#
# The clips go into the directory given, or into target/video-test-clips: H.264 Main profile,
# 8 bit 4:2:0 in limited range, 30 fps, 750 frames (25 s), a key frame every 30 frames and no
# B-frames, at 1920x1080, 1280x720, 1280x544 and 640x480. Each is encoded in the matrix that
# Matrix::for_size() in src/gpu_pass.rs picks for its size, BT.709 from 1280 wide or above 576
# high and BT.601 otherwise, and is tagged with it.
#
# A clip shows eight flat patches, those of examples/minimal/examples/nv12-window.rs, and below
# them ten blocks that count the frames in binary from 0, the highest bit left, white for one
# and black for zero. Beside <name>.mp4, <name>.txt has a line for each patch:
#
#   <patch> <x> <y> <red> <green> <blue>
#
# x and y are the center of the patch in pixels of the clip, and the color is what the
# conversion with the clip's matrix should give, from 0 to 255.
#
# Each clip is then read back with ffprobe for its tags and key frames, and its first frame, one
# in the middle of a group of pictures after a seek and the last one are decoded with ffmpeg. At
# the center of each patch, Y, Cb and Cr must be within 2 of those of the color in the list, as
# encoding is lossy, and the blocks must count the number of the frame.
#
# Needs ffmpeg with the encoder libx264, ffprobe and python3.
set -e
repo=$(cd "$(dirname "$0")/.." && pwd)

if [ "$#" -gt 1 ]; then
    echo "usage: $0 [<directory>]" >&2
    exit 2
fi
for program in ffmpeg ffprobe python3; do
    if ! command -v "$program" >/dev/null; then
        echo "video test clips: $program is not installed" >&2
        exit 1
    fi
done
if ! ffmpeg -nostdin -hide_banner -encoders 2>/dev/null | grep -q ' libx264 '; then
    echo "video test clips: ffmpeg has no H.264 encoder libx264" >&2
    exit 1
fi

directory=${1:-$repo/target/video-test-clips}
mkdir -p -- "$directory"

# -I keeps Python from importing what happens to be in the current directory.
exec python3 -I - "$directory" <<'EOF'
import json
import os
import subprocess
import sys

SIZES = [(1920, 1080), (1280, 720), (1280, 544), (640, 480)]
FPS = 30
FRAMES = 25 * FPS
BITS = 10
TOLERANCE = 2
# The first, one that a seek reaches halfway between two key frames, and the last.
CHECKED = [0, 12 * FPS + FPS // 2, FRAMES - 1]

# The patches of nv12-window.rs, row by row, as the RGB that theirs stand for with BT.709.
PATCHES = [
    ("black", (0, 0, 0)),
    ("white", (255, 255, 255)),
    ("grey", (128, 128, 128)),
    ("red", (255, 0, 0)),
    ("green", (0, 255, 0)),
    ("blue", (0, 0, 255)),
    ("light-skin", (216, 158, 121)),
    ("dark-skin", (128, 85, 58)),
]
BACKGROUND = (64, 128, 128)
BLACK = (16, 128, 128)
WHITE = (235, 128, 128)

# Kr and Kb, and what ffmpeg calls the primaries, transfer and matrix of the standard.
MATRICES = {"bt601": (0.299, 0.114, "smpte170m"), "bt709": (0.2126, 0.0722, "bt709")}


def fail(message):
    sys.exit(f"video test clips FAILED: {message}")


def matrix_for(width, height):
    # As Matrix::for_size() in src/gpu_pass.rs.
    return "bt709" if width >= 1280 or height > 576 else "bt601"


def to_ycbcr(color, matrix):
    """Limited range YCbCr, not rounded, of RGB from 0 to 255."""
    kr, kb, _ = MATRICES[matrix]
    r, g, b = (value / 255 for value in color)
    y = kr * r + (1 - kr - kb) * g + kb * b
    return (16 + 219 * y, 128 + 224 * (b - y) / (2 * (1 - kb)), 128 + 224 * (r - y) / (2 * (1 - kr)))


def to_rgb(color, matrix):
    """RGB from 0 to 255 of limited range YCbCr."""
    kr, kb, _ = MATRICES[matrix]
    y = (color[0] - 16) * 255 / 219
    cb, cr = ((value - 128) * 255 / 224 for value in color[1:])
    r = y + 2 * (1 - kr) * cr
    b = y + 2 * (1 - kb) * cb
    g = (y - kr * r - kb * b) / (1 - kr - kb)
    return tuple(round(min(max(value, 0), 255)) for value in (r, g, b))


def even(value):
    return int(value) & ~1


def patch_rect(width, height, index):
    """Four columns and two rows with gaps, in the upper three quarters."""
    column, row = index % 4, index // 4
    x0, y0 = even(width * (1 + 10 * column) / 41), even(height * (1 + 12 * row) / 32)
    return x0, y0, x0 + even(width * 9 / 41), y0 + even(height * 11 / 32)


def bit_rect(width, height, bit):
    """The blocks, well below the patches, with the highest bit left."""
    x0 = even(width * (1 + 3 * (BITS - 1 - bit)) / (3 * BITS + 1))
    return x0, even(height * 13 / 16), x0 + even(width * 2 / (3 * BITS + 1)), even(height * 15 / 16)


def fill(frame, width, height, rect, color):
    """Paints a rectangle with even edges into a yuv420p frame."""
    x0, y0, x1, y1 = rect
    offset = 0
    for plane, value in enumerate(color):
        step = 1 if plane == 0 else 2
        stride = width // step
        row = bytes([value]) * ((x1 - x0) // step)
        for line in range(y0 // step, y1 // step):
            start = offset + line * stride + x0 // step
            frame[start : start + len(row)] = row
        offset += stride * (height // step)


def sample(frame, width, height, x, y):
    chroma = width * height + (y // 2) * (width // 2) + x // 2
    return frame[y * width + x], frame[chroma], frame[chroma + (width // 2) * (height // 2)]


def encode(path, width, height, matrix):
    tag = MATRICES[matrix][2]
    colors = ["-color_range", "tv", "-colorspace", tag, "-color_primaries", tag, "-color_trc", tag]
    command = ["ffmpeg", "-nostdin", "-v", "error", "-y"]
    command += ["-f", "rawvideo", "-pix_fmt", "yuv420p", "-video_size", f"{width}x{height}"]
    command += ["-framerate", str(FPS), *colors, "-i", "pipe:0"]
    command += ["-c:v", "libx264", "-profile:v", "main", "-pix_fmt", "yuv420p", "-crf", "12"]
    command += ["-bf", "0", "-g", str(FPS), "-keyint_min", str(FPS), "-sc_threshold", "0"]
    # The encoder is told as well: it writes these into the stream itself.
    command += ["-x264-params", f"colorprim={tag}:transfer={tag}:colormatrix={tag}:range=tv"]
    command += [*colors, "-movflags", "+faststart", path]

    still = bytearray(width * height * 3 // 2)
    fill(still, width, height, (0, 0, width, height), BACKGROUND)
    for index, (_, color) in enumerate(PATCHES):
        fill(still, width, height, patch_rect(width, height, index), tuple(map(round, to_ycbcr(color, matrix))))

    encoder = subprocess.Popen(command, stdin=subprocess.PIPE)
    try:
        for number in range(FRAMES):
            frame = bytearray(still)
            for bit in range(BITS):
                fill(frame, width, height, bit_rect(width, height, bit), WHITE if number >> bit & 1 else BLACK)
            encoder.stdin.write(frame)
        encoder.stdin.close()
    except BrokenPipeError:
        pass
    if encoder.wait() != 0:
        fail(f"ffmpeg could not encode {path}")


def check_stream(path, width, height, matrix):
    command = ["ffprobe", "-v", "error", "-select_streams", "v:0", "-of", "json"]
    command += ["-show_entries", "stream:packet=flags", path]
    probed = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
    stream = probed["streams"][0]
    tag = MATRICES[matrix][2]
    expected = {
        "codec_name": "h264",
        "profile": "Main",
        "pix_fmt": "yuv420p",
        "width": width,
        "height": height,
        "color_range": "tv",
        "color_space": tag,
        "color_primaries": tag,
        "color_transfer": tag,
        "has_b_frames": 0,
        "r_frame_rate": f"{FPS}/1",
        "nb_frames": str(FRAMES),
    }
    for key, value in expected.items():
        if stream.get(key) != value:
            fail(f"{path}: {key} is {stream.get(key)}, not {value}")
    keys = [number for number, packet in enumerate(probed["packets"]) if "K" in packet["flags"]]
    if keys != list(range(0, FRAMES, FPS)):
        fail(f"{path}: the key frames are {keys}")
    print("  ffprobe: " + " ".join(f"{key}={stream[key]}" for key in expected))


def decode(path, width, height, number):
    command = ["ffmpeg", "-nostdin", "-v", "error"]
    if number:
        # Half a frame early: the first frame from there on is the one.
        command += ["-ss", f"{(number - 0.5) / FPS:.6f}"]
    command += ["-i", path, "-map", "0:v:0", "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "yuv420p", "pipe:1"]
    frame = subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout
    if len(frame) != width * height * 3 // 2:
        fail(f"{path}: frame {number} could not be decoded")
    return frame


def check_frames(path, listing, width, height, matrix):
    with open(listing) as file:
        patches = [line.split() for line in file]
    if [patch[0] for patch in patches] != [name for name, _ in PATCHES]:
        fail(f"{listing} does not list the patches")
    wrong = []
    for number in CHECKED:
        frame = decode(path, width, height, number)
        counted = sum(
            1 << bit
            for bit in range(BITS)
            for x0, y0, x1, y1 in [bit_rect(width, height, bit)]
            if sample(frame, width, height, (x0 + x1) // 2, (y0 + y1) // 2)[0] > 126
        )
        if counted != number:
            wrong.append(f"the blocks of frame {number} count {counted}")
        print(f"  frame {number}, blocks count {counted}:")
        print("    patch       center      expected RGB  as YCbCr     decoded YCbCr  as RGB")
        for name, *values in patches:
            x, y, *color = map(int, values)
            expected = to_ycbcr(color, matrix)
            decoded = sample(frame, width, height, x, y)
            shown = lambda values: " ".join(f"{value:3.0f}" for value in values)
            print(
                f"    {name:11} {x:4},{y:<4}   {shown(color)}   {shown(expected)}  "
                f"{shown(decoded)}    {shown(to_rgb(decoded, matrix))}"
            )
            if any(abs(got - meant) > TOLERANCE for got, meant in zip(decoded, expected)):
                wrong.append(f"{name} of frame {number} is YCbCr {shown(decoded)}, not {shown(expected)}")
    if wrong:
        fail(f"{path}:\n  " + "\n  ".join(wrong))


directory = sys.argv[1]
for width, height in SIZES:
    matrix = matrix_for(width, height)
    base = os.path.join(directory, f"{width}x{height}-{matrix}")
    path, listing = base + ".mp4", base + ".txt"
    print(path, flush=True)
    encode(path, width, height, matrix)
    with open(listing, "w") as file:
        for index, (name, color) in enumerate(PATCHES):
            x0, y0, x1, y1 = patch_rect(width, height, index)
            # What the rounded YCbCr of the clip gives, not the color it was made from.
            shown = to_rgb(tuple(map(round, to_ycbcr(color, matrix))), matrix)
            print(name, (x0 + x1) // 2, (y0 + y1) // 2, *shown, file=file)
    check_stream(path, width, height, matrix)
    check_frames(path, listing, width, height, matrix)
print(f"video test clips: passed, in {directory}")
EOF
