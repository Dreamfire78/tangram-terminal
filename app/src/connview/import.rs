//! "Importieren …" of the connections block, UI-independent part: where from (a MobaXterm file, PuTTY,
//! SuperPuTTY; looked for on a thread of its own), choosing and reading the MobaXterm file (on a thread of its
//! own), the preview with its check marks and keys, and what is written. The parsers and the rules are in
//! `tangram_config::mobaxterm` and `tangram_config::putty`; the drawing in `connui/import_ui.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};

use eframe::egui;
use tangram_config::Connections;
use tangram_config::mobaxterm::{
    self, ExistingTarget, ImportEntry, ImportItem, ImportStatus, KeyState, MxFile,
};
use tangram_config::putty::{self, ForeignSessions, ForeignSource};
use tangram_i18n::{Text, t};

/// Why the file could not be read.
#[derive(Debug, Clone)]
pub(crate) enum LoadError {
    Dialog(crate::filedlg::DialogError),
    Read(String),
    TooLarge(u64),
}

impl LoadError {
    pub fn text(&self) -> Text {
        match self {
            Self::Dialog(e) => e.text(),
            Self::Read(e) => t::import::err_read(Text::data(e.clone())),
            Self::TooLarge(bytes) => t::import::err_too_large(bytes.div_ceil(1024 * 1024)),
        }
    }
}

/// What the file dialog and reading the file gave.
#[derive(Debug)]
pub(crate) enum Loaded {
    Cancelled,
    Failed(LoadError),
    File {
        path: PathBuf,
        file: MxFile,
        /// What was found out about each key file ([`mobaxterm::key_paths`]).
        keys: HashMap<String, KeyState>,
    },
}

/// The answer of the dialog and the read, shared by the clones of the view.
#[derive(Clone)]
pub(crate) struct LoadRx(Arc<Mutex<Receiver<Loaded>>>);

impl std::fmt::Debug for LoadRx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LoadRx")
    }
}

impl LoadRx {
    fn poll(&self) -> Option<Loaded> {
        self.0.lock().ok()?.try_recv().ok()
    }

    /// A receiver that gets `answer` (tests).
    #[cfg(test)]
    pub fn ready(answer: Loaded) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(answer);
        Self(Arc::new(Mutex::new(rx)))
    }
}

/// Reads and parses the chosen file (never more than [`mobaxterm::MAX_FILE_SIZE`]).
pub(crate) fn read_file(path: &Path) -> Loaded {
    let size = match std::fs::metadata(path) {
        Ok(m) => m.len(),
        Err(e) => return Loaded::Failed(LoadError::Read(e.to_string())),
    };
    if size > mobaxterm::MAX_FILE_SIZE {
        return Loaded::Failed(LoadError::TooLarge(size));
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            let file =
                mobaxterm::parse(&mobaxterm::decode_bytes(&bytes), &mobaxterm::drive_of(path));
            let keys = key_states(&file, &crate::ipc::is_network_path, &|p| {
                Path::new(p).is_file()
            });
            Loaded::File {
                path: path.to_owned(),
                file,
                keys,
            }
        }
        Err(e) => Loaded::Failed(LoadError::Read(e.to_string())),
    }
}

