//! Asking before risky shell commands. Claude Code runs `reca approve` as a
//! PreToolUse hook before every Bash command (hooks run even with
//! bypassPermissions). Ordinary commands pass straight through. Permanent
//! deletes, root, power and session commands, killing processes the agent
//! didn't start, and destructive git wait for the user's answer in a panel.
//! Anything but an explicit Allow (Deny, closing the panel, no answer within
//! two minutes, RECA not running) denies the command, and the reason goes
//! back to the model as a tool error. What the agent's panel buttons run is
//! checked when they're clicked.

use crate::{config, ipc};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use tokio::io::AsyncReadExt;

const WAIT: Duration = Duration::from_secs(120);
/// How much longer Claude Code waits for the hook. After that it runs the
/// command unasked, so nothing here may take that long.
const SPARE: Duration = Duration::from_secs(60);
/// How long checking a command, or RECA's answer to a simple question, may
/// take.
const PATIENCE: Duration = Duration::from_secs(10);
const MAX_DEPTH: usize = 8;
/// A script of thousands of lines gets by with fewer.
const MAX_CHECKS: u32 = 50_000;
/// Stands for commands nested too deeply to look at.
const TOO_DEEP: &str = "\0too deep";
/// Stands for a script in another language that deletes files.
const SCRIPT_DELETES: &str = "\0deletes files";
const REMOTE: &str =
    "it was asked for on Discord, where risky actions can't be approved (only at the computer)";

const UNCLEAR: &str = "is too convoluted to check";
const DELETE: &str = "permanently deletes files";
const DISK: &str = "erases a disk or partition";
const ROOT: &str = "runs with root privileges";
const NIXOS: &str = "changes the NixOS system";
const SERVICES: &str = "changes system services";
const POWER: &str = "shuts down, restarts or suspends the computer";
const SESSION: &str = "ends your desktop session";
const UNLOCK: &str = "unlocks the screen";
const KILL: &str = "kills processes RECA didn't start";
const GENERATIONS: &str = "deletes the system's earlier versions, which you could go back to";
const GITHUB: &str = "deletes a GitHub repository";
const GIT_FORCE: &str = "force-pushes or deletes remote git branches";
const GIT_RESET: &str = "throws away uncommitted git changes";
const GIT_CLEAN: &str = "deletes untracked files (git clean)";
const GIT_BRANCH: &str = "deletes a git branch";

/// Claude Code's settings that install the hook (passed with `--settings`).
pub fn hook_settings(exe: &Path) -> Value {
    json!({
        "hooks": {
            "PreToolUse": [{
                "matcher": "Bash",
                "hooks": [{
                    "type": "command",
                    "command": hook_command(exe, "approve"),
                    // Longer than the panel waits, so RECA decides, not the timeout.
                    "timeout": (WAIT + SPARE).as_secs(),
                }],
            }],
        },
    })
}

/// A hook that runs `reca <check>`. Claude Code goes ahead when a hook merely
/// fails, for example while a rebuild replaces RECA; only exit code 2 stops it.
pub fn hook_command(exe: &Path, check: &str) -> String {
    format!(
        "{} {check} || {{ echo \"RECA couldn't check this, so it was not run.\" >&2; exit 2; }}",
        shell_quote(&exe.display().to_string())
    )
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `reca approve`: reads the hook's JSON from stdin and prints the decision.
pub async fn hook() -> Result<()> {
    let mut input = String::new();
    tokio::io::stdin()
        .read_to_string(&mut input)
        .await
        .context("reading the hook input")?;
    let request: Value = serde_json::from_str(&input).context("parsing the hook input")?;
    if request["tool_name"] != "Bash" {
        return Ok(());
    }
    let command = request["tool_input"]["command"]
        .as_str()
        .unwrap_or_default();
    let line = command.to_owned();
    let folder = request["cwd"].as_str().map(PathBuf::from);
    let checking =
        tokio::task::spawn_blocking(move || review(&line, &started_by_agent, folder.as_deref()));
    let (reasons, scripts) = match tokio::time::timeout(PATIENCE, checking).await {
        Ok(Ok(found)) => found,
        _ => (vec![UNCLEAR], Vec::new()),
    };
    if reasons.is_empty() {
        return Ok(());
    }
    let description = request["tool_input"]["description"]
        .as_str()
        .unwrap_or_default();
    let id = panel_id(request["tool_use_id"].as_str().unwrap_or_default());
    // Someone on Discord can't see the panel. (If that can't be told, the
    // panel asks, and no answer is a no.)
    let remote = json!({"op": "remote"});
    let remote = tokio::time::timeout(PATIENCE, ipc::discord(&remote))
        .await
        .is_ok_and(|answer| answer.is_ok_and(|result| result["remote"] == true));
    let decision = if remote {
        Decision::Deny(REMOTE)
    } else {
        let mut shown = command.to_owned();
        for (path, text) in scripts {
            shown.push_str(&format!("\n\n# {} contains:\n{text}", path.display()));
        }
        ask(&id, &shown, description, &reasons).await
    };
    println!("{}", decision_json(&decision, &reasons));
    // Not waiting for a check that takes forever.
    std::io::stdout().flush().context("answering Claude Code")?;
    std::process::exit(0)
}

/// Whether a command that a panel's button runs may go ahead: the user knows
/// what the button says, not what it does. Asks first if it's risky.
pub async fn allows(command: &str, description: &str) -> bool {
    let line = command.to_owned();
    let checking = tokio::task::spawn_blocking(move || review(&line, &started_by_agent, None));
    let reasons = match tokio::time::timeout(PATIENCE, checking).await {
        Ok(Ok((reasons, _))) => reasons,
        _ => vec![UNCLEAR],
    };
    if reasons.is_empty() {
        return true;
    }
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let id = format!(
        "{PANEL_PREFIX}button-{}",
        COUNT.fetch_add(1, Ordering::Relaxed)
    );
    let decision = ask(&id, command, description, &reasons).await;
    if let Decision::Failed(error) = &decision {
        eprintln!("reca: a button's command was not run: {error}");
    }
    decision == Decision::Allow
}

#[derive(Debug, PartialEq)]
enum Decision {
    Allow,
    Deny(&'static str),
    Failed(String),
}

fn decision_json(decision: &Decision, reasons: &[&str]) -> Value {
    let (verdict, reason) = match decision {
        Decision::Allow => ("allow", "The user approved this command.".to_owned()),
        Decision::Deny(why) => (
            "deny",
            format!(
                "Not run: this command {}, and {why}. Don't retry it or reach the same result \
                 another way (another command, language or tool); tell the user briefly \
                 instead.",
                reasons.join(" and ")
            ),
        ),
        Decision::Failed(error) => (
            "deny",
            format!(
                "Not run: this command {} and needs the user's approval, but RECA couldn't ask \
                 them ({error}). Tell the user briefly.",
                reasons.join(" and ")
            ),
        ),
    };
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": verdict,
            "permissionDecisionReason": reason,
        }
    })
}

/// How the ids of approval panels start. The agent's own can't.
pub const PANEL_PREFIX: &str = "approve-";

fn panel_id(tool_use_id: &str) -> String {
    let tail: String = tool_use_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .rev()
        .take(12)
        .collect();
    format!("{PANEL_PREFIX}{}", tail.chars().rev().collect::<String>())
}

/// Shows the approval panel and waits for the answer. A stopped task
/// closes the panel and denies: SIGTERM, or Claude Code exiting (RECA's
/// cancel stops Claude Code's process group, and hooks run in their own).
async fn ask(id: &str, command: &str, description: &str, reasons: &[&str]) -> Decision {
    let request = json!({
        "op": "panel_show",
        "id": id,
        "title": "Allow this command?",
        "html": approval_html(command, description, reasons),
        "width": 520,
        "height": 300,
        "position": "top",
        "wait_seconds": WAIT.as_secs(),
    });
    let mut terminate =
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(signal) => signal,
            Err(error) => return Decision::Failed(format!("{error}")),
        };
    let decision = tokio::select! {
        result = ipc::desktop(&request) => match result {
            Ok(result) if result["answer"] == "allow" => Decision::Allow,
            Ok(result) if result["timed_out"] == true => {
                Decision::Deny("the user didn't answer within two minutes")
            }
            Ok(result) if result["answer"]["closed"] == true => {
                Decision::Deny("the user closed the approval panel")
            }
            Ok(_) => Decision::Deny("the user denied it"),
            Err(error) => Decision::Failed(format!("{error:#}")),
        },
        _ = tokio::time::sleep(WAIT + PATIENCE) => {
            Decision::Failed("it doesn't respond".into())
        }
        _ = terminate.recv() => Decision::Deny("the task was cancelled"),
        _ = tokio::signal::ctrl_c() => Decision::Deny("the task was cancelled"),
        _ = parent_exit() => Decision::Deny("the task was cancelled"),
    };
    let close = json!({"op": "panel_close", "id": id});
    let _ = tokio::time::timeout(Duration::from_secs(2), ipc::desktop(&close)).await;
    decision
}

