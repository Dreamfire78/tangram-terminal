//! Writing linked connection files from the connection lists ("Änderungen erlauben" on): every write runs on a
//! thread of its own (the file may be on a network drive that does not answer), never on the UI thread. The result
//! comes back to the block that asked: the form closes, or it shows what a colleague changed meanwhile.

use crate::blockstate::ConnHost;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};

use eframe::egui;
use tangram_config::{
    Connections, OwnRdp, OwnSsh, TeamChange, TeamEntry, TeamKind, TeamRefusal, TeamWriteError,
    TeamWriteReport,
};
use tangram_i18n::{Text, t};

use crate::app::TangramApp;
use crate::connview::team_file::{self, CopyDest, FileWhat, SameName};
use crate::connview::{EditForm, FieldId};

/// What a running write is for (how its result is shown).
#[derive(Debug, Clone)]
pub(crate) enum JobKind {
    /// The open form of the block waits for it; `rename`: the connection gets a new name (kind, old and new id).
    Form {
        rename: Option<(TeamKind, String, String)>,
    },
    /// Deleting connections (no form); the writes of one deletion (one per file) share `group`.
    Delete { group: u64 },
    /// Changing several connections "for everyone" (the form waits); one write per file, sharing `group`.
    Multi { group: u64 },
    /// Copying own connections into a linked file.
    Copy,
    /// Copying into a new file, which is linked as `name` (path `path` as typed) once it is made.
    Create { path: String, name: String },
}

/// A copy that moves: the own connections it was made from, and which of them the file got (filled by the write).
#[derive(Debug, Clone)]
pub(crate) struct MoveJob {
    own: team_file::MoveOwn,
    written: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>,
}

/// A write of a linked file that runs on its own thread.
pub(crate) struct TeamJob {
    block: Option<ConnHost>,
    /// The file's id (empty for a new file) and the name of its block.
    file: String,
    file_name: String,
    kind: JobKind,
    moved: Option<MoveJob>,
    rx: Receiver<Result<TeamWriteReport, TeamWriteError>>,
}

/// The hint above a form that writes into a linked file, or above the form of the overrides of a connection of a
/// file that may be changed; `None`: another form.
pub(crate) fn form_hint(form: &EditForm, connections: &Connections) -> Option<Text> {
    if let Some(f) = form.file.as_deref() {
        return Some(match &f.what {
            FileWhat::Entry { file, .. } => {
                t::teamwrite::hint_file(Text::data(team_file::file_name(connections, file)))
            }
            FileWhat::Copy { .. } => t::teamwrite::hint_copy(),
            FileWhat::New => match form.value(FieldId::AppliesTo) {
                "" => return None,
                file => {
                    t::teamwrite::hint_file(Text::data(team_file::file_name(connections, file)))
                }
            },
        });
    }
    let team = form.team.as_ref()?;
    let (file, _) = tangram_config::split_linked_id(&team.id)?;
    team_file::file_writable(connections, file).then(t::teamwrite::hint_only_me)
}

/// The note under the field "Name" of the form of a connection of a linked file once the name is changed: what a
/// new name does (it applies to everyone, the own data move along).
pub(crate) fn rename_note(form: &EditForm) -> Option<Text> {
    let FileWhat::Entry { base, .. } = &form.file.as_deref()?.what else {
        return None;
    };
    let now = form.value(FieldId::Name).trim();
    (!now.is_empty() && now != base.name()).then(t::teamwrite::hint_rename)
}

/// Runs `work` on a thread of its own; `wake` repaints when it is done.
fn spawn(
    work: impl FnOnce() -> Result<TeamWriteReport, TeamWriteError> + Send + 'static,
    wake: impl Fn() + Send + 'static,
) -> Receiver<Result<TeamWriteReport, TeamWriteError>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("linked-write".into())
        .spawn(move || {
            let _ = tx.send(work());
            wake();
        });
    if let Err(e) = spawned {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(Err(TeamWriteError::Io(e.to_string())));
        return rx;
    }
    rx
}

/// The copy into the file at `path`: the file is read right before (names it has), then written.
#[cfg(test)]
pub(crate) fn run_copy(
    path: &std::path::Path,
    entries: &[TeamEntry],
    same: SameName,
) -> Result<TeamWriteReport, TeamWriteError> {
    run_copy_mapped(path, entries, same).map(|(report, _)| report)
}

