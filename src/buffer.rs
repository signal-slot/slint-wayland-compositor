//! Conversion of client buffers into `slint::Image`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use smithay::backend::renderer::buffer_dimensions;
use smithay::backend::renderer::utils::{RendererSurfaceState, RendererSurfaceStateUserData};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm, wl_surface::WlSurface};
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Buffer as BufferCoord, Logical, Point, Rectangle, Size, Transform};
use smithay::wayland::compositor::{
    is_sync_subsurface, with_surface_tree_upward, BufferAssignment, RectangleKind, RegionAttributes, SurfaceAttributes,
    SurfaceData, TraversalAction,
};
use smithay::wayland::shm::{with_buffer_contents, BufferData};
use smithay::wayland::single_pixel_buffer::get_single_pixel_buffer;

use crate::color_representation::Representation;
use crate::gpu_pass::Matrix;

/// Buffers in NV12, which get here as ones in a format that stands in for it.
#[path = "nv12_shm.rs"]
pub mod nv12_shm;

/// The shm formats that are always listed. [`image_from_buffer`] understands NV12 as well, which is
/// listed only while dmabufs in it are offered (`crate::requests`).
///
/// Do not add others without knowing what clients do with them. With Rgb565 or one of the
/// 2101010 formats on offer, Mesa's EGL gives programs that ask for no sizes of their colors
/// 16 or 10 bits of them. And smithay 0.7.0 disconnects a client that makes a buffer of a
/// YUV format: NV12 is checked before smithay sees it and gets there as another format, see
/// [`nv12_shm`]. Any other YUV format would need the same.
pub const SHM_FORMATS: [wl_shm::Format; 4] =
    [wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888, wl_shm::Format::Abgr8888, wl_shm::Format::Xbgr8888];

/// The largest buffer that is shown, in either direction.
pub const MAX_DIMENSION: usize = 16384;
/// The largest shm buffer that is shown. What is shown is a copy of it, so without a limit
/// a client could have the compositor allocate whatever the client's pool holds.
pub const MAX_SHM_PIXELS: usize = 8192 * 8192;
/// How much memory the copies of all shm buffers together may take, unless
/// `Compositor::set_shm_memory_limit()` says otherwise. One buffer can be within its own
/// limit, many of them on many surfaces still add up. A process of 32 bits has addresses for 2 to
/// 4 GiB, which the pools of the clients need as well, and Slint panics when it gets no memory.
pub const DEFAULT_SHM_MEMORY_LIMIT: usize = if cfg!(target_pointer_width = "32") { 1 << 29 } else { 1 << 30 };

/// The memory that the copies of shm buffers take: that of each surface, and all together.
#[derive(Default)]
pub struct ShmMemory {
    held: HashMap<ObjectId, (usize, WlSurface)>,
    total: usize,
}

impl ShmMemory {
    /// What the copy for a surface takes, zero if there is none.
    pub fn of(&self, surface: &WlSurface) -> usize {
        self.held.get(&surface.id()).map_or(0, |(size, _)| *size)
    }

    /// What all of them take but the one for a surface.
    pub fn of_others(&self, surface: &WlSurface) -> usize {
        self.total - self.of(surface)
    }

    /// Replaces what the copy for a surface takes.
    pub fn set(&mut self, surface: &WlSurface, size: usize) {
        self.total = self.of_others(surface) + size;
        self.held.insert(surface.id(), (size, surface.clone()));
    }

    /// Returns whether there was a copy for the surface.
    pub fn remove(&mut self, surface: &WlSurface) -> bool {
        self.total = self.of_others(surface);
        self.held.remove(&surface.id()).is_some()
    }

    pub fn total(&self) -> usize {
        self.total
    }

    /// The surfaces there are copies for, those with the largest first.
    pub fn largest_first(&self) -> Vec<WlSurface> {
        let mut held: Vec<_> = self.held.values().collect();
        held.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
        held.into_iter().map(|(_, surface)| surface.clone()).collect()
    }
}

/// What has to stay the same for the image of one wl_shm buffer to be the base of the next.
#[derive(Clone, Copy, PartialEq)]
pub struct ShmLayout {
    width: i32,
    height: i32,
    format: wl_shm::Format,
    /// The part of the buffer that the image shows, in pixels of the buffer.
    part: Area,
    /// What the client did to its content, which is undone in the image.
    transform: Transform,
    /// The client has said that all of the surface is opaque, see [`is_opaque_all_over`].
    opaque: bool,
    /// What NV12 is converted by. `None` for RGB.
    matrix: Option<Matrix>,
}

impl ShmLayout {
    /// The memory that the image takes.
    pub fn bytes(&self) -> Option<usize> {
        self.part.width().checked_mul(self.part.height())?.checked_mul(4)
    }
}

/// The layout of the buffer a surface shows, or `None` if that is not a wl_shm buffer. `surface` is what
/// `states` has of the renderer.
pub fn shm_layout(states: &SurfaceData, surface: &RendererSurfaceState) -> Option<ShmLayout> {
    with_buffer_contents(surface.buffer()?, |_, _, data: BufferData| ShmLayout {
        width: data.width,
        height: data.height,
        format: data.format,
        part: shown_part(data.width, data.height, source_in_buffer(surface, (data.width, data.height))),
        transform: surface.buffer_transform(),
        opaque: is_opaque_all_over(surface),
        matrix: (data.format == nv12_shm::STAND_IN)
            .then(|| matrix_of(states, (data.width.unsigned_abs(), data.height.unsigned_abs()))),
    })
    .ok()
}

/// What a buffer of this size is converted by if it is in NV12: what the client says, or else what its size
/// suggests.
fn matrix_of(states: &SurfaceData, size: (u32, u32)) -> Matrix {
    Representation::current(states).matrix().unwrap_or_else(|| Matrix::for_size(size))
}

/// Whether the opaque region of a surface covers all of it, so that whatever alpha its pixels
/// have is not to be seen.
///
/// A region that covers only a part, like that of a window with rounded corners or with a shadow,
/// leaves the alpha alone everywhere, also within the region. A region of very many rectangles
/// may have lost some on the way here, see `crate::opaque`, and then covers only a part, too.
fn is_opaque_all_over(surface: &RendererSurfaceState) -> bool {
    let (Some(view), Some(rects)) = (surface.view(), surface.opaque_regions()) else { return false };
    // smithay has them within the surface and apart from each other, so their areas add up to
    // that of the surface only if nothing of it is left out.
    let area = |size: Size<i32, Logical>| i64::from(size.w) * i64::from(size.h);
    rects.iter().map(|rect| area(rect.size)).sum::<i64>() == area(view.dst)
}

/// The opaque region a surface had when smithay last looked at it, as a hash of it.
#[derive(Default)]
struct SeenOpaqueRegion(Mutex<Option<u64>>);

/// Cheap, as it is taken of every region in a tree with every commit. A client that made two of
/// them collide would only keep its own window from following its region.
fn region_hash(region: &RegionAttributes) -> u64 {
    let pair = |a: i32, b: i32| u64::from(a as u32) << 32 | u64::from(b as u32);
    let mix = |hash: u64, word: u64| (hash.rotate_left(23) ^ word).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    region.rects.iter().fold(region.rects.len() as u64, |hash, (kind, rect)| {
        let hash = mix(hash, u64::from(matches!(kind, RectangleKind::Add)));
        mix(mix(hash, pair(rect.loc.x, rect.loc.y)), pair(rect.size.w, rect.size.h))
    })
}

fn is_shm(buffer: &WlBuffer) -> bool {
    with_buffer_contents(buffer, |_, _, _| ()).is_ok()
}

/// Whether the viewport of a surface leaves the buffer whole.
pub fn has_whole_source(surface: &RendererSurfaceState) -> bool {
    let size = surface.buffer_size();
    size.zip(surface.view()).is_some_and(|(size, view)| view.src == Rectangle::from_size(size.to_f64()))
}

