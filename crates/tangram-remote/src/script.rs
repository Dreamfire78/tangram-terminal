//! The shell commands run on the target: looking (probe), installing and starting.
//!
//! Every command is `sh -c '<script>'`, whatever the login shell is (bash, zsh, fish, csh). The script therefore
//! has no single quote, no `!` (history expansion of csh even inside quotes) and no line break (csh does not
//! allow one in a quoted word); statements are joined with `; `. `LC_ALL=C` keeps tool output predictable.
//! Results are told by exit codes and `TANGRAM-…` lines on stdout, never by the wording of error messages.

use std::fmt;

use crate::issue::{RemoveError, RemoveKind, ScriptEnd};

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
}

/// Command that removes the helper: ends the given helper processes (only
/// those that really are a `tangram-helper`) and deletes the helper's folder with everything below it, including
/// the session daemon's socket folder. Refuses a folder that is not an absolute path, is a symbolic link, is not a
/// directory or belongs to someone else; `rm -rf` never follows links inside it. Also removes the daemon's
/// fall-back folder `/tmp/tangram-<uid>` under the same checks. A folder that is not there counts as removed.
/// `pids`: processes of this program on the target (helper, session links, session daemon).
pub fn remove_command(dir: &HelperDir, pids: &[u32]) -> String {
    let d = dir.word();
    let list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    // Remove `$x` if it is a real folder of ours (never through a link).
    let own = "if [ -L \"$x\" ]; then :; elif [ -d \"$x\" ]; then \
         o=$(ls -ldn \"$x\" | tr -s \" \" | cut -d \" \" -f 3); \
         if [ \"$o\" = \"$(id -u)\" ]; then rm -rf \"$x\"; fi; fi";
    sh(&[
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
        format!(
            "if [ -e \"$d\" ]; then if [ -d \"$d\" ]; then :; else exit {}; fi; \
             o=$(ls -ldn \"$d\" | tr -s \" \" | cut -d \" \" -f 3); \
             if [ \"$o\" = \"$(id -u)\" ]; then :; else exit {}; fi; fi",
            remove_code::NOT_OWN,
            remove_code::NOT_OWN
        ),
        format!(
            "for p in {list}; do e=$(readlink \"/proc/$p/exe\" 2>/dev/null); \
             case \"$e\" in */bin/tangram-helper|*/bin/tangram-helper\" (deleted)\") kill \"$p\" 2>/dev/null;; esac; done"
        ),
        "x=\"$d\"".into(),
        own.into(),
        "x=\"/tmp/tangram-$(id -u)\"".into(),
        own.into(),
        format!(
            "if [ -e \"$d\" ] || [ -L \"$d\" ]; then echo \"TANGRAM-REMOVE left\"; exit {}; fi",
            remove_code::LEFT
        ),
        format!("echo \"{REMOVED}\""),
    ])
}

/// Reads the removal script's result: `Err` says what happened (`host`: the target's name, `dir`: the folder as
/// shown).
pub fn parse_remove(out: &crate::exec::Output, host: &str, dir: &str) -> Result<(), RemoveError> {
    let text = String::from_utf8_lossy(&out.stdout);
    let dir = dir.to_owned();
    let kind = match out.code() {
        Some(0) if text.lines().any(|l| l.trim() == REMOVED) => return Ok(()),
        Some(remove_code::BAD_DIR) => RemoveKind::BadDir { dir },
        Some(remove_code::SYMLINK) => RemoveKind::Symlink { dir },
        Some(remove_code::NOT_OWN) => RemoveKind::NotOwn { dir },
        Some(remove_code::LEFT) => RemoveKind::Left { dir },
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
        // Exit 0 without the confirmation is no success.
        assert!(parse_remove(&out(0, ""), "h", "~/.tangram").is_err());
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