/// Whether a path names another computer without asking the system: `\\server\share`, `//server/share`,
/// `\\?\UNC\…` and incomplete forms of them (which [`crate::ipc::check_path`] refuses).
fn looks_remote(path: &str) -> bool {
    let s = path.replace('/', "\\");
    s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\")
        || s.to_ascii_uppercase().starts_with(r"\\?\UNC\")
}

/// What is known about the key file `path`. Network paths (UNC, network drives, local links that lead to a
/// share: `network`) and paths that are not absolute local paths are never touched, so the import opens no
/// connection to another computer and does not look in the program's working folder; `exists` is only asked
/// about absolute local paths. The file always comes from Windows, so `//server/share` counts as a network path
/// on every platform (on Unix it would otherwise be an absolute local path).
pub(crate) fn key_state(
    path: &str,
    network: &dyn Fn(&str) -> bool,
    exists: &dyn Fn(&str) -> bool,
) -> KeyState {
    if looks_remote(path) {
        return KeyState::Network;
    }
    match crate::ipc::check_path(path) {
        Ok(_) if network(path) => KeyState::Network,
        Ok(crate::ipc::PathKind::Unc) => KeyState::Network,
        Ok(_) if exists(path) => KeyState::Present,
        Ok(_) => KeyState::Missing,
        Err(_) => KeyState::NotChecked,
    }
}

/// [`key_state`] for every key file of `file` (on the thread that read it, never on the UI thread).
fn key_states(
    file: &MxFile,
    network: &dyn Fn(&str) -> bool,
    exists: &dyn Fn(&str) -> bool,
) -> HashMap<String, KeyState> {
    mobaxterm::key_paths(file)
        .into_iter()
        .map(|p| {
            let state = key_state(&p, network, exists);
            (p, state)
        })
        .collect()
}

/// Shows the file dialog and reads the file on threads of their own; `wake` repaints.
pub(crate) fn start(wake: impl Fn() + Send + Clone + 'static) -> LoadRx {
    let dialog = crate::filedlg::show(
        crate::filedlg::Ask::OpenFiles {
            title: t::import::pick_title(),
        },
        wake.clone(),
    );
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("tangram-import".into())
        .spawn({
            let tx = tx.clone();
            move || {
                let answer = match dialog.recv() {
                    Ok(Ok(paths)) => match paths.first() {
                        Some(p) => read_file(p),
                        None => Loaded::Cancelled,
                    },
                    Ok(Err(e)) => Loaded::Failed(LoadError::Dialog(e)),
                    Err(_) => Loaded::Cancelled,
                };
                let _ = tx.send(answer);
                wake();
            }
        });
    if let Err(e) = spawned {
        let _ = tx.send(Loaded::Failed(LoadError::Read(e.to_string())));
    }
    LoadRx(Arc::new(Mutex::new(rx)))
}

/// The connections that exist: own SSH and RDP entries and the hosts of `~/.ssh/config`.
pub(crate) fn existing_targets(c: &Connections) -> Vec<ExistingTarget> {
    c.existing_targets()
}

// ----- where from ---------------------------------------------------------------------------------------

/// Where an import reads from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportSource {
    MobaXterm,
    Putty,
    SuperPutty,
}

impl ImportSource {
    fn foreign(self) -> Option<ForeignSource> {
        match self {
            Self::MobaXterm => None,
            Self::Putty => Some(ForeignSource::Putty),
            Self::SuperPutty => Some(ForeignSource::SuperPutty),
        }
    }

    /// The title of the preview.
    pub fn title(self) -> Text {
        match self {
            Self::MobaXterm => t::import::title(),
            Self::Putty => t::putty::title_putty(),
            Self::SuperPutty => t::putty::title_superputty(),
        }
    }
}

/// What was found of PuTTY and SuperPuTTY, with what is known about their key files.
#[derive(Debug, Default)]
pub(crate) struct Probed {
    pub sessions: ForeignSessions,
    pub keys: HashMap<String, KeyState>,
}

/// The answer of the search for PuTTY and SuperPuTTY, shared by the clones of the view.
#[derive(Clone)]
pub(crate) struct ProbeRx(Arc<Mutex<Receiver<Probed>>>);

impl std::fmt::Debug for ProbeRx {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProbeRx")
    }
}

impl ProbeRx {
    fn poll(&self) -> Option<Probed> {
        self.0.lock().ok()?.try_recv().ok()
    }

    /// A receiver that gets `answer` (tests).
    #[cfg(test)]
    pub fn ready(answer: Probed) -> Self {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(answer);
        Self(Arc::new(Mutex::new(rx)))
    }
}

/// Looks for PuTTY's and SuperPuTTY's sessions (`superputty_folder`: the setting) on a thread of its own, also
/// with `window.putty_sessions` off: the user asked for it. `wake` repaints.
pub(crate) fn start_probe(superputty_folder: String, wake: impl Fn() + Send + 'static) -> ProbeRx {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("tangram-import-putty".into())
        .spawn({
            let tx = tx.clone();
            move || {
                let sessions = putty::load(
                    &crate::foreign::places(&superputty_folder),
                    &crate::foreign::on_network,
                );
                let mut keys = HashMap::new();
                for source in [ForeignSource::Putty, ForeignSource::SuperPutty] {
                    keys.extend(key_states(
                        &sessions.file(source),
                        &crate::ipc::is_network_path,
                        &|p| Path::new(p).is_file(),
                    ));
                }
                let _ = tx.send(Probed { sessions, keys });
                wake();
            }
        });
    if spawned.is_err() {
        // Without the thread: only the MobaXterm file.
        let _ = tx.send(Probed::default());
    }
    ProbeRx(Arc::new(Mutex::new(rx)))
}

