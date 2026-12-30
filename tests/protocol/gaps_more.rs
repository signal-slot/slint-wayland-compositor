//! The largest output size, what is reported while clients cannot be accepted, pasting from a
//! client that replaced its `xdg_wm_base`, and the right Shift.

use std::process::Command;
use std::sync::mpsc::channel;

use slint_wayland_compositor::{Compositor, MAX_SIZE};

use super::accept::{is_answered, set_limit, wait_for_answer, waiting_client, NoDescriptors};
use super::program_start::AS_STARTER;
use super::{is_closed, run_event_loop_for, Client, Fixture, BLUE, RED};

/// A size that does not fit into the `int` of the protocol must not come out negative, which
/// would be taken for the smallest one.
pub fn output_size_does_not_wrap_around() {
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 64, 48, RED);
    let largest = u32::try_from(MAX_SIZE).unwrap();
    let cases =
        [(u32::MAX, 600, (MAX_SIZE, 600)), (700, 1 << 31, (700, MAX_SIZE)), (largest + 1, 500, (MAX_SIZE, 500))];
    for (round, (width, height, told)) in cases.into_iter().enumerate() {
        fixture.compositor.set_output_size(width, height);
        fixture.wait("the mode", || client.log(|log| log.output_sizes.last() == Some(&told)));
        // The bounds go out with the next configure.
        fixture.compositor.resize(toplevel.id, 100.0 + round as f32, 80.0);
        let bounds = || client.log(|log| log.bounds.last().map(|&(_, width, height)| (width, height)));
        fixture.wait("the bounds", || bounds() == Some(told));
    }
}

/// The argument for `program_start::starter()` that ends up in [`run_accept_reports()`].
pub const ACCEPT_REPORTS: &str = "accept-reports";

/// What the report of a failed `accept()` contains.
const REPORT: &str = "cannot accept clients";

/// Runs out of file descriptors twice, and tells on standard error what it does meanwhile.
pub fn run_accept_reports(compositor: &Compositor) {
    // Long enough for several attempts, which are 100 ms apart.
    let several_attempts = || run_event_loop_for(std::time::Duration::from_millis(350));
    let first = waiting_client(compositor);
    let second = waiting_client(compositor);
    // What the compositor wants free to accept a client: one for the connection, and with
    // libwayland-server also `SPARE_FOR_A_CLIENT` of `src/lib.rs`.
    let one_client = if cfg!(feature = "bind-wayland-display") { 9 } else { 1 };
    // The lowest descriptors that are free, so that a limit just above one leaves those up to it.
    let files: Vec<_> = (0..one_client).map(|_| std::fs::File::open("/dev/null").unwrap()).collect();
    let free: Vec<_> = files.iter().map(|file| std::os::fd::AsRawFd::as_raw_fd(file) as libc::rlim_t).collect();
    drop(files);

    eprintln!("step: none left");
    let none_left = NoDescriptors::new();
    several_attempts();
    assert!(!is_answered(&first));

    eprintln!("step: one left");
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: the pointer is to a rlimit that lives for the call.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0);
    if one_client > 1 {
        // Not enough for a client, which has to go on waiting rather than be turned away.
        set_limit(&libc::rlimit { rlim_cur: free[one_client - 2] + 1, ..limit });
        several_attempts();
        assert!(!is_answered(&first) && !is_closed(&first), "a client did not go on waiting");
    }
    set_limit(&libc::rlimit { rlim_cur: free[one_client - 1] + 1, ..limit });
    wait_for_answer(&first);
    several_attempts();
    assert!(!is_answered(&second), "both were accepted with the descriptors of one");

    eprintln!("step: enough");
    drop(none_left);
    wait_for_answer(&second);

    let third = waiting_client(compositor);
    eprintln!("step: none left again");
    let none_left = NoDescriptors::new();
    several_attempts();
    drop(none_left);
    wait_for_answer(&third);
}

