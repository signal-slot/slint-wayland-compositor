//! Showing client buffers that live on the GPU, without copying them where that can be avoided.
//!
//! Such a buffer is turned into an `EGLImage`, that into a texture in the OpenGL context Slint
//! renders with, and Slint is given the texture as an image. This needs Slint to render with
//! OpenGL ES on EGL, which is what the winit and linuxkms backends do with the FemtoVG and
//! Skia OpenGL renderers.
//!
//! Clients hand over their buffers in one of two ways:
//!
//! - as dmabufs, with the linux-dmabuf protocol, which is what Mesa does,
//! - with a protocol private to the driver, which the EGL of the compositor has to provide
//!   (`EGL_WL_bind_wayland_display`). Programs that draw with the drivers of Vivante GPUs use only
//!   this; dmabufs are for video there.
//!
//! Slint shows a texture whole and the way it is. For a surface that shows a part of its buffer,
//! or one that is turned or flipped, what is to be seen is drawn into a texture of our own, see
//! [`GpuImporter::draw_copy`]. So is every picture in NV12, whose planes are two textures that Slint
//! could not show, and a buffer without alpha where OpenGL reads its fourth byte as alpha all the
//! same, as OpenGL ES 2.0 has no texture swizzle.

use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr};
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::mem::ManuallyDrop;
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd};
use std::sync::{Mutex, PoisonError};

use slint::{BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin, Image};
use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags, WeakDmabuf};
use smithay::backend::allocator::format::FormatSet;
use smithay::backend::allocator::{Buffer, Format, Fourcc, Modifier};
use smithay::backend::egl::{ffi as egl_ffi, EGLDevice, EGLDisplay};
use smithay::backend::renderer::gles::ffi as gl;
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_surface::WlSurface};
use smithay::reexports::wayland_server::{Dispatch, DisplayHandle, Resource};
use smithay::wayland::compositor::{
    add_pre_commit_hook, is_sync_subsurface, with_states, with_surface_tree_upward, BufferAssignment,
    SurfaceAttributes, SurfaceData, TraversalAction,
};
use smithay::wayland::dmabuf::get_dmabuf;

use crate::buffer::GpuPart;
use crate::gpu_pass::{self, Matrix, Nv12Source, Pass, Targets};
use crate::{egl_planes, nv12, RefusalReason};

pub type EglImage = egl_ffi::egl::types::EGLImage;

/// The dmabuf formats a texture with red, green, blue and alpha can show. All of them have one
/// plane with four bytes per pixel, which [`has_memory`] relies on.
const FORMATS: [Fourcc; 4] = [Fourcc::Argb8888, Fourcc::Xrgb8888, Fourcc::Abgr8888, Fourcc::Xbgr8888];

/// Video, with the one modifier [`nv12::layout`] takes. It is not in [`FORMATS`], as it has two planes.
const NV12: Format = Format { code: Fourcc::Nv12, modifier: Modifier::Linear };

/// The dmabuf formats to offer, or why there are none: those in RGB that the driver can import, which
/// depend on whether it `names_device`, and [`NV12`] if that can be shown, see [`Nv12Facts`].
///
/// What the driver says about NV12 does not count, as only its planes are imported. smithay also adds
/// [`Modifier::Invalid`] to every format of the driver, and a client that took that would be refused.
///
/// Drivers that do not name it are known to have a protocol of their own, which clients that draw with them
/// use whatever is offered here. RGB dmabufs are left out there: programs that would turn to them have
/// shared memory otherwise, where translucent content and an opaque region are shown right, which
/// buffers on the GPU are not. That was tried with the driver of a Vivante GPU.
fn offered_formats(
    names_device: bool,
    importable: impl Iterator<Item = Format>,
    nv12: &Result<(), String>,
) -> Result<Vec<Format>, String> {
    let rgb = importable.filter(|format| names_device && FORMATS.contains(&format.code));
    let formats: Vec<Format> = rgb.chain(nv12.is_ok().then_some(NV12)).collect();
    match nv12 {
        _ if !formats.is_empty() => Ok(formats),
        Err(reason) if !names_device => Err(format!(
            "the driver does not name its device, without which only video (NV12) is offered, and that cannot be \
             shown: {reason}"
        )),
        _ => Err("the GPU cannot import dmabufs".into()),
    }
}

/// What has to be known to tell whether NV12 can be shown.
struct Nv12Facts<'a> {
    /// What [`egl_planes::can_import_planes`] says.
    planes: Result<(), String>,
    /// The formats EGL can make ordinary textures of, which are not those that are external only.
    textures: &'a FormatSet,
    /// Whether both planes of a buffer of our own became textures. `None` if there is no such buffer.
    trial: Option<Result<(), String>>,
    /// Whether the driver takes the program that converts it.
    program: Result<(), String>,
}

impl Nv12Facts<'_> {
    /// Whether NV12 can be shown, or why not. A client that was offered it in vain shows no video,
    /// where it would have used another format.
    fn check(self) -> Result<(), String> {
        self.planes?;
        for (code, plane) in [(Fourcc::R8, "luma"), (Fourcc::Gr88, "chroma")] {
            if !self.textures.contains(&Format { code, modifier: Modifier::Linear }) {
                return Err(format!("EGL makes no ordinary texture of linear {code:?}, the format of its {plane}"));
            }
        }
        // The formats that are listed prove nothing: Mesa's llvmpipe can list both and refuse all dmabufs.
        self.trial.unwrap_or(Ok(()))?;
        self.program
    }
}

/// What to tell clients about dmabufs.
#[derive(Debug, PartialEq)]
pub struct DmabufSupport {
    /// The device to render on, so that nothing has to be copied, if the driver names it.
    pub device: Option<libc::dev_t>,
    /// The formats and modifiers that can be shown.
    pub formats: Vec<Format>,
    /// Whether [`NV12`] is one of them, or why not.
    pub nv12: Result<(), String>,
}

/// Whether OpenGL draws on the CPU, by what it says for `GL_RENDERER`.
fn is_software_renderer(name: &str) -> bool {
    let name = name.to_lowercase();
    // Mesa's old rasterizer calls itself "Software Rasterizer", and OpenSWR "SWR (LLVM ...)".
    ["llvmpipe", "softpipe", "lavapipe", "swrast", "swiftshader", "software", "swr ("]
        .iter()
        .any(|software| name.contains(software))
}

/// Whether Slint draws on the CPU, by what the device of its EGL display and OpenGL say.
///
/// A device that is not one of software says nothing: where Mesa cannot drive a GPU, as a virtual
/// one without 3D, it draws with llvmpipe and still names that GPU, with its render node.
fn renders_in_software(device_is_software: bool, names_node: bool, renderer: Option<&str>) -> Result<bool, String> {
    match renderer {
        _ if device_is_software => Ok(true),
        Some(name) => Ok(is_software_renderer(name)),
        None if names_node => Ok(false),
        None => Err("OpenGL does not tell what it draws with".into()),
    }
}

/// How many buffers on the GPU of all clients together are taken. A client needs a handful
/// per window.
const MAX_GPU_BUFFERS: usize = 4096;
/// How much memory the buffers on the GPU of all clients together may take, counted as
/// four bytes per pixel, unless `Compositor::set_gpu_memory_limit()` says otherwise. The
/// memory is the clients', but nothing else keeps them from asking for all there is.
pub const DEFAULT_GPU_MEMORY_LIMIT: usize = 2 << 30;

/// Loads libEGL, which a system that renders with GLX need not have. smithay loads it when it
/// first uses it, `make_sure_egl_is_loaded()` included, and panics if that fails. It also panics
/// when it calls a function that the library does not have.
fn load_egl() -> Result<(), String> {
    load_egl_from(c"libEGL.so.1")
}

/// What [`load_egl`] does, with the name of the library.
fn load_egl_from(name: &CStr) -> Result<(), String> {
    // SAFETY: the names end with a NUL byte. The library is never closed, and what `dlerror()`
    // returns is read before another call on this thread can change it. A symbol of this name
    // is the function of EGL with this signature.
    unsafe {
        let library = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
        if library.is_null() {
            let error = libc::dlerror();
            let error = if error.is_null() { name.to_string_lossy() } else { CStr::from_ptr(error).to_string_lossy() };
            return Err(format!("EGL cannot be loaded: {error}"));
        }
        let symbol = libc::dlsym(library, c"eglGetProcAddress".as_ptr());
        let get_proc_address = std::mem::transmute::<*mut c_void, Option<GetProcAddress>>(symbol);
        match missing_egl_function(get_proc_address) {
            Some(missing) => {
                let (name, missing) = (name.to_string_lossy(), missing.to_string_lossy());
                Err(format!("EGL cannot be loaded: {name} has no {missing}"))
            }
            None => Ok(()),
        }
    }
}

type GetProcAddress = unsafe extern "system" fn(*const c_char) -> *const c_void;

/// The functions of EGL that smithay or this module call without looking whether they are
/// there. What an extension brings is only called where the library says it has that.
const EGL_FUNCTIONS: [&CStr; 10] = [
    c"eglGetProcAddress",
    c"eglQueryString",
    c"eglGetError",
    c"eglGetCurrentDisplay",
    c"eglGetCurrentContext",
    c"eglQueryContext",
    c"eglChooseConfig",
    c"eglGetConfigs",
    c"eglQueryAPI",
    c"eglGetConfigAttrib",
];

/// The first of [`EGL_FUNCTIONS`] that is not there. smithay loads every function again through
/// `eglGetProcAddress`, itself included, so that is what has to know them.
///
/// # Safety
///
/// `get_proc_address` has to be `eglGetProcAddress`, or behave like it.
unsafe fn missing_egl_function(get_proc_address: Option<GetProcAddress>) -> Option<&'static CStr> {
    let Some(get_proc_address) = get_proc_address else { return Some(c"eglGetProcAddress") };
    EGL_FUNCTIONS.into_iter().find(|name| get_proc_address(name.as_ptr()).is_null())
}

/// Whether there is as much memory behind a dmabuf as its size needs. With less, the GPU would
/// read past the end of it. smithay 0.7.0 compares the stride times the height with it, but for a
/// tiled buffer a client can also say a stride that is too small.
///
/// This is about [`FORMATS`], which have one plane with four bytes per pixel; for NV12 there is
/// [`nv12::layout`]. Tiling only adds to that, and so do further planes, which some
/// modifiers have for data of their own: they are not looked at.
fn has_memory(dmabuf: &Dmabuf) -> bool {
    let (Some(fd), Some(offset), Some(stride)) =
        (dmabuf.handles().next(), dmabuf.offsets().next(), dmabuf.strides().next())
    else {
        return false;
    };
    // Left to EGL if the kernel does not tell.
    let Some(size) = memory_size(fd) else { return true };
    let needed = u64::from(dmabuf.width())
        .checked_mul(4)
        .and_then(|row| row.max(stride.into()).checked_mul(dmabuf.height().into()))
        .and_then(|bytes| bytes.checked_add(offset.into()));
    needed.is_some_and(|needed| needed <= size)
}

/// How much memory there is behind a plane of a dmabuf, if the kernel tells.
pub fn memory_size(plane: BorrowedFd) -> Option<u64> {
    // SAFETY: the descriptor is open for as long as it is borrowed, and never closed here.
    let file = ManuallyDrop::new(unsafe { File::from_raw_fd(plane.as_raw_fd()) });
    let size = (&*file).seek(SeekFrom::End(0)).ok()?;
    // The client has the same position. smithay puts it back to the start as well.
    let _ = (&*file).seek(SeekFrom::Start(0));
    Some(size)
}

/// What a dmabuf is to EGL: one image, or one for each plane of NV12.
#[derive(Clone, Copy)]
pub enum DmabufImages {
    Rgb(EglImage),
    Nv12 { luma: EglImage, chroma: EglImage },
}

/// What a buffer is to OpenGL.
struct Texture {
    content: Content,
    size: (u32, u32),
    y_inverted: bool,
}

enum Content {
    Rgb {
        id: NonZeroU32,
        /// The texture as it is, for Slint.
        image: Image,
        /// Its alpha means nothing.
        opaque: bool,
        /// It does and OpenGL reads it all the same: only a copy is right.
        reads_alpha: bool,
    },
    /// The planes, which only [`Pass::draw_nv12`] can make a picture of.
    Nv12 { luma: NonZeroU32, chroma: NonZeroU32 },
}

impl Content {
    fn textures(&self) -> impl Iterator<Item = NonZeroU32> {
        let (first, second) = match *self {
            Self::Rgb { id, .. } => (id, None),
            Self::Nv12 { luma, chroma } => (luma, Some(chroma)),
        };
        std::iter::once(first).chain(second)
    }
}

pub struct GpuImporter {
    egl: EGLDisplay,
    /// The context the textures are in, only to tell whether it is the current one.
    context: egl_ffi::egl::types::EGLContext,
    gl: gl::Gles2,
    /// What became of the dmabufs clients created, by the id of their `wl_buffer`.
    dmabuf_images: HashMap<ObjectId, DmabufImages>,
    textures: HashMap<ObjectId, Texture>,
    count: BufferCount,
    copies: Copies<Targets>,
    /// What draws the copies, made when the first is needed, or why there is nothing that does.
    pass: OnceCell<Result<Pass, String>>,
    /// It was reported that a copy could not be drawn, of a buffer that is shown as it is then.
    failure_reported: bool,
    /// The same for NV12, of which nothing is shown then.
    nv12_failure_reported: bool,
    /// It was reported that a buffer got no texture, of which nothing is shown: one with a single
    /// plane, and one in NV12.
    no_texture_reported: [bool; 2],
    /// The kinds of [`DmabufFault`] that were printed, a bit for each. There are only so many of
    /// them, however many buffers clients send.
    dmabuf_faults_reported: Cell<u16>,
    #[cfg(feature = "bind-wayland-display")]
    reader: Option<smithay::backend::egl::display::EGLBufferReader>,
    #[cfg(feature = "bind-wayland-display")]
    driver_buffers: DriverBuffers<smithay::backend::egl::EGLBuffer>,
    stand_ins: StandIns,
}

/// What can be wrong with a dmabuf that is not taken, apart from the limits. Each is printed once.
#[derive(Clone, Copy)]
enum DmabufFault {
    Format,
    Memory,
    Planes,
    Modifier,
    Stride,
    Alignment,
    PlaneMemory,
    Interlaced,
    Import,
    PlaneImport,
}

/// What [`BufferCount::admit_dmabuf`] finds wrong with a dmabuf that is within the limits.
fn fault_of(dmabuf: &Dmabuf) -> (DmabufFault, &'static str) {
    if dmabuf.format().code != Fourcc::Nv12 {
        return if FORMATS.contains(&dmabuf.format().code) {
            (DmabufFault::Memory, "there is less memory than its size needs")
        } else {
            (DmabufFault::Format, "its format cannot be shown")
        };
    }
    match nv12::layout(dmabuf).err() {
        Some(nv12::Refusal::Planes) => (DmabufFault::Planes, "it does not have two planes"),
        Some(nv12::Refusal::Modifier) => (DmabufFault::Modifier, "it is not linear"),
        Some(nv12::Refusal::Stride) => (DmabufFault::Stride, "the stride of a plane is too small for its width"),
        Some(nv12::Refusal::Alignment) => (DmabufFault::Alignment, "the offset or stride of its chroma plane is odd"),
        Some(nv12::Refusal::Format) => (DmabufFault::Format, "its format cannot be shown"),
        Some(nv12::Refusal::Memory) | None => {
            (DmabufFault::PlaneMemory, "there is less memory behind a plane than it needs")
        }
    }
}

