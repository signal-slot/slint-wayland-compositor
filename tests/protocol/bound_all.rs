//! Every property and callback of `WaylandCompositor` that `bind()` connects, as `.slint` code
//! sees them. `bound_ui.rs` has the rest of what a bound component is told. Like there,
//! `ui::DragIcon` stands in for the component of an application. Numbers that are easily mixed
//! up, like a width and a height, differ here.

use std::cell::RefCell;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::rc::Rc;

use slint::{ComponentHandle, FilterModel, Model, ModelRc, PhysicalSize};
use slint_wayland_compositor::ui;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{ContentHint, ContentPurpose};
use wayland_protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;

use super::client::{Client, PointerEvent};
use super::{client_with_text_field, drag_with_icon, wait_for_text_input, Fixture, BLUE, BTN_LEFT, KEY_A, RED};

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

pub fn rows_tell_whose_the_window_is() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let ui = bound(&fixture);
    assert_eq!(ui.global::<ui::WaylandCompositor>().get_socket_name(), fixture.compositor.socket_name());
    let told = row(&ui, "one");
    assert_eq!((told.id, told.pid), (one.id as i32, std::process::id() as i32));
    assert_eq!(told.app_id, "test");
    assert!(!told.input_method && !told.server_decorated && !told.moving && !told.minimized);

    client.run(|state, qh| state.set_decoration(qh, Some(false)));
    wait_for_row(&fixture, &ui, |t| t.server_decorated);
    client.run(|state, qh| state.set_decoration(qh, Some(true)));
    wait_for_row(&fixture, &ui, |t| !t.server_decorated);

    let (ours, theirs) = UnixStream::pair().unwrap();
    fixture.compositor.add_input_method(ours).unwrap();
    let typist = Client::from_stream(theirs);
    typist.run(|state, qh| state.show(qh, "keys", 300, 80, BLUE));
    wait_for_row(&fixture, &ui, |t| t.title == "keys" && t.input_method);
    assert!(!row(&ui, "one").input_method);
}

/// The other windows keep their rows, and so their items, when one goes.
pub fn the_row_that_goes_is_that_of_the_window() {
    let fixture = Fixture::new();
    let (_first, _) = fixture.client_with_window("first", 200, 100, RED);
    let (_second, _) = fixture.client_with_window("second", 200, 100, BLUE);
    let (third, last) = fixture.client_with_window("third", 200, 100, RED);
    let ui = bound(&fixture);
    // Rows are only written when they differ: with the active window gone, another becomes active.
    fixture.compositor.activate(last.id);
    wait_for_row(&fixture, &ui, |t| t.title == "third" && t.activated);
    let titles_in = |rows: &ModelRc<ui::WaylandToplevel>| rows.iter().map(|t| t.title.to_string()).collect::<Vec<_>>();
    assert_eq!(titles_in(&toplevels(&ui)), ["first", "second", "third"]);
    // The filter is asked about every row that changes, right after that. Later changes in the
    // same turn would put the rows right again.
    let steps = Rc::new(RefCell::new(Vec::new()));
    let (seen, model) = (steps.clone(), toplevels(&ui));
    let watching = FilterModel::new(toplevels(&ui), move |_| {
        seen.borrow_mut().push(titles_in(&model));
        true
    });
    assert_eq!(watching.row_count(), 3);
    steps.borrow_mut().clear();
    drop(third);
    fixture.wait("the window to go", || toplevels(&ui).row_count() == 2);
    fixture.wait("the others to be told", || !steps.borrow().is_empty());
    assert!(steps.borrow().iter().all(|rows| *rows == ["first", "second"]), "{:?}", steps.borrow());
}

pub fn rows_tell_what_is_done_with_the_window() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let ui = bound(&fixture);
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
    client.run(|state, _| state.start_move(state.button_serial()));
    wait_for_row(&fixture, &ui, |t| t.moving && !t.resizing);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    wait_for_row(&fixture, &ui, |t| !t.moving);

    client.run(|state, _| state.toplevel().set_minimized());
    wait_for_row(&fixture, &ui, |t| t.minimized);
    fixture.compositor.activate(one.id);
    wait_for_row(&fixture, &ui, |t| !t.minimized);

    // Views are where the client has them, in the size it gave them.
    client.run(|state, qh| state.open_popup(qh, -20, -30, 40, 25, BLUE));
    wait_for_row(&fixture, &ui, |t| t.views.row_count() == 2);
    // The window is as large as before, only its input area reaches to the popup.
    assert_eq!((row(&ui, "one").width, row(&ui, "one").height), (200.0, 100.0));
    let popup = row(&ui, "one").views.row_data(1).unwrap();
    assert_eq!((popup.x, popup.y, popup.width, popup.height), (-20.0, -30.0, 40.0, 25.0));
    assert!(popup.popup && !row(&ui, "one").views.row_data(0).unwrap().popup);
}

