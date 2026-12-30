//! Clients that do not read what they are told.
//!
//! Everything a client is told waits in its socket until it reads. The kernel takes some hundreds
//! of messages, whatever their size, wayland-backend and libwayland keep another 4096 bytes, and
//! what does not fit ends the client. A pointer that moves over a window whose client is busy for
//! some seconds is enough for that. A client that has a lot to read therefore only gets the last
//! of what replaces what was before it, once it reads again: the position of the pointer, the sum
//! of what was scrolled, the size of a window. `State` holds that back, this tells when to.

use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use smithay::reexports::wayland_server::backend::DisconnectReason;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource as _;
use smithay::utils::{Logical, Point};

use crate::frames::look_again;
use crate::state::ClientState;

/// A client is behind when more than one part in this many of its socket is taken. The rest is for
/// what cannot be left out, like buttons and keys.
const SHARE: libc::c_int = 4;

/// The part of its socket that is free when all that the backend keeps for a client is sure to fit.
/// That is 4096 bytes, which the kernel takes as a whole while anything is free.
const FREE: libc::c_int = 8;

/// Our end of the connection to a client, to ask how much of it is taken, and how much there is.
///
/// The file descriptor belongs to the backend, which closes it only after it told that the client
/// is disconnected. A duplicate would take another descriptor per client.
#[derive(Default)]
pub struct Backlog {
    connection: Mutex<Option<(RawFd, libc::c_int)>>,
    /// File descriptors the client was sent that were flushed and may not have been read.
    flushed_descriptors: AtomicUsize,
    /// Those of this turn, which may still be with the backend.
    new_descriptors: AtomicUsize,
    /// The last flush may have left something behind, as the socket was full.
    unflushed: AtomicBool,
    /// Something was found to be kept for the client since [`Self::forget_unless_kept`].
    kept: AtomicBool,
    /// While something is kept: when the client was last seen to read, or when that began, and how
    /// much it had not read at the last look.
    silent: Mutex<Option<(Duration, libc::c_int)>>,
}

impl Backlog {
    /// The stream has to become the connection of the client this is for.
    pub fn new(stream: &UnixStream) -> Self {
        let mut size: libc::c_int = 0;
        let mut length = std::mem::size_of_val(&size) as libc::socklen_t;
        // SAFETY: the option is an int, and the size of one is passed.
        let result = unsafe {
            libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_SNDBUF, (&raw mut size).cast(), &mut length)
        };
        Self { connection: Mutex::new((result == 0).then(|| (stream.as_raw_fd(), size))), ..Self::default() }
    }

    /// The client is gone, or ended because what it was told did not fit anymore.
    ///
    /// The Rust backend keeps a client it ended for that until there is something to read from any
    /// client, and its windows would stay as long. Shutting the connection down is something to
    /// read. libwayland ends the client by itself, and may have an error to send still.
    pub fn disconnected(&self, reason: &DisconnectReason) {
        let Some((connection, _)) = self.connection.lock().unwrap().take() else { return };
        if cfg!(not(feature = "bind-wayland-display")) && matches!(reason, DisconnectReason::ConnectionClosed) {
            // SAFETY: this takes any number. The descriptor is still open, see above. It fails if
            // the other end is gone, which is fine.
            unsafe { libc::shutdown(connection, libc::SHUT_RDWR) };
        }
    }

    fn is_behind(&self) -> bool {
        self.has_unread(|size| size / SHARE)
    }

    /// Whether flushing the connection now may leave something behind, which has to be tried again
    /// then. To be asked before that: the client may read at any time, so a socket that has room
    /// afterwards may have had none for the flush.
    fn is_full(&self) -> bool {
        self.has_unread(|size| size - size / FREE)
    }

    /// Notes that the client was sent another file descriptor, and returns how many it may not
    /// have read. The kernel does not tell about single messages, but whoever has an empty socket
    /// has read them all.
    pub fn count_descriptor(&self) -> usize {
        self.forget_read_descriptors();
        self.flushed_descriptors.load(Ordering::Relaxed) + self.new_descriptors.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Has to be called before every flush, for every client.
    pub fn before_flush(&self) {
        self.unflushed.store(self.is_full(), Ordering::Relaxed);
        self.forget_read_descriptors();
        self.flushed_descriptors.fetch_add(self.new_descriptors.swap(0, Ordering::Relaxed), Ordering::Relaxed);
    }

    /// Those of this turn stay, as an empty socket does not tell whether they were sent.
    fn forget_read_descriptors(&self) {
        if self.flushed_descriptors.load(Ordering::Relaxed) > 0 && !self.has_unread(|_| 0) {
            self.flushed_descriptors.store(0, Ordering::Relaxed);
        }
    }

    /// Whether the last flush may have left something behind.
    pub fn is_unflushed(&self) -> bool {
        self.unflushed.load(Ordering::Relaxed)
    }

    /// Something is kept for the client until it reads, which nothing tells. Returns how long until
    /// the next look at it. What counts is how long this client has read nothing, whatever others do.
    pub fn next_look(&self, now: Duration) -> Duration {
        self.kept.store(true, Ordering::Relaxed);
        let unread = self.unread().map_or(0, |(unread, _)| unread);
        let mut silent = self.silent.lock().unwrap();
        let since = silent.filter(|(_, before)| unread > 0 && unread >= *before).map_or(now, |(since, _)| since);
        *silent = Some((since, unread));
        look_again(now.saturating_sub(since))
    }

    /// Has to be called after each round of [`Self::next_look`], for every client: the next time
    /// something is kept, one for which nothing is now is as good as any other.
    pub fn forget_unless_kept(&self) {
        if !self.kept.swap(false, Ordering::Relaxed) {
            *self.silent.lock().unwrap() = None;
        }
    }

    /// Whether more than a part of the size of the socket is taken.
    fn has_unread(&self, part: impl Fn(libc::c_int) -> libc::c_int) -> bool {
        self.unread().is_some_and(|(unread, size)| unread > part(size))
    }

    /// How much of the socket is taken, and its size, while there is a connection.
    fn unread(&self) -> Option<(libc::c_int, libc::c_int)> {
        let (connection, size) = (*self.connection.lock().unwrap())?;
        let mut unread: libc::c_int = 0;
        // SAFETY: SIOCOUTQ, which is the same number as TIOCOUTQ, writes an int, and this one lives
        // for the call. The descriptor is that of the client, as `disconnected()` has not run.
        let result = unsafe { libc::ioctl(connection, libc::TIOCOUTQ, &mut unread) };
        (result == 0).then_some((unread, size))
    }
}

