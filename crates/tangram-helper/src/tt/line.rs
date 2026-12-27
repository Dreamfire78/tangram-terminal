//! What a terminal does with the line typed into it. `tt-shell` tells it the session daemon for the terminal of its
//! shell: sudo usually makes one of its own, which only the target user may open.
//!
//! ```text
//!   session daemon (login user) ─ abstract socket, named after the PID ─▶ tt-shell (target user): one letter
//! ```
//!
//! * No secret goes either way. The daemon finds the socket by the PID, so it needs no path, and checks with the
//!   kernel that exactly this process answers. `tt-shell` answers the login user only and reads nothing.
//! * The answer is the word of the target user: the daemon believes it for the shell of that user, nowhere else.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::Duration;

use super::unix::peer_cred;

/// How long `tt-shell` may take to answer. A suspended one does not.
const ANSWER: Duration = Duration::from_millis(100);

/// How a terminal takes its input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line {
    /// Whole lines without echo: a password prompt.
    Quiet,
    /// Every key at once, without echo: also what sudo does with the terminal around its own one.
    Raw,
    /// Anything that may show the input.
    Shown,
}

impl Line {
    /// The state of the terminal `fd`.
    pub(crate) fn of(fd: RawFd) -> Option<Self> {
        // SAFETY: an all-zero termios is valid and writable; a bad descriptor only fails.
        let flags = unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(fd, &mut t) != 0 {
                return None;
            }
            t.c_lflag
        };
        Some(match (flags & libc::ECHO != 0, flags & libc::ICANON != 0) {
            (false, true) => Self::Quiet,
            (false, false) => Self::Raw,
            (true, _) => Self::Shown,
        })
    }

    fn letter(self) -> u8 {
        match self {
            Self::Quiet => b'q',
            Self::Raw => b'r',
            Self::Shown => b's',
        }
    }

    fn from_letter(letter: u8) -> Option<Self> {
        [Self::Quiet, Self::Raw, Self::Shown]
            .into_iter()
            .find(|l| l.letter() == letter)
    }
}

fn address(pid: u32) -> io::Result<SocketAddr> {
    SocketAddr::from_abstract_name(format!("tangram-tt-line.{pid}"))
}

/// Answers the user `login` from now on, for the terminal of this process.
pub(super) fn report(login: u32) -> io::Result<()> {
    let state = || {
        let tty = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
            .open("/dev/tty")
            .ok()?;
        Line::of(tty.as_raw_fd())
    };
    answer(login, state)
}

fn answer(login: u32, state: impl Fn() -> Option<Line> + Send + 'static) -> io::Result<()> {
    let listener = UnixListener::bind_addr(&address(std::process::id())?)?;
    std::thread::Builder::new()
        .name("tt-line".into())
        .spawn(move || {
            loop {
                let Ok((mut conn, _)) = listener.accept() else {
                    // Out of descriptors, for example: no busy loop.
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };
                if peer_cred(&conn).is_ok_and(|(uid, _)| uid == login)
                    && let Some(line) = state()
                {
                    // One byte always fits: nobody can hold this thread up.
                    let _ = conn.write_all(&[line.letter()]);
                }
            }
        })
        .map(drop)
}

/// Asks the `tt-shell` with this PID, which runs as `uid`. `None`: no answer in time, or somebody else's.
pub(crate) fn ask(pid: u32, uid: u32) -> Option<Line> {
    let mut conn = connect(pid).ok()?;
    if peer_cred(&conn).ok()? != (uid, pid) {
        return None;
    }
    conn.set_nonblocking(false).ok()?;
    conn.set_read_timeout(Some(ANSWER)).ok()?;
    let mut letter = [0u8; 1];
    conn.read_exact(&mut letter).ok()?;
    Line::from_letter(letter[0])
}

/// Connects without waiting: a listener that does not accept must not hold the daemon up.
fn connect(pid: u32) -> io::Result<UnixStream> {
    let address = address(pid)?;
    let name = address.as_abstract_name().unwrap_or_default();
    // SAFETY: an all-zero sockaddr_un is valid.
    let mut to: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    to.sun_family = libc::AF_UNIX as libc::sa_family_t;
    // The first byte stays zero: an abstract name.
    for (to, from) in to.sun_path[1..].iter_mut().zip(name) {
        *to = *from as libc::c_char;
    }
    let len = std::mem::offset_of!(libc::sockaddr_un, sun_path) + 1 + name.len();
    // SAFETY: plain calls; the descriptor is new and owned by the stream from the start, `to` is valid for `len`
    // (a name is shorter than `sun_path`, `SocketAddr` checked that).
    unsafe {
        let fd = libc::socket(
            libc::AF_UNIX,
            libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            0,
        );
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let stream = UnixStream::from_raw_fd(fd);
        if libc::connect(fd, (&raw const to).cast(), len as libc::socklen_t) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::tt::unix::euid;
    use std::sync::atomic::{AtomicU8, Ordering};

    /// One test: the name of the socket is that of the process.
    #[test]
    fn only_the_right_process_is_believed_and_only_the_login_user_answered() {
        static NOW: AtomicU8 = AtomicU8::new(0);
        let me = std::process::id();
        assert_eq!(ask(me, euid()), None, "nobody listens");
        answer(euid(), || Line::from_letter(NOW.load(Ordering::SeqCst))).unwrap();
        for l in [Line::Quiet, Line::Raw, Line::Shown] {
            NOW.store(l.letter(), Ordering::SeqCst);
            assert_eq!(ask(me, euid()), Some(l));
        }
        assert_eq!(ask(me, euid() + 1), None, "another user than expected");
        NOW.store(0, Ordering::SeqCst);
        assert_eq!(ask(me, euid()), None, "no terminal");
        assert!(answer(euid(), || None).is_err(), "the name is taken");
    }

    #[test]
    fn a_silent_listener_does_not_hold_the_daemon_up() {
        // Under the name of a process that does not exist.
        let _full = UnixListener::bind_addr(&address(u32::MAX).unwrap()).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..200 {
            assert_eq!(ask(u32::MAX, euid()), None);
        }
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
