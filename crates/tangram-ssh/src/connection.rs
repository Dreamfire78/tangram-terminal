//! One connection attempt and the life of an established connection: TCP / ProxyJump, key
//! exchange with host key check, authentication, shells.

use std::borrow::Cow;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, DisconnectReason as RusshDisconnect, Handle};
use russh::keys::{Algorithm, PublicKey, PublicKeyOrCertificate};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};

use crate::auth::{AuthCtx, authenticate};
use crate::error::{DisconnectReason, HostKeyMismatch, LostCause, ProtocolIssue, SshWarning};
use crate::exec::{ExecRequest, run_exec};
use crate::known_hosts::{self, HostKeyStatus, HostsFile};
use crate::manager::{ConnState, Prompter};
use crate::params::{HostParams, StrictHostKeyChecking};
use crate::prompt::{HostKeyDecision, PromptAnswer, PromptKind};
use crate::read_ahead::{READ_AHEAD_LIMIT, read_ahead_counted};
use crate::shell::{ShellExit, ShellRequest, run_shell};

pub(crate) enum ConnCmd {
    OpenShell(ShellRequest),
    OpenExec(ExecRequest),
    /// Check an established connection now (after waking up or a network change): ask the server for an
    /// answer and give the connection up when **nothing at all** arrives within the time.
    Probe(Duration),
    Disconnect,
}

/// Per-hop data the russh handler needs.
pub(crate) struct HopCtx {
    label: String,
    /// `user@alias (hostname:port)` for the host key question.
    endpoint_label: String,
    lookup_name: String,
    known_files: Vec<HostsFile>,
    save_to: Option<PathBuf>,
    strict: StrictHostKeyChecking,
    hash: bool,
    prompter: Prompter,
    keepalive_after: Duration,
    failure: Mutex<Option<DisconnectReason>>,
    hostkey_seen: Mutex<Option<oneshot::Sender<()>>>,
}

impl HopCtx {
    fn fail(&self, r: DisconnectReason) {
        let mut f = self.failure.lock().unwrap_or_else(|e| e.into_inner());
        if f.is_none() {
            *f = Some(r);
        }
    }

