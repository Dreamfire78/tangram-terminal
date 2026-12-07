//! Text in single-byte encodings: detected Windows-1252, "Reopen with encoding", the question before
//! saving a character the encoding cannot hold.

use super::*;
use tangram_i18n::Lang;

const README: &[u8] = b"Neue Funktion hinzugef\xFCgt.\r\nPreis \xA4 \x80\r\n";

fn write(dir: &tangram_testutil::TestDir, name: &str, bytes: &[u8]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p.to_string_lossy().into_owned()
}

fn load_as(
    fs: &dyn FileSystem,
    path: &str,
    read_as: Option<(tangram_editor::Encoding, bool)>,
) -> Loaded {
    load_job_with(
        fs,
        path,
        FileView::Auto,
        false,
        4096,
        true,
        false,
        None,
        read_as,
    )
}

fn editor_text(l: &Loaded) -> (String, tangram_fs::Encoding, bool) {
    match l {
        Loaded::Text {
            built: Built::Editor(p),
            format,
            note,
            ..
        } => {
            let mut ed = tangram_editor::Editor::new("legacy-load");
            ed.load(p.clone());
            (
                ed.snapshot().rope().to_string(),
                format.encoding,
                note.is_some(),
            )
        }
        _ => panic!("expected the text editor"),
    }
}

#[test]
fn latin1_file_opens_in_the_editor_and_reopens_in_another_encoding() {
    let dir = tangram_testutil::TestDir::new("legacy-enc");
    let fs = tangram_fs::LocalFs::new();
    let p = write(&dir, "readme.txt", README);
    let (text, enc, note) = editor_text(&load_as(&fs, &p, None));
    assert_eq!(enc, tangram_fs::Encoding::Windows1252);
    assert!(text.contains("hinzugefügt") && text.contains("Preis ¤ €"));
    assert!(!note);
    // Reopened as ISO-8859-15: the same bytes, 0xA4 is the euro sign now.
    let (text, enc, note) = editor_text(&load_as(
        &fs,
        &p,
        Some((tangram_editor::Encoding::Iso8859_15, false)),
    ));
    assert_eq!(enc, tangram_fs::Encoding::Iso8859_15);
    assert!(text.contains("Preis € \u{80}"));
    assert!(!note);
    // Not valid UTF-8: read with the detected encoding again, with a note (never lossy).
    let (text, enc, note) = editor_text(&load_as(
        &fs,
        &p,
        Some((tangram_editor::Encoding::Utf8, false)),
    ));
    assert_eq!(enc, tangram_fs::Encoding::Windows1252);
    assert!(text.contains("hinzugefügt"));
    assert!(note);
}

#[test]
fn binary_files_stay_binary() {
    let dir = tangram_testutil::TestDir::new("legacy-bin");
    let fs = tangram_fs::LocalFs::new();
    let mut x = 7u32;
    let noise: Vec<u8> = (0..2048)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            ((x >> 16) as u8).max(1)
        })
        .collect();
    let p = write(&dir, "data.dat", &noise);
    assert!(matches!(load_as(&fs, &p, None), Loaded::Info { .. }));
}

