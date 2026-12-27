# System and processes

The System block shows how busy a computer is: processor, memory, network, disks, and disk traffic over the last
minute. The Processes block lists the programs that are running and lets you find and end them. Both work for
your own computer and, through the helper, for SSH hosts you are connected to.

## Open the blocks

Click **System** or **Processes** in the sidebar. The block opens for **This computer** unless you choose another
target: right-click the sidebar entry and pick the target from the list. The list contains **This computer** and
every connection that is open at the moment, for example "demo-server". A remote block has the name of the
connection in its title ("demo-server: System").

In a local terminal or a durable session on an SSH host, you can also type `tt monitor` (or `tt mon`) to open the System
block and `tt procs` (or `tt ps`) to open the Processes block for the computer or SSH host on which the shell runs. See
[The `tt` command](remote-helper.md#the-tt-command).

> **Note**
> Remote System and Processes blocks need the helper on the remote host. Without it, the block tells you so.
> See [Remote helper](remote-helper.md).

## The System block

![The System block of demo-server with the uptime chip in its header and the panels CPU, Memory, Network, Disks, and Disk I/O](images/system-block.png)

The block shows five panels. Move the mouse over a chart to see the exact values for that moment in a line at the
top of the panel.

| Panel | Shows |
|---|---|
| **CPU** | Load of the processor in percent; the second curve **Cores** shows the busiest core. The panel states the number of cores. |
| **Memory** | Used memory in percent, with a second curve for **Swap**. Hover to see the sizes. |
| **Network** | **Received** and **Sent** data rate. |
| **Disks** | One bar per drive (see below). |
| **Disk I/O** | **Read** and **Write** rate of the disks. |

The large number at the top left of a panel is the current value (for memory, the percentage in use). A small, pale
label at the top line of a chart gives its scale, for example "max 100%" or "max 10 kB/s". In a small block, a panel
without room for its title shows title and value in one line, for example "CPU 25%". The charts show the last
minute. Right after the start, the block says "Collecting measurements …" until there is enough data.

### How long the computer has been running

A gray chip in the block header shows how long the computer has been running since its last start, for example
"12 d 3 h", "3 h 12 min", or "12 min". Hover over it to see when the computer started: "Running since 2026-12-26 14:04".
The chip appears for this computer and for SSH hosts, even when the block runs as another user. In a narrow block, it
moves into the **+N** chip; see [A narrow block header](interface.md#a-narrow-block-header). The chip is missing if the
helper on the SSH host is an older version that does not report the time.

### Show and hide curves

Right-click in the block and use the entries under **Show …** to switch single curves or whole panels on and off. If
you switch off every curve, the block says "No curve selected. Right-click in the block to show curves."

### Choose the device

The **Network** and **Disk I/O** panels add up all devices (**Total**). Click the label with the small arrow (for
example **Total ▾**) to choose one network interface or disk, or **All** to show every device as its own curve. A
legend appears when you hover. If a device you chose earlier is gone, the entry is marked "(not available)".

### The disk list

Every drive or mounted file system has a bar with the percentage used and, to the right, how much is used of the total
size (for example "1.9 / 1006.9 GB"). The bar turns yellow at 80% and red at 90%. You can change these limits with
**Disk warning level (%)** (`system.disk_warn`) and **Disk error level (%)** (`system.disk_crit`) in the
[settings](settings.md). If there are more drives than fit into the panel, the list scrolls with the mouse wheel or
its scroll bar at the right edge; the scroll bar grows with the zoom of the block.

- Click the button **↓ Name** or **↓ Used** at the top right of the panel to sort the drives by name or by used
  space.
- Hover over a drive for a tooltip with its label, device, file system, used and free space, and, on Linux, the
  inodes.
- Network drives carry the note "(network)" in the tooltip. A network drive that does not answer shows "not
  reachable"; one that cannot be read shows "not readable". The list does not hang while it waits.
- When the System block shows a remote host that is itself a Windows Subsystem for Linux (WSL) distribution, for
  example an SSH connection to one, the Windows drives that WSL mounts (such as `/mnt/c`) are listed as local disks and
  marked with a **Windows** chip. The same holds for the Linux version of Tangram Terminal when it runs inside WSL.
  On Windows, a WSL distribution that you open in Tangram Terminal has no System block of its own; see
  [WSL](wsl.md#what-wsl-does-not-offer).

Two settings control which drives are listed:

- **Show network file systems** (`system.show_network_fs`, default on).
- **Hide disks** (`system.disk_hide`): mount points to leave out, as patterns separated by semicolons (`*` stands
  for any text, `?` for one character), for example `/snap/*;/boot*`. Changes apply immediately.

**Example:** You use a laptop with a USB drive and want a clean view. Open the [settings](settings.md), find **Hide
disks**, and enter the drive's mount point with a `*` at the end. The drive disappears from the disk list without
restarting.

## The Processes block

![The Processes block of demo-server in Compact mode, sorted by Memory](images/processes-block.png)

The Processes block shows a table of all running processes. The status line says how many there are ("51
processes"). It starts sorted by **CPU %**, the busiest process first.

| Mode | Columns |
|---|---|
| **Compact** | **Name**, **PID**, **CPU %**, **Memory**, **User** |
| **Detailed** | The compact columns plus **Command line**, **Started**, **Threads**, and **Parent** |

Switch the mode with the buttons **Compact** and **Detailed** above the table, or in the block menu (☰ in the
block header).

- Click a column heading to sort by it; click again to reverse the order. Number columns start with the highest value.
  Drag the edge of a heading to change the width of the column. In a narrow block, columns are left out (**PID**
  first, then **Memory**, then **CPU %**), and long names are shortened with "…"; hover for the full text.
- On Windows, the memory of some system processes cannot be read; they show "–" (hover for the reason) and come last
  when you sort by memory.
- **Tree view on/off** in the block menu shows the processes nested under their parent. This helps to see which
  program started which.
- You can magnify and resize the block like any other block; see [Blocks, tabs, and windows](blocks-tabs-windows.md).

### Find processes

Press `Ctrl+F` (or use **Find** in the menu) and type a name, a PID, or part of a command line (**Name, PID, or command
line …**). The list shows only the matches, and the status line says "3 of 51 processes". `Esc` closes the search.

### End processes

Right-click a process:

![The context menu of a process with Copy PID, Copy command line, End process, and Find](images/processes-menu.png)

| Entry | What it does |
|---|---|
| **Copy PID** | Copies the process number. |
| **Copy command line** | Copies the full command line. |
| **End process** (`Del`) | Ends the process after you confirm. |
| **End process tree** | In Detailed mode only: ends the process and all of its child processes after you confirm. |
| **Find** (`Ctrl+F`) | Opens the search field. |

The keys `Del` and `Ctrl+F` of the Processes block are fixed; they are not in the shortcut editor.

The block menu has the same entries and adds **Compact**, **Detailed**, and **Tree view on/off**.

Both **End** actions ask for confirmation first ("End process?") and warn that unsaved data of these processes will
be lost. When a process cannot be ended, the message says why, for example "access denied" or "this process is
protected".

> **Important**
> Tangram Terminal protects itself: it will not end its own process, and on a remote host it will not end its
> own helper and session service. The entries are grayed out, and the menu tells you the reason.

**Example:** A build left a program behind that holds a file open. Open **Processes**, press `Ctrl+F`, type the
program name, select the entry, press `Del`, and confirm with **End**.

### Processes of another user

Some processes on a remote host belong to other users, and you may be allowed to see or end more as another
user. In a remote Processes block, the block menu entry **Switch user …** (also offered for remote Directory blocks)
lets you run the helper as another user. Details are in [Run as another user](remote-helper.md#run-as-another-user).

## See also

- [Remote helper](remote-helper.md)
- [Files](files.md)
- [Settings](settings.md)
- [Blocks, tabs, and windows](blocks-tabs-windows.md)
