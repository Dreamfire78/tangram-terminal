//! App designs: the colours of the user interface (not of the terminals). Built-in designs
//! ("Tangram Dark", "Tangram Light"; the German names "Tangram Dunkel", "Tangram Hell" are still
//! read, see [`canonical_app_theme_name`]) and user files in `app-themes/<Name>.toml`.
//!
//! File format (colours as `#rrggbb` or, with opacity, `#rrggbbaa`):
//!
//! ```toml
//! base = "Tangram Dark"   # built-in design that supplies every colour not listed here
//! window_bg = "#202020"
//! accent = "#f58a2a"
//! shadow = "#0000008c"
//! ```
//!
//! A design lists any subset of the colour keys ([`AppColor::key`]); missing keys come from
//! the base design, so files stay valid when later versions add colours. Some colours are
//! derived from others when no design sets them ([`AppColor::is_derived`], e.g. the
//! background of selected rows is a tint of the accent): they follow the accent, also the
//! override `window.accent_color`.

use std::path::{Path, PathBuf};

use tangram_i18n::Text;
use tangram_i18n::t::config_app_theme as m;

use crate::edit::{save_error, write_atomic};
use crate::error::{ConfigIssue, find_key_line, line_col, read_file};
use crate::paths::Paths;
use crate::settings::push_comment;
use crate::theme::{Rgb, validate_name};

/// A colour with opacity (not premultiplied).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgba {
    /// Red, 0..=255.
    pub r: u8,
    /// Green, 0..=255.
    pub g: u8,
    /// Blue, 0..=255.
    pub b: u8,
    /// Opacity, 0 (transparent)..=255 (opaque).
    pub a: u8,
}

impl Rgba {
    /// Opaque, from `0xRRGGBB`.
    pub const fn rgb(v: u32) -> Self {
        Self {
            r: (v >> 16) as u8,
            g: (v >> 8) as u8,
            b: v as u8,
            a: 255,
        }
    }

    /// From `0xRRGGBBAA`.
    pub const fn rrggbbaa(v: u32) -> Self {
        Self {
            r: (v >> 24) as u8,
            g: (v >> 16) as u8,
            b: (v >> 8) as u8,
            a: v as u8,
        }
    }

    /// Opaque grey.
    pub const fn gray(v: u8) -> Self {
        Self {
            r: v,
            g: v,
            b: v,
            a: 255,
        }
    }

    /// Black with opacity `a`.
    pub const fn black_alpha(a: u8) -> Self {
        Self {
            r: 0,
            g: 0,
            b: 0,
            a,
        }
    }

    /// Parses `#rrggbb`, `#rgb` or `#rrggbbaa`.
    pub fn from_hex(s: &str) -> Option<Self> {
        let t = s.trim();
        let h = t.strip_prefix('#')?;
        if let Some(v) = crate::theme::hex_digits(h, 8) {
            return Some(Self {
                r: (v >> 24) as u8,
                g: (v >> 16) as u8,
                b: (v >> 8) as u8,
                a: v as u8,
            });
        }
        Rgb::from_hex(t).map(Self::from)
    }

    /// `#rrggbb` if opaque, otherwise `#rrggbbaa`.
    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }

    /// The colour without opacity.
    pub fn rgb_part(self) -> Rgb {
        Rgb {
            r: self.r,
            g: self.g,
            b: self.b,
        }
    }

    /// The same colour with opacity `a`.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Mixes the colour of `other` into `self` (`t` = 0.0 gives `self`, 1.0 gives `other`);
    /// the opacity of `self` stays.
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let m = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
        Self {
            r: m(self.r, other.r),
            g: m(self.g, other.g),
            b: m(self.b, other.b),
            a: self.a,
        }
    }

    /// Relative luminance (sRGB, 0..1).
    pub fn luminance(self) -> f32 {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }
}

impl From<Rgb> for Rgba {
    fn from(c: Rgb) -> Self {
        Self {
            r: c.r,
            g: c.g,
            b: c.b,
            a: 255,
        }
    }
}

/// Groups of colours in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AppColorGroup {
    /// Window frame, title bar and separators.
    Window,
    /// Tab bar.
    Tabs,
    /// Sidebar.
    Sidebar,
    /// Status bar.
    Statusbar,
    /// Block frames and headers.
    Blocks,
    /// Menus, popups and dialogs.
    Menus,
    /// Notices and pop-up messages.
    Notices,
    /// Text colours.
    Text,
    /// Input fields.
    Inputs,
    /// Buttons and controls.
    Controls,
    /// Accent and selection.
    Accent,
    /// Terminal search.
    Search,
    /// Settings.
    Settings,
    /// Chips.
    Chips,
}

impl AppColorGroup {
    /// All groups in editor order.
    pub const ALL: [AppColorGroup; 14] = [
        Self::Window,
        Self::Tabs,
        Self::Sidebar,
        Self::Statusbar,
        Self::Blocks,
        Self::Menus,
        Self::Notices,
        Self::Text,
        Self::Inputs,
        Self::Controls,
        Self::Accent,
        Self::Search,
        Self::Settings,
        Self::Chips,
    ];

    /// Title (a text that follows the language).
    pub fn title(self) -> Text {
        match self {
            Self::Window => m::group_window(),
            Self::Tabs => m::group_tabs(),
            Self::Sidebar => m::group_sidebar(),
            Self::Statusbar => m::group_statusbar(),
            Self::Blocks => m::group_blocks(),
            Self::Menus => m::group_menus(),
            Self::Notices => m::group_notices(),
            Self::Text => m::group_text(),
            Self::Inputs => m::group_inputs(),
            Self::Controls => m::group_controls(),
            Self::Accent => m::group_accent(),
            Self::Search => m::group_search(),
            Self::Settings => m::group_settings(),
            Self::Chips => m::group_chips(),
        }
    }

    /// Shown in the editor?
    pub fn editable(self) -> bool {
        true
    }

    /// The colours of this group, in editor order.
    pub fn colors(self) -> impl Iterator<Item = AppColor> {
        AppColor::ALL.into_iter().filter(move |c| c.group() == self)
    }
}