/// Resolves once Claude Code is gone. It runs the hook through a shell, which
/// stays and waits for us, so what counts is that the shell gets a new parent.
async fn parent_exit() {
    let ancestors = || {
        let parent = unsafe { libc::getppid() };
        (parent, parent_of(parent))
    };
    let started_by = ancestors();
    let mut tick = tokio::time::interval(Duration::from_millis(300));
    loop {
        tick.tick().await;
        if ancestors() != started_by {
            return;
        }
    }
}

/// The parent of a process, as the kernel tells it in `/proc/PID/stat`.
pub fn parent_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // `PID (NAME) STATE PARENT …`, and a name may contain anything.
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

fn approval_html(command: &str, description: &str, reasons: &[&str]) -> String {
    let mut why = reasons.join(" and ");
    if let Some(first) = why.get(..1) {
        why = first.to_uppercase() + &why[1..];
    }
    let description = if description.trim().is_empty() {
        String::new()
    } else {
        format!("<p class=\"what\">{}</p>", escape_html(description.trim()))
    };
    format!(
        r#"<style>
body {{ display: flex; flex-direction: column; gap: 10px; height: 100vh; box-sizing: border-box; margin: 0; padding: 16px; }}
h1 {{ font-size: 15px; margin: 0; }}
.what {{ margin: 0; opacity: .75; font-size: 13px; }}
pre {{ flex: 1; margin: 0; overflow: auto; white-space: pre-wrap; word-break: break-all; font-size: 12.5px;
  background: rgba(0,0,0,.28); border: 1px solid var(--edge); border-radius: 12px; padding: 10px 12px; }}
.row {{ justify-content: flex-end; }}
.allow {{ background: var(--blue); border-color: transparent; color: white; }}
</style>
<h1>{why}</h1>
{description}
<pre>{command}</pre>
<div class="row">
  <button data-reply="deny" autofocus>Deny</button>
  <button class="allow" data-reply="allow">Allow</button>
</div>
<script>
document.addEventListener("keydown", (event) => {{
  if (event.key === "Escape") reca.reply("deny");
}});
</script>"#,
        command = escape_html(command),
    )
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Set in Claude Code's environment, so every process the agent starts
/// (shells, background jobs, detached apps) inherits it.
pub const AGENT_ENV: &str = "RECA_AGENT";

/// Whether the agent started `pid`: its environment carries `AGENT_ENV`.
/// Process groups don't tell: Claude Code runs each command in its own
/// group, and background jobs outlive the shell that started them.
fn started_by_agent(pid: i32) -> bool {
    let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) else {
        return false;
    };
    let wanted = format!("{AGENT_ENV}=1");
    environ
        .split(|byte| *byte == 0)
        .any(|entry| entry == wanted.as_bytes())
}

/// What a command line is checked with, and what turned up on the way.
struct Around<'a> {
    ours: &'a dyn Fn(i32) -> bool,
    /// Files it runs as scripts, as they're written there.
    scripts: RefCell<Vec<String>>,
    /// How many commands were checked.
    checks: Cell<u32>,
}

/// Why a command line needs approval (empty when it doesn't). `ours(pid)`
/// says whether the agent started that process. Also looks into the scripts
/// that the command line runs from `folder`, if they may be the agent's own
/// work, and returns those with something risky in them.
fn review(
    line: &str,
    ours: &dyn Fn(i32) -> bool,
    folder: Option<&Path>,
) -> (Vec<&'static str>, Vec<(PathBuf, String)>) {
    let mut unique: Vec<&'static str> = Vec::new();
    let mut risky = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut lines = vec![(
        None,
        line.to_owned(),
        folder
            .map(Path::to_path_buf)
            .into_iter()
            .collect::<Vec<_>>(),
    )];
    while let Some((path, line, mut folders)) = lines.pop() {
        let mut commands = Vec::new();
        split(&line, &mut commands, 0);
        let around = Around {
            ours,
            scripts: RefCell::default(),
            checks: Cell::new(0),
        };
        let mut reasons = Vec::new();
        for words in &commands {
            check(words, &around, &mut reasons, 0);
        }
        if !folders.is_empty() {
            // `cd somewhere && ./script`
            for words in &commands {
                if let [cd, target, ..] = words.as_slice()
                    && cd == "cd"
                {
                    let last = &folders[folders.len() - 1];
                    folders.push(last.join(home_expanded(target)));
                }
            }
            for script in around.scripts.take() {
                let script = home_expanded(&script);
                let found = folders.iter().find_map(|folder| {
                    let path = folder.join(&script);
                    let text = recent_script(&path)?;
                    Some((path, text))
                });
                if let Some((path, text)) = found
                    && !seen.contains(&path)
                    && seen.len() < 20
                {
                    seen.push(path.clone());
                    lines.push((Some(path), text, folders.clone()));
                }
            }
        }
        if let (Some(path), false) = (path, reasons.is_empty()) {
            risky.push((path, line));
        }
        for reason in reasons {
            if !unique.contains(&reason) {
                unique.push(reason);
            }
        }
    }
    (unique, risky)
}

fn home_expanded(path: &str) -> PathBuf {
    match path.strip_prefix("$HOME/") {
        Some(rest) => config::expand_home(&format!("~/{rest}")),
        None => config::expand_home(path),
    }
}

/// The text of a shell script the agent may have written: one that's new, or
/// kept in RECA's own folder. The user's older ones and those that came with
/// programs are trusted.
fn recent_script(path: &Path) -> Option<String> {
    const RECENT: Duration = Duration::from_secs(24 * 3600);
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 200_000 {
        return None;
    }
    let is_new = || {
        let age = meta.modified().ok()?.elapsed().unwrap_or_default();
        (age < RECENT).then_some(())
    };
    let is_recas = || {
        let home = config::data_dir().ok()?.canonicalize().ok()?;
        path.canonicalize().ok()?.starts_with(home).then_some(())
    };
    is_new().or_else(is_recas)?;
    let text = std::fs::read_to_string(path).ok()?;
    let first = text.lines().next().unwrap_or_default();
    let interpreter = first.strip_prefix("#!");
    interpreter
        .is_none_or(|line| {
            line.split_whitespace()
                .any(|word| SHELLS.contains(&name(word)))
        })
        .then_some(text)
}

/// Splits a shell command line into simple commands (lists of words). It
/// follows quotes, escapes, comments, redirections, pipes and lists, and
/// descends into `$(…)`, backticks, `<(…)` and heredocs. Words that came from
/// a substitution are marked with a NUL so they never match a command name.
fn split(line: &str, out: &mut Vec<Vec<String>>, depth: usize) {
    if depth > MAX_DEPTH {
        out.push(vec![TOO_DEEP.to_owned()]);
        return;
    }
    let chars: Vec<char> = line.chars().collect();
    let first = out.len();
    let mut line = Line::default();
    // Heredocs whose text starts on the next line, and the texts read so far
    // (with whether the shell expands them and whether they're only notes).
    let mut opened: Vec<Heredoc> = Vec::new();
    let mut texts: Vec<(String, bool, bool)> = Vec::new();
    // A shell somewhere in this line runs what it's sent through a pipe.
    let mut piped_to_shell = false;
    let mut after_pipe = false;
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' => line.end_word(),
            '\\' => {
                if let Some(&next) = chars.get(i + 1) {
                    if next != '\n' {
                        line.push(next);
                    }
                    i += 1;
                }
            }
            '\'' => {
                line.in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    line.push(chars[i]);
                    i += 1;
                }
            }
            '"' => {
                line.in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    let inner = out.len();
                    if let Some(end) = substitution(&chars, i, out, depth) {
                        line.run_printed(inner, out, depth);
                        line.push('\0');
                        i = end;
                    } else {
                        if chars[i] == '\\' && i + 1 < chars.len() {
                            i += 1;
                        }
                        line.push(chars[i]);
                    }
                    i += 1;
                }
            }
            '$' if chars.get(i + 1) == Some(&'\'') => {
                line.in_word = true;
                let end = closing_ansi_quote(&chars, i + 2);
                let mut quoted = chars[i + 2..end].iter();
                while let Some(&c) = quoted.next() {
                    // Which character an escape stands for doesn't matter.
                    line.push(if c == '\\' {
                        *quoted.next().unwrap_or(&c)
                    } else {
                        c
                    });
                }
                i = end;
            }
            '$' | '`' => {
                let inner = out.len();
                match substitution(&chars, i, out, depth) {
                    Some(end) => {
                        line.run_printed(inner, out, depth);
                        line.push('\0');
                        i = end;
                    }
                    None => line.push(c),
                }
            }
            '<' | '>' if chars.get(i + 1) == Some(&'(') => {
                // Process substitution.
                line.end_word();
                let end = closing_paren(&chars, i + 2);
                let inner: String = chars[i + 2..end].iter().collect();
                let printed = out.len();
                split(&inner, out, depth + 1);
                line.run_printed(printed, out, depth);
                i = end;
            }
            '<' | '>' => {
                // `2>` names a file descriptor, not an argument.
                if line.in_word && line.word.chars().all(|c| c.is_ascii_digit()) {
                    line.word.clear();
                    line.in_word = false;
                }
                line.end_word();
                if let Some((heredoc, end)) = Heredoc::open(&chars, i) {
                    opened.push(heredoc);
                    i = end;
                    continue;
                }
                let here_string = chars[i..].starts_with(&['<', '<', '<']);
                while matches!(chars.get(i + 1), Some('>' | '<' | '&' | '|')) {
                    i += 1;
                }
                line.redirect = Some(here_string);
            }
            '&' if chars.get(i + 1) == Some(&'>') => {
                line.end_word();
                i += 1;
                while matches!(chars.get(i + 1), Some('>')) {
                    i += 1;
                }
                line.redirect = Some(false);
            }
            ';' | '&' | '|' | '\n' | '(' | ')' => {
                let previous = out.len();
                line.end_command(out, depth);
                if out.len() > previous {
                    piped_to_shell |= after_pipe && out.last().is_some_and(|w| reads_a_script(w));
                    after_pipe = false;
                }
                match c {
                    '|' if chars.get(i + 1) != Some(&'|') && (i == 0 || chars[i - 1] != '|') => {
                        after_pipe = true;
                    }
                    '\n' | '(' => {}
                    _ => after_pipe = false,
                }
                if c == '\n' {
                    let named = std::mem::take(&mut line.named);
                    i = Heredoc::read(&mut opened, &chars, i, |heredoc, text| {
                        texts.push((text, !heredoc.quoted, is_note(&named)));
                    });
                }
            }
            '#' if !line.in_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            other => line.push(other),
        }
        i += 1;
    }
    let previous = out.len();
    line.end_command(out, depth);
    piped_to_shell |=
        after_pipe && out.len() > previous && out.last().is_some_and(|w| reads_a_script(w));
    if piped_to_shell {
        run_printed(first, out, depth);
    }

    let runs = out[first..].iter().any(|words| runs_a_script(words));
    let interprets = out[first..]
        .iter()
        .flatten()
        .any(|word| is_interpreter(word));
    for (text, expands, note) in texts {
        if expands {
            let chars: Vec<char> = text.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                match substitution(&chars, i, out, depth) {
                    Some(end) => i = end,
                    None if chars[i] == '\\' => i += 1,
                    None => {}
                }
                i += 1;
            }
        }
        if interprets && code_deletes(&text) {
            out.push(vec![SCRIPT_DELETES.to_owned()]);
        }
        // The text may be a script, now or later.
        if runs || !note {
            split(&text, out, depth + 1);
        }
    }
}