/// A line of the choice "Importieren aus".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChoiceAct {
    Pick(ImportSource),
    Cancel,
}

/// The choice where to import from (only shown if PuTTY or SuperPuTTY is there).
#[derive(Debug, Clone)]
pub(crate) struct ImportChoice {
    pub probed: Arc<Probed>,
    pub cursor: usize,
}

impl ImportChoice {
    pub fn new(probed: Probed) -> Self {
        Self {
            probed: Arc::new(probed),
            cursor: 0,
        }
    }

    /// The lines: the MobaXterm file, PuTTY and SuperPuTTY if they are there, "Abbrechen".
    pub fn acts(&self) -> Vec<ChoiceAct> {
        let s = &self.probed.sessions;
        let mut v = vec![ChoiceAct::Pick(ImportSource::MobaXterm)];
        if !s.putty.is_empty() {
            v.push(ChoiceAct::Pick(ImportSource::Putty));
        }
        if s.superputty_file.is_some() {
            v.push(ChoiceAct::Pick(ImportSource::SuperPutty));
        }
        v.push(ChoiceAct::Cancel);
        v
    }

    /// Only the MobaXterm file: no choice to show.
    pub fn is_needed(&self) -> bool {
        self.acts().len() > 2
    }

    pub fn label(&self, act: ChoiceAct) -> Text {
        let s = &self.probed.sessions;
        match act {
            ChoiceAct::Pick(ImportSource::MobaXterm) => t::putty::choose_mobaxterm(),
            ChoiceAct::Pick(ImportSource::Putty) => t::putty::choose_putty(s.putty.len()),
            ChoiceAct::Pick(ImportSource::SuperPutty) if s.superputty_problem.is_some() => {
                t::putty::choose_superputty_broken()
            }
            ChoiceAct::Pick(ImportSource::SuperPutty) => {
                t::putty::choose_superputty(s.superputty.len())
            }
            ChoiceAct::Cancel => t::putty::choose_cancel(),
        }
    }

    /// A key press: what to do.
    pub fn key(&mut self, key: egui::Key) -> Option<ChoiceAct> {
        let acts = self.acts();
        let last = acts.len().saturating_sub(1);
        match key {
            egui::Key::Escape => return Some(ChoiceAct::Cancel),
            egui::Key::Enter | egui::Key::Space => return acts.get(self.cursor).copied(),
            egui::Key::ArrowUp => self.cursor = self.cursor.saturating_sub(1),
            egui::Key::ArrowDown | egui::Key::Tab => self.cursor = (self.cursor + 1).min(last),
            egui::Key::Home => self.cursor = 0,
            egui::Key::End => self.cursor = last,
            _ => {}
        }
        None
    }

    /// The preview of PuTTY's or SuperPuTTY's sessions (`Info`: none, or the file cannot be read).
    pub fn outcome(&self, source: ImportSource, connections: &Connections) -> LoadOutcome {
        let Some(fs) = source.foreign() else {
            return LoadOutcome::Pending;
        };
        let s = &self.probed.sessions;
        let place = match fs {
            ForeignSource::Putty => putty_place(),
            ForeignSource::SuperPutty => {
                let file = s.superputty_file.clone().unwrap_or_default();
                if let Some(p) = &s.superputty_problem {
                    return LoadOutcome::Info(p.text(&file), true);
                }
                file.display().to_string()
            }
        };
        let keys = &self.probed.keys;
        let items = mobaxterm::plan(&s.file(fs), &existing_targets(connections), &|p| {
            keys.get(p).copied().unwrap_or(KeyState::NotChecked)
        });
        if items.is_empty() {
            let none = match fs {
                ForeignSource::Putty => t::putty::info_none_putty(),
                ForeignSource::SuperPutty => t::putty::info_none_superputty(),
            };
            return LoadOutcome::Info(none, true);
        }
        LoadOutcome::Ready(ImportPanel::new(place, items).with_source(source))
    }
}

/// Where PuTTY's sessions are (as shown).
fn putty_place() -> String {
    let over = std::env::var(putty::SESSIONS_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty());
    if cfg!(windows) {
        format!(
            r"HKEY_CURRENT_USER\{}",
            over.as_deref().unwrap_or(putty::PUTTY_SESSIONS_KEY)
        )
    } else {
        over.unwrap_or_else(|| "~/.putty/sessions".to_owned())
    }
}

