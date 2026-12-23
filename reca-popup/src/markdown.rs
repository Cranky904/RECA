//! Markdown in replies: parsed into one run of text plus styled ranges, so
//! the bubble still lays out, measures and scrolls a single text element.

use rune::{Color, El, Span, rich};
use rune_markdown::{Event, Options, Parser, Tag, TagEnd};

const BOLD: f32 = 700.0;
/// Inline code and code blocks, a little smaller than the 14 px around them.
const CODE_SIZE: f32 = 13.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rich {
    pub text: String,
    spans: Vec<Span>,
    strikes: Vec<(usize, usize)>,
}

impl Rich {
    /// Text to show exactly as it is (errors, which may contain any symbol).
    pub fn plain(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            ..Self::default()
        }
    }

    pub fn parse(source: &str) -> Self {
        let options = Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_TABLES
            | Options::ENABLE_GFM;
        let mut writer = Writer::default();
        for event in Parser::new_ext(source, options) {
            writer.event(event);
        }
        writer.finish()
    }

    /// The same layout with nothing that would show: `color` hides the
    /// letters, but not the fill behind code.
    pub fn invisible(&self) -> El {
        let mut spans = self.spans.clone();
        for span in &mut spans {
            span.bg = None;
        }
        rich(self.text.clone(), spans).color(Color::TRANSPARENT)
    }

    pub fn element(&self) -> El {
        rich(self.text.clone(), self.spans.clone())
            .strikes(self.strikes.iter().map(|(start, end)| (*start, *end, None)))
    }
}

#[derive(Default)]
struct Writer {
    rich: Rich,
    /// Where the open bold, italic and struck ranges start.
    open: Vec<usize>,
    /// The open lists, outermost first: the next number, or a bullet.
    lists: Vec<Option<u64>>,
    /// A list marker was just written; the item's text goes right after it.
    after_marker: bool,
    in_code: bool,
    cells: usize,
}

impl Writer {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) => self.push(&text),
            Event::Code(text) => {
                let start = self.rich.text.len();
                self.push(&text);
                self.span(start, |span| {
                    let mut span = span.mono().size(CODE_SIZE);
                    span.bg = Some(Color::WHITE.alpha(0.11));
                    span.bg_pad = 2.0;
                    span
                });
            }
            Event::InlineMath(text) | Event::DisplayMath(text) => self.push(&text),
            Event::FootnoteReference(text) => self.push(&format!("[{text}]")),
            Event::SoftBreak | Event::HardBreak => self.push("\n"),
            Event::Rule => {
                self.new_line();
                self.push("———");
            }
            Event::TaskListMarker(done) => {
                // The box stands in for the bullet.
                if self.after_marker && self.rich.text.ends_with("• ") {
                    self.rich.text.truncate(self.rich.text.len() - "• ".len());
                }
                self.push(if done { "☑ " } else { "☐ " });
            }
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph
            | Tag::HtmlBlock
            | Tag::BlockQuote(_)
            | Tag::Table(_)
            | Tag::FootnoteDefinition(_) => self.new_line(),
            Tag::Heading { .. } => {
                self.new_line();
                self.open.push(self.rich.text.len());
            }
            Tag::CodeBlock(_) => {
                self.new_line();
                self.in_code = true;
                self.open.push(self.rich.text.len());
            }
            Tag::List(first) => self.lists.push(first),
            Tag::Item => {
                self.new_line();
                let indent = "    ".repeat(self.lists.len().saturating_sub(1));
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{}. ", *number - 1)
                    }
                    _ => "• ".to_owned(),
                };
                self.push(&format!("{indent}{marker}"));
                self.after_marker = true;
            }
            Tag::TableHead => {
                self.new_line();
                self.cells = 0;
                self.open.push(self.rich.text.len());
            }
            Tag::TableRow => {
                self.new_line();
                self.cells = 0;
            }
            Tag::TableCell => {
                if self.cells > 0 {
                    self.push("  ·  ");
                }
                self.cells += 1;
            }
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough => {
                self.open.push(self.rich.text.len())
            }
            // Nothing in the bubble can be opened: the words are enough.
            Tag::Link { .. } | Tag::Image { .. } => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Strong | TagEnd::Heading(_) | TagEnd::TableHead => {
                let start = self.open.pop().unwrap_or_default();
                self.span(start, |span| span.weight(BOLD));
            }
            TagEnd::Emphasis => {
                let start = self.open.pop().unwrap_or_default();
                self.span(start, Span::italic);
            }
            TagEnd::Strikethrough => {
                let start = self.open.pop().unwrap_or_default();
                self.rich.strikes.push((start, self.rich.text.len()));
            }
            TagEnd::CodeBlock => {
                self.in_code = false;
                let start = self.open.pop().unwrap_or_default();
                let end = self.rich.text.trim_end_matches('\n').len().max(start);
                self.rich.text.truncate(end);
                self.span(start, |span| span.mono().size(CODE_SIZE));
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            // An empty item still ends its line.
            TagEnd::Item => self.after_marker = false,
            _ => {}
        }
    }

    fn push(&mut self, text: &str) {
        self.rich.text.push_str(text);
        self.after_marker = false;
    }

    /// Blocks start on a line of their own, except right after a list marker.
    fn new_line(&mut self) {
        let text = &self.rich.text;
        if !self.after_marker && !text.is_empty() && !text.ends_with('\n') {
            self.rich.text.push('\n');
        }
    }

    fn span(&mut self, start: usize, style: impl FnOnce(Span) -> Span) {
        let end = self.rich.text.len();
        if start < end {
            self.rich.spans.push(style(Span::new(start, end)));
        }
    }

    fn finish(mut self) -> Rich {
        let end = self.rich.text.trim_end().len();
        self.rich.text.truncate(end);
        for span in &mut self.rich.spans {
            span.end = span.end.min(end as u32);
        }
        self.rich.spans.retain(|span| span.start < span.end);
        for strike in &mut self.rich.strikes {
            strike.1 = strike.1.min(end);
        }
        self.rich.strikes.retain(|(start, end)| start < end);
        self.rich.keep_kaomoji_whole();
        self.rich
    }
}

