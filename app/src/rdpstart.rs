//! Restored RDP blocks connect by themselves at program start (`window.connect_on_start`).
//!
//! - **Who**: every RDP block of the restored session (all windows and tabs), marked [`Auto::Pending`] by
//!   `restore`. Loaded workspaces and tabs, blocks opened later and blocks after the end of a session never are.
//! - **When**: after the windows were drawn once (the start never waits for the network). A block that was
//!   drawn connects with its measured size; one in a hidden tab with the size its tab gives it in its window
//!   ([`body_size`]); a window that opens maximized is waited for (at most [`SETTLE`]), so that the size fits.
//! - **Without asking, exactly once**: the attempt is [`Auto::Running`] until the session is up or ended. It
//!   never opens a dialog: no stored password, an unknown or changed certificate, or the legacy encryption
//!   without an earlier "Vertrauen und speichern" stop it **before** any password leaves the client (the
//!   certificate is checked before CredSSP, `tangram-rdp/src/connect.rs`); the block then says why
//!   ([`Hold`]) and waits for a click or Enter, which connects with the usual dialogs. A failure is shown in
//!   the block; nothing is tried again.
//! - **One sign-in, one attempt**: blocks with the same sign-in ([`login_key`]) go one after the other; once the
//!   server refused that password, the others do not send it again ([`Hold::RefusedOther`]), so an account is
//!   never locked by attempts of the program.

use std::collections::BTreeSet;
use std::time::Duration;

use eframe::egui;

use tangram_i18n::{Text, t};

use crate::rdpcred::{PasswordSource, RdpCredentials};

/// How long a window that opens maximized is waited for before its hidden blocks connect anyway.
pub(crate) const SETTLE: Duration = Duration::from_secs(2);

/// The automatic connect of an RDP block at program start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Auto {
    /// Not (any more): a click, Enter or a menu entry connects (with dialogs).
    #[default]
    Off,
    /// Connects by itself as soon as the program is ready ([`TangramApp::poll_rdp_start`](crate::app::TangramApp)).
    Pending,
    /// The attempt runs with the stored password of sign-in `key` ([`login_key`]); never asks.
    Running(String),
}

/// Why a block did not connect by itself: it waits for a click or Enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// No user name or no stored password: the sign-in dialog would ask.
    NeedsLogin,
    /// The stored password of this connection was refused before (in this run).
    RefusedBefore,
    /// Another block with the same sign-in got it refused at this start.
    RefusedOther,
    /// The server certificate is not pinned.
    CertUnknown,
    /// The server certificate differs from the pinned one.
    CertChanged,
    /// The server wants the legacy encryption, which needs a confirmation.
    Legacy,
}

impl Hold {
    pub fn text(self) -> Text {
        match self {
            Self::NeedsLogin => t::rdp::start_needs_login(),
            Self::RefusedBefore => t::rdp::start_refused_before(),
            Self::RefusedOther => t::rdp::start_refused_other(),
            Self::CertUnknown => t::rdp::start_cert_unknown(),
            Self::CertChanged => t::rdp::start_cert_changed(),
            Self::Legacy => t::rdp::start_legacy(),
        }
    }
}

/// What a pending block does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Another block with the same sign-in is still logging in: try again when it is settled.
    Wait,
    /// Do not connect; show why.
    Hold(Hold),
    /// Go on (read the stored password, [`credentials_step`]).
    Go,
}

/// The sign-in of `entry` as far as repeated attempts are concerned: where its password comes from (the named
/// secret, shared by all entries that name it, or the password remembered for this connection) and the
/// account. Compared without case.
pub(crate) fn login_key(entry: &tangram_config::OwnRdp) -> String {
    let source = match entry
        .password_secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(secret) => format!("secret:{secret}"),
        None => format!("rdp:{}", entry.name.trim()),
    };
    let user = entry.user.as_deref().unwrap_or_default().trim();
    let domain = entry.domain.as_deref().unwrap_or_default().trim();
    format!("{source}\n{domain}\\{user}").to_lowercase()
}

