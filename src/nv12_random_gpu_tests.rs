//! A window with two subsurfaces that show random buffers on the GPU, in NV12 and in RGB, to find
//! pictures that are not drawn again, textures that stay and memory that is not counted.
//!
//! As in `gpu_part_tests`, whose window this uses, ordinary textures stand in for those of dmabufs,
//! and OpenGL is that of the tests of `crate::gpu_pass`: without it this is skipped like those, or
//! fails with `REQUIRE_GPU_PASS_TESTS`.
//!
//! A sequence is a list of operations made from a seed alone, so that a seed always gives the same
//! list: commits of new buffers, of ones from before and of ones that are drawn into again, with
//! random sizes, sources, transforms, scales and destinations, buffers that are destroyed, other
//! scales of the output, and a window that is minimized. Now and then the compositor comes to rest:
//! it gets frames only for as long as it asks for them. Then every surface has to show the right
//! pixels, there may be no texture that nothing needs, and what counts as memory has to be at least
//! what the textures take. That is looked at after every other frame as well.
//!
//! Without settings a few seeds run, always the same. `RANDOM_GPU_SECONDS`, `RANDOM_GPU_SEED` and
//! `RANDOM_GPU_REPLAY` work like those of `random_damage`, which are described there:
//!
//! ```sh
//! RANDOM_GPU_SECONDS=600 RANDOM_GPU_SEED=1000 cargo test --lib random_gpu -- --nocapture
//! ```
//!
//! While the window is minimized, it takes real time until its next picture. So the operations are
//! always the same for a seed, but not how often something is drawn.

use std::cell::Cell;
use std::ops::RangeInclusive;

use super::nv12_tests::planes;
use super::*;
use crate::gpu_pass::tests::Nv12Picture;
use crate::gpu_pass::Matrix;
use crate::state::nv12_shm_tests::nv12_random_damage_tests::{search, Random};

/// The seeds that run without settings.
const DEFAULT_SEEDS: RangeInclusive<u64> = 0..=19;
/// The window and its subsurfaces.
const SURFACES: usize = 3;
/// How many frames in a row the compositor may ask for without anything new.
const MAX_FRAMES: usize = 4;

/// What is in a buffer.
#[derive(Clone, Copy, Debug)]
struct Content {
    is_nv12: bool,
    size: (u32, u32),
    y_inverted: bool,
    salt: u32,
}

/// What a commit attaches. Buffers go by the order in which they were made.
#[derive(Clone, Copy, Debug)]
enum Attach {
    New(Content),
    Again(usize),
    /// A buffer that has another content since, made from this number.
    Redrawn(usize, u32),
    /// Nothing, so that the surface keeps what it has.
    Keep,
    /// No content.
    Remove,
}

/// How a surface shows its buffer.
#[derive(Clone, Copy, Debug)]
struct Shown {
    /// The index in [`ORIENTATIONS`], which is the number of the transform as well.
    transform: usize,
    scale: i32,
    /// The left, top, right and bottom edge of the source, in pixels of the upright content. The
    /// client may be off by up to a quarter of a pixel, which shows the same pixels.
    source: Option<([u32; 4], [f64; 4])>,
    destination: Option<(i32, i32)>,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Commit(usize, Attach, Shown),
    Destroy(usize),
    OutputScale(f64),
    Minimize(bool),
    /// So much that the next picture of a minimized window is due.
    TimePasses,
    /// The end of a turn of the event loop.
    Turn,
    /// Slint renders, whether it was asked to or not.
    Frame,
    Rest,
}

fn content(random: &mut Random) -> Content {
    let is_nv12 = random.chance(60);
    let mut length = || 1 + if random.chance(20) { random.below(3) } else { random.below(32) } as u32;
    let mut size = (length(), length());
    if is_nv12 && random.chance(5) {
        // Those are in BT.709.
        size = random.pick(&[(1280, 2), (1281, 1), (2, 578)]);
    }
    // With an odd height, the last row has its Cb and Cr for itself, and it is not said which row that is
    // in a picture that begins at the bottom.
    let y_inverted = random.chance(30) && !(is_nv12 && size.1 % 2 == 1);
    Content { is_nv12, size, y_inverted, salt: random.next() as u32 }
}

