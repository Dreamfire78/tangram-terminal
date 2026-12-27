# Blocks, tabs, and windows

A window holds **tabs**, and a tab holds **blocks**. This chapter shows how to open, arrange, enlarge, and close blocks,
how to organize your work in tabs and windows, and how to save a layout and get it back.

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md). The
words *app menu* (☰ in the tab bar) and *block menu* (☰ in the block header) are explained in
[A tour of the interface](interface.md).

## Open blocks

| To … | Do this |
|---|---|
| Open a terminal on the connection of the active block (in the same folder for a local terminal) | `Alt+N` |
| Choose a shell or a connection for a new block | `Alt+G` (see [Terminals](terminals.md#choose-a-shell)) |
| Open the Connections block | `Alt+Shift+G`, the **Connections** widget, or *☰ menu › Open › Connections* |
| Open a Directory, System, or Processes block | The widgets in the sidebar, or *☰ menu › Open › Directory*, *System*, or *Processes* |
| Open a Directory block for the connection of a block | *block menu › Open directory here* |
| Open System or Processes for the connection of a block | *block menu › System of this computer* or *Processes of this computer* (for an SSH terminal, the entries name the host, for example **System of demo-server**) |

A new block opens in the tab of its connection: blocks of this computer share a tab, and each remote host and each WSL
distribution gets its own. You can change this; see
[Always open new blocks in tabs](#always-open-new-blocks-in-tabs). A new tab starts empty and offers start actions:
**New terminal**, **Shell or connection …**, **Connections**, **Directory**, and **Settings**, each with its key. Click
one or press the key.

### Split a block

Split the active block to get a new block next to it, with the same connection and, for a local terminal, the same
folder (a terminal on an SSH host or in WSL starts in the home folder):

| To split … | Do this |
|---|---|
| to the right | `Alt+D` or the **Split right** button in the block header |
| below | `Alt+Shift+D` or the **Split down** button in the block header |
| to the left | `Ctrl+Shift+S` then `Left` |
| above | `Ctrl+Shift+S` then `Up` |

`Ctrl+Shift+S` then `Right` or `Down` also splits to the right or below. After `Ctrl+Shift+S`, a small hint above the
status bar shows "Ctrl+Shift+S … (Esc cancels)" until you press the second key.

### Always open new blocks in tabs

The setting **Always open new blocks in tabs** (`window.new_blocks_in_tabs`, on by default) keeps the blocks of each
connection together. A new block does not split the active block; it goes into the tab of its connection:

- If a tab of the window already shows blocks of that connection, the block goes there, and Tangram Terminal arranges
  the blocks of that tab automatically. If several tabs do, it asks "Open in which tab?"; the active tab is selected if
  it is one of them (`Enter` chooses, `Esc` cancels and opens nothing).
- Otherwise a new tab opens, named after the connection (**Local** for this computer).
- An empty tab that you just created takes the first block itself.

This applies to widgets, `Alt+N`, the connection picker (`Alt+G`), the Connections block, **Open directory here**, and
the [`tt` command](remote-helper.md#the-tt-command). Splitting, dragging blocks, and restoring a session work as always.

If you like tiles better than tabs, turn the setting off. A new block then takes space from the active block, whatever
its connection: it opens next to the active block, or below it if the active block is taller than it is wide.

To see blocks of different connections side by side while the setting is on, for example to copy files between two
Directory blocks, merge their tabs (see [Select several tabs](#select-several-tabs)) or choose **Next to the active
block** for the connection, as described below.

A single connection can override the setting with its field **Open new blocks** (**As in the settings**, **In a new
tab**, or **Next to the active block**); see [Connections](connections.md).

## Arrange blocks

### Resize

Drag the gap between two blocks.

### Move a block

Drag a block by its header and drop it on another block. The target shows where the block will go:

- A strip along each side of the target: the block docks there, next to the target on that side. The strip's width is
  **Docking strip of a block** (`window.dock_edge_percent`), 20% by default (10% to 40%).
- A small square in the middle: the two blocks swap places.
- In between: nothing happens when you drop.

The preview shows one target at a time. Move the block close to an edge of the tab to dock it there: the preview then
covers the whole side and says "Dock to tab edge". Dropping it turns the block into a full-height column (left or
right edge) or a full-width row (top or bottom edge).

### Move a block to a new tab

Drag a block by its header onto the **+** in the tab bar (it says "Move to new tab"), or choose *block menu › Move to
new tab*. The block moves into a new tab of its own and keeps running. If the block is alone in its tab, the menu entry
is grayed out. You can bind the action **Move block to new tab** to a key; it has none by default.

Dropping a file block onto the middle of another file block of the same connection joins them (**As tab**); see
[Editor and viewers](editor-and-viewers.md).

### Arrange blocks automatically

Choose **Arrange blocks automatically** to let Tangram Terminal tidy up: small blocks (System, Directory, and Processes)
go to a column at the side or a row at the bottom, depending on the shape of the window, and the other blocks fill an
even grid. It is in *☰ menu › View* and in the context menu of a tab, and you can bind it to a key.

![A tab after Arrange blocks automatically: a large terminal on the left and the Directory and System blocks stacked in a column on the right](images/blocks-arranged.png)

### Focus a block

The block with the keyboard focus has a frame in the accent color. Click a block to focus it, or use the keyboard:

| Keys | Action |
|---|---|
| `Ctrl+Shift+Left`, `Right`, `Up`, `Down` | Focus the block in that direction |
| `Ctrl+Shift+H`, `J`, `K`, `L` | The same, Vim style (left, down, up, right) |
| `Ctrl+Shift+1` … `Ctrl+Shift+9` | Focus the block with that number (shown in the block header) |

While you hold `Ctrl+Shift`, every block shows its number in large digits, so you can see which key to press. The
large digits appear only for numbers that have such a key: if you change these keys, for example to `Ctrl+Alt+1`, they
appear while you hold `Ctrl+Alt`, and numbers without a key are not shown.

### Magnify a block

**Magnify** makes a block big without changing the layout: press `Alt+M` or click the **Magnify** button in the block
header. The block floats over the others, which stay visible behind it, blurred and dimmed. Press `Alt+M` again, click
**Un-magnify** in the header, or click next to the block to go back.

![A magnified terminal floating over the blurred other blocks of the tab](images/blocks-magnified.png)

Three settings control the look: **Size of the magnified block** (`window.magnified_block_size`, 0.95 = 95% of the
area), **Blur behind the magnified block** (`window.magnified_block_blur`, 10 pixels, 0 turns it off), and **Opacity of
the magnified block** (`window.magnified_block_opacity`, 0.6). See [Settings](settings.md#window).

### Close a block

Press `Alt+W` or click the **×** in the block header. A block that is busy asks first, so you cannot lose work by
accident:

- a terminal with a running program (see [Closing a terminal](terminals.md#closing-a-terminal)),
- a file with unsaved changes (**Save**, **Don't save**, and **Cancel**),
- running file transfers (cancel and close),
- a durable session on a remote host: **End** ends the shell on the remote host, and **Keep running** leaves it there,
  so that the next durable block of that connection can resume it; see
  [Resume a session when you connect](remote-helper.md#resume-a-session-when-you-connect).

In a file block with several file tabs, `Alt+W` closes only the shown file tab; the block closes with its last file.

## Zoom

You can make everything bigger or smaller, or only the text of one block.

| To … | Do this |
|---|---|
| Zoom the text of one block | `Ctrl` + mouse wheel over the block. The block header shows the percentage as a chip; click the chip to go back to 100%. Works in terminals, Directory, System, Processes, and Connections blocks and in the log view; the editor has its own zoom. See [Editor and viewers](editor-and-viewers.md). |
| Zoom the content of all blocks | `Ctrl+Plus` (or `Ctrl+=`), `Ctrl+Minus`, `Ctrl+0` to reset, or *☰ menu › View › Zoom in / Zoom out / Reset zoom* |

Block zoom changes the font size of that block only. Global zoom scales the content of all blocks, not the tab bar, the
block headers, or the menus, and not RDP blocks. The status bar shows "Zoom 83%" while the global zoom is not 100%;
click it to go back to 100%. (`Ctrl+0` goes back to the value of the setting **Zoom**.) You can bind keys to **Block
font larger**, **Block font smaller**, and **Reset block zoom**. The setting **Zoom** (`window.zoom`, 1.0 = 100%) holds
the global zoom.

## Tabs

Tabs organize your blocks, for example one tab per project or per server.

| To … | Do this |
|---|---|
| Open a new empty tab | `Alt+T` or the **+** button |
| Close the tab | `Alt+Shift+W` or the **×** on the tab |
| Rename the tab | `F2` or double-click it; type the name and press `Enter` |
| Switch tabs | `Ctrl+Alt+Right`, `Ctrl+Alt+Left`; `Alt+1` … `Alt+9` for the first nine tabs |
| Reorder the tabs | Drag a tab along the tab bar |

### Tab color and icon

Right-click a tab to open its context menu. It starts with **Rename** (the same as `F2`) and ends with **Close**.

![The context menu of a tab with the color list open](images/blocks-tab-menu.png)

- **Color** has eight colors (**Red**, **Orange**, **Yellow**, **Green**, **Turquoise**, **Blue**, **Violet**,
  **Pink**), **Custom color …** for any color, and **None**.
- **Icon …** opens a search box with a list of icons. Type an English name such as "server" or "database"; use the arrow
  keys to choose, `Enter` to select the icon, and `Esc` to cancel. **No icon** removes it.

A colored, labeled tab is easy to find when you have many. The context menu also has **Save tab as …**, **Arrange blocks
automatically**, **Distribute blocks onto tabs**, **Merge tabs**, and **Multiexec on/off**.

### Select several tabs

`Ctrl`+click tabs to select more than one. The active tab always belongs to the selection; a click without `Ctrl` ends
the selection. Then use the context menu:

- **Distribute blocks onto tabs** moves the blocks of the selected tabs (or of the clicked tab) into new tabs, one per
  connection, named after the connection. All local blocks and the Connections block go into a tab named **Local**. Tabs
  that become empty are closed, and each resulting tab is arranged automatically. Nothing restarts: shells, connections,
  and views keep running.
- **Merge tabs** (needs two or more selected tabs) moves all blocks into the first selected tab, which keeps its name
  and color, and arranges them.

Both are also actions you can bind to keys, and **Distribute connections onto tabs** in the Connections block does the
same for the whole window.

**Example:** You opened ten terminals to different servers in one tab, and it got crowded. `Ctrl`+click the tab,
right-click it, and choose **Distribute blocks onto tabs**. Each server now has its own tab, and your local shell is in
**Local**.

### Tabs and windows

Drag a tab out of the tab bar and drop it on another window to move it there. Drop it outside all windows to open a new
window with that tab. The context menu of a tab also lists the other windows (**Window 2**, **Window “name”**) to move
the tab there.

You can also drag a block by its header onto a block in another window. On Windows, a window in the background stays
behind when you press the mouse button on one of its block headers or tabs, so you can drag the block or the tab onto
the window in front. If you only click, the window comes to the front when you release the mouse button.

## Windows

Press `Alt+Shift+N` or choose *☰ menu › New window* to open another window. It starts with an empty tab that offers
the start actions. Each window has its own tabs. **Close window** closes only the current window.

`F11` or *☰ menu › View › Full screen* switches full screen on and off.

### Undock a block

You can take a block out of its tab and into a window of its own; the block keeps running. Click **Undock (own window)**
in the block header, or drag the block's header out of the window. The new window shows only that block, with its own
minimize, maximize, and close buttons; double-click the header to maximize it. Click **Dock (back into the tab)** in the
block menu, or drag the block onto a window, to put it back.

> **Note**
> On Linux with Wayland, the desktop places windows. An undocked window has no tab bar, and you move it by dragging the
> block header. A tab that you drop outside all windows opens a new window. Window positions are not restored with
> Wayland, only their sizes.

When you close the last main window while undocked windows are open, the program asks whether to **Close all windows**
or **Keep undocked windows open**. If you keep them, the program runs until the last undocked window is closed; at the
next start they come back in one window.

If [durable sessions](remote-helper.md#durable-sessions) are running when the program quits, whether from the app menu
or because the last window closes, it asks whether they should keep running; see
[Sessions that keep running](remote-helper.md#sessions-that-keep-running).

### Network paths (Windows)

If a shell or a widget asks to open a network path (`\\server\share`), Tangram Terminal first asks "Open network path?",
because Windows has to connect to that server. Choose **Open** or **Cancel**. Tangram Terminal does not access the
path before you answer.

After a restart, every restored block of this computer (not of a remote host) that shows a network path asks the same
question first: a Directory block, a file block with each of its tabs, a log view, and a file or log that opened in a
Directory block (**Back** returns to the folder). The question then ends with "The path comes from the saved state."
Tangram Terminal does not read the path before you choose **Open**, and a log view does not retry in the background.
A path that you type into a block yourself opens at once, without the question.

- If you quit before you answer, the path stays in the saved state, and the question comes back at the next start.
- If a block has more than one network path (for example, file tabs on two servers, or a file opened from a network
  folder), it asks once for each path, one question after the other, even if the paths are on the same server. Two
  blocks with the same path ask separately.
- **Cancel** closes the block. The exception is a file block that also has tabs on this computer: **Cancel** removes
  only the tabs of that network path, and the block stays open with the other tabs. A file block that has only
  network tabs closes.

## Restore the session

By default, Tangram Terminal remembers everything: at the next start, all windows, tabs, and blocks come back with their
folders and connections, and each terminal shows its previous text above a line like "── restored 12/13 16:05 ──".
SSH and RDP blocks connect by themselves unless they need a password or a confirmation first; such a block waits and
says why. See [SSH](ssh.md#disconnect-and-reconnect) and [Remote desktop (RDP)](rdp.md). The setting **Restore
session** (`window.restore_session`, on by default) turns restoring off.

If you would rather connect yourself, turn off **Connect at startup** (`window.connect_on_start`, on by default). The
restored SSH and RDP blocks, and blocks that show a remote host such as a remote Directory block, then wait until you
click into them or press `Enter`; a terminal shows its previous text above the new output once it is connected. Local
terminals and WSL start as always. The setting takes effect at the next start. Quitting from the app menu keeps all
windows; closing windows one by one keeps only the last one.

The program saves its state all the time, so a crash costs you little. Settings that affect how it starts are described
in [Getting started](getting-started.md).

## Save workspaces and tabs

If you often need the same layout, save it. Both kinds of entries keep the blocks, their connections, and their working
folders, but not the content of terminals.

- **Save workspace as …** (app menu) saves all tabs of the window, including undocked blocks, under a name. Loading a
  workspace opens it in a new window.
- **Save tab as …** (app menu or the context menu of a tab) saves one tab. Loading it adds it as a new tab to the active
  window.

Both ask for a name in a small dialog (`Enter` saves, `Esc` cancels):

![The Save workspace dialog with a Name field and the buttons Save and Cancel](images/blocks-save-workspace.png)

If the name already exists, Tangram Terminal asks whether to overwrite it. The app menu then shows the sections
**Workspaces** and **Saved tabs** with your entries; click one to load it. Remote blocks of a loaded entry show "Not
connected" until you click into the block or press `Enter`. A block that showed a durable session resumes that
session if it is still running and no other block shows it; see
[Resume a session when you connect](remote-helper.md#resume-a-session-when-you-connect).

**Manage workspaces and tabs …** opens a list:

![The Workspaces and tabs dialog with a saved workspace and a saved tab, each with the buttons Load, Rename, Overwrite, and Delete](images/blocks-manage-workspaces.png)

| Button | What it does |
|---|---|
| **Load** | Opens a workspace in a new window, or adds a tab to this window. |
| **Rename** | Gives it another name. |
| **Overwrite** | Replaces it with the tabs of this window, or with the active tab. |
| **Delete** | Deletes it after a confirmation; this cannot be undone. |

You cannot save the Settings tab.

**Example:** For your daily work you always need a terminal in your project folder, a Directory block, and a Processes
block. Arrange them once, choose **Save tab as …**, and name it "Project". On the next day, choose **Project** in the
app menu to get the same tab back in seconds.

## See also

- [Terminals](terminals.md)
- [Settings](settings.md) for all window settings
- [Appearance](appearance.md) for the sidebar and colors
- [Keyboard shortcuts](keyboard-shortcuts.md)
