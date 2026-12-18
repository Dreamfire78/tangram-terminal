//! The linked connection files inside [`Connections`]: the list from `connection-files.toml`, what the
//! app's reading threads delivered last, and how their connections are listed and resolved together with the
//! user's overrides in `connections.toml`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::linked::{
    LinkedFile, LinkedFiles, linked_id, rdp_binding_target, resolve_linked_path, split_linked_id,
};
use crate::linked_team::{TeamFile, TeamKind, overlay_rdp, overlay_ssh};
use crate::own::{OwnRdp, OwnSsh};
use crate::resolve::{ConnectionEntry, ConnectionKind, ConnectionSource, Connections, LinkedRef};

/// The linked files of [`Connections`].
#[derive(Debug, Clone, Default)]
pub struct LinkedSet {
    /// The list of `connection-files.toml` (with the password bindings).
    pub files: LinkedFiles,
    /// The path of each file of `files` (same order), expanded.
    paths: Vec<PathBuf>,
    /// What was read of each file (by file id); a file never read is missing.
    data: Vec<(String, Arc<TeamFile>)>,
    /// Ids (lower case) of the files that cannot be changed by this user (write protection, access rights),
    /// whatever "Allow changes" says; set by the reading threads.
    write_protected: Vec<String>,
}

impl LinkedSet {
    /// The list with its paths expanded against `config_dir` and `home`.
    pub fn new(files: LinkedFiles, config_dir: &Path, home: Option<&Path>) -> Self {
        let paths = files
            .files
            .iter()
            .map(|f| resolve_linked_path(&f.path, config_dir, home))
            .collect();
        Self {
            files,
            paths,
            data: Vec::new(),
            write_protected: Vec::new(),
        }
    }

    /// File id and expanded path of every linked file, in order (for the reading threads).
    pub fn paths(&self) -> Vec<(String, PathBuf)> {
        self.files
            .files
            .iter()
            .zip(&self.paths)
            .map(|(f, p)| (f.id.clone(), p.clone()))
            .collect()
    }

    /// Expanded paths of the linked files the program may change ("allow changes" on).
    pub fn change_paths(&self) -> Vec<PathBuf> {
        self.files
            .files
            .iter()
            .zip(&self.paths)
            .filter(|(f, _)| f.allow_changes)
            .map(|(_, p)| p.clone())
            .collect()
    }

    /// The linked file `id` (ignoring case).
    pub fn file(&self, id: &str) -> Option<&LinkedFile> {
        self.files.find(id)
    }

    /// What was read of file `id`.
    pub fn data(&self, id: &str) -> Option<&Arc<TeamFile>> {
        self.data
            .iter()
            .find(|(f, _)| f.eq_ignore_ascii_case(id))
            .map(|(_, d)| d)
    }

    /// Whether file `id` is known to be write-protected for this user (then the program does not offer to change it).
    pub fn is_write_protected(&self, id: &str) -> bool {
        self.write_protected
            .iter()
            .any(|f| f.eq_ignore_ascii_case(id))
    }

    /// Whether the program may change file `id`: "Allow changes" is on and the file is not write-protected.
    pub fn may_change(&self, id: &str) -> bool {
        self.files.find(id).is_some_and(|f| f.allow_changes) && !self.is_write_protected(id)
    }

    /// Whether a linked file has RDP connections.
    pub fn has_rdp(&self) -> bool {
        self.files
            .files
            .iter()
            .any(|f| self.data(&f.id).is_some_and(|d| !d.rdp.is_empty()))
    }

    fn reference(f: &LinkedFile) -> LinkedRef {
        LinkedRef {
            id: f.id.clone(),
            name: f.name.clone(),
        }
    }
}

impl Connections {
    /// Takes what the reading threads delivered (file id → connections read last). Call it again after every
    /// reload of the configuration; data of files no longer linked is ignored.
    pub fn set_linked_data(&mut self, data: Vec<(String, Arc<TeamFile>)>) {
        self.linked.data = data;
    }

    /// Takes the ids of the linked files that cannot be changed by this user (see [`LinkedSet::may_change`]).
    pub fn set_linked_write_protected(&mut self, ids: Vec<String>) {
        self.linked.write_protected = ids;
    }

    /// SSH connection `id` (`team:<file>/<name>`) as its file has it, without the user's overrides (the values
    /// an override form shows as what applies without it).
    pub fn team_ssh(&self, id: &str) -> Option<&OwnSsh> {
        let (file, name) = split_linked_id(id)?;
        self.linked.file(file)?;
        self.linked.data(file)?.find_ssh(name)
    }

    /// RDP connection `id` of a linked file as its file has it (like [`Connections::team_ssh`]).
    pub fn team_rdp(&self, id: &str) -> Option<&OwnRdp> {
        let (file, name) = split_linked_id(id)?;
        self.linked.file(file)?;
        self.linked.data(file)?.find_rdp(name)
    }

