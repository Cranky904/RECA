//! Microphone capture. The cpal stream isn't `Send`, so it lives on its own
//! thread; the rest of RECA talks to it through commands. The microphone is
//! only open while recording.

use anyhow::{Context, Result, anyhow, bail};
use cpal::{
    FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use std::{
    sync::{Arc, Mutex, mpsc as std_mpsc},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot};

pub const SAMPLE_RATE: u32 = 16_000;
/// The sound server may hang; RECA shouldn't along with it.
const PATIENCE: Duration = Duration::from_secs(4);
/// Loudness is measured over 1/25 s at a time.
const WINDOWS_PER_SECOND: u32 = 25;
/// How often to look whether the user pauses.
const LOOK: Duration = Duration::from_millis(20);

/// The user stopped speaking, but goes on holding the key.
pub struct Pause {
    pub number: u64,
    /// The recording until here (16 kHz mono).
    pub audio: Vec<f32>,
}

pub struct Recorded {
    /// 16 kHz mono.
    pub audio: Vec<f32>,
    /// The number of the pause that lasted until the end, so its audio
    /// already had everything that was said.
    pub pause: Option<u64>,
}

enum Command {
    Start {
        device: String,
        levels: mpsc::UnboundedSender<f32>,
        pauses: mpsc::UnboundedSender<Pause>,
        reply: oneshot::Sender<Result<()>>,
    },
    Stop {
        tail: Duration,
        least: Duration,
        reply: oneshot::Sender<Result<Recorded>>,
    },
    Cancel,
}

#[derive(Clone)]
pub struct Recorder {
    commands: std_mpsc::Sender<Command>,
}

impl Recorder {
    pub fn spawn() -> Result<Self> {
        let (commands, receiver) = std_mpsc::channel();
        std::thread::Builder::new()
            .name("reca-audio".into())
            .spawn(move || run(receiver))
            .context("starting the audio thread")?;
        Ok(Self { commands })
    }

    /// Opens the microphone. `levels` receives loudness (0–1) about 25 times a
    /// second, `pauses` what was said so far whenever the user stops speaking.
    pub async fn start(
        &self,
        device: &str,
        levels: mpsc::UnboundedSender<f32>,
        pauses: mpsc::UnboundedSender<Pause>,
    ) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Start {
                device: device.to_owned(),
                levels,
                pauses,
                reply,
            })
            .map_err(|_| anyhow!("the audio thread stopped"))?;
        answer(result, PATIENCE).await
    }

    /// Records for up to `tail` more and closes the microphone. It doesn't
    /// wait that long when the user has already finished speaking and there's
    /// at least `least` of audio.
    pub async fn stop(&self, tail: Duration, least: Duration) -> Result<Recorded> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Stop { tail, least, reply })
            .map_err(|_| anyhow!("the audio thread stopped"))?;
        answer(result, tail + PATIENCE).await
    }

    pub fn cancel(&self) {
        let _ = self.commands.send(Command::Cancel);
    }
}

async fn answer<T>(result: oneshot::Receiver<Result<T>>, patience: Duration) -> Result<T> {
    tokio::time::timeout(patience, result)
        .await
        .map_err(|_| anyhow!("it doesn't respond (is PipeWire running?)"))?
        .map_err(|_| anyhow!("the audio thread stopped"))?
}

#[derive(Default)]
struct Capture {
    samples: Vec<f32>,
    window_sum: f32,
    window_len: usize,
    /// The loudness (RMS) of every window so far.
    windows: Vec<f32>,
}

impl Capture {
    fn add(&mut self, sample: f32, window: usize) -> Option<f32> {
        self.samples.push(sample);
        self.window_sum += sample * sample;
        self.window_len += 1;
        if self.window_len < window {
            return None;
        }
        let rms = (self.window_sum / self.window_len as f32).sqrt();
        self.window_sum = 0.0;
        self.window_len = 0;
        self.windows.push(rms);
        Some(rms)
    }

