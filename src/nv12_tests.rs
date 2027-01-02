//! Surfaces that show a buffer in NV12, from the commit to the texture Slint gets. Like in
//! `gpu_part_tests`, whose fixture this uses, ordinary textures stand in for those of a dmabuf: one
//! with the luma of a picture and one with its chroma. Colours are compared with what the tests of
//! `crate::gpu_pass` work out for the picture without OpenGL.

use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::os::unix::fs::FileExt as _;

use super::*;
use crate::gpu_pass::tests::{assert_close, Nv12Picture, Orientation, Part, ORIENTATIONS};
use crate::gpu_pass::Matrix;

/// Pictures whose client says how they are to be converted.
#[path = "nv12_representation_tests.rs"]
mod nv12_representation_tests;

const SIZE: (u32, u32) = (WIDTH, HEIGHT);

/// The transforms, in the order of [`ORIENTATIONS`].
const TRANSFORMS: [WlTransform; 8] = [
    WlTransform::Normal,
    WlTransform::_90,
    WlTransform::_180,
    WlTransform::_270,
    WlTransform::Flipped,
    WlTransform::Flipped90,
    WlTransform::Flipped180,
    WlTransform::Flipped270,
];

/// A picture that tells every place in it, and its number. Small ones are in BT.601.
fn picture_of(size: (u32, u32), number: u8) -> Nv12Picture {
    let luma = |x, y| 70 + number * 20 + ((x + size.0 * y) * 37 % 90) as u8;
    let chroma = |x, y| [100 + ((x * 23 + y * 31) % 56) as u8, 100 + ((x * 41 + y * 17) % 57) as u8];
    Nv12Picture { matrix: Matrix::Bt601, ..Nv12Picture::new(size, luma, chroma) }
}

fn picture(number: u8) -> Nv12Picture {
    picture_of(SIZE, number)
}

pub(super) fn upright() -> Orientation {
    ORIENTATIONS[0].2
}

/// The bytes of both planes, with the first row at the bottom if it is `y_inverted`.
pub(super) fn planes(picture: &Nv12Picture, y_inverted: bool) -> [Vec<u8>; 2] {
    [(&picture.luma, 1), (&picture.chroma, 2)].map(|(plane, bytes)| {
        let mut rows: Vec<_> = plane.pixels.chunks(plane.size.0 as usize).collect();
        if y_inverted {
            rows.reverse();
        }
        rows.concat().iter().flat_map(|pixel| pixel[..bytes].to_vec()).collect()
    })
}

impl Fixture {
    pub(super) fn nv12_without_textures(&self, (width, height): (u32, u32)) -> WlBuffer {
        let (size, format) = ((width as i32, height as i32), Fourcc::Nv12);
        let mut dmabuf = Dmabuf::builder(size, format, Modifier::Linear, DmabufFlags::empty());
        for plane in 0..2 {
            dmabuf.add_plane(File::open("/dev/null").unwrap().into(), plane, 0, width.next_multiple_of(2));
        }
        self.wl_buffer(dmabuf.build().unwrap())
    }

    /// Returns the textures, luma first.
    pub(super) fn make_nv12_textures(
        &mut self,
        buffer: &WlBuffer,
        picture: &Nv12Picture,
        y_inverted: bool,
    ) -> [NonZeroU32; 2] {
        let [luma, chroma] = planes(picture, y_inverted);
        let textures = [
            self.context.texture(gl::RED, picture.luma.size, &luma),
            self.context.texture(gl::RG, picture.chroma.size, &chroma),
        ];
        let importer = self.state.importer.as_mut().unwrap();
        importer.add_nv12(buffer.id(), textures, picture.luma.size, y_inverted);
        textures
    }

    fn nv12_buffer(&mut self, picture: &Nv12Picture) -> WlBuffer {
        let buffer = self.nv12_without_textures(picture.luma.size);
        self.make_nv12_textures(&buffer, picture, false);
        buffer
    }

    /// The surface shows this part of a picture, in a copy of this size.
    pub(super) fn assert_shows_nv12(
        &self,
        picture: &Nv12Picture,
        part: Part,
        orientation: Orientation,
        size: (u32, u32),
    ) {
        let (_, image) = &self.state.images[&self.surface.id()];
        assert_eq!((image.size().width, image.size().height), size);
        let tolerance = self.context.nv12_interpolated();
        let copy = self.context.read(self.copies()[0], size);
        let places = (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y)));
        for ((x, y), color) in places.zip(copy.pixels) {
            let fraction = |place: u32, length: u32| (f64::from(place) + 0.5) / f64::from(length);
            let (left, top) = part.point(orientation, fraction(x, size.0), fraction(y, size.1));
            assert_close(color, picture.color(left, top, part), tolerance, &format!("pixel {x},{y}"));
        }
    }

    pub(super) fn assert_shows_all_of(&self, picture: &Nv12Picture) {
        self.assert_shows_nv12(picture, Part::whole(picture.luma.size), upright(), picture.luma.size);
    }

    /// The surface shows nothing and waits for nothing, and there are no copies for it.
    fn assert_shows_nothing(&self) {
        assert!(self.source().is_none());
        assert!(!self.state.gpu_buffers.contains_key(&self.surface.id()));
        assert!(self.state.pending_imports.is_empty() && !self.state.needs_redraw);
        assert!(self.state.refused.is_empty());
        assert!(self.copies().is_empty());
    }

    /// Every texture of the context: names are given out from 1 on.
    pub(super) fn count_textures(&self) -> usize {
        (1..1000).filter_map(NonZeroU32::new).filter(|texture| self.exists(*texture)).count()
    }

    fn shared_memory(&self) -> WlBuffer {
        with_renderer_surface_state(&self.surface, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap()
    }
}

#[test]
fn a_whole_picture_is_drawn() {
    let Some(mut f) = Fixture::new() else { return };
    let mut pixels = 0;
    for (number, size, y_inverted) in [(1, SIZE, false), (2, SIZE, true), (3, (7, 5), false)] {
        let picture = picture_of(size, number);
        let buffer = f.nv12_without_textures(size);
        f.make_nv12_textures(&buffer, &picture, y_inverted);
        f.attach(&buffer);
        assert_eq!(f.state.pending_imports, [f.surface.clone()], "waits for the frame");
        assert!(f.state.needs_redraw);
        f.frame();
        f.assert_shows_all_of(&picture);
        assert!(f.importer().image(&buffer.id()).is_none(), "Slint cannot show the planes");
        pixels += (size.0 * size.1) as usize;
        assert_eq!(f.importer().counted().1, pixels, "each buffer counts once");
    }
}

#[test]
fn a_part_of_a_picture_is_drawn() {
    let Some(mut f) = Fixture::new() else { return };
    for (number, y_inverted) in [(1, false), (2, true)] {
        let picture = picture(number);
        let buffer = f.nv12_without_textures(SIZE);
        f.make_nv12_textures(&buffer, &picture, y_inverted);
        // From 1.75 to 5 and 1 to 3.5, of which the last pixel is half within.
        f.commit(|attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            viewport.src = source(1.75, 1.0, 3.25, 2.5);
            viewport.dst = Some((30, 20).into());
        });
        f.frame();
        f.assert_shows_nv12(&picture, Part::new(2.0, 1.0, 5.0, 4.0), upright(), (3, 3));
    }
}

