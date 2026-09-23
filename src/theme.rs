use ratatui::style::Color;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConversationLayout {
    #[default]
    #[serde(alias = "tab")]
    Top,
    Left,
    Right,
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AnimationLevel {
    Off,
    Reduced,
    #[default]
    Full,
}
impl AnimationLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Reduced => "Reduced",
            Self::Full => "Full",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Reduced,
            Self::Reduced => Self::Full,
            Self::Full => Self::Off,
        }
    }
    pub fn previous(self) -> Self {
        match self {
            Self::Off => Self::Full,
            Self::Reduced => Self::Off,
            Self::Full => Self::Reduced,
        }
    }
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CostCurrency {
    #[default]
    Usd,
    Eur,
    Gbp,
    Huf,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum IconStyle {
    None,
    Unicode,
    NerdFont,
}
impl Default for IconStyle {
    fn default() -> Self {
        if crate::icons::nerd_font_available() {
            Self::NerdFont
        } else {
            Self::Unicode
        }
    }
}
impl IconStyle {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Unicode => "Unicode",
            Self::NerdFont => "Nerd Font",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::None => Self::Unicode,
            Self::Unicode => Self::NerdFont,
            Self::NerdFont => Self::None,
        }
    }
    pub fn previous(self) -> Self {
        match self {
            Self::None => Self::NerdFont,
            Self::Unicode => Self::None,
            Self::NerdFont => Self::Unicode,
        }
    }
}
impl CostCurrency {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usd => "USD",
            Self::Eur => "EUR",
            Self::Gbp => "GBP",
            Self::Huf => "HUF",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Usd => Self::Eur,
            Self::Eur => Self::Gbp,
            Self::Gbp => Self::Huf,
            Self::Huf => Self::Usd,
        }
    }
    pub fn previous(self) -> Self {
        match self {
            Self::Usd => Self::Huf,
            Self::Eur => Self::Usd,
            Self::Gbp => Self::Eur,
            Self::Huf => Self::Gbp,
        }
    }
    pub fn convert(self, usd: f64) -> f64 {
        usd * match self {
            Self::Usd => 1.0,
            Self::Eur => 0.86,
            Self::Gbp => 0.74,
            Self::Huf => 332.0,
        }
    }
}
impl ConversationLayout {
    pub fn label(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Top => Self::Left,
            Self::Left => Self::Right,
            Self::Right => Self::Top,
        }
    }
    pub fn previous(self) -> Self {
        match self {
            Self::Top => Self::Right,
            Self::Left => Self::Top,
            Self::Right => Self::Left,
        }
    }
}

pub const COLOR_NAMES: [&str; 9] = [
    "Background",
    "Surface",
    "Raised surface",
    "Text",
    "Muted text",
    "Accent",
    "User",
    "Add",
    "Remove",
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Terminal,
    RecaDark,
    Gruvbox,
    Catppuccin,
    Nord,
    RecaLight,
    Custom,
}
impl ThemeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Terminal => "Terminal",
            Self::RecaDark => "RECA Dark",
            Self::Gruvbox => "Gruvbox",
            Self::Catppuccin => "Catppuccin",
            Self::Nord => "Nord",
            Self::RecaLight => "RECA Light",
            Self::Custom => "Custom",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Terminal => Self::RecaDark,
            Self::RecaDark => Self::Gruvbox,
            Self::Gruvbox => Self::Catppuccin,
            Self::Catppuccin => Self::Nord,
            Self::Nord => Self::RecaLight,
            Self::RecaLight => Self::Custom,
            Self::Custom => Self::Terminal,
        }
    }
    pub fn previous(self) -> Self {
        match self {
            Self::Terminal => Self::Custom,
            Self::RecaDark => Self::Terminal,
            Self::Gruvbox => Self::RecaDark,
            Self::Catppuccin => Self::Gruvbox,
            Self::Nord => Self::Catppuccin,
            Self::RecaLight => Self::Nord,
            Self::Custom => Self::RecaLight,
        }
    }
    pub fn is_custom(self) -> bool {
        self == Self::Custom
    }
}