/// What the buffers that something is kept for take of the limits.
struct BufferCount {
    /// The number of pixels of every buffer that is kept, dmabuf or not.
    pixels: HashMap<ObjectId, usize>,
    /// The number of pixels of all [`Copies`].
    copied: usize,
    pixel_limit: usize,
}

/// Whether an importer with this memory limit could take a dmabuf if it had nothing else, as far as that
/// can be said without the GPU.
pub fn could_be_imported(dmabuf: &Dmabuf, memory_limit: usize) -> bool {
    let empty = BufferCount { pixels: HashMap::new(), copied: 0, pixel_limit: memory_limit / 4 };
    empty.admit_dmabuf(dmabuf).is_ok()
}

impl BufferCount {
    /// Whether there is room for another buffer of this size.
    fn admit(&self, width: usize, height: usize) -> Result<(), RefusalReason> {
        if width > crate::buffer::MAX_DIMENSION || height > crate::buffer::MAX_DIMENSION {
            return Err(RefusalReason::TooLarge);
        }
        if self.pixels.len() >= MAX_GPU_BUFFERS || !self.has_room(width * height) {
            return Err(RefusalReason::MemoryLimit);
        }
        Ok(())
    }

    /// Whether this many pixels more are within the limit.
    fn has_room(&self, pixels: usize) -> bool {
        let held: usize = self.pixels.values().sum();
        held.saturating_add(self.copied).saturating_add(pixels) <= self.pixel_limit
    }

    /// What can be said about a dmabuf without the GPU. Errors are those of
    /// [`GpuImporter::check_dmabuf`].
    fn admit_dmabuf(&self, dmabuf: &Dmabuf) -> Result<(), Option<RefusalReason>> {
        let format = dmabuf.format().code;
        if format != Fourcc::Nv12 && !FORMATS.contains(&format) {
            return Err(None);
        }
        self.admit(dmabuf.width() as usize, dmabuf.height() as usize).map_err(Some)?;
        let is_sound = if format == Fourcc::Nv12 { nv12::layout(dmabuf).is_ok() } else { has_memory(dmabuf) };
        if is_sound {
            Ok(())
        } else {
            Err(None)
        }
    }

    /// Takes the destroyed buffers out of the count that no surface is going to show, while
    /// their textures are still there. `shown` has the buffer of each surface, by the id of
    /// the surface: what it shows, or will once that has a texture.
    #[allow(clippy::mutable_key_type)] // neither the hash nor `==` read what can change
    fn make_room(&mut self, dead: &[ObjectId], shown: &HashMap<ObjectId, ObjectId>) {
        if dead.is_empty() {
            return;
        }
        let shown: HashSet<&ObjectId> = shown.values().collect();
        for buffer in dead.iter().filter(|buffer| !shown.contains(buffer)) {
            self.pixels.remove(buffer);
        }
    }

    /// Takes those out of the destroyed buffers that no surface needs, and out of the count.
    /// `shown` is that of [`Self::make_room`], `borrowed` has the buffers whose textures the
    /// images of the surfaces borrow: a surface that waits for a texture has the image of
    /// another buffer until then. The others stay in both, as a surface goes on to show a
    /// buffer that its client has destroyed.
    #[allow(clippy::mutable_key_type)] // see `make_room()`
    fn take_unshown<'a>(
        &mut self,
        dead: &mut Vec<ObjectId>,
        shown: &'a HashMap<ObjectId, ObjectId>,
        borrowed: impl Iterator<Item = &'a ObjectId>,
    ) -> Vec<ObjectId> {
        if dead.is_empty() {
            return Vec::new();
        }
        let needed: HashSet<&ObjectId> = shown.values().chain(borrowed).collect();
        let unshown: Vec<ObjectId> = dead.extract_if(.., |buffer| !needed.contains(buffer)).collect();
        for buffer in &unshown {
            self.pixels.remove(buffer);
        }
        unshown
    }
}

/// The copies of the surfaces that do not show a buffer whole and the way it is, and what they take
/// of the limit. `T` is what a surface has them in: [`Targets`], except in tests.
#[derive(Default)]
struct Copies<T> {
    /// By the id of the surface.
    current: HashMap<ObjectId, SurfaceCopies<T>>,
    /// Those that no surface needs anymore, with the pixels that still count. The frame before may
    /// have shown them, so they are freed after the next.
    dead: Vec<(T, usize)>,
    /// Some take less than they did, or are gone.
    made_room: bool,
}

/// Two textures that are drawn into in turn.
struct SurfaceCopies<T> {
    targets: T,
    /// What was drawn last counts as this many pixels, and has no more.
    drawn: usize,
    counted: usize,
}

impl<T: Default> Copies<T> {
    /// What to draw the next copy for a surface into, which has at most this many pixels. Counts it, if
    /// there is room.
    ///
    /// Of the two textures, one is replaced if its size is another, and the other one stays as it
    /// is until the next copy. The limit can have been lowered: what takes no more than before may
    /// go on.
    fn reserve(&mut self, count: &mut BufferCount, surface: &ObjectId, pixels: usize) -> Result<&mut T, RefusalReason> {
        let (drawn, counted) = self.current.get(surface).map_or((0, 0), |copies| (copies.drawn, copies.counted));
        let needed = pixels.saturating_add(pixels.max(drawn));
        if needed > counted && !count.has_room(needed - counted) {
            return Err(RefusalReason::MemoryLimit);
        }
        count.copied = count.copied - counted + needed;
        self.made_room |= needed < counted;
        let new = || SurfaceCopies { targets: T::default(), drawn: 0, counted: 0 };
        let copies = self.current.entry(surface.clone()).or_insert_with(new);
        (copies.drawn, copies.counted) = (pixels, needed);
        Ok(&mut copies.targets)
    }

    /// The surface shows something else from the next frame on. Tells whether it had copies.
    fn forget(&mut self, surface: &ObjectId) -> bool {
        let copies = self.current.remove(surface);
        let had_copies = copies.is_some();
        self.dead.extend(copies.map(|copies| (copies.targets, copies.counted)));
        had_copies
    }

    /// Stops to count those that go after the frame.
    fn make_room(&mut self, count: &mut BufferCount) {
        for (_, counted) in &mut self.dead {
            count.copied -= std::mem::take(counted);
        }
    }

    /// Those that nothing shows anymore, once there was a frame.
    fn take_dead(&mut self, count: &mut BufferCount) -> Vec<T> {
        self.make_room(count);
        self.made_room |= !self.dead.is_empty();
        self.dead.drain(..).map(|(targets, _)| targets).collect()
    }
}

/// The buffers of the driver's protocol that something is kept for.
///
/// The driver creates and destroys them without smithay, which therefore does not tell when
/// they are gone. wayland-backend knows: it has libwayland tell it when a `wl_resource` that
/// is not its own is destroyed, by its client or together with it, from the moment it first
/// gets to see it. The ids are good as keys because they are of that one object: another
/// buffer that gets the same number in the protocol, or the same address, has another id.
///
/// `Contents` is what gives access to the content and keeps it: an `EGLImage`, except in tests.
#[cfg(feature = "bind-wayland-display")]
struct DriverBuffers<Contents> {
    /// What is held, from the commit of the buffer until it is destroyed and not needed anymore.
    /// All that are in here are counted, whether they have a texture or not.
    held: HashMap<ObjectId, Contents>,
    /// Those of them that were not gone when that was last asked.
    existing: Vec<ObjectId>,
}

#[cfg(feature = "bind-wayland-display")]
impl<Contents> DriverBuffers<Contents> {
    fn new() -> Self {
        Self { held: HashMap::new(), existing: Vec::new() }
    }

    /// What is held of a buffer. If that is nothing yet, `read` is asked for the width, the height
    /// and the contents, which it can only tell while the buffer exists, and they are held and
    /// counted if there is room.
    fn hold(
        &mut self,
        count: &mut BufferCount,
        buffer: &ObjectId,
        read: impl FnOnce() -> Option<(usize, usize, Contents)>,
    ) -> Option<&Contents> {
        if !self.held.contains_key(buffer) {
            let (width, height, contents) = read()?;
            count.admit(width, height).ok()?;
            count.pixels.insert(buffer.clone(), width * height);
            self.existing.push(buffer.clone());
            self.held.insert(buffer.clone(), contents);
        }
        self.held.get(buffer)
    }

    /// Takes out those that are gone. This is asked all the time, and reads one flag for
    /// each buffer: `Resource::is_alive()` would take a lock for each.
    fn take_gone(&mut self) -> Vec<ObjectId> {
        self.existing.extract_if(.., |buffer| buffer.as_ptr().is_null()).collect()
    }
}

/// Has `hold` called with every buffer that a client commits to this surface, while the buffer
/// still exists. The commit may be one that waits for the parent of the surface.
pub fn hold_committed_buffers<D: 'static>(surface: &WlSurface, hold: fn(&mut D, &WlBuffer)) {
    add_pre_commit_hook::<D, _>(surface, move |state, _, surface| {
        with_states(surface, |states| {
            if let Some(BufferAssignment::NewBuffer(buffer)) =
                &states.cached_state.get::<SurfaceAttributes>().pending().buffer
            {
                hold(state, buffer);
            }
        });
    });
}

/// How many buffers can stand in for destroyed ones at a time, not counting those that the commit
/// being applied replaces. Each has a file descriptor, and clients have no reason to destroy what
/// they are about to show.
pub const MAX_STAND_INS: usize = 256;

/// The buffers of our own that smithay has in place of destroyed buffers of the driver's protocol,
/// see [`stand_in_for_destroyed`].
#[derive(Default)]
pub struct StandIns {
    /// By the id of the stand-in: the buffer whose content it shows, and what tells whether
    /// anything still has the stand-in.
    contents: HashMap<ObjectId, (ObjectId, WeakDmabuf)>,
}

impl StandIns {
    /// The buffer whose content this one shows: itself, unless it stands in for another.
    pub fn content_of(&self, buffer: ObjectId) -> ObjectId {
        self.contents.get(&buffer).map_or(buffer, |(content, _)| content.clone())
    }

    /// How many there are. Those that no surface has anymore are gone by themselves.
    pub fn len(&mut self) -> usize {
        self.contents.retain(|_, (_, stand_in)| !stand_in.is_gone());
        self.contents.len()
    }

    /// Nothing is kept for this buffer anymore, so nothing can show its content.
    fn forget(&mut self, content: &ObjectId) {
        self.contents.retain(|_, (other, stand_in)| other != content && !stand_in.is_gone());
    }

    /// How many of them the surfaces of this tree let go of in `on_commit_buffer_handler()`,
    /// because the commit that is being applied has another buffer for them or takes theirs away.
    /// No two surfaces have the same one.
    fn leaving(&mut self, surface: &WlSurface) -> usize {
        // This is asked for every commit, and hardly ever are there any.
        if self.len() == 0 {
            return 0;
        }
        let mut leaving = 0;
        with_surface_tree_upward(
            surface,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |_, states, _| {
                // Without this the surface keeps what it has.
                if states.cached_state.get::<SurfaceAttributes>().current().buffer.is_none() {
                    return;
                }
                let Some(data) = states.data_map.get::<RendererSurfaceStateUserData>() else { return };
                let data = data.lock().unwrap();
                leaving += usize::from(data.buffer().is_some_and(|shown| self.contents.contains_key(&shown.id())));
            },
            |_, _, _| true,
        );
        leaving
    }

    /// A buffer that smithay takes for one of this size, for a surface that is to show the content
    /// of `buffer`. `None` if there are too many, not counting the `leaving` ones that go with the
    /// commit this one is for, or without a free file descriptor.
    fn create<D>(
        &mut self,
        display: &DisplayHandle,
        surface: &WlSurface,
        buffer: &WlBuffer,
        (width, height): (i32, i32),
        leaving: usize,
    ) -> Option<WlBuffer>
    where
        D: Dispatch<WlBuffer, Dmabuf> + 'static,
    {
        if width <= 0 || height <= 0 || self.len().saturating_sub(leaving) >= MAX_STAND_INS {
            return None;
        }
        // smithay asks a dmabuf for its size, and nothing else is asked of this one: its content
        // is that of `buffer`, which the importer has. It wants a file descriptor all the same.
        let nothing = File::open("/dev/null").ok()?;
        let mut dmabuf = Dmabuf::builder((width, height), Fourcc::Argb8888, Modifier::Invalid, DmabufFlags::empty());
        dmabuf.add_plane(nothing.into(), 0, 0, (width as u32).saturating_mul(4));
        let dmabuf = dmabuf.build()?;
        let weak = dmabuf.weak();
        // The client is never told about this object, and it is destroyed before anything can be
        // sent for it, like the release when the surface shows something else. What a `WlBuffer`
        // was created with stays with it, so smithay still finds the dmabuf.
        let client = surface.client()?;
        let stand_in = client.create_resource::<WlBuffer, Dmabuf, D>(display, 1, dmabuf).ok()?;
        display.backend_handle().destroy_object::<D>(&stand_in.id()).ok()?;
        self.contents.insert(stand_in.id(), (buffer.id(), weak));
        Some(stand_in)
    }
}

/// Puts buffers of our own in place of the destroyed buffers that are about to become what the
/// surfaces of this tree show. To be called for a commit before `on_commit_buffer_handler()`.
///
/// A commit of a synchronized subsurface is applied when its parent commits, and the client may
/// have destroyed the buffer by then. smithay 0.7.0 cannot ask the driver for the size of a
/// destroyed buffer of its protocol anymore, and takes everything from the surface instead.
/// `size_of` tells the width and height of such a buffer if its content is held; the surface then
/// gets a buffer that only says this size, with everything else of the commit as it is.
///
/// smithay lets go of what the surfaces showed so far only after this, and there is no way to have
/// it do so before. Those stand-ins do not count, or a commit that replaces many of them would find
/// no room. Until `on_commit_buffer_handler()` has run there can thus be twice [`MAX_STAND_INS`],
/// when as many as there may be are all replaced, and never more than [`MAX_STAND_INS`] afterwards.
pub fn stand_in_for_destroyed<D>(
    surface: &WlSurface,
    display: &DisplayHandle,
    stand_ins: &mut StandIns,
    size_of: impl Fn(&ObjectId) -> Option<(i32, i32)>,
) where
    D: Dispatch<WlBuffer, Dmabuf> + 'static,
{
    // Nothing is applied by this commit.
    if is_sync_subsurface(surface) {
        return;
    }
    // Before the first new one is made, as a surface further up in the tree makes room as well.
    let leaving = stand_ins.leaving(surface);
    with_surface_tree_upward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |surface, states, _| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let Some(BufferAssignment::NewBuffer(buffer)) = &mut attributes.current().buffer else { return };
            if buffer.is_alive() {
                return;
            }
            let Some(size) = size_of(&buffer.id()) else { return };
            if let Some(stand_in) = stand_ins.create::<D>(display, surface, buffer, size, leaving) {
                *buffer = stand_in;
            }
        },
        |_, _, _| true,
    );
}

