//! Bridges to the shells of `tt sudo` / `tt su` ([`TargetShell`]): from a marker in the output of a durable session
//! to a helper connection with the rights of the other user.
//!
//! - **What a marker may do**: [`Helpers::shell_switched`] takes markers out of live output only
//!   ([`crate::MarkFilter`]). `tangram-helper bridge` runs as the login user, gets the PID of the session's shell from
//!   the session daemon (never from the marker) and checks uid and process before it shows the secret. The name of the
//!   other user comes from that side too. So a made-up marker costs one short exec channel, and [`MAX_OPENS`] limits
//!   those; one at a time per session.
//! - **One bridge per shell**, identified by its socket (a random name in a folder of the other user). A new marker of
//!   the same shell replaces the bridge, the shell keeps its ID. Nested switches are shells of their own.
//! - **Events** are acknowledged once taken. One whose acknowledgement got lost comes again with the same ID, also
//!   over the next bridge: per shell only growing IDs are carried out.
//! - **Views** of `tt view` in such a shell are views "as another user" ([`HelperKey::as_user`]): while a bridge to
//!   that user (reached the same way) is up and no helper of its own runs for the key, the key uses the bridge. When
//!   the bridge ends, the key goes on with the rules of [`super::as_user`]: that is the change to "run as".
//! - Nothing is stored. After a lost connection the next `tt` call in the shell writes a new marker.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tangram_proto::session::SessionState;
use tangram_proto::shell::ShellEvent;
use tangram_proto::switch::{Intro, Prompt, Ready, SECRET_LIFE, SwitchVia};
use tangram_proto::wire::Wire;
use tangram_proto::{ClientOptions, Connection, EventSink, Reply, Request, caps};
use tangram_ssh::ConnectionKey;

use super::as_user::AsSlot;
use super::{Helpers, Inner, Link, MONITOR_LOOK, RunAs, Slot, Via, lock, note_start};
use crate::exec::{Channel, ChannelCtl, Exit};
use crate::run_as::valid_user;
use crate::script;
use crate::state::HelperEvent;

/// Markers of one session that wait for their bridge at most (of different shells).
const MAX_WAITING: usize = 4;
/// Bridges opened for one session within [`OPENS_WINDOW`] at most; further markers are ignored.
const MAX_OPENS: usize = 20;
const OPENS_WINDOW: Duration = Duration::from_secs(60);
/// Shells remembered per connection (for the IDs of their events after a lost bridge).
const MAX_SHELLS: usize = 64;
/// Events kept while their bridge is being registered.
const MAX_HELD: usize = 8;
/// How long the daemon may take to name the shell of the session.
const ASK: Duration = Duration::from_secs(5);

static SHELLS: AtomicU64 = AtomicU64::new(1);

/// Tells the shells of `tt sudo` / `tt su` apart (unique in this run of the program; the same after a reconnect).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TargetShellId(u64);

/// A shell that `tt sudo` / `tt su` started in a durable session, with a bridge to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetShell {
    /// Which one.
    pub id: TargetShellId,
    /// ID of the durable session it runs in.
    pub session: String,
    /// The user, and how to reach it without the shell (the outermost switch, if several are nested).
    pub run_as: RunAs,
}

/// What happened to a [`TargetShell`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetShellChange {
    /// Its bridge is up: a new shell, or one known before (same ID) after a lost connection.
    Up,
    /// The shell ended.
    Ended,
    /// Only the bridge is gone (connection lost); the shell most likely runs on. The next `tt` call there opens a new
    /// one.
    Lost,
}

/// What the hub remembers of one such shell.
pub(super) struct Shell {
    id: TargetShellId,
    session: String,
    socket: String,
    uid: u32,
    run_as: RunAs,
    /// ID of the latest event carried out.
    event: u64,
    link: Option<Link>,
    /// Generation of its latest bridge.
    generation: u64,
}

impl Shell {
    fn public(&self) -> TargetShell {
        TargetShell {
            id: self.id,
            session: self.session.clone(),
            run_as: self.run_as.clone(),
        }
    }

    fn live(&self) -> Option<&Link> {
        self.link.as_ref().filter(|l| !l.conn.is_closed())
    }

    /// Closes the bridge; its watcher reports the end.
    pub(super) fn drop_link(&mut self) {
        if let Some(l) = self.link.take() {
            l.channel.close();
        }
    }
}

