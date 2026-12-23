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
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

pub const SAMPLE_RATE: u32 = 16_000;
/// The sound server may hang; RECA shouldn't along with it.
const PATIENCE: Duration = Duration::from_secs(4);

enum Command {
    Start {
        device: String,
        levels: mpsc::UnboundedSender<f32>,
        reply: oneshot::Sender<Result<()>>,
    },
    Stop {
        tail: Duration,
        reply: oneshot::Sender<Result<Vec<f32>>>,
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

    /// Opens the microphone. `levels` receives loudness (0–1) about 25 times a second.
    pub async fn start(&self, device: &str, levels: mpsc::UnboundedSender<f32>) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Start {
                device: device.to_owned(),
                levels,
                reply,
            })
            .map_err(|_| anyhow!("the audio thread stopped"))?;
        answer(result, PATIENCE).await
    }

    /// Records for `tail` more, closes the microphone and returns 16 kHz mono audio.
    pub async fn stop(&self, tail: Duration) -> Result<Vec<f32>> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Stop { tail, reply })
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

struct Capture {
    samples: Vec<f32>,
    window_sum: f32,
    window_len: usize,
}

struct Active {
    stream: Stream,
    capture: Arc<Mutex<Capture>>,
    rate: u32,
}

fn run(commands: std_mpsc::Receiver<Command>) {
    let mut active: Option<Active> = None;
    while let Ok(command) = commands.recv() {
        match command {
            Command::Start {
                device,
                levels,
                reply,
            } => {
                active = None;
                let result = open(&device, levels).map(|opened| {
                    active = Some(opened);
                });
                if reply.send(result).is_err() {
                    // It took so long that nobody waits any more.
                    active = None;
                }
            }
            Command::Stop { tail, reply } => {
                let Some(recording) = active.take() else {
                    let _ = reply.send(Err(anyhow!("not recording")));
                    continue;
                };
                std::thread::sleep(tail);
                drop(recording.stream);
                let samples = recording
                    .capture
                    .lock()
                    .map(|mut capture| std::mem::take(&mut capture.samples))
                    .unwrap_or_default();
                let _ = reply.send(Ok(resample(&samples, recording.rate, SAMPLE_RATE)));
            }
            Command::Cancel => active = None,
        }
    }
}

fn open(name: &str, levels: mpsc::UnboundedSender<f32>) -> Result<Active> {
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
        window_sum: 0.0,
        window_len: 0,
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
    let window = (config.sample_rate / 25).max(1) as usize;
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
                    capture.samples.push(mono);
                    capture.window_sum += mono * mono;
                    capture.window_len += 1;
                    if capture.window_len >= window {
                        let rms = (capture.window_sum / capture.window_len as f32).sqrt();
                        capture.window_sum = 0.0;
                        capture.window_len = 0;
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
    fn loudness_is_bounded() {
        assert_eq!(loudness(0.0), 0.0);
        assert_eq!(loudness(1.0), 1.0);
        assert!(loudness(0.05) > 0.4);
    }
}
