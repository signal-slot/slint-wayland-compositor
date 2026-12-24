//! Clients that use popups to get at the keys of others, or to keep the compositor busy.

use wayland_client::QueueHandle;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;
use wayland_protocols::xdg::shell::client::xdg_wm_base;

use super::client::{Client, State};
use super::{input_method_client, Fixture, BLUE, BTN_LEFT, KEY_A, RED};

/// How many popups can be nested.
const MAX_LEVELS: usize = 32;

/// Nests popups in each other, the first one in the window or in another popup. Returns the last.
fn nest(state: &State, qh: &QueueHandle<State>, parent: Option<&XdgSurface>, count: usize) -> XdgSurface {
    let mut last = parent.cloned();
    for _ in 0..count {
        let (_, xdg_surface) = state.new_xdg_surface(qh);
        state.make_popup(qh, &xdg_surface, last.as_ref());
        last = Some(xdg_surface);
    }
    last.expect("a popup")
}

/// Lets one client do something that must end it, and nobody else.
fn expect_end_of(error: xdg_wm_base::Error, attack: impl FnOnce(&mut State, &QueueHandle<State>) + Send + 'static) {
    let fixture = Fixture::new();
    let (healthy, one) = fixture.client_with_window("one", 50, 50, RED);
    let (hostile, _) = fixture.client_with_window("two", 50, 50, RED);
    hostile.run(attack);
    fixture.wait("the client to be disconnected", || !hostile.is_connected());
    let told = hostile.connection.protocol_error().expect("a protocol error");
    assert_eq!((told.object_interface.as_str(), told.code), ("xdg_wm_base", error as u32));
    fixture.wait("its window to go", || fixture.toplevel("two").is_none());

    healthy.run(|state, qh| state.paint(qh, 60, 60, BLUE));
    fixture.wait_for_toplevel("one", |t| t.width == 60.0);
    fixture.compositor.activate(one.id);
    fixture.compositor.key("a", true);
    fixture.wait("the key", || healthy.log(|log| log.keys == [(KEY_A, true)]));
}

pub fn does_not_get_the_keys() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, one) = fixture.client_with_window("one", 50, 50, RED);
    let (hostile, _) = fixture.client_with_window("two", 50, 50, RED);
    let ask_for_the_keys = |client: &Client| {
        client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 5, 5, 20, 20, BLUE);
        });
    };
    let type_and_check = |count: usize| {
        compositor.key("a", true);
        compositor.key("a", false);
        fixture.wait("the keys", || client.log(|log| log.keys.len() == count));
        assert_eq!(hostile.log(|log| log.keys.clone()), []);
        assert!(!hostile.log(|log| log.keyboard_focus));
    };

    // Nobody has the keyboard yet, and the serial is made up.
    ask_for_the_keys(&hostile);
    fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    compositor.activate(one.id);
    type_and_check(2);
    fixture.wait("the popup to be closed", || hostile.log(|log| log.popups_done == 1));

    // Somebody else has it.
    hostile.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("two", |t| t.views.len() == 1);
    ask_for_the_keys(&hostile);
    fixture.wait("the popup to be closed", || hostile.log(|log| log.popups_done == 2));
    type_and_check(4);
    assert!(hostile.is_connected());
}

pub fn checks_leave_menus_alone() {
    let fixture = Fixture::new();
    let compositor = &fixture.compositor;
    let (client, one) = fixture.client_with_window("one", 50, 50, RED);
    let has_views = |count: usize| fixture.wait_for_toplevel("one", |t| t.views.len() == count);
    let open = || {
        client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 5, 5, 20, 20, BLUE);
        });
    };

    // Opened with a key: the pointer is not there, and the serial is not that of a press.
    compositor.activate(one.id);
    fixture.wait("the focus", || client.log(|log| log.keyboard_focus));
    open();
    has_views(2);
    // From one menu to the next, without any input in between.
    client.run(|state, qh| {
        state.close_popup();
        state.open_popup(qh, 5, 5, 20, 20, BLUE);
    });
    fixture.settle();
    assert_eq!(client.log(|log| log.popups_done), 0);
    client.run(|state, _| state.close_popup());
    has_views(1);

    // With the pointer, and as many submenus as there can be. All name the press that opened
    // the first one.
    compositor.pointer_motion(one.id, 5.0, 5.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    compositor.pointer_button(BTN_LEFT, false);
    client.run(|state, qh| {
        let mut parent = None;
        for _ in 0..MAX_LEVELS {
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            let popup = state.make_popup(qh, &xdg_surface, parent.as_ref());
            state.grab_for(&popup);
            surface.commit();
            parent = Some(xdg_surface);
        }
    });
    fixture.settle();
    assert_eq!(client.log(|log| log.popups_done), 0);
    assert!(client.is_connected());

    // A click elsewhere closes them all.
    let (_other, two) = fixture.client_with_window("two", 50, 50, RED);
    compositor.pointer_motion(two.id, 5.0, 5.0);
    compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the menus to be closed", || client.log(|log| log.popups_done == MAX_LEVELS as u32));
    compositor.pointer_button(BTN_LEFT, false);

    // A surface can become a popup again once it is none anymore.
    client.run(|state, qh| {
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        state.make_popup(qh, &xdg_surface, None).destroy();
        xdg_surface.destroy();
        let xdg_surface = state.xdg_surface_of(qh, &surface);
        state.make_popup(qh, &xdg_surface, None);
        nest(state, qh, Some(&xdg_surface), MAX_LEVELS - 1);
    });
    fixture.settle();
    assert!(client.is_connected());
}

