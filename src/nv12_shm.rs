//! Buffers in NV12 in shared memory, which are converted to RGB here, on the CPU.
//!
//! Such a buffer has a plane Y of `height` rows of `stride` bytes at its offset, and right after
//! it a plane of `height / 2` rows, rounded up, of the same stride, with Cb and Cr in turn for every
//! two by two pixels. `wl_shm_pool.create_buffer` has no words for anything else.
//!
//! smithay 0.7.0 knows no bytes per pixel of NV12 and refuses every such buffer for its stride.
//! `crate::requests` therefore checks the request with [`check`] and then has smithay make a
//! buffer in [`STAND_IN`], which has the same width, height, offset and stride. The pool, its
//! memory and the release of the buffer are thus smithay's, as for any other buffer, and so is
//! what happens when the file behind the pool is shorter than the client said. Whatever looks at
//! the format of a wl_shm buffer has to know that the stand-in means NV12: clients cannot make
//! buffers in the stand-in itself.
//!
//! The colours are those of the pass on the GPU (`crate::gpu_pass`), by the matrix and range that the
//! client names (`crate::color_representation`), or else by [`Matrix::for_size`]. Unlike there, the two
//! values of colour of a pixel are those of its pair, with nothing in between.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::utils::{Buffer as BufferCoord, Rectangle, Transform};
use smithay::wayland::shm::BufferData;

use super::{damaged_areas, upright_pixels, Area, Extent, Previous, MAX_DIMENSION, MAX_SHM_PIXELS};
use crate::gpu_pass::Matrix;

/// The format smithay is told in the place of NV12: one byte per pixel, as the plane Y has, so
/// that smithay accepts every stride that holds a row. Nothing is ever shown as this format, and
/// it is not listed for clients.
pub const STAND_IN: wl_shm::Format = wl_shm::Format::R8;

/// Where the planes of a buffer are in its pool.
struct Planes {
    width: usize,
    height: usize,
    /// Where the plane Y begins.
    luma: usize,
    /// Where the plane of Cb and Cr begins.
    chroma: usize,
    stride: usize,
    /// The bytes of a row of Cb and Cr that are read. The rest of the stride is padding.
    chroma_row: usize,
    /// The end of the last row of Cb and Cr, with its padding.
    end: usize,
}

/// The planes of a buffer as its client describes it, or what is wrong with that. All numbers are
/// the client's: nothing here may overflow, also where usize has 32 bits.
fn planes(offset: i32, width: i32, height: i32, stride: i32) -> Result<Planes, &'static str> {
    let luma = usize::try_from(offset).map_err(|_| "offset must not be negative")?;
    let positive = |length: i32| usize::try_from(length).ok().filter(|length| *length > 0);
    let (Some(width), Some(height)) = (positive(width), positive(height)) else {
        return Err("invalid width or height");
    };
    // The last column of an odd width has a Cb and a Cr of its own. A width is an i32, so this sum
    // fits.
    let chroma_row = width + width % 2;
    let stride = usize::try_from(stride).ok().filter(|stride| *stride >= chroma_row);
    let stride = stride.ok_or("stride must not be smaller than the width of NV12, rounded up to an even number")?;
    let ends = || {
        let chroma = luma.checked_add(stride.checked_mul(height)?)?;
        Some((chroma, chroma.checked_add(stride.checked_mul(height.div_ceil(2))?)?))
    };
    let (chroma, end) = ends().ok_or("the planes of NV12 are too large")?;
    Ok(Planes { width, height, luma, chroma, stride, chroma_row, end })
}

/// Whether a client may make this buffer in NV12 in a pool of this many bytes, and if not, why.
/// Both planes have to be within the pool, with every row as long as the stride.
pub fn check(offset: i32, width: i32, height: i32, stride: i32, pool: usize) -> Result<(), &'static str> {
    if planes(offset, width, height, stride)?.end > pool {
        return Err("the planes of NV12 do not fit into the pool");
    }
    Ok(())
}

/// The planes of a buffer in a pool of `len` bytes, or `None` if it is not shown: the limits are
/// those of every wl_shm buffer.
fn shown(len: usize, data: &BufferData) -> Option<Planes> {
    let planes = planes(data.offset, data.width, data.height, data.stride).ok()?;
    let Planes { width, height, .. } = planes;
    if width > MAX_DIMENSION || height > MAX_DIMENSION || width.checked_mul(height)? > MAX_SHM_PIXELS {
        return None;
    }
    (planes.end <= len).then_some(planes)
}

/// The end of the bytes that are read of a buffer in a pool of `len` bytes, or `None` if it is not
/// shown. The padding after the last Cb and Cr has to be within the pool, but is not read: the
/// client's file may end before it.
pub(super) fn end(len: usize, data: &BufferData) -> Option<usize> {
    shown(len, data).map(|planes| planes.end - (planes.stride - planes.chroma_row))
}

