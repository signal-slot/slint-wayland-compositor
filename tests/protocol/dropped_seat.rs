//! A compositor that is dropped closes its keymap file. Its seat has it, and smithay keeps that
//! for good while it knows a device of a client for the clipboard or the primary selection.

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;

use wayland_protocols::xdg::shell::client::xdg_toplevel;

use super::*;

/// How many compositors come and go, one after another.
const COMPOSITORS: usize = 3;

/// The keymap files this process has a file descriptor for, by inode. The clients have some for
/// the same files while they live.
fn keymaps() -> HashSet<u64> {
    let open = std::fs::read_dir("/proc/self/fd").unwrap();
    open.filter_map(|entry| {
        let path = entry.ok()?.path();
        let target = std::fs::read_link(&path).ok()?;
        // Another thread may close it meanwhile.
        target.to_string_lossy().contains("smithay-keymap").then(|| Some(std::fs::metadata(&path).ok()?.ino()))?
    })
    .collect()
}

/// Has compositors come and go, each of which `serve` drops together with its clients.
fn assert_closed_after(serve: impl Fn(Fixture)) {
    let before = keymaps();
    let mut held = HashSet::new();
    for _ in 0..COMPOSITORS {
        let fixture = Fixture::new();
        let new: Vec<u64> = keymaps().difference(&before).filter(|file| !held.contains(*file)).copied().collect();
        assert_eq!(new.len(), 1, "a compositor has one keymap file");
        held.extend(new);
        serve(fixture);
    }
    // The threads of the clients end on their own.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = keymaps().intersection(&held).count();
        if left == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "{left} of {COMPOSITORS} keymap files are still open");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A client with a window, and with both devices as far as the compositor is concerned.
fn client_with_devices(fixture: &Fixture, title: &'static str) -> (Client, Toplevel) {
    let (client, toplevel) = fixture.client_with_window(title, 200, 100, RED);
    client.run(|state, qh| {
        state.another_data_device(qh);
        state.another_primary_device(qh);
        // Handled after them.
        state.paint(qh, 210, 100, RED);
    });
    fixture.wait_for_toplevel(title, |t| t.width == 210.0);
    (client, toplevel)
}

pub fn after_the_clients_left() {
    assert_closed_after(|fixture| {
        let (client, _) = client_with_devices(&fixture, "one");
        drop(client);
        fixture.wait("the client to leave", || fixture.toplevel("one").is_none());
        drop(fixture);
    });
}

pub fn with_clients_connected() {
    assert_closed_after(|fixture| {
        let (_one, _) = client_with_devices(&fixture, "one");
        let (_two, _) = client_with_devices(&fixture, "two");
        drop(fixture);
    });
}

pub fn from_the_event_handler() {
    assert_closed_after(|fixture| {
        let (client, _) = client_with_devices(&fixture, "one");
        let compositor = Rc::new(RefCell::new(None));
        let handle = compositor.clone();
        fixture.compositor.set_event_handler(move |event| {
            // Runs while the compositor is busy with the request.
            if matches!(&event, Event::ToplevelChanged(toplevel) if toplevel.title == "renamed") {
                drop::<Option<Compositor>>(handle.take());
            }
        });
        compositor.replace(Some(fixture.compositor));
        client.run(|state, _| state.set_title("renamed"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while compositor.borrow().is_some() {
            assert!(Instant::now() < deadline, "timed out waiting for the title");
            run_event_loop_for(Duration::from_millis(5));
        }
    });
}

/// Puts the button down in a window, which its client is told.
fn press(fixture: &Fixture, client: &Client, toplevel: &Toplevel) {
    fixture.compositor.set_item_position(toplevel.id, 0.0, 0.0);
    fixture.compositor.pointer_motion(toplevel.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.wait("the button", || client.log(|log| log.pointer.len() == 2));
}

pub fn during_a_drag() {
    for with_selections in [false, true] {
        assert_closed_after(|fixture| {
            let (client, one) = client_with_devices(&fixture, "one");
            if with_selections {
                fixture.compositor.activate(one.id);
                fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
                client.run(|state, qh| {
                    state.copy(qh, "copied");
                    state.select(qh, "selected");
                });
                let told = || client.log(|log| !log.clipboard.is_empty() && !log.primary.is_empty());
                fixture.wait("the selections", told);
            }
            press(&fixture, &client, &one);
            client.run(|state, qh| state.start_drag_with_icon(qh, "dragged", 16, 16, RED));
            fixture.wait("the drag", || fixture.drag.borrow().active);
            fixture.compositor.pointer_motion(one.id, 30.0, 40.0);
            fixture.wait("the drag over the window", || client.log(|log| !log.drag.is_empty()));
            drop(fixture);
        });
    }
}

pub fn during_a_drag_without_a_source() {
    assert_closed_after(|fixture| {
        let (client, one) = client_with_devices(&fixture, "one");
        press(&fixture, &client, &one);
        client.run(|state, _| state.start_drag_within());
        fixture.wait("the drag", || fixture.drag.borrow().active);
        drop(fixture);
    });
}

pub fn during_a_resize() {
    assert_closed_after(|fixture| {
        let (client, one) = client_with_devices(&fixture, "one");
        press(&fixture, &client, &one);
        client.run(|state, _| state.start_resize(xdg_toplevel::ResizeEdge::BottomRight));
        fixture.wait_for_toplevel("one", |t| t.resizing);
        drop(fixture);
    });
}

pub fn with_a_menu_open() {
    assert_closed_after(|fixture| {
        let (client, one) = client_with_devices(&fixture, "one");
        press(&fixture, &client, &one);
        client.run(|state, qh| {
            state.grab_popups = true;
            state.open_popup(qh, 20, 30, 40, 20, BLUE);
        });
        fixture.wait_for_toplevel("one", |t| t.views.len() == 2);
        drop(fixture);
    });
}

/// Many programs have a device for one of the two selections only.
pub fn with_one_kind_of_device() {
    assert_closed_after(|fixture| {
        let (client, _) = fixture.client_with_window("one", 200, 100, RED);
        client.run(|state, qh| {
            state.release_data_device();
            // With this one, the compositor forgets the one that was released.
            state.another_primary_device(qh);
            state.paint(qh, 210, 100, RED);
        });
        fixture.wait_for_toplevel("one", |t| t.width == 210.0);
        drop(fixture);
    });
}