/// The source of the viewport of a surface in pixels of its buffer, or `None` for all of it.
fn source_in_buffer(surface: &RendererSurfaceState, size: (i32, i32)) -> Option<Rectangle<f64, BufferCoord>> {
    if has_whole_source(surface) {
        return None;
    }
    let source = surface.view()?.src;
    Some(rectangle_in_buffer(source, surface.buffer_scale(), surface.buffer_transform(), size.into()))
}

/// What [`corners_in_buffer`] are the corners of.
fn rectangle_in_buffer(
    source: Rectangle<f64, Logical>,
    scale: i32,
    transform: Transform,
    size: Size<i32, BufferCoord>,
) -> Rectangle<f64, BufferCoord> {
    let [start, _, _, end] = corners_in_buffer(source, scale, transform, size);
    let size = Size::from(((end.x - start.x).abs(), (end.y - start.y).abs()));
    Rectangle::new((start.x.min(end.x), start.y.min(end.y)).into(), size)
}

/// Where the corners of what a surface shows are in its buffer, in pixels of the buffer and not
/// rounded: top left, top right, bottom left and bottom right, as seen on the surface.
///
/// The source of the viewport is in the coordinates that are left after the transform and the
/// scale of the buffer. This looks at no pixels and is right for buffers of every kind.
pub fn corners_in_buffer(
    source: Rectangle<f64, Logical>,
    scale: i32,
    transform: Transform,
    size: Size<i32, BufferCoord>,
) -> [Point<f64, BufferCoord>; 4] {
    let scale = f64::from(scale);
    let (left, right) = (source.loc.x * scale, (source.loc.x + source.size.w) * scale);
    let (top, bottom) = (source.loc.y * scale, (source.loc.y + source.size.h) * scale);
    [(left, top), (right, top), (left, bottom), (right, bottom)]
        .map(|(x, y)| point_in_buffer(x, y, transform, size.to_f64()))
}

/// Where a point of the content of a surface is in its buffer. Both are in pixels of the buffer,
/// `size` is that of the buffer.
///
/// The client has flipped its content from left to right if the transform says so, and then
/// turned it counterclockwise. smithay 0.7.0 has functions like this, but not all of them agree.
fn point_in_buffer(x: f64, y: f64, transform: Transform, size: Size<f64, BufferCoord>) -> Point<f64, BufferCoord> {
    let Size { w: width, h: height, .. } = size;
    match transform {
        Transform::Normal => (x, y),
        Transform::_90 => (y, height - x),
        Transform::_180 => (width - x, height - y),
        Transform::_270 => (width - y, x),
        Transform::Flipped => (width - x, y),
        Transform::Flipped90 => (y, x),
        Transform::Flipped180 => (x, height - y),
        Transform::Flipped270 => (width - y, height - x),
    }
    .into()
}

/// Whether width and height are swapped by a transform.
fn is_turned(transform: Transform) -> bool {
    matches!(transform, Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270)
}

/// What a surface shows of a buffer on the GPU, if that has to be drawn into a texture of our own
/// (`crate::gpu_pass`). Slint can show such a buffer only whole and the way it is, and one in NV12
/// not at all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GpuPart {
    /// The width and height of the buffer.
    buffer: (u32, u32),
    /// The same pixels that would be shown of a wl_shm buffer.
    part: Area,
    transform: Transform,
    /// The width and height of the copy, upright: those of the part, or less.
    copy: (u32, u32),
    /// What NV12 is converted by. `None` for RGB.
    matrix: Option<Matrix>,
}

impl GpuPart {
    /// `size` is that of the buffer. `None` if the buffer is to be shown whole and the way it is.
    pub fn of(surface: &RendererSurfaceState, size: (u32, u32)) -> Option<Self> {
        Self::new(Self::source_of(surface, size)?, surface.buffer_transform(), size)
    }

    /// Like [`Self::of`], but also for a buffer that is shown whole and the way it is. `None` only if
    /// there is nothing to be seen.
    pub fn or_whole(surface: &RendererSurfaceState, size: (u32, u32)) -> Option<Self> {
        Self::new_or_whole(Self::source_of(surface, size)?, surface.buffer_transform(), size)
    }

    /// [`source_in_buffer`], or `None` for a size that no buffer has.
    fn source_of(surface: &RendererSurfaceState, size: (u32, u32)) -> Option<Option<Rectangle<f64, BufferCoord>>> {
        Some(source_in_buffer(surface, (i32::try_from(size.0).ok()?, i32::try_from(size.1).ok()?)))
    }

    fn new(source: Option<Rectangle<f64, BufferCoord>>, transform: Transform, size: (u32, u32)) -> Option<Self> {
        let whole = Self::new_or_whole(None, Transform::Normal, size);
        Self::new_or_whole(source, transform, size).filter(|part| Some(*part) != whole)
    }

    fn new_or_whole(
        source: Option<Rectangle<f64, BufferCoord>>,
        transform: Transform,
        size: (u32, u32),
    ) -> Option<Self> {
        let part = shown_part(i32::try_from(size.0).ok()?, i32::try_from(size.1).ok()?, source);
        let is_empty = part.width() == 0 || part.height() == 0;
        // Not more than those of the buffer.
        let (width, height) = (part.width() as u32, part.height() as u32);
        let copy = if is_turned(transform) { (height, width) } else { (width, height) };
        (!is_empty).then_some(Self { buffer: size, part, transform, copy, matrix: None })
    }

    /// The same of a buffer in NV12, converted as the client of the surface says.
    pub fn in_nv12(self, states: &SurfaceData) -> Self {
        Self { matrix: Some(matrix_of(states, self.buffer)), ..self }
    }

    /// What the buffer is to be converted by if it is in NV12.
    pub fn matrix(&self) -> Option<Matrix> {
        self.matrix
    }

    /// The same with a copy no larger than the surface is on an output with this scale. In a
    /// direction in which that has more pixels than the part, the copy has those of the part.
    pub fn as_large_as_shown(self, surface: &RendererSurfaceState, scale: f64) -> Self {
        surface.view().map_or(self, |view| self.at_most(view.dst, scale))
    }

    fn at_most(mut self, shown: Size<i32, Logical>, scale: f64) -> Self {
        // Rounded like in `State::shown_size()`, so that the copy is shown pixel by pixel. The client
        // chose the length: converting a float cuts it down to what a u32 can be.
        let pixels = |length: i32| (f64::from(length) * scale + 0.001).round() as u32;
        self.copy = (self.copy.0.min(pixels(shown.w)).max(1), self.copy.1.min(pixels(shown.h)).max(1));
        self
    }

    /// The width and height of the copy, upright.
    pub fn size(&self) -> (u32, u32) {
        self.copy
    }

    /// How many pixels a copy can have at the most, however large the surface is shown.
    pub fn most_pixels(&self) -> usize {
        self.part.width().saturating_mul(self.part.height())
    }

    /// Which points of the buffer are the corners of what is shown: top left, top right, bottom
    /// left and bottom right, as fractions of the width and height of the buffer. They count from
    /// the first row in memory, which is the bottom of a buffer that is `y_inverted`.
    pub fn corners(&self, y_inverted: bool) -> [(f64, f64); 4] {
        let Self { buffer, part, transform, .. } = self;
        [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|(x, y)| {
            // In a part of one by one.
            let point = point_in_buffer(x, y, *transform, (1.0, 1.0).into());
            let x = (part.left as f64 + point.x * part.width() as f64) / f64::from(buffer.0);
            let y = (part.top as f64 + point.y * part.height() as f64) / f64::from(buffer.1);
            (x, if y_inverted { 1.0 - y } else { y })
        })
    }
}

/// How often a buffer was attached to a surface, for commits that were applied.
#[derive(Default)]
struct AttachedBuffers(AtomicUsize);

