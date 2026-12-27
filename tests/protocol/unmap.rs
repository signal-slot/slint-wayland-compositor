//! What ends when a client hides a window, which it does by committing it without a buffer, and
//! what ends when it destroys one while a button is down on it.

use wayland_client::QueueHandle;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent, State};
use crate::{input_method_client, wait_for_text_input, Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED, STATE_ACTIVATED};

const PRESS: PointerEvent = PointerEvent::Button(BTN_LEFT, true);
const RELEASE: PointerEvent = PointerEvent::Button(BTN_LEFT, false);

/// Takes the content of the window made last away.
fn unmap(state: &mut State, _: &QueueHandle<State>) {
    state.withhold_content();
    state.surface().attach(None, 0, 0);
    state.commit();
}

fn hide(fixture: &Fixture, client: &Client, title: &str) {
    client.run(unmap);
    fixture.wait("the window to go", || fixture.toplevel(title).is_none());
}

/// Commits without a buffer, waits for the configure and draws.
fn map_again(fixture: &Fixture, client: &Client, title: &str) -> Toplevel {
    let configures = client.log(|log| log.configures.len());
    client.run(|state, _| state.commit());
    fixture.wait("the configure", || client.log(|log| log.configures.len()) > configures);
    client.run(|state, qh| state.paint(qh, 200, 100, BLUE));
    fixture.wait_for_toplevel(title, |t| !t.views.is_empty())
}

fn press_on(fixture: &Fixture, client: &Client, toplevel: &Toplevel) {
    client.log.lock().unwrap().pointer.clear();
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the press", || client.log(|log| log.pointer.last() == Some(&PRESS)));
}

fn open_menu(fixture: &Fixture, client: &Client, toplevel: &Toplevel) {
    press_on(fixture, client, toplevel);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the release", || client.log(|log| log.pointer.last() == Some(&RELEASE)));
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, RED);
    });
    fixture.wait_for_toplevel(&toplevel.title, |t| t.views.len() == 2);
    assert_eq!(client.log(|log| log.popups_done), 0);
}

fn wait_for_leave(fixture: &Fixture, client: &Client) {
    fixture.wait("the pointer to leave", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Leave)));
}

/// Two clients with a window each. The second window is active.
struct Two {
    fixture: Fixture,
    first: Client,
    one: Toplevel,
    second: Client,
    two: Toplevel,
}

impl Two {
    fn new() -> Self {
        let fixture = Fixture::new();
        let (first, one) = fixture.client_with_window("one", 200, 100, RED);
        let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
        fixture.compositor.activate(one.id);
        fixture.compositor.activate(two.id);
        fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
        Self { fixture, first, one, second, two }
    }

    fn hide_second(&self) {
        hide(&self.fixture, &self.second, "two");
    }

    fn expect_first_has_the_keyboard(&self) {
        self.fixture.wait_for_toplevel("one", |t| t.activated);
        self.fixture.wait("the keyboard focus", || self.first.log(|log| log.keyboard_focus));
        self.fixture.wait("the focus to be gone", || !self.second.log(|log| log.keyboard_focus));
        for client in [&self.first, &self.second] {
            client.log.lock().unwrap().keys.clear();
        }
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        self.fixture.wait("the keys", || self.first.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
        assert_eq!(self.second.log(|log| log.keys.clone()), []);
    }

    /// The first window drags something over the second one.
    fn with_drag() -> Self {
        let two = Self::new();
        two.fixture.compositor.set_item_position(two.one.id, 0.0, 0.0);
        two.fixture.compositor.set_item_position(two.two.id, 300.0, 0.0);
        press_on(&two.fixture, &two.first, &two.one);
        two.first.run(|state, qh| state.start_drag(qh, "dragged"));
        wait_for_leave(&two.fixture, &two.first);
        two.fixture.compositor.pointer_motion(two.one.id, 350.0, 60.0);
        two.fixture.wait("the drag over the target", || !two.second.log(|log| log.drag.is_empty()));
        // The target answers by saying that it takes the text.
        two.fixture.settle();
        two
    }

    fn expect_drop_on_second(&self) {
        self.fixture.compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the drop", || self.second.log(|log| log.dropped == ["dragged"]));
        assert!(!self.fixture.drag.borrow().active);
    }
}

pub fn hands_on_the_focus() {
    let two = Two::new();
    two.hide_second();
    two.expect_first_has_the_keyboard();
    // The UI can hold on to the id of a window that is gone.
    two.fixture.compositor.activate(two.two.id);
    two.fixture.settle();
    two.expect_first_has_the_keyboard();
}

pub fn of_the_only_window_leaves_the_focus_with_nobody() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    client.run(|state, qh| state.add_text_input(qh));
    fixture.compositor.activate(one.id);
    wait_for_text_input(&fixture, &client, &["enter"]);

