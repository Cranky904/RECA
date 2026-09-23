use crate::theme::Theme;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
};
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::{Mutex, OnceLock},
};
use syntect::{
    easy::HighlightLines,
    highlighting::ThemeSet,
    parsing::{SyntaxReference, SyntaxSet},
    util::LinesWithEndings,
};
use tui_markdown::{Options, StyleSheet, from_str_with_options};
use unicode_width::UnicodeWidthStr;

#[derive(Clone)]
struct RecaMarkdownStyle {
    text: Color,
    muted: Color,
    accent: Color,
    surface: Color,
    user: Color,
}

impl StyleSheet for RecaMarkdownStyle {
    fn heading(&self, level: u8) -> Style {
        let style = Style::default()
            .fg(self.accent)
            .add_modifier(Modifier::BOLD);
        if level == 1 {
            style.add_modifier(Modifier::UNDERLINED)
        } else {
            style
        }
    }
    fn heading_marker(&self, _level: u8) -> &str {
        ""
    }
    fn code(&self) -> Style {
        Style::default().fg(self.text).bg(self.surface)
    }
    fn link(&self) -> Style {
        Style::default()
            .fg(self.accent)
            .add_modifier(Modifier::UNDERLINED)
    }
    fn blockquote(&self) -> Style {
        Style::default()
            .fg(self.muted)
            .add_modifier(Modifier::ITALIC)
    }
    fn table_header(&self) -> Style {
        Style::default()
            .fg(self.accent)
            .add_modifier(Modifier::BOLD)
    }
    fn table_cell(&self) -> Style {
        Style::default().fg(self.text)
    }
    fn math_inline(&self) -> Style {
        Style::default()
            .fg(self.user)
            .add_modifier(Modifier::ITALIC)
    }
    fn math_display(&self) -> Style {
        Style::default().fg(self.user)
    }
}

pub fn render<'a>(source: &'a str, theme: &Theme) -> Text<'a> {
    let options = Options::new(RecaMarkdownStyle {
        text: theme.text,
        muted: theme.muted,
        accent: theme.accent,
        surface: theme.surface_high,
        user: theme.user,
    });
    from_str_with_options(source, &options).style(Style::default().fg(theme.text))
}

#[derive(Debug, Clone)]
pub struct CodeBlock {
    pub start_line: usize,
    pub end_line: usize,
    pub language: String,
}

#[derive(Clone)]
pub struct RenderedMarkdown {
    pub lines: Vec<Line<'static>>,
    pub code_blocks: Vec<CodeBlock>,
}

pub fn render_structured(source: &str, theme: &Theme, width: u16) -> RenderedMarkdown {
    static CACHE: OnceLock<Mutex<HashMap<(u64, u16), RenderedMarkdown>>> = OnceLock::new();
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    theme.background.hash(&mut hasher);
    theme.surface.hash(&mut hasher);
    theme.surface_high.hash(&mut hasher);
    theme.text.hash(&mut hasher);
    theme.muted.hash(&mut hasher);
    theme.accent.hash(&mut hasher);
    theme.user.hash(&mut hasher);
    let key = (hasher.finish(), width);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(rendered) = cache.lock().unwrap().get(&key).cloned() {
        return rendered;
    }
    let rendered = render_structured_uncached(source, theme, width);
    let mut cache = cache.lock().unwrap();
    if cache.len() >= 128 {
        cache.clear();
    }
    cache.insert(key, rendered.clone());
    rendered
}

fn render_structured_uncached(source: &str, theme: &Theme, width: u16) -> RenderedMarkdown {
    let mut output = Vec::new();
    let mut blocks = Vec::new();
    let mut prose = String::new();
    let mut language = None;
    let mut code = String::new();

    for line in source.split_inclusive('\n') {
        let without_newline = line.trim_end_matches(['\r', '\n']);
        if let Some(info) = without_newline.strip_prefix("```") {
            if language.is_none() {
                append_prose(&mut output, &prose, theme, width);
                prose.clear();
                language = Some(info.trim().to_owned());
            } else {
                let language = language.take().unwrap_or_default();
                let start_line = output.len();
                output.extend(render_code_block(&code, &language, theme, width));
                blocks.push(CodeBlock {
                    start_line,
                    end_line: output.len(),
                    language,
                });
                code.clear();
            }
        } else if language.is_some() {
            code.push_str(line);
        } else {
            prose.push_str(line);
        }
    }
    if let Some(language) = language {
        // An unclosed fence is still rendered as code instead of dropping it.
        let start_line = output.len();
        output.extend(render_code_block(&code, &language, theme, width));
        blocks.push(CodeBlock {
            start_line,
            end_line: output.len(),
            language,
        });
    } else {
        append_prose(&mut output, &prose, theme, width);
    }
    RenderedMarkdown {
        lines: output,
        code_blocks: blocks,
    }
}