/// Tells whether a surface got a buffer since this was last asked, be it the same one: a client
/// can have drawn into that again. The damage does not say so. There may be none, and with a
/// transform smithay 0.7.0 looks for it in the wrong place, which can be outside of the buffer.
pub fn attached_buffers(states: &SurfaceData) -> usize {
    states.data_map.get::<AttachedBuffers>().map_or(0, |AttachedBuffers(count)| count.load(Ordering::Relaxed))
}

/// Has a new scale, transform or opaque region take effect that a client committed without a new
/// buffer, for the surfaces smithay is about to look at because of the commit.
///
/// smithay 0.7.0 looks at scale and transform of a surface only together with a new buffer, and at
/// its opaque region only with a new buffer or view, while the protocol has all of them count from
/// the commit on. So smithay is given the buffer it has once more, which it neither releases nor
/// takes for damaged.
///
/// It would show nothing if it could not tell the size of the buffer anymore, which is the case for
/// one of the driver's own protocol that was destroyed. Such a surface stays as it is until it gets
/// another buffer. The opaque region is not looked at for buffers on the GPU.
///
/// This also counts what [`attached_buffers`] tells.
pub fn note_transforms(surface: &WlSurface) {
    if is_sync_subsurface(surface) {
        return;
    }
    with_surface_tree_upward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |_, states, _| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let attributes = attributes.current();
            if let Some(BufferAssignment::NewBuffer(_)) = &attributes.buffer {
                states.data_map.insert_if_missing_threadsafe(AttachedBuffers::default);
                let AttachedBuffers(count) = states.data_map.get().expect("inserted above");
                count.fetch_add(1, Ordering::Relaxed);
            }
            let region = attributes.opaque_region.as_ref().map(region_hash);
            states.data_map.insert_if_missing_threadsafe(SeenOpaqueRegion::default);
            let seen = states.data_map.get::<SeenOpaqueRegion>().expect("inserted above");
            let region_changed = std::mem::replace(&mut *seen.0.lock().unwrap(), region) != region;
            let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else { return };
            let data = data.lock().unwrap();
            let turned = data.buffer_transform() != attributes.buffer_transform.into();
            let scaled = data.buffer_scale() != attributes.buffer_scale;
            if attributes.buffer.is_none() && (turned || scaled || region_changed) {
                let shown = data.buffer().filter(|buffer| {
                    let on_gpu = !is_shm(buffer) && get_single_pixel_buffer(buffer).is_err();
                    !on_gpu || (turned || scaled) && buffer_dimensions(buffer).is_some()
                });
                attributes.buffer = shown.map(|buffer| BufferAssignment::NewBuffer(WlBuffer::clone(buffer)));
            }
        },
        |_, _, _| true,
    );
}

/// The pixels of a buffer that are shown of a source.
///
/// A source can begin and end within a pixel. In either direction, pixels are shown that are at
/// least half within it, and at least one. smithay disconnects a client whose source is not
/// within the buffer, but that does not keep it from getting here.
fn shown_part(width: i32, height: i32, source: Option<Rectangle<f64, BufferCoord>>) -> Area {
    let (width, height) = (usize::try_from(width).unwrap_or(0), usize::try_from(height).unwrap_or(0));
    let Some(source) = source else { return Area { left: 0, top: 0, right: width, bottom: height } };
    let edges = |start: f64, length: f64, end: usize| {
        // Converting a float cuts it down to what a usize can be, and makes zero of NaN.
        let pixel = |edge: f64| (edge as usize).min(end);
        let (first, last) = (pixel((start - 0.5).ceil()), pixel((start + length + 0.5).floor()));
        if first < last {
            return (first, last);
        }
        // The pixel that the middle of the source is in.
        let last = ((start + length / 2.0) as usize).saturating_add(1).min(end);
        (last.saturating_sub(1), last)
    };
    let (left, right) = edges(source.loc.x, source.size.w, width);
    let (top, bottom) = edges(source.loc.y, source.size.h, height);
    Area { left, top, right, bottom }
}

/// What an image is made from, apart from the buffer: the image the surface showed before,
/// made of a buffer of the same [`ShmLayout`], and where the new buffer differs from it.
pub struct Previous<'a> {
    pub image: &'a Image,
    pub damage: &'a [Rectangle<i32, BufferCoord>],
}

/// The image of a `wp_single_pixel_buffer`, which is one pixel of one color. Returns `None`
/// for anything else.
pub fn image_from_single_pixel(buffer: &WlBuffer) -> Option<Image> {
    // Red, green, blue, alpha, the color premultiplied with the alpha.
    let rgba = get_single_pixel_buffer(buffer).ok()?.rgba8888();
    Some(Image::from_rgba8_premultiplied(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, 1, 1)))
}

/// Where the pixels of a wl_shm buffer are in its pool.
struct Extent {
    width: usize,
    height: usize,
    offset: usize,
    stride: usize,
    /// The bytes of a row that are pixels.
    row: usize,
    /// The end of the last row.
    end: usize,
    opaque: bool,
    /// Red is the first byte of a pixel in memory, not blue.
    red_first: bool,
}

