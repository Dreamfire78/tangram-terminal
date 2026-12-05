//! tangram: terminal program with tiled blocks (native UI: eframe/egui on wgpu).
//! Architecture: docs/architecture.md.

// GUI subsystem in release builds: no extra console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about_doc;
mod actions;
mod app;
mod autodisc;
mod backdrop;
mod block;
mod boxdraw;
mod closing;
mod conntext;
mod connui;
mod connview;
mod cursor;
mod dnd;
mod durable;
mod durable_ask;
mod durable_ui;
mod errlog;
mod filedlg;
mod fit;
mod fontfallback;
mod fonts;
mod frame;
mod glass;
mod gpu;
mod helperbar;
mod icons;
mod icons_data;
mod input;
mod inputs;
mod ipc;
mod keys;
mod lang;
mod logo;
mod menu;
mod multiexec;
mod netstart;
mod onscreen;
mod opening;
mod overlay;
mod palette;
mod pasteguard;
mod persist;
mod picker;
mod prompt;
mod rdp;
mod rdpclip;
mod rdpcred;
mod rdpcursor;
mod rdphook;
mod rdpkeys;
mod remote;
mod remote_text;
mod render;
mod rootwin;
mod run_as_term;
mod run_as_ui;
mod search;
mod secrets;
mod sesstree;
mod sessusers;
mod settings;
mod shellcmd;
mod shellinit;
mod sidebar;
mod state_text;
mod statusbar;
mod style;
mod sysevents;
mod tabbar;
mod tabchoice;
mod tabstyle;
mod tiles;
mod timing;
mod transfers;
mod uiwait;
mod undock;
mod version;
mod view;
mod window;
mod winguard;
mod zoom;

use tangram_config::{APP_NAME, Config, Paths, ensure_connections_file, ensure_settings_file};
use tangram_i18n::{Text, t};

/// Folders and configuration; problems become notices in the window.
fn load_config() -> (Config, Vec<Text>) {
    let mut notices = Vec::new();
    let paths = match Paths::detect() {
        Ok(p) => p,
        Err(e) => {
            let fallback = std::env::temp_dir().join(APP_NAME);
            notices.push(t::start::config_dir_not_found(e.text(), fallback.display()));
            Paths::in_home(fallback)
        }
    };
    if let Err(e) = ensure_settings_file(&paths) {
        notices.push(t::start::file_not_created(
            e,
            paths.settings_file().display(),
        ));
    }
    if let Err(e) = ensure_connections_file(&paths) {
        notices.push(t::start::file_not_created(
            e,
            paths.connections_file().display(),
        ));
    }
    let config = match Config::load(&paths) {
        Ok(c) => c,
        Err(issue) => {
            notices.push(t::start::config_invalid(issue.text()));
            Config::defaults(&paths)
        }
    };
    (config, notices)
}

/// Windows: winit's message hook takes the key messages of a focused RDP block (rdpkeys.rs).
#[cfg(windows)]
fn event_loop_hook() -> Option<eframe::EventLoopBuilderHook> {
    use winit::platform::windows::EventLoopBuilderExtWindows;
    Some(Box::new(|builder| {
        builder.with_msg_hook(rdpkeys::msg_hook);
    }))
}

#[cfg(not(windows))]
fn event_loop_hook() -> Option<eframe::EventLoopBuilderHook> {
    None
}

fn main() {
    // Language of the command line output and the start messages: the setting, else the system.
    lang::init_command_line();
    // `tt view|edit|help`: handled before anything else; no files, no window.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let open = match ipc::parse_args(&args) {
        ipc::Cli::Send { op, path } => std::process::exit(ipc::client::run(op, &path)),
        ipc::Cli::Help => {
            ipc::client::print(&ipc::help().resolve());
            std::process::exit(ipc::client::EXIT_OK)
        }
        ipc::Cli::Version => {
            ipc::client::print(&tangram_i18n::t::ipc::version(version::current()).resolve());
            std::process::exit(ipc::client::EXIT_OK)
        }
        ipc::Cli::Usage(usage) => {
            ipc::client::say_usage(&usage);
            std::process::exit(ipc::client::EXIT_USAGE)
        }
        ipc::Cli::Gui { open } => open,
    };
    // Started again while an instance runs (`window.second_start`): the instance comes
    // to the front or opens a window, and this process ends before it creates anything.
    if open.is_none() && ipc::client::second_start() {
        return;
    }
    // Started by `tangram view` without a running instance: if one started meanwhile, it gets
    // the request; otherwise this process opens the path itself.
    let open = match open {
        Some((op, path)) => match ipc::client::hand_over(op, &path) {
            Ok(true) => return,
            Ok(false) => Some(ipc::check_start_path(op, &path)),
            Err(e) => Some(Err(e)),
        },
        None => None,
    };
    timing::init();
    let (config, notices) = load_config();
    lang::apply(&config);
    // Release builds have no console: panics go to `<state>\crash.log` (errlog.rs).
    errlog::install_panic_log(config.paths.state_file("crash.log"));
    let gpu_log = config.paths.state_file("gpu-errors.log");
    // Transparency is fixed for this run: later changes need a restart.
    glass::init(config.settings.window.transparent);
    let transparent = glass::enabled();
    let gpu_info = config.paths.state_file("gpu.txt");
    // Window sizes stay within the GPU limit from the first window on (winguard.rs).
    winguard::install();

    let options = eframe::NativeOptions {
        wgpu_options: gpu::options(transparent),
        // The root viewport is not shown to the user: every window (with its tabs) is an
        // immediate viewport drawn from the root's frame, so all windows are alike and closing
        // any of them works the same way (app.rs, rootwin.rs).
        // Transparent: eframe sets up its painter for a transparent back buffer from
        // the root viewport, once for all windows – only with `window.transparent`.
        viewport: rootwin::root_builder().with_transparent(transparent),
        // Ctrl+C/V/X must reach the terminal as control keys, not as clipboard events.
        clipboard_shortcuts: false,
        // No egui state on disk.
        persist_window: false,
        event_loop_builder: event_loop_hook(),
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| {
            winguard::attach(cc);
            gpu::write_info(cc, &gpu_info, transparent);
            errlog::install_gpu_error_handler(cc, gpu_log);
            Ok(Box::new(app::TangramApp::new(cc, config, notices, open)))
        }),
    ) {
        eprintln!("{APP_NAME}: {e}");
        std::process::exit(1);
    }
}