fn append_prose(output: &mut Vec<Line<'static>>, source: &str, theme: &Theme, width: u16) {
    if source.is_empty() {
        return;
    }
    let lines = render(source, theme)
        .lines
        .into_iter()
        .map(|line| {
            let converted = Line::from(
                line.spans
                    .into_iter()
                    .map(|span| Span::styled(span.content.into_owned(), span.style))
                    .collect::<Vec<_>>(),
            )
            .style(line.style);
            if let Some(alignment) = line.alignment {
                converted.alignment(alignment)
            } else {
                converted
            }
        })
        .collect::<Vec<_>>();
    let _ = width;
    output.extend(lines);
}

fn split_display_width(text: &str, width: usize) -> Vec<String> {
    let mut chunks = vec![String::new()];
    let mut used = 0;
    for character in text.chars() {
        let character_width = character.to_string().width();
        if used > 0 && used + character_width > width {
            chunks.push(String::new());
            used = 0;
        }
        chunks.last_mut().unwrap().push(character);
        used += character_width;
    }
    chunks
}

#[derive(Debug, Clone, Copy)]
enum SyntaxTone {
    Text,
    Muted,
    Accent,
    User,
}

static HIGHLIGHT_CACHE: OnceLock<Mutex<HashMap<(String, String), Vec<Vec<(SyntaxTone, String)>>>>> =
    OnceLock::new();

fn highlighted_code(code: &str, language: &str) -> Vec<Vec<(SyntaxTone, String)>> {
    let key = (language.to_ascii_lowercase(), code.to_owned());
    let cache = HIGHLIGHT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(lines) = cache.lock().unwrap().get(&key).cloned() {
        return lines;
    }
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    let syntaxes = SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines);
    let themes = THEMES.get_or_init(ThemeSet::load_defaults);
    let syntax = syntax_for(syntaxes, language);
    let mut highlighter = HighlightLines::new(syntax, &themes.themes["base16-ocean.dark"]);
    let mut lines = Vec::new();
    for source_line in LinesWithEndings::from(code) {
        let source_line = source_line.trim_end_matches(['\r', '\n']);
        let spans = highlighter
            .highlight_line(source_line, syntaxes)
            .unwrap_or_else(|_| vec![(syntect::highlighting::Style::default(), source_line)]);
        lines.push(
            spans
                .into_iter()
                .map(|(style, text)| (syntax_tone(style), text.to_owned()))
                .collect(),
        );
    }
    if lines.is_empty() {
        lines.push(Vec::new());
    }
    let mut cache = cache.lock().unwrap();
    if cache.len() >= 128 {
        cache.clear();
    }
    cache.insert(key, lines.clone());
    lines
}

fn syntax_for<'a>(syntaxes: &'a SyntaxSet, language: &str) -> &'a SyntaxReference {
    let token = language.trim().to_ascii_lowercase();
    let aliases = match token.as_str() {
        "rs" => &["rust"][..],
        "py" => &["python"][..],
        "sh" | "bash" | "shell" | "fish" => &["bash", "sh", "shell-unix-generic"][..],
        "js" => &["javascript"][..],
        "ts" => &["typescript"][..],
        "yml" => &["yaml"][..],
        "c++" | "cpp" => &["cpp", "c++"][..],
        "html" => &["html", "html (basic)"][..],
        "md" => &["markdown"][..],
        _ => &[token.as_str()][..],
    };
    aliases
        .iter()
        .find_map(|alias| {
            syntaxes
                .find_syntax_by_token(alias)
                .or_else(|| syntaxes.find_syntax_by_extension(alias))
        })
        .unwrap_or_else(|| syntaxes.find_syntax_plain_text())
}

fn syntax_tone(style: syntect::highlighting::Style) -> SyntaxTone {
    use syntect::highlighting::FontStyle;
    if style.font_style.contains(FontStyle::ITALIC) {
        return SyntaxTone::Muted;
    }
    let color = style.foreground;
    if color.b > color.r.saturating_add(20) {
        SyntaxTone::Accent
    } else if color.g > color.r || color.r > color.b.saturating_add(35) {
        SyntaxTone::User
    } else {
        SyntaxTone::Text
    }
}

