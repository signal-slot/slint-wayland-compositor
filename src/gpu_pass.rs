//! Drawing a cropped and turned copy of a texture.
//!
//! Slint shows the whole of a texture it borrows, the way it is. For a client buffer on the GPU
//! of which only a part is to be seen, or which is turned or flipped, [`Pass`] therefore draws
//! what is to be seen into a texture of our own. `docs/gpu-buffer-geometry.md` has the reasons.
//!
//! It also makes such a copy of a picture in NV12, which video decoders put out and Slint cannot
//! show: brightness and colour are in two textures, see [`Nv12Source`].
//!
//! This knows nothing of Wayland: the caller says which points of the source belong to the
//! corners of the copy. The OpenGL context is the one Slint renders with, and Slint is not told
//! that somebody else uses it: whatever is touched is put back ([`SavedState`]).

use std::cell::OnceCell;
use std::ffi::{c_void, CStr};
use std::num::NonZeroU32;

use smithay::backend::renderer::gles::ffi as gl;

/// GLSL ES 1.00, as the context may be OpenGL ES 2.0.
const VERTEX_SHADER: &CStr = c"
attribute vec2 position;
attribute vec2 source_point;
varying vec2 point;
void main() {
    point = source_point;
    gl_Position = vec4(position, 0.0, 1.0);
}
";

/// `bounds` has the smallest and the largest point to sample at. `opaque` is 0 or 1. Medium
/// precision, which is all that some GPUs have here, cannot tell the pixels of a large texture
/// apart.
const FRAGMENT_SHADER: &CStr = c"
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
uniform sampler2D source;
uniform vec4 bounds;
uniform float opaque;
varying vec2 point;
void main() {
    vec4 color = texture2D(source, clamp(point, bounds.xy, bounds.zw));
    gl_FragColor = vec4(color.rgb, max(color.a, opaque));
}
";

/// For the two planes of NV12. `point` is a fraction of the picture, which the luma plane is as
/// large as. `chroma_scale` makes one of the chroma plane of it.
const NV12_VERTEX_SHADER: &CStr = c"
attribute vec2 position;
attribute vec2 source_point;
uniform vec2 chroma_scale;
varying vec2 point;
varying vec2 chroma_point;
void main() {
    point = source_point;
    chroma_point = source_point * chroma_scale;
    gl_Position = vec4(position, 0.0, 1.0);
}
";

/// `bounds` and `chroma_bounds` are those of [`FRAGMENT_SHADER`] for the two planes, and only there
/// with [`NV12_CROPPED`] before this. `conversion` is [`Matrix::conversion`], and `offset` is
/// [`Matrix::offset`].
///
/// The points need high precision, as those of [`FRAGMENT_SHADER`] do, and are read at as they come
/// from the vertex shader. For the colours medium precision will do: on a Vivante GPU they were off
/// by one at the most, and the time that saves decided whether video in 1920x1080 was shown at its
/// full rate. Do not fold `offset` into one that is added after the matrix: that was no faster and
/// rounded even colours differently. What is above one or below zero is cut off when it is written.
const NV12_FRAGMENT_SHADER: &CStr = c"
#ifdef GL_FRAGMENT_PRECISION_HIGH
#define POINT highp
#else
#define POINT mediump
#endif
precision mediump float;
uniform mediump sampler2D luma;
uniform mediump sampler2D chroma;
uniform mat3 conversion;
uniform vec3 offset;
varying POINT vec2 point;
varying POINT vec2 chroma_point;
#ifdef CROPPED
uniform POINT vec4 bounds;
uniform POINT vec4 chroma_bounds;
#define LUMA_POINT clamp(point, bounds.xy, bounds.zw)
#define CHROMA_POINT clamp(chroma_point, chroma_bounds.xy, chroma_bounds.zw)
#else
#define LUMA_POINT point
#define CHROMA_POINT chroma_point
#endif
void main() {
    vec3 color = vec3(texture2D(luma, LUMA_POINT).r, texture2D(chroma, CHROMA_POINT).rg);
    gl_FragColor = vec4(conversion * (color - offset), 1.0);
}
";

/// To be put before [`NV12_FRAGMENT_SHADER`] for a part of a picture. For a whole one, the edges of
/// the textures keep the samples inside, which costs nothing.
const NV12_CROPPED: &CStr = c"#define CROPPED\n";

/// How many texture units are used: one for RGB, both for NV12.
const UNITS: usize = 2;

/// Where the attributes of the vertex shader are.
const POSITION: u32 = 0;
const SOURCE_POINT: u32 = 1;
/// Four numbers per vertex: position and point in the source.
const STRIDE: i32 = 4 * size_of::<f32>() as i32;
const SOURCE_POINT_OFFSET: usize = 2 * size_of::<f32>();

/// How far from a whole pixel an edge may be to count as one. Wayland has steps of 1/256.
const WHOLE: f64 = 1.0 / 1024.0;

/// The texture to copy from.
#[derive(Clone, Copy, Debug)]
pub struct Source {
    /// A `GL_TEXTURE_2D`.
    pub texture: NonZeroU32,
    /// Its width and height in pixels.
    pub size: (u32, u32),
    /// The alpha it has means nothing: the copy gets an alpha of one.
    pub opaque: bool,
}

/// A picture in NV12 to copy from, 8 bits in the range that `matrix` names. The copy is opaque RGB.
///
/// The two textures have to be different ones.
#[derive(Clone, Copy, Debug)]
pub struct Nv12Source {
    /// A `GL_TEXTURE_2D` with the brightness (Y) in red, as R8 has it, as large as the picture.
    pub luma: NonZeroU32,
    /// A `GL_TEXTURE_2D` with Cb in red and Cr in green, as GR88 has them. It has the size that
    /// [`chroma_size`] tells.
    pub chroma: NonZeroU32,
    /// Width and height of the picture in pixels.
    pub size: (u32, u32),
    pub matrix: Matrix,
}

/// The size of the chroma plane of a picture in NV12: a pixel of it is for two by two of the
/// picture, or for what is left of them at the right and the bottom edge if the size is odd.
pub fn chroma_size((width, height): (u32, u32)) -> (u32, u32) {
    (width.div_ceil(2), height.div_ceil(2))
}

/// How brightness and colour of a video make RGB: the standard that says so, and the range of
/// the numbers. In limited range Y is from 16 to 235 and Cb and Cr are from 16 to 240, in full
/// range all three are from 0 to 255.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matrix {
    /// BT.601 in limited range.
    Bt601,
    /// BT.709 in limited range.
    Bt709,
    /// BT.601 in full range.
    #[cfg_attr(not(test), expect(dead_code, reason = "no client can ask for full range yet"))]
    Bt601Full,
    /// BT.709 in full range.
    #[cfg_attr(not(test), expect(dead_code, reason = "no client can ask for full range yet"))]
    Bt709Full,
}

/// What it takes to make numbers from 0 to 255 of Y, Cb and Cr as a [`Matrix`] has them. No
/// colour is 128 for Cb and Cr in either range.
#[derive(Clone, Copy, Debug)]
pub struct Levels {
    /// Y of black.
    pub black: u8,
    /// What Y is multiplied by, once `black` is taken off it.
    pub luma: f64,
    /// What Cb and Cr are multiplied by, once 128 is taken off them.
    pub chroma: f64,
}

impl Matrix {
    /// The one to take for a buffer whose client did not say: BT.709 if it is at least 1280 wide
    /// or more than 576 high, as high definition is, and BT.601 otherwise. mpv has the same rule.
    /// The range is always the limited one.
    pub fn for_size((width, height): (u32, u32)) -> Self {
        if width >= 1280 || height > 576 {
            Self::Bt709
        } else {
            Self::Bt601
        }
    }

    /// The shares of red, green and blue in the brightness, from the standards.
    fn shares(self) -> [f64; 3] {
        let (red, blue) = match self {
            Self::Bt601 | Self::Bt601Full => (0.299, 0.114),
            Self::Bt709 | Self::Bt709Full => (0.2126, 0.0722),
        };
        [red, 1.0 - red - blue, blue]
    }

    /// What Cr adds to red, what Cb and what Cr take from green, and what Cb adds to blue, with
    /// the brightness from 0 to 1 and Cb and Cr from -0.5 to 0.5.
    pub fn coefficients(self) -> [f32; 4] {
        let [red, green, blue] = self.shares();
        let (cr, cb) = (2.0 * (1.0 - red), 2.0 * (1.0 - blue));
        [cr, cb * blue / green, cr * red / green, cb].map(|coefficient: f64| coefficient as f32)
    }

    /// The range of the numbers: from black to white, and from the least of a colour to the most.
    pub fn levels(self) -> Levels {
        match self {
            Self::Bt601 | Self::Bt709 => Levels { black: 16, luma: 255.0 / 219.0, chroma: 255.0 / 224.0 },
            Self::Bt601Full | Self::Bt709Full => Levels { black: 0, luma: 1.0, chroma: 1.0 },
        }
    }

    /// Y of black, and Cb and Cr of no colour, as the program reads them from the textures.
    fn offset(self) -> [f32; 3] {
        [f32::from(self.levels().black) / 255.0, 128.0 / 255.0, 128.0 / 255.0]
    }

    /// What Y, Cb and Cr each add to red, green and blue, once [`Self::offset`] is taken off them.
    /// These are the columns of a matrix, as OpenGL wants them.
    fn conversion(self) -> [[f32; 3]; 3] {
        let [red, green, blue] = self.shares();
        let Levels { luma: y, chroma: c, .. } = self.levels();
        let (cb, cr) = (2.0 * (1.0 - blue) * c, 2.0 * (1.0 - red) * c);
        let columns: [[f64; 3]; 3] = [[y; 3], [0.0, -cb * blue / green, cb], [cr, -cr * red / green, 0.0]];
        columns.map(|column| column.map(|coefficient| coefficient as f32))
    }
}

/// The points in the source that belong to the corners of the copy: top left, top right, bottom
/// left, bottom right. They are fractions of the width and height of the source, from 0 to 1.
/// Top is the row that comes first in memory, for the source and for the copy.
///
/// They have to be the corners of a rectangle with edges parallel to those of the source.
pub type Corners = [(f64, f64); 4];

/// The copies made for one user, like a surface: two textures that are drawn into in turn.
///
/// To Slint, a texture that is drawn again is the same image, and what it has cached with it
/// stays as it was. With another texture each time it notices.
///
/// Dropping this does not free the textures, as that needs the context: see [`Self::delete`].
#[derive(Debug, Default)]
pub struct Targets {
    textures: [Option<Target>; 2],
    /// Which one is drawn into next. The other one has what was drawn last.
    next: usize,
}

#[derive(Clone, Copy, Debug)]
struct Target {
    id: NonZeroU32,
    size: (i32, i32),
}

impl Targets {
    /// Deletes the textures.
    ///
    /// # Safety
    ///
    /// The context `pass` was created with has to be current, and nothing may use the textures
    /// anymore.
    pub unsafe fn delete(&mut self, pass: &Pass) {
        for target in self.textures.iter_mut().filter_map(Option::take) {
            pass.gl.DeleteTextures(1, &target.id.get());
        }
    }

    /// The textures there are, the one that was drawn last first.
    #[cfg(test)]
    pub fn ids(&self) -> Vec<NonZeroU32> {
        let in_order = [self.textures[1 - self.next], self.textures[self.next]];
        in_order.into_iter().flatten().map(|target| target.id).collect()
    }
}

/// What it takes to draw the copies. One is enough for all of them.
pub struct Pass {
    gl: gl::Gles2,
    /// Whether the context has what came with OpenGL ES 3.0.
    es3: bool,
    program: u32,
    bounds: i32,
    opaque: i32,
    vertices: u32,
    framebuffer: u32,
    /// Zero, which is none, with OpenGL ES 2.0.
    vertex_array: u32,
    /// Made when it is first asked for. What the driver did not like is kept, too, as it would
    /// not like it the next time either.
    nv12: OnceCell<Result<Nv12Programs, String>>,
}

/// The programs for [`Nv12Source`].
struct Nv12Programs {
    whole: Nv12Program,
    /// Keeps out what is outside of the part that is shown, which takes the GPU longer.
    cropped: Nv12Program,
}

/// One of them, and where its uniforms are.
struct Nv12Program {
    program: u32,
    /// These two are -1 in the program for whole pictures, which OpenGL ignores.
    bounds: i32,
    chroma_bounds: i32,
    chroma_scale: i32,
    conversion: i32,
    offset: i32,
}

/// What to draw from, with what it takes to do so.
#[derive(Clone, Copy)]
enum Input<'a> {
    Rgb(&'a Source),
    Nv12(&'a Nv12Source, &'a Nv12Programs),
}

impl Input<'_> {
    /// Width and height of the picture.
    fn size(&self) -> (u32, u32) {
        match self {
            Self::Rgb(source) => source.size,
            Self::Nv12(source, _) => source.size,
        }
    }

    /// The textures by unit, each with the filter to read it with.
    fn textures(&self, sampling: &Sampling) -> impl Iterator<Item = (u32, NonZeroU32, u32)> {
        let textures: [_; UNITS] = match self {
            Self::Rgb(source) => [Some((source.texture, sampling.filter)), None],
            // The colour of a pixel is always between those of the chroma plane.
            Self::Nv12(source, _) => [Some((source.luma, sampling.filter)), Some((source.chroma, gl::LINEAR))],
        };
        (0..).zip(textures.into_iter().flatten()).map(|(unit, (texture, filter))| (unit, texture, filter))
    }
}

impl Pass {
    /// Compiles the shaders. An error says what the driver did not like.
    ///
    /// # Safety
    ///
    /// `gl` has to have the functions of the current context, and the pass may only be used and
    /// dropped while that context is current.
    pub unsafe fn new(gl: gl::Gles2) -> Result<Self, String> {
        check_functions(&gl)?;
        let es3 = major_version(&gl)? >= 3;
        if es3 {
            check_es3_functions(&gl)?;
        }
        Self::with_version(gl, es3)
    }

    /// # Safety
    ///
    /// See [`Self::new`]. `es3` may only be true if the context is one of OpenGL ES 3.0 or later.
    unsafe fn with_version(gl: gl::Gles2, es3: bool) -> Result<Self, String> {
        let saved = SavedState::new(&gl, es3);
        clear_errors(&gl);
        let program = link_program(&gl, VERTEX_SHADER, &[FRAGMENT_SHADER])?;
        let (mut vertices, mut framebuffer, mut vertex_array) = (0, 0, 0);
        gl.GenBuffers(1, &mut vertices);
        gl.GenFramebuffers(1, &mut framebuffer);
        if es3 {
            gl.GenVertexArrays(1, &mut vertex_array);
        }
        let bounds = gl.GetUniformLocation(program, c"bounds".as_ptr());
        let opaque = gl.GetUniformLocation(program, c"opaque".as_ptr());
        // From here on, dropping it frees everything.
        let nv12 = OnceCell::new();
        let pass = Self { gl: gl.clone(), es3, program, bounds, opaque, vertices, framebuffer, vertex_array, nv12 };
        if es3 {
            gl.BindVertexArray(vertex_array);
            pass.set_attributes();
        }
        let result = check_errors(&gl, "preparing to draw");
        // First what was bound before, then `pass` may go.
        drop(saved);
        result.map(|()| pass)
    }