fn turned((width, height): (u32, u32), transform: usize) -> (u32, u32) {
    if ORIENTATIONS[transform].1 {
        (height, width)
    } else {
        (width, height)
    }
}

fn shown(random: &mut Random, size: (u32, u32)) -> Shown {
    let transform = if random.chance(50) { 0 } else { random.below(8) };
    let upright = turned(size, transform);
    let is_even = size.0.is_multiple_of(2) && size.1.is_multiple_of(2);
    let scale = if is_even && random.chance(25) { 2 } else { 1 };
    let source = random.chance(50).then(|| {
        let mut edges = |length: u32| {
            let start = random.below(length as usize) as u32;
            (start, start + 1 + random.below((length - start) as usize) as u32)
        };
        let ((left, right), (top, bottom)) = (edges(upright.0), edges(upright.1));
        let edges = [left, top, right, bottom];
        let ends = [upright.0, upright.1, upright.0, upright.1];
        let off = std::array::from_fn(|i| {
            let off = random.pick(&[0.0, 0.0, 0.25, -0.25]);
            // Not beyond the buffer.
            let is_within = (0.0..=f64::from(ends[i])).contains(&(f64::from(edges[i]) + off));
            if is_within {
                off
            } else {
                0.0
            }
        });
        (edges, off)
    });
    // One with a source that has no whole numbers needs it.
    let destination = (source.is_some() || random.chance(40)).then(|| {
        let mut length = |own: u32| match random.below(10) {
            0 => 1 + random.below(3) as i32,
            1 => 1000,
            2..=4 => own as i32,
            _ => 1 + random.below(48) as i32,
        };
        (length(upright.0), length(upright.1))
    });
    Shown { transform, scale, source, destination }
}

/// The operations of a seed.
fn write(seed: u64) -> Vec<Op> {
    let random = &mut Random::new(seed);
    let mut ops = Vec::new();
    // The size of every buffer, and whether it was destroyed.
    let mut buffers: Vec<((u32, u32), bool)> = Vec::new();
    // What each surface shows, and how.
    let mut attached: [Option<(usize, Shown)>; SURFACES] = [None; SURFACES];
    let mut is_minimized = false;
    for step in 0..30 + random.below(50) {
        let kind = if step == 0 { 0 } else { random.below(100) };
        match kind {
            0..=54 => {
                let surface = if step == 0 { 0 } else { random.below(SURFACES) };
                let before = attached[surface];
                let existing: Vec<usize> = (0..buffers.len()).filter(|index| !buffers[*index].1).collect();
                let is_elsewhere = |index: &usize| {
                    let mut others = (0..SURFACES).filter(|other| *other != surface);
                    others.any(|other| attached[other].is_some_and(|(shown, _)| shown == *index))
                };
                // Of what another surface shows, that would have to change with it.
                let redrawable: Vec<usize> = existing.iter().copied().filter(|index| !is_elsewhere(index)).collect();
                let attach = match random.below(100) {
                    // The window itself would have to be opened again.
                    0..=4 if surface != 0 => Attach::Remove,
                    5..=34 if before.is_some() => Attach::Keep,
                    35..=54 if !existing.is_empty() => Attach::Again(random.pick(&existing)),
                    55..=79 if !redrawable.is_empty() => {
                        Attach::Redrawn(random.pick(&redrawable), random.next() as u32)
                    }
                    _ => Attach::New(content(random)),
                };
                let index = match attach {
                    Attach::New(content) => {
                        buffers.push((content.size, false));
                        Some(buffers.len() - 1)
                    }
                    Attach::Again(index) | Attach::Redrawn(index, _) => Some(index),
                    Attach::Keep => before.map(|(index, _)| index),
                    Attach::Remove => None,
                };
                let size = index.map_or((1, 1), |index| buffers[index].0);
                // A video goes on in the same way, with another buffer each time.
                let same = before.filter(|(index, _)| buffers[*index].0 == size).map(|(_, shown)| shown);
                let shown = match same.filter(|_| random.chance(60)) {
                    Some(same) => same,
                    None => shown(random, size),
                };
                attached[surface] = index.map(|index| (index, shown));
                ops.push(Op::Commit(surface, attach, shown));
            }
            55..=64 => {
                let existing: Vec<usize> = (0..buffers.len()).filter(|index| !buffers[*index].1).collect();
                if !existing.is_empty() {
                    let index = random.pick(&existing);
                    buffers[index].1 = true;
                    ops.push(Op::Destroy(index));
                }
            }
            65..=71 => {
                ops.push(Op::OutputScale(random.pick(&[0.5, 1.0, 1.25, 1.5, 2.0, 3.0])));
                // Before a commit has everything drawn again.
                if random.chance(50) {
                    ops.push(Op::Rest);
                }
            }
            72..=75 => {
                is_minimized = !is_minimized;
                ops.push(Op::Minimize(is_minimized));
            }
            76..=78 => ops.push(Op::TimePasses),
            79..=84 => ops.push(Op::Turn),
            85..=89 => ops.push(Op::Frame),
            _ => ops.push(Op::Rest),
        }
    }
    // Whatever was held back comes with the window.
    ops.extend([Op::Rest, Op::Minimize(false), Op::Rest]);
    ops
}

