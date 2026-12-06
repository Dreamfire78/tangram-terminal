//! The "System" block: graphs of CPU, memory and network over the last minute. The data come
//! from the shared `tangram_sys::Sampler` (measures only while a block of this kind is open).

use std::sync::Arc;
use std::time::Instant;

use eframe::egui::{self, Align2, Color32, Id, Pos2, Rect, Sense, Shape, Stroke, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText};
use tangram_layout::{BlockSpec, DiskSort, SysCurve};
use tangram_sys::{DiskData, Subscription, SystemSample};

use super::disks::{self, ListState};
use super::format;
use crate::menu::{Mark, MenuCmd, MenuRow};
use crate::palette::{AppColor, Tok};
use crate::style::{self, Tone};
use crate::tiles::BlockGeom;
use crate::view::lineedit::text_width;
use crate::view::source::SourceHandle;
use crate::view::ui::{self, font};
use crate::view::{BlockContent, Chip, Host, KeyPress, Painted, ViewAction};

/// All curves in the order of the legend.
const ALL: [SysCurve; 9] = [
    SysCurve::Cpu,
    SysCurve::CpuCores,
    SysCurve::Memory,
    SysCurve::Swap,
    SysCurve::NetRx,
    SysCurve::NetTx,
    SysCurve::Disks,
    SysCurve::DiskRead,
    SysCurve::DiskWrite,
];

/// The curve that is a list, not a line (no colour dot in the menu).
fn is_list(c: SysCurve) -> bool {
    c == SysCurve::Disks
}

/// The curves that need disk data (not offered where the source has none).
fn is_disk(c: SysCurve) -> bool {
    matches!(
        c,
        SysCurve::Disks | SysCurve::DiskRead | SysCurve::DiskWrite
    )
}

/// The graph a curve is drawn in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Cpu,
    Memory,
    Net,
    /// The list of disks.
    Disks,
    /// Disk I/O.
    DiskIo,
}

impl Panel {
    pub(super) fn title(self) -> Text {
        match self {
            Panel::Cpu => t::sys::panel_cpu(),
            Panel::Memory => t::sys::panel_memory(),
            Panel::Net => t::sys::panel_net(),
            Panel::Disks => t::sys::panel_disks(),
            Panel::DiskIo => t::sys::panel_disk_io(),
        }
    }
}

pub(super) fn panel_of(c: SysCurve) -> Option<Panel> {
    match c {
        SysCurve::Cpu | SysCurve::CpuCores => Some(Panel::Cpu),
        SysCurve::Memory | SysCurve::Swap => Some(Panel::Memory),
        SysCurve::NetRx | SysCurve::NetTx => Some(Panel::Net),
        SysCurve::Disks => Some(Panel::Disks),
        SysCurve::DiskRead | SysCurve::DiskWrite => Some(Panel::DiskIo),
        SysCurve::Unknown => None,
    }
}

fn label(c: SysCurve) -> Text {
    match c {
        SysCurve::Cpu => t::sys::curve_cpu(),
        SysCurve::CpuCores => t::sys::curve_cores(),
        SysCurve::Memory => t::sys::curve_memory(),
        SysCurve::Swap => t::sys::curve_swap(),
        SysCurve::NetRx => t::sys::curve_rx(),
        SysCurve::NetTx => t::sys::curve_tx(),
        SysCurve::Disks => t::sys::curve_disks(),
        SysCurve::DiskRead => t::sys::curve_read(),
        SysCurve::DiskWrite => t::sys::curve_write(),
        SysCurve::Unknown => Text::data(""),
    }
}

fn color(c: SysCurve) -> Color32 {
    let t = |a| Tok(a).c();
    match c {
        SysCurve::Cpu => t(AppColor::ChipLocalText),
        SysCurve::CpuCores => t(AppColor::ChipLocalText).gamma_multiply(0.45),
        SysCurve::Memory => t(AppColor::ChipSshText),
        SysCurve::Swap => t(AppColor::ChipWarnText),
        SysCurve::NetRx => t(AppColor::ChipOkText),
        SysCurve::NetTx => t(AppColor::ChipFilesText),
        SysCurve::Disks => t(AppColor::ChipLocalText),
        SysCurve::DiskRead => t(AppColor::ChipInfoText),
        SysCurve::DiskWrite => t(AppColor::ChipWslText),
        SysCurve::Unknown => t(AppColor::TextMuted),
    }
}

/// The stored disk choice as far as the latest sample has that disk; otherwise (also with no
/// sample) the sum. The stored choice itself is kept, so it comes back with the disk.
fn effective_io(choice: Option<&str>, last: Option<&SystemSample>) -> Option<String> {
    let name = choice?;
    last.filter(|s| s.disk_io.iter().any(|d| d.name == name))
        .map(|_| name.to_owned())
}

/// Read and write rate of the disk I/O choice `io` (a disk name; `None`: all disks together).
/// A disk that is not in the sample counts as idle.
fn io_rates(s: &SystemSample, io: Option<&str>) -> (f64, f64) {
    match io {
        None => (s.disk_read_per_sec, s.disk_write_per_sec),
        Some(name) => s
            .disk_io
            .iter()
            .find(|d| d.name == name)
            .map_or((0.0, 0.0), |d| (d.read_per_sec, d.write_per_sec)),
    }
}

