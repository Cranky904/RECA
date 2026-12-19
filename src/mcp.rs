//! `reca mcp`: a small MCP server (JSON-RPC over stdio) that Claude Code
//! starts for RECA's own tools: screenshots and RECA's settings. Tool errors
//! are returned to the model as errors, never as success.

use crate::{
    config::{self, Config},
    screenshot::{self, Target},
};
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
            "description": "Capture the screen quickly and return it as an image. By default the focused monitor; use target \"window\" for just the active window, or \"all\" for every monitor. The result explains how image pixels map to desktop coordinates.",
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
    Ok(json!([
        {
            "type": "image",
            "data": base64::engine::general_purpose::STANDARD.encode(&shot.jpeg),
            "mimeType": "image/jpeg"
        },
        {"type": "text", "text": shot.description}
    ]))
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
            ["screenshot", "get_settings", "set_hotkey", "set_model"]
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
    }
}
