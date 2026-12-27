# Blocks and tabs

A window holds **tabs**, a tab holds **blocks**. A block is one tile: a terminal, a directory, the system overview,
the process list, a file editor or viewer, an RDP session or the connections list. Blocks fill the tab without gaps;
you decide how the space is shared.

## Opening blocks

- **New tab**: `Alt+T`, the **+** button of the tab bar or the app menu (☰). The tab starts empty; `Alt+N` opens a block in it.
- **New block** (a terminal in the same folder as the active one): `Alt+N`.
- **Split** the active block: `Alt+D` (new block on the right), `Alt+Shift+D` (new block below), or the split
  buttons in the block header. `Ctrl+Shift+S` followed by an arrow key splits in that direction.
- **Choose a connection or shell** for a new block: `Alt+G` opens a picker with local shells, WSL
  distributions (Windows) and SSH and RDP connections. The choice always opens in a new block; it never changes an
  existing one. Typing filters the list; `user@host:port` or `rdp://host` connects to a new target.
- **Directory**, **System**, **Processes** and **Connections** blocks are in the app menu under *Open*. The same
  views also exist as widgets in the sidebar (`Ctrl+Shift+B` shows or hides it).

### Always open new blocks in tabs

**Always open new blocks in tabs** (Settings, *Window*; `window.new_blocks_in_tabs`) is on by default: a new block
does not split the active block but goes to the tab of its connection. If you prefer tiling, turn it off, and new
blocks open next to the active block. While it is on:

- a tab of the window that already shows a block of that connection (SSH connection, WSL distribution, RDP
  connection, or this computer) takes it, and the tab is arranged automatically;
- if several tabs show that connection, Tangram asks which one (`Esc` cancels and opens nothing);
- otherwise a new tab opens, named after the connection (**Local** for this computer).

The new block is focused and its tab becomes active. An empty tab you just made with `Alt+T` takes the first block
itself. This applies to widgets, `Alt+N`, the `Alt+G` picker, opening from the Connections block, "open here" and
`tangram view`. Splitting (`Alt+D`, the split buttons, dragging a block next to another) still splits, and
restored sessions, loaded tabs and workspaces are not affected.

Every connection can override the setting: the connection form (SSH, RDP, and WSL distributions) has the field
*Open new blocks* with the values *As in the settings* (default), *In a new tab* and *Next to the active block*; in
`connections.toml` it is `open_in_tab = "tab"` or `"beside"`. The file only contains the key when it differs from the
default.

## Arranging blocks

- **Resize** by dragging the border between two blocks.
- **Move** a block by dragging its header onto another block. A strip along each side of the target docks the block
  there; the middle swaps the two blocks. The width of the strip is a setting. Over another file block of the same
  connection the middle is *As tab* instead: the dragged file block's files become tabs there (see *File tabs*).
- **Magnify** a block (`Alt+M` or the header button) to let it fill the whole tab; the same key restores the layout.
- **Focus** another block from the keyboard: `Ctrl+Shift+Arrow` (or `H`, `J`, `K`, `L`), or `Ctrl+Shift+1` to
  `Ctrl+Shift+9` by number.
- **Arrange blocks automatically** (app menu or the context menu of a tab): small blocks such as system, directory and
  processes go to a side column or a bottom row depending on the window shape, the others fill an even grid.
- **Close** a block with `Alt+W`, a tab with `Alt+Shift+W`. In a file block with several file tabs `Alt+W` closes
  only the shown file tab; the block closes with its last one. The × in the header always closes the whole block.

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

`Ctrl`+click selects several tabs (the active tab always belongs to the selection; a click without `Ctrl` ends it).
The context menu of a tab then offers:

- **Distribute blocks onto tabs**: the blocks of the selected tabs (or of the clicked tab alone) move into new tabs,
  one per connection (SSH connection, WSL distribution, RDP connection), named after it. Everything local, including
  the connections block, goes into a tab named **Local**.
- **Merge tabs** (two or more selected tabs): all blocks move into the first selected tab, which keeps its name and
  color.

