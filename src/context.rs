//! What the user is looking at when they speak: the clock, the focused window
//! and, if they highlighted something shortly before, the selected text. Spoken
//! requests carry it, so "translate this" or "explain this error" work
//! without a screenshot.
//!
//! The primary selection sticks around long after it was made, so RECA
//! watches it change (`wl-paste --primary --watch`) and only attaches text
//! selected within `[context] selection_seconds`.

use crate::{clipboard, config, windows};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

/// Longer selections are cut here; the agent is told the full length.
const MAX_SELECTION_CHARS: usize = 4000;
const MAX_TITLE_CHARS: usize = 120;
/// wl-paste reports the current selection as soon as it starts watching.
const STARTUP_EVENT: Duration = Duration::from_secs(1);

/// Windows whose selections never leave the machine (password managers and
/// authentication prompts).
const PRIVATE_CLASSES: [&str; 8] = [
    "keepass",
    "bitwarden",
    "1password",
    "proton.pass",
    "pinentry",
    "gcr-prompter",
    "polkit",
    "seahorse",
];

/// The latest change of the primary selection.
#[derive(Clone, Copy)]
struct Selected {
    at: Instant,
    /// Made while a private window (a password manager, …) had focus.
    private: bool,
}

#[derive(Clone)]
pub struct Watcher {
    settings: Arc<Mutex<config::RequestContext>>,
    selected: Arc<Mutex<Option<Selected>>>,
}

impl Watcher {
    pub fn spawn(settings: config::RequestContext) -> Self {
        let context = Self {
            settings: Arc::new(Mutex::new(settings)),
            selected: Arc::new(Mutex::new(None)),
        };
        tokio::spawn(watch(context.selected.clone()));
        context
    }

    pub fn set_settings(&self, settings: config::RequestContext) {
        if let Ok(mut current) = self.settings.lock() {
            *current = settings;
        }
    }

    /// The context block for a request spoken now.
    pub async fn capture(self) -> Option<String> {
        let settings = self.settings.lock().ok()?.clone();
        let max_age = Duration::from_secs(settings.selection_seconds);
        let selected = self.selected.lock().ok().and_then(|selected| *selected);
        let selection_age = selected
            .filter(|selected| !selected.private)
            .map(|selected| selected.at.elapsed())
            .filter(|age| !max_age.is_zero() && *age <= max_age);
        let now = clock();
        if !settings.window && selection_age.is_none() {
            return Some(time_only());
        }

        let window = tokio::task::spawn_blocking(|| windows::find("active").ok())
            .await
            .ok()
            .flatten();
        let class = window
            .as_ref()
            .and_then(|w| w["class"].as_str())
            .unwrap_or_default()
            .to_owned();
        let title = window
            .as_ref()
            .and_then(|w| w["title"].as_str())
            .unwrap_or_default()
            .to_owned();

        let selection = match selection_age {
            Some(age) if !is_private(&class) => {
                match clipboard::primary_text(MAX_SELECTION_CHARS).await {
                    Ok(Some((text, total))) => Some((text, total, age)),
                    Ok(None) => None,
                    Err(error) => {
                        if std::env::var_os("RECA_DEBUG").is_some() {
                            eprintln!("reca: could not read the selection: {error:#}");
                        }
                        None
                    }
                }
            }
            _ => None,
        };
        let window = (settings.window && !class.is_empty()).then_some((class, title));
        Some(block(&now, window, selection))
    }
}

/// The time, which the agent would otherwise have to look up for every
/// "in ten minutes" or "tonight" (Claude Code only tells it the date).
pub fn clock() -> String {
    chrono::Local::now().format("%a %Y-%m-%d %H:%M").to_string()
}

/// The context of a request that wasn't spoken (`reca ask`, a panel).
pub fn time_only() -> String {
    block(&clock(), None, None)
}

/// Formats the context block that follows the transcript.
fn block(
    now: &str,
    window: Option<(String, String)>,
    selection: Option<(String, usize, Duration)>,
) -> String {
    let mut out = format!("[Context] Now: {now}.");
    if let Some((class, title)) = window {
        let title: String = title.chars().take(MAX_TITLE_CHARS).collect();
        out.push_str(&format!(" Focused window: {class} {title:?}."));
    }
    if let Some((text, total, age)) = selection {
        let cut = if total > text.chars().count() {
            format!(", cut to the first {MAX_SELECTION_CHARS} of {total} characters")
        } else {
            String::new()
        };
        out.push_str(&format!(
            "\nSelected text (highlighted {} s ago{cut}):\n\"\"\"\n{text}\n\"\"\"",
            age.as_secs()
        ));
    }
    out
}

