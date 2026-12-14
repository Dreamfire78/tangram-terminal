//! [`SessionLinks`]: a helper connection per SSH connection only for durable sessions ("Eigene
//! Helfer-Verbindung für Sitzungen"). Terminal output then never waits behind file transfers of the views on the
//! main helper connection (fragments of 64 KiB). The link is a second `tangram-helper` process on its own
//! exec channel, started on first use once the main helper is ready; it ends with the SSH connection.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tangram_proto::{Connection, HandshakeFault, caps};
use tangram_ssh::ConnectionKey;

use crate::exec::{Channel, ChannelCtl};
use crate::script;
use crate::{HelperState, Helpers};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Why there is no session link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLinkError {
    /// The helper of the connection is not usable (yet): its state (not connected, off, missing, failed, …).
    Helper(HelperState),
    /// The helper runs but offers no durable sessions (not Unix, no PTY, or an older helper).
    NoSessions,
    /// The second helper's channel could not be used.
    NotStarted,
    /// The handshake of the second helper failed (as data, worded by the program).
    Handshake(HandshakeFault),
}

/// English text for logs.
impl std::fmt::Display for SessionLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionLinkError::Helper(s) => s.fmt(f),
            SessionLinkError::NoSessions => f.write_str("the helper offers no durable sessions"),
            SessionLinkError::NotStarted => {
                f.write_str("the helper for sessions could not be started")
            }
            SessionLinkError::Handshake(e) => e.fmt(f),
        }
    }
}

struct Link {
    conn: Connection,
    channel: Arc<dyn Channel>,
}

/// The command of a new durable session for a connection's `shell` setting (`connections.toml`): `command` through
/// the user's login shell, the way sshd runs the command of an exec request (`$SHELL -c <command>`), so that
/// `bash -l` or `cd /srv; zsh` mean the same in a normal and a durable shell. `command` is passed as an argument,
/// never pasted into the script.
pub fn shell_session_argv(command: &str) -> Vec<String> {
    vec![
        "/bin/sh".into(),
        "-c".into(),
        "exec \"${SHELL:-/bin/sh}\" -c \"$1\"".into(),
        "sh".into(),
        command.into(),
    ]
}

/// The session links of all connections. Cheap to clone.
#[derive(Clone)]
pub struct SessionLinks {
    helpers: Helpers,
    links: Arc<Mutex<HashMap<ConnectionKey, Link>>>,
    /// One start at a time (two blocks of a connection reconnecting together share one link).
    starting: Arc<Mutex<()>>,
}

impl SessionLinks {
    pub fn new(helpers: Helpers) -> Self {
        Self {
            helpers,
            links: Arc::default(),
            starting: Arc::default(),
        }
    }

    pub fn helpers(&self) -> &Helpers {
        &self.helpers
    }

    /// The session link of `key`, started if needed; waits up to `wait` for the main helper (checking,
    /// installing, starting). Blocks: worker threads only.
    pub fn connection(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<Connection, SessionLinkError> {
        if let Some(c) = self.live(key) {
            return Ok(c);
        }
        let main = self
            .helpers
            .connection(key, wait)
            .map_err(SessionLinkError::Helper)?;
        if !main.has(caps::SESSION) {
            return Err(SessionLinkError::NoSessions);
        }
        let _one = lock(&self.starting);
        if let Some(c) = self.live(key) {
            return Ok(c);
        }
        let (exec, dir, opts) = self.helpers.launch_parts();
        let ch = exec.exec(key, &script::start_sessions_command(&dir));
        let Some((reader, writer)) = ch.take_io() else {
            return Err(SessionLinkError::NotStarted);
        };
        let conn = Connection::connect_with(reader, writer, opts, &ChannelCtl(Arc::clone(&ch)))
            .map_err(|e| {
                ch.close();
                SessionLinkError::Handshake(e.fault())
            })?;
        if !conn.has(caps::SESSION) {
            ch.close();
            return Err(SessionLinkError::NoSessions);
        }
        let old = lock(&self.links).insert(
            key.clone(),
            Link {
                conn: conn.clone(),
                channel: ch,
            },
        );
        let old_pid = old.map(|o| {
            o.channel.close();
            o.conn.welcome().pid
        });
        // Its process is ours: never offered for terminating in the process list.
        self.helpers
            .note_session_link(key, Some(conn.welcome().pid), old_pid);
        Ok(conn)
    }

    fn live(&self, key: &ConnectionKey) -> Option<Connection> {
        let mut links = lock(&self.links);
        match links.get(key) {
            Some(l) if !l.conn.is_closed() => Some(l.conn.clone()),
            Some(_) => {
                if let Some(l) = links.remove(key) {
                    l.channel.close();
                    self.helpers
                        .note_session_link(key, None, Some(l.conn.welcome().pid));
                }
                None
            }
            None => None,
        }
    }

    /// The running link without starting one (never blocks).
    pub fn existing(&self, key: &ConnectionKey) -> Option<Connection> {
        self.live(key)
    }

    /// The SSH connection ended or is being closed: drop its link.
    pub fn disconnected(&self, key: &ConnectionKey) {
        if let Some(l) = lock(&self.links).remove(key) {
            l.channel.close();
            self.helpers
                .note_session_link(key, None, Some(l.conn.welcome().pid));
        }
    }
}
