//! Popups that would reach beyond the output, which their clients allow to be moved, or not.

use std::sync::mpsc::channel;

use slint_wayland_compositor::MAX_SIZE;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::QueueHandle;
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, ConstraintAdjustment, Gravity, XdgPositioner};
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use super::client::{Client, State};
use super::{Fixture, BLUE, RED};

const OUTPUT: (u32, u32) = (1000, 800);
/// Where the item is: 300 are left to the right of its origin, and 150 below.
const CORNER: (f32, f32) = (700.0, 650.0);

/// What a client tells a positioner. The default is a menu below a button.
#[derive(Clone, Copy)]
struct Place {
    size: (i32, i32),
    /// The button: x, y, width and height.
    rect: (i32, i32, i32, i32),
    anchor: Anchor,
    gravity: Gravity,
    adjustment: ConstraintAdjustment,
}

impl Default for Place {
    fn default() -> Self {
        Self {
            size: (100, 120),
            rect: (10, 50, 20, 20),
            anchor: Anchor::BottomLeft,
            gravity: Gravity::BottomRight,
            adjustment: ConstraintAdjustment::empty(),
        }
    }
}

impl Place {
    /// The same menu, which may be adjusted like this.
    fn allowing(adjustment: ConstraintAdjustment) -> Self {
        Self { adjustment, ..Self::default() }
    }

    fn positioner(&self, state: &State, qh: &QueueHandle<State>) -> XdgPositioner {
        let positioner = state.positioner(qh);
        let (x, y, width, height) = self.rect;
        positioner.set_size(self.size.0, self.size.1);
        positioner.set_anchor_rect(x, y, width, height);
        positioner.set_anchor(self.anchor);
        positioner.set_gravity(self.gravity);
        positioner.set_constraint_adjustment(self.adjustment);
        positioner
    }
}

/// A popup without content, which is enough to be told where it is.
#[derive(Clone)]
struct Menu {
    surface: WlSurface,
    xdg_surface: XdgSurface,
    popup: XdgPopup,
}

struct Scene {
    fixture: Fixture,
    client: Client,
    id: u32,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        fixture.compositor.set_output_size(OUTPUT.0, OUTPUT.1);
        let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
        Self { fixture, client, id: toplevel.id }
    }

    fn in_the_corner() -> Self {
        let scene = Self::new();
        scene.move_item(CORNER.0, CORNER.1);
        scene
    }

    fn move_item(&self, x: f32, y: f32) {
        self.fixture.compositor.set_item_position(self.id, x, y);
    }

    /// Has the client do something, and returns where that has the compositor place a popup.
    fn placed<R: Send + 'static>(
        &self,
        command: impl FnOnce(&mut State, &QueueHandle<State>) -> R + Send + 'static,
    ) -> (R, (i32, i32, i32, i32)) {
        let before = self.client.log(|log| log.popup_places.len());
        let (sender, receiver) = channel();
        self.client.run(move |state, qh| sender.send(command(state, qh)).unwrap());
        self.fixture.wait("the place of the popup", || self.client.log(|log| log.popup_places.len() > before));
        (receiver.recv().unwrap(), self.client.log(|log| *log.popup_places.last().unwrap()))
    }

    /// Opens a popup of the window or of another popup.
    fn open(&self, parent: Option<&Menu>, place: Place) -> (Menu, (i32, i32, i32, i32)) {
        let parent = parent.map(|parent| parent.xdg_surface.clone());
        let (menu, told) = self.placed(move |state, qh| {
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            let popup = state.make_popup_at(qh, &xdg_surface, parent.as_ref(), &place.positioner(state, qh));
            surface.commit();
            Menu { surface, xdg_surface, popup }
        });
        // The client has acknowledged it by now, and is where it was told to be from here on.
        let surface = menu.surface.clone();
        self.client.run(move |_, _| surface.commit());
        (menu, told)
    }

    fn place_of(&self, place: Place) -> (i32, i32, i32, i32) {
        self.open(None, place).1
    }
}

pub fn flips() {
    let scene = Scene::in_the_corner();
    // Above the button instead of below it.
    assert_eq!(scene.place_of(Place::allowing(ConstraintAdjustment::FlipY)), (10, -70, 100, 120));
    // And to the left of its right edge instead of to the right of its left one.
    let place = Place { rect: (250, 0, 20, 20), ..Place::allowing(ConstraintAdjustment::FlipX) };
    assert_eq!(scene.place_of(place), (170, 20, 100, 120));
}

