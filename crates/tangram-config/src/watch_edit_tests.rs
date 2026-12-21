//! The watcher must see our own writes exactly once (no endless reload).

use super::*;
use crate::paths::testutil::TempDir;
use crate::settings_edit::{set_setting, upsert_shell_profile};
use crate::widgets::{WidgetDef, WidgetKind, save_widgets};

// Upper bound only (the tests wait for the event, not for this time); generous so a loaded machine cannot fail them.
const WAIT: Duration = Duration::from_secs(60);
const QUIET: Duration = Duration::from_millis(250);

fn start(paths: &Paths) -> ConfigWatcher {
    ConfigWatcher::start_with_shells(paths.clone(), Duration::from_millis(20), Vec::new, || {})
        .unwrap()
}

#[test]
fn own_writes_reload_exactly_once() {
    let dir = TempDir::new("watch-own");
    let paths = Paths::in_home(&dir.0);
    crate::config::ensure_settings_file(&paths).unwrap();
    let w = start(&paths);
    assert!(w.receiver().recv_timeout(QUIET).is_err());

    set_setting(&paths, "terminal", "font_size", 20.0).unwrap();
    match w.receiver().recv_timeout(WAIT).unwrap() {
        ReloadEvent::Loaded(c) => assert_eq!(c.settings.terminal.font_size, 20.0),
        other => panic!("unexpected: {other:?}"),
    }
    assert!(w.receiver().recv_timeout(QUIET).is_err(), "reloaded again");

    // widgets.toml is watched
    save_widgets(&paths, &[WidgetDef::new(WidgetKind::Settings)]).unwrap();
    match w.receiver().recv_timeout(WAIT).unwrap() {
        ReloadEvent::Loaded(c) => assert_eq!(c.widgets.len(), 1),
        other => panic!("unexpected: {other:?}"),
    }
    assert!(w.receiver().recv_timeout(QUIET).is_err(), "reloaded again");

    // a theme and a profile
    crate::theme::save_theme(
        &paths,
        &crate::theme::builtin_themes().remove(0).copy_as("Neu"),
    )
    .unwrap();
    match w.receiver().recv_timeout(WAIT).unwrap() {
        ReloadEvent::Loaded(c) => assert!(c.themes.get("Neu").is_some()),
        other => panic!("unexpected: {other:?}"),
    }
    upsert_shell_profile(
        &paths,
        &crate::settings::ShellProfileDef {
            id: "zsh".into(),
            name: None,
            program: "zsh".into(),
            args: vec![],
            cwd: None,
            env: Default::default(),
            admin: false,
        },
    )
    .unwrap();
    match w.receiver().recv_timeout(WAIT).unwrap() {
        ReloadEvent::Loaded(c) => assert_eq!(c.settings.shell.profiles.len(), 1),
        other => panic!("unexpected: {other:?}"),
    }
    assert!(w.receiver().recv_timeout(QUIET).is_err(), "reloaded again");

    // setting the same value again changes nothing on disk: no event
    set_setting(&paths, "terminal", "font_size", 20.0).unwrap();
    assert!(w.receiver().recv_timeout(QUIET).is_err());
}
