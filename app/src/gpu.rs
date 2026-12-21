//! wgpu setup (adapter, swap chain) and a small record of what was chosen.
//!
//! - Windows: only DX12 (including the WARP software adapter). The DirectComposition swap chain
//!   (the only one with alpha) is used only when transparency is on at start (`window.transparent`,
//!   glass.rs); otherwise wgpu's plain swap chain on the window. Shaders are compiled with the
//!   built-in FXC; wgpu never looks for `dxcompiler.dll` (SC-02).
//! - `WGPU_FORCE_FALLBACK_ADAPTER=1` picks the software adapter (WARP on Windows), as a remote
//!   desktop session without a GPU does: for measurements and diagnosis.
//! - At every start `<state>\gpu.txt` is rewritten with the adapter, the swap chain and whether
//!   the program runs in a remote desktop session – so it can be checked on a system where the
//!   program is slow. Nothing in it is secret (names of graphics adapters and drivers).

use std::path::Path;
use std::sync::Arc;

use eframe::egui_wgpu::{self, WgpuSetup, wgpu};

/// The environment variable that forces the software adapter.
const FORCE_FALLBACK_ENV: &str = "WGPU_FORCE_FALLBACK_ADAPTER";

/// Is the software adapter forced (`WGPU_FORCE_FALLBACK_ADAPTER` set to `1` or `true`)?
fn fallback_forced(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

/// The DX12 swap chain for a run with or without transparency.
#[cfg(windows)]
fn dx12_swapchain(transparent: bool) -> wgpu::Dx12SwapchainKind {
    if transparent {
        // DirectComposition: the only DX12 swap chain with (premultiplied) alpha, so the
        // window background can be translucent. Fixed at start for all
        // windows, so opacity and blur can change live.
        wgpu::Dx12SwapchainKind::DxgiFromVisual
    } else {
        // wgpu's default: a flip-model swap chain on the window, opaque.
        wgpu::Dx12SwapchainKind::DxgiFromHwnd
    }
}

/// wgpu settings for a terminal: favour low memory and the integrated GPU (no need to wake
/// a discrete GPU for text). `WGPU_BACKEND` / `WGPU_POWER_PREF` still override. `transparent`:
/// translucent windows in this run (`window.transparent` at start, glass.rs).
pub fn options(transparent: bool) -> egui_wgpu::WgpuConfiguration {
    let mut config = egui_wgpu::WgpuConfiguration::default()
        .with_surface_config(egui_wgpu::SurfaceConfig::LOW_LATENCY);
    if let WgpuSetup::CreateNew(setup) = &mut config.wgpu_setup {
        // Only initialise the backend we use: probing Vulkan and GL too loads their drivers
        // (~150 MB of DLLs on an AMD system) and costs startup time. DX12 includes the WARP
        // software adapter as a fallback.
        #[cfg(windows)]
        {
            setup.instance_descriptor.backends =
                wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12);
            setup
                .instance_descriptor
                .backend_options
                .dx12
                .presentation_system = dx12_swapchain(transparent);
            // The built-in FXC (d3dcompiler_47.dll from System32) – fixed, also against
            // `WGPU_DX12_COMPILER`: the default `Auto` first looks for `dxcompiler.dll` by bare name
            // (current folder, `PATH`), and FXC is what runs anyway, as that DLL is not shipped (SC-02).
            setup
                .instance_descriptor
                .backend_options
                .dx12
                .shader_compiler = wgpu::Dx12Compiler::Fxc;
        }
        #[cfg(not(windows))]
        let _ = transparent;
        setup.power_preference =
            wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::LowPower);
        if fallback_forced(std::env::var(FORCE_FALLBACK_ENV).ok().as_deref()) {
            setup.native_adapter_selector = Some(Arc::new(|adapters, _surface| {
                adapters
                    .iter()
                    .find(|a| a.get_info().device_type == wgpu::DeviceType::Cpu)
                    .cloned()
                    .ok_or_else(|| format!("{FORCE_FALLBACK_ENV}: no software adapter"))
            }));
        }
        let base = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut desc = base(adapter);
            desc.memory_hints = wgpu::MemoryHints::MemoryUsage;
            // egui-wgpu asks for 8192 px textures; a window (= surface) larger than that cannot
            // be drawn. Ask for what the adapter supports (DX12: 16384), so windows spanning
            // several monitors still work; winguard.rs keeps windows within the limit. Only a
            // limit: nothing is allocated for it.
            let lim = &mut desc.required_limits;
            lim.max_texture_dimension_2d = lim
                .max_texture_dimension_2d
                .max(adapter.limits().max_texture_dimension_2d);
            desc
        });
    }
    config
}

/// Is the program shown through a remote desktop session (RDP)?
fn remote_session() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
        // SAFETY: plain query without pointers.
        unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
    }
    #[cfg(target_os = "linux")]
    {
        let session = std::env::var("XDG_SESSION_ID")
            .ok()
            .filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
            .and_then(|id| std::fs::read_to_string(format!("/run/systemd/sessions/{id}")).ok());
        linux_remote_session(
            std::env::var("XRDP_SESSION").ok().as_deref(),
            session.as_deref(),
        )
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// Linux: is the program shown through a remote desktop? Only what is sure counts:
/// - xrdp sets `XRDP_SESSION` in the sessions it starts;
/// - logind's record of the session (`/run/systemd/sessions/<XDG_SESSION_ID>`, the data
///   `loginctl show-session` prints, read without D-Bus on the start path): a remote session
///   (`REMOTE=1`) of a graphical type (`TYPE=x11` or `wayland`). `REMOTE=1` alone is not enough:
///   every SSH login is remote too (`TYPE=tty`). This covers remote logins through xrdp and GNOME
///   Remote Desktop; sharing a local desktop (GNOME desktop sharing, VNC) is not detectable.
///
/// As on Windows the answer goes to `gpu.txt` only: the rules for a software adapter follow the
/// adapter itself (`DeviceType::Cpu`, e.g. llvmpipe), whatever the session is.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn linux_remote_session(xrdp: Option<&str>, logind_session: Option<&str>) -> bool {
    if xrdp.is_some_and(|v| !v.trim().is_empty()) {
        return true;
    }
    let Some(record) = logind_session else {
        return false;
    };
    let value = |key: &str| {
        record.lines().find_map(|l| {
            l.strip_prefix(key)
                .and_then(|rest| rest.strip_prefix('='))
                .map(str::trim)
        })
    };
    value("REMOTE") == Some("1") && matches!(value("TYPE"), Some("x11" | "wayland"))
}

