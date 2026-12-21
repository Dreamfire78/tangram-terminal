//! Terminals as another user: what the terminal runs on its PTY and how the program
//! reads it.
//!
//! The terminal runs as the login user (a normal shell channel or a durable session of the login user's daemon);
//! its command is a one-line `sh` script that switches with `sudo -i` or `su -`. Nothing runs as root but sudo/su
//! itself, no socket lands in another user's home, and `tt` is not offered in the target shell.
//!
//! **Stages** ([`Stage`]); a password is only ever on its way while a prompt waits for it:
//! - [`Stage::Probe`] (sudo, no password): `sudo -n -l <shell>` asks the policy without a PAM run. Allowed: the
//!   `OK` marker, then `exec sudo -n -i`. Else the `NEEDPW` marker and exit [`EXIT_NEEDS_PASSWORD`]: the program
//!   gets a password (a remembered one once, or the user's) and starts the next stage.
//! - [`Stage::Sudo`] (password in hand): `sudo -v` with our own prompt `-p` (the `PW` marker). The program sends the
//!   password on the first prompt; a second prompt means it was wrong and the program closes the terminal (one
//!   failed attempt). `-v` refused after the password (no sudo rights): `NOAUTH`, exit [`EXIT_NOT_ALLOWED`]; the
//!   shell not allowed (rules for other commands only): `NOSHELL`, exit [`EXIT_SHELL_REFUSED`]. Then `OK` and
//!   `exec sudo -n -i` (the time stamp of `-v` on this terminal spares a second prompt).
//! - [`Stage::SuCheck`] (durable only): nothing but `NEEDPW`; settles durable or normal before a password is taken.
//! - [`Stage::Su`]: `exec su - <user> --session-command '<OK marker>; exec "$SHELL" -i'` (the login shell reads the profile
//!   once, then the interactive shell starts). su's prompt is its own (localized); a durable session hands a
//!   password to the daemon, which writes it only at a quiet prompt of the session's own process
//!   (`SESSION_SECRET`); a normal shell leaves the typing to the user (nothing can be remembered there).
//!
//! **Markers** are OSC sequences `ESC ] 5379 ; %TANGRAM-RUNAS-<KIND>-<nonce>[:] BEL`. A terminal shows an unknown
//! OSC as nothing, so even an unfiltered replay shows no prompt; [`MarkerFilter`] removes every marker from the
//! output (also of other nonces) and reports those of the current nonce. Neither sh's nor sudo's command line
//! contains a marker as it is printed: sudo makes `%%` one `%`, printf puts the nonce in from a separate argument.
//! Exit codes and markers decide everything; no text of sudo/su is ever read.

use crate::run_as::{nonce, user_word};

/// Exit code of [`Stage::Probe`] when sudo wants a password (or does not allow it; without a password sudo cannot
/// tell).
pub const EXIT_NEEDS_PASSWORD: i32 = 97;
/// Exit code of [`Stage::Sudo`] when `sudo -v` failed without a second prompt (no sudo rights).
pub const EXIT_NOT_ALLOWED: i32 = 96;
/// Exit code of [`Stage::Sudo`] when sudo refuses the target's shell (rules for other commands only).
pub const EXIT_SHELL_REFUSED: i32 = 95;

/// OSC number of the markers.
const OSC: &[u8] = b"\x1b]5379;%TANGRAM-RUNAS-";
/// Longest marker body after [`OSC`] (kind, nonce, `:`), up to the BEL.
const MAX_BODY: usize = 64;
const BEL: u8 = 0x07;

/// What one start of a terminal as another user runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// sudo without a password: allowed → shell, else ask for a password ([`EXIT_NEEDS_PASSWORD`]).
    Probe,
    /// sudo with the password in hand.
    Sudo,
    /// su (the password comes from the daemon or from the user's typing).
    Su,
    /// Before su in a durable session: runs nothing but the `NEEDPW` marker and exit [`EXIT_NEEDS_PASSWORD`], so
    /// the durable question (or a missing helper) is settled before a password is taken.
    SuCheck,
}

/// A marker in the terminal's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Marker {
    /// sudo asks for the password (our `-p` prompt).
    Prompt,
    /// [`Stage::Probe`]: a password is needed.
    NeedsPassword,
    /// The switch worked: the target's shell starts next.
    Ok,
    /// `sudo -v` failed without a second prompt.
    NotAllowed,
    /// sudo refuses the target's shell.
    ShellRefused,
}

