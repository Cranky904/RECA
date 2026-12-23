//! The user's Claude usage limits. Claude Code reports them at the start of
//! every turn (`rate_limit_event` in its stream); the agent manager saves the
//! latest report and the `usage` tool reads it back. No tokens or API calls
//! are involved, and nothing is shown unless the agent is asked.

use crate::config;
use anyhow::{Context, Result};
use chrono::{DateTime, Local, TimeZone};
use serde_json::{Value, json};
use std::path::PathBuf;

fn path() -> Result<PathBuf> {
    Ok(config::data_dir()?.join("limits.json"))
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Saves the limits from a `rate_limit_event`.
pub fn save(info: &Value) {
    if !info.is_object() {
        return;
    }
    let saved = json!({"seen_at": now(), "info": info});
    let result = path().and_then(|path| config::write_atomic(&path, saved.to_string().as_bytes()));
    if let Err(error) = result {
        eprintln!("reca: could not save the usage limits: {error:#}");
    }
}

/// The latest limits, described for the agent.
pub fn report() -> Result<String> {
    let path = path()?;
    let bytes = std::fs::read(&path).with_context(|| {
        format!(
            "no usage report yet ({} is missing); Claude Code sends one with each request",
            path.display()
        )
    })?;
    let saved: Value =
        serde_json::from_slice(&bytes).with_context(|| format!("reading {}", path.display()))?;
    Ok(describe(&saved, now()))
}

fn describe(saved: &Value, now: i64) -> String {
    let info = &saved["info"];
    let mut lines = Vec::new();
    if let Some(seen) = saved["seen_at"].as_i64().and_then(local) {
        lines.push(format!(
            "Claude usage as of {} ({} ago):",
            seen.format("%H:%M"),
            duration(now - seen.timestamp())
        ));
    }
    match info["unifiedWindows"].as_object() {
        Some(windows) if !windows.is_empty() => {
            let mut windows: Vec<_> = windows.iter().collect();
            windows.sort_by_key(|(name, _)| order(name));
            for (name, window) in windows {
                lines.push(describe_window(name, window, now));
            }
        }
        // Older Claude Code versions report only the window that matters most.
        _ => {
            let name = info["rateLimitType"].as_str().unwrap_or("current");
            lines.push(describe_window(name, info, now));
        }
    }
    match info["overageStatus"].as_str() {
        Some("allowed" | "allowed_warning") => lines.push(format!(
            "Extra usage: on{}.",
            if info["isUsingOverage"] == true {
                ", and in use now"
            } else {
                ""
            }
        )),
        Some(_) => lines.push(match info["overageDisabledReason"].as_str() {
            Some(reason) => format!("Extra usage: off ({}).", reason.replace('_', " ")),
            None => "Extra usage: off.".into(),
        }),
        None => {}
    }
    lines.join("\n")
}

fn describe_window(name: &str, window: &Value, now: i64) -> String {
    let mut used = window["utilization"]
        .as_f64()
        .map(|used| format!("{:.0}% used", (used * 100.0).clamp(0.0, 100.0)));
    let status = match window["status"].as_str() {
        Some("allowed") | None => None,
        Some("allowed_warning") => Some("close to the limit".to_owned()),
        Some("rejected") => Some("limit reached".to_owned()),
        Some(other) => Some(other.replace('_', " ")),
    };
    if let Some(status) = status {
        used = Some(match used {
            Some(used) => format!("{used} ({status})"),
            None => status,
        });
    }
    let mut details: Vec<String> = used.into_iter().collect();
    // What was used before a reset says nothing about now.
    if window["resetsAt"].as_i64().is_some_and(|at| at <= now) {
        let before = details.pop().unwrap_or_else(|| "in use".into());
        return format!(
            "- {}: has reset since; nothing newer is known (before: {before})",
            label(name)
        );
    }
    if let Some(resets) = window["resetsAt"].as_i64().and_then(local) {
        let left = resets.timestamp() - now;
        details.push(format!(
            "resets {} (in {})",
            resets.format(if left < 20 * 3600 {
                "%H:%M"
            } else {
                "%a %H:%M"
            }),
            duration(left)
        ));
    }
    format!("- {}: {}", label(name), details.join(", "))
}

fn label(name: &str) -> String {
    match name {
        "five_hour" => "5-hour window".into(),
        "seven_day" => "Weekly".into(),
        "seven_day_opus" => "Weekly, Opus".into(),
        "seven_day_sonnet" => "Weekly, Sonnet".into(),
        other => other.replace('_', " "),
    }
}

fn order(name: &str) -> (u8, String) {
    let rank = match name {
        "five_hour" => 0,
        "seven_day" => 1,
        _ => 2,
    };
    (rank, name.to_owned())
}

fn local(timestamp: i64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(timestamp, 0).single()
}

fn duration(seconds: i64) -> String {
    let minutes = seconds.max(0) / 60;
    match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} d"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_each_window_and_extra_usage() {
        let now = 1_797_800_000;
        let saved = json!({
            "seen_at": now - 120,
            "info": {
                "status": "allowed",
                "overageStatus": "rejected",
                "overageDisabledReason": "org_level_disabled",
                "unifiedWindows": {
                    "seven_day": {"utilization": 0.28, "resetsAt": now + 3 * 86400 + 7200, "status": "allowed"},
                    "five_hour": {"utilization": 0.034, "resetsAt": now + 5400, "status": "allowed_warning"},
                }
            }
        });
        let text = describe(&saved, now);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("Claude usage as of ") && lines[0].ends_with("(2 min ago):"));
        assert!(lines[1].starts_with("- 5-hour window: 3% used (close to the limit), resets "));
        assert!(lines[1].ends_with("(in 1 h 30 min)"));
        assert!(lines[2].starts_with("- Weekly: 28% used, resets "));
        assert!(lines[2].ends_with("(in 3 d 2 h)"));
        assert_eq!(lines[3], "Extra usage: off (org level disabled).");
    }

    #[test]
    fn old_reports_fall_back_to_the_main_window() {
        let saved =
            json!({"info": {"rateLimitType": "five_hour", "resetsAt": 100, "status": "rejected"}});
        assert_eq!(
            describe(&saved, 200),
            "- 5-hour window: has reset since; nothing newer is known (before: limit reached)"
        );
    }
}
