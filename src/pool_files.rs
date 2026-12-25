//! Which files clients can use as shared memory.
//!
//! The kernel asks a filesystem in user space (FUSE) for the pages of a file when they are read,
//! has it write back what is dirty when the file is mapped, and tells it when a descriptor is
//! closed. Any user can have such a filesystem, and one that does not answer would stop the
//! thread that waits for it, which here is that of the event loop, for good.

use std::collections::VecDeque;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Mutex;

/// Whether no client can keep the compositor waiting with this file. Nothing here asks the
/// filesystem, as `fstat()`, `fstatfs()` and `lseek()` do. A number that is not open is not safe.
pub fn is_safe(file: impl AsRawFd) -> bool {
    // Only files in memory have seals: those of `memfd_create()`, and those in a tmpfs.
    // SAFETY: a plain system call that changes nothing, and fails for a descriptor that is closed.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) } >= 0 {
        return true;
    }
    let fdinfo = std::fs::read(format!("/proc/self/fdinfo/{}", file.as_raw_fd()));
    let mountinfo = std::fs::read("/proc/self/mountinfo");
    let (Ok(fdinfo), Ok(mountinfo)) = (fdinfo, mountinfo) else { return false };
    is_on_safe_mount(&String::from_utf8_lossy(&fdinfo), &String::from_utf8_lossy(&mountinfo))
}

/// Takes what /proc says about a descriptor and about the mounts. A mount that is not among them
/// was made in another namespace, where users may put anything on top of their FUSE.
fn is_on_safe_mount(fdinfo: &str, mountinfo: &str) -> bool {
    let Some(id) = fdinfo.lines().find_map(|line| line.strip_prefix("mnt_id:")).map(str::trim) else { return false };
    let mount = mountinfo.lines().find(|line| line.split(' ').next() == Some(id));
    let kind = mount.and_then(|line| line.split_once(" - ")).and_then(|(_, rest)| rest.split(' ').next());
    // Also `fuseblk` and those with a name of their own, like `fuse.sshfs`.
    kind.is_some_and(|kind| !kind.starts_with("fuse"))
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
    use std::io::Read;
    use std::os::fd::AsFd;

    #[test]
    fn mounts_are_told_apart() {
        let mounts = "22 1 8:1 / / rw,relatime shared:1 - ext4 /dev/sda1 rw\n\
                      40 22 0:35 / /mnt/a\\040-\\040b rw - fuse.sshfs host: rw\n\
                      41 22 0:36 / /mnt/c rw - fuse c rw\n\
                      42 22 8:2 / /mnt/d rw shared:3 master:1 - fuseblk /dev/sda2 rw\n";
        let is_safe = |id: &str| is_on_safe_mount(&format!("pos:\t0\nflags:\t02\nmnt_id:\t{id}\nino:\t5\n"), mounts);
        assert!(is_safe("22"));
        assert!(!is_safe("40") && !is_safe("41") && !is_safe("42"));
        // Not among the mounts, also when it is the beginning of another.
        assert!(!is_safe("2") && !is_safe("99") && !is_on_safe_mount("pos:\t0\n", mounts));
    }

    #[test]
    fn files_on_a_disk_are_safe() {
        assert!(is_safe(std::fs::File::open(std::env::current_exe().unwrap()).unwrap().as_fd()));
    }

    #[test]
    fn files_without_a_mount_are_not_safe() {
        assert!(!is_safe(std::io::pipe().unwrap().0.as_fd()));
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
}
