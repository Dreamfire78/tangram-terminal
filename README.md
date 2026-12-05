<p align="center">
  <img src="assets/logo/tangram-256.png" alt="Tangram Terminal logo" width="128" height="128">
</p>

<h1 align="center">Tangram Terminal</h1>

<p align="center">
A fast, small terminal program for Windows, written in Rust. Terminals, remote hosts, files, system information
and remote desktops live side by side as tiled blocks in one window.
</p>

![A tab with terminals, system information, a directory and the process list](docs/images/overview.png)

## Features

- **Tiled blocks and tabs.** Split, resize, move by drag and drop, magnify, undock into their own window, and arrange
  automatically. The layout survives a restart. Several windows and tabs with colors and icons.
- **Terminals** on ConPTY: scrollback, search, selection and clipboard, Unicode and box drawing, configurable shells
  (PowerShell, Command Prompt, Git Bash, WSL and your own), color schemes, key bindings, paste protection and typing
  into all terminals of a tab at once (Multiexec).
- **SSH** with password, key or agent, a connection manager, `~/.ssh/config` support, jump hosts and host key checks.
- **Remote helper** (installed on request, per host): remote directory, system and process views, file transfer in
  both directions, the `tt view` / `tt edit` command in remote shells, and **durable sessions** that survive a lost
  connection or a restart.
- **Run as another user** (sudo / su) for terminals and file access on remote hosts.
- **RDP** blocks with a native client: NLA/TLS sign-in, keyboard, mouse, text clipboard, scaling, certificate pinning.
- **Directory block** with sorting, history, create, rename and delete, folder upload and download with progress and
  conflict handling.
- **Editor and viewers**: syntax highlighting, search and replace, Markdown preview, image view, CSV table view and a
  log view that follows a file.
- **System block** with CPU, memory, network and disk charts and a process list, locally and on remote hosts.
- **Settings dialog**, German and English interface, themes and fonts.

## Screenshots

| SSH with remote blocks | RDP |
|---|---|
| ![A terminal, files and system information of a remote host](docs/images/ssh.png) | ![A remote desktop in a block](docs/images/rdp.png) |

![The settings](docs/images/settings.png)

## Download and installation

1. Download the ZIP from the [Releases](../../releases) page. The SHA256 value of the file is in the release notes.
2. Unpack it anywhere and run `tangram.exe`. There is no installer.

For a portable setup, put an empty file called `portable.txt` next to `tangram.exe`; all data then stays in a `data`
folder beside it. Details: [Installation](docs/installation.md).

Windows is supported today. Linux is planned for later.

## Documentation

- [Installation and portable mode](docs/installation.md)
- [Blocks and tabs](docs/blocks-and-tabs.md)
- [SSH and the remote helper](docs/ssh.md)
- [RDP](docs/rdp.md)
- [Settings and keyboard shortcuts](docs/settings-and-shortcuts.md)

## Building from source

You need the Rust toolchain named in `rust-toolchain.toml` (installed by `rustup`) and, on Windows, the Visual Studio
Build Tools with the C++ workload.

```
powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1
cargo build --release -p tangram
```

The first command builds the Linux helpers (x86_64 and aarch64, static musl binaries) that the program embeds; the
toolchain file already lists these targets. Without them the program still builds, but cannot install the helper on
remote hosts. The program is `target\release\tangram.exe`.

Before sending changes, run `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo test --workspace`.

## Privacy

There is no telemetry and no update check. Tangram Terminal connects only to the SSH and RDP targets that you open.
Passwords are stored only if you ask for it, in the Windows Credential Manager.

## Status

Version 0.x: the program is usable, but the configuration format and the command line may still change between
releases; such changes are listed in [CHANGELOG.md](CHANGELOG.md).

## Contributing and security

Issues are welcome. Pull requests only after agreeing in an issue first, see [CONTRIBUTING.md](CONTRIBUTING.md).
Please report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE). Licenses of the dependencies: [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
