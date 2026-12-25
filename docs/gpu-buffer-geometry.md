# Cropping, rotating and flipping buffers on the GPU

Option (b), a pass on the GPU by this crate, is implemented. It needed no change of the public API, so
nothing has to be decided about `View` or `WaylandView` for this before 0.1.0. A Raspberry Pi 5 still has
to confirm it. The rest of this document is how that was chosen; [As built](#as-built) has what is
different from it.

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
| Memory | none | two textures of the source's size | none | none |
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
  look alike and nothing is resampled in the pass.
- **Texture:** per surface, as two can show one buffer differently. Its size is that of the rounded
  source in buffer pixels, turned with the transform. RGBA8, without blending:
  premultiplied colours stay as they are, and are not to be corrected here.
- **Drawn** once for each commit with a buffer that is shown, as clients draw into the same buffer again, and when
  only source or transform changed.
- **Two textures, used in turn.** Slint compares borrowed textures by id, size and origin (core,
  `graphics/image.rs`). One that is drawn again is the same image, and cached layers keep the old
  picture: `cache-rendering-hint` with both renderers, `opacity` with FemtoVG (tried).
  `examples/launcher` has windows below `opacity`. With two the layers follow (tried).
- **Cost:** reading and writing each pixel of the source once, and a change of the render target. Two
  textures of 1920x1080 are 16.6 MB. The effect on a weak GPU is **open**.
- **Memory limit:** both count towards `Compositor::set_gpu_memory_limit()`. If they do not fit, the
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
- `src/state.rs`: `Source::drawn` has what was drawn. `update_image()` sends a surface that needs the pass
  through `pending_imports` even if its buffer has a texture. `retry_refused()` also runs when something on
  the GPU was freed or its limit raised.
- A transform or buffer scale that is committed without a buffer now counts at once for buffers on the GPU,
  too, except for a destroyed buffer of a driver's own protocol, whose size smithay cannot tell anymore.
- `BottomLeft` of (c) is not used as a shortcut for `Flipped180`.
- Tests: the mapping and the counting without OpenGL, and `src/gpu_part_tests.rs` from the commit to the
  pixels with Mesa's software rasterizer, with an ordinary texture in place of a dmabuf.

**The Raspberry Pi 5 has to confirm**, with FemtoVG and Skia and a client whose dmabuf has four different
corners:

1. the transforms, a whole and a fractional source, and both together, by pixel values, also `y_inverted`
   and without alpha;
2. a client that draws into one buffer again and again, and one that changes only the source;
3. that text, shadows and windows fading in are undisturbed, without OpenGL errors;
4. the frame rate at 1920x1080 with and without the pass, with a commit for every frame;
5. that the memory is given back after many such windows.

Open after that: the reTerminal, and speed and driver buffers on the STM32MP257F-DK.