fn legacy_theme_mode() -> ThemeMode {
    ThemeMode::Custom
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ThemeConfig {
    // Configs written before named themes existed contain user-editable colors, so
    // deserialize a missing mode as Custom rather than silently discarding them.
    #[serde(default = "legacy_theme_mode")]
    pub theme: ThemeMode,
    pub background: String,
    pub surface: String,
    pub surface_high: String,
    pub text: String,
    pub muted: String,
    pub accent: String,
    pub user: String,
    pub add: String,
    pub remove: String,
    pub conversation_layout: ConversationLayout,
    pub work_activity_panel: bool,
    pub show_message_costs: bool,
    pub user_messages_right: bool,
    pub message_info: bool,
    pub show_conversation_modes: bool,
    pub group_conversations_by_age: bool,
    pub sidebar_width: u16,
    pub animations: AnimationLevel,
    pub cost_currency: CostCurrency,
    pub icon_style: IconStyle,
}
impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Terminal,
            background: "#121318".into(),
            surface: "#1B1D24".into(),
            surface_high: "#262832".into(),
            text: "#E5E1DA".into(),
            muted: "#898B97".into(),
            accent: "#A69CFF".into(),
            user: "#74CDC4".into(),
            add: "#7BCB8D".into(),
            remove: "#E27D83".into(),
            conversation_layout: ConversationLayout::Top,
            work_activity_panel: true,
            show_message_costs: true,
            user_messages_right: false,
            message_info: false,
            show_conversation_modes: true,
            group_conversations_by_age: true,
            sidebar_width: 28,
            animations: AnimationLevel::Full,
            cost_currency: CostCurrency::Usd,
            icon_style: IconStyle::default(),
        }
    }
}
impl ThemeConfig {
    pub fn values(&self) -> [&str; 9] {
        [
            &self.background,
            &self.surface,
            &self.surface_high,
            &self.text,
            &self.muted,
            &self.accent,
            &self.user,
            &self.add,
            &self.remove,
        ]
    }
    pub fn set(&mut self, index: usize, value: String) {
        match index {
            0 => self.background = value,
            1 => self.surface = value,
            2 => self.surface_high = value,
            3 => self.text = value,
            4 => self.muted = value,
            5 => self.accent = value,
            6 => self.user = value,
            7 => self.add = value,
            8 => self.remove = value,
            _ => {}
        }
    }
    pub fn validate(&self) -> bool {
        if !self.theme.is_custom() {
            return true;
        }
        self.values().iter().enumerate().all(|(index, value)| {
            parse_hex(value).is_some() || (index < 2 && value.eq_ignore_ascii_case("transparent"))
        })
    }
}
pub struct Theme {
    pub background: Color,
    pub surface: Color,
    pub surface_high: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub user: Color,
    #[allow(dead_code)] // Reserved for upcoming semantic UI actions.
    pub add: Color,
    #[allow(dead_code)] // Reserved for upcoming semantic UI actions.
    pub remove: Color,
}
impl Theme {
    pub fn from_config(c: &ThemeConfig) -> Self {
        if c.theme == ThemeMode::Terminal {
            return Self {
                background: Color::Reset,
                surface: Color::Black,
                surface_high: Color::DarkGray,
                text: Color::White,
                muted: Color::Gray,
                accent: Color::LightMagenta,
                user: Color::LightCyan,
                add: Color::LightGreen,
                remove: Color::LightRed,
            };
        }
        let preset = match c.theme {
            ThemeMode::RecaDark => Some([
                "#121318", "#1B1D24", "#262832", "#E5E1DA", "#898B97", "#A69CFF", "#74CDC4",
                "#7BCB8D", "#E27D83",
            ]),
            ThemeMode::Gruvbox => Some([
                "#282828", "#3C3836", "#504945", "#EBDBB2", "#A89984", "#FABD2F", "#8EC07C",
                "#B8BB26", "#FB4934",
            ]),
            ThemeMode::Catppuccin => Some([
                "#1E1E2E", "#313244", "#45475A", "#CDD6F4", "#7F849C", "#CBA6F7", "#94E2D5",
                "#A6E3A1", "#F38BA8",
            ]),
            ThemeMode::Nord => Some([
                "#2E3440", "#3B4252", "#434C5E", "#ECEFF4", "#81A1C1", "#88C0D0", "#A3BE8C",
                "#A3BE8C", "#BF616A",
            ]),
            ThemeMode::RecaLight => Some([
                "#F5F2EC", "#ECE7DE", "#DDD7CC", "#25262D", "#6F707A", "#665AC7", "#267C75",
                "#2F7D4D", "#B43F50",
            ]),
            ThemeMode::Terminal | ThemeMode::Custom => None,
        };
        if let Some(p) = preset {
            return Self {
                background: parse_hex(p[0]).unwrap(),
                surface: parse_hex(p[1]).unwrap(),
                surface_high: parse_hex(p[2]).unwrap(),
                text: parse_hex(p[3]).unwrap(),
                muted: parse_hex(p[4]).unwrap(),
                accent: parse_hex(p[5]).unwrap(),
                user: parse_hex(p[6]).unwrap(),
                add: parse_hex(p[7]).unwrap(),
                remove: parse_hex(p[8]).unwrap(),
            };
        }
        let f = ThemeConfig::default();
        let color = |v: &str, d: &str| {
            if v.eq_ignore_ascii_case("transparent") {
                Color::Reset
            } else {
                parse_hex(v).unwrap_or_else(|| parse_hex(d).unwrap())
            }
        };
        Self {
            background: color(&c.background, &f.background),
            surface: color(&c.surface, &f.surface),
            surface_high: color(&c.surface_high, &f.surface_high),
            text: color(&c.text, &f.text),
            muted: color(&c.muted, &f.muted),
            accent: color(&c.accent, &f.accent),
            user: color(&c.user, &f.user),
            add: color(&c.add, &f.add),
            remove: color(&c.remove, &f.remove),
        }
    }
}
pub(crate) fn parse_hex(value: &str) -> Option<Color> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(Color::Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_hex_colors() {
        assert!(ThemeConfig::default().validate());
        assert!(parse_hex("#12aBcF").is_some());
        assert!(parse_hex("nope").is_none());
    }

    #[test]
    fn background_and_surface_may_be_transparent() {
        let mut config = ThemeConfig::default();
        config.theme = ThemeMode::Custom;
        config.background = "transparent".into();
        config.surface = "Transparent".into();
        assert!(config.validate());
        let theme = Theme::from_config(&config);
        assert_eq!(theme.background, Color::Reset);
        assert_eq!(theme.surface, Color::Reset);
        config.text = "transparent".into();
        assert!(!config.validate());
    }

    #[test]
    fn terminal_theme_uses_terminal_palette_colors() {
        let mut config = ThemeConfig::default();
        config.theme = ThemeMode::Terminal;
        let theme = Theme::from_config(&config);
        assert_eq!(theme.background, Color::Reset);
        assert_eq!(theme.surface, Color::Black);
        assert_eq!(theme.accent, Color::LightMagenta);
        assert_eq!(theme.user, Color::LightCyan);
        assert_eq!(theme.add, Color::LightGreen);
        assert_eq!(theme.remove, Color::LightRed);
    }

    #[test]
    fn legacy_configs_keep_their_custom_colors() {
        let config: ThemeConfig = serde_json::from_str(r##"{"accent":"#123456"}"##).unwrap();
        assert_eq!(config.theme, ThemeMode::Custom);
        assert!(config.work_activity_panel);
        assert_eq!(
            Theme::from_config(&config).accent,
            Color::Rgb(0x12, 0x34, 0x56)
        );
        assert_eq!(ThemeConfig::default().theme, ThemeMode::Terminal);
    }

    #[test]
    fn add_and_remove_colors_work_for_named_custom_and_legacy_themes() {
        let mut custom = ThemeConfig::default();
        custom.theme = ThemeMode::Custom;
        custom.set(7, "#228844".into());
        custom.set(8, "#CC3344".into());
        assert_eq!(COLOR_NAMES.len(), custom.values().len());
        assert!(custom.validate());
        let colors = Theme::from_config(&custom);
        assert_eq!(colors.add, Color::Rgb(0x22, 0x88, 0x44));
        assert_eq!(colors.remove, Color::Rgb(0xCC, 0x33, 0x44));

        let old: ThemeConfig = serde_json::from_str(r##"{"theme":"custom"}"##).unwrap();
        let old_colors = Theme::from_config(&old);
        assert_eq!(
            old_colors.add,
            parse_hex(&ThemeConfig::default().add).unwrap()
        );
        assert_eq!(
            old_colors.remove,
            parse_hex(&ThemeConfig::default().remove).unwrap()
        );
        for mode in [
            ThemeMode::RecaDark,
            ThemeMode::Gruvbox,
            ThemeMode::Catppuccin,
            ThemeMode::Nord,
            ThemeMode::RecaLight,
        ] {
            let mut config = ThemeConfig::default();
            config.theme = mode;
            let theme = Theme::from_config(&config);
            assert!(matches!(theme.add, Color::Rgb(_, _, _)));
            assert!(matches!(theme.remove, Color::Rgb(_, _, _)));
        }
    }
}
