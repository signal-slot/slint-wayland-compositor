//! Sizes no surface needs, claimed with the window geometry of a popup or with the destination of a
//! viewport. Both are valid, so nobody is disconnected for them: they are cut down.

use std::sync::{Arc, Mutex, OnceLock};

use slint_wayland_compositor::{Cursor, MAX_SIZE};
use wayland_client::protocol::wl_output::Transform;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::QueueHandle;
use wayland_protocols::wp::viewporter::client::wp_viewport::{self, WpViewport};
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use crate::client::{Client, Extra, PointerEvent, State};
use crate::{assert_shows, drag_icon_geometry, drag_with_icon, drawing, Fixture, Toplevel, BLUE, RED};

type Rect = (i32, i32, i32, i32);

const FAR: f32 = MAX_SIZE as f32;
/// The window, and the popup in it, which reaches beyond its right and bottom edge.
const WINDOW: (i32, i32) = (60, 50);
const POPUP: Rect = (30, 20, 50, 40);

fn input_of(toplevel: &Toplevel) -> (f32, f32, f32, f32) {
    (toplevel.input_x, toplevel.input_y, toplevel.input_width, toplevel.input_height)
}

/// Position and size of a view.
fn view(toplevel: &Toplevel, index: usize) -> (f32, f32, f32, f32) {
    let view = &toplevel.views[index];
    (view.x, view.y, view.width, view.height)
}

fn floats((x, y, width, height): Rect) -> (f32, f32, f32, f32) {
    (x as f32, y as f32, width as f32, height as f32)
}

/// A window with a popup whose window geometry can be set.
struct WithPopup {
    fixture: Fixture,
    client: Client,
    popup: Arc<OnceLock<(WlSurface, XdgSurface)>>,
}

impl WithPopup {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", WINDOW.0, WINDOW.1, RED);
        let popup = Arc::new(OnceLock::new());
        let made = popup.clone();
        client.run(move |state, qh| {
            use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
            let positioner = state.positioner(qh);
            positioner.set_size(POPUP.2, POPUP.3);
            positioner.set_anchor_rect(POPUP.0, POPUP.1, 1, 1);
            positioner.set_anchor(Anchor::TopLeft);
            positioner.set_gravity(Gravity::BottomRight);
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            state.make_popup_at(qh, &xdg_surface, None, &positioner);
            surface.commit();
            assert!(made.set((surface, xdg_surface)).is_ok());
        });
        fixture.wait("the place of the popup", || client.log(|log| !log.popup_places.is_empty()));
        let shown = popup.clone();
        client.run(move |state, qh| {
            state.paint_on(qh, &shown.get().unwrap().0, (POPUP.2, POPUP.3), |_, _| BLUE);
        });
        fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
        Self { fixture, client, popup }
    }

    fn set_geometry(&self, (x, y, width, height): Rect) -> Toplevel {
        let popup = self.popup.clone();
        self.client.run(move |_, _| {
            let (surface, xdg_surface) = popup.get().unwrap();
            xdg_surface.set_window_geometry(x, y, width, height);
            surface.commit();
        });
        self.fixture.settle();
        self.fixture.toplevel("one").expect("the window")
    }

    fn enters_at(&self, x: f32, y: f32) -> Option<(f64, f64)> {
        enters_at(&self.fixture, &self.client, x, y)
    }
}

/// Where on a surface of the client the pointer comes in at a position of the window.
fn enters_at(fixture: &Fixture, client: &Client, x: f32, y: f32) -> Option<(f64, f64)> {
    let id = fixture.toplevel("one").expect("the window").id;
    fixture.compositor.pointer_leave();
    fixture.settle();
    let before = client.log(|log| log.pointer.len());
    fixture.compositor.pointer_motion(id, x, y);
    fixture.settle();
    entered_since(client, before).first().copied()
}

/// Where the pointer has come in after so many events.
fn entered_since(client: &Client, before: usize) -> Vec<(f64, f64)> {
    let entered = |event: &PointerEvent| match event {
        PointerEvent::Enter(x, y) => Some((*x, *y)),
        _ => None,
    };
    client.log(|log| log.pointer[before..].iter().filter_map(entered).collect())
}

