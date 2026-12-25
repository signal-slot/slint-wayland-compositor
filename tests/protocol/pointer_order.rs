//! That the pointer goes to the surface that is drawn on top: of a window and its subsurfaces, and
//! of a popup and its own.

use std::cell::RefCell;
use std::sync::mpsc::channel;

use wayland_client::protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;

use crate::client::{Client, PointerEvent, State};
use crate::{Fixture, Toplevel, RED};

const BLUE: u32 = 0xff0000ff;

/// A position and size. The surfaces of a test are at different positions, to tell them apart.
type Rect = [i32; 4];

/// Rectangles that are added to an input region, and those that are taken out of it then.
type Region = (&'static [Rect], &'static [Rect]);

#[derive(Clone)]
struct Subsurface {
    surface: WlSurface,
    role: WlSubsurface,
}

#[derive(Clone, Copy)]
enum Stacked {
    /// Where a new subsurface is without a word about it: on top of its siblings.
    Above,
    BelowParent,
}

/// A window of 200 by 100 that says so, so that subsurfaces that stick out do not move its origin.
struct Scene {
    fixture: Fixture,
    client: Client,
    window: Toplevel,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (client, window) = fixture.client_with_window("one", 200, 100, RED);
        client.run(|state, _| state.set_window_geometry(0, 0, 200, 100));
        Self { fixture, client, window }
    }

    /// Has the client do something and give back what comes of it.
    fn ask<R: Send + 'static>(&self, command: impl FnOnce(&mut State, &QueueHandle<State>) -> R + Send + 'static) -> R {
        let (sender, receiver) = channel();
        self.client.run(move |state, qh| sender.send(command(state, qh)).unwrap());
        // The client may need the event loop of the compositor to get to the command.
        let answer = RefCell::new(None);
        self.fixture.wait("the client", || {
            let mut answer = answer.borrow_mut();
            *answer = answer.take().or_else(|| receiver.try_recv().ok());
            answer.is_some()
        });
        answer.into_inner().unwrap()
    }

    fn window_surface(&self) -> WlSurface {
        self.ask(|state, _| state.surface().clone())
    }

    /// Shows a subsurface in a surface, at a position relative to that. The parent is the window,
    /// one of its subsurfaces, or a popup.
    fn add(&self, parent: &WlSurface, place: Rect, stacked: Stacked, region: Option<Region>) -> Subsurface {
        let before = self.drawn().len();
        let parent = parent.clone();
        let made = self.ask(move |state, qh| {
            let [x, y, width, height] = place;
            let (surface, role) = state.subsurface_in(qh, &parent, (x, y));
            if let Stacked::BelowParent = stacked {
                role.place_below(&parent);
            }
            if let Some(region) = region {
                set_region(state, qh, &surface, region);
            }
            state.draw_in(qh, &surface, (width, height), None);
            parent.commit();
            // What is in a subsurface waits for the window as well.
            state.commit();
            Subsurface { surface, role }
        });
        self.fixture.wait("the subsurface to be shown", || self.drawn().len() > before);
        made
    }

    /// Opens a popup of 60 by 40 at a position in the window.
    fn open_popup(&self, x: i32, y: i32) -> WlSurface {
        let before = self.drawn().len();
        let surface = self.ask(move |state, qh| {
            state.open_popup(qh, x, y, 60, 40, BLUE);
            state.popup_surface().clone()
        });
        self.fixture.wait("the popup to be shown", || self.drawn().len() > before);
        surface
    }

    /// Changes the order of subsurfaces, which shows with the commit of the window.
    fn restack(&self, act: impl FnOnce() + Send + 'static, expected: &[(i32, i32)]) {
        self.client.run(move |state, _| {
            act();
            state.commit();
        });
        let origins = || self.drawn().iter().map(|[x, y, ..]| (*x, *y)).collect::<Vec<_>>();
        self.fixture.wait(&format!("the order {expected:?}"), || origins() == expected);
    }

    /// The places of all surfaces in the window as they are drawn, bottom most first.
    fn drawn(&self) -> Vec<Rect> {
        let views = self.fixture.toplevel("one").unwrap().views;
        views.iter().map(|view| [view.x, view.y, view.width, view.height].map(|it| it as i32)).collect()
    }

    /// Moves the pointer to a position in the window, and tells where the surface is that gets it.
    fn pointer_at(&self, (x, y): (f32, f32)) -> (i32, i32) {
        let compositor = &self.fixture.compositor;
        compositor.pointer_motion(self.window.id, x, y);
        self.fixture.wait("the pointer to enter", || self.client.log(|log| !log.pointer.is_empty()));
        // So that the next position is entered as well, whatever is there.
        compositor.pointer_leave();
        self.fixture
            .wait("the pointer to leave", || self.client.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));
        let events = std::mem::take(&mut self.client.log.lock().unwrap().pointer);
        let [PointerEvent::Enter(in_x, in_y), PointerEvent::Leave] = events[..] else {
            panic!("only entering and leaving, not {events:?}")
        };
        ((x as f64 - in_x).round() as i32, (y as f64 - in_y).round() as i32)
    }

    /// Expects the pointer to go to the surface at `origin`, which need not be on top.
    #[track_caller]
    fn expect_pointer(&self, at: (f32, f32), origin: (i32, i32)) {
        assert_eq!(self.pointer_at(at), origin, "where the surface is that has the pointer at {at:?}");
    }

    /// The same, and that this is the surface which is drawn on top there.
    #[track_caller]
    fn expect_on_top(&self, at: (i32, i32), origin: (i32, i32)) {
        let has = |[x, y, width, height]: &Rect| (*x..x + width).contains(&at.0) && (*y..y + height).contains(&at.1);
        let [x, y, ..] = self.drawn().into_iter().rfind(has).expect("something is drawn there");
        assert_eq!((x, y), origin, "where the surface is that is drawn on top at {at:?}");
        self.expect_pointer((at.0 as f32, at.1 as f32), origin);
    }
}

