//! The source of a viewport on what is not a window or a subsurface of one: a popup, a
//! subsurface of a popup, the cursor of a client and the icon of a drag.
//!
//! The hotspot of a cursor and the offset of an icon are in the coordinates of the surface
//! (`wl_pointer.set_cursor`, `wl_surface.offset`), which are those the surface has after
//! transform, buffer scale, crop and scaling (`wp_viewport`). No viewport and no buffer scale
//! changes either of them.

use slint::Image;
use slint_wayland_compositor::Cursor;
use wayland_client::protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;

use crate::client::{self, Client};
use crate::{assert_shows, drawing, Fixture, BLUE, RED};

/// Position and size of a source, as the client says it.
type Source = (f64, f64, f64, f64);
type Size = (i32, i32);

const NO_SOURCE: Source = (-1.0, -1.0, -1.0, -1.0);
const NO_DESTINATION: Size = (-1, -1);
/// The buffer of most cases, in pixels.
const BUFFER: Size = (48, 32);
const SOURCE: Source = (16.0, 8.0, 12.0, 14.0);
/// Where the popup is in its window, and the subsurface in the popup.
const POPUP_AT: Size = (20, 10);
const SUBSURFACE_AT: Size = (5, 6);
const HOTSPOT: Size = (5, 7);
/// How far the icon is moved from the pointer before the case begins.
const OFFSET: Size = (-5, -7);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Popup,
    PopupSubsurface,
    Cursor,
    DragIcon,
}

/// What the UI is told of a surface.
#[derive(Debug)]
struct Shown {
    image: Image,
    size: (f32, f32),
    /// The position of a view in its window, the hotspot of a cursor, the offset of an icon.
    place: (f32, f32),
}

/// The surface that is tested, on the side of the client.
struct Surfaces {
    surface: WlSurface,
    viewport: WpViewport,
    /// What has to be committed too for a change of a synchronized subsurface to show.
    parent: Option<WlSurface>,
    subsurface: Option<WlSubsurface>,
}

struct Child {
    fixture: Fixture,
    client: Client,
    kind: Kind,
    surfaces: std::sync::Arc<std::sync::OnceLock<Surfaces>>,
}

impl Child {
    /// A surface of one kind that shows something and has a viewport, which says nothing yet.
    fn new(kind: Kind) -> Self {
        let fixture = Fixture::new();
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        match kind {
            Kind::Popup | Kind::PopupSubsurface => {
                client.run(|state, qh| state.open_popup(qh, POPUP_AT.0, POPUP_AT.1, 100, 60, BLUE));
                fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
            }
            Kind::Cursor => {
                fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
                fixture.wait("the pointer to enter", || client.log(|log| !log.pointer.is_empty()));
                client.run(|state, qh| {
                    state.set_cursor(qh, Some((16, BLUE, 0)));
                    state.set_hotspot(HOTSPOT.0, HOTSPOT.1);
                });
                fixture.wait("the cursor", || matches!(&*fixture.cursor.borrow(), Some(Cursor::Image { .. })));
            }
            Kind::DragIcon => {
                crate::drag_with_icon(&fixture, &client, &toplevel);
                client.run(|state, qh| state.paint_drag_icon(qh, OFFSET, 40, 20, BLUE));
                fixture.wait("the offset", || crate::drag_icon_geometry(&fixture) == Some((-5.0, -7.0, 40.0, 20.0)));
            }
        }
        let surfaces = std::sync::Arc::new(std::sync::OnceLock::new());
        let made = surfaces.clone();
        client.run(move |state, qh| {
            let (surface, parent, subsurface) = match kind {
                Kind::Popup => (state.popup_surface().clone(), None, None),
                Kind::PopupSubsurface => {
                    let popup = state.popup_surface().clone();
                    let (surface, subsurface) = state.subsurface_in(qh, &popup, SUBSURFACE_AT);
                    state.attach_pixels(qh, &surface, (10, 10), |_, _| RED, (0, 0));
                    surface.commit();
                    popup.commit();
                    (surface, Some(popup), Some(subsurface))
                }
                Kind::Cursor => (state.cursor_surface().clone(), None, None),
                Kind::DragIcon => (state.drag_icon_surface().clone(), None, None),
            };
            let viewport = state.new_viewport(qh, &surface);
            assert!(made.set(Surfaces { surface, viewport, parent, subsurface }).is_ok());
        });
        let child = Self { fixture, client, kind, surfaces };
        child.fixture.wait("the surface", || child.shown().is_some() && child.surfaces.get().is_some());
        child
    }

