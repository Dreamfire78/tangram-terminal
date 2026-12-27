//! `tt` in remote shells: `tt view <path>`, `tt edit <file>` and `tt help` as a
//! small client of the helper.
//!
//! ```text
//!   remote shell                      helper (started by the program)        program
//!   tt view /var/log  ──socket──▶  checks the path itself  ──EVENT──▶  opens a remote view
//!   (tangram-helper tt …)             answers ok / error                  (only views, never runs anything)
//! ```
//!
//! * This module is platform-neutral (command line, path resolution, wire form of the local request and reply,
//!   checks, rate limit) and tested everywhere; `unix` has the socket server and client, the `shell` launcher and
//!   the `bin/tt` link.
//! * The socket lives in `~/.tangram/run/` (0700, checked with `lstat`), is named after the SSH connection
//!   (`SSH_CONNECTION` is the same for the shell and the helper of one connection) and accepts only the own user
//!   (`SO_PEERCRED`). No TCP, no open ports.
//! * The helper never trusts the client: it resolves nothing, but looks at the (absolute) path itself with its
//!   own `stat` and sends only what it found. Paths of the request are limited ([`MAX_PATH`]).

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};
use tangram_fs::{ErrorKind, FileSystem, PathStyle};
use tangram_i18n::{Text, t};
use tangram_proto::shell::{MAX_PATH, OpenMode, PanelKind, ShellEvent};
use tangram_proto::wire::{DecodeResult, Decoder, Encoder, Wire};

#[cfg(unix)]
pub mod bridge;
#[cfg(unix)]
pub(crate) mod line;
#[cfg(unix)]
pub(crate) mod proc;
pub mod stream;
#[cfg(unix)]
pub mod switch;
#[cfg(unix)]
pub mod target;
#[cfg(unix)]
pub mod unix;

/// Version of the local request/reply messages.
pub const VERSION: u8 = 1;
/// Largest local message.
pub const MAX_MESSAGE: usize = 64 * 1024;
/// How long either side waits for the other on the local socket.
pub const IO_TIMEOUT: Duration = Duration::from_secs(4);

// ----- command line ----------------------------------------------------------------------------------------

pub use tangram_proto::tt_cli::{Cli, Usage};
use tangram_proto::tt_cli::{mode_name, parse};

/// The words of a wrong use of `tt` (in the shell's language): the line for the user, then the short usage
/// (exit code 2).
pub trait UsageText {
    /// The line for the user and the short usage, in the language of the shell.
    fn text(&self) -> String;
}

impl UsageText for Usage {
    fn text(&self) -> String {
        let line = match self {
            Usage::Hint => None,
            Usage::UnknownCommand { command } => {
                Some(t::tt::usage_unknown_command(Text::data(command.as_str())))
            }
            Usage::MissingPath { mode } => Some(t::tt::usage_missing_path(mode_name(*mode))),
            Usage::OnePath { mode } => Some(t::tt::usage_one_path(mode_name(*mode))),
            Usage::MissingCommand => Some(t::tt_stream::usage_missing_command()),
            Usage::Switch => return t::tt_switch::usage().resolve(),
            // The name as typed (`tt mon x` says `tt mon`).
            Usage::NoArguments { command, .. } => {
                Some(t::tt::usage_no_arguments(Text::data(command.as_str())))
            }
        };
        let usage = t::tt::usage().resolve();
        match line {
            Some(l) => format!("{}\n{usage}", l.resolve()),
            None => usage,
        }
    }
}

/// The help of `tt` in a remote shell, in the current language; `host` is where the shell runs (`None`:
/// unknown).
pub fn help_text(host: Option<&str>) -> String {
    let host = host.map_or_else(t::tt::this_host, Text::data);
    t::tt::help(host).resolve()
}

/// The line of `tt --version`: the version of this helper (the program's version it was built with).
pub fn version_text() -> String {
    t::tt::version(Text::data(env!("CARGO_PKG_VERSION"))).resolve()
}

/// Parses the arguments after `tt` (without the program name), standard input being a terminal.
pub fn parse_args(args: &[String]) -> Cli {
    parse_args_piped(args, false)
}

/// Parses the arguments after `tt` with the shared grammar ([`tangram_proto::tt_cli`]); `piped`: standard input
/// is not a terminal (`befehl | tt view`).
pub fn parse_args_piped(args: &[String], piped: bool) -> Cli {
    parse(args, &|| piped)
}

/// The path as typed, made absolute against the caller's working directory (`~` is `home`; `.` and `..` are
/// resolved without touching the disk).
pub fn resolve(arg: &str, cwd: &str, home: Option<&str>) -> Result<String, TtError> {
    let invalid = || TtError::InvalidArg {
        path: arg.to_owned(),
    };
    if arg.contains('\0') {
        return Err(invalid());
    }
    let path = PathStyle::Posix
        .normalize(arg, Some(cwd), home)
        .map_err(|_| invalid())?;
    if path.len() > MAX_PATH {
        return Err(TtError::TooLong);
    }
    Ok(path)
}

// ----- errors ----------------------------------------------------------------------------------------------

