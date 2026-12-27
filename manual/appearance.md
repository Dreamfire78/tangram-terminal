# Appearance

You can change how Tangram Terminal looks: the colors of the interface (app themes), the colors of the terminal text
(color schemes), fonts, transparency, and the buttons of the sidebar. This chapter shows how. All these settings live in
the [Settings tab](settings.md) and apply at once.

## App themes

An **app theme** sets the colors of the interface: window, tab bar, tabs, sidebar, status bar, block headers, menus,
dialogs, and the Settings tab. It does not change the colors inside terminals; that is the job of the
[color scheme](#color-schemes).

Two app themes are built in: **Tangram Dark** (the default) and **Tangram Light**.

![The App theme section of the Settings tab with the settings App theme and Accent color and the built-in themes Tangram Dark and Tangram Light](images/appearance-app-themes.png)

To switch, open **Settings** (`Ctrl+,`), choose **App theme**, and click **Use** next to a theme, or pick the theme in
the setting **App theme** at the top of the section. The active theme is marked **active**. The section also holds the
setting **Accent color** (see [Accent color](#accent-color)). Terminals keep their own colors when you change the app
theme; the button **Go to “Color schemes”** leads to them.

The keys named in this chapter are the defaults; to change them, see [Keyboard shortcuts](keyboard-shortcuts.md).

![Tangram Terminal with the Tangram Light app theme](images/appearance-light.png)

Each theme has these buttons:

| Button | What it does |
|---|---|
| **Use** | Makes this the active app theme. This is the setting **App theme** (`window.app_theme`). |
| **View** | Opens the editor to look at the colors. Built-in themes cannot be changed. |
| **Copy as …** | Creates your own copy under a new name. |
| **Edit** | Opens the editor of one of your own themes. |
| **Rename** | Renames one of your own themes. |
| **Delete** | Deletes one of your own themes after a confirmation. If it was active, the default theme applies again. |

Your own themes are files in the folder `app-themes` of the configuration folder: `app-themes/<name>.toml`. Each file
names a `base` theme; colors that the file does not set come from the base. You can share a theme by copying its file.

### Edit an app theme

To make your own theme, click **Copy as …** next to a theme you like, enter a name, and click **Create copy**. The copy
is made the active theme and its editor opens at once, so you see every change live.

![The app theme editor: the groups of colors and the opened group Accent and selection with color swatches, color values, and Reset buttons](images/appearance-app-theme-editor.png)

The editor lists the colors in groups that you open with a click: **Window**, **Tabs**, **Sidebar**, **Status bar**,
**Blocks** (header, focus frame, magnify dimming, and Multiexec), **Menus, popups, and dialogs**, **Notices and pop-up
messages**, **Text**, **Input fields**, **Buttons and controls**, **Accent and selection**, **Terminal search**,
**Settings**, and **Chips**. For each color you see:

- A swatch that opens a color picker, and a field in which you can type a value as `#rrggbb` or, with transparency,
  `#rrggbbaa`. Colors that can be see-through also have an opacity slider and a percentage field.
- The word **auto** behind colors that are derived from other colors as long as you do not set them yourself. Setting
  such a color overrides the derived one. The derived colors keep text readable: for example, **Accent as text color**
  is the accent color, made lighter or darker where it would be hard to read on its background.
- A **Reset** button that returns the color to the value of the base theme. Colors that you have not changed come from
  the base theme.

Click **Done** (or press `Esc`) to close the editor. Changes are saved as you make them. Built-in themes can only be
viewed; copy one to edit it. Your own themes also have **Edit**, **Rename**, and **Delete** buttons in the list.

### Accent color

The **accent color** is the highlight color of the interface: the frame of the active block, the active tab, selections,
switches, and highlights. It is orange in Tangram Dark. To use another one without making a theme, enter a color as
`#rrggbb` in **Accent color** (`window.accent_color`) at the top of the **App theme** section. An override is shown in
the theme editor as well, with the **Remove override** button.

Text and symbols in the accent color stay readable with any accent color, in both built-in themes: the group **Accent
and selection** derives **Accent as text color**, **Accent as symbol color**, **Text on selected text**, and **Secondary
text on the selected entry** from the accent color and the selection. Selected text in the editor is drawn in one
readable color.

## Color schemes

A **color scheme** sets the colors of the text in terminals: foreground, background, cursor, selection, and the 16 ANSI
colors that programs use for colored output. These schemes are built in:

| Scheme | Type |
|---|---|
| **Campbell** (default) | dark |
| **One Half Dark** | dark |
| **One Half Light** | light |
| **Solarized Dark** | dark |
| **Solarized Light** | light |
| **Tango Dark** | dark |
| **Dracula** | dark |
| **Nord** | dark |

Open *Settings › Color schemes* and click **Use** next to a scheme. The scheme applies to all terminals at once. You can
also pick one in *Settings › Terminal* under **Color scheme** (`terminal.theme`). A single connection can have its own
scheme (field **Color scheme** in the connection form); this helps you see at a glance that a terminal is on a
production server. See [Connections](connections.md).

![The Color schemes section of the Settings tab](images/appearance-color-schemes.png)

The buttons are the same as for app themes: **Use**, **View**, **Copy as …**, **Rename**, and **Delete**. Your own
schemes are files `themes/<name>.toml` in the configuration folder.

### Edit a color scheme

Copy a scheme with **Copy as …**, then click **Edit**.

![The color scheme editor with a sample at the top and the colors for text, background, cursor, selection, and the 16 ANSI colors](images/appearance-color-scheme-editor.png)

The editor has fields for **Foreground (text)**, **Background**, **Cursor**, **Selection background**, and the 16 ANSI
colors from **Black** to **Bright white**. Click a swatch to use the color picker, or type `#rrggbb`. A sample at the
top shows a prompt, a command, the 16 colors, and selected text in your colors while you edit. Click **Done** (or press
`Esc`) to close the editor.

**Example:** You work on a production server and want to see that at once. Copy **Campbell** as "Prod red", change
**Background** to a dark red such as `#2a0a0a`, and enter "Prod red" in the field **Color scheme** of your production
connection. Its terminals now look different from all others.

## Fonts

The terminal font, its size, and the line height are set in *Settings › Terminal*: **Font family**
(`terminal.font_family`), **Font size** (`terminal.font_size`), and **Line height** (`terminal.line_height`). The
default font is Hack Nerd Font Mono, which is included with the program, so you do not need to install anything. It
contains many symbols and icons that prompts such as Starship or Oh My Posh use.

To choose another font, pick one from the list **Installed monospace fonts**, or type its name. Names that are not in
the list of installed monospace fonts show a note; if the font is not installed at all, the terminal uses Hack Nerd
Font Mono or Consolas instead and tells you which font it uses. A connection can have its own font (fields **Font** and
**Font size** in the connection form).

The interface text (menus, headers, and dialogs) has a fixed font that you cannot change.

## Zoom

The zoom enlarges or shrinks content without changing settings: `Ctrl` + mouse wheel for one block, `Ctrl+Plus` and
`Ctrl+Minus` for all blocks. The setting **Zoom** (`window.zoom`) keeps the global value. See
[Blocks, tabs, and windows](blocks-tabs-windows.md#zoom).

## Transparency and blur

> **Note**
> Transparency and blur are available on Windows only. Blur needs Windows 11 version 22H2 or later.

You can make the window translucent so that the desktop shines through. In *Settings › Window*:

1. Turn on **Transparency** (`window.transparent`) and restart Tangram Terminal. The next two settings can only be
   changed once transparency is on.
2. Set **Background opacity** (`window.background_opacity`) to a value below 100. Text, icons, and selections stay fully
   opaque; only backgrounds become translucent.
3. Optionally turn on **Blur** (`window.background_blur`) to blur the desktop behind the window. Blur only works with an
   opacity below 100% and only in the active window; inactive windows show a plain background.

Translucent windows need more work from the graphics card. With transparency off (the default), the program is the most
economical, for example when you use it over Remote Desktop.

## Magnified block

How a magnified block looks, for example how strongly the blocks behind it are blurred, is set in *Settings › Window*:
**Size of the magnified block** (`window.magnified_block_size`), **Blur behind the magnified block**
(`window.magnified_block_blur`), and **Opacity of the magnified block** (`window.magnified_block_opacity`). See
[Blocks, tabs, and windows](blocks-tabs-windows.md#magnify-a-block). The dimming color is part of the app theme
(**Dimming while a block is magnified** in the group **Blocks**).

## The sidebar

The sidebar is the strip with buttons (widgets) that open new blocks. It is on the right by default.

| To … | Do this |
|---|---|
| Show or hide the sidebar | `Ctrl+Shift+B`, *☰ menu › View › Show/hide sidebar* (☰ is the app menu in the tab bar), or right-click a widget and choose **Hide** |
| Move it to the other side | *Settings › Sidebar*, **Side of the sidebar** (`sidebar.side`): **Right** or **Left** |
| Show only icons | Turn off **Show labels** (`sidebar.labels`) |
| Show it again after hiding it | `Ctrl+Shift+B` or turn on **Show sidebar** (`sidebar.visible`) |

Right-click a widget for **Hide labels** (or **Show labels**), **Customize sidebar …**, which opens the widget editor,
and **Hide**. The sidebar is as wide as its longest label; in a narrow window, it shows only the icons until the window
is wide enough again.

### Sidebar widgets

By default, the sidebar has the widgets **Terminal**, **Directory**, **Connections**, **RDP**, **System**,
**Processes**, **Multiexec**, and, at the bottom, **Settings**. You can change them, put them in another order, delete
them, and create your own.

![The Widgets list of the Sidebar section, with the buttons of each widget](images/appearance-sidebar-widgets.png)

Each row shows the icon, the label, and what the widget opens. To change the order, drag the handle (**≡**) at the left
of a row, or use the up and down arrows. **Edit** opens the form of the widget below the list (the page scrolls down to
it, and `Esc` cancels the form), and **Delete** removes the widget. At the bottom, choose a kind next to **New widget**
and click **Add** to create one; **Restore default** brings back the default widgets (your own widgets are lost).

![The form below the widget list, with the fields Kind, Label, Icon, Opens for, and Fixed folder and the buttons Apply and Cancel, and the New widget row at the bottom](images/appearance-widget-form.png)

| Field | What it is for |
|---|---|
| **Kind** | What the widget opens: **Terminal**, **Command**, **Directory**, **System**, **Processes**, **Connections**, **RDP**, **Multiexec**, or **Settings**. You choose it when you add the widget; in the form of an existing widget it is only shown. |
| **Label** | The text under the icon. |
| **Icon** | The name of an icon, for example `folder-open`, with a preview. **Choose …** opens a list of icons to pick from. |
| **Choose the connection when opening** | (Terminal, Directory, System, and Processes) On: a click shows the list of connections like `Alt+G`, and your choice opens a new block. Off: the widget opens the connection set in the next field. |
| **Connection** | The connection the widget opens, if it does not ask. **Local** is this computer. |
| **Profile** | (Terminal) The shell profile, or **Default shell**. |
| **Command** | (Command) The command line to run in a new terminal. It waits for you to press `Enter`, so nothing runs without your confirmation after a restart. |
| **Start folder** or **Fixed folder** | The folder where the block starts. Empty: the folder of the active local terminal, otherwise your home folder (for a fixed connection: the home folder there). |
| **Opens for** | Which computer or remote host a System, Processes, or Directory block shows: **This computer**, **Like the active block**, or **A fixed connection**. |

Click **Apply** to save the widget. Your widgets are stored in `widgets.toml` in the configuration folder.

**Example:** You often check the logs of a server. Create a widget of the kind **Command** with the label "Logs", the
icon `file-lines`, the connection `web-01`, and the command `tail -f /var/log/syslog`. One click opens a terminal on
`web-01` with the command ready; press `Enter` to run it.

## See also

- [Settings](settings.md) for all settings of the window and the terminal
- [Terminals](terminals.md)
- [Blocks, tabs, and windows](blocks-tabs-windows.md) for tab colors and icons
- [A tour of the interface](interface.md)
