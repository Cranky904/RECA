//! Codex app-server transport. Authentication is owned by the installed CLI;
//! credentials and raw protocol frames must never enter RECA logs or storage.
use crate::{
    app::ReasoningMode,
    provider::{Completion, ProviderEvent, ToolCall},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::VecDeque, path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines},
    process::{Child, Command},
    sync::mpsc::UnboundedSender,
};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct QuotaUsage {
    pub five_hour: Option<f64>,
    pub weekly: Option<f64>,
}
impl QuotaUsage {
    pub fn add(&mut self, other: Self) {
        for (a, b) in [
            (&mut self.five_hour, other.five_hour),
            (&mut self.weekly, other.weekly),
        ] {
            if let Some(b) = b {
                *a = Some(a.unwrap_or(0.0) + b);
            }
        }
    }
    pub fn label(self) -> String {
        fn pct(v: Option<f64>) -> String {
            v.map(|v| format!("~{v:.1}%")).unwrap_or_else(|| "—".into())
        }
        format!("5h {} · w {}", pct(self.five_hour), pct(self.weekly))
    }
}
#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub used: f64,
    pub reset: Option<i64>,
}
#[derive(Debug, Clone, Default)]
pub struct Limits {
    pub five_hour: Option<Window>,
    pub weekly: Option<Window>,
}
impl Limits {
    pub fn parse(value: &Value) -> Self {
        let bucket = value
            .pointer("/rateLimitsByLimitId/codex")
            .or_else(|| value.get("rateLimits"))
            .unwrap_or(value);
        let mut limits = Self::default();
        for key in ["primary", "secondary"] {
            let w = &bucket[key];
            let Some(used) = w["usedPercent"]
                .as_f64()
                .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
            else {
                continue;
            };
            let window = Some(Window {
                used,
                reset: w["resetsAt"].as_i64(),
            });
            match w["windowDurationMins"].as_u64() {
                Some(300) => limits.five_hour = window,
                Some(10080) => limits.weekly = window,
                _ => {}
            }
        }
        limits
    }
    pub fn delta(&self, before: &Self) -> QuotaUsage {
        fn diff(a: Option<Window>, b: Option<Window>) -> Option<f64> {
            let (a, b) = (a?, b?);
            (a.reset.is_some() && a.reset == b.reset && a.used >= b.used).then_some(a.used - b.used)
        }
        QuotaUsage {
            five_hour: diff(self.five_hour, before.five_hour),
            weekly: diff(self.weekly, before.weekly),
        }
    }
    pub fn label(&self) -> String {
        fn pct(w: Option<Window>) -> String {
            w.map(|w| format!("{:.0}%", w.used))
                .unwrap_or_else(|| "—".into())
        }
        format!("5h {} · w {}", pct(self.five_hour), pct(self.weekly))
    }
    pub fn resets(&self) -> String {
        fn reset(w: Option<Window>) -> String {
            w.and_then(|w| w.reset)
                .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
                .map(|d| {
                    d.with_timezone(&chrono::Local)
                        .format("%a %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| "unavailable".into())
        }
        format!(
            "Resets: 5h {} · w {}",
            reset(self.five_hour),
            reset(self.weekly)
        )
    }
}
#[derive(Debug)]
pub struct AccountStatus {
    pub signed_in: bool,
    pub label: String,
    pub limits: Limits,
}

fn turn_error(error: &Value) -> String {
    match error["codexErrorInfo"].as_str().unwrap_or("") {
        "unauthorized" => "Codex authentication expired or was revoked. Sign in again in Settings → Provider.",
        "usageLimitExceeded" | "rateLimitExceeded" => "Codex account limit reached. Check the 5h and weekly reset times in Settings → Provider.",
        "contextWindowExceeded" => "Codex context is full. Enable context compaction with a Summarizer model, or start a new conversation.",
        "badRequest" => "Codex rejected this request. Check the selected model, reasoning level, and attachments.",
        _ => "Codex turn failed. Check account access and model availability, then retry.",
    }.into()
}

fn logout_signal() -> &'static tokio::sync::watch::Sender<u64> {
    static SIGNAL: std::sync::OnceLock<tokio::sync::watch::Sender<u64>> =
        std::sync::OnceLock::new();
    SIGNAL.get_or_init(|| tokio::sync::watch::channel(0).0)
}

/// Raw JSON-RPC failures stay structured until the caller renders diagnostics.
#[derive(Debug)]
pub(crate) enum RpcCallError {
    Transport(String),
    Remote { method: String, error: Value },
}
impl std::fmt::Display for RpcCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(message) => f.write_str(message),
            Self::Remote { method, error } => {
                let error = diagnostic_value(error);
                write!(
                    f,
                    "Codex {method} failed (JSON-RPC code {}): {}",
                    error["code"],
                    error["message"].as_str().unwrap_or("missing error message")
                )?;
                if let Some(data) = error.get("data") {
                    write!(f, "; data: {data}")?;
                }
                Ok(())
            }
        }
    }
}
impl std::error::Error for RpcCallError {}
impl RpcCallError {
    fn legacy_message(self) -> String {
        match self {
            Self::Transport(message) => message,
            Self::Remote { method, .. } => format!(
                "Codex {method} failed. Check your account login and update Codex CLI if needed."
            ),
        }
    }
}
impl From<String> for RpcCallError {
    fn from(message: String) -> Self {
        Self::Transport(message)
    }
}
impl From<&str> for RpcCallError {
    fn from(message: &str) -> Self {
        Self::Transport(message.to_owned())
    }
}

