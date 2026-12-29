//! A Wayland client that shows a known picture in linear NV12, in dmabufs or in shared memory,
//! to check it by pixel value on a board without a decoder.
//!
//! The picture is three by three cells: eight flat patches in limited range NV12 and, bottom
//! right, a white F on black that shows orientation. The client prints where each patch is in
//! the buffer, its YCbCr values and the RGB they stand for with BT.601 and with BT.709. The
//! window has the size of the buffer (or what the options make of it) whatever the compositor
//! asks for, and stays until it is closed or the compositor is gone.
//!
//! ```sh
//! cargo run -p minimal -- 'cargo run -p minimal --example nv12-window -- --two-files'
//! ```
//!
//! Options:
//!
//! - `--size WxH`: size of the buffer, odd ones too, from 48x48 to 8192x8192 (640x480).
//! - `--stride BYTES`: bytes of a row, of the Y plane and of the CbCr plane alike; even and not
//!   less than the width made even, with `--rgb` a multiple of 4 and not less than four times
//!   the width (the least, rounded up to 64).
//! - `--two-files`: one dmabuf for each plane, not both planes in one. Nothing with `--rgb`.
//! - `--reverse`: add the CbCr plane before the Y plane. Nothing with `--rgb`.
//! - `--source X,Y,W,H`: viewport source, in surface coordinates.
//! - `--destination WxH`: viewport destination.
//! - `--transform T`: buffer transform: `normal`, `90`, `180`, `270`, `flipped`, `flipped-90`,
//!   `flipped-180` or `flipped-270`. The picture in the buffer stays the same, so the
//!   compositor shows it turned.
//! - `--rgb`: XRGB8888 instead of NV12, with the same patches in the same kind of memory, and
//!   NV12 need not be offered. The colors are those of BT.709 from a width of 1280 or above a
//!   height of 576, otherwise those of BT.601.
//! - `--shm`: the picture in a `wl_shm` pool, a memfd of just the size needed, not in dmabufs, so
//!   `zwp_linux_dmabuf_v1` is not needed. NV12 has one offset and one stride there: the CbCr
//!   plane follows the last row of the Y plane, with the same stride and half as many rows,
//!   rounded up. Not with `--two-files`, `--reverse` or `--memory`. The client ends with an error
//!   if `wl_shm` does not list the format, as sending such a buffer gets a client disconnected.
//! - `--animate N`: redraw with a moving white square, one commit per frame callback, and print
//!   the frame rate. With `N` of 1 the one buffer is written while it is shown, so it may tear;
//!   with 2 to 8, that many are used in turn, each once it was released.
//! - `--memory NAME|PATH`: where the memory comes from: a heap in `/dev/dma_heap` or a DRM card
//!   node, for a dumb buffer. Without it, every heap is tried (`system` last) and then every card.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Instant;

use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_registry, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

type Error = Box<dyn std::error::Error>;

const NV12: u32 = u32::from_le_bytes(*b"NV12");
const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
const LINEAR: u64 = 0;

/// Name and YCbCr values (limited range) of the patches, row by row. The mark is drawn in the
/// first two, black and white.
const PATCHES: [(&str, [u8; 3]); 8] = [
    ("black", [16, 128, 128]),
    ("white", [235, 128, 128]),
    ("grey", [126, 128, 128]),
    ("red", [63, 102, 240]),
    ("green", [173, 42, 26]),
    ("blue", [32, 240, 118]),
    ("light skin", [160, 106, 155]),
    ("dark skin", [95, 112, 148]),
];
const BLACK: usize = 0;
const WHITE: usize = 1;

/// Kr and Kb.
const BT601: (f64, f64) = (0.299, 0.114);
const BT709: (f64, f64) = (0.2126, 0.0722);

fn rgb([y, cb, cr]: [u8; 3], (kr, kb): (f64, f64)) -> [u8; 3] {
    let y = (f64::from(y) - 16.0) * 255.0 / 219.0;
    let cb = (f64::from(cb) - 128.0) * 255.0 / 224.0;
    let cr = (f64::from(cr) - 128.0) * 255.0 / 224.0;
    let r = y + 2.0 * (1.0 - kr) * cr;
    let b = y + 2.0 * (1.0 - kb) * cb;
    let g = (y - kr * r - kb * b) / (1.0 - kr - kb);
    [r, g, b].map(|value| value.round().clamp(0.0, 255.0) as u8)
}

/// Columns `x0..x1` and rows `y0..y1` of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

/// Cell `index` of the three by three, row by row. The edges between cells are even, so that
/// no pair of chroma values belongs to two of them.
fn cell(width: usize, height: usize, index: usize) -> Rect {
    let edge = |i: usize, length: usize| if i == 3 { length } else { (i * length / 3) & !1 };
    let (column, row) = (index % 3, index / 3);
    Rect { x0: edge(column, width), y0: edge(row, height), x1: edge(column + 1, width), y1: edge(row + 1, height) }
}