/// What a popup says is its window counts as far as there is something of the popup.
pub fn popup_geometry_ends_with_its_surfaces() {
    const ALL: Rect = (0, 0, POPUP.2, POPUP.3);
    const HUGE: i32 = i32::MAX;
    let cases: [(Rect, Rect); 7] = [
        ((0, 0, HUGE, HUGE), ALL),
        ((-5, -5, HUGE, HUGE), ALL),
        ((10, 8, HUGE, HUGE), (10, 8, 40, 32)),
        ((10, 8, HUGE, 20), (10, 8, 40, 20)),
        // Nowhere near the popup.
        ((i32::MIN, i32::MIN, HUGE, HUGE), ALL),
        ((HUGE, HUGE, HUGE, HUGE), ALL),
        ((1000, 0, 20, 20), ALL),
    ];
    let scene = WithPopup::new();
    for (geometry, (x, y, width, height)) in cases {
        let toplevel = scene.set_geometry(geometry);
        let input = (0, 0, WINDOW.0.max(POPUP.0 + width), WINDOW.1.max(POPUP.1 + height));
        assert_eq!(input_of(&toplevel), floats(input), "input area with {geometry:?}");
        assert_eq!((toplevel.width, toplevel.height), (WINDOW.0 as f32, WINDOW.1 as f32));
        let place = (POPUP.0 - x, POPUP.1 - y, POPUP.2, POPUP.3);
        assert_eq!(view(&toplevel, 1), floats(place), "popup with {geometry:?}");
        // The pointer finds the popup where it is drawn.
        let at = scene.enters_at(POPUP.0 as f32 + 1.0, POPUP.1 as f32 + 2.0);
        assert_eq!(at, Some((x as f64 + 1.0, y as f64 + 2.0)), "pointer with {geometry:?}");
    }
    assert!(scene.client.connection.protocol_error().is_none());
}

/// Like the menus of GTK, which draw their shadow around it.
pub fn checks_leave_popups_with_shadows_alone() {
    let scene = WithPopup::new();
    let toplevel = scene.set_geometry((10, 8, 35, 25));
    assert_eq!(view(&toplevel, 1), (20.0, 12.0, 50.0, 40.0));
    assert_eq!(input_of(&toplevel), (0.0, 0.0, 65.0, 50.0));
    assert_eq!(scene.enters_at(31.0, 22.0), Some((11.0, 10.0)));
    // The shadow takes the pointer like any part of the surface.
    assert_eq!(scene.enters_at(21.0, 13.0), Some((1.0, 1.0)));
    assert_eq!(scene.enters_at(10.0, 10.0), Some((10.0, 10.0)));
}

/// A window geometry is about the subsurfaces as well.
pub fn checks_leave_popups_with_subsurfaces_alone() {
    let scene = WithPopup::new();
    let popup = scene.popup.clone();
    scene.client.run(move |state, qh| {
        let popup = &popup.get().unwrap().0;
        for position in [(-20, -10), (40, 30)] {
            let (surface, _) = state.subsurface_in(qh, popup, position);
            state.paint_on(qh, &surface, (30, 30), |_, _| RED);
        }
        popup.commit();
    });
    scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 4);
    let toplevel = scene.set_geometry((-20, -10, 90, 70));
    assert_eq!(view(&toplevel, 1), (50.0, 30.0, 50.0, 40.0));
    assert_eq!(input_of(&toplevel), (0.0, 0.0, 120.0, 90.0));
    assert_eq!(scene.enters_at(31.0, 21.0), Some((1.0, 1.0)));
}

/// What has a viewport with a destination.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Window,
    Subsurface,
    Popup,
    Cursor,
    DragIcon,
}

type Viewport = Arc<OnceLock<(WlSurface, WpViewport)>>;

/// A client with a surface of one kind, and the size the UI is told of it.
struct Scaled {
    fixture: Fixture,
    client: Client,
    kind: Kind,
    viewport: Viewport,
}

impl Scaled {
    fn new(kind: Kind) -> Self {
        let fixture = Fixture::new();
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        match kind {
            Kind::Window => {}
            Kind::Subsurface => client.run(|state, qh| state.add_subsurface(qh, 10, 20, 50, 40, BLUE)),
            Kind::Popup => client.run(|state, qh| state.open_popup(qh, 10, 20, 50, 40, BLUE)),
            Kind::Cursor => {
                fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
                fixture.wait("the pointer to enter", || client.log(|log| !log.pointer.is_empty()));
                client.run(|state, qh| state.set_cursor(qh, Some((16, BLUE, 0))));
            }
            Kind::DragIcon => drag_with_icon(&fixture, &client, &toplevel),
        }
        let viewport = Viewport::default();
        let scaled = Self { fixture, client, kind, viewport };
        scaled.fixture.wait("the surface", || scaled.size().is_some());
        let made = scaled.viewport.clone();
        scaled.client.run(move |state, qh| {
            let surface = match kind {
                Kind::Window => state.surface(),
                Kind::Subsurface => state.subsurface(),
                Kind::Popup => state.popup_surface(),
                Kind::Cursor => state.cursor_surface(),
                Kind::DragIcon => state.drag_icon_surface(),
            };
            assert!(made.set((surface.clone(), state.new_viewport(qh, surface))).is_ok());
        });
        scaled
    }

