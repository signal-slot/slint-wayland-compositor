//! Surfaces that are taken out of their window without a commit, as their role or the surface they
//! were in is destroyed: a popup they were in may begin somewhere else, under a pointer that rests,
//! and they give back what they took of the limit on shared memory.

use std::sync::mpsc::channel;

use wayland_client::protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use crate::client::PointerEvent::{Button, Enter, Motion};
use crate::client::{Client, PointerEvent, State};
use crate::{drag_with_icon, Fixture, Toplevel, BLUE, BTN_LEFT, RED};

/// What of a subsurface is destroyed. The rest is kept, and nothing is committed.
#[derive(Clone, Copy, Debug)]
enum Gone {
    Role,
    Surface,
}

type Subsurface = (WlSurface, WlSubsurface);

impl Gone {
    fn destroy(self, client: &Client, (surface, role): &Subsurface) {
        let (surface, role) = (surface.clone(), role.clone());
        client.run(move |_, _| match self {
            Gone::Role => role.destroy(),
            Gone::Surface => surface.destroy(),
        });
    }
}

/// Puts a square into the window, a popup or another subsurface, and commits that and the window.
fn add_subsurface(
    fixture: &Fixture,
    client: &Client,
    position: (i32, i32),
    length: i32,
    parent: impl FnOnce(&State) -> WlSurface + Send + 'static,
) -> Subsurface {
    let (sender, receiver) = channel();
    client.run(move |state, qh| {
        let parent = parent(state);
        let (surface, role) = state.subsurface_in(qh, &parent, position);
        state.paint_on(qh, &surface, (length, length), |_, _| BLUE);
        parent.commit();
        state.commit();
        sender.send((surface, role)).unwrap();
    });
    // The client may need the compositor before it gets to this.
    fixture.settle();
    receiver.try_recv().expect("the client to be done")
}

fn views(fixture: &Fixture, title: &str) -> Vec<(f32, f32)> {
    fixture.toplevel(title).unwrap().views.iter().map(|view| (view.x, view.y)).collect()
}

/// A window of 60x60 with a popup of 40x40 at 10,10, which has no window geometry. A subsurface in it
/// is at -5,-8, so the surface of the popup is shown at 15,18.
struct Popup {
    client: Client,
    toplevel: Toplevel,
    subsurface: Subsurface,
}

const BEFORE: [(f32, f32); 3] = [(0.0, 0.0), (15.0, 18.0), (10.0, 10.0)];
const AFTER: [(f32, f32); 2] = [(0.0, 0.0), (10.0, 10.0)];

impl Popup {
    fn new(fixture: &Fixture, title: &'static str, grab: bool) -> Self {
        let (client, toplevel) = fixture.client_with_window(title, 60, 60, RED);
        if grab {
            fixture.compositor.pointer_motion(toplevel.id, 5.0, 5.0);
            fixture.compositor.pointer_button(BTN_LEFT, true);
            fixture.compositor.pointer_button(BTN_LEFT, false);
            fixture.settle();
        }
        client.run(move |state, qh| {
            state.grab_popups = grab;
            state.open_popup(qh, 10, 10, 40, 40, BLUE);
        });
        fixture.wait_for_toplevel(title, |t| t.views.len() == 2);
        let subsurface = Self::add_corner(fixture, &client);
        assert_eq!(views(fixture, title), BEFORE);
        Self { client, toplevel, subsurface }
    }

    fn add_corner(fixture: &Fixture, client: &Client) -> Subsurface {
        add_subsurface(fixture, client, (-5, -8), 10, |state| state.popup_surface().clone())
    }

    /// What the client was told about the pointer since the last time.
    fn told(&self, fixture: &Fixture) -> Vec<PointerEvent> {
        fixture.settle();
        std::mem::take(&mut self.client.log.lock().unwrap().pointer)
    }
}

