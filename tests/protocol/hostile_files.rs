//! Files that belong to a filesystem in user space, which any user can have and which need not
//! answer: as shared memory, and to have a selection or a drag written into. Also files that get
//! smaller while they are shared memory, which smithay then replaces.

use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use wayland_client::protocol::wl_shm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::Connection;

use super::client::Client;
use super::hostile_receive::{drag, finish, two_clients};
use super::hostile_requests::Scene;
use super::program_start::run_starter;
use super::*;

/// The argument that has the test program be the filesystem.
pub const AS_FILESYSTEM: &str = "--as-filesystem";

/// The argument after it for a process that is in a mount namespace of its own, where it is root and
/// mounts the filesystem itself.
const ELSEWHERE: &str = "elsewhere";
/// The same, with an overlay in `merged` next to the directory, which has the filesystem below it.
const BELOW_OVERLAY: &str = "below-overlay";

/// Starts a program as root of new user and mount namespaces, whose mounts are not listed here.
fn in_namespace() -> Command {
    let mut command = Command::new("unshare");
    command.args(["--user", "--map-root-user", "--mount", "--"]);
    command
}

/// A window of 100 by 100 pixels.
const SIZE: u32 = 40_000;

/// Serves a directory with one file, `pool`, for five seconds. It answers no read, and does not
/// answer the main thread of its parent, where the event loop is, when that closes the file or asks
/// for its attributes or for those of the filesystem.
pub fn filesystem() {
    // SAFETY: plain system calls.
    let (parent, uid, gid) = unsafe {
        libc::alarm(5);
        (libc::getppid() as u32, libc::getuid(), libc::getgid())
    };
    let directory = std::env::args().next_back().unwrap();
    let place = std::env::args().skip_while(|argument| argument != AS_FILESYSTEM).nth(1).unwrap();
    let mut fuse = if place == directory { mount(&directory) } else { mount_as_root(&directory) };
    if place == BELOW_OVERLAY {
        // The overlay asks the filesystem while it is mounted, so somebody else has to do that.
        let script = r#"mkdir -p "$0/../upper" "$0/../work" "$0/../merged" &&
            mount -t overlay -o "userxattr,lowerdir=$0,upperdir=$0/../upper,workdir=$0/../work" overlay "$0/../merged" &&
            echo mounted"#;
        let mut command = Command::new("sh");
        command.arg("-c").arg(script).arg(&directory);
        std::thread::spawn(move || command.status());
    } else {
        println!("mounted");
    }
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
            // STATFS, which an overlay asks for when it is mounted: names of 255 bytes
            17 if number(32) != parent => Some([vec![0; 11], vec![255], vec![0; 8]].concat()),
            // OPEN
            14 => Some(vec![1, 0, 0, 0]),
            // INIT
            26 => Some(vec![7, 31, 0, 0, 0, 1 << 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            // FLUSH, by the thread that closes the file
            25 if number(32) != parent => Some(vec![]),
            // FORGET, which has no answer, GETATTR, READ, STATFS, FLUSH and BATCH_FORGET, which has none
            // either
            2 | 3 | 15 | 17 | 25 | 42 => continue,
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

/// Mounts the filesystem with the system call, as root may, also that of a namespace.
fn mount_as_root(directory: &str) -> File {
    let fuse = File::options().read(true).write(true).open("/dev/fuse").expect("/dev/fuse");
    let options = format!("fd={},rootmode=40000,user_id=0,group_id=0\0", fuse.as_raw_fd());
    let directory = std::ffi::CString::new(directory).unwrap();
    // SAFETY: all of them are strings with their terminators.
    let result = unsafe {
        let flags = libc::MS_NOSUID | libc::MS_NODEV;
        libc::mount(c"test".as_ptr(), directory.as_ptr(), c"fuse".as_ptr(), flags, options.as_ptr().cast())
    };
    assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
    fuse
}

/// The mounted filesystem.
struct Filesystem {
    process: Child,
    directory: PathBuf,
    /// Whether it is mounted in this namespace, and not in one that goes with its process.
    here: bool,
}

impl Filesystem {
    /// `None` where FUSE cannot be used, as in most containers.
    fn new() -> Option<Self> {
        let directory = PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap()).join("fuse");
        std::fs::create_dir_all(&directory).unwrap();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.arg(AS_FILESYSTEM).arg(&directory);
        let filesystem = Self::start(command, directory, true);
        if filesystem.is_none() {
            println!("SKIPPED, nothing was tested: the next one needs FUSE, with /dev/fuse and fusermount3");
        }
        filesystem
    }

    /// One that is mounted in a namespace of its own and not here, at `place`. `None` where FUSE
    /// cannot be used, or no such namespace or overlay can be made.
    fn elsewhere(place: &str) -> Option<Self> {
        // In a directory of its own, for what the overlay needs next to it.
        let directory = PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap()).join(place).join("fuse");
        std::fs::create_dir_all(&directory).unwrap();
        let mut command = in_namespace();
        command.arg(std::env::current_exe().unwrap()).args([AS_FILESYSTEM, place]).arg(&directory);
        let filesystem = Self::start(command, directory, false);
        if filesystem.is_none() {
            println!(
                "SKIPPED, nothing was tested: the next one needs /dev/fuse and a mount namespace of its own \
                 (`unshare --user --map-root-user --mount`), in which an overlay can be mounted"
            );
        }
        filesystem
    }

    /// Waits until the process says that it has mounted.
    fn start(mut command: Command, directory: PathBuf, here: bool) -> Option<Self> {
        let mut process = command.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        if process.stdout.take().unwrap().read_exact(&mut [0; 8]).is_ok() {
            return Some(Self { process, directory, here });
        }
        let _ = process.kill();
        let _ = process.wait();
        None
    }

    /// The root directory as the process of the filesystem has it, which can be in another namespace.
    fn root(&self) -> PathBuf {
        PathBuf::from(format!("/proc/{}/root", self.process.id()))
    }
}

/// The path below a root directory, like that of another process.
fn below(root: &std::path::Path, path: &std::path::Path) -> PathBuf {
    root.join(path.strip_prefix("/").unwrap())
}

/// Whether this file is of a mount that is listed here.
fn is_of_listed_mount(file: &File) -> bool {
    let fdinfo = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", file.as_raw_fd())).unwrap();
    let id = fdinfo.lines().find_map(|line| line.strip_prefix("mnt_id:")).unwrap().trim();
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    mounts.lines().any(|line| line.split(' ').next() == Some(id))
}

impl Drop for Filesystem {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        if self.here {
            let _ = Command::new("fusermount3").args(["-u", "-z", "--"]).arg(&self.directory).status();
        }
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
    expect_refusal_of(file);
}

/// The file is one of the filesystem, which has to be alive until this returns.
fn expect_refusal_of(file: File) {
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

/// A file of a mount of another namespace is looked up by its device, which must not ask the
/// filesystem either. This one is mounted here as well.
pub fn of_a_mount_elsewhere_end_only_the_client() {
    let Some(filesystem) = Filesystem::new() else { return };
    let Some(namespace) = Namespace::new() else { return };
    let file = File::open(below(&namespace.root(), &filesystem.directory.join("pool"))).unwrap();
    assert!(!is_of_listed_mount(&file));
    expect_refusal_of(file);
}

/// Its device is that of no mount here.
pub fn that_are_mounted_elsewhere_end_only_the_client() {
    let Some(filesystem) = Filesystem::elsewhere(ELSEWHERE) else { return };
    let file = File::open(below(&filesystem.root(), &filesystem.directory.join("pool"))).unwrap();
    assert!(!is_of_listed_mount(&file));
    expect_refusal_of(file);
}

/// The overlay is not mounted here, and its upper layer is on a filesystem that is. The file is
/// only read, as it would be copied to the upper layer otherwise, for which the filesystem is asked.
pub fn below_an_overlay_elsewhere_end_only_the_client() {
    let Some(filesystem) = Filesystem::elsewhere(BELOW_OVERLAY) else { return };
    let file = File::open(below(&filesystem.root(), &filesystem.directory.join("../merged/pool"))).unwrap();
    assert!(!is_of_listed_mount(&file));
    expect_refusal_of(file);
}

/// A process in a mount namespace of its own, which has a copy of every mount that is here.
struct Namespace(Child);

impl Namespace {
    /// `None` where users can have no such namespace.
    fn new() -> Option<Self> {
        let mut command = in_namespace();
        command.args(["sh", "-c", "echo mounted; read line"]);
        let process = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        let mut namespace = Self(process.ok()?);
        if namespace.0.stdout.take().unwrap().read_exact(&mut [0; 8]).is_ok() {
            return Some(namespace);
        }
        println!(
            "SKIPPED, nothing was tested: the next one needs a mount namespace of its own \
             (`unshare --user --map-root-user --mount`)"
        );
        None
    }

    fn root(&self) -> PathBuf {
        PathBuf::from(format!("/proc/{}/root", self.0.id()))
    }
}

impl Drop for Namespace {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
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
    // Next to the program, as the directory for temporary files may be in memory.
    show_file(std::env::current_exe().unwrap().with_extension(format!("pool-{}", std::process::id())));
}

pub fn checks_let_files_in_a_tmpfs_be_shown() {
    let directory = std::path::Path::new("/dev/shm");
    if !directory.is_dir() {
        return println!("SKIPPED, nothing was tested: the next one needs /dev/shm");
    }
    show_file(directory.join(format!("swc-pool-{}", std::process::id())));
}

/// The programs of a container or a sandbox have their files in mounts that are not listed here,
/// while the filesystem may well be mounted here, too.
pub fn checks_let_files_of_a_mount_elsewhere_be_shown() {
    use std::os::unix::fs::MetadataExt;

    let Some(namespace) = Namespace::new() else { return };
    let path = std::env::current_exe().unwrap().with_extension(format!("pool-elsewhere-{}", std::process::id()));
    let device = std::fs::metadata(path.parent().unwrap()).unwrap().dev();
    let device = format!("{}:{}", libc::major(device), libc::minor(device));
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    if !mounts.lines().any(|line| line.split(' ').nth(2) == Some(&device)) {
        // As on btrfs, whose files have the number of their subvolume.
        return println!("SKIPPED, nothing was tested: the device of {path:?} is not that of a mount");
    }
    let file = show_file_below(&namespace.root(), path);
    // Or it was shown for another reason.
    assert!(!is_of_listed_mount(&file));
    // SAFETY: a plain system call that changes nothing.
    assert!(unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) } < 0);
}

