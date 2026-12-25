//! Where the pointer goes when what it was on is gone while it does not move: a subsurface, a popup
//! over an item that has moved since, or a window whose buffer is refused.

use std::sync::mpsc::channel;

use wayland_client::protocol::{wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use crate::client::PointerEvent::{Button, Enter, Leave};
use crate::client::{Client, PointerEvent};
use crate::{Fixture, Toplevel, BLUE, BTN_LEFT, RED};

const PRESS: PointerEvent = Button(BTN_LEFT, true);
const RELEASE: PointerEvent = Button(BTN_LEFT, false);

/// What the client was told about the pointer since the last time.
fn told(fixture: &Fixture, client: &Client) -> Vec<PointerEvent> {
    fixture.settle();
    std::mem::take(&mut client.log.lock().unwrap().pointer)
}

fn click(fixture: &Fixture) {
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
}

/// How the subsurface under the pointer goes.
#[derive(Debug, Clone, Copy)]
enum Destroyed {
    Surface,
    Role,
    /// With the subsurface it is in, by the surface or the role of that one.
    OuterSurface,
    OuterRole,
}

/// A window with a subsurface of 50x50 at 0,0, and if asked for another one in that. The inner
/// one is returned.
fn window_with_subsurfaces(fixture: &Fixture, nested: bool) -> (Client, Toplevel, Option<(WlSurface, WlSubsurface)>) {
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let (sender, receiver) = channel();
    client.run(move |state, qh| {
        state.add_subsurface(qh, 0, 0, 50, 50, BLUE);
        let inner = nested.then(|| {
            let outer = state.subsurface_surface().clone();
            let (inner, role) = state.subsurface_in(qh, &outer, (0, 0));
            inner.attach(Some(&state.small_buffer(qh, &state.pool(qh))), 0, 0);
            inner.commit();
            outer.commit();
            (inner, role)
        });
        state.commit();
        sender.send(inner).unwrap();
    });
    let views = if nested { 3 } else { 2 };
    let toplevel = fixture.wait_for_toplevel("one", |t| t.views.len() == views);
    (client, toplevel, receiver.recv().unwrap())
}

pub fn destroyed_subsurface_gives_way() {
    for destroyed in [Destroyed::Surface, Destroyed::Role, Destroyed::OuterSurface, Destroyed::OuterRole] {
        let fixture = Fixture::new();
        let nested = matches!(destroyed, Destroyed::OuterSurface | Destroyed::OuterRole);
        // Kept, so that the inner one stays what it is.
        let (client, toplevel, _inner) = window_with_subsurfaces(&fixture, nested);
        // Within the inner one, too, which has the size of a small buffer.
        let at = if nested { 1.0 } else { 10.0 };
        let entered = Enter(at.into(), at.into());
        fixture.compositor.pointer_motion(toplevel.id, at, at);
        assert_eq!(told(&fixture, &client), std::slice::from_ref(&entered));

        client.run(move |state, _| {
            match destroyed {
                Destroyed::Surface | Destroyed::OuterSurface => state.destroy_subsurface(),
                Destroyed::Role | Destroyed::OuterRole => state.destroy_subsurface_role(),
            }
            state.commit();
        });
        fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
        fixture.settle();
        click(&fixture);
        let mut events = told(&fixture, &client);
        // A surface that is destroyed is not told that the pointer left it.
        events.retain(|event| *event != Leave);
        assert_eq!(events, [entered, PRESS, RELEASE], "{destroyed:?}");
    }
}

/// The surface that got the press keeps the pointer until the button is up.
pub fn destroyed_subsurface_with_the_button_down() {
    let fixture = Fixture::new();
    let (client, toplevel, _) = window_with_subsurfaces(&fixture, false);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    assert_eq!(told(&fixture, &client), [Enter(10.0, 10.0), PRESS]);

    client.run(|state, _| {
        state.destroy_subsurface();
        state.commit();
    });
    fixture.wait_for_toplevel("one", |t| t.views.len() == 1);
    assert!(!told(&fixture, &client).iter().any(|event| matches!(event, Enter(..))));
    fixture.compositor.pointer_button(BTN_LEFT, false);
    assert_eq!(told(&fixture, &client).last(), Some(&Enter(10.0, 10.0)));
}

pub fn closed_popup_over_an_item_that_moved() {
    let fixture = Fixture::new();
    let (_first, one) = fixture.client_with_window("one", 200, 100, RED);
    let (second, two) = fixture.client_with_window("two", 200, 100, RED);
    fixture.compositor.set_item_position(one.id, 0.0, 0.0);
    fixture.compositor.set_item_position(two.id, 300.0, 0.0);
    second.run(|state, qh| state.open_popup(qh, 20, 30, 40, 20, BLUE));
    fixture.wait_for_toplevel("two", |t| t.views.len() == 2);
    fixture.compositor.pointer_motion(two.id, 30.0, 40.0);
    assert_eq!(told(&fixture, &second), [Enter(10.0, 10.0)]);

    fixture.compositor.set_item_position(two.id, 250.0, 0.0);
    second.run(|state, _| state.close_popup());
    fixture.wait_for_toplevel("two", |t| t.views.len() == 1);
    assert_eq!(told(&fixture, &second).last(), Some(&Enter(80.0, 40.0)));
}

/// The UI can hold on to the id of a window that is gone from it.
pub fn refused_window_is_not_given_the_pointer() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 200, 100, RED);
    let (second, two) = fixture.client_with_window("two", 200, 100, BLUE);
    // Wider than anything that is shown.
    second.run(|state, qh| state.paint(qh, 20000, 1, BLUE));
    fixture.wait("the window to go", || fixture.toplevel("two").is_none());
    fixture.compositor.pointer_motion(one.id, 5.0, 5.0);
    assert_eq!(told(&fixture, &first), [Enter(5.0, 5.0)]);

    // Within what the refused buffer covers.
    fixture.compositor.pointer_motion(two.id, 10.0, 0.5);
    click(&fixture);
    assert_eq!(told(&fixture, &second), []);
    assert_eq!(told(&fixture, &first), [Leave]);

    second.run(|state, qh| state.paint(qh, 200, 100, BLUE));
    fixture.wait_for_toplevel("two", |t| !t.views.is_empty());
    fixture.compositor.pointer_motion(two.id, 10.0, 10.0);
    assert_eq!(told(&fixture, &second), [Enter(10.0, 10.0)]);
}
