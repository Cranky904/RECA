//! A few spoken commands that mean exactly one thing ("next song", "volume
//! 40%"). RECA does those itself, in a fraction of a second. Everything
//! else, and what doesn't work out here, goes to the agent.

use crate::media;
use anyhow::{Result, bail};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub enum Quick {
    Media(&'static str),
    Volume(Value),
}

impl Quick {
    /// Does it. An error means that there was nothing to do it to, so perhaps
    /// something else was meant.
    pub async fn run(self) -> Result<String> {
        match self {
            Self::Media(action) => {
                let done = media::media(&json!({"action": action})).await?;
                if !done.starts_with("Done.") {
                    bail!("{done}");
                }
                Ok(done)
            }
            Self::Volume(arguments) => media::volume(&arguments).await,
        }
    }
}

/// What a request asks for, if it's one of those commands and nothing more.
pub fn parse(spoken: &str) -> Option<Quick> {
    let text = spoken.to_lowercase().replace('%', " percent ");
    let mut words: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric() && c != '\'')
        .filter(|word| !word.is_empty())
        .collect();
    while let [polite, rest @ ..] = words.as_slice()
        && ["hey", "reca", "ok", "okay", "please"].contains(polite)
    {
        words = rest.to_vec();
    }
    if let [rest @ .., "please"] = words.as_slice() {
        words = rest.to_vec();
    }
    if let Some(level) = level(&words) {
        return Some(Quick::Volume(json!({"level": level})));
    }
    // "the" and "this" change nothing.
    words.retain(|word| *word != "the" && *word != "this");
    let volume = |arguments: Value| Some(Quick::Volume(arguments));
    match words.join(" ").as_str() {
        "pause" | "pause music" | "pause song" | "pause video" => Some(Quick::Media("pause")),
        "resume" | "unpause" | "resume music" | "resume song" | "resume video"
        | "unpause music" | "unpause video" => Some(Quick::Media("play")),
        "next song" | "next track" | "skip song" | "skip track" | "skip to next song" => {
            Some(Quick::Media("next"))
        }
        "previous song" | "previous track" => Some(Quick::Media("previous")),
        "mute" | "mute sound" | "mute volume" | "mute audio" => volume(json!({"mute": true})),
        "unmute" | "unmute sound" | "unmute volume" | "unmute audio" => {
            volume(json!({"mute": false}))
        }
        "mute mic" | "mute microphone" | "mute my mic" | "mute my microphone" => {
            volume(json!({"target": "mic", "mute": true}))
        }
        "unmute mic" | "unmute microphone" | "unmute my mic" | "unmute my microphone" => {
            volume(json!({"target": "mic", "mute": false}))
        }
        "volume up" | "turn volume up" | "turn up volume" => volume(json!({"change": 10})),
        "volume down" | "turn volume down" | "turn down volume" => volume(json!({"change": -10})),
        _ => None,
    }
}

/// "(set|turn) (the) volume (to) 40 (percent)".
fn level(words: &[&str]) -> Option<u32> {
    let words = match words {
        ["set" | "turn", rest @ ..] => rest,
        words => words,
    };
    let words = words.strip_prefix(&["the"]).unwrap_or(words);
    let words = words.strip_prefix(&["volume"])?;
    let words = words.strip_prefix(&["to"]).unwrap_or(words);
    let number = match words {
        [number] | [number, "percent"] => number,
        _ => return None,
    };
    number.parse().ok().filter(|level| *level <= 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_commands_count() {
        let volume = |arguments| Some(Quick::Volume(arguments));
        for (spoken, meant) in [
            ("Pause.", Some(Quick::Media("pause"))),
            ("Pause the music, please.", Some(Quick::Media("pause"))),
            ("Okay, next song!", Some(Quick::Media("next"))),
            ("Skip this song.", Some(Quick::Media("next"))),
            ("Hey RECA, resume the video.", Some(Quick::Media("play"))),
            ("Volume 40%.", volume(json!({"level": 40}))),
            (
                "Set the volume to 25 percent.",
                volume(json!({"level": 25})),
            ),
            ("Turn the volume up.", volume(json!({"change": 10}))),
            (
                "Mute my mic.",
                volume(json!({"target": "mic", "mute": true})),
            ),
            ("Unmute.", volume(json!({"mute": false}))),
        ] {
            assert_eq!(parse(spoken), meant, "{spoken}");
        }
        for spoken in [
            "",
            "Please.",
            "Stop.",
            "Next.",
            "Play some music.",
            "Pause the music and open Firefox.",
            "Pause it in ten minutes.",
            "Don't pause the music.",
            "Next song, and tell me what it is.",
            "Set the volume of Spotify to 40%.",
            "Set the volume to 400%.",
            "Volume?",
            "Turn the volume up by 5.",
            "Mute Discord.",
        ] {
            assert_eq!(parse(spoken), None, "{spoken}");
        }
    }
}
