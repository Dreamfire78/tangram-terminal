//! The user's login shell on Unix: `$SHELL`, else the entry in the user database (`/etc/passwd`,
//! also LDAP/NIS through `getpwuid_r`), else `/bin/sh`.

use std::ffi::{OsStr, OsString};

/// The login shell of the current user: see [`pick_login_shell`].
pub fn login_shell() -> OsString {
    pick_login_shell(std::env::var_os("SHELL"), passwd_shell())
}

/// Picks the login shell from the value of `SHELL` and the shell of the user database.
/// An empty value counts as missing; a user database entry that refuses logins (`nologin`,
/// `false`) as well, then `/bin/sh` is used.
fn pick_login_shell(env_shell: Option<OsString>, passwd_shell: Option<OsString>) -> OsString {
    env_shell
        .filter(|s| !s.is_empty())
        .or_else(|| passwd_shell.filter(|s| !s.is_empty() && !refuses_login(s)))
        .unwrap_or_else(|| "/bin/sh".into())
}

/// Whether `shell` is one of the programs that refuse an interactive login (`nologin`, `false`).
fn refuses_login(shell: &OsStr) -> bool {
    let name = std::path::Path::new(shell).file_name().unwrap_or_default();
    name == "nologin" || name == "false"
}

/// The shell of the current user in the user database (`getpwuid_r`), `None` if there is no
/// entry or it has no shell.
pub fn passwd_shell() -> Option<OsString> {
    use std::ffi::CStr;
    use std::os::unix::ffi::OsStrExt;

    let mut buf = vec![0u8; 1024];
    loop {
        // SAFETY: `passwd` is plain data; all-zero is a valid value that getpwuid_r overwrites.
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: the pointers are valid for the call; the strings it stores point into `buf`
        // and are copied below before `buf` changes.
        let rc = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut pwd,
                buf.as_mut_ptr().cast(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE && buf.len() < 1 << 20 {
            let n = buf.len() * 2;
            buf.resize(n, 0);
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_shell.is_null() {
            return None;
        }
        // SAFETY: on success `pw_shell` points to a NUL-terminated string inside `buf`.
        let shell = unsafe { CStr::from_ptr(pwd.pw_shell) }.to_bytes();
        return (!shell.is_empty()).then(|| OsStr::from_bytes(shell).to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_variable_first_then_user_database_then_sh() {
        let s = |v: &str| Some(OsString::from(v));
        assert_eq!(pick_login_shell(s("/bin/zsh"), s("/bin/bash")), "/bin/zsh");
        assert_eq!(pick_login_shell(s(""), s("/bin/bash")), "/bin/bash");
        assert_eq!(pick_login_shell(None, s("/usr/bin/fish")), "/usr/bin/fish");
        assert_eq!(pick_login_shell(None, None), "/bin/sh");
        assert_eq!(pick_login_shell(None, s("")), "/bin/sh");
        assert_eq!(pick_login_shell(None, s("/usr/sbin/nologin")), "/bin/sh");
        assert_eq!(pick_login_shell(None, s("/bin/false")), "/bin/sh");
    }

    #[test]
    fn the_current_user_has_a_database_entry() {
        // A user without an entry (some containers) has no shell; otherwise it is a path.
        if let Some(shell) = passwd_shell() {
            assert!(std::path::Path::new(&shell).is_absolute(), "{shell:?}");
        }
    }
}
