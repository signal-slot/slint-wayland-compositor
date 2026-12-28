//! One plane of a dmabuf as an `EGLImage` of its own, whose layout the driver is told.
//!
//! smithay 0.7.0 leaves the modifier of a linear dmabuf out, and the driver then decides by itself
//! how the memory is laid out. What [`crate::nv12`] checks is that there is enough of it for linear
//! rows, so nothing else may be read. smithay also has large offsets and strides wrap around.

use std::os::fd::AsRawFd;

use smithay::backend::allocator::{Fourcc, Modifier};
use smithay::backend::egl::ffi::egl;
use smithay::backend::egl::EGLDisplay;

use crate::gpu::EglImage;
use crate::nv12::Plane;

/// Without this, EGL cannot be told a modifier.
const EXTENSION: &str = "EGL_EXT_image_dma_buf_import_modifiers";

/// Whether [`import_plane`] can work on this display, or why not. Which formats the driver takes is
/// another question.
#[cfg_attr(not(test), expect(dead_code, reason = "for NV12, once it is offered to clients"))]
pub fn can_import_planes(display: &EGLDisplay) -> Result<(), String> {
    check(display.extensions())
}

/// Makes an image of a plane, as linear memory. The file descriptor stays the caller's: EGL keeps
/// the memory by itself. Does not need an OpenGL context.
///
/// Whether there is enough memory behind the plane is for the caller to check. The image is to be
/// destroyed with `eglDestroyImageKHR`, which exists if there is an image.
#[cfg_attr(not(test), expect(dead_code, reason = "for NV12, once it is offered to clients"))]
pub fn import_plane(display: &EGLDisplay, plane: &Plane<'_>, format: Fourcc) -> Result<EglImage, String> {
    // SAFETY: the display exists, and with it EGL is loaded.
    unsafe { import(**display.get_display_handle(), display.extensions(), plane, format) }
}

/// What [`import_plane`] does, with what it needs to know of the display.
///
/// # Safety
///
/// `display` has to be a display of EGL that is initialized, with these extensions.
unsafe fn import(
    display: egl::types::EGLDisplay,
    extensions: &[String],
    plane: &Plane<'_>,
    format: Fourcc,
) -> Result<EglImage, String> {
    check(extensions)?;
    let attributes = attributes(plane, format)?;
    let (target, no_buffer) = (egl::LINUX_DMA_BUF_EXT, std::ptr::null());
    let image = egl::CreateImageKHR(display, egl::NO_CONTEXT, target, no_buffer, attributes.as_ptr());
    if image == egl::NO_IMAGE_KHR {
        return Err(format!("EGL cannot import a plane of a dmabuf: error {:#x}", egl::GetError()));
    }
    Ok(image)
}

fn check(extensions: &[String]) -> Result<(), String> {
    if !extensions.iter().any(|extension| extension == EXTENSION) {
        return Err(format!("EGL has no {EXTENSION}"));
    }
    // smithay panics when it calls a function that is missing.
    if !egl::CreateImageKHR::is_loaded() || !egl::DestroyImageKHR::is_loaded() {
        return Err("EGL has no functions for images".into());
    }
    Ok(())
}

