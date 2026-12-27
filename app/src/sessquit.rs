//! The question about durable sessions when the program quits: they run on without the program, so every quit
//! asks while some run ("Keep running" / "End all" / "Cancel").
//!
//! - It names each connection with the number of its running sessions, with or without a block. A connection
//!   that is not up is named with its last known state (`sesswatch.rs`), marked as such. If the time limit of the
//!   connection has passed for sessions only known from there, they are named as expired. They have probably
//!   ended, but only the server knows: they alone still ask, and the question then does not say they run.
//! - It is the last question of quitting. Terminals that ask are part of it; transfers, detached windows and
//!   unsaved files are asked before, each once ([`TangramApp::close_or_ask_sessions`]).
//! - "End all" ends the sessions on the connections that are up and waits for it, then the program quits. If
//!   some could not be ended, it says so and stays open. Sessions of other connections are put on the list to
//!   close at the next connect (as for a block closed while offline).
//! - The system ending the program (logout, signals) asks nothing.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use eframe::egui::{self, Id, ViewportId};
use tangram_config::PRODUCT_NAME;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::label_styled;
use tangram_layout::{BlockId, BlockSpec};
use tangram_remote::{HelperState, ManageError};
use tangram_ssh::{ConnState, ConnectionKey};

use crate::app::{NoticeSource, TangramApp};
use crate::closing::{ClosePlan, Confirm};
use crate::dialog_keys::KeyHint;
use crate::durable::Phase;
use crate::sesslast::latest_end;
use crate::sesstree::Note;
use crate::sesswatch::with_shells;
use crate::style::{self, Tone};
use crate::sync::lock;
use crate::tt_shells::has_root;

/// How long the workers wait for the helper.
const HELPER_WAIT: Duration = Duration::from_secs(30);

/// Where the question is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuitStep {
    Ask,
    /// "End all" was chosen: the sessions are being ended.
    Ending,
}

/// The running sessions of one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerSessions {
    pub name: String,
    pub key: Option<ConnectionKey>,
    pub ids: Vec<String>,
    /// Known from the last state only, and their time limit has passed: they have probably ended.
    pub expired: Vec<String>,
    /// They can be ended now.
    pub reachable: bool,
    /// For one that is not reachable: when its sessions were last listed (`None`: only its blocks are known).
    pub seen: Option<SystemTime>,
    /// The users of the shells of `tt sudo` / `tt su` in the running ones, root first.
    pub shells: Vec<String>,
}

/// "End all" at work.
pub(crate) struct Ending {
    run: u64,
    plan: ClosePlan,
    /// Connections whose answer is missing.
    left: usize,
    failed: Vec<Text>,
    /// Blocks whose sessions end: they start with a new one next time.
    blocks: Vec<BlockId>,
}

/// The question's part about the sessions of `servers` (never empty).
pub(crate) fn sessions_text(servers: &[ServerSessions]) -> Text {
    let lines = servers.iter().flat_map(|s| {
        let (n, name) = (s.ids.len(), Text::data(s.name.clone()));
        let running = (n > 0).then(|| match (s.reachable, s.seen) {
            (true, _) => t::closing::sessions_entry(n, name.clone()),
            (false, Some(at)) => t::closing::sessions_entry_seen(
                n,
                name.clone(),
                crate::view::dir::format::modified_cell(Some(at)),
            ),
            (false, None) => t::closing::sessions_entry_offline(n, name.clone()),
        });
        let running = running.map(|text| with_shells(text, &s.shells));
        let expired = (!s.expired.is_empty())
            .then(|| t::closing::sessions_entry_expired(s.expired.len(), name));
        running.into_iter().chain(expired)
    });
    let hint = t::closing::sessions_hint(
        PRODUCT_NAME,
        t::conn::btn_end_all(),
        t::window::keep_running(),
    );
    let hint = if servers.iter().all(|s| s.reachable) {
        hint
    } else {
        t::closing::sentences(hint, t::closing::sessions_hint_offline())
    };
    let head = if servers.iter().all(|s| s.ids.is_empty()) {
        t::closing::sessions_head_expired()
    } else {
        t::closing::sessions_head()
    };
    crate::closing::join_lines(
        std::iter::once(head)
            .chain(lines)
            .chain(std::iter::once(hint)),
    )
}

