//! Linked connection files in the app (shared in a team): the reading threads (`tangram_config::LinkedWatcher`, one per
//! file and only while files are linked), handing what they read to the connections, and the restored blocks that
//! wait for the first read of their file. Neither the start nor the UI waits for a file.

use std::collections::HashMap;

use tangram_config::{
    Connections, LinkedProblem, LinkedState, LinkedStatus, LinkedWatcher, TeamFile,
};
use tangram_i18n::{Text, t};

use crate::app::NoticeSource;
use tangram_layout::{BlockId, BlockSpec};

/// How long the notice about a problem of a linked file stays.
const PROBLEM_NOTICE_SHOWN: std::time::Duration = std::time::Duration::from_secs(15);

/// The reading threads and the blocks that wait for them.
pub(crate) struct Linked {
    watcher: LinkedWatcher,
    /// Restored blocks whose connection belongs to a linked file that was not read yet.
    pub waiting: Vec<BlockId>,
    /// The problem of each file a notice was shown for (a new one gets a notice again).
    noticed: HashMap<String, LinkedProblem>,
    /// Writes of linked files that run on their own threads.
    pub jobs: Vec<crate::connui::team_write::TeamJob>,
    /// Writes that belong together (one per file): (group, writes still running, what the finished ones did,
    /// whether one of them had a problem).
    groups: Vec<(u64, usize, Vec<Text>, bool)>,
    next_group: u64,
}

impl Linked {
    /// No thread yet (they start with the first linked file). `wake` repaints when a file was read.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            watcher: LinkedWatcher::new(wake),
            waiting: Vec::new(),
            noticed: HashMap::new(),
            jobs: Vec::new(),
            groups: Vec::new(),
            next_group: 0,
        }
    }

    /// A new group of writes.
    pub fn next_group(&mut self) -> u64 {
        self.next_group += 1;
        self.next_group
    }

    /// Group `group` has `writes` writes.
    pub fn group_open(&mut self, group: u64, writes: usize) {
        self.groups.push((group, writes, Vec::new(), false));
    }

    /// One write of `group` is done; after the last one: all their texts and whether one had a problem.
    pub fn group_done(
        &mut self,
        group: u64,
        text: Text,
        problem: bool,
    ) -> Option<(Vec<Text>, bool)> {
        let i = self.groups.iter().position(|g| g.0 == group)?;
        let g = &mut self.groups[i];
        g.1 = g.1.saturating_sub(1);
        g.2.push(text);
        g.3 |= problem;
        if g.1 > 0 {
            return None;
        }
        let (_, _, texts, problem) = self.groups.remove(i);
        Some((texts, problem))
    }

    /// The reading threads look at their files right away (after the program wrote one).
    pub fn check_now(&self) {
        self.watcher.check_now();
    }

    /// The state of linked file `file_id` (for showing it in the lists).
    pub fn status(&self, file_id: &str) -> Option<LinkedStatus> {
        self.watcher.status(file_id)
    }

    /// The heads of the blocks of the linked files, in the order of the list (name, state, folding).
    pub fn heads(&self, connections: &Connections) -> Vec<FileHead> {
        connections
            .linked
            .files
            .files
            .iter()
            .map(|f| {
                let status = self.status(&f.id);
                let (state, problem) = status.as_ref().map_or((None, None), head_state);
                let path = connections
                    .linked
                    .paths()
                    .into_iter()
                    .find(|(id, _)| *id == f.id)
                    .map_or_else(|| f.path.clone(), |(_, p)| p.display().to_string());
                let name = Text::data(f.name.clone());
                let writable = status.as_ref().and_then(|s| s.writable);
                let count = status.as_ref().map_or(0, |s| s.count);
                let problem_text = status.and_then(|s| s.problem).map(|p| p.text());
                let tip = match &problem_text {
                    Some(p) => t::linked::tip_head_problem(name, Text::data(path), p.clone()),
                    None => t::linked::tip_head(name, Text::data(path)),
                };
                let extra = head_extra(
                    f.allow_changes,
                    writable,
                    connections.linked.data(&f.id).map(|d| &**d),
                    problem_text.filter(|_| count == 0),
                );
                FileHead {
                    count,
                    extra,
                    id: f.id.clone(),
                    name: f.name.clone(),
                    folded: f.folded,
                    state,
                    problem: problem.unwrap_or(false),
                    tip: Some(tip),
                }
            })
            .collect()
    }
}

pub(crate) use crate::connview::FileHead;
use crate::connview::{FileAccess, HeadExtra};

/// At most this many lines of left-out entries in the tooltip of a head.
const MAX_NOTES: usize = 10;

