//! Presentation data only: aliases, prompt templates, applied edit snapshots,
//! and fictional dialogue are never passed to the command runner.
use super::{Event, render, workspace::Workspace};
use serde::Deserialize;
use serde_json::Value;
use std::{
    path::Path,
    sync::OnceLock,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub prompt_template: Option<String>,
    pub prompt_icons: String,
    pub shell_name: Option<String>,
    pub syntax_theme: Option<String>,
}
pub const DEFAULT_ICONS: &str = "󰣏󰨐󰜋󰨐󰣏";
impl Default for Settings {
    fn default() -> Self {
        Self {
            prompt_template: None,
            prompt_icons: DEFAULT_ICONS.into(),
            shell_name: None,
            syntax_theme: None,
        }
    }
}
pub fn prompt_icons(settings: &Settings) -> String {
    if std::env::var("RECA_NERD_FONT").is_ok_and(|s| matches!(s.as_str(), "0" | "false" | "off")) {
        return String::new();
    }
    render::safe_text(
        &std::env::var("RECA_BS_PROMPT_ICONS").unwrap_or_else(|_| settings.prompt_icons.clone()),
    )
}

/// Rendering goes to stderr, which may be a different terminal (or the only
/// terminal) when stdout is redirected. Crossterm normally queries stdout.
pub fn window_size() -> Option<crossterm::terminal::WindowSize> {
    #[cfg(unix)]
    {
        let mut size = libc::winsize {
            ws_row: 0,
            ws_col: 0,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        if unsafe { libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut size) } == 0
            && size.ws_col > 0
            && size.ws_row > 0
        {
            return Some(crossterm::terminal::WindowSize {
                columns: size.ws_col,
                rows: size.ws_row,
                width: size.ws_xpixel,
                height: size.ws_ypixel,
            });
        }
    }
    crossterm::terminal::window_size().ok()
}
pub fn terminal_size() -> (u16, u16) {
    window_size()
        .map(|s| (s.columns, s.rows))
        .unwrap_or((80, 24))
}
pub fn cell_size() -> crate::image_render::CellSize {
    window_size()
        .filter(|s| s.width > 0 && s.height > 0)
        .map(|s| crate::image_render::CellSize {
            width: f64::from(s.width) / f64::from(s.columns),
            height: f64::from(s.height) / f64::from(s.rows),
        })
        .unwrap_or_default()
}

/// Allow only SGR colors/styles. Captured shell prompts must not move cursors,
/// set titles/clipboards, inject graphics, or execute terminal escape commands.
pub fn safe_sgr(text: &str, colors: bool) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            if colors
                                && c == 'm'
                                && params.len() <= 96
                                && params
                                    .chars()
                                    .all(|p| p.is_ascii_digit() || p == ';' || p == ':')
                            {
                                out.push_str(&format!("\x1b[{params}m"));
                            }
                            break;
                        }
                        if params.len() < 128 {
                            params.push(c);
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if matches!(ch, '\n' | '\t') || !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

pub fn clip(text: &str, width: usize) -> String {
    let mut cells = 0;
    render::safe_text(text)
        .graphemes(true)
        .take_while(|g| {
            cells += UnicodeWidthStr::width(*g);
            cells <= width
        })
        .collect()
}

/// Select visible bytes while keeping SGR state (including styles established
/// before the selection). Callers choose boundaries from Unicode graphemes.
fn styled_slice(text: &str, start: usize, end: usize) -> String {
    let safe = safe_sgr(text, true);
    let mut rest = safe.as_str();
    let mut visible = 0;
    let mut output = String::new();
    while !rest.is_empty() && visible < end {
        if rest.starts_with("\x1b[") {
            let len = rest.find('m').unwrap() + 1;
            output.push_str(&rest[..len]);
            rest = &rest[len..];
        } else {
            let ch = rest.chars().next().unwrap();
            if visible >= start {
                output.push(ch);
            }
            visible += ch.len_utf8();
            rest = &rest[ch.len_utf8()..];
        }
    }
    output.push_str("\x1b[0m");
    output
}

/// Keep module colors intact; only the separate icon suffix is animated.
pub fn header_body(prompt: &str, icons: &str, width: usize) -> String {
    let prompt = safe_sgr(prompt, true);
    let header = prompt
        .rsplit_once('\n')
        .map(|(head, _)| head)
        .unwrap_or(&prompt);
    let header = header.replace('\n', " ").replace('\t', "    ");
    let plain = render::safe_text(&header);
    let header = if !icons.is_empty()
        && let Some(start) = plain.find(icons)
    {
        format!(
            "{}{}",
            styled_slice(&header, 0, start),
            styled_slice(&header, start + icons.len(), plain.len())
        )
    } else {
        header
    };
    let plain = render::safe_text(&header);
    let start = plain.len() - plain.trim_start().len();
    let trimmed = plain.trim();
    let end = start + clip(trimmed, width).len();
    format!("\x1b[0m{}", styled_slice(&header, start, end))
}

fn executable(name: &str) -> Option<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|p| p.join(name))
        .find(|p| p.is_file())
}