/// The highlighted line of the question: where a shell as root runs. `None`: nowhere.
pub(crate) fn root_text(servers: &[ServerSessions]) -> Option<Text> {
    let root = servers.iter().filter(|s| has_root(&s.shells));
    let names: Vec<&str> = root.map(|s| s.name.as_str()).collect();
    (!names.is_empty()).then(|| t::tt_shells::quit_root(Text::data(names.join(", "))))
}

/// Merges what is known: `up` first, then the others; a session counts once (two names may lead to the same host).
fn merge(mut servers: Vec<ServerSessions>, gone: &HashSet<String>) -> Vec<ServerSessions> {
    servers.sort_by(|a, b| (!a.reachable, &a.name).cmp(&(!b.reachable, &b.name)));
    let mut seen: HashSet<String> = HashSet::new();
    for s in &mut servers {
        s.ids
            .retain(|id| !gone.contains(id) && seen.insert(id.clone()));
    }
    // After all running ones: a session running under another name is not expired.
    for s in &mut servers {
        s.expired
            .retain(|id| !gone.contains(id) && seen.insert(id.clone()));
    }
    servers.retain(|s| !s.ids.is_empty() || !s.expired.is_empty());
    servers
}

impl TangramApp {
    /// Whether the sessions of `key` can be ended now.
    fn sessions_reachable(&self, key: &ConnectionKey) -> bool {
        matches!(self.remote.states.get(key), Some(ConnState::Connected))
            && self.remote.helpers_if_running().is_some_and(|h| {
                matches!(
                    h.state(key),
                    HelperState::Ready { .. }
                        | HelperState::Idle
                        | HelperState::Starting
                        | HelperState::Checking
                )
            })
    }

    /// The durable sessions that run on when the program ends, per connection, including the expired ones of
    /// the last state. The question is due if there is any entry.
    pub(crate) fn sessions_running_on(&mut self) -> Vec<ServerSessions> {
        let dir = self.config.paths.state_dir.clone();
        let ssh_dir = self.ssh_dir();
        let mut gone = self.remote.watch.ending_ids();
        let mut by_name: BTreeMap<String, ServerSessions> = BTreeMap::new();
        let now = SystemTime::now();
        for (name, last) in self.remote.watch.last.servers(&dir).clone() {
            let resolved = self.config.connections.resolve_ssh(&name).ok();
            let key = resolved
                .as_ref()
                .map(|r| ConnectionKey::of(&crate::remote::host_params(r, ssh_dir.as_ref())));
            let limit = resolved
                .and_then(|r| r.app.durable_orphan.unwrap_or_default().seconds())
                .map(Duration::from_secs);
            let up = key
                .as_ref()
                .is_some_and(|k| matches!(self.remote.states.get(k), Some(ConnState::Connected)));
            let expired = !up && latest_end(&last, limit).is_some_and(|end| end <= now);
            let ids: Vec<String> = last
                .sessions
                .iter()
                .filter(|s| s.running)
                .map(|s| s.id.clone())
                .collect();
            let (ids, expired) = if expired {
                (Vec::new(), ids)
            } else {
                (ids, Vec::new())
            };
            by_name.insert(
                name.clone(),
                ServerSessions {
                    name,
                    key,
                    ids,
                    expired,
                    reachable: false,
                    seen: Some(last.seen_at()),
                    shells: Vec::new(),
                },
            );
        }
        for b in self.blocks.term_views() {
            let (Some(d), Some(key)) = (b.durable(), b.connection()) else {
                continue;
            };
            let Some(id) = d.id() else { continue };
            if !d.is_live() {
                if matches!(d.phase(), Phase::Ended | Phase::Lost) {
                    gone.insert(id);
                }
                continue;
            }
            let name = b
                .ssh
                .as_ref()
                .map_or_else(|| key.name.clone(), |s| s.name.clone());
            let s = by_name
                .entry(name.clone())
                .or_insert_with(|| ServerSessions {
                    name,
                    key: None,
                    ids: Vec::new(),
                    expired: Vec::new(),
                    reachable: false,
                    seen: None,
                    shells: Vec::new(),
                });
            s.key = Some(key);
            // A block that holds it is more than the last state.
            s.expired.retain(|e| *e != id);
            if !s.ids.contains(&id) {
                s.ids.push(id);
            }
        }
        for s in by_name.values_mut() {
            s.reachable = s.key.as_ref().is_some_and(|k| self.sessions_reachable(k));
            gone.extend(self.remote.durable_close.take(&dir, &s.name));
        }
        let mut servers = merge(by_name.into_values().collect(), &gone);
        let shells = self.remote.watch.last.known_shells();
        for s in &mut servers {
            s.shells = shells.names_in(s.ids.iter().map(String::as_str));
        }
        servers
    }