    fn shown(&self) -> Option<Shown> {
        match self.kind {
            Kind::Popup | Kind::PopupSubsurface => {
                let toplevel = self.fixture.toplevel("one")?;
                let index = if self.kind == Kind::Popup { 1 } else { 2 };
                let view = toplevel.views.get(index)?;
                assert!(view.popup);
                Some(Shown { image: view.image.clone(), size: (view.width, view.height), place: (view.x, view.y) })
            }
            Kind::Cursor => match &*self.fixture.cursor.borrow() {
                Some(Cursor::Image { image, hotspot_x, hotspot_y, width, height }) => {
                    Some(Shown { image: image.clone(), size: (*width, *height), place: (*hotspot_x, *hotspot_y) })
                }
                _ => None,
            },
            Kind::DragIcon => self.fixture.drag.borrow().icon.as_ref().map(|icon| Shown {
                image: icon.image.clone(),
                size: (icon.width, icon.height),
                place: (icon.offset_x, icon.offset_y),
            }),
        }
    }

    fn place(&self) -> (f32, f32) {
        let (x, y) = match self.kind {
            Kind::Popup => POPUP_AT,
            Kind::PopupSubsurface => (POPUP_AT.0 + SUBSURFACE_AT.0, POPUP_AT.1 + SUBSURFACE_AT.1),
            Kind::Cursor => HOTSPOT,
            Kind::DragIcon => OFFSET,
        };
        (x as f32, y as f32)
    }

    /// Has the client change the surface and commit it, and waits for another image.
    fn change(&self, change: impl FnOnce(&client::State, &QueueHandle<client::State>, &Surfaces) + Send + 'static) {
        let before = self.shown().expect("the surface").image;
        let surfaces = self.surfaces.clone();
        self.client.run(move |state, qh| {
            let surfaces = surfaces.get().expect("made before");
            change(state, qh, surfaces);
            surfaces.surface.commit();
            if let Some(parent) = &surfaces.parent {
                parent.commit();
            }
        });
        self.fixture.wait("another image", || self.shown().is_some_and(|shown| shown.image != before));
    }

    /// Commits a new buffer, with a source and a destination.
    fn draw(&self, buffer: Size, source: Source, destination: Size) {
        self.change(move |state, qh, surfaces| {
            state.attach_pixels(qh, &surfaces.surface, buffer, drawing(2), (0, 0));
            set(surfaces, source, destination);
        });
    }

    /// Commits another source and destination, and nothing else.
    fn crop(&self, source: Source, destination: Size) {
        self.change(move |_, _, surfaces| set(surfaces, source, destination));
    }

    /// Checks all the UI is told: the image is the part of the drawing that is `pixels` large and
    /// begins at `from`, and it is shown `size` large where it was.
    #[track_caller]
    fn expect(&self, from: Size, pixels: Size, size: Size) {
        let shown = self.shown().expect("the surface");
        // What checks pixels looks at the first view of a window.
        let mut window = self.fixture.toplevel("one").expect("the window");
        window.views[0].image = shown.image;
        assert_shows(&window, pixels, |x, y| drawing(2)(x + from.0, y + from.1));
        assert_eq!(shown.size, (size.0 as f32, size.1 as f32), "size of {:?}", self.kind);
        assert_eq!(shown.place, self.place(), "place of {:?}", self.kind);
    }
}

fn set(surfaces: &Surfaces, source: Source, destination: Size) {
    surfaces.viewport.set_source(source.0, source.1, source.2, source.3);
    surfaces.viewport.set_destination(destination.0, destination.1);
}

fn without_destination(kind: Kind) {
    let child = Child::new(kind);
    child.draw(BUFFER, SOURCE, NO_DESTINATION);
    child.expect((16, 8), (12, 14), (12, 14));
}

fn with_destination(kind: Kind) {
    let child = Child::new(kind);
    child.draw(BUFFER, SOURCE, (24, 42));
    child.expect((16, 8), (12, 14), (24, 42));
}

fn changes_alone(kind: Kind) {
    let child = Child::new(kind);
    child.draw(BUFFER, SOURCE, NO_DESTINATION);
    // Another place, then another size, which is that of the surface.
    child.crop((3.0, 5.0, 12.0, 14.0), NO_DESTINATION);
    child.expect((3, 5), (12, 14), (12, 14));
    child.crop((20.0, 2.0, 25.0, 30.0), NO_DESTINATION);
    child.expect((20, 2), (25, 30), (25, 30));
    // With a destination the surface keeps its size.
    child.crop((1.0, 2.0, 10.0, 20.0), (24, 28));
    child.expect((1, 2), (10, 20), (24, 28));
    child.crop((30.0, 4.0, 18.0, 9.0), (24, 28));
    child.expect((30, 4), (18, 9), (24, 28));
    if kind == Kind::PopupSubsurface {
        // A desynchronized one shows its change without a commit of the popup.
        let before = child.shown().unwrap().image;
        let surfaces = child.surfaces.clone();
        child.client.run(move |_, _| {
            let surfaces = surfaces.get().unwrap();
            surfaces.subsurface.as_ref().unwrap().set_desync();
            set(surfaces, (2.0, 3.0, 5.0, 4.0), (10, 8));
            surfaces.surface.commit();
        });
        child.fixture.wait("another image", || child.shown().is_some_and(|shown| shown.image != before));
        child.expect((2, 3), (5, 4), (10, 8));
    }
}

