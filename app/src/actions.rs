//! Actions bound to keys: parsing the action IDs of `tangram-config` and the chord state
//! machine (`Ctrl+Shift+S` then an arrow key, 2 s time limit, Escape cancels).

use std::time::Instant;

use tangram_config::{CHORD_TIMEOUT, Key, KeyCombo, Keymap, Lookup, Modifiers};
use tangram_layout::Direction;

use crate::keys::combo_without_shift;

/// What a bound action does in the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// New terminal block where it fits best (`block:new`).
    NewBlock,
    /// Split the focused block, new block on this side.
    Split(Direction),
    CloseBlock,
    Magnify,
    /// Focus block number 1..9.
    FocusNumber(usize),
    /// Focus the neighbour in a direction.
    Focus(Direction),
    Copy,
    Paste,
    Clear,
    ScrollTop,
    ScrollBottom,
    PageUp,
    PageDown,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    NewTab,
    CloseTab,
    RenameTab,
    NextTab,
    PrevTab,
    /// Activate tab number 1..9 of the window.
    GotoTab(usize),
    NewWindow,
    /// End the program, keeping all windows for the next start (`app:quit`).
    Quit,
    /// Open the app menu of the window (`app:menu`).
    Menu,
    /// Show or hide the widget sidebar (`app:sidebar`).
    Sidebar,
    /// Full screen on/off for the window (`window:fullscreen`).
    Fullscreen,
    /// Full screen of the focused RDP block on/off (`block:rdp-fullscreen`, `rdpfull.rs`).
    RdpFullscreen,
    /// Choose the shell of the focused block (`block:shell`).
    ChooseShell,
    /// Open (or focus) the connections block of the active tab (`block:connections`).
    Connections,
    /// New directory block next to the active block, in the folder of the active local
    /// terminal, else the home folder (`block:directory`).
    OpenDirectory,
    /// New "System" / "Processes" block next to the active block (`block:system`,
    /// `block:processes`).
    OpenSystem,
    OpenProcesses,
    /// Open (or activate) the settings tab of the window (`app:settings`), optionally at a
    /// section (`app:settings:sidebar`, names: `SectionId::name`).
    Settings(Option<crate::settings::SectionId>),
    /// Open (or focus) the search bar of the focused block (`term:find`).
    Find,
    /// Zoom of the focused block only (`block:zoom-*`).
    BlockZoomIn,
    BlockZoomOut,
    BlockZoomReset,
    /// Inner tabs of the focused file block (`block:file-tab-*`): next, previous, close the active one.
    FileTabNext,
    FileTabPrev,
    FileTabClose,
    /// SSH: close the channel of the focused block only (`conn:end-session`).
    EndSession,
    /// SSH: close the connection of the focused block, all its blocks (`conn:disconnect`).
    Disconnect,
    /// Multiexec of the active tab on/off (`tab:multiexec`).
    Multiexec,
    /// Arrange the blocks of the active tab automatically (`tab:arrange`).
    ArrangeBlocks,
    /// Distribute the blocks of the selected tabs onto new tabs, one per connection (`tab:distribute`).
    DistributeBlocks,
    /// Merge the selected tabs into the first of them (`tab:merge`).
    MergeTabs,
    /// The focused block into a new tab at the end of the bar (`block:to-new-tab`).
    BlockToNewTab,
}