    /// Whether the user has finished speaking, going by the last tenth of a
    /// second or so.
    fn is_quiet(&self) -> bool {
        let unfinished = (self.window_len > 0)
            .then(|| (self.window_sum / self.window_len as f32).sqrt())
            .unwrap_or_default();
        is_quiet(&self.windows, unfinished)
    }

    /// Whether nothing was said after the first `windows` windows.
    fn quiet_since(&self, windows: usize) -> bool {
        let Some(limit) = quiet_limit(&self.windows) else {
            return false;
        };
        self.is_quiet() && self.windows[windows..].iter().all(|rms| *rms <= limit)
    }
}

struct Active {
    stream: Stream,
    capture: Arc<Mutex<Capture>>,
    rate: u32,
    pauses: mpsc::UnboundedSender<Pause>,
    /// The latest pause, and how many windows there were by then.
    pause: Option<(u64, usize)>,
}

/// Reports a pause, once, if the user makes one right now.
fn look_for_pause(recording: &mut Active, number: &mut u64) {
    let Ok(capture) = recording.capture.lock() else {
        return;
    };
    let known = recording
        .pause
        .is_some_and(|(_, windows)| capture.quiet_since(windows));
    if known || !capture.is_quiet() {
        return;
    }
    let samples = capture.samples.clone();
    *number += 1;
    recording.pause = Some((*number, capture.windows.len()));
    // The microphone doesn't have to wait for the rest.
    drop(capture);
    let _ = recording.pauses.send(Pause {
        number: *number,
        audio: resample(&samples, recording.rate, SAMPLE_RATE),
    });
}

fn run(commands: std_mpsc::Receiver<Command>) {
    let mut active: Option<Active> = None;
    let mut pauses = 0;
    loop {
        let command = match &mut active {
            None => commands.recv().ok(),
            Some(recording) => match commands.recv_timeout(LOOK) {
                Err(std_mpsc::RecvTimeoutError::Timeout) => {
                    look_for_pause(recording, &mut pauses);
                    continue;
                }
                command => command.ok(),
            },
        };
        let Some(command) = command else { return };
        match command {
            Command::Start {
                device,
                levels,
                pauses,
                reply,
            } => {
                active = None;
                let result = open(&device, levels, pauses).map(|opened| {
                    active = Some(opened);
                });
                if reply.send(result).is_err() {
                    // It took so long that nobody waits any more.
                    active = None;
                }
            }
            Command::Stop { tail, least, reply } => {
                let Some(recording) = active.take() else {
                    let _ = reply.send(Err(anyhow!("not recording")));
                    continue;
                };
                record_tail(&recording.capture, recording.rate, tail, least);
                drop(recording.stream);
                let (samples, pause) = recording
                    .capture
                    .lock()
                    .map(|mut capture| {
                        let lasted = recording
                            .pause
                            .filter(|(_, windows)| capture.quiet_since(*windows));
                        let pause = lasted.map(|(number, _)| number);
                        (std::mem::take(&mut capture.samples), pause)
                    })
                    .unwrap_or_default();
                let _ = reply.send(Ok(Recorded {
                    audio: resample(&samples, recording.rate, SAMPLE_RATE),
                    pause,
                }));
            }
            Command::Cancel => active = None,
        }
    }
}

/// Keeps recording for `tail`, so the last word isn't cut off, but no longer
/// than it takes to hear that there is none. The sound server delivers audio
/// in pieces (64 ms with PipeWire), so what was said right before the key was
/// released only comes with the next one.
fn record_tail(capture: &Mutex<Capture>, rate: u32, tail: Duration, least: Duration) {
    const STEP: Duration = Duration::from_millis(4);
    let until = Instant::now() + tail;
    let before = capture.lock().map_or(0, |capture| capture.samples.len());
    let least = (least.as_secs_f64() * f64::from(rate)) as usize;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        let finished = capture
            .lock()
            .is_ok_and(|capture| capture.samples.len() > before.max(least) && capture.is_quiet());
        if finished {
            return;
        }
        std::thread::sleep(left.min(STEP));
    }
}

