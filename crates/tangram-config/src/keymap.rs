//! Actions with fixed IDs, their default key bindings (as in the original on Windows, "Cmd" = Alt) and
//! the key map built from defaults plus user overrides.

use std::collections::BTreeMap;

use tangram_i18n::t::{config_issue as c, config_keymap as m};
use tangram_i18n::{Lang, Text};

use crate::keys::{Chord, KeyCombo};

/// Group of an action in a settings dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionCategory {
    Tabs,
    Blocks,
    Window,
    Terminal,
    App,
    Connections,
    Other,
}

impl ActionCategory {
    /// The title of the group (a text that follows the language).
    pub fn title(self) -> Text {
        match self {
            Self::Tabs => m::cat_tabs(),
            Self::Blocks => m::cat_blocks(),
            Self::Window => m::cat_window(),
            Self::Terminal => m::cat_terminal(),
            Self::App => m::cat_app(),
            Self::Connections => m::cat_connections(),
            Self::Other => m::cat_other(),
        }
    }

    /// The category of an action ID by its prefix.
    fn of(id: &str) -> Self {
        match id.split_once(':').map_or("", |(p, _)| p) {
            "tab" => Self::Tabs,
            "block" => Self::Blocks,
            "window" => Self::Window,
            "term" => Self::Terminal,
            "app" => Self::App,
            "conn" => Self::Connections,
            _ => Self::Other,
        }
    }
}

/// Description of a bindable action. Names and descriptions are texts of the catalog, resolved when drawn.
#[derive(Debug, Clone)]
pub struct ActionDef {
    /// Stable ID such as `tab:new`.
    pub id: String,
    /// Default bindings in text form (see [`crate::keys`]).
    pub defaults: Vec<String>,
    label: Text,
    description: Text,
}

impl ActionDef {
    /// Short description (also the comment of the action in `settings.toml`).
    pub fn description(&self) -> Text {
        self.description.clone()
    }

    /// Very short name for lists and settings dialogs.
    pub fn label(&self) -> Text {
        self.label.clone()
    }

    /// Group in a settings dialog.
    pub fn category(&self) -> ActionCategory {
        ActionCategory::of(&self.id)
    }

    /// The comment lines above the template of the action in `settings.toml`, in every language an example
    /// file may have been created in (for finding the template again, `reset_keybinding`).
    pub(crate) fn description_markers(&self) -> Vec<String> {
        [Lang::En, Lang::De]
            .into_iter()
            .map(|l| format!("# {}", self.description.resolve_in(l)))
            .collect()
    }
}

