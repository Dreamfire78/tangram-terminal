//! Demo and test program for the editor widget.
//!
//! ```text
//! cargo run --release -p tangram-editor --example demo -- [--readonly] [--wrap] [--light] <file>
//! cargo run --release -p tangram-editor --example demo -- --generate <dir>
//! cargo run --release -p tangram-editor --example demo -- --bench scroll|type|end <file>
//! ```
//!
//! `--generate` writes test files (a 100 MB log with about one million lines and a 1 MB Rust
//! source). `--bench` drives the editor for a few hundred frames and appends the timings to
//! `%TEMP%\tangram-editor-bench.log`, then exits. Reading and writing files is done here in a
//! simple way (UTF-8 / UTF-16 with BOM); the real program uses `tangram-fs`.
#![allow(clippy::disallowed_methods)] // not product UI: no i18n (docs/i18n.md)

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId, ViewportCommand};
use tangram_editor::{Editor, EditorEvent, EditorStyle, Encoding, PreparedText, TextSnapshot};

const HACK: &[u8] =
    include_bytes!("../../../assets/fonts/hack-nerd-font/HackNerdFontMono-Regular.ttf");
const BENCH_FRAMES: usize = 300;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BenchMode {
    Scroll,
    Type,
    End,
}

struct Options {
    file: Option<PathBuf>,
    read_only: bool,
    wrap: bool,
    light: bool,
    bench: Option<BenchMode>,
}

struct Loaded {
    text: PreparedText,
    /// Bytes could not be decoded exactly: open read-only.
    lossy: bool,
    read_time: Duration,
}

struct Bench {
    mode: BenchMode,
    frame: usize,
    cpu: Vec<Duration>,
    intervals: Vec<Duration>,
    last: Option<Instant>,
    end_started: Option<Instant>,
}

struct Demo {
    editor: Editor,
    path: Option<PathBuf>,
    loading: Option<Receiver<Result<Loaded, String>>>,
    start: Instant,
    load_info: String,
    shown: Option<Duration>,
    status: String,
    dark: bool,
    read_only_flag: bool,
    bench: Option<Bench>,
    confirm_close: bool,
    allow_close: bool,
    title: String,
    /// Frames drawn (written to the file named by `TANGRAM_EDITOR_FRAMES`, for idle checks).
    frames: u64,
}

fn main() {
    let start = Instant::now();
    let opts = match parse_args(std::env::args().skip(1)) {
        Ok(Some(o)) => o,
        Ok(None) => return,
        Err(e) => {
            eprintln!("demo: {e}");
            std::process::exit(2);
        }
    };
    let native = eframe::NativeOptions {
        wgpu_options: wgpu_options(),
        viewport: egui::ViewportBuilder::default()
            .with_title("tangram-editor Demo")
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([300.0, 200.0]),
        // Like the app: the editor handles Ctrl+C/V/X itself.
        clipboard_shortcuts: false,
        persist_window: false,
        ..Default::default()
    };
    let result = eframe::run_native(
        "tangram-editor-demo",
        native,
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(fonts());
            cc.egui_ctx.options_mut(|o| {
                o.zoom_with_keyboard = false;
                o.quit_shortcuts.clear();
            });
            Ok(Box::new(Demo::new(&cc.egui_ctx, opts, start)))
        }),
    );
    if let Err(e) = result {
        eprintln!("demo: {e}");
        std::process::exit(1);
    }
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Option<Options>, String> {
    let mut o = Options {
        file: None,
        read_only: false,
        wrap: false,
        light: false,
        bench: None,
    };
    let mut args = args.peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--readonly" => o.read_only = true,
            "--wrap" => o.wrap = true,
            "--light" => o.light = true,
            "--bench" => {
                o.bench = Some(match args.next().as_deref() {
                    Some("scroll") => BenchMode::Scroll,
                    Some("type") => BenchMode::Type,
                    Some("end") => BenchMode::End,
                    other => return Err(format!("--bench scroll|type|end, not {other:?}")),
                });
            }
            "--generate" => {
                let dir = args.next().ok_or("--generate <dir>")?;
                let files = generate(Path::new(&dir)).map_err(|e| e.to_string())?;
                for f in files {
                    println!("{}", f.display());
                }
                return Ok(None);
            }
            _ if a.starts_with("--") => return Err(format!("unknown option {a}")),
            _ => o.file = Some(PathBuf::from(a)),
        }
    }
    if o.bench.is_some() && o.file.is_none() {
        return Err("--bench needs a file".into());
    }
    Ok(Some(o))
}

