# Launcher

The demo launcher of Slint (`demos/launcher` in the Slint repository), turned into a Wayland
compositor: the demos it starts are Wayland clients whose windows show up inside the launcher.

It lists the Slint demos and examples it finds next to its own binary and in `PATH`. A script
fetches Slint and builds them:

```sh
scripts/slint-demos.sh
PATH=$PWD/target/slint-demos/release:$PATH cargo run --release -p launcher
```

`scripts/slint-demos.sh --bevy` also builds the examples of Slint that combine it with Bevy.
They render with wgpu and need a compositor that takes dmabufs, which the launcher is when
Slint renders with OpenGL ES on EGL (see `Compositor::gpu_buffers_unavailable_reason()`) and the
driver names its device, which that of the STM32MP257F-DK does not.

Arguments name demos to start right away, `--fill` starts in full screen mode:

```sh
cargo run --release -p launcher -- --fill printerdemo
```

The × at the entry of a demo asks its windows to close, for those that have no Close button of the
launcher: the ones that draw their own title bar, while they float. If a window is still there five
seconds after any × of the launcher, the launcher asks at the top left whether to end the program, whose
unsaved work is then lost. Until that is answered with End program, nothing is ended. The question goes with the
window, and when a dialog of the program is answered. It is below such a dialog and does not take the
keys. Only a program whose process the launcher started itself is in question, not one that a script
or a terminal started. It is sent SIGTERM, to clean up behind itself, and SIGKILL a second later, as a
program that is stopped or hangs may do nothing about the former. After that its entry starts it again. On
a small screen, a floating window without a title bar of the launcher can cover the list with that ×.

The switch above the demos chooses between floating windows and full screen mode, where one
window at a time fills the space beside the list and the tabs above it switch between windows
and close them. A minimized window comes back by its entry below the switch, or in full screen
mode by its tab. Choosing a demo that runs brings all its windows to the front, minimized ones
too, and gives the keyboard to the one used last. A tab gives its window the keyboard, also when
that window is the active one already. Clients drop their title bar in full screen mode, except those
that draw their own, like GTK with the name field and buttons of its file dialogs in there: these are
maximized instead of full screen, and keep it below the tabs. Such a dialog of a fixed size stays as it is.
Some programs remember that they were maximized, and open that way the next time.

A window that would float larger than the launcher's own, when it opens, when full screen mode ends or
when the launcher's gets smaller, is asked to be no larger, title bar included: what is below the screen cannot be dragged into it. A
new window that is too wide for the space beside the list begins over the list, for the buttons at its
right end to be on the screen, and is dragged by its title bar to see what it covers. A client with a
minimum size may draw larger all the same, or, like Slint programs, cut off its own content. A
floating window that is typed into moves to the side by itself where its text cursor would be off the
screen, and goes back when the keyboard goes.

A window that its client has maximized while the others float gets its floating size back when it is
dragged by a title bar of its own, and goes with the finger. With a title bar of the launcher it has a
Restore button for that.

In full screen mode a client may not get as small as the space it is to fill. On a narrow screen it
is not asked to either: it is asked to be 340 pixels wide at least, or as wide as the screen if that
is less. While that is so for the active window, its tab shows ↔, and each tap on that tab moves on
by one part of the window: to the right, then to the rows below, and after the last part back to the
beginning. Full screen mode begins with the part that has the text field in use. A text field that
comes into use, or is typed into, is brought into sight again; without
the launcher's keyboard, typing is not followed to a line in another row. In a part other than the
first, a menu is cut off where it would reach over the list or the tabs. What is dragged there does
not reach the hidden parts of the window. Slint programs cut off their own content instead of drawing
larger: they get no mark, and nothing leads to the rest.

A tap on the launcher itself, but not on its keyboard or the Keyboard button, closes a client's menu.
The Keyboard button and the keyboard's Hide key do so only if the menu would leave the screen with
its window, which can move up, down or to a side for the keyboard. A menu may reach out of a window
that fills the area, over the tabs, the list and the title bar. A popup that leaves the text field in
use, like a list of completions, is cut off at such a window while its content is moved up for that
field. If the popup has the text field itself, like the one for a new name in Nautilus, and begins left
of the window, the content moves to the right until all of it is in sight. Something a client drags that
rests for 0.7 seconds on the entry of a minimized window, or on the tab of a window that is not the
active one, opens that window. Only one window opens from the entries until the drag has left them.

