//! The command line of `tt`, the same for the local `tt` (the program, Windows and Linux) and the remote `tt`
//! (the helper in a remote shell): `view|edit <path>`, `view -- command …`, `command | tt view`, `monitor|mon`,
//! `procs|ps`, `sudo`/`su`, help and version.
//!
//! * Only the grammar lives here: [`parse`] gives a neutral [`Cli`] without any text. Each side words the result
//!   in its own language catalog, resolves the path with its own rules (Windows paths locally, POSIX paths
//!   remotely) and keeps its own switches in front (the program's `--tt` and `--open-*`).
//! * The local and the remote `tt` read every command line the same way; a difference between the two
//!   would have to be a new, visible parameter of [`parse`].

use crate::shell::{OpenMode, PanelKind};
use crate::switch::SwitchVia;

/// What a `tt` call does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cli {
    /// `tt`, `tt help`, `tt -h`, `tt --help`, `tt -?`, `tt /?`: the help, exit code 0.
    Help,
    /// `tt --version`, `tt -V`: the version, exit code 0.
    Version,
    /// `tt view|edit <path>`: open a path (as typed; the side resolves it).
    Open {
        /// View or edit.
        mode: OpenMode,
        /// The path as typed.
        path: String,
    },
    /// `command | tt view` (`command` `None`) or `tt view -- command …`: an output stream.
    Stream {
        /// The command and its arguments; `None` for a pipe.
        command: Option<Vec<String>>,
    },
    /// `tt monitor|mon`, `tt procs|ps`: open the system or process block.
    Panel(PanelKind),
    /// `tt sudo [-u <user>]`, `tt su [<user>]`: a shell as another user (only in durable sessions on a server).
    Switch {
        /// sudo or su.
        via: SwitchVia,
        /// The target user as typed; `root` without one.
        target: String,
    },
    /// Wrong use, exit code 2.
    Usage(Usage),
}

/// A wrong use of `tt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Usage {
    /// Help after a command (`tt view -h`): only the short usage.
    Hint,
    /// Not a command of `tt` (as typed).
    UnknownCommand {
        /// The word as typed.
        command: String,
    },
    /// `view`/`edit` without a path.
    MissingPath {
        /// The command that was used.
        mode: OpenMode,
    },
    /// `view`/`edit` with more than one path.
    OnePath {
        /// The command that was used.
        mode: OpenMode,
    },
    /// `tt view --` without a command.
    MissingCommand,
    /// `tt monitor x`: a panel command takes no arguments. `command` is the name as typed (`mon`, `ps`, …).
    NoArguments {
        /// The command name as typed.
        command: String,
    },
    /// `tt sudo` / `tt su` with other arguments than a user.
    Switch,
}

/// Whether `arg` asks for the help (`help`, `-h`, `--help`, `-?`, `/?`), as the first argument or after a command
/// (then it gives the short usage).
pub fn is_help(arg: &str) -> bool {
    matches!(arg, "help" | "-h" | "--help" | "-?" | "/?")
}

/// The command name of a mode (`view`/`edit`, the same in every language).
pub fn mode_name(mode: OpenMode) -> &'static str {
    match mode {
        OpenMode::View => "view",
        OpenMode::Edit => "edit",
    }
}

/// The panel a command opens (`monitor`, `mon`, `procs`, `ps`).
fn panel_of(command: &str) -> Option<PanelKind> {
    match command {
        "monitor" | "mon" => Some(PanelKind::System),
        "procs" | "ps" => Some(PanelKind::Processes),
        _ => None,
    }
}

/// The user of a switch: not empty, never read as an option by sudo or su.
fn is_user(s: &str) -> bool {
    !s.trim().is_empty() && !s.starts_with('-') && !s.contains(char::is_control)
}

/// `tt sudo [-u <user>]` / `tt su [<user>]`.
fn switch(via: SwitchVia, rest: &[String]) -> Cli {
    let target = match (via, rest) {
        (_, []) => "root",
        (SwitchVia::Sudo, [u, target]) if u == "-u" && is_user(target) => target,
        (SwitchVia::Su, [target]) if is_user(target) && !is_help(target) => target,
        _ => return Cli::Usage(Usage::Switch),
    };
    Cli::Switch {
        via,
        target: target.to_owned(),
    }
}