/// Takes the answer of the search for PuTTY and SuperPuTTY: `None` while it runs.
pub(crate) fn poll_probe(rx: &ProbeRx) -> Option<ImportChoice> {
    rx.poll().map(ImportChoice::new)
}

/// A button (or key) of the preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportAct {
    All,
    None,
    Apply,
    Cancel,
}

/// The preview.
#[derive(Debug, Clone)]
pub(crate) struct ImportPanel {
    /// Where the sessions come from.
    pub source: ImportSource,
    /// The file (as shown), or the place of PuTTY's sessions.
    pub path: String,
    pub items: Vec<ImportItem>,
    pub checked: Vec<bool>,
    /// The selected line.
    pub cursor: usize,
    /// The first visible line.
    pub first: usize,
    /// The selected line must be brought into view with the next frame (set by keys and when the
    /// preview opens, cleared by the mouse wheel): scrolling with the wheel is not undone.
    pub reveal: bool,
    /// Writing failed (the preview stays open).
    pub error: Option<Text>,
    /// The keyboard is on this button (`None`: on the list).
    pub focus: Option<usize>,
}

impl ImportPanel {
    pub fn new(path: String, items: Vec<ImportItem>) -> Self {
        let checked = items.iter().map(ImportItem::checked_by_default).collect();
        Self {
            source: ImportSource::MobaXterm,
            path,
            items,
            checked,
            cursor: 0,
            first: 0,
            reveal: true,
            error: None,
            focus: None,
        }
    }

    /// Updates `first` for a list of `visible` lines: the wheel (`wheel_rows`, positive scrolls up)
    /// moves the window and stops following the selection; otherwise the selection is brought into
    /// view once, if a key moved it (`reveal`). Without either, the window stays where it is.
    pub fn follow(&mut self, wheel_rows: Option<isize>, visible: usize) {
        let n = self.items.len();
        let visible = visible.max(1);
        if let Some(rows) = wheel_rows {
            self.first = (self.first as isize - rows).clamp(0, n as isize) as usize;
            self.reveal = false;
        }
        if self.reveal {
            self.reveal = false;
            if self.cursor < self.first {
                self.first = self.cursor;
            } else if self.cursor >= self.first + visible {
                self.first = self.cursor + 1 - visible;
            }
        }
        self.first = self.first.min(n.saturating_sub(visible));
    }

    /// The preview of another source than a MobaXterm file.
    pub fn with_source(mut self, source: ImportSource) -> Self {
        self.source = source;
        self
    }

    /// The line under the title: the file, or where PuTTY's sessions are.
    pub fn place(&self) -> Text {
        let p = Text::data(self.path.clone());
        match self.source {
            ImportSource::MobaXterm => t::import::file(p),
            _ => t::putty::source(p),
        }
    }

    /// The tooltip line with the folder of a session.
    pub fn folder_tip(&self, folder: &str) -> Text {
        let f = Text::data(folder.to_owned());
        match self.source {
            ImportSource::SuperPutty => t::putty::tip_folder(f),
            _ => t::import::tip_folder(f),
        }
    }

    /// New, with notes, already present, cannot be imported.
    pub fn counts(&self) -> [usize; 4] {
        let mut c = [0; 4];
        for i in &self.items {
            c[match i.status {
                ImportStatus::New => 0,
                ImportStatus::WithNotes => 1,
                ImportStatus::Exists(_) => 2,
                ImportStatus::Unusable(_) => 3,
            }] += 1;
        }
        c
    }

    pub fn summary(&self) -> Text {
        let [new, notes, exists, unusable] = self.counts();
        t::import::summary(self.items.len(), exists, new, notes, unusable)
    }

    pub fn checked_count(&self) -> usize {
        self.checked.iter().filter(|c| **c).count()
    }

    /// Checks or unchecks line `i` (lines that cannot be imported stay unchecked).
    pub fn toggle(&mut self, i: usize) {
        if let (Some(item), Some(c)) = (self.items.get(i), self.checked.get_mut(i))
            && item.selectable()
        {
            *c = !*c;
        }
    }

    /// Checks every line that can be imported, or none.
    pub fn set_all(&mut self, on: bool) {
        for (c, item) in self.checked.iter_mut().zip(&self.items) {
            *c = on && item.selectable();
        }
    }