    /// Compiles the shaders for [`Self::draw_nv12`], unless that was done, and tells whether the
    /// driver takes them. If it does not, [`Self::draw`] works all the same.
    ///
    /// # Safety
    ///
    /// The context the pass was created with has to be current.
    pub unsafe fn prepare_nv12(&self) -> Result<(), String> {
        self.nv12_programs(NV12_FRAGMENT_SHADER).map(|_| ())
    }

    /// As if the driver did not take the shaders for NV12.
    #[cfg(test)]
    pub fn break_nv12(&self) {
        assert!(self.nv12.set(Err("broken by a test".to_string())).is_ok(), "they are compiled already");
    }

    /// `shader` only counts the first time.
    unsafe fn nv12_programs(&self, shader: &CStr) -> Result<&Nv12Programs, String> {
        // SAFETY: the context is current.
        let programs = self.nv12.get_or_init(|| unsafe {
            let _saved = SavedState::new(&self.gl, self.es3);
            clear_errors(&self.gl);
            Nv12Programs::new(&self.gl, shader)
        });
        programs.as_ref().map_err(String::clone)
    }

    /// Draws the part of `source` between `corners` into the next of `targets`, `width` and
    /// `height` pixels large, and returns that texture. Its first row is the top. It is to be
    /// shown instead of the one returned before, which the next call draws into or deletes.
    ///
    /// Colours are copied as they are. A part of whole pixels in its own size is copied
    /// exactly, anything else is interpolated, without the pixels that are not in the part.
    ///
    /// After an error, what was returned last is still there and as it was.
    ///
    /// # Safety
    ///
    /// The context the pass was created with has to be current. `source.texture` has to be a
    /// complete `GL_TEXTURE_2D` of that context and none of `targets`, which have to be from
    /// this pass.
    pub unsafe fn draw(
        &self,
        source: &Source,
        corners: &Corners,
        targets: &mut Targets,
        (width, height): (u32, u32),
    ) -> Result<NonZeroU32, String> {
        self.draw_input(Input::Rgb(source), corners, targets, (width, height))
    }

    /// Like [`Self::draw`], for a picture in NV12: with the same corners, which are fractions of
    /// the picture, the same `targets`, which can be used for both, and the same errors, to which
    /// come those of [`Self::prepare_nv12`].
    ///
    /// The brightness of a part of whole pixels in its own size is taken exactly. The colours are
    /// always interpolated, as there is one for two by two pixels.
    ///
    /// # Safety
    ///
    /// See [`Self::draw`], for both textures.
    pub unsafe fn draw_nv12(
        &self,
        source: &Nv12Source,
        corners: &Corners,
        targets: &mut Targets,
        size: (u32, u32),
    ) -> Result<NonZeroU32, String> {
        let programs = self.nv12_programs(NV12_FRAGMENT_SHADER)?;
        self.draw_input(Input::Nv12(source, programs), corners, targets, size)
    }

    /// # Safety
    ///
    /// See [`Self::draw`].
    unsafe fn draw_input(
        &self,
        input: Input,
        corners: &Corners,
        targets: &mut Targets,
        (width, height): (u32, u32),
    ) -> Result<NonZeroU32, String> {
        let sampling = Sampling::new(input.size(), corners, (width, height))?;
        let size = match (i32::try_from(width), i32::try_from(height)) {
            (Ok(width), Ok(height)) if width > 0 && height > 0 => (width, height),
            _ => return Err(format!("a texture cannot have a size of {width}x{height}")),
        };

        let next = targets.next;
        if let Some(old) = targets.textures[next].take_if(|target| target.size != size) {
            // Before the state is saved: a texture that is bound stops being so with this.
            self.gl.DeleteTextures(1, &old.id.get());
        }
        let saved = SavedState::new(&self.gl, self.es3);
        clear_errors(&self.gl);
        if saved.has_instances() {
            return Err("the vertices are set up for drawing instances, which cannot be undone".into());
        }
        let target = match targets.textures[next] {
            Some(target) => target,
            None => *targets.textures[next].insert(self.create_target(size)?),
        };
        self.render(input, &sampling, target)?;
        targets.next = 1 - next;
        Ok(target.id)
    }

    /// Leaves the texture bound, for [`SavedState`] to put back what was.
    unsafe fn create_target(&self, size: (i32, i32)) -> Result<Target, String> {
        let gl = &self.gl;
        let mut id = 0;
        gl.GenTextures(1, &mut id);
        let id = NonZeroU32::new(id).ok_or("OpenGL has no name for a texture")?;
        gl.BindTexture(gl::TEXTURE_2D, id.get());
        for (name, value) in Sampling::parameters(gl::LINEAR) {
            gl.TexParameteri(gl::TEXTURE_2D, name, value);
        }
        if self.es3 {
            // The null pointer below would be an offset into it.
            gl.BindBuffer(gl::PIXEL_UNPACK_BUFFER, 0);
        }
        let (width, height) = size;
        let (format, kind) = (gl::RGBA, gl::UNSIGNED_BYTE);
        gl.TexImage2D(gl::TEXTURE_2D, 0, format as i32, width, height, 0, format, kind, std::ptr::null());
        if let Err(error) = check_errors(gl, "creating a texture") {
            gl.DeleteTextures(1, &id.get());
            return Err(error);
        }
        Ok(Target { id, size })
    }

    /// Draws, and leaves the state for [`SavedState`] to put back.
    unsafe fn render(&self, input: Input, sampling: &Sampling, target: Target) -> Result<(), String> {
        let gl = &self.gl;
        let to = if self.es3 { gl::DRAW_FRAMEBUFFER } else { gl::FRAMEBUFFER };
        let attach = |texture| {
            // SAFETY: the context is current, and `texture` is ours or zero.
            unsafe { gl.FramebufferTexture2D(to, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, texture, 0) }
        };
        gl.BindFramebuffer(to, self.framebuffer);
        attach(target.id.get());
        let status = gl.CheckFramebufferStatus(to);
        if status != gl::FRAMEBUFFER_COMPLETE {
            attach(0);
            clear_errors(gl);
            return Err(format!("OpenGL cannot draw into a texture (status {status:#x})"));
        }

        for (unit, texture, _) in input.textures(sampling) {
            gl.ActiveTexture(gl::TEXTURE0 + unit);
            gl.BindTexture(gl::TEXTURE_2D, texture.get());
        }
        // If one is not bound, the parameters below would be set for another one.
        if let Err(error) = check_errors(gl, "using the texture to copy") {
            attach(0);
            return Err(error);
        }
        // The parameters belong to the texture, and count as there is no sampler.
        let mut parameters = [None; UNITS];
        for ((unit, _, filter), previous) in input.textures(sampling).zip(&mut parameters) {
            gl.ActiveTexture(gl::TEXTURE0 + unit);
            if self.es3 {
                gl.BindSampler(unit, 0);
            }
            *previous = Some(Sampling::parameters(filter).map(|(name, value)| {
                let mut previous = 0;
                gl.GetTexParameteriv(gl::TEXTURE_2D, name, &mut previous);
                gl.TexParameteri(gl::TEXTURE_2D, name, value);
                (name, previous)
            }));
        }
        if self.es3 {
            gl.Disable(gl::RASTERIZER_DISCARD);
            gl.BindVertexArray(self.vertex_array);
        }
        for capability in CAPABILITIES {
            gl.Disable(capability);
        }
        gl.ColorMask(gl::TRUE, gl::TRUE, gl::TRUE, gl::TRUE);
        gl.Viewport(0, 0, target.size.0, target.size.1);

        gl.BindBuffer(gl::ARRAY_BUFFER, self.vertices);
        let vertices = &sampling.vertices;
        gl.BufferData(gl::ARRAY_BUFFER, size_of_val(vertices) as isize, vertices.as_ptr().cast(), gl::STREAM_DRAW);
        if !self.es3 {
            self.set_attributes();
        }

        let [left, top, right, bottom] = sampling.bounds;
        match input {
            Input::Rgb(source) => {
                gl.UseProgram(self.program);
                gl.Uniform4f(self.bounds, left, top, right, bottom);
                gl.Uniform1f(self.opaque, if source.opaque { 1.0 } else { 0.0 });
            }
            Input::Nv12(source, programs) => {
                let chroma = sampling.chroma(source.size);
                let nv12 = if sampling.is_whole(source.size) { &programs.whole } else { &programs.cropped };
                gl.UseProgram(nv12.program);
                gl.Uniform4f(nv12.bounds, left, top, right, bottom);
                let ChromaSampling { scale, bounds: [left, top, right, bottom] } = chroma;
                gl.Uniform4f(nv12.chroma_bounds, left, top, right, bottom);
                gl.Uniform2f(nv12.chroma_scale, scale[0], scale[1]);
                let conversion = source.matrix.conversion();
                gl.UniformMatrix3fv(nv12.conversion, 1, gl::FALSE, conversion.as_flattened().as_ptr());
                let [y, cb, cr] = source.matrix.offset();
                gl.Uniform3f(nv12.offset, y, cb, cr);
            }
        }
        gl.DrawArrays(gl::TRIANGLE_STRIP, 0, 4);
        let result = check_errors(gl, "drawing a copy of a texture");

        for (unit, parameters) in (0..).zip(parameters.into_iter().flatten()) {
            gl.ActiveTexture(gl::TEXTURE0 + unit);
            for (name, previous) in parameters {
                gl.TexParameteri(gl::TEXTURE_2D, name, previous);
            }
        }
        // A framebuffer keeps what is attached to it from being freed.
        attach(0);
        result
    }

    /// Has the attributes come from our buffer, in the vertex array that is bound.
    unsafe fn set_attributes(&self) {
        let gl = &self.gl;
        gl.BindBuffer(gl::ARRAY_BUFFER, self.vertices);
        for (index, offset) in [(POSITION, 0), (SOURCE_POINT, SOURCE_POINT_OFFSET)] {
            gl.EnableVertexAttribArray(index);
            // With a buffer bound, the pointer is an offset into it.
            gl.VertexAttribPointer(index, 2, gl::FLOAT, gl::FALSE, STRIDE, offset as *const c_void);
        }
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        // SAFETY: the context is current, as `new()` asks for, and these are ours. Names that
        // are zero are ignored.
        unsafe {
            self.gl.DeleteProgram(self.program);
            if let Some(Ok(nv12)) = self.nv12.get() {
                self.gl.DeleteProgram(nv12.whole.program);
                self.gl.DeleteProgram(nv12.cropped.program);
            }
            self.gl.DeleteBuffers(1, &self.vertices);
            self.gl.DeleteFramebuffers(1, &self.framebuffer);
            if self.es3 {
                self.gl.DeleteVertexArrays(1, &self.vertex_array);
            }
        }
    }
}

impl Nv12Programs {
    /// Leaves a program in use, for [`SavedState`] to put back what was.
    ///
    /// # Safety
    ///
    /// The context `gl` is for has to be current.
    unsafe fn new(gl: &gl::Gles2, shader: &CStr) -> Result<Self, String> {
        let whole = Nv12Program::new(gl, &[shader])?;
        match Nv12Program::new(gl, &[NV12_CROPPED, shader]) {
            Ok(cropped) => Ok(Self { whole, cropped }),
            Err(error) => {
                gl.DeleteProgram(whole.program);
                Err(error)
            }
        }
    }
}

impl Nv12Program {
    /// `fragment` has the parts of the fragment shader. Leaves the program in use, for [`SavedState`] to put back what was.
    ///
    /// # Safety
    ///
    /// The context `gl` is for has to be current.
    unsafe fn new(gl: &gl::Gles2, fragment: &[&CStr]) -> Result<Self, String> {
        let program = link_program(gl, NV12_VERTEX_SHADER, fragment)?;
        let uniform = |name: &CStr| {
            // SAFETY: the context is current, and the program is linked.
            unsafe { gl.GetUniformLocation(program, name.as_ptr()) }
        };
        // The units never change, so the program is told once.
        gl.UseProgram(program);
        gl.Uniform1i(uniform(c"luma"), 0);
        gl.Uniform1i(uniform(c"chroma"), 1);
        if let Err(error) = check_errors(gl, "preparing to draw NV12") {
            gl.DeleteProgram(program);
            return Err(error);
        }
        Ok(Self {
            program,
            bounds: uniform(c"bounds"),
            chroma_bounds: uniform(c"chroma_bounds"),
            chroma_scale: uniform(c"chroma_scale"),
            conversion: uniform(c"conversion"),
            offset: uniform(c"offset"),
        })
    }
}

/// Where in the source to take the colours from.
#[derive(Debug)]
struct Sampling {
    filter: u32,
    /// The corners of the part, in pixels.
    points: [[f64; 2]; 4],
    /// Left, top, right and bottom of the points to sample at, as fractions of the source.
    bounds: [f32; 4],
    /// Of a triangle strip.
    vertices: [[f32; 4]; 4],
}

/// Where in the chroma plane of NV12 to take the colours from.
#[derive(Debug, PartialEq)]
struct ChromaSampling {
    /// What makes a fraction of the chroma plane of one of the picture, for x and y.
    scale: [f32; 2],
    /// Like those of [`Sampling`], as fractions of the chroma plane.
    bounds: [f32; 4],
}

impl Sampling {
    fn new(source: (u32, u32), corners: &Corners, target: (u32, u32)) -> Result<Self, String> {
        if source.0 == 0 || source.1 == 0 {
            return Err("the texture to copy is empty".into());
        }
        if corners.iter().any(|(x, y)| !x.is_finite() || !y.is_finite()) {
            return Err("the part of a texture to copy is not finite".into());
        }
        let (width, height) = (f64::from(source.0), f64::from(source.1));
        // In pixels. What is as good as whole is made whole, as the edges decide below which
        // pixels are in the part.
        let points = corners.map(|(x, y)| {
            [(x, width), (y, height)].map(|(fraction, size)| {
                let position = fraction.clamp(0.0, 1.0) * size;
                let whole = position.round();
                if (position - whole).abs() < WHOLE {
                    whole
                } else {
                    position
                }
            })
        });

        let [top_left, top_right, bottom_left, _] = points;
        // One of the two differences is zero, whichever way the part is turned.
        let distance = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() + (a[1] - b[1]).abs();
        let exact = points.as_flattened().iter().all(|position| position.fract() == 0.0)
            && distance(top_left, top_right) == f64::from(target.0)
            && distance(top_left, bottom_left) == f64::from(target.1);

        // The first row of a texture is at the bottom for OpenGL.
        let positions = [[-1.0, -1.0], [1.0, -1.0], [-1.0, 1.0], [1.0, 1.0]];
        let mut vertices = [[0.0; 4]; 4];
        for ((vertex, [x, y]), point) in vertices.iter_mut().zip(positions).zip(points) {
            *vertex = [x, y, (point[0] / width) as f32, (point[1] / height) as f32];
        }
        let filter = if exact { gl::NEAREST } else { gl::LINEAR };
        Ok(Self { filter, points, bounds: Self::bounds(&points, [width, height]), vertices })
    }

