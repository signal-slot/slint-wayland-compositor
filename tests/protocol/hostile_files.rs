//! Files as shared memory that belong to a filesystem in user space, which any user can have and
//! which need not answer.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use wayland_client::protocol::wl_shm;

use super::hostile_requests::Scene;
use super::*;

/// The argument that has the test program be the filesystem.
pub const AS_FILESYSTEM: &str = "--as-filesystem";

/// A window of 100 by 100 pixels.
const SIZE: u32 = 40_000;

/// Serves a directory with one file, `pool`, for five seconds. It answers no read, and does not
/// answer the main thread of its parent, where the event loop is, when that closes the file or asks
/// for its attributes.
pub fn filesystem() {
    // SAFETY: plain system calls.
    let (parent, uid, gid) = unsafe {
        libc::alarm(5);
        (libc::getppid() as u32, libc::getuid(), libc::getgid())
    };
    let mut fuse = mount(&std::env::args().next_back().unwrap());
    println!("mounted");
    let mut request = vec![0; 1 << 17];
    while let Ok(length) = fuse.read(&mut request) {
        let number = |at: usize| u32::from_ne_bytes(request[at..at + 4].try_into().unwrap());
        let attributes = |node: u32| {
            let (mode, size) = if node == 1 { (0o040_755, 0) } else { (0o100_666, SIZE) };
            vec![node, 0, size, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, mode, 1, uid, gid, 0, 4096, 0]
        };
        // Those of fuse_opcode in linux/fuse.h; the answers are the structures there.
        let answer = match number(4) {
            // LOOKUP
            1 if &request[40..length] == b"pool\0" => {
                Some([vec![2, 0, 0, 0, 0, 0, 0, 0, 0, 0], attributes(2)].concat())
            }
            // GETATTR, which stat() and the like ask for
            3 if number(32) != parent => Some([vec![0; 4], attributes(number(16))].concat()),
            // OPEN
            14 => Some(vec![1, 0, 0, 0]),
            // INIT
            26 => Some(vec![7, 31, 0, 0, 0, 1 << 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            // FLUSH, by the thread that closes the file
            25 if number(32) != parent => Some(vec![]),
            // FORGET, which has no answer, GETATTR, READ, FLUSH and BATCH_FORGET, which has none either
            2 | 3 | 15 | 25 | 42 => continue,
            _ => None,
        };
        let error = if answer.is_some() { 0 } else { -libc::ENOSYS };
        let body = answer.unwrap_or_default();
        let reply = [vec![16 + 4 * body.len() as u32, error as u32, number(8), number(12)], body].concat();
        let _ = fuse.write(&reply.iter().flat_map(|word| word.to_ne_bytes()).collect::<Vec<u8>>());
    }
}

/// Has `fusermount3` mount the filesystem, as users may not, and gets the end to serve from it.
fn mount(directory: &str) -> File {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let mut command = Command::new("fusermount3");
    command.args(["-o", "nosuid,nodev", "--", directory]).env("_FUSE_COMMFD", theirs.as_raw_fd().to_string());
    // SAFETY: only a system call between fork and exec, and then plain C structures that outlive
    // the call, with room for the one descriptor.
    unsafe {
        let theirs = theirs.as_raw_fd();
        command.pre_exec(move || match libc::fcntl(theirs, libc::F_SETFD, 0) {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        });
        assert!(command.status().expect("fusermount3").success());
        let (mut byte, mut control) = (0u8, [0u64; 8]);
        let mut iov = libc::iovec { iov_base: (&raw mut byte).cast(), iov_len: 1 };
        let mut message: libc::msghdr = std::mem::zeroed();
        (message.msg_iov, message.msg_iovlen) = (&raw mut iov, 1);
        (message.msg_control, message.msg_controllen) = (control.as_mut_ptr().cast(), 64);
        assert!(libc::recvmsg(ours.as_raw_fd(), &raw mut message, libc::MSG_CMSG_CLOEXEC) > 0);
        let header = libc::CMSG_FIRSTHDR(&message);
        assert!(!header.is_null(), "a descriptor from fusermount3");
        File::from_raw_fd(libc::CMSG_DATA(header).cast::<i32>().read_unaligned())
    }
}

/// The mounted filesystem.
struct Filesystem {
    process: Child,
    directory: PathBuf,
}

impl Filesystem {
    /// `None` where FUSE cannot be used, as in most containers.
    fn new() -> Option<Self> {
        let directory = PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap()).join("fuse");
        std::fs::create_dir_all(&directory).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg(AS_FILESYSTEM).arg(&directory).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut process = command.spawn().unwrap();
        if process.stdout.take().unwrap().read_exact(&mut [0; 8]).is_ok() {
            return Some(Self { process, directory });
        }
        let _ = process.wait();
        println!("SKIPPED, nothing was tested: the next one needs FUSE, with /dev/fuse and fusermount3");
        None
    }
}

impl Drop for Filesystem {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = Command::new("fusermount3").args(["-u", "-z", "--"]).arg(&self.directory).status();
    }
}

