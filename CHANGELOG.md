# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). While the major version is 0, the configuration format
and the command line may still change; such changes are listed here.

## [Unreleased]

## [0.5.0] - 2026-12-27

### Added
- Connection picker and connections list: a "+N" chip shows how many tags do not fit into a row.

- Durable sessions that keep running without a block are shown: a notice when connecting, a chip in the status bar,
  and a question every time the program is quit (keep running, end all, cancel).
- The Connections block shows the durable sessions last seen on hosts that are not connected, with "Connect and
  show". Sessions whose time limit has passed are shown as expired; the question when quitting names them as
  probably ended.

- The System block shows the uptime of the machine as a chip in its header, with the start time in the tooltip.

- `tt sudo` and `tt su` in durable sessions: the shell switches to the other user, and `tt` commands from that
  shell (views, editor, streams) run as that user. A chip shows the user, the password remembered for "Run as" is
  entered once per switch, and notice, status bar and the question when quitting name sessions with such a shell.

- Removing the helper also ends the shells started with `tt sudo` and `tt su` and reports what could not be removed.

### Changed

- New blocks open in the tab of their connection by default (`window.new_blocks_in_tabs` is on). A value set
  explicitly in the settings stays as it is.
- Orphaned durable sessions never end by default. A time limit per connection can still be selected.

### Fixed
- A connection with only "Run as" views and no terminal now shows the notice, the count and the question about durable
  sessions as well.
- Session lists show the title of a `tt sudo` / `tt su` shell instead of "tt"; the questions for "Disconnect" say that
  durable sessions keep running.

- The help of `tt` says that SSH hosts have `tt` only in durable sessions.
- After a restart or a reconnect, a durable session no longer gets the answers to old terminal queries typed into
  its shell (seen as fragments like `rgb:cccc/...` in the input line, for example after `tmux`).
- After "End all and remove", the program no longer lists sessions of that host, and a block that was not yet
  connected starts a new shell instead of reconnecting endlessly.
- The Markdown preview no longer turns empty when a fallback font is loaded.
- The connection picker takes the keyboard focus also when a search field or the file editor had it.

- Removing the helper program from a remote host no longer leaves a session daemon behind that keeps running from
  a deleted file and creates its folder again. Removal now ends every process of the program that belongs to the
  user on that host, including helpers started as another user, and deletes the program's temporary folders.

## [0.4.5] - 2026-12-20

### Added

- Copying own connections into a connection file: "remove own afterwards" moves them. They are removed only after the
  file was written; your user name, key and remembered password stay with you as overrides.
- Durable sessions that are still running are resumed when you connect: one free session at once, several through a
  list with "Resume", "New session", "Open all" and "End session".

### Changed

- Scrollbars in the connection lists, the picker, the Markdown preview and the table view now have the same thumb size as in the directory view.
- The menus, sign-in and other form dialogs and the disk list of the System block use the same scrollbar as the directory view; the menu's scrollbar no longer has a visible track or lights up under the pointer, and the disk list's scrollbar grows with the block's zoom.
- The question before a terminal starts in a network folder grows with the global zoom, like the same question in a directory block.
- A directory block that shows a network path asks before it opens the path again after a restart; nothing touches the path before the answer. A network path typed into the block still opens at once.
- After a restart, file, log and file-tab blocks with a network path ask first as well, like directory blocks (one question per network path of the block); nothing touches the path before the answer, and a log block no longer retries. The question names the saved state as the origin of the path.
- "Cancel" on the network question of a restored file block that also has local tabs removes only the tabs of that network path; the block stays open with the other tabs. A block with network tabs only closes as before.
- A network question left unanswered when the program ends keeps the path: the block asks again at the next start instead of showing the home folder.
- Settings: the language choice "Automatic (system language)" follows the display language of the system and no longer names Windows.
- Editing a connection of a connection file starts with "only for me"; "for everyone" is chosen in the same form.
- Connection forms: Esc asks before discarding changes; an unchanged form closes at once.
- After copying into a connection file the copy is selected in the list.
- Connections block: the buttons below "Manage" keep their order and place for every selection; buttons that do not
  apply are disabled instead of hidden. "Connect" comes first and is highlighted, and buttons that do not fit move into a
  "⋯" menu. "Edit" and "Only for me ..." are one entry now; switching "Applies to" in the form keeps what was typed.