    /// The points to sample at for a part with these corners, in a texture of this size.
    ///
    /// From the centre of the first pixel that is in the part to that of the last, so that the
    /// interpolation does not reach for the ones next to them.
    fn bounds(points: &[[f64; 2]; 4], size: [f64; 2]) -> [f32; 4] {
        let range = |axis: usize| {
            let (positions, size) = (points.map(|point| point[axis]), size[axis]);
            let first = positions.into_iter().fold(f64::INFINITY, f64::min).floor().min(size - 1.0) + 0.5;
            let last = positions.into_iter().fold(0.0, f64::max).ceil() - 0.5;
            ((first / size) as f32, (last.max(first) / size) as f32)
        };
        let ((left, right), (top, bottom)) = (range(0), range(1));
        [left, top, right, bottom]
    }

    /// Whether the part has pixels at all four edges of the source, whose size this takes. The
    /// texture, which repeats its edges, then keeps the samples within `bounds` by itself, and that
    /// of the chroma plane does the same for its part.
    fn is_whole(&self, (width, height): (u32, u32)) -> bool {
        let (width, height) = (f64::from(width), f64::from(height));
        let corners = [[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]];
        self.bounds == Self::bounds(&corners, [width, height])
    }

    /// The same part in the chroma plane of a picture in NV12, whose size this takes.
    ///
    /// It goes by pixels of the picture, two of which are one of the chroma plane: with an odd
    /// size, the plane reaches half a pixel further than the picture. A pixel of the plane
    /// belongs to the part if one of its pixels of the picture does.
    ///
    /// The colour counts as that of the centre of the two by two pixels. H.264 usually has it
    /// further left, half a pixel of the picture, between the two pixels of the left column.
    /// That is not corrected.
    fn chroma(&self, size: (u32, u32)) -> ChromaSampling {
        let (width, height) = chroma_size(size);
        let plane = [f64::from(width), f64::from(height)];
        let points = self.points.map(|point| point.map(|position| position / 2.0));
        ChromaSampling {
            scale: [(f64::from(size.0) / 2.0 / plane[0]) as f32, (f64::from(size.1) / 2.0 / plane[1]) as f32],
            bounds: Self::bounds(&points, plane),
        }
    }

    /// The parameters of a texture to be sampled with this filter. OpenGL ES 2.0 wants the
    /// edges clamped if the size is not a power of two.
    fn parameters(filter: u32) -> [(u32, i32); 4] {
        [
            (gl::TEXTURE_MIN_FILTER, filter as i32),
            (gl::TEXTURE_MAG_FILTER, filter as i32),
            (gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE as i32),
            (gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE as i32),
        ]
    }
}

/// What would keep the copy from being drawn, or change its colours.
const CAPABILITIES: [u32; 6] =
    [gl::BLEND, gl::CULL_FACE, gl::DEPTH_TEST, gl::DITHER, gl::SCISSOR_TEST, gl::STENCIL_TEST];

/// The state of OpenGL that is touched here, except for the parameters of the textures that are
/// copied. Dropping it puts everything back.
struct SavedState<'a> {
    gl: &'a gl::Gles2,
    framebuffer: u32,
    viewport: [i32; 4],
    color_mask: [u8; 4],
    capabilities: [bool; CAPABILITIES.len()],
    program: u32,
    array_buffer: u32,
    active_texture: u32,
    /// Those of the units used here.
    textures: [u32; UNITS],
    vertices: SavedVertices,
}

/// What differs between the versions of OpenGL ES.
enum SavedVertices {
    /// The attributes are changed in whatever they belong to: there can be vertex arrays by an
    /// extension.
    Es2([Attribute; 2]),
    /// A vertex array of our own is used. The rest is what OpenGL ES 2.0 does not have at all.
    Es3 { vertex_array: u32, samplers: [u32; UNITS], unpack_buffer: u32, rasterizer_discard: bool },
}

struct Attribute {
    index: u32,
    enabled: bool,
    size: i32,
    kind: u32,
    normalized: bool,
    stride: i32,
    buffer: u32,
    pointer: *mut c_void,
    divisor: i32,
}

impl<'a> SavedState<'a> {
    /// Leaves the first texture unit active, and can leave an error to be cleared.
    ///
    /// # Safety
    ///
    /// The context `gl` is for has to be current, here and when this is dropped, and `es3` may
    /// only be true if it is one of OpenGL ES 3.0 or later.
    unsafe fn new(gl: &'a gl::Gles2, es3: bool) -> Self {
        let get = |name| {
            let mut value = 0;
            // SAFETY: the context is current, and the names used below have one value.
            unsafe { gl.GetIntegerv(name, &mut value) };
            value as u32
        };
        let mut viewport = [0; 4];
        gl.GetIntegerv(gl::VIEWPORT, viewport.as_mut_ptr());
        let mut color_mask = [0; 4];
        gl.GetBooleanv(gl::COLOR_WRITEMASK, color_mask.as_mut_ptr());
        let active_texture = get(gl::ACTIVE_TEXTURE);
        // Texture and sampler are asked for of the active unit.
        let (mut textures, mut samplers) = ([0; UNITS], [0; UNITS]);
        for unit in (0..UNITS).rev() {
            gl.ActiveTexture(gl::TEXTURE0 + unit as u32);
            textures[unit] = get(gl::TEXTURE_BINDING_2D);
            if es3 {
                samplers[unit] = get(gl::SAMPLER_BINDING);
            }
        }
        let vertices = if es3 {
            SavedVertices::Es3 {
                vertex_array: get(gl::VERTEX_ARRAY_BINDING),
                samplers,
                unpack_buffer: get(gl::PIXEL_UNPACK_BUFFER_BINDING),
                rasterizer_discard: gl.IsEnabled(gl::RASTERIZER_DISCARD) == gl::TRUE,
            }
        } else {
            SavedVertices::Es2([POSITION, SOURCE_POINT].map(|index| Attribute::new(gl, index)))
        };
        Self {
            gl,
            // This also is what has the number of DRAW_FRAMEBUFFER_BINDING.
            framebuffer: get(gl::FRAMEBUFFER_BINDING),
            viewport,
            color_mask,
            capabilities: CAPABILITIES.map(|capability| gl.IsEnabled(capability) == gl::TRUE),
            program: get(gl::CURRENT_PROGRAM),
            array_buffer: get(gl::ARRAY_BUFFER_BINDING),
            active_texture,
            textures,
            vertices,
        }
    }

    /// Whether our attributes would be the same for all vertices. OpenGL ES 2.0 can have this
    /// by an extension, whose functions are not loaded.
    fn has_instances(&self) -> bool {
        matches!(&self.vertices, SavedVertices::Es2(attributes) if attributes.iter().any(|a| a.divisor != 0))
    }
}

impl Drop for SavedState<'_> {
    fn drop(&mut self) {
        let gl = self.gl;
        let switch = |capability, on| {
            // SAFETY: the context is current.
            unsafe {
                if on {
                    gl.Enable(capability);
                } else {
                    gl.Disable(capability);
                }
            }
        };
        // SAFETY: the context is current, as `new()` asks for, and all of this was the case
        // there before. Nothing that belongs to somebody else has been deleted since.
        unsafe {
            match &self.vertices {
                SavedVertices::Es2(attributes) => {
                    gl.BindFramebuffer(gl::FRAMEBUFFER, self.framebuffer);
                    for attribute in attributes {
                        attribute.restore(gl);
                    }
                }
                SavedVertices::Es3 { vertex_array, samplers, unpack_buffer, rasterizer_discard } => {
                    // The one that is read from was not touched.
                    gl.BindFramebuffer(gl::DRAW_FRAMEBUFFER, self.framebuffer);
                    gl.BindVertexArray(*vertex_array);
                    for (unit, sampler) in (0..).zip(samplers) {
                        gl.BindSampler(unit, *sampler);
                    }
                    gl.BindBuffer(gl::PIXEL_UNPACK_BUFFER, *unpack_buffer);
                    switch(gl::RASTERIZER_DISCARD, *rasterizer_discard);
                }
            }
            // After the attributes, which need their own buffer bound.
            gl.BindBuffer(gl::ARRAY_BUFFER, self.array_buffer);
            gl.UseProgram(self.program);
            for (unit, texture) in (0..).zip(self.textures) {
                gl.ActiveTexture(gl::TEXTURE0 + unit);
                gl.BindTexture(gl::TEXTURE_2D, texture);
            }
            gl.ActiveTexture(self.active_texture);
            for (capability, on) in CAPABILITIES.into_iter().zip(self.capabilities) {
                switch(capability, on);
            }
            let [red, green, blue, alpha] = self.color_mask;
            gl.ColorMask(red, green, blue, alpha);
            let [x, y, width, height] = self.viewport;
            gl.Viewport(x, y, width, height);
        }
    }
}

impl Attribute {
    /// # Safety
    ///
    /// The context `gl` is for has to be current.
    unsafe fn new(gl: &gl::Gles2, index: u32) -> Self {
        let get = |name| {
            let mut value = 0;
            // SAFETY: the context is current, and the names used below have one value.
            unsafe { gl.GetVertexAttribiv(index, name, &mut value) };
            value
        };
        let mut pointer = std::ptr::null_mut();
        // The bindings have it for constant, but it is written to.
        gl.GetVertexAttribPointerv(index, gl::VERTEX_ATTRIB_ARRAY_POINTER, &raw mut pointer);
        Self {
            index,
            enabled: get(gl::VERTEX_ATTRIB_ARRAY_ENABLED) != 0,
            size: get(gl::VERTEX_ATTRIB_ARRAY_SIZE),
            kind: get(gl::VERTEX_ATTRIB_ARRAY_TYPE) as u32,
            normalized: get(gl::VERTEX_ATTRIB_ARRAY_NORMALIZED) != 0,
            stride: get(gl::VERTEX_ATTRIB_ARRAY_STRIDE),
            buffer: get(gl::VERTEX_ATTRIB_ARRAY_BUFFER_BINDING) as u32,
            pointer,
            // Without the extension this is an error and stays zero.
            divisor: get(gl::VERTEX_ATTRIB_ARRAY_DIVISOR),
        }
    }

    /// Leaves the buffer of the attribute bound.
    ///
    /// # Safety
    ///
    /// The context has to be current, with the vertex array bound this was read from.
    unsafe fn restore(&self, gl: &gl::Gles2) {
        gl.BindBuffer(gl::ARRAY_BUFFER, self.buffer);
        let normalized = if self.normalized { gl::TRUE } else { gl::FALSE };
        gl.VertexAttribPointer(self.index, self.size, self.kind, normalized, self.stride, self.pointer);
        if self.enabled {
            gl.EnableVertexAttribArray(self.index);
        } else {
            gl.DisableVertexAttribArray(self.index);
        }
    }
}

/// Fails if one of these functions is missing: calling it would panic.
macro_rules! check_loaded {
    ($gl:expr, $($function:ident)*) => {{
        $(if !$gl.$function.is_loaded() {
            return Err(concat!("OpenGL has no function gl", stringify!($function)).into());
        })*
        Ok(())
    }};
}

/// What is used here of OpenGL ES 2.0.
#[rustfmt::skip]
fn check_functions(gl: &gl::Gles2) -> Result<(), String> {
    check_loaded!(gl,
        ActiveTexture AttachShader BindAttribLocation BindBuffer BindFramebuffer BindTexture BufferData
        CheckFramebufferStatus ColorMask CompileShader CreateProgram CreateShader DeleteBuffers DeleteFramebuffers
        DeleteProgram DeleteShader DeleteTextures Disable DisableVertexAttribArray DrawArrays Enable
        EnableVertexAttribArray FramebufferTexture2D GenBuffers GenFramebuffers GenTextures GetBooleanv GetError
        GetIntegerv GetProgramInfoLog GetProgramiv GetShaderInfoLog GetShaderiv GetString GetTexParameteriv
        GetUniformLocation GetVertexAttribPointerv GetVertexAttribiv IsEnabled LinkProgram ShaderSource TexImage2D
        TexParameteri Uniform1f Uniform1i Uniform2f Uniform3f Uniform4f UniformMatrix3fv UseProgram VertexAttribPointer
        Viewport
    )
}

/// What is used here of OpenGL ES 3.0.
fn check_es3_functions(gl: &gl::Gles2) -> Result<(), String> {
    check_loaded!(gl, BindSampler BindVertexArray DeleteVertexArrays GenVertexArrays)
}

/// The major version of OpenGL ES. That a function was found does not say that the context has
/// it, so this has to be asked for.
///
/// # Safety
///
/// The context `gl` is for has to be current.
unsafe fn major_version(gl: &gl::Gles2) -> Result<u32, String> {
    let version = gl.GetString(gl::VERSION);
    if version.is_null() {
        return Err("OpenGL does not tell its version".into());
    }
    let version = CStr::from_ptr(version.cast()).to_string_lossy();
    parse_major_version(&version).ok_or_else(|| format!("not a version of OpenGL ES: {version}"))
}

fn parse_major_version(version: &str) -> Option<u32> {
    version.strip_prefix("OpenGL ES ")?.split('.').next()?.parse().ok()
}

/// Forgets errors that are pending, as they are not about what follows.
///
/// # Safety
///
/// The context `gl` is for has to be current.
unsafe fn clear_errors(gl: &gl::Gles2) {
    // There is one flag per kind of error at the most. A context that is lost may never stop.
    for _ in 0..32 {
        if gl.GetError() == gl::NO_ERROR {
            break;
        }
    }
}

/// # Safety
///
/// The context `gl` is for has to be current.
unsafe fn check_errors(gl: &gl::Gles2, doing: &str) -> Result<(), String> {
    let error = gl.GetError();
    if error == gl::NO_ERROR {
        return Ok(());
    }
    clear_errors(gl);
    Err(format!("OpenGL failed at {doing} (error {error:#x})"))
}

/// The fragment shader comes in parts, which count as one text.
///
/// # Safety
///
/// The context `gl` is for has to be current.
unsafe fn link_program(gl: &gl::Gles2, vertex: &CStr, fragment: &[&CStr]) -> Result<u32, String> {
    let vertex = compile_shader(gl, gl::VERTEX_SHADER, &[vertex])?;
    let fragment = match compile_shader(gl, gl::FRAGMENT_SHADER, fragment) {
        Ok(fragment) => fragment,
        Err(error) => {
            gl.DeleteShader(vertex);
            return Err(error);
        }
    };
    let program = gl.CreateProgram();
    gl.AttachShader(program, vertex);
    gl.AttachShader(program, fragment);
    // The program keeps them for as long as it needs them.
    gl.DeleteShader(vertex);
    gl.DeleteShader(fragment);
    gl.BindAttribLocation(program, POSITION, c"position".as_ptr());
    gl.BindAttribLocation(program, SOURCE_POINT, c"source_point".as_ptr());
    gl.LinkProgram(program);
    let mut linked = 0;
    gl.GetProgramiv(program, gl::LINK_STATUS, &mut linked);
    if linked == 0 {
        let error = read_log(|size, length, log| gl.GetProgramInfoLog(program, size, length, log));
        gl.DeleteProgram(program);
        clear_errors(gl);
        return Err(format!("OpenGL cannot link the shaders: {error}"));
    }
    Ok(program)
}

