//! The shell commands run on the target: looking (probe), installing and starting.
//!
//! Every command is `sh -c '<script>'`, whatever the login shell is (bash, zsh, fish, csh). The script therefore
//! has no single quote, no `!` (history expansion of csh even inside quotes) and no line break (csh does not
//! allow one in a quoted word); statements are joined with `; `. `LC_ALL=C` keeps tool output predictable.
//! Results are told by exit codes and `TANGRAM-…` lines on stdout, never by the wording of error messages.

use std::fmt;

use crate::issue::{RemoveError, RemoveKind, ScriptEnd};
use crate::switch_shells::{self, SwitchShells};

/// Folder of the helper on the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperDir(String);

impl Default for HelperDir {
    /// `~/.tangram`.
    fn default() -> Self {
        HelperDir("\"$HOME/.tangram\"".into())
    }
}

impl HelperDir {
    /// An absolute folder (tests use one under `/tmp`). Only `[A-Za-z0-9/._-]`, so it needs no quoting.
    pub fn absolute(path: &str) -> Option<Self> {
        let ok = path.starts_with('/')
            && path.len() > 1
            && path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
            && !path.split('/').any(|c| c == "..");
        ok.then(|| HelperDir(format!("\"{path}\"")))
    }

    /// Shell word for the folder (quoted).
    pub(crate) fn word(&self) -> &str {
        &self.0
    }

    /// How the folder is shown to the user.
    pub fn display(&self) -> String {
        let inner = self.0.trim_matches('"');
        match inner.strip_prefix("$HOME") {
            Some(rest) => format!("~{rest}"),
            None => inner.to_owned(),
        }
    }
}

/// The line `tangram-helper --version` prints for the helper this program carries.
pub fn version_line() -> String {
    tangram_proto::helper_version_line()
}

/// Wraps a one-line POSIX script into `sh -c '…'`.
pub(crate) fn sh(statements: &[String]) -> String {
    let script = statements.join("; ");
    debug_assert!(
        !script.contains(['\'', '!', '\n', '\r']),
        "script must survive every login shell: {script}"
    );
    format!("sh -c '{script}'")
}

/// First SHA-256 tool that works, output: hex only (empty if none). `$1` is the file.
const SHA_FN: &str = "tsha() { { sha256sum \"$1\" || shasum -a 256 \"$1\" || openssl dgst -sha256 -r \"$1\"; } 2>/dev/null | head -n 1 | cut -d \" \" -f 1; }";

/// Prefix of the result lines of the probe.
const PROBE: &str = "TANGRAM-PROBE";

/// Command that looks at the target: system, architecture, installed helper (size, SHA-256, mark file written at
/// installation). Executes nothing from the helper folder.
pub fn probe_command(dir: &HelperDir) -> String {
    probe_command_with_unix_table(dir, UNIX_TABLE)
}

/// [`probe_command`] reading the socket table from `unix_table` instead of `/proc/net/unix` (tests).
#[doc(hidden)]
pub fn probe_command_with_unix_table(dir: &HelperDir, unix_table: &str) -> String {
    let d = dir.word();
    sh(&[
        "LC_ALL=C".into(),
        "export LC_ALL".into(),
        SHA_FN.into(),
        format!("d={d}"),
        "h=\"$d/bin/tangram-helper\"".into(),
        format!("echo \"{PROBE} os $(uname -s 2>/dev/null)\""),
        format!("echo \"{PROBE} arch $(uname -m 2>/dev/null)\""),
        format!(
            "if [ -f \"$h\" ]; then echo \"{PROBE} size $(wc -c < \"$h\" 2>/dev/null)\"; \
             echo \"{PROBE} sha256 $(tsha \"$h\")\"; \
             if [ -r \"$h.sha256\" ]; then echo \"{PROBE} mark $(head -c 100 \"$h.sha256\")\"; fi; \
             if [ -x \"$h\" ]; then echo \"{PROBE} exec yes\"; fi; fi"
        ),
        format!(
            "{}; for g in $ds; do echo \"{PROBE} daemon $g\"; done",
            daemons(unix_table)
        ),
        format!("echo \"{PROBE} end\""),
    ])
}

/// Sets `ds` to the generations of the session daemons of this user that listen right now on this host: the
/// socket files `sessions-v<G>.sock` of this user in `~/.tangram/run/<host>/` and `/tmp/tangram-<uid>/<host>/`
/// whose path is bound in `/proc/net/unix` (Linux; the helper runs only there). A socket file left behind
/// (reboot, crash) is not bound and does not count. The path field of the table (everything after the seventh
/// field and exactly one space) must equal the file's path: the table lists the sockets of all users, and a
/// foreign socket whose path merely contains ours must not count (it would block updates). Executes nothing from
/// the helper folder. Without `/proc/net/unix`: empty.
fn daemons(unix_table: &str) -> String {
    format!(
        r#"ds=$(u=$(id -u); for s in "$HOME"/.tangram/run/*/sessions-v*.sock "/tmp/tangram-$u"/*/sessions-v*.sock; do o=$(ls -ldn "$s" 2>/dev/null | tr -s " " | cut -d " " -f 3); if [ "$o" = "$u" ]; then S="$s" awk "BEGIN {{ s = ENVIRON[\"S\"] }} match(\$0, /^[^ ]+ [^ ]+ [^ ]+ [^ ]+ [^ ]+ [^ ]+ +[^ ]+ /) && substr(\$0, RLENGTH + 1) == s {{ f = 1 }} END {{ exit 1 - f }}" "{unix_table}" 2>/dev/null && echo "$s"; fi; done | sed -n "s|.*/sessions-v\([0-9][0-9]*\)[.]sock\$|\1|p" | sort -u)"#
    )
}

/// The kernel's table of Unix sockets.
const UNIX_TABLE: &str = "/proc/net/unix";

/// What the probe found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Probe {
    /// `uname -s` (`Linux`, `Darwin`, …).
    pub os: String,
    /// `uname -m` (`x86_64`, `aarch64`, …).
    pub arch: String,
    /// The helper file found on the target; `None`: there is none.
    pub installed: Option<Installed>,
    /// Session protocol generations of the session daemons that run for this user on the target.
    pub daemons: Vec<u16>,
}

