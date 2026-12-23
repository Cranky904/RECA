//! Sounds: the reply chime, and music the agent writes as a small text score.
//! Scores become a Standard MIDI File, FluidSynth renders it with a General
//! MIDI soundfont, and PipeWire plays the result.

use crate::config;
use anyhow::{Context, Result, bail};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::Duration,
};
use tokio::process::{Child, Command};

const TICKS_PER_BEAT: u32 = 480;
const MAX_NOTES: usize = 20_000;
const MAX_SECONDS: f64 = 600.0;

/// Plays an audio file once, without waiting for it.
pub fn play_file(path: &Path, volume: f32) -> Result<Child> {
    let volume = volume.clamp(0.0, 1.5);
    let child = Command::new("pw-play")
        .arg("--volume")
        .arg(format!("{volume:.2}"))
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    match child {
        Ok(child) => Ok(child),
        // mpv is the fallback for systems without PipeWire's tools.
        Err(_) => Command::new("mpv")
            .args(["--no-video", "--really-quiet"])
            .arg(format!("--volume={}", (volume * 100.0).round()))
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("could not run pw-play or mpv"),
    }
}

/// The short sound played when a reply arrives. Missing files are skipped
/// quietly after one warning, so a moved file doesn't spam the log.
pub fn chime(settings: &config::Sound) {
    let path = settings.reply_chime.trim();
    if path.is_empty() || settings.chime_volume <= 0.0 {
        return;
    }
    let path = config::expand_home(path);
    if !path.exists() {
        static WARNED: Mutex<bool> = Mutex::new(false);
        if let Ok(mut warned) = WARNED.lock()
            && !*warned
        {
            *warned = true;
            eprintln!("reca: reply chime {} is missing", path.display());
        }
        return;
    }
    match play_file(&path, settings.chime_volume) {
        Ok(mut child) => {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
        Err(error) => eprintln!("reca: reply chime: {error:#}"),
    }
}

/// The soundfont FluidSynth renders with: the configured one, the one RECA
/// was built with, or a system one.
pub fn soundfont(settings: &config::Sound) -> Result<PathBuf> {
    let configured = settings.soundfont.trim();
    if !configured.is_empty() {
        let path = config::expand_home(configured);
        if path.exists() {
            return Ok(path);
        }
        bail!("the soundfont {} doesn't exist", path.display());
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(built) = option_env!("RECA_SOUNDFONT") {
        candidates.push(built.into());
    }
    let mut dirs = vec![
        PathBuf::from("/run/current-system/sw/share/soundfonts"),
        PathBuf::from("/usr/share/soundfonts"),
        PathBuf::from("/usr/share/sounds/sf2"),
    ];
    if let Some(data) = dirs::data_dir() {
        dirs.push(data.join("soundfonts"));
    }
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".nix-profile/share/soundfonts"));
    }
    for dir in dirs {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut found: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension().is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("sf2") || ext.eq_ignore_ascii_case("sf3")
                    })
                })
                .collect();
            found.sort();
            candidates.extend(found);
        }
    }
    candidates
        .into_iter()
        .find(|path| path.exists())
        .context("no General MIDI soundfont found; set [sound] soundfont in RECA's settings")
}

fn fluidsynth() -> PathBuf {
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join("fluidsynth"))
            .find(|candidate| candidate.exists())
    });
    on_path
        .or_else(|| option_env!("RECA_FLUIDSYNTH").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("fluidsynth"))
}

