//! Names of the session daemon's files ("Socket, Ordner"). Platform-neutral parts; the checks of the
//! folders are in `durable::unix`.
//!
//! - Folder: `~/.tangram/run/<host>/` (each level 0700, ours, no symlink), or `/tmp/tangram-<uid>/<host>/` when the
//!   socket path would be longer than [`MAX_SOCKET_PATH`].
//! - Socket `sessions-v<G>.sock` and lock `daemon.lock` (generation 1) resp. `daemon-v<G>.lock`, with
//!   G = [`tangram_proto::session::SESSION_GENERATION`]: daemons of two generations run side by side.
//! - Log `~/.tangram/log/session-daemon.log`.

use tangram_proto::session::SESSION_GENERATION;

/// File name of the daemon's log.
pub const LOG_NAME: &str = "session-daemon.log";
/// `sun_path` holds 108 bytes on Linux and 104 on BSD/macOS (with the NUL); stay below both.
pub const MAX_SOCKET_PATH: usize = 100;

/// File name of the daemon socket of this build's generation.
pub fn socket_name() -> String {
    socket_name_for(SESSION_GENERATION)
}

/// File name of the daemon socket of `generation` (see `SESSION_GENERATION`).
pub fn socket_name_for(generation: u16) -> String {
    format!("sessions-v{generation}.sock")
}

/// File name of the daemon's single-instance lock of this build's generation.
pub fn lock_name() -> String {
    lock_name_for(SESSION_GENERATION)
}

/// Generation 1 keeps the first name (`daemon.lock`); each later generation has its own lock, so its daemon
/// does not wait for (and give up to) a daemon of another generation.
pub fn lock_name_for(generation: u16) -> String {
    if generation == 1 {
        "daemon.lock".to_owned()
    } else {
        format!("daemon-v{generation}.lock")
    }
}

/// Host name as folder name: `[A-Za-z0-9._-]`, others become `_`, at most 64 characters; empty or dots only:
/// `localhost`.
pub fn sanitize_host(raw: &[u8]) -> String {
    let name: String = raw
        .iter()
        .take(64)
        .map(|&b| {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_' {
                char::from(b)
            } else {
                '_'
            }
        })
        .collect();
    if name.is_empty() || name.chars().all(|c| c == '.') {
        "localhost".to_owned()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names() {
        assert_eq!(sanitize_host(b"web-01.example.org"), "web-01.example.org");
        assert_eq!(sanitize_host(b"a/b c\0"), "a_b_c_");
        assert_eq!(sanitize_host(b""), "localhost");
        assert_eq!(sanitize_host(b".."), "localhost");
        assert_eq!(sanitize_host(&[b'x'; 300]).len(), 64);
    }

    #[test]
    fn socket_and_lock_carry_the_generation() {
        assert_eq!(socket_name_for(1), "sessions-v1.sock");
        assert_eq!(socket_name_for(2), "sessions-v2.sock");
        assert_eq!(lock_name_for(1), "daemon.lock");
        assert_eq!(lock_name_for(2), "daemon-v2.lock");
        assert_eq!(socket_name(), socket_name_for(SESSION_GENERATION));
        assert_eq!(lock_name(), lock_name_for(SESSION_GENERATION));
    }
}