/// Before the password is read: `refused_here` (a stored password of this connection was refused in this
/// run), `refused_keys` (sign-ins refused at this start), `in_flight` (another block of `key` is logging in).
pub(crate) fn first_step(
    key: &str,
    refused_here: Option<PasswordSource>,
    refused_keys: &BTreeSet<String>,
    in_flight: bool,
) -> Step {
    if refused_keys.contains(key) {
        Step::Hold(Hold::RefusedOther)
    } else if refused_here.is_some() {
        Step::Hold(Hold::RefusedBefore)
    } else if in_flight {
        Step::Wait
    } else {
        Step::Go
    }
}

/// With the stored credentials: only a user name and a stored password go out; otherwise the block waits
/// (the dialog would ask).
pub(crate) fn credentials_step(creds: &RdpCredentials, user: &str) -> Result<(), Hold> {
    if user.trim().is_empty() || creds.password.is_none() {
        Err(Hold::NeedsLogin)
    } else {
        Ok(())
    }
}

/// The certificate question of an unattended attempt: never asked, the attempt ends before the login.
pub(crate) fn certificate_hold(prompt: &tangram_rdp::CertificatePrompt) -> Hold {
    if prompt.previous.is_some() {
        Hold::CertChanged
    } else {
        Hold::CertUnknown
    }
}

/// The attempt of sign-in `key` ended (`refused`: the server refused the credentials): later blocks of the
/// same sign-in do not send the password again.
pub(crate) fn settle(key: &str, refused: bool, refused_keys: &mut BTreeSet<String>) {
    if refused {
        refused_keys.insert(key.to_owned());
    }
}

/// Whether a pending block of a window can connect now: the window was drawn (`area`, its block area in
/// points, is known) and, if it opens maximized, is maximized; after [`SETTLE`] in any case.
pub(crate) fn window_ready(
    drawn: bool,
    opens_maximized: bool,
    maximized: bool,
    since_start: Duration,
) -> bool {
    (drawn && (!opens_maximized || maximized)) || since_start >= SETTLE
}

