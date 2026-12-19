use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};
use std::{ffi::OsString, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    Codex,
    Openrouter,
    Mock,
}

#[derive(Debug, Parser)]
#[command(
    name = "reca-bs",
    version,
    about = "RECA Bullshit — a terminal coding agent",
    after_help = "Short aliases: -re resume, -dw disable web, -ds persist, -fa full access including computer use, -wa workspace only, -no concise, -fno final only.\nNo task opens the interactive REPL. Default access is workspace only. Computer input still requires confirmation. Ctrl+C or Esc cancels. Use -- before literal flags."
)]
pub struct Cli {
    /// Override the saved/preset model (codex/ prefix selects Codex).
    #[arg(short = 'm', long)]
    pub model: Option<String>,
    /// Use the installed, authenticated Codex CLI and its coding tools.
    #[arg(short = 'c', long, conflicts_with = "backend")]
    pub codex: bool,
    /// Reasoning effort; the selected model must support the level.
    #[arg(short = 'r', long, value_parser = ["default", "none", "off", "minimal", "low", "medium", "high", "xhigh", "max"])]
    pub reasoning: Option<String>,
    /// Persist until completion within larger round/time limits (-ds).
    #[arg(long)]
    pub persist: bool,
    /// Allow host filesystem, unsandboxed commands, and confirmed computer use (-fa).
    #[arg(long, conflicts_with = "workspace_only")]
    pub full_access: bool,
    /// Enforce workspace isolation; no computer use or child agents (-wa).
    #[arg(long)]
    pub workspace_only: bool,
    /// Report desktop dependencies without capturing or controlling anything.
    #[arg(long)]
    pub computer_info: bool,
    /// Start fresh instead of reusing this terminal's active session.
    #[arg(long, conflicts_with = "resume")]
    pub new_session: bool,
    /// Concise factual progress without terminal theatrics (-no).
    #[arg(long)]
    pub concise: bool,
    /// Print only the final answer, except necessary diagnostics (-fno).
    #[arg(long)]
    pub final_only: bool,
    /// Show full bounded tool output, commands, and non-sensitive backend settings.
    #[arg(long, alias = "verbose")]
    pub debug: bool,
    /// Explicit provider; mock does not use model credits.
    #[arg(long, value_enum)]
    pub backend: Option<Backend>,
    /// Workspace directory.
    #[arg(short = 'C', long, default_value = ".")]
    pub workspace: PathBuf,
    /// Existing RECA preset name or UUID.
    #[arg(long)]
    pub preset: Option<String>,
    /// Native round limit; Codex tool-item limit is eight times this value.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=256))]
    pub max_turns: Option<u32>,
    /// Session wall-time limit in seconds.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=86400))]
    pub timeout: Option<u64>,
    /// Resume by recency number, stable session ID, or Codex thread ID (-re).
    #[arg(long, num_args = 0..=1, require_equals = true, default_missing_value = "")]
    pub resume: Option<String>,
    /// List saved sessions, numbered by recency.
    #[arg(long)]
    pub sessions: bool,
    /// Show the latest provider-reported context usage (no model request).
    #[arg(long)]
    pub stats: bool,
    /// Compact the active/resumed session before continuing.
    #[arg(long)]
    pub compact: bool,
    /// Disable actual web search and URL retrieval (-dw).
    #[arg(long)]
    pub disable_web_search: bool,
    /// Print optional shell integration (bash or fish).
    #[arg(long, value_parser = ["bash", "fish"])]
    pub shell_integration: Option<String>,
    /// Record a shell directory transition; used by shell integration.
    #[arg(long, hide = true)]
    pub shell_notify: bool,
    /// Print a saved session's validated directory for the optional shell helper.
    #[arg(long)]
    pub session_directory: Option<usize>,
    /// Save structured results to a new private file.
    #[arg(long)]
    pub result_json: Option<PathBuf>,
    /// JSON assistant turns for --backend mock.
    #[arg(long, requires = "backend")]
    pub mock_script: Option<PathBuf>,
    /// Coding task. Use -- before a task that starts with a hyphen.
    #[arg(num_args = 0..)]
    pub task: Vec<String>,
}

