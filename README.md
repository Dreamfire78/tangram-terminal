<p align="center">
  <img src="assets/logo/tangram-256.png" alt="Tangram Terminal logo" width="128" height="128">
</p>

<h1 align="center">Tangram Terminal</h1>

<p align="center">
<strong>A terminal by admins, for admins.</strong><br>
Local shells (also as administrator), SSH, RDP, remote files and monitoring as tiled blocks in one window.<br>
Windows and Linux, one portable binary, written in Rust.
</p>

<p align="center">
<a href="../../releases/latest">Download the latest release</a>
</p>

![One tab with an SSH terminal, remote files, system charts, processes and a remote desktop](docs/images/overview.png)

## Why Tangram Terminal

- **Everything an admin needs in one window.** Local shells, SSH terminals, RDP desktops, remote files and remote
  monitoring (system charts and processes) sit side by side as tiles in one tab. No juggling of five tools.
- **Switch user in the file browser and in terminals.** "Run as" (sudo / su) works for the directory block and for
  terminals on remote hosts, so you browse and edit `/etc` as root next to your own session.
- **Shells as administrator** (Windows). Start any local shell elevated after a UAC prompt. Only that shell is
  elevated, marked by a red chip; Tangram Terminal itself keeps running without admin rights.
- **Edit remote files in place.** Open a file on an SSH host in the built-in editor (syntax highlighting, search and
  replace) and save it back to the server. Nothing to copy by hand.
- **Log views that follow a file.** Like `tail -F`, on this computer or on a remote host: filter by level, show or hide
  lines by text or regular expression with lines of context, and keywords in color. The highlighting rules are yours
  to change in `logview.toml`.
- **Bring your sessions along.** Sessions saved in PuTTY and SuperPuTTY show up right away, and an import takes over
  sessions of MobaXterm, PuTTY and SuperPuTTY; PuTTY keys (`.ppk`) work as they are.
- **Share connections in a team.** Link connection files from a network drive or a synchronized folder: everyone
  sees the same hosts, each file in a block of its own, and keeps user name, key and colors to themselves. Passwords
  are never taken from such a file.
- **One binary, on purpose.** A single program file, no installer and nothing else to install: easy to drop onto a
  jump server, an admin PC or a USB stick. The remote helper is inside it and is copied to a server only when you
  agree to it.
- **Portable mode.** Put an empty `portable.txt` next to the program and all data stays in the folder beside it.
- **Windows and Linux.** The same operation on both; on Linux with Wayland and X11.
- **Private by design.** No telemetry, no update check, only connections you open yourself. It works in isolated
  networks without waiting for the internet.

## Why "Tangram"?

A tangram is the old Chinese puzzle in which seven pieces are arranged into ever new figures. Tangram Terminal does
the same with your tools: terminals, files, monitoring and remote desktops are blocks that the built-in tiling layout
fits together into one workplace. You split, move, resize and undock them as the job requires.

## Features in detail

- **Tiled blocks and tabs.** Split, resize, move by drag and drop, magnify, undock into their own window, and arrange
  automatically. The layout survives a restart. Several windows and tabs with colors and icons. Save a whole
  workspace (all tabs of a window) or a single tab under a name and open it again later.
- **Terminals** on ConPTY (Windows) or a Unix pseudo-terminal (Linux): scrollback, search, selection and clipboard, Unicode and box drawing, configurable shells
  (PowerShell, Command Prompt, Git Bash, WSL and your own on Windows; your login shell and the shells of
  `/etc/shells` on Linux), color schemes, key bindings, paste protection and typing
  into all terminals of a tab at once (Multiexec).
- **SSH** with password, key or agent, a connection manager with tags (`#prod` filters, "Open all" opens every
  connection with a tag), `~/.ssh/config` support, jump hosts and host key checks.
- **Remote helper** (installed on request, per host): remote directory, system and process views, file transfer in
  both directions, the `tt view` / `tt edit` command in remote shells, and **durable sessions** that survive a lost
  connection or a restart.
- **`command | tt view`** shows the output of a command live in a log view, locally and on SSH hosts;
  `tt view -- command` shows stdout and stderr in different colors.
- **Shells as administrator** (Windows): start any local shell elevated after a UAC prompt, marked by a red
  chip, while Tangram Terminal itself keeps running without admin rights.
- **Linux desktop**: Wayland and X11, passwords in the Secret Service of your desktop, the file dialog of your
  desktop, system keys in RDP blocks where the desktop allows it.
- **Run as another user** (sudo / su) for terminals and file access on remote hosts.
- **RDP** blocks with a native client: NLA/TLS sign-in, keyboard, mouse, text clipboard, scaling, certificate pinning.
- **Directory block** with sorting, history, create, rename and delete, folder upload and download with progress and
  conflict handling.
