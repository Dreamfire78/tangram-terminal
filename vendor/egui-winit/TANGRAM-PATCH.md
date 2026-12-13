# tangram patch of egui-winit 0.38.0

This directory is the crates.io package `egui-winit` 0.38.0 (emilk/egui, git `21a8dcf`, `crates/egui-winit`),
used by tangram instead of the registry version via `[patch.crates-io]` in the workspace `Cargo.toml`. Added
files: `LICENSE-MIT`, `LICENSE-APACHE` (the package ships none; standard texts, the MIT copyright line rebuilt from
the `authors` in `Cargo.toml`, not copied from upstream's file), this file, `src/tangram_hook.rs`.
Removed: `.cargo-ok` (registry marker). Everything else is unchanged except the diff below.

## Why

A remote desktop (RDP) block sends the keyboard to the session as scancodes, like mstsc: the server applies its
own keyboard layout, so modifier keys, AltGr, dead keys and Ctrl/Alt combinations behave as on the remote
machine. On Windows tangram takes the key messages in winit's message hook. On Linux winit knows the physical key
of every key event (`KeyEvent::physical_key`, evdev code via `PhysicalKeyExtScancode::to_scancode`), but eframe
does not hand winit's events to the application, and egui's own events have no scancodes (`Event::Key` has no
modifier keys at all, and its text is already translated by the local layout and its dead-key state).

## What

`src/tangram_hook.rs` (new), `src/lib.rs`: a new public `egui_winit::set_window_event_hook(fn(&Window,
&WindowEvent) -> bool)`. `State::on_window_event` calls the hook first with the winit window and the event; when
it returns `true` the event is swallowed (`EventResponse { consumed: true, repaint: false }`, egui sees nothing of
it). The window gives tangram the window id and the raw window and display handles (X11 keyboard grab, Wayland
keyboard-shortcuts inhibitor), also for viewports other than the main window, for which eframe offers no
handles. Without a hook nothing changes; tangram sets it only on Linux.

## Updating egui-winit

1. Find the version eframe needs (`cargo tree -i egui-winit` fails / `patch ... was not used` warns when it no
   longer matches).
2. Replace this directory with the new package from the registry cache
   (`%USERPROFILE%\.cargo\registry\src\*\egui-winit-<version>`), commit that unchanged.
3. Re-apply the diff below (and the license files, `src/tangram_hook.rs` and this file), commit separately.
4. Build and check on Linux (`scripts/check-linux.sh`) and test the keyboard of an RDP block.

Remove the copy and the `[patch.crates-io]` entry once eframe or egui-winit hands raw winit window events to the
application.

## Diff against the published package

```diff
diff --git a/vendor/egui-winit/src/lib.rs b/vendor/egui-winit/src/lib.rs
--- a/vendor/egui-winit/src/lib.rs
+++ b/vendor/egui-winit/src/lib.rs
@@ -28,9 +28,13 @@ pub mod clipboard;
 #[cfg(not(target_arch = "wasm32"))]
 mod dropped_file;
 mod safe_area;
+// tangram patch (see TANGRAM-PATCH.md): the application may take window events first.
+mod tangram_hook;
 mod window_settings;
 
 pub use window_settings::{WindowGeometry, WindowSettings};
+// tangram patch (see TANGRAM-PATCH.md).
+pub use tangram_hook::{WindowEventHook, set_window_event_hook};
 
 use raw_window_handle::HasDisplayHandle;
 
@@ -358,6 +362,14 @@ impl State {
     ) -> EventResponse {
         profiling::function_scope!(short_window_event_description(event));
 
+        // tangram patch (see TANGRAM-PATCH.md): the application may take the event first.
+        if tangram_hook::swallowed(window, event) {
+            return EventResponse {
+                repaint: false,
+                consumed: true,
+            };
+        }
+
         #[cfg(feature = "accesskit")]
         if let Some(accesskit) = self.accesskit.as_mut() {
             accesskit.process_event(window, event);
```

Plus the new file `src/tangram_hook.rs` (the hook type, a `OnceLock` holding it, the setter and the call).
