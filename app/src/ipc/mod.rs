//! `tt view <pfad>` / `tt edit <datei>` / `tt help`: the command
//! line, the messages to the running instance and the checks of the paths.
//! `befehl | tt view` and `tt view -- befehl …` send an output stream: after the
//! accepted request the connection carries frames of `tangram_proto::pipe` ([`Op::Stream`]).
//!
//! - [`parse_args`] decides in `main` (before anything else) whether this process is a client
//!   (`view`/`edit`: [`client::run`]), shows the help, is a GUI that opens a path at start
//!   (`--open-view`/`--open-edit`, used when no instance runs) or the normal GUI (which first
//!   asks a running instance to come to the front or open a window, [`client::second_start`]).
//!   The shell command `tt` is a wrapper that calls the program with [`TT_SWITCH`] in front
//!   (bare `tt` shows the help; bare `tangram` starts the program).
//! - Transport: a named pipe (Windows) or a Unix socket, only for the own user
//!   ([`transport`]). The server runs on its own thread ([`Server`]), checks every request
//!   ([`command_for`]) and hands only checked requests to the UI.
//! - The interface only opens views or windows: the UI turns an [`OpenRequest`] into a
//!   [`BlockSpec`] ([`spec_for`]); nothing is run or written.
//! - Paths ([`check_path`]): local absolute paths and network paths (UNC, network drives) are
//!   allowed, device paths never. A network path the user did not type himself (the working
//!   directory a shell reported, a widget) is opened only after a question
//!   ([`needs_question`]).

pub(crate) mod client;
mod error;
mod links;
#[cfg(windows)]
mod resolve;
pub(crate) mod stream_client;
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
mod transport;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tangram_layout::{BlockSpec, FileView, OpenFile};
use tangram_proto::pipe::StreamKind;

use crate::view::log::stream::StreamConn;

pub(crate) use error::{IpcError, Usage, help};

/// Version of the messages.
pub(crate) const VERSION: u32 = 1;
/// Largest message in either direction.
pub(crate) const MAX_MESSAGE: usize = 64 * 1024;
/// How long a check may wait for the file system (an unreachable server); shorter than the
/// time the client waits for the answer, so that the client hears "not reachable".
pub(crate) const PROBE_LIMIT: Duration = Duration::from_secs(3);
/// Checks still waiting for the file system at most (each waits on its own thread).
const MAX_PENDING_PROBES: usize = 4;

/// What the caller wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Op {
    /// A folder in the directory block, a file in the view chosen by its type.
    View,
    /// A file in the text editor.
    Edit,
    /// The program was started again: the last active main window comes to the front.
    Activate,
    /// The program was started again: a new window of the running instance.
    NewWindow,
    /// An output stream of `tt view` (`stream` in the request); the connection stays open for
    /// its frames. An older instance refuses the unknown operation.
    Stream,
    /// The system monitor block (`tt monitor`); no path.
    System,
    /// The process block (`tt procs`, `tt ps`); no path.
    Processes,
}

impl Op {
    fn name(self) -> &'static str {
        match self {
            Op::View => "view",
            Op::Edit => "edit",
            Op::Activate => "activate",
            Op::NewWindow => "new-window",
            Op::Stream => "stream",
            Op::System => "monitor",
            Op::Processes => "procs",
        }
    }

    /// Whether the request carries a path.
    fn has_path(self) -> bool {
        matches!(self, Op::View | Op::Edit)
    }

    /// Whether the request opens a block without a path (system monitor, processes).
    pub(crate) fn is_panel(self) -> bool {
        matches!(self, Op::System | Op::Processes)
    }
}

/// The request of a client: one per connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Request {
    pub v: u32,
    pub op: Op,
    /// Absolute path (resolved by the client against its working directory); empty and left
    /// out for `activate` and `new-window`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// What a `stream` request sends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamInfo>,
}

impl Request {
    pub fn new(op: Op, path: String) -> Self {
        Self {
            v: VERSION,
            op,
            path,
            stream: None,
        }
    }
}

/// The output stream of a `stream` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StreamInfo {
    /// Started by `tt view -- befehl` (two channels, an exit code); else a pipe.
    pub command: bool,
    /// The command line, empty for a pipe.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
}

/// The answer of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Set in every answer to a `stream` request: an instance without it is older and does not
    /// know streams.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream: bool,
}

impl Reply {
    pub fn ok() -> Self {
        Self {
            ok: true,
            error: None,
            stream: false,
        }
    }

