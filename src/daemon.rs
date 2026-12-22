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
    intuition::Intuition,
    ipc,
    popup::{Mode, Popup, View},
    transcribe::Transcriber,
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

struct Message {
    error: bool,
    text: String,
    expires: Option<Instant>,
}

struct Daemon {
    config: Config,
    popup: Popup,
    recorder: Recorder,
    transcriber: Option<Transcriber>,
    agent: Agent,
    computer: Option<Arc<Computer>>,
    hotkey: watch::Sender<config::Hotkey>,
    recording_flag: Arc<AtomicBool>,
    recording: Option<Recording>,
    transcribing: usize,
    /// The agent is working, for anyone.
    agent_busy: bool,
    /// It's working on something asked at this computer. Requests from
    /// Discord don't show here.
    working_here: bool,
    message: Option<Message>,
    /// The user is waiting on a request they made (spoken or `reca ask`),
    /// so its end gets the chime even when the reply is silent.
    user_waiting: bool,
    desktop: Desktop,
    discord: Discord,
    context: Watcher,
    levels: mpsc::UnboundedSender<f32>,
    transcripts: mpsc::UnboundedSender<Result<Heard>>,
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
    let (fired_tx, mut fired) = mpsc::unbounded_channel::<String>();
    let intuition = if config.intuition.enabled {
        match Intuition::spawn(config.intuition.clone(), fired_tx) {
            Ok(intuition) => Some(intuition),
            Err(error) => {
                eprintln!("reca: Intuition is off: {error:#}");
                None
            }
        }
    } else {
        None
    };
    let desktop = Desktop::new(
        config.sound.clone(),
        config.popup.accent.clone(),
        ipc_tx.clone(),
    );
    let context = Watcher::spawn(config.context.clone());
    let services = ipc::Services {
        computer: computer.clone(),
        intuition,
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
        hotkey: hotkey_tx,
        recording_flag,
        recording: None,
        transcribing: 0,
        agent_busy: false,
        working_here: false,
        message: None,
        user_waiting: false,
        desktop,
        discord,
        context,
        levels: levels_tx,
        transcripts: transcripts_tx,
        shown: View::hidden(),
    };
    if daemon.transcriber.is_none() {
        daemon.show_error("Speech model missing: run `reca download-models`".into());
    }

    let mut config_modified = config::modified(&config_path);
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
            Some(result) = transcripts.recv() => daemon.transcribed(result),
            Some(event) = agent_events.recv() => daemon.agent_event(event),
            Some(message) = fired.recv() => daemon.intuition(message),
            Some(message) = discord_messages.recv() => daemon.discord_message(message),
            Some(()) = dismissed.recv() => {
                daemon.message = None;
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
                let modified = config::modified(&config_path);
                if modified != config_modified {
                    config_modified = modified;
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
                daemon.show_error(message);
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
    tokio::time::sleep(Duration::from_millis(100)).await;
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
                    self.cancel_recording();
                    if self.working_here {
                        self.agent.cancel(Some(Origin::Desktop));
                        self.user_waiting = false;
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
        // The bubble now belongs to the new request.
        self.message = None;
        self.recording = Some(Recording {
            hands_free,
            started: Instant::now(),
            context: tokio::spawn(self.context.clone().capture()),
        });
        self.recording_flag.store(true, Ordering::SeqCst);
        self.render();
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
        let Some(transcriber) = self.transcriber.clone() else {
            recording.context.abort();
            self.recorder.cancel();
            self.show_error("Speech model missing: run `reca download-models`".into());
            return;
        };
        self.transcribing += 1;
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
            let _ = results.send(result.map(|text| Heard { text, context }));
        });
    }

    fn transcribed(&mut self, result: Result<Heard>) {
        self.transcribing = self.transcribing.saturating_sub(1);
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
    fn intuition(&mut self, message: String) {
        self.agent_busy = true;
        self.working_here = true;
        self.agent.send(Origin::Desktop, message);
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
                self.show_error(text);
            }
        }
    }

    fn request(&mut self, text: String) {
        self.message = None;
        self.user_waiting = true;
        // Busy right away; the agent confirms shortly.
        self.agent_busy = true;
        self.working_here = true;
        self.agent.send(Origin::Desktop, text);
    }

    fn agent_event(&mut self, event: agent::Event) {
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
            agent::Event::Cancelled(Origin::Desktop) => {}
            agent::Event::Reply(Origin::Desktop, Some(text)) => {
                self.user_waiting = false;
                self.desktop.chime();
                self.message = Some(Message {
                    error: false,
                    text,
                    expires: None,
                })
            }
            agent::Event::Reply(Origin::Desktop, None) => {
                // A silent trigger run stays silent; a request the user
                // made still says it's done.
                if std::mem::take(&mut self.user_waiting) {
                    self.desktop.chime();
                }
            }
            agent::Event::Error(Origin::Desktop, text) => {
                self.user_waiting = false;
                eprintln!("reca: agent error: {text}");
                self.show_error(text);
                return;
            }
            agent::Event::Notice(text) => {
                eprintln!("reca: {text}");
                self.show_error(text);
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

    fn show_error(&mut self, text: String) {
        self.message = Some(Message {
            error: true,
            text,
            expires: Some(Instant::now() + ERROR_VISIBLE),
        });
        self.render();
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
        if self
            .message
            .as_ref()
            .and_then(|message| message.expires)
            .is_some_and(|expires| Instant::now() >= expires)
        {
            self.message = None;
            self.render();
        }
    }

    fn reload(&mut self) {
        let config = match Config::load() {
            Ok(config) => config,
            Err(error) => {
                self.show_error(format!("Settings not applied: {error:#}"));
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
        if config.speech != self.config.speech {
            match Transcriber::spawn(config.speech.clone()) {
                Ok(transcriber) => {
                    self.discord.set_transcriber(transcriber.clone());
                    self.transcriber = Some(transcriber);
                }
                Err(error) => self.show_error(format!("{error:#}")),
            }
        }
        self.config = config;
        eprintln!("reca: settings reloaded");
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
                self.cancel_recording();
                self.release_computer().await;
                if self.agent_busy {
                    self.agent.cancel(None);
                    self.user_waiting = false;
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
        } else if self.transcribing > 0 || self.working_here {
            View {
                mode: Mode::Working,
                text: String::new(),
                hands_free: false,
            }
        } else if let Some(message) = &self.message {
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
