//! In-process stand-ins for the session daemon (for tests of this crate and of the program):
//! [`EchoSpawner`] starts "shells" that echo their input, [`FakeDaemon`] serves the daemon protocol over pipes on
//! threads and plays the daemon's lifetime (sessions survive helper connections; `restart` loses them like a
//! reboot of the host).

use super::core::{Output, Pty, SpawnSpec, Spawner, Table, lock};
use super::router::{DaemonConnector, DaemonIo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tangram_proto::session::{SessionError, SessionErrorKind};

/// A "shell" that echoes input as output. `exit N\n` ends it with code N.
pub struct EchoPty {
    out: Arc<Output>,
    pid: u32,
    log: Mutex<Vec<String>>,
    typed: Mutex<Vec<u8>>,
}

impl EchoPty {
    /// What it was asked besides input (`resize CxR`, `redraw`, `hangup`).
    pub fn log(&self) -> Vec<String> {
        lock(&self.log).clone()
    }

    /// All input so far: keystrokes and the terminal's answers to queries.
    pub fn typed(&self) -> Vec<u8> {
        lock(&self.typed).clone()
    }

    /// Output as if the program wrote it.
    pub fn write_output(&self, bytes: &[u8]) {
        self.out.push(bytes);
    }
}

impl Pty for EchoPty {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn describe(&self) -> String {
        "-echo".into()
    }
    fn input(&self, bytes: Vec<u8>) {
        lock(&self.typed).extend_from_slice(&bytes);
        if let Some(code) = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|s| s.strip_prefix("exit "))
            .and_then(|s| s.trim().parse::<i32>().ok())
        {
            self.out.exited(Some(code), None);
            return;
        }
        self.out.push(&bytes);
    }
    fn resize(&self, cols: u16, rows: u16) {
        lock(&self.log).push(format!("resize {cols}x{rows}"));
    }
    fn redraw(&self) {
        lock(&self.log).push("redraw".into());
    }
    fn hangup(&self) {
        lock(&self.log).push("hangup".into());
        self.out.exited(None, Some("HUP".into()));
    }
    fn wake(&self) {}
}

/// Starts [`EchoPty`]s and keeps them with their spec.
#[derive(Default)]
pub struct EchoSpawner {
    made: Mutex<Vec<(SpawnSpec, Arc<EchoPty>)>>,
    /// While set, `spawn` does not return (a daemon that hangs); clear it to let it go.
    pub hang: AtomicBool,
    /// What every new "shell" writes at once, before anybody can be attached.
    pub greeting: Mutex<Vec<u8>>,
}

impl EchoSpawner {
    pub fn made(&self) -> Vec<(SpawnSpec, Arc<EchoPty>)> {
        lock(&self.made).clone()
    }
}

impl Spawner for EchoSpawner {
    fn spawn(&self, spec: &SpawnSpec, out: Arc<Output>) -> Result<Arc<dyn Pty>, SessionError> {
        while self.hang.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if spec.command.as_deref().is_some_and(|c| c[0] == "false") {
            return Err(SessionError::new(SessionErrorKind::Spawn, "cannot start"));
        }
        let mut made = lock(&self.made);
        let pty = Arc::new(EchoPty {
            out,
            pid: 1000 + made.len() as u32,
            log: Mutex::new(Vec::new()),
            typed: Mutex::new(Vec::new()),
        });
        pty.write_output(&lock(&self.greeting));
        made.push((spec.clone(), Arc::clone(&pty)));
        Ok(pty)
    }
}

/// A daemon in this process. Connections run [`super::server::serve_connection`] on pipes.
pub struct FakeDaemon {
    table: Mutex<Arc<Table>>,
    spawner: Mutex<Arc<EchoSpawner>>,
    running: AtomicBool,
    /// Refuse to start (as a daemon that cannot start).
    pub broken: AtomicBool,
}

impl Default for FakeDaemon {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDaemon {
    pub fn new() -> Self {
        let spawner = Arc::new(EchoSpawner::default());
        Self {
            table: Mutex::new(Arc::new(Table::new(spawner.clone()))),
            spawner: Mutex::new(spawner),
            running: AtomicBool::new(false),
            broken: AtomicBool::new(false),
        }
    }

    pub fn table(&self) -> Arc<Table> {
        Arc::clone(&lock(&self.table))
    }

    pub fn spawner(&self) -> Arc<EchoSpawner> {
        Arc::clone(&lock(&self.spawner))
    }

    /// Helper connections that are open right now.
    pub fn open_connections(&self) -> usize {
        self.table().open_connections()
    }

    /// Whether a connection started it.
    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// All sessions are gone (the host restarted).
    pub fn restart(&self) {
        let spawner = Arc::new(EchoSpawner::default());
        *lock(&self.table) = Arc::new(Table::new(spawner.clone()));
        *lock(&self.spawner) = spawner;
    }
}

impl DaemonConnector for FakeDaemon {
    fn connect(&self, start: bool) -> Result<DaemonIo, SessionError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(SessionError::new(
                SessionErrorKind::Daemon,
                "the session daemon did not start",
            ));
        }
        if !start && !self.is_running() {
            return Err(SessionError::new(SessionErrorKind::Daemon, "no daemon"));
        }
        self.running.store(true, Ordering::SeqCst);
        let e = |e: std::io::Error| SessionError::new(SessionErrorKind::Daemon, e.to_string());
        let (h_read, d_write) = std::io::pipe().map_err(e)?;
        let (d_read, h_write) = std::io::pipe().map_err(e)?;
        let table = self.table();
        std::thread::Builder::new()
            .name("fake-daemon-conn".into())
            .spawn(move || {
                table.connection_opened();
                let _ = super::server::serve_connection(&table, d_read, d_write, "fake");
                table.connection_closed();
            })
            .map_err(e)?;
        Ok(DaemonIo {
            reader: Box::new(h_read),
            writer: Box::new(h_write),
            handshake_done: Box::new(|| {}),
            // Dropping the writer (with the router's outbox) ends the connection on pipes.
            close: Box::new(|| {}),
        })
    }
}