/// The helper file found on the target.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Installed {
    /// Size in bytes; `None`: could not be read.
    pub size: Option<u64>,
    /// Computed on the target (`None`: no SHA-256 tool there).
    pub sha256: Option<String>,
    /// What the last installation wrote next to it (`tangram-helper.sha256`).
    pub mark: Option<String>,
    /// Whether the file may be executed.
    pub executable: bool,
}

impl Installed {
    /// Whether this is the binary with `sha256` / `size`: by the hash computed on the target, else by the mark
    /// file of the installation together with the size (no SHA-256 tool on the target).
    pub fn matches(&self, sha256: &str, size: u64) -> bool {
        if !self.executable {
            return false;
        }
        match (&self.sha256, &self.mark) {
            (Some(s), _) => s == sha256,
            (None, Some(m)) => m == sha256 && self.size == Some(size),
            (None, None) => false,
        }
    }
}

/// The probe's output had no end line (cut off, or a different program answered).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadProbe(pub String);

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Reads the probe's output. Other lines (login scripts) are ignored.
pub fn parse_probe(stdout: &[u8]) -> Result<Probe, BadProbe> {
    let text = String::from_utf8_lossy(stdout);
    let mut p = Probe::default();
    let mut inst: Option<Installed> = None;
    let mut ended = false;
    for line in text.lines() {
        let Some(rest) = line.trim_end().strip_prefix(PROBE) else {
            continue;
        };
        let rest = rest.trim_start();
        let (key, value) = rest.split_once(' ').unwrap_or((rest, ""));
        let value = value.trim();
        match key {
            "os" => p.os = value.to_owned(),
            "arch" => p.arch = value.to_owned(),
            "size" => inst.get_or_insert_default().size = value.parse().ok(),
            "sha256" => {
                inst.get_or_insert_default().sha256 =
                    is_hex64(value).then(|| value.to_ascii_lowercase())
            }
            "mark" => {
                let m = value.split_whitespace().next().unwrap_or("");
                inst.get_or_insert_default().mark = is_hex64(m).then(|| m.to_ascii_lowercase())
            }
            "exec" => inst.get_or_insert_default().executable = value == "yes",
            "daemon" => {
                if let Ok(g) = value.parse::<u16>()
                    && !p.daemons.contains(&g)
                {
                    p.daemons.push(g);
                }
            }
            "end" => ended = true,
            _ => {}
        }
    }
    if !ended {
        return Err(BadProbe(tangram_proto::handshake::sanitize_output(stdout)));
    }
    p.installed = inst;
    Ok(p)
}

/// Result line of a successful installation.
const INSTALLED: &str = "TANGRAM-INSTALL ok";
/// Result line when the update waits for the sessions of another daemon generation (with [`code::BUSY`]).
const BUSY: &str = "TANGRAM-INSTALL busy";

/// Exit codes of the install script, one per stage.
pub mod code {
    /// `~/.tangram` or `bin` is a symbolic link.
    pub const SYMLINK: u32 = 20;
    /// A folder could not be created.
    pub const MKDIR: u32 = 21;
    /// A folder belongs to someone else or its rights cannot be set to 0700.
    pub const NOT_OWN: u32 = 22;
    /// Writing the upload failed (usually no space or quota).
    pub const WRITE: u32 = 23;
    /// The temporary file cannot be created (no rights, read-only file system).
    pub const CREATE: u32 = 24;
    /// Not enough free space (`df`).
    pub const NO_SPACE: u32 = 25;
    /// Upload incomplete (size differs).
    pub const SIZE: u32 = 26;
    /// SHA-256 differs: the file is removed, never run.
    pub const CHECKSUM: u32 = 27;
    /// `chmod 700` failed.
    pub const CHMOD: u32 = 28;
    /// The file cannot be run (`noexec` mount, wrong format).
    pub const NOEXEC: u32 = 29;
    /// It runs but is not this helper (`--version` differs).
    pub const VERSION: u32 = 30;
    /// The final rename failed.
    pub const RENAME: u32 = 31;
    /// A session daemon of another protocol generation runs: the update waits (nothing was changed).
    pub const BUSY: u32 = 32;
}

/// Command that installs the helper from stdin: create the folders (0700, own, no symlinks), check free space,
/// receive into a temporary file, check its size, then its SHA-256 (if a tool exists) — on a mismatch the file is
/// deleted and never run — then `chmod 700`, run `--version` (catches `noexec` and a wrong file), rename
/// atomically over the old helper and write the mark file. `nonce` makes the temporary name unique.
pub fn install_command(dir: &HelperDir, sha256: &str, size: u64, nonce: u64) -> String {
    install_command_for(
        dir,
        sha256,
        size,
        nonce,
        tangram_proto::session::SESSION_GENERATION,
    )
}