/// The pass of a [`GpuImporter`], made if there is none yet, with what converts NV12 if that `is_nv12`.
///
/// # Safety
///
/// The context the importer was made in has to be current, and the pass may only be dropped while it is.
unsafe fn ready_pass<'a>(
    pass: &'a OnceCell<Result<Pass, String>>,
    gl: &gl::Gles2,
    is_nv12: bool,
) -> Result<&'a Pass, String> {
    let pass = pass.get_or_init(|| Pass::new(gl.clone())).as_ref().map_err(String::clone)?;
    if is_nv12 {
        pass.prepare_nv12()?;
    }
    Ok(pass)
}

impl GpuImporter {
    /// Looks at the OpenGL context that is current.
    ///
    /// # Safety
    ///
    /// `get_proc_address` has to resolve the functions of the current context, and
    /// [`Self::import`] may only be called while that context is current. The importer can be
    /// dropped at any time on this thread, as long as a `wl_display` that was given to
    /// [`Self::bind_wayland_display`] exists: if another context is current, or none, the
    /// textures are left to the end of theirs.
    pub unsafe fn new(get_proc_address: &dyn Fn(&CStr) -> *const c_void) -> Result<Self, String> {
        use egl_ffi::egl;

        load_egl()?;
        egl_ffi::make_sure_egl_is_loaded().map_err(|e| e.to_string())?;
        let display = egl::GetCurrentDisplay();
        let context = egl::GetCurrentContext();
        if display == egl::NO_DISPLAY || context == egl::NO_CONTEXT {
            return Err("Slint does not render with EGL".into());
        }

        // smithay wants to know a config of the display. It only looks at it, so any will do
        // when the context was created without one.
        let mut config_id = 0;
        egl::QueryContext(display, context, egl::CONFIG_ID as i32, &mut config_id);
        let attributes = [egl::CONFIG_ID as i32, config_id, egl::NONE as i32];
        let mut config = std::ptr::null();
        let mut count = 0;
        if config_id == 0
            || egl::ChooseConfig(display, attributes.as_ptr(), &mut config, 1, &mut count) == 0
            || count == 0
        {
            egl::GetConfigs(display, &mut config, 1, &mut count);
        }
        if config.is_null() {
            return Err("the EGL display has no configuration".into());
        }
        let egl = EGLDisplay::from_raw(display, config).map_err(|e| e.to_string())?;

        let gl = gl::Gles2::load_with(|name| match std::ffi::CString::new(name) {
            Ok(name) => get_proc_address(&name),
            Err(_) => std::ptr::null(),
        });
        let extensions = gl.GetString(gl::EXTENSIONS);
        let has_egl_image = !extensions.is_null()
            && CStr::from_ptr(extensions.cast()).to_string_lossy().split(' ').any(|e| e == "GL_OES_EGL_image");
        if !has_egl_image || !gl.EGLImageTargetTexture2DOES.is_loaded() {
            return Err("OpenGL cannot use EGL images as textures".into());
        }

        Ok(Self {
            egl,
            context,
            gl,
            dmabuf_images: HashMap::new(),
            textures: HashMap::new(),
            count: BufferCount { pixels: HashMap::new(), copied: 0, pixel_limit: DEFAULT_GPU_MEMORY_LIMIT / 4 },
            copies: Copies::default(),
            pass: OnceCell::new(),
            failure_reported: false,
            nv12_failure_reported: false,
            no_texture_reported: [false; 2],
            dmabuf_faults_reported: Cell::new(0),
            #[cfg(feature = "bind-wayland-display")]
            reader: None,
            #[cfg(feature = "bind-wayland-display")]
            driver_buffers: DriverBuffers::new(),
            stand_ins: StandIns::default(),
        })
    }

    /// Whether the OpenGL context that is current is the one the textures are in. In any other,
    /// like that of another window, their names are those of something else.
    pub fn is_current(&self) -> bool {
        // SAFETY: EGL is loaded, and this only asks for the state of the thread.
        unsafe { egl_ffi::egl::GetCurrentContext() == self.context }
    }

    /// What to tell clients about dmabufs, or why they cannot use any. The OpenGL context has to be
    /// current.
    pub fn dmabuf_support(&self) -> Result<DmabufSupport, String> {
        let device = self.device();
        let node = device.as_ref().and_then(|device| device.try_get_render_node().ok().flatten());
        let device_is_software = device.as_ref().is_some_and(EGLDevice::is_software);
        let is_software = renders_in_software(device_is_software, node.is_some(), self.renderer_name().as_deref())?;
        if is_software {
            return Err("Slint renders in software".into());
        }
        let nv12 = self.nv12_support();
        let formats = offered_formats(node.is_some(), self.egl.dmabuf_texture_formats().iter().copied(), &nv12)?;
        Ok(DmabufSupport { device: node.map(|node| node.dev_id()), formats, nv12 })
    }

    /// Whether NV12 can be shown, or why not. The OpenGL context has to be current.
    fn nv12_support(&self) -> Result<(), String> {
        self.nv12_facts().check()
    }

