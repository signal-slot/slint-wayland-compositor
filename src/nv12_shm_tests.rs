//! Buffers in NV12 in shared memory, from the requests of a client to the pixels of the image. The
//! client is a real one on a thread of its own. Also tests when the format is
//! listed. Most tests offer dmabufs in NV12 without a GPU that could show them.

use std::fs::File;
use std::io::Write as _;
use std::os::fd::{AsFd as _, AsRawFd as _, FromRawFd as _};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

use slint::Rgba8Pixel;
use smithay::backend::allocator::{Format, Fourcc, Modifier};
use smithay::reexports::wayland_server::Display;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_output::Transform as WlTransform;
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_registry, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy as _, QueueHandle, WEnum};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

use super::tests::serve;
use super::*;
use crate::buffer::nv12_shm::{check, Factors, STAND_IN};
use crate::gpu_pass::Matrix;

/// The same with random buffers and damage. What runs its seeds is for other tests as well.
#[path = "nv12_random_damage_tests.rs"]
pub(super) mod nv12_random_damage_tests;

/// Pictures whose client says how they are to be converted.
#[path = "nv12_shm_representation_tests.rs"]
mod nv12_shm_representation_tests;

/// What the client was told.
#[derive(Default)]
struct Told {
    formats: Vec<WEnum<wl_shm::Format>>,
    released: Vec<wl_buffer::WlBuffer>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Told {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm::WlShm, ()> for Told {
    fn event(told: &mut Self, _: &wl_shm::WlShm, event: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_shm::Event::Format { format } = event {
            told.formats.push(format);
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for Told {
    fn event(
        told: &mut Self,
        buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            told.released.push(buffer.clone());
        }
    }
}

delegate_noop!(Told: ignore wl_compositor::WlCompositor);
delegate_noop!(Told: ignore wl_surface::WlSurface);
delegate_noop!(Told: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Told: ignore wp_viewporter::WpViewporter);
delegate_noop!(Told: ignore wp_viewport::WpViewport);

struct Client {
    connection: Connection,
    queue: EventQueue<Told>,
    told: Told,
    shm: wl_shm::WlShm,
    surface: wl_surface::WlSurface,
    viewport: wp_viewport::WpViewport,
}

impl Client {
    fn new(stream: UnixStream) -> Self {
        let connection = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<Told>(&connection).unwrap();
        let qh = queue.handle();
        let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 4..=4, ()).unwrap();
        let shm = globals.bind(&qh, 1..=1, ()).unwrap();
        let viewporter: wp_viewporter::WpViewporter = globals.bind(&qh, 1..=1, ()).unwrap();
        let surface = compositor.create_surface(&qh, ());
        let viewport = viewporter.get_viewport(&surface, &qh, ());
        let mut told = Told::default();
        queue.roundtrip(&mut told).unwrap();
        Self { connection, queue, told, shm, surface, viewport }
    }

    /// A file of shared memory with these bytes, and a pool of all of it.
    fn pool(&self, name: &str, bytes: &[u8]) -> (File, wl_shm_pool::WlShmPool) {
        let name = std::ffi::CString::new(name).unwrap();
        // SAFETY: plain libc calls on a file descriptor that is owned right away.
        let mut file = unsafe {
            let fd = libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0, "memfd_create failed");
            File::from_raw_fd(fd)
        };
        file.write_all(bytes).unwrap();
        let pool = self.shm.create_pool(file.as_fd(), bytes.len() as i32, &self.queue.handle(), ());
        (file, pool)
    }

    fn buffer(&self, pool: &wl_shm_pool::WlShmPool, picture: &Picture) -> wl_buffer::WlBuffer {
        let Picture { width, height, stride, offset, .. } = *picture;
        let size = (width as i32, height as i32);
        pool.create_buffer(offset as i32, size.0, size.1, stride as i32, wl_shm::Format::Nv12, &self.queue.handle(), ())
    }

    fn commit(&mut self, buffer: &wl_buffer::WlBuffer) {
        self.surface.attach(Some(buffer), 0, 0);
        self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
        self.queue.roundtrip(&mut self.told).unwrap();
    }

    /// Commits a picture and keeps nothing of it but the buffer, whose pool smithay still has.
    fn show(&mut self, name: &str, picture: &Picture) -> wl_buffer::WlBuffer {
        let (_, pool) = self.pool(name, &picture.bytes);
        let buffer = self.buffer(&pool, picture);
        pool.destroy();
        self.commit(&buffer);
        buffer
    }

    /// The formats of `wl_shm` it was told, in their order.
    fn formats(&self) -> Vec<wl_shm::Format> {
        self.told.formats.iter().map(|format| format.into_result().expect("a known format")).collect()
    }

    /// The interface and the code of the error the client is ended with, if it is.
    fn error(&mut self) -> Option<(String, u32)> {
        self.queue.roundtrip(&mut self.told).err()?;
        Some(self.protocol_error())
    }

    /// The same for one that has been sent already. Nothing is asked for: the compositor hangs up
    /// without reading it, and libwayland-client from 1.23 on may then tell of that instead. This
    /// waits for the error, for as long as [`serve`] lets it.
    fn sent_error(&mut self) -> (String, u32) {
        while self.queue.blocking_dispatch(&mut self.told).is_ok() {}
        self.protocol_error()
    }

    fn protocol_error(&self) -> (String, u32) {
        let error = self.connection.protocol_error().expect("no other error");
        (error.object_interface, error.code)
    }
}

/// A picture in NV12 as it is in a pool. Every byte of it is made up, also those between the rows.
struct Picture {
    width: usize,
    height: usize,
    stride: usize,
    offset: usize,
    bytes: Vec<u8>,
}

impl Picture {
    fn new(width: usize, height: usize, stride: usize, offset: usize) -> Self {
        let len = offset + stride * (height + height.div_ceil(2));
        // Values from 0 to 255, which is more than limited range has, in no order.
        let bytes = (0..len as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 14) as u8).collect();
        Self { width, height, stride, offset, bytes }
    }

    /// With rows that have no more bytes than they need.
    fn tight(width: usize, height: usize) -> Self {
        Self::new(width, height, width + width % 2, 0)
    }

    /// Red, green and blue of a pixel, from the standards and in floating point.
    fn rgb(&self, x: usize, y: usize) -> [f64; 3] {
        assert!(x < self.width && y < self.height);
        let luma = self.bytes[self.offset + y * self.stride + x];
        let pair = self.offset + (self.height + y / 2) * self.stride + x / 2 * 2;
        let is_high_definition = self.width >= 1280 || self.height > 576;
        reference(luma, self.bytes[pair], self.bytes[pair + 1], is_high_definition)
    }
}

/// What a pixel in limited range is in RGB, by BT.709 or BT.601.
fn reference(y: u8, cb: u8, cr: u8, is_high_definition: bool) -> [f64; 3] {
    let y = (f64::from(y) - 16.0) / 219.0;
    let (cb, cr) = ((f64::from(cb) - 128.0) / 224.0, (f64::from(cr) - 128.0) / 224.0);
    rgb_of([y, cb, cr], is_high_definition)
}

/// The same with the brightness from 0 to 1 and the two values of colour from -0.5 to 0.5.
fn rgb_of([y, cb, cr]: [f64; 3], is_high_definition: bool) -> [f64; 3] {
    let (red_share, blue_share) = if is_high_definition { (0.2126, 0.0722) } else { (0.299, 0.114) };
    let red = y + 2.0 * (1.0 - red_share) * cr;
    let blue = y + 2.0 * (1.0 - blue_share) * cb;
    let green = (y - red_share * red - blue_share * blue) / (1.0 - red_share - blue_share);
    [red, green, blue].map(|colour| (colour * 255.0).clamp(0.0, 255.0))
}

/// How far a colour may be from the one in floating point, of 255.
const TOLERANCE: f64 = 1.0;

/// Offers dmabufs in NV12, as `State::rendering_setup()` does where they can be shown.
fn offer_nv12(state: &mut State) {
    state.offer_dmabufs(None, vec![Format { code: Fourcc::Nv12, modifier: Modifier::Linear }]).unwrap();
    state.note_nv12_support(Ok(()));
}

/// A new client, and how the compositor has it.
fn connect(display: &mut Display<State>, state: &mut State) -> (Client, smithay::reexports::wayland_server::Client) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let peer = state.insert_test_client(ours, ClientState::default());
    (serve(display, state, std::thread::spawn(move || Client::new(theirs))), peer)
}

