# The launcher at boot on a reTerminal

`slint-launcher.service` runs the launcher on `tty1`, in place of the login prompt there, on a
reTerminal (Raspberry Pi CM4) with Raspberry Pi OS (trixie), without X11 or another compositor.
`99-slint-touch-rotation.rules` is a udev rule that turns the touches as far as the picture is
turned.

## Packages

The board it was tried on had its desktop removed and needed no packages added to run the launcher
and the demos. Mesa, libinput, xkbcommon, Wayland and fontconfig had been marked as manually
installed there, so that removing the desktop kept them. Raspberry Pi OS Lite has none of what
follows. These commands were not tried on a reTerminal:

```sh
sudo apt-get install --no-install-recommends libegl1 libgles2 libgbm1 libgl1-mesa-dri \
    libinput10 libxkbcommon0 libwayland-client0 libwayland-egl1 libwayland-cursor0 libwayland-server0 \
    libfontconfig1 fonts-dejavu-core
sudo apt-get install --no-install-recommends mesa-vulkan-drivers    # only for demos that draw with wgpu
```

## Install

Build on another machine, in the root of the repository:

```sh
cross/cargo.sh build --release -p launcher --features backend-linuxkms-noseat,bind-wayland-display,renderer-skia
scripts/slint-demos.sh --cross --features slint/renderer-skia
```

[CLAUDE.md](../../../../CLAUDE.md), "Embedded targets", says what `cross/cargo.sh` needs.

The files go to these places on the board:

| File | Place |
|---|---|
| `launcher` and the demos (`printerdemo`, `gallery` …) from `target/cross/aarch64-unknown-linux-gnu/release` | `/opt/slint-demo`, where the launcher lists the demos next to itself |
| `slint-launcher.service` | `/etc/systemd/system` |
| `99-slint-touch-rotation.rules` | `/etc/udev/rules.d` |

The unit runs as the user `pi`, with the groups `video`, `render` and `input`: change `User=` and
`Group=` if your board has another user. The `ExecStop=` line names the unit itself,
`slint-launcher.service`: if you install it under another name, change the name there too, or
stopping it does not bring the login prompt back. With `launcher` and the demos in
`/opt/slint-demo`, and the unit and the rule in the current directory of the board:

```sh
sudo cp slint-launcher.service /etc/systemd/system/
sudo cp 99-slint-touch-rotation.rules /etc/udev/rules.d/
sudo udevadm control --reload
sudo udevadm trigger
sudo systemctl daemon-reload
sudo systemctl enable --now slint-launcher
```

These commands were not tried as written. The `udevadm` lines are there for the rule to apply to
the touch screen before the launcher opens it. A restart of the board does that as well.

## Start, stop and disable

```sh
sudo systemctl start slint-launcher
sudo systemctl stop slint-launcher              # frees the display
sudo systemctl disable --now slint-launcher     # and no start at boot
```

Starting takes `tty1` from the login prompt. Stopping ends the launcher with its demos and brings
the prompt back, with `disable --now` as well. A restart of the unit does not bring the prompt
back, and neither does the launcher ending by itself, after which the unit starts it again. If the launcher was not
running when you stopped the unit, as while it keeps failing and waits for its next start, the
prompt stays away: `sudo systemctl start getty@tty1` brings it back.

A program that ignores SIGTERM, such as one started in a terminal, is killed after ten seconds. Until
then, a stop is not done and a launcher that ended is not started again.

To remove it all:

```sh
sudo systemctl disable --now slint-launcher
sudo rm /etc/systemd/system/slint-launcher.service /etc/udev/rules.d/99-slint-touch-rotation.rules
sudo systemctl daemon-reload
sudo udevadm control --reload
sudo rm -r /opt/slint-demo
```

The turning of the touches stays until the board is restarted. The removal was not tried.

`journalctl -u slint-launcher` has what the launcher and the demos print.

## The settings of the unit

- `SLINT_BACKEND=linuxkms-skia-opengl`: Slint draws with Skia on the display, without a windowing
  system.
- `SLINT_KMS_ROTATION=90`: the panel is 720x1280, and this gives the 1280x720 landscape that the
  case is made for.
- `SLINT_DRM_OUTPUT=DSI-1`: the panel. Slint takes the first connected output, which with a
  monitor on HDMI was the monitor, and the panel stayed without the launcher.
