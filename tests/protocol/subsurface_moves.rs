//! When subsurfaces move and go away. Their position is state of the parent, that they are
//! destroyed counts at once.

use wayland_client::protocol::{wl_subcompositor::WlSubcompositor, wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;

use crate::client::{Client, PointerEvent, State};
use crate::{Fixture, BLUE, RED};

/// Shows a few pixels in a surface.
fn paint(state: &State, qh: &QueueHandle<State>, surface: &WlSurface) {
    surface.attach(Some(&state.small_buffer(qh, &state.pool(qh))), 0, 0);
    surface.commit();
}

/// A window with a subsurface at (10, 10).
fn window_with_subsurface(fixture: &Fixture, desync: bool) -> (Client, WlSurface, WlSubsurface) {
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let (surface, subsurface) = state.empty_subsurface(qh);
        if desync {
            subsurface.set_desync();
        }
        subsurface.set_position(10, 10);
        paint(state, qh, &surface);
        state.commit();
        sender.send((surface, subsurface)).unwrap();
    });
    wait_for_views(fixture, &[(0.0, 0.0), (10.0, 10.0)]);
    let (surface, subsurface) = receiver.recv().unwrap();
    (client, surface, subsurface)
}

fn views(fixture: &Fixture) -> Vec<(f32, f32)> {
    fixture.toplevel("one").map(|t| t.views.iter().map(|view| (view.x, view.y)).collect()).unwrap_or_default()
}

fn wait_for_views(fixture: &Fixture, expected: &[(f32, f32)]) {
    fixture.wait(&format!("views at {expected:?}"), || views(fixture) == expected);
}

pub fn desynchronized_with_a_commit_of_the_parent() {
    let fixture = Fixture::new();
    let (client, _, subsurface) = window_with_subsurface(&fixture, true);

    client.run(move |_, _| subsurface.set_position(30, 20));
    fixture.settle();
    assert_eq!(views(&fixture), [(0.0, 0.0), (10.0, 10.0)], "moved before the parent committed");

    client.run(|state, _| state.commit());
    wait_for_views(&fixture, &[(0.0, 0.0), (30.0, 20.0)]);
}

/// The parent does not have to be the window.
pub fn desynchronized_with_a_commit_of_an_outer_subsurface() {
    let fixture = Fixture::new();
    let (client, outer, _) = window_with_subsurface(&fixture, true);

    let parent = outer.clone();
    client.run(move |state, qh| {
        let surface = state.compositor().create_surface(qh, ());
        let subsurface = state.bind_again::<WlSubcompositor>(qh, 1).get_subsurface(&surface, &parent, qh, ());
        subsurface.set_desync();
        paint(state, qh, &surface);
        subsurface.set_position(5, 5);
        parent.commit();
    });
    wait_for_views(&fixture, &[(0.0, 0.0), (10.0, 10.0), (15.0, 15.0)]);
}

pub fn synchronized_only_with_a_commit_of_the_parent() {
    let fixture = Fixture::new();
    let (client, surface, subsurface) = window_with_subsurface(&fixture, false);

    client.run(move |_, _| {
        subsurface.set_position(30, 20);
        surface.commit();
    });
    fixture.settle();
    assert_eq!(views(&fixture), [(0.0, 0.0), (10.0, 10.0)], "moved before the parent committed");

    client.run(|state, _| state.commit());
    wait_for_views(&fixture, &[(0.0, 0.0), (30.0, 20.0)]);
}