/// The window itself stays as large as it is.
fn popup_moves(grab: bool) {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let popup = Popup::new(&fixture, "one", grab);
        popup.told(&fixture);
        fixture.compositor.pointer_motion(popup.toplevel.id, 40.0, 40.0);
        assert_eq!(popup.told(&fixture).last(), Some(&Enter(25.0, 22.0)));

        gone.destroy(&popup.client, &popup.subsurface);
        fixture.wait("the popup to move", || views(&fixture, "one") == AFTER);
        assert_eq!(popup.told(&fixture), [Motion(30.0, 30.0)], "{gone:?}");
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.compositor.pointer_button(BTN_LEFT, false);
        assert_eq!(popup.told(&fixture), [Button(BTN_LEFT, true), Button(BTN_LEFT, false)], "{gone:?}");
        assert_eq!(popup.client.log(|log| log.popups_done), 0);
    }
}

pub fn popup_moves_under_the_pointer() {
    popup_moves(false);
}

pub fn menu_moves_under_the_pointer() {
    popup_moves(true);
}

/// A client that does this whenever it is told would be told forever.
pub fn popup_moves_too_often() {
    let fixture = Fixture::new();
    let mut popup = Popup::new(&fixture, "one", false);
    fixture.compositor.pointer_motion(popup.toplevel.id, 40.0, 40.0);
    assert_eq!(popup.told(&fixture), [Enter(25.0, 22.0)]);
    let mut told = Vec::new();
    for _ in 0..4 {
        Gone::Surface.destroy(&popup.client, &popup.subsurface);
        told.extend(popup.told(&fixture));
        popup.subsurface = Popup::add_corner(&fixture, &popup.client);
        told.extend(popup.told(&fixture));
    }
    assert_eq!(told, [Motion(30.0, 30.0), Motion(25.0, 22.0), Motion(30.0, 30.0)]);
    // A click comes where the pointer is all the same.
    fixture.compositor.pointer_button(BTN_LEFT, true);
    assert_eq!(popup.told(&fixture), [Motion(25.0, 22.0), Button(BTN_LEFT, true)]);
}

/// The client is told nothing when nothing under the pointer is different.
pub fn nothing_moves_under_the_pointer() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (client, one) = fixture.client_with_window("one", 60, 60, RED);
        let subsurface = add_subsurface(&fixture, &client, (10, 10), 10, |state| state.surface().clone());
        fixture.compositor.pointer_motion(one.id, 40.0, 40.0);
        fixture.settle();
        gone.destroy(&client, &subsurface);
        fixture.wait("the subsurface to go", || views(&fixture, "one").len() == 1);
        fixture.settle();
        assert_eq!(client.log(|log| log.pointer.clone()), [Enter(40.0, 40.0)], "{gone:?}");
    }
}

/// The target of a drag is told of another place on the same surface only before the drop.
pub fn popup_moves_under_a_drag() {
    let fixture = Fixture::new();
    let (source, one) = fixture.client_with_window("one", 60, 60, RED);
    let popup = Popup::new(&fixture, "two", false);
    fixture.compositor.set_item_position(one.id, 0.0, 0.0);
    fixture.compositor.set_item_position(popup.toplevel.id, 300.0, 0.0);
    drag_with_icon(&fixture, &source, &one);
    fixture.compositor.pointer_motion(one.id, 340.0, 40.0);
    let told = || popup.client.log(|log| log.drag.clone());
    fixture.wait("the drag over the popup", || !told().is_empty());
    fixture.settle();
    assert_eq!(told(), ["enter 25 22"]);

    Gone::Surface.destroy(&popup.client, &popup.subsurface);
    fixture.wait("the popup to move", || views(&fixture, "two") == AFTER);
    fixture.settle();
    assert_eq!(told(), ["enter 25 22"]);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    fixture.settle();
    assert_eq!(told(), ["enter 25 22", "motion 30 30", "drop", "leave"]);
}

/// There is room for the window and one subsurface of this size.
const LARGE: i32 = 240;
const LIMIT: usize = 300_000;

/// A window of 60x60 next to which one large subsurface has room.
fn window_with_limit() -> (Fixture, Client) {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 60, 60, RED);
    fixture.compositor.set_shm_memory_limit(LIMIT);
    (fixture, client)
}