/// A viewport can also only say how large the picture is to be.
#[test]
fn a_viewport_and_a_buffer_scale_leave_the_picture_whole() {
    let Some(mut f) = Fixture::new() else { return };
    let (first, second) = (picture(1), picture(2));
    let buffers = [f.nv12_buffer(&first), f.nv12_buffer(&second)];
    let surface_size = |f: &Fixture| with_renderer_surface_state(&f.surface, |state| state.surface_size()).flatten();
    f.commit(|attributes, viewport| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffers[0].clone()));
        viewport.dst = Some((30, 20).into());
    });
    f.frame();
    f.assert_shows_all_of(&first);
    assert_eq!(surface_size(&f), Some((30, 20).into()));
    f.commit(|attributes, viewport| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffers[1].clone()));
        attributes.buffer_scale = 2;
        viewport.dst = None;
    });
    f.frame();
    f.assert_shows_nv12(&second, Part::whole(SIZE), upright(), (4, 3));
    assert_eq!(surface_size(&f), Some((4, 3).into()));
    // On the output its client has drawn it for.
    f.state.set_output_scale(2.0);
    f.state.refresh();
    f.frame();
    f.assert_shows_all_of(&second);
    assert_eq!(surface_size(&f), Some((4, 3).into()));
}

#[test]
fn a_turned_picture_is_upright_with_every_transform() {
    let Some(mut f) = Fixture::new() else { return };
    let picture = picture(1);
    let buffer = f.nv12_buffer(&picture);
    f.attach(&buffer);
    f.frame();
    // The first is the way it is, and comes once more after the others.
    for index in [1, 2, 3, 4, 5, 6, 7, 0] {
        let (_, is_turned, orientation) = ORIENTATIONS[index];
        // Without attaching the buffer again.
        f.commit(|attributes, _| attributes.buffer_transform = TRANSFORMS[index]);
        f.frame();
        let size = if is_turned { (HEIGHT, WIDTH) } else { SIZE };
        f.assert_shows_nv12(&picture, Part::whole(SIZE), orientation, size);
    }
}

#[test]
fn a_part_of_a_turned_and_scaled_picture_is_drawn() {
    let Some(mut f) = Fixture::new() else { return };
    let picture = picture(1);
    let buffer = f.nv12_buffer(&picture);
    f.commit(|attributes, viewport| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_90;
        attributes.buffer_scale = 2;
        // The upright content is 6 by 8 pixels, and this 2 to 6 by 1 to 5 of them.
        viewport.src = source(1.0, 0.5, 2.0, 2.0);
        viewport.dst = Some((2, 2).into());
    });
    for (scale, size) in [(1.0, (2, 2)), (2.0, (4, 4))] {
        f.state.set_output_scale(scale);
        f.state.refresh();
        f.frame();
        f.assert_shows_nv12(&picture, Part::new(1.0, 0.0, 5.0, 4.0), ORIENTATIONS[1].2, size);
    }
}

/// 0.47 is what a video in 1920x1080 is reduced by in the full screen mode of the launcher, on an
/// output of 1280x720. The points to sample at are between the pixels then.
#[test]
fn a_reduced_picture_is_drawn_as_small_as_it_is_shown() {
    let Some(mut f) = Fixture::new() else { return };
    let picture = picture_of((100, 60), 1);
    let buffer = f.nv12_buffer(&picture);
    // The whole picture, and 5 to 45 by 10 to 70 of what is upright, with the part of the buffer.
    let whole = Part::whole((100, 60));
    let cropped = source(5.0, 10.0, 40.0, 60.0);
    for (transform, src, dst, part) in [
        (0, None, (47, 28), whole),
        (3, None, (28, 47), whole),
        // Only in one direction.
        (0, None, (200, 28), whole),
        (0, source(10.0, 15.0, 60.0, 40.0), (28, 19), Part::new(10.0, 15.0, 70.0, 55.0)),
        (1, cropped, (19, 28), Part::new(10.0, 15.0, 70.0, 55.0)),
        (3, cropped, (19, 28), Part::new(30.0, 5.0, 90.0, 45.0)),
    ] {
        f.commit(|attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            attributes.buffer_transform = TRANSFORMS[transform];
            viewport.src = src;
            viewport.dst = Some(dst.into());
        });
        f.frame();
        let size = (dst.0.min(100) as u32, dst.1 as u32);
        f.assert_shows_nv12(&picture, part, ORIENTATIONS[transform].2, size);
    }
}

/// The compositor is not told how large the UI shows a surface, so an item that is enlarged gets no
/// more detail than this. An RGB buffer that needs no copy, like the one here, keeps all its pixels.
#[test]
fn a_copy_for_a_surface_smaller_than_its_buffer_has_the_size_of_the_surface() {
    let Some(mut f) = Fixture::new() else { return };
    let picture = picture(1);
    let video = f.nv12_buffer(&picture);
    let rgb = f.buffer(1, false);
    let show = |f: &mut Fixture, buffer: &WlBuffer| {
        f.commit(|attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            viewport.dst = Some((4, 3).into());
        });
        f.frame();
    };
    show(&mut f, &video);
    f.assert_shows_nv12(&picture, Part::whole(SIZE), upright(), (4, 3));
    show(&mut f, &rgb);
    let (_, image) = &f.state.images[&f.surface.id()];
    assert_eq!((image.size().width, image.size().height), SIZE);
}

#[test]
fn a_paused_video_is_drawn_again_for_a_new_size() {
    let Some(mut f) = Fixture::new() else { return };
    let picture = picture_of((100, 60), 1);
    let buffer = f.nv12_buffer(&picture);
    let resize = |f: &mut Fixture, size: (i32, i32)| {
        f.commit(|_, viewport| viewport.dst = Some(size.into()));
    };
    f.attach(&buffer);
    resize(&mut f, (47, 28));
    f.frame();
    f.state.buffer_destroyed(&buffer);
    f.frame();
    let mut before = (47, 28);
    for size in [(33, 20), (81, 49), (100, 60)] {
        resize(&mut f, (size.0 as i32, size.1 as i32));
        assert!(f.state.needs_redraw, "a frame has to come");
        f.assert_shows_nv12(&picture, Part::whole((100, 60)), upright(), before);
        f.frame();
        f.assert_shows_nv12(&picture, Part::whole((100, 60)), upright(), size);
        before = size;
    }
    // There is nothing to gain beyond that.
    let copies = f.copies();
    for size in [(101, 61), (333, 200), (i32::MAX, i32::MAX)] {
        resize(&mut f, size);
        assert!(f.state.pending_imports.is_empty());
        f.frame();
        f.assert_shows_all_of(&picture);
        assert_eq!(f.copies(), copies, "drawn again for nothing");
    }
    assert_eq!(f.importer().counted(), (2 * 6000, 6000));
}

