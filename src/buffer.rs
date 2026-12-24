//! Conversion of client buffers into `slint::Image`.

use std::collections::HashMap;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use smithay::backend::renderer::utils::RendererSurfaceState;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm, wl_surface::WlSurface};
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Buffer as BufferCoord, Rectangle, Transform};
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
    /// The part of the buffer that the image shows.
    part: Area,
}

impl ShmLayout {
    /// The memory that the image takes.
    pub fn bytes(&self) -> Option<usize> {
        self.part.width().checked_mul(self.part.height())?.checked_mul(4)
    }
}

/// The layout of the buffer a surface shows, or `None` if that is not a wl_shm buffer.
pub fn shm_layout(surface: &RendererSurfaceState) -> Option<ShmLayout> {
    let source = source_in_buffer(surface);
    with_buffer_contents(surface.buffer()?, |_, _, data: BufferData| ShmLayout {
        width: data.width,
        height: data.height,
        format: data.format,
        part: shown_part(data.width, data.height, source),
    })
    .ok()
}

/// Whether the viewport of a surface leaves the buffer whole.
fn has_whole_source(surface: &RendererSurfaceState) -> bool {
    let size = surface.buffer_size();
    size.zip(surface.view()).is_some_and(|(size, view)| view.src == Rectangle::from_size(size.to_f64()))
}

/// Whether the image of a surface is what the source of its viewport names, and nothing else of
/// the buffer. If not, the image is that of the whole buffer.
///
/// That is not so for buffers on the GPU, which Slint gets whole, and for those with a transform:
/// they are shown the way they are in the buffer, so there is no telling which part that would be.
pub fn shows_source(surface: &RendererSurfaceState) -> bool {
    has_whole_source(surface)
        || (surface.buffer_transform() == Transform::Normal
            && surface.buffer().is_some_and(|buffer| with_buffer_contents(buffer, |_, _, _| ()).is_ok()))
}

/// The source of the viewport of a surface in pixels of its buffer, or `None` for all of it.
fn source_in_buffer(surface: &RendererSurfaceState) -> Option<Rectangle<f64, BufferCoord>> {
    if surface.buffer_transform() != Transform::Normal || has_whole_source(surface) {
        return None;
    }
    let size = surface.buffer_size()?.to_f64();
    Some(surface.view()?.src.to_buffer(f64::from(surface.buffer_scale()), surface.buffer_transform(), &size))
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

/// Copies the part of a wl_shm buffer that its layout names into an image. Returns `None` for
/// anything else, and for buffers that, with all their pixels, are larger than
/// [`MAX_DIMENSION`] or [`MAX_SHM_PIXELS`].
///
/// With a previous image, only the damage is read from the buffer and everything else is what
/// that image shows. The result is a new image in any case: Slint compares images by the
/// pointer to their pixels, so it would not notice one that was changed in place.
pub fn image_from_buffer(buffer: &WlBuffer, layout: &ShmLayout, previous: Option<Previous>) -> Option<Image> {
    let part = layout.part;
    with_buffer_contents(buffer, |ptr, len, data: BufferData| {
        let extent = extent(len, &data)?;
        let Extent { offset, stride, row, opaque, .. } = extent;
        if part.right > extent.width || part.bottom > extent.height {
            return None;
        }
        let (width, height) = (part.width(), part.height());
        // SAFETY: smithay keeps the pool mapped for the duration of the callback and the
        // range was checked against `len` by `extent()`.
        let src = unsafe { std::slice::from_raw_parts(ptr, len) };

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
                SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32),
                vec![Area { left: 0, top: 0, right: width, bottom: height }],
            ),
        };
        let out = pixels.make_mut_slice();
        for Area { left, top, right, bottom } in areas {
            for y in top..bottom {
                let line = &src[offset + (part.top + y) * stride..][..row];
                let line = &line[(part.left + left) * 4..(part.left + right) * 4];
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
    use super::*;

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
}
