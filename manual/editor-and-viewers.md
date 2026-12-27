# Editor and viewers

Files you open from a Directory block (or with `tt view` and `tt edit`) appear in a **file block**. Depending on the
file type, the block shows an editor, a Markdown preview, a table, a picture, or a log view. This chapter explains
the file block with its tabs, the editor, each viewer, the log view with its filters and highlighting rules, and
how command output is shown in a log view.

## The file block and its tabs

A file block shows one file at a time. When you open a second file next to the first one, the block gets a tab
bar (it appears as soon as there are two files). Click a tab to switch, or click the **×** on a tab to close it. Long
file names are shortened with "…". If not all tabs fit, a **▾** button at the right of the tab bar lists all files of
the block; click one to show it.

- Drag a tab to a new position to reorder the tabs. The order is restored the next time you start the program.
- Right-click a tab for **Move to its own block**, **Move to**, **Close**, and **Close others**.
- If a tab shows a file on a network path (Windows only), the block asks "Open network path?" at the next start
  before it opens any of its tabs. If the block also has tabs on this computer, **Cancel** removes only the tabs of
  that path; otherwise it closes the block. See [Network paths](blocks-tabs-windows.md#network-paths-windows).
- To combine two file blocks, drag the whole block onto the center of another file block (drop zone **As tab**), or
  choose **Add as tab to** in the block menu (☰ in the block header).

![A file block with three tabs; the editor shows a shell script with colored text and line numbers](images/editor-deploy.png)

The header of the block shows the name of the file (with a "●" in front while it has unsaved changes) and the chip
that tells where the file is: **Local**, or **SSH** for a file on a remote host. The editor, the Markdown preview, the
table, and the image have no chip for the kind of view. Only the log view adds a status chip; see
[Following and pausing](#following-and-pausing). A pencil button switches a Markdown or table preview to the editor;
it turns into **Back to preview** while you edit. When the block is narrow, the remaining header buttons collapse into
**⋯**, and chips that do not fit into a **+N** chip; see [A narrow block header](interface.md#a-narrow-block-header).

Which kind of view a file gets depends on the file name: Markdown files open as a preview, CSV files as a table,
pictures as an image, files that match a log pattern as a log (see [Open files as a log](#open-files-as-a-log)),
and everything else in the editor. In the block menu, **Open as text (editor)**, **Open as Markdown preview**,
**Open as table (CSV)**, **Open as image**, and **Open as log** let you choose another view for the same file.

> **Tip**
> In a Directory block, a double-click opens a file as a tab of the file block of that connection (a new one if there is
> none yet). If you would rather reuse the Directory block, use **Open in the same block**. After that, **Back** (or
> `Alt+Left`) takes you back to the folder. See [Files](files.md).

The block menu of a file view also contains **Open with default program** and **Show in Explorer** for local files,
and **Reload**.

## The editor

The editor shows line numbers and colors the text according to the language of the file. Type to change the text;
a marker on the tab and the word "modified" in the status bar show unsaved changes. Save with `Ctrl+S`.

If the file is read-only, the editor says "Read-only: changes cannot be saved." You can still read, search,
and copy. If you open a file that does not exist yet (for example with `tt edit`), you see "New file: it is
created when you save."

| Keys | Action |
|---|---|
| `Ctrl+S` | Save |
| `Ctrl+Z` | Undo |
| `Ctrl+Y` or `Ctrl+Shift+Z` | Redo |
| `Tab` / `Shift+Tab` | Indent / outdent the selected lines |
| `Ctrl+F` | Find |
| `Ctrl+H` | Find and replace |
| `F3` / `Shift+F3` | Next / previous match |
| `Ctrl+G` | Go to line |
| `Alt+Z` | Turn line wrapping on or off |
| `Ctrl+Plus` / `Ctrl+Minus` / `Ctrl+0` | Zoom in / out / reset (the zoom of the whole window) |
| `Ctrl` + mouse wheel | Zoom of this block only; the block header then shows the zoom in percent, and a click on it goes back to 100% |

The editor keys in this table (`Ctrl+S`, `Ctrl+Z`, `Ctrl+F`, `F3`, and the others) are fixed; they are not in the
shortcut editor. Only the three zoom keys are shortcuts of the app, so you can change them; see
[Keyboard shortcuts](keyboard-shortcuts.md).

### Find and replace

![The find and replace bar of the editor with five matches: the current one in orange, the others in yellow](images/editor-find.png)

`Ctrl+F` opens the search bar at the top of the editor. Type the text; the matches are highlighted and the bar shows how
many there are (for example "3 matches"). The current match is orange, the others are yellow, in dark and in light
app themes. Use the arrow buttons or `F3` and `Shift+F3` to jump between matches. **Aa** switches **Match case** on and
off, **.\*** switches **Regular expression** on and off (a switch that is on has a colored background), and `Esc` or the
**×** at the right closes the bar. In a narrow block, the bar uses several lines: the search field and its buttons, then
the number of matches with **Replace**, then the replacement.

Click **Replace ▾** (or press `Ctrl+H`) to show the second line. Enter the replacement text and click **Replace**
for the current match or **Replace all** for every match.

### Go to line

Press `Ctrl+G` and enter a line number or `line:column` in the **Go to line:** field. If the number is outside the file,
the bar tells you the valid range.

### The status bar

The status bar at the bottom of the editor shows:

- the cursor position ("Ln 12, Col 5") and, with a selection, how many characters are selected;
- the language used for coloring, for example "Bourne Again Shell (bash)" ("Plain text" if none fits);
- the indentation ("Tabs" or "2 spaces"), the line ending (LF or CRLF), and the encoding;
- "modified" and "Read only" where they apply;
- **Wrap** (line wrapping, `Alt+Z`).

When you zoom the block with `Ctrl` and the mouse wheel, the zoom shows as a chip in the block header, not in the
status bar; click the chip to go back to 100%.

When the block is too narrow for all parts, some are hidden; a short note lists which ones.

### Line wrapping

Long lines are wrapped at the edge of the block when **Wrap** is on. The setting is remembered for each file. New
files start with wrapping on unless you turn off **Wrap lines by default**
(`window.wrap_by_default`) in the [settings](settings.md). The same setting applies to the log view and to command
output.

### Encodings

The editor detects the encoding when it opens a file and saves the file in the same encoding again. It handles
UTF-8 (with or without a byte order mark), UTF-16 LE and BE, Windows-1252, ISO-8859-1, and ISO-8859-15. A file
that is not valid UTF-8 and has no byte order mark is read as Windows-1252.

If the detection is wrong, click the encoding in the status bar and choose **Reopen with encoding**. The file is
read again from disk in the encoding you choose; if you have unsaved changes, the program asks first.

If you type a character that the file's encoding cannot hold, saving asks whether to **Save as UTF-8** instead.

### Binary files

If a file contains no text, the program does not show garbage. Instead, it asks whether to **Open anyway**. The file
then opens read-only as text, with `␀` standing for a NUL byte. Click **Allow editing** if you really want to change
it; bytes you do not touch stay as they are.

### Large files

Before a very large file is opened, the program tells you its size and warns that large files need a lot of memory.
You decide whether to continue. For big log files, **Open as log** is the better choice, because the log view reads
only what it needs.

### When the file changes outside

If another program changes the file while it is open, a bar appears: "The file was changed outside."

- **Reload** reads the new version. If you have unsaved changes of your own, the button is **Reload (discard own
  changes)**.
- **Keep** keeps your version in the editor.
- **Hide** only hides the bar.
- **Reload automatically** reloads every time the file changes. This never discards unsaved changes. A small icon in
  the header shows that automatic reloading is on; click it to turn it off. You can also use **Reload automatically**
  in the block menu.

If the file is deleted, the bar says so, and saving creates it again. If the file changed on disk since you opened
it and you save anyway, the program asks whether to **Overwrite** it with your version.

### Closing with unsaved changes

When you close a file block, a tab, the window, or the program while a file has unsaved changes, the program asks
"Unsaved changes in “name”. Save before closing?" (or "… before quitting?") with **Save**, **Don't save**, and
**Cancel**. When you close only one file tab (its **×**, a middle click, or its context menu), or leave the file in
another way, for example with **Reload** or **Reopen with encoding**, the block itself offers **Save**, **Discard**, and
**Cancel** with the message "“name” has unsaved changes."

### Files on remote hosts

Files on an SSH host open and save like local files, as long as the helper is active on that host. If you work in a
Directory block that runs as another user, the editor also saves as that user. See [Remote helper](remote-helper.md) and
[SSH](ssh.md).

## Markdown preview

A Markdown file opens as a rendered preview: headings, lists, tables, links, quotes, and highlighted code blocks.

![The preview of a README file with a heading, a table, and a numbered list](images/viewer-markdown.png)

Press `Ctrl+E` (or click the pencil button) to edit the source; press it again to go **Back to preview**.

- `Ctrl+F` searches in the preview (**Search in the preview**); the bar shows "2 of 5".
- Links to web addresses and other documents are not opened by a click; the preview shows the address with the note
  "(will not be opened)".
- Pictures next to the document are shown. Pictures outside the document's folder (on another drive or a network
  share) are not loaded automatically: the preview offers **Load external pictures** and says "This file includes 2
  pictures outside its folder (local or network)."

**Example:** Open `README.md` from a project folder. Read the rendered list of build steps, then press `Ctrl+E`,
fix a typo, press `Ctrl+S`, and press `Ctrl+E` again to see the result.

## Tables (CSV)

![A CSV file as a table, sorted by the column cpu](images/viewer-table.png)

CSV files open as a table. The status line below the table shows the number of rows and columns and the delimiter,
for example "5 rows · 6 columns · Delimiter semicolon".

- The program detects the delimiter. To choose another one, open the block menu and pick **Delimiter**: semicolon,
  comma, tab, or vertical bar.
- **First row is header** in the block menu turns the first row into column headings and back.
- Click a column heading to sort ascending, click again for descending, and a third time to switch sorting off.
  Drag the edge of a heading to change the column width.
- `Ctrl+F` (or **Filter** in the block menu) shows a filter field that hides all rows in which no column contains
  your text. The status line shows how many rows remain.

**Example:** Open `servers.csv`, click the `cpu` heading to sort, then press `Ctrl+F` and type `db` to see
only the servers whose row contains "db".

## Pictures

PNG, JPEG, GIF, SVG, and other common formats open in the image view. The picture is fitted into the block.

- `Ctrl` + mouse wheel zooms.
- `1` shows the picture at 100%, and `0` fits it into the block again.
- A picture larger than the graphics hardware allows is shown reduced; the status line says so.

## The log view

A log is a text file that grows. The log view follows it the way `tail -f` does, colors the lines by level, and lets
you filter without touching the file.

### Open files as a log

Files whose names match the log patterns open as a log from a Directory block: by default `*.log`, `*.log.#` (for
numbered rotations such as `app.log.1`), `*.out`, `*.err`, and `*.txt` files of 10 MB or more. You can change the
patterns; see [Settings for the log view](#settings-for-the-log-view). Any other file opens as a log through **Open as
log** in the context menu of the Directory block, or through the block menu of an open file.

### Following and pausing

While the view is at the end of the file, the header chip says **Log ▸ following** and new lines appear as they are
written. If you scroll up, following pauses: the chip says **Log ‖ paused**, and a button shows how many new lines
arrived (**3 new lines ↓**). Click **To end ↓**, press `Ctrl+End`, or use **Jump to end and follow** to continue.
The pause button in the toolbar pauses following without scrolling.

The status line shows how many lines are loaded (for example "14 lines loaded"). If the file is cut shorter or replaced
by a new one (log rotation), the view inserts a marker line, "File was truncated – continuing at the start of the file"
or "File was rotated (new file) – continuing in the new file", and carries on. If the file does not exist yet, the view
waits until it appears.

![The log view following a log file, with colored levels and line numbers](images/viewer-log.png)

### Levels and colors

Lines are recognized by their level (error, warning, info, debug, and the levels you add yourself) and colored
accordingly; timestamps, IP addresses, HTTP error codes, and exceptions are colored too. Line numbers are shown at the
left. The line wrap button in the toolbar switches wrapping on and off.

### Filtering

Press `Ctrl+F` or click the filter button to show the filter bar. In the text fields, you can select text with the
mouse; in a narrow block, the rows of the bar wrap.

![The filter bar of the log view with the level buttons and their counts and the fields Show, Hide, and Find; Info and Debug are hidden, db is entered under Show, and one of 14 lines is left](images/viewer-log-filter.png)

- The level buttons **Error**, **Warning**, **Info**, **Debug**, your own levels, and **No level** each show how many
  lines of that level the file has. Click a button to hide those lines; click again to show them. If the block is too
  narrow for all buttons, a **+N** button lists the others; it is in the accent color when one of them is hidden.
- **Show** keeps only lines that contain the text you type. **Hide** removes the lines that contain it.
- **Find** marks matches without hiding anything; `F3` and `Shift+F3` jump to the next and previous match.
- **Aa** (**Match case**) and **.\*** (**Regular expression**) apply to the text fields. An invalid regular
  expression is reported in a tooltip.
- **Context** with the **−** and **+** buttons keeps the given number of lines before and after every line that
  matches **Show**, so you see what happened around an error.
- The counter, for example "14 of 14 lines", tells you how many lines pass the filter. If none does, it says "No line
  matches the filter."

The arrow at the right of the counter folds the text fields away: the level buttons stay, and a summary such as
"Show: db" tells what is filtered. The filter keeps working. Click the arrow or the summary, or press `Ctrl+F`, to
unfold the fields again.

![The folded filter bar with the level buttons, the summary Show: db, and the counter 1 of 14 lines](images/viewer-log-filter-folded.png)

Close the filter bar with **×** or `Esc`; the filter is dropped.

**Example:** Open `logs/app.log`. Press `Ctrl+F`, click **Info** and **Debug** to hide them, and type `db` into
**Show** with **Context** set to 2: you see every database message with its surroundings.

### The context menu

Right-click in the log for **Copy lines** (`Ctrl+C`), **Select all** (`Ctrl+A`), **Pause following** or **Jump to
end and follow**, **Filter**, **Wrap on** or **Wrap off**, **Copy path**, and **Highlighting rules …**, which opens
the log settings.

### Settings for the log view

Open the settings (`Ctrl+,`) and choose **Log view**. There you manage three lists, which are stored in the file
`logview.toml` in the configuration folder (`%APPDATA%\tangram` on Windows, `~/.config/tangram` on Linux):

![The Log view page of the settings with the open-as-log patterns and the list of levels](images/settings-log-view.png)

**Open as log.** One pattern per line decides which files open as a log. `*` stands for any text, `?` for one
character, and `#` for one or more digits. Add `from 10 MB` after a pattern to open matching files as a log only when
they are at least that large. **Restore default** brings back the factory patterns.

**Levels.** The four built-in levels **Error**, **Warning**, **Info**, and **Debug**, and up to 12 levels of your own,
for example `Fatal` or `Audit`. The order of the list is the order of the level buttons in the filter bar (**No level**
always comes last); change it with the arrows. **New level** asks for a name, a color, and the words that recognize it
(**Recognize by**, separated by commas, whole words, upper and lower case alike). The words create a rule that sets
the level; it stands before the built-in rules, so that `FATAL` takes precedence over `Error`. Leave the words empty
to create only the level and assign it in your own rules. Deleting a level keeps the rules that use it; they only
lose the level. Your levels are stored as `[[level]]` entries.

**Highlighting rules.** Each rule colors a text or a regular expression (optionally in bold or the whole line) and can
assign a level to the line (a built-in one or one of your own) so that the level buttons work. Where rules overlap, the
rule further up takes precedence. If a regular expression contains a group, only the first group is colored. The
**Sample line** shows the effect of your rules immediately.

- **New rule** opens the editor with the fields **Name**, **Pattern**, **Regular expression**, **Match case**,
  **Color**, **bold**, **color whole line**, **Level**, **active**, and a **Preview**.
- Use the checkbox of a rule to turn it on or off, **Edit** and **Delete** to change or remove it, and the arrows
  to move it up or down.
- **Reset to factory rules** discards your own rules (the program asks first).

## Command output in a log view

The `tt` command shows the output of commands in a log view. It works in local terminals and, on an SSH host, in durable
sessions; see [The `tt` command](remote-helper.md#the-tt-command). In a terminal block:

```
tt view -- ping -n 4 127.0.0.1
command | tt view
```

`tt view -- command` runs the command and shows its output as a tab in the file block of the connection (the one you
used last, otherwise a new file block), like a file opened with `tt view`. `command | tt view` shows what another
command writes into the pipe. The tab is titled with the command (or **Output of a pipe**); the header chip says
**Output ▸ running** while the command runs, then **Output ■ ended** or **Output ■ exit code 1**. At the end, the view
adds a marker line such as "Command ended – exit code 0".

The toolbar has two toggles, **stdout** and **stderr**, to show or hide normal output and error output (shown in red).
The block menu has **Save as …** to save the output to a file. Closing the tab or the block while the command is still
running asks first.

**Example:** Run `tt view -- ping -n 8 127.0.0.1`, switch **stdout** off to see only errors (none, in this case),
then switch it on, wait for the exit marker, and use **Save as …** to keep the result.

## See also

- [Files](files.md)
- [Remote helper](remote-helper.md)
- [Settings](settings.md)
- [Keyboard shortcuts](keyboard-shortcuts.md)