enum Picture {
    Rgb(Pixels),
    Nv12(Nv12Picture),
}

/// Neither symmetric nor smooth, and another one for each number.
fn picture(content: &Content) -> Picture {
    let Content { is_nv12, size, salt, .. } = *content;
    let value = |x: u32, y: u32, channel: u32| {
        let mixed = (x + 8192 * y + channel * 0x0800_0000).wrapping_add(salt).wrapping_mul(0x9e37_79b1);
        (mixed ^ mixed >> 15).wrapping_mul(0x85eb_ca6b) >> 16
    };
    if !is_nv12 {
        return Picture::Rgb(Pixels::new(size, |x, y| {
            // Colors up to their alpha, as Wayland has them.
            let alpha = 60 + value(x, y, 3) % 196;
            let color = |channel| (value(x, y, channel) % (alpha + 1)) as u8;
            [color(0), color(1), color(2), alpha as u8]
        }));
    }
    let matrix = if size.0 >= 1280 || size.1 > 576 { Matrix::Bt709 } else { Matrix::Bt601 };
    // Without colors that would have to be cut off.
    let luma = |x, y| 80 + (value(x, y, 0) % 90) as u8;
    let chroma = |x, y| [1, 2].map(|channel| 100 + (value(x, y, channel) % 57) as u8);
    Picture::Nv12(Nv12Picture { matrix, ..Nv12Picture::new(size, luma, chroma) })
}

/// What is compared, which the comparisons of `gpu_part_tests` do not name when they fail.
struct Checking(String);

impl Drop for Checking {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("This was {}.", self.0);
        }
    }
}

struct Buffer {
    server: WlBuffer,
    content: Content,
    picture: Picture,
    /// One, or that of the luma and that of the chroma.
    textures: Vec<NonZeroU32>,
    is_destroyed: bool,
}

impl Buffer {
    /// The size, the format and the bytes of each texture.
    fn planes(content: &Content, picture: &Picture) -> Vec<((u32, u32), u32, Vec<u8>)> {
        match picture {
            Picture::Nv12(picture) => {
                let [luma, chroma] = planes(picture, content.y_inverted);
                vec![(picture.luma.size, gl::RED, luma), (picture.chroma.size, gl::RG, chroma)]
            }
            Picture::Rgb(picture) => {
                let mut rows: Vec<_> = picture.pixels.chunks(content.size.0 as usize).collect();
                if content.y_inverted {
                    rows.reverse();
                }
                vec![(content.size, gl::RGBA, rows.concat().into_flattened())]
            }
        }
    }
}

struct World {
    window: Window,
    surfaces: [WlSurface; SURFACES],
    buffers: Vec<Buffer>,
    /// The buffer of each surface, and how it is shown.
    attached: [Option<(usize, Shown)>; SURFACES],
    scale: f64,
}