/// [`install_command`] for a helper of session protocol generation `generation`: first of all, if a session
/// daemon of another generation runs for this user, nothing is touched and the script ends with [`code::BUSY`]
/// (its sessions stay reachable through the installed helper until they end; the update is deferred).
pub fn install_command_for(
    dir: &HelperDir,
    sha256: &str,
    size: u64,
    nonce: u64,
    generation: u16,
) -> String {
    let d = dir.word();
    let kib = size.div_ceil(1024) + 64;
    let version = version_line();
    sh(&[
        "LC_ALL=C".into(),
        "export LC_ALL".into(),
        "umask 077".into(),
        SHA_FN.into(),
        format!("d={d}"),
        "b=\"$d/bin\"".into(),
        "h=\"$b/tangram-helper\"".into(),
        format!("t=\"$b/.tangram-helper.{nonce:x}.tmp\""),
        "drain() { cat > /dev/null; }".into(),
        daemons(UNIX_TABLE),
        format!(
            "for g in $ds; do if [ \"$g\" = \"{generation}\" ]; then :; else drain; \
             echo \"{BUSY} $g\"; exit {}; fi; done",
            code::BUSY
        ),
        format!(
            "for x in \"$d\" \"$b\"; do \
             if [ -L \"$x\" ]; then drain; exit {}; fi; \
             if [ -d \"$x\" ]; then :; else mkdir \"$x\" || {{ drain; exit {}; }}; fi; \
             o=$(ls -ldn \"$x\" | tr -s \" \" | cut -d \" \" -f 3); \
             if [ \"$o\" = \"$(id -u)\" ]; then :; else drain; exit {}; fi; \
             chmod 700 \"$x\" || {{ drain; exit {}; }}; done",
            code::SYMLINK,
            code::MKDIR,
            code::NOT_OWN,
            code::NOT_OWN
        ),
        format!(
            "a=$(df -Pk \"$b\" 2>/dev/null | tail -n 1 | tr -s \" \" | cut -d \" \" -f 4); \
             case \"$a\" in \"\"|*[a-z]*|*[A-Z]*) ;; *) if [ \"$a\" -lt {kib} ]; then drain; exit {}; fi;; esac",
            code::NO_SPACE
        ),
        format!(
            "rm -f \"$t\"; : > \"$t\" || {{ drain; exit {}; }}",
            code::CREATE
        ),
        format!(
            "cat > \"$t\" || {{ rm -f \"$t\"; drain; exit {}; }}",
            code::WRITE
        ),
        format!(
            "n=$(wc -c < \"$t\"); if [ \"$((n+0))\" = \"{size}\" ]; then :; else rm -f \"$t\"; exit {}; fi",
            code::SIZE
        ),
        "s=$(tsha \"$t\")".into(),
        format!(
            "if [ -n \"$s\" ]; then m=sha256; if [ \"$s\" = \"{sha256}\" ]; then :; else rm -f \"$t\"; exit {}; fi; \
             else m=size; fi",
            code::CHECKSUM
        ),
        format!(
            "chmod 700 \"$t\" || {{ rm -f \"$t\"; exit {}; }}",
            code::CHMOD
        ),
        "v=$(\"$t\" --version 2>/dev/null); r=$?".into(),
        format!(
            "if [ \"$r\" -eq 126 ] || [ \"$r\" -eq 127 ]; then rm -f \"$t\"; exit {}; fi",
            code::NOEXEC
        ),
        format!(
            "if [ \"$v\" = \"{version}\" ]; then :; else rm -f \"$t\"; exit {}; fi",
            code::VERSION
        ),
        format!(
            "mv -f \"$t\" \"$h\" || {{ rm -f \"$t\"; exit {}; }}",
            code::RENAME
        ),
        format!("echo \"{sha256}  tangram-helper\" > \"$h.sha256\""),
        format!("echo \"{INSTALLED} $m\""),
    ])
}

/// How the checksum was verified on the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verified {
    /// SHA-256 computed on the target.
    Sha256,
    /// No SHA-256 tool: size and `--version` only (the SSH channel itself protects the content with its MAC).
    SizeAndVersion,
}

/// Why an installation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    /// One of the script's stages ([`code`]).
    Stage {
        /// Exit code of the script; it tells the stage that failed.
        code: u32,
        /// The end of the script's stderr; may be empty.
        stderr: String,
    },
    /// Something else: no result line, killed, connection ended.
    Other(ScriptEnd),
    /// No answer in time.
    Timeout,
    /// A session daemon of another protocol generation (`generation`, if told) runs: nothing was changed, the
    /// installed helper stays in use until its sessions end.
    Deferred {
        /// Protocol generation of the running session daemon; `None` if not told.
        generation: Option<u16>,
    },
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::Stage { code, stderr } => write!(f, "install stage {code}: {stderr}"),
            InstallError::Other(m) => write!(f, "install failed: {m}"),
            InstallError::Timeout => write!(f, "install timed out"),
            InstallError::Deferred { generation } => {
                write!(
                    f,
                    "update deferred: session daemon of generation {generation:?} runs"
                )
            }
        }
    }
}

/// Reads the install script's result.
pub fn parse_install(out: &crate::exec::Output) -> Result<Verified, InstallError> {
    let text = String::from_utf8_lossy(&out.stdout);
    match out.code() {
        Some(0) => {
            for line in text.lines() {
                if let Some(m) = line.trim().strip_prefix(INSTALLED) {
                    return Ok(match m.trim() {
                        "sha256" => Verified::Sha256,
                        _ => Verified::SizeAndVersion,
                    });
                }
            }
            Err(InstallError::Other(ScriptEnd::NoConfirmation {
                output: tangram_proto::handshake::sanitize_output(&out.stdout),
            }))
        }
        Some(c) if (code::SYMLINK..=code::RENAME).contains(&c) => Err(InstallError::Stage {
            code: c,
            stderr: out.stderr.clone(),
        }),
        Some(code::BUSY) => Err(InstallError::Deferred {
            generation: text
                .lines()
                .find_map(|l| l.trim().strip_prefix(BUSY))
                .and_then(|g| g.trim().parse().ok()),
        }),
        Some(c) => Err(InstallError::Other(ScriptEnd::Code {
            code: c,
            stderr: tangram_proto::handshake::sanitize_output(out.stderr.as_bytes()),
        })),
        None => Err(InstallError::Other(end_without_code(out))),
    }
}

/// Whether the stderr of a failed write says that the disk is full or the quota is used up.
pub fn is_no_space(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    s.contains("no space") || s.contains("quota")
}

/// How a script ended without an exit code.
fn end_without_code(out: &crate::exec::Output) -> ScriptEnd {
    match &out.exit {
        Some(crate::exec::Exit::Other(end)) => ScriptEnd::Ended(end.clone()),
        _ => ScriptEnd::Silent,
    }
}

/// Result line of a successful removal.
const REMOVED: &str = "TANGRAM-REMOVE ok";

/// Exit codes of the removal script.
pub mod remove_code {
    /// The folder is not an absolute path with at least two levels (`$HOME` empty): nothing is removed.
    pub const BAD_DIR: u32 = 40;
    /// The folder is a symbolic link: nothing is removed.
    pub const SYMLINK: u32 = 41;
    /// The folder is not a directory or belongs to someone else: nothing is removed.
    pub const NOT_OWN: u32 = 42;
    /// The folder is still there after `rm` (no rights, busy file system).
    pub const LEFT: u32 = 43;
    /// Processes of this program could not be ended: nothing is removed.
    pub const PROCESSES: u32 = 44;
    /// No `/proc`: the files are removed, but processes could not be looked for.
    pub const UNCHECKED: u32 = 45;
}

