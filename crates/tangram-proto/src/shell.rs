//! Commands from the remote shell: the helper tells the program, with an `EVENT`
//! message, that the user ran `tt view <path>` or `tt edit <file>` in a shell of this connection.
//!
//! The program only ever opens a view for such an event; nothing is run or written. The helper has already
//! looked at the path itself (the `tt` client's claims are not trusted), so `is_dir` and `size` come from the
//! helper's own `stat`.
//!
//! [`ShellEvent::Stream`] announces an output stream of `tt view` (`befehl | tt view`, `tt view -- befehl`); the
//! program opens a log view and takes the data with `SHELL_STREAM` (`crate::pipe`). Only sent to a program that
//! named `shell.stream` in its `HELLO`.

use crate::wire::{DecodeError, DecodeResult, Decoder, Encoder, Wire};

/// Operation codes inside an `EVENT` payload (range `0xA0..=0xBF`).
pub mod code {
    /// `tt view` / `tt edit`: open a path.
    pub const OPEN: u16 = 0xA0;
    /// `befehl | tt view` / `tt view -- befehl`: an output stream is waiting.
    pub const STREAM: u16 = 0xA1;
    /// `tt edit <file>` of a file that does not exist yet (its folder does). Only sent to a program that named
    /// `shell.panels` in its `HELLO`.
    pub const OPEN_NEW: u16 = 0xA2;
    /// `tt monitor` / `tt procs`: open the system or process block of this connection. Only sent to a program that
    /// named `shell.panels`.
    pub const PANEL: u16 = 0xA3;
}

/// Which block `tt monitor` / `tt procs` open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelKind {
    /// The system block (load, memory, disks, network).
    System,
    /// The process block.
    Processes,
}

impl PanelKind {
    /// The byte that stands for the panel on the wire.
    pub fn code(self) -> u8 {
        match self {
            PanelKind::System => 1,
            PanelKind::Processes => 2,
        }
    }

    /// The panel for a byte; `None` if it is unknown.
    pub fn from_code(c: u8) -> Option<Self> {
        match c {
            1 => Some(PanelKind::System),
            2 => Some(PanelKind::Processes),
            _ => None,
        }
    }
}

/// The longest path a shell command may carry (bytes).
pub const MAX_PATH: usize = 4096;

/// What `tt` asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// A folder in the directory view, a file in the view chosen by its type.
    View,
    /// A file in the text editor.
    Edit,
}

impl OpenMode {
    /// The byte that stands for the mode on the wire.
    pub fn code(self) -> u8 {
        match self {
            OpenMode::View => 1,
            OpenMode::Edit => 2,
        }
    }

    /// The mode for a byte; `None` if it is unknown.
    pub fn from_code(c: u8) -> Option<Self> {
        match c {
            1 => Some(OpenMode::View),
            2 => Some(OpenMode::Edit),
            _ => None,
        }
    }
}

/// An event the helper sends on its own (no request ID).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellEvent {
    /// Open `path` (absolute, POSIX, checked by the helper).
    Open {
        /// View or edit.
        mode: OpenMode,
        /// Absolute POSIX path.
        path: String,
        /// Whether the path is a folder.
        is_dir: bool,
        /// Size in bytes (0 for a folder).
        size: u64,
    },
    /// An output stream of `tt view` waits under `stream` (take it with `Request::ShellStream`). `title` is the
    /// command line as typed (only for showing; at most [`crate::pipe::MAX_TITLE`] bytes, empty for a pipe).
    Stream {
        /// ID of the stream; pass it to `Request::ShellStream`.
        stream: u64,
        /// What kind of stream it is.
        kind: crate::pipe::StreamKind,
        /// The command line as typed; empty for a pipe.
        title: String,
    },
    /// Edit `path` (absolute, POSIX, checked by the helper) that does not exist yet while its folder does: an
    /// empty editor, the file is created when the user saves.
    OpenNew {
        /// Absolute POSIX path of the file to create.
        path: String,
    },
    /// Open the system or process block of this connection.
    Panel {
        /// Which panel to open.
        kind: PanelKind,
    },
}