/// Like [`run_copy`], and for every entry the name it has in the file now (`None`: it was not written).
pub(crate) fn run_copy_mapped(
    path: &std::path::Path,
    entries: &[TeamEntry],
    same: SameName,
) -> Result<(TeamWriteReport, Vec<Option<String>>), TeamWriteError> {
    let now = tangram_config::probe_team_file(path).ok();
    let changes = team_file::copy_changes(now.as_ref(), entries, same);
    let report = tangram_config::write_team_file(path, &changes)?;
    let written = team_file::copy_written(&changes, &report);
    Ok((report, written))
}

/// The message after a write that went through (`refused` may hold what was not written).
fn report_text(kind: &JobKind, file_name: &str, report: &TeamWriteReport) -> (Text, bool) {
    let name = Text::data(file_name.to_owned());
    let done = report.done.len();
    let mut parts: Vec<Text> = Vec::new();
    match kind {
        // Nothing written: only why not.
        JobKind::Form { .. } | JobKind::Delete { .. } | JobKind::Multi { .. }
            if done == 0 && !report.refused.is_empty() => {}
        JobKind::Form { .. } => parts.push(t::teamwrite::info_saved(name)),
        JobKind::Multi { .. } => parts.push(t::teamwrite::info_saved_many(done, name)),
        JobKind::Delete { .. } => parts.push(t::teamwrite::info_deleted(done, name)),
        JobKind::Copy => parts.push(t::teamwrite::info_copied(done, name)),
        JobKind::Create { .. } => parts.push(t::teamwrite::info_created(done, name)),
    }
    let taken = report
        .refused
        .iter()
        .filter(|r| matches!(r, TeamRefusal::NameTaken { .. }))
        .count();
    if matches!(kind, JobKind::Copy) && taken > 0 {
        parts.push(t::teamwrite::info_copy_skipped(taken));
    }
    let changed: Vec<&TeamRefusal> = report
        .refused
        .iter()
        .filter(|r| !matches!(kind, JobKind::Copy) || !matches!(r, TeamRefusal::NameTaken { .. }))
        .collect();
    for r in &changed {
        parts.push(r.text());
    }
    let text = parts
        .into_iter()
        .reduce(|a, b| t::conn::concat(a, t::conn::concat(Text::data(" "), b)))
        .unwrap_or_else(|| Text::data(String::new()));
    (text, !changed.is_empty())
}

/// After a copy into linked file `file` that moves: removes the own connections `own` whose copy was written
/// (`written`: the name every entry has in the file, SSH ones first, `None`: not written), keeps what the copy left
/// out as the user's overrides of the connection of the file (the stored password stays bound to its target and
/// usable; `move_secret(from, to)` moves a remembered RDP password), and returns how many own connections are
/// gone. The override is written before the own connection is removed, so a failure loses nothing.
pub(crate) fn move_own_config(
    paths: &tangram_config::Paths,
    connections: &Connections,
    file: &str,
    own: &team_file::MoveOwn,
    written: &[Option<String>],
    move_secret: &mut dyn FnMut(&str, &str) -> Result<(), Text>,
) -> Result<usize, Text> {
    let err = |e: tangram_config::ConfigIssue| t::conn::err_not_saved(e.text());
    let mut removed = 0;
    for (i, e) in own.ssh.iter().enumerate() {
        let Some(Some(name)) = written.get(i) else {
            continue;
        };
        let id = tangram_config::linked_id(file, name);
        let dev = team_file::move_override_ssh(e, &id, own.with_user, own.with_key);
        if !crate::connview::is_empty_override(&dev) {
            // The target the password is for: the connection as it was (named like the one of the file).
            let target = dev.password_secret.as_ref().and_then(|_| {
                let mut c = connections.clone();
                c.own.ssh.retain(|x| !x.name.eq_ignore_ascii_case(&e.name));
                c.own.ssh.push(OwnSsh {
                    name: name.clone(),
                    ..e.clone()
                });
                c.resolve_ssh(name)
                    .ok()
                    .map(|h| tangram_config::ssh_binding_target(&h.user, &h.hostname, h.port))
            });
            let secret = dev.password_secret.is_some();
            let dev = match connections.own.find_ssh(&id).cloned() {
                Some(old) => overlay_ssh(old, dev),
                None => dev,
            };
            tangram_config::upsert_ssh(paths, dev).map_err(err)?;
            if secret {
                tangram_config::bind_password(paths, TeamKind::Ssh, &id, target.as_deref())
                    .map_err(err)?;
            }
        }
        tangram_config::remove_ssh(paths, &e.name).map_err(err)?;
        removed += 1;
    }
    for (j, e) in own.rdp.iter().enumerate() {
        let Some(Some(name)) = written.get(own.ssh.len() + j) else {
            continue;
        };
        let id = tangram_config::linked_id(file, name);
        let dev = team_file::move_override_rdp(e, &id, own.with_user);
        // The key of the remembered password: the connection's id with its target.
        let target = tangram_config::rdp_binding_target(&OwnRdp {
            name: name.clone(),
            ..e.clone()
        });
        if !crate::connview::team_form::is_empty_rdp_override(&dev) {
            let secret = dev.password_secret.is_some();
            let dev = match connections
                .own
                .rdp
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case(&id))
                .cloned()
            {
                Some(old) => overlay_rdp(old, dev),
                None => dev,
            };
            tangram_config::upsert_rdp(paths, dev).map_err(err)?;
            if secret {
                tangram_config::bind_password(paths, TeamKind::Rdp, &id, Some(&target))
                    .map_err(err)?;
            }
        }
        move_secret(&e.name, &format!("{id}#{target}")).map_err(t::teamwrite::not_moved)?;
        tangram_config::remove_rdp(paths, &e.name).map_err(err)?;
        removed += 1;
    }
    Ok(removed)
}

