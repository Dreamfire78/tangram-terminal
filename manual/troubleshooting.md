# Troubleshooting

This chapter helps when something does not work as expected: what a message means, what you can do, and which
limits Tangram Terminal has on purpose or for now.

## Start and configuration

### A configuration file has an error

Tangram Terminal always starts, even with a broken configuration file. It shows a pop-up message at the bottom of
the window with the file, the line, and what is wrong, for example "settings.toml, line 12: …".

- If `settings.toml` is broken when the program starts, the default settings apply until you correct the file.
- If you break a file while the program is running, it keeps the last valid configuration.
- As soon as you save a corrected file, the change applies; you do not need to restart.
- Keys that Tangram Terminal does not know are ignored.

Open the file with *☰ menu › Configuration › Open settings file* (☰ is the app menu in the tab bar) or the folder with
*☰ menu › Configuration › Open configuration folder*. To go back to the defaults, quit the program and rename or
delete the file; see [Reference](reference.md#files-in-the-configuration-folder) for what each file holds.

### The last session did not come back

Tangram Terminal saves your windows, tabs, and blocks continuously and keeps the previous version as a backup. When
the saved session cannot be read, it tells you what it did:

| Message | What happened |
|---|---|
| The saved session was missing; the backup was restored. | The last save did not finish; the previous version was used |
| The backup of the session was loaded instead; the latest changes may be missing. | The session file was damaged; the backup was used |
| The file … was damaged (…) and was kept as …. | The damaged file was set aside as `session.json.broken-<time>` in the state folder |
| No session could be restored; starting with an empty session. | Neither the file nor the backup could be used |
| The saved session was inconsistent; … problem(s) were repaired automatically. | Small errors in the file were corrected |

If nothing comes back and no message appeared, check **Restore session** (`window.restore_session`) in
*Settings › Window*. See [Restore the session](blocks-tabs-windows.md#restore-the-session).

### The state folder is already in use

Only one Tangram Terminal at a time can save into the same state folder. A second program that starts on the same
folder works normally but saves nothing when you quit. It says "The state is already used by another instance
(process …). This instance does not save its state." This happens when:

- you choose **Second instance (read-only)** for **Start while Tangram Terminal is running** (`window.second_start`),
- two copies in portable mode run from the same folder, or
- two programs run with the same `TANGRAM_HOME`.

To get one program that saves, quit all of them and start one again.

### Starting the program again only brings the window to the front

That is the default of **Start while Tangram Terminal is running** (`window.second_start`). Choose **New window of
the running instance** if a second start should open another window. See
[Starting it a second time](getting-started.md#starting-it-a-second-time).

### A shell does not start

If a terminal shows the chip **start failed** and a message such as "Error: “pwsh” could not be started (…)", the
program of its profile was not found or could not be started. Enter a full path in the **Program** field of the
profile, or make sure that the folder of the program is in `PATH`. On Windows, Tangram Terminal looks for a program name
only in the folders of `PATH` that are full paths and then in the Windows system folder; it never starts a program from
the current folder, so that a file someone put there cannot pose as your shell. See
[Shell profiles](terminals.md#shell-profiles).

## Display and speed

### The window is slow over Remote Desktop or without a graphics card

Without a graphics card, for example in a Remote Desktop session or a virtual machine, Tangram Terminal draws in
software. That works, but it costs more processor time. To keep it light:

- leave **Transparency** (`window.transparent`) off, which is the default; a translucent window is the most
  expensive part (see [Appearance](appearance.md));
- magnify the block you work in (`Alt+M` by default) when many blocks show changing output at the same time.

The file `gpu.txt` in the state folder names the graphics adapter the program chose at its last start and whether
it runs in a remote desktop session.

### A font is missing

If the font of a terminal is not installed, the program uses another monospace font and says "Font “…” not found, “…”
is used instead." Choose an installed font in *Settings › Terminal*, or install the font. The font that comes
with the program (Hack Nerd Font Mono) is always available. A font set for a connection that cannot be found falls
back to the terminal font. See [Appearance](appearance.md#fonts).

## SSH

### Signing in fails

The block names the reason. Common causes:

| Message or symptom | What to do |
|---|---|
| Sign-in to … refused: no matching key | Check the key with `IdentityFile` in `~/.ssh/config` or in the connection form. With `IdentitiesOnly yes`, only the configured key is offered. Is the public key in `~/.ssh/authorized_keys` on the SSH host? |
| The SSH agent is not used | On Windows, the service **OpenSSH Authentication Agent** must run and hold your key (`ssh-add`). On Linux, the agent is found through `SSH_AUTH_SOCK`. `IdentityAgent none` turns the agent off for a host. |
| Wrong password. | Enter the password again. Delete a remembered password that is no longer valid in *Settings › Secrets*. |
| Sign-in refused: the user name, password or code was wrong. Try again. | Enter the answer again in the **Sign-in** dialog; the server rejected the last one |
| The key file … cannot be used: … | The key file could not be read; the sign-in goes on with the next key. For a PuTTY key (`.ppk`), the reason names an unsupported version (only 2 and 3), key type, or encryption, or a damaged file. Convert such a key with PuTTYgen, or use another key. |
| key file …: wrong passphrase | The passphrase of that key was wrong on every try. Connect again and enter the right one; delete a remembered passphrase that is no longer valid in *Settings › Secrets*. |
| Encrypted PEM keys (…) are not supported. / The encryption scheme of the PKCS#8 key file is not supported (…). | Convert the key to the OpenSSH format with `ssh-keygen -p -f "<file>"`, as the message suggests |
| Key file on another computer – … | The key file of a connection from a connection file or an import is on a network path. Choose **Open** only if you know that computer; **Do not open** signs in without this key. See [A key file on another computer](ssh.md#a-key-file-on-another-computer). |
| Host “…” not found / not reachable | Check the spelling of the name, whether your network can resolve it, whether the server is running, and whether a firewall blocks the port; for jump hosts, the message names the hop |

More messages and what they mean: [SSH](ssh.md#what-the-messages-mean).

### The host key has changed

The connection is refused on purpose. The dialog "WARNING: Host key changed" shows the stored and the new
fingerprints, and it comes back every time you connect manually. Click **Close** if you are not sure. Remove the old
entry only if you know that the server was set up again, as described in [Host keys](ssh.md#host-keys). In portable
mode, the entry is in the program's own `known_hosts` file in the configuration folder, not in `~/.ssh/known_hosts`.

A [durable session](remote-helper.md#durable-sessions) does not try again by itself in this case; it waits until you
press `Enter`. The same applies to a revoked host key.

### `Enter` does nothing in the host key dialog

This is on purpose: `Enter` and `Space` act only after the dialog has been visible for a moment and you have stopped
typing, so that a key press meant for the terminal cannot trust a host key. Wait a moment and press the key again, or
click the button.

### The connection drops or hangs

Tangram Terminal notices a dead connection after about 90 seconds (three unanswered keepalive messages) and says
"Connection hangs …"; press `Enter` in the block to connect again. With a
[durable session](remote-helper.md#durable-sessions), the shell keeps running on the SSH host and is attached again
by itself. You can change the keepalive per host with `ServerAliveInterval` and `ServerAliveCountMax`; see
[Keepalive and hang detection](ssh.md#keepalive-and-hang-detection).

## Connection files

### The connections of a connection file are missing or old

Look at the heading of its block in **Manage** and hover over it; it names the path and the problem.

| Chip or message | What to do |
|---|---|
| **not reachable**, **not answering**, "The file does not answer (network drive not reachable?)." | Connect the network drive or the VPN. The block keeps the connections read last; the file is read again by itself as soon as it can be reached. |
| **not found**, "The file does not exist (any more)." | Check the path in *Settings › Connections › Connection files*; the file may have been moved or renamed |
| **faulty**, "Syntax error in line …, column …: …" | Someone saved the file with an error. Correct it in an editor; the block keeps the connections read last until then. |
| **n skipped** | Hover over the chip to see which entries were left out and why (no name, a wrong value, a repeated name), and correct them in the file |

A connection file never brings passwords. The note "stored passwords are never taken from a connection file" only says
that such an entry in the file was ignored. Choose a secret with **Edit** instead; if you may change the file, leave
**Applies to** at **only me (override)**.

### A change to a connection file is not saved

The form names the reason. Most often a colleague changed the same connection in the meantime; open it again and make
your change on the new state. See
[When colleagues change the file at the same time](connections.md#when-colleagues-change-the-file-at-the-same-time).
If the heading of the block shows **read-only** or **write-protected**, Tangram Terminal does not write the file.

## Helper and `tt`

### The helper cannot be installed

The bar or the block says why:

| Message | What to do |
|---|---|
| Programs may not run in … (probably the home folder is mounted with “noexec”). | Ask the administrator of the SSH host to allow programs in the home folder; the helper cannot work there otherwise |
| There is not enough space on … (or the quota is used up). | Free some space in your home folder on the SSH host (the helper needs about 1.6 MB). |
| The folder … cannot be created on … (no permission or no space). | Check the rights of your home folder and of `~/.tangram`. |
| The helper exists for Linux only (remote host: …). | Use only terminals on this host. It does not run Linux, so Directory, System, and Processes blocks, `tt`, and durable sessions do not work. |
| There is no helper for the architecture “…”. | Use only terminals on this host; the helper needs an x86-64 or ARM64 processor |

Without the helper, you can still use the terminal. See [Remote helper](remote-helper.md).

### `tt` is not found or not connected

- `tt` exists only in shells that Tangram Terminal started itself: in its local terminals, and on an SSH host in
  [durable sessions](remote-helper.md#durable-sessions). A shell you start in another program, or a shell you open
  with `ssh` inside a terminal, has no `tt`.
- A normal SSH shell has no `tt`, even if the helper is installed; the shell says that the command is not found.
  Choose **Turn durable session on** in the block menu. This ends the running shell and starts a new one.
- A durable session that starts with a command from the **Shell** field of the connection has no `tt` either; see
  [The SSH form](connections.md#the-ssh-form).
- "Tangram Terminal is not connected to the helper of this connection": the connection was lost, or the shell was
  not started by Tangram Terminal. Reconnect the block and try again.
- A WSL terminal has no helper and therefore no `tt` for the distribution.
- After `sudo -i` or `su -`, and in a terminal opened with **Switch user …**, there is no `tt`. In a durable session,
  use `tt sudo` or `tt su` instead. For these commands and their messages, see
  [Switch the user with `tt sudo` and `tt su`](remote-helper.md#switch-the-user-with-tt-sudo-and-tt-su).

See [The `tt` command](remote-helper.md#the-tt-command) for the exit codes and the other messages.

### Durable sessions cannot be listed or the helper cannot be removed

The menu of an SSH connection in the Connections block (**Show durable sessions**, **End all durable sessions …**,
and **Remove helper …**) shows a message when it cannot do its work, or asks a question:

| Message | What to do |
|---|---|
| No helper is installed on … | Nothing to do: there are no durable sessions, and there is no helper to remove |
| The helper is switched off for … (“Never” in the connection settings) | Set the **Helper** field of the connection to another value, as described in [Remote helper](remote-helper.md#install-the-helper) |
| A different version of the helper is installed on … Update the helper now? | Click **Update**; running sessions are kept. **Cancel** changes nothing. |
| The helper on … does not start / does not answer | Choose **Remove helper …** and install the helper again at the next connection; the one on the SSH host is damaged or blocked |
| A durable session is still running on … The helper can only be removed when none is running. | Click **End all and remove** if you can afford to lose what runs in the sessions; otherwise, click **Cancel** |
| Processes of Tangram Terminal on … could not be ended (PID …). Nothing was deleted. | End the processes with these numbers yourself and try again. For the other messages after removing, see [Remove the helper](remote-helper.md#remove-the-helper). |

## Files

### Some files were not downloaded

The remote host has entries whose names Windows does not allow, for example names with `:` or `\`, or the name
`CON`. Tangram Terminal copies everything else, and the notice after the download reports an error such as "…: Skipped,
this name is not allowed at the destination." Rename those entries on the remote host and download them again. See
[Names that are not allowed at the destination](files.md#names-that-are-not-allowed-at-the-destination).

## Remote desktop (RDP)

### The remote desktop ends with a message

The block names the reason. If it says that the server asks for a desktop size larger than 8192 × 8192, set a
smaller screen size on the server; Tangram Terminal does not accept a larger remote desktop. "Integrity check failed
(data changed in transit?)" means that data from the server was changed on the way or, with
[insecure legacy encryption](rdp.md#insecure-legacy-encryption), that the server sent data without encryption. For
more messages, see [What goes wrong and why](rdp.md#what-goes-wrong-and-why).

## Linux

### Passwords are not remembered

Tangram Terminal keeps passwords in the keyring of your desktop (Secret Service: GNOME Keyring, KWallet, and others).
Without one, the program cannot remember passwords and asks every time, and *Settings › Secrets* says that this
system has no secure store. Install or unlock the keyring of your desktop; see
[Secrets and remembered passwords](connections.md#secrets-and-remembered-passwords).

### File dialogs do not open

Upload, download, and **Save as …** use the file dialog of your desktop through `xdg-desktop-portal`. Without it, the
program reports that file dialogs are not available. Install the portal package of your desktop. You can still
copy files by dragging them between Directory blocks.

### Windows cannot be placed exactly under Wayland

Under Wayland, the desktop decides where windows go. An undocked block opens where the desktop puts it, and at the
next start windows get back their sizes but not their positions. You move an undocked window by dragging its block
header. See [Undock a block](blocks-tabs-windows.md#undock-a-block).

## Known limits

| Area | Limit |
|---|---|
| Remote desktop (RDP) | No sound, no drive or printer redirection, no file transfer through the clipboard, one monitor per session. See [What is not supported](rdp.md#what-is-not-supported). |
| WSL | Terminals only: no helper, so no Directory, System, or Processes blocks, no `tt`, and no durable sessions for a distribution. See [WSL](wsl.md#what-wsl-does-not-offer). |
| Helper | Linux hosts on x86-64 and ARM64 only. Other hosts get terminals only. |
| SSH | Hosts that present a host certificate instead of a key are not supported. |
| Transparency | Windows only; a transparent window needs a restart to switch on or off. |
| Shells as administrator | Windows only. |
| Linux | Tested on Kubuntu (KDE Plasma, Wayland) and in WSLg; GNOME has not been tested yet. |
| Updates | The program never checks for updates; you replace the program file yourself. See [Update to a new version](getting-started.md#update-to-a-new-version). |

## Report a problem

When you report a problem, these details help:

1. The version from the About dialog (*☰ menu › About Tangram Terminal*) or `tangram --version`.
2. Your system: Windows version, or Linux distribution, desktop, and Wayland or X11.
3. What you did, what you expected, and what happened, with the exact text of a message.
4. If the program crashed or drew nothing: the files `crash.log`, `gpu-errors.log`, and `gpu.txt` from the state
   folder (see [Reference](reference.md#files-in-the-state-folder)), if they exist.

Look through these files before you send them: they can contain names of folders on your computer. Tangram
Terminal never sends anything by itself.

## See also

- [Reference](reference.md)
- [SSH](ssh.md)
- [Remote helper](remote-helper.md)
- [Getting started](getting-started.md)
