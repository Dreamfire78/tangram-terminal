//! The question before a view block touches a network path the user did not type himself: a
//! directory from the working directory a shell reported or a widget, any view block restored
//! from the saved state (directory, file, log, a file or log over a directory, file tabs).
//! "Öffnen" makes the block's views as usual (one question per network path of the block),
//! "Abbrechen" closes the block; a file block with tabs on this machine besides the network ones
//! loses only the tabs of the path asked and stays open with the others. Until the answer nothing touches the paths (no `metadata`, no
//! listing, no reading), and the block keeps its state: a restart before the answer asks again.

use std::time::{Duration, Instant};

use eframe::egui::{self, Id};
use tangram_i18n::{Text, t};
use tangram_layout::BlockSpec;

use super::{BlockContent, Host, KeyPress, Painted, ViewAction, ui};
use crate::style;
use crate::tiles::BlockGeom;

/// Where the network path of an asking block comes from (the text of the question).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetAskFrom {
    /// The working directory a shell reported, a widget.
    Shell,
    /// The saved state of the last session.
    Saved,
}

/// The question in place of the views of a block.
pub(crate) struct NetAsk {
    /// The block's state, unchanged until the answer.
    spec: BlockSpec,
    /// The network paths of the block, each asked once in this order.
    paths: Vec<String>,
    /// The path asked now (index into `paths`).
    step: usize,
    from: NetAskFrom,
    /// Keyboard position: `true` = "Öffnen", `false` = "Abbrechen" (the default).
    on_open: bool,
}

/// "dem Server „srv“" for a UNC path, else "dem Server dieses Netzlaufwerks" (also used by the
/// question before a terminal starts in a network folder, `netstart.rs`).
pub(crate) fn target_text(path: &str) -> Text {
    match crate::ipc::server_of(path) {
        Some(s) => t::blocks::target_server(s),
        None => t::blocks::target_drive(),
    }
}

/// The text of the question.
pub(crate) fn question(path: &str, from: NetAskFrom) -> Text {
    match from {
        NetAskFrom::Shell => t::blocks::netask_question(path, target_text(path)),
        NetAskFrom::Saved => t::blocks::netask_question_saved(path, target_text(path)),
    }
}

/// The path a block shows (its title and tooltip before the answer): the file or log on top,
/// else the directory.
fn shown_path(spec: &BlockSpec) -> &str {
    match spec {
        BlockSpec::Directory { path, .. } | BlockSpec::Log { path, .. } => path,
        BlockSpec::File { file, .. } => &file.path,
        _ => "",
    }
}

/// "Abbrechen" for `path` in a file block of its own with tabs: the block without the tabs of
/// `path`, the active tab the one before if it stays, else the next one (else the last). `None`
/// (the block closes as a whole): another kind of block, a file over a directory, a block
/// without a tab on this machine (all its paths are among the network `paths`), no tab left.
fn without_tabs_of(spec: &BlockSpec, path: &str, paths: &[String]) -> Option<BlockSpec> {
    let BlockSpec::File {
        source,
        below: None,
        ..
    } = spec
    else {
        return None;
    };
    let (files, active) = spec.file_tabs()?;
    if files.iter().all(|f| paths.contains(&f.path)) {
        return None;
    }
    let before = files.iter().take(active).filter(|f| f.path != path).count();
    let rest: Vec<_> = files.into_iter().filter(|f| f.path != path).collect();
    if rest.is_empty() {
        return None;
    }
    BlockSpec::file_block(rest, before, source.clone())
}

impl NetAsk {
    /// The button with the keyboard as [`two_key`](crate::dialog_keys::two_key) counts them: 0 = "Öffnen",
    /// 1 = "Abbrechen".
    fn focus(&self) -> usize {
        usize::from(!self.on_open)
    }

    /// The question for the network `paths` of `spec` (see `opening::network_paths`).
    pub fn new(spec: BlockSpec, paths: Vec<String>, from: NetAskFrom) -> Self {
        Self {
            spec,
            paths,
            step: 0,
            from,
            on_open: false,
        }
    }

