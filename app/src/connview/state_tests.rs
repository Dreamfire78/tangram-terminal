use super::*;
use crate::connview::test_support::*;
use crate::connview::{
    Background, ConfirmKind, FieldId, ImportChoice, ImportPanel, ImportSource, OPEN_ALL_ASK_ABOVE,
    RemoveMode, SessionClick, chip_text, copy_name, filter_manage, import, program_title,
    since_text, unused_tip,
};
use crate::sesslist::PanelAct;
use eframe::egui;
use tangram_i18n::Lang;
fn session(id: &str, title: &str, open: bool) -> SessionRow {
    SessionRow {
        id: id.into(),
        title: title.into(),
        since: since_text(3 * 3600),
        open,
        ended: false,
        run_as: None,
        shell: None,
    }
}

/// The sessions of a connected SSH connection are lines below it; folding hides them.
#[test]
fn sessions_are_a_tree_below_their_connection() {
    let mut fx = Fx::new("");
    fx.open[0].children = vec![session("a", "top", false), session("b", "bash", true)];
    fx.open.push(open_row(true, false));
    let cx = fx.cx();
    let mut v = open_view();
    assert_eq!(
        v.items(&cx),
        vec![
            OpenItem::Conn(0),
            OpenItem::Session(0, 0),
            OpenItem::Session(0, 1),
            OpenItem::Conn(1),
            OpenItem::Conn(2)
        ]
    );
    assert_eq!(v.len(&cx), 5);
    v.toggle_fold(&key("web", 22));
    assert_eq!(
        v.items(&cx),
        vec![OpenItem::Conn(0), OpenItem::Conn(1), OpenItem::Conn(2)]
    );
    v.toggle_fold(&key("web", 22));
    assert_eq!(v.items(&cx).len(), 5);
    // Texts: the program, "beendet" for an ended one; an open one is marked.
    let mut ended = session("c", "vim", false);
    ended.ended = true;
    assert_eq!(ended.text().de(), "vim (beendet)");
    assert_eq!(session("a", "top", false).text().de(), "top");
    assert_eq!(since_text(5).de(), "seit 5 s");
    assert_eq!(since_text(3 * 3600).de(), "seit 3 Std.");
    assert_eq!(since_text(90_000).de(), "seit 1 Tag");
    assert_eq!(since_text(400_000).de(), "seit 4 Tagen");
    assert_eq!(program_title("-bash"), "bash");
    assert_eq!(program_title("top -d 1"), "top -d 1");
    assert_eq!(program_title(""), "Shell");
}

/// A click attaches a new block to a session that is not open and jumps to one that is; keys and
/// buttons follow the selected line.
#[test]
fn clicking_a_session_attaches_or_jumps() {
    let mut fx = Fx::new("");
    fx.open[0].children = vec![session("a", "top", false), session("b", "bash", true)];
    let cx = fx.cx();
    assert_eq!(fx.open[0].children[0].click(), SessionClick::Attach);
    assert_eq!(fx.open[0].children[1].click(), SessionClick::Jump);
    assert_eq!(
        fx.open[0].children[0].click_label().de(),
        "In neuem Block öffnen"
    );
    assert_eq!(fx.open[0].children[1].click_label().de(), "Zum Block");
    let mut v = open_view();
    // Down to "top": Enter acts on it, the buttons name it, the connection's buttons stay.
    v.key(egui::Key::ArrowDown, NONE, &cx);
    assert_eq!(v.open_sel, 1);
    let b = v.buttons(&cx);
    let acts: Vec<BtnAct> = b.iter().map(|b| b.act).collect();
    assert_eq!(
        acts,
        vec![
            BtnAct::SessionOpen,
            BtnAct::SessionEnd,
            BtnAct::Disconnect,
            BtnAct::DisconnectAll
        ]
    );
    assert_eq!(b[0].label.de(), "In neuem Block öffnen");
    assert_eq!(
        v.key(egui::Key::Enter, NONE, &cx),
        Some(ConnCmd::SessionOpen {
            name: "web".into(),
            key: key("web", 22),
            id: "a".into()
        })
    );
    // The open one: "Zum Block".
    v.key(egui::Key::ArrowDown, NONE, &cx);
    assert_eq!(v.buttons(&cx)[0].label.de(), "Zum Block");
    // "Beenden" asks first; "Abbrechen" is the default; "Beenden" gives the command.
    assert_eq!(v.activate(BtnAct::SessionEnd, &cx), None);
    let c = v.confirm.clone().unwrap();
    assert!(
        c.text.de().contains("bash") && c.text.de().contains("web"),
        "{}",
        c.text.de()
    );
    assert_eq!(c.cursor, 1);
    assert_eq!(
        v.confirm_answer(true),
        Some(ConnCmd::SessionEnd {
            name: "web".into(),
            key: key("web", 22),
            id: "b".into()
        })
    );
    // Delete on a session ends it (asks), not the connection.
    v.key(egui::Key::Delete, NONE, &cx);
    assert!(matches!(
        v.confirm.as_ref().map(|c| &c.kind),
        Some(ConfirmKind::EndSession { .. })
    ));
}

/// When sessions come and go the selection stays on what it was on.
#[test]
fn the_selection_follows_its_line() {
    let mut fx = Fx::new("");
    fx.open[0].children = vec![session("a", "top", false), session("b", "bash", false)];
    let mut v = open_view();
    {
        let cx = fx.cx();
        v.clamp(&cx);
        v.key(egui::Key::ArrowDown, NONE, &cx);
        v.key(egui::Key::ArrowDown, NONE, &cx);
        assert_eq!(v.selected_session(&cx).unwrap().1.id, "b");
    }
    // "a" ended and went: "b" moves up and stays selected.
    fx.open[0].children.remove(0);
    {
        let cx = fx.cx();
        v.clamp(&cx);
        assert_eq!(v.open_sel, 1);
        assert_eq!(v.selected_session(&cx).unwrap().1.id, "b");
    }
    // "b" is gone: the selection goes to its connection (not to the next connection).
    fx.open[0].children.clear();
    let cx = fx.cx();
    v.clamp(&cx);
    assert_eq!(v.open_sel, 0);
    assert!(v.selected_session(&cx).is_none());
    assert_eq!(v.selected_open(&cx).unwrap().title, "web");
}