    fn take_failure(&self) -> Option<DisconnectReason> {
        self.failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    fn save(&self, key: &PublicKey) {
        let Some(file) = &self.save_to else {
            return;
        };
        if let Err(e) = known_hosts::append(file, &self.lookup_name, key, self.hash) {
            self.prompter.warn(SshWarning::HostKeyNotSaved {
                host: self.label.clone(),
                file: file.clone(),
                error: e.to_string(),
            });
        }
    }

    async fn check_key(&self, key: &PublicKey) -> bool {
        let fp = known_hosts::fingerprint(key);
        match known_hosts::check_files(&self.known_files, &self.lookup_name, key) {
            HostKeyStatus::Known { .. } => true,
            HostKeyStatus::Revoked { file, line } => {
                self.fail(DisconnectReason::HostKeyRevoked {
                    host: self.label.clone(),
                    fingerprint: fp,
                    file,
                    line,
                });
                false
            }
            HostKeyStatus::Changed {
                file,
                line,
                old_key,
            } => {
                let read_only = self
                    .known_files
                    .iter()
                    .any(|f| f.read_only && f.path == file);
                self.fail(DisconnectReason::HostKeyChanged(Box::new(
                    HostKeyMismatch {
                        host: self.label.clone(),
                        lookup_name: self.lookup_name.clone(),
                        key_type: known_hosts::key_type(key),
                        new_fingerprint: fp,
                        old_fingerprint: known_hosts::fingerprint(&old_key),
                        old_key_openssh: old_key.to_openssh().unwrap_or_default(),
                        file,
                        line,
                        read_only,
                        record_in: self.save_to.clone(),
                        hash_known_hosts: self.hash,
                    },
                )));
                false
            }
            HostKeyStatus::Unknown { other_types } => match self.strict {
                StrictHostKeyChecking::Yes => {
                    self.fail(DisconnectReason::HostKeyNotTrusted {
                        host: self.label.clone(),
                        fingerprint: fp,
                    });
                    false
                }
                StrictHostKeyChecking::AcceptNew | StrictHostKeyChecking::No => {
                    self.save(key);
                    true
                }
                StrictHostKeyChecking::Ask => {
                    let key_type = known_hosts::key_type(key);
                    let answer = self
                        .prompter
                        .ask(
                            &self.endpoint_label,
                            PromptKind::HostKeyUnknown {
                                lookup_name: self.lookup_name.clone(),
                                key_type,
                                fingerprint: fp,
                                other_known_types: other_types,
                                save_to: self.save_to.clone(),
                            },
                            crate::error::NeedsInput::HostKey,
                            None,
                        )
                        .await;
                    match answer {
                        Ok(PromptAnswer::HostKey(HostKeyDecision::TrustAndSave)) => {
                            self.save(key);
                            true
                        }
                        Ok(PromptAnswer::HostKey(HostKeyDecision::TrustOnce)) => true,
                        Ok(_) => {
                            self.fail(DisconnectReason::Cancelled);
                            false
                        }
                        Err(r) => {
                            self.fail(r);
                            false
                        }
                    }
                }
            },
        }
    }
}

/// russh client handler of one hop.
pub(crate) struct ClientHandler {
    ctx: Arc<HopCtx>,
    disc_tx: Option<oneshot::Sender<DisconnectReason>>,
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        if let Some(tx) = self
            .ctx
            .hostkey_seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(());
        }
        match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => Ok(self.ctx.check_key(key).await),
            PublicKeyOrCertificate::Certificate(_) => {
                self.ctx.fail(DisconnectReason::Protocol {
                    issue: ProtocolIssue::HostCertificates,
                });
                Ok(false)
            }
        }
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        self.ctx.prompter.banner(&self.ctx.label, banner);
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: RusshDisconnect<Self::Error>,
    ) -> Result<(), Self::Error> {
        let r = match reason {
            RusshDisconnect::ReceivedDisconnect(info) => DisconnectReason::ServerDisconnected {
                message: info.message,
            },
            RusshDisconnect::Error(e) => map_russh_error(&e, self.ctx.keepalive_after),
        };
        if let Some(tx) = self.disc_tx.take() {
            let _ = tx.send(r);
        }
        Ok(())
    }
}

/// Maps a russh error to a user-facing reason.
pub(crate) fn map_russh_error(e: &russh::Error, keepalive_after: Duration) -> DisconnectReason {
    match e {
        russh::Error::KeepaliveTimeout => DisconnectReason::KeepaliveTimeout {
            after: keepalive_after,
        },
        russh::Error::InactivityTimeout => DisconnectReason::ConnectionLost {
            cause: LostCause::NoData,
        },
        russh::Error::IO(io) => DisconnectReason::ConnectionLost {
            cause: LostCause::Io(io.to_string()),
        },
        russh::Error::Disconnect
        | russh::Error::HUP
        | russh::Error::SendError
        | russh::Error::RecvError => DisconnectReason::ConnectionLost {
            cause: LostCause::ClosedByServer,
        },
        russh::Error::NoCommonAlgo { .. } => DisconnectReason::Protocol {
            issue: ProtocolIssue::NoCommonAlgorithm(e.to_string()),
        },
        other => DisconnectReason::Protocol {
            issue: ProtocolIssue::Other(other.to_string()),
        },
    }
}

/// Time without answer until a keepalive timeout is reported (russh closes after
/// `count_max + 1` silent intervals).
fn keepalive_after(p: &HostParams) -> Duration {
    p.keepalive_interval
        .saturating_mul(p.keepalive_count_max.saturating_add(1))
}