/// What to paint, in this order, with indices into [`PATCHES`]. `frame` is for the square that
/// moves along the bottom edge when the picture is animated.
fn picture(width: usize, height: usize, frame: Option<usize>) -> Vec<(Rect, usize)> {
    let mut rects: Vec<_> = (0..PATCHES.len()).map(|index| (cell(width, height, index), index)).collect();
    let mark = cell(width, height, 8);
    rects.push((mark, BLACK));
    // The stem and the two arms of an F, in sevenths of the cell.
    for [x0, y0, x1, y1] in [[2, 1, 3, 6], [3, 1, 6, 2], [3, 3, 5, 4]] {
        let x = |sevenths| mark.x0 + (((mark.x1 - mark.x0) * sevenths / 7) & !1);
        let y = |sevenths| mark.y0 + (((mark.y1 - mark.y0) * sevenths / 7) & !1);
        rects.push((Rect { x0: x(x0), y0: y(y0), x1: x(x1), y1: y(y1) }, WHITE));
    }
    if let Some(frame) = frame {
        // Small enough to leave the middle of the patches alone, and narrower than the picture,
        // also when that is much higher than wide.
        let size = (width.min(height) / 24) & !1;
        let x0 = (frame.wrapping_mul(8) % (width - size)) & !1;
        let y0 = (height - size) & !1;
        rects.push((Rect { x0, y0, x1: x0 + size, y1: height }, WHITE));
    }
    rects
}

#[derive(Debug, PartialEq)]
struct Plane {
    file: usize,
    offset: usize,
    stride: usize,
}

#[derive(Debug, PartialEq)]
struct Layout {
    width: usize,
    height: usize,
    /// Y and CbCr, or the one plane of XRGB8888.
    planes: Vec<Plane>,
    /// How long each file is.
    files: Vec<usize>,
}

impl Layout {
    fn new(width: usize, height: usize, stride: Option<usize>, two_files: bool, rgb: bool) -> Result<Self, String> {
        if !(48..=8192).contains(&width) || !(48..=8192).contains(&height) {
            return Err(format!("the size {width}x{height} is not within 48x48 and 8192x8192"));
        }
        let (least, unit) = if rgb { (width * 4, 4) } else { (width.next_multiple_of(2), 2) };
        let stride = stride.unwrap_or_else(|| least.next_multiple_of(64));
        if stride < least || stride > 65536 || !stride.is_multiple_of(unit) {
            return Err(format!("the stride {stride} is not a multiple of {unit} within {least} and 65536"));
        }
        // More than the rows need, for drivers that read in tiles.
        let length = |offset: usize, rows: usize| (offset + stride * rows.next_multiple_of(64)).next_multiple_of(4096);
        let chroma_rows = height.div_ceil(2);
        let y = Plane { file: 0, offset: 0, stride };
        let (planes, files) = if rgb {
            (vec![y], vec![length(0, height)])
        } else if two_files {
            (vec![y, Plane { file: 1, offset: 0, stride }], vec![length(0, height), length(0, chroma_rows)])
        } else {
            let offset = stride * height;
            (vec![y, Plane { file: 0, offset, stride }], vec![length(offset, chroma_rows)])
        };
        Ok(Self { width, height, planes, files })
    }

    /// The layout in a `wl_shm` pool: the planes of one file, which ends with the last row.
    fn shm(width: usize, height: usize, stride: Option<usize>, rgb: bool) -> Result<Self, String> {
        let mut layout = Self::new(width, height, stride, false, rgb)?;
        let rows = if rgb { height } else { height + height.div_ceil(2) };
        layout.files = vec![layout.planes[0].stride * rows];
        Ok(layout)
    }

    /// Writes the picture into the mapped files, in XRGB8888 with the colors of `matrix` if the
    /// layout has one plane.
    fn draw(&self, files: &mut [&mut [u8]], rects: &[(Rect, usize)], matrix: (f64, f64)) {
        for &(Rect { x0, y0, x1, y1 }, color) in rects {
            let yuv = PATCHES[color].1;
            let mut fill = |plane: &Plane, x: usize, rows: std::ops::Range<usize>, pixel: &[u8], count: usize| {
                for row in rows {
                    let start = plane.offset + row * plane.stride + x * pixel.len();
                    for target in files[plane.file][start..start + count * pixel.len()].chunks_exact_mut(pixel.len()) {
                        target.copy_from_slice(pixel);
                    }
                }
            };
            match &self.planes[..] {
                [y, cbcr] => {
                    fill(y, x0, y0..y1, &yuv[..1], x1 - x0);
                    fill(cbcr, x0 / 2, y0 / 2..y1.div_ceil(2), &yuv[1..], x1.div_ceil(2) - x0 / 2);
                }
                planes => {
                    let [r, g, b] = rgb(yuv, matrix);
                    fill(&planes[0], x0, y0..y1, &[b, g, r, 0xff], x1 - x0);
                }
            }
        }
    }
}