macro_rules! app_colors {
    ($( $(#[$m:meta])* $v:ident => $key:literal, $group:ident, $label:ident, $alpha:literal; )*) => {
        /// One named colour of the user interface.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum AppColor { $( $(#[$m])* $v, )* }

        impl AppColor {
            /// All colours, in file and editor order.
            pub const ALL: [AppColor; app_colors!(@count $($v)*)] = [ $( Self::$v, )* ];
            /// Number of colours.
            pub const COUNT: usize = Self::ALL.len();

            /// Key in the design file (`window_bg`).
            pub fn key(self) -> &'static str {
                match self { $( Self::$v => $key, )* }
            }

            /// Name in the editor (a text that follows the language).
            pub fn label(self) -> Text {
                match self { $( Self::$v => tangram_i18n::t::config_app_theme::$label(), )* }
            }

            /// Group in the editor.
            pub fn group(self) -> AppColorGroup {
                match self { $( Self::$v => AppColorGroup::$group, )* }
            }

            /// Does the opacity matter (editor shows an alpha slider)?
            pub fn uses_alpha(self) -> bool {
                match self { $( Self::$v => $alpha, )* }
            }
        }
    };
    (@count) => { 0 };
    (@count $h:ident $($t:ident)*) => { 1 + app_colors!(@count $($t)*) };
}

app_colors! {
    /// Window background (gap between blocks).
    WindowBg => "window_bg", Window, color_window_bg, false;
    /// Title and tab bar.
    TitlebarBg => "titlebar_bg", Window, color_titlebar_bg, false;
    /// Window button under the pointer.
    CaptionHover => "caption_hover", Window, color_caption_hover, false;
    /// Window button pressed.
    CaptionPress => "caption_press", Window, color_caption_press, false;
    /// Close button under the pointer.
    CloseHover => "close_hover", Window, color_close_hover, false;
    /// Close button pressed.
    ClosePress => "close_press", Window, color_close_press, false;
    /// Bar separators.
    Separator => "separator", Window, color_separator, false;
    /// Tab.
    TabBg => "tab_bg", Tabs, color_tab_bg, false;
    /// Tab under the pointer.
    TabHover => "tab_hover", Tabs, color_tab_hover, false;
    /// Active tab.
    TabActiveBg => "tab_active_bg", Tabs, color_tab_active_bg, false;
    /// Background.
    SidebarBg => "sidebar_bg", Sidebar, color_sidebar_bg, false;
    /// Item under the pointer.
    SidebarHover => "sidebar_hover", Sidebar, color_sidebar_hover, false;
    /// Background.
    StatusbarBg => "statusbar_bg", Statusbar, color_statusbar_bg, false;
    /// Item under the pointer.
    StatusbarHover => "statusbar_hover", Statusbar, color_statusbar_hover, false;
    /// Text.
    StatusbarText => "statusbar_text", Statusbar, color_statusbar_text, false;
    /// Block header.
    BlockHeaderBg => "block_header_bg", Blocks, color_block_header_bg, false;
    /// Header of the focused block.
    BlockHeaderFocused => "block_header_focused", Blocks, color_block_header_focused, false;
    /// Line below the block header.
    BlockHeaderLine => "block_header_line", Blocks, color_block_header_line, false;
    /// Border of the focused block.
    BlockFocusBorder => "block_focus_border", Blocks, color_block_focus_border, false;
    /// Connected.
    ConnUp => "conn_up", Blocks, color_conn_up, false;
    /// Connecting.
    ConnBusy => "conn_busy", Blocks, color_conn_busy, false;
    /// Disconnected.
    ConnDown => "conn_down", Blocks, color_conn_down, false;
    /// Dimming while a block is magnified.
    MagnifyDim => "magnify_dim", Blocks, color_magnify_dim, true;
    /// Multiexec (chip, frame, tab mark).
    Multiexec => "multiexec", Blocks, color_multiexec, false;
    /// Multiexec: text on the chip.
    MultiexecText => "multiexec_text", Blocks, color_multiexec_text, false;
    /// Menu and popup background.
    MenuBg => "menu_bg", Menus, color_menu_bg, false;
    /// Border of menus and popups.
    MenuBorder => "menu_border", Menus, color_menu_border, false;
    /// Item under the pointer.
    MenuHover => "menu_hover", Menus, color_menu_hover, false;
    /// Menu separator.
    MenuSeparator => "menu_separator", Menus, color_menu_separator, false;
    /// Surface of dialogs and connections.
    PanelBg => "panel_bg", Menus, color_panel_bg, false;
    /// Borders and lines.
    Border => "border", Menus, color_border, false;
    /// Shadow.
    Shadow => "shadow", Menus, color_shadow, true;
    /// Dimming behind dialogs.
    DimOverlay => "dim_overlay", Menus, color_dim_overlay, true;
    /// Border of warnings.
    WarnBorder => "warn_border", Menus, color_warn_border, false;
    /// Notice.
    NoticeBg => "notice_bg", Notices, color_notice_bg, false;
    /// Error message.
    NoticeErrorBg => "notice_error_bg", Notices, color_notice_error_bg, false;
    /// Pop-up message (shortcuts, block numbers, dragging).
    ToastBg => "toast_bg", Notices, color_toast_bg, true;
    /// Border of the pop-up message.
    ToastBorder => "toast_border", Notices, color_toast_border, false;
    /// Text of the pop-up message.
    ToastText => "toast_text", Notices, color_toast_text, false;
    /// Text.
    Text => "text", Text, color_text, false;
    /// Secondary text.
    TextSecondary => "text_secondary", Text, color_text_secondary, false;
    /// Dimmed text (hints, placeholders).
    TextMuted => "text_muted", Text, color_text_muted, false;
    /// Emphasized text (under the pointer, active).
    TextStrong => "text_strong", Text, color_text_strong, false;
    /// Error text.
    ErrorText => "error_text", Text, color_error_text, false;
    /// Warning text.
    WarnText => "warn_text", Text, color_warn_text, false;
    /// Success text.
    OkText => "ok_text", Text, color_ok_text, false;
    /// Input field.
    InputBg => "input_bg", Inputs, color_input_bg, false;
    /// Input field in popups and dialogs.
    PopupInputBg => "popup_input_bg", Inputs, color_popup_input_bg, false;
    /// Border of the input field.
    InputBorder => "input_border", Inputs, color_input_border, false;
    /// Border of the focused input field.
    InputFocus => "input_focus", Inputs, color_input_focus, false;
    /// Button (block header, dialogs).
    ButtonBg => "button_bg", Controls, color_button_bg, false;
    /// Button under the pointer.
    ButtonHover => "button_hover", Controls, color_button_hover, false;
    /// Dangerous button (disconnect, delete).
    DangerBg => "danger_bg", Controls, color_danger_bg, false;
    /// Button (settings).
    ControlBg => "control_bg", Controls, color_control_bg, false;
    /// Button under the pointer (settings).
    ControlHover => "control_hover", Controls, color_control_hover, false;
    /// Text on buttons.
    ControlText => "control_text", Controls, color_control_text, false;
    /// Labels.
    LabelText => "label_text", Controls, color_label_text, false;
    /// Scrollbar.
    Scrollbar => "scrollbar", Controls, color_scrollbar, false;
    /// Accent.
    Accent => "accent", Accent, color_accent, false;
    /// Accent as text color.
    AccentText => "accent_text", Accent, color_accent_text, false;
    /// Accent as symbol color.
    AccentIcon => "accent_icon", Accent, color_accent_icon, false;
    /// Selected entry.
    SelectionBg => "selection_bg", Accent, color_selection_bg, false;
    /// Selected text and selection in lists.
    TextSelection => "text_selection", Accent, color_text_selection, false;
    /// Text on selected text.
    SelectionText => "selection_text", Accent, color_selection_text, false;
    /// Secondary text on the selected entry.
    TextOnSelection => "text_on_selection", Accent, color_text_on_selection, false;
    /// Drop area while dragging.
    DropZone => "drop_zone", Accent, color_drop_zone, true;
    /// Drop area at the tab edge.
    DropEdge => "drop_edge", Accent, color_drop_edge, true;
    /// Match.
    SearchMatch => "search_match", Search, color_search_match, true;
    /// Current match.
    SearchCurrent => "search_current", Search, color_search_current, true;
    /// Border of the current match.
    SearchCurrentBorder => "search_current_border", Search, color_search_current_border, false;
    /// Section list.
    SettingsNav => "settings_nav", Settings, color_settings_nav, false;
    /// Row.
    SettingsRow => "settings_row", Settings, color_settings_row, false;
    /// Chip "OK" (connected): color.
    ChipOk => "chip_ok", Chips, color_chip_ok, false;
    /// Chip "OK" (connected): text.
    ChipOkText => "chip_ok_text", Chips, color_chip_ok_text, false;
    /// Chip "warning" (connecting): color.
    ChipWarn => "chip_warn", Chips, color_chip_warn, false;
    /// Chip "warning" (connecting): text.
    ChipWarnText => "chip_warn_text", Chips, color_chip_warn_text, false;
    /// Chip "error" (disconnected): color.
    ChipErr => "chip_err", Chips, color_chip_err, false;
    /// Chip "error" (disconnected): text.
    ChipErrText => "chip_err_text", Chips, color_chip_err_text, false;
    /// Chip "neutral": color.
    ChipNeutral => "chip_neutral", Chips, color_chip_neutral, false;
    /// Chip "neutral": text.
    ChipNeutralText => "chip_neutral_text", Chips, color_chip_neutral_text, false;
    /// Chip "information": color.
    ChipInfo => "chip_info", Chips, color_chip_info, false;
    /// Chip "information": text.
    ChipInfoText => "chip_info_text", Chips, color_chip_info_text, false;
    /// Chip kind "Local": color.
    ChipLocal => "chip_local", Chips, color_chip_local, false;
    /// Chip kind "Local": text.
    ChipLocalText => "chip_local_text", Chips, color_chip_local_text, false;
    /// Chip kind "SSH": color.
    ChipSsh => "chip_ssh", Chips, color_chip_ssh, false;
    /// Chip kind "SSH": text.
    ChipSshText => "chip_ssh_text", Chips, color_chip_ssh_text, false;
    /// Chip kind "WSL": color.
    ChipWsl => "chip_wsl", Chips, color_chip_wsl, false;
    /// Chip kind "WSL": text.
    ChipWslText => "chip_wsl_text", Chips, color_chip_wsl_text, false;
    /// Orange (log rules "orange"): color.
    ChipFiles => "chip_files", Chips, color_chip_files, false;
    /// Orange (network curve "send"): text.
    ChipFilesText => "chip_files_text", Chips, color_chip_files_text, false;
    /// Chip source (list): color.
    ChipSource => "chip_source", Chips, color_chip_source, false;
    /// Chip source (list): text.
    ChipSourceText => "chip_source_text", Chips, color_chip_source_text, false;
    /// Chip shortcut: color.
    ChipKey => "chip_key", Chips, color_chip_key, false;
    /// Chip shortcut: text.
    ChipKeyText => "chip_key_text", Chips, color_chip_key_text, false;
    /// Opacity of the chip fill (all chips).
    ChipFillOpacity => "chip_fill_opacity", Chips, color_chip_fill_opacity, true;
    /// Opacity of the chip border (all chips).
    ChipBorderOpacity => "chip_border_opacity", Chips, color_chip_border_opacity, true;
}

impl AppColor {
    /// Looks a colour up by its file key.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == key)
    }

    /// Is the colour derived from others when the design does not set it?
    pub fn is_derived(self) -> bool {
        self.derived_from().is_some()
    }

    /// Where a derived colour comes from (for the editor); `None` for normal colours.
    pub fn derived_from(self) -> Option<Text> {
        match self {
            Self::TabActiveBg | Self::BlockHeaderFocused | Self::SelectionBg => {
                Some(m::derived_accent_over_tab())
            }
            Self::TextSelection => Some(m::derived_accent_over_window()),
            Self::BlockHeaderLine => Some(m::derived_accent_dark()),
            Self::BlockFocusBorder | Self::MenuBorder | Self::InputFocus => {
                Some(m::derived_accent())
            }
            Self::DropZone => Some(m::derived_accent_translucent()),
            Self::AccentText => Some(m::derived_accent_readable()),
            Self::AccentIcon => Some(m::derived_accent_icon()),
            Self::SelectionText => Some(m::derived_selection_text()),
            Self::TextOnSelection => Some(m::derived_text_on_selection()),
            _ => None,
        }
    }

    /// Only the opacity counts (the chip fill and border strength): the editor shows a slider
    /// instead of a colour picker.
    pub fn is_opacity_only(self) -> bool {
        matches!(self, Self::ChipFillOpacity | Self::ChipBorderOpacity)
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Name of the default design (stored canonically in English; shown in the current language,
/// see [`AppTheme::title`]).
pub const DEFAULT_APP_THEME: &str = "Tangram Dark";
/// Name of the light built-in design.
pub const LIGHT_APP_THEME: &str = "Tangram Light";

/// German names of the built-in designs with their canonical names. Files and settings written earlier still use them.
const APP_THEME_ALIASES: [(&str, &str); 2] = [
    ("Tangram Dunkel", DEFAULT_APP_THEME),
    ("Tangram Hell", LIGHT_APP_THEME),
];

/// The canonical name for `name`: an old German name of a built-in design (case-insensitive)
/// becomes its canonical English name, every other name is returned as it is (trimmed).
pub fn canonical_app_theme_name(name: &str) -> &str {
    let name = name.trim();
    APP_THEME_ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
        .map_or(name, |(_, canonical)| canonical)
}

/// The accent of "Tangram Dark" (also the old default of `window.accent_color`).
pub const DEFAULT_ACCENT: Rgb = Rgb::from_u32(0xF58A2A);

/// "Tangram Dark": the look of Tangram up to M3. Derived colours are `None`.
fn dark_value(c: AppColor) -> Option<Rgba> {
    use AppColor::*;
    let v = match c {
        WindowBg => Rgba::rgb(0x202020),
        TitlebarBg => Rgba::rgb(0x171717),
        CaptionHover => Rgba::rgb(0x2D2D2D),
        CaptionPress => Rgba::rgb(0x3A3A3A),
        CloseHover => Rgba::rgb(0xC42B1C),
        ClosePress => Rgba::rgb(0x942318),
        Separator => Rgba::rgb(0x2E2E32),
        TabBg => Rgba::rgb(0x262626),
        TabHover => Rgba::rgb(0x313131),
        SidebarBg => Rgba::rgb(0x1B1B1E),
        SidebarHover => Rgba::rgb(0x2C2C32),
        StatusbarBg => Rgba::rgb(0x171717),
        StatusbarHover => Rgba::rgb(0x2C2C32),
        StatusbarText => Rgba::rgb(0x939397),
        BlockHeaderBg => Rgba::rgb(0x2B2B2B),
        ConnUp => Rgba::rgb(0x4CC35A),
        ConnBusy => Rgba::rgb(0xE5C07B),
        ConnDown => Rgba::rgb(0xE74856),
        // Brightness 0.7 behind a magnified block: black with 30 % opacity.
        MagnifyDim => Rgba::black_alpha(76),
        // Multiexec: magenta, apart from the accent (orange) and the chip colours.
        Multiexec => Rgba::rgb(0xF0449E),
        MultiexecText => Rgba::rgb(0x1C0612),
        MenuBg => Rgba::rgb(0x252528),
        MenuHover => Rgba::rgb(0x333338),
        MenuSeparator => Rgba::rgb(0x444448),
        PanelBg => Rgba::rgb(0x1B1B1E),
        Border => Rgba::rgb(0x3A3A40),
        Shadow => Rgba::black_alpha(140),
        DimOverlay => Rgba::black_alpha(140),
        WarnBorder => Rgba::rgb(0xE74856),
        NoticeBg => Rgba::rgb(0x332B12),
        NoticeErrorBg => Rgba::rgb(0x4A1C1C),
        ToastBg => Rgba::black_alpha(220),
        ToastBorder => Rgba::gray(90),
        ToastText => Rgba::rgb(0xFFFFFF),
        Text => Rgba::rgb(0xE0E0E0),
        TextSecondary => Rgba::rgb(0xA0A0A4),
        TextMuted => Rgba::rgb(0x939397),
        TextStrong => Rgba::rgb(0xFFFFFF),
        ErrorText => Rgba::rgb(0xFF6B6B),
        WarnText => Rgba::rgb(0xE5C07B),
        OkText => Rgba::rgb(0x7BD88F),
        InputBg => Rgba::gray(10),
        PopupInputBg => Rgba::rgb(0x1A1A1C),
        InputBorder => Rgba::rgb(0x55555A),
        ButtonBg => Rgba::rgb(0x3A3A3E),
        ButtonHover => Rgba::rgb(0x505056),
        DangerBg => Rgba::rgb(0x8B2222),
        ControlBg => Rgba::gray(50),
        ControlHover => Rgba::gray(64),
        ControlText => Rgba::gray(215),
        LabelText => Rgba::gray(140),
        Scrollbar => Rgba::gray(0x55),
        Accent => Rgba::from(DEFAULT_ACCENT),
        DropEdge => Rgba::rrggbbaa(0x4FA3FF66),
        SearchMatch => Rgba::rrggbbaa(0xE7C82860),
        SearchCurrent => Rgba::rrggbbaa(0xFF961F96),
        SearchCurrentBorder => Rgba::rgb(0xFF9A1F),
        SettingsNav => Rgba::rgb(0x222226),
        SettingsRow => Rgba::rgb(0x252529),
        ChipOk => Rgba::rgb(0x4CC35A),
        ChipOkText => Rgba::rgb(0x4CC35A),
        ChipWarn => Rgba::rgb(0xE5C07B),
        ChipWarnText => Rgba::rgb(0xEACD95),
        ChipErr => Rgba::rgb(0xEE6A74),
        ChipErrText => Rgba::rgb(0xEE6A74),
        ChipNeutral => Rgba::rgb(0xA8A8B0),
        ChipNeutralText => Rgba::rgb(0xA8A8B0),
        ChipInfo => Rgba::rgb(0x6FA3FF),
        ChipInfoText => Rgba::rgb(0x6FA3FF),
        ChipLocal => Rgba::rgb(0x6FA3FF),
        ChipLocalText => Rgba::rgb(0x6FA3FF),
        ChipSsh => Rgba::rgb(0xC792EA),
        ChipSshText => Rgba::rgb(0xC792EA),
        ChipWsl => Rgba::rgb(0x56B6C2),
        ChipWslText => Rgba::rgb(0x56B6C2),
        ChipFiles => Rgba::rgb(0xD19A66),
        ChipFilesText => Rgba::rgb(0xD19A66),
        ChipSource => Rgba::rgb(0x6FA3FF),
        ChipSourceText => Rgba::rgb(0x6FA3FF),
        ChipKey => Rgba::rgb(0xA8A8B0),
        ChipKeyText => Rgba::rgb(0xE0E0E0),
        ChipFillOpacity => Rgba::rrggbbaa(0xFFFFFF1E),
        ChipBorderOpacity => Rgba::rrggbbaa(0xFFFFFF6E),
        TabActiveBg | BlockHeaderFocused | BlockHeaderLine | BlockFocusBorder | MenuBorder
        | InputFocus | SelectionBg | TextSelection | DropZone | AccentText | AccentIcon
        | SelectionText | TextOnSelection => return None,
    };
    Some(v)
}

/// "Tangram Light": light surfaces, dark text. Derived colours are `None`.
fn light_value(c: AppColor) -> Option<Rgba> {
    use AppColor::*;
    let v = match c {
        WindowBg => Rgba::rgb(0xD5D5DB),
        TitlebarBg => Rgba::rgb(0xE6E6EB),
        CaptionHover => Rgba::rgb(0xD3D3DA),
        CaptionPress => Rgba::rgb(0xC3C3CC),
        CloseHover => Rgba::rgb(0xC42B1C),
        ClosePress => Rgba::rgb(0x942318),
        Separator => Rgba::rgb(0xC9C9D1),
        TabBg => Rgba::rgb(0xF4F4F7),
        TabHover => Rgba::rgb(0xFFFFFF),
        SidebarBg => Rgba::rgb(0xEDEDF1),
        SidebarHover => Rgba::rgb(0xDCDCE3),
        StatusbarBg => Rgba::rgb(0xE6E6EB),
        StatusbarHover => Rgba::rgb(0xD6D6DD),
        StatusbarText => Rgba::rgb(0x5E5E66),
        BlockHeaderBg => Rgba::rgb(0xECECF0),
        ConnUp => Rgba::rgb(0x1B8A2E),
        ConnBusy => Rgba::rgb(0xB07A00),
        ConnDown => Rgba::rgb(0xC4263A),
        MagnifyDim => Rgba::black_alpha(64),
        Multiexec => Rgba::rgb(0xC0157A),
        MultiexecText => Rgba::rgb(0xFFFFFF),
        MenuBg => Rgba::rgb(0xFBFBFC),
        MenuHover => Rgba::rgb(0xE8E8EE),
        MenuSeparator => Rgba::rgb(0xD8D8DE),
        PanelBg => Rgba::rgb(0xF3F3F6),
        Border => Rgba::rgb(0xC6C6CE),
        Shadow => Rgba::black_alpha(80),
        DimOverlay => Rgba::black_alpha(90),
        WarnBorder => Rgba::rgb(0xD13438),
        NoticeBg => Rgba::rgb(0xFBEFC8),
        NoticeErrorBg => Rgba::rgb(0xF8D3D3),
        ToastBg => Rgba::rrggbbaa(0xFFFFFFF2),
        ToastBorder => Rgba::rgb(0xB4B4BC),
        ToastText => Rgba::rgb(0x1E1E22),
        Text => Rgba::rgb(0x1E1E24),
        TextSecondary => Rgba::rgb(0x55555E),
        TextMuted => Rgba::rgb(0x686871),
        TextStrong => Rgba::rgb(0x000000),
        ErrorText => Rgba::rgb(0xC0262D),
        WarnText => Rgba::rgb(0x8A6200),
        OkText => Rgba::rgb(0x1B7A2B),
        InputBg => Rgba::rgb(0xFFFFFF),
        PopupInputBg => Rgba::rgb(0xFFFFFF),
        InputBorder => Rgba::rgb(0xA8A8B2),
        ButtonBg => Rgba::rgb(0xE0E0E6),
        ButtonHover => Rgba::rgb(0xCDCDD5),
        DangerBg => Rgba::rgb(0xC42B1C),
        ControlBg => Rgba::rgb(0xE3E3E9),
        ControlHover => Rgba::rgb(0xD5D5DD),
        ControlText => Rgba::rgb(0x26262C),
        LabelText => Rgba::rgb(0x4A4A52),
        Scrollbar => Rgba::rgb(0xB4B4BC),
        Accent => Rgba::rgb(0xE0700F),
        DropEdge => Rgba::rrggbbaa(0x1F6FD866),
        SearchMatch => Rgba::rrggbbaa(0xE7C82860),
        SearchCurrent => Rgba::rrggbbaa(0xFF961F96),
        SearchCurrentBorder => Rgba::rgb(0xFF9A1F),
        SettingsNav => Rgba::rgb(0xE9E9EE),
        SettingsRow => Rgba::rgb(0xFCFCFD),
        ChipOk => Rgba::rgb(0x1B7A2B),
        ChipOkText => Rgba::rgb(0x1B7A2B),
        ChipWarn => Rgba::rgb(0x8A6200),
        ChipWarnText => Rgba::rgb(0x6A4C00),
        ChipErr => Rgba::rgb(0xB01E2C),
        ChipErrText => Rgba::rgb(0xB01E2C),
        ChipNeutral => Rgba::rgb(0x55555E),
        ChipNeutralText => Rgba::rgb(0x55555E),
        ChipInfo => Rgba::rgb(0x1F4FB8),
        ChipInfoText => Rgba::rgb(0x1F4FB8),
        ChipLocal => Rgba::rgb(0x1F4FB8),
        ChipLocalText => Rgba::rgb(0x1F4FB8),
        ChipSsh => Rgba::rgb(0x6A2FA8),
        ChipSshText => Rgba::rgb(0x6A2FA8),
        ChipWsl => Rgba::rgb(0x0E6B78),
        ChipWslText => Rgba::rgb(0x0E6B78),
        ChipFiles => Rgba::rgb(0x9A5212),
        ChipFilesText => Rgba::rgb(0x9A5212),
        ChipSource => Rgba::rgb(0x1F4FB8),
        ChipSourceText => Rgba::rgb(0x1F4FB8),
        ChipKey => Rgba::rgb(0x55555E),
        ChipKeyText => Rgba::rgb(0x222228),
        ChipFillOpacity => Rgba::rrggbbaa(0xFFFFFF1E),
        ChipBorderOpacity => Rgba::rrggbbaa(0xFFFFFF6E),
        TabActiveBg | BlockHeaderFocused | BlockHeaderLine | BlockFocusBorder | MenuBorder
        | InputFocus | SelectionBg | TextSelection | DropZone | AccentText | AccentIcon
        | SelectionText | TextOnSelection => return None,
    };
    Some(v)
}

/// The value of a derived colour, computed from the resolved normal colours.
fn derive(c: AppColor, get: impl Fn(AppColor) -> Rgba) -> Option<Rgba> {
    let accent = get(AppColor::Accent);
    let v = match c {
        AppColor::TabActiveBg | AppColor::BlockHeaderFocused | AppColor::SelectionBg => {
            get(AppColor::TabBg).with_alpha(255).mix(accent, 0.28)
        }
        AppColor::TextSelection => get(AppColor::WindowBg).with_alpha(255).mix(accent, 0.55),
        AppColor::BlockHeaderLine => accent.mix(Rgba::rgb(0), 0.45),
        AppColor::BlockFocusBorder | AppColor::MenuBorder | AppColor::InputFocus => accent,
        AppColor::DropZone => accent.with_alpha(0x50),
        // Needs the other derived colours (the surfaces); see `derive_readable`.
        _ => return None,
    };
    Some(v)
}

/// Minimum contrast of text (WCAG AA, normal size).
pub const MIN_TEXT_CONTRAST: f32 = 4.5;

/// The colours that accent-coloured text can stand on: windows, panels, menus, the
/// selected-row tints (themselves derived from the accent), inputs, headers.
pub const ACCENT_TEXT_SURFACES: [AppColor; 15] = [
    AppColor::WindowBg,
    AppColor::PanelBg,
    AppColor::MenuBg,
    AppColor::MenuHover,
    AppColor::TabBg,
    AppColor::TabActiveBg,
    AppColor::SelectionBg,
    AppColor::SidebarBg,
    AppColor::SettingsNav,
    AppColor::SettingsRow,
    AppColor::InputBg,
    AppColor::PopupInputBg,
    AppColor::BlockHeaderBg,
    AppColor::BlockHeaderFocused,
    AppColor::ControlBg,
];

impl Rgba {
    /// WCAG contrast ratio (1..21) between two opaque colours.
    pub fn contrast(self, other: Self) -> f32 {
        let (a, b) = (self.luminance(), other.luminance());
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }
}

/// The surfaces a symbol in accent colour stands on: the plain ones. On the tinted selected-row
/// surfaces symbols use `accent_text` instead (already readable there).
pub const ACCENT_ICON_SURFACES: [AppColor; 12] = [
    AppColor::WindowBg,
    AppColor::PanelBg,
    AppColor::MenuBg,
    AppColor::MenuHover,
    AppColor::TabBg,
    AppColor::SidebarBg,
    AppColor::SettingsNav,
    AppColor::SettingsRow,
    AppColor::InputBg,
    AppColor::PopupInputBg,
    AppColor::BlockHeaderBg,
    AppColor::ControlBg,
];

/// Minimum contrast of symbols (WCAG non-text contrast).
pub const MIN_ICON_CONTRAST: f32 = 3.0;

fn opaque(colors: &[Rgba; AppColor::COUNT], list: &[AppColor]) -> Vec<Rgba> {
    list.iter()
        .map(|c| colors[c.index()].with_alpha(255))
        .collect()
}

/// `fg` where it reaches `min` contrast on every surface, else `fg` moved towards black (light
/// surfaces) or white (dark surfaces) by the least amount that does it. The hue is kept as far
/// as the contrast allows. Computed once per palette, not per frame.
fn readable_on(fg: Rgba, surfaces: &[Rgba], min: f32) -> Rgba {
    let accent = fg.with_alpha(255);
    let worst = |fg: Rgba| {
        surfaces
            .iter()
            .map(|s| fg.contrast(*s))
            .fold(f32::MAX, f32::min)
    };
    if worst(accent) >= min {
        return accent;
    }
    // Towards the end that stands out from the surfaces: light surfaces get black, dark ones
    // white (decided by the mean luminance, so a mixed set still picks the better end).
    let mean = surfaces.iter().map(|s| s.luminance()).sum::<f32>() / surfaces.len() as f32;
    let end = if mean > 0.18 {
        Rgba::rgb(0x000000)
    } else {
        Rgba::rgb(0xFFFFFF)
    };
    let other = if end.r == 0 {
        Rgba::rgb(0xFFFFFF)
    } else {
        Rgba::rgb(0x000000)
    };
    for end in [end, other] {
        if worst(end) < min {
            continue;
        }
        // The contrast rises steadily along the mix, so bisection finds the smallest step.
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..8 {
            let mid = (lo + hi) / 2.0;
            if worst(accent.mix(end, mid)) >= min {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        return accent.mix(end, hi);
    }
    // No surface set reaches it with either end (extreme custom surfaces): the better end.
    if worst(end) >= worst(other) {
        end
    } else {
        other
    }
}

/// The derived colours that need the others (surfaces): accent as text and as symbol, text on
/// selected text, secondary text on the selected-row tint. Set unless the design sets them.
fn derive_readable(raw: &[Option<Rgba>; AppColor::COUNT], colors: &mut [Rgba; AppColor::COUNT]) {
    let accent = colors[AppColor::Accent.index()];
    let surfaces = opaque(colors, &ACCENT_TEXT_SURFACES);
    let text = colors[AppColor::Text.index()];
    let secondary = colors[AppColor::TextSecondary.index()];
    let icon_surfaces = opaque(colors, &ACCENT_ICON_SURFACES);
    let sel_text = opaque(colors, &[AppColor::TextSelection]);
    let sel_row = opaque(colors, &[AppColor::SelectionBg]);
    let values = [
        (
            AppColor::AccentText,
            readable_on(accent, &surfaces, MIN_TEXT_CONTRAST),
        ),
        (
            AppColor::AccentIcon,
            readable_on(accent, &icon_surfaces, MIN_ICON_CONTRAST),
        ),
        (
            AppColor::SelectionText,
            readable_on(text, &sel_text, MIN_TEXT_CONTRAST),
        ),
        (
            AppColor::TextOnSelection,
            readable_on(secondary, &sel_row, MIN_TEXT_CONTRAST),
        ),
    ];
    for (c, v) in values {
        if raw[c.index()].is_none() {
            colors[c.index()] = v;
        }
    }
}

/// An app design: a name, the built-in design it builds on and the colours it sets itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppTheme {
    /// Name of the design; also the name of its file.
    pub name: String,
    /// Built-in design that supplies every colour this one does not set.
    pub base: String,
    colors: [Option<Rgba>; AppColor::COUNT],
}

/// Keys of a design file besides the colours.
const META_KEYS: &[&str] = &["base"];

/// Colours of earlier versions that no longer exist (the chip kind "System" is gone, the block
/// shows its location instead): read and ignored without a warning, so old designs still load.
const RETIRED_KEYS: &[&str] = &["chip_system", "chip_system_text"];

impl AppTheme {
    fn builtin(name: &str, value: fn(AppColor) -> Option<Rgba>) -> Self {
        Self {
            name: name.to_owned(),
            base: name.to_owned(),
            colors: AppColor::ALL.map(value),
        }
    }

    /// The name as shown: the built-in designs follow the language ("Tangram Dark" / "Tangram
    /// Dunkel"), every other name (own designs) is shown as it is.
    pub fn title(&self) -> Text {
        app_theme_title(&self.name)
    }

    /// The colour this design sets itself (`None`: from the base design or derived).
    pub fn get(&self, c: AppColor) -> Option<Rgba> {
        self.colors[c.index()]
    }

    /// Sets (`Some`) or removes (`None`, falls back to the base design) a colour.
    pub fn set(&mut self, c: AppColor, value: Option<Rgba>) {
        self.colors[c.index()] = value;
    }

    /// The colour of the base design, `None` if derived there.
    pub fn base_value(&self, c: AppColor) -> Option<Rgba> {
        builtin_app_theme(&self.base)
            .unwrap_or_else(default_app_theme)
            .get(c)
    }

    /// All colours resolved: own value, else the base design's, derived colours from the
    /// others. `accent` (the setting `window.accent_color`) replaces the accent of the design.
    pub fn resolve(&self, accent: Option<Rgb>) -> AppPalette {
        let base = builtin_app_theme(&self.base).unwrap_or_else(default_app_theme);
        let mut raw: [Option<Rgba>; AppColor::COUNT] =
            AppColor::ALL.map(|c| self.get(c).or_else(|| base.get(c)));
        if let Some(a) = accent {
            raw[AppColor::Accent.index()] = Some(a.into());
        }
        let fallback = default_app_theme();
        let normal = |c: AppColor| {
            raw[c.index()]
                .or_else(|| fallback.get(c))
                .unwrap_or(Rgba::rgb(0xFF00FF))
        };
        let mut colors = AppColor::ALL.map(|c| {
            raw[c.index()]
                .or_else(|| derive(c, normal))
                .unwrap_or_else(|| normal(c))
        });
        derive_readable(&raw, &mut colors);
        AppPalette { colors }
    }

    /// A copy under a new name (to change a built-in design, save the copy).
    pub fn copy_as(&self, new_name: &str) -> Self {
        Self {
            name: new_name.trim().to_owned(),
            ..self.clone()
        }
    }

    /// Parses a design file. `name` is the file name without extension.
    pub fn parse(
        name: &str,
        src: &str,
        file: &Path,
        warnings: &mut Vec<ConfigIssue>,
    ) -> Result<Self, ConfigIssue> {
        let table: toml::Table = src.parse().map_err(|e: toml::de::Error| {
            let (line, column) = e.span().map_or((None, None), |s| {
                let (l, c) = line_col(src, s.start);
                (Some(l), Some(c))
            });
            ConfigIssue {
                file: file.to_path_buf(),
                line,
                column,
                message: m::app_theme_invalid_file(e.message()),
            }
        })?;
        let mut base = DEFAULT_APP_THEME.to_owned();
        if let Some(v) = table.get("base") {
            let line = find_key_line(src, &["base"]);
            match v.as_str().and_then(builtin_app_theme) {
                Some(b) => base = b.name,
                None => warnings.push(ConfigIssue::at_line(
                    file,
                    line,
                    m::app_theme_base_unknown(
                        builtin_app_theme_names().join(", "),
                        v.as_str().unwrap_or("?"),
                        DEFAULT_APP_THEME,
                    ),
                )),
            }
        }
        let mut colors = [None; AppColor::COUNT];
        for (k, v) in &table {
            if META_KEYS.contains(&k.as_str()) || RETIRED_KEYS.contains(&k.as_str()) {
                continue;
            }
            let Some(c) = AppColor::from_key(k) else {
                warnings.push(ConfigIssue::at_line(
                    file,
                    find_key_line(src, &[k]),
                    tangram_i18n::t::config_theme::unknown_key(k),
                ));
                continue;
            };
            let parsed = v.as_str().and_then(Rgba::from_hex);
            let Some(value) = parsed else {
                return Err(ConfigIssue::at_line(
                    file,
                    find_key_line(src, &[k]),
                    m::app_theme_bad_color(
                        k,
                        v.as_str().map_or_else(m::app_theme_not_a_text, Text::data),
                    ),
                ));
            };
            colors[c.index()] = Some(value);
        }
        Ok(Self {
            name: name.to_owned(),
            base,
            colors,
        })
    }

    /// Serialises the design (base and the colours it sets, grouped with comments).
    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        push_comment(
            &mut out,
            &m::app_theme_file_header(Text::data(self.name.clone())),
        );
        out.push_str(&format!("base = \"{}\"\n", self.base));
        for g in AppColorGroup::ALL {
            let lines: Vec<String> = g
                .colors()
                .filter_map(|c| {
                    self.get(c)
                        .map(|v| format!("{} = \"{}\"\n", c.key(), v.to_hex()))
                })
                .collect();
            if !lines.is_empty() {
                out.push('\n');
                push_comment(&mut out, &g.title());
                out.extend(lines);
            }
        }
        out
    }
}

/// The resolved colours of a design (every colour has a value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppPalette {
    colors: [Rgba; AppColor::COUNT],
}

impl AppPalette {
    /// The value of a colour.
    pub fn get(&self, c: AppColor) -> Rgba {
        self.colors[c.index()]
    }

    /// All values in [`AppColor::ALL`] order.
    pub fn values(&self) -> &[Rgba; AppColor::COUNT] {
        &self.colors
    }

    /// Dark surroundings (light text)? Decided by the dialog/panel background.
    pub fn is_dark(&self) -> bool {
        self.get(AppColor::PanelBg).luminance() < 0.4
    }
}

impl Default for AppPalette {
    fn default() -> Self {
        default_app_theme().resolve(None)
    }
}

/// The built-in designs.
pub fn builtin_app_themes() -> Vec<AppTheme> {
    vec![
        AppTheme::builtin(DEFAULT_APP_THEME, dark_value),
        AppTheme::builtin(LIGHT_APP_THEME, light_value),
    ]
}

fn builtin_app_theme_names() -> Vec<&'static str> {
    vec![DEFAULT_APP_THEME, LIGHT_APP_THEME]
}

fn builtin_app_theme(name: &str) -> Option<AppTheme> {
    let name = canonical_app_theme_name(name);
    builtin_app_themes()
        .into_iter()
        .find(|t| t.name.eq_ignore_ascii_case(name))
}

/// The name of a design as shown: the built-in designs in the current language, any other name as it is.
pub fn app_theme_title(name: &str) -> Text {
    let canonical = canonical_app_theme_name(name);
    if canonical.eq_ignore_ascii_case(DEFAULT_APP_THEME) {
        m::theme_dark()
    } else if canonical.eq_ignore_ascii_case(LIGHT_APP_THEME) {
        m::theme_light()
    } else {
        Text::data(name)
    }
}

/// "Tangram Dark".
pub fn default_app_theme() -> AppTheme {
    AppTheme::builtin(DEFAULT_APP_THEME, dark_value)
}

/// Is `name` a built-in design (case-insensitive)? Those cannot be changed.
pub fn is_builtin_app_theme(name: &str) -> bool {
    builtin_app_theme(name).is_some()
}

/// Built-in plus user designs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppThemeSet {
    themes: Vec<AppTheme>,
}

