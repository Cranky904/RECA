//! `reca mcp`: a small MCP server (JSON-RPC over stdio) that Claude Code
//! starts for RECA's own tools: screenshots, computer use (forwarded to the
//! daemon, which owns the input devices) and RECA's settings. Tool errors are
//! returned to the model as errors, never as success.

use crate::{
    config::{self, Config},
    ipc,
    screenshot::{self, Mapping, Target},
};
use std::sync::Mutex;

/// The most recent screenshot's mapping: mouse coordinates are given in
/// that image's pixels.
static LAST_SHOT: Mutex<Option<(Mapping, Target)>> = Mutex::new(None);
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub async fn serve() -> Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let response = match serde_json::from_str::<Value>(&line) {
            Ok(request) => handle(request).await,
            Err(error) => Some(json!({
                "jsonrpc": "2.0", "id": null,
                "error": {"code": -32700, "message": format!("parse error: {error}")}
            })),
        };
        if let Some(response) = response {
            let mut bytes = serde_json::to_vec(&response)?;
            bytes.push(b'\n');
            stdout.write_all(&bytes).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

async fn handle(request: Value) -> Option<Value> {
    let id = request.get("id").cloned()?; // Notifications get no response.
    let method = request["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": request["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "reca", "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => Ok(call(&request["params"]).await),
        _ => Err(json!({"code": -32601, "message": format!("unknown method {method}")})),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
    })
}

fn tools() -> Value {
    json!([
        {
            "name": "screenshot",
            "description": "Capture the screen quickly and return it as an image. By default the focused monitor; use target \"window\" for just the active window, or \"all\" for every monitor. The mouse tool then takes x/y in this image's pixels.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string", "enum": ["monitor", "window", "all"], "default": "monitor"},
                    "monitor": {"type": "string", "description": "Monitor name (from hyprctl monitors) when target is monitor. Default: the focused one."},
                    "max_size": {"type": "integer", "minimum": 256, "maximum": 4096, "default": screenshot::DEFAULT_MAX_SIZE, "description": "Longest image side in pixels. Smaller is faster and cheaper; raise it only to read small text."}
                }
            }
        },
        {
            "name": "key",
            "description": "Press keys on the real keyboard of the focused window. A chord is modifiers plus one key joined by +, e.g. \"ctrl+shift+t\", \"alt+tab\", \"enter\", \"super\", \"f5\", \"ctrl+plus\". Several chords are pressed in order. action \"down\"/\"up\" holds or releases keys across calls (release everything you hold when done). To enter symbols or text use type_text, not shift+digit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "keys": {"oneOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}, "maxItems": 50}], "description": "One chord or a list of chords to press in order."},
                    "action": {"type": "string", "enum": ["press", "down", "up"], "default": "press"},
                    "repeat": {"type": "integer", "minimum": 1, "maximum": 100, "default": 1},
                    "hold_ms": {"type": "integer", "minimum": 0, "maximum": 10000, "description": "How long each press is held (press only)."},
                    "screenshot_after": {"type": "boolean", "default": false, "description": "Return a fresh screenshot after the action."}
                },
                "required": ["keys"]
            }
        },
        {
            "name": "type_text",
            "description": "Type text into the focused window as keystrokes. Any characters work (accents, emoji), regardless of keyboard layout. Newlines press Enter.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string", "maxLength": 5000},
                    "delay_ms": {"type": "integer", "minimum": 0, "maximum": 200, "default": 6, "description": "Pause between characters."},
                    "screenshot_after": {"type": "boolean", "default": false}
                },
                "required": ["text"]
            }
        },
        {
            "name": "mouse",
            "description": "Use the real mouse. x/y are pixels in the most recent screenshot image (take one first), or desktop coordinates with coordinates=\"desktop\". Actions: move, click, double_click, down/up (hold or release a button), scroll (scroll_x/scroll_y in wheel clicks, positive is right/down; x/y optional), drag (from x/y to to_x/to_y). modifiers are held during the action, e.g. [\"ctrl\"] for ctrl-click.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["move", "click", "double_click", "down", "up", "scroll", "drag"]},
                    "x": {"type": "number"},
                    "y": {"type": "number"},
                    "to_x": {"type": "number"},
                    "to_y": {"type": "number"},
                    "button": {"type": "string", "enum": ["left", "right", "middle", "back", "forward"], "default": "left"},
                    "scroll_x": {"type": "integer", "minimum": -100, "maximum": 100},
                    "scroll_y": {"type": "integer", "minimum": -100, "maximum": 100},
                    "modifiers": {"type": "array", "items": {"type": "string", "enum": ["ctrl", "shift", "alt", "super", "altgr"]}},
                    "coordinates": {"type": "string", "enum": ["screenshot", "desktop"], "default": "screenshot"},
                    "screenshot_after": {"type": "boolean", "default": false}
                },
                "required": ["action"]
            }
        },
        {
            "name": "set_trigger",
            "description": "Intuition: set a trigger that wakes you up by yourself later, with instructions for your future self. Use it for reminders, scheduled jobs and reacting to events. The prompt must be self-contained (your conversation may have been restarted by then). Pass id to replace an existing trigger.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "Short name, e.g. \"stretch reminder\"."},
                    "prompt": {"type": "string", "description": "What to do when it fires, e.g. \"Remind the user to stretch.\""},
                    "when": {
                        "type": "object",
                        "description": "One of: {type:\"time\", at:\"2026-12-20T18:30\" (local; fires once)} | {type:\"time\", daily:\"08:00\", days?:[\"mon\",\"fri\"]} | {type:\"time\", every_minutes:N (min 5)} | {type:\"window\", event:\"open\"|\"close\"|\"focus\"|\"title\", class?, title?} | {type:\"process\", name, event:\"start\"|\"exit\"} | {type:\"command\", match?, failed_only?, min_duration_seconds?} (shell commands the user runs) | {type:\"file\", path, event:\"created\"|\"modified\"|\"deleted\"|\"any\"} (a file or a folder's entries) | {type:\"notification\", app?, text?}. Text fields are case-insensitive substrings; \"a|b\" matches either.",
                        "properties": {"type": {"type": "string", "enum": ["time", "window", "process", "command", "file", "notification"]}},
                        "required": ["type"]
                    },
                    "once": {"type": "boolean", "description": "Delete after firing once. Default: true for time.at, false otherwise."},
                    "cooldown_seconds": {"type": "integer", "minimum": 10, "description": "Minimum time between firings for event triggers (default 60)."},
                    "id": {"type": "string", "description": "Replace this existing trigger."}
                },
                "required": ["name", "prompt", "when"]
            }
        },
        {
            "name": "list_triggers",
            "description": "List your Intuition triggers with their ids, conditions, next firing time and instructions.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "delete_trigger",
            "description": "Delete one of your Intuition triggers by id (or exact name).",
            "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]}
        },
        {
            "name": "get_settings",
            "description": "Show RECA's current settings (hotkey, speech, audio and agent model).",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "set_hotkey",
            "description": "Change the push-to-talk key chord. Keys are Linux evdev names such as KEY_RIGHTCTRL, KEY_RIGHTALT, KEY_F13, KEY_CAPSLOCK; all must be held and the last one triggers recording. Takes effect immediately.",
            "inputSchema": {
                "type": "object",
                "properties": {"keys": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": 4}},
                "required": ["keys"]
            }
        },
        {
            "name": "set_model",
            "description": "Permanently change the Claude model RECA runs on (and optionally its effort level). Use only when the user asks. Takes effect right after the current reply; the conversation continues.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "model": {"type": "string", "description": "sonnet, opus, haiku, or a full Claude model ID."},
                    "effort": {"type": "string", "enum": ["low", "medium", "high", "xhigh", "max"]}
                },
                "required": ["model"]
            }
        }
    ])
}