/// The helper is only removed while no session runs: with sessions the question names them and offers to
/// end them all first; without, it removes (asking the target again); unknown says so.
#[test]
fn the_removal_question_names_the_sessions() {
    let k = key("web", 22);
    let c = Confirm::remove_helper(
        "web",
        &k,
        "~/.tangram",
        Some(&["top".into(), "bash".into()]),
    );
    assert!(
        c.text.de().contains("2 dauerhafte Sitzungen") && c.text.de().contains("top, bash"),
        "{}",
        c.text.de()
    );
    assert!(
        c.text.de().contains("nur entfernen, wenn keine mehr läuft")
            && c.text.de().contains("~/.tangram"),
        "{}",
        c.text.de()
    );
    assert_eq!(c.ok_label.de(), "Alle beenden und entfernen");
    assert_eq!(c.cursor, 1, "Abbrechen is the default");
    let one = Confirm::remove_helper("web", &k, "~/.tangram", Some(&["top".into()]));
    assert!(
        one.text
            .de()
            .contains("läuft noch eine dauerhafte Sitzung (top)"),
        "{}",
        one.text.de()
    );
    let none = Confirm::remove_helper("web", &k, "~/.tangram", Some(&[]));
    assert!(
        none.text.de().contains("laufen dort nicht") && none.text.de().contains("wieder"),
        "{}",
        none.text.de()
    );
    assert_eq!(none.ok_label.de(), "Entfernen");
    let unknown = Confirm::remove_helper("web", &k, "~/.tangram", None);
    assert!(
        unknown.text.de().contains("nicht feststellen"),
        "{}",
        unknown.text.de()
    );
    for (confirm, mode) in [
        (c, RemoveMode::EndAll),
        (none, RemoveMode::IfIdle),
        (unknown, RemoveMode::Force),
    ] {
        let mut v = ConnView {
            confirm: Some(confirm),
            ..ConnView::default()
        };
        assert_eq!(
            v.confirm_answer(true),
            Some(ConnCmd::RemoveHelperNow {
                name: "web".into(),
                key: k.clone(),
                mode
            })
        );
    }
}

/// The list of sessions takes the keys while it is shown; "Beenden" and "Alle beenden" ask first, Esc
/// closes it.
#[test]
fn the_list_of_sessions_asks_before_ending() {
    use crate::sesslist::{PanelRow, SessionsPanel};
    let k = key("web", 22);
    let row = |id: &str| PanelRow {
        row: SessionRow {
            id: id.into(),
            title: "top".into(),
            since: since_text(5),
            open: false,
            ended: false,
            run_as: None,
            shell: None,
        },
        started: Text::data("x"),
        attached: false,
    };
    let mut p = SessionsPanel::new("web".into(), k.clone(), Vec::new());
    p.rows = vec![row("a"), row("b")];
    let mut v = ConnView {
        sessions: Some(p),
        ..ConnView::default()
    };
    assert!(v.is_modal());
    let fx = Fx::new("");
    let cx = fx.cx();
    assert_eq!(v.key(egui::Key::Delete, egui::Modifiers::NONE, &cx), None);
    assert!(matches!(
        v.confirm.as_ref().map(|c| &c.kind),
        Some(ConfirmKind::EndSession { id, .. }) if id == "a"
    ));
    // The question has the keys: Esc cancels it, the list stays.
    assert_eq!(v.key(egui::Key::Escape, egui::Modifiers::NONE, &cx), None);
    assert!(v.confirm.is_none() && v.sessions.is_some());
    assert_eq!(v.panel_act(PanelAct::EndAll), None);
    let c = v.confirm.clone().unwrap();
    assert!(c.text.de().contains("Alle 2 dauerhaften Sitzungen auf web"));
    assert_eq!(
        v.confirm_answer(true),
        Some(ConnCmd::EndAllNow {
            name: "web".into(),
            key: k.clone()
        })
    );
    assert_eq!(v.key(egui::Key::Escape, egui::Modifiers::NONE, &cx), None);
    assert!(v.sessions.is_none() && !v.is_modal());
}

/// The choice of a tab (detached block) takes the keys; Enter gives the command for the chosen tab,
/// Esc closes it; typed text does not reach the search below it.
#[test]
fn the_choice_of_a_tab_takes_the_keys() {
    use crate::tabchoice::{OpenWhat, TabChoice, TabDest};
    use tangram_layout::{TabId, WindowId};
    let fx = Fx::new("");
    let cx = fx.cx();
    let dest = |t: u64, active: bool| TabDest {
        window: WindowId(1),
        tab: Some(TabId(t)),
        window_tab: Some("Tab 1".into()),
        window_number: None,
        tab_label: format!("Tab {t}"),
        active,
    };
    let what = OpenWhat::Target(Target::Wsl("Debian".into()));
    let mut v = ConnView {
        section: Section::Manage,
        tab_choice: Some(TabChoice::new(
            what.clone(),
            vec![dest(1, true), dest(2, false)],
        )),
        ..ConnView::default()
    };
    assert!(v.is_modal());
    v.text("x");
    assert!(v.search.is_empty());
    assert_eq!(v.key(egui::Key::ArrowDown, NONE, &cx), None);
    assert_eq!(
        v.key(egui::Key::Enter, NONE, &cx),
        Some(ConnCmd::OpenIn {
            what: what.clone(),
            dest: dest(2, false)
        })
    );
    assert!(v.tab_choice.is_none());
    v.tab_choice = Some(TabChoice::new(what, vec![dest(1, true)]));
    assert_eq!(v.key(egui::Key::Escape, NONE, &cx), None);
    assert!(v.tab_choice.is_none() && !v.is_modal());
}

