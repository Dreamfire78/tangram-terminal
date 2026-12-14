//! The list of the durable sessions of one SSH connection ("Dauerhafte Sitzungen anzeigen" in the menu of a
//! connection): a panel over the connections block with one row per session of the login user on the target –
//! program or block title, the user it runs as ("als root" as in the tree), when it started, whether a block
//! hangs on it ("angehängt": any program; "offen": a block of this program). From the list a session can be opened
//! in a new block (or its block comes forward), one can be ended, or all of them (each after a question).
//!
//! The panel holds the list as asked; [`crate::sessmanage`] asks it and keeps the connection while the panel is
//! open. This module is the model only (rows, selection, keys); `connui.rs` paints it.

use std::collections::HashMap;
use std::time::SystemTime;

use eframe::egui;
use tangram_i18n::{Text, t};
use tangram_layout::RunAs;
use tangram_proto::SessionInfo;
use tangram_ssh::ConnectionKey;

use crate::connview::{ConnCmd, SessionRow};

/// One row of the panel.
#[derive(Debug, Clone)]
pub(crate) struct PanelRow {
    pub row: SessionRow,
    /// "gestartet 13.12.2026 14:05".
    pub started: Text,
    /// A client (a block of this or another program) is attached right now.
    pub attached: bool,
}

/// What the panel's buttons and keys do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanelAct {
    /// Open the selected session in a new block, or go to the block that shows it.
    Open,
    /// End the selected session (asks first).
    End,
    /// End all sessions (asks first).
    EndAll,
    Close,
}

/// The panel of one connections block.
#[derive(Debug, Clone)]
pub(crate) struct SessionsPanel {
    /// Name of the connection (as in the configuration).
    pub name: String,
    pub key: ConnectionKey,
    /// The sessions as asked (oldest first after [`SessionsPanel::rows`] sorted them).
    pub list: Vec<SessionInfo>,
    /// The rows for `list`, made by the app each frame (block titles and users are the app's).
    pub rows: Vec<PanelRow>,
    pub cursor: usize,
    /// First visible row.
    pub first: usize,
}

impl SessionsPanel {
    pub fn new(name: String, key: ConnectionKey, list: Vec<SessionInfo>) -> Self {
        Self {
            name,
            key,
            list,
            rows: Vec::new(),
            cursor: 0,
            first: 0,
        }
    }

    pub fn title(&self) -> Text {
        t::conn::sessions_title(Text::data(self.name.clone()))
    }

    /// The selected row.
    pub fn selected(&self) -> Option<&PanelRow> {
        self.rows.get(self.cursor)
    }

    /// A session of the list is gone (ended from the panel or the tree).
    pub fn forget(&mut self, id: &str) {
        self.list.retain(|s| s.id != id);
        self.rows.retain(|r| r.row.id != id);
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
    }

    /// Which buttons can be used now.
    pub fn enabled(&self, act: PanelAct) -> bool {
        match act {
            PanelAct::Open | PanelAct::End => self.selected().is_some(),
            PanelAct::EndAll => !self.rows.is_empty(),
            PanelAct::Close => true,
        }
    }

    /// A key while the panel is shown.
    pub fn key(&mut self, key: egui::Key) -> Option<PanelAct> {
        let n = self.rows.len();
        match key {
            egui::Key::Escape => return Some(PanelAct::Close),
            egui::Key::ArrowUp => self.cursor = self.cursor.saturating_sub(1),
            egui::Key::ArrowDown => self.cursor = (self.cursor + 1).min(n.saturating_sub(1)),
            egui::Key::Home => self.cursor = 0,
            egui::Key::End => self.cursor = n.saturating_sub(1),
            egui::Key::Enter => return Some(PanelAct::Open),
            egui::Key::Delete => return Some(PanelAct::End),
            _ => {}
        }
        None
    }

    /// The command for `act` on the selected row (`None`: nothing to run; questions are made by the caller).
    pub fn open_cmd(&self) -> Option<ConnCmd> {
        let r = self.selected()?;
        Some(ConnCmd::SessionOpen {
            name: self.name.clone(),
            key: self.key.clone(),
            id: r.row.id.clone(),
        })
    }
}

