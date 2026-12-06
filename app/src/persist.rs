//! State across restarts: the session (windows with their bounds, tabs, layout, shell,
//! directory and zoom of every block) and the text of every terminal, saved with
//! `tangram_state` in the background and restored at start.
//!
//! - The session is handed to the writer whenever it differs from the last one (checked at the
//!   end of every frame; the writer coalesces and writes at most once per second).
//! - Terminal text is saved every [`TEXT_INTERVAL`] for blocks whose content changed, and for
//!   all changed blocks when the program ends ([`Persist::shutdown`], before the shells end).
//! - Scrollback files of closed blocks are pruned when blocks disappear.
//! - A second instance (state folder locked) does not restore and does not save.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::state_text::{error_text, notice_text};
use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use tangram_config::Settings;
use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, Session, WindowBounds, WindowId};
use tangram_state::{DEFAULT_SCROLLBACK_LIMIT, StateStore, StateWriter};
use tangram_term::{History, Terminal};

/// How often changed terminal text is saved.
pub(crate) const TEXT_INTERVAL: Duration = Duration::from_secs(30);
/// How long the program waits for the last write when it ends.
#[cfg(not(test))]
const FLUSH_TIMEOUT: Duration = Duration::from_secs(3);
/// Tests wait for the writer thread as long as it takes: every write ends in `fsync`, which can
/// take many seconds when the whole workspace test run hammers the disk. The 3 s limit only makes
/// sense for the user waiting at program exit; a test that times out there is flaky, not wrong
/// (a dead writer thread is still reported at once, because the channel send fails).
#[cfg(test)]
const FLUSH_TIMEOUT: Duration = Duration::from_secs(120);
/// Saved bytes per scrollback line allowed before the oldest lines are cut (the line limit is
/// `terminal.scrollback_lines`; this is only a safety cap for very long lines).
const BYTES_PER_LINE: usize = 256;
/// Smallest window that is restored as saved (smaller values fall back to the defaults).
const MIN_WINDOW: Vec2 = vec2(300.0, 200.0);
const MAX_WINDOW: f32 = 10_000.0;

/// What was loaded at start.
#[derive(Debug, Default)]
pub(crate) struct Restored {
    /// The session to show; empty if nothing is restored (new window as usual).
    pub session: Session,
    /// Saved text per block of `session`.
    pub texts: BTreeMap<BlockId, String>,
    /// Hints for the user: broken file, repairs, second instance, errors.
    pub notices: Vec<Text>,
}

/// Saving in the background.
pub(crate) struct Persist {
    writer: Option<StateWriter>,
    /// Last session given to the writer.
    saved: Option<Session>,
    /// Blocks of the session at the last prune.
    known_blocks: BTreeSet<BlockId>,
    /// Content version of each terminal when its text was last saved (or restored).
    versions: BTreeMap<BlockId, u64>,
    last_text_save: Instant,
    /// `shutdown` ran.
    finished: bool,
}

/// Per-block byte limit for saved text, derived from `terminal.scrollback_lines`.
pub(crate) fn scrollback_byte_limit(settings: &Settings) -> usize {
    let lines = usize::try_from(settings.terminal.scrollback_lines).unwrap_or(usize::MAX);
    lines
        .saturating_mul(BYTES_PER_LINE)
        .max(DEFAULT_SCROLLBACK_LIMIT)
}

/// Lines of text saved per terminal: the scrollback plus the screen.
pub(crate) fn export_lines(settings: &Settings, term: &Terminal) -> usize {
    usize::try_from(settings.terminal.scrollback_lines)
        .unwrap_or(usize::MAX)
        .saturating_add(usize::from(term.size().rows))
}

