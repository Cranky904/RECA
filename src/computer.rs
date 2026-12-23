//! Computer use, owned by the daemon: the agent's MCP tools send requests
//! here over RECA's socket. The daemon holds the virtual devices (so held
//! keys survive between tool calls), shows the blue cursor while the agent is
//! in control, and releases everything when a task ends or is cancelled.

use crate::{
    config,
    cursor::Cursor,
    input::{self, Button, ButtonAction, Chord, KeyAction, Modifier, VirtualInput},
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

struct Session {
    cursor: Option<Cursor>,
    active: bool,
    /// Requests being carried out right now.
    running: usize,
    last: Instant,
}

pub struct Computer {
    input: VirtualInput,
    session: Mutex<Session>,
}

impl Computer {
    pub fn new(settings: &config::Computer) -> Result<Self> {
        let cursor = if settings.blue_cursor {
            match Cursor::prepare(
                &settings.cursor_theme,
                settings.cursor_size,
                &settings.cursor_color,
            ) {
                Ok(cursor) => Some(cursor),
                Err(error) => {
                    eprintln!("reca: no blue cursor: {error:#}");
                    None
                }
            }
        } else {
            None
        };
        Ok(Self {
            input: VirtualInput::spawn()?,
            session: Mutex::new(Session {
                cursor,
                active: false,
                running: 0,
                last: Instant::now(),
            }),
        })
    }

    fn started(&self) {
        if let Ok(mut session) = self.session.lock() {
            session.running += 1;
            session.last = Instant::now();
            if !session.active {
                session.active = true;
                if let Some(cursor) = session.cursor.as_mut() {
                    cursor.set(true);
                }
            }
        }
    }

    /// A request ended. Control may have been taken back in the meantime.
    fn ended(&self) {
        if let Ok(mut session) = self.session.lock() {
            session.running = session.running.saturating_sub(1);
            session.last = Instant::now();
        }
    }

    /// How long the agent has been idle while in control, if it is. Typing a
    /// long text isn't idling.
    pub fn idle(&self) -> Option<Duration> {
        let session = self.session.lock().ok()?;
        (session.active && session.running == 0).then(|| session.last.elapsed())
    }

    /// Gives control back: stops what's still going on, releases anything
    /// held and restores the cursor.
    pub async fn finish(&self) {
        let active = self.session.lock().map(|s| s.active).unwrap_or(false);
        if !active {
            return;
        }
        self.input.interrupt();
        if let Err(error) = self.input.release_all().await {
            eprintln!("reca: could not release keys: {error:#}");
        }
        if let Ok(mut session) = self.session.lock() {
            session.active = false;
            if let Some(cursor) = session.cursor.as_mut() {
                cursor.set(false);
            }
        }
    }

    pub async fn handle(&self, request: &Value) -> Result<Value> {
        self.started();
        let result = Self::execute(&self.input.for_one_request(), request).await;
        self.ended();
        let held = result?;
        let cursor = input::hyprland_request("j/cursorpos")
            .ok()
            .and_then(|reply| serde_json::from_str::<Value>(&reply).ok())
            .map(|position| json!([position["x"], position["y"]]))
            .unwrap_or(Value::Null);
        Ok(json!({
            "cursor": cursor,
            "held_keys": held.keys,
            "held_buttons": held.buttons,
        }))
    }

    async fn execute(input: &VirtualInput, request: &Value) -> Result<input::Held> {
        match request["op"].as_str().unwrap_or_default() {
            "keys" => {
                let chords = string_list(&request["keys"])?
                    .iter()
                    .map(|key| Chord::parse(key))
                    .collect::<Result<Vec<_>>>()?;
                if chords.is_empty() {
                    bail!("keys must name at least one key");
                }
                let action = match request["action"].as_str().unwrap_or("press") {
                    "press" | "tap" => KeyAction::Press,
                    "down" | "hold" => KeyAction::Down,
                    "up" | "release" => KeyAction::Up,
                    other => bail!("unknown key action {other:?}; use press, down or up"),
                };
                let repeat = request["repeat"].as_u64().unwrap_or(1).clamp(1, 100) as u32;
                let hold =
                    Duration::from_millis(request["hold_ms"].as_u64().unwrap_or(0).min(10_000));
                input.keys(chords, action, repeat, hold).await
            }
            "type" => {
                let text = request["text"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .context("text is required")?;
                if text.chars().count() > 5000 {
                    bail!("text is too long to type (over 5000 characters); paste it instead");
                }
                let delay =
                    Duration::from_millis(request["delay_ms"].as_u64().unwrap_or(6).min(200));
                input.type_text(text.to_owned(), delay).await
            }
            "mouse" => Self::mouse(input, request).await,
            "release" => input.release_all().await,
            other => bail!("unknown computer operation {other:?}"),
        }
    }

    async fn mouse(input: &VirtualInput, request: &Value) -> Result<input::Held> {
        let action = request["action"].as_str().unwrap_or("click");
        let button = Button::parse(request["button"].as_str().unwrap_or("left"))?;
        let modifiers = string_list(&request["modifiers"])?
            .iter()
            .map(|name| {
                let chord = Chord::parse(name)?;
                match (chord.key, chord.modifiers.as_slice()) {
                    (None, [modifier]) => Ok(*modifier),
                    _ => bail!("{name:?} is not a modifier (use ctrl, shift, alt, super or altgr)"),
                }
            })
            .collect::<Result<Vec<Modifier>>>()?;
        let at = point(request, "x", "y")?;
        if let Some((x, y)) = at
            && action != "drag"
        {
            input.move_to(x, y).await?;
        }
        match action {
            "move" => {
                if at.is_none() {
                    bail!("move needs x and y");
                }
                input.status().await
            }
            "click" => input.button(button, ButtonAction::Click, modifiers).await,
            "double_click" => {
                input
                    .button(button, ButtonAction::DoubleClick, modifiers)
                    .await
            }
            "down" => input.button(button, ButtonAction::Down, modifiers).await,
            "up" => input.button(button, ButtonAction::Up, modifiers).await,
            "scroll" => {
                let horizontal = request["scroll_x"].as_i64().unwrap_or(0).clamp(-100, 100) as i32;
                let vertical = request["scroll_y"].as_i64().unwrap_or(0).clamp(-100, 100) as i32;
                if horizontal == 0 && vertical == 0 {
                    bail!(
                        "scroll needs scroll_x or scroll_y (in wheel clicks; positive is down/right)"
                    );
                }
                input.scroll(horizontal, vertical).await
            }
            "drag" => {
                let from = at.context("drag needs x and y (the start)")?;
                let to = point(request, "to_x", "to_y")?.context("drag needs to_x and to_y")?;
                input.drag(button, from, to, modifiers).await
            }
            other => bail!(
                "unknown mouse action {other:?}; use move, click, double_click, down, up, scroll or drag"
            ),
        }
    }
}

fn point(request: &Value, x: &str, y: &str) -> Result<Option<(i32, i32)>> {
    match (request[x].as_f64(), request[y].as_f64()) {
        (Some(x), Some(y)) => Ok(Some((x.round() as i32, y.round() as i32))),
        (None, None) => Ok(None),
        _ => bail!("{x} and {y} must be given together"),
    }
}

fn string_list(value: &Value) -> Result<Vec<String>> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::String(text) => Ok(vec![text.clone()]),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_owned)
                    .context("expected a list of strings")
            })
            .collect(),
        _ => bail!("expected a string or a list of strings"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_points_are_validated() {
        assert_eq!(string_list(&json!("ctrl+c")).unwrap(), ["ctrl+c"]);
        assert_eq!(string_list(&json!(["a", "b"])).unwrap(), ["a", "b"]);
        assert!(string_list(&json!(3)).is_err());
        assert_eq!(
            point(&json!({"x": 10.4, "y": 20.6}), "x", "y").unwrap(),
            Some((10, 21))
        );
        assert!(point(&json!({"x": 10}), "x", "y").is_err());
        assert_eq!(point(&json!({}), "x", "y").unwrap(), None);
    }
}