struct Fixture {
    state: State,
    display: Display<State>,
    client: Option<Client>,
    /// The client as the compositor has it.
    peer: smithay::reexports::wayland_server::Client,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        crate::tear_down(&mut self.display, &mut self.state);
    }
}

impl Fixture {
    /// A compositor that offers NV12, and a client with a surface.
    fn new() -> Self {
        Self::with(true)
    }

    fn with(nv12: bool) -> Self {
        let mut display = Display::<State>::new().unwrap();
        let mut state = State::new(display.handle());
        if nv12 {
            offer_nv12(&mut state);
        }
        let (client, peer) = connect(&mut display, &mut state);
        Self { state, display, client: Some(client), peer }
    }

    /// The formats a client is told that binds `wl_shm` now, in their order.
    fn listed(&mut self) -> Vec<wl_shm::Format> {
        connect(&mut self.display, &mut self.state).0.formats()
    }

    /// Has the client do something, and answers it meanwhile.
    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&mut Client) -> T + Send + 'static) -> T {
        let mut client = self.client.take().unwrap();
        let thread = std::thread::spawn(move || {
            let result = work(&mut client);
            (client, result)
        });
        let (client, result) = serve(&mut self.display, &mut self.state, thread);
        self.client = Some(client);
        result
    }

    /// The image of the only surface after this turn of the event loop: its size and its pixels.
    fn image(&mut self) -> Option<((u32, u32), Vec<Rgba8Pixel>)> {
        self.state.refresh();
        assert!(self.state.images.len() <= 1);
        let (_, image) = self.state.images.values().next()?;
        let pixels = image.to_rgba8_premultiplied().unwrap();
        Some(((pixels.width(), pixels.height()), pixels.as_slice().to_vec()))
    }

    /// The surface shows a picture: an image of this size, each pixel of which is the one of the
    /// picture that `at` names.
    #[track_caller]
    fn assert_shows(&mut self, picture: &Picture, size: (u32, u32), at: impl Fn(usize, usize) -> (usize, usize)) {
        let (found, pixels) = self.image().expect("an image");
        assert_eq!(found, size);
        for (i, pixel) in pixels.iter().enumerate() {
            let (x, y) = (i % size.0 as usize, i / size.0 as usize);
            let (from_x, from_y) = at(x, y);
            let expected = picture.rgb(from_x, from_y);
            let found = [pixel.r, pixel.g, pixel.b].map(f64::from);
            let off = found.iter().zip(expected).map(|(found, expected)| (found - expected).abs()).fold(0.0, f64::max);
            assert!(off <= TOLERANCE, "{x},{y} from {from_x},{from_y}: {found:?} instead of {expected:?}");
            assert_eq!(pixel.a, 255, "{x},{y}");
        }
    }

    /// Shows a picture whole and compares every pixel.
    #[track_caller]
    fn show_whole(&mut self, picture: Picture) {
        let picture = Arc::new(picture);
        let shown = picture.clone();
        self.run(move |client| client.show("nv12-shm-test", &shown));
        self.assert_shows(&picture, (picture.width as u32, picture.height as u32), |x, y| (x, y));
    }
}

/// The error a client gets that makes one buffer in a pool of `pool` bytes, with the interface of
/// the object it is about.
fn refusal(
    nv12: bool,
    format: wl_shm::Format,
    (offset, width, height, stride): (i32, i32, i32, i32),
    pool: usize,
) -> Option<(String, u32)> {
    Fixture::with(nv12).run(move |client| {
        let (_file, pool) = client.pool("nv12-shm-test", &vec![0; pool]);
        pool.create_buffer(offset, width, height, stride, format, &client.queue.handle(), ());
        client.error()
    })
}

fn invalid_stride() -> Option<(String, u32)> {
    Some(("wl_shm_pool".into(), wl_shm::Error::InvalidStride as u32))
}

fn invalid_format() -> Option<(String, u32)> {
    Some(("wl_shm_pool".into(), wl_shm::Error::InvalidFormat as u32))
}

/// Whether the process has memory of a file of this name mapped.
fn is_mapped(name: &str) -> bool {
    std::fs::read_to_string("/proc/self/maps").unwrap().contains(&format!("/memfd:{name}"))
}

#[test]
fn both_formulas_are_those_of_floating_point() {
    for (matrix, is_high_definition) in [(Matrix::Bt601, false), (Matrix::Bt709, true)] {
        let factors = Factors::of(matrix);
        let mut worst = 0.0f64;
        // Every third value and the last one, also those that limited range does not have.
        let values = || (0..=255u8).step_by(3);
        for y in values() {
            for cb in values() {
                for cr in values() {
                    let expected = reference(y, cb, cr, is_high_definition);
                    for (found, expected) in factors.rgb(y, cb, cr).into_iter().zip(expected) {
                        worst = worst.max((f64::from(found) - expected).abs());
                    }
                }
            }
        }
        assert!(worst <= TOLERANCE, "{matrix:?} is off by {worst}");
        // Black, white and the three colours at their brightest are what they are called.
        assert_eq!(factors.rgb(16, 128, 128), [0, 0, 0], "{matrix:?}");
        assert_eq!(factors.rgb(235, 128, 128), [255, 255, 255], "{matrix:?}");
        for (colour, rgb) in
            [([255.0, 0.0, 0.0], [255, 0, 0]), ([0.0, 255.0, 0.0], [0, 255, 0]), ([0.0, 0.0, 255.0], [0, 0, 255])]
        {
            let [y, cb, cr] = limited(colour, is_high_definition);
            let found = factors.rgb(y, cb, cr);
            assert!(
                found.iter().zip(rgb).all(|(found, expected): (&u8, u8)| found.abs_diff(expected) <= 2),
                "{matrix:?} {found:?}"
            );
        }
    }
}