/// Preserve useful error data, but never print credential-bearing fields.
fn diagnostic_value(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| {
                    let normalized = key.to_ascii_lowercase().replace(['_', '-'], "");
                    let secret = matches!(
                        normalized.as_str(),
                        "token" | "accesstoken" | "refreshtoken" | "idtoken" | "authtoken"
                    ) || [
                        "password",
                        "secret",
                        "authorization",
                        "cookie",
                        "apikey",
                        "credential",
                    ]
                    .iter()
                    .any(|word| normalized.contains(word));
                    (
                        key.clone(),
                        if secret {
                            json!("[redacted]")
                        } else {
                            diagnostic_value(value)
                        },
                    )
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(diagnostic_value).collect()),
        Value::String(text) => {
            let mut text = text.clone();
            // Common bearer/API credentials can occur inside prose too.
            for prefix in ["Bearer ", "bearer ", "sk-", "eyJ"] {
                let mut offset = 0;
                while let Some(index) = text[offset..].find(prefix) {
                    let start = offset + index;
                    let end = text[start..]
                        .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';'))
                        .map(|n| start + n)
                        .unwrap_or(text.len());
                    // Include the space separating Bearer from its token.
                    let end = if prefix.ends_with(' ') {
                        let token_start = start + prefix.len();
                        text[token_start..]
                            .find(|c: char| {
                                c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';')
                            })
                            .map(|n| token_start + n)
                            .unwrap_or(text.len())
                    } else {
                        end
                    };
                    text.replace_range(start..end, "[redacted]");
                    offset = start + "[redacted]".len();
                }
            }
            Value::String(
                text.chars()
                    .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
                    .take(8192)
                    .collect(),
            )
        }
        _ => value.clone(),
    }
}

pub(crate) struct Rpc {
    child: Option<Child>,
    process_group: Option<u32>,
    input: Box<dyn AsyncWrite + Unpin + Send>,
    lines: Lines<BufReader<Box<dyn AsyncRead + Unpin + Send>>>,
    queued: VecDeque<Value>,
    next_id: u64,
}
impl Rpc {
    async fn start() -> Result<Self, String> {
        let mut command = Command::new("codex");
        command.args([
            "app-server",
            "--listen",
            "stdio://",
            "-c",
            "features.shell_tool=false",
            "-c",
            "features.apply_patch_freeform=false",
            "-c",
            "features.multi_agent=false",
            "-c",
            "web_search=\"disabled\"",
            "-c",
            "features.unified_exec=false",
            "-c",
            "features.apps=false",
            "-c",
            "features.hooks=false",
            "-c",
            "features.js_repl=false",
            "-c",
            "features.skills=false",
            "-c",
            "features.shell_snapshot=false",
            "-c",
            "tools.view_image=false",
            "-c",
            "features.image_generation=false",
            "-c",
            "features.plugins=false",
            "-c",
            "mcp_servers={}",
            "-c",
            "approval_policy=\"on-request\"",
        ]);
        Self::spawn(command).await
    }
    pub(crate) async fn spawn(command: Command) -> Result<Self, String> {
        Self::spawn_detailed(command)
            .await
            .map_err(RpcCallError::legacy_message)
    }
    pub(crate) async fn spawn_detailed(mut command: Command) -> Result<Self, RpcCallError> {
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| {
                "Codex CLI is unavailable. Install codex and make it available on PATH.".to_owned()
            })?;
        let input = child.stdin.take().ok_or("Codex stdin unavailable")?;
        let output = child.stdout.take().ok_or("Codex stdout unavailable")?;
        Self::connect_detailed(Some(child), Box::new(input), Box::new(output)).await
    }
    #[cfg(test)]
    async fn connect(
        child: Option<Child>,
        input: Box<dyn AsyncWrite + Unpin + Send>,
        output: Box<dyn AsyncRead + Unpin + Send>,
    ) -> Result<Self, String> {
        Self::connect_detailed(child, input, output)
            .await
            .map_err(RpcCallError::legacy_message)
    }
    async fn connect_detailed(
        child: Option<Child>,
        input: Box<dyn AsyncWrite + Unpin + Send>,
        output: Box<dyn AsyncRead + Unpin + Send>,
    ) -> Result<Self, RpcCallError> {
        let lines = BufReader::new(output).lines();
        let mut rpc = Self {
            process_group: child.as_ref().and_then(Child::id),
            child,
            input,
            lines,
            queued: VecDeque::new(),
            next_id: 0,
        };
        rpc.call_detailed("initialize",json!({"clientInfo":{"name":"reca","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await?;
        rpc.write(json!({"method":"initialized"})).await?;
        Ok(rpc)
    }
    pub(crate) async fn write(&mut self, value: Value) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(&value).map_err(|_| "Could not encode Codex request")?;
        bytes.push(b'\n');
        self.input
            .write_all(&bytes)
            .await
            .map_err(|_| "Codex connection closed".to_owned())
    }
    async fn read(&mut self) -> Result<Value, String> {
        let line = tokio::time::timeout(Duration::from_secs(180), self.lines.next_line())
            .await
            .map_err(|_| "Codex stopped responding; retry or sign in again")?
            .map_err(|_| "Codex connection failed")?
            .ok_or("Codex app-server exited unexpectedly")?;
        serde_json::from_str(&line)
            .map_err(|_| "Invalid Codex protocol response; update Codex CLI".into())
    }
    pub(crate) async fn next(&mut self) -> Result<Value, String> {
        if let Some(v) = self.queued.pop_front() {
            Ok(v)
        } else {
            self.read().await
        }
    }
    pub(crate) async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        // The original chat UI keeps its existing deliberately generic errors.
        self.call_detailed(method, params)
            .await
            .map_err(RpcCallError::legacy_message)
    }
    pub(crate) async fn call_detailed(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcCallError> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(json!({"id":id,"method":method,"params":params}))
            .await?;
        loop {
            let value = self.read().await?;
            if value["id"] == id && value.get("method").is_none() {
                if let Some(error) = value.get("error") {
                    return Err(RpcCallError::Remote {
                        method: method.to_owned(),
                        error: error.clone(),
                    });
                }
                return Ok(value["result"].clone());
            }
            if value.get("id").is_some() && value.get("method").is_some() {
                self.deny(&value).await?;
            } else {
                self.queued.push_back(value);
            }
        }
    }
    async fn deny(&mut self, value: &Value) -> Result<(), String> {
        self.write(json!({"id":value["id"],"error":{"code":-32601,"message":"Use RECA tools and permissions"}})).await
    }
    async fn account(&mut self) -> Result<AccountStatus, String> {
        let value = self
            .call("account/read", json!({"refreshToken":true}))
            .await?;
        let signed_in = value.pointer("/account/type").and_then(Value::as_str) == Some("chatgpt");
        let limits = if signed_in {
            self.limits().await.unwrap_or_default()
        } else {
            Limits::default()
        };
        Ok(AccountStatus {
            signed_in,
            label: if signed_in {
                "ChatGPT connected".into()
            } else {
                "Sign in with ChatGPT (Settings → Provider)".into()
            },
            limits,
        })
    }
    async fn limits(&mut self) -> Result<Limits, String> {
        tokio::time::timeout(
            Duration::from_secs(10),
            self.call("account/rateLimits/read", json!({})),
        )
        .await
        .map_err(|_| "Codex limits unavailable".to_owned())?
        .map(|v| Limits::parse(&v))
    }
}
impl Drop for Rpc {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(id) = self.process_group {
            unsafe {
                libc::kill(-(id as i32), libc::SIGKILL);
            }
        }
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
    }
}