    fn size(&self) -> Option<(f32, f32)> {
        match self.kind {
            Kind::Cursor => match &*self.fixture.cursor.borrow() {
                Some(Cursor::Image { width, height, .. }) => Some((*width, *height)),
                _ => None,
            },
            Kind::DragIcon => drag_icon_geometry(&self.fixture).map(|(_, _, width, height)| (width, height)),
            Kind::Window => self.fixture.toplevel("one").map(|t| (t.views[0].width, t.views[0].height)),
            Kind::Subsurface | Kind::Popup => {
                self.fixture.toplevel("one")?.views.get(1).map(|view| (view.width, view.height))
            }
        }
    }

    /// Has the client do something with the surface and its viewport, and commits that.
    fn change(&self, change: impl FnOnce(&State, &QueueHandle<State>, &WlSurface, &WpViewport) + Send + 'static) {
        let viewport = self.viewport.clone();
        self.client.run(move |state, qh| {
            let (surface, viewport) = viewport.get().expect("made before");
            change(state, qh, surface, viewport);
            surface.commit();
            state.commit();
        });
    }

    fn set_destination(&self, width: i32, height: i32) {
        self.change(move |_, _, _, viewport| viewport.set_destination(width, height));
        self.fixture.settle();
    }

    fn expect_no_error(&self) {
        assert_eq!(self.client.connection.protocol_error().map(|error| error.message), None);
    }

    fn expect_bad_value(&self) {
        self.fixture.wait("the error", || self.client.connection.protocol_error().is_some());
        let error = self.client.connection.protocol_error().unwrap();
        let expected = ("wp_viewport", wp_viewport::Error::BadValue as u32);
        assert_eq!((error.object_interface.as_str(), error.code), expected, "{error:?}");
    }
}

pub fn destination_of_a_window_is_cut_down() {
    let window = Scaled::new(Kind::Window);
    for (asked, kept) in [
        ((i32::MAX, i32::MAX), (FAR, FAR)),
        ((i32::MAX, 30), (FAR, 30.0)),
        ((30, i32::MAX), (30.0, FAR)),
        ((MAX_SIZE + 1, MAX_SIZE), (FAR, FAR)),
        // Neither of these is cut.
        ((MAX_SIZE, 1), (FAR, 1.0)),
        ((300, 150), (300.0, 150.0)),
    ] {
        window.set_destination(asked.0, asked.1);
        let toplevel = window.fixture.toplevel("one").expect("the window");
        assert_eq!((toplevel.width, toplevel.height), kept, "window of {asked:?}");
        assert_eq!(view(&toplevel, 0), (0.0, 0.0, kept.0, kept.1), "view of {asked:?}");
        assert_eq!(input_of(&toplevel), (0.0, 0.0, kept.0, kept.1), "input area of {asked:?}");
    }
    window.expect_no_error();
}

pub fn destination_of_other_surfaces_is_cut_down() {
    for kind in [Kind::Subsurface, Kind::Popup, Kind::Cursor, Kind::DragIcon] {
        let scaled = Scaled::new(kind);
        scaled.set_destination(i32::MAX, i32::MAX);
        assert_eq!(scaled.size(), Some((FAR, FAR)), "size of {kind:?}");
        let toplevel = scaled.fixture.toplevel("one").expect("the window");
        let around = (FAR + 10.0, FAR + 20.0);
        let (window, input) = match kind {
            // Without a window geometry, the window is all that its surfaces cover.
            Kind::Subsurface => (around, around),
            // What a popup adds ends at the limit, wherever it is.
            Kind::Popup => ((200.0, 100.0), (FAR, FAR)),
            _ => ((200.0, 100.0), (200.0, 100.0)),
        };
        assert_eq!((toplevel.width, toplevel.height), window, "window with {kind:?}");
        assert_eq!(input_of(&toplevel), (0.0, 0.0, input.0, input.1), "input area with {kind:?}");

        scaled.set_destination(70, 30);
        assert_eq!(scaled.size(), Some((70.0, 30.0)), "ordinary size of {kind:?}");
        scaled.expect_no_error();
    }
}

