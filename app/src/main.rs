//! tangram: terminal program with tiled blocks (native UI: eframe/egui on wgpu).
//! Architecture: docs/architecture.md.

// GUI subsystem in release builds: no extra console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about_doc;
mod actions;
mod admin;
mod app;
mod autodisc;
mod backdrop;
mod block;
mod blockstate;
mod boxdraw;
mod closing;
mod conntext;
mod connui;
mod connview;
mod cursor;
mod cursor_hold;
mod dialog_keys;
mod direct_wheel;
mod dnd;
mod dragsource;
mod durable;
mod durable_ask;
mod durable_pick;
mod durable_ui;
mod editblock;
mod errlog;
mod filedlg;
mod filetabs;
mod fit;
mod fontfallback;
mod fonts;
mod foreign;
mod frame;
mod glass;
mod gpu;
mod hdrfit;
mod helperbar;
mod icons;
mod icons_data;
mod input;
mod inputs;
mod ipc;
mod kbdlayout;
mod keyapprove;
mod keys;
mod lang;
mod linked;
#[cfg(all(test, target_os = "linux"))]
mod linux_dbus_tests;
#[cfg(target_os = "linux")]
mod linuxbus;
mod logo;
mod menu;
#[cfg(target_os = "linux")]
mod menuentry;
mod multiexec;
mod mxkeys;
mod netstart;
mod onscreen;
#[cfg(unix)]
mod opener;
mod opening;
mod openmany;
mod opentabs;
mod overlay;
mod palette;
mod pasteguard;
mod persist;
mod picker;
#[cfg(target_os = "linux")]
mod portal;
mod prompt;
mod rdp;
mod rdpclip;
mod rdpcred;
mod rdpcursor;
mod rdpfull;
mod rdphook;
mod rdpkeys;
mod rdpstart;
mod rdptrace;
mod remote;
mod remote_text;
mod render;
mod rootwin;
mod run_as_term;
mod run_as_ui;
mod saved;
mod search;
mod secrets;
mod sesslast;
mod sesslist;
mod sessmanage;
mod sessquit;
mod sesstree;
mod sessusers;
mod sesswatch;
mod settings;
mod shellcmd;
mod sidebar;
mod state_text;
mod statusbar;
mod streams;
mod style;
mod sync;
mod sysevents;
mod syskeys;
mod tabbar;
mod tabchoice;
mod tabsel;
mod tabstyle;
mod termsig;
mod tiles;
mod transfers;
mod trustguard;
mod tt_password;
mod tt_shells;
mod uiwait;
mod undock;
mod version;
mod view;
mod window;
mod winguard;
mod winsys;
#[cfg(target_os = "linux")]
mod wlicon;
#[cfg(target_os = "linux")]
mod x11;
mod xtscan;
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

/// Linux: egui-winit's window event hook gives each Wayland window its icon (wlicon.rs) and takes the key events
/// of a focused RDP block (rdpkeys.rs).
#[cfg(unix)]
fn install_window_event_hook() {
    egui_winit::set_window_event_hook(window_event_hook);
}

#[cfg(unix)]
fn window_event_hook(window: &winit::window::Window, event: &winit::event::WindowEvent) -> bool {
    #[cfg(target_os = "linux")]
    wlicon::window_event(window, event);
    rdpkeys::window_event_hook(window, event)
}

#[cfg(not(unix))]
fn install_window_event_hook() {}

fn main() {
    // First of all, in every role of this process (admin helper, `tt` client, window): DLLs loaded
    // by name only from the program folder and System32, never from the current folder or `PATH`
    // (SC-02). Nothing has been loaded on demand yet at this point.
    tangram_sys::harden_dll_search();
    // The admin helper: before anything else – no settings, no language, no window, no GPU, no files.
    #[cfg(windows)]
    {
        let mut args = std::env::args_os().skip(1);
        if args
            .next()
            .is_some_and(|a| a == tangram_admin::proto::HOST_ARG)
        {
            // Only its own arguments; anything that is not plain text is refused like any other wrong argument.
            let rest: Option<Vec<String>> = args.map(|a| a.into_string().ok()).collect();
            let code = match rest {
                Some(rest) => tangram_admin::win::host::run(&rest),
                None => tangram_admin::proto::exit::USAGE,
            };
            std::process::exit(code);
        }
    }
    // Language of the command line output and the start messages: the setting, else the system.
    lang::init_command_line();
    // `tt view|edit|help`: handled before anything else; no files, no window.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let open = match ipc::parse_args(&args) {
        ipc::Cli::Send { op, path } => std::process::exit(ipc::client::run(op, &path)),
        ipc::Cli::Stream { command } => std::process::exit(ipc::stream_client::run(command)),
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
        ipc::Cli::Switch { .. } => {
            ipc::client::say_usage(&ipc::Usage::Switch);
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
    rdptrace::init();
    install_window_event_hook();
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
        // Off: eframe would dispatch the due WM_TIMER messages of all windows itself before
        // each paint, past winit's message hook – the timer of the RDP keyboard (AltGr, held-back
        // left Ctrl, rdpkeys.rs) is only seen in that hook.
        dispatch_timers_before_paint: false,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| {
            // Linux: X11 or Wayland, from the root window (what the windows can do depends on it).
            winsys::init(cc);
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
