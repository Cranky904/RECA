//! Hyprland window control for the agent: listing windows and acting on one
//! by address, class or title, without screenshots. Hyprland 0.57 takes
//! dispatchers as Lua (`hl.dsp.window.move({ … })`).

use crate::{input::hyprland_request, panels, popup, screenshot};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    net::UnixStream,
};

/// A Lua string literal.
pub fn lua_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\{}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Hyprland's events, one per line (`openwindow>>…`).
pub struct Events<R = UnixStream>(BufReader<R>);

impl<R: AsyncRead + Unpin> Events<R> {
    /// The next event, or `None` when Hyprland is gone. Hyprland cuts events
    /// after 1024 bytes, perhaps in the middle of a character, and programs
    /// can put anything into a title.
    pub async fn next(&mut self) -> Option<String> {
        let mut line = Vec::new();
        match self.0.read_until(b'\n', &mut line).await {
            Ok(length) if length > 0 => {
                let line = String::from_utf8_lossy(&line);
                Some(line.trim_end_matches('\n').to_owned())
            }
            _ => None,
        }
    }
}

pub async fn events() -> Result<Events> {
    let signature =
        std::env::var("HYPRLAND_INSTANCE_SIGNATURE").context("Hyprland isn't running")?;
    let runtime = dirs::runtime_dir().context("no XDG runtime directory")?;
    let path = runtime.join("hypr").join(signature).join(".socket2.sock");
    let stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("connecting to {}", path.display()))?;
    Ok(Events(BufReader::new(stream)))
}

/// Gives Hyprland a rule for one of RECA's own windows. It holds until the
/// configuration is reloaded.
fn apply_rule(rule: &str) {
    match std::process::Command::new("hyprctl")
        .args(["eval", rule])
        .stdin(Stdio::null())
        .output()
    {
        Ok(output)
            if output.status.success()
                && !String::from_utf8_lossy(&output.stdout).starts_with("error") => {}
        Ok(output) => eprintln!(
            "reca: Hyprland refused a window rule: {}",
            String::from_utf8_lossy(&output.stdout).trim()
        ),
        Err(error) => eprintln!("reca: could not run hyprctl for a window rule: {error}"),
    }
}

