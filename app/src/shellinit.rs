//! Shell integration: the shell announces its working directory with OSC 7
//! (`ESC ] 7 ; file://<host>/<path> ESC \`) every time it shows its prompt, so splitting and
//! "new terminal" can start in the same folder.
//!
//! Rule (docs/architecture.md): nothing may delay the first prompt. The integration therefore
//! only uses what the shell has built in (a prompt function, the `PROMPT` variable,
//! `PROMPT_COMMAND` with `printf`) and never starts another program, neither at start-up nor
//! per prompt. The user's own prompt (also one set in a profile, e.g. oh-my-posh) is kept.
//!
//! | Shell | How |
//! |---|---|
//! | PowerShell 5.1 / 7 | `-NoExit -EncodedCommand <script>` after the profile args: the script wraps the existing `prompt` function (profiles are still loaded first) |
//! | cmd | `PROMPT=$E]7;file:///$P$E\` in front of the usual prompt (`$P$G` or the user's) |
//! | bash (Git Bash) | `PROMPT_COMMAND` with `printf` (in front of an inherited one) |
//! | bash, zsh (Unix) | start files of the program that load the user's files first, then add the hooks ([`crate::shellrc`]); `PROMPT_COMMAND` as for Git Bash only if they cannot be written or bash runs a command |
//!
//! Prompt marks: PowerShell and bash also send OSC 133 (`A` prompt, `B` input, `C` command
//! starts, `D;<exit>` command done), so the question before closing a terminal knows about commands
//! without their own process (`Start-Sleep`). PowerShell sends `C` from an `Enter` key handler that
//! wraps the bound `AcceptLine` (only if PSReadLine is there and `Enter` is not a user's own
//! script-block handler; then there is no `C` and the child-process check stays); bash sends `C`
//! from `PS0` (bash 4.4+; an existing `PS0` is kept). cmd has no hooks.
//!
//! Other programs are started unchanged.
//!
//! `tt view|edit|help` from local shells: every local block gets
//! `TANGRAM_EXE` and a folder of the program with `tt.cmd` and `tt` for Git Bash ([`tt_dir`];
//! on Unix only `tt`, executable)
//! appended to its own `PATH` ([`add_cli`]); the user's or system's `PATH` stays as it is. Both
//! call the program with `--tt` in front of the arguments; cmd waits for a batch file and sets
//! `%ERRORLEVEL%`. PowerShell does not wait for GUI programs, so its script also defines a
//! function `tt` that runs the program with its output piped (PowerShell then waits, shows the
//! messages and sets `$LASTEXITCODE`); without the integration PowerShell finds `tt.cmd`. The
//! messages are UTF-8; the function switches `[Console]::OutputEncoding` to UTF-8 for the call
//! only (the console code page would turn „ö“ into mojibake) and restores it.
//! `… | tt view`: the function starts the program itself and writes each line to its
//! standard input as it comes (UTF-8, formatted like on screen): Windows PowerShell would collect
//! a pipe into a program until the end. PowerShell takes `--` away from the arguments of a
//! function; the function puts it back for `tt view -- befehl` (from the parsed command line).

use std::ffi::{OsStr, OsString};
use std::path::Path;

use tangram_term::CommandSpec;

/// Shells the integration knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    PowerShell,
    Cmd,
    Bash,
    /// Only on Unix.
    Zsh,
}

/// The kind of shell `program` is, from its file name (`pwsh.exe`, `C:\...\bash.exe`, ...).
pub fn kind_of(program: &OsStr) -> Option<ShellKind> {
    let stem = Path::new(program)
        .file_stem()?
        .to_string_lossy()
        .to_ascii_lowercase();
    match stem.as_str() {
        "powershell" | "pwsh" => Some(ShellKind::PowerShell),
        "cmd" => Some(ShellKind::Cmd),
        "bash" => Some(ShellKind::Bash),
        "zsh" if cfg!(unix) => Some(ShellKind::Zsh),
        _ => None,
    }
}

/// Adds the integration to `spec` if its program is a known shell. `inherited` looks up a
/// variable of the app's own environment (the child inherits it), so an existing `PROMPT` or
/// `PROMPT_COMMAND` is kept. `files` is the folder with the start files of bash and zsh
/// ([`init_dir`], Unix only): with it an interactive bash or zsh starts with them
/// ([`crate::shellrc`]); without it bash gets the `PROMPT_COMMAND` variable and zsh nothing.
pub fn apply(
    spec: &mut CommandSpec,
    inherited: &dyn Fn(&str) -> Option<OsString>,
    marks: bool,
    files: Option<&Path>,
) {
    #[cfg(unix)]
    if let Some(dir) = files
        && with_start_files(spec, dir, inherited, marks)
    {
        return;
    }
    #[cfg(not(unix))]
    let _ = files;
    match kind_of(&spec.program) {
        Some(ShellKind::PowerShell) => {
            if spec.args.iter().any(|a| powershell_runs_something(a)) {
                return; // the profile runs its own command/script: leave it alone
            }
            if !spec
                .args
                .iter()
                .any(|a| a.to_string_lossy().eq_ignore_ascii_case("-NoExit"))
            {
                spec.args.push("-NoExit".into());
            }
            spec.args.push("-EncodedCommand".into());
            spec.args
                .push(encode_command(&powershell_script(marks)).into());
        }
        Some(ShellKind::Cmd) => {
            let base = existing(spec, "PROMPT", inherited).unwrap_or_else(|| "$P$G".into());
            set_env(spec, "PROMPT", format!("{CMD_PREFIX}{base}"));
        }
        Some(ShellKind::Bash) => {
            let own = bash_prompt_command(cfg!(windows), marks);
            let value = match existing(spec, "PROMPT_COMMAND", inherited) {
                Some(old) if !old.trim().is_empty() => format!("{own}; {old}"),
                _ => own,
            };
            set_env(spec, "PROMPT_COMMAND", value);
        }
        Some(ShellKind::Zsh) | None => {}
    }
}