/// Draws the window with 100 by 100 pixels of a file.
fn paint_from(file: &File, state: &client::State, qh: &QueueHandle<client::State>) {
    let shm: wl_shm::WlShm = state.bind_again(qh, 1);
    let pool = shm.create_pool(file.as_fd(), SIZE as i32, qh, ());
    let buffer = pool.create_buffer(0, 100, 100, 400, Format::Argb8888, qh, ());
    state.surface().attach(Some(&buffer), 0, 0);
    state.surface().damage_buffer(0, 0, 100, 100);
    state.surface().commit();
}

/// Without the check of the file, the compositor stands still until the filesystem ends.
fn expect_refusal(write: bool) {
    let Some(filesystem) = Filesystem::new() else { return };
    let file = File::options().read(true).write(write).open(filesystem.directory.join("pool")).unwrap();
    let scene = Scene::new();
    let started = Instant::now();
    scene.hostile.run(move |state, qh| {
        paint_from(&file, state, qh);
        // Closing it here is not what is tested.
        std::mem::forget(file);
    });
    scene.expect_error("wl_shm", wl_shm::Error::InvalidFd as u32);
    assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
}

pub fn that_are_not_read_end_only_the_client() {
    expect_refusal(true);
}

/// A file that cannot be mapped is closed right away, and that waits for the filesystem, too.
pub fn that_are_not_closed_end_only_the_client() {
    expect_refusal(false);
}

/// The compositor looks whether smithay still has the files of pools that are gone, by their numbers,
/// which such files can have by then. That they are files of the client here, which is the same
/// process, makes no difference.
#[cfg(target_pointer_width = "32")]
pub fn with_the_number_of_a_pool_do_no_harm() {
    use super::address_space::{sparse_files, sparse_pool};

    let Some(filesystem) = Filesystem::new() else { return };
    let file = File::options().read(true).write(true).open(filesystem.directory.join("pool")).unwrap();
    let scene = Scene::new();
    let started = Instant::now();
    scene.send(move |state, qh, connection| {
        let pools: Vec<_> = (0..20).map(|_| sparse_pool(state, qh, 4096)).collect();
        hostile_limits::wait_until_handled(connection);
        let numbers = sparse_files();
        assert!(numbers.len() >= pools.len(), "{numbers:?}");
        pools.iter().for_each(|pool| pool.destroy());
        hostile_limits::wait_until_handled(connection);
        while !sparse_files().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(2), "smithay keeps the files of pools");
            std::thread::sleep(Duration::from_millis(1));
        }
        // New files get the lowest numbers that are free.
        let files: Vec<_> = (0..200).map(|_| file.try_clone().unwrap()).collect();
        assert!(files.iter().any(|file| numbers.contains(&file.as_raw_fd())), "no number was used again");
        // Has the compositor look.
        sparse_pool(state, qh, 4096);
        hostile_limits::wait_until_handled(connection);
    });
    scene.expect_not_disturbed();
    assert!(started.elapsed() < Duration::from_secs(3), "took {:?}", started.elapsed());
}

/// Programs without `memfd_create()` put their buffers into a file, wherever they may.
pub fn checks_let_files_on_a_disk_be_shown() {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    // Next to the program, as the directory for temporary files may be in memory.
    let path = std::env::current_exe().unwrap().with_extension(format!("pool-{}", std::process::id()));
    let mut file = File::options().read(true).write(true).create_new(true).open(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    file.write_all(&BLUE.to_le_bytes().repeat(SIZE as usize / 4)).unwrap();
    client.run(move |state, qh| paint_from(&file, state, qh));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.width == 100.0);
    assert_eq!(color_of(&toplevel), BLUE);
}