fn client_config(hop: &HostParams, known_algs: &[Algorithm]) -> client::Config {
    let mut preferred = russh::Preferred::default();
    if !known_algs.is_empty() {
        // Like OpenSSH: prefer host key types we already know for this host, so a server with
        // several keys does not trigger an "unknown key" question.
        let mut order: Vec<Algorithm> = Vec::new();
        for a in preferred.key.iter() {
            let norm = match a {
                Algorithm::Rsa { .. } => Algorithm::Rsa { hash: None },
                other => other.clone(),
            };
            if known_algs.contains(&norm) {
                order.push(a.clone());
            }
        }
        for a in preferred.key.iter() {
            if !order.contains(a) {
                order.push(a.clone());
            }
        }
        preferred.key = Cow::Owned(order);
    }
    client::Config {
        keepalive_interval: (!hop.keepalive_interval.is_zero()).then_some(hop.keepalive_interval),
        keepalive_max: hop.keepalive_count_max as usize,
        inactivity_timeout: None,
        nodelay: true,
        window_size: 8 * 1024 * 1024,
        preferred,
        ..client::Config::default()
    }
}

/// An established, authenticated hop.
pub(crate) struct HopConn {
    pub(crate) handle: Handle<ClientHandler>,
    disc_rx: oneshot::Receiver<DisconnectReason>,
    label: String,
    /// Bytes read from the transport of this hop so far.
    received: Arc<AtomicU64>,
}

async fn tcp_connect(hop: &HostParams) -> Result<TcpStream, DisconnectReason> {
    let host = hop.hostname.clone();
    let port = hop.port;
    let work = async {
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|e| DisconnectReason::Resolve {
                host: host.clone(),
                detail: Some(e.to_string()),
            })?
            .collect();
        if addrs.is_empty() {
            return Err(DisconnectReason::Resolve {
                host: host.clone(),
                detail: None,
            });
        }
        let mut last = None;
        for a in addrs {
            match TcpStream::connect(a).await {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    return Ok(s);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(DisconnectReason::Unreachable {
            host: host.clone(),
            port,
            detail: last.map(|e| e.to_string()).unwrap_or_default(),
            via: None,
        })
    };
    if hop.connect_timeout.is_zero() {
        return work.await;
    }
    match tokio::time::timeout(hop.connect_timeout, work).await {
        Ok(r) => r,
        Err(_) => Err(DisconnectReason::ConnectTimeout {
            host: hop.hostname.clone(),
            timeout: hop.connect_timeout,
        }),
    }
}

/// The known_hosts files of `hop` in reading order: own files, read-only files, system-wide
/// files. The system-wide files count as read-only only when there are read-only files (the
/// program keeps its own file apart from the shared ones); otherwise they behave as before.
fn known_files_of(hop: &HostParams) -> Vec<HostsFile> {
    let shared_apart = !hop.read_only_known_hosts_files.is_empty();
    let own = hop
        .user_known_hosts_files
        .iter()
        .cloned()
        .map(HostsFile::changeable);
    let read_only = hop
        .read_only_known_hosts_files
        .iter()
        .cloned()
        .map(HostsFile::read_only);
    let global = hop.global_known_hosts_files.iter().cloned().map(|f| {
        if shared_apart {
            HostsFile::read_only(f)
        } else {
            HostsFile::changeable(f)
        }
    });
    own.chain(read_only).chain(global).collect()
}

/// Key exchange (with host key check) and authentication on `stream`.
async fn connect_hop<S>(
    stream: S,
    hop: &HostParams,
    prompter: &Prompter,
) -> Result<HopConn, DisconnectReason>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let label = hop.label();
    let lookup_name = known_hosts::lookup_name(
        hop.host_key_alias.as_deref().unwrap_or(&hop.hostname),
        hop.port,
    );
    let known_files = known_files_of(hop);
    let known_algs = known_hosts::known_algorithms_files(&known_files, &lookup_name);
    let (seen_tx, seen_rx) = oneshot::channel();
    let ctx = Arc::new(HopCtx {
        label: label.clone(),
        endpoint_label: hop.endpoint_label(),
        lookup_name,
        known_files,
        save_to: hop.user_known_hosts_files.first().cloned(),
        strict: hop.strict_host_key_checking,
        hash: hop.hash_known_hosts,
        prompter: prompter.clone(),
        keepalive_after: keepalive_after(hop),
        failure: Mutex::new(None),
        hostkey_seen: Mutex::new(Some(seen_tx)),
    });
    let (disc_tx, mut disc_rx) = oneshot::channel();
    let handler = ClientHandler {
        ctx: ctx.clone(),
        disc_tx: Some(disc_tx),
    };
    let config = Arc::new(client_config(hop, &known_algs));
    let timeout = hop.connect_timeout;
    // ConnectTimeout covers the handshake until the server presents its key; the host key
    // question itself has no time limit.
    let guard = async move {
        if timeout.is_zero() {
            std::future::pending::<()>().await;
        }
        if tokio::time::timeout(timeout, seen_rx).await.is_ok() {
            std::future::pending::<()>().await;
        }
    };
    let received = Arc::new(AtomicU64::new(0));
    let transport = read_ahead_counted(stream, READ_AHEAD_LIMIT, Arc::clone(&received));
    let result = tokio::select! {
        // Keep reading while russh writes, or both ends can block in writing.
        r = client::connect_stream(config, transport, handler) => r,
        () = guard => {
            return Err(DisconnectReason::ConnectTimeout {
                host: hop.hostname.clone(),
                timeout,
            });
        }
    };
    let mut handle = match result {
        Ok(h) => h,
        Err(e) => {
            return Err(ctx
                .take_failure()
                .unwrap_or_else(|| map_russh_error(&e, ctx.keepalive_after)));
        }
    };
    let auth = AuthCtx {
        params: hop,
        prompter,
        label: &label,
        keepalive_after: ctx.keepalive_after,
    };
    if let Err(r) = authenticate(&mut handle, &auth).await {
        // A broken connection explains itself better through the handler's reason.
        if matches!(r, DisconnectReason::ConnectionLost { .. })
            && let Ok(Ok(better)) =
                tokio::time::timeout(Duration::from_millis(300), &mut disc_rx).await
        {
            return Err(better);
        }
        let _ = handle
            .disconnect(russh::Disconnect::ByApplication, "", "de")
            .await;
        return Err(r);
    }
    Ok(HopConn {
        handle,
        disc_rx,
        label,
        received,
    })
}

