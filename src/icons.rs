use crate::theme::{IconStyle, ThemeConfig};

#[derive(Debug, Clone, Copy)]
pub struct Icons {
    style: IconStyle,
}

pub fn nerd_font_available() -> bool {
    ["RECA_NERD_FONT", "NERD_FONT", "NERD_FONT_VERSION"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .any(|value| {
            let value = value.trim().to_ascii_lowercase();
            !value.is_empty() && !matches!(value.as_str(), "0" | "false" | "no" | "off")
        })
}

impl Icons {
    #[cfg(test)]
    pub fn for_style(style: IconStyle) -> Self {
        Self { style }
    }

    pub fn from_config(config: &ThemeConfig) -> Self {
        Self {
            style: config.icon_style,
        }
    }
    pub fn is_nerd_font(self) -> bool {
        self.style == IconStyle::NerdFont
    }
    pub fn is_none(self) -> bool {
        self.style == IconStyle::None
    }
    pub fn decorate(self, icon: &str, text: &str) -> String {
        if icon.is_empty() {
            text.to_owned()
        } else {
            format!("{icon} {text}")
        }
    }

    fn select(self, unicode: &'static str, nerd: &'static str) -> &'static str {
        match self.style {
            IconStyle::None => "",
            IconStyle::Unicode => unicode,
            IconStyle::NerdFont => nerd,
        }
    }

    pub fn task_pending(self) -> &'static str {
        self.select("○", "󰄱")
    }
    pub fn active(self) -> &'static str {
        self.select("●", "󰄬")
    }
    pub fn pinned(self) -> &'static str {
        self.select("★", "󰐃")
    }
    pub fn task_active(self) -> &'static str {
        self.select("→", "󰁕")
    }
    pub fn success(self) -> &'static str {
        self.select("✓", "󰄬")
    }
    pub fn error(self) -> &'static str {
        self.select("✗", "󰅖")
    }
    pub fn warning(self) -> &'static str {
        self.select("!", "󰀪")
    }
    pub fn info(self) -> &'static str {
        self.select("ℹ", "󰋽")
    }
    pub fn collapsed(self) -> &'static str {
        self.select("▸", "󰅂")
    }
    pub fn expanded(self) -> &'static str {
        self.select("▾", "󰅀")
    }
    pub fn tool(self) -> &'static str {
        self.select("◇", "󰒓")
    }
    pub fn search(self) -> &'static str {
        self.select("⌕", "󰍉")
    }
    pub fn settings(self) -> &'static str {
        self.select("⚙", "󰒓")
    }
    pub fn new_chat(self) -> &'static str {
        self.select("＋", "󰐕")
    }
    pub fn wait(self) -> &'static str {
        self.select("⏳", "󰔛")
    }
    pub fn file(self) -> &'static str {
        self.select("▱", "󰈙")
    }
    pub fn image(self) -> &'static str {
        self.select("▧", "󰋩")
    }
    pub fn audio(self) -> &'static str {
        self.select("♫", "󰎈")
    }
    pub fn pause(self) -> &'static str {
        self.select("Ⅱ", "󰏤")
    }
    pub fn memory(self) -> &'static str {
        self.select("◉", "󰍛")
    }
    pub fn recall(self) -> &'static str {
        self.select("↶", "󰑐")
    }
    pub fn reasoning(self) -> &'static str {
        self.select("∴", "󰧑")
    }
    pub fn provider_settings(self) -> &'static str {
        self.select("◎", "󰒍")
    }
    pub fn models(self) -> &'static str {
        self.select("◇", "󰚩")
    }
    pub fn presets(self) -> &'static str {
        self.select("▦", "󰆼")
    }
    pub fn changelog(self) -> &'static str {
        self.select("≣", "󰂚")
    }
    pub fn copy(self) -> &'static str {
        self.select("⧉", "󰆏")
    }
    pub fn save(self) -> &'static str {
        self.select("↓", "󰆓")
    }
    pub fn run(self) -> &'static str {
        self.select("▶", "󰐊")
    }
    pub fn spinner(self, frame: usize) -> &'static str {
        const UNICODE: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
        const NERD: [&str; 7] = [
            "\u{ee06}", "\u{ee07}", "\u{ee08}", "\u{ee09}", "\u{ee0a}", "\u{ee0b}", "\u{ee06}",
        ];
        match self.style {
            IconStyle::None => "",
            IconStyle::Unicode => UNICODE[frame % UNICODE.len()],
            IconStyle::NerdFont => NERD[frame % NERD.len()],
        }
    }

    pub fn provider(self, model_id: &str) -> &'static str {
        if !self.is_nerd_font() {
            return "";
        }
        let lower = model_id.to_ascii_lowercase();
        match lower.split('/').next().unwrap_or("") {
            "openai" | "codex" => "\u{ec81}",
            "google" => "\u{e7f0}",
            "microsoft" => "",
            "meta-llama" | "meta" => "󰟤",
            "moonshotai" | "moonshot" => "󰽥",
            "openrouter" => "󰒍",
            "anthropic" => "\u{ec82}",
            "mistralai" | "deepseek" | "qwen" | "alibaba" | "z-ai" | "x-ai" => "󰚩",
            _ => "󰚩",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_three_styles_have_expected_semantics() {
        let none = Icons::for_style(IconStyle::None);
        let unicode = Icons::for_style(IconStyle::Unicode);
        let nerd = Icons::for_style(IconStyle::NerdFont);
        assert_eq!(none.success(), "");
        assert_eq!(none.spinner(0), "");
        assert_eq!(unicode.task_pending(), "○");
        assert_eq!(unicode.changelog(), "≣");
        assert_eq!(unicode.spinner(0), "⠋");
        assert_eq!(nerd.provider("openai/gpt"), "\u{ec81}");
        assert_eq!(nerd.provider("anthropic/claude"), "\u{ec82}");
        assert_eq!(nerd.provider("google/gemini"), "\u{e7f0}");
        assert_eq!(
            (0..7).map(|frame| nerd.spinner(frame)).collect::<Vec<_>>(),
            vec![
                "\u{ee06}", "\u{ee07}", "\u{ee08}", "\u{ee09}", "\u{ee0a}", "\u{ee0b}", "\u{ee06}"
            ]
        );
        assert_eq!(nerd.spinner(7), nerd.spinner(0));
        assert!(!nerd.changelog().is_empty());
        assert!(!nerd.success().is_empty());
    }
}
