//! Binding a compositor more than once. `ui::DragIcon` stands in for the component of an
//! application: it has the `WaylandCompositor` global, and nothing here looks at a window.

use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, PhysicalSize};
use slint_wayland_compositor::{ui, Compositor};

use super::client::PointerEvent;
use super::{
    client_with_text_field, drag_with_icon, input_method_client, run_event_loop_for, Fixture, BLUE, BTN_LEFT, RED,
};

fn component(width: u32, height: u32) -> ui::DragIcon {
    let component = ui::DragIcon::new().expect("a component");
    component.window().set_size(PhysicalSize::new(width, height));
    component
}

fn toplevels(component: &ui::DragIcon) -> ModelRc<ui::WaylandToplevel> {
    component.global::<ui::WaylandCompositor>().get_toplevels()
}

fn titles(component: &ui::DragIcon) -> Vec<String> {
    toplevels(component).iter().map(|toplevel| toplevel.title.to_string()).collect()
}

/// Binds in place of the handler of the fixture, which knows by then that the clients have
/// drawn. They draw nothing more after that.
fn bind(compositor: &Compositor, component: &ui::DragIcon, expected: &[&str]) {
    compositor.bind(component);
    assert_eq!(titles(component), expected);
    assert!(toplevels(component).iter().all(|toplevel| toplevel.views.row_count() == 1));
}

pub fn same_component_keeps_quiet_windows() {
    let fixture = Fixture::new();
    let _one = fixture.client_with_window("one", 50, 50, RED);
    let (two, _) = fixture.client_with_window("two", 60, 60, BLUE);
    let ui = component(300, 200);
    bind(&fixture.compositor, &ui, &["one", "two"]);
    let before = toplevels(&ui);
    bind(&fixture.compositor, &ui, &["one", "two"]);
    assert_eq!(before.row_count(), 0);

    // The new model goes on to follow the clients.
    drop(two);
    fixture.wait("the window to go", || titles(&ui) == ["one"]);
}

pub fn other_component_takes_over() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    let first = component(300, 200);
    let second = component(500, 400);
    let sizes = || client.log(|log| log.output_sizes.clone());
    bind(&fixture.compositor, &first, &["one"]);
    fixture.wait("the size of the first window", || sizes().last() == Some(&(300, 200)));
    bind(&fixture.compositor, &second, &["one"]);
    assert_eq!(titles(&first), [""; 0]);
    fixture.wait("the size of the second window", || sizes().last() == Some(&(500, 400)));

    // The first window can change as it likes. The timer looks at the size every 200 ms.
    let told = sizes().len();
    first.window().set_size(PhysicalSize::new(310, 210));
    run_event_loop_for(Duration::from_millis(500));
    assert_eq!(sizes()[told..], []);
    second.window().set_size(PhysicalSize::new(510, 410));
    fixture.wait("the new size of the second window", || sizes().last() == Some(&(510, 410)));
    assert_eq!(sizes().len(), told + 1);

    let other = fixture.client();
    other.run(|state, qh| state.show(qh, "two", 60, 60, BLUE));
    fixture.wait("the other window", || titles(&second) == ["one", "two"]);
    drop(client);
    fixture.wait("the window to go", || titles(&second) == ["two"]);
    assert_eq!(titles(&first), [""; 0]);
}

pub fn new_component_after_the_first_is_gone() {
    let fixture = Fixture::new();
    let _client = fixture.client_with_window("one", 50, 50, RED);
    let first = component(300, 200);
    bind(&fixture.compositor, &first, &["one"]);
    let gone = first.as_weak();
    drop(first);
    assert!(gone.upgrade().is_none());
    fixture.settle();
    bind(&fixture.compositor, &component(500, 400), &["one"]);
}

