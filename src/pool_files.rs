//! Which files clients can use as shared memory.
//!
//! The kernel asks a filesystem in user space (FUSE) for the pages of a file when they are read,
//! has it write back what is dirty when the file is mapped, and tells it when a descriptor is
//! closed. Any user can have such a filesystem, and one that does not answer would stop the
//! thread that waits for it, which here is that of the event loop, for good.
//!
//! A client can also make a file smaller while it is mapped. Reading what is gone raises SIGBUS,
//! and smithay's handler for that puts memory of our own in the place of the pool. If it gets none,
//! the signal ends the compositor, so pools for which that would fail are refused.

use std::collections::VecDeque;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::sync::Mutex;

/// Whether no client can keep the compositor waiting with this file. Nothing here asks a
/// filesystem in user space, as `fstat()`, `fstatfs()` and `lseek()` do. A number that is not open
/// is not safe.
pub fn is_safe(file: impl AsRawFd) -> bool {
    // Only files in memory have seals: those of `memfd_create()`, and those in a tmpfs.
    // SAFETY: a plain system call that changes nothing, and fails for a descriptor that is closed.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) } >= 0 {
        return true;
    }
    let fdinfo = std::fs::read(format!("/proc/self/fdinfo/{}", file.as_raw_fd()));
    let mountinfo = match std::fs::read("/proc/self/mountinfo") {
        Ok(mountinfo) => mountinfo,
        Err(error) => {
            static TOLD: std::sync::Once = std::sync::Once::new();
            TOLD.call_once(|| {
                report!(
                    "slint-wayland-compositor: cannot read /proc/self/mountinfo ({error}), so clients that have \
                     their shared memory in files on a disk are disconnected"
                );
            });
            return false;
        }
    };
    let Ok(fdinfo) = fdinfo else { return false };
    let mountinfo = String::from_utf8_lossy(&mountinfo);
    // A mount that is not listed was made in another namespace, as that of a container or a
    // sandbox, where users may put anything on top of their FUSE.
    is_on_safe_mount(&String::from_utf8_lossy(&fdinfo), &mountinfo)
        .unwrap_or_else(|| is_on_safe_device(file.as_raw_fd(), &mountinfo))
}

/// Whether a filesystem of this kind is one in user space: also `fuseblk` and those with a name of
/// their own, like `fuse.sshfs`.
fn is_in_user_space(kind: &str) -> bool {
    kind.starts_with("fuse")
}

/// Takes what /proc says about a descriptor and about the mounts. `None` for a mount that is not
/// among them.
fn is_on_safe_mount(fdinfo: &str, mountinfo: &str) -> Option<bool> {
    let Some(id) = fdinfo.lines().find_map(|line| line.strip_prefix("mnt_id:")).map(str::trim) else {
        return Some(false);
    };
    let mount = mountinfo.lines().find(|line| line.split(' ').next() == Some(id))?;
    let kind = mount.split_once(" - ").and_then(|(_, rest)| rest.split(' ').next());
    Some(kind.is_some_and(|kind| !is_in_user_space(kind)))
}

/// `OVERLAYFS_SUPER_MAGIC`
const OVERLAY: u32 = 0x794c_7630;

/// The oldest kernel on which a file of a mount that is not listed is looked at, as (major, minor).
///
/// What [`is_on_safe_device()`] relies on is older, but was not looked up release by release: FUSE
/// answers `statx()` with `AT_STATX_DONT_SYNC` from what the kernel has since 4.20 and asked its
/// server before, and an overlay tells a device number of its own for all of its files since 5.7,
/// where it told that of the filesystem of its upper layer before.
const DEVICES_SINCE: (u32, u32) = (5, 10);

