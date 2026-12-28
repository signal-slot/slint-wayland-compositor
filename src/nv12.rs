//! Where the planes of an NV12 dmabuf are, checked before the driver sees them.
//!
//! NV12 is what hardware decoders of video put out: a plane with the brightness of every pixel
//! (luma, one byte each), and one with the color of every two by two pixels (chroma, U and V, one
//! byte each). The planes can be in one file or in two.
//!
//! All numbers are the client's, and so are the files: with less memory than they claim, the GPU
//! would read past the end of it.

use std::os::fd::BorrowedFd;

use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
use smithay::backend::allocator::{Buffer, Fourcc, Modifier};

use crate::gpu::memory_size;

/// One plane, as a texture of its own.
#[derive(Debug)]
#[allow(dead_code)] // only checked so far, the import is still missing
pub struct Plane<'a> {
    pub handle: BorrowedFd<'a>,
    /// Where it begins in the file, and from one row to the next, in bytes.
    pub offset: u32,
    pub stride: u32,
    /// The size in texels, of one byte for luma and of two for chroma.
    pub width: u32,
    pub height: u32,
}

#[derive(Debug)]
#[allow(dead_code)] // see `Plane`
pub struct Layout<'a> {
    pub luma: Plane<'a>,
    pub chroma: Plane<'a>,
}

/// Why a dmabuf is not taken.
#[derive(Debug, PartialEq)]
pub enum Refusal {
    /// It is not NV12.
    Format,
    /// There are more or less than two planes.
    Planes,
    /// It is not linear, or does not say so.
    Modifier,
    /// The rows of a plane overlap.
    Stride,
    /// There is less memory behind a plane than it needs, or nobody knows how much.
    Memory,
}

/// Finds the planes of an NV12 dmabuf, if all of them can be read.
///
/// Its first row can be at the bottom ([`Dmabuf::y_inverted`]): the copy that is drawn of a buffer
/// can turn that around, so whoever draws has to ask. What the dmabuf does not tell about itself is
/// for [`can_be_shown`].
pub fn layout(dmabuf: &Dmabuf) -> Result<Layout<'_>, Refusal> {
    if dmabuf.format().code != Fourcc::Nv12 {
        return Err(Refusal::Format);
    }
    if dmabuf.num_planes() != 2 {
        return Err(Refusal::Planes);
    }
    if dmabuf.format().modifier != Modifier::Linear {
        return Err(Refusal::Modifier);
    }
    let (width, height) = (dmabuf.width(), dmabuf.height());
    let mut planes = dmabuf.handles().zip(dmabuf.offsets()).zip(dmabuf.strides());
    let mut next = |width, height, bytes_per_texel| {
        let ((handle, offset), stride) = planes.next().ok_or(Refusal::Planes)?;
        check_plane(Plane { handle, offset, stride, width, height }, bytes_per_texel)
    };
    // With an odd size, the last column and row of chroma are for one pixel of luma.
    Ok(Layout { luma: next(width, height, 1)?, chroma: next(width.div_ceil(2), height.div_ceil(2), 2)? })
}

