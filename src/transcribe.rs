//! Speech to text with whisper.cpp. The model is loaded once, on the GPU when
//! available, and stays resident while RECA runs so each request only pays
//! for inference.

use crate::{
    audio::SAMPLE_RATE,
    config::{Config, Speech},
};
use anyhow::{Context, Result, anyhow, bail};
use std::{sync::mpsc as std_mpsc, time::Instant};
use tokio::sync::oneshot;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
    WhisperVadParams,
};

struct Job {
    audio: Vec<f32>,
    reply: oneshot::Sender<Result<String>>,
}

#[derive(Clone)]
pub struct Transcriber {
    jobs: std_mpsc::Sender<Job>,
}

impl Transcriber {
    /// Starts loading the model in the background; requests made before it is
    /// ready wait for it.
    pub fn spawn(config: Speech) -> Result<Self> {
        let model = Config::resolve_model(&config.model).with_context(|| {
            format!(
                "speech model {:?} not found in {}; run `reca download-models`",
                config.model,
                Config::model_dirs()
                    .iter()
                    .map(|dir| dir.display().to_string())
                    .collect::<Vec<_>>()
                    .join(" or ")
            )
        })?;
        let vad = if config.vad.trim().is_empty() {
            None
        } else {
            let found = Config::resolve_model(&config.vad);
            if found.is_none() {
                eprintln!(
                    "reca: VAD model {:?} not found; continuing without it",
                    config.vad
                );
            }
            found
        };
        let (jobs, receiver) = std_mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("reca-whisper".into())
            .spawn(move || {
                if std::env::var_os("RECA_DEBUG").is_none() {
                    whisper_rs::install_logging_hooks();
                }
                let started = Instant::now();
                let mut parameters = WhisperContextParameters::default();
                parameters.use_gpu = true;
                parameters.gpu_device = config.gpu_device;
                parameters.flash_attn = config.flash_attention;
                let context = match WhisperContext::new_with_params(&model, parameters) {
                    Ok(context) => context,
                    Err(error) => {
                        let message = format!("could not load {}: {error}", model.display());
                        eprintln!("reca: {message}");
                        for job in receiver {
                            let _ = job.reply.send(Err(anyhow!(message.clone())));
                        }
                        return;
                    }
                };
                eprintln!(
                    "reca: speech model {} ready in {:.1}s",
                    model.file_name().unwrap_or_default().to_string_lossy(),
                    started.elapsed().as_secs_f32()
                );
                let vad = vad.map(|path| path.to_string_lossy().into_owned());
                // Whisper's working buffers, kept between requests so each one
                // doesn't allocate them again.
                let mut state = match context.create_state() {
                    Ok(state) => Some(state),
                    Err(error) => {
                        eprintln!("reca: could not create the speech state yet: {error}");
                        None
                    }
                };
                for job in receiver {
                    let result =
                        transcribe(&context, &mut state, &config, vad.as_deref(), job.audio);
                    if result.is_err() {
                        // Start the next request from a clean slate.
                        state = None;
                    }
                    let _ = job.reply.send(result);
                }
            })
            .context("starting the speech thread")?;
        Ok(Self { jobs })
    }

    pub async fn transcribe(&self, audio: Vec<f32>) -> Result<String> {
        let (reply, result) = oneshot::channel();
        self.jobs
            .send(Job { audio, reply })
            .map_err(|_| anyhow!("the speech thread stopped"))?;
        result
            .await
            .map_err(|_| anyhow!("the speech thread stopped"))?
    }
}

