# SSH and the remote helper

## Connecting

Press `Alt+G` in a block and pick a connection, or type `user@host:port`. The **Connections** block (`Alt+Shift+G`)
lists open connections under *Open* and all known ones under *Manage*, where you can create, edit and delete SSH and
RDP connections. Own entries are stored in `connections.toml` in the configuration folder.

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
tt view <path>    open a folder or file in a new block next to the active one
tt edit <file>    open a file in the editor
```

The block shows the files of the remote host, not of your computer. `tt` works only in shells that Tangram Terminal
started itself.

## Durable sessions

With the helper, shells on the server can keep running when the connection drops or the program exits. At the next
connect the block attaches to its shell again. Installing the helper switches durable sessions on for that connection.
If the helper is available but the connection has no setting yet, every new shell asks "Use a durable session?"
(*Normal* or *Durable*); *Don't ask again* stores the answer as `durable = true` or `false`. While the connection is
down, the block shows a bar with the reason and reconnects automatically.

- Switch it per block in the block menu (*Turn durable session off / on*) or per connection with `durable = false` in
  `connections.toml`.
- A durable session that no block is attached to ends after a time you can choose per connection with
  `durable_orphan` (`"never"`, `"1d"` (default), `"7d"`, `"30d"`).
- The sessions of a connection are listed in the session tree of the Connections block.
- If the server ends all processes of a user at logout (`KillUserProcesses=yes` in systemd-logind), durable sessions
  cannot survive a dropped connection; the program warns about it. Only the administrator can change that setting.

## Run as another user

On remote hosts the block menu has **Switch user …**. A new terminal next to the current one starts as the chosen
user through `sudo` (using the password of the user you are signed in as, if sudo asks for it). If `sudo` refuses, you can try
`su`, which asks for the password of the target user. A block that works as another user shows a chip such as
"as root". The password is sent once and can be remembered or forgotten from the block.
Directory blocks working as another user act on that user's files, and deleted items go to that user's trash.