/// Label and description of an action ID.
fn texts(id: &str) -> (Text, Text) {
    if let Some(n) = id
        .strip_prefix("tab:goto-")
        .and_then(|n| n.parse::<usize>().ok())
    {
        return (m::tab_goto(n), m::tab_goto_desc(n));
    }
    if let Some(n) = id
        .strip_prefix("block:focus-")
        .and_then(|n| n.parse::<usize>().ok())
    {
        return (m::block_focus_number(n), m::block_focus_number_desc(n));
    }
    match id {
        "tab:new" => (m::tab_new(), m::tab_new_desc()),
        "tab:close" => (m::tab_close(), m::tab_close_desc()),
        "tab:rename" => (m::tab_rename(), m::tab_rename_desc()),
        "tab:next" => (m::tab_next(), m::tab_next_desc()),
        "tab:prev" => (m::tab_prev(), m::tab_prev_desc()),
        "block:new" => (m::block_new(), m::block_new_desc()),
        "block:split-right" => (m::block_split_right(), m::block_split_right_desc()),
        "block:split-down" => (m::block_split_down(), m::block_split_down_desc()),
        "block:split-left" => (m::block_split_left(), m::block_split_left_desc()),
        "block:split-up" => (m::block_split_up(), m::block_split_up_desc()),
        "block:close" => (m::block_close(), m::block_close_desc()),
        "block:shell" => (m::block_shell(), m::block_shell_desc()),
        "block:connections" => (m::block_connections(), m::block_connections_desc()),
        "block:directory" => (m::block_directory(), m::block_directory_desc()),
        "block:system" => (m::block_system(), m::block_system_desc()),
        "block:processes" => (m::block_processes(), m::block_processes_desc()),
        "block:magnify" => (m::block_magnify(), m::block_magnify_desc()),
        "block:to-new-tab" => (m::block_to_new_tab(), m::block_to_new_tab_desc()),
        "block:focus-left" => (m::block_focus_left(), m::block_focus_left_desc()),
        "block:focus-down" => (m::block_focus_down(), m::block_focus_down_desc()),
        "block:focus-up" => (m::block_focus_up(), m::block_focus_up_desc()),
        "block:focus-right" => (m::block_focus_right(), m::block_focus_right_desc()),
        "block:zoom-in" => (m::block_zoom_in(), m::block_zoom_in_desc()),
        "block:zoom-out" => (m::block_zoom_out(), m::block_zoom_out_desc()),
        "block:zoom-reset" => (m::block_zoom_reset(), m::block_zoom_reset_desc()),
        "block:file-tab-next" => (m::block_file_tab_next(), m::block_file_tab_next_desc()),
        "block:file-tab-prev" => (m::block_file_tab_prev(), m::block_file_tab_prev_desc()),
        "block:file-tab-close" => (m::block_file_tab_close(), m::block_file_tab_close_desc()),
        "window:new" => (m::window_new(), m::window_new_desc()),
        "window:fullscreen" => (m::window_fullscreen(), m::window_fullscreen_desc()),
        "block:rdp-fullscreen" => (m::block_rdp_fullscreen(), m::block_rdp_fullscreen_desc()),
        "term:copy" => (m::term_copy(), m::term_copy_desc()),
        "term:paste" => (m::term_paste(), m::term_paste_desc()),
        "term:clear" => (m::term_clear(), m::term_clear_desc()),
        "term:find" => (m::term_find(), m::term_find_desc()),
        "term:scroll-top" => (m::term_scroll_top(), m::term_scroll_top_desc()),
        "term:scroll-bottom" => (m::term_scroll_bottom(), m::term_scroll_bottom_desc()),
        "term:page-up" => (m::term_page_up(), m::term_page_up_desc()),
        "term:page-down" => (m::term_page_down(), m::term_page_down_desc()),
        "app:zoom-in" => (m::app_zoom_in(), m::app_zoom_in_desc()),
        "app:zoom-out" => (m::app_zoom_out(), m::app_zoom_out_desc()),
        "app:zoom-reset" => (m::app_zoom_reset(), m::app_zoom_reset_desc()),
        "app:quit" => (m::app_quit(), m::app_quit_desc()),
        "app:menu" => (m::app_menu(), m::app_menu_desc()),
        "app:sidebar" => (m::app_sidebar(), m::app_sidebar_desc()),
        "app:settings" => (m::app_settings(), m::app_settings_desc()),
        "conn:end-session" => (m::conn_end_session(), m::conn_end_session_desc()),
        "conn:disconnect" => (m::conn_disconnect(), m::conn_disconnect_desc()),
        "tab:multiexec" => (m::tab_multiexec(), m::tab_multiexec_desc()),
        "tab:arrange" => (m::tab_arrange(), m::tab_arrange_desc()),
        "tab:distribute" => (m::tab_distribute(), m::tab_distribute_desc()),
        "tab:merge" => (m::tab_merge(), m::tab_merge_desc()),
        // An unknown ID (cannot happen for the table below): the ID itself.
        _ => (Text::data(id.to_string()), Text::data(id.to_string())),
    }
}

fn def(id: &str, defaults: &[&str]) -> ActionDef {
    numbered(id, defaults.iter().map(|s| s.to_string()).collect())
}

fn numbered(id: &str, defaults: Vec<String>) -> ActionDef {
    let (label, description) = texts(id);
    ActionDef {
        id: id.to_string(),
        label,
        description,
        defaults,
    }
}

const SPLIT_PREFIX: &str = "Ctrl+Shift+S";