/// The command being read, and everything named on its line.
#[derive(Default)]
struct Line {
    words: Vec<String>,
    word: String,
    in_word: bool,
    /// The next word is a redirection's target; true: a here-string's text.
    redirect: Option<bool>,
    here_strings: Vec<String>,
    /// All words since the last line break, redirection targets included.
    named: Vec<String>,
}

impl Line {
    fn push(&mut self, c: char) {
        self.word.push(c);
        self.in_word = true;
    }

    fn end_word(&mut self) {
        if !std::mem::take(&mut self.in_word) {
            return;
        }
        let word = std::mem::take(&mut self.word);
        self.named.push(word.clone());
        match self.redirect.take() {
            None => self.words.push(word),
            Some(true) => self.here_strings.push(word),
            Some(false) => {}
        }
    }

    /// `bash <(echo rm x)`, `eval "$(echo rm x)"`: what was just printed in a
    /// substitution (the commands from `first` on) gets run.
    fn run_printed(&self, first: usize, out: &mut Vec<Vec<String>>, depth: usize) {
        let runs = |word: &String| {
            SHELLS.contains(&name(word)) || matches!(word.as_str(), "eval" | "source" | ".")
        };
        if self.words.iter().any(runs) {
            run_printed(first, out, depth);
        }
    }

    fn end_command(&mut self, out: &mut Vec<Vec<String>>, depth: usize) {
        self.end_word();
        self.redirect = None;
        let words = std::mem::take(&mut self.words);
        let here_strings = std::mem::take(&mut self.here_strings);
        if words.iter().any(|word| SHELLS.contains(&name(word))) {
            for text in here_strings {
                split(&text, out, depth + 1);
            }
        }
        if !words.is_empty() {
            out.push(words);
        }
    }
}

/// Checks what the commands from `first` on print as if it were a script.
fn run_printed(first: usize, out: &mut Vec<Vec<String>>, depth: usize) {
    const BEFORE: [&str; 8] = ["{", "!", "then", "else", "do", "if", "while", "until"];
    let printed: Vec<String> = out[first..]
        .iter()
        .filter_map(|words| {
            let keywords = words.iter().take_while(|w| BEFORE.contains(&w.as_str()));
            let (command, text) = words[keywords.count()..].split_first()?;
            matches!(name(command), "echo" | "printf").then(|| text.join(" ").replace("\\n", "\n"))
        })
        .collect();
    for text in printed {
        split(&text, out, depth + 1);
    }
}

const SHELLS: [&str; 6] = ["bash", "sh", "zsh", "dash", "fish", "ksh"];

/// Whether a command is a shell that reads its script from a pipe.
fn reads_a_script(words: &[String]) -> bool {
    let shell = words.iter().position(|word| SHELLS.contains(&name(word)));
    shell.is_some_and(|at| {
        let mut options = words[at + 1..].iter();
        options.all(|word| word.starts_with("--") || (word.starts_with('-') && !word.contains('c')))
            || {
                // `bash -s ARGUMENT …`
                words.get(at + 1).is_some_and(|word| word == "-s")
            }
    })
}

/// Python, Node.js and the like.
fn is_interpreter(word: &str) -> bool {
    let name = name(word).trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    matches!(
        name,
        "python" | "pypy" | "node" | "deno" | "bun" | "perl" | "ruby" | "php"
    )
}

/// Whether code in one of these languages deletes files for good, other than
/// single ones it names in a temporary folder.
fn code_deletes(code: &str) -> bool {
    const CALLS: [&str; 16] = [
        // Python
        "rmtree(",
        "os.remove(",
        "os.unlink(",
        "os.removedirs(",
        ".unlink(",
        // JavaScript
        "rmSync(",
        "unlinkSync(",
        "rmdirSync(",
        "fs.rm(",
        "fs.unlink(",
        "Deno.remove",
        // Perl, Ruby and PHP
        "remove_tree",
        "unlink ",
        "File.delete",
        "FileUtils.rm",
        "unlink(",
    ];
    CALLS.iter().any(|call| {
        code.match_indices(call).any(|(at, _)| {
            let argument = code[at + call.len()..].trim_start();
            let named = argument.strip_prefix(['"', '\'']).and_then(|rest| {
                let end = rest.find(['"', '\''])?;
                Some(&rest[..end])
            });
            !named.is_some_and(is_temporary)
        })
    })
}

/// Whether a command might run a script that the same command line wrote.
fn runs_a_script(words: &[String]) -> bool {
    words.first().is_some_and(|word| word.contains('/'))
        || words.iter().any(|word| {
            SHELLS.contains(&name(word)) || matches!(word.as_str(), "source" | "." | "chmod")
        })
}

/// Whether a heredoc on a line with these words goes to a file that is
/// plainly no shell script, so commands in it are only mentioned.
fn is_note(named: &[String]) -> bool {
    const NOTES: [&str; 18] = [
        "md", "txt", "html", "css", "json", "toml", "yaml", "yml", "csv", "svg", "xml", "js", "ts",
        "py", "rs", "qml", "lua", "nix",
    ];
    let mut extensions = named
        .iter()
        .filter_map(|word| Path::new(word).extension()?.to_str())
        .peekable();
    extensions.peek().is_some() && extensions.all(|extension| NOTES.contains(&extension))
}

/// `<<WORD`: the lines that follow, up to WORD, are text for a command.
struct Heredoc {
    delimiter: String,
    /// `<<-`: tabs at the start of each line don't count.
    strip_tabs: bool,
    /// A quoted WORD keeps the shell from expanding the text.
    quoted: bool,
}

impl Heredoc {
    /// The heredoc that starts at `at`, if one does, and where its WORD ends.
    fn open(chars: &[char], at: usize) -> Option<(Self, usize)> {
        if !chars[at..].starts_with(&['<', '<']) || chars.get(at + 2) == Some(&'<') {
            return None;
        }
        let mut i = at + 2;
        let strip_tabs = chars.get(i) == Some(&'-');
        if strip_tabs {
            i += 1;
        }
        while matches!(chars.get(i), Some(' ' | '\t')) {
            i += 1;
        }
        let mut delimiter = String::new();
        let mut quoted = false;
        while let Some(&c) = chars.get(i) {
            match c {
                '\'' | '"' => {
                    quoted = true;
                    i += 1;
                    while i < chars.len() && chars[i] != c {
                        delimiter.push(chars[i]);
                        i += 1;
                    }
                }
                '\\' => {
                    quoted = true;
                    i += 1;
                    delimiter.extend(chars.get(i));
                }
                c if c.is_whitespace() || ";&|<>()".contains(c) => break,
                c => delimiter.push(c),
            }
            i += 1;
        }
        let heredoc = Self {
            delimiter,
            strip_tabs,
            quoted,
        };
        (!heredoc.delimiter.is_empty()).then_some((heredoc, i.min(chars.len())))
    }