/// Whether the recording ends in silence: its last windows are no louder than
/// the background was. When in doubt it doesn't.
fn is_quiet(windows: &[f32], unfinished: f32) -> bool {
    /// Longer than the silence within a word ("stop", "eight").
    const LAST: usize = 3;
    let Some(limit) = quiet_limit(windows) else {
        return false;
    };
    let last = windows[windows.len() - LAST..].iter().copied();
    last.fold(unfinished, f32::max) <= limit
}

/// How loud a window may be when nobody speaks in it; `None` when it's too
/// early to tell.
fn quiet_limit(windows: &[f32]) -> Option<f32> {
    /// Fewer windows say nothing about the background.
    const ENOUGH: usize = 8;
    if windows.len() < ENOUGH {
        return None;
    }
    let mut sorted = windows.to_vec();
    sorted.sort_by(f32::total_cmp);
    let loudest = sorted[sorted.len() - 1];
    let background = sorted[sorted.len() / 10];
    // Soft sounds ("f", "th") are hardly ever 40 dB below the loudest vowel.
    // In a louder room it has to be close to the background instead, which
    // speech without a pause doesn't have.
    let mut limit = loudest * 0.01;
    if background < loudest * 0.05 {
        limit = limit.max(background * 1.5);
    }
    Some(limit)
}

fn open(
    name: &str,
    levels: mpsc::UnboundedSender<f32>,
    pauses: mpsc::UnboundedSender<Pause>,
) -> Result<Active> {
    let host = cpal::default_host();
    let device = if name.trim().is_empty() {
        host.default_input_device()
            .context("no default microphone")?
    } else {
        let wanted = name.to_lowercase();
        host.input_devices()
            .context("listing microphones")?
            .find(|device| device.to_string().to_lowercase().contains(&wanted))
            .with_context(|| format!("no microphone matching {name:?}"))?
    };

    // Prefer 16 kHz mono float, which Whisper wants as-is; otherwise take the
    // device's default and resample afterwards.
    let preferred = device
        .supported_input_configs()
        .ok()
        .and_then(|mut configs| {
            configs.find(|range| {
                range.channels() == 1
                    && range.sample_format() == SampleFormat::F32
                    && range.min_sample_rate() <= SAMPLE_RATE
                    && range.max_sample_rate() >= SAMPLE_RATE
            })
        });
    let supported = match preferred {
        Some(range) => range.with_sample_rate(SAMPLE_RATE),
        None => device
            .default_input_config()
            .context("reading the microphone's format")?,
    };
    let format = supported.sample_format();
    let config: StreamConfig = supported.config();
    let rate = config.sample_rate;

    let capture = Arc::new(Mutex::new(Capture {
        samples: Vec::with_capacity(rate as usize * 30),
        ..Capture::default()
    }));
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, &config, capture.clone(), levels),
        SampleFormat::I16 => build::<i16>(&device, &config, capture.clone(), levels),
        SampleFormat::I32 => build::<i32>(&device, &config, capture.clone(), levels),
        SampleFormat::U16 => build::<u16>(&device, &config, capture.clone(), levels),
        other => bail!("unsupported microphone sample format {other:?}"),
    }?;
    stream.play().context("starting the microphone")?;
    Ok(Active {
        stream,
        capture,
        rate,
        pauses,
        pause: None,
    })
}

