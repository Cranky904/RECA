//! Floating panels: windows the agent fills with its own HTML (text, images,
//! SVG drawings, buttons, forms). They are shown by `reca-panel`, a Qt
//! WebEngine helper that holds every open panel, and Hyprland is told to keep
//! them floating. Buttons can run commands the agent declared up front, send
//! RECA a request, start listening, or answer a question the agent is
//! waiting on.

use crate::{
    approval,
    input::hyprland_request,
    ipc, popup, screenshot,
    windows::{self, lua_string},
};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{Mutex, mpsc, oneshot},
};

const MAX_PANELS: usize = 12;
const DEFAULT_SIZE: (u32, u32) = (420, 300);
/// How tall a panel may grow to fit its content when no height was asked for.
const MAX_FIT_HEIGHT: u32 = 640;
const MIN_HEIGHT: u32 = 60;
/// How long the helper may take to read a message, also while it starts.
const PATIENCE: Duration = Duration::from_secs(15);
/// How long the helper stays after the last panel closed. Starting Chromium
/// takes a second, and one panel often follows another.
const LINGER: Duration = Duration::from_secs(60);
/// How long it may take to save what panels remember when it ends.
const GOODBYE: Duration = Duration::from_secs(5);
/// Chromium shows nothing at all beyond 2 MB.
const MAX_PAGE: usize = 2_000_000;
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
    /// How tall it may get while following its content's height.
    max_height: u32,
    /// Where it was placed: a named spot ("top_right") or explicit "x,y".
    anchor: String,
    pinned: bool,
    actions: HashMap<String, Action>,
    address: Option<String>,
}

struct Process {
    // Dropping the child kills it.
    child: Child,
    stdin: ChildStdin,
}

impl Process {
    /// Lets the helper end by itself, which it does without stdin. Killed, it
    /// would lose what panels saved in the last seconds.
    async fn end(self) {
        let Self { mut child, stdin } = self;
        drop(stdin);
        let _ = tokio::time::timeout(GOODBYE, child.wait()).await;
    }
}

#[derive(Default)]
struct State {
    process: Option<Process>,
    generation: u64,
    /// How many panels were ever opened.
    opened: u64,
    panels: HashMap<String, Panel>,
    waiters: HashMap<String, Vec<oneshot::Sender<Value>>>,
    next_id: u32,
}

#[derive(Clone)]
pub struct Panels {
    inner: Arc<Mutex<State>>,
    /// Held while a panel opens and finds its place, so that two at once
    /// don't take the same one.
    placing: Arc<Mutex<()>>,
    commands: mpsc::UnboundedSender<ipc::Command>,
    /// `[popup] accent`, for buttons and focus rings in RECA's panel style.
    accent: Arc<std::sync::Mutex<String>>,
    /// `[agent] ask_before_risky`, for the commands that buttons run.
    ask_first: Arc<AtomicBool>,
}

impl Panels {
    /// `commands` receives requests and listening toggles from panel buttons.
    pub fn new(commands: mpsc::UnboundedSender<ipc::Command>, accent: String) -> Self {
        Self {
            inner: Arc::new(Mutex::new(State::default())),
            placing: Arc::default(),
            commands,
            accent: Arc::new(std::sync::Mutex::new(accent)),
            ask_first: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn set_ask_first(&self, ask_first: bool) {
        self.ask_first.store(ask_first, Ordering::Relaxed);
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
        state.process = Some(Process { child, stdin });
        Ok(())
    }

    /// Ends the helper in a while, if no other panel has opened by then.
    fn end_when_idle(&self, state: &State) {
        if !state.panels.is_empty() || state.process.is_none() {
            return;
        }
        let (panels, opened) = (self.clone(), state.opened);
        tokio::spawn(async move {
            tokio::time::sleep(LINGER).await;
            let mut state = panels.inner.lock().await;
            if state.opened == opened
                && state.panels.is_empty()
                && let Some(process) = state.process.take()
            {
                // The next one has to wait: two can't use the same storage.
                process.end().await;
            }
        });
    }

    /// Closes every panel, because RECA exits.
    pub async fn stop(&self) {
        let process = self.inner.lock().await.process.take();
        if let Some(process) = process {
            process.end().await;
        }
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
        };
        let problem = match tokio::time::timeout(PATIENCE, written).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => format!("stopped: {error}"),
            Err(_) => "hangs; it starts again with the next panel".into(),
        };
        state.process = None; // Killed, if it's still there.
        bail!("the panel helper {problem}")
    }

