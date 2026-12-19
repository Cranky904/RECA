use super::{
    render,
    session::{Session, listing_from},
};
use anyhow::{Result, bail};
use crossterm::{
    cursor,
    event::{
        DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyCode, KeyEventKind,
        KeyModifiers, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute, terminal,
};
use futures_util::StreamExt;
use std::io::{self, IsTerminal, Write};

struct Raw;
impl Raw {
    fn start() -> Result<Self> {
        terminal::enable_raw_mode()?;
        let raw = Self;
        execute!(
            io::stderr(),
            EnableBracketedPaste,
            PushKeyboardEnhancementFlags(
                KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                    | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
            )
        )?;
        Ok(raw)
    }
}
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(
            io::stderr(),
            DisableBracketedPaste,
            PopKeyboardEnhancementFlags,
            cursor::Show
        );
    }
}
pub async fn select(
    sessions: &[Session],
    input: &mut Option<EventStream>,
) -> Result<Option<Session>> {
    if sessions.is_empty() {
        bail!("no saved sessions are available")
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Ok(Some(sessions[0].clone()));
    }
    let _raw = Raw::start()?;
    let events = input
        .as_mut()
        .ok_or_else(|| anyhow::anyhow!("interactive terminal input unavailable"))?;
    let mut selected: usize = 0;
    let mut digits = String::new();
    let mut rows = 0;
    loop {
        let count = (super::presentation::terminal_size().1.saturating_sub(5) as usize / 2).max(1);
        let start = selected.saturating_sub(count - 1);
        let view = &sessions[start..(start + count).min(sessions.len())];
        let text = listing_from(view, start)
            .lines()
            .enumerate()
            .map(|(i, line)| {
                format!(
                    "{} {}",
                    if i / 2 == selected - start {
                        "›"
                    } else {
                        " "
                    },
                    line
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        redraw(
            &format!("Resume session (arrows/number, Enter, Esc)\n{text}\nNumber: {digits}"),
            &mut rows,
        )?;
        match events.next().await {
            Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Esc => {
                    finish();
                    return Ok(None);
                }
                KeyCode::Up => selected = selected.saturating_sub(1),
                KeyCode::Down => selected = (selected + 1).min(sessions.len() - 1),
                KeyCode::Char(c) if c.is_ascii_digit() => {
                    digits.push(c);
                    if let Ok(n) = digits.parse::<usize>()
                        && (1..=sessions.len()).contains(&n)
                    {
                        selected = n - 1
                    }
                }
                KeyCode::Backspace => {
                    digits.pop();
                }
                KeyCode::Enter => {
                    finish();
                    return Ok(Some(sessions[selected].clone()));
                }
                _ => {}
            },
            Some(Ok(Event::Resize(..))) => {}
            None => return Ok(None),
            _ => {}
        }
    }
}
fn redraw(text: &str, rows: &mut usize) -> Result<()> {
    let mut out = io::stderr().lock();
    if *rows > 1 {
        write!(out, "\r\x1b[{}A", *rows - 1)?
    }
    write!(out, "\r\x1b[J{}", text.replace('\n', "\r\n"))?;
    out.flush()?;
    let width = (super::presentation::terminal_size().0 as usize).max(1);
    *rows = text
        .split('\n')
        .map(|line| {
            unicode_width::UnicodeWidthStr::width(render::safe_text(line).as_str())
                .div_ceil(width)
                .max(1)
        })
        .sum();
    Ok(())
}
fn finish() {
    let _ = write!(io::stderr(), "\r\n");
}
/// The renderer owns raw mode during a turn. Never spawn another input reader
/// or accept pasted text as an approval. Non-interactive input fails closed.
pub async fn confirm(input: &mut Option<EventStream>) -> Result<bool> {
    let Some(events) = input.as_mut() else {
        return Ok(false);
    };
    loop {
        let event = tokio::select! {
            event=events.next()=>event,
            _=tokio::signal::ctrl_c()=>bail!("computer action cancelled"),
        };
        let Some(event) = event else {
            return Ok(false);
        };
        if let Event::Key(key) = event? {
            if key.kind == KeyEventKind::Release {
                continue;
            }
            if key.code == KeyCode::Esc
                || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
            {
                bail!("computer action cancelled");
            }
            match key.code {
                KeyCode::Char('y' | 'Y')
                    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
                {
                    return Ok(true);
                }
                KeyCode::Char('n' | 'N') | KeyCode::Enter => return Ok(false),
                _ => {}
            }
        }
    }
}
pub async fn prompt(
    workspace: &std::path::Path,
    settings: &super::presentation::Settings,
    history: &[String],
    events: &mut EventStream,
) -> Result<Option<String>> {
    let _raw = Raw::start()?;
    let mut input = String::new();
    let mut index = history.len();
    let mut rows = 0;
    let prefix = super::presentation::shell_prompt(workspace, settings);
    loop {
        redraw(&format!("{prefix}{input}"), &mut rows)?;
        match events.next().await {
            Some(Ok(Event::Paste(text))) => input.push_str(&render::safe_text(&text)),
            Some(Ok(Event::Key(key))) if key.kind != KeyEventKind::Release => match key.code {
                KeyCode::Char('c') | KeyCode::Char('d')
                    if key.modifiers.contains(KeyModifiers::CONTROL) =>
                {
                    finish();
                    return Ok(None);
                }
                KeyCode::Esc => input.clear(),
                KeyCode::Enter
                    if key
                        .modifiers
                        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT) =>
                {
                    input.push('\n')
                }
                KeyCode::Enter => {
                    finish();
                    return Ok(Some(input));
                }
                KeyCode::Backspace => {
                    use unicode_segmentation::UnicodeSegmentation;
                    if let Some((index, _)) = input.grapheme_indices(true).next_back() {
                        input.truncate(index);
                    }
                }
                KeyCode::Up => {
                    index = index.saturating_sub(1);
                    input = history.get(index).cloned().unwrap_or_default();
                }
                KeyCode::Down => {
                    index = (index + 1).min(history.len());
                    input = history.get(index).cloned().unwrap_or_default();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
                _ => {}
            },
            None => return Ok(None),
            _ => {}
        }
    }
}
pub const HELP: &str = "Enter sends; Shift+Enter/Alt+Enter adds a line; ↑/↓ recalls prompts.\n/compact: compact context; /status: provider context usage; /sessions: choose a saved session; /help; /exit.\nPermissions come from this invocation's flags, even after resume.";
