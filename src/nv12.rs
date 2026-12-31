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
pub struct Layout<'a> {
    pub luma: Plane<'a>,
    pub chroma: Plane<'a>,
}

/// Why a dmabuf is not taken.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refusal {
    /// It is not NV12.
    Format,
    /// There are more or less than two planes.
    Planes,
    /// It is not linear, or does not say so.
    Modifier,
    /// The rows of a plane overlap.
    Stride,
    /// A texel of the chroma plane, of two bytes, would begin in the middle of another one.
    Alignment,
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

/// Checks that a plane is made of whole texels and is within its memory.
///
/// Its offset and its stride have to be multiples of the size of a texel: two bytes for chroma, so
/// that those of luma can be anything. No more is asked for, although a driver can want more: that of
/// the STM32MP257F-DK wants offsets that are multiples of 64, and an import it fails is answered as a
/// refused buffer anyway.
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
    if u64::from(plane.offset) % bytes_per_texel != 0 || stride % bytes_per_texel != 0 {
        return Err(Refusal::Alignment);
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

    /// Any number of planes, all in one file of 1 MiB or each of the files in turn.
    fn spread(files: usize, modifier: Modifier, places: &[Place]) -> Dmabuf {
        let files: Vec<File> = (0..files).map(|_| memory(1 << 20)).collect();
        let planes = places.iter().zip(files.iter().cycle());
        let planes = planes.map(|(&place, file)| (file.try_clone().unwrap().into(), place));
        dmabuf_with((64, 32), modifier, planes.collect())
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

    /// In one file and in two, with far more memory than is needed.
    fn refusals(size: (i32, i32), luma: Place, chroma: Place) -> [Option<Refusal>; 2] {
        let bytes = 1 << 20;
        [refusal(&in_one_file(size, bytes, luma, chroma)), refusal(&in_two_files(size, (bytes, bytes), luma, chroma))]
    }

    #[test]
    fn nv12_rows_do_not_overlap() {
        // Chroma after luma, at an even offset, so that only the strides can be wrong.
        let check = |size, luma, chroma| refusals(size, (0, luma), (4096, chroma));
        assert_eq!(check((64, 32), 64, 64), [None; 2]);
        assert_eq!(check((64, 32), 63, 64), [Some(Refusal::Stride); 2]);
        assert_eq!(check((64, 32), 64, 63), [Some(Refusal::Stride); 2]);
        assert_eq!(check((64, 32), 0, 64), [Some(Refusal::Stride); 2]);
        assert_eq!(check((64, 32), 64, 0), [Some(Refusal::Stride); 2]);
        // A row of chroma is a byte longer than one of luma if the width is odd.
        assert_eq!(check((63, 32), 63, 64), [None; 2]);
        assert_eq!(check((63, 32), 63, 63), [Some(Refusal::Stride); 2]);
    }

    #[test]
    fn nv12_chroma_at_an_odd_offset_is_refused() {
        for offset in [1, 63, 2561, 4095] {
            assert_eq!(refusals((64, 32), (0, 80), (offset, 80)), [Some(Refusal::Alignment); 2], "{offset}");
        }
        // Two is all that is asked for.
        for offset in [2, 66, 2562, 4094] {
            assert_eq!(refusals((64, 32), (0, 80), (offset, 80)), [None; 2], "{offset}");
        }
    }

    #[test]
    fn nv12_chroma_with_an_odd_stride_is_refused() {
        for stride in [65, 81, 4095] {
            assert_eq!(refusals((64, 32), (0, 80), (2560, stride)), [Some(Refusal::Alignment); 2], "{stride}");
        }
        for stride in [64, 66, 4094] {
            assert_eq!(refusals((64, 32), (0, 80), (2560, stride)), [None; 2], "{stride}");
        }
    }

    #[test]
    fn nv12_luma_can_have_an_odd_offset_and_stride() {
        for luma in [(1, 80), (0, 65), (63, 81)] {
            assert_eq!(refusals((64, 32), luma, (4096, 80)), [None; 2], "{luma:?}");
        }
    }

    #[test]
    fn nv12_of_odd_size_with_an_even_chroma_stride_is_taken() {
        for size in [(1, 1), (3, 3), (63, 31), (65, 33)] {
            let chroma_stride = (size.0 as u32).next_multiple_of(2);
            assert_eq!(refusals(size, (0, size.0 as u32), (4096, chroma_stride)), [None; 2], "{size:?}");
        }
    }

    /// Pseudo-random numbers (SplitMix64), the same in every run.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        /// A number close to one of these.
        fn near(&mut self, values: &[u32]) -> u32 {
            let value = values[(self.next() % values.len() as u64) as usize];
            value.saturating_add_signed((self.next() % 5) as i32 - 2)
        }

        /// A width or a height.
        fn side(&mut self) -> i32 {
            let limits = [3, 64, 1280, MAX_DIMENSION as u32, i32::MAX as u32];
            self.near(&limits).clamp(1, i32::MAX as u32) as i32
        }

        /// The offset and the stride of a plane whose rows have this many bytes.
        fn place(&mut self, row: u32) -> Place {
            let offset = self.near(&[0, 64, 4096, 1 << 31, u32::MAX]);
            // Mostly long enough, or little else than the stride would be looked at.
            let stride = self.near(&[row, row + 2, row + 64, row.max(1 << 16), u32::MAX, 0]);
            // Half of them even, so that many get as far as their memory.
            let even = |value: u32, random: &mut Self| if random.next().is_multiple_of(2) { value & !1 } else { value };
            (even(offset, self), even(stride, self))
        }
    }

    /// What [`layout`] is to say about a linear NV12 buffer with two planes, worked out in integers
    /// that nothing here overflows.
    fn expected(size: (i32, i32), places: [Place; 2], bytes: [u64; 2]) -> Option<Refusal> {
        let (width, height) = (size.0 as u128, size.1 as u128);
        let planes = [(width, height, 1), (width.div_ceil(2), height.div_ceil(2), 2)];
        for (((width, rows, texel), (offset, stride)), bytes) in planes.into_iter().zip(places).zip(bytes) {
            let (offset, stride) = (u128::from(offset), u128::from(stride));
            if stride < width * texel {
                return Some(Refusal::Stride);
            }
            if !offset.is_multiple_of(texel) || !stride.is_multiple_of(texel) {
                return Some(Refusal::Alignment);
            }
            if offset + stride * rows > u128::from(bytes) {
                return Some(Refusal::Memory);
            }
        }
        None
    }

    #[test]
    fn nv12_memory_check_agrees_with_one_in_wider_integers() {
        let mut random = Random(0x4e56_3132);
        // The same files for all layouts, at another size each time.
        let files = [memory(0), memory(0)];
        // What came out, in one file and in two.
        let mut seen = [[0u32; 4]; 2];
        for _ in 0..4000 {
            let size = (random.side(), random.side());
            let places = [random.place(size.0 as u32), random.place((size.0 as u32).div_ceil(2) * 2)];
            // Where each plane ends. No file can be longer than an `i64` says.
            let ends = [(places[0], size.1 as u64), (places[1], (size.1 as u64).div_ceil(2))].map(
                |((offset, stride), rows)| {
                    let end = u128::from(offset) + u128::from(stride) * u128::from(rows);
                    end.min(i64::MAX as u128) as u64
                },
            );
            let end = ends[0].max(ends[1]);
            let one = [[end; 2], [end.saturating_sub(1); 2]];
            let two = [ends, [ends[0].saturating_sub(1), ends[1]], [ends[0], ends[1].saturating_sub(1)]];
            for (count, cases) in [(1, &one[..]), (2, &two[..])] {
                for &bytes in cases {
                    for (file, bytes) in files.iter().zip(bytes).take(count) {
                        file.set_len(bytes).unwrap();
                    }
                    let planes = (0..2).map(|plane| (files[plane % count].try_clone().unwrap().into(), places[plane]));
                    let buffer = dmabuf_with(size, Modifier::Linear, planes.collect());
                    let refusal = layout(&buffer).err();
                    let case = format!("{size:?}, {places:?}, {count} files of {bytes:?} bytes");
                    assert_eq!(refusal, expected(size, places, bytes), "{case}");
                    let outcome = match refusal {
                        None => 0,
                        Some(Refusal::Stride) => 1,
                        Some(Refusal::Alignment) => 2,
                        Some(Refusal::Memory) => 3,
                        Some(other) => panic!("{other:?}: {case}"),
                    };
                    seen[count - 1][outcome] += 1;
                }
            }
        }
        // Each of them came up often.
        assert!(seen.iter().flatten().all(|&times| times > 500), "{seen:?}");
    }

    #[test]
    fn nv12_of_odd_size_has_chroma_for_the_last_column_and_row() {
        for (size, chroma_size) in
            [((1, 1), (1, 1)), ((2, 1), (1, 1)), ((1, 2), (1, 1)), ((3, 3), (2, 2)), ((63, 31), (32, 16))]
        {
            let (luma_stride, chroma_stride) = (size.0 as u32, chroma_size.0 * 2);
            let (luma, chroma) = (luma_stride * size.1 as u32, chroma_stride * chroma_size.1);
            // In one file, chroma begins at the next even byte after luma.
            let start = luma.next_multiple_of(2);
            let one = |bytes: u32| in_one_file(size, bytes.into(), (0, luma_stride), (start, chroma_stride));
            let two = |luma: u32, chroma: u32| {
                in_two_files(size, (luma.into(), chroma.into()), (0, luma_stride), (0, chroma_stride))
            };
            for buffer in [one(start + chroma), two(luma, chroma)] {
                assert_eq!(refusal(&buffer), None, "{size:?}");
                let Layout { luma, chroma } = layout(&buffer).unwrap();
                assert_eq!((luma.width, luma.height), (size.0 as u32, size.1 as u32));
                assert_eq!((chroma.width, chroma.height), chroma_size);
            }
            for buffer in [one(start + chroma - 1), two(luma - 1, chroma), two(luma, chroma - 1)] {
                assert_eq!(refusal(&buffer), Some(Refusal::Memory), "{size:?}");
            }
        }
    }

    #[test]
    fn nv12_offsets_and_strides_do_not_overflow() {
        let max = u32::MAX;
        // The largest offset and stride that chroma can have.
        let even = max - 1;
        for size in [(1, 1), (64, 32), (MAX_DIMENSION as i32, MAX_DIMENSION as i32)] {
            let side = (size.0 as u32 + 1).next_multiple_of(2);
            for (luma, chroma) in [
                ((max, side), (0, side)),
                ((0, side), (even, side)),
                ((0, max), (0, side)),
                ((0, side), (0, even)),
                ((max, max), (even, even)),
            ] {
                let bytes = 1 << 30;
                let case = format!("{size:?}, {luma:?}, {chroma:?}");
                assert_eq!(refusal(&in_one_file(size, bytes, luma, chroma)), Some(Refusal::Memory), "{case}");
                let two = in_two_files(size, (bytes, bytes), luma, chroma);
                assert_eq!(refusal(&two), Some(Refusal::Memory), "{case}");
            }
        }
        // Nothing is cut off, either: a file can be that large.
        let (luma, chroma) = (u64::from(max) * 2, u64::from(even) * 2);
        let check = |bytes| refusal(&in_two_files((1, 1), bytes, (max, max), (even, even)));
        assert_eq!(check((luma, chroma)), None);
        assert_eq!(check((luma - 1, chroma)), Some(Refusal::Memory));
        assert_eq!(check((luma, chroma - 1)), Some(Refusal::Memory));

        // Far beyond the size that is admitted.
        let huge = in_one_file((i32::MAX, i32::MAX), 1 << 30, (max, max), (even, even));
        assert_eq!(layout(&huge).err(), Some(Refusal::Memory));
    }

    #[test]
    fn nv12_has_two_planes() {
        // Luma, chroma after it, and more after that.
        let places = [(0, 64), (2048, 64), (3072, 64), (4096, 64)];
        for count in 1..=4 {
            let expected = (count != 2).then_some(Refusal::Planes);
            // In one file, each plane in its own, and more than two spread over two.
            for files in [1, count, count.min(2)] {
                let buffer = spread(files, Modifier::Linear, &places[..count]);
                assert_eq!(refusal(&buffer), expected, "{count} planes in {files} files");
            }
        }
    }

    #[test]
    fn nv12_is_linear() {
        for files in [1, 2] {
            let check = |modifier| refusal(&spread(files, modifier, &[(0, 64), (2048, 64)]));
            // Nothing but the modifier is wrong with those below.
            assert_eq!(check(Modifier::Linear), None, "{files}");
            for modifier in [Modifier::Invalid, Modifier::Broadcom_vc4_t_tiled, Modifier::Broadcom_uif] {
                assert_eq!(check(modifier), Some(Refusal::Modifier), "{modifier:?} in {files} files");
            }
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

    /// Half of 2^32 twice, for which nothing is left in 32 bits.
    #[test]
    fn nv12_rows_count_beyond_32_bits() {
        let half = 1 << 31;
        let check = |size, bytes, luma, chroma| refusal(&in_two_files(size, bytes, (0, luma), (0, chroma)));
        assert_eq!(check((2, 2), (1 << 30, 1 << 30), half, 2), Some(Refusal::Memory));
        assert_eq!(check((2, 4), (1 << 30, 1 << 30), 2, half), Some(Refusal::Memory));
        assert_eq!(check((2, 4), (1 << 33, 1 << 32), half, half), None);
    }

    /// Which field comes first says nothing of a picture that is not interlaced.
    #[test]
    fn nv12_that_is_not_interlaced_can_say_which_field_is_first() {
        assert!(can_be_shown(DmabufFlags::BOTTOM_FIRST.bits(), [Modifier::Linear; 2].into_iter()));
    }
}
