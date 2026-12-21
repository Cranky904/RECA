//! Floating panels: windows the agent fills with its own HTML (text, images,
//! SVG drawings, buttons, forms). They are shown by `reca-panel`, a Qt
//! WebEngine helper that holds every open panel, and Hyprland is told to keep
//! them floating. Buttons can run commands the agent declared up front, send
//! RECA a request, start listening, or answer a question the agent is
//! waiting on.

use crate::{
    input::hyprland_request,
    ipc, popup, screenshot,
    windows::{self, lua_string},
};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, mpsc, oneshot},
};

const MAX_PANELS: usize = 12;
const DEFAULT_SIZE: (u32, u32) = (420, 300);
const MARGIN: i64 = 24;
const GAP: i64 = 12;
const TITLE_PREFIX: &str = "reca-panel:";

#[derive(Debug, Clone, PartialEq)]
enum Action {
    Run(String),
    Ask(String),
    Listen,
    Close,
    Reply(Value),
}

impl Action {
    fn parse(name: &str, value: &Value) -> Result<Self> {
        let object = value.as_object().with_context(|| {
            format!("action {name:?} must be an object like {{\"run\": \"…\"}}")
        })?;
        if let Some(command) = object.get("run").and_then(Value::as_str) {
            if command.trim().is_empty() {
                bail!("action {name:?} has an empty command");
            }
            return Ok(Self::Run(command.to_owned()));
        }
        if let Some(text) = object.get("ask").and_then(Value::as_str) {
            return Ok(Self::Ask(text.to_owned()));
        }
        if object.get("listen").and_then(Value::as_bool) == Some(true) {
            return Ok(Self::Listen);
        }
        if object.get("close").and_then(Value::as_bool) == Some(true) {
            return Ok(Self::Close);
        }
        if let Some(reply) = object.get("reply") {
            return Ok(Self::Reply(reply.clone()));
        }
        bail!("action {name:?} needs run, ask, listen, close or reply")
    }

    fn describe(&self) -> String {
        match self {
            Self::Run(command) => format!("runs `{command}`"),
            Self::Ask(text) => format!("asks RECA {text:?}"),
            Self::Listen => "starts listening".into(),
            Self::Close => "closes the panel".into(),
            Self::Reply(value) => format!("answers {value}"),
        }
    }
}

#[derive(Debug, Clone)]
struct Panel {
    title: String,
    width: u32,
    height: u32,
    /// Where it was placed: a named spot ("top_right") or explicit "x,y".
    anchor: String,
    pinned: bool,
    actions: HashMap<String, Action>,
    address: Option<String>,
}

struct Process {
    // Dropping the child kills it.
    _child: Child,
    stdin: ChildStdin,
}

#[derive(Default)]
struct State {
    process: Option<Process>,
    generation: u64,
    panels: HashMap<String, Panel>,
    waiters: HashMap<String, Vec<oneshot::Sender<Value>>>,
    next_id: u32,
}

#[derive(Clone)]
pub struct Panels {
    inner: Arc<Mutex<State>>,
    commands: mpsc::UnboundedSender<ipc::Command>,
    /// `[popup] accent`, for buttons and focus rings in RECA's panel style.
    accent: Arc<std::sync::Mutex<String>>,
}

impl Panels {
    /// `commands` receives requests and listening toggles from panel buttons.
    pub fn new(commands: mpsc::UnboundedSender<ipc::Command>, accent: String) -> Self {
        apply_window_rule();
        Self {
            inner: Arc::new(Mutex::new(State::default())),
            commands,
            accent: Arc::new(std::sync::Mutex::new(accent)),
        }
    }

    /// New panels (and updated ones) use this accent colour.
    pub fn set_accent(&self, accent: String) {
        if let Ok(mut current) = self.accent.lock() {
            *current = accent;
        }
    }

    fn accent(&self) -> String {
        self.accent
            .lock()
            .map(|accent| accent.clone())
            .unwrap_or_default()
    }

    pub async fn count(&self) -> usize {
        self.inner.lock().await.panels.len()
    }

