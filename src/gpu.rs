//! Showing client buffers that live on the GPU, without copying them.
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
//!   (`EGL_WL_bind_wayland_display`). The drivers of Vivante GPUs work only this way.

use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr};
use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::mem::ManuallyDrop;
use std::num::NonZeroU32;
use std::os::fd::{AsRawFd, FromRawFd};

use slint::{BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin, Image};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer, Format, Fourcc};
use smithay::backend::egl::{ffi as egl_ffi, EGLDevice, EGLDisplay};
use smithay::backend::renderer::gles::ffi as gl;
use smithay::reexports::wayland_server::backend::ObjectId;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::wayland::dmabuf::get_dmabuf;

use crate::RefusalReason;

pub type EglImage = egl_ffi::egl::types::EGLImage;

/// The dmabuf formats a texture with red, green, blue and alpha can show. All of them have one
/// plane with four bytes per pixel, which [`has_memory`] relies on.
const FORMATS: [Fourcc; 4] = [Fourcc::Argb8888, Fourcc::Xrgb8888, Fourcc::Abgr8888, Fourcc::Xbgr8888];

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
/// read past the end of it. smithay 0.7.0 compares the stride times the height with it, but only
/// for a plane the client numbered 0. It does not ask for one, and EGL gets the plane the client
/// added first as plane 0, whatever its number. For a tiled buffer a client can also say a stride
/// that is too small.
///
/// This is about [`FORMATS`], which have one plane with four bytes per pixel: with another
/// format, this has to change. Tiling only adds to that, and so do further planes, which some
/// modifiers have for data of their own: they are not looked at.
fn has_memory(dmabuf: &Dmabuf) -> bool {
    let (Some(fd), Some(offset), Some(stride)) =
        (dmabuf.handles().next(), dmabuf.offsets().next(), dmabuf.strides().next())
    else {
        return false;
    };
    // SAFETY: the descriptor is open for as long as `dmabuf` is borrowed, and never closed here.
    let file = ManuallyDrop::new(unsafe { File::from_raw_fd(fd.as_raw_fd()) });
    // Left to EGL if the kernel does not tell.
    let Ok(size) = (&*file).seek(SeekFrom::End(0)) else { return true };
    // The client has the same position. smithay puts it back to the start as well.
    let _ = (&*file).seek(SeekFrom::Start(0));
    let needed = u64::from(dmabuf.width())
        .checked_mul(4)
        .and_then(|row| row.max(stride.into()).checked_mul(dmabuf.height().into()))
        .and_then(|bytes| bytes.checked_add(offset.into()));
    needed.is_some_and(|needed| needed <= size)
}

struct Texture {
    id: NonZeroU32,
    image: Image,
    /// Owns the `EGLImage` of a buffer of the driver's protocol.
    #[cfg(feature = "bind-wayland-display")]
    _contents: Option<smithay::backend::egl::EGLBuffer>,
}

pub struct GpuImporter {
    egl: EGLDisplay,
    /// The context the textures are in, only to tell whether it is the current one.
    context: egl_ffi::egl::types::EGLContext,
    gl: gl::Gles2,
    /// What became of the dmabufs clients created, by the id of their `wl_buffer`.
    dmabuf_images: HashMap<ObjectId, EglImage>,
    textures: HashMap<ObjectId, Texture>,
    count: BufferCount,
    #[cfg(feature = "bind-wayland-display")]
    reader: Option<smithay::backend::egl::display::EGLBufferReader>,
    #[cfg(feature = "bind-wayland-display")]
    driver_buffers: DriverBuffers,
}

/// What the buffers that something is kept for take of the limits.
struct BufferCount {
    /// The number of pixels of every buffer that is kept, dmabuf or not.
    pixels: HashMap<ObjectId, usize>,
    pixel_limit: usize,
}

impl BufferCount {
    /// Whether there is room for another buffer of this size.
    fn admit(&self, width: usize, height: usize) -> Result<(), RefusalReason> {
        if width > crate::buffer::MAX_DIMENSION || height > crate::buffer::MAX_DIMENSION {
            return Err(RefusalReason::TooLarge);
        }
        let held: usize = self.pixels.values().sum();
        if self.pixels.len() >= MAX_GPU_BUFFERS || held.saturating_add(width * height) > self.pixel_limit {
            return Err(RefusalReason::MemoryLimit);
        }
        Ok(())
    }

