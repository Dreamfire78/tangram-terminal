//! Linux sources of [`super::SystemEvent`]: logind's sleep signal and rtnetlink.
//!
//! Each source has a thread of its own, started by [`register`] and never joined. Nothing waits for them:
//! if the system bus, logind or netlink is missing, the thread says so once on stderr and ends, and that
//! kind of event simply never comes.

use std::io;

use futures_util::StreamExt;

use super::{SystemEvent, SystemEvents};
use crate::linuxbus::{self, Bus};

/// Prints every event (for tests by hand): `TANGRAM_SYSEVENTS_TRACE=1`.
fn trace(what: &str) {
    if std::env::var_os("TANGRAM_SYSEVENTS_TRACE").is_some() {
        eprintln!("tangram: sysevents: {what}");
    }
}

pub(super) fn register(ev: &'static SystemEvents) {
    spawn("tangram-sleep-events", move || {
        let ran = linuxbus::block_on(async {
            match linuxbus::connect(Bus::System).await {
                Ok(conn) => watch_sleep(&conn, || {
                    trace("resumed");
                    ev.inject(SystemEvent::Resumed);
                })
                .await
                .map_err(|e| e.to_string()),
                Err(e) => Err(e),
            }
        });
        match ran {
            Some(Err(e)) => eprintln!("tangram: sleep events not available: {e}"),
            Some(Ok(())) => eprintln!("tangram: sleep events: the system bus went away"),
            None => eprintln!("tangram: sleep events not available: no runtime"),
        }
    });
    spawn("tangram-net-events", move || {
        let r = watch_network(|| {
            trace("network changed");
            ev.inject(SystemEvent::NetworkChanged);
        });
        if let Err(e) = r {
            eprintln!("tangram: network events not available: {e}");
        }
    });
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        eprintln!("tangram: {name}: cannot start the thread: {e}");
    }
}

// --- logind ---

/// The `PrepareForSleep(b)` signal of logind: `true` just before sleep, `false` on return.
pub(super) fn resumed_from_sleep_signal(going_to_sleep: bool) -> bool {
    !going_to_sleep
}

/// Calls `on_resume` for every return from sleep until the connection ends (`Ok`) or fails.
pub(crate) async fn watch_sleep(
    conn: &zbus::Connection,
    on_resume: impl Fn(),
) -> Result<(), zbus::Error> {
    let mut signals = linuxbus::signals(conn, "org.freedesktop.login1.Manager", "PrepareForSleep")
        .await
        .map_err(zbus::Error::Failure)?;
    while let Some(msg) = signals.next().await {
        let msg = msg?;
        if let Ok(going) = msg.body().deserialize::<bool>()
            && resumed_from_sleep_signal(going)
        {
            on_resume();
        }
    }
    Ok(())
}

// --- rtnetlink ---

const NETLINK_ROUTE: libc::c_int = 0;
const RTMGRP_LINK: u32 = 1;
const RTMGRP_IPV4_IFADDR: u32 = 0x10;
const RTMGRP_IPV6_IFADDR: u32 = 0x100;
const RTM_NEWLINK: u16 = 16;
const RTM_DELLINK: u16 = 17;
const RTM_NEWADDR: u16 = 20;
const RTM_DELADDR: u16 = 21;
const HEADER: usize = 16;

/// Whether a datagram from the kernel holds a message about an interface or an address coming, going or
/// changing. Several messages in one datagram (or datagrams in a burst) count as one event for the caller.
pub(super) fn has_interface_change(buf: &[u8]) -> bool {
    let mut at = 0;
    while at + HEADER <= buf.len() {
        let len = u32::from_ne_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]) as usize;
        let kind = u16::from_ne_bytes([buf[at + 4], buf[at + 5]]);
        if len < HEADER || at + len > buf.len() {
            return false;
        }
        if matches!(kind, RTM_NEWLINK | RTM_DELLINK | RTM_NEWADDR | RTM_DELADDR) {
            return true;
        }
        at += len.div_ceil(4) * 4;
    }
    false
}

/// Blocks in `recv` on an rtnetlink socket and calls `on_change` for every datagram that reports a change.
/// Returns only on an error that ends the watching.
fn watch_network(on_change: impl Fn()) -> io::Result<()> {
    // SAFETY: plain socket call; the descriptor is owned below and closed on every way out.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_RAW | libc::SOCK_CLOEXEC,
            NETLINK_ROUTE,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let r = watch_fd(fd, on_change);
    // SAFETY: `fd` is the socket opened above and not used afterwards.
    unsafe { libc::close(fd) };
    r
}

