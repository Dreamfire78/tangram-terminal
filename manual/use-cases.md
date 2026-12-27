# Use cases

This chapter walks through typical tasks from start to finish. Each one combines features that the other chapters
explain in detail; follow the links when you want to know more.

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

The examples use the connection names of this manual, such as `web-01` and `db-01`. Replace them with your own.

## Administer a Linux server

You look after a Linux server: you want a shell, its files, its logs, and an eye on its load, all in one tab.

1. **Connect.** Press `Alt+G`, type the name of the server (a host of your `~/.ssh/config` or a connection you created),
   and press `Enter`. The first time, confirm the host key after comparing the fingerprint. See [SSH](ssh.md#connect).
2. **Install the helper.** When the bar over the terminal offers it, click **Install**. Without the helper, you have a
   terminal; with it, you also get files, system charts, and durable sessions with the `tt` command. See
   [Remote helper](remote-helper.md#install-the-helper).
3. **Look at the files.** Choose **Open directory here** in the block menu (☰ in the block header). A Directory block of
   the server opens in the same tab, in the current folder of the shell. See [Files](files.md).
4. **Read a log.** Type `tt view /var/log/syslog` in a durable session (or double-click a `.log` file in the Directory
   block). The file opens in a log view that follows new lines. See [The log view](editor-and-viewers.md#the-log-view).
5. **Watch the load.** Choose **System of …** and **Processes of …** in the block menu of the SSH terminal (the entries
   name the server, for example **System of web-01**), or type `tt mon` and `tt ps` in a durable
   session. See [System and processes](system.md).
6. **Work as `root`.** When you must, type `tt sudo` in a durable session. You get a shell of `root` in the same
   terminal, the block shows the chip **as root**, and `tt view` and `tt edit` open files as `root`; `exit` takes
   you back. See
   [Switch the user with `tt sudo` and `tt su`](remote-helper.md#switch-the-user-with-tt-sudo-and-tt-su). If you would
   rather keep your own shell and get a second terminal as `root`, choose **Switch user …** in the block menu, then
   **root**. See [Run as another user](remote-helper.md#run-as-another-user).

> **Tip**
> Once the tab looks the way you like it, save it with *☰ menu › Save tab as …* (☰ is the app menu in the tab
> bar). Next time, you get the same blocks back with one click; see
> [Save workspaces and tabs](blocks-tabs-windows.md#save-workspaces-and-tabs).

## Work on several servers at once

You run the same check or update on a group of servers, for example three web servers.

1. **Tag them once.** Open the Connections block (`Alt+Shift+G`) and go to **Manage**. `Ctrl`+click the servers, click
   **Edit 3 …**, type a tag such as `web` into the **Tags** field (**Change tags**: **Add**), and click **Save**. Hosts
   of `~/.ssh/config` can have tags too. See [Tags](connections.md#tags) and
   [Select several connections](connections.md#select-several-connections).
2. **Open them together.** Press `Alt+G`, type `#web`, and choose **Open all 3 matches**, then **New tab**. One
   terminal per server opens, arranged side by side. See
   [Open many connections at once](connections.md#open-many-connections-at-once).
3. **Type once, run everywhere.** Turn on Multiexec with the **Multiexec** widget in the sidebar. Every key you type now
   goes to all terminals of the tab; a block that waits for a password shows **Multi · waiting**. Click the **Multi**
   chip of a block to leave it out. See
   [Typing into several terminals](terminals.md#typing-into-several-terminals-multiexec).
4. **Turn Multiexec off.** Click **End** in the status bar before you do something on one server only.

**Example:** Run `sudo apt update && sudo apt list --upgradable` on all web servers at once, then look at each
terminal to see which one needs a restart.

If your window fills up with blocks of many connections, **Distribute connections onto tabs** in the Connections block
(section **Open**) sorts them into one tab per connection. See
[Distribute connections onto tabs](connections.md#distribute-connections-onto-tabs).

## Follow log files live

You want to see what a service writes while you test it, and spot errors at a glance.

- **A log file.** Run `tt view /var/log/nginx/error.log` in a durable session on the server (or, for a local file, in a
  terminal of your computer). New lines appear at the bottom; scroll up to pause, and click **To end ↓** to follow
  again.
- **Output of a command.** Pipe it into `tt view`, for example `journalctl -fu nginx | tt view` on a Linux server
  or `Get-Content -Wait service.log | tt view` in PowerShell. See
  [Command output in a log view](editor-and-viewers.md#command-output-in-a-log-view).
- **A build or test run.** `tt view -- make test` runs the command and shows standard output and standard error in
  different colors, with the exit code at the end.

In the log view, press `Ctrl+F` to filter: hide the **Info** and **Debug** levels, type a word into **Show**, and set
**Context** to see the lines around each match. To color your own messages, add a highlighting rule under *Settings ›
Log view* (**New rule**, for example the pattern `payment` in orange, whole line). See
[Filtering](editor-and-viewers.md#filtering) and
[Settings for the log view](editor-and-viewers.md#settings-for-the-log-view).

## Edit configuration files on a server

You change a configuration file on a server without copying it back and forth.

1. Open a Directory block of the server (**Open directory here** in the block menu, or `tt view /etc/nginx` in a
   durable session).
2. Files in `/etc` usually belong to `root`. Choose **Switch user …** in the block menu of the Directory block and
   pick **root**; the block shows the chip **as root**, and everything you open from it is read and saved as `root`.
3. Double-click the file. It opens in the editor of a file block. Edit it, then press `Ctrl+S`.
4. Test and reload the service in a terminal, for example `sudo nginx -t && sudo systemctl reload nginx`.

The editor works on the server through the helper, so no copy is left on your computer. If someone changes the
file while you have it open, a bar says so and lets you reload it or keep your version. See
[The editor](editor-and-viewers.md#the-editor) and [Run as another user](files.md#run-as-another-user).

## Windows servers by RDP next to SSH

You manage Windows servers and Linux servers together.

1. Create an RDP connection: in the Connections block (`Alt+Shift+G`), go to **Manage**, click **+ RDP**, and enter the
   host and the user. See [Create an RDP connection](rdp.md#create-an-rdp-connection).
2. Open it with `Alt+G` like any other connection. Confirm the certificate of the server the first time, and sign in.
3. The desktop appears in a block, by default in a tab of its own. If it shares a tab with your terminals, give it room
   with `Alt+M` (magnify) and go back to the terminals with `Alt+M` again. The clipboard is shared: copy text in the
   remote desktop and paste it into a terminal.
4. Give the RDP connection the same tag as the Linux servers of the same customer. Then `#customer` and **Open
   all n matches** in the picker open all of them in one tab.
5. For a long session on the desktop, press `Ctrl+Alt+Pause` to show it on the whole monitor. To leave full screen,
   press `Ctrl+Alt+Pause` again, or rest the mouse pointer at the top edge for a moment and click **Leave full screen**
   in the bar. See [Full screen](rdp.md#full-screen).

Keys like `Alt+Tab` go to the remote desktop while it has the focus; you choose per action which shortcuts stay
with Tangram Terminal. See [Shortcuts and RDP blocks](keyboard-shortcuts.md#shortcuts-and-rdp-blocks).

## Develop with WSL

You build software in a Linux distribution on your Windows computer and deploy it to a server.

1. Press `Alt+G` and choose your distribution in the group **WSL**. A WSL terminal opens in your Linux home folder.
   See [WSL](wsl.md).
2. Press `Alt+G` again and choose Windows PowerShell for the Windows side of the project; it opens in the tab of this
   computer. To see both side by side, merge the two tabs; see
   [Select several tabs](blocks-tabs-windows.md#select-several-tabs).
3. Tag the distribution and the server of the project with the same tag (`tags = ["project"]` in the `[[wsl]]`
   entry of `connections.toml`, the **Tags** field for the server). Then `#project` and **Open all n matches** in
   the picker open both together.
4. Save the tab (*☰ menu › Save tab as …*) to get the whole setup back the next day.

A WSL terminal is a terminal only: there is no helper, so Directory, System, and Processes blocks and `tt` are not
available for the distribution. See [What WSL does not offer](wsl.md#what-wsl-does-not-offer).

## Keep long jobs running in durable sessions

You start a backup, a migration, or a long build on a server and do not want it to die when your laptop sleeps or
the VPN drops.

1. Make sure the helper is installed and the terminal is durable: the block header shows the chip **durable**. If
   not, choose **Turn durable session on** in the block menu. See [Durable sessions](remote-helper.md#durable-sessions).
2. Start the job in the terminal.
3. Close the lid, change networks, or quit Tangram Terminal. When the connection breaks, the block shows
   "Disconnected – reconnecting …" and connects again by itself; after a restart of the program, the block attaches
   to the same shell again.
4. The shell shows what the job printed in the meantime.

When you quit Tangram Terminal while durable sessions are running, it asks what to do with them. Choose **Keep
running**, and the job continues.

When you close a durable block, Tangram Terminal asks whether to end the shell (**End**) or keep it running (**Keep
running**). A shell left running is listed in the **Open** section of the Connections block, below its connection, and
you can open or end it from there. To see all sessions of a server, right-click the connection and choose **Show durable
sessions**; **End all durable sessions …** in the same menu ends them. By default, a session runs until you end it or
the server restarts. A message when you connect and a chip in the status bar remind you of sessions without a block, and
the Connections block shows the sessions last seen on servers that are not connected. If you want forgotten sessions to
end by themselves, set **End orphaned session** in the connection form. See
[Sessions that keep running](remote-helper.md#sessions-that-keep-running).

## Carry it on a USB stick or use it in an isolated network

Tangram Terminal needs no installation and connects only to the targets you open, so it suits locked-down
computers and networks without internet access.

1. Copy the program file to the stick and create an empty file `portable.txt` next to it.
2. Start it from the stick. Settings, connections, themes, and saved workspaces now live in the folder `data` next to
   the program, and SSH host keys go to its own `known_hosts` there. See
   [Portable mode](getting-started.md#portable-mode).
3. Leave **Remember password** off if nothing should stay on the computer you use: remembered passwords go to the
   Credential Manager or keyring of that computer, not to the stick.
4. To use the same connections on another computer, copy `connections.toml` (and your `~/.ssh/config`, if you use
   it) along.

There are no update checks, no telemetry, and no online services, so nothing waits for a timeout in a network
without internet. See [Privacy](README.md#privacy).

## Switch from PuTTY or MobaXterm

You have used PuTTY, SuperPuTTY, or MobaXterm for years, and your sessions and keys are there.

1. **Use the sessions at once.** Sessions saved in PuTTY and SuperPuTTY already appear in the picker (`Alt+G`) and in
   the Connections block with the chip **PuTTY** or **SuperPuTTY**. Choose one and press `Enter` to connect. See
   [Sessions from PuTTY and SuperPuTTY](connections.md#sessions-from-putty-and-superputty).
2. **Take them over.** To change a session or give it tags, make it your own: press `Alt+Shift+G`, click
   **Import …** in **Manage**, choose **PuTTY** or **SuperPuTTY**, look through the preview, and click
   **Import n connections**. For MobaXterm, export your sessions in MobaXterm to a `.mxtsessions` file first, or use
   its `MobaXterm.ini`, and choose **MobaXterm file …**. Folders become tags. See
   [Import connections](connections.md#import-connections).
3. **Keep your keys.** PuTTY keys (`.ppk`) work as they are: choose them as **Key file** in the connection form. See
   [PuTTY key files](ssh.md#putty-key-files-ppk).
4. **Enter the passwords.** Passwords are never taken over. Enter each one at the first sign-in and select **Remember
   in the Windows Credential Manager**, or create a named secret for servers that share a password. See
   [Secrets](connections.md#secrets-and-remembered-passwords).

**Example:** Your SuperPuTTY folders "Customer A" and "Customer B" become the tags `Customer-A` and `Customer-B`. Type
`#Customer-A` in the picker, choose **Open all n matches**, and then **New tab** to open all servers of that customer
together.

## Share connections in a team

Your team looks after the same servers. Instead of everyone typing them in, one person keeps a connection file on a
network drive, and everyone links it.

1. **Make the file.** The person who looks after the connections selects them in **Manage** (`Ctrl`+click), clicks
   **Copy to connection file …**, chooses **Create new file …**, and enters a path on the share, for example
   `\\fs01\ops\connections.toml`, and the name `Team Ops`. They switch off **copy the user name** and **copy the key
   file** if these are personal and click **Copy**. The file is created and linked with **Allow changes** on. See
   [Copy connections into a connection file](connections.md#copy-connections-into-a-connection-file).
2. **Link it.** Everyone else clicks **Link connection file …** in **Manage**, enters the same path, and clicks
   **Link**. **Allow changes** stays off, so for them the file is only read. A block **Team Ops** appears below their
   own connections. See [Link a connection file](connections.md#link-a-connection-file).
3. **Adjust it for yourself.** If you sign in with your own user name or key, select the connection and click
   **Edit**. If you may change the file, leave **Applies to** at **only me (override)**. What you fill in is kept in
   your own `connections.toml`; the file stays as it is. Passwords are never in the file: remember them at the first
   sign-in. See [Use the connections of a read-only file](connections.md#use-the-connections-of-a-read-only-file).
4. **Keep it up to date.** When a server is added or changes its address, the person who looks after the file uses
   **+ SSH** or **Edit** with **Applies to** set to **everyone in "Team Ops"**. The others see the change within a few
   seconds. If two people change the same connection at the same time, the second change is not saved and the form
   says so. See
   [When colleagues change the file at the same time](connections.md#when-colleagues-change-the-file-at-the-same-time).

**Example:** The VPN drops while you work. The heading of the **Team Ops** block shows **not reachable** with the time
of the last state, and you can still connect to the servers it listed. Tangram Terminal keeps no copy of the file on
disk, so after a restart without the network drive the block stays empty until the file can be read again.

> **Tip**
> A Git folder works as well as a network drive: commit `connections.toml` to your team's repository, link it
> from your clone, and pull to get the others' changes.

## Set up your workplace

A few minutes of setup make the program yours.

1. **Look.** Pick an app theme and a color scheme for the terminals in *Settings › App theme* and *Settings › Color
   schemes*, and a font and size in *Settings › Terminal*. Give production servers their own color scheme in the
   connection form, so you always see where you type. See [Appearance](appearance.md).
2. **Sidebar.** Add buttons for what you open often, for example a Directory block of your project folder or a terminal
   on your build server: **New widget** in *Settings › Sidebar*. See [Sidebar widgets](appearance.md#sidebar-widgets).
3. **Shortcuts.** Change the keys you do not like in *Settings › Keyboard shortcuts*: search for the action, click
   **+ Shortcut**, and press the new keys. See [Change a shortcut](keyboard-shortcuts.md#change-a-shortcut).
4. **Shells.** Add your own shell profiles, for example PowerShell 7 or a shell with a start folder, in
   *Settings › Shells*. See [Shell profiles](terminals.md#shell-profiles).
5. **Layouts.** Arrange the tabs you need every day and save them as a workspace with *☰ menu › Save workspace
   as …*. Loading it opens the whole window again; remote blocks connect when you click into them. See
   [Save workspaces and tabs](blocks-tabs-windows.md#save-workspaces-and-tabs).

**Example:** A workspace "Morning" with a tab of your local project (terminal, Directory block, and editor) and a tab
with the production servers opened by tag gets you to work with one click.

## See also

- [A tour of the interface](interface.md)
- [Connections](connections.md)
- [Remote helper](remote-helper.md)
- [Troubleshooting](troubleshooting.md)
