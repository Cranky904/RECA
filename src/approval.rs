//! Asking before risky shell commands. Claude Code runs `reca approve` as a
//! PreToolUse hook before every Bash command (hooks run even with
//! bypassPermissions). Ordinary commands pass straight through. Permanent
//! deletes, root, power and session commands, killing processes the agent
//! didn't start, and destructive git wait for the user's answer in a panel.
//! Anything but an explicit Allow (Deny, closing the panel, no answer within
//! two minutes, RECA not running) denies the command, and the reason goes
//! back to the model as a tool error.

use crate::ipc;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tokio::io::AsyncReadExt;

const WAIT: Duration = Duration::from_secs(120);
const MAX_DEPTH: usize = 8;
const REMOTE: &str =
    "it was asked for on Discord, where risky actions can't be approved (only at the computer)";

const DELETE: &str = "permanently deletes files";
const DISK: &str = "erases a disk or partition";
const ROOT: &str = "runs with root privileges";
const NIXOS: &str = "changes the NixOS system";
const SERVICES: &str = "changes system services";
const POWER: &str = "shuts down, restarts or suspends the computer";
const SESSION: &str = "ends your desktop session";
const KILL: &str = "kills processes RECA didn't start";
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
                    "timeout": WAIT.as_secs() + 30,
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
    let reasons = classify(command, &started_by_agent);
    if reasons.is_empty() {
        return Ok(());
    }
    let description = request["tool_input"]["description"]
        .as_str()
        .unwrap_or_default();
    let id = panel_id(request["tool_use_id"].as_str().unwrap_or_default());
    // Someone on Discord can't see the panel. (If that can't be told, the
    // panel asks, and no answer is a no.)
    let remote = ipc::discord(&json!({"op": "remote"}))
        .await
        .is_ok_and(|result| result["remote"] == true);
    let decision = if remote {
        Decision::Deny(REMOTE)
    } else {
        ask(&id, command, description, &reasons).await
    };
    println!("{}", decision_json(&decision, &reasons));
    Ok(())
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

fn panel_id(tool_use_id: &str) -> String {
    let tail: String = tool_use_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .rev()
        .take(12)
        .collect();
    format!("approve-{}", tail.chars().rev().collect::<String>())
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
        _ = terminate.recv() => Decision::Deny("the task was cancelled"),
        _ = tokio::signal::ctrl_c() => Decision::Deny("the task was cancelled"),
        _ = parent_exit() => Decision::Deny("the task was cancelled"),
    };
    let _ = ipc::desktop(&json!({"op": "panel_close", "id": id})).await;
    decision
}

/// Resolves once the process that ran the hook is gone (we get reparented).
async fn parent_exit() {
    let parent = unsafe { libc::getppid() };
    let mut tick = tokio::time::interval(Duration::from_millis(300));
    loop {
        tick.tick().await;
        if unsafe { libc::getppid() } != parent {
            return;
        }
    }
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

/// Why a command line needs approval (empty when it doesn't).
/// `ours(pid)` says whether the agent started that process.
fn classify(line: &str, ours: &dyn Fn(i32) -> bool) -> Vec<&'static str> {
    let mut commands = Vec::new();
    split(line, &mut commands, 0);
    let mut reasons = Vec::new();
    for words in &commands {
        check(words, ours, &mut reasons, 0);
    }
    let mut unique = Vec::new();
    for reason in reasons {
        if !unique.contains(&reason) {
            unique.push(reason);
        }
    }
    unique
}

