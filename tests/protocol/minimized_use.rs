//! What ends when a window is minimized, by its client or by the UI: its item is hidden, so what the
//! user does next is meant for others. And what a menu keeps when its client takes its content away.

use std::sync::mpsc::channel;

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::Proxy as _;
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use crate::client::{Client, PointerEvent};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, KEY_A, RED, STATE_RESIZING};

const BTN_RIGHT: u32 = 0x111;
const PRESS: PointerEvent = PointerEvent::Button(BTN_LEFT, true);
const RELEASE: PointerEvent = PointerEvent::Button(BTN_LEFT, false);
const TYPED: [(u32, bool); 2] = [(KEY_A, true), (KEY_A, false)];
/// Where the second window is, seen from the first.
const LEFT: f32 = 300.0;

/// How the second window is hidden.
#[derive(Clone, Copy, Debug)]
enum Hiding {
    MinimizedByClient,
    MinimizedByUi,
    Refused,
}
use Hiding::*;

/// Two clients with a window each, next to each other. The second window is active.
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
        fixture.compositor.set_item_position(one.id, 0.0, 0.0);
        fixture.compositor.set_item_position(two.id, LEFT, 0.0);
        fixture.compositor.activate(one.id);
        fixture.compositor.activate(two.id);
        fixture.wait("the keyboard focus", || second.log(|log| log.keyboard_focus));
        Self { fixture, first, one, second, two }
    }

    /// Moves the pointer to a window and presses the button there.
    fn press_on(&self, client: &Client, toplevel: &Toplevel) {
        self.fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
        self.fixture.compositor.pointer_button(BTN_LEFT, true);
        self.fixture.wait("the press", || client.log(|log| log.pointer.last() == Some(&PRESS)));
    }

    fn hide_second(&self, how: Hiding) {
        match how {
            MinimizedByClient => self.second.run(|state, _| state.toplevel().set_minimized()),
            MinimizedByUi => self.fixture.compositor.set_minimized(self.two.id, true),
            // Too wide to be shown, and as high as before, so that it still is where the pointer is.
            Refused => self.second.run(|state, qh| state.paint(qh, 20000, 100, BLUE)),
        }
        self.fixture.wait("the window to be hidden", || self.fixture.toplevel("two").is_none_or(|t| t.minimized));
        self.fixture.wait_for_toplevel("one", |t| t.activated);
    }

    /// The window that is left gets a click as a whole, which nothing before it takes anything from.
    fn expect_first_gets_a_click(&self) {
        let compositor = &self.fixture.compositor;
        self.first.log.lock().unwrap().pointer.clear();
        compositor.pointer_motion(self.one.id, 20.0, 20.0);
        compositor.pointer_button(BTN_LEFT, true);
        compositor.pointer_button(BTN_LEFT, false);
        self.fixture.wait("the click", || self.first.log(|log| log.pointer.last() == Some(&RELEASE)));
        assert_eq!(self.first.log(|log| log.pointer.clone()), [PointerEvent::Enter(20.0, 20.0), PRESS, RELEASE]);
    }

    fn expect_first_has_the_keyboard(&self) {
        self.fixture.settle();
        for client in [&self.first, &self.second] {
            client.log.lock().unwrap().keys.clear();
        }
        self.fixture.compositor.key("a", true);
        self.fixture.compositor.key("a", false);
        self.fixture.wait("the keys", || self.first.log(|log| log.keys == TYPED));
        assert_eq!(self.second.log(|log| log.keys.clone()), []);
    }

    fn start_drag(&self, from: &Client, toplevel: &Toplevel) {
        self.press_on(from, toplevel);
        from.run(|state, qh| state.start_drag(qh, "dragged"));
        self.fixture.wait("the drag", || self.fixture.drag.borrow().active);
    }
}