/// The bits after the point in the numbers of [`Factors`].
const SHIFT: u32 = 16;

/// What [`CLAMP`] is offset by, so that no sum has a negative index into it. The sums are from
/// -289 to 547 before they are clamped, those of full range from -238 to 491.
const CLAMP_OFFSET: i32 = 384;

/// The value of a colour from 0 to 255 for a sum of [`Factors`], without its bits after the point
/// and offset by [`CLAMP_OFFSET`]. Looking this up is faster than clamping.
static CLAMP: [u8; 1024] = {
    let mut clamp = [0; 1024];
    let mut i = 0;
    while i < clamp.len() {
        let value = i as i32 - CLAMP_OFFSET;
        clamp[i] = if value < 0 {
            0
        } else if value > 255 {
            255
        } else {
            value as u8
        };
        i += 1;
    }
    clamp
};

/// What makes red, green and blue of Y, Cb and Cr, as whole numbers: for each
/// value of a byte, what it adds to a colour. Looking these up is faster than multiplying.
pub struct Factors {
    /// With the half that rounds the result, and [`CLAMP_OFFSET`].
    luma: [i32; 256],
    red_cr: [i32; 256],
    green_cb: [i32; 256],
    green_cr: [i32; 256],
    blue_cb: [i32; 256],
}

impl Factors {
    pub fn of(matrix: Matrix) -> Self {
        let fixed = |factor: f64| (factor * f64::from(1 << SHIFT)).round() as i32;
        // The coefficients are for Cb and Cr of a width of one, and the results are to be 255 steps
        // wide, which the levels see to for the range.
        let levels = matrix.levels();
        let [red_cr, green_cb, green_cr, blue_cb] =
            matrix.coefficients().map(|coefficient| fixed(f64::from(coefficient) * levels.chroma));
        // The largest of these products is below 2^25, so they and their sums fit.
        let table =
            |factor: i32, zero: i32, add: i32| std::array::from_fn(|value| factor * (value as i32 - zero) + add);
        Self {
            luma: table(fixed(levels.luma), i32::from(levels.black), (CLAMP_OFFSET << SHIFT) + (1 << (SHIFT - 1))),
            red_cr: table(red_cr, 128, 0),
            green_cb: table(-green_cb, 128, 0),
            green_cr: table(-green_cr, 128, 0),
            blue_cb: table(blue_cb, 128, 0),
        }
    }

    /// What Cb and Cr add to red, green and blue.
    #[inline(always)]
    fn colour(&self, [cb, cr]: [u8; 2]) -> [i32; 3] {
        let (cb, cr) = (usize::from(cb), usize::from(cr));
        [self.red_cr[cr], self.green_cb[cb] + self.green_cr[cr], self.blue_cb[cb]]
    }

    /// Where in [`CLAMP`] red, green and blue of a pixel are.
    #[inline(always)]
    fn sums(&self, y: u8, colour: [i32; 3]) -> [i32; 3] {
        let y = self.luma[usize::from(y)];
        colour.map(|colour| (y + colour) >> SHIFT)
    }

    #[inline(always)]
    fn pixel(&self, y: u8, colour: [i32; 3]) -> Rgba8Pixel {
        // The sums are within the table, the mask only tells the compiler so.
        let [r, g, b] = self.sums(y, colour).map(|sum| CLAMP[sum as usize % CLAMP.len()]);
        Rgba8Pixel { r, g, b, a: 255 }
    }

    /// Red, green and blue of one pixel.
    #[cfg(test)]
    pub fn rgb(&self, y: u8, cb: u8, cr: u8) -> [u8; 3] {
        let Rgba8Pixel { r, g, b, .. } = self.pixel(y, self.colour([cb, cr]));
        [r, g, b]
    }

    /// Whether the sums for a pixel are within the table of values, as [`Self::pixel`] takes for
    /// granted.
    #[cfg(test)]
    pub fn is_within_table(&self, y: u8, cb: u8, cr: u8) -> bool {
        self.sums(y, self.colour([cb, cr])).iter().all(|sum| usize::try_from(*sum).is_ok_and(|sum| sum < CLAMP.len()))
    }
}