#[test]
fn background_work_of_a_connection_without_blocks_can_be_cancelled() {
    let mut fx = Fx::new("");
    let mut v = open_view();
    let acts = |v: &ConnView, fx: &Fx| -> Vec<BtnAct> {
        v.buttons(&fx.cx()).iter().map(|b| b.act).collect()
    };
    // With a block the work is not "in the background": no extra button.
    fx.open[0].background.transfers = 2;
    assert!(!fx.open[0].in_background());
    assert!(!acts(&v, &fx).contains(&BtnAct::CancelBackground));
    assert_eq!(v.activate(BtnAct::CancelBackground, &fx.cx()), None);
    // The last block closed: the connection stays for its transfers, which can be cancelled here.
    fx.open[0].blocks = 0;
    assert!(fx.open[0].in_background());
    assert_eq!(
        acts(&v, &fx),
        vec![
            BtnAct::OpenBlock,
            BtnAct::Reconnect,
            BtnAct::CancelBackground,
            BtnAct::Disconnect,
            BtnAct::DisconnectAll
        ]
    );
    let b = v.buttons(&fx.cx());
    assert_eq!(b[2].label.de(), "2 Übertragungen abbrechen");
    assert_eq!(b[2].label.en(), "Cancel 2 transfers");
    assert_eq!(
        v.activate(BtnAct::CancelBackground, &fx.cx()),
        Some(ConnCmd::CancelBackground(key("web", 22)))
    );
    // Only the helper being installed.
    // Cancelled already: shown until they removed their files, the button is off.
    fx.open[0].background.cancelled = true;
    assert!(!v.buttons(&fx.cx())[2].enabled);
    fx.open[0].background = Background {
        transfers: 0,
        installing: true,
        cancelled: false,
    };
    assert!(v.buttons(&fx.cx())[2].enabled);
    assert_eq!(v.buttons(&fx.cx())[2].label.de(), "Installation abbrechen");
    // Nothing left: closes as usual, no button.
    fx.open[0].background = Background::default();
    assert!(!acts(&v, &fx).contains(&BtnAct::CancelBackground));
}

#[test]
fn open_section_keys() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = open_view();
    // Enter opens the selected connection in a new block.
    assert!(matches!(
        v.key(egui::Key::Enter, NONE, &cx),
        Some(ConnCmd::OpenBlock(Target::Ssh { .. }))
    ));
    v.key(egui::Key::ArrowDown, NONE, &cx);
    assert_eq!(v.open_sel, 1);
    v.key(egui::Key::ArrowDown, NONE, &cx);
    assert_eq!(v.open_sel, 1, "stops at the end");
    // The second one is not live: "Trennen" is off, Tab skips it.
    let b = v.buttons(&cx);
    assert!(!b[2].enabled);
    assert!(b[3].enabled, "Alle trennen: one connection is live");
    v.key(egui::Key::Tab, NONE, &cx);
    assert_eq!(v.focus, Focus::Buttons(0));
    v.key(egui::Key::Tab, NONE, &cx);
    assert_eq!(v.focus, Focus::Buttons(1));
    v.key(egui::Key::Tab, NONE, &cx);
    assert_eq!(v.focus, Focus::Buttons(3));
    assert_eq!(
        v.key(egui::Key::Enter, NONE, &cx),
        Some(ConnCmd::DisconnectAll)
    );
    v.key(egui::Key::Tab, NONE, &cx);
    assert_eq!(v.focus, Focus::List);
    v.key(egui::Key::Tab, egui::Modifiers::SHIFT, &cx);
    assert_eq!(v.focus, Focus::Buttons(3));
    assert_eq!(v.key(egui::Key::Escape, NONE, &cx), None);
    assert_eq!(v.focus, Focus::List);
    // Left switches to "Verwalten" (the first tab) and asks for the WSL list.
    assert_eq!(
        v.key(egui::Key::ArrowLeft, NONE, &cx),
        Some(ConnCmd::RefreshWsl)
    );
    assert_eq!(v.section, Section::Manage);
    // Right is "Offen" again.
    assert_eq!(v.key(egui::Key::ArrowRight, NONE, &cx), None);
    assert_eq!(v.section, Section::Open);
}

/// The arrows walk through Verwalten, Offen and Geheimnisse; without the tab they stop at Offen.
#[test]
fn arrows_reach_the_secrets_tab() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = ConnView::default();
    v.key(egui::Key::ArrowRight, NONE, &cx);
    v.key(egui::Key::ArrowRight, NONE, &cx);
    assert_eq!(v.section, Section::Secrets);
    v.key(egui::Key::ArrowRight, NONE, &cx);
    assert_eq!(v.section, Section::Secrets);
    // In the tab only the left arrow is the view's.
    assert_eq!(v.key(egui::Key::Enter, NONE, &cx), None);
    v.key(egui::Key::ArrowLeft, NONE, &cx);
    assert_eq!(v.section, Section::Open);
    let mut w = ConnView {
        no_secrets_tab: true,
        ..ConnView::default()
    };
    w.key(egui::Key::ArrowRight, NONE, &cx);
    w.key(egui::Key::ArrowRight, NONE, &cx);
    assert_eq!(w.section, Section::Open);
}

#[test]
fn import_opens_the_dialog_and_the_preview_takes_the_keys() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = ConnView::default();
    assert!(v.buttons(&cx).iter().any(|b| b.act == BtnAct::Import));
    assert_eq!(v.activate(BtnAct::Import, &cx), None);
    assert!(matches!(v.import, Some(ImportState::Start)) && v.is_modal());
    // While the dialog is open, keys do nothing.
    assert_eq!(v.key(egui::Key::Enter, NONE, &cx), None);
    let file = tangram_config::mobaxterm::parse("[Bookmarks]\nnew-one=#1#0%n.example.test\n", "C");
    let items = tangram_config::mobaxterm::plan(&file, &[], &|_| {
        tangram_config::mobaxterm::KeyState::Present
    });
    v.import = Some(ImportState::Ready(ImportPanel::new("f".into(), items)));
    v.text("x");
    assert!(
        v.search.is_empty(),
        "typing does not search under the preview"
    );
    match v.key(egui::Key::Enter, NONE, &cx) {
        Some(ConnCmd::ImportApply(e)) => assert_eq!(e.len(), 1),
        other => panic!("{other:?}"),
    }
    // Esc cancels and writes nothing.
    assert_eq!(v.key(egui::Key::Escape, NONE, &cx), None);
    assert!(v.import.is_none() && !v.is_modal());
}