/// How the script of a start as another user ([`crate::run_as`]) begins on its command line. [`remove_command`]
/// finds such starts by it (and by [`crate::run_as`]'s stage marker); its own script begins differently.
pub(crate) const RUN_AS_SCRIPT_START: &str = "LC_ALL=C; export LC_ALL; umask 077; t=";

/// Folders in which a start as another user puts its `tangram-runas.*` folder.
pub(crate) const RUN_AS_DIRS: [&str; 3] = ["/tmp", "/var/tmp", "/dev/shm"];

/// Statements that define the functions finding this user's processes of this program (`$d` is set before):
///
/// - `$u`: our uid; `$D`: the helper's folder without links in its parents (as the kernel names it in
///   `/proc/<pid>/exe`; the folder itself may be gone already).
/// - `own <pid>`: the process has our uid and runs in our PID namespace (root also sees containers, whose
///   processes show the same paths).
/// - `helpers`: PIDs that run `$D/bin/tangram-helper`, also of a deleted or replaced file (` (deleted)`, on NFS
///   `.nfs…`), and those of `pids` that run a `…/bin/tangram-helper`. The kernel's link decides, never a name.
/// - `starts`: PIDs of the login user's scripts that hold a helper as another user.
///
/// One `ls`/`grep` looks at all processes; only its few hits are checked one by one.
fn process_functions(pids: &[u32], proc_dir: &str) -> Vec<String> {
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    vec![
        "u=$(id -u)".into(),
        "D=$(cd \"${d%/*}\" 2>/dev/null && pwd -P)".into(),
        "D=\"${D:-${d%/*}}\"; D=\"${D%/}/${d##*/}\"".into(),
        format!("R=\"{proc_dir}\""),
        format!("K=\" {list} \""),
        "N=$(readlink \"$R/$$/ns/pid\" 2>/dev/null)".into(),
        "own() { [ \"$(sed -n \"s/^Uid:[^0-9]*\\([0-9]*\\).*/\\1/p\" \"$R/$1/status\" 2>/dev/null)\" = \"$u\" ] && \
         [ \"$(readlink \"$R/$1/ns/pid\" 2>/dev/null)\" = \"$N\" ]; }"
            .into(),
        "helper() { case \"$(readlink \"$R/$1/exe\" 2>/dev/null)\" in \
         \"$D/bin/tangram-helper\"|\"$D/bin/tangram-helper (deleted)\"|\"$D/bin/.nfs\"*) return 0;; \
         */bin/tangram-helper|*/bin/tangram-helper\" (deleted)\") \
         case \"$K\" in *\" $1 \"*) return 0;; esac;; esac; return 1; }"
            .into(),
        "helpers() { for p in $(ls -ldn \"$R\"/[0-9]*/exe 2>/dev/null | \
         sed -n -e \"s|^.*/\\([0-9][0-9]*\\)/exe -> .*/tangram-helper.*|\\1|p\" \
         -e \"s|^.*/\\([0-9][0-9]*\\)/exe -> .*/bin/[.]nfs.*|\\1|p\"); do \
         if own \"$p\" && helper \"$p\"; then echo \"$p\"; fi; done; }"
            .into(),
        format!(
            "starts() {{ for p in $(grep -l TANGRAM-RUNAS-STAGE \"$R\"/[0-9]*/cmdline 2>/dev/null | \
             sed -n \"s|^.*/\\([0-9][0-9]*\\)/cmdline\\$|\\1|p\"); do \
             if own \"$p\"; then case \"$(tr \"\\000\" \" \" < \"$R/$p/cmdline\" 2>/dev/null)\" in \
             \"sh -c {RUN_AS_SCRIPT_START}\"*) echo \"$p\";; esac; fi; done; }}"
        ),
    ]
}

/// Command that removes everything this program left on the target for the login user:
///
/// 1. Ends the processes of [`process_functions`] (helpers, session links, session daemons of every generation, also
///    of a deleted file; `pids`: those the caller knows of) and the starts as another user. SIGTERM first, SIGKILL
///    after 3 s. A daemon that stayed would make its socket folder again. A helper as another user cannot be
///    signalled by the login user: it ends by itself once the script that holds it is gone (its stdin ends). The
///    same holds for the shells of other users of `tt sudo` / `tt su` ([`crate::switch_shells`]): they are noted
///    before step 1 and waited for after it.
/// 2. Only when all are gone: deletes the helper's folder with everything below it (also the daemon's socket
///    folder), the daemon's fall-back folder `/tmp/tangram-<uid>`, the `tangram-runas.*` folders and the unused
///    `tangram-tt.*` folders of `tt sudo` / `tt su`. Only real folders of ours; `rm -rf` never follows links
///    inside. Then 1 and 2 once more, for a process that a connected program started in between.
///
/// Shells of other users that did not end, folders of theirs that stayed and folders in use are named in the
/// result ([`Removed`]); they do not fail the removal.
///
/// Refuses a folder that is not an absolute path, is a symbolic link, is not a directory or belongs to someone else.
/// A folder that is not there counts as removed. The jobs users started in their shells are not touched.
/// Without `/proc` nothing can be ended; the files are removed and the result says so
/// ([`RemoveKind::Unchecked`]).
pub fn remove_command(dir: &HelperDir, pids: &[u32]) -> String {
    remove_command_with_proc(dir, pids, PROC)
}

/// [`remove_command`] also waiting for the shells of other users the caller found before it ended their sessions
/// ([`switch_scan_command`]).
pub fn remove_command_after(dir: &HelperDir, pids: &[u32], switched: &SwitchShells) -> String {
    remove_script(dir, pids, switched, PROC)
}

/// Command that looks for the shells of other users of `tt sudo` / `tt su` this program started. Changes nothing.
/// Result: [`parse_switch_scan`].
pub fn switch_scan_command(dir: &HelperDir) -> String {
    let mut s = vec![
        "LC_ALL=C".into(),
        "export LC_ALL".into(),
        format!("d={}", dir.word()),
    ];
    s.extend(process_functions(&[], PROC));
    s.extend(switch_shells::functions(&SwitchShells::default()));
    s.extend(["scan".into(), switch_shells::report()]);
    sh(&s)
}

