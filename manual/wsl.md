# WSL

The Windows Subsystem for Linux (WSL) runs Linux distributions on your Windows computer. Tangram Terminal finds the
distributions you have installed and lets you open a terminal in any of them with one key press. This chapter is about
Windows; on Linux, there is nothing to set up because your normal shells are already Linux shells.

## Open a WSL terminal

Press `Alt+G` to open the [connection picker](connections.md#open-a-connection-with-the-picker). The group **WSL** lists
every installed distribution, for example "Ubuntu-22.04". The default distribution of WSL is marked **Default**. Choose
one and press `Enter`; a new terminal block opens with the shell of that distribution, in the Linux home folder of your
user.

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

![The connection picker after typing "ubuntu": the group WSL with the distribution Ubuntu-22.04, marked Default](images/wsl-picker.png)

The distributions are also in the **Manage** section of the [Connections block](connections.md#manage) (with the chip
**WSL** and the text "WSL distribution"). Press `Enter` there to open one. The list is read from Windows when you open
the picker or the Connections block, so a newly installed distribution shows up the next time you open it. If WSL is not
installed, the group does not appear.

A WSL block looks and behaves like a local terminal (see [Terminals](terminals.md)): copy and paste, search, zoom,
Multiexec, and the rest work the same. Its header carries the chip **WSL**, and the status bar shows the distribution
("wsl: Ubuntu-22.04") while the block has the focus.

![A WSL terminal block with the chip WSL in its header](images/wsl-block.png)

Apart from the [commands that every block has](interface.md#the-block-menu), the block menu (☰ in the block header) of a
WSL terminal has only **Disconnect** and **Reconnect**. A WSL terminal counts as a connection in the status bar and
appears in the **Open** section of the Connections block with the number of its blocks. You can open further terminals
in it with **Open in new block**.

> **Note**
> A distribution that is not running yet is started by Windows when you open a terminal in it, which can take a few
> seconds the first time.

## Tags and where blocks open

Like other connections, a distribution can have tags and its own rule for where new blocks open. WSL distributions have
no form, so these two values live in `connections.toml`, in the configuration folder
(*☰ menu › Configuration › Open configuration folder*; ☰ is the app menu in the tab bar):

```toml
[[wsl]]
name = "Ubuntu-22.04"
tags = ["dev"]
open_in_tab = "tab"
```

`name` is the name of the distribution as the picker shows it. `tags` can be used in the picker and in **Manage**
(`#dev`; see [Tags](connections.md#tags)). `open_in_tab` is `"tab"` or `"beside"`, as for the **Open new blocks** field
of the [SSH form](connections.md#the-ssh-form); without it, the global setting applies.

## What WSL does not offer

A WSL distribution is a terminal only. The [remote helper](remote-helper.md) is not available for it, so:

- the **Directory**, **System**, and **Processes** widgets of the sidebar offer only **This computer** (Windows) and
  your SSH connections, not your WSL distributions;
- the block menu has no **Open directory here** and no **Switch user …**;
- there are no durable sessions; closing the block ends the shell;
- Tangram Terminal does not set up [shell integration](terminals.md#shell-integration) in a WSL shell, so it does not
  learn the current folder from it.

If you need a different start folder, user, or arguments, create your own shell profile that starts `wsl.exe`; see
[Shell profiles](terminals.md#shell-profiles).

**Example:** You develop in Ubuntu on WSL and keep a project on a server. Tag the distribution and the server `project`
(`tags = ["project"]` for the distribution, the **Tags** field for the server). Then press `Alt+G`, type `#project`, and
choose **Open all 2 matches** and then **New tab** to open both together: your local build environment on the left,
the production server on the right.

## See also

- [Connections](connections.md)
- [Terminals](terminals.md)
- [SSH](ssh.md)