/// Value of a curve in a sample as a share of its axis (0..=1); `scale` is the upper limit
/// of the network or disk axis in bytes per second; `io` the disk choice.
fn level(c: SysCurve, s: &SystemSample, scale: f64, io: Option<&str>) -> f64 {
    let share = |used: u64, total: u64| {
        if total == 0 {
            0.0
        } else {
            used as f64 / total as f64
        }
    };
    let v = match c {
        SysCurve::Cpu => f64::from(s.cpu_total) / 100.0,
        SysCurve::CpuCores => 0.0,
        SysCurve::Memory => share(s.mem_used, s.mem_total),
        SysCurve::Swap => share(s.swap_used, s.swap_total),
        SysCurve::NetRx => s.net_rx_per_sec / scale,
        SysCurve::NetTx => s.net_tx_per_sec / scale,
        SysCurve::DiskRead => io_rates(s, io).0 / scale,
        SysCurve::DiskWrite => io_rates(s, io).1 / scale,
        SysCurve::Disks | SysCurve::Unknown => 0.0,
    };
    v.clamp(0.0, 1.0)
}

/// Text of a curve's current value (legend and tooltip).
fn value_text(c: SysCurve, s: &SystemSample, io: Option<&str>) -> Text {
    match c {
        SysCurve::Cpu => format::percent(s.cpu_total),
        SysCurve::CpuCores => {
            let max = s.cpu_cores.iter().copied().fold(0.0f32, f32::max);
            t::sys::cores(s.cpu_cores.len(), format::percent(max))
        }
        SysCurve::Memory => format::used_of_total(s.mem_used, s.mem_total),
        SysCurve::Swap if s.swap_total == 0 => t::sys::dash(),
        SysCurve::Swap => format::used_of_total(s.swap_used, s.swap_total),
        SysCurve::NetRx => format::rate(s.net_rx_per_sec),
        SysCurve::NetTx => format::rate(s.net_tx_per_sec),
        SysCurve::DiskRead => format::rate(io_rates(s, io).0),
        SysCurve::DiskWrite => format::rate(io_rates(s, io).1),
        SysCurve::Disks | SysCurve::Unknown => Text::data(""),
    }
}

/// Text of the big main value of a panel: the first curve, for network and disk I/O the total
/// rate (both directions, as far as they are shown).
fn main_text(curves: &[SysCurve], s: &SystemSample, io: Option<&str>) -> Text {
    let Some(&c) = curves.first() else {
        return Text::data("");
    };
    match c {
        SysCurve::Cpu | SysCurve::Memory => format::percent(level_percent(c, s)),
        SysCurve::Swap if s.swap_total == 0 => t::sys::dash(),
        SysCurve::Swap => format::percent(level_percent(c, s)),
        SysCurve::NetRx | SysCurve::NetTx => {
            let mut total = 0.0;
            if curves.contains(&SysCurve::NetRx) {
                total += s.net_rx_per_sec;
            }
            if curves.contains(&SysCurve::NetTx) {
                total += s.net_tx_per_sec;
            }
            format::rate(total)
        }
        SysCurve::DiskRead | SysCurve::DiskWrite => {
            let (r, w) = io_rates(s, io);
            let mut total = 0.0;
            if curves.contains(&SysCurve::DiskRead) {
                total += r;
            }
            if curves.contains(&SysCurve::DiskWrite) {
                total += w;
            }
            format::rate(total)
        }
        _ => value_text(c, s, io),
    }
}

/// Memory/swap/CPU usage in percent (0..=100).
fn level_percent(c: SysCurve, s: &SystemSample) -> f32 {
    (level(c, s, 1.0, None) * 100.0) as f32
}

/// Tooltip text of a curve: like the legend, the memory also with its percentage.
fn tooltip_text(c: SysCurve, s: &SystemSample, io: Option<&str>) -> Text {
    match c {
        SysCurve::Memory => t::sys::memory_tip(main_text(&[c], s, io), value_text(c, s, io)),
        _ => value_text(c, s, io),
    }
}

/// Font size of the big value for a plot of the given size and a text of `chars` characters;
/// `None` when it would hide too much of the graph (small blocks).
fn big_value_size(plot_w: f32, plot_h: f32, chars: usize, z: f32) -> Option<f32> {
    let (min, max) = (11.0 * z, 30.0 * z);
    // Height: at most 40 % of the plot; width: at most 45 % (glyphs are ~0.6 em wide).
    let by_h = plot_h * 0.4;
    let by_w = plot_w * 0.45 / (chars.max(1) as f32 * 0.6);
    let size = by_h.min(by_w).min(max);
    (size >= min).then_some(size)
}

/// Splits `area` into `n` equally sized cells (row by row), choosing the number of columns
/// that makes the cells look most like wide graphs.
pub(super) fn grid(area: Rect, n: usize, gap: f32) -> Vec<Rect> {
    if n == 0 || !area.is_positive() {
        return Vec::new();
    }
    let cell = |cols: usize| {
        let rows = n.div_ceil(cols);
        let w = (area.width() - gap * (cols as f32 - 1.0)) / cols as f32;
        let h = (area.height() - gap * (rows as f32 - 1.0)) / rows as f32;
        (w, h, rows)
    };
    let best = (1..=n)
        .min_by(|&a, &b| {
            let score = |c: usize| {
                let (w, h, _) = cell(c);
                if w <= 0.0 || h <= 0.0 {
                    f32::MAX
                } else {
                    (w / h / 2.6).ln().abs()
                }
            };
            score(a).total_cmp(&score(b))
        })
        .unwrap_or(1);
    let (w, h, _) = cell(best);
    (0..n)
        .map(|i| {
            let (r, c) = (i / best, i % best);
            Rect::from_min_size(
                pos2(
                    area.min.x + c as f32 * (w + gap),
                    area.min.y + r as f32 * (h + gap),
                ),
                vec2(w.max(0.0), h.max(0.0)),
            )
        })
        .collect()
}