/// What [`switch_scan_command`] found (nothing if it did not run).
pub fn parse_switch_scan(out: &crate::exec::Output) -> SwitchShells {
    SwitchShells::parse(&String::from_utf8_lossy(&out.stdout))
}

/// The kernel's process folder.
const PROC: &str = "/proc";

/// [`remove_command`] looking at the processes in `proc_dir` instead of `/proc` (tests).
#[doc(hidden)]
pub fn remove_command_with_proc(dir: &HelperDir, pids: &[u32], proc_dir: &str) -> String {
    remove_script(dir, pids, &SwitchShells::default(), proc_dir)
}

fn remove_script(dir: &HelperDir, pids: &[u32], switched: &SwitchShells, proc_dir: &str) -> String {
    let d = dir.word();
    let run_as = RUN_AS_DIRS
        .map(|b| format!("{b}/tangram-runas.*"))
        .join(" ");
    let mut s: Vec<String> = vec![
        "LC_ALL=C".into(),
        "export LC_ALL".into(),
        format!("d={d}"),
        format!(
            "case \"$d\" in /?*/?*) ;; *) echo \"TANGRAM-REMOVE dir\"; exit {}; esac",
            remove_code::BAD_DIR
        ),
        format!(
            "if [ -L \"$d\" ]; then echo \"TANGRAM-REMOVE symlink\"; exit {}; fi",
            remove_code::SYMLINK
        ),
        // A real folder (no link) of ours.
        "mydir() { [ -L \"$1\" ] && return 1; [ -d \"$1\" ] && \
         [ \"$(ls -ldn \"$1\" | tr -s \" \" | cut -d \" \" -f 3)\" = \"$(id -u)\" ]; }"
            .into(),
        format!(
            "if [ -e \"$d\" ]; then mydir \"$d\" || exit {}; fi",
            remove_code::NOT_OWN
        ),
    ];
    s.extend(process_functions(pids, proc_dir));
    s.extend(switch_shells::functions(switched));
    s.extend(switch_shells::copy_functions());
    s.extend([
        // Helpers as another user that run from our folders (their command line is readable for everybody).
        format!(
            "others() {{ for x in {run_as}; do if mydir \"$x\"; then \
             grep -l \"^$x/tangram-helper\" \"$R\"/[0-9]*/cmdline 2>/dev/null; fi; done | \
             sed -n \"s|^.*/\\([0-9][0-9]*\\)/cmdline\\$|\\1|p\"; }}"
        ),
        format!(
            "stop() {{ i=0; while :; do P=$(helpers; starts); O=$(others); \
             [ -z \"$P$O\" ] && return 0; \
             if [ $i -ge 30 ]; then echo {LEFT_PROCS} $P $O; exit {}; fi; \
             if [ $i -ge 15 ]; then kill -s KILL $P; else kill -s TERM $P; fi 2>/dev/null; \
             sleep 0.2 2>/dev/null || sleep 1; i=$((i+1)); done; }}",
            remove_code::PROCESSES
        ),
        format!(
            "clear() {{ for x in \"$d\" \"/tmp/tangram-$u\" {run_as}; do \
             if mydir \"$x\"; then rm -rf \"$x\"; fi; done; copies; }}"
        ),
        format!(
            "if [ -r \"$R/$$/status\" ]; then scan; stop; {}; clear; stop; clear; else clear; fi",
            switch_shells::wait()
        ),
        // What is left (no rights, busy file system).
        "l=0".into(),
        format!("if [ -e \"$d\" ] || [ -L \"$d\" ]; then echo \"{LEFT_DIR}\"; l=1; fi"),
        format!(
            "for x in \"/tmp/tangram-$u\" {run_as}; do \
             if mydir \"$x\"; then echo \"{LEFT_DIR} $x\"; l=1; fi; done"
        ),
        format!("if [ $l = 1 ]; then exit {}; fi", remove_code::LEFT),
        format!(
            "if [ -r \"$R/$$/status\" ]; then :; else exit {}; fi",
            remove_code::UNCHECKED
        ),
        // What `tt sudo` / `tt su` could not take along.
        "n=0; for p in $M; do n=$((n+1)); done".into(),
        format!("echo \"{SHELLS} $n\""),
        format!("if [ -n \"$W\" ]; then echo \"{RUNNING}$W\"; fi"),
        format!("for x in $F $(used); do if [ -d \"$x\" ]; then echo \"{KEPT} $x\"; fi; done"),
        format!("echo \"{REMOVED}\""),
    ]);
    sh(&s)
}

/// Lines about shells of other users in the result.
const SHELLS: &str = "TANGRAM-REMOVE shells";
const RUNNING: &str = "TANGRAM-REMOVE running";
const KEPT: &str = "TANGRAM-REMOVE keeps";

/// What a removal did beyond deleting the helper's things: the shells of other users (`tt sudo` / `tt su`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removed {
    /// How many such shells ran and were ended with the removal.
    pub shells: usize,
    /// Processes of those shells that did not end (they belong to another user).
    pub running: Vec<u32>,
    /// Folders that stayed: of another user, or in use.
    pub kept: Vec<String>,
}

impl Removed {
    fn parse(text: &str) -> Self {
        let mut r = Self::default();
        for l in text.lines().map(str::trim) {
            if let Some(n) = l.strip_prefix(SHELLS) {
                r.shells = n.trim().parse().unwrap_or(0);
            } else if let Some(p) = l.strip_prefix(RUNNING) {
                r.running = p
                    .split_whitespace()
                    .filter_map(|p| p.parse().ok())
                    .collect();
            } else if let Some(f) = l.strip_prefix(KEPT) {
                let f = f.trim().to_owned();
                if !r.kept.contains(&f) {
                    r.kept.push(f);
                }
            }
        }
        r
    }
}

/// Prefix of the line with the processes that could not be ended.
const LEFT_PROCS: &str = "TANGRAM-REMOVE procs";
/// Prefix of the lines with the folders that could not be deleted (nothing after it: the helper's folder).
const LEFT_DIR: &str = "TANGRAM-REMOVE left";