/// Why a `tt` call failed. The helper sends it to `tt` as a code with parameters ([`encode_reply`]); `tt` words
/// it in the language of its own shell ([`TtError::text`]), so the helper (started by the program, with the
/// environment of an exec channel) never needs to know that language. `Display` is English: the fallback text
/// sent along for an older `tt`, which prints the text it gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtError {
    /// The typed path is no path (NUL, cannot be normalized). Local.
    InvalidArg {
        /// The path as typed.
        path: String,
    },
    /// The path is longer than [`MAX_PATH`]. Local.
    TooLong,
    /// The working directory cannot be read. Local.
    NoCwd {
        /// The system's message.
        detail: String,
    },
    /// No home folder, so no socket. Local.
    NoHome,
    /// No socket: Tangram has no helper for this connection. Local.
    NotConnected,
    /// Connecting to the socket failed otherwise. Local.
    NoSocket {
        /// The system's message.
        detail: String,
    },
    /// The socket belongs to another user. Local.
    ForeignSocket {
        /// The system's message.
        detail: String,
    },
    /// Sending the request failed. Local.
    SendFailed {
        /// The system's message.
        detail: String,
    },
    /// No answer in time. Local.
    NoAnswer,
    /// Reading the answer failed. Local.
    NoReply {
        /// The system's message.
        detail: String,
    },
    /// The answer could not be decoded. Local.
    BadReply {
        /// What could not be decoded.
        detail: String,
    },
    /// The answer has another message version. Local.
    OtherVersion,
    /// The request could not be decoded (code 1).
    BadRequest {
        /// What could not be decoded.
        detail: String,
    },
    /// Empty, NUL or too long path in the request (code 2).
    InvalidPath,
    /// Not an absolute path (code 3).
    NotAbsolute {
        /// The path as sent.
        path: String,
    },
    /// Rate limit (code 4).
    TooMany,
    /// The path does not exist (code 5).
    NotFound {
        /// The path that does not exist.
        path: String,
    },
    /// No permission to look at the path (code 6).
    Denied {
        /// The path that was refused.
        path: String,
    },
    /// Looking at the path failed otherwise (code 7).
    Unreadable {
        /// The path that could not be looked at.
        path: String,
        /// The system's message.
        detail: String,
    },
    /// `edit` of a folder (code 8).
    IsDir {
        /// The folder.
        path: String,
    },
    /// The program is no longer connected to the helper (code 9).
    Gone,
    /// The request could not be read from the socket (code 10).
    RequestUnreadable {
        /// The system's message.
        detail: String,
    },
    /// The program connected to the helper does not take output streams (an older version; code 11).
    NoStreams,
    /// Too many output streams at the same time (code 12).
    TooManyStreams,
    /// The helper does not know output streams (it answered a stream request as a bad request). Local.
    HelperTooOld,
    /// An older helper's own words (sent before codes existed, German), shown as they are.
    Legacy(String),
    /// A code this `tt` does not know (a newer helper): its fallback text, shown as it is.
    Unknown {
        /// The code of the error as the helper sent it.
        code: u16,
        /// The fallback text of the helper.
        text: String,
    },
    /// The program connected to the helper does not know this command (an older version; code 13).
    ProgramTooOld,
    /// The folder of a new file is a file (code 14).
    NotAFolder {
        /// The folder that is a file.
        path: String,
    },
    /// The helper that is running did not understand the command (it is older than this `tt`). Local.
    HelperLacksCommand,
}

impl TtError {
    /// The code of an error the helper sends; `None` for local ones and `Legacy`.
    pub fn code(&self) -> Option<u16> {
        Some(match self {
            TtError::BadRequest { .. } => 1,
            TtError::InvalidPath => 2,
            TtError::NotAbsolute { .. } => 3,
            TtError::TooMany => 4,
            TtError::NotFound { .. } => 5,
            TtError::Denied { .. } => 6,
            TtError::Unreadable { .. } => 7,
            TtError::IsDir { .. } => 8,
            TtError::Gone => 9,
            TtError::RequestUnreadable { .. } => 10,
            TtError::NoStreams => 11,
            TtError::TooManyStreams => 12,
            TtError::ProgramTooOld => 13,
            TtError::NotAFolder { .. } => 14,
            TtError::Unknown { code, .. } => *code,
            _ => return None,
        })
    }

    /// The parameters sent with the code, in a fixed order per code.
    fn params(&self) -> Vec<&str> {
        match self {
            TtError::BadRequest { detail } | TtError::RequestUnreadable { detail } => {
                vec![detail]
            }
            TtError::NotAbsolute { path }
            | TtError::NotFound { path }
            | TtError::Denied { path }
            | TtError::NotAFolder { path }
            | TtError::IsDir { path } => vec![path],
            TtError::Unreadable { path, detail } => vec![path, detail],
            _ => Vec::new(),
        }
    }

    /// The error of a code with its parameters; `text` is the fallback text sent along. A code this `tt` does not
    /// know, or a known one with too few parameters, gives [`TtError::Unknown`]. Extra parameters (a newer
    /// helper) are ignored.
    fn from_code(code: u16, params: Vec<String>, text: String) -> Self {
        let mut p = params.into_iter();
        let e = match code {
            1 => p.next().map(|detail| TtError::BadRequest { detail }),
            2 => Some(TtError::InvalidPath),
            3 => p.next().map(|path| TtError::NotAbsolute { path }),
            4 => Some(TtError::TooMany),
            5 => p.next().map(|path| TtError::NotFound { path }),
            6 => p.next().map(|path| TtError::Denied { path }),
            7 => p
                .next()
                .zip(p.next())
                .map(|(path, detail)| TtError::Unreadable { path, detail }),
            8 => p.next().map(|path| TtError::IsDir { path }),
            9 => Some(TtError::Gone),
            10 => p.next().map(|detail| TtError::RequestUnreadable { detail }),
            11 => Some(TtError::NoStreams),
            12 => Some(TtError::TooManyStreams),
            13 => Some(TtError::ProgramTooOld),
            14 => p.next().map(|path| TtError::NotAFolder { path }),
            // No code: the text is all there is.
            0 => return TtError::Legacy(text),
            _ => None,
        };
        e.unwrap_or(TtError::Unknown { code, text })
    }

    /// The words for the user, in the current language (`tt` sets the language of its shell).
    pub fn text(&self) -> Text {
        let d = |s: &str| Text::data(s);
        match self {
            TtError::InvalidArg { path } => t::tt::invalid_path_arg(d(path)),
            TtError::TooLong => t::tt::path_too_long(),
            TtError::NoCwd { detail } => t::tt::no_cwd(d(detail)),
            TtError::NoHome => t::tt::no_home(),
            TtError::NotConnected => t::tt::not_connected(),
            TtError::NoSocket { detail } => t::tt::no_socket(d(detail)),
            TtError::ForeignSocket { detail } => t::tt::foreign_socket(d(detail)),
            TtError::SendFailed { detail } => t::tt::send_failed(d(detail)),
            TtError::NoAnswer => t::tt::no_answer(),
            TtError::NoReply { detail } => t::tt::no_reply(d(detail)),
            TtError::BadReply { detail } => t::tt::bad_reply(d(detail)),
            TtError::OtherVersion => t::tt::other_version(),
            TtError::BadRequest { detail } => t::tt::bad_request(d(detail)),
            TtError::InvalidPath => t::tt::invalid_path(),
            TtError::NotAbsolute { path } => t::tt::not_absolute(d(path)),
            TtError::TooMany => t::tt::too_many(),
            TtError::NotFound { path } => t::tt::not_found(d(path)),
            TtError::Denied { path } => t::tt::denied(d(path)),
            TtError::Unreadable { path, detail } => t::tt::unreadable(d(detail), d(path)),
            TtError::IsDir { path } => t::tt::is_dir(d(path)),
            TtError::Gone => t::tt::gone(),
            TtError::RequestUnreadable { detail } => t::tt::request_unreadable(d(detail)),
            TtError::NoStreams => t::tt_stream::no_streams(),
            TtError::TooManyStreams => t::tt_stream::too_many_streams(),
            TtError::HelperTooOld => t::tt_stream::helper_too_old(),
            TtError::ProgramTooOld => t::tt::program_too_old(),
            TtError::NotAFolder { path } => t::tt::not_a_folder(d(path)),
            TtError::HelperLacksCommand => t::tt::helper_lacks_command(),
            TtError::Legacy(text) => d(text),
            TtError::Unknown { text, .. } => t::tt::unknown(d(text)),
        }
    }
}

