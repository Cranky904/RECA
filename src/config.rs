//! `~/.config/reca/config.toml`. Every setting is optional; missing files and
//! missing keys use the defaults below. The daemon watches the file, so edits
//! (by hand or by the agent's settings tools) apply without a restart.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    str::FromStr,
    time::SystemTime,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub hotkey: Hotkey,
    pub speech: Speech,
    pub audio: Audio,
    pub agent: Agent,
    pub computer: Computer,
    pub intuition: Intuition,
    pub sound: Sound,
    pub context: RequestContext,
    pub popup: Popup,
    pub discord: Discord,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: Hotkey::default(),
            speech: Speech::default(),
            audio: Audio::default(),
            agent: Agent::default(),
            computer: Computer::default(),
            intuition: Intuition::default(),
            sound: Sound::default(),
            context: RequestContext::default(),
            popup: Popup::default(),
            discord: Discord::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkey {
    /// evdev key names. All must be held; the last one is the trigger.
    pub keys: Vec<String>,
    /// A quick tap starts hands-free recording; the next press ends it.
    pub tap_to_latch: bool,
    pub tap_ms: u64,
    /// Two taps this close together while the agent works cancel it.
    pub double_tap_ms: u64,
}

impl Default for Hotkey {
    fn default() -> Self {
        Self {
            keys: vec!["KEY_RIGHTCTRL".into()],
            tap_to_latch: true,
            tap_ms: 250,
            double_tap_ms: 450,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Speech {
    /// A model name (`ggml-<name>.bin` in the model directories) or a path.
    pub model: String,
    /// Silero VAD model name or path, used to trim silence. Empty disables it.
    pub vad: String,
    /// Languages auto-detection may choose from. Empty: any language.
    pub languages: Vec<String>,
    /// Vocabulary/style hint for Whisper, written as a natural sentence.
    pub prompt: String,
    pub gpu_device: i32,
    pub threads: i32,
    pub flash_attention: bool,
}

impl Default for Speech {
    fn default() -> Self {
        Self {
            model: "large-v3-turbo-q8_0".into(),
            vad: "silero-v5.1.2".into(),
            languages: vec!["en".into()],
            prompt: String::new(),
            gpu_device: 0,
            threads: 4,
            flash_attention: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Audio {
    /// Part of the input device's name. Empty: the default microphone.
    pub device: String,
    /// Keep recording this long after the key is released, unless the user has
    /// already finished speaking.
    pub tail_ms: u64,
    /// Shorter recordings are discarded.
    pub min_duration_ms: u64,
    pub max_duration_s: u64,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            device: String::new(),
            tail_ms: 150,
            min_duration_ms: 250,
            max_duration_s: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Agent {
    /// Claude Code model alias (`sonnet`, `opus`, `haiku`), a specific version
    /// (`sonnet 5.6`) or a full model ID; see [`model_id`].
    pub model: String,
    /// Claude Code effort level (`low`, `medium`, `high`, `xhigh`, `max`). Empty: CLI default.
    pub effort: String,
    /// Claude Code fast mode: quicker replies, billed as extra usage, so it
    /// needs extra usage turned on for your Claude account.
    pub fast_mode: bool,
    /// Claude Code permission mode, e.g. `bypassPermissions`, `acceptEdits`, `default`.
    pub permission_mode: String,
    /// Ask in a panel before risky shell commands (permanent deletes, root,
    /// power and session, killing processes, destructive git).
    pub ask_before_risky: bool,
    /// The `claude` executable.
    pub claude_path: String,
    /// Start a fresh conversation after this long without requests, so old
    /// context isn't re-sent forever. Memory carries over. 0 disables it.
    pub new_session_after_idle_minutes: u64,
}

impl Default for Agent {
    fn default() -> Self {
        Self {
            model: "sonnet".into(),
            effort: "low".into(),
            fast_mode: false,
            permission_mode: "bypassPermissions".into(),
            ask_before_risky: true,
            claude_path: "claude".into(),
            new_session_after_idle_minutes: 60,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Computer {
    /// Let the agent press keys, type, and use the mouse.
    pub enabled: bool,
    /// Tint the cursor's outline while the agent is in control.
    pub blue_cursor: bool,
    /// Your XCursor theme and size (as in XCURSOR_THEME / XCURSOR_SIZE).
    pub cursor_theme: String,
    pub cursor_size: u32,
    pub cursor_color: String,
}

impl Default for Computer {
    fn default() -> Self {
        Self {
            enabled: true,
            blue_cursor: true,
            cursor_theme: std::env::var("XCURSOR_THEME")
                .ok()
                .filter(|theme| !theme.is_empty())
                .unwrap_or_else(|| "Bibata-Modern-Classic".into()),
            cursor_size: std::env::var("XCURSOR_SIZE")
                .ok()
                .and_then(|size| size.parse().ok())
                .unwrap_or(24),
            cursor_color: "#3B82F6".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Intuition {
    /// Let the agent set triggers that wake it up by itself.
    pub enabled: bool,
    /// At most this many triggers fire per hour, so a noisy one can't eat your limits.
    pub max_per_hour: u32,
}

impl Default for Intuition {
    fn default() -> Self {
        Self {
            enabled: true,
            max_per_hour: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sound {
    /// Played when a reply arrives. Empty: none.
    pub reply_chime: String,
    /// 0.0–1.0 (1.0 is the file's own loudness).
    pub chime_volume: f32,
    /// Loudness of music the agent plays.
    pub music_volume: f32,
    /// A General MIDI soundfont (.sf2) for music. Empty: the bundled one.
    pub soundfont: String,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            reply_chime: "~/Music/Sound Effects/reca-notification.mp3".into(),
            chime_volume: 0.4,
            music_volume: 0.7,
            soundfont: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestContext {
    /// Tell the agent which window was focused when you spoke.
    pub window: bool,
    /// Attach text highlighted at most this many seconds before you spoke.
    /// 0 never attaches it.
    pub selection_seconds: u64,
}

impl Default for RequestContext {
    fn default() -> Self {
        Self {
            window: true,
            selection_seconds: 120,
        }
    }
}

/// The popup's surface styles (see popup/Glass.qml).
pub const STYLES: [&str; 23] = [
    "classic",
    "smoked",
    "midnight",
    "frost",
    "solid",
    "graphite",
    "obsidian",
    "slate",
    "mist",
    "liquid",
    "clear",
    "aurora",
    "holo",
    "grain",
    "starlight",
    "tide",
    "bubble",
    "shimmer",
    "ember",
    "retro",
    "lava",
    "prism",
    "fireflies",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Popup {
    /// One of `STYLES`.
    pub style: String,
    /// `#rrggbb`: the spark, the speaking glow, hands-free edge and badges.
    pub accent: String,
    /// Shows for a moment what RECA understood.
    pub show_heard: bool,
}

impl Default for Popup {
    fn default() -> Self {
        Self {
            style: "classic".into(),
            accent: "#3B82F6".into(),
            show_heard: true,
        }
    }
}

/// What a Discord user may do. Anyone not listed is `Ignore`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    /// Their messages are dropped unread.
    Block,
    /// RECA never answers; their messages are forwarded to you, without
    /// Claude seeing them.
    #[default]
    Ignore,
    /// Their own separate chat with web browsing: nothing on this computer.
    Friend,
    /// Everything you can do yourself, in your own conversation.
    Admin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Discord {
    /// Your own user ID: an admin, and where "send me …" goes.
    #[serde(deserialize_with = "user_id")]
    pub owner: String,
    /// How many messages each friend may send a day.
    pub friend_messages_per_day: u32,
    /// User ID → access.
    pub users: BTreeMap<String, Access>,
}

impl Default for Discord {
    fn default() -> Self {
        Self {
            owner: String::new(),
            friend_messages_per_day: 15,
            users: BTreeMap::new(),
        }
    }
}

impl Discord {
    pub fn owner(&self) -> Option<u64> {
        self.owner.trim().parse().ok()
    }

    pub fn access(&self, user: u64) -> Access {
        if self.owner() == Some(user) {
            return Access::Admin;
        }
        self.users
            .get(&user.to_string())
            .copied()
            .unwrap_or_default()
    }

    /// You and everyone listed, except the blocked.
    pub fn people(&self) -> Vec<u64> {
        let owner = self.owner();
        let listed = self
            .users
            .keys()
            .filter_map(|id| id.parse().ok())
            .filter(|user| Some(*user) != owner && self.access(*user) != Access::Block);
        owner.into_iter().chain(listed).collect()
    }

    fn validate(&self) -> Result<()> {
        let valid = |id: &str| id.parse::<u64>().is_ok_and(|id| id != 0);
        if !self.owner.trim().is_empty() && !valid(self.owner.trim()) {
            bail!("discord.owner must be a Discord user ID (a long number)");
        }
        if let Some(id) = self.users.keys().find(|id| !valid(id)) {
            bail!("discord.users: {id:?} is not a Discord user ID (a long number)");
        }
        Ok(())
    }
}

/// A Discord ID, with or without quotes.
fn user_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(u64),
        Text(String),
    }
    Ok(match Id::deserialize(deserializer)? {
        Id::Number(id) => id.to_string(),
        Id::Text(id) => id,
    })
}

/// The Discord bot's token, in the config directory.
pub const DISCORD_TOKEN: &str = "discord-token";
/// The Claude token friends' chats run on (from `claude setup-token`).
pub const FRIENDS_TOKEN: &str = "friends-claude-token";

/// A copy of the settings that last worked, in the data directory.
const LAST_SETTINGS: &str = "last-settings.toml";

pub fn secret_path(name: &str) -> Result<PathBuf> {
    Ok(config_dir()?.join(name))
}

pub fn read_secret(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(secret_path(name).ok()?).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Saves a secret in a file only you can read.
pub fn write_secret(name: &str, secret: &str) -> Result<PathBuf> {
    let path = secret_path(name)?;
    let parent = path.parent().context("path has no parent directory")?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let temporary = parent.join(format!(".{name}.tmp"));
    let _ = std::fs::remove_file(&temporary); // A leftover could have other permissions.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut file| file.write_all(secret.as_bytes()))
        .with_context(|| format!("writing {}", temporary.display()))?;
    std::fs::rename(&temporary, &path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(path)
}

pub fn is_hex_color(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|hex| hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()))
}

/// `~/…` → the home directory.
pub fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()
            .map(|home| home.join(rest))
            .unwrap_or_else(|| PathBuf::from(path)),
        None => PathBuf::from(path),
    }
}

pub fn config_dir() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("no user config directory")?
        .join("reca"))
}

pub fn data_dir() -> Result<PathBuf> {
    Ok(dirs::data_dir()
        .context("no user data directory")?
        .join("reca"))
}

pub fn config_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("config.toml"))
}

pub fn runtime_dir() -> PathBuf {
    dirs::runtime_dir().unwrap_or_else(std::env::temp_dir)
}

/// The `reca` executable. A rebuild replaces the file a running RECA was
/// started from; Linux then reports its path as `/…/reca (deleted)`, which
/// nothing can start. The new build is at the original path.
pub fn executable() -> Result<PathBuf> {
    let path = std::env::current_exe().context("locating the reca executable")?;
    Ok(undeleted(path))
}

fn undeleted(path: PathBuf) -> PathBuf {
    match path
        .to_str()
        .and_then(|text| text.strip_suffix(" (deleted)"))
    {
        Some(original) if !path.exists() => PathBuf::from(original),
        _ => path,
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        Self::load_from(&config_path()?)
    }

    /// For starting up: when the file has a mistake in it, the settings that
    /// last worked and what's wrong. RECA used to go on with those while it
    /// ran, so they shouldn't be gone after the next login.
    pub fn load_or_last() -> Result<(Self, Option<anyhow::Error>)> {
        Self::load_or_last_from(&config_path()?, &data_dir()?.join(LAST_SETTINGS))
    }

    fn load_or_last_from(path: &Path, last: &Path) -> Result<(Self, Option<anyhow::Error>)> {
        match Self::load_from(path) {
            Ok(config) => {
                config.remember_at(last);
                Ok((config, None))
            }
            Err(error) if last.exists() => match Self::load_from(last) {
                Ok(config) => Ok((config, Some(error))),
                Err(_) => Err(error),
            },
            Err(error) => Err(error),
        }
    }

    /// Keeps these settings for [`Self::load_or_last`].
    pub fn remember(&self) {
        match data_dir() {
            Ok(dir) => self.remember_at(&dir.join(LAST_SETTINGS)),
            Err(error) => eprintln!("reca: could not keep a copy of the settings: {error:#}"),
        }
    }

    fn remember_at(&self, last: &Path) {
        let saved = toml::to_string_pretty(self)
            .context("encoding")
            .and_then(|text| write_atomic(last, text.as_bytes()));
        if let Err(error) = saved {
            eprintln!("reca: could not keep a copy of the settings: {error:#}");
        }
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        };
        let config: Self =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        parse_keys(&self.hotkey.keys)?;
        if self.agent.model.trim().is_empty() {
            bail!("agent.model must not be empty");
        }
        if !STYLES.contains(&self.popup.style.as_str()) {
            bail!("popup.style must be one of {}", STYLES.join(", "));
        }
        if !is_hex_color(&self.popup.accent) {
            bail!("popup.accent must be a colour like \"#3B82F6\"");
        }
        self.discord.validate()
    }

    /// Model directories, in search order. NoKeyboard's directory is included
    /// so its downloaded models are reused instead of fetched twice.
    pub fn model_dirs() -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Ok(data) = data_dir() {
            dirs.push(data.join("models"));
        }
        if let Some(data) = dirs::data_dir() {
            dirs.push(data.join("nokeyboard").join("models"));
        }
        dirs
    }

    pub fn resolve_model(name: &str) -> Option<PathBuf> {
        let direct = expand_home(name);
        if name.contains('/') || name.ends_with(".bin") {
            return direct.exists().then_some(direct);
        }
        Self::model_dirs()
            .into_iter()
            .map(|dir| dir.join(format!("ggml-{name}.bin")))
            .find(|path| path.exists())
    }
}

/// Parses evdev key names such as `KEY_RIGHTCTRL`. Names are case-insensitive
/// and the `KEY_` prefix is optional.
pub fn parse_keys(keys: &[String]) -> Result<Vec<evdev::KeyCode>> {
    if keys.is_empty() {
        bail!("hotkey.keys must contain at least one key");
    }
    keys.iter().map(|key| parse_key(key)).collect()
}

pub fn parse_key(key: &str) -> Result<evdev::KeyCode> {
    let upper = key.trim().to_uppercase();
    let name = if upper.starts_with("KEY_") || upper.starts_with("BTN_") {
        upper
    } else {
        format!("KEY_{upper}")
    };
    evdev::KeyCode::from_str(&name).map_err(|_| anyhow::anyhow!("unknown key name {key:?}"))
}

/// The name Claude Code's `--model` takes for a model setting. A bare alias
/// (`sonnet`) means whatever version the installed Claude Code maps it to,
/// which trails new releases, so `sonnet 5.6` is spelled out as
/// `claude-sonnet-5-6`. Anything else (full IDs included) is passed through.
pub fn model_id(model: &str) -> String {
    let model = model.trim();
    let lower = model.to_lowercase();
    let mut parts = lower
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '.' | '_'))
        .filter(|part| !part.is_empty() && *part != "claude");
    let family = parts.next().unwrap_or_default();
    let version: Vec<&str> = parts.collect();
    let is_family = !family.is_empty() && family.chars().all(|c| c.is_ascii_alphabetic());
    let is_version = !version.is_empty()
        && version
            .iter()
            .all(|part| part.chars().all(|c| c.is_ascii_digit()));
    if is_family && is_version {
        format!("claude-{family}-{}", version.join("-"))
    } else {
        model.to_owned()
    }
}

/// Updates one value in the config file, keeping the rest of the file
/// (including comments) intact, and validates the result before writing.
pub fn set_value(section: &str, key: &str, value: toml_edit::Item) -> Result<()> {
    let path = config_path()?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    let mut document: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("parsing {}", path.display()))?;
    if !document
        .get(section)
        .is_some_and(|item| item.is_table_like())
    {
        document[section] = toml_edit::table();
    }
    document[section][key] = value;
    let updated = document.to_string();
    let config: Config = toml::from_str(&updated).context("the new value is invalid")?;
    config.validate()?;
    write_atomic(&path, updated.as_bytes())
}

/// Replaces a file in one step. A link (to a dotfiles repository, say) stays
/// one, and the file it leads to is replaced, unless that can't be changed.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if path.is_symlink()
        && let Ok(target) = path.canonicalize()
        && replace(&target, bytes).is_ok()
    {
        return Ok(());
    }
    replace(path, bytes)
}

fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("path has no parent directory")?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let temporary = parent.join(format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("reca")
    ));
    // On disk before it replaces the old file: after a power cut, some file
    // systems otherwise leave an empty one.
    std::fs::File::create(&temporary)
        .and_then(|mut file| {
            if let Ok(old) = std::fs::metadata(path) {
                file.set_permissions(old.permissions())?;
            }
            file.write_all(bytes)?;
            file.sync_data()
        })
        .with_context(|| format!("writing {}", temporary.display()))?;
    std::fs::rename(&temporary, path).with_context(|| format!("replacing {}", path.display()))
}

/// Reads one of RECA's own JSON files; a missing one is empty. A damaged one
/// is put aside (`….broken`) rather than keeping RECA from starting.
pub fn read_json<T: DeserializeOwned + Default>(path: &Path) -> Result<T> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => Ok(value),
        Err(error) => {
            let mut aside = path.as_os_str().to_owned();
            aside.push(".broken");
            let aside = PathBuf::from(aside);
            std::fs::rename(path, &aside)
                .with_context(|| format!("putting aside {}", path.display()))?;
            eprintln!(
                "reca: {} is damaged ({error}); starting without it (kept as {})",
                path.display(),
                aside.display()
            );
            Ok(T::default())
        }
    }
}

