# Connections

A connection is a place where Tangram Terminal can work: a local shell, a WSL distribution, an SSH host, or a remote
desktop. This chapter shows how to find and open connections (the connection picker and the Connections block),
how to create and change your own, how to take over sessions of PuTTY, SuperPuTTY, and MobaXterm, how to group
connections with tags, how to open many at once, and where passwords are kept. How each kind of connection works in
detail is described in [SSH](ssh.md), [WSL](wsl.md), and [Remote desktop (RDP)](rdp.md).

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

## Open a connection with the picker

Press `Alt+G` to open the connection picker. It lists everything you can open, in groups:

![The connection picker scrolled to its end: the groups SSH and RDP with tags and where each connection comes from](images/connections-picker.png)

| Group | Entries |
|---|---|
| **Local** | Your shells, for example Windows PowerShell and Git Bash, and on Windows the same shells **as administrator** |
| **WSL** | The installed WSL distributions; see [WSL](wsl.md) |
| **SSH** | The hosts of your `~/.ssh/config`, your own SSH connections, and the sessions of PuTTY and SuperPuTTY, with their tags and where they come from |
| **RDP** | Your remote desktop connections |

Choose with `Up` and `Down` and press `Enter`, or click an entry. The new connection opens as a new block next to the
focused block. Pressing `Alt+G` always opens a new block; it never changes a block that already exists. The shell that
`Alt+N` and new tabs start is marked **Default**, and so is the default WSL distribution. A line at the bottom names the
keys.

Typing filters the list: type any part of a name or an address. More ways to use the text field:

| Type | Result |
|---|---|
| `#prod` | Only connections with the tag `prod` (see [Tags](#tags)) |
| `alice@host.example.com:2222` | Offers **New SSH connection**: connects to that address at once. The address is remembered after the first successful connection. |
| `host.example.com` | A plain host name that matches no entry: `Enter` connects to it by SSH, but it is not remembered |
| `rdp://demo@192.0.2.50` | Offers **Connect via RDP** to that address (`rdp://[user@]host[:port]`) |

![The picker after typing a user, a host, and a port: it offers a new SSH connection](images/connections-picker-typed.png)

## The Connections block

The Connections block is the place to see what is open and to manage all connections. Open it with `Alt+Shift+G`, with
the **Connections** widget in the sidebar, or with *☰ menu › Open › Connections* (☰ is the app menu in the tab bar). It
has three sections; switch between them by clicking the tab or with `Left` and `Right`. The block opens on **Manage**;
the button in the [status bar](#the-status-bar) opens it on **Open**.

| Section | What it shows |
|---|---|
| **Manage (n)** | All connections you can open, and buttons to create, change, import, and delete your own |
| **Open (n)** | The connections that are open now, with their blocks |
| **Secrets** | Named secrets and remembered passwords; see [Secrets](#secrets-and-remembered-passwords) |

In every section the keys work like this: `Up`, `Down`, `Home`, `End`, `PgUp`, and `PgDn` move the selection, `Enter`
opens the selected entry, `Tab` moves to the buttons at the bottom (`Shift+Tab` back), `Del` uses the delete or
disconnect button, and `Esc` leaves the buttons or clears the search.

### Open

![The Open section with demo-server (Connected, 1 block, with its terminal block as a child row) and the WSL entry Ubuntu-22.04, and the buttons below](images/connections-open.png)

Each open connection is one row with a colored dot and its state:

| State | Meaning |
|---|---|
| **Connected** | The connection is up |
| **Connecting …** | The connection is being set up (this can wait for you: a password, a host key) |
| **Disconnected** | The connection was lost or ended; blocks stay and can reconnect |
| **Ended** | The connection was closed on purpose |

The row also tells how many blocks use the connection ("1 block", "no block"), for how long it has been open ("for 26
s", "for 3 min"), and whether file transfers or the installation of the [remote helper](remote-helper.md) are running.
Click the arrow in front of a row to fold or unfold its blocks; each block of the connection is listed below it (a
terminal, a Directory block, a System block …). Durable sessions are listed as well; see
[Remote helper](remote-helper.md#durable-sessions). Hover over a row for details.

The buttons at the bottom work on the selected row:

| Button | What it does |
|---|---|
| **Open in new block** | Opens another terminal on this connection |
| **Go to block** | For a block row: jumps to that block, even in another tab or window |
| **Reconnect** | Connects again |
| **Disconnect** | Closes the connection; the blocks stay in place with the state "disconnected" |
| **End session** | For a durable session: ends its shell on the remote host (asks first) |
| **Cancel transfer** / **Cancel installation** | Stops running file transfers or the helper installation |
| **Disconnect all** | Disconnects every open connection |
| **Distribute connections onto tabs** | Moves the blocks of the window into one tab per connection (see below) |

If no connection is open, the section says so and offers the button **Open a connection …**, which opens the picker.

A right-click on the row of an SSH connection opens a menu with **Open in new block**, **Reconnect**, **Disconnect**,
**Show durable sessions**, **End all durable sessions …**, and **Remove helper …**. The last three are also in the
menu of the **Manage** section, so you can use them for a connection that is not open; see
[Show the durable sessions of a connection](remote-helper.md#show-the-durable-sessions-of-a-connection). A right-click
on a durable session offers **End …**.

### Manage

![The Manage section after searching for "connections.toml": connections grouped by tag, with target, tags, and source chip](images/connections-manage.png)

**Manage** lists every connection you can open. Each row shows the name, the target (`user@host:port`, "WSL
distribution", "local shell", "RDP") and small chips. The gray chips are the tags; the blue chip tells where the
connection comes from (hover over it for details):

| Chip | Source |
|---|---|
| **ssh/config** | A host of your `~/.ssh/config` |
| **connections.toml** | A connection you made here (stored in `connections.toml`) |
| **ssh/config + connections.toml** | A host of `~/.ssh/config` with changes of your own; see [Change a host of ssh/config](#change-a-host-of-sshconfig) |
| **PuTTY**, **SuperPuTTY** | A saved session of PuTTY or SuperPuTTY, only read; see [Sessions from PuTTY and SuperPuTTY](#sessions-from-putty-and-superputty) |
| **WSL** | A WSL distribution |
| **Local** | A local shell |

If a row is too narrow, its chips are left out rather than cutting the name. The picker names the source in the same
words as the chip, for example "connections.toml" or "ssh/config + connections.toml".

The switch **Grouped by tags** / **Flat list** at the right of the search field chooses the view. In **Grouped by
tags**, a connection with several tags appears under each of its tags; in **Flat list**, every connection appears once
with its tags as chips. The choice is kept in the setting **Flat connection list** (`window.connections_flat`).

The search field at the top filters by name, target, source, and `#tag` while you type. `Enter` on a row opens it;
`Enter` on a tag heading folds or unfolds the group. The buttons at the bottom:

| Button | What it does |
|---|---|
| **+ SSH** | Creates a new SSH connection; see [The SSH form](#the-ssh-form) |
| **+ RDP** | Creates a new RDP connection; see [The RDP form](rdp.md#create-an-rdp-connection) |
| **Edit** | Changes the selected connection (for a host of `~/.ssh/config`: your overrides) |
| **Connect** | Opens the selected entry |
| **Delete** | Deletes one of your own connections after a confirmation; open connections and blocks stay open. For an RDP connection, its remembered password is deleted as well; if that fails, a message says that the password was left behind. |
| **Remove overrides** | For a host of `~/.ssh/config` with changes of your own: back to the plain values |
| **Forget** | Deletes the remembered password of the selected connection |
| **Import …** | Takes over sessions of MobaXterm, PuTTY, or SuperPuTTY; see [Import connections](#import-connections) |

A right-click on a connection opens a menu with **Connect**, **Connect in new tab**, and, for your own connections,
**Edit …**, **Duplicate**, and **Delete …**. For an SSH connection, the menu also has **Show durable sessions**, **End
all durable sessions …**, and **Remove helper …**, as in the **Open** section, even for a connection that is not open.
After you save a connection, it is selected in the list.

> **Note**
> The Connections section of the Settings tab offers the same list. See [Settings](settings.md).

### The SSH form

**+ SSH** or **Edit** shows a form in the block. Fields that you leave empty use the value shown in gray. The fields are
in three groups: **Connection**, **Sign-in**, and **Advanced**. **Advanced** is folded until you click it; it opens by
itself when one of its fields has a value or an error.

![The form for a new SSH connection with the groups Connection, Sign-in, and the folded group Advanced](images/connections-ssh-form.png)

| Field | What it is for |
|---|---|
| **Host** | Host name or address, or the name of a `Host` entry in `~/.ssh/config`. For an entry of that file, its settings apply, and the fields of this form take precedence. |
| **User** | User name on the SSH host; empty means your local user name |
| **Port** | SSH port, 22 by default |
| **Name** | The name in lists and in the picker; empty means the same as the host. No spaces and none of `*`, `?`, `!`, `,`. For a host of `~/.ssh/config` it is that host's name. |
| **Tags** | Words to group connections, separated by spaces or commas. Tags you already use are offered as chips; click one to add it. |
| **Key file** | A private key for this connection, tried before the keys of `~/.ssh/config`. **Choose …** opens a file dialog (mouse only). Keys of PuTTY (`.ppk`) work as well; see [PuTTY key files](ssh.md#putty-key-files-ppk). |
| **ProxyJump** | Jump hosts, several separated by commas. `none` switches off a jump host from `~/.ssh/config`. See [Jump hosts](ssh.md#jump-hosts). |
| **Shell** | A command that runs after sign-in instead of the login shell, for example `/bin/zsh` or `bash -l`; empty means the login shell |
| **Font**, **Font size**, **Color scheme** | A different look for blocks of this connection only |
| **Password from secret**, **Passphrase from secret** | A named secret to use for signing in; see [Secrets](#secrets-and-remembered-passwords) |
| **Helper** | **Ask when connecting**, **Use (installing/updating allowed)**, or **Never for this remote host**; see [Remote helper](remote-helper.md) |
| **Update helper** | Switch on **Ask before every update** to be asked before each helper update |
| **Durable sessions** | **Ask for every new shell**, **Always durable**, or **Always normal**; see [Remote helper](remote-helper.md#durable-sessions) |
| **End orphaned session** | When a durable session without a block ends: after 1 day (default), 7 days, 30 days, or never |
| **Open new blocks** | **As in the settings**, **In a new tab**, or **Next to the active block**; see [Where new blocks open](#where-new-blocks-open) |

> **Note**
> The **Shell** command applies to normal and durable shells. A durable session that starts with your command
> does not have the `tt` command (see [The `tt` command](remote-helper.md#the-tt-command)). A terminal that you open
> with **Switch user …** always starts the login shell of that user.

Click **Save** (`Enter`) to store the connection or **Cancel** (`Esc`) to leave; `Esc` works at once, even while you are
typing in a field. The form checks your input and shows what is wrong, for example "The port must be a number from 1 to
65535." Saving never closes blocks that are open: they keep the connection they have. New blocks use the changed values.

### Change a host of ssh/config

Hosts from `~/.ssh/config` appear automatically, and Tangram Terminal never changes that file. If you choose **Edit** on
such a host, the form is titled "Overrides for *name* (from ssh/config)". Fields you leave empty keep the value from
`~/.ssh/config` (shown in gray); only fields you fill in are saved as an override in `connections.toml`. The row then
carries the chip **ssh/config + connections.toml**. **Remove overrides** deletes your changes again. Tags work the same
way: you can tag a host of `~/.ssh/config` without touching that file.

## Sessions from PuTTY and SuperPuTTY

If you have saved sessions in PuTTY or SuperPuTTY, you can use them at once: Tangram Terminal lists them in **Manage**
and in the picker, with the chip **PuTTY** or **SuperPuTTY**. Nothing has to be set up, and nothing is listed if
neither program has sessions.

![The Manage section with three PuTTY sessions and two SuperPuTTY sessions, and the menu of the PuTTY session mail with Connect, Connect in new tab, Take over as own connection, and the entries for durable sessions and the helper](images/connections-putty.png)

- **PuTTY**: the SSH sessions saved in PuTTY (on Linux, in `~/.putty/sessions`). The session "Default Settings" is not
  listed.
- **SuperPuTTY** (Windows): the SSH sessions in `Sessions.XML` of SuperPuTTY. The folders of SuperPuTTY become tags. If
  SuperPuTTY keeps its sessions in another folder, set it in **SuperPuTTY folder** (`window.superputty_folder`) in the
  Connections section of the Settings tab. RDP sessions of SuperPuTTY are not listed; you can
  [import](#import-connections) them.

The sessions are only read; Tangram Terminal never changes PuTTY or SuperPuTTY. Their right-click menu offers
**Connect**, **Connect in new tab**, **Take over as own connection**, and, as for every SSH connection, **Show
durable sessions**, **End all durable sessions …**, and **Remove helper …**. **Take over as own connection** opens the
SSH form with the values of the session, and **Save** makes it one of your own connections, which you can then change.
There is no **Edit** or **Delete** for these sessions.

Things to know:

- A session with the same target as one of your own connections or a host of `~/.ssh/config` is not listed twice.
  The same applies between the two programs: a SuperPuTTY session is left out if PuTTY has one with the same target.
  A session with the same name as a connection but a different target is listed as well; the chip tells the two apart.
- Tangram Terminal connects directly with host, port, user, and key file of the session. A proxy, port forwardings,
  or a command to run after signing in that are set in the session are not used; the tooltip of the row and a line in
  the terminal say so.
- Passwords are never taken over, not even a password in the extra arguments of SuperPuTTY (`-pw`).
- To hide the sessions, turn off **Show PuTTY and SuperPuTTY sessions** (`window.putty_sessions`) in the Connections
  section of the Settings tab.

## Import connections

**Import …** in **Manage** takes over sessions of other programs as your own connections, stored in
`connections.toml`. If PuTTY or SuperPuTTY have sessions, you first choose the source: **MobaXterm file …**,
**PuTTY (n sessions)**, or **SuperPuTTY (n sessions)**. Without them, the file dialog for MobaXterm opens at once.

- **MobaXterm**: choose an exported session file (`.mxtsessions`) or `MobaXterm.ini`. Tangram Terminal does not search
  for these files itself.
- **PuTTY** and **SuperPuTTY**: the sessions described [above](#sessions-from-putty-and-superputty).

SSH and RDP sessions are taken over: name, host, port, user, and key file; for MobaXterm also the SSH gateway as
jump host and the domain of an RDP user. The folder of a session becomes a tag, for example `Customer-A`; a folder
inside a folder gives one tag such as `Customer-A/Berlin`.

Before anything is written, a preview lists every session:

![The import preview of SuperPuTTY: three new sessions, one with a note, one already present, and a Telnet session that cannot be imported](images/connections-import.png)

| Mark | Meaning |
|---|---|
| **new** | Is taken over |
| **with notes** | Is taken over, but something is left out; the note below the name says what (a proxy, a start command, extra arguments, a missing key file …) |
| **already present** | A connection with the same target exists; it stays unchanged. Not checked. |
| **cannot be imported** | For example another session type (only SSH and RDP), or no host. Not checked. |

Check or clear sessions with a click or `Space`, or use **Select all** and **Select none**. **Import n connections**
(`Enter`) takes over the checked ones; **Cancel** (`Esc`) changes nothing. If a name is already taken by a connection
with another target, the session is imported under a new name, shown in the preview. Passwords are never read, and
existing connections stay unchanged.

## Tags

Tags group connections. A connection can have any number of tags; tags work for SSH hosts (including those of
`~/.ssh/config`), RDP connections, and WSL distributions. Add them in the **Tags** field of the form.

- In **Manage**, the view **Grouped by tags** has one foldable section per tag with the number of its connections. A
  connection with several tags appears in each of them; connections without a tag come first. Click the arrow to fold or
  unfold a section.
- A word starting with `#` in the search field of **Manage** or in the picker filters by tag: `#pr` matches `prod`.
  Several tags match connections that have any of them; other words must match as well.
- Tags show as small chips next to the connections.

![The picker filtered by the tag prod: its first entry opens all three matches](images/connections-picker-tag.png)

For WSL distributions, tags and the setting where blocks open are stored in `connections.toml` as `[[wsl]]` entries.

## Open many connections at once

Use **Open all** to start a group of connections together:

- In **Manage**, each tag section has an **Open all** button (also in its right-click menu).
- In the picker, a search such as `#prod` shows **Open all 3 matches** as the first entry. This also works for any
  other search that finds several connections.

Tangram Terminal first asks in which tab the blocks should open: choose a tab of this window or **New tab**, then press
`Enter` (`Esc` cancels). It opens one block per connection and arranges them. With more than eight connections it asks
for confirmation first; connections that need a password or a host key confirmation wait for you in their blocks.

![The question "Open 3 connections in which tab?" with the active tab and New tab](images/connections-open-all.png)

**Example:** You look after three production servers. Tag them `prod` once, then press `Alt+G`, type `#prod`, and choose
**Open all 3 matches**, then **New tab**. Three SSH terminals open side by side in a fresh tab, ready for the morning
check. Combine this with Multiexec (see [Terminals](terminals.md)) to type one command into all of them.

### Distribute connections onto tabs

**Distribute connections onto tabs** (button in the Open section, also in the connection overview of the status bar)
sorts a messy window: all blocks of the window, including undocked ones, move into new tabs, one tab for each
connection. Local blocks go into a tab named **Local**. Blocks that were undocked into their own windows dock back into
their tabs.

## The status bar

The left end of the status bar shows the plug icon and a chip with the number of connections: "No connection", "1
connection", "3 connections", and "n connecting …" in yellow for those being set up. The plug is green while connections
are open. Disconnected connections are not counted, even when blocks still show them. A WSL distribution counts as a
connection while one of its terminals is open; plain local shells do not count.

Click the chip to open the connection overview, the same list as in the **Open** section with its buttons. `Esc` or a
second click closes it.

![The connection overview from the status bar with the open connection demo-server](images/connections-popup.png)

## Where new blocks open

By default, a new block (a terminal, a Directory block, a System block, and so on) opens next to the focused block. With
the setting **Always open new blocks in tabs** (`window.new_blocks_in_tabs` in *Settings › Window*; see
[Always open new blocks in tabs](blocks-tabs-windows.md#always-open-new-blocks-in-tabs)), new blocks open in the tab of
their connection: in a tab that already holds blocks of that connection, otherwise in a new tab named after it
(**Local** for this computer). Splitting a block still splits. A connection can decide for itself with **Open new
blocks** in its form: **In a new tab** or **Next to the active block**; **As in the settings** follows the global
setting.

## What happens when blocks close

A connection lives as long as it is needed. When the last block of an SSH connection closes, the connection closes at
once; durable sessions keep running on the remote host and can be reached again later. See
[Remote helper](remote-helper.md#durable-sessions). File transfers and a helper installation keep the connection open
until they finish. A block never changes its connection: to work on another remote host, open a new block with `Alt+G`.

## Secrets and remembered passwords

The **Secrets** section lists everything the program stores for signing in. Nothing is ever written to
`connections.toml` or `settings.toml`; the passwords live in the secret store of your system: the Windows Credential
Manager, or on Linux a keyring with the Secret Service interface (GNOME Keyring, KWallet). If the system has no store,
the section says "No store available", the sign-in keeps asking, and nothing is remembered. In portable mode, the
secrets still stay in the account of this computer; on another computer you enter them again.

![The Secrets section with the New secret … button and the still empty lists of named secrets and remembered passwords](images/connections-secrets.png)

**Named secrets** are passwords or passphrases that you create yourself and give a name, for example `build-server`.
Click **New secret …**, enter a name and the value twice, and click **Create**. Then choose the secret in a connection
under **Password from secret** or **Passphrase from secret**; several connections can share one secret. Values are never
shown. Each secret has these buttons:

| Button | What it does |
|---|---|
| **Change value …** | Stores a new value |
| **Rename …** | Gives it another name; the connections that use it are adjusted |
| **Delete …** | Deletes it after a confirmation. Connections that used it ask for the password again. |

A line "Used by: …" tells which connections use a secret.

**Remembered passwords** are stored when you select the checkbox **Remember in the Windows Credential Manager** (on
Linux **Remember in the keyring**) in a sign-in dialog. They are listed in groups: **Remembered SSH passwords**,
**Remembered passphrases**, **Remembered sudo passwords**, **Remembered su passwords**, and **Remembered RDP passwords**
(the last three groups belong to [Run as](remote-helper.md#run-as-another-user) and [RDP](rdp.md)). A remembered
password is used automatically for that target. If a server rejects it, the program tells you ("Stored password was
rejected"), does not send it again, and asks for a new one. Click **Forget** next to an entry to delete it ("Really
delete? The next login asks again.").

When you delete a connection that has a remembered password, the question mentions it and the password is deleted too.

## Connection files

Your own connections are stored in `connections.toml` in the configuration folder (open it with
*☰ menu › Configuration › Open configuration folder*). You can edit it manually: the program notices the change within
a second, like changes to `settings.toml` and `~/.ssh/config`. Passwords are never in it.

```toml
[[ssh]]
name = "build"
host = "build.example.com"
user = "ci"
tags = ["dev"]

[[rdp]]
name = "office-pc"
host = "192.0.2.50"
user = "demo"

[[wsl]]
name = "Ubuntu-22.04"
tags = ["dev"]
```

Fields of an `[[ssh]]` entry (all optional except `name`; an entry named like a host of `~/.ssh/config` only overrides
the values it sets):

| Field | Meaning |
|---|---|
| `host`, `user`, `port` | Where and as whom to connect |
| `identity_file` | Private key, tried before the keys of `~/.ssh/config` |
| `proxy_jump` | Jump hosts, several separated by commas; `"none"` switches off a jump host from `~/.ssh/config` |
| `ignore_ssh_config` | `true`: ignore `~/.ssh/config` completely for this connection |
| `password_secret`, `passphrase_secret` | Names of named secrets |
| `font_family`, `font_size`, `theme` | The look of blocks of this connection |
| `helper` | `true`: use the helper; `false`: never; not set: ask |
| `helper_update` | `"auto"` (default) or `"ask"` |
| `durable` | `true`: always durable; `false`: always normal shells; not set: ask for every new shell |
| `durable_orphan` | `"never"`, `"1d"` (default), `"7d"`, or `"30d"` |
| `tags` | A list of tags, for example `["customerA", "prod"]` |
| `open_in_tab` | `"tab"` or `"beside"`; not set: as in the settings |

Fields of an `[[rdp]]` entry: `name`, `host`, `port`, `user`, `domain`, `password_secret`, `keyboard_layout`,
`clipboard`, `send_navigation_keys`, `legacy_security`, `send_user_name`, `tags`, and `open_in_tab`, explained in
[Remote desktop (RDP)](rdp.md). A `[[wsl]]` entry has `name`, `tags`, and `open_in_tab`.

## See also

- [SSH](ssh.md)
- [Remote helper](remote-helper.md)
- [Remote desktop (RDP)](rdp.md)
- [Blocks, tabs, and windows](blocks-tabs-windows.md)