/// `old` (overrides the user had already) with the fields `new` sets above it.
fn overlay_ssh(old: OwnSsh, new: OwnSsh) -> OwnSsh {
    OwnSsh {
        user: new.user.or(old.user),
        identity_file: new.identity_file.or(old.identity_file),
        password_secret: new.password_secret.or(old.password_secret),
        passphrase_secret: new.passphrase_secret.or(old.passphrase_secret),
        helper: new.helper.or(old.helper),
        helper_update: new.helper_update.or(old.helper_update),
        durable: new.durable.or(old.durable),
        durable_orphan: new.durable_orphan.or(old.durable_orphan),
        ..old
    }
}

/// Like [`overlay_ssh`] for RDP.
fn overlay_rdp(old: OwnRdp, new: OwnRdp) -> OwnRdp {
    OwnRdp {
        user: new.user.or(old.user),
        password_secret: new.password_secret.or(old.password_secret),
        ..old
    }
}

/// For the change of one connection of file `file` that gives it another name: its kind, old and new id.
fn rename_of(file: &str, changes: &[TeamChange]) -> Option<(TeamKind, String, String)> {
    let [TeamChange::Change { base, entry }] = changes else {
        return None;
    };
    (base.name().trim() != entry.name().trim()).then(|| {
        (
            entry.kind(),
            tangram_config::linked_id(file, base.name().trim()),
            tangram_config::linked_id(file, entry.name().trim()),
        )
    })
}

impl TangramApp {
    /// Moves the own overrides, the password binding and the remembered RDP passwords of connection `old` of a
    /// linked file to `new` (it was renamed in the file). Colleagues keep theirs under the old name.
    fn move_team_overrides(&mut self, kind: TeamKind, old: &str, new: &str) -> Result<(), Text> {
        let paths = self.config.paths.clone();
        let c = &self.config.connections;
        let err = |e: tangram_config::ConfigIssue| t::teamwrite::not_moved(e.text());
        match kind {
            TeamKind::Ssh => {
                if let Some(o) = c.own.find_ssh(old).cloned() {
                    tangram_config::upsert_ssh(
                        &paths,
                        tangram_config::OwnSsh {
                            name: new.to_owned(),
                            ..o
                        },
                    )
                    .map_err(err)?;
                    tangram_config::remove_ssh(&paths, old).map_err(err)?;
                }
            }
            TeamKind::Rdp => {
                if let Some(o) = c
                    .own
                    .rdp
                    .iter()
                    .find(|r| r.name.eq_ignore_ascii_case(old))
                    .cloned()
                {
                    tangram_config::upsert_rdp(
                        &paths,
                        tangram_config::OwnRdp {
                            name: new.to_owned(),
                            ..o
                        },
                    )
                    .map_err(err)?;
                    tangram_config::remove_rdp(&paths, old).map_err(err)?;
                }
            }
        }
        let bound = c
            .linked
            .files
            .bindings
            .iter()
            .find(|b| b.kind == kind && b.connection.eq_ignore_ascii_case(old))
            .map(|b| b.target.clone());
        if let Some(target) = bound {
            tangram_config::bind_password(&paths, kind, new, Some(&target)).map_err(err)?;
            tangram_config::bind_password(&paths, kind, old, None).map_err(err)?;
        }
        if kind == TeamKind::Rdp {
            let store = self.remote.secrets.store();
            let moved = crate::rdpcred::move_targets(store.as_deref(), old, new);
            self.remote.secrets.invalidate();
            moved.map_err(t::teamwrite::not_moved)?;
        }
        Ok(())
    }