    /// The path asked now.
    fn path(&self) -> &str {
        self.paths.get(self.step).map_or("", String::as_str)
    }

    fn answer(&mut self, host: &mut Host, open: bool) {
        if open {
            self.step += 1;
        } else {
            let Some(rest) = without_tabs_of(&self.spec, self.path(), &self.paths) else {
                host.act(ViewAction::CloseBlock);
                return;
            };
            // Only the tabs of this path go; the state without them is what gets saved.
            self.spec = rest;
            if self.step < self.paths.len() {
                self.paths.remove(self.step);
            }
        }
        self.on_open = false;
        if self.step >= self.paths.len() {
            host.net_question_answered();
        }
    }
}

impl BlockContent for NetAsk {
    fn title(&self) -> String {
        let path = shown_path(&self.spec);
        std::path::Path::new(path)
            .file_name()
            .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
    }

    fn tooltip(&self) -> String {
        shown_path(&self.spec).to_string()
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        _now: Instant,
    ) -> Painted {
        if self.step >= self.paths.len() {
            // Answered: the views follow at the end of the frame.
            return Painted::default();
        }
        // The question has no own block zoom: the global zoom only.
        let _z = super::zscale::Scope::global();
        let body = g.body;
        let p = ui.painter_at(body);
        p.rect_filled(
            body,
            style::round_bottom(style::RADIUS),
            crate::glass::bg(ui::BG.c()),
        );
        let labels = [t::blocks::netask_open(), t::blocks::netask_cancel()];
        let clicked = ui::two_button_question(
            ui,
            &p,
            body,
            &question(self.path(), self.from),
            &labels,
            self.focus(),
            active,
            |i| Id::unique(("netask", host.block, self.step, i)),
        )
        .map(|i| i == 0);
        if let Some(open) = clicked {
            self.answer(host, open);
            return Painted {
                wait: Some(Duration::ZERO),
            };
        }
        Painted::default()
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        if k.mods.ctrl || k.mods.alt || k.mods.command || self.step >= self.paths.len() {
            return false;
        }
        // The table of the questions with two buttons ("Öffnen" is the action, "Abbrechen" keeps things as
        // they are); the hints under the buttons read the same one.
        match crate::dialog_keys::two_key(k.key, self.focus()) {
            Some(crate::dialog_keys::TwoKey::Switch) => self.on_open = !self.on_open,
            Some(crate::dialog_keys::TwoKey::Answer(open)) => self.answer(host, open),
            None => return false,
        }
        true
    }

    fn text(&mut self, _host: &mut Host, _text: &str) {}

    #[cfg(all(test, windows))]
    fn is_net_question(&self) -> bool {
        true
    }