#[test]
fn import_asks_where_from_only_if_putty_is_there() {
    let fx = Fx::new("");
    let cx = fx.cx();
    // Nothing found: the file dialog at once.
    let mut v = ConnView {
        import: Some(ImportState::Probing(import::ProbeRx::ready(
            import::Probed::default(),
        ))),
        ..ConnView::default()
    };
    v.poll_import(cx.connections);
    assert!(matches!(v.import, Some(ImportState::PickFile)));
    // PuTTY there: the choice; Down, Enter: the preview of PuTTY.
    let raws = [tangram_config::putty::PuttyRaw {
        name: "p".into(),
        values: [("HostName".to_owned(), "p.example.test".to_owned())].into(),
    }];
    let probed = import::Probed {
        sessions: tangram_config::putty::ForeignSessions {
            putty: tangram_config::putty::putty_list(&raws),
            putty_found: true,
            ..Default::default()
        },
        ..Default::default()
    };
    v.import = Some(ImportState::Probing(import::ProbeRx::ready(probed)));
    v.poll_import(cx.connections);
    assert!(v.import_choice().is_some() && v.is_modal());
    assert_eq!(v.key(egui::Key::ArrowDown, NONE, &cx), None);
    assert_eq!(v.key(egui::Key::Enter, NONE, &cx), None);
    let p = v.import_panel().expect("preview");
    assert_eq!(p.source, ImportSource::Putty);
    assert_eq!(p.items.len(), 1);
    // The first line opens the file dialog.
    v.import = Some(ImportState::Choose(ImportChoice::new(
        import::Probed::default(),
    )));
    v.key(egui::Key::Enter, NONE, &cx);
    assert!(matches!(v.import, Some(ImportState::PickFile)));
}

#[test]
fn manage_section_keys() {
    let mut v = ConnView::default();
    v.set_section(Section::Manage);
    // Typing searches; the first match is selected.
    v.text("bui");
    assert_eq!(v.search, "bui");
    let fx = Fx::new(&v.search);
    let cx = fx.cx();
    assert_eq!(v.selected_manage(&cx).unwrap().entry.name, "build");
    // With the keyboard on the buttons (the search field does not have it), Delete works on the selection.
    v.focus = Focus::Buttons(0);
    // Own: "Löschen" asks first, "Abbrechen" is the default.
    assert_eq!(v.key(egui::Key::Delete, NONE, &cx), None);
    let c = v.confirm.as_ref().unwrap();
    assert_eq!(c.kind, ConfirmKind::Delete("build".into()));
    assert_eq!(c.cursor, 1);
    assert_eq!(v.key(egui::Key::Enter, NONE, &cx), None, "Enter cancels");
    assert!(v.confirm.is_none());
    v.key(egui::Key::Delete, NONE, &cx);
    v.key(egui::Key::Tab, NONE, &cx);
    assert_eq!(
        v.key(egui::Key::Enter, NONE, &cx),
        Some(ConnCmd::Delete("build".into()))
    );

    // ssh_config host: deleting is off, editing opens the form.
    v.search.clear();
    let fx = Fx::new("web");
    let cx = fx.cx();
    v.manage_sel = 0;
    let b = v.buttons(&cx);
    assert!(!b[2].enabled, "no delete");
    assert!(b[1].enabled, "edit");
    assert_eq!(v.activate(BtnAct::Edit, &cx), None);
    assert!(v.form.as_ref().unwrap().name_locked());
    // Esc leaves the form.
    v.key(egui::Key::Escape, NONE, &cx);
    assert!(v.form.is_none());

    // db: ssh_config + own: "Abweichungen entfernen".
    let fx = Fx::new("db");
    let cx = fx.cx();
    let b = v.buttons(&cx);
    assert_eq!(b[2].act, BtnAct::RemoveOverrides);
    assert!(b[2].enabled);
    assert_eq!(v.activate(BtnAct::RemoveOverrides, &cx), None);
    assert_eq!(
        v.confirm_answer(true),
        Some(ConnCmd::RemoveOverrides("db".into()))
    );

    // RDP: "Verbinden" opens an RDP block, Enter too.
    let fx = Fx::new("pc01");
    let cx = fx.cx();
    let b = v.buttons(&cx);
    assert_eq!(b[0].act, BtnAct::Connect);
    assert!(b[0].enabled, "Verbinden");
    assert!(b[1].enabled, "Bearbeiten (RDP)");
    assert_eq!(
        v.activate(BtnAct::Connect, &cx),
        Some(ConnCmd::OpenBlock(Target::Rdp("pc01".into())))
    );
    assert_eq!(
        v.key(egui::Key::Enter, NONE, &cx),
        Some(ConnCmd::OpenBlock(Target::Rdp("pc01".into())))
    );
}

/// The fixture with tags: web has two, db one, build one, the others none.
fn tagged(search: &str) -> Fx {
    let mut fx = Fx::new("");
    for it in &mut fx.it {
        it.entry.tags = match it.entry.name.as_str() {
            "web" => vec!["kundeA".into(), "prod".into()],
            "db" => vec!["Prod".into()],
            "build" => vec!["kundeA".into()],
            _ => Vec::new(),
        };
    }
    fx.vis = filter_manage(&fx.it, search);
    fx
}

fn select_tag(v: &mut ConnView, cx: &ListCtx, tag: &str) {
    let at = v
        .manage_rows(cx)
        .iter()
        .position(|r| matches!(r, MRow::Tag { name, .. } if name == tag))
        .unwrap();
    v.manage_sel = at;
}