/// Whether the client of a surface has a lot to read before it gets to anything new.
pub fn is_behind(surface: &WlSurface) -> bool {
    surface.client().is_some_and(|client| client.get_data::<ClientState>().is_some_and(|data| data.backlog.is_behind()))
}

/// Something is kept for the client of a surface until it reads. Returns how long until the next look
/// at it, see [`Backlog::next_look`]. Whatever was kept for a client that is gone can go at once.
pub fn next_look(surface: &WlSurface, now: Duration) -> Duration {
    let client = surface.client();
    let data = client.as_ref().and_then(|client| client.get_data::<ClientState>());
    data.map_or(Duration::ZERO, |data| data.backlog.next_look(now))
}

/// The most scrolling that is kept in one direction for a client that is behind. What it is told
/// in the end has to fit into the protocol's numbers, and into those smithay adds up.
pub const MAX_SCROLLED: f32 = (1 << 24) as f32;

/// What the pointer did on a surface whose client is behind.
pub struct HeldPointer {
    /// What was told about the pointer last.
    pub surface: WlSurface,
    /// The last motion: what is below the pointer, and where that is, and where the pointer is.
    pub motion: Option<Motion>,
    /// How far it was scrolled in both directions, as Slint reports it.
    pub scrolled: (f32, f32),
}

pub type Motion = (Option<(WlSurface, Point<f64, Logical>)>, Point<f64, Logical>);

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::*;

    const START: Duration = Duration::from_secs(100);

    fn after(seconds: u64) -> Duration {
        START + Duration::from_secs(seconds)
    }

    /// Our end of a connection, that of the client, and what there is to know about the former.
    fn connected() -> (UnixStream, UnixStream, Backlog) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let backlog = Backlog::new(&ours);
        (ours, theirs, backlog)
    }

    #[test]
    fn client_that_reads_nothing_is_looked_at_more_rarely() {
        let (mut ours, _theirs, backlog) = connected();
        ours.write_all(&[0; 100]).unwrap();
        assert_eq!(backlog.next_look(START), Duration::ZERO);
        backlog.forget_unless_kept();
        // Being told more is not reading.
        ours.write_all(&[0; 100]).unwrap();
        assert_eq!(backlog.next_look(after(8)), Duration::from_secs(1));
        // Asked twice in a round, for the pointer and a window.
        assert_eq!(backlog.next_look(after(8)), Duration::from_secs(1));
        backlog.forget_unless_kept();
        assert_eq!(backlog.next_look(after(60)), Duration::from_secs(2));
    }

    #[test]
    fn client_that_goes_on_reading_is_looked_at_with_every_tick() {
        let (mut ours, mut theirs, backlog) = connected();
        (0..3).for_each(|_| ours.write_all(&[0; 100]).unwrap());
        backlog.next_look(START);
        backlog.forget_unless_kept();
        // It has not read everything yet, but hangs no more.
        theirs.read_exact(&mut [0; 100]).unwrap();
        assert_eq!(backlog.next_look(after(8)), Duration::ZERO);
        backlog.forget_unless_kept();
        assert_eq!(backlog.next_look(after(16)), Duration::from_secs(1), "it hangs again");
    }

    #[test]
    fn client_for_which_nothing_was_kept_begins_anew() {
        let (mut ours, _theirs, backlog) = connected();
        ours.write_all(&[0; 100]).unwrap();
        backlog.next_look(START);
        backlog.forget_unless_kept();
        backlog.forget_unless_kept();
        assert_eq!(backlog.next_look(after(8)), Duration::ZERO);
    }

    #[test]
    fn hanging_client_changes_nothing_for_another() {
        let ((mut ours, _theirs, hangs), (mut others, _other, slow)) = (connected(), connected());
        ours.write_all(&[0; 100]).unwrap();
        others.write_all(&[0; 100]).unwrap();
        hangs.next_look(START);
        assert_eq!(slow.next_look(after(60)), Duration::ZERO);
        assert_eq!(hangs.next_look(after(60)), Duration::from_secs(2));
    }
}