    async fn ensure_process(&self, state: &mut State) -> Result<()> {
        if state.process.is_some() {
            return Ok(());
        }
        let binary = popup::locate("reca-panel", "RECA_PANEL")?;
        let mut command = popup::qt_command(&binary);
        // QtWebEngine looks for its helper process and data next to Qt
        // itself, which on Nix is another package.
        for (variable, value) in [
            (
                "QTWEBENGINEPROCESS_PATH",
                option_env!("RECA_WEBENGINE_PROCESS"),
            ),
            (
                "QTWEBENGINE_RESOURCES_PATH",
                option_env!("RECA_WEBENGINE_RESOURCES"),
            ),
            (
                "QTWEBENGINE_LOCALES_PATH",
                option_env!("RECA_WEBENGINE_LOCALES"),
            ),
        ] {
            if let Some(value) = value
                && std::env::var_os(variable).is_none()
            {
                command.env(variable, value);
            }
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("could not start {}", binary.display()))?;
        let stdin = child.stdin.take().context("reca-panel has no stdin")?;
        let stdout = child.stdout.take().context("reca-panel has no stdout")?;
        state.generation += 1;
        let generation = state.generation;
        let panels = self.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(event) = serde_json::from_str::<Value>(&line) {
                    panels.event(event, generation).await;
                }
            }
            panels.exited(generation).await;
        });
        state.process = Some(Process {
            _child: child,
            stdin,
        });
        Ok(())
    }

    async fn send(state: &mut State, message: &Value) -> Result<()> {
        let Some(process) = state.process.as_mut() else {
            bail!("the panel helper isn't running");
        };
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        let written = async {
            process.stdin.write_all(&line).await?;
            process.stdin.flush().await
        }
        .await;
        if let Err(error) = written {
            state.process = None;
            bail!("the panel helper stopped: {error}");
        }
        Ok(())
    }

    /// Opens a panel, or updates one by id (content, size, position, pin,
    /// actions). With `wait_seconds`, waits for the user's answer.
    pub async fn show(&self, request: &Value) -> Result<Value> {
        let requested_id = match request["id"].as_str() {
            Some(id) => Some(valid_id(id)?),
            None => None,
        };
        let html = request["html"].as_str();
        if html.is_some_and(|html| html.len() > 1_500_000) {
            bail!("the HTML is too large (over 1.5 MB); reference images by file path instead");
        }
        let wait = request["wait_seconds"]
            .as_f64()
            .filter(|seconds| *seconds > 0.0)
            .map(|seconds| Duration::from_secs_f64(seconds.min(900.0)));
        let position = position_request(request)?;

        let (id, is_new, previous, panel, waiter) = {
            let mut state = self.inner.lock().await;
            let id = match requested_id {
                Some(id) => id,
                None => loop {
                    state.next_id += 1;
                    let id = format!("p{}", state.next_id);
                    if !state.panels.contains_key(&id) {
                        break id;
                    }
                },
            };
            let previous = state.panels.get(&id).cloned();
            let is_new = previous.is_none();
            if is_new && html.is_none() {
                bail!("there is no panel {id:?}; give html to open it");
            }
            if is_new && state.panels.len() >= MAX_PANELS {
                bail!("{MAX_PANELS} panels are open already; close some first");
            }
            let mut panel = previous.clone().unwrap_or(Panel {
                title: "RECA".into(),
                width: DEFAULT_SIZE.0,
                height: DEFAULT_SIZE.1,
                anchor: "top_right".into(),
                pinned: false,
                actions: HashMap::new(),
                address: None,
            });
            if let Some(title) = request["title"].as_str().map(str::trim)
                && !title.is_empty()
            {
                panel.title = title.chars().take(80).collect();
            }
            if let Some(width) = request["width"].as_u64() {
                panel.width = width.clamp(120, 4000) as u32;
            }
            if let Some(height) = request["height"].as_u64() {
                panel.height = height.clamp(60, 3000) as u32;
            }
            if let Some(pinned) = request["pinned"].as_bool() {
                panel.pinned = pinned;
            }
            if let Some(anchor) = &position {
                panel.anchor = anchor.clone();
            }
            match &request["actions"] {
                Value::Null => {}
                Value::Object(actions) => {
                    panel.actions = actions
                        .iter()
                        .map(|(name, value)| Ok((name.clone(), Action::parse(name, value)?)))
                        .collect::<Result<_>>()?;
                }
                _ => bail!("actions must be an object mapping names to actions"),
            }
            self.ensure_process(&mut state).await?;
            if is_new
                || html.is_some()
                || previous
                    .as_ref()
                    .is_some_and(|p| (p.width, p.height) != (panel.width, panel.height))
            {
                Self::send(
                    &mut state,
                    &json!({
                        "op": "show",
                        "id": id,
                        "title": format!("{TITLE_PREFIX}{id}"),
                        "html": html.map(|html| wrap_html(html, &self.accent())),
                        "width": panel.width,
                        "height": panel.height,
                    }),
                )
                .await?;
            }
            let waiter = wait.map(|_| {
                let (sender, receiver) = oneshot::channel();
                state.waiters.entry(id.clone()).or_default().push(sender);
                receiver
            });
            state.panels.insert(id.clone(), panel.clone());
            (id, is_new, previous, panel, waiter)
        };

        // Hyprland work happens outside the lock.
        let address = match panel.address.clone() {
            Some(address) => address,
            None => self.wait_for_window(&id).await?,
        };
        let target = lua_string(&format!("address:{address}"));
        let resized = previous
            .as_ref()
            .is_none_or(|p| (p.width, p.height) != (panel.width, panel.height));
        if resized {
            windows::dispatch(&format!(
                "hl.dsp.window.resize({{ x = {}, y = {}, window = {target} }})",
                panel.width, panel.height
            ))?;
        }
        if is_new || position.is_some() || resized {
            let others = self.others(&id).await;
            let (x, y) = place(&panel.anchor, panel.width, panel.height, &others)?;
            windows::dispatch(&format!(
                "hl.dsp.window.move({{ x = {x}, y = {y}, window = {target} }})"
            ))?;
        }
        let was_pinned = previous.as_ref().is_some_and(|p| p.pinned);
        if panel.pinned != was_pinned {
            windows::dispatch(&format!("hl.dsp.window.pin({{ window = {target} }})"))?;
        }
        if request["focus"].as_bool() == Some(true) {
            windows::dispatch(&format!("hl.dsp.focus({{ window = {target} }})"))?;
        }
        {
            let mut state = self.inner.lock().await;
            if let Some(stored) = state.panels.get_mut(&id) {
                stored.address = Some(address.clone());
            }
            if is_new || previous.as_ref().is_some_and(|p| p.title != panel.title) {
                let _ = Self::send(
                    &mut state,
                    &json!({"op": "title", "id": id, "title": panel.title}),
                )
                .await;
            }
        }

        let mut result = json!({
            "id": id,
            "opened": is_new,
            "size": [panel.width, panel.height],
            "position": panel.anchor,
            "pinned": panel.pinned,
        });
        if let (Some(waiter), Some(wait)) = (waiter, wait) {
            match tokio::time::timeout(wait, waiter).await {
                Ok(Ok(answer)) => result["answer"] = answer,
                Ok(Err(_)) => result["answer"] = json!({"closed": true}),
                Err(_) => result["timed_out"] = json!(true),
            }
        }
        Ok(result)
    }

    /// Finds the new panel's Hyprland window by its initial title.
    async fn wait_for_window(&self, id: &str) -> Result<String> {
        let wanted = format!("{TITLE_PREFIX}{id}");
        // The first panel starts Chromium, which takes a moment.
        for _ in 0..80 {
            if let Ok(clients) = windows::clients()
                && let Some(address) = clients.iter().find_map(|client| {
                    (client["initialTitle"].as_str() == Some(wanted.as_str())
                        || client["title"].as_str() == Some(wanted.as_str()))
                    .then(|| client["address"].as_str().map(str::to_owned))
                    .flatten()
                })
            {
                return Ok(address);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            if !self.inner.lock().await.panels.contains_key(id) {
                bail!("the panel closed before it appeared");
            }
        }
        bail!("the panel window didn't appear (is reca-panel built? see RECA's log)")
    }

    /// Other panels' anchors and sizes, for stacking.
    async fn others(&self, id: &str) -> Vec<(String, u32, u32)> {
        self.inner
            .lock()
            .await
            .panels
            .iter()
            .filter(|(other, _)| other.as_str() != id)
            .map(|(_, panel)| (panel.anchor.clone(), panel.width, panel.height))
            .collect()
    }

    pub async fn close(&self, id: &str) -> Result<Value> {
        let mut state = self.inner.lock().await;
        let ids: Vec<String> = if id == "all" {
            state.panels.keys().cloned().collect()
        } else if state.panels.contains_key(id) {
            vec![id.to_owned()]
        } else {
            bail!("there is no panel {id:?}");
        };
        for id in &ids {
            let _ = Self::send(&mut state, &json!({"op": "close", "id": id})).await;
            Self::forget(&mut state, id);
        }
        if state.panels.is_empty() {
            state.process = None;
        }
        Ok(json!({"closed": ids}))
    }

    fn forget(state: &mut State, id: &str) {
        state.panels.remove(id);
        for waiter in state.waiters.remove(id).unwrap_or_default() {
            let _ = waiter.send(json!({"closed": true}));
        }
    }

    pub async fn list(&self) -> Value {
        let state = self.inner.lock().await;
        let mut panels: Vec<Value> = state
            .panels
            .iter()
            .map(|(id, panel)| {
                let actions: Map<String, Value> = panel
                    .actions
                    .iter()
                    .map(|(name, action)| (name.clone(), json!(action.describe())))
                    .collect();
                json!({
                    "id": id,
                    "title": panel.title,
                    "size": [panel.width, panel.height],
                    "position": panel.anchor,
                    "pinned": panel.pinned,
                    "actions": actions,
                })
            })
            .collect();
        panels.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        json!({"panels": panels})
    }

    async fn exited(&self, generation: u64) {
        let mut state = self.inner.lock().await;
        if state.generation != generation {
            return;
        }
        state.process = None;
        let ids: Vec<String> = state.panels.keys().cloned().collect();
        if !ids.is_empty() {
            eprintln!(
                "reca: the panel helper stopped; {} panels closed",
                ids.len()
            );
        }
        for id in ids {
            Self::forget(&mut state, &id);
        }
    }

    async fn event(&self, event: Value, generation: u64) {
        let id = event["id"].as_str().unwrap_or_default().to_owned();
        let mut state = self.inner.lock().await;
        if state.generation != generation {
            return;
        }
        let Some(panel) = state.panels.get(&id).cloned() else {
            return;
        };
        match event["event"].as_str().unwrap_or_default() {
            "action" => {
                let name = event["name"].as_str().unwrap_or_default();
                match panel.actions.get(name) {
                    Some(Action::Run(command)) => run_detached(command),
                    Some(Action::Ask(text)) => {
                        let _ = self.commands.send(ipc::Command::Ask(format!(
                            "[Panel \"{}\"] {text}",
                            panel.title
                        )));
                    }
                    Some(Action::Listen) => {
                        let _ = self.commands.send(ipc::Command::Toggle);
                    }
                    Some(Action::Close) => {
                        let _ = Self::send(&mut state, &json!({"op": "close", "id": id})).await;
                        Self::forget(&mut state, &id);
                    }
                    Some(Action::Reply(value)) => {
                        let value = value.clone();
                        self.answer(&mut state, &id, &panel, value);
                    }
                    None => eprintln!("reca: panel {id} has no action {name:?}"),
                }
            }
            "reply" => self.answer(&mut state, &id, &panel, event["value"].clone()),
            "close" => {
                let _ = Self::send(&mut state, &json!({"op": "close", "id": id})).await;
                Self::forget(&mut state, &id);
            }
            // The user closed the window.
            "closed" => Self::forget(&mut state, &id),
            "open" => {
                if let Some(url) = event["url"]
                    .as_str()
                    .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
                {
                    run_detached(&format!("xdg-open {}", shell_quote(url)));
                }
            }
            _ => {}
        }
        if state.panels.is_empty() {
            state.process = None;
        }
    }

    /// Gives an answer to whoever waits on this panel, or to RECA as a
    /// new request when nobody does.
    fn answer(&self, state: &mut State, id: &str, panel: &Panel, value: Value) {
        let delivered = state
            .waiters
            .remove(id)
            .unwrap_or_default()
            .into_iter()
            .filter(|waiter| !waiter.is_closed())
            .fold(false, |delivered, waiter| {
                waiter.send(value.clone()).is_ok() || delivered
            });
        if !delivered {
            let text = match &value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let _ = self.commands.send(ipc::Command::Ask(format!(
                "[Panel \"{}\" ({id})] The user answered in the panel: {text}",
                panel.title
            )));
        }
    }
}