pub fn slides() {
    let scene = Scene::in_the_corner();
    assert_eq!(scene.place_of(Place::allowing(ConstraintAdjustment::SlideY)), (10, 30, 100, 120));
    let place = Place { rect: (250, 0, 20, 20), ..Place::allowing(ConstraintAdjustment::SlideX) };
    assert_eq!(scene.place_of(place), (200, 20, 100, 120));
    // Back from beyond the left and the top edge.
    scene.move_item(-50.0, -90.0);
    let adjustment = ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY;
    assert_eq!(scene.place_of(Place::allowing(adjustment)), (50, 90, 100, 120));
    // Too high to be flipped.
    scene.move_item(CORNER.0, CORNER.1);
    let adjustment = ConstraintAdjustment::FlipY | ConstraintAdjustment::SlideY;
    let place = Place { size: (100, 750), ..Place::allowing(adjustment) };
    assert_eq!(scene.place_of(place), (10, -600, 100, 750));
}

pub fn is_resized() {
    let scene = Scene::in_the_corner();
    assert_eq!(scene.place_of(Place::allowing(ConstraintAdjustment::ResizeY)), (10, 70, 100, 80));
    let place = Place { rect: (250, 0, 20, 20), ..Place::allowing(ConstraintAdjustment::ResizeX) };
    assert_eq!(scene.place_of(place), (250, 20, 50, 120));
}

pub fn stays_where_there_is_room() {
    let scene = Scene::new();
    // It ends exactly at the edges of the output.
    scene.move_item(890.0, 610.0);
    assert_eq!(scene.place_of(Place::allowing(ConstraintAdjustment::all())), (10, 70, 100, 120));
}

pub fn stays_when_nothing_is_allowed() {
    let scene = Scene::in_the_corner();
    assert_eq!(scene.place_of(Place::default()), (10, 70, 100, 120));
    // Along the other axis does not help.
    let adjustment = ConstraintAdjustment::FlipX | ConstraintAdjustment::SlideX | ConstraintAdjustment::ResizeX;
    assert_eq!(scene.place_of(Place::allowing(adjustment)), (10, 70, 100, 120));
}

pub fn stays_without_a_told_position() {
    let scene = Scene::new();
    // Would not fit wherever the window is.
    let place = Place { size: (100, 1200), ..Place::allowing(ConstraintAdjustment::all()) };
    assert_eq!(scene.place_of(place), (10, 70, 100, 1200));
}

/// The place in the output is that of the parent, which was moved itself.
pub fn nested_goes_by_its_parent() {
    let scene = Scene::in_the_corner();
    let (menu, place) = scene.open(None, Place::allowing(ConstraintAdjustment::FlipY));
    assert_eq!(place, (10, -70, 100, 120));
    // The menu is at (710, 580) in the output, and this opens to the right of its last line.
    let submenu = Place {
        size: (250, 200),
        rect: (0, 100, 100, 20),
        anchor: Anchor::TopRight,
        gravity: Gravity::BottomRight,
        adjustment: ConstraintAdjustment::FlipX | ConstraintAdjustment::SlideY,
    };
    let (submenu, place) = scene.open(Some(&menu), submenu);
    assert_eq!(place, (-250, 20, 250, 200));
    // One more, at (460, 600), has room on the right, but not below.
    let last = Place { rect: (0, 0, 250, 20), ..Place::allowing(ConstraintAdjustment::all()) };
    assert_eq!(scene.open(Some(&submenu), last).1, (0, 20, 100, 120));
    let last = Place { rect: (0, 100, 250, 20), ..last };
    assert_eq!(scene.open(Some(&submenu), last).1, (0, -20, 100, 120));
}

pub fn repositioned_is_adjusted() {
    let scene = Scene::new();
    scene.move_item(100.0, 100.0);
    let place = Place::allowing(ConstraintAdjustment::FlipY);
    let (menu, told) = scene.open(None, place);
    assert_eq!(told, (10, 70, 100, 120));
    // It goes by where the window is now.
    scene.move_item(CORNER.0, CORNER.1);
    let popup = menu.popup.clone();
    let ((), told) = scene.placed(move |state, qh| popup.reposition(&place.positioner(state, qh), 1));
    assert_eq!(told, (10, -70, 100, 120));
}