/// Creates this file, and has a client draw its window from it.
fn show_file(path: PathBuf) {
    show_file_below(std::path::Path::new("/"), path);
}

/// Creates this file below a root directory, which can be that of a process in another namespace,
/// and has a client draw its window from it. Returns another descriptor of the file.
fn show_file_below(root: &std::path::Path, path: PathBuf) -> File {
    let fixture = Fixture::new();
    let (client, _) = fixture.client_with_window("one", 200, 100, RED);
    let mut file = File::options().read(true).write(true).create_new(true).open(below(root, &path)).unwrap();
    std::fs::remove_file(path).unwrap();
    let same = file.try_clone().unwrap();
    file.write_all(&BLUE.to_le_bytes().repeat(SIZE as usize / 4)).unwrap();
    client.run(move |state, qh| paint_from(&file, state, qh));
    let toplevel = fixture.wait_for_toplevel("one", |t| t.width == 100.0);
    assert_eq!(color_of(&toplevel), BLUE);
    same
}

/// A file in memory of this size.
fn memory_file(flags: libc::c_uint, size: u64) -> std::io::Result<File> {
    // SAFETY: a plain system call, whose new descriptor is owned right away.
    let file = unsafe {
        let file = libc::memfd_create(c"test-replaced".as_ptr(), libc::MFD_CLOEXEC | flags);
        if file < 0 {
            return Err(std::io::Error::last_os_error());
        }
        File::from_raw_fd(file)
    };
    file.set_len(size)?;
    Ok(file)
}

