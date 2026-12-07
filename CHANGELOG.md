# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). While the major version is 0, the configuration format
and the command line may still change; such changes are listed here.

## [Unreleased]

## [0.3.0] - 2026-12-07

### Added

- Text files in Windows-1252, ISO-8859-1 and ISO-8859-15 open in the editor (local and remote); a file that is
  neither UTF-8 nor UTF-16 but looks like text opens as Windows-1252 and is saved byte for byte in its encoding.
  If a character cannot be stored in that encoding, the editor asks whether to save as UTF-8.
- Editor: "Reopen with encoding …" in the encoding menu of the status bar (UTF-8, Windows-1252, ISO-8859-1/-15,
  UTF-16).
- Files that look binary get an "Open anyway" button: they open read-only as text; after "Allow editing" unchanged
  bytes are kept exactly when saving (NUL shown as ␀).
- Log blocks show lines in Latin-1/Windows-1252 correctly.
- File blocks (editor, log, preview): the mouse "back" button goes back to the folder like the ← button.
- `tt --version` (`-V`) also on remote hosts (prints the helper version).
- `command | tt view` shows the output of a pipe live in a log block, locally and on remote hosts.
  `tt view -- command args` runs the command itself and shows stdout and stderr in different colors, each can be
  switched off; the exit code is shown and `tt` ends with it. The block menu offers "Save as …" for what is shown,
  and closing the block while the command runs asks first.
- ☰ menu: "Save workspace as …" keeps all tabs of the active window (with its undocked blocks) under a name; loading
  opens a new window. "Save tab as …" keeps one tab (the blocks shown in it); loading adds it as a new tab. Saved
  entries can be renamed, overwritten and deleted. Remote blocks of a loaded workspace or tab connect on click.
- Connections block: groups with sub-groups (e.g. "Customer A/Prod") for SSH (also hosts from `~/.ssh/config`),
  WSL and RDP; "Open all" opens every connection of a group in a chosen or new tab and arranges the blocks.

### Changed

- Directory, file, system and process blocks show where they work with the same chip as a terminal block
  ("Local", "SSH", connection name on hover); the kind chips "Files", "System" and "Editor" are gone.

### Fixed

- Alt shortcuts (e.g. Alt+M, enlarge block) no longer type their letter into the editor or text
  fields; AltGr characters are unaffected.
- Windows: full screen from a maximized window no longer leaves a black strip where the taskbar is.

## [0.2.0] - 2026-12-06

### Added

- Linux (x64): Tangram Terminal now runs on Linux as a single program file (`tangram`, in a `tar.gz`), under
  Wayland and X11. It needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 or newer) and the usual desktop
  libraries; nothing else has to be installed.
- Linux: the default shell is your login shell, and the shells listed in `/etc/shells` (bash, zsh, fish, ...) are
  offered as profiles. bash and zsh get the shell integration (current folder, restart in the same place,
  `tt view` / `tt edit`).
- Linux: passwords you let the program remember are kept in the Secret Service of your desktop (GNOME Keyring,
  KWallet and others). Without such a service nothing is stored.
- Linux: the file dialog for upload, download and save is the dialog of your desktop (XDG desktop portal).
- Linux: RDP blocks send the keyboard as scancodes and, while an RDP block has the focus, system keys such as the
  Super key and Alt+Tab go to the remote session where the desktop allows it (X11 keyboard grab, Wayland keyboard
  shortcuts inhibitor). The keyboard layout is taken from your desktop settings.
- Linux: files are deleted to the trash, files open with the default program, the clipboard works with other
  programs under Wayland and X11, and times are shown in local time.
- Linux: the window position is saved on X11; on Wayland the size is saved. Undock a block by dragging it out of
  the window, move undocked windows by their block header, and drop blocks or tabs onto other windows. A tab dropped
  outside all windows opens a new window.
- Linux: the window icon is shown under Wayland also without a menu entry (on desktops that support it), and the
  program ends cleanly on log-out or when it receives SIGTERM.
- Linux: **Create menu entry** in the settings (section System) adds Tangram Terminal to the application menu of
  your desktop and removes it again.
- Linux: durable SSH sessions reconnect at once after the computer wakes up from sleep or the network changes.
- Windows: shells as administrator. "… as administrator" in the new block menu, an "always as administrator"
  option per shell profile and "New terminal here as administrator" start the shell through a small elevated
  helper after a UAC prompt; Tangram itself keeps running without admin rights. Such blocks carry a red
  "Administrator" chip and ask again only when used after a restart.