/// The two together: the surface is as large as the limit, and neither the geometry nor where it
/// is can add to it.
pub fn destination_and_geometry_of_a_popup() {
    let scene = WithPopup::new();
    let popup = scene.popup.clone();
    scene.client.run(move |state, qh| {
        let (surface, _) = popup.get().unwrap();
        state.new_viewport(qh, surface).set_destination(i32::MAX, i32::MAX);
    });
    let toplevel = scene.set_geometry((0, 0, i32::MAX, i32::MAX));
    assert_eq!(input_of(&toplevel), (0.0, 0.0, FAR, FAR));
}

/// Which part of the buffer is shown, and which way up, has nothing to do with the limit.
pub fn destination_with_a_source_and_a_transform() {
    let window = Scaled::new(Kind::Window);
    window.change(|state, qh, surface, viewport| {
        state.attach_pixels(qh, surface, (40, 30), drawing(1), (0, 0));
        viewport.set_source(5.0, 6.0, 20.0, 10.0);
        viewport.set_destination(i32::MAX, i32::MAX);
    });
    window.fixture.settle();
    let toplevel = window.fixture.toplevel("one").expect("the window");
    assert_eq!((toplevel.width, toplevel.height), (FAR, FAR));
    assert_shows(&toplevel, (20, 10), |x, y| drawing(1)(x + 5, y + 6));

    window.change(|state, qh, surface, viewport| {
        state.attach_pixels(qh, surface, (40, 30), drawing(2), (0, 0));
        surface.set_buffer_transform(Transform::_180);
        viewport.set_destination(i32::MAX, 50);
    });
    window.fixture.settle();
    let toplevel = window.fixture.toplevel("one").expect("the window");
    assert_eq!((toplevel.width, toplevel.height), (FAR, 50.0));
    assert_shows(&toplevel, (20, 10), |x, y| drawing(2)(39 - (x + 5), 29 - (y + 6)));

    // 30 wide and 40 high now, of which the source is the same rectangle.
    window.change(|state, qh, surface, viewport| {
        state.attach_pixels(qh, surface, (40, 30), drawing(3), (0, 0));
        surface.set_buffer_transform(Transform::_90);
        viewport.set_destination(50, i32::MAX);
    });
    window.fixture.settle();
    let toplevel = window.fixture.toplevel("one").expect("the window");
    assert_eq!((toplevel.width, toplevel.height), (50.0, FAR));
    let size = toplevel.views[0].image.size();
    assert_eq!((size.width, size.height), (20, 10));
    window.expect_no_error();
}

pub fn destination_of_a_part_of_a_subsurface() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| {
        state.add_subsurface(qh, 10, 20, 50, 40, BLUE);
        let source = (2.0, 3.0, 8.0, 6.0);
        state.paint_part(qh, Extra::Subsurface, (30, 20), drawing(1), source, (i32::MAX, i32::MAX));
        state.commit();
    });
    let mut toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == 2 && t.views[1].width != 50.0);
    assert_eq!(view(&toplevel, 1), (10.0, 20.0, FAR, FAR));
    toplevel.views.remove(0);
    assert_shows(&toplevel, (8, 6), |x, y| drawing(1)(x + 2, y + 3));
}

pub fn destination_of_a_single_pixel_buffer() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| state.add_single_pixel_subsurface(qh, 10, 20, i32::MAX, i32::MAX, BLUE));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    assert_eq!(view(&toplevel, 1), (10.0, 20.0, FAR, FAR));
    let size = toplevel.views[1].image.size();
    assert_eq!((size.width, size.height), (1, 1));

    client.run(|state, qh| state.add_single_pixel_subsurface(qh, 10, 20, 70, 30, BLUE));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    assert_eq!(view(&toplevel, 2), (10.0, 20.0, 70.0, 30.0));
}

pub fn destination_without_a_size_is_still_an_error() {
    let forbidden = [
        (0, 0),
        (0, 10),
        (10, 0),
        (-1, 10),
        (10, -1),
        (-1, i32::MAX),
        (i32::MAX, 0),
        (-2, -2),
        (i32::MIN, i32::MIN),
        (i32::MIN, i32::MAX),
    ];
    for (width, height) in forbidden {
        let window = Scaled::new(Kind::Window);
        window.set_destination(width, height);
        window.expect_bad_value();
    }
}

/// The other request of the interface is smithay's alone.
pub fn source_without_a_size_is_still_an_error() {
    let window = Scaled::new(Kind::Window);
    window.change(|_, _, _, viewport| viewport.set_source(0.0, 0.0, 0.0, 10.0));
    window.expect_bad_value();
}