    /// What can be said about a dmabuf without the GPU. Errors are those of
    /// [`GpuImporter::check_dmabuf`].
    fn admit_dmabuf(&self, dmabuf: &Dmabuf) -> Result<(), Option<RefusalReason>> {
        if !FORMATS.contains(&dmabuf.format().code) {
            return Err(None);
        }
        self.admit(dmabuf.width() as usize, dmabuf.height() as usize).map_err(Some)?;
        if has_memory(dmabuf) {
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

/// The buffers of the driver's protocol that something is kept for.
///
/// The driver creates and destroys them without smithay, which therefore does not tell when
/// they are gone. wayland-backend knows: it has libwayland tell it when a `wl_resource` that
/// is not its own is destroyed, by its client or together with it, from the moment it first
/// gets to see it. The ids are good as keys because they are of that one object: another
/// buffer that gets the same number in the protocol, or the same address, has another id.
#[cfg(feature = "bind-wayland-display")]
#[derive(Default)]
struct DriverBuffers(Vec<ObjectId>);

#[cfg(feature = "bind-wayland-display")]
impl DriverBuffers {
    /// Takes out those that are gone. This is asked all the time, and reads one flag for
    /// each buffer: `Resource::is_alive()` would take a lock for each.
    fn take_gone(&mut self) -> Vec<ObjectId> {
        self.0.extract_if(.., |buffer| buffer.as_ptr().is_null()).collect()
    }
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
            count: BufferCount { pixels: HashMap::new(), pixel_limit: DEFAULT_GPU_MEMORY_LIMIT / 4 },
            #[cfg(feature = "bind-wayland-display")]
            reader: None,
            #[cfg(feature = "bind-wayland-display")]
            driver_buffers: DriverBuffers::default(),
        })
    }

    /// Whether the OpenGL context that is current is the one the textures are in. In any other,
    /// like that of another window, their names are those of something else.
    pub fn is_current(&self) -> bool {
        // SAFETY: EGL is loaded, and this only asks for the state of the thread.
        unsafe { egl_ffi::egl::GetCurrentContext() == self.context }
    }

