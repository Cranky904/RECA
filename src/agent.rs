//! The agent is Claude Code itself, driven headlessly through its stream-json
//! protocol and authenticated with the user's own Claude login. One
//! long-lived `claude` process holds the conversation; RECA restarts it with
//! `--resume` when settings change or a task is cancelled, and starts a fresh
//! conversation after long idle periods so old context isn't re-sent forever.

use crate::{
    approval,
    config::{self, Agent as AgentConfig},
    usage,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::{mpsc, oneshot},
};

const PERSONA: &str = include_str!("persona.md");
const TOOLS: &str = "Bash,Read,Write,Edit,Glob,Grep,WebSearch,WebFetch,Agent";

/// What Claude Code says when it can't go on with a conversation.
pub const NO_CONVERSATION: &str = "No conversation found";

/// How long Claude Code may take to read a message, also while it starts.
const PATIENCE: Duration = Duration::from_secs(15);

/// After this many tries to reach Claude, which take a few seconds, the user
/// should know. Claude Code goes on for minutes.
const QUIET_RETRIES: u64 = 3;

/// How often to look whether the conversation has been idle for too long.
const IDLE_CHECK: Duration = Duration::from_secs(30);

/// How long Claude Code may take to drop what it's doing. It usually takes a
/// few hundredths of a second.
const LETTING_GO: Duration = Duration::from_secs(1);

/// Where a request came from, and so where its reply goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Spoken, `reca ask`, a panel or a trigger: answered in the popup.
    Desktop,
    /// A Discord DM from this user (an admin).
    Discord(u64),
}

/// The origin of the request the agent is working on (`Desktop` when idle),
/// shared with the services that act on its behalf.
pub type Current = Arc<Mutex<Origin>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Whether any request is being worked on, and whether one of them came
    /// from this computer (only those show in the popup).
    Busy {
        any: bool,
        here: bool,
    },
    /// The agent's final words for the latest request; `None` when it chose
    /// to stay silent.
    Reply(Origin, Option<String>),
    /// What the reply to a request from this computer says so far. `None`
    /// takes that back: the agent goes on working.
    Words(Option<String>),
    Error(Origin, String),
    /// A request was dropped before it finished.
    Cancelled(Origin),
    /// Claude has read this request and is on it.
    Underway(String),
    /// Claude can't be reached, for this reason. It isn't given up yet.
    Unreachable(String),
    /// Claude Code ended in the middle of a task, and with it whatever it was
    /// still doing on this computer.
    Stopped,
    /// Something the user should know that doesn't end their request.
    Notice(String),
    /// The icon for the tool the agent is using right now (see
    /// `tool_icon`); `None` while it thinks or when it's done.
    Activity(Option<&'static str>),
}

enum Request {
    Send(Origin, String),
    /// Requests from one place, or all of them.
    Cancel(Option<Origin>),
    Reload(AgentConfig),
    /// Shut Claude Code down and say when that's done.
    Stop(oneshot::Sender<()>),
}

#[derive(Clone)]
pub struct Agent {
    commands: mpsc::UnboundedSender<Request>,
}

impl Agent {
    pub fn spawn(
        config: AgentConfig,
        events: mpsc::UnboundedSender<Event>,
        current: Current,
    ) -> Result<Self> {
        let home = prepare_home()?;
        let (commands, receiver) = mpsc::unbounded_channel();
        let manager = Manager {
            config,
            home,
            events,
            state: State::load(),
            child: None,
            resumed: false,
            unused: false,
            generation: 0,
            pending: Vec::new(),
            tracks_messages: false,
            origin: Origin::Desktop,
            current,
            queue: VecDeque::new(),
            reply: None,
            outdated: false,
            last_spawn_failure: None,
            fast_notice_shown: false,
            tools: Vec::new(),
            activity: None,
            words: String::new(),
            said: None,
            own_turn: false,
            failed: HashSet::new(),
            given: None,
            interrupted: None,
            unreachable: false,
            tasks: HashMap::new(),
            finished_for: None,
        };
        tokio::spawn(manager.run(receiver));
        Ok(Self { commands })
    }

    pub fn send(&self, origin: Origin, text: String) {
        let _ = self.commands.send(Request::Send(origin, text));
    }

    /// Stops the requests from one place, or everything.
    pub fn cancel(&self, origin: Option<Origin>) {
        let _ = self.commands.send(Request::Cancel(origin));
    }

    pub fn reload(&self, config: AgentConfig) {
        let _ = self.commands.send(Request::Reload(config));
    }

    /// Ends Claude Code before RECA exits. Merely killed, it would leave the
    /// commands it runs in the background behind.
    pub async fn stop(&self) {
        let (stopped, done) = oneshot::channel();
        if self.commands.send(Request::Stop(stopped)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(5), done).await;
        }
    }
}