    /// After a copy into linked file `file`: see [`move_own_config`]; the remembered RDP passwords move in the
    /// secret store.
    fn move_own_into(
        &mut self,
        file: &str,
        own: &team_file::MoveOwn,
        written: &[Option<String>],
    ) -> Result<usize, Text> {
        let store = self.remote.secrets.store();
        let moved = move_own_config(
            &self.config.paths,
            &self.config.connections,
            file,
            own,
            written,
            &mut |from, to| crate::rdpcred::move_password(store.as_deref(), from, to),
        );
        self.remote.secrets.invalidate();
        moved
    }

    /// The path of linked file `id` if the program may change it; otherwise the message why not.
    fn writable_path(&self, id: &str) -> Result<(PathBuf, String), Text> {
        let c = &self.config.connections;
        let Some(f) = c.linked.files.find(id) else {
            return Err(t::teamwrite::file_gone());
        };
        if !f.allow_changes {
            return Err(t::teamwrite::not_allowed(Text::data(f.name.clone())));
        }
        if c.linked.is_write_protected(id) {
            return Err(t::teamwrite::protected(Text::data(f.name.clone())));
        }
        let path = c
            .linked
            .paths()
            .into_iter()
            .find(|(fid, _)| fid.eq_ignore_ascii_case(id))
            .map(|(_, p)| p)
            .ok_or_else(t::teamwrite::file_gone)?;
        Ok((path, f.name.clone()))
    }

    #[allow(clippy::too_many_arguments)]
    fn push_job(
        &mut self,
        block: Option<ConnHost>,
        file: String,
        file_name: String,
        kind: JobKind,
        moved: Option<MoveJob>,
        work: impl FnOnce() -> Result<TeamWriteReport, TeamWriteError> + Send + 'static,
        ctx: &egui::Context,
    ) {
        let wake = ctx.clone();
        let rx = spawn(work, move || wake.request_repaint());
        self.linked.jobs.push(TeamJob {
            block,
            file,
            file_name,
            kind,
            moved,
            rx,
        });
    }

    /// Writes `changes` into linked file `file` on a thread of its own; `form`: the open form of the block waits.
    pub(super) fn write_team(
        &mut self,
        block: Option<ConnHost>,
        file: &str,
        changes: Vec<TeamChange>,
        form: bool,
        ctx: &egui::Context,
    ) {
        let kind = if form {
            JobKind::Form {
                rename: rename_of(file, &changes),
            }
        } else {
            let group = self.linked.next_group();
            self.linked.group_open(group, 1);
            JobKind::Delete { group }
        };
        self.push_job_kind(block, file, kind, changes, ctx);
    }

    /// Writes `changes` into linked file `file` as `kind` (on a thread of its own).
    fn push_job_kind(
        &mut self,
        block: Option<ConnHost>,
        file: &str,
        kind: JobKind,
        changes: Vec<TeamChange>,
        ctx: &egui::Context,
    ) {
        let (path, name) = match self.writable_path(file) {
            Ok(p) => p,
            Err(text) => {
                match kind {
                    JobKind::Multi { group } | JobKind::Delete { group } => {
                        self.group_part(block, group, text, true);
                    }
                    _ => self.team_job_failed(block, true, text),
                }
                return;
            }
        };
        self.push_job(
            block,
            file.to_owned(),
            name,
            kind,
            None,
            move || tangram_config::write_team_file(&path, &changes),
            ctx,
        );
    }