impl Default for AppThemeSet {
    fn default() -> Self {
        Self {
            themes: builtin_app_themes(),
        }
    }
}

impl AppThemeSet {
    /// Built-in designs only.
    pub fn builtin() -> Self {
        Self::default()
    }

    /// Adds a design; replaces one with the same name (case-insensitive). Built-in designs
    /// are never replaced.
    pub fn insert(&mut self, t: AppTheme) {
        if is_builtin_app_theme(&t.name) {
            return;
        }
        match self
            .themes
            .iter_mut()
            .find(|o| o.name.eq_ignore_ascii_case(&t.name))
        {
            Some(slot) => *slot = t,
            None => self.themes.push(t),
        }
    }

    /// Looks up a design by name (case-insensitive; the old German names of the built-in designs
    /// find them too).
    pub fn get(&self, name: &str) -> Option<&AppTheme> {
        let name = canonical_app_theme_name(name);
        self.themes
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(name))
    }

    /// All designs (built-in first, then user designs sorted by file name).
    pub fn iter(&self) -> impl Iterator<Item = &AppTheme> {
        self.themes.iter()
    }

    /// Names of all designs.
    pub fn names(&self) -> Vec<&str> {
        self.themes.iter().map(|t| t.name.as_str()).collect()
    }

    /// Loads all `*.toml` files from `dir` on top of the built-in designs. A missing folder is
    /// fine; a broken file is an error (the whole reload is rejected, the old config stays).
    /// A file named like a built-in design is ignored with a warning.
    pub fn load_dir(dir: &Path, warnings: &mut Vec<ConfigIssue>) -> Result<Self, ConfigIssue> {
        let mut set = Self::builtin();
        for path in toml_files(dir) {
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if is_builtin_app_theme(name) {
                warnings.push(ConfigIssue::new(&path, m::app_theme_builtin_ignored(name)));
                continue;
            }
            let src = read_file(&path)?;
            set.insert(AppTheme::parse(name, &src, &path, warnings)?);
        }
        Ok(set)
    }
}

