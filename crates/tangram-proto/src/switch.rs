//! `tt sudo` / `tt su`: what the helper of the target user, `tangram-helper bridge` and the program agree on.
//!
//! ```text
//!   tangram-helper tt-shell (target user)  ──marker in the terminal output──▶  program
//!   program ──exec channel, secret on stdin──▶ tangram-helper bridge (login user) ──socket──▶ tt-shell
//! ```
//!
//! * The marker is an OSC sequence no terminal shows ([`Ready`]): the bridge socket, the uid of the target user and
//!   a secret that works for one connection and only for [`SECRET_LIFE`].
//! * The preamble on the bridge socket: the secret ([`SECRET_LEN`] hex digits), the answer [`BRIDGE_OK`], then the
//!   normal helper protocol. Towards the program `bridge` writes one line before it ([`Intro`]): what the login
//!   user's side found out about the other user, never what the other user's helper says about itself. Events of a bridge carry an ID and are acknowledged (`Request::ShellAck`).
//! * Everything in a marker comes from another user: [`Ready::parse`] accepts exactly the form the helper writes.
//!   Markers replayed from the ring of a session must not be used at all (their secret is spent).

use std::fmt;
use std::time::Duration;

use zeroize::Zeroize;

/// How the other user is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchVia {
    /// `tt sudo`: the password of the calling user (or none).
    Sudo,
    /// `tt su`: the password of the target user.
    Su,
}

impl SwitchVia {
    /// The command name (`sudo`/`su`, the same in every language).
    pub fn name(self) -> &'static str {
        match self {
            SwitchVia::Sudo => "sudo",
            SwitchVia::Su => "su",
        }
    }

    /// The way with this [`Self::name`].
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "sudo" => Some(SwitchVia::Sudo),
            "su" => Some(SwitchVia::Su),
            _ => None,
        }
    }
}

/// Start of every marker of a switch.
pub const MARKER: &str = "\x1b]5379;%TANGRAM-TTSUDO-";
/// End of every marker.
pub const MARKER_END: char = '\x07';
/// Hex digits of a secret (32 random bytes).
pub const SECRET_LEN: usize = 64;
/// A secret nobody used is void after this time.
pub const SECRET_LIFE: Duration = Duration::from_secs(10);
/// The answer to the right secret; the helper protocol follows.
pub const BRIDGE_OK: &[u8; 3] = b"OK\n";
/// Folders the helper tries for its own files, in this order.
pub const FOLDERS: [&str; 3] = ["/tmp", "/var/tmp", "/dev/shm"];
/// Name prefix of the folder of `tt-shell` (16 hex digits follow).
pub const SHELL_PREFIX: &str = "tangram-tts.";
/// Name of the bridge socket in that folder.
pub const BRIDGE_SOCKET: &str = "b.sock";

/// Exit codes of `tangram-helper bridge` when it does not come to the helper protocol.
pub mod bridge_exit {
    /// Wrong use, or no complete secret on standard input.
    pub const USAGE: u8 = 2;
    /// The socket does not answer (the helper of the target user is gone).
    pub const NO_CONNECTION: u8 = 10;
    /// The socket belongs to another user than the marker says; nothing was sent.
    pub const OTHER_USER: u8 = 11;
    /// The helper behind the socket does not run below the shell of this session; nothing was sent.
    pub const OTHER_SESSION: u8 = 12;
    /// The secret was refused (wrong, used or too old).
    pub const REFUSED: u8 = 13;
    /// The user database has no name for the uid; nothing was sent.
    pub const NO_NAME: u8 = 14;
    /// After the helper protocol: the bridge was cut, but the helper of the target user still runs. (Exit code 0:
    /// it ended, and with it the shell.)
    pub const CUT: u8 = 15;
}