/// The text of `gpu.txt` (a diagnosis file like the logs: English);
/// `adapter`: name, kind and backend; `driver`: driver name and version.
fn info_text(adapter: &str, driver: &str, transparent: bool, remote: bool) -> String {
    let swapchain = if cfg!(windows) {
        if transparent {
            "DirectComposition (transparent)"
        } else {
            "window (opaque)"
        }
    } else if transparent {
        "transparent"
    } else {
        "opaque"
    };
    format!(
        "Graphics adapter: {adapter}\nDriver: {driver}\nSwapchain: {swapchain}\n\
         Remote desktop session: {}\n",
        if remote { "yes" } else { "no" },
    )
}

/// Rewrites `path` (`<state>\gpu.txt`) with what this run uses. Errors are ignored: it is
/// only a diagnosis aid.
pub fn write_info(cc: &eframe::CreationContext<'_>, path: &Path, transparent: bool) {
    let Some(rs) = cc.wgpu_render_state.as_ref() else {
        return;
    };
    let info = rs.adapter.get_info();
    let adapter = format!("{} ({:?}, {:?})", info.name, info.device_type, info.backend);
    let driver = format!("{} {}", info.driver, info.driver_info);
    let text = info_text(&adapter, driver.trim(), transparent, remote_session());
    // A file of the program's own (best effort): private on Unix, missing folders created.
    let _ = tangram_base::replace_file(
        path,
        text.as_bytes(),
        tangram_base::ReplaceOptions::private(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_software_adapter_is_forced_only_on_request() {
        assert!(!fallback_forced(None));
        assert!(!fallback_forced(Some("")));
        assert!(!fallback_forced(Some("0")));
        assert!(fallback_forced(Some("1")));
        assert!(fallback_forced(Some(" TRUE ")));
    }

    #[cfg(windows)]
    #[test]
    fn opaque_runs_use_the_plain_swap_chain() {
        // No composition swap chain unless transparency is on.
        assert_eq!(dx12_swapchain(false), wgpu::Dx12SwapchainKind::DxgiFromHwnd);
        assert_eq!(
            dx12_swapchain(true),
            wgpu::Dx12SwapchainKind::DxgiFromVisual
        );
        // The setup follows it.
        let WgpuSetup::CreateNew(s) = options(false).wgpu_setup else {
            panic!("a new wgpu setup");
        };
        assert_eq!(
            s.instance_descriptor
                .backend_options
                .dx12
                .presentation_system,
            wgpu::Dx12SwapchainKind::DxgiFromHwnd
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_shader_compiler_is_the_built_in_fxc() {
        // Never `Auto`/DXC: those look for `dxcompiler.dll` by bare name (SC-02).
        for transparent in [false, true] {
            let WgpuSetup::CreateNew(s) = options(transparent).wgpu_setup else {
                panic!("a new wgpu setup");
            };
            assert!(matches!(
                s.instance_descriptor.backend_options.dx12.shader_compiler,
                wgpu::Dx12Compiler::Fxc
            ));
        }
    }

    #[test]
    fn a_linux_remote_desktop_is_detected_only_when_sure() {
        // xrdp.
        assert!(linux_remote_session(Some("1"), None));
        assert!(!linux_remote_session(Some(""), None));
        assert!(!linux_remote_session(None, None));
        // logind: a remote graphical session (xrdp, GNOME Remote Desktop login).
        let xrdp = "# This is private data. Do not parse.\nUID=1000\nACTIVE=1\n\
                    TYPE=x11\nCLASS=user\nREMOTE=1\nSERVICE=xrdp-sesman\n";
        assert!(linux_remote_session(None, Some(xrdp)));
        let grd = "TYPE=wayland\nREMOTE=1\nSERVICE=gnome-remote-desktop\n";
        assert!(linux_remote_session(None, Some(grd)));
        // An SSH login is remote, but no desktop.
        let ssh = "TYPE=tty\nREMOTE=1\nREMOTE_HOST=10.0.0.2\nSERVICE=sshd\n";
        assert!(!linux_remote_session(None, Some(ssh)));
        // A local desktop.
        let local = "TYPE=wayland\nREMOTE=0\nSERVICE=gdm-password\n";
        assert!(!linux_remote_session(None, Some(local)));
        // A key that only starts like another one.
        assert!(!linux_remote_session(
            None,
            Some("REMOTE_HOST=x\nTYPE=x11\n")
        ));
    }

    #[test]
    fn the_info_names_adapter_swap_chain_and_session() {
        let t = info_text("Microsoft Basic Render Driver (Cpu, Dx12)", "", false, true);
        assert!(
            t.contains("Microsoft Basic Render Driver (Cpu, Dx12)"),
            "{t}"
        );
        assert!(t.contains("Remote desktop session: yes"), "{t}");
        assert!(t.contains("opaque"), "{t}");
    }
}