/// English, for an older `tt` (see [`TtError`]) and diagnostics.
impl fmt::Display for TtError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TtError::InvalidArg { path } => write!(f, "invalid path: \"{path}\""),
            TtError::TooLong => f.write_str("the path is too long"),
            TtError::NoCwd { detail } => write!(f, "the current folder cannot be read: {detail}"),
            TtError::NoHome => f.write_str("no home folder"),
            TtError::NotConnected => {
                f.write_str("Tangram Terminal is not connected to the helper of this connection")
            }
            TtError::NoSocket { detail } => {
                write!(f, "no connection to Tangram Terminal: {detail}")
            }
            TtError::ForeignSocket { detail } => {
                write!(f, "the socket does not belong to the own user ({detail})")
            }
            TtError::SendFailed { detail } => write!(f, "sending failed: {detail}"),
            TtError::NoAnswer => f.write_str("Tangram Terminal does not answer"),
            TtError::NoReply { detail } => write!(f, "no answer from Tangram Terminal: {detail}"),
            TtError::BadReply { detail } => write!(f, "invalid answer of the helper: {detail}"),
            TtError::OtherVersion => f.write_str("answer of another version of the helper"),
            TtError::BadRequest { detail } => write!(f, "invalid request: {detail}"),
            TtError::InvalidPath => f.write_str("invalid path"),
            TtError::NotAbsolute { path } => write!(f, "\"{path}\" is not an absolute path"),
            TtError::TooMany => {
                f.write_str("too many requests in a short time; please wait a moment")
            }
            TtError::NotFound { path } => write!(f, "\"{path}\" does not exist"),
            TtError::Denied { path } => write!(f, "\"{path}\" cannot be read: access denied"),
            TtError::Unreadable { path, detail } => {
                write!(f, "\"{path}\" cannot be read: {detail}")
            }
            TtError::IsDir { path } => write!(
                f,
                "\"{path}\" is a folder; only files can be edited (tt view opens folders)"
            ),
            TtError::Gone => f.write_str("Tangram Terminal is no longer connected to the helper"),
            TtError::RequestUnreadable { detail } => write!(f, "request not readable: {detail}"),
            TtError::NoStreams => f.write_str(
                "the program connected to this helper does not take output streams (older version)",
            ),
            TtError::TooManyStreams => f.write_str("too many output streams at the same time"),
            TtError::HelperTooOld => f.write_str("the helper does not know output streams"),
            TtError::ProgramTooOld => f.write_str(
                "the program connected to this helper does not know this command (older version)",
            ),
            TtError::NotAFolder { path } => write!(
                f,
                "\"{path}\" is not a folder; the new file cannot be created there"
            ),
            TtError::HelperLacksCommand => {
                f.write_str("the running helper does not know this command (older version)")
            }
            TtError::Legacy(text) | TtError::Unknown { text, .. } => f.write_str(text),
        }
    }
}

// ----- the local request and reply -------------------------------------------------------------------------

/// What the `tt` client sends to the helper: version, mode, absolute path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// View or edit.
    pub mode: OpenMode,
    /// Absolute path.
    pub path: String,
}

impl Wire for Request {
    fn encode(&self, e: &mut Encoder) {
        e.u8(VERSION);
        e.u8(self.mode.code());
        e.str(&self.path);
    }

    fn decode(d: &mut Decoder<'_>) -> DecodeResult<Self> {
        let v = d.u8()?;
        if v != VERSION {
            return Err(tangram_proto::wire::DecodeError::UnknownTag {
                what: "tt request version",
                tag: v.into(),
            });
        }
        let m = d.u8()?;
        let mode = OpenMode::from_code(m).ok_or(tangram_proto::wire::DecodeError::UnknownTag {
            what: "open mode",
            tag: m.into(),
        })?;
        Ok(Request {
            mode,
            path: d.str()?,
        })
    }
}

/// Mode byte of a panel request (after the version; 1 and 2 are `view`/`edit`, 3 a stream).
pub const MODE_PANEL: u8 = 4;

/// The request of `tt monitor|procs|ps`: no path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelRequest {
    /// Which panel to open.
    pub kind: PanelKind,
}

impl PanelRequest {
    /// The encoded request, without the length prefix of [`write_message`].
    pub fn to_bytes(self) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u8(VERSION);
        e.u8(MODE_PANEL);
        e.u8(self.kind.code());
        e.into_bytes()
    }

    /// `None`: not a panel request.
    pub fn from_bytes(bytes: &[u8]) -> Option<DecodeResult<Self>> {
        if bytes.len() < 2 || bytes[1] != MODE_PANEL {
            return None;
        }
        let mut d = Decoder::new(bytes);
        Some((|| {
            let v = d.u8()?;
            if v != VERSION {
                return Err(tangram_proto::wire::DecodeError::UnknownTag {
                    what: "tt request version",
                    tag: v.into(),
                });
            }
            d.u8()?;
            let k = d.u8()?;
            let kind =
                PanelKind::from_code(k).ok_or(tangram_proto::wire::DecodeError::UnknownTag {
                    what: "panel kind",
                    tag: k.into(),
                })?;
            Ok(Self { kind })
        })())
    }
}

/// Mode byte of the question of `tt sudo` / `tt su`: does the program know how to follow a switch?
pub const MODE_SWITCH: u8 = 5;

/// The question before a switch: version and mode, nothing else.
pub fn switch_question() -> Vec<u8> {
    vec![VERSION, MODE_SWITCH]
}

/// What the connected program takes (`HELLO.accepts`): `tt` refuses the rest instead of losing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepts {
    /// Output streams (`shell.stream`).
    pub streams: bool,
    /// Panels and new files (`shell.panels`).
    pub panels: bool,
    /// Shells of another user (`shell.switch`).
    pub switch: bool,
}