/// Y, Cb and Cr in limited range of a colour, the other way round.
fn limited([red, green, blue]: [f64; 3], is_high_definition: bool) -> [u8; 3] {
    let (red_share, blue_share) = if is_high_definition { (0.2126, 0.0722) } else { (0.299, 0.114) };
    let y = red_share * red + (1.0 - red_share - blue_share) * green + blue_share * blue;
    let (cb, cr) = ((blue - y) / (2.0 * (1.0 - blue_share)), (red - y) / (2.0 * (1.0 - red_share)));
    [16.0 + y * 219.0 / 255.0, 128.0 + cb * 224.0 / 255.0, 128.0 + cr * 224.0 / 255.0].map(|value| value.round() as u8)
}

/// The two matrices give different colours, so the rule that chooses one shows in the pixels.
#[test]
fn the_matrices_differ() {
    let (sd, hd) = (Factors::of(Matrix::Bt601), Factors::of(Matrix::Bt709));
    assert_ne!(sd.rgb(100, 60, 200), hd.rgb(100, 60, 200));
}

/// The tables give, for every Y, Cb and Cr there is, exactly what multiplying whole numbers with 16
/// bits after the point, rounding and clamping gives: not only something close to it.
#[test]
fn the_tables_give_what_multiplying_and_clamping_gives() {
    // What Y is multiplied by, then what Cr adds to red, Cb and Cr take from green and Cb adds to
    // blue.
    for (matrix, red_cr, green_cb, green_cr, blue_cb) in
        [(Matrix::Bt601, 104_597, 25_675, 53_279, 132_201), (Matrix::Bt709, 117_489, 13_975, 34_925, 138_438)]
    {
        let factors = Factors::of(matrix);
        for cb in 0..=255u8 {
            for cr in 0..=255u8 {
                let (b, r) = (i32::from(cb) - 128, i32::from(cr) - 128);
                let colour = [red_cr * r, -(green_cb * b + green_cr * r), blue_cb * b];
                for y in 0..=255u8 {
                    let luma = 76_309 * (i32::from(y) - 16) + 32_768;
                    let expected = colour.map(|colour| ((luma + colour) >> 16).clamp(0, 255) as u8);
                    assert_eq!(factors.rgb(y, cb, cr), expected, "{matrix:?}: {y} {cb} {cr}");
                }
            }
        }
    }
}

/// Every fifth value of Y, Cb and Cr, from the first one to the last, in every combination, and by both matrices,
/// shown of a part of a picture that begins at an odd pixel and has odd sizes.
#[test]
fn a_part_of_a_picture_with_every_colour_is_shown() {
    const VALUES: usize = 52;
    let value = |index: usize| (index * 5) as u8;
    let (height, source) = (575usize, (1usize, 1usize));
    // The wider one is converted by BT.709, the other one by BT.601.
    for width in [1281, 1279] {
        let stride = width + 1;
        let (shown_width, shown_height) = (width - 2, height - 2);
        let mut bytes = vec![0; stride * (height + height.div_ceil(2))];
        let mut seen = vec![false; VALUES * VALUES * VALUES];
        for y in 0..height {
            for x in 0..width {
                // Every two by two pixels have the next Cb and Cr, and after all of them the four
                // have the next four Y.
                let block = y / 2 * width.div_ceil(2) + x / 2;
                let colour = block % (VALUES * VALUES);
                let luma = (block / (VALUES * VALUES) * 4 + y % 2 * 2 + x % 2) % VALUES;
                bytes[y * stride + x] = value(luma);
                let pair = (height + y / 2) * stride + x / 2 * 2;
                bytes[pair..pair + 2].copy_from_slice(&[value(colour / VALUES), value(colour % VALUES)]);
                if (source.0..source.0 + shown_width).contains(&x) && (source.1..source.1 + shown_height).contains(&y) {
                    seen[colour * VALUES + luma] = true;
                }
            }
        }
        assert!(seen.iter().all(|seen| *seen), "the part does not have every colour");

        let picture = Arc::new(Picture { width, height, stride, offset: 0, bytes });
        let shown = picture.clone();
        let mut fixture = Fixture::new();
        fixture.run(move |client| {
            client.viewport.set_source(source.0 as f64, source.1 as f64, shown_width as f64, shown_height as f64);
            client.show("nv12-shm-test", &shown)
        });
        fixture.assert_shows(&picture, (shown_width as u32, shown_height as u32), |x, y| (source.0 + x, source.1 + y));
    }
}

/// Rows that begin in either column of a pair of Cb and Cr and end in either, from a single pixel
/// on.
#[test]
fn a_part_of_any_width_from_any_column_is_shown() {
    let mut fixture = Fixture::new();
    let picture = Arc::new(Picture::new(9, 7, 12, 3));
    let shown = picture.clone();
    let buffer = fixture.run(move |client| client.show("nv12-shm-test", &shown));
    for left in 0..4 {
        for width in 1..=5 {
            let buffer = buffer.clone();
            fixture.run(move |client| {
                client.viewport.set_source(left as f64, 1.0, width as f64, 3.0);
                client.commit(&buffer);
            });
            fixture.assert_shows(&picture, (width as u32, 3), |x, y| (left + x, 1 + y));
        }
    }
}

#[test]
fn a_small_picture_is_shown_by_bt601() {
    Fixture::new().show_whole(Picture::tight(8, 6));
}

#[test]
fn a_wide_picture_is_shown_by_bt709() {
    Fixture::new().show_whole(Picture::tight(1280, 4));
}

#[test]
fn a_high_picture_is_shown_by_bt709() {
    Fixture::new().show_whole(Picture::tight(4, 577));
    Fixture::new().show_whole(Picture::tight(4, 576));
}

#[test]
fn pictures_of_odd_sizes_are_shown() {
    for (width, height) in [(1, 1), (1, 2), (2, 1), (5, 3), (7, 4), (6, 5), (1281, 3)] {
        Fixture::new().show_whole(Picture::tight(width, height));
    }
}

#[test]
fn a_picture_with_a_stride_larger_than_a_row_is_shown() {
    Fixture::new().show_whole(Picture::new(6, 4, 6 + 1, 0));
    Fixture::new().show_whole(Picture::new(5, 5, 64, 0));
    // Not at the beginning of the pool either.
    Fixture::new().show_whole(Picture::new(5, 5, 9, 13));
}

#[test]
fn a_source_of_a_viewport_is_shown_of_a_picture() {
    let mut fixture = Fixture::new();
    let picture = Arc::new(Picture::new(9, 7, 12, 3));
    let shown = picture.clone();
    fixture.run(move |client| {
        client.viewport.set_source(3.0, 1.0, 5.0, 4.0);
        client.show("nv12-shm-test", &shown)
    });
    // It begins in the second column of a pair of Cb and Cr, and ends in the first of one.
    fixture.assert_shows(&picture, (5, 4), |x, y| (3 + x, 1 + y));

    // Another one of the same buffer, without a new one.
    fixture.run(|client| {
        client.viewport.set_source(2.0, 3.0, 2.0, 3.0);
        client.surface.commit();
        client.queue.roundtrip(&mut client.told).unwrap();
    });
    fixture.assert_shows(&picture, (2, 3), |x, y| (2 + x, 3 + y));
}