pub fn refresh(tx: UnboundedSender<ProviderEvent>, epoch: u64) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let result = async { Rpc::start().await?.account().await }.await;
        let _ = tx.send(ProviderEvent::CodexStatus(epoch, result));
    })
}
pub fn login(tx: UnboundedSender<ProviderEvent>, epoch: u64) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let result = async {
            let mut rpc = Rpc::start().await?;
            let result = rpc
                .call("account/login/start", json!({"type":"chatgpt"}))
                .await?;
            let url = result["authUrl"]
                .as_str()
                .ok_or("Codex did not return a login URL")?;
            let parsed = reqwest::Url::parse(url).map_err(|_| "Invalid Codex login URL")?;
            if parsed.scheme() != "https" || parsed.host_str() != Some("auth.openai.com") {
                return Err(
                    "Codex returned an unexpected login host; update the CLI and retry.".into(),
                );
            }
            open_login_browser(url);
            // The authorization URL is displayed only in the transient provider panel.
            let _ = tx.send(ProviderEvent::CodexLogin(epoch, url.to_owned()));
            loop {
                let value = rpc.next().await?;
                if value["method"] == "account/login/completed" {
                    if value["params"]["success"] != true {
                        return Err("Codex login failed or expired. Try signing in again.".into());
                    }
                    return rpc.account().await;
                }
            }
        }
        .await;
        let _ = tx.send(ProviderEvent::CodexStatus(epoch, result));
    })
}
pub fn logout(tx: UnboundedSender<ProviderEvent>, epoch: u64) -> tokio::task::JoinHandle<()> {
    logout_signal().send_modify(|generation| *generation += 1);
    tokio::spawn(async move {
        let result = async {
            let mut rpc = Rpc::start().await?;
            rpc.call("account/logout", json!({})).await?;
            Ok(AccountStatus {
                signed_in: false,
                label: "Signed out of Codex (including CLI)".into(),
                limits: Limits::default(),
            })
        }
        .await;
        let _ = tx.send(ProviderEvent::CodexStatus(epoch, result));
    })
}

fn open_login_browser(url: &str) {
    let url = url.to_owned();
    tokio::spawn(async move {
        #[cfg(target_os = "macos")]
        let mut command = Command::new("open");
        #[cfg(target_os = "windows")]
        let mut command = {
            let mut c = Command::new("rundll32.exe");
            c.arg("url.dll,FileProtocolHandler");
            c
        };
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let mut command = Command::new("xdg-open");
        let _ = command
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    });
}