/// The rows of the panel for `list`: the rows of the tree (`sesstree::tree_rows`: title, user, ended, open)
/// plus the start time and whether a client is attached.
pub(crate) fn panel_rows(
    list: &[SessionInfo],
    titles: &HashMap<String, String>,
    known: impl Fn(&str) -> Option<RunAs>,
    now: SystemTime,
    started: impl Fn(SystemTime) -> Text,
) -> Vec<PanelRow> {
    crate::sesstree::tree_rows(list, titles, known, now)
        .into_iter()
        .filter_map(|row| {
            let s = list.iter().find(|s| s.id == row.id)?;
            Some(PanelRow {
                started: t::conn::sessions_started(started(s.created)),
                attached: s.attached,
                row,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};
    use tangram_layout::Via;
    use tangram_proto::session::SessionState;

    fn info(id: &str, command: &str, age: u64, attached: bool) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            state: SessionState::Running,
            attached,
            pid: 10,
            command: command.into(),
            created: UNIX_EPOCH + Duration::from_secs(1_000_000 - age),
            detached_since: None,
            cols: 80,
            rows: 24,
            written: 0,
            oldest: 0,
        }
    }

    fn key() -> ConnectionKey {
        ConnectionKey::new("web", "u", "web", 22)
    }

    fn panel() -> SessionsPanel {
        let list = vec![info("b", "top", 60, true), info("a", "-bash", 3600, false)];
        let mut titles = HashMap::new();
        titles.insert("b".to_owned(), "build".to_owned());
        let root = RunAs::new("root", Via::Sudo);
        let mut p = SessionsPanel::new("web".into(), key(), list.clone());
        p.rows = panel_rows(
            &list,
            &titles,
            |id| (id == "a").then(|| root.clone()),
            UNIX_EPOCH + Duration::from_secs(1_000_000),
            |t| {
                Text::data(
                    t.duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs())
                        .to_string(),
                )
            },
        );
        p
    }

    /// Rows: oldest first, the block's title or the program, the user, when it started, attached or open.
    #[test]
    fn rows_name_program_user_start_and_attachment() {
        let p = panel();
        let de = tangram_i18n::Lang::De;
        let got: Vec<(String, Option<RunAs>, String, bool, bool)> = p
            .rows
            .iter()
            .map(|r| {
                (
                    r.row.text().resolve_in(de),
                    r.row.run_as.clone(),
                    r.started.resolve_in(de),
                    r.attached,
                    r.row.open,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "bash".to_owned(),
                    Some(RunAs::new("root", Via::Sudo)),
                    "gestartet 996400".to_owned(),
                    false,
                    false
                ),
                (
                    "build".to_owned(),
                    None,
                    "gestartet 999940".to_owned(),
                    true,
                    true
                ),
            ]
        );
        assert_eq!(
            p.title().resolve_in(tangram_i18n::Lang::En),
            "Durable sessions on web"
        );
    }

    /// Keys move the selection, Enter opens, Delete ends, Esc closes; open names the selected session.
    #[test]
    fn keys_and_commands() {
        let mut p = panel();
        assert_eq!(p.key(egui::Key::ArrowDown), None);
        assert_eq!(p.key(egui::Key::ArrowDown), None);
        assert_eq!(p.cursor, 1);
        assert_eq!(p.key(egui::Key::Enter), Some(PanelAct::Open));
        assert_eq!(
            p.open_cmd(),
            Some(ConnCmd::SessionOpen {
                name: "web".into(),
                key: key(),
                id: "b".into()
            })
        );
        assert_eq!(p.key(egui::Key::Delete), Some(PanelAct::End));
        assert_eq!(p.key(egui::Key::Escape), Some(PanelAct::Close));
        p.forget("b");
        assert_eq!((p.cursor, p.rows.len(), p.list.len()), (0, 1, 1));
        p.forget("a");
        assert!(!p.enabled(PanelAct::Open) && !p.enabled(PanelAct::EndAll));
        assert!(p.enabled(PanelAct::Close));
        assert_eq!(p.open_cmd(), None);
    }
}
