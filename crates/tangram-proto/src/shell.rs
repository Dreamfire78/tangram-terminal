//! Commands from the remote shell: the helper tells the program, with an `EVENT`
//! message, that the user ran `tt view <path>` or `tt edit <file>` in a shell of this connection.
//!
//! The program only ever opens a view for such an event; nothing is run or written. The helper has already
//! looked at the path itself (the `tt` client's claims are not trusted), so `is_dir` and `size` come from the
//! helper's own `stat`.

use crate::wire::{DecodeError, DecodeResult, Decoder, Encoder, Wire};

/// Operation codes inside an `EVENT` payload (range `0xA0..=0xBF`).
pub mod code {
    /// `tt view` / `tt edit`: open a path.
    pub const OPEN: u16 = 0xA0;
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
    pub fn code(self) -> u8 {
        match self {
            OpenMode::View => 1,
            OpenMode::Edit => 2,
        }
    }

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
        mode: OpenMode,
        path: String,
        is_dir: bool,
        size: u64,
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
