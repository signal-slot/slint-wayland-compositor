//! A client that commits random buffers in shared memory, in NV12 and in RGB, to find damage that
//! does not lead to what the buffer shows.
//!
//! A sequence is a list of operations made from a seed alone, so that a seed always gives the same
//! list: commits of new buffers, of ones that are drawn into again and of none, with random sizes,
//! formats, sources, transforms and damage, one or several in a turn of the event loop. After each
//! turn, the image made with the damage has to be the one that converting all of the same buffer
//! gives, pixel by pixel.
//!
//! The client says rightly what it has drawn: of a buffer with too little damage, old pixels may be
//! shown by design. Only where size, format or transform differ from the commit before it says
//! anything or nothing, as all of the buffer has to be converted then.
//!
//! Without settings a few seeds run, always the same. For a search, set (all are numbers):
//!
//! - `RANDOM_DAMAGE_SECONDS`: how long to run, one seed after the other.
//! - `RANDOM_DAMAGE_SEED`: the first seed.
//! - `RANDOM_DAMAGE_REPLAY`: run only this seed.
//!
//! ```sh
//! RANDOM_DAMAGE_SECONDS=600 RANDOM_DAMAGE_SEED=1000 cargo test --lib random_damage -- --nocapture
//! ```
//!
//! A failure prints the seed and its operations up to the one that failed. A seed means the same
//! only as long as this file stays the same. What runs the seeds is here for `random_gpu` as well,
//! whose settings begin with `RANDOM_GPU`.

use std::cell::Cell;
use std::fmt::Debug;
use std::ops::RangeInclusive;
use std::os::unix::fs::FileExt as _;

use wayland_client::protocol::wl_region;

use super::*;

/// The seeds that run without settings.
const DEFAULT_SEEDS: RangeInclusive<u64> = 0..=39;

/// xorshift64*
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        // Neighbouring seeds are to have nothing in common, and zero would stay zero.
        Self(seed.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    pub fn below(&mut self, end: usize) -> usize {
        ((self.next() >> 32) as usize) % end
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    pub fn pick<T: Clone>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())].clone()
    }
}

/// Runs the sequences of the default seeds, or those that the environment variables beginning with
/// `name` ask for. `write` makes the operations of a seed. `play` performs them, counts those it has
/// begun and returns how many pictures it has compared.
pub fn search<Op: Debug>(
    name: &str,
    default_seeds: RangeInclusive<u64>,
    write: fn(u64) -> Vec<Op>,
    play: fn(&[Op], &Cell<usize>) -> usize,
) {
    let setting = |what: &str| -> Option<u64> {
        let value = std::env::var(format!("{name}_{what}")).ok()?;
        Some(value.parse().unwrap_or_else(|_| panic!("{name}_{what} is to be a number, not {value:?}")))
    };
    let replay = setting("REPLAY");
    let first = replay.or(setting("SEED")).unwrap_or(*default_seeds.start());
    let seconds = setting("SECONDS").filter(|_| replay.is_none());
    let began = Instant::now();
    let (mut failed, mut count, mut compared) = (Vec::new(), 0, 0);
    loop {
        let more = match seconds {
            Some(seconds) => began.elapsed() < Duration::from_secs(seconds),
            None => count < if replay.is_some() { 1 } else { default_seeds.clone().count() as u64 },
        };
        if !more {
            break;
        }
        let seed = first.wrapping_add(count);
        count += 1;
        let (ops, begun) = (write(seed), Cell::new(0));
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(&ops, &begun))) {
            Ok(pictures) => compared += pictures,
            Err(_) => {
                eprintln!("{name}: seed {seed} failed, {name}_REPLAY={seed} runs it again. Its operations until then:");
                ops[..begun.get().min(ops.len())].iter().for_each(|op| eprintln!("    {op:?}"));
                failed.push(seed);
            }
        }
    }
    eprintln!("{name}: {count} sequences, {compared} pictures compared, in {:?}", began.elapsed());
    let some = &failed[..failed.len().min(20)];
    assert!(failed.is_empty(), "{} of {count} sequences failed, those of the seeds {some:?}", failed.len());
}

