# The launcher at boot on an STM32MP257F-DK

`slint-launcher.service` runs the launcher instead of Weston on an STM32MP257F-DK with ST's
OpenSTLinux (Starter Package v26.06.10, `st-image-weston`). It needs no further packages there.

## Install

Build on another machine, in the root of the repository:

```sh
cross/cargo.sh build --release -p launcher --features backend-linuxkms-noseat,bind-wayland-display,renderer-skia
scripts/slint-demos.sh --cross --features slint/renderer-skia
```

Copy `launcher` and the demos (`energy-monitor`, `gallery` …) from
`target/cross/aarch64-unknown-linux-gnu/release` to `/opt/slint-demo` on the board, which has no
`/opt` at first: the launcher lists the demos it finds next to itself. Then, as root on the board,
with the unit in the current directory:

```sh
cp slint-launcher.service /etc/systemd/system/
systemctl daemon-reload
systemctl disable --now weston-graphical-session
systemctl enable --now slint-launcher
```

The launcher and the demos run as the user `weston`, which the image has, and not as root.
`journalctl -u slint-launcher` has what they print. Two messages are expected there: the launcher
could not prepare the virtual console, as only root may open `/dev/tty0`, and demos find no
`/run/slint-launcher/bus`, as there is no D-Bus session.

## Weston

Only one program can have the display, so starting the launcher stops Weston
(`weston-graphical-session.service`), and starting Weston stops the launcher:

```sh
systemctl start weston-graphical-session    # Weston, until the next boot
systemctl start slint-launcher              # the launcher again
```

A launcher that was stopped this way is not started again on its own, so the two do not take the
display from each other in turns.

- **Weston for good again**: `systemctl disable --now slint-launcher`, then
  `systemctl enable --now weston-graphical-session`.
- **If both are enabled**, expect the launcher and not Weston: that is what happened when both were
  started together by hand. Disable one of them rather than rely on it.
- `seatd-weston` and `weston-checkgpu` can stay enabled. The launcher does not use the first; the
  second waits for the driver of the GPU, and the launcher starts after it.
- The splash screen of the boot keeps the display until Weston's session ends it. The unit does
  that as well, so it can stay enabled, too.

## When it does not start, or does not stop

The unit starts a launcher that ended again after five seconds, and gives up after five starts
within a minute. Nothing starts Weston then. Once the cause is gone:
`systemctl reset-failed slint-launcher` and `systemctl start slint-launcher`.

The launcher ends at once when it is stopped, except for two times in over 100 on this board, when
it hung. The cause is not known. The unit has it killed after five seconds then.

## The mode of the display

The unit sets 1280x720, as the GPU is slow at filling a larger screen. The launcher does not run on
a display without that mode: the journal then says `Requested DRM mode 1280x720 is not available`.
To see the modes, as root:

```sh
SLINT_BACKEND=linuxkms-skia-opengl SLINT_DRM_MODE=list XDG_RUNTIME_DIR=/run /opt/slint-demo/launcher
```

`SLINT_DRM_MODE` takes a number of that list (1280x720 at 60 Hz was 3 on the display it was tried
with, which another display may have elsewhere), a size, or a size and a rate (`1280x720@60`).

## Remove

```sh
systemctl disable --now slint-launcher
rm /etc/systemd/system/slint-launcher.service
systemctl daemon-reload
rm -r /opt/slint-demo
systemctl enable --now weston-graphical-session
```

## What was tried, and what was not

**Starting at boot itself was not tried**: the unit was never enabled, and the board was not
restarted with it.

Tried on 2026-12-25 with a 1920x1080 display on HDMI: the unit in `/run/systemd/system`, with the
binaries in `/dev/shm` instead of `/opt/slint-demo`. Started and stopped by hand three times, once
with Weston running and once with the splash screen on the display, with a demo started by a click
each time and Weston started again after it. Also a killed launcher, a script in its place that
ignored being stopped, a mode the display lacks, and Weston started while the launcher waited for
its next start.

Also not tried: the commands above for installing and removing, disabling Weston, a display other
than that one, starting without a display, a touch screen, and shutting down while the launcher runs.
