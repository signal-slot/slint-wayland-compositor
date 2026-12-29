//! What a video player does with buffers in NV12, from its requests to the texture Slint gets. The
//! tests of `nv12_tests` look at one commit or two; these at what comes one after the other while
//! a video starts, plays, is resized and stops.
//!
//! The player is `waylandsink` of GStreamer 1.28.10 (`gstwlwindow.c` in gst-plugins-bad), shown in
//! the window of a program. It has two subsurfaces there: the area, a black pixel as large as the
//! player, and on top of it the video, with a viewport that names all of the picture and the size it is
//! shown in. Its requests come from a client. Only the buffers with the video are made up, as in
//! `nv12_tests`, and attached right before the commit of the client. It asks for no frame callbacks,
//! as nobody answers them here.

use wayland_client::protocol::{wl_region, wl_subsurface::WlSubsurface};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

use super::nv12_tests::{planes, upright};
use super::{Part as Surface, *};
use crate::gpu_pass::tests::{Nv12Picture, Part as Shown};
use crate::gpu_pass::Matrix;

delegate_noop!(Picture: wl_region::WlRegion);
delegate_noop!(Picture: WpViewporter);
delegate_noop!(Picture: WpViewport);
delegate_noop!(Picture: WpSinglePixelBufferManagerV1);

/// How many buffers the hardware decoder of the STM32MP257F-DK uses in turn.
const POOL: usize = 11;

/// The size of most of the videos.
const VIDEO: (u32, u32) = (16, 8);
const VIDEO_PIXELS: usize = 16 * 8;

/// Where the player is in its window.
const PLAYER: (i32, i32) = (10, 20);

/// How large the player is, and where in it the video is shown, as x, y, width and height.
#[derive(Clone, Copy)]
struct Layout {
    player: (i32, i32),
    video: [i32; 4],
}

impl Layout {
    /// The size of the copy of a video: as large as it is shown, or as the picture if that is smaller.
    fn copy_of(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let [_, _, shown_width, shown_height] = self.video;
        (width.min(shown_width as u32), height.min(shown_height as u32))
    }
}

/// The video as wide as the player, with black above and below.
const LAYOUT: Layout = Layout { player: (48, 40), video: [0, 8, 48, 24] };

/// A picture of a video, which tells every place in it and differs from those around it.
fn picture_of(size: (u32, u32), matrix: Matrix, number: usize) -> Nv12Picture {
    let number = number as u32;
    let luma = |x, y| 70 + (((x + size.0 * y) * 37 + number * 17) % 120) as u8;
    let chroma =
        |x, y| [100 + ((x * 23 + y * 31 + number * 11) % 56) as u8, 100 + ((x * 41 + y * 17 + number * 19) % 57) as u8];
    Nv12Picture { matrix, ..Nv12Picture::new(size, luma, chroma) }
}

fn picture(number: usize) -> Nv12Picture {
    picture_of(VIDEO, Matrix::Bt601, number)
}

/// Buffers that are made up are destroyed for the client right away, which the state may only be told
/// with the next dispatch. That has to come before they have textures, or it would free those.
fn forget_made_up(f: &mut Fixture) {
    let client = f.surface.client().unwrap().id();
    // `dispatch_clients()` does nothing without requests, and this says that there are none.
    let _ = f.display.backend().dispatch_single_client(&mut f.state, client);
}

/// The buffers a decoder uses in turn.
struct Pool {
    buffers: Vec<(WlBuffer, [NonZeroU32; 2])>,
}

impl Pool {
    fn new(f: &mut Fixture, size: (u32, u32), count: usize) -> Self {
        let buffers: Vec<_> = (0..count).map(|_| f.nv12_without_textures(size)).collect();
        forget_made_up(f);
        let empty = Nv12Picture::new(size, |_, _| 16, |_, _| [128; 2]);
        let with_textures = |buffer| {
            let textures = f.make_nv12_textures(&buffer, &empty, false);
            (buffer, textures)
        };
        Self { buffers: buffers.into_iter().map(with_textures).collect() }
    }

