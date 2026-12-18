//! Section "Verbindungen", part "Verbindungsdateien": the linked connection files (name, path, state, number of
//! connections), renaming, another path, "Änderungen erlauben", the order, unlinking (after a question; the file
//! itself stays) and the form to link a file. The form reads the file on its own thread before it is linked and
//! shows what it holds and that commands from it run without asking.

use std::path::PathBuf;

use eframe::egui;
use tangram_config::LinkedFile;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{ResponseText, UiText};

use super::{Cx, widgets};
use crate::linked::{Probe, ProbeSlot};

/// The form "Verbindungsdatei einbinden".
#[derive(Default)]
pub(crate) struct LinkForm {
    pub path: String,
    pub name: String,
    /// The name was typed (it no longer follows the file name).
    name_typed: bool,
    pub allow_changes: bool,
    /// The path the last look at the file was for, and its result (`None` inside: still reading).
    probe: Option<(String, ProbeSlot)>,
    /// The file dialog of "Durchsuchen …" (for the form or for the path of a linked file).
    browse: Option<std::sync::mpsc::Receiver<crate::filedlg::Answer>>,
    error: Option<Text>,
    /// Give the path field the keyboard focus.
    focus: bool,
}

/// State of the part "Verbindungsdateien".
#[derive(Default)]
pub(crate) struct State {
    /// The form to link a file, while it is open.
    pub link: Option<LinkForm>,
    /// The file whose unlinking waits for the answer.
    confirm_unlink: Option<String>,
    /// The question of `confirm_unlink` was just opened: the keyboard goes to "Cancel".
    focus_cancel: bool,
    /// What the last linking did (shown above the form until the next one).
    note: Option<Text>,
    /// What `note` is bound to: it goes away as soon as the list of files changes.
    note_files: NoteFiles,
    /// "Durchsuchen …" of the path of a linked file: the file and the dialog.
    browse_path: Option<(String, std::sync::mpsc::Receiver<crate::filedlg::Answer>)>,
}

/// The list of files (id, name, path, "Änderungen erlauben" and order) a note was made for.
type FileList = Vec<(String, String, String, bool)>;

fn file_list(files: &[tangram_config::LinkedFile]) -> FileList {
    files
        .iter()
        .map(|f| {
            (
                f.id.clone(),
                f.name.clone(),
                f.path.clone(),
                f.allow_changes,
            )
        })
        .collect()
}

/// Whether the list of files has changed since a note was made.
#[derive(Default)]
enum NoteFiles {
    #[default]
    None,
    /// The note was just made; the list as it was before (the change it reports is not there yet).
    Pending(FileList),
    /// The list the note belongs to.
    Bound(FileList),
}

impl State {
    /// Drops the note once the list of files is no longer the one it was made for.
    fn expire_note(&mut self, files: &[tangram_config::LinkedFile]) {
        let now = file_list(files);
        match std::mem::take(&mut self.note_files) {
            NoteFiles::Pending(before) if before == now => {
                self.note_files = NoteFiles::Pending(before)
            }
            NoteFiles::Pending(_) => self.note_files = NoteFiles::Bound(now),
            NoteFiles::Bound(was) if was == now => self.note_files = NoteFiles::Bound(was),
            NoteFiles::Bound(_) => self.note = None,
            NoteFiles::None => {}
        }
    }

    /// Opens the form to link a file (from "Verbindungsdatei einbinden …" in the connection lists).
    pub fn open_link_form(&mut self) {
        if self.link.is_none() {
            self.link = Some(LinkForm {
                focus: true,
                ..LinkForm::default()
            });
        }
    }
}

/// The name a file suggests for its block: its file name without the extension.
pub(crate) fn suggested_name(path: &str) -> String {
    let p = path.trim().trim_matches('"');
    let file = p.rsplit(['/', '\\']).next().unwrap_or(p);
    match file.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => file.to_owned(),
    }
}