impl Action {
    /// The action for an action ID of the key map; `None` for unknown IDs.
    pub fn from_id(id: &str) -> Option<Action> {
        use Action::*;
        let a = match id {
            "block:new" => NewBlock,
            "block:split-right" => Split(Direction::Right),
            "block:split-down" => Split(Direction::Down),
            "block:split-left" => Split(Direction::Left),
            "block:split-up" => Split(Direction::Up),
            "block:close" => CloseBlock,
            "block:magnify" => Magnify,
            "block:focus-left" => Focus(Direction::Left),
            "block:focus-right" => Focus(Direction::Right),
            "block:focus-up" => Focus(Direction::Up),
            "block:focus-down" => Focus(Direction::Down),
            "term:copy" => Copy,
            "term:paste" => Paste,
            "term:clear" => Clear,
            "term:scroll-top" => ScrollTop,
            "term:scroll-bottom" => ScrollBottom,
            "term:page-up" => PageUp,
            "term:page-down" => PageDown,
            "app:zoom-in" => ZoomIn,
            "app:zoom-out" => ZoomOut,
            "app:zoom-reset" => ZoomReset,
            "tab:new" => NewTab,
            "tab:close" => CloseTab,
            "tab:rename" => RenameTab,
            "tab:next" => NextTab,
            "tab:prev" => PrevTab,
            "window:new" => NewWindow,
            "app:quit" => Quit,
            "app:menu" => Menu,
            "app:sidebar" => Sidebar,
            "app:settings" => Settings(None),
            "window:fullscreen" => Fullscreen,
            "block:rdp-fullscreen" => RdpFullscreen,
            "block:shell" => ChooseShell,
            "term:find" => Find,
            "block:connections" => Connections,
            "block:directory" => OpenDirectory,
            "block:system" => OpenSystem,
            "block:processes" => OpenProcesses,
            "block:zoom-in" => BlockZoomIn,
            "block:zoom-out" => BlockZoomOut,
            "block:zoom-reset" => BlockZoomReset,
            "block:file-tab-next" => FileTabNext,
            "block:file-tab-prev" => FileTabPrev,
            "block:file-tab-close" => FileTabClose,
            "conn:end-session" => EndSession,
            "conn:disconnect" => Disconnect,
            "tab:multiexec" => Multiexec,
            "tab:arrange" => ArrangeBlocks,
            "tab:distribute" => DistributeBlocks,
            "tab:merge" => MergeTabs,
            "block:to-new-tab" => BlockToNewTab,
            _ => {
                if let Some(n) = id.strip_prefix("block:focus-") {
                    return parse_digit(n).map(FocusNumber);
                }
                if let Some(s) = id.strip_prefix("app:settings:") {
                    return crate::settings::SectionId::from_name(s).map(|s| Settings(Some(s)));
                }
                if let Some(n) = id.strip_prefix("tab:goto-") {
                    return parse_digit(n).map(GotoTab);
                }
                return None;
            }
        };
        Some(a)
    }
}

fn parse_digit(s: &str) -> Option<usize> {
    s.parse::<usize>().ok().filter(|n| (1..=9).contains(n))
}

/// Result of a key press for the shortcut handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyOutcome {
    /// The keys completed a binding of this action ID.
    Action(String),
    /// First step of a chord; waiting for the second key.
    Pending,
    /// A pending chord was cancelled (Escape or a key that completes no chord); the key is
    /// consumed.
    Cancelled,
    /// No binding: the key goes to the terminal.
    PassThrough,
}

/// Tracks the first step of a chord.
#[derive(Debug, Default)]
pub struct ChordState {
    pending: Option<(KeyCombo, Instant)>,
}

impl ChordState {
    /// The waiting first step, if any (for a hint in the window).
    pub fn pending(&self) -> Option<KeyCombo> {
        self.pending.map(|(c, _)| c)
    }