    /// Writes a picture into the memory of the buffer whose turn it is.
    fn decode(&self, f: &Fixture, number: usize, picture: &Nv12Picture) -> &WlBuffer {
        let (buffer, textures) = &self.buffers[number % self.buffers.len()];
        let sizes_and_formats = [(picture.luma.size, gl::RED), (picture.chroma.size, gl::RG)];
        for ((texture, (size, format)), bytes) in textures.iter().zip(sizes_and_formats).zip(planes(picture, false)) {
            let (width, height, data) = (size.0 as i32, size.1 as i32, bytes.as_ptr().cast());
            // SAFETY: the context is current, and there are as many bytes as the texture has.
            unsafe {
                let gl = &f.context.gl;
                gl.BindTexture(gl::TEXTURE_2D, texture.get());
                gl.TexSubImage2D(gl::TEXTURE_2D, 0, 0, 0, width, height, format, gl::UNSIGNED_BYTE, data);
                gl.BindTexture(gl::TEXTURE_2D, 0);
                assert_eq!(gl.GetError(), gl::NO_ERROR);
            }
        }
        buffer
    }

    /// The player destroys its buffers, whatever the compositor does with them.
    fn destroy(self, f: &mut Fixture) {
        for (buffer, _) in self.buffers {
            f.state.buffer_destroyed(&buffer);
        }
    }
}

/// What is kept for clients.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Kept {
    textures: usize,
    /// The pixels that count for copies, and for buffers.
    counted: (usize, usize),
    shared_memory: usize,
    images: usize,
    gpu_buffers: usize,
    waiting: usize,
    dead_buffers: usize,
    refused: usize,
}

impl Kept {
    fn by(f: &Fixture) -> Self {
        Self {
            textures: f.count_textures(),
            counted: f.importer().counted(),
            shared_memory: f.state.shm_memory.total(),
            images: f.state.images.len(),
            gpu_buffers: f.state.gpu_buffers.len(),
            waiting: f.state.pending_imports.len(),
            dead_buffers: f.state.dead_buffers.len(),
            refused: f.state.refused.len(),
        }
    }
}

/// The surfaces of a player.
struct Surfaces {
    area: Surface,
    area_role: WlSubsurface,
    area_viewport: WpViewport,
    video: Surface,
    video_role: WlSubsurface,
    video_viewport: WpViewport,
}

impl Surfaces {
    fn new(w: &mut Window) -> Self {
        let qh = w.queue.handle();
        // For `damage_buffer`.
        let compositor: wl_compositor::WlCompositor = w.globals.bind(&qh, 4..=4, ()).unwrap();
        let subcompositor: wl_subcompositor::WlSubcompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
        let viewporter: WpViewporter = w.globals.bind(&qh, 1..=1, ()).unwrap();
        let [area, video] = [(); 2].map(|()| compositor.create_surface(&qh, ()));
        let video_role = subcompositor.get_subsurface(&video, &area, &qh, ());
        video_role.set_desync();
        let [area_viewport, video_viewport] = [&area, &video].map(|surface| viewporter.get_viewport(surface, &qh, ()));
        let nowhere = compositor.create_region(&qh, ());
        video.set_input_region(Some(&nowhere));
        area.set_input_region(Some(&nowhere));
        nowhere.destroy();
        let area_role = subcompositor.get_subsurface(&area, &w.main.client, &qh, ());
        area_role.set_desync();
        area_role.set_position(PLAYER.0, PLAYER.1);
        w.main.client.commit();
        w.dispatch();

        let (owner, display) = (w.main.server.client().unwrap(), w.f.display.handle());
        let [area, video] = [area, video].map(|client| {
            let server = owner.object_from_protocol_id(&display, client.id().protocol_id()).unwrap();
            Surface { client, server }
        });
        // The one that the methods of the fixture are about.
        w.f.surface = video.server.clone();
        Self { area, area_role, area_viewport, video, video_role, video_viewport }
    }
}

/// A player in the window of its program, which shows a buffer of its own.
struct Player {
    w: Window,
    s: Surfaces,
    /// Whether the area has its pixel.
    is_mapped: bool,
    /// What the UI was told last.
    views: Vec<(ObjectId, View)>,
}

impl Player {
    /// `None` without OpenGL.
    fn new() -> Option<Self> {
        let mut w = Window::new()?;
        let s = Surfaces::new(&mut w);
        // The program destroys its buffer, which stays while the window shows it. The state may know.
        let buffer = w.f.state.gpu_buffers[&w.main.server.id()].clone();
        if !w.f.state.dead_buffers.contains(&buffer) {
            w.f.state.dead_buffers.push(buffer);
        }
        Some(Self { w, s, is_mapped: false, views: Vec::new() })
    }