// Only normalize options, not values or the task following --. Keep OsStrings lossless.
pub fn normalize(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut args = args.into_iter().peekable();
    let mut normalized = Vec::new();
    let mut literal = false;
    let mut value = false;
    while let Some(arg) = args.next() {
        if normalized.is_empty() || literal || value {
            value = false;
            normalized.push(arg);
            continue;
        }
        if arg == "--" {
            literal = true;
            normalized.push(arg);
            continue;
        }
        if arg == "-re" || arg == "--resume" {
            let consume = args.peek().and_then(|v| v.to_str()).is_some_and(|v| {
                v.parse::<usize>().is_ok()
                    || uuid::Uuid::parse_str(v).is_ok()
                    || v.starts_with("session-")
            });
            if consume {
                let mut flag = OsString::from("--resume=");
                flag.push(args.next().unwrap());
                normalized.push(flag);
            } else {
                normalized.push(OsString::from("--resume"));
            }
        } else {
            value = matches!(
                arg.to_str(),
                Some(
                    "-m" | "--model"
                        | "-r"
                        | "--reasoning"
                        | "-C"
                        | "--workspace"
                        | "--backend"
                        | "--preset"
                        | "--max-turns"
                        | "--timeout"
                        | "--result-json"
                        | "--mock-script"
                        | "--shell-integration"
                        | "--session-directory"
                )
            );
            normalized.push(match arg.to_str() {
                Some("-ds") => "--persist".into(),
                Some("-fa") => "--full-access".into(),
                Some("-wa") => "--workspace-only".into(),
                Some("-no") => "--concise".into(),
                Some("-fno") => "--final-only".into(),
                Some("-dw") => "--disable-web-search".into(),
                _ => arg,
            });
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(a: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(normalize(a.iter().map(OsString::from)))
    }
    #[test]
    fn aliases_and_boundary() {
        let c = parse(&["bs", "-ds", "-no", "-fno", "-wa", "--", "-fa", "literal"]).unwrap();
        assert!(c.persist && c.concise && c.final_only && c.workspace_only);
        assert_eq!(c.task, ["-fa", "literal"]);
        assert!(parse(&["bs", "-wa", "-fa", "task"]).is_err());
    }
    #[test]
    fn option_values_are_not_normalized() {
        assert_eq!(
            parse(&["bs", "-m", "-no", "task"]).unwrap_err().kind(),
            clap::error::ErrorKind::UnknownArgument
        );
        assert_eq!(
            normalize(["bs", "--model", "-no", "--", "-ds"].map(OsString::from)),
            ["bs", "--model", "-no", "--", "-ds"].map(OsString::from)
        );
    }
    #[test]
    fn help_and_limits() {
        assert_eq!(
            parse(&["bs", "-h"]).unwrap_err().kind(),
            clap::error::ErrorKind::DisplayHelp
        );
        assert!(parse(&["bs", "--max-turns", "0", "task"]).is_err());
    }
    #[test]
    fn resume_with_prompt_and_flags() {
        let c = parse(&["bs", "-re", "2", "-dw", "-fno", "continue fixing tests"]).unwrap();
        assert_eq!(c.resume.as_deref(), Some("2"));
        assert!(c.disable_web_search && c.final_only);
        let c = parse(&["bs", "-re", "-c", "-no", "continue"]).unwrap();
        assert_eq!(c.resume.as_deref(), Some(""));
        assert!(c.codex && c.concise);
        assert_eq!(
            normalize(["bs", "--preset", "--resume", "2"].map(OsString::from)),
            ["bs", "--preset", "--resume", "2"].map(OsString::from)
        );
    }
    #[test]
    fn desktop_permission_requires_explicit_full_access() {
        assert!(parse(&["bs", "-fa", "task"]).unwrap().full_access);
        assert!(parse(&["bs", "--full-access", "task"]).unwrap().full_access);
        assert!(!parse(&["bs", "task"]).unwrap().full_access);
        assert!(!parse(&["bs", "-wa", "task"]).unwrap().full_access);
        assert!(parse(&["bs", "-wa", "-fa", "task"]).is_err());
        assert!(parse(&["bs", "-fa", "--computer-use", "control", "task"]).is_err());
        assert!(parse(&["bs", "--new-session", "-re", "task"]).is_err());
        assert!(parse(&["bs", "--computer-info"]).unwrap().computer_info);
    }
}