/// Checks that a plane is within its memory.
///
/// Every row counts with the whole stride, also the last one, of which only the pixels are needed:
/// what a driver reads beyond them is not known, smithay 0.7.0 asks the same of the first plane, and
/// the check for the other formats of both. Decoders have whole rows, that of the STM32MP257F-DK
/// among them.
fn check_plane(plane: Plane<'_>, bytes_per_texel: u64) -> Result<Plane<'_>, Refusal> {
    let stride = u64::from(plane.stride);
    if stride < u64::from(plane.width) * bytes_per_texel {
        return Err(Refusal::Stride);
    }
    let needed = stride.checked_mul(plane.height.into()).and_then(|bytes| bytes.checked_add(plane.offset.into()));
    // The kernel tells the size of every dmabuf. If it does not, nothing says that the memory is
    // there, and the driver may not look, either.
    let size = memory_size(plane.handle).ok_or(Refusal::Memory)?;
    if needed.is_some_and(|needed| needed <= size) {
        Ok(plane)
    } else {
        Err(Refusal::Memory)
    }
}

/// Whether NV12 can be shown that a client asks for with these flags and modifiers of its planes.
/// smithay keeps both to itself: a [`Dmabuf`] does not tell whether it is interlaced, and has only
/// the modifier of one plane, although clients could give each its own before version 5 of the
/// protocol.
///
/// Interlaced pictures are refused, as half of their rows are of another moment. Nothing here puts
/// that right.
pub fn can_be_shown(flags: u32, mut modifiers: impl Iterator<Item = Modifier>) -> bool {
    !DmabufFlags::from_bits_truncate(flags).contains(DmabufFlags::INTERLACED)
        && modifiers.all(|modifier| modifier == Modifier::Linear)
}

/// Memfds stand in for the memory, so no GPU is involved.
#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Seek, SeekFrom};
    use std::os::fd::{AsRawFd, OwnedFd};

    use super::*;
    use crate::buffer::MAX_DIMENSION;
    use crate::gpu::memory_tests::{admit, memory};
    use crate::RefusalReason;

    /// Offset and stride.
    type Place = (u32, u32);

    fn dmabuf_with(size: (i32, i32), modifier: Modifier, planes: Vec<(OwnedFd, Place)>) -> Dmabuf {
        let mut builder = Dmabuf::builder(size, Fourcc::Nv12, modifier, DmabufFlags::empty());
        for (number, (file, (offset, stride))) in planes.into_iter().enumerate() {
            assert!(builder.add_plane(file, number as u32, offset, stride));
        }
        builder.build().unwrap()
    }

    /// Both planes in one file with this many bytes.
    fn in_one_file(size: (i32, i32), bytes: u64, luma: Place, chroma: Place) -> Dmabuf {
        let file = memory(bytes);
        let planes = vec![(file.try_clone().unwrap().into(), luma), (file.into(), chroma)];
        dmabuf_with(size, Modifier::Linear, planes)
    }

    /// Each plane in a file of its own.
    fn in_two_files(size: (i32, i32), bytes: (u64, u64), luma: Place, chroma: Place) -> Dmabuf {
        let planes = vec![(memory(bytes.0).into(), luma), (memory(bytes.1).into(), chroma)];
        dmabuf_with(size, Modifier::Linear, planes)
    }

    /// What is wrong with it, for which it also has to be refused where dmabufs are admitted.
    fn refusal(dmabuf: &Dmabuf) -> Option<Refusal> {
        let refusal = layout(dmabuf).err();
        assert_eq!(admit(dmabuf), if refusal.is_none() { Ok(()) } else { Err(None) });
        refusal
    }

    #[test]
    fn nv12_of_the_decoder_of_the_stm32mp257f_dk_is_taken() {
        let planes = |bytes| in_one_file((1280, 720), bytes, (0, 1280), (921600, 1280));
        let buffer = planes(1280 * 720 * 3 / 2);
        assert_eq!(refusal(&buffer), None);
        let Layout { luma, chroma } = layout(&buffer).unwrap();
        assert_eq!((luma.offset, luma.stride, luma.width, luma.height), (0, 1280, 1280, 720));
        assert_eq!((chroma.offset, chroma.stride, chroma.width, chroma.height), (921600, 1280, 640, 360));
        let handles: Vec<_> = buffer.handles().map(|handle| handle.as_raw_fd()).collect();
        assert_eq!([luma.handle.as_raw_fd(), chroma.handle.as_raw_fd()], handles[..]);
        assert_eq!(refusal(&planes(1280 * 720 * 3 / 2 - 1)), Some(Refusal::Memory));
    }

    #[test]
    fn nv12_planes_in_one_file_need_their_memory() {
        // 64x32 with 80 bytes per row: 2560 bytes of luma and 1280 of chroma.
        let check = |bytes, luma, chroma| refusal(&in_one_file((64, 32), bytes, (luma, 80), (chroma, 80)));
        assert_eq!(check(3840, 0, 2560), None);
        assert_eq!(check(3839, 0, 2560), Some(Refusal::Memory));
        // With luma last, that is what ends with the file.
        assert_eq!(check(3840, 1280, 0), None);
        assert_eq!(check(3839, 1280, 0), Some(Refusal::Memory));
    }

    #[test]
    fn nv12_planes_in_two_files_need_their_memory() {
        let check = |luma, chroma| refusal(&in_two_files((64, 32), (luma, chroma), (0, 80), (0, 80)));
        assert_eq!(check(2560, 1280), None);
        assert_eq!(check(2559, 1280), Some(Refusal::Memory));
        assert_eq!(check(2560, 1279), Some(Refusal::Memory));
        // What one has too much is of no use to the other.
        assert_eq!(check(1 << 20, 1279), Some(Refusal::Memory));
        assert_eq!(check(2559, 1 << 20), Some(Refusal::Memory));

        let check = |luma, chroma| refusal(&in_two_files((64, 32), (luma, chroma), (4096, 80), (512, 80)));
        assert_eq!(check(4096 + 2560, 512 + 1280), None);
        assert_eq!(check(4096 + 2559, 512 + 1280), Some(Refusal::Memory));
        assert_eq!(check(4096 + 2560, 512 + 1279), Some(Refusal::Memory));
    }

    #[test]
    fn nv12_rows_do_not_overlap() {
        let check = |size, luma, chroma| refusal(&in_two_files(size, (1 << 20, 1 << 20), (0, luma), (0, chroma)));
        assert_eq!(check((64, 32), 64, 64), None);
        assert_eq!(check((64, 32), 63, 64), Some(Refusal::Stride));
        assert_eq!(check((64, 32), 64, 63), Some(Refusal::Stride));
        assert_eq!(check((64, 32), 0, 64), Some(Refusal::Stride));
        assert_eq!(check((64, 32), 64, 0), Some(Refusal::Stride));
        // A row of chroma is a byte longer than one of luma if the width is odd.
        assert_eq!(check((63, 32), 63, 64), None);
        assert_eq!(check((63, 32), 63, 63), Some(Refusal::Stride));
    }

    #[test]
    fn nv12_of_odd_size_has_chroma_for_the_last_column_and_row() {
        for (size, chroma_size) in
            [((1, 1), (1, 1)), ((2, 1), (1, 1)), ((1, 2), (1, 1)), ((3, 3), (2, 2)), ((63, 31), (32, 16))]
        {
            let (luma_stride, chroma_stride) = (size.0 as u32, chroma_size.0 * 2);
            let (luma, chroma) = (luma_stride * size.1 as u32, chroma_stride * chroma_size.1);
            let one = |bytes: u32| in_one_file(size, bytes.into(), (0, luma_stride), (luma, chroma_stride));
            let two = |luma: u32, chroma: u32| {
                in_two_files(size, (luma.into(), chroma.into()), (0, luma_stride), (0, chroma_stride))
            };
            for buffer in [one(luma + chroma), two(luma, chroma)] {
                assert_eq!(refusal(&buffer), None, "{size:?}");
                let Layout { luma, chroma } = layout(&buffer).unwrap();
                assert_eq!((luma.width, luma.height), (size.0 as u32, size.1 as u32));
                assert_eq!((chroma.width, chroma.height), chroma_size);
            }
            for buffer in [one(luma + chroma - 1), two(luma - 1, chroma), two(luma, chroma - 1)] {
                assert_eq!(refusal(&buffer), Some(Refusal::Memory), "{size:?}");
            }
        }
    }

    #[test]
    fn nv12_offsets_and_strides_do_not_overflow() {
        let max = u32::MAX;
        for size in [(1, 1), (64, 32), (MAX_DIMENSION as i32, MAX_DIMENSION as i32)] {
            let side = size.0 as u32 + 1;
            for (luma, chroma) in [
                ((max, side), (0, side)),
                ((0, side), (max, side)),
                ((0, max), (0, side)),
                ((0, side), (0, max)),
                ((max, max), (max, max)),
            ] {
                let bytes = 1 << 30;
                let case = format!("{size:?}, {luma:?}, {chroma:?}");
                assert_eq!(refusal(&in_one_file(size, bytes, luma, chroma)), Some(Refusal::Memory), "{case}");
                let two = in_two_files(size, (bytes, bytes), luma, chroma);
                assert_eq!(refusal(&two), Some(Refusal::Memory), "{case}");
            }
        }
        // Nothing is cut off, either: a file can be that large.
        let end = u64::from(max) * 2;
        assert_eq!(refusal(&in_two_files((1, 1), (end, end), (max, max), (max, max))), None);
        assert_eq!(refusal(&in_two_files((1, 1), (end - 1, end), (max, max), (max, max))), Some(Refusal::Memory));
        assert_eq!(refusal(&in_two_files((1, 1), (end, end - 1), (max, max), (max, max))), Some(Refusal::Memory));

        // Far beyond the size that is admitted.
        let huge = in_one_file((i32::MAX, i32::MAX), 1 << 30, (max, max), (max, max));
        assert_eq!(layout(&huge).err(), Some(Refusal::Memory));
    }

    #[test]
    fn nv12_has_two_planes() {
        for count in 1..=4 {
            let planes = (0..count).map(|_| (memory(1 << 20).into(), (0, 64))).collect();
            let expected = (count != 2).then_some(Refusal::Planes);
            assert_eq!(refusal(&dmabuf_with((64, 32), Modifier::Linear, planes)), expected, "{count}");
        }
    }

    #[test]
    fn nv12_is_linear() {
        for modifier in [Modifier::Invalid, Modifier::Broadcom_vc4_t_tiled, Modifier::Broadcom_uif] {
            let planes = (0..2).map(|_| (memory(1 << 20).into(), (0, 64))).collect();
            assert_eq!(refusal(&dmabuf_with((64, 32), modifier, planes)), Some(Refusal::Modifier), "{modifier:?}");
        }
    }

    #[test]
    fn nv12_with_flags_or_modifiers_the_dmabuf_does_not_tell() {
        let linear = || [Modifier::Linear; 2].into_iter();
        assert!(can_be_shown(0, linear()));
        assert!(can_be_shown(DmabufFlags::Y_INVERT.bits(), linear()));
        assert!(!can_be_shown(DmabufFlags::INTERLACED.bits(), linear()));
        assert!(!can_be_shown(u32::MAX, linear()));
        for other in [Modifier::Invalid, Modifier::Broadcom_vc4_t_tiled] {
            assert!(!can_be_shown(0, [Modifier::Linear, other].into_iter()));
            assert!(!can_be_shown(0, [other, Modifier::Linear].into_iter()));
        }
    }

    #[test]
    fn nv12_whose_size_is_not_told_is_refused() {
        // A pipe has no size.
        for pipe_first in [false, true] {
            let mut files: Vec<OwnedFd> = vec![memory(1 << 20).into(), std::io::pipe().unwrap().0.into()];
            if pipe_first {
                files.reverse();
            }
            let planes = files.into_iter().map(|file| (file, (0, 64))).collect();
            assert_eq!(refusal(&dmabuf_with((64, 32), Modifier::Linear, planes)), Some(Refusal::Memory));
        }
    }

    #[test]
    fn largest_nv12() {
        let side = MAX_DIMENSION as u32;
        let (luma, all) = (side * side, u64::from(side * side) * 3 / 2);
        let largest = |bytes| in_one_file((side as i32, side as i32), bytes, (0, side), (luma, side));
        assert_eq!(refusal(&largest(all)), None);
        assert_eq!(refusal(&largest(all - 1)), Some(Refusal::Memory));
        for size in [(side as i32 + 1, 2), (2, side as i32 + 1)] {
            let buffer = in_one_file(size, 1 << 30, (0, side + 2), (0, side + 2));
            assert_eq!(admit(&buffer), Err(Some(RefusalReason::TooLarge)));
        }
    }

    #[test]
    fn position_in_the_memory_of_nv12_is_at_the_start_afterwards() {
        let mut files: [File; 2] = [memory(64 * 32), memory(64 * 16)];
        let planes = files.iter().map(|file| (file.try_clone().unwrap().into(), (0, 64))).collect();
        let buffer = dmabuf_with((64, 32), Modifier::Linear, planes);
        for file in &mut files {
            file.seek(SeekFrom::Start(5)).unwrap();
        }
        assert_eq!(refusal(&buffer), None);
        for file in &mut files {
            assert_eq!(file.stream_position().unwrap(), 0);
        }
    }
}
