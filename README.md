<p align="center">
  <img src="assets/logo/tangram-256.png" alt="Tangram Terminal logo" width="128" height="128">
</p>

<h1 align="center">Tangram Terminal</h1>

<p align="center">
<strong>A terminal by admins, for admins.</strong><br>
SSH, RDP, local shells, remote files, logs, and system monitoring, side by side in one window.<br>
For Windows and Linux. One portable program file, open source, no telemetry.
</p>

<p align="center">
<a href="../../releases/latest"><strong>Download</strong></a> ·
<a href="manual/README.md">User manual</a> ·
<a href="CHANGELOG.md">Changelog</a> ·
<a href="#status-and-limits">Status and limits</a>
</p>

![One tab with an SSH terminal, remote files, system charts, processes, and a remote desktop](docs/images/overview.png)

Tangram Terminal is for people who look after servers. If your day is an SSH client, a file transfer tool, a remote
desktop client, and an editor in separate windows, it puts them into one: each is a **block**, and you split, move,
magnify, and undock the blocks as the job requires.

## What it does for you

| When you … | Tangram Terminal … |
|---|---|
| need to edit a file in `/etc` that belongs to `root` | opens the folder and the editor [as `root`](manual/remote-helper.md#run-as-another-user) through `sudo` or `su`, next to your own session |
| lose the VPN in the middle of a long job | keeps the shell running on the server and [attaches to it again](manual/remote-helper.md#durable-sessions) |
| look for one error in a busy log | [follows the file](manual/editor-and-viewers.md#the-log-view), filters by level or text, and colors what matters |
| run the same check on ten servers | opens all connections [with a tag](manual/connections.md#open-many-connections-at-once) and [types into all of them](manual/terminals.md#typing-into-several-terminals-multiexec) |
| manage Windows and Linux servers | shows [remote desktops](manual/rdp.md) and SSH terminals in the same window |
| have years of sessions in PuTTY, SuperPuTTY, or MobaXterm | [lists or imports them](manual/connections.md#import-connections) and uses `.ppk` keys as they are |
| share a server list with your team | [links a connection file](manual/connections.md#connection-files-for-a-team) from a network drive or a Git folder; passwords are never in it |
| work in a network without internet | runs without an installer, an account, or any online service |

Remote files, monitoring, durable sessions, and switching the user need a small helper on the SSH host. It is installed
only if you agree; see [What runs on your servers](#what-runs-on-your-servers).

## See it at work

### Work as root without signing in as root

![A terminal as a normal user, a terminal as root, and a Directory block as root, all on the same server](docs/images/run-as.png)

The same server three times: your own shell (permission denied), a shell as `root`, and `/etc` in a Directory block as
`root`. A chip in the header shows which block runs as whom. In a durable session, `tt sudo` or `tt su` switches the
shell you are in, and `tt edit /etc/nginx/nginx.conf` then opens the editor as that user.

![An animation: tt sudo turns the shell into a root shell, and tt edit opens nginx.conf in the editor as root](docs/images/tt-sudo.gif)

### Keep working when the connection drops

![An animation: an import runs in a durable session, the connection is interrupted, and the block reconnects while the import has gone on](docs/images/durable-reconnect.gif)

In a durable session, the shell and everything started in it keep running on the server. When the connection is
back, the block connects again and shows what happened in the meantime.

### Edit files and follow logs on the server

![A shell script in the editor and a log view filtered to errors and warnings](docs/images/editor-log.png)

The editor saves back to the server, and no copy is left on your computer. The log view follows a file like `tail -F`;
you can add your own highlighting rules and levels. Command output works too: type `journalctl -f | tt view` in a
durable session.

### Elevate one shell, not the whole program

![Two PowerShell blocks, one of them marked with the red Administrator chip](docs/images/admin.png)

On Windows, any local shell can start as administrator after a UAC prompt. Tangram Terminal itself keeps running
without admin rights.

## Download

1. Get the file for your system from the [latest release](../../releases/latest) and compare it with the SHA256 value in
   the release notes.
2. **Windows**: unpack the ZIP anywhere and run `tangram.exe`.

   **Linux**: unpack the archive and run the program:

   ```
   tar xzf tangram-<version>-x86_64-linux.tar.gz
   ./tangram
   ```

3. Press `Alt+G` and type `user@host`, or choose one of the hosts from your `~/.ssh/config`.

| System | Requirements |
|---|---|
| Windows | 64-bit; tested on Windows 11 |
| Linux | x64 with glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36, or newer), Wayland or X11; tested on Kubuntu (KDE Plasma, Wayland) and in WSLg, GNOME not tested yet |

**Portable mode:** put an empty file called `portable.txt` next to the program, and settings, connections, and layout
stay in a `data` folder beside it. To update, replace the program file. Details:
[Installation and portable mode](docs/installation.md).

## Security and privacy

- **No telemetry, no update check, no account.** Tangram Terminal connects only to the SSH and RDP targets that you
  open.
- **Passwords** are stored only if you ask for it, in the Windows Credential Manager or, on Linux, in the Secret Service
  (keyring) of your desktop, never in a configuration file.
- **Host keys and certificates are checked.** SSH uses your `known_hosts`, and a changed key stops the connection. RDP
  certificates are confirmed once and compared from then on.
- **Your files stay yours.** `~/.ssh/config` and the sessions of PuTTY and SuperPuTTY are only read, never changed.
- **The downloads are not code-signed.** Compare the SHA256 value, or [build the program yourself](#building-from-source).

Please report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

### What runs on your servers

Without the helper, an SSH connection is a plain terminal, and nothing is installed. The helper adds remote files,
system charts and processes, durable sessions, the `tt` command, and switching the user:

- It is one file of about 1.6 MB in `~/.tangram`, for Linux hosts on x86-64 and ARM64, copied only after you
  agree. After that, it is updated together with the program; you can choose to be asked before every update.
- It needs no `root` rights, opens no network port, and talks to Tangram Terminal only through your SSH connection.
- **Remove helper …** in the menu of the connection deletes it again and names anything that could not be removed.

A durable session keeps running until you end it or the server restarts, unless you set a time limit. That includes a
`root` shell opened with `tt sudo`, so leave it with `exit`. The manual explains this and other
[things to know](manual/remote-helper.md#what-to-know-before-you-use-it).

## Status and limits

Version 0.x: the program is usable, but the configuration format and the command line may still change between
releases. Such changes are listed in the [changelog](CHANGELOG.md).

What it does not do:

- **SSH:** no port forwarding (tunnels), no agent or X11 forwarding, no host certificates. Jump hosts (`ProxyJump`)
  work.
- **RDP:** no sound, no drive or printer redirection, no file transfer through the clipboard, one monitor per session.
- **Other protocols:** no VNC, Telnet, or serial connections.
- **Helper:** Linux hosts only. Other SSH hosts and WSL distributions get terminals.
- **macOS:** there is no version for it.

More in [Known limits](manual/troubleshooting.md#known-limits).

## All features

- **Blocks, tabs, and windows.** Split, resize, drag, magnify, and undock blocks, or arrange them automatically. The
  layout survives a restart; save a tab or a whole workspace under a name and open it again later.
- **Terminals.** PowerShell, Command Prompt, Git Bash, and WSL on Windows, your login shell and the shells of
  `/etc/shells` on Linux, and your own shell profiles. Scrollback, search, color schemes, and protection against
  pasting several lines by accident.
- **SSH.** Password, key, agent, and one-time codes; `~/.ssh/config`, jump hosts, tags, and named secrets.
- **RDP.** Built-in client with TLS and Network Level Authentication, scaling, full screen, and a shared text clipboard.
- **Files.** Browse, create, rename, and delete; copy files and folders by dragging between your computer and SSH hosts,
  with progress and conflict handling.
- **Editor and viewers.** Syntax highlighting, search and replace, Markdown preview, CSV tables, pictures, and log
  files. UTF-8, UTF-16, Windows-1252, and ISO-8859-1/-15.
- **System and processes.** CPU, memory, network, and disk charts and a process list, locally and on SSH hosts.
- **The `tt` command.** `tt view`, `tt edit`, `tt mon`, and `tt ps` open blocks from local shells with shell integration
  and from durable sessions on SSH hosts.
- **Settings.** A settings tab with search, editable keyboard shortcuts, themes, and fonts. The interface is available
  in English and German.

## Documentation

The **[user manual](manual/README.md)** explains every feature, with pictures. It is also published as a website; the link
is in the "About" box of this repository. Good places to start:

- [Getting started](manual/getting-started.md)
- [Use cases](manual/use-cases.md), step by step
- [Switch from PuTTY or MobaXterm](manual/use-cases.md#switch-from-putty-or-mobaxterm)
- [Keyboard shortcuts](manual/keyboard-shortcuts.md)

Short introductions: [blocks and tabs](docs/blocks-and-tabs.md), [SSH and the remote helper](docs/ssh.md),
[RDP](docs/rdp.md), [settings and shortcuts](docs/settings-and-shortcuts.md).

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

## Contributing

Bug reports, ideas, and questions are welcome as [issues](../../issues). Pull requests only after agreeing in an issue
first; see [CONTRIBUTING.md](CONTRIBUTING.md).

## Why "Tangram"?

A tangram is the old Chinese puzzle in which seven pieces are arranged into ever new figures. Tangram Terminal does the
same with your tools.

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). Licenses of the dependencies:
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
