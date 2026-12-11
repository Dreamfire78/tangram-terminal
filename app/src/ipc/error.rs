//! What can go wrong between `tt`, the transport and the checks of a path: structured
//! kinds, worded by the catalog `ipc` ([`IpcError::text`]) when they are shown, in the language of the process that
//! shows them. An answer of the instance carries its text as a string (resolved in the instance's language).

use tangram_i18n::{Text, t};

/// A failed request, check or transport call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IpcError {
    RequestTooLarge,
    ReplyTooLarge,
    /// A request that is not valid JSON of the protocol (the parser's description).
    InvalidRequest(String),
    InvalidReply(String),
    OtherVersion {
        got: u32,
        expected: u32,
    },
    /// The path typed on the command line cannot be made absolute.
    InvalidPathArg(String),
    /// Empty path or a NUL in it.
    InvalidPath,
    #[cfg_attr(not(windows), allow(dead_code))]
    DevicePath(String),
    NotAbsolute(String),
    #[cfg_attr(not(windows), allow(dead_code))]
    IncompleteUnc(String),
    /// `activate`/`new-window` with a path.
    NoPathExpected(&'static str),
    Missing(String),
    Unreadable {
        path: String,
        detail: String,
    },
    Unreachable {
        path: String,
        secs: u64,
    },
    IsFolder(String),
    /// The folder of a new file is a file.
    NotAFolder(String),
    /// Too many checks wait for the file system.
    ProbesBusy,
    ShuttingDown,
    /// The answer of the instance had no description.
    NoDescription,
    CwdUnknown(String),
    CannotStart(Box<IpcError>),
    NoPath,
    /// The path of the running program is unknown (needed to start a new instance).
    OwnPathUnknown,
    /// A message of the operating system, shown as it is.
    Os(String),
    /// Another instance has the pipe or socket.
    PipeTaken,
    Thread(String),
    /// A path and the operating system's message about it.
    #[cfg_attr(not(unix), allow(dead_code))]
    PathDetail {
        path: String,
        detail: String,
    },
    /// The instance does not answer in time / the answer is cut off.
    #[cfg_attr(not(unix), allow(dead_code))]
    NoAnswerDetail(String),
    #[cfg_attr(not(unix), allow(dead_code))]
    ConnectFailedDetail(String),
    /// The socket folder is a link (Unix).
    #[cfg_attr(not(unix), allow(dead_code))]
    FolderLink(String),
    /// The socket folder is something other than a folder (Unix).
    #[cfg_attr(not(unix), allow(dead_code))]
    FolderNotFolder(String),
    /// The socket folder belongs to another user (Unix).
    #[cfg_attr(not(unix), allow(dead_code))]
    FolderOwner {
        path: String,
        uid: u32,
    },
    /// Group or others have rights on the socket folder (Unix; the permission bits).
    #[cfg_attr(not(unix), allow(dead_code))]
    FolderMode {
        path: String,
        mode: u32,
    },
    /// Where the socket belongs lies something that is not a socket of this user (Unix).
    #[cfg_attr(not(unix), allow(dead_code))]
    NotOurSocket(String),
    /// The process behind the socket runs as another user (Unix; the check's description).
    #[cfg_attr(not(unix), allow(dead_code))]
    SocketOtherUser(String),
    #[cfg_attr(not(windows), allow(dead_code))]
    ApiFailed {
        call: &'static str,
        code: u32,
    },
    #[cfg_attr(not(windows), allow(dead_code))]
    PipeCreateFailed(u32),
    #[cfg_attr(not(windows), allow(dead_code))]
    Busy,
    #[cfg_attr(not(windows), allow(dead_code))]
    AccessDenied,
    #[cfg_attr(not(windows), allow(dead_code))]
    ConnectFailed(u32),
    #[cfg_attr(not(windows), allow(dead_code))]
    NoAnswerSend,
    #[cfg_attr(not(windows), allow(dead_code))]
    NoAnswerReply,
    #[cfg_attr(not(windows), allow(dead_code))]
    NotVerifiable(u32),
    #[cfg_attr(not(windows), allow(dead_code))]
    OtherUser,
    /// Too many output streams of `tt view` at the same time.
    #[cfg_attr(not(windows), allow(dead_code))]
    TooManyStreams,
}