    hide(&fixture, &client, "one");
    wait_for_text_input(&fixture, &client, &["enter", "leave"]);
    fixture.wait("the focus to be gone", || !client.log(|log| log.keyboard_focus));
    fixture.compositor.key("a", true);
    fixture.compositor.key("a", false);
    fixture.settle();
    assert_eq!(client.log(|log| log.keys.clone()), []);
}

/// Whether or not the window of the menu is the active one.
pub fn closes_the_menu() {
    for is_active in [true, false] {
        let two = Two::new();
        if !is_active {
            two.fixture.compositor.activate(two.one.id);
        }
        open_menu(&two.fixture, &two.second, &two.two);
        two.hide_second();
        two.fixture.wait("the menu to be closed", || two.second.log(|log| log.popups_done == 1));
        two.expect_first_has_the_keyboard();
        // Nothing is left of the grab.
        press_on(&two.fixture, &two.first, &two.one);
    }
}

/// One without a grab, like a tooltip.
pub fn closes_other_popups() {
    let two = Two::new();
    two.second.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, RED));
    two.fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    two.hide_second();
    two.fixture.wait("the popup to be closed", || two.second.log(|log| log.popups_done == 1));
    assert_eq!(map_again(&two.fixture, &two.second, "two").views.len(), 1);
}

pub fn starts_the_window_over() {
    let two = Two::new();
    let compositor = &two.fixture.compositor;
    compositor.set_maximized(two.two.id, true);
    compositor.set_fullscreen(two.two.id, true);
    compositor.resize(two.two.id, 300.0, 200.0);
    two.fixture.wait_for_toplevel("two", |t| t.width == 300.0);
    compositor.set_minimized(two.two.id, true);
    two.fixture.wait_for_toplevel("one", |t| t.activated);
    two.fixture.settle();
    let configures = two.second.log(|log| log.configures.len());
    two.hide_second();
    two.fixture.settle_for_ticks();
    // Nothing to configure before the client asks for it, not by the timer either.
    assert_eq!(two.second.log(|log| log.configures.len()), configures);

    let again = map_again(&two.fixture, &two.second, "two");
    assert_eq!((again.id, again.width), (two.two.id, 200.0));
    assert!(!again.maximized && !again.fullscreen && !again.minimized && !again.activated);
    assert_eq!(two.second.log(|log| log.configures.last().cloned()), Some((0, 0, vec![])));

    compositor.activate(again.id);
    two.fixture.wait("the window to be active", || {
        two.second.log(|log| log.keyboard_focus && log.configures.last().unwrap().2 == [STATE_ACTIVATED])
    });
}

