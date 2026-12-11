# RDP

Tangram Terminal contains its own RDP client (no `mstsc.exe`). An RDP session is a block like any other: it can be
split, moved, magnified and undocked.

## Connecting

Create the connection in the **Connections** block (`Alt+Shift+G`, *Manage*, new RDP connection) or in
`connections.toml`, then pick it with `Alt+G`. `rdp://user@host:port` in the picker connects to a new target. A block
that is not connected shows a *Connect* button; typing or a click also connects.

```toml
[[rdp]]
name = "desktop1"
host = "desktop1.example.org"
port = 3389
user = "alice"
domain = "EXAMPLE"
keyboard_layout = "auto"
clipboard = true
```

Sign-in uses NLA (NTLM) or TLS. The password is asked for when connecting. With *Remember in the secret store* it is
kept in the Windows Credential Manager (on Linux in the Secret Service of your desktop); without it, a password you typed in the connection editor is used for the next
connection attempt only and is never stored. You can also refer to a named secret with `password_secret`.

The first time you connect to a server, its certificate and fingerprint are shown and need your confirmation. Trusted
certificates are saved in `rdp_known_hosts.toml` in the configuration folder; a changed certificate is shown again and
the connection is aborted unless you confirm it. *Forget* in the connection editor removes the pin.

## In a session

- Keyboard and mouse go to the remote desktop. On Linux the keyboard layout is read from your desktop settings.
   The server's mouse pointer is shown as the real Windows cursor; on Linux it is drawn into the picture.
- System keys such as the Windows key and Alt+Tab go to the remote session while an RDP block has the focus and
  its session is connected, and stay with your own desktop otherwise. On Linux this needs the desktop's help: under
  X11 the program grabs the keyboard, under Wayland it asks the compositor to stop handling its own shortcuts
  (GNOME asks you once). Compositors without this protocol keep the keys; some shortcuts of the desktop, such as
  Super+L or Ctrl+Shift+Esc, can stay with the local desktop even then.
- The block menu has **Disconnect**, **Reconnect** and **Send Ctrl+Alt+Del**.
- The text clipboard is shared with the session (switch it off with `clipboard = false`). Text above 16 MiB is not
  transferred.
- The remote desktop follows the size of the block (the server must support resizing) and the scaling of your monitor.
- Shortcuts for moving between blocks (`Ctrl+Shift+Arrow`, `Alt+M`, `Alt+W`) and tabs (`Ctrl+Alt+Arrow`) stay in
  Tangram Terminal; all other keys go to the session. With `send_navigation_keys = true` in the connection (the
  *Navigation keys* switch in the editor) the navigation keys go to the session too. The section `[rdp_shortcuts]` in
  `settings.toml` sets this per action (`"session"` or `"local"`).

## Keyboard layout

The server turns key presses into characters with its own layout, so the client reports the layout it uses when the
connection starts. By default (`keyboard_layout = "auto"`) this is the layout that is active at that moment. If wrong
characters appear, set the layout explicitly: a language such as `"de-DE"` or `"en-US"`, a hexadecimal layout ID such as
`"0x0407"`, or `"server"` to report nothing and let the server decide.

## Insecure legacy encryption

Some very old servers do not support TLS and speak only the old "Standard RDP Security" (RC4). The program never offers
this by default, so nobody on the network can force a connection down to it. If you must connect to such a server:

- switch on **Allow insecure legacy encryption** in the connection editor (`legacy_security = true` in
  `connections.toml`),
- a warning appears that you can accept once or permanently,
- the block is marked **RDP · insecure** for as long as the session runs.

Only 128-bit RC4 is accepted. Traffic is weakly protected; use it only in a network you trust.

## Connection brokers

If a connection broker needs the user name before TLS, switch on **Send the user name for the connection broker**
(`send_user_name = true`). The name then travels unencrypted. Redirection to another host by a broker is not
supported.

## Where new blocks open

With *Open new blocks* in the connection form (`open_in_tab = "tab"` or `"beside"`) you decide for this connection
alone whether new blocks open in a tab of the connection or next to the active block, whatever *Always open new blocks in tabs*
says in the settings (see *Blocks and tabs*).

## Limits

The picture and input are supported, as is the text clipboard. There is no file or drive redirection, no audio and no
printer redirection.