fn is_hex(s: &str) -> bool {
    s.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Whether `path` is a bridge socket as the helper names them.
pub fn is_bridge_socket(path: &str) -> bool {
    FOLDERS.iter().any(|base| {
        path.strip_prefix(base)
            .and_then(|p| p.strip_prefix('/'))
            .and_then(|p| p.strip_prefix(SHELL_PREFIX))
            .and_then(|p| p.strip_suffix(BRIDGE_SOCKET))
            .and_then(|p| p.strip_suffix('/'))
            .is_some_and(|id| id.len() == 16 && is_hex(id))
    })
}

/// The marker "the helper of the target user waits for a bridge".
#[derive(Clone, PartialEq, Eq)]
pub struct Ready {
    /// Path of the bridge socket.
    pub socket: String,
    /// uid of the target user.
    pub uid: u32,
    /// The one-time secret, [`SECRET_LEN`] hex digits.
    pub secret: String,
}

impl Ready {
    /// The marker as written to the terminal.
    pub fn to_marker(&self) -> String {
        format!(
            "{MARKER}READY;{};{};{}{MARKER_END}",
            self.socket, self.uid, self.secret
        )
    }

    /// Reads the text between [`MARKER`] and [`MARKER_END`]; `None`: not exactly what the helper writes.
    pub fn parse(body: &str) -> Option<Self> {
        let mut fields = body.strip_prefix("READY;")?.split(';');
        let (socket, uid, secret) = (fields.next()?, fields.next()?, fields.next()?);
        let digits = !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit());
        if fields.next().is_some()
            || !is_bridge_socket(socket)
            || !digits
            || secret.len() != SECRET_LEN
            || !is_hex(secret)
        {
            return None;
        }
        Some(Self {
            socket: socket.to_owned(),
            uid: uid.parse().ok()?,
            secret: secret.to_owned(),
        })
    }
}

impl fmt::Debug for Ready {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ready")
            .field("socket", &self.socket)
            .field("uid", &self.uid)
            .finish_non_exhaustive()
    }
}

impl Drop for Ready {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

/// The line `tangram-helper bridge` writes to the program before the helper protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Intro {
    /// Name of the target user, from the user database for the uid the kernel reported for the socket.
    pub user: String,
    /// The outermost switch between the shell of the session and the target user.
    pub via: SwitchVia,
}

impl Intro {
    /// Longest line, with its end.
    pub const MAX: usize = 512;
    const START: &'static str = "TANGRAM-BRIDGE 1 ";

    /// The line, with its end; `None`: the name would not be read back.
    pub fn to_line(&self) -> Option<String> {
        let line = format!("{}{} {}", Self::START, self.via.name(), self.user);
        (line.len() < Self::MAX && Self::parse(&line).as_ref() == Some(self)).then(|| line + "\n")
    }

    /// Reads a line without its end.
    pub fn parse(line: &str) -> Option<Self> {
        let (via, user) = line.strip_prefix(Self::START)?.split_once(' ')?;
        let via = SwitchVia::from_name(via)?;
        if user.is_empty() || user.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return None;
        }
        Some(Self {
            user: user.to_owned(),
            via,
        })
    }
}

/// The marker in front of a password prompt: `PW-<nonce>;<sudo|su>;<target>`. It is a claim of whoever wrote the
/// output: it says what to ask the session daemon for, the daemon looks for itself what waits for a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    /// Hex digits; the same for the repeated questions of one sudo.
    pub nonce: String,
    /// Which password is asked for.
    pub via: SwitchVia,
    /// The target user as in the command, `root` if it names none; never empty. The last field, so a `;` in it does
    /// not matter.
    pub target: String,
}

impl Prompt {
    /// Longest target in a marker.
    pub const MAX_TARGET: usize = 128;

    /// Reads the text between [`MARKER`] and [`MARKER_END`]; `None`: not exactly what the helper writes, or a prompt
    /// without kind and target.
    pub fn parse(body: &str) -> Option<Self> {
        let mut fields = body.strip_prefix("PW-")?.splitn(3, ';');
        let (nonce, via, target) = (fields.next()?, fields.next()?, fields.next()?);
        let via = SwitchVia::from_name(via)?;
        let ok = (1..=32).contains(&nonce.len())
            && is_hex(nonce)
            && (1..=Self::MAX_TARGET).contains(&target.len())
            && target.bytes().all(|b| b.is_ascii_graphic());
        ok.then(|| Self {
            nonce: nonce.to_owned(),
            via,
            target: target.to_owned(),
        })
    }
}