pub fn fetch_models(tx: UnboundedSender<ProviderEvent>) {
    tokio::spawn(async move {
        let result = async {
            let mut rpc = Rpc::start().await?;
            let account = rpc.account().await?;
            if !account.signed_in {
                return Err(account.label);
            }
            let _ = tx.send(ProviderEvent::CodexLimits(account.limits));
            let mut data = Vec::new();
            let mut cursor = Value::Null;
            loop {
                let value = rpc
                    .call("model/list", json!({"cursor":cursor,"includeHidden":false}))
                    .await?;
                data.extend(
                    value["data"]
                        .as_array()
                        .ok_or("Invalid Codex model list")?
                        .iter()
                        .cloned(),
                );
                let next = value["nextCursor"].clone();
                if !next.is_null() && next == cursor {
                    return Err("Codex model pagination did not advance".into());
                }
                cursor = next;
                if cursor.is_null() {
                    break;
                }
            }
            Ok(data)
        }
        .await;
        match result {
            Ok(data) => {
                let _ = tx.send(model_event(&data));
            }
            Err(e) => {
                let _ = tx.send(ProviderEvent::ModelError(e));
            }
        }
    });
}
fn model_event(data: &[Value]) -> ProviderEvent {
    let mut mandatory = std::collections::HashSet::new();
    let (mut models, mut reasoning, mut modes, mut vision, mut tool_models, mut contexts) = (
        Vec::new(),
        std::collections::HashSet::new(),
        std::collections::HashMap::new(),
        std::collections::HashSet::new(),
        std::collections::HashSet::new(),
        std::collections::HashMap::new(),
    );
    for m in data {
        let Some(name) = m["model"].as_str() else {
            continue;
        };
        if m["hidden"] == true {
            continue;
        }
        let id = format!("codex/{name}");
        let supported: Vec<_> = m["supportedReasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| match e["reasoningEffort"].as_str()? {
                "none" => Some(ReasoningMode::Off),
                "minimal" => Some(ReasoningMode::Minimal),
                "low" => Some(ReasoningMode::Low),
                "medium" => Some(ReasoningMode::Medium),
                "high" => Some(ReasoningMode::High),
                "xhigh" => Some(ReasoningMode::XHigh),
                "max" => Some(ReasoningMode::Max),
                _ => None,
            })
            .collect();
        if !supported.is_empty() {
            if !supported.contains(&ReasoningMode::Off) {
                mandatory.insert(id.clone());
            }
            reasoning.insert(id.clone());
            modes.insert(id.clone(), supported);
        }
        if m["inputModalities"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "image"))
        {
            vision.insert(id.clone());
        }
        if let Some(n) = m["contextWindow"].as_u64() {
            contexts.insert(id.clone(), n as usize);
        }
        tool_models.insert(id.clone());
        models.push(id);
    }
    ProviderEvent::Models(
        crate::provider::Provider::Codex,
        models,
        reasoning,
        modes,
        mandatory,
        vision,
        tool_models,
        contexts,
        Default::default(),
    )
}