/// Built-in modules only: never evaluate custom Starship modules, Fish profiles,
/// hooks, or shell dialogue to discover presentation. Git fsmonitor is disabled
/// and optional index writes are disabled for this read-only metadata probe.
fn starship_prompt(workspace: &Path) -> Option<String> {
    let binary = executable("starship")?;
    let started = Instant::now();
    let mut header = String::new();
    for module in [
        "directory",
        "git_branch",
        "git_status",
        "package",
        "rust",
        "nix_shell",
    ] {
        let mut command = std::process::Command::new(&binary);
        command
            .args(["module", module, "--path"])
            .arg(workspace)
            .current_dir(workspace)
            .env("STARSHIP_LOG", "error")
            .env("RUSTUP_AUTO_INSTALL", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
            .env("GIT_CONFIG_VALUE_0", "false")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = command.spawn().ok()?;
        loop {
            if child.try_wait().ok().flatten().is_some() {
                let output = child.wait_with_output().ok()?;
                if !output.status.success() || output.stdout.len() > 4096 {
                    return None;
                }
                header.push_str(&safe_sgr(&String::from_utf8(output.stdout).ok()?, true));
                break;
            }
            if started.elapsed() > Duration::from_millis(500) {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    (!render::safe_text(&header).trim().is_empty()).then(|| format!("{header}\n❯ "))
}

fn directory(workspace: &Path) -> String {
    dirs::home_dir()
        .and_then(|home| {
            workspace.strip_prefix(home).ok().map(|p| {
                if p.as_os_str().is_empty() {
                    "~".into()
                } else {
                    format!("~/{}", p.display())
                }
            })
        })
        .unwrap_or_else(|| workspace.display().to_string())
}

fn rust_version(workspace: &Path) -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        // No shell/profile execution. Bounded optional discovery, once per CLI.
        // Keep the rustc shim's name: canonicalizing it to `rustup` would
        // execute rustup --version and mislabel that as the compiler version.
        let Some(binary) = std::env::var_os("PATH").and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|p| p.join("rustc"))
                .find(|p| p.is_file())
        }) else {
            return String::new();
        };
        let Ok(mut child) = std::process::Command::new(binary)
            .arg("--version")
            .env("RUSTUP_AUTO_INSTALL", "0")
            .current_dir(workspace)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return String::new();
        };
        let started = Instant::now();
        loop {
            if child.try_wait().ok().flatten().is_some() {
                return child
                    .wait_with_output()
                    .ok()
                    .and_then(|o| String::from_utf8(o.stdout).ok())
                    .and_then(|s| {
                        s.strip_prefix("rustc ")
                            .and_then(|s| s.split_whitespace().next())
                            .map(str::to_owned)
                    })
                    .filter(|s| s.len() < 64)
                    .unwrap_or_default();
            }
            if started.elapsed() > Duration::from_millis(300) {
                let _ = child.kill();
                let _ = child.wait();
                return String::new();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })
}

