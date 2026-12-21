//! Runs the Rune GPU popup (`reca-popup`) as a child process and drives it
//! over stdin with one JSON object per line. The popup is a pure view; it
//! only reports clicks back.

use crate::config;
use anyhow::{Context, Result};
use serde_json::json;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::mpsc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Hidden,
    Listening,
    Working,
    Reply,
    Error,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Listening => "listening",
            Self::Working => "working",
            Self::Reply => "reply",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub mode: Mode,
    pub text: String,
    pub hands_free: bool,
}

impl View {
    pub fn hidden() -> Self {
        Self {
            mode: Mode::Hidden,
            text: String::new(),
            hands_free: false,
        }
    }
}

enum Message {
    View(View),
    Level(f32),
    Activity(&'static str),
    Restyle(config::Popup),
}

#[derive(Clone)]
pub struct Popup {
    messages: mpsc::UnboundedSender<Message>,
}

impl Popup {
    /// `dismissed` receives a message whenever the user clicks the bubble.
    pub fn spawn(dismissed: mpsc::UnboundedSender<()>, appearance: config::Popup) -> Result<Self> {
        let binary = locate("reca-popup", "RECA_POPUP")?;
        apply_blur_rule();
        let (messages, receiver) = mpsc::unbounded_channel();
        tokio::spawn(run(binary, receiver, dismissed, appearance));
        Ok(Self { messages })
    }

    /// A new style or accent: applied live over stdin, restarting only when
    /// switching to or from `clear` (which needs a different layer namespace).
    pub fn restyle(&self, appearance: config::Popup) {
        let _ = self.messages.send(Message::Restyle(appearance));
    }

    pub fn show(&self, view: View) {
        let _ = self.messages.send(Message::View(view));
    }

    pub fn level(&self, level: f32) {
        let _ = self.messages.send(Message::Level(level));
    }

    /// The badge for the tool the agent is using ("" for none).
    pub fn activity(&self, icon: &'static str) {
        let _ = self.messages.send(Message::Activity(icon));
    }
}

/// RECA's Qt helpers (`reca-popup`, `reca-panel`) are installed next to the
/// `reca` executable; `env` overrides the location.
pub fn locate(name: &str, env: &str) -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(env) {
        return Ok(PathBuf::from(path));
    }
    let exe = std::env::current_exe().context("locating the reca executable")?;
    let path = exe.with_file_name(name);
    if path.exists() {
        Ok(path)
    } else {
        anyhow::bail!(
            "{} is missing; build it with ./run.sh build",
            path.display()
        )
    }
}

/// Frosted glass: ask Hyprland to blur what's behind the popup. Applied at
/// runtime, so the user's configuration doesn't need a rebuild.
fn apply_blur_rule() {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return;
    }
    let rule = r#"hl.layer_rule({ name = "reca-glass", blur = true, ignore_alpha = 0.25, no_anim = true, match = { namespace = "^(reca)$" } })"#;
    match std::process::Command::new("hyprctl")
        .args(["eval", rule])
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) if output.status.success() => {}
        Ok(output) => eprintln!(
            "reca: Hyprland refused the blur rule: {}",
            String::from_utf8_lossy(&output.stdout).trim()
        ),
        Err(error) => eprintln!("reca: could not run hyprctl for the blur rule: {error}"),
    }
}

/// A command for one of RECA's Qt helpers, driven over stdin/stdout.
pub fn qt_command(binary: &PathBuf) -> Command {
    let mut command = Command::new(binary);
    // Use exactly the Qt plugins and QML modules the popup was built against.
    // The desktop session may point these variables at other Qt builds, and
    // mixing builds makes Qt refuse to load (or crash).
    if let Some(path) = option_env!("RECA_QT_PLUGIN_PATH") {
        command.env("QT_PLUGIN_PATH", path);
    }
    if let Some(path) = option_env!("RECA_QML_IMPORT_PATH") {
        command.env("QML_IMPORT_PATH", path);
        command.env("QML2_IMPORT_PATH", path);
    }
    // Qt otherwise sends its warnings to the journal only when stderr isn't a TTY.
    command.env("QT_FORCE_STDERR_LOGGING", "1");
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    command
}