/// What [`image_from_buffer`] reads of a buffer in a pool of `len` bytes, or `None` if it does not
/// show such a buffer.
fn extent(len: usize, data: &BufferData) -> Option<Extent> {
    let (width, height) = (usize::try_from(data.width).ok()?, usize::try_from(data.height).ok()?);
    let (offset, stride) = (usize::try_from(data.offset).ok()?, usize::try_from(data.stride).ok()?);
    let (opaque, red_first) = match data.format {
        wl_shm::Format::Argb8888 => (false, false),
        wl_shm::Format::Xrgb8888 => (true, false),
        wl_shm::Format::Abgr8888 => (false, true),
        wl_shm::Format::Xbgr8888 => (true, true),
        _ => return None,
    };
    // Sizes come from the client: none of this may overflow, also where usize is 32 bit.
    let row = width.checked_mul(4)?;
    if width == 0 || height == 0 || stride < row {
        return None;
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION || width.checked_mul(height)? > MAX_SHM_PIXELS {
        return None;
    }
    let end = stride.checked_mul(height - 1)?.checked_add(row)?.checked_add(offset)?;
    (end <= len).then_some(Extent { width, height, offset, stride, row, end, opaque, red_first })
}

/// The end of the bytes that are read of a wl_shm buffer in a pool of `len` bytes, or `None` if
/// such a buffer is not shown.
fn end_of_shown(len: usize, data: &BufferData) -> Option<usize> {
    if data.format == nv12_shm::STAND_IN {
        return nv12_shm::end(len, data);
    }
    extent(len, data).map(|extent| extent.end)
}

/// Whether a wl_shm buffer would be shown if there was room for its copy: it is not too large,
/// and it can be read.
///
/// Only the last byte is read, which is missing if any is, as a pool can only be too short at
/// its end. smithay ends the client then, as it does when it finds out while converting.
pub fn is_showable(buffer: &WlBuffer) -> bool {
    with_buffer_contents(buffer, |ptr, len, data: BufferData| {
        let Some(end) = end_of_shown(len, &data) else { return false };
        // SAFETY: smithay keeps the pool mapped for the duration of the callback and `end`,
        // which is not zero, was checked against `len`. The client can change the byte at any
        // time, so it is read as volatile and not looked at.
        unsafe { ptr.add(end - 1).read_volatile() };
        true
    })
    .unwrap_or(false)
}

/// Whether a wl_shm buffer is small enough to be shown, from what the client said about it. Unlike
/// [`is_showable`] this does not touch its memory, so that no client is ended for it.
pub fn is_small_enough(buffer: &WlBuffer) -> bool {
    with_buffer_contents(buffer, |_, len, data: BufferData| end_of_shown(len, &data).is_some()).unwrap_or(false)
}

/// Copies the part of a wl_shm buffer that its layout names into an image, upright. Returns
/// `None` for anything else, and for buffers that, with all their pixels, are larger than
/// [`MAX_DIMENSION`] or [`MAX_SHM_PIXELS`].
///
/// The image is opaque if the format has no alpha, or if the layout says that the client marked
/// all of the surface as opaque.
///
/// With a previous image, only the damage is read from the buffer and everything else is what
/// that image shows. With a transform, the damage does not count: smithay 0.7.0 gets damage in
/// surface coordinates wrong for some of them. The result is a new image in any case: Slint
/// compares images by the pointer to their pixels, so it would not notice one that was changed in
/// place.
pub fn image_from_buffer(buffer: &WlBuffer, layout: &ShmLayout, previous: Option<Previous>) -> Option<Image> {
    let part = layout.part;
    with_buffer_contents(buffer, |ptr, len, data: BufferData| {
        if data.format == nv12_shm::STAND_IN {
            // After a `wl_shm_pool.resize` that failed, smithay 0.7.0 has no memory of the pool
            // and passes a null pointer with a length of zero, of which no slice may be made. No
            // buffer fits into that, so this has to come first.
            nv12_shm::end(len, &data)?;
            // SAFETY: smithay keeps the pool mapped for the duration of the callback. The buffer
            // was just found to end within `len`, and it has at least one byte, so the pool has
            // memory: the pointer is not null and `len` bytes can be read from it. The client can
            // write to them meanwhile, see below.
            let src = unsafe { std::slice::from_raw_parts(ptr, len) };
            return nv12_shm::image(src, &data, part, layout.transform, layout.matrix?, previous);
        }
        let mut extent = extent(len, &data)?;
        extent.opaque |= layout.opaque;
        if part.right > extent.width || part.bottom > extent.height {
            return None;
        }
        // SAFETY: smithay keeps the pool mapped for the duration of the callback and the
        // range was checked against `len` by `extent()`. The client can write to the memory at any
        // time, which a slice does not allow for. Nothing goes by the values that are read, no
        // index, length or branch, so a pixel can only have a wrong color.
        let src = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some(Image::from_rgba8_premultiplied(converted(src, &extent, part, layout.transform, previous)))
    })
    .ok()
    .flatten()
}

/// The pixels of the image that [`image_from_buffer`] makes. `src` is the pool, and the part has
/// to be within the buffer.
///
/// The order of the colors is chosen here, once and not for every pixel.
fn converted(
    src: &[u8],
    extent: &Extent,
    part: Area,
    transform: Transform,
    previous: Option<Previous>,
) -> SharedPixelBuffer<Rgba8Pixel> {
    if extent.red_first {
        converted_in_order::<true>(src, extent, part, transform, previous)
    } else {
        converted_in_order::<false>(src, extent, part, transform, previous)
    }
}

/// [`converted`] for one order of the colors.
fn converted_in_order<const RED_FIRST: bool>(
    src: &[u8],
    extent: &Extent,
    part: Area,
    transform: Transform,
    previous: Option<Previous>,
) -> SharedPixelBuffer<Rgba8Pixel> {
    if transform != Transform::Normal {
        return upright_pixels::<RED_FIRST>(src, extent, part, transform);
    }
    let Extent { offset, stride, row, opaque, .. } = *extent;
    let (width, height) = (part.width(), part.height());
    let base = previous.and_then(|previous| {
        let areas = damaged_areas(previous.damage, part)?;
        let pixels = previous.image.to_rgba8_premultiplied()?;
        ((pixels.width() as usize, pixels.height() as usize) == (width, height)).then_some((pixels, areas))
    });
    let (mut pixels, areas) = match base {
        // Copying the bytes is several times faster than what `make_mut_slice()` does
        // with pixels that are shared, which is to clone them one by one.
        Some((before, areas)) => {
            (SharedPixelBuffer::clone_from_slice(before.as_bytes(), width as u32, height as u32), areas)
        }
        None => (
            to_be_overwritten(src, extent, part, width, height),
            vec![Area { left: 0, top: 0, right: width, bottom: height }],
        ),
    };
    let out = pixels.make_mut_slice();
    for Area { left, top, right, bottom } in areas {
        for y in top..bottom {
            let line = &src[offset + (part.top + y) * stride..][..row];
            let line = &line[(part.left + left) * 4..(part.left + right) * 4];
            for (dst, pixel) in out[y * width..][left..right].iter_mut().zip(line.as_chunks::<4>().0) {
                *dst = rgba::<RED_FIRST>(pixel, opaque);
            }
        }
    }
    pixels
}

/// An image of `width` by `height` pixels, which are as many as the part has, for a conversion
/// that writes every one of them: until then it has bytes of the buffer that are not to be shown.
///
/// Copying as many bytes as the image takes, from the first pixel of the part on, is several
/// times faster than [`SharedPixelBuffer::new()`], which writes its pixels one by one. A stride is
/// at least a row, so these bytes end before the part does.
fn to_be_overwritten(
    src: &[u8],
    extent: &Extent,
    part: Area,
    width: usize,
    height: usize,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let bytes = || {
        let start = part.top.checked_mul(extent.stride)?.checked_add(part.left.checked_mul(4)?)?;
        let start = start.checked_add(extent.offset)?;
        let length = width.checked_mul(height)?.checked_mul(4)?;
        src.get(start..start.checked_add(length)?)
    };
    match bytes() {
        Some(bytes) => SharedPixelBuffer::clone_from_slice(bytes, width as u32, height as u32),
        None => SharedPixelBuffer::new(width as u32, height as u32),
    }
}

/// The formats are little endian 32 bit words, so Argb8888 and Xrgb8888 are B, G, R, A in memory,
/// and Abgr8888 and Xbgr8888 are R, G, B, A. Wayland colors are premultiplied, like the images
/// made of them.
#[inline(always)]
fn rgba<const RED_FIRST: bool>(pixel: &[u8; 4], opaque: bool) -> Rgba8Pixel {
    let (r, b) = if RED_FIRST { (pixel[0], pixel[2]) } else { (pixel[2], pixel[0]) };
    Rgba8Pixel { r, g: pixel[1], b, a: if opaque { 255 } else { pixel[3] } }
}

/// The width and height of the pieces a buffer is turned in by 90 degrees. Each pixel of a row
/// comes from another row of the buffer then: in pieces, what one row has brought into the cache
/// is still there for the next. Smaller ones than this were slower, as they come back to the same
/// pages of memory more often.
const TURNED_PIECE: usize = 128;

/// The pixels of a part of a buffer, with what the client did to its content undone. The part has
/// to be within the buffer.
fn upright_pixels<const RED_FIRST: bool>(
    src: &[u8],
    extent: &Extent,
    part: Area,
    transform: Transform,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let Extent { offset, stride, opaque, .. } = *extent;
    // Where the first pixel is, in a buffer of one by one.
    let first = point_in_buffer(0.0, 0.0, transform, (1.0, 1.0).into());
    let (from_right, from_bottom) = (first.x == 1.0, first.y == 1.0);
    let row = |y: usize| {
        let y = if from_bottom { part.bottom - 1 - y } else { part.top + y };
        &src[offset + y * stride..][part.left * 4..part.right * 4]
    };
    let turned = is_turned(transform);
    let (width, height) = if turned { (part.height(), part.width()) } else { (part.width(), part.height()) };
    let mut pixels = to_be_overwritten(src, extent, part, width, height);
    let out = pixels.make_mut_slice();

    if !turned {
        for (y, out) in out.chunks_exact_mut(width).enumerate() {
            let line = row(y).as_chunks::<4>().0;
            if from_right {
                out.iter_mut().zip(line.iter().rev()).for_each(|(dst, pixel)| *dst = rgba::<RED_FIRST>(pixel, opaque));
            } else {
                out.iter_mut().zip(line).for_each(|(dst, pixel)| *dst = rgba::<RED_FIRST>(pixel, opaque));
            }
        }
        return pixels;
    }
    // A column of the image is a row of the buffer.
    for top in (0..height).step_by(TURNED_PIECE) {
        for left in (0..width).step_by(TURNED_PIECE) {
            for x in left..(left + TURNED_PIECE).min(width) {
                let line = row(x).as_chunks::<4>().0;
                for y in top..(top + TURNED_PIECE).min(height) {
                    let column = if from_right { height - 1 - y } else { y };
                    out[y * width + x] = rgba::<RED_FIRST>(&line[column], opaque);
                }
            }
        }
    }
    pixels
}

/// Some of the pixels of a buffer or an image, and within it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Area {
    fn width(&self) -> usize {
        self.right.saturating_sub(self.left)
    }

    fn height(&self) -> usize {
        self.bottom.saturating_sub(self.top)
    }
}

