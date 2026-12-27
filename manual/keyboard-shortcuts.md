# Keyboard shortcuts

Almost everything in Tangram Terminal can be done from the keyboard. This chapter lists all shortcuts, shows how to
change them, and explains how they work together with remote desktop (RDP) blocks.

Most shortcuts use `Alt` or `Ctrl+Shift`, so that they do not collide with the programs that run in your terminals.
`Ctrl+C`, `Ctrl+D`, `Ctrl+R`, and the other keys of your shell always reach the shell.

## All shortcuts

The tables show the default keys and the name of each action as it appears in *Settings › Keyboard shortcuts*. "none"
means the action has no key by default; you can assign one, or reach it through the menus.

### Tabs

| Keys | Action |
|---|---|
| `Alt+T` | **New tab** |
| `Alt+Shift+W` | **Close tab** |
| `F2` | **Rename tab** |
| `Ctrl+Alt+Right` | **Next tab** |
| `Ctrl+Alt+Left` | **Previous tab** |
| `Alt+1` … `Alt+9` | **Go to tab 1** … **Go to tab 9** |
| none | **Multiexec on/off** (see [Terminals](terminals.md#typing-into-several-terminals-multiexec)) |
| none | **Arrange blocks automatically** |
| none | **Distribute blocks onto tabs** |
| none | **Merge tabs** |

### Blocks

| Keys | Action |
|---|---|
| `Alt+N` | **New block**: a terminal on the connection of the active block (a local terminal passes on its folder) |
| `Alt+D` or `Ctrl+Shift+S` then `Right` | **Split: right** |
| `Alt+Shift+D` or `Ctrl+Shift+S` then `Down` | **Split: below** |
| `Ctrl+Shift+S` then `Left` | **Split: left** |
| `Ctrl+Shift+S` then `Up` | **Split: above** |
| `Alt+W` | **Close block** (in a file block with several file tabs: only the shown file tab) |
| `Alt+G` | **Choose shell**: the connection picker, a list of shells and connections |
| `Alt+Shift+G` | **Open connections**: the Connections block |
| none | **Open directory**, **Open system**, **Open processes** |
| `Alt+M` | **Magnify block** and back |
| none | **Move block to new tab**: the block moves into a new tab of its own at the end of the tab bar and keeps running; see [Blocks, tabs, and windows](blocks-tabs-windows.md#move-a-block-to-a-new-tab) |
| `Ctrl+Alt+Pause` | **RDP full screen**: shows the focused, connected RDP block on the whole monitor and leaves it again; see [Full screen](rdp.md#full-screen) |
| `Ctrl+Shift+1` … `Ctrl+Shift+9` | **Focus on block 1** … **9** (the number in the block header) |
| `Ctrl+Shift+Left`, `Ctrl+Shift+H` | **Focus left** |
| `Ctrl+Shift+Down`, `Ctrl+Shift+J` | **Focus below** |
| `Ctrl+Shift+Up`, `Ctrl+Shift+K` | **Focus above** |
| `Ctrl+Shift+Right`, `Ctrl+Shift+L` | **Focus right** |
| none (`Ctrl` + mouse wheel) | **Block font larger**, **Block font smaller**, **Reset block zoom** |
| none | **Next file tab**, **Previous file tab**, **Close file tab** (file blocks) |

### Window

| Keys | Action |
|---|---|
| `Alt+Shift+N` | **New window** |
| `F11` | **Full screen** on and off |

### Terminal

| Keys | Action |
|---|---|
| `Ctrl+Shift+C` | **Copy** |
| `Ctrl+Shift+V`, `Ctrl+V`, `Shift+Ins` | **Paste** |
| `Alt+K` | **Clear terminal** |
| `Alt+F` | **Find** in the terminal |
| `Shift+Home` | **Scroll to top**: the start of the history |
| `Shift+End` | **Scroll to bottom** |
| `Shift+PgUp`, `Shift+PgDn` | **Page up**, **Page down** |

### App

| Keys | Action |
|---|---|
| `Ctrl+Plus`, `Ctrl+=` | **Zoom in** (all blocks) |
| `Ctrl+Minus` | **Zoom out** |
| `Ctrl+0` | **Reset zoom** |
| `Ctrl+Shift+B` | **Show/hide sidebar** |
| `Ctrl+,` | **Settings** |
| none | **App menu**: opens the app menu (☰ in the tab bar) |
| none | **Quit**: quits the program; all windows come back at the next start |

### Connections

| Keys | Action |
|---|---|
| none | **End session**: ends the SSH session of this block only; the connection stays |
| none | **Disconnect**: disconnects the SSH connection of this block, so the sessions in all its blocks end, except durable sessions; the blocks stay |

These two actions are also behind the plug button in the block header; see [SSH](ssh.md).

### Keys that are fixed

Some keys belong to the place where you use them. They are not in the shortcut editor.

| Keys | Where | What it does |
|---|---|---|
| `Ctrl+C` | Terminal | Copies when text is selected and **Ctrl+C copies a selection** (`terminal.ctrl_c_copies`) is on; otherwise interrupts the program |
| `Enter`, `F3`, `Shift+Enter`, `Shift+F3`, `Alt+R`, `Alt+C`, `Esc` | Terminal search | Next, previous, regular expression, match case, close; see [Terminals](terminals.md#find-text) |
| `Alt+Left`, mouse back button | Directory block | Back to the folder; the mouse forward button goes forward |
| `Ctrl+L`, `F5`, `Backspace`, and the other keys of the Directory block | Directory block | Moving around and selecting; see [Move around](files.md#move-around) |
| `Ctrl+S`, `Ctrl+Z`, `Ctrl+F`, `F3`, and the other editor keys | Editor | Saving, undoing, finding, and more; see [The editor](editor-and-viewers.md#the-editor) |
| `Del`, `Ctrl+F` | Processes block | End process, find; see [End processes](system.md#end-processes) |
| `Ctrl`+click | Tab bar | Selects several tabs; see [Blocks, tabs, and windows](blocks-tabs-windows.md#select-several-tabs) |
| `Ctrl`+click, `Shift`+click, `Ctrl+Space`, `Shift+Up`, `Shift+Down`, `Ctrl+A`, `Del`, `Esc` | **Manage** in the Connections block | Selects several connections (in a search field with text, `Ctrl+A` selects the text and a second `Ctrl+A` selects the connections found; `Del` there edits the text), deletes them, or clears the selection; see [Select several connections](connections.md#select-several-connections) |
| `Ctrl+Space` | Form **Edit n connections** | Checks or clears the **Overwrite for all** box of the field with the focus |
| `Ctrl` + mouse wheel | Block | Block zoom |
| `Enter`, `Esc`, `Tab` | Dialogs | `Enter` chooses the default button, `Esc` cancels or keeps, `Tab` moves to the other button; a line in the dialog says which is which |
| `Up`, `Down`, `Enter`, `Esc` | Lists such as `Alt+G` | Move, choose, close |
| `F2`, `Enter`, `Esc` | Tab name | Rename, accept, cancel |

> **Note**
> The shortcuts with `Alt` correspond to the shortcuts with `Cmd` in other terminal programs; Tangram Terminal uses
> `Alt` on Windows and Linux.

## Change a shortcut

Open **Settings** (`Ctrl+,`) and choose **Keyboard shortcuts**.

![The Keyboard shortcuts section of the Settings tab with actions grouped by category and the keys of each action](images/keys-editor.png)

The section lists all actions in groups (**Tabs**, **Blocks**, **Window**, **Terminal**, **App**, **Connections**), with
their current shortcuts as small buttons. Use the search field at the top to find an action by name, description, or
key. The search over all sections (`Ctrl+F` in the Settings tab) finds shortcuts as well, and you can change them right
in its results.

| To … | Do this |
|---|---|
| Add a shortcut | Click **+ Shortcut** next to the action, then press the keys you want. Click **Accept**, or press `Esc` to cancel. |
| Use a sequence of two keys (a chord) | Press the first key combination, then a second key, for example `Ctrl+Shift+S` then `Left`. A chord has two steps at most. |
| Remove a shortcut | Click the **×** on its button. An action without a shortcut shows "no shortcut"; you can still reach it through the menus. |
| Go back to the default keys | Click **Reset** next to the changed action. **Reset all** resets every action after a confirmation. |

![Recording a new shortcut for New tab: the line says Recording and shows the keys pressed so far, with Accept and Cancel (Esc)](images/keys-recording.png)

Changed actions are marked **changed**. A new shortcut replaces nothing: an action can have several shortcuts.

While you record, Tangram Terminal warns you:

- If the keys are already used by another action, it asks "… is used by …. Take it over (remove it there)?" You can take
  the shortcut over, which removes it from the other action, or cancel.
- If a chord would get in the way of another shortcut (for example `Ctrl+Shift+S` alone and `Ctrl+Shift+S` then `Left`),
  it reports a conflict.
- If you use a key without `Ctrl` or `Alt`, it warns that "Without Ctrl/Alt the shortcut would intercept this key in the
  terminal", because then you could no longer type that key in a terminal.

**Example:** You prefer the browser's tab keys. Search for "New tab", click **+ Shortcut**, press `Ctrl+Shift+T`, and
click **Accept**. Do the same for "Close tab" with `Ctrl+Shift+W`. If you want to remove `Alt+T`, click its **×**.

### In the settings file

Shortcuts are stored in the `[keybindings]` table of `settings.toml`: one line per action, with a list of keys. A list
replaces the default keys of the action; an empty list `[]` turns the action off.

```toml
[keybindings]
"tab:new" = ["Ctrl+Shift+T"]
"tab:close" = ["Ctrl+Shift+W"]
"term:clear" = []
"block:split-left" = ["Ctrl+Shift+S ArrowLeft"]
```

Keys are written with `+` between the parts: `Ctrl+Shift+D`, `Alt+[`, `F2`. A chord is two combinations separated by a
space. In the file, some keys have long names: `ArrowLeft`, `ArrowRight`, `ArrowUp`, `ArrowDown`, `PageUp`, `PageDown`,
`Plus`, `Minus`, `Comma`, `Equal`, `Pause`. The action name of each action (for example `tab:new`) is shown in small
type under its name in the editor; the settings file lists all action names with their defaults as comments, and
[Reference](reference.md#action-names-for-keyboard-shortcuts) has the complete list.

Tangram Terminal reports invalid keys and conflicts (two actions with the same keys) as messages and keeps the last
valid shortcuts.

## Shortcuts and RDP blocks

An RDP block shows the desktop of a remote host. When it has the keyboard focus, each key goes either to the remote
session or to Tangram Terminal. By default:

- The keys for moving between blocks (**Focus …**), switching tabs (**Next tab**, **Previous tab**), **Magnify block**,
  and **Close block** stay with Tangram Terminal, so you can always leave the block. The same goes for **RDP full
  screen** (`Ctrl+Alt+Pause`).
- All other shortcuts go to the remote session, so `Alt+T`, `Alt+F`, and the others work in the remote programs as you
  expect.

You can decide per action. In *Settings › Keyboard shortcuts*, each action has an **RDP: session** or **RDP: Tangram
Terminal** button. Click it to switch. With **RDP: session**, the keys go to the remote session. With **RDP: Tangram
Terminal**, the action runs in Tangram Terminal and the keys do not reach the session.

In the settings file, this is the `[rdp_shortcuts]` table, with the values `"session"` and `"local"`:

```toml
[rdp_shortcuts]
"tab:new" = "local"
```

Every RDP connection can also send the navigation keys to the session; see
[Keys that stay with Tangram Terminal](rdp.md#keys-that-stay-with-tangram-terminal).

## See also

- [Settings](settings.md)
- [Blocks, tabs, and windows](blocks-tabs-windows.md)
- [Terminals](terminals.md)
- [Remote desktop (RDP)](rdp.md)