/// In a synchronized subsurface, one that is set to be desynchronized is synchronized as well:
/// the commit of its parent waits for that of the window, and so does its position.
pub fn nested_in_a_synchronized_one_only_with_the_window() {
    let fixture = Fixture::new();
    let (client, outer, _) = window_with_subsurface(&fixture, false);

    let (sender, receiver) = std::sync::mpsc::channel();
    let parent = outer.clone();
    client.run(move |state, qh| {
        let surface = state.compositor().create_surface(qh, ());
        let subsurface = state.bind_again::<WlSubcompositor>(qh, 1).get_subsurface(&surface, &parent, qh, ());
        subsurface.set_desync();
        paint(state, qh, &surface);
        parent.commit();
        state.commit();
        sender.send(subsurface).unwrap();
    });
    wait_for_views(&fixture, &[(0.0, 0.0), (10.0, 10.0), (10.0, 10.0)]);

    let subsurface = receiver.recv().unwrap();
    client.run(move |_, _| {
        subsurface.set_position(5, 5);
        outer.commit();
    });
    fixture.settle();
    assert_eq!(views(&fixture), [(0.0, 0.0), (10.0, 10.0), (10.0, 10.0)], "moved before the window committed");

    client.run(|state, _| state.commit());
    wait_for_views(&fixture, &[(0.0, 0.0), (10.0, 10.0), (15.0, 15.0)]);
}

/// A window that has set no window geometry is as large as all of its surfaces, also when one of
/// them is shown, changes or goes without a commit of the window.
pub fn window_follows_a_desynchronized_one() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let (surface, subsurface) = state.empty_subsurface(qh);
        subsurface.set_desync();
        subsurface.set_position(-30, -20);
        state.commit();
        sender.send((surface, subsurface)).unwrap();
    });
    // The client may need the compositor before it gets to this.
    fixture.settle();
    let (surface, subsurface) = receiver.recv().unwrap();
    let wait_for = |size: (f32, f32), expected: &[(f32, f32)]| {
        fixture.wait(&format!("a size of {size:?} and views at {expected:?}"), || {
            let toplevel = fixture.toplevel("one").unwrap();
            (toplevel.width, toplevel.height) == size && views(&fixture) == expected
        });
    };
    wait_for((200.0, 100.0), &[(0.0, 0.0)]);

    let shown = surface.clone();
    client.run(move |state, qh| paint(state, qh, &shown));
    wait_for((230.0, 120.0), &[(30.0, 20.0), (0.0, 0.0)]);

    let hidden = surface.clone();
    client.run(move |_, _| {
        hidden.attach(None, 0, 0);
        hidden.commit();
    });
    wait_for((200.0, 100.0), &[(0.0, 0.0)]);

    // What waited for the window is applied when the subsurface becomes desynchronized. The
    // position it is told meanwhile still waits.
    client.run(move |state, qh| {
        subsurface.set_sync();
        paint(state, qh, &surface);
        subsurface.set_position(-50, -40);
        subsurface.set_desync();
    });
    wait_for((230.0, 120.0), &[(30.0, 20.0), (0.0, 0.0)]);
}

/// The surface stays, only its role as a subsurface goes, and nothing is committed.
pub fn destroyed_leaves_at_once() {
    for desync in [true, false] {
        let fixture = Fixture::new();
        let (client, _surface, subsurface) = window_with_subsurface(&fixture, desync);
        client.run(move |_, _| subsurface.destroy());
        wait_for_views(&fixture, &[(0.0, 0.0)]);
    }
}

/// What of a subsurface is destroyed. The rest is kept, and nothing is committed.
#[derive(Clone, Copy, Debug)]
enum Gone {
    Role,
    Surface,
}

impl Gone {
    fn destroy(self, client: &Client, (surface, subsurface): &(WlSurface, WlSubsurface)) {
        let (surface, subsurface) = (surface.clone(), subsurface.clone());
        client.run(move |_, _| match self {
            Gone::Role => subsurface.destroy(),
            Gone::Surface => surface.destroy(),
        });
    }
}

/// Puts a subsurface of 60x50 into the window, a popup or another subsurface, and commits that.
fn add_subsurface(
    fixture: &Fixture,
    client: &Client,
    position: (i32, i32),
    parent: impl FnOnce(&State) -> WlSurface + Send + 'static,
) -> (WlSurface, WlSubsurface) {
    let (sender, receiver) = std::sync::mpsc::channel();
    client.run(move |state, qh| {
        let parent = parent(state);
        let (surface, subsurface) = state.subsurface_in(qh, &parent, position);
        state.paint_on(qh, &surface, (60, 50), |_, _| BLUE);
        parent.commit();
        sender.send((surface, subsurface)).unwrap();
    });
    // The client may need the compositor before it gets to this.
    fixture.settle();
    receiver.recv().unwrap()
}

