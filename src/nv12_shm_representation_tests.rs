//! Pictures in NV12 in shared memory whose client says how they are to be converted
//! (color-representation), from its requests to the pixels.

use wayland_client::protocol::{wl_subcompositor, wl_subsurface};
use wayland_protocols::wp::color_representation::v1::client::{
    wp_color_representation_manager_v1::WpColorRepresentationManagerV1,
    wp_color_representation_surface_v1::{Coefficients, Range, WpColorRepresentationSurfaceV1},
};
use wayland_protocols::wp::fifo::v1::client::{wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use super::*;

delegate_noop!(Told: ignore WpColorRepresentationManagerV1);
delegate_noop!(Told: WpColorRepresentationSurfaceV1);
delegate_noop!(Told: WpFifoManagerV1);
delegate_noop!(Told: WpFifoV1);
delegate_noop!(Told: wl_subcompositor::WlSubcompositor);
delegate_noop!(Told: wl_subsurface::WlSubsurface);
delegate_noop!(Told: ignore xdg_wm_base::XdgWmBase);
delegate_noop!(Told: ignore xdg_toplevel::XdgToplevel);

impl Dispatch<xdg_surface::XdgSurface, ()> for Told {
    fn event(
        _: &mut Self,
        surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
        }
    }
}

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

/// The color of a pixel, from the standards and in floating point.
fn expected(y: u8, cb: u8, cr: u8, matrix: Matrix) -> [f64; 3] {
    let is_high_definition = matches!(matrix, Matrix::Bt709 | Matrix::Bt709Full);
    if matches!(matrix, Matrix::Bt601 | Matrix::Bt709) {
        return reference(y, cb, cr, is_high_definition);
    }
    let (cb, cr) = (f64::from(cb) - 128.0, f64::from(cr) - 128.0);
    rgb_of([f64::from(y) / 255.0, cb / 255.0, cr / 255.0], is_high_definition)
}

impl Client {
    fn bind<I: wayland_client::Proxy + 'static>(&self) -> I
    where
        Told: Dispatch<I, ()>,
    {
        let (globals, _) = registry_queue_init::<Told>(&self.connection).unwrap();
        globals.bind(&self.queue.handle(), 1..=1, ()).unwrap()
    }

    /// What says something about the colors of its surface.
    fn representation(&self) -> WpColorRepresentationSurfaceV1 {
        self.bind::<WpColorRepresentationManagerV1>().get_surface(&self.surface, &self.queue.handle(), ())
    }

    fn roundtrip(&mut self) {
        self.queue.roundtrip(&mut self.told).unwrap();
    }

    /// Commits without anything that is not about the colors.
    fn commit_nothing_else(&mut self) {
        self.surface.commit();
        self.roundtrip();
    }
}

impl Fixture {
    /// A client that shows a picture of this size, which has every byte in no order.
    fn with_picture(width: usize, height: usize) -> (Self, Arc<Picture>, WpColorRepresentationSurfaceV1) {
        let mut f = Self::new();
        let object = f.run(|client| client.representation());
        let picture = f.show(Picture::tight(width, height));
        f.assert_converted(&picture, Matrix::for_size((width as u32, height as u32)));
        (f, picture, object)
    }

    fn show(&mut self, picture: Picture) -> Arc<Picture> {
        let picture = Arc::new(picture);
        let shown = picture.clone();
        self.run(move |client| client.show("nv12-representation-test", &shown));
        picture
    }

    /// The surface shows all of the picture.
    #[track_caller]
    fn assert_converted(&mut self, picture: &Picture, matrix: Matrix) {
        let (size, pixels) = self.image().expect("an image");
        assert_eq!(size, (picture.width as u32, picture.height as u32));
        for (i, pixel) in pixels.iter().enumerate() {
            let (x, y) = (i % picture.width, i / picture.width);
            let pair = (picture.height + y / 2) * picture.stride + x / 2 * 2;
            let [luma, cb, cr] = [y * picture.stride + x, pair, pair + 1].map(|i| picture.bytes[picture.offset + i]);
            let expected = expected(luma, cb, cr, matrix);
            let found = [pixel.r, pixel.g, pixel.b].map(f64::from);
            let is_close = found.iter().zip(expected).all(|(found, expected)| (found - expected).abs() <= TOLERANCE);
            assert!(is_close && pixel.a == 255, "{x},{y}: {found:?} instead of {expected:?} by {matrix:?}");
        }
    }

    /// The image itself, which is another one after each conversion.
    fn shown(&mut self) -> Image {
        self.state.refresh();
        self.state.images.values().next().expect("an image").1.clone()
    }
}

#[test]
fn a_new_representation_alone_has_the_picture_converted_anew() {
    let (mut f, picture, object) = Fixture::with_picture(8, 6);
    let mut before = f.shown();
    for matrix in ALL {
        let said = object.clone();
        f.run(move |client| {
            say(&said, matrix);
            client.roundtrip();
        });
        assert!(f.shown() == before, "{matrix:?} without a commit");
        f.run(|client| client.commit_nothing_else());
        f.assert_converted(&picture, matrix);
        before = f.shown();
        let said = object.clone();
        f.run(move |client| {
            client.commit_nothing_else();
            say(&said, matrix);
            client.commit_nothing_else();
        });
        assert!(f.shown() == before, "{matrix:?} again converts for nothing");
    }
    f.run(move |client| {
        object.destroy();
        client.roundtrip();
    });
    assert!(f.shown() == before, "destroyed without a commit");
    f.run(|client| client.commit_nothing_else());
    f.assert_converted(&picture, Matrix::Bt601);
}