    /// What [`Self::nv12_support`] goes by. The OpenGL context has to be current.
    fn nv12_facts(&self) -> Nv12Facts<'_> {
        Nv12Facts {
            planes: egl_planes::can_import_planes(&self.egl),
            // What smithay calls render formats is what is not external only. The pass reads the planes
            // as `GL_TEXTURE_2D`, which those would not be.
            textures: self.egl.dmabuf_render_formats(),
            trial: self.try_nv12(),
            // SAFETY: the context is current.
            program: unsafe { ready_pass(&self.pass, &self.gl, true) }.map(|_| ()),
        }
    }

    /// Imports a buffer of our own in NV12 and makes textures of its planes, or tells what fails. The
    /// driver may take the memory of one device and not of another, so one that works is enough.
    ///
    /// `None` if there is no memory to try it with, which takes permissions the compositor need not
    /// have. Nothing is drawn: llvmpipe crashes when it reads memory of a foreign device that it had
    /// imported without an error. The OpenGL context has to be current.
    fn try_nv12(&self) -> Option<Result<(), String>> {
        // Rows and a beginning of chroma that suit every driver known, and memory to spare.
        const SIDE: i32 = 64;
        const STRIDE: u32 = 256;
        const CHROMA: u32 = STRIDE * SIDE as u32;

        let mut result = None;
        for file in egl_planes::small_dmabufs(2 * u64::from(CHROMA)) {
            let Ok(second) = file.try_clone() else { continue };
            let mut dmabuf = Dmabuf::builder((SIDE, SIDE), NV12.code, NV12.modifier, DmabufFlags::empty());
            dmabuf.add_plane(file, 0, 0, STRIDE);
            dmabuf.add_plane(second, 1, CHROMA, STRIDE);
            let Some(dmabuf) = dmabuf.build() else { continue };
            let tried = self.import_planes(&dmabuf).and_then(|images| {
                let textures = self.nv12_textures(images);
                self.destroy_image(images);
                let textures = textures.ok_or("OpenGL makes no texture of a plane of a dmabuf")?;
                // SAFETY: the context is current, and nothing has seen these.
                unsafe { self.gl.DeleteTextures(2, textures.map(NonZeroU32::get).as_ptr()) };
                Ok(())
            });
            if tried.is_ok() {
                return Some(tried);
            }
            result = Some(tried);
        }
        result
    }

    /// The device of the EGL display, if the driver names it.
    ///
    /// Mesa before 26.2.4 forgets it when anybody asks for a display that is initialized already,
    /// as Slint does for every window it creates, a window that is shown again included. All of
    /// them have the same display, so what it said before still holds.
    pub fn device(&self) -> Option<EGLDevice> {
        static KNOWN: Mutex<Vec<(usize, EGLDevice)>> = Mutex::new(Vec::new());

        let display = **self.egl.get_display_handle() as usize;
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(device) = EGLDevice::device_for_display(&self.egl) {
            known.retain(|(other, _)| *other != display);
            known.push((display, device));
        }
        known.iter().find(|(other, _)| *other == display).map(|(_, device)| device.clone())
    }

    /// What the OpenGL context that is current says it draws with.
    fn renderer_name(&self) -> Option<String> {
        // SAFETY: the function was loaded for this context, and the string it returns stays.
        unsafe {
            let name = self.gl.GetString(gl::RENDERER);
            (!name.is_null()).then(|| CStr::from_ptr(name.cast()).to_string_lossy().into_owned())
        }
    }

    /// Lets the EGL of the driver offer its own protocol for buffers to clients.
    #[cfg(feature = "bind-wayland-display")]
    pub fn bind_wayland_display(&mut self, display: &DisplayHandle) -> Result<(), String> {
        self.reader = Some(self.egl.bind_wl_display(display).map_err(|e| e.to_string())?);
        Ok(())
    }

    #[cfg(not(feature = "bind-wayland-display"))]
    pub fn bind_wayland_display(&mut self, _display: &DisplayHandle) -> Result<(), String> {
        Err("built without the bind-wayland-display feature".into())
    }

    /// Whether the GPU takes this dmabuf. Does not need the OpenGL context.
    ///
    /// The result is to be passed to [`Self::register_dmabuf`] or [`Self::destroy_image`].
    ///
    /// An error with a reason means that the buffer is one too many or too large, one
    /// without that it is nothing the GPU can show.
    ///
    /// Why a buffer is nothing the GPU can show is printed, once for each kind of fault.
    pub fn check_dmabuf(&self, dmabuf: &Dmabuf) -> Result<DmabufImages, Option<RefusalReason>> {
        let (result, message) = self.check_dmabuf_with_message(dmabuf);
        if let Some(message) = message {
            report!("slint-wayland-compositor: {message}");
        }
        result
    }

    /// [`Self::check_dmabuf`], which prints what this returns beside its result.
    pub fn check_dmabuf_with_message(
        &self,
        dmabuf: &Dmabuf,
    ) -> (Result<DmabufImages, Option<RefusalReason>>, Option<String>) {
        let is_nv12 = dmabuf.format().code == Fourcc::Nv12;
        let refused = |fault, why: &str| (Err(None), self.first_fault(is_nv12, fault, why));
        match self.count.admit_dmabuf(dmabuf) {
            Ok(()) => {}
            Err(Some(reason)) => return (Err(Some(reason)), None),
            Err(None) => {
                let (fault, why) = fault_of(dmabuf);
                return refused(fault, why);
            }
        }
        let imported = if is_nv12 {
            self.import_planes(dmabuf).map_err(|error| (DmabufFault::PlaneImport, error))
        } else {
            let image = self.egl.create_image_from_dmabuf(dmabuf).map(DmabufImages::Rgb);
            image.map_err(|error| (DmabufFault::Import, format!("EGL cannot import it: {error}")))
        };
        match imported {
            Ok(images) => (Ok(images), None),
            Err((fault, why)) => refused(fault, &why),
        }
    }

    /// What to print about NV12 that is refused for these flags or for a modifier before there is
    /// a [`Dmabuf`] of it, see [`nv12::can_be_shown`]. `None` if that was said already.
    pub fn unshowable_nv12(&self, flags: u32) -> Option<String> {
        let (fault, why) = if DmabufFlags::from_bits_truncate(flags).contains(DmabufFlags::INTERLACED) {
            (DmabufFault::Interlaced, "it is interlaced")
        } else {
            (DmabufFault::Modifier, "it is not linear")
        };
        self.first_fault(true, fault, why)
    }

    /// The line about a refused dmabuf, if it is the first with this kind of fault. The text of
    /// `why` can have numbers of the client in it, so it is not what is told apart.
    fn first_fault(&self, is_nv12: bool, fault: DmabufFault, why: &str) -> Option<String> {
        let reported = self.dmabuf_faults_reported.get();
        let bit = 1 << fault as u16;
        if reported & bit != 0 {
            return None;
        }
        self.dmabuf_faults_reported.set(reported | bit);
        let what = if is_nv12 { "video in a dmabuf (NV12)" } else { "a dmabuf" };
        Some(format!("{what} of a client is refused, which is said once for this kind of fault: {why}"))
    }

    /// Both planes of an NV12 dmabuf, or why it is not taken.
    fn import_planes(&self, dmabuf: &Dmabuf) -> Result<DmabufImages, String> {
        let layout = nv12::layout(dmabuf).map_err(|refusal| format!("not a buffer that can be shown: {refusal:?}"))?;
        let luma = egl_planes::import_plane(&self.egl, &layout.luma, Fourcc::R8)?;
        match egl_planes::import_plane(&self.egl, &layout.chroma, Fourcc::Gr88) {
            Ok(chroma) => Ok(DmabufImages::Nv12 { luma, chroma }),
            Err(error) => {
                self.destroy_image(DmabufImages::Rgb(luma));
                Err(error)
            }
        }
    }

    /// Sets how much memory the buffers and the copies may take, at four bytes per pixel.
    pub fn set_memory_limit(&mut self, bytes: usize) {
        self.count.pixel_limit = bytes / 4;
    }

    /// Remembers what [`Self::check_dmabuf`] found out for the `wl_buffer` the dmabuf became.
    pub fn register_dmabuf(&mut self, buffer: ObjectId, images: DmabufImages, dmabuf: &Dmabuf) {
        self.count.pixels.insert(buffer.clone(), dmabuf.width() as usize * dmabuf.height() as usize);
        self.dmabuf_images.insert(buffer, images);
    }

    /// Takes hold of the content of a buffer of the driver's protocol, for when it is committed:
    /// its client may destroy it before Slint renders, and nobody gets at the content from then
    /// on. Does nothing for other buffers. Does not need the OpenGL context.
    #[cfg(feature = "bind-wayland-display")]
    pub fn hold(&mut self, buffer: &WlBuffer) {
        use smithay::backend::renderer::{buffer_type, BufferType};

        // Clients commit the same few buffers over and over: most are held already.
        if !self.knows(&buffer.id()) && matches!(buffer_type(buffer), Some(BufferType::Egl)) {
            self.driver_contents(buffer);
        }
    }

    #[cfg(not(feature = "bind-wayland-display"))]
    pub fn hold(&mut self, _buffer: &WlBuffer) {}

    /// What is held of a buffer of the driver's protocol, from now on if there was nothing yet.
    #[cfg(feature = "bind-wayland-display")]
    fn driver_contents(&mut self, buffer: &WlBuffer) -> Option<&smithay::backend::egl::EGLBuffer> {
        use smithay::backend::egl::Format;

        let Self { reader, driver_buffers, count, .. } = self;
        driver_buffers.hold(count, &buffer.id(), || {
            let contents = reader.as_ref()?.egl_buffer_contents(buffer).ok()?;
            // Video is not shown: what converts NV12 is for dmabufs.
            if !matches!(contents.format, Format::RGB | Format::RGBA) {
                return None;
            }
            Some((contents.size.w.max(0) as usize, contents.size.h.max(0) as usize, contents))
        })
    }

    /// See [`stand_in_for_destroyed`], which this is for the buffers whose content is held.
    pub fn stand_in_for_destroyed<D>(&mut self, surface: &WlSurface, display: &DisplayHandle)
    where
        D: Dispatch<WlBuffer, Dmabuf> + 'static,
    {
        #[cfg(feature = "bind-wayland-display")]
        let size_of = |buffer: &ObjectId| {
            let contents = self.driver_buffers.held.get(buffer)?;
            Some((contents.size.w, contents.size.h))
        };
        // No other buffer on the GPU needs to exist to be shown.
        #[cfg(not(feature = "bind-wayland-display"))]
        let size_of = |_: &ObjectId| None;
        stand_in_for_destroyed::<D>(surface, display, &mut self.stand_ins, size_of);
    }

    /// The buffer whose content this one shows: itself, unless it stands in for a destroyed one.
    /// What is kept and counted goes by the former.
    pub fn content_of(&self, buffer: ObjectId) -> ObjectId {
        self.stand_ins.content_of(buffer)
    }

    /// Whether anything is kept for a buffer.
    pub fn knows(&self, buffer: &ObjectId) -> bool {
        #[cfg(feature = "bind-wayland-display")]
        if self.driver_buffers.held.contains_key(buffer) {
            return true;
        }
        self.dmabuf_images.contains_key(buffer) || self.textures.contains_key(buffer)
    }

    /// The image of a buffer, if it has a texture already. There is none for NV12, of which only
    /// [`Self::draw_copy`] makes one.
    pub fn image(&self, buffer: &ObjectId) -> Option<Image> {
        match &self.textures.get(buffer)?.content {
            Content::Rgb { image, .. } => Some(image.clone()),
            Content::Nv12 { .. } => None,
        }
    }

    /// Creates the textures of a buffer, and its image if it can have one. Tells whether it has the
    /// textures. The OpenGL context has to be current.
    pub fn import(&mut self, buffer: &WlBuffer) -> bool {
        let id = self.content_of(buffer.id());
        if !self.textures.contains_key(&id) {
            let Some(texture) = self.make_texture(buffer, &id) else {
                self.report_no_texture(&id);
                return false;
            };
            self.textures.insert(id, texture);
        }
        true
    }

    /// Says once for each kind of buffer that OpenGL refused one that EGL had taken. One that
    /// nothing is kept for is not about OpenGL, as with a driver's buffer that finds no room.
    fn report_no_texture(&mut self, buffer: &ObjectId) {
        if !self.knows(buffer) {
            return;
        }
        let is_nv12 = matches!(self.dmabuf_images.get(buffer), Some(DmabufImages::Nv12 { .. }));
        if !std::mem::replace(&mut self.no_texture_reported[usize::from(is_nv12)], true) {
            let what = if is_nv12 { "video in a buffer (NV12)" } else { "a buffer" };
            report!("slint-wayland-compositor: {what} on the GPU is not shown, as OpenGL makes no texture of it");
        }
    }

    /// `id` is that of the buffer whose content this one shows.
    fn make_texture(&mut self, buffer: &WlBuffer, id: &ObjectId) -> Option<Texture> {
        // A stand-in is a dmabuf only to smithay.
        let stands_in = *id != buffer.id();

        if let Some(dmabuf) = get_dmabuf(buffer).ok().filter(|_| !stands_in) {
            if !self.dmabuf_images.contains_key(id) {
                // Made for another importer: the images went with that when Slint stopped to render.
                let images = self.check_dmabuf(dmabuf).ok()?;
                self.register_dmabuf(id.clone(), images, dmabuf);
            }
            let (size, y_inverted) = (dmabuf.size(), dmabuf.y_inverted());
            let images = *self.dmabuf_images.get(id)?;
            return match images {
                DmabufImages::Rgb(egl_image) => {
                    let opaque = matches!(dmabuf.format().code, Fourcc::Xrgb8888 | Fourcc::Xbgr8888);
                    self.texture(egl_image, size.w, size.h, y_inverted, opaque)
                }
                DmabufImages::Nv12 { .. } => {
                    let size = (u32::try_from(size.w).ok()?, u32::try_from(size.h).ok()?);
                    let [luma, chroma] = self.nv12_textures(images)?;
                    Some(Texture { content: Content::Nv12 { luma, chroma }, size, y_inverted })
                }
            };
        }

        #[cfg(feature = "bind-wayland-display")]
        {
            use smithay::backend::egl::Format;
            // Held since the commit, unless there was no room then. If this fails below, it stays
            // held and counted until the buffer is destroyed, like a dmabuf.
            let contents = if stands_in { self.driver_buffers.held.get(id)? } else { self.driver_contents(buffer)? };
            let (egl_image, size) = (contents.image(0)?, contents.size);
            let (y_inverted, opaque) = (contents.y_inverted, contents.format == Format::RGB);
            self.texture(egl_image, size.w, size.h, y_inverted, opaque)
        }

        #[cfg(not(feature = "bind-wayland-display"))]
        None
    }

    /// The textures of both planes of NV12, luma first, or none.
    fn nv12_textures(&self, images: DmabufImages) -> Option<[NonZeroU32; 2]> {
        let DmabufImages::Nv12 { luma, chroma } = images else { return None };
        let (luma, _) = self.gl_texture(luma, false)?;
        let Some((chroma, _)) = self.gl_texture(chroma, false) else {
            // SAFETY: the context is current, and nothing has seen this one.
            unsafe { self.gl.DeleteTextures(1, &luma.get()) };
            return None;
        };
        Some([luma, chroma])
    }

    /// The texture and the image of a buffer with one plane. `opaque` is that of
    /// [`Self::gl_texture`].
    fn texture(&self, egl_image: EglImage, width: i32, height: i32, y_inverted: bool, opaque: bool) -> Option<Texture> {
        let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
        let (id, reads_alpha) = self.gl_texture(egl_image, opaque)?;
        let origin =
            if y_inverted { BorrowedOpenGLTextureOrigin::BottomLeft } else { BorrowedOpenGLTextureOrigin::TopLeft };
        // SAFETY: the texture is in the context Slint renders with, and exists until `forget()`
        // deletes it or that context ends. While the importer is used, `forget()` is only
        // called for buffers that are destroyed and whose texture no image of a surface borrows
        // anymore, and only after a frame before which the UI was told what is shown instead.
        // An image the application keeps for longer is not known here: it shows nothing, or
        // whatever texture has the name by then.
        let image = unsafe { BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(id, [width, height].into()) }
            .origin(origin)
            .build();
        let content = Content::Rgb { id, image, opaque, reads_alpha };
        Some(Texture { content, size: (width, height), y_inverted })
    }

    /// `opaque` is for formats without alpha. What their fourth byte holds is undefined, and
    /// some drivers hand it out as alpha: Vulkan of the Raspberry Pi 4 leaves it at zero,
    /// which made the window transparent. The swizzle that has it read as one came with OpenGL ES
    /// 3.0, and Slint may render with 2.0. Where it is refused, the texture is returned with
    /// `true`: its alpha is still read, and only a copy of [`Self::draw_copy`] is opaque.
    fn gl_texture(&self, egl_image: EglImage, opaque: bool) -> Option<(NonZeroU32, bool)> {
        // SAFETY: the context is current, and the binding Slint relies on is put back.
        unsafe {
            let mut previous = 0;
            self.gl.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut previous);
            // Errors that are pending are not about what follows.
            while self.gl.GetError() != gl::NO_ERROR {}
            let mut id = 0;
            self.gl.GenTextures(1, &mut id);
            self.gl.BindTexture(gl::TEXTURE_2D, id);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as i32);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::LINEAR as i32);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE as i32);
            self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE as i32);
            self.gl.EGLImageTargetTexture2DOES(gl::TEXTURE_2D, egl_image);
            let failed = self.gl.GetError() != gl::NO_ERROR;
            // This also takes the error of a refused swizzle off the context.
            let reads_alpha = opaque && !failed && {
                self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_SWIZZLE_A, gl::ONE as i32);
                self.gl.GetError() != gl::NO_ERROR
            };
            self.gl.BindTexture(gl::TEXTURE_2D, previous as u32);
            if failed {
                // A texture the driver did not fill would be shown as garbage or black.
                self.gl.DeleteTextures(1, &id);
                return None;
            }
            Some((NonZeroU32::new(id)?, reads_alpha))
        }
    }

    /// What is to be drawn of a buffer that has a texture, for a surface that shows it. `None` if
    /// the image of the buffer is right for the surface, which it never is for NV12, nor for a
    /// format without alpha where OpenGL reads one nonetheless (see [`Self::gl_texture`]).
    ///
    /// A copy is no larger than the surface is on an output with this scale: drawing it costs time for each
    /// pixel, and an item that shows the surface in that size has Slint sample a larger one at the same
    /// points. One that the UI enlarges, as with `transform-scale`, gets no more detail than the copy has:
    /// the compositor is not told at which size a surface is shown.
    pub fn part_to_draw(
        &self,
        buffer: &ObjectId,
        states: &SurfaceData,
        surface: &smithay::backend::renderer::utils::RendererSurfaceState,
        scale: f64,
    ) -> Option<GpuPart> {
        let texture = self.textures.get(buffer)?;
        let part = match texture.content {
            // Whether there is to be a copy does not depend on how large the surface is shown.
            Content::Rgb { reads_alpha: false, .. } => GpuPart::of(surface, texture.size),
            Content::Rgb { reads_alpha: true, .. } => GpuPart::or_whole(surface, texture.size),
            Content::Nv12 { .. } => GpuPart::or_whole(surface, texture.size).map(|part| part.in_nv12(states)),
        };
        part.map(|part| part.as_large_as_shown(surface, scale))
    }

    /// Draws what a surface shows of a buffer into a texture of the surface, and returns the image
    /// of that. The OpenGL context has to be current, and the buffer has to have a texture. The
    /// image from before is good until the next call for the surface: this is to be called once
    /// for a frame, and the UI has to get the new image before that is rendered.
    ///
    /// An error with a reason means that there is no room, one without that it cannot be drawn,
    /// which is reported once. The surface is then not to have copies anymore: it shows the image of
    /// the buffer, or nothing if that has none.
    pub fn draw_copy(
        &mut self,
        surface: &ObjectId,
        buffer: &ObjectId,
        part: &GpuPart,
    ) -> Result<Image, Option<RefusalReason>> {
        let Self { gl, textures, count, copies, pass, .. } = self;
        let texture = textures.get(buffer).ok_or(None)?;
        let (width, height) = part.size();
        let (size, corners) = (texture.size, part.corners(texture.y_inverted));
        let is_nv12 = matches!(texture.content, Content::Nv12 { .. });
        // Before anything is reserved: what cannot be drawn does not lack room.
        // SAFETY: the context is current, and `drop()` leaves the pass alone if it is not then.
        let drawn = match unsafe { ready_pass(pass, gl, is_nv12) } {
            Ok(pass) => {
                // Counted as if it were shown in its full size: a surface that grows would otherwise
                // vanish if others had taken the room meanwhile.
                let targets = copies.reserve(count, surface, part.most_pixels()).map_err(Some)?;
                // SAFETY: the context is current, `gl_texture()` made the textures in it, and all
                // targets are of this pass.
                unsafe {
                    match texture.content {
                        Content::Rgb { id, opaque, .. } => {
                            let source = gpu_pass::Source { texture: id, size, opaque };
                            pass.draw(&source, &corners, targets, (width, height))
                        }
                        Content::Nv12 { luma, chroma } => {
                            let matrix = part.matrix().unwrap_or_else(|| Matrix::for_size(size));
                            let source = Nv12Source { luma, chroma, size, matrix };
                            pass.draw_nv12(&source, &corners, targets, (width, height))
                        }
                    }
                }
            }
            Err(error) => Err(error),
        };
        match drawn {
            // SAFETY: the texture is in the context Slint renders with. It exists until it is
            // drawn into or replaced in the second call from now on, or a frame was rendered after
            // `forget_copies()`: the UI was told about another image before either.
            Ok(id) => Ok(unsafe { BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(id, [width, height].into()) }
                .origin(BorrowedOpenGLTextureOrigin::TopLeft)
                .build()),
            Err(error) if is_nv12 => {
                if !std::mem::replace(&mut self.nv12_failure_reported, true) {
                    report!(
                        "slint-wayland-compositor: video in buffers on the GPU (NV12) is not shown, as it cannot be \
                         converted: {error}"
                    );
                }
                Err(None)
            }
            Err(error) => {
                if !std::mem::replace(&mut self.failure_reported, true) {
                    report!(
                        "slint-wayland-compositor: buffers on the GPU are shown whole and the way they are, also \
                         where clients crop, rotate or flip them, and those without alpha may be shown translucent, \
                         as no copy of them can be drawn: {error}"
                    );
                }
                Err(None)
            }
        }
    }

    /// The image of a surface is not one of [`Self::draw_copy`] anymore. Tells whether there is
    /// anything for [`Self::forget_unshown`] to free after the next frame.
    pub fn forget_copies(&mut self, surface: &ObjectId) -> bool {
        self.copies.forget(surface)
    }

    /// The buffers of the driver's protocol that are gone since this was last asked, for
    /// [`Self::forget_unshown`]. Does not need the OpenGL context.
    #[cfg(feature = "bind-wayland-display")]
    pub fn take_gone_driver_buffers(&mut self) -> Vec<ObjectId> {
        self.driver_buffers.take_gone()
    }

    #[cfg(not(feature = "bind-wayland-display"))]
    pub fn take_gone_driver_buffers(&mut self) -> Vec<ObjectId> {
        Vec::new()
    }

    /// Stops to count those of the destroyed buffers that [`Self::forget_unshown`] will free
    /// after the frame, so that they do not take the room of what is imported for it. `shown`
    /// has the buffer on the GPU of each surface that shows one, or will in this frame.
    #[allow(clippy::mutable_key_type)] // see `BufferCount::make_room()`
    pub fn make_room(&mut self, dead: &[ObjectId], shown: &HashMap<ObjectId, ObjectId>) {
        self.count.make_room(dead, shown);
        self.copies.make_room(&mut self.count);
    }

    /// Frees what belongs to those of the destroyed buffers that no surface shows, and takes
    /// them out of `dead`. `shown` has the buffer on the GPU of each surface that shows one,
    /// `borrowed` those the images of the surfaces were made of. Frees the copies that no surface
    /// shows as well. Tells whether there is more room than when this was last called.
    #[allow(clippy::mutable_key_type)] // see `BufferCount::make_room()`
    pub fn forget_unshown<'a>(
        &mut self,
        dead: &mut Vec<ObjectId>,
        shown: &'a HashMap<ObjectId, ObjectId>,
        borrowed: impl Iterator<Item = &'a ObjectId>,
    ) -> bool {
        let unshown = self.count.take_unshown(dead, shown, borrowed);
        for buffer in &unshown {
            self.forget(buffer);
        }
        let copies = self.copies.take_dead(&mut self.count);
        self.delete_copies(copies);
        std::mem::take(&mut self.copies.made_room) || !unshown.is_empty()
    }

    /// Like the textures of buffers, they stay until their context ends if that is not current.
    fn delete_copies(&self, copies: Vec<Targets>) {
        let Some(Ok(pass)) = self.pass.get().filter(|_| !copies.is_empty() && self.is_current()) else { return };
        for mut targets in copies {
            // SAFETY: the context is current, and nothing shows these anymore.
            unsafe { targets.delete(pass) };
        }
    }

    /// Frees what belongs to a buffer. No image of it may be drawn anymore. If the OpenGL
    /// context of the texture is not the current one, the texture stays until that ends.
    fn forget(&mut self, buffer: &ObjectId) {
        if let Some(texture) = self.textures.remove(buffer) {
            if self.is_current() {
                for id in texture.content.textures() {
                    // SAFETY: the texture is one of ours, in the context that is current.
                    unsafe { self.gl.DeleteTextures(1, &id.get()) };
                }
            }
        }
        if let Some(images) = self.dmabuf_images.remove(buffer) {
            self.destroy_image(images);
        }
        // This destroys its `EGLImage`.
        #[cfg(feature = "bind-wayland-display")]
        self.driver_buffers.held.remove(buffer);
        self.stand_ins.forget(buffer);
    }

    pub fn destroy_image(&self, images: DmabufImages) {
        let (first, second) = match images {
            DmabufImages::Rgb(image) => (image, None),
            DmabufImages::Nv12 { luma, chroma } => (luma, Some(chroma)),
        };
        for image in std::iter::once(first).chain(second) {
            // SAFETY: the image was created on this display and is not used anymore. This needs no
            // context, and a texture that was made of the image keeps the memory by itself.
            unsafe { egl_ffi::egl::DestroyImageKHR(**self.egl.get_display_handle(), image) };
        }
    }
}

