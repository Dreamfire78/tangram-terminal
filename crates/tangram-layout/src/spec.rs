//! What a block *is* (the content the app creates for it).

use serde::{Deserialize, Serialize};

/// Description of a block's content. Stored per block in the [`Session`](crate::Session).
///
/// Serialised as a tagged object (`{"type": "terminal", ...}`). New kinds (editor, directory,
/// RDP, ...) are added as variants; a file written by a newer version that contains a kind this
/// version does not know loads as [`BlockSpec::Unknown`] instead of failing. Note that the
/// fields of an unknown block are lost when such a session is saved again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlockSpec {
    /// A shell on this machine, in WSL or over SSH.
    Terminal {
        /// Name of the local shell profile (empty = default). Used for
        /// [`Connection::Local`]; kept for the other kinds too (switching back).
        #[serde(default)]
        profile: String,
        /// Where the terminal runs: a local shell, a WSL distribution or an SSH host.
        /// Missing in files of older versions: local.
        #[serde(default, skip_serializing_if = "Connection::is_local")]
        connection: Connection,
        /// Working directory, if known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// Font zoom of this block in percent (100 = like all others; the global zoom
        /// applies on top).
        #[serde(default = "default_zoom", skip_serializing_if = "is_default_zoom")]
        zoom_percent: u16,
        /// A command line to run instead of an interactive shell (sidebar `command` widget).
        /// The block ends with the command; Enter runs it again. After a restart of the
        /// program it is not run before the user presses Enter.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run: Option<RunSpec>,
        /// The durable session of an SSH terminal: after a restart of the program the block
        /// attaches to it instead of starting a new shell. The connection is the block's `connection`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        durable: Option<DurableRef>,
        /// The durable session the block showed when its tab or workspace was saved: when the block connects,
        /// it takes that session up again if it is free (shown by no other block, attached by nobody); else it
        /// starts like a new block. Never used to attach without that check (a saved part can be loaded twice).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume: Option<DurableRef>,
        /// The block's own choice "durable on/off" (menu); `None`: the connection's setting.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        durable_mode: Option<bool>,
        /// An SSH terminal as another user (stored only; the terminal itself is handled elsewhere).
        /// Missing in older files and without a switch. A damaged value loads as `None`.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "lenient_run_as"
        )]
        run_as: Option<RunAs>,
        /// A local shell as administrator (Windows): started through the elevated helper after a UAC
        /// prompt; after a restart of the program only when the user clicks into the block or presses Enter.
        /// Missing in older files: a normal shell.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        admin: bool,
    },
    /// Overview and management of the connections; no terminal. `{"type":"connections"}`
    /// of older files loads with the default zoom.
    Connections {
        /// Font zoom of this block in percent (100 = like all others; the global zoom
        /// applies on top). Missing in older files: 100.
        #[serde(default = "default_zoom", skip_serializing_if = "is_default_zoom")]
        zoom_percent: u16,
    },
    /// A directory listing. A file opened in it is stored as the block's spec with
    /// this directory in `below`: [`BlockSpec::File`] or [`BlockSpec::Log`].
    Directory {
        /// The directory shown (absolute, as normalised by `tangram-fs`; empty: the home folder).
        #[serde(default)]
        path: String,
        /// Column the list is sorted by. Missing or unknown: by name.
        #[serde(default, skip_serializing_if = "DirSort::is_default")]
        sort: DirSort,
        /// Sorted in descending order.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        descending: bool,
        /// Hidden files are shown.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        show_hidden: bool,
        /// Where the files come from. Missing in older files: this machine.
        #[serde(default, skip_serializing_if = "Source::is_local")]
        source: Source,
        /// Font zoom of this block in percent (100 = like all others; the global zoom
        /// applies on top). Missing in older files: 100.
        #[serde(default = "default_zoom", skip_serializing_if = "is_default_zoom")]
        zoom_percent: u16,
    },
    /// The "System" block: graphs of CPU, memory and network.
    System {
        /// The curves shown. Missing: [`SysCurve::DEFAULT`].
        #[serde(
            default = "SysCurve::default_set",
            skip_serializing_if = "SysCurve::is_default_set"
        )]
        curves: Vec<SysCurve>,
        /// Which machine is measured. Missing in older files: this machine.
        #[serde(default, skip_serializing_if = "Source::is_local")]
        source: Source,
        /// Sort order of the disk list. Missing: mount point first.
        #[serde(default, skip_serializing_if = "DiskSort::is_default")]
        disk_sort: DiskSort,
        /// The disk the I/O graph shows (kernel name / `PhysicalDriveN`), the sum or all of them; missing: the sum.
        #[serde(default, skip_serializing_if = "DeviceChoice::is_total")]
        disk_io: DeviceChoice,
        /// The same for the network graph (interface name); only offered with more than one interface.
        #[serde(default, skip_serializing_if = "DeviceChoice::is_total")]
        net_if: DeviceChoice,
        /// Block zoom in percent; missing: 100.
        #[serde(default = "default_zoom", skip_serializing_if = "is_default_zoom")]
        zoom_percent: u16,
    },
    /// The "Processes" block: process list, compact or detailed, optionally as tree.
    Processes {
        /// Detailed view (command line, start time, threads, parent).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        detailed: bool,
        /// Shown as a tree (only in the detailed view).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        tree: bool,
        /// Column the list is sorted by. Missing or unknown: by name.
        #[serde(default, skip_serializing_if = "ProcSort::is_default")]
        sort: ProcSort,
        /// Sorted in descending order.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        descending: bool,
        /// Whose processes are listed. Missing in older files: this machine.
        #[serde(default, skip_serializing_if = "Source::is_local")]
        source: Source,
        /// Block zoom in percent; missing in older files: 100.
        #[serde(default = "default_zoom", skip_serializing_if = "is_default_zoom")]
        zoom_percent: u16,
    },
    /// A log file followed like `tail -F`. Opened from a directory block, the
    /// directory is kept in `below`, so that a restart shows the log again and "back" still
    /// leads to the directory.
    Log {
        /// The file (absolute, as normalised by `tangram-fs`).
        #[serde(default)]
        path: String,
        /// New lines are followed (scrolling to the end). Missing: yes.
        #[serde(default = "yes", skip_serializing_if = "is_yes")]
        follow: bool,
        /// Long lines wrap. `None`: not decided yet, the setting `window.wrap_by_default` applies;
        /// a state stored without the field (older versions) is "off".
        #[serde(default = "wrap_off", skip_serializing_if = "Option::is_none")]
        wrap: Option<bool>,
        /// The filter bar.
        #[serde(default, skip_serializing_if = "LogFilter::is_default")]
        filter: LogFilter,
        /// Where the file is. Missing in older files: this machine.
        #[serde(default, skip_serializing_if = "Source::is_local")]
        source: Source,
        /// The view below the log in the same block (a directory), if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<Box<BlockSpec>>,
        /// Font zoom of this block in percent (100 = like all others; the global zoom
        /// applies on top). Missing in older files: 100.
        #[serde(default = "default_zoom", skip_serializing_if = "is_default_zoom")]
        zoom_percent: u16,
    },
    /// A file in a file view: editor, Markdown, table, picture. Opened from a
    /// directory block, the directory is kept in `below` (like [`BlockSpec::Log`]).
    ///
    /// A file block of its own (`below` is `None`) may show several files in inner tabs
    /// (`tabs`, `active`); `file` is then the active one, so that an older version shows at
    /// least that file. Use [`BlockSpec::file_tabs`] and [`BlockSpec::file_block`] instead of the
    /// fields: they keep the list non-empty and the index in range.
    File {
        /// The shown file and the state of its view.
        #[serde(flatten)]
        file: OpenFile,
        /// Where the file is. Missing in older files: this machine.
        #[serde(default, skip_serializing_if = "Source::is_local")]
        source: Source,
        /// The view below the file in the same block (a directory), if any.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<Box<BlockSpec>>,
        /// All files of the block in tab order (also the one in `file`) when there are two or
        /// more; empty: only `file`. Missing in older files.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tabs: Vec<OpenFile>,
        /// Index of the active tab in `tabs`. Missing: the first.
        #[serde(default, skip_serializing_if = "is_zero_usize")]
        active: usize,
    },
    /// A remote desktop session. Only the connection is stored: a restored block waits
    /// for "Verbinden" (click or Enter) before it connects (`docs/requirements.md` §7).
    Rdp {
        /// Name of the `[[rdp]]` entry in `connections.toml`.
        #[serde(default)]
        connection: String,
    },
    /// The output of `befehl | tt view` or `tt view -- befehl` in a log view. The data itself is never
    /// stored: a block restored from a session shows that its stream is gone.
    Stream {
        /// The command line as typed (`tt view -- …`); empty for a pipe.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        /// `tt view -- befehl` (standard output and standard error apart, exit code); else a pipe.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        command: bool,
        /// The SSH connection the stream came from (its name); `None`: this machine. Only for showing: the block
        /// reads no files.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection: Option<String>,
        /// Long lines wrap. `None`: not decided yet, the setting `window.wrap_by_default` applies;
        /// a state stored without the field (older versions) is "off".
        #[serde(default = "wrap_off", skip_serializing_if = "Option::is_none")]
        wrap: Option<bool>,
        /// Font zoom of this block in percent.
        #[serde(default = "default_zoom", skip_serializing_if = "is_default_zoom")]
        zoom_percent: u16,
        /// While the program runs: the waiting stream this block takes (never stored; 0 after loading).
        #[serde(skip)]
        live: u64,
    },
    /// A block kind this version does not know.
    #[serde(other)]
    Unknown,
}