/// Parses the arguments after `tt` (without the program name or a switch in front). `piped`: standard input is
/// not a terminal; asked only for `tt view` without a path.
pub fn parse(args: &[String], piped: &dyn Fn() -> bool) -> Cli {
    let Some(first) = args.first() else {
        return Cli::Help;
    };
    let rest = &args[1..];
    if is_help(first) {
        return Cli::Help;
    }
    if matches!(first.as_str(), "--version" | "-V") {
        return Cli::Version;
    }
    if let Some(panel) = panel_of(first) {
        return match rest {
            [] => Cli::Panel(panel),
            [h] if is_help(h) => Cli::Usage(Usage::Hint),
            _ => Cli::Usage(Usage::NoArguments {
                command: first.clone(),
            }),
        };
    }
    let mode = match first.as_str() {
        "sudo" => return switch(SwitchVia::Sudo, rest),
        "su" => return switch(SwitchVia::Su, rest),
        "view" => OpenMode::View,
        "edit" => OpenMode::Edit,
        other => {
            return Cli::Usage(Usage::UnknownCommand {
                command: other.to_owned(),
            });
        }
    };
    let view = mode == OpenMode::View;
    match rest {
        [h] if is_help(h) => Cli::Usage(Usage::Hint),
        [dd] if view && dd == "--" => Cli::Usage(Usage::MissingCommand),
        [dd, command @ ..] if view && dd == "--" => Cli::Stream {
            command: Some(command.to_vec()),
        },
        [] if view && piped() => Cli::Stream { command: None },
        [p] if !p.trim().is_empty() => Cli::Open {
            mode,
            path: p.clone(),
        },
        [] | [_] => Cli::Usage(Usage::MissingPath { mode }),
        _ => Cli::Usage(Usage::OnePath { mode }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    include!("tt_cli/table_tests.rs");

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The neutral notation of the table; `NoArguments` names the panel as each side's text does.
    fn render(cli: &Cli) -> String {
        match cli {
            Cli::Help => "help".into(),
            Cli::Version => "version".into(),
            Cli::Open { mode, path } => format!("open {} {path}", mode_name(*mode)),
            Cli::Stream { command: None } => "stream pipe".into(),
            Cli::Stream { command: Some(c) } => format!("stream cmd {}", c.join("|")),
            Cli::Panel(PanelKind::System) => "panel system".into(),
            Cli::Panel(PanelKind::Processes) => "panel processes".into(),
            Cli::Switch { via, target } => format!("switch {} {target}", via.name()),
            Cli::Usage(u) => match u {
                Usage::Hint => "usage hint".into(),
                Usage::UnknownCommand { command } => format!("usage unknown {command}"),
                Usage::MissingPath { mode } => format!("usage missing-path {}", mode_name(*mode)),
                Usage::OnePath { mode } => format!("usage one-path {}", mode_name(*mode)),
                Usage::MissingCommand => "usage missing-command".into(),
                Usage::NoArguments { command } => format!("usage no-args {command}"),
                Usage::Switch => "usage switch".into(),
            },
        }
    }

    #[test]
    fn the_shared_table_holds() {
        for (a, piped, want) in TT_TABLE {
            let got = render(&parse(&args(a), &|| *piped));
            assert_eq!(got, *want, "tt {a:?} (piped: {piped})");
        }
    }

    #[test]
    fn standard_input_is_asked_only_for_view_without_a_path() {
        let asked = Cell::new(0);
        let piped = || {
            asked.set(asked.get() + 1);
            true
        };
        for a in [
            &["view", "x"][..],
            &["edit"],
            &["monitor"],
            &["help"],
            &["view", "--", "ls"],
        ] {
            let _ = parse(&args(a), &piped);
        }
        assert_eq!(asked.get(), 0);
        assert_eq!(
            parse(&args(&["view"]), &piped),
            Cli::Stream { command: None }
        );
        assert_eq!(asked.get(), 1);
    }
}
