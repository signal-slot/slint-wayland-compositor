# Review of the public API before 0.1.0

For the owner, to decide from before publishing. The review changed no sources. Of what it
proposes, the fix of `set_item_position()` ([Q13](#q13-ids-of-toplevels-that-are-gone)) and that of
`activate()` for a refused toplevel ([Q20](#q20-a-toplevel-whose-buffer-is-refused), `92d56e2`)
have been applied since, and `bind()` shows the windows that exist
([Q2](#q2-bind-and-set_event_handler), `aac0606`).

It describes commit `e5a787f` with Slint 1.19.0; line numbers are those of that commit, except
where another commit is named. The tests and `launcher.slint` have moved since: search them by
content. "Tests" are `tests/protocol/main.rs` unless another file is named. *Tried* means that the
change was compiled or run in a copy outside of the repository, see [What was tried](#what-was-tried).

The tables of names were compared again with commit `e811e32`: for Rust with what rustdoc lists
for the library, for `.slint` with the file. Names added since `e5a787f` are in the tables, and
where a finding has changed since, it says "since". [The documentation
faults](#documentation-that-is-wrong-or-missing) name their commits. The findings were not
reviewed anew, except where they say so.

The names were compared once more at `49b2163`, the same way. Only
`WaylandCompositor.pointer-is-finger` (`e260866`) was missing.

Cargo treats 0.1 to 0.2 as a breaking step, so nothing here is final after 0.1.0. What a later
change costs is a 0.2.0 and an edit in every application.

## Decisions worth making before publishing

Most important first. The numbers lead to the details below.

1. **Mark enums and structs `#[non_exhaustive]`** ([Q1](#q1-non_exhaustive)). Without it, every new
   event, field or error is a breaking release. Costs the examples nothing. If it is not done,
   decide before publishing whether `View` gets an id ([Q23](#q23-an-identity-for-view)), and
   `Toplevel` the parent of a dialog ([Q26](#q26-the-window-a-dialog-belongs-to)) and whether its
   size is fixed ([Q28](#q28-a-window-of-one-fixed-size)): those fields too would be a break later.
   For the fields of a toplevel, Q5 is needed as well.
2. **Let an application use `bind()` and get events too, and let `bind()` fail**
   ([Q2](#q2-bind-and-set_event_handler)). Today it is one or the other.
3. **A type for the id of a toplevel** ([Q3](#q3-raw-u32-ids)). Can only be introduced by breaking
   every signature that has one. Costs the examples one line.
4. **Remove two `From` implementations on protocol types** ([Q4](#q4-from-for-protocol-types)). They
   make the version of `wayland-protocols` part of this API by accident. Costs nothing.
5. **Say which part of the module `ui` is API** ([Q5](#q5-the-module-ui)). It exposes internals of
   Slint that can be neither hidden nor kept stable. Needs a paragraph of documentation.
6. **A type for the edges of a resize** ([Q6](#q6-edges-as-a-bit-mask)). `.slint` cannot take a bit
   mask apart.
7. **One name for one thing** ([Q7](#q7-names-that-differ-between-rust-and-slint)). Renaming the
   `.slint` callbacks costs the examples five lines, their tests 21, and one line of the README.

Three things that trying the proposals left open are for the owner to decide:

- **The name of one callback** ([Q7](#q7-names-that-differ-between-rust-and-slint),
  [Q9](#q9-stacking-that-cannot-be-taken-back)). Q7 calls it `set-item-stacking`, the rename of Q9
  `item-drop-order`. It is now `item-stacked`. The trial of all together took the property
  `drop-order` with the callback `set-item-stacking`, which matches Rust.
- **What a handler set after `bind()` is told about windows that exist**
  ([Q2](#q2-bind-and-set_event_handler)).
- **Whether the `Option` of [Q9](#q9-stacking-that-cannot-be-taken-back) goes in before 0.1.0.** It
  changes the signature of `set_item_stacking()`, so adding it later is a break.

The other questionable items (Q8 to Q15) are smaller. "As it is" is a defensible answer to each.
[Q16](#q16-closing-a-menu-from-outside-of-the-toplevels) is an addition that can also come later.

[Q17](#q17-the-size-from-before-maximizing) to [Q19](#q19-whether-there-is-a-keyboard), and what
was added to Q2, Q9, Q11 and Q12, were found later, at commit `6cbb55c`. Each says whether it has
to be decided before 0.1.0.

[Q20](#q20-a-toplevel-whose-buffer-is-refused) and
[Q21](#q21-the-area-menus-have-to-stay-in) were added at commit `e584b58`, from reading the sources.
Of them, what `toplevels` and `ToplevelRemoved` mean for a refused window (Q20) is to be decided
before 0.1.0.

[Q22](#q22-copy-on-textinput) was added at commit `e811e32`. It is to be decided before 0.1.0.

[Q23](#q23-an-identity-for-view) and [Q24](#q24-frames-without-bind), and what was added to Q2 and
Q10, come from a compositor written with `set_event_handler()` alone; they were checked against the
sources at commit `317acd8`. Q23 is to be decided before 0.1.0, unless Q1 is done. Q24 can wait.

[Q25](#q25-whether-an-item-is-shown) was added at commit `631b827`, from a change that was made and tested on commit
`cecc425` and is not in the repository. It adds names and changes none. Its method and callback can
wait, but its property on `ShellSurfaceItem` is safe only before 0.1.0.

[Q26](#q26-the-window-a-dialog-belongs-to) and
[Q27](#q27-a-clipboard-that-outlives-its-program) come from changes that were made and tested on
commits `18f7b46` and `5f60806` and are not in the repository. Q26 adds fields and is to be decided
before 0.1.0, unless Q1 is done and Q5 says that fields may be added to `ui::WaylandToplevel`. Q27
adds a method and can wait.

[Q28](#q28-a-window-of-one-fixed-size) and [Q29](#q29-a-window-without-a-decoration) come from
programs that were tried in the launcher at commit `18f7b46`. Neither field named in them was
built. Q28 adds a field and is to be decided before 0.1.0, on the same terms as Q26. Q29 proposes to
add none; if one is wanted all the same, those terms hold for it too.

[Q30](#q30-an-item-that-only-shows) to [Q33](#q33-the-feature-bind-wayland-display), and what was added to
Q13 and [Q25](#q25-whether-an-item-is-shown), come from later trials of `ShellSurfaceItem` (commit `317acd8`), of the backends
(`cecc425`) and of ids that are used again. What they say of the code was read again at commit
`a90477c`. Of these:

- **Decide before publishing:** the default and the name of the feature (Q33). The name cannot be
  changed later without a break, and taking a default away is one.
- **Decide before publishing only if wanted in that form:** a property on `ShellSurfaceItem` for items
  that only show (Q30; a component of its own can come later), and, of Q25, frame callbacks slowed by
  themselves for a window no item shows, or `None` for `set_item_position()`.
- **Can wait:** ids used again (Q13), transforms (Q31) and several windows (Q32), as long as the
  changes add names. For Q32 the documentation should say before publishing what happens today.

[Q34](#q34-the-leave-that-waits-after-a-tap) and
[Q35](#q35-whether-a-button-is-down-in-a-window) come from making `examples/launcher` usable by
touch, and were tried at `145ff82`. A name they add to `ShellSurfaceItem` is safe only before 0.1.0:
that is the form Q35 names first. Q34, in the form it names first, and the other form of Q35 can
wait.

What Q1 to Q15 cost, each tried alone:

- `examples/`: no proposal tried needs more than five changed lines in the sources there; Q1, Q4,
  Q5, Q12, Q20 and Q22 need none. Their tests need more: Q7 21 lines, Q6 about 29 as tried, and a
  few more in `examples/minimal/tests/windows.rs` since.
- The library: Q2 with a handler next to the UI (about 100 lines; its `Result` alone about 37) and
  Q3 (about 75) are the largest changes. Q7 takes 48, Q6 40, the others tried about 35 or fewer.
- Two depend on others. The event of Q8 reaches an application that uses `bind()` only with Q2. With
  Q1 done first, Q8 needs no change in the tests.
- Q2 needs a decision on what happens to windows that already exist.

## All items

*keep*: nothing found that calls for a breaking change. *Qn*: questionable, see there.

### Rust: types

| Item | Verdict |
|---|---|
| `View` | Q1 |
| `View::x`, `y`, `width`, `height`, `image`, `popup` | keep |
| `View`, an identity (missing) | Q23 |
| `Toplevel` | Q1 |
| `Toplevel::id` | Q3, Q13 |
| `Toplevel::pid` | Q12 |
| `Toplevel::parent`, `modal` (missing) | Q26 |
| `Toplevel::title`, `app_id`, `width`, `height` | keep |
| `Toplevel::activated`, `input_method`, `moving`, `minimized`, `resizing` | keep |
| `Toplevel::server_decorated` | keep; what `false` leaves open: Q29 |
| `Toplevel::fixed_size` (missing) | Q28 |
| `Toplevel::maximized`, `fullscreen` | Q17 |
| `Toplevel::resize_edges` | Q6 |
| `Toplevel::input_x`, `input_y`, `input_width`, `input_height` | keep |
| `Toplevel::views` | keep |
| `Event` | Q1 |
| `Event::ToplevelChanged` | keep |
| `Event::ToplevelRemoved` | Q3, Q20 |
| `Event::CursorChanged`, `IdleInhibitedChanged`, `TextInputChanged` | keep |
| `Event::InputMethodConnectedChanged` (added since `e5a787f`) | keep |
| `Event::DragChanged` with `active`, `icon` | Q1 (fields of a variant) |
| `Event::DragMoved` with `x`, `y` | Q1 (fields of a variant) |
| `Event::BufferRefused` | Q2 (does not reach an application that uses `bind()`) |
| `BufferRefusal` | Q1 |
| `BufferRefusal::toplevel` | Q3 |
| `BufferRefusal::reason` | keep |
| `RefusalReason` with `TooLarge`, `MemoryLimit` | Q1 |
| `Cursor` with `Hidden`, `Named` | Q1; the variants themselves: keep |
| `Cursor::Image` with `image`, `hotspot_x`, `hotspot_y`, `width`, `height` | Q1 (fields of a variant) |
| `DragIcon` | Q1, and Q5 for its name |
| `DragIcon::image`, `offset_x`, `offset_y`, `width`, `height` | keep |
| `TextInput` | Q1, Q22 |
| `TextInput::toplevel` | Q3 |
| `TextInput::enabled`, `cursor`, `purpose`, `hints`, `is_sensitive()` | keep |
| `TextCursor` with `x`, `y`, `width`, `height` | keep, also without `#[non_exhaustive]`: a rectangle is complete |
| `TextInputPurpose` with `Normal`, `Alpha`, `Digits`, `Number`, `Phone`, `Url`, `Email`, `Name`, `Password`, `Pin`, `Date`, `Time`, `DateTime`, `Terminal` | Q1, Q4 |
| `TextInputPurpose::name()` | keep |
| `TextInputHints` with `completion`, `spellcheck`, `auto_capitalization`, `lowercase`, `uppercase`, `titlecase`, `hidden_text`, `sensitive_data`, `latin`, `multiline` | Q1, Q4 |
| `Error` with `Display`, `Socket`, `EventLoop` | Q1, Q11 |
| `MAX_SIZE` | Q10 |

### Rust: trait implementations

Derived and written ones. What the compiler adds by itself is left out: none of the types that hold
an `Image`, and not `Compositor`, can go to another thread.

| Types | Traits | Verdict |
|---|---|---|
| `View`, `Toplevel`, `Event`, `Cursor`, `DragIcon` | `Clone`, `Debug` | keep; `PartialEq` can be added |
| `BufferRefusal` | `Clone`, `Copy`, `Debug`, `PartialEq`, `Eq` | keep; `Copy` allows no `String` or `Vec` field later, and none is expected here |
| `RefusalReason` | `Clone`, `Copy`, `Debug`, `PartialEq`, `Eq` | keep; `Hash` can be added |
| `TextInput` | `Clone`, `Copy`, `Debug`, `Default`, `PartialEq` | Q22 |
| `TextCursor` | `Clone`, `Copy`, `Debug`, `Default`, `PartialEq` | keep |
| `TextInputPurpose`, `TextInputHints` | `Clone`, `Copy`, `Debug`, `Default`, `PartialEq`, `Eq` | keep; `Hash` can be added |
| `TextInputPurpose`, `TextInputHints` | `From` the types of the protocol | Q4 |
| `Error` | `Debug`, `Display`, `std::error::Error` | keep, see Q11 |
| `Compositor` | `Clone`, `Debug` | keep |

### Rust: `Compositor`

`Compositor` itself (`Clone`, `Debug`, bound to its thread): keep.

| Method | Verdict |
|---|---|
| `new()` | keep; options can come as another constructor. Without a keyboard: Q19 |
| `socket_name()` | keep |
| `bind()` | Q2, Q32 |
| `set_event_handler()` | Q2, Q24 |
| `spawn_program()`, `spawn_shell_command()`, `spawn_input_method()` | Q12 |
| `add_input_method()` | keep; `UnixStream` is from the standard library |
| `gpu_buffers_unavailable_reason()` | Q8 |
| `idle_inhibited()` | keep |
| `input_method_connected()` (added since `e5a787f`) | keep |
| `set_output_size()` | Q10 |
| `set_output_scale()` | keep |
| `set_shm_memory_limit()`, `set_gpu_memory_limit()` | keep; getters can be added |
| `set_clipboard_kept()` (missing) | Q27 |
| `activate()`, `close()`, `resize()`, `set_maximized()`, `set_fullscreen()`, `set_minimized()` | Q3; returning nothing: Q13 |
| `resize_drag()` | Q3, Q7 |
| `set_item_position()` | Q3, Q7, Q13 |
| `set_item_stacking()` | Q3, Q7, Q9 |
| `set_item_shown()` (missing) | Q25 |
| `forget_item_position()` (missing) | Q25 |
| `set_item_transform()` (missing) | Q31 |
| `set_stacking_order()` | Q3 |
| `pointer_motion()` | Q3, Q7 |
| `pointer_leave()`, `pointer_axis()`, `release_keys()` | Q7 |
| `pointer_button()` | Q14 |
| `key()` | Q14 |
| `commit_text()`, `set_preedit_text()`, `delete_surrounding_text()` | keep |

### Rust: the module `ui`

| Item | Verdict |
|---|---|
| `ui` | Q5 |
| `ui::WaylandCompositor`, with `get_*`, `set_*`, `on_*` and `invoke_*` for each property and callback below | Q5 |
| `ui::WaylandToplevel`, `ui::WaylandView` | Q5 |
| `ui::DragIcon`, with `new()`, `slint::ComponentHandle`, `slint::Global` and the other traits Slint generates for a component | Q5 |
| `ui::InnerWaylandCompositor`, `ui::InnerFluentPalette_3`, `ui::wayland_compositorSharedGlobals` | Q5 |

`ShellSurfaceItem` has no Rust type there. `ui::WaylandView` and `ui::WaylandToplevel` have `Clone`,
`Debug`, `Default` and `PartialEq`, and `ui::WaylandCompositor` has `slint::Global` for whatever
component uses it.

### `.slint`: structs

| Item | Verdict |
|---|---|
| `WaylandView` with `x`, `y`, `width`, `height`, `image`, `popup` | keep; an identity can be added later, Q23 |
| `WaylandToplevel` | keep; new fields break no `.slint` code |
| `WaylandToplevel.id` | keep as `int`, see Q3; used again: Q13 |
| `WaylandToplevel.pid` | keep |
| `WaylandToplevel.parent`, `modal` (missing) | Q26 |
| `WaylandToplevel.title`, `app-id`, `width`, `height` | keep |
| `WaylandToplevel.activated`, `input-method`, `moving`, `minimized`, `resizing` | keep |
| `WaylandToplevel.server-decorated` | keep; what `false` leaves open: Q29 |
| `WaylandToplevel.fixed-size` (missing) | Q28 |
| `WaylandToplevel.maximized`, `fullscreen` | Q17 |
| `WaylandToplevel.resize-edges` | Q6 |
| `WaylandToplevel.input-x`, `input-y`, `input-width`, `input-height` | keep |
| `WaylandToplevel.views` | keep |

### `.slint`: the global `WaylandCompositor`

| Property | Verdict |
|---|---|
| `socket-name`, `toplevels`, `idle-inhibited` | keep |
| `input-method-connected` (added since `e5a787f`) | keep |
| `cursor-name`, `cursor-image`, `cursor-hotspot-x`, `cursor-hotspot-y`, `cursor-width`, `cursor-height` | keep; who draws the image: Q18 |
| `text-input-active`, `text-input-toplevel`, `text-input-x`, `text-input-y`, `text-input-width`, `text-input-height`, `text-input-sensitive` | keep |
| `text-input-purpose` | Q15 |
| `drag-active`, `drag-icon`, `drag-icon-width`, `drag-icon-height`, `drag-icon-offset-x`, `drag-icon-offset-y`, `drag-x`, `drag-y` | keep |
| `pointer-is-finger` (added since `e5a787f`) | keep; `in-out`, as `ShellSurfaceItem` sets it, like the callbacks of Q14 that only an item calls |

All of them but `pointer-is-finger` are `in`, so `.slint` code of an application can overwrite
those too (tried). `out` would prevent that, but makes the setters in Rust private, and `bind()` no
longer compiles (tried). Keep `in`; the comment in the file already says that applications only
read them.

| Callback | Verdict |
|---|---|
| `activate`, `close`, `resize`, `set-fullscreen`, `set-maximized`, `set-minimized` | keep |
| `launch-program`, `launch-shell-command` | Q7, Q12 |
| `pointer-moved`, `pointer-left`, `pointer-scrolled` | Q7; being in this global: Q14 |
| `pointer-button`, `key` | Q14 |
| `item-moved`, `item-stacked`, `keys-released`, `resize-dragged` | Q7; being in this global: Q14; `item-moved` in a transformed item: Q31 |
| `item-shown` (missing) | Q25 |
| `item-gone` (missing) | Q25 |
| `item-transformed` (missing) | Q31 |
| `commit-text`, `set-preedit-text`, `delete-surrounding-text` | keep |

### `.slint`: components

| Item | Verdict |
|---|---|
| `ShellSurfaceItem` | Q18, Q30, Q31, Q32 |
| `ShellSurfaceItem.toplevel`, `move-enabled`, `has-focus` | keep |
| `ShellSurfaceItem.focus-on-create` | keep; note that by default every new window takes the focus, while xdg-activation makes other windows earn it with a token |
| `ShellSurfaceItem.stacking` | Q9 |
| `ShellSurfaceItem.shown` (missing) | Q25 |
| `ShellSurfaceItem.interactive` (missing) | Q30 |
| A way to have the leave after a tap told at once (missing) | Q34 |
| Whether a button is down in a window (missing) | Q35 |
| `ShellSurfaceItem.pressed()` | Q15 |
| `ShellSurfaceItem.dragged()` | keep |
| `ShellSurfaceItem.activate()` | keep |
| `ShellSurfaceItem.width`, `height`, `x`, `y`, built into every element | keep; the item binds its size to the toplevel's, and writes `x` and `y` itself while `move-enabled`, which ends a binding a UI had on them |
| `ShellSurfaceItem.focus()`, `clear-focus()`, built in and forwarded to the item's `FocusScope` | keep; they move Slint's focus only, `activate()` is what moves the client's keyboard too |
| `DragIcon` | keep; no properties, callbacks or functions of its own |

### Cargo features

| Feature | Verdict |
|---|---|
| `bind-wayland-display` | Q33 |

## What breaks whom

| Change | `.slint` code of users | Rust code of users |
|---|---|---|
| A field added to a `.slint` struct | no, a literal may leave fields out (tried) | only literals of `ui::Wayland…` without `..Default::default()` |
| A property or callback added to `WaylandCompositor` | no | no |
| Anything public added to `ShellSurfaceItem` | **yes**, if the user declared the same name on the item or in a component that inherits it: "Cannot override property" (tried) | no |
| A private property of `ShellSurfaceItem` | no, users may use the same name (tried) | no |
| An argument added to a callback users handle, like `dragged` | no, handlers may take fewer (tried) | no Rust side |
| An argument added to a callback users call | **yes** (tried) | **yes** |
| A return value added to a callback users call | no (tried as a statement, as the last expression and behind an alias) | only if they set a handler: `bind()` replaces one set before it, one set after it has to return the value (Q2) |
| A component exported after `DragIcon` | no | **yes**, `ui::DragIcon` goes away, see Q5 (tried) |
| A field or variant added to a Rust type | no Rust side | **yes** without `#[non_exhaustive]` |
| A return value added to a Rust method | no Rust side | **yes** for closures that end in the call (tried) |

So `.slint` structs and the global can grow freely. `ShellSurfaceItem` and the Rust types cannot.

## Questionable items

### Q1: `#[non_exhaustive]`

**Problem.** All structs have public fields only, and all enums can be matched without a wildcard.
Each addition is therefore breaking. Additions are likely: the parent of a dialog (Q26), whether a
size is fixed (Q28), minimum and maximum size, the request for a window menu, whether buffers on the
GPU can be used (Q8), a reason of its own for a buffer that cannot be read (now part of
`TooLarge`), an identity for a view (Q23).

**Proposal.** `#[non_exhaustive]` on `Event`, `Error`, `RefusalReason`, `Cursor`,
`TextInputPurpose`, `Toplevel`, `View`, `BufferRefusal`, `DragIcon`, `TextInput` and
`TextInputHints`. The attribute on an enum does not cover the fields of its variants. For
`Event::DragChanged`, `Event::DragMoved` and `Cursor::Image`, put it on the variants too.

Users can then no longer build these structs, only read them. `TextInput` and `TextInputHints`
still have `Default`. A `.slint` struct cannot have the attribute: with
`@rust-attr(non_exhaustive)`, literals in the user's `.slint` code no longer compile (tried).

**Breaks.**
- `examples/`: nothing (tried).
- Tests: the `match`es in `Fixture::new` and in `names` of `late_handler.rs` need a wildcard.
  Literals have to become comparisons of fields in `main.rs`, `refusals.rs`, `gaps_windows.rs`,
  `minimized_pictures.rs` and `text_input_old.rs` (tried at `d999c35`, about 50 lines). With
  `TextCursor` marked as well, also 531, 537 and 583 of `main.rs` (tried). With the variants marked, patterns in
  `main.rs`, `late_handler.rs`, `random_requests.rs` and `viewport_children.rs` need `..` (tried).

### Q2: `bind()` and `set_event_handler()`

**Problem.**
- There is one handler, and `bind()` takes it (`src/lib.rs:1136`). An application that uses `bind()`
  cannot get events. `BufferRefused` goes to standard error (949), and the hints of a text field
  other than "sensitive" go nowhere.
- `set_event_handler()` after `bind()` stops the updates of the UI, without an error.
- A handler that replaces another does not learn about toplevels that exist. A second handler was
  told about none, until the client drew again (tried). The first handler does get what is current
  (since `6caf248`), and another `bind()` shows all toplevels (since `aac0606`). Since `997750a` a
  new handler also gets, in order, what none has received yet. No method lists the toplevels.
- `bind()` returns nothing. It drops the error of `set_rendering_notifier()` (1020), so an
  application with a notifier of its own is not told about the conflict. With FemtoVG its notifier is
  replaced, with Skia that of the compositor is refused, and clients get no buffers on the GPU (both
  read in the sources of the renderers). A `Result` later would be a breaking change.

**Proposal.**

```rust
/// Err if the window has a rendering notifier that is not that of this compositor.
/// A renderer without notifier is no error: clients use shared memory then.
pub fn bind<C>(&self, component: &C) -> Result<(), BindError>;

#[non_exhaustive]
pub enum BindError { RenderingNotifierTaken }

/// Told in addition to the UI that bind() keeps up to date. Of what happened before, see below.
pub fn set_event_handler(&self, handler: impl FnMut(Event) + 'static);
```

**What an application without `bind()` has to do itself.** With events only, it has to rebuild what
`bind()` does for the cursor, which Slint applies one pointer event late (`CursorNudge`), for the
pointer that rests while windows change (`src/resting_pointer.rs`) and for the size and scale of the
output, which follow the window. In a trial program that was about 60 lines. A handler next to
`bind()` would spare most applications that.

**To decide: windows that exist already.** As sketched, the handler is told "in addition" only of
what happens from then on. Events are delivered once: a handler set after `bind()` was not told of
the window that the UI had (tried). Either what exists is repeated to a later handler too, or the
order is documented: a handler set before `bind()` is told everything that is current. With a
repeat, a first handler set after `bind()` was told of both windows that existed, and the UI went on
(tried at `d999c35`).

**What the error cannot do.** `bind()` can return the error (tried). It has to remember which
windows have its own notifier: binding to such a window again also gets `AlreadySet`. With FemtoVG,
finding out that the window has a notifier replaces it: after the failed `bind()`, that of the
application was not called once (tried). `Err` reports the damage and does not prevent it. A
notifier that is set after `bind()` cannot be reported by `bind()` at all, and with FemtoVG it
replaces that of the compositor (read in the sources of the renderer).

Taking the notifier is acceptable: Slint has only one, and buffers on the GPU need it. A way to
pass it on to the application can be added without breaking. So can `toplevels() -> Vec<Toplevel>`.

**Failed launches.** What `launch-program` and `launch-shell-command` cannot start is printed to
standard error too (`src/lib.rs:1324` and `1331`, lines of `6cbb55c`). The UI learns nothing, and
the handler sketched above would not either, as this is no `Event`. Today an application can set its
own handler for either callback after `bind()`, which replaces that of the crate, and call
`spawn_program()` itself; or it uses a callback of its own (read, not tried with a replaced
handler). Proposal: `Event::LaunchFailed { program: String, error: String }`, for the handler that
is told next to the UI. A missing command in a shell command line is no such failure: `sh` starts
and complains itself. For telling `.slint` code, see Q12.

**If a handler can be set next to `bind()`** (lines of `6cbb55c`):
- Its events must not be delivered while Slint renders, as they are now for any handler. Leaving out
  `BeforeRendering` is not enough: Slint makes the item of a new window while it draws, and that
  item calls `activate()`, which delivers events. Delivering from a timer of length zero whenever a
  UI is bound works (tried). With FemtoVG, a handler set after `bind()` that hides the window then
  makes Slint panic (run). Today only an application that has given up the updates of the UI gets
  there.
- Since `aac0606`, `bind()` can be called again: the new component shows all toplevels and the old
  one none. `AlreadyBound`, sketched above, is not needed for that, and would refuse what the
  documentation of `bind()` now allows.
- There is no `unbind()` and no shutdown: a bound compositor ends only when its component, and each
  one it was bound to before, is hidden and dropped, as their callbacks hold a `Compositor`. Either
  method can be added later.

**Before 0.1.0?** The `Result` of `bind()`, yes. Telling an application about refused buffers and
failed launches, no: it can come later as a new method that takes a handler next to that of
`bind()`, and `LaunchFailed` as a new variant if Q1 is done.

**Breaks** (`LaunchFailed` breaks nothing in `examples/`).
- `examples/minimal/src/main.rs:11` and `examples/launcher/src/main.rs:139` need a `?`. Without it
  they still compile, with a warning that CI turns into an error. The examples in `README.md` and at
  `src/lib.rs:40` need it too.
- Tests: the calls of `bind()` in `tests/protocol` and in `examples/minimal/tests/client_cursor.rs`
  need an `.unwrap()`, or CI fails on the warning: 12 at `d999c35`, 14 at `3667c2a`. If
  `set_event_handler()` itself is told in addition to the UI, `event_handler_binds_while_it_runs`
  has to expect five calls instead of one.

### Q3: raw `u32` ids

**Problem.** An id is a `u32` like a process id, a button code and a number of characters. The
launcher has both ids and process ids of clients, and the compiler does not tell them apart. "No
toplevel" is `None` in `TextInput::toplevel` and zero in `text-input-toplevel`.

The cast to `int` in `.slint` is no problem in practice. Ids count up from 1, so they stay positive
for two billion windows, and the cast back restores the value.

**Proposal.** Keep `int` in `.slint`, which has no such types. In Rust:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ToplevelId(u32);
impl From<ToplevelId> for i32 { … }  // for what .slint calls id
impl From<i32> for ToplevelId { … }  // an id that does not exist is fine, see Q13
```

in `Toplevel::id`, `Event::ToplevelRemoved`, `BufferRefusal::toplevel`, `TextInput::toplevel` and
all methods that take an id; `set_stacking_order(&self, ids: &[ToplevelId])`. As sketched,
`ToplevelId` has no `Display`: an application can only log it with `{:?}`, and the library's own
message about a refused buffer (`bind()`) has to print the number inside.

**Breaks.**
- `examples/launcher/src/main.rs`, `Windows::activate`: `id as u32` becomes `id.into()` (tried, the
  only place).
- Tests: about 75 lines in 23 files of `tests/protocol/` that name `u32` for an id, make ids up or
  cast them (tried at `d999c35`). `event_handler.rs` sorts ids, for which `ToplevelId` has no `Ord`.

### Q4: `From` for protocol types

**Problem.** `impl From<ContentPurpose> for TextInputPurpose` and
`impl From<ContentHint> for TextInputHints` (`src/text_input.rs:114` and `160`) are public. The
source types belong to `wayland-protocols`, as smithay re-exports them. A new version of either is
then a breaking change of this crate. They are the only place where smithay shows in the API.

**Proposal.** Private functions instead, for example
`pub(crate) fn from_protocol(purpose: ContentPurpose) -> Self`.

**Breaks.** Nothing in `examples/` or the tests. Only `TextInputs::changes()` uses them.

The types of Slint in the API (`Image`, `EventLoopError`, `ComponentHandle`, `Global`) are there on
purpose. They tie the major version of this crate to that of Slint, which the generated code does
anyway.

### Q5: the module `ui`

**Problem.**
- It has everything Slint generates. `InnerWaylandCompositor`, `InnerFluentPalette_3` and
  `wayland_compositorSharedGlobals` are internals with public fields, and their names may change with
  any release of Slint.
- They cannot be made private: the code Slint generates for the user's crate names
  `ui::InnerWaylandCompositor` and `ui::wayland_compositorSharedGlobals`.
- `ui::DragIcon` is an accident. Slint generates a Rust type for the last exported component of the
  file. An export added after it replaces the type with its own (tried). It also has the name of the
  unrelated struct `DragIcon` in the root of the crate.
- `ui::WaylandToplevel` and `ui::WaylandView` can be built by users, so a new field breaks literals.

**Proposal.** Document at `pub mod ui`:

> Covered by semantic versioning are `WaylandCompositor` with its `get_`, `on_` and `invoke_`
> methods and `set_pointer_is_finger()`, and reading `WaylandToplevel` and `WaylandView`. Fields may
> be added to these two: build them with `..Default::default()`. Everything else is there for
> generated code only.

With Q6, `WaylandResizeEdges` belongs into that paragraph as well, and with Q15,
`WaylandTextInputPurpose`.

Optionally rename the Rust struct to `DragImage`, which leaves `DragIcon` to the component.

**Breaks.** The documentation breaks nothing. The rename breaks no example, and lines 16 and 38 of
the tests.

### Q6: edges as a bit mask

**Problem.** `resize_edges: u32` and `resize-edges: int` are the numbers of
`xdg_toplevel.resize_edge`. `.slint` has no bit operators, so `ShellSurfaceItem` compares with every
sum that contains an edge (`ui/wayland-compositor.slint:373` and `379`). Everybody who writes an item
of their own has to do the same.

**Proposal.**

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResizeEdges { pub top: bool, pub bottom: bool, pub left: bool, pub right: bool }
```

```slint
export struct WaylandResizeEdges { top: bool, bottom: bool, left: bool, right: bool }
```

**Breaks.** `examples/minimal/ui/main.slint:51` and `examples/launcher/ui/launcher.slint:877`, which
compare with zero. Tests: `main.rs`, `border_subsurfaces.rs`, `bound_ui.rs`, `busy_client.rs`,
`drag_goes_on.rs`, `gaps.rs`, `hostile_moves.rs`, `input_region.rs`, `resize_drift.rs`,
`shell_answers.rs` and `unmap.rs` in `tests/protocol/`, and in `examples/`
`launcher/tests/windows.rs`, `launcher/tests/keyboard.rs`, `minimal/tests/windows.rs`,
`minimal/tests/shell_surface_item.rs` and `minimal/tests/resize_frames/mod.rs` (lines of `3667c2a`;
tried at `d999c35`, where the comparison of `examples/minimal/ui/main.slint` and the lines of
`minimal/tests/windows.rs` did not exist yet).

### Q7: names that differ between Rust and `.slint`

**Problem.** The same operation has two names:

| Rust | `.slint` |
|---|---|
| `pointer_motion` | `pointer-moved` |
| `pointer_leave` | `pointer-left` |
| `pointer_axis` | `pointer-scrolled` |
| `release_keys` | `keys-released` |
| `resize_drag` | `resize-dragged` |
| `set_item_position` | `item-moved` |
| `set_item_stacking` | `item-stacked` |
| `spawn_program` | `launch-program` |
| `spawn_shell_command` | `launch-shell-command` |

The past tense reads like something the global tells the UI. It is the UI that calls these, like
`activate` and `resize`.

**Proposal.** Give the `.slint` callbacks the names of the Rust methods: `pointer-motion`,
`pointer-leave`, `pointer-axis`, `release-keys`, `resize-drag`, `set-item-position`,
`set-item-stacking`, `spawn-program`, `spawn-shell-command`.

**Breaks.** `examples/launcher/ui/launcher.slint` calls `pointer-left` (79, 142, 168) and
`item-moved` (1083), `examples/minimal/ui/main.slint:380` calls `launch-program`, and
`README.md:333` names `pointer-left()`. Tests: 21 lines in `examples/` and four in
`tests/protocol/bound_ui.rs` (lines of `3667c2a`; tried at `d999c35`). The other way round, renaming
the Rust methods would change more than 450 lines of the tests.

### Q8: `gpu_buffers_unavailable_reason()`

**Problem.** A question answered with "why not", as text only a person can use. It is not known
before the first frame, and no event tells when it is. Both examples therefore guess a time and ask
once.

**Proposal.**

```rust
pub fn gpu_buffers(&self) -> GpuBuffers;
#[non_exhaustive]
pub enum GpuBuffers { NotKnownYet, Available, Unavailable(String) }
// and Event::GpuBuffersChanged(GpuBuffers)
```

With Q1 decided, this can also be added later next to the old method.

The event alone does not end the guessing in the examples: they use `bind()`, which takes the only
handler, so they need Q2 as well.

`NotKnownYet` needs a way to end with every renderer. With Slint's software renderer and with Skia's,
Slint never calls a rendering notifier, so that nothing would ever end it. For the former,
`set_rendering_notifier()` returns an error, which `bind()` ignores today. For Skia's it returns
`Ok`, so another signal is needed, such as no call of the notifier by the time some frames should
have been drawn.

**Breaks.** If the old method is removed: `examples/minimal/src/main.rs:21` and
`examples/launcher/src/main.rs:143`. `examples/launcher/README.md` mentions it. Tests: the new event
needs an arm in the `match`es in `Fixture::new` (`main.rs`) and in `names` (`late_handler.rs`),
unless Q1 has put wildcards there.

### Q9: stacking that cannot be taken back

**Problem.** A negative `stacking` of `ShellSurfaceItem` means "not told", and going back to one does
not take back what was told. In Rust, a negative `z` is a valid one: the tests use `i32::MIN` as the
lowest. For a single toplevel there is no way back at all, only `set_stacking_order()` for all.

**Proposal.** `pub fn set_item_stacking(&self, id: ToplevelId, z: Option<i32>)`. The item always
tells, and `bind()` turns a negative value into `None`. In `.slint` only the behaviour changes, also
that of `item-stacked` for whoever calls it: its comment says that a negative `z` counts as told,
which would no longer be true.

**Breaks.** Nothing in `examples/`: their values are never negative. Tests: nine calls in `main.rs`,
one in `random_requests.rs`, and `position_and_stacking` in
`examples/minimal/tests/shell_surface_item.rs`, which expects that a negative value tells nothing
(tried).

**The name suggests raising.** `stacking` only tells the compositor where something that is dragged
arrives. It raises nothing: the UI has to give the item, or what it is part of, a `z` and tell the
same number, as `examples/minimal/ui/main.slint` does with `z: self.stacking` (line 200 of
`6cbb55c`). The documentation of the property says so since. The item cannot do it for a UI that
wraps it in a frame, where the `z` belongs on the frame. Proposal: keep the behaviour, and either
keep the name or rename the property and its callback to say that they report, for example
`drop-order` and `item-drop-order`. A default `z` on the item from `stacking` is not proposed: it
would change what is drawn above what in a UI that sets only `stacking`.

**Before 0.1.0?** The rename, yes: it breaks `examples/minimal/ui/main.slint:299` and
`examples/launcher/ui/launcher.slint:1237`, three lines of the tests of `examples/minimal` and one of
`examples/launcher/tests/windows.rs` (lines of `3667c2a`; tried at `d999c35`), and every UI like
them. Keeping the name needs no change. With Q7, the callback needs one name for both. The `Option`
changes the signature of a method, so it is a break later, too.

### Q10: `MAX_SIZE` and `set_output_size()`

**Problem.** Three types for a length: `resize()` takes `f32`, `set_output_size()` takes `u32`, and
`MAX_SIZE` is an `i32` that has to be cast for either. As a public constant its value is a promise,
but nobody needs it, as both methods clamp.

**Proposal.** `pub fn set_output_size(&self, width: f32, height: f32)`, and `pub(crate)` for
`MAX_SIZE` with the number in the documentation.

The `u32` also leaves the rounding to the caller, who gets a `f32` from Slint. In a trial program at
a scale of 1.5, a length of 666.67 that was cut off to 666 had clients told 999 pixels, where
`bind()` rounds to 667 (`src/lib.rs:1761`, line of `317acd8`) and they are told 1001. That speaks for
`f32`, with the crate rounding as `bind()` does.

**Breaks.** `examples/minimal/src/main.rs:55` and `examples/launcher/src/main.rs:401`, which cast to
`u32`, and the calls of `set_output_size()` in eight files of `tests/protocol/` (lines of `3667c2a`,
read). Since `883f064` the documentation of `pointer_axis()` links to `MAX_SIZE` as well, and needs
the number too. `gaps_more.rs`, `hostile_sizes.rs`, `hostile_xdg.rs`, `popup_edges.rs` and
`scrolling.rs` in `tests/protocol/` import `MAX_SIZE`. The documentation of `set_output_size()` and
`resize()` links to `MAX_SIZE`: rustdoc as CI runs it fails until the number stands there instead
(tried).

### Q11: what `Error` tells

**Problem.** `Display` and `Socket` hold text. That keeps the types of smithay out of the API, which
is good, but a program cannot tell a missing `XDG_RUNTIME_DIR` from 33 taken names. `source()` is not
implemented for `EventLoop`, though there is a source.

**Proposal.** Keep the text and add `#[non_exhaustive]` (Q1), so that a variant can be split off
later. `source()` can be added at any time.

**Breaks.** Nothing in `examples/` or the tests, which only pass errors on.

**Two cases.** The split that is most likely wanted is of `Socket`: the runtime directory is unset
or unusable, or all names are taken. `EventLoop` cannot carry why a backend failed: the crate only
gets `slint::EventLoopError`, which does not say. Creating the window before the compositor gets the
reason from Slint, which the documentation of `Error::EventLoop` now says; the type needs no change.

**Before 0.1.0?** Only `#[non_exhaustive]`. With it, variants can be added later; code that matches
`Socket` for a case that moves to a new variant still compiles, and no longer sees that case.

### Q12: starting programs

**Problem.**
- The `spawn_*` methods return a process id and nothing else. Whether the program still runs cannot
  be asked, so the launcher looks into `/proc` (`examples/launcher/src/main.rs:171`).
- Environment and working directory cannot be set, so the launcher starts `env` (176 to 179).
- No arguments has to be written `[""; 0]`.
- `Toplevel::pid` is zero if unknown, where the other fields have an `Option`.
- `launch-program` returns nothing. `.slint` code cannot find the window of what it started, or
  learn that it did not start.

**Proposal.**

```rust
pub fn spawn(&self, command: std::process::Command) -> std::io::Result<u32>;
pub pid: Option<u32>,  // in Toplevel
```

```slint
callback launch-program(program: string, arguments: [string]) -> int;  // process id, or zero
```

Only `pid` is breaking. The rest can come later.

**Breaks.** `pid`: nothing in `examples/`, which read the `int` of `.slint`. Tests: 149 and 1304. The
return value breaks no `.slint` code (tried).

It does break a Rust handler that an application sets for `launch-program` after `bind()`, the way
to learn of failed launches today (Q2): it has to return the value then. `examples/` set none.

**Errors do not name the program.** The `spawn_*` methods return `std::io::Error` as the standard
library makes it, "No such file or directory" for a missing program. The caller knows what it asked
for, so keeping that is proposed. A type of the crate's own would break every signature.

**Before 0.1.0?** `pid`, yes. A type of its own for the errors, yes, if wanted. The return value of
`launch-program`, only to spare the handlers described above; `.slint` code is not broken later.

### Q13: ids of toplevels that are gone

**Problem.** Methods return nothing, so a caller does not learn that an id is unknown. For a UI this
is right: a window can close at any moment, and there is nothing to do about it. Returning `bool`
later would break closures such as `move |id| compositor.activate(id)` (tried).

There is one bug: `set_item_position()` keeps the position of an unknown id (`src/state.rs:941`),
although the documentation says such calls do nothing. It is never freed, and the toplevel that gets
the id later starts with it. `set_item_stacking()` checks for this.

**Proposal.** Keep the signatures. Add `toplevel(id) -> Option<Toplevel>` when somebody needs to ask.
Fix `set_item_position()`, which is not breaking.

**Since:** `set_item_position()` is fixed (`17fb880`): like `set_item_stacking()`, it keeps nothing
for an unknown id. The bug described above is gone, the rest stands.

**Breaks.** Nothing in `examples/` or the tests.

**Ids are used again. Problem.** Ids count up to `i32::MAX` and then start over at 1, passing over
those still in use (`State::new_id()`). An application that keeps an id after `ToplevelRemoved`, or
after the row has left `toplevels`, can later find it naming another window, and `close()` or
`activate()` then act on that one. It takes about two billion windows, which a client can make and
destroy as it likes; how long that takes was not measured. The documentation of `Toplevel::id` says
so, the comment of `WaylandToplevel.id` does not. Ids also no longer tell which window is older.
`ToplevelRemoved` alone does not say that an id is free: a window that hid itself, or whose buffer
was refused, comes back with the same one (Q20).

**Proposal.** Keep it, as `.slint` has no wider integer. Say in the comment of `WaylandToplevel.id`
what `Toplevel::id` says, and that what an application keeps about a window should be dropped when it
goes. An identity that is never used twice would be a field of its own, proposed name `unique_id: u64`
in `Toplevel`.

**Before 0.1.0?** No. The comment can change at any time. The field breaks nothing later once Q1 is
done.

**Breaks.** Nothing in `examples/`. They keep ids: the launcher in `Windows::used`,
`Launcher.chosen`, `Launcher.panned`, the two `covering` properties and the keyboard's `toplevel` and
`called-for`, and `examples/minimal` in `asked-id`. Some are never cleared, so after a wrap a new
window could be taken for the old one (read, not run).

### Q14: raw input in the global

**Problem.**
- Applications need `key`, for an on-screen keyboard. `examples/launcher` also calls `pointer-left`
  and `pointer-button` to close menus (Q16) and to keep drags off its own controls, and `item-moved`
  when a window opens. The others are for `ShellSurfaceItem`, and look as if applications should
  call them.
- `pointer-button` casts an `int` to `u32` without a check. A button of -1 reaches the client as
  4294967295 (tried).
- `key` takes the text of a Slint key event, including Slint's private characters for special keys.
  Keys without such a text cannot be sent.

**Proposal.** Keep all of them: an item other than `ShellSurfaceItem` needs them. Move the
callbacks that only an item calls to a section of their own with a comment saying so. Ignore
negative buttons in `bind()`. Button codes are what Wayland uses, and a type for them would only
wrap the number. A method for key codes can be added next to `key()`.

A second global, `WaylandInput`, works too (tried), but `bind()` then no longer compiles for a UI
that does not use it, for example one without `ShellSurfaceItem` (tried). That is not worth it.

**Breaks.** Nothing in `examples/` or the tests. The second global would not break them either.

### Q15: two smaller names in `.slint`

**`text-input-purpose` is a string.** A misspelled purpose is never equal, and nobody is told. An
enum works through the library import (tried):

```slint
export enum WaylandTextInputPurpose { normal, alpha, digits, number, phone, url, email, name,
    password, pin, date, time, datetime, terminal }
in property <WaylandTextInputPurpose> text-input-purpose;
```

Breaks `examples/minimal/ui/keyboard.slint:83` and `84` and
`examples/launcher/ui/keyboard.slint:313`, `333`, `343` and `363`; the import of each has to name
the enum too, in the same statement. Tests: `examples/launcher/tests/keyboard.rs:197` and `207`,
which set it as a string (lines of `3667c2a`, read).

**`ShellSurfaceItem.pressed()` is a callback.** In `TouchArea`, `pressed` is a property that says
whether a button is down. The item cannot get such a property later, and users cannot declare one
(tried). Proposal: `callback pointer-pressed();`. Breaks `examples/minimal/ui/main.slint:311` and
`examples/launcher/ui/launcher.slint:1253`. Tests:
`examples/minimal/tests/shell_surface_item.slint:38` (lines of `3667c2a`, read).

### Q16: closing a menu from outside of the toplevels

**Problem.** A menu of a client closes when a window of another client, other than an input method,
is pressed. The compositor does not learn of a press on the desktop, a task bar or a title bar that
the UI draws, so the menu stays open and keeps the keyboard. Since `eed9382`, `activate()` of another
toplevel closes it (not a menu of an input method), and so does `set_minimized()` of its own;
`activate()` of its own toplevel leaves it open. The only way
found to close it and leave the windows as they are is to fake a press that hits nothing:
`pointer-left()`, `pointer-button(272, false)`, `pointer-left()`, `pointer-button(272, true)`,
`pointer-button(272, false)` (tried). The first release ends a press that may still count as going
on for a finger that was lifted; a `dismiss_popups()` would not depend on the state of the button.
Both examples do this on a press beside the windows.

**Proposal.** `Compositor::dismiss_popups()` and `callback dismiss-popups();` in
`WaylandCompositor`. The application calls it, as only it knows which presses count: one on an
on-screen keyboard must not close the popup with the text field. An invisible area in
`ShellSurfaceItem` instead misses whatever is above the window, like the task bar (tried).

**Breaks.** Nothing, neither now nor after 0.1.0: it adds a method and a callback of the global
(the launcher compiles unchanged, tried). It does not belong on `ShellSurfaceItem`, where an
addition can break users.

### Q17: the size from before maximizing

**Problem.** When `maximized` or `fullscreen` ends, the UI has to ask for the size the window had
before, so it has to remember it: a client that is left to choose may well keep the large one. A UI
written from the documentation alone asked for 0x0, and its terminal stayed at the maximized size
(run). Both examples keep the size themselves (`floating-width`, `float-width`).

**Since** `9116ab7`, `width` and `height` stay the size from before for a moment (two ticks of the
crate's timer) after a client asks to be maximized or fullscreen, so that a UI can save them in a
`changed` callback even if the client has committed another size along with the request. Since
`9ea772d` the client is not told of the change until the UI calls `resize()`, or for those two
ticks. Neither helps a UI that does not remember the size.

**Should the crate do it?** It can: it sees the size before the UI answers, also when the client
asks by itself. Where the window was stays the UI's business either way, as the crate places
nothing.

**Proposal.** As it is for 0.1.0, which the documentation now says. If wanted later, add something
next to what there is, for example `restore-width` and `restore-height` in `WaylandToplevel`. Do not
change what `resize()` with 0x0 means: it leaves the size to the client (except while the toplevel is
maximized or fullscreen, where no zero is sent), and a UI may ask for just that.

**Before 0.1.0?** No. Fields of the `.slint` struct, a method and a callback of the global break
nothing later, and fields of `Toplevel` neither once Q1 is done.

**Breaks.** Nothing in `examples/`. They could drop the lines that remember the size, and perhaps
those that tell a size drawn while filling from a floating one (`filled`, `is-filled()`).

### Q18: the client's cursor picture is part of the item

**Problem.** While `cursor-name` is empty, `ShellSurfaceItem` draws the client's picture as a child
of its own. Whatever is above the item covers the pointer: another window, a task bar, an on-screen
keyboard. A parent with `clip: true` cuts it off. A UI cannot draw it instead: the global does not
say where the pointer is, and the item draws it anyway. This is read from the `.slint` file, not
looked at on screen; the component's comment says the first part.

**Proposal.** A component of its own, `ClientCursor`, that a UI puts on top like `DragIcon`. While
there is one, the items leave the drawing to it; they tell it where the pointer is through a global
that is not exported, like `HeldPress`. Without one, everything stays as it is. It has to be
exported before `DragIcon`, or `ui::DragIcon` goes away (Q5). Not tried.

**Before 0.1.0?** No, as sketched: a new component that a UI opts into breaks nothing. It does if
the items stop drawing the picture without it, or if the choice is a new property of
`ShellSurfaceItem`.

**Breaks.** Nothing in `examples/`. To gain from it, each would add the component next to its
`DragIcon`, with a `z` above everything.

### Q19: whether there is a keyboard

**Problem.** Where xkbcommon finds no keyboard layout, `new()` succeeds and clients get a pointer
and no keyboard (run with an empty XKB directory). The application cannot ask: `key()` just does
nothing.

**Proposal.** `pub fn has_keyboard(&self) -> bool`. Making this an error of `new()` instead would
take the pointer away too.

**Before 0.1.0?** No: a method can be added at any time.

**Breaks.** Nothing in `examples/` or the tests.

### Q20: a toplevel whose buffer is refused

**Problem.** Such a toplevel is alive, but the UI is told that it is gone.

- It does not get the keyboard. If it was active, the focus is handed on in the same update (since
  `8964411`), and `activate()` ignores its id (since `92d56e2`,
  `tests/protocol/refused_use.rs`).
- No state says that it is refused. With `bind()`, `ToplevelRemoved` takes it out of
  `WaylandCompositor.toplevels` and `BufferRefused` goes to standard error. The UI therefore cannot
  offer to close it, or to un-maximize it, which can be what makes it fit again. (An application
  with a handler of its own gets the id with `BufferRefused`, and `close()`, `set_maximized()` and
  `resize()` work with it.)
- When it comes back, it is new to the UI: it is at the end of the model, its item is a new one, so
  the position the UI had for it is lost, and `focus-on-create` gives it the keyboard.

**Proposal.** Keep the toplevel in the model while its buffer is refused, with no views, the size
last told, and `refused: bool` in `Toplevel` and `WaylandToplevel`. The item then lives on, with its
position, and nothing takes the focus when the window is back.

**Before 0.1.0?** Keeping it in the model, yes: it changes what `ToplevelRemoved` and `toplevels`
promise. The field breaks nothing in `.slint` later, and in Rust neither once Q1 is done.

**Breaks.** Nothing in `examples/` fails to compile, and their tests pass. Their frames stay, with
nothing in them, until they show something for `refused` (not looked at). Tests: 25 protocol tests
wait for a refused window to go; four changed lines fix them. The row keeps its place, and the
window does not take the focus when it is back (tried at `d999c35`).

### Q21: the area menus have to stay in

**Problem.** A UI cannot say which part of the window menus and other popups of clients have to stay
in, for example the part above a task bar, or beside a panel. The compositor places a popup where
its client asks. Since `aa05e03` it keeps a popup within the output as far as the client allows, if
it knows where the item of the toplevel is, but the output is the whole window of the UI, so a menu
can still open over or under what the UI draws there.

**Proposal.** `pub fn set_popup_area(&self, x: f32, y: f32, width: f32, height: f32)`, relative to
the window of the UI, or four `length` properties of `WaylandCompositor` that the UI sets, unlike
the others there. Without it, the whole output, as now. As the compositor has to know
where the items are to apply it, it works where `set_item_position()` is told, which
`ShellSurfaceItem` does by itself.

**Before 0.1.0?** No: a method or a property of the global can be added at any time.

**Breaks.** Nothing in `examples/` or the tests. `examples/minimal` could leave out its task bar.

### Q22: `Copy` on `TextInput`

**Problem.** `TextInput` is `Copy`. A field that is not, like the text around the cursor, which the
client tells and the crate keeps already, or the language, can then only be added by taking `Copy`
away, which breaks callers even with Q1. A keyboard that suggests words would ask for the former.

**Proposal.** Remove `Copy` before 0.1.0 and keep `Clone`. The other choice is to keep it and give
such text a method of its own.

**Before 0.1.0?** Yes: `Copy` cannot be taken away later without a break.

**Breaks.** Nothing in `examples/`. The library needs two `.clone()` in `src/text_input.rs`, and the
tests nine, where they copy the value out of a `RefCell`, in `tests/protocol/main.rs`,
`gaps_text.rs` and `text_input_old.rs` (tried at `e811e32`: `cargo check --workspace --all-targets
--all-features`; built and run at `d999c35`).

### Q23: an identity for `View`

**Problem.** A `View` has a place, a size, an image and `popup`, and nothing that says which surface
it is. An application that fills its own model from `Toplevel::views` can only match rows by index.
When a view is added or removed below another, the row of the latter then shows another surface, and
its element, with whatever state it has, goes along with the wrong one. `bind()` does not have the
problem: it gets the surface of each view besides the event (`QueuedEvent::surfaces`) and inserts
and removes rows at their place (`src/view_rows.rs`). An application cannot do the same.

**Proposal.** `pub id: u32` in `View`: the same for as long as the surface exists, and no other view
of the toplevel has it. A view that is left out for a while, like one whose buffer is refused, comes
back with the same id.

The library has no such number yet (lines of `317acd8`). `bind()` compares the `ObjectId`s of
smithay, which are no part of this API. `ObjectId::protocol_id()` is a `u32`, but clients use the
numbers of destroyed objects again, so a new surface could pass for the one that was just destroyed.
A number of the crate's own would do: a counter in `State`, stored with each surface in
`new_surface()` (`src/state.rs:3956`) and read in `collect_views()` (`src/state.rs:1602`). It would
then be unique over all toplevels, which the documentation need not promise. A `u32` comes round
after about four billion surfaces, which clients can make and destroy as they like; `u64` rules that
out. With Q3 it could have a type of its own.

**The `.slint` struct** has the same question: `WaylandView` has no id either. `.slint` code gets the
rows of `bind()`, which mostly keep their surface. A row is set to another one when surfaces change
their order, or one takes the place of another, and code that keeps state per view cannot tell. A
field `id: int` can be added after 0.1.0: it breaks no `.slint` code, and in Rust only literals of
`ui::WaylandView` without `..Default::default()` (Q5).

**Before 0.1.0?** Yes, unless Q1 is done: a new public field breaks callers that build a `View` or
match all its fields. With `#[non_exhaustive]` on `View` there are none, and the id can come later.

**Breaks.** Nothing in `examples/` or the tests, which neither build nor take apart a `View` (read).
The library builds it in one place, `collect_views()`. Not tried.

### Q24: frames without `bind()`

**Problem.** Only the rendering notifier that `bind()` sets tells the compositor what Slint renders:
`begin_frame()` and `note_shown_commits()` before a frame, `send_frames(Occasion::Rendered)` after
it. None of this can be reached without `bind()`, also not by an application that has a notifier of
its own and only takes events. Then:

- No commit is ever told as presented. Its presentation feedback is discarded, when the next commit
  replaces it or after a second.
- A client that asks for frame callbacks and draws nothing gets about 60 a second instead of 10, as
  every tick of the timer is taken for a frame (`FrameWait::due_in()`, `src/frames.rs`; a trial
  program counted 60 to 62, and 10 with `bind()`). Callbacks do not follow what Slint renders.

**Proposal.** Two methods that the application calls from its own rendering notifier:

```rust
/// Slint begins to render a frame that shows what the events have told so far.
pub fn frame_begins(&self);
/// That frame has been rendered.
pub fn frame_rendered(&self);
```

`frame_rendered()` would do what `bind()` does at `AfterRendering`, `frame_begins()` the part of
`BeforeRendering` that notes what the frame shows. Two things need thought first:

- What counts as shown is what the events have told: every toplevel announced by then that is not
  minimized, and of its views all but those whose row would only be inserted now (Q23). An
  application that replaces its models instead of changing the rows in place would be told of more
  than it shows.
- Events that either method causes reach the handler before it returns, while Slint renders, where
  the handler must not show or hide a window (see `set_event_handler()`). `frame_begins()` would
  have to hold them back, or say so.

This does not give buffers on the GPU, which need the OpenGL context that `bind()` takes from the
notifier. A renderer that never calls a notifier gains nothing.

**Before 0.1.0?** No: new methods can be added at any time.

**Breaks.** Nothing in `examples/` or the tests; both examples use `bind()`. Not tried.

### Q25: whether an item is shown

Names and behaviour in this section are those of commit `631b827`.

**Problem.** A UI cannot say that it does not show a window, unless the window is minimized.
`begin_frame()` (`src/state.rs`) counts every announced toplevel that is not minimized as part of
the frame, so its client is asked to draw with every frame. That holds for a window behind a tab,
like those of the launcher's full screen mode that are not in front, for one that is completely
covered and for one outside of the output. A demo in a background tab commits as often as the one in
front. Such a client also keeps the screen on if it inhibits idling, and is told that its commits
were presented.

**Proposal.** `ShellSurfaceItem` gets a property, `true` by default:

```slint
in property <bool> shown: true;
```

with `callback item-shown(id: int, shown: bool);` in `WaylandCompositor` and
`pub fn set_item_shown(&self, id: u32, shown: bool);` on `Compositor`. Clients of toplevels that are
not shown draw about once per second, as those of minimized ones do. An id that is not that of a
toplevel is ignored.

**The change**, which no file of the repository has:

- `src/state.rs`: `ToplevelEntry` gets a flag `hidden`, false for a new toplevel, and a method that
  says whether it is minimized or hidden, called `out_of_sight()` here. `State::set_item_shown()`
  sets the flag and, if that changed it, marks the toplevel dirty, so that `refresh()` converts what
  was held back and tells the UI. `refresh()` clears the flag of a toplevel that it takes out of the
  UI (`Event::ToplevelRemoved`), which is new to the UI if it comes back.
- What treats a hidden toplevel like a minimized one, its popups and subsurfaces included:
  - frame callbacks: `begin_frame()` leaves it out of the frame, and `send_frames()` and
    `frames_waiting()` serve it from the timer after `WHILE_MINIMIZED` (a second),
  - fifo-v1 barriers: `frame_of()`, which `clear_barriers()` and `frames_waiting()` ask,
  - presentation feedback: `note_shown_commits()` leaves it out, so its commits are discarded,
  - shared memory: `hold_back_minimized()` converts its pictures once per `WHILE_MINIMIZED`,
  - idle inhibition: `is_visible()` is false for its surfaces.
- What does not, and goes on looking at `minimized` only: `set_minimized()` and what it calls,
  `activate_toplevel()` and `activate_next()` (focus and the order of activation), the refusal of a
  popup grab in `grab()` (menus), and `toplevel_at()`, `pointer_motion()` and `follow_pointer()`
  (pointer and drags). The client gets no configure.
- `src/lib.rs`: `Compositor::set_item_shown()`, and `bind()` connects `item-shown` to it.
- `ui/wayland-compositor.slint`: the property and the callback. The item calls
  `item-shown(id, true)` in `init`. A private property `settled` becomes true by a `Timer` of 100 ms,
  and `changed` of a private property `hidden: root.settled && !root.shown` calls
  `item-shown(id, !root.hidden)`. The reason is that Slint does not run `changed` for a value that
  changes before it was first looked at: an item that said "not shown" at once and was made to be
  shown right after could leave its window slow for good.
- `examples/launcher/ui/launcher.slint`: one line, `shown: root.visible;` on the item in
  `ClientWindow`.

**Tried** at `cecc425`, with the tests the change adds (frame callbacks, focus, the last picture, idle
inhibition and barriers in `tests/protocol`, the item in `examples/minimal`, the launcher's tabs):
they passed, as did the others. On a task machine with a software rasterizer, on a private Xvfb, with
`energy-monitor` made to redraw all the time and the launcher in full screen mode, a client in a
background tab went from 62 commits per second and 62 to 68 % of a core to 1 commit per second and
1 %. The window in front made as many commits as before, and the launcher's CPU time changed by less
than it varied from run to run. A client that came to the front committed again 7 to 18 ms after the
configure that activated it, against 8 to 18 ms without the change. These are figures of that
machine, not of a board.

**What it is worth on boards** (2026-12-29, commit `8467f71`, Slint 1.19.0, launcher on Skia, full
screen mode, `energy-monitor` in front, redrawing all the time like the demos behind it unless said
otherwise). Minimized windows stand for what the property would give, as it takes over their pace;
the property itself was not tried on a board.

| STM32MP257F-DK (demos on Skia, 1280x720, ten entries) | Frames per second in front |
|---|---|
| Alone | 49 |
| One demo in a background tab | 31 |
| Two demos in background tabs | 30 |
| The same two minimized | 47 |
| The gallery behind, left on its start page, which draws by itself | 43.5 |

On the reTerminal (demos on Skia with wgpu, nine entries), two demos in background tabs took the one
in front from 60 to 56 frames per second at scale 1. No frames were lost with one demo, or at scale
1.5. Against the same two minimized, two in background tabs cost 26 to 31 points of GPU load and
about 0.9 of a CPU core, at both scales.

Also for it: Qt 6.4 to 6.6 takes a window for hidden and stops drawing when a frame callback takes
more than 100 ms (6.4.2 was tried, under `examples/minimal` on a virtual machine, with minimized
windows), which is what one wants for a window that is not shown.

Three other ways were tried or read. A launcher that minimizes its background tabs (tried) has an
empty area when the front window closes, as `activate_next()` passes over minimized windows, can no
longer tell them from those the user minimized, and closes their menus. The `xdg_toplevel` state
`suspended` is ignored by winit 0.30 (read), and somebody would still have to know which window is
hidden. The library cannot find out by itself what the UI shows: it knows where items are, but not
`visible`, `opacity`, clipping or what is drawn over them (read).

**What it costs.** Three public names to keep, a flag per toplevel, a timer per item, and "or not
shown" wherever the documentation says what a minimized window gets. A window that comes back shows
its last picture at once, which can be about a second old.

**What speaks against it.**

- It goes by toplevel, not by item: with two items for one toplevel, such as a window and a
  thumbnail, the one that told last counts.
- An item that starts as not shown says so only after 100 ms, because of Slint's `changed`
  callbacks. Until then its client draws at the full rate.
- A UI that forgets to set it back leaves a window slow, and nothing reports that. So does an item
  that is removed while not shown, until another is made for the toplevel or the UI says otherwise
  (read: the item is not told that it goes).
- A client that does not wait for frame callbacks draws as often as before, like a minimized one.
- A window resized while not shown might come back in its old size with Qt 6.4 to 6.6. What was seen
  is that Qt 6.4.2, under `examples/minimal` on a very busy virtual machine, kept its old size until
  its next repaint or configure when a configure arrived while it took a shown window for hidden;
  that the same happens to a window that is not shown, which Qt takes for hidden most of the time, is
  a conclusion and was not tried. Sending a configure when the window is shown again might end it (an
  option, not tried either), and "The client gets no configure" above would then no longer hold.
- It does nothing for covered windows unless the UI works out what covers what. The launcher's one
  line does not do that in windows mode.

A window that is not shown keeps the keyboard and its menus, which is meant: the property is about
how often the client draws.

**Before 0.1.0?** Not for the method and the callback: like those of Q16, they can be added at any
time. The property is another matter. It is on `ShellSurfaceItem`, where an addition breaks a UI that
declared the same name on the item or in a component that inherits it, so adding it after 0.1.0 can
break such a UI, as Q18 says of a new property there. No field or variant of a Rust type is added, so
Q1 changes nothing here.

**Breaks.** Nothing in `examples/`, none of which declares `shown` on the item (read at `631b827`).
By default every window counts as shown, as now.

**A window that no item shows. Problem.** A UI that creates only the item of the current tab, with
`if`, has windows without any item. The change above does not reach them by itself, as each counts as
shown until something says otherwise, and no item is there to say it. Today their clients draw at
full pace: in a trial about 30 frame callbacks a second for the hidden window beside 20 for the shown
one, against about one when minimized. The last position an item told also stays, as Slint has no
callback for an item that goes, so something dragged can be dropped into a window nobody sees (seen
in the same trial: at 130,60 on it).

**Proposal.** The UI says both, as only it knows:

- that the window is not shown, with `item-shown(id, false)` or `set_item_shown()` of above, called
  by the UI itself;
- that its item is gone, with `callback item-gone(id: int);` in `WaylandCompositor` and
  `pub fn forget_item_position(&self, id: u32);` on `Compositor`, both proposed. The position is then
  forgotten, as for a window that never had an item.

Two other forms: `set_item_position()` could take an `Option` for the position, which changes its
signature. Or a window whose position was never told, or was forgotten, could get frame callbacks
once a second by itself, without being minimized. That would need nothing from a UI with `if`, but
would slow the pictures of a UI that draws `toplevel.views` itself and tells no position.

**Before 0.1.0?** Not for `item-gone` and `forget_item_position()`, which add names. Yes for the
`Option`, and yes for slowing by itself, which after 0.1.0 would change what running applications
see without telling them.

**Breaks.** The two new names break nothing, before or after. The `Option` breaks every caller of
`set_item_position()`; `examples/` have none in Rust, and the launcher calls `item-moved`, which
would stay. `examples/` need no change for any form, as both hide their windows with `visible` and
keep the items; the launcher's line `shown: root.visible;` above is all it would take for its tabs.

### Q26: the window a dialog belongs to

Names and behaviour in this section are those of a change to commit `18f7b46`.

**Problem.** A client says which window a dialog belongs to (`xdg_toplevel.set_parent`), and the UI
is not told. The main window can therefore cover its dialog, and text typed into a main window that
the dialog blocks is lost.

**Proposal.** Two fields, and the global `xdg_wm_dialog_v1` for clients, with which they say that a
dialog is modal:

```rust
pub parent: Option<u32>,  // in Toplevel
pub modal: bool,
```

```slint
parent: int,  // in WaylandToplevel, 0 for none
modal: bool,
```

`parent` is what a UI needs to keep a dialog above its window, `modal` to lead a tap on the main
window to the dialog. Without `modal`, a dialog that blocks cannot be told from one that leaves its
main window usable. Only newer clients say it: GTK 4.14 and Qt 6.12 do, GTK 3.24, Qt 5.15 and Qt 6.4
do not. `false` therefore means "not known to block".

One deliberate deviation from xdg_shell, which takes a parent that has not drawn yet for none: such
a parent is kept, and told once it appears. GTK and Qt name it once, also before it has drawn when
both windows open together.

The other choices: `parent` alone (`modal` can follow, without a break only with Q1 and Q5, see
below); the `.slint` fields alone (a compositor written in Rust only gets nothing); nothing.

**The change**, which no file of the repository has:

- `src/lib.rs`: the two fields of `Toplevel`, which `bind()` puts into the model.
- `ui/wayland-compositor.slint`: the two fields of `WaylandToplevel`.
- `src/state.rs`: the state of `xdg_wm_dialog_v1`, and changes of parent and modality mark the
  toplevel dirty. `parent` is told only while the UI knows that window, and `refresh()` tells the
  children again when that changes. The children of a window that is hidden or destroyed go to its
  parent.
- `examples/`: both place a dialog above its window and turn to a modal one (a new `family.rs` in
  each, and changes to their `.slint` and `main.rs`). The library part stands without this.

**Tried** at `18f7b46`, with 16 new protocol tests, which passed with and without
`bind-wayland-display`; so did all the other protocol tests but three, which did not run. Real
programs and test programs ran under Xvfb with shared memory, not on a board:

- With the examples changed, dialogs stayed above their window in `examples/minimal` and in the
  launcher's windows mode, with every toolkit tried (Qt 6.4 was not run in the latter).
- Text typed after a tap on the main window reached a blocking dialog with GTK 4.14 and Qt 6.12.
  With GTK 3.24 it did so before too, but into a dialog that could be hidden.
- With Qt 5.15 and 6.4 that text is still lost, until the dialog itself is tapped.
- In the launcher's full screen mode, the dialogs of programs that do not say `modal` behave as
  before.

**What it costs.** Two fields and one global to keep, and handing children on: destroying a chain of
4000 windows took 350 ms in a release build, against 79 to 89 ms without it.

**What speaks against it.** `modal` is only as good as the clients. In the example code tried, among
other limits, minimizing a main window leaves its dialog on the screen, and in full screen mode a
main window with a modal dialog cannot be looked at until the dialog is answered. From reading
smithay 0.7.0: a dialog object that a client leaves behind can set `modal` on a new toplevel of the
same surface.

**Before 0.1.0?** Yes, unless Q1 is done and Q5 says that fields may be added to
`ui::WaylandToplevel`. Q1 lets fields of `Toplevel` come later, but does not reach the `.slint`
struct, which Slint generates: a field added there breaks literals without `..Default::default()`,
and Q5 puts that outside of what semantic versioning covers.

**Breaks.** `.slint` code: nothing, literals without the new fields compile (tried). Rust code with
a `Toplevel` literal or a pattern of it without `..`, and literals of `ui::WaylandToplevel` without
`..Default::default()`. Nothing in `examples/` or the tests (tried at `18f7b46`;
`random_requests.rs` needs the new global in its list, and its seeds then mean something else).

### Q27: a clipboard that outlives its program

Names and behaviour in this section are those of a change to commit `5f60806`.

**Problem.** Text copied in a program is gone when that program is closed (seen with mousepad,
gnome-text-editor, weston-terminal and Slint's widgets gallery). None of them offers it at its end,
so a compositor has to have asked before.

**Proposal.** `pub fn set_clipboard_kept(&self, kept: bool)` on `Compositor`, off by default. With
it the library asks for the text soon after it was copied, keeps it, and offers it once the program
is gone. The launcher would turn it on.

Limits of the prototype:

- Text up to 1 MiB, of the clipboard only: no images, formatting, files or primary selection.
- What is marked as a password with `x-kde-passwordManagerHint` is neither asked for nor kept.
  **Passwords from programs that do not mark them are kept.**
- A program that takes its text back and goes on running takes it back for good.
- The 16 threads that write selections into files that could block the compositor also write kept
  text, so a client that asks 16 times and never reads stops others from pasting it.

The other choices:

- Always on: every application gets it unasked, kiosks and shared devices included.
- Asking only when the program ends: loses most of what is closed by a program's own button. Asked
  when the window was destroyed, mousepad and weston-terminal lost the text every time.
- A program beside the compositor, such as `wl-clip-persist`: keeps images too, but needs a
  data-control protocol, a rule for who may use it, and one more process.
- Nothing.

**The change**, which no file of the repository has:

- `src/kept_clipboard.rs` (new, about 300 lines): asks the source and reads the pipe without
  waiting, from the frame timer.
- `src/state.rs`: tells it what the clipboard is, has `frames_waiting()` wake the timer for it, and
  offers the text in place of a source that went with its client.
- `src/receive.rs`: the offers of kept text.
- `src/lib.rs`: `Compositor::set_clipboard_kept()`.
- `examples/launcher/src/main.rs`: one line that turns it on.

**Tried** at `5f60806`, with 17 new protocol tests, which passed with the others, with and without
`bind-wayland-display`. In the launcher under Xvfb, the text of the four programs above could be
pasted after closing each in both ways (by its own button, the gallery by its title bar, and by the
launcher's tab). Not tried: a board, web browsers, and how long reading 1 MiB holds the event loop.

**What it costs.** A public method, about 1 MiB of memory at the most, and another user of the frame
timer.

**What speaks against it.** The library reads everything a user copies, which suits only a device
with one user. Programs notice being asked: `wl-copy --paste-once` ends after the first question.

**Before 0.1.0?** No: a method can be added at any time.

**Breaks.** Nothing, neither now nor later.

### Q28: a window of one fixed size

Behaviour of programs and of the launcher in this section is that of commit `18f7b46`.

**Problem.** A client whose minimum and maximum size are equal cannot fill an area, and the UI is
not told. The library knows: it has both sizes as the client committed them, and by them
`set_maximized()` ignores such a window (`has_fixed_size()` in `src/state.rs`), so a maximize button
of the UI does nothing there without the UI knowing why. `set_fullscreen()` and `resize()` pass
everything on. The launcher's full screen mode therefore asks neverball (1.6.0, on SDL 2) for the
size of its area: at 1280x720 the game drew its 800x600 at the bottom left of a 902x668 window, and
taps landed 68 px off, beside its buttons. At 800x480 its menu was cut off.

**Proposal.** A field, true while the two sizes that the client committed are equal and not zero in
both directions:

```rust
pub fixed_size: bool,  // in Toplevel
```

```slint
fixed-size: bool,  // in WaylandToplevel
```

A UI can then leave such a window at its size, in the middle of its area, without telling it that it
is maximized or fullscreen, and leave out its maximize button.

The other choices:

- The minimum and maximum size, four numbers. They say more, for instance which edges of a window
  can be resized (`resize_drag()` already keeps within them), and cost four names in each struct.
- A method of `Compositor` and a `pure` callback of the global that are asked with an id. They break
  nothing at any time, but a binding in `.slint` is not told when the answer changes.
- The library keeps the one size while the window is fullscreen, in `State::resize()`. Tried, and
  **not enough**: it worked when neverball was running in a window and the mode was switched, but
  SDL 2 drops its limits once it is told of full screen, so a game started in full screen mode got
  902x668 with the next size asked for. It also kept `testwm` of SDL 3, which can scale, from
  filling the area. A new protocol test failed without the change and passed with it, as did all
  1011 protocol tests. The change is not in the repository.
- Nothing: such programs are used in windows mode.

**What it costs.** A public name in Rust and one in `.slint`, and little in the library, which has
the function already.

**What speaks against it.** The field says what a client says now. SDL 2 drops its limits when told
of full screen (read in its source; seen with neverball as above), so a UI has to look before it
tells a window that, and to remember the answer if it matters later. Whether the field would be
enough for neverball was not tried: neither the field nor a UI that uses it was built.

**Before 0.1.0?** For the field, yes, unless Q1 is done and Q5 says that fields may be added to
`ui::WaylandToplevel`, as for Q26. Not for the method and the callback.

**Breaks.** As for any field (read, not compiled): `.slint` code nothing; Rust code with a
`Toplevel` literal or a pattern of it without `..`, and literals of `ui::WaylandToplevel` without
`..Default::default()`. The literals in `examples/` and their tests all have it.

### Q29: a window without a decoration

**Problem.** `server_decorated` is `true` if the client has agreed to leave the decoration to the
UI, through xdg-decoration. `false` covers a client that draws its own title bar and one that draws
none. In the launcher's windows mode, imv (4.4.0, at commit `18f7b46`) has no bar to move, minimize
or close it by, and reached 378 px past the right edge of the screen. The UI could do all three
itself, as it places the items and has `close()` and `set_minimized()`; it cannot tell for which
windows it should.

**What the library knows.** Only whether there is a decoration object and which mode was agreed on:
a client that asks for client side through one can be told from a client that has none. That does
not help with imv, which has none, nor has mousepad, a GTK 3 program. Nor does asking for client
side promise a title bar: a client may ask for it for a window that is meant to have none. Without
the object, **nothing in the protocols offered here says whether a client draws a title bar.** Seen
with `WAYLAND_DEBUG=1` under `examples/minimal` at commit `7bced24`, on Xvfb:

- imv 4.4.0 made its toplevel and sent a title and an app id, no window geometry and no regions.
- mousepad 0.6.1 (GTK 3.24.41), which draws its own bar, also sent a minimum size, input and opaque
  regions and a window geometry that leaves room for its shadows (at 26,23 in its surface).

So some clients give themselves away, but only as a guess: a window with its own bar need not have
shadows, as when it is maximized, and one without a bar may set a window geometry. The requests to
move a window or to show its menu come only after a press, so they say nothing before the user acts.

**Proposal.** No new name. Say in the documentation of `server_decorated` that `false` does not mean
that the window has a title bar, and leave it to the UI to offer moving, minimizing and closing for
every such window in a place that takes nothing from the client, like its list of windows.

The other choices:

- A field that says that the client asked for client side. Cheap, as the library has the mode, but
  it leaves every client without the object as unknown as now.
- With that field, also offer the decoration protocol of KDE (`org_kde_kwin_server_decoration`),
  which GTK 3 knows (its library names it). GTK programs might then say that they draw their own
  bar; imv would still say nothing. Not tried.
- A field that guesses from the window geometry. It is wrong for the cases above, and a UI that
  trusts it puts a second bar on a window or none.

**What it costs.** The proposal, a sentence of documentation, and in the UI a control for windows
that may well have their own.

**Before 0.1.0?** Not for the proposal. For a field, as for Q28.

**Breaks.** Nothing. A field would break what that of Q28 does.

A separate matter, which is a protocol and no API and the owner's choice:
`zwp_relative_pointer_manager_v1` is not offered, so games that need relative motion are barely
playable by touch (with SDL 2 each new touch jumps, and SDL 3 refuses the mode).

### Q30: an item that only shows

**Problem.** There is no `ShellSurfaceItem` for a thumbnail. A second item of a toplevel, as in an
overview, is a full one. The compositor holds one position per toplevel, and the item that told last
wins, even once it is gone: in a trial the client lost the pointer after a change of its cursor, and
menus and the icon of a drag were misplaced. Both items take the keyboard when the toplevel is
activated, and going from one to the other tells the client that the pointer left. With
`focus-on-create`, which is the default, each new item also activates its window.

**Proposal.** A property of the item, proposed name and default:

```slint
in property <bool> interactive: true;
```

With `false` it draws the views and nothing else: it tells no position or stacking, takes no focus
and no input, and draws no cursor. The other form is a component of its own, proposed name
`ToplevelPicture`. Without either, an overview is made of an `Image` for each of `toplevel.views`,
which works today. Fixes to the private parts of the `.slint` file that let two full items work, with
no new name, have been tried and are not in the repository; they do not make an item that only shows.

**Before 0.1.0?** The property, yes, if wanted: added to `ShellSurfaceItem` later, it breaks a UI
that declared the same name on the item or in a component that inherits it. The component can be
added at any time, if it is exported before `DragIcon` (Q5).

**Breaks.** Nothing in `examples/`, which show each window in one item and declare no `interactive`
on it.

### Q31: an item that is scaled or rotated

**Problem.** `item-moved` and `set_item_position()` say where the top left corner of an item is, not
how the item is transformed. With `transform-scale` or `transform-rotation` around a
`ShellSurfaceItem`, clicks arrive at the right place, but the compositor works out wrong where else
the window is: dragging into or out of it does not work, menus are kept within the output by the
wrong numbers, and the client can lose the pointer after it names another cursor. A resize by the
left or top edge drifts, as the item reports pixels of the UI. In a `PopupWindow`, Slint's
`absolute-position` leaves out where the popup is, with the same results.

**Proposal.** Resizing and the cursor can be fixed inside the item, with no new name (tried, not in
the repository). Drags and menus need the compositor to know the transform: proposed
`callback item-transformed(id: int, xx: float, xy: float, yx: float, yy: float);` in
`WaylandCompositor`, told by the item, and
`pub fn set_item_transform(&self, id: u32, matrix: [f32; 4]);` on `Compositor`: where a step to the
right and a step down in the item lead in the window. `toplevel_at()` and `place_popup()` in
`src/state.rs` would use it. The alternative, more arguments of `item-moved`, or the position of the
pointer in the window as more arguments of `pointer-moved`, changes callbacks that applications call.
A `PopupWindow` also needs Slint to tell where the popup is.

**Before 0.1.0?** No with a new callback and method. Yes if `item-moved` or `pointer-moved` are to
get arguments. Until then the documentation can say that drags do not reach a transformed item, and
that the transform goes on an element around the item, not on the item itself.

**Breaks.** New names break nothing, neither now nor later. More arguments of `item-moved` would
break `examples/launcher/ui/launcher.slint`, which calls it, and more of `pointer-moved` too, which
it calls as well. No example transforms an item.

### Q32: several Slint windows

**Problem.** A compositor serves one Slint window, the one given to `bind()` last. In a window of
another component, `WaylandCompositor.toplevels` is empty, with no message. With the model copied
there, the windows are shown but no input arrives. `bind()` on the second component works there and
empties the first. So there is no compositor for two screens, or with a second window for some of the
clients. There is also one output and one position per toplevel. Buffers on the GPU belong to the
OpenGL context of the bound window; showing them in another is, from reading the sources, unsafe
(not run).

**Proposal.** For 0.1.0, say in the documentation of `bind()` that `toplevels` is empty elsewhere and
that the items of another window get no input. Several windows would later be a method of their own,
proposed name `add_window()`, with an output per window; `bind()` keeps what it does now, moving the
compositor. The items would have to say which window they are in, with new callbacks or methods
rather than new arguments of `item-moved`.

**Before 0.1.0?** No, beyond the documentation. A method added later breaks nothing. A change of
what a second `bind()` does would break applications that rely on it to move to another window.

**Breaks.** Nothing in `examples/`, which have one window each.

### Q33: the feature `bind-wayland-display`

**Problem.** The name is that of an EGL extension, which the feature serves for drivers like
Vivante's. What it mostly does is `smithay/use_system_lib`: all clients are served by the system's
libwayland-server instead of the Rust code of `wayland-backend`. That matters for more than drivers.
Without the feature, which is the default, one malformed message of any client, such as a null string
in `set_title`, ends the compositor with all its clients; with it, only that client is ended
(tried at `cecc425`, with `wayland-backend` 0.3.17). The name tells nobody to turn it on for that.

**Proposal.** To decide together:

- **The default.** Make it one, `default = ["bind-wayland-display"]`. Users then need
  `libwayland-server.so.0` at run time, and `Compositor::new()` returns an error without it.
- **The name.** Proposed: a feature `libwayland-server` that does what `bind-wayland-display` does
  now, with drivers' buffers included.

The other choice is to leave both and tell users to turn the feature on, or to wait for a fix in
`wayland-backend`, which can arrive with `cargo update` but has no date. Two things to look at
with the default: it is decided along with Slint's default features (`docs/releasing.md`), as without
winit `libwayland-server` is linked and its development package is needed to build; and with the
library each client takes two file descriptors instead of one.

**Before 0.1.0?** Yes. A feature cannot be renamed or removed later without breaking the
`Cargo.toml` of those who name it (a second name can be added, the old one has to stay). Adding it to
the defaults later breaks no build, but programs that ran without the library would then not start;
taking it out of the defaults later breaks those that rely on it.

**Breaks.** A default: nothing fails to compile. For users to be able to turn it off with the
examples, `examples/minimal/Cargo.toml` and `examples/launcher/Cargo.toml` need
`default-features = false` on the library and a default feature of their own that forwards it. A new
name: the line that forwards it in `examples/launcher/Cargo.toml`, and the commands in
`examples/launcher/README.md` and the three READMEs under `examples/launcher/deploy/`; with the old
name kept, nothing has to change.

### Q34: the leave that waits after a tap

**Problem.** Slint takes the pointer away when a finger is lifted. So that two taps are a double
click in a client, `ShellSurfaceItem` tells `pointer-left()` only 500 ms after a tap (the timer and
`has-hover` in `ui/wayland-compositor.slint:1033-1042` and `1363-1370`, `Items.leaving` and
`Items.tell-waiting-leave()` in `323-331`; a timer in `DragIcon`, `1406-1412`, does the same). Only
an event of an item or those timers tell it earlier, and `Items` is not exported. A UI that sends
input itself cannot have it told before its own, and `pointer-left()` names no window: it takes the
pointer from whichever has it by then. Calling it from the UI does not help, as the leave that waits
stays and comes all the same.

**Who needs it.** A UI that puts something over an item and calls `pointer-moved()` and
`pointer-button()` itself. The launcher does while its Scroll key is on (the `FingerArea` in
`examples/launcher/ui/launcher.slint:2043`), and holds back the leaves of its own taps the same way
(`Taps`, `146-155`). The leave of an item's tap falls between two of those if somebody taps in a
window, switches Scroll on and taps twice, all within half a second, or, with Scroll on, taps in the
window of an input method, which takes fingers as ever, and then twice in another window. A client
made with Slint then counts no double click (run on the testing backend, both: the launcher's calls
had `pointer-left()` between the two taps; no client took part).

**Proposal.** A function on a new exported global, proposed names:

```slint
export global ShellSurfaceItems {
    public function tell-waiting-leave() {
        Items.tell-waiting-leave();
    }
}
```

The other form is the same function on `ShellSurfaceItem`, where it would act for all items as well.
The launcher would call it where a finger lands on its `FingerArea`. Tried, both forms: the leave
then comes before the first of the two taps and none between them. One test of the launcher,
`finger_scrolls_right_after_an_ordinary_tap`, fails, as it expects the old leave in the middle of
the scrolling; it and the comment in `launcher.slint` about that would change. The other tests of the
launcher and those of `shell_surface_item.rs` pass.

**Against it.** It is a name for what is otherwise a detail of the item, for a case that takes quick
fingers and costs one double click. A later change of how the item holds the leave back would have to
keep the function, if only as one that does nothing. A way without it would be for the compositor to
hold the leave back, with a callback of `WaylandCompositor` for a lifted finger that the item and the
UI both call (not tried).

**Before 0.1.0?** No for the global, which adds a name that an application has to import to see
(exported ahead of `DragIcon`, which stays `ui::DragIcon`). Yes for the function on
`ShellSurfaceItem`: added later, it breaks a UI that declared the same name on the item or in a
component that inherits it.

**Breaks.** Nothing in `examples/`; the one test above if the launcher calls it.

### Q35: whether a button is down in a window

**Problem.** `ShellSurfaceItem` has the callback `pressed()` (`ui/wayland-compositor.slint:409`) and
nothing for the release. `has-focus` is its only `out` property; what it knows of the buttons is
private (`followed`, `472`) or in `ButtonsDown`, which is not exported (`267`). A `TouchArea` around
the item gets no press of what the item takes. For a finger the launcher finds out from the outside:
a parent `TouchArea` has the hover until the finger is lifted
(`examples/launcher/ui/launcher.slint:1973-1987`). A mouse keeps the hover after the release.

**Who needs it.** A UI that moves or resizes a window by itself and must not do so during a press, as
the pointer then jumps for the client. The launcher moves a window up for the on-screen keyboard and
holds that back while a finger selects text (`under-finger`, `launcher.slint:498`), but not for a
mouse: in a run on the testing backend the window went up by 196px while the left button was down.

**Proposal.** A property of the item, proposed name:

```slint
// A press on the item goes on.
out property <bool> button-down: root.followed || HeldPress.toplevel == root.toplevel.id;
```

It holds from a press on this item to the first release of any button, which is as long as Slint
follows the pointer for the item, and while the release of a finger is held back. Tried: with
`|| surface.button-down` added to `under-finger`, the launcher's window stays while the mouse button
is down and moves once it is up, in windows and in full screen mode. All tests of the launcher pass
with that line (the one test of Q34 aside, which was tried in the same copy), as do those of
`shell_surface_item.rs`.

The other form is a property of the global that the compositor sets, proposed
`in property <int> pressed-toplevel;`, from what `State::pointer_button()` notes (`pressed_toplevel`
in `src/state.rs`): it goes by all buttons, and is zero without a press on a window. It has to be
told to the UI, which takes a change in Rust (not tried).

**Against it.** The item's property is false after the first of two buttons is up, while the other
may still be down; counting all of them is more than the launcher needs. It says nothing about a
press that a UI sends itself. With Q15, `pressed` would be free to be the name, as in `TouchArea`,
where it means the left button alone.

**Before 0.1.0?** Yes for the property on `ShellSurfaceItem`, for the reason in Q34. No for the
property of the global.

**Breaks.** Nothing in `examples/`, which declare no `button-down`.

## What can be added later without a break

- Methods: `toplevels()`, `toplevel(id)`, getters for the limits and the output, `spawn(Command)`, a
  connection for an ordinary client, undoing `bind()`, key codes, scrolling that is not a wheel,
  `dismiss_popups()` (Q16), `has_keyboard()` (Q19), a handler next to that of `bind()` (Q2),
  the area for popups (Q21), `frame_begins()` and `frame_rendered()` (Q24), `set_item_shown()`
  (Q25), `set_clipboard_kept()` (Q27), `forget_item_position()` (Q25), `set_item_transform()` (Q31),
  `add_window()` (Q32).
- A component for the client's cursor, if a UI has to put it in to change anything (Q18), or for a
  picture of a toplevel (Q30).
- Derived traits: `PartialEq` and `Hash`, see the table of trait implementations.
- Another constructor with options: the name of the socket, the keyboard layout.
- `.slint`: fields of the structs, properties and callbacks of the global, return values, among
  them `item-shown` (Q25) and `pressed-toplevel` (Q35). The property `shown` of Q25 is not in this
  list: it is on `ShellSurfaceItem`, and so is `button-down` of Q35.
- `.slint`: another exported global, ahead of `DragIcon` (Q34).
- Only with Q1 decided: events, errors, reasons, and fields of the Rust structs.
- For the owner, only with Q1 and Q5 decided: several input rectangles per toplevel. `ShellSurfaceItem`
  has one, around the window and its popups, so while a menu reaches out of its window, a click into
  the empty corner between the two closes the menu and does not reach the window behind; the second
  click does (seen with GTK 4 at `525d441`). Several would remove this and need a new field of
  `WaylandToplevel`. That breaks no `.slint` code, but it breaks Rust code with a literal of
  `ui::WaylandToplevel` without `..Default::default()` (Q5), and the same field in `Toplevel` breaks
  literals and patterns of it without Q1.

## Documentation that is wrong or missing

Found on the way, with the state at `3b2ebd5`, and of the last two entries at `a3c5167`. The line
numbers are still those of `e5a787f`.

- **Corrected** (by the code, `17fb880`). `src/lib.rs:404`: methods with an unknown id "do nothing".
  `set_item_position()` did (Q13).
- **Corrected.** `src/lib.rs:599`: events that happened before "are not lost". Those that went to an
  earlier handler are (Q2). The documentation of `set_event_handler()` now says so.
- **Corrected.** `src/lib.rs:959`: the component "has to export the global". With Slint 1.19 it is
  enough that the UI uses it (tried). The documentation of `bind()` now says so, and why exporting
  it is still good advice: Rust code needs it to name the global.
- **Corrected.** Missing: a `.slint` file must import everything from `@wayland_compositor` in one
  statement. With two, the code Slint 1.19 generates does not compile ("field … is already
  declared", tried). The documentation of `bind()` now says so.
- **Corrected.** `ui/wayland-compositor.slint:115`: `resize()` leaves the size to the client also for
  negative values, not only for zero.
- **Corrected** (`a3c5167`). `examples/launcher/src/main.rs:125`: "Quotes a word for the shell." was
  above `main()`.
- **Corrected** (`a3c5167`; new since `e5a787f`, from `17fb880`). The comment of the global
  `WaylandCompositor` in `ui/wayland-compositor.slint` said that `item-moved` "keeps the position
  for a toplevel that gets the id later". It does not anymore (Q13): like the other callbacks, it
  does nothing for an unknown id.
- **Corrected** (`7b5ccac`; found at `e811e32`). The documentation of `Toplevel::width`, `height`
  and of `WaylandToplevel.width`, `height` did not say that they stay the size from before for a moment
  after a client asks to be maximized or fullscreen (Q17).

## What was tried

In copies outside of the repository, with Slint 1.19.0:

- `.slint` files compiled with slint-build against changed versions of the library: added fields,
  members, arguments and return values, `out` properties, one more exported component.
- `cargo check` of the examples, and for Q1 and Q3 also of the tests, with: `#[non_exhaustive]` on all
  types, `ToplevelId`, `@rust-attr(non_exhaustive)`, `out` properties, an enum in the library, a
  second global, the global not exported, two import statements.
- A test against a real client: a button of -1, and an event handler set while a window exists.
- A closure that ends in a call whose return type changes, compiled with rustc.

Later, each of Q1 to Q15 was tried alone at `674011a`, with the library changed as little as
possible: `cargo check --workspace --all-targets --all-features`, the protocol tests for Q1, Q2, Q3,
Q6, Q8, Q9 and Q12 (153 passed, none failed, each), and Q2 under Xvfb. Each could be done as
described. At `d999c35`, Q1 to Q7, the rename of Q9, the `pid` of Q12, Q20 and Q22 were built alone
and all together, with the `Result` of Q2 only; clippy, all tests and the smoke test pass on the
whole. `set_item_stacking()` with `None` works at run time. Not tried: Q8, Q10 and Q15 there, and
the `Option` of Q9 together with Q3.

At `a3c5167`, compiled again: what Q1, Q3, Q8, Q10 and the enum of Q15 break. Run against a real
client there: the calls of Q16 that do and do not close a menu.

Of what was added at `6cbb55c`, what is marked "run" was run by other checks of the crate, at
commits `31e13dd` to `fc4b244`, and not repeated. The rest of it is read from the sources.

Nothing of Q23 or Q24 was tried. The callback rates of Q24, the line count of Q2 and the pixels of
Q10 are those of a trial program at `3667c2a`, and were not measured again.

Q25 was tried at `cecc425`, Q26 at `18f7b46` and Q27 at `5f60806`, each by another check of the
crate, which its section reports; none was built or run again for this text.

The programs of Q28 and Q29 were tried at `18f7b46` by another check of the crate, in the launcher on
a private Xvfb with shared memory, the left button of a pointer standing for a finger. That includes
the change to `State::resize()` in Q28. What Q29 says imv and mousepad send was looked at for this
text, at `7bced24`.

The trials behind Q30 to Q32, and what was added to Q25, were run by another check of the crate at
commit `317acd8`, with a real compositor and real clients on a private Xvfb; those behind Q33 at
`cecc425`, in containers and under Xvfb, with no GPU. Neither was run again for this text. What was
added to Q13 is read from the sources at `a90477c`.

Q34 and Q35 were tried at `145ff82` in a copy outside of the repository, with tests added to
`examples/launcher/tests/` that failed before the change and passed with it. They ran on Slint's
testing backend: no client, screen or board took part.

Everything else comes from reading the sources. Buffers on the GPU were not part of this.