/// What `ShellSurfaceItem` does for a tap: the pointer is gone as soon as the finger is.
fn tap(fixture: &Fixture, client: &Client, id: u32) {
    let compositor = &fixture.compositor;
    let before = client.log(|log| log.pointer.len());
    compositor.activate(id);
    compositor.pointer_motion(id, 5.0, 5.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    compositor.pointer_leave();
    // Enter, press, release and leave.
    fixture.wait("the tap", || client.log(|log| log.pointer.len() >= before + 4));
}

fn open_menu(client: &Client) {
    client.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 5, 5, 20, 20, BLUE);
    });
}

pub fn checks_leave_menus_of_input_methods_alone() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 50, 50, RED);
    fixture.compositor.activate(one.id);
    let typist = input_method_client(&fixture);
    typist.run(|state, qh| state.show(qh, "keys", 50, 50, BLUE));
    let keys = fixture.wait_for_toplevel("keys", |t| !t.views.is_empty());

    tap(&fixture, &typist, keys.id);
    open_menu(&typist);
    fixture.wait_for_toplevel("keys", |t| t.views.len() == 2);
    fixture.settle();
    assert_eq!(typist.log(|log| log.popups_done), 0);

    // The keys still go where they went.
    fixture.compositor.key("a", true);
    fixture.wait("the key", || client.log(|log| log.keys == [(KEY_A, true)]));
    assert_eq!(typist.log(|log| log.keys.clone()), []);
}

/// The tap closes the menu of another window, which smithay would give the keyboard back to.
pub fn checks_leave_menus_after_a_tap_alone() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 50, 50, RED);
    let (second, two) = fixture.client_with_window("two", 50, 50, RED);
    tap(&fixture, &first, one.id);
    open_menu(&first);
    fixture.wait_for_toplevel("one", |t| t.views.len() == 2);

    // The motion of this tap is kept from the client by the grab, which the press ends.
    let compositor = &fixture.compositor;
    compositor.activate(two.id);
    compositor.pointer_motion(two.id, 5.0, 5.0);
    compositor.pointer_button(BTN_LEFT, true);
    compositor.pointer_button(BTN_LEFT, false);
    compositor.pointer_leave();
    fixture.wait("the first menu to be closed", || first.log(|log| log.popups_done == 1));
    first.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);

    open_menu(&second);
    fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    fixture.settle();
    assert_eq!(second.log(|log| log.popups_done), 0);
    compositor.key("a", true);
    fixture.wait("the key", || second.log(|log| log.keys == [(KEY_A, true)]));
}

pub fn is_its_own_parent() {
    expect_end_of(xdg_wm_base::Error::InvalidPopupParent, |state, qh| {
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        state.make_popup(qh, &xdg_surface, Some(&xdg_surface));
        surface.commit();
    });
}

pub fn are_the_parents_of_each_other() {
    expect_end_of(xdg_wm_base::Error::InvalidPopupParent, |state, qh| {
        let (first_surface, first) = state.new_xdg_surface(qh);
        let (second_surface, second) = state.new_xdg_surface(qh);
        state.make_popup(qh, &first, Some(&second));
        state.make_popup(qh, &second, Some(&first));
        first_surface.commit();
        second_surface.commit();
    });
}

pub fn are_nested_too_deep() {
    expect_end_of(xdg_wm_base::Error::InvalidPopupParent, |state, qh| {
        nest(state, qh, None, MAX_LEVELS + 1);
    });
}

/// Every chain is short enough when it is made. Then the first popup of one is made again, in
/// the last one of the other.
pub fn are_moved_below_others() {
    expect_end_of(xdg_wm_base::Error::InvalidPopupParent, |state, qh| {
        let deep = nest(state, qh, None, MAX_LEVELS - 1);
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        let popup = state.make_popup(qh, &xdg_surface, None);
        nest(state, qh, Some(&xdg_surface), MAX_LEVELS - 1);
        popup.destroy();
        xdg_surface.destroy();
        let xdg_surface = state.xdg_surface_of(qh, &surface);
        state.make_popup(qh, &xdg_surface, Some(&deep));
    });
}

/// The same without destroying the popup first.
pub fn is_made_twice() {
    expect_end_of(xdg_wm_base::Error::Role, |state, qh| {
        let (_, xdg_surface) = state.new_xdg_surface(qh);
        state.make_popup(qh, &xdg_surface, None);
        state.make_popup(qh, &xdg_surface, None);
    });
}
