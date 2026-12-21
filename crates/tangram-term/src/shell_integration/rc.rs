//! Start files of the shell integration for bash and zsh on Unix ([`super`]).
//!
//! Distributions and users set `PROMPT_COMMAND` and the zsh hooks in their own start files, so an
//! inherited variable alone gets lost. Instead the shell starts with files of the program that
//! first load the user's files (exactly the ones the shell would read itself) and then add the
//! hooks in front of the existing ones:
//!
//! - **bash** runs with `--rcfile <state>/shell/bash/tangram.bashrc -i` (not as a login shell,
//!   bash ignores `--rcfile` then). The file reads `/etc/profile` and the first of
//!   `~/.bash_profile`, `~/.bash_login`, `~/.profile` when a login shell was asked for
//!   (`TANGRAM_SHELL_LOGIN=1`), else `~/.bashrc`. `shopt login_shell` is off and `logout` does
//!   not work (use `exit`); `~/.bash_logout` is not read.
//! - **zsh** starts with `ZDOTDIR=<state>/shell/zsh`. Each of its `.zshenv`, `.zprofile`,
//!   `.zshrc` and `.zlogin` sets `ZDOTDIR` back to the user's value (`TANGRAM_ZSH_ZDOTDIR`, or
//!   unset), loads the user's file of the same name and, if zsh reads another start file after
//!   it, points `ZDOTDIR` here again. A `ZDOTDIR` set in the user's `.zshenv` is kept. After the
//!   last file `ZDOTDIR` is as the user's files left it. The system files (`/etc/zsh/zshrc` and
//!   others) run while `ZDOTDIR` points here (Ubuntu's `compinit` writes its `.zcompdump` there).
//!
//! The hooks report the folder (OSC 7) and, with `TANGRAM_SHELL_MARKS=1`, the prompt marks
//! (OSC 133 `D;<exit>` and `A` before the prompt, `C` when a command starts). They keep `$?`
//! for the hooks after them and the prompt. The folder with `tt` goes back to the end of `PATH`
//! if a start file (Debian's `/etc/profile`) replaced `PATH`.
//!
//! No other program is started, neither by the files nor per prompt.

use std::path::Path;

/// The bash start file (`--rcfile`); `@CLI@` becomes the quoted folder with `tt`.
const BASH_RC: &str = "\
# Tangram Terminal: shell integration for bash, started with --rcfile instead of ~/.bashrc.
# Written by the program; changes are overwritten.
__tangram_login=${TANGRAM_SHELL_LOGIN-}
__tangram_marks=${TANGRAM_SHELL_MARKS-}
unset TANGRAM_SHELL_LOGIN TANGRAM_SHELL_MARKS
# The files bash itself would read.
if [ \"$__tangram_login\" = 1 ]; then
    if [ -r /etc/profile ]; then . /etc/profile; fi
    if [ -r ~/.bash_profile ]; then . ~/.bash_profile
    elif [ -r ~/.bash_login ]; then . ~/.bash_login
    elif [ -r ~/.profile ]; then . ~/.profile
    fi
else
    if [ -r ~/.bashrc ]; then . ~/.bashrc; fi
fi
# Folder (OSC 7) and prompt marks (OSC 133); `$?` stays for the commands after it.
if [ \"${__tangram_marks-}\" = 1 ]; then
    __tangram_prompt() {
        local __tangram_rc=$?
        builtin printf '\\e]7;file://%s%s\\e\\\\\\e]133;D;%s\\e\\\\\\e]133;A\\e\\\\' \"${HOSTNAME-}\" \"${PWD//%/%25}\" \"$__tangram_rc\"
        return $__tangram_rc
    }
    PS0=\"${PS0-}\"$'\\e]133;C\\a'
else
    __tangram_prompt() {
        local __tangram_rc=$?
        builtin printf '\\e]7;file://%s%s\\e\\\\' \"${HOSTNAME-}\" \"${PWD//%/%25}\"
        return $__tangram_rc
    }
fi
unset __tangram_login __tangram_marks
# In front of the existing PROMPT_COMMAND (a list since bash 5.1), which keeps working.
case \" ${PROMPT_COMMAND[*]-} \" in
    *__tangram_prompt*) ;;
    *)
        if [ \"${#PROMPT_COMMAND[@]}\" -gt 1 ] && [ \"${BASH_VERSINFO[0]}${BASH_VERSINFO[1]}\" -ge 51 ]; then
            PROMPT_COMMAND=(__tangram_prompt \"${PROMPT_COMMAND[@]}\")
        else
            PROMPT_COMMAND=\"__tangram_prompt${PROMPT_COMMAND:+; $PROMPT_COMMAND}\"
        fi
        ;;
esac
# `tt`: back into PATH if a start file replaced it.
case \":${PATH-}:\" in
    *:@CLI@:*) ;;
    *) if [ -x @CLI@/tt ]; then PATH=\"${PATH:+$PATH:}\"@CLI@; fi ;;
