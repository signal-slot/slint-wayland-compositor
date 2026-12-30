//! Surfaces that are taken out of their window without a commit, as their role or the surface they
//! were in is destroyed: a popup they were in may begin somewhere else, under a pointer that rests,
//! and they give back what they took of the limit on shared memory. What gets a parent, for the first
//! time or again, is shown once a commit of that is applied.

use std::sync::mpsc::channel;

use wayland_client::protocol::{wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface};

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

/// What the UI knows of the window: its size, its input area, and where its views are.
#[derive(Debug, PartialEq)]
struct Told {
    size: (f32, f32),
    input: (f32, f32, f32, f32),
    views: Vec<(f32, f32)>,
}

/// The input area begins with the window.
fn told_of(fixture: &Fixture, size: (f32, f32), views: &[(f32, f32)]) -> bool {
    let toplevel = fixture.toplevel("one").unwrap();
    let Toplevel { width, height, input_x, input_y, input_width, input_height, .. } = toplevel;
    let told = Told {
        size: (width, height),
        input: (input_x, input_y, input_width, input_height),
        views: toplevel.views.iter().map(|view| (view.x, view.y)).collect(),
    };
    told == Told { size, input: (0.0, 0.0, size.0, size.1), views: views.to_vec() }
}

fn assert_told(fixture: &Fixture, size: (f32, f32), views: &[(f32, f32)], when: &str) {
    fixture.settle();
    assert!(told_of(fixture, size, views), "{when}: {:?}", fixture.toplevel("one").unwrap());
}

/// A subsurface that reaches out of its window has content before the window has committed that it is
/// there. It commits nothing itself when the window does.
pub fn new_one_is_shown_with_a_commit_of_its_parent() {
    let (fixture, client) = window_with_limit();
    let id = fixture.toplevel("one").unwrap().id;
    fixture.compositor.pointer_motion(id, 55.0, 55.0);
    client.run(move |state, qh| {
        let (surface, role) = state.subsurface_in(qh, state.surface(), (50, 50));
        role.set_desync();
        state.paint_on(qh, &surface, (LARGE, LARGE), |_, _| BLUE);
    });
    assert_told(&fixture, (60.0, 60.0), &[(0.0, 0.0)], "before the commit");
    assert_eq!(client.log(|log| log.pointer.clone()), [Enter(55.0, 55.0)]);
    // Nor does it take anything of the limit: there is room for one of them only.
    let other = add_subsurface_of_popup(&fixture, &client);
    assert!(fixture.refusals.borrow().is_empty());
    Gone::Surface.destroy(&client, &other);
    client.run(|state, _| state.close_popup());
    fixture.wait("the popup to go", || views(&fixture, "one").len() == 1);

    client.run(|state, _| state.commit());
    assert_told(&fixture, (290.0, 290.0), &[(0.0, 0.0), (50.0, 50.0)], "after the commit");
    assert_eq!(client.log(|log| log.pointer.last().cloned()), Some(Enter(5.0, 5.0)));
    assert!(fixture.refusals.borrow().is_empty());
}

