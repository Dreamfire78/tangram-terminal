//! Daemon side of the helper ↔ daemon link: handshake (`\0TNGRSES` → `\0TNGRSDM`), then session
//! requests in the `tangram-proto` framing. Plain requests run inline in arrival order (so input and resize of one
//! session never overtake each other); every attach stream runs on its own thread. Platform-neutral: the Unix
//! daemon calls it per accepted connection, tests over pipes.

use super::core::{AttachCtl, Reader, Table, lock};
use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::sync::{Arc, Mutex};
use tangram_proto::frame::{
    self, DEFAULT_FRAGMENT, FrameError, Kind, MAX_FRAME, MessageReader, Outbox,
};
use tangram_proto::msg::{decode_credit, encode_response, negotiate};
use tangram_proto::session::{
    DaemonHello, DaemonStatus, DaemonWelcome, MIN_SESSION_PROTOCOL, SESSION_CLIENT_MAGIC,
    SESSION_DAEMON_MAGIC, SESSION_PROTOCOL, SessionError, SessionErrorKind,
};
use tangram_proto::wire::Wire;
use tangram_proto::{RemoteError, Reply, Request, Response};

/// Largest request from a helper (input chunks are small; `CREATE` carries an environment).
const MAX_REQUEST: usize = 4 << 20;
/// Attach streams one connection may run at once.
const MAX_ATTACH: usize = 128;

fn session_err(e: SessionError) -> RemoteError {
    RemoteError::Session(e)
}

/// Serves one helper connection until it ends. `version`: the daemon's binary version for the handshake.
pub fn serve_connection<R, W>(
    table: &Arc<Table>,
    input: R,
    mut output: W,
    version: &str,
) -> Result<(), FrameError>
where
    R: Read,
    W: Write + Send + 'static,
{
    let mut input = BufReader::with_capacity(64 * 1024, input);
    frame::read_magic(&mut input, &SESSION_CLIENT_MAGIC, 0)?;
    let mut messages = MessageReader::new(input, MAX_FRAME);
    let first = messages.read()?;
    let hello = (first.kind == Kind::Hello)
        .then(|| DaemonHello::from_bytes(&first.payload).ok())
        .flatten()
        .ok_or_else(|| {
            FrameError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected a session HELLO",
            ))
        })?;
    let chosen = negotiate(
        hello.min_version,
        hello.max_version,
        MIN_SESSION_PROTOCOL,
        SESSION_PROTOCOL,
    );
    let welcome = DaemonWelcome {
        version: chosen.unwrap_or(0),
        min_version: MIN_SESSION_PROTOCOL,
        max_version: SESSION_PROTOCOL,
        daemon_version: version.to_owned(),
        pid: std::process::id(),
    };
    output.write_all(&SESSION_DAEMON_MAGIC)?;
    frame::write_message(
        &mut output,
        Kind::Welcome,
        0,
        &welcome.to_bytes(),
        DEFAULT_FRAGMENT,
    )?;
    output.flush()?;
    if chosen.is_none() {
        return Ok(());
    }
    messages.set_max_message(MAX_REQUEST);
    let outbox = Outbox::spawn(output, DEFAULT_FRAGMENT, "tangram-daemon-write")?;
    let attaches: Arc<Mutex<HashMap<u64, Arc<AttachCtl>>>> = Arc::default();
    let result = loop {
        let m = match messages.read() {
            Ok(m) => m,
            Err(FrameError::Eof) => break Ok(()),
            Err(e) => break Err(e),
        };
        match m.kind {
            Kind::Request => request(
                table,
                &outbox,
                &attaches,
                m.id,
                &m.payload,
                chosen.unwrap_or(0),
            ),
            Kind::Cancel => {
                if let Some(ctl) = lock(&attaches).get(&m.id) {
                    ctl.cancel();
                }
            }
            Kind::Credit => {
                if let (Ok(n), Some(ctl)) = (decode_credit(&m.payload), lock(&attaches).get(&m.id))
                {
                    ctl.credit(n);
                }
            }
            _ => {}
        }
    };
    // The helper is gone: its streams end, the sessions stay (detached).
    for ctl in lock(&attaches).values() {
        ctl.cancel();
    }
    result
}

fn respond(outbox: &Outbox, id: u64, r: &Response) {
    outbox.send(Kind::Response, id, encode_response(r));
}