#[test]
fn question_before_saving_an_unencodable_character() {
    let ask = Ask::Unencodable {
        ch: '€',
        line: 3,
        encoding: tangram_editor::Encoding::Iso8859_1,
        overwrite: false,
    };
    let labels: Vec<String> = doc::buttons(&ask)
        .into_iter()
        .map(|(_, t)| t.resolve_in(Lang::De))
        .collect();
    assert_eq!(labels, ["Als UTF-8 speichern", "Abbrechen"]);
    assert_eq!(
        doc::question(&ask, "preis.txt").resolve_in(Lang::De),
        "„preis.txt“ enthält das Zeichen „€“ (Zeile 3), das in ISO-8859-1 nicht gespeichert werden kann. \
         Stattdessen als UTF-8 speichern?"
    );
    // Invisible characters are named by their code.
    let ask = Ask::Unencodable {
        ch: '\u{80}',
        line: 1,
        encoding: tangram_editor::Encoding::Windows1252,
        overwrite: false,
    };
    assert!(
        doc::question(&ask, "x")
            .resolve_in(Lang::En)
            .contains("“U+0080”")
    );
    // The check looks at the editor text in its encoding.
    let mut ed = tangram_editor::Editor::new("legacy-check");
    ed.load(tangram_editor::PreparedText::new(
        "a\nb €",
        tangram_editor::Encoding::Iso8859_1,
    ));
    let u = doc::unencodable(&ed.snapshot(), false).unwrap();
    assert_eq!((u.ch, u.line), ('€', 2));
    ed.set_encoding(tangram_editor::Encoding::Iso8859_15);
    assert!(doc::unencodable(&ed.snapshot(), false).is_none());
    ed.set_encoding(tangram_editor::Encoding::Utf8);
    assert!(doc::unencodable(&ed.snapshot(), false).is_none());
}

#[test]
fn messages_for_reopen_and_old_helpers() {
    let old = tangram_fs::FsError::new(
        tangram_fs::ErrorKind::Unsupported,
        "/x",
        tangram_proto::HELPER_NO_ENCODINGS,
    );
    assert!(doc::is_helper_without_encodings(&old));
    assert!(matches!(
        doc::save_outcome(Err(old.clone())),
        Saved::Failed(_)
    ));
    let enc = tangram_editor::Encoding::Utf16Le;
    assert!(
        doc::reopen_failed(enc, &old)
            .resolve_in(Lang::En)
            .contains("too old")
    );
    let invalid = tangram_fs::FsError::new(tangram_fs::ErrorKind::NotText, "/x", "not valid");
    assert_eq!(
        doc::reopen_failed(enc, &invalid).resolve_in(Lang::De),
        "Die Datei ist kein gültiges UTF-16 LE; sie wurde mit der erkannten Kodierung geöffnet."
    );
}

#[test]
fn binary_file_opens_anyway_as_raw_text() {
    let dir = tangram_testutil::TestDir::new("legacy-raw");
    let fs = tangram_fs::LocalFs::new();
    let p = write(&dir, "data.bin", b"\0\x01\x02ELF\r\n\x03\x04\0xy");
    assert!(matches!(load_as(&fs, &p, None), Loaded::Info { .. }));
    let raw = load_as(&fs, &p, Some((tangram_editor::Encoding::Windows1252, true)));
    let Loaded::Text { format, marks, .. } = &raw else {
        panic!("opened anyway");
    };
    assert!(format.raw);
    assert_eq!(*marks, 3);
    let (text, enc, note) = editor_text(&raw);
    assert_eq!(enc, tangram_fs::Encoding::Windows1252);
    assert_eq!(text, "\u{2400}\u{1}\u{2}ELF\u{240D}\n\u{3}\u{4}\u{2400}xy");
    assert!(!note);
    // Reopened as UTF-16 LE (odd length: not valid): back to Windows-1252, still raw, with a note.
    let again = load_as(&fs, &p, Some((tangram_editor::Encoding::Utf16Le, true)));
    let Loaded::Text { format, .. } = &again else {
        panic!("fallback");
    };
    assert!(format.raw && format.encoding == tangram_fs::Encoding::Windows1252);
    assert!(editor_text(&again).2);
    // Symbols counted for the check before saving.
    assert_eq!(doc::raw_marks("a\u{2400}b\u{240D}\n\u{2400}".chars()), 3);
}

/// The local file system, but `read_file_as` refused like a helper without `fs.encodings`.
struct OldHelperFs(tangram_fs::LocalFs);

mod old_helper_fs {
    use std::sync::mpsc::Sender;
    use std::time::SystemTime;