#[test]
fn a_paused_video_is_drawn_again_for_a_new_scale() {
    let Some(mut f) = Fixture::new() else { return };
    let picture = picture_of((100, 60), 1);
    let buffer = f.nv12_buffer(&picture);
    f.commit(|attributes, viewport| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        viewport.dst = Some((45, 27).into());
    });
    f.frame();
    f.assert_shows_nv12(&picture, Part::whole((100, 60)), upright(), (45, 27));
    for (scale, size) in [(1.5, (68, 41)), (1.25, (56, 34)), (4.0, (100, 60)), (1.0, (45, 27))] {
        // The frame may come first, as when the window that is about to be rendered has a new scale.
        for tells_first in [true, false] {
            f.state.set_output_scale(2.0);
            f.frame();
            f.assert_shows_nv12(&picture, Part::whole((100, 60)), upright(), (90, 54));
            f.state.set_output_scale(scale);
            if tells_first {
                f.state.refresh();
                assert!(f.state.needs_redraw, "a frame has to come");
            }
            f.frame();
            f.assert_shows_nv12(&picture, Part::whole((100, 60)), upright(), size);
        }
        let shown = &f.state.images[&f.surface.id()];
        let shown = with_states(&f.surface, |states| f.state.surface_shown_size(states, shown));
        let (width, height) = shown.unwrap();
        if size != (100, 60) {
            let pixels = |length: f32| f64::from(length) * scale;
            assert!((pixels(width) - f64::from(size.0)).abs() < 0.01, "{width} is not shown pixel by pixel");
            assert!((pixels(height) - f64::from(size.1)).abs() < 0.01, "{height} is not shown pixel by pixel");
        }
    }
}

/// A copy that is as large as its part already has nothing to gain from more pixels on the output.
#[test]
fn a_new_scale_leaves_copies_in_full_size_alone() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.buffer(1, false);
    f.commit(|attributes, viewport| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::_180;
        viewport.dst = Some((WIDTH as i32, HEIGHT as i32).into());
    });
    f.frame();
    let copies = f.copies();
    f.state.set_output_scale(1.5);
    f.state.refresh();
    assert!(f.state.pending_imports.is_empty());
    f.frame();
    assert_eq!(f.copies(), copies);
    f.assert_shows(SIZE, |x, y| color(1, WIDTH - 1 - x, HEIGHT - 1 - y));
}

/// Smaller copies take less memory, but nobody else gets what is left: a video that grew would find
/// no room and vanish.
#[test]
fn a_video_that_grows_has_its_room() {
    let Some(mut w) = Window::new() else { return };
    let (main, client) = (w.main.server.clone(), w.main.client.clone());
    let other = w.subsurface(&client, 0, 0).server;
    w.f.surface = main.clone();
    let (first, second) = (picture(1), picture(2));
    let buffers = [w.f.nv12_buffer(&first), w.f.nv12_buffer(&second)];

    let show = |w: &mut Window, surface: &WlSurface, buffer: &WlBuffer, size: (i32, i32)| {
        w.f.commit_to(surface, |attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            viewport.dst = Some(size.into());
        });
        w.f.commit_to(&w.main.server.clone(), |_, _| ());
        w.f.state.refresh();
        w.f.frame();
    };
    show(&mut w, &main, &buffers[0], (4, 3));
    w.f.assert_shows_nv12(&first, Part::whole(SIZE), upright(), (4, 3));
    // One pixel less than both need in their full size. What the window showed before is gone by now.
    let held = w.f.importer().counted().1;
    w.f.state.set_gpu_memory_limit((held + 4 * PIXELS - 1) * 4);
    show(&mut w, &other, &buffers[1], (4, 3));
    assert!(w.f.state.refused.contains_key(&other.id()), "took what the video needs to grow");
    assert_eq!(w.f.importer().counted(), (2 * PIXELS, held));

    show(&mut w, &main, &buffers[0], (WIDTH as i32, HEIGHT as i32));
    assert!(!w.f.state.refused.contains_key(&main.id()));
    w.f.assert_shows_all_of(&first);
    // Nor does it vanish if there is less room than it has already.
    show(&mut w, &main, &buffers[0], (4, 3));
    w.f.state.set_gpu_memory_limit(4);
    show(&mut w, &main, &buffers[0], (WIDTH as i32, HEIGHT as i32));
    w.f.assert_shows_all_of(&first);
}

#[test]
fn the_size_of_the_buffer_decides_about_the_matrix() {
    let Some(mut f) = Fixture::new() else { return };
    for (size, matrix) in
        [((1280, 2), Matrix::Bt709), ((1278, 2), Matrix::Bt601), ((2, 578), Matrix::Bt709), ((2, 576), Matrix::Bt601)]
    {
        let picture = Nv12Picture { matrix, ..picture_of(size, 1) };
        let buffer = f.nv12_buffer(&picture);
        f.commit(|attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
            viewport.src = source(0.0, 0.0, 2.0, 2.0);
            viewport.dst = Some((2, 2).into());
        });
        f.frame();
        f.assert_shows_nv12(&picture, Part::whole((2, 2)), upright(), (2, 2));
    }
}

#[test]
fn a_picture_that_comes_back_is_drawn_again() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.nv12_without_textures(SIZE);
    let textures = f.make_nv12_textures(&buffer, &picture(1), false);
    f.attach(&buffer);
    f.frame();
    f.assert_shows_all_of(&picture(1));
    let before = f.copies();

    // The decoder writes into the same memory, and no damage is told.
    let next = picture(3);
    let sizes_and_formats = [(next.luma.size, gl::RED), (next.chroma.size, gl::RG)];
    for ((texture, (size, format)), bytes) in textures.into_iter().zip(sizes_and_formats).zip(planes(&next, false)) {
        let (width, height, data) = (size.0 as i32, size.1 as i32, bytes.as_ptr().cast());
        // SAFETY: the context is current, and there are as many bytes as the texture has.
        unsafe {
            let gl = &f.context.gl;
            gl.BindTexture(gl::TEXTURE_2D, texture.get());
            gl.TexSubImage2D(gl::TEXTURE_2D, 0, 0, 0, width, height, format, gl::UNSIGNED_BYTE, data);
            gl.BindTexture(gl::TEXTURE_2D, 0);
        }
    }
    f.attach(&buffer);
    f.frame();
    f.assert_shows_all_of(&next);
    assert_ne!(f.copies()[0], before[0], "another texture, or Slint would not notice");
    assert_eq!(f.importer().counted(), (2 * PIXELS, PIXELS));

    // Commits without a buffer, like those of a parent, draw nothing and do not wait.
    let before = f.copies();
    f.commit(|_, _| ());
    assert!(f.state.pending_imports.is_empty());
    f.frame();
    assert_eq!(f.copies(), before);
}

