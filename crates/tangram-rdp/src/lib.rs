//! RDP client sessions for Tangram, built on IronRDP, without any UI.
//!
//! * [`RdpClient`] owns a small Tokio runtime (like `tangram-ssh`'s `SshManager`);
//!   [`RdpClient::connect`] starts a session and returns its handle [`RdpSession`] at once.
//! * [`RdpSession`]: commands (input, resize, Ctrl+Alt+Del, certificate answer, disconnect) and
//!   [`RdpEvent`]s (state, resize, warnings), never blocking. States: [`SessionState`]; reasons for the end
//!   as structured kinds (English `Display` for logs; the app localizes them): [`DisconnectReason`]. No automatic
//!   reconnect.
//! * The image goes to a [`FrameSink`] (called on the session thread), e.g. [`SharedFrame`]: a shared RGBA
//!   buffer with merged dirty rectangles ([`DirtyRegion`]) that the UI uploads at its own pace; the pointer
//!   separately ([`PointerUpdate`]).
//! * Certificate pinning: [`KnownHosts`] (`rdp_known_hosts.toml`); unknown or changed certificates are
//!   decided by the user ([`CertificatePrompt`], [`TrustDecision`]) **before** credentials are sent.
//! * RDS license cache: [`LicenseStore`] (`rdp_licenses.toml`).
//! * Authentication: CredSSP with NTLM only; the authentication layer gets no network access
//!   ([`NoNetwork`]); the only name resolved is the target's.

#![warn(missing_docs)]

mod activation;
pub mod cert;
mod client;
mod clipboard;
mod connect;
mod error;
mod frame;
mod input;
mod known_hosts;
mod legacy;
mod license;
mod net;
mod options;
mod session;

pub use cert::Fingerprint;
pub use client::{
    CertificatePrompt, ConnectedInfo, RdpClient, RdpEvent, RdpSession, RdpWarning, ResizeSupport,
    SessionState, SessionStats, TrustDecision, Waker,
};
pub use clipboard::ClipboardText;
pub use error::{AuthStatus, DisconnectReason, NegotiationIssue, NetworkFailure, ServerCause};
pub use frame::{
    DirtyRegion, FrameAllocError, FrameSink, FrameState, FrameView, PointerBitmap, PointerShape,
    PointerUpdate, Rect, SharedFrame,
};
pub use input::{InputEvent, LockKeys, MouseButton, ctrl_alt_del};
pub use known_hosts::{KeyPinStatus, KnownHost, KnownHosts, KnownHostsError, PinKind, PinStatus};
pub use legacy::{KeyStrength, LegacyLevel, LegacyPrompt, PreviousPin, ServerKeySource};
pub use license::LicenseStore;
pub use net::NoNetwork;
pub use options::{ConnectOptions, DesktopSize, MAX_DESKTOP_SIDE, Password, SecurityMode};