pub fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

/// Tells when a file has changed and the change is complete. Editors empty or
/// replace a file and then write it, and what's there in between is no more
/// than the defaults.
pub struct Watched {
    used: Option<SystemTime>,
    seen: Option<SystemTime>,
}

impl Watched {
    pub fn new(modified: Option<SystemTime>) -> Self {
        Self {
            used: modified,
            seen: modified,
        }
    }

    /// Called every now and then with when the file was modified (`None` while
    /// it's missing). True once a new state has lasted from one call to the
    /// next.
    pub fn changed(&mut self, modified: Option<SystemTime>) -> bool {
        let settled = std::mem::replace(&mut self.seen, modified) == modified;
        let changed = settled && modified != self.used;
        if changed {
            self.used = modified;
        }
        changed
    }
}

/// The commented default configuration, written on first start so the file
/// is easy to discover and edit.
pub const DEFAULT_FILE: &str = r##"# RECA configuration. Every setting is optional; these are the defaults.
# RECA reloads this file automatically when it changes.

[hotkey]
# evdev key names, e.g. KEY_RIGHTCTRL, KEY_RIGHTALT, KEY_F13. All must be held; the last one triggers.
keys = ["KEY_RIGHTCTRL"]
# A quick tap starts hands-free recording; the next press ends it.
tap_to_latch = true
tap_ms = 250
# Double-tap the trigger while RECA is working to cancel the task.
double_tap_ms = 450