/// Waits until the UI is told this size, this input area and views at these positions.
fn wait_for_window(fixture: &Fixture, size: (f32, f32), input: (f32, f32, f32, f32), expected: &[(f32, f32)]) {
    fixture.wait(&format!("a size of {size:?}, input in {input:?} and views at {expected:?}"), || {
        let t = fixture.toplevel("one").unwrap();
        (t.width, t.height) == size
            && (t.input_x, t.input_y, t.input_width, t.input_height) == input
            && views(fixture) == expected
    });
}

/// Without a window geometry, the window is as large as its surfaces: it shrinks when one that
/// reaches outside goes, and what is left moves back when that was at the left or top.
fn window_shrinks_without(gone: Gone) {
    for (position, size, before) in [
        ((180, 80), (240.0, 130.0), [(0.0, 0.0), (180.0, 80.0)]),
        ((-30, -20), (230.0, 120.0), [(30.0, 20.0), (0.0, 0.0)]),
    ] {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let subsurface = add_subsurface(&fixture, &client, position, |state| state.surface().clone());
        wait_for_window(&fixture, size, (0.0, 0.0, size.0, size.1), &before);

        gone.destroy(&client, &subsurface);
        wait_for_window(&fixture, (200.0, 100.0), (0.0, 0.0, 200.0, 100.0), &[(0.0, 0.0)]);
    }
}

pub fn window_shrinks_without_a_role() {
    window_shrinks_without(Gone::Role);
}

pub fn window_shrinks_without_a_surface() {
    window_shrinks_without(Gone::Surface);
}

/// Only the inner one reaches outside, and it goes with the one it is in.
pub fn window_shrinks_without_nested_ones() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let outer = add_subsurface(&fixture, &client, (10, 10), |state| state.surface().clone());
        let parent = outer.0.clone();
        let _inner = add_subsurface(&fixture, &client, (-40, -30), move |_| parent);
        client.run(|state, _| state.commit());
        let before = [(30.0, 20.0), (40.0, 30.0), (0.0, 0.0)];
        wait_for_window(&fixture, (230.0, 120.0), (0.0, 0.0, 230.0, 120.0), &before);

        gone.destroy(&client, &outer);
        wait_for_window(&fixture, (200.0, 100.0), (0.0, 0.0, 200.0, 100.0), &[(0.0, 0.0)]);
    }
}

/// Where a popup begins is worked out whenever it is needed, not kept like the size of a window.
pub fn popup_moves_back_without_one() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        client.run(|state, qh| state.open_popup(qh, 170, 70, 80, 60, BLUE));
        let all = (0.0, 0.0, 250.0, 130.0);
        wait_for_window(&fixture, (200.0, 100.0), all, &[(0.0, 0.0), (170.0, 70.0)]);
        let subsurface = add_subsurface(&fixture, &client, (-30, -20), |state| state.popup_surface().clone());
        let before = [(0.0, 0.0), (200.0, 90.0), (170.0, 70.0)];
        wait_for_window(&fixture, (200.0, 100.0), (0.0, 0.0, 280.0, 150.0), &before);

        gone.destroy(&client, &subsurface);
        wait_for_window(&fixture, (200.0, 100.0), all, &[(0.0, 0.0), (170.0, 70.0)]);
    }
}

