#!/bin/sh
# Runs the unit tests of the library that import real dmabufs, and fails when they are skipped.
#
#   scripts/test-real-dmabufs.sh
#
# The tests make dmabufs of ordinary memory with /dev/udmabuf and import them into Mesa's
# software rasterizer: this says nothing about the drivers of a GPU. Where that cannot be done,
# cargo test prints a line with "SKIPPED" and counts them as passed, so they are run here with
# and without the bind-wayland-display feature, and their output is looked at.
#
# Fails when a test fails, when one says that it was skipped and when not as many tests are found
# and pass as are expected, as after a renaming. A test that imported its dmabufs and only left
# out a part that this Mesa cannot answer prints "LEFT OUT" instead: such parts are listed at the
# end.
#
# Needs what building the library needs, Mesa's EGL and software rasterizer (Debian: libegl1
# libegl-mesa0 libgl1-mesa-dri) and read and write access to /dev/udmabuf, which comes from the
# kernel module udmabuf. The script loads no module and changes no permission.
set -eu

cd "$(dirname "$0")/.."

# The tests that import real dmabufs: those with planes_of_a_dmabuf in their names, and one that
# tries NV12 with a buffer of our own on the way to what it is about. That one passes also where
# nothing is imported, and does not say so. Other tests with _of_a_dmabuf in their names check
# numbers or stand something else in the place of a dmabuf, and need no script.
filters="planes_of_a_dmabuf nv12_is_not_offered_without_the_program"
# How many tests that is, with and without bind-wayland-display. A new one has to be counted here.
expected=5

fail() {
    echo "error: $*" >&2
    exit 1
}

device=/dev/udmabuf
[ -e "$device" ] ||
    fail "there is no $device. It comes with the kernel module udmabuf (sudo modprobe udmabuf);" \
        "a kernel built without CONFIG_UDMABUF has none."
[ -r "$device" ] && [ -w "$device" ] ||
    fail "$(id -un) may not open $device for reading and writing ($(ls -l "$device"))." \
        "Join the group of the device (often kvm: sudo usermod -aG kvm $(id -un), then log in again)" \
        "or be given access to it (sudo setfacl -m u:$(id -un):rw $device, package acl, until the next boot)."

# Plain llvmpipe imports no dmabufs; through kms_swrast it does.
export LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe MESA_LOADER_DRIVER_OVERRIDE=kms_swrast

log=$(mktemp)
trap 'rm -f "$log"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

left_out=
for features in "" bind-wayland-display; do
    with=${features:-no features}
    echo "Tests with real dmabufs, $with:"
    set -- test --locked -p slint-wayland-compositor --lib ${features:+--features "$features"}

    # $filters is split into one argument for each.
    list=$(cargo "$@" -- --list $filters) || fail "could not list the tests ($with)"
    tests=$(printf '%s\n' "$list" | sed -n 's/: test$//p')
    found=$(printf '%s\n' "$tests" | grep -c . || true)
    printf '%s\n' "$tests" | sed 's/^/  /'
    [ "$found" -eq "$expected" ] ||
        fail "$found tests match $filters, expected $expected ($with): was one renamed, added or removed?"

    # One after the other, so that what a test prints is next to its name.
    status=0
    cargo "$@" -- --nocapture --test-threads=1 $filters >"$log" 2>&1 || status=$?
    cat "$log"
    [ "$status" = 0 ] || fail "the tests failed ($with)"
    if grep -q SKIPPED "$log"; then
        fail "a test was skipped ($with), see the line with SKIPPED above"
    fi
    passed=$(sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed.*/\1/p' "$log")
    [ "${passed:-0}" -eq "$expected" ] || fail "${passed:-0} tests passed, expected $expected ($with)"
    # The name of the test is at the start of what it printed.
    left_out=$left_out$(awk -v with="$with" '
        $1 == "test" && $3 == "..." { name = $2 }
        (at = index($0, "LEFT OUT, ")) { printf "\\n  %s (%s): %s", name, with, substr($0, at + 10) }' "$log")
done

echo "Real dmabufs were imported, with and without bind-wayland-display."
if [ -n "$left_out" ]; then
    printf 'Left out, as this Mesa cannot tell:%b\n' "$left_out"
fi