    /// Copies `entries` into a linked file or a new one (on a thread of its own); the form waits.
    pub(super) fn copy_to_team(
        &mut self,
        block: Option<ConnHost>,
        dest: CopyDest,
        entries: Vec<TeamEntry>,
        same: SameName,
        remove_own: Option<team_file::MoveOwn>,
        ctx: &egui::Context,
    ) {
        let moved = remove_own.map(|own| MoveJob {
            own,
            written: Default::default(),
        });
        match dest {
            CopyDest::File(id) => {
                let (path, name) = match self.writable_path(&id) {
                    Ok(p) => p,
                    Err(text) => {
                        self.team_job_failed(block, true, text);
                        return;
                    }
                };
                let slot = moved.as_ref().map(|m| m.written.clone());
                self.push_job(
                    block,
                    id,
                    name,
                    JobKind::Copy,
                    moved,
                    move || {
                        let (report, written) = run_copy_mapped(&path, &entries, same)?;
                        if let Some(slot) = slot
                            && let Ok(mut w) = slot.lock()
                        {
                            *w = written;
                        }
                        Ok(report)
                    },
                    ctx,
                );
            }
            CopyDest::New { path, name } => {
                let home = self
                    .config
                    .connections
                    .locations
                    .as_ref()
                    .map(|l| l.home.clone());
                let resolved = tangram_config::resolve_linked_path(
                    &path,
                    &self.config.paths.config_dir,
                    home.as_deref(),
                );
                let slot = moved.as_ref().map(|m| m.written.clone());
                self.push_job(
                    block,
                    String::new(),
                    name.clone(),
                    JobKind::Create { path, name },
                    moved,
                    move || {
                        tangram_config::create_team_file(&resolved, &entries)?;
                        if let Some(slot) = slot
                            && let Ok(mut w) = slot.lock()
                        {
                            *w = entries.iter().map(|e| Some(e.name().to_owned())).collect();
                        }
                        Ok(TeamWriteReport {
                            done: entries
                                .iter()
                                .map(|e| (e.kind(), e.name().to_owned()))
                                .collect(),
                            refused: Vec::new(),
                        })
                    },
                    ctx,
                );
            }
        }
    }

    /// Deletes connections of linked files (multiple selection), one write per file.
    pub(super) fn delete_team_entries(
        &mut self,
        block: Option<ConnHost>,
        entries: &[(String, TeamEntry)],
        ctx: &egui::Context,
    ) {
        let group = self.linked.next_group();
        let writes = team_file::by_file(
            entries
                .iter()
                .map(|(f, e)| (f.clone(), TeamChange::Remove(e.clone()))),
        );
        self.linked.group_open(group, writes.len());
        for (file, changes) in writes {
            self.push_job_kind(block, &file, JobKind::Delete { group }, changes, ctx);
        }
    }

    /// Changes several connections of linked files "for everyone": one write per file (on threads of their own);
    /// the form waits for all of them.
    pub(super) fn write_team_many(
        &mut self,
        block: Option<ConnHost>,
        writes: Vec<(String, Vec<TeamChange>)>,
        ctx: &egui::Context,
    ) {
        let group = self.linked.next_group();
        self.linked.group_open(group, writes.len());
        for (file, changes) in writes {
            self.push_job_kind(block, &file, JobKind::Multi { group }, changes, ctx);
        }
    }

