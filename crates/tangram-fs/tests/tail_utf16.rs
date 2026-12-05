//! UTF-16 handling of tail/follow; everything happens below the system temp directory.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tangram_fs::*;

struct TempDir(tangram_testutil::TestDir);

impl TempDir {
    fn new(tag: &str) -> Self {
        Self(tangram_testutil::TestDir::new(&format!("fs-t16-{tag}")))
    }
    fn s(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

fn utf16_bytes(text: &str, big: bool, bom: bool) -> Vec<u8> {
    let mut v = Vec::new();
    if bom {
        v.extend_from_slice(if big { &[0xFE, 0xFF] } else { &[0xFF, 0xFE] });
    }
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
fn tail_decodes_utf16_with_bom() {
    let t = TempDir::new("bom");
    let fs = LocalFs::new();
    for big in [false, true] {
        let p = t.s(if big { "be.log" } else { "le.log" });
        let mut content = String::new();
        for i in 1..=3000 {
            content.push_str(&format!("line {i} äö €\r\n"));
        }
        let bytes = utf16_bytes(&content, big, true);
        std::fs::write(&p, &bytes).unwrap();
        let c = fs.read_tail(&p, 2, 1 << 20).unwrap();
        assert_eq!(c.text, "line 2999 äö €\r\nline 3000 äö €\r\n");
        assert!(c.wide);
        assert_eq!(c.end, bytes.len() as u64);
        assert_eq!(c.start % 2, 0);
        assert_eq!(c.end - c.start, 2 * c.text.encode_utf16().count() as u64);
        // everything: starts with the BOM character at offset 0
        let all = fs.read_tail(&p, 100_000, 1 << 24).unwrap();
        assert_eq!(all.start, 0);
        assert_eq!(all.text, format!("\u{FEFF}{content}"));
        // byte limit (odd on purpose): the result is an aligned suffix
        let small = fs.read_tail(&p, 100_000, 101).unwrap();
        assert!(small.end - small.start <= 100 && !small.text.is_empty());
        assert!(content.ends_with(&small.text));
        // page by offset
        match fs.read_appended(&p, 0, 1000).unwrap() {
            Appended::Data(d) => {
                assert!(d.wide && d.end == 1000);
                assert!(d.text.starts_with("\u{FEFF}line 1 "));
            }
            Appended::Truncated { .. } => panic!("not truncated"),
        }
    }
}

#[test]
fn tail_does_not_split_surrogate_pairs() {
    let t = TempDir::new("pairs");
    let fs = LocalFs::new();
    let p = t.s("emoji.log");
    let bytes = utf16_bytes("ab😀\n", false, true); // BOM, a, b, D83D, DE00, \n
    // cut after the high surrogate: 2 + 2*3 = 8 bytes
    std::fs::write(&p, &bytes[..8]).unwrap();
    match fs.read_appended(&p, 0, 1 << 20).unwrap() {
        Appended::Data(d) => {
            assert_eq!(d.text, "\u{FEFF}ab");
            assert_eq!(d.end, 6);
        }
        Appended::Truncated { .. } => panic!("not truncated"),
    }
    assert_eq!(fs.read_tail(&p, 5, 1000).unwrap().end, 6);
    std::fs::write(&p, &bytes).unwrap();
    match fs.read_appended(&p, 6, 1 << 20).unwrap() {
        Appended::Data(d) => {
            assert_eq!(d.text, "😀\n");
            assert_eq!(d.end, bytes.len() as u64);
        }
        Appended::Truncated { .. } => panic!("not truncated"),
    }
    // a byte limit that would start inside the pair skips the low half
    let c = fs.read_tail(&p, 5, 4).unwrap();
    assert_eq!(c.text, "\n");
    assert_eq!(c.start, bytes.len() as u64 - 2);
}

#[test]
fn follow_utf16_appends_in_odd_pieces() {
    let t = TempDir::new("follow");
    let fs = LocalFs::new();
    let p = t.s("grow.log");
    std::fs::write(&p, utf16_bytes("one\r\n", false, true)).unwrap();
    let (tx, rx) = mpsc::channel();
    let opts = FollowOptions {
        interval: Duration::from_millis(20),
        ..FollowOptions::default()
    };
    let _h = fs.follow(&p, opts, tx).unwrap();
    let mut seen = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while seen.is_empty() && Instant::now() < deadline {
        if let Ok(FollowEvent::Data(c)) = rx.recv_timeout(Duration::from_millis(100)) {
            seen.push_str(&c.text);
        }
    }
    // append byte by byte so that chunk borders hit units and surrogate pairs
    let more = utf16_bytes("t😀o\r\n", false, false);
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    for b in &more {
        f.write_all(&[*b]).unwrap();
        f.flush().unwrap();
        std::thread::sleep(Duration::from_millis(40));
        while let Ok(ev) = rx.try_recv() {
            if let FollowEvent::Data(c) = ev {
                assert_eq!(c.start % 2, 0);
                assert!(!c.text.contains('\u{FFFD}'), "split: {:?}", c.text);
                seen.push_str(&c.text);
            }
        }
    }
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end && !seen.ends_with("o\r\n") {
        if let Ok(FollowEvent::Data(c)) = rx.recv_timeout(Duration::from_millis(100)) {
            seen.push_str(&c.text);
        }
    }
    assert_eq!(seen, "\u{FEFF}one\r\nt😀o\r\n");
}