fn is_private(class: &str) -> bool {
    let class = class.to_lowercase();
    PRIVATE_CLASSES
        .iter()
        .any(|private| class.contains(private))
}

/// The request as the agent receives it: the transcript, then the context.
pub fn compose(transcript: &str, context: Option<&str>) -> String {
    match context {
        Some(context) => format!("{transcript}\n\n{context}"),
        None => transcript.to_owned(),
    }
}

/// The focused window's class right now ("" when unknown).
async fn focused_class() -> String {
    tokio::task::spawn_blocking(|| windows::find("active").ok())
        .await
        .ok()
        .flatten()
        .and_then(|window| window["class"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Has the kernel end a helper when RECA dies without getting to it. Ones that
/// only wait for something to happen would otherwise never notice.
pub fn end_with_reca(command: &mut Command) -> &mut Command {
    unsafe {
        command.pre_exec(
            || match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            },
        )
    }
}

/// Records when the primary selection last changed, for as long as RECA
/// runs. wl-paste runs `echo` on every change, so each output line is one.
/// A selection made in a password manager stays private even after the
/// user switches to another window.
async fn watch(selected: Arc<Mutex<Option<Selected>>>) {
    let mut failures = 0u32;
    loop {
        let started = Instant::now();
        let child = end_with_reca(&mut Command::new("wl-paste"))
            .args(["--primary", "--watch", "echo"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(error) => {
                eprintln!(
                    "reca: can't watch the selection, so highlighted text won't be attached: \
                     could not run wl-paste ({error})"
                );
                return;
            }
        };
        if let Some(stdout) = child.stdout.take() {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(_)) = lines.next_line().await {
                if started.elapsed() < STARTUP_EVENT {
                    continue;
                }
                let at = Instant::now();
                let private = is_private(&focused_class().await);
                if let Ok(mut selected) = selected.lock() {
                    *selected = Some(Selected { at, private });
                }
            }
        }
        let _ = child.wait().await;
        if started.elapsed() > Duration::from_secs(60) {
            failures = 0;
        }
        failures += 1;
        if failures > 5 {
            eprintln!(
                "reca: wl-paste keeps stopping; highlighted text won't be attached to requests"
            );
            return;
        }
        tokio::time::sleep(Duration::from_secs(2 * failures as u64)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_name_the_window_and_quote_the_selection() {
        let now = "Wed 2026-12-23 05:41";
        assert_eq!(
            block(now, None, None),
            "[Context] Now: Wed 2026-12-23 05:41."
        );
        assert_eq!(clock().len(), now.len());
        assert_eq!(
            block(now, Some(("kitty".into(), "fish ~/x".into())), None),
            "[Context] Now: Wed 2026-12-23 05:41. Focused window: kitty \"fish ~/x\"."
        );
        let both = block(
            now,
            Some(("firefox".into(), "Docs".into())),
            Some(("hello".into(), 5, Duration::from_secs(7))),
        );
        assert_eq!(
            both,
            "[Context] Now: Wed 2026-12-23 05:41. Focused window: firefox \"Docs\".\n\
             Selected text (highlighted 7 s ago):\n\"\"\"\nhello\n\"\"\""
        );
        let cut = block(now, None, Some(("ab".into(), 9000, Duration::from_secs(1))));
        assert!(cut.contains("cut to the first 4000 of 9000 characters"));
    }

    #[tokio::test]
    async fn helpers_dont_outlive_reca() {
        // The thread that starts the helper stands in for RECA.
        let mut child = std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let mut command = Command::new("sleep");
                end_with_reca(command.arg("30")).spawn().unwrap()
            })
        })
        .join()
        .unwrap();
        let pid = child.id().unwrap() as i32;
        for _ in 0..100 {
            // Gone, or only waiting to be collected.
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
            if stat.is_err() || stat.is_ok_and(|stat| stat.contains(") Z ")) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _ = child.start_kill();
        panic!("the helper is still there");
    }

    #[test]
    fn password_managers_are_private() {
        assert!(is_private("org.keepassxc.KeePassXC"));
        assert!(is_private("Bitwarden"));
        assert!(!is_private("kitty"));
    }

    #[test]
    fn requests_put_the_transcript_first() {
        assert_eq!(compose("translate this", None), "translate this");
        assert_eq!(
            compose("translate this", Some("[Context] x")),
            "translate this\n\n[Context] x"
        );
    }
}