[speech]
# ggml-<model>.bin in ~/.local/share/reca/models (or NoKeyboard's model folder), or a path.
model = "large-v3-turbo-q8_0"
# Silero voice activity detection model. Empty disables it.
vad = "silero-v5.1.2"
# Languages Whisper may recognise (auto-detected among them). Empty: any language.
languages = ["en"]
# Words and names Whisper should spell your way, as a natural sentence.
prompt = ""
gpu_device = 0
threads = 4
flash_attention = true

[audio]
# Part of the microphone's name. Empty: the default input.
device = ""
# Keep recording this long after the key is released, so the last word isn't
# cut off. In a quiet room RECA notices when you're done, and stops earlier.
tail_ms = 150
min_duration_ms = 250
max_duration_s = 300

[agent]
# Claude Code model: sonnet, opus or haiku for the version your Claude Code
# defaults to, a specific version like "sonnet 5.6", or a full model ID.
model = "sonnet"
# low, medium, high, xhigh or max. Lower uses less of your Claude limits.
effort = "low"
# Fast mode: quicker replies, billed as extra usage (turn extra usage on for
# your Claude account first). It doesn't come out of your normal limits.
fast_mode = false
# bypassPermissions lets the agent act without asking. Safer: acceptEdits or default.
permission_mode = "bypassPermissions"
# Even so, ask in a panel before risky shell commands: permanent deletes,
# sudo and other root commands, shutting down or logging out, killing
# processes RECA didn't start, and destructive git (force-push, reset --hard,
# clean, deleting branches). No answer within two minutes means no.
ask_before_risky = true
claude_path = "claude"
# Start a fresh conversation after this many idle minutes (memory carries over). 0: never.
new_session_after_idle_minutes = 60