#[test]
fn a_source_counts_in_the_scale_of_the_buffer() {
    let mut fixture = Fixture::new();
    let picture = Arc::new(Picture::tight(8, 6));
    let shown = picture.clone();
    fixture.run(move |client| {
        client.surface.set_buffer_scale(2);
        client.viewport.set_source(1.0, 0.5, 2.0, 2.0);
        client.show("nv12-shm-test", &shown)
    });
    fixture.assert_shows(&picture, (4, 4), |x, y| (2 + x, 1 + y));
}

#[test]
fn a_turned_picture_is_shown_upright() {
    // (width, height) of the picture, then where a pixel of the image of w by h is in it.
    type At = fn((usize, usize), (usize, usize)) -> (usize, usize);
    let cases: [(WlTransform, bool, At); 4] = [
        (WlTransform::_90, true, |(_, height), (x, y)| (y, height - 1 - x)),
        (WlTransform::_180, false, |(width, height), (x, y)| (width - 1 - x, height - 1 - y)),
        (WlTransform::_270, true, |(width, _), (x, y)| (width - 1 - y, x)),
        (WlTransform::Flipped90, true, |_, (x, y)| (y, x)),
    ];
    for (transform, turned, at) in cases {
        let mut fixture = Fixture::new();
        let picture = Arc::new(Picture::new(7, 5, 10, 1));
        let shown = picture.clone();
        fixture.run(move |client| {
            client.surface.set_buffer_transform(transform);
            client.show("nv12-shm-test", &shown)
        });
        let size = if turned { (5, 7) } else { (7, 5) };
        fixture.assert_shows(&picture, size, |x, y| at((7, 5), (x, y)));
    }
}

#[test]
fn a_source_of_a_turned_picture_is_shown() {
    let mut fixture = Fixture::new();
    let picture = Arc::new(Picture::tight(6, 4));
    let shown = picture.clone();
    fixture.run(move |client| {
        client.surface.set_buffer_transform(WlTransform::_90);
        // Of a surface of 4 by 6.
        client.viewport.set_source(1.0, 2.0, 2.0, 3.0);
        client.show("nv12-shm-test", &shown)
    });
    fixture.assert_shows(&picture, (2, 3), |x, y| (2 + y, 2 - x));
}

#[test]
fn a_buffer_is_drawn_into_again() {
    let mut fixture = Fixture::new();
    let first = Picture::tight(6, 4);
    let mut second = Picture::tight(6, 4);
    second.bytes.iter_mut().for_each(|byte| *byte = byte.wrapping_mul(7).wrapping_add(90));
    let (first, second) = (Arc::new(first), Arc::new(second));
    let (shown, next) = (first.clone(), second.clone());
    let (mut file, buffer) = fixture.run(move |client| {
        let (file, pool) = client.pool("nv12-shm-test", &shown.bytes);
        let buffer = client.buffer(&pool, &shown);
        client.commit(&buffer);
        (file, buffer)
    });
    fixture.assert_shows(&first, (6, 4), |x, y| (x, y));

    fixture.run(move |client| {
        use std::os::unix::fs::FileExt as _;
        file.write_all_at(&next.bytes, 0).unwrap();
        file.flush().unwrap();
        client.commit(&buffer);
    });
    fixture.assert_shows(&second, (6, 4), |x, y| (x, y));
}

/// A place and a size in pixels of a buffer.
type Rect = (i32, i32, i32, i32);

/// Damage at odd and even columns and rows, single pixels, up to the last column and row, beyond
/// them, in part before the buffer, and nothing at all.
const DAMAGE: [&[Rect]; 9] = [
    &[(5, 3, 1, 1)],
    &[(4, 6, 2, 2)],
    &[(7, 5, 3, 1), (2, 9, 1, 3)],
    &[(0, 0, 1, 1)],
    &[(20, 12, 1, 1)],
    &[(19, 11, i32::MAX, i32::MAX)],
    &[(-3, -3, 4, 6)],
    &[(9, 9, 0, 4)],
    &[(3, 3, 1, 1), (4, 4, 1, 1), (11, 7, 4, 3)],
];

impl Client {
    /// Commits a buffer with damage in its pixels.
    fn commit_damage(&mut self, buffer: &wl_buffer::WlBuffer, damage: &[Rect]) {
        self.surface.attach(Some(buffer), 0, 0);
        for &(x, y, width, height) in damage {
            self.surface.damage_buffer(x, y, width, height);
        }
        self.surface.commit();
        self.queue.roundtrip(&mut self.told).unwrap();
    }
}

impl Fixture {
    /// The buffer the only surface shows, and its layout.
    fn buffer_and_layout(&self) -> (WlBuffer, ShmLayout) {
        let surface = self.state.images.keys().next().unwrap().clone();
        let surface = WlSurface::from_id(&self.display.handle(), surface).unwrap();
        with_states(&surface, |states| {
            let data = states.data_map.get::<RendererSurfaceStateUserData>().unwrap().lock().unwrap();
            (WlBuffer::clone(data.buffer().unwrap()), shm_layout(states, &data).unwrap())
        })
    }
}

/// A client that draws into two buffers in turn and says what it changed gets the same image as from
/// converting all of the last one, to the bit.
#[test]
fn damage_gives_what_converting_everything_gives() {
    // The sizes, and the sources of a viewport.
    let whole = |width, height| (0, 0, width, height);
    let cases = [
        ((21, 13), whole(21, 13)),
        ((22, 14), whole(22, 14)),
        ((21, 13), (3, 1, 17, 11)),
        ((21, 13), (1, 3, 20, 10)),
        ((22, 13), (4, 2, 15, 9)),
    ];
    for ((width, height), source) in cases {
        let mut fixture = Fixture::new();
        let mut picture = Picture::new(width, height, 26, 3);
        let shown = Picture::new(width, height, 26, 3);
        let buffers = fixture.run(move |client| {
            let (x, y, width, height) = source;
            client.viewport.set_source(x as f64, y as f64, width as f64, height as f64);
            let buffers = [0, 1].map(|_| {
                let (file, pool) = client.pool("nv12-shm-test", &shown.bytes);
                (Arc::new(file), client.buffer(&pool, &shown))
            });
            client.commit(&buffers[1].1);
            buffers
        });
        assert!(fixture.image().is_some());

        for turn in 0..3 * DAMAGE.len() {
            let damage = DAMAGE[turn % DAMAGE.len()];
            // Y of what is damaged, and Cb and Cr of every pair that has a pixel of it.
            for y in 0..height {
                for x in 0..width {
                    let is_damaged = damage.iter().any(|&(left, top, width, height)| {
                        let (x, y) = (x as i64 - i64::from(left), y as i64 - i64::from(top));
                        (0..i64::from(width)).contains(&x) && (0..i64::from(height)).contains(&y)
                    });
                    if is_damaged {
                        let pair = picture.offset + (height + y / 2) * picture.stride + x / 2 * 2;
                        for at in [picture.offset + y * picture.stride + x, pair, pair + 1] {
                            picture.bytes[at] = picture.bytes[at].wrapping_add(83);
                        }
                    }
                }
            }
            let (file, buffer) = buffers[turn % 2].clone();
            let bytes = picture.bytes.clone();
            fixture.run(move |client| {
                std::os::unix::fs::FileExt::write_all_at(&*file, &bytes, 0).unwrap();
                client.commit_damage(&buffer, damage);
            });
            // Now and then two commits are looked at as one.
            if turn % 4 == 2 {
                continue;
            }
            let (left, top, shown_width, shown_height) = source;
            fixture.assert_shows(&picture, (shown_width as u32, shown_height as u32), |x, y| (left + x, top + y));
            let (_, found) = fixture.image().unwrap();
            let (buffer, layout) = fixture.buffer_and_layout();
            let all = image_from_buffer(&buffer, &layout, None).unwrap().to_rgba8_premultiplied().unwrap();
            assert_eq!(found, all.as_slice(), "{width}x{height}, {source:?}, turn {turn}");
        }
    }
}