fn valid_id(id: &str) -> Result<String> {
    let id = id.trim();
    if id.is_empty()
        || id.len() > 32
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("panel ids are 1-32 letters, digits, - or _");
    }
    Ok(id.to_owned())
}

const ANCHORS: [&str; 10] = [
    "center",
    "top_left",
    "top",
    "top_right",
    "left",
    "right",
    "bottom_left",
    "bottom",
    "bottom_right",
    "cursor",
];

/// The requested placement: x/y in desktop pixels, or a named spot.
fn position_request(request: &Value) -> Result<Option<String>> {
    match (request["x"].as_f64(), request["y"].as_f64()) {
        (Some(x), Some(y)) => return Ok(Some(format!("{},{}", x.round(), y.round()))),
        (None, None) => {}
        _ => bail!("x and y must be given together"),
    }
    match request["position"].as_str() {
        None => Ok(None),
        Some(position) => {
            let position = position.trim().to_lowercase().replace(['-', ' '], "_");
            if ANCHORS.contains(&position.as_str()) {
                Ok(Some(position))
            } else {
                bail!("position must be one of {}", ANCHORS.join(", "))
            }
        }
    }
}

/// Desktop coordinates for a panel at `anchor` on the focused monitor,
/// below or above other panels in the same spot.
fn place(
    anchor: &str,
    width: u32,
    height: u32,
    others: &[(String, u32, u32)],
) -> Result<(i64, i64)> {
    if let Some((x, y)) = anchor.split_once(',')
        && let (Ok(x), Ok(y)) = (x.parse::<i64>(), y.parse::<i64>())
    {
        return Ok((x, y));
    }
    let monitors: Value = serde_json::from_str(&hyprland_request("j/monitors")?)
        .context("unexpected hyprctl monitors output")?;
    let focused = monitors
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|m| m["focused"].as_bool() == Some(true))
                .or(list.first())
        })
        .context("no monitors")?;
    let monitor = screenshot::monitor_region(focused).context("unexpected monitor description")?;
    let reserved: Vec<i64> = focused["reserved"]
        .as_array()
        .map(|r| r.iter().map(|v| v.as_i64().unwrap_or(0)).collect())
        .unwrap_or_default();
    let reserved = |i: usize| reserved.get(i).copied().unwrap_or(0);
    let cursor = if anchor == "cursor" {
        serde_json::from_str::<Value>(&hyprland_request("j/cursorpos")?).ok()
    } else {
        None
    };
    Ok(compute_place(
        anchor,
        (width as i64, height as i64),
        (
            monitor.x,
            monitor.y,
            monitor.width as i64,
            monitor.height as i64,
        ),
        [reserved(0), reserved(1), reserved(2), reserved(3)],
        cursor.map(|c| (c["x"].as_i64().unwrap_or(0), c["y"].as_i64().unwrap_or(0))),
        others,
    ))
}