/// Gives a surface an input region with its next commit.
fn set_region(state: &State, qh: &QueueHandle<State>, surface: &WlSurface, (add, subtract): Region) {
    let region = state.compositor().create_region(qh, ());
    for &[x, y, width, height] in add {
        region.add(x, y, width, height);
    }
    for &[x, y, width, height] in subtract {
        region.subtract(x, y, width, height);
    }
    surface.set_input_region(Some(&region));
    region.destroy();
}

pub fn subsurface_below_its_parent() {
    let scene = Scene::new();
    // It sticks out of the window at the left.
    scene.add(&scene.window_surface(), [-20, 10, 60, 40], Stacked::BelowParent, None);
    scene.expect_on_top((10, 20), (0, 0));
    scene.expect_on_top((-10, 20), (-20, 10));
    // Another one below the window, so that there are two that must not get it.
    scene.add(&scene.window_surface(), [-10, 5, 60, 40], Stacked::BelowParent, None);
    scene.expect_on_top((10, 20), (0, 0));
}

pub fn subsurface_above_its_parent() {
    let scene = Scene::new();
    scene.add(&scene.window_surface(), [10, 10, 60, 40], Stacked::Above, None);
    scene.expect_on_top((20, 20), (10, 10));
    scene.expect_on_top((5, 5), (0, 0));
    // Its edges: the right and the lower one are not part of it anymore.
    scene.expect_on_top((10, 10), (10, 10));
    scene.expect_on_top((69, 49), (10, 10));
    scene.expect_on_top((70, 49), (0, 0));
    scene.expect_on_top((69, 50), (0, 0));
}

pub fn two_that_overlap() {
    let scene = Scene::new();
    let window = scene.window_surface();
    scene.add(&window, [10, 10, 60, 40], Stacked::Above, None);
    scene.add(&window, [30, 20, 60, 40], Stacked::Above, None);
    scene.expect_on_top((40, 30), (30, 20));
    scene.expect_on_top((20, 15), (10, 10));
    scene.expect_on_top((80, 55), (30, 20));
    // Two below the window, where it is not: the one placed last is right below it.
    scene.add(&window, [-50, 10, 60, 40], Stacked::BelowParent, None);
    scene.add(&window, [-40, 20, 60, 40], Stacked::BelowParent, None);
    scene.expect_on_top((-30, 30), (-40, 20));
    scene.expect_on_top((-45, 15), (-50, 10));
    scene.expect_on_top((5, 30), (0, 0));
}

pub fn restacked() {
    let scene = Scene::new();
    let window = scene.window_surface();
    let first = scene.add(&window, [10, 10, 60, 40], Stacked::Above, None);
    let second = scene.add(&window, [30, 20, 60, 40], Stacked::Above, None);
    scene.expect_on_top((40, 30), (30, 20));

    let (moved, sibling) = (first.clone(), second.clone());
    scene.restack(move || moved.role.place_above(&sibling.surface), &[(0, 0), (30, 20), (10, 10)]);
    scene.expect_on_top((40, 30), (10, 10));

    let (moved, sibling) = (first.clone(), second.clone());
    scene.restack(move || moved.role.place_below(&sibling.surface), &[(0, 0), (10, 10), (30, 20)]);
    scene.expect_on_top((40, 30), (30, 20));

    let (moved, parent) = (second.clone(), window.clone());
    scene.restack(move || moved.role.place_below(&parent), &[(30, 20), (0, 0), (10, 10)]);
    scene.expect_on_top((40, 30), (10, 10));
    scene.expect_on_top((80, 55), (0, 0));

    scene.restack(move || second.role.place_above(&window), &[(0, 0), (30, 20), (10, 10)]);
    scene.expect_on_top((80, 55), (30, 20));
    scene.expect_on_top((40, 30), (10, 10));
}