#[test]
fn a_surface_goes_from_one_kind_of_buffer_to_another() {
    let Some(mut f) = Fixture::new() else { return };
    let (shm, rgb) = (f.shared_memory(), f.buffer(1, false));
    let picture = picture(1);
    let nv12 = f.nv12_buffer(&picture);
    let kept = f.count_textures();
    let show_nv12 = |f: &mut Fixture| {
        f.attach(&nv12);
        f.frame();
        f.assert_shows_all_of(&picture);
        assert!(f.source().unwrap().shm.is_none());
        assert_eq!(f.state.shm_memory.of(&f.surface), 0);
        assert_eq!(f.importer().counted(), (2 * PIXELS, 2 * PIXELS));
        f.copies()
    };
    let assert_no_copies = |f: &mut Fixture, copies: Vec<NonZeroU32>| {
        assert!(copies.iter().all(|copy| f.exists(*copy)), "until there was a frame");
        f.frame();
        assert_eq!((f.count_textures(), f.importer().counted()), (kept, (0, 2 * PIXELS)));
    };
    for _ in 0..2 {
        let copies = show_nv12(&mut f);
        f.attach(&rgb);
        assert!(f.shows_whole(&rgb));
        assert_no_copies(&mut f, copies);

        let copies = show_nv12(&mut f);
        f.attach(&shm);
        assert!(f.source().unwrap().shm.is_some());
        assert_no_copies(&mut f, copies);
    }

    // Both need copies: the same are used.
    show_nv12(&mut f);
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(rgb.clone()));
        attributes.buffer_transform = WlTransform::_180;
    });
    f.frame();
    f.assert_shows(SIZE, |x, y| color(1, WIDTH - 1 - x, HEIGHT - 1 - y));
    f.commit(|attributes, _| attributes.buffer_transform = WlTransform::Normal);
    show_nv12(&mut f);
}

#[test]
fn a_picture_without_room_is_refused_until_there_is_some() {
    let Some(mut f) = Fixture::new() else { return };
    let picture = picture(1);
    let buffer = f.nv12_buffer(&picture);
    f.state.set_gpu_memory_limit(3 * PIXELS * 4 - 1);
    f.attach(&buffer);
    f.frame();
    let refused = |f: &Fixture| f.state.refused.get(&f.surface.id()).map(|(_, reason)| *reason);
    assert_eq!(refused(&f), Some(RefusalReason::MemoryLimit));
    assert!(f.source().is_none());
    assert_eq!(f.importer().counted(), (0, PIXELS));
    // Its client destroys the buffer, which is still what the surface shows.
    f.state.buffer_destroyed(&buffer);
    f.frame();
    assert!(!f.state.needs_redraw && f.state.pending_imports.is_empty(), "nothing goes on trying");

    f.state.set_gpu_memory_limit(3 * PIXELS * 4);
    f.state.refresh();
    assert!(f.state.needs_redraw);
    f.frame();
    assert_eq!(refused(&f), None);
    f.assert_shows_all_of(&picture);

    f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    f.frame();
    assert_eq!((f.count_textures(), f.importer().counted()), (0, (0, 0)));
}

#[test]
fn a_picture_that_is_destroyed_stays_while_it_is_shown() {
    let Some(mut f) = Fixture::new() else { return };
    let picture = picture(1);
    let buffer = f.nv12_buffer(&picture);
    f.attach(&buffer);
    f.frame();
    f.state.buffer_destroyed(&buffer);
    f.frame();
    assert_eq!((f.count_textures(), f.importer().counted()), (3, (2 * PIXELS, PIXELS)));
    // It can still be drawn in another way.
    f.commit(|attributes, _| attributes.buffer_transform = WlTransform::_180);
    f.frame();
    f.assert_shows_nv12(&picture, Part::whole(SIZE), ORIENTATIONS[2].2, SIZE);

    f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    assert!(f.state.needs_redraw && f.count_textures() == 4, "until there was a frame");
    f.frame();
    assert_eq!((f.count_textures(), f.importer().counted()), (0, (0, 0)));
}

#[test]
fn a_picture_that_is_destroyed_while_it_waits_is_shown() {
    let Some(mut f) = Fixture::new() else { return };
    for picture in [picture(1), picture(2)] {
        let buffer = f.nv12_buffer(&picture);
        f.attach(&buffer);
        f.state.buffer_destroyed(&buffer);
        assert_eq!(f.state.pending_imports, [f.surface.clone()]);
        f.frame();
        f.assert_shows_all_of(&picture);
        // What was shown before is gone by now.
        assert_eq!(f.importer().counted(), (2 * PIXELS, PIXELS));
    }
    f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    f.frame();
    assert_eq!((f.count_textures(), f.importer().counted()), (0, (0, 0)));
}

#[test]
fn a_picture_goes_with_its_surface() {
    for was_shown in [true, false] {
        let Some(mut f) = Fixture::new() else { return };
        let buffer = f.nv12_buffer(&picture(1));
        f.attach(&buffer);
        if was_shown {
            f.frame();
        }
        f.state.buffer_destroyed(&buffer);
        let surface = f.surface.clone();
        CompositorHandler::destroyed(&mut f.state, &surface);
        assert!(f.state.needs_redraw && f.state.pending_imports.is_empty());
        f.frame();
        f.assert_shows_nothing();
        assert_eq!((f.count_textures(), f.importer().counted()), (0, (0, 0)), "was shown: {was_shown}");
    }
}

/// There is nothing to fall back to, unlike for RGB.
#[test]
fn a_picture_that_cannot_be_drawn_is_not_shown() {
    for only_nv12 in [true, false] {
        let Some(mut f) = Fixture::new() else { return };
        let (rgb, nv12) = (f.buffer(1, false), f.nv12_buffer(&picture(1)));
        // Not even room for copies: it is not refused for that, as more room would not help.
        f.state.set_gpu_memory_limit(2 * PIXELS * 4);
        let importer = f.state.importer.as_mut().unwrap();
        if only_nv12 {
            importer.break_nv12();
        } else {
            importer.break_pass();
        }
        f.attach(&rgb);
        f.frame();
        assert!(f.shows_whole(&rgb));

        f.attach(&nv12);
        assert!(f.shows_whole(&rgb), "until there is a frame");
        f.frame();
        f.assert_shows_nothing();
        assert_eq!(f.importer().counted(), (0, 2 * PIXELS));

        // Nothing holds on to it.
        f.state.buffer_destroyed(&nv12);
        f.frame();
        assert_eq!((f.count_textures(), f.importer().counted()), (1, (0, PIXELS)));

        // Nor is anything left of it when the surface shows something else.
        f.state.set_gpu_memory_limit(3 * PIXELS * 4);
        f.commit(|attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(rgb.clone()));
            attributes.buffer_transform = WlTransform::_180;
        });
        f.frame();
        if only_nv12 {
            f.assert_shows(SIZE, |x, y| color(1, WIDTH - 1 - x, HEIGHT - 1 - y));
        } else {
            assert!(f.shows_whole(&rgb));
        }
    }
}

