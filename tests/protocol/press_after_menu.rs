//! What a press is good for once the menu that was open during it is closed with the button still down.

use crate::client::PointerEvent::{Button, Enter, Leave, Motion};
use crate::client::{Client, PointerEvent};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, RED};

const PRESS: PointerEvent = Button(BTN_LEFT, true);
const RELEASE: PointerEvent = Button(BTN_LEFT, false);

/// Two clients with a window each. The button is down in the first one, whose client has opened a
/// menu for that at 20,30 to 60,50.
struct Pressed {
    fixture: Fixture,
    first: Client,
    second: Client,
    one: Toplevel,
    two: Toplevel,
}

impl Pressed {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, 300.0, 0.0);
        fixture.compositor.activate(one.id);
        fixture.compositor.pointer_motion(one.id, 5.0, 5.0);
        fixture.compositor.pointer_button(BTN_LEFT, true);
        fixture.settle();
        first.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
        fixture.settle();
        assert_eq!(first.log(|log| (log.pointer.clone(), log.popups_done)), (vec![Enter(5.0, 5.0), PRESS], 0));
        Self { fixture, first, second, one, two }
    }

    fn close_menu(&self) {
        self.first.run(|state, _| state.close_popup());
        self.fixture.settle();
    }

    fn release(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.settle();
    }
}

/// Outside of the window, as after any press.
pub fn is_released_where_it_began() {
    for closed_by_client in [true, false] {
        let it = Pressed::new();
        if closed_by_client {
            it.close_menu();
        } else {
            it.fixture.compositor.activate(it.two.id);
            it.fixture.wait("the menu to be closed", || it.first.log(|log| log.popups_done == 1));
        }
        it.fixture.compositor.pointer_motion(it.one.id, 310.0, 10.0);
        it.release();
        let told = it.first.log(|log| log.pointer.clone());
        assert!(told.contains(&RELEASE), "closed by the client: {closed_by_client}, {told:?}");
    }
}

/// The menu had the pointer, which has left the client by the time the menu is closed.
pub fn is_not_released_to_another_client() {
    let it = Pressed::new();
    it.fixture.compositor.pointer_motion(it.two.id, 10.0, 10.0);
    it.fixture.settle();
    assert_eq!(it.first.log(|log| log.pointer.last().cloned()), Some(Leave));
    it.close_menu();
    it.fixture.compositor.pointer_motion(it.two.id, 11.0, 10.0);
    it.release();
    let told = it.second.log(|log| log.pointer.clone());
    assert!(!told.contains(&RELEASE), "{told:?}");
    // It gets the pointer after that.
    it.fixture.compositor.pointer_motion(it.two.id, 12.0, 10.0);
    it.fixture.settle();
    let told = it.second.log(|log| log.pointer.clone());
    assert!(matches!(told[0], Enter(..)) && told.last() == Some(&Motion(12.0, 10.0)), "{told:?}");
}

/// The press is on an item of the menu, which the client closes for it, and the button goes up elsewhere.
pub fn in_the_menu_is_not_released_to_another_client() {
    let it = Pressed::new();
    it.release();
    it.fixture.compositor.pointer_motion(it.one.id, 30.0, 40.0);
    it.fixture.compositor.pointer_button(BTN_LEFT, true);
    it.fixture.settle();
    it.close_menu();
    it.fixture.compositor.pointer_motion(it.two.id, 10.0, 10.0);
    it.release();
    let told = it.second.log(|log| log.pointer.clone());
    assert!(!told.contains(&RELEASE), "{told:?}");
}

pub fn can_become_a_drag() {
    let it = Pressed::new();
    it.fixture.compositor.activate(it.two.id);
    it.fixture.wait("the menu to be closed", || it.first.log(|log| log.popups_done == 1));
    it.first.run(|state, qh| state.start_drag(qh, "dragged"));
    it.fixture.settle();
    assert!(it.fixture.drag.borrow().active);
}