/// Unix: an interactive bash or zsh (only the switches `-l`, `--login`, `-i`) starts with the
/// start files in `dir`. Returns `false` (and changes nothing) for other programs and for a
/// shell that runs a command or script or skips its start files.
#[cfg(unix)]
fn with_start_files(
    spec: &mut CommandSpec,
    dir: &Path,
    inherited: &dyn Fn(&str) -> Option<OsString>,
    marks: bool,
) -> bool {
    let kind = kind_of(&spec.program);
    if !matches!(kind, Some(ShellKind::Bash | ShellKind::Zsh)) {
        return false;
    }
    let Some(login) = interactive_login(&spec.args) else {
        return false;
    };
    set_env(
        spec,
        "TANGRAM_SHELL_MARKS",
        if marks { "1" } else { "0" }.into(),
    );
    if kind == Some(ShellKind::Bash) {
        // bash ignores --rcfile as a login shell: the file does the login part itself.
        spec.args = vec![
            "--rcfile".into(),
            crate::shellrc::bash_rc_file(dir).into(),
            "-i".into(),
        ];
        set_env(
            spec,
            "TANGRAM_SHELL_LOGIN",
            if login { "1" } else { "0" }.into(),
        );
    } else {
        let ours = crate::shellrc::zsh_dir(dir);
        let user = existing(spec, "ZDOTDIR", inherited).filter(|d| Path::new(d) != ours);
        set_env(spec, "ZDOTDIR", ours.to_string_lossy().into_owned());
        match user {
            Some(d) => set_env(spec, "TANGRAM_ZSH_ZDOTDIR", d),
            None => spec
                .env
                .retain(|(k, _)| k.as_os_str() != OsStr::new("TANGRAM_ZSH_ZDOTDIR")),
        }
    }
    true
}

/// `Some(login)` if `args` only make the shell interactive and/or a login shell (`-l`,
/// `--login`, `-i`, `--interactive`, `-il`); `None` for anything else (a command, a script,
/// `--norc`, `--noprofile`, `-f`, ...).
#[cfg_attr(not(unix), allow(dead_code))]
fn interactive_login(args: &[OsString]) -> Option<bool> {
    let mut login = false;
    for a in args {
        let a = a.to_str()?;
        match a {
            "--login" => login = true,
            "--interactive" => {}
            _ => {
                let flags = a.strip_prefix('-').filter(|f| !f.is_empty())?;
                if !flags.chars().all(|c| c == 'l' || c == 'i') {
                    return None;
                }
                login |= flags.contains('l');
            }
        }
    }
    Some(login)
}

/// The value of `key` the shell would see: the profile's own setting or the inherited one.
fn existing(
    spec: &CommandSpec,
    key: &str,
    inherited: &dyn Fn(&str) -> Option<OsString>,
) -> Option<String> {
    spec.env
        .iter()
        .rev()
        .find(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case(key))
        .map(|(_, v)| v.clone())
        .or_else(|| inherited(key))
        .map(|v| v.to_string_lossy().into_owned())
        .filter(|v| !v.is_empty())
}

fn set_env(spec: &mut CommandSpec, key: &str, value: String) {
    spec.env
        .retain(|(k, _)| !k.to_string_lossy().eq_ignore_ascii_case(key));
    spec.env.push((key.into(), value.into()));
}

/// Whether a PowerShell argument makes it run a command or script (`-Command`, `-c`, `-File`,
/// `-EncodedCommand`, `-CommandWithArgs` and their abbreviations).
fn powershell_runs_something(arg: &OsStr) -> bool {
    let arg = arg.to_string_lossy();
    let Some(name) = arg.strip_prefix(['-', '/']) else {
        return false;
    };
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    matches!(name.as_str(), "c" | "e" | "ec" | "f" | "cwa")
        || name.starts_with("command")
        || (name.len() >= 3 && "command".starts_with(&name))
        || (name.len() >= 2 && "file".starts_with(&name))
        || (name.len() >= 2 && "encodedcommand".starts_with(&name))
}

/// Makes `tt` callable from the local shell of `spec`: `TANGRAM_EXE` = `exe`, and `tt_dir`
/// (the folder with `tt.cmd`, [`tt_dir`]) at the end of `PATH` (after everything else, so it
/// hides nothing; not added twice).
pub fn add_cli(
    spec: &mut CommandSpec,
    exe: &Path,
    tt_dir: Option<&Path>,
    inherited: &dyn Fn(&str) -> Option<OsString>,
) {
    set_env(spec, "TANGRAM_EXE", exe.to_string_lossy().into_owned());
    let Some(dir) = tt_dir.map(|d| d.to_string_lossy().into_owned()) else {
        return;
    };
    let sep = if cfg!(windows) { ';' } else { ':' };
    let norm = |s: &str| {
        let t = s.trim().trim_end_matches(['\\', '/']);
        if cfg!(windows) {
            t.to_lowercase()
        } else {
            t.to_owned()
        }
    };
    let value = match existing(spec, "PATH", inherited) {
        Some(old) if old.split(sep).any(|p| norm(p) == norm(&dir)) => return,
        Some(old) => format!("{}{sep}{dir}", old.trim_end_matches(sep)),
        None => dir,
    };
    set_env(spec, "PATH", value);
}

/// cmd: OSC 7 with the current path (`$P`, not encoded; tangram-term accepts that).
const CMD_PREFIX: &str = "$E]7;file:///$P$E\\";

/// PowerShell: wraps the existing prompt. The original prompt runs first (it still sees `$?`
/// and `$LASTEXITCODE` of the user's last command); the OSC 7 is put in front of its text
/// (invisible, the cursor position stays right). `%` is encoded, backslashes become slashes.
/// Writing the sequence with `[Console]::Write` instead cost ~30 ms more until the first prompt.
const PS_HEAD: &str = r#"$global:__tangramOrigPrompt = $function:prompt
function global:prompt {
    if ($global:__tangramOrigPrompt) { $__tangramOut = & $global:__tangramOrigPrompt }
    else { $__tangramOut = "PS $($ExecutionContext.SessionState.Path.CurrentLocation)$('>' * ($NestedPromptLevel + 1)) " }
    $__tangramE = [char]27
"#;

/// The prompt text with the OSC 133 marks (A, B, D); the marks are off with "Prompt-Marken" = off.
const PS_PROMPT_MARKS: &str = r#"    if ($global:__tangramMarked) {
        $__tangramOut = "$__tangramE]133;D$__tangramE\$__tangramE]133;A$__tangramE\$__tangramOut$__tangramE]133;B$__tangramE\"
    } else {
        $global:__tangramMarked = $true
        $__tangramOut = "$__tangramE]133;A$__tangramE\$__tangramOut$__tangramE]133;B$__tangramE\"
    }
"#;

