//! Speech to text with whisper.cpp. The model is loaded once, on the GPU when
//! available, and stays resident while RECA runs so each request only pays
//! for inference.

use crate::{
    audio::SAMPLE_RATE,
    config::{Config, Speech},
};
use anyhow::{Context, Result, anyhow, bail};
use std::{
    ops::Range,
    path::Path,
    sync::mpsc as std_mpsc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperError,
    WhisperState, WhisperVadContext, WhisperVadContextParams, WhisperVadParams,
};

/// How long the GPU stays quick after some work. Then it saves power, and
/// Whisper takes up to half as long again.
const AWAKE: Duration = Duration::from_millis(1500);
/// A GPU wakes up in less than this. Where it takes longer there probably is
/// none, and the same work would only hold the transcription up.
const QUICK: Duration = Duration::from_millis(500);
/// As much as Whisper hears at once, with some room.
pub const LONGEST: usize = 29 * SAMPLE_RATE as usize;

enum Job {
    /// The user started or goes on speaking: see that the GPU is awake.
    Wake,
    Transcribe {
        audio: Vec<f32>,
        reply: oneshot::Sender<Result<String>>,
    },
    /// Free the model and say when that's done.
    Stop(oneshot::Sender<()>),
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
                let load = || load(&model, &config);
                // An error here comes up again with the first request.
                let mut loaded = load()
                    .inspect_err(|error| eprintln!("reca: {error:#}"))
                    .ok();
                let mut vad = vad.and_then(|path| load_vad(&path.to_string_lossy()));
                // The first time can take longer, while the driver prepares.
                let mut wakes = || loaded.as_mut().and_then(wake).is_some_and(|t| t < QUICK);
                let wakes = wakes() || wakes();
                // The graphics driver prepares each step of the work when it
                // first comes up; that takes a second or two.
                if wakes && let Some(speech) = &mut loaded {
                    let silence = vec![0.0; SAMPLE_RATE as usize];
                    if let Err(error) = transcribe(speech, &config, None, silence) {
                        eprintln!("reca: could not warm Whisper up: {error:#}");
                        speech.state = None;
                    }
                }
                let mut used = Instant::now();
                for job in receiver {
                    let (mut audio, reply) = match job {
                        Job::Wake => {
                            if wakes && used.elapsed() > AWAKE {
                                loaded.as_mut().and_then(wake);
                                used = Instant::now();
                            }
                            continue;
                        }
                        // Nobody waits for it any more.
                        Job::Transcribe { reply, .. } if reply.is_closed() => continue,
                        Job::Transcribe { audio, reply } => (audio, reply),
                        Job::Stop(stopped) => {
                            drop(loaded);
                            drop(vad);
                            let _ = stopped.send(());
                            return;
                        }
                    };
                    let result = || {
                        if !normalize(&mut audio) {
                            bail!("the microphone recorded only silence (is it muted?)");
                        }
                        // The graphics driver may not have been ready when RECA
                        // started, or the file was still incomplete.
                        if loaded.is_none() {
                            loaded = Some(load()?);
                        }
                        let speech = loaded.as_mut().context("the speech model is missing")?;
                        let result = transcribe(speech, &config, vad.as_mut(), audio);
                        if result.is_err() {
                            // Start the next request from a clean slate.
                            speech.state = None;
                        }
                        result
                    };
                    let _ = reply.send(result());
                    used = Instant::now();
                }
            })
            .context("starting the speech thread")?;
        Ok(Self { jobs })
    }

    /// Something to transcribe is coming. To be called every now and then
    /// until it's there.
    pub fn wake(&self) {
        let _ = self.jobs.send(Job::Wake);
    }

    pub async fn transcribe(&self, audio: Vec<f32>) -> Result<String> {
        self.draft(audio)
            .await
            .map_err(|_| anyhow!("the speech thread stopped"))?
    }

    /// Starts to transcribe right away, though perhaps nobody will want to
    /// know. Dropping the receiver gives it up if it hasn't begun yet.
    pub fn draft(&self, audio: Vec<f32>) -> oneshot::Receiver<Result<String>> {
        let (reply, result) = oneshot::channel();
        let _ = self.jobs.send(Job::Transcribe { audio, reply });
        result
    }

    /// Frees the model. RECA does this before it exits: the graphics driver
    /// shuts down on the way out, and freeing GPU memory at the same time
    /// crashes.
    pub async fn stop(&self) {
        let (stopped, done) = oneshot::channel();
        if self.jobs.send(Job::Stop(stopped)).is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(5), done).await;
        }
    }
}

/// The speech model, and Whisper's working buffers, kept between requests so
/// each one doesn't allocate them again. (Dropped in this order.)
struct Loaded {
    state: Option<WhisperState>,
    context: WhisperContext,
}