/// The agent's working directory: its personal memory lives here, apart from
/// any other Claude Code project.
fn prepare_home() -> Result<PathBuf> {
    let home = config::data_dir()?.join("home");
    let memory = home.join("memory");
    std::fs::create_dir_all(&memory).with_context(|| format!("creating {}", memory.display()))?;
    let claude_md = home.join("CLAUDE.md");
    if !claude_md.exists() {
        config::write_atomic(
            &claude_md,
            b"# RECA\n\nThis is RECA's home. Personal memory index:\n\n@memory/MEMORY.md\n",
        )?;
    }
    let index = memory.join("MEMORY.md");
    if !index.exists() {
        config::write_atomic(
            &index,
            b"# Memory\n\nOne line per note: - [Title](file.md): what it is about.\n",
        )?;
    }
    Ok(home)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    session_id: Option<String>,
    last_activity: u64,
    /// Where it's kept. Nowhere in tests, which must not touch the real one.
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl State {
    fn load() -> Self {
        let path = config::data_dir().ok().map(|dir| dir.join("state.json"));
        let state: Self = path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { path, ..state }
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        match serde_json::to_vec_pretty(self) {
            Ok(bytes) => {
                if let Err(error) = config::write_atomic(path, &bytes) {
                    eprintln!("reca: could not save agent state: {error:#}");
                }
            }
            Err(error) => eprintln!("reca: could not save agent state: {error}"),
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// A UUID for a message, by which Claude Code reports what became of it. It
/// ends up in the saved conversation, so it's unique across restarts too.
fn message_id() -> String {
    static COUNT: AtomicU16 = AtomicU16::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0);
    format!(
        "{:08x}-{:04x}-4{:03x}-8000-{:08x}{:04x}",
        nanos >> 32,
        (nanos >> 16) & 0xffff,
        (nanos >> 4) & 0xfff,
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed),
    )
}

struct Running {
    child: Child,
    stdin: ChildStdin,
    /// It knows that RECA wants to be asked whether to go on after tools.
    greeted: bool,
}

impl Running {
    async fn tell(&mut self, message: &Value) -> Result<()> {
        if !std::mem::replace(&mut self.greeted, true) {
            let hooks = json!({"PostToolBatch": [{"hookCallbackIds": [AFTER_TOOLS]}]});
            let greeting = control(json!({"subtype": "initialize", "hooks": hooks}));
            write_line(&mut self.stdin, &greeting).await?;
        }
        write_line(&mut self.stdin, message).await
    }
}

/// The hook by which Claude Code asks RECA whether to go on after tools.
const AFTER_TOOLS: &str = "after_tools";

/// Why the turn ended. Claude reads it in the next one, and there it comes
/// after what the user says: it mustn't sound as if that were done already.
const FINISHED: &str = "that ended the previous turn, once the user had its reply. The user's \
    message above this note is a new request: carry it out now.";

/// Something for Claude Code itself instead of the model.
fn control(request: Value) -> Value {
    json!({"type": "control_request", "request_id": message_id(), "request": request})
}

enum Output {
    Line(u64, Value),
    Exited(u64, String),
}

/// A message Claude Code hasn't answered yet.
struct Pending {
    id: String,
    /// The message itself, in case it has to be sent again.
    message: Value,
    /// Whether a turn has taken it up, so that turn's result answers it.
    started: bool,
    /// It was sent again after Claude Code died before getting to it.
    resent: bool,
    /// Claude has said or done something since it was taken up.
    underway: bool,
}

struct Manager {
    config: AgentConfig,
    home: PathBuf,
    events: mpsc::UnboundedSender<Event>,
    state: State,
    child: Option<Running>,
    /// The running Claude Code was asked to go on with an old conversation.
    resumed: bool,
    /// The running Claude Code holds a new conversation with nothing in it
    /// yet, so it never needs replacing for being idle.
    unused: bool,
    generation: u64,
    /// Messages sent and not answered yet, oldest first. Claude Code folds
    /// messages that arrive during a turn into it, so one result can answer
    /// several of them.
    pending: Vec<Pending>,
    /// Whether the running Claude Code reports which messages a turn took up
    /// (`command_lifecycle`); older versions don't.
    tracks_messages: bool,
    /// Where the pending requests came from.
    origin: Origin,
    current: Current,
    /// Requests from elsewhere, waiting so replies don't get mixed up.
    queue: VecDeque<(Origin, String)>,
    /// What the turns since RECA was last idle had to say.
    reply: Option<String>,
    /// Claude Code has to start again for the current settings to apply.
    outdated: bool,
    last_spawn_failure: Option<std::time::Instant>,
    /// Whether the user was told why fast mode couldn't turn on, so it isn't
    /// repeated on every restart.
    fast_notice_shown: bool,
    /// Tools that started and haven't returned yet (subagents' included),
    /// oldest first, with their icons.
    tools: Vec<(String, Option<&'static str>)>,
    activity: Option<&'static str>,
    /// The text Claude is writing right now.
    words: String,
    /// What of it the user sees already.
    said: Option<String>,
    /// Tools of this turn that didn't work.
    failed: HashSet<String>,
    /// The final message Claude gave along with its last tool.
    given: Option<String>,
    /// Claude Code was told to drop a cancelled request, and has until then
    /// to say that it did. Nothing else reaches it before that.
    interrupted: Option<Instant>,
    /// A turn is running that nobody asked for: Claude Code goes on by itself
    /// when something it left running in the background is done.
    own_turn: bool,
    /// The user knows that Claude can't be reached right now.
    unreachable: bool,
    /// Who asked for what runs in the background, by Claude Code's task IDs.
    tasks: HashMap<String, Origin>,
    /// Who asked for the task that finished last, and so for the turn that
    /// follows it.
    finished_for: Option<Origin>,
}

impl Manager {
    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Request>) {
        let (output_tx, mut output) = mpsc::unbounded_channel::<Output>();
        // Start Claude Code ahead of time so the first request doesn't wait for it.
        if let Err(error) = self.ensure_running(&output_tx) {
            eprintln!("reca: {error:#}");
        }
        let mut idle_check = tokio::time::interval(IDLE_CHECK);
        idle_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let patience = self.interrupted.unwrap_or_else(Instant::now);
            tokio::select! {
                command = commands.recv() => {
                    let Some(command) = command else { break };
                    match command {
                        Request::Send(origin, text) => self.send(origin, text, &output_tx).await,
                        Request::Cancel(origin) => self.cancel(origin, &output_tx).await,
                        Request::Reload(config) => self.reload(config, &output_tx).await,
                        Request::Stop(stopped) => {
                            self.stop().await;
                            let _ = stopped.send(());
                            return;
                        }
                    }
                }
                Some(line) = output.recv() => self.output(line, &output_tx).await,
                _ = tokio::time::sleep_until(patience), if self.interrupted.is_some() => {
                    eprintln!("reca: Claude Code doesn't let go; starting it again");
                    self.restart(&output_tx).await;
                }
                _ = idle_check.tick() => {
                    self.renew_if_idle(&output_tx).await;
                    self.update(&output_tx).await;
                }
            }
            while self.is_free()
                && let Some((origin, text)) = self.queue.pop_front()
            {
                self.deliver(origin, text, &output_tx).await;
            }
        }
        self.stop().await;
    }

    fn is_working(&self) -> bool {
        self.own_turn || !self.pending.is_empty()
    }

    /// Whether Claude Code can take a request from anywhere.
    fn is_free(&self) -> bool {
        !self.is_working() && self.interrupted.is_none()
    }

    fn idle_expired(&self) -> bool {
        let limit = self.config.new_session_after_idle_minutes;
        limit > 0
            && self.state.session_id.is_some()
            && now().saturating_sub(self.state.last_activity) > limit.saturating_mul(60)
    }

    /// Whether the next request should start a new conversation instead of
    /// joining the current one.
    fn needs_new_conversation(&self) -> bool {
        !(self.unused && self.child.is_some()) && self.idle_expired()
    }

    /// Replaces a conversation that has been idle for too long right away,
    /// so the next request finds Claude Code started instead of waiting.
    async fn renew_if_idle(&mut self, output: &mpsc::UnboundedSender<Output>) {
        if !self.is_free() || !self.needs_new_conversation() {
            return;
        }
        if self.has_background_work() {
            return;
        }
        self.stop().await;
        self.state.session_id = None;
        if let Err(error) = self.ensure_running(output) {
            eprintln!("reca: {error:#}");
        }
    }

    /// Starts Claude Code again if it runs with outdated settings and has
    /// nothing to do.
    async fn update(&mut self, output: &mpsc::UnboundedSender<Output>) {
        if !self.outdated || !self.is_free() || self.has_background_work() {
            return;
        }
        self.stop().await;
        // Also when that fails: the next request says why.
        self.outdated = false;
        if let Err(error) = self.ensure_running(output) {
            eprintln!("reca: {error:#}");
        }
    }

    /// Whether stopping Claude Code would end something it still runs in the
    /// background (a server, a long download, a subagent). That is left alone
    /// until the next request.
    fn has_background_work(&self) -> bool {
        let pid = self.child.as_ref().and_then(|running| running.child.id());
        !self.tasks.is_empty() || pid.is_some_and(runs_something)
    }

    /// Follow-ups from the same place join the running task; a request from
    /// elsewhere waits for its turn.
    async fn send(&mut self, origin: Origin, text: String, output: &mpsc::UnboundedSender<Output>) {
        let elsewhere = self.is_working() && origin != self.origin;
        if elsewhere || self.interrupted.is_some() {
            self.queue.push_back((origin, text));
            self.report_busy();
        } else {
            self.deliver(origin, text, output).await;
        }
    }

    fn report_busy(&self) {
        let working = self.is_working();
        let here = (working && self.origin == Origin::Desktop)
            || self.queue.iter().any(|(from, _)| *from == Origin::Desktop);
        let any = working || !self.queue.is_empty();
        let _ = self.events.send(Event::Busy { any, here });
    }

    fn set_origin(&mut self, origin: Origin) {
        self.origin = origin;
        if let Ok(mut current) = self.current.lock() {
            *current = origin;
        }
    }

    async fn deliver(
        &mut self,
        origin: Origin,
        text: String,
        output: &mpsc::UnboundedSender<Output>,
    ) {
        self.set_origin(origin);
        if !self.is_working() {
            if self.needs_new_conversation() {
                // Starting over keeps old context from being re-sent on every turn.
                self.stop().await;
                self.state.session_id = None;
            } else if self.outdated {
                self.stop().await;
            }
        }
        let id = message_id();
        let message = json!({
            "type": "user",
            "uuid": id,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]},
        });
        let mut again = false;
        loop {
            if let Err(error) = self.ensure_running(output) {
                let _ = self.events.send(Event::Error(origin, format!("{error:#}")));
                // The daemon marks itself busy as soon as it sends a request;
                // without this the spark would spin forever over the error.
                if self.pending.is_empty() {
                    self.finished();
                }
                return;
            }
            let written = match self.child.as_mut() {
                Some(running) => running.tell(&message).await,
                None => Err(anyhow::anyhow!("Claude Code is not running")),
            };
            let Err(error) = written else { break };
            // Earlier requests went down with the process (its exit is
            // ignored once stopped).
            self.stop().await;
            self.clear_tools();
            self.went_down("", output).await;
            // It had died unnoticed, and a new one can take this.
            if error.is::<std::io::Error>() && !std::mem::replace(&mut again, true) {
                self.set_origin(origin);
                continue;
            }
            let _ = self.events.send(Event::Error(
                origin,
                format!("Could not reach Claude Code: {error:#}"),
            ));
            if self.pending.is_empty() {
                self.finished();
            }
            return;
        }
        if self.pending.is_empty() {
            self.reply = None;
        }
        self.unused = false;
        self.pending.push(Pending {
            id,
            message,
            started: false,
            resent: false,
            underway: false,
        });
        self.report_busy();
        self.state.last_activity = now();
        self.state.save();
    }

    async fn cancel(&mut self, only: Option<Origin>, output: &mpsc::UnboundedSender<Output>) {
        let matches = |origin: Origin| only.is_none_or(|only| only == origin);
        let mut dropped: Vec<Origin> = Vec::new();
        self.queue.retain(|(origin, _)| {
            if matches(*origin) {
                dropped.push(*origin);
            }
            !matches(*origin)
        });
        let stop = self.is_working() && matches(self.origin);
        if stop {
            dropped.push(self.origin);
        }
        while let Some(origin) = dropped.pop() {
            dropped.retain(|other| *other != origin);
            let _ = self.events.send(Event::Cancelled(origin));
        }
        if !stop {
            self.report_busy();
            return;
        }
        // Nothing comes of it any more, so say that before Claude Code has
        // shut down, which takes it half a second or more.
        let interrupt = self.can_interrupt();
        self.pending.clear();
        self.own_turn = false;
        self.reply = None;
        self.clear_tools();
        self.report_busy();
        if interrupt && let Some(running) = &mut self.child {
            let request = control(json!({"subtype": "interrupt"}));
            if running.tell(&request).await.is_ok() {
                self.interrupted = Some(Instant::now() + LETTING_GO);
                let _ = self.events.send(Event::Stopped);
                self.set_origin(Origin::Desktop);
                return;
            }
        }
        self.stop().await;
        let _ = self.events.send(Event::Stopped);
        self.set_origin(Origin::Desktop);
        if let Err(error) = self.ensure_running(output) {
            eprintln!("reca: {error:#}");
        }
    }

    /// Whether telling Claude Code to drop its turn leaves nothing behind, so
    /// it needn't start again, which takes it over a second: Claude is only
    /// thinking or writing. Tools (and whatever they started) end reliably
    /// with Claude Code, and more messages would get turns of their own.
    fn can_interrupt(&self) -> bool {
        !self.own_turn
            && matches!(self.pending.as_slice(), [only] if only.started)
            && self.tools.is_empty()
            && !self.has_background_work()
    }

    async fn restart(&mut self, output: &mpsc::UnboundedSender<Output>) {
        self.stop().await;
        if let Err(error) = self.ensure_running(output) {
            eprintln!("reca: {error:#}");
        }
    }

    /// While Claude Code drops a cancelled turn, nothing it says matters
    /// except that it's done.
    async fn let_go(&mut self, value: &Value, output: &mpsc::UnboundedSender<Output>) {
        let tool = content(value)
            .iter()
            .any(|block| block["type"] == "tool_use");
        if value["type"] == "result" {
            self.interrupted = None;
            self.update(output).await;
        } else if value["type"] == "assistant" && tool {
            // A tool began just before.
            self.restart(output).await;
        }
    }

    async fn reload(&mut self, config: AgentConfig, output: &mpsc::UnboundedSender<Output>) {
        if config == self.config {
            return;
        }
        let restart = config.model != self.config.model
            || config.effort != self.config.effort
            || config.fast_mode != self.config.fast_mode
            || config.permission_mode != self.config.permission_mode
            || config.ask_before_risky != self.config.ask_before_risky
            || config.claude_path != self.config.claude_path;
        if config.fast_mode && !self.config.fast_mode {
            self.fast_notice_shown = false;
        }
        self.config = config;
        if !restart {
            return;
        }
        eprintln!("reca: agent model is now {}", self.config.model);
        self.outdated = true;
        self.update(output).await;
    }

    /// Claude Code reports in its init message whether fast mode is on. When
    /// it was asked for but refused (no extra usage, unsupported model, …),
    /// say why once instead of silently running at standard speed.
    fn check_fast_mode(&mut self, init: &Value) {
        if !self.config.fast_mode || init["fast_mode_state"] == "on" {
            return;
        }
        let reason = match init["fast_mode_disabled_reason"].as_str() {
            Some("extra_usage_disabled") => "extra usage is off for your Claude account".to_owned(),
            Some(reason) => reason.replace('_', " "),
            None => match init["fast_mode_state"].as_str() {
                Some(state) => format!("Claude Code reports it as {state}"),
                None => "this Claude Code version doesn't report it".to_owned(),
            },
        };
        eprintln!("reca: fast mode is not active: {reason}");
        if !self.fast_notice_shown {
            self.fast_notice_shown = true;
            let _ = self
                .events
                .send(Event::Notice(format!("Fast mode is off: {reason}.")));
        }
    }

    async fn output(&mut self, output: Output, sender: &mpsc::UnboundedSender<Output>) {
        match output {
            Output::Line(generation, value) if generation == self.generation => {
                self.handle(value, sender).await
            }
            Output::Exited(generation, detail) if generation == self.generation => {
                self.child = None;
                self.interrupted = None;
                if self.resumed && detail.contains(NO_CONVERSATION) {
                    return self.start_over(sender).await;
                }
                self.clear_tools();
                self.went_down(&detail, sender).await;
            }
            _ => {} // From a process we already replaced.
        }
    }

    /// The conversation to go on with is gone (Claude Code cleans up old
    /// ones). Every start would fail the same way, so begin a new one, with
    /// the messages that were waiting.
    async fn start_over(&mut self, output: &mpsc::UnboundedSender<Output>) {
        eprintln!("reca: the last conversation no longer exists; starting a new one");
        self.state.session_id = None;
        self.state.save();
        self.resend(output).await;
    }

    /// Claude Code died. What it was working on is lost, but messages it
    /// hadn't got to yet can go to a new one.
    async fn went_down(&mut self, detail: &str, output: &mpsc::UnboundedSender<Output>) {
        self.tasks.clear();
        self.finished_for = None;
        let own_turn = std::mem::take(&mut self.own_turn);
        if self.pending.is_empty() && !own_turn {
            return;
        }
        let known = self.tracks_messages;
        let (again, lost): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|sent| known && !sent.started && !sent.resent);
        self.pending = again;
        if lost.is_empty() && !own_turn {
            eprintln!("reca: Claude Code stopped; starting it again ({detail})");
        } else {
            let message = if detail.is_empty() {
                "Claude Code stopped unexpectedly".into()
            } else {
                format!("Claude Code stopped: {detail}")
            };
            let _ = self.events.send(Event::Stopped);
            let _ = self.events.send(Event::Error(self.origin, message));
        }
        if self.pending.is_empty() {
            self.finished();
            return;
        }
        for sent in &mut self.pending {
            sent.resent = true;
        }
        self.resend(output).await;
    }

    /// Gives the messages that are waiting to a new Claude Code.
    async fn resend(&mut self, output: &mpsc::UnboundedSender<Output>) {
        let mut result = self.ensure_running(output);
        for sent in &mut self.pending {
            sent.started = false;
            if let (Ok(()), Some(running)) = (&result, self.child.as_mut()) {
                result = running.tell(&sent.message).await;
                self.unused = false;
            }
        }
        if let Err(error) = result {
            eprintln!("reca: {error:#}");
            if !self.pending.is_empty() {
                self.pending.clear();
                let message = format!("{error:#}");
                let _ = self.events.send(Event::Error(self.origin, message));
                self.finished();
            }
        }
    }

    /// Nothing is pending any more, though not because all went well. What
    /// earlier turns had to say still counts.
    fn finished(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = self.events.send(Event::Reply(self.origin, Some(reply)));
        }
        self.set_origin(Origin::Desktop);
        self.report_busy();
    }

    async fn handle(&mut self, value: Value, output: &mpsc::UnboundedSender<Output>) {
        if value["type"] == "control_request" {
            return self.answer(&value).await;
        }
        if self.interrupted.is_some() {
            return self.let_go(&value, output).await;
        }
        match value["type"].as_str() {
            Some("system") if value["subtype"] == "init" => {
                if let Some(id) = value["session_id"].as_str()
                    && self.state.session_id.as_deref() != Some(id)
                {
                    self.state.session_id = Some(id.to_owned());
                    self.state.save();
                }
                self.check_fast_mode(&value);
                if self.finished_for.is_some() {
                    self.goes_on_by_itself();
                }
            }
            Some("system") if value["subtype"] == "api_retry" => {
                if value["attempt"].as_u64() > Some(QUIET_RETRIES)
                    && self.origin == Origin::Desktop
                    && !std::mem::replace(&mut self.unreachable, true)
                {
                    let reason = match value["error_status"].as_u64() {
                        None => "Is the internet down?".into(),
                        Some(529) => "Too many people are using it.".into(),
                        Some(status) => format!("It answers with error {status}."),
                    };
                    let _ = self.events.send(Event::Unreachable(reason));
                }
            }
            Some("system") if value["subtype"] == "background_tasks_changed" => {
                if let Some(running) = value["tasks"].as_array() {
                    self.tasks
                        .retain(|id, _| running.iter().any(|task| task["task_id"] == **id));
                }
            }
            Some("system") => {
                let Some(task) = value["task_id"].as_str() else {
                    return;
                };
                match value["subtype"].as_str() {
                    Some("task_started") => {
                        self.tasks.insert(task.to_owned(), self.origin);
                    }
                    Some("task_notification") => {
                        self.finished_for = self.tasks.remove(task).or(self.finished_for);
                    }
                    _ => {}
                }
            }
            Some("command_lifecycle") => {
                self.tracks_messages = true;
                if value["state"] != "queued"
                    && let Some(id) = value["command_uuid"].as_str()
                    && let Some(message) = self.pending.iter_mut().find(|sent| sent.id == id)
                {
                    message.started = true;
                }
            }
            Some("rate_limit_event") => usage::save(&value["rate_limit_info"]),
            Some("stream_event") => self.stream(&value),
            Some("assistant") => {
                // Subagents may go on in the background after a turn.
                self.unreachable = false;
                if value["parent_tool_use_id"].is_null() {
                    self.goes_on_by_itself();
                    self.report_underway();
                }
                for block in content(&value) {
                    if block["type"] == "tool_use"
                        && let Some(id) = block["id"].as_str()
                    {
                        let icon = tool_icon(block["name"].as_str().unwrap_or_default());
                        self.tools.push((id.to_owned(), icon));
                    }
                }
                self.update_activity();
            }
            Some("user") => {
                for block in content(&value) {
                    if block["type"] == "tool_result"
                        && let Some(id) = block["tool_use_id"].as_str()
                    {
                        self.tools.retain(|(started, _)| started != id);
                        if block["is_error"] == true {
                            self.failed.insert(id.to_owned());
                        }
                    }
                }
                self.update_activity();
            }
            // It exits right after; see `start_over`.
            Some("result")
                if self.resumed && value["errors"].to_string().contains(NO_CONVERSATION) => {}
            Some("result") => {
                self.own_turn = false;
                self.settle_answered();
                self.words.clear();
                self.failed.clear();
                let said = self.said.take();
                let given = self.given.take();
                let text = value["result"].as_str().unwrap_or_default();
                if value["is_error"].as_bool() == Some(true) {
                    let message = if text.trim().is_empty() {
                        match value["errors"][0].as_str() {
                            Some(reason) => reason.trim().to_owned(),
                            None => value["subtype"]
                                .as_str()
                                .unwrap_or("error")
                                .replace('_', " "),
                        }
                    } else {
                        text.trim().to_owned()
                    };
                    let _ = self.events.send(Event::Error(self.origin, message));
                } else if let Some(reply) = {
                    let text = given.as_deref().unwrap_or(text);
                    match self.origin {
                        Origin::Desktop => clean_reply(text),
                        Origin::Discord(_) => spoken_reply(text).map(str::to_owned),
                    }
                } {
                    self.reply = Some(match self.reply.take() {
                        Some(earlier) if earlier != reply => format!("{earlier}\n\n{reply}"),
                        _ => reply,
                    });
                }
                if std::env::var_os("RECA_DEBUG").is_some() {
                    eprintln!(
                        "reca: turn finished ({} turns, ${:.4})",
                        value["num_turns"],
                        value["total_cost_usd"].as_f64().unwrap_or(0.0)
                    );
                }
                if self.pending.is_empty() {
                    self.clear_tools();
                    let _ = self
                        .events
                        .send(Event::Reply(self.origin, self.reply.take()));
                    self.set_origin(Origin::Desktop);
                    self.report_busy();
                    self.state.last_activity = now();
                    self.state.save();
                    self.update(output).await;
                } else if said.is_some() {
                    // It comes with the answer to the rest.
                    let _ = self.events.send(Event::Words(None));
                }
            }
            _ => {}
        }
    }

    /// Claude Code asks something and waits for the answer.
    async fn answer(&mut self, value: &Value) {
        let request = &value["request"];
        let mut answer = json!({});
        if request["callback_id"] == AFTER_TOOLS
            && self.interrupted.is_none()
            && let Some(reply) = final_words(&request["input"], &self.failed)
        {
            self.given = Some(reply.to_owned());
            answer = json!({"continue": false, "stopReason": FINISHED});
        }
        let response = json!({"type": "control_response", "response": {
            "subtype": "success",
            "request_id": value["request_id"],
            "response": answer,
        }});
        if let Some(running) = &mut self.child
            && let Err(error) = running.tell(&response).await
        {
            eprintln!("reca: could not answer Claude Code: {error:#}");
        }
    }

    /// Shows the reply while Claude is still writing it.
    fn stream(&mut self, value: &Value) {
        let shows = self.origin == Origin::Desktop && self.is_working();
        if !shows || !value["parent_tool_use_id"].is_null() {
            return;
        }
        let event = &value["event"];
        match event["type"].as_str() {
            Some("content_block_start") => {
                self.words.clear();
                // It wasn't the reply after all, only something said between.
                if event["content_block"]["type"] == "tool_use" && self.said.take().is_some() {
                    let _ = self.events.send(Event::Words(None));
                }
            }
            Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                self.words
                    .push_str(event["delta"]["text"].as_str().unwrap_or_default());
                let Some(words) = so_far(&self.words) else {
                    return;
                };
                let words = match &self.reply {
                    Some(earlier) => format!("{earlier}\n\n{words}"),
                    None => words,
                };
                if self.said.as_ref() != Some(&words) {
                    self.said = Some(words.clone());
                    let _ = self.events.send(Event::Words(Some(words)));
                }
            }
            _ => {}
        }
    }

    /// A turn began. If nobody is waiting for one, it's Claude Code's own,
    /// but as much RECA's work as any other: it shows, and can be cancelled.
    fn goes_on_by_itself(&mut self) {
        if self.is_working() {
            return;
        }
        self.own_turn = true;
        self.reply = None;
        let origin = self.finished_for.take().unwrap_or(Origin::Desktop);
        self.set_origin(origin);
        self.report_busy();
    }

    fn report_underway(&mut self) {
        for sent in &mut self.pending {
            if !sent.underway && (sent.started || !self.tracks_messages) {
                sent.underway = true;
                let text = sent.message["message"]["content"][0]["text"].as_str();
                let text = text.unwrap_or_default().to_owned();
                let _ = self.events.send(Event::Underway(text));
            }
        }
    }

    /// A turn ended: every message it took up is answered, however many that
    /// is. Messages that came too late for it get a turn of their own.
    fn settle_answered(&mut self) {
        if self.tracks_messages {
            self.pending.retain(|message| !message.started);
        } else if !self.pending.is_empty() {
            self.pending.remove(0);
        }
    }

    /// Tells the popup which tool is running, when that changes.
    fn update_activity(&mut self) {
        let current = match self.origin {
            Origin::Desktop => self.tools.iter().rev().find_map(|(_, icon)| *icon),
            Origin::Discord(_) => None,
        };
        if current != self.activity {
            self.activity = current;
            let _ = self.events.send(Event::Activity(current));
        }
    }

    fn clear_tools(&mut self) {
        self.tools.clear();
        self.failed.clear();
        self.given = None;
        self.words.clear();
        self.said = None;
        self.update_activity();
    }

    fn ensure_running(&mut self, output: &mpsc::UnboundedSender<Output>) -> Result<()> {
        if self.child.is_some() {
            return Ok(());
        }
        if let Some(failed) = self.last_spawn_failure
            && failed.elapsed() < Duration::from_secs(2)
        {
            anyhow::bail!("Claude Code failed to start a moment ago");
        }
        let exe = config::executable()?;
        let mcp = json!({
            "mcpServers": {"reca": {"command": exe, "args": ["mcp"]}}
        });
        let user_home = dirs::home_dir().context("no home directory")?;
        let resume = if self.idle_expired() {
            None
        } else {
            self.state.session_id.clone()
        };

        let mut command = Command::new(&self.config.claude_path);
        command
            .args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
            ])
            .args(["--verbose", "--include-partial-messages"])
            .args(["--model", &config::model_id(&self.config.model)])
            .args(["--permission-mode", &self.config.permission_mode])
            .args(["--setting-sources", "project"])
            .arg("--strict-mcp-config")
            .arg("--mcp-config")
            .arg(mcp.to_string())
            .args(["--tools", TOOLS])
            .arg("--add-dir")
            .arg(&user_home)
            .args(["--append-system-prompt", PERSONA]);
        if !self.config.effort.trim().is_empty() {
            command.args(["--effort", self.config.effort.trim()]);
        }
        // Fast mode has no CLI flag, and the approval hook is a hook; both
        // are settings. `--settings` still applies with `--setting-sources project`.
        let mut settings = serde_json::Map::new();
        if self.config.fast_mode {
            settings.insert("fastMode".into(), json!(true));
        }
        if self.config.ask_before_risky
            && let Value::Object(hooks) = approval::hook_settings(&exe)
        {
            settings.extend(hooks);
        }
        if !settings.is_empty() {
            command
                .arg("--settings")
                .arg(Value::Object(settings).to_string());
        }
        if let Some(session) = &resume {
            command.args(["--resume", session]);
        }
        command
            .env(approval::AGENT_ENV, "1")
            .current_dir(&self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.last_spawn_failure = Some(std::time::Instant::now());
                return Err(error).with_context(|| {
                    format!("could not start Claude Code ({})", self.config.claude_path)
                });
            }
        };
        self.generation += 1;
        self.tracks_messages = false;
        let generation = self.generation;
        let stdin = child.stdin.take().context("Claude Code has no stdin")?;
        let stdout = child.stdout.take().context("Claude Code has no stdout")?;
        let stderr = child.stderr.take().context("Claude Code has no stderr")?;

        let (last_error_tx, mut last_error) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = line.trim().to_owned();
                if !line.is_empty() {
                    eprintln!("claude: {line}");
                    let _ = last_error_tx.send(line);
                }
            }
        });
        let output = output.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                match serde_json::from_str::<Value>(&line) {
                    Ok(value) => {
                        let _ = output.send(Output::Line(generation, value));
                    }
                    Err(_) if !line.trim().is_empty() => eprintln!("claude: {line}"),
                    Err(_) => {}
                }
            }
            // Give the stderr reader a moment to collect the reason.
            tokio::time::sleep(Duration::from_millis(100)).await;
            let mut detail = String::new();
            while let Ok(line) = last_error.try_recv() {
                detail = line;
            }
            let _ = output.send(Output::Exited(generation, detail));
        });

        if std::env::var_os("RECA_DEBUG").is_some() {
            eprintln!(
                "reca: started Claude Code ({}, {})",
                self.config.model,
                resume
                    .as_deref()
                    .map_or("new conversation".into(), |id| format!("resuming {id}"))
            );
        }
        self.outdated = false;
        self.unused = resume.is_none();
        self.resumed = resume.is_some();
        self.child = Some(Running {
            child,
            stdin,
            greeted: false,
        });
        Ok(())
    }

    async fn stop(&mut self) {
        let Some(mut running) = self.child.take() else {
            return;
        };
        self.generation += 1;
        self.tasks.clear();
        self.unreachable = false;
        self.finished_for = None;
        self.interrupted = None;
        if let Some(pid) = running.child.id() {
            // The whole group: subagents, shells and MCP servers included.
            unsafe {
                libc::kill(-(pid as i32), libc::SIGTERM);
            }
        }
        if tokio::time::timeout(Duration::from_secs(2), running.child.wait())
            .await
            .is_err()
        {
            if let Some(pid) = running.child.id() {
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
            }
            let _ = running.child.kill().await;
        }
    }
}