/// All bindable actions with their default bindings, in display order.
pub fn action_defs() -> Vec<ActionDef> {
    let mut v = vec![
        def("tab:new", &["Alt+T"]),
        def("tab:close", &["Alt+Shift+W"]),
        def("tab:rename", &["F2"]),
        def("tab:next", &["Ctrl+Alt+ArrowRight"]),
        def("tab:prev", &["Ctrl+Alt+ArrowLeft"]),
    ];
    for n in 1..=9 {
        v.push(numbered(&format!("tab:goto-{n}"), vec![format!("Alt+{n}")]));
    }
    // Multiexec of the active tab: no default keys, bindable.
    v.push(def("tab:multiexec", &[]));
    // Arrange the blocks of the active tab automatically: no default keys, bindable.
    v.push(def("tab:arrange", &[]));
    // The selected tabs (Ctrl+click): distribute their blocks by connection, or merge them; no default keys.
    v.push(def("tab:distribute", &[]));
    v.push(def("tab:merge", &[]));
    // The focused block into a new tab (also in the block menu and by dragging it onto the "+"): no default keys.
    v.push(def("block:to-new-tab", &[]));
    v.push(def("block:new", &["Alt+N"]));
    v.push(def(
        "block:split-right",
        &["Alt+D", &format!("{SPLIT_PREFIX} ArrowRight")],
    ));
    v.push(def(
        "block:split-down",
        &["Alt+Shift+D", &format!("{SPLIT_PREFIX} ArrowDown")],
    ));
    v.push(def(
        "block:split-left",
        &[&format!("{SPLIT_PREFIX} ArrowLeft")],
    ));
    v.push(def("block:split-up", &[&format!("{SPLIT_PREFIX} ArrowUp")]));
    v.push(def("block:close", &["Alt+W"]));
    // Alt+G is the original's connection switcher; here it picks the shell of the block.
    v.push(def("block:shell", &["Alt+G"]));
    // Overview and management of the connections as a block of its own. Alt+Shift+G:
    // next to Alt+G (choose the connection of this block); Alt+Shift is free for G.
    v.push(def("block:connections", &["Alt+Shift+G"]));
    // Directory, system and further blocks: no default shortcut, bindable in the settings.
    v.push(def("block:directory", &[]));
    v.push(def("block:system", &[]));
    v.push(def("block:processes", &[]));
    v.push(def("block:magnify", &["Alt+M"]));
    for n in 1..=9 {
        v.push(numbered(
            &format!("block:focus-{n}"),
            vec![format!("Ctrl+Shift+{n}")],
        ));
    }
    v.push(def(
        "block:focus-left",
        &["Ctrl+Shift+ArrowLeft", "Ctrl+Shift+H"],
    ));
    v.push(def(
        "block:focus-down",
        &["Ctrl+Shift+ArrowDown", "Ctrl+Shift+J"],
    ));
    v.push(def(
        "block:focus-up",
        &["Ctrl+Shift+ArrowUp", "Ctrl+Shift+K"],
    ));
    v.push(def(
        "block:focus-right",
        &["Ctrl+Shift+ArrowRight", "Ctrl+Shift+L"],
    ));
    v.push(def("window:new", &["Alt+Shift+N"]));
    v.push(def("term:copy", &["Ctrl+Shift+C"]));
    // Shift+Insert too: unbound, it reached the shell, and PSReadLine pasted by itself
    // without the paste protection.
    v.push(def(
        "term:paste",
        &["Ctrl+Shift+V", "Ctrl+V", "Shift+Insert"],
    ));
    v.push(def("term:clear", &["Alt+K"]));
    v.push(def("term:find", &["Alt+F"]));
    v.push(def("term:scroll-top", &["Shift+Home"]));
    v.push(def("term:scroll-bottom", &["Shift+End"]));
    v.push(def("term:page-up", &["Shift+PageUp"]));
    v.push(def("term:page-down", &["Shift+PageDown"]));
    v.push(def("app:zoom-in", &["Ctrl+Plus", "Ctrl+Equal"]));
    v.push(def("app:zoom-out", &["Ctrl+Minus"]));
    v.push(def("app:zoom-reset", &["Ctrl+0"]));
    // Closing the windows one by one forgets all but the last one; quitting keeps them all.
    // No default keys: quitting is in the app menu; close a window with its X.
    v.push(def("app:quit", &[]));
    v.push(def("app:menu", &[]));
    // Ctrl+B belongs to tmux/readline; the shifted form is free.
    v.push(def("app:sidebar", &["Ctrl+Shift+B"]));
    // Ctrl+, as in VS Code / Windows Terminal; terminals send nothing for it (no control
    // character), and it is no AltGr combination.
    v.push(def("app:settings", &["Ctrl+Comma"]));
    v.push(def("window:fullscreen", &["F11"]));
    // Full screen of the focused RDP block, like mstsc (Ctrl+Alt+Pause); stays with Tangram in the session.
    v.push(def("block:rdp-fullscreen", &["Ctrl+Alt+Pause"]));
    // Block zoom has no default keys (Ctrl+mouse wheel over the block does it): every free
    // combination collides with AltGr characters (Ctrl+Alt) or with readline keys (Alt+-, Alt+0).
    v.push(def("block:zoom-in", &[]));
    v.push(def("block:zoom-out", &[]));
    v.push(def("block:zoom-reset", &[]));
    // Inner tabs of a file block: bindable, no default keys.
    v.push(def("block:file-tab-next", &[]));
    v.push(def("block:file-tab-prev", &[]));
    v.push(def("block:file-tab-close", &[]));
    // Connections: no default keys (rarely needed, also in the block header's menu; a wrong
    // key would end sessions by accident).
    v.push(def("conn:end-session", &[]));
    v.push(def("conn:disconnect", &[]));
    v
}