/// How the pixels are in a pool.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shape {
    format: wl_shm::Format,
    width: usize,
    height: usize,
    stride: usize,
    offset: usize,
}

impl Shape {
    fn is_nv12(&self) -> bool {
        self.format == wl_shm::Format::Nv12
    }

    /// The rows of all planes, each with as many bytes as the stride.
    fn rows(&self) -> usize {
        self.height + if self.is_nv12() { self.height.div_ceil(2) } else { 0 }
    }

    /// The bytes of a row that are not padding.
    fn row(&self) -> usize {
        if self.is_nv12() {
            self.width.next_multiple_of(2)
        } else {
            self.width * 4
        }
    }
}

/// How a surface shows its buffer.
#[derive(Clone, Debug)]
struct Layout {
    shape: Shape,
    transform: WlTransform,
    scale: i32,
    /// Left, top, width and height of the source, in quarters of the surface's coordinates.
    source: Option<[usize; 4]>,
    is_opaque: bool,
}

impl Layout {
    /// The size of the surface without a source.
    fn surface(&self) -> (usize, usize) {
        let (width, height) = (self.shape.width / self.scale as usize, self.shape.height / self.scale as usize);
        // The odd ones are those by 90 and 270 degrees.
        if self.transform as u32 % 2 == 1 {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Whether all has to be converted after a commit with the other one, whatever the damage. Other
    /// sources can come to the same pixels.
    fn differs_from(&self, other: &Self) -> bool {
        let what = |layout: &Self| {
            let Shape { format, width, height, .. } = layout.shape;
            (format, width, height, layout.transform)
        };
        what(self) != what(other)
    }
}

/// What a commit attaches.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Attach {
    /// A buffer in a pool of its own.
    New,
    /// One from before that has the same shape, if there is one: the last, the one before it or so on.
    Again(usize),
    /// Nothing, so that the surface keeps what it has.
    Keep,
    /// No content.
    Remove,
}

#[derive(Clone, Debug)]
enum Op {
    Commit {
        attach: Attach,
        layout: Layout,
        /// Has all pixels drawn anew.
        redraws: bool,
        /// Where something is drawn, in pixels of the buffer.
        drawn: Vec<Rect>,
        damage: Vec<Rect>,
        /// Whether the damage is told in the coordinates of the surface.
        on_surface: bool,
        /// What the new colors are made from.
        salt: u64,
    },
    /// The compositor looks at what was committed.
    Turn,
}

fn shape(random: &mut Random) -> Shape {
    let (width, height) = match random.below(100) {
        // Those are in BT.709.
        0..=3 => (1280, 1 + random.below(4)),
        4..=5 => (1 + random.below(4), 578),
        6..=25 => (1 + random.below(8), 1 + random.below(8)),
        _ => (12 + random.below(40), 12 + random.below(40)),
    };
    let format = format(random);
    with_padding(random, Shape { format, width, height, stride: 0, offset: 0 })
}

fn format(random: &mut Random) -> wl_shm::Format {
    use wl_shm::Format::{Abgr8888, Argb8888, Nv12, Xbgr8888, Xrgb8888};
    random.pick(&[Nv12, Nv12, Nv12, Nv12, Argb8888, Xrgb8888, Abgr8888, Xbgr8888])
}

fn with_padding(random: &mut Random, shape: Shape) -> Shape {
    Shape { stride: shape.row() + random.pick(&[0, 0, 1, 4, 30]), offset: random.pick(&[0, 0, 3, 64]), ..shape }
}

/// A source that leaves out little, so that there is damage in it.
fn source(random: &mut Random, (width, height): (usize, usize)) -> [usize; 4] {
    let unit = random.pick(&[1, 4]);
    let mut part = |length: usize| {
        let units = length * 4 / unit;
        let start = random.below(units / 3 + 1);
        let left = units - start;
        (start * unit, (left - random.below(left / 3 + 1)) * unit)
    };
    let ((x, width), (y, height)) = (part(width), part(height));
    [x, y, width, height]
}

/// Another layout, which differs in one thing or in all.
fn changed(random: &mut Random, layout: &Layout) -> Layout {
    let mut layout = layout.clone();
    let mut has_source = layout.source.is_some();
    match random.below(8) {
        0 | 1 => layout.shape = shape(random),
        2 | 3 => {
            let format = format(random);
            layout.shape = with_padding(random, Shape { format, ..layout.shape });
        }
        4 => layout.shape = with_padding(random, layout.shape),
        5 => has_source = !has_source || random.chance(50),
        6 => {
            let transform = if random.chance(50) { 0 } else { random.below(8) };
            layout.transform = WlTransform::try_from(transform as u32).unwrap();
        }
        _ => layout.is_opaque = !layout.is_opaque,
    }
    let is_even = layout.shape.width.is_multiple_of(2) && layout.shape.height.is_multiple_of(2);
    layout.scale = if is_even && random.chance(25) { 2 } else { 1 };
    layout.source = has_source.then(|| source(random, layout.surface()));
    layout
}

/// Places in a buffer, at times beyond its edges.
fn rects(random: &mut Random, shape: &Shape, count: usize) -> Vec<Rect> {
    let mut span = |length: usize| match random.below(20) {
        0 => (random.below(length) as i32, i32::MAX),
        1 => (-2, 1 + random.below(5) as i32),
        2 => (random.below(length) as i32, 0),
        _ => (random.below(length) as i32, 1 + random.below(length / 5 + 1) as i32),
    };
    let rect = |_| {
        let ((x, width), (y, height)) = (span(shape.width), span(shape.height));
        (x, y, width, height)
    };
    (0..count).map(rect).collect()
}

/// The operations of a seed.
fn write(seed: u64) -> Vec<Op> {
    let random = &mut Random::new(seed);
    let first =
        Layout { shape: shape(random), transform: WlTransform::Normal, scale: 1, source: None, is_opaque: false };
    // Those of the last commits. To go back to one is what makes damage look right that is not.
    let mut layouts = vec![first];
    let (mut ops, mut has_content) = (Vec::new(), false);
    // What the pixels that were drawn last are of.
    let mut canvas = None;
    for _ in 0..30 + random.below(60) {
        let before = layouts.last().unwrap().clone();
        let layout = match random.below(100) {
            0..=14 => changed(random, &before),
            15..=29 => layouts[layouts.len().saturating_sub(1 + random.below(3))].clone(),
            _ => before.clone(),
        };
        let attach = match random.below(100) {
            0..=2 => Attach::Remove,
            3..=12 if has_content && layout.shape == before.shape => Attach::Keep,
            13..=30 => Attach::New,
            _ => Attach::Again(random.below(3)),
        };
        // Whether the client may say what it likes.
        let is_free = !has_content || layout.differs_from(&before);
        let draws = !matches!(attach, Attach::Keep | Attach::Remove);
        let pixels = Some((layout.shape.is_nv12(), layout.shape.width, layout.shape.height));
        let redraws = draws && (canvas != pixels || is_free && random.chance(50));
        if redraws {
            canvas = pixels;
        }
        let count = random.below(4);
        let drawn = if draws && !redraws { rects(random, &layout.shape, count) } else { Vec::new() };
        let mut damage = if is_free { Vec::new() } else { drawn.clone() };
        let more = if random.chance(20) { 1 + random.below(3) } else { 0 };
        damage.extend(rects(random, &layout.shape, more));
        if random.chance(5) {
            damage.push((0, 0, i32::MAX, i32::MAX));
        }
        let is_upright = layout.source.is_none() && layout.transform == WlTransform::Normal;
        let on_surface = is_upright && random.chance(25);
        has_content = attach != Attach::Remove;
        layouts.push(layout.clone());
        ops.push(Op::Commit { attach, layout, redraws, drawn, damage, on_surface, salt: random.next() });
        if random.chance(50) {
            ops.push(Op::Turn);
        }
    }
    ops.push(Op::Turn);
    ops
}

/// What the client has drawn, without padding.
#[derive(Default)]
struct Canvas {
    /// The bytes of a row, and the rows of all planes.
    row: usize,
    bytes: Vec<u8>,
}

impl Canvas {
    fn redraw(&mut self, shape: &Shape, salt: u64) {
        let mut random = Random::new(salt);
        self.row = shape.row();
        self.bytes = (0..self.row * shape.rows()).map(|_| random.next() as u8).collect();
    }