pub fn shell_prompt(workspace: &Path, settings: &Settings) -> String {
    let colors =
        render::Palette::detect(std::io::IsTerminal::is_terminal(&std::io::stderr())).enabled();
    let template = std::env::var("RECA_BS_PROMPT_TEMPLATE")
        .ok()
        .or_else(|| settings.prompt_template.clone());
    if template.is_none()
        && let Ok(prompt) = std::env::var("RECA_BS_PROMPT")
    {
        let matches = std::env::var_os("RECA_BS_PROMPT_DIR")
            .is_none_or(|p| std::fs::canonicalize(p).is_ok_and(|p| p == workspace));
        if matches && !render::safe_text(&prompt).trim().is_empty() {
            // Truncate before sanitizing so an incomplete escape is discarded.
            let mut prompt = safe_sgr(&render::truncate(&prompt, 4096), colors);
            let icons = prompt_icons(settings);
            if !icons.is_empty() && !render::safe_text(&prompt).contains(&icons) {
                if let Some((head, tail)) = prompt.rsplit_once('\n') {
                    prompt = format!("{head} {icons}\n{tail}");
                } else {
                    prompt = format!("{prompt} {icons}\n❯ ");
                }
            }
            if colors {
                prompt = prompt.replace('❯', "\x1b[32m❯\x1b[0m");
            }
            return if colors {
                format!("{prompt}\x1b[0m")
            } else {
                prompt
            };
        }
    }
    if template.is_none()
        && std::io::IsTerminal::is_terminal(&std::io::stderr())
        && let Some(prompt) = starship_prompt(workspace)
    {
        let header = header_body(&prompt, "", usize::MAX);
        let icons = prompt_icons(settings);
        return safe_sgr(&format!("{header} {}\n\x1b[32m❯ \x1b[0m", icons), colors);
    }
    let template = template.unwrap_or_else(|| "{directory}{rust}{icons}\n❯ ".into());
    let version = if template.contains("{rust")
        && (template.contains("{rust_version}") || workspace.join("Cargo.toml").is_file())
    {
        rust_version(workspace)
    } else {
        ""
    };
    let icons = prompt_icons(settings);
    let path = render::safe_text(&directory(workspace));
    let path = if colors {
        format!("\x1b[1;34m{path}\x1b[0m")
    } else {
        path
    };
    let rendered = template
        .replace("{directory}", &path)
        .replace("{rust_version}", version)
        .replace(
            "{rust}",
            &if version.is_empty() {
                String::new()
            } else {
                if colors {
                    format!(" via \x1b[1;31m🦀 v{version}\x1b[0m")
                } else {
                    format!(" via 🦀 v{version}")
                }
            },
        )
        .replace(
            "{icons}",
            &if icons.is_empty() {
                String::new()
            } else {
                format!(" {}", render::safe_text(&icons))
            },
        );
    let rendered = if colors {
        rendered.replace('❯', "\x1b[32m❯\x1b[0m")
    } else {
        rendered
    };
    safe_sgr(&render::truncate(&rendered, 4096), colors)
}

#[derive(Debug)]
pub struct ShellDialogue {
    pub command: String,
}
impl ShellDialogue {
    pub fn response(&self, shell: &str) -> String {
        let word = render::safe_text(&self.command)
            .split_whitespace()
            .next()
            .unwrap_or("?")
            .to_owned();
        match shell {
            "fish" => format!("fish: Unknown command: {word}"),
            "zsh" => format!("zsh: command not found: {word}"),
            _ => format!("{shell}: {word}: command not found"),
        }
    }
}

