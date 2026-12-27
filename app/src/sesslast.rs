//! The last known durable sessions of connections that are not up, as shown in the connections block.
//!
//! The only source is what `sesswatch.rs` kept in the state folder: nothing connects or reads the network for it,
//! and the only redraw on its own is one when a time limit passes. A connection that is up shows the real sessions
//! instead.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, SystemTime};

use tangram_i18n::{Text, t};
use tangram_ssh::{ConnState, ConnectionKey};

use crate::app::TangramApp;
use crate::sesswatch::LastServer;
use crate::tt_shells::{has_root, names};
use crate::view::dir::format::modified_cell;

/// What was last seen on one connection that is not up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LastSessions {
    /// When the sessions were last listed.
    pub seen: SystemTime,
    pub running: usize,
    /// Ended, the output not read yet.
    pub ended: usize,
    /// When the running ones end at the latest (the connection has a time limit).
    pub until: Option<SystemTime>,
    /// That moment has passed: the running ones have probably ended.
    pub expired: bool,
    /// The users of the shells of `tt sudo` / `tt su` in the running ones, root first.
    pub shells: Vec<String>,
}

/// By the connection's name in lower case.
pub(crate) type LastMap = BTreeMap<String, LastSessions>;

/// Nothing seen anywhere (for tests).
#[cfg(test)]
pub(crate) static NONE_SEEN: LastMap = LastMap::new();

/// The key of [`LastMap`].
pub(crate) fn name_key(name: &str) -> String {
    name.to_lowercase()
}

/// When the running sessions of `server` end at the latest; `None`: the connection has no time limit (`limit`, for
/// sessions nobody is attached to).
pub(crate) fn latest_end(server: &LastServer, limit: Option<Duration>) -> Option<SystemTime> {
    limit.and_then(|l| server.left_at().checked_add(l))
}

/// The sessions of `server` without those being ended (`gone`); `None`: there are none. `limit`: see
/// [`latest_end`].
pub(crate) fn summarize(
    server: &LastServer,
    limit: Option<Duration>,
    gone: &HashSet<String>,
    now: SystemTime,
) -> Option<LastSessions> {
    let left = server.sessions.iter().filter(|s| !gone.contains(&s.id));
    let (running, ended) = left.fold(
        (0, 0),
        |(r, e), s| {
            if s.running { (r + 1, e) } else { (r, e + 1) }
        },
    );
    if running + ended == 0 {
        return None;
    }
    let until = latest_end(server, limit).filter(|_| running > 0);
    Some(LastSessions {
        seen: server.seen_at(),
        running,
        ended,
        until,
        expired: until.is_some_and(|u| u <= now),
        shells: server.shell_users(gone),
    })
}

fn when(time: SystemTime) -> Text {
    modified_cell(Some(time))
}

impl LastSessions {
    /// "2 laufen, 1 beendet (ungelesen)"; `shells`: "2 laufen (Shell als root), …".
    fn counts(&self, shells: bool) -> Text {
        let running = |r| {
            let text = t::sesswatch::last_running(r);
            if shells && !self.shells.is_empty() {
                t::tt_shells::last(text, names(&self.shells))
            } else {
                text
            }
        };
        match (self.running, self.ended) {
            (r, 0) => running(r),
            (0, e) => t::sesswatch::last_ended(e),
            (r, e) => t::sesswatch::last_both(t::sesswatch::last_ended(e), running(r)),
        }
    }

    /// Whether a shell as root most likely still runs there (the row is highlighted).
    pub fn root_shell(&self) -> bool {
        !self.expired && has_root(&self.shells)
    }

    /// What the row says instead of the counts once the time limit has passed.
    fn expired_state(&self) -> Text {
        match self.ended {
            0 => t::sesswatch::last_expired(),
            e => t::sesswatch::last_expired_both(self.running, t::sesswatch::last_ended(e)),
        }
    }

    /// The time until the running sessions count as expired (`None`: never, or already).
    pub fn expires_in(&self, now: SystemTime) -> Option<Duration> {
        let until = self.until.filter(|_| !self.expired)?;
        Some(until.duration_since(now).unwrap_or_default())
    }