/// What the form says about the file it is about to link.
pub(crate) fn probe_text(p: &Probe) -> (Vec<Text>, bool) {
    match p {
        Ok((ssh, rdp, issues)) => {
            let mut v = vec![t::linked::probe_found(*rdp, *ssh)];
            if *issues > 0 {
                v.push(t::linked::probe_issues(*issues));
            }
            (v, false)
        }
        Err(problem) => (vec![problem.text()], true),
    }
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    widgets::sub_title(ui, &t::linked::section_files());
    widgets::description(ui, &t::linked::files_hint());
    ui.add_space(4.0);
    let files = cx.config.connections.linked.files.files.clone();
    if files.is_empty() && state.link.is_none() {
        widgets::detail(ui, &t::linked::files_empty());
    }
    state.expire_note(&files);
    let n = files.len();
    for (i, f) in files.iter().enumerate() {
        file_row(ui, cx, state, f, i, n);
    }
    poll_browse_path(cx, state);
    match state.link.as_mut() {
        Some(form) => {
            if let Some(done) = link_form(ui, cx, form) {
                if let Some(note) = done {
                    state.note = Some(note);
                    state.note_files = NoteFiles::Pending(file_list(&files));
                }
                state.link = None;
            }
        }
        None => {
            if let Some(note) = &state.note {
                widgets::description(ui, note);
            }
            if ui
                .add(widgets::icon_button(ui, "plus", &t::linked::btn_link()))
                .clicked()
            {
                state.note = None;
                state.open_link_form();
            }
        }
    }
    ui.add_space(6.0);
}

/// One linked file: name, state and number in the head; fields for name and path, the switch, order and unlinking.
fn file_row(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    state: &mut State,
    f: &LinkedFile,
    i: usize,
    n: usize,
) {
    let head = cx.linked.iter().find(|h| h.id == f.id).cloned();
    let row = format!("linked.{}", f.id);
    widgets::row_frame(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label_rich(widgets::item_title(&Text::data(f.name.clone())));
            if let Some(h) = &head {
                ui.label_t(t::linked::head_count(h.count));
                if let Some(s) = &h.state {
                    let tone = if h.problem {
                        crate::style::Tone::Warn
                    } else {
                        crate::style::Tone::Neutral
                    };
                    let chip = crate::style::chip(ui, s, tone);
                    if let Some(tip) = &h.tip {
                        chip.on_hover_t(tip.clone());
                    }
                }
                let marks = Marks::of(h);
                if marks.protected {
                    crate::style::chip(ui, &t::linked::chip_protected(), crate::style::Tone::Warn)
                        .on_hover_t(t::linked::tip_access_protected());
                }
                if marks.skipped > 0 {
                    let chip = crate::style::chip(
                        ui,
                        &t::linked::chip_skipped(marks.skipped),
                        crate::style::Tone::Warn,
                    );
                    chip.on_hover_t(skipped_tip(h));
                }
            }
        });
        let w = widgets::WIDE_W * 1.6;
        ui.horizontal_wrapped(|ui| {
            ui.label_t(t::linked::label_name());
            let name_row = format!("{row}.name");
            if let Some(v) =
                widgets::text_field(ui, cx, &name_row, &f.name, w, &t::linked::hint_name())
            {
                if v.trim().is_empty() {
                    cx.set_error(&name_row, t::linked::err_name_empty());
                } else {
                    cx.write(&name_row, |p| {
                        tangram_config::rename_linked_file(p, &f.id, &v)
                    });
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label_t(t::linked::label_path());
            let path_row = format!("{row}.path");
            if let Some(v) =
                widgets::text_field(ui, cx, &path_row, &f.path, w, &t::linked::hint_path())
            {
                if v.trim().is_empty() {
                    cx.set_error(&path_row, t::linked::err_path_empty());
                } else {
                    cx.write(&path_row, |p| {
                        tangram_config::set_linked_file_path(p, &f.id, &v)
                    });
                }
            }
            if ui
                .add_enabled(
                    state.browse_path.is_none(),
                    tangram_i18n_egui::button(t::linked::btn_browse()),
                )
                .clicked()
            {
                state.browse_path = Some((f.id.clone(), browse(ui)));
            }
        });
        let mut allow = f.allow_changes;
        if ui
            .checkbox_t(&mut allow, t::linked::label_allow_changes())
            .on_hover_t(t::linked::hint_allow_changes())
            .changed()
        {
            cx.write(&format!("{row}.allow"), |p| {
                tangram_config::set_linked_file_allow_changes(p, &f.id, allow)
            });
        }
        // "Allow changes" is on but the file cannot be written: the switch alone would promise too much.
        if head.as_ref().is_some_and(|h| Marks::of(h).protected) {
            widgets::warn_line(ui, &t::linked::tip_access_protected());
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    i > 0,
                    widgets::icon_button(ui, "arrow-up", &t::linked::btn_up()),
                )
                .clicked()
            {
                cx.write(&format!("{row}.order"), |p| {
                    tangram_config::move_linked_file(p, &f.id, i - 1)
                });
            }
            if ui
                .add_enabled(
                    i + 1 < n,
                    widgets::icon_button(ui, "arrow-down", &t::linked::btn_down()),
                )
                .clicked()
            {
                cx.write(&format!("{row}.order"), |p| {
                    tangram_config::move_linked_file(p, &f.id, i + 1)
                });
            }
            if ui
                .add(widgets::icon_button(
                    ui,
                    "link-slash",
                    &t::linked::btn_unlink(),
                ))
                .clicked()
            {
                state.confirm_unlink = Some(f.id.clone());
                state.focus_cancel = true;
            }
        });
        if state.confirm_unlink.as_deref() == Some(f.id.as_str()) {
            widgets::warn_line(ui, &t::linked::confirm_unlink(Text::data(f.name.clone())));
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(crate::style::danger_button(
                        &t::linked::btn_unlink_confirm(),
                        |r| r,
                    ))
                    .clicked()
                {
                    let unlinked = cx.write(&format!("{row}.order"), |p| {
                        tangram_config::remove_linked_file(p, &f.id).map(|_| ())
                    });
                    // Passwords remembered for its RDP connections could never be offered again (a new link
                    // gets a new id): they go with the link, from the list of the store (the file may be
                    // unreadable).
                    if unlinked {
                        let store = cx.secrets.store();
                        let forgot = crate::rdpcred::forget_file_passwords(store.as_deref(), &f.id);
                        cx.secrets.invalidate();
                        if let Err(e) = forgot {
                            cx.set_error(&format!("{row}.order"), e);
                        }
                    }
                    state.confirm_unlink = None;
                    state.note = None;
                }
                // The keyboard starts on "Cancel": Enter or Space right after opening keeps everything.
                let cancel = ui.add(tangram_i18n_egui::button(t::linked::btn_cancel()));
                if std::mem::take(&mut state.focus_cancel) {
                    cancel.request_focus();
                }
                if cancel.clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    state.confirm_unlink = None;
                }
            });
            let hints = crate::dialog_keys::two_hints(
                &t::linked::btn_unlink_confirm(),
                &t::linked::btn_cancel(),
                1,
            );
            if let Some(line) = crate::dialog_keys::line(&hints) {
                widgets::detail(ui, &line);
            }
        }
        for key in ["name", "path", "allow", "order"] {
            if let Some(e) = cx.error(&format!("{row}.{key}")) {
                widgets::error_line(ui, &e.clone());
            }
        }
    });
}