pub(crate) struct SystemView {
    curves: Vec<SysCurve>,
    /// Sort order of the disk list.
    disk_sort: DiskSort,
    /// The disk the I/O graph shows (its name); `None`: all together.
    disk_io: Option<String>,
    disk_list: ListState,
    /// Block zoom in percent.
    zoom: u16,
    /// The body of the last frame and whether the source has disk data (for the curve menu).
    body: Rect,
    disks_ok: bool,
    sub: Option<Subscription>,
    error: Option<Text>,
    /// Which machine is measured; its sampler is shared by all "System" blocks of it.
    src: Arc<SourceHandle>,
}

impl SystemView {
    pub fn new(src: Arc<SourceHandle>, spec: &BlockSpec) -> Self {
        let (curves, disk_sort, disk_io, zoom) = match spec {
            BlockSpec::System {
                curves,
                disk_sort,
                disk_io,
                zoom_percent,
                ..
            } => (
                curves
                    .iter()
                    .copied()
                    .filter(|c| *c != SysCurve::Unknown)
                    .collect(),
                *disk_sort,
                disk_io.clone(),
                *zoom_percent,
            ),
            _ => (
                SysCurve::DEFAULT.to_vec(),
                DiskSort::default(),
                None,
                tangram_layout::DEFAULT_ZOOM_PERCENT,
            ),
        };
        let (sub, error) = match src.sampler().subscribe() {
            Ok(sub) => (Some(sub), None),
            Err(e) => (
                None,
                Some(t::sys::measure_failed(super::procs::error_text(&e))),
            ),
        };
        Self {
            curves,
            disk_sort,
            disk_io,
            disk_list: ListState::default(),
            zoom,
            body: Rect::ZERO,
            disks_ok: true,
            sub,
            error,
            src,
        }
    }

    fn on(&self, c: SysCurve) -> bool {
        self.curves.contains(&c)
    }

    fn toggle(&mut self, c: SysCurve) {
        if let Some(i) = self.curves.iter().position(|x| *x == c) {
            self.curves.remove(i);
        } else {
            self.curves.push(c);
        }
    }

    /// The rows of the curve menu (right click in the block, entry of the block menu): one
    /// switch per curve with its colour, grouped by graph. Curves that need disk data are not
    /// offered where the source has none.
    fn curve_rows(&self, block: tangram_layout::BlockId) -> Vec<MenuRow> {
        let mut rows = Vec::new();
        let mut last = None;
        for (i, c) in ALL.iter().enumerate() {
            if !self.disks_ok && is_disk(*c) {
                continue;
            }
            let panel = panel_of(*c);
            if panel != last {
                if last.is_some() {
                    rows.push(MenuRow::sep());
                }
                last = panel;
            }
            rows.push(MenuRow {
                label: Some(label(*c)),
                icon: "",
                shortcut: String::new(),
                cmd: Some(MenuCmd::Toggle(
                    block,
                    i as u32,
                    Mark {
                        on: self.on(*c),
                        dot: (!is_list(*c)).then(|| color(*c).to_srgba_unmultiplied()),
                    },
                )),
            });
        }
        rows
    }

    /// Where the curve menu opens when it is not opened by a click (below the top left corner).
    fn menu_anchor(&self) -> Rect {
        Rect::from_min_size(self.body.min + vec2(24.0, 8.0), vec2(0.0, 0.0))
    }
}

/// The entry of the block menu that opens the curve menu.
const ITEM_CURVES: u32 = 1000;

impl BlockContent for SystemView {
    fn chip(&self) -> Option<Chip> {
        Some(Chip {
            // `Chip` holds a `&'static str`; fixed catalog text.
            label: t::sys::chip(),
            tone: Tone::System,
        })
    }

    fn title(&self) -> String {
        t::sys::title_system().resolve()
    }