async fn call(params: &Value) -> Value {
    let name = params["name"].as_str().unwrap_or_default();
    let arguments = &params["arguments"];
    let result = match name {
        "screenshot" => screenshot_tool(arguments).await,
        "key" => {
            computer_tool(
                arguments,
                json!({"op": "keys"}),
                &["keys", "action", "repeat", "hold_ms"],
            )
            .await
        }
        "type_text" => computer_tool(arguments, json!({"op": "type"}), &["text", "delay_ms"]).await,
        "mouse" => mouse_tool(arguments).await,
        "set_trigger" => trigger_tool("set", arguments).await,
        "list_triggers" => trigger_tool("list", arguments).await,
        "delete_trigger" => trigger_tool("delete", arguments).await,
        "get_settings" => get_settings().map(text),
        "set_hotkey" => set_hotkey(arguments).map(text),
        "set_model" => set_model(arguments).map(text),
        _ => Err(anyhow!("unknown tool {name}")),
    };
    match result {
        Ok(content) => json!({"content": content, "isError": false}),
        Err(error) => json!({"content": text(format!("{error:#}")), "isError": true}),
    }
}

fn text(message: impl Into<String>) -> Value {
    json!([{"type": "text", "text": message.into()}])
}

async fn screenshot_tool(arguments: &Value) -> Result<Value> {
    let target = match arguments["target"].as_str().unwrap_or("monitor") {
        "monitor" => Target::Monitor,
        "window" => Target::Window,
        "all" => Target::All,
        other => bail!("unknown target {other:?}; use monitor, window or all"),
    };
    let max_size = arguments["max_size"]
        .as_u64()
        .map(|size| size as u32)
        .unwrap_or(screenshot::DEFAULT_MAX_SIZE);
    let shot = screenshot::capture(target, arguments["monitor"].as_str(), max_size).await?;
    Ok(shot_content(shot, target))
}

