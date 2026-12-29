//! Which process a toplevel is said to be of, also if the compositor cannot see that process.
//!
//! A client in another PID namespace, like one outside of the container the compositor runs in, has
//! no number there. What counts is where the compositor is: a process sees those in the namespaces
//! below its own. So it is the compositor that gets a namespace of its own here, in another process.

use std::io::{BufRead as _, BufReader, Write as _};
use std::process::{Command, Stdio};
use std::time::Duration;

use super::client::Client;
use super::{color_of, Fixture, BLUE, RED};

/// The argument that makes this program a client with a window.
pub const AS_CLIENT: &str = "--as-client-with-window";

/// The argument that makes this program a compositor that waits for a client it cannot see.
pub const AS_COMPOSITOR: &str = "--as-compositor-in-namespace";

const TITLE: &str = "elsewhere";

pub fn run_as_client() {
    let client = Client::connect(&std::env::var("WAYLAND_DISPLAY").expect("a compositor"));
    client.run(|state, qh| state.show(qh, TITLE, 120, 80, BLUE));
    while client.is_connected() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Says the name of its socket on standard output, and ends well once the window was shown.
pub fn run_as_compositor() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let fixture = Fixture::new();
    println!("{}", fixture.compositor.socket_name());
    std::io::stdout().flush().unwrap();
    let toplevel = fixture.wait_for_toplevel(TITLE, |t| t.width == 120.0 && !t.views.is_empty());
    assert_eq!(color_of(&toplevel), RED);
    // If the client could be seen, nothing would have been tested.
    assert_eq!(toplevel.pid, 0);
    // The window is there to be used like any other.
    fixture.compositor.activate(toplevel.id);
    fixture.wait_for_toplevel(TITLE, |t| t.activated);
}

/// A command to run a program as the first process of a PID namespace of its own.
fn in_namespace(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new("unshare");
    // Others than root need a user namespace for this. Root would lose the access to the files of
    // others in one, and this program may be such a file.
    // SAFETY: this only returns a number.
    if unsafe { libc::geteuid() } != 0 {
        command.args(["--user", "--map-current-user"]);
    }
    command.args(["--pid", "--fork", "--kill-child", "--"]).arg(program);
    command
}

pub fn ordinary_client_has_its_process() {
    let fixture = Fixture::new();
    let pid = fixture.compositor.spawn_program(std::env::current_exe().unwrap(), [AS_CLIENT]).unwrap();
    let toplevel = fixture.wait_for_toplevel(TITLE, |t| !t.views.is_empty());
    assert_eq!(toplevel.pid, pid);
    assert_ne!(pid, std::process::id());
}

/// This once ended the compositor, with all of its clients.
pub fn client_from_another_one_is_shown() {
    // Ubuntu 24.04 lets only root do this, unless kernel.apparmor_restrict_unprivileged_userns is 0.
    let why = match in_namespace("true").output() {
        Ok(tried) if tried.status.success() => None,
        Ok(tried) => Some(String::from_utf8_lossy(&tried.stderr).trim().to_owned()),
        Err(error) => Some(format!("unshare: {error}")),
    };
    if let Some(why) = why {
        return println!("SKIPPED, nothing was tested: the next one needs a PID namespace of its own ({why})");
    }

    let mut compositor =
        in_namespace(std::env::current_exe().unwrap()).arg(AS_COMPOSITOR).stdout(Stdio::piped()).spawn().unwrap();
    let mut name = String::new();
    BufReader::new(compositor.stdout.take().unwrap()).read_line(&mut name).unwrap();
    // Nothing if the compositor has ended, which its status tells.
    let client = (!name.is_empty()).then(|| Client::connect(name.trim()));
    if let Some(client) = &client {
        client.run(|state, qh| state.show(qh, TITLE, 120, 80, RED));
    }
    let status = compositor.wait().unwrap();
    assert!(status.success(), "the compositor in the namespace: {status}");
}