impl Demo {
    fn new(ctx: &egui::Context, opts: Options, start: Instant) -> Self {
        let mut editor = Editor::new("demo");
        editor.set_wrap(opts.wrap);
        editor.set_read_only(opts.read_only);
        editor.request_focus();
        if opts.light {
            ctx.set_visuals(egui::Visuals::light());
        }
        let loading = opts.file.clone().map(|path| {
            let (tx, rx) = mpsc::channel();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(read_file(&path));
                ctx.request_repaint();
            });
            rx
        });
        if opts.file.is_none() {
            editor.set_text(
                "Willkommen im tangram-editor.\n\nDatei als Argument übergeben, um sie zu öffnen.\n",
            );
        }
        Self {
            editor,
            path: opts.file,
            loading,
            start,
            load_info: String::new(),
            shown: None,
            status: String::new(),
            dark: !opts.light,
            read_only_flag: opts.read_only,
            bench: opts.bench.map(|mode| Bench {
                mode,
                frame: 0,
                cpu: Vec::new(),
                intervals: Vec::new(),
                last: None,
                end_started: None,
            }),
            confirm_close: false,
            allow_close: false,
            title: String::new(),
            frames: 0,
        }
    }

    fn poll_loading(&mut self) {
        let Some(rx) = &self.loading else {
            return;
        };
        let Ok(result) = rx.try_recv() else {
            return;
        };
        self.loading = None;
        match result {
            Ok(l) => {
                let lines = l.text.len_lines();
                let t = Instant::now();
                self.editor.load(l.text);
                if let Some(p) = &self.path {
                    self.editor.detect_syntax(p);
                }
                if l.lossy {
                    self.editor.set_read_only(true);
                    self.read_only_flag = true;
                }
                self.load_info = format!(
                    "{lines} Zeilen, lesen+aufbereiten {:.0} ms, laden {:.0} ms",
                    l.read_time.as_secs_f64() * 1000.0,
                    t.elapsed().as_secs_f64() * 1000.0
                );
            }
            Err(e) => self.status = format!("Fehler: {e}"),
        }
    }

    fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            self.status = "Kein Dateiname (Demo ohne Datei)".into();
            return;
        };
        let snap = self.editor.snapshot();
        match write_file(&path, &snap) {
            Ok(()) => {
                self.editor.mark_saved(&snap);
                self.status = format!("Gespeichert: {}", path.display());
            }
            Err(e) => self.status = format!("Speichern fehlgeschlagen: {e}"),
        }
    }

    fn bench_step(&mut self, ctx: &egui::Context, cpu: Option<Duration>) {
        let Some(b) = &mut self.bench else {
            return;
        };
        if self.allow_close {
            // Finished; the window is closing.
            return;
        }
        if self.loading.is_some() || self.shown.is_none() {
            ctx.request_repaint();
            return;
        }
        let now = Instant::now();
        if let Some(last) = b.last {
            b.intervals.push(now - last);
            if let Some(c) = cpu {
                b.cpu.push(c);
            }
        }
        b.last = Some(now);
        b.frame += 1;
        let mut done = b.frame > BENCH_FRAMES;
        match b.mode {
            BenchMode::Scroll => self.editor.scroll_lines(40),
            BenchMode::Type => {
                if b.frame == 1 {
                    let mid = self.editor.len_lines() / 2;
                    self.editor.goto_line(mid);
                }
                self.editor.insert_text("x");
            }
            BenchMode::End => {
                if b.end_started.is_none() {
                    self.editor.goto_line(usize::MAX);
                    b.end_started = Some(now);
                } else if b.frame > 3 && !self.editor.highlight_pending(self.editor.visible_lines())
                {
                    done = true;
                }
                if now - b.end_started.unwrap_or(now) > Duration::from_secs(120) {
                    done = true;
                }
            }
        }
        if done {
            let report = self.bench_report();
            append_bench_log(&report);
            ctx.send_viewport_cmd(ViewportCommand::Close);
            self.allow_close = true;
        } else {
            ctx.request_repaint();
        }
    }

    fn bench_report(&self) -> String {
        let Some(b) = &self.bench else {
            return String::new();
        };
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let stats = |v: &[Duration]| {
            if v.is_empty() {
                return "-".to_owned();
            }
            let mut s = v.to_vec();
            s.sort();
            let avg = s.iter().sum::<Duration>() / s.len() as u32;
            let p95 = s[(s.len() * 95 / 100).min(s.len() - 1)];
            let max = s[s.len() - 1];
            format!(
                "avg {:.2} / p95 {:.2} / max {:.2} ms",
                ms(avg),
                ms(p95),
                ms(max)
            )
        };
        let file = self
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let extra = match (b.mode, b.end_started) {
            (BenchMode::End, Some(t)) => {
                format!("; highlight at end ready after {:.0} ms", ms(t.elapsed()))
            }
            _ => String::new(),
        };
        format!(
            "{:?} {file} (wrap {}): shown after {:.0} ms ({}); cpu/frame {}; interval {}{extra}",
            b.mode,
            self.editor.wrap(),
            self.shown.map_or(0.0, ms),
            self.load_info,
            stats(&b.cpu),
            stats(&b.intervals),
        )
    }
}