/// Where a shortcut goes while an RDP block has the keyboard focus (`docs/requirements.md` §7):
/// to the remote session (the key is typed there) or to Tangram (the action runs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RdpRoute {
    /// The key goes to the session; Tangram does not run the action.
    Session,
    /// The action runs in Tangram; the key does not reach the session.
    Local,
}

impl RdpRoute {
    /// The text in `settings.toml` (`[rdp_shortcuts]`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Local => "local",
        }
    }

    /// Parses the text of `settings.toml`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "session" => Some(Self::Session),
            "local" => Some(Self::Local),
            _ => None,
        }
    }

    /// The default of an action: the block navigation – moving the focus between
    /// blocks, magnifying and closing the block – the tab navigation (next/previous tab) and the RDP full screen
    /// stay with Tangram, every other shortcut goes to the session.
    pub fn default_for(action: &str) -> Self {
        if is_navigation(action)
            || action == "block:magnify"
            || action == "block:close"
            || action == "block:rdp-fullscreen"
        {
            Self::Local
        } else {
            Self::Session
        }
    }
}

/// The navigation actions that the per-connection switch `send_navigation_keys` of `[[rdp]]` moves to the
/// session: moving the focus between blocks (Ctrl+Shift+...) and switching the tab
/// (`tab:next`, `tab:prev`, Ctrl+Alt+Arrow). Magnifying and closing a block stay local.
pub fn is_navigation(action: &str) -> bool {
    action.starts_with("block:focus-") || action == "tab:next" || action == "tab:prev"
}

/// The route of `action` with the user's `[rdp_shortcuts]` overrides (the default of the action, without
/// a per-connection switch).
pub fn rdp_route(overrides: &BTreeMap<String, RdpRoute>, action: &str) -> RdpRoute {
    rdp_route_for(overrides, action, false)
}

/// The route of `action` in an RDP connection: an `[rdp_shortcuts]` entry of the action wins; else, with
/// `send_navigation` (`send_navigation_keys` of the connection), the navigation actions
/// ([`is_navigation`]) go to the session; else the default.
pub fn rdp_route_for(
    overrides: &BTreeMap<String, RdpRoute>,
    action: &str,
    send_navigation: bool,
) -> RdpRoute {
    if let Some(r) = overrides.get(action) {
        *r
    } else if send_navigation && is_navigation(action) {
        RdpRoute::Session
    } else {
        RdpRoute::default_for(action)
    }
}

/// Result of looking up a (partial) key sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lookup<'a> {
    /// The sequence completes a binding of this action.
    Action(&'a str),
    /// The sequence is the start of a chord; wait for the next key (see `CHORD_TIMEOUT`).
    Pending,
    /// No binding.
    NoMatch,
}

/// Two bindings that cannot both work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// Why the two bindings clash.
    pub kind: ConflictKind,
    /// Action of the first binding.
    pub action_a: String,
    /// Key sequence of the first binding.
    pub chord_a: Chord,
    /// Action of the second binding.
    pub action_b: String,
    /// Key sequence of the second binding.
    pub chord_b: Chord,
}

/// Kind of a [`Conflict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// Both actions use exactly the same key sequence.
    SameKeys,
    /// `chord_a` (a single key) is the first step of `chord_b` and hides it.
    HidesChord,
}

impl Conflict {
    /// Explanation for the user (a text that follows the language). Key sequences are shown as written in
    /// `settings.toml`.
    pub fn text(&self) -> Text {
        let (a, b) = (
            Text::data(self.action_a.clone()),
            Text::data(self.action_b.clone()),
        );
        match self.kind {
            ConflictKind::SameKeys => {
                m::conflict_same_keys(a, b, Text::data(self.chord_a.to_string()))
            }
            ConflictKind::HidesChord => m::conflict_hides_chord(
                a,
                b,
                Text::data(self.chord_a.to_string()),
                Text::data(self.chord_b.to_string()),
            ),
        }
    }
}