/// The copies there are go when a picture cannot be drawn, here because it has a plane that is no
/// `GL_TEXTURE_2D`.
#[test]
fn copies_go_when_a_later_picture_cannot_be_drawn() {
    let Some(mut f) = Fixture::new() else { return };
    let first = f.nv12_buffer(&picture(1));
    f.attach(&first);
    f.frame();
    assert_eq!(f.copies().len(), 1);

    let second = f.nv12_without_textures(SIZE);
    let [luma, chroma] = f.make_nv12_textures(&second, &picture(2), false);
    let mut cube = 0;
    // SAFETY: the context is current, and nothing else has these textures.
    unsafe {
        f.context.gl.DeleteTextures(1, &chroma.get());
        f.context.gl.GenTextures(1, &mut cube);
        f.context.gl.BindTexture(gl::TEXTURE_CUBE_MAP, cube);
        f.context.gl.BindTexture(gl::TEXTURE_CUBE_MAP, 0);
    }
    let textures = [luma, NonZeroU32::new(cube).unwrap()];
    f.state.importer.as_mut().unwrap().add_nv12(second.id(), textures, SIZE, false);
    f.attach(&second);
    f.frame();
    f.assert_shows_nothing();
    assert_eq!((f.count_textures(), f.importer().counted()), (4, (0, 2 * PIXELS)), "the planes of both");
}

#[test]
fn a_picture_whose_import_fails_is_not_shown() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.nv12_without_textures(SIZE);
    f.attach(&buffer);
    assert_eq!(f.state.pending_imports, [f.surface.clone()]);
    f.frame();
    f.assert_shows_nothing();
}

#[test]
fn both_planes_go_with_the_importer() {
    let Some(mut f) = Fixture::new() else { return };
    let (shown, other) = (f.nv12_buffer(&picture(1)), f.nv12_buffer(&picture(2)));
    f.attach(&shown);
    f.frame();
    assert_eq!(f.count_textures(), 5);
    assert!(f.importer().knows(&other.id()));
    f.state.rendering_teardown();
    assert_eq!(f.count_textures(), 0);
    assert!(f.source().is_none());
}

/// In another context, their names are those of something else.
#[test]
fn planes_are_left_alone_in_another_context() {
    let Some(mut f) = Fixture::new() else { return };
    let buffer = f.nv12_buffer(&picture(1));
    f.attach(&buffer);
    f.frame();
    // SAFETY: this only asks for the state of the thread.
    let (display, context) = unsafe { (egl::GetCurrentDisplay(), egl::GetCurrentContext()) };

    let other = Context::new().unwrap();
    let theirs: Vec<NonZeroU32> = (0..5).map(|_| other.texture(gl::RGBA, (1, 1), &[0; 4])).collect();
    f.state.rendering_teardown();
    // SAFETY: the context of these is current.
    assert!(theirs.iter().all(|texture| unsafe { other.gl.IsTexture(texture.get()) } == gl::TRUE));
    drop(other);
    // SAFETY: the context is that of the fixture, which still exists.
    unsafe { assert_eq!(egl::MakeCurrent(display, egl::NO_SURFACE, egl::NO_SURFACE, context), egl::TRUE) };
    assert_eq!(f.count_textures(), 3, "they go with their context");
}

