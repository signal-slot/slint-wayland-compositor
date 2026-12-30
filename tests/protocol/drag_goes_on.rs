//! A drag goes on until the button is released, whatever its client asks for meanwhile and whether
//! or not what it began in is still there. Without its client, it ends without a drop.

use super::*;
use crate::client::State;

/// Two windows next to each other.
struct Scene {
    fixture: Fixture,
    source: Client,
    one: Toplevel,
    target: Client,
    two: Toplevel,
}

impl Scene {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, 300.0, 0.0);
        Self { fixture, source, one, target, two }
    }

    /// A drag from the first window that is over the second, which has said that it takes it: left
    /// alone, the release of the button is a drop.
    fn dragging() -> Self {
        let scene = Self::new();
        drag_with_icon(&scene.fixture, &scene.source, &scene.one);
        scene.go_to_target();
        scene
    }

    fn go_to_target(&self) {
        self.fixture.compositor.pointer_motion(self.one.id, 350.0, 60.0);
        self.fixture.wait("the drag over the target", || self.target.log(|log| !log.drag.is_empty()));
        self.fixture.settle();
    }

    /// Presses the button in the first window, at a position in it.
    fn press_at(&self, x: f32, y: f32) {
        self.fixture.compositor.pointer_motion(self.one.id, x, y);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.wait("the button", || buttons(&self.source).len() == 1);
    }

    fn close_window_of_the_press(&self) {
        self.source.run(|state, _| state.close());
        self.fixture.wait("the window to go", || self.fixture.toplevel("one").is_none());
        self.fixture.settle();
    }

    /// Moves the pointer twice over the second window and expects the drag to be there still. The
    /// UI tells positions to the item that got the press, or to the one below without that.
    fn expect_no_drop(&self) {
        let Self { fixture, source, target, .. } = self;
        for (x, y) in [(60.0, 70.0), (61.0, 71.0)] {
            match fixture.toplevel("one") {
                Some(one) => fixture.compositor.pointer_motion(one.id, x + 300.0, y),
                None => fixture.compositor.pointer_motion(self.two.id, x, y),
            }
            fixture.settle();
        }
        assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "motion 60 70", "motion 61 71"]);
        assert!(target.log(|log| log.dropped.is_empty() && log.pointer.is_empty()));
        assert!(source.log(|log| log.drag_ends.is_empty()));
        assert!(fixture.drag.borrow().active);
    }

    /// Releases the button and expects that to be the drop.
    fn expect_drop(&self) {
        let Self { fixture, source, target, .. } = self;
        fixture.compositor.pointer_button(BTN_LEFT, false);
        fixture.wait("the drop", || target.log(|log| !log.dropped.is_empty()));
        fixture.wait("the source to be told", || source.log(|log| log.drag_ends.len() == 2));
        fixture.settle();
        assert_eq!(target.log(|log| log.dropped.clone()), ["dragged"]);
        assert_eq!(
            target.log(|log| log.drag.clone()),
            ["enter 50 60", "motion 60 70", "motion 61 71", "drop", "leave"]
        );
        assert_eq!(source.log(|log| log.drag_ends.clone()), ["performed", "finished"]);
        assert!(!fixture.drag.borrow().active);
        assert!(source.is_connected() && target.is_connected());
    }

    /// Clicks on the second window and expects its client to get that, and nothing before it.
    fn expect_click_on_target(&self) {
        let Self { fixture, target, two, .. } = self;
        fixture.compositor.pointer_motion(two.id, 20.0, 30.0);
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.compositor.pointer_button(BTN_LEFT, false);
        fixture.wait("the click", || buttons(target).len() == 2);
        fixture.settle();
        assert_eq!(buttons(target), [PointerEvent::Button(BTN_LEFT, true), PointerEvent::Button(BTN_LEFT, false)]);
        assert!(target.is_connected());
    }
}

fn buttons(client: &Client) -> Vec<PointerEvent> {
    let is_button = |event: &&PointerEvent| matches!(event, PointerEvent::Button(..));
    client.log(|log| log.pointer.iter().filter(is_button).cloned().collect())
}