    use tangram_fs::{
        Appended, Chunk, Entry, ErrorKind, FileContent, FileInfo, FileSystem, FollowEvent,
        FollowHandle, FollowOptions, FsError, FsEvent, PathStyle, Result, TextFormat, WatchHandle,
    };

    use super::OldHelperFs;

    impl FileSystem for OldHelperFs {
        fn normalize(&self, input: &str, base: Option<&str>) -> Result<String> {
            self.0.normalize(input, base)
        }
        fn home_dir(&self) -> Option<String> {
            self.0.home_dir()
        }
        fn path_style(&self) -> PathStyle {
            self.0.path_style()
        }
        fn is_local(&self) -> bool {
            false
        }
        fn list_dir(&self, path: &str) -> Result<Vec<Entry>> {
            self.0.list_dir(path)
        }
        fn stat(&self, path: &str) -> Result<Entry> {
            self.0.stat(path)
        }
        fn create_dir(&self, path: &str) -> Result<()> {
            self.0.create_dir(path)
        }
        fn create_file(&self, path: &str) -> Result<()> {
            self.0.create_file(path)
        }
        fn rename(&self, from: &str, to: &str) -> Result<()> {
            self.0.rename(from, to)
        }
        fn trash(&self, path: &str) -> Result<()> {
            self.0.trash(path)
        }
        fn remove(&self, path: &str) -> Result<()> {
            self.0.remove(path)
        }
        fn file_info(&self, path: &str) -> Result<FileInfo> {
            self.0.file_info(path)
        }
        fn read_file(&self, path: &str, max: u64) -> Result<FileContent> {
            self.0.read_file(path, max)
        }
        fn read_file_as(
            &self,
            path: &str,
            _max: u64,
            _encoding: tangram_fs::Encoding,
            _raw: bool,
        ) -> Result<FileContent> {
            Err(FsError::new(
                ErrorKind::Unsupported,
                path,
                tangram_proto::HELPER_NO_ENCODINGS,
            ))
        }
        fn write_file(
            &self,
            path: &str,
            text: &str,
            format: TextFormat,
            expected: Option<SystemTime>,
        ) -> Result<FileInfo> {
            self.0.write_file(path, text, format, expected)
        }
        fn watch(&self, path: &str, tx: Sender<FsEvent>) -> Result<WatchHandle> {
            self.0.watch(path, tx)
        }
        fn read_tail(&self, path: &str, lines: usize, max: u64) -> Result<Chunk> {
            self.0.read_tail(path, lines, max)
        }
        fn read_appended(&self, path: &str, offset: u64, max: u64) -> Result<Appended> {
            self.0.read_appended(path, offset, max)
        }
        fn follow(
            &self,
            path: &str,
            opts: FollowOptions,
            tx: Sender<FollowEvent>,
        ) -> Result<FollowHandle> {
            self.0.follow(path, opts, tx)
        }
    }
}

#[test]
fn open_anyway_with_an_old_helper_returns_to_the_info_view() {
    let dir = tangram_testutil::TestDir::new("legacy-old-helper");
    let fs = OldHelperFs(tangram_fs::LocalFs::new());
    let p = write(&dir, "data.bin", b"\0\x01\x02ELF\r\n");
    match load_as(&fs, &p, Some((tangram_editor::Encoding::Windows1252, true))) {
        Loaded::Info {
            note: Some(note), ..
        } => assert!(note.resolve_in(Lang::En).contains("too old")),
        _ => panic!("expected the info view with a note"),
    }
    // A text file reopened in another encoding: read as before (UTF-8), with the note.
    let t = write(&dir, "a.txt", "grün\n".as_bytes());
    let l = load_as(&fs, &t, Some((tangram_editor::Encoding::Iso8859_15, false)));
    let (text, enc, note) = editor_text(&l);
    assert_eq!(
        (text.as_str(), enc, note),
        ("grün\n", tangram_fs::Encoding::Utf8, true)
    );
}