/// A dmabuf with these bytes. `None` where the kernel makes none of ordinary memory, or not for this
/// user.
fn dmabuf_of(bytes: &[u8]) -> Option<OwnedFd> {
    #[repr(C)]
    struct Create {
        memfd: u32,
        flags: u32,
        offset: u64,
        size: u64,
    }
    const UDMABUF_CREATE: u32 = 0x4018_7542;

    let device = File::options().read(true).write(true).open("/dev/udmabuf").ok()?;
    // SAFETY: plain calls on file descriptors that are owned right away, with a struct of the kernel.
    unsafe {
        let memory = libc::memfd_create(c"nv12".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
        assert!(memory >= 0, "memfd_create failed");
        let memory = File::from_raw_fd(memory);
        let size = bytes.len().next_multiple_of(libc::sysconf(libc::_SC_PAGESIZE) as usize) as u64;
        memory.set_len(size).unwrap();
        memory.write_all_at(bytes, 0).unwrap();
        assert_eq!(libc::fcntl(memory.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK), 0);
        let create = Create { memfd: memory.as_raw_fd() as u32, flags: 1, offset: 0, size };
        let dmabuf = libc::ioctl(device.as_raw_fd(), UDMABUF_CREATE as _, &create);
        (dmabuf >= 0).then(|| OwnedFd::from_raw_fd(dmabuf))
    }
}

/// The one test with real dmabufs: that each plane is found where the client says it is.
///
/// It takes access to `/dev/udmabuf` and an EGL that imports such memory, or says that it was
/// skipped. Mesa's software rasterizer does with `LIBGL_ALWAYS_SOFTWARE=1`,
/// `GALLIUM_DRIVER=llvmpipe` and `MESA_LOADER_DRIVER_OVERRIDE=kms_swrast` in the environment.
#[test]
fn the_planes_of_a_dmabuf_are_imported() {
    let Some(mut f) = Fixture::new() else { return };
    for (size, in_one_file, y_inverted) in [((64, 32), true, false), ((64, 32), false, true), ((63, 31), true, false)] {
        let picture = picture_of(size, 2);
        // Rows of 256 bytes, which is enough for every driver, and something else before the planes.
        const STRIDE: usize = 256;
        let [luma, chroma] = planes(&picture, y_inverted).map(|plane| {
            let mut bytes = vec![0xff; STRIDE];
            let rows = if plane.len() == (size.0 * size.1) as usize { size.1 } else { size.1.div_ceil(2) };
            for row in plane.chunks(plane.len() / rows as usize) {
                bytes.extend(row);
                bytes.resize(bytes.len().next_multiple_of(STRIDE), 0xff);
            }
            bytes
        });
        let (files, chroma_offset) = if in_one_file {
            let file = dmabuf_of(&[&luma[..], &chroma[..]].concat());
            ([file.as_ref().and_then(|file| file.try_clone().ok()), file], luma.len() + STRIDE)
        } else {
            ([dmabuf_of(&luma), dmabuf_of(&chroma)], STRIDE)
        };
        let [Some(luma), Some(chroma)] = files else {
            eprintln!("SKIPPED, no dmabuf was imported: /dev/udmabuf cannot be used");
            return;
        };
        let flags = if y_inverted { DmabufFlags::Y_INVERT } else { DmabufFlags::empty() };
        let size = (size.0 as i32, size.1 as i32);
        let mut dmabuf = Dmabuf::builder(size, Fourcc::Nv12, Modifier::Linear, flags);
        dmabuf.add_plane(luma, 0, STRIDE as u32, STRIDE as u32);
        dmabuf.add_plane(chroma, 1, chroma_offset as u32, STRIDE as u32);
        let dmabuf = dmabuf.build().unwrap();

        let importer = f.state.importer.as_ref().unwrap();
        let Ok(images) = importer.check_dmabuf(&dmabuf) else {
            // Then it is not about NV12 if one with a single plane is not taken, either.
            let file = dmabuf.handles().next().unwrap().try_clone_to_owned().unwrap();
            let mut other = Dmabuf::builder((8, 8), Fourcc::Argb8888, Modifier::Linear, DmabufFlags::empty());
            other.add_plane(file, 0, STRIDE as u32, STRIDE as u32);
            assert!(importer.check_dmabuf(&other.build().unwrap()).is_err(), "only NV12 is refused");
            eprintln!("SKIPPED, no dmabuf was imported: this EGL takes none");
            return;
        };
        let buffer = f.wl_buffer(dmabuf.clone());
        f.state.importer.as_mut().unwrap().register_dmabuf(buffer.id(), images, &dmabuf);
        f.attach(&buffer);
        f.frame();
        f.assert_shows_all_of(&picture);
        f.state.buffer_destroyed(&buffer);
        f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
        f.frame();
        assert_eq!((f.count_textures(), f.importer().counted()), (0, (0, 0)));
    }
}

/// The images of a dmabuf go with the importer. Its client goes on with the buffers it has, so they are
/// made again. This takes what the test above takes, or says that it was skipped.
#[test]
fn the_planes_of_a_dmabuf_from_before_a_teardown_are_imported_again() {
    let Some(mut f) = Fixture::new() else { return };
    const STRIDE: usize = 256;
    let pixels: Vec<u8> = (0..HEIGHT)
        .flat_map(|y| {
            // Blue comes first in the memory of this format.
            let mut row: Vec<u8> = (0..WIDTH)
                .flat_map(|x| {
                    let [red, green, blue, alpha] = color(5, x, y);
                    [blue, green, red, alpha]
                })
                .collect();
            row.resize(STRIDE, 0);
            row
        })
        .collect();
    let Some(file) = dmabuf_of(&pixels) else {
        eprintln!("SKIPPED, no dmabuf was imported: /dev/udmabuf cannot be used");
        return;
    };
    let size = (WIDTH as i32, HEIGHT as i32);
    let mut dmabuf = Dmabuf::builder(size, Fourcc::Argb8888, Modifier::Linear, DmabufFlags::empty());
    dmabuf.add_plane(file, 0, 0, STRIDE as u32);
    let dmabuf = dmabuf.build().unwrap();
    let Ok(images) = f.importer().check_dmabuf(&dmabuf) else {
        eprintln!("SKIPPED, no dmabuf was imported: this EGL takes none");
        return;
    };
    let buffer = f.wl_buffer(dmabuf.clone());
    f.state.importer.as_mut().unwrap().register_dmabuf(buffer.id(), images, &dmabuf);
    // Upside down, which takes a copy, whose pixels can be read.
    f.commit(|attributes, _| {
        attributes.buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        attributes.buffer_transform = WlTransform::Flipped180;
    });
    f.frame();
    f.assert_shows((WIDTH, HEIGHT), |x, y| color(5, x, HEIGHT - 1 - y));

    f.state.rendering_teardown();
    f.state.refresh();
    assert!(f.source().is_none());
    // SAFETY: the context is current, and these are its functions.
    unsafe { f.state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
    f.state.refresh();
    f.frame();
    f.assert_shows((WIDTH, HEIGHT), |x, y| color(5, x, HEIGHT - 1 - y));
    assert_eq!(f.importer().counted(), (2 * PIXELS, PIXELS));

    // The client destroyed the buffer long ago, which is not told again.
    f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    f.frame();
    assert_eq!(f.importer().counted(), (0, 0));
}

/// Why a dmabuf is refused is said, and no more lines come with more buffers. No dmabuf is needed for this:
/// memfds pass the checks of the planes, and EGL imports neither an offset beyond what it takes nor a modifier
/// that nobody has.
#[test]
fn refused_dmabufs_are_told_once_for_each_reason() {
    const FAR: u32 = 1 << 31;
    let Some(mut f) = Fixture::new() else { return };
    let memory = |bytes| OwnedFd::from(crate::gpu::memory_tests::memory(bytes));
    let dmabuf = |format, modifier, planes: Vec<(OwnedFd, u32, u32)>| {
        let mut builder = Dmabuf::builder((64, 32), format, modifier, DmabufFlags::empty());
        for (number, (file, offset, stride)) in (0..).zip(planes) {
            builder.add_plane(file, number, offset, stride);
        }
        builder.build().unwrap()
    };
    let nv12 = |planes: &[(u32, u32)], bytes| {
        let planes = planes.iter().map(|&(offset, stride)| (memory(bytes), offset, stride)).collect();
        dmabuf(Fourcc::Nv12, Modifier::Linear, planes)
    };
    let rgb = |bytes, modifier| dmabuf(Fourcc::Xrgb8888, modifier, vec![(memory(bytes), 0, 256)]);
    let nobodys = Modifier::Unrecognized(0x7f00_0000_0000_0001);
    let cases = [
        (nv12(&[(0, 64)], 4096), "it does not have two planes"),
        (nv12(&[(0, 63), (0, 64)], 4096), "the stride of a plane is too small for its width"),
        (nv12(&[(0, 64), (1, 64)], 4096), "the offset or stride of its chroma plane is odd"),
        (nv12(&[(0, 64), (0, 64)], 2047), "there is less memory behind a plane than it needs"),
        // What EGL or `egl_planes` says, which depends on the EGL there is.
        (nv12(&[(FAR, 64), (0, 64)], u64::from(FAR) + 4096), "EGL"),
        (rgb(8191, Modifier::Linear), "there is less memory than its size needs"),
        (rgb(8192, nobodys), "EGL cannot import it: "),
    ];
    let mut messages = Vec::new();
    for _ in 0..50 {
        for (dmabuf, reason) in &cases {
            let (result, message) = f.importer().check_dmabuf_with_message(dmabuf);
            assert!(matches!(result, Err(None)), "{reason}");
            messages.extend(
                message.map(|message| (smithay::backend::allocator::Buffer::format(dmabuf).code, message, *reason)),
            );
        }
    }
    assert_eq!(messages.len(), cases.len(), "{messages:#?}");
    for (format, message, reason) in &messages {
        assert_eq!(message.contains("NV12"), *format == Fourcc::Nv12, "{message}");
        assert!(message.contains(reason), "{message}");
    }

    // Numbers of the client do not make another reason.
    let other = nv12(&[(0, 32), (0, 64)], 4096);
    assert_eq!(f.importer().check_dmabuf_with_message(&other).1, None);
    // A limit is for the UI to tell.
    f.state.importer.as_mut().unwrap().set_memory_limit(0);
    let (result, message) = f.importer().check_dmabuf_with_message(&rgb(8192, Modifier::Linear));
    assert!(matches!(result, Err(Some(crate::RefusalReason::MemoryLimit))));
    assert_eq!(message, None);
}

/// An image EGL makes of an ordinary texture is as good as that of a plane of a dmabuf. The texture can
/// go then.
pub(super) fn egl_image_of(texture: NonZeroU32, gl: &gl::Gles2) -> crate::gpu::EglImage {
    const EGL_GL_TEXTURE_2D: u32 = 0x30b1;
    // SAFETY: the context is current, and the texture is one of it.
    unsafe {
        let (display, context) = (egl::GetCurrentDisplay(), egl::GetCurrentContext());
        let name = texture.get() as usize as *mut std::ffi::c_void;
        let image = egl::CreateImageKHR(display, context, EGL_GL_TEXTURE_2D, name, std::ptr::null());
        assert!(!image.is_null());
        gl.DeleteTextures(1, &texture.get());
        image
    }
}

impl Fixture {
    /// A buffer that is imported when it is shown, and the images it is imported from. The picture is the
    /// way it is in memory, so it is shown upside down if the first row is said to be at the bottom.
    fn nv12_from_images(&mut self, picture: &Nv12Picture, y_inverted: bool) -> (WlBuffer, [crate::gpu::EglImage; 2]) {
        let size = picture.luma.size;
        let flags = if y_inverted { DmabufFlags::Y_INVERT } else { DmabufFlags::empty() };
        let mut dmabuf = Dmabuf::builder((size.0 as i32, size.1 as i32), Fourcc::Nv12, Modifier::Linear, flags);
        for plane in 0..2 {
            dmabuf.add_plane(File::open("/dev/null").unwrap().into(), plane, 0, size.0.next_multiple_of(2));
        }
        let dmabuf = dmabuf.build().unwrap();
        let [luma, chroma] = planes(picture, false);
        let luma = self.context.texture(gl::RED, picture.luma.size, &luma);
        let chroma = self.context.texture(gl::RG, picture.chroma.size, &chroma);
        let [luma, chroma] = [luma, chroma].map(|texture| egl_image_of(texture, &self.context.gl));
        let buffer = self.wl_buffer(dmabuf.clone());
        let images = crate::gpu::DmabufImages::Nv12 { luma, chroma };
        self.state.importer.as_mut().unwrap().register_dmabuf(buffer.id(), images, &dmabuf);
        (buffer, [luma, chroma])
    }
}

/// From what EGL made of the planes to the copy, and back to nothing. No dmabuf is needed for this.
#[test]
fn the_images_of_the_planes_are_used_and_freed() {
    let Some(mut f) = Fixture::new() else { return };
    let bound = f.context.texture(gl::RGBA, (1, 1), &[0; 4]);
    let binding = |f: &Fixture| {
        let mut bound = 0;
        // SAFETY: the context is current.
        unsafe { f.context.gl.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut bound) };
        bound as u32
    };
    for y_inverted in [false, true] {
        let picture = picture_of((7, 5), 1);
        let (buffer, _) = f.nv12_from_images(&picture, y_inverted);
        assert_eq!((f.count_textures(), f.importer().counted()), (1, (0, 35)), "counts from its creation on");
        f.attach(&buffer);
        // SAFETY: the context is current. An error that somebody else left behind is not about the import.
        unsafe {
            f.context.gl.BindTexture(gl::TEXTURE_2D, bound.get());
            f.context.gl.Enable(0xffff);
        }
        f.frame();
        assert_eq!(binding(&f), bound.get());
        // Also with an odd height: which rows share a colour goes by their place in memory.
        let orientation = ORIENTATIONS[if y_inverted { 6 } else { 0 }].2;
        f.assert_shows_nv12(&picture, Part::whole((7, 5)), orientation, (7, 5));
        assert_eq!((f.count_textures(), f.importer().counted()), (4, (70, 35)));

        f.state.buffer_destroyed(&buffer);
        f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
        f.frame();
        assert_eq!((f.count_textures(), f.importer().counted()), (1, (0, 0)));
    }
}

/// An image that is none stands in for one the driver makes no texture of.
#[test]
fn a_plane_without_a_texture_leaves_nothing_behind() {
    let Some(mut f) = Fixture::new() else { return };
    for bad in [0, 1] {
        let (buffer, mut images) = f.nv12_from_images(&picture(1), false);
        // SAFETY: nothing has used the image yet.
        unsafe { egl::DestroyImageKHR(egl::GetCurrentDisplay(), images[bad]) };
        images[bad] = std::ptr::null();
        let [luma, chroma] = images;
        let dmabuf = smithay::wayland::dmabuf::get_dmabuf(&buffer).unwrap().clone();
        let images = crate::gpu::DmabufImages::Nv12 { luma, chroma };
        f.state.importer.as_mut().unwrap().register_dmabuf(buffer.id(), images, &dmabuf);
        for _ in 0..2 {
            f.attach(&buffer);
            f.frame();
            f.assert_shows_nothing();
            assert_eq!(f.count_textures(), 0, "plane {bad}");
        }
    }
}

/// A picture that is refused has taken the place of one in shared memory, which counts no longer.
#[test]
fn shared_memory_does_not_count_for_a_refused_picture() {
    let Some(mut f) = Fixture::new() else { return };
    assert_eq!(f.state.shm_memory.of(&f.surface), 4 * 4 * 4);
    let buffer = f.nv12_buffer(&picture(1));
    f.state.set_gpu_memory_limit(3 * PIXELS * 4 - 1);
    f.attach(&buffer);
    f.frame();
    assert!(f.source().is_none() && f.state.refused.contains_key(&f.surface.id()));
    assert_eq!(f.state.shm_memory.total(), 0);
}

/// The damage of a buffer in shared memory is about what the client showed before, also if that
/// never got to the screen.
#[test]
fn shared_memory_after_a_picture_that_waited_is_converted_whole() {
    let Some(mut f) = Fixture::new() else { return };
    let nv12 = f.nv12_buffer(&picture(1));
    f.attach(&nv12);
    assert_eq!(f.state.pending_imports, [f.surface.clone()], "no frame has shown it");

    let surface = f._client.1.clone();
    let client = std::thread::spawn(move || {
        use std::os::fd::AsFd as _;
        use wayland_client::protocol::wl_shm;
        let connection = Connection::from_backend(surface.backend().upgrade().unwrap());
        let (globals, mut queue) = registry_queue_init::<Picture>(&connection).unwrap();
        let shm: wl_shm::WlShm = globals.bind(&queue.handle(), 1..=1, ()).unwrap();
        // SAFETY: plain libc calls on a file descriptor that is owned right away.
        let file = unsafe { File::from_raw_fd(libc::memfd_create(c"white".as_ptr(), libc::MFD_CLOEXEC)) };
        file.write_all_at(&[0xff; 64], 0).unwrap();
        let pool = shm.create_pool(file.as_fd(), 64, &queue.handle(), ());
        let buffer = pool.create_buffer(0, 4, 4, 16, wl_shm::Format::Argb8888, &queue.handle(), ());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, 1, 1);
        surface.commit();
        queue.roundtrip(&mut Picture).unwrap();
    });
    serve(&mut f.display, &mut f.state, client);
    f.state.refresh();
    let image = f.state.images[&f.surface.id()].1.to_rgba8_premultiplied().unwrap();
    assert!(image.as_bytes().iter().all(|byte| *byte == 0xff), "{:?}", image.as_bytes());
}