pub fn destination_can_be_unset() {
    let window = Scaled::new(Kind::Window);
    for (width, height) in [(i32::MAX, i32::MAX), (300, 150)] {
        window.set_destination(width, height);
        assert_ne!(window.size(), Some((200.0, 100.0)));
        window.set_destination(-1, -1);
        assert_eq!(window.size(), Some((200.0, 100.0)));
    }

    // Without its viewport the surface has the size of its buffer as well, and can get another.
    window.set_destination(i32::MAX, i32::MAX);
    window.change(|_, _, _, viewport| viewport.destroy());
    window.fixture.settle();
    assert_eq!(window.size(), Some((200.0, 100.0)));
    window.client.run(|state, qh| {
        state.new_viewport(qh, state.surface()).set_destination(80, i32::MAX);
        state.commit();
    });
    window.fixture.settle();
    assert_eq!(window.size(), Some((80.0, FAR)));
    window.expect_no_error();
}

/// The input area of the window alone, and with the popup.
const ALONE: (f32, f32, f32, f32) = (0.0, 0.0, 60.0, 50.0);
const WITH_POPUP: (f32, f32, f32, f32) = (0.0, 0.0, 80.0, 60.0);
/// Wider and higher than anything that is shown, in 80000 bytes.
const TOO_WIDE: (i32, i32) = (20000, 1);
const TOO_HIGH: (i32, i32) = (1, 20000);

impl WithPopup {
    /// Draws in the popup, and waits until the UI is told of so many views.
    fn draw_popup(&self, size: (i32, i32), views: usize) -> Toplevel {
        let popup = self.popup.clone();
        self.client.run(move |state, qh| state.paint_on(qh, &popup.get().unwrap().0, size, |_, _| BLUE));
        self.fixture.wait_for_toplevel("one", |t| t.views.len() == views)
    }
}

/// The client is told nothing that makes it take such a popup away, so it keeps it. What is not
/// shown takes no pointer from what is behind the window.
fn popup_that_is_too_large(size: (i32, i32)) {
    let scene = WithPopup::new();
    assert_eq!(input_of(&scene.fixture.toplevel("one").unwrap()), WITH_POPUP);
    let toplevel = scene.draw_popup(size, 1);
    assert_eq!(input_of(&toplevel), ALONE, "input area with {size:?}");
    // The window gets what the popup would have had.
    assert_eq!(scene.enters_at(31.0, 21.0), Some((31.0, 21.0)));

    let toplevel = scene.draw_popup((POPUP.2, POPUP.3), 2);
    assert_eq!(input_of(&toplevel), WITH_POPUP);
    assert_eq!(scene.enters_at(31.0, 21.0), Some((1.0, 1.0)));
    assert!(scene.client.connection.protocol_error().is_none());
}

pub fn popup_that_is_too_wide_takes_no_input() {
    popup_that_is_too_large(TOO_WIDE);
}

pub fn popup_that_is_too_high_takes_no_input() {
    popup_that_is_too_large(TOO_HIGH);
}

pub fn popup_counts_again_when_there_is_room_for_it() {
    let scene = WithPopup::new();
    // A popup of 25600 bytes next to the window of 12000, and room for the window only.
    scene.draw_popup((80, 80), 2);
    scene.fixture.compositor.set_shm_memory_limit(30_000);
    let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    assert_eq!(input_of(&toplevel), ALONE);
    assert_eq!(scene.enters_at(31.0, 21.0), Some((31.0, 21.0)));

    scene.fixture.compositor.set_shm_memory_limit(1 << 20);
    let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    assert_eq!(input_of(&toplevel), (0.0, 0.0, 110.0, 100.0));
    assert_eq!(scene.enters_at(31.0, 21.0), Some((1.0, 1.0)));
}

/// Without a word from the UI about the pointer, or from the client.
pub fn resting_pointer_follows_what_is_shown_of_a_popup() {
    let scene = WithPopup::new();
    scene.draw_popup((80, 80), 2);
    assert_eq!(scene.enters_at(31.0, 21.0), Some((1.0, 1.0)));
    let enters_after = |bytes: usize, views: usize| {
        let before = scene.client.log(|log| log.pointer.len());
        scene.fixture.compositor.set_shm_memory_limit(bytes);
        scene.fixture.wait_for_toplevel("one", |t| t.views.len() == views);
        scene.fixture.settle();
        entered_since(&scene.client, before)
    };
    assert_eq!(enters_after(30_000, 1), [(31.0, 21.0)], "onto the window");
    assert_eq!(enters_after(1 << 20, 2), [(1.0, 1.0)], "back onto the popup");
}

