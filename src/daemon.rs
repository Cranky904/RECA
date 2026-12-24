//! The running assistant: hotkey → microphone → Whisper → Claude Code, with
//! the popup showing what is happening.

use crate::{
    agent::{self, Agent, Origin},
    audio::{Pause, Recorder, SAMPLE_RATE},
    computer::Computer,
    config::{self, Config},
    context::{self, Watcher},
    desktop::Desktop,
    discord::{self, Discord},
    hotkey::{self, Action},
    intuition::{Fired, Intuition},
    ipc, media,
    popup::{Mode, Popup, View},
    quick,
    transcribe::{self, Transcriber},
    windows,
};
use anyhow::{Context, Result};
use serde_json::json;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

const ERROR_VISIBLE: Duration = Duration::from_secs(8);
/// More covered replies than this are too many to click through.
const MAX_UNREAD: usize = 10;
/// Nobody has seen a message that was on screen for less than this.
const GLANCE: Duration = Duration::from_millis(400);
/// How long the popup shows what RECA heard, if the reply takes longer.
const HEARD_VISIBLE: Duration = Duration::from_millis(2500);
/// Claude is busy with something else for longer than this, or can't be
/// reached (Claude Code keeps trying for minutes): RECA itself tells the user
/// what they wanted to be reminded of.
const REMINDER_PATIENCE: Duration = Duration::from_secs(60);

struct Recording {
    hands_free: bool,
    started: Instant,
    /// What the user was looking at when they started speaking.
    context: tokio::task::JoinHandle<Option<String>>,
    /// What was said until the latest pause, being transcribed already.
    draft: Option<Draft>,
}

struct Draft {
    /// Which pause.
    number: u64,
    text: oneshot::Receiver<Result<String>>,
}

/// A finished transcription and the context captured when it started.
struct Heard {
    text: String,
    /// It was a simple command, which RECA has carried out itself.
    done: Option<String>,
    context: Option<String>,
    timing: Timing,
}

/// What the time between releasing the key and seeing the reply went into,
/// for the log.
struct Timing {
    released: Instant,
    recorded: Instant,
    /// Whisper began before the key was released.
    ahead: bool,
    transcribed: Instant,
    /// What Claude was told.
    message: String,
    /// When Claude first said or did something.
    underway: Option<Instant>,
    /// When the first words of the reply could be read.
    words: Option<Instant>,
}

impl Timing {
    fn new(released: Instant) -> Self {
        Self {
            released,
            recorded: released,
            ahead: false,
            transcribed: released,
            message: String::new(),
            underway: None,
            words: None,
        }
    }

    fn report(&self, replied: Instant) -> String {
        let ms = |from: Instant, to: Instant| to.duration_since(from).as_millis();
        // Usually the words are the first sign.
        let earlier = |at: &Instant| self.words.is_none_or(|words| *at < words);
        let sign = self.underway.filter(earlier);
        let signs = [("sign", sign), ("words", self.words)]
            .into_iter()
            .filter_map(|(what, at)| Some((what, ms(self.transcribed, at?))))
            .map(|(what, after)| format!("first {what} after {after} ms"))
            .collect::<Vec<_>>();
        let first = match signs.as_slice() {
            [] => String::new(),
            signs => format!(" ({})", signs.join(", ")),
        };
        format!(
            "answered {} ms after the key was released: recording's end {} ms, Whisper {} ms{}, \
             Claude {} ms{first}",
            ms(self.released, replied),
            ms(self.released, self.recorded),
            ms(self.recorded, self.transcribed),
            if self.ahead { " (begun earlier)" } else { "" },
            ms(self.transcribed, replied),
        )
    }
}

/// Recordings being transcribed. Cancelling can't stop Whisper, but nothing
/// comes of what it hears then.
#[derive(Default)]
struct Transcriptions {
    running: usize,
    cancellations: u64,
}

impl Transcriptions {
    /// Returns a ticket for [`Self::finished`].
    fn started(&mut self) -> u64 {
        self.running += 1;
        self.cancellations
    }

    /// Whether the result still matters.
    fn finished(&mut self, ticket: u64) -> bool {
        let wanted = ticket == self.cancellations;
        if wanted {
            self.running = self.running.saturating_sub(1);
        }
        wanted
    }

    fn cancel(&mut self) {
        self.running = 0;
        self.cancellations += 1;
    }
}

struct Message {
    error: bool,
    text: String,
    /// How much longer to show it; replies stay until clicked.
    left: Option<Duration>,
    /// How long it has been on screen.
    shown: Duration,
}

impl Message {
    fn reply(text: String) -> Self {
        Self {
            error: false,
            text,
            left: None,
            shown: Duration::ZERO,
        }
    }

    fn error(text: String) -> Self {
        Self {
            error: true,
            left: Some(ERROR_VISIBLE),
            ..Self::reply(text)
        }
    }
}

/// What the bubble has to say when RECA neither listens nor works.
#[derive(Default)]
struct Bubble {
    /// The latest reply, or why there is none.
    message: Option<Message>,
    /// Replies nobody has clicked away yet, covered by newer ones that came
    /// without being asked for (a reminder, say). They return after those.
    unread: Vec<Message>,
    /// Something else worth knowing.
    notice: Option<Message>,
    /// The notice came up on its own, so it covers the message for a moment.
    /// Otherwise it waits until the message is gone.
    notice_first: bool,
    /// Until when the time the current message was on screen is counted;
    /// `None` while the bubble isn't.
    counted: Option<Instant>,
    /// Since when it has been showing what it shows now.
    since: Option<Instant>,
}