#[test]
fn a_tag_row_opens_all_with_it_and_asks_for_a_big_tag() {
    let fx = tagged("");
    let cx = fx.cx();
    let mut v = ConnView::default();
    v.set_section(Section::Manage);
    select_tag(&mut v, &cx, "kundeA");
    let acts: Vec<BtnAct> = v.buttons(&cx).iter().map(|b| b.act).collect();
    assert!(acts.contains(&BtnAct::OpenAll) && acts.contains(&BtnAct::ToggleTag));
    assert!(
        v.buttons(&cx)
            .iter()
            .all(|b| b.act != BtnAct::Delete || !b.enabled),
        "a tag is removed by clearing it from the connections"
    );
    match v.activate(BtnAct::OpenAll, &cx) {
        Some(ConnCmd::OpenAll { targets }) => {
            let names: Vec<String> = targets
                .iter()
                .map(|t| match t {
                    Target::Ssh { name, .. } => name.clone(),
                    other => format!("{other:?}"),
                })
                .collect();
            assert_eq!(names, vec!["web", "build"], "list order");
        }
        other => panic!("{other:?}"),
    }
    // More than the threshold: a question with the number first.
    let many: Vec<Target> = (0..=OPEN_ALL_ASK_ABOVE)
        .map(|i| Target::Wsl(format!("d{i}")))
        .collect();
    v.confirm = Some(Confirm::open_tag("kundeA", many.clone()));
    let text = v.confirm.as_ref().unwrap().text.de();
    assert!(
        text.contains("Alle 9 Verbindungen") && text.contains("„kundeA“"),
        "{text}"
    );
    assert!(v.confirm_answer(false).is_none());
    v.confirm = Some(Confirm::open_tag("kundeA", many.clone()));
    assert_eq!(
        v.confirm_answer(true),
        Some(ConnCmd::OpenAll { targets: many })
    );
}

#[test]
fn enter_folds_a_tag_and_the_search_finds_tags() {
    let fx = tagged("");
    let cx = fx.cx();
    let mut v = ConnView::default();
    v.set_section(Section::Manage);
    let before = v.len(&cx);
    select_tag(&mut v, &cx, "prod");
    assert!(v.key(egui::Key::Enter, NONE, &cx).is_none());
    assert!(v.folded_tags.contains("prod"));
    assert_eq!(v.len(&cx), before - 2, "web and db are hidden in prod");
    v.key(egui::Key::Enter, NONE, &cx);
    assert_eq!(v.len(&cx), before);
    // `#pr` finds the connections with such a tag and opens folded sections.
    let found = tagged("#pr");
    let names: Vec<&str> = found
        .vis
        .iter()
        .map(|&i| found.it[i].entry.name.as_str())
        .collect();
    assert_eq!(names, vec!["web", "db"]);
    v.folded_tags.insert("prod".into());
    v.search = "#pr".into();
    let cx = found.cx();
    assert_eq!(v.manage_rows(&cx).len(), 3, "one section, two connections");
    // Two tags are an OR.
    let both = tagged("#prod #kundea");
    assert_eq!(both.vis.len(), 3);
}

#[test]
fn the_tags_go_through_the_forms_and_old_entries_have_none() {
    let fx = tagged("");
    let cx = fx.cx();
    let mut v = ConnView::default();
    v.set_section(Section::Manage);
    // SSH form: split on save, suggestions offered while typing.
    let mut f = EditForm::new_entry().with_tags(cx.tags());
    set(&mut f, FieldId::Name, "srv");
    let g = f.fields.iter_mut().find(|x| x.id == FieldId::Tags).unwrap();
    g.value = " kundeA, #prod  Test ".into();
    assert_eq!(
        f.validate(&vctx()).unwrap().tags,
        vec!["kundeA".to_owned(), "prod".into(), "Test".into()]
    );
    f.fields
        .iter_mut()
        .find(|x| x.id == FieldId::Tags)
        .unwrap()
        .value = "kundeA pr".into();
    assert_eq!(f.tag_suggestions(), vec!["prod".to_owned()]);
    // After a finished word the next one is offered: all tags not in the field yet.
    set(&mut f, FieldId::Tags, "kundeA ");
    assert_eq!(f.tag_suggestions(), vec!["prod".to_owned()]);
    f.fields
        .iter_mut()
        .find(|x| x.id == FieldId::Tags)
        .unwrap()
        .value = "  ".into();
    assert!(f.validate(&vctx()).unwrap().tags.is_empty());
    // An entry of the file shows its tags in the field; one without tags an empty field.
    let mut c = fx.c.clone();
    c.own
        .ssh
        .iter_mut()
        .find(|e| e.name == "build")
        .unwrap()
        .tags = vec!["kundeA".into(), "prod".into()];
    let build = fx.it.iter().find(|i| i.entry.name == "build").unwrap();
    assert_eq!(
        EditForm::edit(&build.entry, &c).value(FieldId::Tags),
        "kundeA prod"
    );
    assert_eq!(EditForm::edit(&build.entry, &fx.c).value(FieldId::Tags), "");
    // WSL: only the tags.
    let wsl = fx.it.iter().find(|i| i.entry.name == "Ubuntu").unwrap();
    let mut form = EditForm::edit_wsl(&wsl.entry, None);
    assert!(form.name_locked());
    form.fields[1].value = "kundeB,dev".into();
    v.form = Some(form);
    assert_eq!(
        v.save_form(&cx),
        Some(ConnCmd::SaveWsl {
            name: "Ubuntu".into(),
            tags: vec!["kundeB".into(), "dev".into()],
            open_in_tab: None
        })
    );
}

#[test]
fn saving_goes_through_the_form() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = ConnView::default();
    v.set_section(Section::Manage);
    assert_eq!(v.activate(BtnAct::New, &cx), None);
    v.text("srv");
    // 18 fields (12 + the tags + the two helper settings + the two durable settings + where blocks open).
    for _ in 0..17 {
        v.key(egui::Key::Enter, NONE, &cx);
    }
    // Enter on the last field saves.
    match v.key(egui::Key::Enter, NONE, &cx) {
        Some(ConnCmd::Save {
            entry,
            original,
            remove,
        }) => {
            assert_eq!(entry.name, "srv");
            assert_eq!(original, None);
            assert!(!remove);
        }
        other => panic!("{other:?}"),
    }
    assert!(v.form.is_some(), "stays open until the write worked");
}

