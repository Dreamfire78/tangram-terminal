//! "Speichern unter …" of an output stream (`tt view`): what the block shows (the switched-on
//! channels, the filter as shown, no markers) as a UTF-8 file on this computer. The system's
//! "Save as" dialog asks for the place (it asks itself before replacing a file); the text is
//! taken when the menu entry is chosen and written on a thread of its own.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use tangram_i18n::{Text, t};

use crate::filedlg::{self, Ask};

/// A save on its way: the dialog is open, then the file is written.
pub(super) enum Saving {
    Asking {
        rx: Receiver<filedlg::Answer>,
        text: String,
    },
    Writing(Receiver<Result<(), String>>),
}

use tangram_base::Waker as Wake;

/// Opens the dialog for `text` with the suggested file `name`.
pub(super) fn start(text: String, name: String, wake: Wake) -> Saving {
    let w = wake.clone();
    let rx = filedlg::show(
        Ask::SaveAs {
            title: t::log::save_title(),
            name,
        },
        move || w(),
    );
    Saving::Asking { rx, text }
}

/// Moves a save on. `Ok(true)`: still on its way; `Ok(false)`: done or cancelled; `Err`: the
/// message for the block.
pub(super) fn poll(saving: &mut Option<Saving>, wake: &Wake) -> Result<bool, Text> {
    let Some(s) = saving.take() else {
        return Ok(false);
    };
    match s {
        Saving::Asking { rx, text } => match rx.try_recv() {
            Err(TryRecvError::Empty) => {
                *saving = Some(Saving::Asking { rx, text });
                Ok(true)
            }
            Err(TryRecvError::Disconnected) => Ok(false),
            Ok(Err(e)) => Err(e.text()),
            Ok(Ok(paths)) => match paths.into_iter().next() {
                None => Ok(false), // cancelled
                Some(path) => {
                    *saving = Some(Saving::Writing(write(path, text, wake.clone())));
                    Ok(true)
                }
            },
        },
        Saving::Writing(rx) => match rx.try_recv() {
            Err(TryRecvError::Empty) => {
                *saving = Some(Saving::Writing(rx));
                Ok(true)
            }
            Err(TryRecvError::Disconnected) | Ok(Ok(())) => Ok(false),
            Ok(Err(detail)) => Err(t::log::save_failed(detail.as_str())),
        },
    }
}

fn write(path: PathBuf, text: String, wake: Wake) -> Receiver<Result<(), String>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("tangram-save-output".into())
        .spawn(move || {
            // A file of the user's choice: replaced atomically, rights kept, a link followed.
            let r = tangram_base::replace_file(
                &path,
                text.as_bytes(),
                tangram_base::ReplaceOptions::document(),
            )
            .map(|_| ())
            .map_err(|e| e.to_string());
            let _ = tx.send(r);
            wake();
        });
    if let Err(e) = spawned {
        let (tx, rx2) = mpsc::channel();
        let _ = tx.send(Err(e.to_string()));
        return rx2;
    }
    rx
}

/// The suggested file name: the program of the command (`make -j8` → `make.log`), for a pipe
/// "ausgabe.log"; characters that file names cannot hold become `_`.
pub(super) fn file_name(program: Option<&str>) -> String {
    let base = program
        .map(|p| p.rsplit_once('.').map_or(p, |(stem, _)| stem).to_owned())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| t::log::save_name_pipe().resolve());
    let clean: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    format!("{clean}.log")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggested_names_follow_the_command() {
        assert_eq!(file_name(Some("make")), "make.log");
        assert_eq!(file_name(Some("PING.EXE")), "PING.log");
        assert_eq!(file_name(Some("a:b")), "a_b.log");
        assert_eq!(
            file_name(None),
            format!("{}.log", t::log::save_name_pipe().resolve())
        );
    }

    #[test]
    fn the_text_is_written_once_a_place_was_chosen() {
        let dir = std::env::temp_dir().join(format!("tangram-save-output-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.log");
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(vec![path.clone()])).unwrap();
        let wake: Wake = std::sync::Arc::new(|| {});
        let mut s = Some(Saving::Asking {
            rx,
            text: "a\nb\u{e4}\n".into(),
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while matches!(poll(&mut s, &wake), Ok(true)) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(s.is_none());
        assert_eq!(std::fs::read(&path).unwrap(), "a\nb\u{e4}\n".as_bytes());
        // An existing file is replaced as a whole; no temporary file stays behind.
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(vec![path.clone()])).unwrap();
        let mut s = Some(Saving::Asking {
            rx,
            text: "new\n".into(),
        });
        while matches!(poll(&mut s, &wake), Ok(true)) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"new\n");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        // Cancelled: nothing happens.
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Vec::new())).unwrap();
        let mut s = Some(Saving::Asking {
            rx,
            text: String::new(),
        });
        assert!(matches!(poll(&mut s, &wake), Ok(false)));
        // A folder cannot be written as a file: a message.
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(vec![dir.clone()])).unwrap();
        let mut s = Some(Saving::Asking {
            rx,
            text: "x".into(),
        });
        let mut r = poll(&mut s, &wake);
        while matches!(r, Ok(true)) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
            r = poll(&mut s, &wake);
        }
        assert!(r.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