/// Gives the popup a subsurface that shows a buffer of this size.
fn add_to_popup(scene: &WithPopup, position: (i32, i32), size: (i32, i32)) {
    let popup = scene.popup.clone();
    scene.client.run(move |state, qh| {
        let popup = &popup.get().unwrap().0;
        let (surface, _) = state.subsurface_in(qh, popup, position);
        state.paint_on(qh, &surface, size, |_, _| RED);
        popup.commit();
    });
    scene.fixture.settle();
}

/// The subsurface is drawn all the same, so it takes the pointer.
pub fn popup_that_is_not_shown_counts_for_its_subsurfaces() {
    let scene = WithPopup::new();
    scene.draw_popup(TOO_WIDE, 1);
    add_to_popup(&scene, (10, 15), (30, 30));
    let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    assert_eq!(view(&toplevel, 1), (40.0, 35.0, 30.0, 30.0));
    assert_eq!(input_of(&toplevel), (0.0, 0.0, 70.0, 65.0));
    assert_eq!(scene.enters_at(41.0, 37.0), Some((1.0, 2.0)));
    // Beside it, where the popup itself would be.
    assert_eq!(scene.enters_at(35.0, 22.0), Some((35.0, 22.0)));
}

pub fn subsurface_of_a_popup_that_is_not_shown_takes_no_input() {
    let scene = WithPopup::new();
    add_to_popup(&scene, (10, 15), TOO_WIDE);
    let toplevel = scene.fixture.toplevel("one").expect("the window");
    assert_eq!(toplevel.views.len(), 2);
    assert_eq!(input_of(&toplevel), WITH_POPUP);
    // Where the subsurface would be above the popup, and beyond it.
    assert_eq!(scene.enters_at(41.0, 35.0), Some((11.0, 15.0)));
    assert_eq!(scene.enters_at(85.0, 35.0), None);
}

/// Opens popups, each in the one before and the first in the popup of the scene, at a position
/// relative to their parent, and draws in them.
fn add_submenus(scene: &WithPopup, count: usize, (x, y): (i32, i32)) {
    let popup = scene.popup.clone();
    let made = Arc::new(Mutex::new(Vec::new()));
    let surfaces = made.clone();
    scene.client.run(move |state, qh| {
        use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
        let mut parent = popup.get().unwrap().1.clone();
        for _ in 0..count {
            let positioner = state.positioner(qh);
            positioner.set_size(20, 20);
            positioner.set_anchor_rect(x, y, 1, 1);
            positioner.set_anchor(Anchor::TopLeft);
            positioner.set_gravity(Gravity::BottomRight);
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            state.make_popup_at(qh, &xdg_surface, Some(&parent), &positioner);
            surface.commit();
            surfaces.lock().unwrap().push(surface);
            parent = xdg_surface;
        }
    });
    // Where a popup is counts from its first commit after it was told. The one of the scene is
    // among them.
    scene.fixture.wait("their places", || scene.client.log(|log| log.popup_places.len() == count + 1));
    scene.client.run(move |state, qh| {
        for surface in made.lock().unwrap().iter() {
            state.paint_on(qh, surface, (20, 20), |_, _| RED);
        }
    });
    scene.fixture.settle();
}

pub fn submenu_of_a_menu_that_is_not_shown_counts() {
    let scene = WithPopup::new();
    scene.draw_popup(TOO_HIGH, 1);
    add_submenus(&scene, 1, (40, 30));
    let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    assert_eq!(view(&toplevel, 1), (70.0, 50.0, 20.0, 20.0));
    assert_eq!(input_of(&toplevel), (0.0, 0.0, 90.0, 70.0));
    assert_eq!(scene.enters_at(71.0, 52.0), Some((1.0, 2.0)));
}

/// Each of them is small and no further from its parent than a positioner can say, and together
/// they get further than any surface is wide.
pub fn popups_in_popups_end_at_the_limit() {
    const STEP: i32 = 21830;
    let scene = WithPopup::new();
    add_submenus(&scene, 4, (STEP, STEP));
    let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 6);
    // They are drawn where they are.
    assert_eq!(view(&toplevel, 5).0, (POPUP.0 + 4 * STEP) as f32);
    // The third submenu reaches across the limit, and the fourth is beyond it.
    assert_eq!(input_of(&toplevel), (0.0, 0.0, FAR, (POPUP.1 + 3 * STEP + 20) as f32));
}

