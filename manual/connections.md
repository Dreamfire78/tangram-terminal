# Connections

A connection is a place where Tangram Terminal can work: a local shell, a WSL distribution, an SSH host, or a remote
desktop. This chapter shows how to find and open connections (the connection picker and the Connections block),
how to create and change your own (one or several at once), how to take over sessions of PuTTY, SuperPuTTY, and
MobaXterm, how to share connections in a team with connection files, how to group connections with tags, how to open
many at once, and where passwords are kept. How each kind of connection works in detail is described in [SSH](ssh.md),
[WSL](wsl.md), and [Remote desktop (RDP)](rdp.md).

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

## Open a connection with the picker

Press `Alt+G` to open the connection picker. It lists everything you can open, in groups:

![The connection picker scrolled to its end: the groups SSH and RDP, each connection with its tag chips, its target, and its source](images/connections-picker.png)

| Group | Entries |
|---|---|
| **Local** | Your shells, for example Windows PowerShell and Git Bash, and on Windows the same shells **as administrator** |
| **WSL** | The installed WSL distributions; see [WSL](wsl.md) |
| **SSH** | The hosts of your `~/.ssh/config`, your own SSH connections, and the sessions of PuTTY and SuperPuTTY, with their targets and where they come from |
| **RDP** | Your remote desktop connections |
| *name of a connection file* | The SSH and RDP connections of a [connection file](#connection-files-for-a-team), one block for each file, with the number of its connections |

An SSH entry shows its target, for example `admin@192.0.2.11`; connections that you made or changed here also name
where they are stored, for example "connections.toml" or "ssh/config + connections.toml". Click the arrow in front of
the block of a connection file to fold or unfold it. The tags of a connection appear as chips in front of the target
when the row is wide enough.

Choose with `Up` and `Down` and press `Enter`, or click an entry. The new connection opens as a new block, by default in
the tab of its connection; see [Where new blocks open](#where-new-blocks-open). Pressing `Alt+G` always opens a new
block; it never changes a block that already exists. The shell that `Alt+N` and new tabs start is marked **Default**,
and so is the default WSL distribution. A line at the bottom names the keys.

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

The row also tells how many blocks use the connection ("1 block", "no block"), for how long it has been open ("26 s",
"3 min 20 s"), and whether file transfers or the installation of the [remote helper](remote-helper.md) are running.
Click the arrow in front of a row to fold or unfold its blocks; each block of the connection is listed below it (a
terminal, a Directory block, a System block …). Durable sessions are listed as well; see
[Remote helper](remote-helper.md#durable-sessions). Hover over a row for details.

The buttons at the bottom work on the selected row:

| Button | What it does |
|---|---|
| **Open in new block** | Opens another terminal on this connection |
| **Go to block** | For a block row: jumps to that block, even in another tab or window |
| **Reconnect** | Connects again |
| **Disconnect** | Closes the connection; the blocks stay in place with the state "disconnected". Ordinary sessions end, durable sessions keep running. Asks first if several blocks use the connection. |
| **End session** | For a durable session: ends its shell on the remote host (asks first) |
| **Cancel transfer** / **Cancel installation** | Stops running file transfers or the helper installation |
| **Disconnect all** | Disconnects every open connection in the same way; asks first if any block uses one |
| **Connect and show** | Only for a host that is not connected and had durable sessions: connects and shows their list (see below) |
| **Distribute connections onto tabs** | Moves the blocks of the window into one tab per connection (see below) |

If no connection is open, the section says so and offers the button **Open a connection …**, which opens the picker.

A right-click on the row of an SSH connection opens a menu with **Open in new block**, **Reconnect**, **Disconnect**,
**Show durable sessions**, **End all durable sessions …**, and **Remove helper …**. The last three are also in the
menu of the **Manage** section, so you can use them for a connection that is not open; see
[Show the durable sessions of a connection](remote-helper.md#show-the-durable-sessions-of-a-connection). A right-click
on a durable session offers **End …**.

### Durable sessions of hosts that are not connected

[Durable sessions](remote-helper.md#durable-sessions) keep running on a remote host while you are not connected to it.
For such a host, its row in **Manage** and **Open** shows the sign ∞ and what Tangram Terminal saw there last, for
example "2 running · last seen 2026-12-26 14:43". Tangram Terminal does not contact the host for this, so what has
happened there since then is not known. A narrow row shows a shorter text; hover over it for the full one.

![The row of demo-server in the Manage section with the text ∞ 2 running (shell as root) · last seen 2026-12-27 05:37](images/connections-last-seen.png)

| Text | Meaning |
|---|---|
| 2 running | Sessions that were running |
| 1 ended (unread) | Sessions that had ended, but whose last output you have not read yet |
| latest end … | The connection has a time limit (**End orphaned session**); the sessions end at this time at the latest |
| Time limit passed, probably ended | This time has passed; whether the sessions have really ended shows only when you connect |
| (shell as root) | In one of the sessions, a shell of this user from [`tt sudo` or `tt su`](remote-helper.md#switch-the-user-with-tt-sudo-and-tt-su) was running |

To connect and open the [list of the sessions](remote-helper.md#show-the-durable-sessions-of-a-connection), click the
text or the button **Connect and show**, or choose **Connect and show** in the context menu. As soon as the connection
is up, the text disappears.

### Manage

![The Manage section after searching for "connections.toml": connections grouped by tag, with target, tags, and source chip](images/connections-manage.png)

**Manage** lists every connection you can open. Each row shows the name, the target (`user@host:port`, "WSL
distribution", "local shell", or "RDP"), and small chips. The gray chips are the tags; the blue chip tells where the
connection comes from (hover over it for details):

| Chip | Source |
|---|---|
| **ssh/config** | A host of your `~/.ssh/config` |
| **connections.toml** | A connection you made here (stored in `connections.toml`) |
| **ssh/config + connections.toml** | A host of `~/.ssh/config` with changes of your own; see [Change a host of ssh/config](#change-a-host-of-sshconfig) |
| **PuTTY**, **SuperPuTTY** | A saved session of PuTTY or SuperPuTTY, only read; see [Sessions from PuTTY and SuperPuTTY](#sessions-from-putty-and-superputty) |
| **WSL** | A WSL distribution |
| **Local** | A local shell |
| *name of a connection file*, for example **Team Ops** | A connection from a linked connection file; see [Connection files for a team](#connection-files-for-a-team) |

If a row is too narrow, its chips are left out rather than cutting the name. In the picker, a long row shortens the
target and the source with "…" or leaves them out; the name always stays complete. The picker names the source in the
same words as the chip, for example "connections.toml" or "ssh/config + connections.toml".

Your own connections come first. Below them, each linked connection file has a block of its own with its name as the
heading; see [The blocks of connection files](#the-blocks-of-connection-files).

The switch **Grouped by tags** / **Flat list** at the right of the search field chooses the view. In **Grouped by
tags**, a connection with several tags appears under each of its tags; in **Flat list**, every connection appears once
with its tags as chips. The choice is kept in the setting **Flat connection list** (`window.connections_flat`).

The search field at the top filters by name, target, source, and `#tag` while you type. `Enter` on a row opens it;
`Enter` on a tag heading folds or unfolds the group.

The buttons at the bottom always stand in the same order, whatever you select. A button that does not apply to the
selected row is grayed out instead of disappearing, so the others keep their places:

| Button | What it does |
|---|---|
| **Connect** | Opens the selected entry. It is the highlighted main button. When a tag heading is selected, the button is **Open all** and opens every connection of the tag. |
| **Edit** | Changes the selected connection. For a host of `~/.ssh/config`, it changes your overrides; for a connection of a connection file, see [Use the connections of a read-only file](#use-the-connections-of-a-read-only-file) and [Change the connections of a file](#change-the-connections-of-a-file). For a PuTTY or SuperPuTTY session, the button is **Take over as own connection**. |
| **Delete** | Deletes one of your own connections after a confirmation; open connections and blocks stay open. For an RDP connection, its remembered password is deleted as well; if that fails, a message says that the password was left behind. For a host of `~/.ssh/config` with changes of your own, or a connection of a read-only connection file, the button is **Remove overrides**: it deletes your changes, so the original values apply again. |
| **+ SSH** | Creates a new SSH connection; see [The SSH form](#the-ssh-form) |
| **+ RDP** | Creates a new RDP connection; see [The RDP form](rdp.md#create-an-rdp-connection) |
| **Copy to connection file …** | Copies your own connections into a connection file; see [Copy connections into a connection file](#copy-connections-into-a-connection-file) |
| **Import …** | Takes over sessions of MobaXterm, PuTTY, or SuperPuTTY; see [Import connections](#import-connections) |
| **Link connection file …** | Links a connection file; see [Link a connection file](#link-a-connection-file) |

Some buttons appear after these only when they fit the selected row:

| Button | What it does |
|---|---|
| **Fold**, **Unfold** | For a tag heading or the heading of a connection file: folds or unfolds the group |
| **Manage connection files …** | For the heading of a connection file: opens the list of connection files in the Settings tab |
| **Remove overrides** | For a connection of a connection file that you may change and that has overrides of your own: deletes them |
| **Forget** | Deletes the remembered password of the selected connection |
| **Clear selection** | With several connections selected: clears the selection; see [Select several connections](#select-several-connections) |

If the block is too narrow for all buttons, the last ones move into a menu behind the button **⋯** (**More actions**)
at the end of the row; **Connect** always stays. With the keyboard, `Tab` reaches **⋯** as the last button, and `Enter`
opens its menu. In the picture, a tag is selected, so the main button is **Open all**:

![The button row of Manage with Open all, the grayed-out buttons Edit and Delete, + SSH, + RDP, and the open menu of ⋯ with Copy to connection file … grayed out, Import …, Link connection file …, and Fold](images/connections-manage-more.png)

A right-click on a connection opens a menu with **Connect**, **Connect in new tab**, and, for your own connections,
**Edit …**, **Duplicate**, **Copy to connection file …**, and **Delete …**. For a connection of a connection file, the
menu has **Edit …** and **Duplicate**, and **Delete …** when you may change the file. For an SSH connection, the menu
also has **Show durable sessions**, **End all durable sessions …**, and **Remove helper …**, as in the **Open** section,
even for a connection that is not open. After you save a connection, it is selected in the list.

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
| **Tags** | Words to group connections, separated by spaces or commas. Tags you already use are offered as chips below the field, the most used first ("+3" stands for three more); click one to add it. |
| **Key file** | A private key for this connection, tried before the keys of `~/.ssh/config`. **Choose …** opens a file dialog (mouse only). Keys of PuTTY (`.ppk`) work as well; see [PuTTY key files](ssh.md#putty-key-files-ppk). |
| **ProxyJump** | Jump hosts, several separated by commas. `none` switches off a jump host from `~/.ssh/config`. See [Jump hosts](ssh.md#jump-hosts). |
| **Shell** | A command that runs after sign-in instead of the login shell, for example `/bin/zsh` or `bash -l`; empty means the login shell |
| **Font**, **Font size**, **Color scheme** | A different look for blocks of this connection only |
| **Password from secret**, **Passphrase from secret** | A named secret to use for signing in; see [Secrets](#secrets-and-remembered-passwords) |
| **Helper** | **Ask when connecting**, **Use (installing/updating allowed)**, or **Never for this remote host**; see [Remote helper](remote-helper.md) |
| **Update helper** | Switch on **Ask before every update** to be asked before each helper update |
| **Durable sessions** | **Ask for every new shell**, **Always durable**, or **Always normal**; see [Remote helper](remote-helper.md#durable-sessions) |
| **End orphaned session** | When a durable session without a block ends: **Never (default)**, after 1 day, 7 days, or 30 days |
| **Open new blocks** | **As in the settings**, **In a new tab**, or **Next to the active block**; see [Where new blocks open](#where-new-blocks-open) |

> **Note**
> The **Shell** command applies to normal and durable shells. A durable session that starts with your command
> does not have the `tt` command (see [The `tt` command](remote-helper.md#the-tt-command)). A terminal that you open
> with **Switch user …** always starts the login shell of that user.

Click **Save** (`Enter`) to store the connection or **Cancel** (`Esc`) to leave; `Esc` works even while you are typing
in a field. If you have changed a field, `Esc` first asks "Discard the changes in this form?": **Discard** closes the
form, and **Cancel** (preselected, also `Esc`) returns to the form with what you entered. The form's **Cancel** button
closes it without asking. This applies to every form of the Connections block. The form checks your input and
shows what is wrong, for example "The port must be a number from 1 to 65535." Saving never closes blocks that are
open: they keep the connection they have. New blocks use the changed values.

### Change a host of ssh/config

Hosts from `~/.ssh/config` appear automatically, and Tangram Terminal never changes that file. If you choose **Edit** on
such a host, the form is titled "Overrides for *name* (from ssh/config)". Fields you leave empty keep the value from
`~/.ssh/config` (shown in gray); only fields you fill in are saved as an override in `connections.toml`. The row then
carries the chip **ssh/config + connections.toml**. **Remove overrides** deletes your changes again. Tags work the same
way: you can tag a host of `~/.ssh/config` without touching that file.

### Select several connections

In **Manage**, you can change or delete several connections in one go. Select them as in Windows Explorer:

| To … | Do this |
|---|---|
| Add a connection to the selection or take it out | `Ctrl`+click it, or press `Ctrl+Space` on it |
| Select a range | `Shift`+click the last one, or `Shift+Up`, `Shift+Down`, `Shift+PgUp`, `Shift+PgDn`, `Shift+Home`, `Shift+End` |
| Select all connections that are shown | `Ctrl+A`. If the search field holds text, press it twice: the first press selects the text in the search field, the second selects the connections found (for example for `#web`). If the search field is empty, one press is enough. |
| Select all connections of a tag | `Ctrl`+click the tag heading |
| Clear the selection | `Esc`, **Clear selection**, or a plain click on a row |

As soon as two or more connections are selected, a checkbox appears in front of each row; click a checkbox to select or
deselect only that connection. The selection belongs to the connection, not to the row: a connection with two tags is
marked in both groups. Connections that the search hides are taken out of the selection, so nothing you cannot see is
changed or deleted.

![The Manage section after searching for the tag web and pressing Ctrl+A twice: two hosts of ssh/config with overrides and two connections of the file Team Ops are checked, and the key hint reads Ctrl+Space chooses, Del deletes, Esc clears selection](images/connections-multi-select.png)

The buttons and the right-click menu then show the number: **Edit n …**, **Delete n …**, and **Clear selection**.
`Del` deletes the selection after a confirmation (in the search field, `Del` only edits the text). Local shells and
sessions of PuTTY and SuperPuTTY can be selected, but they are skipped when you change or delete the selection; the
form and the confirmation name them first.

**Edit n …** opens the form **Edit n connections**. It has the fields that all selected kinds of connection have, but
no **Name** and no **Host**. Every field starts unchanged: it shows the common value or "Different values". A field
changes only when its box in the column **Overwrite for all** is checked; typing into a field checks it
(`Ctrl+Space` checks or clears it from the keyboard). A checked field that you leave empty removes the value from all
selected connections, so the default applies again. For **Tags**, choose in **Change tags** whether the tags you enter
are added (**Add**), removed (**Remove**), or replace the old tags (**Replace**).

![The form Edit 4 connections with the column Overwrite for all: User is checked and set to deploy, Tags shows Different values, and Change tags is set to Add](images/connections-multi-form.png)

Saving checks every connection as the single form does. If one value is not valid for one connection, nothing is saved,
and the message names the connection and the field. For hosts of `~/.ssh/config`, the changes are saved as overrides;
`~/.ssh/config` itself never changes. Afterward, a line below the list says how many connections were changed and how
many were skipped; the selection stays.

**Delete n …** asks first and says what happens:

- Your own connections are deleted from `connections.toml`.
- For hosts of `~/.ssh/config` and connections of a read-only connection file, only your overrides are removed.
- Remembered RDP passwords are deleted as well.

**Cancel** is preselected. Open connections and blocks stay open.

**Example:** All your web servers get a new deploy user. Type `#web` in the search field, press `Ctrl+A` twice, click
**Edit 4 …**, type `deploy` into **User**, and click **Save**. The other fields of the four connections stay as they
were.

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
`connections.toml`. If PuTTY or SuperPuTTY has sessions, you first choose the source: **MobaXterm file …**,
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

A key file of an imported session that lies on another computer (a network path) is not opened until you allow it
when you connect; see [A key file on another computer](ssh.md#a-key-file-on-another-computer). If you later change the
key file of the connection, it counts as one you entered yourself and never causes the question.

A long list scrolls with the mouse wheel or its scroll bar; the buttons stay visible below it. In a short block, the
whole form scrolls instead, so that the list never becomes too small to use.

## Tags

Tags group connections. A connection can have any number of tags; tags work for SSH hosts (including those of
`~/.ssh/config`), RDP connections, and WSL distributions. Add them in the **Tags** field of the form.

- In **Manage**, the view **Grouped by tags** has one foldable section per tag with the number of its connections. A
  connection with several tags appears in each of them; connections without a tag come first. Click the arrow to fold or
  unfold a section.
- A word starting with `#` in the search field of **Manage** or in the picker filters by tag: `#pr` matches `prod`.
  Several tags match connections that have any of them; other words must match as well.
- Tags show as small chips next to the connections. If a row has no room for all of them, a chip such as **+2** counts
  the tags that are not shown; hover over it to see them.

![The picker filtered by the tag prod: its first entry opens all three matches](images/connections-picker-tag.png)

For WSL distributions, tags and the setting where blocks open are stored in `connections.toml` as `[[wsl]]` entries.

## Open many connections at once

Use **Open all** to start a group of connections together:

- In **Manage**, each tag section has an **Open all** button (also in its right-click menu).
- In the picker, a search such as `#prod` shows **Open all 3 matches** as the first entry. This also works for any
  other search that finds several connections.

Tangram Terminal first asks in which tab the blocks should open: choose a tab of this window or **New tab**, then press
`Enter` (`Esc` cancels). It opens one block per connection and arranges them. With more than eight connections, it
asks for confirmation first; connections that need a password or a host key confirmation wait for you in their blocks.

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

Next to it, the sign ∞ and a number appear while durable sessions without a block are running on connected hosts; see
[Sessions that keep running](remote-helper.md#sessions-that-keep-running).

Click the connections chip to open the connection overview, the same list as in the **Open** section with its buttons.
`Esc` or a second click closes it.

![The connection overview from the status bar with the open connection demo-server](images/connections-popup.png)

## Where new blocks open

By default, a new block (a terminal, a Directory block, a System block, and so on) opens in the tab of its connection:
in a tab that already holds blocks of that connection, otherwise in a new tab named after it (**Local** for this
computer). Splitting a block still splits. If you turn off the setting **Always open new blocks in tabs**
(`window.new_blocks_in_tabs` in *Settings › Window*; see
[Always open new blocks in tabs](blocks-tabs-windows.md#always-open-new-blocks-in-tabs)), new blocks open next to the
focused block instead. A connection can decide for itself with **Open new blocks** in its form: **In a new tab** or
**Next to the active block**; **As in the settings** follows the global setting.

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

## Connection files for a team

A **connection file** is a file in the format of `connections.toml` that a team keeps in a shared place: a network
drive, a synchronized folder (OneDrive, for example), or a Git folder. You link the file once; its connections then
appear in all connection lists in a block of their own, named as you like, and they follow every change that a colleague
saves in the file. Your own connections stay where they are, and changes that you make only for yourself are kept in
your own `connections.toml`.

You can link several connection files. Unless you switch on **Allow changes** for a file, Tangram Terminal only reads
it and never writes to it.

### Link a connection file

1. In **Manage**, click **Link connection file …**. The Settings tab opens at *Connections › Connection files* with the
   form **Link connection file**. (You can also start there; see [Settings](settings.md#connections).)
2. In **Path**, type or paste the path of the file, or click **Browse …**. The path may contain `~`, environment
   variables such as `%USERPROFILE%` (on Linux `$HOME`), or a UNC path such as `\\fs01\ops\connections.toml`; a relative
   path counts from the configuration folder.
3. **Name** is the name of the block in the connection lists. It is filled in from the file name; change it if you like,
   for example to `Team Ops`.
4. Switch on **Allow changes** only if you look after the file and want to change it from Tangram Terminal; see
   [Change the connections of a file](#change-the-connections-of-a-file).
5. Click **Link** or press `Enter`.

While you type, the form reads the file and shows what it found and how many entries would be skipped, for example
"Found 2 SSH and 0 RDP connections." After linking, a line says "Linked "Build": 2 SSH and 0 RDP connections."

![The form Link connection file with the path of a file, the name Build, Allow changes switched off, the result Found 2 SSH and 0 RDP connections, and the warning about commands](images/settings-link-file.png)

> **Important**
> Commands from the file (such as the **Shell** of an SSH connection) run without asking when you connect, as with your
> own connections. Only link files you trust.

### The blocks of connection files

![The list in Manage with your own connection office-pc and the blocks Team Ops (five connections, changes allowed) and Vendor (one connection, 2 skipped, read-only)](images/connections-team-blocks.png)

In **Manage**, in the picker (`Alt+G`, also when a widget asks for the connection), and in the Connections section of
the Settings tab, each connection file has a block of its own below your own connections. The heading of the block shows
its name and the number of its connections. Inside the block, the view that you chose applies (**Grouped by
tags** or **Flat list**), and each connection carries the name of its file as a chip. Click the heading, or select it
and press `Enter`, to fold or unfold the block. The program remembers this, and the list and the picker fold together.
While you search, every match is shown, even in a folded block; the search and `#tag` find connections in all blocks.

Chips in the heading tell more about the file:

| Chip | Meaning |
|---|---|
| **changes allowed** | **Allow changes** is on: **Edit** and **Delete** change the file for everyone who uses it |
| **read-only** | Tangram Terminal only reads the file; **Edit** keeps overrides of your own |
| **write-protected** | **Allow changes** is on, but you may not write to the file (file attribute or access rights), so it is only read |
| **n skipped** | Entries of the file that were left out; hover over the chip to see why |
| **reading …** | The file is being read for the first time |
| **not reachable**, **not answering** | The file cannot be read at the moment, for example because the network drive is not connected |
| **not found** | The file does not exist anymore |
| **faulty** | The file has a syntax error and cannot be read |

When a file that was read before cannot be read anymore, the block keeps the connections that were read last, and the
chip adds the time of that state, for example "not found, as of 2026-12-17 16:41". A message at the bottom of the window
says so once, for example "Connection file "Lab": The file does not exist (any more). The connections read last stay."
It closes by itself after a few seconds. Hover over the heading to see the path of the file and the problem. Tangram
Terminal keeps no copy of a connection file on disk: a file that cannot be read after a restart has an empty block, and
its heading says why.

A network drive that does not answer never slows down the program: each file is read in the background. When you start
the program again, blocks that were open on a connection of a file wait until that file has been read.

### Use the connections of a read-only file

The connections of a file work like your own: connect to them, open them in a new tab, give them tags, and use them in
**Open all**. What you change applies only to you:

- **Edit** opens the form "Overrides for *name* (from connection file)". The values of the file are shown in gray;
  fields that you fill in are saved as your own override in `connections.toml`, for example another **User** or your own
  **Key file**. The connection file stays unchanged, and the name cannot be changed. **Reset to connection file values**
  empties all fields of the form.
- If the file names a key file on another computer (a network path), the block asks before it opens it; see
  [A key file on another computer](ssh.md#a-key-file-on-another-computer). A key file that you enter yourself here
  never causes the question.
- **Remove overrides** deletes your overrides, so the values of the file apply again.
- **Duplicate** copies it into one of your own connections, which you can then change freely.

Your overrides are kept even if the file cannot be read for a while. They no longer apply after you unlink the file.

### Change the connections of a file

Whoever looks after a connection file can change it from Tangram Terminal. Switch on **Allow changes** for the file
(*Settings › Connections › Connection files*); the heading of its block then shows **changes allowed**.

- **Edit** opens the form with the field **Applies to**, preset to **only me (override)**: the form of your own
  overrides, as for a read-only file. Switch **Applies to** to **everyone in "*file*"** to get the form "Edit *name* in
  "*file*" (for everyone)"; when you save it, the connection changes in the file for everyone who uses it. What you
  have typed so far is taken over into the other form for the fields that both forms have. If you rename the
  connection for everyone, the new name applies to everyone; your own overrides, the password binding, and your
  remembered password move to the new name.
- **Delete** deletes the connection from the file for everyone, after a confirmation that names the file.
- **+ SSH** and **+ RDP** have the field **Applies to** as well: choose **only me** to create one of your own
  connections, or **everyone in "*file*"** to add the connection to that file.

![The form Overrides for web-03 (from connection file) with the list Applies to open: only me (override), which is chosen, and everyone in "Team Ops"](images/connections-team-edit.png)

Passwords are never written into a connection file. The form for everyone has no fields for **Password from secret** and
**Passphrase from secret**; choose them in the form with **Applies to** at **only me (override)**.

You can also change or delete several connections of a file together (see
[Select several connections](#select-several-connections)). If all selected connections come from files that you may
change, the form **Edit n connections** has the field **Applies to**, preset to **only me (override)**; choose
**everyone in "*file*"** to write the change into the files. If only some of them come from such files, all of them are
changed only for you. **Delete n …** deletes connections of such files from their file and removes only your overrides
from the others. A message below the list then says, for each file, what was written.

### When colleagues change the file at the same time

Tangram Terminal checks every linked file every few seconds and picks up your colleagues' changes automatically.
When you save a change, it reads the file once more just before writing and changes only that one connection: comments,
the order of the entries, and fields that it does not know stay as they are.

If a colleague changed or deleted the same connection after you opened the form, your change is not saved, so your
colleague's change is not overwritten. The form stays open and says what happened:

![The red message "web-03" was changed in the connection file in the meantime (now deploy@192.0.2.113). Your change was not saved, so nothing of your colleague's is overwritten. Open the connection again to change the new state. Below it the buttons Save and Cancel.](images/connections-team-conflict.png)

Click **Cancel** and open the connection again to change the new state. Other messages of this kind:

| Message | What to do |
|---|---|
| "The connection file already has a connection named "…"." | Choose another name |
| "The connection file has several connections named "…"; it is not clear which one is meant. Please correct the file itself." | Correct the file in an editor |
| "The file kept changing while it was being written (others are writing to it). Please try again." | Save again a moment later |
| "The connection file "…" is write-protected for you (file attribute or access rights); the program does not change it." | Ask whoever looks after the file for write access, or save the change with **Applies to** set to **only me (override)** |
| "The file has an error and is not changed: …" | Correct the syntax error in the file |

### Copy connections into a connection file

To share your own connections, select one or more of them in **Manage** and click **Copy to connection file …** (also
in the right-click menu). Only your own SSH and RDP connections can be copied.

![The form Copy 1 connection to a connection file with the file Team Ops, the checkbox copy the user name, the checkbox Move remove my own ones afterward switched off, Same name skip, and the list Will be copied with office-pc](images/connections-team-copy.png)

| Field | What it is for |
|---|---|
| **Connection file** | A linked file that you may change, or **Create new file …** |
| **Path of the new file**, **Name of the block** | Only for a new file: where it is created (**Browse …** opens a save dialog) and the name of its block; the name is taken from the file name if you leave it empty |
| **User**, **Key file** | **copy the user name**, **copy the key file**: switch them off if they are personal |
| **Same name** | What happens if the file already has a connection with that name: **skip**, **replace**, or **rename** |
| **Move** | **remove my own ones afterward**: deletes your own connections once they are in the file (off by default) |
| **Will be copied** | One line for each connection, with what is copied along and what happens to its name |

Click **Copy**. Afterward, the copy is selected in the list. Your own connections stay unless you switched on
**remove my own ones afterward**. Then only those that were written into the file are deleted; if writing fails,
nothing is deleted. Two things are never copied:

- Stored passwords.
- Your decisions about the [remote helper](remote-helper.md#install-the-helper) and
  [durable sessions](remote-helper.md#turn-durable-sessions-on-or-off) for these connections: whether to use the helper,
  how to handle a helper update, whether new shells are durable, and when an orphaned durable session ends
  (`helper`, `helper_update`, `durable`, and `durable_orphan`). They stay personal; each colleague is asked or chooses
  them for themselves.

When you move connections, these decisions stay with you as overrides of the copy, together with a user name or key
file that you did not copy along, so that you can go on signing in as before.

With **Create new file …**, the file is created and linked at once with **Allow changes** on, and a line says, for
example, "Connection file "Lab" created with 1 connection and linked (changes allowed)." An existing file is never
replaced by a new one.

### Passwords and connection files

- A connection file never brings passwords. Entries such as `password_secret` in the file are ignored.
- Remembered passwords belong to the target. For SSH, a remembered password is always stored for `user@host:port`; for
  RDP, the password of a connection of a file is stored for that connection and its target. If someone changes the
  target in the file, the password is not sent to the new target, and you are asked again.
- If you choose **Password from secret** in your overrides, the secret is bound to the current target. If the target in
  the file changes later, the form says "The password was saved for …; the connection now points to …. That is why it is
  not used." If the new target is right, switch on **bind to the new target …** under **Bind password** and save.

### Manage and unlink connection files

*Settings › Connections › Connection files* lists every linked file as a card with its name, the number of connections,
and the chips of its state. There you can rename the block (**Name**), change the **Path** (**Browse …**), switch
**Allow changes** on or off, change the order of the blocks (**Move up**, **Move down**), and **Unlink …** a file.

Unlinking asks first and leaves the file itself unchanged. Your overrides of its connections and bound passwords stay in
your settings but no longer apply, not even when you link the file again. Passwords remembered for its RDP connections
are deleted.

### What a connection file looks like

A connection file has the same format as `connections.toml`
(see [The file `connections.toml`](#the-file-connectionstoml)): `[[ssh]]` and `[[rdp]]` entries. An existing
`connections.toml` can be linked as it is.

```toml
# Connections of the operations team.

[[ssh]]
name = "gateway"
host = "gw.example.com"
user = "ops"
tags = ["prod"]

[[ssh]]
name = "web-03"
host = "192.0.2.13"
proxy_jump = "gateway"
tags = ["prod", "web"]

[[rdp]]
name = "admin-desk"
host = "192.0.2.60"
domain = "EXAMPLE"
tags = ["tools"]
```

The file is read entry by entry, so one mistake does not hide the whole file:

- A field that Tangram Terminal does not know is ignored; the entry is used.
- An entry without a name or with a wrong value (for example text as the port) is skipped.
- If two entries of the same kind have the same name (ignoring case), only the first is used.
- `[[wsl]]` entries are ignored, because WSL distributions belong to each computer.
- Only a syntax error makes the whole file unreadable (**faulty**).

Skipped entries are counted in the chip **n skipped**. The file can be up to 4 MB.

A `proxy_jump` of a connection in a file looks for the jump host in the same file first. A name that you type in the
picker never finds a connection of a file: choose those connections from the lists.

The list of linked files is stored in `connection-files.toml` in the configuration folder. You do not need to edit it;
the Settings tab does it for you:

```toml
[[file]]
id = "k3x9q2ab"
name = "Team Ops"
path = '\\fs01\ops\connections.toml'
allow_changes = true
```

`id` is fixed when you link the file; it is part of the identity of its connections, so that saved layouts and
overrides survive renaming the block. `folded = true` marks a folded block. Your overrides of a connection of a file are
stored in your own `connections.toml` as an entry whose name starts with `team:` and the `id` of the file, for example
`name = "team:k3x9q2ab/web-03"`.

## The file `connections.toml`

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
| `shell` | A command that runs after sign-in instead of the login shell (the **Shell** field of the form); not set: the login shell |
| `init_script` | Commands after signing in, for example `"cd /srv/app"`; reserved for later versions and not used yet |
| `password_secret`, `passphrase_secret` | Names of named secrets |
| `font_family`, `font_size`, `theme` | The look of blocks of this connection |
| `helper` | `true`: use the helper; `false`: never; not set: ask |
| `helper_update` | `"auto"` (default) or `"ask"` |
| `durable` | `true`: always durable; `false`: always normal shells; not set: ask for every new shell |
| `durable_orphan` | `"never"` (default), `"1d"`, `"7d"`, or `"30d"` |
| `tags` | A list of tags, for example `["customerA", "prod"]` |
| `open_in_tab` | `"tab"` or `"beside"`; not set: as in the settings |

Fields of an `[[rdp]]` entry: `name`, `host`, `port`, `user`, `domain`, `password_secret`, `keyboard_layout`,
`clipboard`, `send_navigation_keys`, `legacy_security`, `send_user_name`, `tags`, and `open_in_tab`, explained in
[Remote desktop (RDP)](rdp.md). A `[[wsl]]` entry has `name`, `tags`, and `open_in_tab`.

## See also

- [SSH](ssh.md)
- [Remote helper](remote-helper.md)
- [Remote desktop (RDP)](rdp.md)
- [Use cases: share connections in a team](use-cases.md#share-connections-in-a-team)