pub struct Session {
    rpc: Rpc,
    pending: Option<(Value, String)>,
    before: Limits,
    finished: bool,
    logout: tokio::sync::watch::Receiver<u64>,
}
pub async fn auxiliary(
    model: &str,
    system: &str,
    user: &str,
) -> Result<(String, crate::app::Usage), String> {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let messages = vec![
        json!({"role":"system","content":system}),
        json!({"role":"user","content":user}),
    ];
    let workspace = std::env::temp_dir();
    let mut session = Session::start(
        model,
        &messages,
        &workspace,
        json!([]),
        ReasoningMode::Default,
        &tx,
    )
    .await?;
    let result = session.completion(&messages, &tx).await?;
    if !result.tool_calls.is_empty() {
        return Err("Unexpected tool call from auxiliary Codex model".into());
    }
    Ok((result.content, result.usage))
}
impl Session {
    pub async fn start(
        model: &str,
        messages: &[Value],
        workspace: &Path,
        definitions: Value,
        effort: ReasoningMode,
        tx: &UnboundedSender<ProviderEvent>,
    ) -> Result<Self, String> {
        Self::start_with_rpc(
            Rpc::start().await?,
            model,
            messages,
            workspace,
            definitions,
            effort,
            tx,
        )
        .await
    }
    async fn start_with_rpc(
        mut rpc: Rpc,
        model: &str,
        messages: &[Value],
        workspace: &Path,
        definitions: Value,
        effort: ReasoningMode,
        tx: &UnboundedSender<ProviderEvent>,
    ) -> Result<Self, String> {
        let logout = logout_signal().subscribe();
        let account = rpc.account().await?;
        if !account.signed_in {
            return Err(account.label);
        }
        let _ = tx.send(ProviderEvent::CodexLimits(account.limits.clone()));
        let instructions = messages
            .iter()
            .filter(|m| m["role"] == "system")
            .filter_map(|m| m["content"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let dynamic: Vec<_> = definitions.as_array().into_iter().flatten().map(|d| json!({"name":d["function"]["name"],"description":d["function"]["description"],"inputSchema":d["function"]["parameters"]})).collect();
        let loaded = rpc
            .call("config/read", json!({"includeLayers":false}))
            .await?;
        let mut config = json!({"features.shell_tool":false,"features.apply_patch_freeform":false,"features.multi_agent":false,"web_search":"disabled","mcp_servers":{}});
        // Explicitly disable inherited servers: merging an empty TOML table does
        // not necessarily remove entries from a user's CLI configuration.
        if let Some(servers) = loaded
            .pointer("/config/mcp_servers")
            .and_then(Value::as_object)
        {
            for name in servers.keys() {
                config["mcp_servers"][name] = json!({"enabled":false});
            }
        }
        let value = rpc.call("thread/start",json!({"model":model.trim_start_matches("codex/"),"modelProvider":"openai","cwd":workspace,"ephemeral":true,"approvalPolicy":"on-request","sandbox":"read-only","baseInstructions":instructions,"developerInstructions":"Use only the provided RECA dynamic tools. RECA owns tool execution and permissions.","dynamicTools":dynamic,"config":config})).await?;
        let thread = value
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or("Codex did not create a thread")?;
        let (history, input) = history_input(messages)?;
        if !history.is_empty() {
            rpc.call(
                "thread/inject_items",
                json!({"threadId":thread,"items":history}),
            )
            .await?;
        }
        let mut params = json!({"threadId":thread,"input":input,"summary":"auto"});
        if effort != ReasoningMode::Default {
            params["effort"] = json!(if effort == ReasoningMode::Off {
                "none".into()
            } else {
                effort.label().to_lowercase()
            });
        }
        rpc.call("turn/start", params).await?;
        Ok(Self {
            rpc,
            pending: None,
            before: account.limits,
            finished: false,
            logout,
        })
    }
    pub async fn completion(
        &mut self,
        messages: &[Value],
        tx: &UnboundedSender<ProviderEvent>,
    ) -> Result<Completion, String> {
        if self.logout.has_changed().unwrap_or(true) {
            return Err("Codex signed out".into());
        }
        if self.finished {
            return Err("Codex returned no final answer. Retry the message.".into());
        }
        if let Some((id, call_id)) = self.pending.take() {
            let output = messages
                .iter()
                .rev()
                .find(|m| m["role"] == "tool" && m["tool_call_id"] == call_id)
                .ok_or("Missing RECA tool result")?;
            let (content_items, success) = dynamic_tool_result(messages, &call_id, output);
            self.rpc
                .write(json!({"id":id,"result":{"contentItems":content_items,"success":success}}))
                .await?;
        }
        let mut result = Completion::default();
        loop {
            let value = tokio::select! {
                _ = self.logout.changed() => return Err("Codex signed out".into()),
                value = self.rpc.next() => value?,
            };
            let p = &value["params"];
            match value["method"].as_str().unwrap_or("") {
                "item/agentMessage/delta" => {
                    if let Some(text) = p["delta"].as_str() {
                        result.content.push_str(text);
                        let _ = tx.send(ProviderEvent::Delta(text.into()));
                    }
                }
                "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                    if let Some(text) = p["delta"].as_str() {
                        result.reasoning.push_str(text);
                        let _ = tx.send(ProviderEvent::Reasoning(text.into()));
                    }
                }
                "item/tool/call" => {
                    let call_id = p["callId"]
                        .as_str()
                        .ok_or("Codex tool call has no ID")?
                        .to_owned();
                    self.pending = Some((value["id"].clone(), call_id.clone()));
                    result.tool_calls.push(ToolCall {
                        id: call_id,
                        name: p["tool"]
                            .as_str()
                            .ok_or("Codex tool call has no name")?
                            .into(),
                        arguments: p["arguments"].to_string(),
                    });
                    return Ok(result);
                }
                "account/rateLimits/updated" => {
                    let _ = tx.send(ProviderEvent::CodexLimits(Limits::parse(p)));
                }
                "thread/tokenUsage/updated" => {
                    let u = &p["tokenUsage"]["last"];
                    result.usage.prompt_tokens = u["inputTokens"].as_u64().unwrap_or(0);
                    result.usage.completion_tokens = u["outputTokens"].as_u64().unwrap_or(0);
                    result.usage.total_tokens = u["totalTokens"].as_u64().unwrap_or(0);
                }
                "turn/completed" => {
                    self.finished = true;
                    match p["turn"]["status"].as_str() {
                        Some("completed") => {}
                        Some("interrupted") => return Err("Codex response cancelled".into()),
                        _ => return Err(turn_error(&p["turn"]["error"])),
                    }
                    let after = self.rpc.limits().await.unwrap_or_default();
                    result.usage.codex = Some(after.delta(&self.before));
                    let _ = tx.send(ProviderEvent::CodexLimits(after));
                    return Ok(result);
                }
                "error" if p["willRetry"] != true => return Err(turn_error(&p["error"])),
                "error" => {
                    let _ = tx.send(ProviderEvent::RateLimit(
                        "Codex is retrying the request…".into(),
                    ));
                }
                _ if value.get("id").is_some() && value.get("method").is_some() => {
                    self.rpc.deny(&value).await?
                }
                _ => {}
            }
        }
    }
}

fn dynamic_tool_result(messages: &[Value], call_id: &str, output: &Value) -> (Vec<Value>, bool) {
    let text = output["content"].as_str().unwrap_or("");
    let success = serde_json::from_str::<Value>(text)
        .map(|value| value.get("error").is_none())
        .unwrap_or(true);
    let mut content_items = vec![json!({"type":"inputText","text":text})];
    for message in messages.iter().filter(|message| {
        message[crate::provider::TOOL_IMAGE_CALL_ID_FIELD].as_str() == Some(call_id)
    }) {
        for part in message["content"].as_array().into_iter().flatten() {
            if part["type"].as_str() != Some("image_url") {
                continue;
            }
            if let Some(image_url) = part.pointer("/image_url/url").and_then(Value::as_str) {
                content_items.push(json!({"type":"inputImage","imageUrl":image_url}));
            }
        }
    }
    (content_items, success)
}