/// What a row of a damaged area costs on top of its pixels, counted in pixels.
const ROW_COST: usize = 8;

/// What damage covers of the part of a buffer that is shown, relative to that part, or `None`
/// if converting that piece by piece is no less work than converting all of the part. Clients
/// can send any number of rectangles, small ones and the same ones again: this bounds what a
/// commit costs.
fn damaged_areas(damage: &[Rectangle<i32, BufferCoord>], part: Area) -> Option<Vec<Area>> {
    let whole = part.width().checked_mul(part.height())?;
    let clip = |start: i32, length: i32, first: usize, end: usize| {
        let within = |position: i32| usize::try_from(position).unwrap_or(0).min(end).saturating_sub(first);
        (within(start), within(start.saturating_add(length)))
    };
    let mut areas = Vec::new();
    let mut cost = 0usize;
    for rect in damage {
        let (left, right) = clip(rect.loc.x, rect.size.w, part.left, part.right);
        let (top, bottom) = clip(rect.loc.y, rect.size.h, part.top, part.bottom);
        if left >= right || top >= bottom {
            continue;
        }
        cost = cost.saturating_add((right - left).saturating_add(ROW_COST).saturating_mul(bottom - top));
        if cost >= whole {
            return None;
        }
        areas.push(Area { left, top, right, bottom });
    }
    Some(areas)
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::Write as _;
    use std::os::fd::{AsFd as _, FromRawFd as _};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    use smithay::reexports::wayland_server::Display;
    use smithay::wayland::buffer::BufferHandler;
    use smithay::wayland::shm::{ShmHandler, ShmState};
    use wayland_client::protocol::{wl_buffer, wl_registry, wl_shm as client_shm, wl_shm_pool};
    use wayland_client::{Connection, Proxy as _};

    use super::*;

    /// What a server needs for buffers in shared memory, and no more.
    struct ShmServer(ShmState);

    impl BufferHandler for ShmServer {
        fn buffer_destroyed(&mut self, _: &WlBuffer) {}
    }

    impl ShmHandler for ShmServer {
        fn shm_state(&self) -> &ShmState {
            &self.0
        }
    }

    smithay::delegate_shm!(ShmServer);

    /// A client that reads nothing of what it is told.
    struct Deaf;

    wayland_client::delegate_noop!(Deaf: ignore wl_registry::WlRegistry);
    wayland_client::delegate_noop!(Deaf: ignore client_shm::WlShm);
    wayland_client::delegate_noop!(Deaf: wl_shm_pool::WlShmPool);
    wayland_client::delegate_noop!(Deaf: ignore wl_buffer::WlBuffer);

    /// Has `look` see a buffer of 2 by 1 pixels with these bytes, as a client makes it.
    fn with_a_buffer<T>(bytes: [u8; 8], format: client_shm::Format, look: impl FnOnce(&WlBuffer) -> T) -> T {
        let mut display = Display::<ShmServer>::new().unwrap();
        let mut handle = display.handle();
        let mut server = ShmServer(ShmState::new::<ShmServer>(&handle, SHM_FORMATS));
        let (ours, theirs) = UnixStream::pair().unwrap();
        let client = handle.insert_client(theirs, Arc::new(())).unwrap();
        let connection = Connection::from_socket(ours).unwrap();
        let queue = connection.new_event_queue::<Deaf>();
        // SAFETY: the name is a string that ends with a NUL.
        let fd = unsafe { libc::memfd_create(c"pixels".as_ptr(), libc::MFD_CLOEXEC) };
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        // SAFETY: the descriptor was just made, and nothing else owns it.
        let mut file = unsafe { File::from_raw_fd(fd) };
        file.write_all(&bytes).unwrap();
        let registry = connection.display().get_registry(&queue.handle(), ());
        // `wl_shm` is the only global, and the first one has the name 1.
        let shm: client_shm::WlShm = registry.bind(1, 1, &queue.handle(), ());
        let pool = shm.create_pool(file.as_fd(), 8, &queue.handle(), ());
        let buffer = pool.create_buffer(0, 2, 1, 8, format, &queue.handle(), ());
        connection.flush().unwrap();
        display.dispatch_clients(&mut server).unwrap();
        look(&client.object_from_protocol_id(&handle, buffer.id().protocol_id()).expect("the buffer"))
    }

    /// The alpha of a format without one is not looked at, and neither is that of any format once
    /// the client has said that all of the surface is opaque.
    #[test]
    fn a_buffer_is_opaque_by_its_format_or_by_what_the_client_says() {
        use client_shm::Format;
        for (format, on_server, has_alpha) in [
            (Format::Argb8888, wl_shm::Format::Argb8888, true),
            (Format::Xrgb8888, wl_shm::Format::Xrgb8888, false),
            (Format::Abgr8888, wl_shm::Format::Abgr8888, true),
            (Format::Xbgr8888, wl_shm::Format::Xbgr8888, false),
        ] {
            with_a_buffer([0; 8], format, |buffer| {
                for opaque in [false, true] {
                    let part = area(0, 0, 2, 1);
                    let layout = ShmLayout {
                        width: 2,
                        height: 1,
                        format: on_server,
                        part,
                        transform: Transform::Normal,
                        opaque,
                        matrix: None,
                    };
                    let image = image_from_buffer(buffer, &layout, None).unwrap();
                    let alpha = if opaque || !has_alpha { 255 } else { 0 };
                    let pixels = image.to_rgba8_premultiplied().unwrap();
                    assert!(pixels.as_slice().iter().all(|pixel| pixel.a == alpha), "{format:?} {opaque}");
                    // No such part of it: the layout is that of another buffer.
                    for part in [area(0, 0, 3, 1), area(0, 0, 2, 2)] {
                        assert!(image_from_buffer(buffer, &ShmLayout { part, ..layout }, None).is_none());
                    }
                }
            });
        }
    }

    fn area(left: usize, top: usize, right: usize, bottom: usize) -> Area {
        Area { left, top, right, bottom }
    }

    fn part(x: f64, y: f64, width: f64, height: f64) -> Area {
        shown_part(100, 60, Some(Rectangle::new((x, y).into(), (width, height).into())))
    }

    #[test]
    fn whole_buffer_without_a_source() {
        assert_eq!(shown_part(100, 60, None), area(0, 0, 100, 60));
        assert_eq!(part(0.0, 0.0, 100.0, 60.0), area(0, 0, 100, 60));
    }

    #[test]
    fn edges_go_to_the_nearest_pixel() {
        assert_eq!(part(10.0, 20.0, 40.0, 30.0), area(10, 20, 50, 50));
        assert_eq!(part(10.25, 20.75, 40.0, 29.5), area(10, 21, 50, 50));
        // What weston-scaler asks for at a scale of 2, but for the size of the buffer.
        assert_eq!(part(42.5, 5.5, 50.5, 50.0), area(42, 5, 93, 56));
        // Parts that touch have no pixel in common and leave none out.
        assert_eq!(part(0.0, 0.0, 33.4, 60.0).right, part(33.4, 0.0, 33.3, 60.0).left);
    }

    #[test]
    fn at_least_one_pixel_is_left() {
        assert_eq!(part(30.1, 40.6, 0.2, 0.2), area(30, 40, 31, 41));
        assert_eq!(part(99.9, 59.9, 0.1, 0.1), area(99, 59, 100, 60));
        assert_eq!(part(0.0, 0.0, 0.004, 0.004), area(0, 0, 1, 1));
        // Across an edge, and less than half of either pixel: the one that its middle is in.
        assert_eq!(part(30.6, 40.9, 0.5, 0.5), area(30, 41, 31, 42));
    }

    #[test]
    fn what_is_not_in_the_buffer_does_no_harm() {
        for value in [-1e300, -5.0, 0.0, 99.9, 100.0, 1e9, 1e300, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            for length in [-1e300, -5.0, 0.0, 1.0, 1e9, 1e300, f64::INFINITY, f64::NAN] {
                // Set afterwards, as making a negative size of them panics in debug builds.
                let mut source = Rectangle::from_size((1.0, 1.0).into());
                (source.loc.x, source.loc.y) = (value, value);
                (source.size.w, source.size.h) = (length, length);
                let part = shown_part(100, 60, Some(source));
                assert!(part.left < part.right && part.right <= 100, "{value} {length}: {part:?}");
                assert!(part.top < part.bottom && part.bottom <= 60, "{value} {length}: {part:?}");
            }
        }
        // smithay refuses such buffers, there is no pixel to be left.
        let source = Rectangle::new((0.0, 0.0).into(), (5.0, 5.0).into());
        assert_eq!(shown_part(0, -5, Some(source)), area(0, 0, 0, 0));
    }

    /// A source of 6.5 to 27.5 by 11 to 25.5 pixels, in a buffer of 100 by 60.
    #[test]
    fn corners_of_a_fractional_source_for_every_transform() {
        let source = Rectangle::new((3.25, 5.5).into(), (10.5, 7.25).into());
        for (transform, corners) in [
            (Transform::Normal, [(6.5, 11.0), (27.5, 11.0), (6.5, 25.5), (27.5, 25.5)]),
            (Transform::_90, [(11.0, 53.5), (11.0, 32.5), (25.5, 53.5), (25.5, 32.5)]),
            (Transform::_180, [(93.5, 49.0), (72.5, 49.0), (93.5, 34.5), (72.5, 34.5)]),
            (Transform::_270, [(89.0, 6.5), (89.0, 27.5), (74.5, 6.5), (74.5, 27.5)]),
            (Transform::Flipped, [(93.5, 11.0), (72.5, 11.0), (93.5, 25.5), (72.5, 25.5)]),
            (Transform::Flipped90, [(11.0, 6.5), (11.0, 27.5), (25.5, 6.5), (25.5, 27.5)]),
            (Transform::Flipped180, [(6.5, 49.0), (27.5, 49.0), (6.5, 34.5), (27.5, 34.5)]),
            (Transform::Flipped270, [(89.0, 53.5), (89.0, 32.5), (74.5, 53.5), (74.5, 32.5)]),
        ] {
            let expected = corners.map(Point::from);
            assert_eq!(corners_in_buffer(source, 2, transform, (100, 60).into()), expected, "{transform:?}");
        }
    }

    fn gpu_part(source: Option<(f64, f64, f64, f64)>, scale: i32, transform: Transform) -> Option<GpuPart> {
        let source = source.map(|(x, y, width, height)| {
            let source = Rectangle::new((x, y).into(), (width, height).into());
            rectangle_in_buffer(source, scale, transform, (100, 60).into())
        });
        GpuPart::new(source, transform, (100, 60))
    }

    #[test]
    fn only_a_part_or_a_transform_is_drawn_for_a_buffer_on_the_gpu() {
        assert_eq!(gpu_part(None, 1, Transform::Normal), None);
        assert_eq!(gpu_part(Some((0.0, 0.0, 100.0, 60.0)), 1, Transform::Normal), None);
        assert_eq!(gpu_part(Some((0.0, 0.0, 50.0, 30.0)), 2, Transform::Normal), None);
        // What is left out is less than half a pixel, so all of them are shown.
        assert_eq!(gpu_part(Some((0.25, 0.0, 99.5, 59.75)), 1, Transform::Normal), None);

        assert!(gpu_part(Some((0.0, 0.0, 99.0, 60.0)), 1, Transform::Normal).is_some());
        assert!(gpu_part(Some((0.0, 1.0, 100.0, 59.0)), 1, Transform::Normal).is_some());
        for transform in &TRANSFORMS[1..] {
            assert!(gpu_part(None, 1, *transform).is_some(), "{transform:?}");
        }
        // There are no such buffers, and no textures for them.
        assert_eq!(GpuPart::new(None, Transform::_90, (0, 60)), None);
        assert_eq!(GpuPart::new(None, Transform::_90, (u32::MAX, 60)), None);
    }

    #[test]
    fn a_copy_is_no_larger_than_it_is_shown_nor_than_the_part() {
        let size = |transform, shown: (i32, i32), scale| {
            let part = GpuPart::new_or_whole(None, transform, (100, 60)).unwrap();
            let copy = part.at_most(shown.into(), scale);
            assert_eq!(copy.corners(false), part.corners(false));
            assert_eq!((part.most_pixels(), copy.most_pixels()), (6000, 6000));
            copy.size()
        };
        assert_eq!(size(Transform::Normal, (47, 28), 1.0), (47, 28));
        assert_eq!(size(Transform::Normal, (47, 28), 1.5), (71, 42));
        // Each direction by itself, and as seen on the surface.
        assert_eq!(size(Transform::Normal, (47, 200), 1.0), (47, 60));
        assert_eq!(size(Transform::_90, (47, 200), 1.0), (47, 100));
        assert_eq!(size(Transform::Normal, (100, 60), 2.0), (100, 60));
        // A scale that is a little less than what the client was told, as one from an f32 can be.
        assert_eq!(size(Transform::Normal, (45, 15), 1.1 - 1e-8), (50, 17));
        // What no client should ask for.
        assert_eq!(size(Transform::Normal, (1, 1), 0.25), (1, 1));
        assert_eq!(size(Transform::Normal, (0, 0), 8.0), (1, 1));
        assert_eq!(size(Transform::Normal, (i32::MAX, i32::MAX), 8.0), (100, 60));
        assert_eq!(size(Transform::Normal, (47, 28), f64::NAN), (1, 1));
    }

    /// A source of 6.5 to 27.5 by 11 to 25.5 pixels, as above, of which 6 to 28 by 11 to 26 is
    /// shown without a transform.
    #[test]
    fn corners_of_what_is_drawn_for_every_transform() {
        for (transform, size, corners) in [
            (Transform::Normal, (22, 15), [(6, 11), (28, 11), (6, 26), (28, 26)]),
            (Transform::_90, (22, 15), [(11, 54), (11, 32), (26, 54), (26, 32)]),
            (Transform::_180, (22, 15), [(94, 49), (72, 49), (94, 34), (72, 34)]),
            (Transform::_270, (22, 15), [(89, 6), (89, 28), (74, 6), (74, 28)]),
            (Transform::Flipped, (22, 15), [(94, 11), (72, 11), (94, 26), (72, 26)]),
            (Transform::Flipped90, (22, 15), [(11, 6), (11, 28), (26, 6), (26, 28)]),
            (Transform::Flipped180, (22, 15), [(6, 49), (28, 49), (6, 34), (28, 34)]),
            (Transform::Flipped270, (22, 15), [(89, 54), (89, 32), (74, 54), (74, 32)]),
        ] {
            let part = gpu_part(Some((3.25, 5.5, 10.5, 7.25)), 2, transform).unwrap();
            assert_eq!(part.size(), size, "{transform:?}");
            for y_inverted in [false, true] {
                for ((x, y), expected) in part.corners(y_inverted).into_iter().zip(corners) {
                    let expected = (expected.0, if y_inverted { 60 - expected.1 } else { expected.1 });
                    let found = (x * 100.0, y * 60.0);
                    let off = (found.0 - f64::from(expected.0)).abs() + (found.1 - f64::from(expected.1)).abs();
                    assert!(off < 1e-9, "{transform:?} {y_inverted}: {found:?} instead of {expected:?}");
                }
            }
        }
    }

    /// Takes the pixels from where the corners say, and compares them with what the conversion of
    /// a wl_shm buffer makes of the same part.
    #[test]
    fn what_is_drawn_has_the_pixels_of_a_converted_buffer() {
        let (width, height) = (100, 60);
        let src: Vec<u8> = (0..width * height * 4).map(|i| (i % 251) as u8).collect();
        let format = wl_shm::Format::Argb8888;
        let data = BufferData { offset: 0, width: 100, height: 60, stride: 400, format };
        let extent = extent(src.len(), &data).unwrap();
        for transform in TRANSFORMS {
            for source in [None, Some((3.25, 5.5, 10.5, 7.25)), Some((10.1, 0.3, 0.2, 20.0))] {
                let Some(drawn) = gpu_part(source, 2, transform) else { continue };
                let pixels = converted(&src, &extent, drawn.part, transform, None);
                assert_eq!((pixels.width(), pixels.height()), drawn.size(), "{transform:?} {source:?}");
                for y_inverted in [false, true] {
                    let [start, right, bottom, _] = drawn.corners(y_inverted);
                    for (i, pixel) in pixels.as_slice().iter().enumerate() {
                        let u = ((i as u32 % pixels.width()) as f64 + 0.5) / f64::from(pixels.width());
                        let v = ((i as u32 / pixels.width()) as f64 + 0.5) / f64::from(pixels.height());
                        let x = start.0 + u * (right.0 - start.0) + v * (bottom.0 - start.0);
                        let y = start.1 + u * (right.1 - start.1) + v * (bottom.1 - start.1);
                        let row = (y * height as f64) as usize;
                        let row = if y_inverted { height - 1 - row } else { row };
                        let start = (row * width + (x * width as f64) as usize) * 4;
                        let [b, g, r, a] = src[start..start + 4].try_into().unwrap();
                        assert_eq!(*pixel, Rgba8Pixel { r, g, b, a }, "{transform:?} {source:?} {y_inverted} {i}");
                    }
                }
            }
        }
    }

    #[test]
    fn what_is_not_all_there_or_too_large_is_not_read() {
        let format = wl_shm::Format::Argb8888;
        let is_read = |len, (width, height), offset, stride| {
            extent(len, &BufferData { offset, width, height, stride, format }).is_some()
        };
        // Rows of 28 bytes that begin 32 bytes apart, the first one after 12: 168 in all.
        assert!(is_read(168, (7, 5), 12, 32));
        assert!(!is_read(167, (7, 5), 12, 32));
        assert!(!is_read(168, (7, 5), 13, 32));
        assert!(is_read(200, (7, 5), 12, 28));
        assert!(!is_read(200, (7, 5), 12, 27), "rows that overlap");
        assert!(!is_read(200, (0, 5), 0, 32) && !is_read(200, (7, 0), 0, 32) && !is_read(200, (-7, 5), 0, 32));

        // As many pixels as there can be, and one row more. Nothing is read here.
        let largest = |height: usize| {
            let width = MAX_SHM_PIXELS / 4096;
            is_read(width * height * 4, (width as i32, height as i32), 0, width as i32 * 4)
        };
        assert!(largest(4096));
        assert!(!largest(4097));
    }

    #[test]
    fn damage_is_relative_to_the_part() {
        let part = area(10, 20, 50, 50);
        let damaged = |x, y, w, h| damaged_areas(&[Rectangle::new((x, y).into(), (w, h).into())], part);
        assert_eq!(damaged(20, 30, 5, 6), Some(vec![area(10, 10, 15, 16)]));
        assert_eq!(damaged(0, 0, 13, 24), Some(vec![area(0, 0, 3, 4)]));
        assert_eq!(damaged(45, 48, i32::MAX, i32::MAX), Some(vec![area(35, 28, 40, 30)]));
        for (x, y, w, h) in [(0, 0, 10, 60), (50, 0, 50, 60), (0, 0, 100, 20), (0, 50, 100, 10), (i32::MIN, 0, 5, 60)] {
            assert_eq!(damaged(x, y, w, h), Some(vec![]));
        }
    }

    #[test]
    fn damage_costs_no_more_than_the_part() {
        let rect = Rectangle::new((10, 20).into(), (20, 10).into());
        let part = area(10, 20, 50, 50);
        // 28 for each of ten rows, of 1200 pixels.
        assert_eq!(damaged_areas(&[rect; 4], part).map(|areas| areas.len()), Some(4));
        assert_eq!(damaged_areas(&[rect; 5], part), None);
        assert_eq!(damaged_areas(&[rect; 5], area(0, 0, 100, 60)).map(|areas| areas.len()), Some(5));
    }

    const TRANSFORMS: [Transform; 8] = [
        Transform::Normal,
        Transform::_90,
        Transform::_180,
        Transform::_270,
        Transform::Flipped,
        Transform::Flipped90,
        Transform::Flipped180,
        Transform::Flipped270,
    ];

    /// Converts a part of a buffer with every transform, in a pool that ends with the last row of
    /// the buffer, and compares every pixel. All bytes differ from their neighbours, also those of
    /// the padding, so whatever was copied and not written over shows.
    fn every_pixel_is_converted((width, height): (usize, usize), offset: usize, padding: usize, part: Area) {
        let stride = width * 4 + padding;
        let len = offset + stride * (height - 1) + width * 4;
        let src: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        for format in SHM_FORMATS {
            let data = BufferData {
                offset: offset as i32,
                width: width as i32,
                height: height as i32,
                stride: stride as i32,
                format,
            };
            let extent = extent(len, &data).expect("a buffer that is shown");
            for transform in TRANSFORMS {
                let pixels = converted(&src, &extent, part, transform, None);
                let size =
                    if is_turned(transform) { (part.height(), part.width()) } else { (part.width(), part.height()) };
                assert_eq!((pixels.width() as usize, pixels.height() as usize), size, "{transform:?}");
                let part_size = Size::from((part.width() as f64, part.height() as f64));
                for (i, pixel) in pixels.as_slice().iter().enumerate() {
                    // Where the middle of the pixel is in the part.
                    let (x, y) = ((i % size.0) as f64 + 0.5, (i / size.0) as f64 + 0.5);
                    let at = point_in_buffer(x, y, transform, part_size);
                    let start = offset + (part.top + at.y as usize) * stride + (part.left + at.x as usize) * 4;
                    let &[first, g, third, last] = &src[start..start + 4] else { unreachable!() };
                    let (r, b, a) = match format {
                        wl_shm::Format::Argb8888 => (third, first, last),
                        wl_shm::Format::Xrgb8888 => (third, first, 255),
                        wl_shm::Format::Abgr8888 => (first, third, last),
                        wl_shm::Format::Xbgr8888 => (first, third, 255),
                        _ => unreachable!("{format:?}"),
                    };
                    let expected = Rgba8Pixel { r, g, b, a };
                    assert_eq!(*pixel, expected, "{width}x{height} {format:?} {part:?} {transform:?} {i}");
                }
            }
        }
    }

    #[test]
    fn every_pixel_of_the_smallest_buffers_is_converted() {
        for size in [(1, 1), (2, 1), (1, 2), (2, 2), (3, 2)] {
            for (offset, padding) in [(0, 0), (0, 1), (5, 12)] {
                every_pixel_is_converted(size, offset, padding, area(0, 0, size.0, size.1));
            }
        }
    }

    #[test]
    fn every_pixel_is_converted_with_a_stride_larger_than_a_row() {
        // Larger than a turned piece in one direction.
        for padding in [1, 4, 4000] {
            every_pixel_is_converted((TURNED_PIECE + 3, 5), 8, padding, area(0, 0, TURNED_PIECE + 3, 5));
            every_pixel_is_converted((5, TURNED_PIECE + 3), 8, padding, area(1, 2, 4, TURNED_PIECE + 3));
        }
    }

    #[test]
    fn every_pixel_of_a_part_in_the_last_row_is_converted() {
        for (offset, padding) in [(0, 0), (3, 0), (0, 8), (3, 8)] {
            // A part of the last row, its last pixel, and all of the last column.
            every_pixel_is_converted((7, 5), offset, padding, area(2, 4, 6, 5));
            every_pixel_is_converted((7, 5), offset, padding, area(6, 4, 7, 5));
            every_pixel_is_converted((7, 5), offset, padding, area(6, 0, 7, 5));
            // One that ends in the last row.
            every_pixel_is_converted((7, 5), offset, padding, area(3, 1, 7, 5));
        }
    }

    #[test]
    fn every_pixel_is_converted_in_several_turned_pieces() {
        let size = (2 * TURNED_PIECE + 3, 2 * TURNED_PIECE + 5);
        for (offset, padding) in [(0, 0), (8, 4)] {
            every_pixel_is_converted(size, offset, padding, area(0, 0, size.0, size.1));
            every_pixel_is_converted(size, offset, padding, area(1, 2, size.0 - 1, size.1 - 1));
        }
    }

    /// What `extent()` makes of a buffer in a pool with as many bytes as its sizes ask for.
    fn is_read(width: i32, height: i32, stride: i32) -> bool {
        let data = BufferData { offset: 0, width, height, stride, format: wl_shm::Format::Argb8888 };
        extent(usize::MAX, &data).is_some()
    }

    #[test]
    fn buffers_are_read_up_to_their_limits() {
        let (max, pixels) = (MAX_DIMENSION as i32, MAX_SHM_PIXELS as i32);
        assert!(is_read(1, 1, 4));
        assert!(is_read(max, 1, max * 4));
        assert!(!is_read(max + 1, 1, (max + 1) * 4));
        assert!(is_read(1, max, 4));
        assert!(!is_read(1, max + 1, 4));
        assert_eq!(pixels, 8192 * 8192);
        assert!(is_read(8192, 8192, 8192 * 4));
        assert!(is_read(max, pixels / max, max * 4));
        assert!(!is_read(max, pixels / max + 1, max * 4));
    }

    #[test]
    fn a_buffer_without_pixels_or_with_rows_that_overlap_is_not_read() {
        assert!(!is_read(0, 1, 4));
        assert!(!is_read(1, 0, 4));
        assert!(!is_read(2, 2, 7));
        assert!(!is_read(-1, 1, 4));
        assert!(!is_read(1, -1, 4));
    }

    #[test]
    fn a_buffer_that_does_not_end_in_its_pool_is_not_read() {
        // Two rows of two pixels, from byte 5 on, with 4 bytes of padding between them.
        let data = BufferData { offset: 5, width: 2, height: 2, stride: 12, format: wl_shm::Format::Argb8888 };
        assert_eq!(extent(25, &data).map(|extent| extent.end), Some(25));
        assert!(extent(24, &data).is_none());
    }

    #[test]
    fn the_copies_may_take_a_gibibyte_unless_told_otherwise() {
        assert_eq!(DEFAULT_SHM_MEMORY_LIMIT, if usize::BITS == 32 { 512 << 20 } else { 1024 << 20 });
    }

    /// The pixel is the one the middle of the source is in, not the one it begins in.
    #[test]
    fn a_source_without_half_a_pixel_shows_the_one_in_its_middle() {
        assert_eq!(part(30.7, 40.7, 0.6, 0.6), area(31, 41, 32, 42));
    }

    #[test]
    fn a_buffer_of_a_negative_size_has_no_pixels() {
        assert_eq!(shown_part(-5, -5, None), area(0, 0, 0, 0));
        let source = Rectangle::new((0.0, 0.0).into(), (5.0, 5.0).into());
        assert_eq!(shown_part(-5, 5, Some(source)), area(0, 0, 0, 5));
        assert_eq!(shown_part(5, -5, Some(source)), area(0, 0, 5, 0));
    }

    /// Rows of eight pixels' cost each: a rectangle of 32 by 30 costs as much as all of 40 by 30.
    #[test]
    fn damage_that_costs_as_much_as_the_part_is_converted_with_all_of_it() {
        let part = area(0, 0, 40, 30);
        let damaged = |width| damaged_areas(&[Rectangle::new((0, 0).into(), (width, 30).into())], part);
        assert_eq!(damaged(31), Some(vec![area(0, 0, 31, 30)]));
        assert_eq!(damaged(32), None);
    }

    #[test]
    fn damage_that_begins_before_the_buffer_counts_where_it_is_in_it() {
        let rect = Rectangle::new((-5, -5).into(), (15, 11).into());
        assert_eq!(damaged_areas(&[rect], area(0, 0, 100, 60)), Some(vec![area(0, 0, 10, 6)]));
    }

    /// The previous image is black and the buffer is not, so what was read from the buffer shows.
    #[test]
    fn only_the_damage_is_read_if_there_is_an_image_of_the_same_size_from_before() {
        let src = [255; 40 * 30 * 4];
        let data = BufferData { offset: 0, width: 40, height: 30, stride: 160, format: wl_shm::Format::Argb8888 };
        let extent = extent(src.len(), &data).unwrap();
        let damage = [Rectangle::new((3, 4).into(), (5, 6).into())];
        let read = |width, height| {
            let image = Image::from_rgba8_premultiplied(SharedPixelBuffer::new(width, height));
            let previous = Previous { image: &image, damage: &damage };
            let pixels = converted(&src, &extent, area(0, 0, 40, 30), Transform::Normal, Some(previous));
            assert_eq!((pixels.width(), pixels.height()), (40, 30));
            pixels.as_slice().iter().map(|pixel| pixel.r == 255).collect::<Vec<_>>()
        };
        let damaged: Vec<_> = (0..1200).map(|i| (3..8).contains(&(i % 40)) && (4..10).contains(&(i / 40))).collect();
        assert_eq!(read(40, 30), damaged);
        for (width, height) in [(39, 30), (40, 31), (30, 40)] {
            assert_eq!(read(width, height), [true; 1200], "{width}x{height}");
        }
    }

    #[test]
    fn regions_that_differ_have_different_hashes() {
        let hash = |rects: &[(RectangleKind, [i32; 4])]| {
            let rects = rects.iter().map(|&(kind, [x, y, w, h])| (kind, Rectangle::new((x, y).into(), (w, h).into())));
            region_hash(&RegionAttributes { rects: rects.collect() })
        };
        let (add, subtract) = (RectangleKind::Add, RectangleKind::Subtract);
        let rect = [1, 2, 3, 4];
        let regions: [&[_]; 12] = [
            &[],
            // The same numbers in another order, of the place and of the size.
            &[(add, [2, 1, 3, 4])],
            &[(add, [1, 2, 4, 3])],
            // Nothing but its number tells this one from no rectangle at all.
            &[(subtract, [0; 4])],
            &[(add, rect)],
            &[(subtract, rect)],
            &[(add, [9, 2, 3, 4])],
            &[(add, [1, 9, 3, 4])],
            &[(add, [1, 2, 9, 4])],
            &[(add, [1, 2, 3, 9])],
            &[(add, rect), (add, rect)],
            &[(add, rect), (subtract, rect)],
        ];
        let hashes: Vec<_> = regions.iter().map(|rects| hash(rects)).collect();
        for (i, first) in hashes.iter().enumerate() {
            for (j, second) in hashes.iter().enumerate().skip(i + 1) {
                assert_ne!(first, second, "{i} and {j}");
            }
        }
    }
}