/// What the card of a file shows besides its state, from what the head of its block in the lists says (so both
/// places tell the same).
#[derive(Debug, PartialEq, Eq)]
struct Marks {
    /// "Allow changes" is on, but the file is write-protected for the user.
    protected: bool,
    /// Entries of the file that were left out.
    skipped: usize,
}

impl Marks {
    fn of(head: &crate::connview::FileHead) -> Self {
        Self {
            protected: head.extra.access == crate::connview::FileAccess::Protected,
            skipped: head.extra.skipped,
        }
    }
}

/// The tooltip of the chip "N skipped": what was left out or ignored, and why.
fn skipped_tip(head: &crate::connview::FileHead) -> Text {
    let mut tip = t::linked::tip_skipped();
    for n in &head.extra.notes {
        tip = t::dir::join_lines(tip, n.clone());
    }
    tip
}

/// Starts the file dialog of "Durchsuchen …" (on its own thread; the page is drawn again when it is closed).
fn browse(ui: &egui::Ui) -> std::sync::mpsc::Receiver<crate::filedlg::Answer> {
    let ctx = ui.ctx().clone();
    crate::filedlg::show(
        crate::filedlg::Ask::OpenFiles {
            title: t::linked::title_link(),
        },
        move || ctx.request_repaint(),
    )
}

/// The first file of a closed dialog (`None`: still open, cancelled or failed).
fn picked(rx: &std::sync::mpsc::Receiver<crate::filedlg::Answer>) -> Option<Option<PathBuf>> {
    match rx.try_recv() {
        Ok(Ok(paths)) => Some(paths.into_iter().next()),
        Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(None),
        Err(std::sync::mpsc::TryRecvError::Empty) => None,
    }
}

