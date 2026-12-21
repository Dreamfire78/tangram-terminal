//! Drag & drop of tabs (reorder, move to another window) and blocks (move next to / swap with
//! another block, also in another tab or window).
//!
//! A drag starts in one window (egui drag on a tab or a block header) and is tracked there:
//! Windows captures the mouse while the button is down, so the source window keeps getting
//! pointer events outside its area. The pointer is kept in screen pixels, so every window can
//! show the drop indicator when the pointer is over it. The drop is applied at the end of the
//! frame from the layout each window recorded ([`HitInfo`]).
//!
//! Released outside all windows, a block is detached into its own slim window and a
//! tab opens in a new window, both at the pointer (undock.rs). Dragging the title of a
//! detached block moves its window instead ([`WindowMove`]); where it can dock (a drop target
//! of another window under the pointer, [`hides_moving_window`]) it is hidden and the drag
//! continues as a normal block drag. Over a detached window or a place without a target it
//! stays visible and stays where it is released.
//!
//! Entries of a directory block are dragged the same way ([`DragKind::Files`]): dropped on another directory
//! block (also in another window or a detached one) they are copied there ([`FileDrag`]); dropped on a file
//! block of the same connection, its files open there as tabs; released elsewhere, nothing happens.
//!
//! A file block dragged by its header over a file block of the same connection: the middle square (else
//! the swap square) docks it there as tabs ([`DropTarget::AsTabs`], [`dock_as_tabs`]).

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, FontFamily, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2, ViewportCommand,
    ViewportId, pos2, vec2,
};
use tangram_layout::{BlockId, Direction, DropZone, TabId, WindowId, drop_zone_at, edge_dock_rect};

use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;

use crate::app::{GAP, TangramApp, from_layout, to_layout};
use crate::palette::{AppColor, Tok};
use crate::style;
use crate::view::ui::ACCENT;
use crate::window::WinState;

/// How far above/below the tab bar a dragged tab still counts as "over the bar".
const BAR_SLACK: f32 = 28.0;
/// How far (points) the pointer has to move before a drag counts: a press on a header button
/// also starts a drag, and releasing it on the spot must stay a click (not a drop, which outside
/// all windows would detach the block).
pub(crate) const DRAG_SLOP: f32 = 4.0;
/// Thickness (points, so it follows the UI scale) of the strips along the four edges of the
/// block area where a dragged block docks to the whole tab.
pub(crate) const EDGE_STRIP: f32 = 14.0;

/// Whether the pointer went from `start` to `now` farther than `slop` (same unit).
pub(crate) fn moved_beyond(start: Pos2, now: Pos2, slop: f32) -> bool {
    (now - start).length() > slop
}

/// How long a block is held over a tab before that tab becomes active.
const HOVER_ACTIVATE: Duration = Duration::from_millis(350);
/// Wayland: how long a block released outside its window waits for another of our windows to
/// report the pointer (the desktop tells that window only after the release).
pub(crate) const ENTER_WAIT: Duration = Duration::from_millis(150);

/// Wayland: how much longer a drop outside the source window, released `since`, waits for a
/// pointer enter into another of our windows; `None`: no longer (it opens a new window).
pub(crate) fn enter_wait_left(since: Instant, now: Instant) -> Option<Duration> {
    ENTER_WAIT
        .checked_sub(now.saturating_duration_since(since))
        .filter(|d| !d.is_zero())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DragKind {
    Tab(TabId),
    Block(BlockId),
    /// Entries of the directory block (the entries are in `TangramApp::file_drag`).
    Files(BlockId),
    /// An inner tab of a file block (block, tab serial; `filetabs.rs`).
    FileTab(BlockId, u64),
}

/// The entries of a drag of [`DragKind::Files`].
pub(crate) struct FileDrag {
    pub src: std::sync::Arc<crate::view::source::SourceHandle>,
    /// Paths on `src`.
    pub paths: Vec<String>,
    /// Those of `paths` that are files (no folders): they open as tabs in a file block.
    pub files: Vec<String>,
}

/// Where dropped entries go: a folder of a directory block (`BlockContent::file_drop`).
pub(crate) struct FileDrop {
    pub dst: std::sync::Arc<crate::view::source::SourceHandle>,
    pub dir: String,
}

/// A drag in progress.
#[derive(Debug, Clone)]
pub(crate) struct Drag {
    pub kind: DragKind,
    /// Window the drag started in (it gets the pointer events).
    pub source: WindowId,
    /// Pointer in the source window (points).
    pub local: Pos2,
    /// Pointer on the screen (physical pixels); `None` if the window position is unknown.
    pub screen: Option<Pos2>,
    pub released: bool,
    pub cancelled: bool,
    /// Tab under the pointer while dragging a block, since when.
    pub hover: Option<(WindowId, TabId, Instant)>,
    /// Shown next to the pointer.
    pub label: Text,
    /// Pointer minus the top-left of the dragged thing at the start (points): of the block, or
    /// of the window for a tab. Places a window opened by dropping outside all windows.
    pub grab: Vec2,
    /// Size of the dragged block, or of the window for a tab (points).
    pub size: Vec2,
    /// Set while the drag moves the source window (title of a detached block).
    pub window_move: Option<WindowMove>,
    /// Pointer in the source window at the start (points).
    pub start: Pos2,
    /// The pointer moved farther than [`DRAG_SLOP`]; before that a release drops nothing.
    pub moved: bool,
    /// Wayland: a block or tab released outside its window, at this time; the drop waits a moment
    /// for another of our windows to report the pointer ([`ENTER_WAIT`]).
    pub outside_since: Option<Instant>,
    /// Wayland: another of our windows that reported the pointer during the drag, and where
    /// (its coordinates, points). While the button is held only the source window gets the
    /// pointer, so this happens only after the release, often in the same frame: a block or
    /// tab released outside its window drops there.
    pub entered: Option<(WindowId, Pos2)>,
    /// The press brought the source window to the front (it had or got the keyboard focus). On
    /// Windows a press on a block header or tab of an inactive window leaves it behind the
    /// others (dragsource.rs): it is then only as high as its last focus says.
    pub source_raised: bool,
}

/// A detached window following the pointer (physical screen pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowMove {
    /// Pointer minus the outer top-left corner of the window.
    pub grab: Vec2,
    /// Outer top-left corner at the start (points), for Esc.
    pub start: Pos2,
    /// Pointer at the press (physical pixels).
    pub press: Pos2,
    /// Points per pixel of the window at the start.
    pub ppp: f32,
    /// The window is hidden (the pointer is over another window).
    pub hidden: bool,
    /// Last position sent (points).
    pub sent: Option<Pos2>,
    /// egui of the window may still take the press as a click (on a header button, a double
    /// click on the title). The window does not move before egui rules that out.
    pub click_possible: bool,
    /// The window was maximized at the start: its normal outer top-left (points), where Esc
    /// puts it back before maximizing it again. `grab` is then for the restored window.
    pub maximized_from: Option<Pos2>,
}

/// Where things were in a window last frame (window coordinates, points).
#[derive(Debug, Clone)]
pub(crate) struct HitInfo {
    pub bar: Rect,
    /// All tabs in order (also those scrolled out of view).
    pub tabs: Vec<(TabId, Rect)>,
    /// The "+" button of the bar (a dragged block dropped there gets a new tab); nothing if none.
    pub plus: Rect,
    /// Area of the blocks.
    pub area: Rect,
    pub tab: Option<TabId>,
    pub blocks: Vec<(BlockId, Rect)>,
    /// The settings tab of the window: blocks cannot be dropped into it.
    pub settings_tab: Option<TabId>,
    /// The slim window of a detached block: nothing can be dropped into it.
    pub detached: bool,
    /// Thickness of the tab edge strips; 0 = none.
    pub edge_strip: f32,
}

