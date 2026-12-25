//! Which popup is drawn above which, and that the one on top gets the pointer.

use std::sync::{Arc, Mutex};

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;

use crate::client::{Client, PointerEvent};
use crate::{Fixture, Toplevel, RED};

/// The popups by their number, in the order they were made. `None` for those that were closed.
type Surfaces = Arc<Mutex<Vec<Option<(WlSurface, XdgSurface, XdgPopup)>>>>;

/// A window with popups that have no grab. All are at different positions, to tell them apart.
struct Popups {
    fixture: Fixture,
    client: Client,
    window: Toplevel,
    surfaces: Surfaces,
    /// Where each one is in the window.
    origins: Vec<(i32, i32)>,
}

/// The size of all popups.
const SIZE: (i32, i32) = (60, 40);

impl Popups {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (client, window) = fixture.client_with_window("one", 200, 100, RED);
        Self { fixture, client, window, surfaces: Default::default(), origins: Vec::new() }
    }

    /// Makes a popup without mapping it, at a position in the popup with a number or in the window.
    fn make(&mut self, parent: Option<usize>, x: i32, y: i32) -> usize {
        let (left, top) = parent.map_or((0, 0), |parent| self.origins[parent]);
        self.origins.push((left + x, top + y));
        let surfaces = self.surfaces.clone();
        self.client.run(move |state, qh| {
            let mut surfaces = surfaces.lock().unwrap();
            let positioner = state.positioner(qh);
            positioner.set_size(SIZE.0, SIZE.1);
            positioner.set_anchor_rect(x, y, 1, 1);
            positioner.set_anchor(Anchor::TopLeft);
            positioner.set_gravity(Gravity::BottomRight);
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            let parent = parent.map(|parent| &surfaces[parent].as_ref().expect("an open popup").1);
            let popup = state.make_popup_at(qh, &xdg_surface, parent, &positioner);
            positioner.destroy();
            surfaces.push(Some((surface, xdg_surface, popup)));
        });
        self.origins.len() - 1
    }

    /// Has a popup configured, and shows something in it.
    fn map(&self, number: usize) {
        let configured = || self.client.log(|log| log.popup_places.len());
        let before = configured();
        let views = || self.fixture.toplevel("one").unwrap().views.len();
        let views_before = views();
        self.with_surface(number, |surface| surface.commit());
        self.fixture.wait("the popup to be configured", || configured() > before);
        let surfaces = self.surfaces.clone();
        self.client.run(move |state, qh| {
            let surfaces = surfaces.lock().unwrap();
            state.draw_in(qh, &surfaces[number].as_ref().expect("an open popup").0, SIZE, None);
        });
        self.fixture.wait("the popup to be shown", || views() > views_before);
    }

    fn open(&mut self, parent: Option<usize>, x: i32, y: i32) -> usize {
        let number = self.make(parent, x, y);
        self.map(number);
        number
    }

    fn with_surface(&self, number: usize, act: impl FnOnce(&WlSurface) + Send + 'static) {
        let surfaces = self.surfaces.clone();
        self.client.run(move |_, _| act(&surfaces.lock().unwrap()[number].as_ref().expect("an open popup").0));
    }

    fn close(&self, number: usize) {
        let views = || self.fixture.toplevel("one").unwrap().views.len();
        let before = views();
        let surfaces = self.surfaces.clone();
        self.client.run(move |_, _| {
            let (surface, xdg_surface, popup) = surfaces.lock().unwrap()[number].take().expect("an open popup");
            popup.destroy();
            xdg_surface.destroy();
            surface.destroy();
        });
        self.fixture.wait("the popup to go", || views() < before);
    }

    /// The numbers of the popups as they are drawn, bottom most first.
    #[track_caller]
    fn expect_drawn(&self, expected: &[usize]) {
        let views = self.fixture.toplevel("one").unwrap().views;
        assert!(!views[0].popup, "the window is at the bottom");
        let drawn: Vec<usize> = views[1..].iter().map(|view| self.number_at((view.x as i32, view.y as i32))).collect();
        assert_eq!(drawn, expected, "the popups from the bottom to the top");
    }

    /// Moves the pointer to a position in the window, and looks which popup gets it.
    #[track_caller]
    fn expect_pointer(&self, (x, y): (i32, i32), expected: usize) {
        let compositor = &self.fixture.compositor;
        compositor.pointer_leave();
        // So that nothing that was sent before is taken for the answer.
        self.fixture.settle();
        self.client.log.lock().unwrap().pointer.clear();
        compositor.pointer_motion(self.window.id, x as f32, y as f32);
        self.fixture.wait("the pointer to enter", || self.client.log(|log| !log.pointer.is_empty()));
        let events = self.client.log(|log| log.pointer.clone());
        let [PointerEvent::Enter(in_x, in_y)] = events[..] else { panic!("only entering, not {events:?}") };
        let origin = (x - in_x as i32, y - in_y as i32);
        assert_eq!(self.number_at(origin), expected, "the popup with the pointer at {x},{y}");
    }

    #[track_caller]
    fn number_at(&self, origin: (i32, i32)) -> usize {
        self.origins.iter().position(|it| *it == origin).unwrap_or_else(|| panic!("no popup is at {origin:?}"))
    }
}

