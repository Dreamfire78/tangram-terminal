# Settings

The Settings tab is where you change how Tangram Terminal looks and behaves. This chapter lists every setting with its
default value. Changes apply at once, and you do not need to save anything.

## Open the Settings tab

Press `Ctrl+,`, click **Settings** in the sidebar, or choose *☰ menu › Settings* (☰ is the app menu in the tab bar). The
settings open as a tab of the window. The keys named in this chapter are the defaults; to change them, see
[Keyboard shortcuts](keyboard-shortcuts.md).

![The Settings tab with the sections on the left and the terminal settings on the right, each with description, default value, and Reset button](images/settings-tab.png)

- The list on the left has the sections (see below). Click one to show its settings. If the Settings tab is narrow,
  the list shows only the icons of the sections; hover over an icon to see its name. In a window that is not tall
  enough, the list scrolls.
- Each setting shows its name, a short description, and its default value together with its key in `settings.toml`, for
  example "Default: 14.0 · terminal.font_size".
- A setting that differs from the default is marked **changed**, and its **Reset** button sets it back to the default
  value.
- A value that is not allowed (for example text instead of a number) is explained next to the field and is not saved.
  The setting keeps its old value.
- The bottom of each section shows "Saved in …" and the file that the section writes: `logview.toml` for **Log view**,
  `settings.toml` for most others. **Connections** names three files: `connections.toml`, `connection-files.toml`, and
  `settings.toml`. **Open folder** opens the configuration folder; **Open file** opens the file in your default editor
  (if the section writes several files, you choose one).
- The **Reset** button always stays at the right end of a setting, even in a narrow window.

### Search

The search field at the top (**Search all sections**, `Ctrl+F`) searches all sections at once: names, descriptions,
keys, shell profiles, color schemes, themes, shortcuts, and more. The results stay grouped by section; matches in the
name of a setting come before matches in its description. Click a result to jump to it. **Clear search** shows the
sections again.