/// Established connection: target plus jump hosts (kept alive while the target lives).
pub(crate) struct Established {
    target: HopConn,
    jumps: Vec<HopConn>,
}

async fn establish(
    params: &HostParams,
    prompter: &Prompter,
) -> Result<Established, DisconnectReason> {
    let hops: Vec<&HostParams> = params
        .proxy_jump
        .iter()
        .chain(std::iter::once(params))
        .collect();
    let last = hops.len() - 1;
    let mut conns: Vec<HopConn> = Vec::new();
    for (i, hop) in hops.into_iter().enumerate() {
        let res = match conns.last() {
            None => match tcp_connect(hop).await {
                Ok(tcp) => connect_hop(tcp, hop, prompter).await,
                Err(e) => Err(e),
            },
            Some(prev) => {
                match prev
                    .handle
                    .channel_open_direct_tcpip(
                        hop.hostname.clone(),
                        u32::from(hop.port),
                        "127.0.0.1",
                        0,
                    )
                    .await
                {
                    Ok(ch) => connect_hop(ch.into_stream(), hop, prompter).await,
                    Err(e) => Err(DisconnectReason::Unreachable {
                        host: hop.hostname.clone(),
                        port: hop.port,
                        detail: e.to_string(),
                        via: Some(prev.label.clone()),
                    }),
                }
            }
        };
        match res {
            Ok(c) => conns.push(c),
            Err(r) if i == last => return Err(r),
            Err(r) => {
                return Err(match r {
                    // Cancel and "input needed" are not about the jump host as such.
                    DisconnectReason::Cancelled | DisconnectReason::NeedsInput(_) => r,
                    r => DisconnectReason::Jump {
                        hop: hop.label(),
                        reason: Box::new(r),
                    },
                });
            }
        }
    }
    let target = conns.pop().ok_or(DisconnectReason::Protocol {
        issue: ProtocolIssue::NoConnection,
    })?;
    Ok(Established {
        target,
        jumps: conns,
    })
}

