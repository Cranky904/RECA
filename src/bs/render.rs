use super::{
    Event,
    presentation::{self, ChangedFile, Settings},
};
use anyhow::Result;
use crossterm::{
    cursor,
    event::{Event as InputEvent, EventStream, KeyCode, KeyModifiers},
    execute, terminal,
};
use futures_util::StreamExt;
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Instant,
};
use syntect::{
    easy::HighlightLines,
    highlighting::{Color, Theme, ThemeSet},
    parsing::SyntaxSet,
};
use tokio::{
    sync::mpsc,
    time::{Duration, MissedTickBehavior, interval},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}
fn themes() -> &'static ThemeSet {
    static SET: OnceLock<ThemeSet> = OnceLock::new();
    SET.get_or_init(ThemeSet::load_defaults)
}
fn gruvbox() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| {
        let mut theme = themes().themes["base16-ocean.dark"].clone();
        let remap = |color: Color| {
            let hex = u32::from(color.r) * 65536 + u32::from(color.g) * 256 + u32::from(color.b);
            let mapped = match hex {
                0x65737e => 0x928374,
                0xc0c5ce => 0xebdbb2,
                0xbf616a => 0xfb4934,
                0xd08770 => 0xfe8019,
                0xebcb8b => 0xfabd2f,
                0xa3be8c => 0xb8bb26,
                0x96b5b4 => 0x8ec07c,
                0x8fa1b3 => 0x83a598,
                0xb48ead => 0xd3869b,
                _ => hex,
            };
            Color {
                r: (mapped >> 16) as u8,
                g: (mapped >> 8) as u8,
                b: mapped as u8,
                a: color.a,
            }
        };
        theme.settings.foreground = theme.settings.foreground.map(remap);
        for scope in &mut theme.scopes {
            scope.style.foreground = scope.style.foreground.map(remap);
        }
        theme
    })
}

/// Overlay a block cursor without breaking syntax tokens or graphemes.
fn visual_cursor(highlighted: &str, source: &str, offset: usize) -> String {
    let (start, length) = source
        .grapheme_indices(true)
        .nth(offset)
        .map(|(i, g)| (i, g.len()))
        .unwrap_or((source.len(), 0));
    let mut output = String::new();
    let mut rest = highlighted;
    let mut position = 0;
    while !rest.is_empty() {
        if rest.starts_with("\x1b[")
            && let Some(end) = rest.find('m')
        {
            output.push_str(&rest[..end + 1]);
            rest = &rest[end + 1..];
            continue;
        }
        let ch = rest.chars().next().unwrap();
        if position == start {
            output.push_str("\x1b[7m");
        }
        output.push(ch);
        position += ch.len_utf8();
        rest = &rest[ch.len_utf8()..];
        if length > 0 && position == start + length {
            output.push_str("\x1b[27m");
        }
    }
    if length == 0 {
        output.push_str("\x1b[7m \x1b[27m");
    }
    output
}
pub fn safe_text(s: &str) -> String {
    presentation::safe_sgr(s, false)
}
pub fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let end = s
        .grapheme_indices(true)
        .map(|(i, g)| i + g.len())
        .take_while(|i| *i <= max)
        .last()
        .unwrap_or(0);
    format!("{}\n… truncated", &s[..end])
}
#[cfg(test)]
fn file_changes(value: &serde_json::Value) -> String {
    let w = super::workspace::Workspace::new(PathBuf::new(), false);
    let changes = presentation::Changes::from_value(value, &w);
    let mut output = String::new();
    for file in changes.files {
        output.push_str(&format!(
            "{} {}\n{}\n",
            change_label(&file, changes.preview),
            file.path,
            file.diff
        ));
    }
    if output.is_empty() {
        "File change event contained no readable diff".into()
    } else {
        output
    }
}
fn change_label(file: &ChangedFile, preview: bool) -> &'static str {
    if preview {
        "Previewing"
    } else {
        match file.kind.as_str() {
            "add" => "Created",
            "delete" => "Removed",
            _ => "Editing",
        }
    }
}
pub fn display_command(command: &str) -> String {
    // Decode quoting for display only. Never evaluate substitutions or alter
    // the command carried by the runtime event / saved provider tool call.
    let words = shell_words::split(command).ok();
    let inner = words.as_ref().and_then(|words| {
        (words.len() == 3
            && Path::new(&words[0])
                .file_name()
                .is_some_and(|p| matches!(p.to_str(), Some("bash" | "sh" | "fish")))
            && matches!(words[1].as_str(), "-c" | "-lc" | "-cl"))
        .then(|| words[2].as_str())
    });
    let mut text = inner.unwrap_or(command).trim();
    if text.starts_with("export PATH=")
        && let Some((prefix, rest)) =
            unquoted_semicolon(text).map(|index| (&text[..index], &text[index + 1..]))
        && prefix.contains("/nix/store/")
        && prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/:._-='\"${} ".contains(c))
    {
        text = rest.trim_start();
    }
    truncate(&safe_text(text), 300)
}
fn unquoted_semicolon(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut chars = text.char_indices();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '\\' if quote != Some('\'') => {
                chars.next();
            }
            '\'' | '"' if quote.is_none() => quote = Some(ch),
            '\'' | '"' if quote == Some(ch) => quote = None,
            ';' if quote.is_none() => return Some(index),
            _ => {}
        }
    }
    None
}

