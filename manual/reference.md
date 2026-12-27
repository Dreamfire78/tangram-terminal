# Reference

This chapter collects the facts you look up rather than read: the folders and files of Tangram Terminal, the
command line, the `tt` command, and the names of the actions for keyboard shortcuts. The other chapters explain how
to use them.

## Folders

Tangram Terminal keeps its data in two folders: the **configuration folder** (your settings and everything you
create) and the **state folder** (what the program remembers by itself). Where they are depends on how you run it:

| Mode | Configuration folder | State folder |
|---|---|---|
| Windows | `%APPDATA%\tangram` | `%LOCALAPPDATA%\tangram` |
| Linux | `~/.config/tangram` (or `$XDG_CONFIG_HOME/tangram`) | `~/.local/state/tangram` (or `$XDG_STATE_HOME/tangram`) |
| `TANGRAM_HOME` is set | `<TANGRAM_HOME>\config` | `<TANGRAM_HOME>\state` |
| Portable mode (`portable.txt` next to the program) | `data/config` next to the program | `data/state` next to the program |

On Linux, the program creates the files in these folders so that only your user account can read them.

`TANGRAM_HOME` takes precedence over portable mode, and portable mode over the standard folders. The About dialog
(*☰ menu › About Tangram Terminal*; ☰ is the app menu in the tab bar) shows the folders in use;
*☰ menu › Configuration › Open configuration folder* opens the first one. See
[Where your data is kept](getting-started.md#where-your-data-is-kept) and
[Portable mode](getting-started.md#portable-mode).

Outside these folders, Tangram Terminal uses:

| What | Where |
|---|---|
| Remembered passwords and named secrets | Windows Credential Manager, or the keyring of your Linux desktop (even in portable mode) |
| SSH hosts and host keys | `~/.ssh/config` (read-only) and `~/.ssh/known_hosts`; in portable mode its own `known_hosts` in the configuration folder |
| The helper on an SSH host (only if you allow it) | `~/.tangram` in your home folder on that host |

## Files in the configuration folder

All files are plain text. Tangram Terminal notices when you save one of them in an editor and applies the change at
once, without a restart. If a file has an error, it keeps the last valid configuration and shows a message; see
[Troubleshooting](troubleshooting.md#a-configuration-file-has-an-error).

| File or folder | Content | Edited in the program in |
|---|---|---|
| `settings.toml` | All settings, including `[keybindings]` and `[rdp_shortcuts]`; every setting is listed with its default value as a comment | [Settings](settings.md), [Keyboard shortcuts](keyboard-shortcuts.md) |
| `connections.toml` | Your own SSH, RDP, and WSL connections and the changes you made to hosts of `~/.ssh/config` and to connections of connection files; never passwords | The Connections block; see [The file `connections.toml`](connections.md#the-file-connectionstoml) |
| `connection-files.toml` | The linked connection files of a team (`[[file]]`) and the targets that passwords are bound to (`[[password_target]]`) | *Settings › Connections › Connection files*; see [Connection files for a team](connections.md#connection-files-for-a-team) |
| `widgets.toml` | The buttons of the sidebar | *Settings › Sidebar*; see [Appearance](appearance.md) |
| `logview.toml` | Which files open as a log (sections `[[open]]`), your own log levels (sections `[[level]]`), and the highlighting rules of the log view (sections `[[rule]]`) | *Settings › Log view*; see [Editor and viewers](editor-and-viewers.md) |
| `themes/<name>.toml` | Your own color schemes for terminals | *Settings › Color schemes*; see [Appearance](appearance.md) |
| `app-themes/<name>.toml` | Your own app themes (colors of the interface) | *Settings › App theme*; see [Appearance](appearance.md) |
| `workspaces/`, `tabs/` | Saved workspaces and saved tabs | *☰ menu › Save workspace as …*; see [Blocks, tabs, and windows](blocks-tabs-windows.md) |
| `rdp_known_hosts.toml` | Certificates of RDP servers you trusted | The certificate question of an RDP block; see [Remote desktop (RDP)](rdp.md#server-certificates) |
| `key_paths.toml` | Key files on other computers that you allowed to open (`approved`), and the key files that an import entered (`imported`) | The key file question of an SSH block; see [SSH](ssh.md#a-key-file-on-another-computer) |
| `known_hosts` | SSH host keys, only in portable mode | The host key question; see [SSH](ssh.md#host-keys) |

Files that do not exist yet are created when you first change something in the program. To start over with the
defaults, quit Tangram Terminal and delete or rename the file.

## Files in the state folder

The state folder holds what Tangram Terminal writes by itself. You normally never need to touch it.

| File | Content |
|---|---|
| `session.json` | Windows, tabs, and blocks of the last session; `session.json.bak` is the previous version |
| `session.json.broken-<time>` | A session file that could not be read and was set aside (see [Troubleshooting](troubleshooting.md#the-last-session-did-not-come-back)) |
| `scrollback/` | The text of the terminals of the last session |
| `crash.log` | Details of a crash, if the program ever ended unexpectedly |
| `gpu.txt` | The graphics adapter in use, rewritten at every start |
| `gpu-errors.log` | Errors of the graphics adapter, if there were any |
| `tt-switch.log` | Why no remembered password was typed in for `tt sudo` or `tt su` (never the password) |
| `rdp_licenses.toml` | Client licenses that RDP servers handed out |

Other files and folders in it are used internally and are rebuilt when they are missing.

## Environment variables

| Variable | Effect |
|---|---|
| `TANGRAM_HOME` | Keeps the configuration and the state below this folder (see [Folders](#folders)) |
| `XDG_CONFIG_HOME`, `XDG_STATE_HOME` | On Linux, the base of the standard folders |
| `LC_ALL`, `LC_MESSAGES`, `LANG` | On Linux, the language when **Language** is **Automatic**; on an SSH host, the language of the `tt` messages |

## The `tangram` command line

You can start the program with arguments, for example from a shortcut, a script, or a file manager. On Windows, the
program file is `tangram.exe`.

| Command | What it does |
|---|---|
| `tangram` | Starts Tangram Terminal; if it is running already, the setting **Start while Tangram Terminal is running** (`window.second_start`) decides what happens |
| `tangram view <path>` | Opens a folder in a Directory block or a file in a file block, in the window you used last |
| `tangram edit <file>` | Opens a file in the editor; a file that does not exist yet is created when you save |
| `tangram monitor` (or `tangram mon`) | Opens the System block of this computer |
| `tangram procs` (or `tangram ps`) | Opens the Processes block of this computer |
| `tangram --version` (or `-V`) | Prints the version |
| `tangram help` (also `-h`, `--help`, `/?`) | Prints the help |

If Tangram Terminal is not running, `view`, `edit`, `monitor`, and `procs` start it first. A relative path is taken
from the folder the command runs in. Put paths with spaces in quotes.

## The `tt` command

`tt` works in the shells that Tangram Terminal starts: in local terminals, and in SSH terminals with a
[durable session](remote-helper.md#durable-sessions). It always refers to the computer or SSH host whose shell you
type it in. The full description is in [The `tt` command](remote-helper.md#the-tt-command).

| Command | What it does |
|---|---|
| `tt view <path>` | Opens a folder in a Directory block, or a file by its type as a tab of a file block |
| `tt edit <file>` | Opens a file in the editor (a new file is created when you save) |
| `tt monitor` (or `tt mon`) | Opens the System block of that computer or SSH host |
| `tt procs` (or `tt ps`) | Opens the Processes block of that computer or SSH host |
| `command \| tt view` | Shows the output of a pipe live in a log view |
| `tt view -- command args …` | Runs the command and shows its output live; `tt` ends with the exit code of the command |
| `tt sudo [-u <user>]` | Opens a shell as another user with `sudo` (without `-u`: `root`) in which `tt` works; only in durable sessions |
| `tt su [<user>]` | The same with `su` |
| `tt help` (also `tt`, `-h`, `--help`, `-?`, `/?`) | Shows the help |
| `tt --version` (or `-V`) | Shows the version (on an SSH host, the version of the helper) |

Exit codes: `0` opened (or help shown), `1` error (path missing, Tangram Terminal not reachable, or block closed), `2`
wrong use; `tt view -- command` ends with the exit code of the command, `tt sudo` and `tt su` with that of the shell
they opened (`1` if the switch failed).

## Action names for keyboard shortcuts

In the `[keybindings]` and `[rdp_shortcuts]` tables of `settings.toml`, actions are identified by their action name,
which is shown in small type under each action in *Settings › Keyboard shortcuts*. The default keys are listed in
[Keyboard shortcuts](keyboard-shortcuts.md#all-shortcuts).

| Action name | Name in the Settings tab |
|---|---|
| `tab:new` | New tab |
| `tab:close` | Close tab |
| `tab:rename` | Rename tab |
| `tab:next` | Next tab |
| `tab:prev` | Previous tab |
| `tab:goto-1` … `tab:goto-9` | Go to tab 1 … 9 |
| `block:new` | New block |
| `block:split-right` | Split: right |
| `block:split-down` | Split: below |
| `block:split-left` | Split: left |
| `block:split-up` | Split: above |
| `block:close` | Close block |
| `block:shell` | Choose shell |
| `block:connections` | Open connections |
| `block:directory` | Open directory |
| `block:system` | Open system |
| `block:processes` | Open processes |
| `block:magnify` | Magnify block |
| `block:to-new-tab` | Move block to new tab |
| `block:rdp-fullscreen` | RDP full screen |
| `block:focus-1` … `block:focus-9` | Focus on block 1 … 9 |
| `block:focus-left` | Focus left |
| `block:focus-down` | Focus below |
| `block:focus-up` | Focus above |
| `block:focus-right` | Focus right |
| `block:zoom-in` | Block font larger |
| `block:zoom-out` | Block font smaller |
| `block:zoom-reset` | Reset block zoom |
| `block:file-tab-next` | Next file tab |
| `block:file-tab-prev` | Previous file tab |
| `block:file-tab-close` | Close file tab |
| `window:new` | New window |
| `window:fullscreen` | Full screen |
| `term:copy` | Copy |
| `term:paste` | Paste |
| `term:clear` | Clear terminal |
| `term:find` | Find |
| `term:scroll-top` | Scroll to top |
| `term:scroll-bottom` | Scroll to bottom |
| `term:page-up` | Page up |
| `term:page-down` | Page down |
| `app:zoom-in` | Zoom in |
| `app:zoom-out` | Zoom out |
| `app:zoom-reset` | Reset zoom |
| `app:quit` | Quit |
| `app:menu` | App menu |
| `app:sidebar` | Show/hide sidebar |
| `app:settings` | Settings |
| `conn:end-session` | End session |
| `conn:disconnect` | Disconnect |
| `tab:multiexec` | Multiexec on/off |
| `tab:arrange` | Arrange blocks automatically |
| `tab:distribute` | Distribute blocks onto tabs |
| `tab:merge` | Merge tabs |

## See also

- [Settings](settings.md)
- [Keyboard shortcuts](keyboard-shortcuts.md)
- [Remote helper](remote-helper.md)
- [Troubleshooting](troubleshooting.md)