/// For tests without a dmabuf, which takes a driver: an ordinary texture is as good to OpenGL.
#[cfg(test)]
impl GpuImporter {
    pub fn add_texture(&mut self, buffer: ObjectId, id: NonZeroU32, size: (u32, u32), y_inverted: bool, opaque: bool) {
        // SAFETY: nothing draws the image in these tests.
        let image = unsafe { BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(id, size.into()) }.build();
        self.add_content(buffer, Content::Rgb { id, image, opaque, reads_alpha: false }, size, y_inverted);
    }

    /// What `import()` does for a buffer without alpha, whose `EGLImage` is all that matters here.
    /// Tells whether there is a texture.
    pub fn add_opaque_image(&mut self, buffer: ObjectId, egl_image: EglImage, size: (u32, u32)) -> bool {
        let Some(texture) = self.texture(egl_image, size.0 as i32, size.1 as i32, false, true) else { return false };
        self.count.pixels.insert(buffer.clone(), (size.0 * size.1) as usize);
        self.textures.insert(buffer, texture);
        true
    }

    /// Has the context refuse what `glTexParameteri` of these functions refuses.
    pub fn set_functions(&mut self, gl: gl::Gles2) {
        self.gl = gl;
    }

    /// The planes of a picture in NV12, luma first.
    pub fn add_nv12(&mut self, buffer: ObjectId, [luma, chroma]: [NonZeroU32; 2], size: (u32, u32), y_inverted: bool) {
        self.add_content(buffer, Content::Nv12 { luma, chroma }, size, y_inverted);
    }

    fn add_content(&mut self, buffer: ObjectId, content: Content, size: (u32, u32), y_inverted: bool) {
        self.count.pixels.insert(buffer.clone(), (size.0 * size.1) as usize);
        self.textures.insert(buffer, Texture { content, size, y_inverted });
    }

    pub fn has_pass(&self) -> bool {
        self.pass.get().is_some()
    }

    /// Has the pass fail from now on.
    pub fn break_pass(&mut self) {
        self.pass = OnceCell::from(Err("broken by a test".to_string()));
    }

    /// Has only the conversion of NV12 fail from now on.
    pub fn break_nv12(&mut self) {
        // SAFETY: the context is current in these tests.
        let pass = unsafe { Pass::new(self.gl.clone()) }.unwrap();
        pass.break_nv12();
        self.pass = OnceCell::from(Ok(pass));
    }

    /// The textures of the copies of a surface, the one that was drawn last first.
    pub fn copies_of(&self, surface: &ObjectId) -> Vec<NonZeroU32> {
        self.copies.current.get(surface).map_or(Vec::new(), |copies| copies.targets.ids())
    }

    /// The pixels that count for copies, and for buffers.
    pub fn counted(&self) -> (usize, usize) {
        (self.count.copied, self.count.pixels.values().sum())
    }
}

impl Drop for GpuImporter {
    fn drop(&mut self) {
        let buffers = self.dmabuf_images.keys().chain(self.textures.keys());
        // Before the `reader` goes, which takes the driver's protocol off the `wl_display`.
        #[cfg(feature = "bind-wayland-display")]
        let buffers = buffers.chain(self.driver_buffers.held.keys());
        let buffers: Vec<ObjectId> = buffers.cloned().collect();
        for buffer in buffers {
            self.forget(&buffer);
        }
        let copies = std::mem::take(&mut self.copies);
        let current = copies.current.into_values().map(|copies| copies.targets);
        self.delete_copies(current.chain(copies.dead.into_iter().map(|(targets, _)| targets)).collect());
        if !self.is_current() {
            // Dropping it would delete what has the same names in another context.
            std::mem::forget(self.pass.take());
        }
    }
}

/// Dmabufs that have as much memory as they need, or not. A memfd stands in for the memory,
/// so no GPU is involved.
#[cfg(test)]
pub mod memory_tests {
    use std::os::fd::OwnedFd;

    use smithay::backend::allocator::{dmabuf::DmabufFlags, Modifier};

    use super::*;
    use crate::buffer::MAX_DIMENSION;

    /// Memory of this size. Nothing is written to it, so it takes none.
    pub fn memory(size: u64) -> File {
        // SAFETY: the name ends with a NUL byte, and the new descriptor belongs to nobody else.
        let file = unsafe {
            let fd = libc::memfd_create(c"dmabuf".as_ptr(), libc::MFD_CLOEXEC);
            assert!(fd >= 0, "{}", std::io::Error::last_os_error());
            File::from_raw_fd(fd)
        };
        file.set_len(size).unwrap();
        file
    }

    /// A tiled buffer, with a stride so small that smithay finds nothing wrong with it.
    fn dmabuf(memory: impl Into<OwnedFd>, width: i32, height: i32, offset: u32) -> Dmabuf {
        dmabuf_with_stride(memory, width, height, offset, 1)
    }

    fn dmabuf_with_stride(memory: impl Into<OwnedFd>, width: i32, height: i32, offset: u32, stride: u32) -> Dmabuf {
        let modifier = Modifier::Broadcom_vc4_t_tiled;
        let mut builder = Dmabuf::builder((width, height), Fourcc::Xrgb8888, modifier, DmabufFlags::empty());
        assert!(builder.add_plane(memory.into(), 0, offset, stride));
        builder.build().unwrap()
    }

    pub fn admit(dmabuf: &Dmabuf) -> Result<(), Option<RefusalReason>> {
        BufferCount { pixels: HashMap::new(), copied: 0, pixel_limit: DEFAULT_GPU_MEMORY_LIMIT / 4 }
            .admit_dmabuf(dmabuf)
    }

    #[test]
    fn dmabuf_with_exactly_enough_memory_is_taken() {
        assert_eq!(admit(&dmabuf(memory(64 * 32 * 4), 64, 32, 0)), Ok(()));
    }

    #[test]
    fn dmabuf_that_lacks_a_byte_is_refused() {
        assert_eq!(admit(&dmabuf(memory(64 * 32 * 4 - 1), 64, 32, 0)), Err(None));
    }

    #[test]
    fn offset_of_a_dmabuf_counts() {
        assert_eq!(admit(&dmabuf(memory(4096 + 64 * 32 * 4), 64, 32, 4096)), Ok(()));
        assert_eq!(admit(&dmabuf(memory(4096 + 64 * 32 * 4 - 1), 64, 32, 4096)), Err(None));
        assert_eq!(admit(&dmabuf(memory(64 * 32 * 4), 64, 32, u32::MAX)), Err(None));
    }

    #[test]
    fn stride_of_a_dmabuf_counts() {
        let stride = 64 * 4 + 256;
        let admit_with = |size, offset| admit(&dmabuf_with_stride(memory(size), 64, 32, offset, stride));
        let needed = u64::from(stride) * 32;
        assert_eq!(admit_with(64 * 32 * 4, 0), Err(None));
        assert_eq!(admit_with(needed - 1, 0), Err(None));
        assert_eq!(admit_with(needed, 0), Ok(()));
        assert_eq!(admit_with(needed + 4095, 4096), Err(None));
        assert_eq!(admit_with(needed + 4096, 4096), Ok(()));

        // What smithay lets through for a single plane with the number 1: a gigabyte of rows in
        // a megabyte of memory.
        assert_eq!(admit(&dmabuf_with_stride(memory(1 << 20), 64, 1024, 0, 1 << 20)), Err(None));
    }

    #[test]
    fn dmabuf_whose_size_is_not_told_is_left_to_the_gpu() {
        // A pipe has no size and no position.
        let (reader, _writer) = std::io::pipe().unwrap();
        assert_eq!(admit(&dmabuf(reader, 64, 32, 0)), Ok(()));
    }

    #[test]
    fn largest_dmabufs() {
        let (side, bytes) = (MAX_DIMENSION as i32, (MAX_DIMENSION * MAX_DIMENSION * 4) as u64);
        assert_eq!(admit(&dmabuf(memory(bytes), side, side, 0)), Ok(()));
        assert_eq!(admit(&dmabuf(memory(bytes - 1), side, side, 0)), Err(None));
        assert_eq!(admit(&dmabuf(memory(bytes), side + 1, 1, 0)), Err(Some(RefusalReason::TooLarge)));

        // Far beyond what is admitted: nothing overflows.
        assert!(!has_memory(&dmabuf(memory(bytes), i32::MAX, i32::MAX, u32::MAX)));
        assert!(!has_memory(&dmabuf_with_stride(memory(bytes), i32::MAX, i32::MAX, u32::MAX, u32::MAX)));
    }

    #[test]
    fn position_in_the_memory_is_at_the_start_afterwards() {
        let mut file = memory(64 * 32 * 4);
        let buffer = dmabuf(file.try_clone().unwrap(), 64, 32, 0);
        file.seek(SeekFrom::Start(5)).unwrap();
        assert_eq!(admit(&buffer), Ok(()));
        assert_eq!(file.stream_position().unwrap(), 0);
    }
}

/// Buffers made the way a driver makes them: with libwayland-server, behind the back of
/// wayland-server and smithay. `cargo test --lib --features bind-wayland-display` runs these.
#[cfg(all(test, feature = "bind-wayland-display"))]
mod tests {
    use std::ffi::c_int;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    use smithay::reexports::wayland_server::Display;

    use super::*;

    // The dependencies may have been built to open the library when they run.
    #[link(name = "wayland-server")]
    extern "C" {
        static wl_buffer_interface: c_void;
        fn wl_display_get_client_list(display: *mut c_void) -> *mut c_void;
        fn wl_client_from_link(link: *mut c_void) -> *mut c_void;
        fn wl_resource_create(client: *mut c_void, interface: *const c_void, version: c_int, id: u32) -> *mut c_void;
        fn wl_resource_set_implementation(
            resource: *mut c_void,
            requests: *const c_void,
            data: *mut c_void,
            destroyed: Option<extern "C" fn(*mut c_void)>,
        );
        fn wl_resource_destroy(resource: *mut c_void);
    }

    /// The handlers for the requests of `wl_buffer`, of which there is one.
    static REQUESTS: extern "C" fn(*mut c_void, *mut c_void) = destroy;

    extern "C" fn destroy(_client: *mut c_void, buffer: *mut c_void) {
        // SAFETY: libwayland calls this with the object the request is for.
        unsafe { wl_resource_destroy(buffer) };
    }

    /// The number a client gives to the first object it creates: 1 is its `wl_display`.
    const FIRST: u32 = 2;

    /// What `WlBuffer::id()` is for a new buffer of the only client when that attaches it.
    pub fn create_buffer(display: &DisplayHandle, number: u32) -> ObjectId {
        // SAFETY: the display has one client, so the first link is that of a client. The object
        // is a `wl_buffer`, and its handlers are there for good.
        unsafe {
            let list = wl_display_get_client_list(display.backend_handle().display_ptr().cast());
            // `struct wl_list` is the pointers to the previous and the next link.
            let [_, first] = *list.cast::<[*mut c_void; 2]>();
            let client = wl_client_from_link(first);
            let buffer = wl_resource_create(client, &raw const wl_buffer_interface, 1, number);
            assert!(!buffer.is_null());
            wl_resource_set_implementation(buffer, (&raw const REQUESTS).cast(), std::ptr::null_mut(), None);
            let id = ObjectId::from_ptr(WlBuffer::interface(), buffer.cast()).unwrap();
            assert_eq!(id, ObjectId::from_ptr(WlBuffer::interface(), buffer.cast()).unwrap());
            id
        }
    }

    /// A server with one client, which is nothing but its end of the connection.
    struct Fixture {
        display: Display<()>,
        client: UnixStream,
    }

    impl Fixture {
        fn new() -> Self {
            let display = Display::new().unwrap();
            let (client, server) = UnixStream::pair().unwrap();
            display.handle().insert_client(server, Arc::new(())).unwrap();
            Self { display, client }
        }

        fn create_buffer(&self, number: u32) -> ObjectId {
            create_buffer(&self.display.handle(), number)
        }

        /// Has the client send `wl_buffer.destroy`.
        fn destroy_buffer(&mut self, number: u32) {
            let size_and_opcode: u32 = 8 << 16;
            self.client.write_all(&[number.to_ne_bytes(), size_and_opcode.to_ne_bytes()].concat()).unwrap();
            self.dispatch();
        }

        fn dispatch(&mut self) {
            self.display.dispatch_clients(&mut ()).unwrap();
        }
    }

    /// With a pixel each.
    fn held<'a>(ids: impl IntoIterator<Item = &'a ObjectId>) -> DriverBuffers<()> {
        let mut buffers = DriverBuffers::new();
        for id in ids {
            buffers
                .hold(&mut BufferCount { pixels: HashMap::new(), copied: 0, pixel_limit: 1 }, id, || Some((1, 1, ())))
                .unwrap();
        }
        buffers
    }

    #[test]
    fn driver_buffer_is_gone_when_its_client_destroys_it() {
        let mut server = Fixture::new();
        let (first, second) = (server.create_buffer(FIRST), server.create_buffer(FIRST + 1));
        let mut buffers = held([&first, &second]);
        server.dispatch();
        assert_eq!(buffers.take_gone(), []);

        server.destroy_buffer(FIRST);
        assert_eq!(buffers.take_gone(), [first]);
        assert_eq!(buffers.take_gone(), [], "told once");
        assert_eq!(buffers.existing.len(), 1, "the other one is still there");
    }

    #[test]
    fn driver_buffers_are_gone_when_their_client_is() {
        let mut server = Fixture::new();
        let ids = [server.create_buffer(FIRST), server.create_buffer(FIRST + 1)];
        let mut buffers = held(&ids);
        assert_eq!(buffers.take_gone(), []);

        server.client.shutdown(std::net::Shutdown::Both).unwrap();
        server.dispatch();
        assert_eq!(buffers.take_gone(), ids);
    }

    #[test]
    #[allow(clippy::mutable_key_type)] // neither the hash nor `==` read what can change
    fn driver_buffer_is_not_taken_for_one_that_had_its_number() {
        let mut server = Fixture::new();
        let old = server.create_buffer(FIRST);
        let mut kept = HashMap::from([(old.clone(), "old")]);
        let mut buffers = held([&old]);
        server.destroy_buffer(FIRST);

        // Before anybody has looked: what is kept for the old one is still there.
        let new = server.create_buffer(FIRST);
        assert_eq!(new.protocol_id(), old.protocol_id());
        assert_ne!(new, old);
        assert_eq!(kept.get(&new), None);

        kept.insert(new.clone(), "new");
        buffers.existing.push(new.clone());
        assert_eq!(buffers.take_gone(), std::slice::from_ref(&old));
        kept.remove(&old);
        assert_eq!(kept.get(&new), Some(&"new"));
        assert_eq!(buffers.existing, [new]);
    }
}

