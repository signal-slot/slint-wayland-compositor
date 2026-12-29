//! Buffers in NV12 that are not shown: because a plane gets no texture, the conversion fails or there
//! is no room, and because the window is minimized. As in `nv12_tests`, whose buffers these are, the
//! windows are those of a client and what they show is made up.

use std::time::Duration;

use super::nv12_tests::upright;
use super::*;
use crate::gpu::DmabufImages;
use crate::gpu_pass::tests::{Nv12Picture, Part as Shown};
use crate::gpu_pass::Matrix;

const SIZE: (u32, u32) = (WIDTH, HEIGHT);

fn picture_of(size: (u32, u32), number: usize) -> Nv12Picture {
    let luma = |x, y| 70 + ((x * 37 + y * 11 + number as u32 * 17) % 120) as u8;
    let chroma = |x, y| [100 + ((x * 23 + number as u32 * 11) % 56) as u8, 100 + (y * 17 % 57) as u8];
    Nv12Picture { matrix: Matrix::Bt601, ..Nv12Picture::new(size, luma, chroma) }
}

/// Why a buffer on the GPU is not shown.
#[derive(Clone, Copy, Debug)]
enum Fault {
    /// EGL has taken the planes, and OpenGL makes no texture of them.
    Planes,
    Conversion,
    /// The same as the first for a buffer that is not in NV12.
    Rgb,
}

const FAULTS: [Fault; 3] = [Fault::Planes, Fault::Conversion, Fault::Rgb];

impl Fixture {
    pub(super) fn nv12(&mut self, size: (u32, u32), number: usize) -> WlBuffer {
        let buffer = self.nv12_without_textures(size);
        self.make_nv12_textures(&buffer, &picture_of(size, number), false);
        buffer
    }

    /// A buffer that is not shown. An image that is none stands in for one OpenGL refuses.
    fn faulty(&mut self, fault: Fault, size: (u32, u32)) -> WlBuffer {
        let none = std::ptr::null();
        let (buffer, images) = match fault {
            Fault::Conversion => {
                self.state.importer.as_mut().unwrap().break_nv12();
                return self.nv12(size, 1);
            }
            Fault::Planes => (self.nv12_without_textures(size), DmabufImages::Nv12 { luma: none, chroma: none }),
            Fault::Rgb => {
                let size = (size.0 as i32, size.1 as i32);
                let mut dmabuf = Dmabuf::builder(size, Fourcc::Argb8888, Modifier::Invalid, DmabufFlags::empty());
                dmabuf.add_plane(File::open("/dev/null").unwrap().into(), 0, 0, size.0 as u32 * 4);
                (self.wl_buffer(dmabuf.build().unwrap()), DmabufImages::Rgb(none))
            }
        };
        let dmabuf = smithay::wayland::dmabuf::get_dmabuf(&buffer).unwrap().clone();
        self.state.importer.as_mut().unwrap().register_dmabuf(buffer.id(), images, &dmabuf);
        buffer
    }
}

impl Window {
    /// Another window of the client, which shows a buffer.
    pub(super) fn another_window(&mut self) -> WlSurface {
        let qh = self.queue.handle();
        let compositor: wl_compositor::WlCompositor = self.globals.bind(&qh, 1..=1, ()).unwrap();
        let shell: xdg_wm_base::XdgWmBase = self.globals.bind(&qh, 1..=1, ()).unwrap();
        let surface = compositor.create_surface(&qh, ());
        shell.get_xdg_surface(&surface, &qh, ()).get_toplevel(&qh, ());
        surface.commit();
        self.dispatch();
        let server = self.f.state.toplevels[1].surface().clone();
        let buffer = self.f.buffer(101, false);
        self.put(&server, &buffer);
        self.f.state.refresh();
        server
    }

    pub(super) fn id_of(&self, surface: &WlSurface) -> u32 {
        self.f.state.toplevels.iter().find(|t| t.surface() == surface).unwrap().id
    }