impl World {
    fn new() -> Option<Self> {
        let mut window = Window::new()?;
        let parent = window.main.client.clone();
        let children = [(2, 1), (5, 3)].map(|(x, y)| window.subsurface(&parent, x, y).server);
        let [first, second] = children;
        let main = window.main.server.clone();
        // The buffer the window begins with is freed once it shows one of those below.
        let begin = with_renderer_surface_state(&main, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap();
        window.f.state.buffer_destroyed(&begin);
        let surfaces = [main, first, second];
        Some(Self { window, surfaces, buffers: Vec::new(), attached: [None; SURFACES], scale: 1.0 })
    }

    /// Makes a buffer, with textures as if it had been imported.
    fn make(&mut self, content: Content) -> usize {
        let f = &mut self.window.f;
        let picture = picture(&content);
        let planes = Buffer::planes(&content, &picture);
        let textures: Vec<_> =
            planes.iter().map(|(size, format, bytes)| f.context.texture(*format, *size, bytes)).collect();
        let server = if content.is_nv12 {
            f.nv12_without_textures(content.size)
        } else {
            f.buffer_without_texture_of(content.size)
        };
        let importer = f.state.importer.as_mut().unwrap();
        match textures[..] {
            [luma, chroma] => importer.add_nv12(server.id(), [luma, chroma], content.size, content.y_inverted),
            [texture] => importer.add_texture(server.id(), texture, content.size, content.y_inverted, false),
            _ => unreachable!(),
        }
        self.buffers.push(Buffer { server, content, picture, textures, is_destroyed: false });
        self.buffers.len() - 1
    }

    /// Draws into the memory of a buffer, as its client does.
    fn redraw(&mut self, index: usize, salt: u32) {
        let buffer = &mut self.buffers[index];
        buffer.content.salt = salt;
        buffer.picture = picture(&buffer.content);
        let gl = &self.window.f.context.gl;
        for (texture, (size, format, bytes)) in
            buffer.textures.iter().zip(Buffer::planes(&buffer.content, &buffer.picture))
        {
            let (width, height, data) = (size.0 as i32, size.1 as i32, bytes.as_ptr().cast());
            // SAFETY: the context is current, and there are as many bytes as the texture has.
            unsafe {
                gl.BindTexture(gl::TEXTURE_2D, texture.get());
                gl.PixelStorei(gl::UNPACK_ALIGNMENT, 1);
                gl.TexSubImage2D(gl::TEXTURE_2D, 0, 0, 0, width, height, format, gl::UNSIGNED_BYTE, data);
                gl.BindTexture(gl::TEXTURE_2D, 0);
                assert_eq!(gl.GetError(), gl::NO_ERROR);
            }
        }
    }

    fn commit(&mut self, surface: usize, attach: Attach, shown: Shown) {
        let index = match attach {
            Attach::New(content) => Some(self.make(content)),
            Attach::Again(index) => Some(index),
            Attach::Redrawn(index, salt) => {
                self.redraw(index, salt);
                Some(index)
            }
            Attach::Keep => self.attached[surface].map(|(index, _)| index),
            Attach::Remove => None,
        };
        let assignment = match attach {
            Attach::Keep => None,
            Attach::Remove => Some(BufferAssignment::Removed),
            _ => index.map(|index| BufferAssignment::NewBuffer(self.buffers[index].server.clone())),
        };
        self.attached[surface] = index.map(|index| (index, shown));
        self.window.f.commit_to(&self.surfaces[surface], |attributes, viewport| {
            attributes.buffer = assignment;
            attributes.buffer_transform = WlTransform::try_from(shown.transform as u32).unwrap();
            attributes.buffer_scale = shown.scale;
            viewport.src = shown.source.and_then(|(edges, off)| {
                let [left, top, right, bottom] =
                    std::array::from_fn(|i| (f64::from(edges[i]) + off[i]) / f64::from(shown.scale));
                source(left, top, right - left, bottom - top)
            });
            viewport.dst = shown.destination.map(Into::into);
        });
        if surface != 0 {
            // Which applies it.
            self.window.commit();
        }
    }

    fn perform(&mut self, op: &Op) -> usize {
        match *op {
            Op::Commit(surface, attach, shown) => self.commit(surface, attach, shown),
            Op::Destroy(index) => {
                self.buffers[index].is_destroyed = true;
                self.window.f.state.buffer_destroyed(&self.buffers[index].server);
            }
            Op::OutputScale(scale) => {
                self.scale = scale;
                self.window.f.state.set_output_scale(scale);
            }
            Op::Minimize(is_minimized) => {
                let id = self.window.f.state.toplevels[0].id;
                self.window.f.state.set_minimized(id, is_minimized);
            }
            Op::TimePasses => self.window.f.state.start -= WHILE_MINIMIZED,
            Op::Turn => self.window.f.state.refresh(),
            Op::Frame => self.frame(),
            Op::Rest => return self.rest(),
        }
        self.window.f.state.events.clear();
        0
    }

    /// Slint renders, as the rendering notifier has it. What asks for another frame meanwhile stays.
    fn frame(&mut self) {
        let state = &mut self.window.f.state;
        state.before_rendering();
        state.needs_redraw = false;
        state.refresh();
        self.check_memory();
        self.window.f.state.free_dead_buffers();
        self.window.f.state.refresh();
        self.check_memory();
    }

    /// What counts is at least what the textures of the copies take, and all of them exist.
    fn check_memory(&self) {
        let f = &self.window.f;
        let copies: Vec<_> = self.surfaces.iter().flat_map(|surface| f.importer().copies_of(&surface.id())).collect();
        assert!(copies.iter().all(|copy| f.exists(*copy)), "a copy is gone");
        let taken: usize = copies.iter().map(|copy| self.pixels_of(*copy)).sum();
        let (counted, _) = f.importer().counted();
        assert!(counted >= taken, "the copies take {taken} pixels, and {counted} are counted");
    }

    fn pixels_of(&self, texture: NonZeroU32) -> usize {
        let gl = &self.window.f.context.gl;
        // Which is so from OpenGL ES 3.1 on.
        assert!(gl.GetTexLevelParameteriv.is_loaded(), "OpenGL cannot tell the size of a texture");
        let (mut width, mut height) = (0, 0);
        // SAFETY: the context is current, and each call writes one number.
        unsafe {
            gl.BindTexture(gl::TEXTURE_2D, texture.get());
            gl.GetTexLevelParameteriv(gl::TEXTURE_2D, 0, gl::TEXTURE_WIDTH, &mut width);
            gl.GetTexLevelParameteriv(gl::TEXTURE_2D, 0, gl::TEXTURE_HEIGHT, &mut height);
            gl.BindTexture(gl::TEXTURE_2D, 0);
            assert_eq!(gl.GetError(), gl::NO_ERROR);
        }
        assert!(width > 0 && height > 0, "a copy without a size");
        (width * height) as usize
    }

    /// Lets the compositor have the frames it asks for, and no others. Returns how many surfaces have
    /// the right pixels then.
    fn rest(&mut self) -> usize {
        self.window.f.state.refresh();
        for _ in 0..MAX_FRAMES {
            if self.window.f.state.needs_redraw {
                self.frame();
            }
        }
        assert!(!self.window.f.state.needs_redraw, "asks for one frame after the other");
        assert!(self.window.f.state.pending_imports.is_empty(), "something waits, and no frame comes");
        assert!(self.window.f.state.refused.is_empty() && self.window.f.state.unshown.is_empty());
        self.check_memory();
        self.check_buffers();
        self.window.f.state.events.clear();
        (0..SURFACES).filter(|surface| self.check_pixels(*surface)).count()
    }

    /// The picture of a minimized window that waits until it is due.
    fn is_held(&self, surface: usize) -> bool {
        self.window.f.state.committed.0.contains(&self.surfaces[surface])
    }

    /// Nothing is left of the buffers that nothing needs anymore, nor of their copies.
    fn check_buffers(&self) {
        let f = &self.window.f;
        // Those that are attached, and what a surface shows until its next picture is due.
        let attached: Vec<ObjectId> =
            self.attached.iter().flatten().map(|(index, _)| self.buffers[*index].server.id()).collect();
        let mut needed = attached.clone();
        for surface in (0..SURFACES).filter(|surface| self.is_held(*surface)) {
            let shown = f.state.images.get(&self.surfaces[surface].id());
            needed.extend(shown.and_then(|(source, _)| source.gpu.clone()));
        }
        let (mut dead, mut textures, mut pixels, mut uncounted) = (0, 0, 0, 0);
        for (index, buffer) in self.buffers.iter().enumerate() {
            let id = buffer.server.id();
            let is_kept = !buffer.is_destroyed || needed.contains(&id);
            assert_eq!(f.importer().knows(&id), is_kept, "whether buffer {index} is kept");
            assert_eq!(f.state.dead_buffers.contains(&id), is_kept && buffer.is_destroyed, "buffer {index}");
            if is_kept {
                dead += usize::from(buffer.is_destroyed);
                textures += buffer.textures.len();
                pixels += (buffer.content.size.0 * buffer.content.size.1) as usize;
                // A destroyed buffer stops to count with the frame after which it is freed. It stays
                // for longer if a minimized window shows it until its next picture is due.
                if buffer.is_destroyed && !attached.contains(&id) {
                    uncounted += (buffer.content.size.0 * buffer.content.size.1) as usize;
                }
            }
        }
        assert_eq!(f.state.dead_buffers.len(), dead, "dead buffers");
        let (_, counted) = f.importer().counted();
        assert!((pixels - uncounted..=pixels).contains(&counted), "{counted} pixels of buffers count, of {pixels}");
        let copies: usize = self.surfaces.iter().map(|surface| f.importer().copies_of(&surface.id()).len()).sum();
        assert_eq!(f.count_textures(), textures + copies, "textures");
    }

    /// Compares what a surface shows with what its client has committed last. Returns whether there was
    /// something to compare.
    fn check_pixels(&mut self, surface: usize) -> bool {
        let is_held = self.is_held(surface);
        let f = &mut self.window.f;
        f.surface = self.surfaces[surface].clone();
        let Some((index, shown)) = self.attached[surface] else {
            assert!(f.source().is_none() && f.copies().is_empty(), "surface {surface} has no content");
            return false;
        };
        if is_held {
            let is_minimized = f.state.toplevels[0].minimized;
            assert!(is_minimized && f.source().is_some(), "surface {surface} waits for nothing");
            assert!(f.state.frames_waiting().is_some(), "nothing would have the last picture drawn");
            return false;
        }

        let buffer = &self.buffers[index];
        let (width, height) = buffer.content.size;
        let (_, _, orientation) = ORIENTATIONS[shown.transform];
        let upright = turned((width, height), shown.transform);
        let edges = shown.source.map_or([0, 0, upright.0, upright.1], |(edges, _)| edges);
        let full = (edges[2] - edges[0], edges[3] - edges[1]);
        // Two corners of the source, in the buffer.
        let corner = |x: u32, y: u32| {
            let (x, y) = (f64::from(x) / f64::from(upright.0), f64::from(y) / f64::from(upright.1));
            let (x, y) = orientation(x, y);
            ((x * f64::from(width)).round(), (y * f64::from(height)).round())
        };
        let (start, end) = (corner(edges[0], edges[1]), corner(edges[2], edges[3]));
        let part = PartOf::new(start.0.min(end.0), start.1.min(end.1), start.0.max(end.0), start.1.max(end.1));
        // No larger than on the output.
        let own = (upright.0 as i32 / shown.scale, upright.1 as i32 / shown.scale);
        let on_output = shown.destination.unwrap_or(own);
        let pixels = |length: i32| (f64::from(length) * self.scale + 0.001).round().max(1.0) as u32;
        let size = (full.0.min(pixels(on_output.0)), full.1.min(pixels(on_output.1)));
        assert!(f.source().is_some(), "surface {surface} shows nothing");
        let _checking = Checking(format!("surface {surface} with buffer {index}, {part:?} in {size:?}"));
        match &buffer.picture {
            Picture::Nv12(picture) => f.assert_shows_nv12(picture, part, orientation, size),
            Picture::Rgb(_) if shown.transform == 0 && full == (width, height) => {
                assert!(f.shows_whole(&buffer.server), "surface {surface} shows something else");
                assert!(f.copies().is_empty(), "surface {surface} needs no copy");
            }
            Picture::Rgb(picture) => f.assert_shows_part(picture, part, orientation, size),
        }
        true
    }
}

fn play(ops: &[Op], begun: &Cell<usize>) -> usize {
    let mut world = World::new().expect("there was OpenGL just now");
    ops.iter()
        .map(|op| {
            begun.set(begun.get() + 1);
            world.perform(op)
        })
        .sum()
}

#[test]
fn random_gpu() {
    if Context::new().is_none() {
        return;
    }
    search("RANDOM_GPU", DEFAULT_SEEDS, write, play);
}