    /// An error answer: the text in the language of this process (the instance).
    pub fn error(e: &IpcError) -> Self {
        Self {
            ok: false,
            error: Some(e.text().resolve()),
            stream: false,
        }
    }

    /// The same answer to a `stream` request.
    pub fn for_stream(self) -> Self {
        Self {
            stream: true,
            ..self
        }
    }
}

/// What takes the connection of an accepted stream once the answer is out.
pub(crate) type TakeStream = Box<dyn FnOnce(Box<dyn StreamConn>) + Send>;

/// What the server does after its checks: the answer, and for an accepted stream what takes
/// the connection.
pub(crate) struct Handled {
    pub reply: Reply,
    pub take: Option<TakeStream>,
}

impl From<Reply> for Handled {
    fn from(reply: Reply) -> Self {
        Self { reply, take: None }
    }
}

pub(crate) fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    // Plain data: serialising cannot fail.
    serde_json::to_vec(msg).unwrap_or_default()
}

/// A request from bytes; messages of another version or size and unknown operations are
/// refused.
pub(crate) fn decode_request(bytes: &[u8]) -> Result<Request, IpcError> {
    if bytes.len() > MAX_MESSAGE {
        return Err(IpcError::RequestTooLarge);
    }
    let r: Request =
        serde_json::from_slice(bytes).map_err(|e| IpcError::InvalidRequest(e.to_string()))?;
    if r.v != VERSION {
        return Err(IpcError::OtherVersion {
            got: r.v,
            expected: VERSION,
        });
    }
    Ok(r)
}

pub(crate) fn decode_reply(bytes: &[u8]) -> Result<Reply, IpcError> {
    if bytes.len() > MAX_MESSAGE {
        return Err(IpcError::ReplyTooLarge);
    }
    serde_json::from_slice(bytes).map_err(|e| IpcError::InvalidReply(e.to_string()))
}

// ----- command line -------------------------------------------------------------------------

/// What this process does, from its command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cli {
    /// The program, optionally opening a path at start (`--open-view`/`--open-edit`).
    Gui { open: Option<(Op, String)> },
    /// `tt view|edit <path>`: send to the running instance (path as typed).
    Send { op: Op, path: String },
    /// `befehl | tt view` (`None`) or `tt view -- befehl …`: an output stream.
    Stream { command: Option<Vec<String>> },
    /// `tt`, `tt help`, `tt -h`, `tt --help`: [`HELP`], exit code 0.
    Help,
    /// `--version`, `-V`, also `tt --version`: the version text, exit code 0.
    Version,
    /// Wrong use: this text, exit code 2.
    Usage(Usage),
}

/// Internal switch the shell command `tt` puts in front of its arguments: without further
/// arguments it means the help, and unknown commands are errors (not a program start).
pub(crate) const TT_SWITCH: &str = "--tt";

fn is_help(arg: &str) -> bool {
    matches!(arg, "help" | "-h" | "--help" | "/?" | "-?")
}

/// Parses the arguments (without the program name). Without [`TT_SWITCH`], anything else than
/// `view`/`edit`/`help` and the internal start switches starts the program as before.
/// `view` without a path reads standard input if it is a pipe or a file.
pub(crate) fn parse_args(args: &[String]) -> Cli {
    parse_args_piped(args, &client::stdin_is_piped)
}

