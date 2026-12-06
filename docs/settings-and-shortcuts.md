# Settings and keyboard shortcuts

## Settings

Open the settings with `Ctrl+,` or from the app menu (☰). They open as a tab. A search field at the top searches all
sections. Changes apply immediately and are saved to `settings.toml` in the configuration folder; a value that
differs from the default is marked and has a *Reset* button.

| Section | What you can set |
|---|---|
| Terminal | font family and size, line height, scrollback, copy on select, color scheme, cursor shape and blinking, shell integration, paste protection, prompt marks |
| Shells | the default shell and own shell profiles (on Windows PowerShell, Command Prompt, Git Bash, WSL distributions and others; on Linux your login shell and the shells of `/etc/shells`) |
| Connections | create, edit and delete SSH and RDP connections |
| Window | language (automatic, Deutsch, English), zoom, window size, ask before closing a terminal, restore session, behavior of a second start, app theme, accent color, transparency and blur, size of the magnified block, docking strip |
| App theme | the colors of the interface (Tangram Dark and Tangram Light are built in); own themes in `app-themes\` |
| Color schemes | terminal color schemes (default: Campbell); own schemes in `themes\` |
| Keyboard shortcuts | every action with its shortcuts; edit, reset, conflicts are reported |
| Sidebar | the widgets of the sidebar, their order, side and labels |
| System | network file systems, which disks to hide, warning and error levels for disk usage |
| Secrets | the named secrets and remembered passwords; delete them here |
| Log view | file patterns and highlighting rules for the log view |

The app menu has **Open settings file** for the advanced user: `settings.toml` lists every setting with its default
as a comment. Remove the leading `# ` of a line to change it. Changes to the file are applied immediately; if the
file is broken, the last valid settings stay active and the error is shown.

## Keyboard shortcuts

Shortcuts can be changed in the settings (*Keyboard shortcuts*) or in the `[keybindings]` section of `settings.toml`.
A list replaces the default shortcuts of an action; an empty list `[]` switches the action off. Two keys in a row
(a chord, within 2 seconds) are written `"Ctrl+Shift+S ArrowUp"`.

| Action | Default |
|---|---|
| New tab / close tab | `Alt+T` / `Alt+Shift+W` |
| Rename tab | `F2` |
| Next / previous tab | `Ctrl+Alt+Right` / `Ctrl+Alt+Left` |
| Go to tab 1 to 9 | `Alt+1` to `Alt+9` |
| New block | `Alt+N` |
| Split right / below | `Alt+D` / `Alt+Shift+D` (or `Ctrl+Shift+S` then an arrow key) |
| Close block | `Alt+W` |
| Choose connection or shell | `Alt+G` |
| Connections block | `Alt+Shift+G` |
| Magnify block | `Alt+M` |
| Focus block | `Ctrl+Shift+Arrow`, `Ctrl+Shift+H/J/K/L`, `Ctrl+Shift+1` to `9` |
| New window | `Alt+Shift+N` |
| Copy / paste | `Ctrl+Shift+C` / `Ctrl+Shift+V`, `Ctrl+V`, `Shift+Insert` |
| Find in terminal | `Alt+F` |
| Clear terminal | `Alt+K` |
| Scroll to top / bottom, page up / down | `Shift+Home`, `Shift+End`, `Shift+PageUp`, `Shift+PageDown` |
| Zoom in / out / reset (whole window) | `Ctrl+Plus` or `Ctrl+=` / `Ctrl+-` / `Ctrl+0` |
| Zoom of one block | `Ctrl` + mouse wheel |
| Show or hide sidebar | `Ctrl+Shift+B` |
| Settings | `Ctrl+,` |
| Full screen | `F11` |

Actions without a default shortcut that you can bind: open the Directory, System, Processes blocks, Multiexec on or
off, arrange blocks automatically, quit, app menu, end an SSH session, disconnect.