[computer]
# Let the agent press keys, type and use the mouse.
enabled = true
# While the agent is in control, the cursor's outline turns this colour.
blue_cursor = true
cursor_theme = "Bibata-Modern-Classic"
cursor_size = 24
cursor_color = "#3B82F6"

[intuition]
# Let the agent set triggers (times, windows, processes, commands, files,
# notifications) that wake it up by itself.
enabled = true
# At most this many triggers fire per hour.
max_per_hour = 30

[sound]
# Played when a reply arrives. Empty: no sound.
reply_chime = "~/Music/Sound Effects/reca-notification.mp3"
# 0.0-1.0, where 1.0 is the file's own loudness.
chime_volume = 0.4
# Loudness of music the agent plays.
music_volume = 0.7
# A General MIDI soundfont (.sf2) for music. Empty: the one RECA was built with.
soundfont = ""

[context]
# Spoken requests tell the agent which window was focused when you spoke.
window = true
# They also carry text you highlighted at most this many seconds before
# speaking, so "translate this" just works. 0: never attach it.
selection_seconds = 120

[popup]
# How the popup's glass looks. Plain: classic, smoked, midnight, frost,
# solid, graphite, obsidian, slate, mist. Glass: liquid, clear (no blur),
# holo. Alive: aurora, grain, starlight, tide, bubble, shimmer, ember, retro,
# lava, prism, fireflies.
style = "classic"
# The spark, the speaking glow, the hands-free edge and the tool badges.
accent = "#3B82F6"
# Show for a moment what RECA heard, while it starts working on it.
show_heard = true