/// # Safety
///
/// The context `gl` is for has to be current.
unsafe fn compile_shader(gl: &gl::Gles2, kind: u32, source: &[&CStr]) -> Result<u32, String> {
    let shader = gl.CreateShader(kind);
    // Without lengths, the sources end with a NUL byte.
    let source: Vec<_> = source.iter().map(|part| part.as_ptr()).collect();
    gl.ShaderSource(shader, source.len() as i32, source.as_ptr(), std::ptr::null());
    gl.CompileShader(shader);
    let mut compiled = 0;
    gl.GetShaderiv(shader, gl::COMPILE_STATUS, &mut compiled);
    if compiled == 0 {
        let error = read_log(|size, length, log| gl.GetShaderInfoLog(shader, size, length, log));
        gl.DeleteShader(shader);
        clear_errors(gl);
        return Err(format!("OpenGL cannot compile a shader: {error}"));
    }
    Ok(shader)
}

/// The start of a log. `get` takes the size of the buffer, where to write the length, and the
/// buffer.
fn read_log(get: impl FnOnce(i32, *mut i32, *mut gl::types::GLchar)) -> String {
    let mut log = [0_u8; 1024];
    let mut length = 0;
    get(log.len() as i32, &mut length, log.as_mut_ptr().cast());
    let length = usize::try_from(length).unwrap_or(0).min(log.len());
    String::from_utf8_lossy(&log[..length]).trim().to_owned()
}

/// These draw with whatever EGL has without a screen, which is Mesa's software rasterizer on a
/// machine without a GPU. Without such an EGL they pass and say so, which
/// `cargo test --lib gpu_pass -- --nocapture` shows. With `REQUIRE_GPU_PASS_TESTS` set, as in CI,
/// they fail instead.
#[cfg(test)]
pub mod tests {
    use smithay::backend::egl::ffi as egl_ffi;
    use smithay::backend::egl::ffi::egl;
    use std::sync::OnceLock;

    use super::*;

    /// An OpenGL ES context that is current on this thread, without a surface.
    pub struct Context {
        display: egl::types::EGLDisplay,
        context: egl::types::EGLContext,
        pub gl: gl::Gles2,
        es3: bool,
    }

    impl Context {
        pub fn new() -> Option<Self> {
            // SAFETY: nothing else is current on the thread of a test.
            let context = unsafe { Self::create() };
            let required = std::env::var_os("REQUIRE_GPU_PASS_TESTS").is_some();
            context
                .inspect_err(|reason| {
                    assert!(!required, "REQUIRE_GPU_PASS_TESTS is set, but nothing can be drawn: {reason}");
                    eprintln!("SKIPPED, nothing was drawn: {reason}");
                })
                .ok()
        }

        unsafe fn create() -> Result<Self, String> {
            // smithay panics without the library.
            if libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL).is_null() {
                return Err("there is no libEGL.so.1".into());
            }
            let extensions = egl_ffi::make_sure_egl_is_loaded().map_err(|error| error.to_string())?;
            if !extensions.iter().any(|extension| extension == "EGL_MESA_platform_surfaceless") {
                return Err("EGL has no EGL_MESA_platform_surfaceless".into());
            }
            // The display is the same for all tests, and stays.
            let (platform, native) = (egl::PLATFORM_SURFACELESS_MESA, std::ptr::null_mut());
            let display = egl::GetPlatformDisplayEXT(platform, native, std::ptr::null());
            if display == egl::NO_DISPLAY || egl::Initialize(display, &mut 0, &mut 0) == egl::FALSE {
                return Err("EGL has no display without a screen".into());
            }
            let (surfaces, renderable) = (egl::SURFACE_TYPE as i32, egl::RENDERABLE_TYPE as i32);
            let attributes = [surfaces, 0, renderable, egl::OPENGL_ES2_BIT as i32, egl::NONE as i32];
            let (mut config, mut count) = (std::ptr::null(), 0);
            egl::ChooseConfig(display, attributes.as_ptr(), &mut config, 1, &mut count);
            egl::BindAPI(egl::OPENGL_ES_API);
            // Mesa gives the newest version that is compatible, which is 3.x if it has that.
            let attributes = [egl::CONTEXT_CLIENT_VERSION as i32, 2, egl::NONE as i32];
            let context = egl::CreateContext(display, config, egl::NO_CONTEXT, attributes.as_ptr());
            if count == 0 || context == egl::NO_CONTEXT {
                return Err("EGL cannot create a context for OpenGL ES".into());
            }
            if egl::MakeCurrent(display, egl::NO_SURFACE, egl::NO_SURFACE, context) == egl::FALSE {
                egl::DestroyContext(display, context);
                return Err("EGL needs a surface".into());
            }
            let gl = gl::Gles2::load_with(|name| {
                let name = std::ffi::CString::new(name).unwrap();
                egl::GetProcAddress(name.as_ptr()).cast()
            });
            let text = |name| CStr::from_ptr(gl.GetString(name).cast()).to_string_lossy();
            eprintln!("drawing with {}, {}", text(gl::RENDERER), text(gl::VERSION));
            let es3 = major_version(&gl).unwrap() >= 3;
            Ok(Self { display, context, gl, es3 })
        }

        /// A pass for each version of OpenGL ES there is. The one for 2.0 works with the others
        /// as well.
        pub(super) fn passes(&self) -> Vec<Pass> {
            let versions = if self.es3 { vec![false, true] } else { vec![false] };
            // SAFETY: the context is current, and `es3` only if it is.
            versions.into_iter().map(|es3| unsafe { Pass::with_version(self.gl.clone(), es3) }.unwrap()).collect()
        }