struct Options {
    width: usize,
    height: usize,
    stride: Option<usize>,
    two_files: bool,
    reverse: bool,
    source: Option<[f64; 4]>,
    destination: Option<(usize, usize)>,
    transform: wl_output::Transform,
    rgb: bool,
    shm: bool,
    animate: Option<usize>,
    memory: Option<PathBuf>,
}

/// `count` numbers with `separator` between them.
fn numbers<T: std::str::FromStr>(text: &str, separator: char, count: usize) -> Result<Vec<T>, String> {
    let numbers: Option<Vec<T>> = text.split(separator).map(|number| number.parse().ok()).collect();
    numbers.filter(|numbers| numbers.len() == count).ok_or_else(|| format!("cannot read \"{text}\""))
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    use wl_output::Transform;
    let mut options = Options {
        width: 640,
        height: 480,
        stride: None,
        two_files: false,
        reverse: false,
        source: None,
        destination: None,
        transform: Transform::Normal,
        rgb: false,
        shm: false,
        animate: None,
        memory: None,
    };
    while let Some(option) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{option} needs a value"));
        match option.as_str() {
            "--size" => {
                let size = numbers(&value()?, 'x', 2)?;
                (options.width, options.height) = (size[0], size[1]);
            }
            "--stride" => options.stride = Some(numbers(&value()?, ' ', 1)?[0]),
            "--two-files" => options.two_files = true,
            "--reverse" => options.reverse = true,
            "--source" => {
                let source = numbers(&value()?, ',', 4)?;
                options.source = Some([source[0], source[1], source[2], source[3]]);
            }
            "--destination" => {
                let size = numbers(&value()?, 'x', 2)?;
                options.destination = Some((size[0], size[1]));
            }
            "--transform" => {
                options.transform = match value()?.as_str() {
                    "normal" => Transform::Normal,
                    "90" => Transform::_90,
                    "180" => Transform::_180,
                    "270" => Transform::_270,
                    "flipped" => Transform::Flipped,
                    "flipped-90" => Transform::Flipped90,
                    "flipped-180" => Transform::Flipped180,
                    "flipped-270" => Transform::Flipped270,
                    other => return Err(format!("unknown transform \"{other}\"")),
                }
            }
            "--rgb" => options.rgb = true,
            "--shm" => options.shm = true,
            "--animate" => {
                let buffers = numbers(&value()?, ' ', 1)?[0];
                if !(1..=8).contains(&buffers) {
                    return Err("--animate takes 1 to 8 buffers".into());
                }
                options.animate = Some(buffers);
            }
            "--memory" => {
                let name = value()?;
                options.memory = Some(Path::new("/dev/dma_heap").join(name));
            }
            _ => return Err(format!("unknown option {option}; they are listed at the top of nv12-window.rs")),
        }
    }
    if options.shm {
        let excluded = [
            ("--two-files", options.two_files),
            ("--reverse", options.reverse),
            ("--memory", options.memory.is_some()),
        ];
        if let Some((option, _)) = excluded.into_iter().find(|&(_, given)| given) {
            return Err(format!("{option} is for dmabufs and cannot be used with --shm"));
        }
    }
    Ok(options)
}

// From linux/dma-heap.h, linux/dma-buf.h and drm/drm.h.
const DMA_HEAP_IOCTL_ALLOC: u32 = 0xc018_4800;
const DMA_BUF_IOCTL_SYNC: u32 = 0x4008_6200;
const DMA_BUF_SYNC_WRITE: u64 = 2;
const DMA_BUF_SYNC_END: u64 = 4;
const DRM_IOCTL_MODE_CREATE_DUMB: u32 = 0xc020_64b2;
const DRM_IOCTL_MODE_DESTROY_DUMB: u32 = 0xc004_64b4;
const DRM_IOCTL_PRIME_HANDLE_TO_FD: u32 = 0xc00c_642d;

#[repr(C)]
struct DmaHeapAllocation {
    len: u64,
    fd: u32,
    fd_flags: u32,
    heap_flags: u64,
}

#[repr(C)]
struct CreateDumb {
    height: u32,
    width: u32,
    bpp: u32,
    flags: u32,
    handle: u32,
    pitch: u32,
    size: u64,
}

#[repr(C)]
struct PrimeHandle {
    handle: u32,
    flags: u32,
    fd: i32,
}