/// Waits for the prompt (up to `wait_ms`) on a thread of its own, so input and other sessions go on.
fn secret_later(
    table: &Arc<Table>,
    outbox: &Outbox,
    id: u64,
    session: String,
    secret: tangram_proto::SecretBytes,
    reader: Reader,
    wait_ms: u32,
) {
    let (t, o) = (Arc::clone(table), outbox.clone());
    let wait = std::time::Duration::from_millis(u64::from(wait_ms));
    let spawned = std::thread::Builder::new()
        .name("tangram-daemon-secret".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let r = t
                .secret(&session, secret, reader, wait)
                .map(|()| Reply::Unit)
                .map_err(session_err);
            respond(&o, id, &r);
        });
    if spawned.is_err() {
        respond(
            outbox,
            id,
            &Err(RemoteError::Internal("no thread for the secret".into())),
        );
    }
}

fn request(
    table: &Arc<Table>,
    outbox: &Outbox,
    attaches: &Arc<Mutex<HashMap<u64, Arc<AttachCtl>>>>,
    id: u64,
    payload: &[u8],
    version: u16,
) {
    let req = match Request::from_bytes(payload) {
        Ok(r) => r,
        Err(e) => {
            respond(outbox, id, &Err(RemoteError::BadRequest(e.to_string())));
            return;
        }
    };
    let resp: Response = match req {
        Request::SessionList => Ok(Reply::Sessions(table.list())),
        Request::SessionStatus => Ok(Reply::SessionStatus(Some(DaemonStatus {
            pid: std::process::id(),
            sessions: u32::try_from(table.list().len()).unwrap_or(u32::MAX),
            version,
        }))),
        Request::SessionCreate(c) => table.create(&c).map(Reply::Pid).map_err(session_err),
        Request::SessionInput { id: sid, bytes } => table
            .input(&sid, bytes)
            .map(|()| Reply::Unit)
            .map_err(session_err),
        Request::SessionResize {
            id: sid,
            cols,
            rows,
        } => table
            .resize(&sid, cols, rows)
            .map(|()| Reply::Unit)
            .map_err(session_err),
        Request::SessionClose { id: sid } => {
            table.close(&sid).map(|()| Reply::Unit).map_err(session_err)
        }
        Request::SessionSecret {
            id: sid,
            secret,
            wait_ms,
        } => return secret_later(table, outbox, id, sid, secret, Reader::OwnProcess, wait_ms),
        Request::SessionSwitchSecret(s) => {
            let reader = Reader::Switch {
                via: s.via,
                target: s.target,
                asker: s.asker,
            };
            return secret_later(table, outbox, id, s.id, s.secret, reader, s.wait_ms);
        }
        Request::SessionAttach(a) => {
            let ctl = Arc::new(AttachCtl::default());
            {
                let mut map = lock(attaches);
                if map.len() >= MAX_ATTACH || map.contains_key(&id) {
                    drop(map);
                    respond(
                        outbox,
                        id,
                        &Err(session_err(SessionError::new(
                            SessionErrorKind::Limit,
                            "too many attach streams",
                        ))),
                    );
                    return;
                }
                map.insert(id, Arc::clone(&ctl));
            }
            let (t, o, m) = (Arc::clone(table), outbox.clone(), Arc::clone(attaches));
            let spawned = std::thread::Builder::new()
                .name("tangram-daemon-attach".into())
                .stack_size(256 * 1024)
                .spawn(move || {
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        t.attach(&a, &ctl, &mut |item| {
                            o.send(Kind::Item, id, item.to_bytes())
                        })
                    }));
                    lock(&m).remove(&id);
                    let resp = match r {
                        Ok(Ok(end)) => Ok(Reply::SessionEnd(end)),
                        Ok(Err(e)) => Err(session_err(e)),
                        Err(_) => Err(RemoteError::Internal("attach panicked".into())),
                    };
                    respond(&o, id, &resp);
                });
            if spawned.is_err() {
                lock(attaches).remove(&id);
                respond(
                    outbox,
                    id,
                    &Err(RemoteError::Internal("no thread for the attach".into())),
                );
            }
            return;
        }
        other => Err(RemoteError::Unsupported(format!(
            "operation {:#x} on the session socket",
            other.op()
        ))),
    };
    respond(outbox, id, &resp);
}