    /// Opens a panel, or updates one by id (content, size, position, pin,
    /// actions). With `wait_seconds`, waits for the user's answer.
    pub async fn show(&self, request: &Value, caller: &ipc::Caller) -> Result<Value> {
        let requested_id = match request["id"].as_str() {
            Some(id) => Some(valid_id(id)?),
            None => None,
        };
        let html = request["html"].as_str();
        let page = html.map(|html| wrap_html(html, &self.accent()));
        if let Some(size) = page
            .as_deref()
            .map(page_size)
            .filter(|size| *size > MAX_PAGE)
        {
            bail!(
                "the HTML is too large: {:.1} MB, counting symbols and spaces three times, and 2 MB is the limit. Put images and data into files and refer to those (file:///…), or show less at once",
                size as f64 / 1e6
            );
        }
        let wait = request["wait_seconds"]
            .as_f64()
            .filter(|seconds| *seconds > 0.0)
            .map(|seconds| Duration::from_secs_f64(seconds.min(900.0)));
        let position = position_request(request)?;

        let placing = self.placing.lock().await;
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
                max_height: MAX_FIT_HEIGHT,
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
                panel.max_height = height.clamp(MIN_HEIGHT as u64, 3000) as u32;
                // New content in an open panel is fitted once it's laid out;
                // jumping to the full height first would only flicker.
                panel.height = if !is_new && html.is_some_and(|html| !is_document(html)) {
                    panel.height.min(panel.max_height)
                } else {
                    panel.max_height
                };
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
                        "html": page,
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
            state.opened += u64::from(is_new);
            state.panels.insert(id.clone(), panel.clone());
            (id, is_new, previous, panel, waiter)
        };