impl Wire for ShellEvent {
    fn encode(&self, e: &mut Encoder) {
        match self {
            ShellEvent::Open {
                mode,
                path,
                is_dir,
                size,
            } => {
                e.u16(code::OPEN);
                e.u8(mode.code());
                e.str(path);
                e.bool(*is_dir);
                e.u64(*size);
            }
            ShellEvent::Stream {
                stream,
                kind,
                title,
            } => {
                e.u16(code::STREAM);
                e.u64(*stream);
                e.u8(kind.code());
                e.str(title);
            }
            ShellEvent::OpenNew { path } => {
                e.u16(code::OPEN_NEW);
                e.str(path);
            }
            ShellEvent::Panel { kind } => {
                e.u16(code::PANEL);
                e.u8(kind.code());
            }
        }
    }

    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        match d.u16()? {
            code::OPEN => {
                let mode = d.u8()?;
                let mode = OpenMode::from_code(mode).ok_or(DecodeError::UnknownTag {
                    what: "open mode",
                    tag: mode.into(),
                })?;
                let path = d.str()?;
                if path.len() > MAX_PATH {
                    return Err(DecodeError::Invalid("path too long"));
                }
                Ok(ShellEvent::Open {
                    mode,
                    path,
                    is_dir: d.bool()?,
                    size: d.u64()?,
                })
            }
            code::STREAM => {
                let stream = d.u64()?;
                let k = d.u8()?;
                let kind =
                    crate::pipe::StreamKind::from_code(k).ok_or(DecodeError::UnknownTag {
                        what: "stream kind",
                        tag: k.into(),
                    })?;
                let title = d.str()?;
                if title.len() > crate::pipe::MAX_TITLE {
                    return Err(DecodeError::Invalid("title too long"));
                }
                Ok(ShellEvent::Stream {
                    stream,
                    kind,
                    title,
                })
            }
            code::OPEN_NEW => {
                let path = d.str()?;
                if path.len() > MAX_PATH {
                    return Err(DecodeError::Invalid("path too long"));
                }
                Ok(ShellEvent::OpenNew { path })
            }
            code::PANEL => {
                let k = d.u8()?;
                let kind = PanelKind::from_code(k).ok_or(DecodeError::UnknownTag {
                    what: "panel kind",
                    tag: k.into(),
                })?;
                Ok(ShellEvent::Panel { kind })
            }
            c => Err(DecodeError::UnknownTag {
                what: "shell event",
                tag: c.into(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn open_event_roundtrips() {
        for (mode, is_dir) in [(OpenMode::View, true), (OpenMode::Edit, false)] {
            let ev = ShellEvent::Open {
                mode,
                path: "/tmp/ä b/ü".into(),
                is_dir,
                size: 1 << 40,
            };
            assert_eq!(ShellEvent::from_bytes(&ev.to_bytes()).unwrap(), ev);
        }
    }

    #[test]
    fn stream_event_roundtrips_and_long_titles_are_refused() {
        for kind in [
            crate::pipe::StreamKind::Pipe,
            crate::pipe::StreamKind::Command,
        ] {
            let ev = ShellEvent::Stream {
                stream: 7,
                kind,
                title: "sh -c \"echo ä\"".into(),
            };
            assert_eq!(ShellEvent::from_bytes(&ev.to_bytes()).unwrap(), ev);
        }
        let long = ShellEvent::Stream {
            stream: 1,
            kind: crate::pipe::StreamKind::Pipe,
            title: "x".repeat(crate::pipe::MAX_TITLE + 1),
        };
        assert!(ShellEvent::from_bytes(&long.to_bytes()).is_err());
    }

    #[test]
    fn new_file_and_panel_events_roundtrip() {
        let new = ShellEvent::OpenNew {
            path: "/tmp/ä/neu.txt".into(),
        };
        assert_eq!(ShellEvent::from_bytes(&new.to_bytes()).unwrap(), new);
        for kind in [PanelKind::System, PanelKind::Processes] {
            let ev = ShellEvent::Panel { kind };
            assert_eq!(ShellEvent::from_bytes(&ev.to_bytes()).unwrap(), ev);
        }
        let mut e = Encoder::new();
        e.u16(code::PANEL);
        e.u8(9);
        assert!(ShellEvent::from_bytes(&e.into_bytes()).is_err());
        let long = ShellEvent::OpenNew {
            path: format!("/{}", "a".repeat(MAX_PATH)),
        };
        assert!(ShellEvent::from_bytes(&long.to_bytes()).is_err());
    }

    #[test]
    fn unknown_codes_and_modes_are_errors() {
        let mut e = Encoder::new();
        e.u16(0xBF);
        assert!(ShellEvent::from_bytes(&e.into_bytes()).is_err());
        let mut e = Encoder::new();
        e.u16(code::OPEN);
        e.u8(9);
        e.str("/x");
        e.bool(false);
        e.u64(0);
        assert!(ShellEvent::from_bytes(&e.into_bytes()).is_err());
        assert!(ShellEvent::from_bytes(&[]).is_err());
    }

    #[test]
    fn a_long_path_is_refused() {
        let ev = ShellEvent::Open {
            mode: OpenMode::View,
            path: format!("/{}", "a".repeat(MAX_PATH)),
            is_dir: true,
            size: 0,
        };
        assert!(ShellEvent::from_bytes(&ev.to_bytes()).is_err());
    }
}