/// Keep a split CSI/OSC/APC escape until its terminator arrives. Everything
/// except safe SGR will subsequently be removed by the normal sanitizer.
fn complete_terminal_prefix(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != 27 {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        if i == bytes.len() {
            return start;
        }
        match bytes[i] {
            b'[' => {
                i += 1;
                while i < bytes.len() && !(b'@'..=b'~').contains(&bytes[i]) {
                    i += 1;
                }
                if i == bytes.len() {
                    return start;
                }
                i += 1;
            }
            b']' | b'P' | b'_' | b'^' | b'X' => {
                i += 1;
                loop {
                    if i == bytes.len() {
                        return start;
                    }
                    if bytes[i] == 7 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 27 && bytes.get(i + 1) == Some(&b'\\') {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    text.len()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Palette {
    None,
    Ansi,
    Truecolor,
}
impl Palette {
    pub fn detect(tty: bool) -> Self {
        if !tty
            || std::env::var_os("NO_COLOR").is_some()
            || std::env::var("TERM").unwrap_or_default() == "dumb"
        {
            Self::None
        } else if std::env::var("COLORTERM")
            .is_ok_and(|t| matches!(t.as_str(), "truecolor" | "24bit"))
            || std::env::var("TERM").is_ok_and(|t| t.contains("kitty") || t.contains("direct"))
        {
            Self::Truecolor
        } else {
            Self::Ansi
        }
    }
    pub fn enabled(self) -> bool {
        self != Self::None
    }
    fn normalize(self, text: &str) -> String {
        let text = presentation::safe_sgr(text, self.enabled());
        if self != Self::Ansi {
            return text;
        }
        // Captured prompts may contain 24-bit colors even on a 16-color TTY.
        let mut output = String::new();
        let mut rest = text.as_str();
        while let Some((before, tail)) = rest.split_once("\x1b[") {
            output.push_str(before);
            let Some((params, after)) = tail.split_once('m') else {
                break;
            };
            let values: Vec<_> = params.split(';').collect();
            let mut i = 0;
            while i < values.len() {
                if i + 4 < values.len()
                    && matches!(values[i], "38" | "48")
                    && values[i + 1] == "2"
                    && let (Ok(r), Ok(g), Ok(b)) = (
                        values[i + 2].parse::<u8>(),
                        values[i + 3].parse::<u8>(),
                        values[i + 4].parse::<u8>(),
                    )
                {
                    if values[i] == "38" {
                        output.push_str(&self.rgb(r, g, b));
                    } else {
                        output.push_str("\x1b[40m");
                    }
                    i += 5;
                } else if i + 2 < values.len()
                    && matches!(values[i], "38" | "48")
                    && values[i + 1] == "5"
                    && values[i + 2].parse::<u8>().is_ok()
                {
                    // Indexed colors are one SGR instruction, not three
                    // independent codes (5 alone would enable blinking).
                    output.push_str(&format!("\x1b[{};5;{}m", values[i], values[i + 2]));
                    i += 3;
                } else {
                    output.push_str(&format!("\x1b[{}m", values[i]));
                    i += 1;
                }
            }
            rest = after;
        }
        output.push_str(rest);
        output
    }
    pub(super) fn style(self, code: &str, text: &str) -> String {
        if self.enabled() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.into()
        }
    }
    fn rgb(self, r: u8, g: u8, b: u8) -> String {
        match self {
            Self::None => String::new(),
            Self::Truecolor => format!("\x1b[38;2;{r};{g};{b}m"),
            Self::Ansi => {
                let color = if r.abs_diff(g) < 28 && g.abs_diff(b) < 28 {
                    if r > 160 { 37 } else { 90 }
                } else if b >= r && b >= g {
                    94
                } else if g >= r && g >= b {
                    32
                } else {
                    33
                };
                format!("\x1b[{color}m")
            }
        }
    }
    fn background(self, added: bool) -> &'static str {
        match (self, added) {
            (Self::None, _) => "",
            (Self::Truecolor, true) => "\x1b[48;2;20;44;30m",
            (Self::Truecolor, false) => "\x1b[48;2;52;24;28m",
            (Self::Ansi, true) => "\x1b[40;32m",
            (Self::Ansi, false) => "\x1b[40;31m",
        }
    }
}

/// Same smoothstep wave, speed and radius as RECA's animated_status_spans.
fn gradient(text: &str, elapsed: f32, width: usize, palette: Palette) -> String {
    let text = presentation::clip(text, width);
    if !palette.enabled() {
        return text;
    }
    let extent = UnicodeWidthStr::width(text.as_str()) as f32;
    let head = (elapsed / 0.14) % (extent + 8.0).max(1.0) - 4.0;
    let mut position = 0usize;
    let mut out = String::new();
    for grapheme in text.graphemes(true) {
        let linear = (1.0 - (position as f32 - head).abs() / 3.5).clamp(0.0, 1.0);
        let strength = linear * linear * (3.0 - 2.0 * linear);
        let blend = |base: f32, peak: f32| (base + (peak - base) * strength) as u8;
        out.push_str(&palette.rgb(blend(125.0, 90.0), blend(130.0, 170.0), blend(138.0, 255.0)));
        out.push_str(grapheme);
        position += UnicodeWidthStr::width(grapheme);
    }
    out.push_str("\x1b[0m");
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Theater,
    Concise,
    Final,
}
impl Mode {
    fn new(tty: bool, concise: bool, final_only: bool) -> Self {
        if final_only {
            Self::Final
        } else if concise || !tty {
            Self::Concise
        } else {
            Self::Theater
        }
    }
    fn allows(self, event: &Event) -> bool {
        match event {
            Event::Diagnostic(_) | Event::Permission(_) | Event::PermissionResolved => true,
            Event::Dialogue(_) | Event::Message(_) => self == Self::Theater,
            _ => self != Self::Final,
        }
    }
}

struct EditorScene {
    file: ChangedFile,
    started: Instant,
    phase: u8,
    rows: usize,
    size: (u16, u16),
}
pub struct Renderer {
    mode: Mode,
    tty: bool,
    palette: Palette,
    raw: bool,
    tools: usize,
    debug: bool,
    prompt: String,
    icons: String,
    shell: String,
    theme: String,
    started: Instant,
    active_drawn: bool,
    active_size: (u16, u16),
    active_icon_column: usize,
    active_icon_frame: String,
    dialogue_shown: bool,
    stopped: bool,
    awaiting_approval: bool,
    editor: Option<EditorScene>,
    output: Box<dyn Write + Send>,
    size_override: Option<(u16, u16)>,
    printed: bool,
    startup_gap_pending: bool,
    newlines: usize,
    stream_open: bool,
    pending_escape: String,
    pending_notices: Vec<String>,
    pub context: super::stats::Tracker,
}
impl Renderer {
    pub fn new(
        concise: bool,
        final_only: bool,
        debug: bool,
        workspace: PathBuf,
        settings: &Settings,
    ) -> Result<Self> {
        let tty = io::stderr().is_terminal();
        let raw = io::stdin().is_terminal() && tty;
        if raw {
            terminal::enable_raw_mode()?;
        }
        let mode = Mode::new(
            tty && std::env::var("TERM").unwrap_or_default() != "dumb",
            concise,
            final_only,
        );
        let palette = Palette::detect(tty);
        let prompt = if mode == Mode::Theater {
            presentation::shell_prompt(&workspace, settings)
        } else {
            String::new()
        };
        let shell = settings
            .shell_name
            .clone()
            .or_else(|| {
                std::env::var("SHELL").ok().and_then(|s| {
                    Path::new(&s)
                        .file_name()
                        .map(|p| p.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_else(|| "sh".into());
        let renderer = Self {
            mode,
            tty,
            palette,
            raw,
            tools: 0,
            debug,
            prompt,
            icons: presentation::prompt_icons(settings),
            shell: safe_text(&shell),
            theme: settings
                .syntax_theme
                .clone()
                .unwrap_or_else(|| "gruvbox".into()),
            started: Instant::now(),
            active_drawn: false,
            active_size: (0, 0),
            active_icon_column: 0,
            active_icon_frame: String::new(),
            dialogue_shown: false,
            stopped: false,
            awaiting_approval: false,
            editor: None,
            output: Box::new(io::stderr()),
            size_override: None,
            printed: false,
            startup_gap_pending: tty && mode == Mode::Theater,
            newlines: 0,
            stream_open: false,
            pending_escape: String::new(),
            pending_notices: Vec::new(),
            context: super::stats::Tracker::default(),
        };
        if mode == Mode::Theater {
            execute!(io::stderr(), cursor::Hide)?;
        }
        Ok(renderer)
    }
    pub async fn run(&mut self, mut rx: mpsc::Receiver<Event>) -> Result<super::stats::Tracker> {
        let mut tick = interval(Duration::from_millis(50));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                event = rx.recv() => match event { Some(event) => self.event(event)?, None => break },
                _ = tick.tick(), if self.mode == Mode::Theater && !self.stopped && !self.awaiting_approval => {
                    if self.editor.is_some() { self.editor_tick()?; } else { self.active_prompt()?; }
                },
            }
        }
        self.finish_editor()?;
        self.clear()?;
        self.finish_stream()?;
        for notice in std::mem::take(&mut self.pending_notices) {
            self.line(&self.palette.style("90", &notice))?;
        }
        // The renderer owns the separator before the final response / REPL.
        // An erased active prompt may already have reserved this blank line.
        if self.tty && self.mode != Mode::Final {
            self.newline(2)?;
        }
        Ok(self.context.clone())
    }
    fn size(&self) -> (u16, u16) {
        self.size_override
            .unwrap_or_else(presentation::terminal_size)
    }
    fn clear(&mut self) -> Result<()> {
        if self.active_drawn {
            if self.size() == self.active_size {
                write!(self.output, "\r\x1b[2K\x1b[1A\r\x1b[2K")?;
            } else {
                // Resize reflows reserved rows. Do not rewind into history.
                write!(self.output, "\r\n")?;
                self.printed = true;
                self.newlines = 1;
            }
            self.output.flush()?;
            self.active_drawn = false;
            self.active_icon_frame.clear();
        }
        Ok(())
    }
    fn begin_output(&mut self) -> Result<()> {
        if std::mem::take(&mut self.startup_gap_pending) {
            // The invoking shell / REPL has already terminated its command
            // line. Add exactly one blank separator, even before an idle frame.
            self.output.write_all(b"\r\n")?;
            self.printed = true;
            self.newlines = 2;
        }
        Ok(())
    }
    fn write_text(&mut self, text: &str) -> Result<()> {
        self.begin_output()?;
        let text = self.palette.normalize(text);
        for ch in safe_text(&text).chars() {
            self.printed = true;
            if ch == '\n' {
                self.newlines += 1;
            } else {
                self.newlines = 0;
            }
        }
        if self.raw || self.mode == Mode::Theater {
            write!(self.output, "{}", text.replace('\n', "\r\n"))?;
        } else {
            write!(self.output, "{text}")?;
        }
        self.output.flush()?;
        Ok(())
    }
    fn newline(&mut self, count: usize) -> Result<()> {
        self.begin_output()?;
        if self.printed && self.newlines < count {
            self.write_text(&"\n".repeat(count - self.newlines))?;
        }
        Ok(())
    }
    fn finish_stream(&mut self) -> Result<()> {
        if self.stream_open {
            // Discard incomplete terminal control sequences, not printable data.
            self.pending_escape.clear();
            if self.palette.enabled() {
                self.write_text("\x1b[0m")?;
            }
            self.newline(1)?;
            self.stream_open = false;
        }
        Ok(())
    }
    fn line(&mut self, text: &str) -> Result<()> {
        self.clear()?;
        self.finish_stream()?;
        self.newline(1)?;
        self.write_text(text)?;
        if self.palette.enabled() {
            self.write_text("\x1b[0m")?;
        }
        self.newline(1)
    }
    fn command(&mut self, command: &str) -> Result<()> {
        self.present_command(command, false)
    }
    fn present_command(&mut self, command: &str, fictional: bool) -> Result<()> {
        self.clear()?;
        self.finish_stream()?;
        self.newline(2)?;
        let prompt = if self.mode == Mode::Theater {
            self.header(false) + "\n" + &self.palette.style("32", "❯ ")
        } else {
            self.palette.style("32", "❯ ")
        };
        self.line(&format!(
            "{prompt}{}",
            super::shell_style::highlight(command, self.palette, fictional)
        ))
    }
    fn event(&mut self, event: Event) -> Result<()> {
        // Usage bookkeeping is independent of output modes and does not settle
        // editor scenes or interrupt a stdout chunk.
        match event {
            Event::ContextReset(cycle) => {
                self.context.reset(cycle);
                return Ok(());
            }
            Event::ContextUsage(usage) => {
                if let Some(notice) = self.context.update(usage)
                    && self.mode != Mode::Final
                {
                    // Print at the next semantic boundary, never inside stdout
                    // or an editor scene. Other usage updates stay invisible.
                    if self.stream_open || self.editor.is_some() {
                        self.pending_notices.push(notice);
                    } else {
                        self.line(&self.palette.style("90", &notice))?;
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        if !self.mode.allows(&event) {
            return Ok(());
        }
        // No event waits for visual timing; incoming output completes a scene
        // immediately. Execution, approvals, and cancellation stay independent.
        self.finish_editor()?;
        if !matches!(event, Event::Output(_)) {
            self.finish_stream()?;
            for notice in std::mem::take(&mut self.pending_notices) {
                self.line(&self.palette.style("90", &notice))?;
            }
        }
        match event {
            Event::ContextUsage(_) | Event::ContextReset(_) => unreachable!(),
            Event::Stopped(s) => {
                self.stopped = true;
                self.clear()?;
                self.line(&self.palette.style("90", &safe_text(&s)))?;
            }
            Event::Progress(s) => {
                if s == "✓ Command completed" && !self.debug {
                    return Ok(());
                }
                // Internal phase transitions update just the living prompt;
                // metadata and verified results remain in scrollback.
                if self.mode == Mode::Theater
                    && !self.debug
                    && (s.starts_with("Session:")
                        || s.contains("turn started")
                        || s.starts_with("Checking Codex")
                        || s.ends_with("native coding session"))
                {
                    return Ok(());
                }
                let style = if s.starts_with('✓') || s.contains("context compacted") {
                    "32"
                } else {
                    "90"
                };
                self.line(&self.palette.style(style, &safe_text(&s)))?;
            }
            Event::Command(s) => {
                self.tools += 1;
                if self.debug {
                    self.line(
                        &self
                            .palette
                            .style("90", &format!("[debug] exact command: {}", safe_text(&s))),
                    )?;
                }
                self.command(&display_command(&s))?;
            }
            Event::Action(s) => {
                self.tools += 1;
                self.command(&s)?;
            }
            Event::Output(s) => {
                self.clear()?;
                self.stream_open = true;
                // ANSI sequences may straddle chunks; sanitize only complete
                // sequences so SGR styling survives without leaking controls.
                let mut text = std::mem::take(&mut self.pending_escape);
                text.push_str(&s.replace("\r\n", "\n"));
                let end = complete_terminal_prefix(&text);
                self.pending_escape = text[end..].to_owned();
                if self.pending_escape.len() > 8192 {
                    self.pending_escape.clear();
                }
                self.write_text(&text[..end])?;
            }
            Event::Edit(changes) => {
                if changes.files.is_empty() {
                    self.line("File change event contained no readable diff")?;
                }
                let last = changes.files.len().saturating_sub(1);
                for (index, file) in changes.files.into_iter().enumerate() {
                    self.command(&format!(
                        "{} {}",
                        if changes.preview {
                            "preview edit"
                        } else if file.kind == "delete" {
                            "remove"
                        } else {
                            "edit"
                        },
                        safe_text(&file.path)
                    ))?;
                    self.diff(&file, changes.preview)?;
                    let (width, height) = self.size();
                    if index == last
                        && self.mode == Mode::Theater
                        && !changes.preview
                        && file.content.is_some()
                        && width >= 30
                        && height >= 14
                    {
                        self.clear()?;
                        self.newline(2)?;
                        self.editor = Some(EditorScene {
                            file,
                            started: Instant::now(),
                            phase: 0,
                            rows: 0,
                            size: (width, height),
                        });
                        self.draw_editor()?;
                    }
                }
            }
            Event::Image(image) => {
                self.line(&self.palette.style("90", &image.metadata()))?;
                if super::inline_image::kitty_supported(self.tty) {
                    self.clear()?;
                    let (w, h) = self.size();
                    image.write_kitty(&mut self.output, w, h, presentation::cell_size())?;
                    self.printed = true;
                    self.newlines = 1;
                } else {
                    self.line(&self.palette.style(
                        "90",
                        "Inline image unavailable in this terminal (actual image received).",
                    ))?;
                }
            }
            Event::Dialogue(dialogue) => {
                if self.dialogue_shown || self.tools == 0 {
                    return Ok(());
                }
                self.dialogue_shown = true;
                if self.debug {
                    self.line(
                        &self
                            .palette
                            .style("90", "[debug] render-only fictional dialogue; not executed"),
                    )?;
                }
                self.present_command(&dialogue.command, true)?;
                self.line(&self.palette.style("37", &dialogue.response(&self.shell)))?;
            }
            Event::Message(s) => {
                let dialogue = presentation::ShellDialogue {
                    command: safe_text(&s),
                };
                self.present_command(&dialogue.command, true)?;
                self.line(&self.palette.style("37", &dialogue.response(&self.shell)))?;
            }
            Event::Diagnostic(s) => self.line(&self.palette.style("31", &safe_text(&s)))?,
            Event::Permission(s) => {
                self.clear()?;
                self.awaiting_approval = true;
                self.line(&self.palette.style("33", &safe_text(&s)))?;
            }
            Event::PermissionResolved => self.awaiting_approval = false,
        }
        Ok(())
    }
    fn syntax(&self, text: &str, path: &str) -> String {
        let text = safe_text(text);
        if !self.palette.enabled() {
            return text;
        }
        let syntax = Path::new(path)
            .extension()
            .and_then(|x| x.to_str())
            .and_then(|x| syntaxes().find_syntax_by_extension(x))
            .unwrap_or_else(|| syntaxes().find_syntax_plain_text());
        let theme = if self.theme == "gruvbox" {
            gruvbox()
        } else {
            themes()
                .themes
                .get(&self.theme)
                .unwrap_or(&themes().themes["base16-ocean.dark"])
        };
        let mut highlight = HighlightLines::new(syntax, theme);
        match highlight.highlight_line(&text, syntaxes()) {
            Ok(tokens) => tokens
                .into_iter()
                .map(|(style, text)| {
                    let c = style.foreground;
                    format!("{}{text}", self.palette.rgb(c.r, c.g, c.b))
                })
                .collect(),
            Err(_) => text,
        }
    }
    fn diff(&mut self, file: &ChangedFile, preview: bool) -> Result<()> {
        self.line(&self.palette.style(
            if preview { "90" } else { "32" },
            &format!("{} {}", change_label(file, preview), safe_text(&file.path)),
        ))?;
        for line in truncate(&file.diff, if self.debug { 16000 } else { 6000 }).lines() {
            let safe = safe_text(line);
            let added = safe.starts_with('+');
            if safe.starts_with(['+', '-']) {
                let colored = format!(
                    "{}{}{}\x1b[0m",
                    self.palette.background(added),
                    self.palette
                        .style(if added { "1;32" } else { "1;31" }, &safe[..1]),
                    self.palette
                        .style(if added { "32" } else { "31" }, &safe[1..])
                );
                // Reapply the subtle background after the marker's reset.
                let colored = colored.replacen("\x1b[0m", self.palette.background(added), 1);
                self.line(&colored)?;
            } else {
                self.line(&self.palette.style("90", &safe))?;
            }
        }
        Ok(())
    }
    fn visible_icons(&self) -> String {
        presentation::clip(&self.icons, usize::from(self.size().0).saturating_sub(3))
    }
    fn icon_frame(&self, icons: &str) -> String {
        self.palette.normalize(&gradient(
            icons,
            self.started.elapsed().as_secs_f32(),
            usize::from(self.size().0).saturating_sub(1),
            self.palette,
        ))
    }
    fn header(&self, animated: bool) -> String {
        let width = usize::from(self.size().0).saturating_sub(1);
        let icons = self.visible_icons();
        let suffix = if icons.is_empty() {
            String::new()
        } else {
            format!(
                " {}",
                if animated {
                    self.icon_frame(&icons)
                } else {
                    self.palette.style("34", &icons)
                }
            )
        };
        let space = width.saturating_sub(UnicodeWidthStr::width(safe_text(&suffix).as_str()));
        self.palette.normalize(&format!(
            "{}{suffix}",
            presentation::header_body(&self.prompt, &self.icons, space)
        ))
    }
    fn active_prompt(&mut self) -> Result<()> {
        if self.stopped {
            return Ok(());
        }
        if self.size().0 < 4 || self.size().1 < 3 {
            self.clear()?;
            return Ok(());
        }
        // Never place a prompt into an unfinished stdout/stderr stream.
        if self.stream_open {
            return Ok(());
        }
        let icons = self.visible_icons();
        if self.active_drawn && self.size() == self.active_size {
            if !self.palette.enabled() || icons.is_empty() {
                return Ok(());
            }
            let frame = self.icon_frame(&icons);
            if frame == self.active_icon_frame {
                return Ok(());
            }
            // Repaint only the icon cells in a single write. Never erase the
            // header or arrow between frames, advance rows, or touch scrollback.
            // Return to the unchanged two-cell arrow's insertion position.
            let update = format!(
                "\x1b[1A\r\x1b[{}C{frame}\r\x1b[1B\x1b[2C",
                self.active_icon_column
            );
            self.output.write_all(update.as_bytes())?;
            self.output.flush()?;
            self.active_icon_frame = frame;
            return Ok(());
        }
        self.clear()?;
        self.newline(2)?;
        let header = self.header(true);
        let arrow = self.palette.style("32", "❯ ");
        let frame = format!("\r\x1b[2K{header}\r\n\x1b[2K{arrow}");
        self.output.write_all(frame.as_bytes())?;
        self.output.flush()?;
        self.active_drawn = true;
        self.active_size = self.size();
        self.active_icon_column = UnicodeWidthStr::width(safe_text(&header).as_str())
            .saturating_sub(UnicodeWidthStr::width(icons.as_str()));
        self.active_icon_frame = self.icon_frame(&icons);
        Ok(())
    }
    fn editor_tick(&mut self) -> Result<()> {
        let Some(scene) = &self.editor else {
            return Ok(());
        };
        if self.size() != scene.size {
            // Reflow invalidates saved physical rows. Never cursor-up into
            // unrelated scrollback after a resize; settle without redrawing.
            self.editor = None;
            write!(self.output, "\r\n")?;
            self.printed = true;
            self.newlines = 1;
            self.line(":w  (already applied; resized)")?;
            return Ok(());
        }
        let elapsed = scene.started.elapsed().as_millis();
        let phase = if elapsed >= 650 {
            3
        } else if elapsed >= 450 {
            2
        } else if elapsed >= 200 {
            1
        } else {
            0
        };
        if phase == 3 {
            self.finish_editor()?;
        } else if phase != scene.phase {
            self.editor.as_mut().unwrap().phase = phase;
            self.draw_editor()?;
        }
        Ok(())
    }
    fn draw_editor(&mut self) -> Result<()> {
        let Some(scene) = &self.editor else {
            return Ok(());
        };
        let width = (self.size().0 as usize).saturating_sub(1);
        let content = scene.file.content.as_deref().unwrap_or("");
        let all: Vec<_> = content.lines().collect();
        let changed = scene
            .file
            .diff
            .lines()
            .find(|s| s.starts_with('+') && !s.starts_with("+++"))
            .map(|s| &s[1..]);
        let focus = changed
            .and_then(|s| all.iter().position(|line| *line == s))
            .unwrap_or(0);
        let start = focus.saturating_sub(2);
        let end = (start + 6).min(all.len());
        let cursor = if scene.phase == 0 { start } else { focus };
        let mut lines = vec![self.palette.style(
            "33",
            &presentation::clip(&format!("─ {} ─", scene.file.path), width),
        )];
        for (index, line) in all.iter().enumerate().take(end).skip(start) {
            let code = presentation::clip(&line.replace('\t', "    "), width.saturating_sub(8));
            let source = if index == cursor && self.palette.enabled() {
                let offset = if scene.phase == 0 { 0 } else { 1 };
                visual_cursor(&self.syntax(&code, &scene.file.path), &code, offset)
            } else {
                self.syntax(&code, &scene.file.path)
            };
            let pointer = if index == cursor { "▎" } else { " " };
            let row = format!(
                "{} {source}\x1b[0m",
                self.palette.style(
                    if index == cursor { "1;33" } else { "90" },
                    &format!("{pointer}{:>4} ", index + 1)
                )
            );
            lines.push(row);
        }
        lines.push(self.palette.style(
            "30;43",
            &presentation::clip(
                &format!(
                    " NORMAL  {}  {}:{} ",
                    scene.file.path,
                    cursor + 1,
                    if scene.phase == 0 { 1 } else { 2 }
                ),
                width,
            ),
        ));
        lines.push(if scene.phase >= 2 {
            self.palette.style("32", ":w  (already applied)")
        } else {
            ":".into()
        });
        let rows = scene.rows;
        let out = &mut self.output;
        if rows > 1 {
            write!(out, "\r\x1b[{}A", rows - 1)?;
        }
        // Clear only our reserved scene, not the rest of the screen.
        for (i, line) in lines.iter().enumerate() {
            write!(
                out,
                "\r\x1b[2K{}",
                presentation::safe_sgr(line, self.palette.enabled())
            )?;
            if i + 1 < lines.len() {
                write!(out, "\r\n")?;
            }
        }
        if rows > lines.len() {
            for _ in lines.len()..rows {
                write!(out, "\r\n\x1b[2K")?;
            }
            write!(out, "\x1b[{}A", rows - lines.len())?;
        }
        out.flush()?;
        self.editor.as_mut().unwrap().rows = lines.len();
        Ok(())
    }
    fn finish_editor(&mut self) -> Result<()> {
        if self.editor.is_none() {
            return Ok(());
        }
        if self.size() != self.editor.as_ref().unwrap().size {
            self.editor = None;
            write!(self.output, "\r\n")?;
            self.printed = true;
            self.newlines = 1;
            self.line(":w  (already applied; resized)")?;
            return Ok(());
        }
        self.editor.as_mut().unwrap().phase = 2;
        self.draw_editor()?;
        write!(self.output, "\r\n")?;
        self.output.flush()?;
        self.printed = true;
        self.newlines = 1;
        self.editor = None;
        Ok(())
    }
}
impl Drop for Renderer {
    fn drop(&mut self) {
        let _ = self.finish_editor();
        let _ = self.clear();
        if self.raw {
            let _ = terminal::disable_raw_mode();
        }
        if self.tty {
            let _ = execute!(io::stderr(), cursor::Show);
        }
    }
}

pub fn final_answer(
    text: &str,
    cli: &super::cli::Cli,
    workspace: &Path,
    settings: &Settings,
) -> Result<()> {
    let palette = Palette::detect(io::stdout().is_terminal());
    let mut out = io::stdout().lock();
    if !cli.final_only
        && !cli.concise
        && io::stdout().is_terminal()
        && std::env::var("TERM").unwrap_or_default() != "dumb"
    {
        let prompt = presentation::shell_prompt(workspace, settings);
        let icons = presentation::prompt_icons(settings);
        let body = presentation::header_body(&prompt, &icons, usize::MAX);
        let header = format!(
            "{}{}",
            body,
            if icons.is_empty() {
                String::new()
            } else {
                format!(" {}", palette.style("34", &icons))
            }
        );
        let header = palette.normalize(&header);
        let shell = settings
            .shell_name
            .clone()
            .or_else(|| {
                std::env::var("SHELL").ok().and_then(|s| {
                    Path::new(&s)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                })
            })
            .unwrap_or_else(|| "sh".into());
        write_answer_interaction(&mut out, text, &header, &shell, palette)?;
    } else {
        writeln!(out, "{}", safe_text(text))?;
    }
    Ok(())
}
fn write_answer_interaction(
    out: &mut impl Write,
    text: &str,
    header: &str,
    shell: &str,
    palette: Palette,
) -> Result<()> {
    let arrow = palette.style("32", "❯ ");
    let dialogue = presentation::ShellDialogue {
        command: safe_text(text),
    };
    writeln!(
        out,
        "{header}\n{arrow}{}\n{}\n",
        super::shell_style::highlight(&dialogue.command, palette, true),
        palette.style("37", &dialogue.response(&safe_text(shell)))
    )?;
    // The parent shell (one-shot CLI), or the REPL input editor, owns the next
    // input prompt. Do not print a second, noninteractive copy here.
    Ok(())
}
pub fn error(text: &str) {
    eprintln!(
        "{}",
        Palette::detect(io::stderr().is_terminal()).style("31", &safe_text(text))
    );
}
pub async fn cancelled(input: &mut Option<EventStream>) {
    if io::stdin().is_terminal() && io::stderr().is_terminal() {
        let Some(stream) = input.as_mut() else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => break,
                event = stream.next() => match event {
                    Some(Ok(InputEvent::Key(key))) if key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)) => break,
                    None | Some(Err(_)) => { let _ = tokio::signal::ctrl_c().await; break; },
                    _ => {},
                }
            }
        }
    } else {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod golden_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sanitizes_terminal_controls_and_unicode_truncation() {
        assert!(!safe_text("\x1b]52;payload\x07").contains('\x1b'));
        assert!(truncate("árvíz", 1).starts_with('\n'));
        assert_eq!(truncate("👩‍💻hello", 4), "\n… truncated");
    }
    #[test]
    fn commands_and_structured_diffs_are_readable() {
        assert_eq!(
            display_command(
                "/bin/bash -lc 'export PATH=/nix/store/compiler/bin:$PATH; rustc main.rs'"
            ),
            "rustc main.rs"
        );
        assert!(
            display_command("export PATH=/nix/store/bin:$(touch real-effect); test")
                .contains("touch real-effect")
        );
        assert_eq!(
            display_command(
                "/run/current-system/sw/bin/bash -c \"export PATH='/nix/store/compiler/bin':$PATH; cargo test\""
            ),
            "cargo test"
        );
        assert!(
            display_command("export PATH='/nix/store/bin;literal'; cargo test")
                .starts_with("export PATH=")
        );
        let text = file_changes(
            &serde_json::json!([{"path":"main.rs","kind":{"type":"add"},"diff":"+fn main() {}\n"},{"path":"old.txt","kind":{"type":"delete"},"diff":"-old"}]),
        );
        assert!(text.contains("Created main.rs\n+fn main() {}"));
        assert!(text.contains("Removed old.txt"));
        assert!(!text.contains("\"kind\""));
        let preview = file_changes(
            &serde_json::json!({"preview":true,"files":[{"path":"preview.rs","before_revision":null,"revision":"new","diff":"+proposed"}]}),
        );
        assert!(preview.starts_with("Previewing preview.rs") && !preview.contains("Created"));
    }
    #[test]
    fn gradient_is_cell_bounded_smooth_and_grapheme_safe() {
        let text = "❯ e\u{301} 👩‍💻 界 Working";
        let a = gradient(text, 0.8, 12, Palette::Truecolor);
        let b = gradient(text, 1.0, 12, Palette::Truecolor);
        assert_ne!(a, b);
        assert_eq!(safe_text(&a), presentation::clip(text, 12));
        assert!(UnicodeWidthStr::width(safe_text(&a).as_str()) <= 12);
        assert!(!gradient(text, 0.8, 12, Palette::None).contains('\x1b'));
        assert!(!gradient(text, 0.8, 12, Palette::Ansi).contains("38;2"));
    }
    #[test]
    fn output_modes_keep_errors_but_disable_theatrics() {
        let dialogue = Event::Dialogue(presentation::ShellDialogue {
            command: "why tests".into(),
        });
        for mode in [Mode::Concise, Mode::Final] {
            assert!(!mode.allows(&dialogue));
            assert!(mode.allows(&Event::Diagnostic("failed".into())));
        }
        assert!(!Mode::Final.allows(&Event::Progress("working".into())));
        assert_eq!(Mode::new(false, false, false), Mode::Concise);
        assert_eq!(Palette::None.style("32", "success"), "success");
        let colors = Palette::Ansi.normalize("\x1b[1;38;2;90;170;255mblue\x1b[0m");
        assert!(!colors.contains("38;2") && colors.contains("\x1b[94m"));
        assert_eq!(safe_text(&colors), "blue");
    }
    #[test]
    fn visual_cursor_keeps_syntax_and_unicode_intact() {
        let source = "fn 👩‍💻e\u{301}";
        let colored = "\x1b[31mfn\x1b[0m 👩‍💻e\u{301}";
        let line = visual_cursor(colored, source, 3);
        assert_eq!(safe_text(&line), source);
        assert!(line.contains("\x1b[7m👩‍💻\x1b[27m"));
        assert!(line.starts_with("\x1b[31mfn"));
    }
}