    /// The compositor handles the requests, and the UI is told what is new.
    fn dispatch(&mut self) {
        self.w.dispatch();
        assert!(self.w.main.server.is_alive(), "the player was disconnected");
        self.listen();
    }

    fn listen(&mut self) {
        self.w.f.state.refresh();
        for queued in std::mem::take(&mut self.w.f.state.events) {
            if let Event::ToplevelChanged(toplevel) = queued.event {
                assert_eq!(queued.surfaces.len(), toplevel.views.len());
                self.views = queued.surfaces.into_iter().zip(toplevel.views).collect();
            }
        }
    }

    fn frame(&mut self) {
        self.w.f.frame();
        self.listen();
        assert!(self.w.f.state.pending_imports.is_empty(), "something still waits");
    }

    /// Says where a video of this size is to be, for the next commits of the video and the area.
    fn begin_layout(&mut self, layout: Layout, (width, height): (u32, u32)) {
        let [x, y, shown_width, shown_height] = layout.video;
        self.s.video_role.set_sync();
        self.s.video.client.set_buffer_transform(wayland_client::protocol::wl_output::Transform::Normal);
        self.s.video_viewport.set_source(0.0, 0.0, width.into(), height.into());
        self.s.video_viewport.set_destination(shown_width, shown_height);
        self.s.video_role.set_position(x, y);
    }

    fn set_opaque(&mut self) {
        let qh = self.w.queue.handle();
        let compositor: wl_compositor::WlCompositor = self.w.globals.bind(&qh, 4..=4, ()).unwrap();
        for surface in [&self.s.area, &self.s.video] {
            let everything = compositor.create_region(&qh, ());
            everything.add(0, 0, i32::MAX, i32::MAX);
            surface.client.set_opaque_region(Some(&everything));
            everything.destroy();
        }
    }

    /// Everything before has to be dispatched.
    fn commit_video(&mut self, buffer: &WlBuffer) {
        with_states(&self.s.video.server, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            attributes.pending().buffer = Some(BufferAssignment::NewBuffer(buffer.clone()));
        });
        self.s.video.client.damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.s.video.client.commit();
    }

    /// The first picture, or the first of another size.
    fn show_first(&mut self, buffer: &WlBuffer, layout: Layout, size: (u32, u32)) {
        self.begin_layout(layout, size);
        self.set_opaque();
        self.commit_video(buffer);
        if !std::mem::replace(&mut self.is_mapped, true) {
            let qh = self.w.queue.handle();
            let pixels: WpSinglePixelBufferManagerV1 = self.w.globals.bind(&qh, 1..=1, ()).unwrap();
            let black = pixels.create_u32_rgba_buffer(0, 0, 0, u32::MAX, &qh, ());
            self.s.area_viewport.set_destination(layout.player.0, layout.player.1);
            self.s.area.client.attach(Some(&black), 0, 0);
            self.s.area.client.damage_buffer(0, 0, i32::MAX, i32::MAX);
            self.s.area.client.commit();
        }
        self.s.area.client.commit();
        self.s.video_role.set_desync();
        self.dispatch();
    }

    /// Any other picture.
    fn show(&mut self, buffer: &WlBuffer) {
        self.commit_video(buffer);
        self.dispatch();
    }

    /// The program gives the player another size.
    fn resize(&mut self, layout: Layout, size: (u32, u32)) {
        self.s.area_viewport.set_destination(layout.player.0, layout.player.1);
        self.begin_layout(layout, size);
        self.s.video.client.commit();
        self.s.area.client.commit();
        self.s.video_role.set_desync();
        self.dispatch();
    }

    /// Takes the content away, as a player does that is embedded.
    fn clear(&mut self) {
        for surface in [&self.s.video, &self.s.area] {
            surface.client.attach(None, 0, 0);
            surface.client.commit();
        }
        self.is_mapped = false;
        self.dispatch();
    }

    /// Destroys the surfaces, as a player does with a window of its own, and makes new ones.
    fn replace_surfaces(&mut self) {
        self.s.video_viewport.destroy();
        self.s.video_role.destroy();
        self.s.video.client.destroy();
        self.s.area_role.destroy();
        self.s.area_viewport.destroy();
        self.s.area.client.destroy();
        self.dispatch();
        self.is_mapped = false;
        self.s = Surfaces::new(&mut self.w);
    }

    /// The UI has the area and the video on top of the window, where they belong.
    fn assert_places(&self, layout: Layout) {
        let Surfaces { area, video, .. } = &self.s;
        assert_eq!(surfaces(&self.views), [&self.w.main, area, video].map(|surface| surface.server.id()));
        let place = |(_, view): &(ObjectId, View)| [view.x, view.y, view.width, view.height];
        let expected = |[x, y, width, height]: [i32; 4]| [PLAYER.0 + x, PLAYER.1 + y, width, height].map(|n| n as f32);
        assert_eq!(place(&self.views[1]), expected([0, 0, layout.player.0, layout.player.1]));
        assert_eq!(place(&self.views[2]), expected(layout.video));
        let black = self.views[1].1.image.to_rgba8_premultiplied().unwrap();
        assert_eq!(black.as_bytes(), [0, 0, 0, 255]);
    }

    /// The UI has this picture there, all of it.
    fn assert_shows(&self, picture: &Nv12Picture, layout: Layout) {
        self.assert_shows_copy(picture, layout, layout.copy_of(picture.luma.size));
    }

    /// The same with a copy of this size, which may be that of the layout before.
    fn assert_shows_copy(&self, picture: &Nv12Picture, layout: Layout, size: (u32, u32)) {
        self.assert_places(layout);
        self.w.f.assert_shows_nv12(picture, Shown::whole(picture.luma.size), upright(), size);
        // Which is what was read from the texture that was drawn last.
        let texture = self.w.f.copies()[0];
        // SAFETY: nothing draws the image.
        let image =
            unsafe { slint::BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(texture, size.into()) }.build();
        assert!(self.views[2].1.image == image, "the UI has something else");
    }

    fn kept(&self) -> Kept {
        Kept::by(&self.w.f)
    }

    /// What is kept while a video plays: two copies, and the pool, whose buffers have two planes each.
    /// `before` is what there was without it.
    fn assert_kept(&self, before: &Kept, buffers: usize, pixels: usize) {
        let expected = Kept {
            textures: before.textures + 2 + 2 * buffers,
            counted: (before.counted.0 + 2 * pixels, before.counted.1 + buffers * pixels),
            images: before.images + 2,
            gpu_buffers: before.gpu_buffers + 1,
            ..*before
        };
        assert_eq!(self.kept(), expected);
    }
}