/// The final message Claude gave along with the tools that just returned, if
/// they all did what they should. Then there's nothing left for it to do.
fn final_words<'a>(input: &'a Value, failed: &HashSet<String>) -> Option<&'a str> {
    // Only the main conversation has anything to say to the user.
    if input["hook_event_name"] != "PostToolBatch" || !input["agent_id"].is_null() {
        return None;
    }
    let calls = input["tool_calls"].as_array()?;
    let worked = calls.iter().all(|call| {
        call["tool_use_id"]
            .as_str()
            .is_some_and(|id| !failed.contains(id))
    });
    let reply = calls.iter().rev().find_map(|call| {
        // An answer in a panel is something to react to.
        let waits = call["tool_input"]["wait_seconds"].as_f64() > Some(0.0);
        let reply = call["tool_input"]["reply"].as_str()?.trim();
        let ours = call["tool_name"].as_str()?.starts_with("mcp__reca__");
        (ours && !waits && !reply.is_empty()).then_some(reply)
    });
    reply.filter(|_| worked)
}

/// Whether Claude Code has started anything besides RECA's own MCP server. When that
/// can't be told, it might.
fn runs_something(pid: u32) -> bool {
    let Ok(threads) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return true;
    };
    for thread in threads.flatten() {
        let Ok(children) = std::fs::read_to_string(thread.path().join("children")) else {
            return true;
        };
        let other = children.split_whitespace().any(|child| {
            // One that just exited has no name any more.
            std::fs::read_to_string(format!("/proc/{child}/comm"))
                .is_ok_and(|name| name.trim() != "reca")
        });
        if other {
            return true;
        }
    }
    false
}