fn is_taken_back(kind: Kind) {
    let child = Child::new(kind);
    // The destination stays.
    child.draw(BUFFER, SOURCE, (24, 28));
    child.crop(NO_SOURCE, (24, 28));
    child.expect((0, 0), BUFFER, (24, 28));
    // Without one, the surface has the size of the buffer again.
    child.crop(SOURCE, NO_DESTINATION);
    child.expect((16, 8), (12, 14), (12, 14));
    child.crop(NO_SOURCE, NO_DESTINATION);
    child.expect((0, 0), BUFFER, BUFFER);
}

fn with_fractions(kind: Kind) {
    let child = Child::new(kind);
    // The edges go to the nearest ones between pixels.
    child.draw(BUFFER, (10.25, 20.75, 20.0, 9.5), (40, 18));
    child.expect((10, 21), (20, 9), (40, 18));
    // Without a destination only the position can have them. Half a pixel on either side is
    // shown, but the surface is as large as the source says.
    child.crop((10.5, 7.75, 12.0, 14.0), NO_DESTINATION);
    child.expect((10, 8), (13, 14), (12, 14));
}

fn with_a_buffer_scale(kind: Kind) {
    let child = Child::new(kind);
    // The source and the sizes are those of the surface: half of those of the buffer.
    child.change(|state, qh, surfaces| {
        surfaces.surface.set_buffer_scale(2);
        state.attach_pixels(qh, &surfaces.surface, (96, 64), drawing(2), (0, 0));
        set(surfaces, SOURCE, NO_DESTINATION);
    });
    child.expect((32, 16), (24, 28), (12, 14));
    child.crop((3.0, 5.0, 12.0, 14.0), (30, 10));
    child.expect((6, 10), (24, 28), (30, 10));
    child.crop((5.5, 3.0, 20.0, 15.5), (40, 31));
    child.expect((11, 6), (40, 31), (40, 31));
    child.crop(NO_SOURCE, NO_DESTINATION);
    child.expect((0, 0), (96, 64), (48, 32));
}

/// The offset an icon is moved by is a length on the surface, whatever its buffer is scaled and
/// cropped to.
pub fn offset_is_of_the_surface() {
    let child = Child::new(Kind::DragIcon);
    child.change(|state, qh, surfaces| {
        surfaces.surface.set_buffer_scale(2);
        state.attach_pixels(qh, &surfaces.surface, (96, 64), drawing(2), (3, -2));
        set(surfaces, SOURCE, (36, 42));
    });
    let moved = (OFFSET.0 as f32 + 3.0, OFFSET.1 as f32 - 2.0);
    assert_eq!(child.shown().unwrap().place, moved);
    // It is not applied again by a commit that changes the source.
    child.crop((3.0, 5.0, 12.0, 14.0), (36, 42));
    assert_eq!(child.shown().unwrap().place, moved);
}

/// The same for the offset of a cursor, which is subtracted from its hotspot.
pub fn hotspot_offset_is_of_the_surface() {
    let child = Child::new(Kind::Cursor);
    child.change(|state, qh, surfaces| {
        surfaces.surface.set_buffer_scale(2);
        state.attach_pixels(qh, &surfaces.surface, (96, 64), drawing(2), (3, -2));
        set(surfaces, SOURCE, (36, 42));
    });
    let moved = (HOTSPOT.0 as f32 - 3.0, HOTSPOT.1 as f32 + 2.0);
    assert_eq!(child.shown().unwrap().place, moved);
    // It is not applied again by a commit that changes the source.
    child.crop((3.0, 5.0, 12.0, 14.0), (36, 42));
    assert_eq!(child.shown().unwrap().place, moved);
}

macro_rules! cases {
    ($name:ident, $kind:expr) => {
        pub mod $name {
            use super::Kind;

            pub fn without_destination() {
                super::without_destination($kind);
            }

            pub fn with_destination() {
                super::with_destination($kind);
            }

            pub fn changes_alone() {
                super::changes_alone($kind);
            }

            pub fn is_taken_back() {
                super::is_taken_back($kind);
            }

            pub fn with_fractions() {
                super::with_fractions($kind);
            }

            pub fn with_a_buffer_scale() {
                super::with_a_buffer_scale($kind);
            }
        }
    };
}

cases!(popup, Kind::Popup);
cases!(popup_subsurface, Kind::PopupSubsurface);
cases!(cursor, Kind::Cursor);
cases!(drag_icon, Kind::DragIcon);