/// The latest live bridge to `r`.
pub(super) fn bridge_of<'a>(slot: &'a Slot, r: &RunAs) -> Option<&'a Link> {
    slot.shells
        .iter()
        .filter(|s| s.run_as == *r)
        .filter_map(Shell::live)
        .max_by_key(|l| l.generation)
}

/// Markers waiting for their bridge, per session.
#[derive(Default)]
pub(super) struct Waiting(Mutex<HashMap<(ConnectionKey, String), Queue>>);

impl Waiting {
    /// The connection ended: its markers lead nowhere now.
    pub(super) fn forget(&self, key: &ConnectionKey) {
        lock(&self.0).retain(|(k, _), _| k != key);
    }
}

#[derive(Default)]
struct Queue {
    markers: VecDeque<(Instant, Ready)>,
    /// A worker is on them.
    busy: bool,
    opens: VecDeque<Instant>,
}

impl Queue {
    /// Adds a marker; it replaces an older one of the same shell, whose secret is void.
    fn add(&mut self, now: Instant, ready: Ready) {
        self.markers.retain(|(_, r)| r.socket != ready.socket);
        if self.markers.len() >= MAX_WAITING {
            self.markers.pop_front();
        }
        self.markers.push_back((now, ready));
    }

    /// The next marker whose secret may still be good, within the limit.
    fn next(&mut self, now: Instant) -> Option<Ready> {
        while let Some((at, ready)) = self.markers.pop_front() {
            if now.saturating_duration_since(at) < SECRET_LIFE
                && note_start(&mut self.opens, now, OPENS_WINDOW, MAX_OPENS)
            {
                return Some(ready);
            }
        }
        None
    }
}

/// Reads the line of [`Intro`] in front of the helper protocol.
struct IntroReader<R> {
    inner: R,
    line: Vec<u8>,
    intro: Arc<Mutex<Option<Intro>>>,
    /// Read past the line already.
    rest: Vec<u8>,
    done: bool,
}

impl<R: Read> IntroReader<R> {
    fn new(inner: R, intro: Arc<Mutex<Option<Intro>>>) -> Self {
        Self {
            inner,
            line: Vec::new(),
            intro,
            rest: Vec::new(),
            done: false,
        }
    }
}

impl<R: Read> Read for IntroReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let bad = || io::Error::from(io::ErrorKind::InvalidData);
        while !self.done {
            let mut part = [0u8; Intro::MAX];
            let n = self.inner.read(&mut part)?;
            if n == 0 {
                return Ok(0);
            }
            self.line.extend_from_slice(&part[..n]);
            if let Some(end) = self.line.iter().position(|b| *b == b'\n') {
                self.rest = self.line.split_off(end + 1);
                let intro = std::str::from_utf8(&self.line[..end])
                    .ok()
                    .and_then(Intro::parse)
                    .ok_or_else(bad)?;
                *lock(&self.intro) = Some(intro);
                self.done = true;
            } else if self.line.len() >= Intro::MAX {
                return Err(bad());
            }
        }
        if self.rest.is_empty() {
            return self.inner.read(buf);
        }
        let n = buf.len().min(self.rest.len());
        buf[..n].copy_from_slice(&self.rest[..n]);
        self.rest.drain(..n);
        Ok(n)
    }
}

/// Events of a bridge: they wait until the bridge is registered, so that nobody uses the user of an event before the
/// bridge can serve it.
#[derive(Default)]
struct Door {
    open: Option<TargetShellId>,
    held: Vec<(u64, Vec<u8>)>,
}

impl Helpers {
    /// A marker in the live output of the durable session `session` of `key` ([`crate::MarkFilter`]): opens the bridge
    /// to the shell behind it, in the background. A marker that leads nowhere has no effect. Never blocks.
    pub fn shell_switched(&self, key: &ConnectionKey, session: &str, ready: Ready) {
        let place = (key.clone(), session.to_owned());
        let mut queues = lock(&self.inner.waiting.0);
        let q = queues.entry(place.clone()).or_default();
        q.add(Instant::now(), ready);
        if q.busy {
            return;
        }
        let me = self.clone();
        q.busy = std::thread::Builder::new()
            .name("tangram-bridge".into())
            .spawn(move || me.open_bridges(&place))
            .is_ok();
    }