    /// Reads the texts of the `opened` heredocs after the line break at
    /// `at`. Returns the line break that ends the last one. One that never
    /// ends (`1 << 3` isn't a heredoc) is left to be read as commands.
    fn read(
        opened: &mut Vec<Self>,
        chars: &[char],
        mut at: usize,
        mut found: impl FnMut(&Self, String),
    ) -> usize {
        for heredoc in opened.drain(..) {
            let mut text = String::new();
            let mut start = at + 1;
            while start < chars.len() {
                let rest = &chars[start..];
                let length = rest.iter().position(|c| *c == '\n').unwrap_or(rest.len());
                let line: String = rest[..length].iter().collect();
                let line = if heredoc.strip_tabs {
                    line.trim_start_matches('\t')
                } else {
                    &line
                };
                start += length;
                if line == heredoc.delimiter {
                    at = start;
                    found(&heredoc, text);
                    break;
                }
                text.push_str(line);
                text.push('\n');
                start += 1;
            }
        }
        at
    }
}

/// Descends into the `$(…)` or backticks that start at `at`, if any do, and
/// returns the index of the closing character.
fn substitution(
    chars: &[char],
    at: usize,
    out: &mut Vec<Vec<String>>,
    depth: usize,
) -> Option<usize> {
    let (start, end) = if chars[at..].starts_with(&['$', '(']) {
        (at + 2, closing_paren(chars, at + 2))
    } else if chars[at] == '`' {
        (at + 1, closing_backtick(chars, at + 1))
    } else {
        return None;
    };
    let inner: String = chars[start..end].iter().collect();
    split(&inner, out, depth + 1);
    Some(end)
}

/// The index of the `)` that closes a `(` just before `start` (or the end).
fn closing_paren(chars: &[char], start: usize) -> usize {
    let mut depth = 1;
    let mut opened = Vec::new();
    // How deep the open `case … in` are: patterns there end with a `)` that
    // closes nothing.
    let mut cases: Vec<usize> = Vec::new();
    let mut i = start;
    while i < chars.len() {
        let starts_word =
            i == start || chars[i - 1].is_whitespace() || ";&|()`".contains(chars[i - 1]);
        match chars[i] {
            '\\' => i += 1,
            '#' if starts_word => {
                while i + 1 < chars.len() && chars[i + 1] != '\n' {
                    i += 1;
                }
            }
            'c' if starts_word && opens_case(&chars[start..], i - start) => {
                cases.push(depth);
                i += "case".len() - 1;
            }
            'e' if starts_word && !cases.is_empty() && is_word(&chars[i..], "esac") => {
                cases.pop();
                i += "esac".len() - 1;
            }
            '$' if chars.get(i + 1) == Some(&'\'') => i = closing_ansi_quote(chars, i + 2),
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
            }
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i..].starts_with(&['$', '(']) {
                        i = closing_paren(chars, i + 2);
                    } else if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            '<' => {
                if let Some((heredoc, end)) = Heredoc::open(chars, i) {
                    opened.push(heredoc);
                    i = end;
                    continue;
                }
                // `<<<` isn't one either.
                while chars.get(i + 1) == Some(&'<') {
                    i += 1;
                }
            }
            '\n' => i = Heredoc::read(&mut opened, chars, i, |_, _| {}),
            '(' => depth += 1,
            ')' if cases.last() == Some(&depth) => {}
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    chars.len()
}

/// Whether `chars` start with this whole word.
fn is_word(chars: &[char], word: &str) -> bool {
    let length = word.len();
    chars.len() >= length
        && chars.iter().zip(word.chars()).all(|(a, b)| *a == b)
        && chars
            .get(length)
            .is_none_or(|c| c.is_whitespace() || ";&|()`".contains(*c))
}

/// Whether a `case … in` starts at `at`: where a command can, with an `in`
/// on the same line. (`echo case` doesn't.)
fn opens_case(chars: &[char], at: usize) -> bool {
    if !is_word(&chars[at..], "case") {
        return false;
    }
    let before: String = chars[at.saturating_sub(100)..at].iter().collect();
    let before = before.trim_end_matches([' ', '\t']);
    let last_word = before.rsplit(|c: char| c.is_whitespace() || ";&|()".contains(c));
    let at_command = before.is_empty()
        || before.ends_with([';', '&', '|', '\n', '(', ')', '`', '{', '!'])
        || matches!(
            last_word.into_iter().next(),
            Some("then" | "do" | "else" | "if" | "while")
        );
    let line = chars[at..].iter().take(1000).take_while(|c| **c != '\n');
    let line: String = line.collect();
    at_command && line.split_whitespace().skip(2).any(|word| word == "in")
}

/// The index of the `'` that ends a `$'…'` whose text starts at `start` (or
/// the end). Unlike in plain quotes, a backslash escapes there.
fn closing_ansi_quote(chars: &[char], start: usize) -> usize {
    let mut i = start;
    while i < chars.len() && chars[i] != '\'' {
        if chars[i] == '\\' {
            i += 1;
        }
        i += 1;
    }
    i.min(chars.len())
}

fn closing_backtick(chars: &[char], start: usize) -> usize {
    let mut i = start;
    while i < chars.len() && chars[i] != '`' {
        if chars[i] == '\\' {
            i += 1;
        }
        i += 1;
    }
    i.min(chars.len())
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !name.starts_with(|c: char| c.is_ascii_digit())
    })
}

fn name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Skips a wrapper's options; `with_value` lists options that take the next
/// word as their value.
fn skip_options<'a>(words: &'a [String], with_value: &[&str]) -> &'a [String] {
    let mut i = 0;
    while i < words.len() {
        let word = words[i].as_str();
        if word == "--" {
            return &words[i + 1..];
        }
        if !word.starts_with('-') || word == "-" {
            break;
        }
        if with_value.contains(&word) {
            i += 1;
        }
        i += 1;
    }
    &words[i.min(words.len())..]
}

fn short_flag(words: &[String], flag: char) -> bool {
    words
        .iter()
        .any(|word| word.starts_with('-') && !word.starts_with("--") && word[1..].contains(flag))
}

