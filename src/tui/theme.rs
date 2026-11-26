//! Industrial Forge palette with terminal capability fallbacks.

use ratatui::style::{Color, Modifier, Style};

pub const GRAPHITE: (u8, u8, u8) = forge_ui::rgb::GRAPHITE;
pub const SLATE: (u8, u8, u8) = forge_ui::rgb::SLATE;
pub const ORANGE: (u8, u8, u8) = forge_ui::rgb::BURNT_ORANGE;
pub const RUST: (u8, u8, u8) = forge_ui::rgb::RUST_RED;
pub const STEEL: (u8, u8, u8) = forge_ui::rgb::STEEL;
pub const LIGHT: (u8, u8, u8) = forge_ui::rgb::WARM_LIGHT;
const DEEP: (u8, u8, u8) = forge_ui::rgb::SURFACE;
const BORDER: (u8, u8, u8) = forge_ui::rgb::BORDER;
const MUTED: (u8, u8, u8) = forge_ui::rgb::MUTED;
const SUCCESS: (u8, u8, u8) = forge_ui::rgb::OK;
const WARNING: (u8, u8, u8) = forge_ui::rgb::WARN;
const ERROR: (u8, u8, u8) = forge_ui::rgb::ERR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMode {
    TrueColor,
    Indexed256,
    Ansi16,
    /// `NO_COLOR` or a dumb terminal: no colors, modifiers only.
    None,
}

impl ColorMode {
    pub fn detect() -> Self {
        Self::from_env(
            std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
            std::env::var("COLORTERM").ok().as_deref(),
            std::env::var("TERM").ok().as_deref(),
        )
    }

    pub fn from_env(no_color: bool, colorterm: Option<&str>, term: Option<&str>) -> Self {
        let term = term.unwrap_or_default();
        if no_color || term == "dumb" {
            return Self::None;
        }
        if matches!(colorterm, Some("truecolor" | "24bit")) || term.contains("direct") {
            return Self::TrueColor;
        }
        if term.contains("256") {
            return Self::Indexed256;
        }
        Self::Ansi16
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    mode: ColorMode,
    pub unicode: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Tint {
    Graphite,
    Deep,
    Slate,
    Border,
    Orange,
    Rust,
    Steel,
    Light,
    Muted,
    Success,
    Warning,
    Error,
}

impl Theme {
    pub fn detect() -> Self {
        let ascii = std::env::var_os("MAIL_ASCII").is_some()
            || !["LC_ALL", "LC_CTYPE", "LANG"]
                .iter()
                .filter_map(|v| std::env::var(v).ok())
                .find(|v| !v.is_empty())
                .is_none_or(|v| v.to_lowercase().contains("utf"));
        Self {
            mode: ColorMode::detect(),
            unicode: !ascii,
        }
    }

    pub fn new(mode: ColorMode, unicode: bool) -> Self {
        Self { mode, unicode }
    }

    pub fn mode(&self) -> ColorMode {
        self.mode
    }

    fn rgb(tint: Tint) -> (u8, u8, u8) {
        match tint {
            Tint::Graphite => GRAPHITE,
            Tint::Deep => DEEP,
            Tint::Slate => SLATE,
            Tint::Border => BORDER,
            Tint::Orange => ORANGE,
            Tint::Rust => RUST,
            Tint::Steel => STEEL,
            Tint::Light => LIGHT,
            Tint::Muted => MUTED,
            Tint::Success => SUCCESS,
            Tint::Warning => WARNING,
            Tint::Error => ERROR,
        }
    }

    pub fn color(&self, tint: Tint) -> Color {
        let (r, g, b) = Self::rgb(tint);
        match self.mode {
            ColorMode::TrueColor => Color::Rgb(r, g, b),
            ColorMode::Indexed256 => Color::Indexed(rgb_to_256(r, g, b)),
            ColorMode::Ansi16 => ansi16(tint),
            ColorMode::None => Color::Reset,
        }
    }

    fn style(&self, fg: Tint, bg: Option<Tint>) -> Style {
        let style = Style::default().fg(self.color(fg));
        match bg {
            Some(bg) => style.bg(self.color(bg)),
            None => style,
        }
    }

    pub fn base(&self) -> Style {
        self.style(Tint::Light, Some(Tint::Graphite))
    }

    pub fn panel(&self) -> Style {
        self.base()
    }

    pub fn text(&self) -> Style {
        self.base()
    }

    pub fn muted(&self) -> Style {
        self.style(Tint::Steel, Some(Tint::Graphite))
    }

    pub fn accent(&self) -> Style {
        self.style(Tint::Orange, Some(Tint::Graphite))
    }

    pub fn accent_bold(&self) -> Style {
        self.accent().add_modifier(Modifier::BOLD)
    }

    pub fn secondary(&self) -> Style {
        self.style(Tint::Rust, Some(Tint::Graphite))
    }

    pub fn border(&self, focused: bool) -> Style {
        if focused {
            self.style(Tint::Orange, Some(Tint::Graphite))
        } else {
            self.style(Tint::Border, Some(Tint::Graphite))
        }
    }

    /// Selected row in a focused panel.
    pub fn selected(&self) -> Style {
        match self.mode {
            ColorMode::None => Style::default().add_modifier(Modifier::REVERSED),
            _ => self.style(Tint::Light, Some(Tint::Slate)),
        }
    }

    /// Selected row in an unfocused panel.
    pub fn selected_dim(&self) -> Style {
        match self.mode {
            ColorMode::None => Style::default().add_modifier(Modifier::UNDERLINED),
            _ => self.style(Tint::Light, Some(Tint::Deep)),
        }
    }

    pub fn field(&self) -> Style {
        self.style(Tint::Light, Some(Tint::Deep))
    }

    pub fn field_focused(&self) -> Style {
        self.style(Tint::Light, Some(Tint::Slate))
    }

    pub fn button(&self) -> Style {
        self.style(Tint::Light, Some(Tint::Slate))
    }

    pub fn button_primary(&self) -> Style {
        match self.mode {
            ColorMode::None => Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD),
            _ => self
                .style(Tint::Graphite, Some(Tint::Orange))
                .add_modifier(Modifier::BOLD),
        }
    }

    pub fn tone(&self, tint: Tint) -> Style {
        self.style(tint, Some(Tint::Graphite))
    }

    pub fn bar(&self) -> Style {
        self.style(Tint::Light, Some(Tint::Deep))
    }

    pub fn bar_muted(&self) -> Style {
        self.style(Tint::Steel, Some(Tint::Deep))
    }

    /// A clickable control in the top bar.
    pub fn tool_button(&self) -> Style {
        self.style(Tint::Light, Some(Tint::Slate))
    }

    pub fn tool_button_muted(&self) -> Style {
        self.style(Tint::Steel, Some(Tint::Slate))
    }

    pub fn tool_button_key(&self) -> Style {
        self.style(Tint::Orange, Some(Tint::Slate))
            .add_modifier(Modifier::BOLD)
    }

    pub fn bar_accent(&self) -> Style {
        self.style(Tint::Orange, Some(Tint::Deep))
            .add_modifier(Modifier::BOLD)
    }

    // ----- symbols -----

    pub fn sym_unread(&self) -> &'static str {
        if self.unicode { "●" } else { "*" }
    }