pub fn submenu_is_above_its_menu() {
    let mut popups = Popups::new();
    let menu = popups.open(None, 10, 10);
    let submenu = popups.open(Some(menu), 20, 10);
    popups.expect_drawn(&[menu, submenu]);
    popups.expect_pointer((40, 30), submenu);
    popups.expect_pointer((15, 15), menu);
}

pub fn three_levels_are_above_each_other() {
    let mut popups = Popups::new();
    let first = popups.open(None, 10, 10);
    let second = popups.open(Some(first), 20, 10);
    let third = popups.open(Some(second), 20, 10);
    popups.expect_drawn(&[first, second, third]);
    // Where all three are, the two upper ones, and the two lower ones.
    popups.expect_pointer((60, 40), third);
    popups.expect_pointer((80, 50), third);
    popups.expect_pointer((40, 30), second);
}

pub fn the_later_of_two_is_on_top() {
    let mut popups = Popups::new();
    let first = popups.open(None, 10, 10);
    let second = popups.open(None, 30, 20);
    popups.expect_drawn(&[first, second]);
    popups.expect_pointer((40, 30), second);
    // The same for two in a popup.
    let third = popups.open(Some(second), 20, 10);
    let fourth = popups.open(Some(second), 40, 20);
    popups.expect_drawn(&[first, second, third, fourth]);
    popups.expect_pointer((80, 45), fourth);
    popups.expect_pointer((60, 35), third);
}

/// What is in a popup belongs to it, however late it opens.
pub fn a_submenu_stays_below_the_next_popup() {
    let mut popups = Popups::new();
    let menu = popups.open(None, 10, 10);
    let next = popups.open(None, 50, 30);
    let submenu = popups.open(Some(menu), 20, 10);
    popups.expect_drawn(&[menu, submenu, next]);
    // Where all three are, and where only the menu and its submenu are.
    popups.expect_pointer((60, 40), next);
    popups.expect_pointer((40, 25), submenu);
}

pub fn is_kept_when_a_popup_closes() {
    let mut popups = Popups::new();
    let menu = popups.open(None, 10, 10);
    let submenu = popups.open(Some(menu), 20, 10);
    let deepest = popups.open(Some(submenu), 20, 10);
    let next = popups.open(None, 35, 25);
    popups.expect_drawn(&[menu, submenu, deepest, next]);
    popups.expect_pointer((60, 40), next);

    popups.close(next);
    popups.expect_drawn(&[menu, submenu, deepest]);
    popups.expect_pointer((60, 40), deepest);
    popups.close(deepest);
    popups.expect_drawn(&[menu, submenu]);
    popups.expect_pointer((60, 40), submenu);
    // Another submenu of the menu that stayed open.
    let other = popups.open(Some(menu), 27, 17);
    popups.expect_drawn(&[menu, submenu, other]);
    popups.expect_pointer((60, 40), other);
    popups.close(submenu);
    popups.close(other);
    popups.expect_drawn(&[menu]);
    popups.expect_pointer((60, 40), menu);
}