#[test]
fn a_video_is_shown_in_the_middle_of_its_player() {
    let Some(mut p) = Player::new() else { return };
    let pool = Pool::new(&mut p.w.f, VIDEO, 1);
    let first = picture(0);
    p.show_first(pool.decode(&p.w.f, 0, &first), LAYOUT, VIDEO);
    // The area is there at once, and the row of the video, which waits for the frame.
    p.assert_places(LAYOUT);
    assert_waits(&p.views[2], &p.s.video.server);
    assert!(p.w.f.state.needs_redraw, "a frame has to come");
    p.frame();
    p.assert_shows(&first, LAYOUT);
}

#[test]
fn every_picture_of_a_pool_is_shown_and_nothing_piles_up() {
    let Some(mut p) = Player::new() else { return };
    let before = p.kept();
    let pool = Pool::new(&mut p.w.f, VIDEO, POOL);
    p.show_first(pool.decode(&p.w.f, 0, &picture(0)), LAYOUT, VIDEO);
    p.frame();
    p.assert_shows(&picture(0), LAYOUT);
    let mut shown = p.views[2].1.image.clone();
    for number in 1..=4 * POOL {
        p.show(pool.decode(&p.w.f, number, &picture(number)));
        // Now and then two come for one frame, and only the second is shown.
        if number % 5 == 3 {
            continue;
        }
        assert!(p.views[2].1.image == shown, "until there is a frame");
        p.frame();
        p.assert_shows(&picture(number), LAYOUT);
        let image = p.views[2].1.image.clone();
        assert!(image != shown, "Slint would not notice");
        shown = image;
        // The second copy is made with the second picture.
        p.assert_kept(&before, POOL, VIDEO_PIXELS);
    }
}