- Multiexec includes RDP blocks: keys typed in a terminal or an RDP block reach all participating terminals and
  RDP sessions of the tab; system keys stay with the focused session.
- When not all chips fit into a block title, a **+N** chip shows how many are hidden; hovering lists them, a click
  opens them as a menu.
- The mouse back/forward buttons go back and forward in the directory block.
- Ctrl+C in a terminal copies the selection when there is one (setting `terminal.ctrl_c_copies`, on by default);
  without a selection it still interrupts the program.

### Changed

- The global zoom (Ctrl+Plus/Minus/0) scales the content of all blocks, not only terminals and editors; tab bar,
  block titles and menus keep their size.
- A new tab (`Alt+T`, the **+** button, the app menu) starts empty, without a block, and shows the hint to open a
  new block. New windows still start with a terminal.

## [0.1.0] - 2026-12-05

First public version.

### Added

- Native user interface (Rust, egui on wgpu), multiple windows, workspaces and tabs; tiled blocks that can be
  split, resized, moved by drag and drop, maximised and focused from the keyboard; layout survives a restart.
- Terminal blocks (ConPTY on Windows): scrollback, search, selection and clipboard, Unicode and box drawing,
  configurable shells, themes and key bindings, typing into all terminals of a tab at once (multi-exec).
- SSH connections (password, key, agent) with a connection manager, jump hosts and a status bar overview of open
  connections.
- Remote helper installed per host on request: remote directory, system and process views, file transfer in both
  directions, `tt` command in remote shells, and durable sessions that survive a lost connection.
- Run as another user (sudo/su) for terminals and file access on remote hosts.
- RDP blocks (native client): NTLM/NLA authentication, keyboard and mouse input, clipboard text, scaling.
- Directory block with sorting, history, create/rename/delete, upload/download of folders with progress and
  conflict handling.
- Editor with syntax highlighting, search and replace, read-only detection and unsaved-changes warning; Markdown
  preview, image view, CSV table view and a log view that follows a file.
- System block with CPU, memory, network and disk charts and a process list (local and remote).
- Settings dialog, German and English user interface, `tt view|edit` command to open folders and files from a shell.
- Version number (semantic versioning) and Git commit shown in the About dialog, in `--version` and in the file
  properties of the executable.
- The program is called **Tangram Terminal**: the executable is `tangram.exe` (the shell command stays `tt`), settings
  live in `%APPDATA%\tangram`, state in `%LOCALAPPDATA%\tangram`, the helper on servers in `~/.tangram`, and the
  `TANGRAM_HOME` environment variable moves all folders.
- SSH checks a connection after wake-up or a network change within ServerAliveInterval x ServerAliveCountMax
  (`ServerAliveInterval 0` turns the check off); running transfers and helper installations keep their SSH
  connection open, shown and cancellable in the Connections block.
- RDP: insecure legacy encryption (128-bit RC4 only) for old servers without TLS can be allowed per connection,
  with a warning that can be accepted once or permanently; such blocks are marked as insecure.
- RDP: sending the user name for a connection broker (mstshash) can be switched on per connection.
- RDP: a password entered without "remember" is used for the next connection attempt only and never stored.
- "Arrange blocks automatically" (tab menu, tab context menu, action): small blocks such as system, directory and
  processes go to a side column or bottom row depending on the window shape, the others fill an even grid.
- Installing the remote helper on first connect also switches on durable sessions for that connection and its open block.
- RDP: the server mouse pointer is shown as the real Windows cursor, so moving the mouse no longer redraws the picture.
- Processes block can be zoomed; in the processes and directory blocks truncated names show the full text on hover
  and column widths can be dragged in the header (double-click resets).
- Right-clicking a sidebar widget offers "This machine" and the open connections (for system, directory and
  processes only those with a running helper).
- Markdown and SVG: pictures with an absolute or network path load only after clicking "Load external pictures";
  the approval lasts while the block is open.
- Closing the last main window while detached windows are open offers to keep them open; a session that ends
  with only detached windows comes back as one window with all blocks docked in one tab.
- Licensed under the GNU General Public License, version 3 or (at your option) any later version (`LICENSE`).

### Fixed

- A click on a block header no longer starts a drag; dragging begins after a small pointer movement.

### Privacy

- No telemetry and no network access except to targets the user chooses (SSH and RDP hosts).