    /// The entries of the checked lines, in the order of the file.
    pub fn entries(&self) -> Vec<ImportEntry> {
        self.items
            .iter()
            .zip(&self.checked)
            .filter(|(_, c)| **c)
            .filter_map(|(i, _)| i.entry.clone())
            .collect()
    }

    pub fn enabled(&self, act: ImportAct) -> bool {
        match act {
            ImportAct::Apply => self.checked_count() > 0,
            ImportAct::All => self.items.iter().any(ImportItem::selectable),
            ImportAct::None => self.checked_count() > 0,
            ImportAct::Cancel => true,
        }
    }

    /// The buttons in their order.
    pub const BUTTONS: [ImportAct; 4] = [
        ImportAct::Apply,
        ImportAct::All,
        ImportAct::None,
        ImportAct::Cancel,
    ];

    pub fn label(&self, act: ImportAct) -> Text {
        match act {
            ImportAct::Apply => t::import::btn_apply(self.checked_count()),
            ImportAct::All => t::import::btn_all(),
            ImportAct::None => t::import::btn_none(),
            ImportAct::Cancel => t::import::btn_cancel(),
        }
    }

    fn step_focus(&mut self, forward: bool) {
        let enabled: Vec<usize> = Self::BUTTONS
            .iter()
            .enumerate()
            .filter(|(_, a)| self.enabled(**a))
            .map(|(i, _)| i)
            .collect();
        self.focus = match (self.focus, forward) {
            (None, true) => enabled.first().copied(),
            (None, false) => enabled.last().copied(),
            (Some(c), true) => enabled.iter().copied().find(|&i| i > c),
            (Some(c), false) => enabled.iter().rev().copied().find(|&i| i < c),
        };
    }

    /// A key press: what to do (the line keys are handled here).
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> Option<ImportAct> {
        use egui::Key as K;
        let n = self.items.len();
        let last = n.saturating_sub(1);
        match key {
            K::Escape => return Some(ImportAct::Cancel),
            K::Enter => {
                let act = match self.focus {
                    Some(i) => Self::BUTTONS.get(i).copied(),
                    None => Some(ImportAct::Apply),
                };
                return act.filter(|a| self.enabled(*a));
            }
            K::Space if self.focus.is_none() => {
                self.toggle(self.cursor);
                self.reveal = true;
            }
            K::Tab => self.step_focus(!mods.shift),
            K::ArrowUp => {
                self.focus = None;
                self.reveal = true;
                self.cursor = self.cursor.saturating_sub(1);
            }
            K::ArrowDown => {
                self.focus = None;
                self.reveal = true;
                self.cursor = (self.cursor + 1).min(last);
            }
            K::PageUp => {
                self.focus = None;
                self.reveal = true;
                self.cursor = self.cursor.saturating_sub(10);
            }
            K::PageDown => {
                self.focus = None;
                self.reveal = true;
                self.cursor = (self.cursor + 10).min(last);
            }
            K::Home => {
                self.focus = None;
                self.reveal = true;
                self.cursor = 0;
            }
            K::End => {
                self.focus = None;
                self.reveal = true;
                self.cursor = last;
            }
            K::ArrowLeft | K::ArrowRight if self.focus.is_some() => {
                self.step_focus(key == K::ArrowRight);
            }
            _ => {}
        }
        None
    }
}

/// Where the import of a connections block is.
#[derive(Debug, Clone)]
pub(crate) enum ImportState {
    /// "Importieren …" was chosen: the search for PuTTY and SuperPuTTY starts with the next frame.
    Start,
    /// PuTTY and SuperPuTTY are looked for.
    Probing(ProbeRx),
    /// Where from (PuTTY or SuperPuTTY is there).
    Choose(ImportChoice),
    /// The file dialog opens with the next frame.
    PickFile,
    /// The dialog is open or the file is being read.
    Waiting(LoadRx),
    Ready(ImportPanel),
}

/// What became of a finished load.
pub(crate) enum LoadOutcome {
    /// Nothing yet.
    Pending,
    Cancelled,
    /// The line below the list.
    Info(Text, bool),
    Ready(ImportPanel),
}