fn poll_browse_path(cx: &mut Cx<'_>, state: &mut State) {
    let Some((id, rx)) = &state.browse_path else {
        return;
    };
    let Some(answer) = picked(rx) else {
        return;
    };
    let id = id.clone();
    state.browse_path = None;
    if let Some(p) = answer {
        let path = p.display().to_string();
        cx.write(&format!("linked.{id}.path"), |paths| {
            tangram_config::set_linked_file_path(paths, &id, &path)
        });
    }
}

/// The form to link a file. Returns something when it closes
///
/// `Some(note)` when it closes (`Some(Some(..))`: linked, with what to tell; `Some(None)`: cancelled).
fn link_form(ui: &mut egui::Ui, cx: &mut Cx<'_>, form: &mut LinkForm) -> Option<Option<Text>> {
    if let Some(rx) = &form.browse
        && let Some(answer) = picked(rx)
    {
        form.browse = None;
        if let Some(p) = answer {
            form.path = p.display().to_string();
        }
    }
    if !form.name_typed {
        form.name = suggested_name(&form.path);
    }
    // The file is looked at once its path stays the same (on its own thread: a network path may hang).
    let path = form.path.trim().to_owned();
    if !path.is_empty() && form.probe.as_ref().is_none_or(|(p, _)| *p != path) {
        let home = cx
            .config
            .connections
            .locations
            .as_ref()
            .map(|l| l.home.clone());
        let resolved = tangram_config::resolve_linked_path(
            &path,
            &cx.config.paths.config_dir,
            home.as_deref(),
        );
        let ctx = ui.ctx().clone();
        form.probe = Some((
            path.clone(),
            crate::linked::probe(resolved, move || ctx.request_repaint()),
        ));
    }
    if path.is_empty() {
        form.probe = None;
    }
    let mut close: Option<Option<Text>> = None;
    let mut submit = false;
    widgets::row_frame(ui, |ui| {
        ui.label_rich(widgets::item_title(&t::linked::title_link()));
        let w = widgets::WIDE_W * 1.6;
        ui.horizontal_wrapped(|ui| {
            ui.label_t(t::linked::label_path());
            let r = ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                egui::TextEdit::singleline(&mut form.path).desired_width(widgets::fit(ui, w)),
                t::linked::hint_path(),
            )));
            submit |= enter_pressed(ui, &r);
            if form.focus {
                // Opened from the connection lists: the form is in view and has the keyboard.
                r.request_focus();
                r.scroll_to_me(Some(egui::Align::Center));
                form.focus = false;
            }
            if ui
                .add_enabled(
                    form.browse.is_none(),
                    tangram_i18n_egui::button(t::linked::btn_browse()),
                )
                .clicked()
            {
                form.browse = Some(browse(ui));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label_t(t::linked::label_name());
            let before = form.name.clone();
            let r = ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                egui::TextEdit::singleline(&mut form.name).desired_width(widgets::fit(ui, w)),
                t::linked::hint_name(),
            )));
            submit |= enter_pressed(ui, &r);
            if form.name != before {
                form.name_typed = true;
            }
        });
        ui.checkbox_t(&mut form.allow_changes, t::linked::label_allow_changes())
            .on_hover_t(t::linked::hint_allow_changes());
        if let Some((_, slot)) = &form.probe {
            let result = slot.lock().ok().and_then(|g| g.clone());
            match result {
                None => widgets::detail(ui, &t::linked::probe_reading()),
                Some(r) => {
                    let (lines, problem) = probe_text(&r);
                    for l in &lines {
                        if problem {
                            widgets::warn_line(ui, l);
                        } else {
                            widgets::description(ui, l);
                        }
                    }
                }
            }
            widgets::warn_line(ui, &t::linked::probe_trust());
        }
        if let Some(e) = &form.error {
            widgets::error_line(ui, e);
        }
        ui.horizontal_wrapped(|ui| {
            let link = ui.add(crate::style::primary_button(&t::linked::btn_do_link()));
            if link.clicked() || submit {
                // The new file's card takes the place of this form: the keyboard must not stay on a button
                // that then sits there.
                link.surrender_focus();
                if form.path.trim().is_empty() {
                    form.error = Some(t::linked::err_path_empty());
                } else if form.name.trim().is_empty() {
                    form.error = Some(t::linked::err_name_empty());
                } else {
                    match tangram_config::add_linked_file(
                        &cx.config.paths,
                        &form.name,
                        &form.path,
                        form.allow_changes,
                    ) {
                        Ok(_) => {
                            cx.effects.push(super::Effect::Changed);
                            let name = Text::data(form.name.trim().to_owned());
                            let done = match form
                                .probe
                                .as_ref()
                                .and_then(|(_, slot)| slot.lock().ok().and_then(|g| g.clone()))
                            {
                                Some(Ok((ssh, rdp, _))) => t::linked::linked_found(name, rdp, ssh),
                                _ => t::linked::linked_done(name),
                            };
                            close = Some(Some(done));
                        }
                        Err(e) => form.error = Some(super::issue_text(&e)),
                    }
                }
            }
            let cancel = ui.add(tangram_i18n_egui::button(t::linked::btn_cancel()));
            if cancel.clicked() {
                cancel.surrender_focus();
                close = Some(None);
            }
        });
        if let Some(line) = crate::dialog_keys::line(&[crate::dialog_keys::KeyHint::new(
            egui::Key::Enter,
            t::linked::btn_do_link(),
        )]) {
            widgets::detail(ui, &line);
        }
    });
    close
}