/// The program runs itself, as the message goes to its standard error.
#[test]
fn a_failure_is_told_once_and_not_for_the_other_kind() {
    const CHILD: &str = "NV12_FAILURE_TEST";
    if std::env::var_os(CHILD).is_none() {
        if Context::new().is_none() {
            return;
        }
        let name = std::thread::current().name().unwrap().to_owned();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let output = child.args([&name, "--exact", "--nocapture"]).env(CHILD, "1").output().unwrap();
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{text}");
        assert_eq!(text.matches("(NV12) is not shown").count(), 1, "{text}");
        assert_eq!(text.matches("are shown whole and the way they are").count(), 1, "{text}");
        return;
    }
    let mut f = Fixture::new().unwrap();
    f.state.importer.as_mut().unwrap().break_pass();
    for number in [1, 2] {
        let nv12 = f.nv12_buffer(&picture(number));
        f.attach(&nv12);
        f.frame();
    }
    for number in [1, 2] {
        let rgb = f.buffer(number, false);
        f.commit(|attributes, _| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(rgb.clone()));
            attributes.buffer_transform = WlTransform::_180;
        });
        f.frame();
    }
}

/// What EGL is told about the planes, and what is freed. EGL stands aside for it, which is why the test runs
/// in a process of its own: its functions are the same for all threads. No dmabuf is needed for this.
#[test]
fn each_plane_is_an_image_of_its_own() {
    use std::ffi::c_void;
    use std::sync::Mutex;
    /// Width, height, format, offset and stride, and the number of the file.
    static CREATED: Mutex<Vec<([i32; 5], u64)>> = Mutex::new(Vec::new());
    static DESTROYED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
    static REFUSED: Mutex<Option<Fourcc>> = Mutex::new(None);
    /// What OpenGL was asked to make textures of.
    static TARGETED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    /// `glEGLImageTargetTexture2DOES` for images that are none: it raises an error and makes no texture,
    /// as Mesa does. A driver may follow the pointer instead, as that of the STM32MP257F-DK, and crash.
    unsafe extern "system" fn target_texture(_: u32, image: *const c_void) {
        TARGETED.lock().unwrap().push(image as usize);
        type Enable = unsafe extern "system" fn(u32);
        let enable = egl::GetProcAddress(c"glEnable".as_ptr());
        // Zero is nothing that can be enabled.
        std::mem::transmute::<*const c_void, Enable>(enable.cast())(0);
    }

    /// Returns the number of the image, from 1 on, or nothing for the format that is refused.
    unsafe extern "system" fn create(
        _: *const c_void,
        _: *const c_void,
        _: u32,
        _: *mut c_void,
        attributes: *const i32,
    ) -> *const c_void {
        let get = |name: u32| {
            let mut at = attributes;
            while *at != egl::NONE as i32 {
                if *at == name as i32 {
                    return *at.add(1);
                }
                at = at.add(2);
            }
            panic!("{name:#x} is not told");
        };
        let mut status: libc::stat = std::mem::zeroed();
        assert_eq!(libc::fstat(get(egl::DMA_BUF_PLANE0_FD_EXT), &mut status), 0);
        let names = [
            egl::WIDTH,
            egl::HEIGHT,
            egl::LINUX_DRM_FOURCC_EXT,
            egl::DMA_BUF_PLANE0_OFFSET_EXT,
            egl::DMA_BUF_PLANE0_PITCH_EXT,
        ];
        let told = names.map(get);
        if REFUSED.lock().unwrap().is_some_and(|format| format as u32 as i32 == told[2]) {
            return std::ptr::null();
        }
        let mut created = CREATED.lock().unwrap();
        created.push((told, status.st_ino as u64));
        created.len() as *const c_void
    }

    unsafe extern "system" fn destroy(_: *const c_void, image: *const c_void) -> u32 {
        DESTROYED.lock().unwrap().push(image as usize);
        egl::TRUE
    }

    const CHILD: &str = "NV12_IMPORT_TEST";
    if std::env::var_os(CHILD).is_none() {
        let name = std::thread::current().name().unwrap().to_owned();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let output = child.args([&name, "--exact", "--nocapture"]).env(CHILD, "1").output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        return;
    }
    let Some(mut f) = Fixture::new() else { return };
    crate::egl_planes::tests::EGL_STANDS_ASIDE.set(true);
    egl::CreateImageKHR::load_with(|_| create as *const c_void);
    egl::DestroyImageKHR::load_with(|_| destroy as *const c_void);

    let files = [4096, 8192].map(crate::gpu::memory_tests::memory);
    let numbers = files.each_ref().map(|file| std::os::unix::fs::MetadataExt::ino(&file.metadata().unwrap()));
    let mut dmabuf = Dmabuf::builder((7, 5), Fourcc::Nv12, Modifier::Linear, DmabufFlags::empty());
    for (plane, (file, (offset, stride))) in (0..).zip(files.into_iter().zip([(64, 16), (256, 32)])) {
        dmabuf.add_plane(file.into(), plane, offset, stride);
    }
    let dmabuf = dmabuf.build().unwrap();
    let luma = ([7, 5, Fourcc::R8 as u32 as i32, 64, 16], numbers[0]);
    let chroma = ([4, 3, Fourcc::Gr88 as u32 as i32, 256, 32], numbers[1]);

    let images = f.importer().check_dmabuf(&dmabuf).unwrap();
    assert_eq!(std::mem::take(&mut *CREATED.lock().unwrap()), [luma, chroma]);
    assert!(DESTROYED.lock().unwrap().is_empty());
    let crate::gpu::DmabufImages::Nv12 { luma: first, chroma: second } = images else { panic!("one image") };
    assert_eq!((first as usize, second as usize), (1, 2));
    // They go with the buffer.
    let buffer = f.wl_buffer(dmabuf.clone());
    f.state.importer.as_mut().unwrap().register_dmabuf(buffer.id(), images, &dmabuf);
    f.state.buffer_destroyed(&buffer);
    f.frame();
    assert_eq!(std::mem::take(&mut *DESTROYED.lock().unwrap()), [1, 2]);

    // One without the other is of no use.
    for (format, created) in [(Fourcc::R8, vec![]), (Fourcc::Gr88, vec![luma])] {
        *REFUSED.lock().unwrap() = Some(format);
        assert!(matches!(f.importer().check_dmabuf(&dmabuf), Err(None)), "{format:?}");
        let destroyed: Vec<usize> = (1..=created.len()).collect();
        assert_eq!(std::mem::take(&mut *CREATED.lock().unwrap()), created, "{format:?}");
        assert_eq!(std::mem::take(&mut *DESTROYED.lock().unwrap()), destroyed, "{format:?}");
    }

    // They are made again if rendering ended since, and go although the buffer was destroyed long ago.
    // OpenGL makes no texture of what is no image, see `target_texture`.
    *REFUSED.lock().unwrap() = None;
    let buffer = f.wl_buffer(dmabuf.clone());
    f.state.importer.as_mut().unwrap().register_dmabuf(buffer.id(), images, &dmabuf);
    f.attach(&buffer);
    f.state.rendering_teardown();
    f.state.refresh();
    DESTROYED.lock().unwrap().clear();
    // SAFETY: the context is current, and these are its functions.
    let importer = unsafe {
        GpuImporter::new(&|name| match name.to_bytes() {
            b"glEGLImageTargetTexture2DOES" => target_texture as *const _,
            _ => egl::GetProcAddress(name.as_ptr()).cast(),
        })
    };
    f.state.importer = Some(importer.unwrap());
    f.state.look_at_lost();
    assert!(CREATED.lock().unwrap().is_empty(), "before there is a frame");
    f.frame();
    assert_eq!(std::mem::take(&mut *CREATED.lock().unwrap()), [luma, chroma]);
    assert_eq!(TARGETED.lock().unwrap().first(), Some(&1), "no texture was asked for");
    f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    f.frame();
    assert_eq!(std::mem::take(&mut *DESTROYED.lock().unwrap()), [1, 2]);
    assert_eq!(f.importer().counted(), (0, 0));
}