/// What the head of a block tells beyond its state: whether the file may be changed from here, the entries that
/// were left out, and for an empty block with a problem the reason.
pub(crate) fn head_extra(
    allow_changes: bool,
    writable: Option<bool>,
    data: Option<&TeamFile>,
    empty_problem: Option<Text>,
) -> HeadExtra {
    let access = match (allow_changes, writable) {
        (false, _) => FileAccess::ReadOnly,
        (true, Some(false)) => FileAccess::Protected,
        (true, _) => FileAccess::Changeable,
    };
    let (skipped, notes) = data.map_or((0, Vec::new()), |d| {
        let mut notes: Vec<Text> = d.issues.iter().take(MAX_NOTES).map(|i| i.text()).collect();
        if d.issues.len() > MAX_NOTES {
            notes.push(t::linked::tip_skipped_more(d.issues.len() - MAX_NOTES));
        }
        (d.skipped(), notes)
    });
    HeadExtra {
        access,
        skipped,
        notes,
        reason: empty_problem.map(t::linked::reason_empty),
    }
}

/// The state text of a block head (`None`: current, nothing to show) and whether it is a problem.
fn head_state(s: &LinkedStatus) -> (Option<Text>, Option<bool>) {
    let word = match (s.state, &s.problem) {
        (LinkedState::Loaded, _) => return (None, None),
        (LinkedState::Reading, _) => return (Some(t::linked::state_reading()), Some(false)),
        (_, Some(LinkedProblem::Hanging)) => t::linked::state_hanging(),
        (LinkedState::Missing, _) | (_, Some(LinkedProblem::Missing)) => t::linked::state_missing(),
        (LinkedState::Broken, _) => t::linked::state_broken(),
        (LinkedState::Unreachable, _) => t::linked::state_unreachable(),
    };
    let text = match s.loaded_at {
        Some(at) => t::linked::state_since(word, crate::view::dir::format::modified_cell(Some(at))),
        None => word,
    };
    (Some(text), Some(true))
}

/// What a file to be linked holds (read on its own thread before it is linked): the numbers of SSH and RDP
/// connections and of skipped entries, or why it cannot be read.
pub(crate) type Probe = Result<(usize, usize, usize), LinkedProblem>;

/// The result of a [`probe`] once it is there.
pub(crate) type ProbeSlot = std::sync::Arc<std::sync::Mutex<Option<Probe>>>;

/// Reads the file at `path` on its own thread, never on the UI thread (a network path may hang); `wake` is called
/// when the result is in the slot.
pub(crate) fn probe(path: std::path::PathBuf, wake: impl Fn() + Send + 'static) -> ProbeSlot {
    let slot: ProbeSlot = std::sync::Arc::default();
    let out = slot.clone();
    let spawned = std::thread::Builder::new()
        .name("linked-probe".into())
        .spawn(move || {
            let r = tangram_config::probe_team_file(&path).map(|f| count(&f));
            if let Ok(mut g) = out.lock() {
                *g = Some(r);
            }
            wake();
        });
    if let Err(e) = spawned
        && let Ok(mut g) = slot.lock()
    {
        *g = Some(Err(LinkedProblem::Unreachable(e.to_string())));
    }
    slot
}

fn count(f: &TeamFile) -> (usize, usize, usize) {
    (f.ssh.len(), f.rdp.len(), f.issues.len())
}

/// Whether a restored block has to wait for the first read of a linked file: its connection is one of a linked
/// file that does not resolve yet, and the file was not looked at yet.
pub(crate) fn waits_for_linked(
    spec: &BlockSpec,
    connections: &Connections,
    pending: impl Fn(&str) -> bool,
) -> bool {
    crate::foreign::connection_of(spec).is_some_and(|name| {
        tangram_config::split_linked_id(name)
            .is_some_and(|(file, _)| pending(file) && connections.resolve_ssh(name).is_err())
    })
}

impl crate::app::TangramApp {
    /// Takes the list of linked files of the configuration (start, after every reload): the threads follow it, and
    /// the connections get what was read so far. Touches no linked file.
    pub(crate) fn sync_linked(&mut self) {
        self.linked
            .watcher
            .sync(self.config.connections.linked.paths());
        self.linked
            .watcher
            .set_write_probe(&self.config.connections.linked.change_paths());
        self.config
            .connections
            .set_linked_data(self.linked.watcher.data());
        self.config
            .connections
            .set_linked_write_protected(self.linked.watcher.write_protected());
    }

    /// Takes what the threads read since the last frame: the lists show it, waiting blocks start.
    pub(crate) fn poll_linked(&mut self, ctx: &eframe::egui::Context) {
        self.poll_team_jobs(ctx);
        if self.linked.watcher.poll() {
            self.config
                .connections
                .set_linked_data(self.linked.watcher.data());
            self.config
                .connections
                .set_linked_write_protected(self.linked.watcher.write_protected());
            self.linked_notices();
        }
        // A file that stops answering shows by itself: one frame when that time comes, none in between.
        if let Some(d) = self.linked.watcher.next_hang_check() {
            ctx.request_repaint_after_for(
                d + std::time::Duration::from_millis(20),
                eframe::egui::ViewportId::ROOT,
            );
        }
        if self.linked.waiting.is_empty() {
            return;
        }
        let watcher = &self.linked.watcher;
        let (ready, still): (Vec<BlockId>, Vec<BlockId>) = std::mem::take(&mut self.linked.waiting)
            .into_iter()
            .partition(|id| {
                let spec = self.session.blocks.get(id);
                !spec.is_some_and(|s| {
                    waits_for_linked(s, &self.config.connections, |f| {
                        watcher.first_read_pending(f)
                    })
                })
            });
        self.linked.waiting = still;
        if !ready.is_empty() {
            self.release_held(ready);
        }
    }