#[test]
fn a_video_follows_the_size_of_its_player() {
    let Some(mut p) = Player::new() else { return };
    let before = p.kept();
    let pool = Pool::new(&mut p.w.f, VIDEO, 3);
    p.show_first(pool.decode(&p.w.f, 0, &picture(0)), LAYOUT, VIDEO);
    p.frame();
    p.show(pool.decode(&p.w.f, 1, &picture(1)));
    p.frame();
    p.assert_shows(&picture(1), LAYOUT);
    let mut size = VIDEO;

    // Larger than the picture and smaller, wider than the video and higher, and as large as it.
    let layouts = [
        Layout { player: (100, 30), video: [20, 0, 60, 30] },
        Layout { player: (8, 10), video: [0, 3, 8, 4] },
        Layout { player: (16, 8), video: [0, 0, 16, 8] },
    ];
    for layout in layouts {
        let copies = p.w.f.copies();
        p.resize(layout, VIDEO);
        // The size does not wait for a frame, and the picture is the one there was.
        p.assert_shows_copy(&picture(1), layout, size);
        p.frame();
        p.assert_shows(&picture(1), layout);
        let before = std::mem::replace(&mut size, layout.copy_of(VIDEO));
        assert_eq!(p.w.f.copies() == copies, size == before, "drawn again for nothing, or not at all");
    }

    // While a picture waits for its frame.
    for (number, layout) in (2..).zip(layouts) {
        p.show(pool.decode(&p.w.f, number, &picture(number)));
        p.resize(layout, VIDEO);
        p.assert_shows_copy(&picture(number - 1), layout, size);
        p.frame();
        p.assert_shows(&picture(number), layout);
        size = layout.copy_of(VIDEO);
    }
    // Which does not change with the size of the copies.
    p.assert_kept(&before, 3, VIDEO_PIXELS);
}

/// A stream can go on in another size, with other buffers. The player destroys the old ones as soon
/// as it has the new ones.
#[test]
fn a_video_that_changes_its_size_changes_its_matrix() {
    let Some(mut p) = Player::new() else { return };
    let before = p.kept();
    let mut last: Option<(Pool, Nv12Picture)> = None;
    let videos = [
        ((1278, 4), Matrix::Bt601),
        ((1280, 4), Matrix::Bt709),
        ((1278, 4), Matrix::Bt601),
        ((8, 578), Matrix::Bt709),
        ((8, 576), Matrix::Bt601),
    ];
    for (index, (size, matrix)) in videos.into_iter().enumerate() {
        let pixels = (size.0 * size.1) as usize;
        // The player does not change, and the video in it does.
        let layout = Layout { video: [index as i32, 2, 40, 30], ..LAYOUT };
        let pool = Pool::new(&mut p.w.f, size, 2);
        let first = picture_of(size, matrix, 0);
        p.show_first(pool.decode(&p.w.f, 0, &first), layout, size);
        if let Some((old_pool, old_picture)) = last {
            old_pool.destroy(&mut p.w.f);
            // In the new place, until there is a frame.
            p.assert_shows(&old_picture, layout);
        }
        p.frame();
        p.assert_shows(&first, layout);
        let second = picture_of(size, matrix, 1);
        p.show(pool.decode(&p.w.f, 1, &second));
        p.frame();
        p.assert_shows(&second, layout);
        p.assert_kept(&before, 2, pixels);
        last = Some((pool, second));
    }
}

#[test]
fn nothing_is_left_of_a_video_that_was_stopped() {
    let Some(mut p) = Player::new() else { return };
    let before = p.kept();
    for round in 0..8 {
        let [replaces_surfaces, destroys_first, waits] = [1, 2, 4].map(|bit| round & bit != 0);
        let pool = Pool::new(&mut p.w.f, VIDEO, 3);
        let first = 10 * round;
        p.show_first(pool.decode(&p.w.f, first, &picture(first)), LAYOUT, VIDEO);
        p.frame();
        p.assert_shows(&picture(first), LAYOUT);
        let mut shown = first + 1;
        p.show(pool.decode(&p.w.f, shown, &picture(shown)));
        p.frame();
        p.assert_kept(&before, 3, VIDEO_PIXELS);
        if waits {
            shown += 1;
            p.show(pool.decode(&p.w.f, shown, &picture(shown)));
        }

        let mut pool = Some(pool);
        if destroys_first {
            pool.take().unwrap().destroy(&mut p.w.f);
            if !waits {
                // The last picture stays, and with it the one buffer it is in.
                p.frame();
                p.assert_shows(&picture(shown), LAYOUT);
                p.assert_kept(&Kept { dead_buffers: before.dead_buffers + 1, ..before }, 1, VIDEO_PIXELS);
            }
        }
        if replaces_surfaces {
            p.replace_surfaces();
            p.listen();
        } else {
            p.clear();
        }
        if let Some(pool) = pool {
            pool.destroy(&mut p.w.f);
        }
        assert_eq!(surfaces(&p.views), [p.w.main.server.id()], "round {round}");
        assert!(p.w.f.state.needs_redraw, "only a frame can free what is left");
        p.frame();
        assert_eq!(p.kept(), before, "round {round}");
    }
}

