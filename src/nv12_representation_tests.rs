//! Pictures in NV12 on the GPU whose client says how they are to be converted (color-representation).
//! The requests are those of a client, the buffers are made up like in `nv12_tests`.

use wayland_protocols::wp::color_representation::v1::client::{
    wp_color_representation_manager_v1::WpColorRepresentationManagerV1,
    wp_color_representation_surface_v1::{Coefficients, Range, WpColorRepresentationSurfaceV1},
};
use wayland_protocols::wp::fifo::v1::client::{wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1};

use super::*;
use crate::state::gpu_part_tests::Part;

delegate_noop!(Picture: ignore WpColorRepresentationManagerV1);
delegate_noop!(Picture: WpColorRepresentationSurfaceV1);
delegate_noop!(Picture: WpFifoManagerV1);
delegate_noop!(Picture: WpFifoV1);

/// Every matrix and range, each other than the one before. The first is not what small pictures have
/// when nothing is said.
const ALL: [Matrix; 4] = [Matrix::Bt709Full, Matrix::Bt601, Matrix::Bt709, Matrix::Bt601Full];

/// Says what the next commit of a surface is to be converted by.
fn say(object: &WpColorRepresentationSurfaceV1, matrix: Matrix) {
    let (coefficients, range) = match matrix {
        Matrix::Bt601 => (Coefficients::Bt601, Range::Limited),
        Matrix::Bt709 => (Coefficients::Bt709, Range::Limited),
        Matrix::Bt601Full => (Coefficients::Bt601, Range::Full),
        Matrix::Bt709Full => (Coefficients::Bt709, Range::Full),
    };
    object.set_coefficients_and_range(coefficients, range);
}

/// A window that shows picture 1, and what its client says about the colors.
struct Video {
    w: Window,
    surface: Part,
    size: (u32, u32),
    number: u8,
    object: WpColorRepresentationSurfaceV1,
}

impl Video {
    fn new(size: (u32, u32)) -> Option<Self> {
        let w = Window::new()?;
        let surface = Part { client: w.main.client.clone(), server: w.main.server.clone() };
        Some(Self::on(w, surface, size))
    }

    /// The same with a synchronized subsurface that shows the picture.
    fn in_subsurface() -> Option<(Self, wl_subsurface::WlSubsurface)> {
        let mut w = Window::new()?;
        let qh = w.queue.handle();
        let compositor: wl_compositor::WlCompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
        let subcompositor: wl_subcompositor::WlSubcompositor = w.globals.bind(&qh, 1..=1, ()).unwrap();
        let client = compositor.create_surface(&qh, ());
        let role = subcompositor.get_subsurface(&client, &w.main.client, &qh, ());
        w.dispatch();
        let owner = w.main.server.client().unwrap();
        let server = owner.object_from_protocol_id(&w.f.display.handle(), client.id().protocol_id()).unwrap();
        Some((Self::on(w, Part { client, server }, SIZE), role))
    }

    fn on(w: Window, surface: Part, size: (u32, u32)) -> Self {
        let qh = w.queue.handle();
        let manager: WpColorRepresentationManagerV1 = w.globals.bind(&qh, 1..=1, ()).unwrap();
        let object = manager.get_surface(&surface.client, &qh, ());
        let mut video = Self { w, surface, size, number: 0, object };
        video.w.f.surface = video.surface.server.clone();
        video.attach(1);
        video.surface.client.commit();
        video.w.main.client.commit();
        assert!(video.asks_for_a_frame());
        video.assert_shows(1, Matrix::for_size(size));
        assert!(!video.asks_for_a_frame());
        video
    }

    /// The next commit has another picture.
    fn attach(&mut self, number: u8) {
        let buffer = self.w.f.nv12_buffer(&picture_of(self.size, number));
        // The fixture destroys a buffer as it is made, which asks for a frame by itself. Without any
        // effect, but destructors run only if there is something to read.
        self.surface.client.damage(0, 0, 0, 0);
        self.w.dispatch();
        self.w.f.state.dead_buffers.clear();
        self.w.f.state.needs_redraw = false;
        with_states(&self.surface.server, |states| {
            states.cached_state.get::<SurfaceAttributes>().pending().buffer =
                Some(BufferAssignment::NewBuffer(buffer.clone()));
        });
        self.number = number;
    }

    /// Whether what the client did asks for a frame, which it then gets.
    fn asks_for_a_frame(&mut self) -> bool {
        self.w.dispatch();
        self.w.f.state.refresh();
        let asks = self.w.f.state.needs_redraw;
        assert!(asks || self.w.f.state.pending_imports.is_empty(), "waits for a frame that nobody asks for");
        self.w.f.frame();
        self.w.f.state.refresh();
        assert!(!self.w.f.state.needs_redraw, "asks for one frame after the other");
        asks
    }

    #[track_caller]
    fn assert_shows(&self, number: u8, matrix: Matrix) {
        self.w.f.assert_shows_all_of(&Nv12Picture { matrix, ..picture_of(self.size, number) });
    }

    /// Nothing has changed: no frame is asked for, and nothing is drawn with the one that comes.
    #[track_caller]
    fn assert_stays(&mut self, number: u8, matrix: Matrix) {
        let copies = self.w.f.copies();
        assert!(!self.asks_for_a_frame());
        assert_eq!(self.w.f.copies(), copies, "drawn for nothing");
        self.assert_shows(number, matrix);
    }
}