/// The content blocks of an assistant or user message.
fn content(value: &Value) -> &[Value] {
    value["message"]["content"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

/// The popup's badge for a tool (names match `popup/Badge.qml`). Quick,
/// invisible tools have none, so the badge doesn't flicker for them.
fn tool_icon(name: &str) -> Option<&'static str> {
    let icon = match name.strip_prefix("mcp__reca__").unwrap_or(name) {
        "WebSearch" | "WebFetch" => "web",
        "Bash" => "shell",
        "Read" => "file",
        "Write" | "Edit" | "NotebookEdit" => "edit",
        "Glob" | "Grep" => "search",
        "Agent" | "Task" => "agent",
        "screenshot" => "screen",
        "key" | "type_text" | "mouse" => "pointer",
        "panel" | "close_panel" | "list_panels" => "panel",
        "windows" | "window" => "window",
        "play_music" | "stop_sound" => "music",
        "media" | "volume" => "sound",
        "clipboard_get" | "clipboard_set" => "clipboard",
        "notify" => "bell",
        "discord_send" => "web",
        "set_trigger" | "list_triggers" | "delete_trigger" => "clock",
        "usage" => "gauge",
        "get_settings" | "set_hotkey" | "set_model" | "set_appearance" => "gear",
        _ => return None,
    };
    Some(icon)
}

async fn write_line(stdin: &mut ChildStdin, value: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    // Only long messages have to wait until it reads them.
    let written = async {
        stdin.write_all(&line).await?;
        stdin.flush().await
    };
    tokio::time::timeout(PATIENCE, written)
        .await
        .map_err(|_| anyhow::anyhow!("it hangs"))??;
    Ok(())
}

/// What the agent said, unless it chose silence (`[silent]` or nothing).
pub fn spoken_reply(text: &str) -> Option<&str> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("[silent]") {
        return None;
    }
    let text = text.strip_suffix("[silent]").unwrap_or(text).trim_end();
    (!text.is_empty()).then_some(text)
}

