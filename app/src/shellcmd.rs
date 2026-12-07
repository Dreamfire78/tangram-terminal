//! Commands from remote shells: `tt view <path>` / `tt edit <file>` in an SSH block
//! with the helper arrive as [`HelperEvent::Shell`] of the connection's helper and open a **remote** view next to
//! the active block.
//!
//! - Only views are opened: a directory, a log, a file (editor on `tt edit`). Nothing is run or written.
//! - The connection of the new block is the one the event arrived on (`key` → its name in the configuration),
//!   never anything the shell said. The payload only carries what the helper found with its own `stat`.
//! - The program checks again: an absolute POSIX path of reasonable length, no NUL.

use std::time::Duration;

use tangram_fs::PathStyle;
use tangram_layout::{BlockSpec, FileView, OpenFile, Source};
use tangram_proto::shell::{MAX_PATH, OpenMode, ShellEvent};
use tangram_ssh::ConnectionKey;

use tangram_i18n::{Text, t};

use crate::app::{NoticeSource, TangramApp};

/// How long the message about a refused command stays.
const BRIEF: Duration = Duration::from_secs(8);

/// The block for a command from the shell of `connection` (the name of the SSH connection), or why not.
pub(crate) fn spec_for_shell(
    connection: &str,
    event: &ShellEvent,
    is_log: &dyn Fn(&str, u64) -> bool,
) -> Result<BlockSpec, Text> {
    let ShellEvent::Open {
        mode,
        path,
        is_dir,
        size,
    } = event
    else {
        // Output streams have no path (`TangramApp::open_remote_stream`).
        return Err(t::app::shell_bad_path(connection, ""));
    };
    if path.is_empty() || path.len() > MAX_PATH || path.contains('\0') || !path.starts_with('/') {
        return Err(t::app::shell_bad_path(connection, path));
    }
    let path = PathStyle::Posix
        .normalize(path, None, None)
        .map_err(|_| t::app::shell_bad_path(connection, path))?;
    let source = Source::remote(connection.to_owned());
    let spec = if *is_dir {
        if *mode == OpenMode::Edit {
            return Err(t::app::shell_folder_not_editable(path));
        }
        BlockSpec::directory(path)
    } else {
        let name = PathStyle::Posix.file_name(&path).unwrap_or_default();
        match mode {
            OpenMode::View if is_log(&name, *size) => BlockSpec::log(path),
            _ => {
                let mut file = OpenFile::new(path);
                if *mode == OpenMode::Edit {
                    file.view = FileView::Editor;
                }
                BlockSpec::file(file)
            }
        }
    };
    Ok(spec.with_source(source))
}

impl TangramApp {
    /// A command of a shell of connection `key` (from [`tangram_remote::Helpers::drain_events`]).
    pub(crate) fn open_from_shell(&mut self, key: &ConnectionKey, event: &ShellEvent) {
        if let ShellEvent::Stream {
            stream,
            kind,
            title,
        } = event
        {
            self.open_remote_stream(key, *stream, *kind, title.clone());
            return;
        }
        let name = self.helper_name(key);
        let cfg = &self.config.log_view;
        let spec = spec_for_shell(&name, event, &|n, s| {
            crate::view::log::is_log_file(n, s, cfg)
        });
        match spec {
            Ok(spec) => self.queue_spec(spec),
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