#[test]
fn spreading_the_connections_onto_tabs_is_offered_when_the_window_has_blocks() {
    let fx = Fx::new("");
    let mut cx = fx.cx();
    let mut v = open_view();
    let acts = |v: &ConnView, cx: &ListCtx| -> Vec<BtnAct> {
        v.buttons(cx).iter().map(|b| b.act).collect()
    };
    assert!(!acts(&v, &cx).contains(&BtnAct::Spread));
    cx.spread = true;
    let a = acts(&v, &cx);
    assert_eq!(a.last(), Some(&BtnAct::Spread));
    let b = v.buttons(&cx);
    let spread = b.iter().find(|b| b.act == BtnAct::Spread).unwrap();
    assert!(spread.enabled && !spread.danger);
    assert_eq!(spread.label.de(), "Verbindungen auf Tabs verteilen");
    assert_eq!(v.activate(BtnAct::Spread, &cx), Some(ConnCmd::Spread));
    // Also below a selected session of the tree.
    v.key(egui::Key::ArrowDown, NONE, &cx);
    assert_eq!(acts(&v, &cx).last(), Some(&BtnAct::Spread));
}

fn rows_of(v: &ConnView, cx: &ListCtx) -> Vec<String> {
    v.manage_rows(cx)
        .iter()
        .map(|r| match r {
            MRow::Tag { name, .. } => format!("#{name}"),
            MRow::Entry { idx, .. } => cx.manage[*idx].entry.id.clone(),
            MRow::File { id, .. } => format!("@{id}"),
        })
        .collect()
}

#[test]
fn a_new_block_starts_on_manage_and_open_is_the_second_tab() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let mut v = ConnView::default();
    assert_eq!(v.section, Section::Manage);
    // Left to right: Verwalten, Offen, Geheimnisse.
    v.key(egui::Key::ArrowRight, NONE, &cx);
    assert_eq!(v.section, Section::Open);
    v.key(egui::Key::ArrowRight, NONE, &cx);
    assert_eq!(v.section, Section::Secrets);
    v.key(egui::Key::ArrowLeft, NONE, &cx);
    v.key(egui::Key::ArrowLeft, NONE, &cx);
    assert_eq!(v.section, Section::Manage);
}

#[test]
fn the_empty_list_of_open_connections_offers_one_next_step() {
    let mut fx = Fx::new("");
    fx.open.clear();
    let mut cx = fx.cx();
    cx.spread = true;
    let mut v = ConnView {
        section: Section::Open,
        ..ConnView::default()
    };
    let b = v.buttons(&cx);
    assert_eq!(b.len(), 1, "no disabled buttons, no spreading");
    assert_eq!(b[0].act, BtnAct::GoManage);
    assert!(b[0].enabled);
    assert_eq!(b[0].label.de(), "Verbindung öffnen …");
    assert_eq!(b[0].label.en(), "Open a connection …");
    // The button and Enter lead to the list of connections.
    assert_eq!(
        v.key(egui::Key::Enter, NONE, &cx),
        Some(ConnCmd::RefreshWsl)
    );
    assert_eq!(v.section, Section::Manage);
}

#[test]
fn the_flat_list_shows_every_connection_once() {
    let mut fx = tagged("");
    let mut v = ConnView::default();
    let grouped = rows_of(&v, &fx.cx());
    assert_eq!(
        grouped.iter().filter(|r| *r == "web").count(),
        2,
        "{grouped:?}"
    );
    fx.flat = true;
    let flat = rows_of(&v, &fx.cx());
    assert!(flat.iter().all(|r| !r.starts_with('#')), "{flat:?}");
    let mut sorted = flat.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), flat.len(), "once each: {flat:?}");
    assert_eq!(flat.len(), fx.it.len());
    // A tag filter still narrows it.
    fx.vis = filter_manage(&fx.it, "#kundea");
    v.search = "#kundea".into();
    assert_eq!(rows_of(&v, &fx.cx()), ["web", "build"]);
}

#[test]
fn the_switch_keeps_the_selected_connection_and_remembers_the_choice() {
    let fx = tagged("");
    let cx = fx.cx();
    let mut v = ConnView::default();
    let at = rows_of(&v, &cx).iter().rposition(|r| r == "web").unwrap();
    v.manage_sel = at;
    assert_eq!(v.set_flat(true, &cx), Some(ConnCmd::SetFlat(true)));
    assert!(v.flat(&cx), "at once, before the setting is written");
    assert_eq!(rows_of(&v, &cx)[v.manage_sel], "web");
    // Nothing to do when it is the view already.
    assert_eq!(v.set_flat(true, &cx), None);
    // The setting catches up: the view follows the setting from then on.
    let mut fx2 = tagged("");
    fx2.flat = true;
    v.clamp(&fx2.cx());
    assert_eq!(v.flat_local, None);
    assert_eq!(v.set_flat(false, &fx2.cx()), Some(ConnCmd::SetFlat(false)));
    assert!(!v.flat(&fx2.cx()));
    assert_eq!(rows_of(&v, &fx2.cx())[v.manage_sel], "web");
}

#[test]
fn a_saved_connection_is_selected_and_shown() {
    let fx = tagged("pc01");
    let cx = fx.cx();
    let mut v = ConnView::default();
    // Hidden by a fold and by a search: both give way.
    v.toggle_tag("kundeA", None);
    v.toggle_tag("prod", None);
    v.search = "pc01".into();
    v.select_after_save("web");
    v.clamp(&cx);
    assert!(v.search.is_empty(), "the search hid it");
    assert!(
        v.select_pending.is_some(),
        "waits for the list without the search"
    );
    let fx = tagged("");
    v.clamp(&fx.cx());
    assert_eq!(v.select_pending, None);
    assert_eq!(rows_of(&v, &fx.cx())[v.manage_sel], "web");
    assert!(v.reveal, "scrolls into view");
    assert_eq!(
        v.selected_manage(&fx.cx()).map(|i| i.entry.id.as_str()),
        Some("web")
    );
    // A name the list does not have is given up after a few frames.
    v.select_after_save("gone");
    for _ in 0..6 {
        v.clamp(&fx.cx());
    }
    assert_eq!(v.select_pending, None);
}