impl IpcError {
    /// The message, resolved when it is shown.
    pub(crate) fn text(&self) -> Text {
        match self {
            Self::RequestTooLarge => t::ipc::request_too_large(),
            Self::ReplyTooLarge => t::ipc::reply_too_large(),
            Self::InvalidRequest(d) => t::ipc::invalid_request(d),
            Self::InvalidReply(d) => t::ipc::invalid_reply(d),
            Self::OtherVersion { got, expected } => t::ipc::other_version(expected, got),
            Self::InvalidPathArg(p) => t::ipc::invalid_path_arg(p),
            Self::InvalidPath => t::ipc::invalid_path(),
            Self::DevicePath(p) => t::ipc::device_path(p),
            Self::NotAbsolute(p) => t::ipc::not_absolute(p),
            Self::IncompleteUnc(p) => t::ipc::incomplete_unc(p),
            Self::NoPathExpected(op) => t::ipc::no_path_expected(op),
            Self::Missing(p) => t::ipc::missing(p),
            Self::Unreadable { path, detail } => t::ipc::unreadable(detail, path),
            Self::Unreachable { path, secs } => t::ipc::unreachable(path, secs),
            Self::IsFolder(p) => t::ipc::is_folder(p),
            Self::NotAFolder(p) => t::ipc::not_a_folder(p),
            Self::ProbesBusy => t::ipc::probes_busy(),
            Self::ShuttingDown => t::ipc::shutting_down(),
            Self::NoDescription => t::ipc::no_description(),
            Self::CwdUnknown(d) => t::ipc::cwd_unknown(d),
            Self::CannotStart(e) => t::ipc::cannot_start(e.text()),
            Self::NoPath => t::ipc::no_path(),
            Self::OwnPathUnknown => t::ipc::own_path_unknown(),
            Self::Os(s) => Text::data(s.clone()),
            Self::PipeTaken => t::ipc::pipe_taken(),
            Self::Thread(d) => t::ipc::thread_failed(d),
            Self::PathDetail { path, detail } => t::ipc::path_detail(detail, path),
            Self::NoAnswerDetail(d) => t::ipc::no_answer_detail(d),
            Self::ConnectFailedDetail(d) => t::ipc::connect_failed_detail(d),
            Self::FolderLink(p) => t::ipc::folder_link(p),
            Self::FolderNotFolder(p) => t::ipc::folder_not_folder(p),
            Self::FolderOwner { path, uid } => t::ipc::folder_owner(path, uid),
            Self::FolderMode { path, mode } => t::ipc::folder_mode(format!("{mode:o}"), path),
            Self::NotOurSocket(p) => t::ipc::not_our_socket(p),
            Self::SocketOtherUser(d) => t::ipc::socket_other_user(d),
            Self::ApiFailed { call, code } => t::ipc::api_failed(call, code),
            Self::PipeCreateFailed(c) => t::ipc::pipe_create_failed(c),
            Self::Busy => t::ipc::busy(),
            Self::AccessDenied => t::ipc::access_denied(),
            Self::ConnectFailed(c) => t::ipc::connect_failed(c),
            Self::NoAnswerSend => t::ipc::no_answer_send(),
            Self::NoAnswerReply => t::ipc::no_answer_reply(),
            Self::NotVerifiable(c) => t::ipc::not_verifiable(c),
            Self::OtherUser => t::ipc::other_user(),
            Self::TooManyStreams => t::tt_stream::too_many_streams(),
        }
    }
}

/// Wrong use of the command line (exit code 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Usage {
    /// `tt view --help`, or the short hint.
    Short,
    UnknownCommand(String),
    MissingPath(&'static str),
    OnePathOnly(&'static str),
    /// `tt monitor x`: the command takes no arguments.
    NoArguments(&'static str),
    /// `tt view --` without a command.
    MissingCommand,
}

impl Usage {
    pub(crate) fn text(&self) -> Text {
        match self {
            Self::Short => t::ipc::usage(),
            Self::UnknownCommand(other) => t::ipc::unknown_command(help(), other),
            Self::MissingPath(op) => t::ipc::missing_path(op, t::ipc::usage()),
            Self::OnePathOnly(op) => t::ipc::one_path_only(op, t::ipc::usage()),
            Self::NoArguments(op) => t::ipc::no_arguments(op, t::ipc::usage()),
            Self::MissingCommand => t::tt_stream::usage_missing_command(),
        }
    }
}

/// The help of `tt`.
pub(crate) fn help() -> Text {
    t::ipc::help(
        t::ipc::help_commands(),
        t::ipc::help_examples(),
        t::ipc::help_exit(),
        t::ipc::help_intro(),
        t::ipc::help_notes(),
    )
}
