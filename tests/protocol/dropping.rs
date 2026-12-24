//! A compositor that is dropped while clients are connected lets go of what they gave it.

use std::collections::HashSet;
use std::os::unix::fs::MetadataExt;

use super::*;

/// The shared memory of buffers of test clients that this process has mapped or has a file
/// descriptor for, by inode. Mapping it is what the compositor does; the clients only write to
/// the file, and close it once it is sent.
fn client_memory() -> HashSet<u64> {
    const NAME: &str = "memfd:test-buffer";
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    // Address, permissions, offset, device, inode, path.
    let mapped = maps
        .lines()
        .filter(|line| line.contains(NAME))
        .map(|line| line.split_whitespace().nth(4).unwrap().parse().unwrap());
    let open = std::fs::read_dir("/proc/self/fd").unwrap().filter_map(|entry| {
        let path = entry.ok()?.path();
        let target = std::fs::read_link(&path).ok()?;
        // Another thread may close it meanwhile.
        target.to_string_lossy().contains(NAME).then(|| Some(std::fs::metadata(&path).ok()?.ino()))?
    });
    mapped.chain(open).collect()
}

/// The memory that is held now and was not before, which has to be of so many buffers at least.
fn memory_since(before: &HashSet<u64>, buffers: usize) -> HashSet<u64> {
    let held: HashSet<u64> = client_memory().difference(before).copied().collect();
    assert!(held.len() >= buffers, "the compositor holds {} buffers, not {buffers}", held.len());
    held
}

/// Waits without the event loop: letting go must not depend on it.
fn assert_let_go(held: &HashSet<u64>) {
    // smithay unmaps pools on a thread of its own.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = client_memory().intersection(held).count();
        if left == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "the memory of {left} of {} buffers is still held", held.len());
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn lets_go_of_client_memory() {
    let before = client_memory();
    let fixture = Fixture::new();
    let (_client, _) = fixture.client_with_window("one", 50, 50, RED);
    let held = memory_since(&before, 1);
    drop(fixture);
    assert_let_go(&held);
}

pub fn lets_go_of_the_memory_of_every_client() {
    let before = client_memory();
    let fixture = Fixture::new();
    // One that is gone when the next ones come, and one that is an input method.
    let (gone, _) = fixture.client_with_window("gone", 50, 50, RED);
    drop(gone);
    fixture.wait("the window to go", || fixture.toplevel("gone").is_none());
    let (_one, _) = fixture.client_with_window("one", 50, 50, RED);
    let (_two, _) = fixture.client_with_window("two", 50, 50, BLUE);
    let (ours, theirs) = UnixStream::pair().unwrap();
    fixture.compositor.add_input_method(ours).unwrap();
    let typist = Client::from_stream(theirs);
    typist.run(|state, qh| state.show(qh, "typist", 50, 50, RED));
    fixture.wait_for_toplevel("typist", |t| !t.views.is_empty());
    // With more than one surface, and one that is gone at the time of the drop.
    typist.run(|state, qh| state.open_popup(qh, 5, 5, 20, 20, BLUE));
    fixture.wait_for_toplevel("typist", |t| t.views.len() == 2);
    let (last, _) = fixture.client_with_window("last", 50, 50, RED);
    let held = memory_since(&before, 5);
    drop(last);
    fixture.wait("the last window to go", || fixture.toplevel("last").is_none());

    drop(fixture);
    assert_let_go(&held);
}

pub fn lets_go_from_the_event_handler() {
    let before = client_memory();
    let compositor = Compositor::new().expect("a compositor");
    let client = Client::connect(compositor.socket_name());
    let last = Rc::new(RefCell::new(None));
    let handle = last.clone();
    let seen = Rc::new(RefCell::new(None));
    let held = seen.clone();
    let earlier = before.clone();
    compositor.set_event_handler(move |event| {
        // The handler runs within a task of the compositor, which is busy with a request.
        if matches!(&event, Event::ToplevelChanged(toplevel) if !toplevel.views.is_empty()) {
            if let Some(compositor) = handle.take() {
                held.replace(Some(memory_since(&earlier, 1)));
                drop::<Compositor>(compositor);
            }
        }
    });
    last.replace(Some(compositor));
    client.run(|state, qh| state.show(qh, "one", 50, 50, RED));

    let deadline = Instant::now() + Duration::from_secs(5);
    while last.borrow().is_some() {
        assert!(Instant::now() < deadline, "timed out waiting for the window");
        run_event_loop_for(Duration::from_millis(5));
    }
    let held = seen.take().expect("the handler has looked");
    assert_let_go(&held);
}

pub fn lets_go_during_a_drag() {
    // From one window to another, with the pointer over the source and over the target.
    for over_target in [false, true] {
        let before = client_memory();
        let fixture = Fixture::new();
        let (source, one) = fixture.client_with_window("one", 200, 100, RED);
        let (target, two) = fixture.client_with_window("two", 200, 100, BLUE);
        let compositor = &fixture.compositor;
        compositor.set_item_position(one.id, 0.0, 0.0);
        compositor.set_item_position(two.id, 300.0, 0.0);
        compositor.pointer_motion(one.id, 10.0, 10.0);
        compositor.pointer_button(BTN_LEFT, true);
        fixture.wait("the button", || source.log(|log| log.pointer.len() == 2));
        source.run(|state, qh| state.start_drag_with_icon(qh, "dragged", 16, 16, RED));
        fixture.wait("the drag", || fixture.drag.borrow().active && fixture.drag.borrow().icon.is_some());
        let (x, over) = if over_target { (350.0, &target) } else { (30.0, &source) };
        compositor.pointer_motion(one.id, x, 40.0);
        fixture.wait("the drag over a window", || over.log(|log| !log.drag.is_empty()));

        let held = memory_since(&before, 3);
        drop(fixture);
        assert_let_go(&held);
    }
}

pub fn lets_go_of_requests_nobody_read() {
    let before = client_memory();
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 50, 50, RED);
    fixture.run_at_once(&client, |state, qh| {
        state.paint(qh, 60, 60, BLUE);
        state.open_popup(qh, 5, 5, 20, 20, BLUE);
    });
    let held = memory_since(&before, 1);
    drop(fixture);
    assert_let_go(&held);
}

pub fn lets_go_before_the_event_loop_ran_again() {
    // A client that was added and one that waits to be accepted, neither of them served.
    let compositor = Compositor::new().expect("a compositor");
    let path = socket_path(&compositor);
    let (ours, theirs) = UnixStream::pair().unwrap();
    compositor.add_input_method(ours).unwrap();
    let waiting = UnixStream::connect(&path).unwrap();
    assert!(!is_closed(&theirs));
    drop(compositor);
    assert!(!path.exists());
    assert!(is_closed(&theirs), "the client is still connected");
    assert!(is_closed(&waiting), "the client that was not accepted yet is still connected");
}

pub fn tells_the_event_handler_nothing() {
    let fixture = Fixture::new();
    let (_client, _) = fixture.client_with_window("one", 50, 50, RED);
    let told = Rc::new(RefCell::new(0));
    let count = told.clone();
    fixture.compositor.set_event_handler(move |_| *count.borrow_mut() += 1);
    fixture.settle();
    told.replace(0);
    drop(fixture);
    assert_eq!(*told.borrow(), 0);
    // Nor later.
    run_event_loop_for(Duration::from_millis(50));
    assert_eq!(*told.borrow(), 0);
}
