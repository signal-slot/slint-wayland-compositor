//! Threads that are started where a failure cannot be returned.
//!
//! async-io starts one when it is first used, and smithay 0.7.0 one that unmaps the pools of shared
//! memory, when the first pool of the process goes. Both panic if there can be no more threads
//! (`RLIMIT_NPROC`, a pids cgroup). The latter would be at a time a client chooses, and with
//! libwayland-server it ends the process, as a panic cannot pass through C. So
//! `Compositor::new()` first tries whether two threads can be started, and then has both start.
//!
//! This is no guarantee: others can take the last threads between the trial and the real starts, and
//! then `Compositor::new()` panics after all. Nothing can hold a place for a thread of someone else.

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::thread::Builder;
use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::protocol::wl_shm::{self, WlShm};
use smithay::reexports::wayland_server::{Client, DataInit, Dispatch, Display, DisplayHandle, Resource};
use smithay::wayland::shm::ShmState;

use crate::state::State;

/// Both threads run. They do so until the process ends.
static STARTED: AtomicBool = AtomicBool::new(false);

/// Whether the two threads can be started, unless they were. To be called before async-io is used.
pub fn check() -> io::Result<()> {
    if STARTED.load(Ordering::Relaxed) {
        return Ok(());
    }
    // Both wait until this is dropped, so that they exist at the same time.
    let (go, wait) = channel::<()>();
    let (go_too, wait_too) = channel::<()>();
    let start = |wait: std::sync::mpsc::Receiver<()>| {
        Builder::new().spawn(move || {
            let _ = wait.recv();
            // SAFETY: a plain system call that cannot fail.
            unsafe { libc::gettid() }
        })
    };
    let threads = [start(wait), start(wait_too)];
    drop((go, go_too));

    let mut result = Ok(());
    for thread in threads {
        match thread {
            Ok(thread) => {
                if let Ok(id) = thread.join() {
                    wait_until_gone(id);
                }
            }
            Err(error) => result = Err(io::Error::new(error.kind(), format!("cannot start threads: {error}"))),
        }
    }
    result
}

/// The kernel counts a thread for a moment after it was joined. If there is room for just two, the
/// real ones would sometimes fail then. It is taken off the count before it goes from /proc.
fn wait_until_gone(id: libc::pid_t) {
    let task = format!("/proc/self/task/{id}");
    let deadline = Instant::now() + Duration::from_secs(1);
    while Path::new(&task).exists() && Instant::now() < deadline {
        std::thread::yield_now();
    }
}

/// How many file descriptors [`start()`] has open at the same time: both ends of the connection, the
/// duplicate libwayland-server watches the client with, and the file, which is closed on our side
/// before it is received on the other.
const DESCRIPTORS: usize = 4;

/// Marks the `wl_shm` of [`start()`]. Its request goes to smithay without the checks and the counts
/// for clients, so nothing has to be taken back there.
struct Starting;

impl Dispatch<WlShm, Starting> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        shm: &WlShm,
        request: wl_shm::Request,
        _data: &Starting,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        <ShmState as Dispatch<_, _, Self>>::request(state, client, shm, request, &(), display, data_init);
    }
}

/// Has smithay start its thread, once per process, with a client of our own that makes a pool and
/// destroys it. To be called before the display has any other client, as it dispatches.
///
/// Fails if there are not enough file descriptors. If there can be no such pool for another reason,
/// as without `memfd_create()`, the thread is left to the first pool of a client.
pub fn start(display: &mut Display<State>, state: &mut State) -> io::Result<()> {
    if STARTED.load(Ordering::Relaxed) {
        return Ok(());
    }
    // One that is missing later would only show as a client that is disconnected.
    let spare: io::Result<Vec<_>> = (0..DESCRIPTORS).map(|_| crate::duplicate(display.backend().poll_fd())).collect();
    drop(spare?);
    let Ok(file) = file_of_one_byte() else { return Ok(()) };

    let (ours, theirs) = UnixStream::pair()?;
    let mut handle = display.handle();
    let client = handle.insert_client(ours, Arc::new(()))?;
    let Ok(shm) = client.create_resource::<WlShm, _, State>(&handle, 1, Starting) else { return Ok(()) };
    // Object, size and opcode, arguments: `wl_shm.create_pool` with 2 as the id of the pool and a
    // size of 1, whose file goes beside the bytes, and `wl_shm_pool.destroy`.
    let requests = [shm.id().protocol_id(), 16 << 16, 2, 1, 2, 8 << 16 | 1];
    send(&theirs, &requests, &file)?;
    drop(file);
    // This is where smithay panics if the last threads were taken since `check()`.
    let _ = display.dispatch_clients(state);
    // smithay disconnects the client if it cannot map the file. Then no pool has gone.
    let was_served = handle.backend_handle().get_client_data(client.id()).is_ok();
    drop(theirs);
    // The client is gone after this, with its objects.
    let _ = display.dispatch_clients(state);
    if was_served {
        wait_until_closed();
        STARTED.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// smithay's thread closes the file. Waiting for that keeps a descriptor from becoming free at some
/// time after `Compositor::new()`. Without /proc nothing is waited for.
fn wait_until_closed() {
    let is_open = || {
        let links = std::fs::read_dir("/proc/self/fd").into_iter().flatten().flatten();
        let mut files = links.filter_map(|link| std::fs::read_link(link.path()).ok());
        files.any(|file| file.to_string_lossy().contains(FILE_NAME.to_str().unwrap_or_default()))
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    while is_open() && Instant::now() < deadline {
        std::thread::yield_now();
    }
}

/// Tells the file from others in /proc.
const FILE_NAME: &CStr = c"slint-wayland-compositor-start";

fn file_of_one_byte() -> io::Result<OwnedFd> {
    // SAFETY: plain system calls. The new descriptor is owned right away.
    unsafe {
        let file = libc::memfd_create(FILE_NAME.as_ptr(), libc::MFD_CLOEXEC);
        if file < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = OwnedFd::from_raw_fd(file);
        if libc::ftruncate(file.as_raw_fd(), 1) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(file)
    }
}

/// Writes these words with a file descriptor beside them, for which std has nothing stable.
fn send(stream: &UnixStream, words: &[u32], file: &impl AsRawFd) -> io::Result<()> {
    let mut data = libc::iovec { iov_base: words.as_ptr() as *mut _, iov_len: size_of_val(words) };
    // More than the space for one descriptor on any target, and aligned for the header.
    let mut control = [0u64; 8];
    const FD_SIZE: u32 = size_of::<libc::c_int>() as u32;
    // SAFETY: everything the message points to lives until the call is over, the words are only
    // read, and `control` has room for the one header and the descriptor that are written.
    let sent = unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &raw mut data;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = libc::CMSG_SPACE(FD_SIZE) as _;
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(FD_SIZE) as _;
        libc::CMSG_DATA(header).cast::<libc::c_int>().write_unaligned(file.as_raw_fd());
        libc::sendmsg(stream.as_raw_fd(), &message, libc::MSG_NOSIGNAL)
    };
    match sent {
        ..0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}