/// Minimizes the window that has the pointer after something was begun there with it, and expects
/// that nothing is left of that. The UI may or may not tell that the button is up.
fn ends(pressed: bool, begin: impl Fn(&Two)) {
    for how in [MinimizedByClient, MinimizedByUi] {
        for told_release in [false, true] {
            let two = Two::new();
            let compositor = &two.fixture.compositor;
            let mut expected = vec![PointerEvent::Enter(10.0, 10.0)];
            if pressed {
                two.press_on(&two.second, &two.two);
                expected.push(PRESS);
            } else {
                compositor.pointer_motion(two.two.id, 10.0, 10.0);
            }
            two.fixture.wait("the pointer", || two.second.log(|log| log.pointer == expected));
            begin(&two);
            two.hide_second(how);
            two.fixture.wait_for_toplevel("two", |t| !t.moving && !t.resizing);

            compositor.pointer_axis(0.0, -60.0);
            if told_release {
                compositor.pointer_button(BTN_LEFT, false);
            }
            two.expect_first_gets_a_click();
            // The first client having its click says nothing about how far the second one has read.
            two.fixture
                .wait("the pointer to leave", || two.second.log(|log| log.pointer.contains(&PointerEvent::Leave)));
            two.fixture.settle();
            // No scrolling, and no release that would make a click of the press. A motion to where the
            // pointer is does no harm: smithay sends one when the pointer is taken away during a press.
            expected.push(PointerEvent::Leave);
            let mut told = two.second.log(|log| log.pointer.clone());
            told.retain(|event| *event != PointerEvent::Motion(10.0, 10.0));
            assert_eq!(told, expected, "{how:?}");
        }
    }
}

pub fn ends_a_press() {
    ends(true, |_| {});
}

pub fn ends_a_move() {
    ends(true, |two| {
        two.second.run(|state, _| state.start_move(0));
        two.fixture.wait_for_toplevel("two", |t| t.moving);
    });
}

pub fn ends_a_resize() {
    ends(true, |two| {
        two.second.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
        two.fixture.wait_for_toplevel("two", |t| t.resizing);
        two.fixture.compositor.resize_drag(two.two.id, 10.0, 10.0);
        let is_resizing = || two.second.log(|log| log.configures.last().unwrap().2.contains(&STATE_RESIZING));
        two.fixture.wait("the resize", is_resizing);
    });
}

pub fn is_not_scrolled() {
    ends(false, |_| {});
}

/// The UI minimizes the window for a press in it, and the window closes before the button is up, so
/// no item tells of the release. `ShellSurfaceItem` tells of the press after its `pressed` callback,
/// and so for a window that is minimized by then. The next press is one like any other.
pub fn leaves_no_press_when_it_closes() {
    for pressed_first in [true, false] {
        for next in [BTN_LEFT, BTN_RIGHT] {
            let two = Two::new();
            let compositor = &two.fixture.compositor;
            let mut expected = vec![PointerEvent::Enter(10.0, 10.0)];
            if pressed_first {
                two.press_on(&two.second, &two.two);
                expected.push(PRESS);
                two.hide_second(MinimizedByUi);
            } else {
                compositor.pointer_motion(two.two.id, 10.0, 10.0);
                two.fixture.wait("the pointer", || two.second.log(|log| log.pointer == expected));
                two.hide_second(MinimizedByUi);
                compositor.pointer_motion(two.two.id, 10.0, 10.0);
                compositor.pointer_button(BTN_LEFT, true);
            }
            two.fixture
                .wait("the pointer to leave", || two.second.log(|log| log.pointer.contains(&PointerEvent::Leave)));
            two.second.run(|state, _| state.close());
            two.fixture.wait("the window to go", || two.fixture.toplevel("two").is_none());
            two.fixture.settle();

            compositor.pointer_motion(two.one.id, 20.0, 20.0);
            compositor.pointer_button(next, true);
            compositor.pointer_button(next, false);
            two.fixture.settle();
            let click =
                [PointerEvent::Enter(20.0, 20.0), PointerEvent::Button(next, true), PointerEvent::Button(next, false)];
            let case = format!("pressed first: {pressed_first}, next button: {next:#x}");
            assert_eq!(two.first.log(|log| log.pointer.clone()), click, "{case}");
            // See `ends()` for the motion.
            expected.push(PointerEvent::Leave);
            let mut told = two.second.log(|log| log.pointer.clone());
            told.retain(|event| *event != PointerEvent::Motion(10.0, 10.0));
            assert_eq!(told, expected, "{case}");
        }
    }
}

