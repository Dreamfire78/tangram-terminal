//! Words for what `tangram-remote` reports as structured kinds: the state of a helper, why it
//! failed, installation and removal results, short notices, and the states of a helper as another user. The
//! library's `Display` is English and for logs only; everything the user reads comes from here, so it follows the
//! language when drawn.

use tangram_i18n::{Text, t};
use tangram_ssh::{DisconnectReason, NeedsInput};

use tangram_proto::session::SessionErrorKind;
use tangram_proto::{HandshakeFault, RemoteError};
use tangram_remote::exec::ChannelEnd;
use tangram_remote::run_as::RunAsError;
use tangram_remote::script::{self, code};
use tangram_remote::{
    ForgetError, HelperFailure, HelperKey, HelperState, InstallError, NoticeKind, ProbeFault,
    RemoveError, RemoveKind, RunAsState, ScriptEnd, SessionLinkError, Unsupported, Via,
};

/// Why an SSH connection is down.
pub(crate) fn ssh_reason(r: &DisconnectReason) -> Text {
    crate::conntext::reason_text(r)
}

/// Why a shell could not be started on an SSH connection.
pub(crate) fn open_failure(f: &tangram_ssh::OpenFailure) -> Text {
    use tangram_ssh::OpenFailure as F;
    match f {
        F::NoConnection => t::term_end::open_no_connection(),
        F::ChannelRefused(r) => t::term_end::open_channel_refused(Text::data(r.as_str())),
        F::ShellRefused => t::term_end::open_shell_refused(),
        F::CommandRefused => t::term_end::open_command_refused(),
    }
}

/// What an SSH connection waits for.
pub(crate) fn ssh_needs(n: &NeedsInput) -> Text {
    crate::conntext::needs_text(n)
}

/// Text of the state of a helper ("Helper ready (starts when needed)").
pub(crate) fn helper_state(s: &HelperState) -> Text {
    match s {
        HelperState::Off => t::remote::state_off(),
        HelperState::NotConnected => t::remote::state_not_connected(),
        HelperState::Checking => t::remote::state_checking(),
        HelperState::Unsupported(u) => unsupported(u),
        HelperState::NeedsInstall { update: false } => t::remote::state_missing(),
        HelperState::NeedsInstall { update: true } => t::remote::state_missing_update(),
        HelperState::Installing => t::remote::state_installing(),
        HelperState::Idle => t::remote::state_idle(),
        HelperState::Starting => t::remote::state_starting(),
        HelperState::Ready { .. } => t::remote::state_ready(),
        HelperState::Failed(f) => failure(f),
    }
}

/// Why a remote host gets no helper.
pub(crate) fn unsupported(u: &Unsupported) -> Text {
    match u {
        Unsupported::NotLinux { os } if os.is_empty() => {
            t::remote::unsupported_not_linux(t::remote::os_unknown())
        }
        // The system name as the target reports it.
        Unsupported::NotLinux { os } => t::remote::unsupported_not_linux(Text::data(os.as_str())),
        Unsupported::UnknownArch { arch } => {
            t::remote::unsupported_unknown_arch(Text::data(arch.as_str()))
        }
        Unsupported::NotBuilt { arch } => {
            t::remote::unsupported_not_built(Text::data(arch.as_str()))
        }
    }
}

/// How a script ended, for the details of a failure.
fn script_end(e: &ScriptEnd) -> Text {
    match e {
        ScriptEnd::NoConfirmation { output } => {
            t::remote::script_no_confirmation(Text::data(output.as_str()))
        }
        ScriptEnd::Code { code, stderr } if stderr.is_empty() => t::remote::script_code(*code),
        ScriptEnd::Code { code, stderr } => {
            t::remote::script_code_stderr(*code, Text::data(stderr.as_str()))
        }
        ScriptEnd::Ended(end) => channel_end(end),
        ScriptEnd::Silent => t::remote::script_silent(),
    }
}