/// Command that lists the session daemons of this user that hold at least one shell and are not `known` (the
/// daemon the helper talks to): daemons of another generation or without a reachable socket, whose sessions nobody
/// can list. Changes nothing. Result: [`parse_other_daemons`].
pub fn other_daemons_command(dir: &HelperDir, known: Option<u32>) -> String {
    let known = known.map(|p| p.to_string()).unwrap_or_default();
    let mut s = vec![
        "LC_ALL=C".into(),
        "export LC_ALL".into(),
        format!("d={}", dir.word()),
    ];
    s.extend(process_functions(&[], PROC));
    s.extend([
        format!(
            "for p in $(helpers); do if [ \"$p\" = \"{known}\" ]; then continue; fi; \
             case \"$(tr \"\\000\" \" \" < \"$R/$p/cmdline\" 2>/dev/null)\" in *\" session-daemon \"*) \
             if grep -q \"^PPid:[^0-9]*$p\\$\" \"$R\"/[0-9]*/status 2>/dev/null; \
             then echo \"{OTHER_DAEMON} $p\"; fi;; esac; done"
        ),
        format!("echo \"{OTHER_DAEMON} end\""),
    ]);
    sh(&s)
}

const OTHER_DAEMON: &str = "TANGRAM-DAEMON";

/// The PIDs [`other_daemons_command`] found; `None`: it did not run to its end.
pub fn parse_other_daemons(out: &crate::exec::Output) -> Option<Vec<u32>> {
    let text = String::from_utf8_lossy(&out.stdout);
    let mut pids = Vec::new();
    for l in text.lines() {
        match l.trim().strip_prefix(OTHER_DAEMON).map(str::trim) {
            Some("end") => return Some(pids),
            Some(p) => pids.extend(p.parse::<u32>()),
            None => {}
        }
    }
    None
}

/// Reads the removal script's result: `Err` says what happened (`host`: the target's name, `dir`: the folder as
/// shown).
pub fn parse_remove(
    out: &crate::exec::Output,
    host: &str,
    dir: &str,
) -> Result<Removed, RemoveError> {
    let text = String::from_utf8_lossy(&out.stdout);
    let dir = dir.to_owned();
    let kind = match out.code() {
        Some(0) if text.lines().any(|l| l.trim() == REMOVED) => return Ok(Removed::parse(&text)),
        Some(remove_code::BAD_DIR) => RemoveKind::BadDir { dir },
        Some(remove_code::SYMLINK) => RemoveKind::Symlink { dir },
        Some(remove_code::NOT_OWN) => RemoveKind::NotOwn { dir },
        Some(remove_code::LEFT) => {
            let left: Vec<&str> = text
                .lines()
                .filter_map(|l| l.trim().strip_prefix(LEFT_DIR))
                .map(|x| match x.trim() {
                    "" => dir.as_str(),
                    x => x,
                })
                .collect();
            RemoveKind::Left {
                dir: if left.is_empty() {
                    dir
                } else {
                    left.join(", ")
                },
            }
        }
        Some(remove_code::PROCESSES) => RemoveKind::Processes {
            pids: text
                .lines()
                .filter_map(|l| l.trim().strip_prefix(LEFT_PROCS))
                .flat_map(str::split_whitespace)
                .filter_map(|p| p.parse().ok())
                .collect(),
        },
        Some(remove_code::UNCHECKED) => RemoveKind::Unchecked { dir },
        Some(c) => RemoveKind::Other(ScriptEnd::Code {
            code: c,
            stderr: tangram_proto::handshake::sanitize_output(out.stderr.as_bytes()),
        }),
        None => RemoveKind::Other(end_without_code(out)),
    };
    Err(RemoveError {
        host: host.to_owned(),
        kind,
    })
}

/// Command that runs the installed helper (protocol on stdin/stdout).
pub fn start_command(dir: &HelperDir) -> String {
    sh(&[format!("exec {}/bin/tangram-helper", dir.word())])
}

/// Starts the helper only for durable sessions: it serves the protocol like the main helper but leaves
/// the `tt` socket to it.
pub fn start_sessions_command(dir: &HelperDir) -> String {
    sh(&[format!("exec {}/bin/tangram-helper --sessions", dir.word())])
}