/// # Safety
///
/// `T` has to be what `request` reads and writes.
unsafe fn ioctl<T>(file: &impl AsRawFd, request: u32, argument: &mut T) -> io::Result<()> {
    // SAFETY: the caller vouches for the type, and the reference for the memory.
    match unsafe { libc::ioctl(file.as_raw_fd(), request as _, std::ptr::from_mut(argument)) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// A new dmabuf of at least `length` bytes, from a heap or as a dumb buffer of a DRM card.
fn allocate(path: &Path, length: usize) -> io::Result<OwnedFd> {
    let device = File::options().read(true).write(true).open(path)?;
    let flags = (libc::O_RDWR | libc::O_CLOEXEC) as u32;
    let fd = if path.to_string_lossy().contains("/dri/") {
        // Rows of 4096 bytes: the layout within the memory is our own.
        let height = length.div_ceil(4096) as u32;
        let mut dumb = CreateDumb { height, width: 1024, bpp: 32, flags: 0, handle: 0, pitch: 0, size: 0 };
        // SAFETY: the structure of this request.
        unsafe { ioctl(&device, DRM_IOCTL_MODE_CREATE_DUMB, &mut dumb)? };
        let mut prime = PrimeHandle { handle: dumb.handle, flags, fd: -1 };
        // SAFETY: the structure of this request.
        let exported = unsafe { ioctl(&device, DRM_IOCTL_PRIME_HANDLE_TO_FD, &mut prime) };
        // The dmabuf keeps the memory.
        let mut handle = dumb.handle;
        // SAFETY: drm_mode_destroy_dumb is the handle alone.
        unsafe { ioctl(&device, DRM_IOCTL_MODE_DESTROY_DUMB, &mut handle)? };
        exported?;
        if dumb.size < length as u64 {
            return Err(io::Error::other("the dumb buffer is too small"));
        }
        prime.fd
    } else {
        let mut heap = DmaHeapAllocation { len: length as u64, fd: 0, fd_flags: flags, heap_flags: 0 };
        // SAFETY: the structure of this request.
        unsafe { ioctl(&device, DMA_HEAP_IOCTL_ALLOC, &mut heap)? };
        heap.fd as i32
    };
    // SAFETY: the kernel has just made this descriptor for us.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A new file in memory of `length` bytes, for a `wl_shm` pool.
fn memfd(length: usize) -> io::Result<OwnedFd> {
    // SAFETY: the name is a string that ends with a NUL.
    let fd = unsafe { libc::memfd_create(c"nv12-window".as_ptr(), libc::MFD_CLOEXEC) };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the kernel has just made this descriptor for us.
    let file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    file.set_len(length as u64)?;
    Ok(file.into())
}

/// Where memory could come from: the heaps, `system` last as it is not contiguous, then the cards.
fn allocators() -> Vec<PathBuf> {
    let list = |directory: &str, prefix: &str| {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(directory)
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(prefix)))
            .collect();
        paths.sort_by_key(|path| (path.ends_with("system"), path.clone()));
        paths
    };
    [list("/dev/dma_heap", ""), list("/dev/dri", "card")].concat()
}

struct Mapping {
    fd: OwnedFd,
    pointer: *mut u8,
    length: usize,
}

impl Mapping {
    fn new(fd: OwnedFd, length: usize) -> io::Result<Self> {
        let protection = libc::PROT_READ | libc::PROT_WRITE;
        // SAFETY: a new mapping, which touches nothing that exists.
        let pointer =
            unsafe { libc::mmap(std::ptr::null_mut(), length, protection, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if pointer == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd, pointer: pointer.cast(), length })
    }

    fn sync(&self, mut flags: u64) -> io::Result<()> {
        // SAFETY: struct dma_buf_sync is a u64 of flags.
        unsafe { ioctl(&self.fd, DMA_BUF_IOCTL_SYNC, &mut flags) }
    }
}

/// The files of one `wl_buffer`. Their mappings last as long as the program.
struct Buffer {
    files: Vec<Mapping>,
    /// Whether the files are dmabufs, which are told when they are written.
    dmabuf: bool,
}

impl Buffer {
    fn draw(&mut self, layout: &Layout, rects: &[(Rect, usize)], matrix: (f64, f64)) -> io::Result<()> {
        let sync = |files: &[Mapping], flags| match self.dmabuf {
            true => files.iter().try_for_each(|file| file.sync(flags)),
            false => Ok(()),
        };
        sync(&self.files, DMA_BUF_SYNC_WRITE)?;
        let mut slices: Vec<&mut [u8]> = self
            .files
            .iter_mut()
            // SAFETY: mapped with this length and never unmapped, and nothing else in this
            // program points there. The compositor only reads.
            .map(|file| unsafe { std::slice::from_raw_parts_mut(file.pointer, file.length) })
            .collect();
        layout.draw(&mut slices, rects, matrix);
        sync(&self.files, DMA_BUF_SYNC_WRITE | DMA_BUF_SYNC_END)
    }
}

#[derive(Default)]
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    dmabuf: Option<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1>,
    viewporter: Option<wp_viewporter::WpViewporter>,
    decoration_manager: Option<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1>,
    /// The formats of the dmabuf global and their modifiers.
    formats: Vec<(u32, u64)>,
    /// Whether `wl_shm` is wanted in place of the dmabuf global.
    use_shm: bool,
    shm: Option<wl_shm::WlShm>,
    /// The formats of `wl_shm`, by their DRM codes.
    shm_formats: Vec<u32>,
    /// The serial of a configure that is to be answered.
    configure: Option<u32>,
    frame_done: bool,
    /// Which buffers the compositor has not released.
    busy: Vec<bool>,
    closed: bool,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("nv12-window: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Error> {
    let options = options(std::env::args().skip(1))?;
    let Options { width, height, rgb: in_rgb, .. } = options;
    let layout = if options.shm {
        Layout::shm(width, height, options.stride, in_rgb)?
    } else {
        Layout::new(width, height, options.stride, options.two_files, in_rgb)?
    };

    let connection = Connection::connect_to_env()?;
    let mut queue = connection.new_event_queue::<State>();
    let qh = queue.handle();
    connection.display().get_registry(&qh, ());
    let mut state = State { use_shm: options.shm, ..State::default() };
    queue.roundtrip(&mut state)?;
    let dmabuf = state.dmabuf.clone();
    let shm = state.shm.clone();
    if options.shm && shm.is_none() {
        return Err("the compositor offers no wl_shm".into());
    }
    if !options.shm && dmabuf.is_none() {
        return Err("the compositor offers no zwp_linux_dmabuf_v1 of version 3".into());
    }
    // The formats come in answer to binding.
    queue.roundtrip(&mut state)?;
    let name_of = |format: u32| String::from_utf8_lossy(&format.to_le_bytes()).into_owned();
    for &(format, modifier) in &state.formats {
        println!("offered: {} ({format:#010x}), modifier {modifier:#018x}", name_of(format));
    }
    for &format in &state.shm_formats {
        println!("offered: {} ({format:#010x}) in wl_shm", name_of(format));
    }
    let (format, name) = if in_rgb { (XRGB8888, "XRGB8888") } else { (NV12, "NV12") };
    if options.shm {
        if !state.shm_formats.contains(&format) {
            return Err(format!("wl_shm does not list {name}").into());
        }
    } else if !state.formats.contains(&(format, LINEAR)) {
        return Err(format!("the compositor offers no {name} with the linear modifier").into());
    }

    let compositor = state.compositor.clone().ok_or("no wl_compositor of version 4")?;
    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = state.wm_base.as_ref().ok_or("no xdg_wm_base")?.get_xdg_surface(&surface, &qh, ());
    let toplevel = xdg_surface.get_toplevel(&qh, ());
    toplevel.set_title("nv12-window".into());
    if let Some(manager) = &state.decoration_manager {
        manager.get_toplevel_decoration(&toplevel, &qh, ()).set_mode(zxdg_toplevel_decoration_v1::Mode::ServerSide);
    }
    if options.transform != wl_output::Transform::Normal {
        surface.set_buffer_transform(options.transform);
    }
    if options.source.is_some() || options.destination.is_some() {
        let viewport = state.viewporter.as_ref().ok_or("no wp_viewporter")?.get_viewport(&surface, &qh, ());
        if let Some([x, y, width, height]) = options.source {
            viewport.set_source(x, y, width, height);
        }
        if let Some((width, height)) = options.destination {
            viewport.set_destination(width.try_into()?, height.try_into()?);
        }
    }

    let matrix = if width >= 1280 || height > 576 { BT709 } else { BT601 };
    let count = options.animate.unwrap_or(1);
    let paths = options.memory.clone().map_or_else(allocators, |path| vec![path]);
    let mut allocator: Option<&Path> = None;
    let mut buffers = Vec::new();
    let mut wl_buffers = Vec::new();
    for index in 0..count {
        let mut files = Vec::new();
        for &length in &layout.files {
            let fd = match allocator {
                _ if options.shm => memfd(length)?,
                Some(path) => allocate(path, length)?,
                None => {
                    let mut failures = Vec::new();
                    let found = paths.iter().find_map(|path| match allocate(path, length) {
                        Ok(fd) => Some((path, fd)),
                        Err(error) => {
                            failures.push(format!("{}: {error}", path.display()));
                            None
                        }
                    });
                    let (path, fd) =
                        found.ok_or_else(|| format!("no memory for a dmabuf ({})", failures.join("; ")))?;
                    println!("memory: {}", path.display());
                    allocator = Some(path);
                    fd
                }
            };
            files.push(Mapping::new(fd, length)?);
        }
        let mut buffer = Buffer { files, dmabuf: !options.shm };
        buffer.draw(&layout, &picture(width, height, options.animate.map(|_| index)), matrix)?;
        if let Some(shm) = &shm {
            let format = if in_rgb { wl_shm::Format::Xrgb8888 } else { wl_shm::Format::Nv12 };
            let size = layout.files[0].try_into()?;
            let pool = shm.create_pool(buffer.files[0].fd.as_fd(), size, &qh, ());
            let stride = layout.planes[0].stride.try_into()?;
            wl_buffers.push(pool.create_buffer(0, width as i32, height as i32, stride, format, &qh, index));
            pool.destroy();
            buffers.push(buffer);
            continue;
        }

        let params = dmabuf.as_ref().ok_or("no zwp_linux_dmabuf_v1")?.create_params(&qh, ());
        let mut planes: Vec<_> = layout.planes.iter().enumerate().collect();
        if options.reverse {
            planes.reverse();
        }
        for (plane_index, plane) in planes {
            let fd = buffer.files[plane.file].fd.as_fd();
            let (offset, stride) = (plane.offset.try_into()?, plane.stride.try_into()?);
            params.add(fd, plane_index as u32, offset, stride, 0, 0);
        }
        let flags = zwp_linux_buffer_params_v1::Flags::empty();
        wl_buffers.push(params.create_immed(width as i32, height as i32, format, flags, &qh, index));
        params.destroy();
        buffers.push(buffer);
    }
    state.busy = vec![false; count];

    for (index, plane) in layout.planes.iter().enumerate() {
        println!("plane {index}: file {}, offset {}, stride {}", plane.file, plane.offset, plane.stride);
    }
    println!("{name} {width}x{height}; patches in pixels of the buffer:");
    for (index, (patch, yuv)) in PATCHES.iter().enumerate() {
        let Rect { x0, y0, x1, y1 } = cell(width, height, index);
        let [y, cb, cr] = yuv;
        println!(
            "  {patch}: x {x0}..{x1}, y {y0}..{y1}, centre {},{}, YCbCr {y} {cb} {cr}, BT.601 {:?}, BT.709 {:?}",
            (x0 + x1) / 2,
            (y0 + y1) / 2,
            rgb(*yuv, BT601),
            rgb(*yuv, BT709),
        );
    }
    let Rect { x0, y0, x1, y1 } = cell(width, height, 8);
    println!("  mark (white F on black): x {x0}..{x1}, y {y0}..{y1}");
    if in_rgb {
        println!("the buffer holds the BT.{} colors", if matrix == BT709 { 709 } else { 601 });
    }

    // The first commit, without a buffer, asks for the configure.
    surface.commit();
    let mut shown = false;
    let mut current = 0;
    let mut drawn = count - 1;
    let (mut since, mut frames) = (Instant::now(), 0);
    while !state.closed {
        queue.blocking_dispatch(&mut state)?;
        let mut attach = false;
        if let Some(serial) = state.configure.take() {
            xdg_surface.ack_configure(serial);
            attach = !shown;
            if shown {
                surface.commit();
            }
        }
        let next = (current + 1) % count;
        // One buffer alone is never released while it is shown.
        if options.animate.is_some() && state.frame_done && (count == 1 || !state.busy[next]) {
            drawn += 1;
            current = next;
            buffers[current].draw(&layout, &picture(width, height, Some(drawn)), matrix)?;
            attach = true;
            frames += 1;
            let seconds = since.elapsed().as_secs_f64();
            if seconds >= 1.0 {
                println!("{:.1} frames/s", f64::from(frames) / seconds);
                (since, frames) = (Instant::now(), 0);
            }
        }
        if attach {
            if options.animate.is_some() {
                state.frame_done = false;
                surface.frame(&qh, ());
            }
            state.busy[current] = true;
            surface.attach(Some(&wl_buffers[current]), 0, 0);
            surface.damage_buffer(0, 0, width as i32, height as i32);
            surface.commit();
            shown = true;
        }
    }
    Ok(())
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global { name, interface, version } = event else { return };
        match interface.as_str() {
            "wl_compositor" if version >= 4 => state.compositor = Some(registry.bind(name, 4, qh, ())),
            "xdg_wm_base" => state.wm_base = Some(registry.bind(name, 1, qh, ())),
            "zwp_linux_dmabuf_v1" if version >= 3 && !state.use_shm => {
                state.dmabuf = Some(registry.bind(name, 3, qh, ()));
            }
            "wl_shm" if state.use_shm => state.shm = Some(registry.bind(name, 1, qh, ())),
            "wp_viewporter" => state.viewporter = Some(registry.bind(name, 1, qh, ())),
            "zxdg_decoration_manager_v1" => state.decoration_manager = Some(registry.bind(name, 1, qh, ())),
            _ => {}
        }
    }
}

