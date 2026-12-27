//! Commands from remote shells: `tt view <path>` / `tt edit <file>` / `tt monitor` / `tt procs` in an SSH block
//! with the helper arrive as [`HelperEvent::Shell`] of the connection's helper and open a **remote** view next to
//! the active block.
//!
//! - Only views are opened: a directory, a log, a file (editor on `tt edit`). Nothing is run or written.
//! - The connection of the new block is the one the event arrived on (`key` → its name in the configuration),
//!   never anything the shell said. From a shell of `tt sudo` / `tt su` the block works as that user, whom the hub
//!   names. The payload only carries what the helper found with its own `stat`.
//! - The program checks again: an absolute POSIX path of reasonable length, no NUL.

use std::time::Duration;

use tangram_fs::PathStyle;
use tangram_layout::{BlockSpec, FileView, OpenFile, Source};
use tangram_proto::shell::{MAX_PATH, OpenMode, PanelKind, ShellEvent};
use tangram_remote::TargetShell;
use tangram_ssh::ConnectionKey;

use tangram_i18n::{Text, t};

use crate::app::{NoticeSource, TangramApp};

/// How long the message about a refused command stays.
const BRIEF: Duration = Duration::from_secs(8);

/// The absolute POSIX path of an event, checked again (the helper's word is not enough).
fn checked_path(connection: &str, path: &str) -> Result<String, Text> {
    if path.is_empty() || path.len() > MAX_PATH || path.contains('\0') || !path.starts_with('/') {
        return Err(t::app::shell_bad_path(connection, path));
    }
    PathStyle::Posix
        .normalize(path, None, None)
        .map_err(|_| t::app::shell_bad_path(connection, path))
}

/// The block for a command from the shell of `connection` (the name of the SSH connection), or why not.
pub(crate) fn spec_for_shell(
    connection: &str,
    event: &ShellEvent,
    is_log: &dyn Fn(&str, u64) -> bool,
) -> Result<BlockSpec, Text> {
    let (mode, path, is_dir, size) = match event {
        ShellEvent::Open {
            mode,
            path,
            is_dir,
            size,
        } => (*mode, path, *is_dir, *size),
        // The system and process block of this connection.
        ShellEvent::Panel { kind } => {
            let spec = match kind {
                PanelKind::System => BlockSpec::system(),
                PanelKind::Processes => BlockSpec::processes(),
            };
            return Ok(spec.with_source(Source::remote(connection.to_owned())));
        }
        // A file that does not exist yet: an empty editor, created when saved.
        ShellEvent::OpenNew { path } => {
            let path = checked_path(connection, path)?;
            let mut file = OpenFile::new(path);
            file.view = FileView::Editor;
            file.new_file = true;
            return Ok(BlockSpec::file(file).with_source(Source::remote(connection.to_owned())));
        }
        // Output streams have no path (`TangramApp::open_remote_stream`).
        ShellEvent::Stream { .. } => return Err(t::app::shell_bad_path(connection, "")),
    };
    let path = checked_path(connection, path)?;
    let source = Source::remote(connection.to_owned());
    let spec = if is_dir {
        if mode == OpenMode::Edit {
            return Err(t::app::shell_folder_not_editable(path));
        }
        BlockSpec::directory(path)
    } else {
        let name = PathStyle::Posix.file_name(&path).unwrap_or_default();
        match mode {
            OpenMode::View if is_log(&name, size) => BlockSpec::log(path),
            _ => {
                let mut file = OpenFile::new(path);
                if mode == OpenMode::Edit {
                    file.view = FileView::Editor;
                }
                BlockSpec::file(file)
            }
        }
    };
    Ok(spec.with_source(source))
}

/// `spec` as the user of the shell the command came from (`None`: the login user).
fn as_target(spec: BlockSpec, target: Option<&TargetShell>) -> BlockSpec {
    match target {
        Some(t) => as_user(spec, &t.run_as),
        None => spec,
    }
}

fn as_user(spec: BlockSpec, user: &tangram_remote::RunAs) -> BlockSpec {
    match spec.source().cloned() {
        Some(source) => {
            let user = crate::view::remote_app::block_run_as(user);
            spec.with_source(source.with_run_as(Some(user)))
        }
        None => spec,
    }
}