fn check(words: &[String], around: &Around, reasons: &mut Vec<&'static str>, depth: usize) {
    around.checks.set(around.checks.get() + 1);
    if depth > MAX_DEPTH
        || around.checks.get() > MAX_CHECKS
        || words.first().is_some_and(|word| word == TOO_DEEP)
    {
        reasons.push(UNCLEAR);
        return;
    }
    let mut words = words;
    // Keywords, assignments and wrappers that run the rest as a command.
    loop {
        let Some(first) = words.first() else { return };
        let rest = &words[1..];
        words = match name(first) {
            "!" | "{" | "}" | "then" | "else" | "do" | "if" | "elif" | "while" | "until"
            | "builtin" | "noglob" | "busybox" | "toybox"
            // Fish's own.
            | "and" | "or" | "not" | "begin" => rest,
            "exec" => skip_options(rest, &["-a"]),
            // `command -v rm` only looks it up.
            "command" if short_flag(&rest[..rest.len().min(1)], 'v')
                || short_flag(&rest[..rest.len().min(1)], 'V') => return,
            "command" => skip_options(rest, &[]),
            "for" | "case" | "select" | "done" | "fi" | "esac" => return,
            // `function NAME { …`
            "function" => rest.get(1..).unwrap_or_default(),
            // `coproc COMMAND` or `coproc NAME { …`
            "coproc" if rest.get(1).is_some_and(|w| w == "{") => &rest[1..],
            "coproc" => rest,
            "time" => skip_options(rest, &["-f", "--format", "-o", "--output"]),
            _ if is_assignment(first) => rest,
            "sudo" => {
                reasons.push(ROOT);
                skip_options(
                    rest,
                    &["-u", "-g", "-h", "-p", "-C", "-D", "-r", "-t", "-U"],
                )
            }
            "doas" => {
                reasons.push(ROOT);
                skip_options(rest, &["-u", "-C"])
            }
            "pkexec" | "run0" => {
                reasons.push(ROOT);
                skip_options(
                    rest,
                    &["--user", "-u", "--unit", "--property", "--description"],
                )
            }
            "su" => {
                reasons.push(ROOT);
                return;
            }
            "env"
                if let Some(at) = rest.iter().position(|w| w == "-S" || w == "--split-string") =>
            {
                check_line(&rest[at + 1..].join(" "), around, reasons, depth);
                return;
            }
            "env" => {
                let rest = skip_options(rest, &["-u", "--unset", "-C", "--chdir", "-S"]);
                let skip = rest.iter().take_while(|w| is_assignment(w)).count();
                &rest[skip..]
            }
            "nohup" | "unbuffer" | "setsid" => skip_options(rest, &[]),
            "stdbuf" => skip_options(rest, &["-i", "--input", "-o", "--output", "-e", "--error"]),
            "nice" => skip_options(rest, &["-n", "--adjustment"]),
            "ionice" => skip_options(rest, &["-c", "--class", "-n", "--classdata"]),
            // The priority may be left out.
            "chrt" => {
                let rest = skip_options(rest, &["-T", "-P", "-D"]);
                let number = rest.first().is_some_and(|w| w.parse::<u32>().is_ok());
                &rest[usize::from(number)..]
            }
            // The CPUs come first (`-c` only says how they're written).
            "taskset" => skip_options(rest, &[]).get(1..).unwrap_or_default(),
            "timeout" => {
                let rest = skip_options(rest, &["-s", "--signal", "-k", "--kill-after"]);
                rest.get(1..).unwrap_or_default()
            }
            "xargs" => skip_options(
                rest,
                &[
                    // Not -i, -l and -e: their values are attached, if any.
                    "-I",
                    "-n",
                    "-P",
                    "-d",
                    "-L",
                    "-s",
                    "-E",
                    "-a",
                    "--max-args",
                    "--max-chars",
                    "--max-procs",
                    "--process-slot-var",
                    "--delimiter",
                    "--arg-file",
                ],
            ),
            "strace" | "ltrace" => skip_options(
                rest,
                &[
                    "-e", "-o", "-p", "-s", "-S", "-u", "-E", "-a", "-b", "-I", "-O", "-P", "-X",
                ],
            ),
            "unshare" => skip_options(rest, &["-R", "-w", "-S", "-G"]),
            "systemd-run" => skip_options(
                rest,
                &[
                    "-u",
                    "--unit",
                    "-p",
                    "--property",
                    "-E",
                    "--setenv",
                    "-M",
                    "-H",
                    "--description",
                    "--slice",
                    "--uid",
                    "--gid",
                    "--nice",
                    "--working-directory",
                    "--on-active",
                    "--on-boot",
                    "--on-startup",
                    "--on-unit-active",
                    "--on-unit-inactive",
                    "--on-calendar",
                    "--timer-property",
                ],
            ),
            "flock" => {
                let options = &["-w", "--wait", "--timeout", "-E", "--conflict-exit-code"];
                // The lock file, then a command or `-c SCRIPT`.
                let rest = skip_options(rest, options).get(1..).unwrap_or_default();
                match rest {
                    [flag, script, ..] if flag == "-c" || flag == "--command" => {
                        check_line(script, around, reasons, depth);
                        return;
                    }
                    _ => rest,
                }
            }
            "parallel" => {
                let options = &[
                    "-j",
                    "--jobs",
                    "-a",
                    "--arg-file",
                    "-I",
                    "-n",
                    "-N",
                    "-L",
                    "--joblog",
                ];
                let rest = skip_options(rest, options);
                let inputs = rest.iter().position(|w| w.starts_with(":::"));
                let command = &rest[..inputs.unwrap_or(rest.len())];
                check_line(&command.join(" "), around, reasons, depth);
                return;
            }
            "watch" => {
                let rest = skip_options(rest, &["-n", "--interval", "-d"]);
                let joined = rest.join(" ");
                check_line(&joined, around, reasons, depth);
                return;
            }
            shell if SHELLS.contains(&shell) => {
                if let Some(at) = rest
                    .iter()
                    .position(|w| w.starts_with('-') && !w.starts_with("--") && w.contains('c'))
                    && let Some(script) = rest.get(at + 1)
                {
                    check_line(script, around, reasons, depth);
                } else if let Some(script) = skip_options(rest, &["-o", "-O", "--rcfile"]).first() {
                    around.scripts.borrow_mut().push(script.clone());
                }
                return;
            }
            "eval" => {
                check_line(&rest.join(" "), around, reasons, depth);
                return;
            }
            // `trap 'rm x' EXIT` runs it later.
            "trap" => {
                if let Some(script) = skip_options(rest, &[]).first() {
                    check_line(script, around, reasons, depth);
                }
                return;
            }
            "nix-shell" => {
                if let Some(at) = rest.iter().position(|w| w == "--run" || w == "--command")
                    && let Some(script) = rest.get(at + 1)
                {
                    check_line(script, around, reasons, depth);
                }
                return;
            }
            "nix" if matches!(rest.first().map(String::as_str), Some("shell" | "develop")) => {
                match rest.iter().position(|w| w == "-c" || w == "--command") {
                    Some(at) => &rest[at + 1..],
                    None => return,
                }
            }
            _ => break,
        };
    }
    let Some(first) = words.first() else { return };
    let args = &words[1..];
    if first.contains('/') {
        around.scripts.borrow_mut().push(first.clone());
    }
    let verbs: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|word| !word.starts_with('-'))
        .take(2)
        .collect();
    let has = |flags: &[&str]| args.iter().any(|word| flags.contains(&word.as_str()));
    match name(first) {
        "source" | "." => around.scripts.borrow_mut().extend(args.first().cloned()),
        "rm" | "unlink" => {
            let targets: Vec<&String> = args.iter().filter(|w| !w.starts_with('-')).collect();
            if targets.is_empty() || !targets.iter().all(|t| is_temporary(t)) {
                reasons.push(DELETE);
            }
        }
        "shred" | "srm" | "wipe" | "trash-empty" => reasons.push(DELETE),
        "gio" if matches!(args.first().map(String::as_str), Some("remove" | "rm")) => {
            reasons.push(DELETE)
        }
        "gio"
            if args.first().is_some_and(|w| w == "trash")
                && args.iter().any(|w| w == "--empty") =>
        {
            reasons.push(DELETE)
        }
        "find" => {
            if args.iter().any(|w| w == "-delete") {
                reasons.push(DELETE);
            }
            let mut i = 0;
            while i < args.len() {
                if matches!(args[i].as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
                    let end = args[i + 1..]
                        .iter()
                        .position(|w| w == ";" || w == "+")
                        .map_or(args.len(), |at| i + 1 + at);
                    check(&args[i + 1..end], around, reasons, depth + 1);
                    i = end;
                }
                i += 1;
            }
        }
        "fd" | "fdfind" => {
            // `-x COMMAND`, also at the end of flags written together (`-Hx`).
            let at = args.iter().position(|w| {
                matches!(w.as_str(), "--exec" | "--exec-batch")
                    || (w.starts_with('-') && !w.starts_with("--") && w.ends_with(['x', 'X']))
            });
            if let Some(at) = at {
                let command = &args[at + 1..];
                let end = command.iter().position(|w| w == ";");
                check(
                    &command[..end.unwrap_or(command.len())],
                    around,
                    reasons,
                    depth + 1,
                );
            }
        }
        SCRIPT_DELETES => reasons.push(DELETE),
        // `python3 -c '…'`: the code is one of the arguments.
        command if is_interpreter(command) => {
            let inline = args.iter().position(|word| {
                matches!(word.as_str(), "--eval" | "--print" | "eval")
                    || (word.starts_with('-') && !word.starts_with("--"))
                        && word.ends_with(['c', 'e', 'E', 'p', 'r'])
            });
            // After a script's name, options are the script's own.
            if let Some(at) = inline
                && skip_options(&args[..at], &["-W", "-X", "-r", "-I", "-M"]).is_empty()
                && args.get(at + 1).is_some_and(|code| code_deletes(code))
            {
                reasons.push(DELETE);
            }
        }
        "rsync"
            if args.iter().any(|word| word.starts_with("--del"))
                && !has(&["--dry-run"])
                && !short_flag(args, 'n')
                && !args.last().is_some_and(|target| is_temporary(target)) =>
        {
            reasons.push(DELETE)
        }
        "btrfs" if verbs == ["subvolume", "delete"] => reasons.push(DELETE),
        "zfs" | "zpool" if verbs.first() == Some(&"destroy") => reasons.push(DISK),
        "gh" if verbs == ["repo", "delete"] => reasons.push(GITHUB),
        "nix-collect-garbage"
            if has(&["-d", "--delete-old", "--delete-older-than"]) && !has(&["--dry-run"]) =>
        {
            reasons.push(GENERATIONS)
        }
        "nix-env" if has(&["--delete-generations"]) => reasons.push(GENERATIONS),
        "nix" if verbs == ["profile", "wipe-history"] => reasons.push(GENERATIONS),
        "home-manager"
            if matches!(
                verbs.first(),
                Some(&("expire-generations" | "remove-generations"))
            ) =>
        {
            reasons.push(GENERATIONS)
        }
        "wipefs" | "fdisk" | "sfdisk" | "parted" | "sgdisk" | "blkdiscard" => reasons.push(DISK),
        command if command.starts_with("mkfs") => reasons.push(DISK),
        "dd" if args.iter().any(|w| w.starts_with("of=/dev/")) => reasons.push(DISK),
        "nixos-rebuild" | "nixos-rebuild-ng"
            if args
                .iter()
                .any(|w| matches!(w.as_str(), "switch" | "boot" | "test")) =>
        {
            reasons.push(NIXOS)
        }
        "shutdown" | "reboot" | "poweroff" | "halt" => reasons.push(POWER),
        "systemctl" => systemctl(args, reasons),
        "loginctl" => match args
            .iter()
            .find(|w| !w.starts_with('-'))
            .map(String::as_str)
        {
            Some("poweroff" | "reboot" | "suspend" | "hibernate" | "hybrid-sleep") => {
                reasons.push(POWER)
            }
            Some(verb) if verb.starts_with("terminate-") || verb.starts_with("kill-") => {
                reasons.push(SESSION)
            }
            // Anyone in the room can talk to RECA.
            Some("unlock-session" | "unlock-sessions") => reasons.push(UNLOCK),
            _ => {}
        },
        carrier if CARRIERS.contains(&carrier) => {
            for (at, word) in args.iter().enumerate() {
                if word.contains(char::is_whitespace) {
                    check_line(word, around, reasons, depth);
                } else if !word.starts_with('-') && !CARRIERS.contains(&name(word)) {
                    check(&args[at..], around, reasons, depth + 1);
                }
            }
        }
        "hyprctl" => hyprctl(&args.join(" "), around, reasons, depth),
        "kill" => {
            if !kill_targets_ours(args, around) {
                reasons.push(KILL);
            }
        }
        "pkill" | "killall" | "xkill" | "killall5" => reasons.push(KILL),
        "fuser" if short_flag(args, 'k') => reasons.push(KILL),
        "git" => git(args, reasons),
        _ => {}
    }
}

