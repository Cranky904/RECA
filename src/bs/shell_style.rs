//! Display-only Fish-like lexical highlighting. Never parses for execution,
//! checks command availability, expands variables, or calls a shell.
use super::render::{Palette, safe_text};

pub fn highlight(text: &str, palette: Palette, fictional: bool) -> String {
    let text = safe_text(text);
    if !palette.enabled() {
        return text;
    }
    let mut output = String::new();
    let mut offset = 0;
    let mut command = true;
    while offset < text.len() {
        let rest = &text[offset..];
        let ch = rest.chars().next().unwrap();
        let (end, style) = if ch.is_whitespace() {
            let len: usize = rest
                .chars()
                .take_while(|c| c.is_whitespace())
                .map(char::len_utf8)
                .sum();
            if rest[..len].contains('\n') {
                command = true;
            }
            (offset + len, None)
        } else if ch == '#' {
            (offset + rest.find('\n').unwrap_or(rest.len()), Some("90"))
        } else if matches!(ch, ';' | '|' | '&' | '<' | '>') {
            let len: usize = rest
                .chars()
                .take_while(|c| matches!(c, ';' | '|' | '&' | '<' | '>'))
                .map(char::len_utf8)
                .sum();
            if matches!(ch, ';' | '|' | '&') {
                command = true;
            }
            (offset + len, Some("36"))
        } else if matches!(ch, '\'' | '"') {
            let mut len = ch.len_utf8();
            let mut chars = rest[ch.len_utf8()..].chars();
            while let Some(next) = chars.next() {
                len += next.len_utf8();
                if next == '\\' && ch == '"' {
                    if let Some(escaped) = chars.next() {
                        len += escaped.len_utf8();
                    }
                } else if next == ch {
                    break;
                }
            }
            command = false;
            (offset + len, Some("33"))
        } else {
            let mut len = 0;
            let mut chars = rest.chars().peekable();
            while let Some(next) = chars.peek().copied() {
                if next.is_whitespace() || matches!(next, ';' | '|' | '&' | '<' | '>' | '\'' | '"')
                {
                    break;
                }
                chars.next();
                len += next.len_utf8();
                if next == '\\'
                    && let Some(escaped) = chars.next()
                {
                    len += escaped.len_utf8();
                }
            }
            let word = &rest[..len];
            let style = if command {
                if fictional { "31" } else { "37" }
            } else {
                "36"
            };
            command = command
                && matches!(
                    word,
                    "command" | "builtin" | "sudo" | "env" | "if" | "while" | "and" | "or" | "not"
                );
            (offset + len, Some(style))
        };
        let token = &text[offset..end];
        if let Some(style) = style {
            output.push_str(&palette.style(style, token));
        } else {
            output.push_str(token);
        }
        offset = end;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn highlighting_preserves_every_byte_and_never_evaluates_syntax() {
        for text in [
            "cargo check --offline",
            "echo '界 👩‍💻' | rg \"árvíz\"; echo $HOME # note\n",
            "why $(touch /never-execute) `rm /never-execute`",
            "printf escaped\\ space",
            "echo \"unfinished",
        ] {
            let highlighted = highlight(text, Palette::Truecolor, false);
            assert_eq!(safe_text(&highlighted), text);
            assert_eq!(highlight(text, Palette::None, false), text);
        }
        let command = highlight("cargo check --offline", Palette::Truecolor, false);
        assert!(command.contains("\x1b[37mcargo\x1b[0m"));
        assert!(command.contains("\x1b[36mcheck\x1b[0m"));
        assert!(command.contains("\x1b[36m--offline\x1b[0m"));
        assert!(highlight("why tests", Palette::Ansi, true).starts_with("\x1b[31mwhy\x1b[0m"));
    }
}