    /// A password prompt in the live output of the durable session `session` of `key` ([`crate::MarkFilter`]): reported
    /// as [`HelperEvent::Prompt`]. Only the newest of a session waits for the program. Never blocks.
    pub fn password_asked(&self, key: &ConnectionKey, session: &str, prompt: Prompt) {
        {
            let mut q = lock(&self.inner.events);
            q.retain(|e| {
                !matches!(e, HelperEvent::Prompt { key: k, session: s, .. } if k == key && s == session)
            });
            q.push_back(HelperEvent::Prompt {
                key: key.clone(),
                session: session.to_owned(),
                prompt,
            });
        }
        self.inner.wake();
    }

    /// The shells of `tt sudo` / `tt su` with a bridge on `key`, the oldest first (so an outer one before its inner ones). Never blocks.
    pub fn target_shells(&self, key: &ConnectionKey) -> Vec<TargetShell> {
        lock(&self.inner.slots)
            .get(key)
            .map(|s| {
                let up = s.shells.iter().filter(|t| t.live().is_some());
                up.map(Shell::public).collect()
            })
            .unwrap_or_default()
    }

    /// The bridge to exactly this shell (its output streams are only there); waits up to `wait` for a new one if it
    /// was just lost. Blocks; not on the UI thread.
    pub fn target_connection(
        &self,
        key: &ConnectionKey,
        id: TargetShellId,
        wait: Duration,
    ) -> Option<Connection> {
        let deadline = Instant::now() + wait;
        let mut slots = lock(&self.inner.slots);
        loop {
            // `None`: the shell ended.
            let shell = slots.get(key)?.shells.iter().find(|s| s.id == id)?;
            if let Some(l) = shell.live() {
                return Some(l.conn.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            slots = self
                .inner
                .changed
                .wait_timeout(slots, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Works off the markers of one session.
    fn open_bridges(&self, place: &(ConnectionKey, String)) {
        loop {
            let ready = {
                let mut queues = lock(&self.inner.waiting.0);
                let Some(q) = queues.get_mut(place) else {
                    return;
                };
                match q.next(Instant::now()) {
                    Some(r) => r,
                    None => {
                        q.busy = false;
                        return;
                    }
                }
            };
            // A bridge that does not come about has no message here: `tt` waits for it and says so in the shell.
            let _ = self.open_bridge(&place.0, &place.1, &ready);
        }
    }

    fn open_bridge(&self, key: &ConnectionKey, session: &str, ready: &Ready) -> Option<()> {
        let inner = &self.inner;
        // Stale once the connection ends or comes again, or the helpers are switched off or removed.
        let epoch = lock(&inner.slots).get(key)?.epoch;
        let main = self.connection(key, SECRET_LIFE).ok()?;
        let Ok(Reply::Sessions(list)) = main.request_timeout(&Request::SessionList, ASK) else {
            return None;
        };
        let shell = list
            .iter()
            .find(|s| s.id == session && s.state == SessionState::Running)?
            .pid;
        let command = script::bridge_command(&inner.dir, ready, shell)?;
        let ch = inner.exec.exec(key, &command);
        let conn = self.speak(key, ready, &ch);
        let Some((conn, intro, door)) = conn else {
            ch.close();
            return None;
        };
        let link = Link {
            conn,
            channel: Arc::clone(&ch),
            generation: 0,
        };
        if inner
            .register(key, epoch, session, ready, intro, link, &door)
            .is_none()
        {
            ch.close();
        }
        Some(())
    }

    /// The secret and the handshake over the channel of `bridge`.
    fn speak(
        &self,
        key: &ConnectionKey,
        ready: &Ready,
        ch: &Arc<dyn Channel>,
    ) -> Option<(Connection, Intro, Arc<Mutex<Door>>)> {
        let (reader, mut writer) = ch.take_io()?;
        writer
            .write_all(ready.secret.as_bytes())
            .and_then(|()| writer.flush())
            .ok()?;
        let intro = Arc::new(Mutex::new(None));
        let door = Arc::new(Mutex::new(Door::default()));
        let (weak, d, k) = (Arc::downgrade(&self.inner), Arc::clone(&door), key.clone());
        let opts = ClientOptions {
            on_event: Some(EventSink::numbered(move |id, payload| {
                let mut door = lock(&d);
                match (door.open, weak.upgrade()) {
                    (Some(shell), Some(me)) => me.target_event(&k, shell, id, payload),
                    (None, Some(_)) if door.held.len() < MAX_HELD => {
                        door.held.push((id, payload.to_vec()));
                        true
                    }
                    _ => false,
                }
            })),
            accepts: vec![
                caps::SHELL_STREAM.to_owned(),
                caps::SHELL_PANELS.to_owned(),
                caps::SHELL_SWITCH.to_owned(),
                caps::SHELL_ACK.to_owned(),
            ],
            ..self.inner.opts.client_options()
        };
        let reader = IntroReader::new(reader, Arc::clone(&intro));
        let conn =
            Connection::connect_with(reader, writer, opts, &ChannelCtl(Arc::clone(ch))).ok()?;
        let intro = lock(&intro).take().filter(|i| valid_user(&i.user))?;
        Some((conn, intro, door))
    }
}

impl Inner {
    /// Stores a bridge that is up, reports it and lets its events through. `None`: the connection it belongs to is
    /// gone.
    #[allow(clippy::too_many_arguments)]
    fn register(
        self: &Arc<Self>,
        key: &ConnectionKey,
        epoch: u64,
        session: &str,
        ready: &Ready,
        intro: Intro,
        mut link: Link,
        door: &Mutex<Door>,
    ) -> Option<()> {
        // Always before `slots` (as in the event sink).
        let mut door = lock(door);
        let ch = Arc::clone(&link.channel);
        let run_as = RunAs::new(
            intro.user,
            match intro.via {
                SwitchVia::Sudo => Via::Sudo,
                SwitchVia::Su => Via::Su,
            },
        );
        let (shell, generation) = {
            let mut slots = lock(&self.slots);
            let slot = slots.get_mut(key).filter(|s| s.epoch == epoch)?;
            // One count with the user's own helpers: views see every change of what serves them.
            let a = slot
                .as_users
                .entry(run_as.clone())
                .or_insert_with(AsSlot::new);
            let generation = a.next_generation();
            link.generation = generation;
            let known = slot.shells.iter().position(|s| {
                s.socket == ready.socket && s.uid == ready.uid && s.session == session
            });
            let at = known.unwrap_or_else(|| {
                make_room(&mut slot.shells);
                slot.shells.push(Shell {
                    id: TargetShellId(SHELLS.fetch_add(1, Ordering::Relaxed)),
                    session: session.to_owned(),
                    socket: ready.socket.clone(),
                    uid: ready.uid,
                    run_as: run_as.clone(),
                    event: 0,
                    link: None,
                    generation,
                });
                slot.shells.len() - 1
            });
            let s = &mut slot.shells[at];
            s.run_as = run_as;
            s.generation = generation;
            s.drop_link();
            s.link = Some(link);
            (s.public(), generation)
        };
        self.changed.notify_all();
        let id = shell.id;
        self.push_event(HelperEvent::Target {
            key: key.clone(),
            shell,
            change: TargetShellChange::Up,
        });
        for (event, payload) in std::mem::take(&mut door.held) {
            self.target_event(key, id, event, &payload);
        }
        door.open = Some(id);
        drop(door);
        self.wake();

        let (me, key) = (Arc::clone(self), key.clone());
        let _ = std::thread::Builder::new()
            .name("tangram-bridge-monitor".into())
            .spawn(move || {
                let exit = loop {
                    if let Some(e) = ch.wait_exit(MONITOR_LOOK) {
                        break e;
                    }
                    if me.bridge_given_up(&key, id, generation) {
                        ch.close();
                    }
                };
                me.bridge_over(&key, id, generation, &exit);
            });
        Some(())
    }

    /// Whether the connection of a stored bridge ended while its channel is still there (keepalive).
    fn bridge_given_up(&self, key: &ConnectionKey, id: TargetShellId, generation: u64) -> bool {
        lock(&self.slots)
            .get(key)
            .and_then(|s| s.shells.iter().find(|t| t.id == id))
            .and_then(|t| t.link.as_ref())
            .is_some_and(|l| l.generation == generation && l.conn.is_closed())
    }

    /// The channel of a bridge ended.
    fn bridge_over(&self, key: &ConnectionKey, id: TargetShellId, generation: u64, exit: &Exit) {
        let shell = {
            let mut slots = lock(&self.slots);
            let Some(slot) = slots.get_mut(key) else {
                return;
            };
            // A newer bridge took over: nothing changed for the program.
            let Some(at) = slot
                .shells
                .iter()
                .position(|s| s.id == id && s.generation == generation)
            else {
                return;
            };
            slot.shells[at].drop_link();
            // `bridge_exit::CUT` and every end of the channel itself say nothing about the shell.
            if *exit == Exit::Code(0) {
                (slot.shells.remove(at).public(), TargetShellChange::Ended)
            } else {
                (slot.shells[at].public(), TargetShellChange::Lost)
            }
        };
        self.changed.notify_all();
        self.push_event(HelperEvent::Target {
            key: key.clone(),
            shell: shell.0,
            change: shell.1,
        });
        self.wake();
    }

    /// An event of the shell `id`. `false`: not taken now, the helper shall send it again.
    fn target_event(
        &self,
        key: &ConnectionKey,
        id: TargetShellId,
        number: u64,
        payload: &[u8],
    ) -> bool {
        // Without a number or a meaning it would not get better the next time.
        let (Ok(event), true) = (ShellEvent::from_bytes(payload), number != 0) else {
            return true;
        };
        {
            let mut slots = lock(&self.slots);
            let Some(shell) = slots
                .get_mut(key)
                .and_then(|s| s.shells.iter_mut().find(|t| t.id == id))
            else {
                return false;
            };
            if number <= shell.event {
                return true;
            }
            if !self.queue_shell_event(key, event, Some(shell.public())) {
                return false;
            }
            shell.event = number;
        }
        self.wake();
        true
    }
}

/// Forgets the oldest shell without a bridge if there are too many, else the oldest one.
fn make_room(shells: &mut Vec<Shell>) {
    if shells.len() >= MAX_SHELLS {
        let at = shells.iter().position(|s| s.link.is_none()).unwrap_or(0);
        shells.remove(at).drop_link();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn ready(n: u64) -> Ready {
        Ready {
            socket: format!("/tmp/tangram-tts.{n:016x}/b.sock"),
            uid: 0,
            secret: "0".repeat(64),
        }
    }

    #[test]
    fn markers_wait_in_order_and_only_as_long_as_their_secret_lives() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        q.add(t0, ready(1));
        q.add(t0, ready(2));
        // A newer marker of the same shell makes the older one void.
        q.add(t0, ready(1));
        assert_eq!(q.next(t0), Some(ready(2)));
        assert_eq!(q.next(t0), Some(ready(1)));
        assert_eq!(q.next(t0), None);
        q.add(t0, ready(3));
        assert_eq!(q.next(t0 + SECRET_LIFE), None);
        for n in 0..10 {
            q.add(t0, ready(n));
        }
        assert_eq!(q.markers.len(), MAX_WAITING);
        assert_eq!(q.next(t0), Some(ready(6)));
    }

    #[test]
    fn a_flood_of_markers_opens_few_bridges() {
        let t0 = Instant::now();
        let mut q = Queue::default();
        let opened = (0..1000)
            .filter(|n| {
                q.add(t0, ready(*n));
                q.next(t0).is_some()
            })
            .count();
        assert_eq!(opened, MAX_OPENS);
        let later = t0 + OPENS_WINDOW + Duration::from_secs(1);
        q.add(later, ready(1));
        assert!(q.next(later).is_some());
    }

    #[test]
    fn the_line_before_the_protocol_is_read_however_it_arrives() {
        struct Bits<'a>(&'a [u8], usize);
        impl Read for Bits<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.1.min(self.0.len()).min(buf.len());
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let read = |text: &[u8], step: usize| {
            let cell = Arc::new(Mutex::new(None));
            let mut out = Vec::new();
            let r = IntroReader::new(Bits(text, step), Arc::clone(&cell)).read_to_end(&mut out);
            let intro = lock(&cell).take();
            (r.is_ok(), intro.map(|i| i.user), out)
        };
        for step in [1, 5, 4096] {
            let (ok, user, out) = read(b"TANGRAM-BRIDGE 1 su ora\n\0rest\nof it", step);
            assert!(ok && user.as_deref() == Some("ora") && out == b"\0rest\nof it");
            // The end before the line is the end of the stream; anything else is an error.
            assert_eq!(read(b"TANGRAM-BR", step), (true, None, Vec::new()));
            assert_eq!(read(b"motd\n\0rest", step), (false, None, Vec::new()));
            assert_eq!(read(&[b'x'; 5000], step), (false, None, Vec::new()));
        }
    }
}