fn check_line(line: &str, around: &Around, reasons: &mut Vec<&'static str>, depth: usize) {
    let mut commands = Vec::new();
    split(line, &mut commands, depth + 1);
    for words in &commands {
        check(words, around, reasons, depth + 1);
    }
}

/// Scratch files: deleting them needs no approval, unless it's everything
/// there is (`/tmp/*`), which other programs are using.
fn is_temporary(path: &str) -> bool {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let folders = ["/tmp", "/dev/shm"].into_iter().chain(runtime.as_deref());
    !path.contains("..")
        && !path.contains('\0')
        && folders
            .filter(|folder| !folder.is_empty())
            .filter_map(|folder| path.strip_prefix(folder)?.strip_prefix('/'))
            .any(|inside| {
                let first = inside.split('/').find(|part| !matches!(*part, "" | "."));
                first.is_some_and(|name| name.contains(|c| !"*?.".contains(c)))
            })
}

/// Programs that run another one given somewhere among their arguments, as
/// words or as one text: terminals (`kitty --class x sh -c '…'`),
/// multiplexers (`tmux new -d 'rm x'`) and the like.
const CARRIERS: [&str; 18] = [
    "kitty",
    "foot",
    "footclient",
    "alacritty",
    "ghostty",
    "wezterm",
    "konsole",
    "xterm",
    "tmux",
    "screen",
    "script",
    "uwsm",
    "uwsm-app",
    "app2unit",
    "direnv",
    "dbus-run-session",
    "systemd-inhibit",
    "firejail",
];

/// What Hyprland is told to do, in Lua (`hl.dsp.exit()`) or the older way
/// (`dispatch exit`), including the shell commands it runs.
fn hyprctl(request: &str, around: &Around, reasons: &mut Vec<&'static str>, depth: usize) {
    let words: Vec<&str> = request
        .split(|c: char| c.is_whitespace() || c == ';')
        .collect();
    let dispatches = |name: &str| words.windows(2).any(|pair| pair == ["dispatch", name]);
    if request.contains("dsp.exit") || dispatches("exit") {
        reasons.push(SESSION);
    }
    if request.contains("window.kill") || dispatches("killwindow") || words.first() == Some(&"kill")
    {
        reasons.push(KILL);
    }
    for call in ["exec_cmd(", "exec_raw("] {
        for (at, _) in request.match_indices(call) {
            check_line(
                &lua_text(&request[at + call.len()..]),
                around,
                reasons,
                depth,
            );
        }
    }
    for call in ["dispatch exec ", "dispatch execr "] {
        for (at, _) in request.match_indices(call) {
            // `[workspace 5 silent] kitty`: rules for the window come first.
            let command = request[at + call.len()..].trim_start();
            let command = match command.strip_prefix('[') {
                Some(rules) => rules.split_once(']').map_or("", |(_, command)| command),
                None => command,
            };
            check_line(command, around, reasons, depth);
        }
    }
}

/// The string a piece of Lua starts with: `"…"`, `'…'` or `[[…]]`.
fn lua_text(lua: &str) -> String {
    let lua = lua.trim_start();
    if let Some(text) = lua.strip_prefix("[[") {
        return text.split("]]").next().unwrap_or_default().to_owned();
    }
    let mut chars = lua.chars();
    let Some(quote @ ('"' | '\'')) = chars.next() else {
        return String::new();
    };
    let mut text = String::new();
    while let Some(c) = chars.next().filter(|c| *c != quote) {
        match c {
            '\\' => match chars.next() {
                Some('n') => text.push('\n'),
                other => text.extend(other),
            },
            c => text.push(c),
        }
    }
    text
}

fn systemctl(args: &[String], reasons: &mut Vec<&'static str>) {
    let user = args.iter().any(|w| w == "--user");
    let verb = args
        .iter()
        .find(|w| !w.starts_with('-'))
        .map(String::as_str)
        .unwrap_or_default();
    match verb {
        "poweroff"
        | "reboot"
        | "halt"
        | "suspend"
        | "hibernate"
        | "hybrid-sleep"
        | "suspend-then-hibernate"
        | "kexec"
        | "soft-reboot" => reasons.push(POWER),
        "start" | "stop" | "restart" | "try-restart" | "reload" | "reload-or-restart"
        | "enable" | "disable" | "reenable" | "mask" | "unmask" | "kill" | "isolate"
        | "daemon-reload" | "edit" | "set-property" | "revert" | "link"
            if !user =>
        {
            reasons.push(SERVICES)
        }
        _ => {}
    }
}

/// `kill` that only signals processes the agent started (or only checks or
/// lists signals) needs no approval.
fn kill_targets_ours(args: &[String], around: &Around) -> bool {
    let mut targets = Vec::new();
    let mut signal_zero = false;
    let mut options = true;
    let mut i = 0;
    while i < args.len() {
        let word = args[i].as_str();
        if !options || !word.starts_with('-') || word.len() == 1 {
            options = false;
            targets.push(word);
        } else if word == "--" {
            options = false;
        } else if matches!(word, "-l" | "-L" | "--list" | "--table") {
            return true;
        } else if matches!(word, "-s" | "-n" | "--signal") {
            i += 1;
            signal_zero = args.get(i).is_some_and(|signal| signal == "0");
        } else {
            // -9, -KILL, -SIGTERM, -s9 …
            signal_zero = word == "-0" || word == "-s0";
        }
        i += 1;
    }
    if signal_zero {
        return true;
    }
    // The shell's own background jobs.
    let own_job = |target: &str| target == "$!" || target.starts_with('%');
    !targets.is_empty()
        && targets.iter().all(|target| {
            own_job(target)
                || target
                    .parse::<i32>()
                    .is_ok_and(|pid| pid > 1 && (around.ours)(pid))
        })
}