fn build<T>(
    device: &cpal::Device,
    config: &StreamConfig,
    capture: Arc<Mutex<Capture>>,
    levels: mpsc::UnboundedSender<f32>,
) -> Result<Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let window = (config.sample_rate / WINDOWS_PER_SECOND).max(1) as usize;
    device
        .build_input_stream::<T, _, _>(
            config.clone(),
            move |data: &[T], _| {
                let Ok(mut capture) = capture.lock() else {
                    return;
                };
                for frame in data.chunks(channels) {
                    let mono = frame.iter().map(|&s| s.to_sample::<f32>()).sum::<f32>()
                        / frame.len() as f32;
                    if let Some(rms) = capture.add(mono, window) {
                        let _ = levels.send(loudness(rms));
                    }
                }
            },
            |error| eprintln!("reca: microphone error: {error}"),
            None,
        )
        .context("opening the microphone")
}

/// Maps RMS to 0–1 on a -60..-10 dBFS scale, which suits speech.
fn loudness(rms: f32) -> f32 {
    let db = 20.0 * rms.max(1e-6).log10();
    ((db + 60.0) / 50.0).clamp(0.0, 1.0)
}

/// Resamples with a box low-pass followed by linear interpolation. Plenty for
/// speech recognition, and dependency-free.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let filtered: Vec<f32> = if ratio > 1.0 {
        let width = ratio.round().max(1.0) as usize;
        let mut sum = 0.0f32;
        let mut out = Vec::with_capacity(input.len());
        for (index, &sample) in input.iter().enumerate() {
            sum += sample;
            if index >= width {
                sum -= input[index - width];
            }
            out.push(sum / width.min(index + 1) as f32);
        }
        out
    } else {
        input.to_vec()
    };
    let length = (input.len() as f64 / ratio).floor() as usize;
    (0..length)
        .map(|index| {
            let position = index as f64 * ratio;
            let base = position.floor() as usize;
            let fraction = (position - base as f64) as f32;
            let a = filtered[base.min(filtered.len() - 1)];
            let b = filtered[(base + 1).min(filtered.len() - 1)];
            a + (b - a) * fraction
        })
        .collect()
}

