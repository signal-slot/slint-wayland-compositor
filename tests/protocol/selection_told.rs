//! When clients are told the clipboard and the primary selection, and what the source of a drag is
//! told about the client it is over.

use super::*;

/// The type the test client always offers.
const TEXT: &str = "text/plain;charset=utf-8";
/// How many devices a client can have (`MAX_SELECTION_DEVICES` in `src/limits.rs`), without the two
/// every client here has.
const MORE_DEVICES: usize = 254;
/// How many events a client gets that it has not read (`MAX_REQUESTS` in `src/receive.rs`).
const MAX_UNREAD: usize = 256;

fn give_keyboard(fixture: &Fixture, client: &Client, toplevel: &Toplevel) {
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    fixture.settle();
}

/// Two clients, of which the first has offered something in both selections. The second one has the
/// keyboard if it was `given` to it, and has read them then.
fn offered(given: bool) -> (Fixture, Client, Client, Toplevel) {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    give_keyboard(&fixture, &first, &one);
    first.run(|state, qh| {
        state.copy(qh, "offered");
        state.select(qh, "offered");
    });
    fixture.settle();
    if given {
        give_keyboard(&fixture, &second, &two);
        assert_eq!(read(&second), (vec!["offered".to_string()], vec!["offered".to_string()]));
    }
    (fixture, first, second, two)
}

/// What a client has read of the clipboard and of the primary selection.
fn read(client: &Client) -> (Vec<String>, Vec<String>) {
    client.log(|log| (log.clipboard.clone(), log.primary.clone()))
}

fn told(client: &Client) -> Vec<&'static str> {
    client.log(|log| log.selections_and_keyboard.clone())
}

fn make_one_of_each(client: &Client) {
    client.run(|state, qh| {
        state.another_data_device(qh);
        state.another_primary_device(qh);
    });
}

pub fn to_a_device_made_with_the_keyboard() {
    let (fixture, first, second, _) = offered(true);
    let before = told(&second).len();
    make_one_of_each(&second);
    fixture.wait("the text to arrive again", || read(&second).0.len() > 1 && read(&second).1.len() > 1);
    fixture.settle();
    // Those there were before are told nothing again.
    assert_eq!(told(&second)[before..], ["clipboard", "primary"]);
    assert_eq!(read(&second).0, ["offered", "offered"]);
    assert_eq!(read(&second).1, ["offered", "offered"]);

    // Without a selection, that is what the device is told.
    first.run(|state, _| {
        state.sources[0].destroy();
        state.primary_sources[0].destroy();
    });
    fixture.settle();
    let nothing = |client: &Client| client.log(|log| (log.no_clipboard, log.no_primary));
    let before = nothing(&second);
    make_one_of_each(&second);
    fixture.settle();
    assert_eq!(nothing(&second), (before.0 + 1, before.1 + 1));
    assert_eq!(read(&second).0.len(), 2);
}

pub fn to_no_device_made_without_the_keyboard() {
    let (fixture, _first, second, two) = offered(false);
    let before = told(&second);
    make_one_of_each(&second);
    fixture.settle();
    assert_eq!(told(&second), before);
    // Both of each are told once the client gets it.
    give_keyboard(&fixture, &second, &two);
    assert_eq!(read(&second).0, ["offered", "offered"]);
    assert_eq!(read(&second).1, ["offered", "offered"]);
}

/// Nobody has the keyboard for a while.
pub fn when_the_keyboard_comes_back() {
    let (fixture, first, second, two) = offered(true);
    // Nobody else is there to get it.
    drop(first);
    fixture.wait("the first window to go", || fixture.toplevel("one").is_none());
    second.run(|state, qh| state.copy(qh, "own"));
    fixture.settle();
    fixture.compositor.set_minimized(two.id, true);
    fixture.wait("the keyboard to go", || second.log(|log| !log.keyboard_focus));
    fixture.settle();
    let before = told(&second).len();
    make_one_of_each(&second);
    fixture.settle();
    assert_eq!(told(&second).len(), before);
    give_keyboard(&fixture, &second, &two);
    let told = told(&second)[before..].to_vec();
    assert_eq!(told, ["clipboard", "clipboard", "keyboard", "primary", "primary"]);
}