/// The client has made its window smaller by itself, so it is not asked for the size from before
/// when another window is activated.
pub fn smaller_window_is_asked_for() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (_other, two) = fixture.client_with_window("two", 50, 50, BLUE);
        let (client, one) = fixture.client_with_window("one", 200, 100, RED);
        fixture.compositor.activate(one.id);
        let subsurface = add_subsurface(&fixture, &client, (180, 80), |state| state.surface().clone());
        fixture.wait_for_toplevel("one", |t| t.width == 240.0);
        client.run(|state, _| state.follow_size = false);
        fixture.settle();
        let asked = || client.log(|log| log.configures.last().map(|(width, height, _)| (*width, *height)).unwrap());
        fixture.compositor.resize(one.id, 250.0, 140.0);
        fixture.wait("the configure", || asked() == (250, 140));
        // The answer: it stays as large as it is.
        client.run(|state, _| state.commit());
        fixture.settle();

        gone.destroy(&client, &subsurface);
        fixture.settle();
        client.run(|state, _| state.commit());
        fixture.settle();
        fixture.compositor.activate(two.id);
        fixture.wait("the size it has now", || asked() == (200, 100));
    }
}

/// The pointer rests on the window, which begins somewhere else once the subsurface is gone.
pub fn pointer_follows_the_smaller_window() {
    for gone in [Gone::Role, Gone::Surface] {
        let fixture = Fixture::new();
        let (client, one) = fixture.client_with_window("one", 200, 100, RED);
        let subsurface = add_subsurface(&fixture, &client, (-30, -20), |state| state.surface().clone());
        fixture.wait_for_toplevel("one", |t| t.width == 230.0);
        fixture.compositor.pointer_motion(one.id, 100.0, 90.0);
        fixture.wait("the pointer", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Enter(70.0, 70.0))));

        gone.destroy(&client, &subsurface);
        fixture.wait("the new position", || {
            client.log(|log| log.pointer.last() == Some(&PointerEvent::Motion(100.0, 90.0)))
        });
    }
}

/// A window of 200x100 with subsurfaces of 60x50 at the given places in one of its surfaces, or in
/// itself, which overlap where the pointer rests: at 40,30.
struct Stack {
    fixture: Fixture,
    client: Client,
    parent: WlSurface,
    subsurfaces: Vec<(WlSurface, WlSubsurface)>,
    is_nested: bool,
}

impl Stack {
    fn new(places: &[(i32, i32)], desync: bool) -> Self {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let (sender, receiver) = std::sync::mpsc::channel();
        client.run(move |state, _| sender.send(state.surface().clone()).unwrap());
        fixture.settle();
        let parent = receiver.recv().unwrap();
        Self::fill(fixture, client, parent, places, desync, false)
    }

    /// The same in a synchronized subsurface that covers the window.
    fn nested(places: &[(i32, i32)]) -> Self {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let (outer, _) = add_subsurface(&fixture, &client, (0, 0), |state| state.surface().clone());
        let shown = outer.clone();
        client.run(move |state, qh| state.paint_on(qh, &shown, (200, 100), |_, _| RED));
        Self::fill(fixture, client, outer, places, false, true)
    }

    fn fill(
        fixture: Fixture,
        client: Client,
        parent: WlSurface,
        places: &[(i32, i32)],
        desync: bool,
        is_nested: bool,
    ) -> Self {
        let add = |place: &(i32, i32)| {
            let parent = parent.clone();
            add_subsurface(&fixture, &client, *place, move |_| parent)
        };
        let subsurfaces: Vec<_> = places.iter().map(add).collect();
        let roles: Vec<_> = subsurfaces.iter().map(|(_, role)| role.clone()).collect();
        client.run(move |state, _| {
            roles.iter().filter(|_| desync).for_each(|role| role.set_desync());
            state.commit();
        });
        let stack = Self { fixture, client, parent, subsurfaces, is_nested };
        stack.wait_for(places);
        let id = stack.fixture.toplevel("one").unwrap().id;
        stack.fixture.compositor.pointer_motion(id, 40.0, 30.0);
        let (x, y) = *places.last().unwrap();
        assert_eq!(stack.told(), [PointerEvent::Enter((40 - x).into(), (30 - y).into())]);
        stack
    }

    /// Where the parent and its subsurfaces are, from the bottom to the top.
    fn order(&self) -> Vec<(i32, i32)> {
        let order = views(&self.fixture).into_iter().map(|(x, y)| (x as i32, y as i32));
        // The window is below the parent if that is another surface.
        order.skip(usize::from(self.is_nested)).collect()
    }