impl Persist {
    /// Opens the state folder, loads what is to be restored and starts the writer.
    pub fn open(state_dir: &Path, settings: &Settings) -> (Self, Restored) {
        let mut restored = Restored::default();
        let mut persist = Self {
            writer: None,
            saved: None,
            known_blocks: BTreeSet::new(),
            versions: BTreeMap::new(),
            last_text_save: Instant::now(),
            finished: false,
        };
        let mut store = match StateStore::open(state_dir) {
            Ok(s) => s,
            Err(e) => {
                restored
                    .notices
                    .push(t::app::state_unusable(error_text(&e)));
                return (persist, restored);
            }
        };
        store.set_scrollback_limit(scrollback_byte_limit(settings));
        if let Some(n) = store.in_use_notice() {
            // The other instance shows (and saves) that session; start fresh here.
            restored.notices.push(notice_text(&n));
            return (persist, restored);
        }
        if settings.window.restore_session {
            match store.load_session() {
                Ok(out) => {
                    restored.notices.extend(out.notices.iter().map(notice_text));
                    for id in out.session.blocks.keys() {
                        if let Some(text) = store.load_scrollback(*id) {
                            restored.texts.insert(*id, text);
                        }
                    }
                    restored.session = out.session;
                }
                Err(e) => restored
                    .notices
                    .push(t::app::session_not_loaded(error_text(&e))),
            }
        }
        if store.is_writable() {
            persist.known_blocks = restored.session.blocks.keys().copied().collect();
            persist.writer = Some(StateWriter::spawn(store));
        } else {
            restored.notices.push(t::app::state_not_saved());
        }
        (persist, restored)
    }

    /// Remembers the content version of a terminal that was just started (its restored text
    /// needs no saving until something new appears).
    /// Whether this instance saves the state (it owns the lock of the state folder).
    pub fn is_writable(&self) -> bool {
        self.writer.is_some()
    }

    pub fn started(&mut self, id: BlockId, term: &Terminal) {
        self.versions.insert(id, term.content_version());
    }

    /// End of a frame: saves a changed session, prunes closed blocks, saves changed text every
    /// [`TEXT_INTERVAL`]. Returns error texts to show and when to look again (unsaved text).
    pub fn tick<'a>(
        &mut self,
        now: Instant,
        session: &Session,
        terms: impl Iterator<Item = (BlockId, &'a Terminal)> + Clone,
        settings: &Settings,
    ) -> (Vec<Text>, Option<Duration>) {
        if self.writer.is_none() || self.finished {
            return (Vec::new(), None);
        }
        self.save_session(session);
        let due = now.saturating_duration_since(self.last_text_save) >= TEXT_INTERVAL;
        if due {
            self.save_texts(terms.clone(), settings);
            self.last_text_save = now;
        }
        let wait = self
            .has_unsaved(terms)
            .then(|| (self.last_text_save + TEXT_INTERVAL).saturating_duration_since(now));
        (self.errors(), wait)
    }

    /// The program ends: saves session and text (while the shells still run) and waits for the
    /// writer. Runs once; later calls do nothing.
    pub fn shutdown<'a>(
        &mut self,
        session: &Session,
        terms: impl Iterator<Item = (BlockId, &'a Terminal)> + Clone,
        settings: &Settings,
    ) {
        if self.finished {
            return;
        }
        self.save_session(session);
        self.save_texts(terms, settings);
        self.finished = true;
        if let Some(w) = &self.writer {
            w.flush_blocking(FLUSH_TIMEOUT);
        }
    }

    fn save_session(&mut self, session: &Session) {
        let Some(writer) = &self.writer else {
            return;
        };
        if self.saved.as_ref() != Some(session) {
            writer.save_session(session);
            self.saved = Some(session.clone());
        }
        let blocks: BTreeSet<BlockId> = session.blocks.keys().copied().collect();
        if blocks_removed(&self.known_blocks, &blocks) {
            writer.prune(blocks.iter().copied().collect());
            self.versions.retain(|id, _| blocks.contains(id));
        }
        self.known_blocks = blocks;
    }

    fn save_texts<'a>(
        &mut self,
        terms: impl Iterator<Item = (BlockId, &'a Terminal)>,
        settings: &Settings,
    ) {
        let Some(writer) = &self.writer else {
            return;
        };
        for (id, term) in terms {
            let version = term.content_version();
            if needs_save(&self.versions, id, version) {
                writer.save_scrollback(id, term.export_text(export_lines(settings, term)));
                self.versions.insert(id, version);
            }
        }
    }