    /// What to tell clients about dmabufs: the device to render on, so that nothing has to
    /// be copied, and the formats and modifiers that can be shown.
    pub fn dmabuf_support(&self) -> Result<(libc::dev_t, Vec<Format>), String> {
        let device = EGLDevice::device_for_display(&self.egl).map_err(|e| e.to_string())?;
        if device.is_software() {
            return Err("Slint renders in software".into());
        }
        let node = device.try_get_render_node().ok().flatten().ok_or("the device Slint renders on is unknown")?;
        let formats: Vec<Format> =
            self.egl.dmabuf_texture_formats().iter().copied().filter(|f| FORMATS.contains(&f.code)).collect();
        if formats.is_empty() {
            return Err("the GPU cannot import dmabufs".into());
        }
        Ok((node.dev_id(), formats))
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
    pub fn check_dmabuf(&self, dmabuf: &Dmabuf) -> Result<EglImage, Option<RefusalReason>> {
        self.count.admit_dmabuf(dmabuf)?;
        self.egl.create_image_from_dmabuf(dmabuf).map_err(|_| None)
    }

    /// Sets how much memory the buffers may take, at four bytes per pixel.
    pub fn set_memory_limit(&mut self, bytes: usize) {
        self.count.pixel_limit = bytes / 4;
    }

    /// Remembers what [`Self::check_dmabuf`] found out for the `wl_buffer` the dmabuf became.
    pub fn register_dmabuf(&mut self, buffer: ObjectId, image: EglImage, dmabuf: &Dmabuf) {
        self.count.pixels.insert(buffer.clone(), dmabuf.width() as usize * dmabuf.height() as usize);
        self.dmabuf_images.insert(buffer, image);
    }

    /// Whether anything is kept for a buffer.
    pub fn knows(&self, buffer: &ObjectId) -> bool {
        self.dmabuf_images.contains_key(buffer) || self.textures.contains_key(buffer)
    }

    /// The image of a buffer, if it has a texture already.
    pub fn image(&self, buffer: &ObjectId) -> Option<Image> {
        self.textures.get(buffer).map(|texture| texture.image.clone())
    }

    /// Creates the texture and image of a buffer. The OpenGL context has to be current.
    pub fn import(&mut self, buffer: &WlBuffer) -> Option<Image> {
        let id = buffer.id();
        if let Some(image) = self.image(&id) {
            return Some(image);
        }

        if let Ok(dmabuf) = get_dmabuf(buffer) {
            let egl_image = *self.dmabuf_images.get(&id)?;
            let size = dmabuf.size();
            let opaque = matches!(dmabuf.format().code, Fourcc::Xrgb8888 | Fourcc::Xbgr8888);
            let (texture, image) = self.texture(egl_image, size.w, size.h, dmabuf.y_inverted(), opaque)?;
            self.textures.insert(
                id,
                Texture {
                    id: texture,
                    image: image.clone(),
                    #[cfg(feature = "bind-wayland-display")]
                    _contents: None,
                },
            );
            return Some(image);
        }

        #[cfg(feature = "bind-wayland-display")]
        {
            use smithay::backend::egl::Format;
            let contents = self.reader.as_ref()?.egl_buffer_contents(buffer).ok()?;
            // Video formats would need a shader of their own to be shown.
            if !matches!(contents.format, Format::RGB | Format::RGBA) {
                return None;
            }
            // These buffers show up when they are committed, so this is where they count.
            let (width, height) = (contents.size.w.max(0) as usize, contents.size.h.max(0) as usize);
            self.count.admit(width, height).ok()?;
            let (texture, image) = self.texture(
                contents.image(0)?,
                contents.size.w,
                contents.size.h,
                contents.y_inverted,
                contents.format == Format::RGB,
            )?;
            // Only now that nothing can fail anymore: `knows()` does not see a buffer without
            // a texture, so nothing would ever take it out of the count again.
            self.count.pixels.insert(id.clone(), width * height);
            self.driver_buffers.0.push(id.clone());
            self.textures.insert(id, Texture { id: texture, image: image.clone(), _contents: Some(contents) });
            Some(image)
        }

        #[cfg(not(feature = "bind-wayland-display"))]
        None
    }

    /// `opaque` is for formats without alpha. What their fourth byte holds is undefined, and
    /// some drivers hand it out as alpha: Vulkan of the Raspberry Pi 4 leaves it at zero,
    /// which made the window transparent.
    fn texture(
        &self,
        egl_image: EglImage,
        width: i32,
        height: i32,
        y_inverted: bool,
        opaque: bool,
    ) -> Option<(NonZeroU32, Image)> {
        let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);

        // SAFETY: the context is current, and the binding Slint relies on is put back.
        let id = unsafe {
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
            if opaque {
                self.gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_SWIZZLE_A, gl::ONE as i32);
            }
            let failed = self.gl.GetError() != gl::NO_ERROR;
            self.gl.BindTexture(gl::TEXTURE_2D, previous as u32);
            if failed {
                // A texture the driver did not fill would be shown as garbage or black.
                self.gl.DeleteTextures(1, &id);
                return None;
            }
            NonZeroU32::new(id)?
        };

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
        Some((id, image))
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
    }

    /// Frees what belongs to those of the destroyed buffers that no surface shows, and takes
    /// them out of `dead`. `shown` has the buffer on the GPU of each surface that shows one,
    /// `borrowed` those the images of the surfaces were made of.
    #[allow(clippy::mutable_key_type)] // see `BufferCount::make_room()`
    pub fn forget_unshown<'a>(
        &mut self,
        dead: &mut Vec<ObjectId>,
        shown: &'a HashMap<ObjectId, ObjectId>,
        borrowed: impl Iterator<Item = &'a ObjectId>,
    ) {
        for buffer in self.count.take_unshown(dead, shown, borrowed) {
            self.forget(&buffer);
        }
    }

    /// Frees what belongs to a buffer. No image of it may be drawn anymore. If the OpenGL
    /// context of the texture is not the current one, the texture stays until that ends.
    fn forget(&mut self, buffer: &ObjectId) {
        if let Some(texture) = self.textures.remove(buffer) {
            if self.is_current() {
                // SAFETY: the texture is one of ours, in the context that is current.
                unsafe { self.gl.DeleteTextures(1, &texture.id.get()) };
            }
        }
        if let Some(image) = self.dmabuf_images.remove(buffer) {
            self.destroy_image(image);
        }
    }

    pub fn destroy_image(&self, image: EglImage) {
        // SAFETY: the image was created on this display and is not used anymore. This needs no
        // context, and a texture that was made of the image keeps the memory by itself.
        unsafe { egl_ffi::egl::DestroyImageKHR(**self.egl.get_display_handle(), image) };
    }
}