/// What is held of the buffers a client commits. The client sends its requests, and the buffers
/// are made with libwayland-server like those above. Neither EGL nor OpenGL is there, so `Server`
/// does what `State` and [`GpuImporter`] do with their results.
#[cfg(all(test, feature = "bind-wayland-display"))]
#[allow(clippy::mutable_key_type)] // neither the hash nor `==` read what can change
mod hold_tests {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;
    use std::sync::Arc;

    use smithay::backend::renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state};
    use smithay::delegate_compositor;
    use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
    use smithay::reexports::wayland_server::protocol::wl_buffer;
    use smithay::reexports::wayland_server::{Client, DataInit, Display};
    use smithay::wayland::buffer::BufferHandler;
    use smithay::wayland::compositor::{CompositorClientState, CompositorHandler, CompositorState};

    use super::tests::create_buffer;
    use super::*;
    use crate::waiting_buffers::{self, WaitingBuffers};

    // The numbers the client gives its objects.
    const REGISTRY: u32 = 2;
    const COMPOSITOR: u32 = 3;
    const SURFACE: u32 = 4;
    const FIRST: u32 = 5;
    const SECOND: u32 = 6;
    // Only with `Fixture::with_child()`, where `SURFACE` is the parent.
    const SUBCOMPOSITOR: u32 = 7;
    const CHILD: u32 = 8;
    const SUBSURFACE: u32 = 9;

    /// The width and height the buffers have when smithay is to be told.
    const SIZE: (i32, i32) = (3, 2);

    struct Server {
        compositor_state: CompositorState,
        count: BufferCount,
        /// The contents are only there to be counted.
        buffers: DriverBuffers<Rc<()>>,
        content: Rc<()>,
        /// The buffer the surface shows, by the id of the surface, like `State::gpu_buffers`.
        shown: HashMap<ObjectId, ObjectId>,
        /// The surface the tests are about: the one that was created last.
        surface: Option<WlSurface>,
        /// What the surfaces got with the commits that were applied, which may be a stand-in.
        attached: HashMap<ObjectId, WlBuffer>,
        dead: Vec<ObjectId>,
        textures: HashSet<ObjectId>,
        waiting: WaitingBuffers,
        stand_ins: StandIns,
        handle: DisplayHandle,
    }

    impl Server {
        /// What is held of a buffer, which has one pixel. Nothing can be read of one that is gone.
        fn contents(&mut self, buffer: &WlBuffer) -> Option<&Rc<()>> {
            let id = buffer.id();
            let content = &self.content;
            self.buffers.hold(&mut self.count, &id, || (!id.as_ptr().is_null()).then(|| (1, 1, content.clone())))
        }

        /// How many buffers have their contents held, and how many are counted.
        fn kept(&self) -> (usize, usize) {
            assert_eq!(Rc::strong_count(&self.content) - 1, self.buffers.held.len());
            (self.buffers.held.len(), self.count.pixels.len())
        }
    }

    #[derive(Default)]
    struct ServerClient(CompositorClientState);

    impl ClientData for ServerClient {
        fn initialized(&self, _: ClientId) {}
        fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
    }

    impl BufferHandler for Server {
        fn buffer_destroyed(&mut self, _: &WlBuffer) {
            panic!("nobody tells about buffers of a driver");
        }
    }

    impl CompositorHandler for Server {
        fn compositor_state(&mut self) -> &mut CompositorState {
            &mut self.compositor_state
        }

        fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
            &client.get_data::<ServerClient>().unwrap().0
        }

        fn new_surface(&mut self, surface: &WlSurface) {
            hold_committed_buffers(surface, |server: &mut Self, buffer| {
                server.contents(buffer);
            });
            waiting_buffers::track_surface(surface, |server: &mut Self, buffer| {
                server.buffers.held.contains_key(buffer).then_some(&mut server.waiting)
            });
            self.surface = Some(surface.clone());
        }

        fn commit(&mut self, surface: &WlSurface) {
            let Self { buffers, stand_ins, shown, attached, .. } = self;
            stand_in_for_destroyed::<Self>(surface, &self.handle, stand_ins, |buffer| {
                buffers.held.contains_key(buffer).then_some(SIZE)
            });
            if !is_sync_subsurface(surface) {
                with_surface_tree_upward(
                    surface,
                    (),
                    |_, _, _| TraversalAction::DoChildren(()),
                    |surface, states, _| match &states.cached_state.get::<SurfaceAttributes>().current().buffer {
                        Some(BufferAssignment::NewBuffer(buffer)) => {
                            shown.insert(surface.id(), stand_ins.content_of(buffer.id()));
                            attached.insert(surface.id(), buffer.clone());
                        }
                        Some(BufferAssignment::Removed) => {
                            shown.remove(&surface.id());
                            attached.remove(&surface.id());
                        }
                        None => {}
                    },
                    |_, _, _| true,
                );
            }
            // Without EGL, smithay finds the size of no buffer of a driver, destroyed or not: of
            // those, it only gets to show the ones that have a stand-in.
            on_commit_buffer_handler::<Self>(surface);
        }

        fn destroyed(&mut self, surface: &WlSurface) {
            self.shown.remove(&surface.id());
            self.attached.remove(&surface.id());
            self.waiting.forget(surface);
        }
    }

    /// What a stand-in is to the server. Its client knows nothing of it and sends it nothing.
    impl Dispatch<WlBuffer, Dmabuf> for Server {
        fn request(
            _: &mut Self,
            _: &Client,
            _: &WlBuffer,
            _: wl_buffer::Request,
            _: &Dmabuf,
            _: &DisplayHandle,
            _: &mut DataInit<'_, Self>,
        ) {
            panic!("a request for a stand-in");
        }
    }

    delegate_compositor!(Server);

    struct Fixture {
        display: Display<Server>,
        server: Server,
        client: UnixStream,
        /// `FIRST` and `SECOND`.
        ids: [ObjectId; 2],
    }

    /// Dropping a display calls no `destroyed()`, and only there does smithay let go of what it
    /// keeps for a surface. So the client goes first.
    impl Drop for Fixture {
        fn drop(&mut self) {
            // Not after a failure, where a second panic would end the whole test run.
            if !std::thread::panicking() {
                let _ = self.client.shutdown(std::net::Shutdown::Both);
                let _ = self.display.dispatch_clients(&mut self.server);
            }
        }
    }

    impl Fixture {
        /// With room for this many buffers.
        fn new(room: usize) -> Self {
            let display = Display::new().unwrap();
            let (client, stream) = UnixStream::pair().unwrap();
            display.handle().insert_client(stream, Arc::new(ServerClient::default())).unwrap();
            let server = Server {
                compositor_state: CompositorState::new::<Server>(&display.handle()),
                count: BufferCount { pixels: HashMap::new(), copied: 0, pixel_limit: room },
                buffers: DriverBuffers::new(),
                content: Rc::new(()),
                shown: HashMap::new(),
                surface: None,
                attached: HashMap::new(),
                dead: Vec::new(),
                textures: HashSet::new(),
                waiting: WaitingBuffers::default(),
                stand_ins: StandIns::default(),
                handle: display.handle(),
            };
            let ids = [FIRST, SECOND].map(|_| ObjectId::null());
            let mut fixture = Self { display, server, client, ids };
            const GET_REGISTRY: u16 = 1;
            fixture.send(1, GET_REGISTRY, &[REGISTRY]);
            fixture.bind(1, b"wl_compositor", COMPOSITOR);
            fixture.send(COMPOSITOR, 0, &[SURFACE]);
            fixture.dispatch();
            assert!(fixture.server.surface.is_some());
            fixture.ids = [FIRST, SECOND].map(|number| create_buffer(&fixture.display.handle(), number));
            fixture
        }

        /// With a synchronized subsurface of the surface as well, which is what the tests are
        /// about then.
        fn with_child(room: usize) -> Self {
            let mut fixture = Self::new(room);
            let parent = fixture.server.surface.clone();
            fixture.bind(2, b"wl_subcompositor", SUBCOMPOSITOR);
            fixture.send(COMPOSITOR, 0, &[CHILD]);
            const GET_SUBSURFACE: u16 = 1;
            fixture.send(SUBCOMPOSITOR, GET_SUBSURFACE, &[SUBSURFACE, CHILD, SURFACE]);
            fixture.dispatch();
            assert_ne!(fixture.server.surface, parent);
            assert!(is_sync_subsurface(fixture.server.surface.as_ref().unwrap()));
            fixture
        }

        /// `wl_registry.bind` of the global with this number.
        fn bind(&mut self, global: u32, interface: &[u8], object: u32) {
            let length = interface.len() as u32 + 1;
            let mut text = interface.to_vec();
            text.resize(length.next_multiple_of(4) as usize, 0);
            let words = text.chunks(4).map(|word| u32::from_ne_bytes(word.try_into().unwrap()));
            self.send(REGISTRY, 0, &[&[global, length][..], &words.collect::<Vec<_>>(), &[1, object]].concat());
        }

        fn send(&mut self, object: u32, opcode: u16, arguments: &[u32]) {
            let size = 8 + 4 * arguments.len() as u32;
            let words = [&[object, size << 16 | u32::from(opcode)], arguments].concat();
            self.client.write_all(&words.iter().flat_map(|word| word.to_ne_bytes()).collect::<Vec<u8>>()).unwrap();
        }

        /// `wl_surface.attach` and `wl_surface.commit`.
        fn commit(&mut self, buffer: u32) {
            self.commit_to(SURFACE, buffer);
        }

        fn commit_to(&mut self, surface: u32, buffer: u32) {
            self.send(surface, 1, &[buffer, 0, 0]);
            self.send(surface, 6, &[]);
        }

        /// `wl_surface.commit` of the parent, with which what its child committed takes effect.
        fn commit_parent(&mut self) {
            self.send(SURFACE, 6, &[]);
        }

        /// The size smithay has for the surface, if it shows anything there.
        fn sized(&self) -> Option<(i32, i32)> {
            with_renderer_surface_state(self.server.surface.as_ref().unwrap(), |state| {
                state.buffer()?;
                state.surface_size().map(|size| (size.w, size.h))
            })
            .flatten()
        }

        fn destroy(&mut self, buffer: u32) {
            self.send(buffer, 0, &[]);
        }

        fn dispatch(&mut self) {
            self.display.dispatch_clients(&mut self.server).unwrap();
        }

        /// Reads the requests and renders. Tells whether the surface has a texture to show, which
        /// OpenGL refuses to make if `fails`.
        fn frame(&mut self, fails: bool) -> bool {
            self.dispatch();
            let server = &mut self.server;
            server.dead.extend(server.buffers.take_gone());
            server.waiting.sort_out(&mut server.dead);
            server.count.make_room(&server.dead, &server.shown);
            let mut shows = false;
            for (surface, buffer) in server.attached.clone() {
                // What a stand-in shows is held, or it would not be one.
                let content = server.stand_ins.content_of(buffer.id());
                let held = if content == buffer.id() {
                    server.contents(&buffer).is_some()
                } else {
                    server.buffers.held.contains_key(&content)
                };
                let has_texture = server.textures.contains(&content) || held && !fails;
                if has_texture {
                    server.textures.insert(content);
                } else {
                    server.shown.remove(&surface);
                }
                shows |= has_texture && server.surface.as_ref().is_some_and(|tested| tested.id() == surface);
            }
            for buffer in server.count.take_unshown(&mut server.dead, &server.shown, std::iter::empty()) {
                server.textures.remove(&buffer);
                assert!(server.buffers.held.remove(&buffer).is_some(), "given back once");
                server.stand_ins.forget(&buffer);
            }
            shows
        }
    }

    #[test]
    fn driver_buffer_destroyed_right_after_its_commit_is_shown() {
        let mut f = Fixture::new(1);
        f.commit(FIRST);
        f.destroy(FIRST);
        assert!(f.frame(false));
        assert_eq!(f.server.kept(), (1, 1));
        assert!(f.frame(false), "and stays");
        assert_eq!(f.server.kept(), (1, 1));

        f.commit(0);
        assert!(!f.frame(false));
        assert_eq!(f.server.kept(), (0, 0));
    }

    #[test]
    fn driver_buffer_counts_once_however_often_it_is_committed() {
        let mut f = Fixture::new(2);
        for _ in 0..3 {
            f.commit(FIRST);
            f.commit(FIRST);
            f.dispatch();
            assert_eq!(f.server.kept(), (1, 1));
            assert!(f.frame(false));
        }
        assert_eq!(f.server.buffers.existing.len(), 1);
        f.destroy(FIRST);
        f.commit(0);
        f.frame(false);
        assert_eq!(f.server.kept(), (0, 0));
    }

    #[test]
    fn driver_buffer_replaced_before_the_frame_is_given_back() {
        let mut f = Fixture::new(2);
        f.commit(FIRST);
        f.destroy(FIRST);
        f.commit(SECOND);
        f.dispatch();
        assert_eq!(f.server.kept(), (2, 2));
        assert!(f.frame(false));
        assert_eq!(f.server.kept(), (1, 1));
        assert_eq!(f.server.textures.len(), 1, "the first never got one");
    }

    #[test]
    fn driver_buffer_without_room_at_its_commit_is_tried_again_for_the_frame() {
        let mut f = Fixture::new(1);
        f.commit(FIRST);
        assert!(f.frame(false));
        // The first one still counts when the second is committed, but not in the frame.
        f.destroy(FIRST);
        f.commit(SECOND);
        f.dispatch();
        assert_eq!(f.server.kept(), (1, 1));
        assert!(f.frame(false));
        assert_eq!(f.server.kept(), (1, 1));
        f.destroy(SECOND);
        f.commit(0);
        f.frame(false);
        assert_eq!(f.server.kept(), (0, 0));
    }

    #[test]
    fn driver_buffer_that_never_finds_room_is_not_counted() {
        let mut f = Fixture::new(0);
        f.commit(FIRST);
        assert!(!f.frame(false));
        f.destroy(FIRST);
        assert!(!f.frame(false));
        assert_eq!(f.server.kept(), (0, 0));
        assert!(f.server.dead.is_empty());
    }

    #[test]
    fn driver_buffer_whose_import_fails_counts_until_it_is_destroyed() {
        let mut f = Fixture::new(1);
        f.commit(FIRST);
        assert!(!f.frame(true));
        assert_eq!(f.server.kept(), (1, 1));
        // Another try, which does not count it a second time.
        f.commit(FIRST);
        assert!(!f.frame(true));
        assert_eq!(f.server.kept(), (1, 1));
        f.destroy(FIRST);
        f.frame(true);
        assert_eq!(f.server.kept(), (0, 0));
        assert!(f.server.dead.is_empty());

        // Destroyed before it fails.
        f.commit(SECOND);
        f.destroy(SECOND);
        assert!(!f.frame(true));
        assert_eq!(f.server.kept(), (0, 0));
    }

    #[test]
    fn driver_buffer_destroyed_before_the_parent_commits_is_shown() {
        let mut f = Fixture::with_child(1);
        f.commit_to(CHILD, FIRST);
        f.destroy(FIRST);
        assert!(!f.frame(false), "the commit waits");
        assert_eq!(f.server.kept(), (1, 1));
        assert_eq!(f.sized(), None);

        f.commit_parent();
        assert!(f.frame(false));
        assert_eq!(f.sized(), Some(SIZE), "smithay shows the surface");
        assert_eq!(f.server.shown.values().collect::<Vec<_>>(), [&f.ids[0]], "with the content that is held");
        assert_eq!((f.server.kept(), f.server.stand_ins.len()), ((1, 1), 1));
        // It stays, however often the parent commits.
        f.commit_parent();
        assert!(f.frame(false));
        assert_eq!(f.sized(), Some(SIZE));
        assert_eq!((f.server.kept(), f.server.stand_ins.len()), ((1, 1), 1));

        // The surface shows something else: nothing.
        f.commit_to(CHILD, 0);
        f.commit_parent();
        assert!(!f.frame(false));
        assert_eq!(f.sized(), None);
        assert_eq!((f.server.kept(), f.server.stand_ins.len()), ((0, 0), 0));
        assert!(f.server.dead.is_empty());
    }

    #[test]
    fn driver_buffer_destroyed_before_the_parent_commits_replaces_what_was_shown() {
        let mut f = Fixture::with_child(2);
        f.commit_to(CHILD, SECOND);
        f.commit_parent();
        assert!(f.frame(false));
        assert_eq!(f.server.stand_ins.len(), 0, "a buffer that exists needs none");

        f.commit_to(CHILD, FIRST);
        f.destroy(FIRST);
        f.destroy(SECOND);
        assert!(f.frame(false), "still the one before");
        assert_eq!(f.server.shown.values().collect::<Vec<_>>(), [&f.ids[1]]);
        assert_eq!(f.server.kept(), (2, 2));

        f.commit_parent();
        assert!(f.frame(false));
        assert_eq!(f.sized(), Some(SIZE));
        assert_eq!(f.server.shown.values().collect::<Vec<_>>(), [&f.ids[0]]);
        assert_eq!((f.server.kept(), f.server.stand_ins.len()), ((1, 1), 1), "the one before is given back");
        assert_eq!(f.server.textures.len(), 1);
    }

    /// The parent shows the buffer when its child commits it, too.
    #[test]
    fn driver_buffer_that_is_shown_elsewhere_and_destroyed_before_the_parent_commits_is_shown_twice() {
        let mut f = Fixture::with_child(1);
        f.commit(FIRST);
        f.frame(false);
        assert_eq!((f.server.kept(), f.server.textures.len()), ((1, 1), 1));
        f.commit_to(CHILD, FIRST);
        f.destroy(FIRST);
        assert!(!f.frame(false));
        assert_eq!(f.server.kept(), (1, 1));

        f.commit_parent();
        assert!(f.frame(false), "with the texture there was");
        assert_eq!(f.sized(), Some(SIZE));
        assert_eq!(f.server.shown.len(), 2);
        assert_eq!((f.server.kept(), f.server.textures.len()), ((1, 1), 1), "counted once");
        assert_eq!(f.server.stand_ins.len(), 1, "only the child needs one");

        // The parent shows nothing anymore: the child goes on.
        f.commit(0);
        assert!(f.frame(false));
        assert_eq!(f.sized(), Some(SIZE));
        assert_eq!((f.server.kept(), f.server.textures.len()), ((1, 1), 1));

        // The child is destroyed, as a subsurface and as a surface.
        f.send(SUBSURFACE, 0, &[]);
        f.send(CHILD, 0, &[]);
        assert!(!f.frame(false));
        assert_eq!((f.server.kept(), f.server.textures.len()), ((0, 0), 0));
        assert_eq!(f.server.stand_ins.len(), 0);
        assert!(f.server.dead.is_empty());
    }

    #[test]
    fn driver_buffer_destroyed_before_the_parent_commits_is_given_back_with_the_client() {
        let mut f = Fixture::with_child(1);
        f.commit_to(CHILD, FIRST);
        f.destroy(FIRST);
        f.commit_parent();
        assert!(f.frame(false));
        assert_eq!((f.server.kept(), f.server.stand_ins.len()), ((1, 1), 1));
        f.client.shutdown(std::net::Shutdown::Both).unwrap();
        assert!(!f.frame(false));
        assert_eq!((f.server.kept(), f.server.stand_ins.len()), ((0, 0), 0));
    }

    /// Nothing was held of it, as there was no room when it was committed.
    #[test]
    fn driver_buffer_that_found_no_room_gets_no_stand_in() {
        let mut f = Fixture::with_child(0);
        f.commit_to(CHILD, FIRST);
        f.destroy(FIRST);
        f.commit_parent();
        assert!(!f.frame(false));
        assert_eq!(f.sized(), None);
        assert_eq!((f.server.kept(), f.server.stand_ins.len()), ((0, 0), 0));
    }
}