/// Desktop size of a block occupying `rect` (points, header included) at `ppp` physical pixels per point:
/// what its view would measure when shown (`tiles.rs::block_geom`, `view/rdp.rs::body_pixels`).
pub(crate) fn body_size(rect: egui::Rect, ppp: f32) -> Option<tangram_rdp::DesktopSize> {
    let body = egui::Rect::from_min_max(
        egui::pos2(rect.min.x, rect.min.y + crate::app::HEADER_H),
        rect.max,
    );
    if !body.is_positive() || ppp <= 0.0 {
        return None;
    }
    let (w, h) = crate::view::rdp::body_pixels(body, ppp);
    let scale = (ppp * 100.0).round().clamp(100.0, 500.0) as u32;
    Some(tangram_rdp::DesktopSize::new(w, h, scale))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroize::Zeroizing;

    fn entry(name: &str, user: &str, secret: Option<&str>) -> tangram_config::OwnRdp {
        tangram_config::OwnRdp {
            name: name.into(),
            host: Some("pc.test".into()),
            user: Some(user.into()),
            password_secret: secret.map(Into::into),
            ..Default::default()
        }
    }

    fn creds(password: Option<&str>) -> RdpCredentials {
        RdpCredentials {
            user: "ich".into(),
            domain: None,
            password: password.map(|p| Zeroizing::new(p.to_owned())),
            source: if password.is_some() {
                PasswordSource::Remembered
            } else {
                PasswordSource::Ask
            },
        }
    }

    #[test]
    fn the_sign_in_is_the_password_source_and_the_account() {
        // Two entries naming the same secret and account are one sign-in.
        assert_eq!(
            login_key(&entry("a", "Ich", Some("S"))),
            login_key(&entry("b", "ich", Some("s")))
        );
        // Remembered passwords belong to their connection.
        assert_ne!(
            login_key(&entry("a", "ich", None)),
            login_key(&entry("b", "ich", None))
        );
        // Another account is another sign-in.
        assert_ne!(
            login_key(&entry("a", "ich", Some("s"))),
            login_key(&entry("a", "du", Some("s")))
        );
        let mut d = entry("a", "ich", Some("s"));
        d.domain = Some("FIRMA".into());
        assert_ne!(login_key(&d), login_key(&entry("a", "ich", Some("s"))));
    }

    #[test]
    fn without_a_stored_password_nothing_is_sent() {
        assert_eq!(credentials_step(&creds(None), "ich"), Err(Hold::NeedsLogin));
        assert_eq!(
            credentials_step(&creds(Some("x")), " "),
            Err(Hold::NeedsLogin)
        );
        assert_eq!(credentials_step(&creds(Some("x")), "ich"), Ok(()));
    }

    #[test]
    fn unknown_and_changed_certificates_stop_the_attempt() {
        let fp = tangram_rdp::Fingerprint::of(b"cert");
        let mut p = tangram_rdp::CertificatePrompt {
            host: "pc.test".into(),
            port: 3389,
            fingerprint: fp,
            previous: None,
        };
        assert_eq!(certificate_hold(&p), Hold::CertUnknown);
        p.previous = Some(tangram_rdp::Fingerprint::of(b"old"));
        assert_eq!(certificate_hold(&p), Hold::CertChanged);
    }

    /// Three blocks of one sign-in: the first sends, the others wait; once it was refused, none sends again.
    #[test]
    fn a_refused_password_is_not_sent_again_by_other_blocks() {
        let key = login_key(&entry("a", "ich", Some("s")));
        let mut refused = BTreeSet::new();
        let mut in_flight = false;
        let mut sent = 0;
        let mut steps = Vec::new();
        for _ in 0..3 {
            let step = first_step(&key, None, &refused, in_flight);
            if step == Step::Go {
                sent += 1;
                in_flight = true;
            }
            steps.push(step);
        }
        assert_eq!(steps, [Step::Go, Step::Wait, Step::Wait]);
        // The server refuses the first attempt.
        settle(&key, true, &mut refused);
        in_flight = false;
        for _ in 0..2 {
            let step = first_step(&key, None, &refused, in_flight);
            assert_eq!(step, Step::Hold(Hold::RefusedOther));
            assert!(step != Step::Go);
        }
        assert_eq!(sent, 1);
        // A failure that is no refusal (network) does not stop the others.
        let mut refused = BTreeSet::new();
        settle(&key, false, &mut refused);
        assert_eq!(first_step(&key, None, &refused, false), Step::Go);
        // A password of this connection refused earlier in this run is not sent by itself either.
        assert_eq!(
            first_step(&key, Some(PasswordSource::Remembered), &refused, false),
            Step::Hold(Hold::RefusedBefore)
        );
    }

    #[test]
    fn hidden_blocks_wait_for_their_window() {
        let soon = Duration::from_millis(50);
        assert!(!window_ready(false, false, false, soon));
        assert!(window_ready(true, false, false, soon));
        // A window that opens maximized: its size is only right once it is.
        assert!(!window_ready(true, true, false, soon));
        assert!(window_ready(true, true, true, soon));
        // Never forever.
        assert!(window_ready(false, true, false, SETTLE));
    }

    #[test]
    fn hidden_blocks_get_the_size_their_view_would_measure() {
        let r = egui::Rect::from_min_size(
            egui::pos2(10.0, 20.0),
            egui::vec2(400.0, 300.0 + crate::app::HEADER_H),
        );
        let s = body_size(r, 1.5).expect("size");
        assert_eq!((s.width, s.height, s.scale_percent), (600, 450, 150));
        assert!(body_size(egui::Rect::NOTHING, 1.0).is_none());
    }
}
