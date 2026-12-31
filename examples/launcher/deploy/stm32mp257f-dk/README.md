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
`/opt` at first (`mkdir -p /opt/slint-demo`): the launcher lists the demos it finds next to itself.
Then, as root on the board, with the unit in the current directory:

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

The unit starts a launcher that ended again after five seconds and never gives up: one that cannot
start is tried every five seconds until it can, or until you stop the retries with
`systemctl stop slint-launcher`. The journal has the error of every try.

With a display mode that does not exist (2026-12-30, launcher of commit 068cf95), the tries came
about every 5.5 seconds, 48 in a row, and the screen stayed dark meanwhile: only the journal, over
ssh or the serial console, says why. The launcher came up by itself about 4 seconds after the cause
was removed.

The unit stops the launcher and the demos with SIGHUP and not, as systemd does by default, with
SIGTERM: the driver of the GPU (Vivante's libEGL) handles SIGTERM and SIGINT itself and can deadlock
in `free()` then. The launcher hung that way in 3 of 312 stops with SIGTERM. SIGHUP
is not handled and ends the launcher and the demos at once: all of 160 stops took 0.2 seconds at the
most. By hand, too, use `kill -HUP` for a launcher outside of the unit. Should something hang all
the same, the unit has it killed after five seconds.

After `systemctl stop` systemd leaves the launcher stopped, until the next boot if the unit is
enabled. A launcher that ended in any other way, also by `kill -HUP`, is started
again after five seconds.

## The mode of the display

The unit sets 1280x720, as the GPU is slow at filling a larger screen. The launcher does not run on
a display without that mode: the journal then says `Requested DRM mode 1280x720 is not available`.
To see the modes, as root:

```sh
SLINT_BACKEND=linuxkms-skia-opengl SLINT_DRM_MODE=list XDG_RUNTIME_DIR=/run /opt/slint-demo/launcher
```

`SLINT_DRM_MODE` takes a number of that list (1280x720 at 60 Hz was 3 on the display it was tried
with, which another display may have elsewhere), a size, or a size and a rate (`1280x720@60`).

## Keyboard layout

The keymap that clients get is US unless the environment of the launcher says otherwise, with
`XKB_DEFAULT_LAYOUT`, `XKB_DEFAULT_VARIANT` and their neighbours. They are read when the launcher
starts, and the unit sets none. To set them, add them in a drop-in, which
`systemctl edit slint-launcher` makes, and restart the launcher, which ends the demos:

```ini
[Service]
Environment=XKB_DEFAULT_LAYOUT=de
Environment=XKB_DEFAULT_VARIANT=nodeadkeys
```

```sh
systemctl restart slint-launcher
```

With Slint's linuxkms backend the same variables also set the layout of a keyboard that is plugged
in.

The launcher's on-screen keyboard has Latin letters. In a text field that uses text-input, what it
types arrives whatever the layout. Into a program without such text fields, like a terminal, it
sends keys, and only what the keymap has a key or dead keys for arrives:

- With `ru` alone no Latin letter arrives. With `us,ru` they all do, and a plugged in keyboard
  starts as US.
- With `de`, `^` and `` ` `` are sent as their dead key followed by Space: a program that does not
  compose dead keys gets neither character, at most the space. The launcher finds these keys in
  libX11's compose table (`/usr/share/X11/locale`) for its locale, and without the table sends
  nothing for them. The unit sets no locale, so the launcher has the one systemd passes to its
  services, if the system has one set: with none, as with `C`, libxkbcommon takes the table of
  `en_US.UTF-8`. With `de` and the variant `nodeadkeys`, as above, both have keys of their own and
  need no composing.

The drop-in is in `/etc/systemd/system/slint-launcher.service.d`: remove that directory along with
the unit. Setting a layout this way was not tried on the board.

## Remove

```sh
systemctl disable --now slint-launcher
rm /etc/systemd/system/slint-launcher.service
systemctl daemon-reload
rm -r /opt/slint-demo
rmdir /opt    # unless something else is in there
systemctl enable --now weston-graphical-session
```

## What was tried, and what was not

Tried on 2026-12-26 with a 1920x1080 display on HDMI, with the launcher and two demos
(`energy-monitor`, `gallery`), installed and removed with the commands above:

- **Starting at boot**, twice, with the unit enabled and Weston disabled: the launcher was on the
  display each time, without a restart by systemd. The unit started it 14 seconds after the kernel
  began, and it was drawing after 15 to 18 seconds. The boot loaders before that took about another
  10 seconds.
- **Restarting the board while the launcher runs**, once with the launcher alone and once with
  `energy-monitor` redrawing every frame: about 7 seconds from `reboot` to the reset both times.
  The launcher and the demo ended within 0.6 seconds of that, measured the second time.
- **Stopping**, 160 times with SIGHUP: 120 times with the launcher and `energy-monitor` redrawing
  every frame, 20 times with the launcher alone just after its start and 20 times once it had drawn.
  The longest stop took 0.2 seconds, none needed SIGKILL, and no demo was left.
- A stopped launcher stayed stopped, and one that was killed with SIGKILL or SIGHUP came back.
- Weston started while the launcher ran, and the launcher started while Weston ran.

Tried on 2026-12-25 on the same board, when the unit still stopped with SIGTERM: a start with the
splash screen on the display, demos started by a click, a script in the launcher's place that
ignored being stopped, a mode the display lacks, and Weston started while the launcher waited for
its next start.

Not tried: a display other than that one, starting without a display, a touch screen, both units
enabled at boot, and switching the board off or on instead of restarting it.