fn shot_content(shot: screenshot::Shot, target: Target) -> Value {
    if let Ok(mut last) = LAST_SHOT.lock() {
        *last = Some((shot.mapping, target));
    }
    json!([
        {
            "type": "image",
            "data": base64::engine::general_purpose::STANDARD.encode(&shot.jpeg),
            "mimeType": "image/jpeg"
        },
        {"type": "text", "text": shot.description}
    ])
}

/// Forwards a computer-use request to the daemon, then optionally looks
/// again with a screenshot of the same kind as the last one.
async fn computer_tool(arguments: &Value, mut request: Value, fields: &[&str]) -> Result<Value> {
    for field in fields {
        if !arguments[*field].is_null() {
            request[*field] = arguments[*field].clone();
        }
    }
    let result = ipc::computer(&request).await?;
    let mut summary = String::from("Done.");
    if let Some([x, y]) = result["cursor"].as_array().map(Vec::as_slice) {
        summary.push_str(&format!(" Cursor at desktop {x},{y}."));
    }
    let held: Vec<String> = ["held_keys", "held_buttons"]
        .iter()
        .flat_map(|key| result[*key].as_array().cloned().unwrap_or_default())
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect();
    if !held.is_empty() {
        summary.push_str(&format!(" Still held down: {}.", held.join(", ")));
    }
    let mut content = vec![json!({"type": "text", "text": summary})];
    if arguments["screenshot_after"].as_bool() == Some(true) {
        // Give the application a moment to react.
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let target = LAST_SHOT
            .lock()
            .ok()
            .and_then(|last| last.map(|(_, target)| target))
            .unwrap_or(Target::Monitor);
        let shot = screenshot::capture(target, None, screenshot::DEFAULT_MAX_SIZE).await?;
        if let Value::Array(items) = shot_content(shot, target) {
            content.extend(items);
        }
    }
    Ok(Value::Array(content))
}

