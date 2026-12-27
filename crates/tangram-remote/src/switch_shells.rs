//! What `tt sudo` / `tt su` left on the target, for removing the helper ([`crate::script::remove_command`]).
//!
//! The shells of other users cannot be signalled by the login user. They end by themselves once our `tt sudo` / `tt su`
//! processes are gone, so the removal only has to find them **before** it ends those, wait for them, and say what
//! stayed. Their folders (`tangram-tts.*`) belong to the other user and are removed by their helper; only the folders
//! with the copy of the helper (`tangram-tt.*`) belong to the login user.

use tangram_proto::switch::{BRIDGE_SOCKET, FOLDERS, SHELL_PREFIX, is_bridge_socket};

/// Name prefix of the folder with the copy of the helper that `tt sudo` / `tt su` makes (login user).
const COPY_PREFIX: &str = "tangram-tt.";

/// Prefix of the lines about shells of other users.
const SWITCH: &str = "TANGRAM-SWITCH";

/// The shells of other users that `tt sudo` / `tt su` of this program started, as far as they were found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwitchShells {
    /// One `tt-shell` process per shell.
    pub shells: Vec<u32>,
    /// Further processes of those (`tt-shell` watching `tt`), also to wait for.
    pub others: Vec<u32>,
    /// Their folders, as far as seen on command lines.
    pub folders: Vec<String>,
}

impl SwitchShells {
    /// Reads the lines of [`report`]; anything else is ignored.
    pub(crate) fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some(rest) = line.trim().strip_prefix(SWITCH) else {
                continue;
            };
            match rest.trim().split_once(' ') {
                Some(("shell", p)) => s.shells.extend(p.parse::<u32>()),
                Some(("other", p)) => s.others.extend(p.parse::<u32>()),
                Some(("folder", f)) if is_shell_folder(f) => s.folders.push(f.to_owned()),
                _ => {}
            }
        }
        s
    }
}

/// Whether `path` is a folder of `tt-shell`; also what may stand in a script.
fn is_shell_folder(path: &str) -> bool {
    is_bridge_socket(&format!("{path}/{BRIDGE_SOCKET}"))
}

/// Statements (after `$R`, `$u` and `helpers` of the removal script) that set `$T` (all `tt-shell` processes),
/// `$M` (one per shell) and `$F` (their folders), starting from `known`, and define `scan`, which adds what runs now.
///
/// A `tt-shell` counts if its login user is us and its `tt sudo` / `tt su` is one of our helpers, or runs below one,
/// or is gone (it is ending then). So the shells of another installation on the same account stay.
pub(crate) fn functions(known: &SwitchShells) -> Vec<String> {
    let list = |v: &[u32]| v.iter().map(|p| format!(" {p}")).collect::<String>();
    let folders: String = known
        .folders
        .iter()
        .filter(|f| is_shell_folder(f))
        .map(|f| format!(" {f}"))
        .collect();
    let patterns = FOLDERS.map(|b| format!("{b}/{SHELL_PREFIX}*")).join("|");
    vec![
        format!(
            "T=\"{} \"; M=\"{} \"; F=\"{folders} \"",
            list(&known.shells) + &list(&known.others),
            list(&known.shells)
        ),
        "argv() { tr \"\\000\" \" \" < \"$R/$1/cmdline\" 2>/dev/null; }".into(),
        "ppid() { sed -n \"s/^PPid:[^0-9]*\\([0-9]*\\).*/\\1/p\" \"$R/$1/status\" 2>/dev/null; }".into(),
        // Whether process $1 is one of $2 or runs below one.
        "below() { a=$1; n=0; while [ -n \"$a\" ] && [ \"$a\" -gt 1 ] && [ $n -lt 100 ]; do \
         case \" $2 \" in *\" $a \"*) return 0;; esac; a=$(ppid \"$a\"); n=$((n+1)); done; return 1; }"
            .into(),
        "isshell() { case \"$(argv \"$1\")\" in /*\"/tangram-helper tt-shell --login-uid $u --switch-pid \"*) return 0;; \
         esac; return 1; }"
            .into(),
        // The folders named by the command line of process $1 (the bridge, the shell's start file).
        format!(
            "fold() {{ for w in $(argv \"$1\"); do case \"$w\" in {}) x=${{w##*/{SHELL_PREFIX}}}; x=${{x%%/*}}; \
             f=\"${{w%%/{SHELL_PREFIX}*}}/{SHELL_PREFIX}$x\"; case \"$F\" in *\" $f \"*) ;; *) F=\"$F$f \";; esac;; \
             esac; done; }}",
            patterns.replace('*', "*/*")
        ),
        "scan() { H=$(helpers | tr \"\\n\" \" \"); for p in $H; do fold $p; done; \
         for p in $(grep -l tt-shell \"$R\"/[0-9]*/cmdline 2>/dev/null | \
         sed -n \"s|^.*/\\([0-9][0-9]*\\)/cmdline\\$|\\1|p\"); do isshell $p || continue; \
         s=$(argv $p); s=${s##*--switch-pid }; s=${s%% *}; \
         if [ -d \"$R/$s\" ]; then below $p \"$H\" || below $s \"$H\" || continue; fi; \
         case \"$T\" in *\" $p \"*) ;; *) T=\"$T$p \";; esac; \
         q=$(ppid $p); if [ \"$(argv $q)\" = \"$(argv $p)\" ]; then :; else \
         case \"$M\" in *\" $p \"*) ;; *) M=\"$M$p \";; esac; fi; \
         for c in $(grep -l \"^PPid:[^0-9]*$p\\$\" \"$R\"/[0-9]*/status 2>/dev/null | \
         sed -n \"s|^.*/\\([0-9][0-9]*\\)/status\\$|\\1|p\"); do fold $c; done; done; }"
            .into(),
    ]
}

