# Terminals

A terminal block runs a shell: Windows PowerShell, Command Prompt, Git Bash, bash, zsh, or any program you choose. This
chapter explains how to start local shells, how shell profiles work, how to run a shell as administrator, how to find,
copy, and paste text, and how to type into several terminals at once. Terminals on SSH hosts and in WSL distributions
are covered in [SSH](ssh.md), [WSL](wsl.md), and [Remote helper](remote-helper.md).

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

## Start a terminal

You can open a terminal in several ways:

- Press `Alt+N` to open a new terminal on the same connection as the active block. From a local terminal, it starts
  in the same folder; from a terminal on an SSH host or in WSL, it starts a new shell on that connection in the home
  folder, because only local shells pass on their folder.
- Press `Alt+G` or click **Terminal** in the [sidebar](interface.md#the-sidebar) to choose a shell or a connection from
  a list (see below).
- Split the active block with `Alt+D` (new block on the right) or `Alt+Shift+D` (new block below). See
  [Blocks, tabs, and windows](blocks-tabs-windows.md).
- In an empty tab, press `Alt+N` or click the start action **New terminal**.

### Choose a shell

`Alt+G` opens a list of everything you can start: your local shells, your WSL distributions (Windows), and your SSH and
RDP connections. Type to filter the list, use `Up` and `Down` to move, and press `Enter` to open the selected entry;
`Esc` closes the list. A line at the bottom of the list names these keys. The chosen shell opens in a new block, by
default in the tab of its connection; see
[Always open new blocks in tabs](blocks-tabs-windows.md#always-open-new-blocks-in-tabs). The default shell is marked
**Default**.

![The list for choosing a shell, with the local shells, each one also as administrator, and Windows PowerShell marked Default](images/terminals-picker.png)

On Windows, the local shells are:

| Shell | Notes |
|---|---|
| **Windows PowerShell** | PowerShell 5.1, the default shell |
| **PowerShell 7** | Listed only if it is installed |
| **Command Prompt** | `cmd.exe` |
| **Git Bash** | Listed only if Git for Windows is installed |

Every shell also appears as "… as administrator"; see [Shells as administrator](#shells-as-administrator-windows). WSL
distributions are listed under their own heading; see [WSL](wsl.md).

On Linux, the list shows your login shell and the shells of `/etc/shells`.

> **Note**
> The list also understands what you type: `user@host:port` connects to a new SSH target, a plain host name that
> matches nothing in the list connects to that host, and `rdp://host` opens a new remote desktop. See
> [Connections](connections.md).

## Shell profiles

A **profile** describes how a shell is started: the program, its arguments, the start folder, and extra environment
variables. Tangram Terminal finds your shells and creates the built-in profiles for them. You can change them, add your
own, and choose which one is the default.

Open **Settings** (`Ctrl+,`) and choose **Shells**.

![The Shells section of the settings with the built-in profiles and the default marked](images/terminals-shell-profiles.png)

The section lists all profiles with chips such as **built-in**, **customized**, **custom profile**, and **Default**. For
each profile you can:

| Button | What it does |
|---|---|
| **Make default** | New terminals (for example from `Alt+N` in an empty tab) start with this profile. This is the setting **Default shell** (`shell.default`). |
| **Customize** | Creates your own copy of a built-in profile with the same ID. It replaces the built-in profile. Deleting the customization brings the built-in profile back. |
| **Edit** | Changes one of your own profiles or customizations. |
| **Delete** | Deletes your own profile or customization after a confirmation. You cannot delete built-in profiles. |

**New profile** opens a form:

![The form for a new shell profile with the fields ID, Name, Program, Arguments, Folder, and Environment](images/terminals-profile-form.png)

| Field | What it is for |
|---|---|
| **ID** | A short name without spaces or quotation marks, for example `pwsh-admin`. A profile with the ID of a built-in profile replaces it. |
| **Name** | The name shown in lists and block headers. Empty: the ID. |
| **Program** | A program name that is found in `PATH`, or a full path. On Windows, Tangram Terminal looks for a name only in the folders of `PATH` that are full paths and then in the Windows system folder (`System32`), never in the current folder. |
| **Arguments** | One argument per line. |
| **Folder** | The start folder. Empty: your user folder. |
| **Environment** | Additional variables, one `NAME=value` per line. |
| **Always as administrator** | Windows only: every block with this profile starts elevated. Windows asks for confirmation at every start. |

Your profiles are stored in `settings.toml` as `[[shell.profiles]]` entries, so you can also edit them manually; see
[Settings](settings.md#shells).

**Example:** Add a profile **Build shell** that starts PowerShell 7 in your project folder with a variable set. Click
**New profile**, enter the ID `build`, the name `Build shell`, the program `pwsh`, the folder `C:\work\project`, and the
environment line `CONFIGURATION=Release`. Then choose **Build shell** from the `Alt+G` list whenever you need it, or
click **Make default** to use it for all new terminals.

## Shells as administrator (Windows)

A local shell can run with administrator rights, while Tangram Terminal itself keeps running without them. There are
three ways to start one:

- In the connection picker (`Alt+G`), choose an entry that ends with "as administrator", for example **Windows
  PowerShell as administrator**.
- Turn on **Always as administrator** in a shell profile. Every terminal with that profile starts elevated.
- Open the block menu (☰ in the block header) of a local terminal and choose **New terminal here as administrator**. The
  new terminal starts in the same folder.

Windows asks for your confirmation (the UAC prompt) every time. If you decline, the block shows "[UAC prompt declined] –
Enter asks again"; press `Enter` to try again.

A block that runs as administrator shows a red **Administrator** chip in its header. When you restart Tangram Terminal,
such a block does not ask for elevation at once. It shows "Admin rights needed" and waits: click into the block or press
`Enter`, and Windows asks again.

> **Note**
> Shells as administrator do not exist on Linux. Use `sudo` or `su` in the shell instead.

## Shell integration

With **shell integration**, your shell tells Tangram Terminal which folder it is in each time it shows the prompt. This
is what makes a split or a new terminal start in the same folder, and what brings a terminal back in the right folder
after a restart. It also puts the `tt` command on the `PATH` of your local shells; see
[Remote helper](remote-helper.md).

Shell integration works with PowerShell, Command Prompt, and Git Bash on Windows, and with bash and zsh on Linux. It
does not replace your prompt or your profile files; your own prompt stays as it is. Other programs start unchanged. The
setting **Shell integration** (`terminal.shell_integration`) turns it off; the change applies to terminals you start
afterward.

The setting **Prompt marks (detection of running commands)** (`terminal.prompt_marks`) adds invisible marks around every
command. With them, Tangram Terminal knows reliably whether a command is still running when you close a terminal; see
[Closing a terminal](#closing-a-terminal). Prompt marks work in PowerShell and bash. Turning them off makes PowerShell
start about 50 ms faster.

## Find text

Press `Alt+F` to search the output of the active terminal, including the scrollback. A search bar opens in the top-right
corner of the block. All matches are highlighted as you type, and the counter shows the current match and the number of
matches.

![The search bar in the top-right corner of a terminal with several highlighted matches](images/terminals-find.png)

| To … | Do this |
|---|---|
| Go to the next match | `Enter` or `F3` |
| Go to the previous match | `Shift+Enter` or `Shift+F3` |
| Search with a regular expression | Click **.\*** or press `Alt+R` |
| Match upper and lower case exactly | Click **Aa** or press `Alt+C` |
| Close the search | `Esc` or the **×** button |

An invalid regular expression is reported as "Invalid expression".

## Select, copy, and paste

Select text with the mouse: drag over it, double-click to select a word, or triple-click to select a line. Hold
`Alt` while dragging to select a rectangle.

Copy with `Ctrl+Shift+C`. As a convenience, `Ctrl+C` also copies when text is selected; without a selection it
interrupts the running program as usual. If you want `Ctrl+C` to always go to the shell, turn off **Ctrl+C copies a
selection** (`terminal.ctrl_c_copies`). To copy as soon as you select, turn on **Copy on select**
(`terminal.copy_on_select`, off by default).

Paste with `Ctrl+V`, `Ctrl+Shift+V`, `Shift+Ins`, or a right-click in the terminal.

Programs that use the mouse, such as `htop` or `vim` with mouse support, receive your clicks. Hold `Shift` while you
click or drag to select text instead.

### Paste protection

A line break in pasted text can run a command at once. Before text with line breaks or control characters is pasted,
Tangram Terminal shows it and asks:

![The Confirm paste dialog with the number of lines and characters, the text to paste, and three buttons](images/terminals-paste-confirm.png)

| Button | What it does |
|---|---|
| **Paste** | Pastes the text as it is. |
| **Paste as one line** | Replaces the line breaks with spaces, so nothing runs before you press `Enter`. |
| **Cancel** | Pastes nothing. This is the default; `Enter` or `Esc` chooses it. |

The dialog names the target block, counts the lines and characters, and marks control characters (they are not pasted).
For a very long text, it shows only the beginning but pastes all of it. You can turn the dialog off with **Paste
protection (confirm multi-line paste)** (`terminal.paste_protection`).

## Scroll and clear

Scroll with the mouse wheel or with the keys `Shift+PgUp` and `Shift+PgDn` (one page), `Shift+Home` (start of the
history), and `Shift+End` (back to the bottom). The setting **Scrollback lines** (`terminal.scrollback_lines`) sets how
many lines you can scroll back to (10,000 by default).

`Alt+K` clears the terminal.

## Typing into several terminals (Multiexec)

**Multiexec** sends every key you type to all terminals of the active tab at once, so you can run the same command on
many remote hosts. It works for local terminals, SSH and WSL terminals, and RDP blocks.

Turn it on in the active tab with the **Multiexec** widget in the sidebar, with *☰ menu › Multiexec on/off* (☰ is the
app menu in the tab bar), or with **Multiexec on/off** in the context menu of the tab. You can also bind a key to it
(action **Multiexec on/off**, no default key).

![A tab with three terminals in Multiexec mode: colored frames, Multi chips in the block headers, and the Multiexec area in the status bar](images/terminals-multiexec.png)

While Multiexec is on:

- Every terminal and RDP block of the tab takes part and has a colored frame and a **Multi** chip in its header. The tab
  is marked with the same color.
- Click the **Multi** chip of a block to exclude it for now; click it again to take it back. Turning Multiexec off
  forgets the exclusions.
- New terminals you open in the tab join at once.
- A block that cannot take input right now (its program has ended, the connection is down or still being made, or a
  question such as a password is open) shows **Multi · waiting**. It receives the keys as soon as it is ready again.
- The status bar shows "Multiexec: 3 blocks", or "Multiexec: 2 of 3 blocks" if some are waiting or excluded.
- Only the keyboard is spread, never the mouse or scrolling. Keys go to all blocks only while one of the participating
  blocks has the focus.
- System keys such as `Win` and `Alt+Tab` stay with the block that has the focus.

Pasting is never spread by accident. Click **Paste to all** in the status bar to paste the clipboard into all
participants that are not waiting (the paste protection asks first if the text needs it). Click **End** to turn
Multiexec off.

Multiexec lasts only while the program runs; after a restart, it is off.

**Example:** You want to update three servers. Connect to `web-01`, `web-02`, and `db-01` in one tab (see
[Connections](connections.md) and the button **Open all**), turn on Multiexec, type `sudo apt update` once, and press
`Enter`. All three shells run it. If `db-01` asks for a password first, it shows **Multi · waiting** until you answer.

## When a shell ends

When the program in a terminal ends, the block stays open so that you can read the output. It shows a line such as
"[Process ended, code 0]" and a chip **ended**. Press `Enter` or click the **Restart** button in the header to start the
shell again. If the program cannot be started at all, the block shows the chip **start failed** and a message such as
"Error: “pwsh” could not be started (…)". `Enter` or **Restart** tries again. You can correct the profile in the
settings; see [A shell does not start](troubleshooting.md#a-shell-does-not-start).

For a terminal on a remote host, the block shows "[Session ended] – Enter: new session" or "[Connection lost] – Enter:
reconnect". See [SSH](ssh.md).

## Closing a terminal

When you close a terminal block, a tab, or a window, Tangram Terminal can ask first, so you do not lose a running
program by accident. The setting **Ask before closing a terminal** (`window.confirm_close_terminal`) has three values:

| Value | Meaning |
|---|---|
| **Never** | Close without asking. |
| **When a program is running** | Ask only if the shell is still running a program or a command (the default). |
| **Always** | Always ask. |

The question lists the running programs. A terminal whose shell has already ended never asks. Other blocks may ask for
their own reasons, for example for unsaved files or running file transfers.

## Restored text

At the next start, Tangram Terminal restores your windows, tabs, and blocks, and shows the previous text of each
terminal above a line such as "── restored 12/13 16:05 ──". A new shell starts below that line, in the same folder if
shell integration is on. Remote terminals reconnect; see [SSH](ssh.md#disconnect-and-reconnect). You can turn this off
with **Restore session** (`window.restore_session`); see
[Blocks, tabs, and windows](blocks-tabs-windows.md#restore-the-session).

## Network folders (Windows)

If a terminal would start in a network folder (for example a `\\server\share` path from the saved state), Tangram
Terminal first asks "Start in the network folder …?" because Windows has to connect to the server for this. Choose
**Start there** or **Start in the home folder**. The question grows and shrinks with the global zoom (**Zoom in** and
**Zoom out** in the app menu); see [Zoom](blocks-tabs-windows.md#zoom).

## Display

| Setting | What it does |
|---|---|
| **Font family** (`terminal.font_family`) | The terminal font. Default: Hack Nerd Font Mono, which is included. If the font is not installed, a message names the font that is used instead. |
| **Font size** (`terminal.font_size`) | In points, 14 by default. |
| **Line height** (`terminal.line_height`) | A factor of the font size, 1.0 by default. |
| **Color scheme** (`terminal.theme`) | See [Appearance](appearance.md#color-schemes). |
| **Cursor shape** (`terminal.cursor_shape`) | **Block** (default), **Underline**, or **Bar**. |
| **Blinking cursor** (`terminal.cursor_blink`) | On by default. |

To make the text of one block larger or smaller, hold `Ctrl` and turn the mouse wheel over it. The block header then
shows the percentage. See [Zoom](blocks-tabs-windows.md#zoom).

The terminal understands the usual escape sequences: 256 colors and true color, the alternate screen of programs like
`vim` and `htop`, mouse reporting, bracketed paste, the window title, Unicode including emoji and wide characters, and
box-drawing characters.

## The `tt` command

In every local terminal, the command `tt` is available. `tt view`, `tt edit`, `tt monitor`, and `tt procs` open a file,
the system overview, or the process list in a block. They are described in [Remote helper](remote-helper.md) and in
[Editor and viewers](editor-and-viewers.md).

## See also

- [Blocks, tabs, and windows](blocks-tabs-windows.md)
- [Settings](settings.md)
- [SSH](ssh.md) and [WSL](wsl.md)
- [Keyboard shortcuts](keyboard-shortcuts.md)