    fn tooltip(&self) -> String {
        t::sys::tooltip_system().resolve()
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        _active: bool,
        _now: Instant,
    ) -> Painted {
        let body = g.body;
        let p = ui.painter_at(body);
        p.rect_filled(
            body,
            style::round_bottom(style::RADIUS),
            crate::glass::bg(ui::BG.c()),
        );
        let hist = self.sub.as_ref().map(|s| s.history()).unwrap_or_default();
        let disk_data = self
            .sub
            .as_ref()
            .map(Subscription::disks)
            .unwrap_or_default();
        // A source without disk data shows neither the list nor the I/O graph.
        let disks_ok = !matches!(disk_data, DiskData::Unsupported);
        let sys_cfg = host.app.config.settings.system.clone();
        self.body = body;
        self.disks_ok = disks_ok;
        // Sizes are scaled by hand here (no `zscale::Scope`): global zoom times block zoom.
        let z = crate::view::zscale::combined(crate::view::zscale::global(), self.zoom);
        // Right click anywhere in the block: the curve menu (registered first, so that the
        // graphs and the list lie above it).
        let area = ui.interact(body, Id::unique(("sys-body", host.block)), Sense::click());
        if area.secondary_clicked() {
            let at = ui.input(|i| i.pointer.interact_pos()).unwrap_or(Pos2::ZERO);
            host.act(ViewAction::Menu {
                rows: self.curve_rows(host.block),
                at: Rect::from_min_size(at, vec2(0.0, 0.0)),
            });
        }
        let plots = body.shrink2(vec2(8.0 * z, 6.0 * z));

        let msg = if let Some(e) = &self.error {
            Some((e.clone(), ui::ERROR.c()))
        } else if self.curves.is_empty() {
            Some((t::sys::no_curve(), ui::DIM.c()))
        } else if hist.is_empty() {
            Some((t::sys::collecting(), ui::DIM.c()))
        } else {
            None
        };
        if let Some((text, col)) = msg {
            if plots.height() > 14.0 {
                p.with_clip_rect(plots).text_t(
                    plots.min + vec2(4.0, 4.0) * z,
                    Align2::LEFT_TOP,
                    text,
                    font(13.0 * z),
                    col,
                );
            }
            return Painted::default();
        }
        let panels: Vec<Panel> = [
            Panel::Cpu,
            Panel::Memory,
            Panel::Net,
            Panel::Disks,
            Panel::DiskIo,
        ]
        .into_iter()
        .filter(|pn| {
            self.curves
                .iter()
                .any(|c| panel_of(*c) == Some(*pn) && (disks_ok || !is_disk(*c)))
        })
        .collect();
        if panels.is_empty() {
            if plots.height() > 14.0 {
                p.with_clip_rect(plots).text_t(
                    plots.min + vec2(4.0, 4.0) * z,
                    Align2::LEFT_TOP,
                    t::sys::no_disk_data(),
                    font(13.0 * z),
                    ui::DIM.c(),
                );
            }
            return Painted::default();
        }
        let io_eff = effective_io(self.disk_io.as_deref(), hist.last());
        let cells = grid(plots, panels.len(), 8.0);
        let cap = self.src.sampler().config().history.max(2);
        let step = self.src.sampler().config().interval.as_secs_f64();
        for (i, (pn, cell)) in panels.iter().zip(cells).enumerate() {
            if cell.width() < 30.0 || cell.height() < 20.0 {
                continue;
            }
            if *pn == Panel::Disks {
                let mut items =
                    disks::select(disk_data.list().map_or(&[][..], |l| l.as_slice()), &sys_cfg);
                disks::sort(&mut items, self.disk_sort);
                let stale = match &disk_data {
                    DiskData::Failed {
                        error,
                        last: Some(_),
                    } => Some(super::procs::error_text(error)),
                    _ => None,
                };
                let out = disks::paint_list(
                    ui,
                    &p,
                    cell,
                    &mut self.disk_list,
                    &disks::ListSpec {
                        items: &items,
                        sort: self.disk_sort,
                        warn: sys_cfg.disk_warn,
                        crit: sys_cfg.disk_crit,
                        pending: matches!(disk_data, DiskData::Pending),
                        stale: stale.as_ref(),
                        id: Id::unique(("sys-disks", host.block, i)),
                        z,
                    },
                );
                if out.toggle_sort {
                    self.disk_sort = self.disk_sort.toggled();
                    self.disk_list.scroll = 0.0;
                }
                continue;
            }
            let curves: Vec<SysCurve> = ALL
                .iter()
                .copied()
                .filter(|c| self.on(*c) && panel_of(*c) == Some(*pn))
                .collect();
            let choices: Vec<(String, String)> = hist
                .last()
                .map(|s| {
                    s.disk_io
                        .iter()
                        .map(|d| (d.name.clone(), d.model.clone()))
                        .collect()
                })
                .unwrap_or_default();
            let spec = PlotSpec {
                panel: *pn,
                curves: &curves,
                hist: &hist,
                cap,
                step,
                id: Id::unique(("sys-plot", host.block, i)),
                io: io_eff.as_deref(),
                choices: &choices,
                z,
            };
            if let Some(choice) = paint_panel(ui, &p, cell, &spec) {
                self.disk_io = choice;
            }
        }
        Painted::default()
    }

    fn key(&mut self, _host: &mut Host, _k: &KeyPress) -> bool {
        false
    }

    fn text(&mut self, _host: &mut Host, _text: &str) {}

    fn spec(&self) -> Option<BlockSpec> {
        Some(BlockSpec::System {
            curves: self.curves.clone(),
            source: self.src.source().clone(),
            disk_sort: self.disk_sort,
            disk_io: self.disk_io.clone(),
            zoom_percent: self.zoom,
        })
    }

    fn menu(&self, block: tangram_layout::BlockId) -> Vec<MenuRow> {
        vec![MenuRow {
            label: Some(t::sys::menu_show()),
            icon: "chart-line",
            shortcut: String::new(),
            cmd: Some(MenuCmd::View(block, ITEM_CURVES)),
        }]
    }

    fn menu_item(&mut self, host: &mut Host, item: u32) {
        if item == ITEM_CURVES {
            let rows = self.curve_rows(host.block);
            host.act(ViewAction::Menu {
                rows,
                at: self.menu_anchor(),
            });
        } else if let Some(c) = ALL.get(item as usize) {
            self.toggle(*c);
        }
    }

    fn zoom_percent(&self) -> Option<u16> {
        Some(self.zoom)
    }

    fn set_zoom(&mut self, _old: u16, new: u16) {
        self.zoom = new;
    }

    fn close(&mut self, _host: &mut Host) {
        // Dropping the subscription stops the measuring when it was the last one.
        self.sub = None;
    }
}