impl Accepts {
    /// Everything this helper knows.
    pub const ALL: Self = Self {
        streams: true,
        panels: true,
        switch: true,
    };

    /// From the capabilities the program named.
    pub fn of(named: &[String]) -> Self {
        let has = |c: &str| named.iter().any(|a| a == c);
        Self {
            streams: has(tangram_proto::caps::SHELL_STREAM),
            panels: has(tangram_proto::caps::SHELL_PANELS),
            switch: has(tangram_proto::caps::SHELL_SWITCH),
        }
    }
}

/// The helper's answer: `Ok(())` or why not.
pub type Reply = Result<(), TtError>;

/// `u8` version, `bool` ok; on an error: `str` fallback text (English; all an older `tt` reads and prints), then
/// `u16` code and a list of `str` parameters (an older `tt` ignores bytes after the text). An error
/// without a code (only local ones have none) is sent as code 0, which every `tt` shows by its text.
pub fn encode_reply(r: &Reply) -> Vec<u8> {
    let mut e = Encoder::new();
    e.u8(VERSION);
    match r {
        Ok(()) => e.bool(true),
        Err(err) => {
            e.bool(false);
            e.str(&err.to_string());
            e.u16(err.code().unwrap_or(0));
            e.list(&err.params(), |e, p| e.str(p));
        }
    }
    e.into_bytes()
}

/// Reads an answer. An answer of an older helper (text only, no code) is [`TtError::Legacy`]; an unknown code is
/// [`TtError::Unknown`]. The outer error is an answer that cannot be read at all.
pub fn decode_reply(bytes: &[u8]) -> Result<Reply, TtError> {
    let mut d = Decoder::new(bytes);
    let bad = |e: tangram_proto::wire::DecodeError| TtError::BadReply {
        detail: e.to_string(),
    };
    if d.u8().map_err(bad)? != VERSION {
        return Err(TtError::OtherVersion);
    }
    if d.bool().map_err(bad)? {
        return Ok(Ok(()));
    }
    let text = d.str().map_err(bad)?;
    if d.remaining() == 0 {
        return Ok(Err(TtError::Legacy(text)));
    }
    let code = d.u16().map_err(bad)?;
    let params = d.list(|d| d.str()).map_err(bad)?;
    Ok(Err(TtError::from_code(code, params, text)))
}

// One message: `u32` length (little endian), then the payload.
/// Writes one message: `u32` length (little endian), then `payload`; refuses payloads over the limit.
pub fn write_message(w: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "message too large",
        ));
    }
    let len = u32::try_from(payload.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// Reads one message written by [`write_message`].
pub fn read_message(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

// ----- checks ----------------------------------------------------------------------------------------------

/// Looks at `path` (absolute) with the helper's own file system: `(is_dir, size)` or why not.
/// The same texts as the local `tt`.
pub fn check_target(
    fs: &dyn FileSystem,
    mode: OpenMode,
    path: &str,
) -> Result<(bool, u64), TtError> {
    let entry = fs.stat(path).map_err(|e| stat_error(path, &e))?;
    let is_dir = entry.is_dir_like();
    if is_dir && mode == OpenMode::Edit {
        return Err(TtError::IsDir {
            path: path.to_owned(),
        });
    }
    Ok((is_dir, if is_dir { 0 } else { entry.size }))
}

fn stat_error(path: &str, e: &tangram_fs::FsError) -> TtError {
    let path_owned = || path.to_owned();
    match e.kind() {
        ErrorKind::NotFound => TtError::NotFound { path: path_owned() },
        ErrorKind::PermissionDenied => TtError::Denied { path: path_owned() },
        _ => TtError::Unreadable {
            path: path_owned(),
            detail: e.detail().to_owned(),
        },
    }
}

/// What `tt edit` found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditTarget {
    /// A file that exists.
    Existing {
        /// Size in bytes.
        size: u64,
    },
    /// A file that does not exist; its folder does.
    New,
}

/// Like [`check_target`] for `edit`, but a file that does not exist is fine if its folder does (it is created
/// when the user saves). A missing folder is reported with the folder's path; a folder that is a file is an error.
pub fn check_edit_target(fs: &dyn FileSystem, path: &str) -> Result<EditTarget, TtError> {
    match check_target(fs, OpenMode::Edit, path) {
        Ok((_, size)) => Ok(EditTarget::Existing { size }),
        // "Not a directory" (a file in the middle of the path) is an unreadable path, not a missing one.
        Err(first @ (TtError::NotFound { .. } | TtError::Unreadable { .. })) => {
            let missing = matches!(first, TtError::NotFound { .. });
            let Some(folder) = PathStyle::Posix.parent(path) else {
                return Err(first);
            };
            match fs.stat(&folder) {
                Ok(entry) if entry.is_dir_like() && missing => Ok(EditTarget::New),
                Ok(entry) if !entry.is_dir_like() => Err(TtError::NotAFolder { path: folder }),
                Ok(_) => Err(first),
                Err(e) if missing => Err(stat_error(&folder, &e)),
                Err(_) => Err(first),
            }
        }
        Err(e) => Err(e),
    }
}

/// At most `max` requests per `window`: a program in the shell cannot flood the program with blocks.
#[derive(Debug)]
pub struct Limiter {
    times: VecDeque<Instant>,
    max: usize,
    window: Duration,
}

impl Limiter {
    /// A limiter that allows `max` requests within any `window`.
    pub fn new(max: usize, window: Duration) -> Self {
        Self {
            times: VecDeque::new(),
            max,
            window,
        }
    }

    /// Whether a request at `now` is allowed; if so it is counted.
    pub fn allow(&mut self, now: Instant) -> bool {
        while self
            .times
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= self.window)
        {
            self.times.pop_front();
        }
        if self.times.len() >= self.max {
            return false;
        }
        self.times.push_back(now);
        true
    }
}