pub fn to_as_many_devices_as_allowed() {
    let (fixture, _first, second, _) = offered(true);
    let before = told(&second).len();
    // The compositor finds all of them at once.
    fixture.run_at_once(&second, |state, qh| {
        for _ in 0..MORE_DEVICES / 2 {
            state.another_data_device(qh);
            state.another_primary_device(qh);
        }
    });
    fixture.wait("the devices to be told", || told(&second).len() >= before + MORE_DEVICES);
    fixture.settle();
    assert_eq!(told(&second).len(), before + MORE_DEVICES);
    assert!(second.is_connected());
}

pub fn before_the_keyboard() {
    let (fixture, first, second, two) = offered(false);
    assert_eq!(told(&first)[..3], ["clipboard", "keyboard", "primary"]);
    give_keyboard(&fixture, &second, &two);
    assert_eq!(told(&second), ["clipboard", "keyboard", "primary"]);
}

/// GTK 3 drops a primary selection it is told while it does not have the keyboard.
pub fn primary_after_the_keyboard() {
    const ORDER: [&str; 3] = ["clipboard", "keyboard", "primary"];
    let (fixture, first, second, two) = offered(false);
    give_keyboard(&fixture, &second, &two);
    assert_eq!(told(&second), ORDER);
    assert_eq!(read(&second).1, ["offered"]);

    // A program that is started now, whose window becomes the active one.
    let (third, three) = fixture.client_with_window("three", 100, 100, RED);
    give_keyboard(&fixture, &third, &three);
    fixture.wait("the text", || !read(&third).1.is_empty());
    assert_eq!(told(&third), ORDER);
    assert_eq!(read(&third).1, ["offered"]);

    // It goes, which gives the keyboard back.
    let before = told(&second).len();
    drop(third);
    fixture.wait("the keyboard to come back", || told(&second).len() >= before + ORDER.len());
    fixture.settle();
    assert_eq!(told(&second)[before..], ORDER);
    assert_eq!(read(&second).1, ["offered", "offered"]);
    assert!(first.is_connected());
}