        // Hyprland work happens outside the lock.
        let address = match panel.address.clone() {
            Some(address) => address,
            None => match self.wait_for_window(&id).await {
                Ok(address) => address,
                Err(error) => {
                    // Otherwise it would count as open, and could still turn
                    // up later, in no particular place.
                    if is_new {
                        let _ = self.close(&id).await;
                        // The helper may hang; the next panel gets another.
                        let mut state = self.inner.lock().await;
                        if state.panels.is_empty() {
                            state.process = None;
                        }
                    }
                    return Err(error);
                }
            },
        };
        // Its content may have been fitted while the window opened. From here
        // on, `event` sees the address and adjusts the window itself.
        let panel = {
            let mut state = self.inner.lock().await;
            let stored = state
                .panels
                .get_mut(&id)
                .context("the panel closed before it was placed")?;
            stored.address = Some(address.clone());
            stored.clone()
        };
        let target = lua_string(&format!("address:{address}"));
        let resized = previous
            .as_ref()
            .is_none_or(|p| (p.width, p.height) != (panel.width, panel.height));
        let size = (panel.width as i64, panel.height as i64);
        if is_new || position.is_some() || resized {
            let clients = windows::clients()?;
            let (x, y) = match clients.iter().find(|client| has_address(client, &address)) {
                // It only changes size: it stays where the user may have put it.
                Some(client) if !is_new && position.is_none() => {
                    let old = Rect::of(client);
                    fitted(&panel.anchor, old, size)
                }
                _ => {
                    let others = self.others(&id, &address, &clients).await;
                    place(&panel.anchor, size, &others)?
                }
            };
            if resized {
                windows::dispatch(&format!(
                    "hl.dsp.window.resize({{ x = {}, y = {}, window = {target} }})",
                    size.0, size.1
                ))?;
            }
            windows::dispatch(&format!(
                "hl.dsp.window.move({{ x = {x}, y = {y}, window = {target} }})"
            ))?;
        }
        drop(placing);
        let was_pinned = previous.as_ref().is_some_and(|p| p.pinned);
        if panel.pinned != was_pinned {
            windows::dispatch(&format!("hl.dsp.window.pin({{ window = {target} }})"))?;
        }
        if request["focus"].as_bool() == Some(true) {
            windows::dispatch(&format!("hl.dsp.focus({{ window = {target} }})"))?;
        }
        {
            let mut state = self.inner.lock().await;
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
            let answer = tokio::select! {
                answer = tokio::time::timeout(wait, waiter) => answer,
                // The task was cancelled. An answer now is a new request.
                () = caller.gone() => bail!("nobody is waiting for the answer any more"),
            };
            match answer {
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

    /// The other panels with the same anchor that are in view together with
    /// this one, where they really are.
    async fn others(&self, id: &str, address: &str, clients: &[Value]) -> Vec<Rect> {
        let state = self.inner.lock().await;
        let anchor = state.panels.get(id).map(|panel| &panel.anchor);
        let same_spot: Vec<&str> = state
            .panels
            .iter()
            .filter(|(other, panel)| other.as_str() != id && Some(&panel.anchor) == anchor)
            .filter_map(|(_, panel)| panel.address.as_deref())
            .collect();
        in_view(address, &same_spot, clients)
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
        self.end_when_idle(&state);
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
                    Some(Action::Run(command)) => {
                        let command = command.clone();
                        let about = format!("A button in the panel \"{}\" does this.", panel.title);
                        let ask_first = self.ask_first.load(Ordering::Relaxed);
                        // Not here: the answer comes through a panel, too.
                        tokio::spawn(async move {
                            if !ask_first || approval::allows(&command, &about).await {
                                run_detached(&command);
                            }
                        });
                    }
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
            "fit" => {
                if let Some(height) = event["height"].as_f64()
                    && let Err(error) = Self::fit(&mut state, &id, height).await
                {
                    eprintln!("reca: could not fit panel {id} to its content: {error:#}");
                }
            }
            // The user closed the window.
            "closed" => Self::forget(&mut state, &id),
            "open" => {
                let opens = ["https://", "http://", "file:///", "mailto:"];
                if let Some(url) = event["url"]
                    .as_str()
                    .filter(|url| opens.iter().any(|start| url.starts_with(start)))
                {
                    run_detached(&format!("xdg-open {}", shell_quote(url)));
                }
            }
            _ => {}
        }
        self.end_when_idle(&state);
    }

    /// Makes a panel as tall as its content, up to its maximum.
    async fn fit(state: &mut State, id: &str, height: f64) -> Result<()> {
        let Some(panel) = state.panels.get_mut(id) else {
            return Ok(());
        };
        let height = (height.ceil().max(0.0) as u32).clamp(MIN_HEIGHT, panel.max_height);
        if height.abs_diff(panel.height) < 2 {
            return Ok(());
        }
        panel.height = height;
        let panel = panel.clone();
        let Some(address) = panel.address else {
            // Still opening: `show` places it at this size.
            let message = json!({
                "op": "show", "id": id, "width": panel.width, "height": height,
            });
            return Self::send(state, &message).await;
        };
        // From where the window is now, since the user may have moved it.
        let clients = windows::clients()?;
        let Some(client) = clients.iter().find(|client| has_address(client, &address)) else {
            return Ok(());
        };
        let old = Rect::of(client);
        let (x, y) = fitted(&panel.anchor, old, (old.w, height as i64));
        let target = lua_string(&format!("address:{address}"));
        windows::dispatch(&format!(
            "hl.dsp.window.resize({{ x = {}, y = {height}, window = {target} }})",
            old.w
        ))?;
        windows::dispatch(&format!(
            "hl.dsp.window.move({{ x = {x}, y = {y}, window = {target} }})"
        ))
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

/// How long a page is as the address Qt turns it into, where most characters
/// that aren't letters or digits take up three.
fn page_size(html: &str) -> usize {
    let plain = |b: &u8| b.is_ascii_alphanumeric() || b"-._~".contains(b);
    html.len() + 2 * html.bytes().filter(|b| !plain(b)).count()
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

/// A window's place on the desktop.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

impl Rect {
    fn of(client: &Value) -> Self {
        let number = |field: &str, index: usize| client[field][index].as_i64().unwrap_or(0);
        Self {
            x: number("at", 0),
            y: number("at", 1),
            w: number("size", 0),
            h: number("size", 1),
        }
    }
}

fn has_address(client: &Value, address: &str) -> bool {
    client["address"].as_str() == Some(address)
}

/// Where those of `wanted` are that show up together with the window at
/// `address`: on its workspace, or pinned to every one.
fn in_view(address: &str, wanted: &[&str], clients: &[Value]) -> Vec<Rect> {
    let workspace = clients
        .iter()
        .find(|client| has_address(client, address))
        .map(|client| &client["workspace"]["id"]);
    clients
        .iter()
        .filter(|client| wanted.iter().any(|other| has_address(client, other)))
        .filter(|client| {
            client["pinned"] == true
                || workspace.is_none_or(|workspace| client["workspace"]["id"] == *workspace)
        })
        .map(Rect::of)
        .collect()
}

/// Where a panel goes when its size changes, so that the edges it is anchored
/// to (or its middle) stay put.
fn fitted(anchor: &str, old: Rect, (w, h): (i64, i64)) -> (i64, i64) {
    let x = match anchor {
        "top_right" | "right" | "bottom_right" => old.x + old.w - w,
        "top" | "center" | "bottom" => old.x + (old.w - w) / 2,
        _ => old.x,
    };
    let y = match anchor {
        "bottom_left" | "bottom" | "bottom_right" => old.y + old.h - h,
        "left" | "right" | "center" => old.y + (old.h - h) / 2,
        _ => old.y,
    };
    (x, y)
}

/// Desktop coordinates for a panel at `anchor` on the focused monitor,
/// below or above other panels in the same spot.
fn place(anchor: &str, size: (i64, i64), others: &[Rect]) -> Result<(i64, i64)> {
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
        size,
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
    others: &[Rect],
) -> (i64, i64) {
    let x0 = mx + left + MARGIN;
    let y0 = my + top + MARGIN;
    let x1 = mx + mw - right - MARGIN - w;
    let y1 = my + mh - bottom - MARGIN - h;
    let cx = mx + (mw - w) / 2;
    let cy = my + (mh - h) / 2;
    // The first free spot from the edge inwards. When there is none left in
    // this column, it's the one next to it (towards `aside`), if any.
    let stack = |start: i64, top: i64, down: bool, aside: i64| {
        let mut x = start;
        loop {
            let mut y = top;
            let mut next = None;
            while let Some(other) = others.iter().find(|other| {
                x < other.x + other.w + GAP
                    && other.x < x + w + GAP
                    && y < other.y + other.h + GAP
                    && other.y < y + h + GAP
            }) {
                y = if down {
                    other.y + other.h + GAP
                } else {
                    other.y - GAP - h
                };
                // Past the narrowest one in the way, others may fit beside.
                let past = if aside < 0 {
                    other.x - GAP - w
                } else {
                    other.x + other.w + GAP
                };
                next = Some(next.map_or(past, |next: i64| {
                    if aside < 0 {
                        next.max(past)
                    } else {
                        next.min(past)
                    }
                }));
            }
            let fits = if down { y <= y1 } else { y >= y0 };
            match next {
                Some(next) if !fits && aside != 0 && (x0..=x1).contains(&next) => x = next,
                _ if fits => return (x, y),
                // Nowhere: over the others, where it would have been.
                _ => return (start, if down { y1.max(y0) } else { y0.min(y1) }),
            }
        }
    };
    let (x, y) = match anchor {
        "center" => (cx, cy),
        "top_left" => stack(x0, y0, true, 1),
        "top" => stack(cx, y0, true, 0),
        "left" => (x0, cy),
        "right" => (x1, cy),
        "bottom_left" => stack(x0, y1, false, 1),
        "bottom" => stack(cx, y1, false, 0),
        "bottom_right" => stack(x1, y1, false, -1),
        "cursor" => {
            let (px, py) = cursor.unwrap_or((cx, cy));
            (px + 16, py + 16)
        }
        _ => stack(x1, y0, true, -1), // top_right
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
/// user is doing.
pub const WINDOW_RULE: &str = r#"hl.window_rule({ name = "reca-panel", match = { class = "^(reca-panel)$" }, float = true, no_initial_focus = true })"#;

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
p { margin: 0 0 .7em; } body > :first-child { margin-top: 0; } body > :last-child { margin-bottom: 0; } small, .muted { color: var(--muted); }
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
/// data-close work without any script, and forms submit as answers, with the
/// button that was clicked.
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
    // Files open in their own program. Here they would take the panel's place.
    // (Not links that only carry an action, or lead to a place in the page.)
    const target = link ? link.getAttribute("href") : "";
    const file = target && target[0] !== '#' && link.protocol === "file:"
      && !link.matches("[data-action],[data-reply],[data-close]");
    if (link && (file || /^(https?|mailto):/.test(link.href))) {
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
    const form = event.target, clicked = event.submitter;
    const data = new FormData(form, clicked);
    const answer = {};
    for (const name of new Set(data.keys())) {
      // Several ticked boxes may share a name.
      const values = data.getAll(name).map((v) => v instanceof File ? v.name : v);
      answer[name] = values.length > 1 ? values : values[0];
    }
    // Which of several buttons it was matters, also when they have no name.
    const buttons = [...form.elements].filter((el) => el.type === "submit");
    if (clicked && !clicked.name && buttons.length > 1)
      answer.button = clicked.value || clicked.textContent.trim();
    reca.reply(answer);
  });
})();
</script>"#;

/// For fragments: a lone card or picture fills the panel instead of sitting
/// framed inside it, and the panel is told how tall its content is.
const FIT: &str = r#"<script>
document.addEventListener("DOMContentLoaded", () => {
  const body = document.body;
  const blocks = ["DIV", "SECTION", "ARTICLE", "MAIN", "FORM", "FIGURE", "ASIDE"];
  const pictures = ["IMG", "VIDEO", "CANVAS", "SVG"];
  // What the body directly shows, text included.
  const shown = () => [...body.childNodes].filter((node) =>
    node.nodeType === 1 ? node.getClientRects().length > 0
      : node.nodeType === 3 && node.data.trim() !== "");
  const painted = (style) => style.backgroundImage !== "none"
    || !/^(transparent|rgba\(.*, 0\))$/.test(style.backgroundColor)
    || parseFloat(style.borderTopWidth) > 0 || style.boxShadow !== "none";
  let card = null;
  const nodes = shown();
  if (nodes.length === 1 && nodes[0].nodeType === 1) {
    const node = nodes[0];
    const tag = node.tagName.toUpperCase();
    const style = getComputedStyle(node);
    const flows = style.position === "static" || style.position === "relative";
    if (flows && pictures.includes(tag)) {
      body.style.padding = "0";
      Object.assign(node.style, { display: "block", margin: "0 auto", borderRadius: "0" });
      if (tag === "IMG" || tag === "VIDEO")
        Object.assign(node.style, { width: "100%", height: "auto" });
    } else if (flows && blocks.includes(tag) && painted(style)) {
      card = node;
      body.style.padding = "0";
      Object.assign(node.style, { margin: "0", border: "0", borderRadius: "0",
        boxShadow: "none", width: "100%", maxWidth: "none" });
    }
  }
  const contentHeight = () => {
    if (card) card.style.minHeight = "";
    let top = Infinity, bottom = -Infinity;
    for (const node of shown()) {
      let box, margin = 0;
      if (node.nodeType === 1) {
        box = node.getBoundingClientRect();
        margin = parseFloat(getComputedStyle(node).marginBottom) || 0;
      } else {
        const range = document.createRange();
        range.selectNode(node);
        box = range.getBoundingClientRect();
      }
      top = Math.min(top, box.top);
      bottom = Math.max(bottom, box.bottom + margin);
    }
    if (card) card.style.minHeight = "100%";
    if (bottom <= top) return 0;
    const style = getComputedStyle(body);
    const [above, below] = [parseFloat(style.paddingTop), parseFloat(style.paddingBottom)];
    // Flex and grid bodies may centre their content, so only its own height
    // counts there; otherwise keep any space the page put above it.
    const start = /flex|grid/.test(style.display) ? top - above : body.getBoundingClientRect().top;
    return Math.ceil(bottom - start + below);
  };
  let sent = 0, timer = 0;
  const fit = () => {
    timer = 0;
    const height = contentHeight();
    changes.takeRecords(); // Measuring isn't a change.
    if (height > 0 && Math.abs(height - sent) > 1) {
      sent = height;
      console.log("\u0001reca " + JSON.stringify({ event: "fit", height }));
    }
  };
  const soon = () => { timer ||= setTimeout(fit, 60); };
  // Not on window resizes: a size the user chose stays.
  const changes = new MutationObserver(soon);
  changes.observe(body, { childList: true, subtree: true, characterData: true,
    attributes: true, attributeFilter: ["open", "hidden", "class", "style"] });
  addEventListener("load", soon, true); // Pictures too.
  document.fonts.ready.then(soon);
  fit();
});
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

/// Whether the HTML is a whole document rather than a fragment.
fn is_document(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    ["<html", "<body", "<!doctype"]
        .iter()
        .any(|tag| lower.contains(tag))
}

/// Fragments get RECA's style; whole documents keep their own. Either way
/// the bridge script goes first in the head.
pub fn wrap_html(html: &str, accent: &str) -> String {
    // ASCII lowercasing keeps byte offsets valid for slicing `html`.
    let lower = html.to_ascii_lowercase();
    if !is_document(html) {
        return format!(
            "<!doctype html><html><head><meta charset=\"utf-8\">{BRIDGE}{FIT}{BASE_STYLE}{}</head><body>{html}</body></html>",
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
        assert!(fragment.contains(FIT) && !document.contains(FIT));
        assert!(document.starts_with("<!DOCTYPE html><html><head><script>"));
        let body_only = wrap_html("<!doctype html><body><header>y</header></body>", "");
        assert!(body_only.starts_with("<!doctype html><script>"));
        let accented = wrap_html("<body>İstanbul</body>", "");
        assert!(accented.starts_with("<script>"));
    }

    #[tokio::test]
    async fn pages_chromium_wouldnt_show_are_refused() {
        assert_eq!(page_size("<p>é</p>"), 3 + 1 + 3 + 6 + 3 + 3 + 1 + 3);
        let (commands, _received) = mpsc::unbounded_channel();
        let panels = Panels::new(commands, String::new());
        let caller = ipc::Caller::test();
        let show = |html: String| {
            let (panels, caller) = (&panels, &caller);
            async move {
                // Stops before anything opens: that position doesn't exist.
                let request = json!({"html": html, "position": "moon"});
                panels.show(&request, caller).await.unwrap_err().to_string()
            }
        };
        assert!(
            show("<p>a b</p>".repeat(100_000))
                .await
                .contains("too large")
        );
        assert!(show("QUJD".repeat(450_000)).await.contains("position"));
    }

    #[tokio::test]
    async fn the_helper_may_save_before_it_ends() {
        let file = std::env::temp_dir().join(format!("reca-saved-{}", std::process::id()));
        let mut child = Command::new("sh")
            .args(["-c", "cat; sleep 0.2; echo saved > \"$0\""])
            .arg(&file)
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let (commands, _received) = mpsc::unbounded_channel();
        let panels = Panels::new(commands, String::new());
        panels.inner.lock().await.process = Some(Process { child, stdin });
        panels.stop().await;
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "saved\n");
        std::fs::remove_file(file).unwrap();
        // Nothing left to end.
        panels.stop().await;
    }

    #[test]
    fn fitting_keeps_the_anchored_edge() {
        let old = |y, h| Rect {
            x: 100,
            y,
            w: 400,
            h,
        };
        assert_eq!(fitted("top_right", old(50, 300), (300, 120)), (200, 50));
        assert_eq!(fitted("bottom_left", old(700, 300), (400, 120)), (100, 880));
        assert_eq!(fitted("center", old(400, 300), (300, 120)), (150, 490));
        assert_eq!(fitted("cursor", old(400, 120), (300, 300)), (100, 400));
        assert_eq!(fitted("10,20", old(20, 300), (400, 120)), (100, 20));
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
        let place = |anchor: &str, others: &[Rect]| {
            compute_place(anchor, (400, 300), monitor, reserved, None, others)
        };
        let at = |y, h| Rect {
            x: 1496,
            y,
            w: 400,
            h,
        };
        assert_eq!(place("top_right", &[at(64, 200)]), (1496, 64 + 212));
        assert_eq!(place("bottom_right", &[at(856, 200)]), (1496, 856 - 312));
        // The first of two closed: a panel that fits takes its spot, one that
        // doesn't goes below the second.
        assert_eq!(place("top_right", &[at(400, 300)]), (1496, 64));
        assert_eq!(place("top_right", &[at(276, 300)]), (1496, 588));
        assert_eq!(
            place("top_right", &[at(276, 100), at(64, 200)]),
            (1496, 388)
        );
        // No room left in the column: beside it.
        assert_eq!(
            place("top_right", &[at(64, 500), at(576, 300)]),
            (1496 - 412, 64)
        );
        assert_eq!(
            place("bottom_right", &[at(500, 556), at(200, 288)]),
            (1496 - 412, 756)
        );
        let left = |x, y, h| Rect { x, y, w: 300, h };
        assert_eq!(place("bottom_left", &[left(24, 100, 956)]), (24 + 312, 756));
        // Beside a narrow one that is in the way further down.
        let narrow = Rect {
            x: 1696,
            y: 576,
            w: 200,
            h: 480,
        };
        assert_eq!(
            place("top_right", &[at(64, 500), narrow]),
            (1696 - 412, 576)
        );
        // Nowhere left at all.
        let full = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        assert_eq!(place("top_right", &[full]), (1496, 756));
        assert_eq!(place("top", &[full]), (760, 756));
        // One the user moved away is in nobody's way.
        let moved = Rect {
            x: 30,
            ..at(64, 200)
        };
        assert_eq!(place("top_right", &[moved]), (1496, 64));
        assert_eq!(place("center", &[at(64, 200)]), (760, 390));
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

    #[test]
    fn only_panels_in_view_take_up_room() {
        let client = |address: &str, workspace: i64, pinned: bool| {
            json!({"address": address, "at": [workspace, 5], "size": [40, 30],
                "workspace": {"id": workspace}, "pinned": pinned})
        };
        let clients = [
            client("0x1", 1, false),
            client("0x2", 1, false),
            client("0x3", 2, false),
            client("0x4", 3, true),
            client("0x5", 1, false),
        ];
        let seen = in_view("0x1", &["0x2", "0x3", "0x4", "0x9"], &clients);
        let places: Vec<i64> = seen.iter().map(|rect| rect.x).collect();
        assert_eq!(places, [1, 3]);
        assert_eq!((seen[0].y, seen[0].w, seen[0].h), (5, 40, 30));
    }
}