/// A durable session on the block's SSH connection.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DurableRef {
    /// Session ID: 32 hex characters, chosen by the program before the session is created.
    pub id: String,
}

/// A curve of the "System" block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SysCurve {
    /// CPU load, whole machine.
    Cpu,
    /// CPU load of every core.
    CpuCores,
    /// Memory in use.
    Memory,
    /// Swap / page file in use.
    Swap,
    /// Network, received.
    NetRx,
    /// Network, sent.
    NetTx,
    /// The list of disks with their fill level.
    Disks,
    /// Disk I/O, read.
    DiskRead,
    /// Disk I/O, written.
    DiskWrite,
    /// A curve of a newer version (never shown).
    #[serde(other)]
    Unknown,
}

impl SysCurve {
    /// The curves of a new block (and of a block without stored choice).
    pub const DEFAULT: [SysCurve; 9] = [
        SysCurve::Cpu,
        SysCurve::CpuCores,
        SysCurve::Memory,
        SysCurve::Swap,
        SysCurve::NetRx,
        SysCurve::NetTx,
        SysCurve::Disks,
        SysCurve::DiskRead,
        SysCurve::DiskWrite,
    ];

    fn default_set() -> Vec<SysCurve> {
        Self::DEFAULT.to_vec()
    }

    fn is_default_set(v: &[SysCurve]) -> bool {
        v == Self::DEFAULT
    }
}

/// Which device(s) a rate graph of a "System" block shows. Stored as a plain string (older files stored the disk
/// name as such): missing = [`Total`](Self::Total), `"*"` = [`All`](Self::All), anything else = one device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum DeviceChoice {
    /// One curve: the sum of all devices.
    #[default]
    Total,
    /// One curve for the named device (disk or network interface).
    One(String),
    /// One curve per device.
    All,
}

impl DeviceChoice {
    const ALL_MARK: &'static str = "*";

    /// Whether it is the sum of all devices.
    pub fn is_total(&self) -> bool {
        *self == DeviceChoice::Total
    }

    /// The device name of [`One`](Self::One).
    pub fn name(&self) -> Option<&str> {
        match self {
            DeviceChoice::One(n) => Some(n),
            _ => None,
        }
    }
}

impl From<String> for DeviceChoice {
    fn from(s: String) -> Self {
        match s.as_str() {
            "" => DeviceChoice::Total,
            Self::ALL_MARK => DeviceChoice::All,
            _ => DeviceChoice::One(s),
        }
    }
}

impl From<DeviceChoice> for String {
    fn from(c: DeviceChoice) -> Self {
        match c {
            DeviceChoice::Total => String::new(),
            DeviceChoice::All => DeviceChoice::ALL_MARK.to_owned(),
            DeviceChoice::One(n) => n,
        }
    }
}

/// Sort order of the disk list of a "System" block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiskSort {
    /// Fill level, fullest first.
    Fill,
    /// Mount point: `/` or `C:` first, then alphabetical. Also what an unknown value loads as.
    #[default]
    #[serde(other)]
    Mount,
}

impl DiskSort {
    fn is_default(&self) -> bool {
        *self == DiskSort::Mount
    }

    /// The other order.
    pub fn toggled(self) -> Self {
        match self {
            DiskSort::Mount => DiskSort::Fill,
            DiskSort::Fill => DiskSort::Mount,
        }
    }
}

/// Sort column of a "Processes" block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcSort {
    /// By process ID.
    Pid,
    /// By CPU load.
    Cpu,
    /// By memory use.
    Memory,
    /// By owner.
    User,
    /// By command line.
    Command,
    /// By start time.
    Started,
    /// By number of threads.
    Threads,
    /// By parent process ID.
    Parent,
    /// By name. Also what an unknown value of a newer version loads as (`serde(other)` must
    /// be the last variant).
    #[default]
    #[serde(other)]
    Name,
}

impl ProcSort {
    fn is_default(&self) -> bool {
        *self == ProcSort::Name
    }
}

/// The filter of a log block.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LogFilter {
    /// The filter bar is open.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
    /// The rows with input fields are folded away (only the level row stays; filter and search
    /// keep working). Older sessions have no such field: unfolded.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub folded: bool,
    /// Levels that are hidden (`error`, `warning`, `info`, `debug`, `none`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden_levels: Vec<String>,
    /// Show only lines that match.
    #[serde(skip_serializing_if = "LogPattern::is_empty")]
    pub show: LogPattern,
    /// Hide lines that match.
    #[serde(skip_serializing_if = "LogPattern::is_empty")]
    pub hide: LogPattern,
    /// Lines of context before and after a shown line (0..=10).
    #[serde(skip_serializing_if = "is_zero")]
    pub context: u8,
}

impl LogFilter {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// A text or regex pattern of the log filter.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LogPattern {
    /// The text to look for; empty matches everything.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// `text` is a regular expression instead of plain text.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub regex: bool,
    /// Upper and lower case differ.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub case_sensitive: bool,
}

impl LogPattern {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A stored state without a `wrap` field comes from before the setting: wrapping was off.
fn wrap_off() -> Option<bool> {
    Some(false)
}

fn yes() -> bool {
    true
}

fn is_yes(b: &bool) -> bool {
    *b
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// Sort column of a directory block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirSort {
    /// By size.
    Size,
    /// By time of the last modification.
    Modified,
    /// By type (extension).
    Kind,
    /// By name (natural order). Also what an unknown value of a newer version loads as
    /// (`serde(other)` must be the last variant).
    #[default]
    #[serde(other)]
    Name,
}

impl DirSort {
    fn is_default(&self) -> bool {
        *self == DirSort::Name
    }
}

/// A file shown in a block: which file, in which view, and where the user was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFile {
    /// Absolute path (as normalised by `tangram-fs`).
    pub path: String,
    /// The view chosen with "Öffnen als …"; [`FileView::Auto`]: chosen by type.
    #[serde(default, skip_serializing_if = "FileView::is_auto")]
    pub view: FileView,
    /// Cursor of the editor (character index).
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub cursor: usize,
    /// First visible line of the editor / scroll position of the other views (lines or rows).
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub top_line: usize,
    /// Line wrapping in the editor and the text views. `None`: not decided yet (a file just opened),
    /// the setting `window.wrap_by_default` applies; a choice, also "off", is stored and wins over
    /// the setting. A state stored without the field (older versions) is "off".
    #[serde(default = "wrap_off", skip_serializing_if = "Option::is_none")]
    pub wrap: Option<bool>,
    /// Zoom of the view in percent (100 = like the terminals).
    #[serde(default = "default_zoom", skip_serializing_if = "is_default_zoom")]
    pub zoom_percent: u16,
    /// The file does not exist yet (`tt edit` of a new file): while it is still missing, an empty editor is
    /// shown and saving creates it. A file that is missing without this mark is an error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub new_file: bool,
    /// "Automatisch neu laden": a change outside reloads the view without asking (never while it has
    /// unsaved changes of its own).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_reload: bool,
    /// A tab with the output of `tt view` ([`FileView::Stream`]; `path` is empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<Box<StreamTab>>,
}

/// The output of `befehl | tt view` or `tt view -- befehl` in a tab of a file block (like
/// [`BlockSpec::Stream`], whose fields it carries). The data itself is never stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamTab {
    /// The command line as typed (`tt view -- …`); empty for a pipe.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// `tt view -- befehl` (standard output and standard error apart, exit code); else a pipe.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub command: bool,
    /// The SSH connection the stream came from (its name); `None`: this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// While the program runs: the waiting stream the tab takes (never stored; 0 after loading).
    #[serde(skip)]
    pub live: u64,
}

impl OpenFile {
    /// `path` in the view chosen by type, at the start.
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            view: FileView::Auto,
            cursor: 0,
            top_line: 0,
            wrap: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            new_file: false,
            auto_reload: false,
            stream: None,
        }
    }

    /// A tab with the output stream of `tt view` (no path).
    pub fn stream(stream: StreamTab) -> Self {
        Self {
            view: FileView::Stream,
            stream: Some(Box::new(stream)),
            ..Self::new(String::new())
        }
    }

    /// Whether this is the output of `tt view` rather than a file.
    pub fn is_stream(&self) -> bool {
        self.view == FileView::Stream
    }
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