    /// Waits for these subsurfaces above their parent.
    fn wait_for(&self, above: &[(i32, i32)]) {
        self.wait_for_all(&[&[(0, 0)], above].concat());
    }

    fn wait_for_all(&self, order: &[(i32, i32)]) {
        self.fixture.wait(&format!("the order {order:?}"), || self.order() == order);
    }

    /// What the client was told about the pointer since the last time.
    fn told(&self) -> Vec<PointerEvent> {
        self.fixture.settle();
        std::mem::take(&mut self.client.log.lock().unwrap().pointer)
    }

    /// Has the client do something that is not to be seen, also when the UI is told of something
    /// else and the user moves the pointer.
    fn nothing_changes(&self, act: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static) {
        let before = self.order();
        self.client.run(act);
        assert_eq!((self.told(), self.order()), (vec![], before.clone()), "without a commit");
        self.client.run(|state, _| state.toplevel().set_app_id("changed".into()));
        self.fixture.wait_for_toplevel("one", |t| t.app_id == "changed");
        self.client.run(|state, _| state.toplevel().set_app_id("again".into()));
        self.fixture.wait_for_toplevel("one", |t| t.app_id == "again");
        assert_eq!(self.order(), before, "with another change");
        let id = self.fixture.toplevel("one").unwrap().id;
        self.fixture.compositor.pointer_motion(id, 41.0, 30.0);
        self.fixture.compositor.pointer_motion(id, 40.0, 30.0);
        let told = self.told();
        assert!(matches!(told[..], [PointerEvent::Motion(..), PointerEvent::Motion(..)]), "told {told:?}");
    }

    fn commit(&self, surface: &WlSurface) {
        let surface = surface.clone();
        self.client.run(move |_, _| surface.commit());
    }
}

/// The order is state of the parent, whichever of the two requests changes it, and relative to a
/// sibling as well as to the parent.
fn restacked_only_with_a_commit_of_the_parent(
    restack: fn(&WlSubsurface, &WlSurface),
    lower: bool,
    to_parent: &[(i32, i32)],
    pointer: PointerEvent,
) {
    for desync in [false, true] {
        let stack = Stack::new(&[(10, 10), (30, 20)], desync);
        let [(first, first_role), (second, second_role)] = &stack.subsurfaces[..] else { unreachable!() };
        // Either way, the first one is above the second then.
        let (role, sibling) = if lower { (second_role, first) } else { (first_role, second) };
        let (role, sibling, moved) = (role.clone(), sibling.clone(), if lower { second } else { first }.clone());
        stack.nothing_changes(move |_, _| {
            restack(&role, &sibling);
            // Not the parent, so this does not count.
            moved.commit();
        });
        stack.commit(&stack.parent);
        stack.wait_for(&[(30, 20), (10, 10)]);
        assert_eq!(stack.told(), [PointerEvent::Leave, PointerEvent::Enter(30.0, 20.0)], "desync: {desync}");

        // The one that has the pointer now.
        let (role, parent) = (first_role.clone(), stack.parent.clone());
        stack.nothing_changes(move |_, _| restack(&role, &parent));
        stack.commit(&stack.parent);
        stack.wait_for_all(to_parent);
        assert_eq!(stack.told(), [PointerEvent::Leave, pointer.clone()], "desync: {desync}");
    }
}

pub fn placed_above_only_with_a_commit_of_the_parent() {
    let order = [(0, 0), (10, 10), (30, 20)];
    let pointer = PointerEvent::Enter(10.0, 10.0);
    restacked_only_with_a_commit_of_the_parent(|role, other| role.place_above(other), false, &order, pointer);
}

pub fn placed_below_only_with_a_commit_of_the_parent() {
    let order = [(10, 10), (0, 0), (30, 20)];
    let pointer = PointerEvent::Enter(10.0, 10.0);
    restacked_only_with_a_commit_of_the_parent(|role, other| role.place_below(other), true, &order, pointer);
}

