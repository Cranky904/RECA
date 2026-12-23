//! Desktop services the daemon owns for the agent's tools: things that must
//! outlive a single tool call or the agent's process group (clipboard
//! contents, music playback, floating panels).

use crate::{
    clipboard, config, ipc,
    panels::Panels,
    sound::{self, Score},
};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};
use tokio::{process::Child, sync::mpsc, task::JoinHandle};

/// Music on its way to the speakers. Its file is in memory and large (10 MB a
/// minute), so it goes as soon as it's not needed any more.
struct Music {
    player: JoinHandle<()>,
    wav: PathBuf,
}

impl Music {
    fn new(mut child: Child, wav: PathBuf) -> Self {
        let played = wav.clone();
        let player = tokio::spawn(async move {
            let _ = child.wait().await;
            let _ = std::fs::remove_file(played);
        });
        Self { player, wav }
    }

    fn is_playing(&self) -> bool {
        !self.player.is_finished()
    }
}

/// Dropping it stops the music.
impl Drop for Music {
    fn drop(&mut self) {
        self.player.abort();
        let _ = std::fs::remove_file(&self.wav);
    }
}

#[derive(Clone)]
pub struct Desktop {
    sound: Arc<Mutex<config::Sound>>,
    music: Arc<tokio::sync::Mutex<Option<Music>>>,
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
                let music = self.music.lock().await.take();
                let stopped = music.is_some_and(|music| music.is_playing());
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
                let music = self.music.lock().await;
                let playing = music.as_ref().is_some_and(Music::is_playing);
                drop(music);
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
        // Not over the file that may still be playing.
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let wav = dir.join(format!("score-{count}.wav"));
        std::fs::write(&midi, score.to_midi())
            .with_context(|| format!("writing {}", midi.display()))?;
        let rendered = tokio::select! {
            result = sound::render(&midi, &wav, &soundfont) => result,
            () = caller.gone() => Err(anyhow!("the task was cancelled while the music was rendered")),
        };
        let done = match rendered {
            Ok(()) => {
                self.use_music(request, &score, &midi, &wav, &settings)
                    .await
            }
            Err(error) => Err(error),
        };
        if !matches!(&done, Ok(result) if result["playing"] == true) {
            let _ = std::fs::remove_file(&wav);
        }
        let mut result = done?;
        result["soundfont"] = json!(soundfont_name(&soundfont));
        Ok(result)
    }

    /// Saves and plays what was rendered, as asked for.
    async fn use_music(
        &self,
        request: &Value,
        score: &Score,
        midi: &Path,
        wav: &Path,
        settings: &config::Sound,
    ) -> Result<Value> {
        let mut saved = None;
        if let Some(target) = request["save_as"].as_str().filter(|t| !t.trim().is_empty()) {
            let target = config::expand_home(target.trim());
            let source = match target
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_lowercase)
                .as_deref()
            {
                Some("mid" | "midi") => midi,
                Some("wav") => wav,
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
            let player = sound::play_file(wav, settings.music_volume)?;
            *music = Some(Music::new(player, wav.to_owned()));
        }
        Ok(json!({
            "seconds": (score.seconds() * 10.0).round() / 10.0,
            "playing": play,
            "saved": saved,
        }))
    }
}

fn soundfont_name(path: &PathBuf) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn music_leaves_no_file_behind() {
        let path = |name: &str| {
            let path = std::env::temp_dir().join(format!("reca-{name}-{}.wav", std::process::id()));
            std::fs::write(&path, "la la").unwrap();
            path
        };
        let play = |seconds: &str| {
            let mut player = tokio::process::Command::new("sleep");
            player.arg(seconds).kill_on_drop(true).spawn().unwrap()
        };
        let (short, long) = (path("short"), path("long"));
        let music = Music::new(play("0.1"), short.clone());
        assert!(music.is_playing() && short.exists());
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(!music.is_playing() && !short.exists());
        // Stopped, or replaced by something else.
        drop(Music::new(play("30"), long.clone()));
        assert!(!long.exists());
    }
}
