# Tangram Terminal user manual

Tangram Terminal is a terminal program for Windows and Linux. In one window you work with local shells, SSH and WSL
terminals, remote desktops (RDP), folders and files, an editor, log files, and system charts, side by side in blocks
that you arrange as you like. It needs no installation, keeps its data where you want it, and connects only to the
remote hosts you choose.

![Tangram Terminal with a local terminal, an SSH terminal, a Directory block, and a System block](images/interface-overview.png)

The numbers in the picture are explained in [A tour of the interface](interface.md#the-window).

This manual explains every feature from the user's point of view. If you are new, start with
[Getting started](getting-started.md) and the [tour of the interface](interface.md).

## Contents

1. [Getting started](getting-started.md): download and installation, the first start, the language, where your data
   is kept, portable mode, updates, and uninstalling.
2. [A tour of the interface](interface.md): the window, tabs, blocks and their headers, the app menu, the sidebar,
   the status bar, the Settings tab, and dialogs.
3. [Terminals](terminals.md): local shells, shell profiles, shells as administrator, finding text, copy and paste,
   paste protection, and Multiexec.
4. [Blocks, tabs, and windows](blocks-tabs-windows.md): splitting, moving, docking, magnifying, and arranging blocks;
   tabs, windows, undocked blocks, session restore, and saved workspaces and tabs.
5. [Connections](connections.md): the connection picker, the Connections block, editing several connections at once,
   sessions of PuTTY and SuperPuTTY, importing connections, connection files for a team, tags, secrets, and the menu of
   an SSH connection.
6. [SSH](ssh.md): SSH hosts and connections, signing in, PuTTY key files, host keys, jump hosts, and reconnecting.
7. [WSL](wsl.md): Windows Subsystem for Linux distributions.
8. [Remote desktop (RDP)](rdp.md): Windows desktops in a block or in full screen.
9. [Remote helper](remote-helper.md): the helper on SSH hosts and how to remove it, the `tt` command, durable sessions
   (open, list, and end them), Run as, and switching the user in a shell.
10. [Files](files.md): the Directory block and file transfers.
11. [Editor and viewers](editor-and-viewers.md): file blocks, the editor, Markdown, tables, pictures, logs, and command
    output.
12. [System and processes](system.md): charts, disks, and the process list.
13. [Settings](settings.md): the Settings tab and every setting.
14. [Appearance](appearance.md): app themes, color schemes, fonts, transparency, and sidebar widgets.
15. [Keyboard shortcuts](keyboard-shortcuts.md): all shortcuts and how to change them.
16. [Use cases](use-cases.md): typical tasks step by step, such as administering servers, working on several servers
    at once, following logs, editing remote configuration files, RDP, WSL, long jobs, portable use, switching from
    PuTTY or MobaXterm, sharing connections in a team, and setting up your workplace.
17. [Reference](reference.md): folders and files, the `tangram` command line, `tt`, and action names for shortcuts.
18. [Troubleshooting](troubleshooting.md): questions, error messages, and known limits.

## Conventions in this manual

| Written as | Means |
|---|---|
| **New tab** | A button, menu item, or field label exactly as it appears in the program |
| *☰ menu › Open › Directory* | A path through menus: open the app menu (☰ in the tab bar), then **Open**, then **Directory** |
| `Alt+T` | Keys to press together; `Ctrl+Shift+S` then `Right` means one key combination after the other |
| `settings.toml` | A file, folder, command, or text you type |
| (Windows only), (Linux only) | The feature exists on that system only; everything else works on both |

The keyboard shortcuts in this manual are the defaults; to change them, see
[Keyboard shortcuts](keyboard-shortcuts.md). The pictures show the English interface with the app theme
"Tangram Dark" on Windows; on Linux, the program looks the same apart from the shells.

## Privacy

Tangram Terminal has no telemetry and no update check. It connects only to the SSH and RDP targets you open, so it
works in isolated networks without waiting for timeouts.
