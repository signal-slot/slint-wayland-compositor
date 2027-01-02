# Cropping, rotating and flipping buffers on the GPU

Option (b), a pass on the GPU by this crate, is implemented. It needed no change of the public API, so
nothing has to be decided about `View` or `WaylandView` for this before 0.1.0. A
[Raspberry Pi 5 has confirmed it](#on-the-raspberry-pi-5) with dmabufs, and so have the reTerminal and, with
its driver's own buffers, the STM32MP257F-DK ([below](#on-the-other-boards)). The rest of this document is how
that was chosen; [As built](#as-built) has what is different from it.

**The problem.** A client can show a part of its buffer (`wp_viewport.set_source`, in surface
coordinates, in steps of 1/256) and say that the content is turned or flipped
(`wl_surface.set_buffer_transform`, eight values). For buffers on the GPU both were ignored:
`src/gpu.rs` handed Slint the whole texture. Few clients are affected: in the survey of plan #748 (with
shared memory), GStreamer's `waylandsink` flipped or turned by 180°, and only `weston-scaler` cropped.

**What *tried* means.** A scratch program outside of the repository, with borrowed textures, Slint 1.19.0
with FemtoVG and with Skia, on Xvfb. That was Mesa's software rasterizer (OpenGL ES 3.2 through GLX): no
dmabuf, no `EGLImage`, no real driver. Files named below are of version 1.19.0 of `i-slint-core` (core),
`i-slint-compiler` (compiler), `i-slint-renderer-femtovg` (femtovg) and `i-slint-renderer-skia` (skia).

| | (a) in `.slint` | (b) own pass | (c) origin | (d) nothing |
|---|---|---|---|---|
| Eight transforms | yes | yes | only `Flipped180` | no |
| Fractional source | with a clipping parent | yes | no crop at all | no |
| Both together | yes | yes | no | no |
| Cost per frame | no extra drawing | a quad per shown commit of such a surface | none | none |
| Memory | none | up to two textures no larger than shown | none | none |
| Public API | new fields and properties | none | none | none |

## (a) Cropping and turning in `.slint`

- `source-clip-x`, `-y`, `-width`, `-height` of `Image` are `int`, whole pixels (compiler,
  `builtin_elements.rs`). They work with borrowed textures in both renderers (tried). A fractional
  source works with a larger, shifted `Image` in a `Rectangle` with `clip: true` (tried).
- `transform-rotation` turns, and a `transform-scale-x` or `-y` of -1 flips; turn, flip and crop work
  together (tried). They only change the matrix and make no layer (core, `items.rs`,
  `Transform::render()`), so this should cost weak GPUs next to nothing.
- Limits: enlarged, the edges mix in pixels from outside of the source (tried), which can give a video
  with padding a coloured edge. A turned image is not aligned to whole pixels (femtovg,
  `itemrenderer.rs`, `pixel_align_origin()`) and can be blurred at a fractional position.

**API.** Source rectangle, buffer size and transform become fields of `View` and `WaylandView`, and of
what describes the cursor and the icon of a drag.
- Rust: breaks literals and complete patterns of `View`, `DragIcon` and `Cursor::Image` without
  [Q1](api-review.md#q1-non_exhaustive), and literals of `ui::WaylandView` without
  `..Default::default()` ([Q5](api-review.md#q5-the-module-ui)).
- `.slint`: everything still compiles, but whoever draws `view.image` with an item of their own shows a
  wrong picture until they apply the new fields.

## (b) A pass on the GPU by this crate

In `State::before_rendering()`, where Slint's context is current, one quad draws the client's texture into
one of our own, which Slint gets. Only surfaces with a partial source or a transform need it.

- **Right?** The corners of the source, mapped into the buffer, are the texture coordinates. All eight
  transforms were right with a whole and with a fractional source (tried). Slint cannot mix in pixels
  from outside, as the texture ends there. A fractional source is rounded to whole pixels of the buffer
  like for shared memory (half a pixel outwards, at least the one in the middle), so both kinds of buffer
  look alike. The pass resamples only where the copy is smaller than that.
- **Texture:** per surface, as two can show one buffer differently. In each direction it is as large as the
  smaller of the rounded source in buffer pixels, turned with the transform, and what the surface takes on
  the output (see [As built](#as-built)). RGBA8, without blending:
  premultiplied colours stay as they are, and are not to be corrected here.
- **Drawn** once for each commit with a buffer that is shown, as clients draw into the same buffer again, and when
  only source or transform changed.
- **Two textures, used in turn.** Slint compares borrowed textures by id, size and origin (core,
  `graphics/image.rs`). One that is drawn again is the same image, and cached layers keep the old
  picture: `cache-rendering-hint` with both renderers, `opacity` with FemtoVG (tried).
  `examples/launcher` has windows below `opacity`. With two the layers follow (tried).
- **Cost:** writing each pixel of the copy once, reading the source for it, and a change of the render
  target. Two textures of 1920x1080 are 16.6 MB. The effect on a weak GPU is **open**.
- **Memory limit:** both count towards `Compositor::set_gpu_memory_limit()`, each with all the pixels of
  the rounded source, however small it is. If they do not fit, the
  surface is refused with the existing `RefusalReason::MemoryLimit`, and tried again when there is room.
- **Freed** when the surface is gone, needs no pass or another size, and at teardown. This needs the
  context, so it is queued like `dead_buffers`.
- **Frame callbacks and presentation feedback** stay as they are: a commit waits in `pending_imports`,
  which `before_rendering()` empties before `note_shown_commits()` looks.
- **Driver's own protocol** (Vivante): `import()` only takes RGB and RGBA, as `GL_TEXTURE_2D`, which
  Slint's shaders read already, so ours can too. From reading the code; the driver is **open**.

**State of OpenGL.** Skia is not told that the state changed (skia never calls `DirectContext::reset()`):
without putting it back, the frame was wrong (tried). FemtoVG sets its own (`femtovg` 0.28.0,
`renderer/opengl.rs`, `render()`) and was not disturbed (tried). To put back: program, vertex array, array
buffer, active unit, texture and sampler of unit 0 (Skia had a sampler there), draw and read framebuffer,
viewport, colour mask, the switches for blending, scissor, stencil, depth and culling, and the unpack buffer
while allocating. With that, the rest of the picture was the same to the pixel (tried; the unpack buffer
was never bound). FemtoVG asks for OpenGL ES 2.0 (`i-slint-backend-winit` 1.19.0,
`renderer/femtovg/glcontext.rs`), so the shaders are GLSL ES 1.00, and state that only ES 3.0 has is
touched only there.

**What can go wrong.** A driver refuses the shader or the framebuffer: show the buffer as today and say so
once. A later Slint relies on more state: look at the pictures again with each update.

**API.** None. The documentation of `set_gpu_memory_limit()` mentions the copies.

## (c) Only the origin of the borrowed texture

`BottomLeft` flips vertically with both renderers (femtovg, `images.rs`; skia, `opengl_surface.rs`). That is
`Flipped180`, or undoes it for a `y_inverted` buffer. No cost and no API change, but no crop and none of the
other six transforms. At most a shortcut within (b).

## (d) Not offering it

No cost and no API change; the picture stays squeezed, turned or flipped. Clients cannot be told: neither
request has an answer for "not supported", and a dmabuf is created before it is known how it will be shown.
Without `wp_viewporter`, clients would lose the destination size too, which fractional scales need. What is
left is a sentence in the README.

## Recommendation: (b)

It is right for all that the protocols allow, costs other clients nothing, and every application gets upright
images, also with an item of its own. (a) is cheaper for the GPU but leaves the work to applications. If a
board shows (b) to be too slow, (a) can follow; with Q1 and Q5 done as proposed, that breaks no build. A
source rectangle and a transform in Slint's `BorrowedOpenGLTextureBuilder` would make the pass unnecessary:
worth a proposal to Slint.

## As built

- `src/buffer.rs`: `GpuPart` has what is to be drawn: the part, rounded by the function shared memory
  uses, the size of the copy and the corners, for `y_inverted` buffers as well. `GpuPart::of()` is `None`
  for a surface that needs no pass.
- `src/gpu_pass.rs`: `Pass` draws and puts the state of OpenGL back, `Targets` are the two textures.
- `src/gpu.rs`: `GpuImporter::draw_copy()` and `forget_copies()`, and `Copies` with what they count. Both
  textures count from the first copy on, but not towards `MAX_GPU_BUFFERS`.
- **Size of the copy**, RGB and NV12 alike: no larger than the surface is on the output
  (`GpuPart::as_large_as_shown()`). In each direction it is the smaller of the part, turned with the transform,
  and the destination times the output scale, at least 1. It is drawn again when the viewport or the scale
  changes, also while the client is paused. It counts towards the GPU memory limit with the size of the part
  (`GpuPart::most_pixels()`), so that a surface that grows is not refused; smaller copies therefore free no
  room for others. A surface that needs no pass gets no copy just because it is shown smaller.
- `src/state.rs`: `Source::drawn` has what was drawn. `update_image()` sends a surface that needs the pass
  through `pending_imports` even if its buffer has a texture. `retry_refused()` also runs when something on
  the GPU was freed or its limit raised.
- A transform or buffer scale that is committed without a buffer now counts at once for buffers on the GPU,
  too, except for a destroyed buffer of a driver's own protocol, whose size smithay cannot tell anymore.
- `BottomLeft` of (c) is not used as a shortcut for `Flipped180`.
- Tests: the mapping and the counting without OpenGL, and `src/gpu_part_tests.rs` from the commit to the
  pixels with Mesa's software rasterizer, with an ordinary texture in place of a dmabuf.

### On the Raspberry Pi 5

The copies had the size of the part then. What smaller ones bring was measured here later with NV12
([On the boards](#on-the-boards)).

Confirmed on 2026-12-25 at commit ba9950e, compared with its parent e858d10, which has no pass: V3D 7.1,
Mesa 26.2.2, Slint 1.19.0, 1920x1080 at 60 Hz, the launcher on Skia and on FemtoVG. The buffers were
XRGB8888, except the translucent ones below.

- **Pixels:** all eight transforms, whole and fractional sources, both together, a buffer scale of 2 and
  `y_inverted` dmabufs were right by pixel values with both renderers (within 2 of 255). The exceptions are
  the smoothed edges of an enlarged picture, which are the same without the pass, and one column of pixels
  where a source begins at half a pixel, which is rounded outwards as described above.
- **Changes:** a client that draws into one buffer again and again, and clients that change only the source
  or only the transform, never showed a torn, old or wrong picture in 120 pictures per run.
- **The rest of the picture:** text, shadows, a popup, a cursor and a drag icon next to such a surface were
  unchanged, a window that fades in over one was blended right, and with `MESA_DEBUG=1` the launcher printed
  no OpenGL error.
- **Speed:** 60 flips per second with and without the pass, for a client that commits a 1920x1080 picture 60
  times per second, shown in 1542x1028 because the launcher keeps its list visible. The pass costs about 2.1
  to 2.2 ms of GPU time per frame there (with a crop, Skia 2.63 to 4.74 ms, FemtoVG 4.10 to 6.23 ms).
  Surfaces without crop or transform cost the same as before.
- **Memory:** file descriptors and dmabufs were given back after 100 clients. After many changes of size, up
  to about 195 MB of GPU memory stayed in use while idle and fell to about 75 MB once another window had
  opened and closed. The likely cause is Mesa's cache of freed buffers; this was not traced.
- **Translucency:** translucent dmabufs have the same values with the pass as without it, so they are still
  too dark, as with every borrowed texture.

### On the other boards

Both on 2026-12-30, with Slint 1.19.0, the launcher on Skia and on FemtoVG, ten entries in its list and
scale 1. The copies had the size of the source then
(smaller ones of cropped and turned buffers were measured later, on the
[STM32MP257F-DK](#smaller-copies-on-the-stm32mp257f-dk) and the [reTerminal](#smaller-copies-on-the-reterminal)).
The frame rates are in full screen mode (`--fill`), of a client whose pictures are shown in
902x668 of a 1280x720 output, or in 1542x1028 of a 1920x1080 one.

**reTerminal** (V3D 4.2, Mesa 25.0.7), commit 20782ec, DSI panel rotated to 1280x720, dmabufs:

- **Pixels:** all eight transforms, whole and fractional sources, both together, a buffer scale of 2 and
  `y_inverted` dmabufs were within 2 of 255, tiled and linear, with the exceptions of the Raspberry Pi 5.
- **Changes:** 120 pictures per run showed none torn, old or wrong, with one buffer drawn again and with
  only the source or only the transform changed. A dmabuf destroyed right after its commit stayed right.
- **Speed:** 60 flips per second for 1280x720 and 1920x1080 pictures drawn beforehand, cropped or turned.
  The pass cost about 2.3 ms of GPU time per frame at 1280x720 and 5.1 ms at 1920x1080 on either renderer.
  With a client that draws each 1920x1080 picture as well, FemtoVG fell to 48 (cropped, or cropped and
  turned); Skia stayed at 60. FemtoVG takes 11 ms per frame without the pass, so prefer Skia.
- **Memory:** descriptors and dmabufs were given back after 100 clients and 200 sizes, and GPU memory once
  another window had opened.
- **Damage alone:** at e4579e4 (2027-01-01, both renderers, ten placeholder scripts, scale factor 1.5), all
  56 pictures of a 600x400 dmabuf client, tiled and linear, were right (exact on Skia, within 2 of 255 on
  FemtoVG), a cropped buffer redrawn with only damage among them. Before 145ff82 that one kept the old picture.

**STM32MP257F-DK** (Vivante), commit db18da8, `bind-wayland-display`, buffers of the `wl_viv` protocol:

- **Pixels:** all eight transforms, whole and fractional sources, buffer scales 1 and 2, were the same as
  from shared memory in all 120 cells, and right except where a source begins at half a pixel or a picture is
  enlarged or smoothed.
- **Changes:** 22 runs of 120 pictures showed none torn, old or wrong. A buffer destroyed right after its
  commit, or before the parent of its synchronized subsurface committed, stayed visible (180 of 180).
- **Speed:** flips per second without, and with crop or turn:

  | Launcher, picture | neither | cropped or turned |
  |---|---|---|
  | Skia, 1280x720 | 60 | 45 |
  | FemtoVG, 1280x720 | 40 | 31 to 32 |
  | Skia, 1920x1080 | 36 | 28 to 29 |

  Without the pass, the cropped picture ran at 60 on Skia at 1280x720.
- **Memory:** descriptors and the driver's memory came back after 100 clients and 200 sizes.

Translucent buffers with the pass, and popups, subsurfaces, cursors and drag icons beside such a surface, were
looked at later, with ten entries in the launcher's list, on Skia and on FemtoVG. The counts are per renderer.

- **reTerminal**, commit b9ab86a (ten placeholder scripts), dmabufs, full screen mode (`--fill`): the pass does
  not change translucent values (224 of 224 steps the same as without it). They are too dark with and without
  it, by up to 64 of 255. A popup, subsurface, cursor and drag icon beside a cropped or turned window or
  subsurface (336 of 336 steps), and ones that were cropped or turned themselves (420 of 420), were identical
  to the same scene in shared memory at scale 1, and on Skia at scale 1.5 as well. Of the drag icon, the part
  under Slint's arrow differs from the expected picture. Translucent buffers that are also reduced were not
  tried.
- **STM32MP257F-DK**, commit df479d4 (nine placeholder scripts and `weston-terminal`), `wl_viv` buffers:
  translucent ones were the same with and without the pass in all 16 colours, and too dark either way.
  Popups, subsurfaces, cursors and drag icons beside a cropped or turned surface (312 of 312 steps), and ones
  cropped or turned themselves, also with the buffer destroyed right after its commit, or before the parent of
  a synchronized subsurface committed, were right. Only drags without a source were tried. In full screen mode
  a cropped 1280x720 picture shown in 902x668 ran at 48 to 49 flips per second on Skia and 31 to 32 on FemtoVG,
  and with a plain popup and cursor image standing beside it at 54 and 35. With a popup and cursor that were
  cropped and turned themselves it ran at 45 and 30.

### Smaller copies on the STM32MP257F-DK

2026-12-30, commit a2a6a0b (copies no larger than shown) against its parent f0e28e3 (copies of the size of the
part), `wl_viv` buffers, full screen mode (`--fill`), ten entries in the launcher's list: nine placeholder
scripts and `weston-terminal`. Flips per second, f0e28e3 → a2a6a0b, means of two counts:

| Launcher, output | Picture's part → shown | cropped | turned 90° | both |
|---|---|---|---|---|
| Skia, 1280x720 | 1280x720 → 902x668 | 45.6 → 48.8 | 45.6 → 46.2 | 45.5 → 45.9 |
| FemtoVG, 1280x720 | 1280x720 → 902x668 | 32.6 → 33.2 | 32.8 → 33.0 | 32.8 → 33.0 |
| Skia, 1920x1080 | 1920x1080 → 1542x1028 | 28.5 → 30.0 | 28.2 → 29.9 | 28.3 → 29.7 |
| Skia, 1280x720 | 1920x1080 → 902x668 | 33.1 → 44.6 | 32.2 → 40.3 | not measured |

- **Speed:** the gain depends on how much a picture is reduced. Pictures that are neither cropped nor turned
  ran as before, and no measured case got slower. Cropped and turned ones stay well below those: 46 to 49
  instead of 60 on Skia at 1280x720.
- **Pixels:** with Skia and with FemtoVG, pictures reduced to 0.7 and 0.47 of their size differed from those
  of f0e28e3 by at most 4 of 255, and only in noise. Full-size ones and ones of plain colours and gradients
  did not differ.
- **Changes of size:** with a surface cropped and turned that went through 120 destinations, every frame was
  right with both renderers, with the client drawing and paused.
- **Memory:** no noticeable saving, and descriptors came back.

### Smaller copies on the reTerminal

Commit b9ab86a against f0e28e3 (copies of the size of the part), dmabufs, full screen mode (`--fill`), panel
1280x720, scale 1, ten placeholder scripts in the launcher's list. Pictures were shown in 902x668. GPU time of
the launcher in ms per frame, for pictures drawn beforehand, f0e28e3 → b9ab86a:

| Launcher, picture | neither | cropped | turned 90° | both |
|---|---|---|---|---|
| Skia, 1280x720 | 1.87 → 1.85 | 4.19 → 3.39 | 4.18 → 3.38 | 4.20 → 3.39 |
| Skia, 1920x1080 | 2.52 → 2.51 | 7.64 → 4.00 | 7.61 → 4.00 | 7.64 → 3.98 |
| FemtoVG, 1280x720 | 11.07 → 11.07 | 13.37 → 12.64 | 13.36 → 12.64 | 13.37 → 12.64 |
| FemtoVG, 1920x1080 | 11.07 → 11.07 | 16.17 → 13.25 | 16.15 → 13.26 | 16.15 → 13.22 |

- **Speed:** with a client that draws each 1920x1080 picture as well, FemtoVG went from 44.8 to 57.9 flips per
  second cropped, from 44.8 to 59.8 turned and from 44.7 to 58.0 both. All other cases ran at 59.76 before and
  after.
- **Pixels:** reduced pictures differed from those of f0e28e3 by at most 4 of 255 on Skia and 5 on FemtoVG (in
  noise); ones that were not reduced were identical.
- **Changes of size:** 123 of 123 frames were right in each of four runs (two per renderer) through 120
  destinations.
- **Memory:** nothing leaked over 100 clients.

## NV12

Video in NV12 goes through the same pass. It was added after all of the above, which is about RGB.

- **Two textures.** The planes of a dmabuf are imported one by one, Y as R8 and Cb and Cr as GR88, with
  the linear modifier named (`src/egl_planes.rs`), after `src/nv12.rs` has checked them. Both are ordinary
  `GL_TEXTURE_2D`; the pass reads them on units 0 and 1, and puts both back.
- **A second program**, with one variant for a whole picture and one for a part, which clamps the points so
  that nothing from outside gets in. The vertex shader works out where to read the chroma plane, which is
  half as large in each direction (rounded up), and the GPU interpolates it, taking each value for the
  middle of its two by two pixels. The points have high precision, the colours medium precision, which on
  the STM32MP257F-DK decided whether 1080p video was shown at its full rate.
- **Colours.** Limited range, BT.709 for a buffer from 1280 wide or more than 576 high and BT.601 otherwise
  (`Matrix::for_size()`), as clients cannot say. The copy is opaque RGB.
- **Every surface with NV12** takes the pass, also one that shows its buffer whole and the way it is
  (`GpuPart::or_whole()`), so it has two copies. Crop, transform and the rounding of a source are those of RGB.
- **Size of the copy.** As that of RGB ([As built](#as-built)): converting costs time for each pixel, and
  Slint would sample a larger copy at the same points.
- **An enlarged item.** The compositor is not told at which size the UI shows a surface: the item works out
  its scale for the pointer, but only positions and distances reach Rust. A UI that enlarges a surface with
  a copy, RGB or NV12, as with `transform-scale`, therefore gets no more detail than the surface's size and
  the output scale give. Buffers shown without a copy, and those in shared memory, are not affected.
- **No way around it.** If the pass cannot be made or fails, nothing is shown, as Slint could not show the
  planes. The program is part of what decides whether NV12 is offered at all.
- **Shared memory** does not take the pass: `src/nv12_shm.rs` converts it on the CPU, with the same matrix
  and range, but with the colour of a pair of pixels repeated, not interpolated. For an upright picture only
  what is damaged is converted.
- **Tests:** `src/gpu_pass.rs` for the program, `src/nv12_tests.rs` and the files beside it from the commit
  to the pixels, with ordinary textures in place of the planes.

### On the boards

- **STM32MP257F-DK** (Vivante), with video from the hardware decoder, commit bc59e82, Slint 1.19.0, ten
  entries in the launcher's list, on Skia and FemtoVG: the test client's patches were exact and decoded
  clips at most 2 of 255 off.
- **STM32MP257F-DK**, commit 20782ec, Slint 1.19.0, 2026-12-30, ten entries, Skia and FemtoVG, with copies
  no larger than shown: the patches of a 1920x1080 picture shown at 1280x720, 960x540 and 640x360 had the
  expected values, and 101 resizes by the client and six by
  dragging left no wrong picture. Frame rates are in `CLAUDE.md`; against `a0569fc`, with copies in full
  size, FemtoVG showed a 1080p clip in full screen mode at 1280x720 at 23.6 instead of 21.6 pictures per
  second.
- **Raspberry Pi 5** (V3D 7.1, Mesa 26.2.2), commit b7b9db9, Slint 1.19.0, 2026-12-30, ten entries, Skia and
  FemtoVG, launcher at 1920x1080: dmabufs were within 1 of 255 and shared memory was right, partial damage
  included. For a 1920x1080 picture at 60 fps, the pass and the launcher's own drawing took 6.4 to 7.6 ms of
  GPU time per frame on Skia, and on FemtoVG about 8.0 ms in full screen mode and 10.6 ms in windows mode, as
  from commit 44c9e4e on, which has the whole window on the screen. Shown at 960x540 in windows mode, with
  copies no larger than shown, it took 5.2 instead of 7.6 ms on Skia and 5.9 instead of 8.1 ms on FemtoVG
  (against commit 7bced24).