impl Marker {
    fn from_kind(kind: &str) -> Option<Self> {
        Some(match kind {
            "PW" => Marker::Prompt,
            "NEEDPW" => Marker::NeedsPassword,
            "OK" => Marker::Ok,
            "NOAUTH" => Marker::NotAllowed,
            "NOSHELL" => Marker::ShellRefused,
            _ => return None,
        })
    }
}

/// One start: the stage, the target user and the nonce its markers carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermStart {
    /// What this start runs.
    pub stage: Stage,
    /// Name of the target user.
    pub user: String,
    /// Random text the markers of this start carry, so that output of the shell cannot fake them.
    pub nonce: String,
}

impl TermStart {
    /// A start with a fresh nonce. `None` if `user` is not a valid target name (`run_as::valid_user`).
    pub fn new(stage: Stage, user: &str) -> Option<Self> {
        user_word(user)?;
        Some(Self {
            stage,
            user: user.to_owned(),
            nonce: nonce(),
        })
    }

    /// The one-line `sh` script (no `'`, no `!`).
    pub fn script(&self) -> Option<String> {
        script(self.stage, &self.user, &self.nonce)
    }

    /// The command of a normal shell channel: `sh -c '<script>'` (the login user's shell runs it).
    pub fn channel_command(&self) -> Option<String> {
        Some(format!("sh -c '{}'", self.script()?))
    }

    /// The command of a durable session (`SESSION_CREATE`): `/bin/sh -c <script>`.
    pub fn session_argv(&self) -> Option<Vec<String>> {
        Some(vec!["/bin/sh".into(), "-c".into(), self.script()?])
    }

    /// A filter that reports this start's markers.
    pub fn filter(&self) -> MarkerFilter {
        MarkerFilter::new(Some(self.nonce.clone()))
    }
}

/// `printf` of a marker in sh (the nonce from its own argument).
fn printf_marker(kind: &str, nonce: &str) -> String {
    format!("printf \"\\033]5379;%%TANGRAM-RUNAS-{kind}-%s\\007\" {nonce}")
}

/// The script of `stage` for target `user` (`None`: a name or nonce not safe for it).
pub fn script(stage: Stage, user: &str, nonce: &str) -> Option<String> {
    let u = user_word(user)?;
    if nonce.is_empty() || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // The target's shell (what `sudo -i` runs), for the policy check without a PAM run.
    let shell =
        format!("s=$(getent passwd {u} 2>/dev/null | cut -d: -f7); [ -n \"$s\" ] || s=/bin/sh");
    let probe = format!("sudo -n -u {u} -l \"$s\" >/dev/null 2>&1 </dev/null");
    let ok = printf_marker("OK", nonce);
    Some(match stage {
        Stage::Probe => format!(
            "{shell}; if {probe}; then {ok}; exec sudo -n -i -u {u}; fi; {}; exit {EXIT_NEEDS_PASSWORD}",
            printf_marker("NEEDPW", nonce)
        ),
        Stage::Sudo => format!(
            // `%%%%`: printf makes `%%` of it, sudo `%`; so the prompt as printed is not in sudo's command line.
            "p=$(printf \"\\033]5379;%%%%TANGRAM-RUNAS-PW-%s:\\007\" {nonce}); \
             sudo -p \"$p\" -u {u} -v || {{ {}; exit {EXIT_NOT_ALLOWED}; }}; \
             {shell}; {probe} || {{ {}; exit {EXIT_SHELL_REFUSED}; }}; {ok}; exec sudo -n -i -u {u}",
            printf_marker("NOAUTH", nonce),
            printf_marker("NOSHELL", nonce),
        ),
        Stage::SuCheck => format!(
            "{}; exit {EXIT_NEEDS_PASSWORD}",
            printf_marker("NEEDPW", nonce)
        ),
        // The command runs in the target's shell (any shell: printf, `;`, `exec` and "$SHELL" work in POSIX
        // shells, fish and csh). `--session-command`, not `-c`: util-linux su starts `-c` in a new session without
        // a terminal (against TIOCSTI), so the interactive shell would have no job control (seen in the GUI check).
        // Here nothing runs behind su on this terminal that a keystroke could be pushed into: su is the session's
        // own process, its end ends the terminal.
        Stage::Su => format!(
            "exec su - {u} --session-command \"printf \\\"\\\\033]5379;%%TANGRAM-RUNAS-OK-%s\\\\007\\\" {nonce}; exec \\\"\\$SHELL\\\" -i\""
        ),
    })
}