impl TangramApp {
    /// A command of a shell of connection `key` (from [`tangram_remote::Helpers::drain_events`]).
    /// `target`: the shell of `tt sudo` / `tt su` it came from.
    pub(crate) fn open_from_shell(
        &mut self,
        key: &ConnectionKey,
        event: &ShellEvent,
        target: Option<&TargetShell>,
    ) {
        if let ShellEvent::Stream {
            stream,
            kind,
            title,
        } = event
        {
            self.open_remote_stream(key, *stream, *kind, title.clone(), target);
            return;
        }
        let name = self.helper_name(key);
        let cfg = &self.config.log_view;
        let spec = spec_for_shell(&name, event, &|n, s| {
            crate::view::log::is_log_file(n, s, cfg)
        });
        match spec {
            Ok(spec) => self.queue_spec_routed(as_target(spec, target)),
            Err(text) => self.notify_brief(NoticeSource::Connection, text, BRIEF),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(mode: OpenMode, path: &str, is_dir: bool, size: u64) -> ShellEvent {
        ShellEvent::Open {
            mode,
            path: path.to_owned(),
            is_dir,
            size,
        }
    }

    fn remote(name: &str) -> Source {
        Source::remote(name.to_owned())
    }

    fn no_log(_: &str, _: u64) -> bool {
        false
    }

    #[test]
    fn views_open_on_the_connection_the_event_came_from() {
        let dir = spec_for_shell("web", &ev(OpenMode::View, "/var/log", true, 0), &no_log).unwrap();
        assert!(matches!(dir, BlockSpec::Directory { .. }));
        assert_eq!(dir.source(), Some(&remote("web")));

        // The same event on another connection opens on that one: the name is not part of the event.
        let other =
            spec_for_shell("db", &ev(OpenMode::View, "/var/log", true, 0), &no_log).unwrap();
        assert_eq!(other.source(), Some(&remote("db")));

        let file =
            spec_for_shell("web", &ev(OpenMode::View, "/srv/a.txt", false, 5), &no_log).unwrap();
        assert!(
            matches!(&file, BlockSpec::File { file, .. } if file.path == "/srv/a.txt" && file.view == FileView::Auto)
        );
        assert_eq!(file.source(), Some(&remote("web")));
    }

    #[test]
    fn views_from_a_shell_of_another_user_work_as_that_user() {
        let run_as = tangram_remote::RunAs::new("oracle", tangram_remote::Via::Su);
        let sys = ShellEvent::Panel {
            kind: PanelKind::System,
        };
        for event in [ev(OpenMode::Edit, "/srv/a", false, 1), sys] {
            let spec = spec_for_shell("web", &event, &no_log).unwrap();
            let source = as_user(spec.clone(), &run_as).source().cloned().unwrap();
            assert_eq!(source.remote_connection(), Some("web"));
            let user = source.run_as().unwrap();
            assert_eq!(crate::view::remote_app::run_as_of(user), run_as);
            assert_eq!(as_target(spec.clone(), None), spec);
        }
    }

    #[test]
    fn edit_opens_the_editor_and_logs_open_the_log_view() {
        let edit =
            spec_for_shell("web", &ev(OpenMode::Edit, "/srv/a.txt", false, 5), &no_log).unwrap();
        assert!(matches!(&edit, BlockSpec::File { file, .. } if file.view == FileView::Editor));
        let log = |n: &str, _: u64| n.ends_with(".log");
        let view =
            spec_for_shell("web", &ev(OpenMode::View, "/var/log/x.log", false, 9), &log).unwrap();
        assert!(matches!(&view, BlockSpec::Log { .. }));
        assert_eq!(view.source(), Some(&remote("web")));
        // `tt edit` of a log stays in the editor.
        let edit =
            spec_for_shell("web", &ev(OpenMode::Edit, "/var/log/x.log", false, 9), &log).unwrap();
        assert!(matches!(&edit, BlockSpec::File { file, .. } if file.view == FileView::Editor));
    }

    #[test]
    fn panels_open_on_the_connection_the_event_came_from() {
        let sys = ShellEvent::Panel {
            kind: PanelKind::System,
        };
        let s = spec_for_shell("web", &sys, &no_log).unwrap();
        assert!(matches!(s, BlockSpec::System { .. }), "{s:?}");
        assert_eq!(s.source(), Some(&remote("web")));
        let procs = ShellEvent::Panel {
            kind: PanelKind::Processes,
        };
        let p = spec_for_shell("db", &procs, &no_log).unwrap();
        assert!(matches!(p, BlockSpec::Processes { .. }), "{p:?}");
        assert_eq!(p.source(), Some(&remote("db")));
    }

    #[test]
    fn a_new_file_opens_an_empty_editor_marked_as_new() {
        let ev = ShellEvent::OpenNew {
            path: "/srv/x/../neu.txt".into(),
        };
        let spec = spec_for_shell("web", &ev, &no_log).unwrap();
        assert!(
            matches!(&spec, BlockSpec::File { file, .. }
                if file.path == "/srv/neu.txt" && file.view == FileView::Editor && file.new_file),
            "{spec:?}"
        );
        assert_eq!(spec.source(), Some(&remote("web")));
        for bad in ["", "relativ", "/a\0b"] {
            let ev = ShellEvent::OpenNew { path: bad.into() };
            assert!(spec_for_shell("web", &ev, &no_log).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn bad_paths_and_folders_to_edit_are_refused() {
        for bad in ["", "relativ", "C:\\x", "/a\0b"] {
            assert!(
                spec_for_shell("web", &ev(OpenMode::View, bad, false, 0), &no_log).is_err(),
                "{bad:?}"
            );
        }
        assert!(
            spec_for_shell(
                "web",
                &ev(
                    OpenMode::View,
                    &format!("/{}", "a".repeat(MAX_PATH)),
                    true,
                    0
                ),
                &no_log
            )
            .is_err()
        );
        assert!(spec_for_shell("web", &ev(OpenMode::Edit, "/etc", true, 0), &no_log).is_err());
    }

    #[test]
    fn paths_are_normalised_with_posix_rules() {
        let s = spec_for_shell(
            "web",
            &ev(OpenMode::View, "/srv/x/../y\\z", true, 0),
            &no_log,
        )
        .unwrap();
        assert!(
            matches!(&s, BlockSpec::Directory { path, .. } if path == "/srv/y\\z"),
            "{s:?}"
        );
    }
}