    pub(super) fn is_active(&self, surface: &WlSurface) -> bool {
        self.f.state.is_active_toplevel(self.id_of(surface))
    }

    pub(super) fn keyboard_focus(&self) -> Option<WlSurface> {
        self.f.state.seat.get_keyboard().unwrap().current_focus()
    }

    pub(super) fn size(&self) -> (i32, i32) {
        let size = self.f.state.toplevels[0].window.geometry().size;
        (size.w, size.h)
    }

    /// The window shows video, and is minimized since. Its next picture is drawn.
    fn minimized_video() -> Option<Self> {
        let mut w = Self::new()?;
        let main = w.main.server.clone();
        w.f.surface = main.clone();
        let buffer = w.f.nv12(SIZE, 0);
        w.put(&main, &buffer);
        w.f.state.refresh();
        w.f.frame();
        w.f.assert_shows_all_of(&picture_of(SIZE, 0));
        let id = w.id_of(&main);
        w.f.state.set_minimized(id, true);
        w.f.state.refresh();
        assert!(w.f.state.toplevels[0].minimized);
        Some(w)
    }

    fn holds_pictures(&self) -> bool {
        self.f.state.toplevels[0].holds_pictures
    }

    /// Lets the time pass after which the next picture of a minimized window is due.
    fn let_time_pass(&mut self) {
        self.f.state.start -= WHILE_MINIMIZED;
    }
}

#[test]
fn a_window_that_cannot_be_shown_hands_on_the_keyboard() {
    for fault in FAULTS {
        let Some(mut w) = Window::new() else { return };
        let (main, other) = (w.main.server.clone(), w.another_window());
        let id = w.id_of(&main);
        w.f.state.activate(id);
        w.f.state.pointer_motion(id, 1.0, 1.0);
        w.f.state.refresh();
        assert!(w.is_active(&main) && !w.is_active(&other));
        assert_eq!(w.keyboard_focus(), Some(main.clone()));

        let faulty = w.f.faulty(fault, SIZE);
        w.put(&main, &faulty);
        w.f.state.refresh();
        assert!(w.is_active(&main), "{fault:?}: shows what it did until there is a frame");
        w.f.state.events.clear();
        w.f.frame();
        assert!(!w.is_active(&main) && w.is_active(&other), "{fault:?}");
        assert_eq!(w.keyboard_focus(), Some(other.clone()), "{fault:?}");
        assert_eq!(w.f.state.seat.get_pointer().unwrap().current_focus(), None, "{fault:?}");
        let events = std::mem::take(&mut w.f.state.events);
        assert!(events.iter().any(|queued| matches!(queued.event, Event::ToplevelRemoved(gone) if gone == id)));
        assert!(!events.iter().any(|queued| matches!(queued.event, Event::BufferRefused(_))), "{fault:?}");

        // It gets the keyboard neither by itself nor when it is asked for, whatever else it commits.
        w.f.state.activate(id);
        w.put(&main, &faulty);
        w.f.state.refresh();
        w.f.state.activate(id);
        w.f.frame();
        let other_id = w.id_of(&other);
        w.f.state.set_minimized(other_id, true);
        w.f.state.refresh();
        assert_eq!(w.keyboard_focus(), None, "{fault:?}");

        // It is a window like any other once it can be shown.
        let good = w.f.buffer(1, false);
        w.put(&main, &good);
        w.f.state.refresh();
        assert!(w.f.state.unshown.is_empty(), "{fault:?}");
        w.f.state.activate(id);
        assert_eq!(w.keyboard_focus(), Some(main.clone()), "{fault:?}");
    }
}

