//! The pointer shows whether what is dragged can be dropped where it is. Clients cannot do that, as
//! none has the pointer during a drag.

use wayland_client::protocol::wl_data_device_manager::DndAction;

use super::client::{Client, PointerEvent};
use super::{Cursor, Fixture, BLUE, BTN_LEFT, RED};

/// The type the clients of the tests offer.
const TEXT: &str = "text/plain;charset=utf-8";

const ACCEPTED: &str = "copy";
const MOVED: &str = "grabbing";
const REFUSED: &str = "no-drop";

/// A window something is dragged from, and next to it one it is dragged over, which takes it as
/// text to be copied unless it is told otherwise.
struct Scene {
    fixture: Fixture,
    source: Client,
    one: u32,
    target: Client,
}

/// Where the second window is, seen from the first, and where nothing is.
const LEFT: f32 = 300.0;
const NOWHERE: f32 = 250.0;

impl Scene {
    /// With what the source allows to be done.
    fn new(actions: DndAction) -> Self {
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, LEFT, 0.0);
        source.run(move |state, _| state.drag_actions = actions);
        Self { fixture, source, one: one.id, target }
    }

    /// Presses in the first window, whose client hides the pointer.
    fn press(&self) {
        self.move_to(10.0);
        // The last one, as there may be some of a drag before. A client that has not read that the
        // pointer is back names a serial that is too old.
        let entered = Some(PointerEvent::Enter(10.0, 60.0));
        self.fixture.wait("the pointer", || self.source.log(|log| log.pointer.last().cloned()) == entered);
        self.source.run(|state, qh| state.set_cursor(qh, None));
        self.fixture.wait("the pointer to be hidden", || matches!(self.cursor(), Some(Cursor::Hidden)));
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        let pressed = Some(PointerEvent::Button(BTN_LEFT, true));
        self.fixture.wait("the button", || self.source.log(|log| log.pointer.last().cloned()) == pressed);
    }

    fn start_drag(&self) {
        self.press();
        self.source.run(|state, qh| state.start_drag(qh, "dragged"));
        self.fixture.wait("the drag", || self.fixture.drag.borrow().active);
    }

    /// Like a UI, which reports the pointer to the window the button went down in.
    fn move_to(&self, x: f32) {
        self.fixture.compositor.pointer_motion(self.one, x, 60.0);
    }

    fn cursor(&self) -> Option<Cursor> {
        self.fixture.cursor.borrow().clone()
    }

    /// Waits until the pointer looks like this, and long enough to see that it stays.
    fn expect(&self, name: &str) {
        let is_shown = || matches!(self.cursor(), Some(Cursor::Named(shown)) if shown == name);
        self.fixture.wait(&format!("the pointer {name:?}"), is_shown);
        self.fixture.settle();
        assert!(is_shown(), "{:?} instead of {name:?}", self.cursor());
    }

    /// Releases the button, and tells what the source hears of the end.
    fn drop(&self) -> Vec<&'static str> {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the drag to end", || !self.fixture.drag.borrow().active);
        self.fixture.settle();
        assert!(self.source.is_connected() && self.target.is_connected());
        self.source.log(|log| log.drag_ends.clone())
    }
}

pub fn follows_the_answers_of_the_target() {
    let scene = Scene::new(DndAction::Copy | DndAction::Move | DndAction::Ask);
    scene.start_drag();
    // Nobody has been asked yet.
    scene.expect(REFUSED);
    scene.move_to(LEFT + 50.0);
    scene.expect(ACCEPTED);

    let choose = |action| scene.target.run(move |state, _| state.set_drag_action(action));
    choose(DndAction::Move);
    scene.expect(MOVED);
    choose(DndAction::Ask);
    scene.expect(ACCEPTED);
    choose(DndAction::empty());
    scene.expect(REFUSED);
    choose(DndAction::Copy);
    scene.expect(ACCEPTED);

    // The action stays chosen here, but a client that takes none of the types gets nothing.
    let accept = |mime_type: Option<&'static str>| scene.target.run(move |state, _| state.accept_drag(mime_type));
    accept(None);
    scene.expect(REFUSED);
    accept(Some(TEXT));
    scene.expect(ACCEPTED);
    // Not one of the source.
    accept(Some("image/png"));
    scene.expect(REFUSED);
    assert_eq!(scene.drop(), ["cancelled"]);
}