fn load(model: &Path, config: &Speech) -> Result<Loaded> {
    let started = Instant::now();
    let mut parameters = WhisperContextParameters::default();
    parameters.use_gpu = true;
    parameters.gpu_device = config.gpu_device;
    parameters.flash_attn = config.flash_attention;
    let context = WhisperContext::new_with_params(model, parameters)
        .map_err(|error| anyhow!("could not load {}: {error}", model.display()))?;
    eprintln!(
        "reca: speech model {} ready in {:.1}s",
        model.file_name().unwrap_or_default().to_string_lossy(),
        started.elapsed().as_secs_f32()
    );
    let state = match context.create_state() {
        Ok(state) => Some(state),
        Err(error) => {
            eprintln!("reca: could not create the speech state yet: {error}");
            None
        }
    };
    Ok(Loaded { state, context })
}

/// Has Whisper listen to a moment of silence, without looking for words in
/// it, so the GPU wakes up. Returns how long that took.
fn wake(Loaded { state, .. }: &mut Loaded) -> Option<Duration> {
    let started = Instant::now();
    let listening = state.as_mut()?;
    let silence = [0.0; SAMPLE_RATE as usize];
    let result = listening
        .pcm_to_mel(&silence, 1)
        .and_then(|()| listening.encode(0, 1));
    if let Err(error) = result {
        eprintln!("reca: could not wake the GPU: {error}");
        // Start the next request from a clean slate.
        *state = None;
        return None;
    }
    Some(started.elapsed())
}

/// Transcribes audio that [`normalize`] found something in.
fn transcribe(
    Loaded { state, context }: &mut Loaded,
    config: &Speech,
    vad: Option<&mut WhisperVadContext>,
    mut audio: Vec<f32>,
) -> Result<String> {
    let started = Instant::now();
    let recorded = audio.len();
    if let Some(vad) = vad {
        match speech(vad, &audio) {
            // Whisper makes words up when there are none.
            Ok(ranges) if ranges.is_empty() => return Ok(String::new()),
            Ok(ranges) => audio = keep(&audio, &ranges),
            Err(error) => eprintln!("reca: could not trim the silence: {error}"),
        }
    }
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

    let mut text = String::new();
    for part in windows(&audio) {
        state
            .full(params.clone(), &audio[part])
            .context("transcribing")?;
        for segment in state.as_iter() {
            if let Ok(part) = segment.to_str_lossy() {
                text.push_str(&part);
                text.push(' ');
            }
        }
    }
    let text = clean_up(&text);
    if std::env::var_os("RECA_DEBUG").is_some() {
        eprintln!(
            "reca: transcribed {:.1}s of audio ({:.1}s of speech, {}) in {:.2}s",
            recorded as f32 / SAMPLE_RATE as f32,
            audio.len() as f32 / SAMPLE_RATE as f32,
            language.unwrap_or("auto"),
            started.elapsed().as_secs_f32()
        );
    }
    Ok(text)
}

/// Loads the voice activity model. It's tiny and runs in steps of 32 ms, so
/// the GPU or more threads would only add overhead.
/// (whisper-rs ignores the VAD settings of `FullParams`: the call it makes
/// skips them. So RECA trims the silence itself.)
fn load_vad(path: &str) -> Option<WhisperVadContext> {
    let mut parameters = WhisperVadContextParams::new();
    parameters.set_n_threads(1);
    parameters.set_use_gpu(false);
    match WhisperVadContext::new(path, parameters) {
        Ok(vad) => Some(vad),
        Err(error) => {
            eprintln!("reca: could not load {path}; continuing without it: {error}");
            None
        }
    }
}

/// The parts of the audio with speech, as sample ranges. It errs on the side
/// of keeping: losing a word is worse than leaving some silence in.
fn speech(
    vad: &mut WhisperVadContext,
    audio: &[f32],
) -> std::result::Result<Vec<Range<usize>>, WhisperError> {
    let mut parameters = WhisperVadParams::new();
    parameters.set_threshold(0.35);
    // Short enough for "yes" and "stop".
    parameters.set_min_speech_duration(100);
    let segments = vad.segments_from_samples(parameters, audio)?;
    // Segment times are in hundredths of a second.
    let sample = |time: f32| (time.max(0.0) * SAMPLE_RATE as f32 / 100.0) as usize;
    let found = segments.map(|segment| sample(segment.start)..sample(segment.end));
    Ok(pad(found, audio.len()))
}

/// Widens each range by a fifth of a second and joins those that then touch,
/// so words keep their soft edges and sentences some of the pause between.
fn pad(ranges: impl Iterator<Item = Range<usize>>, length: usize) -> Vec<Range<usize>> {
    const PAD: usize = SAMPLE_RATE as usize / 5;
    let mut padded: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        let range = range.start.saturating_sub(PAD)..(range.end + PAD).min(length);
        match padded.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ if range.start < range.end => padded.push(range),
            _ => {}
        }
    }
    padded
}