    /// Gives every pixel in these places another color. In NV12, those that have their Cb and Cr in
    /// common with one of them get another one, too.
    fn draw(&mut self, shape: &Shape, places: &[Rect], salt: u64) {
        let within = |start: i32, length: i32, end: usize| {
            let clip = |position: i32| position.clamp(0, end as i32) as usize;
            clip(start)..clip(start.saturating_add(length))
        };
        // Never by nothing.
        let mut change = |at: usize| self.bytes[at] = self.bytes[at].wrapping_add(salt as u8 | 1);
        for &(x, y, width, height) in places {
            for y in within(y, height, shape.height) {
                for x in within(x, width, shape.width) {
                    if shape.is_nv12() {
                        let pair = (shape.height + y / 2) * self.row + x / 2 * 2;
                        [y * self.row + x, pair, pair + 1].into_iter().for_each(&mut change);
                    } else {
                        (0..4).map(|byte| y * self.row + x * 4 + byte).for_each(&mut change);
                    }
                }
            }
        }
    }

    /// The bytes of a pool with a buffer of this shape.
    fn in_pool(&self, shape: &Shape) -> Vec<u8> {
        let mut pool = vec![0x5a; shape.offset + shape.stride * shape.rows()];
        for (to, from) in pool[shape.offset..].chunks_mut(shape.stride).zip(self.bytes.chunks(self.row)) {
            to[..self.row].copy_from_slice(from);
        }
        pool
    }
}

delegate_noop!(Told: ignore wl_region::WlRegion);

struct World {
    fixture: Fixture,
    /// Covers every surface.
    everything: wl_region::WlRegion,
    canvas: Canvas,
    /// Those that were not destroyed, the newest last.
    buffers: Vec<(File, wl_buffer::WlBuffer, Shape)>,
    has_content: bool,
}

impl World {
    fn new() -> Self {
        let mut fixture = Fixture::new();
        let everything = fixture.run(|client| {
            let (globals, _queue) = registry_queue_init::<Told>(&client.connection).unwrap();
            let compositor: wl_compositor::WlCompositor = globals.bind(&client.queue.handle(), 1..=1, ()).unwrap();
            let region = compositor.create_region(&client.queue.handle(), ());
            region.add(0, 0, i32::MAX, i32::MAX);
            region
        });
        Self { fixture, everything, canvas: Canvas::default(), buffers: Vec::new(), has_content: false }
    }