    /// The last step of closing: asks about the durable sessions if the program ends with it and that was not
    /// asked yet, else closes.
    pub(crate) fn close_or_ask_sessions(&mut self, mut plan: ClosePlan) {
        if plan.quits && !plan.sessions_asked {
            let servers = self.sessions_running_on();
            if !servers.is_empty() {
                plan.sessions_asked = true;
                let text = (sessions_text(&servers), root_text(&servers));
                self.ask_sessions_on_quit(plan, text, 0);
                return;
            }
        }
        self.close_now(plan);
    }

    /// Shows the question `text` with its highlighted line; Enter presses the button `cursor`.
    pub(crate) fn ask_sessions_on_quit(
        &mut self,
        plan: ClosePlan,
        (text, root): (Text, Option<Text>),
        cursor: usize,
    ) {
        if let Some(w) = self.win_state_mut(plan.window) {
            w.confirm = Some(Confirm {
                plan,
                text,
                unsaved: Vec::new(),
                cursor,
                seen: false,
                durable: Vec::new(),
                transfers: 0,
                detached_choice: false,
                quit: Some(QuitStep::Ask),
                root,
            });
        }
        (self.waker)();
    }

    /// The question (`step`) over the window: "Keep running" quits, "End all" ends the sessions first, "Cancel"
    /// keeps the program open. While they are being ended only "Cancel" is left.
    pub(crate) fn confirm_quit_dialog(
        &mut self,
        ctx: &egui::Context,
        (step, text, root, cursor): (QuitStep, Text, Option<Text>, usize),
        keyed: Option<usize>,
    ) {
        let asking = step == QuitStep::Ask;
        let labels = if asking {
            vec![
                t::window::keep_running(),
                t::conn::btn_end_all(),
                t::window::cancel(),
            ]
        } else {
            vec![t::window::cancel()]
        };
        let modal = egui::Modal::new(Id::unique(("confirm-quit", self.win.id.0))).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.add_space(4.0);
            ui.add(label_styled(&text, |r| r.size(14.0)));
            if let Some(root) = &root {
                let color = style::chip_colors(Tone::Warn).text;
                ui.add_space(8.0);
                ui.add(label_styled(root, |r| r.size(14.0).strong().color(color)));
            }
            ui.add_space(12.0);
            if asking {
                Self::confirm_buttons(ui, &labels, &[1], cursor)
            } else {
                // Only Esc: the Enter that chose "End all" may still be held down.
                let hints = [KeyHint::new(egui::Key::Escape, t::window::cancel())];
                Self::confirm_buttons_with(ui, &labels, &[], usize::MAX, &hints)
            }
        });
        let answer = if asking {
            let outside = modal.backdrop_response.clicked().then_some(2);
            keyed.or(modal.inner).or(outside)
        } else {
            let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            (esc || modal.inner.is_some()).then_some(2)
        };
        let Some(answer) = answer else { return };
        if let Some(c) = self.win.confirm.take() {
            match answer {
                0 => self.close_now(c.plan),
                1 => self.end_all_and_quit(c.plan),
                // Sessions already being ended still end.
                _ => self.remote.quit_end = None,
            }
        }
        ctx.request_repaint_of(ViewportId::ROOT);
    }

    /// "End all": ends the sessions, then the program ([`Self::quit_sessions_ended`]).
    pub(crate) fn end_all_and_quit(&mut self, plan: ClosePlan) {
        let servers = self.sessions_running_on();
        let dir = self.config.paths.state_dir.clone();
        let ids: HashSet<&String> = servers
            .iter()
            .flat_map(|s| s.ids.iter().chain(&s.expired))
            .collect();
        let blocks: Vec<BlockId> = self
            .session
            .blocks
            .iter()
            .filter(|(_, s)| {
                matches!(s, BlockSpec::Terminal { durable: Some(d), .. } if ids.contains(&d.id))
            })
            .map(|(b, _)| *b)
            .collect();
        self.end_durable(&self.live_durable(&blocks));
        let run = self.remote.quit_runs + 1;
        self.remote.quit_runs = run;
        let mut ending = Ending {
            run,
            plan,
            left: 0,
            failed: Vec::new(),
            blocks,
        };
        for s in servers {
            let helpers = self.remote.helpers_if_running().cloned();
            let (Some(key), true, Some(helpers)) = (s.key, s.reachable, helpers) else {
                // Not connected: they end at the next connect.
                for id in s.ids.into_iter().chain(s.expired) {
                    self.remote.durable_close.add(&dir, &s.name, id);
                }
                continue;
            };
            let (notes, waker) = (Arc::clone(&self.remote.tree.notes), Arc::clone(&self.waker));
            let hold = self.hold_connection(&key);
            let name = s.name;
            let spawned = std::thread::Builder::new()
                .name("tangram-durable-quit".into())
                .spawn(move || {
                    let _hold = hold;
                    let result = helpers.close_all_sessions(&key, HELPER_WAIT);
                    lock(&notes).push(Note::QuitEnded { run, name, result });
                    waker();
                });
            match spawned {
                Ok(_) => ending.left += 1,
                Err(_) => ending.failed.push(t::sesstree::remove_no_thread()),
            }
        }
        if ending.left > 0 {
            let text = t::closing::sessions_ending(PRODUCT_NAME);
            if let Some(w) = self.win_state_mut(ending.plan.window) {
                w.confirm = Some(Confirm {
                    plan: ending.plan.clone(),
                    text,
                    unsaved: Vec::new(),
                    cursor: 0,
                    seen: false,
                    durable: Vec::new(),
                    transfers: 0,
                    detached_choice: false,
                    quit: Some(QuitStep::Ending),
                    root: None,
                });
            }
        }
        self.remote.quit_end = Some(ending);
        self.finish_quit_end();
    }

    /// The sessions of connection `name` were ended for the quit `run`.
    pub(crate) fn quit_sessions_ended(
        &mut self,
        run: u64,
        name: &str,
        result: Result<(usize, Vec<String>), ManageError>,
    ) {
        let failed = match &result {
            Ok((_, failed)) if failed.is_empty() => {
                let dir = self.config.paths.state_dir.clone();
                self.remote.watch.last.forget(&dir, name);
                None
            }
            Ok((total, failed)) => {
                Some(crate::sessmanage::ended_text(name, *total, failed.len()).0)
            }
            Err(e) => Some(t::sesstree::list_failed(
                crate::sessmanage::manage_text(e),
                Text::data(name.to_owned()),
            )),
        };
        match self.remote.quit_end.as_mut().filter(|e| e.run == run) {
            Some(e) => {
                e.left = e.left.saturating_sub(1);
                e.failed.extend(failed);
                self.finish_quit_end();
            }
            // Quitting was cancelled meanwhile.
            None => {
                if let Some(text) = failed {
                    self.notify(NoticeSource::Connection, true, text);
                }
            }
        }
    }

    /// Once every connection answered: quits, or says what could not be ended and stays open.
    fn finish_quit_end(&mut self) {
        let Some(e) = self.remote.quit_end.take_if(|e| e.left == 0) else {
            return;
        };
        if let Some(w) = self.win_state_mut(e.plan.window)
            && w.confirm.as_ref().is_some_and(|c| c.quit.is_some())
        {
            w.confirm = None;
        }
        // Their sessions are gone: these blocks start with a new one instead of "session lost".
        for b in &e.blocks {
            if let Some(BlockSpec::Terminal { durable, .. }) = self.session.spec_mut(*b) {
                *durable = None;
            }
        }
        if e.failed.is_empty() {
            self.close_now(e.plan);
        } else {
            // Asked again, they count again.
            self.remote.watch.none_ending();
            for text in e.failed {
                self.notify(
                    NoticeSource::Connection,
                    true,
                    t::closing::sentences(text, t::closing::sessions_not_quit(PRODUCT_NAME)),
                );
            }
        }
        (self.waker)();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;
    use tangram_i18n::Lang;

    fn server(name: &str, ids: &[&str], reachable: bool, seen: bool) -> ServerSessions {
        ServerSessions {
            name: name.into(),
            key: None,
            ids: ids.iter().map(|s| (*s).to_owned()).collect(),
            expired: Vec::new(),
            reachable,
            seen: seen.then_some(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            shells: Vec::new(),
        }
    }

    #[test]
    fn the_question_lists_each_connection_and_marks_the_unreachable() {
        let up = server("web", &["a", "b"], true, true);
        let text = sessions_text(std::slice::from_ref(&up)).resolve_in(Lang::De);
        assert!(text.contains("• web: 2 Sitzungen\n"), "{text}");
        assert!(!text.contains("nicht verbunden"), "{text}");
        assert!(
            text.contains("„Weiterlaufen lassen“") && text.contains("„Alle beenden“"),
            "{text}"
        );
        let down = server("db", &["c"], false, true);
        let blocks = server("old", &["d"], false, false);
        let all = [up, down, blocks];
        let text = sessions_text(&all).resolve_in(Lang::De);
        assert!(
            text.contains("• db: 1 Sitzung (nicht verbunden, zuletzt gesehen "),
            "{text}"
        );
        assert!(
            text.contains("• old: 1 Sitzung (nicht verbunden)\n"),
            "{text}"
        );
        assert!(text.contains("beim nächsten Verbinden"), "{text}");
        let text = sessions_text(&all).resolve_in(Lang::En);
        assert!(text.contains("• web: 2 sessions\n"), "{text}");
    }

    /// Shells of other users are named with their connection; the ones as root have a line of their own.
    #[test]
    fn shells_of_other_users_are_named() {
        let mut web = server("web", &["a"], true, true);
        assert!(root_text(std::slice::from_ref(&web)).is_none());
        web.shells = vec!["oracle".into()];
        let mut db = server("db", &["b"], false, false);
        db.shells = vec!["root".into(), "oracle".into()];
        assert!(root_text(std::slice::from_ref(&web)).is_none());
        let all = [web, db];
        let text = sessions_text(&all).resolve_in(Lang::De);
        assert!(
            text.contains("• web: 1 Sitzung – mit Shell als oracle\n")
                && text.contains("(nicht verbunden) – mit Shell als root, oracle\n"),
            "{text}"
        );
        let root = root_text(&all).unwrap();
        assert_eq!(
            root.resolve_in(Lang::De),
            "Eine Shell als root läuft auf: db"
        );
        assert_eq!(
            root.resolve_in(Lang::En),
            "A shell as root is running on: db"
        );
    }

    /// Two names for one host count its sessions once; ended ones and connections without any go.
    #[test]
    fn a_session_counts_once() {
        let gone: HashSet<String> = ["x".to_owned()].into();
        let got = merge(
            vec![
                server("alias", &["a", "b"], false, true),
                server("gone", &["x"], true, true),
                server("web", &["a", "x"], true, true),
            ],
            &gone,
        );
        let got: Vec<(&str, usize)> = got.iter().map(|s| (s.name.as_str(), s.ids.len())).collect();
        assert_eq!(got, [("web", 1), ("alias", 1)]);
    }

    /// Expired sessions are named as such. Alone, the head does not say that they run.
    #[test]
    fn expired_sessions_are_named() {
        let mut old = server("old", &[], false, true);
        old.expired = vec!["e".into(), "f".into()];
        let only = std::slice::from_ref(&old);
        let text = sessions_text(only).resolve_in(Lang::De);
        assert!(
            text.starts_with("Diese dauerhaften Sitzungen sind vermutlich beendet:\n• old: 2 "),
            "{text}"
        );
        assert!(!text.contains("laufen weiter"), "{text}");
        let text = sessions_text(only).resolve_in(Lang::En);
        assert!(
            text.starts_with("These durable sessions have probably ended:\n• old: 2 "),
            "{text}"
        );
        let mut alias = server("alias", &[], false, true);
        alias.expired = vec!["a".into()];
        let all = merge(
            vec![old, alias, server("web", &["a"], true, true)],
            &HashSet::new(),
        );
        let text = sessions_text(&all).resolve_in(Lang::De);
        assert!(
            text.starts_with("Dauerhafte Sitzungen laufen weiter:"),
            "{text}"
        );
        assert!(
            text.contains("• old: 2 Sitzungen (nicht verbunden, Frist abgelaufen)\n"),
            "{text}"
        );
        assert!(!text.contains("alias"), "{text}");
        let text = sessions_text(&all).resolve_in(Lang::En);
        assert!(
            text.contains("• old: 2 sessions (not connected, time limit passed)\n"),
            "{text}"
        );
    }
}
