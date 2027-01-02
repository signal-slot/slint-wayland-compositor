//! What a component the compositor is bound to is told, and what it can ask for. Like in
//! `rebind.rs`, `ui::DragIcon` stands in for the component of an application.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use slint::{ComponentHandle, FilterModel, Model, ModelRc, PhysicalSize, SharedString, VecModel};
use slint_wayland_compositor::ui;

use super::client::PointerEvent;
use super::{
    client_with_text_field, wait_for_text_input, Fixture, BLUE, BTN_LEFT, KEY_A, RED, STATE_FULLSCREEN, STATE_MAXIMIZED,
};

fn bound(fixture: &Fixture) -> ui::DragIcon {
    let component = ui::DragIcon::new().expect("a component");
    component.window().set_size(PhysicalSize::new(800, 600));
    fixture.compositor.bind(&component);
    component
}

fn toplevels(ui: &ui::DragIcon) -> ModelRc<ui::WaylandToplevel> {
    ui.global::<ui::WaylandCompositor>().get_toplevels()
}

fn row(ui: &ui::DragIcon, title: &str) -> ui::WaylandToplevel {
    toplevels(ui).iter().find(|toplevel| toplevel.title == title).expect("a row for the window")
}

fn wait_for_row(fixture: &Fixture, ui: &ui::DragIcon, condition: impl Fn(&ui::WaylandToplevel) -> bool) {
    fixture.wait("the row", || toplevels(ui).iter().any(|toplevel| condition(&toplevel)));
}

/// How few of the rows for which `filter` is true there were when another row, or one of them,
/// was changed or put in. This is how to tell that a row was taken out and put back: of two
/// models that follow the rows, the one that is told first sees in the other what was before.
fn fewest_rows(
    ui: &ui::DragIcon,
    filter: impl Fn(&ui::WaylandToplevel) -> bool + 'static,
) -> (impl Fn() -> usize, impl Sized) {
    let fewest = Rc::new(Cell::new(usize::MAX));
    let counted = Rc::new(FilterModel::new(toplevels(ui), filter));
    let (seen, others) = (fewest.clone(), counted.clone());
    let first = FilterModel::new(toplevels(ui), move |_: &ui::WaylandToplevel| {
        seen.set(seen.get().min(others.row_count()));
        true
    });
    // They only follow the rows once somebody has looked.
    assert!(first.row_count() >= counted.row_count());
    fewest.set(counted.row_count());
    (move || fewest.get(), (first, counted))
}

/// The testing backend renders nothing and has no rendering notifier, like Slint's software
/// renderer and Qt.
pub fn says_why_there_are_no_buffers_on_the_gpu() {
    let fixture = Fixture::new();
    let reason = || fixture.compositor.gpu_buffers_unavailable_reason().expect("no buffers on the GPU");
    assert_eq!(reason(), "Slint has not told of rendering with OpenGL yet");
    let no_notifier = "Slint's renderer has no rendering notifier, as with the software renderer and Qt";
    let first = bound(&fixture);
    assert_eq!(reason(), no_notifier);
    fixture.compositor.bind(&first);
    assert_eq!(reason(), no_notifier, "the same window again");
    let _second = bound(&fixture);
    assert_eq!(reason(), no_notifier, "another window");
}

/// The items that show the windows have state, like where they are and the button that is down,
/// which would be lost with their rows.
pub fn rows_are_updated_in_place() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    let _two = fixture.client_with_window("two", 60, 60, BLUE);
    let ui = bound(&fixture);
    let views = row(&ui, "one").views;
    let (fewest, _following) = fewest_rows(&ui, |_| true);
    assert_eq!(fewest(), 2);

    client.run(|state, qh| state.paint(qh, 70, 80, BLUE));
    wait_for_row(&fixture, &ui, |t| (t.width, t.height) == (70.0, 80.0));
    assert_eq!(fewest(), 2, "the row was replaced");
    assert_eq!(row(&ui, "one").views, views, "the model of the views was replaced");
    let view = views.row_data(0).unwrap();
    assert_eq!((view.width, view.height), (70.0, 80.0));
    let pixel = view.image.to_rgba8_premultiplied().unwrap().as_slice()[0];
    assert_eq!((pixel.r, pixel.b), (0, 255));
}

pub fn row_goes_with_its_window() {
    let fixture = Fixture::new();
    let (one, _) = fixture.client_with_window("one", 50, 50, RED);
    let (two, _) = fixture.client_with_window("two", 60, 60, BLUE);
    let ui = bound(&fixture);
    let (fewest, _following) = fewest_rows(&ui, |t| t.title == "two");
    assert_eq!(fewest(), 1);

    one.run(|state, _| state.close());
    fixture.wait("the row to go", || toplevels(&ui).row_count() == 1);
    fixture.settle();
    assert_eq!(fewest(), 1, "the row of the other window went, and that of this one shows it now");
    // The other window has another place now, and is still followed.
    two.run(|state, qh| state.paint(qh, 70, 80, RED));
    wait_for_row(&fixture, &ui, |t| t.title == "two" && t.width == 70.0);
    assert_eq!(toplevels(&ui).row_count(), 1);
}