/// Why the helper of a connection failed.
pub(crate) fn failure(f: &HelperFailure) -> Text {
    match f {
        HelperFailure::Install { host, dir, error } => install_error(host, dir, error),
        HelperFailure::Probe { host, fault } => match fault {
            ProbeFault::NoAnswer => t::remote::failure_no_answer(Text::data(host.as_str())),
            ProbeFault::Output(o) => t::remote::failure_probe(
                Text::data(host.as_str()),
                t::remote::probe_output(Text::data(o.as_str())),
            ),
            ProbeFault::Ended(end) => {
                t::remote::failure_probe(Text::data(host.as_str()), channel_end(end))
            }
            // The end of stderr of the remote shell, shown as it is.
            ProbeFault::Stderr(m) => {
                t::remote::failure_probe(Text::data(host.as_str()), Text::data(m.as_str()))
            }
        },
        HelperFailure::CrashLoop { host } => {
            t::remote::failure_crash_loop(Text::data(host.as_str()))
        }
        HelperFailure::NoThread { detail } => {
            t::remote::failure_no_thread(Text::data(detail.as_str()))
        }
        HelperFailure::NotStarted => t::remote::failure_not_started(),
        HelperFailure::Handshake { host, fault } => {
            t::helper_proto::handshake_on_host(handshake_fault(fault), Text::data(host.as_str()))
        }
    }
}

/// Why the handshake with a started helper failed. Text of the remote host (shell messages, stderr) and English
/// details of the transport are parameters, shown as they are.
pub(crate) fn handshake_fault(f: &HandshakeFault) -> Text {
    use HandshakeFault as F;
    let d = |s: &str| Text::data(s);
    match f {
        F::Transport { detail } => t::helper_proto::hs_transport(d(detail)),
        F::Rejected {
            helper_version,
            min_version,
            max_version,
        } => t::helper_proto::hs_rejected(
            *max_version,
            *min_version,
            tangram_proto::PROTOCOL_VERSION,
            tangram_proto::MIN_PROTOCOL_VERSION,
            d(helper_version),
        ),
        F::Protocol { detail } => t::helper_proto::hs_protocol(d(detail)),
        F::Timeout { secs } => t::helper_proto::hs_timeout(*secs),
        F::NotInstalled { detail } if detail.is_empty() => t::helper_proto::hs_not_installed(),
        F::NotInstalled { detail } => t::helper_proto::hs_not_installed_detail(d(detail)),
        F::Unexpected { output } => t::helper_proto::hs_unexpected(d(output)),
        F::Exited { code, stderr } => match (code, stderr.is_empty()) {
            (None, true) => t::helper_proto::hs_exited(),
            (Some(c), true) => t::helper_proto::hs_exited_code(*c),
            (None, false) => t::helper_proto::hs_exited_stderr(d(stderr)),
            (Some(c), false) => t::helper_proto::hs_exited_code_stderr(*c, d(stderr)),
        },
    }
}

/// How a command on the remote host ended without an exit code.
pub(crate) fn channel_end(e: &ChannelEnd) -> Text {
    match e {
        // The signal's name (`TERM`), as the server reports it.
        ChannelEnd::Signal(name) => t::helper_proto::end_signal(Text::data(name.as_str())),
        ChannelEnd::Closed => t::helper_proto::end_closed(),
        ChannelEnd::Disconnected(r) => t::helper_proto::end_disconnected(ssh_reason(r)),
        ChannelEnd::OpenFailed(f) => open_failure(f),
    }
}