/// Error in a user binding.
#[derive(Debug, Clone)]
pub struct KeymapError {
    /// Action the faulty binding was meant for, as written in the settings.
    pub action: String,
    /// What is wrong; a text that follows the language.
    pub message: Text,
}

impl KeymapError {
    /// The message as text of the UI.
    pub fn text(&self) -> Text {
        self.message.clone()
    }
}

/// Action to key sequences.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Keymap {
    bindings: BTreeMap<String, Vec<Chord>>,
}

impl Keymap {
    /// The default key map.
    pub fn defaults() -> Self {
        let mut bindings = BTreeMap::new();
        for d in action_defs() {
            let chords = d.defaults.iter().filter_map(|s| s.parse().ok()).collect();
            bindings.insert(d.id, chords);
        }
        Self { bindings }
    }

    /// Defaults with user overrides applied. An override replaces *all* default bindings of the
    /// action; an empty list disables it. Unknown action IDs are returned as warnings (action and message, like an error).
    pub fn with_overrides(
        overrides: &BTreeMap<String, Vec<String>>,
    ) -> Result<(Self, Vec<KeymapError>), KeymapError> {
        let mut map = Self::defaults();
        let mut warnings = Vec::new();
        for (action, texts) in overrides {
            if !map.bindings.contains_key(action) {
                warnings.push(KeymapError {
                    action: action.clone(),
                    message: c::unknown_action_in(action, "keybindings"),
                });
                continue;
            }
            let mut chords = Vec::new();
            for t in texts {
                let c = t.parse::<Chord>().map_err(|e| KeymapError {
                    action: action.clone(),
                    message: m::invalid_shortcut(action, e.text(), t),
                })?;
                if !chords.contains(&c) {
                    chords.push(c);
                }
            }
            map.bindings.insert(action.clone(), chords);
        }
        Ok((map, warnings))
    }

    /// Bindings of one action (empty if unknown or disabled).
    pub fn bindings_for(&self, action: &str) -> &[Chord] {
        self.bindings.get(action).map_or(&[], Vec::as_slice)
    }