    /// The override in `connections.toml` of SSH connection `id` of a linked file.
    fn ssh_override(&self, id: &str) -> Option<&OwnSsh> {
        self.own.find_ssh(id)
    }

    fn rdp_override(&self, id: &str) -> Option<&OwnRdp> {
        self.own
            .rdp
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case(id))
    }

    /// SSH connection `id` (`team:<file>/<name>`) of a linked file with the user's overrides above it, named by
    /// its id. Without a host the connection's name is the host (like an own entry). `None` if the file is not
    /// linked, not read yet, or has no such connection.
    pub fn linked_ssh(&self, id: &str) -> Option<OwnSsh> {
        let (file, name) = split_linked_id(id)?;
        self.linked.file(file)?;
        let team = self.linked.data(file)?.find_ssh(name)?;
        let id = linked_id(&file.to_ascii_lowercase(), &team.name);
        let mut e = overlay_ssh(&id, team, self.ssh_override(&id));
        if e.host.as_deref().is_none_or(|h| h.trim().is_empty()) {
            e.host = Some(team.name.clone());
        }
        Some(e)
    }

    /// RDP connection `id` of a linked file with the user's overrides (like [`Connections::linked_ssh`]). A stored
    /// password of the override is dropped when it is not bound to the connection's current target.
    pub fn linked_rdp_entry(&self, id: &str) -> Option<OwnRdp> {
        let (file, name) = split_linked_id(id)?;
        self.linked.file(file)?;
        let team = self.linked.data(file)?.find_rdp(name)?;
        let id = linked_id(&file.to_ascii_lowercase(), &team.name);
        let mut e = overlay_rdp(&id, team, self.rdp_override(&id));
        if e.host.as_deref().is_none_or(|h| h.trim().is_empty()) {
            e.host = Some(team.name.clone());
        }
        if e.password_secret.is_some()
            && self.linked.files.binding(TeamKind::Rdp, &id)
                != Some(rdp_binding_target(&e).as_str())
        {
            e.password_secret = None;
        }
        Some(e)
    }

    /// The RDP connections of all linked files (in the order of the list), with the overrides applied.
    pub fn linked_rdp(&self) -> Vec<OwnRdp> {
        let mut out = Vec::new();
        for f in &self.linked.files.files {
            if let Some(d) = self.linked.data(&f.id) {
                out.extend(
                    d.rdp
                        .iter()
                        .filter_map(|r| self.linked_rdp_entry(&linked_id(&f.id, &r.name))),
                );
            }
        }
        out
    }

    /// The list lines of the connections of all linked files: file by file in the order of the list, SSH before
    /// RDP; the name is the connection's own name, the id `team:<file>/<name>`.
    pub fn linked_entries(&self) -> Vec<ConnectionEntry> {
        let mut out = Vec::new();
        for f in &self.linked.files.files {
            let Some(d) = self.linked.data(&f.id) else {
                continue;
            };
            for e in &d.ssh {
                let id = linked_id(&f.id, &e.name);
                let tags = self
                    .ssh_override(&id)
                    .map(|o| o.tags.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| e.tags.clone());
                out.push(ConnectionEntry {
                    id,
                    name: e.name.clone(),
                    source: ConnectionSource::Linked,
                    kind: ConnectionKind::Ssh,
                    tags,
                    file: Some(LinkedSet::reference(f)),
                });
            }
            for r in &d.rdp {
                let id = linked_id(&f.id, &r.name);
                let tags = self
                    .rdp_override(&id)
                    .map(|o| o.tags.clone())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| r.tags.clone());
                out.push(ConnectionEntry {
                    id,
                    name: r.name.clone(),
                    source: ConnectionSource::Linked,
                    kind: ConnectionKind::Rdp,
                    tags,
                    file: Some(LinkedSet::reference(f)),
                });
            }
        }
        out
    }

    /// The current target of the `kind` connection `id` of a linked file, as a password binding records it
    /// ([`crate::bind_password`]): for SSH `user@host:port` as resolved, for RDP `domain\user@host:port`. The UI
    /// binds a password to this when the user stores one for the connection. The kind is needed because an SSH
    /// and an RDP connection of the same name in one file have the same id.
    pub fn password_target(&self, kind: TeamKind, id: &str) -> Option<String> {
        if kind == TeamKind::Rdp {
            return self.linked_rdp_entry(id).map(|r| rdp_binding_target(&r));
        }
        self.linked_ssh(id)?;
        let h = self.resolve_depth(id, 0).ok()?;
        Some(crate::linked::ssh_binding_target(
            &h.user,
            &h.hostname,
            h.port,
        ))
    }
}