/// Applies the popup's and the panels' rules, now and every time Hyprland
/// reloads its configuration, which drops them. This way the user's own
/// configuration needs no changes.
pub fn keep_rules() {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return;
    }
    let apply = || {
        apply_rule(popup::BLUR_RULE);
        apply_rule(panels::WINDOW_RULE);
    };
    apply();
    tokio::spawn(async move {
        let mut missed = false;
        loop {
            if let Ok(mut events) = events().await {
                // A reload may have gone by unseen.
                if std::mem::replace(&mut missed, true) {
                    let _ = tokio::task::spawn_blocking(apply).await;
                }
                while let Some(event) = events.next().await {
                    if event.starts_with("configreloaded>>") {
                        let _ = tokio::task::spawn_blocking(apply).await;
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

/// Runs one dispatcher; Hyprland's errors become ours.
pub fn dispatch(lua: &str) -> Result<()> {
    let reply = hyprland_request(&format!("dispatch {lua}"))?;
    let reply = reply.trim();
    if reply.starts_with("error") {
        bail!(
            "Hyprland: {}",
            reply
                .lines()
                .next()
                .unwrap_or(reply)
                .trim_start_matches("error:")
                .trim()
        );
    }
    Ok(())
}

fn json(request: &str) -> Result<Value> {
    let reply = hyprland_request(request)?;
    serde_json::from_str(&reply).with_context(|| format!("unexpected reply to {request}"))
}

pub fn clients() -> Result<Vec<Value>> {
    match json("j/clients")? {
        Value::Array(clients) => Ok(clients
            .into_iter()
            .filter(|client| client["mapped"].as_bool() != Some(false))
            .collect()),
        _ => bail!("unexpected hyprctl clients output"),
    }
}

pub fn active_address() -> Option<String> {
    json("j/activewindow")
        .ok()
        .and_then(|window| window["address"].as_str().map(str::to_owned))
}

/// The logical geometry of the monitor a window is on.
fn monitor_of(client: &Value, monitors: &Value) -> Result<screenshot::Region> {
    monitors
        .as_array()
        .into_iter()
        .flatten()
        .find(|monitor| monitor["id"].is_i64() && monitor["id"] == client["monitor"])
        .and_then(screenshot::monitor_region)
        .map_or_else(|| screenshot::pick_monitor(monitors, None), Ok)
}

/// Whether a window's workspace is on one of the monitors right now. Hyprland
/// also reports a place on the desktop (and `visible`) for windows that
/// aren't, but what's there is another window.
fn is_on_screen(client: &Value, monitors: &Value) -> bool {
    if client["hidden"].as_bool() == Some(true) {
        return false; // Behind another tab of its group.
    }
    let workspace = &client["workspace"];
    if client["pinned"].as_bool() == Some(true) || workspace.is_null() {
        return true;
    }
    monitors
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|monitor| [&monitor["activeWorkspace"], &monitor["specialWorkspace"]])
        .any(|shown| {
            // Named and special workspaces may have no id.
            let same = |key: &str| (!shown[key].is_null()).then(|| shown[key] == workspace[key]);
            same("id").or_else(|| same("name")).unwrap_or(false)
        })
}

/// Fails when a window can't be seen, so a picture of its place on the
/// desktop would show something else.
pub fn ensure_on_screen(client: &Value) -> Result<()> {
    if is_on_screen(client, &json("j/monitors")?) {
        return Ok(());
    }
    bail!(
        "the window {:?} ({}) isn't on screen: it's on workspace {}, which no monitor shows now, or behind another tab. Focus it first to see it",
        clip(text(&client["title"]), 80),
        text(&client["class"]),
        text(&client["workspace"]["name"])
    )
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn pair(value: &Value) -> (i64, i64) {
    (
        value[0].as_i64().unwrap_or(0),
        value[1].as_i64().unwrap_or(0),
    )
}

/// One line per window, focused first.
pub fn describe(client: &Value, active: Option<&str>) -> String {
    let (x, y) = pair(&client["at"]);
    let (w, h) = pair(&client["size"]);
    let mut flags = Vec::new();
    if active == client["address"].as_str() {
        flags.push("focused");
    }
    if client["floating"].as_bool() == Some(true) {
        flags.push("floating");
    }
    if client["pinned"].as_bool() == Some(true) {
        flags.push("pinned");
    }
    if client["fullscreen"].as_i64().unwrap_or(0) > 0 {
        flags.push("fullscreen");
    }
    if client["hidden"].as_bool() == Some(true) {
        flags.push("hidden");
    }
    format!(
        "{} class={:?} title={:?} workspace={} at {x},{y} size {w}x{h}{}",
        text(&client["address"]),
        text(&client["class"]),
        clip(text(&client["title"]), 80),
        text(&client["workspace"]["name"]),
        if flags.is_empty() {
            String::new()
        } else {
            format!(" [{}]", flags.join(", "))
        }
    )
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

pub fn list() -> Result<String> {
    let mut clients = clients()?;
    let active = active_address();
    clients.sort_by_key(|client| client["focusHistoryID"].as_i64().unwrap_or(i64::MAX));
    let workspace = json("j/activeworkspace")
        .ok()
        .map(|ws| text(&ws["name"]).to_owned())
        .unwrap_or_default();
    let mut lines = vec![format!(
        "Current workspace: {workspace}. Windows, most recently focused first:"
    )];
    lines.extend(
        clients
            .iter()
            .map(|client| format!("- {}", describe(client, active.as_deref()))),
    );
    if clients.is_empty() {
        lines.push("(no windows)".into());
    }
    Ok(lines.join("\n"))
}

/// The windows `selector` stands for, as in [`find`].
fn matching(selector: &str) -> Result<Vec<Value>> {
    let clients = clients()?;
    let lower = selector.to_lowercase();
    Ok(if let Some(address) = selector.strip_prefix("address:") {
        let address = address.trim().trim_start_matches("0x");
        clients
            .into_iter()
            .filter(|client| text(&client["address"]).trim_start_matches("0x") == address)
            .collect()
    } else if let Some(class) = lower.strip_prefix("class:") {
        clients
            .into_iter()
            .filter(|client| text(&client["class"]).to_lowercase().contains(class.trim()))
            .collect()
    } else if let Some(title) = lower.strip_prefix("title:") {
        clients
            .into_iter()
            .filter(|client| text(&client["title"]).to_lowercase().contains(title.trim()))
            .collect()
    } else if selector.starts_with("0x") {
        let address = selector.trim_start_matches("0x");
        clients
            .into_iter()
            .filter(|client| text(&client["address"]).trim_start_matches("0x") == address)
            .collect()
    } else {
        clients
            .into_iter()
            .filter(|client| {
                text(&client["class"]).to_lowercase().contains(&lower)
                    || text(&client["title"]).to_lowercase().contains(&lower)
            })
            .collect()
    })
}

/// Whether `selector` stands for any window at all.
pub fn any_matches(selector: &str) -> Result<bool> {
    Ok(!matching(selector.trim())?.is_empty())
}

/// `active`, `address:0x…`, `class:…`, `title:…`, or text matching either
/// (case-insensitive substrings).
pub fn find(selector: &str) -> Result<Value> {
    let selector = selector.trim();
    if selector.is_empty() || selector == "active" {
        let window = json("j/activewindow")?;
        if text(&window["address"]).is_empty() {
            bail!("no window is focused");
        }
        return Ok(window);
    }
    let matches = matching(selector)?;
    match matches.len() {
        0 => bail!("no window matches {selector:?}; list windows to see them"),
        1 => Ok(matches.into_iter().next().unwrap_or_default()),
        n => {
            let active = active_address();
            let lines: Vec<String> = matches
                .iter()
                .take(8)
                .map(|client| format!("- {}", describe(client, active.as_deref())))
                .collect();
            bail!(
                "{n} windows match {selector:?}; pick one by address:\n{}",
                lines.join("\n")
            )
        }
    }
}

fn workspace_literal(value: &Value) -> Result<String> {
    match value {
        Value::Number(number) => Ok(number.to_string()),
        Value::String(name) if name.trim().parse::<i64>().is_ok() => Ok(name.trim().to_owned()),
        Value::String(name) if !name.trim().is_empty() => Ok(lua_string(name.trim())),
        _ => bail!("workspace must be a number or a name"),
    }
}

/// Acts on a window (or switches workspace) and reports the result.
pub fn act(arguments: &Value) -> Result<String> {
    let action = arguments["action"].as_str().context("action is required")?;
    if action == "switch_workspace" {
        let workspace = workspace_literal(&arguments["workspace"])?;
        dispatch(&format!("hl.dsp.focus({{ workspace = {workspace} }})"))?;
        return Ok("Switched workspace.".into());
    }
    let selector = arguments["window"].as_str().unwrap_or("active");
    let client = find(selector)?;
    let address = text(&client["address"]).to_owned();
    let target = lua_string(&format!("address:{address}"));
    let floating = client["floating"].as_bool() == Some(true);
    let ensure_floating = || -> Result<()> {
        if !floating {
            dispatch(&format!(
                "hl.dsp.window.float({{ action = \"enable\", window = {target} }})"
            ))?;
        }
        Ok(())
    };
    match action {
        "focus" => dispatch(&format!("hl.dsp.focus({{ window = {target} }})"))?,
        "close" => dispatch(&format!("hl.dsp.window.close({{ window = {target} }})"))?,
        "float" => ensure_floating()?,
        "tile" => {
            if floating {
                dispatch(&format!(
                    "hl.dsp.window.float({{ action = \"disable\", window = {target} }})"
                ))?
            }
        }
        "pin" | "unpin" => {
            let pinned = client["pinned"].as_bool() == Some(true);
            if (action == "pin") != pinned {
                if action == "pin" {
                    ensure_floating()?;
                }
                dispatch(&format!("hl.dsp.window.pin({{ window = {target} }})"))?;
            }
        }
        "fullscreen" | "exit_fullscreen" => {
            let fullscreen = client["fullscreen"].as_i64().unwrap_or(0) > 0;
            if (action == "fullscreen") != fullscreen {
                dispatch(&format!(
                    "hl.dsp.window.fullscreen({{ window = {target} }})"
                ))?;
            }
        }
        "move" => {
            let x = arguments["x"]
                .as_f64()
                .context("move needs x and y (desktop pixels)")?;
            let y = arguments["y"]
                .as_f64()
                .context("move needs x and y (desktop pixels)")?;
            ensure_floating()?;
            dispatch(&format!(
                "hl.dsp.window.move({{ x = {}, y = {}, window = {target} }})",
                x.round(),
                y.round()
            ))?;
        }
        "resize" => {
            let width = arguments["width"]
                .as_f64()
                .context("resize needs width and height")?;
            let height = arguments["height"]
                .as_f64()
                .context("resize needs width and height")?;
            if width < 50.0 || height < 50.0 {
                bail!("windows can't be smaller than 50x50");
            }
            ensure_floating()?;
            dispatch(&format!(
                "hl.dsp.window.resize({{ x = {}, y = {}, window = {target} }})",
                width.round(),
                height.round()
            ))?;
        }
        "center" => {
            ensure_floating()?;
            let client = if floating {
                client
            } else {
                // Floating may have given it another size.
                std::thread::sleep(Duration::from_millis(60));
                find(&address)?
            };
            let monitor = monitor_of(&client, &json("j/monitors")?)?;
            let (w, h) = pair(&client["size"]);
            dispatch(&format!(
                "hl.dsp.window.move({{ x = {}, y = {}, window = {target} }})",
                monitor.x + ((monitor.width as i64 - w) / 2).max(0),
                monitor.y + ((monitor.height as i64 - h) / 2).max(0)
            ))?;
        }
        "to_workspace" => {
            let workspace = workspace_literal(&arguments["workspace"])?;
            dispatch(&format!(
                "hl.dsp.window.move({{ workspace = {workspace}, window = {target} }})"
            ))?;
        }
        other => bail!(
            "unknown action {other:?}; use focus, close, float, tile, pin, unpin, fullscreen, exit_fullscreen, move, resize, center, to_workspace or switch_workspace"
        ),
    }
    // Report the window as it is now (it may be gone after close).
    std::thread::sleep(Duration::from_millis(60));
    let active = active_address();
    let now = clients()?
        .into_iter()
        .find(|client| text(&client["address"]) == address);
    Ok(match now {
        Some(client) => format!("Done. {}", describe(&client, active.as_deref())),
        None => "Done; the window is gone.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lua_strings_are_escaped() {
        assert_eq!(lua_string(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(lua_string("x\ny"), r#""x\ny""#);
    }

    #[test]
    fn windows_are_centred_on_their_own_monitor() {
        let monitors = json!([
            {"id": 0, "name": "A", "width": 1920, "height": 1080, "x": 0, "y": 0, "focused": true},
            {"id": 1, "name": "B", "width": 1280, "height": 1024, "x": 1920, "y": 0}
        ]);
        let label = |client: Value| monitor_of(&client, &monitors).unwrap().label;
        assert_eq!(label(json!({"monitor": 1})), "B");
        assert_eq!(label(json!({"monitor": 0})), "A");
        assert_eq!(label(json!({})), "A");
    }

    #[tokio::test]
    async fn cut_off_titles_dont_end_the_events() {
        let mut stream = b"windowtitlev2>>a1,caf\xc3\nopenwindow>>b2,1,kitty,fish\n".as_slice();
        let mut events = Events(BufReader::new(&mut stream));
        assert_eq!(
            events.next().await.as_deref(),
            Some("windowtitlev2>>a1,caf\u{fffd}")
        );
        assert_eq!(
            events.next().await.as_deref(),
            Some("openwindow>>b2,1,kitty,fish")
        );
        assert_eq!(events.next().await, None);
    }

    #[test]
    fn windows_on_other_workspaces_are_not_on_screen() {
        let monitors = json!([
            {"activeWorkspace": {"id": 1, "name": "1"}, "specialWorkspace": {"name": ""}},
            {"activeWorkspace": {"name": "web"}, "specialWorkspace": {"id": -98, "name": "special:x"}}
        ]);
        let seen = |client: Value| is_on_screen(&client, &monitors);
        assert!(seen(json!({"workspace": {"id": 1, "name": "1"}})));
        assert!(seen(json!({"workspace": {"name": "web"}})));
        assert!(seen(json!({"workspace": {"id": -98, "name": "special:x"}})));
        assert!(!seen(
            json!({"workspace": {"id": 5, "name": "5"}, "visible": true})
        ));
        assert!(!seen(json!({"workspace": {"name": "mail"}})));
        assert!(seen(
            json!({"workspace": {"id": 5, "name": "5"}, "pinned": true})
        ));
        assert!(!seen(
            json!({"workspace": {"id": 1, "name": "1"}, "hidden": true})
        ));
    }

    #[test]
    fn workspaces_are_numbers_or_names() {
        assert_eq!(workspace_literal(&json!(3)).unwrap(), "3");
        assert_eq!(workspace_literal(&json!("4")).unwrap(), "4");
        assert_eq!(
            workspace_literal(&json!("special:x")).unwrap(),
            "\"special:x\""
        );
        assert!(workspace_literal(&json!(null)).is_err());
    }

    #[test]
    fn descriptions_mention_state() {
        let client = json!({
            "address": "0x1", "class": "kitty", "title": "fish", "workspace": {"name": "2"},
            "at": [10, 20], "size": [800, 600], "floating": true, "pinned": false, "fullscreen": 0
        });
        assert_eq!(
            describe(&client, Some("0x1")),
            "0x1 class=\"kitty\" title=\"fish\" workspace=2 at 10,20 size 800x600 [focused, floating]"
        );
    }
}