impl Bubble {
    /// A new reply or error comes before everything else.
    fn say(&mut self, message: Message, now: Instant) {
        self.count(now);
        if let Some(old) = self.message.take()
            && old.text != message.text
        {
            self.cover(old);
        }
        self.message = Some(message);
        self.notice_first = false;
        self.since = None;
    }

    /// Keeps a message for later, unless it's an error that has been seen.
    fn cover(&mut self, message: Message) {
        if message.left.is_some() {
            if message.shown >= GLANCE {
                return;
            }
            // The same thing going wrong again and again is worth saying once.
            self.unread
                .retain(|other| other.left.is_none() || other.text != message.text);
        }
        self.unread.push(message);
        if self.unread.len() > MAX_UNREAD {
            self.unread.remove(0);
        }
    }

    /// The bubble was clicked. A click on something that only just appeared
    /// was meant for what was there before (a double click, say).
    fn click(&mut self, now: Instant) {
        if self
            .since
            .is_some_and(|since| now.duration_since(since) >= GLANCE)
        {
            self.dismiss(now);
        }
    }

    /// What's on show was clicked away, or its time is up.
    fn dismiss(&mut self, now: Instant) {
        self.count(now);
        self.since = None;
        *self.current() = None;
        if self.message.is_none() {
            self.message = self.unread.pop();
        }
    }

    /// The user asks for something new, so they've seen what there was,
    /// except for replies that came while they were speaking.
    fn clear(&mut self, now: Instant) {
        self.count(now);
        self.unread.retain(|message| message.shown < GLANCE);
        if let Some(message) = self.message.take()
            && message.shown < GLANCE
        {
            self.cover(message);
        }
    }

    fn notice(&mut self, text: String, busy: bool, now: Instant) {
        self.count(now);
        self.notice = Some(Message::error(text));
        self.notice_first = !busy;
        self.since = None;
    }

    fn current(&mut self) -> &mut Option<Message> {
        if self.notice.is_some() && (self.notice_first || self.message.is_none()) {
            &mut self.notice
        } else {
            &mut self.message
        }
    }

    /// Adds the time since the last call to the current message's, if the
    /// bubble was on screen.
    fn count(&mut self, now: Instant) {
        let Some(counted) = &mut self.counted else {
            return;
        };
        let passed = now.duration_since(std::mem::replace(counted, now));
        if let Some(message) = self.current() {
            message.shown += passed;
            if let Some(left) = &mut message.left {
                *left = left.saturating_sub(passed);
            }
        }
    }

    /// Whether the bubble can be seen from now on. If so and there's nothing
    /// new (a request ended in silence), it's the unread replies' turn.
    fn set_visible(&mut self, visible: bool, now: Instant) {
        self.count(now);
        if visible && self.message.is_none() {
            self.message = self.unread.pop();
        }
        self.counted = visible.then_some(now);
        self.since = visible.then(|| self.since.unwrap_or(now));
    }

    /// Removes what has been on screen long enough; true when there was any.
    fn expire(&mut self, now: Instant) -> bool {
        self.count(now);
        let over = self.counted.is_some()
            && self
                .current()
                .as_ref()
                .is_some_and(|message| message.left.is_some_and(|left| left.is_zero()));
        if over {
            self.dismiss(now);
        }
        over
    }
}

/// Something the user expects at this time.
struct Reminder {
    /// What the agent was told.
    message: String,
    text: String,
    /// When it can't wait for Claude any longer; `None` once Claude is on it
    /// or the user has been told.
    overdue: Option<Instant>,
}

/// The reminders that can't wait any longer, each once.
fn overdue(reminders: &mut [Reminder], now: Instant) -> Vec<String> {
    reminders
        .iter_mut()
        .filter_map(|reminder| {
            let late = reminder.overdue.is_some_and(|at| at <= now);
            late.then(|| {
                reminder.overdue = None;
                reminder.text.clone()
            })
        })
        .collect()
}

struct Daemon {
    config: Config,
    popup: Popup,
    recorder: Recorder,
    transcriber: Option<Transcriber>,
    agent: Agent,
    computer: Option<Arc<Computer>>,
    intuition: Option<Intuition>,
    hotkey: watch::Sender<config::Hotkey>,
    recording_flag: Arc<AtomicBool>,
    recording: Option<Recording>,
    transcribing: Transcriptions,
    /// The latest spoken request that has no reply yet.
    timing: Option<Timing>,
    /// The agent is working, for anyone.
    agent_busy: bool,
    /// It's working on something asked at this computer. Requests from
    /// Discord don't show here.
    working_here: bool,
    bubble: Bubble,
    /// What the reply says so far, while the agent is still writing it.
    words: Option<String>,
    /// The chime has announced them.
    chimed: bool,
    /// What the user just said, while it's shown.
    heard: Option<(String, Instant)>,
    /// The last reply asked something, so what's said next may be an answer.
    asked: bool,
    /// Simple commands RECA carried out since the agent last heard anything.
    done: Vec<String>,
    /// Reminders the agent was told about and hasn't answered yet.
    reminders: Vec<Reminder>,
    desktop: Desktop,
    discord: Discord,
    context: Watcher,
    levels: mpsc::UnboundedSender<f32>,
    pauses: mpsc::UnboundedSender<Pause>,
    transcripts: mpsc::UnboundedSender<(u64, Result<Heard>)>,
    shown: View,
}

