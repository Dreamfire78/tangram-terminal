//! OSC 7 (current working directory) detection.
//!
//! `alacritty_terminal` ignores OSC 7, so the parser thread runs the raw
//! output through an [`Osc7Scanner`] as well. Shells announce their directory
//! with `ESC ] 7 ; file://host/path BEL` (or `ST` = `ESC \` as terminator).

/// Longest OSC 7 payload we keep; longer ones are ignored.
const MAX_PAYLOAD: usize = 4096;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Outside an OSC.
    Ground,
    /// Saw ESC.
    Escape,
    /// Inside an OSC, collecting the payload.
    Collect,
    /// Inside an OSC we do not care about (or that is too long).
    Skip,
    /// Saw ESC inside an OSC (expecting `\`).
    OscEscape { skipping: bool },
}

/// Incremental scanner for OSC 7 sequences. Keeps its state across chunks, so
/// a sequence may be split anywhere.
#[derive(Debug)]
pub(crate) struct Osc7Scanner {
    state: State,
    payload: Vec<u8>,
}

impl Default for Osc7Scanner {
    fn default() -> Self {
        Self {
            state: State::Ground,
            payload: Vec::new(),
        }
    }
}

impl Osc7Scanner {
    /// Scans `bytes` and returns the directory of the last complete OSC 7 in
    /// it, if any.
    pub(crate) fn scan(&mut self, bytes: &[u8]) -> Option<String> {
        let mut found = None;
        for &b in bytes {
            if let Some(dir) = self.step(b) {
                found = Some(dir);
            }
        }
        found
    }

    fn step(&mut self, b: u8) -> Option<String> {
        match self.state {
            State::Ground => {
                if b == ESC {
                    self.state = State::Escape;
                }
            }
            State::Escape => {
                self.state = match b {
                    b']' => {
                        self.payload.clear();
                        State::Collect
                    }
                    ESC => State::Escape,
                    _ => State::Ground,
                };
            }
            State::Collect | State::Skip => {
                let skipping = self.state == State::Skip;
                match b {
                    BEL => {
                        self.state = State::Ground;
                        return if skipping { None } else { self.finish() };
                    }
                    ESC => self.state = State::OscEscape { skipping },
                    CAN | SUB => self.state = State::Ground,
                    _ if skipping => {}
                    _ => {
                        self.payload.push(b);
                        // Only OSC 7 is collected; give up early on anything else.
                        let n = self.payload.len();
                        let wanted = (n == 1 && b == b'7') || (n == 2 && b == b';') || n > 2;
                        if !wanted || n > MAX_PAYLOAD {
                            self.payload.clear();
                            self.state = State::Skip;
                        }
                    }
                }
            }
            State::OscEscape { skipping } => {
                if b == b'\\' {
                    self.state = State::Ground;
                    return if skipping { None } else { self.finish() };
                }
                // Any other byte aborts the OSC; the ESC may start a new sequence.
                self.payload.clear();
                self.state = State::Escape;
                return self.step(b);
            }
        }
        None
    }

    fn finish(&mut self) -> Option<String> {
        let payload = std::mem::take(&mut self.payload);
        let uri = payload.strip_prefix(b"7;")?;
        parse_osc7_uri(&String::from_utf8_lossy(uri))
    }
}

/// Extracts the directory from an OSC 7 URI (`file://host/path`).
///
/// The host is ignored. The path is percent-decoded, unless it contains a
/// backslash: that is no URI path but a raw Windows path from cmd.exe's `$P`,
/// which cannot encode anything. A `%` that does not start a valid escape stays
/// as it is. Windows drive paths (`/C:/Users/x`, `/C:\Users\x`, also
/// `/c%3A/...`) become `C:\Users\x`; other paths are returned unchanged (e.g.
/// `/home/x` from a remote Unix shell).
pub fn parse_osc7_uri(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    // Path starts at the first '/' after the host (host may be empty).
    let path = &rest[rest.find('/')?..];
    let decoded = if path.contains('\\') {
        path.to_owned()
    } else {
        percent_decode(path)
    };
    if decoded.is_empty() {
        return None;
    }
    Some(windows_drive_path(&decoded).unwrap_or(decoded))
}