/// The drag needs the release of the button that went down in the window.
pub fn leaves_its_drag_going() {
    for how in [MinimizedByClient, MinimizedByUi] {
        for is_over_target in [false, true] {
            let two = Two::new();
            let compositor = &two.fixture.compositor;
            two.start_drag(&two.second, &two.two);
            let move_to_target = || {
                // The window it comes from may have been under the drag and taken the text as well. Its
                // answer is not that of the target.
                two.fixture.settle();
                two.second.log.lock().unwrap().source.clear();
                // Like a UI, which reports the pointer to the window the button went down in.
                compositor.pointer_motion(two.two.id, 50.0 - LEFT, 60.0);
                two.fixture.wait("the drag over the target", || two.first.log(|log| !log.drag.is_empty()));
                // The target answers by saying that it takes the text, and then that it copies it.
                // Without that the release is no drop, so wait for the source to be told.
                let is_taken = || two.second.log(|log| log.source.last().is_some_and(|told| told == "action 1"));
                two.fixture.wait("the target to take the text", is_taken);
            };
            if is_over_target {
                move_to_target();
            }
            two.hide_second(how);
            two.fixture.settle();
            assert!(two.fixture.drag.borrow().active);
            if !is_over_target {
                move_to_target();
            }
            compositor.pointer_button(BTN_LEFT, false);
            two.fixture.wait("the drop", || two.first.log(|log| log.dropped == ["dragged"]));
            assert!(!two.fixture.drag.borrow().active);
        }
    }
}

/// The window under a drag is hidden. When the drag is over, smithay gives the pointer to what it was
/// over, and the compositor to a window that was left out because its data device is too old.
fn gets_no_pointer_after_a_drag(how: Hiding) {
    for version in [1, 3] {
        let two = Two::new();
        let compositor = &two.fixture.compositor;
        // The requests are on their way when this returns, so the compositor reads them as it settles.
        two.fixture.run_at_once(&two.second, move |state, qh| state.use_data_device_version(qh, version));
        two.fixture.settle();
        two.start_drag(&two.first, &two.one);
        compositor.pointer_motion(two.one.id, LEFT + 50.0, 60.0);
        two.fixture.settle();
        if version > 1 {
            two.fixture.wait("the drag over the window", || two.second.log(|log| !log.drag.is_empty()));
        }
        assert_eq!(two.second.log(|log| log.drag.len()), if version == 1 { 0 } else { 1 });

        two.hide_second(how);
        for pressed in [false, true, false] {
            compositor.pointer_button(BTN_LEFT, pressed);
        }
        two.fixture.settle();
        assert!(!two.fixture.drag.borrow().active);
        assert_eq!(two.second.log(|log| log.pointer.clone()), [], "{how:?}, version {version}");

        // Shown again, it gets the pointer like any other.
        two.second.run(|state, qh| state.paint(qh, 200, 100, BLUE));
        two.fixture.wait_for_toplevel("two", |t| t.width == 200.0 && !t.views.is_empty());
        compositor.activate(two.two.id);
        two.fixture.wait_for_toplevel("two", |t| t.activated && !t.minimized);
        compositor.pointer_motion(two.two.id, 30.0, 40.0);
        compositor.pointer_button(BTN_LEFT, true);
        let expected = [PointerEvent::Enter(30.0, 40.0), PRESS];
        two.fixture.wait("the pointer", || two.second.log(|log| log.pointer == expected));
    }
}

pub fn gets_no_pointer_after_a_drag_over_it() {
    gets_no_pointer_after_a_drag(MinimizedByClient);
    gets_no_pointer_after_a_drag(MinimizedByUi);
}

pub fn refused_gets_no_pointer_after_a_drag_over_it() {
    gets_no_pointer_after_a_drag(Refused);
}

pub fn opens_no_menu() {
    for how in [MinimizedByClient, MinimizedByUi] {
        let two = Two::new();
        two.press_on(&two.second, &two.two);
        two.fixture.compositor.pointer_button(BTN_LEFT, false);
        two.hide_second(how);
        two.second.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        two.fixture.wait("the menu to be closed", || two.second.log(|log| log.popups_done == 1));
        two.expect_first_has_the_keyboard();
    }
}

/// The client may open menus, as it has the active window, but not in the one that is hidden.
pub fn opens_no_menu_while_another_window_of_its_client_is_active() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    client.run(|state, qh| state.show(qh, "two", 200, 100, BLUE));
    let two = fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    fixture.compositor.activate(two.id);
    fixture.compositor.set_minimized(two.id, true);
    fixture.wait("the keyboard to come back", || client.log(|log| log.keyboard_entered.len() == 3));
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || client.log(|log| log.pointer.last() == Some(&RELEASE)));

    // In the window made last.
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 20, 30, 40, 20, BLUE);
    });
    fixture.settle();
    fixture.wait("the menu to be closed", || client.log(|log| log.popups_done == 1));
    client.log(|log| {
        assert_eq!(log.keyboard_entered.len(), 3);
        assert_eq!(log.keyboard_entered[2], log.keyboard_entered[0]);
        assert!(log.keyboard_focus);
    });
}