[discord]
# Talk to RECA in Discord DMs. Save your bot's token with `reca discord-token`,
# then put your own user ID here (Discord: Settings > Advanced > Developer
# Mode, right-click your name > Copy User ID). "Send me ..." goes there.
owner = ""
# How many messages each friend may send a day.
friend_messages_per_day = 15

[discord.users]
# RECA never answers anyone not listed here, but forwards what they write to
# you (Claude doesn't see it), and you can have it message them. By user ID:
#   "block":  their messages are dropped unread.
#   "ignore": like everyone not listed.
# Careful: Anthropic's terms don't allow making your Claude account available
# to anyone else, so "friend" and "admin" for other people can cost you the
# account. Your own alts are fine.
#   "friend": their own separate chat with web browsing, nothing on this PC.
#             They use your Claude limits; needs `reca friends-token` once.
#   "admin":  everything you can do, files and shell included.
# 123456789012345678 = "friend"
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_file_matches_defaults() {
        let parsed: Config = toml::from_str(DEFAULT_FILE).unwrap();
        let mut expected = Config::default();
        // The cursor defaults follow XCURSOR_THEME/XCURSOR_SIZE when set.
        expected.computer.cursor_theme = "Bibata-Modern-Classic".into();
        expected.computer.cursor_size = 24;
        assert_eq!(parsed, expected);
    }

    #[test]
    fn a_mistake_in_the_settings_leaves_the_last_ones() {
        let folder = std::env::temp_dir().join(format!("reca-last-{}", std::process::id()));
        let (path, last) = (folder.join("config.toml"), folder.join("last.toml"));
        let load = |text: &str| {
            write_atomic(&path, text.as_bytes()).unwrap();
            Config::load_or_last_from(&path, &last)
        };
        // Nothing to go back to yet.
        assert!(load("[agent").is_err());
        let text = "[agent]\nask_before_risky = true\npermission_mode = \"default\"\n\
                    [discord]\nowner = 111\n[discord.users]\n222 = \"block\"\n";
        let (good, problem) = load(text).unwrap();
        assert!(problem.is_none());
        for mistake in [
            "[agent",
            "[agent]\nmodel = 5\n",
            "[popup]\nstyle = \"plaid\"\n",
        ] {
            let (config, problem) = load(mistake).unwrap();
            assert_eq!(config, good);
            assert!(problem.is_some());
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn half_saved_settings_are_left_alone() {
        let at = |second| Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(second));
        let mut file = Watched::new(at(1));
        // Emptied, then written: once, when it's done.
        let calls = [at(1), at(2), at(3), at(3), at(3)].map(|time| file.changed(time));
        assert_eq!(calls, [false, false, false, true, false]);
        // Replaced by another file.
        let calls = [None, at(4), at(4)].map(|time| file.changed(time));
        assert_eq!(calls, [false, false, true]);
        // Deleted for good, which means the defaults.
        let calls = [None, None, None].map(|time| file.changed(time));
        assert_eq!(calls, [false, true, false]);
        // Back to what is used already.
        let calls = [at(5), None, None].map(|time| file.changed(time));
        assert_eq!(calls, [false, false, false]);
    }

    #[test]
    fn a_rebuilt_executable_is_found_at_its_old_path() {
        let path = |text: &str| PathBuf::from(text);
        assert_eq!(undeleted(path("/x/reca (deleted)")), path("/x/reca"));
        assert_eq!(undeleted(path("/x/reca")), path("/x/reca"));
        // A file that really has that name.
        let odd = std::env::temp_dir().join(format!("reca-{} (deleted)", std::process::id()));
        std::fs::write(&odd, "").unwrap();
        assert_eq!(undeleted(odd.clone()), odd);
        std::fs::remove_file(odd).unwrap();
        assert!(executable().unwrap().exists());
    }

    #[test]
    fn links_and_permissions_survive_a_change() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let folder = std::env::temp_dir().join(format!("reca-link-{}", std::process::id()));
        let (link, target) = (
            folder.join("config.toml"),
            folder.join("dotfiles/reca.toml"),
        );
        write_atomic(&target, b"old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink("dotfiles/reca.toml", &link).unwrap();
        write_atomic(&link, b"new").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Where the target can't be changed (Home Manager), or is gone.
        let locked = std::fs::Permissions::from_mode(0o500);
        std::fs::set_permissions(folder.join("dotfiles"), locked).unwrap();
        write_atomic(&link, b"newer").unwrap();
        assert!(!link.is_symlink());
        assert_eq!(std::fs::read(&link).unwrap(), b"newer");
        let open = std::fs::Permissions::from_mode(0o700);
        std::fs::set_permissions(folder.join("dotfiles"), open).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn damaged_files_are_put_aside() {
        let path = std::env::temp_dir().join(format!("reca-json-{}", std::process::id()));
        let read = || read_json::<Vec<u32>>(&path).unwrap();
        assert!(read().is_empty());
        write_atomic(&path, b"[1, 2]").unwrap();
        assert_eq!(read(), [1, 2]);
        // As a power cut can leave it.
        std::fs::write(&path, "").unwrap();
        assert!(read().is_empty());
        let aside = PathBuf::from(format!("{}.broken", path.display()));
        assert!(!path.exists() && aside.exists());
        std::fs::remove_file(aside).unwrap();
    }

    #[test]
    fn key_names_are_forgiving() {
        assert_eq!(
            parse_key("rightctrl").unwrap(),
            evdev::KeyCode::KEY_RIGHTCTRL
        );
        assert_eq!(parse_key("KEY_F13").unwrap(), evdev::KeyCode::KEY_F13);
        assert!(parse_key("KEY_NOPE").is_err());
        assert!(parse_keys(&[]).is_err());
    }

    #[test]
    fn appearance_is_validated() {
        let mut config = Config::default();
        config.popup.style = "lava".into();
        config.popup.accent = "#22c55e".into();
        assert!(config.validate().is_ok());
        config.popup.style = "plaid".into();
        assert!(config.validate().is_err());
        config.popup.style = "lava".into();
        config.popup.accent = "green".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn model_versions_become_full_ids() {
        for (setting, id) in [
            ("sonnet 5.6", "claude-sonnet-5-6"),
            ("Claude Opus 5.6", "claude-opus-5-6"),
            ("sonnet-5.6", "claude-sonnet-5-6"),
            ("opus 5", "claude-opus-5"),
            ("claude-sonnet-5-6", "claude-sonnet-5-6"),
            ("claude-haiku-4-5-20251001", "claude-haiku-4-5-20251001"),
            // Aliases and other IDs are Claude Code's to interpret.
            (" sonnet ", "sonnet"),
            ("sonnet[1m]", "sonnet[1m]"),
            ("claude-sonnet-5-6[1m]", "claude-sonnet-5-6[1m]"),
            ("claude-3-5-sonnet-20241022", "claude-3-5-sonnet-20241022"),
        ] {
            assert_eq!(model_id(setting), id, "{setting:?}");
        }
    }

    #[test]
    fn discord_ignores_everyone_not_listed() {
        let parsed: Config = toml::from_str(
            "[discord]\nowner = 111\n[discord.users]\n222 = \"friend\"\n333 = \"admin\"\n444 = \"ignore\"\n666 = \"block\"\n",
        )
        .unwrap();
        assert!(parsed.validate().is_ok());
        let discord = parsed.discord;
        assert_eq!(discord.access(111), Access::Admin);
        assert_eq!(discord.access(222), Access::Friend);
        assert_eq!(discord.access(333), Access::Admin);
        assert_eq!(discord.access(444), Access::Ignore);
        assert_eq!(discord.access(666), Access::Block);
        assert_eq!(discord.access(555), Access::Ignore);
        assert_eq!(discord.people(), [111, 222, 333, 444]);
        assert_eq!(discord.friend_messages_per_day, 15);
        assert_eq!(Discord::default().access(0), Access::Ignore);

        let quoted: Config = toml::from_str("[discord]\nowner = \"111\"\n").unwrap();
        assert_eq!(quoted.discord.owner(), Some(111));
        let wrong: Config = toml::from_str("[discord.users]\nbob = \"friend\"\n").unwrap();
        assert!(wrong.validate().is_err());
        assert!(toml::from_str::<Config>("[discord.users]\n1 = \"boss\"\n").is_err());
    }

    #[test]
    fn partial_files_use_defaults() {
        let parsed: Config = toml::from_str("[agent]\nmodel = \"opus\"\n").unwrap();
        assert_eq!(parsed.agent.model, "opus");
        assert_eq!(parsed.hotkey, Hotkey::default());
    }
}