/// Task of one connection attempt (and the connection afterwards).
pub(crate) async fn run_connection(
    prompter: Prompter,
    params: HostParams,
    mut rx: mpsc::UnboundedReceiver<ConnCmd>,
) {
    let shared = prompter.shared.clone();
    let key = prompter.key.clone();
    let generation = prompter.generation;
    let mut pending: Vec<ShellRequest> = Vec::new();
    let mut pending_exec: Vec<ExecRequest> = Vec::new();

    let attempt = {
        let fut = establish(&params, &prompter);
        tokio::pin!(fut);
        loop {
            tokio::select! {
                r = &mut fut => break Some(r),
                cmd = rx.recv() => match cmd {
                    Some(ConnCmd::OpenShell(r)) => pending.push(r),
                    Some(ConnCmd::OpenExec(r)) => pending_exec.push(r),
                    // Being established: nothing to check yet.
                    Some(ConnCmd::Probe(_)) => {}
                    Some(ConnCmd::Disconnect) | None => break None,
                },
            }
        }
    };
    let est = match attempt {
        None => {
            finish(
                &prompter,
                rx,
                pending,
                pending_exec,
                DisconnectReason::ByUser,
            );
            return;
        }
        Some(Err(r)) => {
            finish(&prompter, rx, pending, pending_exec, r);
            return;
        }
        Some(Ok(e)) => e,
    };

    shared.set_state(&key, generation, ConnState::Connected);
    let Established { target, jumps } = est;
    let HopConn {
        handle,
        mut disc_rx,
        received,
        ..
    } = target;
    let handle = Arc::new(handle);
    let (reason_tx, reason_rx) = watch::channel::<Option<DisconnectReason>>(None);
    for r in pending.drain(..) {
        tokio::spawn(run_shell(handle.clone(), r, reason_rx.clone()));
    }
    for r in pending_exec.drain(..) {
        tokio::spawn(run_exec(handle.clone(), r, reason_rx.clone()));
    }

    // A dying jump host takes the target down; report it as the cause.
    let (jump_tx, mut jump_rx) = mpsc::unbounded_channel::<DisconnectReason>();
    let mut jump_handles = Vec::new();
    for j in jumps {
        let tx = jump_tx.clone();
        let label = j.label.clone();
        let disc = j.disc_rx;
        tokio::spawn(async move {
            if let Ok(r) = disc.await {
                let _ = tx.send(DisconnectReason::Jump {
                    hop: label,
                    reason: Box::new(r),
                });
            }
        });
        jump_handles.push(j.handle);
    }
    drop(jump_tx);

    let mut probe = Probe::default();
    let reason = loop {
        let deadline = probe.deadline();
        tokio::select! {
            () = sleep_until(deadline) => {
                if let Some(after) = probe.expired(received.load(Ordering::Relaxed)) {
                    // Nothing arrived since the check started: the connection is gone (often silently after
                    // sleep or a network change). Tell russh too, without waiting for the dead transport.
                    let _ = tokio::time::timeout(
                        Duration::from_secs(1),
                        handle.disconnect(russh::Disconnect::ByApplication, "", "de"),
                    )
                    .await;
                    break DisconnectReason::KeepaliveTimeout { after };
                }
            }
            r = &mut disc_rx => {
                // Prefer the jump host's reason if it went down at the same time.
                let jr = tokio::time::timeout(Duration::from_millis(200), jump_rx.recv()).await;
                break match jr {
                    Ok(Some(j)) => j,
                    _ => r.unwrap_or(DisconnectReason::ConnectionLost {
                        cause: LostCause::Ended,
                    }),
                };
            }
            Some(j) = jump_rx.recv() => break j,
            cmd = rx.recv() => match cmd {
                Some(ConnCmd::OpenShell(r)) => {
                    tokio::spawn(run_shell(handle.clone(), r, reason_rx.clone()));
                }
                Some(ConnCmd::OpenExec(r)) => {
                    tokio::spawn(run_exec(handle.clone(), r, reason_rx.clone()));
                }
                Some(ConnCmd::Probe(within)) => {
                    let now = tokio::time::Instant::now();
                    if probe.start(now, within, received.load(Ordering::Relaxed)) {
                        // An answer is asked for; any bytes count, the answer itself is not awaited.
                        let h = handle.clone();
                        tokio::spawn(async move {
                            let _ = h.send_keepalive(true).await;
                        });
                    }
                }
                Some(ConnCmd::Disconnect) | None => {
                    reason_tx.send_replace(Some(DisconnectReason::ByUser));
                    let _ = handle
                        .disconnect(russh::Disconnect::ByApplication, "", "de")
                        .await;
                    break DisconnectReason::ByUser;
                }
            },
        }
    };
    reason_tx.send_replace(Some(reason.clone()));
    finish(&prompter, rx, Vec::new(), Vec::new(), reason);
    drop(jump_handles);
}