const PS_LOCATION: &str = r#"    $__tangramLoc = $ExecutionContext.SessionState.Path.CurrentLocation
    if ($__tangramLoc.Provider.Name -eq 'FileSystem') {
        "$([char]27)]7;file:///$($__tangramLoc.ProviderPath.Replace('%', '%25').Replace('\', '/'))$([char]27)\$__tangramOut"
    } else { $__tangramOut }
}
"#;

/// The `Enter` handler that sends the OSC 133 `C` mark.
const PS_ENTER_MARK: &str = r#"try {
    if (Get-Module PSReadLine) {
        $__tangramEnter = $null
        foreach ($__tangramH in [Microsoft.PowerShell.PSConsoleReadLine]::GetKeyHandlers($true, $false)) { if ($__tangramH.Key -eq 'Enter') { $__tangramEnter = $__tangramH; break } }
        if ($__tangramEnter -and $__tangramEnter.Function -eq 'AcceptLine') {
            [Microsoft.PowerShell.PSConsoleReadLine]::SetKeyHandler([string[]]@('Enter'), {
                $__tangramL = $null; $__tangramC = $null; $__tangramErr = $null
                [Microsoft.PowerShell.PSConsoleReadLine]::GetBufferState([ref]$__tangramL, [ref]$__tangramC)
                if ($__tangramL.Trim()) {
                    [void][System.Management.Automation.Language.Parser]::ParseInput($__tangramL, [ref]$null, [ref]$__tangramErr)
                    if (-not ($__tangramErr | Where-Object { $_.IncompleteInput })) { [Console]::Write("$([char]27)]133;C$([char]27)\") }
                }
                [Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()
            }, 'Tangram Terminal: mark command start', 'Marks the start of a command (OSC 133 C), then accepts the line')
        }
    }
} catch { }
"#;

const PS_TT: &str = r#"if ($env:TANGRAM_EXE) { function global:tt {
    begin {
        $__tangramA = @($args)
        # PowerShell takes `--` (end of parameters) itself: `tt view -- git log` needs it back.
        try {
            $__tangramAt = $MyInvocation.OffsetInLine - 1
            $__tangramAst = [System.Management.Automation.Language.Parser]::ParseInput($MyInvocation.Line, [ref]$null, [ref]$null)
            $__tangramCmd = $__tangramAst.Find({ param($n) $n -is [System.Management.Automation.Language.CommandAst] -and $n.Extent.StartOffset -eq $__tangramAt }, $true)
            if ($__tangramCmd -and $__tangramCmd.CommandElements.Count -gt 2 -and $__tangramCmd.CommandElements[2].Extent.Text -eq '--' -and $__tangramA[1] -ne '--') {
                $__tangramA = @($__tangramA[0]; '--') + @($__tangramA | Select-Object -Skip 1)
            }
        } catch { }
        $__tangramP = $null
        if ($MyInvocation.ExpectingInput) {
            # `… | tt view`: the program reads the text line by line as it comes (a pipe into a
            # program would be collected by Windows PowerShell until the end).
            $__tangramI = New-Object Diagnostics.ProcessStartInfo $env:TANGRAM_EXE
            $__tangramI.Arguments = (@('--tt') + $__tangramA | ForEach-Object {
                if ($_ -eq '' -or $_ -match '[\s"]') { '"' + (($_ -replace '(\\*)"', '$1$1\"') -replace '(\\+)$', '$1$1') + '"' } else { $_ }
            }) -join ' '
            $__tangramI.UseShellExecute = $false
            $__tangramI.RedirectStandardInput = $true
            $__tangramP = [Diagnostics.Process]::Start($__tangramI)
            $__tangramW = New-Object IO.StreamWriter($__tangramP.StandardInput.BaseStream, [Text.UTF8Encoding]::new($false))
            $__tangramF = { Out-String -Stream }.GetSteppablePipeline()
            $__tangramF.Begin($true)
        }
    }
    process {
        if ($__tangramP) {
            # The block was closed (`tt` ended): the rest of the input goes nowhere.
            if ($__tangramP.HasExited) { return }
            try {
                foreach ($__tangramL in $__tangramF.Process($_)) { $__tangramW.WriteLine($__tangramL.TrimEnd()) }
                $__tangramW.Flush()
            } catch { }
        }
    }
    end {
        if ($__tangramP) {
            try {
                foreach ($__tangramL in $__tangramF.End()) { $__tangramW.WriteLine($__tangramL.TrimEnd()) }
                $__tangramW.Close()
            } catch { }
            $__tangramP.WaitForExit()
            $global:LASTEXITCODE = $__tangramP.ExitCode
            return
        }
        $__tangramEnc = [Console]::OutputEncoding
        try {
            [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
            # Part of a pipeline (`tt help | Select-Object -First 3`): output goes into it (the loop makes
            # PowerShell wait for the GUI program and capture its output); else straight to the host.
            if ($MyInvocation.PipelineLength -gt 1) { & $env:TANGRAM_EXE --tt @__tangramA | ForEach-Object { $_ } } else { & $env:TANGRAM_EXE --tt @__tangramA | Out-Host }
        }
        finally { [Console]::OutputEncoding = $__tangramEnc }
    }
} }
"#;

/// The PowerShell integration script; `marks`: with the OSC 133 prompt marks and the `Enter`
/// handler, without them only OSC 7 and `tt`.
fn powershell_script(marks: bool) -> String {
    let mut s = String::from(PS_HEAD);
    if marks {
        s.push_str(PS_PROMPT_MARKS);
    }
    s.push_str(PS_LOCATION);
    if marks {
        s.push_str(PS_ENTER_MARK);
    }
    s.push_str(PS_TT);
    s
}

/// `tt.cmd` for cmd (and PowerShell without the integration): ASCII only (cmd reads batch
/// files in the console code page), `@` on every line instead of `echo off`. `%*` passes the
/// arguments as typed; cmd waits for the program and the exit code becomes `%ERRORLEVEL%`.
const TT_CMD: &str = "@if not defined TANGRAM_EXE (echo tt: only available in local terminal blocks of Tangram Terminal 1>&2 & exit /b 1)\r\n\
@\"%TANGRAM_EXE%\" --tt %*\r\n\
@exit /b %ERRORLEVEL%\r\n";

/// `tt` without extension for Git Bash (MSYS runs it through its shebang; bash does not look
/// for `.cmd`). cmd and PowerShell pick `tt.cmd` in the same folder (`PATHEXT`).
pub(crate) const TT_SH: &str = "#!/bin/sh\n\
if [ -z \"$TANGRAM_EXE\" ]; then echo 'tt: only available in local terminal blocks of Tangram Terminal' >&2; exit 1; fi\n\
exec \"$TANGRAM_EXE\" --tt \"$@\"\n";

/// Writes `name` with `content` into `dir` unless it is there with this content already.
/// `executable`: on Unix the file gets mode 0755 (else 0644); no meaning on Windows.
pub(crate) fn write_if_changed(
    dir: &Path,
    name: &str,
    content: &str,
    executable: bool,
) -> std::io::Result<()> {
    let file = dir.join(name);
    if std::fs::read(&file).is_ok_and(|b| b == content.as_bytes()) && has_mode(&file, executable) {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    // Into a temporary file first: another instance may run `tt` at the same moment.
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    write_new(&tmp, content, executable)?;
    std::fs::rename(&tmp, &file).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

#[cfg(unix)]
fn has_mode(file: &Path, executable: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let want = if executable { 0o755 } else { 0o644 };
    std::fs::metadata(file).is_ok_and(|m| m.permissions().mode() & 0o777 == want)
}

#[cfg(not(unix))]
fn has_mode(_file: &Path, _executable: bool) -> bool {
    true
}

#[cfg(unix)]
fn write_new(file: &Path, content: &str, executable: bool) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mode = if executable { 0o755 } else { 0o644 };
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(file)?;
    // The mode of `open` is reduced by the umask; the file must be executable regardless.
    f.set_permissions(std::fs::Permissions::from_mode(mode))?;
    f.write_all(content.as_bytes())
}

#[cfg(not(unix))]
fn write_new(file: &Path, content: &str, _executable: bool) -> std::io::Result<()> {
    std::fs::write(file, content)
}

/// Writes `tt.cmd` (cmd, PowerShell) and `tt` (Git Bash) into `dir`; on Unix only `tt`
/// (executable).
fn write_tt_files(dir: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        write_if_changed(dir, "tt.cmd", TT_CMD, false)?;
    }
    write_if_changed(dir, "tt", TT_SH, true)
}

/// The program's own folder with `tt.cmd` and `tt` (`<state>\cli`), written once per process;
/// `None` if it cannot be written (then only the PowerShell function `tt` works). Only the
/// blocks' `PATH` gets it, nothing outside the program changes.
pub fn tt_dir(state_dir: &Path) -> Option<&'static Path> {
    static DIR: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = cli_dir(state_dir);
        write_tt_files(&dir).ok().map(|()| dir)
    })
    .as_deref()
}

