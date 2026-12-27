# Remote helper

The remote helper is a small program that Tangram Terminal copies to your SSH hosts, with your consent. It makes the SSH
host a full partner: you can browse and edit its files, watch its CPU and processes, keep shells running when the
connection drops, open things from these shells with the `tt` command, and work as another user. Without the helper, an
SSH connection is a plain terminal. This chapter explains how to install, update, and remove the helper, and describes
everything it enables.

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

## What the helper does

The helper is one small file (about 1.6 MB; the bar that offers it shows the size) in the folder `~/.tangram` of your
user on the SSH host. It exists for Linux hosts on x86-64 and ARM64 and is started only when it is needed. It makes
these features work:

| Feature | Where it is described |
|---|---|
| Directory blocks and file blocks on the SSH host, file transfers in both directions | [Files](files.md) |
| System and Processes blocks of the SSH host | [System and processes](system.md) |
| Durable sessions: shells that survive dropped connections and restarts | [Durable sessions](#durable-sessions) |
| The `tt` command in durable sessions on the SSH host | [The `tt` command](#the-tt-command) |
| Working as another user (sudo and su) in a block of its own | [Run as another user](#run-as-another-user) |
| Switching the user inside a durable session | [Switch the user with `tt sudo` and `tt su`](#switch-the-user-with-tt-sudo-and-tt-su) |

Nothing happens on the SSH host without your answer. The helper needs no `root` rights, opens no network port, and talks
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
| Programs may not run in `~/.tangram` (probably the home folder is mounted with "noexec") | Ask the administrator of the SSH host to allow it; until then, use plain terminals |
| The folder belongs to another user or is a symbolic link | Remove the link or the folder yourself; Tangram Terminal does not install into a folder that is not safely yours |
| The checksum does not match | Try again; the transfer was damaged, and the file was deleted without being run |
| The helper exists for Linux only / not for this architecture | Use plain terminals on this host; other systems and processors are not supported |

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
connects for this purpose only and closes the connection again afterward, unless blocks use it (including blocks that
are still waiting to connect). Questions such as a host key confirmation or a password prompt appear above the
Connections block; no terminal block opens.

The helper is removed only while no durable session is running on the SSH host:

- **No session is running.** The question says so. **Remove** deletes `~/.tangram` on the SSH host, and the next
  connection asks again whether to install the helper.
- **Sessions are running.** The question names them and offers **End all and remove**. Everything that runs in them is
  lost. **Cancel** changes nothing.
- **The helper does not start, or it has a different version.** The question says that it could not be determined
  whether sessions are running; if you confirm, any running sessions end.

Removing ends all processes that the helper started for your user on that SSH host: its session service, blocks that run
as [another user](#run-as-another-user), and shells opened with
[`tt sudo` or `tt su`](#switch-the-user-with-tt-sudo-and-tt-su). It also ends what other windows, or another computer
that is signed in as the same user, use there. A message at the bottom of the window shows the result:

| Message | Meaning |
|---|---|
| Helper on … removed. It will ask again at the next connect. | Done |
| Helper on … removed, ending 2 shells of other users (tt sudo, tt su). … | The same, and that many shells of `tt sudo` and `tt su` ended |
| Processes of Tangram Terminal on … could not be ended (PID …). Nothing was deleted. | The helper is still installed. End the processes with these numbers yourself and try again. |
| … on … was deleted. It could not be checked whether processes of Tangram Terminal are still running there (/proc is missing). | The files are gone, but the SSH host does not show its processes |
| On … a shell of another user still runs; it cannot be ended without that user's rights (PID …). | The helper is removed. End the shell as that user or as `root`. |
| Folders stayed on … that belong to another user or are in use: … | The helper is removed. The next `tt sudo` or `tt su` to that user deletes what is left. |

After the removal, Tangram Terminal no longer counts any durable session on that SSH host, neither in the status bar
nor in the question when you quit. A block that showed a session says "[Session ended] – Enter: new session". A block
that was still waiting to connect starts a new shell when you connect it. Until you install the helper again, new shells
on that SSH host are normal shells. The next time you connect, Tangram Terminal asks again whether to install it.

If Tangram Terminal already knows that no helper is installed, **Remove helper …** is grayed out. If it finds that out
only when you choose the entry, a message says so and nothing else happens.

## The `tt` command

`tt` is a small command that you type in the shell of a block. It asks Tangram Terminal to open something in a new
block, by default in the tab of the connection you are working on; see
[Always open new blocks in tabs](blocks-tabs-windows.md#always-open-new-blocks-in-tabs). On an SSH host, it needs the
helper and exists only in [durable sessions](#durable-sessions); a normal SSH shell has no `tt`. On this computer, it
works in the local shells that Tangram Terminal started. It always refers to the computer or SSH host whose shell you
type it in.

| Command | What it does |
|---|---|
| `tt view <path>` | Opens a folder in a Directory block, or a file by its type (editor, image, Markdown, table, or log view) as a tab of a file block |
| `tt edit <file>` | Opens a file in the editor. A file that does not exist yet (its folder must exist) opens as an empty editor and is created when you save. |
| `tt monitor` (or `tt mon`) | Opens the System block of that computer or SSH host |
| `tt procs` (or `tt ps`) | Opens the Processes block of that computer or SSH host |
| `command \| tt view` | Shows the output of a command live in a log view |
| `tt view -- command args …` | Runs the command in this shell and shows its output live: standard output and standard error in different colors, each switchable, with the exit code at the end |
| `tt sudo [-u <user>]` | Opens a shell as another user with `sudo`, as `root` without `-u`, in the same terminal; only in durable sessions. See [Switch the user with `tt sudo` and `tt su`](#switch-the-user-with-tt-sudo-and-tt-su). |
| `tt su [<user>]` | The same with `su` |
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
run `tt view -- make -j8` in a durable session on the server. The output opens in a log view in the same tab; search with
`Ctrl+F`, and when the build ends, the exit code is shown at the bottom.

### Exit codes and messages

`tt` behaves the same on this computer and on an SSH host. `/?` after a command (for example `tt view /?`) shows the
short usage; `tt help` shows the full help. A wrong or incomplete command names the command as you typed it and shows
the short usage with the pointer "More: tt help"; for example `tt view` without a path says "tt view: path
missing", and an unknown command says that it is unknown.

`tt` ends with 0 when it opened something (or showed the help), 1 for an error (path missing, Tangram Terminal not
reachable, or block closed), and 2 for wrong use. `tt view -- command` ends with the exit code of the command, and
`tt sudo` and `tt su` end with the exit code of the shell they opened (1 if the switch failed). The messages of `tt` are
in the language of the shell (`LANG` on the SSH host) and say what is wrong, for example:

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
- If exactly one is free and was started as the user of the connection, the block resumes it at once. If you switched
  the user in it with [`tt sudo` or `tt su`](#switch-the-user-with-tt-sudo-and-tt-su), you are back in the shell of that
  other user; the chip in the block header names the user.
- If several are free, or if the only free one was opened as another user with [Switch user …](#run-as-another-user),
  the block lists them:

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
  **End orphaned session**: **Never (default)**, after 1 day, 7 days, or 30 days. With the default, it runs until you
  end it or the SSH host restarts, so Tangram Terminal reminds you of it; see
  [Sessions that keep running](#sessions-that-keep-running).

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

### Sessions that keep running

A durable session keeps running without a block, and even without Tangram Terminal. So that none is forgotten, the
program shows them in four places:

- **When you connect.** If sessions without a block are running on the SSH host, a pop-up message says so, for example
  "2 durable sessions are running on demo-server, the oldest since 2026-12-26 09:15." It also counts sessions that have
  ended but whose last output nobody has read yet. **Show** opens the
  [list of the sessions](#show-the-durable-sessions-of-a-connection). The message appears once per connection and
  disappears by itself.
- **In the status bar.** Next to the number of connections, a chip with the sign ∞ counts the durable sessions without a
  block on all connected hosts. Hover over it to see the number and the oldest one for each host; click it to open the
  list. If there are sessions on several hosts, you choose the host first. The chip is yellow if a shell of `root` is
  among them.
- **When you quit.** If durable sessions are running, with or without a block, Tangram Terminal asks every time you quit
  whether to keep them running, as described below.
- **In the Connections block.** For a host that is not connected, the block shows the sessions that were last seen
  there; see
  [Durable sessions of hosts that are not connected](connections.md#durable-sessions-of-hosts-that-are-not-connected).

![The pop-up message "2 durable sessions are running on demo-server" with the chip as root and the button Show, and below it the status bar with the chip ∞ 2](images/helper-sessions-notice.png)

For the message, the chip, and the question when quitting, one block on the connection is enough. It does not have to be
a terminal: a Directory, System, Processes, or file block counts as well, even if it works as
[another user](#run-as-another-user). The helper must be installed, and the **Helper** field of the connection must be
set to **Use (installing/updating allowed)**, as it is after you click **Install**.

The question when quitting starts with "Durable sessions keep running:" and names each connection with the number of its
sessions:

![The question "Durable sessions keep running" with the line demo-server: 3 sessions – with a shell as root, and the buttons Keep running, End all, and Cancel](images/helper-quit-question.png)

| Button | Key | What it does |
|---|---|---|
| **Keep running** | `Enter` | Quits Tangram Terminal; the sessions keep running |
| **End all** | none | Ends the sessions first and then quits. Their shells and all programs in them are lost. |
| **Cancel** | `Esc` | Does not quit |

Hosts that are not connected are marked "not connected", with the time their sessions were last seen; **End all** then
ends these sessions the next time you connect. If the time of **End orphaned session** has passed for them, the line
says "time limit passed". If only such sessions are left, the question starts with "These durable sessions have probably
ended:". If a session could not be ended, Tangram Terminal says so and stays open.

If a shell of another user from [`tt sudo` or `tt su`](#switch-the-user-with-tt-sudo-and-tt-su) is running in a session,
all four places name it, for example "with a shell as root". The question when quitting repeats it in a line of its own:
"A shell as root is running on: demo-server".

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
installs the helper for this. Without a helper, a message says "No helper is installed on demo-server, so no
durable sessions are running there." If the helper on the SSH host has a different version, the question "Update the
helper now?" appears; updating keeps running sessions. If the helper is switched off for the connection (**Never for
this remote host**), the message says so.

The list appears over the Connections block:

![The list "Durable sessions on demo-server" with two sessions, their chips open, and the buttons Go to block, End …, End all …, and Close](images/connections-durable-sessions.png)

Each row shows the title of the session: the title of its block, or else the program that runs in it. For a shell of
[`tt sudo` or `tt su`](#switch-the-user-with-tt-sudo-and-tt-su) without a block, it is the title that the shell showed
last in a block, or **Shell** if Tangram Terminal has not seen one since it started. If the session was started with
[Switch user …](#run-as-another-user) or you switched the user in it with `tt sudo` or `tt su`, the row also shows the
user it runs as. The chip **open** means that a block of this Tangram Terminal shows the session; **attached** means
that another program, for example a second Tangram Terminal, is connected to it. The row also shows when the session
started.

| Button | What it does |
|---|---|
| **Go to block** | For a session that is open in a block: jumps to that block |
| **Open in new block** | For a session that is not open: attaches a new block to it |
| **End …** | Ends the selected session, after a question |
| **End all …** | Ends every session of the list, after a question |
| **Close** | Closes the list |

With the keyboard, `Up`, `Down`, `Home`, and `End` move the selection, `Enter` does what the first button does,
`Del` does the same as **End …**, and `Esc` closes the list.

> **Important**
> Ending a session ends its shell and every program in it on the SSH host, even if a block shows it right now.
> Unsaved work in those programs is lost.

## Run as another user

Sometimes you need to work on an SSH host as another user, usually `root`. Choose **Switch user …** in the block menu
of a block on an SSH host.

![The block menu of an SSH terminal with Open directory here (demo-server), System of demo-server, Processes of demo-server, Turn durable session off, Switch user …, Disconnect, and Reconnect](images/block-menu.png)

![The dialog Switch user – demo-server (localhost) with its explanation, the field User name, and the buttons root, Switch, and Cancel](images/helper-run-as.png)

The dialog is titled "Switch user – *host*". If the connection is an alias of `~/.ssh/config`, the title names the alias
and the host behind it, for example "Switch user – web-01 (192.0.2.11)". The dialog has a field for the user name and
buttons for quick choices: **root**, the users you switched to on this connection before, and, in a block that already
runs as another user, **Back to *user*** (your sign-in user). **Switch** confirms. For a terminal, a new terminal opens
as the chosen user, and the old one stays as it is. For a Directory, System, Processes, or file block, the block itself
changes to that user, so it sees that user's files.

The switch uses `sudo` first, with the password of the user you are signed in as, if `sudo` asks for it. A dialog asks
for that password; select **Remember password (in the Windows Credential Manager)** (on Linux **Remember password (in
the keyring)**) to store it. See [Secrets](connections.md#secrets-and-remembered-passwords). If `sudo` refuses ("sudo
does not allow … to work as …"), the dialog offers **Try with su**; `su` asks for the password of the target user. In a
terminal, the block shows "Enter starts su", and you type the password into the terminal yourself, so the password never
passes through Tangram Terminal there.

A block that runs as another user shows a chip such as **as root** (or **as *user* (su)**). New blocks opened from it
use the same user. If a shell of the same user from [`tt sudo` or `tt su`](#switch-the-user-with-tt-sudo-and-tt-su) is
running on this connection, a Directory, System, Processes, or file block can use it and needs no password. The password
is sent once; after a restart, the block shows "Password needed" and asks again, unless you remembered it. If the
password is wrong, Tangram Terminal tells you and asks again. To delete a remembered password, use **Forget remembered
password** in the dialog or **Forget stored password** in the block.

| Message | Meaning |
|---|---|
| The password was refused. | Wrong password; try again |
| The remembered password was refused; it will not be sent again. / The stored password was rejected; it will not be sent again. | Enter the new password |
| sudo refuses on … without asking for a password. Try su …? | `sudo` is set up to refuse; use **Try with su** |
| sudo or su is not installed on … | The SSH host cannot switch users this way |
| The user … does not exist on … | Check the name |

> **Note**
> A block that works as another user also deletes into that user's trash, not your own. The block says so when you
> delete something.

In a terminal that you open this way, there is no `tt`. To use `tt` as another user, see the next section.

**Example:** You want to read a log that only `root` may read. In an SSH terminal, open the block menu and choose **Open
directory here**. In the block menu of the new Directory block, choose **Switch user …**, choose **root**, and enter
your password. Go to `/var/log` and double-click `auth.log`: it opens in a log view as `root`, and your terminal keeps
running as your own user.

## Switch the user with `tt sudo` and `tt su`

After `sudo -i` or `su -`, the shell no longer knows `tt`. In a [durable session](#durable-sessions), use `tt sudo` or
`tt su` instead: you get a login shell of the other user in the same terminal, and `tt` works in it as that user.

| Command | What it does |
|---|---|
| `tt sudo` | Shell as `root` with `sudo` |
| `tt sudo -u oracle` | Shell as `oracle` with `sudo` |
| `tt su` | Shell as `root` with `su` |
| `tt su oracle` | Shell as `oracle` with `su` |

`sudo` and `su` ask for the password in the terminal as usual: `sudo` asks for the password of the user whose shell you
are in, `su` for the password of the user you switch to. There are no other options, and you cannot pass a command.
`exit` ends the shell and takes you back to your own.

While the shell runs, the block header shows a chip with its user, such as **as root** or **as oracle**. A new block
that you open with `tt view`, `tt edit`, `tt monitor`, or `tt procs` works as that user and has the same chip. **Open
directory here**, **Split right**, and the other commands of the block still use the user you signed in as.

![An SSH terminal after tt sudo: its header has the chip as root, and id -un prints root](images/helper-tt-sudo.png)

You can switch again inside the new shell, for example with `tt sudo` to `root` and then with `tt su oracle` to
`oracle`. The chip then shows the innermost user; hover over it to see the whole chain, for example "Users in this
terminal: alice → root → oracle". Each `exit` takes you back one step.

The shell belongs to the durable session: it keeps running when the connection drops or you quit Tangram Terminal, and
you can continue working in it afterward. When it ends, the blocks you opened from it stay. They continue as if you had
opened them with [Switch user …](#run-as-another-user) and may ask for a password.

Use `tt sudo` or `tt su` when you are in a shell and want to continue there as the other user. Use **Switch user …**
when you want a separate terminal, or a Directory, System, Processes, or file block as that user; it also works without
a durable session.

**Example:** You look at a web server and need `root` for a moment. Type `tt sudo` in the terminal, then
`tt edit /etc/nginx/nginx.conf`. The file opens in the editor as `root`; save it with `Ctrl+S`, test and reload the
service in the terminal, and type `exit`.

### Remembered passwords

If you selected **Remember password** in a dialog of **Switch user …** for the same user and the same way (`sudo` or
`su`), Tangram Terminal types that password in for you, once for each switch. If it is wrong, the terminal asks again
and you type the password yourself; Tangram Terminal does not send a refused password again. If nothing is remembered,
or if Tangram Terminal is not certain that the switch is waiting for the password, no message appears: you type the
password as usual. The reason is then in the file `tt-switch.log` in the
[state folder](reference.md#files-in-the-state-folder).

In the shell of another user, `tt sudo` needs the password of that user. Tangram Terminal then uses only the one you
remembered for `su` to that user. It never types the password of the user you signed in as into the shell of another
user.

### What to know before you use it

> **Important**
> A shell as `root` stays open as long as its durable session, by default without a time limit, even after you
> disconnect or quit. Anyone who gets access to your account on the SSH host can use it without a password. Type `exit`
> when you are done.

- **Shared terminal.** With `tt su`, the new shell uses the same terminal as your own shell. The same is true for
  `tt sudo` if `sudo` does not create a terminal of its own (the default before `sudo` 1.9.14). As when you type `su`
  manually, a program of the other user can then put input into that terminal that your own shell runs afterward (on
  Linux kernels before 6.2, or if the administrator allows it). A program of that user that stays in the background can
  also read what is typed later, even after the shell has ended; this includes the next password, whether you type it or
  Tangram Terminal does.
- **Remembered passwords in the shell of another user.** The account that the shell belongs to controls what happens in
  it. It can imitate the question of `sudo` or `su` and so get a password that you remembered for the next switch, for
  example the one of `root` for `tt su`. The same is true for a password that you type there.
- **Accounts you do not trust.** Use a separate durable session for them in which you do nothing else, and do not switch
  to another user from their shell.
- **`tmux`.** Inside `tmux`, `tt sudo` and `tt su` do not work and say that they need a durable session. Type `tt sudo`
  first and start `tmux` in the new shell.
- **Many shells at once.** SSH servers limit how much runs over one connection (`MaxSessions`, usually 10), and each
  shell of `tt sudo` or `tt su` counts. When the limit is reached, `tt` in a further shell says after about 10 seconds
  that Tangram Terminal is not connected.

### When the switch does not work

| Message | What to do |
|---|---|
| tt sudo and tt su work only in durable sessions of Tangram Terminal. | Return to the shell of the durable session itself, for example by leaving `tmux`, and type the command there |
| tt sudo and tt su work only in durable sessions on a server. | You typed the command in a shell of this computer. Type it in a durable session on an SSH host. |
| tt sudo and tt su need a terminal for input and output. | Type the command on its own, without a pipe (`\|`) or a redirection (`<`, `>`) |
| sudo allows only certain commands here, or asks for the password every time. … | Switch with the command you are allowed to use, for example `sudo su - oracle`; `tt` is not available in the shell it opens. Your `sudo` rights do not include a shell as this user, or `sudo` is set to ask for the password every time. |
| sudo refused the switch. / su refused the switch. | Try again; the password was wrong, the user does not exist, or you may not switch to this user. In the last case, ask the administrator of the SSH host. |
| sudo cannot be started: … / su cannot be started: … | Use the other command (`tt su` instead of `tt sudo`, or the reverse), or ask the administrator to install the missing program |
| No folder for the helper of the other user, it needs one that allows running programs: … | Ask the administrator of the SSH host to allow running programs in one of the folders that the message names, or to free space there. Until then, switch with `sudo` or `su` manually. |
| The helper cannot start as this user: … | Check that the disk of the SSH host is not full, then ask the administrator with the reason that the message gives. Until then, switch with `sudo` or `su` manually. |
| This server hides the processes of other users (hidepid). … | Switch with `sudo` or `su` manually; `tt` is not available there |
| The su of this server is not supported (it lacks --session-command). … | Try `tt sudo`, or switch manually |
| … has no shell for logging in. | Choose another user; this account is not meant for signing in |

In a normal SSH shell, there is no `tt`: the shell says that the command is not found. Choose **Turn durable session on**
in the block menu; this ends the running shell and starts a new one. In a shell that you opened with `sudo` or `su`
manually, and in a terminal opened with **Switch user …**, there is no `tt` either.

## See also

- [Connections](connections.md)
- [SSH](ssh.md)
- [Files](files.md)
- [System and processes](system.md)