    /// A notice for every linked file that has a new problem (gone, unreachable, broken); what was read last stays
    /// in the lists, the notice says so. A file that works again may get a notice for its next problem.
    fn linked_notices(&mut self) {
        let mut notes = Vec::new();
        for f in &self.config.connections.linked.files.files {
            let problem = self.linked.watcher.status(&f.id).and_then(|s| s.problem);
            match problem {
                Some(p) if self.linked.noticed.get(&f.id) != Some(&p) => {
                    let name = Text::data(f.name.clone());
                    let has_data = self.config.connections.linked.data(&f.id).is_some();
                    notes.push(if has_data {
                        t::linked::notice_problem(name, p.text())
                    } else {
                        t::linked::notice_problem_nothing(name, p.text())
                    });
                    self.linked.noticed.insert(f.id.clone(), p);
                }
                Some(_) => {}
                None => {
                    self.linked.noticed.remove(&f.id);
                }
            }
        }
        // Brief: the state stays in the head of the block ("not found", "faulty"), so the message need not stay.
        for n in notes {
            self.notify_brief(NoticeSource::Connection, n, PROBLEM_NOTICE_SHOWN);
        }
    }

    /// Remembers whether the block of linked file `id` is folded (all lists; written to `connection-files.toml`).
    pub(crate) fn fold_linked_file(&mut self, id: &str, folded: bool) {
        if let Some(f) = self
            .config
            .connections
            .linked
            .files
            .files
            .iter_mut()
            .find(|f| f.id == id)
        {
            f.folded = folded;
        }
        if let Err(e) = tangram_config::set_linked_file_folded(&self.config.paths, id, folded) {
            let text = t::linked::err_save(Self::issue_text(&e));
            self.notify(NoticeSource::Connection, false, text);
        }
    }

    /// Program start (`window.connect_on_start` on): restored blocks on a connection of a linked file wait until
    /// the file was read (or found unreachable) and then start like restored ones.
    pub(crate) fn hold_for_linked(&mut self) {
        // A file read meanwhile counts as read: its connections resolve now.
        self.config
            .connections
            .set_linked_data(self.linked.watcher.data());
        self.config
            .connections
            .set_linked_write_protected(self.linked.watcher.write_protected());
        let watcher = &self.linked.watcher;
        let held: Vec<BlockId> = self
            .session
            .blocks
            .iter()
            .filter(|(id, s)| {
                !self.foreign.waiting.contains(id)
                    && waits_for_linked(s, &self.config.connections, |f| {
                        watcher.first_read_pending(f)
                    })
            })
            .map(|(id, _)| *id)
            .collect();
        self.saved.defer.extend(held.iter().copied());
        self.saved.held_restored.extend(held.iter().copied());
        self.linked.waiting.extend(held);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::Connection;

    #[test]
    fn a_group_of_writes_reports_once_after_the_last_one() {
        let mut l = Linked::new(|| {});
        let g = l.next_group();
        l.group_open(g, 2);
        let other = l.next_group();
        l.group_open(other, 1);
        assert_ne!(g, other);
        assert!(l.group_done(g, Text::data("a"), false).is_none());
        let (texts, problem) = l.group_done(g, Text::data("b"), true).unwrap();
        assert_eq!(texts.len(), 2);
        assert!(problem);
        assert!(l.group_done(g, Text::data("c"), false).is_none());
        assert!(l.group_done(other, Text::data("d"), false).is_some());
    }

    #[test]
    fn restored_blocks_on_a_linked_connection_wait_for_its_file() {
        let c = Connections::default();
        let ssh = |name: &str| {
            let mut s = BlockSpec::terminal("cmd");
            if let BlockSpec::Terminal { connection, .. } = &mut s {
                *connection = Connection::Ssh { name: name.into() };
            }
            s
        };
        assert!(waits_for_linked(&ssh("team:ops1/web"), &c, |_| true));
        assert!(!waits_for_linked(&ssh("team:ops1/web"), &c, |_| false));
        assert!(!waits_for_linked(&ssh("web"), &c, |_| true));
        assert!(!waits_for_linked(&BlockSpec::terminal("cmd"), &c, |_| true));
    }

    #[test]
    fn the_state_comes_before_the_time_in_the_head_text() {
        let status = LinkedStatus {
            state: LinkedState::Missing,
            problem: None,
            loaded_at: Some(std::time::SystemTime::now()),
            checked_at: None,
            count: 2,
            writable: None,
        };
        let (text, problem) = head_state(&status);
        assert_eq!(problem, Some(true));
        let en = text.unwrap().resolve_in(tangram_i18n::Lang::En);
        let de = head_state(&status)
            .0
            .unwrap()
            .resolve_in(tangram_i18n::Lang::De);
        assert!(en.starts_with("not found, as of "), "{en}");
        assert!(de.contains(", Stand von "), "{de}");
        assert!(!de.starts_with(|c: char| c.is_ascii_digit()), "{de}");
    }
}
