# Installation and portable mode

## Install

Tangram Terminal needs no installer. It is a single program file for each system.

### Windows

1. Download the ZIP from the [Releases](../../../releases) page and unpack it anywhere.
2. Check the download against the SHA256 value in the release notes (for example with `Get-FileHash`).
3. Run `tangram.exe`.

To see the version, run `tangram.exe --version` or open the About dialog from the app menu (the ☰ button in the tab
bar).

### Linux

1. Download `tangram-<version>-x86_64-linux.tar.gz` from the [Releases](../../../releases) page.
2. Check the download against the SHA256 value in the release notes (`sha256sum <file>`).
3. Unpack it and start the program:

   ```
   tar xzf tangram-<version>-x86_64-linux.tar.gz
   ./tangram
   ```

   The archive keeps the execute permission. You can move the file anywhere, for example to `~/.local/bin`.

Requirements:

- x64 and glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36 or newer.
- A graphical session with Wayland or X11. The program loads the system libraries it needs (xkbcommon, Wayland or
  X11, Vulkan or EGL with Mesa) when it starts; a normal GNOME or KDE desktop has them all. Without a GPU driver the
  program draws in software.
- Optional: a Secret Service (keyring) for remembered passwords and `xdg-desktop-portal` with a backend for your
  desktop for the file dialog, see below. Normal GNOME and KDE installations usually include both.

The program was tested on Kubuntu (KDE Plasma, Wayland) and in WSLg. GNOME has not been tested yet.

The program has no desktop file. To add it to the application menu, open the settings (section *System*) and click
**Create menu entry**; **Remove menu entry** deletes it again. The entry is written to your user folder
(`~/.local/share/applications`) and starts the program from where it is at that moment; click **Update menu entry**
after moving the file.

To see the version, run `./tangram --version` or open the About dialog from the app menu.

## Where the data lives

| What | Windows | Linux |
|---|---|---|
| Settings (`settings.toml`), own connections (`connections.toml`), color schemes, trusted RDP certificates | `%APPDATA%\tangram` | `~/.config/tangram` (or `$XDG_CONFIG_HOME/tangram`) |
| State (window layout, logs) | `%LOCALAPPDATA%\tangram` | `~/.local/state/tangram` (or `$XDG_STATE_HOME/tangram`) |
| Passwords you chose to remember | Windows Credential Manager | Secret Service (keyring) of your desktop |
| Helper on SSH servers | `~/.tangram` on the server | `~/.tangram` on the server |

The app menu has **Open configuration folder** and **Open settings file**. The About dialog shows the folders in use.
Setting the environment variable `TANGRAM_HOME` moves all folders to `<TANGRAM_HOME>\config` and
`<TANGRAM_HOME>\state` (on Linux `<TANGRAM_HOME>/config` and `<TANGRAM_HOME>/state`).

## Portable mode

Create an empty file called `portable.txt` next to the program (`tangram.exe` on Windows, `tangram` on Linux). From
then on the program keeps everything in a folder called `data` next to the executable (`data/config`, `data/state`)
and does not touch the standard folders above. The About dialog says "Portable mode" and shows the data folder.

In portable mode host keys of SSH servers are kept in the program's own `known_hosts` file (`data/config`) instead of
`~/.ssh/known_hosts`. Passwords that you let the program remember stay in the Windows Credential Manager or the
keyring of your account on this computer; they do not move with the folder. Leave "Remember password" off if the
program should leave nothing on the computer. On Linux the menu entry is an exception: if you create it, it is
written to your user folder even in portable mode.

To go back to the normal mode, delete `portable.txt`. The data in `data` is not moved automatically.

## Remembered passwords on Linux

Passwords are stored through the Secret Service interface of your desktop (GNOME Keyring, KWallet and other
implementations). If the keyring is locked, your desktop asks you to unlock it. If no keyring service is running
(for example on a minimal window manager or in an SSH session), the program cannot remember passwords: it asks
each time, and the settings page for secrets says that no store is available. The program never keeps passwords in
a file of its own.

## File dialog on Linux

Choosing files and folders (upload, download, save as) uses the file dialog of your desktop through
`xdg-desktop-portal`. If no portal is running, the program reports that file dialogs are not available.

## Privacy

There is no telemetry and no update check. The program connects only to the SSH and RDP targets you open.

## Uninstall

Delete the program file (on Windows the folder with `tangram.exe`) and, on Linux, the menu entry first if you
created one. Delete the folders in the table above if you want to remove the settings.