// Preserve roles and tool-call identity when switching providers or reopening a
// stored RECA conversation. Only the last user message starts the new turn.
fn history_input(messages: &[Value]) -> Result<(Vec<Value>, Vec<Value>), String> {
    let last = messages
        .iter()
        .rposition(|m| m["role"] == "user")
        .ok_or("No user message in Codex context")?;
    let mut history = Vec::new();
    for m in &messages[..last] {
        match m["role"].as_str() {
            Some("user" | "assistant") => {
                let assistant = m["role"] == "assistant";
                let content = response_content(&m["content"],assistant)?;
                if !content.is_empty() { history.push(json!({"type":"message","role":m["role"],"content":content})); }
                for call in m["tool_calls"].as_array().into_iter().flatten() {
                    history.push(json!({"type":"function_call","call_id":call["id"],"name":call["function"]["name"],"arguments":call["function"]["arguments"]}));
                }
            }
            Some("tool") => history.push(json!({"type":"function_call_output","call_id":m["tool_call_id"],"output":m["content"]})),
            _ => {}
        }
    }
    let input = response_content(&messages[last]["content"], false)?
        .into_iter()
        .map(|v| {
            if v["type"] == "input_image" {
                json!({"type":"image","url":v["image_url"]})
            } else {
                json!({"type":"text","text":v["text"]})
            }
        })
        .collect();
    Ok((history, input))
}
fn response_content(content: &Value, assistant: bool) -> Result<Vec<Value>, String> {
    let kind = if assistant {
        "output_text"
    } else {
        "input_text"
    };
    if let Some(text) = content.as_str() {
        return Ok(vec![json!({"type":kind,"text":text})]);
    }
    let mut result = Vec::new();
    for p in content.as_array().into_iter().flatten() {
        match p["type"].as_str() {
            Some("text") => result.push(json!({"type":kind,"text":p["text"]})),
            Some("image_url") if !assistant => result.push(json!({"type":"input_image","image_url":p["image_url"]["url"]})),
            _ => return Err("This attachment type is not supported by Codex. Select a compatible provider/model.".into())
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    async fn mock_rpc() -> Rpc {
        let (client, server) = tokio::io::duplex(65536);
        tokio::spawn(async move {
            let (read, mut write) = tokio::io::split(server);
            let mut lines = BufReader::new(read).lines();
            let mut signed_in = false;
            let mut finished = false;
            while let Some(line) = lines.next_line().await.unwrap() {
                let request: Value = serde_json::from_str(&line).unwrap();
                let method = request["method"].as_str().unwrap_or("");
                let p = &request["params"];
                let mut notifications = Vec::new();
                let result = match method {
                    "initialized" => continue,
                    "initialize" => json!({}),
                    "config/read" => {
                        json!({"config":{"mcp_servers":{"inherited":{"enabled":true}}}})
                    }
                    "account/read" => {
                        assert_eq!(p["refreshToken"], true);
                        json!({"account":if signed_in { json!({"type":"chatgpt"}) } else { Value::Null }})
                    }
                    "account/login/start" => {
                        assert_eq!(p["type"], "chatgpt");
                        signed_in = true;
                        json!({"authUrl":"https://example.invalid/login"})
                    }
                    "account/logout" => {
                        signed_in = false;
                        json!({})
                    }
                    "account/rateLimits/read" => {
                        json!({"rateLimits":{"primary":{"usedPercent":if finished {12} else {10},"windowDurationMins":300,"resetsAt":2000000000},"secondary":{"usedPercent":if finished {21} else {20},"windowDurationMins":10080,"resetsAt":2000600000}}})
                    }
                    "model/list" => {
                        json!({"data":[{"model":"fixture-model","inputModalities":["text","image"],"supportedReasoningEfforts":[{"reasoningEffort":"high"}]}]})
                    }
                    "diagnostic/failure" => {
                        let error = json!({"id":request["id"],"error":{"code":-32603,"message":"filesystem helper failed","data":{"path":"/tmp/nix-shell-example","access_token":"retained-in-raw-error","details":"Bearer private-token","tokenLimit":128}}});
                        write
                            .write_all(format!("{error}\n").as_bytes())
                            .await
                            .unwrap();
                        continue;
                    }
                    "thread/start" => {
                        assert_eq!(p["config"]["mcp_servers"]["inherited"]["enabled"], false);
                        assert_eq!(p["sandbox"], "read-only");
                        assert_eq!(p["approvalPolicy"], "on-request");
                        assert_eq!(p["dynamicTools"][0]["name"], "get_time");
                        json!({"thread":{"id":"thread"}})
                    }
                    "thread/inject_items" => {
                        assert_eq!(p["items"][0]["role"], "assistant");
                        json!({})
                    }
                    "turn/start" => {
                        assert_eq!(p["input"][0]["text"], "What time is it?");
                        notifications.extend([
                            json!({"method":"item/reasoning/summaryTextDelta","params":{"delta":"Checking the clock."}}),
                            json!({"method":"item/agentMessage/delta","params":{"delta":"Let me check. "}}),
                            json!({"method":"item/tool/call","id":"tool-request","params":{"callId":"call","tool":"get_time","arguments":{}}})
                        ]);
                        json!({"turn":{"id":"turn"}})
                    }
                    "" if request["id"] == "tool-request" => {
                        assert_eq!(request["result"]["contentItems"][0]["text"], "12:00");
                        finished = true;
                        notifications.extend([
                            json!({"method":"item/agentMessage/delta","params":{"delta":"It is noon."}}),
                            json!({"method":"thread/tokenUsage/updated","params":{"tokenUsage":{"last":{"inputTokens":10,"outputTokens":5,"totalTokens":15}}}}),
                            json!({"method":"turn/completed","params":{"turn":{"status":"completed"}}})
                        ]);
                        Value::Null
                    }
                    _ => {
                        let error = json!({"id":request["id"],"error":{"message":"secret-token-must-not-escape"}});
                        write
                            .write_all(format!("{error}\n").as_bytes())
                            .await
                            .unwrap();
                        continue;
                    }
                };
                if !result.is_null() {
                    write
                        .write_all(
                            format!("{}\n", json!({"id":request["id"],"result":result})).as_bytes(),
                        )
                        .await
                        .unwrap();
                }
                for value in notifications {
                    write
                        .write_all(format!("{value}\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
        });
        let (read, write) = tokio::io::split(client);
        Rpc::connect(None, Box::new(write), Box::new(read))
            .await
            .unwrap()
    }
    #[test]
    fn quota_windows_are_identified_by_duration_and_resets_must_match() {
        let before = Limits::parse(
            &json!({"rateLimits":{"secondary":{"usedPercent":7,"windowDurationMins":300,"resetsAt":100},"primary":{"usedPercent":20,"windowDurationMins":10080,"resetsAt":200}}}),
        );
        let after = Limits::parse(
            &json!({"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":9,"windowDurationMins":300,"resetsAt":100},"secondary":{"usedPercent":21,"windowDurationMins":10080,"resetsAt":200}}}}),
        );
        assert_eq!(after.delta(&before).five_hour, Some(2.0));
        assert_eq!(after.delta(&before).weekly, Some(1.0));
        let reset = Limits::parse(
            &json!({"primary":{"usedPercent":1,"windowDurationMins":300,"resetsAt":300}}),
        );
        assert_eq!(reset.delta(&before).five_hour, None);
        assert!(
            Limits::parse(&json!({"primary":{"usedPercent":25,"windowDurationMins":15}}))
                .five_hour
                .is_none()
        );
        assert_eq!(Limits::default().label(), "5h — · w —");
    }
    #[tokio::test]
    async fn detailed_rpc_error_retains_raw_fields_and_redacts_only_at_display() {
        let mut rpc = mock_rpc().await;
        let error = rpc
            .call_detailed("diagnostic/failure", json!({}))
            .await
            .unwrap_err();
        match &error {
            RpcCallError::Remote { method, error } => {
                assert_eq!(method, "diagnostic/failure");
                assert_eq!(error["code"], -32603);
                assert_eq!(error["message"], "filesystem helper failed");
                assert_eq!(error["data"]["access_token"], "retained-in-raw-error");
            }
            _ => panic!("JSON-RPC error lost its structured fields"),
        }
        let diagnostic = error.to_string();
        assert!(diagnostic.contains("JSON-RPC code -32603"));
        assert!(diagnostic.contains("/tmp/nix-shell-example"));
        assert!(diagnostic.contains("\"tokenLimit\":128"));
        assert!(!diagnostic.contains("retained-in-raw-error"));
        assert!(!diagnostic.contains("private-token"));
        assert!(diagnostic.contains("[redacted]"));
    }
    #[test]
    fn switching_preserves_roles_images_and_tool_identity() {
        let messages = vec![
            json!({"role":"system","content":"instructions"}),
            json!({"role":"user","content":"old question"}),
            json!({"role":"assistant","content":null,"tool_calls":[{"id":"call","function":{"name":"get_time","arguments":"{}"}}]}),
            json!({"role":"tool","tool_call_id":"call","content":"noon"}),
            json!({"role":"assistant","content":"noon"}),
            json!({"role":"user","content":[{"type":"text","text":"describe"},{"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}]}),
        ];
        let (history, input) = history_input(&messages).unwrap();
        assert_eq!(history[0]["role"], "user");
        assert_eq!(history[1]["type"], "function_call");
        assert_eq!(history[2]["call_id"], "call");
        assert_eq!(history[3]["role"], "assistant");
        assert_eq!(input[1]["type"], "image");
        assert!(response_content(&json!([{"type":"input_audio"}]), false).is_err());
    }
    #[test]
    fn dynamic_tool_results_forward_images_and_error_status() {
        let mut image_message = json!({
            "role":"user",
            "content":[
                {"type":"text","text":"image from tool"},
                {"type":"image_url","image_url":{"url":"data:image/webp;base64,AAAA"}}
            ]
        });
        image_message[crate::provider::TOOL_IMAGE_CALL_ID_FIELD] = json!("call-image");
        let messages = vec![image_message];
        let (items, success) = dynamic_tool_result(
            &messages,
            "call-image",
            &json!({"content":"{\"path\":\"image.webp\"}"}),
        );
        assert!(success);
        assert_eq!(items[0]["type"], "inputText");
        assert_eq!(items[1]["type"], "inputImage");
        assert_eq!(items[1]["imageUrl"], "data:image/webp;base64,AAAA");

        let (_, success) = dynamic_tool_result(
            &messages,
            "call-image",
            &json!({"content":"{\"error\":\"Image file not found\"}"}),
        );
        assert!(!success);
    }
    #[tokio::test]
    async fn protocol_auth_models_stream_reasoning_tools_limits_logout() {
        let mut rpc = mock_rpc().await;
        assert!(!rpc.account().await.unwrap().signed_in);
        rpc.call("account/login/start", json!({"type":"chatgpt"}))
            .await
            .unwrap();
        assert!(rpc.account().await.unwrap().signed_in);
        let models = rpc.call("model/list", json!({})).await.unwrap();
        if let ProviderEvent::Models(_, ids, _, modes, _, vision, _, _, _) =
            model_event(models["data"].as_array().unwrap())
        {
            assert_eq!(ids, ["codex/fixture-model"]);
            assert_eq!(modes["codex/fixture-model"], [ReasoningMode::High]);
            assert!(vision.contains("codex/fixture-model"));
        } else {
            panic!("model event missing");
        }
        let messages = vec![
            json!({"role":"assistant","content":"Earlier context"}),
            json!({"role":"user","content":"What time is it?"}),
        ];
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut session = Session::start_with_rpc(rpc,"codex/fixture-model",&messages,Path::new("/tmp"),json!([{"function":{"name":"get_time","description":"clock","parameters":{"type":"object"}}}]),ReasoningMode::High,&tx).await.unwrap();
        let first = session.completion(&messages, &tx).await.unwrap();
        assert_eq!(first.content, "Let me check. ");
        assert_eq!(first.reasoning, "Checking the clock.");
        assert_eq!(first.tool_calls[0].name, "get_time");
        let mut continued = messages;
        continued.push(json!({"role":"tool","tool_call_id":"call","content":"12:00"}));
        let done = session.completion(&continued, &tx).await.unwrap();
        assert_eq!(done.content, "It is noon.");
        assert_eq!(done.usage.total_tokens, 15);
        assert_eq!(done.usage.codex.unwrap().five_hour, Some(2.0));
        assert_eq!(done.usage.codex.unwrap().weekly, Some(1.0));
        let mut reasoning_seen = false;
        while let Ok(event) = rx.try_recv() {
            if matches!(event, ProviderEvent::Reasoning(_)) {
                reasoning_seen = true;
            }
        }
        assert!(reasoning_seen);
        let error = session.rpc.call("invalid", json!({})).await.unwrap_err();
        assert!(!error.contains("secret-token"));
        session.rpc.call("account/logout", json!({})).await.unwrap();
        assert!(!session.rpc.account().await.unwrap().signed_in);
    }
    #[tokio::test]
    #[ignore = "requires installed Codex CLI and existing ChatGPT login; no generation or logout"]
    async fn live_cli_account_and_models() {
        let mut rpc = Rpc::start().await.unwrap();
        let account = rpc.account().await.unwrap();
        assert!(account.signed_in, "No existing ChatGPT login available");
        let models = rpc
            .call("model/list", json!({"includeHidden":false}))
            .await
            .unwrap();
        assert!(!models["data"].as_array().unwrap().is_empty());
        let pid = rpc.child.as_ref().and_then(Child::id).unwrap();
        drop(rpc);
        #[cfg(target_os = "linux")]
        {
            let path = format!("/proc/{pid}");
            for _ in 0..100 {
                if !Path::new(&path).exists() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                !Path::new(&path).exists(),
                "Codex process survived cancellation"
            );
        }
    }

    #[tokio::test]
    #[ignore = "uses existing ChatGPT login and two small live Codex turns"]
    async fn live_cli_stream_tools_and_continuation() {
        let mut rpc = Rpc::start().await.unwrap();
        assert!(rpc.account().await.unwrap().signed_in);
        let catalog = rpc
            .call("model/list", json!({"includeHidden":false}))
            .await
            .unwrap();
        let models = catalog["data"].as_array().unwrap();
        let selected = models
            .iter()
            .find(|m| m["model"].as_str().is_some_and(|s| s.contains("mini")))
            .unwrap_or(&models[0]);
        let model = format!("codex/{}", selected["model"].as_str().unwrap());
        drop(rpc);
        let mut messages = vec![
            json!({"role":"user","content":"Call get_time exactly once, then reply with the local hour and the marker RECA_SMOKE. Keep the answer to one sentence."}),
        ];
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = crate::provider::stream_chat(
            String::new(),
            model.clone(),
            true,
            "You are a helpful assistant.".into(),
            messages,
            std::env::temp_dir(),
            3,
            crate::app::MemoryAccess::None,
            crate::app::FilesystemAccess::None,
            false,
            false,
            crate::app::ComputerAccess::None,
            false,
            vec![],
            String::new(),
            0,
            crate::app::RecallConfig {
                context_compaction: false,
                ..Default::default()
            },
            Default::default(),
            None,
            uuid::Uuid::new_v4().to_string(),
            None,
            None,
            String::new(),
            None,
            String::new(),
            ReasoningMode::Default,
            crate::app::Language::English,
            false,
            false,
            tx,
        );
        let mut streamed = false;
        messages = loop {
            match tokio::time::timeout(Duration::from_secs(180), rx.recv())
                .await
                .unwrap()
                .expect("provider ended without Done")
            {
                ProviderEvent::Delta(text) => streamed |= !text.is_empty(),
                ProviderEvent::Done(_, messages, _) => break messages,
                ProviderEvent::Error(error) => panic!("{error}"),
                _ => {}
            }
        };
        task.await.unwrap();
        assert!(streamed);
        assert!(messages.iter().any(|m| m["role"] == "tool"));
        messages.push(json!({"role":"user","content":"What marker did I ask you to include? Reply only with the marker. Do not call tools."}));
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut session = Session::start(
            &model,
            &messages,
            &std::env::temp_dir(),
            json!([]),
            ReasoningMode::Default,
            &tx,
        )
        .await
        .unwrap();
        let answer = session.completion(&messages, &tx).await.unwrap();
        assert!(answer.content.contains("RECA_SMOKE"));
    }
}