/// The picture that has not been drawn yet when the client goes.
#[derive(Clone, Copy, Debug)]
enum Waiting {
    /// The first one.
    TheFirst,
    /// One of those after it.
    Another,
    /// One that also waits for the commit of the area, which never comes.
    WithoutTheArea,
}

#[test]
fn nothing_is_left_of_a_player_that_disconnects_before_the_frame() {
    // Two fixtures cannot exist at once, as each has its context.
    let Some(before) = Fixture::new().map(|f| Kept::by(&f)) else { return };
    for when in [Waiting::TheFirst, Waiting::Another, Waiting::WithoutTheArea] {
        // The objects of a client that is gone are destroyed in any order.
        for destroys_first in [true, false] {
            let Some(mut p) = Player::new() else { return };
            let pool = Pool::new(&mut p.w.f, VIDEO, 3);
            p.show_first(pool.decode(&p.w.f, 0, &picture(0)), LAYOUT, VIDEO);
            if !matches!(when, Waiting::TheFirst) {
                p.frame();
                p.assert_shows(&picture(0), LAYOUT);
                let next = pool.decode(&p.w.f, 1, &picture(1));
                if matches!(when, Waiting::WithoutTheArea) {
                    p.begin_layout(LAYOUT, VIDEO);
                    p.dispatch();
                }
                p.show(next);
                p.assert_shows(&picture(0), LAYOUT);
            }
            let is_waiting = p.w.f.state.pending_imports.contains(&p.s.video.server);
            assert_eq!(is_waiting, !matches!(when, Waiting::WithoutTheArea));

            // What the client has goes, and with it the connection.
            let Player { w: Window { mut f, main, globals, queue }, s, .. } = p;
            let (window, video) = (main.server.clone(), s.video.server.clone());
            drop((s, main, globals, queue));
            let mut pool = Some(pool);
            if destroys_first {
                pool.take().unwrap().destroy(&mut f);
            }
            let deadline = Instant::now() + std::time::Duration::from_secs(5);
            while window.is_alive() || video.is_alive() {
                assert!(Instant::now() < deadline, "the client is still there");
                f.display.dispatch_clients(&mut f.state).unwrap();
            }
            if let Some(pool) = pool {
                pool.destroy(&mut f);
            }
            f.state.refresh();
            assert!(f.state.toplevels.is_empty() && f.state.pending_imports.is_empty());
            f.frame();
            assert_eq!(Kept::by(&f), before, "{when:?}, buffers destroyed first: {destroys_first}");
        }
    }
}

/// `nv12_tests` has the switch from frame to frame. Here one is also replaced by the other before it
/// had its frame, and the viewport stays what it is.
#[test]
fn a_video_goes_from_nv12_to_rgb_and_back() {
    let Some(mut p) = Player::new() else { return };
    let size = (WIDTH, HEIGHT);
    let layout = Layout { player: (48, 40), video: [0, 2, 48, 36] };
    let rgb = [(); 2].map(|()| p.w.f.buffer_without_texture());
    forget_made_up(&mut p.w.f);
    for (number, buffer) in (1..).zip(&rgb) {
        p.w.f.make_texture(buffer, number, false);
    }
    let before = p.kept();
    let pool = Pool::new(&mut p.w.f, size, 2);
    let nv12 = |number| picture_of(size, Matrix::Bt601, number);
    p.show_first(pool.decode(&p.w.f, 0, &nv12(0)), layout, size);
    for round in 0..3 {
        p.frame();
        p.assert_shows(&nv12(2 * round), layout);

        // The one in NV12 has no frame.
        p.show(pool.decode(&p.w.f, 2 * round + 1, &nv12(2 * round + 1)));
        for buffer in &rgb {
            p.show(buffer);
            for _ in 0..2 {
                p.assert_places(layout);
                p.w.assert_shows(&p.views[2], &p.s.video.server, buffer);
                p.frame();
            }
            assert!(p.w.f.copies().is_empty());
            let textures = before.textures + 2 * pool.buffers.len();
            assert_eq!((p.kept().textures, p.w.f.importer().counted().0), (textures, 0));
        }

        // Nor has the one in RGB.
        p.show(&rgb[0]);
        p.show(pool.decode(&p.w.f, 2 * round + 2, &nv12(2 * round + 2)));
    }
}