fn render_code_block(code: &str, language: &str, theme: &Theme, width: u16) -> Vec<Line<'static>> {
    let label = if language.is_empty() {
        "code"
    } else {
        language
    };
    let width = width.max(8) as usize;
    let actions = format!(
        "[Copy] [Save as…]{}",
        if is_runnable_language(language) {
            " [Run]"
        } else {
            ""
        }
    );
    let title = format!(" {label}  {actions} ");
    let title = if title.width() > width.saturating_sub(2) {
        format!(
            " {} ",
            split_display_width(label, width.saturating_sub(4).max(1))
                .into_iter()
                .next()
                .unwrap_or_default()
        )
    } else {
        title
    };
    let fill = width.saturating_sub(title.width() + 2);
    let mut lines = vec![Line::from(vec![
        Span::styled("╭", Style::default().fg(theme.muted)),
        Span::styled(
            title,
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{}╮", "─".repeat(fill)),
            Style::default().fg(theme.muted),
        ),
    ])];
    let content_width = width.saturating_sub(4).max(1);
    for highlighted in highlighted_code(code, language) {
        for visual_line in wrap_highlighted(highlighted, content_width) {
            let mut spans = vec![Span::styled("│ ", Style::default().fg(theme.muted))];
            let mut used = 0;
            for (tone, text) in visual_line {
                let color = match tone {
                    SyntaxTone::Text => theme.text,
                    SyntaxTone::Muted => theme.muted,
                    SyntaxTone::Accent => theme.accent,
                    SyntaxTone::User => theme.user,
                };
                used += text.width();
                spans.push(Span::styled(text, Style::default().fg(color)));
            }
            spans.push(Span::raw(
                " ".repeat(content_width.saturating_sub(used) + 1),
            ));
            spans.push(Span::styled("│", Style::default().fg(theme.muted)));
            lines.push(Line::from(spans));
        }
    }
    lines.push(Line::styled(
        format!("╰{}╯", "─".repeat(width.saturating_sub(2))),
        Style::default().fg(theme.muted),
    ));
    lines
}

fn wrap_highlighted(
    tokens: Vec<(SyntaxTone, String)>,
    width: usize,
) -> Vec<Vec<(SyntaxTone, String)>> {
    let mut rows = vec![Vec::<(SyntaxTone, String)>::new()];
    let mut used = 0;
    for (tone, text) in tokens {
        for character in text.chars() {
            let character = character.to_string();
            let character_width = character.width();
            if used > 0 && used + character_width > width {
                rows.push(Vec::new());
                used = 0;
            }
            if let Some((last_tone, last_text)) = rows.last_mut().unwrap().last_mut()
                && std::mem::discriminant(last_tone) == std::mem::discriminant(&tone)
            {
                last_text.push_str(&character);
            } else {
                rows.last_mut().unwrap().push((tone, character));
            }
            used += character_width;
        }
    }
    rows
}

pub fn is_runnable_language(language: &str) -> bool {
    matches!(
        language.trim().to_ascii_lowercase().as_str(),
        "bash" | "sh" | "shell" | "fish"
    )
}