/// [`parse_args`] with the check of standard input given (asked only for `view` without a path).
pub(crate) fn parse_args_piped(args: &[String], piped: &dyn Fn() -> bool) -> Cli {
    let tt = args.first().is_some_and(|a| a == TT_SWITCH);
    let args = if tt { &args[1..] } else { args };
    let op = match args.first().map(String::as_str) {
        None if tt => return Cli::Help,
        Some(h) if is_help(h) => return Cli::Help,
        Some("--version" | "-V") => return Cli::Version,
        Some("view") => Op::View,
        Some("edit") => Op::Edit,
        Some("monitor" | "mon") => Op::System,
        Some("procs" | "ps") => Op::Processes,
        Some(s @ ("--open-monitor" | "--open-procs")) if !tt => {
            let op = if s == "--open-monitor" {
                Op::System
            } else {
                Op::Processes
            };
            return Cli::Gui {
                open: Some((op, String::new())),
            };
        }
        Some(s @ ("--open-view" | "--open-edit")) if !tt => {
            let op = if s == "--open-view" {
                Op::View
            } else {
                Op::Edit
            };
            return Cli::Gui {
                open: args.get(1).map(|p| (op, p.clone())),
            };
        }
        Some(other) if tt => {
            return Cli::Usage(Usage::UnknownCommand(other.to_owned()));
        }
        _ => return Cli::Gui { open: None },
    };
    if op.is_panel() {
        return match &args[1..] {
            [] => Cli::Send {
                op,
                path: String::new(),
            },
            [h] if is_help(h) => Cli::Usage(Usage::Short),
            _ => Cli::Usage(Usage::NoArguments(op.name())),
        };
    }
    match &args[1..] {
        [h] if is_help(h) => Cli::Usage(Usage::Short),
        [dash] if dash == "--" && op == Op::View => Cli::Usage(Usage::MissingCommand),
        [dash, cmd @ ..] if dash == "--" && op == Op::View => Cli::Stream {
            command: Some(cmd.to_vec()),
        },
        [] if op == Op::View && piped() => Cli::Stream { command: None },
        [p] if !p.trim().is_empty() => Cli::Send {
            op,
            path: p.clone(),
        },
        [] | [_] => Cli::Usage(Usage::MissingPath(op.name())),
        _ => Cli::Usage(Usage::OnePathOnly(op.name())),
    }
}

/// The path as typed, made absolute against the caller's working directory `cwd` (`~` is the
/// home folder; `.` and `..` are resolved without touching the disk).
pub(crate) fn resolve(arg: &str, cwd: &str, home: Option<&str>) -> Result<String, IpcError> {
    tangram_fs::normalize(arg, Some(cwd), home)
        .map_err(|_| IpcError::InvalidPathArg(arg.to_owned()))
}

// ----- checks ---------------------------------------------------------------------------------

/// Where an allowed path points to (lexically).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathKind {
    /// An absolute path on a drive (`C:\…`, `\\?\C:\…`) or, on Unix, any absolute path.
    Local,
    /// A UNC path (`\\server\share\…`, `\\?\UNC\server\share\…`).
    Unc,
}

/// Checks without touching the disk: absolute, no device path (`\\.\…`, `\\?\` without a drive
/// or `UNC`, the `pipe`/`mailslot` shares of a server). UNC paths are allowed.
pub(crate) fn check_path(path: &str) -> Result<PathKind, IpcError> {
    if path.is_empty() || path.contains('\0') {
        return Err(IpcError::InvalidPath);
    }
    #[cfg(windows)]
    {
        // Windows takes `/` as a separator too (also in `//./x` and `//?/x`).
        let s = path.replace('/', "\\");
        let device = || Err(IpcError::DevicePath(path.to_owned()));
        if let Some(rest) = s.strip_prefix(r"\\") {
            if let Some(v) = rest.strip_prefix(r"?\") {
                if v.len() >= 4 && v.is_char_boundary(4) && v[..4].eq_ignore_ascii_case(r"UNC\") {
                    return check_unc(path, &v[4..]);
                }
                let b = v.as_bytes();
                if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
                    return Ok(PathKind::Local);
                }
                return device();
            }
            if rest == "." || rest.starts_with(r".\") || rest.starts_with('?') {
                return device();
            }
            return check_unc(path, rest);
        }
    }
    if !Path::new(path).is_absolute() {
        return Err(IpcError::NotAbsolute(path.to_owned()));
    }
    Ok(PathKind::Local)
}

/// `rest`: what follows `\\` (or `\\?\UNC\`): `server\share[\…]`.
#[cfg(windows)]
fn check_unc(path: &str, rest: &str) -> Result<PathKind, IpcError> {
    let mut parts = rest.split('\\');
    let server = parts.next().unwrap_or_default();
    let share = parts.next().unwrap_or_default();
    if server.is_empty() || share.is_empty() {
        return Err(IpcError::IncompleteUnc(path.to_owned()));
    }
    // `\\?\UNC\.\x` and the named pipes and mailslots of a server are no folders.
    if server == "."
        || server == "?"
        || share.eq_ignore_ascii_case("pipe")
        || share.eq_ignore_ascii_case("mailslot")
    {
        return Err(IpcError::DevicePath(path.to_owned()));
    }
    Ok(PathKind::Unc)
}

/// Whether an allowed path leads to another computer: a UNC path, or a drive letter that is
/// a network drive (`remote_drive`, injectable for tests).
pub(crate) fn is_network(path: &str, remote_drive: &dyn Fn(&str) -> bool) -> bool {
    match check_path(path) {
        Ok(PathKind::Unc) => true,
        Ok(PathKind::Local) => remote_drive(path) || links::reaches_network(path, remote_drive),
        Err(_) => false,
    }
}

