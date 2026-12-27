# Files

A Directory block shows a folder, on this computer or on a remote host, and lets you browse it, open files, create,
rename, and delete entries, and copy files between your computer and remote hosts by dragging. This chapter describes
the Directory block and the transfers. Files you open from it appear in a file block, described in
[Editor and viewers](editor-and-viewers.md).

## Open a Directory block

There are several ways to open one:

- Click **Directory** in the [sidebar](interface.md#the-sidebar). It shows the folder of the active local terminal,
  or your home folder if there is none.
- Right-click **Directory** in the sidebar and choose **This computer** or one of your open connections. The block
  then shows the home folder there.
- Use the app menu (☰ in the tab bar): *☰ menu › Open › Directory*.
- In a terminal, open the block menu (☰ in the block header) and choose **Open directory here**.
- In a shell, run `tt view <folder>`; see [Remote helper](remote-helper.md#the-tt-command). In a durable session on an
  SSH host, this opens the folder of that host.

> **Note**
> A Directory block on a remote host needs the helper on that host. It is offered when you connect; see
> [Remote helper](remote-helper.md). Without it, the host can still be used for terminals, but not for folders,
> transfers, or files.

## The Directory block

![Two Directory blocks side by side: the folder website on this computer on the left and the same folder on demo-server on the right; numbers mark the parts of a block](images/files-directory-block.png)

| Number | Part | What it is for |
|---|---|---|
| 1 | Block header | Block number, menu (☰), a back arrow once you have moved to another folder, the folder name, and a chip for the connection (**Local** or **SSH**) |
| 2 | Path bar | The path as clickable parts, and the buttons **Back**, **Forward**, and **Parent folder** to the left of it |
| 3 | Toolbar | **Reload**, **Filter**, and the eye button that shows or hides hidden files |
| 4 | Column headings | **Name**, **Size**, **Modified**, **Type**, and, where the files have Unix permissions, **Permissions** |
| 5 | List | The entries: folders first, then files |
| 6 | Status line | The number of items, how many are hidden, and how many are selected |

The columns **Name**, **Size**, **Modified**, and **Type** show what you would expect; dates are written
`2026-12-13 16:05` in the order of the interface language. Click a column heading to sort by it; click again to
reverse the order. Drag the edge between two headings to change the width of a column; double-click the edge to
reset it. If the block is too narrow, the columns **Permissions**, **Type**, **Modified**, and **Size** disappear one
after another so that the name stays readable.

### Move around

| To … | Do this |
|---|---|
| Open a folder | Double-click it, or select it and press `Enter`. |
| Go back or forward | Click **Back** or **Forward** next to the path bar, press `Alt+Left` or `Alt+Right`, or use the back and forward buttons of your mouse. |
| Go to the parent folder | Click **Parent folder**, or press `Alt+Up` or `Backspace`. |
| Jump to a folder of the path | Click that part of the path bar. |
| Type a path | Press `Ctrl+L` (or choose **Enter path** in the block menu), type or paste the path, and press `Enter`. `Esc` cancels. |
| Reload the folder | Click **Reload** or press `F5`. |
| Select entries | Click one; `Ctrl`+click adds or removes one, `Shift`+click selects a range, `Ctrl+A` selects all, `Ctrl+Space` toggles the entry under the cursor. |
| Move the selection | `Up`, `Down`, `PgUp`, `PgDn`, `Home`, and `End`. Typing the first letters of a name jumps to it. |
| Open the context menu from the keyboard | `Shift+F10` |

The keys of the Directory block in this chapter are fixed; they are not in the shortcut editor. Shortcuts of the app
that act on the block, such as `Alt+W` (close the block) or `Ctrl+Shift+Left` (focus the block to the left), can be
changed; see [Keyboard shortcuts](keyboard-shortcuts.md).

On Windows, paths of network shares (`\\server\share\…`) work like any other path. If a drive does not answer, the
block shows "Loading … (the drive is not responding)" instead of freezing; the rest of Tangram Terminal keeps
working.

When a block that showed a network path is restored at the next start (a Directory block, or a file or log that
opened in it), it first asks "Open network path?" and reads nothing until you choose **Open**; see
[Network paths](blocks-tabs-windows.md#network-paths-windows). A path that you type into the block yourself opens
without this question.

### Filter the list

Press `Ctrl+F` or click the **Filter** button. A filter field appears above the list; type a part of a name, and the
list shows only the matching entries. The field shows how many entries match, for example "4 of 6". `Esc` or the
**×** next to the field closes the filter and shows everything again.

![The filter of a Directory block with the letter e typed; four of six entries are shown](images/files-filter.png)

### Hidden files

The eye button in the toolbar shows or hides hidden files (names that start with a dot on Linux, and files with the
hidden attribute on Windows). The status line counts the hidden entries ("13 hidden"). The menu entries **Show
hidden files** and **Hide hidden files** do the same.

## The context menu

Right-click an entry. If the entry is not selected yet, it becomes the selection first. With several entries
selected, the menu works on all of them.

![The context menu of a file in a Directory block on this computer](images/files-context-menu.png)

| Entry | What it does |
|---|---|
| **Open** (`Enter`) | Folders: opens them. Files: opens them by type in a file block; see [Open files](#open-files). |
| **Open in the same block** | Shows the file in this block instead of a file block; **Back** (`Alt+Left`) returns to the folder. |
| **Edit** | Opens the file in the editor, whatever its type. |
| **Open as log** | Opens the file in the log view that follows the file; see [The log view](editor-and-viewers.md#the-log-view). |
| **Open with default program** | Opens the file with the program that Windows or your desktop has registered for its type (this computer only). |
| **Rename** (`F2`) | Edits the name in a small dialog. |
| **Move to Recycle Bin** (`Del`) | Moves the entry to the Recycle Bin, after a confirmation. On Linux and on a remote Linux host, the menu entry is called **Move to trash** and moves the entry to the trash of the desktop standard. |
| **Delete permanently …** (`Shift+Del`) | Deletes the entry for good, after a warning. Folders are deleted with their contents. |
| **Download …** | Copies a file or folder of a remote host to this computer (remote hosts only). |
| **Copy path**, **Copy name** | Puts the full path or only the name on the clipboard. |
| **Open terminal here** | Opens a terminal in this folder (this computer only). |
| **Show in Explorer** | Shows the entry in your file manager (this computer only; on Linux, the label follows your file manager). |
| **New folder**, **New file** | Creates an entry in the current folder (see below). |

If you right-click the free area below the list, the menu has **New folder**, **New file**, **Copy path** (the path of
this folder), **Reload**, **Show hidden files**, and, on this computer, **Open terminal here** and **Show in
Explorer**; on a remote host it also has **Upload …** and **Upload folder …**.

![The menu of the free area of a Directory block on demo-server](images/files-folder-menu.png)

![The context menu of a file in a Directory block on demo-server; it has Download … instead of Open with default program](images/files-context-menu-remote.png)

The block menu contains the same entries as the free-area menu and adds **Filter** and **Enter path**.

> **Note**
> The entries **Open in the same block** and **Edit in new block** / **View in new block** depend on the setting
> **Always edit and view in a new block** (`window.files_in_new_block`, on by default). With it turned off, files open
> in the Directory block itself and the menu offers **View in new block** and **Edit in new block** instead of
> **Open in the same block**. See [Settings](settings.md).

## Create, rename, and delete

- **New folder** and **New file** ask for a name. The default names are "New folder" and "New file.txt". A new file is
  created empty.
- **Rename** (`F2`) asks for the new name with the old one filled in.
- **Move to Recycle Bin** (`Del`) asks first. A dialog lists the names (up to a few, then "and … more"). **Delete
  permanently …** (`Shift+Del`) warns that the entries cannot be restored.
- On Linux and on a remote Linux host, the menu entry and the button of the question read **Move to trash**. They move
  the entries to the trash of the desktop standard (in your home folder, `~/.local/share/Trash`), where a file manager
  can restore them.

Tangram Terminal checks the name before it asks the file system, and tells you what is wrong, for example when the
name is empty or contains characters that the file system does not allow.

> **Important**
> Where an entry cannot go to the Recycle Bin or the trash (for example on network drives and removable media), the
> dialog says why and offers only **Delete permanently**. Deleting cannot be undone.

## Open files

Double-click a file, or select it and press `Enter`. What happens depends on the type:

- Text, source code, and configuration files open in the editor.
- Markdown files (`.md`) open as a preview, `.csv` files as a table, and pictures (PNG, JPEG, GIF, SVG, and others)
  in the image view.
- Files whose name matches one of the log patterns (`*.log`, `*.out`, `*.err`, and a few more) open in the log
  view. You can change the patterns; see [The log view](editor-and-viewers.md#the-log-view).

By default, the file opens as a tab in the file block of this connection. If there is none yet, a new file block opens
in the same tab. Open another file and it becomes another tab of the same block. All of this is described in
[Editor and viewers](editor-and-viewers.md).

If you drag several files from a Directory block onto a file block of the same connection, they open there as tabs
("Open 3 files as tabs"). Folders in the selection are left out.

## Copy files by dragging

Drag entries from one Directory block onto another. This copies them; the originals stay where they are. The
pointer shows what is going to happen ("Copy “README.md”", "Copy 3 items"), and the target block is highlighted.

| From | To | What it does |
|---|---|---|
| This computer | Remote host | Upload |
| Remote host | This computer | Download |
| This computer | This computer | Copy (between two folders) |
| Remote host | The same or another remote host | Copy |

Folders are copied with everything in them. You can also use the context menu instead of dragging:
**Download …** on a remote entry opens a file dialog to choose the target folder; **Upload …** and **Upload folder …**
(in the free-area menu of a remote Directory block) open a file dialog to choose what to send. On Linux, these
dialogs come from your desktop; if it offers none, Tangram Terminal says so.

Drop the entries on the free area of the target block to copy them into the folder it shows.

### Progress and canceling

While files move, a strip at the bottom of the target block shows what is going on: for example "Upload:
README.md (+2 more)", "3 of 12 files · 41%", and, once the speed is known, the rate per second. **Cancel** stops the
transfer; files that are already done stay, and the notice says how many. When the transfer is over, a notice tells
you the result ("12 files uploaded.", "2 skipped.") or the first error ("There is no space left at the
destination."). Click **×** to dismiss it.

Transfers use the connection that is already open, so you can keep working in your terminals meanwhile; see
[Connections](connections.md).

### Conflicts

If an entry of the same name exists at the target, a question appears in the target block:

![The question that README.md already exists at the destination, with the sizes and dates of both files, a line with the keys, the option For all further conflicts, and the buttons Replace, Skip, Keep both, and Cancel; below it the progress strip of the upload](images/files-conflict.png)

The question names the entry and shows the size and modification date of the existing and of the new one. Choose:

| Button | What it does |
|---|---|
| **Replace** | Overwrites the existing entry. For folders, the contents are copied into the existing folder: files of the same name are replaced, other files in it stay. |
| **Skip** | Leaves the existing entry and goes on with the next one. |
| **Keep both** | Copies under a new name next to the existing entry. |
| **Cancel** | Stops the whole transfer. |

Select **For all further conflicts** first to give the same answer to every following question of this transfer. With
the keyboard, use `Left`/`Right` or `Tab` to move between the buttons, `Space` to toggle the checkbox, `Enter` to
answer, and `Esc` to cancel; a line of the question lists these keys.

Tangram Terminal refuses to copy a folder into itself, and to copy where a folder stands in the way of a file of the
same name or the other way around. In the first case, it says "A folder cannot be copied into itself."

### Names that are not allowed at the destination

A Linux host allows file names that Windows does not, for example names with `\`, `:`, `*`, `?`, `"`, `<`, `>`, or
`|`, names that end with a dot or a space, and device names such as `CON`, `NUL`, or `COM1` (even with an extension,
as in `nul.txt`). When you download a folder to a Windows computer, Tangram Terminal skips such entries (a folder with
everything in it) and copies the rest. The notice at the end counts them as errors and names the first one, for
example: "a:b: Skipped, this name is not allowed at the destination." Rename the entry on the remote host and
download it again.

If you download a single file with such a name, no file dialog opens; instead, the block says "This file cannot be
downloaded, its name is not allowed on this computer." Folders nested more than 256 levels deep are not copied
either; the notice then says "Skipped, the folders are nested too deeply (more than 256 levels)."

## Run as another user

A Directory block on a remote host can run as another user, for example `root`, with **Switch user …** in its block
menu. The block then shows a chip such as **as root**. How this works, and what the helper needs on the host, is
described in [Run as another user](remote-helper.md#run-as-another-user).

## Examples

**Example:** To put a new build on a server, open a Directory block for your build folder (**Directory** in the sidebar)
and a second one for the web server (right-click **Directory** and choose the connection). By default, the second block
opens in the tab of the web server; to see both side by side, merge the two tabs (see
[Select several tabs](blocks-tabs-windows.md#select-several-tabs)). Select the files you want in the first block and
drag them onto the second. If some of them exist already, select **For all further conflicts** and choose **Replace**.
When the strip at the bottom says "12 files uploaded.", you are done.

**Example:** To fetch a log file, right-click `app.log` in the server's Directory block and choose **Download …**.
Choose a folder on your computer in the file dialog. If you only want to look at the file, double-click it: it
opens in the log view without being copied.

## See also

- [Editor and viewers](editor-and-viewers.md)
- [Remote helper](remote-helper.md)
- [Connections](connections.md)
- [A tour of the interface](interface.md)