struct PlotSpec<'a> {
    panel: Panel,
    curves: &'a [SysCurve],
    hist: &'a [SystemSample],
    /// Number of samples the width stands for.
    cap: usize,
    /// Seconds between two samples.
    step: f64,
    id: Id,
    /// The disk of the I/O graph (`None`: all).
    io: Option<&'a str>,
    /// Disks to choose from (name, model).
    choices: &'a [(String, String)],
    /// Zoom as a factor (global zoom times block zoom).
    z: f32,
}

/// Upper limit of the network or disk axis for the visible part of the history.
fn net_scale(curves: &[SysCurve], hist: &[SystemSample], io: Option<&str>) -> f64 {
    let mut max = 0.0f64;
    for s in hist {
        if curves.contains(&SysCurve::NetRx) {
            max = max.max(s.net_rx_per_sec);
        }
        if curves.contains(&SysCurve::NetTx) {
            max = max.max(s.net_tx_per_sec);
        }
        let (r, w) = io_rates(s, io);
        if curves.contains(&SysCurve::DiskRead) {
            max = max.max(r);
        }
        if curves.contains(&SysCurve::DiskWrite) {
            max = max.max(w);
        }
    }
    format::nice_max(max.max(10.0 * 1024.0))
}

/// Draws a graph; returns the new disk choice when the user picked one in the header
/// (`Some(None)`: all disks together).
fn paint_panel(
    ui: &egui::Ui,
    p: &egui::Painter,
    cell: Rect,
    s: &PlotSpec,
) -> Option<Option<String>> {
    let mut picked = None;
    let frame = style::round(style::RADIUS_SM);
    p.rect_filled(cell, frame, ui::PANEL.c().gamma_multiply(0.6));
    p.rect_stroke(
        cell,
        frame,
        Stroke::new(1.0, ui::LINE),
        egui::StrokeKind::Inside,
    );
    let cp = p.with_clip_rect(cell);
    let rate_axis = matches!(s.panel, Panel::Net | Panel::DiskIo);
    let scale = if rate_axis {
        net_scale(s.curves, s.hist, s.io)
    } else {
        1.0
    };
    // Title and axis label only where they leave room for the graph (nothing overlaps).
    let labels = cell.height() >= 70.0 * s.z && cell.width() >= 170.0 * s.z;
    if labels {
        cp.text_t(
            cell.min + vec2(7.0, 4.0),
            Align2::LEFT_TOP,
            s.panel.title(),
            font(11.5 * s.z),
            ui::DIM.c(),
        );
        let top_label = if rate_axis {
            format::rate(scale)
        } else {
            format::percent(100.0)
        };
        let label_w = text_width(&cp, &top_label.resolve(), &font(11.0 * s.z));
        cp.text_t(
            pos2(cell.max.x - 6.0, cell.min.y + 4.0),
            Align2::RIGHT_TOP,
            top_label,
            font(11.0 * s.z),
            ui::MUTED.c(),
        );
        if s.panel == Panel::DiskIo {
            let title_w = text_width(&cp, &s.panel.title().resolve(), &font(11.5 * s.z));
            let x0 = cell.min.x + 7.0 + title_w + 8.0;
            let x1 = cell.max.x - 6.0 - label_w - 8.0;
            picked = io_selector(
                ui,
                &cp,
                s,
                Rect::from_x_y_ranges(x0..=x1, cell.min.y + 2.0..=cell.min.y + 20.0 * s.z),
            );
        }
    }
    let top = if labels { 22.0 * s.z } else { 5.0 };
    let plot = Rect::from_min_max(
        pos2(cell.min.x + 6.0, cell.min.y + top),
        pos2(cell.max.x - 6.0, cell.max.y - 5.0),
    );
    if plot.width() < 20.0 || plot.height() < 10.0 {
        return picked;
    }
    let pp = p.with_clip_rect(plot.expand(2.0));
    for f in [0.25, 0.5, 0.75] {
        let y = plot.max.y - plot.height() * f;
        pp.line_segment(
            [pos2(plot.min.x, y), pos2(plot.max.x, y)],
            Stroke::new(1.0, ui::LINE.c().gamma_multiply(0.5)),
        );
    }
    pp.line_segment(
        [pos2(plot.min.x, plot.max.y), pos2(plot.max.x, plot.max.y)],
        Stroke::new(1.0, ui::LINE),
    );
    let n = s.hist.len();
    let dx = plot.width() / (s.cap as f32 - 1.0);
    let x_of = |i: usize| plot.max.x - (n - 1 - i) as f32 * dx;
    let y_of = |v: f64| plot.max.y - plot.height() * v as f32;
    for c in s.curves {
        let col = color(*c);
        if *c == SysCurve::CpuCores {
            let cores = s.hist.iter().map(|h| h.cpu_cores.len()).max().unwrap_or(0);
            for k in 0..cores {
                let pts: Vec<Pos2> = s
                    .hist
                    .iter()
                    .enumerate()
                    .map(|(i, h)| {
                        let v = h.cpu_cores.get(k).copied().unwrap_or(0.0);
                        pos2(x_of(i), y_of(f64::from(v.clamp(0.0, 100.0)) / 100.0))
                    })
                    .collect();
                pp.add(Shape::line(pts, Stroke::new(1.0, col)));
            }
            continue;
        }
        let pts: Vec<Pos2> = s
            .hist
            .iter()
            .enumerate()
            .map(|(i, h)| pos2(x_of(i), y_of(level(*c, h, scale, s.io))))
            .collect();
        if pts.len() >= 2 {
            // Area under the curve: one quad per step (convex pieces).
            let fill = col.gamma_multiply(0.16);
            for w in pts.windows(2) {
                pp.add(Shape::convex_polygon(
                    vec![
                        w[0],
                        w[1],
                        pos2(w[1].x, plot.max.y),
                        pos2(w[0].x, plot.max.y),
                    ],
                    fill,
                    Stroke::NONE,
                ));
            }
        }
        pp.add(Shape::line(pts, Stroke::new(1.6, col)));
    }
    if let (Some(_), Some(last)) = (s.curves.first(), s.hist.last()) {
        let text = main_text(s.curves, last, s.io);
        if let Some(size) = big_value_size(
            plot.width(),
            plot.height(),
            text.resolve().chars().count(),
            s.z,
        ) {
            pp.text_t(
                plot.min + vec2(5.0, 2.0),
                Align2::LEFT_TOP,
                text,
                font(size),
                ui::TEXT.c().gamma_multiply(0.7),
            );
        }
    }
    hover(ui, p, cell, plot, s, scale, &x_of, &y_of);
    picked
}