/// Shows a source of one picture, then of another with only this damage. The pixels in `converted`,
/// from a column and a row up to others, in the buffer, have to be those of the second one, and all
/// others those of the first.
#[track_caller]
fn assert_converted(damage: &'static [Rect], source: (usize, usize, usize, usize), converted: [usize; 4]) {
    let mut fixture = Fixture::new();
    let first = Arc::new(Picture::new(21, 13, 26, 3));
    let mut second = Picture::new(21, 13, 26, 3);
    // Every pixel gets another colour, which is checked below.
    second.bytes.iter_mut().for_each(|byte| *byte = byte.wrapping_add(128));
    let second = Arc::new(second);
    let (shown, next) = (first.clone(), second.clone());
    let (left, top, width, height) = source;
    fixture.run(move |client| {
        client.viewport.set_source(left as f64, top as f64, width as f64, height as f64);
        client.show("nv12-shm-test", &shown)
    });
    let (_, before) = fixture.image().unwrap();
    fixture.run(move |client| {
        let (_, pool) = client.pool("nv12-shm-test", &next.bytes);
        let buffer = client.buffer(&pool, &next);
        client.commit_damage(&buffer, damage);
    });
    let (_, after) = fixture.image().unwrap();
    let (buffer, layout) = fixture.buffer_and_layout();
    let all = image_from_buffer(&buffer, &layout, None).unwrap().to_rgba8_premultiplied().unwrap();
    let [from_x, from_y, to_x, to_y] = converted;
    for (i, pixel) in after.iter().enumerate() {
        let (x, y) = (left + i % width, top + i / width);
        assert_ne!(before[i], all.as_slice()[i], "{x},{y} tells nothing");
        let is_converted = (from_x..to_x).contains(&x) && (from_y..to_y).contains(&y);
        let expected = if is_converted { all.as_slice()[i] } else { before[i] };
        assert_eq!(*pixel, expected, "{x},{y} with damage {damage:?} of {source:?}");
    }
}

#[test]
fn only_the_pairs_that_are_damaged_are_converted() {
    let whole = (0, 0, 21, 13);
    assert_converted(&[(5, 3, 1, 1)], whole, [4, 2, 6, 4]);
    assert_converted(&[(4, 2, 2, 2)], whole, [4, 2, 6, 4]);
    assert_converted(&[(5, 3, 2, 2)], whole, [4, 2, 8, 6]);
    // The last column and row have no others with them.
    assert_converted(&[(20, 12, 1, 1)], whole, [20, 12, 21, 13]);
    assert_converted(&[(19, 11, i32::MAX, i32::MAX)], whole, [18, 10, 21, 13]);
    assert_converted(&[(7, 7, 0, 3)], whole, [0; 4]);
    // The pairs are those of the buffer, also where a source begins or ends within one.
    let part = (3, 1, 15, 11);
    assert_converted(&[(5, 4, 1, 1)], part, [4, 4, 6, 6]);
    assert_converted(&[(3, 1, 1, 1)], part, [3, 1, 4, 2]);
    assert_converted(&[(2, 0, 1, 1)], part, [3, 1, 4, 2]);
    assert_converted(&[(17, 11, 1, 1)], part, [16, 10, 18, 12]);
    assert_converted(&[(0, 0, 2, 13)], part, [0; 4]);
}

#[test]
fn a_picture_counts_towards_the_memory_limit() {
    let mut fixture = Fixture::new();
    fixture.state.set_shm_memory_limit(8 * 6 * 4 - 1);
    fixture.run(|client| client.show("nv12-shm-test", &Picture::tight(8, 6)));
    assert!(fixture.image().is_none());
    assert_eq!(fixture.state.refused.len(), 1);
    assert_eq!(fixture.state.shm_memory.total(), 0);

    fixture.state.set_shm_memory_limit(8 * 6 * 4);
    assert!(fixture.image().is_some());
    assert!(fixture.state.refused.is_empty());
    assert_eq!(fixture.state.shm_memory.total(), 8 * 6 * 4);
}

#[test]
fn a_picture_that_is_too_large_is_not_shown() {
    let mut fixture = Fixture::new();
    let width = crate::buffer::MAX_DIMENSION + 2;
    fixture.run(move |client| client.show("nv12-shm-test", &Picture::tight(width, 2)));
    assert!(fixture.image().is_none());
    assert_eq!(fixture.state.refused.len(), 1);
    // The client is still there.
    assert_eq!(fixture.run(|client| client.error()), None);
}

#[test]
fn exactly_enough_memory_is_taken_and_one_byte_less_is_not() {
    // (offset, width, height, stride), and the bytes of both planes.
    for (buffer, planes) in [
        ((0, 8, 6, 8), 8 * 9),
        ((0, 7, 5, 8), 8 * 8),
        ((5, 7, 5, 11), 11 * 8),
        ((64, 1, 1, 2), 2 * 2),
        ((0, 1280, 720, 1280), 1280 * 1080),
    ] {
        let enough = buffer.0 as usize + planes;
        assert_eq!(check(buffer.0, buffer.1, buffer.2, buffer.3, enough), Ok(()), "{buffer:?}");
        assert!(check(buffer.0, buffer.1, buffer.2, buffer.3, enough - 1).is_err(), "{buffer:?}");
        assert_eq!(refusal(true, wl_shm::Format::Nv12, buffer, enough), None, "{buffer:?}");
        assert_eq!(refusal(true, wl_shm::Format::Nv12, buffer, enough - 1), invalid_stride(), "{buffer:?}");
        // Enough for the plane Y alone, which is all that smithay looks at.
        let luma = (buffer.0 + buffer.2 * buffer.3) as usize;
        assert_eq!(refusal(true, wl_shm::Format::Nv12, buffer, luma), invalid_stride(), "{buffer:?}");
    }
}

#[test]
fn a_pool_that_has_grown_is_enough() {
    let error = Fixture::new().run(|client| {
        let (file, pool) = client.pool("nv12-shm-test", &[0; 8 * 9 - 1]);
        file.set_len(8 * 9).unwrap();
        pool.resize(8 * 9);
        pool.create_buffer(0, 8, 6, 8, wl_shm::Format::Nv12, &client.queue.handle(), ());
        client.error()
    });
    assert_eq!(error, None);
}