    /// When the waiting chord expires.
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.map(|(_, t)| t + CHORD_TIMEOUT)
    }

    /// Drops a chord that waited longer than [`CHORD_TIMEOUT`]. Returns `true` if it did.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self
            .pending
            .is_some_and(|(_, t)| now.saturating_duration_since(t) >= CHORD_TIMEOUT)
        {
            self.pending = None;
            return true;
        }
        false
    }

    /// Cancels a waiting chord (e.g. when the focus moves away).
    pub fn cancel(&mut self) {
        self.pending = None;
    }

    /// Handles a key press.
    pub fn press(&mut self, keymap: &Keymap, combo: KeyCombo, now: Instant) -> KeyOutcome {
        self.expire(now);
        if let Some((first, _)) = self.pending.take() {
            if combo.key == Key::Escape && combo.mods == Modifiers::NONE {
                return KeyOutcome::Cancelled;
            }
            // The second step also matches without modifiers, so Ctrl+Shift may stay held
            // (Ctrl+Shift+S, Ctrl+Shift+ArrowUp works like Ctrl+Shift+S, ArrowUp).
            let bare = KeyCombo {
                mods: Modifiers::NONE,
                key: combo.key,
            };
            for second in [Some(combo), combo_without_shift(combo), Some(bare)]
                .into_iter()
                .flatten()
            {
                if let Lookup::Action(id) = keymap.lookup(&[first, second]) {
                    return KeyOutcome::Action(id.to_owned());
                }
            }
            return KeyOutcome::Cancelled;
        }
        for c in [Some(combo), combo_without_shift(combo)]
            .into_iter()
            .flatten()
        {
            match keymap.lookup(&[c]) {
                Lookup::Action(id) => return KeyOutcome::Action(id.to_owned()),
                Lookup::Pending => {
                    self.pending = Some((c, now));
                    return KeyOutcome::Pending;
                }
                Lookup::NoMatch => {}
            }
        }
        KeyOutcome::PassThrough
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tangram_config::action_defs;

    fn c(s: &str) -> KeyCombo {
        s.parse().unwrap()
    }

    #[test]
    fn every_default_action_is_known() {
        for d in action_defs() {
            assert!(Action::from_id(&d.id).is_some(), "unknown action {}", d.id);
        }
        assert_eq!(
            Action::from_id("block:focus-3"),
            Some(Action::FocusNumber(3))
        );
        assert_eq!(Action::from_id("block:focus-0"), None);
        assert_eq!(
            Action::from_id("block:split-up"),
            Some(Action::Split(Direction::Up))
        );
        assert_eq!(Action::from_id("tab:goto-2"), Some(Action::GotoTab(2)));
        assert_eq!(Action::from_id("tab:goto-0"), None);
        assert_eq!(Action::from_id("window:new"), Some(Action::NewWindow));
        assert_eq!(Action::from_id("app:quit"), Some(Action::Quit));
        assert_eq!(Action::from_id("term:find"), Some(Action::Find));
        assert_eq!(Action::from_id("block:shell"), Some(Action::ChooseShell));
        assert_eq!(
            Action::from_id("block:zoom-reset"),
            Some(Action::BlockZoomReset)
        );
        assert_eq!(
            Action::from_id("block:file-tab-next"),
            Some(Action::FileTabNext)
        );
        assert_eq!(
            Action::from_id("block:file-tab-prev"),
            Some(Action::FileTabPrev)
        );
        assert_eq!(
            Action::from_id("block:file-tab-close"),
            Some(Action::FileTabClose)
        );
        assert_eq!(Action::from_id("conn:disconnect"), Some(Action::Disconnect));
        assert_eq!(Action::from_id("tab:multiexec"), Some(Action::Multiexec));
        assert_eq!(Action::from_id("tab:arrange"), Some(Action::ArrangeBlocks));
        assert_eq!(
            Action::from_id("tab:distribute"),
            Some(Action::DistributeBlocks)
        );
        assert_eq!(Action::from_id("tab:merge"), Some(Action::MergeTabs));
        assert_eq!(
            Action::from_id("block:to-new-tab"),
            Some(Action::BlockToNewTab)
        );
        assert_eq!(Action::from_id("nope"), None);
    }

    #[test]
    fn single_keys() {
        let km = Keymap::defaults();
        let mut s = ChordState::default();
        let now = Instant::now();
        assert_eq!(
            s.press(&km, c("Alt+D"), now),
            KeyOutcome::Action("block:split-right".into())
        );
        assert_eq!(
            s.press(&km, c("Ctrl+Shift+3"), now),
            KeyOutcome::Action("block:focus-3".into())
        );
        assert_eq!(
            s.press(&km, c("Ctrl+V"), now),
            KeyOutcome::Action("term:paste".into())
        );
        assert_eq!(s.press(&km, c("Ctrl+C"), now), KeyOutcome::PassThrough);
        assert_eq!(
            s.press(&km, c("Alt+G"), now),
            KeyOutcome::Action("block:shell".into())
        );
        assert_eq!(
            s.press(&km, c("Alt+F"), now),
            KeyOutcome::Action("term:find".into())
        );
        assert_eq!(s.press(&km, c("a"), now), KeyOutcome::PassThrough);
        // Shift fallback for punctuation (US: Ctrl+Shift+= is '+').
        assert_eq!(
            s.press(&km, c("Ctrl+Shift+Plus"), now),
            KeyOutcome::Action("app:zoom-in".into())
        );
    }

    #[test]
    fn chord_completes_and_times_out() {
        let km = Keymap::defaults();
        let mut s = ChordState::default();
        let t0 = Instant::now();
        assert_eq!(s.press(&km, c("Ctrl+Shift+S"), t0), KeyOutcome::Pending);
        assert_eq!(s.pending(), Some(c("Ctrl+Shift+S")));
        assert_eq!(s.deadline(), Some(t0 + CHORD_TIMEOUT));
        assert_eq!(
            s.press(&km, c("ArrowUp"), t0 + Duration::from_millis(500)),
            KeyOutcome::Action("block:split-up".into())
        );
        assert_eq!(s.pending(), None);

        // Modifiers still held on the second step.
        assert_eq!(s.press(&km, c("Ctrl+Shift+S"), t0), KeyOutcome::Pending);
        assert_eq!(
            s.press(&km, c("Ctrl+Shift+ArrowLeft"), t0),
            KeyOutcome::Action("block:split-left".into())
        );

        // Timeout: the second key is a normal key again.
        assert_eq!(s.press(&km, c("Ctrl+Shift+S"), t0), KeyOutcome::Pending);
        assert!(!s.expire(t0 + Duration::from_millis(1999)));
        assert_eq!(
            s.press(&km, c("ArrowDown"), t0 + CHORD_TIMEOUT),
            KeyOutcome::PassThrough
        );
        assert_eq!(s.pending(), None);
    }

    #[test]
    fn chord_cancel() {
        let km = Keymap::defaults();
        let mut s = ChordState::default();
        let t0 = Instant::now();
        assert_eq!(s.press(&km, c("Ctrl+Shift+S"), t0), KeyOutcome::Pending);
        assert_eq!(s.press(&km, c("Escape"), t0), KeyOutcome::Cancelled);
        assert_eq!(s.pending(), None);
        // A key that completes no chord is swallowed.
        assert_eq!(s.press(&km, c("Ctrl+Shift+S"), t0), KeyOutcome::Pending);
        assert_eq!(s.press(&km, c("x"), t0), KeyOutcome::Cancelled);
        assert_eq!(s.press(&km, c("x"), t0), KeyOutcome::PassThrough);
        // Explicit cancel.
        assert_eq!(s.press(&km, c("Ctrl+Shift+S"), t0), KeyOutcome::Pending);
        s.cancel();
        assert_eq!(s.pending(), None);
    }

    #[test]
    fn user_bindings_apply() {
        let mut o = std::collections::BTreeMap::new();
        o.insert("block:close".to_string(), vec!["Ctrl+Shift+W".to_string()]);
        o.insert("term:paste".to_string(), vec![]);
        let (km, _) = Keymap::with_overrides(&o).unwrap();
        let mut s = ChordState::default();
        let now = Instant::now();
        assert_eq!(
            s.press(&km, c("Ctrl+Shift+W"), now),
            KeyOutcome::Action("block:close".into())
        );
        assert_eq!(s.press(&km, c("Alt+W"), now), KeyOutcome::PassThrough);
        assert_eq!(s.press(&km, c("Ctrl+V"), now), KeyOutcome::PassThrough);
    }
}