/// Forbids a line break where it stands, and shows nothing.
const JOINER: char = '\u{2060}';
const NO_BREAK_SPACE: char = '\u{a0}';

/// Byte ranges of kaomoji like `(・ω・)` or `ヽ( ◕ω◕ )ﾉ`: a short bracket with
/// symbols but no Latin letters or digits, and whatever hugs it.
fn kaomoji(text: &str) -> Vec<(usize, usize)> {
    const LONGEST: usize = 16;
    const ARMS: usize = 3;
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find('(').map(|at| from + at) {
        from = open + 1;
        let inside = &text[open + 1..];
        let Some(length) = inside
            .char_indices()
            .take(LONGEST)
            .find_map(|(at, c)| (c == ')').then_some(at))
        else {
            continue;
        };
        let face = &inside[..length];
        if face
            .chars()
            .any(|c| c.is_ascii_alphanumeric() || matches!(c, '(' | '\n'))
            || !face.chars().any(|c| !c.is_ascii() && !c.is_alphanumeric())
        {
            continue;
        }
        let hugs = |c: &char| !c.is_ascii() && !c.is_whitespace();
        let before = text[..open].chars().rev().take(ARMS).take_while(hugs);
        let start = open - before.map(char::len_utf8).sum::<usize>();
        let close = open + 1 + length + 1;
        let after = text[close..].chars().take(ARMS).take_while(hugs);
        let end = close + after.map(char::len_utf8).sum::<usize>();
        found.push((start, end));
        from = end;
    }
    found
}

/// Whether `c` may belong to the character before it (accents, emoji parts,
/// vowel signs), so that nothing can go in between.
fn attaches(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}' | '\u{590}'..='\u{109f}'
        | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{200d}'
        | '\u{20d0}'..='\u{20ff}' | '\u{3099}'..='\u{309a}' | '\u{fe00}'..='\u{fe0f}'
        | '\u{fe20}'..='\u{fe2f}' | '\u{1f3fb}'..='\u{1f3ff}')
}