#[test]
fn the_menu_of_a_row_starts_with_the_usual_commands() {
    let fx = Fx::new("");
    let item = |n: &str| fx.it.iter().find(|i| i.entry.name == n).unwrap();
    use BtnAct::*;
    // Own: all of them; Delete is the last of the group.
    assert_eq!(
        item("build").menu_acts(),
        [Connect, ConnectNewTab, Edit, Duplicate, Delete]
    );
    // From ~/.ssh/config: no duplicate, no delete; with overrides they can be removed.
    assert_eq!(item("web").menu_acts(), [Connect, ConnectNewTab, Edit]);
    // WSL and local shells: connect, WSL can be edited (tags).
    assert_eq!(item("Ubuntu").menu_acts(), [Connect, ConnectNewTab, Edit]);
    let local = fx.it.iter().find(|i| i.entry.kind == ConnectionKind::Local);
    if let Some(l) = local {
        assert_eq!(l.menu_acts(), [Connect, ConnectNewTab]);
    }
    let mut with_pw = item("pc01").clone();
    with_pw.remembered = true;
    assert_eq!(
        with_pw.menu_acts(),
        [
            Connect,
            ConnectNewTab,
            Edit,
            Duplicate,
            Delete,
            ForgetPassword
        ]
    );
    // Every entry has a text in both languages.
    for a in with_pw.menu_acts() {
        let l = a.menu_label().unwrap();
        assert!(!l.de().is_empty() && !l.en().is_empty());
    }
    assert_eq!(Connect.menu_label().unwrap().de(), "Verbinden");
    assert_eq!(
        ConnectNewTab.menu_label().unwrap().de(),
        "In neuem Tab verbinden"
    );
    assert_eq!(Delete.menu_label().unwrap().en(), "Delete …");
    // A connection from the list opens in its own tab.
    let mut v = ConnView::default();
    let cx = fx.cx();
    v.manage_sel = rows_of(&v, &cx).iter().position(|r| r == "build").unwrap();
    assert_eq!(
        v.activate(ConnectNewTab, &cx),
        Some(ConnCmd::OpenNewTab(Target::Ssh {
            name: "build".into(),
            key: None
        }))
    );
}

#[test]
fn duplicating_opens_a_new_form_with_a_free_name() {
    tangram_i18n::with_language(Lang::En, || {
        let fx = Fx::new("");
        let cx = fx.cx();
        let mut v = ConnView::default();
        v.manage_sel = rows_of(&v, &cx).iter().position(|r| r == "build").unwrap();
        assert_eq!(v.activate(BtnAct::Duplicate, &cx), None);
        let f = v.form.as_mut().unwrap();
        assert_eq!(f.original, None, "a new entry, not a rename");
        assert_eq!(f.value(FieldId::Name), "build-copy");
        assert_eq!(f.value(FieldId::Host), "build.example.org");
        assert_eq!(f.value(FieldId::FontSize), "14");
        let save = f.validate(cx.validate).unwrap();
        assert_eq!(save.name, "build-copy");
        assert_eq!(save.host.as_deref(), Some("build.example.org"));
        // A taken name gets a number.
        let taken = vec!["build-copy".to_owned(), "BUILD-COPY-2".to_owned()];
        assert_eq!(copy_name("build", &taken), "build-copy-3");
        // A host of ~/.ssh/config is not copied, and neither is a local shell.
        v.form = None;
        v.manage_sel = rows_of(&v, &cx).iter().position(|r| r == "web").unwrap();
        assert_eq!(v.activate(BtnAct::Duplicate, &cx), None);
        assert!(v.form.is_none());
        // RDP: the form of a new entry with the values; nothing of the password.
        v.manage_sel = rows_of(&v, &cx).iter().position(|r| r == "pc01").unwrap();
        v.activate(BtnAct::Duplicate, &cx);
        let f = v.form.as_mut().unwrap();
        assert_eq!(f.original, None);
        assert_eq!(f.value(FieldId::Name), "pc01-copy");
        assert_eq!(f.value(FieldId::Host), "pc01.example.org");
        let r = f.validate_rdp(cx.validate).unwrap();
        assert_eq!(r.entry.name, "pc01-copy");
        assert_eq!(r.entry.domain.as_deref(), Some("FIRMA"));
        assert_eq!(r.forget_pin, None);
    });
}