impl eframe::App for Demo {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        self.frames += 1;
        if let Some(path) = std::env::var_os("TANGRAM_EDITOR_FRAMES") {
            // Frame counter for idle measurements.
            let _ = std::fs::write(path, self.frames.to_string());
        }
        // CPU time of the previous frame (update + tessellation + painting).
        let cpu = frame.info().cpu_usage.map(Duration::from_secs_f32);
        self.poll_loading();
        let modified = self.editor.is_modified();
        let title = format!(
            "{}{} – tangram-editor Demo",
            if modified { "● " } else { "" },
            self.path
                .as_ref()
                .and_then(|p| p.file_name())
                .map_or("(neu)".into(), |n| n.to_string_lossy())
        );
        // Only on change: setting the title wakes the event loop again.
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        if ctx.input(|i| i.viewport().close_requested()) && modified && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm_close = true;
        }

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Speichern (Strg+S)").clicked() {
                    self.save();
                }
                if ui.selectable_label(self.dark, "Dunkel").clicked() {
                    self.dark = !self.dark;
                    ctx.set_visuals(if self.dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                }
                if ui
                    .selectable_label(self.read_only_flag, "Nur lesen")
                    .clicked()
                {
                    self.read_only_flag = !self.read_only_flag;
                    self.editor.set_read_only(self.read_only_flag);
                }
                if ui.button("Suchen").clicked() {
                    self.editor.open_find();
                }
                if self.loading.is_some() {
                    ui.label("Lade …");
                }
                ui.label(&self.load_info);
                ui.label(&self.status);
            });
        });

        let mut events = Vec::new();
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let style = EditorStyle::from_visuals(ui.visuals(), FontId::monospace(14.0));
                events = self.editor.show(ui, &style).events;
            });
        for ev in events {
            if ev == EditorEvent::SaveRequested {
                self.save();
            }
        }

        if self.confirm_close {
            egui::Window::new("Ungespeicherte Änderungen")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label("Die Datei wurde geändert. Änderungen speichern?");
                    ui.horizontal(|ui| {
                        if ui.button("Speichern").clicked() {
                            self.save();
                            if !self.editor.is_modified() {
                                self.allow_close = true;
                                ctx.send_viewport_cmd(ViewportCommand::Close);
                            }
                            self.confirm_close = false;
                        }
                        if ui.button("Verwerfen").clicked() {
                            self.allow_close = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                        if ui.button("Abbrechen").clicked() {
                            self.confirm_close = false;
                        }
                    });
                });
        }

        if self.shown.is_none() && self.loading.is_none() {
            self.shown = Some(self.start.elapsed());
        }
        self.bench_step(ctx, cpu);
    }
}

fn fonts() -> FontDefinitions {
    let mut defs = FontDefinitions::empty();
    defs.font_data
        .insert("hack".into(), Arc::new(FontData::from_static(HACK)));
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut ui_chain = Vec::new();
    // System fonts for the interface and as fallbacks (symbols, CJK), when present.
    #[cfg(windows)]
    {
        let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into()))
            .join("Fonts");
        for (key, file) in [
            ("segoeui", "segoeui.ttf"),
            ("seguisym", "seguisym.ttf"),
            ("cjk", "msyh.ttc"),
        ] {
            if let Ok(bytes) = std::fs::read(dir.join(file)) {
                defs.font_data
                    .insert(key.into(), Arc::new(FontData::from_owned(bytes)));
                ui_chain.push(key.to_owned());
            }
        }
    }
    let mut mono = vec!["hack".to_owned()];
    mono.extend(ui_chain.iter().filter(|k| *k != "segoeui").cloned());
    let mut prop = ui_chain.clone();
    prop.push("hack".into());
    defs.families.insert(FontFamily::Monospace, mono);
    defs.families.insert(FontFamily::Proportional, prop);
    defs
}

fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuSetup, wgpu};
    let mut config = eframe::egui_wgpu::WgpuConfiguration::default()
        .with_surface_config(eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY);
    if let WgpuSetup::CreateNew(setup) = &mut config.wgpu_setup {
        #[cfg(windows)]
        {
            setup.instance_descriptor.backends =
                wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12);
        }
        setup.power_preference =
            wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);
        let base = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| wgpu::DeviceDescriptor {
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..base(adapter)
        });
    }
    config
}