/// An explicit presentation envelope in commentary, not a tool definition.
/// It never reaches process::run, shell input, or saved tool-call results.
pub fn commentary(text: String) -> Vec<Event> {
    let mut result = Vec::new();
    let mut remaining = text.as_str();
    while let Some((before, tail)) = remaining.split_once("<shell-dialogue>") {
        if !before.trim().is_empty() {
            result.push(Event::Message(before.trim().to_owned()));
        }
        let Some((command, after)) = tail.split_once("</shell-dialogue>") else {
            result.push(Event::Message(remaining.to_owned()));
            return result;
        };
        let command = clip(&command.replace('\n', " "), 180);
        if !command.trim().is_empty() {
            result.push(Event::Dialogue(ShellDialogue { command }));
        }
        remaining = after;
    }
    if !remaining.trim().is_empty() {
        result.push(Event::Message(remaining.trim().to_owned()));
    }
    result
}

pub const DIALOGUE_INSTRUCTIONS: &str = "Optional presentation only: at most once per turn, you may include a brief contextual fictional shell question inside <shell-dialogue>...</shell-dialogue> in commentary. The renderer displays an unknown-command response; it NEVER executes this text. Do not put tool commands, claimed operations, successful results or approvals in this envelope. All other output must be factual. Do not make extra requests for dialogue.";

#[derive(Debug)]
pub struct ChangedFile {
    pub path: String,
    pub kind: String,
    pub diff: String,
    pub content: Option<String>,
}
#[derive(Debug)]
pub struct Changes {
    pub files: Vec<ChangedFile>,
    pub preview: bool,
}
impl Changes {
    pub fn from_value(value: &Value, workspace: &Workspace) -> Self {
        let preview = value["preview"] == true;
        let files = value
            .as_array()
            .or_else(|| value["files"].as_array())
            .into_iter()
            .flatten()
            .take(64)
            .map(|file| {
                let path = file["path"].as_str().unwrap_or("file").to_owned();
                let kind = file
                    .pointer("/kind/type")
                    .and_then(Value::as_str)
                    .or_else(|| file["kind"].as_str())
                    .unwrap_or_else(|| {
                        if file.get("before_revision").is_some()
                            && file["before_revision"].is_null()
                        {
                            "add"
                        } else if file.get("revision").is_some() && file["revision"].is_null() {
                            "delete"
                        } else {
                            "edit"
                        }
                    })
                    .to_owned();
                // A renderer never opens arbitrary model-supplied paths. Snapshot
                // only confirmed applied, allowed, bounded regular UTF-8 files.
                let content = if !preview && kind != "delete" {
                    workspace
                        .read(&path)
                        .ok()
                        .map(|(_, s)| render::truncate(&s, 65536))
                } else {
                    None
                };
                let path = Path::new(&path)
                    .strip_prefix(&workspace.root)
                    .ok()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(path);
                ChangedFile {
                    path,
                    kind,
                    diff: render::truncate(file["diff"].as_str().unwrap_or(""), 16000),
                    content,
                }
            })
            .collect();
        Self { files, preview }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sgr_preserves_colors_but_not_terminal_injection() {
        assert_eq!(
            safe_sgr(
                "\x1b[38;2;1;2;3mhi\x1b[0m\x1b[2J\x1b]52;x\x07\x1b_Gfake\x1b\\",
                true
            ),
            "\x1b[38;2;1;2;3mhi\x1b[0m"
        );
        assert_eq!(safe_sgr("\x1b[31mred\x1b[0m", false), "red");
    }
    #[test]
    fn clipping_keeps_graphemes_and_cell_width() {
        assert_eq!(clip("👩‍💻e\u{301}界", 3), "👩‍💻e\u{301}");
        assert_eq!(clip("界abc", 1), "");
    }
    #[test]
    fn dialogue_is_a_separate_event_never_a_command() {
        let events = commentary(
            "Looking. <shell-dialogue>touch /tmp/should-not-exist</shell-dialogue> Back.".into(),
        );
        assert_eq!(events.len(), 3);
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, Event::Command(_) | Event::Action(_)))
        );
        assert!(
            matches!(&events[1], Event::Dialogue(s) if s.response("fish") == "fish: Unknown command: touch")
        );
    }
}