/// Enter ended the editing of a field (and so was meant as "go on").
fn enter_pressed(ui: &egui::Ui, r: &egui::Response) -> bool {
    r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_follows_the_file_name() {
        assert_eq!(suggested_name(r"\\server\share\team-db.toml"), "team-db");
        assert_eq!(suggested_name("~/teams/ops.toml"), "ops");
        assert_eq!(suggested_name("\"C:\\a b\\x.y.toml\""), "x.y");
        assert_eq!(suggested_name("plain"), "plain");
        assert_eq!(suggested_name(""), "");
    }

    fn head(access: crate::connview::FileAccess, skipped: usize) -> crate::connview::FileHead {
        crate::connview::FileHead {
            count: 1,
            id: "a".into(),
            name: "A".into(),
            folded: false,
            state: None,
            problem: false,
            tip: None,
            extra: crate::connview::HeadExtra {
                access,
                skipped,
                notes: Vec::new(),
                reason: None,
            },
        }
    }

    #[test]
    fn the_card_marks_protection_and_skipped_entries() {
        use crate::connview::FileAccess as A;
        let m = Marks::of(&head(A::Protected, 2));
        assert_eq!((m.protected, m.skipped), (true, 2));
        // Read-only by choice and changeable files are not marked.
        for a in [A::ReadOnly, A::Changeable] {
            assert_eq!(
                Marks::of(&head(a, 0)),
                Marks {
                    protected: false,
                    skipped: 0
                }
            );
        }
    }

    #[test]
    fn the_probe_says_what_the_file_holds() {
        let (lines, problem) = probe_text(&Ok((2, 1, 0)));
        assert_eq!(lines.len(), 1);
        assert!(!problem);
        let (lines, _) = probe_text(&Ok((0, 0, 3)));
        assert_eq!(lines.len(), 2);
        let (_, problem) = probe_text(&Err(tangram_config::LinkedProblem::Missing));
        assert!(problem);
    }

    fn linked(id: &str, name: &str) -> tangram_config::LinkedFile {
        tangram_config::LinkedFile {
            id: id.into(),
            name: name.into(),
            path: format!("{name}.toml"),
            allow_changes: false,
            folded: false,
        }
    }

    #[test]
    fn a_note_goes_away_when_the_list_of_files_changes() {
        let mut state = State::default();
        let one = vec![linked("a", "A")];
        let two = vec![linked("a", "A"), linked("b", "B")];
        // Linking: the note is made before the new file shows up in the list.
        state.note = Some(Text::data("linked"));
        state.note_files = NoteFiles::Pending(file_list(&one));
        state.expire_note(&one);
        assert!(state.note.is_some());
        state.expire_note(&two);
        assert!(state.note.is_some());
        state.expire_note(&two);
        assert!(state.note.is_some());
        // Unlinking (or any other change of the list) removes it.
        state.expire_note(&one);
        assert!(state.note.is_none());
    }
}