/// The server of a UNC path (`\\srv\share` -> `srv`); `None` for other paths.
pub(crate) fn server_of(path: &str) -> Option<String> {
    if check_path(path).ok()? != PathKind::Unc {
        return None;
    }
    let s = path.replace('/', "\\");
    let rest = s.strip_prefix(r"\\")?;
    let rest = match rest.strip_prefix(r"?\") {
        Some(v) => v.get(4..)?,
        None => rest,
    };
    rest.split('\\').next().map(str::to_owned)
}

/// Whether the drive of a local path is a network drive (`GetDriveTypeW`, no access to the path).
pub(crate) fn is_remote_drive(path: &str) -> bool {
    transport::is_remote_drive(path)
}

/// [`is_network`] with the real drive table (`GetDriveTypeW`, no access to the path).
pub(crate) fn is_network_path(path: &str) -> bool {
    is_network(path, &transport::is_remote_drive)
}

/// Who asked to open a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    /// The user typed it: `tt view|edit`, `tangram.exe view|edit` (also the start switches).
    Command,
    /// The working directory a shell reported (OSC 7): "Open directory here" and the
    /// widget "Verzeichnis" without a folder of its own.
    ShellCwd,
    /// The folder of a widget (`widgets.toml`).
    Widget,
}

/// Whether a network path must be confirmed before anything touches it:
/// only what the user typed himself opens at once. The text of a reported working directory
/// can come from anywhere (a remote shell, `cat` of a file).
pub(crate) fn needs_question(origin: Origin, network: bool) -> bool {
    network && origin != Origin::Command
}

/// The working directory a local shell reported, ready for a directory block: separators as
/// in Windows, the UNC form PowerShell reports (`///server/share`) as `\\server\share`; `None`
/// for anything [`check_path`] refuses (also a remote shell's `/home/x`).
pub(crate) fn shell_dir(cwd: &str) -> Option<String> {
    #[cfg(windows)]
    let cwd = {
        let mut s = cwd.replace('/', "\\");
        // `file:///` + `//server/share`: one separator too many.
        if s.starts_with(r"\\\") && !s.starts_with(r"\\\\") {
            s.remove(0);
        }
        s
    };
    #[cfg(not(windows))]
    let cwd = cwd.to_owned();
    check_path(&cwd).ok().map(|_| cwd)
}

/// A checked request for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenRequest {
    pub op: Op,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// `edit` of a file that does not exist yet (its folder does): the editor starts empty and
    /// saving creates the file.
    pub is_new: bool,
}

impl OpenRequest {
    /// A block without a path (`monitor`, `procs`).
    fn panel(op: Op) -> Self {
        Self {
            op,
            path: String::new(),
            is_dir: false,
            size: 0,
            is_new: false,
        }
    }
}

/// What the file system says about a path (injectable for tests).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Probe {
    Dir,
    File(u64),
    Missing,
    Failed(String),
    /// Too many checks wait for the file system.
    Busy,
    /// No answer within the time limit (e.g. a server that does not answer).
    Unreachable,
}

/// The real file system (follows links), without a time limit.
pub(crate) fn probe(path: &str) -> Probe {
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => Probe::Dir,
        Ok(m) => Probe::File(m.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Probe::Missing,
        Err(e) => Probe::Failed(e.to_string()),
    }
}

static PENDING_PROBES: AtomicUsize = AtomicUsize::new(0);

/// `probe` on a thread of its own, waiting at most `limit`: a server that does not answer
/// keeps only that thread (it ends when Windows gives up), never the caller. At most
/// [`MAX_PENDING_PROBES`] such threads wait at the same time.
pub(crate) fn probe_within(
    path: &str,
    limit: Duration,
    probe: impl FnOnce(&str) -> Probe + Send + 'static,
) -> Probe {
    if PENDING_PROBES.fetch_add(1, Ordering::SeqCst) >= MAX_PENDING_PROBES {
        PENDING_PROBES.fetch_sub(1, Ordering::SeqCst);
        return Probe::Busy;
    }
    let (tx, rx) = mpsc::channel();
    let p = path.to_owned();
    let spawned = std::thread::Builder::new()
        .name("tangram-probe".to_owned())
        .spawn(move || {
            let r = probe(&p);
            PENDING_PROBES.fetch_sub(1, Ordering::SeqCst);
            let _ = tx.send(r);
        });
    if let Err(e) = spawned {
        PENDING_PROBES.fetch_sub(1, Ordering::SeqCst);
        return Probe::Failed(e.to_string());
    }
    rx.recv_timeout(limit).unwrap_or(Probe::Unreachable)
}

