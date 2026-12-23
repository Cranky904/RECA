//! The running assistant: hotkey → microphone → Whisper → Claude Code, with
//! the popup showing what is happening.

use crate::{
    agent::{self, Agent, Origin},
    audio::{Recorder, SAMPLE_RATE},
    computer::Computer,
    config::{self, Config},
    context::{self, Watcher},
    desktop::Desktop,
    discord::{self, Discord},
    hotkey::{self, Action},
    intuition::{Fired, Intuition},
    ipc,
    popup::{Mode, Popup, View},
    transcribe::Transcriber,
    windows,
};
use anyhow::{Context, Result};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

const ERROR_VISIBLE: Duration = Duration::from_secs(8);
/// More covered replies than this are too many to click through.
const MAX_UNREAD: usize = 10;

struct Recording {
    hands_free: bool,
    started: Instant,
    /// What the user was looking at when they started speaking.
    context: tokio::task::JoinHandle<Option<String>>,
}

/// A finished transcription and the context captured when it started.
struct Heard {
    text: String,
    context: Option<String>,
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
}

impl Message {
    fn error(text: String) -> Self {
        Self {
            error: true,
            text,
            left: Some(ERROR_VISIBLE),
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
    /// When the bubble was last seen on screen: time only counts then.
    seen: Option<Instant>,
}

impl Bubble {
    /// A new reply or error comes before everything else.
    fn say(&mut self, message: Message) {
        if let Some(old) = self.message.take()
            && old.left.is_none()
            && old.text != message.text
        {
            self.unread.push(old);
            if self.unread.len() > MAX_UNREAD {
                self.unread.remove(0);
            }
        }
        self.message = Some(message);
        self.notice_first = false;
    }

    /// What's on show was clicked away, or its time is up.
    fn dismiss(&mut self) {
        *self.current() = None;
        if self.message.is_none() {
            self.message = self.unread.pop();
        }
    }

    /// The user asks for something new, so they've seen what there was.
    fn clear(&mut self) {
        self.message = None;
        self.unread.clear();
    }

    fn notice(&mut self, text: String, busy: bool) {
        self.notice = Some(Message::error(text));
        self.notice_first = !busy;
    }

    fn current(&mut self) -> &mut Option<Message> {
        if self.notice.is_some() && (self.notice_first || self.message.is_none()) {
            &mut self.notice
        } else {
            &mut self.message
        }
    }

    /// Counts down while `visible`; true when something ran out.
    fn tick(&mut self, visible: bool, now: Instant) -> bool {
        let seen = std::mem::replace(&mut self.seen, visible.then_some(now));
        let (true, Some(seen)) = (visible, seen) else {
            return false;
        };
        let current = self.current();
        let Some(left) = current.as_mut().and_then(|message| message.left.as_mut()) else {
            return false;
        };
        *left = left.saturating_sub(now.duration_since(seen));
        let over = left.is_zero();
        if over {
            self.dismiss();
        }
        over
    }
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
    /// The agent is working, for anyone.
    agent_busy: bool,
    /// It's working on something asked at this computer. Requests from
    /// Discord don't show here.
    working_here: bool,
    bubble: Bubble,
    /// Reminders the agent was told about and hasn't answered yet.
    reminders: Vec<String>,
    desktop: Desktop,
    discord: Discord,
    context: Watcher,
    levels: mpsc::UnboundedSender<f32>,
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
    let config = Config::load()?;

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
        agent_busy: false,
        working_here: false,
        bubble: Bubble::default(),
        reminders: Vec::new(),
        desktop,
        discord,
        context,
        levels: levels_tx,
        transcripts: transcripts_tx,
        shown: View::hidden(),
    };
    if daemon.transcriber.is_none() {
        daemon.show_notice("Speech model missing: run `reca download-models`".into());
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
            Some((ticket, result)) = transcripts.recv() => daemon.transcribed(ticket, result),
            Some(event) = agent_events.recv() => daemon.agent_event(event).await,
            Some(fired) = fired.recv() => daemon.intuition(fired),
            Some(message) = discord_messages.recv() => daemon.discord_message(message),
            Some(()) = dismissed.recv() => {
                daemon.bubble.dismiss();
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
                    self.bubble.clear();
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
        });
        self.recording_flag.store(true, Ordering::SeqCst);
        self.render();
        if self.transcriber.is_none() {
            // Perhaps the models were downloaded since; they load meanwhile.
            let _ = self.load_speech_model();
        }
        if let Err(error) = self
            .recorder
            .start(&self.config.audio.device, self.levels.clone())
            .await
        {
            self.recording = None;
            self.recording_flag.store(false, Ordering::SeqCst);
            self.show_error(format!("Microphone: {error:#}"));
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
        self.bubble.clear();
        let Some(transcriber) = self.transcriber.clone() else {
            recording.context.abort();
            self.recorder.cancel();
            self.show_error("Speech model missing: run `reca download-models`".into());
            return;
        };
        let ticket = self.transcribing.started();
        self.render();
        let recorder = self.recorder.clone();
        let tail = Duration::from_millis(self.config.audio.tail_ms);
        let min_samples = (min.as_millis() as usize * SAMPLE_RATE as usize) / 1000;
        let results = self.transcripts.clone();
        let context = recording.context;
        tokio::spawn(async move {
            let result = async {
                let audio = recorder.stop(tail).await?;
                if audio.len() < min_samples {
                    return Ok(String::new());
                }
                transcriber.transcribe(audio).await
            }
            .await;
            let context = context.await.ok().flatten();
            let _ = results.send((ticket, result.map(|text| Heard { text, context })));
        });
    }

    fn transcribed(&mut self, ticket: u64, result: Result<Heard>) {
        if !self.transcribing.finished(ticket) {
            return;
        }
        match result {
            Ok(heard) if heard.text.trim().is_empty() => {}
            Ok(heard) => {
                eprintln!("reca: heard: {}", heard.text);
                self.request(context::compose(&heard.text, heard.context.as_deref()));
            }
            Err(error) => self.show_error(format!("{error:#}")),
        }
        self.render();
    }

    /// A trigger fired: wake the agent without disturbing what's on screen
    /// (a reply stays until clicked; the spark shows while it works).
    fn intuition(&mut self, fired: Fired) {
        self.reminders.extend(fired.reminder);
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

    fn request(&mut self, text: String) {
        self.bubble.clear();
        // Busy right away; the agent confirms shortly.
        self.agent_busy = true;
        self.working_here = true;
        self.agent.send(Origin::Desktop, text);
    }

    async fn agent_event(&mut self, event: agent::Event) {
        match event {
            agent::Event::Busy { any, here } => {
                self.agent_busy = any;
                self.working_here = here;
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
            agent::Event::Cancelled(Origin::Desktop) => self.reminders.clear(),
            agent::Event::Stopped => {
                self.release_computer().await;
                return;
            }
            agent::Event::Reply(Origin::Desktop, Some(text)) => {
                self.reminders.clear();
                self.desktop.chime();
                self.bubble.say(Message {
                    error: false,
                    text,
                    left: None,
                })
            }
            // No words, no sound: the chime announces a reply to read.
            agent::Event::Reply(Origin::Desktop, None) => self.reminders.clear(),
            agent::Event::Error(Origin::Desktop, text) => {
                eprintln!("reca: agent error: {text}");
                if self.reminders.is_empty() {
                    self.show_error(text);
                    return;
                }
                // The usage limit is reached, or the internet is gone. That's
                // no reason to miss an appointment.
                self.desktop.chime();
                for reminder in std::mem::take(&mut self.reminders) {
                    self.bubble.say(Message {
                        error: false,
                        text: format!("{reminder}\n\n(Claude couldn't act on it: {text})"),
                        left: None,
                    });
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
        self.bubble.say(Message::error(text));
        self.render();
    }

    /// Something that has nothing to do with a request. It takes no reply's
    /// place.
    fn show_notice(&mut self, text: String) {
        self.bubble.notice(text, self.is_busy());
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
        if self.bubble.tick(!self.is_busy(), Instant::now()) {
            self.render();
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
                self.request(text);
                self.render();
            }
        }
        false
    }

    fn render(&mut self) {
        let view = if let Some(recording) = &self.recording {
            View {
                mode: Mode::Listening,
                text: String::new(),
                hands_free: recording.hands_free,
            }
        } else if self.transcribing.running > 0 || self.working_here {
            View {
                mode: Mode::Working,
                text: String::new(),
                hands_free: false,
            }
        } else if let Some(message) = self.bubble.current() {
            View {
                mode: if message.error {
                    Mode::Error
                } else {
                    Mode::Reply
                },
                text: message.text.clone(),
                hands_free: false,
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
        Message {
            error: false,
            text: text.into(),
            left: None,
        }
    }

    fn shown(bubble: &mut Bubble) -> &str {
        bubble.current().as_ref().map_or("", |m| m.text.as_str())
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

    #[test]
    fn notices_wait_until_they_can_be_seen() {
        let mut bubble = Bubble::default();
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        // It comes while RECA works, which takes a minute.
        bubble.notice("fast mode is off".into(), true);
        for second in 0..60 {
            assert!(!bubble.tick(false, at(second)));
        }
        // The reply goes first and stays until it's clicked.
        bubble.say(reply("done"));
        for second in 60..90 {
            assert!(!bubble.tick(true, at(second)));
        }
        assert_eq!(shown(&mut bubble), "done");
        bubble.dismiss();
        assert_eq!(shown(&mut bubble), "fast mode is off");
        let over = (90..120).find(|second| bubble.tick(true, at(*second)));
        assert_eq!(over, Some(89 + ERROR_VISIBLE.as_secs()));
        assert_eq!(shown(&mut bubble), "");
    }

    #[test]
    fn unread_replies_return_after_newer_ones() {
        let mut bubble = Bubble::default();
        // Two reminders while the user is away, one of them again and again.
        for text in ["call mom", "stretch", "stretch", "stretch"] {
            bubble.say(reply(text));
        }
        bubble.say(Message::error("Limit reached".into()));
        let start = Instant::now();
        bubble.tick(true, start);
        assert!(bubble.tick(true, start + ERROR_VISIBLE));
        for text in ["stretch", "call mom", ""] {
            assert_eq!(shown(&mut bubble), text);
            bubble.dismiss();
        }
        // Speaking to RECA means they've been seen.
        bubble.say(reply("a"));
        bubble.say(reply("b"));
        bubble.clear();
        assert_eq!(shown(&mut bubble), "");
        for number in 0..30 {
            bubble.say(reply(&number.to_string()));
        }
        assert_eq!(bubble.unread.len(), MAX_UNREAD);
        bubble.dismiss();
        assert_eq!(shown(&mut bubble), "28");
    }

    #[test]
    fn notices_take_no_replys_place() {
        let mut bubble = Bubble::default();
        let start = Instant::now();
        bubble.say(reply("unread"));
        bubble.notice("settings not applied".into(), false);
        assert_eq!(shown(&mut bubble), "settings not applied");
        bubble.tick(true, start);
        assert!(bubble.tick(true, start + ERROR_VISIBLE));
        assert_eq!(shown(&mut bubble), "unread");
        // A newer reply doesn't wait for a notice.
        bubble.notice("again".into(), false);
        bubble.say(reply("new"));
        assert_eq!(shown(&mut bubble), "new");
    }
}