/// The item is where the window geometry is, not where the surface with its shadows is.
pub fn is_shown_where_it_was_told_to_be() {
    let scene = Scene::in_the_corner();
    scene.client.run(|state, _| state.set_window_geometry(20, 20, 160, 60));
    scene.fixture.wait_for_toplevel("one", |t| t.width == 160.0);
    scene.client.run(|state, qh| {
        let positioner = Place::allowing(ConstraintAdjustment::FlipY).positioner(state, qh);
        state.open_popup_at(qh, &positioner, 100, 120, BLUE);
    });
    let toplevel = scene.fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let view = &toplevel.views[1];
    assert_eq!((view.x, view.y, view.width, view.height), (10.0, -70.0, 100.0, 120.0));
}

/// Nothing may overflow, whatever the client and the UI say.
pub fn extreme_values_do_no_harm() {
    const SIDES: [(Anchor, Gravity); 5] = [
        (Anchor::None, Gravity::None),
        (Anchor::TopLeft, Gravity::TopLeft),
        (Anchor::BottomLeft, Gravity::BottomRight),
        (Anchor::TopRight, Gravity::BottomLeft),
        (Anchor::BottomRight, Gravity::BottomRight),
    ];
    let scene = Scene::new();
    let adjustments = [
        ConstraintAdjustment::FlipX | ConstraintAdjustment::FlipY,
        ConstraintAdjustment::SlideX | ConstraintAdjustment::SlideY,
        ConstraintAdjustment::ResizeX | ConstraintAdjustment::ResizeY,
        ConstraintAdjustment::all(),
    ];
    let far = [f32::MIN, -70000.5, 0.0, 70000.5, f32::MAX];
    let positions = far.into_iter().flat_map(|x| [(x, x), (x, -x)]);
    let mut round = 0;
    for (x, y) in positions {
        for output in [1, u32::MAX] {
            scene.fixture.compositor.set_output_size(output, output);
            scene.move_item(x, y);
            round += 1;
            scene.client.run(move |state, qh| {
                for adjustment in adjustments {
                    for (anchor, gravity) in SIDES {
                        for position in [i32::MIN, 0, i32::MAX] {
                            for size in [1, i32::MAX] {
                                let rect = (position, position, i32::MAX, i32::MAX);
                                let place = Place { size: (size, size), rect, anchor, gravity, adjustment };
                                let positioner = place.positioner(state, qh);
                                positioner.set_offset(position, position);
                                state.open_popup_at(qh, &positioner, 20, 10, BLUE);
                                state.popup().reposition(&positioner, 1);
                                state.close_popup();
                                positioner.destroy();
                            }
                        }
                    }
                }
                // Requests are handled in their order: once this is seen, the others were.
                state.paint(qh, 200 + round, 100, BLUE);
            });
            scene.fixture.wait_for_toplevel("one", |t| t.width == (200 + round) as f32);
        }
    }
    assert!(scene.client.is_connected());
}

/// Smithay panics when it is asked where such a popup is.
pub fn in_a_popup_without_a_parent_does_no_harm() {
    let scene = Scene::in_the_corner();
    scene.client.run(|state, qh| {
        let positioner = Place::allowing(ConstraintAdjustment::all()).positioner(state, qh);
        let (_, stray) = state.new_xdg_surface(qh);
        stray.get_popup(None, &positioner, qh, ());
        let (_, xdg_surface) = state.new_xdg_surface(qh);
        let popup = state.make_popup_at(qh, &xdg_surface, Some(&stray), &positioner);
        popup.reposition(&positioner, 1);
        state.paint(qh, 90, 70, BLUE);
    });
    scene.fixture.wait_for_toplevel("one", |t| t.width == 90.0);
}

/// Or popups that are moved back to the output, in parents that are moved in turn, could get
/// twice as far away with every level.
pub fn far_from_the_output_goes_only_so_far() {
    let scene = Scene::new();
    scene.move_item(0.0, 0.0);
    let far = Place { rect: (MAX_SIZE - 1, 0, 1, 1), ..Place::default() };
    let (first, _) = scene.open(None, far);
    let (second, place) = scene.open(Some(&first), far);
    assert_eq!(place.0, MAX_SIZE - 1);
    // It would have to go back by twice as much to be in the output.
    let (_, place) = scene.open(Some(&second), Place::allowing(ConstraintAdjustment::SlideX));
    assert_eq!(place.0, OUTPUT.0 as i32 - 100 - MAX_SIZE);
}
