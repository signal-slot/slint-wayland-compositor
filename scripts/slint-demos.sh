#!/bin/sh
# Builds the demos and examples of Slint that examples/launcher looks for.
#
#   scripts/slint-demos.sh           for this machine, into target/slint-demos/release
#   scripts/slint-demos.sh --cross   for aarch64 boards, into target/cross/aarch64-unknown-linux-gnu/release
#   scripts/slint-demos.sh --bevy    also the examples that combine Slint and Bevy (--cross comes first)
#
# The Bevy examples take ten minutes and more to build, and 150 to 200 MB each unless stripped.
#
# Put that directory in PATH when starting the launcher. Extra arguments go to cargo, for
# example `--features slint/renderer-skia`.
#
# SLINT_DIR names a checkout of Slint to use. Without it, SLINT_REF (default: the release
# the library is built against) is fetched into target/slint: a tag, a branch or a full commit id.
set -e
repo=$(cd "$(dirname "$0")/.." && pwd)

cross=
if [ "$1" = "--cross" ]; then
    cross=1
    shift
fi
bevy=
if [ "$1" = "--bevy" ]; then
    bevy=1
    shift
fi

slint=${SLINT_DIR:-$repo/target/slint}
if [ -z "$SLINT_DIR" ]; then
    ref=${SLINT_REF:-v1.19.0}
    # Not `git clone --branch`, which takes no commit.
    if [ ! -e "$slint/.git" ]; then
        git init -q "$slint"
        git -C "$slint" remote add origin https://github.com/slint-ui/slint
    fi
    # Also a checkout of another release, from before the library moved on.
    if [ "$(git -C "$slint" describe --tags --exact-match 2>/dev/null)" != "$ref" ]; then
        if git -C "$slint" fetch --depth 1 origin tag "$ref" 2>/dev/null; then
            git -C "$slint" checkout -q "$ref"
        else
            # Not a tag: a branch or a commit.
            git -C "$slint" fetch --depth 1 origin "$ref"
            git -C "$slint" checkout -q FETCH_HEAD
        fi
    fi
fi

# cross/cargo.sh mounts it in a container, which takes absolute paths only.
slint=$(cd "$slint" && pwd)

# In Slint, demos/ and examples/ are workspaces of their own.
# shellcheck disable=SC2086 # $2 and $packages are split on purpose: package names have no spaces.
build() { # <workspace> <packages> [cargo arguments...]
    workspace=$1
    packages=$(printf -- '-p %s ' $2)
    shift 2
    if [ -n "$cross" ]; then
        CROSS_WORKDIR="$slint" "$repo/cross/cargo.sh" build --release \
            --manifest-path "$slint/$workspace/Cargo.toml" $packages "$@"
    else
        cargo build --release --manifest-path "$slint/$workspace/Cargo.toml" \
            --target-dir "$repo/target/slint-demos" $packages "$@"
    fi
}
build demos "printerdemo energy-monitor home-automation usecases" "$@"
build examples "gallery memory slide_puzzle carousel speedometer" "$@"
if [ -n "$bevy" ]; then
    # On its own: built together with the others, cargo gives it their Bevy features, among
    # them a second winit event loop, which it panics about at startup.
    build examples bevy-example "$@"
    build examples "bevy-hosts-slint bevy-hosts-slint-gpu" "$@"
fi