        pub fn texture(&self, format: u32, (width, height): (u32, u32), pixels: &[u8]) -> NonZeroU32 {
            let gl = &self.gl;
            // SAFETY: the context is current. Rows of three bytes per pixel are not padded.
            unsafe {
                let mut id = 0;
                gl.GenTextures(1, &mut id);
                gl.BindTexture(gl::TEXTURE_2D, id);
                gl.PixelStorei(gl::UNPACK_ALIGNMENT, 1);
                let (width, height, data) = (width as i32, height as i32, pixels.as_ptr().cast());
                gl.TexImage2D(gl::TEXTURE_2D, 0, format as i32, width, height, 0, format, gl::UNSIGNED_BYTE, data);
                gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::LINEAR as i32);
                gl.BindTexture(gl::TEXTURE_2D, 0);
                assert_eq!(gl.GetError(), gl::NO_ERROR);
                NonZeroU32::new(id).unwrap()
            }
        }

        fn source(&self, picture: &Picture) -> Source {
            let texture = self.texture(gl::RGBA, picture.size, picture.pixels.as_flattened());
            Source { texture, size: picture.size, opaque: false }
        }

        pub fn read(&self, texture: NonZeroU32, size: (u32, u32)) -> Picture {
            let gl = &self.gl;
            let mut pixels = vec![[0; 4]; (size.0 * size.1) as usize];
            // SAFETY: the context is current, and there is room for four bytes per pixel.
            unsafe {
                let mut framebuffer = 0;
                gl.GenFramebuffers(1, &mut framebuffer);
                gl.BindFramebuffer(gl::FRAMEBUFFER, framebuffer);
                let (to, kind) = (gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D);
                gl.FramebufferTexture2D(gl::FRAMEBUFFER, to, kind, texture.get(), 0);
                assert_eq!(gl.CheckFramebufferStatus(gl::FRAMEBUFFER), gl::FRAMEBUFFER_COMPLETE);
                let (width, height, data) = (size.0 as i32, size.1 as i32, pixels.as_mut_ptr().cast());
                gl.ReadPixels(0, 0, width, height, gl::RGBA, gl::UNSIGNED_BYTE, data);
                gl.BindFramebuffer(gl::FRAMEBUFFER, 0);
                gl.DeleteFramebuffers(1, &framebuffer);
                assert_eq!(gl.GetError(), gl::NO_ERROR);
            }
            Picture { size, pixels }
        }

        /// Draws once and reads what came out.
        fn copy(&self, pass: &Pass, source: &Source, corners: &Corners, size: (u32, u32)) -> Picture {
            let mut targets = Targets::default();
            // SAFETY: the context is current, and the source is a texture of this test.
            unsafe {
                let texture = pass.draw(source, corners, &mut targets, size).unwrap();
                let picture = self.read(texture, size);
                targets.delete(pass);
                picture
            }
        }
    }

    impl Drop for Context {
        fn drop(&mut self) {
            // SAFETY: the context is one of ours and not used anymore.
            unsafe {
                egl::MakeCurrent(self.display, egl::NO_SURFACE, egl::NO_SURFACE, egl::NO_CONTEXT);
                egl::DestroyContext(self.display, self.context);
            }
        }
    }

    #[derive(Debug, PartialEq)]
    pub struct Picture {
        pub size: (u32, u32),
        pub pixels: Vec<[u8; 4]>,
    }

    impl Picture {
        pub fn new((width, height): (u32, u32), color: impl Fn(u32, u32) -> [u8; 4]) -> Self {
            let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).map(|(x, y)| color(x, y)).collect();
            Self { size: (width, height), pixels }
        }

        /// Neither symmetric nor smooth, and translucent: every pixel is different.
        fn pattern() -> Self {
            Self::new((8, 6), |x, y| {
                let n = x + 8 * y;
                [(n * 5) as u8, (n * 101 % 256) as u8, (255 - n * 3) as u8, (n * 59 % 256) as u8]
            })
        }

        fn at(&self, x: u32, y: u32) -> [u8; 4] {
            self.pixels[(x + y * self.size.0) as usize]
        }

        /// The colour at a point, interpolated between the pixels around it that are in `part`.
        pub fn interpolated(&self, x: f64, y: f64, part: Part) -> [f64; 4] {
            let neighbours = |position: f64, first: f64, last: f64| {
                let position = (position - 0.5).clamp(first.floor(), last.ceil() - 1.0);
                let low = position.floor();
                let high = (low + 1.0).min(last.ceil() - 1.0);
                [(low as u32, 1.0 - position.fract()), (high as u32, position.fract())]
            };
            let mut color = [0.0; 4];
            for (y, vertical) in neighbours(y, part.top, part.bottom) {
                for (x, horizontal) in neighbours(x, part.left, part.right) {
                    for (sum, value) in color.iter_mut().zip(self.at(x, y)) {
                        *sum += vertical * horizontal * f64::from(value);
                    }
                }
            }
            color
        }
    }

    /// A part of a picture, in pixels.
    #[derive(Clone, Copy, Debug)]
    pub struct Part {
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
    }

    impl Part {
        pub const fn new(left: f64, top: f64, right: f64, bottom: f64) -> Self {
            Self { left, top, right, bottom }
        }

        pub fn whole((width, height): (u32, u32)) -> Self {
            Self::new(0.0, 0.0, width.into(), height.into())
        }

        /// The point in the picture for one in the copy, which is given in fractions.
        pub fn point(self, orientation: Orientation, u: f64, v: f64) -> (f64, f64) {
            let (x, y) = orientation(u, v);
            (self.left + x * (self.right - self.left), self.top + y * (self.bottom - self.top))
        }

        pub(super) fn corners(self, orientation: Orientation, (width, height): (u32, u32)) -> Corners {
            [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)].map(|(u, v)| {
                let (x, y) = self.point(orientation, u, v);
                (x / f64::from(width), y / f64::from(height))
            })
        }
    }

    /// Where a point of the copy is in the part, both in fractions.
    pub type Orientation = fn(f64, f64) -> (f64, f64);

    /// All eight, and whether width and height change places.
    pub const ORIENTATIONS: [(&str, bool, Orientation); 8] = [
        ("as it is", false, |u, v| (u, v)),
        ("turned by 90 degrees", true, |u, v| (v, 1.0 - u)),
        ("turned by 180 degrees", false, |u, v| (1.0 - u, 1.0 - v)),
        ("turned by 270 degrees", true, |u, v| (1.0 - v, u)),
        ("flipped", false, |u, v| (1.0 - u, v)),
        ("flipped, turned by 90 degrees", true, |u, v| (v, u)),
        ("flipped, turned by 180 degrees", false, |u, v| (u, 1.0 - v)),
        ("flipped, turned by 270 degrees", true, |u, v| (1.0 - v, 1.0 - u)),
    ];

    /// Draws a part in all orientations. The size is that of the copy before it is turned.
    fn check_orientations(
        picture: &Picture,
        part: Part,
        (width, height): (u32, u32),
        check: impl Fn([u8; 4], (f64, f64), &str),
    ) {
        let Some(context) = Context::new() else { return };
        let source = context.source(picture);
        check_copies(&context, picture.size, part, (width, height), check, |pass, corners, size| {
            context.copy(pass, &source, corners, size)
        });
    }

    /// The same for whatever `copy` draws from, which has the size `source`.
    fn check_copies(
        context: &Context,
        source: (u32, u32),
        part: Part,
        (width, height): (u32, u32),
        check: impl Fn([u8; 4], (f64, f64), &str),
        copy: impl Fn(&Pass, &Corners, (u32, u32)) -> Picture,
    ) {
        for pass in context.passes() {
            for (name, turned, orientation) in ORIENTATIONS {
                let size = if turned { (height, width) } else { (width, height) };
                let copy = copy(&pass, &part.corners(orientation, source), size);
                for y in 0..size.1 {
                    for x in 0..size.0 {
                        let u = (f64::from(x) + 0.5) / f64::from(size.0);
                        let v = (f64::from(y) + 0.5) / f64::from(size.1);
                        let what = format!("{name}, pixel {x},{y}, OpenGL ES 3: {}", pass.es3);
                        check(copy.at(x, y), part.point(orientation, u, v), &what);
                    }
                }
            }
        }
    }

    fn check_exact(picture: &Picture, part: Part) {
        let size = ((part.right - part.left) as u32, (part.bottom - part.top) as u32);
        check_orientations(picture, part, size, |color, (x, y), what| {
            assert_eq!(color, picture.at(x as u32, y as u32), "{what}");
        });
    }

    fn check_interpolated(part: Part, size: (u32, u32)) {
        let picture = Picture::pattern();
        check_orientations(&picture, part, size, |color, (x, y), what| {
            let expected = picture.interpolated(x, y, part);
            // OpenGL may interpolate in steps of 1/256, in both directions.
            let close = color.iter().zip(expected).all(|(color, expected)| (f64::from(*color) - expected).abs() < 2.6);
            assert!(close, "{what}: {color:?} instead of {expected:?}");
        });
    }

    #[test]
    fn whole_texture_in_all_orientations() {
        let picture = Picture::pattern();
        check_exact(&picture, Part::whole(picture.size));
    }

    #[test]
    fn part_of_whole_pixels_in_all_orientations() {
        check_exact(&Picture::pattern(), Part::new(3.0, 1.0, 7.0, 4.0));
        check_exact(&Picture::pattern(), Part::new(7.0, 5.0, 8.0, 6.0));
    }

    /// Where the numbers in the shader are least precise.
    #[test]
    fn large_texture_is_copied_exactly() {
        let picture = Picture::new((1921, 1083), |x, y| (x + y * 1921).wrapping_mul(2_654_435_761).to_le_bytes());
        let Some(context) = Context::new() else { return };
        let source = context.source(&picture);
        for pass in context.passes() {
            let corners = Part::whole(picture.size).corners(|u, v| (u, v), picture.size);
            assert!(context.copy(&pass, &source, &corners, picture.size) == picture);
            let corners = Part::whole(picture.size).corners(|u, v| (1.0 - v, u), picture.size);
            let turned = Picture::new((1083, 1921), |x, y| picture.at(1920 - y, x));
            assert!(context.copy(&pass, &source, &corners, turned.size) == turned);
        }
    }

    #[test]
    fn fractional_part_in_all_orientations() {
        check_interpolated(Part::new(1.25, 0.75, 6.5, 4.25), (6, 4));
        check_interpolated(Part::new(1.25, 0.75, 6.5, 4.25), (21, 14));
    }

    #[test]
    fn enlarged_and_reduced_part_in_all_orientations() {
        check_interpolated(Part::new(3.0, 1.0, 7.0, 4.0), (16, 9));
        check_interpolated(Part::new(0.0, 0.0, 8.0, 6.0), (5, 4));
    }

    #[test]
    fn part_smaller_than_a_pixel() {
        check_interpolated(Part::new(4.25, 2.25, 4.5, 2.5), (1, 1));
        // Nothing at all, at the far corner: the pixel that is closest.
        let picture = Picture::pattern();
        check_orientations(&picture, Part::new(8.0, 6.0, 8.0, 6.0), (1, 1), |color, _, what| {
            assert_eq!(color, picture.at(7, 5), "{what}");
        });
    }

    #[test]
    fn nothing_from_outside_of_the_part_gets_in() {
        let (inside, outside) = ([0, 255, 0, 255], [255, 0, 255, 0]);
        let picture =
            Picture::new((8, 6), |x, y| if (2..5).contains(&x) && (1..4).contains(&y) { inside } else { outside });
        for part in [Part::new(2.0, 1.0, 5.0, 4.0), Part::new(2.9, 1.9, 4.1, 3.1)] {
            check_orientations(&picture, part, (30, 24), |color, _, what| assert_eq!(color, inside, "{what}"));
        }
    }

    #[test]
    fn copy_of_a_source_without_alpha_is_opaque() {
        let Some(context) = Context::new() else { return };
        let opaque = |[red, green, blue, _]: [u8; 4]| [red, green, blue, 255];
        let picture = Picture::pattern();
        let (width, height) = picture.size;
        for pass in context.passes() {
            let mut source = context.source(&picture);
            for (name, turned, orientation) in ORIENTATIONS {
                let size = if turned { (height, width) } else { (width, height) };
                let corners = Part::whole(picture.size).corners(orientation, picture.size);
                source.opaque = false;
                let mut expected = context.copy(&pass, &source, &corners, size);
                expected.pixels.iter_mut().for_each(|color| *color = opaque(*color));
                source.opaque = true;
                assert_eq!(context.copy(&pass, &source, &corners, size), expected, "{name}");
            }
            let part = Part::new(1.25, 0.75, 6.5, 4.25).corners(|u, v| (u, v), picture.size);
            let copy = context.copy(&pass, &source, &part, (21, 14));
            assert!(copy.pixels.iter().all(|color| color[3] == 255));

            // A format that has no alpha, without being told.
            let rgb: Vec<u8> = picture.pixels.iter().flat_map(|color| color[..3].to_vec()).collect();
            let texture = context.texture(gl::RGB, picture.size, &rgb);
            let source = Source { texture, size: picture.size, opaque: false };
            let corners = Part::whole(picture.size).corners(|u, v| (u, v), picture.size);
            let copy = context.copy(&pass, &source, &corners, picture.size);
            assert_eq!(copy, Picture::new(picture.size, |x, y| opaque(picture.at(x, y))));
        }
    }

    /// All alphas with colours up to them, as Wayland has them, while Slint blends.
    #[test]
    fn translucent_colours_come_out_unchanged() {
        let Some(context) = Context::new() else { return };
        let picture = Picture::new((256, 4), |alpha, y| {
            let alpha = alpha as u8;
            [alpha, alpha / 2, if y % 2 == 0 { 0 } else { alpha }, alpha]
        });
        for pass in context.passes() {
            // SAFETY: the context is current.
            unsafe {
                context.gl.Enable(gl::BLEND);
                context.gl.BlendFunc(gl::ONE, gl::ONE_MINUS_SRC_ALPHA);
            }
            let source = context.source(&picture);
            let corners = Part::whole(picture.size).corners(|u, v| (u, v), picture.size);
            let mut targets = Targets::default();
            // Also when the texture has been drawn into before.
            for _ in 0..4 {
                // SAFETY: the context is current, and the source is a texture of this test.
                let copy = unsafe { pass.draw(&source, &corners, &mut targets, picture.size) }.unwrap();
                assert_eq!(context.read(copy, picture.size), picture);
            }
        }
    }

    #[test]
    fn textures_are_used_in_turn() {
        let Some(context) = Context::new() else { return };
        let first = Picture::pattern();
        let second = Picture::new(first.size, |x, y| first.at(7 - x, y));
        let sources = [context.source(&first), context.source(&second)];
        let size = first.size;
        let corners = Part::whole(size).corners(|u, v| (u, v), size);
        for pass in context.passes() {
            let mut targets = Targets::default();
            // SAFETY: the context is current, and the sources are textures of this test.
            unsafe {
                let a = pass.draw(&sources[0], &corners, &mut targets, size).unwrap();
                let b = pass.draw(&sources[1], &corners, &mut targets, size).unwrap();
                assert_ne!(a, b);
                assert_eq!(context.read(a, size), first, "the one before is left alone");
                assert_eq!(context.read(b, size), second);
                assert_eq!(pass.draw(&sources[1], &corners, &mut targets, size), Ok(a));
                assert_eq!(context.read(a, size), second);

                // What is shown stays while the size changes, and when nothing can be drawn.
                let c = pass.draw(&sources[0], &corners, &mut targets, (16, 12)).unwrap();
                assert_ne!(c, a);
                assert_eq!(context.read(a, size), second);
                let shown = context.read(c, (16, 12));
                pass.draw(&sources[0], &corners, &mut targets, (1 << 20, 1)).unwrap_err();
                pass.draw(&sources[0], &corners, &mut targets, (0, 1)).unwrap_err();
                assert_eq!(context.read(c, (16, 12)), shown);
                let d = pass.draw(&sources[0], &corners, &mut targets, (16, 12)).unwrap();
                assert_ne!(d, c);
                assert_eq!(context.read(d, (16, 12)), shown);

                targets.delete(&pass);
                for texture in [a, b, c, d] {
                    assert_eq!(context.gl.IsTexture(texture.get()), gl::FALSE);
                }
                targets.delete(&pass);
                assert_eq!(context.gl.GetError(), gl::NO_ERROR);
            }
        }
    }

    /// Everything the pass might have changed, by name.
    fn state(context: &Context) -> Vec<(String, Vec<i64>)> {
        let gl = &context.gl;
        let mut state = Vec::new();
        let mut add = |name: String, values: &[i32]| state.push((name, values.iter().map(|v| (*v).into()).collect()));
        let integers = |name| {
            let mut values = [0; 4];
            // SAFETY: the context is current, and none of these has more than four values.
            unsafe { gl.GetIntegerv(name, values.as_mut_ptr()) };
            values
        };
        macro_rules! add_integers {
            ($($name:ident)*) => { $(add(stringify!($name).into(), &integers(gl::$name));)* };
        }
        add_integers!(
            FRAMEBUFFER_BINDING RENDERBUFFER_BINDING VIEWPORT SCISSOR_BOX COLOR_WRITEMASK DEPTH_WRITEMASK
            STENCIL_WRITEMASK STENCIL_FUNC STENCIL_REF CULL_FACE_MODE FRONT_FACE DEPTH_FUNC BLEND_SRC_RGB BLEND_SRC_ALPHA
            BLEND_DST_RGB BLEND_DST_ALPHA BLEND_EQUATION_RGB BLEND_EQUATION_ALPHA BLEND_COLOR COLOR_CLEAR_VALUE
            CURRENT_PROGRAM ARRAY_BUFFER_BINDING ELEMENT_ARRAY_BUFFER_BINDING ACTIVE_TEXTURE UNPACK_ALIGNMENT
            PACK_ALIGNMENT BLEND CULL_FACE DEPTH_TEST DITHER SCISSOR_TEST STENCIL_TEST POLYGON_OFFSET_FILL
            SAMPLE_ALPHA_TO_COVERAGE SAMPLE_COVERAGE
        );
        if context.es3 {
            add_integers!(
                READ_FRAMEBUFFER_BINDING VERTEX_ARRAY_BINDING PIXEL_UNPACK_BUFFER_BINDING PIXEL_PACK_BUFFER_BINDING
                COPY_READ_BUFFER_BINDING COPY_WRITE_BUFFER_BINDING UNIFORM_BUFFER_BINDING RASTERIZER_DISCARD
                UNPACK_ROW_LENGTH UNPACK_SKIP_PIXELS UNPACK_SKIP_ROWS PRIMITIVE_RESTART_FIXED_INDEX
            );
        }
        // SAFETY: the context is current. The active unit is put back.
        unsafe {
            let active = integers(gl::ACTIVE_TEXTURE)[0] as u32;
            for unit in 0..3 {
                gl.ActiveTexture(gl::TEXTURE0 + unit);
                add(format!("texture of unit {unit}"), &integers(gl::TEXTURE_BINDING_2D));
                if context.es3 {
                    add(format!("sampler of unit {unit}"), &integers(gl::SAMPLER_BINDING));
                }
            }
            gl.ActiveTexture(active);
            for index in 0..4 {
                let mut names = vec![
                    gl::VERTEX_ATTRIB_ARRAY_ENABLED,
                    gl::VERTEX_ATTRIB_ARRAY_SIZE,
                    gl::VERTEX_ATTRIB_ARRAY_TYPE,
                    gl::VERTEX_ATTRIB_ARRAY_NORMALIZED,
                    gl::VERTEX_ATTRIB_ARRAY_STRIDE,
                    gl::VERTEX_ATTRIB_ARRAY_BUFFER_BINDING,
                ];
                if context.es3 {
                    names.push(gl::VERTEX_ATTRIB_ARRAY_DIVISOR);
                }
                for name in names {
                    let mut value = 0;
                    gl.GetVertexAttribiv(index, name, &mut value);
                    add(format!("attribute {index}, {name:#x}"), &[value]);
                }
                let mut pointer = std::ptr::null_mut();
                gl.GetVertexAttribPointerv(index, gl::VERTEX_ATTRIB_ARRAY_POINTER, &raw mut pointer);
                add(format!("attribute {index}, pointer"), &[pointer as usize as i32]);
            }
            assert_eq!(gl.GetError(), gl::NO_ERROR);
        }
        state
    }

    fn texture_parameters(context: &Context, texture: NonZeroU32) -> [i32; 4] {
        let gl = &context.gl;
        // SAFETY: the context is current. What is bound is put back.
        unsafe {
            let mut bound = 0;
            gl.GetIntegerv(gl::TEXTURE_BINDING_2D, &mut bound);
            gl.BindTexture(gl::TEXTURE_2D, texture.get());
            let parameters = Sampling::parameters(0).map(|(name, _)| {
                let mut value = 0;
                gl.GetTexParameteriv(gl::TEXTURE_2D, name, &mut value);
                value
            });
            gl.BindTexture(gl::TEXTURE_2D, bound as u32);
            parameters
        }
    }

    /// Sets what would keep a careless pass from drawing, or is easily lost. What only OpenGL
    /// ES 3.0 has is left alone for the pass that does not know it.
    unsafe fn make_unusual(context: &Context, es3: bool) {
        let gl = &context.gl;
        let mut buffers = [0; 3];
        gl.GenBuffers(3, buffers.as_mut_ptr());
        let texture = |color| context.texture(gl::RGBA, (1, 1), &[color; 4]).get();
        for unit in 0..3 {
            gl.ActiveTexture(gl::TEXTURE0 + unit);
            gl.BindTexture(gl::TEXTURE_2D, texture(unit as u8));
        }
        gl.ActiveTexture(gl::TEXTURE2);

        let mut framebuffer = 0;
        gl.GenFramebuffers(1, &mut framebuffer);
        gl.BindFramebuffer(gl::FRAMEBUFFER, framebuffer);
        gl.UseProgram(link_program(gl, VERTEX_SHADER, &[FRAGMENT_SHADER]).unwrap());

        if context.es3 {
            let mut vertex_array = 0;
            gl.GenVertexArrays(1, &mut vertex_array);
            gl.BindVertexArray(vertex_array);
        }
        if es3 {
            gl.GenFramebuffers(1, &mut framebuffer);
            gl.BindFramebuffer(gl::READ_FRAMEBUFFER, framebuffer);
            // It repeats and is not complete without mipmaps: the copy would be black.
            let mut samplers = [0; 3];
            gl.GenSamplers(3, samplers.as_mut_ptr());
            for (unit, sampler) in samplers.into_iter().enumerate() {
                gl.SamplerParameteri(sampler, gl::TEXTURE_MIN_FILTER, gl::NEAREST_MIPMAP_NEAREST as i32);
                gl.BindSampler(unit as u32, sampler);
            }
            // Too small for any texture.
            gl.BindBuffer(gl::PIXEL_UNPACK_BUFFER, buffers[2]);
            gl.BufferData(gl::PIXEL_UNPACK_BUFFER, 4, std::ptr::null(), gl::STATIC_DRAW);
            gl.PixelStorei(gl::UNPACK_ROW_LENGTH, 77);
            gl.Enable(gl::RASTERIZER_DISCARD);
            gl.VertexAttribDivisor(POSITION, 1);
        }
        gl.BindBuffer(gl::ARRAY_BUFFER, buffers[0]);
        gl.VertexAttribPointer(POSITION, 3, gl::SHORT, gl::TRUE, 20, 8 as *const c_void);
        gl.VertexAttribPointer(SOURCE_POINT, 1, gl::UNSIGNED_BYTE, gl::FALSE, 5, 3 as *const c_void);
        gl.EnableVertexAttribArray(SOURCE_POINT);
        gl.BindBuffer(gl::ARRAY_BUFFER, buffers[1]);
        gl.BindBuffer(gl::ELEMENT_ARRAY_BUFFER, buffers[0]);

        for capability in [gl::BLEND, gl::CULL_FACE, gl::DEPTH_TEST, gl::SCISSOR_TEST, gl::STENCIL_TEST] {
            gl.Enable(capability);
        }
        gl.BlendFunc(gl::ZERO, gl::SRC_ALPHA);
        gl.CullFace(gl::FRONT_AND_BACK);
        gl.DepthFunc(gl::NEVER);
        gl.StencilFunc(gl::NEVER, 1, 0xff);
        gl.Scissor(1, 2, 3, 4);
        gl.Viewport(5, 6, 7, 8);
        gl.ColorMask(gl::TRUE, gl::FALSE, gl::FALSE, gl::TRUE);
        gl.ClearColor(0.0, 1.0, 0.0, 1.0);
        assert_eq!(gl.GetError(), gl::NO_ERROR);
    }

    #[test]
    fn state_is_put_back() {
        let Some(context) = Context::new() else { return };
        let gl = &context.gl;
        let picture = Picture::pattern();
        let turned = Picture::new((6, 8), |x, y| picture.at(7 - y, x));
        let corners = Part::whole(picture.size).corners(|u, v| (1.0 - v, u), picture.size);
        let versions = if context.es3 { vec![false, true] } else { vec![false] };
        for es3 in versions {
            let source = context.source(&picture);
            // SAFETY: the context is current, and the source is a texture of this test.
            unsafe {
                gl.BindTexture(gl::TEXTURE_2D, source.texture.get());
                gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST_MIPMAP_LINEAR as i32);
                gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, gl::REPEAT as i32);
                make_unusual(&context, es3);
                let before = state(&context);
                let parameters = texture_parameters(&context, source.texture);

                let pass = Pass::with_version(gl.clone(), es3).unwrap();
                assert_eq!(state(&context), before, "creating a pass");
                let mut targets = Targets::default();
                let mut copy = source.texture;
                // Two that make a texture and one that does not.
                for _ in 0..3 {
                    copy = pass.draw(&source, &corners, &mut targets, turned.size).unwrap();
                    assert_eq!(state(&context), before, "drawing");
                    assert_eq!(texture_parameters(&context, source.texture), parameters);
                }

                // Errors: an empty copy, one that is too large, and a texture without content.
                pass.draw(&source, &corners, &mut targets, (0, 1)).unwrap_err();
                pass.draw(&source, &corners, &mut targets, (1 << 20, 1)).unwrap_err();
                assert_eq!(state(&context), before, "failing to create a texture");
                let mut empty = 0;
                gl.GenTextures(1, &mut empty);
                let empty = Target { id: NonZeroU32::new(empty).unwrap(), size: (1, 1) };
                let error = {
                    let _saved = SavedState::new(gl, es3);
                    gl.BindTexture(gl::TEXTURE_2D, empty.id.get());
                    pass.render(Input::Rgb(&source), &Sampling::new(source.size, &corners, (1, 1)).unwrap(), empty)
                };
                assert!(error.unwrap_err().contains("draw into"));
                assert_eq!(state(&context), before, "failing to draw");
                assert_eq!(texture_parameters(&context, source.texture), parameters);

                // It was drawn in spite of all that. The state has to be usual for reading.
                if es3 {
                    gl.BindBuffer(gl::PIXEL_UNPACK_BUFFER, 0);
                }
                assert_eq!(context.read(copy, turned.size), turned);

                let before = state(&context);
                targets.delete(&pass);
                drop(pass);
                assert_eq!(state(&context), before, "deleting everything");
            }
        }
    }

    #[test]
    fn instances_that_cannot_be_undone_are_an_error() {
        let Some(context) = Context::new().filter(|context| context.es3) else { return };
        let source = context.source(&Picture::pattern());
        let corners = Part::whole(source.size).corners(|u, v| (u, v), source.size);
        // SAFETY: the context is current, and the source is a texture of this test.
        unsafe {
            let pass = Pass::with_version(context.gl.clone(), false).unwrap();
            context.gl.VertexAttribDivisor(SOURCE_POINT, 1);
            let before = state(&context);
            let mut targets = Targets::default();
            let error = pass.draw(&source, &corners, &mut targets, source.size).unwrap_err();
            assert!(error.contains("instances"), "{error}");
            assert_eq!(state(&context), before);
        }
    }

    #[test]
    fn errors_of_shaders_are_told() {
        let Some(context) = Context::new() else { return };
        let gl = &context.gl;
        // SAFETY: the context is current.
        unsafe {
            let error = link_program(gl, VERTEX_SHADER, &[c"void main() { nonsense }"]).unwrap_err();
            assert!(error.contains("compile"), "{error}");
            let error = link_program(gl, c"nonsense", &[FRAGMENT_SHADER]).unwrap_err();
            assert!(error.contains("compile"), "{error}");
            // `point` is not what the other shader has.
            let vertex = c"varying vec4 point; void main() { point = vec4(0.0); gl_Position = point; }";
            let error = link_program(gl, vertex, &[FRAGMENT_SHADER]).unwrap_err();
            assert!(error.contains("link"), "{error}");
            assert_eq!(gl.GetError(), gl::NO_ERROR);
        }
    }

    #[test]
    fn missing_functions_are_told() {
        let gl = gl::Gles2::load_with(|_| std::ptr::null());
        // SAFETY: none of the functions is there, so none is called.
        let error = unsafe { Pass::new(gl) }.err().unwrap();
        assert!(error.contains("no function"), "{error}");
    }

    #[test]
    fn pass_is_made_for_the_version_of_the_context() {
        let Some(context) = Context::new() else { return };
        // SAFETY: the context is current.
        let pass = unsafe { Pass::new(context.gl.clone()) }.unwrap();
        assert_eq!(pass.es3, context.es3);
    }

    #[test]
    fn versions() {
        assert_eq!(parse_major_version("OpenGL ES 2.0 Mesa 25.2.8"), Some(2));
        assert_eq!(parse_major_version("OpenGL ES 3.2 Mesa 25.2.8"), Some(3));
        assert_eq!(parse_major_version("4.5 (Compatibility Profile) Mesa 25.2.8"), None);
        assert_eq!(parse_major_version(""), None);
    }

    #[test]
    fn corners_that_make_no_sense() {
        let corners = |x| [(x, 0.0), (1.0, 0.0), (x, 1.0), (1.0, 1.0)];
        assert!(Sampling::new((8, 6), &corners(f64::NAN), (8, 6)).is_err());
        assert!(Sampling::new((8, 6), &corners(f64::INFINITY), (8, 6)).is_err());
        assert!(Sampling::new((0, 6), &corners(0.0), (8, 6)).is_err());
        // Rounding may have led a little beyond the edge.
        let sampling = Sampling::new((8, 6), &corners(-1e-9), (8, 6)).unwrap();
        assert_eq!(sampling.filter, gl::NEAREST);
        assert_eq!(sampling.bounds, [0.5 / 8.0, 0.5 / 6.0, 7.5 / 8.0, 5.5 / 6.0]);
    }

    /// A picture in NV12: Y in the first number of the one, Cb and Cr in the first two of the
    /// other.
    pub struct Nv12Picture {
        pub luma: Picture,
        pub chroma: Picture,
        pub matrix: Matrix,
    }

    impl Nv12Picture {
        pub fn new(size: (u32, u32), luma: impl Fn(u32, u32) -> u8, chroma: impl Fn(u32, u32) -> [u8; 2]) -> Self {
            let luma = Picture::new(size, |x, y| [luma(x, y), 0, 0, 0]);
            let chroma = Picture::new((size.0.div_ceil(2), size.1.div_ceil(2)), |x, y| {
                let [cb, cr] = chroma(x, y);
                [cb, cr, 0, 0]
            });
            Self { luma, chroma, matrix: Matrix::Bt709 }
        }

        /// One colour all over.
        pub(super) fn plain([y, cb, cr]: [u8; 3], matrix: Matrix) -> Self {
            Self { matrix, ..Self::new((4, 4), |_, _| y, |_, _| [cb, cr]) }
        }

        /// Neither symmetric nor smooth, and without colours that would have to be cut off.
        fn pattern(size: (u32, u32)) -> Self {
            Self::new(
                size,
                |x, y| 80 + ((x + size.0 * y) * 37 % 90) as u8,
                |x, y| {
                    let n = x + size.0.div_ceil(2) * y;
                    [100 + (n * 23 % 56) as u8, 100 + (n * 41 % 57) as u8]
                },
            )
        }

        /// The colour at a point of the picture, as [`Picture::interpolated`] has it.
        pub fn color(&self, x: f64, y: f64, part: Part) -> [f64; 3] {
            let half = Part::new(part.left / 2.0, part.top / 2.0, part.right / 2.0, part.bottom / 2.0);
            let [luma, ..] = self.luma.interpolated(x, y, part);
            let [cb, cr, ..] = self.chroma.interpolated(x / 2.0, y / 2.0, half);
            rgb([luma, cb, cr], self.matrix)
        }
    }

    /// The conversion with the numbers usually given for it, from 0 to 255.
    pub(super) fn rgb([y, cb, cr]: [f64; 3], matrix: Matrix) -> [f64; 3] {
        let (cb, cr) = (cb - 128.0, cr - 128.0);
        let (y, cb, cr) = match matrix {
            Matrix::Bt601 | Matrix::Bt709 => ((y - 16.0) * 255.0 / 219.0, cb * 255.0 / 224.0, cr * 255.0 / 224.0),
            Matrix::Bt601Full | Matrix::Bt709Full => (y, cb, cr),
        };
        let color = match matrix {
            Matrix::Bt601 | Matrix::Bt601Full => [y + 1.402 * cr, y - 0.344136 * cb - 0.714136 * cr, y + 1.772 * cb],
            Matrix::Bt709 | Matrix::Bt709Full => [y + 1.5748 * cr, y - 0.187324 * cb - 0.468124 * cr, y + 1.8556 * cb],
        };
        color.map(|value| value.clamp(0.0, 255.0))
    }

    pub fn assert_close(color: [u8; 4], expected: [f64; 3], tolerance: f64, what: &str) {
        let close =
            color.iter().zip(expected).all(|(color, expected)| (f64::from(*color) - expected).abs() <= tolerance);
        assert!(close && color[3] == 255, "{what}: {color:?} instead of {expected:?}");
    }

    impl Context {
        pub(super) fn nv12_source(&self, picture: &Nv12Picture) -> Nv12Source {
            let luma: Vec<u8> = picture.luma.pixels.iter().map(|pixel| pixel[0]).collect();
            let chroma: Vec<u8> = picture.chroma.pixels.iter().flat_map(|pixel| [pixel[0], pixel[1]]).collect();
            Nv12Source {
                luma: self.texture(gl::RED, picture.luma.size, &luma),
                chroma: self.texture(gl::RG, picture.chroma.size, &chroma),
                size: picture.luma.size,
                matrix: picture.matrix,
            }
        }

        pub(super) fn copy_nv12(
            &self,
            pass: &Pass,
            source: &Nv12Source,
            corners: &Corners,
            size: (u32, u32),
        ) -> Picture {
            let mut targets = Targets::default();
            // SAFETY: the context is current, and the source is made of textures of this test.
            unsafe {
                let texture = pass.draw_nv12(source, corners, &mut targets, size).unwrap();
                let picture = self.read(texture, size);
                targets.delete(pass);
                picture
            }
        }
    }

    fn check_nv12(picture: &Nv12Picture, part: Part, size: (u32, u32)) {
        let Some(context) = Context::new() else { return };
        let tolerance = context.nv12_interpolated();
        let source = context.nv12_source(picture);
        let check = |color, (x, y), what: &str| assert_close(color, picture.color(x, y, part), tolerance, what);
        check_copies(&context, source.size, part, size, check, |pass, corners, size| {
            context.copy_nv12(pass, &source, corners, size)
        });
    }

    /// Mesa's software rasterizer rounds what it interpolates to whole steps, so Y, Cb and Cr can
    /// be off by one each. The conversion makes at most 1.2 and 2.1 of that, and rounds again.
    const NV12_ROUNDED: f64 = 3.8;

    /// On a CPU without SSSE3 that rasterizer cuts off instead, once from one pixel
    /// to the next and once from one row to the next. Y, Cb and Cr can then be off by two each. The
    /// conversion makes at most 2.4 and 4.2 of that, and rounds once.
    const NV12_CUT_OFF: f64 = 7.1;

    impl Context {
        /// How far the colours of an interpolated NV12 picture may be off with this renderer.
        pub fn nv12_interpolated(&self) -> f64 {
            static TOLERANCE: OnceLock<f64> = OnceLock::new();
            *TOLERANCE.get_or_init(|| if self.cuts_off_interpolation() { NV12_CUT_OFF } else { NV12_ROUNDED })
        }

        /// Draws a point a quarter of the way from a Y of 100 to one of 103, which is 100.75. A
        /// renderer that rounds, or interpolates more finely, shows the grey of 101 or 100.75,
        /// which is 99. One that cuts off shows that of 100, which is 98. The step is small, so that
        /// a point that is slightly off does not matter.
        fn cuts_off_interpolation(&self) -> bool {
            let picture = Nv12Picture::new((2, 1), |x, _| 100 + 3 * x as u8, |_, _| [128, 128]);
            let source = self.nv12_source(&picture);
            // Of four pixels across two, the second is that point.
            let corners = Part::whole((2, 1)).corners(|u, v| (u, v), (2, 1));
            let grey = self.copy_nv12(&self.passes()[0], &source, &corners, (4, 1)).at(1, 0)[0];
            for texture in [source.luma, source.chroma] {
                // SAFETY: the context is current, and the texture is of this function.
                unsafe { self.gl.DeleteTextures(1, &texture.get()) };
            }
            assert!(grey == 98 || grey == 99, "a grey of {grey} tells nothing about interpolation");
            eprintln!("interpolation is {}", if grey == 98 { "cut off" } else { "rounded or finer" });
            grey == 98
        }
    }

    /// What may be seen of the pixels around a part. The bounds are the centres of its outermost
    /// pixels, which `f32` cannot always hold, and V3D 4.2 cuts such a point down to a step of
    /// 1/256: that much of the neighbour gets in. With outside colours at the far ends, Y, Cb and
    /// Cr are off by one each, which is up to 2.1 after the conversion.
    const NV12_NEIGHBOUR_STEP: f64 = 2.1;

    /// How far the colours of a picture in one colour may be off. More than one step, as the
    /// driver of the STM32MP257F-DK, which computes them in medium precision, was off by up to
    /// 1.041 (64 of 32768 pixels were above 1.0, commit 145ff82).
    pub(super) const NV12_PLAIN: f64 = 1.1;

    #[test]
    fn nv12_colours() {
        let Some(context) = Context::new() else { return };
        let corners = Part::whole((4, 4)).corners(|u, v| (u, v), (4, 4));
        let passes = context.passes();
        let check = |ycbcr: [u8; 3], matrix, expected: [f64; 3]| {
            let source = context.nv12_source(&Nv12Picture::plain(ycbcr, matrix));
            for pass in &passes {
                let copy = context.copy_nv12(pass, &source, &corners, (4, 4));
                for color in copy.pixels {
                    let what = format!("{ycbcr:?}, {matrix:?}, OpenGL ES 3: {}", pass.es3);
                    assert_close(color, expected, NV12_PLAIN, &what);
                }
            }
            for texture in [source.luma, source.chroma] {
                // SAFETY: the context is current, and the texture is of this test.
                unsafe { context.gl.DeleteTextures(1, &texture.get()) };
            }
        };

        // As the tables of the standards have them.
        let (black, white) = ([0.0; 3], [255.0; 3]);
        let (red, green, blue) = ([255.0, 0.0, 0.0], [0.0, 255.0, 0.0], [0.0, 0.0, 255.0]);
        for matrix in [Matrix::Bt601, Matrix::Bt709] {
            check([16, 128, 128], matrix, black);
            check([235, 128, 128], matrix, white);
            check([126, 128, 128], matrix, [128.1; 3]);
            // Out of range.
            check([0, 128, 128], matrix, black);
            check([255, 128, 128], matrix, white);
        }
        check([81, 90, 240], Matrix::Bt601, red);
        check([145, 54, 34], Matrix::Bt601, green);
        check([41, 240, 110], Matrix::Bt601, blue);
        check([63, 102, 240], Matrix::Bt709, red);
        check([173, 42, 26], Matrix::Bt709, green);
        check([32, 240, 118], Matrix::Bt709, blue);

        // Whatever else there is, extremes included.
        let values = [0, 1, 16, 77, 128, 200, 240, 255];
        for matrix in [Matrix::Bt601, Matrix::Bt709] {
            for y in values {
                for cb in values {
                    for cr in values {
                        check([y, cb, cr], matrix, rgb([y, cb, cr].map(f64::from), matrix));
                    }
                }
            }
        }
    }

    #[test]
    fn nv12_whole_picture_in_all_orientations() {
        for size in [(8, 6), (7, 5), (7, 6), (8, 5), (1, 1), (3, 1)] {
            let picture = Nv12Picture::pattern(size);
            check_nv12(&picture, Part::whole(size), size);
        }
    }

    #[test]
    fn nv12_cropped_in_all_orientations() {
        let picture = Nv12Picture::pattern((9, 7));
        // Beginning and ending at even and at odd pixels, and up to the odd edge.
        for part in [Part::new(2.0, 2.0, 6.0, 4.0), Part::new(3.0, 1.0, 8.0, 4.0), Part::new(5.0, 3.0, 9.0, 7.0)] {
            let size = ((part.right - part.left) as u32, (part.bottom - part.top) as u32);
            check_nv12(&picture, part, size);
        }
    }

    #[test]
    fn nv12_fractional_and_enlarged_in_all_orientations() {
        let picture = Nv12Picture::pattern((9, 7));
        check_nv12(&picture, Part::new(1.25, 0.75, 6.5, 4.25), (6, 4));
        check_nv12(&picture, Part::new(1.25, 0.75, 6.5, 4.25), (21, 14));
        check_nv12(&picture, Part::new(3.0, 1.0, 7.0, 4.0), (16, 9));
        check_nv12(&picture, Part::whole((9, 7)), (25, 20));
        check_nv12(&picture, Part::whole((9, 7)), (5, 4));
        check_nv12(&picture, Part::new(4.25, 2.25, 4.5, 2.5), (1, 1));
        // Nothing at all, at the far corner: the pixel that is closest.
        let ([y, ..], [cb, cr, ..]) = (picture.luma.at(8, 6), picture.chroma.at(4, 3));
        let expected = rgb([y, cb, cr].map(f64::from), picture.matrix);
        let Some(context) = Context::new() else { return };
        let source = context.nv12_source(&picture);
        let check = |color, _, what: &str| assert_close(color, expected, 2.0, what);
        check_copies(&context, (9, 7), Part::new(9.0, 7.0, 9.0, 7.0), (1, 1), check, |pass, corners, size| {
            context.copy_nv12(pass, &source, corners, size)
        });
    }

    /// Without colours, each brightness makes a grey of its own, which tells them apart.
    #[test]
    fn nv12_luma_of_whole_pixels_is_exact() {
        let Some(context) = Context::new() else { return };
        let neutral =
            |size, luma: &dyn Fn(u32, u32) -> u8| context.nv12_source(&Nv12Picture::new(size, luma, |_, _| [128, 128]));
        let (all, size, turned) = ((220, 1), (1921, 1083), (1083, 1921));
        let level = |x: u32, y: u32| ((x + y * 1921).wrapping_mul(2_654_435_761) >> 8) % all.0;
        let levels = neutral(all, &|x, _| 16 + x as u8);
        let source = neutral(size, &|x, y| 16 + level(x, y) as u8);
        for pass in context.passes() {
            let greys = context.copy_nv12(&pass, &levels, &Part::whole(all).corners(|u, v| (u, v), all), all);
            for (x, grey) in (0..).zip(&greys.pixels) {
                assert_close(*grey, [f64::from(x) * 255.0 / 219.0; 3], 1.0, "grey");
            }
            assert!(greys.pixels.is_sorted_by(|a, b| a[0] < b[0]));

            let corners = Part::whole(size).corners(|u, v| (u, v), size);
            let expected = Picture::new(size, |x, y| greys.at(level(x, y), 0));
            assert!(context.copy_nv12(&pass, &source, &corners, size) == expected);
            let corners = Part::whole(size).corners(|u, v| (1.0 - v, u), size);
            let expected = Picture::new(turned, |x, y| greys.at(level(1920 - y, x), 0));
            assert!(context.copy_nv12(&pass, &source, &corners, turned) == expected);
        }
    }

    #[test]
    fn nv12_nothing_from_outside_of_the_part_gets_in() {
        let inside = [120, 100, 150];
        let expected = rgb(inside.map(f64::from), Matrix::Bt709);
        // First and last pixel of the picture, and of the chroma plane, that belong to the part.
        // The size is odd, and the last part reaches to its edge.
        for (part, [left, top, right, bottom], chroma) in [
            (Part::new(2.0, 2.0, 6.0, 4.0), [2, 2, 5, 3], [1, 1, 2, 1]),
            (Part::new(3.0, 1.0, 6.0, 4.0), [3, 1, 5, 3], [1, 0, 2, 1]),
            (Part::new(2.9, 1.9, 4.1, 3.1), [2, 1, 4, 3], [1, 0, 2, 1]),
            (Part::new(6.0, 4.0, 9.0, 7.0), [6, 4, 8, 6], [3, 2, 4, 3]),
        ] {
            let picture = Nv12Picture::new(
                (9, 7),
                |x, y| if (left..=right).contains(&x) && (top..=bottom).contains(&y) { inside[0] } else { 255 },
                |x, y| {
                    let [left, top, right, bottom] = chroma;
                    let is_inside = (left..=right).contains(&x) && (top..=bottom).contains(&y);
                    if is_inside {
                        [inside[1], inside[2]]
                    } else {
                        [255, 0]
                    }
                },
            );
            let Some(context) = Context::new() else { return };
            let source = context.nv12_source(&picture);
            let check = |color, _, what: &str| assert_close(color, expected, NV12_NEIGHBOUR_STEP, what);
            let copy = |pass: &Pass, corners: &Corners, size| context.copy_nv12(pass, &source, corners, size);
            check_copies(&context, source.size, part, (30, 24), check, copy);
        }
    }

    /// Where a clamp could be left out by mistake: only one edge of the part is not one of the
    /// picture.
    #[test]
    fn nv12_nothing_from_beyond_a_single_edge_gets_in() {
        let Some(context) = Context::new() else { return };
        let inside = [120, 100, 150];
        let expected = rgb(inside.map(f64::from), Matrix::Bt709);
        for size in [(8, 6), (9, 7)] {
            let (width, height) = (f64::from(size.0), f64::from(size.1));
            // A pixel of the chroma plane is for two of the picture, so by two and by three.
            for cut in [2.0, 3.0] {
                for part in [
                    Part::new(cut, 0.0, width, height),
                    Part::new(0.0, cut, width, height),
                    Part::new(0.0, 0.0, width - cut, height),
                    Part::new(0.0, 0.0, width, height - cut),
                ] {
                    let is_in =
                        |x: f64, y: f64| (part.left..part.right).contains(&x) && (part.top..part.bottom).contains(&y);
                    let picture = Nv12Picture::new(
                        size,
                        |x, y| if is_in(x.into(), y.into()) { inside[0] } else { 255 },
                        |x, y| {
                            let pixels = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| (2 * x + dx, 2 * y + dy));
                            let belongs = pixels.iter().any(|(x, y)| is_in((*x).into(), (*y).into()));
                            if belongs {
                                [inside[1], inside[2]]
                            } else {
                                [255, 0]
                            }
                        },
                    );
                    let source = context.nv12_source(&picture);
                    let check = |color, _, what: &str| {
                        assert_close(color, expected, NV12_NEIGHBOUR_STEP, &format!("{size:?}, {part:?}, {what}"))
                    };
                    let copy = |pass: &Pass, corners: &Corners, size| context.copy_nv12(pass, &source, corners, size);
                    check_copies(&context, size, part, (30, 24), check, copy);
                }
            }
        }
    }

    /// The program for whole pictures leaves the clamps to the textures. The two programs need not
    /// round alike, and do not on V3D 4.2.
    #[test]
    fn nv12_whole_picture_is_the_same_without_clamps() {
        let Some(context) = Context::new() else { return };
        for (pass, clamping) in context.passes().into_iter().zip(context.passes()) {
            // SAFETY: the context is current.
            unsafe {
                let program = || Nv12Program::new(&context.gl, &[NV12_CROPPED, NV12_FRAGMENT_SHADER]).unwrap();
                assert!(clamping.nv12.set(Ok(Nv12Programs { whole: program(), cropped: program() })).is_ok());
            }
            for size in [(8, 6), (7, 5), (1, 1), (3, 1)] {
                let source = context.nv12_source(&Nv12Picture::pattern(size));
                for (name, turned, orientation) in ORIENTATIONS {
                    let corners = Part::whole(size).corners(orientation, size);
                    for (width, height) in [size, (25, 20), (5, 4)] {
                        let copy = if turned { (height, width) } else { (width, height) };
                        let expected = context.copy_nv12(&clamping, &source, &corners, copy);
                        let got = context.copy_nv12(&pass, &source, &corners, copy);
                        assert_eq!(got.size, expected.size);
                        let pairs = got.pixels.as_flattened().iter().zip(expected.pixels.as_flattened());
                        let off = pairs.map(|(got, expected)| got.abs_diff(*expected)).max().unwrap();
                        assert!(off <= 1, "off by {off}: {name}, {size:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn nv12_clamps_are_left_out_for_whole_pictures_only() {
        for size in [(8, 6), (7, 5), (1920, 1080), (16384, 16384)] {
            let is_whole = |part: Part| {
                let sampling = Sampling::new(size, &part.corners(|u, v| (1.0 - v, u), size), (64, 64)).unwrap();
                let plane = chroma_size(size);
                let plane = [f64::from(plane.0), f64::from(plane.1)];
                let whole = Sampling::bounds(&[[0.0, 0.0], [plane[0], 0.0], [0.0, plane[1]], plane], plane);
                let is_whole = sampling.is_whole(size);
                assert!(!is_whole || sampling.chroma(size).bounds == whole, "the chroma plane would need its clamp");
                is_whole
            };
            let (width, height) = (f64::from(size.0), f64::from(size.1));
            assert!(is_whole(Part::whole(size)));
            // All pixels are in it.
            assert!(is_whole(Part::new(0.25, 0.5, width - 0.75, height - 0.25)));
            assert!(!is_whole(Part::new(1.0, 0.0, width, height)));
            assert!(!is_whole(Part::new(0.0, 1.0, width, height)));
            assert!(!is_whole(Part::new(0.0, 0.0, width - 1.0, height)));
            assert!(!is_whole(Part::new(0.0, 0.0, width, height - 1.0)));
        }
    }

    #[test]
    fn nv12_chroma_goes_by_pixels_of_the_picture() {
        let whole = |size| Sampling::new(size, &Part::whole(size).corners(|u, v| (u, v), size), size).unwrap();
        let even = ChromaSampling { scale: [1.0, 1.0], bounds: [0.125, 0.5 / 3.0, 0.875, 2.5 / 3.0] };
        assert_eq!(whole((8, 6)).chroma((8, 6)), even);
        // The same plane, but the picture ends in the middle of its last pixels.
        let odd = ChromaSampling { scale: [3.5 / 4.0, 2.5 / 3.0], ..even };
        assert_eq!(whole((7, 5)).chroma((7, 5)), odd);
        assert_eq!(chroma_size((7, 5)), (4, 3));
        assert_eq!(chroma_size((8, 6)), (4, 3));
        assert_eq!(chroma_size((u32::MAX, 1)), (1 << 31, 1));
    }

    #[test]
    fn nv12_matrix_for_a_size() {
        for size in [(1279, 576), (720, 576), (720, 480), (1, 1)] {
            assert_eq!(Matrix::for_size(size), Matrix::Bt601, "{size:?}");
        }
        for size in [(1280, 576), (1279, 577), (1280, 1), (1, 577), (1280, 720), (1920, 1080)] {
            assert_eq!(Matrix::for_size(size), Matrix::Bt709, "{size:?}");
        }
    }

    /// Also in turn with RGB, and with new content in the same textures.
    #[test]
    fn nv12_uses_the_same_targets() {
        let Some(context) = Context::new() else { return };
        let gl = &context.gl;
        let size = (4, 4);
        let corners = Part::whole(size).corners(|u, v| (u, v), size);
        let rgb_picture = Picture::new(size, |x, y| [x as u8, y as u8, 9, 9]);
        for pass in context.passes() {
            let rgb_source = context.source(&rgb_picture);
            let source = context.nv12_source(&Nv12Picture::plain([16, 128, 128], Matrix::Bt709));
            let (black, white) = (Picture::new(size, |_, _| [0, 0, 0, 255]), Picture::new(size, |_, _| [255; 4]));
            let mut targets = Targets::default();
            // SAFETY: the context is current, and the sources are textures of this test.
            unsafe {
                let a = pass.draw_nv12(&source, &corners, &mut targets, size).unwrap();
                let b = pass.draw(&rgb_source, &corners, &mut targets, size).unwrap();
                assert_ne!(a, b);
                assert_eq!(context.read(a, size), black);
                assert_eq!(context.read(b, size), rgb_picture);

                gl.BindTexture(gl::TEXTURE_2D, source.luma.get());
                gl.TexSubImage2D(
                    gl::TEXTURE_2D,
                    0,
                    0,
                    0,
                    4,
                    4,
                    gl::RED,
                    gl::UNSIGNED_BYTE,
                    [235_u8; 16].as_ptr().cast(),
                );
                gl.BindTexture(gl::TEXTURE_2D, 0);
                assert_eq!(pass.draw_nv12(&source, &corners, &mut targets, size), Ok(a));
                assert_eq!(context.read(a, size), white);
                assert_eq!(context.read(b, size), rgb_picture);

                // What is shown stays when nothing can be drawn.
                pass.draw_nv12(&source, &corners, &mut targets, (1 << 20, 1)).unwrap_err();
                pass.draw_nv12(&source, &corners, &mut targets, (0, 1)).unwrap_err();
                pass.draw_nv12(&Nv12Source { size: (0, 4), ..source }, &corners, &mut targets, size).unwrap_err();
                assert_eq!(targets.ids(), [a]);
                assert_eq!(context.read(a, size), white);
                targets.delete(&pass);
                assert_eq!(gl.GetError(), gl::NO_ERROR);
            }
        }
    }

    #[test]
    fn nv12_state_is_put_back() {
        let Some(context) = Context::new() else { return };
        let gl = &context.gl;
        // Before the state is made unusual: finding it out draws.
        let tolerance = context.nv12_interpolated();
        let picture = Nv12Picture::pattern((7, 5));
        let part = Part::whole((7, 5));
        let corners = part.corners(|u, v| (1.0 - v, u), (7, 5));
        let versions = if context.es3 { vec![false, true] } else { vec![false] };
        for es3 in versions {
            let source = context.nv12_source(&picture);
            // SAFETY: the context is current, and the source is made of textures of this test.
            unsafe {
                // Different ones, so that they cannot be mixed up.
                for (texture, filter, wrap) in [
                    (source.luma, gl::NEAREST_MIPMAP_LINEAR, gl::REPEAT),
                    (source.chroma, gl::LINEAR_MIPMAP_NEAREST, gl::MIRRORED_REPEAT),
                ] {
                    gl.BindTexture(gl::TEXTURE_2D, texture.get());
                    gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, filter as i32);
                    gl.TexParameteri(gl::TEXTURE_2D, gl::TEXTURE_WRAP_S, wrap as i32);
                }
                make_unusual(&context, es3);
                let before = state(&context);
                let all_parameters =
                    || [source.luma, source.chroma].map(|texture| texture_parameters(&context, texture));
                let parameters = all_parameters();
                assert_ne!(parameters[0], parameters[1]);

                let pass = Pass::with_version(gl.clone(), es3).unwrap();
                pass.prepare_nv12().unwrap();
                assert_eq!(state(&context), before, "compiling the shaders");
                let mut targets = Targets::default();
                let mut copy = source.luma;
                // Two that make a texture and one that does not.
                for _ in 0..3 {
                    copy = pass.draw_nv12(&source, &corners, &mut targets, (5, 7)).unwrap();
                    assert_eq!(state(&context), before, "drawing");
                    assert_eq!(all_parameters(), parameters);
                }

                // Errors: a copy that is too large, and a texture that is not a `GL_TEXTURE_2D`.
                pass.draw_nv12(&source, &corners, &mut targets, (1 << 20, 1)).unwrap_err();
                assert_eq!(state(&context), before, "failing to create a texture");
                let mut cube = 0;
                gl.GenTextures(1, &mut cube);
                gl.BindTexture(gl::TEXTURE_CUBE_MAP, cube);
                gl.BindTexture(gl::TEXTURE_CUBE_MAP, 0);
                let cube = NonZeroU32::new(cube).unwrap();
                for wrong in [Nv12Source { luma: cube, ..source }, Nv12Source { chroma: cube, ..source }] {
                    let error = pass.draw_nv12(&wrong, &corners, &mut targets, (5, 7)).unwrap_err();
                    assert!(error.contains("using the texture"), "{error}");
                    assert_eq!(state(&context), before, "failing to draw");
                    assert_eq!(all_parameters(), parameters);
                }

                // It was drawn in spite of all that. The state has to be usual for reading.
                if es3 {
                    gl.BindBuffer(gl::PIXEL_UNPACK_BUFFER, 0);
                }
                let copy = context.read(copy, (5, 7));
                for (x, y) in (0..7).flat_map(|y| (0..5).map(move |x| (x, y))) {
                    let expected = picture.color(6.5 - f64::from(y), f64::from(x) + 0.5, part);
                    assert_close(copy.at(x, y), expected, tolerance, &format!("pixel {x},{y}"));
                }

                let before = state(&context);
                let programs = pass.nv12_programs(NV12_FRAGMENT_SHADER).unwrap();
                let programs = [programs.whole.program, programs.cropped.program];
                assert_ne!(programs[0], programs[1]);
                targets.delete(&pass);
                drop(pass);
                assert_eq!(state(&context), before, "deleting everything");
                assert_eq!(programs.map(|program| gl.IsProgram(program)), [gl::FALSE; 2]);
            }
        }
    }

    #[test]
    fn nv12_shaders_that_fail_leave_rgb_alone() {
        let Some(context) = Context::new() else { return };
        let picture = Picture::pattern();
        let source = context.source(&picture);
        let nv12_source = context.nv12_source(&Nv12Picture::pattern((8, 6)));
        let corners = Part::whole((8, 6)).corners(|u, v| (u, v), (8, 6));
        for pass in context.passes() {
            let before = state(&context);
            // SAFETY: the context is current, and the source is made of textures of this test.
            unsafe {
                let error = pass.nv12_programs(c"void main() { nonsense }").err().unwrap();
                assert!(error.contains("compile"), "{error}");
                assert_eq!(pass.prepare_nv12(), Err(error.clone()), "it is not tried again");
                let mut targets = Targets::default();
                assert_eq!(pass.draw_nv12(&nv12_source, &corners, &mut targets, (8, 6)), Err(error));
                assert!(targets.ids().is_empty());
            }
            assert_eq!(state(&context), before);
            assert_eq!(context.copy(&pass, &source, &corners, (8, 6)), picture);
        }
        // Only the one for a part of a picture fails.
        for pass in context.passes() {
            let before = state(&context);
            let shader = c"
                #ifdef CROPPED
                nonsense
                #endif
                void main() { gl_FragColor = vec4(1.0); }
            ";
            // SAFETY: the context is current.
            unsafe {
                let error = pass.nv12_programs(shader).err().unwrap();
                assert!(error.contains("compile"), "{error}");
                assert_eq!(pass.prepare_nv12(), Err(error));
            }
            assert_eq!(state(&context), before);
        }
    }

    /// As the standards give them, with four or more digits. What is drawn does not tell small mistakes
    /// from rounding.
    #[test]
    fn nv12_coefficients_are_those_of_the_standards() {
        for (matrix, expected, columns) in [
            (
                Matrix::Bt601,
                [1.402, 0.344_136, 0.714_136, 1.772],
                // In limited range, as the program takes them.
                [[1.164_384; 3], [0.0, -0.391_762, 2.017_232], [1.596_027, -0.812_968, 0.0]],
            ),
            (
                Matrix::Bt709,
                [1.5748, 0.187_324, 0.468_124, 1.8556],
                [[1.164_384; 3], [0.0, -0.213_249, 2.112_402], [1.792_741, -0.532_909, 0.0]],
            ),
        ] {
            let close = |coefficient: f32, expected: f32| {
                assert!((coefficient - expected).abs() < 1e-5, "{matrix:?}: {coefficient} is not {expected}");
            };
            for (coefficient, expected) in matrix.coefficients().into_iter().zip(expected) {
                close(coefficient, expected);
            }
            for (coefficient, expected) in matrix.conversion().into_iter().flatten().zip(columns.into_iter().flatten())
            {
                close(coefficient, expected);
            }
        }
    }

    /// What is drawn here says little about this: how precise each of these is, and whether a sample
    /// that is a little off shows, is up to the GPU.
    #[test]
    fn nv12_asks_for_what_a_gpu_needs() {
        let shader = NV12_FRAGMENT_SHADER.to_str().unwrap();
        // The points have the precision of those for RGB. That of the colours is medium on purpose.
        assert!(FRAGMENT_SHADER.to_str().unwrap().contains("precision highp float;"));
        assert!(shader.contains("#ifdef GL_FRAGMENT_PRECISION_HIGH\n#define POINT highp\n#else\n"));
        for declaration in [
            "varying POINT vec2 point;",
            "varying POINT vec2 chroma_point;",
            "uniform POINT vec4 bounds;",
            "uniform POINT vec4 chroma_bounds;",
        ] {
            assert!(shader.contains(declaration), "{declaration}");
        }

        let Some(context) = Context::new() else { return };
        // SAFETY: the context is current.
        let pass = unsafe { Pass::new(context.gl.clone()) }.unwrap();
        // SAFETY: as above.
        let programs = unsafe { pass.nv12_programs(NV12_FRAGMENT_SHADER) }.unwrap();
        let source = context.nv12_source(&Nv12Picture::pattern((8, 6)));
        let (luma, chroma) = (source.luma, source.chroma);
        for (size, filter) in [((8, 6), gl::NEAREST), ((16, 12), gl::LINEAR)] {
            let sampling = Sampling::new((8, 6), &Part::whole((8, 6)).corners(|u, v| (u, v), (8, 6)), size).unwrap();
            let textures: Vec<_> = Input::Nv12(&source, programs).textures(&sampling).collect();
            assert_eq!(textures, [(0, luma, filter), (1, chroma, gl::LINEAR)]);
        }
    }

    /// What is left attached is not freed when it is deleted.
    #[test]
    fn nothing_stays_attached_to_the_framebuffer() {
        let Some(context) = Context::new() else { return };
        let gl = &context.gl;
        let source = context.nv12_source(&Nv12Picture::pattern((8, 6)));
        let corners = Part::whole((8, 6)).corners(|u, v| (u, v), (8, 6));
        for pass in context.passes() {
            let assert_nothing_attached = |when: &str| {
                let mut kind = 0;
                // SAFETY: the context is current.
                unsafe {
                    gl.BindFramebuffer(gl::FRAMEBUFFER, pass.framebuffer);
                    let (to, name) = (gl::COLOR_ATTACHMENT0, gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE);
                    gl.GetFramebufferAttachmentParameteriv(gl::FRAMEBUFFER, to, name, &mut kind);
                    gl.BindFramebuffer(gl::FRAMEBUFFER, 0);
                }
                assert_eq!(kind as u32, gl::NONE, "{when}");
            };
            let mut targets = Targets::default();
            // SAFETY: the context is current, and the textures are of this test.
            unsafe {
                pass.draw_nv12(&source, &corners, &mut targets, (8, 6)).unwrap();
                assert_nothing_attached("after drawing");
                let mut names = [0; 2];
                gl.GenTextures(2, names.as_mut_ptr());
                gl.BindTexture(gl::TEXTURE_CUBE_MAP, names[0]);
                gl.BindTexture(gl::TEXTURE_CUBE_MAP, 0);
                let [cube, empty] = names.map(|name| NonZeroU32::new(name).unwrap());
                let wrong = Nv12Source { chroma: cube, ..source };
                pass.draw_nv12(&wrong, &corners, &mut targets, (8, 6)).unwrap_err();
                assert_nothing_attached("after a texture that cannot be used");
                gl.BindTexture(gl::TEXTURE_2D, empty.get());
                let programs = pass.nv12_programs(NV12_FRAGMENT_SHADER).unwrap();
                let sampling = Sampling::new((8, 6), &corners, (1, 1)).unwrap();
                let target = Target { id: empty, size: (1, 1) };
                pass.render(Input::Nv12(&source, programs), &sampling, target).unwrap_err();
                assert_nothing_attached("after a target that cannot be drawn into");
                targets.delete(&pass);
            }
        }
    }

    #[test]
    fn errors_from_before_are_not_about_nv12() {
        let Some(context) = Context::new() else { return };
        let source = context.nv12_source(&Nv12Picture::pattern((8, 6)));
        let corners = Part::whole((8, 6)).corners(|u, v| (u, v), (8, 6));
        for pass in context.passes() {
            let mut targets = Targets::default();
            // SAFETY: the context is current, and the source is made of textures of this test. This is no
            // capability.
            unsafe {
                context.gl.Enable(0xffff);
                assert_eq!(pass.prepare_nv12(), Ok(()));
                // The size stays, so that no texture is made, which would forget errors as well.
                for _ in 0..3 {
                    context.gl.Enable(0xffff);
                    assert!(pass.draw_nv12(&source, &corners, &mut targets, (8, 6)).is_ok());
                }
                targets.delete(&pass);
            }
        }
    }

    /// Shaders that are fine to the driver, but do not have what they are told about.
    #[test]
    fn nv12_program_that_cannot_be_prepared_is_freed() {
        let Some(context) = Context::new() else { return };
        let programs = || {
            // SAFETY: the context is current. Names are given out from 1 on.
            (1..200).filter(|name| unsafe { context.gl.IsProgram(*name) } == gl::TRUE).count()
        };
        let neither = c"precision mediump float; uniform float luma; void main() { gl_FragColor = vec4(luma); }";
        // Only the one for a part of a picture, which is made second.
        let cropped = c"
            precision mediump float;
            #ifdef CROPPED
            uniform float luma;
            #else
            const float luma = 1.0;
            #endif
            void main() { gl_FragColor = vec4(luma); }
        ";
        for shader in [neither, cropped] {
            for pass in context.passes() {
                let before = programs();
                // SAFETY: the context is current.
                let error = unsafe { pass.nv12_programs(shader) }.err().unwrap();
                assert!(error.contains("preparing"), "{error}");
                assert_eq!(programs(), before);
            }
        }
    }

    /// The order of the two ends counts, as GLSL does not say what clamping to a range does whose end is
    /// before its start.
    #[test]
    fn bounds_of_nothing_are_one_pixel() {
        for (at, pixel) in [(0.0, 0.5), (4.0, 4.5), (4.25, 4.5), (9.0, 8.5)] {
            let bounds = Sampling::bounds(&[[at, at]; 4], [9.0, 9.0]);
            assert_eq!(bounds, [(pixel / 9.0) as f32; 4], "{at}");
        }
    }

    /// A program that is none stands in for whatever a driver does not like while drawing.
    #[test]
    fn errors_of_drawing_nv12_are_told() {
        let Some(context) = Context::new() else { return };
        let source = context.nv12_source(&Nv12Picture::pattern((8, 6)));
        let corners = Part::whole((8, 6)).corners(|u, v| (u, v), (8, 6));
        let none = || Nv12Program {
            program: 0xffff,
            bounds: -1,
            chroma_bounds: -1,
            chroma_scale: -1,
            conversion: -1,
            offset: -1,
        };
        let none = Nv12Programs { whole: none(), cropped: none() };
        for pass in context.passes() {
            let sampling = Sampling::new((8, 6), &corners, (8, 6)).unwrap();
            // SAFETY: the context is current, and the textures are of this test.
            unsafe {
                let target = pass.create_target((8, 6)).unwrap();
                let error = pass.render(Input::Nv12(&source, &none), &sampling, target).unwrap_err();
                assert!(error.contains("drawing"), "{error}");
            }
        }
    }
}

/// Full range, beside what [`tests`] has for limited range.
#[cfg(test)]
#[path = "nv12_range_tests.rs"]
mod nv12_range_tests;
