//! Clients that use popups to get at the keys of others, or to keep the compositor busy.

use std::sync::atomic::Ordering;

use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::QueueHandle;
use wayland_protocols::xdg::shell::client::xdg_popup::XdgPopup;
use wayland_protocols::xdg::shell::client::xdg_surface::XdgSurface;
use wayland_protocols::xdg::shell::client::xdg_wm_base;

use super::client::{Client, State};
use super::hostile_devices::ALLOCATED;
use super::hostile_requests::Scene;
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

/// A popup with all it is made of.
struct Popup {
    surface: WlSurface,
    xdg_surface: XdgSurface,
    popup: XdgPopup,
}

impl Popup {
    /// In another popup, or in the window.
    fn new(state: &State, qh: &QueueHandle<State>, parent: Option<&Popup>) -> Self {
        let surface = state.compositor().create_surface(qh, ());
        Self::on(state, qh, surface, parent)
    }

    fn on(state: &State, qh: &QueueHandle<State>, surface: WlSurface, parent: Option<&Popup>) -> Self {
        let xdg_surface = state.xdg_surface_of(qh, &surface);
        let popup = state.make_popup(qh, &xdg_surface, parent.map(|parent| &parent.xdg_surface));
        Self { surface, xdg_surface, popup }
    }

    /// The surface stays, and can become a popup again.
    fn close(self) -> WlSurface {
        self.popup.destroy();
        self.xdg_surface.destroy();
        self.surface
    }

    fn close_and_destroy(self) {
        self.close().destroy();
    }
}

type Request = fn(&State, &QueueHandle<State>);

/// Surfaces that were a popup, or the parent of one, and are neither anymore.
pub fn are_made_again() {
    let cases: [Request; 7] = [
        |state, qh| {
            let mut surface = Popup::new(state, qh, None).close();
            for _ in 0..3 {
                surface = Popup::on(state, qh, surface, None).close();
            }
            Popup::on(state, qh, surface, None);
        },
        // The popups in it went first, all of them.
        |state, qh| {
            let parent = Popup::new(state, qh, None);
            let children = [(); 3].map(|_| Popup::new(state, qh, Some(&parent)));
            children.into_iter().for_each(|child| drop(child.close()));
            Popup::on(state, qh, parent.close(), None);
        },
        // The popup in it went last, and after its own surface.
        |state, qh| {
            let parent = Popup::new(state, qh, None);
            let child = Popup::new(state, qh, Some(&parent));
            let surface = parent.close();
            child.surface.destroy();
            child.popup.destroy();
            Popup::on(state, qh, surface, None);
        },
        // The popup in it is in another one now.
        |state, qh| {
            let [first, second] = [(); 2].map(|_| Popup::new(state, qh, None));
            let child = Popup::new(state, qh, Some(&first)).close();
            Popup::on(state, qh, child, Some(&second));
            Popup::on(state, qh, first.close(), None);
        },
        // The parent is gone altogether before the popup in it.
        |state, qh| {
            let parent = Popup::new(state, qh, None);
            let child = Popup::new(state, qh, Some(&parent));
            parent.close_and_destroy();
            let other = Popup::new(state, qh, None);
            Popup::on(state, qh, child.close(), Some(&other));
        },
        // Without a parent, and then with one.
        |state, qh| {
            let (surface, xdg_surface) = state.new_xdg_surface(qh);
            let positioner = state.positioner(qh);
            positioner.set_size(20, 20);
            positioner.set_anchor_rect(1, 1, 1, 1);
            let popup = xdg_surface.get_popup(None, &positioner, qh, ());
            let popup = Popup { surface, xdg_surface, popup };
            let child = Popup::new(state, qh, Some(&popup));
            child.close();
            Popup::on(state, qh, popup.close(), None);
        },
        // The two trade places.
        |state, qh| {
            let parent = Popup::new(state, qh, None);
            let child = Popup::new(state, qh, Some(&parent)).close();
            let parent = parent.close();
            let child = Popup::on(state, qh, child, None);
            Popup::on(state, qh, parent, Some(&child));
        },
    ];
    for case in cases {
        let scene = Scene::new();
        scene.send(move |state, qh, _| case(state, qh));
        scene.expect_not_disturbed();
    }
}