pub fn component_learns_about_everything_that_goes_on() {
    let fixture = Fixture::new();
    let (client, toplevel) = client_with_text_field(&fixture);
    let _keyboard = input_method_client(&fixture);
    client.run(|state, qh| state.inhibit_idle(qh));
    fixture.compositor.set_item_position(toplevel.id, 100.0, 50.0);
    drag_with_icon(&fixture, &client, &toplevel);
    fixture.wait("the input method and the inhibitor", || {
        fixture.compositor.input_method_connected() && fixture.compositor.idle_inhibited()
    });

    let first = component(300, 200);
    let second = component(300, 200);
    for ui in [&first, &second] {
        bind(&fixture.compositor, ui, &["one"]);
        let global = ui.global::<ui::WaylandCompositor>();
        assert!(global.get_idle_inhibited() && global.get_input_method_connected());
        assert!(global.get_text_input_active());
        assert_eq!(global.get_text_input_toplevel(), toplevel.id as i32);
        assert!(global.get_drag_active());
        assert_eq!((global.get_drag_icon_width(), global.get_drag_icon_height()), (40.0, 20.0));
        assert_eq!((global.get_drag_x(), global.get_drag_y()), (110.0, 60.0));
    }

    // What ended while another component was bound is not left over in the first.
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.compositor.pointer_motion(toplevel.id, 20.0, 20.0);
    fixture.wait("the pointer to be back", || {
        client.log(|log| matches!(log.pointer.last(), Some(PointerEvent::Enter(..) | PointerEvent::Motion(..))))
    });
    client.run(|state, qh| {
        state.set_cursor(qh, None);
        state.destroy_idle_inhibitor();
    });
    fixture.wait("the cursor to go", || second.global::<ui::WaylandCompositor>().get_cursor_name() == "none");
    fixture.wait("idling to be allowed", || !fixture.compositor.idle_inhibited());
    bind(&fixture.compositor, &first, &["one"]);
    let global = first.global::<ui::WaylandCompositor>();
    assert_eq!(global.get_cursor_name(), "none");
    assert!(!global.get_drag_active() && !global.get_idle_inhibited());
}

/// The order of the windows is that in which they appeared, not that in which they were made.
pub fn keeps_the_order_the_windows_appeared_in() {
    let fixture = Fixture::new();
    let ui = component(300, 200);
    bind(&fixture.compositor, &ui, &[]);

    let early = fixture.client();
    early.run(|state, qh| {
        state.show(qh, "early", 50, 50, RED);
        state.withhold_content();
    });
    let late = fixture.client();
    late.run(|state, qh| state.show(qh, "late", 60, 60, BLUE));
    fixture.wait("the window made last", || titles(&ui) == ["late"]);
    early.run(|state, qh| state.paint(qh, 50, 50, RED));
    fixture.wait("the window made first", || titles(&ui).len() == 2);
    bind(&fixture.compositor, &ui, &["late", "early"]);

    // A window that was hidden appears anew.
    late.run(|state, _| {
        state.withhold_content();
        state.surface().attach(None, 0, 0);
        state.commit();
    });
    fixture.wait("the window to hide", || titles(&ui) == ["early"]);
    let configures = late.log(|log| log.configures.len());
    late.run(|state, _| state.commit());
    fixture.wait("the configure", || late.log(|log| log.configures.len()) > configures);
    late.run(|state, qh| state.paint(qh, 60, 60, BLUE));
    fixture.wait("the window to be back", || titles(&ui).len() == 2);
    bind(&fixture.compositor, &ui, &["early", "late"]);
}

/// The size and the scale of a window change together when its host changes the scale. Clients
/// are never told the new size along with the old scale.
pub fn scale_and_size_are_told_together() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 50, 50, RED);
    let ui = component(300, 200);
    bind(&fixture.compositor, &ui, &["one"]);
    let outputs = || client.log(|log| (log.output_sizes.clone(), log.output_scale));
    fixture.wait("the size of the window", || outputs().0.last() == Some(&(300, 200)));

    let told = outputs().0.len();
    ui.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
    fixture.wait("the new scale", || outputs().1 == 2);
    fixture.settle();
    // In pixels, which are as many as before.
    assert!(outputs().0[told..].iter().all(|size| *size == (300, 200)), "{:?}", &outputs().0[told..]);

    // The bounds of a window are in logical pixels, of which there are half as many.
    fixture.compositor.resize(toplevel.id, 120.0, 80.0);
    fixture.wait("the bounds of the new size", || {
        client.log(|log| log.bounds.last().is_some_and(|&(_, width, height)| (width, height) == (150, 100)))
    });
}