async fn run(
    binary: PathBuf,
    mut messages: mpsc::UnboundedReceiver<Message>,
    dismissed: mpsc::UnboundedSender<()>,
    mut appearance: config::Popup,
) {
    let mut current = View::hidden();
    let mut activity = "";
    let mut failures = 0u32;
    loop {
        let started = tokio::time::Instant::now();
        let mut restyled = false;
        match spawn_popup(&binary, &appearance) {
            Ok((mut child, mut stdin, stdout)) => {
                let dismissed_tx = dismissed.clone();
                let mut clicks = tokio::spawn(async move {
                    let mut lines = BufReader::new(stdout).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if line.contains("\"dismiss\"") {
                            let _ = dismissed_tx.send(());
                        }
                    }
                });
                // Restore what was on screen before a restart.
                let monitor = if current.mode == Mode::Hidden {
                    None
                } else {
                    focused_monitor().await
                };
                let _ = send_view(&mut stdin, &current, monitor).await;
                let _ = send_line(&mut stdin, &json!({"activity": activity})).await;

                loop {
                    tokio::select! {
                        message = messages.recv() => {
                            let Some(message) = message else {
                                let _ = child.kill().await;
                                return;
                            };
                            let written = match message {
                                Message::View(view) => {
                                    // On the monitor the user is working on: when
                                    // it appears, and when they start speaking (a
                                    // reply may still be waiting on another one).
                                    let appearing =
                                        current.mode == Mode::Hidden && view.mode != Mode::Hidden;
                                    let speaking = current.mode != Mode::Listening
                                        && view.mode == Mode::Listening;
                                    let monitor = if appearing || speaking {
                                        focused_monitor().await
                                    } else {
                                        None
                                    };
                                    current = view;
                                    send_view(&mut stdin, &current, monitor).await
                                }
                                Message::Level(level) if current.mode == Mode::Listening => {
                                    send_line(&mut stdin, &json!({"level": level})).await
                                }
                                Message::Level(_) => Ok(()),
                                Message::Activity(icon) => {
                                    activity = icon;
                                    send_line(&mut stdin, &json!({"activity": icon})).await
                                }
                                Message::Restyle(new) => {
                                    let needs_restart =
                                        (appearance.style == "clear") != (new.style == "clear");
                                    appearance = new;
                                    if needs_restart {
                                        restyled = true;
                                        break;
                                    }
                                    send_line(
                                        &mut stdin,
                                        &json!({
                                            "style": appearance.style,
                                            "accent": appearance.accent,
                                        }),
                                    )
                                    .await
                                }
                            };
                            if written.is_err() {
                                break;
                            }
                        }
                        _ = &mut clicks => break,
                    }
                }
                let _ = child.kill().await;
            }
            // Also while a rebuild replaces the binary: try again shortly.
            Err(error) => eprintln!("reca: could not start the popup: {error:#}"),
        }
        if restyled {
            continue;
        }
        if started.elapsed() > Duration::from_secs(30) {
            failures = 0;
        }
        failures += 1;
        // Never give up for good (a GPU hiccup at login shouldn't cost the
        // popup until RECA restarts), but stop hammering after a few tries.
        let delay = if failures > 5 {
            if failures == 6 {
                eprintln!("reca: the popup keeps stopping; trying again every minute");
            }
            Duration::from_secs(60)
        } else {
            eprintln!("reca: the popup stopped; restarting it");
            Duration::from_millis(500 * failures as u64)
        };
        // Meanwhile keep track of what it should show when it's back.
        let deadline = tokio::time::Instant::now() + delay;
        loop {
            tokio::select! {
                message = messages.recv() => match message {
                    None => return,
                    Some(Message::View(view)) => current = view,
                    Some(Message::Activity(icon)) => activity = icon,
                    Some(Message::Level(_)) => {}
                    Some(Message::Restyle(new)) => {
                        // A new look is worth trying right away.
                        appearance = new;
                        failures = 0;
                        break;
                    }
                },
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
    }
}

fn spawn_popup(
    binary: &PathBuf,
    appearance: &config::Popup,
) -> Result<(Child, ChildStdin, tokio::process::ChildStdout)> {
    let mut command = Command::new(binary);
    if let Some(libs) = option_env!("RECA_POPUP_LD_LIBRARY_PATH") {
        let value = match std::env::var("LD_LIBRARY_PATH") {
            Ok(existing) if !existing.is_empty() => format!("{libs}:{existing}"),
            _ => libs.to_owned(),
        };
        command.env("LD_LIBRARY_PATH", value);
    }
    command
        .args([
            "--surface",
            &appearance.style,
            "--accent",
            &appearance.accent,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .with_context(|| format!("running {}", binary.display()))?;
    let stdin = child.stdin.take().context("the popup has no stdin")?;
    let stdout = child.stdout.take().context("the popup has no stdout")?;
    Ok((child, stdin, stdout))
}

async fn send_view(
    stdin: &mut ChildStdin,
    view: &View,
    monitor: Option<String>,
) -> std::io::Result<()> {
    let mut message =
        json!({"state": view.mode.name(), "text": view.text, "handsFree": view.hands_free});
    if let Some(monitor) = monitor {
        message["monitor"] = json!(monitor);
    }
    send_line(stdin, &message).await
}

/// Hyprland's focused monitor (connector name), where the popup should
/// appear. `None` elsewhere, and the popup keeps its default output.
async fn focused_monitor() -> Option<String> {
    std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    tokio::task::spawn_blocking(|| {
        let reply = crate::input::hyprland_request("j/monitors").ok()?;
        let monitors: serde_json::Value = serde_json::from_str(&reply).ok()?;
        monitors
            .as_array()?
            .iter()
            .find(|monitor| monitor["focused"].as_bool() == Some(true))?["name"]
            .as_str()
            .map(str::to_owned)
    })
    .await
    .ok()
    .flatten()
}

async fn send_line(stdin: &mut ChildStdin, value: &serde_json::Value) -> std::io::Result<()> {
    let mut line = value.to_string().into_bytes();
    line.push(b'\n');
    stdin.write_all(&line).await?;
    stdin.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_popup_that_cant_start_is_retried_not_abandoned() {
        let (messages, receiver) = mpsc::unbounded_channel();
        let (dismissed, _clicks) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(
            PathBuf::from("/nonexistent/reca-popup"),
            receiver,
            dismissed,
            config::Popup::default(),
        ));
        // Still running, waiting to retry, and taking messages meanwhile.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!task.is_finished());
        messages
            .send(Message::View(View {
                mode: Mode::Reply,
                text: "hi".into(),
                hands_free: false,
            }))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!task.is_finished());
        // It ends only with RECA.
        drop(messages);
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("the supervisor stops when RECA does")
            .unwrap();
    }
}
