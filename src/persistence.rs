use crate::{
    app::{App, Chat, Language, Preset, ReasoningMode, RecallConfig, SearchConfig},
    keybind::Keybinds,
    theme::ThemeConfig,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;
#[derive(Serialize, Deserialize)]
struct Index {
    version: u8,
    active_chat: Uuid,
    chats: Vec<Uuid>,
}
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    version: u8,
    theme: ThemeConfig,
    default_preset: Option<Uuid>,
    recall: RecallConfig,
    multimedia_fallback_model: String,
    image_model: String,
    naming_model: String,
    idea_model: String,
    memory_model: String,
    // Kept only to migrate settings written before the unified memory model.
    memory_extractor_model: String,
    memory_reranker_model: String,
    new_chat_suggestions: Option<bool>,
    #[serde(default = "default_true")]
    new_chat_on_startup: bool,
    default_reasoning_mode: ReasoningMode,
    language: Language,
    search: SearchConfig,
    keybinds: Keybinds,
}
fn default_true() -> bool {
    true
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 2,
            theme: ThemeConfig::default(),
            default_preset: None,
            recall: RecallConfig::default(),
            multimedia_fallback_model: String::new(),
            image_model: String::new(),
            naming_model: String::new(),
            idea_model: String::new(),
            memory_model: String::new(),
            memory_extractor_model: String::new(),
            memory_reranker_model: String::new(),
            new_chat_suggestions: None,
            new_chat_on_startup: true,
            default_reasoning_mode: ReasoningMode::Default,
            language: Language::English,
            search: SearchConfig::default(),
            keybinds: Keybinds::default(),
        }
    }
}
#[allow(clippy::field_reassign_with_default)]
pub fn load() -> Result<App> {
    let root = data_root()?;
    let index_path = root.join("index.json");
    if !index_path.exists() {
        let mut app = App::default();
        app.search_config = crate::web::load_config().map_err(anyhow::Error::msg)?;
        app.search_draft = app.search_config.clone();
        app.recall_config.web_cache_ttl_secs = app.search_config.page_cache_ttl_secs;
        app.recall_draft.web_cache_ttl_secs = app.search_config.page_cache_ttl_secs;
        return Ok(app);
    }
    let index: Index = read_json(&index_path)?;
    let needs_message_id_migration = index.version < 2;
    let mut chats = Vec::new();
    for id in index.chats {
        let path = root.join("conversations").join(format!("{id}.json"));
        if let Ok(chat) = read_json::<Chat>(&path) {
            chats.push(chat);
        }
    }
    if chats.is_empty() {
        let mut app = App::default();
        app.search_config = crate::web::load_config().map_err(anyhow::Error::msg)?;
        app.search_draft = app.search_config.clone();
        app.recall_config.web_cache_ttl_secs = app.search_config.page_cache_ttl_secs;
        app.recall_draft.web_cache_ttl_secs = app.search_config.page_cache_ttl_secs;
        return Ok(app);
    }
    let active_chat = chats
        .iter()
        .position(|chat| chat.id == index.active_chat)
        .unwrap_or(0);
    let settings = load_settings().unwrap_or_default();
    let theme_config = settings.theme;
    let mut app = App::default();
    app.chats = chats;
    app.active_chat = active_chat;
    app.appearance_draft = theme_config.clone();
    app.theme_config = theme_config;
    app.default_preset = settings.default_preset;
    app.recall_config = settings.recall.clone();
    app.recall_draft = settings.recall;
    app.multimedia_fallback_model = settings.multimedia_fallback_model;
    app.image_model = settings.image_model;
    app.naming_model = settings.naming_model;
    app.idea_model = settings.idea_model;
    app.memory_model = if !settings.memory_model.is_empty() {
        settings.memory_model
    } else if !settings.memory_extractor_model.is_empty() {
        settings.memory_extractor_model
    } else {
        settings.memory_reranker_model
    };
    app.new_chat_suggestions = settings
        .new_chat_suggestions
        .unwrap_or(!app.idea_model.is_empty());
    app.new_chat_on_startup = settings.new_chat_on_startup;
    app.default_reasoning_mode = settings.default_reasoning_mode;
    app.language = settings.language;
    app.search_config = crate::web::load_config().map_err(anyhow::Error::msg)?;
    app.search_draft = app.search_config.clone();
    app.recall_config.web_cache_ttl_secs = app.search_config.page_cache_ttl_secs;
    app.recall_draft.web_cache_ttl_secs = app.search_config.page_cache_ttl_secs;
    app.keybinds = settings.keybinds.clone();
    app.keybind_draft = settings.keybinds;
    app.presets = load_presets().unwrap_or_default();
    if app.new_chat_on_startup {
        app.new_chat();
    }
    for chat in &mut app.chats {
        if let Some(preset) = chat
            .preset_id
            .and_then(|id| app.presets.iter().find(|preset| preset.id == id))
        {
            chat.memory_access = preset.memory_access;
            chat.filesystem_access = preset.filesystem_access;
            chat.computer_access = preset.computer_access;
        }
    }
    // Load all recall metadata through one SQLite connection. The old path
    // opened and migrated the database twice for every conversation.
    let _ = crate::recall::load_cached_summaries(&mut app.chats);
    // Persist IDs generated while deserializing legacy messages so recall source
    // references remain stable across launches.
    app.dirty = needs_message_id_migration;
    Ok(app)
}
pub fn save(app: &App) -> Result<()> {
    let root = data_root()?;
    let conversations = root.join("conversations");
    fs::create_dir_all(&conversations)?;
    for chat in &app.chats {
        let mut stored = chat.clone();
        stored.api_messages = crate::app::sanitize_api_messages(stored.api_messages);
        write_json(&conversations.join(format!("{}.json", chat.id)), &stored)?;
    }
    let live_ids = app
        .chats
        .iter()
        .map(|chat| chat.id)
        .collect::<std::collections::HashSet<_>>();
    for entry in fs::read_dir(&conversations)? {
        let path = entry?.path();
        let Some(id) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| Uuid::parse_str(stem).ok())
        else {
            continue;
        };
        if !live_ids.contains(&id) {
            fs::remove_file(path)?;
        }
    }
    write_json(
        &root.join("index.json"),
        &Index {
            version: 2,
            active_chat: app.chat().id,
            chats: app.chats.iter().map(|chat| chat.id).collect(),
        },
    )?;
    write_json(
        &config_root()?.join("settings.json"),
        &Settings {
            version: 2,
            theme: app.theme_config.clone(),
            default_preset: app.default_preset,
            recall: app.recall_config.clone(),
            multimedia_fallback_model: app.multimedia_fallback_model.clone(),
            image_model: app.image_model.clone(),
            naming_model: app.naming_model.clone(),
            idea_model: app.idea_model.clone(),
            memory_model: app.memory_model.clone(),
            memory_extractor_model: String::new(),
            memory_reranker_model: String::new(),
            new_chat_suggestions: Some(app.new_chat_suggestions),
            new_chat_on_startup: app.new_chat_on_startup,
            default_reasoning_mode: app.default_reasoning_mode,
            language: app.language,
            search: app.search_config.clone(),
            keybinds: app.keybinds.clone(),
        },
    )?;
    let preset_dir = config_root()?.join("presets");
    fs::create_dir_all(&preset_dir)?;
    for preset in &app.presets {
        write_json(&preset_dir.join(format!("{}.json", preset.id)), preset)?;
    }
    let live = app
        .presets
        .iter()
        .map(|p| p.id)
        .collect::<std::collections::HashSet<_>>();
    for entry in fs::read_dir(&preset_dir)? {
        let path = entry?.path();
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if !live.contains(&id) {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
fn load_presets() -> Result<Vec<Preset>> {
    let dir = config_root()?.join("presets");
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut presets: Vec<Preset> = vec![];
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json")
            && let Ok(preset) = read_json(&path)
        {
            presets.push(preset);
        }
    }
    presets.sort_by_key(|p| p.name.to_lowercase());
    Ok(presets)
}
fn load_settings() -> Result<Settings> {
    let path = config_root()?.join("settings.json");
    if path.exists() {
        read_json(&path)
    } else {
        Ok(Settings::default())
    }
}

// Read the same settings/presets without loading chats, recall, or saving UI state.
pub(crate) fn coding_defaults(name: Option<&str>) -> Result<(Option<Preset>, ReasoningMode)> {
    let settings = load_settings()?;
    let presets = load_presets()?;
    let preset = if let Some(name) = name {
        Some(
            presets
                .into_iter()
                .find(|p| p.name == name || p.id.to_string() == name)
                .with_context(|| format!("RECA preset {name:?} not found"))?,
        )
    } else {
        presets
            .into_iter()
            .find(|p| Some(p.id) == settings.default_preset)
    };
    Ok((preset, settings.default_reasoning_mode))
}
fn data_root() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("no user data directory")?
        .join("reca"))
}
fn config_root() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("no user config directory")?
        .join("reca"))
}
fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
}
fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, serde_json::to_vec_pretty(value)?)?;
    fs::rename(&temporary, path).with_context(|| format!("saving {}", path.display()))?;
    Ok(())
}