/// The real file system with [`PROBE_LIMIT`].
pub(crate) fn probe_limited(path: &str) -> Probe {
    probe_within(path, PROBE_LIMIT, probe)
}

/// The checks of a `view`/`edit` request, in order: the path (no disk access), then the disk
/// (`probe`, which must have a time limit).
pub(crate) fn check_request(
    req: &Request,
    probe: &dyn Fn(&str) -> Probe,
) -> Result<OpenRequest, IpcError> {
    check_path(&req.path)?;
    let (is_dir, size, is_new) = match probe(&req.path) {
        Probe::Dir => (true, 0, false),
        Probe::File(n) => (false, n, false),
        // `edit` of a file that is not there yet: fine if its folder exists. `view` stays an error.
        Probe::Missing if req.op == Op::Edit => {
            check_new_file_folder(&req.path, probe)?;
            (false, 0, true)
        }
        other => return Err(probe_error(&req.path, other)),
    };
    if is_dir && req.op == Op::Edit {
        return Err(IpcError::IsFolder(req.path.clone()));
    }
    Ok(OpenRequest {
        op: req.op,
        path: req.path.clone(),
        is_dir,
        size,
        is_new,
    })
}

/// Why a probe of `path` is no folder or file.
fn probe_error(path: &str, p: Probe) -> IpcError {
    match p {
        Probe::Missing => IpcError::Missing(path.to_owned()),
        Probe::Failed(detail) => IpcError::Unreadable {
            path: path.to_owned(),
            detail,
        },
        Probe::Busy => IpcError::ProbesBusy,
        Probe::Unreachable => IpcError::Unreachable {
            path: path.to_owned(),
            secs: PROBE_LIMIT.as_secs(),
        },
        Probe::Dir | Probe::File(_) => IpcError::InvalidPath,
    }
}

/// The folder of a file that `edit` may create must exist.
fn check_new_file_folder(path: &str, probe: &dyn Fn(&str) -> Probe) -> Result<(), IpcError> {
    let Some(folder) = Path::new(path)
        .parent()
        .and_then(Path::to_str)
        .filter(|f| !f.is_empty())
    else {
        return Err(IpcError::Missing(path.to_owned()));
    };
    match probe(folder) {
        Probe::Dir => Ok(()),
        Probe::File(_) => Err(IpcError::NotAFolder(folder.to_owned())),
        other => Err(probe_error(folder, other)),
    }
}

/// What the UI does for a request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    /// A new block for a checked path.
    Open(OpenRequest),
    /// The last active main window to the front.
    Activate,
    /// A new main window.
    NewWindow,
    /// An output stream of `tt view`: its connection, after the accepted request.
    Stream(LocalStream),
}

/// An accepted output stream of a local `tt`.
pub(crate) struct LocalStream {
    pub conn: Box<dyn StreamConn>,
    pub kind: StreamKind,
    pub title: String,
}

impl std::fmt::Debug for LocalStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalStream")
            .field("kind", &self.kind)
            .field("title", &self.title)
            .finish_non_exhaustive()
    }
}

impl PartialEq for LocalStream {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.title == other.title
    }
}

impl Eq for LocalStream {}

/// The checks of a `stream` request: what it sends, a title without control characters.
pub(crate) fn check_stream(req: &Request) -> Result<(StreamKind, String), IpcError> {
    let Some(info) = &req.stream else {
        return Err(IpcError::InvalidRequest("stream".into()));
    };
    if !req.path.is_empty() {
        return Err(IpcError::NoPathExpected(req.op.name()));
    }
    let kind = if info.command {
        StreamKind::Command
    } else {
        StreamKind::Pipe
    };
    Ok((kind, tangram_proto::pipe::clean_title(&info.title)))
}