/// A popup without a window geometry begins where its surfaces do, those that are not shown left out.
pub fn popup_is_not_moved_by_a_subsurface_that_is_not_shown() {
    let scene = WithPopup::new();
    add_to_popup(&scene, (-20, -10), TOO_WIDE);
    let toplevel = scene.fixture.toplevel("one").expect("the window");
    assert_eq!(view(&toplevel, 1), floats(POPUP));
    assert_eq!(input_of(&toplevel), WITH_POPUP);
    assert_eq!(scene.enters_at(31.0, 21.0), Some((1.0, 1.0)));

    // One that is shown does move it.
    add_to_popup(&scene, (-20, -10), (30, 30));
    let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    assert_eq!(view(&toplevel, 1), (50.0, 30.0, 50.0, 40.0));
    assert_eq!(scene.enters_at(65.0, 35.0), Some((15.0, 5.0)));
}

/// A window with a subsurface.
struct WithSubsurface {
    fixture: Fixture,
    client: Client,
    subsurface: Arc<OnceLock<WlSurface>>,
}

impl WithSubsurface {
    /// The window says that it is its main surface if it `has_geometry`.
    fn new(position: (i32, i32), size: (i32, i32), has_geometry: bool) -> Self {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", WINDOW.0, WINDOW.1, RED);
        let subsurface = Arc::new(OnceLock::new());
        let made = subsurface.clone();
        client.run(move |state, qh| {
            if has_geometry {
                state.set_window_geometry(0, 0, WINDOW.0, WINDOW.1);
            }
            let (surface, _) = state.subsurface_in(qh, state.surface(), position);
            made.set(surface).unwrap();
        });
        let scene = Self { fixture, client, subsurface };
        scene.draw(size);
        scene
    }

    /// Draws in the subsurface and commits the window, and returns what the UI is told.
    fn draw(&self, size: (i32, i32)) -> Toplevel {
        let subsurface = self.subsurface.clone();
        self.client.run(move |state, qh| {
            state.paint_on(qh, subsurface.get().unwrap(), size, |_, _| BLUE);
            state.commit();
        });
        self.fixture.settle();
        self.toplevel()
    }

    fn toplevel(&self) -> Toplevel {
        self.fixture.toplevel("one").expect("the window")
    }

    fn enters_at(&self, x: f32, y: f32) -> Option<(f64, f64)> {
        enters_at(&self.fixture, &self.client, x, y)
    }
}

fn size_of(toplevel: &Toplevel) -> (f32, f32) {
    (toplevel.width, toplevel.height)
}

pub fn subsurface_that_is_not_shown_takes_no_input() {
    for size in [TOO_WIDE, TOO_HIGH] {
        // Like a border around the window, and with its first row or column within it.
        let scene = WithSubsurface::new((10, 15), size, true);
        let toplevel = scene.toplevel();
        assert_eq!((toplevel.views.len(), size_of(&toplevel)), (1, (60.0, 50.0)));
        assert_eq!(input_of(&toplevel), ALONE, "input area with {size:?}");
        assert_eq!(scene.enters_at(10.5, 15.5), Some((10.5, 15.5)), "pointer with {size:?}");

        let toplevel = scene.draw((70, 20));
        assert_eq!((toplevel.views.len(), size_of(&toplevel)), (2, (60.0, 50.0)));
        assert_eq!(input_of(&toplevel), (0.0, 0.0, 80.0, 50.0));
        assert_eq!(scene.enters_at(10.5, 15.5), Some((0.5, 0.5)));
        assert!(scene.client.connection.protocol_error().is_none());
    }
}

/// Without a window geometry, a window is as large as its surfaces.
pub fn subsurface_that_is_not_shown_makes_no_window_larger() {
    for size in [TOO_WIDE, TOO_HIGH] {
        let scene = WithSubsurface::new((-20, -10), size, false);
        let toplevel = scene.toplevel();
        assert_eq!(size_of(&toplevel), (60.0, 50.0), "size with {size:?}");
        assert_eq!(view(&toplevel, 0), (0.0, 0.0, 60.0, 50.0));
        assert_eq!(input_of(&toplevel), ALONE);
        assert_eq!(scene.enters_at(5.0, 6.0), Some((5.0, 6.0)));

        let toplevel = scene.draw((30, 30));
        assert_eq!(size_of(&toplevel), (80.0, 60.0));
        assert_eq!(view(&toplevel, 0), (20.0, 10.0, 60.0, 50.0));
        assert_eq!(input_of(&toplevel), (0.0, 0.0, 80.0, 60.0));
    }
}