pub async fn run() -> Result<()> {
    let _socket = ipc::bind().await?;
    let config_path = config::config_path()?;
    if !config_path.exists() {
        config::write_atomic(&config_path, config::DEFAULT_FILE.as_bytes())?;
        eprintln!(
            "reca: wrote the default settings to {}",
            config_path.display()
        );
    }
    let (config, mistake) = Config::load_or_last()?;

    windows::keep_rules();
    let (dismissed_tx, mut dismissed) = mpsc::unbounded_channel();
    let popup = Popup::spawn(dismissed_tx, config.popup.clone())?;
    let recorder = Recorder::spawn()?;
    let transcriber = match Transcriber::spawn(config.speech.clone()) {
        Ok(transcriber) => Some(transcriber),
        Err(error) => {
            eprintln!("reca: {error:#}");
            None
        }
    };
    let (agent_tx, mut agent_events) = mpsc::unbounded_channel();
    let current = Arc::new(Mutex::new(Origin::Desktop));
    let agent = Agent::spawn(config.agent.clone(), agent_tx, current.clone())?;
    let (discord_tx, mut discord_messages) = mpsc::unbounded_channel();
    let discord = Discord::new(
        config.discord.clone(),
        config.agent.clone(),
        transcriber.clone(),
        current,
        discord_tx,
    )?;
    discord.sync_token();
    let computer = if config.computer.enabled {
        Some(Arc::new(Computer::new(&config.computer)?))
    } else {
        None
    };

    let recording_flag = Arc::new(AtomicBool::new(false));
    let (hotkey_tx, hotkey_rx) = watch::channel(config.hotkey.clone());
    let (actions_tx, mut actions) = mpsc::unbounded_channel();
    let listener = tokio::spawn(hotkey::listen(
        hotkey_rx,
        recording_flag.clone(),
        actions_tx,
    ));

    let (levels_tx, mut levels) = mpsc::unbounded_channel();
    let (pauses_tx, mut pauses) = mpsc::unbounded_channel();
    let (transcripts_tx, mut transcripts) = mpsc::unbounded_channel();
    let (ipc_tx, mut ipc_commands) = mpsc::unbounded_channel();
    let (fired_tx, mut fired) = mpsc::unbounded_channel::<Fired>();
    let intuition = match Intuition::spawn(config.intuition.clone(), fired_tx) {
        Ok(intuition) => Some(intuition),
        Err(error) => {
            eprintln!("reca: Intuition is off: {error:#}");
            None
        }
    };
    let desktop = Desktop::new(
        config.sound.clone(),
        config.popup.accent.clone(),
        ipc_tx.clone(),
    );
    desktop.set_ask_first(config.agent.ask_before_risky);
    let context = Watcher::spawn(config.context.clone());
    let services = ipc::Services {
        computer: computer.clone(),
        intuition: intuition.clone(),
        desktop: Some(desktop.clone()),
        discord: Some(discord.clone()),
    };
    tokio::spawn(ipc::serve(_socket, ipc_tx, services));

    let mut daemon = Daemon {
        config,
        popup,
        recorder,
        transcriber,
        agent,
        computer,
        intuition,
        hotkey: hotkey_tx,
        recording_flag,
        recording: None,
        transcribing: Transcriptions::default(),
        timing: None,
        agent_busy: false,
        working_here: false,
        bubble: Bubble::default(),
        words: None,
        chimed: false,
        heard: None,
        asked: false,
        done: Vec::new(),
        reminders: Vec::new(),
        desktop,
        discord,
        context,
        levels: levels_tx,
        pauses: pauses_tx,
        transcripts: transcripts_tx,
        shown: View::hidden(),
    };
    if daemon.transcriber.is_none() {
        daemon.show_notice("Speech model missing: run `reca download-models`".into());
    }

    if let Some(error) = mistake {
        eprintln!("reca: using the last settings that worked: {error:#}");
        daemon.show_notice(format!("Settings not applied: {error:#}"));
    }

    let mut settings_file = config::Watched::new(config::modified(&config_path));
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    eprintln!(
        "reca: ready (hold {} to talk)",
        daemon.config.hotkey.keys.join(" + ")
    );

    let mut listener = listener;
    loop {
        tokio::select! {
            Some(action) = actions.recv() => daemon.hotkey_action(action).await,
            Some(level) = levels.recv() => daemon.popup.level(level),
            Some(pause) = pauses.recv() => daemon.draft(pause),
            Some((ticket, result)) = transcripts.recv() => daemon.transcribed(ticket, result),
            Some(event) = agent_events.recv() => daemon.agent_event(event).await,
            Some(fired) = fired.recv() => daemon.intuition(fired),
            Some(message) = discord_messages.recv() => daemon.discord_message(message),
            Some(()) = dismissed.recv() => {
                daemon.bubble.click(Instant::now());
                daemon.render();
            }
            Some(command) = ipc_commands.recv() => {
                if daemon.ipc(command).await {
                    break;
                }
            }
            _ = tick.tick() => {
                daemon.expire();
                daemon.watch_computer().await;
                if settings_file.changed(config::modified(&config_path)) {
                    daemon.reload();
                }
                daemon.discord.sync_token();
            }
            result = &mut listener => {
                let message = match result {
                    Ok(Ok(())) => "the hotkey listener stopped".to_owned(),
                    Ok(Err(error)) => format!("{error:#}"),
                    Err(error) => format!("the hotkey listener crashed: {error}"),
                };
                eprintln!("reca: {message}");
                daemon.show_notice(message);
                // Keep running for `reca toggle` and the agent; just don't poll it again.
                listener = tokio::spawn(std::future::pending());
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate.recv() => break,
        }
    }
    daemon.recorder.cancel();
    daemon.release_computer().await;
    daemon.popup.show(View::hidden());
    tokio::join!(
        tokio::time::sleep(Duration::from_millis(100)),
        daemon.agent.stop(),
        daemon.desktop.stop(),
        async {
            if let Some(transcriber) = &daemon.transcriber {
                transcriber.stop().await;
            }
        }
    );
    Ok(())
}

impl Daemon {
    async fn hotkey_action(&mut self, action: Action) {
        match action {
            Action::Start => self.start_recording(false).await,
            Action::Latch => {
                if let Some(recording) = &mut self.recording {
                    recording.hands_free = true;
                    self.render();
                }
            }
            Action::Cancel => self.cancel_recording(),
            Action::Stop { double_tap } => {
                if double_tap {
                    // A double tap is a gesture, not speech.
                    self.bubble.clear(Instant::now());
                    self.transcribing.cancel();
                    self.cancel_recording();
                    if self.working_here {
                        self.agent.cancel(Some(Origin::Desktop));
                        self.release_computer().await;
                    }
                } else {
                    self.finish_recording();
                }
            }
        }
    }

    async fn start_recording(&mut self, hands_free: bool) {
        if self.recording.is_some() {
            return;
        }
        self.recording = Some(Recording {
            hands_free,
            started: Instant::now(),
            context: tokio::spawn(self.context.clone().capture()),
            draft: None,
        });
        self.recording_flag.store(true, Ordering::SeqCst);
        self.render();
        if self.transcriber.is_none() {
            // Perhaps the models were downloaded since; they load meanwhile.
            let _ = self.load_speech_model();
        }
        self.wake_transcriber();
        if let Err(error) = self
            .recorder
            .start(
                &self.config.audio.device,
                self.levels.clone(),
                self.pauses.clone(),
            )
            .await
        {
            self.recording = None;
            self.recording_flag.store(false, Ordering::SeqCst);
            self.show_error(format!("Microphone: {error:#}"));
        }
    }

    /// Whisper is about to be needed.
    fn wake_transcriber(&self) {
        if let Some(transcriber) = &self.transcriber {
            transcriber.wake();
        }
    }

    /// The user stopped speaking. Often that's all they have to say, so the
    /// text can be there by the time they release the key.
    fn draft(&mut self, pause: Pause) {
        if let (Some(recording), Some(transcriber)) = (&mut self.recording, &self.transcriber)
            && pause.audio.len() <= transcribe::LONGEST
        {
            // This gives the last one up.
            recording.draft = None;
            recording.draft = Some(Draft {
                number: pause.number,
                text: transcriber.draft(pause.audio),
            });
        }
    }

    fn cancel_recording(&mut self) {
        if let Some(recording) = self.recording.take() {
            recording.context.abort();
            self.recorder.cancel();
            self.recording_flag.store(false, Ordering::SeqCst);
            self.render();
        }
    }

    fn finish_recording(&mut self) {
        let Some(recording) = self.recording.take() else {
            return;
        };
        self.recording_flag.store(false, Ordering::SeqCst);
        let held = recording.started.elapsed();
        let min = Duration::from_millis(self.config.audio.min_duration_ms);
        if held < min {
            recording.context.abort();
            self.recorder.cancel();
            self.render();
            return;
        }
        // The bubble now belongs to the new request. Until here the hotkey
        // could have been part of a shortcut (Ctrl+C), which mustn't take
        // an unread reply away.
        self.bubble.clear(Instant::now());
        let Some(transcriber) = self.transcriber.clone() else {
            recording.context.abort();
            self.recorder.cancel();
            self.show_error("Speech model missing: run `reca download-models`".into());
            return;
        };
        // While RECA works on something or has asked something, "pause" may
        // mean that.
        let alone = !self.is_busy() && !self.asked;
        let ticket = self.transcribing.started();
        self.render();
        let recorder = self.recorder.clone();
        let tail = Duration::from_millis(self.config.audio.tail_ms);
        let mut timing = Timing::new(Instant::now());
        let min_samples = (min.as_millis() as usize * SAMPLE_RATE as usize) / 1000;
        let results = self.transcripts.clone();
        let Recording { context, draft, .. } = recording;
        tokio::spawn(async move {
            let result = async {
                let recorded = recorder.stop(tail, min).await?;
                timing.recorded = Instant::now();
                if recorded.audio.len() < min_samples {
                    return Ok(String::new());
                }
                let draft = draft.filter(|draft| recorded.pause == Some(draft.number));
                if let Some(draft) = draft
                    && let Ok(Ok(text)) = draft.text.await
                {
                    timing.ahead = true;
                    return Ok(text);
                }
                transcriber.transcribe(recorded.audio).await
            }
            .await;
            timing.transcribed = Instant::now();
            let context = context.await.ok().flatten();
            let command = match &result {
                Ok(text) if alone => quick::parse(text),
                _ => None,
            };
            let done = match command {
                Some(command) => match command.run().await {
                    Ok(done) => Some(done),
                    Err(error) => {
                        eprintln!("reca: leaving it to the agent: {error:#}");
                        None
                    }
                },
                None => None,
            };
            let heard = result.map(|text| Heard {
                text,
                done,
                context,
                timing,
            });
            let _ = results.send((ticket, heard));
        });
    }

    fn transcribed(&mut self, ticket: u64, result: Result<Heard>) {
        if !self.transcribing.finished(ticket) {
            return;
        }
        match result {
            Ok(heard) if heard.text.trim().is_empty() => {}
            Ok(Heard {
                text,
                done: Some(done),
                timing,
                ..
            }) => {
                eprintln!("reca: heard: {text}");
                eprintln!(
                    "reca: did that without the agent, {} ms after the key was released: {done}",
                    timing.released.elapsed().as_millis()
                );
                self.done.push(text);
            }
            Ok(heard) => {
                eprintln!("reca: heard: {}", heard.text);
                let message = context::compose(&heard.text, heard.context.as_deref());
                let message = self.with_done(message);
                self.heard = Some((heard.text, Instant::now()));
                self.timing = Some(Timing {
                    message: message.clone(),
                    ..heard.timing
                });
                self.request(message);
            }
            Err(error) => self.show_error(format!("{error:#}")),
        }
        self.render();
    }

    /// A trigger fired: wake the agent without disturbing what's on screen
    /// (a reply stays until clicked; the spark shows while it works).
    fn intuition(&mut self, fired: Fired) {
        self.reminders.extend(fired.reminder.map(|text| Reminder {
            message: fired.message.clone(),
            text,
            overdue: Some(Instant::now() + REMINDER_PATIENCE),
        }));
        self.agent_busy = true;
        self.working_here = true;
        self.agent.send(Origin::Desktop, fired.message);
        self.render();
    }

    fn discord_message(&mut self, message: discord::Incoming) {
        match message {
            discord::Incoming::Request { user, text } => {
                self.agent_busy = true;
                self.agent.send(Origin::Discord(user), text);
            }
            discord::Incoming::Cancel { user } => self.agent.cancel(Some(Origin::Discord(user))),
            discord::Incoming::Notice(text) => {
                eprintln!("reca: {text}");
                self.show_notice(text);
            }
        }
    }

    /// Tells the agent what happened without it, or it wouldn't know what
    /// "undo that" means.
    fn with_done(&mut self, message: String) -> String {
        /// Older ones hardly matter any more.
        const LATEST: usize = 5;
        let done = std::mem::take(&mut self.done);
        if done.is_empty() {
            return message;
        }
        let latest: Vec<String> = done[done.len().saturating_sub(LATEST)..]
            .iter()
            .map(|said| format!("{said:?}"))
            .collect();
        format!(
            "{message}\nBefore this, the user said, and RECA did it without you: {}.",
            latest.join(", ")
        )
    }

    fn request(&mut self, text: String) {
        self.asked = false;
        self.bubble.clear(Instant::now());
        // Busy right away; the agent confirms shortly.
        self.agent_busy = true;
        self.working_here = true;
        self.agent.send(Origin::Desktop, text);
    }

    async fn agent_event(&mut self, event: agent::Event) {
        match &event {
            agent::Event::Reply(Origin::Desktop, _) => {
                if let Some(timing) = self.timing.take() {
                    eprintln!("reca: {}", timing.report(Instant::now()));
                }
            }
            agent::Event::Error(Origin::Desktop, _) | agent::Event::Cancelled(Origin::Desktop) => {
                self.timing = None;
            }
            agent::Event::Underway(message) => {
                if let Some(timing) = &mut self.timing
                    && timing.message == *message
                {
                    timing.underway.get_or_insert_with(Instant::now);
                }
            }
            _ => {}
        }
        match event {
            agent::Event::Busy { any, here } => {
                self.set_words(None);
                self.agent_busy = any;
                self.working_here = here;
                if !here {
                    self.heard = None;
                }
            }
            agent::Event::Reply(Origin::Discord(user), reply) => {
                self.discord.replied(user, reply);
                return;
            }
            agent::Event::Error(Origin::Discord(user), text) => {
                eprintln!("reca: agent error: {text}");
                self.discord.replied(user, Some(format!("⚠️ {text}")));
                return;
            }
            agent::Event::Cancelled(Origin::Discord(user)) => {
                self.discord.replied(user, Some("Stopped.".into()));
                return;
            }
            agent::Event::Cancelled(Origin::Desktop) => {
                self.set_words(None);
                self.reminders.clear();
            }
            agent::Event::Unreachable(reason) => {
                eprintln!("reca: can't reach Claude: {reason}");
                let text = format!("{reason} RECA keeps trying for a few minutes.");
                notify("Can't reach Claude", &text, None);
                return;
            }
            agent::Event::Underway(message) => {
                for reminder in &mut self.reminders {
                    if reminder.message == message {
                        reminder.overdue = None;
                    }
                }
                return;
            }
            agent::Event::Stopped => {
                self.release_computer().await;
                return;
            }
            agent::Event::Reply(Origin::Desktop, Some(text)) => {
                self.reminders.clear();
                self.asked = text.contains('?');
                self.chime();
                // The rest joins the words already on show, until RECA isn't
                // busy any more and the bubble takes over.
                if self.words.is_some() {
                    self.words = Some(text.clone());
                }
                self.bubble.say(Message::reply(text), Instant::now());
            }
            // No words, no sound: the chime announces a reply to read.
            agent::Event::Reply(Origin::Desktop, None) => self.reminders.clear(),
            agent::Event::Words(words) => {
                if let (Some(_), Some(timing)) = (&words, &mut self.timing) {
                    timing.words.get_or_insert_with(Instant::now);
                }
                self.set_words(words);
                if self.words.is_some() {
                    self.chime();
                }
            }
            agent::Event::Error(Origin::Desktop, text) => {
                eprintln!("reca: agent error: {text}");
                self.set_words(None);
                if self.reminders.is_empty() {
                    self.show_error(text);
                    return;
                }
                // The usage limit is reached, or the internet is gone. That's
                // no reason to miss an appointment.
                self.desktop.chime();
                for reminder in std::mem::take(&mut self.reminders) {
                    let reminder = reminder.text;
                    let text = format!("{reminder}\n\n(Claude couldn't act on it: {text})");
                    self.bubble.say(Message::reply(text), Instant::now());
                }
            }
            agent::Event::Notice(text) => {
                eprintln!("reca: {text}");
                self.show_notice(text);
                return;
            }
            agent::Event::Activity(icon) => {
                self.popup.activity(icon.unwrap_or_default());
                return;
            }
        }
        self.render();
    }

    fn set_words(&mut self, words: Option<String>) {
        self.chimed &= words.is_some();
        self.words = words;
    }

    /// Announces a reply, once: with its first words, or when it's there.
    fn chime(&mut self) {
        // It can't be read yet, and the microphone would hear it.
        if self.recording.is_none() && !std::mem::replace(&mut self.chimed, true) {
            self.desktop.chime();
        }
    }

    /// Gives control back once the agent is done with the computer: shortly
    /// after its turn ends, or after a long pause mid-turn.
    async fn watch_computer(&mut self) {
        let Some(idle) = self.computer.as_ref().and_then(|computer| computer.idle()) else {
            return;
        };
        let finished = !self.agent_busy && idle > Duration::from_millis(1500);
        if finished || idle > Duration::from_secs(20) {
            self.release_computer().await;
        }
    }

    async fn release_computer(&mut self) {
        if let Some(computer) = &self.computer {
            computer.finish().await;
        }
    }

    /// Why what was just asked didn't work.
    fn show_error(&mut self, text: String) {
        self.bubble.say(Message::error(text), Instant::now());
        self.render();
    }

    /// Something that has nothing to do with a request. It takes no reply's
    /// place.
    fn show_notice(&mut self, text: String) {
        self.bubble.notice(text, self.is_busy(), Instant::now());
        self.render();
    }

    /// The popup shows that RECA listens or works instead of any words.
    fn is_busy(&self) -> bool {
        self.recording.is_some() || self.transcribing.running > 0 || self.working_here
    }

    fn expire(&mut self) {
        let max = Duration::from_secs(self.config.audio.max_duration_s.max(1));
        if self
            .recording
            .as_ref()
            .is_some_and(|recording| recording.started.elapsed() > max)
        {
            self.finish_recording();
        }
        if self.recording.is_some() {
            self.wake_transcriber();
        }
        let read = self
            .heard
            .take_if(|(_, since)| since.elapsed() >= HEARD_VISIBLE);
        if self.bubble.expire(Instant::now()) || read.is_some() {
            self.render();
        }
        for text in overdue(&mut self.reminders, Instant::now()) {
            // The bubble shows that RECA is working.
            self.desktop.chime();
            notify("Reminder", &text, Some(0));
        }
    }

    fn reload(&mut self) {
        let config = match Config::load() {
            Ok(config) => config,
            Err(error) => {
                self.show_notice(format!("Settings not applied: {error:#}"));
                return;
            }
        };
        if config.hotkey != self.config.hotkey {
            let _ = self.hotkey.send(config.hotkey.clone());
        }
        if config.agent != self.config.agent {
            self.agent.reload(config.agent.clone());
            self.desktop.set_ask_first(config.agent.ask_before_risky);
        }
        if config.discord != self.config.discord || config.agent != self.config.agent {
            self.discord
                .set_settings(config.discord.clone(), config.agent.clone());
        }
        if config.sound != self.config.sound {
            self.desktop.set_sound(config.sound.clone());
        }
        if config.popup != self.config.popup {
            self.popup.restyle(config.popup.clone());
            self.desktop.set_accent(config.popup.accent.clone());
        }
        if config.context != self.config.context {
            self.context.set_settings(config.context.clone());
        }
        if config.intuition != self.config.intuition
            && let Some(intuition) = &self.intuition
        {
            intuition.set_settings(config.intuition.clone());
        }
        if config.computer != self.config.computer {
            self.show_notice("The new [computer] settings apply after RECA restarts".into());
        }
        config.remember();
        let speech_changed = config.speech != self.config.speech;
        self.config = config;
        if speech_changed && let Err(error) = self.load_speech_model() {
            self.show_notice(format!("{error:#}"));
        }
        eprintln!("reca: settings reloaded");
    }

    fn load_speech_model(&mut self) -> Result<()> {
        let transcriber = Transcriber::spawn(self.config.speech.clone())?;
        self.discord.set_transcriber(transcriber.clone());
        self.transcriber = Some(transcriber);
        Ok(())
    }

    /// Returns true when the daemon should quit.
    async fn ipc(&mut self, command: ipc::Command) -> bool {
        match command {
            ipc::Command::Toggle => {
                if self.recording.is_some() {
                    self.finish_recording();
                } else {
                    self.start_recording(true).await;
                }
            }
            ipc::Command::Cancel => {
                self.transcribing.cancel();
                self.cancel_recording();
                self.render();
                self.release_computer().await;
                if self.agent_busy {
                    self.agent.cancel(None);
                }
            }
            ipc::Command::Quit => return true,
            ipc::Command::Ask(text) => {
                let message = context::compose(&text, Some(&context::time_only()));
                let message = self.with_done(message);
                self.request(message);
                self.render();
            }
        }
        false
    }

    fn render(&mut self) {
        self.bubble.set_visible(!self.is_busy(), Instant::now());
        let view = if let Some(recording) = &self.recording {
            View {
                mode: Mode::Listening,
                hands_free: recording.hands_free,
                ..View::hidden()
            }
        } else if self.transcribing.running == 0
            && self.working_here
            && let Some(words) = &self.words
        {
            View {
                mode: Mode::Reply,
                text: words.clone(),
                partial: true,
                ..View::hidden()
            }
        } else if self.is_busy() {
            let heard = self.heard.as_ref().filter(|_| {
                // Not while something new is being transcribed.
                self.config.popup.show_heard && self.transcribing.running == 0
            });
            View {
                mode: Mode::Working,
                text: heard.map(|(text, _)| text.clone()).unwrap_or_default(),
                ..View::hidden()
            }
        } else if let Some(message) = self.bubble.current() {
            View {
                mode: if message.error {
                    Mode::Error
                } else {
                    Mode::Reply
                },
                text: message.text.clone(),
                ..View::hidden()
            }
        } else {
            View::hidden()
        };
        if view != self.shown {
            self.shown = view.clone();
            self.popup.show(view);
        }
    }
}

/// Tells the user something while the bubble shows that RECA is working.
fn notify(title: &str, text: &str, seconds: Option<u32>) {
    let notification = json!({"title": title, "body": text, "timeout_seconds": seconds});
    tokio::spawn(async move {
        if let Err(error) = media::notify(&notification).await {
            eprintln!("reca: could not show a notification: {error:#}");
        }
    });
}

/// Used by `reca download-models`.
pub fn download_models(model: &str) -> Result<()> {
    let dir = config::data_dir()?.join("models");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let files = [
        (
            format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-{model}.bin"),
            format!("ggml-{model}.bin"),
        ),
        (
            "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v5.1.2.bin"
                .into(),
            "ggml-silero-v5.1.2.bin".into(),
        ),
    ];
    for (url, name) in files {
        let name_only = name.trim_start_matches("ggml-").trim_end_matches(".bin");
        if let Some(existing) = Config::resolve_model(name_only) {
            println!("already present: {}", existing.display());
            continue;
        }
        let target = dir.join(&name);
        let partial = dir.join(format!("{name}.part"));
        println!("downloading {url}");
        let status = std::process::Command::new("curl")
            .args(["-fL", "--progress-bar", "-o"])
            .arg(&partial)
            .arg(&url)
            .status()
            .context("could not run curl")?;
        if !status.success() {
            let _ = std::fs::remove_file(&partial);
            anyhow::bail!("downloading {url} failed");
        }
        std::fs::rename(&partial, &target)?;
        println!("saved: {}", target.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: &str) -> Message {
        Message::reply(text.into())
    }

    fn shown(bubble: &mut Bubble) -> &str {
        bubble.current().as_ref().map_or("", |m| m.text.as_str())
    }

    #[test]
    fn the_log_says_what_took_how_long() {
        let released = Instant::now();
        let after = |ms| released + Duration::from_millis(ms);
        let mut timing = Timing {
            recorded: after(40),
            transcribed: after(260),
            ..Timing::new(released)
        };
        assert_eq!(
            timing.report(after(1500)),
            "answered 1500 ms after the key was released: recording's end 40 ms, \
             Whisper 220 ms, Claude 1240 ms"
        );
        timing.underway = Some(after(1160));
        timing.ahead = true;
        assert!(
            timing
                .report(after(1500))
                .contains("Whisper 220 ms (begun earlier),")
        );
        assert!(
            timing
                .report(after(1500))
                .ends_with("Claude 1240 ms (first sign after 900 ms)")
        );
        timing.words = Some(after(1200));
        assert!(
            timing
                .report(after(1500))
                .ends_with("(first sign after 900 ms, first words after 940 ms)")
        );
        timing.underway = Some(after(1490));
        assert!(
            timing
                .report(after(1500))
                .ends_with("(first words after 940 ms)")
        );
    }

    #[test]
    fn a_cancelled_transcription_leads_nowhere() {
        let mut transcribing = Transcriptions::default();
        let (first, second) = (transcribing.started(), transcribing.started());
        assert!(transcribing.finished(first));
        assert_eq!(transcribing.running, 1);
        transcribing.cancel();
        assert_eq!(transcribing.running, 0);
        // What's said next counts, the late result before it doesn't.
        let third = transcribing.started();
        assert!(!transcribing.finished(second));
        assert_eq!(transcribing.running, 1);
        assert!(transcribing.finished(third));
        assert_eq!(transcribing.running, 0);
    }

    /// Lets the bubble be on screen, or not, for some seconds. Returns after
    /// how many something ran out.
    fn pass(bubble: &mut Bubble, now: &mut Instant, visible: bool, seconds: u64) -> Option<u64> {
        bubble.set_visible(visible, *now);
        (1..=seconds).find(|_| {
            *now += Duration::from_secs(1);
            bubble.expire(*now)
        })
    }

    #[test]
    fn notices_wait_until_they_can_be_seen() {
        let (mut bubble, mut now) = (Bubble::default(), Instant::now());
        // It comes while RECA works, which takes a minute.
        bubble.notice("fast mode is off".into(), true, now);
        assert_eq!(pass(&mut bubble, &mut now, false, 60), None);
        // The reply goes first and stays until it's clicked.
        bubble.say(reply("done"), now);
        assert_eq!(pass(&mut bubble, &mut now, true, 30), None);
        assert_eq!(shown(&mut bubble), "done");
        bubble.click(now);
        assert_eq!(shown(&mut bubble), "fast mode is off");
        let over = pass(&mut bubble, &mut now, true, 30);
        assert_eq!(over, Some(ERROR_VISIBLE.as_secs()));
        assert_eq!(shown(&mut bubble), "");
    }

    #[test]
    fn unread_replies_return_after_newer_ones() {
        let (mut bubble, mut now) = (Bubble::default(), Instant::now());
        // Two reminders while the user is away, one of them again and again.
        for text in ["call mom", "stretch", "stretch", "stretch"] {
            bubble.say(reply(text), now);
            pass(&mut bubble, &mut now, true, 60);
        }
        bubble.say(Message::error("Limit reached".into()), now);
        assert!(pass(&mut bubble, &mut now, true, 30).is_some());
        for text in ["stretch", "call mom", ""] {
            assert_eq!(shown(&mut bubble), text);
            pass(&mut bubble, &mut now, true, 1);
            bubble.click(now);
        }
        // Speaking to RECA means they've been seen.
        for text in ["a", "b"] {
            bubble.say(reply(text), now);
            pass(&mut bubble, &mut now, true, 1);
        }
        bubble.clear(now);
        assert_eq!(shown(&mut bubble), "");
        for number in 0..30 {
            bubble.say(reply(&number.to_string()), now);
        }
        assert_eq!(bubble.unread.len(), MAX_UNREAD);
        pass(&mut bubble, &mut now, true, 1);
        bubble.click(now);
        assert_eq!(shown(&mut bubble), "28");
    }

    #[test]
    fn a_reply_that_comes_while_the_user_speaks_is_shown_later() {
        let (mut bubble, mut now) = (Bubble::default(), Instant::now());
        bubble.say(reply("old"), now);
        pass(&mut bubble, &mut now, true, 5);
        // They start speaking, the first task ends, and they stop.
        pass(&mut bubble, &mut now, false, 2);
        bubble.say(reply("first"), now);
        pass(&mut bubble, &mut now, false, 3);
        bubble.clear(now);
        assert_eq!(shown(&mut bubble), "");
        pass(&mut bubble, &mut now, false, 10);
        bubble.say(reply("second"), now);
        pass(&mut bubble, &mut now, true, 5);
        assert_eq!(shown(&mut bubble), "second");
        bubble.click(now);
        assert_eq!(shown(&mut bubble), "first");
        // The second half of a double click isn't for this one.
        bubble.set_visible(true, now);
        bubble.click(now + Duration::from_millis(150));
        assert_eq!(shown(&mut bubble), "first");
        bubble.click(now + Duration::from_secs(1));
        // They had seen the one before when they spoke.
        assert_eq!(shown(&mut bubble), "");

        // What went wrong meanwhile comes up as well, for its few seconds.
        pass(&mut bubble, &mut now, false, 1);
        for text in ["one", "two", "third"] {
            bubble.say(Message::error("Claude Code stopped".into()), now);
            bubble.say(reply(text), now);
        }
        pass(&mut bubble, &mut now, true, 5);
        bubble.click(now);
        assert_eq!(shown(&mut bubble), "Claude Code stopped");
        assert!(pass(&mut bubble, &mut now, true, 30).is_some());
        assert_eq!(shown(&mut bubble), "two");
        assert_eq!(bubble.unread.len(), 1);
    }

    #[test]
    fn an_unseen_reply_comes_up_after_a_silent_one() {
        let (mut bubble, mut now) = (Bubble::default(), Instant::now());
        bubble.say(reply("unseen"), now);
        bubble.clear(now);
        pass(&mut bubble, &mut now, false, 5);
        assert_eq!(shown(&mut bubble), "");
        // What was asked last needed no answer.
        pass(&mut bubble, &mut now, true, 1);
        assert_eq!(shown(&mut bubble), "unseen");
        bubble.clear(now);
        pass(&mut bubble, &mut now, true, 1);
        assert_eq!(shown(&mut bubble), "");
    }

    #[test]
    fn overdue_reminders_are_told_once() {
        let now = Instant::now();
        let reminder = |text: &str, overdue| Reminder {
            message: String::new(),
            text: text.into(),
            overdue,
        };
        let later = now + Duration::from_secs(5);
        let mut reminders = [
            reminder("tea", Some(now)),
            reminder("Claude is on it", None),
            reminder("call mom", Some(later)),
        ];
        assert_eq!(overdue(&mut reminders, now), ["tea"]);
        assert_eq!(overdue(&mut reminders, now), [""; 0]);
        assert_eq!(overdue(&mut reminders, later), ["call mom"]);
    }

    #[test]
    fn notices_take_no_replys_place() {
        let (mut bubble, mut now) = (Bubble::default(), Instant::now());
        bubble.say(reply("unread"), now);
        bubble.notice("settings not applied".into(), false, now);
        assert_eq!(shown(&mut bubble), "settings not applied");
        assert!(pass(&mut bubble, &mut now, true, 30).is_some());
        assert_eq!(shown(&mut bubble), "unread");
        // A newer reply doesn't wait for a notice.
        bubble.notice("again".into(), false, now);
        bubble.say(reply("new"), now);
        assert_eq!(shown(&mut bubble), "new");
    }
}