/// Sleeps until `deadline`, or forever without one.
async fn sleep_until(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d).await,
        None => std::future::pending::<()>().await,
    }
}

/// The running check of an established connection.
#[derive(Debug, Default)]
struct Probe {
    /// Deadline, bytes received when the check started, its length.
    running: Option<(tokio::time::Instant, u64, Duration)>,
    /// When the last request for an answer was sent.
    sent: Option<tokio::time::Instant>,
}

impl Probe {
    /// Most one request for an answer per this time (bursts of network events).
    const RESEND: Duration = Duration::from_secs(1);

    /// Starts (or restarts) a check at `now`: a later event (the network came back) gives the connection the full
    /// time again from now, counted from the bytes received so far. Returns whether to ask the server again.
    fn start(&mut self, now: tokio::time::Instant, within: Duration, received: u64) -> bool {
        self.running = Some((now + within, received, within));
        let send = self.sent.is_none_or(|t| now >= t + Self::RESEND);
        if send {
            self.sent = Some(now);
        }
        send
    }

    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.running.map(|(d, _, _)| d)
    }

    /// At the deadline: `Some(time)` if nothing arrived since the check started (give up), else the check ends.
    fn expired(&mut self, received: u64) -> Option<Duration> {
        let (_, base, within) = self.running.take()?;
        (received == base).then_some(within)
    }
}

fn finish(
    prompter: &Prompter,
    mut rx: mpsc::UnboundedReceiver<ConnCmd>,
    pending: Vec<ShellRequest>,
    pending_exec: Vec<ExecRequest>,
    reason: DisconnectReason,
) {
    prompter.cancel_prompts();
    let state = match &reason {
        DisconnectReason::NeedsInput(n) => ConnState::NeedsInput(n.clone()),
        r => ConnState::Disconnected(r.clone()),
    };
    prompter
        .shared
        .set_state(&prompter.key, prompter.generation, state);
    rx.close();
    for r in pending {
        r.fail(reason.clone());
    }
    for r in pending_exec {
        r.fail(ShellExit::Disconnected(reason.clone()));
    }
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            ConnCmd::OpenShell(r) => r.fail(reason.clone()),
            ConnCmd::OpenExec(r) => r.fail(ShellExit::Disconnected(reason.clone())),
            ConnCmd::Probe(_) | ConnCmd::Disconnect => {}
        }
    }
}

#[cfg(test)]
mod keepalive_tests {
    use super::*;

    #[test]
    fn probe_gives_up_only_without_any_byte() {
        let t0 = tokio::time::Instant::now();
        let s = Duration::from_secs(1);
        let mut p = Probe::default();
        assert_eq!(p.deadline(), None);
        assert!(p.start(t0, 30 * s, 100));
        assert_eq!(p.deadline(), Some(t0 + 30 * s));
        // Bytes arrived: alive, the check ends.
        assert_eq!(p.expired(101), None);
        assert_eq!(p.deadline(), None);
        // Nothing arrived: give up after the full time.
        assert!(p.start(t0 + 40 * s, 30 * s, 101));
        assert_eq!(p.expired(101), Some(30 * s));
    }