/// Neither does it with a window geometry that has room for it.
pub fn window_geometry_ends_with_what_is_shown() {
    let scene = WithSubsurface::new((0, 40), TOO_WIDE, true);
    scene.client.run(|state, _| state.set_window_geometry(0, 0, i32::MAX, i32::MAX));
    scene.fixture.settle();
    assert_eq!(size_of(&scene.toplevel()), (60.0, 50.0));
    assert_eq!(size_of(&scene.draw((70, 30))), (70.0, 70.0));
}

/// Nobody commits anything when the limit changes, and the pointer rests.
pub fn window_follows_the_limit_that_hides_its_subsurface() {
    // 25600 bytes next to the 12000 of the window.
    let scene = WithSubsurface::new((-20, -10), (80, 80), false);
    let shown = scene.toplevel();
    assert_eq!((shown.views.len(), size_of(&shown)), (2, (80.0, 80.0)));
    assert_eq!(scene.enters_at(41.0, 31.0), Some((41.0, 31.0)));
    for (bytes, views, size, position) in
        [(30_000, 1, (60.0, 50.0), (41.0, 31.0)), (1 << 20, 2, (80.0, 80.0), (41.0, 31.0))]
    {
        let before = scene.client.log(|log| log.pointer.len());
        scene.fixture.compositor.set_shm_memory_limit(bytes);
        let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == views);
        scene.fixture.settle();
        assert_eq!(size_of(&toplevel), size, "size with a limit of {bytes}");
        assert_eq!(input_of(&toplevel), (0.0, 0.0, size.0, size.1));
        assert_eq!(entered_since(&scene.client, before), [position], "pointer with a limit of {bytes}");
    }
}

/// The subsurfaces of one that is not shown are, so they count.
pub fn subsurface_in_one_that_is_not_shown_counts() {
    let scene = WithSubsurface::new((10, 15), TOO_WIDE, false);
    let outer = scene.subsurface.clone();
    scene.client.run(move |state, qh| {
        let outer = outer.get().unwrap();
        let (surface, _) = state.subsurface_in(qh, outer, (40, 30));
        state.paint_on(qh, &surface, (20, 20), |_, _| BLUE);
        outer.commit();
        state.commit();
    });
    let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    assert_eq!(view(&toplevel, 1), (50.0, 45.0, 20.0, 20.0));
    assert_eq!(size_of(&toplevel), (70.0, 65.0));
    assert_eq!(input_of(&toplevel), (0.0, 0.0, 70.0, 65.0));
    assert_eq!(scene.enters_at(51.0, 47.0), Some((1.0, 2.0)));
}

/// Every configure repeats the size the UI asked for, or the one the client chose since. What comes
/// and goes with a subsurface that is refused is neither.
pub fn subsurface_that_is_not_shown_changes_no_size_that_is_asked_for() {
    let scene = WithSubsurface::new((10, 15), (20, 20), false);
    let id = scene.toplevel().id;
    let (_other, two) = scene.fixture.client_with_window("two", 50, 50, BLUE);
    // The one that is activated or left is told a configure for it.
    let asked = |activated: u32| {
        scene.fixture.compositor.activate(activated);
        scene.fixture.settle();
        scene.client.log(|log| log.configures.last().map(|(width, height, _)| (*width, *height)))
    };
    scene.fixture.compositor.resize(id, 100.0, 80.0);
    scene.fixture.wait_for_toplevel("one", |t| size_of(t) == (100.0, 80.0));
    scene.draw(TOO_WIDE);
    assert_eq!(asked(id), Some((100, 80)), "with one that is too large");

    // The window itself stays as it is from here on, whatever it is told.
    scene.fixture.run_at_once(&scene.client, |state, _| state.follow_size = false);
    // 40000 bytes next to the 42000 of the windows, one of which is made larger by it. That is a size the
    // client chose.
    assert_eq!(size_of(&scene.draw((100, 100))), (110.0, 115.0));
    assert_eq!(asked(two.id), Some((110, 115)));
    scene.fixture.compositor.set_shm_memory_limit(50_000);
    scene.fixture.wait_for_toplevel("one", |t| size_of(t) == (100.0, 80.0));
    scene.client.run(|state, _| state.commit());
    scene.fixture.settle();
    assert_eq!(asked(id), Some((110, 115)), "with one there is no room for");
}