    fn commit(&mut self, op: &Op) {
        let Op::Commit { attach, layout, redraws, drawn, damage, on_surface, salt } = op else { unreachable!() };
        let shape = &layout.shape;
        if *redraws {
            self.canvas.redraw(shape, *salt);
        }
        self.canvas.draw(shape, drawn, *salt);

        let client = self.fixture.client.as_ref().unwrap();
        let (surface, viewport) = (&client.surface, &client.viewport);
        let same = |back: usize| {
            self.buffers.iter().rposition(|(.., other)| other == shape).map(|last| {
                let mut same = (0..=last).rev().filter(|index| self.buffers[*index].2 == *shape);
                same.nth(back).unwrap_or(last)
            })
        };
        let again = if let Attach::Again(back) = attach { same(*back) } else { None };
        match (attach, again) {
            (Attach::Keep, _) => (),
            (Attach::Remove, _) => surface.attach(None, 0, 0),
            (_, Some(index)) => {
                let (file, buffer, _) = &self.buffers[index];
                file.write_all_at(&self.canvas.in_pool(shape), 0).unwrap();
                surface.attach(Some(buffer), 0, 0);
            }
            (_, None) => {
                let bytes = self.canvas.in_pool(shape);
                let (file, pool) = client.pool("nv12-random-damage", &bytes);
                let (width, height, stride) = (shape.width as i32, shape.height as i32, shape.stride as i32);
                let qh = client.queue.handle();
                let buffer = pool.create_buffer(shape.offset as i32, width, height, stride, shape.format, &qh, ());
                pool.destroy();
                surface.attach(Some(&buffer), 0, 0);
                self.buffers.push((file, buffer, *shape));
            }
        }
        if self.buffers.len() > 6 {
            // It may be the one that is shown.
            self.buffers.remove(0).1.destroy();
        }

        surface.set_buffer_transform(layout.transform);
        surface.set_buffer_scale(layout.scale);
        surface.set_opaque_region(layout.is_opaque.then_some(&self.everything));
        match layout.source {
            Some(source) => {
                let [x, y, width, height] = source.map(|quarters| quarters as f64 / 4.0);
                viewport.set_source(x, y, width, height);
                viewport.set_destination(width.ceil() as i32, height.ceil() as i32);
            }
            None => {
                viewport.set_source(-1.0, -1.0, -1.0, -1.0);
                viewport.set_destination(-1, -1);
            }
        }
        for &(x, y, width, height) in damage {
            if *on_surface {
                let scale = layout.scale;
                let (left, top) = (x.div_euclid(scale), y.div_euclid(scale));
                let end = |start: i32, length: i32| (start.saturating_add(length) - 1).div_euclid(scale) + 1;
                surface.damage(left, top, end(x, width) - left, end(y, height) - top);
            } else {
                surface.damage_buffer(x, y, width, height);
            }
        }
        surface.commit();
        self.has_content = *attach != Attach::Remove;
        // The client does not wait for the compositor, which reads all of this now.
        client.connection.flush().unwrap();
        self.fixture.display.dispatch_clients(&mut self.fixture.state).unwrap();
    }