/// What EGL is told about a plane: names and values in turn, and the end of the list.
fn attributes(plane: &Plane<'_>, format: Fourcc) -> Result<[i32; 17], String> {
    let size = |name, value| match i32::try_from(value) {
        Ok(value) if value > 0 => Ok(value),
        _ => Err(format!("a plane of a dmabuf cannot have a {name} of {value}")),
    };
    let bytes = |name, value: u32| {
        i32::try_from(value).map_err(|_| format!("the {name} of a plane of a dmabuf is too large for EGL: {value}"))
    };
    let modifier = u64::from(Modifier::Linear);
    // EGL takes the bits of these three, whatever their sign is.
    let (fourcc, low, high) = (format as u32 as i32, modifier as u32 as i32, (modifier >> 32) as u32 as i32);
    Ok([
        egl::WIDTH as i32,
        size("width", plane.width)?,
        egl::HEIGHT as i32,
        size("height", plane.height)?,
        egl::LINUX_DRM_FOURCC_EXT as i32,
        fourcc,
        egl::DMA_BUF_PLANE0_FD_EXT as i32,
        plane.handle.as_raw_fd(),
        egl::DMA_BUF_PLANE0_OFFSET_EXT as i32,
        bytes("offset", plane.offset)?,
        egl::DMA_BUF_PLANE0_PITCH_EXT as i32,
        bytes("stride", plane.stride)?,
        egl::DMA_BUF_PLANE0_MODIFIER_LO_EXT as i32,
        low,
        egl::DMA_BUF_PLANE0_MODIFIER_HI_EXT as i32,
        high,
        egl::NONE as i32,
    ])
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::num::NonZeroU32;
    use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
    use std::os::unix::fs::FileExt;

    use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufFlags};
    use smithay::backend::renderer::gles::ffi as gl;

    use super::*;
    use crate::gpu_pass::tests::Context;

    const MAX: u32 = i32::MAX as u32;

    fn plane(handle: BorrowedFd<'_>, (width, height): (u32, u32), offset: u32, stride: u32) -> Plane<'_> {
        Plane { handle, offset, stride, width, height }
    }

    /// The numbers are those of the extensions, not what the bindings call them.
    #[test]
    fn egl_is_told_that_planes_are_linear() {
        let file = File::open("/dev/null").unwrap();
        let fd = file.as_raw_fd();
        for (format, code, size, offset) in
            [(Fourcc::R8, *b"R8  ", (1280, 720), 0), (Fourcc::Gr88, *b"GR88", (640, 360), 921600)]
        {
            let list = attributes(&plane(file.as_fd(), size, offset, 1300), format).unwrap();
            let (pairs, end) = list.as_chunks::<2>();
            let expected = [
                [0x3057, size.0 as i32],
                [0x3056, size.1 as i32],
                [0x3271, i32::from_le_bytes(code)],
                [0x3272, fd],
                [0x3273, offset as i32],
                [0x3274, 1300],
                // The modifier, which is 0 for linear.
                [0x3443, 0],
                [0x3444, 0],
            ];
            assert_eq!((pairs, end), (&expected[..], &[0x3038][..]), "{format:?}");
        }
    }

    #[test]
    fn offsets_and_strides_beyond_what_egl_takes_are_refused() {
        let file = File::open("/dev/null").unwrap();
        for format in [Fourcc::R8, Fourcc::Gr88] {
            let check = |offset, stride| attributes(&plane(file.as_fd(), (64, 32), offset, stride), format);
            let list = check(MAX, MAX).unwrap();
            assert_eq!((list[9], list[11]), (i32::MAX, i32::MAX));
            for value in [MAX + 1, u32::MAX] {
                assert!(check(value, 64).unwrap_err().contains("offset"), "{value}");
                assert!(check(0, value).unwrap_err().contains("stride"), "{value}");
            }
        }
    }

    #[test]
    fn sizes_that_are_not_positive_are_refused() {
        let file = File::open("/dev/null").unwrap();
        let check = |size| attributes(&plane(file.as_fd(), size, 0, 64), Fourcc::R8);
        assert!(check((1, 1)).is_ok());
        assert!(check((MAX, MAX)).is_ok());
        // Beyond the maximum they would be negative to EGL.
        for value in [0, MAX + 1, u32::MAX] {
            assert!(check((value, 32)).unwrap_err().contains("width"), "{value}");
            assert!(check((64, value)).unwrap_err().contains("height"), "{value}");
        }
    }

    #[test]
    fn nothing_is_imported_without_the_extension() {
        let file = File::open("/dev/null").unwrap();
        let plane = plane(file.as_fd(), (64, 32), 0, 64);
        for others in [&[][..], &["EGL_KHR_image_base", "EGL_EXT_image_dma_buf_import"]] {
            let others: Vec<String> = others.iter().map(|&name| name.into()).collect();
            // SAFETY: it is not used, as an extension is missing.
            let error = unsafe { import(egl::NO_DISPLAY, &others, &plane, Fourcc::R8) }.unwrap_err();
            assert_eq!(error, "EGL has no EGL_EXT_image_dma_buf_import_modifiers");
        }
    }

    /// The display of the context that is current.
    fn current_display() -> EGLDisplay {
        // SAFETY: a context is current, so EGL is loaded and the display initialized. It is never
        // terminated.
        unsafe {
            let display = egl::GetCurrentDisplay();
            let (mut config, mut count) = (std::ptr::null(), 0);
            assert_eq!(egl::GetConfigs(display, &mut config, 1, &mut count), egl::TRUE);
            EGLDisplay::from_raw(display, config).unwrap()
        }
    }

    /// A dmabuf with these bytes, or why there is none. The kernel makes them of ordinary memory for
    /// those who may open the device.
    fn dmabuf_of(bytes: &[u8]) -> Result<OwnedFd, String> {
        #[repr(C)]
        struct Create {
            memfd: u32,
            flags: u32,
            offset: u64,
            size: u64,
        }
        const UDMABUF_CREATE: u32 = 0x4018_7542;

        let device = File::options().read(true).write(true).open("/dev/udmabuf");
        let device = device.map_err(|error| format!("/dev/udmabuf: {error}"))?;
        // SAFETY: plain calls on file descriptors that are owned right away, with a struct of the
        // kernel.
        unsafe {
            let memory = libc::memfd_create(c"plane".as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING);
            assert!(memory >= 0, "memfd_create failed");
            let memory = File::from_raw_fd(memory);
            let size = bytes.len().next_multiple_of(libc::sysconf(libc::_SC_PAGESIZE) as usize) as u64;
            memory.set_len(size).unwrap();
            memory.write_all_at(bytes, 0).unwrap();
            assert_eq!(libc::fcntl(memory.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK), 0);
            let create = Create { memfd: memory.as_raw_fd() as u32, flags: 1, offset: 0, size };
            let dmabuf = libc::ioctl(device.as_raw_fd(), UDMABUF_CREATE as _, &create);
            if dmabuf < 0 {
                return Err(format!("/dev/udmabuf: {}", std::io::Error::last_os_error()));
            }
            Ok(OwnedFd::from_raw_fd(dmabuf))
        }
    }

    /// The red and green of what is in an image, row by row.
    fn pixels_of(context: &Context, image: EglImage, size: (u32, u32)) -> Vec<[u8; 2]> {
        let gl = &context.gl;
        // SAFETY: the context is current, and the image exists.
        unsafe {
            let mut id = 0;
            gl.GenTextures(1, &mut id);
            gl.BindTexture(gl::TEXTURE_2D, id);
            gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as i32);
            gl.EGLImageTargetTexture2DOES(gl::TEXTURE_2D, image);
            assert_eq!(gl.GetError(), gl::NO_ERROR);
            gl.BindTexture(gl::TEXTURE_2D, 0);
            let picture = context.read(NonZeroU32::new(id).unwrap(), size);
            gl.DeleteTextures(1, &id);
            picture.pixels.iter().map(|&[red, green, ..]| [red, green]).collect()
        }
    }

    /// Takes access to `/dev/udmabuf` and an EGL that imports such memory, or says that it was
    /// skipped. Mesa's software rasterizer does with `LIBGL_ALWAYS_SOFTWARE=1`,
    /// `GALLIUM_DRIVER=llvmpipe` and `MESA_LOADER_DRIVER_OVERRIDE=kms_swrast` in the environment.
    #[test]
    fn linear_planes_of_a_dmabuf_are_imported() {
        // Rows of 256 bytes, which is enough for every driver, and something else before the planes.
        const STRIDE: u32 = 256;
        const LUMA: (u32, u32) = (64, 32);
        const CHROMA: (u32, u32) = (32, 16);
        let Some(context) = Context::new() else { return };
        let bytes: Vec<u8> = (0..STRIDE * (1 + LUMA.1 + CHROMA.1)).map(|n| (n * 7 + n / STRIDE * 13) as u8).collect();
        let file = match dmabuf_of(&bytes) {
            Ok(file) => file,
            Err(reason) => return eprintln!("SKIPPED, no dmabuf was imported: {reason}"),
        };
        let display = current_display();
        if let Err(reason) = can_import_planes(&display) {
            return eprintln!("SKIPPED, no dmabuf was imported: {reason}");
        }
        for (format, size, offset, bytes_per_texel) in
            [(Fourcc::R8, LUMA, STRIDE, 1), (Fourcc::Gr88, CHROMA, STRIDE * (1 + LUMA.1), 2)]
        {
            let image = match import_plane(&display, &plane(file.as_fd(), size, offset, STRIDE), format) {
                Ok(image) => image,
                Err(reason) => {
                    // Then it is not about planes if smithay cannot import an ordinary one, either.
                    let mut other = Dmabuf::builder((8, 8), Fourcc::Argb8888, Modifier::Linear, DmabufFlags::empty());
                    other.add_plane(file.try_clone().unwrap(), 0, 0, STRIDE);
                    let other = display.create_image_from_dmabuf(&other.build().unwrap());
                    assert!(other.is_err(), "only planes are refused: {reason}");
                    return eprintln!("SKIPPED, no dmabuf was imported: {reason}");
                }
            };
            // The file is still the caller's, and it is the same one.
            let handle = file.as_fd().try_clone_to_owned();
            assert!(handle.is_ok(), "the file descriptor is gone");
            let pixels = pixels_of(&context, image, size);
            // SAFETY: the image was created on this display and is not used anymore.
            assert_eq!(unsafe { egl::DestroyImageKHR(**display.get_display_handle(), image) }, egl::TRUE);
            let expected: Vec<[u8; 2]> = (0..size.1)
                .flat_map(|y| (0..size.0).map(move |x| (offset + y * STRIDE + x * bytes_per_texel) as usize))
                .map(|at| [bytes[at], if bytes_per_texel == 2 { bytes[at + 1] } else { 0 }])
                .collect();
            assert!(pixels == expected, "{format:?} shows something else");
        }
        eprintln!("imported both planes of a dmabuf");
    }
}
