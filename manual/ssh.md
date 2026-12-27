# SSH

SSH connects Tangram Terminal to Linux and other servers. An SSH terminal works like a local one, and with the
[remote helper](remote-helper.md) you can also browse the files of the SSH host, watch its system, and keep shells alive
across dropped connections. This chapter explains where connections come from, how you sign in, how host keys are
checked, and what happens when a connection breaks. Finding and managing connections is covered in
[Connections](connections.md).

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

## Where SSH connections come from

Five sources feed the connection picker; all of them look the same once they are listed.

- **Your `~/.ssh/config`.** Every named `Host` entry appears automatically in the picker (`Alt+G`) and in the
  Connections block. Tangram Terminal only reads this file and never changes it. Entries that consist of patterns only,
  such as `Host *`, are not listed, but their values still apply to every host.
- **Your own connections.** You create them with **+ SSH** in the Connections block; see
  [The SSH form](connections.md#the-ssh-form). They are stored in `connections.toml`. The **Host** field may name a
  `Host` entry of `~/.ssh/config`: the connection then uses that entry (host name, jump hosts, keys, and so on), and
  the fields of your own connection take precedence over the entry. The **Shell** field can run a command instead of
  the login shell.
- **Sessions of PuTTY and SuperPuTTY** (Windows; on Linux the sessions of PuTTY in `~/.putty/sessions`). They are
  listed with the chip **PuTTY** or **SuperPuTTY** and only read; see
  [Sessions from PuTTY and SuperPuTTY](connections.md#sessions-from-putty-and-superputty).
- **Connection files.** The connections of a connection file that you linked, for example one that your team keeps on
  a network drive, appear in a block of their own in the connection lists; see
  [Connection files for a team](connections.md#connection-files-for-a-team).
- **Typed targets.** Type `user@host:port` in the picker and press `Enter`. After a successful connection, the target is
  remembered and appears in the list from then on. A plain host name that matches nothing in the list connects as
  well, but is not remembered.

A connection of your own with the same name as a host in `~/.ssh/config` is an override: only the values you set replace
those of the file. You can also switch off `~/.ssh/config` for a single connection with `ignore_ssh_config = true` in
`connections.toml`.

### What is read from `~/.ssh/config`

| Directive | Used for |
|---|---|
| `Host` | Names and patterns (`*`, `?`, `!`) |
| `HostName`, `User`, `Port` | Where and as whom to connect |
| `IdentityFile`, `IdentitiesOnly`, `IdentityAgent` | Which keys and which agent to use |
| `ProxyJump` | Jump hosts; see [Jump hosts](#jump-hosts) |
| `PreferredAuthentications`, `PubkeyAuthentication`, `PasswordAuthentication`, `KbdInteractiveAuthentication` | Which sign-in methods to try |
| `ServerAliveInterval`, `ServerAliveCountMax` | Hang detection; see [Keepalive](#keepalive-and-hang-detection) |
| `ConnectTimeout` | How long to wait for the server (15 seconds if not set) |
| `UserKnownHostsFile`, `StrictHostKeyChecking` | Host keys; see [Host keys](#host-keys) |

`Include` lines work, including nested ones. `Match` blocks are skipped (never evaluated), and the program shows a
warning. Other directives are ignored. Changes to the file are picked up within a second.

> **Note**
> A typo in your `~/.ssh/config` does not stop the program: it shows a pop-up message with the file and line.

## Connect

Open a connection with `Alt+G` (see [Connections](connections.md#open-a-connection-with-the-picker)) or from the
Connections block. While connecting, the block shows "Connecting to demo-server …" and the chip **connecting …**. When
the connection is up, the chip turns to **connected** and your shell starts.

![The header of an SSH terminal block with the chips SSH, durable, and connected, and the plug button](images/block-header.png)

The block header of an SSH terminal shows the chips **SSH** (hover for the connection name), **durable** when the shell
is a [durable session](remote-helper.md#durable-sessions), **as root** or **as *user*** when it runs as another user or
you switched the user with [`tt sudo` or `tt su`](remote-helper.md#switch-the-user-with-tt-sudo-and-tt-su), and the
state. The plug button at the right leads to **End this session** and **Disconnect**; see
[Disconnect and reconnect](#disconnect-and-reconnect).

A block that cannot connect without you shows **waiting for input**, together with a dialog or the line
"Connection to demo-server – Enter: connect". Press `Enter` in the block to continue.

If the server sends a login banner, Tangram Terminal prints it into the terminal before the sign-in starts.

## Sign in

Tangram Terminal tries the sign-in methods in this order:

1. **Keys of your SSH agent.** On Windows, this is the OpenSSH Authentication Agent (or the one named in
   `SSH_AUTH_SOCK`), on Linux the agent in `SSH_AUTH_SOCK`. With `IdentitiesOnly yes`, only keys that match a configured
   key file are used.
2. **Key files.** The **Key file** of the connection first, then the `IdentityFile` entries of `~/.ssh/config`, then the
   default keys `id_rsa`, `id_ecdsa`, and `id_ed25519` in `~/.ssh`. If a key has a passphrase, a dialog asks for it.
   Key files can be in OpenSSH format, in PuTTY format (`.ppk`; see [PuTTY key files](#putty-key-files-ppk)), or in
   PEM format. For encrypted keys in the PKCS#8 format (they start with `BEGIN ENCRYPTED PRIVATE KEY`), a dialog asks
   for the passphrase as well. Of the older encrypted PEM keys, only RSA keys with AES-128-CBC can be used.
3. **Keyboard-interactive.** If the server asks questions (one-time codes, for example), a **Sign-in** dialog shows
   them.
4. **Password.** A dialog asks for the password. Many servers ask for it as a keyboard-interactive question; then it
   appears in the **Sign-in** dialog, as in the picture below.

![The Sign-in dialog of an SSH connection with the field Password and the checkbox Remember in the Windows Credential Manager](images/ssh-password.png)

In the dialogs, `Enter` confirms, `Esc` cancels (at once, even while the cursor is in the field), and `Tab` moves
between the field, the checkbox, and the buttons. The title names the connection as `user@alias (hostname:port)` when
you connect through an alias of `~/.ssh/config` whose host name is different; otherwise it shows `user@host`.
**Cancel** ends the connection attempt. If the password is wrong, the dialog asks again; directly above the field, it
says "Wrong password." In the **Sign-in** dialog, a red line says "Sign-in refused: the user name, password or code
was wrong. Try again." The button that `Enter` triggers is highlighted, and a line at the bottom of the dialog names its
keys.

If no sign-in method succeeds, the message names every key file that could not be used and why, for example "wrong
passphrase" or an encryption that is not supported. For such a key the message suggests a command that converts the
file to the OpenSSH format: `ssh-keygen -p -f "<file>"`.

The checkbox **Remember in the Windows Credential Manager** (on Linux **Remember in the keyring**) stores the password
or passphrase in the secret store of your system, so that the next sign-in to this target does not ask again. See
[Secrets and remembered passwords](connections.md#secrets-and-remembered-passwords) for how to forget or share them. If
a remembered password stops working, Tangram Terminal tells you and asks again. Instead of remembering by target, you
can name a secret in the connection (**Password from secret**, **Passphrase from secret**).

### PuTTY key files (`.ppk`)

If your keys come from PuTTY, you do not need to convert them. Choose the `.ppk` file as **Key file** of the connection
(the button **Choose …** next to the field shows all files) or name it in `IdentityFile`. Tangram Terminal reads PuTTY
key files of versions 2 and 3, including keys with a passphrase; it then asks for the passphrase in the same dialog as
for other keys, and you can remember it in the same way.

A `.ppk` file that cannot be used is reported in the terminal ("The key file … cannot be used: …"), and the sign-in
goes on with the next key. The reasons are an unsupported version, key type, or encryption, a damaged file, or a file
that asks for too much memory or time to decrypt.

**Example:** You used PuTTY with `C:\keys\admin.ppk` for years. Open the connection form, click **Choose …** next to
**Key file**, and pick `admin.ppk`. The next connection signs in with it; if the key has a passphrase, check
**Remember in the Windows Credential Manager** once.

### A key file on another computer

A connection from a linked [connection file](connections.md#connection-files-for-a-team) or from an
[import](connections.md#import-connections) can name a key file that is not on your computer, for example
`\\fs01.example.com\keys\ops_ed25519` or a file on a network drive. Opening such a file makes Windows connect to that
computer and sign in there with your Windows account. For this reason, Tangram Terminal does not access the path until
you answer a question in the block:

![The question Key file on another computer with the path of the key file, a Copy button, and the buttons Open and Do not open](images/ssh-key-file-question.png)

- **Open** uses the key file and remembers the answer for exactly this path. If the path changes, for example in the
  connection file, the question appears again.
- **Do not open** connects without this key file: the sign-in goes on with the other methods, often with the password
  question. The answer is not remembered; the next connection asks again.
- `Enter` and `Esc` both mean **Do not open**. **Copy** copies the path.

This question exists on Windows only (it is about network paths and network drives, which Windows opens with your
account). On Linux, Tangram Terminal cannot tell a network mount from a local folder; it opens key files given with an
absolute path without asking.

The question names the computer the path leads to and where the path comes from. Key files of connections you created
yourself never cause the question, nor does a key file you entered yourself in the form of a connection from a file.
The paths that you allowed are stored in `key_paths.toml` in the configuration folder (see
[Files in the configuration folder](reference.md#files-in-the-configuration-folder)).

## Host keys

The first time you connect to an SSH host, Tangram Terminal does not know its host key. It shows the key's fingerprint
and lets you decide before anything secret is sent:

![The dialog Unknown host key with the key type and the fingerprint](images/ssh-host-key.png)

| Button | What it does |
|---|---|
| **Trust and save** | Remembers the key permanently in `known_hosts` |
| **Only this time** | Connects without saving the key; the question comes again next time |
| **Cancel** | Ends the connection attempt |

The fingerprint has a line of its own. You can select it with the mouse and copy it with `Ctrl+C` or the **Copy** link
next to it; `Tab` moves the keyboard to it. Selecting, copying, or pressing `Enter` in that line never trusts the key.
Hover over the info symbol for more about the check. If the dialog is larger than the block, its content scrolls
(mouse wheel, `PgUp`, `PgDn`); the title and the buttons stay in place.

Compare the fingerprint with the one the server's administrator gave you. If keys of another type are already stored for
the host, the dialog says so.

To protect you from trusting a key by accident while you are typing, `Enter` and `Space` do nothing until the dialog has
been visible for a moment and you have stopped typing. A key you hold down never confirms. Clicks work at once.

Keys are stored in `~/.ssh/known_hosts`, the same file the OpenSSH tools use. In portable mode (see
[Getting started](getting-started.md)) Tangram Terminal keeps its own `known_hosts` file instead and reads the shared
one without changing it.

When the key has changed, the connection is refused and a dialog titled "WARNING: Host key changed" appears. It says
that someone may be listening in (man-in-the-middle) or that the server was reinstalled, and it shows the new and the
stored fingerprints, each in a line of its own, and the file and line of the stored entry. No sign-in data is sent. The
block also prints the warning.

![The dialog WARNING: Host key changed with the new and the stored key and the buttons Remove old key … and Close](images/ssh-host-key-changed.png)

The dialog appears every time you connect manually, for example when you press `Enter` in the block (the terminal says
"Enter: reconnect") or choose **Reconnect**. **Close** leaves everything unchanged. In this case, a
[durable session](remote-helper.md#durable-sessions) does not reconnect by itself; it names the reason and waits until
you press `Enter`. It does the same when the key is revoked or unknown with `StrictHostKeyChecking yes`.

Click **Remove old key …** only if you are sure that the server was set up again (ask the administrator when in doubt).
A second question ("Really remove the old host key?") says which entry will be deleted; **Remove and reconnect** deletes
it and connects again, and **Back** changes nothing. The new connection then asks about the new key as described above.
In portable mode, the shared `known_hosts` file is only read; there the buttons are **Replace old key …** and
**Replace and reconnect**, and Tangram Terminal records in its own file that the key was replaced. You can also delete
the line named in the dialog from `known_hosts` yourself, or run `ssh-keygen -R "[host]:port"` (for port 22,
`ssh-keygen -R host` is enough).

Keys that are marked as revoked in `known_hosts` are refused. With `StrictHostKeyChecking yes`, an unknown key is
refused without asking. Hosts that present a host certificate instead of a key are not supported.

> **Important**
> Never remove the old entry or click **Trust and save** only to make a warning disappear. A changed key is the
> one situation in which the check protects you.

## Jump hosts

A jump host (bastion) is a server you pass through to reach another one. Use `ProxyJump` in `~/.ssh/config` or the
**ProxyJump** field of the connection form. Several hops are separated by commas; each hop can be a name from
`~/.ssh/config` or `user@host:port`. `none` switches off a jump host that `~/.ssh/config` sets. Errors name the hop that
failed, for example "Jump host web-01: Host … not reachable".

**Example:** Your build server `build` is only reachable through `web-01`. In `~/.ssh/config`:

```
Host web-01
  HostName 192.0.2.11
  User admin

Host build
  HostName build.example.com
  User ci
  ProxyJump web-01
```

Press `Alt+G`, type `build`, and press `Enter`. Tangram Terminal connects to `web-01` first and from there to `build`.
You confirm the host keys of both hosts the first time.

## Keepalive and hang detection

A pulled cable or a closed laptop leaves a connection that looks alive but is dead. Tangram Terminal sends a keepalive
message every 30 seconds (`ServerAliveInterval`) and treats the connection as broken after three unanswered messages
(`ServerAliveCountMax 3`). It then shows "Connection hangs: the server has not answered for … s". After your computer
wakes up from sleep or the network changes, the connection is checked at once. It then has 30 seconds to show a sign of
life (or `ServerAliveInterval` × `ServerAliveCountMax` seconds, if you set them) before it counts as lost.

Set `ServerAliveInterval` and `ServerAliveCountMax` in `~/.ssh/config` to change this for a host.
`ServerAliveInterval 0` switches the check off. Running file transfers and a helper installation keep a connection open
and are shown in the Connections block, where you can cancel them.

## Disconnect and reconnect

What the program does when a connection ends depends on how it ended. Blocks always stay where they are:

- **A lost connection.** The terminal shows why ("Connection lost (…)") and the chip changes to **disconnected**. Press
  `Enter` in the block to reconnect. A [durable session](remote-helper.md#durable-sessions) reconnects by itself and
  shows "Disconnected – reconnecting …" in a bar.
- **The block menu.** In the block menu (☰ in the block header) of an SSH block, **Disconnect** and **Reconnect** act
  on this block.
- **The plug button.** The plug button in the block header offers **End this session** (closes this shell on the remote
  host; the connection and other blocks stay) and **Disconnect** (closes the whole connection; the sessions in all its
  blocks end, except durable sessions, which keep running on the remote host; the blocks stay). There are also the
  buttons **Disconnect** and **Disconnect all** in the [Connections block](connections.md#open).
- **Closing a block.** When the last block of a connection closes, the connection closes too.

Blocks that were open when you quit the program connect again by themselves after the restart if they can do so
without asking you (for example with a key or the SSH agent; durable sessions attach to the same shell). Turn off
**Connect at startup** (`window.connect_on_start`) if they should wait until you click or press `Enter`; see
[Restore the session](blocks-tabs-windows.md#restore-the-session). A block that would need a password, a passphrase,
or a host key confirmation comes back as **waiting for input** instead: "Connection to demo-server – Enter: connect
(…)". It asks nothing before you press `Enter` or click.

![An SSH block after Cancel with the chip disconnected, the reconnect button, and the note Connecting canceled – Enter: reconnect](images/ssh-disconnected.png)

### What the messages mean

| Message | Meaning |
|---|---|
| Host “…” not found – check the name | A typo in the host name, or no DNS for it |
| Host …:22 not reachable – is an SSH server running there? | The server is off, the port is wrong, or a firewall blocks it |
| Host … not reachable (timed out after … s) | Network trouble; try again, or check the route and jump hosts |
| Sign-in to … refused: … | The reasons are listed: no allowed method, no matching key, or wrong password |
| The server closed the connection | Often followed by the server's own message |
| SSH protocol error: … | The server and the program have no method in common, for example no shared algorithm |

## What you can open on an SSH connection

These blocks can work on an SSH connection: terminals always; Directory, file, System, and Processes blocks need the
[remote helper](remote-helper.md) on the SSH host. Right-click a sidebar widget (**Directory**, **System**, or
**Processes**) and pick the connection, or use the block menu of a terminal: in an SSH terminal, the entries name the
host, for example **Open directory here (demo-server)**, **System of demo-server**, and **Processes of demo-server**.

## Settings of a connection

For each connection, you can set the font, font size, color scheme, helper and durable-session behavior, where new
blocks open, and tags. See [The SSH form](connections.md#the-ssh-form) for all fields and
[The file `connections.toml`](connections.md#the-file-connectionstoml) for their names in `connections.toml`.

## See also

- [Connections](connections.md)
- [Remote helper](remote-helper.md)
- [Files](files.md)
- [Troubleshooting](troubleshooting.md)