#[test]
fn a_stride_that_is_too_small_is_refused() {
    const POOL: usize = 4096;
    // The width, rounded up to an even number, is the least.
    for (width, stride) in [(8, 7), (8, 0), (8, -8), (7, 7), (1, 1), (8, i32::MIN)] {
        assert!(check(0, width, 6, stride, POOL).is_err(), "{width} {stride}");
        let found = refusal(true, wl_shm::Format::Nv12, (0, width, 6, stride), POOL);
        assert_eq!(found, invalid_stride(), "{width} {stride}");
    }
    assert_eq!(refusal(true, wl_shm::Format::Nv12, (0, 7, 6, 8), POOL), None);
}

#[test]
fn sizes_that_make_no_buffer_are_refused() {
    const POOL: usize = 4096;
    for buffer in [(-1, 8, 6, 8), (i32::MIN, 8, 6, 8), (0, 0, 6, 8), (0, 8, 0, 8), (0, -8, 6, 8), (0, 8, -6, 8)] {
        assert!(check(buffer.0, buffer.1, buffer.2, buffer.3, POOL).is_err(), "{buffer:?}");
        assert_eq!(refusal(true, wl_shm::Format::Nv12, buffer, POOL), invalid_stride(), "{buffer:?}");
    }
}

#[test]
fn sums_that_overflow_are_refused() {
    const POOL: usize = 4096;
    const MAX: i32 = i32::MAX;
    for buffer in [
        (0, 8, MAX, 8),
        (0, 8, MAX, MAX),
        (0, MAX, MAX, MAX),
        (0, MAX - 1, 2, MAX),
        (MAX, 8, 6, 8),
        (MAX, MAX, MAX, MAX),
        // The plane Y fits an i32 with its offset, and both planes do not.
        (0, 2, MAX / 2 / 3 * 2, 3),
        (MAX - 4096, 8, 341, 8),
        // The rows fit a u32, and both planes together do not.
        (0, 2, 1 << 30, 3),
    ] {
        for pool in [POOL, usize::MAX] {
            let found = check(buffer.0, buffer.1, buffer.2, buffer.3, pool);
            // All of them are more than a pool can have, which an i32 says.
            assert!(found.is_err() || pool > MAX as usize, "{buffer:?}");
        }
        assert_eq!(refusal(true, wl_shm::Format::Nv12, buffer, POOL), invalid_stride(), "{buffer:?}");
    }
}

/// As before there was any of this: smithay refuses it for its stride.
#[test]
fn nv12_is_refused_where_it_was_never_offered() {
    assert_eq!(refusal(false, wl_shm::Format::Nv12, (0, 8, 6, 8), 4096), invalid_stride());
    assert_eq!(refusal(false, wl_shm::Format::Nv12, (0, 8, 6, 32), 4096), invalid_stride());
}

#[test]
fn no_client_makes_a_buffer_in_the_format_that_stands_in() {
    assert_eq!(wl_shm::Format::R8 as u32, STAND_IN as u32);
    for nv12 in [false, true] {
        assert_eq!(refusal(nv12, wl_shm::Format::R8, (0, 8, 6, 8), 4096), invalid_format());
    }
    // Other formats that are not listed are refused as before.
    assert_eq!(refusal(true, wl_shm::Format::Nv21, (0, 8, 6, 8), 4096), invalid_stride());
    assert_eq!(refusal(true, wl_shm::Format::Rgb565, (0, 8, 6, 16), 4096), invalid_format());
    assert_eq!(refusal(true, wl_shm::Format::Xrgb8888, (0, 8, 6, 32), 4096), None);
}

/// What clients are told with and without NV12. The format that stands in for it is never there.
fn formats(nv12: bool) -> Vec<wl_shm::Format> {
    use wl_shm::Format::{Abgr8888, Argb8888, Nv12, Xbgr8888, Xrgb8888};
    let mut formats = vec![Argb8888, Xrgb8888, Abgr8888, Xbgr8888];
    formats.extend(nv12.then_some(Nv12));
    assert!(!formats.contains(&wl_shm::Format::R8));
    formats
}

#[test]
fn nv12_is_listed_while_dmabufs_in_it_are_offered() {
    let mut fixture = Fixture::with(false);
    assert_eq!(fixture.client.as_ref().unwrap().formats(), formats(false));
    // Dmabufs in RGB alone change nothing.
    let rgb = Format { code: Fourcc::Xrgb8888, modifier: Modifier::Linear };
    fixture.state.offer_dmabufs(None, vec![rgb]).unwrap();
    fixture.state.note_nv12_support(Err("no NV12".into()));
    assert_eq!(fixture.listed(), formats(false));
    assert!(!fixture.state.nv12_in_shm);

    // Twice, as when a compositor is bound to one window after another.
    for _ in 0..2 {
        fixture.state.rendering_teardown();
        assert_eq!(fixture.listed(), formats(false));
        offer_nv12(&mut fixture.state);
        assert_eq!(fixture.listed(), formats(true));
    }
    fixture.state.rendering_teardown();
    assert_eq!(fixture.listed(), formats(false));

    // Who was there before is not told later.
    let told = fixture.run(|client| {
        client.queue.roundtrip(&mut client.told).unwrap();
        client.formats()
    });
    assert_eq!(told, formats(false));
}

/// With what the OpenGL ES context of the machine can do, which is NV12 only where dmabufs can be
/// made and imported.
#[test]
fn the_list_follows_what_rendering_offers() {
    use smithay::backend::egl::ffi::egl;
    let Some(_context) = crate::gpu_pass::tests::Context::new() else { return };
    let mut fixture = Fixture::with(false);
    // SAFETY: the context is current, and these are its functions.
    unsafe { fixture.state.rendering_setup(&|name| egl::GetProcAddress(name.as_ptr()).cast()) };
    let offered = fixture.state.nv12_in_dmabufs.clone();
    println!("NV12 in dmabufs: {offered:?}");
    assert_eq!(fixture.state.nv12_in_shm, offered.is_ok());
    assert_eq!(fixture.listed(), formats(offered.is_ok()));
    fixture.state.rendering_teardown();
    assert_eq!(fixture.listed(), formats(false));
}

#[test]
fn a_client_that_was_told_of_nv12_may_use_it_when_the_dmabufs_are_gone() {
    let mut fixture = Fixture::new();
    assert_eq!(fixture.client.as_ref().unwrap().formats(), formats(true));
    fixture.show_whole(Picture::tight(8, 6));
    fixture.state.rendering_teardown();
    assert!(fixture.state.dmabuf_global.is_none() && fixture.state.nv12_in_dmabufs.is_err());
    // A new pool and a new buffer, which are shown.
    fixture.show_whole(Picture::tight(6, 4));
    assert_eq!(fixture.run(|client| client.error()), None);
}

#[test]
fn a_buffer_is_released_when_another_one_is_shown() {
    let mut fixture = Fixture::new();
    let first = fixture.run(|client| client.show("nv12-shm-test", &Picture::tight(8, 6)));
    assert!(fixture.image().is_some());
    assert!(fixture.run(|client| {
        client.queue.roundtrip(&mut client.told).unwrap();
        client.told.released.is_empty()
    }));

    let picture = Arc::new(Picture::tight(6, 4));
    let shown = picture.clone();
    let released = fixture.run(move |client| {
        client.show("nv12-shm-test", &shown);
        client.queue.roundtrip(&mut client.told).unwrap();
        client.told.released.clone()
    });
    assert_eq!(released, [first]);
    fixture.assert_shows(&picture, (6, 4), |x, y| (x, y));
}

