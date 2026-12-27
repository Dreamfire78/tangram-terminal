//! Looking after the durable sessions of one target from the connections block: list them now, end some or all,
//! and remove the helper only while none runs.
//!
//! - Nothing here installs a helper or starts a session daemon: the list is asked from a running helper (never
//!   started for an installation) and only from a daemon that runs (`SESSION_STATUS` first; `SESSION_LIST` of a
//!   current helper does not start one either).
//! - The daemon runs per login user and host, so the list holds the sessions of the login user only; sessions
//!   "as another user" run in it as well (their user is in the start command, [`crate::term_as::session_run_as`]).
//! - All calls block (they talk to the target); never on the UI thread.

use std::time::Duration;

use tangram_proto::session::SessionState;
use tangram_proto::{RemoteError, Reply, Request, SessionInfo};
use tangram_ssh::ConnectionKey;

use crate::SwitchShells;
use crate::exec;
use crate::hub::Helpers;
use crate::issue::{RemoveError, RemoveKind};
use crate::script::{self, Removed};
use crate::state::HelperState;

/// How long one request to the helper may take.
const REQUEST: Duration = Duration::from_secs(10);

/// Why the sessions of a target could not be asked or ended.
#[derive(Debug, Clone, PartialEq)]
pub enum ManageError {
    /// The helper does not run and is not started now (not installed, another version, not connected, failed):
    /// the state says why.
    Helper(HelperState),
    /// The helper or the daemon answered with an error (or not in time).
    Remote(String),
    /// Another session daemon of the user runs shells on the target (another generation, or no socket any more):
    /// its sessions cannot be listed; or this could not be told ([`Helpers::list_sessions_for_removal`]).
    OtherDaemon,
}

impl std::fmt::Display for ManageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Helper(s) => write!(f, "helper not available ({s:?})"),
            Self::Remote(e) => write!(f, "{e}"),
            Self::OtherDaemon => write!(f, "another session daemon runs shells"),
        }
    }
}

impl std::error::Error for ManageError {}

/// Whether session `s` still runs (an ended one is only kept until its output is read).
pub fn session_is_running(s: &SessionInfo) -> bool {
    matches!(s.state, SessionState::Running)
}

fn unexpected(r: &Reply) -> ManageError {
    ManageError::Remote(format!("unexpected reply: {}", r.name()))
}

fn remote(e: &RemoteError) -> ManageError {
    ManageError::Remote(e.to_string())
}

