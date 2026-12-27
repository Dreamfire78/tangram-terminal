# Getting started

This chapter shows how to get Tangram Terminal running: download, first start, language, where your data is kept,
portable mode, updates, and removal. It takes about five minutes.

## Download and installation

Tangram Terminal needs no installer. Each system gets a single program file that you can put anywhere, for
example in a folder of your user, on a network share, or on a USB stick.

### Windows

1. Download `tangram-<version>-windows-x64.zip` from the Releases page of the project.
2. Check the download against the SHA256 value in the release notes, for example in PowerShell:

   ```
   Get-FileHash .\tangram-<version>-windows-x64.zip
   ```

3. Unpack the ZIP into a folder of your choice. It contains `tangram.exe`, the license (`LICENSE`), and
   the licenses of the libraries used (`THIRD-PARTY-NOTICES.md`).
4. Run `tangram.exe`.

### Linux

1. Download `tangram-<version>-x86_64-linux.tar.gz` from the Releases page of the project.
2. Check it against the SHA256 value in the release notes:

   ```
   sha256sum tangram-<version>-x86_64-linux.tar.gz
   ```

3. Unpack it and start the program:

   ```
   tar xzf tangram-<version>-x86_64-linux.tar.gz
   ./tangram
   ```

   The archive keeps the execute permission. You can move the file anywhere, for example to `~/.local/bin`.

The program does not add itself to the application menu of your desktop. If you want an entry there, open the
settings (`Ctrl+,`), go to *Settings › System*, and click **Create menu entry**. **Update menu entry** fixes the
entry after you move the program file; **Remove menu entry** deletes it again. The entry is written to your user
folder (`~/.local/share/applications`).

### Requirements

| System | Requirements |
|---|---|
| Windows | 64-bit Windows; tested on Windows 11 |
| Linux | x64 with glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36, or newer), a graphical session with Wayland or X11 |

On Linux, the program loads the usual desktop and graphics libraries when it starts; a normal GNOME or KDE desktop
has them all. Without a graphics driver, it draws in software. Two optional services make it more comfortable:

- a keyring with the Secret Service interface (GNOME Keyring, KWallet, and others) for passwords you let the
  program remember, and
- `xdg-desktop-portal` for the file dialogs of your desktop (upload, download, and save as).

Without a keyring, the program asks for passwords every time; without the portal, it reports that file dialogs are
not available.

> **Note**
> The Linux version was tested on Kubuntu (KDE Plasma, Wayland) and in WSLg. GNOME has not been tested yet.

## Start Tangram Terminal

When you start Tangram Terminal for the first time, it opens one window with an empty tab. The window fits on your
monitor. The tab offers start actions: **New terminal**, **Shell or connection …**, **Connections**, **Directory**, and
**Settings**, each with its key.

![Tangram Terminal right after the first start: an empty tab with the start actions in the middle, the sidebar on the right, and the status bar at the bottom](images/first-start.png)

Press `Alt+N` (or click **New terminal**) to open a terminal: on Windows this is Windows PowerShell, on Linux your
login shell. A few keys get you going:

| Keys | Action |
|---|---|
| `Alt+N` | Open a terminal; if a terminal is active, the new one uses the same connection (and the same folder, if that terminal is local) |
| `Alt+G` | Choose a shell or connection (local shells, WSL, SSH, and RDP) for a new block; each remote connection gets a tab of its own |
| `Alt+T` | Open a new tab |
| `Ctrl+,` | Open the settings |
| `Ctrl+Shift+Left` / `Right` / `Up` / `Down` | Move the focus to the block next to the current one |

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

The buttons in the **sidebar** on the right open further blocks: another terminal, a folder, the connections, a
remote desktop, system charts, or the process list. [A tour of the interface](interface.md) explains every part of
the window.

When you close Tangram Terminal and start it again, your windows, tabs, and blocks come back, including the text of
the terminals. To turn this off, use **Restore session** (`window.restore_session`) in *Settings › Window*.

### Starting it a second time

If Tangram Terminal is already running and you start it again (for example from the Start menu or by double-clicking
it), the setting **Start while Tangram Terminal is running** (`window.second_start`) decides what happens:

| Choice | What happens |
|---|---|
| **Bring the running window to the front** (default) | The window you used last comes to the front |
| **New window of the running instance** | The running program opens another window; it is saved and restored with the others |
| **Second instance (read-only)** | A second, independent program starts; it saves nothing (no session, no layout) |

## Choose the language

The interface, the error messages, and the output on the command line are available in English and German. At the
first start, Tangram Terminal follows the display language of Windows: German if Windows shows German, English in
every other case. On Linux, it follows the language of your session (`LC_ALL`, `LC_MESSAGES`, or `LANG`).