/// The `*.toml` files of a folder, sorted (empty if the folder does not exist).
pub(crate) fn toml_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
        })
        .collect();
    files.sort();
    files
}

/// Checks that a design name works as a file name (`app-themes/<Name>.toml`); the error is a text of the UI.
pub fn validate_app_theme_name(name: &str) -> Result<(), Text> {
    validate_name(name, m::app_theme_name_of())
}

fn app_theme_file(paths: &Paths, name: &str) -> PathBuf {
    paths.app_themes_dir().join(format!("{name}.toml"))
}

fn issue(paths: &Paths, msg: Text) -> ConfigIssue {
    ConfigIssue::new(paths.app_themes_dir(), msg)
}

fn check_changeable(paths: &Paths, name: &str) -> Result<(), ConfigIssue> {
    validate_app_theme_name(name).map_err(|m| issue(paths, m))?;
    if is_builtin_app_theme(name) {
        return Err(issue(paths, m::app_theme_builtin_fixed(name)));
    }
    Ok(())
}

/// Writes the design to `app-themes/<Name>.toml` (new or replacing the file of that name).
/// Built-in designs cannot be overwritten.
pub fn save_app_theme(paths: &Paths, theme: &AppTheme) -> Result<(), ConfigIssue> {
    check_changeable(paths, &theme.name)?;
    let file = app_theme_file(paths, &theme.name);
    write_atomic(&file, &theme.to_toml()).map_err(|e| save_error(&file, m::app_theme_what(), &e))
}