    /// The texts of the row from the longest to the shortest; a row takes the first that fits.
    pub fn variants(&self) -> Vec<Text> {
        if self.expired {
            let state = self.expired_state();
            return vec![
                t::sesswatch::last_seen(state.clone(), when(self.seen)),
                state,
                t::sesswatch::last_expired_short(),
                t::sesswatch::last_expired_tiny(),
            ];
        }
        let seen = t::sesswatch::last_seen(self.counts(true), when(self.seen));
        let mut v = Vec::new();
        if let Some(until) = self.until {
            v.push(t::sesswatch::last_until(seen.clone(), when(until)));
        }
        v.push(seen);
        v.push(t::sesswatch::last_short(self.counts(true)));
        if !self.shells.is_empty() {
            v.push(t::sesswatch::last_short(self.counts(false)));
        }
        v.push(Text::data((self.running + self.ended).to_string()));
        v
    }

    /// The tooltip: everything, with the time of the last state.
    pub fn tip(&self) -> Text {
        let mut lines = vec![t::sesswatch::tip_last(when(self.seen))];
        if self.running > 0 {
            lines.push(t::sesswatch::tip_last_running(self.running));
        }
        if !self.shells.is_empty() {
            lines.push(t::tt_shells::tip_last(names(&self.shells)));
        }
        if self.ended > 0 {
            lines.push(t::sesswatch::tip_last_ended(self.ended));
        }
        if let Some(until) = self.until {
            lines.push(if self.expired {
                t::sesswatch::tip_last_expired(when(until))
            } else {
                t::sesswatch::tip_last_until(when(until))
            });
        }
        lines.push(t::sesswatch::tip_last_click());
        crate::closing::join_lines(lines)
    }
}

impl TangramApp {
    /// The last known sessions of every connection that is not up. Reads only what is already in memory (the file
    /// once); never connects.
    pub(crate) fn last_sessions(&mut self) -> LastMap {
        let dir = self.config.paths.state_dir.clone();
        let ssh_dir = self.ssh_dir();
        let mut gone: HashSet<String> = self.remote.durable_close.all(&dir).into_iter().collect();
        gone.extend(self.remote.watch.ending_ids());
        let now = SystemTime::now();
        let mut out = LastMap::new();
        for (name, server) in self.remote.watch.last.servers(&dir) {
            let Ok(r) = self.config.connections.resolve_ssh(name) else {
                continue;
            };
            let key = ConnectionKey::of(&crate::remote::host_params(&r, ssh_dir.as_ref()));
            if matches!(self.remote.states.get(&key), Some(ConnState::Connected)) {
                continue;
            }
            let limit = r.app.durable_orphan.unwrap_or_default().seconds();
            if let Some(s) = summarize(server, limit.map(Duration::from_secs), &gone, now) {
                out.insert(name_key(name), s);
            }
        }
        out
    }

    /// Whether connection `name` still exists, as far as the configuration tells: when in doubt it does.
    fn connection_exists(&self, name: &str, used: &HashSet<String>) -> bool {
        let c = &self.config.connections;
        if used.contains(&name_key(name)) || tangram_config::putty::is_foreign_id(name) {
            // PuTTY's sessions are read in the background; they may not be there yet.
            return true;
        }
        if let Some((file, _)) = tangram_config::split_linked_id(name) {
            // The file may not be read yet: the connection counts while the file is linked.
            return c.linked.file(file).is_some();
        }
        c.entries().iter().any(|e| {
            e.kind == tangram_config::ConnectionKind::Ssh && e.id.eq_ignore_ascii_case(name)
        })
    }