fn keep(audio: &[f32], ranges: &[Range<usize>]) -> Vec<f32> {
    ranges
        .iter()
        .flat_map(|range| &audio[range.clone()])
        .copied()
        .collect()
}

/// Splits audio into parts of less than 30 seconds, as much as Whisper hears
/// at once. It cuts longer audio itself, in the middle of a word if need be,
/// and then leaves out or makes up whole sentences around there. These cuts
/// are where it's quietest.
fn windows(audio: &[f32]) -> Vec<Range<usize>> {
    const RATE: usize = SAMPLE_RATE as usize;
    const SHORTEST: usize = 15 * RATE;
    /// Whisper makes things up when there's hardly anything to hear.
    const SHORTEST_LAST: usize = 5 * RATE;
    /// Longer than the silence within words ("la-te"), so pauses win.
    const PAUSE: usize = 3 * RATE / 10;

    let mut parts = Vec::new();
    let mut start = 0;
    while audio.len() - start > LONGEST {
        let last = (start + LONGEST).min(audio.len() - SHORTEST_LAST) - PAUSE;
        let energy = |at: usize| -> f32 { audio[at..at + PAUSE].iter().map(|s| s * s).sum() };
        let quietest = (start + SHORTEST..=last)
            .step_by(RATE / 50)
            .min_by(|a, b| energy(*a).total_cmp(&energy(*b)))
            .unwrap_or(last);
        let cut = quietest + PAUSE / 2;
        parts.push(start..cut);
        start = cut;
    }
    parts.push(start..audio.len());
    parts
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

    #[tokio::test]
    async fn a_model_that_doesnt_load_is_tried_again() {
        let path = std::env::temp_dir().join(format!("reca-model-{}.bin", std::process::id()));
        std::fs::write(&path, "half a download").unwrap();
        let transcriber = Transcriber::spawn(Speech {
            model: path.display().to_string(),
            vad: String::new(),
            ..Speech::default()
        })
        .unwrap();
        let hear = |sample: f32| transcriber.transcribe(vec![sample; 16_000]);
        // Silence is silence, model or not.
        let silent = hear(0.0).await.unwrap_err().to_string();
        assert!(silent.contains("only silence"), "{silent}");
        for _ in 0..2 {
            let error = hear(0.1).await.unwrap_err().to_string();
            assert!(error.contains("could not load"), "{error}");
        }
        // RECA_TEST_MODEL: a real one, to see that it recovers.
        if let Some(model) = std::env::var_os("RECA_TEST_MODEL") {
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(model, &path).unwrap();
            hear(0.1).await.unwrap();
        }
        transcriber.stop().await;
        std::fs::remove_file(path).unwrap();
    }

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
    fn speech_keeps_its_edges_and_long_pauses_go() {
        // Speech at 1–2 s, 2.2–3 s and 10–11 s of a 11.1 s recording.
        let spoken = [16_000..32_000, 35_200..48_000, 160_000..176_000];
        let ranges = pad(spoken.into_iter(), 177_600);
        assert_eq!(ranges, [12_800..51_200, 156_800..177_600]);
        let audio: Vec<f32> = (0..177_600).map(|i| i as f32).collect();
        let kept = keep(&audio, &ranges);
        assert_eq!(kept.len(), 38_400 + 20_800);
        assert_eq!((kept[0], kept[38_400]), (12_800.0, 156_800.0));
        assert!(pad(std::iter::empty(), 1000).is_empty());
        assert_eq!(pad([100..500].into_iter(), 1000), [0..1000]);
    }

    #[test]
    fn long_recordings_are_cut_in_pauses() {
        const RATE: usize = SAMPLE_RATE as usize;
        assert_eq!(windows(&[]), [0..0]);
        assert_eq!(windows(&vec![0.1; 29 * RATE]), [0..29 * RATE]);
        // Two minutes of speech with a pause every 12 seconds, a short stop
        // within a word right after each, and silence at the end.
        let mut audio = vec![0.1f32; 120 * RATE];
        for second in (12..120).step_by(12) {
            audio[second * RATE..second * RATE + RATE / 2].fill(0.001);
            audio[(second + 3) * RATE..(second + 3) * RATE + RATE / 10].fill(0.0);
        }
        audio.extend(vec![0.0; RATE / 5]);
        let parts = windows(&audio);
        assert_eq!(
            (parts[0].start, parts.last().unwrap().end),
            (0, audio.len())
        );
        for pair in parts.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
            assert!(pair[0].len() < 30 * RATE && pair[1].len() >= 5 * RATE);
            assert_eq!(audio[pair[0].end], 0.001, "cut at {}", pair[0].end);
        }
        // Nothing but noise still ends.
        assert!(windows(&vec![0.1; 31 * RATE]).len() == 2);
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