/// Removes markers from a terminal's output, also across chunk boundaries, and reports the ones of its nonce.
/// Everything else passes unchanged and in order; only bytes that may start a marker wait for the next chunk.
#[derive(Debug, Clone, Default)]
pub struct MarkerFilter {
    nonce: Option<String>,
    held: Vec<u8>,
}

impl MarkerFilter {
    /// `nonce`: whose markers to report (`None`: only remove them, e.g. a restored session's replay).
    pub fn new(nonce: Option<String>) -> Self {
        Self {
            nonce,
            held: Vec::new(),
        }
    }

    /// Filters one chunk: the bytes for the terminal and the markers of this nonce in order.
    pub fn feed(&mut self, chunk: &[u8]) -> (Vec<u8>, Vec<Marker>) {
        let mut data = std::mem::take(&mut self.held);
        data.extend_from_slice(chunk);
        let mut out = Vec::with_capacity(data.len());
        let mut found = Vec::new();
        let mut i = 0;
        while i < data.len() {
            let Some(rel) = data[i..].iter().position(|&b| b == 0x1b) else {
                out.extend_from_slice(&data[i..]);
                break;
            };
            out.extend_from_slice(&data[i..i + rel]);
            i += rel;
            match self.marker_at(&data[i..]) {
                Scan::Marker(len, m) => {
                    if let Some(m) = m {
                        found.push(m);
                    }
                    i += len;
                }
                Scan::Partial => {
                    self.held = data[i..].to_vec();
                    break;
                }
                Scan::No => {
                    out.push(data[i]);
                    i += 1;
                }
            }
        }
        (out, found)
    }

    /// The output has ended: bytes held back for a marker that did not come.
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }

    /// Whether `s` (starting at an ESC) holds a marker.
    fn marker_at(&self, s: &[u8]) -> Scan {
        let n = s.len().min(OSC.len());
        if s[..n] != OSC[..n] {
            return Scan::No;
        }
        if s.len() < OSC.len() {
            return Scan::Partial;
        }
        let body = &s[OSC.len()..];
        let Some(end) = body.iter().take(MAX_BODY + 1).position(|&b| b == BEL) else {
            return if body.len() <= MAX_BODY && body.iter().all(|b| is_body_byte(*b)) {
                Scan::Partial
            } else {
                Scan::No
            };
        };
        let text = &body[..end];
        if !text.iter().all(|b| is_body_byte(*b)) {
            return Scan::No;
        }
        let text = String::from_utf8_lossy(text);
        let text = text.strip_suffix(':').unwrap_or(&text);
        let Some((kind, nonce)) = text.split_once('-') else {
            return Scan::No;
        };
        let ours = self.nonce.as_deref() == Some(nonce);
        let marker = Marker::from_kind(kind).filter(|_| ours);
        Scan::Marker(OSC.len() + end + 1, marker)
    }
}

fn is_body_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b':'
}

enum Scan {
    /// A whole marker of this many bytes (reported if it is ours and known).
    Marker(usize, Option<Marker>),
    /// May become a marker with more bytes.
    Partial,
    No,
}

/// The target user and the way of a durable session the daemon describes by its start command:
/// `/bin/sh -c <script>` of a [`Stage`] that switches (the daemon joins the argv with spaces). Only our own
/// scripts are recognised, by how they begin; [`Stage::SuCheck`] switches to nobody. `None` for anything else
/// (a login shell, a command of the user's, a foreground program the daemon names instead).
pub fn session_run_as(command: &str) -> Option<(String, crate::Via)> {
    use crate::Via;
    let s = command.strip_prefix("/bin/sh -c ")?;
    let (rest, via) = if let Some(r) = s.strip_prefix("s=$(getent passwd \"") {
        (r, Via::Sudo)
    } else if let Some(r) = s.strip_prefix("exec su - \"") {
        (r, Via::Su)
    } else if s.starts_with("p=$(printf \"\\033]5379;%%%%TANGRAM-RUNAS-PW-%s:\\007\" ") {
        let at = s.find("sudo -p \"$p\" -u \"")?;
        (&s[at + "sudo -p \"$p\" -u \"".len()..], Via::Sudo)
    } else {
        return None;
    };
    // `run_as::user_word`: in double quotes, `\` doubled; a valid name holds no quote.
    let user = rest.get(..rest.find('"')?)?.replace("\\\\", "\\");
    crate::run_as::valid_user(&user).then_some((user, via))
}

#[cfg(test)]
#[path = "term_as_tests.rs"]
mod tests;