/// Makes the file of a pool empty and draws the window from it, once the compositor has mapped it.
/// Does nothing if the pool was refused.
fn paint_from_what_is_gone(
    file: &File,
    pool: &WlShmPool,
    state: &client::State,
    qh: &QueueHandle<client::State>,
    connection: &Connection,
) {
    hostile_limits::wait_until_handled(connection);
    if connection.backend().last_error().is_some() {
        return;
    }
    file.set_len(0).unwrap();
    let buffer = pool.create_buffer(0, 100, 100, 400, Format::Argb8888, qh, ());
    state.surface().attach(Some(&buffer), 0, 0);
    state.surface().damage_buffer(0, 0, 100, 100);
    state.surface().commit();
}

/// Without the check, smithay fails to replace the pool and SIGBUS ends the compositor.
pub fn of_huge_pages_end_only_the_client() {
    const HUGE_PAGE: usize = 2 << 20;
    let file = memory_file(libc::MFD_HUGETLB | libc::MFD_HUGE_2MB, HUGE_PAGE as u64);
    let has_page = file.as_ref().is_ok_and(|file| {
        // SAFETY: a new mapping that nothing uses is made and removed.
        unsafe {
            let access = libc::PROT_READ | libc::PROT_WRITE;
            let address = libc::mmap(std::ptr::null_mut(), HUGE_PAGE, access, libc::MAP_SHARED, file.as_raw_fd(), 0);
            address != libc::MAP_FAILED && libc::munmap(address, HUGE_PAGE) == 0
        }
    });
    if !has_page {
        return println!("SKIPPED, nothing was tested: the next one needs vm.nr_hugepages above 0");
    }
    let file = file.unwrap();
    let scene = Scene::new();
    scene.send(move |state, qh, connection| {
        // Half a page of the file.
        let pool = state.shm().create_pool(file.as_fd(), HUGE_PAGE as i32 / 2, qh, ());
        paint_from_what_is_gone(&file, &pool, state, qh, connection);
    });
    scene.expect_error("wl_shm", wl_shm::Error::InvalidFd as u32);
}