/// How a file is shown. New views (log) are added as variants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileView {
    /// Text editor.
    Editor,
    /// Rendered Markdown.
    Markdown,
    /// CSV/TSV as a table.
    Table,
    /// Picture.
    Image,
    /// Followed log (a view of its own, [`BlockSpec::Log`]).
    Log,
    /// "Cannot be shown" with the file details.
    Info,
    /// The output of `tt view` (a pipe or `tt view -- befehl`) in a tab of a file block: no file,
    /// [`OpenFile::stream`] says what it was.
    Stream,
    /// Chosen by file type. Also what an unknown value of a newer version loads as
    /// (`serde(other)` must be the last variant).
    #[default]
    #[serde(other)]
    Auto,
}

impl FileView {
    /// Whether the view is chosen by file type.
    pub fn is_auto(&self) -> bool {
        *self == FileView::Auto
    }
}

/// A command a terminal block runs instead of a shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSpec {
    /// Command line (interpreted by the shell of the profile, or by the SSH server).
    pub line: String,
    /// Block title (label of the widget).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
}

/// Where a terminal block runs.
///
/// Serialised as a tagged object (`{"kind": "ssh", "name": "web"}`); a local block stores no
/// connection at all.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Connection {
    /// A local shell (the block's `profile`).
    #[default]
    Local,
    /// A WSL distribution (`wsl.exe -d <distro>`).
    Wsl {
        /// Name of the distribution as `wsl -l` lists it.
        distro: String,
    },
    /// An SSH host: alias from `~/.ssh/config` / `connections.toml` or a typed
    /// `user@host[:port]`.
    Ssh {
        /// Alias or target of the SSH connection.
        name: String,
    },
}

impl Connection {
    /// Whether this is a local shell.
    pub fn is_local(&self) -> bool {
        matches!(self, Connection::Local)
    }
}

/// How a remote block becomes another user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    /// `sudo -u <user>` with the login user's password.
    Sudo,
    /// `su <user>` with the target user's password.
    Su,
}

/// The user a remote block runs as instead of the login user, e.g. root over
/// sudo. Serialised as `{"user": "root", "via": "sudo"}`; never holds a password.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct RunAs {
    /// Name of the target user (checked where it is used: `tangram_remote::run_as::valid_user`).
    pub user: String,
    /// How the user is reached: with sudo or with su.
    pub via: Via,
}

impl RunAs {
    /// A `RunAs` for `user`, switched to `via`.
    pub fn new(user: impl Into<String>, via: Via) -> Self {
        Self {
            user: user.into(),
            via,
        }
    }

    /// A stored value: an object with a non-empty `user` and a known `via`; anything else is
    /// `None`.
    fn from_value(v: &serde_json::Value) -> Option<Self> {
        let user = v.get("user")?.as_str()?;
        if user.trim().is_empty() || user.chars().any(char::is_control) {
            return None;
        }
        let via = match v.get("via")?.as_str()? {
            "sudo" => Via::Sudo,
            "su" => Via::Su,
            _ => return None,
        };
        Some(Self::new(user, via))
    }
}

/// Reads `run_as` of a terminal block: a damaged or unknown value (a newer version's `via`) is
/// `None`; it never costs the block.
fn lenient_run_as<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<RunAs>, D::Error> {
    let v = Option::<serde_json::Value>::deserialize(d)?;
    Ok(v.as_ref().and_then(RunAs::from_value))
}

/// Where the files or system data of a view block come from: this machine, or a
/// remote machine over an SSH connection and the helper on it.
///
/// Serialised like [`Connection`] (`{"kind": "remote", "connection": "web"}`, plus
/// `"run_as": {"user": "root", "via": "sudo"}` only when the block runs as another user); a local block stores no source at all. Whatever this version cannot provide (a
/// kind written by a newer version, a damaged entry, a `run_as` it does not understand) loads as
/// [`Source::Unavailable`] with the original value kept: the block says it is not available
/// instead of showing this machine's files under a foreign path (or the login user's view instead
/// of another user's), and saving the session writes the original value back (a newer version
/// can still use it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum Source {
    /// This machine.
    #[default]
    Local,
    /// A remote machine: the SSH connection of that name (the alias or typed target an SSH
    /// terminal block stores in [`Connection::Ssh`]; never a password). Resolved at run time.
    /// `run_as`: the user the block works as there (`None`: the login user).
    Remote {
        /// Name of the SSH connection.
        connection: String,
        /// The user to work as; `None`: the login user.
        run_as: Option<RunAs>,
    },
    /// A source this version cannot provide. Only loaded, never created by this version; keeps
    /// the stored value as written.
    Unavailable(Preserved),
}

/// The original value of a source this version cannot provide, kept for saving (compact JSON;
/// `None`: nothing kept, written as `{"kind": "unavailable"}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Preserved(Option<String>);

impl Preserved {
    /// The kept value as compact JSON.
    pub fn json(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

impl Source {
    /// The SSH connection `connection`, as the login user.
    pub fn remote(connection: impl Into<String>) -> Self {
        Source::Remote {
            connection: connection.into(),
            run_as: None,
        }
    }

    /// Whether this is this machine.
    pub fn is_local(&self) -> bool {
        matches!(self, Source::Local)
    }

    /// The SSH connection of a remote source.
    pub fn remote_connection(&self) -> Option<&str> {
        match self {
            Source::Remote { connection, .. } => Some(connection),
            _ => None,
        }
    }

    /// The user a remote source works as (`None`: the login user, or not remote).
    pub fn run_as(&self) -> Option<&RunAs> {
        match self {
            Source::Remote { run_as, .. } => run_as.as_ref(),
            _ => None,
        }
    }

    /// The same source as `run_as` (`None`: the login user). Sources that are not remote stay
    /// as they are.
    pub fn with_run_as(self, run_as: Option<RunAs>) -> Self {
        match self {
            Source::Remote { connection, .. } => Source::Remote { connection, run_as },
            other => other,
        }
    }

    /// A placeholder without a kept value.
    pub fn unavailable() -> Self {
        Source::Unavailable(Preserved(None))
    }

    fn from_value(v: serde_json::Value) -> Self {
        match v.get("kind").and_then(|k| k.as_str()) {
            Some("local") => return Source::Local,
            Some("unavailable") if v.as_object().is_some_and(|o| o.len() == 1) => {
                return Source::unavailable();
            }
            Some("remote") => {
                if let Some(c) = v.get("connection").and_then(|c| c.as_str())
                    && !c.trim().is_empty()
                {
                    // A `run_as` this version does not understand must never turn into the
                    // login user: it stays unavailable (and is written back as it was).
                    let run_as = match v.get("run_as") {
                        None | Some(serde_json::Value::Null) => Some(None),
                        Some(r) => RunAs::from_value(r).map(Some),
                    };
                    if let Some(run_as) = run_as {
                        return Source::Remote {
                            connection: c.to_owned(),
                            run_as,
                        };
                    }
                }
            }
            _ => {}
        }
        Source::Unavailable(Preserved(serde_json::to_string(&v).ok()))
    }
}

impl Serialize for Source {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let kept = match self {
            Source::Unavailable(p) => p
                .json()
                .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok()),
            _ => None,
        };
        if let Some(v) = kept {
            // As it was written (by a newer version, or damaged).
            return v.serialize(s);
        }
        let mut m = s.serialize_map(None)?;
        match self {
            Source::Local => m.serialize_entry("kind", "local")?,
            Source::Remote { connection, run_as } => {
                m.serialize_entry("kind", "remote")?;
                m.serialize_entry("connection", connection)?;
                if let Some(r) = run_as {
                    m.serialize_entry("run_as", r)?;
                }
            }
            Source::Unavailable(_) => m.serialize_entry("kind", "unavailable")?,
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for Source {
    /// Never fails on valid data: anything but a known kind is [`Source::Unavailable`] with the
    /// value kept (a damaged source must not cost the whole session, and must never turn into
    /// this machine).
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::from_value(serde_json::Value::deserialize(d)?))
    }
}

/// Block zoom without own setting (100 %).
pub const DEFAULT_ZOOM_PERCENT: u16 = 100;

fn default_zoom() -> u16 {
    DEFAULT_ZOOM_PERCENT
}

fn is_default_zoom(z: &u16) -> bool {
    *z == DEFAULT_ZOOM_PERCENT
}

impl BlockSpec {
    /// How much room the block wants for "arrange blocks automatically": the monitoring,
    /// directory and process blocks are small, everything else (also a file opened in a
    /// directory block) is large.
    pub fn class(&self) -> crate::arrange::BlockClass {
        use crate::arrange::BlockClass;
        match self {
            Self::System { .. } | Self::Processes { .. } | Self::Directory { .. } => {
                BlockClass::Small
            }
            _ => BlockClass::Large,
        }
    }

    /// A directory block showing `path`, sorted by name, without hidden files.
    pub fn directory(path: impl Into<String>) -> Self {
        Self::Directory {
            path: path.into(),
            sort: DirSort::Name,
            descending: false,
            show_hidden: false,
            source: Source::Local,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
        }
    }