/// For a regular file of a mount of another namespace: whether the filesystem it is on is mounted
/// here as well, and is none in user space.
///
/// It is found by its device number. The file is open, so the number is taken while this runs: of
/// the filesystem itself, of a subvolume of btrfs or of a layer of an overlay. The latter two are
/// numbers that no mount has, here or elsewhere, so such files stay refused, like those of an
/// overlay that is not mounted here, whatever its layers are.
fn is_on_safe_device(file: RawFd, mountinfo: &str) -> bool {
    if !kernel_has(DEVICES_SINCE) {
        return false;
    }
    // SAFETY: all of `statx` are integers.
    let mut stat: libc::statx = unsafe { std::mem::zeroed() };
    // With `AT_STATX_DONT_SYNC`, and nothing asked for, FUSE answers with what the kernel has and
    // does not ask its server, also below an overlay, which passes the flag on.
    let flags = libc::AT_EMPTY_PATH | libc::AT_STATX_DONT_SYNC;
    // SAFETY: the path is a string with its terminator, and `stat` has room for the answer.
    if unsafe { libc::statx(file, c"".as_ptr(), flags, 0, &raw mut stat) } != 0 {
        return false;
    }
    // Nothing but files: a device, for one, is not where its node is.
    let is_file = stat.stx_mask & libc::STATX_TYPE != 0 && u32::from(stat.stx_mode) & libc::S_IFMT == libc::S_IFREG;
    let device = format!("{}:{}", stat.stx_dev_major, stat.stx_dev_minor);
    let Some(kinds) = kinds_of_device(&device, mountinfo).filter(|_| is_file) else { return false };
    if kinds.iter().any(|kind| is_in_user_space(kind)) {
        return false;
    }
    // The filesystem is one of this namespace now, and is asked like for a file of a listed mount.
    // An overlay that told the device of another filesystem, as before 5.7, is refused: a file
    // that was opened before it was copied to the upper layer still reads the lower one.
    // SAFETY: a structure of plain numbers, which the call fills in. It lives for the call.
    let is_overlay = unsafe {
        let mut about: libc::statfs64 = std::mem::zeroed();
        if libc::fstatfs64(file, &raw mut about) != 0 {
            return false;
        }
        // The type of the field depends on the target.
        about.f_type as u32 == OVERLAY
    };
    kinds.iter().all(|kind| (*kind == "overlay") == is_overlay)
}

/// The kinds of the filesystems that are mounted from a device (`major:minor`), one for each of
/// its mounts, or `None` if it has none or a line cannot be read.
fn kinds_of_device<'a>(device: &str, mountinfo: &'a str) -> Option<Vec<&'a str>> {
    let mounts = mountinfo.lines().filter(|line| line.split(' ').nth(2) == Some(device));
    let kinds: Option<Vec<_>> = mounts.map(|line| line.split_once(" - ")?.1.split(' ').next()).collect();
    kinds.filter(|kinds| !kinds.is_empty())
}

/// Whether the kernel is at least of this release.
fn kernel_has(release: (u32, u32)) -> bool {
    static RUNNING: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
    let running = RUNNING.get_or_init(|| {
        // SAFETY: all of `utsname` are arrays of characters, which the call fills with strings
        // that have their terminators.
        let name = unsafe {
            let mut name: libc::utsname = std::mem::zeroed();
            if libc::uname(&raw mut name) != 0 {
                return None;
            }
            std::ffi::CStr::from_ptr(name.release.as_ptr()).to_string_lossy().into_owned()
        };
        release_of(&name)
    });
    running.is_some_and(|running| running >= release)
}

/// The first two numbers of the release a kernel names, like `6.8.0-31-generic` or `6.12-rc1`.
fn release_of(name: &str) -> Option<(u32, u32)> {
    let number = |part: &str| part[..part.find(|c: char| !c.is_ascii_digit()).unwrap_or(part.len())].parse().ok();
    let (major, rest) = name.split_once('.')?;
    Some((major.parse().ok()?, number(rest)?))
}

/// Whether smithay could put memory in the place of a pool of this size. Only for a file that
/// [`is_safe()`] accepts, as this asks the filesystem. The size must not be zero.
pub fn is_replaceable(file: impl AsRawFd, size: usize) -> bool {
    // SAFETY: a structure of plain numbers, which the call fills in. It lives for the call.
    let kind = unsafe {
        let mut about: libc::statfs64 = std::mem::zeroed();
        if libc::fstatfs64(file.as_raw_fd(), &raw mut about) != 0 {
            return false;
        }
        about.f_type
    };
    // Mappings of huge pages can only be replaced in whole pages of theirs. The type of these
    // numbers depends on the target.
    kind as u32 != libc::HUGETLBFS_MAGIC as u32 && is_mappable(size)
}