fn compute_place(
    anchor: &str,
    (w, h): (i64, i64),
    (mx, my, mw, mh): (i64, i64, i64, i64),
    [left, top, right, bottom]: [i64; 4],
    cursor: Option<(i64, i64)>,
    others: &[(String, u32, u32)],
) -> (i64, i64) {
    let x0 = mx + left + MARGIN;
    let y0 = my + top + MARGIN;
    let x1 = mx + mw - right - MARGIN - w;
    let y1 = my + mh - bottom - MARGIN - h;
    let cx = mx + (mw - w) / 2;
    let cy = my + (mh - h) / 2;
    let stacked: i64 = others
        .iter()
        .filter(|(other, ..)| other == anchor)
        .map(|(_, _, height)| *height as i64 + GAP)
        .sum();
    let (x, y) = match anchor {
        "center" => (cx, cy),
        "top_left" => (x0, y0 + stacked),
        "top" => (cx, y0 + stacked),
        "left" => (x0, cy),
        "right" => (x1, cy),
        "bottom_left" => (x0, y1 - stacked),
        "bottom" => (cx, y1 - stacked),
        "bottom_right" => (x1, y1 - stacked),
        "cursor" => {
            let (px, py) = cursor.unwrap_or((cx, cy));
            (px + 16, py + 16)
        }
        _ => (x1, y0 + stacked), // top_right
    };
    // Stay on the monitor.
    (
        x.clamp(mx, (mx + mw - w).max(mx)),
        y.clamp(my, (my + mh - h).max(my)),
    )
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn run_detached(command: &str) {
    match Command::new("sh")
        .arg("-c")
        .arg(command)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
    {
        Ok(mut child) => {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
        Err(error) => eprintln!("reca: a panel button's command failed to start: {error}"),
    }
}

/// Panels always float, and appearing doesn't take focus from what the
/// user is doing. Applied at runtime like the popup's blur.
fn apply_window_rule() {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return;
    }
    let rule = r#"hl.window_rule({ name = "reca-panel", match = { class = "^(reca-panel)$" }, float = true, no_initial_focus = true })"#;
    match std::process::Command::new("hyprctl")
        .args(["eval", rule])
        .stdin(Stdio::null())
        .output()
    {
        Ok(output)
            if output.status.success()
                && !String::from_utf8_lossy(&output.stdout).starts_with("error") => {}
        Ok(output) => eprintln!(
            "reca: Hyprland refused the panel rule: {}",
            String::from_utf8_lossy(&output.stdout).trim()
        ),
        Err(error) => eprintln!("reca: could not run hyprctl for the panel rule: {error}"),
    }
}

/// RECA's look for panels, unless the agent writes a whole document.
const BASE_STYLE: &str = r#"<style>
:root { color-scheme: dark; --ink: #F1F5F9; --muted: rgba(241,245,249,.62); --blue: #3B82F6;
  --glass: rgba(18,20,28,.62); --edge: rgba(255,255,255,.14); --surface: rgba(255,255,255,.07); }
* { box-sizing: border-box; }
html, body { margin: 0; height: 100%; background: transparent; }
body { padding: 18px 20px; background: var(--glass); color: var(--ink);
  font: 500 14px/1.45 "Inter", system-ui, sans-serif; overflow: auto; }
h1, h2, h3 { margin: 0 0 .5em; font-weight: 650; letter-spacing: -.01em; }
h1 { font-size: 20px; } h2 { font-size: 16px; } h3 { font-size: 14px; }
p { margin: 0 0 .7em; } small, .muted { color: var(--muted); }
a { color: #93C5FD; }
img, svg, canvas, video { max-width: 100%; border-radius: 12px; }
button, .button { font: inherit; color: var(--ink); background: var(--surface); border: 1px solid var(--edge);
  border-radius: 999px; padding: 7px 16px; cursor: pointer; transition: background .15s, border-color .15s, transform .1s; }
button:hover, .button:hover { background: rgba(255,255,255,.15); border-color: rgba(255,255,255,.32); }
button:active { transform: scale(.97); }
button.primary { background: var(--blue); border-color: transparent; }
button.primary:hover { background: #2563EB; }
input, textarea, select { font: inherit; color: var(--ink); background: rgba(0,0,0,.25); border: 1px solid var(--edge);
  border-radius: 12px; padding: 8px 12px; }
:focus-visible { outline: 2px solid var(--blue); outline-offset: 2px; }
.row { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }
.card { background: var(--surface); border: 1px solid var(--edge); border-radius: 16px; padding: 12px 14px; }
::-webkit-scrollbar { width: 8px; } ::-webkit-scrollbar-thumb { background: rgba(255,255,255,.18); border-radius: 4px; }
</style>"#;

/// `window.reca` for the page: buttons with data-action / data-reply /
/// data-close work without any script, and forms submit as answers.
const BRIDGE: &str = r#"<script>
(() => {
  const send = (message) => console.log("\u0001reca " + JSON.stringify(message));
  window.reca = {
    action: (name) => send({ event: "action", name: String(name) }),
    reply: (value) => send({ event: "reply", value: value === undefined ? null : value }),
    close: () => send({ event: "close" }),
  };
  document.addEventListener("click", (event) => {
    const link = event.target.closest("a[href]");
    if (link && /^https?:/.test(link.href)) {
      event.preventDefault();
      send({ event: "open", url: link.href });
      return;
    }
    const el = event.target.closest("[data-action],[data-reply],[data-close]");
    if (!el) return;
    event.preventDefault();
    if (el.dataset.action) reca.action(el.dataset.action);
    if (el.dataset.reply !== undefined) reca.reply(el.dataset.reply);
    if (el.dataset.close !== undefined) reca.close();
  });
  document.addEventListener("submit", (event) => {
    event.preventDefault();
    reca.reply(Object.fromEntries(new FormData(event.target)));
  });
})();
</script>"#;

/// RECA's panel style in another accent colour than the default blue.
/// (`accent` is validated as `#RRGGBB` when the settings load.)
fn accent_style(accent: &str) -> String {
    if accent.is_empty() || accent.eq_ignore_ascii_case("#3B82F6") {
        return String::new();
    }
    format!(
        "<style>:root {{ --blue: {accent}; }} \
         button.primary:hover {{ background: color-mix(in srgb, {accent} 85%, black); }}</style>"
    )
}

/// Fragments get RECA's style; whole documents keep their own. Either way
/// the bridge script goes first in the head.
pub fn wrap_html(html: &str, accent: &str) -> String {
    // ASCII lowercasing keeps byte offsets valid for slicing `html`.
    let lower = html.to_ascii_lowercase();
    let is_document =
        lower.contains("<html") || lower.contains("<body") || lower.contains("<!doctype");
    if !is_document {
        return format!(
            "<!doctype html><html><head><meta charset=\"utf-8\">{BRIDGE}{BASE_STYLE}{}</head><body>{html}</body></html>",
            accent_style(accent)
        );
    }
    // Just after the opening tag `<name …>` (not `<header>` for `<head`).
    let after_tag = |name: &str| {
        lower.match_indices(name).find_map(|(start, _)| {
            let next = lower[start + name.len()..].chars().next()?;
            if next != '>' && !next.is_whitespace() {
                return None;
            }
            lower[start..].find('>').map(|end| start + end + 1)
        })
    };
    let at = after_tag("<head")
        .or_else(|| after_tag("<html"))
        .or_else(|| after_tag("<!doctype"))
        .unwrap_or(0);
    format!("{}{BRIDGE}{}", &html[..at], &html[at..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragments_get_the_style_and_documents_keep_theirs() {
        let fragment = wrap_html("<h1>Hi</h1>", "#3B82F6");
        assert!(fragment.contains(BASE_STYLE) && fragment.contains(BRIDGE));
        assert!(fragment.ends_with("</style></head><body><h1>Hi</h1></body></html>"));
        assert!(!fragment.contains("color-mix"));
        let green = wrap_html("<h1>Hi</h1>", "#22C55E");
        assert!(green.contains("--blue: #22C55E;"));
        let document = wrap_html(
            "<!DOCTYPE html><html><head><title>x</title></head><body>y</body></html>",
            "#22C55E",
        );
        assert!(!document.contains(BASE_STYLE));
        assert!(document.starts_with("<!DOCTYPE html><html><head><script>"));
        let body_only = wrap_html("<!doctype html><body><header>y</header></body>", "");
        assert!(body_only.starts_with("<!doctype html><script>"));
        let accented = wrap_html("<body>İstanbul</body>", "");
        assert!(accented.starts_with("<script>"));
    }

    #[test]
    fn actions_parse() {
        assert_eq!(
            Action::parse("a", &json!({"run": "firefox"})).unwrap(),
            Action::Run("firefox".into())
        );
        assert_eq!(
            Action::parse("b", &json!({"listen": true})).unwrap(),
            Action::Listen
        );
        assert_eq!(
            Action::parse("c", &json!({"reply": {"ok": 1}})).unwrap(),
            Action::Reply(json!({"ok": 1}))
        );
        assert!(Action::parse("d", &json!("firefox")).is_err());
        assert!(Action::parse("e", &json!({"run": "  "})).is_err());
    }

    #[test]
    fn ids_and_positions_are_validated() {
        assert_eq!(valid_id(" timer_1 ").unwrap(), "timer_1");
        assert!(valid_id("no spaces").is_err());
        assert_eq!(
            position_request(&json!({"position": "Top Right"})).unwrap(),
            Some("top_right".into())
        );
        assert_eq!(
            position_request(&json!({"x": 10.4, "y": 20})).unwrap(),
            Some("10,20".into())
        );
        assert!(position_request(&json!({"x": 1})).is_err());
        assert!(position_request(&json!({"position": "moon"})).is_err());
    }

    #[test]
    fn panels_stack_in_their_corner() {
        let monitor = (0, 0, 1920, 1080);
        let reserved = [0, 40, 0, 0];
        assert_eq!(
            compute_place("top_right", (400, 300), monitor, reserved, None, &[]),
            (1920 - 24 - 400, 64)
        );
        let others = vec![
            ("top_right".to_owned(), 400, 200),
            ("center".to_owned(), 300, 300),
        ];
        assert_eq!(
            compute_place("top_right", (400, 300), monitor, reserved, None, &others),
            (1496, 64 + 212)
        );
        assert_eq!(
            compute_place("center", (400, 300), monitor, reserved, None, &others),
            (760, 390)
        );
        // Off-screen requests are pulled back onto the monitor.
        assert_eq!(
            compute_place(
                "cursor",
                (400, 300),
                monitor,
                reserved,
                Some((1900, 1070)),
                &[]
            ),
            (1520, 780)
        );
    }
}