    /// A "System" block with the default curves.
    pub fn system() -> Self {
        Self::System {
            curves: SysCurve::default_set(),
            source: Source::Local,
            disk_sort: DiskSort::Mount,
            disk_io: DeviceChoice::Total,
            net_if: DeviceChoice::Total,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
        }
    }

    /// A "Processes" block in the compact view, sorted by CPU load, highest first.
    pub fn processes() -> Self {
        Self::Processes {
            detailed: false,
            tree: false,
            sort: ProcSort::Cpu,
            descending: true,
            source: Source::Local,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
        }
    }

    /// A log block for `path`: following, no filter, nothing below.
    pub fn log(path: impl Into<String>) -> Self {
        Self::Log {
            path: path.into(),
            follow: true,
            wrap: None,
            filter: LogFilter::default(),
            source: Source::Local,
            below: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
        }
    }

    /// The block of an output stream of `tt view` (`live`: the waiting stream it takes).
    pub fn stream(title: String, command: bool, connection: Option<String>, live: u64) -> Self {
        Self::Stream {
            title,
            command,
            connection,
            wrap: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            live,
        }
    }

    /// The connections block with the default zoom.
    pub fn connections() -> Self {
        Self::Connections {
            zoom_percent: DEFAULT_ZOOM_PERCENT,
        }
    }

    /// A file block for `file` on this machine, nothing below.
    pub fn file(file: OpenFile) -> Self {
        Self::file_block(vec![file], 0, Source::Local).unwrap_or(Self::Unknown)
    }

    /// A file block of its own on `source` with `files` in inner tabs, `active` the shown one
    /// (clamped). `None` without files.
    pub fn file_block(files: Vec<OpenFile>, active: usize, source: Source) -> Option<Self> {
        let active = active.min(files.len().checked_sub(1)?);
        let file = files.get(active)?.clone();
        let (tabs, active) = if files.len() > 1 {
            (files, active)
        } else {
            (Vec::new(), 0)
        };
        Some(Self::File {
            file,
            source,
            below: None,
            tabs,
            active,
        })
    }

    /// The files of a file block in tab order and the index of the active one (in range; the
    /// list is never empty). A file opened in a directory block (`below`) is one file.
    /// `None` for other kinds.
    pub fn file_tabs(&self) -> Option<(Vec<OpenFile>, usize)> {
        let Self::File {
            file,
            below,
            tabs,
            active,
            ..
        } = self
        else {
            return None;
        };
        if below.is_some() || tabs.len() < 2 {
            return Some((vec![file.clone()], 0));
        }
        Some((tabs.clone(), (*active).min(tabs.len() - 1)))
    }

    /// Where the files or system data of a view block come from (`None`: terminals,
    /// connections, unknown kinds).
    pub fn source(&self) -> Option<&Source> {
        match self {
            Self::Directory { source, .. }
            | Self::System { source, .. }
            | Self::Processes { source, .. }
            | Self::Log { source, .. }
            | Self::File { source, .. } => Some(source),
            Self::Terminal { .. }
            | Self::Connections { .. }
            | Self::Rdp { .. }
            | Self::Stream { .. }
            | Self::Unknown => None,
        }
    }

    /// The same block on `source` (also the view below a file or log). No effect on blocks
    /// without a source. An SSH block hands its connection to the blocks opened from it here.
    pub fn with_source(mut self, new: Source) -> Self {
        if let Self::Log { below, .. } | Self::File { below, .. } = &mut self
            && let Some(b) = below.take()
        {
            *below = Some(Box::new(b.with_source(new.clone())));
        }
        match &mut self {
            Self::Directory { source, .. }
            | Self::System { source, .. }
            | Self::Processes { source, .. }
            | Self::Log { source, .. }
            | Self::File { source, .. } => *source = new,
            Self::Terminal { .. }
            | Self::Connections { .. }
            | Self::Rdp { .. }
            | Self::Stream { .. }
            | Self::Unknown => {}
        }
        self
    }

    /// A terminal with the given profile, no working directory and no block zoom.
    pub fn terminal(profile: impl Into<String>) -> Self {
        Self::Terminal {
            profile: profile.into(),
            connection: Connection::Local,
            cwd: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            run: None,
            durable: None,
            durable_mode: None,
            resume: None,
            run_as: None,
            admin: false,
        }
    }

    /// Sets the connection of a terminal (no effect on other kinds).
    #[must_use]
    pub fn with_connection(mut self, connection: Connection) -> Self {
        if let Self::Terminal { connection: c, .. } = &mut self {
            *c = connection;
        }
        self
    }

    /// Sets the working directory of a terminal (no effect on other kinds).
    #[must_use]
    pub fn with_cwd(mut self, cwd: Option<String>) -> Self {
        if let Self::Terminal { cwd: c, .. } = &mut self {
            *c = cwd;
        }
        self
    }

    /// Sets the block zoom of a terminal in percent (no effect on other kinds).
    #[must_use]
    pub fn with_zoom(mut self, zoom_percent: u16) -> Self {
        if let Self::Terminal {
            zoom_percent: z, ..
        } = &mut self
        {
            *z = zoom_percent;
        }
        self
    }

    /// Sets the command line a terminal runs instead of a shell (no effect on other kinds).
    #[must_use]
    pub fn with_run(mut self, run: Option<RunSpec>) -> Self {
        if let Self::Terminal { run: r, .. } = &mut self {
            *r = run;
        }
        self
    }

    /// Sets the durable session a terminal attaches to (no effect on other kinds).
    #[must_use]
    pub fn with_durable(mut self, durable: Option<DurableRef>) -> Self {
        if let Self::Terminal { durable: d, .. } = &mut self {
            *d = durable;
        }
        self
    }

    /// Sets the user an SSH terminal runs as (no effect on other kinds).
    #[must_use]
    pub fn with_run_as(mut self, run_as: Option<RunAs>) -> Self {
        if let Self::Terminal { run_as: r, .. } = &mut self {
            *r = run_as;
        }
        self
    }

    /// Makes a terminal one that runs as administrator (no effect on other kinds).
    #[must_use]
    pub fn with_admin(mut self, admin: bool) -> Self {
        if let Self::Terminal { admin: a, .. } = &mut self {
            *a = admin;
        }
        self
    }