/// What becomes of destroyed buffers, which takes no OpenGL to find out.
#[cfg(test)]
#[allow(clippy::mutable_key_type)] // neither the hash nor `==` read what can change
mod count_tests {
    use std::iter::empty;
    use std::os::unix::net::UnixStream;
    use std::slice::from_ref;
    use std::sync::Arc;

    use smithay::reexports::wayland_server::protocol::wl_buffer;
    use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, Display};

    use super::*;

    struct Server;

    impl Dispatch<WlBuffer, ()> for Server {
        fn request(
            _: &mut Self,
            _: &Client,
            _: &WlBuffer,
            _: wl_buffer::Request,
            _: &(),
            _: &DisplayHandle,
            _: &mut DataInit<'_, Self>,
        ) {
        }
    }

    /// Ids of different objects. Any will do for the surfaces as well.
    pub fn ids<const COUNT: usize>() -> [ObjectId; COUNT] {
        let display = Display::<Server>::new().unwrap();
        let (_client, stream) = UnixStream::pair().unwrap();
        let mut handle = display.handle();
        let client = handle.insert_client(stream, Arc::new(())).unwrap();
        std::array::from_fn(|_| client.create_resource::<WlBuffer, (), Server>(&handle, 1, ()).unwrap().id())
    }

    /// The buffers have one pixel each.
    fn count_of(buffers: &[&ObjectId], pixel_limit: usize) -> BufferCount {
        BufferCount { pixels: buffers.iter().map(|buffer| ((*buffer).clone(), 1)).collect(), copied: 0, pixel_limit }
    }

    #[test]
    fn texture_stays_and_counts_while_a_surface_shows_its_buffer() {
        let [buffer, other, first, second] = ids();
        let mut count = count_of(&[&buffer, &other], 2);
        let mut shown = HashMap::from([(first.clone(), buffer.clone()), (second.clone(), buffer.clone())]);
        let mut dead = vec![buffer.clone()];

        // As in a frame: before it, room is made, after it, textures are deleted.
        count.make_room(&dead, &shown);
        assert_eq!(count.take_unshown(&mut dead, &shown, empty()), [], "two surfaces show it");
        assert!(count.admit(1, 1).is_err(), "still counted");
        shown.insert(first, other);
        count.make_room(&dead, &shown);
        assert_eq!(count.take_unshown(&mut dead, &shown, empty()), [], "one surface shows it");
        assert!(count.admit(1, 1).is_err(), "still counted");
        shown.remove(&second);
        assert_eq!(count.take_unshown(&mut dead, &shown, empty()), [buffer], "no surface shows it");
        assert!(count.admit(1, 1).is_ok(), "no longer counted");
        assert_eq!(dead, []);
        assert_eq!(count.take_unshown(&mut dead, &shown, empty()), [], "told once");
    }

    #[test]
    fn texture_goes_with_the_next_frame_if_no_surface_shows_its_buffer() {
        let [shown, unshown, surface] = ids();
        let mut count = count_of(&[&shown, &unshown], 2);
        let mut dead = vec![shown.clone(), unshown.clone()];
        let surfaces = HashMap::from([(surface, shown.clone())]);
        assert_eq!(count.take_unshown(&mut dead, &surfaces, empty()), [unshown]);
        assert_eq!(dead, from_ref(&shown));
        assert_eq!(count.pixels.keys().collect::<Vec<_>>(), [&shown]);
    }

    /// The surface has committed a new buffer, but its image is that of the old one until the
    /// new one has a texture.
    #[test]
    fn texture_stays_while_an_image_borrows_it_but_makes_room_for_the_next() {
        let [old, new, surface] = ids();
        let mut count = count_of(&[&old], 1);
        let shown = HashMap::from([(surface, new.clone())]);
        let mut dead = vec![old.clone()];
        assert_eq!(count.take_unshown(&mut dead, &shown, [&old].into_iter()), [], "the image borrows it");
        assert_eq!(dead, from_ref(&old));
        assert!(count.admit(1, 1).is_err(), "still counted");

        count.make_room(&dead, &shown);
        assert!(count.admit(1, 1).is_ok(), "the new one takes its place");
        assert_eq!(dead, from_ref(&old), "its texture is still to be deleted");
        count.pixels.insert(new.clone(), 1);
        assert_eq!(count.take_unshown(&mut dead, &shown, [&new].into_iter()), [old]);
        assert_eq!(count.pixels.keys().collect::<Vec<_>>(), [&new]);
    }

    /// A buffer that is destroyed after the commit and before the frame still gets its texture.
    #[test]
    fn buffer_that_waits_for_its_texture_is_kept_and_counted() {
        let [buffer, surface] = ids();
        let mut count = count_of(&[&buffer], 1);
        let shown = HashMap::from([(surface, buffer.clone())]);
        let mut dead = vec![buffer.clone()];
        count.make_room(&dead, &shown);
        assert_eq!(count.take_unshown(&mut dead, &shown, empty()), []);
        assert!(count.admit(1, 1).is_err(), "still counted");
        assert_eq!(dead, [buffer]);
    }

    /// The memory limit does not bound how many small buffers there are, of which each has a texture.
    #[test]
    fn no_more_buffers_are_taken_than_there_may_be() {
        let ids: [ObjectId; MAX_GPU_BUFFERS] = ids();
        let (last, others) = ids.split_last().unwrap();
        let mut count = count_of(&others.iter().collect::<Vec<_>>(), usize::MAX);
        assert_eq!(count.admit(1, 1), Ok(()));
        count.pixels.insert(last.clone(), 1);
        assert_eq!(count.admit(1, 1), Err(RefusalReason::MemoryLimit));
        count.pixels.remove(last);
        assert_eq!(count.admit(1, 1), Ok(()));
    }

    /// Every surface of a client shows a buffer the client has destroyed, one more each frame.
    #[test]
    fn destroying_what_is_shown_does_not_get_around_the_limit() {
        const LIMIT: usize = 8;
        let ids: [ObjectId; 4 * LIMIT] = ids();
        let (buffers, surfaces) = ids.split_at(2 * LIMIT);
        let mut count = count_of(&[], LIMIT);
        let (mut shown, mut dead) = (HashMap::new(), Vec::new());
        for (buffer, surface) in buffers.iter().zip(surfaces) {
            if count.admit(1, 1).is_ok() {
                count.pixels.insert(buffer.clone(), 1);
                shown.insert(surface.clone(), buffer.clone());
                dead.push(buffer.clone());
            }
            count.make_room(&dead, &shown);
            assert_eq!(count.take_unshown(&mut dead, &shown, shown.values()), []);
        }
        assert_eq!((count.pixels.len(), dead.len()), (LIMIT, LIMIT));

        shown.clear();
        assert_eq!(count.take_unshown(&mut dead, &shown, empty()).len(), LIMIT);
        assert!(count.pixels.is_empty());
    }
}

/// What the copies of the surfaces count, which takes no OpenGL to find out either.
#[cfg(test)]
mod copies_tests {
    use super::count_tests::ids;
    use super::*;

    /// Stands in for the textures: the sizes of the two, and which one is drawn into next.
    #[derive(Debug, Default)]
    struct Sizes([usize; 2], usize);

    struct Fixture {
        count: BufferCount,
        copies: Copies<Sizes>,
    }

    impl Fixture {
        fn new(pixel_limit: usize) -> Self {
            Self { count: BufferCount { pixels: HashMap::new(), copied: 0, pixel_limit }, copies: Copies::default() }
        }

        fn draw(&mut self, surface: &ObjectId, pixels: usize) -> Result<(), RefusalReason> {
            let Sizes(sizes, next) = self.copies.reserve(&mut self.count, surface, pixels)?;
            sizes[*next] = pixels;
            *next = 1 - *next;
            self.check();
            Ok(())
        }

        /// What there is must not be more than what counts.
        fn check(&self) {
            let current = self.copies.current.values().map(|copies| {
                assert!(copies.targets.0.iter().sum::<usize>() <= copies.counted);
                copies.counted
            });
            let dead = self.copies.dead.iter().map(|(_, counted)| counted);
            assert_eq!(self.count.copied, current.sum::<usize>() + dead.sum::<usize>());
        }

        /// The end of a frame. Tells how many were freed, and whether there is more room.
        fn free(&mut self) -> (usize, bool) {
            let freed = self.copies.take_dead(&mut self.count).len();
            self.check();
            (freed, std::mem::take(&mut self.copies.made_room))
        }
    }

    #[test]
    fn both_textures_count_from_the_first_copy_on() {
        let [first, second] = ids();
        let mut f = Fixture::new(50);
        for _ in 0..3 {
            assert_eq!(f.draw(&first, 10), Ok(()));
            assert_eq!(f.count.copied, 20);
        }
        assert_eq!(f.draw(&second, 16), Err(RefusalReason::MemoryLimit));
        assert_eq!(f.count.copied, 20, "what is refused does not count");
        assert_eq!(f.draw(&second, 15), Ok(()));
        assert_eq!(f.count.copied, 50);
        assert_eq!(f.free(), (0, false));
    }

    #[test]
    fn copies_and_buffers_share_the_limit() {
        let [buffer, surface] = ids();
        let mut f = Fixture::new(100);
        assert_eq!(f.draw(&surface, 20), Ok(()));
        assert_eq!(f.count.admit(6, 10), Ok(()));
        assert_eq!(f.count.admit(61, 1), Err(RefusalReason::MemoryLimit));
        f.count.pixels.insert(buffer, 60);
        assert_eq!(f.draw(&surface, 21), Err(RefusalReason::MemoryLimit));
        assert_eq!(f.draw(&surface, 20), Ok(()));
    }