/// Why a request to the helper failed (a code of the helper protocol; its English detail is a parameter). An
/// error class of a newer helper arrives as `Internal`, a session error kind it adds as `Other`: both get the
/// general words.
pub(crate) fn remote_error(e: &RemoteError) -> Text {
    let d = |s: &str| Text::data(s);
    match e {
        RemoteError::Fs(e) => crate::view::dir::format::why_text(e),
        RemoteError::Sys(e) => t::helper_proto::err_sys(d(e.message.as_str())),
        RemoteError::Unsupported(w) => t::helper_proto::err_unsupported(d(w)),
        RemoteError::Cancelled => t::helper_proto::err_cancelled(),
        RemoteError::BadRequest(w) => t::helper_proto::err_bad_request(d(w)),
        RemoteError::TooLarge(w) => t::helper_proto::err_too_large(d(w)),
        RemoteError::Busy => t::helper_proto::err_busy(),
        RemoteError::Internal(w) => t::helper_proto::err_internal(d(w)),
        RemoteError::Disconnected(_) => t::helper_proto::err_disconnected(),
        RemoteError::Session(s) => match s.kind {
            SessionErrorKind::NotFound => t::helper_proto::session_not_found(),
            SessionErrorKind::AlreadyExists => t::helper_proto::session_exists(),
            SessionErrorKind::Limit => t::durable::why_create_limit(),
            SessionErrorKind::Spawn => t::durable::why_create_spawn(),
            SessionErrorKind::Unsafe => t::durable::why_create_unsafe(),
            SessionErrorKind::Daemon => t::durable::why_create_daemon(),
            SessionErrorKind::NoPrompt => t::helper_proto::session_no_prompt(),
            SessionErrorKind::OtherSwitch => t::helper_proto::session_other_switch(),
            SessionErrorKind::Unverified => t::helper_proto::session_unverified(),
            SessionErrorKind::AlreadySent => t::helper_proto::session_already_sent(),
            SessionErrorKind::OtherAsker => t::helper_proto::session_other_asker(),
            SessionErrorKind::Other => t::helper_proto::session_other(d(s.text.as_str())),
        },
    }
}

/// Why an installation failed (`host`: the machine's name, `dir`: the folder as shown).
pub(crate) fn install_error(host: &str, dir: &str, e: &InstallError) -> Text {
    let h = || Text::data(host);
    let d = || Text::data(dir);
    match e {
        InstallError::Stage { code: c, stderr } => match *c {
            code::SYMLINK => t::remote::install_symlink(d(), h()),
            code::MKDIR => t::remote::install_mkdir(d(), h()),
            code::NOT_OWN => t::remote::install_not_own(d(), h()),
            code::NO_SPACE => t::remote::install_no_space(h()),
            code::WRITE if script::is_no_space(stderr) => t::remote::install_write_no_space(h()),
            code::WRITE => t::remote::install_write(h()),
            code::CREATE => t::remote::install_create(d(), h()),
            code::SIZE => t::remote::install_size(h()),
            code::CHECKSUM => t::remote::install_checksum(h()),
            code::CHMOD => t::remote::install_chmod(h()),
            code::NOEXEC => t::remote::install_noexec(d(), h()),
            code::VERSION => t::remote::install_version(h()),
            code::RENAME => t::remote::install_rename(d(), h()),
            c => t::remote::install_code(c, h()),
        },
        InstallError::Other(end) => t::remote::install_other(h(), script_end(end)),
        InstallError::Timeout => t::remote::install_timeout(h()),
        InstallError::Deferred { .. } => t::remote::install_deferred(h()),
    }
}

/// A short message of the helper ([`HelperEvent::Notice`](tangram_remote::HelperEvent)).
pub(crate) fn notice(k: &NoticeKind) -> Text {
    match k {
        NoticeKind::Deferred { host } => t::remote::install_deferred(Text::data(host.as_str())),
        NoticeKind::Installed {
            host,
            update: true,
            auto: false,
            ..
        } => t::remote::notice_updated(Text::data(host.as_str())),
        NoticeKind::Installed {
            host,
            dir,
            update: true,
            auto: true,
        } => t::remote::notice_updated_auto(Text::data(dir.as_str()), Text::data(host.as_str())),
        NoticeKind::Installed {
            host,
            dir,
            update: false,
            ..
        } => t::remote::notice_installed(Text::data(dir.as_str()), Text::data(host.as_str())),
        NoticeKind::Failed(f) => failure(f),
        NoticeKind::PasswordNotStored { error } => {
            t::remote::notice_password_not_stored(crate::conntext::secret_error_text(error))
        }
    }
}