esac
";

/// Functions of the zsh files, defined in `.zshenv` (the first one zsh reads).
const ZSH_ENV: &str = "\
# Tangram Terminal: shell integration for zsh (ZDOTDIR points to this folder).
# Every file here loads the user's file of the same name. Written by the program; changes are
# overwritten.
typeset -g __tangram_zdir=$ZDOTDIR __tangram_uset=0 __tangram_udir= __tangram_uexp=0
if (( ${+TANGRAM_ZSH_ZDOTDIR} )); then
    __tangram_uset=1 __tangram_udir=$TANGRAM_ZSH_ZDOTDIR __tangram_uexp=1
fi
typeset -g __tangram_marks=${TANGRAM_SHELL_MARKS-}
unset TANGRAM_ZSH_ZDOTDIR TANGRAM_SHELL_MARKS
# ZDOTDIR as the user has it.
__tangram_user() {
    emulate -L zsh
    if (( __tangram_uset )); then
        if (( __tangram_uexp )); then export ZDOTDIR=$__tangram_udir
        else typeset -g +x ZDOTDIR=$__tangram_udir; fi
    else
        unset ZDOTDIR
    fi
}
# Remembers the user's ZDOTDIR (their file may have set it) and points it here for the next file.
__tangram_ours() {
    emulate -L zsh
    __tangram_uset=${+ZDOTDIR} __tangram_udir=${ZDOTDIR-} __tangram_uexp=0
    [[ ${(t)ZDOTDIR-} == *export* ]] && __tangram_uexp=1
    typeset -g +x ZDOTDIR=$__tangram_zdir
}
# The user's start file `$1` if it is not one of these files.
__tangram_file() {
    emulate -L zsh
    local d=${ZDOTDIR:-$HOME}
    [[ $d != \"$__tangram_zdir\" && -r $d/$1 ]] && REPLY=$d/$1
}
# Folder (OSC 7) and prompt marks (OSC 133); `$?` stays for the hooks after it and the prompt.
__tangram_precmd() {
    local r=$?
    emulate -L zsh
    builtin printf '\\e]7;file://%s%s\\e\\\\' \"${HOST-}\" \"${PWD//\\%/%25}\"
    return $r
}
__tangram_precmd_marks() {
    local r=$?
    emulate -L zsh
    builtin printf '\\e]7;file://%s%s\\e\\\\\\e]133;D;%s\\e\\\\\\e]133;A\\e\\\\' \"${HOST-}\" \"${PWD//\\%/%25}\" \"$r\"
    return $r
}
__tangram_preexec() {
    emulate -L zsh
    builtin printf '\\e]133;C\\a'
}
# The hooks in front of the existing ones (again after .zlogin: idempotent).
__tangram_hooks() {
    emulate -L zsh
    [[ -o interactive ]] || return 0
    precmd_functions=(${precmd_functions:#__tangram_precmd*})
    preexec_functions=(${preexec_functions:#__tangram_preexec})
    if [[ $__tangram_marks == 1 ]]; then
        precmd_functions=(__tangram_precmd_marks $precmd_functions)
        preexec_functions=(__tangram_preexec $preexec_functions)
    else
        precmd_functions=(__tangram_precmd $precmd_functions)
    fi
}
# `tt`: back into PATH if a start file replaced it.
__tangram_path() {
    emulate -L zsh
    local d=@CLI@
    [[ -x $d/tt && \":$PATH:\" != *:$d:* ]] && PATH=${PATH:+$PATH:}$d
    return 0
}
# After the last file: ZDOTDIR stays as the user's files left it.
__tangram_done() {
    unset __tangram_zdir __tangram_uset __tangram_udir __tangram_uexp __tangram_marks
}
__tangram_user
REPLY=
__tangram_file .zshenv && source \"$REPLY\"
if [[ -o rcs ]] && [[ -o login || -o interactive ]]; then __tangram_ours; else __tangram_done; fi
";

const ZSH_PROFILE: &str = "\
# Tangram Terminal: loads the user's .zprofile (see .zshenv here).
__tangram_user
REPLY=
__tangram_file .zprofile && source \"$REPLY\"
if [[ -o rcs ]]; then __tangram_ours; else __tangram_done; fi
";

const ZSH_RC: &str = "\
# Tangram Terminal: loads the user's .zshrc, then the hooks (see .zshenv here).
__tangram_user
REPLY=
__tangram_file .zshrc && source \"$REPLY\"
__tangram_hooks
__tangram_path
if [[ -o login && -o rcs ]]; then __tangram_ours; else __tangram_done; fi
";

const ZSH_LOGIN: &str = "\
# Tangram Terminal: loads the user's .zlogin, then the hooks again (see .zshenv here).
__tangram_user
REPLY=
__tangram_file .zlogin && source \"$REPLY\"
__tangram_hooks
__tangram_path
__tangram_done
";

/// `path` quoted for bash and zsh (single quotes; a quote inside becomes `'\''`).
fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', r"'\''"))
}

/// The bash start file inside `dir`.
pub(super) fn bash_rc_file(dir: &Path) -> std::path::PathBuf {
    dir.join("bash").join("tangram.bashrc")
}

/// The folder zsh gets as `ZDOTDIR` inside `dir`.
pub(super) fn zsh_dir(dir: &Path) -> std::path::PathBuf {
    dir.join("zsh")
}

/// The contents of all files: `(path below dir, text)`; `cli` is the folder with `tt`.
fn files(cli: &Path) -> [(&'static str, String); 5] {
    let cli = quote(cli);
    let with = |s: &str| s.replace("@CLI@", &cli);
    [
        ("bash/tangram.bashrc", with(BASH_RC)),
        ("zsh/.zshenv", with(ZSH_ENV)),
        ("zsh/.zprofile", ZSH_PROFILE.to_owned()),
        ("zsh/.zshrc", ZSH_RC.to_owned()),
        ("zsh/.zlogin", ZSH_LOGIN.to_owned()),
    ]
}

/// Writes the start files of bash and zsh into `dir` (unchanged ones are left alone).
pub(super) fn write_files(dir: &Path, cli: &Path) -> std::io::Result<()> {
    for (name, text) in files(cli) {
        let file = dir.join(name);
        let (Some(parent), Some(base)) = (file.parent(), file.file_name()) else {
            continue;
        };
        super::write_if_changed(parent, &base.to_string_lossy(), &text, false)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_unix_text_with_the_cli_folder_quoted() {
        let cli = Path::new("/home/a b/it's/cli");
        for (name, text) in files(cli) {
            assert!(!text.contains('\r'), "{name}");
            assert!(!text.contains("@CLI@"), "{name}");
            assert!(text.ends_with('\n'), "{name}");
        }
        let [bash, env, ..] = files(cli);
        assert!(bash.1.contains(r"*:'/home/a b/it'\''s/cli':*) ;;"));
        assert!(env.1.contains(r"local d='/home/a b/it'\''s/cli'"));
    }

    #[test]
    fn bash_reads_the_user_files_before_the_hooks() {
        let rc = BASH_RC;
        let login = rc.find(". ~/.bash_profile").unwrap();
        let bashrc = rc.find(". ~/.bashrc").unwrap();
        let hooks = rc.find("PROMPT_COMMAND=").unwrap();
        assert!(rc.find(". /etc/profile").unwrap() < login);
        assert!(login < rc.find(". ~/.bash_login").unwrap());
        assert!(rc.find(". ~/.bash_login").unwrap() < rc.find(". ~/.profile").unwrap());
        assert!(login < hooks && bashrc < hooks);
        // Ours first; the old value (text or list) follows.
        assert!(
            rc.contains(r#"PROMPT_COMMAND="__tangram_prompt${PROMPT_COMMAND:+; $PROMPT_COMMAND}""#)
        );
        assert!(rc.contains(r#"PROMPT_COMMAND=(__tangram_prompt "${PROMPT_COMMAND[@]}")"#));
        // The marks: D;<exit> and A in the prompt, C once through PS0.
        assert!(rc.contains(r"\e]133;D;%s\e\\\e]133;A\e\\"));
        assert!(rc.contains(r#"PS0="${PS0-}"$'\e]133;C\a'"#));
        // The variables of the program do not reach the user's files or child processes.
        assert!(
            rc.find("unset TANGRAM_SHELL_LOGIN TANGRAM_SHELL_MARKS")
                .unwrap()
                < rc.find(". /etc/profile").unwrap()
        );
    }

    #[test]
    fn zsh_files_load_the_users_file_of_the_same_name() {
        for (file, text) in [
            (".zshenv", ZSH_ENV),
            (".zprofile", ZSH_PROFILE),
            (".zshrc", ZSH_RC),
            (".zlogin", ZSH_LOGIN),
        ] {
            let user = text.find("__tangram_user\n").unwrap();
            let load = text
                .find(&format!("__tangram_file {file} && source \"$REPLY\""))
                .unwrap();
            assert!(user < load, "{file}");
        }
        // Hooks after the user's .zshrc and .zlogin, in front of the existing ones.
        assert!(ZSH_RC.find("source").unwrap() < ZSH_RC.find("__tangram_hooks").unwrap());
        assert!(ZSH_ENV.contains("precmd_functions=(__tangram_precmd_marks $precmd_functions)"));
        assert!(ZSH_ENV.contains("preexec_functions=(__tangram_preexec $preexec_functions)"));
        // The last file leaves ZDOTDIR to the user.
        assert!(!ZSH_LOGIN.contains("__tangram_ours"));
    }

    use crate::CommandSpec;
    use crate::shell_integration::apply;
    use std::ffi::OsString;

    fn env_of(s: &CommandSpec, key: &str) -> Option<String> {
        s.env
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.to_string_lossy().into_owned())
    }

    #[test]
    fn interactive_bash_starts_with_the_rc_file() {
        let dir = Path::new("/state/shell");
        let none = |_: &str| None;
        let mut s = CommandSpec::new("/bin/bash").arg("-l");
        apply(&mut s, &none, true, Some(dir));
        assert_eq!(
            s.args,
            ["--rcfile", "/state/shell/bash/tangram.bashrc", "-i"]
        );
        assert_eq!(env_of(&s, "TANGRAM_SHELL_LOGIN").as_deref(), Some("1"));
        assert_eq!(env_of(&s, "TANGRAM_SHELL_MARKS").as_deref(), Some("1"));
        assert_eq!(env_of(&s, "PROMPT_COMMAND"), None);

        let mut s = CommandSpec::new("bash");
        apply(&mut s, &none, false, Some(dir));
        assert_eq!(env_of(&s, "TANGRAM_SHELL_LOGIN").as_deref(), Some("0"));
        assert_eq!(env_of(&s, "TANGRAM_SHELL_MARKS").as_deref(), Some("0"));

        // A command or skipped start files: the variable as before, the arguments unchanged.
        let mut s = CommandSpec::new("/bin/bash").arg("--norc");
        apply(&mut s, &none, true, Some(dir));
        assert_eq!(s.args, ["--norc"]);
        assert!(env_of(&s, "PROMPT_COMMAND").is_some());
        assert_eq!(env_of(&s, "TANGRAM_SHELL_LOGIN"), None);
    }

    #[test]
    fn interactive_zsh_gets_the_zdotdir() {
        let dir = Path::new("/state/shell");
        let mut s = CommandSpec::new("/usr/bin/zsh").arg("-l");
        apply(&mut s, &|_| None, true, Some(dir));
        assert_eq!(s.args, ["-l"]);
        assert_eq!(env_of(&s, "ZDOTDIR").as_deref(), Some("/state/shell/zsh"));
        assert_eq!(env_of(&s, "TANGRAM_ZSH_ZDOTDIR"), None);
        assert_eq!(env_of(&s, "TANGRAM_SHELL_MARKS").as_deref(), Some("1"));

        // The user's ZDOTDIR (inherited or from the profile) is passed on.
        let mut s = CommandSpec::new("zsh");
        let inherited = |k: &str| (k == "ZDOTDIR").then(|| OsString::from("/home/u/.config/zsh"));
        apply(&mut s, &inherited, false, Some(dir));
        assert_eq!(env_of(&s, "ZDOTDIR").as_deref(), Some("/state/shell/zsh"));
        assert_eq!(
            env_of(&s, "TANGRAM_ZSH_ZDOTDIR").as_deref(),
            Some("/home/u/.config/zsh")
        );
        // Our own folder is never taken for the user's.
        let mut s = CommandSpec::new("zsh");
        let ours = |k: &str| (k == "ZDOTDIR").then(|| OsString::from("/state/shell/zsh"));
        apply(&mut s, &ours, false, Some(dir));
        assert_eq!(env_of(&s, "TANGRAM_ZSH_ZDOTDIR"), None);

        // zsh running a command, and zsh without the files: unchanged.
        let mut s = CommandSpec::new("zsh").arg("-c").arg("ls");
        let before = s.clone();
        apply(&mut s, &|_| None, true, Some(dir));
        assert_eq!(s, before);
        let mut s = CommandSpec::new("zsh").arg("-l");
        let before = s.clone();
        apply(&mut s, &|_| None, true, None);
        assert_eq!(s, before);
    }

    /// Real bash and zsh in a pseudo-terminal with the start files and a home folder of their
    /// own: the user's hooks stay, the folder is reported, `tt` is found, commands are marked.
    mod real {
        use super::*;
        use crate::{Key, Modifiers, PromptState, TermEvent, TermOptions, TermSize, Terminal};
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        const TIMEOUT: Duration = Duration::from_secs(30);

        struct Shell {
            term: Terminal,
            home: std::path::PathBuf,
            _dir: tangram_testutil::TestDir,
        }

        fn has(program: &str) -> bool {
            Path::new(program).is_file()
        }

        /// Starts `program args` with the integration; `files` are written into the new home
        /// folder first (`(relative path, text)`).
        fn start(program: &str, args: &[&str], files: &[(&str, &str)], marks: bool) -> Shell {
            let dir = tangram_testutil::TestDir::new(&format!(
                "shellrc-{}",
                Path::new(program).file_name().unwrap().to_string_lossy()
            ));
            let home = dir.join("home");
            std::fs::create_dir_all(home.join("a b%41")).unwrap();
            for (name, text) in files {
                let f = home.join(name);
                std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                std::fs::write(f, text).unwrap();
            }
            // `tt` calls a stand-in for the program that prints its arguments.
            let exe = dir.join("fake-tangram");
            crate::shell_integration::write_if_changed(
                &dir,
                "fake-tangram",
                "#!/bin/sh\necho \"fake-tangram:$*\"\n",
                true,
            )
            .unwrap();
            let cli = dir.join("cli");
            crate::shell_integration::write_if_changed(
                &cli,
                "tt",
                crate::shell_integration::TT_SH,
                true,
            )
            .unwrap();
            let shell_files = dir.join("shell");
            write_files(&shell_files, &cli).unwrap();

            let mut spec = CommandSpec::new(program);
            spec.args = args.iter().map(Into::into).collect();
            spec.cwd = Some(home.clone());
            spec.env.push(("HOME".into(), home.clone().into()));
            spec.env.push(("TERM".into(), "xterm-256color".into()));
            let inherited = |k: &str| (k == "PATH").then(|| OsString::from("/usr/bin:/bin"));
            apply(&mut spec, &inherited, marks, Some(&shell_files));
            crate::shell_integration::add_cli(&mut spec, &exe, Some(&cli), &inherited);
            let term = Terminal::spawn(
                spec,
                TermSize::new(30, 120),
                TermOptions::default(),
                Arc::new(|| {}),
            )
            .unwrap();
            Shell {
                term,
                home,
                _dir: dir,
            }
        }

        impl Shell {
            fn wait_cwd(&self, want: &Path) {
                let deadline = Instant::now() + TIMEOUT;
                let mut seen = Vec::new();
                loop {
                    for ev in self.term.drain_events() {
                        if let TermEvent::Cwd(d) = ev {
                            seen.push(d);
                        }
                    }
                    if seen.iter().any(|d| Path::new(d) == want) {
                        return;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "no OSC 7 for {}; seen {seen:?}; screen:\n{}",
                        want.display(),
                        self.term.export_text(200)
                    );
                    std::thread::sleep(Duration::from_millis(30));
                }
            }

            fn run(&self, line: &str) {
                self.term.send_text(line, false);
                self.term.send_key(Key::Enter, Modifiers::NONE);
            }

            fn wait_text(&self, want: &str) {
                let deadline = Instant::now() + TIMEOUT;
                loop {
                    let text = self.term.export_text(200);
                    if text.contains(want) {
                        return;
                    }
                    assert!(Instant::now() < deadline, "no {want:?}; screen:\n{text}");
                    std::thread::sleep(Duration::from_millis(30));
                }
            }

            fn wait_state(&self, want: PromptState) {
                let deadline = Instant::now() + TIMEOUT;
                while self.term.prompt_state() != want {
                    assert!(
                        Instant::now() < deadline,
                        "state {:?}, wanted {want:?}; screen:\n{}",
                        self.term.prompt_state(),
                        self.term.export_text(200)
                    );
                    std::thread::sleep(Duration::from_millis(30));
                }
            }

            /// The common checks: folder after `cd`, `tt`, the user's hook and `$?`, marks.
            fn check(&self) {
                self.wait_cwd(&self.home);
                self.run("cd 'a b%41'");
                self.wait_cwd(&self.home.join("a b%41"));
                self.run("tt view x");
                self.wait_text("fake-tangram:--tt view x");
                // The user's hook ran and saw the status of `false`; the prompt too.
                self.run("false");
                self.wait_text("rc1>");
                self.run("echo \"hook=$__user_rc\"");
                self.wait_text("hook=1");
                // The echo itself is still `Running` here: wait for its prompt, or `Running` below would be
                // satisfied by the echo and Ctrl+C would go out before `read` runs.
                self.wait_state(PromptState::Idle);
                // A running built-in command is marked, Ctrl+C ends it.
                self.run("read -t 300");
                self.wait_state(PromptState::Running);
                self.term.send_text("\u{3}", false);
                self.wait_state(PromptState::Idle);
                let text = self.term.export_text(200);
                assert!(
                    !text.contains("]133") && !text.contains("file://"),
                    "{text}"
                );
                // No error of the start files (it would name our functions or variables).
                assert!(!text.contains("tangram_"), "{text}");
            }
        }

        /// A `.bashrc` that replaces `PROMPT_COMMAND` and the prompt.
        const BASHRC: &str = "PROMPT_COMMAND='__user_hook'\n\
            __user_hook() { __user_rc=$?; }\n\
            PS1='rc$?> '\n";

        #[test]
        fn bash_keeps_the_users_prompt_command() {
            if !has("/bin/bash") {
                eprintln!("bash not installed, skipped");
                return;
            }
            let sh = start("/bin/bash", &[], &[(".bashrc", BASHRC)], true);
            sh.check();
        }

        #[test]
        fn bash_as_login_shell_reads_the_profile_and_finds_tt_after_a_new_path() {
            if !has("/bin/bash") {
                eprintln!("bash not installed, skipped");
                return;
            }
            // Debian's /etc/profile replaces PATH the same way.
            let profile = format!("PATH=/usr/bin:/bin\n{BASHRC}__user_login=yes\n");
            let sh = start(
                "/bin/bash",
                &["-l"],
                &[
                    (".bash_profile", &profile),
                    (".bashrc", "__user_login=no\n"),
                ],
                true,
            );
            sh.check();
            sh.run("echo \"login=$__user_login\"");
            sh.wait_text("login=yes");
        }

        #[test]
        fn bash_list_prompt_command_keeps_every_entry() {
            if !has("/bin/bash") {
                eprintln!("bash not installed, skipped");
                return;
            }
            // With `set -u`: the start file and the hooks use no unset variable.
            let rc = "set -u\nPROMPT_COMMAND=(__user_hook '__user_two=2')\n\
                __user_hook() { __user_rc=$?; }\nPS1='rc$?> '\n";
            let sh = start("/bin/bash", &[], &[(".bashrc", rc)], true);
            sh.check();
            sh.run("echo \"two=$__user_two\"");
            sh.wait_text("two=2");
        }

        /// zsh: ZDOTDIR set in the user's .zshenv, a precmd function and a hook in the list.
        fn zsh_files(login: bool) -> Vec<(&'static str, &'static str)> {
            let mut v = vec![
                (".zshenv", "ZDOTDIR=$HOME/zdot\n"),
                (
                    "zdot/.zshrc",
                    "setopt ksh_arrays sh_word_split no_unset\n\
                     precmd() { __user_fn=1 }\n\
                     __user_hook() { __user_rc=$? }\n\
                     precmd_functions+=(__user_hook)\n\
                     PS1='rc%?> '\n\
                     PATH=/usr/bin:/bin\n",
                ),
            ];
            if login {
                v.push(("zdot/.zprofile", "__user_profile=yes\n"));
                v.push(("zdot/.zlogin", "__user_zlogin=yes\n"));
            }
            v
        }

        fn zsh_common(sh: &Shell) {
            sh.check();
            sh.run("echo \"fn=$__user_fn zd=$ZDOTDIR\"");
            sh.wait_text(&format!("fn=1 zd={}/zdot", sh.home.display()));
        }

        #[test]
        fn zsh_keeps_the_users_hooks_and_zdotdir() {
            if !has("/usr/bin/zsh") {
                eprintln!("zsh not installed, skipped");
                return;
            }
            let sh = start("/usr/bin/zsh", &[], &zsh_files(false), true);
            zsh_common(&sh);
        }

        #[test]
        fn zsh_as_login_shell_reads_every_user_file() {
            if !has("/usr/bin/zsh") {
                eprintln!("zsh not installed, skipped");
                return;
            }
            let sh = start("/usr/bin/zsh", &["-l"], &zsh_files(true), true);
            zsh_common(&sh);
            sh.run("echo \"p=$__user_profile l=$__user_zlogin\"");
            sh.wait_text("p=yes l=yes");
        }

        #[test]
        fn zsh_without_marks_reports_only_the_folder() {
            if !has("/usr/bin/zsh") {
                eprintln!("zsh not installed, skipped");
                return;
            }
            let sh = start("/usr/bin/zsh", &[], &zsh_files(false), false);
            sh.wait_cwd(&sh.home);
            sh.run("read -t 300");
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(sh.term.prompt_state(), PromptState::Unknown);
            sh.term.send_text("\u{3}", false);
        }
    }
}