- Settings: the navigation no longer flickers between icons and names at the threshold width and scrolls in low
  windows.
- `tt /?` shows the help everywhere, also in SSH sessions.
- Settings, state and saved files are written to disk completely before they replace the old file.
- `tt` behaves the same locally and in SSH sessions: `/?` after a subcommand shows the short usage (in an SSH session `tt view /?` used to open a file named `/?`), error messages name the command as typed, and an unknown command shows the short usage with a pointer to `tt help` instead of the full help.
- Windows: pressing a block header or a tab in a window that is in the background no longer brings that window to the front at once, so a block or tab can be dragged onto a window that overlaps it; a click brings the window to the front when the button is released.
- The hint in the list of running durable sessions says that they run on the remote host.
- Manage: in the search field, `Ctrl+A` marks the search text first; a second `Ctrl+A` selects the connections found. `Del` in the search field only edits the text and no longer asks to delete connections.

### Fixed

- The scrollbar of sign-in and other form dialogs can be dragged with the mouse.
- Context menus (tabs, connections, sidebar, text fields) scroll instead of being cut off in a low window.
- The question about a different helper version no longer overlaps its buttons in a small block.
- The bar over a block you disconnected no longer says “Disconnected” twice.
- Connection picker (Alt+G): with long names the details (user@host · source) no longer cover the name; they are shortened with "…" or left out, and tag chips stay visible as long as there is room.
- The read-only notice of an editor block wraps in a narrow block instead of being cut off.
- A saved tab or workspace remembers the durable session of each block. Loading it attaches every block to its
  session again; before, new sessions were started and the old ones kept running unseen.
- Colours with a sign inside, such as `#+1+2+3`, are refused instead of being read as `#010203`.
- A failing background job of a system block no longer stops all later jobs of that block.
- Closing a block now also drops a few entries that were kept for it until the program ended.

### Security