/// The small selector of the I/O graph in its header: "Summe" or one disk; a click opens the
/// list. Returns a new choice. Nothing is drawn when `room` is too small.
fn io_selector(
    ui: &egui::Ui,
    p: &egui::Painter,
    s: &PlotSpec,
    room: Rect,
) -> Option<Option<String>> {
    let f = font(11.0 * s.z);
    // A choice that is not (or no longer) there is shown as the sum.
    let current = s.io.filter(|n| s.choices.iter().any(|(c, _)| c == n));
    let label = current.map_or_else(t::sys::io_total, |name| Text::data(name.to_owned()));
    let text = t::sys::io_selector(label);
    if room.width() < 40.0 {
        return None;
    }
    let w = (text_width(p, &text.resolve(), &f) + 12.0).min(room.width());
    let r = Rect::from_min_size(room.min, vec2(w, room.height()));
    let resp = ui.interact(r, s.id.with("io-sel"), Sense::click());
    let bg = if resp.hovered() {
        ui::HOVER.c()
    } else {
        ui::LINE.c().gamma_multiply(0.35)
    };
    p.rect_filled(r, style::round(style::RADIUS_SM), bg);
    p.with_clip_rect(r)
        .text_t(r.center(), Align2::CENTER_CENTER, &text, f, ui::TEXT.c());
    let resp = resp.on_hover_t(t::sys::io_choose_tip());
    let mut picked = None;
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(140.0);
        if ui
            .selectable_label_t(current.is_none(), t::sys::io_total_all())
            .clicked()
        {
            picked = Some(None);
            ui.close();
        }
        for (name, model) in s.choices {
            let text = if model.is_empty() {
                Text::data(name.clone())
            } else {
                t::sys::disk_model(Text::data(model.clone()), Text::data(name.clone()))
            };
            if ui
                .selectable_label_t(current == Some(name.as_str()), text)
                .clicked()
            {
                picked = Some(Some(name.clone()));
                ui.close();
            }
        }
    });
    picked
}