/// Splits a shell command line into simple commands (lists of words). It
/// follows quotes, escapes, comments, redirections, pipes and lists, and
/// descends into `$(…)`, backticks and `<(…)`. Words that came from a
/// substitution are marked with a NUL so they never match a command name.
fn split(line: &str, out: &mut Vec<Vec<String>>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let chars: Vec<char> = line.chars().collect();
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut redirect_target = false;
    let mut i = 0;

    let end_word =
        |word: &mut String, in_word: &mut bool, words: &mut Vec<String>, skip: &mut bool| {
            if *in_word {
                if *skip {
                    *skip = false;
                } else {
                    words.push(std::mem::take(word));
                }
                word.clear();
                *in_word = false;
            }
        };
    let end_command = |words: &mut Vec<String>, out: &mut Vec<Vec<String>>| {
        if !words.is_empty() {
            out.push(std::mem::take(words));
        }
    };

    while i < chars.len() {
        let c = chars[i];
        match c {
            ' ' | '\t' => end_word(&mut word, &mut in_word, &mut words, &mut redirect_target),
            '\\' => {
                if let Some(&next) = chars.get(i + 1) {
                    if next != '\n' {
                        word.push(next);
                        in_word = true;
                    }
                    i += 1;
                }
            }
            '\'' => {
                in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    word.push(chars[i]);
                    i += 1;
                }
            }
            '"' => {
                in_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    match chars[i] {
                        '\\' if i + 1 < chars.len() => {
                            i += 1;
                            word.push(chars[i]);
                        }
                        '$' if chars.get(i + 1) == Some(&'(') => {
                            let end = closing_paren(&chars, i + 2);
                            let inner: String = chars[i + 2..end].iter().collect();
                            split(&inner, out, depth + 1);
                            word.push('\0');
                            i = end;
                        }
                        '`' => {
                            let end = closing_backtick(&chars, i + 1);
                            let inner: String = chars[i + 1..end].iter().collect();
                            split(&inner, out, depth + 1);
                            word.push('\0');
                            i = end;
                        }
                        other => word.push(other),
                    }
                    i += 1;
                }
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                let end = closing_paren(&chars, i + 2);
                let inner: String = chars[i + 2..end].iter().collect();
                split(&inner, out, depth + 1);
                word.push('\0');
                in_word = true;
                i = end;
            }
            '`' => {
                let end = closing_backtick(&chars, i + 1);
                let inner: String = chars[i + 1..end].iter().collect();
                split(&inner, out, depth + 1);
                word.push('\0');
                in_word = true;
                i = end;
            }
            '<' | '>' if chars.get(i + 1) == Some(&'(') => {
                // Process substitution.
                end_word(&mut word, &mut in_word, &mut words, &mut redirect_target);
                let end = closing_paren(&chars, i + 2);
                let inner: String = chars[i + 2..end].iter().collect();
                split(&inner, out, depth + 1);
                i = end;
            }
            '<' | '>' => {
                // `2>` names a file descriptor, not an argument.
                if in_word && word.chars().all(|c| c.is_ascii_digit()) {
                    word.clear();
                    in_word = false;
                }
                end_word(&mut word, &mut in_word, &mut words, &mut redirect_target);
                while matches!(chars.get(i + 1), Some('>' | '<' | '&' | '|')) {
                    i += 1;
                }
                redirect_target = true;
            }
            '&' if chars.get(i + 1) == Some(&'>') => {
                end_word(&mut word, &mut in_word, &mut words, &mut redirect_target);
                i += 1;
                while matches!(chars.get(i + 1), Some('>')) {
                    i += 1;
                }
                redirect_target = true;
            }
            ';' | '&' | '|' | '\n' | '(' | ')' => {
                end_word(&mut word, &mut in_word, &mut words, &mut redirect_target);
                redirect_target = false;
                end_command(&mut words, out);
            }
            '#' if !in_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            other => {
                word.push(other);
                in_word = true;
            }
        }
        i += 1;
    }
    end_word(&mut word, &mut in_word, &mut words, &mut redirect_target);
    end_command(&mut words, out);
}

/// The index of the `)` that closes a `(` just before `start` (or the end).
fn closing_paren(chars: &[char], start: usize) -> usize {
    let mut depth = 1;
    let mut i = start;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
            }
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            '(' => depth += 1,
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