/// Renders a MIDI file to WAV.
pub async fn render(midi: &Path, wav: &Path, soundfont: &Path) -> Result<()> {
    let output = tokio::time::timeout(
        Duration::from_secs(60),
        Command::new(fluidsynth())
            .args(["-n", "-i", "-q", "-g", "1.0", "-r", "44100", "-F"])
            .arg(wav)
            .arg(soundfont)
            .arg(midi)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .context("rendering the music took too long")?
    .context("could not run fluidsynth (is it installed?)")?;
    if !output.status.success() || !wav.exists() {
        bail!(
            "fluidsynth failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

/// A parsed score, ready to become MIDI.
#[derive(Debug, Clone, PartialEq)]
pub struct Score {
    pub tempo: f64,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub program: u8,
    pub drums: bool,
    pub volume: u8,
    pub pan: u8,
    /// (start tick, length in ticks, MIDI note, velocity)
    pub notes: Vec<(u32, u32, u8, u8)>,
    /// Where the track ends, trailing rests included.
    pub end: u32,
}

impl Score {
    /// Reads the agent's score: `{tempo, tracks: [{instrument, drums,
    /// volume, pan, notes}]}`.
    pub fn parse(value: &serde_json::Value) -> Result<Self> {
        let tempo = value["tempo"].as_f64().unwrap_or(110.0);
        if !(20.0..=400.0).contains(&tempo) {
            bail!("tempo must be between 20 and 400 beats per minute");
        }
        let tracks = value["tracks"]
            .as_array()
            .filter(|tracks| !tracks.is_empty())
            .context("tracks must be a non-empty list")?;
        if tracks.len() > 15 {
            bail!("at most 15 tracks");
        }
        let mut parsed = Vec::new();
        let mut total = 0;
        for (index, track) in tracks.iter().enumerate() {
            let drums = track["drums"].as_bool().unwrap_or(false);
            let program = match &track["instrument"] {
                serde_json::Value::Null => 0,
                // "drums", "standard kit": the notes name the drums.
                serde_json::Value::String(name) if drums => instrument(name).unwrap_or(0),
                serde_json::Value::Number(number) => number
                    .as_u64()
                    .filter(|n| *n < 128)
                    .context("instrument numbers are 0-127 (General MIDI)")?
                    as u8,
                serde_json::Value::String(name) => instrument(name).with_context(|| {
                    format!("unknown instrument {name:?}; use a General MIDI name like acoustic_grand_piano, string_ensemble_1 or flute, or a number 0-127")
                })?,
                _ => bail!("instrument must be a name or a number"),
            };
            let notes_text = track["notes"]
                .as_str()
                .with_context(|| format!("track {} needs notes", index + 1))?;
            let velocity = track["velocity"].as_u64().unwrap_or(90).clamp(1, 127) as u8;
            let (notes, end) = parse_notes(notes_text, drums, velocity)
                .with_context(|| format!("track {}", index + 1))?;
            total += notes.len();
            parsed.push(Track {
                program,
                drums,
                volume: track["volume"].as_u64().unwrap_or(100).min(127) as u8,
                pan: (track["pan"].as_i64().unwrap_or(0).clamp(-64, 63) + 64) as u8,
                notes,
                end,
            });
        }
        if total == 0 {
            bail!("the score has no notes");
        }
        if total > MAX_NOTES {
            bail!("the score has more than {MAX_NOTES} notes");
        }
        let score = Self {
            tempo,
            tracks: parsed,
        };
        if score.seconds() > MAX_SECONDS {
            bail!("the score is longer than {} minutes", MAX_SECONDS / 60.0);
        }
        Ok(score)
    }

    pub fn seconds(&self) -> f64 {
        let ticks = self.tracks.iter().map(|track| track.end).max().unwrap_or(0);
        ticks as f64 / TICKS_PER_BEAT as f64 * 60.0 / self.tempo
    }

    /// A type 1 Standard MIDI File.
    pub fn to_midi(&self) -> Vec<u8> {
        let mut file = Vec::new();
        file.extend_from_slice(b"MThd");
        file.extend_from_slice(&6u32.to_be_bytes());
        file.extend_from_slice(&1u16.to_be_bytes());
        file.extend_from_slice(&((self.tracks.len() + 1) as u16).to_be_bytes());
        file.extend_from_slice(&(TICKS_PER_BEAT as u16).to_be_bytes());

        let tempo = (60_000_000.0 / self.tempo).round() as u32;
        let mut conductor = vec![0x00, 0xFF, 0x51, 0x03];
        conductor.extend_from_slice(&tempo.to_be_bytes()[1..]);
        conductor.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
        push_chunk(&mut file, &conductor);

        let mut channel = 0u8;
        for track in &self.tracks {
            let ch = if track.drums {
                9
            } else {
                let current = channel;
                channel += 1;
                if channel == 9 {
                    channel = 10;
                }
                current
            };
            let mut events: Vec<(u32, u8, Vec<u8>)> = vec![
                (0, 0, vec![0xC0 | ch, track.program]),
                (0, 0, vec![0xB0 | ch, 7, track.volume]),
                (0, 0, vec![0xB0 | ch, 10, track.pan]),
            ];
            for &(start, length, note, velocity) in &track.notes {
                // Note-offs sort before note-ons at the same tick.
                events.push((start, 2, vec![0x90 | ch, note, velocity]));
                events.push((start + length, 1, vec![0x80 | ch, note, 0]));
            }
            events.sort_by_key(|(tick, order, _)| (*tick, *order));
            let mut data = Vec::new();
            let mut last = 0;
            for (tick, _, event) in events {
                push_varlen(&mut data, tick - last);
                data.extend_from_slice(&event);
                last = tick;
            }
            data.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);
            push_chunk(&mut file, &data);
        }
        file
    }
}

fn push_chunk(file: &mut Vec<u8>, data: &[u8]) {
    file.extend_from_slice(b"MTrk");
    file.extend_from_slice(&(data.len() as u32).to_be_bytes());
    file.extend_from_slice(data);
}

fn push_varlen(data: &mut Vec<u8>, mut value: u32) {
    let mut bytes = vec![(value & 0x7F) as u8];
    value >>= 7;
    while value > 0 {
        bytes.push(((value & 0x7F) as u8) | 0x80);
        value >>= 7;
    }
    bytes.reverse();
    data.extend_from_slice(&bytes);
}

/// Notes are whitespace-separated tokens played one after another:
/// `C4/4` (a quarter-note middle C), `F#3/8.` (dotted eighth), `Bb4/8t`
/// (eighth triplet), `C4+E4+G4/2` (a chord), `r/4` (a rest), `60/16` (a MIDI
/// number), `kick/8` (a drum name), with an optional `!velocity` suffix.
/// A token without a length reuses the previous length. `|` is ignored.
type Notes = Vec<(u32, u32, u8, u8)>;

/// The notes and the tick where the sequence ends.
fn parse_notes(text: &str, drums: bool, velocity: u8) -> Result<(Notes, u32)> {
    let mut notes = Vec::new();
    let mut tick = 0u32;
    let mut length = TICKS_PER_BEAT;
    for token in text.split_whitespace() {
        if token == "|" {
            continue;
        }
        let (body, token_velocity) = match token.split_once('!') {
            Some((body, v)) => (
                body,
                v.parse::<u8>()
                    .ok()
                    .filter(|v| (1..=127).contains(v))
                    .with_context(|| format!("{token:?}: velocity must be 1-127"))?,
            ),
            None => (token, velocity),
        };
        let (pitches, duration) = match body.split_once('/') {
            Some((pitches, duration)) => (pitches, Some(duration)),
            None => (body, None),
        };
        if let Some(duration) = duration {
            length = parse_duration(duration).with_context(|| format!("{token:?}"))?;
        }
        let pitches = pitches.trim();
        if !(pitches.eq_ignore_ascii_case("r") || pitches.eq_ignore_ascii_case("rest")) {
            for pitch in pitches.split('+') {
                let note = if drums {
                    drum(pitch).or_else(|| parse_pitch(pitch))
                } else {
                    parse_pitch(pitch)
                }
                .with_context(|| {
                    if drums {
                        format!("{pitch:?} isn't a drum name (kick, snare, hat, open_hat, crash, ride, tom_low, tom_mid, tom_high, clap, rim, cowbell, tambourine, shaker) or a MIDI number")
                    } else {
                        format!("{pitch:?} isn't a note like C4, F#3, Bb5 or a MIDI number")
                    }
                })?;
                // Slightly shorter than the slot so repeated notes re-attack.
                notes.push((tick, (length * 95 / 100).max(1), note, token_velocity));
            }
        }
        tick = tick
            .checked_add(length)
            .context("the track is far too long")?;
    }
    Ok((notes, tick))
}

/// `4` is a quarter note; `.` dots it, `t` makes it a triplet.
fn parse_duration(text: &str) -> Result<u32> {
    let mut digits = text;
    let mut factor = 1.0;
    loop {
        if let Some(rest) = digits.strip_suffix('.') {
            factor *= 1.5;
            digits = rest;
        } else if let Some(rest) = digits.strip_suffix('t') {
            factor *= 2.0 / 3.0;
            digits = rest;
        } else {
            break;
        }
    }
    let divisor: f64 = digits
        .parse()
        .ok()
        .filter(|d: &f64| [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0].contains(d))
        .context(
            "lengths are /1, /2, /4, /8, /16, /32 or /64, optionally dotted (/4.) or triplet (/8t)",
        )?;
    let ticks = TICKS_PER_BEAT as f64 * 4.0 / divisor * factor;
    if ticks > 100_000.0 {
        bail!("that's too many dots");
    }
    Ok(ticks.round() as u32)
}

fn parse_pitch(text: &str) -> Option<u8> {
    if let Ok(number) = text.parse::<u8>() {
        return (number < 128).then_some(number);
    }
    let mut chars = text.chars();
    let letter = chars.next()?.to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest: String = chars.collect();
    let accidentals = rest.chars().take_while(|c| *c == '#' || *c == 'b').count();
    let shift: i32 = rest
        .chars()
        .take(accidentals)
        .map(|c| if c == '#' { 1 } else { -1 })
        .sum();
    let octave_text = &rest[accidentals..];
    let octave: i32 = if octave_text.is_empty() {
        4
    } else {
        octave_text.parse().ok().filter(|o| (-1..=9).contains(o))?
    };
    let note = (octave + 1) * 12 + base + shift;
    (0..128).contains(&note).then_some(note as u8)
}

fn drum(name: &str) -> Option<u8> {
    Some(match name.to_lowercase().replace('-', "_").as_str() {
        "kick" | "bass_drum" | "bd" => 36,
        "rim" | "side_stick" => 37,
        "snare" | "sd" => 38,
        "clap" => 39,
        "snare2" | "electric_snare" => 40,
        "tom_floor" | "floor_tom" => 41,
        "hat" | "hihat" | "closed_hat" | "hh" => 42,
        "tom_low" | "low_tom" => 45,
        "pedal_hat" => 44,
        "open_hat" | "oh" => 46,
        "tom_mid" | "mid_tom" => 47,
        "tom_high" | "high_tom" => 50,
        "crash" => 49,
        "ride" => 51,
        "china" => 52,
        "ride_bell" => 53,
        "tambourine" => 54,
        "splash" => 55,
        "cowbell" => 56,
        "bongo_high" => 60,
        "bongo_low" => 61,
        "conga" | "conga_high" => 63,
        "conga_low" => 64,
        "timbale" => 65,
        "agogo" => 67,
        "cabasa" => 69,
        "shaker" | "maracas" => 70,
        "whistle" => 72,
        "guiro" => 74,
        "claves" => 75,
        "woodblock" | "wood_block" => 76,
        "cuica" => 79,
        "triangle" => 81,
        _ => return None,
    })
}

/// General MIDI program names (snake_case), in program order.
const INSTRUMENTS: [&str; 128] = [
    "acoustic_grand_piano",
    "bright_acoustic_piano",
    "electric_grand_piano",
    "honky_tonk_piano",
    "electric_piano_1",
    "electric_piano_2",
    "harpsichord",
    "clavinet",
    "celesta",
    "glockenspiel",
    "music_box",
    "vibraphone",
    "marimba",
    "xylophone",
    "tubular_bells",
    "dulcimer",
    "drawbar_organ",
    "percussive_organ",
    "rock_organ",
    "church_organ",
    "reed_organ",
    "accordion",
    "harmonica",
    "tango_accordion",
    "acoustic_guitar_nylon",
    "acoustic_guitar_steel",
    "electric_guitar_jazz",
    "electric_guitar_clean",
    "electric_guitar_muted",
    "overdriven_guitar",
    "distortion_guitar",
    "guitar_harmonics",
    "acoustic_bass",
    "electric_bass_finger",
    "electric_bass_pick",
    "fretless_bass",
    "slap_bass_1",
    "slap_bass_2",
    "synth_bass_1",
    "synth_bass_2",
    "violin",
    "viola",
    "cello",
    "contrabass",
    "tremolo_strings",
    "pizzicato_strings",
    "orchestral_harp",
    "timpani",
    "string_ensemble_1",
    "string_ensemble_2",
    "synth_strings_1",
    "synth_strings_2",
    "choir_aahs",
    "voice_oohs",
    "synth_voice",
    "orchestra_hit",
    "trumpet",
    "trombone",
    "tuba",
    "muted_trumpet",
    "french_horn",
    "brass_section",
    "synth_brass_1",
    "synth_brass_2",
    "soprano_sax",
    "alto_sax",
    "tenor_sax",
    "baritone_sax",
    "oboe",
    "english_horn",
    "bassoon",
    "clarinet",
    "piccolo",
    "flute",
    "recorder",
    "pan_flute",
    "blown_bottle",
    "shakuhachi",
    "whistle",
    "ocarina",
    "lead_square",
    "lead_sawtooth",
    "lead_calliope",
    "lead_chiff",
    "lead_charang",
    "lead_voice",
    "lead_fifths",
    "lead_bass",
    "pad_new_age",
    "pad_warm",
    "pad_polysynth",
    "pad_choir",
    "pad_bowed",
    "pad_metallic",
    "pad_halo",
    "pad_sweep",
    "fx_rain",
    "fx_soundtrack",
    "fx_crystal",
    "fx_atmosphere",
    "fx_brightness",
    "fx_goblins",
    "fx_echoes",
    "fx_sci_fi",
    "sitar",
    "banjo",
    "shamisen",
    "koto",
    "kalimba",
    "bagpipe",
    "fiddle",
    "shanai",
    "tinkle_bell",
    "agogo",
    "steel_drums",
    "woodblock",
    "taiko_drum",
    "melodic_tom",
    "synth_drum",
    "reverse_cymbal",
    "guitar_fret_noise",
    "breath_noise",
    "seashore",
    "bird_tweet",
    "telephone_ring",
    "helicopter",
    "applause",
    "gunshot",
];

/// A General MIDI program by name, forgiving about case, spaces and a few
/// everyday names.
fn instrument(name: &str) -> Option<u8> {
    let key = name.trim().to_lowercase().replace([' ', '-'], "_");
    let alias = match key.as_str() {
        "piano" | "grand_piano" => "acoustic_grand_piano",
        "electric_piano" | "rhodes" => "electric_piano_1",
        "organ" => "drawbar_organ",
        "guitar" | "nylon_guitar" => "acoustic_guitar_nylon",
        "steel_guitar" => "acoustic_guitar_steel",
        "electric_guitar" => "electric_guitar_clean",
        "bass" => "electric_bass_finger",
        "strings" => "string_ensemble_1",
        "choir" => "choir_aahs",
        "harp" => "orchestral_harp",
        "sax" | "saxophone" => "alto_sax",
        "horn" => "french_horn",
        "brass" => "brass_section",
        "bells" => "tubular_bells",
        "square" | "chiptune" => "lead_square",
        "saw" | "sawtooth" | "synth_lead" => "lead_sawtooth",
        "pad" | "synth_pad" => "pad_warm",
        "rain" => "fx_rain",
        "bird" => "bird_tweet",
        "phone" | "telephone" => "telephone_ring",
        other => other,
    };
    INSTRUMENTS
        .iter()
        .position(|candidate| *candidate == alias)
        .map(|index| index as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pitches_and_lengths() {
        assert_eq!(parse_pitch("C4"), Some(60));
        assert_eq!(parse_pitch("A4"), Some(69));
        assert_eq!(parse_pitch("F#3"), Some(54));
        assert_eq!(parse_pitch("Bb4"), Some(70));
        assert_eq!(parse_pitch("C-1"), Some(0));
        assert_eq!(parse_pitch("H4"), None);
        assert_eq!(parse_pitch("C999999999"), None);
        assert!(parse_duration(&format!("1{}", ".".repeat(60))).is_err());
        assert_eq!(parse_duration("4").unwrap(), 480);
        assert_eq!(parse_duration("8.").unwrap(), 360);
        assert_eq!(parse_duration("8t").unwrap(), 160);
        assert!(parse_duration("3").is_err());
    }

    #[test]
    fn notes_chords_rests_and_drums() {
        let notes = parse_notes("C4/4 C4+E4+G4/2 r/4 | 60 kick", false, 90);
        assert!(notes.is_err()); // "kick" is not a pitch outside drum tracks.
        let (notes, end) = parse_notes("C4/4 C4+E4+G4/2 r/4 | 60!100", false, 90).unwrap();
        assert_eq!(end, 480 * 5);
        assert_eq!(notes.len(), 5);
        assert_eq!(notes[1].0, 480);
        assert_eq!(notes[4], (480 * 4, 456, 60, 100)); // keeps the rest's length
        let (drums, _) = parse_notes("kick/8 hat snare hat", true, 90).unwrap();
        assert_eq!(
            drums.iter().map(|n| n.2).collect::<Vec<_>>(),
            [36, 42, 38, 42]
        );
    }

    #[test]
    fn scores_become_midi() {
        let score = Score::parse(&json!({
            "tempo": 120,
            "tracks": [
                {"instrument": "piano", "notes": "C4/4 E4 G4 C5/1"},
                {"drums": true, "notes": "kick/4 snare kick snare"}
            ]
        }))
        .unwrap();
        assert_eq!(score.tracks[0].program, 0);
        assert!((score.seconds() - 3.5).abs() < 0.01);
        let midi = score.to_midi();
        assert_eq!(&midi[0..4], b"MThd");
        assert_eq!(u16::from_be_bytes([midi[10], midi[11]]), 3);
        assert!(
            Score::parse(&json!({"tracks": [{"instrument": "kazoo", "notes": "C4"}]})).is_err()
        );
        let kit =
            json!({"tracks": [{"instrument": "standard_kit", "drums": true, "notes": "kick"}]});
        assert_eq!(Score::parse(&kit).unwrap().tracks[0].program, 0);
        assert!(Score::parse(&json!({"tracks": []})).is_err());
        assert_eq!(instrument("String Ensemble 1"), Some(48));
        assert_eq!(instrument("gunshot"), Some(127));
    }

    #[test]
    fn varlen_encoding() {
        let mut data = Vec::new();
        push_varlen(&mut data, 0x3FFF);
        assert_eq!(data, [0xFF, 0x7F]);
        data.clear();
        push_varlen(&mut data, 0);
        assert_eq!(data, [0]);
    }
}
