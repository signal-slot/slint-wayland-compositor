//! What a bound UI still has of an image that is gone. When it goes just before Slint renders,
//! elements that are about to disappear are drawn once more, so nothing may be left in their
//! properties. Like in `rebind.rs`, `ui::DragIcon` stands in for the component of an application.

use slint::{ComponentHandle, Model, ModelRc};
use slint_wayland_compositor::ui;

use crate::client::Client;
use crate::{drag_with_icon, Fixture, BLUE, BTN_LEFT, RED};

fn bound(fixture: &Fixture) -> ui::DragIcon {
    let component = ui::DragIcon::new().expect("a component");
    fixture.compositor.bind(&component);
    component
}

/// Width and height of an image in pixels, zero if it is empty.
fn size(image: slint::Image) -> (u32, u32) {
    (image.size().width, image.size().height)
}

pub fn cursor_is_empty_without_its_image() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.wait("the pointer", || client.log(|log| !log.pointer.is_empty()));

    let becomes = |name: &str, change: fn(&Client)| {
        client.run(|state, qh| state.set_cursor(qh, Some((8, BLUE, 0))));
        fixture.wait("the image", || global.get_cursor_name().is_empty() && size(global.get_cursor_image()) == (8, 8));
        change(&client);
        fixture.wait("another cursor", || global.get_cursor_name() == name);
        assert_eq!(size(global.get_cursor_image()), (0, 0), "the image is left with the cursor {name}");
    };
    // The client wants none, or its surface has no content anymore.
    becomes("none", |client| client.run(|state, qh| state.set_cursor(qh, None)));
    becomes("none", |client| {
        client.run(|state, _| {
            state.cursor_surface().attach(None, 0, 0);
            state.cursor_surface().commit();
        })
    });
    // The surface is gone.
    becomes("default", |client| client.run(|state, _| state.cursor_surface().destroy()));
}

pub fn drag_icon_is_empty_after_the_drag() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    // Before the UI is bound, as this waits for the handler of the fixture.
    drag_with_icon(&fixture, &client, &toplevel);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    assert!(global.get_drag_active());
    assert_eq!(size(global.get_drag_icon()), (40, 20));

    // Without content, while the drag goes on.
    client.run(|state, _| state.remove_drag_icon(false));
    fixture.wait("the icon to go", || global.get_drag_icon_width() == 0.0);
    assert!(global.get_drag_active());
    assert_eq!(size(global.get_drag_icon()), (0, 0));

    client.run(|state, qh| state.paint_drag_icon(qh, (0, 0), 30, 30, BLUE));
    fixture.wait("the icon to come back", || size(global.get_drag_icon()) == (30, 30));
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drag to end", || !global.get_drag_active());
    assert_eq!(size(global.get_drag_icon()), (0, 0));
}

pub fn views_go_with_their_toplevel() {
    let fixture = Fixture::new();
    let (closed, _) = fixture.client_with_window("closed", 50, 50, RED);
    let (unmapped, _) = fixture.client_with_window("unmapped", 60, 60, BLUE);
    let _stays = fixture.client_with_window("stays", 70, 70, RED);
    let ui = bound(&fixture);
    let toplevels = ui.global::<ui::WaylandCompositor>().get_toplevels();
    // What the item of the toplevel has.
    let views_of = |title: &str| -> ModelRc<ui::WaylandView> {
        toplevels.iter().find(|toplevel| toplevel.title == title).expect("a row for the window").views
    };
    let views = ["closed", "unmapped", "stays"].map(views_of);
    let counts = || views.each_ref().map(|views| views.row_count());
    assert_eq!(counts(), [1, 1, 1]);

    closed.run(|state, _| state.close());
    fixture.wait("the closed window to go", || toplevels.row_count() == 2);
    assert_eq!(counts(), [0, 1, 1]);
    unmapped.run(|state, _| {
        state.withhold_content();
        state.surface().attach(None, 0, 0);
        state.commit();
    });
    fixture.wait("the window without content to go", || toplevels.row_count() == 1);
    assert_eq!(counts(), [0, 0, 1]);
}
