#!/bin/sh
# Runs cargo for aarch64-unknown-linux-gnu in a container that has the cross toolchain and
# the libraries of the target:
#
#   cross/cargo.sh build --release -p launcher --features backend-linuxkms-noseat,renderer-skia
#
# The result is in target/cross/aarch64-unknown-linux-gnu/. Set CROSS_WORKDIR to build
# another workspace (a checkout of Slint, for its demos) into the same place.
set -e
repo=$(cd "$(dirname "$0")/.." && pwd)
workdir=${CROSS_WORKDIR:-$repo}

# The image keeps the Rust it was built with, so its name has the minimum Rust version and a
# checksum of the Dockerfile: it is built again when either changes.
rust=$(sed -n 's/^rust-version = "\(.*\)"$/\1/p' "$repo/Cargo.toml")
if [ -z "$rust" ]; then
    echo "cross/cargo.sh: no rust-version found in $repo/Cargo.toml" >&2
    exit 1
fi
image=slint-wayland-compositor-cross:rust-$rust-$(cksum <"$repo/cross/Dockerfile" | cut -d' ' -f1)

docker image inspect "$image" >/dev/null 2>&1 ||
    docker build --build-arg RUST_MINIMUM="$rust" -t "$image" "$repo/cross"

# Downloaded crates are kept between runs, next to the build results.
mkdir -p "$repo/target/cross/cargo-home"
# The arguments of docker are put in front of those of cargo, which keeps paths with spaces whole.
set -- "$image" cargo "$@"
[ "$workdir" = "$repo" ] || set -- -v "$workdir:$workdir" "$@"
exec docker run --rm --user "$(id -u):$(id -g)" -v "$repo:$repo" -w "$workdir" \
    -e CARGO_HOME="$repo/target/cross/cargo-home" -e HOME="$repo/target/cross/cargo-home" \
    -e CARGO_TARGET_DIR="$repo/target/cross" \
    -e PATH=/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    "$@"
