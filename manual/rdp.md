# Remote desktop (RDP)

Tangram Terminal has its own Remote Desktop client. The remote desktop of a Windows host is a block like any other: you
can split it, move it, magnify it, and undock it, and keep it next to your terminals. You do not need `mstsc.exe` or any
other program. This chapter explains how to create a connection, sign in, and trust a server, and what the keyboard,
mouse, and clipboard do in a session.

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

## Create an RDP connection

There are three ways to create a connection:

- **Type an address.** Press `Alt+G` and type `rdp://demo@192.0.2.50` (the form is `rdp://[user@]host[:port]`). The
  picker offers **Connect via RDP**.
- **Use the form.** In the [Connections block](connections.md#manage), **Manage** section, click **+ RDP**.
- **Edit `connections.toml` manually.** See [RDP entries in `connections.toml`](#rdp-entries-in-connectionstoml) below.

![The form for a new RDP connection with the groups Connection (Host, User, Port, Name, Tags), Sign-in, and the folded group Advanced](images/rdp-form.png)

Fields you leave empty use the value shown in gray. As in the SSH form, the fields are in the groups **Connection**,
**Sign-in**, and **Advanced** (folded until you click it), `Enter` saves, and `Esc` cancels. The form saves to
`connections.toml`; a remembered password stays out of that file.

| Field | What it is for |
|---|---|
| **Host** | Host name or address |
| **User**, **Domain** | The account. Without a user name, the program asks when connecting. |
| **Port** | 3389 by default |
| **Name** | The name in the lists, for example `office-pc`; empty means the same as the host |
| **Tags** | Words to group connections; see [Tags](connections.md#tags) |
| **Password** | Optional. Leave empty to be asked every time. Below it, **Remember password** switches between storing it in the secret store and using it for the next connection only. |
| **Password from secret** | Uses a [named secret](connections.md#secrets-and-remembered-passwords) instead of a typed password |
| **Keyboard layout** | **Automatic (currently active layout)**, **Like the server (server)**, a language such as `de-DE` or `en-US`, or a hexadecimal layout ID such as `0x0407`; see [Keyboard](#keyboard) |
| **Clipboard** | **Share the text clipboard with the session** (on by default) |
| **Navigation keys** | **Send Ctrl+Shift/Alt to the session**; see [Keys that stay with Tangram Terminal](#keys-that-stay-with-tangram-terminal) |
| **Server certificate** | Appears when you edit a connection whose certificate you trusted. Shows the trusted certificate of the server; **Forget (confirm again the next time you connect)** removes it |
| **Legacy encryption** | **Allow insecure legacy encryption (RC4 without TLS, only for old servers)**; see [Insecure legacy encryption](#insecure-legacy-encryption) |
| **Connection broker** | **Send the user name for the connection broker (travels in clear text before TLS)**; see [Connection brokers](#connection-brokers) |
| **Open new blocks** | Where new blocks of this connection open; see [Connections](connections.md#where-new-blocks-open) |

## Connect and sign in

Choose the connection in the picker (`Alt+G`), in the Connections block, or with the **RDP** widget of the sidebar,
which opens a picker that lists only RDP targets. The block shows "Connecting to …", "Checking the server certificate
…", and "Signing in …"; then the desktop appears, and a state chip appears next to the **RDP** chip.

If the connection has no password yet, a sign-in dialog asks for it.

Enter the user name (a plain name, `DOMAIN\name`, or `name@domain`) and the password. The dialog says whether the
password is stored or only valid for this attempt. Tangram Terminal signs in with TLS and Network Level Authentication
(NLA), the same method as the Windows client. The password is sent after the server's certificate has been checked. A
password you typed in the connection form without remembering is used for the next connection attempt only and is never
stored.

If the server refuses the password, the block asks again and says which password was rejected (the stored one, the one
from the secret, or the one typed in the form), for example "Sign-in failed: the stored password was rejected."

A block that was restored after a restart connects by itself, once, if it can do so without asking you: with a
remembered password or a password from a secret, and a certificate that you trusted and that has not changed. Otherwise
it names the reason and waits; it asks nothing before you press `Enter` or click. A failed attempt is not repeated, so
that a rejected password cannot lock the account. With **Connect at startup** (`window.connect_on_start`) off, restored
blocks show "Not connected. Typing or a click connects." A disconnected block waits in the same way. Press `Enter` or
click into the block to connect.

## Server certificates

The first time you connect to a server, its certificate is shown with its fingerprint (SHA-256). Before you trust it,
compare it with the one the administrator gave you. Nothing is sent before you choose. Click **Trust and save** to keep
the certificate in `rdp_known_hosts.toml` in the configuration folder, **Only this time** to connect without saving it,
or **Cancel** to stop.

If the certificate of a known server has changed, the connection stops and a warning shows the old and the new
fingerprints. Choose **Trust new certificate** only if you are sure it is genuine (a server may get a new certificate
legitimately, for example after a renewal); otherwise, choose **Cancel**. **Forget** in the connection form removes the
stored certificate, so that you confirm again at the next connection.

> **Important**
> A changed certificate can mean that someone is listening in. When in doubt, ask the administrator before you
> click **Trust new certificate**.

## Work in a session

- **Keyboard and mouse.** Keys and mouse go to the remote desktop while the block has the focus. The server's mouse
  pointer is shown as your real cursor on Windows; on Linux, it is drawn into the picture.
- **System keys.** Keys such as `Win` and `Alt+Tab` go to the session while the RDP block has the focus and is
  connected. Otherwise they stay with your own desktop. On Linux, this needs help from the desktop: under X11,
  the program grabs the keyboard; under Wayland, it asks the desktop to stop handling its own shortcuts (GNOME asks you
  once). Some shortcuts of the desktop, such as `Win+L` or `Ctrl+Shift+Esc`, can stay with the local desktop even then.
- **The block menu.** The block menu (☰ in the block header) has **Disconnect**, **Reconnect**, **Full screen**, and
  **Send Ctrl+Alt+Del**. Use **Send Ctrl+Alt+Del** to send that key combination to the remote host.
- **Size and scaling.** The remote desktop follows the size of the block (the server must allow resizing) and the
  scaling of your monitor. The global zoom does not change a remote desktop. For the whole monitor, see
  [Full screen](#full-screen).
- **Clipboard.** Text is shared both ways, up to 16 MiB, but only with the session whose block has the keyboard
  focus. When you click into an RDP block, its session gets the text on your clipboard; when the block loses the focus,
  the session no longer gets it. Text that you copy in a session reaches your clipboard only while its block has the
  focus; a copy made in a session without the focus is not passed on later. Menus and dialogs of Tangram Terminal do
  not take the focus away. Pictures and files are not shared.
- **Multiexec.** With Multiexec on in the tab, keys you type also reach RDP sessions that take part; see
  [Terminals](terminals.md).

### Full screen

To give the remote desktop a whole monitor, press `Ctrl+Alt+Pause` while the RDP block has the focus and is connected,
or choose **Full screen** in the block menu (it is grayed out until the session is connected). The window of the block
fills its monitor, and only the remote desktop is shown: no tabs, block header, sidebar, or status bar. The session
takes the size of the monitor. The other tabs of that window stay hidden until you leave full screen.

To reach the bar, rest the mouse pointer at the top edge of the screen for a moment. The bar appears at the top center
of the screen with the name of the connection and the buttons **Leave full screen** and **Disconnect**. It disappears
when the pointer leaves it. While the bar is shown, the mouse does not reach the session in that area; otherwise, the
top edge of the remote desktop works as usual.

![The top of a remote desktop in full screen with the bar at the top center: connection name, Leave full screen, and Disconnect](images/rdp-full-screen-bar.png)

| To … | Do this |
|---|---|
| Leave full screen | Press `Ctrl+Alt+Pause` again, or click **Leave full screen** in the bar |
| Leave full screen and end the session | Click **Disconnect** in the bar |

Full screen also ends when the session ends or is disconnected, and when another block gets the focus or the block is
closed. Switching to another window or program does not end it: the remote desktop stays on its monitor, and a click
into it continues the session. `F11` (the shortcut for **Full screen** of the window) leaves it, too, but by
default `F11` goes to the session while an RDP block has the focus. It works only if you set that action to **RDP:
Tangram Terminal** (see below). Full screen is not saved: after a restart, no block is in full screen.

An [undocked](blocks-tabs-windows.md) RDP block goes to full screen on the monitor of its own window, and the main
window stays usable on another monitor. Its full screen also ends when you dock the block or when the screens change
(another resolution or scaling, a monitor added or removed); the window then returns to its old place.

> **Note**
> `Ctrl+Alt+Pause` stays with Tangram Terminal by default and is not sent to the session. You can change the key in
> *Settings › Keyboard shortcuts* (action **RDP full screen**); the bar always leads back to the window.

### Keyboard

The server turns key presses into characters with its own keyboard layout, so the client tells it which layout you use
when the connection starts. By default (**Automatic**), this is the layout that is active at that moment, and on Linux
the layout of your desktop. If wrong characters appear, set the layout in the connection form: a language (`de-DE`,
`en-US`), a hexadecimal ID (`0x0407`), or **Like the server** to report nothing and let the server decide.

### Keys that stay with Tangram Terminal

While an RDP block has the focus, most keys go to the session. Only the keys for moving between blocks (`Ctrl+Shift` and
the arrow keys), for magnifying (`Alt+M`) and closing the block (`Alt+W`), for switching tabs (`Ctrl+Alt+Left` and
`Right`), and for [full screen](#full-screen) (`Ctrl+Alt+Pause`) stay with Tangram Terminal. This means that shortcuts
like `Alt+T` or `Alt+G` go into the session too. Use the sidebar to open new blocks while an RDP block has the focus, or
move the focus away first with `Ctrl+Shift+Left`.

Two ways to change that:

- **Per connection.** Switch on **Navigation keys** (**Send Ctrl+Shift/Alt to the session**) so that the keys for moving
  between blocks and tabs also go to the session.
- **Per action.** In *Settings › Keyboard shortcuts*, every action has a switch **RDP: session** or **RDP: Tangram
  Terminal**; see [Keyboard shortcuts](keyboard-shortcuts.md). A choice there takes precedence over the connection's
  switch. It is stored in the section `[rdp_shortcuts]` of `settings.toml` (`"session"` or `"local"` per action).

### Disconnect and reconnect

A session ends when you choose **Disconnect**, when you close the block, or when the server ends it. The block then
shows the reason, for example "Disconnected by the server: disconnected by an administrator", "idle time limit
exceeded", "another connection took over the session", or "signed out". Choose **Reconnect** in the block menu or click
**Reconnect** in the block.

### What goes wrong and why

| Message | Meaning |
|---|---|
| Host name not found / Target not reachable / Timeout while connecting | Check the address, the network, and the firewall |
| Connection refused (is an RDP service running there?) | Remote Desktop is not switched on, or the port is wrong |
| Sign-in failed: wrong user name or password | Check the account. Other causes: an expired password, a disabled or locked account, or no permission for Remote Desktop |
| The server requires Network Level Authentication (NLA) | Enter the account in the form or the sign-in dialog |
| The server requires a Microsoft Entra sign-in | Not supported |
| The server redirects to another host (connection broker) – not supported | Connect to the target host directly |
| TLS: no common protocol version or encryption | The server only speaks very old TLS versions |
| Licensing failed | A licensing problem on the server (Remote Desktop licensing) |
| Server certificate not trusted – connection aborted | You canceled the certificate question |
| The server asks for a desktop size of … × …; at most 8192 × 8192 is allowed – connection dropped | Tangram Terminal does not accept a remote desktop that is wider or taller than 8192 pixels. Set a smaller screen size on the server. |
| Not enough memory for the server's desktop size of … × … – connection dropped | Your computer could not provide the memory for the picture of the remote desktop. Close other programs, or set a smaller screen size on the server. |
| Integrity check failed (data changed in transit?) – connection dropped | Data from the server was changed on the way. With [insecure legacy encryption](#insecure-legacy-encryption), the same happens when the server sends data without encryption. |

## Insecure legacy encryption

A few very old servers do not support TLS and speak only the old "Standard RDP Security" (RC4). Tangram Terminal never
offers this by default, so nobody on the network can force a connection down to it. If you must connect to such a
server:

1. In the connection form, switch on **Allow insecure legacy encryption (RC4 without TLS, only for old servers)**.
2. At the first connection, a warning explains the risk and shows the fingerprint of the server key. Choose **Trust and
   save** to keep the key, **Only this time** to connect without saving it, or **Cancel**.
3. While the session runs, the block carries the chip **RDP · insecure**.

Only 128-bit RC4 is accepted, and the server must encrypt everything it sends once the connection is set up; if it
sends data without encryption, the connection is dropped with "Integrity check failed (data changed in transit?)". If
a server that used TLS before suddenly offers only the old encryption, a downgrade warning appears, because this could
be an attack. Use this option only in a network you trust.

## Connection brokers

If a connection broker needs the user name before TLS, switch on **Connection broker** (**Send the user name for the
connection broker**). The name then travels unencrypted. A redirection to another host by the broker is not supported.

## Remembered passwords

The passwords of RDP connections are listed in *Settings › Secrets* and in the **Secrets** section of the Connections
block under **Remembered RDP passwords**; see [Secrets](connections.md#secrets-and-remembered-passwords). Delete one
there to be asked again.

## RDP entries in `connections.toml`

An RDP connection in `connections.toml`:

```toml
[[rdp]]
name = "office-pc"
host = "192.0.2.50"
port = 3389
user = "demo"
domain = "EXAMPLE"
keyboard_layout = "auto"
clipboard = true
```

| Field | Meaning |
|---|---|
| `name`, `host`, `port`, `user`, `domain` | Target and account |
| `password_secret` | Name of a named secret with the password; without it, a remembered password or a question is used |
| `keyboard_layout` | `"auto"` (default), `"server"`, a language such as `"de-DE"`, or a hexadecimal ID such as `"0x0407"` |
| `clipboard` | `true` (default) or `false` |
| `send_navigation_keys` | `true`: the keys for moving between blocks and tabs go to the session |
| `legacy_security` | `true`: allow the old, insecure encryption |
| `send_user_name` | `true`: send the user name for a connection broker |
| `tags`, `open_in_tab` | As for other connections |

## What is not supported

Sound, drive, and printer redirection, file transfer through the clipboard, and sessions with several monitors are not
supported. Pictures, keyboard, mouse, and the text clipboard are.

## Example

You manage a Windows file server and a few Linux servers and want the desktop of the file server in the same tab as your
SSH terminals. Set **Open new blocks** of the RDP connection to **Next to the active block**. Then click into a
terminal, press `Alt+G`, choose the connection, and press `Enter`. Magnify the desktop with `Alt+M` when you need the
full space, un-magnify it with `Alt+M`, and use `Ctrl+Shift+Left` to jump back to the terminal next to it. Copy the
output of a PowerShell command in the remote desktop and paste it into your terminal: the clipboard is shared.

## See also

- [Connections](connections.md)
- [Keyboard shortcuts](keyboard-shortcuts.md)
- [Blocks, tabs, and windows](blocks-tabs-windows.md)
- [Settings](settings.md)