/// Converts a row, or a part of one. `chroma` begins with the Cb and Cr of the first pixel, which
/// that shares with the pixel before it if it is `odd`.
fn convert_row(out: &mut [Rgba8Pixel], luma: &[u8], chroma: &[u8], odd: bool, factors: &Factors) {
    let (mut out, mut luma, mut chroma) = (out, luma, chroma.as_chunks::<2>().0);
    if odd {
        let ((first, rest), (y, others)) = (out.split_first_mut().unwrap(), luma.split_first().unwrap());
        *first = factors.pixel(*y, factors.colour(chroma[0]));
        (out, luma, chroma) = (rest, others, &chroma[1..]);
    }
    // Two pixels at a time, which have their Cb and Cr in common. Chunks of a fixed size are not
    // checked against the bounds of the slices for each pixel.
    let ((out, last_out), (luma, last_luma)) = (out.as_chunks_mut::<2>(), luma.as_chunks::<2>());
    for ((out, luma), chroma) in out.iter_mut().zip(luma).zip(chroma) {
        let colour = factors.colour(*chroma);
        *out = [factors.pixel(luma[0], colour), factors.pixel(luma[1], colour)];
    }
    // A last pixel that has no other one with it.
    if let ([out], [y]) = (last_out, last_luma) {
        *out = factors.pixel(*y, factors.colour(chroma[luma.len()]));
    }
}

/// Damage with every pixel that has its Cb and Cr in common with a damaged one: rounded outwards to
/// even columns and rows of the buffer.
fn with_whole_pairs(damage: &[Rectangle<i32, BufferCoord>]) -> Vec<Rectangle<i32, BufferCoord>> {
    // The first column or row and how many there are. What is before the buffer is left out, so the
    // difference fits, and at the largest i32 there is no buffer anymore.
    let round = |start: i32, length: i32| {
        let end = start.saturating_add(length);
        let start = start.max(0);
        (end > start).then(|| (start / 2 * 2, end.saturating_add(end % 2) - start / 2 * 2))
    };
    let rounded = damage.iter().filter_map(|rect| {
        let (left, width) = round(rect.loc.x, rect.size.w)?;
        let (top, height) = round(rect.loc.y, rect.size.h)?;
        Some(Rectangle::new((left, top).into(), (width, height).into()))
    });
    rounded.collect()
}

/// The pixels of a part of a buffer, upright. `src` is the pool, and the part has to be within the
/// buffer and not empty.
///
/// Without a transform and with a previous image, only what is damaged is converted, into a copy
/// of that image.
fn pixels(
    src: &[u8],
    planes: &Planes,
    part: Area,
    transform: Transform,
    matrix: Matrix,
    previous: Option<Previous>,
) -> SharedPixelBuffer<Rgba8Pixel> {
    let factors = Factors::of(matrix);
    let (width, height) = (part.width(), part.height());
    let all = Area { left: 0, top: 0, right: width, bottom: height };
    let base = previous.filter(|_| transform == Transform::Normal).and_then(|previous| {
        // Rounded before their cost is counted, or many single pixels would cost more than all.
        let areas = damaged_areas(&with_whole_pairs(previous.damage), part)?;
        let pixels = previous.image.to_rgba8_premultiplied()?;
        ((pixels.width() as usize, pixels.height() as usize) == (width, height)).then_some((pixels, areas))
    });
    let (mut pixels, areas) = match base {
        Some((before, areas)) => {
            (SharedPixelBuffer::clone_from_slice(before.as_bytes(), width as u32, height as u32), areas)
        }
        None => (SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32), vec![all]),
    };
    let out = pixels.make_mut_slice();
    for Area { left, top, right, bottom } in areas {
        // In the buffer, and the pairs of Cb and Cr that these columns have.
        let columns = part.left + left..part.left + right;
        let pairs = columns.start / 2 * 2..columns.end.div_ceil(2) * 2;
        for y in top..bottom {
            let row = part.top + y;
            let luma = &src[planes.luma + row * planes.stride..][columns.clone()];
            let chroma = &src[planes.chroma + row / 2 * planes.stride..][pairs.clone()];
            convert_row(&mut out[y * width..][left..right], luma, chroma, columns.start % 2 == 1, &factors);
        }
    }
    if transform == Transform::Normal {
        return pixels;
    }
    // What the client did to its content is undone the way it is for RGB, of which this is a
    // buffer now. The two are there at the same time only until this returns.
    let row = width * 4;
    let extent =
        Extent { width, height, offset: 0, stride: row, row, end: row * height, opaque: true, red_first: true };
    upright_pixels::<true>(pixels.as_bytes(), &extent, all, transform)
}

/// The image of a part of a buffer that smithay has as one in [`STAND_IN`], upright and opaque.
/// `src` is the pool. `None` if the buffer is larger than what is shown of wl_shm buffers, or not
/// within the pool.
///
/// With a previous image, which has to be by the same matrix, only the damage is converted, as in [`super::image_from_buffer`].
pub(super) fn image(
    src: &[u8],
    data: &BufferData,
    part: Area,
    transform: Transform,
    matrix: Matrix,
    previous: Option<Previous>,
) -> Option<Image> {
    let planes = shown(src.len(), data)?;
    if part.right > planes.width || part.bottom > planes.height || part.width() == 0 || part.height() == 0 {
        return None;
    }
    Some(Image::from_rgba8_premultiplied(pixels(src, &planes, part, transform, matrix, previous)))
}