/// Which error the client gets. The words that go with it do not reach the tests, as
/// libwayland-client only prints them.
pub fn are_refused() {
    const IS_POPUP: xdg_wm_base::Error = xdg_wm_base::Error::Role;
    const IS_PARENT: xdg_wm_base::Error = xdg_wm_base::Error::InvalidPopupParent;
    const TOO_DEEP: xdg_wm_base::Error = xdg_wm_base::Error::InvalidPopupParent;
    let cases: [(xdg_wm_base::Error, Request); 10] = [
        (IS_POPUP, |state, qh| {
            let popup = Popup::new(state, qh, None);
            state.make_popup(qh, &popup.xdg_surface, None);
        }),
        // Again, after it was one before.
        (IS_POPUP, |state, qh| {
            let popup = Popup::on(state, qh, Popup::new(state, qh, None).close(), None);
            state.make_popup(qh, &popup.xdg_surface, None);
        }),
        // That it has popups comes second.
        (IS_POPUP, |state, qh| {
            let popup = Popup::new(state, qh, None);
            Popup::new(state, qh, Some(&popup));
            state.make_popup(qh, &popup.xdg_surface, None);
        }),
        (IS_PARENT, |state, qh| {
            let (_, xdg_surface) = state.new_xdg_surface(qh);
            state.make_popup(qh, &xdg_surface, Some(&xdg_surface));
        }),
        // It was none yet when it became the parent.
        (IS_PARENT, |state, qh| {
            let (_, xdg_surface) = state.new_xdg_surface(qh);
            let (_, child) = state.new_xdg_surface(qh);
            state.make_popup(qh, &child, Some(&xdg_surface));
            state.make_popup(qh, &xdg_surface, None);
        }),
        (IS_PARENT, |state, qh| {
            let parent = Popup::new(state, qh, None);
            Popup::new(state, qh, Some(&parent));
            Popup::on(state, qh, parent.close(), None);
        }),
        // One of the two in it is left.
        (IS_PARENT, |state, qh| {
            let parent = Popup::new(state, qh, None);
            let [first, _second] = [(); 2].map(|_| Popup::new(state, qh, Some(&parent)));
            first.close_and_destroy();
            Popup::on(state, qh, parent.close(), None);
        }),
        // The one in it has no surface anymore, but is there.
        (IS_PARENT, |state, qh| {
            let parent = Popup::new(state, qh, None);
            Popup::new(state, qh, Some(&parent)).surface.destroy();
            Popup::on(state, qh, parent.close(), None);
        }),
        // The one in it came from another popup.
        (IS_PARENT, |state, qh| {
            let [first, second] = [(); 2].map(|_| Popup::new(state, qh, None));
            let child = Popup::new(state, qh, Some(&first)).close();
            Popup::on(state, qh, child, Some(&second));
            Popup::on(state, qh, second.close(), None);
        }),
        (TOO_DEEP, |state, qh| drop(nest(state, qh, None, MAX_LEVELS + 1))),
    ];
    for (error, case) in cases {
        let scene = Scene::new();
        scene.send_too_much(move |state, qh, _| case(state, qh));
        scene.expect_error("xdg_wm_base", error as u32);
    }
}

/// A popup whose surface is gone already is in itself. With libwayland-server the client of such a
/// surface is not known anymore: the popup is refused, but the client is not told.
pub fn without_a_surface_is_its_own_parent() {
    let attack = |state: &mut State, qh: &QueueHandle<State>| {
        let (surface, xdg_surface) = state.new_xdg_surface(qh);
        surface.destroy();
        state.make_popup(qh, &xdg_surface, Some(&xdg_surface));
    };
    let scene = Scene::new();
    if cfg!(feature = "bind-wayland-display") {
        scene.send(move |state, qh, _| attack(state, qh));
        scene.expect_not_disturbed();
    } else {
        scene.send_too_much(move |state, qh, _| attack(state, qh));
        scene.expect_error("xdg_wm_base", xdg_wm_base::Error::InvalidPopupParent as u32);
    }
}

/// Nothing is remembered of the popups of clients that are gone, in whatever order they went and
/// whether or not the last one was refused.
pub fn of_clients_that_left_are_forgotten() {
    const CLIENTS: usize = 10;
    const PAIRS: usize = 300;
    /// What a surface takes in a table at the very least, the number of its object included.
    const BYTES: usize = 24;

    let fixture = Fixture::new();
    let visit = |is_refused: bool| {
        let (visitor, _) = fixture.client_with_window("visitor", 50, 50, RED);
        visitor.run(move |state, qh| {
            for i in 0..PAIRS {
                let parent = Popup::new(state, qh, None);
                let child = Popup::new(state, qh, Some(&parent));
                match i % 5 {
                    0 => parent.close_and_destroy(),
                    1 => child.close_and_destroy(),
                    2 => child.surface.destroy(),
                    3 => parent.surface.destroy(),
                    _ => {}
                }
            }
            state.paint(qh, 60, 60, RED);
        });
        fixture.wait_for_toplevel("visitor", |t| t.width == 60.0);
        if is_refused {
            visitor.run(|state, qh| {
                let parent = Popup::new(state, qh, None);
                let child = Popup::new(state, qh, Some(&parent));
                state.make_popup(qh, &child.xdg_surface, None);
            });
        } else {
            drop(visitor);
        }
        fixture.wait("the visitor to leave", || fixture.toplevel("visitor").is_none());
    };
    // Whatever is only allocated once is there after some.
    (0..4).for_each(|i| visit(i % 2 == 0));
    let before = ALLOCATED.load(Ordering::Relaxed);
    (0..CLIENTS).for_each(|i| visit(i % 2 == 0));
    // The threads of the visitors may still be about to end.
    let limit = before + CLIENTS * PAIRS * 2 * BYTES;
    fixture.wait("the memory of the popups to be freed", || ALLOCATED.load(Ordering::Relaxed) < limit);
}