/// Whether the kernel grants memory of this size, as smithay needs it for a replacement.
///
/// That is how it is at this moment, and more cannot be known: memory can run out before it is
/// needed, for instance where the kernel promises no more than there is (strict overcommit).
/// Nothing is written to the memory, so this costs two system calls, whatever the size.
pub fn is_mappable(size: usize) -> bool {
    try_mapping(size, libc::PROT_READ | libc::PROT_WRITE)
        // No addresses for another mapping, as can happen on 32-bit targets, say nothing about the
        // memory, and memory without access takes nothing else. A replacement has the addresses of
        // the pool, and smithay unmaps a pool before it maps it larger. If there are none for the
        // pool itself, smithay refuses it.
        || !try_mapping(size, libc::PROT_NONE)
}

/// Whether memory of this size can be mapped with this access. It is unmapped at once.
///
/// It is not put in the place of another mapping, as a replacement is, although the kernel then
/// does not look at `RLIMIT_DATA`, which can have a pool refused here for nothing: if that fails,
/// what was in the place may be gone, and another thread may have its memory there.
fn try_mapping(size: usize, access: libc::c_int) -> bool {
    // SAFETY: a new mapping, at a place the kernel chooses, that nothing uses is made and removed.
    unsafe {
        let address = libc::mmap(std::ptr::null_mut(), size, access, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
        address != libc::MAP_FAILED && libc::munmap(address, size) == 0
    }
}

/// How many threads close files at the same time. More than one, so that a filesystem that does
/// not answer does not hold up the files of others. The number of the descriptor is free as soon
/// as a thread begins to close it, however long that takes.
const MAX_CLOSERS: usize = 8;

/// The files to be closed, and how many threads are at it.
struct Closing {
    files: VecDeque<OwnedFd>,
    threads: usize,
}

static CLOSING: Mutex<Closing> = Mutex::new(Closing { files: VecDeque::new(), threads: 0 });

/// Closes a file that is not safe on another thread, as closing can wait for the filesystem.
///
/// If no thread can be started, the file stays open until there is one, which is tried again with
/// the next file.
pub fn close(file: OwnedFd) {
    let mut closing = CLOSING.lock().unwrap();
    closing.files.push_back(file);
    if closing.threads < MAX_CLOSERS {
        let thread = std::thread::Builder::new().name("closing files".into());
        if thread.spawn(close_files).is_ok() {
            closing.threads += 1;
        }
    }
}

/// Runs on a thread until there is nothing left to close.
fn close_files() {
    loop {
        let mut closing = CLOSING.lock().unwrap();
        let Some(file) = closing.files.pop_front() else {
            closing.threads -= 1;
            return;
        };
        // Others must be able to add and take files while this one is being closed.
        drop(closing);
        drop(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::{AsFd, FromRawFd};

    #[test]
    fn mounts_are_told_apart() {
        let mounts = "22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
                      40 22 0:35 / /mnt/a\\040-\\040b rw - fuse.sshfs host: rw\n\
                      41 22 0:36 / /mnt/c rw - fuse c rw\n\
                      42 22 8:2 / /mnt/d rw shared:3 master:1 - fuseblk /dev/sda2 rw\n";
        let is_safe = |id: &str| is_on_safe_mount(&format!("pos:\t0\nflags:\t02\nmnt_id:\t{id}\nino:\t5\n"), mounts);
        assert_eq!(is_safe("22"), Some(true));
        assert!(is_safe("40") == Some(false) && is_safe("41") == Some(false) && is_safe("42") == Some(false));
        // Not among the mounts, also when it is the beginning of another.
        assert!(is_safe("2").is_none() && is_safe("99").is_none());
        // Nothing is known of its mount, which is not the same.
        assert_eq!(is_on_safe_mount("pos:\t0\n", mounts), Some(false));
    }

    #[test]
    fn devices_are_told_apart() {
        let mounts = "22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
                      23 22 8:1 /var /mnt/var rw - ext4 /dev/sda1 rw\n\
                      40 22 0:35 / /mnt/a\\040-\\040b rw - fuse.sshfs host: rw\n\
                      42 22 8:2 / /mnt/d rw shared:3 master:1 - fuseblk /dev/sda2 rw\n\
                      43 22 0:50 / /mnt/e rw\n";
        assert_eq!(kinds_of_device("8:1", mounts), Some(vec!["ext4", "ext4"]));
        assert_eq!(kinds_of_device("0:35", mounts), Some(vec!["fuse.sshfs"]));
        assert_eq!(kinds_of_device("8:2", mounts), Some(vec!["fuseblk"]));
        // Not mounted, also when it is the beginning or the id of another, and one whose line is cut off.
        assert_eq!(kinds_of_device("8:10", mounts), None);
        assert_eq!(kinds_of_device("8:", mounts), None);
        assert_eq!(kinds_of_device("22", mounts), None);
        assert_eq!(kinds_of_device("0:50", mounts), None);
    }

    #[test]
    fn releases_of_kernels_are_read() {
        assert_eq!(release_of("6.8.0-147-generic"), Some((6, 8)));
        assert_eq!(release_of("5.10.0"), Some((5, 10)));
        assert_eq!(release_of("6.12-rc1"), Some((6, 12)));
        assert_eq!(release_of("4.19"), Some((4, 19)));
        assert_eq!(release_of("6"), None);
        assert_eq!(release_of("x.1"), None);
        assert_eq!(release_of("6.x"), None);
        // Numbers, not digits.
        assert!(release_of("5.9.16") < release_of("5.10.0") && release_of("5.10.0") < release_of("10.0.0"));
    }

    /// The same question as for a file of another namespace, asked of files of this one.
    #[test]
    fn files_are_found_by_their_device() {
        use std::os::unix::fs::MetadataExt;

        if !kernel_has(DEVICES_SINCE) {
            return println!("SKIPPED, nothing was tested: the kernel is older than {DEVICES_SINCE:?}");
        }
        let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
        let path = std::env::current_exe().unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let device = file.metadata().unwrap().dev();
        let device = format!("{}:{}", libc::major(device), libc::minor(device));
        // Not so on btrfs, whose files have the number of their subvolume.
        let is_mounted = kinds_of_device(&device, &mountinfo).is_some();
        assert_eq!(is_on_safe_device(file.as_raw_fd(), &mountinfo), is_mounted, "{device}");
        if !is_mounted {
            println!("SKIPPED, half was tested: the device of {path:?} is not that of a mount");
        }
        // No mount is left to find it by.
        assert!(!is_on_safe_device(file.as_raw_fd(), ""));
        // What is no file: its node may be on a disk.
        let directory = std::fs::File::open(path.parent().unwrap()).unwrap();
        assert!(!is_on_safe_device(directory.as_raw_fd(), &mountinfo));
        if let Ok(device) = std::fs::File::open("/dev/null") {
            assert!(!is_on_safe_device(device.as_raw_fd(), &mountinfo));
        }
        assert!(!is_on_safe_device(std::io::pipe().unwrap().0.as_raw_fd(), &mountinfo));
        assert!(!is_on_safe_device(-1, &mountinfo));
    }

    #[test]
    fn files_on_a_disk_are_safe() {
        assert!(is_safe(std::fs::File::open(std::env::current_exe().unwrap()).unwrap().as_fd()));
    }

    #[test]
    fn files_without_a_mount_are_not_safe() {
        assert!(!is_safe(std::io::pipe().unwrap().0.as_fd()));
    }

    /// Making such a file takes no huge pages, only mapping it does.
    #[test]
    fn huge_pages_are_not_replaceable() {
        let file = |flags| {
            // SAFETY: a plain system call, whose new descriptor is owned right away.
            unsafe {
                let file = libc::memfd_create(c"test-huge".as_ptr(), libc::MFD_CLOEXEC | flags);
                (file >= 0).then(|| OwnedFd::from_raw_fd(file))
            }
        };
        assert!(is_replaceable(file(0).unwrap(), 4096));
        match file(libc::MFD_HUGETLB) {
            Some(file) => assert!(is_safe(file.as_fd()) && !is_replaceable(file.as_fd(), 4096)),
            None => println!("SKIPPED, nothing was tested: this kernel has no files of huge pages"),
        }
    }

    #[test]
    fn memory_that_is_not_granted_is_not_mappable() {
        assert!(is_mappable(1) && is_mappable(1 << 20));
        // There are no addresses for this, which is not what is asked.
        assert!(is_mappable(usize::MAX / 2));
        // Far more than any machine has, and more than the addresses of some.
        #[cfg(target_pointer_width = "64")]
        if try_mapping(1 << 46, libc::PROT_NONE)
            && std::fs::read_to_string("/proc/sys/vm/overcommit_memory").is_ok_and(|mode| mode.trim() != "1")
        {
            assert!(!is_mappable(1 << 46));
        }
    }

    #[test]
    fn files_are_closed() {
        let (mut readers, writers): (Vec<_>, Vec<_>) = (0..3 * MAX_CLOSERS).map(|_| std::io::pipe().unwrap()).unzip();
        writers.into_iter().for_each(|writer| close(writer.into()));
        // Reading ends when the other end is closed.
        for reader in &mut readers {
            assert_eq!(reader.read(&mut [0]).unwrap(), 0);
        }
    }

    /// A connection whose other end does not read what it was sent. Closing it waits for that, for
    /// so many seconds at the most.
    fn slow_to_close(seconds: libc::c_int) -> (OwnedFd, std::net::TcpStream) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut stream = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (other, _) = listener.accept().unwrap();
        stream.set_nonblocking(true).unwrap();
        while stream.write(&[0; 1 << 16]).is_ok() {}
        stream.set_nonblocking(false).unwrap();
        let linger = libc::linger { l_onoff: 1, l_linger: seconds };
        // SAFETY: the option is this structure, whose size is passed.
        let result = unsafe {
            let size = std::mem::size_of_val(&linger) as libc::socklen_t;
            libc::setsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER, (&raw const linger).cast(), size)
        };
        assert_eq!(result, 0);
        (stream.into(), other)
    }

    /// Neither the thread that has them closed nor the files of others wait for one that is slow,
    /// and there are never more threads than allowed.
    #[test]
    fn slow_files_hold_up_nobody() {
        let threads = || {
            let tasks = std::fs::read_dir("/proc/self/task").unwrap().flatten();
            let names = tasks.filter_map(|task| std::fs::read_to_string(task.path().join("comm")).ok());
            names.filter(|name| name.trim() == "closing files").count()
        };
        let (slow, _other) = slow_to_close(5);
        let (mut reader, writer) = std::io::pipe().unwrap();
        let start = std::time::Instant::now();
        close(slow);
        close(writer.into());
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
        assert!(start.elapsed().as_secs() < 4, "it took {:?}", start.elapsed());

        let (slow, _others): (Vec<_>, Vec<_>) = (0..2 * MAX_CLOSERS).map(|_| slow_to_close(1)).unzip();
        slow.into_iter().for_each(close);
        let threads = threads();
        assert!(threads <= MAX_CLOSERS, "{threads} threads");
    }

    /// Nothing is known about a file then, so it may be one that can block.
    #[test]
    fn no_file_is_safe_without_a_descriptor_to_look_at_it() {
        let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        // SAFETY: the child is a process of its own, which only makes system calls, reads two files
        // and ends without running anything else of this one.
        let status = unsafe {
            let child = libc::fork();
            assert!(child >= 0, "fork failed");
            if child == 0 {
                let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                let is_limited = libc::setrlimit(libc::RLIMIT_NOFILE, &raw const none) == 0;
                libc::_exit(if is_limited { is_safe(file.as_fd()).into() } else { 2 });
            }
            let mut status = 0;
            assert_eq!(libc::waitpid(child, &raw mut status, 0), child);
            status
        };
        assert!(libc::WIFEXITED(status));
        assert_eq!(libc::WEXITSTATUS(status), 0);
    }
}