- Temporary files written next to settings, state and saved files have unpredictable names.
- On Windows, a file keeps its access rights when Tangram Terminal saves it or replaces it in a transfer.
- On Linux, the program's own files are readable only by the user (0600, new folders 0700); a new `known_hosts` file is created with 0600.
- Downloads: a file or folder name from the server that is not a valid name on this computer (with `\` or `:`, a
  device name such as `CON`, `..`) is skipped and reported. Before, such a name could place a file outside the chosen
  folder. Folders nested deeper than 256 levels end with an error.
- RDP: a server that announces a desktop larger than 8192 pixels per side only loses its connection; before, the
  whole program could be terminated.
- RDP with standard RDP encryption: unencrypted data from the server is refused after the key exchange.
- Windows: program libraries are loaded only from the program folder and the system folder, never from the current
  folder or `PATH`.
- SSH: a key file that comes from a linked connection file or an import and is not on this computer (network
  share, mapped drive) is opened only after a question that shows the path. The answer "Open" is remembered for
  that path.
- RDP: the local clipboard is offered only to the session whose block has the keyboard focus, no longer to every
  connected server. A block that gets the focus is offered the current text.
- Remote helper: a connection may hold at most 1024 unfinished messages; another user of the server can no longer
  block helper updates with a similarly named socket.
- SSH: host names that would mean a list or a pattern in `known_hosts` are not stored.
- A shell program is looked up only in the absolute folders of `PATH` and in the system folder, never in the
  current folder. Paths that depend on the current drive (`\x.exe`, `C:x.exe`) are no longer started.
- RDP: only the session whose block has the keyboard focus can set the local clipboard; text copied in a session
  without the focus is neither fetched nor taken over later.
- Pasting a text with deeply nested bracketed-paste markers no longer takes quadratic time.

### Removed

- The names the built-in app designs had before the program was renamed are no longer recognised; a file that
  still uses one is treated like any unknown design name.
- The development variable `TANGRAM_SPIKE_TIMING` (start-time log in the temp folder).

## [0.4.4] - 2026-12-18

### Added

- Connection files for teams: several external files in the format of `connections.toml` (network drive, synchronized or
  Git folder) can be linked, each with a name of its own. Their connections appear in blocks of their own that can be
  folded, changes to a file are taken over by themselves, and a drive that does not answer never blocks the program. Own
  overrides (user, key, color scheme ...) stay in your `connections.toml`. Passwords are never taken from such a file,
  and a remembered password is only used for the target it was saved for.
- With "Allow changes" on, connections of a linked file can be added, edited and deleted for everyone, also several at
  once; a change a colleague made meanwhile is never overwritten. Own connections can be copied into a connection file, also
  into a new one.
- Connections block: several connections can be selected in "Manage" (Ctrl+click, Shift+click, `Ctrl+A`, Ctrl+click on a
  tag) and edited or deleted together. In the shared form every field stays unchanged until it is switched to "overwrite
  for all"; tags can be added, removed or replaced.

### Changed

- Settings: a keyboard shortcut found by the search can be changed right in the search results; before, there was only a
  link to the section.
- Connection forms: shorter hints; editing several connections for everyone no longer offers stored passwords; tag
  suggestions are ordered by use; copying into a connection file lists what is copied and has "Browse ..." for a new
  file; placeholders in the light theme are easier to read.
- Settings: the card of a connection file shows write protection and skipped entries, like the connection list.
- Connection list: the header of a connection file shows whether it may be changed, is read-only or write-protected,
  and how many entries were skipped; actions that would fail on a write-protected file are not offered. Imported
  connections are selected after the import; Alt+G shows the target of SSH connections.

### Fixed

- After a wrong password the sign-in prompt says that the attempt was refused.
- Settings: the search ranks matches in titles first, "Reset" keeps its place in narrow windows, the footer names the
  files of the section, and prompts mark the button that Enter triggers.
- `tt view -- command`: closing the view at the moment the command ended could return the command's exit code instead
  of 1 (Linux).
- SSH sign-in: encrypted key files in the PKCS#8 format (`BEGIN ENCRYPTED PRIVATE KEY`) ask for the passphrase; before,
  they were skipped silently. Key files that cannot be used are named with the reason when the sign-in fails.
- Import preview: the list can be scrolled with the mouse wheel and stays there; before, it jumped back to the selected
  line, so only the first entries could be seen. A scroll bar shows that there are more entries.
- Import preview and choice of the import source: in a low block the whole content scrolls, so that every entry and every
  button can be reached; before, the list was missing there.

## [0.4.3] - 2026-12-17

### Added

- Sessions of PuTTY and SuperPuTTY appear as a source of their own in the Connections block and in "Shell or connection".
  They can be opened directly, taken over as your own connection or imported together; passwords are never read. Setting
  `window.putty_sessions`, on by default; `window.superputty_folder` names another folder of SuperPuTTY.
- SSH: private keys in PuTTY format (`.ppk`, versions 2 and 3) can be used directly, also with a passphrase.
- A block can be moved into a new tab: drag it onto the "+" in the tab bar, or use "Move to new tab" in the block menu.
- Text in the single-line fields (log filter, editor search, path, rename) can be selected with the mouse: drag,
  double-click for a word, triple-click for everything, Shift+click to extend.
- Connections block: "Import …" takes over SSH and RDP sessions from MobaXterm (`.mxtsessions` or `MobaXterm.ini`). A
  preview shows what is new, already present or not supported; passwords are never read.
- Log view: levels of your own with a name, a color and the words that identify them. They get a button in the filter
  bar and can be chosen in every highlighting rule; all levels can be reordered. Buttons that do not fit are in a "+N"
  menu.
- Log view: the input fields of the filter bar fold away while filter and search keep working; the remaining row says
  what is active. `Ctrl+F` shows the fields again.
- Setting **Connect at startup** (`window.connect_on_start`, on by default): whether SSH and RDP blocks of the last
  session connect by themselves at program start.
- An empty tab offers start actions with their shortcuts: new terminal, shell or connection, connections, directory,
  settings.
- Connections block: the context menu of a row starts with connect, connect in a new tab, edit, duplicate and delete;
  the list can be switched between "Grouped by tags" and "Flat list" (setting `window.connections_flat`).

### Changed

- The first start and every new window show an empty tab with the start actions instead of opening a terminal.
- Log view: the level buttons show only color and count when the block is narrow.
- RDP blocks connect by themselves at program start, like SSH, without asking. Without a stored password or with an
  unknown or changed certificate, they wait and say why.
- Host key and certificate questions ignore `Enter` and `Space` until they have been visible for a moment and you have
  stopped typing.
- Selected text in the editor has one readable color; symbols in the accent color and secondary text on selected rows
  have enough contrast.
- The ☰ menu starts with the blocks to open, now also "Terminal" and "Shell or connection …"; zoom, full screen,
  sidebar and arranging moved to "View", the settings file and the configuration folder to "Configuration".
- New blocks always open next to the active block, or below it when it is taller than wide. Before, some ways of
  opening a block took the largest one.
- Dragging a block shows one target at a time, and the edge of the tab is labeled.
- Connections block: "Manage" is the first tab and selected when the block opens; after saving, the connection is
  selected and scrolled into view; the source chip never covers the name.
- Settings: the app theme and the accent color are only in the section "App theme", and the footer names the file a
  section is saved in.
- The block menu offers the block commands with their shortcuts: split, magnify, undock, find, clear and close. In an
  SSH connection the entries for directory, system and processes name the host. Shortcuts in menus use the key names of
  the interface language.
- SSH and RDP connection form: fields grouped into "Connection", "Sign-in" and a collapsible "Advanced"; an empty name
  takes the host, Enter saves from every field, and the key file can be chosen in a file dialog.
- Narrow blocks: the split, undock and magnify buttons move into a "⋯" button first, then chips into "+N"; the title is
  shortened last, and the location stays visible as a colored symbol. Header buttons are easier to hit.
- New Processes blocks are sorted by CPU load, highest first, and keep CPU and memory visible when narrow. A memory
  value Windows does not let the program read shows "–" instead of "0 B".
- System block: small cards keep their title, the scale value is smaller and labeled, and the disk sorting is a button.
- Files block: file tabs that do not fit are in a "▾" list, and long names are shortened. In the editor the current
  search match is orange and the others are yellow, so the text stays readable.
- A changed zoom shows as a chip in the block header; a click on it, or on the zoom in the status bar, goes back to
  100 %.
- The first window fits the monitor, the sidebar is as wide as its labels, and the labels can be switched on and off in
  its context menu.
- "Shell or connection": a typed host name that matches nothing can be connected directly, the default shell is marked,
  the profile IDs are gone, and a footer names the keys.
- Text in the accent color and dimmed text are easier to read in both app themes, with every accent color. The new
  color "Accent as text color" can be set in an app theme.
- The mouse wheel only moves what lies on top: with a dialog, picker or menu open the blocks behind it stay still. The
  About dialog keeps its width while scrolling. The location symbol of a terminal names the connection or distribution.
- RDP full screen of an undocked block uses the monitor of its window and leaves the main window usable; switching to
  another window does not end it, docking the block or a change of the screens does.
- Questions name their keys in one common form. The host key dialog shows the fingerprint in a line of its own that can
  be selected and copied, stays inside its block and scrolls there; after a wrong password the reason is directly above
  the field.
- Durable blocks no longer try again by themselves when the host key is revoked or not trusted; they name the reason
  and wait for Enter. Automatic attempts never open a question, also after an earlier Enter.
- Deleting a saved password reports an error when Windows keeps the entry; before, it was reported as deleted.
- Without a GPU (software rendering, for example inside a remote desktop session) drawing a frame takes less than half
  the time, so typing and scrolling respond faster.
- Without a GPU (software rendering, for example inside a remote desktop session) a mouse wheel notch now moves
  editors, settings and lists in one step instead of several slowly drawn ones, and a typed character shows up in the
  terminal sooner. With a GPU nothing changes.

### Fixed

- The large block numbers no longer appear while Ctrl+Shift is held when the shortcuts for them are removed; they follow
  the keys that are assigned.
- Log view: the filter fields no longer overlap in narrow blocks.
- Menus of tabs and the sidebar: entries that work no longer look disabled, and the "Color" submenu shows all entries.
- App theme editor: the color fields line up, also next to long names.
- "Shell or connection" names the source of a connection like the Connections block ("connections.toml").

## [0.4.2] - 2026-12-14

### Added

- RDP: full screen. Ctrl+Alt+Pause (action `block:rdp-fullscreen`) or "Full screen" in the block menu lets a
  connected RDP block fill the monitor of its window without tabs, header and status bar; the session takes the size
  of the monitor. A narrow bar that appears at the top edge under the mouse, the shortcut or F11 lead back.
- Connections block: every SSH connection has a menu to show the durable sessions that still run on the server, to
  end all of them, and to remove the helper. Only the chosen server is asked; a connection opened just for that is
  closed again, and nothing is installed without asking.
- The context menu of a window tab has "Rename" and "Close".
- SSH connections of your own: the field "Shell" now works. Its command runs after signing in instead of the login
  shell, in normal and in durable sessions (in a durable session without the `tt` command).
- SSH connections of your own may name a `Host` alias from `~/.ssh/config` in the field "Host"; it is resolved the
  way `ssh` does it, and the values of your own connection win.

### Changed

- The English interface says "computer" and "remote host" instead of "machine" ("This computer", "System of this
  computer").
- "Remove helper" only removes the helper while no durable session runs on the server (it offers "End all and
  remove" otherwise) and no longer opens a terminal block.
- SSH dialogs and messages show the name of the connection and the host behind it when they differ, for example
  "web1 (10.0.0.5)".

- Wording made consistent in both languages: American spelling and serial commas in English, one way of writing
  ellipses in menus ("Download …"), percentages as "120%" (German "120 %"), "ssh/config" for hosts from the SSH
  configuration, "Directory block" and "log view" in `tt help`.
- Directory block on Linux and on remote Linux hosts: the delete entries and questions say "Move to trash" instead
  of "Recycle Bin".

### Fixed

- Editor: the close button of the find bar and of the "Go to line" bar showed an empty box instead of a cross; the
  switches "Aa", ".*" and "Replace" looked disabled while switched off.
- Symbols in buttons and labels (arrows, triangles, the block-menu symbol, the warning sign) no longer turn into empty
  boxes when another terminal font than the bundled one is chosen.
- Full screen (F11 and RDP full screen) covers the top pixel row of the monitor too; a thin dark line stayed there
  when the window was not maximized before.
- Connections block: in a narrow block the state of an open connection no longer covers its name.
- Context menus (window tab, SSH connection, encoding and line ending in the editor) follow the chosen design; with
  Windows in light mode they were drawn light in a dark design.
- Esc closes the About dialog at the first press, and it cancels a form or dialog at once when a text field has the
  focus (SSH form, "Switch user", password and host key dialogs, the search bar); before, the first Esc only left
  the field. While a selection list of a field is open, Esc closes only the list.
- Settings › Sidebar: opening the widget editor scrolls to the form.
- Editor: in a narrow block the search bar wraps instead of covering the number of matches.
- The description of Alt+G said the choice restarts the block; it opens a new block next to the active one.
- The conflict question of a file transfer showed the file name in doubled quotation marks.
- The button that clears the search in the settings showed an empty box instead of a symbol.
- The hint after a terminal ended named the block menu with the wrong symbol.

- SSH: when the host key of a server has changed, connecting by hand shows the "Host key changed" dialog again
  (it was missing for blocks with a durable session, the default for new SSH blocks). A durable block no longer
  retries by itself every few seconds in that case; it waits until you press Enter.

## [0.4.1] - 2026-12-13

### Added

- Setting `window.wrap_by_default` ("Wrap lines by default", on): files opened from now on start with line wrapping
  in the editor and the log and stream views. A choice made for a file, also "off", is remembered and wins.
- `tt mon` is a short form of `tt monitor`; `tt help` names both short forms (`tt mon`, `tt ps`).
- The tabs of a file block can be reordered by dragging them along its tab bar; the order is restored after a
  restart.

### Changed

- Updated the SSH and RDP libraries (russh 0.66, IronRDP, rustls); offered algorithms are unchanged. An SSH server
  that presents a user certificate instead of a host key is now rejected.
- Updated the user interface library (egui 0.38) and adopted its new defaults: slightly more vertical space
  between controls (settings page, dialogs) and a darker background for code in documentation views.
- Updated further libraries (toml 1, sysinfo 0.40, notify 9, resvg 0.51, windows 0.101) without visible changes.

## [0.4.0] - 2026-12-11

### Added

- Several tabs can be selected with Ctrl+click. The tab menu can distribute the blocks of the selected tabs onto one
  tab per connection (local blocks and the connections block go to "Local") or merge the selected tabs into one;
  emptied tabs close and the blocks are arranged automatically. Both are also bindable actions.
- The connections block has a button that distributes all blocks of its window onto one tab per connection and docks
  detached blocks back in.
- New setting "Always open new blocks in tabs" and a per-connection option (SSH, RDP, WSL): new blocks open in the tab
  that already holds their connection (asking if there are several) or in a new tab named after it; splitting still
  splits.
- File blocks hold several files as tabs (editor, Markdown, table, image, log). A tab can be dragged or moved via its
  menu into a block of its own or into another file block of the same connection; unsaved changes and undo stay.
- "Edit in new block" in the directory menu, and `tt edit`/`tt view`, put files as tabs into the most recently used
  file block of the same connection, or open a new file block.
- `tt monitor` opens the System block, `tt procs` / `tt ps` the Processes block (in a remote shell: of that host).
  `tt edit <file>` of a file that does not exist yet opens an empty editor; the file is created when you save.
- The tab context menu has "Save tab as …" for the right-clicked tab.
- A whole file block can be docked into another file block of the same connection as tabs (drag onto its centre or
  "Add as tab to" in the block menu); files dragged from a directory block open as tabs there.
- In a file block with several tabs, Alt+W closes the active tab; the block closes with its last tab.
- New setting "Always edit and view in a new block" (on by default): Open, Edit and "Open as log" in a directory
  block put the file as a tab into the file block of the connection; "Open in the same block" is the counterpart in
  the context menu. Turned off, the directory menu offers "View in new block" and "Edit in new block".
- The output of `command | tt view` and `tt view -- command` opens as a tab of the file block of the connection
  instead of a block of its own; closing a tab whose command runs asks first.
- The disk I/O chart of the system block (and the network chart with more than one interface) can show the total,
  one device or all devices at once; the list shows each device's current value, the legend appears on hover.
- File views can reload automatically when the file changes ("Reload automatically" in the bar; a small icon or
  the block menu turns it off). Unsaved changes are never discarded.

### Changed

- Connections carry tags instead of groups: the Manage list has one foldable section per tag with "Open all", and
  `#tag` filters the list and the connection picker (Alt+G), which offers "Open all n matches". Existing groups are
  no longer shown but stay in `connections.toml`.

### Fixed

- `tt view` of a Markdown file that is already open in the editor showed the editor again. The same file in another
  view now opens as a second tab; the same file in the same view is only shown.
- A click or wheel turn on a menu or popup that lies over a block no longer also focuses or reaches that block.
- A click on the block menu, app menu or connections popup no longer moves the cursor of an editor below it.
- The mouse pointer over menus and popups is an arrow, not the text cursor of the view below.
- The keys for moving between blocks (default Ctrl+Shift+arrows) also work in the editor and text fields, following
  the current key map; with the default map Ctrl+Shift+Left/Right no longer selects words there.
- While a reconnect attempt runs, the block shows "reconnecting …" instead of a countdown stuck at 1.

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