/// Has the client that drags ask for something that takes the pointer. Its window is the active one,
/// or a menu would be refused for that alone.
fn goes_on_when_its_client_asks(request: fn(&mut State, &QueueHandle<State>)) -> Scene {
    let scene = Scene::dragging();
    scene.fixture.compositor.activate(scene.one.id);
    scene.fixture.wait("the keyboard focus", || scene.source.log(|log| log.keyboard_focus));
    scene.source.run(request);
    scene.fixture.settle();
    scene.expect_no_drop();
    let one = scene.fixture.toplevel("one").expect("the window");
    assert_eq!((one.moving, one.resizing, one.resize_edges), (false, false, 0));
    scene.expect_drop();
    scene
}

pub fn when_its_client_asks_for_a_move() {
    goes_on_when_its_client_asks(|state, _| state.start_move(state.button_serial()));
}

pub fn when_its_client_asks_for_a_resize() {
    goes_on_when_its_client_asks(|state, _| state.start_resize(ResizeEdge::BottomRight));
}

pub fn when_its_client_opens_a_menu() {
    let scene = goes_on_when_its_client_asks(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    assert_eq!(scene.source.log(|log| log.popups_done), 1);
}

pub fn when_its_window_closes() {
    let scene = Scene::dragging();
    scene.close_window_of_the_press();
    scene.expect_no_drop();
    scene.expect_drop();
    scene.expect_click_on_target();
}

pub fn when_the_popup_it_is_from_closes() {
    let scene = Scene::new();
    let Scene { fixture, source, .. } = &scene;
    source.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
    scene.press_at(30.0, 40.0);
    source.run(|state, qh| {
        let popup = state.popup_surface().clone();
        state.start_drag_from(qh, "dragged", &popup, None, state.button_serial());
    });
    fixture.wait("the drag", || fixture.drag.borrow().active);
    scene.go_to_target();
    source.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    fixture.settle();
    scene.expect_no_drop();
    scene.expect_drop();
    scene.expect_click_on_target();
}

/// Nobody tells that the button went up when that is over none of the items and the one that got
/// the press is gone. The next click must not drop what is still dragged then.
pub fn until_the_next_press_if_nobody_tells_of_the_release() {
    let scene = Scene::dragging();
    scene.close_window_of_the_press();
    scene.expect_no_drop();
    scene.expect_click_on_target();
    assert!(!scene.fixture.drag.borrow().active);
    assert_eq!(scene.target.log(|log| log.drag.last().cloned()).as_deref(), Some("leave"));
    assert!(scene.target.log(|log| log.dropped.is_empty()));
    assert_eq!(scene.source.log(|log| log.drag_ends.clone()), ["cancelled"]);
}

/// The same if the window that goes is the one the drag has moved on to, as with the finger that
/// drags after a second one came and went: its item would have told of the release. The window of the
/// press is still there. The next press is in that one, or in a third.
pub fn until_the_next_press_if_its_target_closes() {
    for in_third in [true, false] {
        let scene = Scene::dragging();
        let Scene { fixture, source, one, target, two } = &scene;
        let compositor = &fixture.compositor;
        let (third, three) = fixture.client_with_window("three", 200, 100, RED);
        compositor.set_item_position(three.id, 600.0, 0.0);
        compositor.pointer_motion(two.id, 51.0, 60.0);
        fixture.wait("the motion", || target.log(|log| log.drag.len() == 2));
        target.run(|state, _| state.close());
        fixture.wait("the window to go", || fixture.toplevel("two").is_none());
        fixture.settle();
        assert!(fixture.drag.borrow().active);

        let (client, window) = if in_third { (&third, &three) } else { (source, one) };
        let before = client.log(|log| log.pointer.len());
        compositor.pointer_motion(window.id, 20.0, 30.0);
        // The client takes what is dragged, so a release now would be a drop.
        fixture.wait("the drag over the window", || client.log(|log| !log.drag.is_empty()));
        fixture.settle();
        compositor.pointer_button(BTN_LEFT, true);
        fixture.settle();
        assert!(!fixture.drag.borrow().active);
        compositor.pointer_button(BTN_LEFT, false);
        fixture.settle();
        let click = [
            PointerEvent::Enter(20.0, 30.0),
            PointerEvent::Button(BTN_LEFT, true),
            PointerEvent::Button(BTN_LEFT, false),
        ];
        assert_eq!(client.log(|log| log.pointer[before..].to_vec()), click, "in the third: {in_third}");
        assert_eq!(client.log(|log| log.drag.clone()), ["enter 20 30", "leave"]);
        assert_eq!(target.log(|log| log.drag.clone()), ["enter 50 60", "motion 51 60", "leave"]);
        for client in [source, target, &third] {
            assert!(client.log(|log| log.dropped.is_empty()) && client.is_connected());
        }
        assert_eq!(source.log(|log| log.drag_ends.clone()), ["cancelled"]);
    }
}

/// Nothing is left to say that such a drag is over, as it has no source that could go.
pub fn not_without_a_source_when_its_client_disconnects() {
    let scene = Scene::new();
    scene.press_at(10.0, 10.0);
    scene.source.run(|state, _| state.start_drag_within());
    let Scene { fixture, source, target, two, .. } = scene;
    fixture.wait("the drag", || fixture.drag.borrow().active);
    fixture.compositor.pointer_motion(two.id, 50.0, 60.0);
    fixture.settle();
    assert!(fixture.drag.borrow().active);

    // At once, without a motion.
    drop(source);
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    // The button is still down, so nobody gets the pointer.
    fixture.compositor.pointer_motion(two.id, 60.0, 70.0);
    fixture.settle();
    assert!(target.log(|log| log.pointer.is_empty()));
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the pointer", || target.log(|log| !log.pointer.is_empty()));
    fixture.settle();
    assert_eq!(target.log(|log| log.pointer.clone()), [PointerEvent::Enter(60.0, 70.0)]);
    assert!(target.log(|log| log.drag.is_empty() && log.dropped.is_empty()));
    assert!(target.is_connected());
}

/// While its client is there, a drag without a source is one like any other.
pub fn without_a_source_until_the_release() {
    let scene = Scene::new();
    let Scene { fixture, source, one, .. } = &scene;
    scene.press_at(10.0, 10.0);
    source.run(|state, _| state.start_drag_within());
    fixture.wait("the drag", || fixture.drag.borrow().active);
    fixture.compositor.pointer_motion(one.id, 20.0, 60.0);
    fixture.settle();
    fixture.compositor.pointer_motion(one.id, 30.0, 60.0);
    fixture.settle();
    assert!(fixture.drag.borrow().active);
    assert_eq!(source.log(|log| log.drag.clone()), ["enter 20 60 without an offer", "motion 30 60"]);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drag to end", || !fixture.drag.borrow().active);
    assert!(source.is_connected());
}

/// smithay refuses a drag whose icon is a window already, and disconnects the client for it. The
/// press it was to begin with must not be left over.
pub fn not_if_it_never_began() {
    let scene = Scene::new();
    let Scene { fixture, source, target, two, .. } = &scene;
    scene.press_at(10.0, 10.0);
    source.run(|state, qh| {
        let window = state.surface().clone();
        state.start_drag_from(qh, "refused", &window, Some(&window), state.button_serial());
    });
    fixture.wait("the client to be disconnected", || fixture.toplevel("one").is_none());
    fixture.settle();
    assert!(!fixture.drag.borrow().active);
    fixture.compositor.pointer_motion(two.id, 50.0, 60.0);
    fixture.wait("the pointer", || target.log(|log| !log.pointer.is_empty()));
    fixture.compositor.pointer_button(BTN_LEFT, false);
    scene.expect_click_on_target();
    assert!(target.log(|log| log.drag.is_empty()));
}

/// With the wrong serial nothing begins either, and the client keeps its press.
pub fn not_with_the_wrong_serial() {
    let scene = Scene::new();
    let Scene { fixture, source, one, .. } = &scene;
    scene.press_at(10.0, 10.0);
    source.run(|state, qh| {
        let window = state.surface().clone();
        state.start_drag_from(qh, "refused", &window, None, state.button_serial().wrapping_sub(1));
    });
    fixture.settle();
    assert!(!fixture.drag.borrow().active);
    // Also outside of the window, as after any press.
    fixture.compositor.pointer_motion(one.id, 350.0, 60.0);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the release", || buttons(source).len() == 2);
    let expected = [
        PointerEvent::Enter(10.0, 10.0),
        PointerEvent::Button(BTN_LEFT, true),
        PointerEvent::Motion(350.0, 60.0),
        PointerEvent::Button(BTN_LEFT, false),
    ];
    assert_eq!(source.log(|log| log.pointer.clone()), expected);
}