/// Runs the installed helper as the way to the shell of a switch (`tt sudo` / `tt su`): `session` is the PID of the
/// shell of the durable session. The secret of the marker goes over stdin, never here. `None`: not a socket the helper
/// names.
pub(crate) fn bridge_command(
    dir: &HelperDir,
    ready: &tangram_proto::switch::Ready,
    session: u32,
) -> Option<String> {
    tangram_proto::switch::is_bridge_socket(&ready.socket).then(|| {
        sh(&[format!(
            "exec {}/bin/tangram-helper bridge {} {} {session}",
            dir.word(),
            ready.socket,
            ready.uid
        )])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::{Exit, Output};

    #[test]
    fn the_session_helper_leaves_tt_to_the_main_helper() {
        let d = HelperDir::default();
        assert!(start_sessions_command(&d).contains("tangram-helper --sessions"));
        assert!(!start_command(&d).contains("--sessions"));
    }

    #[test]
    fn the_bridge_command_has_no_secret_and_takes_only_sockets_of_the_helper() {
        let mut r = tangram_proto::switch::Ready {
            socket: "/tmp/tangram-tts.0123456789abcdef/b.sock".into(),
            uid: 1001,
            secret: "ab".repeat(32),
        };
        let c = bridge_command(&HelperDir::default(), &r, 77).unwrap();
        assert!(c.ends_with(&format!("tangram-helper bridge {} 1001 77'", r.socket)));
        assert!(!c.contains("abab"));
        r.socket = "/tmp/$(id)/b.sock".into();
        assert_eq!(bridge_command(&HelperDir::default(), &r, 77), None);
    }

    const SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn script_of(cmd: &str) -> &str {
        cmd.strip_prefix("sh -c '")
            .and_then(|s| s.strip_suffix('\''))
            .unwrap_or_else(|| panic!("not sh -c: {cmd}"))
    }

    #[test]
    fn commands_survive_every_login_shell() {
        let dirs = [
            HelperDir::default(),
            HelperDir::absolute("/tmp/t-1").unwrap(),
        ];
        for d in &dirs {
            for c in [
                probe_command(d),
                install_command(d, SHA, 836_144, 0xabc),
                start_command(d),
                remove_command(d, &[]),
                remove_command(d, &[12, 3456]),
                other_daemons_command(d, Some(12)),
                switch_scan_command(d),
                remove_command_after(d, &[1], &SwitchShells::default()),
            ] {
                let s = script_of(&c);
                assert!(!s.contains(['\'', '!', '\n', '\r']), "{s}");
            }
        }
        assert!(start_command(&dirs[0]).contains("exec \"$HOME/.tangram\"/bin/tangram-helper"));

        assert!(install_command(&dirs[1], SHA, 1, 7).contains("d=\"/tmp/t-1\""));
        assert!(install_command(&dirs[1], SHA, 1, 7).contains(&version_line()));
    }

    /// Runs the removal script with a real `sh` (where there is one) on folders under a temporary folder.
    #[cfg(unix)]
    #[test]
    fn removal_deletes_only_the_own_folder() {
        use std::os::unix::fs::symlink;
        use std::process::Command;
        let base = tangram_testutil::TestDir::new("rm-test");
        let victim = base.join("victim");
        let helper = base.join("h");
        std::fs::create_dir_all(victim.join("keep")).unwrap();
        std::fs::write(victim.join("keep/file"), b"x").unwrap();
        std::fs::create_dir_all(helper.join("bin")).unwrap();
        std::fs::write(helper.join("bin/tangram-helper"), b"x").unwrap();
        // A link inside the folder to a folder outside: removed as a link, the target stays.
        symlink(&victim, helper.join("link")).unwrap();
        let Some(dir) = HelperDir::absolute(&helper.to_string_lossy()) else {
            return; // a temporary folder with unusual characters: nothing to test here
        };
        let run = |dir: &HelperDir| {
            let out = Command::new("sh")
                .arg("-c")
                .arg(script_of(&remove_command(dir, &[])))
                .output()
                .unwrap();
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        };
        let (code, text) = run(&dir);
        assert_eq!(code, Some(0), "{text}");
        assert!(text.contains(REMOVED));
        assert!(!helper.exists());
        assert!(
            victim.join("keep/file").exists(),
            "a link inside was followed"
        );
        // Already gone counts as removed.
        assert_eq!(run(&dir).0, Some(0));
        // The folder itself is a link: refused, nothing touched.
        symlink(&victim, &helper).unwrap();
        let (code, _) = run(&dir);
        assert_eq!(code.map(|c| c as u32), Some(remove_code::SYMLINK));
        assert!(victim.join("keep/file").exists());
        // A file instead of a folder: refused.
        std::fs::remove_file(&helper).unwrap();
        std::fs::write(&helper, b"x").unwrap();
        assert_eq!(run(&dir).0.map(|c| c as u32), Some(remove_code::NOT_OWN));
        assert!(helper.exists());
    }

    #[test]
    fn removal_results_are_told() {
        let out = |code: u32, stdout: &str| Output {
            stdout: stdout.as_bytes().to_vec(),
            exit: Some(Exit::Code(code)),
            stderr: String::new(),
            input_failed: false,
        };
        assert!(parse_remove(&out(0, "TANGRAM-REMOVE ok\n"), "h", "~/.tangram").is_ok());
        let dir = || "~/.tangram".to_owned();
        for (c, kind) in [
            (remove_code::SYMLINK, RemoveKind::Symlink { dir: dir() }),
            (remove_code::NOT_OWN, RemoveKind::NotOwn { dir: dir() }),
            (remove_code::LEFT, RemoveKind::Left { dir: dir() }),
            (remove_code::BAD_DIR, RemoveKind::BadDir { dir: dir() }),
            (remove_code::UNCHECKED, RemoveKind::Unchecked { dir: dir() }),
            (
                1,
                RemoveKind::Other(ScriptEnd::Code {
                    code: 1,
                    stderr: String::new(),
                }),
            ),
        ] {
            let e = parse_remove(&out(c, ""), "h", "~/.tangram").unwrap_err();
            assert_eq!(e.kind, kind);
            assert_eq!(e.host, "h");
        }
        // What is left is named.
        let e = parse_remove(
            &out(remove_code::PROCESSES, "TANGRAM-REMOVE procs 12 345\n"),
            "h",
            "~/.tangram",
        )
        .unwrap_err();
        assert_eq!(
            e.kind,
            RemoveKind::Processes {
                pids: vec![12, 345]
            }
        );
        let e = parse_remove(
            &out(
                remove_code::LEFT,
                "TANGRAM-REMOVE left\nTANGRAM-REMOVE left /tmp/tangram-runas.abc\n",
            ),
            "h",
            "~/.tangram",
        )
        .unwrap_err();
        assert_eq!(
            e.kind,
            RemoveKind::Left {
                dir: "~/.tangram, /tmp/tangram-runas.abc".into()
            }
        );
        let r = parse_remove(
            &out(
                0,
                "TANGRAM-REMOVE shells 2\nTANGRAM-REMOVE running 5 6\nTANGRAM-REMOVE keeps /tmp/a\n\
                 TANGRAM-REMOVE keeps /tmp/a\nTANGRAM-REMOVE ok\n",
            ),
            "h",
            "~/.tangram",
        );
        assert_eq!(
            r,
            Ok(Removed {
                shells: 2,
                running: vec![5, 6],
                kept: vec!["/tmp/a".into()],
            })
        );
        // Exit 0 without the confirmation is no success.
        assert!(parse_remove(&out(0, ""), "h", "~/.tangram").is_err());
    }

    #[test]
    fn other_daemons_are_read_to_the_end() {
        let out = |t: &str| Output {
            stdout: t.as_bytes().to_vec(),
            exit: Some(Exit::Code(0)),
            stderr: String::new(),
            input_failed: false,
        };
        let p = parse_other_daemons(&out("motd\nTANGRAM-DAEMON 77\nTANGRAM-DAEMON end\n"));
        assert_eq!(p, Some(vec![77]));
        assert_eq!(
            parse_other_daemons(&out("TANGRAM-DAEMON end\n")),
            Some(Vec::new())
        );
        assert_eq!(parse_other_daemons(&out("TANGRAM-DAEMON 77\n")), None);
    }

    #[test]
    fn absolute_dirs_are_checked() {
        assert!(HelperDir::absolute("/tmp/x_y-1.2").is_some());
        assert!(HelperDir::absolute("tmp/x").is_none());
        assert!(HelperDir::absolute("/").is_none());
        assert!(HelperDir::absolute("/tmp/a b").is_none());
        assert!(HelperDir::absolute("/tmp/$(x)").is_none());
        assert!(HelperDir::absolute("/tmp/../etc").is_none());
        assert_eq!(HelperDir::default().display(), "~/.tangram");
        assert_eq!(HelperDir::absolute("/tmp/q").unwrap().display(), "/tmp/q");
    }

    #[test]
    fn probe_output_is_parsed() {
        let out = format!(
            "Welcome to the login script\nTANGRAM-PROBE os Linux\nTANGRAM-PROBE arch x86_64\n\
             TANGRAM-PROBE size   836144\nTANGRAM-PROBE sha256 {}\nTANGRAM-PROBE mark {SHA}  tangram-helper\n\
             TANGRAM-PROBE exec yes\nTANGRAM-PROBE end\n",
            SHA.to_uppercase()
        );
        let p = parse_probe(out.as_bytes()).unwrap();
        assert_eq!(p.os, "Linux");
        assert_eq!(p.arch, "x86_64");
        let i = p.installed.unwrap();
        assert_eq!(i.size, Some(836_144));
        assert_eq!(i.sha256.as_deref(), Some(SHA));
        assert_eq!(i.mark.as_deref(), Some(SHA));
        assert!(i.executable);
        assert!(i.matches(SHA, 1));
        assert!(!i.matches(&SHA.replace('a', "b"), 836_144));
    }

    #[test]
    fn probe_without_helper_or_tools() {
        let p = parse_probe(
            b"TANGRAM-PROBE os Linux\r\nTANGRAM-PROBE arch aarch64\r\nTANGRAM-PROBE end\r\n",
        )
        .unwrap();
        assert_eq!(p.arch, "aarch64");
        assert_eq!(p.installed, None);

        // No SHA-256 tool on the target: the mark file and the size decide.
        let p = parse_probe(
            format!(
                "TANGRAM-PROBE os Linux\nTANGRAM-PROBE arch x86_64\nTANGRAM-PROBE size 10\nTANGRAM-PROBE sha256 \n\
                 TANGRAM-PROBE mark {SHA}  tangram-helper\nTANGRAM-PROBE exec yes\nTANGRAM-PROBE end\n"
            )
            .as_bytes(),
        )
        .unwrap();
        let i = p.installed.unwrap();
        assert_eq!(i.sha256, None);
        assert!(i.matches(SHA, 10));
        assert!(!i.matches(SHA, 11), "size differs");
        // Not executable: never "current".
        let mut j = i.clone();
        j.executable = false;
        assert!(!j.matches(SHA, 10));
        // Neither hash nor mark: unknown, treated as different.
        let k = Installed {
            size: Some(10),
            executable: true,
            ..Installed::default()
        };
        assert!(!k.matches(SHA, 10));
    }

    #[test]
    fn running_daemons_are_reported_by_generation() {
        let p = parse_probe(
            b"TANGRAM-PROBE os Linux\nTANGRAM-PROBE arch x86_64\nTANGRAM-PROBE daemon 1\nTANGRAM-PROBE daemon 2\n\
              TANGRAM-PROBE daemon 1\nTANGRAM-PROBE daemon x\nTANGRAM-PROBE end\n",
        )
        .unwrap();
        assert_eq!(p.daemons, vec![1, 2]);
        // The probe looks only at bound sockets of this user, and the install script checks again first.
        let probe = probe_command(&HelperDir::default());
        assert!(probe.contains("/proc/net/unix") && probe.contains("sessions-v"));
        let inst = install_command_for(&HelperDir::default(), SHA, 10, 1, 2);
        let check = inst.find("/proc/net/unix").unwrap();
        assert!(
            check < inst.find("mkdir").unwrap(),
            "checked before anything changes"
        );
        assert!(inst.contains("if [ \"$g\" = \"2\" ]"));
    }

    #[test]
    fn deferred_update_is_not_an_error_text() {
        let e = parse_install(&out(Some(code::BUSY), "TANGRAM-INSTALL busy 1\n", "")).unwrap_err();
        assert_eq!(
            e,
            InstallError::Deferred {
                generation: Some(1)
            }
        );
    }

    #[test]
    fn cut_off_probe_is_an_error() {
        let e = parse_probe(b"TANGRAM-PROBE os Linux\nsomething\n").unwrap_err();
        assert!(e.0.contains("something"), "{e:?}");
        assert!(parse_probe(b"").is_err());
    }

    fn out(code: Option<u32>, stdout: &str, stderr: &str) -> Output {
        Output {
            stdout: stdout.as_bytes().to_vec(),
            exit: code.map(Exit::Code),
            stderr: stderr.into(),
            input_failed: false,
        }
    }

    #[test]
    fn install_results() {
        assert_eq!(
            parse_install(&out(Some(0), "x\nTANGRAM-INSTALL ok sha256\n", "")),
            Ok(Verified::Sha256)
        );
        assert_eq!(
            parse_install(&out(Some(0), "TANGRAM-INSTALL ok size\n", "")),
            Ok(Verified::SizeAndVersion)
        );
        assert!(matches!(
            parse_install(&out(Some(0), "", "")),
            Err(InstallError::Other(_))
        ));
        assert_eq!(
            parse_install(&out(Some(code::CHECKSUM), "", "")),
            Err(InstallError::Stage {
                code: code::CHECKSUM,
                stderr: String::new()
            })
        );
        let e = parse_install(&out(
            Some(code::WRITE),
            "",
            "cat: write error: No space left on device",
        ))
        .unwrap_err();
        match e {
            InstallError::Stage { code, stderr } => {
                assert_eq!(code, code::WRITE);
                assert!(is_no_space(&stderr));
            }
            e => panic!("{e:?}"),
        }
        assert!(is_no_space("Disk quota exceeded"));
        assert!(!is_no_space("permission denied"));
        assert_eq!(
            parse_install(&out(Some(1), "", "sh: boom")),
            Err(InstallError::Other(ScriptEnd::Code {
                code: 1,
                stderr: "sh: boom".into()
            }))
        );
        assert_eq!(
            parse_install(&out(None, "", "")),
            Err(InstallError::Other(ScriptEnd::Silent))
        );
    }
}