    #[test]
    fn the_texture_that_still_has_the_old_size_counts() {
        let [surface] = ids();
        let mut f = Fixture::new(100);
        f.draw(&surface, 40).unwrap();
        f.draw(&surface, 40).unwrap();
        f.draw(&surface, 10).unwrap();
        assert_eq!(f.count.copied, 50);
        assert_eq!(f.free(), (0, true), "less than before");
        f.draw(&surface, 10).unwrap();
        assert_eq!(f.count.copied, 20);
        assert_eq!(f.free(), (0, true));
        // Larger again: the other one is replaced with the copy after.
        f.draw(&surface, 40).unwrap();
        assert_eq!(f.count.copied, 80);
        assert_eq!(f.free(), (0, false));
    }

    #[test]
    fn a_surface_that_stops_needing_copies_gives_them_back_after_the_frame() {
        let [first, second] = ids();
        let mut f = Fixture::new(20);
        f.draw(&first, 10).unwrap();
        assert!(!f.copies.forget(&second), "it has none");
        assert!(f.copies.forget(&first));
        f.check();
        assert_eq!(f.draw(&second, 10), Err(RefusalReason::MemoryLimit), "still there and counted");

        // Before the next frame they make room, and go after it.
        f.copies.make_room(&mut f.count);
        f.check();
        assert_eq!(f.draw(&second, 10), Ok(()));
        assert_eq!(f.free(), (1, true));
        assert_eq!(f.free(), (0, false), "once");
        assert_eq!(f.count.copied, 20);

        // Nothing is left when it needs them again, and nothing in the end.
        assert!(f.copies.forget(&second));
        assert_eq!(f.free(), (1, true));
        assert_eq!(f.draw(&first, 10), Ok(()));
        f.copies.forget(&first);
        assert_eq!(f.free(), (1, true));
        assert_eq!((f.count.copied, f.copies.current.len()), (0, 0));
    }

    #[test]
    fn copies_go_on_when_the_limit_is_lowered() {
        let [surface] = ids();
        let mut f = Fixture::new(20);
        f.draw(&surface, 10).unwrap();
        f.count.pixel_limit = 5;
        assert_eq!(f.draw(&surface, 10), Ok(()));
        assert_eq!(f.draw(&surface, 4), Ok(()));
        assert_eq!(f.draw(&surface, 10), Err(RefusalReason::MemoryLimit), "more than before");
    }
}

/// A libEGL that lacks functions. No library is built: one that every system has and that is
/// not EGL stands in for it.
#[cfg(test)]
mod loading_tests {
    use super::*;

    #[test]
    fn library_without_egl_functions_is_reported() {
        let error = load_egl_from(c"libc.so.6").unwrap_err();
        assert_eq!(error, "EGL cannot be loaded: libc.so.6 has no eglGetProcAddress");
    }

    #[test]
    fn library_that_is_not_there_is_reported() {
        let error = load_egl_from(c"libnothing.so.1").unwrap_err();
        assert!(error.starts_with("EGL cannot be loaded: libnothing.so.1"), "{error}");
    }

    #[test]
    fn function_that_egl_does_not_give_is_named() {
        unsafe extern "system" fn all(_: *const c_char) -> *const c_void {
            std::ptr::dangling()
        }
        unsafe extern "system" fn all_but_one(name: *const c_char) -> *const c_void {
            if CStr::from_ptr(name) == c"eglQueryAPI" {
                std::ptr::null()
            } else {
                std::ptr::dangling()
            }
        }
        // SAFETY: both only look at the name.
        unsafe {
            assert_eq!(missing_egl_function(Some(all)), None);
            assert_eq!(missing_egl_function(Some(all_but_one)), Some(c"eglQueryAPI"));
        }
    }
}

#[cfg(test)]
mod offer_tests {
    use smithay::backend::egl::ffi::egl;

    use super::*;
    use crate::gpu_pass::tests::Context;

    /// Written after the patterns drivers use; only that of llvmpipe is compared with a real one, below.
    #[test]
    fn software_renderers_are_told_by_their_names() {
        for name in [
            "llvmpipe (LLVM 20.1.2, 256 bits)",
            "softpipe",
            "Software Rasterizer",
            "Mesa DRI swrast",
            "SWR (LLVM 7.0, 256 bits)",
            "zink Vulkan 1.4(llvmpipe (LLVM 20.1.2, 256 bits) (MESA_LLVMPIPE))",
            "Google SwiftShader",
            "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)",
        ] {
            assert!(is_software_renderer(name), "{name}");
        }
        for name in [
            "Vivante GCNANOULTRA31_VIP2",
            "V3D 7.1.10.2",
            "V3D 4.2",
            "Mali-G610 (Panfrost)",
            "FD660",
            "Mesa Intel(R) UHD Graphics 620 (KBL GT2)",
            "AMD Radeon Graphics (radeonsi, raphael_mendocino, LLVM 20.1.2, DRM 3.61)",
            "NVIDIA GeForce RTX 3060/PCIe/SSE2",
        ] {
            assert!(!is_software_renderer(name), "{name}");
        }
    }

    #[test]
    fn formats_are_offered_only_where_the_device_is_known() {
        let format = |code, modifier| Format { code, modifier };
        let rgb = [
            format(Fourcc::Argb8888, Modifier::Linear),
            format(Fourcc::Xbgr8888, Modifier::Invalid),
            format(Fourcc::Xbgr8888, Modifier::Broadcom_vc4_t_tiled),
        ];
        // What the driver says of NV12 makes no difference.
        let others = [
            format(Fourcc::Nv12, Modifier::Linear),
            format(Fourcc::Nv12, Modifier::Invalid),
            format(Fourcc::Nv12, Modifier::Broadcom_vc4_t_tiled),
            format(Fourcc::Rgb565, Modifier::Linear),
        ];
        let linear_nv12 = others[0];
        let importable = || others.into_iter().chain(rgb);
        let (shown, not_shown) = (Ok(()), Err("the reason".to_string()));

        assert_eq!(offered_formats(true, importable(), &shown), Ok([&rgb[..], &[linear_nv12]].concat()));
        assert_eq!(offered_formats(true, rgb.into_iter(), &shown), Ok([&rgb[..], &[linear_nv12]].concat()));
        assert_eq!(offered_formats(true, importable(), &not_shown), Ok(rgb.to_vec()));
        assert_eq!(offered_formats(true, others.into_iter(), &shown), Ok(vec![linear_nv12]));
        let nothing = Err("the GPU cannot import dmabufs".into());
        assert_eq!(offered_formats(true, others.into_iter(), &not_shown), nothing);
        // Only video.
        assert_eq!(offered_formats(false, importable(), &shown), Ok(vec![linear_nv12]));
        let reason = offered_formats(false, importable(), &not_shown).unwrap_err();
        assert!(reason.contains("does not name its device") && reason.ends_with(": the reason"), "{reason}");
    }

    /// What the driver of a Vivante GPU lists for the planes, and smithay adds.
    fn plane_formats() -> Vec<Format> {
        let modifiers = [Modifier::Linear, Modifier::Vivante_split_super_tiled, Modifier::Invalid];
        let codes = [Fourcc::R8, Fourcc::Gr88];
        codes.into_iter().flat_map(|code| modifiers.map(|modifier| Format { code, modifier })).collect()
    }

    fn facts(textures: &FormatSet) -> Nv12Facts<'_> {
        Nv12Facts { planes: Ok(()), textures, trial: Some(Ok(())), program: Ok(()) }
    }

    #[test]
    fn nv12_is_offered_if_nothing_speaks_against_it() {
        let textures = plane_formats().into_iter().collect();
        assert_eq!(facts(&textures).check(), Ok(()));
        // Without memory to try it with, the rest has to do.
        assert_eq!(Nv12Facts { trial: None, ..facts(&textures) }.check(), Ok(()));
    }

    #[test]
    fn nv12_is_not_offered_if_one_thing_is_missing() {
        let textures = plane_formats().into_iter().collect();
        let no = || Err("the reason".to_string());
        for trial in [None, Some(Ok(()))] {
            assert_eq!(Nv12Facts { planes: no(), trial: trial.clone(), ..facts(&textures) }.check(), no());
            assert_eq!(Nv12Facts { program: no(), trial, ..facts(&textures) }.check(), no());
        }
        assert_eq!(Nv12Facts { trial: Some(no()), ..facts(&textures) }.check(), no());
    }

    /// Those that are external only are not in the list either.
    #[test]
    fn nv12_is_not_offered_unless_both_planes_can_be_linear_textures() {
        for (code, plane) in [(Fourcc::R8, "luma"), (Fourcc::Gr88, "chroma")] {
            let missing = Format { code, modifier: Modifier::Linear };
            let textures = plane_formats().into_iter().filter(|format| *format != missing).collect();
            for trial in [None, Some(Ok(()))] {
                let reason = Nv12Facts { trial, ..facts(&textures) }.check().unwrap_err();
                assert!(reason.contains(plane), "{reason}");
            }
        }
    }

    fn importer(_: &Context) -> GpuImporter {
        // SAFETY: the context is current, and these are its functions.
        unsafe { GpuImporter::new(&|name| egl::GetProcAddress(name.as_ptr()).cast()) }.unwrap()
    }

    /// The modifiers EGL lists for a format, each with what it says to whether it is external only. That
    /// is `before` where it does not say. The display has to have the extension for modifiers.
    fn listed(importer: &GpuImporter, code: Fourcc, before: egl::types::EGLBoolean) -> Vec<(u64, u32)> {
        const MOST: usize = 64;
        let display = **importer.egl.get_display_handle();
        let (mut modifiers, mut external_only, mut count) = ([0; MOST], [before; MOST], 0);
        let (first, flags) = (modifiers.as_mut_ptr(), external_only.as_mut_ptr());
        // SAFETY: the display is initialized and has the extension, and there is room for `MOST`.
        unsafe { egl::QueryDmaBufModifiersEXT(display, code as i32, MOST as i32, first, flags, &mut count) };
        modifiers.into_iter().zip(external_only).take(count as usize).collect()
    }

    /// Why what EGL says of the planes cannot be gone by on this machine, asked of EGL itself. `None` with
    /// llvmpipe from Mesa 25.2.8 on, where the importer has to come to the right answer by itself.
    fn says_nothing_of_planes(importer: &GpuImporter) -> Option<&'static str> {
        // Softpipe without a DRM device lacks it.
        let extensions = importer.egl.extensions();
        if !extensions.iter().any(|extension| extension == "EGL_EXT_image_dma_buf_import_modifiers") {
            return Some("EGL takes no modifiers");
        }
        let linear = u64::from(Modifier::Linear);
        for code in [Fourcc::R8, Fourcc::Gr88] {
            let answer = listed(importer, code, egl::FALSE);
            // llvmpipe of Mesa 25.0.7 leaves the memory for that as it was, which smithay does not
            // initialize: its list of the others then is a matter of chance.
            if answer != listed(importer, code, egl::TRUE) {
                return Some("EGL does not tell what is external only");
            }
            // Softpipe, and zink on lavapipe, where they have the extension.
            if !answer.iter().any(|(modifier, _)| *modifier == linear) {
                return Some("EGL lists no linear planes");
            }
        }
        None
    }

    /// What [`GpuImporter::nv12_support`] says. Where EGL says nothing of the planes that could be gone by,
    /// it is asked as if both could be imported, and all the rest as it is.
    fn nv12_support(importer: &GpuImporter) -> Result<(), String> {
        let Some(why) = says_nothing_of_planes(importer) else { return importer.nv12_support() };
        eprintln!("LEFT OUT, the formats of this driver were not looked at: {why}");
        let textures = plane_formats().into_iter().collect();
        Nv12Facts { planes: Ok(()), textures: &textures, ..importer.nv12_facts() }.check()
    }

    #[test]
    fn nv12_is_not_offered_without_the_program() {
        let Some(context) = Context::new() else { return };
        for break_it in [GpuImporter::break_nv12, GpuImporter::break_pass] {
            let mut importer = importer(&context);
            break_it(&mut importer);
            // What fails before that depends on the machine, and is told instead.
            let expected = match importer.try_nv12() {
                Some(Err(reason)) => reason,
                _ => "broken by a test".into(),
            };
            assert_eq!(nv12_support(&importer), Err(expected));
        }
    }

    /// Takes a dmabuf and an EGL that imports it, like the others with this in their names, or says that
    /// it was skipped.
    #[test]
    fn planes_of_a_dmabuf_of_our_own_are_tried() {
        let Some(context) = Context::new() else { return };
        let importer = importer(&context);
        let descriptors = || std::fs::read_dir("/proc/self/fd").unwrap().count();
        importer.try_nv12();
        let before = descriptors();
        let tried = importer.try_nv12();
        // SAFETY: the context is current.
        let is_left = (1..100).any(|name| unsafe { importer.gl.IsTexture(name) } == gl::TRUE);
        assert!(!is_left, "a texture is left");
        match tried {
            None => eprintln!("SKIPPED, no dmabuf was imported: there is none"),
            Some(Err(reason)) => {
                assert_eq!(nv12_support(&importer), Err(reason.clone()));
                eprintln!("SKIPPED, no dmabuf was imported: {reason}");
            }
            Some(Ok(())) => {
                assert_eq!(nv12_support(&importer), Ok(()));
                // Other tests open files meanwhile, but not that many.
                for _ in 0..200 {
                    importer.try_nv12();
                }
                assert!(descriptors() < before + 200, "descriptors are left");
            }
        }
    }

    /// A device that is not one of software does not overrule the name, see
    /// [`renders_in_software`].
    #[test]
    fn software_rendering_is_told_by_the_device_or_the_name() {
        let (llvmpipe, v3d) = (Some("llvmpipe (LLVM 20.1.2, 256 bits)"), Some("V3D 7.1.10.2"));
        for names_node in [false, true] {
            assert_eq!(renders_in_software(false, names_node, llvmpipe), Ok(true));
            assert_eq!(renders_in_software(false, names_node, v3d), Ok(false));
            assert_eq!(renders_in_software(true, names_node, v3d), Ok(true));
            assert_eq!(renders_in_software(true, names_node, None), Ok(true));
        }
        assert_eq!(renders_in_software(false, true, None), Ok(false));
        assert!(renders_in_software(false, false, None).is_err());
    }

    /// With the OpenGL of this machine, which is Mesa's rasterizer where there is no GPU. Whether the
    /// device is known depends on what other tests did before, see [`GpuImporter::device`].
    #[test]
    fn name_of_the_renderer_agrees_with_the_device() {
        let Some(context) = Context::new() else { return };
        let importer = importer(&context);
        let name = importer.renderer_name().unwrap();
        if importer.device().is_some_and(|device| device.is_software()) {
            assert!(is_software_renderer(&name), "{name}");
        }
        if is_software_renderer(&name) {
            assert_eq!(importer.dmabuf_support(), Err("Slint renders in software".into()));
        }
    }
}