    fn has_unsaved<'a>(&self, mut terms: impl Iterator<Item = (BlockId, &'a Terminal)>) -> bool {
        terms.any(|(id, t)| needs_save(&self.versions, id, t.content_version()))
    }

    fn errors(&self) -> Vec<Text> {
        self.writer
            .as_ref()
            .map(|w| {
                w.take_errors()
                    .into_iter()
                    .map(|e| t::app::state_save_failed(error_text(&e)))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The blocks of a session window that need a terminal at start, with their rectangle in
/// `area` (all tabs, in tab order; a magnified block counts with its place in the layout).
pub(crate) fn window_blocks(
    session: &Session,
    window: WindowId,
    area: tangram_layout::Rect,
    gap: f32,
) -> Vec<(BlockId, tangram_layout::Rect)> {
    session
        .window(window)
        .map(|w| {
            w.tabs
                .iter()
                .flat_map(|t| t.layout.compute(area, gap).0)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a block's text changed since it was last saved.
fn needs_save(versions: &BTreeMap<BlockId, u64>, id: BlockId, version: u64) -> bool {
    versions.get(&id) != Some(&version)
}

/// Whether a block of `before` is gone in `now` (its scrollback file can go).
fn blocks_removed(before: &BTreeSet<BlockId>, now: &BTreeSet<BlockId>) -> bool {
    before.iter().any(|b| !now.contains(b))
}

/// What a restored terminal shows above the new shell: the saved text and the separator line
/// with the restore time. `None` if there is no text.
pub(crate) fn history(text: Option<String>, separator: &str) -> Option<History> {
    let text = text?;
    if text.trim().is_empty() {
        return None;
    }
    Some(History::new(text, separator))
}

/// The separator line under restored text (`── restored MM/DD HH:MM ──`). Written into the terminal
/// once, so it is resolved here (terminal content).
pub(crate) fn separator(t: LocalTime) -> String {
    let two = |n: u16| format!("{n:02}");
    t::app::restored(two(t.day), two(t.hour), two(t.minute), two(t.month)).resolve()
}

/// Date and time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalTime {
    pub day: u16,
    pub month: u16,
    pub hour: u16,
    pub minute: u16,
}

/// The current local time.
#[cfg(windows)]
pub(crate) fn local_now() -> LocalTime {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime only writes the SYSTEMTIME it is given.
    let st = unsafe {
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        st
    };
    LocalTime {
        day: st.wDay,
        month: st.wMonth,
        hour: st.wHour,
        minute: st.wMinute,
    }
}

/// The current local time (the machine's time zone, read from the TZif file by `tangram_fs::localtime`).
#[cfg(not(windows))]
pub(crate) fn local_now() -> LocalTime {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let local = tangram_fs::localtime::to_local_secs(i64::try_from(secs).unwrap_or(0));
    utc_time(u64::try_from(local).unwrap_or(0))
}

/// Day, month, hour and minute of a Unix time (UTC).
#[cfg_attr(windows, allow(dead_code))]
fn utc_time(secs: u64) -> LocalTime {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    // Civil date from days since 1970-01-01 (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    LocalTime {
        day: day as u16,
        month: month as u16,
        hour: (rem / 3600) as u16,
        minute: (rem % 3600 / 60) as u16,
    }
}

/// Bounds to save for a window from what egui reports this frame. While minimized nothing
/// changes; while maximized the last normal bounds stay and only the flag is set.
pub(crate) fn bounds_from(
    old: Option<WindowBounds>,
    outer: Option<Rect>,
    inner: Option<Rect>,
    scale: f32,
    maximized: bool,
    minimized: bool,
) -> Option<WindowBounds> {
    if minimized {
        return old;
    }
    match (maximized, old) {
        (true, Some(b)) => Some(WindowBounds {
            maximized: true,
            ..b
        }),
        _ => current(outer, inner, scale, maximized).or(old),
    }
}

/// [`bounds_from`] where the system does not tell where windows are (Wayland): the inner `size`
/// (points) and the maximized state are kept, `x`/`y` stay as they were (they are not used there).
pub(crate) fn bounds_without_position(
    old: Option<WindowBounds>,
    size: Option<Vec2>,
    scale: f32,
    maximized: bool,
    minimized: bool,
) -> Option<WindowBounds> {
    if minimized {
        return old;
    }
    if let (true, Some(b)) = (maximized, old) {
        return Some(WindowBounds {
            maximized: true,
            ..b
        });
    }
    let size = size.filter(|s| {
        s.x.is_finite() && s.y.is_finite() && scale.is_finite() && s.x > 0.0 && s.y > 0.0
    });
    let Some(size) = size else {
        return old;
    };
    Some(WindowBounds {
        x: old.map_or(0.0, |b| b.x),
        y: old.map_or(0.0, |b| b.y),
        width: size.x,
        height: size.y,
        scale,
        maximized,
    })
}

fn current(
    outer: Option<Rect>,
    inner: Option<Rect>,
    scale: f32,
    maximized: bool,
) -> Option<WindowBounds> {
    let (outer, inner) = (outer?, inner?);
    let ok = [
        outer.min.x,
        outer.min.y,
        inner.width(),
        inner.height(),
        scale,
    ]
    .iter()
    .all(|v| v.is_finite());
    (ok && inner.width() > 0.0 && inner.height() > 0.0).then_some(WindowBounds {
        x: outer.min.x,
        y: outer.min.y,
        width: inner.width(),
        height: inner.height(),
        scale,
        maximized,
    })
}

/// How a restored window is created: inner size, outer position (if it is still on a screen)
/// and whether it is maximized. `default_size` is used without (usable) bounds.
pub(crate) fn window_placement(
    bounds: Option<&WindowBounds>,
    default_size: Vec2,
    on_screen: impl FnOnce(Pos2) -> bool,
) -> (Vec2, Option<Pos2>, bool) {
    let Some(b) = bounds else {
        return (default_size, None, false);
    };
    let finite = [b.x, b.y, b.width, b.height].iter().all(|v| v.is_finite());
    if !finite {
        return (default_size, None, false);
    }
    let size = if b.width >= MIN_WINDOW.x && b.height >= MIN_WINDOW.y {
        vec2(b.width.min(MAX_WINDOW), b.height.min(MAX_WINDOW))
    } else {
        default_size
    };
    // A point of the title bar must be on a screen, else the OS places the window.
    let scale = if b.scale > 0.0 { b.scale } else { 1.0 };
    let grip = pos2(
        (b.x + (size.x / 2.0).min(100.0)) * scale,
        (b.y + 10.0) * scale,
    );
    let pos = on_screen(grip).then_some(pos2(b.x, b.y));
    (size, pos, b.maximized)
}

/// Whether a point (physical screen pixels) is on one of the monitors.
#[cfg(windows)]
pub(crate) fn point_on_screen(p: Pos2) -> bool {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint};
    let pt = POINT {
        x: p.x.round() as i32,
        y: p.y.round() as i32,
    };
    // SAFETY: plain query without pointers.
    let monitor = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONULL) };
    !monitor.is_null()
}

/// X11: on one of the monitors (RandR/Xinerama, x11.rs). Wayland: never – a client cannot place
/// its windows there, so no position is set (the compositor places the window).
#[cfg(target_os = "linux")]
pub(crate) fn point_on_screen(p: Pos2) -> bool {
    match crate::winsys::current() {
        crate::winsys::WinSys::X11 => crate::x11::monitors().iter().any(|m| m.contains(p)),
        crate::winsys::WinSys::Wayland => false,
        _ => true,
    }
}

/// Without a monitor query every position is accepted.
#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn point_on_screen(_p: Pos2) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::{BlockSpec, Direction};

    fn temp_dir(name: &str) -> tangram_testutil::TestDir {
        tangram_testutil::TestDir::new(&format!("app-{name}"))
    }

    fn settings(restore: bool) -> Settings {
        let mut s = Settings::default();
        s.window.restore_session = restore;
        s
    }

    /// A session with two windows; the second has an empty tab.
    fn sample() -> Session {
        let mut s = Session::new();
        let w1 = s.new_window(Some("Tab 1"), BlockSpec::terminal("powershell"));
        s.split_block(w1.block, Direction::Right, BlockSpec::terminal("cmd"))
            .unwrap();
        let w2 = s.new_window(Some("Tab 1"), BlockSpec::terminal("git-bash"));
        let (_, b) = s
            .add_tab(w2.window, Some("Tab 2"), BlockSpec::terminal("cmd"), false)
            .unwrap();
        s.close_block(b).unwrap();
        s.window_mut(w2.window).unwrap().bounds = Some(WindowBounds {
            x: 10.0,
            y: 20.0,
            width: 800.0,
            height: 500.0,
            scale: 1.5,
            maximized: false,
        });
        s
    }

    #[test]
    fn restores_session_and_texts_per_block() {
        let dir = temp_dir("restore");
        let session = sample();
        let blocks: Vec<BlockId> = session.blocks.keys().copied().collect();
        {
            let store = StateStore::open(&dir).unwrap();
            store.save_session(&session).unwrap();
            store
                .save_scrollback(blocks[0], "PS C:\\> dir\nfoo")
                .unwrap();
            store.save_scrollback(blocks[2], "$ ls").unwrap();
            // A file of a block that no longer exists is not loaded.
            store.save_scrollback(BlockId(999), "old").unwrap();
        }
        let (persist, r) = Persist::open(&dir, &settings(true));
        assert!(r.notices.is_empty(), "{:?}", r.notices);
        assert_eq!(r.session, session);
        assert_eq!(r.session.windows.len(), 2);
        // The empty tab is still there.
        assert!(r.session.windows[1].tabs[1].blocks().is_empty());
        assert_eq!(r.texts.len(), 2);
        assert_eq!(r.texts[&blocks[0]], "PS C:\\> dir\nfoo");
        assert_eq!(r.texts[&blocks[2]], "$ ls");
        assert!(!r.texts.contains_key(&blocks[1]));
        assert!(persist.writer.is_some());
        drop(persist);

        // Switched off: fresh start, but the state stays saved.
        let (persist, r) = Persist::open(&dir, &settings(false));
        assert!(r.session.windows.is_empty());
        assert!(r.texts.is_empty());
        assert!(persist.writer.is_some());
        drop(persist);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saves_on_change_prunes_closed_blocks_and_second_instance_is_read_only() {
        let dir = temp_dir("save");
        let mut session = sample();
        let (mut persist, r) = Persist::open(&dir, &settings(true));
        assert!(r.session.windows.is_empty());
        persist.shutdown(&session, std::iter::empty(), &settings(true));
        // Once only.
        session.windows.clear();
        persist.shutdown(&session, std::iter::empty(), &settings(true));

        // A second instance while the first still runs: notice, nothing restored, no writer.
        let (second, r2) = Persist::open(&dir, &settings(true));
        assert!(second.writer.is_none());
        assert!(r2.session.windows.is_empty());
        assert_eq!(r2.notices.len(), 1);
        assert!(
            r2.notices[0]
                .resolve_in(tangram_i18n::Lang::De)
                .contains("anderen Instanz"),
            "{:?}",
            r2.notices
        );
        drop(second);
        drop(persist);

        let (mut persist, r) = Persist::open(&dir, &settings(true));
        let mut session = r.session;
        assert_eq!(session, sample());
        let mut ids = session.blocks.keys().copied();
        let (gone, kept) = (ids.next().unwrap(), ids.next().unwrap());
        let writer = persist.writer.as_ref().unwrap();
        writer.save_scrollback(gone, "gone".into());
        writer.save_scrollback(kept, "kept".into());
        assert!(writer.flush_blocking(FLUSH_TIMEOUT));
        // Prune only after a block was closed.
        let (errors, wait) = persist.tick(
            Instant::now(),
            &session,
            std::iter::empty(),
            &settings(true),
        );
        assert!(errors.is_empty() && wait.is_none());
        session.close_block(gone).unwrap();
        persist.tick(
            Instant::now(),
            &session,
            std::iter::empty(),
            &settings(true),
        );
        persist.shutdown(&session, std::iter::empty(), &settings(true));
        drop(persist);
        let (_p, r) = Persist::open(&dir, &settings(true));
        assert!(!r.session.blocks.contains_key(&gone));
        assert_eq!(r.session, session);
        assert_eq!(r.texts.get(&kept).map(String::as_str), Some("kept"));
        let store = _p.writer.as_ref().unwrap().store();
        assert_eq!(store.load_scrollback(gone), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn broken_session_file_gives_a_notice() {
        let dir = temp_dir("broken");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session.json"), "{ not json").unwrap();
        let (_p, r) = Persist::open(&dir, &settings(true));
        assert!(r.session.windows.is_empty());
        assert!(!r.notices.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_block_gets_one_terminal_in_its_window() {
        let mut s = sample();
        // A magnified block does not hide the others.
        let w1 = s.windows[0].id;
        let first_tab = s.windows[0].tabs[0].id;
        let magnified = s.windows[0].tabs[0].blocks()[0];
        s.tab_mut(first_tab)
            .unwrap()
            .set_magnified(Some(magnified))
            .unwrap();
        let area = tangram_layout::Rect::new(0.0, 0.0, 1000.0, 600.0);
        let mut all = Vec::new();
        for w in &s.windows {
            let got = window_blocks(&s, w.id, area, 4.0);
            let expected: Vec<BlockId> = w.tabs.iter().flat_map(|t| t.blocks()).collect();
            let ids: Vec<BlockId> = got.iter().map(|(b, _)| *b).collect();
            assert_eq!(ids, expected);
            all.extend(ids);
        }
        // Each block of the session exactly once.
        all.sort();
        let specs: Vec<BlockId> = s.blocks.keys().copied().collect();
        assert_eq!(all, specs);
        // Split blocks get their part of the area.
        let got = window_blocks(&s, w1, area, 4.0);
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|(_, r)| r.w < 520.0 && r.h == 600.0));
        assert!(window_blocks(&s, WindowId(4242), area, 4.0).is_empty());
    }

    #[test]
    fn change_detection() {
        let mut v = BTreeMap::new();
        assert!(needs_save(&v, BlockId(1), 0));
        v.insert(BlockId(1), 5);
        assert!(!needs_save(&v, BlockId(1), 5));
        assert!(needs_save(&v, BlockId(1), 6));
        let a: BTreeSet<_> = [BlockId(1), BlockId(2)].into();
        let b: BTreeSet<_> = [BlockId(1), BlockId(2), BlockId(3)].into();
        assert!(!blocks_removed(&a, &b));
        assert!(blocks_removed(&b, &a));
    }

    #[test]
    fn history_and_separator() {
        assert_eq!(history(None, "x"), None);
        assert_eq!(history(Some(" \n ".into()), "x"), None);
        assert_eq!(
            history(Some("a\nb".into()), "sep"),
            Some(History::new("a\nb", "sep"))
        );
        let t = LocalTime {
            day: 7,
            month: 3,
            hour: 9,
            minute: 5,
        };
        assert_eq!(
            tangram_i18n::with_language(tangram_i18n::Lang::De, || separator(t)),
            "── wiederhergestellt 07.03. 09:05 ──"
        );
        assert_eq!(
            tangram_i18n::with_language(tangram_i18n::Lang::En, || separator(t)),
            "── restored 03/07 09:05 ──"
        );
        // 2026-11-27 14:03 UTC.
        assert_eq!(
            utc_time(1_795_788_180),
            LocalTime {
                day: 27,
                month: 11,
                hour: 14,
                minute: 3
            }
        );
        assert_eq!(utc_time(0).month, 1);
    }

    #[test]
    fn byte_limit_follows_scrollback_setting() {
        let mut s = Settings::default();
        s.terminal.scrollback_lines = 100_000;
        assert_eq!(scrollback_byte_limit(&s), 100_000 * BYTES_PER_LINE);
        s.terminal.scrollback_lines = 10;
        assert_eq!(scrollback_byte_limit(&s), DEFAULT_SCROLLBACK_LIMIT);
    }

    #[test]
    fn bounds_follow_the_window_except_minimized_and_maximized() {
        let outer = Rect::from_min_size(pos2(100.0, 50.0), vec2(816.0, 539.0));
        let inner = Rect::from_min_size(pos2(108.0, 81.0), vec2(800.0, 500.0));
        let b = bounds_from(None, Some(outer), Some(inner), 1.5, false, false).unwrap();
        assert_eq!(
            b,
            WindowBounds {
                x: 100.0,
                y: 50.0,
                width: 800.0,
                height: 500.0,
                scale: 1.5,
                maximized: false
            }
        );
        // Minimized (Windows reports -32000): unchanged.
        let far = Rect::from_min_size(pos2(-32000.0, -32000.0), vec2(160.0, 28.0));
        assert_eq!(
            bounds_from(Some(b), Some(far), Some(far), 1.5, false, true),
            Some(b)
        );
        // Maximized: the normal bounds stay.
        let m = bounds_from(Some(b), Some(far), Some(far), 1.5, true, false).unwrap();
        assert!(m.maximized);
        assert_eq!((m.x, m.width), (100.0, 800.0));
        // Unknown rectangles keep the old value.
        assert_eq!(bounds_from(Some(b), None, None, 1.0, false, false), Some(b));
        assert_eq!(bounds_from(None, None, None, 1.0, false, false), None);
    }

    #[test]
    fn without_positions_size_and_maximized_are_kept() {
        // Wayland: no rectangles, only the size of the content.
        let b = bounds_without_position(None, Some(vec2(800.0, 600.0)), 2.0, false, false).unwrap();
        assert_eq!(
            (b.x, b.y, b.width, b.height, b.scale, b.maximized),
            (0.0, 0.0, 800.0, 600.0, 2.0, false)
        );
        // A position saved earlier (e.g. under X11) stays as it is.
        let old = WindowBounds {
            x: 300.0,
            y: 200.0,
            ..b
        };
        let n = bounds_without_position(Some(old), Some(vec2(900.0, 700.0)), 2.0, false, false)
            .unwrap();
        assert_eq!((n.x, n.y, n.width, n.height), (300.0, 200.0, 900.0, 700.0));
        // Maximized: the normal size stays, the flag is set; minimized or unknown: unchanged.
        let m =
            bounds_without_position(Some(n), Some(vec2(2000.0, 1200.0)), 2.0, true, false).unwrap();
        assert_eq!((m.width, m.maximized), (900.0, true));
        assert_eq!(
            bounds_without_position(Some(n), Some(vec2(1.0, 1.0)), 2.0, false, true),
            Some(n)
        );
        assert_eq!(
            bounds_without_position(Some(n), None, 2.0, false, false),
            Some(n)
        );
        assert_eq!(
            bounds_without_position(None, Some(vec2(0.0, 600.0)), 1.0, false, false),
            None
        );
    }

    #[test]
    fn a_restored_window_without_a_screen_gets_no_position() {
        // Wayland answers "not on a screen" for every point: size and maximized only.
        let b = WindowBounds {
            x: 300.0,
            y: 200.0,
            width: 900.0,
            height: 700.0,
            scale: 1.0,
            maximized: true,
        };
        let (size, pos, max) = window_placement(Some(&b), vec2(1000.0, 700.0), |_| false);
        assert_eq!((size, pos, max), (vec2(900.0, 700.0), None, true));
    }

    #[test]
    fn placement_checks_size_and_screen() {
        let default = vec2(1100.0, 700.0);
        assert_eq!(
            window_placement(None, default, |_| true),
            (default, None, false)
        );
        let b = WindowBounds {
            x: 100.0,
            y: 50.0,
            width: 800.0,
            height: 500.0,
            scale: 2.0,
            maximized: true,
        };
        let mut seen = None;
        let (size, pos, max) = window_placement(Some(&b), default, |p| {
            seen = Some(p);
            true
        });
        assert_eq!(
            (size, pos, max),
            (vec2(800.0, 500.0), Some(pos2(100.0, 50.0)), true)
        );
        // The title bar point is checked in physical pixels.
        assert_eq!(seen, Some(pos2(400.0, 120.0)));
        // Off screen: the OS places it, the size stays.
        let (size, pos, _) = window_placement(Some(&b), default, |_| false);
        assert_eq!((size, pos), (vec2(800.0, 500.0), None));
        // Unusable sizes fall back to the default.
        let tiny = WindowBounds { width: 10.0, ..b };
        assert_eq!(window_placement(Some(&tiny), default, |_| true).0, default);
        let nan = WindowBounds { x: f32::NAN, ..b };
        assert_eq!(
            window_placement(Some(&nan), default, |_| true),
            (default, None, false)
        );
    }
}