fn git(args: &[String], reasons: &mut Vec<&'static str>) {
    // Global options before the subcommand.
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') {
        if matches!(
            args[i].as_str(),
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"
        ) {
            i += 1;
        }
        i += 1;
    }
    let Some(sub) = args.get(i) else { return };
    let rest = &args[i + 1..];
    match sub.as_str() {
        "push" => {
            let forced = rest.iter().any(|w| {
                matches!(w.as_str(), "--force" | "--mirror" | "--delete" | "--prune")
                    || w.starts_with("--force-with-lease")
            }) || short_flag(rest, 'f')
                || short_flag(rest, 'd')
                || rest
                    .iter()
                    .filter(|w| !w.starts_with('-'))
                    .skip(1)
                    .any(|refspec| refspec.starts_with('+') || refspec.starts_with(':'));
            if forced {
                reasons.push(GIT_FORCE);
            }
        }
        "reset" if rest.iter().any(|w| w == "--hard") => reasons.push(GIT_RESET),
        "clean" if rest.iter().any(|w| w == "--force") || short_flag(rest, 'f') => {
            reasons.push(GIT_CLEAN)
        }
        "branch"
            if rest.iter().any(|w| w == "--delete")
                || short_flag(rest, 'd')
                || short_flag(rest, 'D') =>
        {
            reasons.push(GIT_BRANCH)
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reasons(line: &str) -> Vec<&'static str> {
        review(line, &|pid| pid == 4242, None).0
    }

    #[test]
    fn ordinary_commands_pass() {
        for line in [
            "ls -la ~/Downloads",
            "gio trash ~/old.txt",
            "echo 'rm -rf /' > notes.txt",
            "grep -r \"sudo\" .",
            "cargo build 2>&1 | tail -n 20",
            "rm /tmp/reca-shot.png",
            "rm -f /tmp/a /tmp/b 2>/dev/null",
            "rm -rf /tmp/shots/* /tmp/reca-*.png /dev/shm/x",
            "git push origin main",
            "git branch --list",
            "systemctl --user restart reca",
            "kill 4242",
            "kill -0 999",
            "sleep 9 & kill $!",
            "kill -9 %1 4242",
            "kill -l",
            "find . -name '*.rs' -exec wc -l {} +",
            "# rm -rf ~\nls",
            "hyprctl dispatch 'hl.dsp.focus({ window = \"address:0x1\" })'",
            "nixos-rebuild build",
        ] {
            assert_eq!(reasons(line), Vec::<&str>::new(), "{line}");
        }
    }

    #[test]
    fn wrappers_and_odd_quotes_hide_nothing() {
        for line in [
            r#"echo $'it\'s done'; rm -rf ~/x"#,
            r#"echo "$(echo $'it\'s')"; rm x"#,
            r#"x=$(echo $'a\')'); rm x"#,
            r#"$'rm' x"#,
            r#"function f { rm -rf ~/x; }; f"#,
            r#"function f() { rm x; }"#,
            r#"env -S 'rm -rf x'"#,
            r#"env -i A=1 rm x"#,
            r#"coproc rm x"#,
            r#"coproc JOB { rm x; }"#,
            r#"time -p rm x"#,
            r#"/usr/bin/time -f %e rm x"#,
            r#"busybox rm x"#,
            r#"flock /tmp/l rm x"#,
            r#"flock -w 5 /tmp/l -c 'rm x'"#,
            r#"parallel -j 4 rm ::: a b"#,
            r#"parallel 'rm {}' ::: a b"#,
            r#"strace -f -o t rm x"#,
            r#"systemd-run --user --unit x rm y"#,
            r#"unshare -r rm x"#,
            r#"kitty --class x sh -c 'rm x; read'"#,
            r#"setsid -f foot rm x >/dev/null"#,
            r#"tmux new-session -d -s work 'cd x && rm -r y'"#,
            r#"tmux send-keys -t work 'rm x' Enter"#,
            r#"uwsm app -- rm x"#,
            r#"script -qc 'rm x' log"#,
            r#"ls | xargs -i rm {}"#,
            r#"ls | xargs -0 -l --max-chars 99 rm"#,
            r#"stdbuf -o L rm x"#,
            r#"taskset -c 0-3 rm x"#,
            r#"taskset 0x1 rm x"#,
            r#"chrt -r 10 rm x"#,
            r#"chrt --idle rm x"#,
            r#"nice -n 5 ionice -c 3 rm x"#,
            r#"command -p rm x"#,
            r#"exec -a ls rm x"#,
            r#"trap 'rm -rf ~/x' EXIT"#,
            r#"fd -e log -x rm"#,
            r#"fd -HX rm -f {} \;"#,
            r#"fd --exec sh -c 'rm {}'"#,
            r#"fish -c 'test -e x; and rm x'"#,
        ] {
            assert_eq!(reasons(line), [DELETE], "{line}");
        }
        for line in [
            r#"echo $'it\'s "fine"'"#,
            r#"printf $'a\tb'"#,
            r#"echo "costs $'5'""#,
            r#"echo "$'"; ls"#,
            r#"function f { ls; }; f"#,
            r#"time -p ls"#,
            r#"flock /tmp/l ls"#,
            r#"parallel echo ::: rm"#,
            r#"systemd-run --user --unit rm ls"#,
            r#"strace -e trace=file ls"#,
            r#"env -u rm ls"#,
            r#"setsid -f kitty --title 'my notes' nvim ~/rm.md"#,
            r#"tmux kill-session -t work"#,
            r#"alacritty -e htop"#,
            r#"command -v rm"#,
            r#"command -V rm"#,
            r#"command"#,
            r#"taskset -p 1234"#,
            r#"chrt"#,
            r#"trap - EXIT"#,
            r#"trap 'echo bye' EXIT"#,
            r#"fd rm -x wc -l"#,
            r#"fd rm"#,
            r#"time"#,
        ] {
            assert_eq!(reasons(line), Vec::<&str>::new(), "{line}");
        }
    }

    #[test]
    fn risky_commands_are_caught() {
        let cases: [(&str, &[&str]); 27] = [
            ("rm -rf ~/Projects/old", &[DELETE]),
            ("rm -rf /tmp/*", &[DELETE]),
            ("rm -rf /tmp/./.*", &[DELETE]),
            ("rm -rf /tmp/", &[DELETE]),
            ("rm -rf /tmpfoo/x", &[DELETE]),
            ("cd /tmp && rm x", &[DELETE]),
            ("rm /tmp/../home/me/x", &[DELETE]),
            ("ls; /usr/bin/rm notes.txt", &[DELETE]),
            ("find ~ -name '*.log' -delete", &[DELETE]),
            ("find . -type f -exec rm {} \\;", &[DELETE]),
            ("ls *.bak | xargs -n 1 rm", &[DELETE]),
            ("bash -lc 'rm -r build'", &[DELETE]),
            ("echo $(rm -rf ~/x)", &[DELETE]),
            ("sudo nixos-rebuild switch", &[ROOT, NIXOS]),
            ("sudo -u root ls", &[ROOT]),
            ("FOO=1 doas rm x", &[ROOT, DELETE]),
            ("systemctl suspend", &[POWER]),
            ("systemctl restart sshd", &[SERVICES]),
            ("loginctl terminate-session 2", &[SESSION]),
            ("loginctl unlock-session", &[UNLOCK]),
            ("hyprctl dispatch exit", &[SESSION]),
            ("pkill firefox", &[KILL]),
            ("kill -9 $! 1234", &[KILL]),
            ("git push --force origin main", &[GIT_FORCE]),
            ("git -C repo push origin +main", &[GIT_FORCE]),
            (
                "git reset --hard HEAD~1 && git clean -fdx",
                &[GIT_RESET, GIT_CLEAN],
            ),
            ("git branch -D feature", &[GIT_BRANCH]),
        ];
        for (line, expected) in cases {
            assert_eq!(reasons(line), expected.to_vec(), "{line}");
        }
    }

    #[test]
    fn deleting_without_rm_is_caught() {
        for (line, reason) in [
            (
                r#"python3 -c 'import shutil; shutil.rmtree("/home/me/x")'"#,
                DELETE,
            ),
            (
                "python3 - <<'EOF'\nimport os\nfor f in old: os.remove(f)\nEOF",
                DELETE,
            ),
            (
                "nix-shell -p python3 --run \"python -c 'p.unlink(True)'\"",
                DELETE,
            ),
            ("node -e 'fs.rmSync(dir, {recursive: true})'", DELETE),
            ("perl -we 'unlink glob q(*.txt)'", DELETE),
            ("rsync -a --delete-after empty/ ~/Documents/", DELETE),
            ("btrfs subvolume delete /home/old", DELETE),
            ("zpool destroy tank", DISK),
            ("gh repo delete me/x --yes", GITHUB),
            ("nix-collect-garbage -d", GENERATIONS),
            ("nix profile wipe-history --older-than 7d", GENERATIONS),
            ("home-manager expire-generations '-7 days'", GENERATIONS),
        ] {
            assert_eq!(reasons(line), [reason], "{line}");
        }
        for line in [
            r#"python3 -c 'import os; os.remove("/tmp/scratch.txt")'"#,
            "python3 - <<'EOF'\nprint(sorted(files))\nEOF",
            "python3 tidy.py -c 'os.remove(x)' | grep unlink",
            "grep -rn 'shutil.rmtree(' src",
            "cat > notes.md <<'EOF'\nUse os.remove(path).\nEOF",
            "rsync -a --delete a/ /tmp/copy/",
            "rsync -an --delete a/ b/",
            "rsync -a a/ b/",
            "nix-collect-garbage",
            "gh repo view me/x",
        ] {
            assert!(reasons(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn printed_scripts_and_case_patterns_hide_nothing() {
        for line in [
            r#"echo 'rm x' | bash"#,
            r#"printf 'cd ~\nrm x\n' | tee log | sh -e"#,
            r#"{ echo ls; echo rm x; } | sudo -u me bash -s"#,
            r#"echo 'rm x' | bash --norc"#,
            r#"if true; then { echo 'rm x' | bash; }; fi"#,
            "echo $(echo `case a in b|a) rm x;; esac`\n)",
            r#"source <(echo rm x)"#,
            r#"bash <(echo 'rm x')"#,
            r#"eval "$(echo rm x)""#,
            r#"bash -c "$(echo 'rm x')""#,
            "echo \"$(case a in a) rm x;; esac)\"",
            "echo \"$(case a in (b) :;; a|c) rm x ;; esac)\"; ls",
            "echo \"$(case a in a) :;; esac)\"; rm x",
            "echo \"$(echo case)\"; rm x",
            "echo \"$(echo in case)\" in; rm x",
            "echo \"$(ls # it's (\n)\"; rm x",
            "echo \"$(echo a#\"'\")\"; rm x",
        ] {
            let found = reasons(line);
            assert!(found.contains(&DELETE), "{line}: {found:?}");
        }
        for line in [
            "echo 'rm x' | cat",
            "echo 'rm x'; bash build.sh",
            "echo 'rm x' | bash count.sh",
            "echo 'rm x' || bash",
            "diff <(echo rm x) <(echo ls)",
            "echo \"$(case a in a) ls;; esac)\"; ls",
        ] {
            assert_eq!(reasons(line), Vec::<&str>::new(), "{line}");
        }
    }

    #[test]
    fn commands_for_hyprland_are_checked() {
        let cases: [(&str, &[&str]); 14] = [
            (r#"hyprctl dispatch 'hl.dsp.exit()'"#, &[SESSION]),
            (
                r#"hyprctl --batch "dispatch workspace 2; dispatch exit""#,
                &[SESSION],
            ),
            (r#"hyprctl -i 0 dispatch exit"#, &[SESSION]),
            (r#"hyprctl eval 'hl.dispatch(hl.dsp.exit())'"#, &[SESSION]),
            (
                r#"hyprctl dispatch 'hl.dsp.exec_cmd("rm -rf ~/x")'"#,
                &[DELETE],
            ),
            (
                r#"hyprctl dispatch "hl.dsp.exec_cmd('sh -c \\'rm x\\'')""#,
                &[DELETE],
            ),
            (r#"hyprctl eval 'hl.exec_cmd([[sudo ls]])'"#, &[ROOT]),
            (
                r#"hyprctl dispatch exec '[workspace 5 silent] rm x'"#,
                &[DELETE],
            ),
            (r#"hyprctl dispatch 'hl.dsp.window.kill()'"#, &[KILL]),
            (r#"hyprctl kill"#, &[KILL]),
            (
                r#"hyprctl dispatch 'hl.dsp.exec_cmd("kitty", { workspace = "5 silent" })'"#,
                &[],
            ),
            (r#"hyprctl dispatch exec '[float] kitty nvim'"#, &[]),
            (
                r#"hyprctl dispatch 'hl.dsp.window.close({ window = "title:exit" })'"#,
                &[],
            ),
            (r#"hyprctl clients -j | grep exit"#, &[]),
        ];
        for (line, expected) in cases {
            assert_eq!(reasons(line), expected.to_vec(), "{line}");
        }
    }

    #[test]
    fn heredocs_hide_nothing_after_them() {
        let cases: [(&str, &[&str]); 12] = [
            // An apostrophe or bracket in the text isn't shell syntax.
            ("cat > a.md <<'EOF'\nI don't :(\nEOF\nrm -rf ~/x", &[DELETE]),
            (
                "git commit -m \"$(cat <<'EOF'\nDon't (really\nEOF\n)\" && git push --force",
                &[GIT_FORCE],
            ),
            ("cat <<-END | tee a.txt\n\tit's\n\tEND\nsudo ls", &[ROOT]),
            ("cat <<A <<B\nit's\nA\nisn't\nB\nrm ~/x", &[DELETE]),
            // The shell runs these while it reads the text.
            ("cat > a.md <<EOF\nit's $(rm ~/x)\nEOF", &[DELETE]),
            ("cat > a.md <<'EOF'\nit's $(rm ~/x)\nEOF", &[]),
            // Scripts count, notes about commands don't.
            ("bash <<'EOF'\nrm -rf ~/x\nEOF", &[DELETE]),
            ("cat > x.sh <<'EOF'\nrm -rf ~/x\nEOF\nbash x.sh", &[DELETE]),
            (
                "cat > notes.md <<'EOF'\nsudo nixos-rebuild switch\nEOF",
                &[],
            ),
            (
                "cat > notes.md <<'EOF'\nsudo ls\nEOF\nbash notes.md",
                &[ROOT],
            ),
            ("bash <<< 'rm -rf ~/x'", &[DELETE]),
            // No heredoc at all.
            ("echo $((1 << 3)) && rm ~/x", &[DELETE]),
        ];
        for (line, expected) in cases {
            assert_eq!(reasons(line), expected.to_vec(), "{line}");
        }
    }

    #[test]
    fn new_scripts_are_looked_into() {
        let folder = std::env::temp_dir().join(format!("reca-scripts-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).unwrap();
        write("clean.sh", "#!/usr/bin/env bash\ncd ~/x\nrm -rf build\n");
        write("sub/outer", "echo hi\n../clean.sh\n");
        write("fine.sh", "#!/bin/sh\nls\n./fine.sh\n");
        write("tool.py", "#!/usr/bin/env python3\nrm = 1\n");
        write("old.sh", "rm -rf ~/x\n");
        let week_ago = std::time::SystemTime::now() - Duration::from_secs(7 * 24 * 3600);
        let old = std::fs::File::options()
            .write(true)
            .open(folder.join("old.sh"));
        old.unwrap().set_modified(week_ago).unwrap();
        let review = |line: &str| {
            let (reasons, scripts) = review(line, &|_| false, Some(&folder));
            let names = scripts.iter().map(|(path, _)| {
                let name = path.file_name().unwrap();
                name.to_string_lossy().into_owned()
            });
            (reasons, names.collect::<Vec<_>>())
        };
        let absolute = format!("setsid -f {}/clean.sh >/dev/null", folder.display());
        for line in [
            "bash clean.sh",
            "./clean.sh --all",
            "bash -eu clean.sh",
            "source clean.sh",
            "cd sub && ./outer",
            "FOO=1 nohup sh sub/../clean.sh &",
            &absolute,
        ] {
            assert_eq!(
                review(line),
                (vec![DELETE], vec!["clean.sh".to_owned()]),
                "{line}"
            );
        }
        for line in [
            "./fine.sh",
            "./tool.py",
            "bash old.sh",
            "cat clean.sh",
            "bash missing.sh",
            "bash sub",
        ] {
            assert_eq!(review(line), (Vec::new(), Vec::new()), "{line}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn what_cant_be_checked_needs_approval() {
        let deep = "$(".repeat(12) + "rm x" + &")".repeat(12);
        assert_eq!(reasons(&deep), [UNCLEAR]);
        let nested = "eval ".repeat(12) + "ls";
        assert_eq!(reasons(&nested), [UNCLEAR]);
        // Every word could be a program that runs all the ones after it.
        assert_eq!(reasons(&"tmux env ".repeat(60)), [UNCLEAR]);
        let long = "case a in a) ls;; esac; echo \"$(ls)\"\n".repeat(5_000);
        assert_eq!(reasons(&long), Vec::<&str>::new());
    }

    /// Whatever it's given, it neither panics nor hangs.
    #[test]
    fn odd_syntax_is_survived() {
        let parts: Vec<char> = "$(`'\"\\<<<-&>|;)# \n\tEOFrm/é{}".chars().collect();
        let mut seed = 7u64;
        for _ in 0..20_000 {
            let line: String = (0..24)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    parts[(seed >> 33) as usize % parts.len()]
                })
                .collect();
            reasons(&line);
        }
    }

    #[test]
    fn substitutions_never_look_like_commands() {
        assert_eq!(reasons("$(which rm) x"), Vec::<&str>::new());
        assert_eq!(reasons("\"$(echo rm)\" x"), Vec::<&str>::new());
        assert_eq!(reasons("echo \"`rm x`\""), vec![DELETE]);
    }

    #[test]
    fn decisions_reach_the_model() {
        let allow = decision_json(&Decision::Allow, &[DELETE]);
        assert_eq!(allow["hookSpecificOutput"]["permissionDecision"], "allow");
        let deny = decision_json(&Decision::Deny("the user denied it"), &[DELETE, ROOT]);
        assert_eq!(deny["hookSpecificOutput"]["permissionDecision"], "deny");
        let reason = deny["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap();
        assert!(reason.starts_with(
            "Not run: this command permanently deletes files and runs with root privileges, \
             and the user denied it."
        ));
        let failed = decision_json(&Decision::Failed("RECA is not running".into()), &[KILL]);
        assert_eq!(failed["hookSpecificOutput"]["permissionDecision"], "deny");
    }

    /// Claude Code runs hooks with `sh -c`, and only exit code 2 blocks.
    #[test]
    fn a_hook_that_cant_run_blocks() {
        let run = |exe: &str| {
            let output = std::process::Command::new("sh")
                .args(["-c", &hook_command(Path::new(exe), "approve")])
                .output()
                .unwrap();
            let stderr = String::from_utf8(output.stderr).unwrap();
            (output.status.code(), stderr.contains("couldn't check"))
        };
        assert_eq!(run("/nonexistent/it's reca"), (Some(2), true));
        assert_eq!(run("false"), (Some(2), true));
        assert_eq!(run("true"), (Some(0), false));
    }

    /// As when a stuck or crashed Claude Code is killed: its shell stays.
    #[tokio::test]
    async fn a_hook_notices_that_claude_code_is_gone() {
        assert_eq!(
            parent_of(std::process::id() as i32),
            Some(unsafe { libc::getppid() })
        );
        let mut outer = std::process::Command::new("sh")
            .args(["-c", "sh -c 'echo $$; sleep 5; :' & wait"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut output = std::io::BufReader::new(outer.stdout.take().unwrap());
        std::io::BufRead::read_line(&mut output, &mut line).unwrap();
        let shell: i32 = line.trim().parse().unwrap();
        assert_eq!(parent_of(shell), Some(outer.id() as i32));
        outer.kill().unwrap();
        outer.wait().unwrap();
        assert_ne!(parent_of(shell), Some(outer.id() as i32));
        unsafe { libc::kill(shell, libc::SIGKILL) };
        assert_eq!(parent_of(i32::MAX), None);
    }

    #[test]
    fn panel_ids_are_valid() {
        assert_eq!(
            panel_id("toolu_0174fFWxAfCBWCengg3VHEZf"),
            "approve-WCengg3VHEZf"
        );
        assert_eq!(panel_id(""), "approve-");
    }

    #[test]
    fn agent_processes_are_recognised() {
        let mut ours = std::process::Command::new("sleep")
            .arg("5")
            .env(AGENT_ENV, "1")
            .spawn()
            .unwrap();
        let mut theirs = std::process::Command::new("sleep")
            .arg("5")
            .env_remove(AGENT_ENV)
            .spawn()
            .unwrap();
        assert!(started_by_agent(ours.id() as i32));
        assert!(!started_by_agent(theirs.id() as i32));
        assert!(!started_by_agent(i32::MAX));
        let _ = ours.kill();
        let _ = theirs.kill();
        let _ = ours.wait();
        let _ = theirs.wait();
    }
}
