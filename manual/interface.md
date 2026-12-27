# A tour of the interface

This chapter introduces the parts of the Tangram Terminal window and the words this manual uses for them. Once you
know them, the other chapters are easy to follow.

## The window

![A Tangram Terminal window with two tabs, a local terminal, an SSH terminal, a Directory block, and a System block; numbers mark the parts of the window](images/interface-overview.png)

| Number | Part | What it is for |
|---|---|---|
| 1 | Tab bar | The tabs of this window, the **+** button for a new tab, the app menu (☰) on the left and the window buttons on the right |
| 2 | Block header | Number, menu, title, and state of a block, and buttons to split, undock, magnify, and close it |
| 3 | Block | One piece of work: here a local PowerShell terminal |
| 4 | Directory block | Another block type: a folder of this computer or of a remote host |
| 5 | System block | Charts of CPU, memory, network, and disks |
| 6 | Sidebar | Buttons (widgets) that open new blocks |
| 7 | Status bar | Open connections, durable sessions without a block, Multiexec, the shell of the active block, and the zoom (when it is not 100%) |

> **Note**
> Some pictures in this manual show blocks of different connections side by side in one tab, because one picture can
> show more that way. By default, each connection gets a tab of its own; see
> [Always open new blocks in tabs](blocks-tabs-windows.md#always-open-new-blocks-in-tabs).

A window shows one tab at a time. Each tab holds any number of **blocks** side by side, like tiles. You can have
several windows, and you can take single blocks out into windows of their own. How to arrange all this is described
in [Blocks, tabs, and windows](blocks-tabs-windows.md).

## Tabs

The tab bar at the top shows the tabs of the window. Click a tab to show it.

| To … | Do this |
|---|---|
| Open a new tab | Click **+** or press `Alt+T`. A new tab starts empty and offers start actions (see below). |
| Rename a tab | Press `F2` and type the new name, then `Enter`. |
| Close a tab | Click the **×** on the tab or press `Alt+Shift+W`. |
| Switch tabs | `Ctrl+Alt+Right` and `Ctrl+Alt+Left`, or `Alt+1` … `Alt+9` for the first nine tabs. |
| Reorder tabs | Drag a tab along the tab bar. |

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

An empty tab lists start actions with their keys: **New terminal** (`Alt+N`), **Shell or connection …** (`Alt+G`),
**Connections** (`Alt+Shift+G`), **Directory**, and **Settings** (`Ctrl+,`). Click one or press its key. The first
window after the program starts and every new window begin with such an empty tab.

Right-click a tab for more: **Color** and **Icon …** to mark it, **Save tab as …**, **Arrange blocks automatically**,
**Distribute blocks onto tabs**, and **Multiexec on/off**. In the overview picture above, the tab "Servers" is
green. All tab functions are described in [Blocks, tabs, and windows](blocks-tabs-windows.md).

## Blocks

A block is the area where you work. Tangram Terminal has these block types:

| Block | Shows | Chapter |
|---|---|---|
| Terminal | A local shell (PowerShell, Command Prompt, Git Bash, bash, zsh, …), a WSL distribution, or an SSH session | [Terminals](terminals.md), [SSH](ssh.md), [WSL](wsl.md) |
| Connections | All connections: the open ones, the configured ones, and your stored secrets | [Connections](connections.md) |
| Directory | A folder of this computer or of a remote host | [Files](files.md) |
| File | One or more files as tabs: editor, Markdown preview, table, image, or log view | [Editor and viewers](editor-and-viewers.md) |
| System | Charts of CPU, memory, network, and disk I/O, and a list of disks | [System and processes](system.md) |
| Processes | The running processes, with search and **End process** | [System and processes](system.md) |
| RDP | The desktop of a remote Windows host | [Remote desktop (RDP)](rdp.md) |

One block always has the keyboard focus. It has a frame in the accent color (orange in "Tangram Dark"); what you
type goes there. Click into a block to focus it, or use `Ctrl+Shift+Left`, `Right`, `Up`, and `Down`. Each block in a
tab has a number in its header; `Ctrl+Shift+1` … `Ctrl+Shift+9` jump to the block with that number. While you hold
`Ctrl+Shift`, each block shows its number in large digits. The large digits appear only for numbers that have such a
key; if you change or remove these keys, they follow.

To open a new block, press `Alt+N` (a terminal on the same connection and, if it is local, in the same folder), press
`Alt+G` (choose a shell or a connection), or use a button in the [sidebar](#the-sidebar) or the **Open** section of the
[app menu](#the-app-menu). The new block opens in the tab of its connection, or in a new tab if there is none yet; see
[Always open new blocks in tabs](blocks-tabs-windows.md#always-open-new-blocks-in-tabs).

## The block header

Every block has a header line. From left to right:

![The header of an SSH terminal: number 2, the menu button, the title, the chips "SSH", "durable", and "connected", and the buttons on the right](images/block-header.png)

| Part | What it does |
|---|---|
| Number | Position of the block in the tab, for `Ctrl+Shift+1` … `Ctrl+Shift+9` |
| ☰ | Opens the block menu (see below) |
| Title | Name of the block; for terminals the title the shell sets, for example user, host, and folder in an SSH shell, or "Windows PowerShell" in a local PowerShell |
| Chips | Small labels that show where and how the block works (see below) |
| Plug button | Only for remote terminals: **End this session** or **Disconnect** |
| Zoom chip | Only when the block is zoomed, for example "110%"; click it to go back to 100% |
| Split right, Split down | Open a new block next to or below this one |
| Undock (own window) | Move the block into a window of its own |
| Magnify | Show the block large in front of the others (`Alt+M`); click again to un-magnify |
| Close block | Close the block (`Alt+W`) |

### Chips

Chips tell you at a glance where a block works and in which state it is. Common chips:

| Chip | Meaning |
|---|---|
| **Local**, **SSH**, **WSL**, **RDP** | Where the block works. Hover over it to see the connection name or distribution. |
| **connecting …**, **connected**, **disconnected**, **ended** | State of the connection or session |
| **start failed** | The shell or program of the block could not be started; the block says why, and `Enter` tries again |
| **waiting for input**, **waiting for Enter** | The block needs you: a password, a confirmation, or `Enter` to connect |
| **durable** | A durable session that keeps running on the remote host; see [Remote helper](remote-helper.md) |
| **as root**, **as *user*** | The block runs as another user, or you switched the user in its shell with `tt sudo` or `tt su`; see [Remote helper](remote-helper.md) |
| "3 h 12 min" | Only in System blocks: how long the computer has been running; see [System and processes](system.md#how-long-the-computer-has-been-running) |
| **Administrator** (red) | A shell with administrator rights (Windows only); see [Terminals](terminals.md) |
| **Multi** | The block takes part in Multiexec; see [Terminals](terminals.md) |
| **RDP · insecure** | A remote desktop with old, insecure encryption; see [Remote desktop (RDP)](rdp.md) |

You can click some chips, for example the user chip (to switch the user), the **Multi** chip (to leave
Multiexec for this block), or the zoom chip (to reset the zoom of the block).

### A narrow block header

When a block is narrow, its header makes room step by step:

1. The buttons **Split right**, **Split down**, **Undock (own window)**, and **Magnify** move into one button **⋯**.
   Click it to get them as a menu. The **×** always stays.
2. Chips with a long text get a short one, and then chips move into a chip **+N** that says how many are hidden;
   hover over it to list them, or click it to open them as a menu.
3. The title is shortened and ends with "…"; hover over it to read the whole title.
4. The location chip (**Local**, **SSH**, …) becomes a colored symbol; hover over it to see the connection.

### The block menu

Click ☰ in the header, or right-click the header, to open the block menu. Its upper part has the commands that belong
to this block type; below them, every block menu has the same block commands with their keys: **Split right**,
**Split down**, **Magnify**, **Undock (own window)**, **Move to new tab**, **Find**, **Clear terminal** (terminals),
and **Close block**. For an SSH terminal it looks like this:

![The block menu of an SSH terminal with Open directory here (demo-server), System of demo-server, Processes of demo-server, Turn durable session off, Switch user …, Disconnect, Reconnect, and below them the block commands with their keys](images/block-menu.png)

For a remote terminal, the entries for the directory, System, and Processes name the host. A local terminal offers
**Open directory here** and, on Windows, **New terminal here as administrator**; an RDP block offers **Disconnect**,
**Reconnect**, **Full screen**, and **Send Ctrl+Alt+Del**; a file block offers the views and **Add as tab to**. The
chapters of the block types describe their menus.

## The app menu

The app menu holds the commands for the whole program. Open it with the ☰ button at the left end of the tab bar.

![The app menu with the groups Open, windows and tabs, editing, the submenus View and Configuration, saving workspaces and tabs, Settings, About, and Quit](images/app-menu.png)

| Group | Items |
|---|---|
| Open | **Terminal** (`Alt+N`), **Shell or connection …** (`Alt+G`), **Directory**, **System**, **Processes**, and **Connections** (`Alt+Shift+G`) |
| Windows and tabs | **New window** (`Alt+Shift+N`), **New tab** (`Alt+T`), and **Close window** |
| Editing | **Copy**, **Paste**, **Find** in the focused block, and **Multiexec on/off** for the current tab |
| View › | **Zoom in**, **Zoom out**, **Reset zoom** (`Ctrl+Plus`, `Ctrl+Minus`, `Ctrl+0`), **Full screen** (`F11`), **Show/hide sidebar** (`Ctrl+Shift+B`), and **Arrange blocks automatically** |
| Configuration › | **Open settings file** and **Open configuration folder** |
| Saving | **Save workspace as …** (all tabs of the window) and **Save tab as …** (the current tab). Once you have saved something, the menu lists your workspaces and tabs (click one to load it) and **Manage workspaces and tabs …** (see [Blocks, tabs, and windows](blocks-tabs-windows.md)) |
| Program | **Settings** (`Ctrl+,`), **About Tangram Terminal** (version, folders, licenses, and the button **Fonts, icons, and license notices**), and **Quit** |

**View** and **Configuration** are submenus: click them, or press `Right` or `Enter`, to show their items in the same
menu. **Back** at the top, `Left`, or `Esc` returns to the main menu. In this manual, a path such as
*☰ menu › View › Full screen* means this.

The zoom commands of the app menu change the content of all blocks (terminals, editors, lists, and charts); the tab bar,
the block headers, and the menus keep their size. Remote desktops are not zoomed.

## The sidebar

The sidebar holds buttons, called widgets, that open new blocks. By default, it is on the right and has these
widgets:

| Widget | Opens |
|---|---|
| **Terminal** | A new terminal; by default it first shows the connection picker |
| **Directory** | A Directory block with the folder of the active local terminal (otherwise your home folder) |
| **Connections** | The Connections block |
| **RDP** | The list of remote desktop connections |
| **System** | A System block |
| **Processes** | A Processes block |
| **Multiexec** | Turns Multiexec on or off in the current tab (not a block) |
| **Settings** (at the bottom) | The Settings tab |

Hover over a widget to see what it does. Right-click a widget:

- For **Terminal**, **Directory**, **System**, and **Processes**, the menu lists **This computer** and your open
  connections, so you can open the block for a remote host directly (Directory, System, and Processes list only
  connections whose helper is running).
- **Customize sidebar …** opens *Settings › Sidebar*, where you add, change, reorder, and delete widgets, for example
  a button that runs a command on a remote host; see [Appearance](appearance.md).
- **Hide labels** (or **Show labels**) switches the labels under the widgets off or on. This menu entry is also there
  when you right-click the free space of the sidebar.
- **Hide** hides the sidebar. Show it again with `Ctrl+Shift+B` or *☰ menu › View › Show/hide sidebar*.

The side (left or right) and whether the labels are shown are settings in *Settings › Sidebar*: **Side of the sidebar**
(`sidebar.side`) and **Show labels** (`sidebar.labels`). The sidebar is as wide as its longest label. In a narrow
window (less than about 700 pixels at 100% scaling), it shows only the symbols; the menu then says "Window too narrow:
labels are hidden for now", and the setting itself stays as it is.

## The status bar

The status bar at the bottom of the window shows current information:

- **Connections**, on the left: the plug icon is green when connections are open and gray when there are none; the
  chip next to it counts them ("No connection", "1 connection", …). Connections that are being set up are counted
  in yellow. Hover over it for details.
- **Durable sessions**, next to it: the sign ∞ and the number of durable sessions that are running on the connected
  hosts without a block. Hover over it for details, or click it to open their list. Without such sessions, nothing is
  shown. See [Sessions that keep running](remote-helper.md#sessions-that-keep-running).
- **Multiexec**, next to it, while Multiexec is on in the current tab: how many blocks take part, **Paste to all**,
  and **End**.
- On the right: the shell or connection of the focused terminal (for example "Windows PowerShell",
  "ssh: demo-server", or "wsl: Ubuntu") and, if you zoomed the window, the zoom in percent ("Zoom 120%"). Click the
  zoom to go back to 100%.

Click the connections chip to open the connection overview. It is the same as in the Connections block: the open
connections with their blocks and sessions, and buttons to open a new block, reconnect, disconnect, and
distribute the connections onto tabs.

![The connection overview from the status bar with the open connection demo-server, its terminal, and the buttons Open in new block, Reconnect, Disconnect, Disconnect all, and Distribute connections onto tabs](images/connections-popup.png)

Press `Esc` or click the chip again to close it. Without open connections, it offers the button **Open a connection …**
instead. See [Connections](connections.md) for everything you can do there.

## The Settings tab

The settings open as a tab of their own: press `Ctrl+,`, click **Settings** at the bottom of the sidebar, or
choose *☰ menu › Settings*. Each window has at most one Settings tab.

![The Settings tab with the sections on the left and the terminal settings on the right, each with description, default value, and Reset button](images/settings-tab.png)

On the left are the sections: **Terminal**, **Shells**, **Connections**, **Window**, **App theme**,
**Color schemes**, **Keyboard shortcuts**, **Sidebar**, **System**, **Secrets**, and **Log view**. The search field at
the top (`Ctrl+F`) searches all sections. Each setting shows a short description, its default value, and its name in
the settings file; **Reset** sets it back to the default. Changes take effect at once and are saved to a file; the
footer names the file of the section (`settings.toml` for most sections, `logview.toml` for **Log view**, and three
files for **Connections**), with **Open file** and **Open folder**. Every setting is described in
[Settings](settings.md).

## Dialogs, menus, and pop-up messages

- **Dialogs** (questions, passwords, and confirmations) name the keys they accept in a line at the bottom, for
  example "Enter: Save · Esc: Cancel": usually `Enter` for the highlighted button, `Esc` to cancel or keep things as
  they are, and `Tab` to move to the other button. Every question says what happens when you cancel. `Esc` cancels
  forms and questions at once, even while the cursor is in a text field, and the About dialog closes at the first
  `Esc`. If a dialog does not fit into its block, its content scrolls (mouse wheel, `PgUp`, `PgDn`, or the thin
  scroll bar at the right edge); an arrow at the bottom shows that there is more.
- **Menus and lists** can be used with the keyboard: arrow keys to choose, `Enter` to select, `Esc` to close. In the
  connection picker (`Alt+G`), typing filters the entries. A menu that is taller than its window scrolls with the
  mouse wheel or the same thin scroll bar. Lists that scroll, such as the disk list of the System block, use the same
  scroll bar.
- **Text fields** have a context menu with **Undo**, **Cut**, **Copy**, **Paste**, **Delete**, and **Select all**.
  You can select text in them with the mouse: drag over it, double-click a word, triple-click to select everything,
  or `Shift`+click to extend the selection.
- **Pop-up messages** appear at the bottom of the window, for example when a configuration file has an error or a file
  could not be opened. Close them with the **×**. Some have a button, such as **Show** for durable sessions that are
  still running on an SSH host.

Menus and pop-ups lie on top of the blocks: a click or a wheel turn on them never reaches the block below.

## See also

- [Getting started](getting-started.md)
- [Blocks, tabs, and windows](blocks-tabs-windows.md)
- [Terminals](terminals.md)
- [Keyboard shortcuts](keyboard-shortcuts.md)
