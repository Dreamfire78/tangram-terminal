//! UTF-16 files (with BOM) open in the text views exactly like UTF-8 files.

use super::*;

fn utf16(text: &str, big: bool) -> Vec<u8> {
    let mut v = if big {
        vec![0xFE, 0xFF]
    } else {
        vec![0xFF, 0xFE]
    };
    for u in text.encode_utf16() {
        v.extend_from_slice(&if big {
            u.to_be_bytes()
        } else {
            u.to_le_bytes()
        });
    }
    v
}

#[test]
fn utf16_files_open_in_markdown_table_and_editor() {
    let dir = tangram_testutil::TestDir::new("views");
    let fs = tangram_fs::LocalFs::new();
    for big in [false, true] {
        let w = |n: &str, text: &str| {
            let p = dir.join(n);
            std::fs::write(&p, utf16(text, big)).unwrap();
            p.to_string_lossy().into_owned()
        };
        let csv = w("c.csv", "name;wert\r\nä€;1\r\nb;2\r\n");
        let md = w("m.md", "# Titel äö\r\n\r\ntext\r\n");
        let txt = w("t.txt", "zeile eins\r\nzeile zwei\r\n");
        match load_job(&fs, &csv, FileView::Auto, false, 4096, true, false) {
            Loaded::Text {
                built: Built::Table(t),
                format,
                ..
            } => {
                assert!(matches!(
                    format.encoding,
                    tangram_fs::Encoding::Utf16Le | tangram_fs::Encoding::Utf16Be
                ));
                assert_eq!(t.records(), 3);
                assert_eq!(t.row(1)[0], "ä€");
            }
            _ => panic!("csv not shown as table"),
        }
        match load_job(&fs, &md, FileView::Auto, false, 4096, true, false) {
            Loaded::Text {
                built: Built::Markdown(_, text),
                ..
            } => assert!(text.starts_with("# Titel äö\n")),
            _ => panic!("md not shown as markdown"),
        }
        assert!(matches!(
            load_job(&fs, &txt, FileView::Auto, false, 4096, true, false),
            Loaded::Text {
                built: Built::Editor(_),
                ..
            }
        ));
    }
}