/// Deletes `app-themes/<Name>.toml`; `true` if there was such a file.
pub fn delete_app_theme(paths: &Paths, name: &str) -> Result<bool, ConfigIssue> {
    check_changeable(paths, name)?;
    let file = app_theme_file(paths, name);
    if !file.is_file() {
        return Ok(false);
    }
    std::fs::remove_file(&file)
        .map_err(|e| ConfigIssue::new(&file, m::app_theme_cannot_delete(e)))?;
    Ok(true)
}

/// Renames the user design `old` to `new`. Fails if `old` does not exist, is built in, or
/// `new` is taken (a change of upper/lower case only is fine).
pub fn rename_app_theme(paths: &Paths, old: &str, new: &str) -> Result<(), ConfigIssue> {
    check_changeable(paths, old)?;
    check_changeable(paths, new)?;
    let from = app_theme_file(paths, old);
    let to = app_theme_file(paths, new);
    if !from.is_file() {
        return Err(issue(paths, m::app_theme_not_a_file(old)));
    }
    if !old.eq_ignore_ascii_case(new) && to.exists() {
        return Err(issue(paths, m::app_theme_exists(new)));
    }
    std::fs::rename(&from, &to).map_err(|e| ConfigIssue::new(&to, m::app_theme_cannot_rename(e)))
}

/// The accent override of `window.accent_color`: `None` if empty or the old default
/// (`#f58a2a`, the accent of "Tangram Dunkel"), so the design's accent applies.
pub fn accent_override(setting: &str) -> Option<Rgb> {
    if setting.trim().is_empty() {
        return None;
    }
    Rgb::from_hex(setting).filter(|c| *c != DEFAULT_ACCENT)
}

#[cfg(test)]
#[path = "app_theme_tests.rs"]
mod tests;