/// Sessions of PuTTY and SuperPuTTY: listed with their chip, only read, taken over as an own connection.
#[test]
fn sessions_of_putty_are_listed_and_taken_over() {
    use tangram_config::putty::{PuttyRaw, putty_list};
    let raw = |n: &str, v: &[(&str, &str)]| PuttyRaw {
        name: n.into(),
        values: v.iter().map(|(k, x)| ((*k).into(), (*x).into())).collect(),
    };
    let mut fx = Fx::new("");
    let foreign = tangram_config::putty::ForeignSessions {
        putty: putty_list(&[
            raw(
                "jump",
                &[
                    ("HostName", "ops@j.example.test"),
                    ("PortNumber", "2200"),
                    ("PublicKeyFile", r"C:\Keys\j.ppk"),
                ],
            ),
            raw(
                "build",
                &[("HostName", "b2.example.test"), ("ProxyMethod", "3")],
            ),
        ]),
        ..Default::default()
    };
    fx.c.set_foreign(std::sync::Arc::new(foreign));
    fx.it = items(&fx.c);
    fx.vis = filter_manage(&fx.it, "");
    // The row of a session with a proxy says that connecting goes directly; the others say nothing.
    let build = fx.it.iter().find(|i| i.entry.id == "putty:build").unwrap();
    let lines: Vec<String> = build.unused.iter().map(|t| t.de()).collect();
    assert_eq!(
        lines,
        ["Der in PuTTY eingestellte Proxy wird nicht verwendet, die Verbindung geht direkt."]
    );
    assert!(unused_tip(&build.unused).is_some());
    let jump = fx.it.iter().find(|i| i.entry.id == "putty:jump").unwrap();
    assert!(unused_tip(&jump.unused).is_none());
    // The same in the list of "Shell oder Verbindung".
    let picked = crate::picker::with_unused_tips(
        crate::picker::items(&[], None, &[], &fx.c.entries(), &[]),
        &fx.c,
    );
    let tip = |id: &str| {
        picked
            .iter()
            .find(|i| matches!(&i.choice, crate::picker::Choice::Ssh { name, .. } if name == id))
            .and_then(|i| i.tip.clone())
    };
    assert!(tip("putty:build").is_some_and(|t| t.resolve() == build.unused[0].resolve()));
    assert!(tip("putty:jump").is_none());
    assert_eq!(jump.entry.name, "jump");
    assert_eq!(chip_text(jump.entry.source).de(), "PuTTY");
    assert_eq!(jump.detail.de(), "ops@j.example.test:2200");
    use BtnAct::*;
    assert_eq!(jump.menu_acts(), [Connect, ConnectNewTab, Adopt]);
    assert_eq!(
        Adopt.menu_label().unwrap().de(),
        "Als eigene Verbindung übernehmen"
    );
    // The search finds it by its chip.
    assert!(!filter_manage(&fx.it, "putty").is_empty());

    let mut v = ConnView::default();
    let cx = fx.cx();
    v.manage_sel = rows_of(&v, &cx)
        .iter()
        .position(|r| r == "putty:jump")
        .unwrap();
    let labels: Vec<BtnAct> = v.buttons(&cx).iter().map(|b| b.act).collect();
    assert!(labels.contains(&Adopt) && !labels.contains(&Edit));
    assert!(v.buttons(&cx).iter().any(|b| b.act == Delete && !b.enabled));
    assert_eq!(v.activate(Edit, &cx), None);
    assert!(v.form.is_none());
    v.activate(Adopt, &cx);
    let f = v.form.as_ref().unwrap();
    assert_eq!(f.value(FieldId::Name), "jump");
    assert_eq!(f.value(FieldId::Host), "j.example.test");
    assert_eq!(f.value(FieldId::User), "ops");
    assert_eq!(f.value(FieldId::Port), "2200");
    assert_eq!(f.value(FieldId::Identity), r"C:\Keys\j.ppk");
    assert_eq!(f.title.de(), "Neue Verbindung aus „jump“");
    match v.save_form(&cx) {
        Some(ConnCmd::Save {
            entry,
            original,
            remove,
        }) => {
            assert_eq!(
                (entry.name.as_str(), original, remove),
                ("jump", None, false)
            );
            assert_eq!(entry.host.as_deref(), Some("j.example.test"));
        }
        other => panic!("{other:?}"),
    }
    // A name in use gets a free one.
    let mut v = ConnView::default();
    v.manage_sel = rows_of(&v, &cx)
        .iter()
        .position(|r| r == "putty:build")
        .unwrap();
    v.activate(Adopt, &cx);
    assert_ne!(v.form.as_ref().unwrap().value(FieldId::Name), "build");
}

/// A selection of several in "Verwalten" stays while "Offen" is shown, but Enter, Delete and Esc act there
/// as without it; back in "Verwalten" it is still there.
#[test]
fn keys_in_open_ignore_the_selection_of_manage() {
    let fx = Fx::new("");
    let cx = fx.cx();
    let run = |picked: bool| {
        let mut v = ConnView::default();
        v.set_section(Section::Manage);
        if picked {
            let rows = rows_of(&v, &cx);
            let at = |id: &str| rows.iter().position(|r| r == id).unwrap();
            v.click_manage(at("build"), false, false, &cx);
            v.click_manage(at("db"), true, false, &cx);
            assert!(v.is_multi());
        }
        v.set_section(Section::Open);
        let mut seen = Vec::new();
        for key in [egui::Key::Enter, egui::Key::Delete, egui::Key::Escape] {
            v.open_sel = 0;
            let cmd = v.key(key, NONE, &cx);
            seen.push((format!("{cmd:?}"), v.confirm.is_some()));
            v.confirm = None;
        }
        (seen, v)
    };
    let (plain, _) = run(false);
    let (with, mut v) = run(true);
    assert_eq!(with, plain);
    assert!(plain.iter().any(|(cmd, ask)| cmd != "None" || *ask));
    v.set_section(Section::Manage);
    assert!(v.is_multi(), "the selection is kept for Verwalten");
}

/// "Connect and show" comes with a last known state, after the buttons that are always there.
#[test]
fn connect_and_show_appears_with_a_last_state() {
    let mut fx = Fx::new("");
    let at = std::time::UNIX_EPOCH;
    let last = crate::sesslast::LastSessions {
        seen: at,
        running: 1,
        ended: 0,
        until: None,
        expired: false,
        shells: Vec::new(),
    };
    let mut view = ConnView {
        section: Section::Open,
        ..ConnView::default()
    };
    view.open_sel = 1;
    fx.open[1].link = crate::connview::Link::Down;
    let acts = |view: &ConnView, fx: &Fx| -> Vec<BtnAct> {
        view.buttons(&fx.cx()).iter().map(|b| b.act).collect()
    };
    let before = acts(&view, &fx);
    assert!(!before.contains(&BtnAct::ConnectShow));
    let name = fx.open[1].title.clone();
    fx.last.insert(crate::sesslast::name_key(&name), last);
    if let crate::connview::Target::Ssh { name: n, .. } = &mut fx.open[1].target {
        *n = name;
    }
    let after = acts(&view, &fx);
    assert_eq!(after[..4], before[..4]);
    assert!(after.contains(&BtnAct::ConnectShow), "{after:?}");
}