To choose the language yourself:

1. Press `Ctrl+,` to open the settings.
2. Go to *Settings › Window* and pick **Language** (`window.language`): **Automatic (system language)**, **Deutsch**, or
   **English**.

The change takes effect at once in all open windows; you do not need to restart.

## Where your data is kept

Tangram Terminal keeps its settings and its state in two folders of your user account:

| What | Windows | Linux |
|---|---|---|
| Settings (`settings.toml`), your connections (`connections.toml`), the list of linked connection files, sidebar widgets, log view rules, color schemes, app themes, saved workspaces and tabs, and trusted RDP certificates | `%APPDATA%\tangram` | `~/.config/tangram` (or `$XDG_CONFIG_HOME/tangram`) |
| State: windows, tabs, and blocks of the last session, log files | `%LOCALAPPDATA%\tangram` | `~/.local/state/tangram` (or `$XDG_STATE_HOME/tangram`) |
| Passwords you chose to remember | Windows Credential Manager | the keyring of your desktop |
| Helper on SSH hosts (only if you allow it) | `~/.tangram` on the remote host | `~/.tangram` on the remote host |

The About dialog shows the folders in use: open the app menu (☰ in the tab bar) and choose
**About Tangram Terminal**.

![The About dialog with version, license, the configuration and data folders, and the note "No telemetry, no network access"](images/about.png)

The app menu also has *☰ menu › Configuration › Open settings file* (opens `settings.toml` in your default editor)
and *☰ menu › Configuration › Open configuration folder*. All files are plain text; changes you make in an editor
take effect as soon as you save them. See [Settings](settings.md) and [Reference](reference.md) for the details.

If a configuration file contains an error, Tangram Terminal still starts: it uses the default values for what it
cannot read and shows a message with the file and the line. If you break a file while the program is running, it
keeps the last valid configuration until you fix the file. See [Troubleshooting](troubleshooting.md).

> **Tip**
> To keep everything in one folder of your choice, set the environment variable `TANGRAM_HOME` before you start the
> program. Settings then live in `<TANGRAM_HOME>\config` and the state in `<TANGRAM_HOME>\state`
> (`<TANGRAM_HOME>/config` and `<TANGRAM_HOME>/state` on Linux).

## Portable mode

In portable mode, Tangram Terminal keeps all its data next to the program, for example on a USB stick, and does not
touch the folders of your user account.

1. Create an empty file called `portable.txt` in the folder of the program (next to `tangram.exe` on Windows,
   next to `tangram` on Linux).
2. Start the program.

From then on, it uses a folder called `data` next to the program file (`data/config` and `data/state`). The About
dialog says "Portable mode" and shows the data folder.

What changes in portable mode:

- **SSH host keys.** They are kept in the program's own `known_hosts` file in `data/config` instead of
  `~/.ssh/known_hosts`.
- **Remembered passwords.** They still go to the Windows Credential Manager or the keyring of the account on this
  computer; they do not travel with the folder. Leave **Remember password** off if the program should leave nothing
  behind on the computer.
- **Menu entry (Linux only).** If you create one, it is still written to your user folder.

To go back to the normal mode, delete `portable.txt`. The data in `data` is not moved automatically.

## Update to a new version

Tangram Terminal never checks for updates on its own and never downloads anything. To update:

1. Download the new version as described in [Download and installation](#download-and-installation).
2. Quit Tangram Terminal (*☰ menu › Quit*).
3. Replace the program file (`tangram.exe` or `tangram`) with the new one.
4. Start the program again.

Your settings, connections, and the last session stay, because they are kept outside the program file. In portable
mode, keep `portable.txt` and the `data` folder next to the new program file.

The helper on your SSH hosts is part of the program. After an update, Tangram Terminal notices the other version on
each host the next time you connect and replaces it (or asks first, depending on the connection settings); see
[Remote helper](remote-helper.md).

> **Note**
> To see which version you have, open the About dialog or run `tangram --version` or `tangram -V`
> (`tangram.exe --version` on Windows).

## Uninstall

1. On Linux, if you created a menu entry: *Settings › System › Remove menu entry*.
2. Quit the program and delete the program file (on Windows the folder with `tangram.exe`).
3. If you want to remove your settings as well, delete the folders listed in
   [Where your data is kept](#where-your-data-is-kept) (in portable mode the `data` folder).
4. Remembered passwords stay in the Windows Credential Manager or the keyring until you delete them there or, before
   uninstalling, in *Settings › Secrets*. You can remove the helper from SSH hosts in the Connections block; see
   [Remote helper](remote-helper.md).

## See also

- [A tour of the interface](interface.md)
- [Terminals](terminals.md)
- [Connections](connections.md)
- [Settings](settings.md)