/// The first content is the answer to the size asked for, as with a new window, and not a size the
/// client chose after it had answered that one before it was hidden.
pub fn forgets_that_a_size_was_answered() {
    let two = Two::new();
    let compositor = &two.fixture.compositor;
    compositor.resize(two.two.id, 300.0, 150.0);
    two.fixture.wait_for_toplevel("two", |t| t.width == 300.0);
    two.fixture.settle();
    two.hide_second();

    let configures = two.second.log(|log| log.configures.len());
    two.second.run(|state, _| state.commit());
    two.fixture.wait("the configure", || two.second.log(|log| log.configures.len()) > configures);
    compositor.resize(two.two.id, 300.0, 150.0);
    two.fixture.settle();
    two.second.run(|state, qh| state.paint(qh, 200, 100, BLUE));
    two.fixture.wait_for_toplevel("two", |t| t.width == 200.0);
    compositor.activate(two.two.id);
    two.fixture.settle();
    assert_eq!(two.second.log(|log| log.configures.last().cloned()), Some((300, 150, vec![STATE_ACTIVATED])));
}

pub fn takes_the_pointer() {
    let two = Two::new();
    press_on(&two.fixture, &two.second, &two.two);
    two.hide_second();
    wait_for_leave(&two.fixture, &two.second);
    // What the UI still reports for it goes nowhere.
    two.fixture.compositor.pointer_motion(two.two.id, 20.0, 20.0);
    two.fixture.compositor.pointer_motion(two.one.id, 20.0, 20.0);
    two.fixture.wait("the other window", || two.first.log(|log| log.pointer == [PointerEvent::Enter(20.0, 20.0)]));
    two.fixture.compositor.pointer_button(BTN_LEFT, false);
    two.fixture.settle();
    assert!(!two.second.log(|log| log.pointer.contains(&RELEASE)));
    assert_eq!(two.second.log(|log| log.pointer.last().cloned()), Some(PointerEvent::Leave));
    assert_eq!(two.first.log(|log| log.pointer.len()), 1);
}

/// A UI whose item went with the window may never tell that the button is up.
pub fn releases_the_button_of_its_press() {
    let two = Two::new();
    press_on(&two.fixture, &two.second, &two.two);
    two.hide_second();
    press_on(&two.fixture, &two.first, &two.one);
}

pub fn ends_a_move_and_a_resize() {
    for resize in [false, true] {
        let two = Two::new();
        press_on(&two.fixture, &two.second, &two.two);
        two.second.run(move |state, _| match resize {
            true => state.start_resize(ResizeEdge::BottomRight),
            false => state.start_move(0),
        });
        two.fixture.wait_for_toplevel("two", |t| t.moving || t.resizing);
        two.hide_second();
        // The timer ends what is left of a resize.
        two.fixture.settle_for_ticks();
        let configures = two.second.log(|log| log.configures.len());
        two.fixture.compositor.resize_drag(two.two.id, 60.0, 40.0);
        two.fixture.settle_for_ticks();
        assert_eq!(two.second.log(|log| log.configures.len()), configures);

        let again = map_again(&two.fixture, &two.second, "two");
        assert_eq!((again.moving, again.resizing, again.resize_edges, again.width), (false, false, 0, 200.0));
        press_on(&two.fixture, &two.first, &two.one);
    }
}

pub fn of_a_drag_target_is_not_dropped_on() {
    let two = Two::with_drag();
    two.hide_second();
    two.fixture.wait("the drag to leave", || two.second.log(|log| log.drag.last().is_some_and(|d| d == "leave")));
    two.fixture.compositor.pointer_button(BTN_LEFT, false);
    two.fixture.wait("the drag to end", || !two.fixture.drag.borrow().active);
    two.fixture.settle();
    assert_eq!(two.second.log(|log| log.dropped.clone()), Vec::<String>::new());
}

pub fn of_a_drag_source_leaves_the_drag_going() {
    let two = Two::with_drag();
    hide(&two.fixture, &two.first, "one");
    // An application may go on reporting the pointer for the window the button went down in.
    two.fixture.compositor.pointer_motion(two.one.id, 360.0, 60.0);
    two.expect_drop_on_second();
}