pub fn rows_tell_what_the_window_is_like() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let ui = bound(&fixture);

    // Views come and go.
    client.run(|state, qh| state.open_popup(qh, -20, -30, 40, 20, BLUE));
    wait_for_row(&fixture, &ui, |t| t.views.row_count() == 2);
    let told = row(&ui, "one");
    assert_eq!((told.input_x, told.input_y, told.input_width, told.input_height), (-20.0, -30.0, 220.0, 130.0));
    assert!(told.views.row_data(1).unwrap().popup);
    client.run(|state, _| state.close_popup());
    wait_for_row(&fixture, &ui, |t| t.views.row_count() == 1);

    client.run(|state, _| state.toplevel().set_maximized());
    wait_for_row(&fixture, &ui, |t| t.maximized && !t.fullscreen);
    client.run(|state, _| {
        state.toplevel().unset_maximized();
        state.toplevel().set_fullscreen(None);
    });
    wait_for_row(&fixture, &ui, |t| t.fullscreen && !t.maximized);

    fixture.compositor.pointer_motion(one.id, 190.0, 90.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    client.run(|state, _| {
        state.start_resize(wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge::BottomRight)
    });
    wait_for_row(&fixture, &ui, |t| t.resizing && t.resize_edges == 10);
}

pub fn callbacks_reach_the_clients() {
    let fixture = Fixture::new();
    let (client, one) = client_with_text_field(&fixture);
    let (_second, two) = fixture.client_with_window("two", 60, 60, BLUE);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    let id = one.id as i32;
    let has = |state: u32| client.log(|log| log.configures.last().is_some_and(|c| c.2.contains(&state)));

    global.invoke_activate(two.id as i32);
    wait_for_row(&fixture, &ui, |t| t.id == two.id as i32 && t.activated);
    global.invoke_activate(id);
    wait_for_row(&fixture, &ui, |t| t.id == id && t.activated);

    global.invoke_set_maximized(id, true);
    fixture.wait("the client to be maximized", || has(STATE_MAXIMIZED) && !has(STATE_FULLSCREEN));
    global.invoke_set_maximized(id, false);
    global.invoke_set_fullscreen(id, true);
    fixture.wait("the client to be fullscreen", || has(STATE_FULLSCREEN) && !has(STATE_MAXIMIZED));

    global.invoke_key("a".into(), true);
    global.invoke_keys_released();
    fixture.wait("the keys", || client.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));

    global.invoke_pointer_moved(id, 10.0, 20.0);
    global.invoke_pointer_scrolled(40.0, 0.0);
    // 0 is vertical, 1 horizontal.
    fixture.wait("the pointer", || {
        client.log(|log| log.pointer == [PointerEvent::Enter(10.0, 20.0), PointerEvent::Axis(1, -10.0)])
    });

    // The program gets its arguments as they are. A shell would make two of this one.
    let name = format!("a b-{}", std::process::id());
    let file = Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join(name);
    let argument = SharedString::from(file.to_str().unwrap());
    global.invoke_launch_program("touch".into(), ModelRc::new(VecModel::from(vec![argument])));
    fixture.wait("the file", || file.exists());
}

/// `.slint` code has no other numbers than signed ones.
pub fn negative_numbers_for_text_fields() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    client.run(|state, _| {
        state.text_inputs[0].set_surrounding_text("abcd".into(), 2, 2);
        state.text_inputs[0].commit();
    });
    fixture.settle();
    client.log.lock().unwrap().text_input.clear();

    // Nothing to delete, nothing on the one side, and no cursor.
    global.invoke_delete_surrounding_text(-1, -1);
    global.invoke_delete_surrounding_text(1, -1);
    global.invoke_set_preedit_text("ab".into(), -1);
    wait_for_text_input(&fixture, &client, &["delete 1 0", "done 2", "preedit \"ab\" -1 -1", "done 2"]);
}

/// The UI answers a change of its window with sizes for the clients before there is a frame.
pub fn sizes_come_with_the_bounds_of_the_window() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 50, 50, RED);
    let ui = bound(&fixture);
    let configures = || client.log(|log| log.configures.len());
    let bounds = || client.log(|log| log.bounds.last().map(|&(_, width, height)| (width, height)));
    let resize = |ui: &ui::DragIcon, width, height| {
        ui.global::<ui::WaylandCompositor>().invoke_resize(toplevel.id as i32, width, height);
    };
    let before = configures();
    ui.window().set_size(PhysicalSize::new(480, 320));
    resize(&ui, 480.0, 300.0);
    fixture.wait("a configure", || configures() > before);
    assert_eq!(bounds(), Some((480, 320)));

    let before = configures();
    resize(&ui, 480.0, 300.0);
    fixture.settle();
    assert_eq!(configures(), before, "nothing has changed");

    // The UI bound before may still ask for sizes, but its window is not the screen anymore.
    let _second = bound(&fixture);
    resize(&ui, 400.0, 200.0);
    fixture.wait("a configure", || configures() > before);
    assert_eq!(bounds(), Some((800, 600)));
}