    /// All `(action, chords)` pairs, sorted by action ID.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[Chord])> {
        self.bindings
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_slice()))
    }

    /// Resolves the keys typed so far. A complete binding wins over a longer chord that starts
    /// with the same keys (this is what [`Keymap::conflicts`] reports as `HidesChord`).
    pub fn lookup(&self, pending: &[KeyCombo]) -> Lookup<'_> {
        if pending.is_empty() {
            return Lookup::NoMatch;
        }
        let mut is_prefix = false;
        for (action, chords) in &self.bindings {
            for c in chords {
                if c.steps() == pending {
                    return Lookup::Action(action);
                }
                if c.starts_with_proper(pending) {
                    is_prefix = true;
                }
            }
        }
        if is_prefix {
            Lookup::Pending
        } else {
            Lookup::NoMatch
        }
    }

    /// Finds bindings that collide: the same key sequence for different actions, or a single key
    /// that is the first step of another action's chord.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let all: Vec<(&str, &Chord)> = self
            .bindings
            .iter()
            .flat_map(|(a, cs)| cs.iter().map(move |c| (a.as_str(), c)))
            .collect();
        let mut out = Vec::new();
        for (i, (a, ca)) in all.iter().enumerate() {
            for (b, cb) in &all[i + 1..] {
                if a == b {
                    continue;
                }
                let make = |kind, (xa, xc): (&str, &Chord), (xb, xd): (&str, &Chord)| Conflict {
                    kind,
                    action_a: xa.to_string(),
                    chord_a: xc.clone(),
                    action_b: xb.to_string(),
                    chord_b: xd.clone(),
                };
                if ca == cb {
                    out.push(make(ConflictKind::SameKeys, (a, ca), (b, cb)));
                } else if ca.steps().len() == 1 && cb.starts_with_proper(ca.steps()) {
                    out.push(make(ConflictKind::HidesChord, (a, ca), (b, cb)));
                } else if cb.steps().len() == 1 && ca.starts_with_proper(cb.steps()) {
                    out.push(make(ConflictKind::HidesChord, (b, cb), (a, ca)));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn combo(s: &str) -> KeyCombo {
        s.parse().unwrap()
    }

    #[test]
    fn rdp_routes_keep_the_block_navigation_local() {
        assert_eq!(
            Keymap::defaults().bindings_for("block:rdp-fullscreen"),
            [combo("Ctrl+Alt+Pause")].map(Chord::single)
        );
        let mut got: Vec<String> = action_defs()
            .into_iter()
            .filter(|d| RdpRoute::default_for(&d.id) == RdpRoute::Local)
            .map(|d| d.id)
            .collect();
        let mut want: Vec<String> = (1..=9).map(|n| format!("block:focus-{n}")).collect();
        for s in ["left", "down", "up", "right"] {
            want.push(format!("block:focus-{s}"));
        }
        want.push("block:close".to_string());
        want.push("block:magnify".to_string());
        want.push("block:rdp-fullscreen".to_string());
        want.push("tab:next".to_string());
        want.push("tab:prev".to_string());
        got.sort();
        want.sort();
        assert_eq!(got, want);
        assert_eq!(RdpRoute::default_for("tab:new"), RdpRoute::Session);
        let mut o = BTreeMap::new();
        o.insert("tab:new".to_string(), RdpRoute::Local);
        o.insert("block:close".to_string(), RdpRoute::Session);
        assert_eq!(rdp_route(&o, "tab:new"), RdpRoute::Local);
        assert_eq!(rdp_route(&o, "block:close"), RdpRoute::Session);
        assert_eq!(rdp_route(&o, "block:magnify"), RdpRoute::Local);
        for r in [RdpRoute::Session, RdpRoute::Local] {
            assert_eq!(RdpRoute::parse(r.as_str()), Some(r));
        }
        assert_eq!(RdpRoute::parse("Local"), None);
    }

    #[test]
    fn navigation_switch_moves_only_navigation_and_yields_to_overrides() {
        let none = BTreeMap::new();
        for a in ["block:focus-3", "block:focus-left", "tab:next", "tab:prev"] {
            assert!(is_navigation(a), "{a}");
            assert_eq!(rdp_route_for(&none, a, false), RdpRoute::Local, "{a}");
            assert_eq!(rdp_route_for(&none, a, true), RdpRoute::Session, "{a}");
        }
        for a in ["block:magnify", "block:close"] {
            assert!(!is_navigation(a), "{a}");
            assert_eq!(rdp_route_for(&none, a, true), RdpRoute::Local, "{a}");
        }
        assert_eq!(rdp_route_for(&none, "tab:new", true), RdpRoute::Session);
        // An explicit [rdp_shortcuts] entry wins over the switch.
        let mut o = BTreeMap::new();
        o.insert("tab:next".to_string(), RdpRoute::Local);
        o.insert("block:focus-up".to_string(), RdpRoute::Session);
        assert_eq!(rdp_route_for(&o, "tab:next", true), RdpRoute::Local);
        assert_eq!(
            rdp_route_for(&o, "block:focus-up", false),
            RdpRoute::Session
        );
        assert_eq!(rdp_route_for(&o, "tab:prev", true), RdpRoute::Session);
    }

    #[test]
    fn all_defaults_parse() {
        for d in action_defs() {
            for t in &d.defaults {
                assert!(t.parse::<Chord>().is_ok(), "{}: {t}", d.id);
            }
        }
        let n: usize = action_defs().iter().map(|d| d.defaults.len()).sum();
        let m: usize = Keymap::defaults().iter().map(|(_, c)| c.len()).sum();
        assert_eq!(n, m);
    }

    #[test]
    fn every_action_has_label_and_category_in_both_languages() {
        let defs = action_defs();
        for lang in [Lang::En, Lang::De] {
            let label = |d: &ActionDef| d.label().resolve_in(lang);
            for d in &defs {
                let (l, desc) = (label(d), d.description().resolve_in(lang));
                assert!(
                    !l.is_empty() && l.chars().count() <= 30,
                    "{lang:?} {}: {l}",
                    d.id
                );
                assert_ne!(d.category(), ActionCategory::Other, "{}", d.id);
                // a label is never longer than the description (no long fallback text)
                assert!(
                    l.chars().count() <= desc.chars().count(),
                    "{lang:?} {}",
                    d.id
                );
                // no catalog fallback: the ID itself is not shown
                assert_ne!(l, d.id);
            }
            // labels are unique within a category
            for (i, d) in defs.iter().enumerate() {
                assert!(
                    defs[i + 1..]
                        .iter()
                        .all(|o| o.category() != d.category() || label(o) != label(d)),
                    "{lang:?} {}",
                    label(d)
                );
            }
        }
        let d = defs.iter().find(|d| d.id == "tab:goto-3").unwrap();
        assert_eq!(d.label().resolve_in(Lang::De), "Zu Tab 3");
        assert_eq!(d.label().resolve_in(Lang::En), "Go to tab 3");
        assert_eq!(d.category().title().resolve_in(Lang::De), "Tabs");
        let d = defs.iter().find(|d| d.id == "block:focus-7").unwrap();
        assert_eq!(d.description().resolve_in(Lang::De), "Fokus auf Block 7");
        assert_eq!(d.description().resolve_in(Lang::En), "Focus on block 7");
        let d = defs.iter().find(|d| d.id == "block:connections").unwrap();
        assert_eq!(d.category().title().resolve_in(Lang::De), "Blöcke");
        assert_eq!(d.category().title().resolve_in(Lang::En), "Blocks");
    }

    #[test]
    fn markers_cover_both_languages() {
        let d = action_defs()
            .into_iter()
            .find(|d| d.id == "tab:new")
            .unwrap();
        assert_eq!(
            d.description_markers(),
            ["# Open a new tab", "# Neuen Tab öffnen"]
        );
    }

    #[test]
    fn action_ids_are_unique() {
        let defs = action_defs();
        for (i, d) in defs.iter().enumerate() {
            assert!(defs[i + 1..].iter().all(|o| o.id != d.id), "{}", d.id);
        }
    }

    #[test]
    fn default_map_has_no_conflicts() {
        assert_eq!(Keymap::defaults().conflicts(), vec![]);
    }

    #[test]
    fn shift_insert_pastes_also_with_older_user_bindings() {
        let m = Keymap::defaults();
        assert_eq!(
            m.lookup(&[combo("Shift+Insert")]),
            Lookup::Action("term:paste")
        );
        // A file without its own `term:paste` entry (e.g. from an older version) gets the default.
        let mut o = BTreeMap::new();
        o.insert("block:close".to_string(), vec!["Ctrl+Shift+W".to_string()]);
        let (m, w) = Keymap::with_overrides(&o).unwrap();
        assert!(w.is_empty());
        assert_eq!(
            m.lookup(&[combo("Shift+Insert")]),
            Lookup::Action("term:paste")
        );
        // An own entry replaces the defaults (the user's choice wins).
        o.insert("term:paste".to_string(), vec!["Ctrl+V".to_string()]);
        let (m, _) = Keymap::with_overrides(&o).unwrap();
        assert_eq!(m.lookup(&[combo("Shift+Insert")]), Lookup::NoMatch);
    }

    #[test]
    fn lookup_single_chord_and_unknown() {
        let m = Keymap::defaults();
        assert_eq!(m.lookup(&[combo("Alt+T")]), Lookup::Action("tab:new"));
        assert_eq!(m.lookup(&[combo("Ctrl+V")]), Lookup::Action("term:paste"));
        assert_eq!(m.lookup(&[combo("Alt+Q")]), Lookup::NoMatch);
        assert_eq!(m.lookup(&[]), Lookup::NoMatch);
        assert_eq!(m.lookup(&[combo("Alt+5")]), Lookup::Action("tab:goto-5"));
    }

    #[test]
    fn tab_switch_uses_ctrl_alt_arrows_and_not_alt_brackets() {
        let m = Keymap::defaults();
        assert_eq!(
            m.lookup(&[combo("Ctrl+Alt+ArrowRight")]),
            Lookup::Action("tab:next")
        );
        assert_eq!(
            m.lookup(&[combo("Ctrl+Alt+ArrowLeft")]),
            Lookup::Action("tab:prev")
        );
        for old in ["Alt+]", "Alt+[", "Alt+Shift+]", "Alt+Shift+["] {
            assert_eq!(m.lookup(&[combo(old)]), Lookup::NoMatch, "{old}");
        }
    }

    #[test]
    fn lookup_chord() {
        let m = Keymap::defaults();
        let first = combo("Ctrl+Shift+S");
        assert_eq!(m.lookup(&[first]), Lookup::Pending);
        assert_eq!(
            m.lookup(&[first, combo("ArrowUp")]),
            Lookup::Action("block:split-up")
        );
        assert_eq!(m.lookup(&[first, combo("X")]), Lookup::NoMatch);
    }

    #[test]
    fn overrides_replace_or_disable() {
        let mut o = BTreeMap::new();
        o.insert("tab:new".to_string(), vec!["Ctrl+Shift+T".to_string()]);
        o.insert("term:clear".to_string(), vec![]);
        o.insert("nope:nope".to_string(), vec!["F5".to_string()]);
        let (m, warnings) = Keymap::with_overrides(&o).unwrap();
        assert_eq!(m.lookup(&[combo("Alt+T")]), Lookup::NoMatch);
        assert_eq!(
            m.lookup(&[combo("Ctrl+Shift+T")]),
            Lookup::Action("tab:new")
        );
        assert_eq!(m.lookup(&[combo("Alt+K")]), Lookup::NoMatch);
        assert!(m.bindings_for("term:clear").is_empty());
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].action, "nope:nope");
        assert_eq!(
            warnings[0].text().resolve_in(Lang::En),
            "Unknown action \"nope:nope\" in [keybindings] (ignored)"
        );
        assert_eq!(
            warnings[0].text().resolve_in(Lang::De),
            "Unbekannte Aktion „nope:nope“ in [keybindings] (wird ignoriert)"
        );
    }

    #[test]
    fn file_tab_actions_have_no_keys_but_can_be_bound() {
        let d = Keymap::defaults();
        for id in [
            "block:file-tab-next",
            "block:file-tab-prev",
            "block:file-tab-close",
        ] {
            assert!(d.bindings_for(id).is_empty(), "{id}");
        }
        let mut o = BTreeMap::new();
        o.insert(
            "block:file-tab-next".to_string(),
            vec!["Ctrl+Alt+PageDown".to_string()],
        );
        o.insert(
            "block:file-tab-close".to_string(),
            vec!["Ctrl+Alt+W".to_string()],
        );
        let (m, warnings) = Keymap::with_overrides(&o).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(
            m.lookup(&[combo("Ctrl+Alt+PageDown")]),
            Lookup::Action("block:file-tab-next")
        );
        assert_eq!(
            m.lookup(&[combo("Ctrl+Alt+W")]),
            Lookup::Action("block:file-tab-close")
        );
    }

    #[test]
    fn invalid_override_is_an_error() {
        let mut o = BTreeMap::new();
        o.insert("tab:new".to_string(), vec!["Ctrl+Bogus".to_string()]);
        let e = Keymap::with_overrides(&o).unwrap_err();
        assert_eq!(e.action, "tab:new");
        assert_eq!(
            e.text().resolve_in(Lang::En),
            "Invalid keyboard shortcut \"Ctrl+Bogus\" for tab:new: Unknown key \"Bogus\""
        );
        assert_eq!(
            e.text().resolve_in(Lang::De),
            "Ungültiges Tastenkürzel „Ctrl+Bogus“ für tab:new: Unbekannte Taste „Bogus“"
        );
    }

    #[test]
    fn detects_same_keys() {
        let mut o = BTreeMap::new();
        o.insert("tab:close".to_string(), vec!["Alt+T".to_string()]);
        let (m, _) = Keymap::with_overrides(&o).unwrap();
        let c = m.conflicts();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].kind, ConflictKind::SameKeys);
        assert!(c[0].text().resolve_in(Lang::De).contains("doppelt belegt"));
        assert_eq!(
            c[0].text().resolve_in(Lang::En),
            "\"Alt+T\" is used twice: tab:close and tab:new"
        );
    }

    #[test]
    fn detects_chord_prefix_hidden_by_single_key() {
        let mut o = BTreeMap::new();
        o.insert("term:find".to_string(), vec!["Ctrl+Shift+S".to_string()]);
        let (m, _) = Keymap::with_overrides(&o).unwrap();
        let c = m.conflicts();
        // hides all four split chords
        assert_eq!(c.len(), 4);
        assert!(
            c.iter()
                .all(|x| x.kind == ConflictKind::HidesChord && x.action_a == "term:find")
        );
        // the single key wins
        assert_eq!(
            m.lookup(&[combo("Ctrl+Shift+S")]),
            Lookup::Action("term:find")
        );
    }

    #[test]
    fn same_action_with_two_equal_bindings_is_no_conflict() {
        let mut o = BTreeMap::new();
        o.insert(
            "tab:new".to_string(),
            vec!["Alt+T".to_string(), "Alt+T".to_string()],
        );
        let (m, _) = Keymap::with_overrides(&o).unwrap();
        assert!(m.conflicts().is_empty());
    }
}