impl Rich {
    /// Lines could otherwise break in the middle of a face.
    fn keep_kaomoji_whole(&mut self) {
        let mut faces = kaomoji(&self.text);
        // Code shows exactly what it is.
        faces.retain(|(start, end)| {
            !self
                .spans
                .iter()
                .any(|span| span.mono && (span.start as usize) < *end && *start < span.end as usize)
        });
        if faces.is_empty() {
            return;
        }
        let mut text = String::with_capacity(self.text.len() + faces.len() * 32);
        // Where each old byte offset went, to move the styled ranges along.
        let mut moved = vec![0; self.text.len() + 1];
        let mut previous = None;
        for (at, c) in self.text.char_indices() {
            let face = faces
                .iter()
                .any(|(start, end)| (*start..*end).contains(&at));
            let inside = face && !faces.iter().any(|(start, _)| *start == at);
            if inside && !attaches(c) && previous != Some('\u{200d}') {
                text.push(JOINER);
            }
            moved[at] = text.len();
            text.push(if face && c == ' ' { NO_BREAK_SPACE } else { c });
            previous = Some(c);
        }
        moved[self.text.len()] = text.len();
        for span in &mut self.spans {
            span.start = moved[span.start as usize] as u32;
            span.end = moved[span.end as usize] as u32;
        }
        for (start, end) in &mut self.strikes {
            (*start, *end) = (moved[*start], moved[*end]);
        }
        self.text = text;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(source: &str) -> String {
        Rich::parse(source).text
    }

    #[test]
    fn inline_styles_become_spans() {
        let rich = Rich::parse("**Done.** Opened `fire*fox*` *now*, ~~later~~.");
        assert_eq!(rich.text, "Done. Opened fire*fox* now, later.");
        let styled = |test: fn(&Span) -> bool| -> Vec<&str> {
            let spans = rich.spans.iter().filter(|span| test(span));
            spans
                .map(|span| &rich.text[span.start as usize..span.end as usize])
                .collect()
        };
        assert_eq!(styled(|span| span.weight.is_some()), ["Done."]);
        assert_eq!(styled(|span| span.mono), ["fire*fox*"]);
        assert_eq!(styled(|span| span.italic), ["now"]);
        let (start, end) = rich.strikes[0];
        assert_eq!(&rich.text[start..end], "later");
    }

    #[test]
    fn blocks_lay_out_as_lines() {
        assert_eq!(text("One\ntwo\n\nthree"), "One\ntwo\nthree");
        assert_eq!(
            text("Things:\n- a\n  - b\n- c\n\n3. x\n4. y"),
            "Things:\n• a\n    • b\n• c\n3. x\n4. y"
        );
        assert_eq!(text("- [x] did\n- [ ] do"), "☑ did\n☐ do");
        assert_eq!(text("# Big\nsmall"), "Big\nsmall");
        assert_eq!(
            text("Run:\n```sh\nls -l\n\ndf\n```\nok"),
            "Run:\nls -l\n\ndf\nok"
        );
        assert_eq!(text("|a|b|\n|-|-|\n|1|2|"), "a  ·  b\n1  ·  2");
        assert_eq!(text("[site](https://x.y) **"), "site **");
    }

    #[test]
    fn kaomoji_stay_on_one_line() {
        let joined = text("Hi! ( ・ω・ )");
        assert_eq!(
            joined,
            "Hi! (\u{2060}\u{a0}\u{2060}・\u{2060}ω\u{2060}・\u{2060}\u{a0}\u{2060})"
        );
        let faces = |source: &str| -> Vec<String> {
            let ranges = kaomoji(source).into_iter();
            ranges.map(|(a, b)| source[a..b].to_owned()).collect()
        };
        assert_eq!(faces("a ヽ(・∀・)ﾉ b (◕ω◕)"), ["ヽ(・∀・)ﾉ", "(◕ω◕)"]);
        assert!(faces("It's cold (4°C) (see note) (日本) (").is_empty());
        // Accents stay on their letters, code and styles on theirs.
        assert!(text("(•̀ᴗ•́)").contains("•\u{300}"));
        assert_eq!(text("`(・ω・)`"), "(・ω・)");
        let rich = Rich::parse("(・ω・) **bold** ~~gone~~");
        let span = &rich.spans[0];
        assert_eq!(&rich.text[span.start as usize..span.end as usize], "bold");
        let (start, end) = rich.strikes[0];
        assert_eq!(&rich.text[start..end], "gone");
    }

    #[test]
    fn ordinary_replies_stay_as_they_are() {
        for plain in [
            "Done. Opened Firefox on workspace 2.",
            "It's 4°C, snake_case_name and 2 * 3 * 4 = 24.",
            "日本語 ✨ → ok",
            "",
        ] {
            assert_eq!(Rich::parse(plain), Rich::plain(plain));
        }
        assert_eq!(Rich::plain("a *b*").text, "a *b*");
    }
}