/// Statement that writes what [`functions`] collected, for [`SwitchShells::parse`].
pub(crate) fn report() -> String {
    format!(
        "for p in $M; do echo \"{SWITCH} shell $p\"; done; for p in $T; do case \"$M\" in *\" $p \"*) ;; \
         *) echo \"{SWITCH} other $p\";; esac; done; for f in $F; do echo \"{SWITCH} folder $f\"; done"
    )
}

/// Statements that wait (8 s) for the shells found: once our processes are gone they end by themselves. Sets `$W` to
/// those that did not.
pub(crate) fn wait() -> String {
    "i=0; while :; do W=; for p in $T; do if isshell $p; then W=\"$W $p\"; fi; done; [ -z \"$W\" ] && break; \
     [ $i -ge 40 ] && break; sleep 0.2 2>/dev/null || sleep 1; i=$((i+1)); done"
        .into()
}

/// Functions that delete the folders with the copy of the helper: `copies` removes those of ours that nobody uses (the
/// owning process holds a lock on the folder), `used` lists the others of ours.
pub(crate) fn copy_functions() -> Vec<String> {
    let all = FOLDERS.map(|b| format!("{b}/{COPY_PREFIX}*")).join(" ");
    vec![
        "unused() { command -v flock >/dev/null 2>&1 || return 0; flock -n \"$1\" true 2>/dev/null; }"
            .into(),
        format!(
            "copies() {{ for x in {all}; do if mydir \"$x\" && unused \"$x\"; then rm -rf \"$x\"; fi; done; }}"
        ),
        format!("used() {{ for x in {all}; do if mydir \"$x\"; then echo \"$x\"; fi; done; }}"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_shells_are_read_and_only_their_folders_taken() {
        let f = "/tmp/tangram-tts.0123456789abcdef";
        let s = SwitchShells::parse(&format!(
            "motd\nTANGRAM-SWITCH shell 12\nTANGRAM-SWITCH other 13\nTANGRAM-SWITCH folder {f}\n\
             TANGRAM-SWITCH folder /tmp/$(id)\nTANGRAM-SWITCH shell x\n"
        ));
        assert_eq!(
            s,
            SwitchShells {
                shells: vec![12],
                others: vec![13],
                folders: vec![f.into()],
            }
        );
        let mut bad = s;
        bad.folders.push("/tmp/a b".into());
        let script = functions(&bad).join("; ");
        assert!(script.contains(f) && !script.contains("a b"));
    }
}