impl Drop for GpuImporter {
    fn drop(&mut self) {
        let buffers: Vec<ObjectId> = self.dmabuf_images.keys().chain(self.textures.keys()).cloned().collect();
        for buffer in buffers {
            self.forget(&buffer);
        }
    }
}

/// Dmabufs that have as much memory as they need, or not. A memfd stands in for the memory,
/// so no GPU is involved.
#[cfg(test)]
mod memory_tests {
    use std::os::fd::OwnedFd;

    use smithay::backend::allocator::{dmabuf::DmabufFlags, Modifier};

    use super::*;
    use crate::buffer::MAX_DIMENSION;

    /// Memory of this size. Nothing is written to it, so it takes none.
    fn memory(size: u64) -> File {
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

    fn admit(dmabuf: &Dmabuf) -> Result<(), Option<RefusalReason>> {
        BufferCount { pixels: HashMap::new(), pixel_limit: DEFAULT_GPU_MEMORY_LIMIT / 4 }.admit_dmabuf(dmabuf)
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

        /// What `WlBuffer::id()` is for a new buffer when a client attaches it.
        fn create_buffer(&self, number: u32) -> ObjectId {
            // SAFETY: the display has one client, so the first link is that of a client. The
            // object is a `wl_buffer`, and its handlers are there for good.
            unsafe {
                let list = wl_display_get_client_list(self.display.handle().backend_handle().display_ptr().cast());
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

    #[test]
    fn driver_buffer_is_gone_when_its_client_destroys_it() {
        let mut server = Fixture::new();
        let (first, second) = (server.create_buffer(FIRST), server.create_buffer(FIRST + 1));
        let mut buffers = DriverBuffers(vec![first.clone(), second]);
        server.dispatch();
        assert_eq!(buffers.take_gone(), []);

        server.destroy_buffer(FIRST);
        assert_eq!(buffers.take_gone(), [first]);
        assert_eq!(buffers.take_gone(), [], "told once");
        assert_eq!(buffers.0.len(), 1, "the other one is still there");
    }

    #[test]
    fn driver_buffers_are_gone_when_their_client_is() {
        let mut server = Fixture::new();
        let ids = [server.create_buffer(FIRST), server.create_buffer(FIRST + 1)];
        let mut buffers = DriverBuffers(ids.to_vec());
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
        let mut buffers = DriverBuffers(vec![old.clone()]);
        server.destroy_buffer(FIRST);

        // Before anybody has looked: what is kept for the old one is still there.
        let new = server.create_buffer(FIRST);
        assert_eq!(new.protocol_id(), old.protocol_id());
        assert_ne!(new, old);
        assert_eq!(kept.get(&new), None);

        kept.insert(new.clone(), "new");
        buffers.0.push(new.clone());
        assert_eq!(buffers.take_gone(), std::slice::from_ref(&old));
        kept.remove(&old);
        assert_eq!(kept.get(&new), Some(&"new"));
        assert_eq!(buffers.0, [new]);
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
    fn ids<const COUNT: usize>() -> [ObjectId; COUNT] {
        let display = Display::<Server>::new().unwrap();
        let (_client, stream) = UnixStream::pair().unwrap();
        let mut handle = display.handle();
        let client = handle.insert_client(stream, Arc::new(())).unwrap();
        std::array::from_fn(|_| client.create_resource::<WlBuffer, (), Server>(&handle, 1, ()).unwrap().id())
    }

    /// The buffers have one pixel each.
    fn count_of(buffers: &[&ObjectId], pixel_limit: usize) -> BufferCount {
        BufferCount { pixels: buffers.iter().map(|buffer| ((*buffer).clone(), 1)).collect(), pixel_limit }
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