Tabs that become empty are closed, and the blocks of each resulting tab are arranged automatically. Nothing restarts:
shells, connections and views keep running. The button **Distribute connections onto tabs** in the connections block
does the same for all blocks of its window, including the blocks undocked from it; other windows stay as they are.
Both are also actions for your own shortcuts (`tab:distribute`, `tab:merge`).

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
  copy, upload and download. Works on this computer and, with the helper, on SSH servers.
- **System**: CPU, memory, network and disk charts. The disk I/O chart (and the network chart with more than one
  interface) can show the total, one device or all devices at once; the list shows each device's current value, the
  legend appears when the mouse is over the chart. **Processes**: process list with the option to end a process.
- **Editor**: syntax highlighting, search and replace, warning for unsaved changes. Markdown preview, image view,
  CSV table view and a log view that follows a file. Text files in UTF-8, UTF-16, Windows-1252, ISO-8859-1 and
  ISO-8859-15 are saved in their own encoding; a text file that is neither UTF-8 nor UTF-16 opens as Windows-1252, and
  *Reopen with encoding …* in the status bar picks another one. A file that looks binary can be opened read-only
  with **Open anyway**; after *Allow editing* unchanged bytes are kept exactly. The mouse back button returns to the
  folder. When a file changes on disk, a bar offers *Reload*, *Keep* and **Reload automatically**; while automatic
  reload is on, a small ⟳ icon in the corner (or the block menu) turns it off. Unsaved changes are never discarded.
- **File tabs**: a file block of its own (not a file opened inside a directory block) can hold several files, in any
  of the views above. As soon as it holds two or more, a tab bar appears above the file; a tab shows the file name
  (with ● for unsaved changes), its tooltip the full path. Click a tab to show it; its × or a middle click closes it
  (with the usual question about unsaved changes); closing the last file closes the block. Drag a tab along the tab
  bar to change the order (a mark shows where it goes). Drag a tab onto another
  file block of the same connection to make it a tab there, or onto the edge of any block, a tab edge or a tab of the
  window to put it into a block of its own; files of another connection are not accepted. The context menu of a tab
  offers *Move to its own block*, *Move to* (the other file blocks of the same connection in the window), *Close* and
  *Close others*. A whole file block joins another file block of the same connection by dragging its header onto
  the middle of that block (*As tab*) or with *Add as tab to* in its block menu: all its files become tabs there and
  the block goes away. A file open in both blocks is not doubled; unsaved changes are never lost (with unsaved
  changes on both sides both tabs stay). Files dragged out of a directory block onto a file block of the same
  connection open there as tabs in the editor (folders are left out); a file that is open there is only shown.
  Moving keeps unsaved changes, the cursor and the undo history. *Next file tab*, *Previous file tab*
  and *Close file tab* can be bound to keys in the settings. All tabs are restored after a restart.
  `tt edit` / `tt view`, `tangram view` and opening files in a directory block put a file into such a block as a tab
  if the window has one for the same connection (with several: the one you used last); a file that is open there in
  the same view is only shown (the same file in another view, for example the editor and the Markdown preview, gets a
  tab of its own). Otherwise a new file block opens, placed like any new block (see *Always open new blocks in tabs*). The output of `command | tt view` and
  `tt view -- command` also becomes a tab there (each output a tab of its own); closing such a tab while the command
  runs asks first.
- **Always edit and view in a new block** (Settings, *Window*; `window.files_in_new_block`, on by default): *Open*
  (Enter, double-click), *Edit* and *Open as log* in a directory block put the file into the file block of the
  connection as described above, and the context menu adds *Open in the same block* (the file opens on top of the
  folder; Back returns to it). Turned off, files open inside the directory block, and the context menu offers *View in
  new block* (the view by file type) and *Edit in new block* instead. Folders always open in the directory block.
- **Wrap lines by default** (Settings, *Window*; `window.wrap_by_default`, on by default): files opened from now on
  start with line wrapping in the editor and the text views (log, output of `tt view`). Wrapping can still be switched
  per file; that choice is remembered (also *off*) and wins over the setting. Open tabs do not change.
- **Connections**: overview and management of SSH, WSL and RDP connections, sorted by tags (see [SSH](ssh.md)
  and [RDP](rdp.md)).
