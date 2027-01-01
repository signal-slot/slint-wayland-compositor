#!/bin/sh
# Builds the workspace and runs, against the newest published Slint, the protocol tests, the unit
# tests of the library, the tests of examples/minimal and examples/launcher, and the tests
# rendered_frames and second_window. None of them needs a screen, but the last two render with
# OpenGL ES on EGL (Mesa's software rasterizer will do). Where nothing can be drawn they print SKIPPED
# and pass, unless REQUIRE_GPU_PASS_TESTS is set, which makes them fail, and with them the unit tests
# that draw with OpenGL ES. Not run: the smoke test, the tests with --features bind-wayland-display and
# the unit tests of the client examples/minimal/examples/nv12-window.rs.
#
# Only slint, slint-build and i-slint-backend-testing are updated. Slint's internal crates require
# each other with exact versions, so cargo moves them along; everything else stays as locked unless
# the new Slint needs otherwise. Cargo.lock is put back on the way out.
#
# The build and each group of tests run whether or not one before them failed, and the end of the
# output names those that did.
#
# Fails when the build or a test fails, when the newest published Slint is not what would be tested
# (a new major version, or cargo holding the update back) and when the lock file lost prettyplease 0.3.
# In the last two cases nothing is built or tested.
# Needs curl and jq to ask crates.io for the newest versions.
set -eu

cd "$(dirname "$0")/.."

crates="slint slint-build i-slint-backend-testing"

fail() {
    echo "error: $*" >&2
    exit 1
}

# The versions Cargo.lock has of a package, on one line.
locked() {
    awk -v name="\"$1\"" '$1 == "name" { found = $3 == name }
        found && $1 == "version" { gsub(/"/, "", $3); versions = versions sep $3; sep = " " }
        END { print versions }' Cargo.lock
}

# The newest version of a crate on crates.io that is neither yanked nor a pre-release.
newest() {
    case $1 in
        ????*) path=$(printf '%s' "$1" | sed 's|^\(..\)\(..\).*|\1/\2|')/$1 ;;
        *) fail "no index path for $1" ;;
    esac
    index=$(curl --fail --silent --show-error --location --retry 3 "https://index.crates.io/$path") ||
        fail "could not ask crates.io about $1"
    printf '%s\n' "$index" | jq -r 'select((.yanked | not) and (.vers | contains("-") | not)) | .vers' |
        sort -V | tail -n 1
}

command -v curl >/dev/null || fail "curl is needed"
command -v jq >/dev/null || fail "jq is needed"

backup=$(mktemp)
cp Cargo.lock "$backup"

restore() {
    status=$?
    # A second interrupt must not stop this half way.
    trap '' HUP INT TERM
    if cp "$backup" Cargo.lock; then
        rm -f "$backup"
    else
        echo "error: could not restore Cargo.lock, the original is in $backup" >&2
        status=1
    fi
    exit "$status"
}
trap restore EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

echo "Locked before the update:"
for crate in $crates; do
    echo "  $crate $(locked "$crate")"
done

cargo update -p slint -p slint-build -p i-slint-backend-testing

echo "Locked after the update:"
for crate in $crates; do
    echo "  $crate $(locked "$crate")"
done

held_back=
for crate in $crates; do
    latest=$(newest "$crate")
    [ -n "$latest" ] || fail "crates.io lists no version of $crate"
    if [ "$(locked "$crate")" != "$latest" ]; then
        echo "$crate: the newest published version is $latest, but the lock file has $(locked "$crate")" >&2
        held_back=yes
    fi
done
[ -z "$held_back" ] ||
    fail "not testing the newest published Slint: it is outside of the requirement in Cargo.toml, or cargo held it back"

prettyplease=$(locked prettyplease)
case " $prettyplease" in
    *" 0.2."*) fail "Cargo.lock has prettyplease 0.2: '$prettyplease'; see CLAUDE.md" ;;
    *" 0.3."*) ;;
    *) fail "Cargo.lock should have prettyplease 0.3 and has '$prettyplease'; see CLAUDE.md" ;;
esac

failed=

# Runs one group, and notes its name if it fails instead of ending the script.
group() {
    name=$1
    shift
    printf '\n== %s: %s\n' "$name" "$*"
    "$@" || failed="$failed${failed:+, }$name"
}

# The examples import @wayland_compositor, so this covers experimental-module-builds as well.
group "build of the workspace" cargo build --workspace --locked
group "protocol tests" cargo test --locked --test protocol
group "unit tests of the library" cargo test --locked --lib
# Each of the examples has several test programs: run all of them, also after one failed.
group "tests of minimal" cargo test --locked --no-fail-fast -p minimal
group "tests of launcher" cargo test --locked --no-fail-fast -p launcher
# These notice a change in Slint's rendering notifier, which Compositor::bind() depends on.
group "rendered frames" cargo test --locked --test rendered_frames
group "second window" cargo test --locked --test second_window

echo
[ -z "$failed" ] || fail "failed with the newest Slint: $failed"
echo "All passed with the newest Slint."