/// The order is that in which they were made, not that in which they show something.
pub fn does_not_depend_on_which_is_shown_first() {
    let mut popups = Popups::new();
    let menu = popups.make(None, 10, 10);
    let next = popups.make(None, 50, 30);
    let submenu = popups.make(Some(menu), 20, 10);
    popups.map(next);
    popups.map(submenu);
    popups.map(menu);
    popups.expect_drawn(&[menu, submenu, next]);
    popups.expect_pointer((60, 40), next);
    popups.expect_pointer((40, 25), submenu);
}

/// Three of one parent, in the window and in a popup, of which the middle one is closed.
pub fn of_three_the_middle_one_can_close() {
    let mut popups = Popups::new();
    let first = popups.open(None, 10, 10);
    let second = popups.open(None, 25, 18);
    let third = popups.open(None, 40, 26);
    popups.expect_drawn(&[first, second, third]);
    popups.expect_pointer((60, 40), third);
    popups.close(second);
    popups.expect_drawn(&[first, third]);
    popups.expect_pointer((60, 40), third);
    popups.expect_pointer((30, 22), first);
    // A new one is above those that were there.
    let fourth = popups.open(None, 30, 22);
    popups.expect_drawn(&[first, third, fourth]);
    popups.expect_pointer((60, 40), fourth);

    let mut popups = Popups::new();
    let menu = popups.open(None, 0, 0);
    let first = popups.open(Some(menu), 10, 10);
    let second = popups.open(Some(menu), 25, 18);
    let third = popups.open(Some(menu), 40, 26);
    popups.expect_drawn(&[menu, first, second, third]);
    popups.expect_pointer((60, 40), third);
    popups.close(second);
    popups.expect_drawn(&[menu, first, third]);
    popups.expect_pointer((60, 40), third);
    popups.expect_pointer((30, 22), first);
}

/// Taking the content away and showing it again does not make a popup a new one.
pub fn is_kept_when_a_popup_is_shown_again() {
    let mut popups = Popups::new();
    let older = popups.open(None, 10, 10);
    let newer = popups.open(None, 30, 20);
    let views = || popups.fixture.toplevel("one").unwrap().views.len();
    popups.with_surface(older, |surface| {
        surface.attach(None, 0, 0);
        surface.commit();
    });
    popups.fixture.wait("the popup to be hidden", || views() == 2);
    popups.map(older);
    popups.expect_drawn(&[older, newer]);
    popups.expect_pointer((40, 30), newer);
}

/// A surface that is a popup once more counts from then on.
pub fn a_surface_used_again_is_on_top() {
    let mut popups = Popups::new();
    let first = popups.open(None, 10, 10);
    let second = popups.open(None, 30, 20);
    let again = popups.origins.len();
    popups.origins.push((20, 15));
    let surfaces = popups.surfaces.clone();
    popups.client.run(move |state, qh| {
        let mut surfaces = surfaces.lock().unwrap();
        let (surface, xdg_surface, popup) = surfaces[first].take().expect("an open popup");
        popup.destroy();
        xdg_surface.destroy();
        surface.attach(None, 0, 0);
        surface.commit();
        let positioner = state.positioner(qh);
        positioner.set_size(SIZE.0, SIZE.1);
        positioner.set_anchor_rect(20, 15, 1, 1);
        positioner.set_anchor(Anchor::TopLeft);
        positioner.set_gravity(Gravity::BottomRight);
        let xdg_surface = state.xdg_surface_of(qh, &surface);
        let popup = state.make_popup_at(qh, &xdg_surface, None, &positioner);
        positioner.destroy();
        surfaces.push(Some((surface, xdg_surface, popup)));
    });
    popups.fixture.wait("the popup to go", || popups.fixture.toplevel("one").unwrap().views.len() == 2);
    popups.map(again);
    popups.expect_drawn(&[second, again]);
    popups.expect_pointer((40, 30), again);
}