impl Default for HitInfo {
    fn default() -> Self {
        Self {
            bar: Rect::NOTHING,
            tabs: Vec::new(),
            plus: Rect::NOTHING,
            area: Rect::NOTHING,
            tab: None,
            blocks: Vec::new(),
            settings_tab: None,
            detached: false,
            edge_strip: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum DropTarget {
    /// Insert the dragged tab before tab number `n` (0-based; `n` = count: at the end).
    TabSlot(usize),
    /// Drop the block on this block.
    Block {
        block: BlockId,
        zone: DropZone,
        rect: Rect,
    },
    /// Move the block into this tab (its empty area or its label in the bar).
    IntoTab(TabId),
    /// Move the block into a new tab at the end of this window's bar (the "+" button).
    NewTab,
    /// Dock the block to this edge of the whole tab (full height/width).
    TabEdge { tab: TabId, dir: Direction },
    /// A dragged file tab, or dragged files of a directory block, become tabs of this file block.
    FileTabs { block: BlockId, rect: Rect },
    /// A dragged file block docks into this file block of the same connection: all its files
    /// become tabs there (the middle square, which swaps other blocks).
    AsTabs { block: BlockId, rect: Rect },
}

/// Thickness of the tab edge strips of `hit` (at most a quarter of the area); 0 = none.
fn edge_strip_size(hit: &HitInfo) -> f32 {
    hit.edge_strip
        .min(hit.area.width() / 4.0)
        .min(hit.area.height() / 4.0)
        .max(0.0)
}

/// The tab edge whose strip contains `pos`, if any. The left and right strips run over the full
/// height, so the corners belong to them; the block zones start right inside the strips.
pub(crate) fn edge_strip_at(hit: &HitInfo, pos: Pos2) -> Option<Direction> {
    edge_within(hit, pos, edge_strip_size(hit))
}

/// The tab edge within `strip` of `pos` (the left and right edges win in the corners).
fn edge_within(hit: &HitInfo, pos: Pos2, strip: f32) -> Option<Direction> {
    let a = hit.area;
    if strip <= 0.0 || !a.contains(pos) {
        return None;
    }
    if pos.x < a.min.x + strip {
        Some(Direction::Left)
    } else if pos.x > a.max.x - strip {
        Some(Direction::Right)
    } else if pos.y < a.min.y + strip {
        Some(Direction::Up)
    } else if pos.y > a.max.y - strip {
        Some(Direction::Down)
    } else {
        None
    }
}

/// The tab of `hit` a dragged block `id` can dock to the edges of: not the settings tab, not an
/// empty one, and not for a block that is alone in it.
fn edge_dock_tab(hit: &HitInfo, id: BlockId) -> Option<TabId> {
    let tab = hit.tab.filter(|t| Some(*t) != hit.settings_tab)?;
    let alone = matches!(hit.blocks.as_slice(), [(only, _)] if *only == id);
    (!hit.detached && !hit.blocks.is_empty() && !alone).then_some(tab)
}

/// The tab and edge a block `id` dragged to `pos` would dock to.
fn edge_dock_at(hit: &HitInfo, id: BlockId, pos: Pos2) -> Option<(TabId, Direction)> {
    Some((edge_dock_tab(hit, id)?, edge_strip_at(hit, pos)?))
}

/// The insert position for a tab dropped at `x`: the number of tabs whose middle is left of it.
pub(crate) fn tab_gap(tabs: &[(TabId, Rect)], x: f32) -> usize {
    tabs.iter().filter(|(_, r)| r.center().x < x).count()
}

/// Final index for `Window::move_tab` / `Session::move_tab_to_window` from an insert position.
/// `from` is the tab's current index if it is in the same window (it leaves its slot first).
pub(crate) fn final_index(gap: usize, from: Option<usize>) -> usize {
    match from {
        Some(f) if gap > f => gap - 1,
        _ => gap,
    }
}

/// What is under `pos` for a drag of `kind`. `own_tab` is the tab of a dragged block (dropping
/// it into its own tab via the bar does nothing).
pub(crate) fn drop_target(
    kind: DragKind,
    hit: &HitInfo,
    pos: Pos2,
    own_tab: Option<TabId>,
    edge_percent: u32,
) -> Option<DropTarget> {
    if hit.detached {
        return None;
    }
    match kind {
        DragKind::Tab(_) => {
            let band = hit.bar.expand2(vec2(0.0, BAR_SLACK));
            band.contains(pos)
                .then(|| DropTarget::TabSlot(tab_gap(&hit.tabs, pos.x)))
        }
        // See `file_tab_target` (needs to know the file blocks).
        DragKind::Files(_) | DragKind::FileTab(..) => None,
        DragKind::Block(id) => {
            if hit.bar.contains(pos) {
                if hit.plus.contains(pos) {
                    return Some(DropTarget::NewTab);
                }
                let (tab, _) = hit.tabs.iter().find(|(_, r)| r.contains(pos))?;
                return (Some(*tab) != own_tab && Some(*tab) != hit.settings_tab)
                    .then_some(DropTarget::IntoTab(*tab));
            }
            if !hit.area.contains(pos) {
                return None;
            }
            if hit.blocks.is_empty() {
                return hit
                    .tab
                    .filter(|t| Some(*t) != own_tab && Some(*t) != hit.settings_tab)
                    .map(DropTarget::IntoTab);
            }
            if let Some((tab, dir)) = edge_dock_at(hit, id, pos) {
                return Some(DropTarget::TabEdge { tab, dir });
            }
            let (block, rect) = hit.blocks.iter().find(|(_, r)| r.contains(pos))?;
            if *block == id {
                return None;
            }
            let p = tangram_layout::Point::new(pos.x, pos.y);
            let zone = drop_zone_at(to_layout(*rect), p, edge_percent)?;
            Some(DropTarget::Block {
                block: *block,
                zone,
                rect: *rect,
            })
        }
    }
}

/// What is under `pos` for a dragged file tab: a file block of the same connection takes it as a
/// tab (`fit` says so per block), the edge zones of other blocks, the tab edges, an empty tab
/// and a tab in the bar make a new block with it. The middle of a block that does not take it,
/// and a file block of another connection, are no target.
pub(crate) fn file_tab_target(
    hit: &HitInfo,
    pos: Pos2,
    fit: &dyn Fn(BlockId) -> crate::filetabs::TabFit,
    edge_percent: u32,
) -> Option<DropTarget> {
    use crate::filetabs::TabFit;
    if hit.detached {
        return None;
    }
    let tab_ok = |t: &TabId| Some(*t) != hit.settings_tab;
    if hit.bar.contains(pos) {
        let (tab, _) = hit.tabs.iter().find(|(_, r)| r.contains(pos))?;
        return tab_ok(tab).then_some(DropTarget::IntoTab(*tab));
    }
    if !hit.area.contains(pos) {
        return None;
    }
    if hit.blocks.is_empty() {
        return hit.tab.filter(tab_ok).map(DropTarget::IntoTab);
    }
    if let Some(tab) = hit.tab.filter(tab_ok)
        && let Some(dir) = edge_strip_at(hit, pos)
    {
        return Some(DropTarget::TabEdge { tab, dir });
    }
    let (block, rect) = hit.blocks.iter().find(|(_, r)| r.contains(pos))?;
    match fit(*block) {
        TabFit::Into => Some(DropTarget::FileTabs {
            block: *block,
            rect: *rect,
        }),
        TabFit::Refuse => None,
        TabFit::Own if pos.y < rect.min.y + OWN_TOP => None,
        TabFit::Zones | TabFit::Own => {
            let p = tangram_layout::Point::new(pos.x, pos.y);
            match drop_zone_at(to_layout(*rect), p, edge_percent)? {
                DropZone::Center => None,
                zone => Some(DropTarget::Block {
                    block: *block,
                    zone,
                    rect: *rect,
                }),
            }
        }
    }
}

/// Height at the top of a file tab's own block (title and tab bar) where it is no target.
const OWN_TOP: f32 = crate::app::HEADER_H + crate::view::files::tabs::BAR_H + 8.0;

/// A block drag's target `target` with the middle of a block that the dragged block can dock
/// into as tabs (`can_dock(dragged, block)`: both file blocks of the same connection) turned into
/// [`DropTarget::AsTabs`]; there it does not swap. Everything else stays as it is.
pub(crate) fn dock_as_tabs(
    kind: DragKind,
    target: Option<DropTarget>,
    can_dock: &dyn Fn(BlockId, BlockId) -> bool,
) -> Option<DropTarget> {
    match (kind, target) {
        (
            DragKind::Block(id),
            Some(DropTarget::Block {
                block,
                zone: DropZone::Center,
                rect,
            }),
        ) if can_dock(id, block) => Some(DropTarget::AsTabs { block, rect }),
        _ => target,
    }
}

/// What is under `pos` for entries dragged out of directory block `from`: a file block that
/// takes them as tabs (`takes`: the same connection, and files among them) anywhere over it.
/// Other targets (folders of directory blocks) are the views' own (`BlockContent::file_drop`).
pub(crate) fn files_target(
    hit: &HitInfo,
    pos: Pos2,
    from: BlockId,
    takes: &dyn Fn(BlockId) -> bool,
) -> Option<DropTarget> {
    if !hit.area.contains(pos) {
        return None;
    }
    let (block, rect) = hit.blocks.iter().find(|(_, r)| r.contains(pos))?;
    (*block != from && takes(*block)).then_some(DropTarget::FileTabs {
        block: *block,
        rect: *rect,
    })
}

/// The side of a block a drop zone stands for (`None`: the middle).
pub(crate) fn zone_side(zone: DropZone) -> Option<Direction> {
    match zone {
        DropZone::Left => Some(Direction::Left),
        DropZone::Right => Some(Direction::Right),
        DropZone::Top => Some(Direction::Up),
        DropZone::Bottom => Some(Direction::Down),
        DropZone::Center => None,
    }
}

/// Whether a detached window moved by its block title (`kind`) is hidden while the pointer is
/// at `pos` over a window laid out as `hit`: only where the block can dock, i.e. over a drop
/// target. Over a detached window or a place without a
/// target it stays visible. A window that is `hidden` already stays hidden in the gap between
/// two blocks or two tabs, so that it does not flicker while crossing it.
pub(crate) fn hides_moving_window(
    kind: DragKind,
    hit: &HitInfo,
    pos: Pos2,
    own_tab: Option<TabId>,
    hidden: bool,
    edge_percent: u32,
) -> bool {
    if drop_target(kind, hit, pos, own_tab, edge_percent).is_some() {
        return true;
    }
    hidden && !hit.detached && in_gap(hit, pos)
}

/// `pos` lies between two blocks of the block area or between two tabs of the tab bar.
fn in_gap(hit: &HitInfo, pos: Pos2) -> bool {
    let between = |rects: &mut dyn Iterator<Item = Rect>| {
        let rects: Vec<Rect> = rects.collect();
        let bounds = rects.iter().fold(Rect::NOTHING, |a, r| a.union(*r));
        rects.len() > 1 && bounds.contains(pos) && !rects.iter().any(|r| r.contains(pos))
    };
    let blocks_tab = hit.tab.is_some() && hit.tab != hit.settings_tab;
    (blocks_tab && hit.area.contains(pos) && between(&mut hit.blocks.iter().map(|(_, r)| *r)))
        || (hit.bar.contains(pos) && between(&mut hit.tabs.iter().map(|(_, r)| *r)))
}

/// The part of `rect` a block dropped in `zone` would take.
pub(crate) fn zone_rect(rect: Rect, zone: DropZone) -> Rect {
    let c = rect.center();
    match zone {
        DropZone::Left => Rect::from_min_max(rect.min, pos2(c.x, rect.max.y)),
        DropZone::Right => Rect::from_min_max(pos2(c.x, rect.min.y), rect.max),
        DropZone::Top => Rect::from_min_max(rect.min, pos2(rect.max.x, c.y)),
        DropZone::Bottom => Rect::from_min_max(pos2(rect.min.x, c.y), rect.max),
        DropZone::Center => rect,
    }
}

/// The swap square of the block under `pos` while a block is dragged over it, and that block:
/// shown as a hint so that it can be found. `None` for other drags, over the dragged block
/// itself and where nothing can be dropped.
pub(crate) fn swap_hint(
    kind: DragKind,
    hit: &HitInfo,
    pos: Pos2,
    edge_percent: u32,
) -> Option<(BlockId, Rect)> {
    let DragKind::Block(id) = kind else {
        return None;
    };
    if hit.detached
        || hit.bar.contains(pos)
        || !hit.area.contains(pos)
        || edge_dock_at(hit, id, pos).is_some()
    {
        return None;
    }
    let (block, rect) = hit.blocks.iter().find(|(_, r)| r.contains(pos))?;
    if *block == id {
        return None;
    }
    let r = tangram_layout::swap_rect(to_layout(*rect), edge_percent);
    Some((*block, Rect::from_min_size(pos2(r.x, r.y), vec2(r.w, r.h))))
}

/// What the drag preview shows besides the target under the pointer: only one thing at a time, so
/// that it is clear what a drop does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DragHints {
    /// The swap square of this block (outlined in the dead zone, the drop target in it).
    pub swap: Option<(BlockId, Rect)>,
    /// The strip of the tab edge the pointer comes close to (faint; it becomes the target inside).
    pub near_edge: Option<Direction>,
}

/// The hints for a drag of `kind` at `pos` with `target` under it. The swap square shows only in
/// the dead zone of a block and as the target itself, never next to a dock preview; the strip of a
/// tab edge only when the pointer comes within twice its width of it and nothing else is shown.
pub(crate) fn drag_hints(
    kind: DragKind,
    hit: &HitInfo,
    pos: Pos2,
    target: Option<&DropTarget>,
    edge_percent: u32,
) -> DragHints {
    let swap = match target {
        None
        | Some(DropTarget::AsTabs { .. })
        | Some(DropTarget::Block {
            zone: DropZone::Center,
            ..
        }) => swap_hint(kind, hit, pos, edge_percent),
        _ => None,
    };
    let docks = match kind {
        DragKind::Block(id) => edge_dock_tab(hit, id).is_some(),
        // A file tab makes a new block: also next to a block alone in the tab.
        DragKind::FileTab(..) => {
            !hit.detached
                && !hit.blocks.is_empty()
                && hit.tab.is_some_and(|t| Some(t) != hit.settings_tab)
        }
        _ => false,
    };
    let near_edge = (docks && swap.is_none())
        .then(|| match target {
            Some(DropTarget::TabEdge { .. }) => None,
            _ => edge_within(hit, pos, 2.0 * edge_strip_size(hit)),
        })
        .flatten();
    DragHints { swap, near_edge }
}

/// Colour of the "Als Tab" zone (other than the swap and dock zones).
fn as_tab_color() -> egui::Color32 {
    Tok(AppColor::ChipOk).c()
}

/// Sort key of a window for the drag pointer (smaller = higher in the assumed stacking order): the
/// source window first if the press raised it (`source_first`), then the most recently focused;
/// never focused windows last.
fn stack_key(
    id: WindowId,
    focus_time: Option<Instant>,
    source: WindowId,
    source_first: bool,
) -> (bool, std::cmp::Reverse<Option<Instant>>) {
    (
        !(source_first && id == source),
        std::cmp::Reverse(focus_time),
    )
}

impl TangramApp {
    /// Width of the dock edge strips in percent (setting, clamped).
    pub(crate) fn dock_edge_percent(&self) -> u32 {
        tangram_layout::clamp_dock_edge_percent(self.config.settings.window.dock_edge_percent)
    }

    /// Starts dragging a tab or block in the current window.
    pub(crate) fn start_drag(&mut self, kind: DragKind, pos: Pos2) {
        let label = match kind {
            // Names of tabs and blocks are data.
            DragKind::Tab(t) => self.session.tab(t).map(|t| Text::data(t.name.clone())),
            DragKind::Block(b) => Some(Text::data(self.block_title(b))),
            DragKind::Files(_) => self.file_drag.as_ref().map(|f| files_label(&f.paths)),
            // Named by `start_file_tab_drag` (the views of its block are taken out meanwhile).
            DragKind::FileTab(..) => None,
        }
        .unwrap_or_else(|| Text::data(""));
        let window_size = self.win.screen.map_or(vec2(800.0, 600.0), |r| r.size());
        let (grab, size) = match kind {
            DragKind::Block(b) => self
                .win
                .hit
                .blocks
                .iter()
                .find(|(id, _)| *id == b)
                .map_or((vec2(40.0, 12.0), vec2(640.0, 400.0)), |(_, r)| {
                    (pos - r.min, r.size())
                }),
            DragKind::Tab(_) | DragKind::Files(_) | DragKind::FileTab(..) => {
                (pos.to_vec2(), window_size)
            }
        };
        let window_move = match kind {
            DragKind::Block(_) if self.window_is_detached(self.win.id) => self.window_move_start(),
            _ => None,
        };
        // The drag gets the pointer from now on, including the release of this press.
        self.end_capture();
        self.drag = Some(Drag {
            kind,
            source: self.win.id,
            local: pos,
            screen: self.win.local_to_screen(pos),
            released: false,
            cancelled: false,
            hover: None,
            label,
            grab,
            size,
            window_move,
            start: pos,
            moved: false,
            outside_since: None,
            entered: None,
            source_raised: crate::dragsource::press_raises(self.win.focused),
        });
    }

    /// Pointer moved / button released in the current window (only the source window of a
    /// drag reports).
    pub(crate) fn drag_pointer(&mut self, pos: Pos2, released: bool) {
        let screen = self.win.local_to_screen(pos);
        if let Some(d) = self.drag.as_mut().filter(|d| d.source == self.win.id) {
            if d.outside_since.is_some() {
                return; // Wayland: released outside, the drop is judged where it was released
            }
            d.local = pos;
            if d.window_move.is_none() {
                // A moving window reads the pointer from the system (undock.rs).
                d.screen = screen;
                d.moved |= moved_beyond(d.start, pos, DRAG_SLOP);
            }
            d.released |= released;
        }
    }

    /// The pointer left the source window during a drag (`PointerGone`). Only where window
    /// positions are unknown (Wayland), where the window keeps the pointer while the button is
    /// held and is told of leaving only after the release: if a release went missing (the
    /// desktop took the pointer), a drag outside ends there, any other is cancelled.
    pub(crate) fn drag_pointer_gone(&mut self) {
        if crate::winsys::has_positions() {
            return;
        }
        let content = self.win.content;
        if let Some(d) = self.drag.as_mut().filter(|d| d.source == self.win.id)
            && !d.released
        {
            if crate::undock::outside_window(content, d.local) {
                d.released = true;
            } else {
                d.cancelled = true;
            }
        }
    }

    /// Wayland: the pointer is in the current window, which is not the source of the drag
    /// ([`Drag::entered`], [`TangramApp::wait_for_enter`]).
    pub(crate) fn drag_pointer_entered(&mut self, pos: Pos2) {
        let id = self.win.id;
        if crate::winsys::has_positions() {
            return;
        }
        if let Some(d) = self.drag.as_mut().filter(|d| d.source != id) {
            d.entered = Some((id, pos));
        }
    }

    /// Wayland: the window the pointer entered after a release outside the source window, if
    /// the pointer is over its tab bar or blocks (like [`TangramApp::window_under`]; elsewhere,
    /// e.g. over its sidebar, the drop counts as outside all windows).
    fn entered_window(&self, d: &Drag) -> Option<(WindowId, Pos2)> {
        let (wid, pos) = d.entered?;
        let w = self.win_state(wid)?;
        (!w.minimized && w.hit.area.union(w.hit.bar).contains(pos)).then_some((wid, pos))
    }

    /// Wayland: the pointer left the current window, which is not the source of the drag.
    pub(crate) fn drag_pointer_left(&mut self) {
        let id = self.win.id;
        if let Some(d) = self
            .drag
            .as_mut()
            .filter(|d| d.entered.is_some_and(|(w, _)| w == id))
        {
            d.entered = None;
        }
    }

    /// Wayland: a block or tab released outside its window may lie over another of our windows, which
    /// is told of the pointer only after the release (pointer enter; positions of windows are
    /// not known there). Waits up to [`ENTER_WAIT`] for that; `true` while waiting.
    fn wait_for_enter(&mut self, ctx: &egui::Context, now: Instant) -> bool {
        if crate::winsys::has_positions() {
            return false;
        }
        let source_content = self
            .drag
            .as_ref()
            .and_then(|d| self.win_state(d.source))
            .map(|w| w.content);
        let Some(d) = self.drag.as_mut() else {
            return false;
        };
        // Blocks and tabs drop into other windows; entries of a directory block do not.
        let droppable = matches!(
            d.kind,
            DragKind::Block(_) | DragKind::Tab(_) | DragKind::FileTab(..)
        );
        if !droppable
            || d.window_move.is_some()
            || !d.moved
            || d.screen.is_some()
            || d.entered.is_some()
        {
            return false;
        }
        let outside =
            source_content.is_some_and(|content| crate::undock::outside_window(content, d.local));
        if !outside {
            return false;
        }
        let since = *d.outside_since.get_or_insert(now);
        match enter_wait_left(since, now) {
            Some(left) => {
                ctx.request_repaint_after_for(left, ViewportId::ROOT);
                true
            }
            None => false,
        }
    }

    pub(crate) fn cancel_drag(&mut self) {
        if let Some(d) = &mut self.drag {
            d.cancelled = true;
        }
    }

    pub(crate) fn drag_own_tab(&self, kind: DragKind) -> Option<TabId> {
        match kind {
            DragKind::Block(b) => self.session.locate_block(b).map(|(_, t)| t),
            DragKind::Tab(_) | DragKind::Files(_) | DragKind::FileTab(..) => None,
        }
    }

    /// The drop target of drag `kind` at `pos` over a window laid out as `hit`.
    fn target_of(&self, kind: DragKind, hit: &HitInfo, pos: Pos2) -> Option<DropTarget> {
        let edge = self.dock_edge_percent();
        match kind {
            DragKind::FileTab(from, uid) => {
                file_tab_target(hit, pos, &|b| self.file_tab_fit(from, uid, b), edge)
            }
            DragKind::Files(from) => {
                let f = self.file_drag.as_ref()?;
                if f.files.is_empty() {
                    return None;
                }
                let src = f.src.source();
                files_target(hit, pos, from, &|b| self.takes_files_as_tabs(src, b))
            }
            _ => {
                let own = self.drag_own_tab(kind);
                let target = dock_as_tabs(kind, drop_target(kind, hit, pos, own, edge), &|a, b| {
                    self.can_dock_block(a, b)
                });
                // A block that is alone in its tab already has a tab of its own in this window.
                match (kind, target) {
                    (DragKind::Block(b), Some(DropTarget::NewTab))
                        if own.is_some_and(|t| hit.tabs.iter().any(|(x, _)| *x == t))
                            && own
                                .and_then(|t| self.session.tab(t))
                                .is_some_and(|t| t.blocks() == [b]) =>
                    {
                        None
                    }
                    _ => target,
                }
            }
        }
    }

    /// The pointer of the drag in the current window's coordinates, if it is over it.
    pub(crate) fn drag_pos_here(&self) -> Option<Pos2> {
        let d = self.drag.as_ref()?;
        if d.window_move.is_some() && d.source == self.win.id {
            return None; // the window itself follows the pointer
        }
        let pos = match d.screen {
            Some(s) => self.win.screen_to_local(s)?,
            None if d.source == self.win.id => d.local,
            None => return None,
        };
        if !self.win.hit.area.union(self.win.hit.bar).contains(pos) {
            return None;
        }
        // A window above this one (e.g. a detached window over it) takes the pointer: the drop
        // goes there (`window_under`), so this window shows no target.
        if let Some(s) = d.screen
            && self.covered_by_other_window(d, s)
        {
            return None;
        }
        Some(pos)
    }

    /// Another window lies over the current one at `screen` (physical pixels), judged like
    /// [`TangramApp::window_under`]: the source window of the drag first, then the most recently
    /// focused; a source window that moves with the pointer does not count.
    fn covered_by_other_window(&self, d: &Drag, screen: Pos2) -> bool {
        let source_first = d.window_move.is_none() && d.source_raised;
        let key = |w: &WinState| stack_key(w.id, w.focus_time, d.source, source_first);
        let here = key(&self.win);
        self.other_wins().any(|w| {
            let moving = w.id == d.source && d.window_move.is_some();
            w.id != self.win.id
                && !moving
                && !w.minimized
                && key(w) < here
                && w.screen_to_local(screen)
                    .is_some_and(|p| w.hit.area.union(w.hit.bar).contains(p))
        })
    }

    /// While dragging a block over a tab of this window, activates that tab after a moment.
    /// Returns when to look again.
    pub(crate) fn drag_hover_tabs(&mut self, now: Instant) -> Option<Duration> {
        let d = self.drag.as_ref()?;
        if !matches!(
            d.kind,
            DragKind::Block(_) | DragKind::Files(_) | DragKind::FileTab(..)
        ) || d.released
        {
            return None;
        }
        let pos = self.drag_pos_here()?;
        let wid = self.win.id;
        let over = self
            .win
            .hit
            .tabs
            .iter()
            .find(|(_, r)| r.contains(pos))
            .map(|(t, _)| *t);
        let active = self.tab_id();
        let d = self.drag.as_mut()?;
        match over {
            Some(tab) if Some(tab) != active => match d.hover {
                Some((w, t, since)) if w == wid && t == tab => {
                    let waited = now.saturating_duration_since(since);
                    if waited >= HOVER_ACTIVATE {
                        d.hover = None;
                        if let Some(w) = self.session.window_mut(wid) {
                            let _ = w.activate(tab);
                        }
                        None
                    } else {
                        Some(HOVER_ACTIVATE - waited)
                    }
                }
                _ => {
                    d.hover = Some((wid, tab, now));
                    Some(HOVER_ACTIVATE)
                }
            },
            _ => {
                if d.hover.is_some_and(|(w, _, _)| w == wid) {
                    d.hover = None;
                }
                None
            }
        }
    }

    /// Drop indicator and the dragged thing's label, if the pointer is over this window.
    pub(crate) fn paint_drag(&self, ui: &egui::Ui) {
        let Some(d) = &self.drag else {
            return;
        };
        let Some(pos) = self.drag_pos_here() else {
            return;
        };
        let p = ui.painter();
        let stroke = Stroke::new(2.0, ACCENT);
        let edge = self.dock_edge_percent();
        let target = self.target_of(d.kind, &self.win.hit, pos);
        let hints = drag_hints(d.kind, &self.win.hit, pos, target.as_ref(), edge);
        // The small swap square, so that it can be found in the dead zone; over a file block
        // that the dragged one can dock into, it docks as tabs instead.
        if let Some((block, r)) = hints.swap {
            let as_tab = matches!(d.kind, DragKind::Block(id) if self.can_dock_block(id, block));
            let (color, icon) = if as_tab {
                (as_tab_color(), "layer-group")
            } else {
                (ACCENT.c(), "right-left")
            };
            p.rect_stroke(
                r,
                style::round(style::RADIUS_SM),
                Stroke::new(1.5, color.gamma_multiply(0.7)),
                StrokeKind::Inside,
            );
            // The swap symbol is in accent colour: the symbol variant that stands out (3:1).
            let icon_color = if as_tab { color } else { style::accent_icon() };
            crate::icons::paint(
                p,
                icon,
                r.center(),
                (r.width() * 0.45).clamp(12.0, 28.0),
                icon_color.gamma_multiply(0.8),
            );
            if as_tab {
                paint_as_tab_label(p, r);
            }
        }
        if let Some(dir) = hints.near_edge {
            self.paint_edge_strip(p, dir);
        }
        match target {
            Some(DropTarget::TabEdge { tab, dir }) => {
                // The final size: the layout is computed from the area like this afterwards.
                let exclude = match d.kind {
                    DragKind::Block(b) => Some(b),
                    _ => None,
                };
                let columns = self
                    .session
                    .tab(tab)
                    .map_or(1, |t| t.layout.edge_columns(exclude, dir));
                let r = from_layout(edge_dock_rect(
                    to_layout(self.win.hit.area),
                    GAP,
                    dir,
                    columns,
                ));
                let c = Tok(AppColor::DropEdge);
                p.rect_filled(r, style::round(style::RADIUS_SM), c);
                p.rect_stroke(
                    r,
                    style::round(style::RADIUS_SM),
                    Stroke::new(2.5, c.c().to_opaque()),
                    StrokeKind::Inside,
                );
                paint_tab_edge_label(p, r, c.c().to_opaque());
            }
            Some(DropTarget::TabSlot(n)) => {
                let tabs = &self.win.hit.tabs;
                let x = match tabs.get(n) {
                    Some((_, r)) => r.min.x,
                    None => tabs
                        .last()
                        .map_or(self.win.hit.bar.min.x + 4.0, |(_, r)| r.max.x),
                };
                let bar = self.win.hit.bar;
                p.line_segment(
                    [pos2(x, bar.min.y + 3.0), pos2(x, bar.max.y - 3.0)],
                    Stroke::new(3.0, ACCENT),
                );
            }
            Some(DropTarget::FileTabs { rect, .. }) => {
                let r = rect.shrink(2.0);
                p.rect_filled(r, style::round(style::RADIUS_SM), Tok(AppColor::DropZone));
                p.rect_stroke(
                    r,
                    style::round(style::RADIUS_SM),
                    stroke,
                    StrokeKind::Inside,
                );
            }
            Some(DropTarget::AsTabs { rect, .. }) => {
                let c = as_tab_color();
                let r = rect.shrink(2.0);
                p.rect_filled(r, style::round(style::RADIUS_SM), c.gamma_multiply(0.22));
                p.rect_stroke(
                    r,
                    style::round(style::RADIUS_SM),
                    Stroke::new(2.0, c),
                    StrokeKind::Inside,
                );
            }
            Some(DropTarget::Block { zone, rect, .. }) => {
                let r = zone_rect(rect, zone).shrink(2.0);
                p.rect_filled(r, style::round(style::RADIUS_SM), Tok(AppColor::DropZone));
                p.rect_stroke(
                    r,
                    style::round(style::RADIUS_SM),
                    stroke,
                    StrokeKind::Inside,
                );
            }
            Some(DropTarget::NewTab) => {
                // The "+" button, framed like the other targets, with what a drop does.
                let r = self.win.hit.plus.shrink(1.0);
                p.rect_filled(r, style::round(style::RADIUS_SM), Tok(AppColor::DropZone));
                p.rect_stroke(
                    r,
                    style::round(style::RADIUS_SM),
                    stroke,
                    StrokeKind::Inside,
                );
            }
            Some(DropTarget::IntoTab(tab)) => {
                let r = self
                    .win
                    .hit
                    .tabs
                    .iter()
                    .find(|(t, r)| *t == tab && r.contains(pos))
                    .map_or(self.win.hit.area, |(_, r)| *r)
                    .shrink(2.0);
                p.rect_filled(r, style::round(style::RADIUS_SM), Tok(AppColor::DropZone));
                p.rect_stroke(
                    r,
                    style::round(style::RADIUS_SM),
                    stroke,
                    StrokeKind::Inside,
                );
            }
            None => {}
        }
        // Label next to the pointer; entries over a file block open there instead of copying.
        let open_label = match (d.kind, target) {
            (DragKind::Files(_), Some(DropTarget::FileTabs { .. })) => {
                self.file_drag.as_ref().map(|f| open_label(&f.files))
            }
            // Over the "+": what the drop does.
            (_, Some(DropTarget::NewTab)) => Some(t::dnd::new_tab()),
            _ => None,
        };
        let label = open_label.as_ref().unwrap_or(&d.label);
        let font = FontId::new(12.5, FontFamily::Proportional);
        let galley = p.layout_no_wrap_t(label, font, Tok(AppColor::ToastText).c());
        let r = Rect::from_min_size(pos + vec2(14.0, 10.0), galley.size() + vec2(16.0, 8.0));
        p.rect_filled(r, style::round(style::RADIUS_SM), Tok(AppColor::ToastBg));
        p.rect_stroke(
            r,
            style::round(style::RADIUS_SM),
            Stroke::new(1.0, ACCENT),
            StrokeKind::Inside,
        );
        p.text_t(
            r.left_center() + vec2(8.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            FontId::new(12.5, FontFamily::Proportional),
            Tok(AppColor::ToastText).c(),
        );
    }

    /// The strip along tab edge `dir` that the dragged block comes close to: where it docks to the
    /// whole tab, faint and in the colour of the edge preview, with a line where the block zones begin.
    fn paint_edge_strip(&self, p: &egui::Painter, dir: Direction) {
        let hit = &self.win.hit;
        let (a, t) = (hit.area, edge_strip_size(hit));
        if t <= 0.0 {
            return;
        }
        let (strip, line) = match dir {
            Direction::Left => (
                Rect::from_min_max(a.min, pos2(a.min.x + t, a.max.y)),
                [pos2(a.min.x + t, a.min.y), pos2(a.min.x + t, a.max.y)],
            ),
            Direction::Right => (
                Rect::from_min_max(pos2(a.max.x - t, a.min.y), a.max),
                [pos2(a.max.x - t, a.min.y), pos2(a.max.x - t, a.max.y)],
            ),
            Direction::Up => (
                Rect::from_min_max(a.min, pos2(a.max.x, a.min.y + t)),
                [pos2(a.min.x, a.min.y + t), pos2(a.max.x, a.min.y + t)],
            ),
            Direction::Down => (
                Rect::from_min_max(pos2(a.min.x, a.max.y - t), a.max),
                [pos2(a.min.x, a.max.y - t), pos2(a.max.x, a.max.y - t)],
            ),
        };
        let c = Tok(AppColor::DropEdge).c();
        p.rect_filled(strip, 0.0, c.gamma_multiply(0.45));
        p.line_segment(line, Stroke::new(1.0, c.to_opaque()));
    }

    /// The window under the drag pointer and the pointer in its coordinates. The source window
    /// wins where windows overlap if the press brought it to the front ([`Drag::source_raised`]),
    /// then the most recently focused one; the real stacking order is not known to egui. A window
    /// moved by the drag is under the pointer itself and does not count.
    ///
    /// Without window positions (Wayland) only the source window is known: the pointer is over
    /// it or outside it.
    pub(crate) fn window_under(&self, d: &Drag) -> Option<(WindowId, Pos2)> {
        let Some(screen) = d.screen else {
            if !crate::winsys::has_positions()
                && self
                    .win_state(d.source)
                    .is_some_and(|w| crate::undock::outside_window(w.content, d.local))
            {
                return None;
            }
            return Some((d.source, d.local));
        };
        let source_first = d.window_move.is_none() && d.source_raised;
        // Most recently focused first (probably higher in the stacking order).
        let mut wins: Vec<&WinState> = self
            .wins()
            .filter(|w| w.id != d.source || d.window_move.is_none())
            .collect();
        wins.sort_by_key(|w| stack_key(w.id, w.focus_time, d.source, source_first));
        for w in wins {
            if w.minimized {
                continue;
            }
            if let Some(pos) = w.screen_to_local(screen)
                && w.hit.area.union(w.hit.bar).contains(pos)
            {
                return Some((w.id, pos));
            }
        }
        None
    }

    /// Applies a released drag (end of the frame, all windows are in `other_windows`).
    pub(crate) fn finish_drag(&mut self, ctx: &egui::Context) {
        let Some(d) = &self.drag else {
            return;
        };
        let exists = match d.kind {
            DragKind::Tab(t) => self.session.tab(t).is_some(),
            DragKind::Block(b) | DragKind::Files(b) | DragKind::FileTab(b, _) => {
                self.session.locate_block(b).is_some()
            }
        };
        if d.cancelled || !exists {
            if matches!(d.kind, DragKind::Files(_)) {
                self.file_drag = None;
            }
            if let Some(d) = self.drag.take() {
                self.end_window_move(ctx, &d, true);
                // Cancelled (Esc): the source window stays where it is at the release, and the
                // held press does not start the drag again.
                if let Some(w) = self.win_state_mut(d.source) {
                    w.activate_on_release = false;
                    w.drag_cancelled = d.cancelled;
                }
            }
            ctx.request_repaint_of(ViewportId::ROOT);
            return;
        }
        if !d.released {
            return;
        }
        if self.wait_for_enter(ctx, Instant::now()) {
            return;
        }
        let Some(d) = self.drag.take() else {
            return;
        };
        ctx.request_repaint_of(ViewportId::ROOT);
        if let DragKind::Files(from) = d.kind {
            let files = self.file_drag.take();
            if d.moved
                && let Some(files) = files
            {
                self.drop_files(ctx, &d, from, files);
            }
            return;
        }
        if !d.moved {
            // Released on the spot: a click (e.g. on a header button), not a drop.
            self.end_window_move(ctx, &d, true);
            return;
        }
        if let DragKind::FileTab(from, uid) = d.kind {
            self.drop_file_tab(ctx, &d, from, uid);
            return;
        }
        let Some((wid, pos)) = self.window_under(&d).or_else(|| self.entered_window(&d)) else {
            self.drop_outside(ctx, &d);
            return;
        };
        let Some(ws) = self.win_state(wid) else {
            self.end_window_move(ctx, &d, false);
            return;
        };
        let (area, viewport) = (ws.hit.area, ws.viewport);
        let hit = ws.hit.clone();
        let target = self.target_of(d.kind, &hit, pos);
        match (d.kind, target) {
            (DragKind::Block(b), Some(DropTarget::AsTabs { block, .. })) => {
                // A detached window it came from closes with it.
                self.dock_file_block(b, block);
            }
            (DragKind::Tab(tab), Some(DropTarget::TabSlot(gap))) => {
                let from = self.session.window(wid).and_then(|w| w.tab_index(tab));
                let to = final_index(gap, from);
                if let Ok(emptied) = self.session.move_tab_to_window(tab, wid, to) {
                    if let Some(e) = emptied {
                        self.remove_window(e);
                    }
                    if let Some(w) = self.session.window_mut(wid) {
                        let _ = w.activate(tab);
                    }
                }
            }
            (DragKind::Block(b), Some(DropTarget::Block { block, zone, .. })) => {
                let _ = self.session.move_block(b, block, zone);
            }
            (DragKind::Block(b), Some(DropTarget::TabEdge { tab, dir })) => {
                let _ = self.session.move_block_to_tab_edge(b, tab, dir);
            }
            (DragKind::Block(b), Some(DropTarget::IntoTab(tab))) => {
                let _ = self.session.move_block_to_tab(b, tab, to_layout(area), GAP);
            }
            (DragKind::Block(b), Some(DropTarget::NewTab)) => {
                self.move_block_to_new_tab(b, wid);
            }
            _ => {
                // Over a window but not on a target: a moved window stays at the pointer.
                self.end_window_move(ctx, &d, false);
                return;
            }
        }
        // Docked out of a detached window: it is gone (else it is shown again).
        self.end_window_move(ctx, &d, false);
        // The window that took the block gets the focus; the source too if the press left it
        // inactive (dragsource.rs).
        if wid != d.source || !d.source_raised {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
        }
        if let Some(w) = self.win_state_mut(wid) {
            w.scroll_to_active = true;
        }
    }
}

impl TangramApp {
    /// Moves block `b` into a new tab at the end of the bar of window `wid`, which becomes the
    /// active tab there. The block keeps running (only its place in the session changes).
    /// Returns whether anything changed.
    pub(crate) fn move_block_to_new_tab(&mut self, b: BlockId, wid: WindowId) -> bool {
        if !self.session.can_move_block_to_new_tab(b, wid) {
            return false;
        }
        let name = self.session.window(wid).map(|w| {
            let names: Vec<&str> = w.tabs.iter().map(|t| t.name.as_str()).collect();
            crate::tabbar::next_tab_name(&names)
        });
        let Ok((_, emptied)) = self.session.move_block_to_new_tab(b, wid, name.as_deref()) else {
            return false;
        };
        if let Some(e) = emptied {
            self.remove_window(e);
        }
        if let Some(w) = self.win_state_mut(wid) {
            w.scroll_to_active = true;
        }
        if wid == self.win.id {
            self.win.scroll_to_active = true;
        }
        true
    }

    /// Starts dragging tab `uid` of file block `block`; `name` (the file name) goes next to the pointer.
    pub(crate) fn start_file_tab_drag(
        &mut self,
        block: BlockId,
        uid: u64,
        name: String,
        pos: Pos2,
    ) {
        if self.drag.is_some() {
            return;
        }
        self.start_drag(DragKind::FileTab(block, uid), pos);
        if let Some(d) = &mut self.drag {
            // A file name is data.
            d.label = Text::data(name);
        }
    }

    /// A file tab released over a window: into the file block under the pointer or a new block
    /// there. Released outside all windows: nothing (it stays where it was).
    fn drop_file_tab(&mut self, ctx: &egui::Context, d: &Drag, from: BlockId, uid: u64) {
        use crate::filetabs::TabDest;
        // Released over the tab bar of its own block: the tab changes its place there. (The bar
        // set the gap while painting; elsewhere it is `None`.)
        if let Some(slot) = self.take_file_tab_drop_slot(from) {
            self.reorder_file_tab(from, uid, slot);
            return;
        }
        let Some((wid, pos)) = self.window_under(d).or_else(|| self.entered_window(d)) else {
            return;
        };
        let Some(ws) = self.win_state(wid) else {
            return;
        };
        let (area, viewport) = (ws.hit.area, ws.viewport);
        let hit = ws.hit.clone();
        let dest = match self.target_of(d.kind, &hit, pos) {
            Some(DropTarget::FileTabs { block, .. }) => TabDest::Into(block),
            Some(DropTarget::Block { block, zone, .. }) => match zone_side(zone) {
                Some(dir) => TabDest::Beside(block, dir),
                None => return,
            },
            Some(DropTarget::TabEdge { tab, dir }) => TabDest::TabEdge(tab, dir, area),
            Some(DropTarget::IntoTab(tab)) => TabDest::IntoTab(tab, area),
            Some(DropTarget::TabSlot(_) | DropTarget::AsTabs { .. } | DropTarget::NewTab)
            | None => {
                return;
            }
        };
        if self.move_file_tab(from, uid, dest).is_none() {
            return;
        }
        if wid != d.source {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
        }
        if let Some(w) = self.win_state_mut(wid) {
            w.scroll_to_active = true;
        }
    }
}

/// The "Als Tab" label under the middle square `r` of a block (the square can be small).
fn paint_as_tab_label(p: &egui::Painter, r: Rect) {
    let text = t::dnd::as_tab();
    let font = FontId::new(12.5, FontFamily::Proportional);
    let galley = p.layout_no_wrap_t(&text, font.clone(), Tok(AppColor::ToastText).c());
    let size = galley.size() + vec2(14.0, 6.0);
    let pill = Rect::from_center_size(pos2(r.center().x, r.max.y + 6.0 + size.y / 2.0), size);
    p.rect_filled(pill, style::round(style::RADIUS_SM), Tok(AppColor::ToastBg));
    p.rect_stroke(
        pill,
        style::round(style::RADIUS_SM),
        Stroke::new(1.0, as_tab_color()),
        StrokeKind::Inside,
    );
    p.text_t(
        pill.center(),
        Align2::CENTER_CENTER,
        &text,
        font,
        Tok(AppColor::ToastText).c(),
    );
}

/// The "Am Tab-Rand andocken" label in the middle of the tab edge preview `r` (framed in `color`).
fn paint_tab_edge_label(p: &egui::Painter, r: Rect, color: egui::Color32) {
    let text = t::dnd::tab_edge();
    let font = FontId::new(12.5, FontFamily::Proportional);
    let galley = p.layout_no_wrap_t(&text, font.clone(), Tok(AppColor::ToastText).c());
    let size = galley.size() + vec2(14.0, 6.0);
    let pill = Rect::from_center_size(r.center(), size);
    p.rect_filled(pill, style::round(style::RADIUS_SM), Tok(AppColor::ToastBg));
    p.rect_stroke(
        pill,
        style::round(style::RADIUS_SM),
        Stroke::new(1.0, color),
        StrokeKind::Inside,
    );
    p.text_t(
        pill.center(),
        Align2::CENTER_CENTER,
        &text,
        font,
        Tok(AppColor::ToastText).c(),
    );
}

/// Label of dragged entries over a file block: the files that open as tabs.
fn open_label(files: &[String]) -> Text {
    match files {
        [one] => t::dnd::open_one(file_name(one)),
        _ => t::dnd::open_many(files.len()),
    }
}

/// The last part of a path (either separator).
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(path)
}

/// Label of dragged entries: the name of one, else the count.
fn files_label(paths: &[String]) -> Text {
    match paths {
        [one] => t::dnd::copy_one(file_name(one)),
        _ => t::dnd::copy_many(paths.len()),
    }
}

impl TangramApp {
    /// Pointer of a drag of entries over the current window (window points); `None` for other drags.
    pub(crate) fn file_drag_pos(&self) -> Option<Pos2> {
        let d = self.drag.as_ref()?;
        if !matches!(d.kind, DragKind::Files(_)) || d.released || !d.moved {
            return None;
        }
        self.drag_pos_here()
    }

    /// Starts dragging entries of the directory block `block`.
    pub(crate) fn start_file_drag(&mut self, block: BlockId, files: FileDrag, pos: Pos2) {
        if self.drag.is_some() || files.paths.is_empty() {
            return;
        }
        self.file_drag = Some(files);
        self.start_drag(DragKind::Files(block), pos);
        if let Some(d) = &mut self.drag {
            // Started only after the pointer moved (the view checks that).
            d.moved = true;
        }
    }

    /// Entries released over a window: copy them into the directory block under the pointer, or
    /// open the files among them as tabs of the file block of the same connection under it.
    fn drop_files(&mut self, ctx: &egui::Context, d: &Drag, from: BlockId, files: FileDrag) {
        let Some((wid, pos)) = self.window_under(d) else {
            return; // outside all windows: nothing (no detaching)
        };
        let Some(ws) = self.win_state(wid) else {
            return;
        };
        let viewport = ws.viewport;
        if !files.files.is_empty() {
            let src = files.src.source();
            let target = files_target(&ws.hit, pos, from, &|b| self.takes_files_as_tabs(src, b));
            if let Some(DropTarget::FileTabs { block, .. }) = target {
                self.open_files_as_tabs(block, &files.files);
                if wid != d.source {
                    ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
                }
                return;
            }
        }
        let Some(block) = ws
            .hit
            .blocks
            .iter()
            .find(|(_, r)| r.contains(pos))
            .map(|(b, _)| *b)
        else {
            return;
        };
        // Copying inside the same block is not offered.
        if block == from {
            return;
        }
        let Some(target) = self
            .blocks
            .view(&block)
            .and_then(|v| v.top().file_drop(pos))
        else {
            return;
        };
        self.start_copy(block, Some(from), files, target);
        // The target block shows the progress and asks about conflicts: it gets the keyboard.
        if let Some((_, tab)) = self.session.locate_block(block)
            && let Some(t) = self.session.tab_mut(tab)
        {
            let _ = t.focus(block);
        }
        if wid != d.source {
            ctx.send_viewport_cmd_to(viewport, ViewportCommand::Focus);
        }
    }

    /// Copy dragged entries into `target`, shown in `block`.
    pub(crate) fn start_copy(
        &mut self,
        block: BlockId,
        from: Option<BlockId>,
        files: FileDrag,
        target: FileDrop,
    ) {
        use crate::transfers::Verb;
        let verb = match (files.src.is_local(), target.dst.is_local()) {
            (true, false) => Verb::Upload,
            (false, true) => Verb::Download,
            _ => Verb::Copy,
        };
        let conns = [files.src.connection_key(), target.dst.connection_key()]
            .into_iter()
            .flatten()
            .collect();
        let spec = tangram_fs::transfer::TransferSpec {
            src: files.src.fs().fs().clone(),
            items: files.paths,
            dst: target.dst.fs().fs().clone(),
            dst_dir: target.dir,
            rename: None,
            replace_without_asking: false,
            same_fs: files.src.source() == target.dst.source(),
        };
        let waker = self.waker.clone();
        if let Err(e) = self.transfers.start(
            block,
            from,
            verb,
            spec,
            true,
            conns,
            Arc::new(move || waker()),
        ) {
            self.transfers.fail(block, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows sorted for the drag pointer.
    fn stacked(wins: &[(u64, Option<Instant>)], source: u64, source_first: bool) -> Vec<u64> {
        let mut v = wins.to_vec();
        v.sort_by_key(|(id, t)| stack_key(WindowId(*id), *t, WindowId(source), source_first));
        v.into_iter().map(|(id, _)| id).collect()
    }

    #[test]
    fn a_raised_source_window_wins_over_more_recently_focused_ones() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        let wins = [(1, Some(t0)), (2, Some(t1)), (3, None)];
        assert_eq!(stacked(&wins, 1, true), vec![1, 2, 3]);
    }

    #[test]
    fn a_source_left_behind_by_the_press_keeps_its_place() {
        // Window 2 was in front; the press on a header of window 1 did not raise it: a block
        // dragged over both goes to window 2.
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        let wins = [(1, Some(t0)), (2, Some(t1)), (3, None)];
        assert_eq!(stacked(&wins, 1, false), vec![2, 1, 3]);
        // Was window 1 in front anyway, it stays first.
        let wins = [(1, Some(t1)), (2, Some(t0))];
        assert_eq!(stacked(&wins, 1, false), vec![1, 2]);
    }

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    fn hit() -> HitInfo {
        HitInfo {
            bar: r(0.0, 0.0, 800.0, 30.0),
            plus: Rect::NOTHING,
            tabs: vec![
                (TabId(1), r(4.0, 0.0, 100.0, 30.0)),
                (TabId(2), r(104.0, 0.0, 100.0, 30.0)),
                (TabId(3), r(204.0, 0.0, 100.0, 30.0)),
            ],
            area: r(0.0, 30.0, 800.0, 570.0),
            tab: Some(TabId(1)),
            blocks: vec![
                (BlockId(10), r(0.0, 30.0, 398.0, 570.0)),
                (BlockId(11), r(402.0, 30.0, 398.0, 570.0)),
            ],
            settings_tab: None,
            detached: false,
            edge_strip: 0.0,
        }
    }

    /// Like `hit()` with the 14 point edge strips switched on.
    fn hit_strips() -> HitInfo {
        HitInfo {
            edge_strip: EDGE_STRIP,
            ..hit()
        }
    }

    #[test]
    fn a_block_on_the_plus_button_makes_a_new_tab() {
        let mut h = hit();
        h.plus = r(304.0, 0.0, 28.0, 30.0);
        let block = DragKind::Block(BlockId(10));
        let at = |h: &HitInfo, p: Pos2| drop_target(block, h, p, Some(TabId(1)), 20);
        assert_eq!(at(&h, pos2(310.0, 10.0)), Some(DropTarget::NewTab));
        assert_eq!(at(&h, pos2(331.0, 29.0)), Some(DropTarget::NewTab));
        // Next to the button, on the bar: nothing; below it: the block area as before.
        assert_eq!(at(&h, pos2(340.0, 10.0)), None);
        assert_ne!(at(&h, pos2(310.0, 100.0)), Some(DropTarget::NewTab));
        // Also from a window without the dragged block's tab, and for a block of another tab.
        assert_eq!(
            drop_target(block, &h, pos2(310.0, 10.0), None, 20),
            Some(DropTarget::NewTab)
        );
        // Tabs are no target of the button; tab drags and a bar without button stay as they were.
        assert_eq!(
            drop_target(DragKind::Tab(TabId(1)), &h, pos2(310.0, 10.0), None, 20),
            Some(DropTarget::TabSlot(3))
        );
        h.plus = Rect::NOTHING;
        assert_eq!(at(&h, pos2(310.0, 10.0)), None);
        // The button of a detached window (no bar) is no target.
        h.plus = r(304.0, 0.0, 28.0, 30.0);
        h.detached = true;
        assert_eq!(at(&h, pos2(310.0, 10.0)), None);
    }

    #[test]
    fn tab_gap_and_final_index() {
        let h = hit();
        assert_eq!(tab_gap(&h.tabs, 0.0), 0);
        assert_eq!(tab_gap(&h.tabs, 53.0), 0);
        assert_eq!(tab_gap(&h.tabs, 55.0), 1);
        assert_eq!(tab_gap(&h.tabs, 160.0), 2);
        assert_eq!(tab_gap(&h.tabs, 700.0), 3);
        // Same window, tab 0 dragged right past tab 1: ends at index 1.
        assert_eq!(final_index(2, Some(0)), 1);
        // Dropped on its own slot (either side): stays.
        assert_eq!(final_index(0, Some(0)), 0);
        assert_eq!(final_index(1, Some(0)), 0);
        // Tab 2 dragged to the front.
        assert_eq!(final_index(0, Some(2)), 0);
        // To the end.
        assert_eq!(final_index(3, Some(0)), 2);
        // From another window: the insert position as is.
        assert_eq!(final_index(3, None), 3);
    }

    #[test]
    fn tab_drop_needs_the_bar() {
        let h = hit();
        let k = DragKind::Tab(TabId(1));
        assert_eq!(
            drop_target(k, &h, pos2(160.0, 10.0), None, 20),
            Some(DropTarget::TabSlot(2))
        );
        // Slightly below the bar still counts, deep in the blocks not.
        assert_eq!(
            drop_target(k, &h, pos2(500.0, 50.0), None, 20),
            Some(DropTarget::TabSlot(3))
        );
        assert_eq!(drop_target(k, &h, pos2(500.0, 300.0), None, 20), None);
    }

    #[test]
    fn swap_square_hint_only_over_other_blocks() {
        let h = hit();
        let k = DragKind::Block(BlockId(10));
        // Over the other block: the square in its middle (79.6 px, centred), also in the dead zone.
        let (b, sq) = swap_hint(k, &h, pos2(500.0, 200.0), 20).expect("hint");
        assert_eq!(b, BlockId(11));
        assert!((sq.width() - 79.6).abs() < 0.1 && sq.center().distance(pos2(601.0, 315.0)) < 0.1);
        // Over the dragged block itself, the bar, outside and for tabs/files: none.
        assert_eq!(swap_hint(k, &h, pos2(100.0, 300.0), 20), None);
        assert_eq!(swap_hint(k, &h, pos2(150.0, 10.0), 20), None);
        assert_eq!(swap_hint(k, &h, pos2(500.0, 700.0), 20), None);
        assert_eq!(
            swap_hint(DragKind::Tab(TabId(1)), &h, pos2(500.0, 200.0), 20),
            None
        );
        let mut d = hit();
        d.detached = true;
        assert_eq!(swap_hint(k, &d, pos2(500.0, 200.0), 20), None);
    }

    #[test]
    fn the_middle_docks_a_file_block_as_tabs_where_it_can() {
        let h = hit();
        let k = DragKind::Block(BlockId(10));
        let mid = pos2(601.0, 315.0);
        let at = |p: Pos2, can: &dyn Fn(BlockId, BlockId) -> bool| {
            dock_as_tabs(k, drop_target(k, &h, p, Some(TabId(1)), 20), can)
        };
        // Two file blocks of the same connection: the middle docks as tabs (no swap).
        let same = |a: BlockId, b: BlockId| a == BlockId(10) && b == BlockId(11);
        assert_eq!(
            at(mid, &same),
            Some(DropTarget::AsTabs {
                block: BlockId(11),
                rect: r(402.0, 30.0, 398.0, 570.0),
            })
        );
        // The edges still dock beside it; the dead zone is still nothing.
        assert!(matches!(
            at(pos2(790.0, 300.0), &same),
            Some(DropTarget::Block {
                zone: DropZone::Right,
                ..
            })
        ));
        assert_eq!(at(pos2(500.0, 200.0), &same), None);
        // Another connection or another kind of block: the middle swaps as before.
        assert!(matches!(
            at(mid, &|_, _| false),
            Some(DropTarget::Block {
                zone: DropZone::Center,
                ..
            })
        ));
        // Other drags are never turned into it.
        let tab = DragKind::Tab(TabId(2));
        assert_eq!(
            dock_as_tabs(tab, Some(DropTarget::TabSlot(1)), &|_, _| true),
            Some(DropTarget::TabSlot(1))
        );
    }

    #[test]
    fn dragged_files_open_as_tabs_in_a_file_block_of_their_connection() {
        let h = hit();
        let from = BlockId(10);
        let takes = |b: BlockId| b == BlockId(11);
        // Anywhere over that file block.
        for p in [pos2(601.0, 315.0), pos2(790.0, 590.0), pos2(410.0, 40.0)] {
            assert_eq!(
                files_target(&h, p, from, &takes),
                Some(DropTarget::FileTabs {
                    block: BlockId(11),
                    rect: r(402.0, 30.0, 398.0, 570.0),
                }),
                "{p:?}"
            );
        }
        // Not over another connection's block, the directory block itself, the bar or outside.
        assert_eq!(files_target(&h, pos2(601.0, 315.0), from, &|_| false), None);
        assert_eq!(files_target(&h, pos2(100.0, 300.0), from, &|_| true), None);
        assert_eq!(files_target(&h, pos2(150.0, 10.0), from, &takes), None);
        assert_eq!(files_target(&h, pos2(900.0, 300.0), from, &takes), None);
    }

    #[test]
    fn labels_of_dragged_files() {
        assert_eq!(file_name("/a/b/c.txt"), "c.txt");
        assert_eq!(file_name(r"C:\x\y.md"), "y.md");
        assert_eq!(file_name("/a/dir/"), "dir");
        let one = open_label(&["/a/c.txt".to_owned()]);
        assert!(one.resolve_in(tangram_i18n::Lang::En).contains("c.txt"));
        let two = open_label(&["/a".to_owned(), "/b".to_owned()]);
        assert!(two.resolve_in(tangram_i18n::Lang::De).contains('2'));
    }

    #[test]
    fn block_drop_targets() {
        let h = hit();
        let k = DragKind::Block(BlockId(10));
        // On the other block: edge zone / centre.
        assert_eq!(
            drop_target(k, &h, pos2(790.0, 300.0), Some(TabId(1)), 20),
            Some(DropTarget::Block {
                block: BlockId(11),
                zone: DropZone::Right,
                rect: h.blocks[1].1
            })
        );
        assert!(matches!(
            drop_target(k, &h, pos2(600.0, 300.0), Some(TabId(1)), 20),
            Some(DropTarget::Block {
                zone: DropZone::Center,
                ..
            })
        ));
        // Dead zone between the edge strips and the swap square: no target, no preview.
        assert_eq!(
            drop_target(k, &h, pos2(500.0, 200.0), Some(TabId(1)), 20),
            None
        );
        assert_eq!(
            drop_target(k, &h, pos2(700.0, 450.0), Some(TabId(1)), 20),
            None
        );
        // The edge strip follows the setting: 40 % makes (500, 200) a left edge.
        assert!(matches!(
            drop_target(k, &h, pos2(500.0, 200.0), Some(TabId(1)), 40),
            Some(DropTarget::Block {
                zone: DropZone::Left,
                ..
            })
        ));
        // On itself, in the gap, outside: nothing.
        assert_eq!(
            drop_target(k, &h, pos2(100.0, 300.0), Some(TabId(1)), 20),
            None
        );
        assert_eq!(
            drop_target(k, &h, pos2(400.0, 300.0), Some(TabId(1)), 20),
            None
        );
        assert_eq!(
            drop_target(k, &h, pos2(100.0, 700.0), Some(TabId(1)), 20),
            None
        );
        // On a tab label: into that tab, but not into its own.
        assert_eq!(
            drop_target(k, &h, pos2(150.0, 10.0), Some(TabId(1)), 20),
            Some(DropTarget::IntoTab(TabId(2)))
        );
        assert_eq!(
            drop_target(k, &h, pos2(50.0, 10.0), Some(TabId(1)), 20),
            None
        );
        assert_eq!(
            drop_target(k, &h, pos2(600.0, 10.0), Some(TabId(1)), 20),
            None
        );
        // Empty tab: the whole area.
        let mut empty = hit();
        empty.blocks.clear();
        empty.tab = Some(TabId(2));
        assert_eq!(
            drop_target(k, &empty, pos2(300.0, 300.0), Some(TabId(1)), 20),
            Some(DropTarget::IntoTab(TabId(2)))
        );
        // The settings tab takes no blocks: neither its area nor its label is a target.
        empty.settings_tab = Some(TabId(2));
        assert_eq!(
            drop_target(k, &empty, pos2(300.0, 300.0), Some(TabId(1)), 20),
            None
        );
        assert_eq!(
            drop_target(k, &empty, pos2(150.0, 10.0), Some(TabId(1)), 20),
            None
        );
    }

    #[test]
    fn nothing_drops_into_a_detached_window() {
        let mut h = hit();
        h.detached = true;
        let k = DragKind::Block(BlockId(99));
        assert_eq!(drop_target(k, &h, pos2(600.0, 300.0), None, 20), None);
        assert_eq!(drop_target(k, &h, pos2(150.0, 10.0), None, 20), None);
        let k = DragKind::Tab(TabId(7));
        assert_eq!(drop_target(k, &h, pos2(150.0, 10.0), None, 20), None);
    }

    #[test]
    fn a_moving_detached_window_hides_only_where_it_can_dock() {
        // The dragged block lives in its own detached window (tab 50).
        let k = DragKind::Block(BlockId(99));
        let own = Some(TabId(50));
        let h = hit();
        for hidden in [false, true] {
            // On a block or a tab label of a normal window: it can dock there.
            assert!(hides_moving_window(
                k,
                &h,
                pos2(30.0, 300.0),
                own,
                hidden,
                20
            ));
            // The swap square in the middle of a block docks (swaps) too.
            assert!(hides_moving_window(
                k,
                &h,
                pos2(199.0, 315.0),
                own,
                hidden,
                20
            ));
            assert!(hides_moving_window(
                k,
                &h,
                pos2(150.0, 10.0),
                own,
                hidden,
                20
            ));
            // The free part of the tab bar and below the blocks: no target, stays visible.
            assert!(!hides_moving_window(
                k,
                &h,
                pos2(600.0, 10.0),
                own,
                hidden,
                20
            ));
            assert!(!hides_moving_window(
                k,
                &h,
                pos2(100.0, 700.0),
                own,
                hidden,
                20
            ));
        }
        // In the dead zone of a block: visible, nothing to drop on;
        // a bigger edge strip moves the border.
        assert!(!hides_moving_window(
            k,
            &h,
            pos2(100.0, 300.0),
            own,
            false,
            20
        ));
        assert!(!hides_moving_window(
            k,
            &h,
            pos2(100.0, 300.0),
            own,
            true,
            20
        ));
        assert!(hides_moving_window(
            k,
            &h,
            pos2(100.0, 300.0),
            own,
            false,
            40
        ));
        // Between two blocks: only a hidden window stays hidden (no flicker), a visible one
        // is not hidden there.
        assert!(!hides_moving_window(
            k,
            &h,
            pos2(400.0, 300.0),
            own,
            false,
            20
        ));
        assert!(hides_moving_window(
            k,
            &h,
            pos2(400.0, 300.0),
            own,
            true,
            20
        ));
        // Over another detached window: never hidden.
        let mut d = hit();
        d.detached = true;
        for (p, hidden) in [(pos2(100.0, 300.0), false), (pos2(400.0, 300.0), true)] {
            assert!(!hides_moving_window(k, &d, p, own, hidden, 20));
        }
        // Over the settings tab: no target, also not in a "gap".
        let mut st = hit();
        st.blocks.clear();
        st.settings_tab = st.tab;
        assert!(!hides_moving_window(
            k,
            &st,
            pos2(300.0, 300.0),
            own,
            true,
            20
        ));
    }

    #[test]
    fn a_drop_outside_waits_a_moment_for_another_window() {
        let t0 = Instant::now();
        assert_eq!(enter_wait_left(t0, t0), Some(ENTER_WAIT));
        let later = t0 + Duration::from_millis(100);
        assert_eq!(enter_wait_left(t0, later), Some(Duration::from_millis(50)));
        assert_eq!(enter_wait_left(t0, t0 + ENTER_WAIT), None);
        assert_eq!(enter_wait_left(t0, t0 + Duration::from_secs(2)), None);
        // A clock that went back (should not happen with Instant): wait the full time.
        assert_eq!(enter_wait_left(later, t0), Some(ENTER_WAIT));
    }

    #[test]
    fn a_press_without_movement_is_no_drag() {
        let p = pos2(100.0, 20.0);
        assert!(!moved_beyond(p, p, DRAG_SLOP));
        assert!(!moved_beyond(p, pos2(103.0, 22.0), DRAG_SLOP));
        assert!(moved_beyond(p, pos2(105.0, 20.0), DRAG_SLOP));
        assert!(moved_beyond(p, pos2(100.0, 14.0), DRAG_SLOP));
    }

    #[test]
    fn zone_rects() {
        let rect = r(0.0, 0.0, 100.0, 50.0);
        assert_eq!(zone_rect(rect, DropZone::Left), r(0.0, 0.0, 50.0, 50.0));
        assert_eq!(zone_rect(rect, DropZone::Bottom), r(0.0, 25.0, 100.0, 25.0));
        assert_eq!(zone_rect(rect, DropZone::Center), rect);
    }

    #[test]
    fn edge_strips_win_inside_their_width_only() {
        let h = hit_strips();
        let k = DragKind::Block(BlockId(10));
        let at = |x, y| drop_target(k, &h, pos2(x, y), Some(TabId(1)), 20);
        let edge = |dir| Some(DropTarget::TabEdge { tab: TabId(1), dir });
        // Block 11 spans 402..800: its right zone starts right inside the strip (786).
        assert_eq!(at(795.0, 300.0), edge(Direction::Right));
        assert!(matches!(
            at(785.0, 300.0),
            Some(DropTarget::Block {
                block: BlockId(11),
                zone: DropZone::Right,
                ..
            })
        ));
        // Left strip: also over the dragged block itself (it would only be resized).
        assert_eq!(at(5.0, 300.0), edge(Direction::Left));
        assert_eq!(at(100.0, 300.0), None);
        // Top and bottom of the area (30..600) between the vertical strips.
        assert_eq!(at(500.0, 35.0), edge(Direction::Up));
        assert_eq!(at(500.0, 595.0), edge(Direction::Down));
        assert!(matches!(
            at(500.0, 45.0),
            Some(DropTarget::Block {
                zone: DropZone::Top,
                ..
            })
        ));
        // Corners belong to the left/right strips.
        assert_eq!(at(5.0, 35.0), edge(Direction::Left));
        assert_eq!(at(795.0, 595.0), edge(Direction::Right));
        // The gap between the blocks is not an edge.
        assert_eq!(at(400.0, 300.0), None);
        // Without strips (0) the old behaviour: the right zone of block 11.
        assert!(matches!(
            drop_target(k, &hit(), pos2(795.0, 300.0), Some(TabId(1)), 20),
            Some(DropTarget::Block {
                zone: DropZone::Right,
                ..
            })
        ));
    }

    #[test]
    fn edge_strips_are_limited_to_valid_targets() {
        let k = DragKind::Block(BlockId(10));
        let p = pos2(5.0, 300.0);
        // Settings tab, detached window, alone in the tab: no edge dock.
        let mut h = hit_strips();
        h.settings_tab = Some(TabId(1));
        assert_eq!(drop_target(k, &h, p, None, 20), None);
        let mut h = hit_strips();
        h.detached = true;
        assert_eq!(drop_target(k, &h, p, None, 20), None);
        let mut h = hit_strips();
        h.blocks.truncate(1);
        assert_eq!(drop_target(k, &h, p, None, 20), None);
        // A block of another tab or window can dock to a tab with a single block.
        assert_eq!(
            drop_target(DragKind::Block(BlockId(99)), &h, p, None, 20),
            Some(DropTarget::TabEdge {
                tab: TabId(1),
                dir: Direction::Left
            })
        );
        // Not for tabs or files, and no swap hint in a strip.
        let h = hit_strips();
        assert_eq!(
            drop_target(DragKind::Files(BlockId(10)), &h, p, None, 20),
            None
        );
        assert_eq!(swap_hint(k, &h, pos2(795.0, 300.0), 20), None);
        assert!(swap_hint(k, &h, pos2(500.0, 200.0), 20).is_some());
        // Tiny areas: the strip is at most a quarter.
        let mut h = hit_strips();
        h.area = r(0.0, 30.0, 40.0, 40.0);
        assert_eq!(edge_strip_at(&h, pos2(9.0, 50.0)), Some(Direction::Left));
        assert_eq!(edge_strip_at(&h, pos2(11.0, 50.0)), None);
    }

    #[test]
    fn the_preview_shows_one_thing_at_a_time() {
        let k = DragKind::Block(BlockId(11));
        let h = hit_strips();
        let hints = |x: f32, y: f32| {
            let p = pos2(x, y);
            let target = drop_target(k, &h, p, None, 20);
            (target, drag_hints(k, &h, p, target.as_ref(), 20))
        };
        // Dead zone of block 10: only the swap square, no strip.
        let (t, d) = hints(199.0, 200.0);
        assert_eq!(t, None);
        assert_eq!(d.swap.map(|s| s.0), Some(BlockId(10)));
        assert_eq!(d.near_edge, None);
        // In the swap square: it is the target, nothing else.
        let (t, d) = hints(199.0, 315.0);
        assert!(matches!(
            t,
            Some(DropTarget::Block {
                zone: DropZone::Center,
                ..
            })
        ));
        assert!(d.swap.is_some());
        assert_eq!(d.near_edge, None);
        // A side zone away from the tab edge: no swap square, no strip.
        let (t, d) = hints(60.0, 315.0);
        assert!(matches!(
            t,
            Some(DropTarget::Block {
                zone: DropZone::Left,
                ..
            })
        ));
        assert_eq!(
            d,
            DragHints {
                swap: None,
                near_edge: None
            }
        );
        // Close to the tab edge: the strip of that edge shows up.
        let (_, d) = hints(20.0, 315.0);
        assert_eq!(d.swap, None);
        assert_eq!(d.near_edge, Some(Direction::Left));
        // In the strip: the tab edge is the target, shown by its own preview only.
        let (t, d) = hints(5.0, 315.0);
        assert_eq!(
            t,
            Some(DropTarget::TabEdge {
                tab: TabId(1),
                dir: Direction::Left
            })
        );
        assert_eq!(
            d,
            DragHints {
                swap: None,
                near_edge: None
            }
        );
        // Tabs and files get no hints.
        let p = pos2(20.0, 315.0);
        assert_eq!(
            drag_hints(DragKind::Tab(TabId(1)), &h, p, None, 20),
            DragHints {
                swap: None,
                near_edge: None
            }
        );
    }
}

#[cfg(test)]
mod file_tab_tests {
    use super::*;
    use crate::filetabs::TabFit;

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    /// Block 10 (the tab's own block), 11 a file block of the same connection, 12 one of another
    /// connection, 13 a terminal.
    fn hit() -> HitInfo {
        HitInfo {
            bar: r(0.0, 0.0, 800.0, 30.0),
            plus: Rect::NOTHING,
            tabs: vec![
                (TabId(1), r(4.0, 0.0, 100.0, 30.0)),
                (TabId(2), r(104.0, 0.0, 100.0, 30.0)),
            ],
            area: r(0.0, 30.0, 800.0, 570.0),
            tab: Some(TabId(1)),
            blocks: vec![
                (BlockId(10), r(0.0, 30.0, 398.0, 280.0)),
                (BlockId(11), r(402.0, 30.0, 398.0, 280.0)),
                (BlockId(12), r(0.0, 314.0, 398.0, 286.0)),
                (BlockId(13), r(402.0, 314.0, 398.0, 286.0)),
            ],
            settings_tab: Some(TabId(2)),
            detached: false,
            edge_strip: 0.0,
        }
    }

    fn fit(b: BlockId) -> TabFit {
        match b.0 {
            11 => TabFit::Into,
            10 => TabFit::Own,
            12 => TabFit::Refuse,
            _ => TabFit::Zones,
        }
    }

    fn at(h: &HitInfo, x: f32, y: f32) -> Option<DropTarget> {
        file_tab_target(h, pos2(x, y), &fit, 20)
    }

    #[test]
    fn a_file_block_of_the_same_connection_takes_the_tab_anywhere() {
        let h = hit();
        // Its middle and its edges alike.
        for (x, y) in [(600.0, 170.0), (405.0, 40.0), (795.0, 300.0)] {
            assert!(
                matches!(at(&h, x, y), Some(DropTarget::FileTabs { block, .. }) if block == BlockId(11)),
                "{x},{y}"
            );
        }
        // Another connection: nothing, also not at its edges.
        assert_eq!(at(&h, 200.0, 450.0), None);
        assert_eq!(at(&h, 5.0, 450.0), None);
    }

    #[test]
    fn other_blocks_take_a_new_block_at_their_edges_only() {
        let h = hit();
        assert!(matches!(
            at(&h, 790.0, 450.0),
            Some(DropTarget::Block { block, zone: DropZone::Right, .. }) if block == BlockId(13)
        ));
        // The middle would swap blocks: nothing for a tab.
        assert_eq!(at(&h, 601.0, 457.0), None);
        // The tab's own block: beside it.
        assert!(matches!(
            at(&h, 390.0, 170.0),
            Some(DropTarget::Block { block, zone: DropZone::Right, .. }) if block == BlockId(10)
        ));
        // ... but not over its own title and tab bar (released there it stays a tab).
        assert_eq!(at(&h, 200.0, 40.0), None);
        assert_eq!(at(&h, 200.0, 85.0), None);
        // The top edge of another block still takes it.
        assert!(matches!(
            at(&h, 600.0, 40.0),
            Some(DropTarget::FileTabs { .. })
        ));
        assert!(matches!(
            at(&h, 600.0, 330.0),
            Some(DropTarget::Block {
                zone: DropZone::Top,
                ..
            })
        ));
    }

    #[test]
    fn tabs_and_edges_of_the_window() {
        let h = hit();
        // A tab in the bar: a new block there; never the settings tab.
        assert_eq!(at(&h, 50.0, 10.0), Some(DropTarget::IntoTab(TabId(1))));
        assert_eq!(at(&h, 150.0, 10.0), None);
        // The edge strips of the tab.
        let s = HitInfo {
            edge_strip: EDGE_STRIP,
            ..hit()
        };
        assert_eq!(
            at(&s, 3.0, 300.0),
            Some(DropTarget::TabEdge {
                tab: TabId(1),
                dir: Direction::Left
            })
        );
        // An empty tab takes it; a detached window nothing.
        let empty = HitInfo {
            blocks: Vec::new(),
            ..hit()
        };
        assert_eq!(
            at(&empty, 300.0, 300.0),
            Some(DropTarget::IntoTab(TabId(1)))
        );
        let detached = HitInfo {
            detached: true,
            ..hit()
        };
        assert_eq!(at(&detached, 600.0, 170.0), None);
        // The generic drop target knows nothing about file tabs.
        assert_eq!(
            drop_target(
                DragKind::FileTab(BlockId(10), 1),
                &h,
                pos2(600.0, 170.0),
                None,
                20
            ),
            None
        );
    }

    #[test]
    fn zones_name_the_side() {
        assert_eq!(zone_side(DropZone::Top), Some(Direction::Up));
        assert_eq!(zone_side(DropZone::Bottom), Some(Direction::Down));
        assert_eq!(zone_side(DropZone::Left), Some(Direction::Left));
        assert_eq!(zone_side(DropZone::Right), Some(Direction::Right));
        assert_eq!(zone_side(DropZone::Center), None);
    }
}
