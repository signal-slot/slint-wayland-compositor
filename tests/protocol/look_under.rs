//! What is under a pointer that rests, when its client changes the window below it: a click has to
//! go to what is shown there. A client that changes nothing there is told nothing.

use std::sync::mpsc::channel;

use wayland_client::protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use crate::client::PointerEvent::{Axis, Button, Enter, Leave, Motion};
use crate::client::{Client, PointerEvent};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, RED};

const PRESS: PointerEvent = Button(BTN_LEFT, true);
const RELEASE: PointerEvent = Button(BTN_LEFT, false);

/// A window of 200x100 with a subsurface of 40x40 at 50,20.
struct Window {
    fixture: Fixture,
    client: Client,
    toplevel: Toplevel,
    surface: WlSurface,
    role: WlSubsurface,
}

impl Window {
    fn new(desync: bool) -> Self {
        let fixture = Fixture::new();
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        let (sender, receiver) = channel();
        client.run(move |state, qh| {
            let (surface, role) = state.empty_subsurface(qh);
            if desync {
                role.set_desync();
            }
            role.set_position(50, 20);
            surface.attach(Some(&state.buffer(qh, 40, 40, BLUE)), 0, 0);
            surface.commit();
            state.commit();
            sender.send((surface, role)).unwrap();
        });
        let toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
        let (surface, role) = receiver.recv().unwrap();
        Self { fixture, client, toplevel, surface, role }
    }

    /// The same with the pointer on the subsurface, at 60,30 of the window.
    fn with_pointer(desync: bool) -> Self {
        let window = Self::new(desync);
        window.fixture.compositor.pointer_motion(window.toplevel.id, 60.0, 30.0);
        assert_eq!(window.told(), [Enter(10.0, 10.0)]);
        window
    }

    /// What the client was told about the pointer since the last time.
    fn told(&self) -> Vec<PointerEvent> {
        self.fixture.settle();
        std::mem::take(&mut self.client.log.lock().unwrap().pointer)
    }

    /// What it is told by the change that was just made and by a click without a motion.
    fn told_with_click(&self) -> Vec<PointerEvent> {
        self.fixture.settle();
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.told()
    }

    fn wait_for_views(&self, expected: &[(f32, f32)]) {
        self.fixture.wait_for_toplevel("one", |t| t.views.iter().map(|view| (view.x, view.y)).eq(expected.to_vec()));
    }

    fn move_subsurface(&self, x: i32, y: i32) {
        let role = self.role.clone();
        self.client.run(move |state, _| {
            role.set_position(x, y);
            state.commit();
        });
        self.wait_for_views(&[(0.0, 0.0), (x as f32, y as f32)]);
    }

    /// Has the window begin further to the right on its surface, which stays below the pointer.
    fn change_geometry(&self, x: i32) {
        self.client.run(move |state, _| state.set_window_geometry(x, 0, 200 - x, 100));
        self.wait_for_views(&[(-x as f32, 0.0), ((50 - x) as f32, 20.0)]);
        self.fixture.settle();
    }
}

/// The surface is kept, and nothing is committed after it.
pub fn when_the_role_is_destroyed() {
    for desync in [false, true] {
        let window = Window::with_pointer(desync);
        let role = window.role.clone();
        window.client.run(move |_, _| role.destroy());
        window.wait_for_views(&[(0.0, 0.0)]);
        assert_eq!(window.told_with_click(), [Leave, Enter(60.0, 30.0), PRESS, RELEASE], "desync: {desync}");
    }
}

pub fn when_a_subsurface_moves() {
    for desync in [false, true] {
        let window = Window::with_pointer(desync);
        window.move_subsurface(120, 20);
        assert_eq!(window.told_with_click(), [Leave, Enter(60.0, 30.0), PRESS, RELEASE], "desync: {desync}");
    }
}

pub fn when_a_subsurface_moves_below_it() {
    let window = Window::new(false);
    window.fixture.compositor.pointer_motion(window.toplevel.id, 130.0, 30.0);
    assert_eq!(window.told(), [Enter(130.0, 30.0)]);
    window.move_subsurface(120, 20);
    assert_eq!(window.told_with_click(), [Leave, Enter(10.0, 10.0), PRESS, RELEASE]);
}

pub fn when_the_content_is_taken_away() {
    for desync in [false, true] {
        let window = Window::with_pointer(desync);
        let surface = window.surface.clone();
        window.client.run(move |state, _| {
            surface.attach(None, 0, 0);
            surface.commit();
            // A desynchronized one does not wait for its parent.
            if !desync {
                state.commit();
            }
        });
        window.wait_for_views(&[(0.0, 0.0)]);
        assert_eq!(window.told_with_click(), [Leave, Enter(60.0, 30.0), PRESS, RELEASE], "desync: {desync}");
    }
}

/// The item stays where it is and shows another part of the surface.
pub fn when_the_geometry_changes() {
    let window = Window::with_pointer(false);
    window.client.run(|state, _| state.set_window_geometry(20, 10, 180, 90));
    window.wait_for_views(&[(-20.0, -10.0), (30.0, 10.0)]);
    // From 10,10 of the subsurface, which is at 30,10 of the window now.
    assert_eq!(window.told_with_click(), [Motion(30.0, 20.0), PRESS, RELEASE]);
}