fn check(
    words: &[String],
    ours: &dyn Fn(i32) -> bool,
    reasons: &mut Vec<&'static str>,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let mut words = words;
    // Keywords, assignments and wrappers that run the rest as a command.
    loop {
        let Some(first) = words.first() else { return };
        let rest = &words[1..];
        words = match name(first) {
            "!" | "{" | "}" | "then" | "else" | "do" | "if" | "elif" | "while" | "until"
            | "time" | "exec" | "command" | "builtin" | "noglob" => rest,
            "for" | "case" | "select" | "function" | "done" | "fi" | "esac" => return,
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
            "env" => {
                let rest = skip_options(rest, &["-u", "--unset", "-C", "--chdir", "-S"]);
                let skip = rest.iter().take_while(|w| is_assignment(w)).count();
                &rest[skip..]
            }
            "nohup" | "stdbuf" | "unbuffer" => skip_options(rest, &[]),
            "setsid" => skip_options(rest, &[]),
            "nice" | "ionice" | "chrt" | "taskset" => skip_options(rest, &["-n", "-c", "-p"]),
            "timeout" => {
                let rest = skip_options(rest, &["-s", "--signal", "-k", "--kill-after"]);
                rest.get(1..).unwrap_or_default()
            }
            "xargs" => skip_options(
                rest,
                &[
                    "-I",
                    "-i",
                    "-n",
                    "-P",
                    "-d",
                    "-L",
                    "-l",
                    "-s",
                    "-E",
                    "-e",
                    "-a",
                    "--max-args",
                    "--max-procs",
                    "--delimiter",
                    "--arg-file",
                ],
            ),
            "watch" => {
                let rest = skip_options(rest, &["-n", "--interval", "-d"]);
                let joined = rest.join(" ");
                check_line(&joined, ours, reasons, depth);
                return;
            }
            "bash" | "sh" | "zsh" | "dash" | "fish" | "ksh" => {
                if let Some(at) = rest
                    .iter()
                    .position(|w| w.starts_with('-') && !w.starts_with("--") && w.contains('c'))
                    && let Some(script) = rest.get(at + 1)
                {
                    check_line(script, ours, reasons, depth);
                }
                return;
            }
            "eval" => {
                check_line(&rest.join(" "), ours, reasons, depth);
                return;
            }
            "nix-shell" => {
                if let Some(at) = rest.iter().position(|w| w == "--run" || w == "--command")
                    && let Some(script) = rest.get(at + 1)
                {
                    check_line(script, ours, reasons, depth);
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
    match name(first) {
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
                    check(&args[i + 1..end], ours, reasons, depth + 1);
                    i = end;
                }
                i += 1;
            }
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
            _ => {}
        },
        "hyprctl"
            if args.first().is_some_and(|w| w == "dispatch")
                && args[1..]
                    .iter()
                    .any(|w| w == "exit" || w.contains("dsp.exit")) =>
        {
            reasons.push(SESSION)
        }
        "kill" => {
            if !kill_targets_ours(args, ours) {
                reasons.push(KILL);
            }
        }
        "pkill" | "killall" | "xkill" | "killall5" => reasons.push(KILL),
        "fuser" if short_flag(args, 'k') => reasons.push(KILL),
        "git" => git(args, reasons),
        _ => {}
    }
}

fn check_line(
    line: &str,
    ours: &dyn Fn(i32) -> bool,
    reasons: &mut Vec<&'static str>,
    depth: usize,
) {
    let mut commands = Vec::new();
    split(line, &mut commands, depth + 1);
    for words in &commands {
        check(words, ours, reasons, depth + 1);
    }
}

/// Scratch files: deleting them needs no approval.
fn is_temporary(path: &str) -> bool {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    !path.contains("..")
        && !path.contains('\0')
        && (path.starts_with("/tmp/")
            || path.starts_with("/dev/shm/")
            || runtime.is_some_and(|dir| !dir.is_empty() && path.starts_with(&format!("{dir}/"))))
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
fn kill_targets_ours(args: &[String], ours: &dyn Fn(i32) -> bool) -> bool {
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
    !targets.is_empty()
        && targets
            .iter()
            .all(|target| target.parse::<i32>().is_ok_and(|pid| pid > 1 && ours(pid)))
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
        classify(line, &|pid| pid == 4242)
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
            "git push origin main",
            "git branch --list",
            "systemctl --user restart reca",
            "kill 4242",
            "kill -0 999",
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
    fn risky_commands_are_caught() {
        let cases: [(&str, &[&str]); 22] = [
            ("rm -rf ~/Projects/old", &[DELETE]),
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
            ("hyprctl dispatch exit", &[SESSION]),
            ("pkill firefox", &[KILL]),
            ("kill -9 1234", &[KILL]),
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