/// Looks for the answer of the dialog and read; a read file becomes the preview of `connections`.
pub(crate) fn poll(rx: &LoadRx, connections: &Connections) -> LoadOutcome {
    let Some(answer) = rx.poll() else {
        return LoadOutcome::Pending;
    };
    match answer {
        Loaded::Cancelled => LoadOutcome::Cancelled,
        Loaded::Failed(e) => LoadOutcome::Info(e.text(), true),
        Loaded::File { path, file, keys } => {
            // No file is looked at here (UI thread): the read found out about the keys.
            let items = mobaxterm::plan(&file, &existing_targets(connections), &|p| {
                keys.get(p).copied().unwrap_or(KeyState::NotChecked)
            });
            if items.is_empty() {
                LoadOutcome::Info(t::import::info_none_found(), true)
            } else {
                LoadOutcome::Ready(ImportPanel::new(path.display().to_string(), items))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_config::mobaxterm::parse;

    fn panel(text: &str) -> ImportPanel {
        let items = mobaxterm::plan(&parse(text, "C"), &[], &|_| KeyState::Present);
        ImportPanel::new("x.mxtsessions".into(), items)
    }

    const FILE: &str = "[Bookmarks]\na=#1#0%a.example.test\nb=#1#4%b.example.test\nt=#1#1%t.example.test\nc=#1#0%c.example.test%22%%%%%cmd\n";

    #[test]
    fn checks_and_counts() {
        let mut p = panel(FILE);
        assert_eq!(p.counts(), [2, 1, 0, 1]);
        assert_eq!(p.checked, [true, true, false, true]);
        assert_eq!(p.checked_count(), 3);
        p.toggle(2);
        assert!(
            !p.checked[2],
            "a line that cannot be imported stays unchecked"
        );
        p.toggle(0);
        assert_eq!(p.entries().len(), 2);
        p.set_all(false);
        assert!(!p.enabled(ImportAct::Apply) && p.entries().is_empty());
        p.set_all(true);
        assert_eq!(p.checked, [true, true, false, true]);
        let s = p.summary().resolve_in(tangram_i18n::Lang::De);
        assert!(s.starts_with("4 Sitzungen"), "{s}");
    }

    fn long_panel(n: usize) -> ImportPanel {
        let mut text = String::from("[Bookmarks]\n");
        for i in 0..n {
            text.push_str(&format!("s{i}=#1#0%h{i}.example.test\n"));
        }
        panel(&text)
    }

    #[test]
    fn wheel_scrolls_and_stays() {
        let mut p = long_panel(40);
        let none = egui::Modifiers::NONE;
        p.follow(None, 8);
        assert_eq!(p.first, 0, "opening shows the cursor");
        // The wheel moves the window although the cursor is still on line 0 ...
        p.follow(Some(-3), 8);
        assert_eq!((p.first, p.cursor), (3, 0));
        // ... and later frames without wheel leave it alone.
        p.follow(None, 8);
        p.follow(None, 8);
        assert_eq!(p.first, 3);
        // Down to the end: the last line is reachable and the list stays there.
        for _ in 0..30 {
            p.follow(Some(-5), 8);
        }
        assert_eq!(p.first, 32);
        p.follow(None, 8);
        assert_eq!(p.first, 32);
        // Back up to the top.
        p.follow(Some(100), 8);
        assert_eq!(p.first, 0);
        // A key shows the cursor again, also after scrolling with the wheel.
        p.follow(Some(-10), 8);
        p.key(egui::Key::ArrowDown, none);
        p.follow(None, 8);
        assert_eq!((p.cursor, p.first), (1, 1));
        p.follow(Some(-10), 8);
        p.key(egui::Key::End, none);
        p.follow(None, 8);
        assert_eq!((p.cursor, p.first), (39, 32));
        p.follow(Some(30), 8);
        p.key(egui::Key::PageUp, none);
        p.follow(None, 8);
        assert!(p.cursor >= p.first && p.cursor < p.first + 8);
        p.key(egui::Key::Home, none);
        p.follow(None, 8);
        assert_eq!(p.first, 0);
    }

    #[test]
    fn click_keeps_the_window() {
        let mut p = long_panel(40);
        p.follow(Some(-10), 8);
        // A click selects a visible line the way the painter does: cursor and toggle, no reveal.
        p.cursor = 12;
        p.toggle(12);
        p.follow(None, 8);
        assert_eq!(p.first, 10);
    }

    #[test]
    fn keys() {
        let none = egui::Modifiers::NONE;
        let mut p = panel(FILE);
        assert_eq!(p.key(egui::Key::Space, none), None);
        assert!(!p.checked[0]);
        p.key(egui::Key::End, none);
        assert_eq!(p.cursor, 3);
        p.key(egui::Key::ArrowDown, none);
        assert_eq!(p.cursor, 3);
        p.key(egui::Key::Home, none);
        assert_eq!(p.key(egui::Key::Enter, none), Some(ImportAct::Apply));
        p.key(egui::Key::Tab, none);
        assert_eq!(p.focus, Some(0));
        p.key(egui::Key::ArrowRight, none);
        assert_eq!(p.focus, Some(1));
        p.key(egui::Key::Tab, egui::Modifiers::SHIFT);
        assert_eq!(p.focus, Some(0));
        p.key(egui::Key::ArrowUp, none);
        assert_eq!(p.focus, None);
        assert_eq!(p.key(egui::Key::Escape, none), Some(ImportAct::Cancel));
        // Nothing checked: Enter does nothing.
        p.set_all(false);
        assert_eq!(p.key(egui::Key::Enter, none), None);
    }

    #[test]
    fn a_loaded_file_becomes_the_preview() {
        let c = Connections::empty();
        let rx = LoadRx::ready(Loaded::File {
            path: "C:\\x.mxtsessions".into(),
            file: parse(FILE, "C"),
            keys: HashMap::new(),
        });
        assert!(matches!(poll(&rx, &c), LoadOutcome::Ready(p) if p.items.len() == 4));
        assert!(matches!(poll(&rx, &c), LoadOutcome::Pending));
        let rx = LoadRx::ready(Loaded::File {
            path: "C:\\x.ini".into(),
            file: parse("[Misc]\na=b\n", "C"),
            keys: HashMap::new(),
        });
        assert!(matches!(poll(&rx, &c), LoadOutcome::Info(_, true)));
        let rx = LoadRx::ready(Loaded::Cancelled);
        assert!(matches!(poll(&rx, &c), LoadOutcome::Cancelled));
    }

    #[test]
    fn reading_a_file() {
        let dir = std::env::temp_dir().join(format!("tangram-import-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("s.mxtsessions");
        std::fs::write(&path, FILE.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(read_file(&path), Loaded::File { file, .. } if file.sessions.len() == 4));
        assert!(matches!(
            read_file(&dir.join("missing")),
            Loaded::Failed(LoadError::Read(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn network_and_relative_key_paths_are_never_touched() {
        let never = |p: &str| -> bool { panic!("looked at {p}") };
        let no_net = |_: &str| false;
        for p in [
            r"\\srv\share\id",
            "//srv/share/id",
            r"\\?\UNC\srv\share\id",
            r"\\?\unc\srv\share\id",
            r"\\srv",
            r"\\srv\pipe\x",
        ] {
            assert_eq!(key_state(p, &no_net, &never), KeyState::Network, "{p}");
        }
        for p in [r"keys\id", "id_ed25519", r"\\.\PhysicalDrive0", "", r"C:id"] {
            assert_eq!(key_state(p, &no_net, &never), KeyState::NotChecked, "{p}");
        }
        // A network drive, or a local link that leads to a share (the real check covers junctions). On Unix a
        // Windows drive path is not an absolute local path and is not looked at either.
        let drive = if cfg!(windows) {
            KeyState::Network
        } else {
            KeyState::NotChecked
        };
        assert_eq!(key_state(r"Z:\keys\id", &|_| true, &never), drive);
        #[cfg(unix)]
        {
            assert_eq!(key_state("/k/id", &no_net, &|_| true), KeyState::Present);
            assert_eq!(key_state("/k/id", &no_net, &|_| false), KeyState::Missing);
            assert_eq!(key_state("/mnt/k/id", &|_| true, &never), KeyState::Network);
        }
        // Only absolute local paths are looked at.
        #[cfg(windows)]
        {
            assert_eq!(key_state(r"C:\k\id", &no_net, &|_| true), KeyState::Present);
            assert_eq!(
                key_state(r"C:\k\id", &no_net, &|_| false),
                KeyState::Missing
            );
        }
        // The note for such a key says what happened.
        let file = parse(
            "[Bookmarks]\nn=#1#0%n.example.test%%%%%%%%%%%%%\\\\srv\\share\\id\n",
            "C",
        );
        let keys = key_states(&file, &no_net, &never);
        assert_eq!(
            keys.values().copied().collect::<Vec<_>>(),
            [KeyState::Network]
        );
        let items = mobaxterm::plan(&file, &[], &|p| keys[p]);
        assert_eq!(
            items[0].notes,
            [mobaxterm::ImportNote::KeyNetwork(r"\\srv\share\id".into())]
        );
    }

    #[test]
    fn existing_targets_of_own_entries() {
        let mut c = Connections::empty();
        c.own.ssh.push(tangram_config::OwnSsh {
            name: "web".into(),
            ..Default::default()
        });
        c.own.rdp.push(tangram_config::OwnRdp {
            name: "pc".into(),
            host: Some("pc.example.test".into()),
            port: Some(3390),
            ..Default::default()
        });
        let e = existing_targets(&c);
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].host.as_str(), e[0].port), ("web", 22));
        assert_eq!(
            (e[1].host.as_str(), e[1].port, e[1].rdp),
            ("pc.example.test", 3390, true)
        );
    }

    fn probed() -> Probed {
        use tangram_config::putty::{PuttyRaw, parse_superputty, putty_list, superputty_list};
        let raws = vec![
            PuttyRaw {
                name: "web".into(),
                values: [("HostName".to_owned(), "web.example.test".to_owned())].into(),
            },
            PuttyRaw {
                name: "tel".into(),
                values: [
                    ("HostName".to_owned(), "t.example.test".to_owned()),
                    ("Protocol".to_owned(), "telnet".to_owned()),
                ]
                .into(),
            },
        ];
        let sp = parse_superputty(
            "<ArrayOfSessionData><SessionData SessionId=\"A/x\" SessionName=\"x\" Host=\"x.example.test\" Proto=\"SSH\" ExtraArgs=\"-pw nope\" /></ArrayOfSessionData>",
        )
        .unwrap();
        Probed {
            sessions: ForeignSessions {
                putty: putty_list(&raws),
                superputty: superputty_list(&sp, &raws),
                putty_found: true,
                superputty_file: Some("C:\\Docs\\SuperPuTTY\\Sessions.XML".into()),
                superputty_problem: None,
            },
            keys: HashMap::new(),
        }
    }

    #[test]
    fn the_choice_offers_what_is_there() {
        let c = Connections::empty();
        let mut ch = ImportChoice::new(probed());
        assert!(ch.is_needed());
        assert_eq!(
            ch.acts(),
            [
                ChoiceAct::Pick(ImportSource::MobaXterm),
                ChoiceAct::Pick(ImportSource::Putty),
                ChoiceAct::Pick(ImportSource::SuperPutty),
                ChoiceAct::Cancel
            ]
        );
        assert_eq!(
            ch.label(ChoiceAct::Pick(ImportSource::Putty))
                .resolve_in(tangram_i18n::Lang::De),
            "PuTTY (2 Sitzungen)"
        );
        assert_eq!(ch.key(egui::Key::ArrowDown), None);
        assert_eq!(
            ch.key(egui::Key::Enter),
            Some(ChoiceAct::Pick(ImportSource::Putty))
        );
        assert_eq!(ch.key(egui::Key::Escape), Some(ChoiceAct::Cancel));
        match ch.outcome(ImportSource::Putty, &c) {
            LoadOutcome::Ready(p) => {
                assert_eq!(p.source, ImportSource::Putty);
                assert_eq!(p.counts(), [1, 0, 0, 1]);
                assert_eq!(
                    p.source.title().resolve_in(tangram_i18n::Lang::De),
                    "Aus PuTTY importieren"
                );
                assert!(
                    p.place()
                        .resolve_in(tangram_i18n::Lang::De)
                        .starts_with("Quelle: ")
                );
            }
            _ => panic!("no preview"),
        }
        match ch.outcome(ImportSource::SuperPutty, &c) {
            LoadOutcome::Ready(p) => {
                assert_eq!(p.items[0].folder, "A");
                assert_eq!(p.items[0].notes, [mobaxterm::ImportNote::PasswordArgument]);
                assert_eq!(
                    p.folder_tip("A").resolve_in(tangram_i18n::Lang::De),
                    "Ordner in SuperPuTTY: A"
                );
                assert!(!format!("{p:?}").contains("nope"));
            }
            _ => panic!("no preview"),
        }
        // A damaged file: the message, no preview.
        let mut broken = probed();
        broken.sessions.superputty.clear();
        broken.sessions.superputty_problem = Some(putty::ForeignProblem::Broken);
        let ch = ImportChoice::new(broken);
        assert!(matches!(
            ch.outcome(ImportSource::SuperPutty, &c),
            LoadOutcome::Info(_, true)
        ));
        // Neither there: no choice, the file dialog at once.
        assert!(!ImportChoice::new(Probed::default()).is_needed());
    }
}