/// What the helper does with one request: decode, rate limit, look at the path, hand the event on (`emit` returns
/// `false` when the program is gone). Returns the reply for the client.
pub fn handle_request(
    fs: &dyn FileSystem,
    limiter: &mut Limiter,
    bytes: &[u8],
    emit: &dyn Fn(Vec<u8>) -> bool,
    accepts: Accepts,
) -> Reply {
    if bytes == switch_question() {
        return if accepts.switch {
            Ok(())
        } else {
            Err(TtError::ProgramTooOld)
        };
    }
    if let Some(panel) = PanelRequest::from_bytes(bytes) {
        let panel = panel.map_err(|e| TtError::BadRequest {
            detail: e.to_string(),
        })?;
        // An older program would drop the event, and `tt` would say "ok".
        if !accepts.panels {
            return Err(TtError::ProgramTooOld);
        }
        if !limiter.allow(Instant::now()) {
            return Err(TtError::TooMany);
        }
        let event = ShellEvent::Panel { kind: panel.kind };
        return if emit(event.to_bytes()) {
            Ok(())
        } else {
            Err(TtError::Gone)
        };
    }
    let req = Request::from_bytes(bytes).map_err(|e| TtError::BadRequest {
        detail: e.to_string(),
    })?;
    if req.path.is_empty() || req.path.contains('\0') || req.path.len() > MAX_PATH {
        return Err(TtError::InvalidPath);
    }
    if !req.path.starts_with('/') {
        return Err(TtError::NotAbsolute { path: req.path });
    }
    if !limiter.allow(Instant::now()) {
        return Err(TtError::TooMany);
    }
    let event = if req.mode == OpenMode::Edit {
        match check_edit_target(fs, &req.path)? {
            EditTarget::Existing { size } => ShellEvent::Open {
                mode: req.mode,
                path: req.path,
                is_dir: false,
                size,
            },
            EditTarget::New if accepts.panels => ShellEvent::OpenNew { path: req.path },
            EditTarget::New => return Err(TtError::ProgramTooOld),
        }
    } else {
        let (is_dir, size) = check_target(fs, req.mode, &req.path)?;
        ShellEvent::Open {
            mode: req.mode,
            path: req.path,
            is_dir,
            size,
        }
    };
    if emit(event.to_bytes()) {
        Ok(())
    } else {
        Err(TtError::Gone)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::cell::RefCell;
    use tangram_i18n::{Lang, with_language};

    /// What a program names that knows none of the later commands.
    const OLD: Accepts = Accepts {
        streams: false,
        panels: false,
        switch: false,
    };

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    include!("../../../tangram-proto/src/tt_cli/table_tests.rs");

    /// The neutral notation of the shared table (`table_tests.rs`).
    fn render(cli: &Cli) -> String {
        let mode = |m: &OpenMode| mode_name(*m);
        match cli {
            Cli::Help => "help".into(),
            Cli::Version => "version".into(),
            Cli::Open { mode: m, path } => format!("open {} {path}", mode(m)),
            Cli::Stream { command: None } => "stream pipe".into(),
            Cli::Stream { command: Some(c) } => format!("stream cmd {}", c.join("|")),
            Cli::Panel(PanelKind::System) => "panel system".into(),
            Cli::Panel(PanelKind::Processes) => "panel processes".into(),
            Cli::Switch { via, target } => format!("switch {} {target}", via.name()),
            Cli::Usage(u) => match u {
                Usage::Hint => "usage hint".into(),
                Usage::UnknownCommand { command } => format!("usage unknown {command}"),
                Usage::MissingPath { mode: m } => format!("usage missing-path {}", mode(m)),
                Usage::OnePath { mode: m } => format!("usage one-path {}", mode(m)),
                Usage::MissingCommand => "usage missing-command".into(),
                Usage::NoArguments { command, .. } => format!("usage no-args {command}"),
                Usage::Switch => "usage switch".into(),
            },
        }
    }

    #[test]
    fn a_switch_is_refused_for_a_program_that_cannot_follow_it() {
        let (_dir, fs) = temp_tree("switch");
        let mut lim = Limiter::new(1, Duration::from_secs(1));
        let none = |_: Vec<u8>| -> bool { panic!("no event for a question") };
        let mut ask = |accepts| handle_request(&fs, &mut lim, &switch_question(), &none, accepts);
        assert_eq!(ask(Accepts::of(&[])), Err(TtError::ProgramTooOld));
        let new = Accepts::of(&["shell.switch".to_owned()]);
        assert_eq!(ask(new), Ok(()));
        assert_eq!(ask(new), Ok(()), "a question does not count as a request");
        // An older helper answers a bad request, which `tt` words as "too old".
        assert!(Request::from_bytes(&switch_question()).is_err());
        assert!(PanelRequest::from_bytes(&switch_question()).is_none());
        assert!(stream::StreamRequest::from_bytes(&switch_question()).is_none());
    }

    #[test]
    fn the_shared_table_holds_for_the_remote_tt() {
        for (a, piped, want) in TT_TABLE {
            let got = render(&parse_args_piped(&args(a), *piped));
            assert_eq!(got, *want, "tt {a:?} (piped: {piped})");
        }
    }

    #[test]
    fn version_switches() {
        assert_eq!(parse_args(&args(&["--version"])), Cli::Version);
        assert_eq!(parse_args(&args(&["-V"])), Cli::Version);
        // Only as the first argument, and `view --version` is a path.
        assert_eq!(
            parse_args(&args(&["view", "--version"])),
            Cli::Open {
                mode: OpenMode::View,
                path: "--version".into()
            }
        );
        with_language(Lang::En, || {
            let v = version_text();
            assert!(v.ends_with(env!("CARGO_PKG_VERSION")), "{v}");
            assert!(v.starts_with("Tangram Terminal helper"), "{v}");
        });
    }

    #[test]
    fn command_line_matches_the_local_tt() {
        assert_eq!(parse_args(&[]), Cli::Help);
        for h in ["help", "-h", "--help", "-?", "/?"] {
            assert_eq!(parse_args(&args(&[h])), Cli::Help);
        }
        assert_eq!(
            parse_args(&args(&["view", "/var/log"])),
            Cli::Open {
                mode: OpenMode::View,
                path: "/var/log".into()
            }
        );
        assert_eq!(
            parse_args(&args(&["edit", "a b"])),
            Cli::Open {
                mode: OpenMode::Edit,
                path: "a b".into()
            }
        );
        for bad in [
            &["foo"][..],
            &["view"],
            &["view", ""],
            &["edit", "  "],
            &["view", "a", "b"],
            &["view", "-h"],
        ] {
            assert!(
                matches!(parse_args(&args(bad)), Cli::Usage(_)),
                "{bad:?} must be a usage error"
            );
        }
        let Cli::Usage(u) = parse_args(&args(&["foo"])) else {
            panic!("usage error expected");
        };
        let de = with_language(Lang::De, || u.text());
        assert!(de.starts_with("tt: unbekannter Befehl „foo“.\nAufruf:\n  tt view <pfad>"));
        let en = with_language(Lang::En, || u.text());
        assert!(en.starts_with("tt: unknown command “foo”.\nUsage:\n  tt view <path>"));
        let Cli::Usage(u) = parse_args(&args(&["edit", "a", "b"])) else {
            panic!("usage error expected");
        };
        assert!(with_language(Lang::En, || u.text()).starts_with("tt edit: exactly one path"));
        assert_eq!(
            with_language(Lang::En, || Usage::Hint.text()),
            "Usage:\n  tt view <path>    open a folder or file in Tangram Terminal\n  tt edit <file>    open a file in the editor\n  tt monitor        open the System block (also: tt mon)\n  tt procs          open the Processes block (also: tt ps)\n  command | tt view show the output of a pipe\n  tt view -- command show the output of a command\n  tt sudo, tt su    open a shell as another user with sudo or su\nMore: tt help"
        );
    }

    #[test]
    fn output_streams_need_a_pipe_or_a_command() {
        // `befehl | tt view`: no path, standard input is not a terminal.
        assert_eq!(
            parse_args_piped(&args(&["view"]), true),
            Cli::Stream { command: None }
        );
        assert!(matches!(
            parse_args_piped(&args(&["view"]), false),
            Cli::Usage(Usage::MissingPath { .. })
        ));
        // A path still wins over the pipe.
        assert!(matches!(
            parse_args_piped(&args(&["view", "x.log"]), true),
            Cli::Open { .. }
        ));
        assert_eq!(
            parse_args_piped(
                &args(&["view", "--", "sh", "-c", "echo a; echo b >&2"]),
                false
            ),
            Cli::Stream {
                command: Some(args(&["sh", "-c", "echo a; echo b >&2"]))
            }
        );
        assert_eq!(
            parse_args(&args(&["view", "--"])),
            Cli::Usage(Usage::MissingCommand)
        );
        // Only `view` streams.
        assert!(matches!(
            parse_args_piped(&args(&["edit"]), true),
            Cli::Usage(_)
        ));
        assert!(matches!(
            parse_args(&args(&["edit", "--", "ls"])),
            Cli::Usage(_)
        ));
    }

    #[test]
    fn help_names_the_host_in_the_language_of_the_shell() {
        let de = with_language(Lang::De, || help_text(Some("web01")));
        assert!(de.contains("(web01)") && de.contains("von web01"));
        assert!(de.contains("\n  tt view <pfad>    Ordner oder Datei"));
        assert!(de.contains("\n  tt edit <datei>   Datei im Editor"));
        let en = with_language(Lang::En, || help_text(Some("web01")));
        assert!(en.contains("(web01)") && en.contains("of web01"));
        assert!(en.contains("\n  tt view <path>    open a folder"));
        // Short forms are named in the help: `tt mon` and `tt ps`.
        assert!(de.contains("(auch: tt mon)") && de.contains("(auch: tt ps)"));
        assert!(en.contains("(also: tt mon)") && en.contains("(also: tt ps)"));
        assert!(
            de.contains("\n  tt sudo [-u <benutzer>]\n") && de.contains("\n  tt su [<benutzer>]\n")
        );
        assert!(en.contains("\n  tt sudo [-u <user>]\n") && en.contains("\n  tt su [<user>]\n"));
        // The descriptions of the commands start in column 20 in both languages.
        for text in [&de, &en] {
            let rows: Vec<&str> = text
                .lines()
                .filter(|l| l.starts_with("  tt ") && l.len() > 21 && l.contains("   "))
                .collect();
            assert_eq!(rows.len(), 6, "{text}");
            for l in rows {
                let b = l.as_bytes();
                assert!(b[19] == b' ' && b[20] != b' ', "{l:?}");
            }
        }
        let unknown = with_language(Lang::De, || help_text(None));
        assert!(unknown.contains("(diesem Rechner)"), "{unknown}");
        let pseudo = with_language(Lang::Pseudo, || help_text(Some("web01")));
        assert!(pseudo.starts_with("[[") && pseudo.contains("web01"));
    }

    #[test]
    fn paths_resolve_against_the_cwd_with_posix_rules() {
        let home = Some("/home/u");
        assert_eq!(resolve(".", "/srv/app", home).unwrap(), "/srv/app");
        assert_eq!(
            resolve("a/../b.txt", "/srv/app", home).unwrap(),
            "/srv/app/b.txt"
        );
        assert_eq!(resolve("../x", "/srv/app", home).unwrap(), "/srv/x");
        assert_eq!(resolve("/etc//hosts", "/srv", home).unwrap(), "/etc/hosts");
        assert_eq!(
            resolve("~/notes.txt", "/srv", home).unwrap(),
            "/home/u/notes.txt"
        );
        // A backslash is part of a name on POSIX.
        assert_eq!(resolve("a\\b", "/srv", home).unwrap(), "/srv/a\\b");
        assert_eq!(
            resolve("x\0y", "/srv", home),
            Err(TtError::InvalidArg {
                path: "x\0y".into()
            })
        );
        assert_eq!(
            resolve(&"a/".repeat(MAX_PATH), "/srv", home),
            Err(TtError::TooLong)
        );
    }

    #[test]
    fn messages_roundtrip_and_are_limited() {
        let r = Request {
            mode: OpenMode::Edit,
            path: "/tmp/ä".into(),
        };
        assert_eq!(Request::from_bytes(&r.to_bytes()).unwrap(), r);
        let sent = [
            Ok(()),
            Err(TtError::BadRequest { detail: "x".into() }),
            Err(TtError::InvalidPath),
            Err(TtError::NotAbsolute { path: "a".into() }),
            Err(TtError::TooMany),
            Err(TtError::NotFound { path: "/a".into() }),
            Err(TtError::Denied { path: "/a".into() }),
            Err(TtError::Unreadable {
                path: "/a".into(),
                detail: "EIO".into(),
            }),
            Err(TtError::IsDir { path: "/a".into() }),
            Err(TtError::Gone),
            Err(TtError::RequestUnreadable {
                detail: "eof".into(),
            }),
        ];
        for reply in sent {
            assert_eq!(decode_reply(&encode_reply(&reply)).unwrap(), reply);
        }
        assert!(decode_reply(&[]).is_err());
        assert_eq!(decode_reply(&[9, 1]), Err(TtError::OtherVersion));
        let words = |e: &TtError, lang| with_language(lang, || e.text().resolve());
        let e = TtError::NotFound {
            path: "/srv/x".into(),
        };
        assert_eq!(words(&e, Lang::De), "„/srv/x“ existiert nicht");
        assert_eq!(words(&e, Lang::En), "“/srv/x” does not exist");
        assert_eq!(
            words(&TtError::Gone, Lang::Pseudo),
            "[[Tangram Terminal is no longer connected to the helper.]]"
        );
    }

    /// The answer of an older helper (before the translated texts): version, `false`, its German text, nothing more.
    fn old_reply(text: &str) -> Vec<u8> {
        let mut e = Encoder::new();
        e.u8(1);
        e.bool(false);
        e.str(text);
        e.into_bytes()
    }

    /// How an older `tt` read an answer: version, flag, text; it ignored any bytes after the text.
    fn read_like_old_tt(bytes: &[u8]) -> Result<(), String> {
        let mut d = Decoder::new(bytes);
        assert_eq!(d.u8().unwrap(), 1);
        if d.bool().unwrap() {
            Ok(())
        } else {
            Err(d.str().unwrap())
        }
    }

    #[test]
    fn answers_work_across_helper_versions() {
        // New `tt`, older helper: its text is shown as it is, in every language.
        let r = decode_reply(&old_reply("„/x“ existiert nicht")).unwrap();
        assert_eq!(r, Err(TtError::Legacy("„/x“ existiert nicht".into())));
        let e = r.unwrap_err();
        assert_eq!(
            with_language(Lang::En, || e.text().resolve()),
            "„/x“ existiert nicht"
        );
        // Older `tt`, new helper: it reads the English fallback text and ignores the code behind it.
        let bytes = encode_reply(&Err(TtError::IsDir { path: "/x".into() }));
        assert_eq!(
            read_like_old_tt(&bytes),
            Err("\"/x\" is a folder; only files can be edited (tt view opens folders)".into())
        );
        assert_eq!(read_like_old_tt(&encode_reply(&Ok(()))), Ok(()));
        // A code of a newer helper, or a known code with too few parameters: a general message with the
        // fallback text; extra parameters are ignored.
        let mut e = Encoder::new();
        e.u8(1);
        e.bool(false);
        e.str("quota exceeded");
        e.u16(77);
        e.list(&["a"], |e, p| e.str(p));
        let r = decode_reply(&e.into_bytes()).unwrap().unwrap_err();
        assert_eq!(
            r,
            TtError::Unknown {
                code: 77,
                text: "quota exceeded".into()
            }
        );
        assert_eq!(
            with_language(Lang::De, || r.text().resolve()),
            "Der Helfer hat die Anfrage abgelehnt (quota exceeded)."
        );
        let mut e = Encoder::new();
        e.u8(1);
        e.bool(false);
        e.str("x");
        e.u16(5);
        e.list::<&str>(&[], |e, p| e.str(p));
        assert!(matches!(
            decode_reply(&e.into_bytes()).unwrap(),
            Err(TtError::Unknown { code: 5, .. })
        ));
        let mut e = Encoder::new();
        e.u8(1);
        e.bool(false);
        e.str("x");
        e.u16(5);
        e.list(&["/p", "newer"], |e, p| e.str(p));
        assert_eq!(
            decode_reply(&e.into_bytes()).unwrap(),
            Err(TtError::NotFound { path: "/p".into() })
        );
        assert!(Request::from_bytes(&[2, 1, 0]).is_err());

        let mut buf = Vec::new();
        write_message(&mut buf, b"hello").unwrap();
        assert_eq!(read_message(&mut buf.as_slice()).unwrap(), b"hello");
        let huge = (MAX_MESSAGE as u32 + 1).to_le_bytes();
        assert!(read_message(&mut huge.as_slice()).is_err());
        assert!(write_message(&mut Vec::new(), &vec![0; MAX_MESSAGE + 1]).is_err());
    }

    #[test]
    fn the_limiter_allows_a_burst_then_waits() {
        let mut l = Limiter::new(3, Duration::from_secs(10));
        let t0 = Instant::now();
        assert!(l.allow(t0) && l.allow(t0) && l.allow(t0));
        assert!(!l.allow(t0 + Duration::from_secs(1)));
        assert!(l.allow(t0 + Duration::from_secs(11)));
    }

    /// `FileSystem` of a temp folder, for the checks.
    fn temp_tree(tag: &str) -> (tangram_testutil::TestDir, tangram_fs::LocalFs) {
        let dir = tangram_testutil::TestDir::new(&format!("tt-{tag}"));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("f.txt"), b"hello").unwrap();
        (dir, tangram_fs::LocalFs::new())
    }

    fn norm(p: &std::path::Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }

    #[test]
    fn handle_request_checks_the_path_itself_and_emits_one_event() {
        let (dir, fs) = temp_tree("handle");
        let sent = RefCell::new(Vec::new());
        let emit = |b: Vec<u8>| {
            sent.borrow_mut().push(b);
            true
        };
        let mut lim = Limiter::new(100, Duration::from_secs(1));
        let call = |lim: &mut Limiter, mode, path: &str| {
            let r = Request {
                mode,
                path: path.to_owned(),
            };
            handle_request(&fs, lim, &r.to_bytes(), &emit, Accepts::ALL)
        };
        // The test runs on Windows too, where `/…` paths are not absolute for LocalFs; only the checks that do
        // not depend on the host are run through real paths below.
        let file = norm(&dir.join("f.txt"));
        if cfg!(unix) {
            assert_eq!(call(&mut lim, OpenMode::View, &file), Ok(()));
            assert_eq!(
                call(&mut lim, OpenMode::View, &norm(&dir.join("sub"))),
                Ok(())
            );
            let events: Vec<_> = sent
                .borrow()
                .iter()
                .map(|b| ShellEvent::from_bytes(b).unwrap())
                .collect();
            assert_eq!(
                events[0],
                ShellEvent::Open {
                    mode: OpenMode::View,
                    path: file.clone(),
                    is_dir: false,
                    size: 5
                }
            );
            assert!(matches!(
                &events[1],
                ShellEvent::Open {
                    is_dir: true,
                    size: 0,
                    ..
                }
            ));
            let e = call(&mut lim, OpenMode::Edit, &norm(&dir.join("sub"))).unwrap_err();
            assert!(matches!(e, TtError::IsDir { .. }), "{e:?}");
            let e = call(&mut lim, OpenMode::View, &norm(&dir.join("nichtda"))).unwrap_err();
            assert!(matches!(e, TtError::NotFound { .. }), "{e:?}");
            assert_eq!(sent.borrow().len(), 2, "only checked paths become events");
        }
        // Host independent: relative, empty and NUL paths never reach the file system.
        for bad in ["relativ/pfad", "", "/a\0b"] {
            assert!(call(&mut lim, OpenMode::View, bad).is_err(), "{bad:?}");
        }
        assert!(
            handle_request(&fs, &mut lim, b"\x01\x07x", &emit, Accepts::ALL).is_err(),
            "garbage is refused"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panel_commands_parse_and_take_no_arguments() {
        for (cmd, kind) in [
            ("monitor", PanelKind::System),
            ("mon", PanelKind::System),
            ("procs", PanelKind::Processes),
            ("ps", PanelKind::Processes),
        ] {
            assert_eq!(parse_args(&args(&[cmd])), Cli::Panel(kind), "{cmd}");
            assert_eq!(
                parse_args(&args(&[cmd, "-h"])),
                Cli::Usage(Usage::Hint),
                "{cmd}"
            );
            let Cli::Usage(u) = parse_args(&args(&[cmd, "x"])) else {
                panic!("usage error expected");
            };
            assert!(
                with_language(Lang::En, || u.text())
                    .starts_with(&format!("tt {cmd}: no arguments expected.")),
            );
            assert!(
                with_language(Lang::De, || u.text())
                    .starts_with(&format!("tt {cmd}: keine Argumente erwartet.")),
            );
        }
        // Not a command of its own after `view`: that is a path.
        assert!(matches!(
            parse_args(&args(&["view", "monitor"])),
            Cli::Open { .. }
        ));
    }

    #[test]
    fn panel_requests_roundtrip_and_open_requests_are_left_alone() {
        for kind in [PanelKind::System, PanelKind::Processes] {
            let b = PanelRequest { kind }.to_bytes();
            assert_eq!(PanelRequest::from_bytes(&b).unwrap().unwrap().kind, kind);
        }
        let open = Request {
            mode: OpenMode::View,
            path: "/x".into(),
        };
        assert!(PanelRequest::from_bytes(&open.to_bytes()).is_none());
        assert!(
            PanelRequest::from_bytes(&[VERSION, MODE_PANEL, 9])
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn panels_need_a_program_that_knows_them() {
        let (dir, fs) = temp_tree("panel");
        let sent = RefCell::new(Vec::new());
        let emit = |b: Vec<u8>| {
            sent.borrow_mut().push(b);
            true
        };
        let mut lim = Limiter::new(100, Duration::from_secs(1));
        let bytes = PanelRequest {
            kind: PanelKind::System,
        }
        .to_bytes();
        // An older program would drop the event while `tt` said "ok": the helper refuses instead.
        assert_eq!(
            handle_request(&fs, &mut lim, &bytes, &emit, OLD),
            Err(TtError::ProgramTooOld)
        );
        assert!(sent.borrow().is_empty());
        assert_eq!(
            handle_request(&fs, &mut lim, &bytes, &emit, Accepts::ALL),
            Ok(())
        );
        assert_eq!(
            ShellEvent::from_bytes(&sent.borrow()[0]).unwrap(),
            ShellEvent::Panel {
                kind: PanelKind::System
            }
        );
        assert_eq!(
            handle_request(
                &fs,
                &mut Limiter::new(1, Duration::from_secs(60)),
                &bytes,
                &|_| false,
                Accepts::ALL
            ),
            Err(TtError::Gone)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edit_of_a_new_file_needs_an_existing_folder() {
        if !cfg!(unix) {
            return;
        }
        let (dir, fs) = temp_tree("newfile");
        let sent = RefCell::new(Vec::new());
        let emit = |b: Vec<u8>| {
            sent.borrow_mut().push(b);
            true
        };
        let mut lim = Limiter::new(100, Duration::from_secs(1));
        let mut call = |mode, path: &str, panels| {
            let r = Request {
                mode,
                path: path.to_owned(),
            };
            handle_request(
                &fs,
                &mut lim,
                &r.to_bytes(),
                &emit,
                Accepts { panels, ..OLD },
            )
        };
        let new = norm(&dir.join("sub").join("neu.txt"));
        assert_eq!(call(OpenMode::Edit, &new, true), Ok(()));
        assert_eq!(
            ShellEvent::from_bytes(&sent.borrow()[0]).unwrap(),
            ShellEvent::OpenNew { path: new.clone() }
        );
        assert!(!std::path::Path::new(&new).exists(), "nothing is created");
        // An older program would drop the event.
        assert_eq!(
            call(OpenMode::Edit, &new, false),
            Err(TtError::ProgramTooOld)
        );
        // An existing file stays an ordinary open event.
        assert_eq!(
            call(OpenMode::Edit, &norm(&dir.join("f.txt")), true),
            Ok(())
        );
        assert!(matches!(
            ShellEvent::from_bytes(&sent.borrow()[1]).unwrap(),
            ShellEvent::Open { size: 5, .. }
        ));
        // The folder must exist (named in the error) and must be a folder.
        let nofolder = norm(&dir.join("nichtda").join("x.txt"));
        assert_eq!(
            call(OpenMode::Edit, &nofolder, true),
            Err(TtError::NotFound {
                path: norm(&dir.join("nichtda"))
            })
        );
        assert_eq!(
            call(OpenMode::Edit, &norm(&dir.join("f.txt").join("x")), true),
            Err(TtError::NotAFolder {
                path: norm(&dir.join("f.txt"))
            })
        );
        // `view` of a missing file stays an error.
        assert!(matches!(
            call(OpenMode::View, &new, true),
            Err(TtError::NotFound { .. })
        ));
        assert_eq!(sent.borrow().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_program_and_the_rate_limit_are_reported() {
        let (dir, fs) = temp_tree("limit");
        let req = Request {
            mode: OpenMode::View,
            path: "/".into(),
        };
        let mut lim = Limiter::new(1, Duration::from_secs(60));
        if cfg!(unix) {
            let gone = |_b: Vec<u8>| false;
            let e =
                handle_request(&fs, &mut lim, &req.to_bytes(), &gone, Accepts::ALL).unwrap_err();
            assert_eq!(e, TtError::Gone);
            let e =
                handle_request(&fs, &mut lim, &req.to_bytes(), &gone, Accepts::ALL).unwrap_err();
            assert_eq!(e, TtError::TooMany);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
