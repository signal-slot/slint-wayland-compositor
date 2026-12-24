//! Conversion of client buffers into `slint::Image`.

use std::collections::HashMap;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm, wl_surface::WlSurface};
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Buffer as BufferCoord, Rectangle};
use smithay::wayland::shm::{with_buffer_contents, BufferData};
use smithay::wayland::single_pixel_buffer::get_single_pixel_buffer;

/// The shm formats that [`image_from_buffer`] understands.
pub const SHM_FORMATS: [wl_shm::Format; 2] = [wl_shm::Format::Argb8888, wl_shm::Format::Xrgb8888];

/// The largest buffer that is shown, in either direction.
pub const MAX_DIMENSION: usize = 16384;
/// The largest shm buffer that is shown. What is shown is a copy of it, so without a limit
/// a client could have the compositor allocate whatever the client's pool holds.
pub const MAX_SHM_PIXELS: usize = 8192 * 8192;
/// How much memory the copies of all shm buffers together may take, unless
/// `Compositor::set_shm_memory_limit()` says otherwise. One buffer can be within its own
/// limit, many of them on many surfaces still add up.
pub const DEFAULT_SHM_MEMORY_LIMIT: usize = 1 << 30;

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
}

/// The layout of a wl_shm buffer, or `None` if it is not one.
pub fn shm_layout(buffer: &WlBuffer) -> Option<ShmLayout> {
    with_buffer_contents(buffer, |_, _, data: BufferData| ShmLayout {
        width: data.width,
        height: data.height,
        format: data.format,
    })
    .ok()
}

/// What an image is made from, apart from the buffer: the image the surface showed before,
/// made of a buffer of the same [`ShmLayout`], and where the new buffer differs from it.
pub struct Previous<'a> {
    pub image: &'a Image,
    pub damage: &'a [Rectangle<i32, BufferCoord>],
}

/// The memory a copy of a wl_shm buffer takes, or `None` if it is not one.
pub fn shm_bytes(buffer: &WlBuffer) -> Option<usize> {
    with_buffer_contents(buffer, |_, _, data: BufferData| {
        usize::try_from(data.width).ok()?.checked_mul(usize::try_from(data.height).ok()?)?.checked_mul(4)
    })
    .ok()
    .flatten()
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
}

/// What [`image_from_buffer`] reads of a buffer in a pool of `len` bytes, or `None` if it does not
/// show such a buffer.
fn extent(len: usize, data: &BufferData) -> Option<Extent> {
    let (width, height) = (usize::try_from(data.width).ok()?, usize::try_from(data.height).ok()?);
    let (offset, stride) = (usize::try_from(data.offset).ok()?, usize::try_from(data.stride).ok()?);
    let opaque = match data.format {
        wl_shm::Format::Argb8888 => false,
        wl_shm::Format::Xrgb8888 => true,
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
    (end <= len).then_some(Extent { width, height, offset, stride, row, end, opaque })
}

/// Whether a wl_shm buffer would be shown if there was room for its copy: it is not too large,
/// and it can be read.
///
/// Only the last byte is read, which is missing if any is, as a pool can only be too short at
/// its end. smithay ends the client then, as it does when it finds out while converting.
pub fn is_showable(buffer: &WlBuffer) -> bool {
    with_buffer_contents(buffer, |ptr, len, data: BufferData| {
        let Some(extent) = extent(len, &data) else { return false };
        // SAFETY: smithay keeps the pool mapped for the duration of the callback and `end`,
        // which is not zero, was checked against `len`. The client can change the byte at any
        // time, so it is read as volatile and not looked at.
        unsafe { ptr.add(extent.end - 1).read_volatile() };
        true
    })
    .unwrap_or(false)
}

/// Copies a wl_shm buffer into an image. Returns `None` for anything else, and for buffers
/// that are larger than [`MAX_DIMENSION`] or [`MAX_SHM_PIXELS`].
///
/// With a previous image, only the damage is read from the buffer and everything else is what
/// that image shows. The result is a new image in any case: Slint compares images by the
/// pointer to their pixels, so it would not notice one that was changed in place.
pub fn image_from_buffer(buffer: &WlBuffer, previous: Option<Previous>) -> Option<Image> {
    with_buffer_contents(buffer, |ptr, len, data: BufferData| {
        let Extent { width, height, offset, stride, row, opaque, .. } = extent(len, &data)?;
        // SAFETY: smithay keeps the pool mapped for the duration of the callback and the
        // range was checked against `len` by `extent()`.
        let src = unsafe { std::slice::from_raw_parts(ptr, len) };

        let base = previous.and_then(|previous| {
            let areas = damaged_areas(previous.damage, width, height)?;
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
                SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32),
                vec![Area { left: 0, top: 0, right: width, bottom: height }],
            ),
        };
        let out = pixels.make_mut_slice();
        for Area { left, top, right, bottom } in areas {
            for y in top..bottom {
                let line = &src[offset + y * stride..][..row][left * 4..right * 4];
                // Both formats are little endian 32 bit words, so B, G, R, A in memory.
                // Wayland colors are premultiplied, like the image created below.
                for (dst, bgra) in out[y * width..][left..right].iter_mut().zip(line.as_chunks::<4>().0) {
                    *dst = Rgba8Pixel { r: bgra[2], g: bgra[1], b: bgra[0], a: if opaque { 255 } else { bgra[3] } };
                }
            }
        }
        Some(Image::from_rgba8_premultiplied(pixels))
    })
    .ok()
    .flatten()
}

/// A part of a buffer that is not empty and within it.
struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

/// What a row of a damaged area costs on top of its pixels, counted in pixels.
const ROW_COST: usize = 8;

/// The parts of a buffer that damage covers, or `None` if converting them one by one is no
/// less work than converting the whole buffer. Clients can send any number of rectangles,
/// small ones and the same ones again: this bounds what a commit costs.
fn damaged_areas(damage: &[Rectangle<i32, BufferCoord>], width: usize, height: usize) -> Option<Vec<Area>> {
    let whole = width.checked_mul(height)?;
    let clip = |start: i32, length: i32, end: usize| {
        let within = |position: i32| usize::try_from(position).unwrap_or(0).min(end);
        (within(start), within(start.saturating_add(length)))
    };
    let mut areas = Vec::new();
    let mut cost = 0usize;
    for rect in damage {
        let (left, right) = clip(rect.loc.x, rect.size.w, width);
        let (top, bottom) = clip(rect.loc.y, rect.size.h, height);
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