    pub fn sym_star(&self) -> &'static str {
        if self.unicode { "★" } else { "!" }
    }

    pub fn sym_attach(&self) -> &'static str {
        "+"
    }

    pub fn sym_answered(&self) -> &'static str {
        if self.unicode { "↩" } else { "r" }
    }

    pub fn sym_ellipsis(&self) -> &'static str {
        if self.unicode { "…" } else { "~" }
    }

    pub fn spinner(&self, tick: usize) -> &'static str {
        const UNICODE: [&str; 4] = ["◐", "◓", "◑", "◒"];
        const ASCII: [&str; 4] = ["|", "/", "-", "\\"];
        if self.unicode {
            UNICODE[tick % 4]
        } else {
            ASCII[tick % 4]
        }
    }

    pub fn brand(&self) -> &'static str {
        if self.unicode { "▚ MAIL" } else { "# MAIL" }
    }
}

fn ansi16(tint: Tint) -> Color {
    match tint {
        Tint::Graphite | Tint::Deep => Color::Black,
        Tint::Slate | Tint::Border => Color::DarkGray,
        Tint::Orange | Tint::Warning => Color::Yellow,
        Tint::Rust | Tint::Error => Color::Red,
        Tint::Steel | Tint::Muted => Color::Gray,
        Tint::Light => Color::White,
        Tint::Success => Color::Green,
    }
}

/// Nearest xterm-256 color for an RGB value.
pub fn rgb_to_256(r: u8, g: u8, b: u8) -> u8 {
    let level = |v: u8| -> u8 {
        match v {
            0..=47 => 0,
            48..=114 => 1,
            v => (v - 35) / 40,
        }
    };
    let cube_value = |l: u8| -> i32 { if l == 0 { 0 } else { 55 + 40 * i32::from(l) } };
    let (lr, lg, lb) = (level(r), level(g), level(b));
    let cube = 16 + 36 * lr + 6 * lg + lb;
    let dist = |a: (i32, i32, i32)| -> i32 {
        let (dr, dg, db) = (a.0 - i32::from(r), a.1 - i32::from(g), a.2 - i32::from(b));
        dr * dr + dg * dg + db * db
    };
    let cube_distance = dist((cube_value(lr), cube_value(lg), cube_value(lb)));
    let average = (i32::from(r) + i32::from(g) + i32::from(b)) / 3;
    let grey_index = ((average - 8).max(0) / 10).min(23);
    let grey_value = 8 + 10 * grey_index;
    if dist((grey_value, grey_value, grey_value)) < cube_distance {
        (232 + grey_index) as u8
    } else {
        cube
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_color_modes() {
        assert_eq!(
            ColorMode::from_env(true, Some("truecolor"), Some("xterm")),
            ColorMode::None
        );
        assert_eq!(
            ColorMode::from_env(false, Some("truecolor"), Some("xterm")),
            ColorMode::TrueColor
        );
        assert_eq!(
            ColorMode::from_env(false, None, Some("xterm-256color")),
            ColorMode::Indexed256
        );
        assert_eq!(
            ColorMode::from_env(false, None, Some("linux")),
            ColorMode::Ansi16
        );
        assert_eq!(
            ColorMode::from_env(false, None, Some("dumb")),
            ColorMode::None
        );
    }

    #[test]
    fn maps_palette_to_256_colors() {
        assert_eq!(rgb_to_256(0, 0, 0), 16);
        assert_eq!(rgb_to_256(255, 255, 255), 231);
        // Graphite is a dark grey, so it should land in the grey ramp.
        assert!(rgb_to_256(0x17, 0x1B, 0x21) >= 232);
        // Burnt orange maps into the color cube.
        let orange = rgb_to_256(0xD9, 0x78, 0x39);
        assert!((16..232).contains(&orange));
    }

    #[test]
    fn no_color_theme_uses_modifiers() {
        let theme = Theme::new(ColorMode::None, true);
        assert_eq!(theme.color(Tint::Orange), Color::Reset);
        assert!(theme.selected().add_modifier.contains(Modifier::REVERSED));
    }
}