async fn trigger_tool(op: &str, arguments: &Value) -> Result<Value> {
    let mut request = arguments.clone();
    if !request.is_object() {
        request = json!({});
    }
    request["op"] = json!(op);
    let result = ipc::intuition(&request).await?;
    let summary = match op {
        "list" => {
            let triggers = result["details"].as_array().cloned().unwrap_or_default();
            if triggers.is_empty() {
                "No triggers.".to_owned()
            } else {
                result["triggers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .zip(&triggers)
                    .map(|(line, details)| {
                        format!(
                            "- {}\n  instructions: {}",
                            line.as_str().unwrap_or_default(),
                            details["prompt"].as_str().unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        }
        "set" => {
            let mut text = format!("Set {}", result["trigger"].as_str().unwrap_or_default());
            if let Some(note) = result["note"].as_str() {
                text.push_str(&format!("\n{note}"));
            }
            text
        }
        _ => format!(
            "Deleted {}.",
            result["deleted"].as_str().unwrap_or_default()
        ),
    };
    Ok(text(summary))
}

async fn mouse_tool(arguments: &Value) -> Result<Value> {
    let mut request = json!({"op": "mouse"});
    for field in ["action", "button", "scroll_x", "scroll_y", "modifiers"] {
        if !arguments[field].is_null() {
            request[field] = arguments[field].clone();
        }
    }
    let desktop = arguments["coordinates"].as_str() == Some("desktop");
    let mapping = LAST_SHOT
        .lock()
        .ok()
        .and_then(|last| last.map(|(mapping, _)| mapping));
    for (x, y) in [("x", "y"), ("to_x", "to_y")] {
        let (Some(px), Some(py)) = (arguments[x].as_f64(), arguments[y].as_f64()) else {
            if arguments[x].is_null() != arguments[y].is_null() {
                bail!("{x} and {y} must be given together");
            }
            continue;
        };
        let (dx, dy) = if desktop {
            (px, py)
        } else {
            let mapping = mapping.context(
                "take a screenshot first (x/y are pixels in it), or pass coordinates=\"desktop\"",
            )?;
            mapping.to_desktop(px, py)
        };
        request[x] = json!(dx.round());
        request[y] = json!(dy.round());
    }
    computer_tool(arguments, request, &[]).await
}

fn get_settings() -> Result<String> {
    let path = config::config_path()?;
    let config = Config::load()?;
    let rendered = toml::to_string_pretty(&config).context("rendering settings")?;
    Ok(format!("Settings file: {}\n\n{rendered}", path.display()))
}

fn set_hotkey(arguments: &Value) -> Result<String> {
    let keys: Vec<String> = arguments["keys"]
        .as_array()
        .context("keys must be an array of key names")?
        .iter()
        .map(|key| {
            key.as_str()
                .map(str::to_owned)
                .context("key names must be strings")
        })
        .collect::<Result<_>>()?;
    let codes = config::parse_keys(&keys)?;
    let names: Vec<String> = codes.iter().map(|code| format!("{code:?}")).collect();
    let mut array = toml_edit::Array::new();
    for name in &names {
        array.push(name.as_str());
    }
    config::set_value("hotkey", "keys", toml_edit::value(array))?;
    Ok(format!("Push-to-talk is now {}.", names.join(" + ")))
}

fn set_model(arguments: &Value) -> Result<String> {
    let model = arguments["model"]
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .context("model is required")?;
    if model.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("model names contain no spaces");
    }
    config::set_value("agent", "model", toml_edit::value(model))?;
    let mut message = format!("RECA will run on {model} from the next reply on.");
    if let Some(effort) = arguments["effort"].as_str() {
        if !["low", "medium", "high", "xhigh", "max"].contains(&effort) {
            bail!("effort must be low, medium, high, xhigh or max");
        }
        config::set_value("agent", "effort", toml_edit::value(effort))?;
        message = format!("RECA will run on {model} with {effort} effort from the next reply on.");
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lists_tools_and_ignores_notifications() {
        let response = handle(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .await
            .unwrap();
        let names: Vec<&str> = response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        assert_eq!(
            names,
            [
                "screenshot",
                "key",
                "type_text",
                "mouse",
                "set_trigger",
                "list_triggers",
                "delete_trigger",
                "get_settings",
                "set_hotkey",
                "set_model"
            ]
        );
        assert!(
            handle(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn tool_errors_are_reported_as_errors() {
        let result =
            call(&json!({"name": "set_hotkey", "arguments": {"keys": ["KEY_NOPE"]}})).await;
        assert_eq!(result["isError"], true);
        let result = call(&json!({"name": "screenshot", "arguments": {"target": "moon"}})).await;
        assert_eq!(result["isError"], true);
        let result = call(&json!({"name": "nope", "arguments": {}})).await;
        assert_eq!(result["isError"], true);
        // Screenshot-relative coordinates need a screenshot to refer to.
        let result =
            call(&json!({"name": "mouse", "arguments": {"action": "click", "x": 5, "y": 5}})).await;
        assert_eq!(result["isError"], true);
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("screenshot first")
        );
    }
}