/// The commit of a synchronized parent waits for the window, and has the order from when it was made.
pub fn restacked_in_a_synchronized_one_only_with_the_window() {
    let stack = Stack::nested(&[(10, 10), (30, 20)]);
    let (parent, role) = (stack.parent.clone(), stack.subsurfaces[0].1.clone());
    let second = stack.subsurfaces[1].0.clone();
    stack.nothing_changes(move |_, _| {
        role.place_above(&second);
        parent.commit();
        role.place_below(&second);
    });
    stack.client.run(|state, _| state.commit());
    stack.wait_for(&[(30, 20), (10, 10)]);
    assert_eq!(stack.told(), [PointerEvent::Leave, PointerEvent::Enter(30.0, 20.0)]);

    // The window alone does not bring what its subsurface has not committed.
    stack.nothing_changes(|state, _| state.commit());
    stack.commit(&stack.parent);
    stack.client.run(|state, _| state.commit());
    stack.wait_for(&[(10, 10), (30, 20)]);
}

/// They apply one after the other, and all at once.
pub fn restacked_several_times_before_a_commit() {
    let stack = Stack::new(&[(10, 10), (20, 15), (30, 20)], false);
    let all = stack.subsurfaces.clone();
    let parent = stack.parent.clone();
    stack.nothing_changes(move |_, _| {
        let [(a, a_role), (b, b_role), (c, c_role)] = &all[..] else { unreachable!() };
        a_role.place_above(c); // b c a
        c_role.place_below(b); // c b a
        b_role.place_below(&parent); // b, the parent, c a
        a_role.place_below(c); // b, the parent, a c
        b_role.place_above(a); // the parent, a b c
        a_role.place_above(b); // the parent, b a c
        c_role.place_below(a); // the parent, b c a
    });
    stack.commit(&stack.parent);
    stack.wait_for(&[(20, 15), (30, 20), (10, 10)]);
    assert_eq!(stack.told(), [PointerEvent::Leave, PointerEvent::Enter(30.0, 20.0)]);
}

/// What it was put next to goes before the commit, and leaves the order of the others alone.
pub fn restacked_next_to_one_that_is_gone() {
    for gone in [Gone::Role, Gone::Surface] {
        let stack = Stack::new(&[(10, 10), (20, 15), (30, 20)], false);
        let (role, middle) = (stack.subsurfaces[2].1.clone(), stack.subsurfaces[0].0.clone());
        // To the bottom, right below the one that goes.
        stack.nothing_changes(move |_, _| role.place_below(&middle));
        gone.destroy(&stack.client, &stack.subsurfaces[0]);
        stack.wait_for(&[(20, 15), (30, 20)]);
        assert_eq!(stack.told(), [], "{gone:?}");
        stack.commit(&stack.parent);
        stack.wait_for(&[(30, 20), (20, 15)]);
        assert_eq!(stack.told(), [PointerEvent::Leave, PointerEvent::Enter(20.0, 15.0)], "{gone:?}");
    }
}

/// A new subsurface is on top, wherever the surface was before in the same parent, and what a commit
/// from before says when it is applied is not about it: it is not even shown then.
pub fn made_anew_begins_on_top() {
    let stack = Stack::nested(&[(10, 10), (30, 20)]);
    let (parent, (surface, role)) = (stack.parent.clone(), stack.subsurfaces[0].clone());
    let (sender, receiver) = std::sync::mpsc::channel();
    stack.client.run(move |state, qh| {
        // Has it at the bottom, and waits for the window.
        parent.commit();
        role.destroy();
        let role = state.bind_again::<WlSubcompositor>(qh, 1).get_subsurface(&surface, &parent, qh, ());
        role.set_position(10, 10);
        state.paint_on(qh, &surface, (60, 50), |_, _| BLUE);
        state.commit();
        sender.send(role).unwrap();
    });
    stack.fixture.settle();
    let _role = receiver.recv().unwrap();
    stack.wait_for(&[(30, 20)]);
    stack.commit(&stack.parent);
    stack.client.run(|state, _| state.commit());
    stack.fixture.settle();
    stack.wait_for(&[(30, 20), (10, 10)]);
}