/// Reads and decodes a file (UTF-8 with or without BOM, UTF-16 with BOM).
fn read_file(path: &Path) -> Result<Loaded, String> {
    let t = Instant::now();
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (text, encoding, lossy) = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let (s, lossy) = utf8(rest);
        (s, Encoding::Utf8Bom, lossy)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (s, lossy) = utf16(rest, u16::from_le_bytes);
        (s, Encoding::Utf16Le, lossy)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (s, lossy) = utf16(rest, u16::from_be_bytes);
        (s, Encoding::Utf16Be, lossy)
    } else {
        let (s, lossy) = utf8(&bytes);
        (s, Encoding::Utf8, lossy)
    };
    drop(bytes);
    let text = PreparedText::new(&text, encoding);
    Ok(Loaded {
        text,
        lossy,
        read_time: t.elapsed(),
    })
}

fn utf8(b: &[u8]) -> (String, bool) {
    match std::str::from_utf8(b) {
        Ok(s) => (s.to_owned(), false),
        Err(_) => (String::from_utf8_lossy(b).into_owned(), true),
    }
}

fn utf16(b: &[u8], f: fn([u8; 2]) -> u16) -> (String, bool) {
    let units = b.as_chunks::<2>().0.iter().map(|c| f(*c));
    let mut lossy = !b.len().is_multiple_of(2);
    let s = char::decode_utf16(units)
        .map(|r| {
            r.unwrap_or_else(|_| {
                lossy = true;
                char::REPLACEMENT_CHARACTER
            })
        })
        .collect();
    (s, lossy)
}

fn write_file(path: &Path, snap: &TextSnapshot) -> std::io::Result<()> {
    if matches!(
        snap.encoding(),
        Encoding::Windows1252 | Encoding::Iso8859_1 | Encoding::Iso8859_15
    ) {
        // The app writes these through tangram-fs; the demo only knows UTF-8/UTF-16.
        return Err(std::io::Error::other(
            "single-byte encodings are not supported here",
        ));
    }
    let mut w = BufWriter::new(std::fs::File::create(path)?);
    let mut result = Ok(());
    match snap.encoding() {
        Encoding::Utf8Bom => w.write_all(&[0xEF, 0xBB, 0xBF])?,
        Encoding::Utf16Le => w.write_all(&[0xFF, 0xFE])?,
        Encoding::Utf16Be => w.write_all(&[0xFE, 0xFF])?,
        _ => {}
    }
    let enc = snap.encoding();
    snap.for_each_chunk(|s| {
        if result.is_err() {
            return;
        }
        result = match enc {
            Encoding::Utf8
            | Encoding::Utf8Bom
            | Encoding::Windows1252
            | Encoding::Iso8859_1
            | Encoding::Iso8859_15 => w.write_all(s.as_bytes()),
            Encoding::Utf16Le | Encoding::Utf16LeNoBom => {
                let b: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
                w.write_all(&b)
            }
            Encoding::Utf16Be | Encoding::Utf16BeNoBom => {
                let b: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
                w.write_all(&b)
            }
        };
    });
    result?;
    w.flush()
}

fn append_bench_log(line: &str) {
    let path = std::env::temp_dir().join("tangram-editor-bench.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Writes `big-100mb.log` (about one million lines) and `source-1mb.rs` into `dir`.
fn generate(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let log = dir.join("big-100mb.log");
    let mut w = BufWriter::new(std::fs::File::create(&log)?);
    const LEVELS: [&str; 4] = ["INFO", "DEBUG", "WARN", "ERROR"];
    let mut rng: u64 = 0x2545_F491_4F6C_DD1D;
    let (mut written, mut i) = (0usize, 0u64);
    while written < 100 * 1024 * 1024 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let line = format!(
            "2026-11-29 {:02}:{:02}:{:02}.{:03} {:<5} worker-{:02} request id={:016x} path=/api/v1/items/{} took {} ms\n",
            (i / 3_600_000) % 24,
            (i / 60_000) % 60,
            (i / 1000) % 60,
            i % 1000,
            LEVELS[(rng % 4) as usize],
            rng % 16,
            rng,
            rng % 100_000,
            rng % 5000,
        );
        w.write_all(line.as_bytes())?;
        written += line.len();
        i += 1;
    }
    w.flush()?;

    let src = dir.join("source-1mb.rs");
    let mut w = BufWriter::new(std::fs::File::create(&src)?);
    let (mut written, mut i) = (0usize, 0usize);
    while written < 1024 * 1024 {
        let block = format!(
            "/// Handles batch {i}.\n#[derive(Debug, Clone)]\npub struct Batch{i} {{\n    id: u64,\n    name: String,\n}}\n\nimpl Batch{i} {{\n    /* block comment\n       spanning lines */\n    pub fn new(id: u64) -> Self {{\n        let name = format!(\"batch-{{}}-{i}\", id);\n        Self {{ id, name }}\n    }}\n}}\n\n"
        );
        w.write_all(block.as_bytes())?;
        written += block.len();
        i += 1;
    }
    w.flush()?;
    Ok(vec![log, src])
}