- **Editor and viewers**: syntax highlighting, search and replace, Markdown preview, image view, CSV table view and
  a **log view** that follows a file, with a level filter, show/hide patterns and color rules. All of them also work
  on files of SSH hosts (with the helper); the editor saves back to the server. Besides UTF-8 and UTF-16 it reads
  and writes Windows-1252 and ISO-8859-1/-15 text files in their own encoding. A file block holds several files as
  tabs, and changed files can reload automatically.
- **System block** with CPU, memory, network and disk charts (total, one device or all devices) and a process list,
  locally and on remote hosts; `tt monitor` (`tt mon`) and `tt procs` (`tt ps`) open them from a shell.
- **Settings tab**, German and English interface, themes and fonts.

## Screenshots

![One tab with an SSH terminal, remote files, system charts, processes and a remote desktop](docs/images/overview.png)

*Everything in one tab: SSH shell, remote files, system charts and processes of the server, and a remote desktop.*

![A terminal as a normal user and as root, and a file browser as root](docs/images/run-as.png)

*Switch user: the same server as a normal user (top left, permission denied), as root (below) and a directory block as
root (right). The "as root" chips show who is who.*

![An editor with a shell script and a log view with a level filter](docs/images/editor-log.png)

*A script on the server in the editor and a log view that follows a file, filtered to errors and warnings, with colored
keywords.*

![Two local PowerShell blocks, one marked as administrator](docs/images/admin.png)

*Shells as administrator on Windows: the red "Administrator" chip marks the elevated shell, the rest stays normal.*

| SSH with remote blocks | RDP |
|---|---|
| ![A terminal, files and system information of a remote host](docs/images/ssh.png) | ![A remote desktop in a block](docs/images/rdp.png) |

![The settings](docs/images/settings.png)

## Download and installation

1. Download the file for your system from the [Releases](../../releases) page and check it against the SHA256
   value in the release notes.
2. **Windows**: unpack the ZIP anywhere and run `tangram.exe`.
   **Linux (x64)**: unpack the archive and run the program:

   ```
   tar xzf tangram-<version>-x86_64-linux.tar.gz
   ./tangram
   ```

There is no installer. For a portable setup, put an empty file called `portable.txt` next to the program; all data
then stays in a `data` folder beside it. Details: [Installation](docs/installation.md).

64-bit Windows (tested on Windows 11) and Linux x64 (glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36 or newer; Wayland
or X11) are supported. On Linux the program was tested on Kubuntu (KDE Plasma, Wayland) and in WSLg; GNOME has not
been tested yet.

## Documentation

The **[user manual](manual/README.md)** explains every feature from the user's point of view, with pictures. It is
also published as a website; the link is in the "About" box of this repository.

Short introductions:

- [Installation and portable mode](docs/installation.md)
- [Blocks and tabs](docs/blocks-and-tabs.md)
- [SSH and the remote helper](docs/ssh.md)
- [RDP](docs/rdp.md)
- [Settings and keyboard shortcuts](docs/settings-and-shortcuts.md)

## Building from source

You need the Rust toolchain named in `rust-toolchain.toml` (installed by `rustup`).

**Windows**: also the Visual Studio Build Tools with the C++ workload.

```
powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1
cargo build --release -p tangram
```

The program is `target\release\tangram.exe`.

**Linux**: `scripts/linux-setup.sh` installs the build tools, the libraries the program loads at start and the
pinned Rust toolchain on Debian and Ubuntu (it uses `sudo` and downloads only from the distribution mirrors and the
official Rust servers). The toolchain file names the Windows host, so select the Linux toolchain for the build:

```
bash scripts/linux-setup.sh
export RUSTUP_TOOLCHAIN=1.100.0-x86_64-unknown-linux-gnu
bash scripts/build-helper.sh
cargo build --release -p tangram
```

The program is `target/release/tangram`. `scripts/build-linux.sh` builds the release archive and checks the glibc
baseline; build on Ubuntu 22.04 if the result should run on older systems.

The helper scripts build the remote helpers (x86_64 and aarch64, static musl binaries) that the program embeds; the
toolchain file already lists these targets. Without them the program still builds, but cannot install the helper on
remote hosts.

Before sending changes, run `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo test --workspace`.

## Privacy

There is no telemetry and no update check. Tangram Terminal connects only to the SSH and RDP targets that you open.
Passwords are stored only if you ask for it, in the Windows Credential Manager or, on Linux, in the Secret Service of your desktop.

## Status

Version 0.x: the program is usable, but the configuration format and the command line may still change between
releases; such changes are listed in [CHANGELOG.md](CHANGELOG.md).

## Contributing and security

Issues are welcome. Pull requests only after agreeing in an issue first, see [CONTRIBUTING.md](CONTRIBUTING.md).
Please report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). Licenses of the dependencies: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