pub fn nested() {
    let scene = Scene::new();
    let window = scene.window_surface();
    let outer = scene.add(&window, [20, 20, 60, 40], Stacked::Above, None);
    // One below and one above the outer one, both above the window.
    scene.add(&outer.surface, [-10, -10, 40, 30], Stacked::BelowParent, None);
    scene.expect_on_top((30, 30), (20, 20));
    scene.expect_on_top((15, 15), (10, 10));
    scene.add(&outer.surface, [5, 5, 40, 30], Stacked::Above, None);
    scene.expect_on_top((30, 30), (25, 25));
    scene.expect_on_top((22, 22), (20, 20));

    // A sibling of the outer one covers all that is in that, and goes below all of it.
    let sibling = scene.add(&window, [2, 2, 100, 80], Stacked::Above, None);
    scene.expect_on_top((30, 30), (2, 2));
    scene.expect_on_top((15, 15), (2, 2));
    let order = [(0, 0), (2, 2), (10, 10), (20, 20), (25, 25)];
    scene.restack(move || sibling.role.place_below(&outer.surface), &order);
    scene.expect_on_top((15, 15), (10, 10));
    scene.expect_on_top((30, 30), (25, 25));
    scene.expect_on_top((90, 70), (2, 2));
}

pub fn input_regions() {
    let scene = Scene::new();
    let window = scene.window_surface();
    // It has a hole, below which is the window.
    scene.add(&window, [10, 10, 60, 40], Stacked::Above, Some((&[[0, 0, 60, 40]], &[[20, 10, 10, 10]])));
    scene.expect_on_top((15, 15), (10, 10));
    scene.expect_pointer((35.0, 25.0), (0, 0));
    // The hole and what is around it have whole pixels: it goes from 30 to 40 in the window.
    scene.expect_pointer((29.75, 25.0), (10, 10));
    scene.expect_pointer((30.0, 25.0), (0, 0));
    scene.expect_pointer((39.75, 25.0), (0, 0));
    scene.expect_pointer((40.0, 25.0), (10, 10));

    // One that takes nothing lets through to what is below it, and what is in it does take it.
    let empty = scene.add(&window, [5, 5, 100, 80], Stacked::Above, Some((&[], &[])));
    scene.expect_pointer((15.0, 15.0), (10, 10));
    scene.expect_pointer((35.0, 25.0), (0, 0));
    scene.add(&empty.surface, [15, 15, 30, 30], Stacked::BelowParent, None);
    scene.expect_pointer((35.0, 25.0), (20, 20));
    scene.expect_pointer((15.0, 15.0), (10, 10));

    // What is below the window gets the pointer through a hole in that.
    scene.add(&window, [100, 40, 60, 40], Stacked::BelowParent, None);
    scene.expect_on_top((150, 60), (0, 0));
    scene.ask(|state, qh| {
        set_region(state, qh, state.surface(), (&[[0, 0, 200, 100]], &[[140, 50, 20, 20]]));
        state.commit();
        state.set_title("renamed");
        state.commit();
    });
    scene.fixture.wait("the region", || scene.fixture.toplevel("renamed").is_some());
    scene.expect_pointer((150.0, 60.0), (100, 40));
    scene.expect_pointer((130.0, 60.0), (0, 0));
}

pub fn popup_with_subsurfaces() {
    let scene = Scene::new();
    // Right below the popup, to see that it comes after all that is in the popup.
    scene.add(&scene.window_surface(), [5, 5, 120, 80], Stacked::Above, None);
    let popup = scene.open_popup(30, 30);
    scene.expect_on_top((40, 40), (30, 30));
    scene.add(&popup, [10, 5, 80, 20], Stacked::BelowParent, None);
    scene.expect_on_top((50, 40), (30, 30));
    scene.expect_on_top((100, 40), (40, 35));
    scene.add(&popup, [20, 10, 20, 20], Stacked::Above, None);
    scene.expect_on_top((55, 45), (50, 40));
    scene.expect_on_top((45, 45), (30, 30));
    scene.expect_on_top((10, 10), (5, 5));
}

/// Such a popup is placed by what its surfaces cover, so a subsurface that sticks out at the top
/// left moves the others.
pub fn popup_without_a_geometry() {
    let scene = Scene::new();
    let popup = scene.open_popup(30, 30);
    scene.add(&popup, [-10, -8, 30, 30], Stacked::BelowParent, None);
    assert_eq!(scene.drawn(), [[0, 0, 200, 100], [30, 30, 30, 30], [40, 38, 60, 40]]);
    scene.expect_on_top((35, 35), (30, 30));
    scene.expect_on_top((45, 45), (40, 38));
    scene.expect_on_top((95, 75), (40, 38));
}