/// A surface without a role can have content, which counts towards the limit, and subsurfaces with
/// theirs. Once it is a subsurface itself, all of that waits for the commit of its parent, a window or
/// a popup.
pub fn content_from_before_the_role_waits_for_the_parent() {
    for (in_popup, nested) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("in a popup: {in_popup}, nested: {nested}");
        let (fixture, client) = window_with_limit();
        if in_popup {
            // Without a window geometry it is as large as what is in it.
            client.run(|state, qh| state.open_popup(qh, 10, 10, 20, 20, BLUE));
            fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
        }
        let (sender, receiver) = channel();
        client.run(move |state, qh| {
            let outer = state.compositor().create_surface(qh, ());
            if nested {
                let (inner, _) = state.subsurface_in(qh, &outer, (0, 0));
                state.paint_on(qh, &inner, (LARGE, LARGE), |_, _| BLUE);
                state.inhibit_idle_from(qh, &inner);
            } else {
                state.inhibit_idle_from(qh, &outer);
            }
            let length = if nested { 10 } else { LARGE };
            state.paint_on(qh, &outer, (length, length), |_, _| BLUE);
            sender.send(outer).unwrap();
        });
        fixture.settle();
        let surface = receiver.try_recv().unwrap();
        let (sender, receiver) = channel();
        client.run(move |state, qh| {
            let parent = if in_popup { state.popup_surface() } else { state.surface() }.clone();
            let subcompositor = state.bind_again::<WlSubcompositor>(qh, 1);
            subcompositor.get_subsurface(&surface, &parent, qh, ()).set_position(50, 50);
            // Something the UI is told without a commit.
            state.toplevel().set_title("one".into());
            sender.send(parent).unwrap();
        });
        fixture.settle();
        let parent = receiver.try_recv().unwrap();
        let mut views = vec![(0.0, 0.0)];
        views.extend(in_popup.then_some((10.0, 10.0)));
        assert_told(&fixture, (60.0, 60.0), &views, &case);
        assert!(!fixture.compositor.idle_inhibited(), "{case}");

        // There is room for one large surface only.
        let (sender, receiver) = channel();
        client.run(move |state, qh| {
            let (around, _) = state.subsurface_in(qh, state.surface(), (0, 0));
            state.paint_on(qh, &around, (LARGE, LARGE), |_, _| RED);
            sender.send(around).unwrap();
            if in_popup {
                state.commit();
            }
        });
        fixture.settle();
        assert!(fixture.refusals.borrow().is_empty(), "{case}");
        let other = receiver.try_recv().unwrap();
        client.run(move |_, _| other.destroy());
        assert_told(&fixture, (60.0, 60.0), &views, &case);

        client.run(move |_, _| parent.commit());
        let origin = if in_popup { 60.0 } else { 50.0 };
        views.extend(vec![(origin, origin); if nested { 2 } else { 1 }]);
        fixture.wait(&case, || self::views(&fixture, "one") == views);
        let end = origin + LARGE as f32;
        let Toplevel { input_x, input_y, input_width, input_height, .. } = fixture.toplevel("one").unwrap();
        assert_eq!((input_x, input_y, input_width, input_height), (0.0, 0.0, end, end), "{case}");
        assert!(fixture.compositor.idle_inhibited(), "{case}");
        assert!(fixture.refusals.borrow().is_empty(), "{case}");
    }
}