#[allow(clippy::too_many_arguments)]
fn hover(
    ui: &egui::Ui,
    p: &egui::Painter,
    cell: Rect,
    plot: Rect,
    s: &PlotSpec,
    scale: f64,
    x_of: &dyn Fn(usize) -> f32,
    y_of: &dyn Fn(f64) -> f32,
) {
    let resp = ui.interact(plot, s.id, Sense::hover());
    let Some(pos) = resp.hover_pos() else {
        return;
    };
    let n = s.hist.len();
    if n == 0 {
        return;
    }
    // Nearest sample.
    let i = (0..n)
        .min_by(|&a, &b| (x_of(a) - pos.x).abs().total_cmp(&(x_of(b) - pos.x).abs()))
        .unwrap_or(0);
    let h = &s.hist[i];
    let x = x_of(i);
    let pp = p.with_clip_rect(plot.expand2(vec2(4.0, 4.0)));
    pp.line_segment(
        [pos2(x, plot.min.y), pos2(x, plot.max.y)],
        Stroke::new(1.0, ui::MUTED),
    );
    let ago = ((n - 1 - i) as f64 * s.step).round() as u64;
    let mut lines: Vec<(Color32, Text)> = vec![(ui::DIM.c(), format::ago(ago))];
    for c in s.curves {
        if *c != SysCurve::CpuCores {
            pp.circle_filled(pos2(x, y_of(level(*c, h, scale, s.io))), 3.0, color(*c));
        }
        lines.push((
            color(*c),
            t::sys::hover_line(label(*c), tooltip_text(*c, h, s.io)),
        ));
    }
    let galleys: Vec<_> = lines
        .iter()
        .map(|(c, line)| (p.layout_no_wrap_t(line, font(12.0 * s.z), *c), *c))
        .collect();
    let w = galleys
        .iter()
        .map(|(g, _)| g.size().x)
        .fold(0.0f32, f32::max)
        + 14.0;
    let hh = galleys.iter().map(|(g, _)| g.size().y + 2.0).sum::<f32>() + 8.0;
    // Right of the line, left of it near the right edge; kept inside the cell.
    let mut left = if x + 10.0 + w <= cell.max.x {
        x + 10.0
    } else {
        x - 10.0 - w
    };
    left = left.max(cell.min.x + 2.0);
    let top = (pos.y + 14.0)
        .min(cell.max.y - hh - 2.0)
        .max(cell.min.y + 2.0);
    let r = Rect::from_min_size(pos2(left, top), vec2(w, hh));
    let tp = p.with_clip_rect(cell);
    tp.rect_filled(r, style::round(style::RADIUS_SM), ui::PANEL.c());
    tp.rect_stroke(
        r,
        style::round(style::RADIUS_SM),
        Stroke::new(1.0, ui::PANEL_BORDER),
        egui::StrokeKind::Inside,
    );
    let mut y = r.min.y + 4.0;
    for (g, c) in galleys {
        let gh = g.size().y;
        tp.galley(pos2(r.min.x + 7.0, y), g, c);
        y += gh + 2.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;

    // The texts are checked in German (the language of these tests) and, where it matters, in English.
    fn value_text(c: SysCurve, s: &SystemSample, io: Option<&str>) -> String {
        super::value_text(c, s, io).resolve_in(Lang::De)
    }

    fn main_text(curves: &[SysCurve], s: &SystemSample, io: Option<&str>) -> String {
        super::main_text(curves, s, io).resolve_in(Lang::De)
    }

    fn tooltip_text(c: SysCurve, s: &SystemSample, io: Option<&str>) -> String {
        super::tooltip_text(c, s, io).resolve_in(Lang::De)
    }

    #[test]
    fn english_texts_use_points_and_english_words() {
        let s = sample(2048.0, 0.0);
        let en = |t: Text| t.resolve_in(Lang::En);
        assert_eq!(en(super::value_text(SysCurve::NetRx, &s, None)), "2.0 kB/s");
        assert_eq!(
            en(super::value_text(SysCurve::CpuCores, &s, None)),
            "2 cores, max. 90%"
        );
        assert_eq!(
            en(super::tooltip_text(SysCurve::Memory, &mem_sample(), None)),
            "1.0 / 4.0 GB (25%)"
        );
        assert_eq!(en(label(SysCurve::Swap)), "Swap");
        assert_eq!(en(label(SysCurve::NetRx)), "Received");
        assert_eq!(label(SysCurve::NetRx).resolve_in(Lang::De), "Empfangen");
    }

    #[test]
    fn every_curve_has_a_menu_item_index() {
        // The menu items are the indices into ALL; the block menu entry must not collide.
        assert!(ITEM_CURVES as usize >= ALL.len());
        assert!(is_list(SysCurve::Disks) && !is_list(SysCurve::Cpu));
    }

    fn area(w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(10.0, 20.0), vec2(w, h))
    }

    #[test]
    fn big_value_shrinks_and_vanishes() {
        let big = big_value_size(400.0, 200.0, 4, 1.0).unwrap();
        let mid = big_value_size(150.0, 50.0, 4, 1.0).unwrap();
        assert!(big > mid && big <= 30.0);
        assert_eq!(big_value_size(400.0, 20.0, 4, 1.0), None);
        assert_eq!(big_value_size(40.0, 200.0, 4, 1.0), None);
        // A longer text shrinks earlier.
        assert!(big_value_size(150.0, 200.0, 9, 1.0) < big_value_size(150.0, 200.0, 4, 1.0));
    }

    fn mem_sample() -> SystemSample {
        SystemSample {
            timestamp_ms: 0,
            cpu_total: 37.4,
            cpu_cores: Vec::new(),
            mem_used: 1024 * 1024 * 1024,
            mem_total: 4 * 1024 * 1024 * 1024,
            swap_used: 0,
            swap_total: 0,
            net_rx_per_sec: 0.0,
            net_tx_per_sec: 0.0,
            interfaces: Vec::new(),
            ..SystemSample::default()
        }
    }

    #[test]
    fn main_and_tooltip_text() {
        let s = mem_sample();
        assert_eq!(main_text(&[SysCurve::Cpu], &s, None), "37 %");
        assert_eq!(main_text(&[SysCurve::Memory], &s, None), "25 %");
        assert_eq!(main_text(&[SysCurve::Swap], &s, None), "–");
        assert_eq!(
            tooltip_text(SysCurve::Memory, &s, None),
            "1,0 / 4,0 GB (25 %)"
        );
        assert_eq!(tooltip_text(SysCurve::Cpu, &s, None), "37 %");
    }

    #[test]
    fn grid_cells_stay_inside_and_never_overlap() {
        for (w, h) in [
            (900.0, 300.0),
            (300.0, 900.0),
            (500.0, 500.0),
            (120.0, 60.0),
        ] {
            for n in 1..=3 {
                let a = area(w, h);
                let cells = grid(a, n, 8.0);
                assert_eq!(cells.len(), n);
                for (i, c) in cells.iter().enumerate() {
                    assert!(a.expand(0.01).contains_rect(*c), "{c:?} in {a:?}");
                    for d in &cells[i + 1..] {
                        assert!(!c.intersects(*d), "{c:?} overlaps {d:?}");
                    }
                }
            }
        }
        assert!(grid(area(0.0, 10.0), 2, 8.0).is_empty());
        assert!(grid(area(100.0, 100.0), 0, 8.0).is_empty());
    }

    #[test]
    fn wide_blocks_put_graphs_side_by_side() {
        let wide = grid(area(1200.0, 200.0), 3, 8.0);
        assert!(wide[1].min.x > wide[0].max.x - 0.01, "columns");
        let tall = grid(area(300.0, 900.0), 3, 8.0);
        assert!(tall[1].min.y > tall[0].max.y - 0.01, "rows");
    }

    #[test]
    fn curves_belong_to_graphs() {
        assert_eq!(panel_of(SysCurve::CpuCores), Some(Panel::Cpu));
        assert_eq!(panel_of(SysCurve::Swap), Some(Panel::Memory));
        assert_eq!(panel_of(SysCurve::NetTx), Some(Panel::Net));
        assert_eq!(panel_of(SysCurve::Unknown), None);
    }

    fn sample(rx: f64, tx: f64) -> SystemSample {
        SystemSample {
            timestamp_ms: 0,
            cpu_total: 50.0,
            cpu_cores: vec![10.0, 90.0],
            mem_used: 1024 * 1024 * 1024,
            mem_total: 4 * 1024 * 1024 * 1024,
            swap_used: 0,
            swap_total: 0,
            net_rx_per_sec: rx,
            net_tx_per_sec: tx,
            interfaces: Vec::new(),
            ..SystemSample::default()
        }
    }

    #[test]
    fn values_and_levels() {
        let s = sample(2048.0, 0.0);
        assert_eq!(value_text(SysCurve::Cpu, &s, None), "50 %");
        assert_eq!(value_text(SysCurve::Memory, &s, None), "1,0 / 4,0 GB");
        assert_eq!(value_text(SysCurve::Swap, &s, None), "–");
        assert_eq!(value_text(SysCurve::NetRx, &s, None), "2,0 kB/s");
        assert_eq!(
            value_text(SysCurve::CpuCores, &s, None),
            "2 Kerne, max. 90 %"
        );
        assert_eq!(level(SysCurve::Memory, &s, 1.0, None), 0.25);
        assert_eq!(
            level(SysCurve::Swap, &s, 1.0, None),
            0.0,
            "no division by zero"
        );
        assert_eq!(level(SysCurve::NetRx, &s, 4096.0, None), 0.5);
        assert_eq!(level(SysCurve::NetRx, &s, 1.0, None), 1.0, "clamped");
    }

    #[test]
    fn network_axis_follows_the_visible_curves() {
        let h = [sample(3.0 * 1024.0 * 1024.0, 10.0), sample(1.0, 1.0)];
        assert_eq!(
            net_scale(&[SysCurve::NetRx, SysCurve::NetTx], &h, None),
            5.0 * 1024.0 * 1024.0
        );
        // Only "send" shown: the axis is not stretched by the received data.
        assert_eq!(net_scale(&[SysCurve::NetTx], &h, None), 10.0 * 1024.0);
        assert_eq!(net_scale(&[], &[], None), 10.0 * 1024.0);
    }

    fn disk_sample() -> SystemSample {
        use tangram_sys::DiskIo;
        let io = |n: &str, r, w| DiskIo {
            name: n.to_owned(),
            read_per_sec: r,
            write_per_sec: w,
            ..DiskIo::default()
        };
        SystemSample {
            net_rx_per_sec: 1024.0,
            net_tx_per_sec: 3072.0,
            disk_read_per_sec: 3000.0,
            disk_write_per_sec: 1000.0,
            disk_io: vec![io("sda", 2048.0, 0.0), io("sdb", 952.0, 1000.0)],
            ..SystemSample::default()
        }
    }

    #[test]
    fn disk_io_follows_the_choice() {
        let s = disk_sample();
        assert_eq!(io_rates(&s, None), (3000.0, 1000.0), "sum");
        assert_eq!(io_rates(&s, Some("sda")), (2048.0, 0.0));
        assert_eq!(
            io_rates(&s, Some("gone")),
            (0.0, 0.0),
            "missing disk is idle"
        );
        assert_eq!(value_text(SysCurve::DiskRead, &s, Some("sda")), "2,0 kB/s");
        assert_eq!(level(SysCurve::DiskWrite, &s, 2000.0, None), 0.5);
        assert_eq!(panel_of(SysCurve::DiskWrite), Some(Panel::DiskIo));
        assert_eq!(panel_of(SysCurve::Disks), Some(Panel::Disks));
        assert!(is_disk(SysCurve::Disks) && !is_disk(SysCurve::NetRx));
        // Axis of the chosen disk only.
        let h = [s];
        let both = [SysCurve::DiskRead, SysCurve::DiskWrite];
        assert_eq!(net_scale(&both, &h, Some("sda")), 10.0 * 1024.0);
        assert_eq!(net_scale(&[SysCurve::DiskRead], &h, None), 10.0 * 1024.0);
    }

    #[test]
    fn a_missing_disk_falls_back_to_the_sum() {
        let s = disk_sample();
        assert_eq!(effective_io(Some("sda"), Some(&s)), Some("sda".to_owned()));
        assert_eq!(effective_io(Some("gone"), Some(&s)), None);
        assert_eq!(effective_io(Some("sda"), None), None);
        assert_eq!(effective_io(None, Some(&s)), None);
    }

    #[test]
    fn big_value_is_the_total_rate() {
        let s = disk_sample();
        // Network: received + sent (4 kB/s); with one direction hidden only the other counts.
        let net = [SysCurve::NetRx, SysCurve::NetTx];
        assert_eq!(main_text(&net, &s, None), "4,0 kB/s");
        assert_eq!(main_text(&[SysCurve::NetTx], &s, None), "3,0 kB/s");
        // Disks: read + write of the choice.
        let io = [SysCurve::DiskRead, SysCurve::DiskWrite];
        assert_eq!(main_text(&io, &s, None), "3,9 kB/s");
        assert_eq!(main_text(&io, &s, Some("sda")), "2,0 kB/s");
        assert_eq!(main_text(&[], &s, None), "");
    }
}