    #[test]
    fn probe_restarts_on_a_later_event_and_asks_at_most_once_a_second() {
        let t0 = tokio::time::Instant::now();
        let ms = Duration::from_millis(1);
        let mut p = Probe::default();
        assert!(p.start(t0, 30_000 * ms, 5));
        // A burst of network events: the deadline moves, no second request within a second.
        assert!(!p.start(t0 + 200 * ms, 30_000 * ms, 5));
        assert!(!p.start(t0 + 900 * ms, 30_000 * ms, 7));
        assert_eq!(p.deadline(), Some(t0 + 30_900 * ms));
        assert!(p.start(t0 + 1_500 * ms, 30_000 * ms, 7));
        // Counted from the bytes at the last start: 7 → 7 means nothing since then.
        assert_eq!(p.expired(7), Some(30_000 * ms));
    }

    #[test]
    fn known_files_keep_system_files_changeable_unless_shared_files_are_apart() {
        let mut p = HostParams::new("h");
        p.user_known_hosts_files = vec![PathBuf::from("user")];
        p.global_known_hosts_files = vec![PathBuf::from("global")];
        // As before: every file may be changed when the user removes a stale entry.
        assert_eq!(
            known_files_of(&p),
            vec![
                HostsFile::changeable("user"),
                HostsFile::changeable("global")
            ]
        );
        // Own file apart from the shared ones (portable mode): nothing else is changed.
        p.read_only_known_hosts_files = vec![PathBuf::from("shared")];
        assert_eq!(
            known_files_of(&p),
            vec![
                HostsFile::changeable("user"),
                HostsFile::read_only("shared"),
                HostsFile::read_only("global")
            ]
        );
    }

    #[test]
    fn zero_interval_switches_keepalive_off() {
        let mut p = HostParams::new("h");
        p.keepalive_interval = Duration::ZERO;
        assert_eq!(client_config(&p, &[]).keepalive_interval, None);
        p.keepalive_interval = Duration::from_secs(30);
        assert_eq!(
            client_config(&p, &[]).keepalive_interval,
            Some(Duration::from_secs(30))
        );
    }
}

#[cfg(test)]
mod algorithm_tests {
    use super::*;

    fn names<T: AsRef<str>>(list: &[T]) -> Vec<&str> {
        list.iter().map(|n| n.as_ref()).collect()
    }

    /// The algorithms offered to the server are a security decision: since russh 0.66 they
    /// depend on crate features, so a changed feature set must not change them unnoticed.
    /// These are the default lists of russh 0.65.4.
    #[test]
    fn offered_algorithms_stay_the_reviewed_set() {
        let c = client_config(&HostParams::new("h"), &[]);
        let p = &c.preferred;
        assert_eq!(
            names(&p.kex),
            [
                "mlkem768x25519-sha256",
                "curve25519-sha256",
                "curve25519-sha256@libssh.org",
                "diffie-hellman-group-exchange-sha256",
                "diffie-hellman-group18-sha512",
                "diffie-hellman-group17-sha512",
                "diffie-hellman-group16-sha512",
                "diffie-hellman-group15-sha512",
                "diffie-hellman-group14-sha256",
                "ext-info-c",
                "ext-info-s",
                "kex-strict-c-v00@openssh.com",
                "kex-strict-s-v00@openssh.com",
            ]
        );
        assert_eq!(
            names(&p.cipher),
            [
                "chacha20-poly1305@openssh.com",
                "aes256-gcm@openssh.com",
                "aes256-ctr",
                "aes192-ctr",
                "aes128-ctr",
            ]
        );
        assert_eq!(
            names(&p.mac),
            [
                "hmac-sha2-512-etm@openssh.com",
                "hmac-sha2-256-etm@openssh.com",
                "hmac-sha2-512",
                "hmac-sha2-256",
            ]
        );
        assert_eq!(names(&p.compression), ["none"]);
        let keys: Vec<String> = p.key.iter().map(|a| a.to_string()).collect();
        assert_eq!(
            keys,
            [
                "ssh-ed25519",
                "ecdsa-sha2-nistp256",
                "ecdsa-sha2-nistp384",
                "ecdsa-sha2-nistp521",
                "rsa-sha2-512",
                "rsa-sha2-256",
                "ssh-rsa",
            ]
        );
    }
}