/// A client that changes its window whenever it is told would be told forever. A click still comes
/// where the pointer is.
pub fn when_the_geometry_changes_too_often() {
    let window = Window::with_pointer(false);
    let change = |x| window.change_geometry(x);
    (1..=5).for_each(change);
    let motion = |x| Motion(x, 10.0);
    assert_eq!(window.told(), [motion(11.0), motion(12.0), motion(13.0)]);
    assert_eq!(window.told_with_click(), [motion(15.0), PRESS, RELEASE]);
    // Another surface is always told, or a click would go to the wrong one.
    (6..=10).for_each(change);
    window.told();
    let role = window.role.clone();
    window.client.run(move |state, _| {
        role.set_position(120, 20);
        state.commit();
    });
    window.wait_for_views(&[(-10.0, 0.0), (110.0, 20.0)]);
    assert_eq!(window.told(), [Leave, Enter(70.0, 30.0)]);
}

/// The wheel is something the user does, like a click.
pub fn when_the_geometry_changes_with_the_wheel() {
    let window = Window::with_pointer(false);
    let scroll = || window.fixture.compositor.pointer_axis(0.0, -60.0);
    let scrolled = || Axis(0, 15.0);
    // A client that scrolls by showing another part of its surface.
    for x in 1..=5 {
        scroll();
        window.change_geometry(x);
        assert_eq!(window.told(), [scrolled(), Motion(10.0 + x as f64, 10.0)]);
    }
    // What was not told anymore comes before the scrolling, which is for what is there now.
    (6..=10).for_each(|x| window.change_geometry(x));
    assert_eq!(window.told(), [Motion(16.0, 10.0), Motion(17.0, 10.0)]);
    scroll();
    assert_eq!(window.told(), [Motion(20.0, 10.0), scrolled()]);
}

/// So is typing, as when a client scrolls with a key.
pub fn when_the_geometry_changes_with_a_key() {
    let window = Window::with_pointer(false);
    for x in 1..=5 {
        window.fixture.compositor.key("a", true);
        window.fixture.compositor.key("a", false);
        window.change_geometry(x);
        assert_eq!(window.told(), [Motion(10.0 + x as f64, 10.0)]);
    }
}

/// What got the press keeps the pointer where it was until the button is up.
pub fn after_a_press() {
    let window = Window::new(false);
    let compositor = &window.fixture.compositor;
    compositor.pointer_motion(window.toplevel.id, 20.0, 50.0);
    compositor.pointer_button(BTN_LEFT, true);
    assert_eq!(window.told(), [Enter(20.0, 50.0), PRESS]);
    window.client.run(|state, _| state.set_window_geometry(20, 10, 180, 90));
    window.wait_for_views(&[(-20.0, -10.0), (30.0, 10.0)]);
    assert_eq!(window.told(), []);
    compositor.pointer_button(BTN_LEFT, false);
    assert_eq!(window.told(), [RELEASE, Motion(40.0, 60.0)]);

    // The same when it is another surface that is there afterwards.
    let window = Window::with_pointer(false);
    let compositor = &window.fixture.compositor;
    compositor.pointer_button(BTN_LEFT, true);
    assert_eq!(window.told(), [PRESS]);
    window.move_subsurface(120, 20);
    assert_eq!(window.told(), []);
    compositor.pointer_button(BTN_LEFT, false);
    assert_eq!(window.told(), [RELEASE, Leave, Enter(60.0, 30.0)]);
}

/// Commits like those of an animation, one after the other, none of which moves anything.
fn draw_many_times(window: &Window) {
    for color in [BLUE, RED, BLUE, RED, BLUE] {
        let surface = window.surface.clone();
        window.client.run(move |state, qh| {
            surface.attach(Some(&state.buffer(qh, 40, 40, color)), 0, 0);
            surface.damage_buffer(0, 0, 40, 40);
            surface.commit();
            state.paint(qh, 200, 100, color);
            state.commit();
        });
        // So that each is a turn of the event loop of its own.
        window.fixture.wait("the window to be drawn", || {
            window.fixture.toplevel("one").is_some_and(|t| crate::color_of(&t) == color)
        });
    }
}

pub fn repeats_nothing() {
    // The item where nothing is told about it, and where sums of the positions are rounded.
    let (left, x) = (48.3, 60.1);
    assert_ne!((left + x) - left, x);
    for item in [None, Some(left)] {
        for (x, y) in [(x, 30.0), (10.3, 50.0)] {
            let window = Window::new(false);
            let compositor = &window.fixture.compositor;
            if let Some(left) = item {
                compositor.set_item_position(window.toplevel.id, left, 0.0);
            }
            compositor.pointer_motion(window.toplevel.id, x, y);
            assert_eq!(window.told().len(), 1);
            draw_many_times(&window);
            assert_eq!(window.told(), [], "{x},{y}, item: {item:?}");

            compositor.pointer_button(BTN_LEFT, true);
            draw_many_times(&window);
            compositor.pointer_button(BTN_LEFT, false);
            draw_many_times(&window);
            assert_eq!(window.told(), [PRESS, RELEASE], "{x},{y}, item: {item:?}");
        }
    }
}

/// The grab of a menu passes on what it is told. The client draws below the menu, on which the
/// pointer is, or next to it.
pub fn repeats_nothing_in_a_menu() {
    let window = Window::new(false);
    let compositor = &window.fixture.compositor;
    compositor.pointer_motion(window.toplevel.id, 10.0, 10.0);
    window.told_with_click();
    window.client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 100, 30, 40, 20, BLUE);
    });
    window.fixture.wait_for_toplevel("one", |t| t.views.len() == 3);
    for (x, y) in [(110.0, 40.0), (10.0, 80.0)] {
        compositor.pointer_motion(window.toplevel.id, x, y);
        assert!(matches!(window.told()[..], [Leave, Enter(..)] | [Enter(..)]));
        draw_many_times(&window);
        assert_eq!(window.told(), [], "{x},{y}");
    }
    assert_eq!(window.client.log(|log| log.popups_done), 0);
}