    /// A terminal on an SSH connection (profile empty, no working directory).
    pub fn ssh_terminal(name: impl Into<String>) -> Self {
        Self::terminal("").with_connection(Connection::Ssh { name: name.into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_builders_set_exactly_their_field() {
        let full = BlockSpec::terminal("pwsh")
            .with_connection(Connection::Wsl { distro: "d".into() })
            .with_cwd(Some("/x".into()))
            .with_zoom(121)
            .with_run(Some(RunSpec {
                line: "make".into(),
                title: String::new(),
            }))
            .with_durable(Some(DurableRef { id: "s".into() }))
            .with_admin(true);
        assert_eq!(
            full,
            BlockSpec::Terminal {
                profile: "pwsh".into(),
                connection: Connection::Wsl { distro: "d".into() },
                cwd: Some("/x".into()),
                zoom_percent: 121,
                run: Some(RunSpec {
                    line: "make".into(),
                    title: String::new()
                }),
                durable: Some(DurableRef { id: "s".into() }),
                durable_mode: None,
                resume: None,
                run_as: None,
                admin: true,
            }
        );
        // Without a call the defaults of `terminal` stay.
        assert_eq!(
            BlockSpec::terminal("").with_cwd(None).with_run_as(None),
            BlockSpec::terminal("")
        );
        let ssh = BlockSpec::ssh_terminal("web");
        assert!(matches!(
            &ssh,
            BlockSpec::Terminal { profile, connection: Connection::Ssh { name }, .. }
                if profile.is_empty() && name == "web"
        ));
    }

    #[test]
    fn terminal_builders_ignore_other_kinds() {
        let dir = BlockSpec::directory("C:\\");
        let same = dir
            .clone()
            .with_connection(Connection::Local)
            .with_cwd(Some("x".into()))
            .with_zoom(150)
            .with_admin(true)
            .with_run_as(None)
            .with_durable(None)
            .with_run(None);
        assert_eq!(same, dir);
    }

    #[test]
    fn terminal_roundtrip() {
        let s = BlockSpec::Terminal {
            profile: "pwsh".into(),
            connection: Connection::Local,
            cwd: Some("C:\\x".into()),
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            run: None,
            durable: None,
            durable_mode: None,
            resume: None,
            run_as: None,
            admin: false,
        };
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(j, r#"{"type":"terminal","profile":"pwsh","cwd":"C:\\x"}"#);
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), s);

        let z = BlockSpec::Terminal {
            profile: "cmd".into(),
            connection: Connection::Local,
            cwd: None,
            zoom_percent: 121,
            run: None,
            durable: None,
            durable_mode: None,
            resume: None,
            run_as: None,
            admin: false,
        };
        let j = serde_json::to_string(&z).unwrap();
        assert_eq!(
            j,
            r#"{"type":"terminal","profile":"cmd","zoom_percent":121}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), z);
    }

    #[test]
    fn connections_roundtrip() {
        let ssh = BlockSpec::Terminal {
            profile: "pwsh".into(),
            connection: Connection::Ssh { name: "web".into() },
            cwd: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            run: None,
            durable: None,
            durable_mode: None,
            resume: None,
            run_as: None,
            admin: false,
        };
        let j = serde_json::to_string(&ssh).unwrap();
        assert_eq!(
            j,
            r#"{"type":"terminal","profile":"pwsh","connection":{"kind":"ssh","name":"web"}}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), ssh);

        let wsl = BlockSpec::Terminal {
            profile: String::new(),
            connection: Connection::Wsl {
                distro: "kali-linux".into(),
            },
            cwd: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            run: None,
            durable: None,
            durable_mode: None,
            resume: None,
            run_as: None,
            admin: false,
        };
        let j = serde_json::to_string(&wsl).unwrap();
        assert_eq!(
            j,
            r#"{"type":"terminal","profile":"","connection":{"kind":"wsl","distro":"kali-linux"}}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), wsl);
    }

    #[test]
    fn old_files_load_as_local() {
        // Written before connections existed.
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"terminal","profile":"cmd","cwd":"C:\\x"}"#).unwrap();
        assert!(matches!(
            s,
            BlockSpec::Terminal { connection: Connection::Local, ref profile, .. } if profile == "cmd"
        ));
    }

    #[test]
    fn missing_fields_default() {
        let s: BlockSpec = serde_json::from_str(r#"{"type":"terminal"}"#).unwrap();
        assert_eq!(s, BlockSpec::terminal(""));
    }

    #[test]
    fn run_roundtrip() {
        let s = BlockSpec::Terminal {
            profile: String::new(),
            connection: Connection::Local,
            cwd: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            run: Some(RunSpec {
                line: "htop".into(),
                title: "Top".into(),
            }),
            durable: None,
            durable_mode: None,
            resume: None,
            run_as: None,
            admin: false,
        };
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(
            j,
            r#"{"type":"terminal","profile":"","run":{"line":"htop","title":"Top"}}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), s);
    }

    #[test]
    fn durable_fields_roundtrip_and_stay_out_when_unset() {
        let s = BlockSpec::Terminal {
            profile: String::new(),
            connection: Connection::Ssh { name: "web".into() },
            cwd: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            run: None,
            durable: Some(DurableRef {
                id: "0123456789abcdef0123456789abcdef".into(),
            }),
            durable_mode: Some(false),
            resume: None,
            run_as: None,
            admin: false,
        };
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(
            j,
            r#"{"type":"terminal","profile":"","connection":{"kind":"ssh","name":"web"},"durable":{"id":"0123456789abcdef0123456789abcdef"},"durable_mode":false}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), s);
        // Files of older versions have neither field.
        let old: BlockSpec = serde_json::from_str(
            r#"{"type":"terminal","profile":"","connection":{"kind":"ssh","name":"web"}}"#,
        )
        .unwrap();
        assert!(matches!(
            old,
            BlockSpec::Terminal {
                durable: None,
                durable_mode: None,
                resume: None,
                ..
            }
        ));
    }

    #[test]
    fn the_session_to_take_up_again_roundtrips() {
        let j = r#"{"type":"terminal","profile":"","connection":{"kind":"ssh","name":"web"},"resume":{"id":"ab"}}"#;
        let s: BlockSpec = serde_json::from_str(j).unwrap();
        assert!(matches!(
            &s,
            BlockSpec::Terminal {
                durable: None,
                resume: Some(r),
                ..
            } if r.id == "ab"
        ));
        assert_eq!(serde_json::to_string(&s).unwrap(), j);
    }

    #[test]
    fn connections_block_roundtrip() {
        let j = serde_json::to_string(&BlockSpec::connections()).unwrap();
        assert_eq!(j, r#"{"type":"connections"}"#);
        assert_eq!(
            serde_json::from_str::<BlockSpec>(&j).unwrap(),
            BlockSpec::connections()
        );
    }

    #[test]
    fn block_zoom_of_views_is_stored_and_old_files_load() {
        // Files of versions without the field (also the unit-like connections block).
        for old in [
            r#"{"type":"connections"}"#,
            r#"{"type":"directory","path":"/x"}"#,
            r#"{"type":"log","path":"/x.log","wrap":false}"#,
        ] {
            let s: BlockSpec = serde_json::from_str(old).unwrap();
            assert_ne!(s, BlockSpec::Unknown, "{old}");
            // Default zoom is not written again.
            assert_eq!(serde_json::to_string(&s).unwrap(), old);
        }
        let mut c = BlockSpec::connections();
        if let BlockSpec::Connections { zoom_percent } = &mut c {
            *zoom_percent = 130;
        }
        let j = serde_json::to_string(&c).unwrap();
        assert_eq!(j, r#"{"type":"connections","zoom_percent":130}"#);
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), c);
        let d: BlockSpec =
            serde_json::from_str(r#"{"type":"directory","path":"/x","zoom_percent":80}"#).unwrap();
        assert!(matches!(
            d,
            BlockSpec::Directory {
                zoom_percent: 80,
                ..
            }
        ));
        let l: BlockSpec = serde_json::from_str(
            r#"{"type":"log","path":"/x.log","below":{"type":"directory","path":"/","zoom_percent":90},"zoom_percent":150}"#,
        )
        .unwrap();
        assert!(matches!(
            l,
            BlockSpec::Log { zoom_percent: 150, below: Some(b), .. }
                if matches!(*b, BlockSpec::Directory { zoom_percent: 90, .. })
        ));
    }

    #[test]
    fn directory_roundtrip() {
        let d = BlockSpec::directory("C:\\Users");
        let j = serde_json::to_string(&d).unwrap();
        assert_eq!(j, r#"{"type":"directory","path":"C:\\Users"}"#);
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), d);

        let full = BlockSpec::Directory {
            path: "/home/x".into(),
            sort: DirSort::Modified,
            descending: true,
            show_hidden: true,
            source: Source::Local,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
        };
        let j = serde_json::to_string(&full).unwrap();
        assert_eq!(
            j,
            r#"{"type":"directory","path":"/home/x","sort":"modified","descending":true,"show_hidden":true}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), full);
    }

    #[test]
    fn file_with_directory_below_roundtrip() {
        let mut f = OpenFile::new("C:/t/a.md");
        let spec = BlockSpec::File {
            file: f.clone(),
            source: Source::Local,
            below: Some(Box::new(BlockSpec::directory("C:/t"))),
            tabs: Vec::new(),
            active: 0,
        };
        let j = serde_json::to_string(&spec).unwrap();
        assert_eq!(
            j,
            r#"{"type":"file","path":"C:/t/a.md","below":{"type":"directory","path":"C:/t"}}"#
        );
        assert_eq!(
            serde_json::from_str::<BlockSpec>(&j).unwrap(),
            decided(spec.clone())
        );

        f.view = FileView::Editor;
        f.cursor = 12;
        f.top_line = 3;
        f.wrap = Some(true);
        f.zoom_percent = 120;
        let spec = BlockSpec::File {
            file: f.clone(),
            source: Source::Local,
            below: None,
            tabs: Vec::new(),
            active: 0,
        };
        let j = serde_json::to_string(&spec).unwrap();
        assert_eq!(
            j,
            r#"{"type":"file","path":"C:/t/a.md","view":"editor","cursor":12,"top_line":3,"wrap":true,"zoom_percent":120}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), spec);
        // A view of a newer version: chosen by type again; unknown fields are ignored.
        let g: BlockSpec =
            serde_json::from_str(r#"{"type":"file","path":"x","view":"hex","extra":1}"#).unwrap();
        assert!(
            matches!(g, BlockSpec::File { file, below: None, .. } if file.view == FileView::Auto)
        );
        // A damaged entry without a path is not a file block.
        assert!(serde_json::from_str::<BlockSpec>(r#"{"type":"file"}"#).is_err());
    }

    /// `spec` as it comes back from a file: a state without `wrap` loads as "off" (decided).
    fn decided_file(mut f: OpenFile) -> OpenFile {
        f.wrap = f.wrap.or(Some(false));
        f
    }

    fn decided(mut spec: BlockSpec) -> BlockSpec {
        match &mut spec {
            BlockSpec::File {
                file, below, tabs, ..
            } => {
                *file = decided_file(file.clone());
                *tabs = tabs.iter().cloned().map(decided_file).collect();
                if let Some(b) = below.take() {
                    *below = Some(Box::new(decided(*b)));
                }
            }
            BlockSpec::Log { wrap, below, .. } => {
                *wrap = wrap.or(Some(false));
                if let Some(b) = below.take() {
                    *below = Some(Box::new(decided(*b)));
                }
            }
            BlockSpec::Stream { wrap, .. } => *wrap = wrap.or(Some(false)),
            _ => {}
        }
        spec
    }

    #[test]
    fn wrap_choice_is_saved_also_when_off_and_old_states_load_as_off() {
        let mut f = OpenFile::new("/t/a.txt");
        // Not decided yet: nothing stored.
        let undecided = serde_json::to_string(&BlockSpec::file(f.clone())).unwrap();
        assert!(!undecided.contains("wrap"), "{undecided}");
        // An explicit "off" is stored, so that the setting does not turn it on again.
        f.wrap = Some(false);
        let off = serde_json::to_string(&BlockSpec::file(f.clone())).unwrap();
        assert!(off.contains(r#""wrap":false"#), "{off}");
        assert_eq!(
            serde_json::from_str::<BlockSpec>(&off).unwrap(),
            BlockSpec::file(f.clone())
        );
        f.wrap = Some(true);
        let on = serde_json::to_string(&BlockSpec::file(f.clone())).unwrap();
        assert!(on.contains(r#""wrap":true"#), "{on}");
        assert_eq!(
            serde_json::from_str::<BlockSpec>(&on).unwrap(),
            BlockSpec::file(f)
        );
        // A state of an older version has no field: wrapping was off.
        let old: BlockSpec = serde_json::from_str(&undecided).unwrap();
        assert!(matches!(old, BlockSpec::File { file, .. } if file.wrap == Some(false)));
        let log: BlockSpec = serde_json::from_str(r#"{"type":"log","path":"/x"}"#).unwrap();
        assert!(matches!(
            log,
            BlockSpec::Log {
                wrap: Some(false),
                ..
            }
        ));
        let log = serde_json::to_string(&BlockSpec::log("/x")).unwrap();
        assert!(!log.contains("wrap"), "{log}");
    }

    #[test]
    fn auto_reload_is_saved_and_old_states_load() {
        let mut f = OpenFile::new("/t/a.md");
        let off = serde_json::to_string(&BlockSpec::file(f.clone())).unwrap();
        assert!(!off.contains("auto_reload"), "{off}");
        f.auto_reload = true;
        let j = serde_json::to_string(&BlockSpec::file(f.clone())).unwrap();
        assert!(j.contains(r#""auto_reload":true"#), "{j}");
        let back: BlockSpec = serde_json::from_str(&j).unwrap();
        assert_eq!(back, decided(BlockSpec::file(f)));
        let old: BlockSpec = serde_json::from_str(&off).unwrap();
        assert!(matches!(old, BlockSpec::File { file, .. } if !file.auto_reload));
    }

    #[test]
    fn file_block_with_tabs_roundtrip_and_old_files() {
        let mut a = OpenFile::new("/t/a.md");
        a.cursor = 5;
        let mut b = OpenFile::new("/t/b.csv");
        b.view = FileView::Editor;
        b.cursor = 7;
        b.top_line = 2;
        let spec =
            BlockSpec::file_block(vec![a.clone(), b.clone()], 1, Source::remote("web")).unwrap();
        let (files, active) = spec.file_tabs().unwrap();
        assert_eq!(
            (files.as_slice(), active),
            ([a.clone(), b.clone()].as_slice(), 1)
        );
        let j = serde_json::to_string(&spec).unwrap();
        // The active file is also stored in the old fields: an older version shows it.
        assert!(
            j.starts_with(r#"{"type":"file","path":"/t/b.csv","view":"editor","cursor":7"#),
            "{j}"
        );
        assert!(j.contains(r#""active":1"#), "{j}");
        let back: BlockSpec = serde_json::from_str(&j).unwrap();
        assert_eq!(back, decided(spec));
        assert_eq!(
            back.file_tabs(),
            Some((vec![decided_file(a.clone()), decided_file(b.clone())], 1))
        );
        // What an older version reads (unknown fields ignored): the active file.
        #[derive(Deserialize)]
        struct Old {
            #[serde(flatten)]
            file: OpenFile,
        }
        let old: Old = serde_json::from_str(&j).unwrap();
        assert_eq!(old.file, decided_file(b.clone()));

        // A state of an older version: one file, one tab.
        let old = r#"{"type":"file","path":"/t/a.md","cursor":5}"#;
        let s: BlockSpec = serde_json::from_str(old).unwrap();
        assert_eq!(s.file_tabs(), Some((vec![decided_file(a.clone())], 0)));
        assert_eq!(s, decided(BlockSpec::file(a.clone())));
        // One file stores no tab list; the missing `wrap` is now written (as "off").
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"type":"file","path":"/t/a.md","cursor":5,"wrap":false}"#
        );

        // A damaged index is clamped; an empty list is no file block.
        let j = r#"{"type":"file","path":"/t/b.csv","tabs":[{"path":"/t/a.md"},{"path":"/t/b.csv"}],"active":9}"#;
        let s: BlockSpec = serde_json::from_str(j).unwrap();
        assert_eq!(s.file_tabs().map(|(f, i)| (f.len(), i)), Some((2, 1)));
        assert!(BlockSpec::file_block(Vec::new(), 0, Source::Local).is_none());
        let s = BlockSpec::file_block(vec![a.clone(), b.clone()], 7, Source::Local).unwrap();
        assert_eq!(s.file_tabs().map(|(_, i)| i), Some(1));
        // A file opened in a directory block is one file, whatever else is stored.
        let mut d = s.clone();
        if let BlockSpec::File { below, .. } = &mut d {
            *below = Some(Box::new(BlockSpec::directory("/t")));
        }
        assert_eq!(d.file_tabs(), Some((vec![b.clone()], 0)));
        assert!(BlockSpec::directory("/t").file_tabs().is_none());
    }

    #[test]
    fn stream_tabs_roundtrip_without_their_live_stream() {
        let ping = OpenFile::stream(StreamTab {
            title: "ping -t localhost".into(),
            command: true,
            connection: Some("web".into()),
            live: 7,
        });
        assert!(ping.is_stream() && ping.path.is_empty());
        let pipe = OpenFile::stream(StreamTab {
            title: String::new(),
            command: false,
            connection: None,
            live: 8,
        });
        let file = OpenFile::new("/t/a.md");
        let spec = BlockSpec::file_block(vec![file.clone(), ping, pipe], 1, Source::Local).unwrap();
        let j = serde_json::to_string(&spec).unwrap();
        assert!(j.contains(r#""view":"stream""#), "{j}");
        assert!(!j.contains("live"), "{j}");
        let back: BlockSpec = serde_json::from_str(&j).unwrap();
        let (files, active) = back.file_tabs().unwrap();
        assert_eq!(active, 1);
        assert_eq!(files[0], decided_file(file));
        let s = files[1].stream.as_ref().unwrap();
        assert_eq!(
            (s.title.as_str(), s.command, s.connection.as_deref(), s.live),
            ("ping -t localhost", true, Some("web"), 0)
        );
        assert!(files[2].is_stream());
        assert_eq!(files[2].stream.as_ref().map(|s| s.title.as_str()), Some(""));
        // An older version reads a view it does not know as "chosen by type".
        let f: OpenFile = serde_json::from_str(r#"{"path":"","view":"something-new"}"#).unwrap();
        assert_eq!(f.view, FileView::Auto);

        // A stream block of an earlier version still loads as such.
        let old = r#"{"type":"stream","title":"ping x","command":true}"#;
        let s: BlockSpec = serde_json::from_str(old).unwrap();
        assert!(
            matches!(
                s,
                BlockSpec::Stream {
                    command: true,
                    live: 0,
                    ..
                }
            ),
            "{s:?}"
        );
    }

    #[test]
    fn directory_tolerates_missing_and_unknown_fields() {
        // Missing path (damaged file) and a sort column of a newer version.
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"directory","sort":"owner","extra":1}"#).unwrap();
        assert_eq!(s, BlockSpec::directory(""));
    }

    #[test]
    fn system_roundtrip_and_old_files() {
        let d = BlockSpec::system();
        let j = serde_json::to_string(&d).unwrap();
        assert_eq!(j, r#"{"type":"system"}"#);
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), d);
        // Own choice, also "none"; a curve of a newer version loads as Unknown.
        for curves in [vec![SysCurve::Swap, SysCurve::CpuCores], vec![]] {
            let s = BlockSpec::System {
                curves,
                source: Source::Local,
                disk_sort: DiskSort::Fill,
                disk_io: DeviceChoice::One("sda".to_owned()),
                net_if: DeviceChoice::All,
                zoom_percent: 130,
            };
            let j = serde_json::to_string(&s).unwrap();
            assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), s);
        }
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"system","curves":["cpu","gpu"]}"#).unwrap();
        assert_eq!(
            s,
            BlockSpec::System {
                curves: vec![SysCurve::Cpu, SysCurve::Unknown],
                source: Source::Local,
                disk_sort: DiskSort::Mount,
                disk_io: DeviceChoice::Total,
                net_if: DeviceChoice::Total,
                zoom_percent: DEFAULT_ZOOM_PERCENT,
            }
        );
        // Older files stored the disk name as such; "*" is "all".
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"system","disk_io":"sda","net_if":"*"}"#).unwrap();
        assert!(matches!(&s, BlockSpec::System { disk_io, net_if, .. }
            if *disk_io == DeviceChoice::One("sda".into()) && *net_if == DeviceChoice::All));
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"type":"system","disk_io":"sda","net_if":"*"}"#
        );
    }

    #[test]
    fn system_default_shows_all_curves() {
        // Every curve the block can draw (all but the placeholder for newer versions).
        let all = [
            SysCurve::Cpu,
            SysCurve::CpuCores,
            SysCurve::Memory,
            SysCurve::Swap,
            SysCurve::NetRx,
            SysCurve::NetTx,
            SysCurve::Disks,
            SysCurve::DiskRead,
            SysCurve::DiskWrite,
        ];
        assert_eq!(SysCurve::DEFAULT, all);
        // A block without stored choice (older files) shows all of them.
        let s: BlockSpec = serde_json::from_str(r#"{"type":"system"}"#).unwrap();
        assert!(matches!(&s, BlockSpec::System { curves, .. } if curves == &all));
        // An explicit choice, even the former default set, stays as saved.
        let old = r#"{"type":"system","curves":["cpu","memory","net_rx","net_tx","disks","disk_read","disk_write"]}"#;
        let s: BlockSpec = serde_json::from_str(old).unwrap();
        assert!(matches!(&s, BlockSpec::System { curves, .. } if curves.len() == 7));
        assert!(serde_json::to_string(&s).unwrap().contains("curves"));
    }

    #[test]
    fn processes_roundtrip_and_old_files() {
        let d = BlockSpec::processes();
        let j = serde_json::to_string(&d).unwrap();
        assert_eq!(j, r#"{"type":"processes","sort":"cpu","descending":true}"#);
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), d);
        // A list sorted by name is the stored default: old files and "Name ascending" stay as they are.
        let by_name = BlockSpec::Processes {
            detailed: false,
            tree: false,
            sort: ProcSort::Name,
            descending: false,
            source: Source::Local,
            zoom_percent: 100,
        };
        let j = serde_json::to_string(&by_name).unwrap();
        assert_eq!(j, r#"{"type":"processes"}"#);
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), by_name);
        let full = BlockSpec::Processes {
            detailed: true,
            tree: true,
            sort: ProcSort::Memory,
            descending: true,
            source: Source::Local,
            zoom_percent: 130,
        };
        let j = serde_json::to_string(&full).unwrap();
        assert_eq!(
            j,
            r#"{"type":"processes","detailed":true,"tree":true,"sort":"memory","descending":true,"zoom_percent":130}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), full);
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"processes","sort":"io","extra":1}"#).unwrap();
        assert_eq!(s, by_name);
    }

    #[test]
    fn log_roundtrip() {
        let l = BlockSpec::log("C:\\logs\\app.log");
        let j = serde_json::to_string(&l).unwrap();
        assert_eq!(j, r#"{"type":"log","path":"C:\\logs\\app.log"}"#);
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), decided(l));

        let full = BlockSpec::Log {
            path: "/var/log/syslog".into(),
            follow: false,
            wrap: Some(true),
            filter: LogFilter {
                open: true,
                folded: false,
                hidden_levels: vec!["debug".into(), "none".into()],
                show: LogPattern {
                    text: "GET".into(),
                    regex: false,
                    case_sensitive: true,
                },
                hide: LogPattern {
                    text: "/health".into(),
                    regex: true,
                    case_sensitive: false,
                },
                context: 2,
            },
            source: Source::Local,
            below: Some(Box::new(BlockSpec::directory("/var/log"))),
            zoom_percent: DEFAULT_ZOOM_PERCENT,
        };
        let j = serde_json::to_string(&full).unwrap();
        assert_eq!(
            j,
            r#"{"type":"log","path":"/var/log/syslog","follow":false,"wrap":true,"filter":{"open":true,"hidden_levels":["debug","none"],"show":{"text":"GET","case_sensitive":true},"hide":{"text":"/health","regex":true},"context":2},"below":{"type":"directory","path":"/var/log"}}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), full);
    }

    #[test]
    fn log_filter_folded_roundtrip_and_old_sessions() {
        let spec = BlockSpec::Log {
            path: "a.log".into(),
            follow: true,
            wrap: Some(false),
            filter: LogFilter {
                open: true,
                folded: true,
                ..LogFilter::default()
            },
            source: Source::Local,
            below: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
        };
        let j = serde_json::to_string(&spec).unwrap();
        assert!(j.contains(r#""filter":{"open":true,"folded":true}"#), "{j}");
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), spec);
        // A session from before the field: unfolded.
        let old =
            r#"{"type":"log","path":"a.log","wrap":false,"filter":{"open":true,"context":1}}"#;
        let BlockSpec::Log { filter, .. } = serde_json::from_str::<BlockSpec>(old).unwrap() else {
            panic!("not a log");
        };
        assert!(filter.open && !filter.folded);
        // Unfolded is not written.
        let j = serde_json::to_string(&LogFilter {
            open: true,
            ..LogFilter::default()
        })
        .unwrap();
        assert_eq!(j, r#"{"open":true}"#);
    }

    #[test]
    fn log_tolerates_damaged_fields() {
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"log","filter":{"extra":1},"x":2}"#).unwrap();
        assert_eq!(s, decided(BlockSpec::log("")));
        // A kind of a newer version below the log loads as unknown.
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"log","path":"a","below":{"type":"vnc"}}"#).unwrap();
        assert!(matches!(s, BlockSpec::Log { below: Some(b), .. } if *b == BlockSpec::Unknown));
    }

    #[test]
    fn unknown_type_loads_as_unknown() {
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"vnc","host":"h","extra":[1,2]}"#).unwrap();
        assert_eq!(s, BlockSpec::Unknown);
    }

    #[test]
    fn rdp_roundtrip_and_no_source() {
        let spec = BlockSpec::Rdp {
            connection: "pc".to_owned(),
        };
        let j = serde_json::to_string(&spec).unwrap();
        assert_eq!(j, r#"{"type":"rdp","connection":"pc"}"#);
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), spec);
        assert_eq!(spec.source(), None);
        assert_eq!(spec.clone().with_source(Source::remote("x")), spec);
        // Missing fields load (an empty name shows "not found" in the block).
        assert_eq!(
            serde_json::from_str::<BlockSpec>(r#"{"type":"rdp"}"#).unwrap(),
            BlockSpec::Rdp {
                connection: String::new()
            }
        );
    }

    /// The view kinds with a source, local (as `new` builds them).
    fn view_specs() -> Vec<BlockSpec> {
        vec![
            BlockSpec::directory("/home/u"),
            BlockSpec::system(),
            BlockSpec::processes(),
            BlockSpec::log("/var/log/syslog"),
            BlockSpec::File {
                file: OpenFile::new("/home/u/a.md"),
                source: Source::Local,
                below: Some(Box::new(BlockSpec::directory("/home/u"))),
                tabs: Vec::new(),
                active: 0,
            },
        ]
    }

    #[test]
    fn views_store_no_local_source_and_old_files_load_as_local() {
        for spec in view_specs() {
            assert_eq!(spec.source(), Some(&Source::Local));
            let j = serde_json::to_string(&spec).unwrap();
            // Local is not written: files stay as before and load in older versions.
            assert!(!j.contains("source"), "{j}");
            assert_eq!(
                serde_json::from_str::<BlockSpec>(&j).unwrap(),
                decided(spec)
            );
        }
        // Explicitly local.
        let s: BlockSpec =
            serde_json::from_str(r#"{"type":"system","source":{"kind":"local"}}"#).unwrap();
        assert_eq!(s, BlockSpec::system());
        assert_eq!(BlockSpec::terminal("").source(), None);
        assert_eq!(BlockSpec::connections().source(), None);
    }

    #[test]
    fn foreign_sources_load_as_unavailable_and_are_written_back_unchanged() {
        // A kind of a newer version, damaged values, a value without kind, a remote source
        // without connection: never local, the rest of the block still loads, and saving
        // writes the original value back.
        for src in [
            r#"{"extra":1,"kind":"ssh","name":"web"}"#,
            // (keys in sorted order: the kept value is compact JSON with sorted keys)
            r#"{"distro":{"n":[1,2.5,null,true],"name":"x"},"kind":"wsl"}"#,
            r#""local""#,
            r#"7"#,
            r#"{}"#,
            r#"{"kind":"remote"}"#,
            r#"{"connection":"  ","kind":"remote"}"#,
            r#"{"kind":"unavailable","why":"newer"}"#,
        ] {
            let j = format!(r#"{{"type":"directory","path":"/srv","source":{src}}}"#);
            let s: BlockSpec = serde_json::from_str(&j).unwrap();
            let Some(Source::Unavailable(kept)) = s.source() else {
                panic!("{src}: {:?}", s.source());
            };
            assert_eq!(kept.json(), Some(src), "kept as written");
            assert!(matches!(&s, BlockSpec::Directory { path, .. } if path == "/srv"));
            let again = serde_json::to_string(&s).unwrap();
            assert!(again.contains(&format!(r#""source":{src}"#)), "{again}");
            assert_eq!(serde_json::from_str::<BlockSpec>(&again).unwrap(), s);
        }
        // The bare placeholder stays the bare placeholder.
        let j = r#"{"type":"directory","path":"/srv","source":{"kind":"unavailable"}}"#;
        let s: BlockSpec = serde_json::from_str(j).unwrap();
        assert_eq!(s.source(), Some(&Source::unavailable()));
        assert_eq!(serde_json::to_string(&s).unwrap(), j);
        // Flattened file fields and the source side by side, also in the view below.
        let j = r#"{"type":"file","path":"/a","view":"editor","source":{"kind":"x"},"below":{"type":"directory","path":"/","source":{"kind":"y"}}}"#;
        let s: BlockSpec = serde_json::from_str(j).unwrap();
        let BlockSpec::File {
            file,
            source: Source::Unavailable(kept),
            below: Some(below),
            ..
        } = &s
        else {
            panic!("{s:?}");
        };
        assert_eq!((file.path.as_str(), file.view), ("/a", FileView::Editor));
        assert_eq!(kept.json(), Some(r#"{"kind":"x"}"#));
        assert!(
            matches!(below.source(), Some(Source::Unavailable(k)) if k.json() == Some(r#"{"kind":"y"}"#))
        );
        let again = serde_json::to_string(&s).unwrap();
        assert!(again.contains(r#""source":{"kind":"x"}"#), "{again}");
        assert!(again.contains(r#""source":{"kind":"y"}"#), "{again}");
    }

    #[test]
    fn admin_is_written_only_when_set_and_old_files_load_as_normal_shells() {
        // An older file (no `admin`): a normal shell, written back byte for byte.
        let old = r#"{"type":"terminal","profile":"pwsh","cwd":"C:\\x"}"#;
        let s: BlockSpec = serde_json::from_str(old).unwrap();
        assert!(matches!(s, BlockSpec::Terminal { admin: false, .. }));
        assert_eq!(serde_json::to_string(&s).unwrap(), old);
        // As administrator: the flag is stored and read back.
        let mut a = s;
        if let BlockSpec::Terminal { admin, .. } = &mut a {
            *admin = true;
        }
        let j = serde_json::to_string(&a).unwrap();
        assert_eq!(
            j,
            r#"{"type":"terminal","profile":"pwsh","cwd":"C:\\x","admin":true}"#
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), a);
    }

    #[test]
    fn run_as_is_written_only_when_set_and_old_files_load_unchanged() {
        // A file of an older version (no `run_as`): the login user, written back byte for byte.
        let old =
            r#"{"type":"directory","path":"/etc","source":{"kind":"remote","connection":"web"}}"#;
        let s: BlockSpec = serde_json::from_str(old).unwrap();
        assert_eq!(s.source(), Some(&Source::remote("web")));
        assert_eq!(s.source().and_then(Source::run_as), None);
        assert_eq!(serde_json::to_string(&s).unwrap(), old);

        // With a switch: the object with `run_as`.
        let root = RunAs::new("root", Via::Sudo);
        let s = BlockSpec::processes()
            .with_source(Source::remote("web").with_run_as(Some(root.clone())));
        let j = serde_json::to_string(&s).unwrap();
        assert!(
            j.contains(
                r#""source":{"kind":"remote","connection":"web","run_as":{"user":"root","via":"sudo"}}"#
            ),
            "{j}"
        );
        let back: BlockSpec = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.source().and_then(Source::run_as), Some(&root));
        // `null` is the login user as well.
        let s: Source =
            serde_json::from_str(r#"{"kind":"remote","connection":"web","run_as":null}"#).unwrap();
        assert_eq!(s, Source::remote("web"));

        // A `run_as` this version does not understand never becomes the login user.
        for bad in [
            r#"{"kind":"remote","connection":"web","run_as":{"user":"root","via":"doas"}}"#,
            r#"{"kind":"remote","connection":"web","run_as":{"user":"","via":"sudo"}}"#,
            r#"{"kind":"remote","connection":"web","run_as":{"via":"su"}}"#,
            r#"{"kind":"remote","connection":"web","run_as":"root"}"#,
        ] {
            let s: Source = serde_json::from_str(bad).unwrap();
            let Source::Unavailable(kept) = &s else {
                panic!("{bad} loaded as {s:?}");
            };
            let again = serde_json::to_string(&s).unwrap();
            let a: serde_json::Value = serde_json::from_str(&again).unwrap();
            let b: serde_json::Value = serde_json::from_str(bad).unwrap();
            assert_eq!(a, b, "written back as it was ({:?})", kept.json());
        }
    }

    #[test]
    fn with_run_as_changes_remote_sources_only() {
        let su = RunAs::new("tangramtarget", Via::Su);
        let s = Source::remote("web").with_run_as(Some(su.clone()));
        assert_eq!(s.run_as(), Some(&su));
        assert_eq!(s.remote_connection(), Some("web"));
        assert_eq!(s.clone().with_run_as(None), Source::remote("web"));
        assert_eq!(Source::Local.with_run_as(Some(su.clone())), Source::Local);
        assert_ne!(s, Source::remote("web"), "another source (registry key)");
    }

    #[test]
    fn terminal_run_as_is_kept_and_damaged_values_are_dropped() {
        let t = BlockSpec::Terminal {
            profile: String::new(),
            connection: Connection::Ssh { name: "web".into() },
            cwd: None,
            zoom_percent: DEFAULT_ZOOM_PERCENT,
            run: None,
            durable: None,
            durable_mode: None,
            resume: None,
            run_as: Some(RunAs::new("root", Via::Su)),
            admin: false,
        };
        let j = serde_json::to_string(&t).unwrap();
        assert!(
            j.ends_with(r#","run_as":{"user":"root","via":"su"}}"#),
            "{j}"
        );
        assert_eq!(serde_json::from_str::<BlockSpec>(&j).unwrap(), t);
        // Without a switch nothing is written; older files load unchanged.
        let plain = r#"{"type":"terminal","profile":"","connection":{"kind":"ssh","name":"web"}}"#;
        let s: BlockSpec = serde_json::from_str(plain).unwrap();
        assert!(matches!(s, BlockSpec::Terminal { run_as: None, .. }));
        assert_eq!(serde_json::to_string(&s).unwrap(), plain);
        // A damaged value costs only the switch, not the block.
        let bad = r#"{"type":"terminal","profile":"","connection":{"kind":"ssh","name":"web"},"run_as":{"user":"root","via":"x"}}"#;
        let s: BlockSpec = serde_json::from_str(bad).unwrap();
        assert!(matches!(s, BlockSpec::Terminal { run_as: None, .. }));
    }

    #[test]
    fn remote_sources_roundtrip() {
        let web = Source::remote("alice@web:2222");
        for spec in view_specs() {
            let s = spec.with_source(web.clone());
            let j = serde_json::to_string(&s).unwrap();
            assert!(
                j.contains(r#""source":{"kind":"remote","connection":"alice@web:2222"}"#),
                "{j}"
            );
            let back: BlockSpec = serde_json::from_str(&j).unwrap();
            assert_eq!(back, decided(s));
            assert_eq!(
                back.source().and_then(Source::remote_connection),
                Some("alice@web:2222")
            );
            if let BlockSpec::File { below: Some(b), .. } = &back {
                assert_eq!(b.source(), Some(&web), "the directory below as well");
            }
        }
        // Extra fields of a newer version are ignored, the connection stays.
        let s: Source =
            serde_json::from_str(r#"{"kind":"remote","connection":"web","since":3}"#).unwrap();
        assert_eq!(s.remote_connection(), Some("web"));
        assert!(!s.is_local());
    }

    #[test]
    fn with_source_reaches_the_view_below() {
        let other = Source::unavailable();
        for spec in view_specs() {
            let s = spec.clone().with_source(other.clone());
            assert_eq!(s.source(), Some(&other));
            if let BlockSpec::File { below: Some(b), .. } = &s {
                assert_eq!(b.source(), Some(&other));
            }
            assert_eq!(s.with_source(Source::Local), spec);
        }
        let t = BlockSpec::terminal("cmd");
        assert_eq!(t.clone().with_source(other), t);
    }

    #[test]
    fn stream_blocks_store_no_live_stream() {
        let s = BlockSpec::stream("make -j8".into(), true, Some("web".into()), 7);
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(
            j,
            r#"{"type":"stream","title":"make -j8","command":true,"connection":"web"}"#
        );
        // Loaded again: the same block without its stream.
        let back: BlockSpec = serde_json::from_str(&j).unwrap();
        assert_eq!(
            back,
            decided(BlockSpec::stream(
                "make -j8".into(),
                true,
                Some("web".into()),
                0
            ))
        );
        // A pipe on this machine: only the kind.
        let pipe = BlockSpec::stream(String::new(), false, None, 3);
        assert_eq!(
            serde_json::to_string(&pipe).unwrap(),
            r#"{"type":"stream"}"#
        );
        // No source: nothing is read from a file system; `with_source` changes nothing.
        assert_eq!(s.source(), None);
        assert_eq!(s.clone().with_source(Source::unavailable()), s);
    }
}