fn watch_fd(fd: libc::c_int, on_change: impl Fn()) -> io::Result<()> {
    // SAFETY: an all-zero `sockaddr_nl` is valid (`nl_pid` 0 = let the kernel choose).
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups = RTMGRP_LINK | RTMGRP_IPV4_IFADDR | RTMGRP_IPV6_IFADDR;
    // SAFETY: `addr` is a valid `sockaddr_nl` of the stated size for the duration of the call.
    let bound = unsafe {
        libc::bind(
            fd,
            std::ptr::from_ref(&addr).cast::<libc::sockaddr>(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if bound < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        // SAFETY: writes at most `buf.len()` bytes into `buf`.
        let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n < 0 {
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EINTR) => continue,
                // The kernel dropped messages because we were too slow: something did change.
                Some(libc::ENOBUFS) => {
                    on_change();
                    continue;
                }
                _ => return Err(e),
            }
        }
        if n == 0 {
            return Ok(());
        }
        if has_interface_change(&buf[..n as usize]) {
            on_change();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One netlink message: header with `kind`, and `payload_len` bytes of payload.
    fn message(kind: u16, payload_len: usize) -> Vec<u8> {
        let len = HEADER + payload_len;
        let mut m = Vec::new();
        m.extend_from_slice(&(len as u32).to_ne_bytes());
        m.extend_from_slice(&kind.to_ne_bytes());
        m.extend_from_slice(&[0u8; 2]); // flags
        m.extend_from_slice(&[0u8; 8]); // seq, pid
        m.extend(std::iter::repeat_n(0u8, payload_len));
        while m.len() % 4 != 0 {
            m.push(0);
        }
        m
    }

    #[test]
    fn link_and_address_messages_count() {
        for kind in [RTM_NEWLINK, RTM_DELLINK, RTM_NEWADDR, RTM_DELADDR] {
            assert!(has_interface_change(&message(kind, 16)), "{kind}");
        }
    }

    #[test]
    fn other_messages_do_not() {
        // RTM_NEWROUTE (24), NLMSG_DONE (3)
        assert!(!has_interface_change(&message(24, 12)));
        assert!(!has_interface_change(&message(3, 4)));
        assert!(!has_interface_change(&[]));
    }

    #[test]
    fn a_message_later_in_the_datagram_is_found() {
        let mut d = message(24, 9);
        d.extend(message(RTM_NEWADDR, 8));
        assert!(has_interface_change(&d));
    }

    #[test]
    fn truncated_or_bogus_lengths_stop_the_scan() {
        let m = message(RTM_NEWLINK, 16);
        assert!(!has_interface_change(&m[..m.len() - 1]));
        let mut bogus = message(RTM_NEWLINK, 0);
        bogus[0..4].copy_from_slice(&3u32.to_ne_bytes());
        assert!(!has_interface_change(&bogus));
    }

    #[test]
    fn only_the_return_from_sleep_resumes() {
        assert!(!resumed_from_sleep_signal(true));
        assert!(resumed_from_sleep_signal(false));
    }

    /// Needs a network namespace of its own (`unshare -rn`, see scripts/test-portal-linux.sh): adds a dummy
    /// interface and expects the watcher to report it.
    #[test]
    #[ignore = "needs `unshare -rn` (scripts/test-portal-linux.sh)"]
    fn a_new_interface_is_reported() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering};
        let count = Arc::new(AtomicU32::new(0));
        let seen = count.clone();
        std::thread::spawn(move || {
            let _ = watch_network(|| {
                seen.fetch_add(1, Ordering::SeqCst);
            });
        });
        // Give the thread time to bind (a bind after the change would miss it).
        std::thread::sleep(std::time::Duration::from_millis(500));
        let added = std::process::Command::new("ip")
            .args(["link", "add", "tgtest0", "type", "dummy"])
            .status()
            .expect("ip");
        assert!(
            added.success(),
            "ip link add failed (not in a namespace of our own?)"
        );
        for _ in 0..30 {
            if count.load(Ordering::SeqCst) > 0 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("no network event after adding an interface");
    }
}
