# Remote helper

The remote helper is a small program that Tangram Terminal copies to your SSH hosts, with your consent. It makes the SSH
host a full partner: you can browse and edit its files, watch its CPU and processes, keep shells running when the
connection drops, open things from its shell with the `tt` command, and work as another user. Without the helper, an SSH
connection is a plain terminal. This chapter explains how to install, update, and remove the helper, and describes
everything it enables.

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

## What the helper does

The helper is one small file (about 1.4 MB; the bar that offers it shows the size) in the folder `~/.tangram` of your
user on the SSH host. It exists for Linux hosts on x86-64 and ARM64 and is started only when it is needed. It makes
these features work:

| Feature | Where it is described |
|---|---|
| Directory blocks and file blocks on the SSH host, file transfers in both directions | [Files](files.md) |
| System and Processes blocks of the SSH host | [System and processes](system.md) |
| Durable sessions: shells that survive dropped connections and restarts | [Durable sessions](#durable-sessions) |
| The `tt` command in the shells on the SSH host | [The `tt` command](#the-tt-command) |
| Working as another user (sudo and su) | [Run as another user](#run-as-another-user) |

Nothing happens on the SSH host without your answer. The helper needs no root rights, opens no network port, and talks
to Tangram Terminal only through the SSH connection that exists anyway.

## Install the helper

The first time you open a terminal on an SSH host that has no helper, a bar appears over the block:

![The bar offering to install the helper with the buttons Install, Not now, and Never for this remote host](images/helper-install-bar.png)

| Button | What it does |
|---|---|
| **Install** | Copies the helper to `~/.tangram` and starts it when needed. **Durable sessions** are switched on for this connection; you can turn them off in the block menu (☰ in the block header). |
| **Not now** | Does nothing; you are asked again the next time you connect. |
| **Never for this remote host** | Stops asking for this host. You can change your mind in the connection's **Helper** field. |

Blocks that need the helper (a Directory block, a System block …) show their own **Install …** button when you open them
on an SSH host without a helper. The installation checks the file with a checksum, creates the folder for your user
only, and deletes a damaged copy without running it. While the helper is being copied, the Connections block shows
"installing the helper" and offers **Cancel installation**.

The **Helper** field of the [connection form](connections.md#the-ssh-form) holds your decision permanently: **Ask when
connecting** (default), **Use (installing/updating allowed)**, or **Never for this remote host**.

### What you can see about the helper

Blocks that depend on the helper show its state:

| Text | Meaning |
|---|---|
| Checking the helper on the remote host … | Tangram Terminal checks whether a helper is there |
| The helper is not installed on the remote host. | Install it, or choose **Not now** |
| Copying the helper to the remote host … | Installation in progress |
| Helper ready (starts when needed) / Helper running. | All good |
| The helper is switched off for this remote host (connection settings). | You chose **Never for this remote host** |

If the installation fails, the message says why. The usual reasons:

| Message | What to do |
|---|---|
| Not enough space on the host | Free some space or quota in your home folder |
| Programs may not run in `~/.tangram` (probably the home folder is mounted with "noexec") | The administrator of the SSH host has to allow it; without it, use plain terminals |
| The folder belongs to another user or is a symbolic link | Tangram Terminal refuses to install into a folder that is not safely yours; remove the link or the folder yourself |
| The checksum does not match | The transfer was damaged; the file was deleted and not run. Try again. |
| The helper exists for Linux only / not for this architecture | Other systems and processors are not supported |

## Update the helper

If the SSH host has a helper of another version than your program, the same bar offers **Update**, **Not now**, and
**Never for this remote host**. If **Ask before every update** is switched on in the **Update helper** field of the
connection form (`helper_update = "ask"`), you are asked every time. Otherwise, Tangram Terminal updates the helper
automatically from then on (you have agreed to the helper once). While durable sessions are running, they keep using the
old version; the update waits for a later connection with no session running, and the program tells you: "A new version
of the helper … is waiting".

## Remove the helper

Right-click the SSH connection in the **Manage** or **Open** section of the [Connections block](connections.md#open)
and choose **Remove helper …**. It does not matter whether the connection is open: if it is not, Tangram Terminal
connects for this purpose only and closes the connection again afterward. Questions such as a host key confirmation or
a password prompt appear above the Connections block; no terminal block opens.

The helper is removed only while no durable session is running on the SSH host:

- **No session is running.** The question says so. **Remove** deletes `~/.tangram` on the SSH host, and the next
  connection asks again whether to install the helper.
- **Sessions are running.** The question names them and offers **End all and remove**. Everything that runs in them is
  lost. **Cancel** changes nothing.
- **The helper does not start, or it is a different version.** The question says that it could not be determined
  whether sessions are running; if you confirm, any running sessions end.

If Tangram Terminal already knows that no helper is installed, **Remove helper …** is grayed out. If it finds that out
only when you choose the entry, a line below the list says so and nothing else happens.

## The `tt` command

`tt` is a small command that you type in the shell of a block. It asks Tangram Terminal to open something in a block
next to the one you are working in. On an SSH host, it needs the helper and works only in shells that Tangram Terminal
started itself. In local shells that Tangram Terminal started, it works for this computer. It always refers to the
computer or SSH host whose shell you typed it in.

| Command | What it does |
|---|---|
| `tt view <path>` | Opens a folder in a Directory block, or a file by its type (editor, image, Markdown, table, or log view) as a tab of a file block |
| `tt edit <file>` | Opens a file in the editor. A file that does not exist yet (its folder must exist) opens as an empty editor and is created when you save. |
| `tt monitor` (or `tt mon`) | Opens the System block of that computer or SSH host |
| `tt procs` (or `tt ps`) | Opens the Processes block of that computer or SSH host |
| `command \| tt view` | Shows the output of a command live in a log view |
| `tt view -- command args …` | Runs the command in this shell and shows its output live: standard output and standard error in different colors, each switchable, with the exit code at the end |
| `tt help` (also `tt`, `-h`, `--help`, `-?`, `/?`) | Shows the help |
| `tt --version` (or `-V`) | Shows the version (on an SSH host, the version of the helper) |

![An SSH terminal on demo-server with the Directory block that tt view opened below it](images/helper-tt-view.png)

The block shows the files of the SSH host where you typed the command, not those of your computer. Paths may be relative
to the current folder of the shell. Put paths with spaces in quotes.

### Show the output of a command

`command | tt view` follows a pipe: the output appears as it is produced, for example `journalctl -f | tt view`. It
opens as a tab in the file block of the connection (the one you used last, otherwise a new file block), like a file with
`tt view`. See [Editor and viewers](editor-and-viewers.md) for the log view.

`tt view -- make test` runs the command itself. The log view has a switch for standard output and one for standard
error, shows the exit code at the end, and `tt` ends with the same exit code, so scripts can rely on it. Closing the tab
or the block while the command runs asks first and then stops it. **Save as …** in the block menu writes what is shown
to a file. The command gets no input; interactive programs do not work this way.

**Example:** You start a long build on a server and want to scroll and search its output without crowding the terminal:
run `tt view -- make -j8` in the terminal on the server. The output opens next to the terminal in a log view; search
with `Ctrl+F`, and when the build ends, the exit code is shown at the bottom.

### Exit codes and messages

`tt` behaves the same on this computer and on an SSH host. `/?` after a command (for example `tt view /?`) shows the
short usage; `tt help` shows the full help. A wrong or incomplete command names the command as you typed it and shows
the short usage with the pointer "More: tt help"; for example `tt view` without a path says "tt view: path
missing", and an unknown command says that it is unknown.

`tt` ends with 0 when it opened something (or showed the help), 1 for an error (path missing, Tangram Terminal not
reachable, or block closed), and 2 for wrong use. Its messages are in the language of the shell (`LANG` on the SSH host)
and say what is wrong, for example:

- "Tangram Terminal is not connected to the helper of this connection" (the connection was lost, or the shell was not
  started by Tangram Terminal)
- "… does not exist"
- "Too many output streams at the same time; please close one of their blocks."
- "The Tangram Terminal connected to this helper does not know this command (older version); please update Tangram
  Terminal."

## Durable sessions

A durable session is a shell on the SSH host that keeps running when your connection drops, your computer sleeps, or you
quit Tangram Terminal. When you connect again, the block attaches to the same shell and shows what happened in the
meantime. A durable block has the chip **durable** in its header.

![The header of an SSH terminal block with the chips SSH, durable, and connected](images/block-header.png)

Durable sessions need the helper. After you install it, they are on for that connection. Until then, every new shell on
a connection that does not have a setting yet asks:

![The question "Use a durable session?" with the choices Normal and Durable and the option Don't ask again](images/helper-durable-ask.png)

Choose **Normal** or **Durable** with `Left` and `Right` and press `Enter`; `Space` selects **Don't ask again**, which
stores the answer in the connection (the **Durable sessions** field of its form: **Ask for every new shell**, **Always
durable**, or **Always normal**).

### When the connection breaks

The block does not close. A bar tells what is going on:

| Bar | Meaning |
|---|---|
| Disconnected – reconnecting … (next attempt in 12 s; reason) | The program tries again by itself, at growing intervals. Click **Connect now** to try at once. |
| Disconnected by you. Enter: connect | You disconnected on purpose, so nothing is retried. Press `Enter` to connect again. |
| Disconnected – reason. Enter: connect | Nothing is retried. Press `Enter` to connect again. |
| Session lost: it no longer runs on the remote host (restarted?) | The session is gone, for example after a reboot. Click **New shell** to start a new one. |
| Input discarded: the session is not connected right now. | Keys you typed while disconnected are not stored |

A durable session does not reconnect by itself when the host key of the SSH host has changed, is marked as revoked, or
is unknown while `StrictHostKeyChecking yes` forbids asking. The bar names the reason and waits until you press `Enter`;
see [Host keys](ssh.md#host-keys).

After reconnecting, the shell shows what it printed meanwhile. If the output was too long, a line "[Part of the output
during the disconnection is lost]" marks the gap. On Linux, durable sessions reconnect at once after the computer wakes
up or the network changes.

If the helper cannot start a session, the terminal says why and offers `Enter` to try again, or **Start normal shell**.

### Resume a session when you connect

When a new durable block connects (with `Alt+G`, from the Connections block, as a new block, or from a saved tab),
Tangram Terminal first looks for free durable sessions on the SSH host, that is, sessions that no block shows, for
example sessions you kept running when you closed their blocks:

- If none is free, a new session starts.
- If exactly one is free and runs as the user of the connection, the block resumes it at once.
- If several are free, or if the only free one runs as another user (for example `root`), the block lists them, so that
  nobody lands in a session of another user without a question:

![The list "Running durable sessions on demo-server" with two bash sessions and the buttons Resume, New session, Open all, and End session](images/helper-durable-resume.png)

| Button | Key | What it does |
|---|---|---|
| **Resume** | `Enter` | Attaches the block to the selected session (select with `Up` and `Down`) |
| **New session** | `N` | Starts a new session and leaves the others running |
| **Open all** | `A` | The block resumes the selected session; every other free session opens in its own block beside it |
| **End session** | `Del` | Ends the selected session after a confirmation; the list stays open |

`Esc` connects nothing: the block says "Not connected: no durable session chosen." Press `Enter` to look for free
sessions again. A saved tab or workspace remembers which session each block showed, and its blocks resume exactly these
sessions if they are still free; a block that remembers a session takes it up without a question, even one that runs as
another user. A session that runs as another user (see [Switch user …](#run-as-another-user)) is offered in the list as
well, with that user in its row. Shells of **Switch user …** and normal shells never ask.

### Turn durable sessions on or off

- **For one block.** Choose **Turn durable session off** (or **Turn durable session on**) in the block menu. Switching
  ends the running shell and starts a new one of the other kind; the program asks first.
- **For a connection.** The **Durable sessions** field of the connection form.
- **Orphaned sessions.** A durable session that no block is attached to ends after a time you choose per connection with
  **End orphaned session**: never, after 1 day (default), 7 days, or 30 days.

### End a session on purpose

Closing a durable block asks what to do with the shell: **End** the shell on the SSH host, or choose **Keep running**
and open it again later from the Connections block (the session is listed below its connection in the **Open** section).
To end a session from there, select it and click **End session** or choose **End …** in its context menu. The shell and
all programs in it end. The **Disconnect** buttons only close the connection and keep the sessions.

> **Note**
> Some servers end all processes of a user at logout (`KillUserProcesses=yes` in systemd-logind). There, durable
> sessions cannot survive a dropped connection, and Tangram Terminal warns you. Only the server's administrator can
> change this (for example with `loginctl enable-linger`).

**Example:** You run a data import on a server over a flaky hotel Wi-Fi. Use a durable session: when the Wi-Fi drops,
the block shows "Disconnected – reconnecting …" and the import keeps running on the server. When the connection is back,
you are attached to the same shell and see the progress that was printed meanwhile.

### Show the durable sessions of a connection

To see which durable sessions are running on an SSH host, even if no block shows them, right-click the connection in the
**Open** or **Manage** section of the Connections block. The menu of an SSH connection has three entries:

| Entry | What it does |
|---|---|
| **Show durable sessions** | Lists the sessions that are running on the SSH host |
| **End all durable sessions …** | Ends all durable sessions of the SSH host, after a question |
| **Remove helper …** | Removes the helper; see [Remove the helper](#remove-the-helper) |

![The menu of an SSH connection in the Open section with Open in new block, Reconnect, Disconnect, Show durable sessions, End all durable sessions …, and Remove helper …](images/connections-ssh-menu.png)

The menu works for a connection that is not open, too: Tangram Terminal connects only for this purpose, asks the
questions that the sign-in needs above the Connections block, and closes the connection again when it is done. It never
installs the helper for this. Without a helper, a line below the list says "No helper is installed on demo-server, so no
durable sessions are running there." If the helper on the SSH host has a different version, the question "Update the
helper now?" appears; updating keeps running sessions. If the helper is switched off for the connection (**Never for
this remote host**), the line says so.

The list appears over the Connections block:

![The list "Durable sessions on demo-server" with two sessions, their chips open, and the buttons Go to block, End …, End all …, and Close](images/connections-durable-sessions.png)

Each row shows the title of the session (the title of its block, or else the program that runs in it) and, if it was
started with [Switch user …](#run-as-another-user), the user it runs as. The chip **open** means that a block of this
Tangram Terminal shows the session; **attached** means that another program, for example a second Tangram Terminal, is
connected to it. The row also shows when the session started.

| Button | What it does |
|---|---|
| **Go to block** | For a session that is open in a block: jumps to that block |
| **Open in new block** | For a session that is not open: attaches a new block to it |
| **End …** | Ends the selected session, after a question |
| **End all …** | Ends every session of the list, after a question |
| **Close** | Closes the list |

With the keyboard, `Up`, `Down`, `Home`, and `End` move the selection, `Enter` does what the first button does,
`Del` is **End …**, and `Esc` closes the list.

> **Important**
> Ending a session ends its shell and every program in it on the SSH host, even if a block shows it right now.
> Unsaved work in those programs is lost.

## Run as another user

Sometimes you need to work on an SSH host as another user, usually `root`. Choose **Switch user …** in the block menu
of a block on an SSH host.

![The block menu of an SSH terminal with Open directory here (demo-server), System of demo-server, Processes of demo-server, Turn durable session off, Switch user …, Disconnect, and Reconnect](images/block-menu.png)

![The dialog Switch user with its explanation, which scrolls in a narrow block, and the buttons root, Switch, and Cancel](images/helper-run-as.png)

The dialog is titled "Switch user – *host*". If the connection is an alias of `~/.ssh/config`, the title names the alias
and the host behind it, for example "Switch user – web-01 (192.0.2.11)". The dialog has a field for the user name and
buttons for quick choices: **root**, the users you switched to on this connection before, and, in a block that already
runs as another user, **Back to *user*** (your sign-in user). **Switch** confirms. For a terminal, a new terminal opens
next to it as the chosen user, and the old one stays as it is. For a Directory, System, Processes, or file block, the
block itself changes to that user, so it sees that user's files.

The switch uses `sudo` first, with the password of the user you are signed in as, if `sudo` asks for it. A dialog asks
for that password; select **Remember password (in the Windows Credential Manager)** (on Linux **Remember password (in
the keyring)**) to store it. See [Secrets](connections.md#secrets-and-remembered-passwords). If `sudo` refuses ("sudo
does not allow … to work as …"), the dialog offers **Try with su**; `su` asks for the password of the target user. In a
terminal, the block shows "Enter starts su", and you type the password into the terminal yourself, so the password never
passes through Tangram Terminal there.

A block that runs as another user shows a chip such as **as root** (or **as *user* (su)**). New blocks opened from it
use the same user. The password is sent once; after a restart, the block shows "Password needed" and asks again, unless
you remembered it. If the password is wrong, Tangram Terminal tells you and asks again; **Forget stored password**
deletes a remembered one.

| Message | Meaning |
|---|---|
| The password was refused. | Wrong password; try again |
| The remembered password was refused; it will not be sent again. | Enter the new password |
| sudo refuses on … without asking for a password. Try su …? | `sudo` is set up to refuse; use **Try with su** |
| sudo or su is not installed on … | The SSH host cannot switch users this way |
| The user … does not exist on … | Check the name |

> **Note**
> A block that works as another user also deletes into that user's trash, not your own. The block says so when you
> delete something.

**Example:** You want to read a log that only `root` may read. In an SSH terminal, open the block menu, choose **Switch
user …**, choose **root**, and enter your password. A new terminal opens as root; in it, `tt view /var/log/auth.log`
opens the file in a log view next to it, and your first terminal keeps running as your own user.

## See also

- [Connections](connections.md)
- [SSH](ssh.md)
- [Files](files.md)
- [System and processes](system.md)