/// `/C:/a/b` or `/C:` -> `C:\a\b` / `C:\`.
fn windows_drive_path(path: &str) -> Option<String> {
    let b = path.as_bytes();
    let is_drive = b.len() >= 3
        && b[0] == b'/'
        && b[1].is_ascii_alphabetic()
        && b[2] == b':'
        && (b.len() == 3 || b[3] == b'/' || b[3] == b'\\');
    if !is_drive {
        return None;
    }
    let mut out = String::with_capacity(path.len());
    out.push(char::from(b[1]).to_ascii_uppercase());
    out.push(':');
    let tail = &path[3..];
    if tail.is_empty() {
        out.push('\\');
    } else {
        out.push_str(&tail.replace('/', "\\"));
    }
    Some(out)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match escaped {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_and_windows_paths() {
        assert_eq!(
            parse_osc7_uri("file://myhost/home/user/dir").as_deref(),
            Some("/home/user/dir")
        );
        assert_eq!(parse_osc7_uri("file:///tmp").as_deref(), Some("/tmp"));
        assert_eq!(
            parse_osc7_uri("file://PC/C:/Users/Me/Documents").as_deref(),
            Some("C:\\Users\\Me\\Documents")
        );
        assert_eq!(parse_osc7_uri("file://PC/d:/").as_deref(), Some("D:\\"));
        assert_eq!(parse_osc7_uri("file:///c:").as_deref(), Some("C:\\"));
        assert_eq!(
            parse_osc7_uri("file://PC/c%3A/Program%20Files/x").as_deref(),
            Some("C:\\Program Files\\x")
        );
    }

    #[test]
    fn cmd_prompt_paths() {
        // cmd.exe: PROMPT $E]7;file:///$P$E\ gives backslashes and no encoding.
        assert_eq!(
            parse_osc7_uri("file:///C:\\Users\\Me\\My Files").as_deref(),
            Some("C:\\Users\\Me\\My Files")
        );
        assert_eq!(parse_osc7_uri("file:///D:\\").as_deref(), Some("D:\\"));
        // Raw paths are not decoded, a literal '%' that is no escape stays.
        assert_eq!(
            parse_osc7_uri("file:///C:\\a%41\\100% done").as_deref(),
            Some("C:\\a%41\\100% done")
        );
        assert_eq!(
            parse_osc7_uri("file:///C:/100% done/x%zz%4").as_deref(),
            Some("C:\\100% done\\x%zz%4")
        );
    }

    #[test]
    fn percent_decoding_utf8() {
        assert_eq!(
            parse_osc7_uri("file://h/home/%C3%A4%20b").as_deref(),
            Some("/home/ä b")
        );
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse_osc7_uri("http://h/x"), None);
        assert_eq!(parse_osc7_uri("file://hostonly"), None);

        // Not a drive: a directory named "c:x" stays as is.
        assert_eq!(parse_osc7_uri("file://h/c:x").as_deref(), Some("/c:x"));
    }

    #[test]
    fn scanner_bel_and_st() {
        let mut s = Osc7Scanner::default();
        assert_eq!(
            s.scan(b"abc\x1b]7;file://h/tmp/a\x07def").as_deref(),
            Some("/tmp/a")
        );
        assert_eq!(
            s.scan(b"\x1b]7;file://h/tmp/b\x1b\\").as_deref(),
            Some("/tmp/b")
        );
        // Last one wins within a chunk.
        assert_eq!(
            s.scan(b"\x1b]7;file://h/1\x07\x1b]7;file://h/2\x07")
                .as_deref(),
            Some("/2")
        );
        assert_eq!(s.scan(b"plain text"), None);
    }

    #[test]
    fn scanner_split_across_chunks() {
        let mut s = Osc7Scanner::default();
        let seq = b"xx\x1b]7;file://host/C:/Work/proj\x1b\\yy";
        for split in 0..seq.len() {
            let (a, b) = seq.split_at(split);
            let first = s.scan(a);
            let second = s.scan(b);
            assert_eq!(
                first.or(second).as_deref(),
                Some("C:\\Work\\proj"),
                "split at {split}"
            );
        }
    }

    #[test]
    fn scanner_ignores_other_oscs() {
        let mut s = Osc7Scanner::default();
        assert_eq!(s.scan(b"\x1b]0;title\x07"), None);
        assert_eq!(s.scan(b"\x1b]77;file://h/x\x07"), None);
        assert_eq!(s.scan(b"\x1b]52;c;aGVsbG8=\x07"), None);
        assert_eq!(s.scan(b"\x1b]7file://h/x\x07"), None);
        // Still works afterwards.
        assert_eq!(s.scan(b"\x1b]7;file://h/ok\x07").as_deref(), Some("/ok"));
    }

    #[test]
    fn scanner_aborts_and_recovers() {
        let mut s = Osc7Scanner::default();
        // CAN aborts the OSC.
        assert_eq!(s.scan(b"\x1b]7;file://h/x\x18\x07"), None);
        // ESC followed by something else aborts and starts a new sequence.
        assert_eq!(
            s.scan(b"\x1b]7;file://h/x\x1b]7;file://h/y\x07").as_deref(),
            Some("/y")
        );
        // CSI sequences are not OSCs.
        assert_eq!(s.scan(b"\x1b[31m7;file://h/z\x07"), None);
    }

    #[test]
    fn scanner_limits_length() {
        let mut s = Osc7Scanner::default();
        let mut seq = b"\x1b]7;file://h/".to_vec();
        seq.extend(std::iter::repeat_n(b'a', MAX_PAYLOAD + 10));
        seq.push(BEL);
        assert_eq!(s.scan(&seq), None);
        assert!(s.payload.capacity() <= MAX_PAYLOAD * 2 + 64);
        assert_eq!(s.scan(b"\x1b]7;file://h/ok\x07").as_deref(), Some("/ok"));
    }
}