/// How the arguments for `program_start::starter()` begin that end up in [`run_replaced()`].
pub const REPLACED: &str = "replaced-";

const MIB: u64 = 1 << 20;

/// Has the kernel refuse this thread memory of exactly this size, as if there was not enough. Files
/// can still be mapped, and addresses without access.
fn refuse_memory(size: u64) {
    use libc::{BPF_ABS, BPF_JEQ, BPF_JMP, BPF_JSET, BPF_K, BPF_LD, BPF_RET, BPF_W};
    #[cfg(target_pointer_width = "32")]
    const MMAP: libc::c_long = libc::SYS_mmap2;
    #[cfg(target_pointer_width = "64")]
    const MMAP: libc::c_long = libc::SYS_mmap;
    let statement = |code: u32, k: u32| libc::sock_filter { code: code as u16, jt: 0, jf: 0, k };
    let load = |offset: usize| statement(BPF_LD | BPF_W | BPF_ABS, offset as u32);
    // The lower half of an argument.
    let argument = |number: usize| {
        let half = if cfg!(target_endian = "big") { 4 } else { 0 };
        load(std::mem::offset_of!(libc::seccomp_data, args) + 8 * number + half)
    };
    // Goes on if it holds, and else to the last line but one, which is `left` lines away.
    let check = |test: u32, k: u32, left: u8| libc::sock_filter { jf: left, ..statement(BPF_JMP | test | BPF_K, k) };
    let mut filter = [
        load(std::mem::offset_of!(libc::seccomp_data, nr)),
        check(BPF_JEQ, MMAP as u32, 7),
        argument(1),
        check(BPF_JEQ, size as u32, 5),
        argument(2),
        check(BPF_JSET, libc::PROT_WRITE as u32, 3),
        argument(3),
        check(BPF_JSET, libc::MAP_ANONYMOUS as u32, 1),
        statement(BPF_RET | BPF_K, libc::SECCOMP_RET_ERRNO | libc::ENOMEM as u32),
        statement(BPF_RET | BPF_K, libc::SECCOMP_RET_ALLOW),
    ];
    let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
    // SAFETY: the program and its filter live for the calls.
    unsafe {
        assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
        assert_eq!(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &raw const program), 0);
    }
}

/// Leaves this process as many more bytes of addresses.
fn leave_addresses(bytes: u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let used = status.lines().find_map(|line| line.strip_prefix("VmSize:")).unwrap();
    let kib: u64 = used.trim().trim_end_matches(" kB").parse().unwrap();
    let limit = libc::rlimit { rlim_cur: (kib * 1024 + bytes) as libc::rlim_t, rlim_max: libc::RLIM_INFINITY };
    // SAFETY: the limit is a valid one.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) }, 0);
}

