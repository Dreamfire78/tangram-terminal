# Blocks and tabs

A window holds **tabs**, a tab holds **blocks**. A block is one tile: a terminal, a directory, the system overview,
the process list, a file editor or viewer, an RDP session or the connections list. Blocks fill the tab without gaps;
you decide how the space is shared.

## Opening blocks

- **New tab**: `Alt+T`, the **+** button of the tab bar or the app menu (☰). The tab starts empty; `Alt+N` opens a block in it.
- **New block** (a terminal in the same folder as the active one): `Alt+N`.
- **Split** the active block: `Alt+D` (new block on the right), `Alt+Shift+D` (new block below), or the split
  buttons in the block header. `Ctrl+Shift+S` followed by an arrow key splits in that direction.
- **Choose a connection or shell** for the active block: `Alt+G` opens a picker with local shells, WSL
  distributions (Windows) and SSH and RDP connections. Typing filters the list; `user@host:port` or `rdp://host` connects to
  a new target.
- **Directory**, **System**, **Processes** and **Connections** blocks are in the app menu under *Open*. The same
  views also exist as widgets in the sidebar (`Ctrl+Shift+B` shows or hides it).

## Arranging blocks

- **Resize** by dragging the border between two blocks.
- **Move** a block by dragging its header onto another block. A strip along each side of the target docks the block
  there; the middle swaps the two blocks. The width of the strip is a setting.
- **Magnify** a block (`Alt+M` or the header button) to let it fill the whole tab; the same key restores the layout.
- **Focus** another block from the keyboard: `Ctrl+Shift+Arrow` (or `H`, `J`, `K`, `L`), or `Ctrl+Shift+1` to
  `Ctrl+Shift+9` by number.
- **Arrange blocks automatically** (app menu or the context menu of a tab): small blocks such as system, directory and
  processes go to a side column or a bottom row depending on the window shape, the others fill an even grid.
- **Close** a block with `Alt+W`, a tab with `Alt+Shift+W`.

The layout of all windows, tabs and blocks is restored at the next start. Quitting from the app menu keeps all windows;
closing windows one by one keeps only the last one.

## Saving workspaces and tabs

The app menu (☰) has **Save workspace as …** and **Save tab as …**. A workspace holds all tabs of the active window
with their blocks (undocked blocks of that window included); a saved tab holds the blocks shown in that tab. Both keep
connections and working folders, but not the content of terminals. Loading a workspace opens it in a new window;
loading a tab adds it to the active window. *Manage workspaces and tabs …* renames, overwrites and deletes saved
entries. Remote blocks of a loaded workspace or tab connect when you click them.

## Undock and dock

The header button **Undock** turns a block into a window of its own (the block keeps running). **Dock** puts it back
into a tab. You can also drag a block out of the window to undock it, or onto another window to dock it there.
Under Wayland the desktop does not tell programs where windows are, so an undocked window is moved by dragging its
block header, it has no tab bar, and it is docked again with the **Dock** button; a tab dropped outside all windows
opens a new window. If you close the last main window while detached windows are open, the program offers to keep them open.

## Tabs

Rename a tab with `F2` or by double-clicking it; the context menu of a tab sets a color or an icon. `Alt+1` to `Alt+9` jump to a tab,
`Ctrl+Alt+Left` and `Ctrl+Alt+Right` switch between neighbors. Drag a tab to reorder it.

## Typing into several terminals

**Multiexec** (app menu, or bind a key under *Keyboard shortcuts*) sends every key you type to all terminals of the
active tab at once. Turn it off the same way.

## Terminal blocks

Terminals use ConPTY on Windows and a Unix pseudo-terminal on Linux. Scrollback, search (`Alt+F`), selection and clipboard, Unicode and box-drawing
characters are supported. `Ctrl+Shift+C` copies and `Ctrl+Shift+V` (or `Ctrl+V`) pastes; multi-line pastes are
confirmed first. Shells, fonts, color schemes and key bindings are configured in the [settings](settings.md).

## Shells as administrator (Windows)

A local shell can run with administrator rights; Tangram Terminal itself keeps running without them. There are three
ways to start one:

- In the **New block** list, every local shell has an entry "… as administrator".
- In the settings, a shell profile has the option **Always as administrator**; every block that uses the profile then
  starts elevated.
- The menu of a terminal block has **New terminal here as administrator** (a new elevated terminal in the same
  folder).

Windows asks for confirmation (UAC) at every start. Blocks that run as administrator show a red **Administrator**
chip. After a restart of the program such a block does not ask at once: it shows "Admin rights needed" and starts
only when you click it or press Enter, and Windows asks again. The same happens after you decline the prompt. On
Linux this feature does not exist; use `sudo` or `su` in the shell.

## Other blocks

- **Directory**: sorting, history, create, rename and delete, folders with progress and conflict handling for
  copy, upload and download. Works on this machine and, with the helper, on SSH servers.
- **System**: CPU, memory, network and disk charts. **Processes**: process list with the option to end a process.
- **Editor**: syntax highlighting, search and replace, warning for unsaved changes. Markdown preview, image view,
  CSV table view and a log view that follows a file. Text files in UTF-8, UTF-16, Windows-1252, ISO-8859-1 and
  ISO-8859-15 are saved in their own encoding; a text file that is neither UTF-8 nor UTF-16 opens as Windows-1252, and
  *Reopen with encoding …* in the status bar picks another one. A file that looks binary can be opened read-only
  with **Open anyway**; after *Allow editing* unchanged bytes are kept exactly. The mouse back button returns to the
  folder.
- **Connections**: overview and management of SSH, WSL and RDP connections, sorted into groups (see [SSH](ssh.md)
  and [RDP](rdp.md)).