    /// Compares the image with one made of all of the buffer.
    fn check(&mut self) {
        let found = self.fixture.image();
        assert_eq!(found.is_some(), self.has_content, "whether there is an image");
        let Some(((width, height), found)) = found else { return };
        let (buffer, layout) = self.fixture.buffer_and_layout();
        let all = image_from_buffer(&buffer, &layout, None).unwrap().to_rgba8_premultiplied().unwrap();
        assert_eq!((width, height), (all.width(), all.height()));
        let differs = |i: &usize| found[*i] != all.as_slice()[*i];
        let wrong = (0..found.len()).filter(differs).count();
        if let Some(i) = (0..found.len()).find(differs) {
            let (x, y) = (i as u32 % width, i as u32 / width);
            let (found, expected) = (found[i], all.as_slice()[i]);
            panic!("{wrong} pixels of {width}x{height}, the first at {x},{y}: {found:?} instead of {expected:?}");
        }
    }
}

fn play(ops: &[Op], begun: &Cell<usize>) -> usize {
    let mut world = World::new();
    let mut compared = 0;
    for op in ops {
        begun.set(begun.get() + 1);
        match op {
            Op::Commit { .. } => world.commit(op),
            Op::Turn => {
                world.check();
                compared += usize::from(world.has_content);
            }
        }
    }
    assert_eq!(world.fixture.run(|client| client.error()), None);
    compared
}

#[test]
fn random_damage() {
    search("RANDOM_DAMAGE", DEFAULT_SEEDS, write, play);
}