pub fn cursor_is_told_with_its_size_and_hotspot() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    assert_eq!(global.get_cursor_name(), "default");
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.wait("the pointer", || client.log(|log| !log.pointer.is_empty()));

    client.run(|state, qh| {
        state.set_cursor(qh, Some((8, BLUE, 0)));
        state.paint_on(qh, state.cursor_surface(), (24, 16), |_, _| BLUE);
        state.set_hotspot(5, 7);
    });
    fixture.wait("the cursor", || global.get_cursor_hotspot_x() == 5.0);
    assert_eq!(global.get_cursor_name(), "");
    assert_eq!(global.get_cursor_hotspot_y(), 7.0);
    assert_eq!((global.get_cursor_width(), global.get_cursor_height()), (24.0, 16.0));
    let image = global.get_cursor_image().size();
    assert_eq!((image.width, image.height), (24, 16));
}

pub fn text_field_is_told_with_its_place_and_purpose() {
    let fixture = Fixture::new();
    let (client, one) = client_with_text_field(&fixture);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    assert!(global.get_text_input_active() && !global.get_text_input_sensitive());
    assert_eq!(global.get_text_input_purpose(), "normal");
    let place = || {
        let position = (global.get_text_input_x(), global.get_text_input_y());
        (position, (global.get_text_input_width(), global.get_text_input_height()))
    };

    client.run(|state, _| {
        state.text_inputs[0].set_cursor_rectangle(50, 40, 2, 16);
        state.text_inputs[0].set_content_type(ContentHint::None, ContentPurpose::Password);
        state.text_inputs[0].commit();
    });
    fixture.wait("the purpose", || global.get_text_input_purpose() == "password");
    assert_eq!(place(), ((50.0, 40.0), (2.0, 16.0)));
    assert!(global.get_text_input_sensitive());
    assert_eq!(global.get_text_input_toplevel(), one.id as i32);

    client.run(|state, _| {
        state.text_inputs[0].disable();
        state.text_inputs[0].commit();
    });
    fixture.wait("the text field to go", || !global.get_text_input_active());
    assert_eq!(place(), ((0.0, 0.0), (0.0, 0.0)));
    assert!(!global.get_text_input_sensitive());
    assert_eq!(global.get_text_input_toplevel(), 0);
}

pub fn drag_is_told_with_the_place_of_its_icon() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    drag_with_icon(&fixture, &client, &one);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    global.invoke_item_moved(one.id as i32, 100.0, 50.0);
    client.run(|state, qh| state.paint_drag_icon(qh, (-5, -7), 30, 20, BLUE));
    fixture.wait("the icon", || global.get_drag_icon_width() == 30.0);
    assert_eq!(global.get_drag_icon_height(), 20.0);
    assert_eq!((global.get_drag_icon_offset_x(), global.get_drag_icon_offset_y()), (-5.0, -7.0));

    global.invoke_pointer_moved(one.id as i32, 12.0, 33.0);
    assert_eq!((global.get_drag_x(), global.get_drag_y()), (112.0, 83.0));
}

pub fn callbacks_about_windows_reach_the_clients() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    let id = one.id as i32;

    global.invoke_resize(id, 320.0, 240.0);
    wait_for_row(&fixture, &ui, |t| (t.width, t.height) == (320.0, 240.0));

    global.invoke_set_minimized(id, true);
    assert!(row(&ui, "one").minimized);
    global.invoke_set_minimized(id, false);
    assert!(!row(&ui, "one").minimized);

    global.invoke_pointer_moved(id, 310.0, 230.0);
    global.invoke_pointer_button(BTN_LEFT as i32, true);
    fixture.wait("the button", || client.log(|log| log.pointer.last() == Some(&PointerEvent::Button(BTN_LEFT, true))));
    client.run(|state, _| state.start_resize(ResizeEdge::BottomRight));
    wait_for_row(&fixture, &ui, |t| t.resizing);
    global.invoke_resize_dragged(id, 30.0, -10.0);
    wait_for_row(&fixture, &ui, |t| (t.width, t.height) == (350.0, 230.0));
    global.invoke_pointer_button(BTN_LEFT as i32, false);
    wait_for_row(&fixture, &ui, |t| !t.resizing);

    global.invoke_close(id);
    fixture.wait("the request to close", || client.log(|log| log.close_requested));
}