A menu that is opened in the window, and would be behind the keyboard that sends keys, makes that go
until it is closed. A popup that is opened with a key, or that the keyboard is called up over, is moved
above the keyboard with its window instead, as far as there is room, and so is one with a text field in
it that a press opened. The window goes back when the popup is closed. If an input method client connects
while a popup is open beside a text field in use, the window comes down again.

The keys at the bottom left (Keyboard, Scroll and Right click) go while a menu of the window in use lies
over them, as a submenu that opens to the left can on a small screen, and are back when it is closed.

An on-screen keyboard (`ui/keyboard.slint`) is there while the window in use has a text field
that takes text, for devices with only a touch screen. Windows make room for it, and it stays
away while an input method client is connected. `--input-method <command>` starts a shell command
line as such a client, which learns what is typed into text fields, passwords included:
`cargo run --release -p launcher -- --input-method my-keyboard`.

Browsers do not tell where the text cursor is before the first letter. The place that was tapped stands
in for it, and the window moves up for that to be in sight. A window that fills the area keeps its height
then instead of getting lower, as browsers do not scroll to the text field, and stays moved up until the
keyboard goes: to reach a text field at the top of the page, tap Hide first.

Its Hide key puts it away and gives the windows their space back, to reach what it covers. The
text field stays in use. The Keyboard button at the bottom left brings the keyboard back, and it
comes back by itself with the next text field, be it because the client says so or because a
tap moves the text cursor. Opening a popup, like the list of a combo box, does not bring it back,
although Qt then tells of a text field in the popup, and neither does closing the list.

A list that opens for what was typed, like the names in a file dialog of Qt, can take the text field away
until it closes. The keyboard then stays as it is, but what it types arrives as keys, so characters the
keymap has no key for, like €, type nothing meanwhile. Hide counts for the text field as well.

The list of a Qt combo box is not taken for a text field: the keyboard goes while it is open, or does
not come, so as not to cover it, and is back after it unless it was put away. The Keyboard button calls
up the keyboard that sends keys over such a list. The list is told by the text cursor Qt reports, which
is as wide as an entry.

Qt tells the cursor of a newly focused text field where the one before was, so the compositor asks it
again. Qt 6.8.2 goes from one field to the next without saying that it is another one and is not
asked: a lower field can stay behind the keyboard until the first letter (reTerminal, 2026-12-30,
commit 4855dea, Slint 1.19.0; Qt 6.12.0 was fine there).

It comes by itself for clients with the protocol text-input-v3 or text-input-v1. Slint has the
former, and so were GTK 3, GTK 4 and Qt 6.12 seen to have; Qt 6.4 has the latter, Qt 5.15 and
weston-terminal have neither. For those the Keyboard button calls it up: the button is there
whenever a window is in use and the keyboard is not, unless an input method client is connected.
The keyboard then sends keys, and has a row more with Esc, Tab, Ctrl (for the next key only) and
the arrows. It does so only while the window it was called up for is in use, and until Hide.
Such a program does not tell where in its window the typing ends up. A floating window of it that is
higher than the room above the keyboard is therefore asked to be as low as that, and gets its height
back half a second after the keys have gone. If it cannot get that low, its upper part is shown,
and if it got lower at all, without the title bar meanwhile. A height that the user or the program
chooses while the keys are there stays.

Where keys are sent, only what the clients' keymap has a key or dead keys for arrives. All layouts
in `XKB_DEFAULT_LAYOUT` are searched: with `us,ru` or `ru,us` the keyboard's Latin letters arrive,
with `ru` alone they do not.

The keyboard for text fields has an Edit key on its letters and symbols, for what a finger cannot do
in a client: its page has Undo, Select all, Cut, Copy, Paste, Home, End, the arrows, Tab and
Backspace, and Home, End and the arrows repeat while held. The first five send Ctrl and a letter, so
they need a Latin letter in the keymap: with `XKB_DEFAULT_LAYOUT=ru` alone they do nothing, with
`ru,us` they work. The keyboard that sends keys, which alone has the row with Esc, Tab and Ctrl, has
no Edit key. There, Ctrl and Shift followed by a letter send both, so Ctrl Shift C and V copy and
paste in terminals.

That keyboard also comes by itself, like the one for text fields, for terminals that tell of a text
field with the purpose `terminal`, as foot and xfce4-terminal do. What is typed without Ctrl arrives
there as text, and only the other keys as keys. There is no Edit key on it: Copy would interrupt the
program in the terminal.