#[test]
fn a_surface_that_goes_is_not_remembered() {
    for is_destroyed in [false, true] {
        let Some(mut f) = Fixture::new() else { return };
        let faulty = f.faulty(Fault::Planes, SIZE);
        f.attach(&faulty);
        f.frame();
        assert!(f.state.unshown.contains(&f.surface.id()));
        if is_destroyed {
            let surface = f.surface.clone();
            CompositorHandler::destroyed(&mut f.state, &surface);
        } else {
            f.commit(|attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
        }
        assert!(f.state.unshown.is_empty());
    }
}

#[test]
fn a_subsurface_that_cannot_be_shown_leaves_the_size_alone() {
    for fault in FAULTS {
        let Some(mut w) = Window::new() else { return };
        let video = w.subsurface(&w.main.client.clone(), 0, 0);
        let faulty = w.f.faulty(fault, (20, 20));
        let mut sizes = Vec::new();
        for _ in 0..3 {
            w.put(&video.server, &faulty);
            w.commit();
            sizes.push(w.size());
            w.f.state.refresh();
            sizes.push(w.size());
            w.f.frame();
            sizes.push(w.size());
        }
        // Only the first may count until it turns out that it cannot be shown.
        let small = (WIDTH as i32, HEIGHT as i32);
        assert_eq!(sizes[2..], [small; 7], "{fault:?}");

        let good = w.f.buffer(1, false);
        w.f.commit_to(&video.server, |attributes, viewport| {
            attributes.buffer = Some(BufferAssignment::NewBuffer(good.clone()));
            viewport.dst = Some((20, 20).into());
        });
        w.commit();
        w.f.state.refresh();
        w.f.frame();
        assert_eq!(w.size(), (20, 20), "{fault:?}");
    }
}

/// The pointer does not vanish with it.
#[test]
fn a_cursor_that_cannot_be_shown_leaves_the_default_one() {
    let Some(mut f) = Fixture::new() else { return };
    f.state.cursor = CursorImageStatus::Surface(f.surface.clone());
    let faulty = f.faulty(Fault::Planes, SIZE);
    f.attach(&faulty);
    f.frame();
    assert!(matches!(f.state.describe_cursor(), Cursor::Named("default")));
}

#[test]
fn video_of_a_minimized_window_is_drawn_once_per_second() {
    let Some(mut w) = Window::minimized_video() else { return };
    let main = w.main.server.clone();
    let buffers = [1, 2].map(|number| w.f.nv12(SIZE, number));
    let begin = w.f.state.start.elapsed();
    let mut drawn = 0;
    for number in 0..50 {
        let before = w.f.copies()[0];
        w.put(&main, &buffers[number % 2]);
        w.f.state.refresh();
        w.f.frame();
        // The two copies are drawn into in turn.
        drawn += u64::from(w.f.copies()[0] != before);
    }
    let seconds = (w.f.state.start.elapsed() - begin).as_secs();
    assert!((1..=seconds + 1).contains(&drawn), "{drawn} copies in {seconds} s");

    // The last picture comes without another commit. The timer knows when.
    let last = w.f.nv12(SIZE, 3);
    w.put(&main, &last);
    w.f.state.refresh();
    assert!(w.holds_pictures());
    let due = w.f.state.frames_waiting().expect("nothing would have the last picture drawn");
    assert!(due > Duration::ZERO && due <= WHILE_MINIMIZED, "{due:?}");
    w.f.frame();
    assert!(w.holds_pictures());
    w.let_time_pass();
    assert_eq!(w.f.state.frames_waiting(), Some(Duration::ZERO));
    w.f.state.refresh();
    assert!(!w.holds_pictures() && w.f.state.needs_redraw);
    w.f.frame();
    w.f.assert_shows_all_of(&picture_of(SIZE, 3));
    assert_eq!(w.f.state.frames_waiting(), None);
}

/// A picture that is held back is not lost when the client destroys its buffer, and that is freed
/// once another takes its place.
#[test]
fn a_picture_that_is_held_back_outlives_its_buffer() {
    let Some(mut w) = Window::minimized_video() else { return };
    let main = w.main.server.clone();
    for number in [1, 2, 3] {
        let buffer = w.f.nv12(SIZE, number);
        w.put(&main, &buffer);
        w.f.state.refresh();
        w.f.state.buffer_destroyed(&buffer);
        w.f.frame();
        assert_eq!(w.holds_pictures(), number > 1);
    }
    assert_eq!(w.f.state.dead_buffers.len(), 2, "the one that was drawn last and the one that waits");
    w.let_time_pass();
    w.f.state.refresh();
    w.f.frame();
    w.f.assert_shows_all_of(&picture_of(SIZE, 3));
    assert_eq!(w.f.state.dead_buffers.len(), 1);
}

/// Every frame looks at the state again, so one that asked for another would have Slint render without
/// a pause until the picture is due.
#[test]
fn a_destroyed_buffer_that_is_held_back_asks_for_no_frames() {
    let Some(mut w) = Window::minimized_video() else { return };
    let main = w.main.server.clone();
    let assert_rests = |w: &mut Window| {
        for _ in 0..3 {
            // As the rendering notifier does it.
            w.f.state.before_rendering();
            w.f.state.needs_redraw = false;
            w.f.state.refresh();
            assert!(!w.f.state.needs_redraw, "before rendering");
            w.f.state.free_dead_buffers();
            w.f.state.refresh();
            assert!(!w.f.state.needs_redraw, "after rendering");
        }
        assert!(w.holds_pictures());
    };
    let [drawn, held, next] = [1, 2, 3].map(|number| w.f.nv12(SIZE, number));
    for buffer in [&drawn, &held] {
        w.put(&main, buffer);
        w.f.state.refresh();
        w.f.state.buffer_destroyed(buffer);
        w.f.frame();
    }
    assert!(w.f.state.dead_buffers.contains(&held.id()));
    assert_rests(&mut w);

    // One that is replaced does need a frame, which frees it.
    w.put(&main, &next);
    w.f.state.refresh();
    assert!(w.f.state.needs_redraw && w.f.importer().knows(&held.id()));
    w.f.frame();
    assert!(!w.f.importer().knows(&held.id()));
    assert_rests(&mut w);
}

#[test]
fn a_picture_that_is_held_back_comes_with_the_window() {
    let Some(mut w) = Window::minimized_video() else { return };
    let main = w.main.server.clone();
    for number in [1, 2] {
        let buffer = w.f.nv12(SIZE, number);
        w.put(&main, &buffer);
        w.f.state.refresh();
        w.f.frame();
    }
    assert!(w.holds_pictures());
    w.f.assert_shows_all_of(&picture_of(SIZE, 1));
    let id = w.id_of(&main);
    w.f.state.set_minimized(id, false);
    w.f.state.refresh();
    w.f.frame();
    w.f.assert_shows_all_of(&picture_of(SIZE, 2));
}

/// A picture is also drawn anew when the same buffer is to be shown in another way.
#[test]
fn a_minimized_picture_that_is_turned_is_held_back() {
    let Some(mut w) = Window::minimized_video() else { return };
    let main = w.main.server.clone();
    let next = w.f.nv12(SIZE, 1);
    w.put(&main, &next);
    w.f.state.refresh();
    w.f.frame();
    let before = w.f.copies()[0];
    // The same buffer, shown in another way.
    w.f.commit_to(&main, |attributes, _| attributes.buffer_transform = WlTransform::_180);
    w.f.state.refresh();
    w.f.frame();
    assert!(w.holds_pictures() && w.f.copies()[0] == before);
    // A commit that takes the content away is not.
    w.f.commit_to(&main, |attributes, _| attributes.buffer = Some(BufferAssignment::Removed));
    w.f.state.refresh();
    assert!(!w.holds_pictures() && w.f.source().is_none());
}

/// Nor is one drawn at once because the scale of the output is another, for which copies of video have
/// another size.
#[test]
fn a_minimized_picture_is_held_back_when_the_scale_changes() {
    let Some(mut w) = Window::minimized_video() else { return };
    let main = w.main.server.clone();
    let next = w.f.nv12(SIZE, 1);
    w.put(&main, &next);
    w.f.state.refresh();
    w.f.frame();
    let before = w.f.copies()[0];
    w.f.state.set_output_scale(0.5);
    w.f.state.refresh();
    w.f.frame();
    assert!(w.holds_pictures() && w.f.copies()[0] == before);
    w.let_time_pass();
    w.f.state.refresh();
    w.f.frame();
    assert!(!w.holds_pictures());
    let (whole, size) = (Shown::whole(SIZE), (WIDTH / 2, HEIGHT / 2));
    w.f.assert_shows_nv12(&picture_of(SIZE, 1), whole, upright(), size);
}

/// The buffer that was held back before it is not needed anymore then.
#[test]
fn shared_memory_after_video_is_held_back_as_well() {
    let Some(mut w) = Window::minimized_video() else { return };
    let main = w.main.server.clone();
    let is_first = |surface: &&WlSurface| **surface != main;
    let first = w.f.state.shm_memory.largest_first().iter().find(is_first).unwrap().clone();
    let shm = with_renderer_surface_state(&first, |state| WlBuffer::clone(state.buffer().unwrap())).unwrap();
    let [drawn, held] = [1, 2].map(|number| w.f.nv12(SIZE, number));
    for buffer in [&drawn, &held, &shm] {
        w.put(&main, buffer);
        w.f.state.refresh();
        w.f.frame();
        assert_eq!(w.holds_pictures(), *buffer != drawn);
        w.f.assert_shows_all_of(&picture_of(SIZE, 1));
    }
    w.f.state.buffer_destroyed(&held);
    w.f.frame();
    assert!(!w.f.importer().knows(&held.id()));
    w.let_time_pass();
    w.f.state.refresh();
    assert!(w.f.source().unwrap().shm.is_some());
}

#[test]
fn refused_video_has_no_row() {
    let Some(mut w) = Window::new() else { return };
    let video = w.subsurface(&w.main.client.clone(), 0, 0);
    let buffer = w.f.nv12(SIZE, 1);
    // For the two buffers, and not for a copy.
    w.f.state.set_gpu_memory_limit(2 * PIXELS * 4);
    w.put(&video.server, &buffer);
    w.commit();
    assert_waits(&w.told()[1], &video.server);
    assert_eq!(surfaces(&w.frame()), [w.main.server.id()]);
    assert!(w.f.state.refused.contains_key(&video.server.id()));
    for _ in 0..2 {
        w.put(&video.server, &buffer);
        w.commit();
        assert_eq!(surfaces(&w.told()), [w.main.server.id()], "with the commit");
        assert_eq!(surfaces(&w.frame()), [w.main.server.id()], "with the frame");
    }

    w.f.state.set_gpu_memory_limit(4 * PIXELS * 4);
    assert_eq!(surfaces(&w.told()), [w.main.server.id()]);
    assert_eq!(surfaces(&w.frame()), [w.main.server.id(), video.server.id()]);
}

/// The program runs itself, as the messages go to its standard error.
#[test]
fn a_buffer_without_a_texture_is_told_once_for_each_kind() {
    const CHILD: &str = "NO_TEXTURE_TEST";
    if std::env::var_os(CHILD).is_none() {
        if Context::new().is_none() {
            return;
        }
        let name = std::thread::current().name().unwrap().to_owned();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        let output = child.args([&name, "--exact", "--nocapture"]).env(CHILD, "1").output().unwrap();
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{text}");
        assert_eq!(text.matches("video in a buffer (NV12) on the GPU is not shown").count(), 1, "{text}");
        assert_eq!(text.matches("compositor: a buffer on the GPU is not shown").count(), 1, "{text}");
        return;
    }
    let mut f = Fixture::new().unwrap();
    for fault in [Fault::Planes, Fault::Rgb, Fault::Planes, Fault::Rgb] {
        let faulty = f.faulty(fault, SIZE);
        f.attach(&faulty);
        f.frame();
    }
}
