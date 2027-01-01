# A proposal to Slint: pointer lock and relative motion

Written on 2027-01-01 by an agent. **This is a proposal that has not been posted.** Nothing was sent
to Slint or anywhere else. Before you post it, check it against the newest Slint and winit of that
day.

Versions read: **Slint 1.19.0, winit 0.30.13, smithay 0.7.0** (and `input` 0.10.0, the libinput
bindings that Slint 1.19.0 uses). Everything here comes from reading sources. **Nothing was run.**
Line numbers are of these versions. A path that starts with `i-slint-…`, `slint`, `input` or `winit`
is inside the crate of that name.

The first part below is the text to post. The second part, [Notes for this crate](#notes-for-this-crate),
is not meant to be posted.

## Text to post

**Title: Lock or confine the pointer, and report relative pointer motion**

### Who needs it

Programs that host the content of other programs (Wayland compositors, remote desktop viewers,
virtual machine viewers) and 3D views (games, model viewers) need two things:

* to hold the pointer, so that it does not leave the window or does not move at all, and
* to read motion that does not stop at an edge of the window or of the screen.

### What Slint 1.19 has today

The stable API can change how the cursor looks, and hide it (`mouse-cursor: none`), but it can
neither move nor hold it. The public methods of `slint::Window` have nothing for that
(`i-slint-core/api.rs:466` and the `impl` block it begins), and the pointer events of
`slint::platform::WindowEvent` carry positions only (`i-slint-core/platform.rs:362`, `PointerMoved`
at 378).

An application has two unstable ways. Both are behind feature flags and may change in a minor
release (`slint/lib.rs:678-684`).

**linuxkms: `BackendSelector::with_libinput_event_hook`**, feature `unstable-libinput-09`
(`i-slint-backend-selector/api.rs:235`). The hook sees each libinput event before Slint does, and
Slint ignores the events for which it returns `true`
(`i-slint-backend-linuxkms/calloop_backend/input.rs:273`).

* Holding back the motion events leaves Slint's pointer where it is, which amounts to a lock.
* Motion events have both accelerated and unaccelerated deltas (`input/src/event/pointer.rs:163`,
  `176`, `186`, `199`). Slint itself clamps its pointer to the screen
  (`i-slint-backend-linuxkms/calloop_backend/input.rs:284-287`), but the deltas are not clamped.
* Confining to a rectangle by filtering does not work well, as the hook can only drop an event: the
  position is private to the backend (`input.rs:123`).
* The application has to depend on the same `input` crate as Slint, 0.10 here, despite the name of
  the feature.

**winit: `slint::winit_030`**, feature `unstable-winit-030`. An application can call
`Window::set_cursor_grab` through `with_winit_window` (`i-slint-backend-winit/lib.rs:1175`) and
receive `DeviceEvent::MouseMotion` through a `CustomApplicationHandler`
(`i-slint-backend-winit/lib.rs:237`).

* On Wayland, `Ok` from `set_cursor_grab` does not mean that the pointer is held. winit asks the
  host, which may never grant it, and ignores the `locked`, `unlocked`, `confined` and `unconfined`
  events (`winit/src/platform_impl/linux/wayland/seat/pointer/mod.rs:447-470`). With no pointer over
  the window, it even returns `Ok` before it has asked
  (`winit/src/platform_impl/linux/wayland/window/state.rs:903`). So the application cannot tell
  whether it has the pointer.
* On Wayland, the relative motion that winit passes on is unaccelerated only, without a timestamp
  (`winit/src/platform_impl/linux/wayland/seat/pointer/relative_pointer.rs:63-76`,
  `winit/src/event.rs:479`).
* On X11 there is no lock (`winit/src/platform_impl/linux/x11/window.rs:1495`). Confinement is a
  grab whose result `set_cursor_grab` does return (`window.rs:1517-1565`), but winit tells nothing
  about its end. Relative motion is made from raw values
  (`winit/src/platform_impl/linux/x11/event_processor.rs:1442`).
* winit confines to the whole window only: `set_cursor_grab` takes no rectangle.
* Slint manages the cursor of the window too and may override what an application sets
  (`slint/lib.rs:684`).

### Proposed API, on `slint::Window`

1. **A request to lock the pointer, or to confine it** to a rectangle of the window, given in logical
   pixels. And a way to end the request.
2. **Feedback.** The request is *granted* only once the pointer really is held, and *revoked* when it
   no longer is (the window loses the focus, or the host decides so). A backend that cannot do what
   was asked says so at once. "Asked for" must never look like "granted".
3. **Events of relative motion** while requested. They are independent of the position and not
   clamped at any edge, and carry accelerated `dx`/`dy`, unaccelerated `dx`/`dy` and a timestamp in
   microseconds.
4. **While locked, the position stays still.** Buttons and the wheel arrive as before.

Warping the pointer is not requested.

### Backends

* **linuxkms** owns the pointer and libinput. It can grant at once, and freeze or clamp the position
  itself.
* **winit** first needs more from winit: to report Wayland's locked and confined events and the
  accelerated deltas, which winit 0.30 does not, and timestamps and a confinement to a rectangle,
  which it does not offer either. On X11, winit offers confinement but no lock, so a lock would be
  refused there until it does.
* Windows and macOS were not looked at. winit's documentation says that it cannot confine on macOS
  (`winit/src/window.rs:1698`).

## Notes for this crate

Not part of the text to post. The claims about clients (SDL, GLFW, Wine) are from an earlier study of
their sources (agent 01a2ceec-148e-77f5-9110-9f906d466a2e, 2027-01-01) and were not checked again
here, and none were run. The study read SDL 3.4.22, GLFW 3.4 and Wine 9.0 and 12.0-rc3.

### Why there are no stubs

Offering `zwp_pointer_constraints_v1` and never activating a constraint is within the letter of the
protocol, but clients do not wait for `locked`. SDL 3 and GLFW ignore absolute motion once they have
asked for a lock, and so does Wine once it has a relative pointer. With relative events that never
come, the mouse would be dead. Today these programs are told that the feature is missing, which they
can cope with, except Wine 9.0, which does not start without both globals.

### Never relative-pointer alone

`zwp_relative_pointer_manager_v1` must never be offered without `zwp_pointer_constraints_v1`. From
its source, GLFW 3.4 checks only for the first and then uses the second (`wl_window.c`,
`lockPointer`), which would likely crash it. This was not reproduced.

### Faults in smithay 0.7.0 to work around

For when the protocols are built. Paths are in smithay's `src/wayland/`.

1. **`unlocked` or `unconfined` for a constraint that was never active.** Every pointer leave
   deactivates the constraint, active or not (`seat/pointer.rs:251-255`,
   `pointer_constraints.rs`, `deactivate()`), and a `oneshot` one is removed by it.
2. **The region and the cursor position hint bypass the commit queue.** The requests write them into
   the constraint (`pointer_constraints.rs:480`, `526`, `533`), and a post-commit hook
   (`pointer_constraints.rs:262`, `333`) takes whatever is there, so a commit that waits can get a
   later value.
3. **Relative pointers are unlimited and kept in one list** (`relative_pointer.rs:112`, `147`,
   `274`), which is gone through for every motion and every destroyed object. They need a limit, as
   in `src/objects.rs`.
4. **Copies of regions are not counted** towards `MAX_KEPT` of `src/limits.rs`.

The crate would therefore want its own dispatch for pointer constraints instead of smithay's
`PointerConstraintsState`.

### The alternative: a lock on linuxkms only

The owner could choose not to wait for Slint. The application would set the libinput hook and wire it
to this crate, which would offer the two globals only when the application says that it does. This
bypasses nothing in Slint and is honest towards clients, but:

* it builds on an unstable API of Slint,
* it covers one backend, and a lock but no confinement,
* it adds public API to this crate.