    /// One write of a group is done (`text`: what it did, `problem`: something was not written). When it was
    /// the last one, the block shows all of it together (and the form of several connections closes).
    fn group_part(&mut self, block: Option<ConnHost>, group: u64, text: Text, problem: bool) {
        let Some((texts, problem)) = self.linked.group_done(group, text, problem) else {
            return;
        };
        let text = texts
            .into_iter()
            .reduce(|a, b| t::conn::concat(a, t::conn::concat(Text::data(" "), b)))
            .unwrap_or_else(|| Text::data(String::new()));
        if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
            if v.form.as_ref().is_some_and(|f| f.multi.is_some()) {
                v.form = None;
            }
            v.info = Some((text, problem));
        }
    }

    fn team_job_failed(&mut self, block: Option<ConnHost>, form: bool, text: Text) {
        let view = block.and_then(|b| self.blocks.conn_mut(b));
        match view {
            Some(v) if form && v.form.is_some() => {
                if let Some(f) = v.form.as_mut() {
                    f.file_failed(text);
                }
            }
            Some(v) => v.info = Some((text, true)),
            None => {}
        }
    }

    /// Takes the results of the writes that are done (every frame; nothing to do without writes).
    pub(crate) fn poll_team_jobs(&mut self, ctx: &egui::Context) {
        if self.linked.jobs.is_empty() {
            return;
        }
        let mut done = Vec::new();
        self.linked.jobs.retain(|j| match j.rx.try_recv() {
            Ok(r) => {
                done.push((
                    j.block,
                    j.file.clone(),
                    j.file_name.clone(),
                    j.kind.clone(),
                    j.moved.clone(),
                    r,
                ));
                false
            }
            Err(TryRecvError::Empty) => true,
            Err(TryRecvError::Disconnected) => {
                done.push((
                    j.block,
                    j.file.clone(),
                    j.file_name.clone(),
                    j.kind.clone(),
                    j.moved.clone(),
                    Err(TeamWriteError::Busy),
                ));
                false
            }
        });
        for (block, file, file_name, kind, moved, result) in done {
            self.team_job_done(block, &file, &file_name, kind, moved, result, ctx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn team_job_done(
        &mut self,
        block: Option<ConnHost>,
        file: &str,
        file_name: &str,
        kind: JobKind,
        moved: Option<MoveJob>,
        result: Result<TeamWriteReport, TeamWriteError>,
        ctx: &egui::Context,
    ) {
        let report = match result {
            Ok(r) => r,
            Err(e) => {
                let text = t::teamwrite::not_written(e.text(), Text::data(file_name.to_owned()));
                match kind {
                    JobKind::Delete { group } | JobKind::Multi { group } => {
                        self.group_part(block, group, text, true);
                    }
                    _ => self.team_job_failed(block, true, text),
                }
                return;
            }
        };
        if !report.done.is_empty() {
            // The reading threads look at the file now (the lists show the new state at once).
            self.linked.check_now();
        }
        // The id of the file the copies are in.
        let mut file_id = file.to_owned();
        if let JobKind::Create { path, name } = &kind {
            match tangram_config::add_linked_file(&self.config.paths, name, path, true) {
                Ok(f) => {
                    file_id = f.id;
                    self.reload_connections(ctx);
                }
                Err(e) => {
                    let text = t::linked::err_save(Self::issue_text(&e));
                    self.team_job_failed(block, true, text);
                    return;
                }
            }
        }
        let (text, problem) = report_text(&kind, file_name, &report);
        if let JobKind::Delete { group } | JobKind::Multi { group } = kind {
            self.group_part(block, group, text, problem);
            return;
        }
        // A renamed connection takes the user's own overrides, password binding and remembered RDP password
        // along (only now that the file has the new name).
        let mut text = text;
        let mut problem = problem;
        // A copy that moves: now that the file has the connections, the own ones go.
        let mut first_copy = None;
        if let Some(m) = &moved {
            let written = m.written.lock().map(|w| w.clone()).unwrap_or_default();
            first_copy = written
                .iter()
                .flatten()
                .next()
                .map(|n| tangram_config::linked_id(&file_id, n));
            match self.move_own_into(&file_id, &m.own, &written) {
                Ok(0) => {}
                Ok(n) => {
                    text = t::conn::concat(
                        text,
                        t::conn::concat(Text::data(" "), t::teamwrite::info_own_removed(n)),
                    );
                    self.reload_connections(ctx);
                }
                Err(e) => {
                    problem = true;
                    text = t::conn::concat(text, t::conn::concat(Text::data(" "), e));
                    self.reload_connections(ctx);
                }
            }
        } else if matches!(kind, JobKind::Copy | JobKind::Create { .. }) {
            first_copy = report
                .done
                .first()
                .map(|(_, n)| tangram_config::linked_id(&file_id, n));
        }
        if let JobKind::Form {
            rename: Some((k, old, new)),
        } = &kind
            && report
                .done
                .iter()
                .any(|(dk, n)| dk == k && tangram_config::linked_id(file, n) == *new)
        {
            if let Err(e) = self.move_team_overrides(*k, old, new) {
                text = t::conn::concat(text, t::conn::concat(Text::data(" "), e));
            }
            self.reload_connections(ctx);
        }
        let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) else {
            return;
        };
        match kind {
            JobKind::Form { .. } if problem || report.done.is_empty() => {
                if let Some(f) = v.form.as_mut() {
                    f.file_failed(text);
                } else {
                    v.info = Some((text, true));
                }
            }
            JobKind::Form { .. } => {
                let name = report.done.first().map(|(k, n)| (*k, n.clone()));
                v.form = None;
                if let Some((_, n)) = name {
                    v.select_after_file_write(&tangram_config::linked_id(file, &n));
                }
                v.info = Some((text, false));
            }
            JobKind::Copy | JobKind::Create { .. } => {
                v.form = None;
                // The copy is shown and chosen in the list.
                if let Some(id) = first_copy {
                    v.select_after_file_write(&id);
                }
                v.info = Some((text, problem));
            }
            JobKind::Delete { .. } | JobKind::Multi { .. } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_config::OwnSsh;

    fn report(done: usize, refused: Vec<TeamRefusal>) -> TeamWriteReport {
        TeamWriteReport {
            done: (0..done)
                .map(|i| (TeamKind::Ssh, format!("c{i}")))
                .collect(),
            refused,
        }
    }

    #[test]
    fn only_a_change_with_another_name_is_a_rename() {
        let ssh = |n: &str| {
            TeamEntry::Ssh(OwnSsh {
                name: n.into(),
                ..OwnSsh::default()
            })
        };
        let change = |a: &str, b: &str| TeamChange::Change {
            base: ssh(a),
            entry: ssh(b),
        };
        assert_eq!(
            rename_of("abc", &[change("db", "sql")]),
            Some((TeamKind::Ssh, "team:abc/db".into(), "team:abc/sql".into()))
        );
        assert_eq!(rename_of("abc", &[change("db", "db")]), None);
        assert_eq!(rename_of("abc", &[TeamChange::Add(ssh("x"))]), None);
    }

    #[test]
    fn a_colleagues_change_is_a_problem_a_taken_name_of_a_copy_is_not() {
        let changed = TeamRefusal::Changed {
            kind: TeamKind::Ssh,
            name: "web".into(),
            now: Some(TeamEntry::Ssh(OwnSsh {
                name: "web".into(),
                host: Some("web2".into()),
                ..OwnSsh::default()
            })),
        };
        let taken = TeamRefusal::NameTaken {
            kind: TeamKind::Ssh,
            name: "db".into(),
        };
        let (text, problem) = report_text(
            &JobKind::Form { rename: None },
            "Ops",
            &report(0, vec![changed]),
        );
        assert!(problem);
        let en = text.resolve_in(tangram_i18n::Lang::En);
        assert!(en.contains("web2"), "{en}");
        let (text, problem) = report_text(&JobKind::Copy, "Ops", &report(2, vec![taken]));
        assert!(!problem);
        let en = text.resolve_in(tangram_i18n::Lang::En);
        assert!(en.contains('2') && en.contains('1'), "{en}");
    }

    #[test]
    fn a_copy_reads_the_file_right_before_and_renames_or_replaces() {
        let dir = std::env::temp_dir().join(format!("tangram-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("team.toml");
        std::fs::write(&path, "[[ssh]]\nname = \"web\"\nhost = \"a\"\n").unwrap();
        let e = TeamEntry::Ssh(OwnSsh {
            name: "web".into(),
            host: Some("b".into()),
            password_secret: Some("pw".into()),
            ..OwnSsh::default()
        });
        let r = run_copy(&path, std::slice::from_ref(&e), SameName::Skip).unwrap();
        assert!(r.done.is_empty() && r.refused.len() == 1);
        let r = run_copy(&path, std::slice::from_ref(&e), SameName::Rename).unwrap();
        assert_eq!(r.done, vec![(TeamKind::Ssh, "web-2".to_owned())]);
        run_copy(&path, std::slice::from_ref(&e), SameName::Replace).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("name = \"web-2\"") && !text.contains("host = \"a\""));
        assert!(!text.contains("pw"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