pub fn accept_failure_is_reported_once_while_it_lasts() {
    let mut command = Command::new(std::env::current_exe().unwrap());
    let output = command.args([AS_STARTER, ACCEPT_REPORTS]).output().unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{errors}");
    let told: Vec<&str> = errors
        .lines()
        .filter_map(|line| if line.contains(REPORT) { Some("report") } else { line.strip_prefix("step: ") })
        .collect();
    // Not again while one of the two that were waiting still is.
    assert_eq!(told, ["none left", "report", "one left", "enough", "none left again", "report"], "{errors}");
}

/// Waits until a client has done everything it was told to before, and the compositor has read
/// all of its requests.
fn finish(fixture: &Fixture, client: &Client) {
    let (done, is_done) = channel();
    let connection = client.connection.clone();
    client.run(move |_, _| {
        connection.roundtrip().expect("the client to be connected");
        done.send(()).unwrap();
    });
    fixture.wait("the client to be done", || is_done.try_recv().is_ok());
}

/// The pings that tell what a client has read go to the shell it has now. One that was on its
/// way to the shell before is not waited for.
pub fn a_replaced_shell_can_still_be_pasted_from() {
    let fixture = Fixture::new();
    let (first, one) = fixture.client_with_window("one", 100, 100, RED);
    let (second, two) = fixture.client_with_window("two", 100, 100, BLUE);
    fixture.compositor.activate(one.id);
    fixture.wait("the keyboard focus", || first.log(|log| log.keyboard_focus));
    first.run(|state, qh| state.copy(qh, "from one"));
    finish(&fixture, &first);
    fixture.compositor.activate(two.id);
    fixture.wait("the text", || second.log(|log| log.clipboard.len() == 1));
    fixture.settle();

    // While the source is busy, it is asked once, and pinged for that.
    let (go, wait) = channel::<()>();
    let (busy, is_busy) = channel();
    first.run(move |_, _| {
        busy.send(()).unwrap();
        let _ = wait.recv();
    });
    fixture.wait("the client to be busy", || is_busy.try_recv().is_ok());
    let paste = |times| second.run(move |state, _| state.paste_as(vec!["text/plain;charset=utf-8".into(); times]));
    paste(1);
    finish(&fixture, &second);
    // What is queued here runs before the client looks at the ping, which therefore stays
    // without an answer.
    first.run(|state, qh| {
        state.destroy_toplevel_role();
        state.replace_wm_base(qh);
        state.show(qh, "three", 100, 100, RED);
    });
    drop(go);
    fixture.wait_for_toplevel("three", |t| !t.views.is_empty());
    fixture.wait("the answer", || second.log(|log| log.clipboard.len() == 2));
    assert_eq!(fixture.toplevel("one").map(|t| t.id), None);

    // Many times what a client may have unread.
    for round in 1..=10 {
        paste(60);
        fixture.wait("the answers", || second.log(|log| log.clipboard.len() == 2 + 60 * round));
    }
    // What is refused reads as nothing.
    let refused = second.log(|log| log.clipboard.iter().filter(|text| *text != "from one").count());
    assert_eq!(refused, 0, "requests that were not passed on");
    assert!(first.is_connected() && second.is_connected());
}

/// The host layout needs no Shift for a character that the clients' one does, and the user holds
/// the right Shift, which is as good as the left one.
pub fn no_shift_is_faked_while_the_right_one_is_held() {
    const RIGHT_SHIFT: &str = "\u{15}";
    // Codes of `linux/input-event-codes.h`.
    const KEY_1: u32 = 2;
    const KEY_RIGHTSHIFT: u32 = 54;
    let fixture = Fixture::new();
    let (client, toplevel) = fixture.client_with_window("one", 200, 100, RED);
    fixture.compositor.activate(toplevel.id);
    fixture.wait("the keyboard focus", || client.log(|log| log.keyboard_focus));
    for (text, pressed) in [(RIGHT_SHIFT, true), ("!", true), ("!", false), (RIGHT_SHIFT, false)] {
        fixture.compositor.key(text, pressed);
    }
    fixture.wait("the keys", || client.log(|log| log.keys.len()) >= 4);
    fixture.settle();
    let expected = [(KEY_RIGHTSHIFT, true), (KEY_1, true), (KEY_1, false), (KEY_RIGHTSHIFT, false)];
    assert_eq!(client.log(|log| log.keys.clone()), expected);
}