/// A popup with a large subsurface, which only the popup commits.
fn add_subsurface_of_popup(fixture: &Fixture, client: &Client) -> Subsurface {
    client.run(|state, qh| state.open_popup(qh, 0, 0, 10, 10, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    let (sender, receiver) = channel();
    client.run(move |state, qh| {
        let parent = state.popup_surface().clone();
        let (surface, role) = state.subsurface_in(qh, &parent, (0, 0));
        state.paint_on(qh, &surface, (LARGE, LARGE), |_, _| BLUE);
        parent.commit();
        sender.send((surface, role)).unwrap();
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    receiver.try_recv().expect("the client to be done")
}

/// Has a surface that has lost its role become a subsurface at 9,9.
fn move_into(client: &Client, surface: &WlSurface, parent: &WlSurface) {
    let (surface, parent) = (surface.clone(), parent.clone());
    client.run(move |state, qh| {
        let subcompositor = state.bind_again::<WlSubcompositor>(qh, 1);
        subcompositor.get_subsurface(&surface, &parent, qh, ()).set_position(9, 9);
    });
}

/// What it shows is in its new parent only once the window has committed, as that parent is
/// synchronized. Until then other things change in the window.
pub fn single_pixel_moves_with_the_commit_of_its_new_parent() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 60, 60, RED);
    let parent = add_subsurface(&fixture, &client, (20, 20), 10, |state| state.surface().clone());
    let (sender, receiver) = channel();
    client.run(move |state, qh| {
        let (surface, role) = state.subsurface_in(qh, state.surface(), (5, 6));
        surface.attach(Some(&state.single_pixel_buffer(qh, BLUE)), 0, 0);
        surface.commit();
        state.commit();
        sender.send((surface, role)).unwrap();
    });
    let size = (60.0, 60.0);
    assert_told(&fixture, size, &[(0.0, 0.0), (20.0, 20.0), (5.0, 6.0)], "at first");
    let single = receiver.try_recv().unwrap();

    Gone::Role.destroy(&client, &single);
    move_into(&client, &single.0, &parent.0);
    let commits = parent.0.clone();
    client.run(move |_, _| commits.commit());
    client.run(|state, qh| state.open_popup(qh, 1, 2, 10, 10, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.iter().any(|view| view.popup));
    assert_told(&fixture, size, &[(0.0, 0.0), (20.0, 20.0), (1.0, 2.0)], "before the window commits");
    client.run(|state, _| state.commit());
    assert_told(&fixture, size, &[(0.0, 0.0), (20.0, 20.0), (29.0, 29.0), (1.0, 2.0)], "after it has");
}

/// The surface in between is desynchronized, so its commit is needed, and that of the window is not.
/// It is as good if the new parent becomes desynchronized, which applies its commit.
pub fn nested_moves_with_the_commit_of_its_new_parent() {
    for desync in [false, true] {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 60, 60, RED);
        let outer = add_subsurface(&fixture, &client, (10, 10), 10, |state| state.surface().clone());
        let around = outer.0.clone();
        let inner = add_subsurface(&fixture, &client, (10, 10), 10, move |_| around);
        let role = outer.1.clone();
        client.run(move |_, _| role.set_desync());
        let moved = add_subsurface(&fixture, &client, (0, 0), 50, |state| state.surface().clone());
        let size = (60.0, 60.0);
        assert_told(&fixture, size, &[(0.0, 0.0), (10.0, 10.0), (20.0, 20.0), (0.0, 0.0)], "at first");

        Gone::Role.destroy(&client, &moved);
        move_into(&client, &moved.0, &inner.0);
        let commits = inner.0.clone();
        client.run(move |state, _| {
            commits.commit();
            state.commit();
        });
        assert_told(&fixture, size, &[(0.0, 0.0), (10.0, 10.0), (20.0, 20.0)], "before the outer one commits");
        client.run(move |_, _| if desync { inner.1.set_desync() } else { outer.0.commit() });
        let views = [(0.0, 0.0), (10.0, 10.0), (20.0, 20.0), (29.0, 29.0)];
        assert_told(&fixture, (79.0, 79.0), &views, "after it has");
    }
}

/// A commit that waits knows the surface as a subsurface at another place, which it is not anymore.
pub fn made_anew_waits_for_another_commit_of_its_parent() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 60, 60, RED);
    let parent = add_subsurface(&fixture, &client, (20, 20), 10, |state| state.surface().clone());
    let around = parent.0.clone();
    let moved = add_subsurface(&fixture, &client, (1, 1), 5, move |_| around);
    let size = (60.0, 60.0);
    assert_told(&fixture, size, &[(0.0, 0.0), (20.0, 20.0), (21.0, 21.0)], "at first");
    let commits = parent.0.clone();
    client.run(move |_, _| commits.commit());
    Gone::Role.destroy(&client, &moved);
    move_into(&client, &moved.0, &parent.0);
    client.run(|state, _| state.commit());
    assert_told(&fixture, size, &[(0.0, 0.0), (20.0, 20.0)], "after the old commit");
    client.run(move |state, _| {
        parent.0.commit();
        state.commit();
    });
    assert_told(&fixture, size, &[(0.0, 0.0), (20.0, 20.0), (29.0, 29.0)], "after the new one");
}