fn transcribe(
    context: &WhisperContext,
    state: &mut Option<WhisperState>,
    config: &Speech,
    vad: Option<&str>,
    mut audio: Vec<f32>,
) -> Result<String> {
    if !normalize(&mut audio) {
        bail!("the microphone recorded only silence (is it muted?)");
    }
    let started = Instant::now();
    let threads = config.threads.max(1);
    let state = match state {
        Some(state) => state,
        None => state.insert(context.create_state().context("creating a speech state")?),
    };

    // Auto-detect the language, but only among the configured ones: Whisper
    // otherwise sometimes mistakes accented English for a third language.
    // Detection costs a whole extra encoder pass, about as long as the
    // transcription itself, so a single language is used as it is.
    let language: Option<&'static str> = if config.languages.is_empty() {
        None
    } else if let Some(only) = only_language(&config.languages) {
        Some(only)
    } else {
        state
            .pcm_to_mel(&audio, threads as usize)
            .context("computing the spectrogram")?;
        let (_, probabilities) = state
            .lang_detect(0, threads as usize)
            .context("detecting the language")?;
        config
            .languages
            .iter()
            .filter_map(|code| {
                let id = whisper_rs::get_lang_id(code)?;
                Some((
                    whisper_rs::get_lang_str(id)?,
                    probabilities.get(id as usize).copied()?,
                ))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(code, _)| code)
    };

    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(threads);
    params.set_language(Some(language.unwrap_or("auto")));
    params.set_translate(false);
    params.set_no_timestamps(true);
    params.set_no_context(true);
    params.set_suppress_nst(true);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    if !config.prompt.trim().is_empty() {
        params.set_initial_prompt(&config.prompt);
    }
    if let Some(vad) = vad {
        params.set_vad_model_path(Some(vad));
        params.set_vad_params(WhisperVadParams::new());
        params.enable_vad(true);
    }

    state.full(params, &audio).context("transcribing")?;
    let mut text = String::new();
    for segment in state.as_iter() {
        if let Ok(part) = segment.to_str_lossy() {
            text.push_str(&part);
            text.push(' ');
        }
    }
    let text = clean_up(&text);
    if std::env::var_os("RECA_DEBUG").is_some() {
        eprintln!(
            "reca: transcribed {:.1}s of audio ({}) in {:.2}s",
            audio.len() as f32 / SAMPLE_RATE as f32,
            language.unwrap_or("auto"),
            started.elapsed().as_secs_f32()
        );
    }
    Ok(text)
}

/// The language to transcribe in when there is no choice to make.
fn only_language(languages: &[String]) -> Option<&'static str> {
    match languages {
        [code] => whisper_rs::get_lang_str(whisper_rs::get_lang_id(code)?),
        _ => None,
    }
}

/// Brings quiet speech up to about -20 dBFS (at most +30 dB, so room noise
/// isn't turned into "speech"). Loudness is measured on the loudest 50 ms
/// frame so a single key click doesn't count. Returns false for silence.
fn normalize(audio: &mut [f32]) -> bool {
    const FRAME: usize = SAMPLE_RATE as usize / 20;
    const TARGET: f32 = 0.1;
    const MAX_GAIN: f32 = 31.6;
    const SILENCE: f32 = 1e-4;

    let loudest = audio
        .chunks(FRAME)
        .map(|frame| (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt())
        .fold(0.0f32, f32::max);
    if loudest < SILENCE {
        return false;
    }
    let gain = (TARGET / loudest).clamp(1.0, MAX_GAIN);
    if gain > 1.0 {
        for sample in audio.iter_mut() {
            *sample = (*sample * gain).clamp(-1.0, 1.0);
        }
    }
    true
}

/// Drops Whisper's non-speech tags (`[BLANK_AUDIO]`, `(music)`…) and
/// normalises whitespace.
fn clean_up(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth_square = 0usize;
    let mut depth_round = 0usize;
    for character in text.chars() {
        match character {
            '[' => depth_square += 1,
            ']' if depth_square > 0 => depth_square -= 1,
            '(' if out.trim().is_empty() || depth_round > 0 => depth_round += 1,
            ')' if depth_round > 0 => depth_round -= 1,
            _ if depth_square == 0 && depth_round == 0 => out.push(character),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_and_spacing_are_removed() {
        assert_eq!(clean_up(" [BLANK_AUDIO] "), "");
        assert_eq!(
            clean_up("(music) open   the  browser [noise]"),
            "open the browser"
        );
        assert_eq!(
            clean_up("call mom (later) please"),
            "call mom (later) please"
        );
    }

    #[test]
    fn a_single_language_needs_no_detection() {
        let languages = |codes: &[&str]| codes.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        assert_eq!(only_language(&languages(&["en"])), Some("en"));
        assert_eq!(only_language(&languages(&["hu"])), Some("hu"));
        assert_eq!(only_language(&languages(&["en", "hu"])), None);
        assert_eq!(only_language(&languages(&["klingon"])), None);
        assert_eq!(only_language(&[]), None);
    }

    #[test]
    fn quiet_audio_is_boosted_and_silence_rejected() {
        let mut quiet = vec![0.01f32; 16_000];
        assert!(normalize(&mut quiet));
        assert!((quiet[0] - 0.1).abs() < 1e-3);
        let mut silent = vec![0.0f32; 16_000];
        assert!(!normalize(&mut silent));
    }
}