#[test]
fn what_is_said_counts_for_any_size() {
    for (width, height, anyway) in [(8, 6, Matrix::Bt601), (1280, 2, Matrix::Bt709), (2, 578, Matrix::Bt709)] {
        let (mut f, picture, object) = Fixture::with_picture(width, height);
        let before = f.shown();
        let said = object.clone();
        f.run(move |client| {
            say(&said, anyway);
            client.commit_nothing_else();
        });
        assert!(f.shown() == before, "the size suggests the same");
        for matrix in ALL {
            let said = object.clone();
            f.run(move |client| {
                say(&said, matrix);
                client.commit_nothing_else();
            });
            f.assert_converted(&picture, matrix);
        }
    }
}

/// The image from before is by another matrix, so it is no base for the damage.
#[test]
fn a_new_representation_converts_more_than_the_damage() {
    let (mut f, _, object) = Fixture::with_picture(32, 32);
    let mut next = Picture::tight(32, 32);
    next.bytes.reverse();
    let next = Arc::new(next);
    let drawn = next.clone();
    f.run(move |client| {
        let (_, pool) = client.pool("nv12-representation-test", &drawn.bytes);
        let buffer = client.buffer(&pool, &drawn);
        say(&object, Matrix::Bt709Full);
        client.commit_damage(&buffer, &[(0, 0, 2, 2)]);
    });
    f.assert_converted(&next, Matrix::Bt709Full);
}

/// As for a client that is dispatched only after several commits.
#[test]
fn a_representation_that_changes_back_within_a_turn_leaves_the_right_picture() {
    let (mut f, picture, object) = Fixture::with_picture(8, 6);
    f.run(move |client| {
        for matrix in [Matrix::Bt709Full, Matrix::Bt601] {
            say(&object, matrix);
            client.surface.commit();
        }
        client.roundtrip();
    });
    f.assert_converted(&picture, Matrix::Bt601);
}

#[test]
fn a_representation_waits_for_the_parent_or_for_set_desync() {
    let mut f = Fixture::new();
    // A parent without content, so that there is one image.
    let (object, parent, role) = f.run(|client| {
        let qh = client.queue.handle();
        let parent = client.bind::<wl_compositor::WlCompositor>().create_surface(&qh, ());
        let role = client.bind::<wl_subcompositor::WlSubcompositor>().get_subsurface(&client.surface, &parent, &qh, ());
        (client.representation(), parent, role)
    });
    let picture = f.show(Picture::tight(8, 6));
    let commit = |f: &mut Fixture| {
        let parent = parent.clone();
        f.run(move |client| {
            parent.commit();
            client.roundtrip();
        });
    };
    commit(&mut f);
    f.assert_converted(&picture, Matrix::Bt601);
    let before = f.shown();

    let said = object.clone();
    f.run(move |_| say(&said, Matrix::Bt709Full));
    commit(&mut f);
    assert!(f.shown() == before, "the subsurface has not committed");
    f.run(|client| client.commit_nothing_else());
    assert!(f.shown() == before, "the parent has not committed since");
    commit(&mut f);
    f.assert_converted(&picture, Matrix::Bt709Full);

    let before = f.shown();
    f.run(move |client| {
        say(&object, Matrix::Bt601Full);
        client.commit_nothing_else();
        // Not committed.
        say(&object, Matrix::Bt709);
        client.roundtrip();
    });
    assert!(f.shown() == before);
    f.run(move |client| {
        role.set_desync();
        client.roundtrip();
    });
    f.assert_converted(&picture, Matrix::Bt601Full);
    f.run(|client| client.commit_nothing_else());
    f.assert_converted(&picture, Matrix::Bt709);
}

#[test]
fn a_representation_waits_for_a_barrier() {
    let (mut f, picture, object) = Fixture::with_picture(8, 6);
    f.run(move |client| {
        let fifo = client.bind::<WpFifoManagerV1>().get_fifo(&client.surface, &client.queue.handle(), ());
        say(&object, Matrix::Bt709Full);
        fifo.set_barrier();
        client.commit_nothing_else();
        say(&object, Matrix::Bt601Full);
        fifo.wait_barrier();
        client.commit_nothing_else();
    });
    f.assert_converted(&picture, Matrix::Bt709Full);
    f.state.send_frames(Occasion::Timer);
    f.assert_converted(&picture, Matrix::Bt601Full);
}

#[test]
fn a_representation_is_held_back_while_minimized() {
    let mut f = Fixture::new();
    let object = f.run(|client| {
        let qh = client.queue.handle();
        client.bind::<xdg_wm_base::XdgWmBase>().get_xdg_surface(&client.surface, &qh, ()).get_toplevel(&qh, ());
        client.commit_nothing_else();
        client.representation()
    });
    let picture = f.show(Picture::tight(8, 6));
    f.assert_converted(&picture, Matrix::Bt601);
    let id = f.state.toplevels[0].id;
    f.state.set_minimized(id, true);
    f.state.refresh();
    for matrix in [Matrix::Bt709Full, Matrix::Bt601Full] {
        let said = object.clone();
        f.run(move |client| {
            say(&said, matrix);
            client.commit_nothing_else();
        });
        // The first is due.
        f.assert_converted(&picture, Matrix::Bt709Full);
    }
    assert!(f.state.toplevels[0].holds_pictures);
    f.state.start -= WHILE_MINIMIZED;
    f.assert_converted(&picture, Matrix::Bt601Full);
    assert!(!f.state.toplevels[0].holds_pictures);
}