pub fn follows_the_pointer() {
    let scene = Scene::new(DndAction::Copy);
    let (_third, three) = scene.fixture.client_with_window("three", 200, 100, RED);
    scene.fixture.compositor.set_item_position(three.id, 600.0, 0.0);
    scene.start_drag();
    scene.move_to(LEFT + 50.0);
    scene.expect(ACCEPTED);
    scene.move_to(NOWHERE);
    scene.expect(REFUSED);
    scene.move_to(LEFT + 50.0);
    scene.expect(ACCEPTED);
    // Its answer is not that of the next window, nor that for the next time.
    scene.target.run(|state, _| state.accept_drag(None));
    scene.expect(REFUSED);
    scene.move_to(650.0);
    scene.expect(ACCEPTED);
    scene.move_to(LEFT + 60.0);
    scene.expect(ACCEPTED);
    // The window it comes from can take it, too.
    scene.move_to(20.0);
    scene.expect(ACCEPTED);
}

pub fn of_actions_the_source_does_not_allow() {
    let scene = Scene::new(DndAction::Move);
    scene.start_drag();
    scene.move_to(LEFT + 50.0);
    scene.fixture.wait("the drag over the target", || scene.target.log(|log| !log.drag.is_empty()));
    // It wants to copy.
    scene.expect(REFUSED);
    scene.target.run(|state, _| state.set_drag_action(DndAction::Move));
    scene.expect(MOVED);
    assert_eq!(scene.drop()[0], "performed");
}

/// It is told nothing of the drag and could not take the drop.
pub fn over_a_target_with_an_old_device() {
    for version in [1, 2] {
        let scene = Scene::new(DndAction::Copy);
        scene.target.run(move |state, qh| state.use_data_device_version(qh, version));
        scene.fixture.settle();
        scene.start_drag();
        scene.move_to(LEFT + 50.0);
        scene.expect(REFUSED);
        // What is shown is what happens.
        assert_eq!(scene.drop(), ["cancelled"]);
        assert!(scene.target.log(|log| log.drag.is_empty() && log.dropped.is_empty()));
    }
}

/// It names no actions, so there is none to choose, and smithay cancels the drop.
pub fn of_a_source_with_an_old_device() {
    let scene = Scene::new(DndAction::Copy);
    scene.source.run(|state, qh| state.use_data_device_version(qh, 1));
    scene.fixture.settle();
    scene.start_drag();
    scene.move_to(LEFT + 50.0);
    scene.fixture.wait("the drag over the target", || scene.target.log(|log| !log.drag.is_empty()));
    scene.expect(REFUSED);
    assert_eq!(scene.drop(), ["cancelled"]);
    assert!(scene.target.log(|log| log.dropped.is_empty()));
}

/// An action the source is too far behind to be told counts all the same: the drop goes by it.
pub fn does_not_wait_for_a_busy_source() {
    let scene = Scene::new(DndAction::Copy | DndAction::Move);
    scene.start_drag();
    scene.move_to(LEFT + 50.0);
    scene.expect(ACCEPTED);
    let busy = scene.fixture.keep_busy(&scene.source);
    // The last one is to move.
    scene.target.run(|state, _| state.change_drag_action(1000));
    scene.expect(MOVED);
    scene.target.run(|state, _| state.accept_drag(None));
    scene.expect(REFUSED);
    drop(busy);
    scene.fixture.settle();
    assert!(scene.source.is_connected() && scene.target.is_connected());
}

/// Only its client knows where it can be dropped.
pub fn leaves_a_drag_without_a_source_alone() {
    let scene = Scene::new(DndAction::Copy);
    scene.press();
    scene.source.run(|state, _| state.start_drag_within());
    scene.fixture.wait("the drag", || scene.fixture.drag.borrow().active);
    for x in [20.0, NOWHERE, LEFT + 50.0, 30.0] {
        scene.move_to(x);
        scene.expect("default");
    }
    scene.fixture.compositor.pointer_button(BTN_LEFT, false);
    scene.fixture.wait("the drag to end", || !scene.fixture.drag.borrow().active);
    scene.expect("default");
}

pub fn ends_with_the_drag() {
    enum End {
        Drop,
        Escape,
        LostSource,
    }
    for end in [End::Drop, End::Escape, End::LostSource] {
        let scene = Scene::new(DndAction::Copy);
        scene.start_drag();
        scene.move_to(LEFT + 50.0);
        scene.expect(ACCEPTED);
        match end {
            End::Drop => assert_eq!(scene.drop()[0], "performed"),
            End::Escape => scene.fixture.compositor.key("\u{1b}", true),
            End::LostSource => scene.source.run(|state, _| state.sources[0].destroy()),
        }
        // Also while the button is still down.
        scene.expect("default");
        scene.fixture.compositor.pointer_button(BTN_LEFT, false);

        // The client the pointer is on now has its say again.
        scene.fixture.wait("the pointer", || scene.target.log(|log| !log.pointer.is_empty()));
        scene.target.run(|state, qh| state.set_cursor(qh, Some((16, RED, 3))));
        scene.fixture.wait("the cursor of the client", || matches!(scene.cursor(), Some(Cursor::Image { .. })));
        // The next drag begins without an answer.
        scene.start_drag();
        scene.expect(REFUSED);
    }
}