/// The cases that change what the process gets from the kernel.
pub fn run_replaced(case: &str) {
    let scene = Scene::new();
    let file = memory_file(0, 192 * MIB).unwrap();
    match case.strip_prefix(REPLACED).unwrap() {
        "created" => {
            refuse_memory(192 * MIB);
            scene.send(move |state, qh, connection| {
                let pool = state.shm().create_pool(file.as_fd(), 192 * MIB as i32, qh, ());
                paint_from_what_is_gone(&file, &pool, state, qh, connection);
            });
            scene.expect_error("wl_shm", wl_shm::Error::InvalidFd as u32);
        }
        "resized" => {
            refuse_memory(192 * MIB);
            scene.send(move |state, qh, connection| {
                let pool = state.shm().create_pool(file.as_fd(), MIB as i32, qh, ());
                pool.resize(192 * MIB as i32);
                paint_from_what_is_gone(&file, &pool, state, qh, connection);
            });
            scene.expect_error("wl_shm_pool", wl_shm::Error::InvalidFd as u32);
        }
        // There are addresses for the larger pool only once those of the smaller one are free.
        "few-addresses" => {
            let (keep, kept) = std::sync::mpsc::channel();
            let shared = file.try_clone().unwrap();
            scene.send(move |state, qh, _| {
                let pool = state.shm().create_pool(shared.as_fd(), 128 * MIB as i32, qh, ());
                keep.send(pool).unwrap();
            });
            let pool = kept.recv().unwrap();
            leave_addresses(100 * MIB);
            scene.send(move |_, _, _| pool.resize(192 * MIB as i32));
            scene.expect_not_disturbed();
        }
        _ => panic!("no such case"),
    }
}

/// Without the check, SIGBUS ends the process of this case, and of the next.
pub fn that_cannot_be_replaced_end_only_the_client() {
    run_starter("replaced-created", |_| {});
}

pub fn that_grow_until_they_cannot_be_replaced_end_only_the_client() {
    run_starter("replaced-resized", |_| {});
}

pub fn checks_let_pools_grow_with_few_addresses() {
    run_starter("replaced-few-addresses", |_| {});
}

/// The type the test client always offers.
const TEXT: &str = "text/plain;charset=utf-8";
/// How many requests a client gets that it has not read (`MAX_REQUESTS` in `src/receive.rs`).
const MAX_REQUESTS: usize = 256;

/// Has a client ask with a file that is not closed, and waits until the compositor has handled
/// that. It stands still until the filesystem ends if it closes the file itself. Returns whether
/// there was a filesystem to ask with.
fn receive_into_file(
    fixture: &Fixture,
    client: &Client,
    receive: impl Fn(&client::State, &str, BorrowedFd) + Send + 'static,
    mime_type: &'static str,
    times: usize,
) -> bool {
    let Some(filesystem) = Filesystem::new() else { return false };
    let file = File::options().write(true).open(filesystem.directory.join("pool")).unwrap();
    let started = Instant::now();
    let connection = client.connection.clone();
    let (done, is_done) = std::sync::mpsc::channel();
    client.run(move |state, _| {
        for _ in 0..times {
            receive(state, mime_type, file.as_fd());
        }
        connection.roundtrip().expect("the client to be connected");
        // Closing it here is not what is tested.
        std::mem::forget(file);
        done.send(()).unwrap();
    });
    fixture.wait("the requests to be handled", || is_done.try_recv().is_ok());
    fixture.settle();
    assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
    true
}

fn receive_clipboard(state: &client::State, mime_type: &str, file: BorrowedFd) {
    state.offer.as_ref().expect("a clipboard").receive(mime_type.into(), file);
}

pub fn that_are_not_closed_can_get_the_clipboard() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    first.run(|state, qh| state.copy(qh, "from one"));
    // smithay tells a client about its own selection by itself, without `Source::offer_to()`.
    fixture.wait("its own text", || first.log(|log| log.clipboard == ["from one"]));
    let asked = || first.log(|log| log.asked);
    let before = asked();
    receive_into_file(&fixture, &first, receive_clipboard, TEXT, 1);
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.clipboard == ["from one"]));
    // The source is asked, as for any other file.
    if receive_into_file(&fixture, &second, receive_clipboard, TEXT, 1) {
        fixture.wait("the source to be asked", || asked() == before + 3);
    }
    // One that was not offered is refused by smithay.
    receive_into_file(&fixture, &second, receive_clipboard, "image/png", 1);

    second.run(|state, _| state.paste_as(vec![TEXT.into()]));
    fixture.wait("the text once more", || second.log(|log| log.clipboard == ["from one", "from one"]));
}

