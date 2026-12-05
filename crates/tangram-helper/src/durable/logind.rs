//! Does logind end the user's processes at logout (`KillUserProcesses=yes`)? Then a durable session dies with the
//! SSH login that started its daemon (tmux has the same problem). The helper only detects and reports it
//! (`WELCOME.session_warning`); it never changes the server (no `enable-linger`).

/// Whether the configuration texts (in the order systemd reads them: `logind.conf`, then the drop-ins sorted by
/// name; later wins) make logind kill the processes of `user` at logout.
pub fn kills_user_processes(files: &[String], user: &str) -> bool {
    let mut kill = false;
    // systemd's default for KillExcludeUsers= is root.
    let mut exclude: Vec<String> = vec!["root".to_owned()];
    for text in files {
        let mut in_login = false;
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') || line.starts_with(';') || line.is_empty() {
                continue;
            }
            if line.starts_with('[') {
                in_login = line.eq_ignore_ascii_case("[login]");
                continue;
            }
            if !in_login {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "KillUserProcesses" => {
                    kill = matches!(
                        value.to_ascii_lowercase().as_str(),
                        "yes" | "true" | "on" | "1"
                    );
                }
                "KillExcludeUsers" => {
                    exclude = value.split_whitespace().map(str::to_owned).collect();
                }
                _ => {}
            }
        }
    }
    kill && !exclude.iter().any(|u| u == user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_overrides() {
        assert!(!kills_user_processes(&[], "u"));
        let main = "[Login]\n#KillUserProcesses=yes\n".to_owned();
        assert!(!kills_user_processes(std::slice::from_ref(&main), "u"));
        let on = "[Login]\nKillUserProcesses=yes\n".to_owned();
        assert!(kills_user_processes(std::slice::from_ref(&on), "u"));
        assert!(!kills_user_processes(std::slice::from_ref(&on), "root"));
        let off = "[Login]\nKillUserProcesses=no\n".to_owned();
        assert!(!kills_user_processes(&[on.clone(), off], "u"));
        let excl = "[Login]\nKillExcludeUsers=root u\n".to_owned();
        assert!(!kills_user_processes(&[on.clone(), excl], "u"));
        let other_section = "[Other]\nKillUserProcesses=yes\n".to_owned();
        assert!(!kills_user_processes(&[other_section], "u"));
    }
}