/// Why removing the helper failed.
pub(crate) fn remove_error(e: &RemoveError) -> Text {
    let h = || Text::data(e.host.as_str());
    match &e.kind {
        RemoveKind::NotConnected => t::remote::state_not_connected(),
        RemoveKind::Timeout => t::remote::remove_timeout(h()),
        RemoveKind::BadDir { dir } => t::remote::remove_bad_dir(Text::data(dir.as_str()), h()),
        RemoveKind::Symlink { dir } => t::remote::remove_symlink(Text::data(dir.as_str()), h()),
        RemoveKind::NotOwn { dir } => t::remote::remove_not_own(Text::data(dir.as_str()), h()),
        RemoveKind::Left { dir } => t::remote::remove_left(Text::data(dir.as_str()), h()),
        RemoveKind::Processes { pids } => {
            let list: Vec<String> = pids.iter().map(u32::to_string).collect();
            t::remote::remove_processes(h(), Text::data(list.join(", ")))
        }
        RemoveKind::Unchecked { dir } => t::remote::remove_unchecked(Text::data(dir.as_str()), h()),
        RemoveKind::Other(end) => t::remote::remove_other(h(), script_end(end)),
        RemoveKind::Busy { sessions } => t::remote::remove_busy(*sessions, h()),
        RemoveKind::SessionsUnknown => t::remote::remove_sessions_unknown(h()),
    }
}

/// Why forgetting a remembered password failed.
pub(crate) fn forget_error(e: &ForgetError) -> Text {
    match e {
        ForgetError::NoRunAs => t::remote::forget_no_run_as(),
        ForgetError::Store(e) => crate::conntext::secret_error_text(e),
    }
}

/// Why there is no link for durable sessions.
pub(crate) fn session_link_error(e: &SessionLinkError) -> Text {
    match e {
        SessionLinkError::Helper(s) => helper_state(s),
        SessionLinkError::NoSessions => t::remote::session_link_no_sessions(),
        SessionLinkError::NotStarted => t::remote::session_link_not_started(),
        SessionLinkError::Handshake(fault) => handshake_fault(fault),
    }
}

/// The text of a helper as another user ([`RunAsState`]); `key` names the host and the users.
pub(crate) fn run_as_state(state: &RunAsState, key: &HelperKey) -> Text {
    let host = Text::data(key.conn.host.as_str());
    let login = Text::data(key.conn.user.as_str());
    let (user, via) = key.run_as.as_ref().map_or_else(
        || (key.conn.user.as_str(), Via::Sudo),
        |r| (r.user.as_str(), r.via),
    );
    let user_t = || Text::data(user);
    match state {
        RunAsState::Login(h) => helper_state(h),
        RunAsState::Idle => t::remote::run_as_idle(user_t()),
        RunAsState::Authenticating => t::remote::run_as_authenticating(host, user_t()),
        RunAsState::Ready { .. } => t::remote::run_as_ready(user_t()),
        RunAsState::NeedsPassword => match via {
            Via::Sudo => t::remote::run_as_needs_sudo(host, login, user_t()),
            Via::Su => t::remote::run_as_needs_su(host, user_t()),
        },
        RunAsState::WrongPassword => t::remote::run_as_wrong_password(),
        RunAsState::StoredPasswordRejected => t::remote::run_as_stored_rejected(),
        RunAsState::Refused { asked: true, .. } => {
            t::remote::run_as_refused_asked(host, login, user_t())
        }
        RunAsState::Refused { asked: false, .. } => {
            t::remote::run_as_refused_silent(host, user_t())
        }
        RunAsState::Failed { error, details } => run_as_failed(*error, details, &host, user),
        RunAsState::Handshake(fault) => {
            t::helper_proto::handshake_on_host(handshake_fault(fault), host)
        }
    }
}