/// Beyond the limit the requests are not passed on, and their files are closed all the same.
pub fn that_are_not_closed_can_be_too_many() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    first.run(|state, qh| state.copy(qh, "from one"));
    fixture.wait("its own text", || first.log(|log| log.clipboard == ["from one"]));
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.clipboard == ["from one"]));
    fixture.settle();
    let asked = first.log(|log| log.asked);
    let busy = fixture.keep_busy(&first);
    second.run(|state, _| state.ask_for_clipboard(MAX_REQUESTS));
    finish(&fixture, &second);
    receive_into_file(&fixture, &second, receive_clipboard, TEXT, 20);
    drop(busy);
    fixture.wait("the requests", || first.log(|log| log.asked >= asked + MAX_REQUESTS - 1));
    fixture.settle();
    second.run(|state, _| state.paste_as(vec![TEXT.into()]));
    fixture.wait("the text once more", || second.log(|log| log.clipboard == ["from one", "from one"]));
}

pub fn that_are_not_closed_can_get_the_primary_selection() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    let receive = |state: &client::State, mime_type: &str, file: BorrowedFd| {
        state.primary_offer.as_ref().expect("a primary selection").receive(mime_type.into(), file);
    };
    first.run(|state, qh| state.select(qh, "selected in one"));
    fixture.wait("its own text", || first.log(|log| log.primary == ["selected in one"]));
    receive_into_file(&fixture, &first, receive, TEXT, 1);
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.primary == ["selected in one"]));
    receive_into_file(&fixture, &second, receive, TEXT, 1);
}

pub fn that_are_not_closed_can_get_a_drag() {
    let fixture = Fixture::new();
    let (first, second, one, _) = two_clients(&fixture);
    drag(&fixture, &first, &second, one);
    let receive = |state: &client::State, mime_type: &str, file: BorrowedFd| {
        state.drag_offer.as_ref().expect("a drag").receive(mime_type.into(), file);
    };
    receive_into_file(&fixture, &second, receive, TEXT, 1);
    fixture.compositor.pointer_button(BTN_LEFT, false);
    fixture.wait("the drop", || second.log(|log| log.dropped == ["dragged"]));
}

/// What is not known to close at once still gets all that the source writes, and then ends.
pub fn checks_let_sockets_get_the_clipboard() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    first.run(|state, qh| state.copy(qh, "from one"));
    fixture.wait("its own text", || first.log(|log| log.clipboard == ["from one"]));
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.clipboard == ["from one"]));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ours = OwnedFd::from(TcpStream::connect(listener.local_addr().unwrap()).unwrap());
    let theirs = listener.accept().unwrap().0;
    theirs.set_nonblocking(true).unwrap();
    second.run(move |state, _| receive_clipboard(state, TEXT, ours.as_fd()));
    let text = RefCell::new(Vec::new());
    fixture.wait("the text and its end", || (&theirs).read_to_end(&mut text.borrow_mut()).is_ok());
    assert_eq!(*text.borrow(), b"from one");
}

/// A socket that does not block and is read slowly has room only now and then, which is not the end.
pub fn checks_let_slow_sockets_get_all_of_the_clipboard() {
    let fixture = Fixture::new();
    let (first, second, _, two) = two_clients(&fixture);
    // Its lines differ, so that a piece that is lost, repeated or misplaced is noticed.
    let expected: String = (0..1 << 19).map(|line| format!("{line:07}\n")).collect();
    let copied = expected.clone();
    first.run(move |state, qh| state.copy(qh, &copied));
    fixture.wait("its own text", || first.log(|log| log.clipboard.first() == Some(&expected)));
    fixture.compositor.activate(two);
    fixture.wait("the text", || second.log(|log| log.clipboard.first() == Some(&expected)));
    let (ours, theirs) = UnixStream::pair().unwrap();
    ours.set_nonblocking(true).unwrap();
    theirs.set_nonblocking(true).unwrap();
    second.run(move |state, _| receive_clipboard(state, TEXT, ours.as_fd()));
    let text = RefCell::new(Vec::new());
    // One piece per turn, with time for the socket to fill up in between.
    fixture.wait("the text and its end", || {
        let mut piece = vec![0; 1 << 16];
        match (&theirs).read(&mut piece) {
            Ok(length) => {
                text.borrow_mut().extend_from_slice(&piece[..length]);
                length == 0
            }
            Err(error) => {
                assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
                false
            }
        }
    });
    let text = text.into_inner();
    assert_eq!(text.len(), expected.len());
    assert!(text == expected.as_bytes(), "the text is not the one that was copied");
}
