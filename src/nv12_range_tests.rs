//! The conversions of NV12 in full range, and all four pairs of matrix and range beside each
//! other, on the GPU and on the CPU. The reference is that of the tests of the pass, in floating
//! point and with the numbers of the standards.

use super::tests::{assert_close, rgb, Context, Nv12Picture, Part, NV12_PLAIN};
use super::*;
use crate::buffer::nv12_shm::Factors;

const ALL: [Matrix; 4] = [Matrix::Bt601, Matrix::Bt709, Matrix::Bt601Full, Matrix::Bt709Full];

/// Values of Y, Cb and Cr: the ends of both ranges, what is next to them and some between.
const VALUES: [u8; 12] = [0, 1, 15, 16, 77, 127, 128, 129, 200, 235, 240, 255];

fn all_colours(values: &[u8]) -> impl Iterator<Item = [u8; 3]> + '_ {
    values.iter().flat_map(move |&y| values.iter().flat_map(move |&cb| values.iter().map(move |&cr| [y, cb, cr])))
}

/// What tells the ranges apart, with numbers that need no reference.
#[test]
fn nv12_reference_knows_both_ranges() {
    let grey = |y, matrix| rgb([y, 128.0, 128.0], matrix);
    for matrix in [Matrix::Bt601Full, Matrix::Bt709Full] {
        for y in [0.0, 16.0, 235.0, 255.0] {
            assert_eq!(grey(y, matrix), [y; 3]);
        }
    }
    for matrix in [Matrix::Bt601, Matrix::Bt709] {
        assert_eq!(grey(16.0, matrix), [0.0; 3]);
        assert_eq!(grey(235.0, matrix), [255.0; 3]);
    }
}

#[test]
fn nv12_full_range_coefficients_are_those_of_the_standards() {
    for (matrix, columns) in [
        (Matrix::Bt601Full, [[1.0; 3], [0.0, -0.344_136, 1.772], [1.402, -0.714_136, 0.0]]),
        (Matrix::Bt709Full, [[1.0; 3], [0.0, -0.187_324, 1.8556], [1.5748, -0.468_124, 0.0]]),
    ] {
        for (coefficient, expected) in matrix.conversion().into_iter().flatten().zip(columns.into_iter().flatten()) {
            assert!((coefficient - expected as f32).abs() < 1e-5, "{matrix:?}: {coefficient} is not {expected}");
        }
        assert_eq!(matrix.offset(), [0.0, 128.0 / 255.0, 128.0 / 255.0]);
    }
}

#[test]
fn nv12_size_alone_never_says_full_range() {
    for size in [(1, 1), (720, 576), (1280, 720), (16384, 16384)] {
        assert_eq!(Matrix::for_size(size).levels().black, 16, "{size:?}");
    }
}

/// Every pair in turn with the same pass, so that nothing of the one before stays.
#[test]
fn nv12_colours_of_every_matrix_and_range() {
    let Some(context) = Context::new() else { return };
    let size = (4, 4);
    let whole = Part::whole(size).corners(|u, v| (u, v), size);
    // Half of the picture, which the other program draws.
    let part = Part::new(2.0, 0.0, 4.0, 4.0).corners(|u, v| (u, v), size);
    let passes = context.passes();
    for ycbcr in all_colours(&VALUES) {
        let picture = context.nv12_source(&Nv12Picture::plain(ycbcr, Matrix::Bt601));
        for matrix in ALL {
            let source = Nv12Source { matrix, ..picture };
            let expected = rgb(ycbcr.map(f64::from), matrix);
            for pass in &passes {
                for (corners, copy_size) in [(&whole, size), (&part, (2, 4))] {
                    let copy = context.copy_nv12(pass, &source, corners, copy_size);
                    for color in copy.pixels {
                        let what = format!("{ycbcr:?}, {matrix:?}, {copy_size:?}, OpenGL ES 3: {}", pass.es3);
                        assert_close(color, expected, NV12_PLAIN, &what);
                    }
                }
            }
        }
        for texture in [picture.luma, picture.chroma] {
            // SAFETY: the context is current, and the texture is of this test.
            unsafe { context.gl.DeleteTextures(1, &texture.get()) };
        }
    }
}

/// The CPU rounds once, and its numbers with 16 bits after the point are off by little.
#[test]
fn nv12_colours_of_every_matrix_and_range_on_the_cpu() {
    let values: Vec<u8> = (0..=255).step_by(5).chain(VALUES).collect();
    for matrix in ALL {
        let factors = Factors::of(matrix);
        for [y, cb, cr] in all_colours(&values) {
            let got = factors.rgb(y, cb, cr);
            let expected = rgb([y, cb, cr].map(f64::from), matrix);
            let close = got.iter().zip(expected).all(|(got, expected)| (f64::from(*got) - expected).abs() <= 0.51);
            assert!(close, "{matrix:?}, {:?}: {got:?} instead of {expected:?}", [y, cb, cr]);
        }
    }
}

/// All there is, as the table of values is not checked against its bounds.
#[test]
fn nv12_sums_of_the_cpu_are_within_the_table() {
    for matrix in ALL {
        let factors = Factors::of(matrix);
        for cb in 0..=255 {
            for cr in 0..=255 {
                for y in 0..=255 {
                    assert!(factors.is_within_table(y, cb, cr), "{matrix:?}, {:?}", [y, cb, cr]);
                }
            }
        }
    }
}