fn run_as_failed(error: RunAsError, details: &str, host: &Text, user: &str) -> Text {
    let user_t = || Text::data(user);
    match error {
        RunAsError::NoHelper => t::remote::state_missing(),
        RunAsError::NoTool => t::remote::run_as_no_tool(host.clone()),
        RunAsError::NoSuchUser => t::remote::run_as_no_such_user(host.clone(), user_t()),
        RunAsError::NoExecDir => t::remote::run_as_no_exec_dir(host.clone(), user_t()),
        RunAsError::SuWithoutPrompt => t::remote::run_as_su_without_prompt(host.clone()),
        RunAsError::Timeout => t::remote::run_as_timeout(),
        RunAsError::InvalidRequest => t::remote::run_as_invalid_request(user_t()),
        RunAsError::ChannelLost => t::remote::run_as_channel_lost(),
        RunAsError::WrongUser | RunAsError::Unexpected => t::remote::run_as_unexpected(),
        RunAsError::CrashLoop => t::helper_proto::run_as_crash_loop(host.clone(), user_t()),
        // The end of stderr of the failed start (C locale), shown as it is.
        RunAsError::Failed if !details.is_empty() => Text::data(details),
        _ => t::remote::run_as_failed(user_t()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang::{De, En};

    fn en(t: Text) -> String {
        t.resolve_in(En)
    }

    fn de(t: Text) -> String {
        t.resolve_in(De)
    }

    fn key(run_as: Option<(&str, Via)>) -> HelperKey {
        let conn = tangram_ssh::ConnectionKey {
            name: "web".into(),
            host: "web".into(),
            port: 22,
            user: "pat".into(),
        };
        match run_as {
            None => HelperKey::login(conn),
            Some((u, v)) => HelperKey::as_user(conn, tangram_remote::RunAs::new(u, v)),
        }
    }

    #[test]
    fn helper_states_have_both_languages() {
        let s = HelperState::NeedsInstall { update: false };
        assert!(en(helper_state(&s)).contains("not installed"));
        assert!(de(helper_state(&s)).contains("nicht installiert"));
        let s = HelperState::Unsupported(Unsupported::NotLinux {
            os: "Darwin".into(),
        });
        assert!(en(helper_state(&s)).contains("Linux only (remote host: Darwin)"));
        assert!(de(helper_state(&s)).contains("nur für Linux (entfernter Rechner: Darwin)"));
        let s = HelperState::Unsupported(Unsupported::NotLinux { os: String::new() });
        assert!(en(helper_state(&s)).contains("unknown"));
        assert!(de(helper_state(&s)).contains("unbekannt"));
    }

    #[test]
    fn install_errors_are_worded_per_stage() {
        let stage = |c, stderr: &str| InstallError::Stage {
            code: c,
            stderr: stderr.into(),
        };
        let e = stage(code::CHECKSUM, "");
        assert!(de(install_error("web", "~/.tangram", &e)).contains("Prüfsumme"));
        assert!(en(install_error("web", "~/.tangram", &e)).contains("checksum"));
        let e = stage(code::WRITE, "write error: No space left on device");
        assert!(de(install_error("web", "~/.tangram", &e)).contains("nicht genug Platz"));
        assert!(en(install_error("web", "~/.tangram", &e)).contains("not enough space"));
        let e = stage(code::NOEXEC, "");
        assert!(de(install_error("web", "~/.tangram", &e)).contains("noexec"));
        assert!(en(install_error("web", "~/.tangram", &e)).contains("noexec"));
        let e = InstallError::Other(ScriptEnd::Code {
            code: 1,
            stderr: "sh: boom".into(),
        });
        assert!(de(install_error("web", "~/.tangram", &e)).contains("Code 1: sh: boom"));
        assert!(en(install_error("web", "~/.tangram", &e)).contains("code 1: sh: boom"));
        // Every stage has its own text (never the generic "code N").
        for c in code::SYMLINK..=code::RENAME {
            let e = stage(c, "");
            let text = en(install_error("web", "~/.tangram", &e));
            assert!(!text.contains("(code"), "{c}: {text}");
            assert!(
                !de(install_error("web", "~/.tangram", &e)).contains("(Code"),
                "{c}"
            );
        }
    }

    #[test]
    fn removal_errors_are_worded() {
        let e = RemoveError {
            host: "web".into(),
            kind: RemoveKind::Symlink {
                dir: "~/.tangram".into(),
            },
        };
        assert!(de(remove_error(&e)).contains("symbolischer Link"));
        assert!(en(remove_error(&e)).contains("symbolic link"));
        // Names what still runs.
        let e = RemoveError {
            host: "web".into(),
            kind: RemoveKind::Processes {
                pids: vec![12, 345],
            },
        };
        assert!(de(remove_error(&e)).contains("12, 345"));
        assert!(en(remove_error(&e)).contains("12, 345"));
    }

    #[test]
    fn run_as_states_name_users_and_host() {
        let k = key(Some(("root", Via::Sudo)));
        let s = RunAsState::NeedsPassword;
        assert_eq!(
            en(run_as_state(&s, &k)),
            "Password needed: sudo needs the password of pat to work as root on web."
        );
        assert!(de(run_as_state(&s, &k)).starts_with("Passwort nötig: sudo braucht"));
        let k = key(Some(("root", Via::Su)));
        assert!(en(run_as_state(&s, &k)).contains("su needs the password of root on web"));
        let f = RunAsState::Failed {
            error: RunAsError::NoSuchUser,
            details: String::new(),
        };
        assert_eq!(
            de(run_as_state(&f, &k)),
            "Den Benutzer root gibt es auf web nicht."
        );
        // Details of a failed start (stderr) are shown as they are; a failed handshake names the host.
        let f = RunAsState::Failed {
            error: RunAsError::Failed,
            details: "su: boom".into(),
        };
        assert_eq!(en(run_as_state(&f, &k)), "su: boom");
        let f = RunAsState::Failed {
            error: RunAsError::Failed,
            details: String::new(),
        };
        assert_eq!(en(run_as_state(&f, &k)), "The switch to root failed.");
    }

    #[test]
    fn handshake_faults_are_worded_with_the_remote_text_as_data() {
        let f = HandshakeFault::Exited {
            code: Some(3),
            stderr: "x".into(),
        };
        assert_eq!(
            de(handshake_fault(&f)),
            "Der Helfer hat sich ohne Antwort beendet (Code 3): x"
        );
        assert_eq!(
            en(handshake_fault(&f)),
            "The helper ended without answering (code 3): x"
        );
        let f = HandshakeFault::Rejected {
            helper_version: "0.9".into(),
            min_version: 7,
            max_version: 8,
        };
        let need = format!(
            "{}–{}",
            tangram_proto::MIN_PROTOCOL_VERSION,
            tangram_proto::PROTOCOL_VERSION
        );
        assert_eq!(
            en(handshake_fault(&f)),
            format!("The helper 0.9 does not fit this program (protocol 7–8, needed {need})")
        );
        let f = HandshakeFault::Unexpected {
            output: "bash: tangram-helper: command not found".into(),
        };
        assert_eq!(
            de(handshake_fault(&f)),
            "Unerwartete Antwort statt des Helfers: „bash: tangram-helper: command not found“"
        );
        let failed = HelperFailure::Handshake {
            host: "web".into(),
            fault: HandshakeFault::Timeout { secs: 10 },
        };
        assert_eq!(
            en(failure(&failed)),
            "web: The helper does not answer (no answer within 10 s)."
        );
        assert!(de(failure(&failed)).starts_with("web: Der Helfer antwortet nicht"));
        let e = SessionLinkError::Handshake(HandshakeFault::NotInstalled {
            detail: String::new(),
        });
        assert_eq!(
            de(session_link_error(&e)),
            "Der Helfer ist auf dem entfernten Rechner nicht installiert"
        );
        // The handshake of a helper as another user names the host as well.
        let k = key(Some(("root", Via::Sudo)));
        let s = RunAsState::Handshake(HandshakeFault::Protocol {
            detail: "bad tag".into(),
        });
        assert_eq!(
            en(run_as_state(&s, &k)),
            "web: Protocol error of the helper (bad tag)."
        );
        let s = RunAsState::Failed {
            error: RunAsError::CrashLoop,
            details: String::new(),
        };
        assert_eq!(
            de(run_as_state(&s, &k)),
            "Der Helfer als root auf web hat sich mehrmals hintereinander beendet."
        );
    }

    #[test]
    fn channel_ends_and_remote_errors_are_worded_by_code() {
        let e = InstallError::Other(ScriptEnd::Ended(ChannelEnd::Signal("TERM".into())));
        assert!(de(install_error("web", "~/.tangram", &e)).contains("durch Signal TERM beendet"));
        assert!(en(install_error("web", "~/.tangram", &e)).contains("ended by signal TERM"));
        let f = HelperFailure::Probe {
            host: "web".into(),
            fault: ProbeFault::Ended(ChannelEnd::Closed),
        };
        assert!(
            de(failure(&f)).contains("ohne Exit-Status beendet"),
            "{}",
            de(failure(&f))
        );
        let e = ChannelEnd::OpenFailed(tangram_ssh::OpenFailure::CommandRefused);
        assert_eq!(
            en(channel_end(&e)),
            "the server refused to start the command"
        );

        let busy = RemoteError::Busy;
        assert!(de(remote_error(&busy)).contains("ausgelastet"));
        assert!(en(remote_error(&busy)).contains("busy"));
        // The helper's English detail is a parameter; the sentence is in the language of the program.
        let e = RemoteError::Internal("unknown error class 42".into());
        assert_eq!(
            de(remote_error(&e)),
            "Fehler im Helfer (unknown error class 42)"
        );
        let session =
            |kind| RemoteError::Session(tangram_proto::session::SessionError::new(kind, "detail"));
        assert_eq!(
            en(remote_error(&session(SessionErrorKind::NotFound))),
            "The session no longer exists on the remote host"
        );
        // A kind of a newer helper reads as `Other`: the general words with the detail.
        assert_eq!(
            de(remote_error(&session(SessionErrorKind::Other))),
            "Der Sitzungsdienst auf dem entfernten Rechner meldet einen Fehler (detail)"
        );
        let fs = RemoteError::Fs(tangram_fs::FsError::new(
            tangram_fs::ErrorKind::PermissionDenied,
            "/x",
            "",
        ));
        assert!(!de(remote_error(&fs)).is_empty());
        for e in [
            RemoteError::Cancelled,
            RemoteError::Disconnected("eof".into()),
            RemoteError::Unsupported("x".into()),
            RemoteError::BadRequest("x".into()),
            RemoteError::TooLarge("x".into()),
        ] {
            let p = remote_error(&e).resolve_in(tangram_i18n::Lang::Pseudo);
            assert!(p.starts_with("[[") && p.ends_with("]]"), "{p}");
        }
    }

    #[test]
    fn notices_are_worded() {
        let k = NoticeKind::Installed {
            host: "web".into(),
            dir: "~/.tangram".into(),
            update: true,
            auto: true,
        };
        assert!(de(notice(&k)).contains("automatisch aktualisiert"));
        assert!(en(notice(&k)).contains("updated automatically"));
        let k = NoticeKind::Deferred { host: "web".into() };
        assert!(de(notice(&k)).contains("bis zu ihrem Ende"));
        assert_eq!(
            en(session_link_error(&SessionLinkError::NoSessions)),
            "The helper on the remote host offers no durable sessions."
        );
    }
}