/// The folder with `tt` inside the state folder.
fn cli_dir(state_dir: &Path) -> std::path::PathBuf {
    state_dir.join("cli")
}

/// Unix: the folder with the start files of bash and zsh (`<state>/shell`,
/// [`crate::shellrc`]), written once per process; `None` if it cannot be written (then bash
/// gets the `PROMPT_COMMAND` variable and zsh no integration) and always on Windows.
pub fn init_dir(state_dir: &Path) -> Option<&'static Path> {
    static DIR: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        #[cfg(unix)]
        {
            let dir = state_dir.join("shell");
            crate::shellrc::write_files(&dir, &cli_dir(state_dir))
                .ok()
                .map(|()| dir)
        }
        #[cfg(not(unix))]
        {
            let _ = state_dir;
            None
        }
    })
    .as_deref()
}

/// bash: `PROMPT_COMMAND` text. `$?` is restored at the end (with a function `return`, no
/// subshell) so the user's prompt still shows the exit status. With `windows_paths`, MSYS
/// paths (`/c/Users`) become drive paths (`/c:/Users`), which tangram-term turns into `C:\Users`.
pub fn bash_prompt_command(windows_paths: bool, marks: bool) -> String {
    let drive = if windows_paths {
        r#"if [[ $__tangram_p =~ ^/([a-zA-Z])(/.*)?$ ]]; then __tangram_p="/${BASH_REMATCH[1]}:${BASH_REMATCH[2]}"; fi; "#
    } else {
        ""
    };
    // OSC 133 only with the marks on: D and A here, C once through PS0.
    let (fmt, rc, ps0) = if marks {
        (
            r"\e]133;D;%s\e\\\e]133;A\e\\",
            r#" "$__tangram_rc""#,
            r#"if [[ -z $__tangram_ps0 ]]; then __tangram_ps0=1; PS0="${PS0}"$'\e]133;C\a'; fi; "#,
        )
    } else {
        ("", "", "")
    };
    format!(
        r#"__tangram_rc=$?; __tangram_p=$PWD; {drive}printf '\e]7;file://%s%s\e\\{fmt}' "$HOSTNAME" "${{__tangram_p//%/%25}}"{rc}; {ps0}__tangram_ret() {{ return $__tangram_rc; }}; __tangram_ret"#
    )
}

/// Makes a working directory reported by the shell `program` usable for other shells: Git Bash
/// (MSYS) reports paths of its own file system such as `/tmp/x` or `/usr/bin`; they become
/// Windows paths below the Git installation (`/tmp` is the user's temp folder). Drive paths
/// (`/c/x`) are already converted by the prompt command. Everything else is returned as is.
pub fn resolve_cwd(dir: String, program: &OsStr) -> String {
    #[cfg(windows)]
    if kind_of(program) == Some(ShellKind::Bash) {
        let temp = std::env::var_os("TEMP").map(std::path::PathBuf::from);
        if let Some(win) = msys_to_windows(&dir, Path::new(program), temp.as_deref()) {
            return win;
        }
    }
    #[cfg(not(windows))]
    let _ = program;
    dir
}

/// `/tmp/x` -> `<temp>\x`, `/usr/bin` -> `<git>\usr\bin` for an MSYS bash at
/// `<git>\bin\bash.exe` or `<git>\usr\bin\bash.exe`. `None` for other paths.
#[cfg_attr(not(windows), allow(dead_code))]
fn msys_to_windows(dir: &str, bash: &Path, temp: Option<&Path>) -> Option<String> {
    let rest = dir.strip_prefix('/')?;
    if rest.starts_with('/') {
        return None; // //server/share
    }
    let join = |base: &Path, tail: &str| {
        let mut p = base.to_path_buf();
        p.extend(tail.split('/').filter(|s| !s.is_empty()));
        p.to_string_lossy().into_owned()
    };
    if let Some(temp) = temp
        && (rest == "tmp" || rest.starts_with("tmp/"))
    {
        return Some(join(temp, &rest[3..]));
    }
    let bin = bash.parent()?;
    if !bin.file_name()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    let mut root = bin.parent()?;
    if root.file_name()?.eq_ignore_ascii_case("usr") {
        root = root.parent()?;
    }
    Some(join(root, rest))
}