    /// Drops the last known state of connections that are gone (and writes it). Nothing is dropped while a file
    /// of the connections could not be read.
    pub(crate) fn drop_gone_last_sessions(&mut self) {
        let c = &self.config.connections;
        let own = self.config.paths.connections_file();
        let ssh = c.locations.as_ref().and_then(|l| l.user_file.clone());
        if c.warnings
            .iter()
            .any(|w| w.file == own || Some(&w.file) == ssh.as_ref())
        {
            return;
        }
        let dir = self.config.paths.state_dir.clone();
        let names: Vec<String> = self
            .remote
            .watch
            .last
            .servers(&dir)
            .keys()
            .cloned()
            .collect();
        if names.is_empty() {
            return;
        }
        // Blocks and open connections keep their connection, whatever the lists say.
        let used: HashSet<String> = self
            .session
            .blocks
            .values()
            .filter_map(|s| match s {
                tangram_layout::BlockSpec::Terminal {
                    connection: tangram_layout::Connection::Ssh { name },
                    ..
                } => Some(name_key(name)),
                _ => None,
            })
            .chain(
                self.remote
                    .states
                    .iter()
                    .filter(|(_, s)| s.is_live())
                    .map(|(k, _)| name_key(&self.helper_name(k))),
            )
            .collect();
        let gone: HashSet<String> = names
            .into_iter()
            .filter(|n| !self.connection_exists(n, &used))
            .collect();
        self.remote.watch.last.drop_servers(&gone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sesswatch::LastSession;
    use std::time::UNIX_EPOCH;
    use tangram_i18n::Lang;

    fn server(sessions: &[(&str, bool)], left: Option<u64>) -> LastServer {
        LastServer {
            seen: 1_700_000_000,
            left,
            sessions: sessions
                .iter()
                .map(|(id, running)| LastSession {
                    id: (*id).into(),
                    created: 1,
                    running: *running,
                    shells: Vec::new(),
                })
                .collect(),
        }
    }

    fn at(s: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(s)
    }

    #[test]
    fn running_and_ended_are_counted_apart() {
        let s = server(&[("a", true), ("b", false), ("c", true)], None);
        let got = summarize(&s, None, &HashSet::new(), at(0)).unwrap();
        assert_eq!((got.running, got.ended, got.until), (2, 1, None));
        assert_eq!(got.seen, at(1_700_000_000));
    }

    /// Sessions being ended do not count; without any there is nothing to show.
    #[test]
    fn nothing_is_shown_without_sessions() {
        assert_eq!(
            summarize(&server(&[], None), None, &HashSet::new(), at(0)),
            None
        );
        let gone = HashSet::from(["a".to_owned()]);
        assert_eq!(
            summarize(&server(&[("a", true)], None), None, &gone, at(0)),
            None
        );
    }

    /// The latest end counts from when the connection ended, else from the last list; only for running ones.
    #[test]
    fn the_latest_end_needs_a_limit_and_a_running_session() {
        let day = Some(Duration::from_secs(86_400));
        let until = |s: &LastServer| summarize(s, day, &HashSet::new(), at(0)).unwrap().until;
        let none = HashSet::new();
        assert_eq!(
            until(&server(&[("a", true)], None)),
            Some(at(1_700_086_400))
        );
        assert_eq!(
            until(&server(&[("a", true)], Some(1_700_000_500))),
            Some(at(1_700_086_900))
        );
        assert_eq!(until(&server(&[("a", false)], None)), None);
        let s = server(&[("a", true)], None);
        assert_eq!(summarize(&s, None, &none, at(0)).unwrap().until, None);
    }

    #[test]
    fn the_texts_go_from_long_to_short_in_both_languages() {
        let last = LastSessions {
            seen: at(1_700_000_000),
            running: 2,
            ended: 1,
            until: Some(at(1_700_086_400)),
            expired: false,
            shells: Vec::new(),
        };
        let de: Vec<String> = last
            .variants()
            .iter()
            .map(|t| t.resolve_in(Lang::De))
            .collect();
        assert_eq!(de.len(), 4);
        assert!(
            de[0].contains("spätestes Ende") && de[0].contains("zuletzt gesehen"),
            "{de:?}"
        );
        assert!(de[1].starts_with("2 laufen, 1 beendet") && de[1].contains("zuletzt gesehen"));
        assert_eq!(de[2], "zuletzt 2 laufen, 1 beendet (ungelesen)");
        assert_eq!(de[3], "3");
        let en = last.tip().resolve_in(Lang::En);
        assert_eq!(en.lines().count(), 5, "{en}");
        assert!(
            en.contains("2 running sessions") && en.contains("ended session"),
            "{en}"
        );

        let ended = LastSessions {
            running: 0,
            ended: 1,
            until: None,
            ..last
        };
        assert_eq!(ended.variants().len(), 3);
        assert_eq!(
            ended.variants()[1].resolve_in(Lang::En),
            "last 1 ended (unread)"
        );
    }

    /// A shell of another user is named in every form but the shortest ones, and in the tooltip.
    #[test]
    fn shells_of_other_users_are_named() {
        let mut s = server(&[("a", true), ("b", false)], None);
        for x in &mut s.sessions {
            x.shells = vec![crate::sesswatch::LastShell {
                user: "root".into(),
                via: tangram_layout::Via::Sudo,
            }];
        }
        let last = summarize(&s, None, &HashSet::new(), at(0)).unwrap();
        assert!(last.root_shell());
        let de: Vec<String> = last
            .variants()
            .iter()
            .map(|t| t.resolve_in(Lang::De))
            .collect();
        assert!(
            de[0].starts_with("1 läuft (Shell als root), 1 beendet"),
            "{de:?}"
        );
        assert_eq!(de[2], "zuletzt 1 läuft, 1 beendet (ungelesen)");
        assert_eq!(de[3], "2");
        let tip = last.tip().resolve_in(Lang::En);
        assert!(tip.contains("Last seen with a shell as root"), "{tip}");
        // Not of a session that ended.
        s.sessions[0].shells.clear();
        let last = summarize(&s, None, &HashSet::new(), at(0)).unwrap();
        assert!(last.shells.is_empty() && !last.root_shell());
    }

    /// Before the latest end as before; from then on expired; without a time limit never.
    #[test]
    fn the_time_limit_expires_only_after_the_latest_end() {
        let s = server(&[("a", true), ("b", true)], None);
        let day = Some(Duration::from_secs(86_400));
        let none = HashSet::new();
        let end = 1_700_086_400;
        let got = |limit, now| summarize(&s, limit, &none, at(now)).unwrap();
        let before = got(day, end - 60);
        assert!(!before.expired);
        assert_eq!(
            before.expires_in(at(end - 60)),
            Some(Duration::from_secs(60))
        );
        assert!(got(day, end).expired);
        assert_eq!(got(day, end).expires_in(at(end)), None);
        let never = got(None, u32::MAX.into());
        assert!(!never.expired);
        assert_eq!(never.expires_in(at(end)), None);
        // Ended sessions have no limit.
        let ended = server(&[("a", false)], None);
        assert!(!summarize(&ended, day, &none, at(end * 2)).unwrap().expired);
    }

    #[test]
    fn an_expired_limit_is_said_instead_of_running() {
        let last = LastSessions {
            seen: at(1_700_000_000),
            running: 2,
            ended: 0,
            until: Some(at(1_700_086_400)),
            expired: true,
            shells: vec!["root".into()],
        };
        assert!(!last.root_shell(), "it has probably ended");
        let row = |l: &LastSessions, lang| -> Vec<String> {
            l.variants().iter().map(|t| t.resolve_in(lang)).collect()
        };
        let de = row(&last, Lang::De);
        assert_eq!(de.len(), 4);
        assert!(de[0].starts_with("Frist abgelaufen, vermutlich beendet · zuletzt gesehen "));
        assert_eq!(
            de[1..],
            [
                "Frist abgelaufen, vermutlich beendet",
                "Frist abgelaufen",
                "abgelaufen"
            ]
        );
        assert!(
            de.iter()
                .all(|t| !t.contains("läuft") && !t.contains(" laufen"))
        );
        let tip = last.tip().resolve_in(Lang::En);
        assert!(
            tip.contains("2 running sessions") && tip.contains("Time limit passed"),
            "{tip}"
        );
        assert!(tip.contains("latest end was"), "{tip}");
        let mixed = LastSessions { ended: 1, ..last };
        assert_eq!(
            row(&mixed, Lang::En)[1],
            "1 ended (unread), 2 probably ended (time limit passed)"
        );
    }
}