fn add_large(fixture: &Fixture, client: &Client) -> Subsurface {
    add_subsurface(fixture, client, (0, 0), LARGE, |state| state.surface().clone())
}

/// The color of the large view on top of the window, if that is all there is.
fn color_on_top(fixture: &Fixture) -> Option<u32> {
    let toplevel = fixture.toplevel("one")?;
    let [_, view] = &toplevel.views[..] else { return None };
    let pixels = view.image.to_rgba8_premultiplied()?;
    let pixel = pixels.as_slice()[0];
    (view.width == LARGE as f32).then(|| u32::from_be_bytes([pixel.a, pixel.r, pixel.g, pixel.b]))
}

pub fn role_gives_its_memory_back() {
    let (fixture, client) = window_with_limit();
    let one = add_large(&fixture, &client);
    assert_eq!(color_on_top(&fixture), Some(BLUE));
    Gone::Role.destroy(&client, &one);
    fixture.wait("the subsurface to go", || views(&fixture, "one").len() == 1);
    // What it shows from now on is never applied, and takes nothing either.
    client.run(move |state, qh| state.paint_on(qh, &one.0, (LARGE, LARGE), |_, _| RED));
    let _two = add_large(&fixture, &client);
    assert_eq!(color_on_top(&fixture), Some(BLUE));
    assert!(fixture.refusals.borrow().is_empty());
}

/// One that was refused meanwhile is shown at once.
pub fn role_makes_room_for_what_was_refused() {
    let (fixture, client) = window_with_limit();
    let one = add_large(&fixture, &client);
    let _two = add_large(&fixture, &client);
    assert_eq!((views(&fixture, "one").len(), fixture.refusals.borrow().len()), (2, 1));
    let stays = one.0.clone();
    Gone::Role.destroy(&client, &one);
    // Nobody needs this for the other one to be shown.
    client.run(move |_, _| {
        stays.attach(None, 0, 0);
        stays.commit();
    });
    fixture.settle();
    assert_eq!(color_on_top(&fixture), Some(BLUE));
}

/// The surface it is in is destroyed. A desynchronized one can still have its commits applied.
pub fn nested_gives_its_memory_back() {
    for desync in [false, true] {
        let (fixture, client) = window_with_limit();
        let outer = add_subsurface(&fixture, &client, (0, 0), 10, |state| state.surface().clone());
        let parent = outer.0.clone();
        let (inner, role) = add_subsurface(&fixture, &client, (0, 0), LARGE, move |_| parent);
        assert_eq!(views(&fixture, "one").len(), 3);
        if desync {
            client.run(move |_, _| role.set_desync());
        }
        Gone::Surface.destroy(&client, &outer);
        fixture.wait("both to go", || views(&fixture, "one").len() == 1);
        client.run(move |state, qh| state.paint_on(qh, &inner, (LARGE, LARGE), |_, _| RED));
        fixture.settle();
        let _other = add_large(&fixture, &client);
        assert_eq!(color_on_top(&fixture), Some(BLUE), "desync: {desync}");
        assert!(fixture.refusals.borrow().is_empty(), "desync: {desync}");
    }
}

/// A surface that gets a parent again shows what it did before, without another buffer, or what its
/// client has drawn meanwhile.
pub fn shown_again_with_a_new_role() {
    for drawn in [None, Some(RED)] {
        let (fixture, client) = window_with_limit();
        let one = add_large(&fixture, &client);
        Gone::Role.destroy(&client, &one);
        fixture.wait("the subsurface to go", || views(&fixture, "one").len() == 1);
        let surface = one.0.clone();
        client.run(move |state, qh| {
            if let Some(color) = drawn {
                state.paint_on(qh, &surface, (LARGE, LARGE), move |_, _| color);
            }
        });
        fixture.settle();
        assert_eq!(views(&fixture, "one").len(), 1);
        client.run(move |state, qh| {
            state.make_subsurface(qh, &one.0, state.surface());
            state.commit();
        });
        let expected = drawn.unwrap_or(BLUE);
        fixture.wait("the subsurface to be back", || color_on_top(&fixture) == Some(expected));
        assert!(fixture.refusals.borrow().is_empty());
    }
}