On a low screen in full screen mode the window covers the tabs while keys are typed, for a program
like a terminal to have its prompt above the keyboard. Hide brings the tabs back.

The smallest screen the launcher is made for is 640x360, after the scale factor. On one that is less than 480
high the rows of the keyboard are 40 pixels high instead of 48, which leaves at least three lines of a
terminal in sight above the keyboard that sends keys. Scroll and Right click are not there while windows
float on such a small screen and the keyboard is up: Hide brings them back. A program that neither gets as
low as that nor tells where its text cursor is, like weston-terminal, shows its upper part: once it is full,
its last line is behind the keyboard until Hide.

Backspace and the arrows repeat while a finger holds them, for three seconds at the most; the
other keys, and an arrow or Backspace after Ctrl, type once. In a text field or a terminal, holding a letter
offers its accents: after half a second they are shown above the key, and the finger slides sideways to one and
lifts (`?` and `!` offer `¿` and `¡`). Without sliding it types the plain letter. Keys that offer
something this way therefore type when the finger is lifted, not when it lands. Where only keys
are sent there are none.

To its clients a finger is the left button of a mouse, with which most programs neither scroll nor open
a context menu. Two keys at the bottom left change that. While Scroll is on, a drag over a window
scrolls what is below the finger, and a tap is still a click, two quick ones a double click.
Right click makes the next tap a click
with the right button; a drag before that does nothing. A second tap on either key turns it off, and both
go off with the last window. They leave an open menu and the text field in use alone. While Scroll is on,
a drag does nothing else: no text is selected, sliders and scroll bars do not follow the finger, nothing
is dragged from one program to another, and windows are not moved or resized by a title bar or border
that the client draws. A scroll that begins on a slider changes the slider, and one that begins on a
sideways list moves only the list, so begin beside them. The title bars of the launcher work as ever.
A client is told about a tap only when
the finger is lifted, so holding a button of it does not repeat. The windows of input methods take fingers
as before, for their keys to be typed on, and are above the two keys, which cannot be reached while
such a window covers them. The keys are right of the Keyboard button. Where the keyboard
leaves too little room beside it, they move while it is there: to the place of that button, or, on a
screen like 480x800, above the keyboard, and floating windows then end above them. On screens less than
about 300 pixels wide, after the scale factor, they are too narrow for a finger.

A window of an input method client floats above the others, also in full screen mode. It
appears at the bottom, beside the list if it fits there, and gets no keys. It is moved by its
title bar, which the launcher draws unless the client draws its own decoration. Minimized, it
comes back like any other window. The same goes for a window that the program opens through a
further connection, as one that types through the first may.

## On a board, without a windowing system

```sh
cross/cargo.sh build --release -p launcher --features backend-linuxkms-noseat,renderer-skia
scripts/slint-demos.sh --cross
```

Copy `target/cross/aarch64-unknown-linux-gnu/release/launcher` and the demos next to it to
the board, and start the launcher there with `SLINT_BACKEND=linuxkms-skia-opengl`. Add the
`bind-wayland-display` feature for GPUs whose driver has its own protocol for buffers
(Vivante).

`deploy/reterminal/` has what makes a reTerminal (Raspberry Pi CM4) boot into the launcher: a
systemd unit that runs it on `tty1` with the panel rotated to landscape (on the panel even with
a monitor on HDMI), and a udev rule that rotates the touches to match. The unit sets
`SLINT_SCALE_FACTOR=1.5` and `--fill`, so that controls are large enough for a finger on the
5 inch panel and windows take the size that is left beside the list. The binaries go to
`/opt/slint-demo`. Keys of a keyboard do not end it, and stopping the unit brings the login prompt
back.

`deploy/stm32mp257f-dk/` and `deploy/rpi5/` have such a unit for the STM32MP257F-DK, in place of
Weston, and for the Raspberry Pi 5. Each of the three folders has a README.

## Assets

- `src/` and `ui/launcher.slint` are derived from `demos/launcher` of Slint (MIT).
- `ui/assets/bg-frame-*.svg` are brand material of Slint, copied unchanged from
  `tools/viewer/remote/assets` of the Slint repository, where the launcher of Slint takes them
  from as well. They are used here as Slint's branding guidelines (`logo/README.md` there) have
  it for its logos: unmodified, under CC-BY-ND-4.0, © SixtyFPS GmbH. See the `.license` files.
- `ui/assets/Inter-VariableFont.ttf` is the Inter font (OFL-1.1, see the `.license` file).