/// The bubble renders Markdown, but nothing in it can be opened: links keep
/// only their words, and URLs and source lists go.
fn clean_reply(text: &str) -> Option<String> {
    let text = spoken_reply(text)?;
    let mut kept: Vec<String> = Vec::new();
    let mut in_code = false;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let fence = line.trim_start().starts_with("```");
        if in_code || fence {
            in_code ^= fence;
            kept.push(line.trim_end().to_owned());
            continue;
        }
        // Source lists trail the answer: drop everything from their heading on.
        if starts_sources(line, lines.clone()) {
            break;
        }
        let mut words = strip_urls(&strip_links(line));
        if words != line.split_whitespace().collect::<Vec<_>>().join(" ") {
            // What a removed link leaves behind.
            words = words.replace("()", "").replace("[]", "");
            words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        if words.is_empty() {
            // Blank lines separate paragraphs and lists; one is enough.
            if kept.last().is_some_and(|last| !last.is_empty()) {
                kept.push(words);
            }
        } else {
            // Indentation nests lists.
            let indent = line.len() - line.trim_start().len();
            kept.push(format!("{}{words}", &line[..indent]));
        }
    }
    let shown = kept.join("\n");
    let shown = shown.trim();
    if shown.is_empty() && !starts_sources(text, text.lines().skip(1)) {
        // An address is all there is to say.
        return Some(text.to_owned());
    }
    (!shown.is_empty()).then(|| shown.to_owned())
}

/// As much of an unfinished reply as can be shown already, the way it will
/// look in the end: whole words, and nothing that may still turn out to be
/// something else (silence, a link, a list of sources, formatting).
fn so_far(text: &str) -> Option<String> {
    let text = text.trim_start();
    let text = text[..text.rfind(char::is_whitespace)?].trim_end();
    let mut end = text.len();
    let fences = text.lines().filter(|l| l.trim_start().starts_with("```"));
    if fences.count() % 2 == 0 {
        let start = |line: &str| line.as_ptr() as usize - text.as_ptr() as usize;
        let mut last = text.lines().rev().filter(|line| !line.trim().is_empty());
        if let Some(line) = last.next() {
            if let Some(open) = unclosed(line) {
                end = start(line) + open;
            }
            let before = last.next();
            // The line after the heading of a source list has the links.
            for line in [Some(line), before].into_iter().flatten() {
                if after_source_label(line).is_some() {
                    end = end.min(start(line));
                }
            }
        }
        // A table is one only from its second line on.
        for line in text.lines().rev() {
            if !line.trim_start().starts_with('|') {
                break;
            }
            end = end.min(start(line));
        }
    }
    let words = clean_reply(&text[..end])?;
    // An address alone is shown only if that's all there is to say.
    (!words.split_whitespace().all(is_url)).then_some(words)
}

/// Where formatting or a link begins that the line doesn't end.
fn unclosed(line: &str) -> Option<usize> {
    let mut open: Option<(&str, usize)> = None;
    let mut at = 0;
    while let Some(next) = line[at..].chars().next() {
        let rest = &line[at..];
        let marker = ["**", "~~", "`", "*", "_"]
            .into_iter()
            .find(|marker| rest.starts_with(marker));
        let Some(marker) = marker else {
            at += next.len_utf8();
            continue;
        };
        match open {
            Some((opened, _)) if opened == marker => open = None,
            Some(_) => {}
            None => {
                // Not a bullet, a product or a name_with_underscores.
                let after = rest[marker.len()..].chars().next();
                let begins = !line[..at].ends_with(char::is_alphanumeric)
                    && after.is_none_or(|next| !next.is_whitespace());
                if marker == "`" || begins {
                    open = Some((marker, at));
                }
            }
        }
        at += marker.len();
    }
    let link = line.rfind('[').filter(|at| {
        let rest = &line[*at..];
        match rest.find(']') {
            None => true,
            Some(end) => {
                let rest = &rest[end + 1..];
                rest.is_empty() || (rest.starts_with('(') && !rest.contains(')'))
            }
        }
    });
    let open = open.map(|(_, at)| at);
    open.into_iter().chain(link).min()
}

/// Whether a list of sources starts at `line`: it has a link, or it's only a
/// heading and the next line has one. Answers have such lines, too
/// ("Reference: XK42", "Source: HDMI 1").
fn starts_sources<'a>(line: &str, mut following: impl Iterator<Item = &'a str>) -> bool {
    let Some(rest) = after_source_label(line) else {
        return false;
    };
    let linked = |line: &str| line.contains("](") || line.split_whitespace().any(is_url);
    if rest.chars().any(char::is_alphanumeric) {
        linked(&rest)
    } else {
        following
            .find(|line| !line.trim().is_empty())
            .is_some_and(linked)
    }
}

/// What follows "Sources:", "[source]: …", "Forrás: …" and the like.
fn after_source_label(line: &str) -> Option<String> {
    let lower = line
        .trim_start_matches(|c: char| c == '-' || c == '*' || c.is_whitespace())
        .to_lowercase();
    let lower = lower.trim_start_matches('[');
    [
        "sources",
        "source",
        "források",
        "forrás",
        "references",
        "reference",
        "citations",
        "citation",
    ]
    .iter()
    .find_map(|word| lower.strip_prefix(word))
    .filter(|rest| rest.starts_with([':', ']', '*']) || rest.trim().is_empty())
    .map(str::to_owned)
}

/// `[text](url)` → `text`, except in inline code.
fn strip_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(middle) = rest.find("](") {
        let link = (|| {
            let open = rest[..middle].rfind('[')?;
            let quoted = format!("{out}{}", &rest[..open]).matches('`').count() % 2 == 1;
            // The address may contain brackets itself: `…/Rust_(language)`.
            let mut depth = 0;
            let length = rest[middle + 2..].find(|c| {
                match c {
                    '(' => depth += 1,
                    ')' if depth == 0 => return true,
                    ')' => depth -= 1,
                    _ => {}
                }
                false
            })?;
            (!quoted).then_some((open, middle + 2 + length + 1))
        })();
        if let Some((open, end)) = link {
            // Pictures are links with a `!` in front.
            out.push_str(rest[..open].strip_suffix('!').unwrap_or(&rest[..open]));
            out.push_str(&rest[open + 1..middle]);
            rest = &rest[end..];
        } else {
            out.push_str(&rest[..middle + 2]);
            rest = &rest[middle + 2..];
        }
    }
    out.push_str(rest);
    out
}

fn is_url(word: &str) -> bool {
    let word = word.trim_start_matches(['(', '[', '<']);
    ["http://", "https://", "www."]
        .iter()
        .any(|start| word.starts_with(start))
}

/// An address on this computer or the home network: not where something was
/// read, but what the answer is about.
fn is_local_url(word: &str) -> bool {
    let Some((_, rest)) = word.split_once("://") else {
        return false;
    };
    let host = rest.split(['/', ':', '?', ')', ']', '>']).next();
    let host = host.unwrap_or_default().trim_end_matches(['.', ',', '!']);
    !host.contains('.') || host.parse::<std::net::Ipv4Addr>().is_ok()
}