/// The server's checks of a request: paths as [`check_request`]; `activate`/`new-window`
/// carry no path.
pub(crate) fn command_for(
    req: &Request,
    probe: &dyn Fn(&str) -> Probe,
) -> Result<Command, IpcError> {
    if !req.op.has_path() && !req.path.is_empty() {
        return Err(IpcError::NoPathExpected(req.op.name()));
    }
    match req.op {
        Op::View | Op::Edit => check_request(req, probe).map(Command::Open),
        Op::System | Op::Processes => Ok(Command::Open(OpenRequest::panel(req.op))),
        Op::Activate => Ok(Command::Activate),
        Op::NewWindow => Ok(Command::NewWindow),
        // Needs the connection: the server handles it (`Server::start`).
        Op::Stream => Err(IpcError::InvalidRequest("stream".into())),
    }
}

/// The block for a checked request: the same choice of view as in the directory block. The
/// request came over the local pipe, so the block shows this machine's files (M5: a request
/// from a remote shell would come through the helper and name its connection as the source).
pub(crate) fn spec_for(r: &OpenRequest, is_log: &dyn Fn(&str, u64) -> bool) -> BlockSpec {
    match r.op {
        Op::System => return BlockSpec::system(),
        Op::Processes => return BlockSpec::processes(),
        _ => {}
    }
    if r.is_dir {
        return BlockSpec::directory(r.path.clone());
    }
    let name = Path::new(&r.path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut file = OpenFile::new(r.path.clone());
    match r.op {
        Op::Edit => {
            file.view = FileView::Editor;
            file.new_file = r.is_new;
        }
        Op::View if is_log(&name, r.size) => return BlockSpec::log(r.path.clone()),
        Op::View | Op::Activate | Op::NewWindow | Op::Stream | Op::System | Op::Processes => {}
    }
    BlockSpec::file(file)
}

// ----- the instance -------------------------------------------------------------------------

/// Key of the instance: FNV-1a 64 over the state folder (lower case on Windows, without a
/// trailing separator), so that every configuration (`TANGRAM_HOME`, portable, standard) has its
/// own pipe.
pub(crate) fn instance_key(state_dir: &Path) -> String {
    let mut s = state_dir.to_string_lossy().into_owned();
    if cfg!(windows) {
        s = s.replace('/', "\\").to_lowercase();
    }
    while s.len() > 1 && (s.ends_with('\\') || s.ends_with('/')) {
        s.pop();
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The state folder the program uses (as in `main::load_config`), without creating anything.
pub(crate) fn state_dir() -> PathBuf {
    match tangram_config::Paths::detect() {
        Ok(p) => p.state_dir,
        Err(_) => {
            tangram_config::Paths::in_home(std::env::temp_dir().join(tangram_config::APP_NAME))
                .state_dir
        }
    }
}

/// The server of the running instance: checked requests arrive at [`Server::try_recv`].
pub(crate) struct Server {
    rx: mpsc::Receiver<Command>,
}

impl Server {
    /// Starts the server thread for `state_dir`. `wake` is called after each request.
    /// `Err`: no server (e.g. another instance has the pipe); the text is for a notice.
    pub fn start(
        state_dir: &Path,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, tangram_i18n::Text> {
        let (tx, rx) = mpsc::channel();
        let wake = std::sync::Arc::new(wake);
        transport::serve(state_dir, move |req| {
            if req.op == Op::Stream {
                return match check_stream(&req) {
                    Ok((kind, title)) => {
                        let (tx, wake) = (tx.clone(), wake.clone());
                        Handled {
                            reply: Reply::ok().for_stream(),
                            take: Some(Box::new(move |conn| {
                                let s = LocalStream { conn, kind, title };
                                if tx.send(Command::Stream(s)).is_ok() {
                                    wake();
                                }
                            })),
                        }
                    }
                    Err(e) => Reply::error(&e).for_stream().into(),
                };
            }
            match command_for(&req, &probe_limited) {
                Ok(c) => {
                    if tx.send(c).is_err() {
                        return Reply::error(&IpcError::ShuttingDown).into();
                    }
                    wake();
                    Reply::ok().into()
                }
                Err(e) => Reply::error(&e).into(),
            }
        })
        .map_err(|e| e.text())?;
        Ok(Self { rx })
    }

    pub fn try_recv(&self) -> Option<Command> {
        self.rx.try_recv().ok()
    }
}

/// Checks a path given at start (`--open-view`), like the server does.
pub(crate) fn check_start_path(op: Op, path: &str) -> Result<OpenRequest, IpcError> {
    if op.is_panel() {
        return Ok(OpenRequest::panel(op));
    }
    let req = Request::new(op, path.to_owned());
    check_request(&req, &probe_limited)
}

#[cfg(test)]
mod junction_tests;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