pub fn fenced_blocks(source: &str) -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut language = None;
    let mut code = String::new();
    for line in source.split_inclusive('\n') {
        let without_newline = line.trim_end_matches(['\r', '\n']);
        if let Some(info) = without_newline.strip_prefix("```") {
            if language.is_none() {
                language = Some(info.trim().to_owned());
            } else {
                blocks.push((
                    language.take().unwrap_or_default(),
                    code.trim_end_matches('\n').to_owned(),
                ));
                code.clear();
            }
        } else if language.is_some() {
            code.push_str(line);
        }
    }
    if let Some(language) = language {
        blocks.push((language, code.trim_end_matches('\n').to_owned()));
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Theme, ThemeConfig};
    #[test]
    fn removes_markdown_delimiters_and_keeps_content() {
        let theme = Theme::from_config(&ThemeConfig::default());
        let rendered = render("# Title\n\nUse **bold** and `code`.", &theme).to_string();
        assert!(rendered.contains("Title"));
        assert!(rendered.contains("bold"));
        assert!(!rendered.contains("**"));
    }

    #[test]
    fn fenced_blocks_preserve_whitespace_and_language() {
        let theme = Theme::from_config(&ThemeConfig::default());
        let rendered = render_structured("Before\n```rust\n    let x = 1;\n```\nAfter", &theme, 80);
        assert_eq!(rendered.code_blocks[0].language, "rust");
        assert_eq!(
            fenced_blocks("Before\n```rust\n    let x = 1;\n```\nAfter")[0].1,
            "    let x = 1;"
        );
        assert!(
            rendered
                .lines
                .iter()
                .any(|line| line.to_string().contains("[Copy]"))
        );
    }

    #[test]
    fn inline_code_stays_inline_with_its_background() {
        let theme = Theme::from_config(&ThemeConfig::default());
        let rendered = render_structured("before `value` after", &theme, 80);
        assert_eq!(rendered.lines.len(), 1);
        assert_eq!(rendered.lines[0].to_string(), "before value after");
        let code = rendered.lines[0]
            .spans
            .iter()
            .find(|span| span.content == "value")
            .expect("inline code span");
        assert_eq!(code.style.bg, Some(theme.surface_high));
    }

    #[test]
    fn multiple_inline_spans_and_wrapping_remain_compact() {
        let theme = Theme::from_config(&ThemeConfig::default());
        let multiple = render_structured("Run `one` then `two`.", &theme, 80);
        assert_eq!(
            multiple.lines[0]
                .spans
                .iter()
                .filter(|span| span.style.bg == Some(theme.surface_high))
                .count(),
            2
        );
        let narrow = render_structured("prefix `weekly --help` suffix", &theme, 18);
        let paragraph = ratatui::widgets::Paragraph::new(narrow.lines)
            .wrap(ratatui::widgets::Wrap { trim: false });
        assert!(paragraph.line_count(18) >= 2);
    }

    #[test]
    fn fenced_blocks_are_coherent_and_highlight_common_languages() {
        let theme = Theme::from_config(&ThemeConfig::default());
        for (language, code) in [
            ("rust", "fn main() { let value = 1; }"),
            ("python", "def main():\n    return True"),
            ("bash", "echo \"hello\""),
        ] {
            let rendered = render_structured(&format!("```{language}\n{code}\n```"), &theme, 48);
            assert!(rendered.lines.first().unwrap().to_string().starts_with('╭'));
            assert!(rendered.lines.last().unwrap().to_string().starts_with('╰'));
            assert!(rendered.lines.iter().all(|line| line.width() == 48));
            assert!(
                rendered.lines[1..rendered.lines.len() - 1]
                    .iter()
                    .flat_map(|line| &line.spans)
                    .any(|span| span.style.fg == Some(theme.accent)
                        || span.style.fg == Some(theme.user))
            );
        }
    }

    #[test]
    fn unknown_languages_and_narrow_blocks_fall_back_safely() {
        let theme = Theme::from_config(&ThemeConfig::default());
        let rendered = render_structured(
            "```made-up-language\nindented value that wraps\n```",
            &theme,
            12,
        );
        assert!(rendered.lines.iter().all(|line| line.width() == 12));
        assert!(
            rendered
                .lines
                .iter()
                .any(|line| line.to_string().contains("indented"))
        );
    }

    #[test]
    fn highlighting_uses_terminal_and_custom_semantic_colors() {
        let terminal_config = ThemeConfig::default();
        let terminal = Theme::from_config(&terminal_config);
        let rendered = render_structured("```rust\nlet answer = 42;\n```", &terminal, 32);
        let allowed = [
            terminal.text,
            terminal.muted,
            terminal.accent,
            terminal.user,
        ];
        assert!(
            rendered
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .filter_map(|span| span.style.fg)
                .all(|color| allowed.contains(&color))
        );

        let mut custom_config = ThemeConfig::default();
        custom_config.theme = crate::theme::ThemeMode::Custom;
        let custom = Theme::from_config(&custom_config);
        let custom_rendered = render_structured("```python\nvalue = True\n```", &custom, 32);
        let custom_allowed = [custom.text, custom.muted, custom.accent, custom.user];
        assert!(
            custom_rendered
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .filter_map(|span| span.style.fg)
                .all(|color| custom_allowed.contains(&color))
        );
    }

    #[test]
    fn bundled_highlighter_recognizes_supported_language_names() {
        let syntaxes = SyntaxSet::load_defaults_newlines();
        // syntect's bundled default syntax set ships no typescript, toml, or nix
        // definitions; those names resolve to plain text. vendoring extra
        // .sublime-syntax files would be needed to support them.
        for language in [
            "rust",
            "go",
            "python",
            "bash",
            "sh",
            "fish",
            "javascript",
            "json",
            "yaml",
            "c",
            "cpp",
            "java",
            "html",
            "css",
            "markdown",
        ] {
            assert_ne!(
                syntax_for(&syntaxes, language).name,
                "Plain Text",
                "{language}"
            );
        }
        assert_eq!(
            syntax_for(&syntaxes, "definitely-unknown").name,
            "Plain Text"
        );
    }

    #[test]
    fn only_shell_fences_are_runnable() {
        assert!(is_runnable_language("bash"));
        assert!(is_runnable_language("fish"));
        assert!(!is_runnable_language("rust"));
        assert!(!is_runnable_language(""));
        assert!(fenced_blocks("inline `echo nope`").is_empty());
    }
}