A keyboard shortcut that the search finds can be changed right in the results, with the same buttons as in the
section **Keyboard shortcuts** (**+ Shortcut**, **×**, **Reset**). The shortcut stays in the results while you change
it, even if it no longer matches the search text. See [Keyboard shortcuts](keyboard-shortcuts.md#change-a-shortcut).
The picture shows a search for "new tab": the results come from the sections Window and Keyboard shortcuts.

![The search for "new tab" in the Settings tab: two settings from the Window section, then the shortcut New tab with its key Alt+T, the buttons + Shortcut and Reset, and the shortcuts without a key](images/settings-search.png)

### The settings file

All settings are stored in `settings.toml` in your configuration folder (see
[Getting started](getting-started.md#where-your-data-is-kept) for the folder). The file lists every setting with its
default value as a comment. To change a value manually, remove the leading `# ` of its line and edit the value.

Open it with *☰ menu › Configuration › Open settings file*, or open the folder with
*☰ menu › Configuration › Open configuration folder*.

Tangram Terminal watches its configuration files. When you save `settings.toml` (or `connections.toml`,
`connection-files.toml`, `widgets.toml`, `themes/`, `app-themes/`, or `logview.toml`) in an editor, the changes apply at
once, without a restart. If a file has an error, the program shows a message that names the problem and keeps using the
last valid configuration. If `settings.toml` is broken when the program starts, the default settings apply until you
correct the file.

## Sections

| Section | What you set there |
|---|---|
| [Terminal](#terminal) | Font, scrollback, copy and paste, cursor, shell integration, and paste protection |
| [Shells](#shells) | Shell profiles and the default shell |
| [Connections](#connections) | SSH and RDP connections, the sessions of PuTTY and SuperPuTTY, and the connection files of a team |
| [Window](#window) | Language, window size, start behavior, closing, new blocks, files, magnified blocks, docking, and transparency |
| [App theme](#app-theme-and-color-schemes) | Colors of the interface and the accent color |
| [Color schemes](#app-theme-and-color-schemes) | Colors of the terminals |
| [Keyboard shortcuts](#keyboard-shortcuts) | Keys for all actions |
| [Sidebar](#sidebar) | Position, labels, and widgets of the sidebar |
| [System](#system) | Disk list of the System block |
| [Secrets](#secrets) | Stored passwords and named secrets |
| [Log view](#log-view) | Which files open as a log and how they are highlighted |

## Terminal

| Setting | Key | Default | What it does |
|---|---|---|---|
| **Font family** | `terminal.font_family` | Hack Nerd Font Mono | The terminal font, a monospaced font. Choose from the list of installed monospace fonts, or type a name. The default font is included with the program. If a font is not installed, the terminal uses a fallback font and shows a message. |
| **Font size** | `terminal.font_size` | 14 | Font size in points (6 to 72). |
| **Line height** | `terminal.line_height` | 1.0 | Line height as a factor of the font size (0.8 to 2.0). |
| **Scrollback lines** | `terminal.scrollback_lines` | 10000 | How many lines you can scroll back to (0 to 1,000,000). |
| **Copy on select** | `terminal.copy_on_select` | off | Copies selected text to the clipboard right away. |
| **Ctrl+C copies a selection** | `terminal.ctrl_c_copies` | on | With a selection, `Ctrl+C` copies and clears the selection; without one, it interrupts the program. When off, `Ctrl+C` always goes to the shell. |
| **Color scheme** | `terminal.theme` | Campbell | The colors of the terminal text; see [Appearance](appearance.md#color-schemes). |
| **Cursor shape** | `terminal.cursor_shape` | Block | **Block**, **Underline**, or **Bar**. |
| **Blinking cursor** | `terminal.cursor_blink` | on | Lets the cursor blink. |
| **Shell integration** | `terminal.shell_integration` | on | The shell reports its folder, so splits and new terminals start there. Applies to terminals you start afterward. |
| **Prompt marks (detection of running commands)** | `terminal.prompt_marks` | on | Invisible marks around each command let Tangram Terminal tell, when you close a terminal, whether a command is still running. Off: PowerShell starts about 50 ms faster. |
| **Paste protection (confirm multi-line paste)** | `terminal.paste_protection` | on | Asks before text with line breaks or control characters is pasted. |

Details: [Terminals](terminals.md).

## Shells

| Setting | Key | Default | What it does |
|---|---|---|---|
| **Default shell** | `shell.default` | `powershell` (Windows), `login` (Linux) | The ID of the shell profile that new terminals use when you do not choose one. |

The section also lists all shell profiles. You can customize built-in profiles, create profiles, and make one the
default. This is described in [Terminals](terminals.md#shell-profiles). Profiles are stored as `[[shell.profiles]]` in
`settings.toml` with the fields `id`, `name`, `program`, `args`, `cwd`, `env`, and, on Windows, `admin`.

## Connections

This section creates, edits, and deletes your own SSH and RDP connections (WSL distributions have no form; their tags
are set in `connections.toml`). Your own entries are stored in `connections.toml`; entries from `~/.ssh/config` are only
read. It is described in [Connections](connections.md). Above the list are two settings:

| Setting | Key | Default | What it does |
|---|---|---|---|
| **Show PuTTY and SuperPuTTY sessions** | `window.putty_sessions` | on | Lists the sessions saved in PuTTY and SuperPuTTY with the chip **PuTTY** or **SuperPuTTY**, so you can connect to them directly. They are only read; passwords are never taken over. Off: they are not read. See [Connections](connections.md#sessions-from-putty-and-superputty). |
| **SuperPuTTY folder** | `window.superputty_folder` | empty | The folder with SuperPuTTY's `Sessions.XML` (or the file itself). Empty: the folder from SuperPuTTY's own settings, otherwise `Documents\SuperPuTTY`; such a folder is skipped if it is on another computer. A folder you enter here is read even on a network share. |

Below the two settings, **Connection files** lists the linked connection files of a team, one card for each file:

![The list Connection files in the Settings tab with the cards Team Ops (5 connections, Allow changes on) and Vendor (1 connection, 2 skipped), each with Name, Path, Browse …, Allow changes, Move up, Move down, and Unlink …, and below them the button Link connection file …](images/settings-connection-files.png)

| Field or button | What it is for |
|---|---|
| **Name** | The name of the block in the connection lists |
| **Path**, **Browse …** | Where the file is |
| **Allow changes** | Lets Tangram Terminal change the file: **Edit** and **Delete** then act on the file for everyone who uses it, and your own connections can be copied into it. Off by default. |
| **Move up**, **Move down** | The order of the blocks in the lists |
| **Unlink …** | Removes the file from the list after a confirmation; the file itself stays unchanged |
| **Link connection file …** | Opens the form for linking another file |

The heading of a card shows the number of connections and, where needed, the chips of the connection list: the state of
the file (for example **not found**), **n skipped** with the reasons in its tooltip, and **write-protected** when
**Allow changes** is on but you may not write to the file; a line below the switch then gives the reason. The list is
stored in `connection-files.toml`. See [Connection files for a team](connections.md#connection-files-for-a-team).

## Window

| Setting | Key | Default | What it does |
|---|---|---|---|
| **Language** | `window.language` | Automatic | **Automatic (system language)** follows the display language of Windows, or the language of your session on Linux (German becomes German, anything else becomes English). Or choose **Deutsch** or **English**. Takes effect at once in all windows. |
| **Zoom** | `window.zoom` | 1.0 | Global zoom factor of the content (0.5 to 3.0). See [Zoom](blocks-tabs-windows.md#zoom). |
| **Window width** | `window.width` | 1100 | Width of the window at start, in pixels at 100% scaling (400 to 10,000). At 150% scaling, the window becomes 1.5 times as wide. A window never starts larger than the monitor. |
| **Window height** | `window.height` | 700 | Height of the window at start, in pixels at 100% scaling (300 to 10,000). |
| **Ask before closing a terminal** | `window.confirm_close_terminal` | When a program is running | **Never**, **When a program is running**, or **Always**. See [Terminals](terminals.md#closing-a-terminal). |
| **Restore session** | `window.restore_session` | on | At start, restores the windows, tabs, blocks, and the text of the terminals. Takes effect at the next start. The state is always saved. See [Blocks, tabs, and windows](blocks-tabs-windows.md#restore-the-session). |
| **Connect at startup** | `window.connect_on_start` | on | At start, restored SSH and RDP blocks connect by themselves, with exactly one attempt and without asking. A connection that needs input (a password or an unknown certificate) waits for a click or `Enter`. Off: nothing connects before you click or press `Enter`. Takes effect at the next start. |
| **Start while Tangram Terminal is running** | `window.second_start` | Bring the running window to the front | What happens when you start the program again while it runs: **Bring the running window to the front**, **New window of the running instance**, or **Second instance (read-only)**, which starts a separate program that saves nothing. See [Getting started](getting-started.md). |
| **Always open new blocks in tabs** | `window.new_blocks_in_tabs` | on | New blocks open in the tab of their connection. Off: they open next to the active block. See [Blocks, tabs, and windows](blocks-tabs-windows.md#always-open-new-blocks-in-tabs). |
| **Always edit and view in a new block** | `window.files_in_new_block` | on | Opening, editing, and **Open as log** in a Directory block show the file as a tab in the file block of the connection instead of in the Directory block itself. See [Editor and viewers](editor-and-viewers.md). |
| **Wrap lines by default** | `window.wrap_by_default` | on | Files you open from now on start with line wrapping in the editor and text views. You can switch wrapping per file; that choice takes precedence. |
| **Flat connection list** | `window.connections_flat` | off | The **Manage** list of the Connections block shows every connection once, with its tags as chips (on), or groups the connections by tag (off). The switch above the list changes this setting. See [Connections](connections.md). |
| **Transparency** | `window.transparent` | off | Allows translucent windows. Takes effect after a restart. Windows only. |
| **Background opacity** | `window.background_opacity` | 100 | Opacity of the window and terminal background in percent (0 to 100). Windows only. |
| **Blur** | `window.background_blur` | off | Shows the desktop behind the window blurred (Windows 11 version 22H2 or later). Only has an effect with an opacity below 100% and only in the active window. |
| **Size of the magnified block** | `window.magnified_block_size` | 0.95 | The share of the block area that a magnified block takes (0.5 to 1.0). |
| **Blur behind the magnified block** | `window.magnified_block_blur` | 10 | Strength of the blur of the other blocks, in pixels (0 to 40). |
| **Opacity of the magnified block** | `window.magnified_block_opacity` | 0.6 | Opacity of the background of a magnified terminal (0.0 to 1.0). |
| **Docking strip of a block** | `window.dock_edge_percent` | 20 | Width of the strip along each side of a block where a dragged block docks, in percent (10 to 40). |

Transparency, opacity, and blur are described in [Appearance](appearance.md#transparency-and-blur). Under Remote
Desktop, leave transparency off; it is the most economical choice. The app theme and the accent color are not in this
section; its first line has a button **Go to “App theme”**.

## App theme and color schemes

The section **App theme** starts with two settings:

| Setting | Key | Default | What it does |
|---|---|---|---|
| **App theme** | `window.app_theme` | Tangram Dark | The colors of the interface; see [Appearance](appearance.md#app-themes). |
| **Accent color** | `window.accent_color` | empty | Overrides the accent color of the app theme (focus frame, active tab, selection, switches, and highlights). Empty: the accent color of the theme. |

Below them, and in the section **Color schemes**, are the built-in and your own themes and schemes, with buttons to
use, view, copy, rename, and delete them, and to edit the colors. A note with the button **Go to “Color schemes”**
reminds you that terminals have their own colors. Both sections are described in [Appearance](appearance.md).

## Keyboard shortcuts

This section lists every action with its keys. You can record new keys, remove keys, reset an action or all actions, and
decide per action whether RDP blocks receive the keys. It is described in
[Keyboard shortcuts](keyboard-shortcuts.md#change-a-shortcut).

## Sidebar

| Setting | Key | Default | What it does |
|---|---|---|---|
| **Show sidebar** | `sidebar.visible` | on | Shows the sidebar with the widgets. `Ctrl+Shift+B` toggles it. |
| **Side of the sidebar** | `sidebar.side` | Right | **Right** or **Left**. |
| **Show labels** | `sidebar.labels` | on | Shows icon and label. Off: only the icon. |

The section also has the editor for the widgets; see [Appearance](appearance.md#sidebar-widgets).

## System

These settings control the disk list of the System block; see [System and processes](system.md).

| Setting | Key | Default | What it does |
|---|---|---|---|
| **Show network file systems** | `system.show_network_fs` | on | Shows network drives and network file systems (NFS, SMB, sshfs, and others) in the disk list. |
| **Hide disks** | `system.disk_hide` | empty | Mount points to leave out. Patterns separated by semicolons; `*` stands for any text and `?` for one character, for example `/var/lib/docker/*;/snap/*`. |
| **Disk warning level (%)** | `system.disk_warn` | 80 | From this fill level on, the bar of a disk turns yellow (1 to 100). |
| **Disk error level (%)** | `system.disk_crit` | 90 | From this fill level on, the bar turns red (1 to 100). |

On Linux, this section also has buttons to create, update, and remove the menu entry of Tangram Terminal; see
[Getting started](getting-started.md).

## Secrets

Here you see and delete the passwords and passphrases that Tangram Terminal has stored for you: named secrets that you
created and the passwords you chose to remember when connecting. Values are never shown. See
[Secrets and remembered passwords](connections.md#secrets-and-remembered-passwords).

## Log view

Which files open as a log, the log levels (built-in and your own), and the highlighting rules for the log view. See
[Editor and viewers](editor-and-viewers.md#settings-for-the-log-view). This section writes `logview.toml`.

## Settings you can only set in the file

Almost everything has a field in the Settings tab: every key of `settings.toml`, including the tables `[keybindings]`
and `[rdp_shortcuts]` (see the **Keyboard shortcuts** section), shell profiles, connections, sidebar widgets, color
schemes, and the log view. Two things exist only in a file:

- `ignore_ssh_config = true` in an `[[ssh]]` entry of `connections.toml` makes that connection ignore `~/.ssh/config`
  completely. See [SSH](ssh.md) and [The file `connections.toml`](connections.md#the-file-connectionstoml).
- The tags of a WSL distribution and where its new blocks open (`[[wsl]]` entries of `connections.toml`), because WSL
  distributions have no form. See [WSL](wsl.md#tags-and-where-blocks-open).

## See also

- [Getting started](getting-started.md) for the folders and portable mode
- [Appearance](appearance.md)
- [Keyboard shortcuts](keyboard-shortcuts.md)
- [Terminals](terminals.md)