/// The marker in front of the password prompt of sudo or su ([`Prompt`]); `nonce` tells two prompts apart. A target
/// that does not fit (spaces, not ASCII, too long) is left out with the kind: the program then offers nothing.
pub fn password_marker(nonce: &str, via: SwitchVia, target: &str) -> String {
    let body = format!("PW-{nonce};{};{target}", via.name());
    if Prompt::parse(&body).is_some() {
        format!("{MARKER}{body}{MARKER_END}")
    } else {
        format!("{MARKER}PW-{nonce}{MARKER_END}")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn ready() -> Ready {
        Ready {
            socket: "/tmp/tangram-tts.0123456789abcdef/b.sock".into(),
            uid: 1001,
            secret: "ab".repeat(32),
        }
    }

    fn body(marker: &str) -> &str {
        marker
            .strip_prefix(MARKER)
            .and_then(|m| m.strip_suffix(MARKER_END))
            .unwrap()
    }

    #[test]
    fn a_marker_roundtrips_and_debug_hides_the_secret() {
        let r = ready();
        assert_eq!(Ready::parse(body(&r.to_marker())), Some(r.clone()));
        assert!(!format!("{r:?}").contains("abab"));
    }

    #[test]
    fn the_line_before_the_protocol_roundtrips() {
        for (user, via) in [("root", SwitchVia::Sudo), ("EXAMPLE\\ora", SwitchVia::Su)] {
            let i = Intro {
                user: user.into(),
                via,
            };
            let line = i.to_line().unwrap();
            assert_eq!(Intro::parse(line.strip_suffix('\n').unwrap()), Some(i));
        }
        for user in ["", "a b", "a\nb", &"x".repeat(Intro::MAX)] {
            let i = Intro {
                user: user.into(),
                via: SwitchVia::Su,
            };
            assert_eq!(i.to_line(), None, "{user:?}");
        }
        for line in [
            "",
            "TANGRAM-BRIDGE 1 doas x",
            "TANGRAM-BRIDGE 2 su x",
            "su x",
        ] {
            assert_eq!(Intro::parse(line), None, "{line:?}");
        }
    }

    #[test]
    fn a_prompt_names_kind_and_target() {
        for (via, target) in [
            (SwitchVia::Sudo, "root"),
            (SwitchVia::Su, "EXAMPLE\\ora"),
            (SwitchVia::Su, "a;b%c"),
        ] {
            let m = password_marker("00ff", via, target);
            let p = Prompt {
                nonce: "00ff".into(),
                via,
                target: target.into(),
            };
            assert_eq!(Prompt::parse(body(&m)), Some(p));
        }
        // What does not fit: a marker all the same, so it is taken out of the output.
        let long = "x".repeat(Prompt::MAX_TARGET + 1);
        for target in ["", "a b", "a\x07b", "j\u{fc}rgen", &long] {
            let m = password_marker("00ff", SwitchVia::Su, target);
            assert_eq!(body(&m), "PW-00ff", "{target:?}");
        }
        for bad in [
            "PW-00ff",
            "PW-;su;x",
            "PW-0g;su;x",
            "PW-00;doas;x",
            "PW-00;su",
            "PW-00;su;",
            "READY;su;x",
        ] {
            assert_eq!(Prompt::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_the_exact_form_is_accepted() {
        let ok = ready();
        let with = |socket: &str, uid: &str, secret: &str| {
            Ready::parse(&format!("READY;{socket};{uid};{secret}"))
        };
        assert!(with(&ok.socket, "1001", &ok.secret).is_some());
        for socket in [
            "/home/x/b.sock",
            "/tmp/tangram-tts.0123456789abcdef/../b.sock",
            "/tmp/tangram-tts.0123456789abcde/b.sock",
            "/tmp/tangram-tts.0123456789abcdeg/b.sock",
            "/tmp/tangram-tts.0123456789abcdef/p/tt.sock",
            "/tmp/tangram-tts.$(id)56789abcdef/b.sock",
            "tangram-tts.0123456789abcdef/b.sock",
            "",
        ] {
            assert!(with(socket, "1001", &ok.secret).is_none(), "{socket}");
        }
        for uid in ["", "-1", "+1", "4294967296", "0x1", "1 "] {
            assert!(with(&ok.socket, uid, &ok.secret).is_none(), "{uid}");
        }
        for secret in ["", "ab", &"AB".repeat(32), &"zz".repeat(32)] {
            assert!(with(&ok.socket, "1", secret).is_none(), "{secret}");
        }
        assert!(Ready::parse(&format!("{};x", body(&ok.to_marker()))).is_none());
        assert!(Ready::parse("PW-00").is_none());
    }
}