/// The text field keeps the keyboard, whatever becomes of the window that types into it.
pub fn of_an_input_method_ends_its_press_and_menu() {
    for with_menu in [false, true] {
        let two = Two::new();
        two.fixture.compositor.activate(two.one.id);
        let typist = input_method_client(&two.fixture);
        typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
        let keys = two.fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());
        if with_menu {
            open_menu(&two.fixture, &typist, &keys);
        }
        press_on(&two.fixture, &typist, &keys);
        hide(&two.fixture, &typist, "keys");
        wait_for_leave(&two.fixture, &typist);
        assert_eq!(typist.log(|log| log.popups_done), u32::from(with_menu));
        two.expect_first_has_the_keyboard();
        press_on(&two.fixture, &two.first, &two.one);
        two.fixture.compositor.pointer_button(BTN_LEFT, false);

        let keys = map_again(&two.fixture, &typist, "keys");
        press_on(&two.fixture, &typist, &keys);
        two.expect_first_has_the_keyboard();
    }
}

/// A menu in a hidden window would take the keys without being seen.
pub fn refuses_a_menu_in_the_hidden_window() {
    let two = Two::new();
    // The hidden window is another one of the client that is in use.
    two.second.run(|state, qh| state.show(qh, "three", 200, 100, BLUE));
    two.fixture.wait_for_toplevel("three", |t| !t.views.is_empty());
    hide(&two.fixture, &two.second, "three");
    press_on(&two.fixture, &two.second, &two.two);
    let entered = two.second.log(|log| log.keyboard_entered.clone());
    two.second.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, RED);
    });
    two.fixture.wait("the menu to be refused", || two.second.log(|log| log.popups_done == 1));
    two.fixture.settle();
    assert_eq!(two.second.log(|log| log.keyboard_entered.clone()), entered);
    assert!(two.fixture.toplevel("three").is_none());

    two.second.run(|state, _| state.close_popup());
    assert_eq!(map_again(&two.fixture, &two.second, "three").views.len(), 1);
}

/// One without a grab waits for the window.
pub fn keeps_a_popup_in_the_hidden_window_from_view() {
    let two = Two::new();
    two.hide_second();
    two.second.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, RED));
    two.fixture.settle();
    assert!(two.fixture.toplevel("two").is_none());
    two.expect_first_has_the_keyboard();
    map_again(&two.fixture, &two.second, "two");
    two.fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
}

/// How a window goes for good.
#[derive(Clone, Copy, Debug)]
enum End {
    Closed,
    /// Its surface stays.
    WithoutRole,
    Disconnected,
}

/// The same as for one that is hidden: the release may never be told, or late.
pub fn destroyed_window_releases_the_button_of_its_press() {
    for end in [End::Closed, End::WithoutRole, End::Disconnected] {
        for release_is_told in [false, true] {
            let mut two = Two::new();
            press_on(&two.fixture, &two.second, &two.two);
            match end {
                End::Closed => two.second.run(|state, _| state.close()),
                End::WithoutRole => two.second.run(|state, _| state.destroy_toplevel_role()),
                End::Disconnected => {
                    let idle = two.fixture.client();
                    drop(std::mem::replace(&mut two.second, idle));
                }
            }
            two.fixture.wait("the window to go", || two.fixture.toplevel("two").is_none());
            if let End::WithoutRole = end {
                wait_for_leave(&two.fixture, &two.second);
            }
            two.fixture.compositor.pointer_motion(two.one.id, 20.0, 20.0);
            if release_is_told {
                two.fixture.compositor.pointer_button(BTN_LEFT, false);
            }
            two.fixture.settle();
            let told = two.first.log(|log| log.pointer.clone());
            assert_eq!(told, [PointerEvent::Enter(20.0, 20.0)], "{end:?}, release told: {release_is_told}");
            press_on(&two.fixture, &two.first, &two.one);
        }
    }
}

pub fn destroyed_window_leaves_its_drag_going() {
    let two = Two::with_drag();
    two.first.run(|state, _| state.close());
    two.fixture.wait("the window to go", || two.fixture.toplevel("one").is_none());
    two.expect_drop_on_second();
}
