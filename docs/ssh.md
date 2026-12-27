# SSH and the remote helper

## Connecting

Press `Alt+G` in a block and pick a connection, or type `user@host:port`. The **Connections** block (`Alt+Shift+G`)
lists all known connections under *Manage*, where you can create, edit and delete SSH and RDP connections, and the open
ones under *Open*. Own entries are stored in `connections.toml` in the configuration folder.

Sessions saved in PuTTY and SuperPuTTY are listed as well (read only, chip *PuTTY* or *SuperPuTTY*), and *Import …*
takes over sessions of MobaXterm, PuTTY or SuperPuTTY as own connections; passwords are never taken over. PuTTY keys
(`.ppk`, versions 2 and 3) work as key files.

A team can share connections in connection files: files in the format of `connections.toml` on a network drive or in a
synchronized folder, linked in the settings under *Connection files*. Each file has a block of its own in the list. Your
user name, key and other overrides stay in your own `connections.toml`, passwords are never taken from such a file, and
with *Allow changes* on you can edit its connections for everyone. Details are in the
[manual](../manual/connections.md#connection-files-for-a-team).

Tangram Terminal reads `~/.ssh/config` (it never changes that file): `HostName`, `User`, `Port`, `IdentityFile`,
`ProxyJump` and `ServerAliveInterval` / `ServerAliveCountMax` are honored. Entries in `connections.toml` with the
same name only override the values they set. An own entry looks like this:

```toml
[[ssh]]
name = "server1"
host = "server1.example.org"
user = "alice"
port = 22
identity_file = "~/.ssh/id_ed25519"
proxy_jump = "jump1"
```

### Tags

Give a connection any number of `tags` to find it quickly and open related connections together, for example
`tags = ["customerA", "prod"]`. The field exists for `[[ssh]]` and `[[rdp]]` entries and for WSL distributions
(`[[wsl]]` with `name` and `tags`); for hosts from `~/.ssh/config` the tags are stored in `connections.toml`, your
`~/.ssh/config` stays unchanged. The connection form has a *Tags* field (separate tags with spaces or commas) that
suggests the tags you already use. A `group` entry written by an older version is ignored but kept in the file.

Each connection can decide where its new blocks open (*Open new blocks* in the connection form, `open_in_tab = "tab"`
or `"beside"`; without it the setting *Always open new blocks in tabs* applies, see *Blocks and tabs*).

In the Connections block *Manage* has one expandable section per tag (a connection with several tags is in each of
them) and shows how many connections each holds; connections without a tag come first. **Open all** (button or
context menu of a tag section) opens every connection with that tag: Tangram asks in which tab (a tab of the active
window or a new tab), opens one block per connection and arranges the blocks. With more than eight connections it asks
first. In the search of *Manage* and in the `Alt+G` picker a word starting with `#` filters by tag (`#pr` matches `prod`;
several `#tags` match connections that have any of them; other words must match as well). In the picker the first entry
is then **Open all n matches**. Tags show as small chips next to each connection.

Authentication works with a password, a key (with passphrase) or the SSH agent. Passwords and passphrases are asked
for when needed; you can let the program remember them in the Windows Credential Manager or, on Linux, the Secret Service of your desktop ("Remember password") or
refer to a named secret with `password_secret` / `passphrase_secret` (manage them under *Secrets* in the Connections
block or in the settings). Secrets are never written to `connections.toml`.

Host keys are checked against `~/.ssh/known_hosts`. An unknown or changed key is shown with its fingerprint and needs
your confirmation. In portable mode the program uses its own `known_hosts` file.

The status bar shows the open connections. After a sleep or a network change the connection is checked within
`ServerAliveInterval` x `ServerAliveCountMax`; `ServerAliveInterval 0` turns the check off. Running transfers and
helper installations keep their connection open; they are shown and can be canceled in the Connections block.

## The remote helper

For files, system information, processes, file transfer and durable sessions the program can copy a small helper
(a static Linux binary of a few megabytes) to `~/.tangram` on the server. **Nothing is installed without your
answer.** When you connect the first time, a bar asks:

- **Install**: copies the helper and starts it when needed. Durable sessions are turned on for this connection
  (see below).
- **Not now**: asks again the next time.
- **Never for this remote host**: stops asking for this host. You can change it later in the connection settings
  (`helper = true | false` in `connections.toml`).

If the server has a different helper version, the same bar offers **Update**. With `helper_update = "ask"` it asks
every time, otherwise it replaces the helper after you agreed once. *Remove helper …* in the Connections block
deletes it again.

With the helper running you can open a Directory, System or Processes block for the remote host (right-click a sidebar
widget and pick the connection), transfer files and folders in both directions with progress and conflict handling,
and use the `tt` command in the remote shells:

```
tt view <path>    open a folder in a new block, a file as a tab of a file block of this connection (or a new block)
tt edit <file>    open a file in the editor, the same way; a file that does not exist yet (its folder must)
                  opens as an empty editor and is created when you save
tt monitor        open the System block (of this host, on a server; also: tt mon)
tt procs          open the Processes block (also: tt ps)
```

The block shows the files of the remote host, not of your computer. `tt` works only in shells that Tangram Terminal
started itself.

`tt` also shows the output of commands, in local shells as well as on the server:

```
ls -la | tt view                      follow the output of a pipe live in a log view
tt view -- make test                  run a command; stdout and stderr in different colors
tt --version                          show the version (on a server: the version of the helper)
```

The output opens as a tab in the file block of the connection (the one you used last, otherwise a new file block),
like a file with `tt view`. With `tt view -- command` the log view has a switch each for stdout and stderr, shows the
exit code at the end, and `tt` ends with that exit code. Closing the tab or block while the command runs asks first
and then stops it.
*Save as …* in the block menu writes what is shown to a file. The command gets no input; interactive programs do not
work this way.

## Durable sessions

With the helper, shells on the server can keep running when the connection drops or the program exits. At the next
connect the block attaches to its shell again. Installing the helper switches durable sessions on for that connection.
If the helper is available but the connection has no setting yet, every new shell asks "Use a durable session?"
(*Normal* or *Durable*); *Don't ask again* stores the answer as `durable = true` or `false`. While the connection is
down, the block shows a bar with the reason and reconnects automatically.

- Switch it per block in the block menu (*Turn durable session off / on*) or per connection with `durable = false` in
  `connections.toml`.
- A durable session that no block is attached to keeps running. With `durable_orphan` you can choose per connection
  that it ends after a time: `"never"` (default), `"1d"`, `"7d"`, `"30d"`.
- The sessions of a connection are listed in the session tree of the Connections block.
- If the server ends all processes of a user at logout (`KillUserProcesses=yes` in systemd-logind), durable sessions
  cannot survive a dropped connection; the program warns about it. Only the administrator can change that setting.

## Run as another user

On remote hosts the block menu has **Switch user …**. A new terminal next to the current one starts as the chosen
user through `sudo` (using the password of the user you are signed in as, if sudo asks for it). If `sudo` refuses, you can try
`su`, which asks for the password of the target user. A block that works as another user shows a chip such as
"as root". The password is sent once and can be remembered or forgotten from the block.
Directory blocks working as another user act on that user's files, and deleted items go to that user's trash.