impl Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_dmabuf_v1::Event::Modifier { format, modifier_hi, modifier_lo } = event {
            state.formats.push((format, u64::from(modifier_hi) << 32 | u64::from(modifier_lo)));
        }
    }
}

/// The DRM code of a format of `wl_shm`, which has numbers of its own for the two that every
/// compositor has.
fn drm_code(shm_format: u32) -> u32 {
    match shm_format {
        0 => ARGB8888,
        1 => XRGB8888,
        other => other,
    }
}

impl Dispatch<wl_shm::WlShm, ()> for State {
    fn event(state: &mut Self, _: &wl_shm::WlShm, event: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_shm::Event::Format { format } = event {
            state.shm_formats.push(drm_code(format.into()));
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            state.configure = Some(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_toplevel::Event::Close = event {
            state.closed = true;
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.frame_done = true;
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, usize> for State {
    fn event(
        state: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        &index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let (wl_buffer::Event::Release, Some(busy)) = (event, state.busy.get_mut(index)) {
            *busy = false;
        }
    }
}

delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ignore zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1);
delegate_noop!(State: ignore wp_viewporter::WpViewporter);
delegate_noop!(State: ignore wp_viewport::WpViewport);
delegate_noop!(State: ignore zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
delegate_noop!(State: ignore zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planes_of_one_file_and_of_two() {
        let one = Layout::new(640, 480, None, false, false).unwrap();
        let plane = |file, offset| Plane { file, offset, stride: 640 };
        assert_eq!(one.planes, [plane(0, 0), plane(0, 640 * 480)]);
        assert!(one.files[0] >= 640 * 480 + 640 * 240);
        let two = Layout::new(640, 480, None, true, false).unwrap();
        assert_eq!(two.planes, [plane(0, 0), plane(1, 0)]);
        assert!(two.files[0] >= 640 * 480 && two.files[1] >= 640 * 240);
        let padded = Layout::new(640, 480, Some(704), false, false).unwrap();
        assert_eq!(padded.planes[1], Plane { file: 0, offset: 704 * 480, stride: 704 });
        let rgb = Layout::new(640, 480, None, true, true).unwrap();
        assert_eq!(rgb.planes, [Plane { file: 0, offset: 0, stride: 2560 }]);
        assert!(rgb.files[0] >= 2560 * 480);
    }

    #[test]
    fn odd_sizes_have_memory_for_the_last_chroma_pair_and_row() {
        let layout = Layout::new(65, 49, Some(66), true, false).unwrap();
        assert!(layout.files[1] >= 66 * 25);
        for stride in [65, 64, 67] {
            assert!(Layout::new(65, 49, Some(stride), false, false).is_err());
        }
        assert!(Layout::new(47, 48, None, false, false).is_err());
        assert!(Layout::new(8193, 48, None, false, false).is_err());
        assert!(Layout::new(64, 48, Some(255), false, true).is_err());
    }

    #[test]
    fn shared_memory_of_an_odd_size_ends_with_the_last_row() {
        let layout = Layout::shm(65, 49, Some(66), false).unwrap();
        let plane = |offset| Plane { file: 0, offset, stride: 66 };
        assert_eq!(layout.planes, [plane(0), plane(66 * 49)]);
        assert_eq!(layout.files, [66 * (49 + 25)]);
        // The mark's cell reaches the last pixel and the last pair of chroma values.
        let mut memory = vec![7; layout.files[0]];
        layout.draw(&mut [&mut memory], &picture(65, 49, None), BT601);
        assert_eq!(memory[66 * 48 + 64], 16);
        assert_eq!(memory[66 * (49 + 24) + 64..][..2], [128, 128]);
        assert_eq!(Layout::shm(65, 49, None, true).unwrap().files, [320 * 49]);
    }

    #[test]
    fn shared_memory_with_a_stride_larger_than_a_row() {
        let layout = Layout::shm(640, 480, Some(704), false).unwrap();
        assert_eq!(layout.planes[1], Plane { file: 0, offset: 704 * 480, stride: 704 });
        assert_eq!(layout.files, [704 * 720]);
        let rgb = Layout::shm(640, 480, Some(2816), true).unwrap();
        assert_eq!(rgb.planes, [Plane { file: 0, offset: 0, stride: 2816 }]);
        assert_eq!(rgb.files, [2816 * 480]);
        let mut memory = vec![7; rgb.files[0]];
        rgb.draw(&mut [&mut memory], &picture(640, 480, None), BT601);
        // The second row starts after the padding of the first, which stays as it was.
        assert_eq!(memory[2560..2816], [7; 256]);
        assert_eq!(memory[2816..2820], [0, 0, 0, 255]);
    }

    #[test]
    fn a_memfd_has_just_the_size_asked_for() {
        let file = File::from(memfd(66 * 74).unwrap());
        assert_eq!(file.metadata().unwrap().len(), 66 * 74);
    }

    #[test]
    fn formats_of_wl_shm_have_drm_codes() {
        assert_eq!(drm_code(wl_shm::Format::Argb8888.into()), ARGB8888);
        assert_eq!(drm_code(wl_shm::Format::Xrgb8888.into()), XRGB8888);
        assert_eq!(drm_code(wl_shm::Format::Nv12.into()), NV12);
    }

    #[test]
    fn every_pixel_is_drawn_in_its_place() {
        for (two_files, in_rgb) in [(false, false), (true, false), (false, true)] {
            let (width, height) = (65, 49);
            let layout = Layout::new(width, height, None, two_files, in_rgb).unwrap();
            let mut memory: Vec<Vec<u8>> = layout.files.iter().map(|&length| vec![7; length]).collect();
            let mut files: Vec<&mut [u8]> = memory.iter_mut().map(Vec::as_mut_slice).collect();
            layout.draw(&mut files, &picture(width, height, None), BT601);
            let at = |plane: &Plane, x: usize, y: usize, size: usize| {
                let start = plane.offset + y * plane.stride + x * size;
                memory[plane.file][start..start + size].to_vec()
            };
            for (index, (_, yuv)) in PATCHES.iter().enumerate() {
                let Rect { x0, y0, x1, y1 } = cell(width, height, index);
                for (x, y) in [(x0, y0), (x1 - 1, y1 - 1)] {
                    if in_rgb {
                        let [r, g, b] = rgb(*yuv, BT601);
                        assert_eq!(at(&layout.planes[0], x, y, 4), [b, g, r, 255]);
                    } else {
                        assert_eq!(at(&layout.planes[0], x, y, 1), yuv[..1]);
                        assert_eq!(at(&layout.planes[1], x / 2, y / 2, 2), yuv[1..]);
                    }
                }
            }
        }
    }

    #[test]
    fn cells_cover_the_picture_and_the_mark_is_in_the_last() {
        assert_eq!(cell(65, 49, 0), Rect { x0: 0, y0: 0, x1: 20, y1: 16 });
        assert_eq!(cell(65, 49, 8), Rect { x0: 42, y0: 32, x1: 65, y1: 49 });
        let mark = cell(640, 480, 8);
        let rects = picture(640, 480, None);
        for &(rect, _) in &rects[PATCHES.len()..] {
            assert!(rect.x0 >= mark.x0 && rect.y0 >= mark.y0 && rect.x1 <= mark.x1 && rect.y1 <= mark.y1);
        }
        // The moving square stays inside and away from the middle of the patches.
        for frame in 0..200 {
            let &(square, _) = picture(640, 480, Some(frame)).last().unwrap();
            assert!(square.x1 <= 640 && square.y1 <= 480 && square.y0 > 400);
        }
    }

    #[test]
    fn the_moving_square_stays_inside_pictures_of_any_shape() {
        let lengths = [48, 49, 1151, 1152, 8192];
        for (width, height) in lengths.iter().flat_map(|&width| lengths.map(|height| (width, height))) {
            for frame in (0..2000).chain([usize::MAX]) {
                let &(square, color) = picture(width, height, Some(frame)).last().unwrap();
                assert_eq!(color, WHITE);
                assert!(square.x0 < square.x1 && square.x1 <= width, "{width}x{height}: {square:?}");
                assert!(square.y0 < square.y1 && square.y1 <= height, "{width}x{height}: {square:?}");
                // Below the middle of the bottom row of cells.
                let lowest = cell(width, height, 6);
                assert!(square.y0 > (lowest.y0 + lowest.y1) / 2, "{width}x{height}: {square:?}");
            }
        }
    }

    #[test]
    fn expected_colors() {
        for matrix in [BT601, BT709] {
            assert_eq!(rgb([16, 128, 128], matrix), [0, 0, 0]);
            assert_eq!(rgb([235, 128, 128], matrix), [255, 255, 255]);
            assert_eq!(rgb([126, 128, 128], matrix), [128, 128, 128]);
        }
        // The red, green and blue of BT.709, which BT.601 makes something else.
        assert_eq!(rgb([63, 102, 240], BT709), [255, 1, 0]);
        assert_eq!(rgb([173, 42, 26], BT709), [0, 255, 1]);
        assert_eq!(rgb([32, 240, 118], BT709), [1, 0, 255]);
        assert_eq!(rgb([63, 102, 240], BT601), [233, 0, 2]);
        assert_eq!(rgb([160, 106, 155], BT601), [211, 154, 123]);
        assert_eq!(rgb([160, 106, 155], BT709), [216, 158, 121]);
    }

    #[test]
    fn shared_memory_excludes_what_is_about_dmabufs() {
        let read = |text: &str| options(text.split(' ').map(String::from));
        assert!(!read("--rgb").unwrap().shm);
        let shm = read("--shm --rgb --size 65x49 --stride 320 --transform 90 --animate 3").unwrap();
        assert!(shm.shm && shm.rgb);
        for option in ["--two-files", "--reverse", "--memory system"] {
            for text in [format!("--shm {option}"), format!("{option} --rgb --shm")] {
                let name = option.split(' ').next().unwrap();
                let error = read(&text).err().unwrap();
                assert_eq!(error, format!("{name} is for dmabufs and cannot be used with --shm"), "{text}");
            }
            assert!(read(option).is_ok(), "{option}");
        }
    }

    #[test]
    fn options_are_read() {
        let read = |text: &str| options(text.split(' ').map(String::from));
        let options = read("--size 65x49 --source 1.5,0,32,24 --destination 64x48 --animate 2").unwrap();
        assert_eq!((options.width, options.height, options.animate), (65, 49, Some(2)));
        assert_eq!((options.source, options.destination), (Some([1.5, 0.0, 32.0, 24.0]), Some((64, 48))));
        assert_eq!(read("--memory linux,cma").unwrap().memory.unwrap(), Path::new("/dev/dma_heap/linux,cma"));
        assert_eq!(read("--memory /dev/dri/card1").unwrap().memory.unwrap(), Path::new("/dev/dri/card1"));
        for wrong in ["--size 65", "--animate 9", "--transform 45", "--stride", "--odd"] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