#[test]
fn the_pool_stays_while_its_buffer_is_shown_and_no_longer() {
    const NAME: &str = "nv12-shm-pool-that-stays";
    let mut fixture = Fixture::new();
    let picture = Arc::new(Picture::tight(8, 6));
    let shown = picture.clone();
    // The client keeps nothing of it: neither the file nor the pool nor the buffer.
    fixture.run(move |client| {
        client.show(NAME, &shown).destroy();
        client.queue.roundtrip(&mut client.told).unwrap();
    });
    assert!(is_mapped(NAME));
    // It is read only now.
    fixture.assert_shows(&picture, (8, 6), |x, y| (x, y));
    assert!(is_mapped(NAME));

    fixture.run(|client| {
        client.surface.attach(None, 0, 0);
        client.surface.commit();
        client.queue.roundtrip(&mut client.told).unwrap();
    });
    assert!(fixture.image().is_none());
    // smithay unmaps on a thread of its own.
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_mapped(NAME) {
        assert!(Instant::now() < deadline, "the pool is still mapped");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_file_that_is_cut_short_ends_its_client() {
    let mut fixture = Fixture::new();
    let _file = fixture.run(|client| {
        let picture = Picture::tight(64, 64);
        let (file, pool) = client.pool("nv12-shm-test", &picture.bytes);
        let buffer = client.buffer(&pool, &picture);
        client.commit(&buffer);
        // Before anything of it was read.
        file.set_len(0).unwrap();
        file
    });
    assert!(fixture.image().is_none());
    let error = fixture.run(Client::sent_error);
    assert_eq!(error, ("wl_buffer".into(), wl_shm::Error::InvalidFd as u32));
}

/// The same with a file that only lacks the end of the second plane.
#[test]
fn a_file_without_its_last_page_ends_its_client() {
    let mut fixture = Fixture::new();
    let _file = fixture.run(|client| {
        let picture = Picture::tight(128, 128);
        let (file, pool) = client.pool("nv12-shm-test", &picture.bytes);
        let buffer = client.buffer(&pool, &picture);
        client.commit(&buffer);
        // Four pages of Y and one of the two of Cb and Cr.
        file.set_len(5 * 4096).unwrap();
        file
    });
    assert!(fixture.image().is_none());
    let error = fixture.run(Client::sent_error);
    assert_eq!(error, ("wl_buffer".into(), wl_shm::Error::InvalidFd as u32));
}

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

/// The end of the last Cb and Cr of a picture, without the padding after them.
fn end_of_colours(picture: &Picture) -> usize {
    let Picture { width, height, stride, offset, .. } = *picture;
    offset + (height + height.div_ceil(2) - 1) * stride + width + width % 2
}

/// A surface with a picture in a pool whose file has only `len` bytes. Nothing was read of it yet.
fn with_short_file(
    (width, height, stride, offset): (usize, usize, usize, usize),
    len: usize,
    limit: usize,
    show: impl FnOnce(&Client) + Send + 'static,
) -> Fixture {
    let mut fixture = Fixture::new();
    fixture.state.set_shm_memory_limit(limit);
    fixture.run(move |client| {
        let picture = Picture::new(width, height, stride, offset);
        let (file, pool) = client.pool("nv12-shm-test", &picture.bytes);
        file.set_len(len as u64).unwrap();
        let buffer = client.buffer(&pool, &picture);
        show(client);
        client.commit(&buffer);
    });
    fixture
}

/// Whether there is room for the picture must not decide about its client.
#[test]
fn a_file_without_the_last_padding_is_enough() {
    // Two rows of Y and one of Cb and Cr in 24576 bytes, of which the file has 16386.
    let picture = (2, 2, 8192, 0);
    assert_eq!(end_of_colours(&Picture::new(2, 2, 8192, 0)), 16386);
    let mut fixture = with_short_file(picture, 16386, 0, |_| ());
    assert!(fixture.image().is_none());
    assert_eq!(fixture.state.refused.len(), 1);
    assert_eq!(fixture.run(|client| client.error()), None);
    // It is shown once there is room.
    fixture.state.set_shm_memory_limit(1 << 20);
    fixture.assert_shows(&Picture::new(2, 2, 8192, 0), (2, 2), |x, y| (x, y));
    assert_eq!(fixture.run(|client| client.error()), None);

    let mut fixture = with_short_file(picture, 16386, 1 << 20, |_| ());
    fixture.assert_shows(&Picture::new(2, 2, 8192, 0), (2, 2), |x, y| (x, y));
    assert_eq!(fixture.run(|client| client.error()), None);
}

/// However a picture is cropped and turned, nothing is read after its last Cb and Cr.
#[test]
fn the_last_padding_is_never_read() {
    for (width, height) in [(1, 1), (2, 2), (3, 3), (5, 4)] {
        let picture = (width, height, 8192, 0);
        let whole = Picture::new(width, height, 8192, 0);
        let (len, enough) = (whole.bytes.len(), end_of_colours(&whole));
        for transform in TRANSFORMS {
            // All of it, and its last pixel.
            for is_cropped in [false, true] {
                let show = move |client: &Client| {
                    // The last pixel is at the corner of the surface that the transform puts it at.
                    let (across, down) = match transform {
                        WlTransform::Normal | WlTransform::Flipped90 => (true, true),
                        WlTransform::_270 | WlTransform::Flipped180 => (true, false),
                        WlTransform::_180 | WlTransform::Flipped270 => (false, false),
                        _ => (false, true),
                    };
                    let is_turned = matches!(
                        transform,
                        WlTransform::_90 | WlTransform::_270 | WlTransform::Flipped90 | WlTransform::Flipped270
                    );
                    let (right, bottom) = if is_turned { (height - 1, width - 1) } else { (width - 1, height - 1) };
                    client.surface.set_buffer_transform(transform);
                    if is_cropped {
                        let at = |is_last: bool, last: usize| if is_last { last as f64 } else { 0.0 };
                        client.viewport.set_source(at(across, right), at(down, bottom), 1.0, 1.0);
                    }
                };
                let expected = with_short_file(picture, len, 1 << 20, show).image();
                let mut fixture = with_short_file(picture, enough, 1 << 20, show);
                let found = fixture.image();
                assert!(found.is_some() && found == expected, "{width}x{height} {transform:?} {is_cropped}");
                if is_cropped {
                    fixture.assert_shows(&whole, (1, 1), |_, _| (width - 1, height - 1));
                }
                assert_eq!(fixture.run(|client| client.error()), None);
            }
        }
    }
}

/// A file that lacks the last Cb and Cr themselves, which are the first of a page here.
#[test]
fn a_file_without_the_last_colours_ends_its_client() {
    for (width, height) in [(1, 1), (2, 2), (5, 3)] {
        let offset = 4096 + 2 - (width + width % 2);
        let picture = (width, height, 8192, offset);
        let end = end_of_colours(&Picture::new(width, height, 8192, offset));
        assert_eq!((end - 2) % 4096, 0);
        for limit in [0, 1 << 20] {
            let mut fixture = with_short_file(picture, end - 2, limit, |_| ());
            assert!(fixture.image().is_none());
            let error = fixture.run(Client::sent_error);
            assert_eq!(error, ("wl_buffer".into(), wl_shm::Error::InvalidFd as u32), "{width}x{height} {limit}");
        }
    }
}

/// A pool of a picture whose file can no longer be mapped for writing, and the buffer of the
/// picture: `wl_shm_pool.resize` of it fails. smithay 0.7.0 unmaps a pool before it maps it anew
/// for that request, and is then left with no memory at all, a null pointer and a length of zero.
fn pool_that_cannot_grow(
    client: &mut Client,
    picture: &Picture,
) -> (File, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer) {
    // SAFETY: plain libc calls on a file descriptor that is owned right away.
    let mut file = unsafe {
        let fd = libc::memfd_create(c"nv12-shm-sealed".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
        assert!(fd >= 0, "memfd_create failed");
        File::from_raw_fd(fd)
    };
    file.write_all(&picture.bytes).unwrap();
    // Room to grow into, so that only the seal is in the way.
    file.set_len(2 * picture.bytes.len() as u64).unwrap();
    let pool = client.shm.create_pool(file.as_fd(), picture.bytes.len() as i32, &client.queue.handle(), ());
    let buffer = client.buffer(&pool, picture);
    // The compositor has its mapping after this, which the seal leaves alone.
    client.queue.roundtrip(&mut client.told).unwrap();
    // SAFETY: a plain libc call on a file descriptor that is open.
    let sealed = unsafe { libc::fcntl(file.as_fd().as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_FUTURE_WRITE) };
    assert_eq!(sealed, 0, "F_SEAL_FUTURE_WRITE: {}", std::io::Error::last_os_error());
    (file, pool, buffer)
}

#[test]
fn a_pool_that_cannot_be_mapped_again_shows_nothing() {
    let mut fixture = Fixture::new();
    let _file = fixture.run(|client| {
        let picture = Picture::tight(64, 64);
        let (file, pool, buffer) = pool_that_cannot_grow(client, &picture);
        // In one batch: the buffer is looked at only after the pool has lost its memory.
        client.surface.attach(Some(&buffer), 0, 0);
        client.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        client.surface.commit();
        pool.resize(2 * picture.bytes.len() as i32);
        client.connection.flush().unwrap();
        file
    });
    // Both requests are in the socket by now, and are read in one go.
    fixture.display.dispatch_clients(&mut fixture.state).unwrap();
    assert!(fixture.image().is_none());
    assert_eq!(fixture.run(Client::sent_error), ("wl_shm_pool".into(), wl_shm::Error::InvalidFd as u32));
    // The compositor goes on.
    assert!(fixture.image().is_none());
}

/// The client above is gone, with its surface, by the time its buffer would be converted. This
/// asks for the buffer itself, which smithay has for as long as anything refers to it.
#[test]
fn a_buffer_of_a_pool_without_memory_is_not_read() {
    let mut fixture = Fixture::new();
    let (_file, pool, id) = fixture.run(|client| {
        let (file, pool, buffer) = pool_that_cannot_grow(client, &Picture::tight(64, 64));
        client.commit(&buffer);
        (file, pool, buffer.id().protocol_id())
    });
    assert!(fixture.image().is_some());
    let layout = fixture.state.images.values().next().unwrap().0.shm.expect("a layout");
    let buffer = fixture.peer.object_from_protocol_id::<WlBuffer>(&fixture.display.handle(), id).unwrap();
    assert!(is_showable(&buffer) && is_small_enough(&buffer));
    assert!(image_from_buffer(&buffer, &layout, None).is_some());

    fixture.run(move |client| {
        pool.resize(2 * Picture::tight(64, 64).bytes.len() as i32);
        client.connection.flush().unwrap();
    });
    fixture.display.dispatch_clients(&mut fixture.state).unwrap();
    assert_eq!(fixture.run(Client::sent_error), ("wl_shm_pool".into(), wl_shm::Error::InvalidFd as u32));
    assert!(image_from_buffer(&buffer, &layout, None).is_none());
    assert!(!is_showable(&buffer));
    assert!(!is_small_enough(&buffer));
}

/// Prints how long pictures of 1280 by 720 and 1920 by 1080 take to convert, whole and with one
/// damaged pixel: run it in a release
/// build, with `cargo test --release --lib -- --ignored --nocapture nv12_shm_tests::how_long`.
#[test]
#[ignore = "measures, and tests nothing"]
fn how_long_a_picture_takes() {
    for (width, height) in [(1280, 720), (1920, 1080)] {
        let mut fixture = Fixture::new();
        let nv12 = fixture.run(move |client| client.show("nv12-shm-test", &Picture::tight(width, height)));
        println!("{width}x{height} NV12: {:?}", median_of_conversions(&mut fixture, None));
        println!("{width}x{height} NV12, one pixel: {:?}", median_of_conversions(&mut fixture, Some(ONE_PIXEL)));
        for transform in [WlTransform::_180, WlTransform::_90] {
            let buffer = nv12.clone();
            fixture.run(move |client| {
                client.surface.set_buffer_transform(transform);
                client.commit(&buffer);
            });
            println!("{width}x{height} NV12, {transform:?}: {:?}", median_of_conversions(&mut fixture, None));
        }

        // The same for four bytes per pixel, to compare.
        fixture.run(move |client| {
            let (_, pool) = client.pool("nv12-shm-test", &vec![90; width * height * 4]);
            let (width, height) = (width as i32, height as i32);
            let qh = client.queue.handle();
            let buffer = pool.create_buffer(0, width, height, width * 4, wl_shm::Format::Xrgb8888, &qh, ());
            client.surface.set_buffer_transform(WlTransform::Normal);
            client.commit(&buffer);
        });
        println!("{width}x{height} XRGB8888: {:?}", median_of_conversions(&mut fixture, None));
        println!("{width}x{height} XRGB8888, one pixel: {:?}", median_of_conversions(&mut fixture, Some(ONE_PIXEL)));
    }
}

/// Damage of a single pixel, at an odd column and row.
const ONE_PIXEL: Rect = (501, 301, 1, 1);

/// How long it takes to make the image of what the surface shows: all of it, or what is damaged
/// on top of the image it has.
fn median_of_conversions(fixture: &mut Fixture, damage: Option<Rect>) -> Duration {
    assert!(fixture.image().is_some());
    let (buffer, layout) = fixture.buffer_and_layout();
    let (_, image) = fixture.state.images.values().next().unwrap();
    let damage = damage.map(|(x, y, width, height)| [Rectangle::new((x, y).into(), (width, height).into())]);
    let mut times: Vec<Duration> = (0..101)
        .map(|_| {
            let previous = damage.as_ref().map(|damage| Previous { image, damage });
            let start = Instant::now();
            let image = image_from_buffer(&buffer, &layout, previous);
            let time = start.elapsed();
            assert!(image.is_some());
            time
        })
        .collect();
    times.sort_unstable();
    times[times.len() / 2]
}
