//! Desktop services the daemon owns for the agent's tools: things that must
//! outlive a single tool call or the agent's process group (clipboard
//! contents, music playback, floating panels).

use crate::{
    clipboard, config, ipc,
    panels::Panels,
    sound::{self, Score},
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::{process::Child, sync::mpsc};

#[derive(Clone)]
pub struct Desktop {
    sound: Arc<Mutex<config::Sound>>,
    music: Arc<tokio::sync::Mutex<Option<Child>>>,
    panels: Panels,
}

impl Desktop {
    pub fn new(
        sound: config::Sound,
        accent: String,
        commands: mpsc::UnboundedSender<ipc::Command>,
    ) -> Self {
        Self {
            sound: Arc::new(Mutex::new(sound)),
            music: Arc::new(tokio::sync::Mutex::new(None)),
            panels: Panels::new(commands, accent),
        }
    }

    pub fn set_accent(&self, accent: String) {
        self.panels.set_accent(accent);
    }

    pub fn set_ask_first(&self, ask_first: bool) {
        self.panels.set_ask_first(ask_first);
    }

    pub fn set_sound(&self, settings: config::Sound) {
        if let Ok(mut sound) = self.sound.lock() {
            *sound = settings;
        }
    }

    /// Called before RECA exits.
    pub async fn stop(&self) {
        self.panels.stop().await;
    }

    fn sound_settings(&self) -> config::Sound {
        self.sound
            .lock()
            .map(|sound| sound.clone())
            .unwrap_or_default()
    }

    pub fn chime(&self) {
        sound::chime(&self.sound_settings());
    }

    pub async fn handle(&self, request: &Value, caller: &ipc::Caller) -> Result<Value> {
        match request["op"].as_str().unwrap_or_default() {
            "clipboard_set" => {
                let file = request["file"].as_str().map(config::expand_home);
                let message = clipboard::set(
                    request["text"].as_str(),
                    file.as_deref(),
                    request["mime"].as_str(),
                )
                .await?;
                Ok(json!({"message": message}))
            }
            "music" => self.music(request, caller).await,
            "stop_sound" => {
                let stopped = match self.music.lock().await.take() {
                    Some(mut child) => child.try_wait().ok().flatten().is_none(),
                    None => false,
                };
                Ok(json!({"stopped": stopped}))
            }
            "panel_show" => self.panels.show(request, caller).await,
            "panel_close" => {
                self.panels
                    .close(
                        request["id"]
                            .as_str()
                            .context("id is required (or \"all\")")?,
                    )
                    .await
            }
            "panel_list" => Ok(self.panels.list().await),
            "status" => {
                let playing = {
                    let mut music = self.music.lock().await;
                    match music.as_mut() {
                        Some(child) => child.try_wait().ok().flatten().is_none(),
                        None => false,
                    }
                };
                Ok(json!({"music_playing": playing, "panels": self.panels.count().await}))
            }
            other => bail!("unknown desktop operation {other:?}"),
        }
    }

    async fn music(&self, request: &Value, caller: &ipc::Caller) -> Result<Value> {
        let score = Score::parse(&request["score"])?;
        let settings = self.sound_settings();
        let soundfont = sound::soundfont(&settings)?;
        let dir = config::runtime_dir().join("reca-music");
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let midi = dir.join("score.mid");
        let wav = dir.join("score.wav");
        std::fs::write(&midi, score.to_midi())
            .with_context(|| format!("writing {}", midi.display()))?;
        // Not over the file that may still be playing.
        let rendered = dir.join("next.wav");
        tokio::select! {
            result = sound::render(&midi, &rendered, &soundfont) => result?,
            () = caller.gone() => bail!("the task was cancelled while the music was rendered"),
        }
        std::fs::rename(&rendered, &wav).with_context(|| format!("saving {}", wav.display()))?;

        let mut saved = None;
        if let Some(target) = request["save_as"].as_str().filter(|t| !t.trim().is_empty()) {
            let target = config::expand_home(target.trim());
            let source = match target
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_lowercase)
                .as_deref()
            {
                Some("mid" | "midi") => &midi,
                Some("wav") => &wav,
                _ => bail!("save_as must end in .mid or .wav"),
            };
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            std::fs::copy(source, &target)
                .with_context(|| format!("saving {}", target.display()))?;
            saved = Some(target.display().to_string());
        }

        let play = request["play"].as_bool().unwrap_or(true);
        if play {
            let mut music = self.music.lock().await;
            *music = None; // Stops what was playing.
            *music = Some(sound::play_file(&wav, settings.music_volume)?);
        }
        Ok(json!({
            "seconds": (score.seconds() * 10.0).round() / 10.0,
            "playing": play,
            "saved": saved,
            "soundfont": soundfont_name(&soundfont),
        }))
    }
}

fn soundfont_name(path: &PathBuf) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}
