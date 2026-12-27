//! `tangram-helper bridge <socket> <uid> <pid>`: the way from the program to the helper of another user's shell
//! ([`super::target`]). Runs as the login user in an exec channel of its own; the one-time secret comes on standard
//! input, never as an argument.
//!
//! Before the secret is sent, the bridge checks who listens: the uid of the marker, and a process below the shell of
//! **this** session (`pid`). So a marker in a displayed file or of another session leads nowhere.
//!
//! In front of the protocol it tells the program who the other user is ([`Intro`]): the name comes from the user
//! database here, for the uid the kernel reported, so that no user can pass for another one.

use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

use tangram_proto::switch::{
    BRIDGE_OK, Intro, SECRET_LEN, SwitchVia, bridge_exit, is_bridge_socket,
};

use super::proc::{descends, outermost_switch, runs};
use super::unix::peer_cred;

/// How long the helper behind the socket may take to answer the secret.
const ANSWER: Duration = Duration::from_secs(10);
/// How long the helper behind the socket may take to end after it closed the bridge, to tell its end from a cut.
const END: Duration = Duration::from_millis(1500);

/// The mode `bridge` with the arguments after it.
pub fn main(args: &[String]) -> ExitCode {
    let parsed = match args {
        [socket, uid, session] if is_bridge_socket(socket) => {
            uid.parse().ok().zip(session.parse().ok())
        }
        _ => None,
    };
    let Some((uid, session)) = parsed else {
        eprintln!("usage: tangram-helper bridge <socket> <uid> <pid>  (secret on standard input)");
        return ExitCode::from(bridge_exit::USAGE);
    };
    // On its own line: the lock of standard input must be free again for `carry`.
    let conn = open(&args[0], uid, session, &mut io::stdin().lock());
    match conn {
        Ok(Open { conn, pid, intro }) => {
            let mut out = io::stdout().lock();
            if out
                .write_all(intro.as_bytes())
                .and_then(|()| out.flush())
                .is_err()
            {
                return ExitCode::from(bridge_exit::CUT);
            }
            drop(out);
            carry(conn);
            if ended(pid) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(bridge_exit::CUT)
            }
        }
        Err(code) => ExitCode::from(code),
    }
}

/// Whether process `pid` ends within [`END`].
fn ended(pid: u32) -> bool {
    let step = Duration::from_millis(25);
    for _ in 0..END.as_millis() / step.as_millis() {
        if !runs(pid) {
            return true;
        }
        std::thread::sleep(step);
    }
    !runs(pid)
}

/// The name of `uid` in the user database.
fn user_name(uid: u32) -> Option<String> {
    let text = uid.to_string();
    name_in(&user_line(&text)?, &text)
}

/// The uid of the user `name` in the user database.
pub(crate) fn user_id(name: &str) -> Option<u32> {
    if name.is_empty() || name.starts_with('-') {
        return None;
    }
    id_in(&user_line(name)?, name)
}

/// What the user database says about `key` (`getent`, which also knows network users), else all of `/etc/passwd`.
fn user_line(key: &str) -> Option<String> {
    let out = Command::new("getent")
        .args(["passwd", key])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) => String::from_utf8(o.stdout).ok(),
        Err(_) => std::fs::read_to_string("/etc/passwd").ok(),
    }
}

fn id_in(list: &str, name: &str) -> Option<u32> {
    list.lines().find_map(|l| {
        let mut f = l.split(':');
        (f.next() == Some(name)).then(|| f.nth(1)?.parse().ok())?
    })
}

fn name_in(list: &str, uid: &str) -> Option<String> {
    list.lines().find_map(|l| {
        let mut f = l.split(':');
        let name = f.next()?;
        (f.nth(1) == Some(uid)).then(|| name.to_owned())
    })
}

/// A bridge the helper of the other user let in.
struct Open {
    conn: UnixStream,
    /// That helper.
    pid: u32,
    /// The line for the program.
    intro: String,
}

/// Connects, checks the other side, hands over the secret. The exit code if that fails.
fn open(socket: &str, uid: u32, session: u32, input: &mut impl Read) -> Result<Open, u8> {
    let mut secret = [0u8; SECRET_LEN];
    input
        .read_exact(&mut secret)
        .map_err(|_| bridge_exit::USAGE)?;
    let mut conn = UnixStream::connect(socket).map_err(|_| bridge_exit::NO_CONNECTION)?;
    let pid = match peer_cred(&conn) {
        Ok((peer, pid)) if peer == uid => pid,
        _ => return Err(bridge_exit::OTHER_USER),
    };
    if !descends(pid, session) {
        return Err(bridge_exit::OTHER_SESSION);
    }
    let intro = user_name(uid)
        .and_then(|user| {
            let via = outermost_switch(pid, session).unwrap_or(SwitchVia::Sudo);
            Intro { user, via }.to_line()
        })
        .ok_or(bridge_exit::NO_NAME)?;
    let mut answer = [0u8; BRIDGE_OK.len()];
    let r = conn
        .set_read_timeout(Some(ANSWER))
        .and_then(|()| conn.write_all(&secret))
        .and_then(|()| conn.read_exact(&mut answer))
        .and_then(|()| conn.set_read_timeout(None));
    secret.fill(0);
    if r.is_err() || &answer != BRIDGE_OK {
        return Err(bridge_exit::REFUSED);
    }
    Ok(Open { conn, pid, intro })
}

/// Standard input to the socket, the socket to standard output, until the helper closes.
fn carry(mut conn: UnixStream) {
    let Ok(mut to) = conn.try_clone() else { return };
    let sender = std::thread::Builder::new().spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut to);
        let _ = to.shutdown(Shutdown::Write);
    });
    if sender.is_err() {
        return;
    }
    let mut out = io::stdout().lock();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match conn.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                if out.write_all(&buf[..n]).and_then(|()| out.flush()).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_found_by_uid_only() {
        let list =
            "root:x:0:0:root:/root:/bin/bash\n1001:x:7:7::/:/bin/sh\nora:x:1001:7:a,b:/h:/bin/sh\n";
        assert_eq!(name_in(list, "0").as_deref(), Some("root"));
        assert_eq!(name_in(list, "1001").as_deref(), Some("ora"));
        assert_eq!(name_in(list, "5"), None);
        assert_eq!(name_in("", "0"), None);
        assert_eq!(id_in(list, "ora"), Some(1001));
        // A number is a uid for getent, not a name.
        assert_eq!(id_in(list, "0"), None);
        assert_eq!(user_id("-s"), None);
    }

    #[test]
    fn a_process_of_no_switch_is_told_from_one_that_ended() {
        let me = std::process::id();
        assert!(runs(me));
        assert_eq!(outermost_switch(me, me), None);
        assert!(!runs(u32::MAX));
    }
}