/// Has the second client open menus in each other for a click, and draw them.
fn open_menus(two: &Two, count: usize) -> Vec<WlSurface> {
    two.press_on(&two.second, &two.two);
    two.fixture.compositor.pointer_button(BTN_LEFT, false);
    let (tell, told) = channel();
    two.second.run(move |state, qh| {
        let mut menus = Vec::new();
        for _ in 0..count {
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            let popup = state.make_popup(qh, &xdg_surface, menus.last().map(|(_, parent)| parent));
            state.grab_for(&popup);
            surface.commit();
            menus.push((surface, xdg_surface));
        }
        tell.send(menus.into_iter().map(|(surface, _)| surface).collect::<Vec<_>>()).unwrap();
    });
    two.fixture.wait("the menus", || two.second.log(|log| log.popup_places.len() == count));
    let menus = told.recv().unwrap();
    let to_draw = menus.clone();
    two.second.run(move |state, qh| to_draw.iter().for_each(|menu| state.paint_on(qh, menu, (20, 20), |_, _| RED)));
    two.fixture.wait_for_toplevel("two", |t| t.views.len() == 1 + count);
    let last = menus.last().unwrap().id().protocol_id();
    two.fixture.wait("the keyboard", || two.second.log(|log| log.keyboard_entered.last() == Some(&last)));
    menus
}

fn empty(menu: &WlSurface) {
    menu.attach(None, 0, 0);
    menu.commit();
}

fn expect_window_has_the_keyboard(two: &Two) {
    let window = two.second.log(|log| log.keyboard_entered[0]);
    two.fixture.wait("the keyboard", || {
        two.second.log(|log| log.keyboard_entered.last() == Some(&window) && log.keyboard_focus)
    });
}

pub fn menu_without_content_gives_the_keyboard_back() {
    // In the second case the content is gone before the compositor gets to look at it.
    for at_once in [false, true] {
        let two = Two::new();
        let menu = open_menus(&two, 1).remove(0);
        if at_once {
            two.fixture.run_at_once(&two.second, move |state, qh| {
                empty(&menu);
                state.paint_on(qh, &menu, (20, 20), |_, _| BLUE);
                empty(&menu);
            });
        } else {
            two.second.run(move |_, _| empty(&menu));
        }
        two.fixture.wait_for_toplevel("two", |t| t.views.len() == 1);
        expect_window_has_the_keyboard(&two);
        // The keyboard is given back first, so the client can have read that and not yet this.
        two.fixture.wait("the menu to be closed", || two.second.log(|log| log.popups_done == 1));
    }
}

/// The keyboard stays with the client until none of its menus is shown, whichever goes first.
pub fn submenu_without_content_leaves_the_keyboard_to_its_menu() {
    for first_to_go in [1, 0] {
        let two = Two::new();
        let mut menus = open_menus(&two, 2);
        let submenu = menus[1].id().protocol_id();
        let menu = menus.remove(first_to_go);
        two.second.run(move |_, _| empty(&menu));
        two.fixture.wait_for_toplevel("two", |t| t.views.len() < 3);
        two.fixture.settle();
        two.second.log(|log| {
            assert_eq!(log.popups_done, 0);
            assert_eq!(log.keyboard_entered.last(), Some(&submenu));
            assert!(log.keyboard_focus);
        });

        let menu = menus.remove(0);
        two.second.run(move |_, _| empty(&menu));
        two.fixture.wait_for_toplevel("two", |t| t.views.len() == 1);
        expect_window_has_the_keyboard(&two);
    }
}

/// The submenu could be shown, but nobody would know what it belongs to.
pub fn menu_that_is_refused_closes_its_submenu() {
    let two = Two::new();
    let menu = open_menus(&two, 2).remove(0);
    // Wider than anything that is shown.
    two.second.run(move |state, qh| state.paint_on(qh, &menu, (20000, 1), |_, _| RED));
    two.fixture.wait("the menus to be closed", || two.second.log(|log| log.popups_done == 2));
    expect_window_has_the_keyboard(&two);
}
