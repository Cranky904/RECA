//! Media players (MPRIS through playerctl), volume (PipeWire through wpctl)
//! and desktop notifications (D-Bus through busctl).

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::process::Command;

async fn run(program: &str, args: &[&str]) -> Result<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .with_context(|| format!("{program} timed out"))?
    .with_context(|| format!("could not run {program} (is it installed?)"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        bail!(
            "{program} failed: {}",
            if stderr.is_empty() { stdout } else { stderr }
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

struct Player {
    name: String,
    status: String,
    artist: String,
    title: String,
}

async fn players() -> Result<Vec<Player>> {
    // "metadata" leaves out players that have none, playing or not, and fails
    // when that's all of them; "status" knows every player but no titles.
    let status = ["-a", "status", "--format", "{{playerInstance}}\t{{status}}"];
    let titles = [
        "-a",
        "metadata",
        "--format",
        "{{playerInstance}}\t{{artist}}\t{{title}}",
    ];
    let (status, titles) = tokio::join!(run("playerctl", &status), run("playerctl", &titles));
    match status {
        Ok(status) => Ok(parse_players(&status, &titles.unwrap_or_default())),
        Err(error) if format!("{error:#}").contains("No players found") => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// `status` lists name and status, `titles` name, artist and title.
fn parse_players(status: &str, titles: &str) -> Vec<Player> {
    status
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(name, status)| {
            let mut playing = titles
                .lines()
                .map(|line| line.splitn(3, '\t'))
                .find_map(|mut parts| (parts.next() == Some(name)).then_some(parts))
                .into_iter()
                .flatten()
                .map(|part| part.trim().to_owned());
            Player {
                name: name.to_owned(),
                status: status.to_owned(),
                artist: playing.next().unwrap_or_default(),
                title: playing.next().unwrap_or_default(),
            }
        })
        .collect()
}

fn describe_player(player: &Player) -> String {
    let what = match (player.artist.is_empty(), player.title.is_empty()) {
        (_, true) => String::new(),
        (true, false) => format!(": {}", player.title),
        (false, false) => format!(": {} – {}", player.artist, player.title),
    };
    format!("{} is {}{what}", player.name, player.status.to_lowercase())
}

/// One line per player, for the status overview.
pub async fn now_playing() -> Result<Vec<String>> {
    Ok(players().await?.iter().map(describe_player).collect())
}

/// play, pause, play_pause, stop, next, previous, seek or status.
pub async fn media(arguments: &Value) -> Result<String> {
    let action = arguments["action"].as_str().unwrap_or("status");
    let list = players().await?;
    if action == "status" {
        return Ok(if list.is_empty() {
            "No media players are running.".into()
        } else {
            list.iter()
                .map(describe_player)
                .collect::<Vec<_>>()
                .join("\n")
        });
    }
    if list.is_empty() {
        bail!("no media players are running");
    }
    let wanted = arguments["player"]
        .as_str()
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty());
    let chosen: Vec<&Player> = match &wanted {
        Some(wanted) => {
            let found: Vec<&Player> = list
                .iter()
                .filter(|p| {
                    p.name.to_lowercase().contains(wanted)
                        || p.title.to_lowercase().contains(wanted)
                })
                .collect();
            if found.is_empty() {
                bail!(
                    "no player matches {wanted:?}; running: {}",
                    list.iter()
                        .map(|p| p.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            found
        }
        // Without a name: pause everything that plays, resume what was
        // paused most recently (playerctl lists the most recent first).
        None => match action {
            "pause" | "stop" => list.iter().filter(|p| p.status == "Playing").collect(),
            "play" => list
                .iter()
                .find(|p| p.status == "Paused")
                .or(list.first())
                .into_iter()
                .collect(),
            _ => list
                .iter()
                .find(|p| p.status == "Playing")
                .or(list.first())
                .into_iter()
                .collect(),
        },
    };
    if chosen.is_empty() {
        return Ok("Nothing is playing.".into());
    }
    let command: Vec<String> = match action {
        "play" | "pause" | "stop" | "next" | "previous" => vec![action.into()],
        "play_pause" | "toggle" => vec!["play-pause".into()],
        "seek" => {
            let seconds = arguments["seconds"]
                .as_f64()
                .context("seek needs seconds (negative to go back)")?;
            vec![
                "position".into(),
                format!("{}{}", seconds.abs(), if seconds < 0.0 { "-" } else { "+" }),
            ]
        }
        other => bail!(
            "unknown action {other:?}; use play, pause, play_pause, stop, next, previous, seek or status"
        ),
    };
    // One that can't (a live stream) doesn't keep the others playing.
    let mut failed = Vec::new();
    for player in &chosen {
        let mut args = vec!["-p", player.name.as_str()];
        args.extend(command.iter().map(String::as_str));
        if let Err(error) = run("playerctl", &args).await {
            failed.push(format!("{}: {error:#}", player.name));
        }
    }
    if failed.len() == chosen.len() {
        bail!("{}", failed.join("; "));
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let after = players().await?;
    let lines: Vec<String> = after
        .iter()
        .filter(|p| chosen.iter().any(|c| c.name == p.name))
        .map(describe_player)
        .collect();
    let mut message = format!("Done. {}", lines.join("; "));
    if !failed.is_empty() {
        message.push_str(&format!("\nThis didn't work for {}", failed.join("; ")));
    }
    Ok(message)
}

/// PipeWire output streams: (node id, application name).
async fn app_streams() -> Result<Vec<(u64, String)>> {
    let dump: Value =
        serde_json::from_str(&run("pw-dump", &[]).await?).context("unexpected pw-dump output")?;
    Ok(dump
        .as_array()
        .into_iter()
        .flatten()
        .filter(|object| object["type"] == "PipeWire:Interface:Node")
        .filter_map(|node| {
            let props = &node["info"]["props"];
            if props["media.class"] != "Stream/Output/Audio" {
                return None;
            }
            let name = [
                "application.name",
                "application.process.binary",
                "node.name",
            ]
            .iter()
            .filter_map(|key| props[*key].as_str())
            .find(|name| !name.is_empty())?
            .to_owned();
            Some((node["id"].as_u64()?, name))
        })
        .collect())
}

fn parse_volume(text: &str) -> Option<(u32, bool)> {
    let level: f64 = text.split_whitespace().nth(1)?.parse().ok()?;
    Some(((level * 100.0).round() as u32, text.contains("[MUTED]")))
}

async fn get_volume(id: &str) -> Result<(u32, bool)> {
    let text = run("wpctl", &["get-volume", id]).await?;
    parse_volume(&text).with_context(|| format!("unexpected wpctl output {text:?}"))
}

pub async fn master_volume() -> Result<String> {
    let (level, muted) = get_volume("@DEFAULT_AUDIO_SINK@").await?;
    Ok(format!("{level}%{}", if muted { " (muted)" } else { "" }))
}

/// Reads or changes the volume of the speakers, the microphone or one app.
pub async fn volume(arguments: &Value) -> Result<String> {
    let target = arguments["target"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("master");
    let (label, ids): (String, Vec<String>) = match target.to_lowercase().as_str() {
        "master" | "output" | "speakers" | "headphones" | "system" => {
            ("Master volume".into(), vec!["@DEFAULT_AUDIO_SINK@".into()])
        }
        "mic" | "microphone" | "input" => {
            ("Microphone".into(), vec!["@DEFAULT_AUDIO_SOURCE@".into()])
        }
        app => {
            let streams = app_streams().await?;
            let ids: Vec<String> = streams
                .iter()
                .filter(|(_, name)| name.to_lowercase().contains(app))
                .map(|(id, _)| id.to_string())
                .collect();
            if ids.is_empty() {
                let mut names: Vec<&str> = streams.iter().map(|(_, n)| n.as_str()).collect();
                names.sort();
                names.dedup();
                bail!(
                    "no app named {target:?} is playing sound; playing now: {}",
                    if names.is_empty() {
                        "nothing".into()
                    } else {
                        names.join(", ")
                    }
                );
            }
            (format!("{target}'s volume"), ids)
        }
    };
    let level = arguments["level"].as_f64();
    let change = arguments["change"].as_f64();
    if level.is_some() && change.is_some() {
        bail!("give either level or change, not both");
    }
    for id in &ids {
        if let Some(level) = level {
            if !(0.0..=150.0).contains(&level) {
                bail!("level is a percentage from 0 to 150");
            }
            let value = format!("{:.2}", level / 100.0);
            run("wpctl", &["set-volume", "-l", "1.5", id, &value]).await?;
        }
        if let Some(change) = change {
            let step = format!(
                "{}%{}",
                change.abs().round(),
                if change < 0.0 { "-" } else { "+" }
            );
            run("wpctl", &["set-volume", "-l", "1.5", id, &step]).await?;
        }
        match &arguments["mute"] {
            Value::Bool(mute) => {
                run("wpctl", &["set-mute", id, if *mute { "1" } else { "0" }]).await?;
            }
            Value::String(text) if text == "toggle" => {
                run("wpctl", &["set-mute", id, "toggle"]).await?;
            }
            Value::Null => {}
            _ => bail!("mute is true, false or \"toggle\""),
        }
    }
    let (now, muted) = get_volume(&ids[0]).await?;
    Ok(format!(
        "{label} is {now}%{}.",
        if muted { " (muted)" } else { "" }
    ))
}

/// The name RECA's own notifications carry.
pub const NOTIFIER: &str = "RECA";

/// Shows a desktop notification; returns its id.
pub async fn notify(arguments: &Value) -> Result<String> {
    let title = arguments["title"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .context("title is required")?;
    let body = arguments["body"].as_str().unwrap_or_default();
    let urgency = match arguments["urgency"].as_str().unwrap_or("normal") {
        "low" => "0",
        "normal" => "1",
        "critical" => "2",
        other => bail!("urgency is low, normal or critical, not {other:?}"),
    };
    let timeout = arguments["timeout_seconds"]
        .as_f64()
        .map(|s| ((s * 1000.0).round() as i64).max(0).to_string())
        .unwrap_or_else(|| "-1".into());
    let icon = arguments["icon"].as_str().unwrap_or("dialog-information");
    let reply = run(
        "busctl",
        &[
            "--user",
            "call",
            // What follows can start with a dash (the timeout -1, a list in
            // the body), and none of it is an option.
            "--",
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            "susssasa{sv}i",
            NOTIFIER,
            "0",
            icon,
            title,
            body,
            "0",
            "1",
            "urgency",
            "y",
            urgency,
            &timeout,
        ],
    )
    .await?;
    Ok(format!(
        "Notification shown (id {}).",
        reply.trim_start_matches("u ").trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volumes_parse() {
        assert_eq!(parse_volume("Volume: 0.40"), Some((40, false)));
        assert_eq!(parse_volume("Volume: 1.25 [MUTED]"), Some((125, true)));
        assert_eq!(parse_volume("nonsense"), None);
    }

    #[test]
    fn players_without_a_title_count_too() {
        let players = parse_players(
            "mpv\tPlaying\nvlc\tPaused\nidle\tStopped",
            "vlc\tDaft Punk\tVeridis Quo\nmpv\t\tclip.mkv",
        );
        let described: Vec<String> = players.iter().map(describe_player).collect();
        assert_eq!(
            described,
            [
                "mpv is playing: clip.mkv",
                "vlc is paused: Daft Punk – Veridis Quo",
                "idle is stopped"
            ]
        );
        assert!(parse_players("", "").is_empty());
    }

    #[test]
    fn players_describe_themselves() {
        let player = Player {
            name: "spotify".into(),
            status: "Playing".into(),
            artist: "Daft Punk".into(),
            title: "Veridis Quo".into(),
        };
        assert_eq!(
            describe_player(&player),
            "spotify is playing: Daft Punk – Veridis Quo"
        );
    }
}