/// `-EncodedCommand` argument: base64 of the UTF-16LE text (no quoting problems on the command
/// line).
fn encode_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64(&bytes)
}

/// Standard base64 with padding.
fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                let idx = usize::try_from((n >> (18 - 6 * i)) & 63).unwrap_or(0);
                out.push(char::from(ALPHABET[idx]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<OsString> {
        None
    }

    fn spec(program: &str, args: &[&str]) -> CommandSpec {
        let mut s = CommandSpec::new(program);
        s.args = args.iter().map(Into::into).collect();
        s
    }

    fn env(s: &CommandSpec, key: &str) -> Option<String> {
        s.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.to_string_lossy().into_owned())
    }

    fn decode_utf16_base64(b64: &str) -> String {
        let val = |c: u8| -> u32 {
            match c {
                b'A'..=b'Z' => u32::from(c - b'A'),
                b'a'..=b'z' => u32::from(c - b'a') + 26,
                b'0'..=b'9' => u32::from(c - b'0') + 52,
                b'+' => 62,
                _ => 63,
            }
        };
        let mut bytes = Vec::new();
        for chunk in b64.as_bytes().chunks(4) {
            let pad = chunk.iter().filter(|c| **c == b'=').count();
            let n = chunk
                .iter()
                .fold(0u32, |n, c| (n << 6) | if *c == b'=' { 0 } else { val(*c) });
            let three = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
            bytes.extend_from_slice(&three[..3 - pad]);
        }
        let units: Vec<u16> = bytes
            .chunks(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn detects_shells_by_file_name() {
        assert_eq!(
            kind_of(OsStr::new("powershell.exe")),
            Some(ShellKind::PowerShell)
        );
        // A backslash separates folders on Windows only (on Unix it is part of the file name).
        #[cfg(windows)]
        assert_eq!(
            kind_of(OsStr::new(r"C:\Program Files\PowerShell\7\pwsh.exe")),
            Some(ShellKind::PowerShell)
        );
        assert_eq!(
            kind_of(OsStr::new("/usr/bin/pwsh")),
            Some(ShellKind::PowerShell)
        );
        assert_eq!(kind_of(OsStr::new("CMD.EXE")), Some(ShellKind::Cmd));
        #[cfg(windows)]
        assert_eq!(
            kind_of(OsStr::new(r"C:\Program Files\Git\bin\bash.exe")),
            Some(ShellKind::Bash)
        );
        assert_eq!(kind_of(OsStr::new("/bin/bash")), Some(ShellKind::Bash));
        assert_eq!(kind_of(OsStr::new("wsl.exe")), None);
        // zsh only on Unix (its integration needs the start files).
        let zsh = if cfg!(unix) {
            Some(ShellKind::Zsh)
        } else {
            None
        };
        assert_eq!(kind_of(OsStr::new("/bin/zsh")), zsh);
        assert_eq!(kind_of(OsStr::new("/usr/bin/zsh")), zsh);
        assert_eq!(kind_of(OsStr::new("/usr/bin/fish")), None);
        assert_eq!(kind_of(OsStr::new("/bin/sh")), None);
    }

    #[test]
    fn interactive_login_switches() {
        let a = |v: &[&str]| interactive_login(&v.iter().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(a(&[]), Some(false));
        assert_eq!(a(&["-l"]), Some(true));
        assert_eq!(a(&["--login", "-i"]), Some(true));
        assert_eq!(a(&["-il"]), Some(true));
        assert_eq!(a(&["-i"]), Some(false));
        assert_eq!(a(&["--interactive"]), Some(false));
        for other in [
            &["-c", "ls"][..],
            &["-l", "script.sh"],
            &["--norc"],
            &["--noprofile", "-l"],
            &["-f"],
            &["--rcfile", "x"],
            &["-"],
            &["-lx"],
        ] {
            assert_eq!(a(other), None, "{other:?}");
        }
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        // PowerShell: [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes('dir'))
        assert_eq!(encode_command("dir"), "ZABpAHIA");
    }

    #[test]
    fn powershell_gets_encoded_prompt_wrapper() {
        let mut s = spec("powershell.exe", &["-NoLogo"]);
        apply(&mut s, &none, true, None);
        let args: Vec<String> = s
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[..3], ["-NoLogo", "-NoExit", "-EncodedCommand"]);
        assert_eq!(args.len(), 4);
        let script = decode_utf16_base64(&args[3]);
        assert_eq!(script, powershell_script(true));
        // The original prompt is kept and called; OSC 7 with ST; no external program.
        assert!(script.contains("$global:__tangramOrigPrompt = $function:prompt"));
        assert!(script.contains("& $global:__tangramOrigPrompt"));
        assert!(script.contains("$([char]27)]7;file:///"));
        assert!(script.contains("$([char]27)\\$__tangramOut"));
        assert!(s.env.is_empty());
        // OSC 133 marks: D;<exit> and A before the prompt, B after it, C from an
        // Enter handler that is a wrapper around the bound AcceptLine function (a user's own
        // script-block handler is not touched), only if PSReadLine is there.
        assert!(script.contains("]133;D$__tangramE\\"));
        // Nothing runs before the original prompt (it must still see `$?`).
        assert!(
            script
                .replace("\r\n", "\n")
                .contains("function global:prompt {\n    if ($global:__tangramOrigPrompt)")
        );
        assert!(script.contains("]133;A"));
        assert!(script.contains("]133;B"));
        assert!(script.contains("]133;C"));
        assert!(script.contains("PSConsoleReadLine]::GetKeyHandlers"));
        assert!(script.contains(".Function -eq 'AcceptLine'"));
        assert!(script.contains("[Microsoft.PowerShell.PSConsoleReadLine]::AcceptLine()"));
        assert!(script.contains("if (Get-Module PSReadLine)"));
        assert!(script.contains("} catch { }"));

        // -NoExit given by the user is not repeated.
        let mut s = spec("pwsh", &["-NoExit", "-NoLogo"]);
        apply(&mut s, &none, true, None);
        let n = s
            .args
            .iter()
            .filter(|a| a.to_string_lossy().eq_ignore_ascii_case("-noexit"))
            .count();
        assert_eq!(n, 1);
        assert_eq!(s.args.len(), 4);
    }

    #[test]
    fn powershell_with_own_command_is_left_alone() {
        for args in [
            &["-Command", "Get-Date"][..],
            &["-c", "x"],
            &["-NoLogo", "-File", "a.ps1"],
            &["-ec", "ZABpAHIA"],
            &["-EncodedCommand", "ZABpAHIA"],
            &["/Command", "x"],
            &["-comm", "x"],
            &["-CommandWithArgs", "x"],
        ] {
            let mut s = spec("powershell.exe", args);
            let before = s.args.clone();
            apply(&mut s, &none, true, None);
            assert_eq!(s.args, before, "{args:?}");
        }
        // Switches that only look similar still get the integration.
        let mut s = spec(
            "powershell.exe",
            &[
                "-ExecutionPolicy",
                "Bypass",
                "-NoProfile",
                "-ConfigurationName",
                "x",
            ],
        );
        apply(&mut s, &none, true, None);
        assert_eq!(s.args.len(), 8);
    }

    #[test]
    fn cmd_prompt_keeps_existing_prompt() {
        let mut s = spec("cmd.exe", &[]);
        apply(&mut s, &none, true, None);
        assert_eq!(
            env(&s, "PROMPT").as_deref(),
            Some("$E]7;file:///$P$E\\$P$G")
        );
        assert!(s.args.is_empty());

        // Inherited PROMPT of the app's environment.
        let mut s = spec("cmd.exe", &[]);
        apply(
            &mut s,
            &|k| (k == "PROMPT").then(|| OsString::from("[$T] $P$G")),
            true,
            None,
        );
        assert_eq!(
            env(&s, "PROMPT").as_deref(),
            Some("$E]7;file:///$P$E\\[$T] $P$G")
        );

        // The profile's own PROMPT wins over the inherited one and is replaced, not doubled.
        let mut s = spec("cmd.exe", &[]).env("prompt", "$N> ");
        apply(&mut s, &|_| Some(OsString::from("ignored")), true, None);
        assert_eq!(s.env.len(), 1);
        assert_eq!(s.env[0].1, OsString::from("$E]7;file:///$P$E\\$N> "));
    }

    #[test]
    fn bash_prompt_command() {
        let bash = if cfg!(windows) {
            r"C:\Program Files\Git\bin\bash.exe"
        } else {
            "/bin/bash"
        };
        let mut s = spec(bash, &["--login", "-i"]);
        apply(&mut s, &none, true, None);
        let pc = env(&s, "PROMPT_COMMAND").unwrap();
        assert_eq!(pc, super::bash_prompt_command(cfg!(windows), true));
        assert!(pc.starts_with("__tangram_rc=$?;"));
        assert!(pc.contains(r"printf '\e]7;file://%s%s\e\\"));
        assert!(pc.ends_with("__tangram_ret"));
        assert_eq!(s.args, ["--login", "-i"]);
        // OSC 133: D;<exit> and A in the prompt command, C once via PS0 (kept, not
        // replaced), which also leaves `$?` for the user's prompt alone.
        assert!(pc.contains(r"\e]133;D;%s\e\\\e]133;A\e\\"));
        assert!(pc.contains(r#"PS0="${PS0}"$'\e]133;C\a'"#));
        assert!(pc.find("]133;D").unwrap() < pc.find("__tangram_ret()").unwrap());

        let mut s = spec("/bin/bash", &[]);
        apply(
            &mut s,
            &|k| (k == "PROMPT_COMMAND").then(|| OsString::from("history -a")),
            true,
            None,
        );
        let pc = env(&s, "PROMPT_COMMAND").unwrap();
        assert!(pc.ends_with("__tangram_ret; history -a"), "{pc}");

        // Drive conversion only for Windows (MSYS) paths.
        assert!(super::bash_prompt_command(true, true).contains("BASH_REMATCH"));
        assert!(!super::bash_prompt_command(false, true).contains("BASH_REMATCH"));
    }

    /// Real shells in a pseudo-terminal: after `cd` the prompt reports the new folder.
    #[cfg(windows)]
    mod real {
        use super::*;
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        use tangram_term::{Key, Modifiers, TermEvent, TermOptions, TermSize, Terminal};

        const TIMEOUT: Duration = Duration::from_secs(30);

        /// Starts `spec` with integration in the temp folder, waits for the first OSC 7, then
        /// `cd`s into a subfolder (name with a space and a `%`) and waits for that one.
        fn reports_cwd(mut spec: CommandSpec, cd: &str) {
            let base = tangram_testutil::TestDir::new(&format!(
                "shellinit-{}",
                kind_of(&spec.program).map_or("x", |k| match k {
                    ShellKind::PowerShell => "ps",
                    ShellKind::Cmd => "cmd",
                    ShellKind::Bash => "bash",
                    ShellKind::Zsh => "zsh",
                })
            ));
            let sub = base.join("a b%41");
            std::fs::create_dir_all(&sub).unwrap();
            spec.cwd = Some(base.to_path_buf());
            apply(&mut spec, &none, true, None);
            let term = Terminal::spawn(
                spec,
                TermSize::new(24, 100),
                TermOptions::default(),
                Arc::new(|| {}),
            )
            .unwrap();
            let wait_cwd = |want: &std::path::Path| {
                let deadline = Instant::now() + TIMEOUT;
                let mut seen = Vec::new();
                loop {
                    for ev in term.drain_events() {
                        if let TermEvent::Cwd(d) = ev {
                            seen.push(resolve_cwd(d, &term.command().unwrap().program));
                        }
                    }
                    if seen.iter().any(|d| std::path::Path::new(d) == want) {
                        return;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "no OSC 7 for {}; seen {seen:?}; screen:\n{}",
                        want.display(),
                        term.export_text(100)
                    );
                    std::thread::sleep(Duration::from_millis(30));
                }
            };
            wait_cwd(&base);
            term.send_text(cd, false);
            term.send_key(Key::Enter, Modifiers::NONE);
            wait_cwd(&sub);
            // Nothing of the sequence is visible.
            let text = term.export_text(100);
            assert!(!text.contains("]7;"), "{text}");
            assert!(!text.contains("file://"), "{text}");
        }

        /// Starts `spec` with integration, waits for the first prompt mark, runs `command`
        /// (a long built-in sleep), sees "running" and, after Ctrl+C, "idle" again.
        fn marks_commands(mut spec: CommandSpec, command: &str, ctrl_c: bool) {
            use tangram_term::PromptState;
            let dir = tangram_testutil::TestDir::new("shellinit-marks");
            spec.cwd = Some(dir.to_path_buf());
            apply(&mut spec, &none, true, None);
            let term = Terminal::spawn(
                spec,
                TermSize::new(24, 100),
                TermOptions::default(),
                Arc::new(|| {}),
            )
            .unwrap();
            let wait = |want: PromptState| {
                let deadline = Instant::now() + TIMEOUT;
                while term.prompt_state() != want {
                    assert!(
                        Instant::now() < deadline,
                        "state {:?}, wanted {want:?}; screen:\n{}",
                        term.prompt_state(),
                        term.export_text(100)
                    );
                    std::thread::sleep(Duration::from_millis(30));
                }
            };
            // First prompt (it reports the folder): marks alone do not claim "idle" yet.
            let deadline = Instant::now() + TIMEOUT;
            while !term
                .drain_events()
                .iter()
                .any(|e| matches!(e, TermEvent::Cwd(_)))
            {
                assert!(Instant::now() < deadline, "no prompt");
                std::thread::sleep(Duration::from_millis(30));
            }
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(term.prompt_state(), PromptState::Unknown);
            // An empty line is no command.
            term.send_key(Key::Enter, Modifiers::NONE);
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(term.prompt_state(), PromptState::Unknown);
            term.send_text(command, false);
            term.send_key(Key::Enter, Modifiers::NONE);
            wait(PromptState::Running);
            // In this test run Ctrl+C had no effect on PowerShell's Start-Sleep (cause not found;
            // the app itself is checked by hand), so PowerShell's sleep ends by itself.
            if ctrl_c {
                term.send_text("\u{3}", false);
            }
            wait(PromptState::Idle);
            let text = term.export_text(100);
            assert!(!text.contains("]133"), "{text}");
        }

        #[test]
        fn powershell_marks_a_running_builtin() {
            let mut s = CommandSpec::new("powershell.exe");
            s.args = vec!["-NoLogo".into(), "-NoProfile".into()];
            marks_commands(s, "Start-Sleep 4", false);
        }

        #[test]
        fn git_bash_marks_a_running_builtin() {
            let Some(bash) = tangram_config::detect_builtin_profiles()
                .into_iter()
                .find(|p| p.id == "git-bash")
            else {
                eprintln!("Git Bash not installed, skipped");
                return;
            };
            let mut s = CommandSpec::new(&bash.program);
            s.args = vec!["--noprofile".into(), "--norc".into(), "-i".into()];
            marks_commands(s, "read -t 300", true);
        }

        #[test]
        fn cmd_reports_cwd() {
            reports_cwd(CommandSpec::new("cmd.exe"), "cd \"a b%41\"");
        }

        #[test]
        fn powershell_reports_cwd() {
            let mut s = CommandSpec::new("powershell.exe");
            s.args = vec!["-NoLogo".into(), "-NoProfile".into()];
            reports_cwd(s, "cd 'a b%41'");
        }

        #[test]
        fn git_bash_reports_cwd() {
            let Some(bash) = tangram_config::detect_builtin_profiles()
                .into_iter()
                .find(|p| p.id == "git-bash")
            else {
                eprintln!("Git Bash not installed, skipped");
                return;
            };
            let mut s = CommandSpec::new(&bash.program);
            s.args = vec!["--noprofile".into(), "--norc".into(), "-i".into()];
            reports_cwd(s, "cd 'a b%41'");
        }
    }

    #[cfg(windows)]
    #[test]
    fn msys_paths_map_below_the_git_folder() {
        let git = Path::new(r"C:\Program Files\Git");
        let temp = Path::new(r"C:\Users\me\AppData\Local\Temp");
        let bash = git.join("bin").join("bash.exe");
        let usr_bash = git.join("usr").join("bin").join("bash.exe");
        let map = |d: &str, b: &Path| msys_to_windows(d, b, Some(temp));
        assert_eq!(
            map("/tmp/x y", &bash).as_deref(),
            Some(r"C:\Users\me\AppData\Local\Temp\x y")
        );
        assert_eq!(
            map("/tmp", &bash).as_deref(),
            Some(r"C:\Users\me\AppData\Local\Temp")
        );
        assert_eq!(
            map("/usr/bin", &bash).as_deref(),
            Some(r"C:\Program Files\Git\usr\bin")
        );
        assert_eq!(
            map("/etc", &usr_bash).as_deref(),
            Some(r"C:\Program Files\Git\etc")
        );
        assert_eq!(map("/", &bash).as_deref(), Some(r"C:\Program Files\Git"));
        assert_eq!(
            map("/tmpfoo", &bash).as_deref(),
            Some(r"C:\Program Files\Git\tmpfoo")
        );
        // Not MSYS paths.
        assert_eq!(map(r"C:\x", &bash), None);
        assert_eq!(map("//server/share", &bash), None);
        assert_eq!(map("/x", Path::new("bash.exe")), None);
    }

    #[test]
    fn other_programs_are_unchanged() {
        let mut s = spec("wsl.exe", &["-d", "Ubuntu"]);
        let before = s.clone();
        apply(&mut s, &none, true, None);
        assert_eq!(s, before);
    }

    #[cfg(windows)]
    #[test]
    fn local_shells_find_tt_without_changing_the_system_path() {
        let exe = Path::new(r"C:\Apps\tangram\tangram.exe");
        let tt = Some(Path::new(r"C:\Users\me\AppData\Local\tangram\cli"));
        let inherited = |k: &str| (k == "PATH").then(|| OsString::from(r"C:\Windows;C:\Tools;"));
        let mut s = spec("cmd.exe", &[]);
        add_cli(&mut s, exe, tt, &inherited);
        assert_eq!(
            env(&s, "TANGRAM_EXE").as_deref(),
            Some(r"C:\Apps\tangram\tangram.exe")
        );
        assert_eq!(
            env(&s, "PATH").as_deref(),
            Some(r"C:\Windows;C:\Tools;C:\Users\me\AppData\Local\tangram\cli"),
            "appended at the end; the folder of the program is not added"
        );
        // Already there (other case, trailing slash): not added again.
        let has = |k: &str| {
            (k == "PATH").then(|| OsString::from(r"c:\users\ME\appdata\local\tangram\cli\;C:\W"))
        };
        let mut s = spec("cmd.exe", &[]);
        add_cli(&mut s, exe, tt, &has);
        assert_eq!(env(&s, "PATH"), None);
        // A PATH of the shell profile is the one extended.
        let mut s = spec("pwsh.exe", &[]);
        s.env.push(("Path".into(), r"D:\own".into()));
        add_cli(&mut s, exe, tt, &inherited);
        assert_eq!(
            env(&s, "PATH").as_deref(),
            Some(r"D:\own;C:\Users\me\AppData\Local\tangram\cli")
        );
        assert!(env(&s, "Path").is_none(), "one PATH entry only");
        // Without the folder (not writable): only the variable for the PowerShell function.
        let mut s = spec("cmd.exe", &[]);
        add_cli(&mut s, exe, None, &inherited);
        assert!(env(&s, "TANGRAM_EXE").is_some());
        assert_eq!(env(&s, "PATH"), None);
    }

    #[test]
    fn powershell_without_marks_has_no_osc133_and_no_enter_handler() {
        let on = powershell_script(true);
        let off = powershell_script(false);
        assert!(on.contains("]133;") && on.contains("SetKeyHandler"));
        assert!(!off.contains("133"), "{off}");
        assert!(!off.contains("SetKeyHandler") && !off.contains("PSReadLine"));
        assert!(!off.contains("__tangramMarked"));
        // OSC 7, the original prompt and `tt` stay.
        assert!(off.contains("& $global:__tangramOrigPrompt"));
        assert!(off.contains("$([char]27)]7;file:///"));
        assert!(off.contains("function global:tt "));
        assert!(off.contains("$([char]27)\\$__tangramOut"));

        let mut s = spec("powershell.exe", &[]);
        apply(&mut s, &none, false, None);
        let last = s.args.last().unwrap().to_string_lossy().into_owned();
        assert_eq!(decode_utf16_base64(&last), off);
    }

    #[test]
    fn bash_without_marks_sends_only_osc7() {
        let mut s = spec("/bin/bash", &[]);
        apply(&mut s, &none, false, None);
        let pc = env(&s, "PROMPT_COMMAND").unwrap();
        assert!(!pc.contains("133"), "{pc}");
        assert!(!pc.contains("PS0"), "{pc}");
        assert!(pc.contains(r"printf '\e]7;file://%s%s\e\\' "), "{pc}");
        assert!(pc.starts_with("__tangram_rc=$?;") && pc.ends_with("__tangram_ret"));
    }

    #[test]
    fn cmd_is_the_same_without_marks() {
        let mut a = spec("cmd.exe", &[]);
        let mut b = spec("cmd.exe", &[]);
        apply(&mut a, &none, true, None);
        apply(&mut b, &none, false, None);
        assert_eq!(env(&a, "PROMPT"), env(&b, "PROMPT"));
    }

    #[test]
    fn powershell_defines_the_waiting_wrapper() {
        assert!(powershell_script(true).contains("function global:tt "));
        assert!(!powershell_script(true).contains("function global:tangram"));
        assert!(powershell_script(true).contains("& $env:TANGRAM_EXE --tt @__tangramA | Out-Host"));
        // In a pipeline the output is not sent to the host, so it can be limited.
        assert!(powershell_script(true).contains(
            "if ($MyInvocation.PipelineLength -gt 1) { & $env:TANGRAM_EXE --tt @__tangramA | ForEach-Object { $_ } } else {"
        ));
        // `… | tt view`: the program gets the lines as they come, as UTF-8.
        assert!(powershell_script(true).contains("if ($MyInvocation.ExpectingInput) {"));
        assert!(powershell_script(true).contains("[Text.UTF8Encoding]::new($false)"));
        assert!(powershell_script(true).contains("$global:LASTEXITCODE = $__tangramP.ExitCode"));
        // `tt view -- befehl`: PowerShell's `--` is put back.
        assert!(powershell_script(true).contains("Extent.Text -eq '--'"));
        // UTF-8 only for the call; the old encoding comes back.
        assert!(
            powershell_script(true)
                .contains("finally { [Console]::OutputEncoding = $__tangramEnc }")
        );
    }

    #[test]
    fn tt_cmd_calls_the_program_with_the_switch() {
        assert!(
            TT_CMD.is_ascii(),
            "cmd reads batch files in the console code page"
        );
        assert!(TT_CMD.contains("@\"%TANGRAM_EXE%\" --tt %*\r\n"));
        assert!(TT_CMD.contains("exit /b %ERRORLEVEL%"));
        assert!(!TT_CMD.contains("echo off"));
        assert!(TT_CMD.lines().all(|l| l.starts_with('@')));
        let dir = tangram_testutil::TestDir::new("rs-tt-cmd");
        write_tt_files(&dir).unwrap();
        assert_eq!(std::fs::read(dir.join("tt")).unwrap(), TT_SH.as_bytes());
        #[cfg(windows)]
        {
            assert_eq!(
                std::fs::read(dir.join("tt.cmd")).unwrap(),
                TT_CMD.as_bytes()
            );
            // An old content is replaced; no temporary file stays behind.
            std::fs::write(dir.join("tt.cmd"), "old").unwrap();
            write_tt_files(&dir).unwrap();
            assert_eq!(
                std::fs::read(dir.join("tt.cmd")).unwrap(),
                TT_CMD.as_bytes()
            );
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        }
        // Unix: only `tt`, executable; an old file without the right is replaced.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir.join("tt")), 0o755);
            std::fs::set_permissions(dir.join("tt"), std::fs::Permissions::from_mode(0o644))
                .unwrap();
            write_tt_files(&dir).unwrap();
            assert_eq!(mode(&dir.join("tt")), 0o755);
            std::fs::write(dir.join("tt"), "old").unwrap();
            write_tt_files(&dir).unwrap();
            assert_eq!(std::fs::read(dir.join("tt")).unwrap(), TT_SH.as_bytes());
            assert_eq!(mode(&dir.join("tt")), 0o755);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        }
        // The bash wrapper: LF line ends, the shebang, the arguments quoted.
        assert!(TT_SH.starts_with("#!/bin/sh\n"));
        assert!(!TT_SH.contains('\r'));
        assert!(TT_SH.contains("exec \"$TANGRAM_EXE\" --tt \"$@\""));
    }
}