pub fn pointer_callbacks_reach_the_clients() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    global.invoke_pointer_moved(one.id as i32, 10.0, 20.0);
    global.invoke_pointer_button(BTN_LEFT as i32, true);
    global.invoke_pointer_button(BTN_LEFT as i32, false);
    global.invoke_pointer_scrolled(0.0, -60.0);
    global.invoke_pointer_left();
    let expected = [
        PointerEvent::Enter(10.0, 20.0),
        PointerEvent::Button(BTN_LEFT, true),
        PointerEvent::Button(BTN_LEFT, false),
        PointerEvent::Axis(0, 15.0),
        PointerEvent::Leave,
    ];
    fixture.wait("the pointer", || client.log(|log| log.pointer.len() >= expected.len()));
    assert_eq!(client.log(|log| log.pointer.clone()), expected);
}

/// Where the items are, and which is on top, decides where something that is dragged arrives.
pub fn items_that_move_and_are_stacked() {
    let fixture = Fixture::new();
    let (source, one) = fixture.client_with_window("one", 200, 100, RED);
    let (low, two) = fixture.client_with_window("two", 200, 100, BLUE);
    let (high, three) = fixture.client_with_window("three", 200, 100, BLUE);
    drag_with_icon(&fixture, &source, &one);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    let [one, two, three] = [one, two, three].map(|toplevel| toplevel.id as i32);
    global.invoke_item_moved(one, 0.0, 0.0);
    global.invoke_item_moved(two, 300.0, 10.0);
    global.invoke_item_moved(three, 300.0, 10.0);
    // Without the order, the one that came last would be on top.
    global.invoke_item_stacked(two, 2);
    global.invoke_item_stacked(three, 1);
    global.invoke_pointer_moved(one, 350.0, 60.0);
    fixture.wait("the drag", || low.log(|log| log.drag == ["enter 50 50"]));
    global.invoke_item_stacked(three, 3);
    global.invoke_pointer_moved(one, 351.0, 60.0);
    fixture.wait("the drag over the other window", || high.log(|log| log.drag == ["enter 51 50"]));
}

pub fn text_callbacks_reach_the_text_field() {
    let fixture = Fixture::new();
    let (client, _) = client_with_text_field(&fixture);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    client.run(|state, _| {
        state.text_inputs[0].set_surrounding_text("abcdef".into(), 3, 3);
        state.text_inputs[0].commit();
    });
    fixture.settle();
    client.log.lock().unwrap().text_input.clear();
    global.invoke_delete_surrounding_text(2, 1);
    global.invoke_set_preedit_text("xyz".into(), 2);
    global.invoke_commit_text("done".into());
    let expected = ["delete 2 1", "done 2", "preedit \"xyz\" 2 2", "done 2", "commit done", "done 2"];
    wait_for_text_input(&fixture, &client, &expected);
}

/// The shell gets the line as it is, the program the environment of a client.
pub fn shell_command_is_launched() {
    let fixture = Fixture::new();
    let ui = bound(&fixture);
    let file = Path::new(&std::env::var("XDG_RUNTIME_DIR").unwrap()).join(format!("line-{}", std::process::id()));
    let command = format!("printf %s \"$WAYLAND_DISPLAY\" > '{0}.new' && mv '{0}.new' '{0}'", file.display());
    ui.global::<ui::WaylandCompositor>().invoke_launch_shell_command(command.into());
    fixture.wait("the file", || file.exists());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), fixture.compositor.socket_name());
}

/// A key that stayed down would repeat in the client without end.
pub fn keys_go_down_and_up() {
    let fixture = Fixture::new();
    let (client, one) = fixture.client_with_window("one", 200, 100, RED);
    let ui = bound(&fixture);
    let global = ui.global::<ui::WaylandCompositor>();
    global.invoke_activate(one.id as i32);
    global.invoke_key("a".into(), true);
    global.invoke_key("a".into(), false);
    fixture.wait("the key", || client.log(|log| log.keys == [(KEY_A, true), (KEY_A, false)]));
}
