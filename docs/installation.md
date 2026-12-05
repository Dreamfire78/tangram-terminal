# Installation and portable mode

## Install

Tangram Terminal needs no installer.

1. Download the ZIP from the [Releases](../../../releases) page and unpack it anywhere.
2. Check the download against the SHA256 value in the release notes (for example with `Get-FileHash`).
3. Run `tangram.exe`.

The program is a single executable for Windows. To see the version, run `tangram.exe --version` or open the About
dialog from the app menu (the ☰ button in the tab bar).

## Where the data lives

| What | Folder |
|---|---|
| Settings (`settings.toml`), own connections (`connections.toml`), color schemes, trusted RDP certificates | `%APPDATA%\tangram` |
| State (window layout, logs) | `%LOCALAPPDATA%\tangram` |
| Passwords you chose to remember | Windows Credential Manager |
| Helper on SSH servers | `~/.tangram` on the server |

The app menu has **Open configuration folder** and **Open settings file**. The About dialog shows the folders in use.
Setting the environment variable `TANGRAM_HOME` moves all folders to `<TANGRAM_HOME>\config` and
`<TANGRAM_HOME>\state`.

## Portable mode

Create an empty file called `portable.txt` next to `tangram.exe`. From then on the program keeps everything in a
folder called `data` next to the executable (`data\config`, `data\state`) and does not touch `%APPDATA%` or
`%LOCALAPPDATA%`. The About dialog says "Portable mode" and shows the data folder.

In portable mode host keys of SSH servers are kept in the program's own `known_hosts` file (`data\config`) instead of
`~/.ssh/known_hosts`. Passwords that you let the program remember stay in the Windows Credential Manager of your account
on this computer; they do not move with the folder. Leave "Remember password" off if the program should leave nothing on the machine.

To go back to the normal mode, delete `portable.txt`. The data in `data` is not moved automatically.

## Privacy

There is no telemetry and no update check. The program connects only to the SSH and RDP targets you open.

## Uninstall

Delete the folder with `tangram.exe`, and the folders in the table above if you want to remove the settings.