#[test]
fn a_new_representation_alone_has_the_picture_drawn_anew() {
    let Some(mut v) = Video::new(SIZE) else { return };
    let mut before = Matrix::Bt601;
    for matrix in ALL {
        say(&v.object, matrix);
        v.assert_stays(1, before);
        v.surface.client.commit();
        assert!(v.asks_for_a_frame(), "{matrix:?}");
        v.assert_shows(1, matrix);
        // Nor when it is said once more.
        for _ in 0..2 {
            v.surface.client.commit();
            v.assert_stays(1, matrix);
            say(&v.object, matrix);
        }
        before = matrix;
    }
    v.object.destroy();
    v.assert_stays(1, before);
    v.surface.client.commit();
    assert!(v.asks_for_a_frame());
    v.assert_shows(1, Matrix::Bt601);
}

/// What the size suggests is the same already.
#[test]
fn saying_what_counts_anyway_asks_for_no_frame() {
    for (size, matrix) in [(SIZE, Matrix::Bt601), ((1280, 2), Matrix::Bt709)] {
        let Some(mut v) = Video::new(size) else { return };
        say(&v.object, matrix);
        v.surface.client.commit();
        v.assert_stays(1, matrix);
    }
}

#[test]
fn what_is_said_counts_for_any_size_and_for_later_pictures() {
    for size in [SIZE, (1280, 2)] {
        let Some(mut v) = Video::new(size) else { return };
        for (number, matrix) in [(2, Matrix::Bt601), (3, Matrix::Bt709), (4, Matrix::Bt601Full)] {
            v.attach(number);
            say(&v.object, matrix);
            v.surface.client.commit();
            assert!(v.asks_for_a_frame());
            v.assert_shows(number, matrix);
        }
        v.attach(2);
        v.surface.client.commit();
        assert!(v.asks_for_a_frame());
        v.assert_shows(2, Matrix::Bt601Full);
    }
}

#[test]
fn a_representation_waits_for_the_parent() {
    let Some((mut v, _role)) = Video::in_subsurface() else { return };
    say(&v.object, Matrix::Bt709Full);
    v.w.main.client.commit();
    v.assert_stays(1, Matrix::Bt601);
    v.surface.client.commit();
    v.assert_stays(1, Matrix::Bt601);
    v.w.main.client.commit();
    assert!(v.asks_for_a_frame());
    v.assert_shows(1, Matrix::Bt709Full);

    v.object.destroy();
    v.w.main.client.commit();
    v.assert_stays(1, Matrix::Bt709Full);
    v.surface.client.commit();
    v.w.main.client.commit();
    assert!(v.asks_for_a_frame());
    v.assert_shows(1, Matrix::Bt601);
}

#[test]
fn a_representation_that_waited_counts_with_set_desync() {
    let Some((mut v, role)) = Video::in_subsurface() else { return };
    say(&v.object, Matrix::Bt709Full);
    v.surface.client.commit();
    // Not committed.
    say(&v.object, Matrix::Bt601Full);
    v.assert_stays(1, Matrix::Bt601);
    role.set_desync();
    assert!(v.asks_for_a_frame());
    v.assert_shows(1, Matrix::Bt709Full);
    v.surface.client.commit();
    assert!(v.asks_for_a_frame());
    v.assert_shows(1, Matrix::Bt601Full);
}

#[test]
fn a_representation_waits_for_a_barrier() {
    let Some(mut v) = Video::new(SIZE) else { return };
    let qh = v.w.queue.handle();
    let manager: WpFifoManagerV1 = v.w.globals.bind(&qh, 1..=1, ()).unwrap();
    let fifo = manager.get_fifo(&v.surface.client, &qh, ());
    say(&v.object, Matrix::Bt709Full);
    fifo.set_barrier();
    v.surface.client.commit();
    say(&v.object, Matrix::Bt601Full);
    fifo.wait_barrier();
    v.surface.client.commit();
    assert!(v.asks_for_a_frame());
    v.assert_shows(1, Matrix::Bt709Full);
    v.w.f.state.send_frames(Occasion::Timer);
    assert!(v.asks_for_a_frame());
    v.assert_shows(1, Matrix::Bt601Full);
}

#[test]
fn a_representation_is_held_back_while_minimized() {
    let Some(mut v) = Video::new(SIZE) else { return };
    let id = v.w.id_of(&v.surface.server);
    v.w.f.state.set_minimized(id, true);
    v.asks_for_a_frame();
    for matrix in [Matrix::Bt709Full, Matrix::Bt601Full] {
        say(&v.object, matrix);
        v.surface.client.commit();
        v.asks_for_a_frame();
    }
    // The first was due, the second comes without another commit.
    v.assert_shows(1, Matrix::Bt709Full);
    assert!(v.w.f.state.toplevels[0].holds_pictures);
    assert!(v.w.f.state.frames_waiting().is_some_and(|due| due <= WHILE_MINIMIZED));
    v.w.f.state.start -= WHILE_MINIMIZED;
    assert!(v.asks_for_a_frame());
    v.assert_shows(1, Matrix::Bt601Full);
    assert!(!v.w.f.state.toplevels[0].holds_pictures);
    v.surface.client.commit();
    v.assert_stays(1, Matrix::Bt601Full);
}