/// The menu of a client that only has the pointer takes the keyboard, and the window that is active
/// gets it back.
pub fn before_a_menu_gives_the_keyboard_back() {
    let (fixture, first, second, two) = offered(true);
    let one = fixture.toplevel("one").unwrap();
    let before = (told(&first).len(), told(&second).len());
    fixture.compositor.pointer_motion(one.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the click", || first.log(|log| log.pointer.len() == 3));
    first.run(|state, qh| {
        state.grab_popups = true;
        state.open_popup(qh, 10, 10, 50, 50, BLUE);
    });
    fixture.wait("the menu to get the keyboard", || first.log(|log| log.keyboard_focus));
    fixture.settle();
    assert_eq!(told(&first)[before.0..], ["clipboard", "keyboard", "primary"]);

    // A click elsewhere closes it.
    fixture.compositor.pointer_motion(two.id, 10.0, 10.0);
    fixture.compositor.pointer_button(BTN_LEFT, true);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the keyboard to come back", || second.log(|log| log.keyboard_focus));
    fixture.settle();
    assert_eq!(told(&second)[before.1..], ["clipboard", "keyboard", "primary"]);
}

/// Something is dragged from the first of two windows over the second, which takes it as text.
fn drag_over_second() -> (Fixture, Client, Client, Toplevel) {
    let fixture = Fixture::new();
    let (source, one) = fixture.client_with_window("one", 200, 100, RED);
    let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
    fixture.compositor.set_item_position(one.id, 0.0, 0.0);
    fixture.compositor.set_item_position(two.id, 300.0, 0.0);
    drag_with_icon(&fixture, &source, &one);
    fixture.compositor.pointer_motion(one.id, 350.0, 60.0);
    fixture.wait("the drag over the target", || target.log(|log| !log.drag.is_empty()));
    fixture.settle();
    (fixture, source, target, one)
}

fn targets(client: &Client) -> Vec<Option<String>> {
    client.log(|log| log.targets.clone())
}

pub fn target_of_a_drag() {
    let (fixture, source, target, one) = drag_over_second();
    let text = Some(TEXT.to_string());
    assert_eq!(targets(&source), std::slice::from_ref(&text));

    // The same again is nothing new.
    target.run(|state, _| state.accept_drag(Some(TEXT)));
    fixture.settle();
    assert_eq!(targets(&source).len(), 1);
    target.run(|state, _| state.accept_drag(None));
    fixture.settle();
    target.run(|state, _| state.accept_drag(Some(TEXT)));
    fixture.settle();
    // What the source does not have is told as nothing.
    target.run(|state, _| state.accept_drag(Some("image/png")));
    fixture.settle();
    assert_eq!(targets(&source), [text.clone(), None, text.clone(), None]);

    // The client itself can be the one that takes it.
    fixture.compositor.pointer_motion(one.id, 30.0, 40.0);
    fixture.wait("the drag over its own window", || targets(&source).len() == 5);
    assert_eq!(targets(&source)[4], text);
    assert!(targets(&target).is_empty());
    assert!(source.is_connected() && target.is_connected());
}

pub fn no_target_after_the_drop() {
    let (fixture, source, target, _) = drag_over_second();
    // The client does not know of the drop yet. That it finishes what it did not accept after this
    // is an error of its own, so it may be disconnected.
    fixture.run_at_once(&target, |state, _| state.accept_drag(None));
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.settle();
    assert!(!fixture.drag.borrow().active);
    assert_eq!(targets(&source), [Some(TEXT.to_string())]);
    assert!(source.is_connected());
}

pub fn no_target_to_a_source_that_is_gone() {
    // Destroyed by its client, and with it.
    for disconnect in [false, true] {
        let (fixture, source, target, _) = drag_over_second();
        let (give, given) = channel();
        source.run(move |state, _| give.send(state.sources[0].clone()).unwrap());
        let dragged = RefCell::new(None);
        fixture.wait("the source of the drag", || {
            *dragged.borrow_mut() = given.try_recv().ok();
            dragged.borrow().is_some()
        });
        let dragged = dragged.take().unwrap();
        // The compositor finds both at once: that the source is gone, and the answer of the target.
        let connection = source.connection.clone();
        let mut source = Some(source);
        let leaving = source.take_if(|_| disconnect);
        fixture.run_at_once(&target, move |state, _| {
            if leaving.is_none() {
                dragged.destroy();
                connection.flush().unwrap();
            }
            drop((leaving, dragged, connection));
            // For the thread of the client to end.
            std::thread::sleep(Duration::from_millis(50));
            state.accept_drag(None);
        });
        fixture.wait("the drag to end", || !fixture.drag.borrow().active);
        fixture.settle();
        assert!(source.is_none_or(|source| source.is_connected()));
        assert!(target.is_connected());
        assert!(target.log(|log| log.dropped.is_empty()));
    }
}

/// A target that changes its mind all the time must not fill the connection of the source.
pub fn targets_to_a_busy_source() {
    let (fixture, source, target, _) = drag_over_second();
    let (go, wait) = channel::<()>();
    let (busy, is_busy) = channel();
    source.run(move |_, _| {
        busy.send(()).unwrap();
        let _ = wait.recv();
    });
    fixture.wait("the source to be busy", || is_busy.try_recv().is_ok());
    let before = targets(&source).len();
    let connection = target.connection.clone();
    let (done, is_done) = channel();
    target.run(move |state, _| {
        for _ in 0..100 {
            for _ in 0..50 {
                state.accept_drag(None);
                state.accept_drag(Some(TEXT));
            }
            connection.roundtrip().expect("the target to be connected");
        }
        done.send(()).unwrap();
    });
    fixture.wait("the answers", || is_done.try_recv().is_ok());
    drop(go);
    fixture.wait("the source to read", || targets(&source).len() >= before + MAX_UNREAD - 1);
    fixture.settle();
    assert!(targets(&source).len() <= before + MAX_UNREAD);
    assert!(source.is_connected());

    // It is told again once it reads.
    let before = targets(&source).len();
    target.run(|state, _| state.accept_drag(None));
    fixture.settle();
    target.run(|state, _| state.accept_drag(Some(TEXT)));
    fixture.wait("another answer", || targets(&source).len() > before);
}