    /// The block's state stays as it was: a restart before the answer shows the question again
    /// (nothing is forgotten, nothing opened unasked).
    fn spec(&self) -> Option<BlockSpec> {
        Some(self.spec.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;
    use tangram_layout::{OpenFile, Source};

    // UNC paths and drive letters are Windows network paths; elsewhere they are plain names.
    #[cfg(windows)]
    #[test]
    fn the_question_names_path_and_server() {
        let q = question(r"\\srv\share\dir", NetAskFrom::Shell).resolve_in(Lang::De);
        assert!(q.starts_with("Netzwerkpfad öffnen?"));
        assert!(q.contains(r"\\srv\share\dir"));
        assert!(q.contains("„srv“"));
        let q = question(r"Z:\dir", NetAskFrom::Shell).resolve_in(Lang::De);
        assert!(q.contains("Netzlaufwerks"));
        let q = question(r"\\srv\share\dir", NetAskFrom::Shell).resolve_in(Lang::En);
        assert!(q.starts_with("Open network path?"));
        assert!(q.contains("“srv”"));
    }

    #[test]
    fn a_restored_block_names_the_saved_state() {
        let path = r"\\srv\share\dir";
        let en = question(path, NetAskFrom::Saved).resolve_in(Lang::En);
        assert!(en.starts_with("Open network path?") && en.contains(path));
        assert!(en.contains("saved state") && !en.contains("shell"));
        let de = question(path, NetAskFrom::Saved).resolve_in(Lang::De);
        assert!(de.contains("gespeicherten Zustand") && !de.contains("Shell"));
        let shell = question(path, NetAskFrom::Shell).resolve_in(Lang::En);
        assert!(shell.contains("shell") && !shell.contains("saved state"));
    }

    #[cfg(windows)]
    #[test]
    fn nothing_is_open_before_the_answer_and_the_state_stays() {
        let spec = BlockSpec::log(r"\\srv\share\dir\app.log");
        let paths = vec![r"\\srv\share\dir\app.log".to_string()];
        let a = NetAsk::new(spec.clone(), paths, NetAskFrom::Saved);
        assert!(!a.on_open, "the default is „Abbrechen“");
        assert_eq!(
            a.spec(),
            Some(spec),
            "a restart before the answer keeps the network path and asks again"
        );
        assert_eq!(a.title(), "app.log");
        assert_eq!(a.tooltip(), r"\\srv\share\dir\app.log");
        assert_eq!(a.path(), r"\\srv\share\dir\app.log");
    }

    /// The files of a file block and the active one (by path).
    fn tabs_of(spec: &BlockSpec) -> (Vec<String>, String) {
        let (files, active) = spec.file_tabs().expect("a file block");
        let names: Vec<String> = files.iter().map(|f| f.path.clone()).collect();
        let shown = names[active].clone();
        (names, shown)
    }

    fn block(files: &[&str], active: usize) -> BlockSpec {
        let files = files.iter().map(|p| OpenFile::new(*p)).collect();
        BlockSpec::file_block(files, active, Source::Local).expect("files")
    }

    fn net(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|p| (*p).to_string()).collect()
    }

    #[test]
    fn cancel_drops_only_the_tabs_of_the_path_asked() {
        // Paths are plain names here: which ones are network paths is the question's list.
        let spec = block(&["local1", "netA", "local2", "netB"], 1);
        let paths = net(&["netA", "netB"]);
        // The active tab goes: the next one is active.
        let rest = without_tabs_of(&spec, "netA", &paths).expect("local tabs stay");
        assert_eq!(
            tabs_of(&rest),
            (net(&["local1", "local2", "netB"]), "local2".to_string())
        );
        // Another tab goes: the active one stays.
        let rest = without_tabs_of(&spec, "netB", &paths).expect("local tabs stay");
        assert_eq!(
            tabs_of(&rest),
            (net(&["local1", "netA", "local2"]), "netA".to_string())
        );
        // The last tab active and gone: the one before it.
        let spec = block(&["local1", "netA"], 1);
        let rest = without_tabs_of(&spec, "netA", &net(&["netA"])).expect("one left");
        assert_eq!(tabs_of(&rest), (net(&["local1"]), "local1".to_string()));
        assert!(
            matches!(&rest, BlockSpec::File { tabs, below: None, .. } if tabs.is_empty()),
            "one file left: a plain file block"
        );
    }

    #[test]
    fn cancel_closes_blocks_without_a_tab_of_this_machine() {
        // Only network tabs, also two of them.
        let spec = block(&["netA", "netB"], 0);
        assert_eq!(
            without_tabs_of(&spec, "netA", &net(&["netA", "netB"])),
            None
        );
        // One file, a log, a directory.
        let one = BlockSpec::file(OpenFile::new("netA"));
        assert_eq!(without_tabs_of(&one, "netA", &net(&["netA"])), None);
        let log = BlockSpec::log("netA");
        assert_eq!(without_tabs_of(&log, "netA", &net(&["netA"])), None);
        let dir = BlockSpec::directory("netA");
        assert_eq!(without_tabs_of(&dir, "netA", &net(&["netA"])), None);
        // A file over a directory (a stack), for the file as for the directory.
        let mut over = BlockSpec::file(OpenFile::new("local"));
        if let BlockSpec::File { below, .. } = &mut over {
            *below = Some(Box::new(BlockSpec::directory("netD")));
        }
        assert_eq!(without_tabs_of(&over, "netD", &net(&["netD"])), None);
    }
}
