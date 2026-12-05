# Blocks and tabs

A window holds **tabs**, a tab holds **blocks**. A block is one tile: a terminal, a directory, the system overview,
the process list, a file editor or viewer, an RDP session or the connections list. Blocks fill the tab without gaps;
you decide how the space is shared.

## Opening blocks

- **New tab**: `Alt+T`, the **+** button of the tab bar or the app menu (☰).
- **New block** (a terminal in the same folder as the active one): `Alt+N`.
- **Split** the active block: `Alt+D` (new block on the right), `Alt+Shift+D` (new block below), or the split
  buttons in the block header. `Ctrl+Shift+S` followed by an arrow key splits in that direction.
- **Choose a connection or shell** for the active block: `Alt+G` opens a picker with local shells, WSL
  distributions and SSH and RDP connections. Typing filters the list; `user@host:port` or `rdp://host` connects to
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

## Undock and dock

The header button **Undock** turns a block into a window of its own (the block keeps running). **Dock** puts it back
into a tab. If you close the last main window while detached windows are open, the program offers to keep them open.

## Tabs

Rename a tab with `F2` or by double-clicking it; the context menu of a tab sets a color or an icon. `Alt+1` to `Alt+9` jump to a tab,
`Ctrl+Alt+Left` and `Ctrl+Alt+Right` switch between neighbors. Drag a tab to reorder it.

## Typing into several terminals

**Multiexec** (app menu, or bind a key under *Keyboard shortcuts*) sends every key you type to all terminals of the
active tab at once. Turn it off the same way.

## Terminal blocks

Terminals use ConPTY on Windows. Scrollback, search (`Alt+F`), selection and clipboard, Unicode and box-drawing
characters are supported. `Ctrl+Shift+C` copies and `Ctrl+Shift+V` (or `Ctrl+V`) pastes; multi-line pastes are
confirmed first. Shells, fonts, color schemes and key bindings are configured in the [settings](settings.md).

## Other blocks

- **Directory**: sorting, history, create, rename and delete, folders with progress and conflict handling for
  copy, upload and download. Works on this machine and, with the helper, on SSH servers.
- **System**: CPU, memory, network and disk charts. **Processes**: process list with the option to end a process.
- **Editor**: syntax highlighting, search and replace, warning for unsaved changes. Markdown preview, image view,
  CSV table view and a log view that follows a file.
- **Connections**: overview and management of SSH and RDP connections (see [SSH](ssh.md) and [RDP](rdp.md)).