impl Helpers {
    /// The durable sessions on the target, asked now: empty when no daemon runs. Starts an installed helper
    /// that is not running (waits up to `wait` for it), never installs one and never starts a daemon.
    pub fn list_sessions(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<Vec<SessionInfo>, ManageError> {
        self.ask_sessions(key, wait).map(|(_, l)| l)
    }

    /// [`Helpers::list_sessions`] for the question before removing the helper, which ends every daemon of the user:
    /// [`ManageError::OtherDaemon`] if one with shells runs that the helper cannot ask.
    pub fn list_sessions_for_removal(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<Vec<SessionInfo>, ManageError> {
        self.ask_all_sessions(key, wait).map(|(_, l)| l)
    }

    fn ask_all_sessions(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<(Option<u32>, Vec<SessionInfo>), ManageError> {
        let (daemon, list) = self.ask_sessions(key, wait)?;
        let (exec, dir, _) = self.launch_parts();
        let ch = exec.exec(key, &script::other_daemons_command(&dir, daemon));
        let others = exec::run(&ch, None, REQUEST)
            .ok()
            .and_then(|out| script::parse_other_daemons(&out));
        match others {
            Some(others) if others.is_empty() => Ok((daemon, list)),
            _ => Err(ManageError::OtherDaemon),
        }
    }

    /// The daemon's PID (`None`: none runs) and its sessions.
    fn ask_sessions(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<(Option<u32>, Vec<SessionInfo>), ManageError> {
        let c = self.connection(key, wait).map_err(ManageError::Helper)?;
        let pid = match c.request_timeout(&Request::SessionStatus, REQUEST) {
            Ok(Reply::SessionStatus(None)) => {
                self.refresh_daemon_status(key);
                return Ok((None, Vec::new()));
            }
            Ok(Reply::SessionStatus(Some(d))) => d.pid,
            Ok(r) => return Err(unexpected(&r)),
            Err(e) => return Err(remote(&e)),
        };
        let list = match c.request_timeout(&Request::SessionList, REQUEST) {
            Ok(Reply::Sessions(l)) => l,
            Ok(r) => return Err(unexpected(&r)),
            Err(e) => return Err(remote(&e)),
        };
        // The tree and the counts look again at once.
        self.refresh_daemon_status(key);
        Ok((Some(pid), list))
    }

    /// Ends the durable sessions `ids` on the target, one by one (attached blocks see them end). A session that
    /// is gone already counts as ended. Returns the IDs that could not be ended.
    pub fn close_sessions(
        &self,
        key: &ConnectionKey,
        ids: &[String],
        wait: Duration,
    ) -> Result<Vec<String>, ManageError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let c = self.connection(key, wait).map_err(ManageError::Helper)?;
        let mut failed = Vec::new();
        for id in ids {
            match c.request_timeout(&Request::SessionClose { id: id.clone() }, REQUEST) {
                // Gone already (or ended meanwhile) is fine.
                Ok(_) | Err(RemoteError::Session(_)) => {}
                Err(_) => failed.push(id.clone()),
            }
        }
        self.refresh_daemon_status(key);
        Ok(failed)
    }

    /// Ends all durable sessions of the login user on the target (also those that blocks of other windows or
    /// programs show). Returns how many there were and the IDs that could not be ended.
    pub fn close_all_sessions(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<(usize, Vec<String>), ManageError> {
        let ids: Vec<String> = self
            .list_sessions(key, wait)?
            .into_iter()
            .map(|s| s.id)
            .collect();
        let failed = self.close_sessions(key, &ids, wait)?;
        Ok((ids.len(), failed))
    }

    /// Removes the helper from the target ([`Helpers::remove_helper`]) only if no durable session runs there:
    /// asks the daemon first; ended sessions that wait to be read are closed with it. `Busy` names how many
    /// run; `SessionsUnknown` when they could not be asked (nothing removed in both cases).
    pub fn remove_helper_when_idle(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<Removed, RemoveError> {
        let host = || key.display_name().to_owned();
        let (daemon, list) = self.ask_all_sessions(key, wait).map_err(|_| RemoveError {
            host: host(),
            kind: RemoveKind::SessionsUnknown,
        })?;
        let running = list.iter().filter(|s| session_is_running(s)).count();
        if running > 0 {
            return Err(RemoveError {
                host: host(),
                kind: RemoveKind::Busy { sessions: running },
            });
        }
        let ended: Vec<String> = list.into_iter().map(|s| s.id).collect();
        let _ = self.close_sessions(key, &ended, wait);
        self.remove_helper_with(
            key,
            &daemon.into_iter().collect::<Vec<_>>(),
            &SwitchShells::default(),
        )
    }

    /// Ends all durable sessions, then removes the helper ([`Helpers::remove_helper`]); also what did not end or
    /// could not be asked. The shells of other users (`tt sudo` / `tt su`) are looked for first: once their
    /// sessions are gone, they can no longer be told apart.
    pub fn remove_helper_ending_sessions(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<Removed, RemoveError> {
        let (exec, dir, _) = self.launch_parts();
        let ch = exec.exec(key, &script::switch_scan_command(&dir));
        let switched = exec::run(&ch, None, REQUEST)
            .map(|out| script::parse_switch_scan(&out))
            .unwrap_or_default();
        let _ = self.close_all_sessions(key, wait);
        self.remove_helper_with(key, &[], &switched)
    }
}