/// Drops bare URLs, except in inline code (a command to run, for example)
/// and local ones.
fn strip_urls(line: &str) -> String {
    let mut in_code = false;
    line.split_whitespace()
        .filter(|word| {
            let was_in_code = in_code;
            in_code ^= word.matches('`').count() % 2 == 1;
            was_in_code || !is_url(word) || is_local_url(word)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(claude_path: &str) -> (Manager, mpsc::UnboundedReceiver<Event>) {
        let (events, received) = mpsc::unbounded_channel();
        let manager = Manager {
            config: AgentConfig {
                claude_path: claude_path.into(),
                ..AgentConfig::default()
            },
            home: std::env::temp_dir(),
            events,
            state: State::default(),
            child: None,
            resumed: false,
            unused: false,
            generation: 0,
            pending: Vec::new(),
            tracks_messages: false,
            origin: Origin::Desktop,
            current: Arc::new(Mutex::new(Origin::Desktop)),
            queue: VecDeque::new(),
            reply: None,
            outdated: false,
            last_spawn_failure: None,
            fast_notice_shown: false,
            tools: Vec::new(),
            activity: None,
            words: String::new(),
            said: None,
            own_turn: false,
            failed: HashSet::new(),
            given: None,
            interrupted: None,
            unreachable: false,
            tasks: HashMap::new(),
            finished_for: None,
        };
        (manager, received)
    }

    fn sent(id: &str) -> Pending {
        Pending {
            id: id.into(),
            message: json!({"type": "user", "uuid": id}),
            started: false,
            resent: false,
            underway: false,
        }
    }

    #[tokio::test]
    async fn a_request_claude_code_cant_take_ends_the_busy_state() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        manager
            .send(Origin::Discord(7), "hello".into(), &output)
            .await;
        assert!(matches!(
            received.try_recv(),
            Ok(Event::Error(Origin::Discord(7), _))
        ));
        assert_eq!(
            received.try_recv(),
            Ok(Event::Busy {
                any: false,
                here: false
            })
        );
        assert_eq!(*manager.current.lock().unwrap(), Origin::Desktop);
    }

    #[tokio::test]
    async fn requests_from_elsewhere_wait_and_cancel_separately() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        // A Discord task is running when the user speaks.
        manager.pending = vec![sent("1")];
        manager.set_origin(Origin::Discord(7));
        manager.send(Origin::Desktop, "hi".into(), &output).await;
        assert_eq!(manager.queue.len(), 1);
        assert_eq!(
            received.try_recv(),
            Ok(Event::Busy {
                any: true,
                here: true
            })
        );
        // Cancelling here drops only what was asked here.
        manager.cancel(Some(Origin::Desktop), &output).await;
        assert_eq!(received.try_recv(), Ok(Event::Cancelled(Origin::Desktop)));
        assert_eq!(
            received.try_recv(),
            Ok(Event::Busy {
                any: true,
                here: false
            })
        );
        assert_eq!((manager.pending.len(), manager.queue.len()), (1, 0));
        // `reca cancel` stops everything.
        manager.cancel(None, &output).await;
        assert_eq!(
            received.try_recv(),
            Ok(Event::Cancelled(Origin::Discord(7)))
        );
        // The popup doesn't wait for Claude Code to shut down.
        assert_eq!(
            received.try_recv(),
            Ok(Event::Busy {
                any: false,
                here: false
            })
        );
        // Only that ends what Claude Code was doing on the computer.
        assert_eq!(received.try_recv(), Ok(Event::Stopped));
        assert!(manager.pending.is_empty());
    }

    /// A finished turn answers whoever asked, and its tools show no badge
    /// on the desktop when that was Discord.
    #[tokio::test]
    async fn replies_go_back_to_where_the_request_came_from() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        manager.pending = vec![sent("1")];
        manager.set_origin(Origin::Discord(7));
        let tool = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "1", "name": "Bash"}
        ]}});
        manager.handle(tool, &output).await;
        assert!(matches!(received.try_recv(), Ok(Event::Underway(_))));
        assert!(received.try_recv().is_err());
        let result = json!({"type": "result", "is_error": false,
            "result": "Here: https://example.com [silent]"});
        manager.handle(result, &output).await;
        assert_eq!(
            received.try_recv(),
            Ok(Event::Reply(
                Origin::Discord(7),
                Some("Here: https://example.com".into())
            ))
        );
        assert_eq!(*manager.current.lock().unwrap(), Origin::Desktop);
    }

    #[tokio::test]
    async fn a_failed_turn_says_why() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        for (result, message) in [
            (json!({"result": " Limit reached "}), "Limit reached"),
            (json!({"errors": ["Out of memory"]}), "Out of memory"),
            (json!({"subtype": "error_max_turns"}), "error max turns"),
        ] {
            let mut result = result;
            result["type"] = json!("result");
            result["is_error"] = json!(true);
            manager.pending = vec![sent("1")];
            manager.handle(result, &output).await;
            let error = Event::Error(Origin::Desktop, message.into());
            assert_eq!(received.try_recv(), Ok(error));
            while received.try_recv().is_ok() {}
        }
    }

    /// Speaking while RECA works adds to the running turn, which then ends
    /// with a single result for all of it. What comes too late gets a turn of
    /// its own, whose answer doesn't replace the first.
    #[tokio::test]
    async fn one_result_answers_every_message_its_turn_took_up() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        let lifecycle = |id: &str, state: &str| json!({"type": "command_lifecycle", "command_uuid": id, "state": state});
        let result = |text: &str| json!({"type": "result", "is_error": false, "result": text});
        manager.pending = vec![sent("1"), sent("2"), sent("3")];
        for (id, state) in [
            ("1", "queued"),
            ("1", "started"),
            ("2", "queued"),
            ("2", "started"),
            ("2", "completed"),
            ("3", "queued"),
        ] {
            manager.handle(lifecycle(id, state), &output).await;
        }
        // The third came too late for this turn, so RECA is still busy.
        manager.handle(result("first"), &output).await;
        assert_eq!(manager.pending.len(), 1);
        assert!(received.try_recv().is_err());
        manager.handle(lifecycle("1", "completed"), &output).await;
        manager.handle(lifecycle("3", "started"), &output).await;
        manager.handle(result("second"), &output).await;
        assert_eq!(
            received.try_recv(),
            Ok(Event::Reply(
                Origin::Desktop,
                Some("first\n\nsecond".into())
            ))
        );
        assert_eq!(
            received.try_recv(),
            Ok(Event::Busy {
                any: false,
                here: false
            })
        );
    }

    #[tokio::test]
    async fn the_user_hears_once_that_claude_cant_be_reached() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        let retry = |attempt: u64, status: Value| {
            json!({"type": "system", "subtype": "api_retry",
                "attempt": attempt, "error_status": status})
        };
        manager.pending = vec![sent("1")];
        for attempt in 1..=6 {
            manager.handle(retry(attempt, Value::Null), &output).await;
            assert_eq!(received.try_recv().is_ok(), attempt == 4, "{attempt}");
        }
        // It works again, and later it doesn't.
        let words = json!({"type": "assistant", "message": {"content": []}});
        manager.handle(words, &output).await;
        while received.try_recv().is_ok() {}
        manager.handle(retry(5, json!(500)), &output).await;
        let reason = "It answers with error 500.".into();
        assert_eq!(received.try_recv(), Ok(Event::Unreachable(reason)));
    }

    #[tokio::test]
    async fn requests_are_underway_once_claude_reacts_to_them() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        let started =
            |id: &str| json!({"type": "command_lifecycle", "command_uuid": id, "state": "started"});
        let words = json!({"type": "assistant", "message": {"content": []}});
        manager.pending = vec![sent("1"), sent("2")];
        for (index, text) in ["long task", "[Intuition] tea"].into_iter().enumerate() {
            manager.pending[index].message = json!({"message": {"content": [{"text": text}]}});
        }
        manager.handle(started("1"), &output).await;
        assert!(received.try_recv().is_err());
        for _ in 0..2 {
            manager.handle(words.clone(), &output).await;
        }
        let underway = |text: &str| Ok(Event::Underway(text.into()));
        assert_eq!(received.try_recv(), underway("long task"));
        // The second is still waiting for a tool to finish.
        assert!(received.try_recv().is_err());
        manager.handle(started("2"), &output).await;
        manager.handle(words, &output).await;
        assert_eq!(received.try_recv(), underway("[Intuition] tea"));
    }

    /// Claude Code goes on by itself when a job in the background is done.
    #[tokio::test]
    async fn turns_nobody_asked_for_are_work_too() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        let system = |kind: &str| json!({"type": "system", "subtype": kind, "task_id": "b1"});
        let result = |text: &str| json!({"type": "result", "is_error": false, "result": text});
        let answer = |text: &str| Event::Reply(Origin::Discord(7), Some(text.into()));
        let busy = |any| Event::Busy { any, here: false };

        // Someone on Discord has something started.
        manager.pending = vec![sent("1")];
        manager.set_origin(Origin::Discord(7));
        manager.handle(system("task_started"), &output).await;
        manager.handle(result("It runs."), &output).await;
        assert_eq!(received.try_recv(), Ok(answer("It runs.")));
        assert_eq!(received.try_recv(), Ok(busy(false)));

        // A subagent that goes on in the background isn't a turn.
        let words = json!({"type": "assistant", "message": {"content": []}});
        let mut subagent = words.clone();
        subagent["parent_tool_use_id"] = json!("toolu_1");
        manager.handle(subagent, &output).await;
        assert!(!manager.is_working() && received.try_recv().is_err());

        // It's done, which they hear about, and nobody else.
        manager.handle(system("task_notification"), &output).await;
        assert!(received.try_recv().is_err());
        manager.handle(system("init"), &output).await;
        assert_eq!(received.try_recv(), Ok(busy(true)));
        assert_eq!(*manager.current.lock().unwrap(), Origin::Discord(7));
        manager.handle(words.clone(), &output).await;
        // What's asked at the computer meanwhile waits.
        manager.send(Origin::Desktop, "hi".into(), &output).await;
        assert_eq!(manager.queue.len(), 1);
        manager.queue.clear();
        while received.try_recv().is_ok() {}
        manager.handle(result("Finished."), &output).await;
        assert_eq!(received.try_recv(), Ok(answer("Finished.")));
        assert_eq!(received.try_recv(), Ok(busy(false)));
        assert!(!manager.is_working());

        // It can be cancelled, and Claude Code dying in it is no secret.
        manager.handle(words.clone(), &output).await;
        while received.try_recv().is_ok() {}
        manager.cancel(None, &output).await;
        assert_eq!(received.try_recv(), Ok(Event::Cancelled(Origin::Desktop)));
        assert!(!manager.is_working());
        while received.try_recv().is_ok() {}
        manager.handle(words, &output).await;
        while received.try_recv().is_ok() {}
        manager.went_down("Killed", &output).await;
        assert_eq!(received.try_recv(), Ok(Event::Stopped));
        let error = "Claude Code stopped: Killed".into();
        assert_eq!(
            received.try_recv(),
            Ok(Event::Error(Origin::Desktop, error))
        );
        assert!(!manager.is_working());
    }

    /// A stand-in for Claude Code that stays open until its stdin closes.
    fn fake_claude(name: &str, body: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("reca-test-{name}-{}", std::process::id()));
        // Another process writes it: a file this one has open for writing may
        // be inherited by what other tests start, and can't be run until then.
        let written = std::process::Command::new("sh")
            .args([
                "-c",
                r#"printf '#!/bin/sh\n%s\n' "$2" > "$1" && chmod 755 "$1""#,
                "sh",
            ])
            .arg(&path)
            .arg(body)
            .status()
            .unwrap();
        assert!(written.success());
        path
    }

    fn pid(manager: &Manager) -> Option<u32> {
        manager.child.as_ref().and_then(|child| child.child.id())
    }

    #[tokio::test]
    async fn an_idle_conversation_is_replaced_before_the_next_request() {
        let claude = fake_claude("idle", "while read -r line; do :; done");
        let (mut manager, _received) = manager(claude.to_str().unwrap());
        let (output, _lines) = mpsc::unbounded_channel();
        manager.state.session_id = Some("old".into());
        manager.state.last_activity = now();
        manager.ensure_running(&output).unwrap();
        let old = pid(&manager);

        // Recently used, or busy: nothing happens.
        manager.renew_if_idle(&output).await;
        assert_eq!(pid(&manager), old);
        manager.state.last_activity = 1;
        manager.pending = vec![sent("1")];
        manager.renew_if_idle(&output).await;
        assert_eq!(pid(&manager), old);
        manager.pending.clear();

        manager.renew_if_idle(&output).await;
        let new = pid(&manager);
        assert!(new.is_some() && new != old);
        assert_eq!(manager.state.session_id, None);

        // The new one is replaced neither by later checks nor by the first
        // request, even if it has already reported its session.
        manager.state.session_id = Some("new".into());
        manager.renew_if_idle(&output).await;
        assert_eq!(pid(&manager), new);
        assert!(!manager.needs_new_conversation());
        manager.unused = false;
        assert!(manager.needs_new_conversation());

        manager.stop().await;
        let _ = std::fs::remove_file(claude);
    }

    /// The next line the stand-in got that isn't the greeting.
    async fn got(lines: &mut mpsc::UnboundedReceiver<Output>) -> Value {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(5), lines.recv());
            let Ok(Some(Output::Line(_, mut line))) = line.await else {
                panic!("it got nothing");
            };
            if line["got"]["request"]["subtype"] != "initialize" {
                return line["got"].take();
            }
        }
    }

    const ECHO: &str = r#"while read -r line; do echo "{\"type\":\"echo\",\"got\":$line}"; done"#;

    #[tokio::test]
    async fn a_reply_given_with_the_last_tool_ends_the_turn() {
        let claude = fake_claude("given", ECHO);
        let (mut manager, mut received) = manager(claude.to_str().unwrap());
        let (output, mut lines) = mpsc::unbounded_channel();
        manager.ensure_running(&output).unwrap();
        let call = |id: &str, input: Value| {
            json!({"tool_name": "mcp__reca__window",
            "tool_use_id": id, "tool_input": input})
        };
        let ask = |calls: Value| {
            json!({"type": "control_request", "request_id": "r1", "request": {
                "subtype": "hook_callback", "callback_id": AFTER_TOOLS,
                "input": {"hook_event_name": "PostToolBatch", "tool_calls": calls}}})
        };
        let done = || call("2", json!({"reply": " Done. "}));
        let mut bash = done();
        bash["tool_name"] = json!("Bash");
        manager.pending = vec![sent("1")];
        let failure = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "3", "is_error": true}]}});
        manager.handle(failure, &output).await;
        for (calls, ends) in [
            (json!([call("1", json!({}))]), false),
            (json!([call("1", json!({"reply": ""}))]), false),
            (json!([bash]), false),
            // A question: what the user answers matters.
            (
                json!([call("1", json!({"reply": "x", "wait_seconds": 60}))]),
                false,
            ),
            // One of them didn't work.
            (json!([call("3", json!({})), done()]), false),
            (json!([done(), call("1", json!({}))]), true),
        ] {
            assert_eq!(manager.given, None);
            manager.handle(ask(calls.clone()), &output).await;
            let answer = got(&mut lines).await;
            assert_eq!(answer["type"], "control_response");
            assert_eq!(answer["response"]["request_id"], "r1");
            let stops = answer["response"]["response"]["continue"] == false;
            assert_eq!(stops, ends, "{calls}");
        }
        while received.try_recv().is_ok() {}
        let result = json!({"type": "result", "is_error": false, "result": ""});
        manager.handle(result, &output).await;
        let reply = Event::Reply(Origin::Desktop, Some("Done.".into()));
        assert_eq!(received.try_recv(), Ok(reply));
        assert!(manager.given.is_none() && manager.failed.is_empty());
        manager.stop().await;
        let _ = std::fs::remove_file(claude);
    }

    #[tokio::test]
    async fn cancelling_interrupts_claude_when_nothing_else_runs() {
        let claude = fake_claude("interrupt", ECHO);
        let (mut manager, mut received) = manager(claude.to_str().unwrap());
        let (output, mut lines) = mpsc::unbounded_channel();
        manager.ensure_running(&output).unwrap();
        let old = pid(&manager);
        let working = |manager: &mut Manager| {
            manager.pending = vec![sent("1")];
            manager.pending[0].started = true;
        };
        let result = json!({"type": "result", "is_error": true, "errors": ["interrupted"]});

        working(&mut manager);
        manager.cancel(None, &output).await;
        assert_eq!(pid(&manager), old);
        assert_eq!(got(&mut lines).await["request"]["subtype"], "interrupt");
        let idle = Event::Busy {
            any: false,
            here: false,
        };
        for event in [Event::Cancelled(Origin::Desktop), idle, Event::Stopped] {
            assert_eq!(received.try_recv(), Ok(event));
        }
        // What's asked next waits until Claude Code is done with the last.
        manager.send(Origin::Desktop, "hi".into(), &output).await;
        assert_eq!((manager.queue.len(), manager.pending.len()), (1, 0));
        while received.try_recv().is_ok() {}
        manager.handle(result.clone(), &output).await;
        assert!(manager.is_free() && received.try_recv().is_err());
        manager.queue.clear();

        // A tool that began right then, or one that already ran, ends with it.
        let tool = json!({"type": "assistant", "message": {"content": [
            {"type": "tool_use", "id": "t1", "name": "mcp__reca__windows"}]}});
        working(&mut manager);
        manager.cancel(None, &output).await;
        assert_eq!(pid(&manager), old);
        manager.handle(tool.clone(), &output).await;
        let new = pid(&manager);
        assert!(new.is_some() && new != old && manager.is_free());
        working(&mut manager);
        manager.handle(tool, &output).await;
        manager.cancel(None, &output).await;
        assert!(manager.is_free() && pid(&manager) != new);

        // So does one with more messages behind it.
        let new = pid(&manager);
        working(&mut manager);
        manager.pending.push(sent("2"));
        manager.cancel(None, &output).await;
        assert!(manager.is_free() && pid(&manager) != new);
        manager.stop().await;
        let _ = std::fs::remove_file(claude);
    }

    /// As the real one behaves: an error result, the reason on stderr, exit 1.
    #[tokio::test]
    async fn a_lost_conversation_starts_over_with_what_was_asked() {
        let claude = fake_claude(
            "lost",
            r#"case "$*" in *--resume*)
    echo '{"type":"result","is_error":true,"errors":["No conversation found with session ID: x"]}'
    echo "No conversation found with session ID: x" >&2
    exit 1;;
esac
while read -r line; do echo "{\"type\":\"echo\",\"got\":$line}"; done"#,
        );
        let (mut manager, mut received) = manager(claude.to_str().unwrap());
        let (output, mut lines) = mpsc::unbounded_channel();
        manager.state.session_id = Some("gone".into());
        manager.state.last_activity = now();
        manager.ensure_running(&output).unwrap();
        manager.pending = vec![sent("1"), sent("2")];
        let mut resent = Vec::new();
        while resent.len() < 2 {
            let line = tokio::time::timeout(Duration::from_secs(5), lines.recv());
            let line = line.await.unwrap().unwrap();
            if let Output::Line(_, value) = &line
                && value["got"]["type"] != "control_request"
                && value["type"] == "echo"
            {
                resent.push(value["got"]["uuid"].as_str().unwrap().to_owned());
            }
            manager.output(line, &output).await;
        }
        assert_eq!(resent, ["1", "2"]);
        assert_eq!(manager.pending.len(), 2);
        assert_eq!(manager.state.session_id, None);
        assert!(received.try_recv().is_err(), "nobody hears of it");
        manager.stop().await;
        let _ = std::fs::remove_file(claude);
    }

    /// It's killed when memory runs out, for example.
    #[tokio::test]
    async fn a_crash_takes_only_what_was_being_worked_on() {
        let claude = fake_claude(
            "crash",
            r#"while read -r line; do echo "{\"type\":\"echo\",\"got\":$line}"; done"#,
        );
        let (mut manager, mut received) = manager(claude.to_str().unwrap());
        let (output, mut lines) = mpsc::unbounded_channel();
        manager.ensure_running(&output).unwrap();
        manager.tracks_messages = true;
        manager.reply = Some("earlier answer".into());
        manager.pending = vec![sent("1"), sent("2")];
        manager.pending[0].started = true;
        let exited = Output::Exited(manager.generation, "Killed".into());
        manager.output(exited, &output).await;
        assert_eq!(received.try_recv(), Ok(Event::Stopped));
        let error = Event::Error(Origin::Desktop, "Claude Code stopped: Killed".into());
        assert_eq!(received.try_recv(), Ok(error.clone()));
        // The second goes to a new one, and RECA stays busy.
        assert!(received.try_recv().is_err());
        assert_eq!(manager.pending.len(), 1);
        let mut line = Value::Null;
        while line["got"]["type"] != "user" {
            let next = tokio::time::timeout(Duration::from_secs(5), lines.recv());
            let Ok(Some(Output::Line(_, next))) = next.await else {
                panic!("nothing was sent again");
            };
            line = next;
        }
        assert_eq!(line["got"]["uuid"], "2");
        // Only once: it may be what Claude Code dies of.
        manager.tracks_messages = true;
        let exited = Output::Exited(manager.generation, "Killed".into());
        manager.output(exited, &output).await;
        assert_eq!(received.try_recv(), Ok(Event::Stopped));
        assert_eq!(received.try_recv(), Ok(error));
        assert_eq!(
            received.try_recv(),
            Ok(Event::Reply(Origin::Desktop, Some("earlier answer".into())))
        );
        assert!(manager.pending.is_empty());
        let _ = std::fs::remove_file(claude);
    }

    #[tokio::test]
    async fn a_request_right_after_a_crash_gets_a_new_claude_code() {
        let claude = fake_claude("dead", "while read -r line; do :; done");
        let (mut manager, mut received) = manager(claude.to_str().unwrap());
        let (output, _lines) = mpsc::unbounded_channel();
        manager.ensure_running(&output).unwrap();
        let old = pid(&manager).unwrap();
        unsafe { libc::kill(old as i32, libc::SIGKILL) };
        if let Some(running) = manager.child.as_mut() {
            running.child.wait().await.unwrap();
        }
        manager
            .send(Origin::Discord(7), "hello".into(), &output)
            .await;
        let busy = Event::Busy {
            any: true,
            here: false,
        };
        assert_eq!(received.try_recv(), Ok(busy));
        assert_eq!(manager.pending.len(), 1);
        assert_eq!(manager.origin, Origin::Discord(7));
        manager.stop().await;
        let _ = std::fs::remove_file(claude);
    }

    #[tokio::test]
    async fn claude_code_can_clean_up_before_reca_exits() {
        let file = std::env::temp_dir().join(format!("reca-cleaned-up-{}", std::process::id()));
        let claude = fake_claude(
            "stop",
            &format!(
                "trap 'echo done > {0}; exit' TERM\necho ready > {0}\nwhile :; do sleep 0.05; done",
                file.display()
            ),
        );
        let (manager, _received) = manager(claude.to_str().unwrap());
        let (commands, receiver) = mpsc::unbounded_channel();
        let agent = Agent { commands };
        tokio::spawn(manager.run(receiver));
        let said = || std::fs::read_to_string(&file).unwrap_or_default();
        for _ in 0..100 {
            if said() == "ready\n" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        agent.stop().await;
        assert_eq!(said(), "done\n");
        // Nobody left to stop.
        agent.stop().await;
        let _ = (std::fs::remove_file(claude), std::fs::remove_file(file));
    }

    #[tokio::test]
    async fn background_work_keeps_an_idle_conversation_alive() {
        let claude = fake_claude("busy", "sleep 30 &\nwhile read -r line; do :; done");
        let (mut manager, _received) = manager(claude.to_str().unwrap());
        let (output, _lines) = mpsc::unbounded_channel();
        manager.state.session_id = Some("old".into());
        manager.state.last_activity = 1;
        manager.ensure_running(&output).unwrap();
        // As if it had resumed the old conversation.
        manager.unused = false;
        let old = pid(&manager);
        for _ in 0..100 {
            if runs_something(old.unwrap()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        manager.renew_if_idle(&output).await;
        assert_eq!(pid(&manager), old);

        // The same goes for other settings, until there's something to do.
        manager.state.last_activity = now();
        let config = AgentConfig {
            model: "opus".into(),
            ..manager.config.clone()
        };
        manager.reload(config, &output).await;
        assert_eq!(pid(&manager), old);
        manager.send(Origin::Desktop, "hi".into(), &output).await;
        assert!(pid(&manager).is_some() && pid(&manager) != old);
        assert!(!manager.outdated);
        manager.stop().await;
        let _ = std::fs::remove_file(claude);
    }

    #[tokio::test]
    async fn settings_apply_once_nothing_is_running() {
        let claude = fake_claude("settings", "while read -r line; do :; done");
        let (mut manager, _received) = manager(claude.to_str().unwrap());
        let (output, _lines) = mpsc::unbounded_channel();
        manager.ensure_running(&output).unwrap();
        let old = pid(&manager);
        let task = |kind: &str| json!({"type": "system", "subtype": kind, "task_id": "b1"});
        let running = |tasks: Value| json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks});
        let result = json!({"type": "result", "is_error": false, "result": "ok"});
        manager.pending = vec![sent("1")];
        let config = AgentConfig {
            effort: "max".into(),
            ..manager.config.clone()
        };
        manager.reload(config, &output).await;
        // A subagent goes on after the turn, and Claude Code with it.
        manager.handle(task("task_started"), &output).await;
        manager
            .handle(running(json!([{"task_id": "b1"}])), &output)
            .await;
        manager.handle(result.clone(), &output).await;
        manager.update(&output).await;
        assert_eq!(pid(&manager), old);
        manager.handle(task("task_notification"), &output).await;
        manager.handle(running(json!([])), &output).await;
        manager.handle(task("init"), &output).await;
        manager.update(&output).await;
        assert_eq!(pid(&manager), old, "it's telling how that went");
        manager.handle(result, &output).await;
        assert!(pid(&manager).is_some() && pid(&manager) != old);
        manager.stop().await;
        let _ = std::fs::remove_file(claude);
    }

    #[test]
    fn message_ids_are_unique_uuids() {
        let (first, second) = (message_id(), message_id());
        assert_ne!(first, second);
        let groups: Vec<usize> = first.split('-').map(str::len).collect();
        assert_eq!(groups, [8, 4, 4, 4, 12]);
    }

    #[test]
    fn tools_map_to_badges() {
        assert_eq!(tool_icon("WebSearch"), Some("web"));
        assert_eq!(tool_icon("mcp__reca__screenshot"), Some("screen"));
        assert_eq!(tool_icon("mcp__reca__desktop_status"), None);
        assert_eq!(tool_icon("TodoWrite"), None);
    }

    #[test]
    fn silent_and_markdown_replies() {
        assert_eq!(clean_reply(" [silent] "), None);
        assert_eq!(clean_reply(""), None);
        assert_eq!(
            clean_reply("**Done.** Opened `firefox`."),
            Some("**Done.** Opened `firefox`.".into())
        );
        assert_eq!(
            clean_reply("Two  things:\n\n\n- one\n  - `main()`\n```sh\nls   -l https://x.y\n```"),
            Some("Two things:\n\n- one\n  - `main()`\n```sh\nls   -l https://x.y\n```".into())
        );
    }

    /// What's shown while a reply is being written never turns out wrong.
    #[test]
    fn unfinished_replies_show_only_what_stays() {
        let shown = |text: &str| so_far(text).unwrap_or_default();
        assert_eq!(shown("Hel"), "");
        assert_eq!(shown("Hello th"), "Hello");
        assert_eq!(shown("[silent]"), "");
        assert_eq!(shown("[Silent] "), "");
        assert_eq!(shown("Done. [sil"), "Done.");
        assert_eq!(shown("It's **very important to"), "It's");
        assert_eq!(
            shown("It's **very important** to s"),
            "It's **very important** to"
        );
        assert_eq!(shown("Run `cargo build an"), "Run");
        assert_eq!(shown("* one\n* two th"), "* one\n* two");
        assert_eq!(
            shown("2 * 3 is 6, and my_file_name is"),
            "2 * 3 is 6, and my_file_name"
        );
        assert_eq!(shown("See [the docs](https://a.b/c d"), "See");
        assert_eq!(shown("See [the docs](https://a.b/c) f"), "See the docs");
        assert_eq!(shown("- [ ] milk and"), "- [ ] milk");
        assert_eq!(shown("https://a.b/c is"), "");
        assert_eq!(shown("It's 5.\n\nSources: "), "It's 5.");
        assert_eq!(shown("It's 5.\n\nSources:\n- "), "It's 5.");
        assert_eq!(shown("Here:\n| a | b |\n|--"), "Here:");
        assert_eq!(shown("Do:\n```\nls *.t"), "Do:\n```\nls");

        // Growing by a few letters at a time, it only ever gets longer.
        let replies = [
            "It's **quite** warm: *21 °C* in Győr, says [the site](https://example.com/a_(b)). \
             Take `a jacket` with you.\n\n1. One\n2. Two\n\nSources:\n- [Site](https://example.com)",
            "Two ways:\n\n```sh\necho *a* | cat\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nPick one. [silent]",
        ];
        for reply in replies {
            let all = clean_reply(reply).unwrap();
            let mut last = String::new();
            for (end, _) in reply.char_indices() {
                let Some(words) = so_far(&reply[..end]) else {
                    continue;
                };
                assert!(all.starts_with(&words), "{words:?} isn't in {all:?}");
                assert!(words.len() >= last.len(), "{last:?} became {words:?}");
                last = words;
            }
            assert!(last.len() > all.len() / 2);
        }
    }

    #[tokio::test]
    async fn a_reply_shows_while_it_is_written() {
        let (mut manager, mut received) = manager("/nonexistent/claude");
        let (output, _lines) = mpsc::unbounded_channel();
        let stream = |event: Value| json!({"type": "stream_event", "event": event});
        let block = |kind: &str| {
            stream(json!({"type": "content_block_start", "content_block": {"type": kind}}))
        };
        let text = |text: &str| {
            stream(json!({"type": "content_block_delta",
                "delta": {"type": "text_delta", "text": text}}))
        };
        let words = |text: &str| Ok(Event::Words(Some(text.into())));
        manager.pending = vec![sent("1")];
        // Something said before a tool isn't the reply.
        for value in [block("text"), text("Let me "), block("tool_use")] {
            manager.handle(value, &output).await;
        }
        assert_eq!(received.try_recv(), words("Let me"));
        assert_eq!(received.try_recv(), Ok(Event::Words(None)));
        // An earlier turn had its own answer.
        manager.reply = Some("First.".into());
        for value in [block("text"), text("It's "), text("don"), text("e now. ")] {
            manager.handle(value, &output).await;
        }
        assert_eq!(received.try_recv(), words("First.\n\nIt's"));
        assert_eq!(received.try_recv(), words("First.\n\nIt's done now."));
        assert!(received.try_recv().is_err());
        // Subagents and Discord have nothing to show here.
        let mut subagent = text("Hidden words ");
        subagent["parent_tool_use_id"] = json!("toolu_1");
        manager.handle(subagent, &output).await;
        manager.set_origin(Origin::Discord(7));
        manager.handle(text("on Discord "), &output).await;
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn answers_that_look_like_sources_stay() {
        for reply in [
            "Reference: XK42PQ",
            "Your booking:\n- Reference: XK42PQ\n- Date: 3 January",
            "The monitor's set to:\n- Source: HDMI 1\n- Volume: 30",
            "Sources:\n- Microphone\n- HDMI",
            // Nothing else to show, or an address on this computer.
            "https://example.com/a",
            "It runs at http://localhost:3000 now.",
            "The router is at http://192.168.1.1/admin.",
        ] {
            assert_eq!(clean_reply(reply).as_deref(), Some(reply));
        }
        for reply in [
            "It's 4°C.\n\n**Sources:**\n\n- [BBC](https://bbc.com)\n- Reuters",
            "It's 4°C.\nSource: [BBC](https://bbc.com)",
            "It's 4°C.\nSource: BBC, www.bbc.com\nMore: https://x.y",
        ] {
            assert_eq!(clean_reply(reply).as_deref(), Some("It's 4°C."));
        }
    }

    #[test]
    fn sources_and_links_are_removed() {
        assert_eq!(
            clean_reply("It's 4°C in Budapest.\n\n[source]: https://weather.example/bp"),
            Some("It's 4°C in Budapest.".into())
        );
        assert_eq!(
            clean_reply("Rust 1.99 is out.\nSources:\n- [Blog](https://blog.rust-lang.org)"),
            Some("Rust 1.99 is out.".into())
        );
        assert_eq!(
            clean_reply("See the [release notes](https://x.y/z) (https://x.y/z) now."),
            Some("See the release notes now.".into())
        );
        assert_eq!(clean_reply("Forrás: https://hvg.hu"), None);
        // Only the link goes, whatever is around or in it.
        for (reply, shown) in [
            ("- [ ] read [this](https://x.y)", "- [ ] read this"),
            (
                "See [Rust](https://x.y/Rust_(language)) first.",
                "See Rust first.",
            ),
            ("![A cat](https://x.y/c.png)", "A cat"),
            ("Use `list[0](x)` here.", "Use `list[0](x)` here."),
            (
                "Run `curl https://x.y -o a` now.",
                "Run `curl https://x.y -o a` now.",
            ),
            ("Not [closed](https", "Not [closed](https"),
        ] {
            assert_eq!(clean_reply(reply).as_deref(), Some(shown));
        }
    }
}