/// Reads a 16-bit PCM WAV file as mono float samples.
pub fn read_wav(bytes: &[u8]) -> Result<(u32, Vec<f32>)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        bail!("not a WAV file");
    }
    let mut position = 12;
    let (mut channels, mut rate) = (0u16, 0u32);
    while position + 8 <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32::from_le_bytes(bytes[position + 4..position + 8].try_into()?) as usize;
        let body = &bytes[position + 8..(position + 8 + size).min(bytes.len())];
        match id {
            b"fmt " if body.len() >= 16 => {
                let format = u16::from_le_bytes([body[0], body[1]]);
                channels = u16::from_le_bytes([body[2], body[3]]);
                rate = u32::from_le_bytes(body[4..8].try_into()?);
                let bits = u16::from_le_bytes([body[14], body[15]]);
                if format != 1 || bits != 16 {
                    bail!("only 16-bit PCM WAV files are supported");
                }
            }
            b"data" => {
                if channels == 0 {
                    bail!("WAV data before its format");
                }
                let frame = channels as usize * 2;
                let samples = body
                    .chunks_exact(frame)
                    .map(|frame| {
                        frame
                            .chunks_exact(2)
                            .map(|s| i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0)
                            .sum::<f32>()
                            / channels as f32
                    })
                    .collect();
                return Ok((rate, samples));
            }
            _ => {}
        }
        position += 8 + size + (size & 1);
    }
    bail!("the WAV file has no audio data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_keeps_duration() {
        let second = vec![0.25f32; 48_000];
        let out = resample(&second, 48_000, 16_000);
        assert_eq!(out.len(), 16_000);
        assert!(out[100..].iter().all(|s| (s - 0.25).abs() < 1e-4));
        assert_eq!(resample(&second, 16_000, 16_000).len(), 48_000);
    }

    #[tokio::test]
    async fn a_hung_sound_server_is_an_error() {
        let (_stuck, result) = oneshot::channel::<Result<()>>();
        let error = answer(result, Duration::from_millis(20)).await.unwrap_err();
        assert!(error.to_string().contains("doesn't respond"), "{error}");
        let (reply, result) = oneshot::channel();
        reply.send(Ok(7)).unwrap();
        assert_eq!(answer(result, PATIENCE).await.unwrap(), 7);
    }

    #[test]
    fn a_recording_that_ends_in_silence_ends_early() {
        // Background, a word, and then more windows of 40 ms.
        let spoken = |background: f32, last: &[f32]| {
            let mut windows = vec![background; 8];
            windows.extend([0.2; 10]);
            windows.extend(last);
            windows
        };
        assert!(is_quiet(&spoken(0.001, &[0.001; 3]), 0.001));
        // Still speaking, or only just finished.
        assert!(!is_quiet(&spoken(0.001, &[]), 0.0));
        assert!(!is_quiet(&spoken(0.001, &[0.001; 2]), 0.001));
        // A soft sound at the very end ("half"), also in a window that has
        // only begun.
        assert!(!is_quiet(&spoken(0.001, &[0.001, 0.001, 0.004]), 0.001));
        assert!(!is_quiet(&spoken(0.001, &[0.001; 3]), 0.004));
        // A room so loud that soft sounds don't stand out.
        assert!(!is_quiet(&spoken(0.02, &[0.02; 3]), 0.02));
        // Too short to tell.
        assert!(!is_quiet(&[0.001; 7], 0.001));
    }

    #[test]
    fn a_pause_counts_until_something_is_said() {
        let mut capture = Capture::default();
        let say = |capture: &mut Capture, loudness: f32, windows: usize| {
            for _ in 0..windows * 640 {
                capture.add(loudness, 640);
            }
            capture.windows.len()
        };
        say(&mut capture, 0.001, 8);
        let word = say(&mut capture, 0.2, 10);
        assert!(!capture.is_quiet());
        let pause = say(&mut capture, 0.001, 4);
        assert!(capture.is_quiet() && capture.quiet_since(pause));
        assert!(!capture.quiet_since(word - 1));
        say(&mut capture, 0.0012, 20);
        assert!(capture.quiet_since(pause));
        // One more word, however short, and it's over, also once that ends.
        say(&mut capture, 0.05, 2);
        assert!(!capture.quiet_since(pause));
        let next = say(&mut capture, 0.001, 5);
        assert!(!capture.quiet_since(pause) && capture.quiet_since(next));
    }

    #[test]
    fn the_tail_is_as_long_as_it_has_to_be() {
        // A stand-in for the microphone, 64 ms at a time.
        let record = |sample: fn(usize) -> f32, least: u64| {
            let mut capture = Capture::default();
            for index in 0..16_000 {
                let word = (4_000..12_000).contains(&index);
                capture.add(if word { 0.2 } else { 0.001 }, 640);
            }
            let capture = Arc::new(Mutex::new(capture));
            let feed = capture.clone();
            let microphone = std::thread::spawn(move || {
                for piece in 0..5 {
                    std::thread::sleep(Duration::from_millis(20));
                    let mut capture = feed.lock().unwrap();
                    for index in 0..1024 {
                        capture.add(sample(piece * 1024 + index), 640);
                    }
                }
            });
            let started = Instant::now();
            record_tail(
                &capture,
                SAMPLE_RATE,
                Duration::from_millis(400),
                Duration::from_millis(least),
            );
            let took = started.elapsed();
            microphone.join().unwrap();
            took
        };
        let whole = Duration::from_millis(400);
        // Nothing more is said, but the next piece is waited for.
        let quiet = record(|_| 0.001, 250);
        assert!(
            quiet >= Duration::from_millis(15) && quiet < whole,
            "{quiet:?}"
        );
        // Still speaking.
        assert!(record(|_| 0.2, 250) >= whole);
        // Quiet, but not enough of it.
        assert!(record(|_| 0.001, 60_000) >= whole);
    }

    #[test]
    fn loudness_is_bounded() {
        assert_eq!(loudness(0.0), 0.0);
        assert_eq!(loudness(1.0), 1.0);
        assert!(loudness(0.05) > 0.4);
    }
}
