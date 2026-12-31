# The launcher at boot on a Raspberry Pi 5

`slint-launcher.service` runs the launcher on `tty1`, in place of the login prompt there, on a
Raspberry Pi 5 with Raspberry Pi OS Lite (trixie), without X11 or another compositor.

## Packages

Raspberry Pi OS Lite has none of these:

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
scripts/slint-demos.sh --cross
```

Copy `launcher` and the demos (`printerdemo`, `gallery` …) from
`target/cross/aarch64-unknown-linux-gnu/release` to `/opt/slint-demo` on the board: the launcher
lists the demos it finds next to itself.

The unit runs as the user `signal-slot`, that of the board it was tried on. Raspberry Pi OS has no
user of a fixed name, so **`User=` and `Group=` have to be changed to a user of your board**. The
unit adds the groups `video`, `render` and `input` itself. With the unit in the current directory
of the board, logged in as that user:

```sh
sed -i "s/^User=.*/User=$(id -un)/; s/^Group=.*/Group=$(id -gn)/" slint-launcher.service
sudo cp slint-launcher.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now slint-launcher
```

`journalctl -u slint-launcher` has what the launcher and the demos print. The warning that the
virtual console could not be prepared is expected: a normal user may not open `/dev/tty0`.

## Stop and remove

`sudo systemctl stop slint-launcher` stops the launcher with its demos and brings the login prompt
back. If the launcher was failing and waiting for its next start at that moment, the prompt stays
away: `sudo systemctl start getty@tty1` brings it back.

```sh
sudo systemctl disable --now slint-launcher
sudo rm /etc/systemd/system/slint-launcher.service
sudo systemctl daemon-reload
sudo rm -r /opt/slint-demo
```

## The mode of the monitor

Slint takes the mode the monitor prefers, which may be 3840x2160 at 30 Hz. To see all modes, stop
the launcher and run:

```sh
SLINT_BACKEND=linuxkms-skia-opengl SLINT_DRM_MODE=list /opt/slint-demo/launcher
```

`SLINT_DRM_MODE` takes a number of that list, a size (`1920x1080`) or a size and a rate
(`1920x1080@60`). The unit has a line for it as a comment, to be enabled with a mode of your
monitor. It is not set from the start because the launcher does not run on a monitor that lacks
the mode. It then ends and is started again every five seconds, and the error in the journal does
not name the mode: `Error reading DRM resource handles: Permission denied`.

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

## What was tried, and what was not

**Starting at boot itself was not tried**: the unit was never enabled, and the board was not
restarted with it.

Tried on 2026-12-25 on a Raspberry Pi 5 with a 1920x1080 display: the unit in
`/run/systemd/system`, with the binaries in `/dev/shm` instead of `/opt/slint-demo`. Started and
stopped by hand three times with a demo started by a click in between, the login prompt was back
on `tty1` each time. `systemctl restart`, a killed launcher, Ctrl+C on a keyboard and a mode the
display lacks were tried as well.

Also not tried: the commands above for installing and removing, picking a mode that the display
has, a display of 3840x2160, starting without a display, and shutting down while the launcher runs.