- `SLINT_SCALE_FACTOR=1.5`: there is only a finger to use it with, and the panel has 5 inches. A
  control of 48px is 6.2 mm high instead of 4.2 mm. At 1.25, windows beside the list begin between
  two pixels and are blurred.
- `--fill`: the launcher starts in full screen mode. What is left beside the list is narrower than
  most windows, and this gives them its size.
- `StandardInput=null`: the keys of a keyboard go to `tty1` as well. With the console as the
  input of the launcher, Ctrl+C would end it with all its demos.
- `ExecStop=`: brings the login prompt on `tty1` back when the unit is stopped, see above.

## Why touches need the udev rule

`SLINT_KMS_ROTATION` turns what Slint draws, not where touches are: libinput has to turn those. The
rule sets `LIBINPUT_CALIBRATION_MATRIX` to `0 1 0 -1 0 1` for the touch screen, which it finds by
its name, `seeed-tp`. The matrix is that for this rotation on this panel: with another
`SLINT_KMS_ROTATION` it has to change as well.

## Keyboard layout

The keymap that clients get is US unless the environment of the launcher says otherwise, with
`XKB_DEFAULT_LAYOUT`, `XKB_DEFAULT_VARIANT` and their neighbours. They are read when the launcher
starts, and the unit sets none. To set them, add them in a drop-in, which
`sudo systemctl edit slint-launcher` makes, and restart the launcher, which ends the demos:

```ini
[Service]
Environment=XKB_DEFAULT_LAYOUT=de
Environment=XKB_DEFAULT_VARIANT=nodeadkeys
```

```sh
sudo systemctl restart slint-launcher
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

## What was seen on the board, and what was not tried

A commit named here is the one that was tried, or the one that recorded it, and the date is that of
the session or else of that commit.

- **Starting at boot**: enabled, the launcher was up 18 s after the kernel. This was recorded on
  2026-11-16 (commit bb5593c), with an earlier unit that did not yet set the output or the scale
  factor, nor pass `--fill`.
- **HDMI and the panel** (2026-12-24, commit 2fe3707): with a monitor on HDMI, Slint took that
  output, and `SLINT_DRM_OUTPUT=DSI-1` selects the panel.
- **Scale factor 1.5 and `--fill`** (2026-12-24, commit 1a328d7): on the panel the picture was
  sharp, touches hit what is drawn, and there were as many frames as without them. With `--fill`
  and `printerdemo`, launcher and demo ran at 59 to 60 fps at scale factors 1, 1.25 and 1.5 (commit
  c5501a9).
- **Frame rates** (2026-12-25, commit 27bd90d, Slint 1.19.0, launcher on Skia at 1.5, demos built with Skia and
  redrawing every frame, ten in the list, an HDMI display connected as well): 59 fps with one
  window and in full screen mode, 39 with three windows. CLAUDE.md, "reTerminal", has the other
  figures.
- **Checked again** (commit 2d29cab, of 2026-12-27): with Skia at 1.5, windows and full screen mode
  ran at 59 to 60 fps, and the longest of ten stops with SIGTERM took 358 ms.
- **A mouse** (2026-12-28, commit e260866): a mouse made with uinput showed the ordinary arrow over
  a text field, whose client had asked for another cursor. Slint's linuxkms backend draws one arrow
  for every named cursor but `none`.
- **Keys and the login prompt** (2026-12-29, commit e116f01, Slint 1.19.0): tried with the unit of
  the repository under another name, a launcher built with `backend-linuxkms-noseat,renderer-skia`,
  and `gallery` started with it. Ctrl+C on a keyboard made with uinput left the launcher and
  `gallery` running, and `gallery` got the keys. With `StandardInput=tty` instead, the same keys
  ended both. After `systemctl stop` the panel showed `tty1` again, logged in as `pi`, as that board
  is set up to do. `systemctl restart`, and killing the launcher with SIGKILL, started the launcher
  again and no getty. Starting the unit after a stop ended the getty, and the launcher drew.
  Stopping the unit while it was waiting to start the launcher again left the panel black, with no
  prompt. `disable --now` was not tried.

On 2026-12-25 the unit on that board was disabled and inactive, and it and the binaries in
`/opt/slint-demo` (of 2026-11-15) were older than what the repository had then: update the unit and
the binaries together.

Not tried: **real fingers**. All touches came from uinput devices, one of them named `seeed-tp`
with the ranges of the panel, so that the udev rule applies to it.
