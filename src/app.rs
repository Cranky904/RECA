use crate::{
    keybind::{Action, Binding, Keybinds},
    memory::{self, Memory},
    persistence, secrets,
    theme::{AnimationLevel, Theme, ThemeConfig},
};
use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", content = "content", rename_all = "lowercase")]
pub enum ResponsePart {
    Text(String),
    Tool(String),
    #[serde(rename = "work_tool")]
    WorkTool(WorkToolActivity),
    #[serde(rename = "work_separator")]
    WorkSeparator(u64),
    #[serde(rename = "work_mode_proposal")]
    WorkModeProposal,
    #[serde(rename = "work_mode_proposal_for")]
    WorkModeProposalFor(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkToolStatus {
    #[default]
    Running,
    Success,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkToolActivity {
    pub id: String,
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
    #[serde(default)]
    pub result: Option<serde_json::Value>,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub status: WorkToolStatus,
    #[serde(default)]
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkFileChange {
    pub path: String,
    pub added: u64,
    pub removed: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    #[serde(default = "new_message_id")]
    pub id: Uuid,
    pub role: Role,
    pub body: String,
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub response_parts: Vec<ResponsePart>,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub handled_by_model: Option<String>,
    #[serde(default)]
    pub used_multimedia_fallback: bool,
    #[serde(default)]
    pub response_time_ms: Option<u64>,
}
fn new_message_id() -> Uuid {
    Uuid::new_v4()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    Text,
    Image,
    Audio,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub id: Uuid,
    pub path: PathBuf,
    pub name: String,
    pub mime_type: String,
    pub kind: AttachmentKind,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    #[serde(default)]
    pub duration_seconds: Option<f64>,
    #[serde(default)]
    pub generation: Option<MediaGenerationMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaGenerationMetadata {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct ImageModelCapabilities {
    pub input_modalities: HashSet<String>,
    pub supported_parameters: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelPickerTarget {
    QuickChat,
    ChatPrimary,
    MultimediaFallback,
    Image,
    Summarizer,
    Naming,
    Idea,
    MemoryModel,
    Preset,
}

pub use crate::web::SearchConfig;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ConversationFilter {
    #[default]
    All,
    Chat,
    Work,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecallConfig {
    pub summarizer_model: String,
    pub chunk_target_tokens: usize,
    pub indexing_mode: RecallIndexingMode,
    pub max_results: usize,
    pub context_compaction: bool,
    pub compaction_start_percent: u8,
    pub compaction_target_percent: u8,
    pub response_reserve_percent: u8,
    pub fallback_context_tokens: usize,
    pub recent_message_window: usize,
    pub web_cache_ttl_secs: u64,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecallIndexingMode {
    #[default]
    Lazy,
    Background,
    Manual,
}
impl RecallIndexingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Lazy => "Lazy",
            Self::Background => "Background",
            Self::Manual => "Manual",
        }
    }
}
impl Default for RecallConfig {
    fn default() -> Self {
        Self {
            summarizer_model: String::new(),
            chunk_target_tokens: 10_000,
            indexing_mode: RecallIndexingMode::Lazy,
            max_results: 8,
            context_compaction: true,
            compaction_start_percent: 65,
            compaction_target_percent: 40,
            response_reserve_percent: 20,
            fallback_context_tokens: 32_000,
            recent_message_window: 12,
            web_cache_ttl_secs: 300,
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningMode {
    #[default]
    Default,
    Off,
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}
impl ReasoningMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Off => "Off",
            Self::Minimal => "Minimal",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::XHigh => "XHigh",
            Self::Max => "Max",
        }
    }
}
fn reasoning_mode_from_label(label: &str) -> ReasoningMode {
    match label {
        "Off" => ReasoningMode::Off,
        "Minimal" => ReasoningMode::Minimal,
        "Low" => ReasoningMode::Low,
        "Medium" => ReasoningMode::Medium,
        "High" => ReasoningMode::High,
        "XHigh" => ReasoningMode::XHigh,
        "Max" => ReasoningMode::Max,
        _ => ReasoningMode::Default,
    }
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    #[serde(default)]
    pub cost: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<crate::codex::QuotaUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IdeaSuggestion {
    pub title: String,
    pub prompt: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredIdeaSuggestion {
    Current(IdeaSuggestion),
    Legacy(String),
}

fn deserialize_idea_suggestions<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<IdeaSuggestion>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let stored = Vec::<StoredIdeaSuggestion>::deserialize(deserializer)?;
    Ok(stored
        .into_iter()
        .filter_map(|suggestion| match suggestion {
            StoredIdeaSuggestion::Current(suggestion) => Some(suggestion),
            StoredIdeaSuggestion::Legacy(prompt) => {
                let prompt = prompt.trim().to_owned();
                if prompt.is_empty() {
                    return None;
                }
                let mut title = prompt.chars().take(47).collect::<String>();
                title.push('…');
                Some(IdeaSuggestion { title, prompt })
            }
        })
        .collect())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chat {
    pub version: u8,
    pub id: Uuid,
    pub title: String,
    #[serde(default)]
    pub last_activity_at: Option<String>,
    #[serde(default)]
    pub favorite: bool,
    pub model: String,
    #[serde(default)]
    pub preset_id: Option<Uuid>,
    #[serde(default)]
    pub preset_name: Option<String>,
    #[serde(default)]
    pub search_keywords: Vec<String>,
    #[serde(default)]
    pub summary_status: SummaryStatus,
    #[serde(default)]
    pub cached_summary: Option<String>,
    #[serde(default)]
    pub metadata_message_count: usize,
    #[serde(default)]
    pub compacted_context: String,
    #[serde(default)]
    pub compacted_message_count: usize,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default = "default_tool_rounds")]
    pub max_tool_rounds: u8,
    #[serde(default)]
    pub memory_access: MemoryAccess,
    #[serde(default)]
    pub filesystem_access: FilesystemAccess,
    #[serde(default)]
    pub computer_access: ComputerAccess,
    #[serde(default)]
    pub work_mode: bool,
    #[serde(default)]
    pub workspace_root: Option<PathBuf>,
    #[serde(default)]
    pub tasks: Vec<WorkTask>,
    #[serde(default)]
    pub checklist_collapsed: bool,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub api_messages: Vec<serde_json::Value>,
    #[serde(default)]
    pub reasoning_mode: ReasoningMode,
    #[serde(default)]
    pub reasoning_visible: bool,
    #[serde(default = "default_true")]
    pub web_search_enabled: bool,
    #[serde(default)]
    pub tool_calls_visible: bool,
    #[serde(default)]
    pub work_changes: Vec<WorkFileChange>,
    #[serde(default)]
    pub context_used_tokens: usize,
    #[serde(default)]
    pub context_limit_tokens: usize,
    #[serde(default, deserialize_with = "deserialize_idea_suggestions")]
    pub idea_suggestions: Vec<IdeaSuggestion>,
    #[serde(default)]
    pub ideas_generated: bool,
}
impl Chat {
    fn new(model: String) -> Self {
        Self {
            version: 1,
            id: Uuid::new_v4(),
            title: "New chat".into(),
            last_activity_at: Some(chrono::Utc::now().to_rfc3339()),
            favorite: false,
            model,
            preset_id: None,
            preset_name: None,
            search_keywords: vec![],
            summary_status: SummaryStatus::Missing,
            cached_summary: None,
            metadata_message_count: 0,
            compacted_context: String::new(),
            compacted_message_count: 0,
            system_prompt: String::new(),
            max_tool_rounds: default_tool_rounds(),
            memory_access: MemoryAccess::None,
            filesystem_access: FilesystemAccess::None,
            computer_access: ComputerAccess::None,
            work_mode: false,
            workspace_root: None,
            tasks: vec![],
            checklist_collapsed: false,
            messages: vec![],
            api_messages: vec![],
            reasoning_mode: ReasoningMode::Default,
            reasoning_visible: false,
            web_search_enabled: true,
            tool_calls_visible: false,
            work_changes: vec![],
            context_used_tokens: 0,
            context_limit_tokens: 0,
            idea_suggestions: vec![],
            ideas_generated: false,
        }
    }

    pub fn effective_filesystem_access(&self) -> FilesystemAccess {
        if self.work_mode {
            self.filesystem_access
        } else {
            FilesystemAccess::None
        }
    }

    pub fn effective_computer_access(&self) -> ComputerAccess {
        if self.work_mode {
            self.computer_access
        } else {
            ComputerAccess::None
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskStatus {
    #[default]
    Pending,
    Active,
    Completed,
    Blocked,
}
impl TaskStatus {
    pub fn next(self) -> Self {
        match self {
            Self::Pending => Self::Active,
            Self::Active => Self::Completed,
            Self::Completed => Self::Blocked,
            Self::Blocked => Self::Pending,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkTask {
    pub id: Uuid,
    pub title: String,
    #[serde(default)]
    pub details: Option<String>,
    #[serde(default)]
    pub status: TaskStatus,
    #[serde(default)]
    pub note: Option<String>,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SummaryStatus {
    #[default]
    Missing,
    Stale,
    Fresh,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preset {
    pub version: u8,
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub icon: String,
    pub model: String,
    pub system_prompt: String,
    #[serde(default = "default_tool_rounds")]
    pub max_tool_rounds: u8,
    #[serde(default = "default_preset_memory_access")]
    pub memory_access: MemoryAccess,
    #[serde(default)]
    pub filesystem_access: FilesystemAccess,
    #[serde(default)]
    pub computer_access: ComputerAccess,
}
impl Preset {
    pub fn blank() -> Self {
        Self {
            version: 1,
            id: Uuid::new_v4(),
            name: String::new(),
            icon: String::new(),
            model: "openrouter/auto".into(),
            system_prompt: String::new(),
            max_tool_rounds: default_tool_rounds(),
            memory_access: MemoryAccess::Low,
            filesystem_access: FilesystemAccess::None,
            computer_access: ComputerAccess::None,
        }
    }
}
fn default_tool_rounds() -> u8 {
    8
}
fn default_true() -> bool {
    true
}
fn default_preset_memory_access() -> MemoryAccess {
    MemoryAccess::Low
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryAccess {
    #[default]
    None,
    Low,
    Medium,
    High,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilesystemAccess {
    #[default]
    None,
    Low,
    Medium,
    High,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ComputerAccess {
    #[default]
    None,
    View,
    Interact,
}
impl ComputerAccess {
    pub fn next(self) -> Self {
        match self {
            Self::None => Self::View,
            Self::View => Self::Interact,
            Self::Interact => Self::None,
        }
    }
    pub fn previous(self) -> Self {
        match self {
            Self::None => Self::Interact,
            Self::View => Self::None,
            Self::Interact => Self::View,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::View => "View",
            Self::Interact => "Interact",
        }
    }
}
impl FilesystemAccess {
    pub fn next(self) -> Self {
        match self {
            Self::None => Self::Low,
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::None,
        }
    }
    pub fn previous(self) -> Self {
        match self {
            Self::None => Self::High,
            Self::Low => Self::None,
            Self::Medium => Self::Low,
            Self::High => Self::Medium,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationChoice {
    AllowOnce,
    AllowChat,
    Deny,
}
impl MemoryAccess {
    pub fn next(self) -> Self {
        match self {
            Self::None => Self::Low,
            Self::Low => Self::Medium,
            Self::Medium => Self::High,
            Self::High => Self::None,
        }
    }
    pub fn previous(self) -> Self {
        match self {
            Self::None => Self::High,
            Self::Low => Self::None,
            Self::Medium => Self::Low,
            Self::High => Self::Medium,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
}
pub struct MemoryConfirmation {
    pub description: String,
    pub responder: tokio::sync::oneshot::Sender<bool>,
}
pub struct FilesystemConfirmation {
    pub action: String,
    pub path: String,
    pub operation: String,
    pub preview: String,
    pub responder: tokio::sync::oneshot::Sender<ConfirmationChoice>,
}
pub struct CommandConfirmation {
    pub command: String,
    pub cwd: String,
    pub responder: tokio::sync::oneshot::Sender<ConfirmationChoice>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryMapDragKind {
    Pan,
    Node(String),
}
#[derive(Debug, Clone)]
pub struct MemoryMapDrag {
    pub kind: MemoryMapDragKind,
    pub start_column: u16,
    pub start_row: u16,
    pub origin_x: i32,
    pub origin_y: i32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    None,
    Chats,
    Help,
    Settings,
    Preferences,
    Appearance,
    Rename,
    ApiKey,
    Models,
    ModelSettings,
    SearchSettings,
    TextActions,
    ConversationActions,
    AttachmentPath,
    QuickPreset,
    Presets,
    PresetEdit,
    Memories,
    Recall,
    MemoryEdit,
    MemoryDeleteConfirm,
    MemoryConfirm,
    FilesystemConfirm,
    CommandConfirm,
    WorkspacePath,
    Tasks,
    CodeActions,
    CodeSavePath,
    CodeRunConfirm,
    CodeRunOutput,
    Keybinds,
    KeybindConflict,
    Select,
    WorkToolDetail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectKind {
    Theme,
    IconStyle,
    Animation,
    ConversationLayout,
    CostCurrency,
    MemoryAccess,
    FilesystemAccess,
    ComputerAccess,
    ReasoningLevel,
    DefaultReasoning,
    IndexingMode,
    Language,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    English,
    French,
    German,
    Russian,
    Chinese,
    Hungarian,
}
impl Language {
    pub const ALL: [Self; 6] = [
        Self::English,
        Self::French,
        Self::German,
        Self::Russian,
        Self::Chinese,
        Self::Hungarian,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::French => "French",
            Self::German => "German",
            Self::Russian => "Russian",
            Self::Chinese => "Chinese",
            Self::Hungarian => "Hungarian",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SelectState {
    pub kind: SelectKind,
    pub parent: Overlay,
    pub parent_selection: usize,
    pub selected: usize,
}
pub struct UiAnimationState {
    pub last_sidebar_visible: bool,
    pub sidebar: crate::animation::Animation,
    pub last_overlay: Overlay,
    pub closing_overlay: Option<Overlay>,
    pub modal: crate::animation::Animation,
    pub last_selection: usize,
    pub selection_from: f32,
    pub selection: crate::animation::Animation,
    pub last_tools_visible: bool,
    pub tool_reveal: crate::animation::Animation,
    pub previous_chat: Option<Chat>,
    pub previous_chat_scroll: u16,
    pub conversation_direction: f32,
    pub conversation: crate::animation::Animation,
    pub composer_dock_chat: Option<Uuid>,
    pub composer_dock: crate::animation::Animation,
    pub previous_settings_page: Option<Overlay>,
    pub settings_direction: f32,
    pub settings_page: crate::animation::Animation,
    pub model_picker_closing: bool,
    pub model_picker: crate::animation::Animation,
    pub shake_target: Option<Overlay>,
    pub shake: crate::animation::Animation,
    pub pulse_target: Option<Overlay>,
    pub pulse: crate::animation::Animation,
}
impl Default for UiAnimationState {
    fn default() -> Self {
        Self {
            last_sidebar_visible: false,
            sidebar: crate::animation::Animation::immediate(0.0),
            last_overlay: Overlay::None,
            closing_overlay: None,
            modal: crate::animation::Animation::immediate(1.0),
            last_selection: 0,
            selection_from: 0.0,
            selection: crate::animation::Animation::immediate(0.0),
            last_tools_visible: false,
            tool_reveal: crate::animation::Animation::immediate(0.0),
            previous_chat: None,
            previous_chat_scroll: 0,
            conversation_direction: 1.0,
            conversation: crate::animation::Animation::immediate(1.0),
            composer_dock_chat: None,
            composer_dock: crate::animation::Animation::immediate(1.0),
            previous_settings_page: None,
            settings_direction: 1.0,
            settings_page: crate::animation::Animation::immediate(1.0),
            model_picker_closing: false,
            model_picker: crate::animation::Animation::immediate(1.0),
            shake_target: None,
            shake: crate::animation::Animation::immediate(1.0),
            pulse_target: None,
            pulse: crate::animation::Animation::immediate(1.0),
        }
    }
}
#[derive(Debug, Clone)]
pub struct CodeBlockAction {
    pub message_id: Uuid,
    pub language: String,
    pub code: String,
}
#[derive(Debug, Clone)]
pub struct ToastNotification {
    pub text: String,
    pub shown_at: Instant,
}

#[derive(Debug, Clone)]
pub struct ChatRuntime {
    pub streaming_reasoning: String,
    pub pending_since: Option<Instant>,
    pub streaming_body: String,
    pub stream_parts: Vec<ResponsePart>,
    pub pending_work_separator: Option<u64>,
    pub last_error: Option<String>,
    pub request_pending: bool,
    pub cancel_pending: bool,
    pub tool_activity: Vec<String>,
    pub rate_limit_status: Option<String>,
    pub agent_activity: Option<String>,
    pub media_generations: HashMap<String, Instant>,
    pub request_model_override: Option<String>,
    pub request_used_fallback: bool,
    pub scroll: u16,
    pub follow_output: bool,
    pub scroll_anchor: Option<usize>,
    pub rendered_height: usize,
    pub viewport_height: usize,
    pub unseen_output: bool,
    pub completed_while_away: bool,
    pub generated_attachments: Vec<Attachment>,
}
#[derive(Debug, Clone)]
pub struct KeybindConflict {
    pub action: Action,
    pub binding: Binding,
    pub existing: Action,
}
impl Default for ChatRuntime {
    fn default() -> Self {
        Self {
            streaming_reasoning: String::new(),
            pending_since: None,
            streaming_body: String::new(),
            stream_parts: vec![],
            pending_work_separator: None,
            last_error: None,
            request_pending: false,
            cancel_pending: false,
            tool_activity: vec![],
            rate_limit_status: None,
            agent_activity: None,
            media_generations: HashMap::new(),
            request_model_override: None,
            request_used_fallback: false,
            scroll: 0,
            follow_output: true,
            scroll_anchor: None,
            rendered_height: 0,
            viewport_height: 0,
            unseen_output: false,
            completed_while_away: false,
            generated_attachments: vec![],
        }
    }
}

pub struct AudioPlayback {
    attachment_id: Uuid,
    duration_seconds: Option<f64>,
    position_seconds: f64,
    started_at: Option<Instant>,
    child: Option<std::process::Child>,
}

impl Drop for AudioPlayback {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub struct App {
    pub chats: Vec<Chat>,
    pub conversation_query: Vec<char>,
    pub conversation_filter: ConversationFilter,
    pub conversation_preset_filter: Option<Uuid>,
    pub sidebar_scroll: usize,
    pub sidebar_open: bool,
    pub sidebar_search_focused: bool,
    pub sidebar_focused: bool,
    pub sidebar_selection: usize,
    pub hover_position: Option<(u16, u16)>,
    pub text_selection_anchor: Option<(usize, usize)>,
    pub text_selection_current: Option<(usize, usize)>,
    pub text_selection_dragged: bool,
    pub text_selection_whole_message: Option<usize>,
    pub text_last_click: Option<(usize, u16, u16, Instant, u8)>,
    pub text_actions_position: Option<(u16, u16)>,
    pub conversation_actions_position: Option<(u16, u16)>,
    pub conversation_actions_target: Option<usize>,
    pub work_tool_detail_id: Option<String>,
    pub work_tool_detail_section: usize,
    pub work_tool_call_scroll: u16,
    pub work_tool_result_scroll: u16,
    pub selected_text: String,
    pub active_chat: usize,
    pub input: Vec<char>,
    pub cursor: usize,
    pub selection_anchor: Option<usize>,
    pub editor_width: usize,
    pub(crate) preferred_column: Option<usize>,
    pub scroll: u16,
    pub chat_runtime: HashMap<Uuid, ChatRuntime>,
    pub overlay: Overlay,
    pub overlay_selection: usize,
    pub should_quit: bool,
    pub pending_since: Option<Instant>,
    pub notifications: Vec<ToastNotification>,
    pub theme_config: ThemeConfig,
    pub appearance_draft: ThemeConfig,
    pub keybinds: Keybinds,
    pub keybind_draft: Keybinds,
    pub keybind_capture: bool,
    pub keybind_conflict: Option<KeybindConflict>,
    pub select: Option<SelectState>,
    pub dirty: bool,
    pub rename_input: Vec<char>,
    pub secret_input: Vec<char>,
    pub model_query: Vec<char>,
    pub models: Vec<String>,
    pub vision_models: HashSet<String>,
    pub tool_models: HashSet<String>,
    pub reasoning_models: HashSet<String>,
    pub model_reasoning_modes: HashMap<String, Vec<ReasoningMode>>,
    pub mandatory_reasoning_models: HashSet<String>,
    pub model_context_windows: std::collections::HashMap<String, usize>,
    pub model_prices_per_million: std::collections::HashMap<String, f64>,
    pub image_models: HashMap<String, ImageModelCapabilities>,
    pub streaming_body: String,
    pub stream_parts: Vec<ResponsePart>,
    pub last_error: Option<String>,
    pub request_pending: bool,
    pub models_pending: bool,
    pub provider_hint: String,
    pub codex_status: String,
    pub codex_connected: bool,
    pub codex_auth_epoch: u64,
    pub codex_cancel_login_pending: bool,
    pub codex_login_pending: bool,
    pub codex_logout_pending: bool,
    pub codex_limits: crate::codex::Limits,
    pub openrouter_credits_usd: Option<f64>,
    pub openrouter_credits_error: Option<String>,
    pub credits_pending: bool,
    pub cancel_pending: bool,
    pub tool_activity: Vec<String>,
    pub rate_limit_status: Option<String>,
    pub agent_activity: Option<String>,
    pub media_generations: HashMap<String, Instant>,
    pub presets: Vec<Preset>,
    pub default_preset: Option<Uuid>,
    pub preset_query: Vec<char>,
    pub preset_draft: Preset,
    pub preset_field: usize,
    pub editing_preset: Option<Uuid>,
    pub model_picker_target: ModelPickerTarget,
    pub preset_editing: bool,
    pub preset_prompt_cursor: usize,
    pub preset_prompt_selection_anchor: Option<usize>,
    pub(crate) preset_prompt_preferred_column: Option<usize>,
    pub memories: Vec<Memory>,
    pub recall_config: RecallConfig,
    pub recall_draft: RecallConfig,
    pub recall_field: usize,
    pub recall_editing: bool,
    pub recall_index_pending: bool,
    pub recall_rebuild: bool,
    pub recall_indexing: bool,
    pub recall_status: String,
    pub multimedia_fallback_model: String,
    pub image_model: String,
    pub naming_model: String,
    pub idea_model: String,
    pub memory_model: String,
    pub new_chat_suggestions: bool,
    pub new_chat_on_startup: bool,
    pub default_reasoning_mode: ReasoningMode,
    pub language: Language,
    pub idea_pending_chats: HashSet<Uuid>,
    pub idea_selection: usize,
    pub idea_drawer_focused: bool,
    pub search_config: SearchConfig,
    pub search_draft: SearchConfig,
    pub search_editing: bool,
    pub search_input: String,
    pub search_field: usize,
    pub naming_pending: bool,
    pub pending_attachments: Vec<Attachment>,
    pub attachment_path_input: Vec<char>,
    pub request_model_override: Option<String>,
    pub request_used_fallback: bool,
    pub memory_query: Vec<char>,
    pub memory_query_cursor: usize,
    pub memory_query_selection_anchor: Option<usize>,
    pub memory_selected: bool,
    pub memory_total: usize,
    pub memory_list_offset: usize,
    pub memory_list_dragging: bool,
    pub(crate) memory_last_click: Option<(usize, Instant)>,
    pub memory_draft: Memory,
    pub memory_field: usize,
    pub memory_editing: bool,
    pub editing_memory: Option<String>,
    pub memory_keywords_input: String,
    pub memory_map_center_x: i32,
    pub memory_map_center_y: i32,
    pub memory_map_drag: Option<MemoryMapDrag>,
    pub memory_enrichment_pending: bool,
    pub memory_generated_changed: bool,
    pub memory_confirmation: Option<MemoryConfirmation>,
    pub filesystem_confirmation: Option<FilesystemConfirmation>,
    pub filesystem_write_allowed_chats: HashSet<Uuid>,
    pub command_allowed_chats: HashSet<Uuid>,
    pub command_confirmation: Option<CommandConfirmation>,
    pub workspace_path_input: Vec<char>,
    pub task_editing: bool,
    pub task_input: Vec<char>,
    pub animations: UiAnimationState,
    pub editing_message: Option<usize>,
    pub edit_restore_input: Vec<char>,
    pub edit_restore_cursor: usize,
    pub code_block_selection: usize,
    pub code_action_selection: usize,
    pub code_save_path: Vec<char>,
    pub code_run_output: String,
    pub code_run_output_scroll: u16,
    pub audio_playback: Option<AudioPlayback>,
}
impl Default for App {
    fn default() -> Self {
        let theme_config = ThemeConfig::default();
        Self {
            chats: vec![Chat::new("openrouter/auto".into())],
            conversation_query: vec![],
            conversation_filter: ConversationFilter::All,
            conversation_preset_filter: None,
            sidebar_scroll: 0,
            sidebar_open: false,
            sidebar_search_focused: false,
            sidebar_focused: false,
            sidebar_selection: 0,
            hover_position: None,
            text_selection_anchor: None,
            text_selection_current: None,
            text_selection_dragged: false,
            text_selection_whole_message: None,
            text_last_click: None,
            text_actions_position: None,
            conversation_actions_position: None,
            conversation_actions_target: None,
            work_tool_detail_id: None,
            work_tool_detail_section: 0,
            work_tool_call_scroll: 0,
            work_tool_result_scroll: 0,
            selected_text: String::new(),
            active_chat: 0,
            input: vec![],
            cursor: 0,
            selection_anchor: None,
            editor_width: 80,
            preferred_column: None,
            scroll: 0,
            chat_runtime: HashMap::new(),
            overlay: Overlay::None,
            overlay_selection: 0,
            should_quit: false,
            pending_since: None,
            notifications: Vec::new(),
            appearance_draft: theme_config.clone(),
            theme_config,
            keybinds: Keybinds::default(),
            keybind_draft: Keybinds::default(),
            keybind_capture: false,
            keybind_conflict: None,
            select: None,
            dirty: false,
            rename_input: vec![],
            secret_input: vec![],
            model_query: vec![],
            models: vec![],
            vision_models: HashSet::new(),
            tool_models: HashSet::new(),
            reasoning_models: HashSet::new(),
            model_reasoning_modes: HashMap::new(),
            mandatory_reasoning_models: HashSet::new(),
            model_context_windows: std::collections::HashMap::new(),
            model_prices_per_million: std::collections::HashMap::new(),
            image_models: HashMap::new(),
            streaming_body: String::new(),
            stream_parts: vec![],
            last_error: None,
            request_pending: false,
            models_pending: false,
            provider_hint: "Not configured".into(),
            codex_status: "Not connected".into(),
            codex_connected: false,
            codex_auth_epoch: 0,
            codex_cancel_login_pending: false,
            codex_login_pending: false,
            codex_logout_pending: false,
            codex_limits: Default::default(),
            openrouter_credits_usd: None,
            openrouter_credits_error: None,
            credits_pending: false,
            cancel_pending: false,
            tool_activity: vec![],
            rate_limit_status: None,
            agent_activity: None,
            media_generations: HashMap::new(),
            presets: vec![],
            default_preset: None,
            preset_query: vec![],
            preset_draft: Preset::blank(),
            preset_field: 0,
            editing_preset: None,
            model_picker_target: ModelPickerTarget::ChatPrimary,
            preset_editing: false,
            preset_prompt_cursor: 0,
            preset_prompt_selection_anchor: None,
            preset_prompt_preferred_column: None,
            memories: vec![],
            recall_config: RecallConfig::default(),
            recall_draft: RecallConfig::default(),
            recall_field: 0,
            recall_editing: false,
            recall_index_pending: false,
            recall_rebuild: false,
            recall_indexing: false,
            recall_status: String::new(),
            multimedia_fallback_model: String::new(),
            image_model: String::new(),
            naming_model: String::new(),
            idea_model: String::new(),
            memory_model: String::new(),
            new_chat_suggestions: false,
            new_chat_on_startup: true,
            default_reasoning_mode: ReasoningMode::Default,
            language: Language::English,
            idea_pending_chats: HashSet::new(),
            idea_selection: 0,
            idea_drawer_focused: false,
            search_config: SearchConfig::default(),
            search_draft: SearchConfig::default(),
            search_editing: false,
            search_input: String::new(),
            search_field: 0,
            naming_pending: false,
            pending_attachments: vec![],
            attachment_path_input: vec![],
            request_model_override: None,
            request_used_fallback: false,
            memory_query: vec![],
            memory_query_cursor: 0,
            memory_query_selection_anchor: None,
            memory_selected: false,
            memory_total: 0,
            memory_list_offset: 0,
            memory_list_dragging: false,
            memory_last_click: None,
            memory_draft: blank_memory(),
            memory_field: 0,
            memory_editing: false,
            editing_memory: None,
            memory_keywords_input: String::new(),
            memory_map_center_x: 0,
            memory_map_center_y: 0,
            memory_map_drag: None,
            memory_enrichment_pending: false,
            memory_generated_changed: false,
            memory_confirmation: None,
            filesystem_confirmation: None,
            filesystem_write_allowed_chats: HashSet::new(),
            command_allowed_chats: HashSet::new(),
            command_confirmation: None,
            workspace_path_input: vec![],
            task_editing: false,
            task_input: vec![],
            animations: UiAnimationState::default(),
            editing_message: None,
            edit_restore_input: vec![],
            edit_restore_cursor: 0,
            code_block_selection: 0,
            code_action_selection: 0,
            code_save_path: vec![],
            code_run_output: String::new(),
            code_run_output_scroll: 0,
            audio_playback: None,
        }
    }
}
impl App {
    pub fn select_options(&self, kind: SelectKind) -> Vec<&'static str> {
        match kind {
            SelectKind::Theme => vec![
                "Terminal",
                "RECA Dark",
                "Gruvbox",
                "Catppuccin",
                "Nord",
                "RECA Light",
                "Custom",
            ],
            SelectKind::IconStyle => vec!["None", "Unicode", "Nerd Font"],
            SelectKind::Animation => vec!["Off", "Reduced", "Full"],
            SelectKind::ConversationLayout => vec!["Top", "Left", "Right"],
            SelectKind::CostCurrency => vec!["USD", "EUR", "GBP", "HUF"],
            SelectKind::MemoryAccess | SelectKind::FilesystemAccess => {
                vec!["None", "Low", "Medium", "High"]
            }
            SelectKind::ComputerAccess => vec!["None", "View", "Interact"],
            SelectKind::ReasoningLevel | SelectKind::DefaultReasoning => {
                let mandatory = self.mandatory_reasoning_models.contains(&self.chat().model);
                let mut values = vec!["Default"];
                if !mandatory {
                    values.push("Off");
                }
                values.extend(
                    self.model_reasoning_modes
                        .get(&self.chat().model)
                        .into_iter()
                        .flatten()
                        .map(|mode| mode.label())
                        .filter(|label| *label != "Off"),
                );
                values.dedup();
                values
            }
            SelectKind::IndexingMode => vec!["Lazy", "Background", "Manual"],
            SelectKind::Language => Language::ALL
                .iter()
                .map(|language| language.label())
                .collect(),
        }
    }

    fn select_current_label(&self, kind: SelectKind) -> &'static str {
        match kind {
            SelectKind::Theme => self.appearance_draft.theme.label(),
            SelectKind::IconStyle => self.appearance_draft.icon_style.label(),
            SelectKind::Animation => self.appearance_draft.animations.label(),
            SelectKind::ConversationLayout => self.appearance_draft.conversation_layout.label(),
            SelectKind::CostCurrency => self.appearance_draft.cost_currency.label(),
            SelectKind::MemoryAccess => self.preset_draft.memory_access.label(),
            SelectKind::FilesystemAccess => self.preset_draft.filesystem_access.label(),
            SelectKind::ComputerAccess => self.preset_draft.computer_access.label(),
            SelectKind::ReasoningLevel => self.chat().reasoning_mode.label(),
            SelectKind::DefaultReasoning => self.default_reasoning_mode.label(),
            SelectKind::IndexingMode => self.recall_draft.indexing_mode.label(),
            SelectKind::Language => self.language.label(),
        }
    }

    pub fn open_select(&mut self, kind: SelectKind, parent: Overlay, parent_selection: usize) {
        let current = self.select_current_label(kind);
        let selected = self
            .select_options(kind)
            .iter()
            .position(|option| *option == current)
            .unwrap_or(0);
        self.select = Some(SelectState {
            kind,
            parent,
            parent_selection,
            selected,
        });
        self.overlay_selection = selected;
        self.overlay = Overlay::Select;
    }

    pub fn close_select(&mut self, apply: bool) {
        let Some(state) = self.select.take() else {
            return;
        };
        if apply {
            self.apply_select(state.kind, state.selected);
        }
        self.overlay = state.parent;
        self.overlay_selection = state.parent_selection;
    }

    fn apply_select(&mut self, kind: SelectKind, index: usize) {
        use crate::theme::{ConversationLayout, CostCurrency, IconStyle, ThemeMode};
        match kind {
            SelectKind::Theme => {
                self.appearance_draft.theme = [
                    ThemeMode::Terminal,
                    ThemeMode::RecaDark,
                    ThemeMode::Gruvbox,
                    ThemeMode::Catppuccin,
                    ThemeMode::Nord,
                    ThemeMode::RecaLight,
                    ThemeMode::Custom,
                ][index.min(6)]
            }
            SelectKind::IconStyle => {
                self.appearance_draft.icon_style =
                    [IconStyle::None, IconStyle::Unicode, IconStyle::NerdFont][index.min(2)]
            }
            SelectKind::Animation => {
                self.appearance_draft.animations = [
                    AnimationLevel::Off,
                    AnimationLevel::Reduced,
                    AnimationLevel::Full,
                ][index.min(2)]
            }
            SelectKind::ConversationLayout => {
                self.appearance_draft.conversation_layout = [
                    ConversationLayout::Top,
                    ConversationLayout::Left,
                    ConversationLayout::Right,
                ][index.min(2)]
            }
            SelectKind::CostCurrency => {
                self.appearance_draft.cost_currency = [
                    CostCurrency::Usd,
                    CostCurrency::Eur,
                    CostCurrency::Gbp,
                    CostCurrency::Huf,
                ][index.min(3)]
            }
            SelectKind::MemoryAccess => {
                self.preset_draft.memory_access = [
                    MemoryAccess::None,
                    MemoryAccess::Low,
                    MemoryAccess::Medium,
                    MemoryAccess::High,
                ][index.min(3)]
            }
            SelectKind::FilesystemAccess => {
                self.preset_draft.filesystem_access = [
                    FilesystemAccess::None,
                    FilesystemAccess::Low,
                    FilesystemAccess::Medium,
                    FilesystemAccess::High,
                ][index.min(3)]
            }
            SelectKind::ComputerAccess => {
                self.preset_draft.computer_access = [
                    ComputerAccess::None,
                    ComputerAccess::View,
                    ComputerAccess::Interact,
                ][index.min(2)]
            }
            SelectKind::ReasoningLevel => {
                let selected = self.select_options(kind)
                    [index.min(self.select_options(kind).len().saturating_sub(1))];
                self.chats[self.active_chat].reasoning_mode = reasoning_mode_from_label(selected);
                self.dirty = true;
            }
            SelectKind::DefaultReasoning => {
                let selected = self.select_options(kind)
                    [index.min(self.select_options(kind).len().saturating_sub(1))];
                self.default_reasoning_mode = reasoning_mode_from_label(selected);
                self.dirty = true;
            }
            SelectKind::IndexingMode => {
                self.recall_draft.indexing_mode = [
                    RecallIndexingMode::Lazy,
                    RecallIndexingMode::Background,
                    RecallIndexingMode::Manual,
                ][index.min(2)]
            }
            SelectKind::Language => {
                self.language = Language::ALL[index.min(Language::ALL.len() - 1)];
                self.dirty = true;
            }
        }
    }

    pub fn active_chat_id(&self) -> Uuid {
        self.chat().id
    }
    pub fn runtime(&self, chat_id: Uuid) -> Option<&ChatRuntime> {
        self.chat_runtime.get(&chat_id)
    }
    pub fn active_runtime(&self) -> Option<&ChatRuntime> {
        self.runtime(self.active_chat_id())
    }
    pub fn is_chat_thinking(&self, chat_id: Uuid) -> bool {
        if chat_id == self.active_chat_id() {
            self.pending_since.is_some()
        } else {
            self.runtime(chat_id)
                .is_some_and(|state| state.pending_since.is_some())
        }
    }
    pub fn any_chat_thinking(&self) -> bool {
        self.chats.iter().any(|chat| self.is_chat_thinking(chat.id))
    }
    pub fn media_generation_started_at(&self) -> Option<Instant> {
        self.media_generations.values().copied().min()
    }
    pub fn is_generating_media(&self) -> bool {
        !self.media_generations.is_empty()
    }
    pub fn start_media_generation_for(&mut self, chat_id: Uuid, id: String) {
        let started = Instant::now();
        self.chat_runtime
            .entry(chat_id)
            .or_default()
            .media_generations
            .insert(id.clone(), started);
        if chat_id == self.active_chat_id() {
            self.media_generations.insert(id, started);
        }
    }
    pub fn finish_media_generation_for(&mut self, chat_id: Uuid, id: &str) {
        self.chat_runtime
            .entry(chat_id)
            .or_default()
            .media_generations
            .remove(id);
        if chat_id == self.active_chat_id() {
            self.media_generations.remove(id);
        }
    }
    pub fn clear_media_generation_for(&mut self, chat_id: Uuid) {
        self.chat_runtime
            .entry(chat_id)
            .or_default()
            .media_generations
            .clear();
        if chat_id == self.active_chat_id() {
            self.media_generations.clear();
        }
    }
    fn store_active_runtime(&mut self) {
        let id = self.active_chat_id();
        let previous = self.chat_runtime.remove(&id).unwrap_or_default();
        self.chat_runtime.insert(
            id,
            ChatRuntime {
                pending_since: self.pending_since,
                streaming_body: self.streaming_body.clone(),
                stream_parts: self.stream_parts.clone(),
                last_error: self.last_error.clone(),
                request_pending: self.request_pending,
                cancel_pending: self.cancel_pending,
                tool_activity: self.tool_activity.clone(),
                rate_limit_status: self.rate_limit_status.clone(),
                agent_activity: self.agent_activity.clone(),
                media_generations: self.media_generations.clone(),
                request_model_override: self.request_model_override.clone(),
                request_used_fallback: self.request_used_fallback,
                scroll: self.scroll,
                ..previous
            },
        );
    }
    fn load_active_runtime(&mut self) {
        let state = self
            .chat_runtime
            .entry(self.active_chat_id())
            .or_default()
            .clone();
        self.pending_since = state.pending_since;
        self.streaming_body = state.streaming_body;
        self.stream_parts = state.stream_parts;
        self.last_error = state.last_error;
        self.request_pending = state.request_pending;
        self.cancel_pending = state.cancel_pending;
        self.tool_activity = state.tool_activity;
        self.rate_limit_status = state.rate_limit_status;
        self.agent_activity = state.agent_activity;
        self.media_generations = state.media_generations;
        self.request_model_override = state.request_model_override;
        self.request_used_fallback = state.request_used_fallback;
        self.scroll = state.scroll;
        if let Some(runtime) = self.chat_runtime.get_mut(&self.active_chat_id()) {
            runtime.completed_while_away = false;
            if runtime.follow_output {
                runtime.unseen_output = false;
            }
        }
    }
    #[cfg(test)]
    pub fn sync_active_runtime(&mut self) {
        self.store_active_runtime();
    }
    pub fn record_conversation_viewport(&mut self, rendered_height: usize, viewport_height: usize) {
        let id = self.active_chat_id();
        let runtime = self.chat_runtime.entry(id).or_default();
        runtime.rendered_height = rendered_height;
        runtime.viewport_height = viewport_height;
        runtime.scroll = self.scroll;
        if !runtime.follow_output && runtime.scroll_anchor.is_none() {
            runtime.scroll_anchor = Some(
                rendered_height
                    .saturating_sub(viewport_height)
                    .saturating_sub(self.scroll as usize),
            );
        }
    }
    pub fn scroll_conversation_up(&mut self, amount: usize) {
        let id = self.active_chat_id();
        let runtime = self.chat_runtime.entry(id).or_default();
        let max_top = runtime
            .rendered_height
            .saturating_sub(runtime.viewport_height);
        let current_top = runtime.scroll_anchor.unwrap_or(max_top);
        runtime.follow_output = false;
        runtime.scroll_anchor = Some(current_top.saturating_sub(amount));
        runtime.scroll = max_top.saturating_sub(runtime.scroll_anchor.unwrap_or(0)) as u16;
        self.scroll = runtime.scroll;
    }
    pub fn scroll_conversation_down(&mut self, amount: usize) {
        let id = self.active_chat_id();
        let runtime = self.chat_runtime.entry(id).or_default();
        let max_top = runtime
            .rendered_height
            .saturating_sub(runtime.viewport_height);
        let next = runtime
            .scroll_anchor
            .unwrap_or(max_top)
            .saturating_add(amount)
            .min(max_top);
        if max_top.saturating_sub(next) <= 1 {
            runtime.follow_output = true;
            runtime.scroll_anchor = None;
            runtime.scroll = 0;
            runtime.unseen_output = false;
        } else {
            runtime.scroll_anchor = Some(next);
            runtime.scroll = max_top.saturating_sub(next) as u16;
        }
        self.scroll = runtime.scroll;
    }
    pub fn jump_to_bottom(&mut self) {
        let runtime = self.chat_runtime.entry(self.active_chat_id()).or_default();
        runtime.follow_output = true;
        runtime.scroll_anchor = None;
        runtime.scroll = 0;
        runtime.unseen_output = false;
        self.scroll = 0;
    }
    pub fn switch_relative_conversation(&mut self, next: bool) {
        if self.chats.len() < 2 {
            return;
        }
        self.overlay_selection = if next { 1 } else { self.chats.len() - 1 };
        self.open_selected_chat();
    }
    pub fn conversation_scroll_top(&self, rendered_height: usize, viewport_height: usize) -> usize {
        let max_top = rendered_height.saturating_sub(viewport_height);
        self.active_runtime()
            .and_then(|runtime| {
                (!runtime.follow_output)
                    .then_some(runtime.scroll_anchor)
                    .flatten()
            })
            .map_or_else(
                || max_top.saturating_sub(self.scroll as usize),
                |anchor| anchor.min(max_top),
            )
    }
    fn settings_depth(overlay: Overlay) -> Option<u8> {
        match overlay {
            Overlay::Settings => Some(0),
            Overlay::Preferences => Some(1),
            Overlay::Appearance
            | Overlay::ApiKey
            | Overlay::ModelSettings
            | Overlay::Presets
            | Overlay::Memories => Some(1),
            Overlay::Models
            | Overlay::PresetEdit
            | Overlay::MemoryEdit
            | Overlay::MemoryDeleteConfirm
            | Overlay::MemoryConfirm
            | Overlay::KeybindConflict
            | Overlay::Recall
            | Overlay::SearchSettings
            | Overlay::Keybinds => Some(2),
            _ => None,
        }
    }

    fn begin_conversation_transition(&mut self, next_index: usize) {
        if self.theme_config.animations != AnimationLevel::Full || next_index == self.active_chat {
            self.animations.previous_chat = None;
            self.animations.conversation = crate::animation::Animation::immediate(1.0);
            self.animations.composer_dock = crate::animation::Animation::immediate(1.0);
            return;
        }
        self.animations.previous_chat = Some(self.chat().clone());
        self.animations.previous_chat_scroll = self.scroll;
        self.animations.conversation_direction = if next_index > self.active_chat {
            1.0
        } else {
            -1.0
        };
        self.animations.conversation = crate::animation::Animation::new(
            0.0,
            1.0,
            Duration::from_millis(150),
            crate::animation::Easing::EaseInOut,
        );
    }

    pub fn shake_current(&mut self) {
        if self.theme_config.animations != AnimationLevel::Full {
            return;
        }
        self.animations.shake_target = Some(self.overlay);
        self.animations.shake = crate::animation::Animation::new(
            0.0,
            1.0,
            Duration::from_millis(150),
            crate::animation::Easing::Linear,
        );
    }

    pub fn sync_animations(&mut self) {
        let now = Instant::now();
        let level = self.theme_config.animations;
        if level == AnimationLevel::Off {
            let sidebar_visible = !self.sidebar_open;
            self.animations.last_sidebar_visible = sidebar_visible;
            self.animations.sidebar =
                crate::animation::Animation::immediate(if sidebar_visible { 1.0 } else { 0.0 });
            self.animations.last_overlay = self.overlay;
            self.animations.closing_overlay = None;
            self.animations.modal =
                crate::animation::Animation::immediate(if self.overlay == Overlay::None {
                    0.0
                } else {
                    1.0
                });
            self.animations.last_selection = self.overlay_selection;
            self.animations.selection =
                crate::animation::Animation::immediate(self.overlay_selection as f32);
            let tools_visible = self.chat().work_mode && self.theme_config.work_activity_panel;
            self.animations.last_tools_visible = tools_visible;
            self.animations.tool_reveal =
                crate::animation::Animation::immediate(if tools_visible { 1.0 } else { 0.0 });
            self.animations.previous_chat = None;
            self.animations.previous_settings_page = None;
            self.animations.conversation = crate::animation::Animation::immediate(1.0);
            self.animations.settings_page = crate::animation::Animation::immediate(1.0);
            self.animations.composer_dock = crate::animation::Animation::immediate(1.0);
            self.animations.model_picker_closing = false;
            self.animations.model_picker = crate::animation::Animation::immediate(1.0);
            self.animations.shake = crate::animation::Animation::immediate(1.0);
            self.animations.pulse = crate::animation::Animation::immediate(1.0);
            return;
        }
        let sidebar_visible = !self.sidebar_open;
        if sidebar_visible != self.animations.last_sidebar_visible {
            self.animations.sidebar = crate::animation::Animation::new(
                self.animations.sidebar.value(now),
                if sidebar_visible { 1.0 } else { 0.0 },
                Duration::from_millis(if level == AnimationLevel::Reduced {
                    100
                } else {
                    180
                }),
                crate::animation::Easing::EaseInOut,
            );
            self.animations.last_sidebar_visible = sidebar_visible;
        }
        if self.overlay != self.animations.last_overlay {
            let old_overlay = self.animations.last_overlay;
            if old_overlay == Overlay::Models || self.overlay == Overlay::Models {
                self.animations.model_picker_closing = old_overlay == Overlay::Models;
                self.animations.model_picker = crate::animation::Animation::new(
                    if self.animations.model_picker_closing {
                        1.0
                    } else {
                        0.0
                    },
                    if self.animations.model_picker_closing {
                        0.0
                    } else {
                        1.0
                    },
                    Duration::from_millis(if level == AnimationLevel::Reduced {
                        90
                    } else {
                        150
                    }),
                    crate::animation::Easing::EaseInOut,
                );
            }
            if let (Some(old_depth), Some(new_depth)) = (
                Self::settings_depth(old_overlay),
                Self::settings_depth(self.overlay),
            ) {
                self.animations.previous_settings_page = Some(old_overlay);
                self.animations.settings_direction = if new_depth < old_depth { -1.0 } else { 1.0 };
                let duration = if level == AnimationLevel::Reduced {
                    90
                } else {
                    150
                };
                self.animations.settings_page = crate::animation::Animation::new(
                    0.0,
                    1.0,
                    Duration::from_millis(duration),
                    crate::animation::Easing::EaseInOut,
                );
            } else {
                self.animations.previous_settings_page = None;
                self.animations.settings_page = crate::animation::Animation::immediate(1.0);
            }
            if level == AnimationLevel::Full {
                if self.overlay == Overlay::None && self.animations.last_overlay != Overlay::None {
                    self.animations.closing_overlay = Some(self.animations.last_overlay);
                    self.animations.modal = crate::animation::Animation::new(
                        1.0,
                        0.0,
                        Duration::from_millis(140),
                        crate::animation::Easing::EaseInOut,
                    );
                } else if self.overlay != Overlay::None {
                    self.animations.closing_overlay = None;
                    self.animations.modal = crate::animation::Animation::new(
                        0.92,
                        1.0,
                        Duration::from_millis(160),
                        crate::animation::Easing::EaseOut,
                    );
                }
            } else if old_overlay == Overlay::Models || self.overlay == Overlay::Models {
                if self.overlay == Overlay::None || self.overlay != Overlay::Models {
                    self.animations.closing_overlay = Some(Overlay::Models);
                    self.animations.modal = crate::animation::Animation::new(
                        1.0,
                        0.98,
                        Duration::from_millis(90),
                        crate::animation::Easing::EaseInOut,
                    );
                } else {
                    self.animations.closing_overlay = None;
                    self.animations.modal = crate::animation::Animation::new(
                        0.98,
                        1.0,
                        Duration::from_millis(90),
                        crate::animation::Easing::EaseOut,
                    );
                }
            } else {
                self.animations.closing_overlay = None;
                self.animations.modal =
                    crate::animation::Animation::immediate(if self.overlay == Overlay::None {
                        0.0
                    } else {
                        1.0
                    });
            }
            self.animations.last_overlay = self.overlay;
        }
        if self.overlay_selection != self.animations.last_selection {
            let duration = if level == AnimationLevel::Off {
                Duration::ZERO
            } else {
                Duration::from_millis(if level == AnimationLevel::Reduced {
                    90
                } else {
                    130
                })
            };
            self.animations.selection_from = self.animations.selection.value(now);
            self.animations.selection = crate::animation::Animation::new(
                self.animations.selection_from,
                self.overlay_selection as f32,
                duration,
                crate::animation::Easing::EaseOut,
            );
            self.animations.last_selection = self.overlay_selection;
        }
        let tools_visible = self.chat().work_mode && self.theme_config.work_activity_panel;
        if tools_visible != self.animations.last_tools_visible {
            let duration = if level == AnimationLevel::Full {
                Duration::from_millis(180)
            } else {
                Duration::ZERO
            };
            self.animations.tool_reveal = crate::animation::Animation::new(
                if tools_visible { 0.0 } else { 1.0 },
                if tools_visible { 1.0 } else { 0.0 },
                duration,
                crate::animation::Easing::EaseInOut,
            );
            self.animations.last_tools_visible = tools_visible;
        }
        if self.animations.modal.finished(now) {
            self.animations.closing_overlay = None;
        }
        if self.animations.conversation.finished(now) {
            self.animations.previous_chat = None;
        }
        if self.animations.settings_page.finished(now) {
            self.animations.previous_settings_page = None;
        }
        if self.animations.model_picker.finished(now) {
            self.animations.model_picker_closing = false;
        }
        if self.animations.composer_dock.finished(now) {
            self.animations.composer_dock_chat = None;
        }
        if self.animations.shake.finished(now) {
            self.animations.shake_target = None;
        }
        if self.animations.pulse.finished(now) {
            self.animations.pulse_target = None;
        }
    }
    pub fn animations_active(&self) -> bool {
        (self.overlay == Overlay::Memories && self.theme_config.animations == AnimationLevel::Full)
            || self.transient_animations_active()
    }
    pub fn memory_stars_are_only_animation(&self) -> bool {
        self.overlay == Overlay::Memories
            && self.theme_config.animations == AnimationLevel::Full
            && !self.transient_animations_active()
    }
    fn transient_animations_active(&self) -> bool {
        let now = Instant::now();
        !self.animations.modal.finished(now)
            || !self.animations.composer_dock.finished(now)
            || !self.animations.selection.finished(now)
            || !self.animations.tool_reveal.finished(now)
            || !self.animations.conversation.finished(now)
            || !self.animations.settings_page.finished(now)
            || !self.animations.model_picker.finished(now)
            || !self.animations.shake.finished(now)
            || !self.animations.pulse.finished(now)
            || !self.animations.sidebar.finished(now)
            || self
                .notifications
                .iter()
                .any(|notification| notification.shown_at.elapsed() < Duration::from_millis(2800))
    }
    pub fn load() -> Result<Self> {
        let mut app = persistence::load()?;
        app.refresh_provider_hint();
        Ok(app)
    }
    pub fn save(&mut self) -> Result<()> {
        persistence::save(self)?;
        self.dirty = false;
        Ok(())
    }
    pub fn chat(&self) -> &Chat {
        &self.chats[self.active_chat]
    }
    pub fn filtered_chat_indices(&self) -> Vec<usize> {
        let query = self
            .conversation_query
            .iter()
            .collect::<String>()
            .to_lowercase();
        let mut indices = self
            .chats
            .iter()
            .enumerate()
            .filter_map(|(index, chat)| {
                let mode_matches = match self.conversation_filter {
                    ConversationFilter::All => true,
                    ConversationFilter::Chat => !chat.work_mode,
                    ConversationFilter::Work => chat.work_mode,
                };
                let preset_matches = self
                    .conversation_preset_filter
                    .is_none_or(|preset| chat.preset_id == Some(preset));
                let named = !chat.title.trim().is_empty() && chat.title != "New chat";
                let visible = named || index == self.active_chat;
                let matches_query = query.is_empty()
                    || chat.title.to_lowercase().contains(&query)
                    || chat
                        .search_keywords
                        .iter()
                        .any(|keyword| keyword.to_lowercase().contains(&query));
                (visible && mode_matches && preset_matches && matches_query).then_some(index)
            })
            .collect::<Vec<_>>();
        if self.theme_config.group_conversations_by_age {
            indices.sort_by_key(|&index| !self.chat_is_recent(index));
        }
        indices
    }
    pub fn chat_is_recent(&self, index: usize) -> bool {
        self.chats
            .get(index)
            .and_then(|chat| chat.last_activity_at.as_deref())
            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
            .is_some_and(|activity| {
                let age = chrono::Utc::now().signed_duration_since(activity);
                age >= chrono::Duration::zero() && age < chrono::Duration::days(3)
            })
    }
    pub fn input_text(&self) -> String {
        self.input.iter().collect()
    }
    pub fn is_thinking(&self) -> bool {
        self.pending_since.is_some()
    }
    pub fn toggle_work_mode(&mut self) {
        if self.is_thinking() {
            self.flash("Stop the response before changing modes");
            return;
        }
        if self.chat().work_mode {
            let chat_id = self.chat().id;
            self.chats[self.active_chat].work_mode = false;
            self.command_allowed_chats.remove(&chat_id);
            self.dirty = true;
            self.flash("CHAT mode enabled");
        } else if self.chat().workspace_root.is_some() {
            self.chats[self.active_chat].work_mode = true;
            self.dirty = true;
            self.flash("WORK mode enabled");
        } else {
            self.workspace_path_input = std::env::current_dir()
                .unwrap_or_default()
                .to_string_lossy()
                .chars()
                .collect();
            self.overlay = Overlay::WorkspacePath;
        }
    }

    pub fn enable_work_mode_with_path(&mut self) {
        let raw = self.workspace_path_input.iter().collect::<String>();
        self.enable_work_mode_at_path_with_options(raw.trim(), false);
    }
    pub fn enable_work_mode_at_path(&mut self, path: &str) {
        if self.is_thinking() {
            self.flash("Stop the response before changing modes");
            return;
        }
        self.enable_work_mode_at_path_with_options(path, true);
    }
    fn enable_work_mode_at_path_with_options(&mut self, raw: &str, create_missing: bool) {
        let requested = PathBuf::from(raw.trim());
        if requested.as_os_str().is_empty() {
            self.flash("Workspace root cannot be empty");
            return;
        }
        if create_missing
            && !requested.exists()
            && let Err(error) = std::fs::create_dir_all(&requested)
        {
            self.flash(format!("Could not create workspace: {error}"));
            return;
        }
        match requested.canonicalize() {
            Ok(path) if path.is_dir() => {
                self.chats[self.active_chat].workspace_root = Some(path);
                self.chats[self.active_chat].work_mode = true;
                self.overlay = Overlay::None;
                self.dirty = true;
                self.flash("WORK mode enabled");
            }
            Ok(_) => self.flash("Workspace root must be a directory"),
            Err(error) => self.flash(format!("Workspace unavailable: {error}")),
        }
    }
    pub fn conversation_usage(&self) -> Usage {
        self.chat()
            .messages
            .iter()
            .filter_map(|m| m.usage)
            .fold(Usage::default(), |mut a, u| {
                a.prompt_tokens += u.prompt_tokens;
                a.completion_tokens += u.completion_tokens;
                a.total_tokens += u.total_tokens;
                a.cost += u.cost;
                if let Some(quota) = u.codex {
                    a.codex.get_or_insert_default().add(quota);
                }
                a
            })
    }
    #[allow(dead_code)]
    pub fn last_usage(&self) -> Usage {
        self.chat()
            .messages
            .iter()
            .rev()
            .find_map(|m| m.usage)
            .unwrap_or_default()
    }
    pub fn add_auxiliary_usage(&mut self, chat_id: Uuid, usage: Usage) {
        if let Some(message) = self
            .chats
            .iter_mut()
            .find(|chat| chat.id == chat_id)
            .and_then(|chat| {
                chat.messages
                    .iter_mut()
                    .rev()
                    .find(|message| message.role == Role::Assistant)
            })
        {
            let total = message.usage.get_or_insert_default();
            total.prompt_tokens += usage.prompt_tokens;
            total.completion_tokens += usage.completion_tokens;
            total.total_tokens += usage.total_tokens;
            total.cost += usage.cost;
            if let Some(quota) = usage.codex {
                total.codex.get_or_insert_default().add(quota);
            }
            self.dirty = true;
        }
    }
    pub fn theme(&self) -> Theme {
        Theme::from_config(&self.theme_config)
    }
    pub fn refresh_provider_hint(&mut self) {
        self.provider_hint = secrets::key_hint().unwrap_or_else(|| "Not configured".into());
    }
    pub fn set_provider_hint_from_key(&mut self, key: &str) {
        let suffix = key
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>();
        self.provider_hint = format!("••••{suffix} · local");
    }
    pub fn insert(&mut self, c: char) {
        delete_selected(
            &mut self.input,
            &mut self.cursor,
            &mut self.selection_anchor,
        );
        self.input.insert(self.cursor, c);
        self.cursor += 1;
        self.preferred_column = None;
    }
    pub fn backspace(&mut self) {
        if delete_selected(
            &mut self.input,
            &mut self.cursor,
            &mut self.selection_anchor,
        ) {
            self.preferred_column = None;
            return;
        }
        if self.cursor > 0 {
            self.cursor -= 1;
            self.input.remove(self.cursor);
        }
        self.preferred_column = None;
    }
    pub fn delete(&mut self) {
        if delete_selected(
            &mut self.input,
            &mut self.cursor,
            &mut self.selection_anchor,
        ) {
            self.preferred_column = None;
            return;
        }
        if self.cursor < self.input.len() {
            self.input.remove(self.cursor);
        }
        self.preferred_column = None;
    }
    pub fn move_horizontal(&mut self, right: bool, word: bool, extend: bool) {
        move_horizontal(
            &self.input,
            &mut self.cursor,
            &mut self.selection_anchor,
            right,
            word,
            extend,
        );
        self.preferred_column = None;
    }
    pub fn move_vertical(&mut self, down: bool, extend: bool) {
        move_vertical(
            &self.input,
            &mut self.cursor,
            &mut self.selection_anchor,
            &mut self.preferred_column,
            self.editor_width,
            down,
            extend,
        );
    }
    pub fn delete_word_backwards(&mut self) {
        if delete_selected(
            &mut self.input,
            &mut self.cursor,
            &mut self.selection_anchor,
        ) {
            self.preferred_column = None;
            return;
        }
        let start = word_left(&self.input, self.cursor);
        self.input.drain(start..self.cursor);
        self.cursor = start;
        self.preferred_column = None;
    }
    pub fn move_home(&mut self) {
        let target = self.input[..self.cursor]
            .iter()
            .rposition(|c| *c == '\n')
            .map_or(0, |i| i + 1);
        move_to(&mut self.cursor, &mut self.selection_anchor, target, false);
        self.preferred_column = None;
    }
    pub fn move_end(&mut self) {
        let target = self.cursor
            + self.input[self.cursor..]
                .iter()
                .position(|c| *c == '\n')
                .unwrap_or(self.input.len() - self.cursor);
        move_to(&mut self.cursor, &mut self.selection_anchor, target, false);
        self.preferred_column = None;
    }
    pub fn selection_range(&self) -> Option<std::ops::Range<usize>> {
        selection_range(self.selection_anchor, self.cursor)
    }
    pub fn submit(&mut self) {
        if self.is_thinking() {
            self.flash("RECA is still thinking");
            return;
        }
        let body = self.input_text().trim().to_string();
        if body.is_empty() && self.pending_attachments.is_empty() {
            return;
        }
        self.promote_chat(self.active_chat);
        let has_images = self
            .pending_attachments
            .iter()
            .any(|item| item.kind == AttachmentKind::Image);
        self.request_model_override = None;
        self.request_used_fallback = false;
        if has_images && !self.vision_models.contains(&self.chat().model) {
            if self.multimedia_fallback_model.is_empty() {
                self.flash("The primary model has no image support and no multimedia fallback is configured");
                return;
            }
            if !self.vision_models.contains(&self.multimedia_fallback_model) {
                self.flash(
                    "The configured multimedia fallback model does not advertise image support",
                );
                return;
            }
            self.request_model_override = Some(self.multimedia_fallback_model.clone());
            self.request_used_fallback = true;
        }
        let content = match attachment_content(&body, &self.pending_attachments) {
            Ok((content, cache_hit)) => {
                if cache_hit {
                    self.flash("Document extraction cache hit");
                }
                content
            }
            Err(error) => {
                self.flash(error);
                return;
            }
        };
        if self.chat().messages.is_empty() && self.editing_message.is_none() {
            let duration = match self.theme_config.animations {
                AnimationLevel::Off => Duration::ZERO,
                AnimationLevel::Reduced => Duration::from_millis(140),
                AnimationLevel::Full => Duration::from_millis(300),
            };
            self.animations.composer_dock_chat = Some(self.chat().id);
            self.animations.composer_dock = crate::animation::Animation::new(
                0.0,
                1.0,
                duration,
                crate::animation::Easing::EaseInOut,
            );
        }
        if let Some(index) = self.editing_message.take() {
            let chat = &mut self.chats[self.active_chat];
            chat.messages.truncate(index);
            if let Some(api_index) = chat
                .api_messages
                .iter()
                .rposition(|message| message["role"].as_str() == Some("user"))
            {
                chat.api_messages.truncate(api_index);
            }
            chat.compacted_context.clear();
            chat.compacted_message_count = 0;
            self.edit_restore_input.clear();
            self.edit_restore_cursor = 0;
        }
        let chat = &mut self.chats[self.active_chat];
        let attachments = std::mem::take(&mut self.pending_attachments);
        if chat.api_messages.is_empty() && !chat.messages.is_empty() {
            chat.api_messages = chat.messages.iter().map(|message| serde_json::json!({
                "role": match message.role { Role::User => "user", Role::Assistant => "assistant" },
                "content": message.body,
            })).collect();
        }
        chat.messages.push(Message {
            id: Uuid::new_v4(),
            role: Role::User,
            body: body.clone(),
            usage: None,
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments,
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        chat.last_activity_at = Some(chrono::Utc::now().to_rfc3339());
        if chat.cached_summary.is_some() {
            chat.summary_status = SummaryStatus::Stale;
        }
        chat.api_messages
            .push(serde_json::json!({ "role": "user", "content": content }));
        self.input.clear();
        self.cursor = 0;
        self.selection_anchor = None;
        self.preferred_column = None;
        self.scroll = 0;
        self.sidebar_scroll = 0;
        self.pending_since = Some(Instant::now());
        self.streaming_body.clear();
        self.tool_activity.clear();
        self.stream_parts.clear();
        self.rate_limit_status = None;
        self.agent_activity = None;
        self.media_generations.clear();
        self.last_error = None;
        self.request_pending = true;
        self.dirty = true;
        self.jump_to_bottom();
        self.store_active_runtime();
    }
    pub fn code_blocks(&self) -> Vec<CodeBlockAction> {
        self.chat()
            .messages
            .iter()
            .filter(|message| message.role == Role::Assistant)
            .flat_map(|message| {
                crate::markdown::fenced_blocks(&message.body)
                    .into_iter()
                    .map(move |(language, code)| CodeBlockAction {
                        message_id: message.id,
                        language,
                        code,
                    })
            })
            .collect()
    }
    pub fn open_code_actions(&mut self, index: usize) {
        let blocks = self.code_blocks();
        if blocks.is_empty() {
            self.flash("No fenced code blocks in this conversation");
            return;
        }
        self.code_block_selection = index.min(blocks.len() - 1);
        self.code_action_selection = 0;
        self.overlay = Overlay::CodeActions;
    }
    pub fn copy_selected_code(&mut self) {
        let Some(block) = self.code_blocks().get(self.code_block_selection).cloned() else {
            self.flash("Code block is no longer available");
            self.overlay = Overlay::None;
            return;
        };
        match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(block.code)) {
            Ok(()) => {
                self.overlay = Overlay::None;
                self.flash("Code copied to clipboard")
            }
            Err(error) => self.flash(format!("Could not copy code: {error}")),
        }
    }
    pub fn save_selected_code(&mut self) {
        let Some(block) = self.code_blocks().get(self.code_block_selection).cloned() else {
            self.flash("Code block is no longer available");
            return;
        };
        let path = self.code_save_path.iter().collect::<String>();
        if path.trim().is_empty() {
            self.flash("Enter a file path");
            return;
        }
        let path = std::path::PathBuf::from(path.trim());
        match std::fs::write(&path, block.code) {
            Ok(()) => {
                self.overlay = Overlay::None;
                self.flash(format!("Saved code to {}", path.display()))
            }
            Err(error) => self.flash(format!("Could not save code: {error}")),
        }
    }
    pub fn run_selected_code(&mut self) {
        let Some(block) = self.code_blocks().get(self.code_block_selection).cloned() else {
            self.flash("Code block is no longer available");
            return;
        };
        if !crate::markdown::is_runnable_language(&block.language) {
            self.flash("Only bash, sh, shell, and fish blocks can be run");
            return;
        }
        let (program, script) = shell_script(&block.language, &block.code);
        let cwd = std::env::current_dir().unwrap_or_default();
        match std::process::Command::new(program)
            .arg("-c")
            .arg(script)
            .current_dir(&cwd)
            .output()
        {
            Ok(output) => {
                self.code_run_output = format!(
                    "Working directory: {}\nExit status: {}\n\nstdout:\n{}\n\nstderr:\n{}",
                    cwd.display(),
                    output.status,
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                self.code_run_output_scroll = 0;
                self.overlay = Overlay::CodeRunOutput;
            }
            Err(error) => self.flash(format!("Could not run code: {error}")),
        }
    }
    fn preset_prompt_chars(&self) -> Vec<char> {
        self.preset_draft.system_prompt.chars().collect()
    }
    fn store_preset_prompt_chars(&mut self, chars: Vec<char>) {
        self.preset_draft.system_prompt = chars.into_iter().collect();
    }
    pub fn begin_preset_prompt_edit(&mut self) {
        self.preset_prompt_cursor = self.preset_draft.system_prompt.chars().count();
        self.preset_prompt_selection_anchor = None;
        self.preset_prompt_preferred_column = None;
        self.preset_editing = true;
    }
    pub fn preset_prompt_insert(&mut self, character: char) {
        let mut chars = self.preset_prompt_chars();
        delete_selected(
            &mut chars,
            &mut self.preset_prompt_cursor,
            &mut self.preset_prompt_selection_anchor,
        );
        chars.insert(self.preset_prompt_cursor, character);
        self.preset_prompt_cursor += 1;
        self.preset_prompt_preferred_column = None;
        self.store_preset_prompt_chars(chars);
    }
    pub fn preset_prompt_backspace(&mut self, word: bool) {
        let mut chars = self.preset_prompt_chars();
        if !delete_selected(
            &mut chars,
            &mut self.preset_prompt_cursor,
            &mut self.preset_prompt_selection_anchor,
        ) {
            let start = if word {
                word_left(&chars, self.preset_prompt_cursor)
            } else {
                self.preset_prompt_cursor.saturating_sub(1)
            };
            chars.drain(start..self.preset_prompt_cursor);
            self.preset_prompt_cursor = start;
        }
        self.preset_prompt_preferred_column = None;
        self.store_preset_prompt_chars(chars);
    }
    pub fn preset_prompt_delete(&mut self) {
        let mut chars = self.preset_prompt_chars();
        if !delete_selected(
            &mut chars,
            &mut self.preset_prompt_cursor,
            &mut self.preset_prompt_selection_anchor,
        ) && self.preset_prompt_cursor < chars.len()
        {
            chars.remove(self.preset_prompt_cursor);
        }
        self.preset_prompt_preferred_column = None;
        self.store_preset_prompt_chars(chars);
    }
    pub fn preset_prompt_move_horizontal(&mut self, right: bool, word: bool, extend: bool) {
        let chars = self.preset_prompt_chars();
        move_horizontal(
            &chars,
            &mut self.preset_prompt_cursor,
            &mut self.preset_prompt_selection_anchor,
            right,
            word,
            extend,
        );
        self.preset_prompt_preferred_column = None;
    }
    pub fn preset_prompt_move_vertical(&mut self, down: bool, extend: bool) {
        let chars = self.preset_prompt_chars();
        move_vertical(
            &chars,
            &mut self.preset_prompt_cursor,
            &mut self.preset_prompt_selection_anchor,
            &mut self.preset_prompt_preferred_column,
            self.editor_width,
            down,
            extend,
        );
    }
    pub fn preset_prompt_move_boundary(&mut self, end: bool, extend: bool) {
        let chars = self.preset_prompt_chars();
        let target = if end {
            self.preset_prompt_cursor
                + chars[self.preset_prompt_cursor..]
                    .iter()
                    .position(|c| *c == '\n')
                    .unwrap_or(chars.len() - self.preset_prompt_cursor)
        } else {
            chars[..self.preset_prompt_cursor]
                .iter()
                .rposition(|c| *c == '\n')
                .map_or(0, |index| index + 1)
        };
        move_to(
            &mut self.preset_prompt_cursor,
            &mut self.preset_prompt_selection_anchor,
            target,
            extend,
        );
        self.preset_prompt_preferred_column = None;
    }
    pub fn preset_prompt_selection_range(&self) -> Option<std::ops::Range<usize>> {
        selection_range(
            self.preset_prompt_selection_anchor,
            self.preset_prompt_cursor,
        )
    }
    pub fn tick(&mut self) {
        self.notifications
            .retain(|notification| notification.shown_at.elapsed() < Duration::from_millis(2800));
        if let Some(playback) = self.audio_playback.as_mut()
            && let Some(child) = playback.child.as_mut()
            && child.try_wait().ok().flatten().is_some()
        {
            playback.child = None;
            playback.started_at = None;
            playback.position_seconds = playback.duration_seconds.unwrap_or(0.0);
        }
    }

    pub fn register_generated_attachment(&mut self, chat_id: Uuid, attachment: Attachment) {
        self.chat_runtime
            .entry(chat_id)
            .or_default()
            .generated_attachments
            .push(attachment);
    }

    pub fn audio_state(&self, attachment_id: Uuid) -> (bool, f64) {
        let Some(playback) = self
            .audio_playback
            .as_ref()
            .filter(|playback| playback.attachment_id == attachment_id)
        else {
            return (false, 0.0);
        };
        let elapsed = playback
            .started_at
            .map_or(0.0, |started| started.elapsed().as_secs_f64());
        let position = playback.position_seconds + elapsed;
        (
            playback.child.is_some(),
            playback
                .duration_seconds
                .map_or(position, |duration| position.min(duration)),
        )
    }

    pub fn audio_is_playing(&self) -> bool {
        self.audio_playback
            .as_ref()
            .is_some_and(|playback| playback.child.is_some())
    }

    pub fn toggle_audio(&mut self, attachment_id: Uuid) {
        if self
            .audio_playback
            .as_ref()
            .is_some_and(|playback| playback.attachment_id == attachment_id)
        {
            let playback = self.audio_playback.as_mut().expect("checked above");
            if playback.child.is_some() {
                playback.position_seconds += playback
                    .started_at
                    .take()
                    .map_or(0.0, |started| started.elapsed().as_secs_f64());
                if let Some(mut child) = playback.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return;
            }
        }
        let attachment = self
            .chats
            .iter()
            .flat_map(|chat| &chat.messages)
            .flat_map(|message| &message.attachments)
            .find(|attachment| {
                attachment.id == attachment_id && attachment.kind == AttachmentKind::Audio
            })
            .cloned()
            .or_else(|| {
                self.chat_runtime
                    .values()
                    .flat_map(|runtime| runtime.generated_attachments.iter())
                    .find(|attachment| {
                        attachment.id == attachment_id && attachment.kind == AttachmentKind::Audio
                    })
                    .cloned()
            });
        let Some(attachment) = attachment else {
            self.flash("Audio attachment is unavailable");
            return;
        };
        let resume = self
            .audio_playback
            .as_ref()
            .filter(|playback| playback.attachment_id == attachment_id)
            .map_or(0.0, |playback| {
                if playback
                    .duration_seconds
                    .is_some_and(|duration| playback.position_seconds >= duration - 0.05)
                {
                    0.0
                } else {
                    playback.position_seconds
                }
            });
        self.audio_playback = None;
        let mut command = std::process::Command::new("ffplay");
        command
            .args(["-nodisp", "-autoexit", "-loglevel", "error", "-nostats"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if resume > 0.0 {
            command.args(["-ss", &format!("{resume:.3}")]);
        }
        let child = match command.arg(&attachment.path).spawn() {
            Ok(child) => child,
            Err(error) => {
                self.flash(format!("Could not play audio with FFplay: {error}"));
                return;
            }
        };
        self.audio_playback = Some(AudioPlayback {
            attachment_id,
            duration_seconds: attachment.duration_seconds,
            position_seconds: resume,
            started_at: Some(Instant::now()),
            child: Some(child),
        });
    }
    pub fn new_chat(&mut self) {
        self.store_active_runtime();
        self.begin_conversation_transition(usize::MAX);
        self.animations.composer_dock_chat = None;
        self.animations.composer_dock = crate::animation::Animation::immediate(1.0);
        self.clear_pending_attachments();
        self.sidebar_scroll = 0;
        let model = self.chat().model.clone();
        let mut chat = Chat::new(model);
        chat.reasoning_mode = self.default_reasoning_mode;
        self.chats.insert(0, chat);
        self.active_chat = 0;
        self.load_active_runtime();
        if let Some(id) = self.conversation_preset_filter.or(self.default_preset)
            && let Some(index) = self.presets.iter().position(|preset| preset.id == id)
        {
            self.apply_preset_index(index);
        }
        self.input.clear();
        self.editing_message = None;
        self.edit_restore_input.clear();
        self.edit_restore_cursor = 0;
        self.cursor = 0;
        self.selection_anchor = None;
        self.preferred_column = None;
        self.text_selection_anchor = None;
        self.text_selection_current = None;
        self.text_selection_whole_message = None;
        self.text_last_click = None;
        self.selected_text.clear();
        self.idea_drawer_focused = false;
        self.idea_selection = 0;
        self.pending_since = None;
        self.overlay = Overlay::None;
        self.scroll = 0;
        self.dirty = true;
    }
    pub fn apply_preset_index(&mut self, index: usize) {
        let preset = self.presets[index].clone();
        let chat = &mut self.chats[self.active_chat];
        chat.preset_id = Some(preset.id);
        chat.preset_name = Some(preset.name);
        chat.model = preset.model;
        chat.system_prompt = preset.system_prompt;
        chat.max_tool_rounds = preset.max_tool_rounds;
        chat.memory_access = preset.memory_access;
        chat.filesystem_access = preset.filesystem_access;
        chat.computer_access = preset.computer_access;
        self.dirty = true;
    }
    pub fn clear_preset(&mut self) {
        let chat = &mut self.chats[self.active_chat];
        chat.preset_id = None;
        chat.preset_name = None;
        chat.system_prompt.clear();
        chat.max_tool_rounds = default_tool_rounds();
        chat.memory_access = MemoryAccess::None;
        chat.filesystem_access = FilesystemAccess::None;
        chat.computer_access = ComputerAccess::None;
        self.dirty = true;
    }
    pub fn begin_new_preset(&mut self) {
        self.preset_draft = Preset::blank();
        self.editing_preset = None;
        self.preset_field = 0;
        self.preset_editing = false;
        self.overlay = Overlay::PresetEdit;
    }
    pub fn begin_edit_preset(&mut self) {
        if let Some(preset) = self.presets.get(self.overlay_selection).cloned() {
            self.editing_preset = Some(preset.id);
            self.preset_draft = preset;
            self.preset_field = 0;
            self.preset_editing = false;
            self.overlay = Overlay::PresetEdit;
        }
    }
    pub fn save_preset(&mut self) {
        if self.preset_draft.name.trim().is_empty() {
            self.flash("Preset name cannot be empty");
            return;
        }
        if let Some(id) = self.editing_preset {
            if let Some(index) = self.presets.iter().position(|p| p.id == id) {
                self.presets[index] = self.preset_draft.clone();
            }
        } else {
            self.presets.push(self.preset_draft.clone());
        }
        let preset_id = self.preset_draft.id;
        let memory_access = self.preset_draft.memory_access;
        let filesystem_access = self.preset_draft.filesystem_access;
        let computer_access = self.preset_draft.computer_access;
        for chat in &mut self.chats {
            if chat.preset_id == Some(preset_id) {
                chat.memory_access = memory_access;
                chat.filesystem_access = filesystem_access;
                chat.computer_access = computer_access;
            }
        }
        self.dirty = true;
        self.overlay = Overlay::Presets;
        self.overlay_selection = 0;
    }
    pub fn delete_preset(&mut self) {
        if self.presets.is_empty() {
            return;
        }
        let removed = self.presets.remove(self.overlay_selection);
        if self.default_preset == Some(removed.id) {
            self.default_preset = None;
        }
        self.overlay_selection = self
            .overlay_selection
            .min(self.presets.len().saturating_sub(1));
        self.dirty = true;
        self.flash("Preset deleted; conversation snapshots were preserved");
    }
    pub fn pin_preset(&mut self, index: usize) {
        if let Some(preset) = self.presets.get(index) {
            self.default_preset = Some(preset.id);
            self.dirty = true;
            self.flash(format!("Pinned preset: {}", preset.name));
        }
    }
    pub fn load_memories(&mut self) {
        let query = self.memory_query.iter().collect::<String>();
        let workspace = workspace_key();
        let selected_id = self.memory_selected.then(|| {
            self.memories
                .get(self.overlay_selection)
                .map(|memory| memory.id.clone())
        });
        let selected_id = selected_id.flatten();
        let Some(preset_id) = self.chat().preset_id.map(|id| id.to_string()) else {
            self.memories.clear();
            self.memory_selected = false;
            self.memory_total = 0;
            return;
        };
        let total = memory::active_count(&preset_id);
        match memory::retrieve(
            &query,
            Some(&workspace),
            Some(&self.chat().id.to_string()),
            &preset_id,
            100,
            self.chat().work_mode,
        ) {
            Ok(items) => {
                self.memories = items.into_iter().map(|item| item.memory).collect();
                self.memory_total = match total {
                    Ok(total) => total,
                    Err(error) => {
                        self.flash(format!("Could not count memories: {error}"));
                        self.memories.len()
                    }
                };
                if let Some(index) = selected_id
                    .and_then(|id| self.memories.iter().position(|memory| memory.id == id))
                {
                    self.overlay_selection = index;
                    self.memory_list_offset = index.saturating_sub(2);
                } else {
                    self.overlay_selection = 0;
                    self.memory_selected = false;
                }
                self.memory_list_offset = self
                    .memory_list_offset
                    .min(self.memories.len().saturating_sub(1));
                self.memory_enrichment_pending = !self.memory_model.trim().is_empty()
                    && self.memories.iter().any(|memory| {
                        memory.generated.model.is_empty()
                            || (memory.generated.model != self.memory_model
                                && memory.generated.model != "manual")
                    });
            }
            Err(e) => self.flash(format!("Could not load memories: {e}")),
        }
    }
    pub fn select_memory(&mut self, index: usize, center_map: bool) {
        if self.memories.is_empty() {
            self.overlay_selection = 0;
            self.memory_selected = false;
            return;
        }
        self.overlay_selection = index.min(self.memories.len() - 1);
        self.memory_selected = true;
        self.memory_list_offset = self.overlay_selection.saturating_sub(2);
        if center_map {
            let memory = &self.memories[self.overlay_selection];
            self.memory_map_center_x = memory.map.x;
            self.memory_map_center_y = memory.map.y;
        }
    }
    pub fn clear_memory_selection(&mut self) {
        self.memory_selected = false;
        self.memory_last_click = None;
    }
    pub fn register_memory_click(&mut self, index: usize) -> bool {
        let now = Instant::now();
        let double_click = self
            .memory_last_click
            .is_some_and(|(previous, clicked_at)| {
                previous == index && now.duration_since(clicked_at) <= Duration::from_millis(450)
            });
        self.memory_last_click = (!double_click).then_some((index, now));
        double_click
    }
    pub fn cancel_memory_click(&mut self) {
        self.memory_last_click = None;
    }
    pub fn scroll_memory_list(&mut self, down: bool, visible: usize) {
        let maximum = self.memories.len().saturating_sub(visible.max(1));
        self.memory_list_offset = if down {
            self.memory_list_offset.saturating_add(1).min(maximum)
        } else {
            self.memory_list_offset.saturating_sub(1)
        };
    }
    pub fn scroll_memory_list_to(&mut self, row: u16, height: u16, visible: usize) {
        let maximum = self.memories.len().saturating_sub(visible.max(1));
        if maximum == 0 || height <= 1 {
            self.memory_list_offset = 0;
            return;
        }
        let fraction = f32::from(row.min(height - 1)) / f32::from(height - 1);
        self.memory_list_offset = (fraction * maximum as f32).round() as usize;
    }
    pub fn memory_query_selection_range(&self) -> Option<std::ops::Range<usize>> {
        selection_range(self.memory_query_selection_anchor, self.memory_query_cursor)
    }
    pub fn memory_query_insert(&mut self, character: char) {
        delete_selected(
            &mut self.memory_query,
            &mut self.memory_query_cursor,
            &mut self.memory_query_selection_anchor,
        );
        self.memory_query
            .insert(self.memory_query_cursor, character);
        self.memory_query_cursor += 1;
        self.memory_list_offset = 0;
        self.load_memories();
    }
    pub fn memory_query_insert_text(&mut self, text: &str) {
        delete_selected(
            &mut self.memory_query,
            &mut self.memory_query_cursor,
            &mut self.memory_query_selection_anchor,
        );
        let characters = text
            .chars()
            .filter(|character| *character != '\n' && *character != '\r')
            .collect::<Vec<_>>();
        let length = characters.len();
        self.memory_query.splice(
            self.memory_query_cursor..self.memory_query_cursor,
            characters,
        );
        self.memory_query_cursor += length;
        self.memory_list_offset = 0;
        self.load_memories();
    }
    pub fn memory_query_backspace(&mut self, word: bool) {
        if !delete_selected(
            &mut self.memory_query,
            &mut self.memory_query_cursor,
            &mut self.memory_query_selection_anchor,
        ) {
            let start = if word {
                word_left(&self.memory_query, self.memory_query_cursor)
            } else {
                self.memory_query_cursor.saturating_sub(1)
            };
            self.memory_query.drain(start..self.memory_query_cursor);
            self.memory_query_cursor = start;
        }
        self.memory_list_offset = 0;
        self.load_memories();
    }
    pub fn memory_query_delete(&mut self) {
        if !delete_selected(
            &mut self.memory_query,
            &mut self.memory_query_cursor,
            &mut self.memory_query_selection_anchor,
        ) && self.memory_query_cursor < self.memory_query.len()
        {
            self.memory_query.remove(self.memory_query_cursor);
        }
        self.memory_list_offset = 0;
        self.load_memories();
    }
    pub fn memory_query_move(&mut self, right: bool, word: bool, extend: bool) {
        move_horizontal(
            &self.memory_query,
            &mut self.memory_query_cursor,
            &mut self.memory_query_selection_anchor,
            right,
            word,
            extend,
        );
    }
    pub fn memory_query_move_boundary(&mut self, end: bool, extend: bool) {
        let target = if end { self.memory_query.len() } else { 0 };
        move_to(
            &mut self.memory_query_cursor,
            &mut self.memory_query_selection_anchor,
            target,
            extend,
        );
    }
    pub fn begin_memory(&mut self, index: Option<usize>) {
        if let Some(memory) = index.and_then(|i| self.memories.get(i)).cloned() {
            self.editing_memory = Some(memory.id.clone());
            self.memory_draft = memory
        } else {
            self.editing_memory = None;
            self.memory_draft = blank_memory();
            self.memory_draft.preset_id = self.chat().preset_id.map(|id| id.to_string());
        }
        self.memory_field = 2;
        self.memory_keywords_input = self.memory_draft.keywords.join(", ");
        self.memory_editing = false;
        self.memory_generated_changed = false;
        self.overlay = Overlay::MemoryEdit
    }
    pub fn save_memory(&mut self) {
        self.memory_draft.keywords = self
            .memory_keywords_input
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect();
        let workspace = workspace_key();
        let Some(preset_id) = self.chat().preset_id.map(|id| id.to_string()) else {
            self.flash("Select a preset before creating or editing memories");
            return;
        };
        let canonical_changed = self.editing_memory.as_ref().is_some_and(|id| {
            self.memories
                .iter()
                .find(|memory| &memory.id == id)
                .is_some_and(|memory| memory.content != self.memory_draft.content)
        });
        let result = if let Some(id) = &self.editing_memory {
            let scope_key = if self.memory_draft.scope == "conversation" {
                self.chat().id.to_string()
            } else {
                workspace.clone()
            };
            memory::update(
                id,
                &preset_id,
                &self.memory_draft.content,
                &self.memory_draft.scope,
                Some(&scope_key),
                &self.memory_draft.kind,
                self.memory_draft.importance,
                &self.memory_draft.keywords,
            )
            .and_then(|updated| updated.context("memory is not owned by the active preset"))
        } else {
            memory::add(
                &self.memory_draft.content,
                &self.memory_draft.scope,
                Some(&workspace),
                &self.memory_draft.kind,
                self.memory_draft.importance,
                Some(&self.chat().id.to_string()),
                &preset_id,
                &self.memory_draft.keywords,
            )
        };
        match result {
            Ok(saved) => {
                let metadata_result = if self.memory_generated_changed {
                    memory::update_generated_metadata(
                        &saved.id,
                        &preset_id,
                        &self.memory_draft.generated.short_title,
                        &self.memory_draft.generated.emoji,
                        &self.memory_draft.generated.related_ids,
                        "manual",
                    )
                    .map(|_| ())
                } else if canonical_changed {
                    memory::mark_generated_metadata_stale(&saved.id, &preset_id)
                } else {
                    Ok(())
                };
                if let Err(error) = metadata_result {
                    self.flash(format!(
                        "Memory saved, but metadata could not update: {error}"
                    ));
                }
                self.overlay = Overlay::Memories;
                self.load_memories();
                if let Some(index) = self
                    .memories
                    .iter()
                    .position(|memory| memory.id == saved.id)
                {
                    self.select_memory(index, true);
                }
                self.flash("Memory saved")
            }
            Err(e) => self.flash(format!("Could not save memory: {e}")),
        }
    }
    pub fn delete_editing_memory(&mut self) {
        let Some(id) = self.editing_memory.clone() else {
            self.overlay = Overlay::MemoryEdit;
            return;
        };
        let Some(preset_id) = self.chat().preset_id.map(|id| id.to_string()) else {
            self.flash("Select a preset before deleting memories");
            return;
        };
        match memory::delete(&id, &preset_id) {
            Ok(true) => {
                self.overlay = Overlay::Memories;
                self.load_memories();
                self.select_memory(self.overlay_selection, true);
                self.flash("Memory forgotten")
            }
            Ok(false) => self.flash("Memory is not owned by the active preset"),
            Err(error) => self.flash(format!("Could not delete memory: {error}")),
        }
    }
    pub fn go_to_memory_source(&mut self) {
        let source_ids = self.memory_draft.source_conversation_ids.clone();
        let index = source_ids.iter().find_map(|source| {
            self.chats
                .iter()
                .position(|chat| chat.id.to_string() == *source)
        });
        if let Some(index) = index {
            self.overlay_selection = index;
            self.open_selected_chat();
        } else {
            self.flash("Source conversation is unavailable");
        }
    }
    pub fn finish_stream(
        &mut self,
        usage: Usage,
        api_messages: Option<Vec<serde_json::Value>>,
        reasoning: String,
    ) {
        let response_time_ms = self
            .pending_since
            .take()
            .map(|started| started.elapsed().as_millis() as u64);
        self.rate_limit_status = None;
        self.agent_activity = None;
        self.media_generations.clear();
        let active_chat_id = self.active_chat_id();
        let runtime = self.chat_runtime.entry(active_chat_id).or_default();
        runtime.pending_work_separator = None;
        runtime.media_generations.clear();
        let generated_attachments = std::mem::take(&mut runtime.generated_attachments);
        if !self.streaming_body.is_empty()
            || !self.stream_parts.is_empty()
            || !generated_attachments.is_empty()
        {
            let handled_by_model = self.request_model();
            self.chats[self.active_chat].messages.push(Message {
                id: Uuid::new_v4(),
                role: Role::Assistant,
                body: std::mem::take(&mut self.streaming_body),
                usage: Some(usage),
                tools: std::mem::take(&mut self.tool_activity),
                response_parts: std::mem::take(&mut self.stream_parts),
                reasoning,
                attachments: generated_attachments,
                handled_by_model: Some(handled_by_model),
                used_multimedia_fallback: self.request_used_fallback,
                response_time_ms,
            });
            self.chats[self.active_chat].last_activity_at = Some(chrono::Utc::now().to_rfc3339());
            if let Some(messages) = api_messages {
                self.chats[self.active_chat].api_messages = sanitize_api_messages(messages);
            }
            self.dirty = true;
        }
        let history = std::mem::take(&mut self.chats[self.active_chat].api_messages);
        self.chats[self.active_chat].api_messages = sanitize_api_messages(history);
        self.request_model_override = None;
        self.request_used_fallback = false;
        self.chats[self.active_chat].tasks.clear();
        self.store_active_runtime();
    }
    pub fn finish_stream_for(
        &mut self,
        chat_id: Uuid,
        usage: Usage,
        api_messages: Option<Vec<serde_json::Value>>,
        reasoning: String,
    ) {
        if chat_id == self.active_chat_id() {
            self.finish_stream(usage, api_messages, reasoning);
            return;
        }
        let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == chat_id) else {
            return;
        };
        let state = self.chat_runtime.entry(chat_id).or_default();
        state.pending_work_separator = None;
        let response_time_ms = state
            .pending_since
            .take()
            .map(|started| started.elapsed().as_millis() as u64);
        state.rate_limit_status = None;
        state.agent_activity = None;
        state.media_generations.clear();
        let generated_attachments = std::mem::take(&mut state.generated_attachments);
        if !state.streaming_body.is_empty()
            || !state.stream_parts.is_empty()
            || !generated_attachments.is_empty()
        {
            let model = state
                .request_model_override
                .clone()
                .unwrap_or_else(|| chat.model.clone());
            chat.messages.push(Message {
                id: Uuid::new_v4(),
                role: Role::Assistant,
                body: std::mem::take(&mut state.streaming_body),
                usage: Some(usage),
                tools: std::mem::take(&mut state.tool_activity),
                response_parts: std::mem::take(&mut state.stream_parts),
                reasoning,
                attachments: generated_attachments,
                handled_by_model: Some(model),
                used_multimedia_fallback: state.request_used_fallback,
                response_time_ms,
            });
            chat.last_activity_at = Some(chrono::Utc::now().to_rfc3339());
            if let Some(messages) = api_messages {
                chat.api_messages = sanitize_api_messages(messages);
            }
            self.dirty = true;
        }
        chat.api_messages = sanitize_api_messages(std::mem::take(&mut chat.api_messages));
        state.request_model_override = None;
        state.request_used_fallback = false;
        state.completed_while_away = true;
        chat.tasks.clear();
    }
    pub fn push_stream_text(&mut self, text: String) {
        let chat_id = self.active_chat_id();
        let pending_separator = if text.trim().is_empty() {
            None
        } else {
            self.chat_runtime
                .entry(chat_id)
                .or_default()
                .pending_work_separator
                .take()
        };
        if let Some(elapsed_ms) = pending_separator {
            self.stream_parts
                .push(ResponsePart::WorkSeparator(elapsed_ms));
            self.chat_runtime
                .entry(chat_id)
                .or_default()
                .stream_parts
                .push(ResponsePart::WorkSeparator(elapsed_ms));
        }
        append_stream_text(&mut self.streaming_body, &mut self.stream_parts, &text);
        let state = self.chat_runtime.entry(chat_id).or_default();
        append_stream_text(&mut state.streaming_body, &mut state.stream_parts, &text);
        if !state.follow_output {
            state.unseen_output = true;
        }
    }
    pub fn push_stream_text_for(&mut self, chat_id: Uuid, text: String) {
        if chat_id == self.active_chat_id() {
            self.push_stream_text(text);
            return;
        }
        let state = self.chat_runtime.entry(chat_id).or_default();
        if !text.trim().is_empty()
            && let Some(elapsed_ms) = state.pending_work_separator.take()
        {
            state
                .stream_parts
                .push(ResponsePart::WorkSeparator(elapsed_ms));
        }
        append_stream_text(&mut state.streaming_body, &mut state.stream_parts, &text);
        state.unseen_output = true;
    }
    pub fn push_stream_tool(&mut self, activity: String) {
        if !self.chat().work_mode {
            return;
        }
        self.tool_activity.push(activity.clone());
        self.stream_parts.push(ResponsePart::Tool(activity.clone()));
        let state = self.chat_runtime.entry(self.active_chat_id()).or_default();
        state.tool_activity.push(activity.clone());
        state.stream_parts.push(ResponsePart::Tool(activity));
        if !state.follow_output {
            state.unseen_output = true;
        }
    }
    pub fn push_stream_tool_for(&mut self, chat_id: Uuid, activity: String) {
        if chat_id == self.active_chat_id() {
            self.push_stream_tool(activity);
            return;
        }
        if !self
            .chats
            .iter()
            .any(|chat| chat.id == chat_id && chat.work_mode)
        {
            return;
        }
        let state = self.chat_runtime.entry(chat_id).or_default();
        state.tool_activity.push(activity.clone());
        state.stream_parts.push(ResponsePart::Tool(activity));
        state.unseen_output = true;
    }
    pub fn open_work_tool_detail(&mut self, id: String) {
        self.work_tool_detail_id = Some(id);
        self.work_tool_detail_section = 0;
        self.work_tool_call_scroll = 0;
        self.work_tool_result_scroll = 0;
        self.overlay = Overlay::WorkToolDetail;
    }
    pub fn close_work_tool_detail(&mut self) {
        self.overlay = Overlay::None;
        self.work_tool_detail_id = None;
        self.work_tool_detail_section = 0;
        self.work_tool_call_scroll = 0;
        self.work_tool_result_scroll = 0;
    }
    pub fn push_work_tool(&mut self, activity: WorkToolActivity) {
        if !self.chat().work_mode && !crate::web::is_tool(&activity.name) {
            return;
        }
        upsert_work_tool(&mut self.stream_parts, activity.clone());
        let state = self.chat_runtime.entry(self.active_chat_id()).or_default();
        upsert_work_tool(&mut state.stream_parts, activity);
        if !state.follow_output {
            state.unseen_output = true;
        }
    }
    pub fn push_work_tool_for(&mut self, chat_id: Uuid, activity: WorkToolActivity) {
        if chat_id == self.active_chat_id() {
            self.push_work_tool(activity);
            return;
        }
        if !self.chats.iter().any(|chat| {
            chat.id == chat_id && (chat.work_mode || crate::web::is_tool(&activity.name))
        }) {
            return;
        }
        let state = self.chat_runtime.entry(chat_id).or_default();
        upsert_work_tool(&mut state.stream_parts, activity);
        state.unseen_output = true;
    }
    pub fn push_work_separator(&mut self, elapsed_ms: u64) {
        if !self.chat().work_mode || elapsed_ms == 0 {
            return;
        }
        let state = self.chat_runtime.entry(self.active_chat_id()).or_default();
        state.pending_work_separator = Some(
            state
                .pending_work_separator
                .unwrap_or_default()
                .saturating_add(elapsed_ms),
        );
    }
    pub fn push_work_separator_for(&mut self, chat_id: Uuid, elapsed_ms: u64) {
        if chat_id == self.active_chat_id() {
            self.push_work_separator(elapsed_ms);
            return;
        }
        if elapsed_ms == 0
            || !self
                .chats
                .iter()
                .any(|chat| chat.id == chat_id && chat.work_mode)
        {
            return;
        }
        let state = self.chat_runtime.entry(chat_id).or_default();
        state.pending_work_separator = Some(
            state
                .pending_work_separator
                .unwrap_or_default()
                .saturating_add(elapsed_ms),
        );
    }
    pub fn update_work_changes(&mut self, chat_id: Uuid, changes: Vec<WorkFileChange>) {
        if let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == chat_id) {
            chat.work_changes = changes;
            self.dirty = true;
        }
    }
    pub fn update_context_usage(&mut self, chat_id: Uuid, used: usize, limit: usize) {
        if let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == chat_id) {
            chat.context_used_tokens = used;
            chat.context_limit_tokens = limit;
            self.dirty = true;
        }
    }
    pub fn push_work_mode_proposal(&mut self, path: String) {
        self.stream_parts
            .push(ResponsePart::WorkModeProposalFor(path.clone()));
        let state = self.chat_runtime.entry(self.active_chat_id()).or_default();
        state
            .stream_parts
            .push(ResponsePart::WorkModeProposalFor(path));
        if !state.follow_output {
            state.unseen_output = true;
        }
    }
    pub fn push_work_mode_proposal_for(&mut self, chat_id: Uuid, path: String) {
        if chat_id == self.active_chat_id() {
            self.push_work_mode_proposal(path);
            return;
        }
        let state = self.chat_runtime.entry(chat_id).or_default();
        state
            .stream_parts
            .push(ResponsePart::WorkModeProposalFor(path));
        state.unseen_output = true;
    }
    pub fn request_model(&self) -> String {
        self.request_model_override
            .clone()
            .unwrap_or_else(|| self.chat().model.clone())
    }
    pub fn add_attachment(&mut self, requested: &str) {
        match attachment_from_path(requested) {
            Ok(attachment) => {
                if self
                    .pending_attachments
                    .iter()
                    .any(|item| item.path == attachment.path)
                {
                    self.flash("That file is already attached");
                } else if self.pending_attachments.len() >= 8 {
                    self.flash("A message can have at most 8 attachments");
                } else {
                    self.pending_attachments.push(attachment);
                    self.flash("Attachment added");
                }
            }
            Err(error) => self.flash(error),
        }
    }
    pub fn paste_clipboard_image(&mut self) {
        if self.pending_attachments.len() >= 8 {
            self.flash("A message can have at most 8 attachments");
            return;
        }
        match clipboard_image_attachment() {
            Ok(attachment) => {
                self.pending_attachments.push(attachment);
                self.flash("Clipboard image attached");
            }
            Err(error) => self.flash(error),
        }
    }
    pub fn remove_last_attachment(&mut self) {
        if let Some(attachment) = self.pending_attachments.pop() {
            remove_managed_attachment(&attachment);
            self.flash("Removed last attachment");
        }
    }
    fn clear_pending_attachments(&mut self) {
        for attachment in self.pending_attachments.drain(..) {
            remove_managed_attachment(&attachment);
        }
    }
    pub fn fail_stream(&mut self, error: String) {
        let active_chat_id = self.active_chat_id();
        if let Some(state) = self.chat_runtime.get_mut(&active_chat_id) {
            state.pending_work_separator = None;
            state.media_generations.clear();
            for attachment in state.generated_attachments.drain(..) {
                remove_managed_attachment(&attachment);
            }
        }
        self.pending_since = None;
        self.streaming_body.clear();
        self.tool_activity.clear();
        self.stream_parts.clear();
        self.rate_limit_status = None;
        self.agent_activity = None;
        self.media_generations.clear();
        self.last_error = Some(error);
        self.chats[self.active_chat].tasks.clear();
        self.store_active_runtime();
    }
    pub fn fail_stream_for(&mut self, chat_id: Uuid, error: String) {
        if chat_id == self.active_chat_id() {
            self.fail_stream(error);
            return;
        }
        let state = self.chat_runtime.entry(chat_id).or_default();
        for attachment in state.generated_attachments.drain(..) {
            remove_managed_attachment(&attachment);
        }
        state.pending_since = None;
        state.pending_work_separator = None;
        state.streaming_body.clear();
        state.tool_activity.clear();
        state.stream_parts.clear();
        state.rate_limit_status = None;
        state.agent_activity = None;
        state.media_generations.clear();
        state.last_error = Some(error);
        state.completed_while_away = true;
        if let Some(chat) = self.chats.iter_mut().find(|chat| chat.id == chat_id) {
            chat.tasks.clear();
        }
    }
    pub fn retry(&mut self) {
        if self.last_error.is_some()
            && self
                .chat()
                .messages
                .last()
                .is_some_and(|m| m.role == Role::User)
        {
            self.last_error = None;
            self.pending_since = Some(Instant::now());
            self.request_pending = true;
            self.store_active_runtime();
        }
    }
    pub fn edit_failed_message(&mut self) {
        if self.is_thinking() {
            self.flash("Stop the response before editing a message");
            return;
        }
        if self.editing_message.is_some() {
            self.flash("This message is already being edited");
            return;
        }
        let Some(index) = self
            .chat()
            .messages
            .iter()
            .rposition(|message| message.role == Role::User)
        else {
            self.flash("There is no message to edit");
            return;
        };
        let body = self.chat().messages[index].body.clone();
        self.edit_restore_input = std::mem::take(&mut self.input);
        self.edit_restore_cursor = self.cursor.min(self.edit_restore_input.len());
        self.editing_message = Some(index);
        self.input = body.chars().collect();
        self.cursor = self.input.len();
        self.selection_anchor = None;
        self.preferred_column = None;
        self.last_error = None;
        self.streaming_body.clear();
        self.tool_activity.clear();
        self.stream_parts.clear();
        self.rate_limit_status = None;
        self.scroll = 0;
    }
    pub fn cancel_message_edit(&mut self) {
        if self.editing_message.take().is_some() {
            self.input = std::mem::take(&mut self.edit_restore_input);
            self.cursor = self.edit_restore_cursor.min(self.input.len());
            self.selection_anchor = None;
            self.preferred_column = None;
            self.edit_restore_cursor = 0;
            self.flash("Edit cancelled");
        } else {
            self.input.clear();
            self.cursor = 0;
            self.selection_anchor = None;
            self.preferred_column = None;
        }
    }
    pub fn begin_rename(&mut self) {
        self.rename_input = self.chats[self.overlay_selection].title.chars().collect();
        self.overlay = Overlay::Rename;
    }
    pub fn commit_rename(&mut self) {
        let title = self
            .rename_input
            .iter()
            .collect::<String>()
            .trim()
            .to_string();
        if title.is_empty() {
            self.flash("Conversation names cannot be empty");
            return;
        }
        self.chats[self.overlay_selection].title = title;
        self.rename_input.clear();
        self.overlay = Overlay::None;
        self.dirty = true;
    }
    pub fn delete_selected_chat(&mut self) {
        let selected = self.overlay_selection;
        let removed_id = self.chats[selected].id;
        let deleted_id = self.chats[selected].id.to_string();
        for attachment in self.chats[selected]
            .messages
            .iter()
            .flat_map(|message| &message.attachments)
        {
            remove_managed_attachment(attachment);
        }
        if self.chats.len() == 1 {
            let model = self.chats[0].model.clone();
            self.chats[0] = Chat::new(model);
            self.active_chat = 0;
            self.overlay_selection = 0;
        } else {
            self.chats.remove(selected);
            if self.active_chat == selected {
                self.active_chat = selected.min(self.chats.len() - 1);
            } else if self.active_chat > selected {
                self.active_chat -= 1;
            }
            self.overlay_selection = selected.min(self.chats.len() - 1);
        }
        self.pending_since = None;
        self.scroll = 0;
        self.chat_runtime.remove(&removed_id);
        self.load_active_runtime();
        self.dirty = true;
        let _ = crate::recall::clear_conversation(&deleted_id);
        self.flash("Conversation deleted");
    }
    pub fn open_selected_chat(&mut self) {
        self.store_active_runtime();
        self.begin_conversation_transition(self.overlay_selection);
        self.editing_message = None;
        self.edit_restore_input.clear();
        self.edit_restore_cursor = 0;
        self.input.clear();
        self.cursor = 0;
        self.selection_anchor = None;
        self.preferred_column = None;
        self.text_selection_anchor = None;
        self.text_selection_current = None;
        self.text_selection_whole_message = None;
        self.text_last_click = None;
        self.selected_text.clear();
        self.idea_drawer_focused = false;
        self.idea_selection = 0;
        self.active_chat = self.overlay_selection;
        self.load_active_runtime();
        self.overlay = Overlay::None;
        self.dirty = true;
    }
    fn promote_chat(&mut self, index: usize) {
        if index == 0 {
            self.active_chat = 0;
            return;
        }
        let chat = self.chats.remove(index);
        self.chats.insert(0, chat);
        self.active_chat = 0;
    }
    pub fn flash(&mut self, text: impl Into<String>) {
        let text = text.into();
        let lower = text.to_ascii_lowercase();
        if lower.contains("failed")
            || lower.contains("error")
            || lower.contains("cannot")
            || lower.contains("unavailable")
            || lower.contains("must ")
            || lower.starts_with("enter ")
            || lower.starts_with("paste ")
        {
            self.shake_current();
        } else if self.theme_config.animations != AnimationLevel::Off
            && (lower.contains("saved")
                || lower.contains("copied")
                || lower.contains("completed")
                || lower.contains("applied")
                || lower.contains("enabled")
                || lower.contains("changed")
                || lower.contains("added")
                || lower.contains("removed")
                || lower.contains("deleted")
                || lower.contains("pinned"))
        {
            self.animations.pulse_target = Some(self.overlay);
            self.animations.pulse = crate::animation::Animation::new(
                0.0,
                1.0,
                Duration::from_millis(180),
                crate::animation::Easing::EaseOut,
            );
        }
        self.notifications.push(ToastNotification {
            text,
            shown_at: Instant::now(),
        });
        if self.notifications.len() > 8 {
            self.notifications.remove(0);
        }
    }
}
fn selection_range(anchor: Option<usize>, cursor: usize) -> Option<std::ops::Range<usize>> {
    anchor.and_then(|anchor| {
        let range = anchor.min(cursor)..anchor.max(cursor);
        (!range.is_empty()).then_some(range)
    })
}

fn delete_selected(text: &mut Vec<char>, cursor: &mut usize, anchor: &mut Option<usize>) -> bool {
    let Some(range) = selection_range(*anchor, *cursor) else {
        *anchor = None;
        return false;
    };
    *cursor = range.start;
    text.drain(range);
    *anchor = None;
    true
}

fn move_to(cursor: &mut usize, anchor: &mut Option<usize>, target: usize, extend: bool) {
    if extend {
        anchor.get_or_insert(*cursor);
    } else {
        *anchor = None;
    }
    *cursor = target;
    if anchor.is_some_and(|start| start == *cursor) {
        *anchor = None;
    }
}

fn word_left(text: &[char], mut cursor: usize) -> usize {
    while cursor > 0 && text[cursor - 1].is_whitespace() {
        cursor -= 1;
    }
    if cursor == 0 {
        return 0;
    }
    let word = text[cursor - 1].is_alphanumeric() || text[cursor - 1] == '_';
    while cursor > 0
        && !text[cursor - 1].is_whitespace()
        && (text[cursor - 1].is_alphanumeric() || text[cursor - 1] == '_') == word
    {
        cursor -= 1;
    }
    cursor
}

fn word_right(text: &[char], mut cursor: usize) -> usize {
    if cursor >= text.len() {
        return text.len();
    }
    let word = text[cursor].is_alphanumeric() || text[cursor] == '_';
    while cursor < text.len()
        && !text[cursor].is_whitespace()
        && (text[cursor].is_alphanumeric() || text[cursor] == '_') == word
    {
        cursor += 1;
    }
    while cursor < text.len() && text[cursor].is_whitespace() {
        cursor += 1;
    }
    cursor
}

fn move_horizontal(
    text: &[char],
    cursor: &mut usize,
    anchor: &mut Option<usize>,
    right: bool,
    word: bool,
    extend: bool,
) {
    if !extend && let Some(range) = selection_range(*anchor, *cursor) {
        move_to(
            cursor,
            anchor,
            if right { range.end } else { range.start },
            false,
        );
        return;
    }
    let target = if right {
        if word {
            word_right(text, *cursor)
        } else {
            (*cursor + 1).min(text.len())
        }
    } else if word {
        word_left(text, *cursor)
    } else {
        cursor.saturating_sub(1)
    };
    move_to(cursor, anchor, target, extend);
}

fn visual_positions(text: &[char], width: usize) -> Vec<(usize, usize)> {
    let width = width.max(1);
    let mut positions = Vec::with_capacity(text.len() + 1);
    let (mut row, mut column) = (0, 0);
    positions.push((row, column));
    for character in text {
        if *character == '\n' {
            row += 1;
            column = 0;
        } else {
            let size = unicode_width::UnicodeWidthChar::width(*character).unwrap_or(0);
            if column + size > width {
                row += 1;
                column = 0;
            }
            column += size;
            if column >= width {
                row += 1;
                column = 0;
            }
        }
        positions.push((row, column));
    }
    positions
}

#[allow(clippy::too_many_arguments)]
fn move_vertical(
    text: &[char],
    cursor: &mut usize,
    anchor: &mut Option<usize>,
    preferred_column: &mut Option<usize>,
    width: usize,
    down: bool,
    extend: bool,
) {
    let positions = visual_positions(text, width);
    let (row, column) = positions[*cursor];
    let wanted_column = *preferred_column.get_or_insert(column);
    let target_row = if down { row + 1 } else { row.saturating_sub(1) };
    if target_row == row {
        return;
    }
    let target = positions
        .iter()
        .enumerate()
        .filter(|(_, (candidate_row, _))| *candidate_row == target_row)
        .min_by_key(|(_, (_, candidate_column))| candidate_column.abs_diff(wanted_column))
        .map(|(index, _)| index)
        .unwrap_or(*cursor);
    move_to(cursor, anchor, target, extend);
}

fn shell_script(language: &str, code: &str) -> (&'static str, String) {
    match language.trim().to_ascii_lowercase().as_str() {
        "fish" => (
            "fish",
            format!(
                "function __reca_stop --on-event fish_postexec\n  set -l result $status\n  if test $result -ne 0\n    exit $result\n  end\nend\n{code}"
            ),
        ),
        "bash" => ("bash", format!("set -e\n{code}")),
        _ => ("sh", format!("set -e\n{code}")),
    }
}

fn workspace_key() -> String {
    std::env::current_dir()
        .unwrap_or_default()
        .canonicalize()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

const INLINE_TEXT_ATTACHMENT_BYTES: u64 = 48 * 1024;
const MAX_IMAGE_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;
const MAX_CLIPBOARD_PIXELS: usize = 40_000_000;

fn clipboard_image_attachment() -> Result<Attachment, String> {
    let mut clipboard =
        arboard::Clipboard::new().map_err(|error| format!("Clipboard unavailable: {error}"))?;
    let image = clipboard
        .get_image()
        .map_err(|_| "The clipboard does not contain a supported image".to_string())?;
    let pixels = image
        .width
        .checked_mul(image.height)
        .ok_or("Clipboard image dimensions are too large")?;
    if pixels == 0 || pixels > MAX_CLIPBOARD_PIXELS {
        return Err("Clipboard image exceeds the 40-megapixel limit".into());
    }
    let width = u32::try_from(image.width).map_err(|_| "Clipboard image width is too large")?;
    let height = u32::try_from(image.height).map_err(|_| "Clipboard image height is too large")?;
    let expected = pixels
        .checked_mul(4)
        .ok_or("Clipboard image is too large")?;
    if image.bytes.len() != expected {
        return Err("Clipboard returned malformed RGBA image data".into());
    }
    let id = Uuid::new_v4();
    let directory = dirs::data_local_dir()
        .ok_or("No user data directory is available")?
        .join("reca")
        .join("attachments");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create attachment cache: {error}"))?;
    let path = directory.join(format!("{id}.png"));
    image::save_buffer_with_format(
        &path,
        image.bytes.as_ref(),
        width,
        height,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|error| format!("Could not cache clipboard image: {error}"))?;
    let size = std::fs::metadata(&path)
        .map_err(|error| format!("Could not inspect cached clipboard image: {error}"))?
        .len();
    if size > MAX_IMAGE_ATTACHMENT_BYTES {
        let _ = std::fs::remove_file(&path);
        return Err("Clipboard image exceeds the 20 MiB encoded attachment limit".into());
    }
    Ok(Attachment {
        id,
        path,
        name: format!("clipboard-{}.png", &id.to_string()[..8]),
        mime_type: "image/png".into(),
        kind: AttachmentKind::Image,
        size,
        width: Some(width),
        height: Some(height),
        duration_seconds: None,
        generation: None,
    })
}

fn remove_managed_attachment(attachment: &Attachment) {
    let Some(root) = dirs::data_local_dir().map(|path| path.join("reca").join("attachments"))
    else {
        return;
    };
    if attachment.path.parent() == Some(root.as_path()) {
        let _ = std::fs::remove_file(&attachment.path);
    }
}

fn attachment_from_path(requested: &str) -> Result<Attachment, String> {
    let workspace = std::env::current_dir()
        .and_then(|path| path.canonicalize())
        .map_err(|error| format!("Workspace unavailable: {error}"))?;
    let requested = PathBuf::from(requested.trim());
    let joined = if requested.is_absolute() {
        requested
    } else {
        workspace.join(requested)
    };
    let path = joined
        .canonicalize()
        .map_err(|error| format!("Attachment unavailable: {error}"))?;
    if !path.starts_with(&workspace) {
        return Err("Attachments must be inside the current workspace".into());
    }
    let metadata = std::fs::metadata(&path)
        .map_err(|error| format!("Could not inspect attachment: {error}"))?;
    if !metadata.is_file() {
        return Err("Attachment path is not a file".into());
    }
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let (kind, mime_type) = match extension.as_str() {
        "png" => (AttachmentKind::Image, "image/png"),
        "jpg" | "jpeg" => (AttachmentKind::Image, "image/jpeg"),
        "gif" => (AttachmentKind::Image, "image/gif"),
        "webp" => (AttachmentKind::Image, "image/webp"),
        "txt" | "md" | "rs" | "toml" | "json" | "yaml" | "yml" | "py" | "js" | "ts" | "tsx"
        | "jsx" | "c" | "h" | "cpp" | "hpp" | "go" | "java" | "kt" | "sh" | "css" | "html"
        | "xml" | "sql" => (AttachmentKind::Text, "text/plain"),
        _ => return Err(
            "Unsupported attachment type; choose a text, source/code, PNG, JPEG, GIF, or WebP file"
                .into(),
        ),
    };
    let dimensions = if kind == AttachmentKind::Image {
        Some(
            image::image_dimensions(&path)
                .map_err(|error| format!("Invalid image attachment: {error}"))?,
        )
    } else {
        None
    };
    if kind == AttachmentKind::Image && metadata.len() > MAX_IMAGE_ATTACHMENT_BYTES {
        return Err("Image exceeds the 20 MiB attachment limit".into());
    }
    if kind == AttachmentKind::Text {
        if metadata.len() <= INLINE_TEXT_ATTACHMENT_BYTES {
            std::fs::read_to_string(&path)
                .map_err(|_| "Text attachment is not valid UTF-8".to_string())?;
        } else {
            read_text_prefix(&path, INLINE_TEXT_ATTACHMENT_BYTES as usize)?;
        }
    }
    Ok(Attachment {
        id: Uuid::new_v4(),
        name: path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("attachment")
            .into(),
        path,
        mime_type: mime_type.into(),
        kind,
        size: metadata.len(),
        width: dimensions.map(|value| value.0),
        height: dimensions.map(|value| value.1),
        duration_seconds: None,
        generation: None,
    })
}

fn attachment_content(
    body: &str,
    attachments: &[Attachment],
) -> Result<(serde_json::Value, bool), String> {
    if attachments.is_empty() {
        return Ok((serde_json::Value::String(body.into()), false));
    }
    let mut parts = Vec::new();
    let mut cache_hit = false;
    if !body.is_empty() {
        parts.push(serde_json::json!({"type":"text","text":body}));
    }
    for attachment in attachments {
        match attachment.kind {
            AttachmentKind::Text if attachment.size <= INLINE_TEXT_ATTACHMENT_BYTES => {
                let (text, hit) = cached_text_extraction(&attachment.path, usize::MAX)
                    .map_err(|error| format!("Could not read {}: {error}", attachment.name))?;
                cache_hit |= hit;
                parts.push(serde_json::json!({"type":"text","text":format!("Attached file `{}`:\n```\n{}\n```", attachment.name, text)}));
            }
            AttachmentKind::Text => {
                let (preview, hit) = cached_text_extraction(&attachment.path, 16 * 1024)?;
                cache_hit |= hit;
                parts.push(serde_json::json!({"type":"text","text":format!("Attached large file `{}` ({} bytes) at `{}`. Here is a bounded prefix:\n```\n{}\n```\nInspect further progressively with filesystem read/search tools when available.", attachment.name, attachment.size, attachment.path.display(), preview)}));
            }
            AttachmentKind::Image => {
                let bytes = std::fs::read(&attachment.path)
                    .map_err(|error| format!("Could not read {}: {error}", attachment.name))?;
                parts.push(serde_json::json!({"type":"image_url","image_url":{"url":format!("data:{};base64,{}", attachment.mime_type, BASE64.encode(bytes))}}));
            }
            AttachmentKind::Audio => {
                parts.push(serde_json::json!({"type":"text","text":format!("Attached audio file `{}` ({} bytes) at `{}`.", attachment.name, attachment.size, attachment.path.display())}));
            }
        }
    }
    Ok((serde_json::Value::Array(parts), cache_hit))
}

fn cached_text_extraction(path: &std::path::Path, limit: usize) -> Result<(String, bool), String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type Key = (std::path::PathBuf, u64, u64, usize);
    static CACHE: OnceLock<Mutex<HashMap<Key, String>>> = OnceLock::new();
    let metadata = std::fs::metadata(path)
        .map_err(|error| format!("Could not inspect text attachment: {error}"))?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_secs());
    let key = (path.to_path_buf(), modified, metadata.len(), limit);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(value) = cache
        .lock()
        .map_err(|_| "Text cache unavailable")?
        .get(&key)
    {
        return Ok((value.clone(), true));
    }
    let value = if limit == usize::MAX {
        std::fs::read_to_string(path)
            .map_err(|error| format!("Could not read text attachment: {error}"))?
    } else {
        read_text_prefix(path, limit)?
    };
    cache
        .lock()
        .map_err(|_| "Text cache unavailable")?
        .insert(key, value.clone());
    Ok((value, false))
}

fn read_text_prefix(path: &std::path::Path, limit: usize) -> Result<String, String> {
    use std::io::Read;
    let file = std::fs::File::open(path)
        .map_err(|error| format!("Could not open text attachment: {error}"))?;
    let mut bytes = Vec::new();
    file.take(limit as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read text attachment: {error}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(crate) fn sanitize_api_messages(
    mut messages: Vec<serde_json::Value>,
) -> Vec<serde_json::Value> {
    for message in &mut messages {
        let Some(parts) = message
            .get_mut("content")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        for part in parts {
            let is_inline_image = part["type"].as_str() == Some("image_url")
                && part
                    .pointer("/image_url/url")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|url| url.starts_with("data:"));
            if is_inline_image {
                *part = serde_json::json!({"type":"text","text":"[Image attachment retained by RECA as conversation metadata; binary payload omitted from persistent API history.]"});
            }
        }
    }
    messages
}
fn blank_memory() -> Memory {
    Memory {
        id: String::new(),
        content: String::new(),
        scope: "global".into(),
        workspace: None,
        kind: "preference".into(),
        importance: 5,
        confidence: 1.0,
        status: "active".into(),
        created_at: String::new(),
        updated_at: String::new(),
        last_accessed_at: None,
        expires_at: None,
        retrieval_count: 0,
        reinforcement_count: 1,
        pinned: false,
        source_chat_id: None,
        source_conversation_ids: vec![],
        source_message_ids: vec![],
        preset_id: None,
        keywords: vec![],
        entities: vec![],
        superseded_by: None,
        origin: "manual".into(),
        generated: Default::default(),
        map: Default::default(),
    }
}

fn append_stream_text(body: &mut String, parts: &mut Vec<ResponsePart>, text: &str) {
    body.push_str(text);
    if let Some(ResponsePart::Text(current)) = parts.last_mut() {
        current.push_str(text);
    } else if !text.trim().is_empty() {
        // Providers commonly emit a newline-only delta between tool rounds. It
        // belongs in the aggregate body without splitting one tool phase.
        parts.push(ResponsePart::Text(text.to_owned()));
    }
}

fn upsert_work_tool(parts: &mut Vec<ResponsePart>, activity: WorkToolActivity) {
    if let Some(existing) = parts.iter_mut().rev().find_map(|part| match part {
        ResponsePart::WorkTool(existing) if existing.id == activity.id => Some(existing),
        _ => None,
    }) {
        *existing = activity;
    } else {
        parts.push(ResponsePart::WorkTool(activity));
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn codex_usage_survives_storage_and_provider_switching() {
        let mut app = super::App::default();
        app.chats[0].model = "codex/model".into();
        for (model, cost, quota) in [
            ("openai/model", 0.25, None),
            (
                "codex/model",
                0.0,
                Some(crate::codex::QuotaUsage {
                    five_hour: Some(2.0),
                    weekly: Some(0.5),
                }),
            ),
            (
                "codex/model",
                0.0,
                Some(crate::codex::QuotaUsage {
                    five_hour: Some(3.0),
                    weekly: Some(1.0),
                }),
            ),
        ] {
            app.push_stream_text("answer".into());
            app.chats[0].model = model.into();
            app.finish_stream(
                super::Usage {
                    cost,
                    codex: quota,
                    ..Default::default()
                },
                None,
                String::new(),
            );
        }
        let stored = serde_json::to_string(app.chat()).unwrap();
        app.chats[0] = serde_json::from_str(&stored).unwrap();
        assert_eq!(app.conversation_usage().cost, 0.25);
        assert_eq!(app.conversation_usage().codex.unwrap().five_hour, Some(5.0));
        assert_eq!(app.last_usage().codex.unwrap().weekly, Some(1.0));
        let old: super::Usage = serde_json::from_str(
            r#"{"prompt_tokens":1,"completion_tokens":2,"total_tokens":3,"cost":0.1}"#,
        )
        .unwrap();
        assert!(old.codex.is_none());
    }
    use super::*;

    #[test]
    fn generated_audio_is_attached_to_the_finishing_assistant_message() {
        let mut app = App::default();
        let chat_id = app.active_chat_id();
        let attachment = Attachment {
            id: Uuid::new_v4(),
            path: "tone.wav".into(),
            name: "tone.wav".into(),
            mime_type: "audio/wav".into(),
            kind: AttachmentKind::Audio,
            size: 42,
            width: None,
            height: None,
            duration_seconds: Some(1.25),
            generation: None,
        };
        app.register_generated_attachment(chat_id, attachment.clone());
        app.push_stream_text("Here is the tone.".into());
        app.finish_stream(Default::default(), None, String::new());
        let response = app.chat().messages.last().unwrap();
        assert_eq!(response.role, Role::Assistant);
        assert_eq!(response.attachments.len(), 1);
        assert_eq!(response.attachments[0].id, attachment.id);
        assert_eq!(response.attachments[0].duration_seconds, Some(1.25));
    }
    #[test]
    fn media_generation_state_cleans_up_on_finish_and_failure() {
        let mut app = App::default();
        let chat_id = app.active_chat_id();
        app.start_media_generation_for(chat_id, "audio-a".into());
        app.start_media_generation_for(chat_id, "image-b".into());
        assert!(app.is_generating_media());
        assert_eq!(app.media_generations.len(), 2);
        app.finish_media_generation_for(chat_id, "audio-a");
        assert!(app.is_generating_media());
        app.finish_stream(Default::default(), None, String::new());
        assert!(!app.is_generating_media());
        assert!(app.runtime(chat_id).unwrap().media_generations.is_empty());

        app.start_media_generation_for(chat_id, "audio-c".into());
        app.fail_stream("generation failed".into());
        assert!(!app.is_generating_media());
        assert!(app.runtime(chat_id).unwrap().media_generations.is_empty());
    }
    #[test]
    fn runnable_scripts_stop_after_a_failed_command() {
        let (program, script) = shell_script("bash", "false\necho nope");
        assert_eq!(program, "bash");
        assert!(script.starts_with("set -e\n"));
        let (program, script) = shell_script("fish", "false\necho nope");
        assert_eq!(program, "fish");
        assert!(script.contains("fish_postexec"));
    }
    #[test]
    fn submission_leaves_title_for_the_model() {
        let mut app = App::default();
        for c in "A useful first message".chars() {
            app.insert(c);
        }
        app.submit();
        assert_eq!(app.chat().title, "New chat");
        assert_eq!(app.chat().messages.len(), 1);
        assert!(app.input.is_empty());
        assert!(app.dirty);
    }
    #[test]
    fn editor_handles_unicode() {
        let mut app = App::default();
        app.insert('é');
        app.insert('🦀');
        app.move_horizontal(false, false, false);
        app.backspace();
        assert_eq!(app.input_text(), "🦀");
    }
    #[test]
    fn editor_selects_replaces_and_deletes_words() {
        let mut app = App::default();
        for character in "hello world".chars() {
            app.insert(character);
        }
        app.move_horizontal(false, true, false);
        assert_eq!(app.cursor, 6);
        app.move_horizontal(true, false, true);
        app.move_horizontal(true, false, true);
        app.insert('X');
        assert_eq!(app.input_text(), "hello Xrld");
        app.cursor = app.input.len();
        app.delete_word_backwards();
        assert_eq!(app.input_text(), "hello ");
    }
    #[test]
    fn editor_moves_between_visual_lines() {
        let mut app = App {
            editor_width: 4,
            ..App::default()
        };
        for character in "abcdefgh".chars() {
            app.insert(character);
        }
        app.cursor = 2;
        app.move_vertical(true, false);
        assert_eq!(app.cursor, 6);
        app.move_vertical(false, true);
        assert_eq!(app.cursor, 2);
        assert_eq!(app.selection_range(), Some(2..6));
    }
    #[test]
    fn new_chat_inherits_model() {
        let mut app = App::default();
        app.chats[0].model = "example/model".into();
        app.new_chat();
        assert_eq!(app.chat().model, "example/model");
    }

    #[test]
    fn new_chat_uses_default_reasoning_mode() {
        let mut app = App {
            default_reasoning_mode: ReasoningMode::High,
            ..App::default()
        };
        app.new_chat();
        assert_eq!(app.chat().reasoning_mode, ReasoningMode::High);
    }
    #[test]
    fn deleting_active_chat_keeps_valid_selection() {
        let mut app = App::default();
        app.new_chat();
        app.new_chat();
        app.overlay_selection = 2;
        app.delete_selected_chat();
        assert_eq!(app.chats.len(), 2);
        assert_eq!(app.active_chat, 0);
        assert_eq!(app.overlay_selection, 1);
    }

    #[test]
    fn conversation_motion_only_runs_at_full_animation_level() {
        let mut app = App::default();
        app.chats.push(Chat::new("second/model".into()));
        app.overlay_selection = 1;
        app.open_selected_chat();
        assert!(app.animations.previous_chat.is_some());

        let mut reduced = App::default();
        reduced.theme_config.animations = AnimationLevel::Reduced;
        reduced.chats.push(Chat::new("second/model".into()));
        reduced.overlay_selection = 1;
        reduced.open_selected_chat();
        assert!(reduced.animations.previous_chat.is_none());
    }

    #[test]
    fn feedback_animations_follow_level_and_result_kind() {
        let mut app = App::default();
        app.overlay = Overlay::Appearance;
        app.flash("Theme saved");
        assert_eq!(app.animations.pulse_target, Some(Overlay::Appearance));
        app.flash("Every color must be valid");
        assert_eq!(app.animations.shake_target, Some(Overlay::Appearance));

        let mut reduced = App::default();
        reduced.theme_config.animations = AnimationLevel::Reduced;
        reduced.flash("Input cannot be empty");
        assert!(reduced.animations.shake_target.is_none());
    }

    #[test]
    fn nested_settings_pages_keep_directional_transition_state() {
        let mut app = App::default();
        app.animations.last_overlay = Overlay::Memories;
        app.overlay = Overlay::MemoryEdit;
        app.sync_animations();
        assert_eq!(
            app.animations.previous_settings_page,
            Some(Overlay::Memories)
        );
        assert_eq!(app.animations.settings_direction, 1.0);

        app.animations.last_overlay = Overlay::MemoryEdit;
        app.overlay = Overlay::Memories;
        app.sync_animations();
        assert_eq!(
            app.animations.previous_settings_page,
            Some(Overlay::MemoryEdit)
        );
        assert_eq!(app.animations.settings_direction, -1.0);
    }
    #[test]
    fn deleting_only_chat_creates_fresh_chat() {
        let mut app = App::default();
        let previous_id = app.chat().id;
        app.delete_selected_chat();
        assert_eq!(app.chats.len(), 1);
        assert_ne!(app.chat().id, previous_id);
    }
    #[test]
    fn opening_chat_preserves_conversation_order() {
        let mut app = App::default();
        let original_id = app.chat().id;
        app.new_chat();
        app.overlay_selection = 1;
        app.open_selected_chat();
        assert_eq!(app.chats[1].id, original_id);
        assert_eq!(app.active_chat, 1);
        assert!(app.dirty);
    }
    #[test]
    fn reasoning_selector_uses_model_advertised_efforts() {
        let mut app = App::default();
        let model = app.chat().model.clone();
        app.reasoning_models.insert(model.clone());
        app.model_reasoning_modes.insert(
            model,
            vec![
                ReasoningMode::Minimal,
                ReasoningMode::High,
                ReasoningMode::Max,
            ],
        );
        assert_eq!(
            app.select_options(SelectKind::ReasoningLevel),
            vec!["Default", "Off", "Minimal", "High", "Max"]
        );
    }
    #[test]
    fn finishing_work_clears_transient_workspace_tasks() {
        let mut app = App::default();
        app.chats[0].tasks.push(WorkTask {
            id: Uuid::new_v4(),
            title: "Temporary".into(),
            details: None,
            status: TaskStatus::Active,
            note: None,
        });
        app.finish_stream(Usage::default(), None, String::new());
        assert!(app.chat().tasks.is_empty());
    }
    #[test]
    fn aggregates_completed_request_usage() {
        let mut app = App::default();
        app.chats[0].messages.push(Message {
            id: Uuid::new_v4(),
            role: Role::Assistant,
            body: "one".into(),
            usage: Some(Usage {
                codex: None,
                prompt_tokens: 10,
                completion_tokens: 3,
                total_tokens: 13,
                cost: 0.00125,
            }),
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        app.chats[0].messages.push(Message {
            id: Uuid::new_v4(),
            role: Role::Assistant,
            body: "two".into(),
            usage: Some(Usage {
                codex: None,
                prompt_tokens: 15,
                completion_tokens: 4,
                total_tokens: 19,
                cost: 0.00275,
            }),
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        let usage = app.conversation_usage();
        assert_eq!(usage.total_tokens, 32);
        assert!((usage.cost - 0.004).abs() < f64::EPSILON);
        assert_eq!(app.last_usage().total_tokens, 19);
        assert!((app.last_usage().cost - 0.00275).abs() < f64::EPSILON);
    }
    #[test]
    fn auxiliary_model_cost_is_added_to_last_and_total_usage() {
        let mut app = App::default();
        app.chats[0].messages.push(Message {
            id: Uuid::new_v4(),
            role: Role::Assistant,
            body: "answer".into(),
            usage: Some(Usage {
                codex: None,
                cost: 0.01,
                ..Usage::default()
            }),
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        let id = app.chat().id;
        app.add_auxiliary_usage(
            id,
            Usage {
                codex: None,
                prompt_tokens: 4,
                completion_tokens: 2,
                total_tokens: 6,
                cost: 0.003,
            },
        );
        assert!((app.last_usage().cost - 0.013).abs() < f64::EPSILON);
        assert!((app.conversation_usage().cost - 0.013).abs() < f64::EPSILON);
    }
    #[test]
    fn response_timeline_preserves_text_tool_text_order() {
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.push_stream_text("First answer.".into());
        app.push_stream_text(" More.".into());
        app.push_stream_tool("Running search…".into());
        app.push_stream_tool("✓ Searched".into());
        app.push_stream_text(" Final answer.".into());
        app.finish_stream(Usage::default(), None, String::new());
        let message = app.chat().messages.last().unwrap();
        assert_eq!(
            message.response_parts,
            vec![
                ResponsePart::Text("First answer. More.".into()),
                ResponsePart::Tool("Running search…".into()),
                ResponsePart::Tool("✓ Searched".into()),
                ResponsePart::Text(" Final answer.".into()),
            ]
        );
        assert_eq!(message.body, "First answer. More. Final answer.");
    }
    #[test]
    fn structured_work_activity_updates_in_place_and_keeps_phase_duration() {
        let mut app = App::default();
        app.chats[0].work_mode = true;
        let mut activity = WorkToolActivity {
            id: "call-1".into(),
            name: "read_file".into(),
            label: "Read".into(),
            arguments: serde_json::json!({"path":"src/app.rs"}),
            result: None,
            detail: "src/app.rs".into(),
            status: WorkToolStatus::Running,
            elapsed_ms: 0,
        };
        app.push_work_tool(activity.clone());
        activity.status = WorkToolStatus::Success;
        activity.elapsed_ms = 250;
        app.push_work_tool(activity.clone());
        app.push_work_separator(250);
        assert_eq!(
            app.stream_parts,
            vec![ResponsePart::WorkTool(activity.clone())]
        );
        app.push_stream_text("Next message".into());
        assert_eq!(
            app.stream_parts,
            vec![
                ResponsePart::WorkTool(activity),
                ResponsePart::WorkSeparator(250),
                ResponsePart::Text("Next message".into()),
            ]
        );
    }
    #[test]
    fn consecutive_work_rounds_coalesce_until_actual_text_arrives() {
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.push_work_separator(250);
        app.push_work_separator(750);
        app.push_stream_text("\n".into());
        assert!(app.stream_parts.is_empty());
        app.push_stream_text("Done".into());
        assert_eq!(
            app.stream_parts,
            vec![
                ResponsePart::WorkSeparator(1_000),
                ResponsePart::Text("Done".into()),
            ]
        );
    }
    #[test]
    fn whitespace_between_tool_rounds_does_not_split_the_group() {
        let mut app = App::default();
        app.chats[0].work_mode = true;
        app.push_stream_text("Starting.".into());
        app.push_stream_tool("Running first…".into());
        app.push_stream_text("\n".into());
        app.push_stream_tool("✓ First".into());
        app.push_stream_tool("Running second…".into());
        assert_eq!(app.stream_parts.len(), 4);
        assert!(matches!(app.stream_parts[0], ResponsePart::Text(_)));
        assert!(
            app.stream_parts[1..]
                .iter()
                .all(|part| matches!(part, ResponsePart::Tool(_)))
        );
    }
    #[test]
    fn chat_mode_disables_work_permissions_and_discards_tool_activity() {
        let mut app = App::default();
        app.chats[0].filesystem_access = FilesystemAccess::High;
        app.chats[0].computer_access = ComputerAccess::Interact;
        assert_eq!(
            app.chat().effective_filesystem_access(),
            FilesystemAccess::None
        );
        assert_eq!(app.chat().effective_computer_access(), ComputerAccess::None);
        app.push_stream_tool("Running read_file…".into());
        assert!(app.stream_parts.is_empty());
        assert!(app.tool_activity.is_empty());

        app.chats[0].work_mode = true;
        assert_eq!(
            app.chat().effective_filesystem_access(),
            FilesystemAccess::High
        );
        assert_eq!(
            app.chat().effective_computer_access(),
            ComputerAccess::Interact
        );
        app.push_stream_tool("Running read_file…".into());
        assert_eq!(app.stream_parts.len(), 1);
    }
    #[test]
    fn research_activity_survives_chat_mode_and_background_routing_without_other_tool_noise() {
        let mut app = App::default();
        let mut activity = WorkToolActivity {
            id: "web-1".into(),
            name: "web_search".into(),
            label: "Search".into(),
            arguments: serde_json::json!({"query":"Rust"}),
            result: None,
            detail: String::new(),
            status: WorkToolStatus::Running,
            elapsed_ms: 0,
        };
        app.push_work_tool(activity.clone());
        assert_eq!(app.stream_parts.len(), 1);
        activity.status = WorkToolStatus::Success;
        app.push_work_tool(activity.clone());
        assert_eq!(app.stream_parts.len(), 1);
        activity.id = "internal-1".into();
        activity.name = "read_file".into();
        app.push_work_tool(activity.clone());
        assert_eq!(app.stream_parts.len(), 1);
        let chat = Chat::new("openrouter/test".into());
        let id = chat.id;
        app.chats.push(chat);
        app.push_work_tool_for(id, activity.clone());
        assert!(!app.chat_runtime.contains_key(&id));
        activity.name = "web_find".into();
        app.push_work_tool_for(id, activity);
        assert_eq!(app.chat_runtime[&id].stream_parts.len(), 1);
    }
    #[test]
    fn work_mode_proposal_is_persisted_without_text() {
        let mut app = App::default();
        app.push_work_mode_proposal("/tmp/reca-proposed-workspace".into());
        app.finish_stream(Usage::default(), None, String::new());
        assert_eq!(
            app.chat().messages.last().unwrap().response_parts,
            vec![ResponsePart::WorkModeProposalFor(
                "/tmp/reca-proposed-workspace".into()
            )]
        );
    }
    #[test]
    fn proposal_switch_creates_and_selects_its_workspace() {
        let path = std::env::temp_dir().join(format!("reca-work-switch-{}", Uuid::new_v4()));
        let mut app = App::default();
        app.enable_work_mode_at_path(path.to_str().unwrap());
        assert!(app.chat().work_mode);
        assert_eq!(
            app.chat().workspace_root.as_deref(),
            Some(path.canonicalize().unwrap().as_path())
        );
        std::fs::remove_dir(&path).unwrap();
    }
    #[test]
    fn applying_preset_copies_a_conversation_snapshot() {
        let mut app = App::default();
        let mut preset = Preset::blank();
        preset.name = "Rust".into();
        preset.model = "example/model".into();
        preset.system_prompt = "Be precise.".into();
        preset.computer_access = ComputerAccess::View;
        app.presets.push(preset);
        app.apply_preset_index(0);
        app.presets[0].system_prompt = "Changed later.".into();
        assert_eq!(app.chat().preset_name.as_deref(), Some("Rust"));
        assert_eq!(app.chat().model, "example/model");
        assert_eq!(app.chat().system_prompt, "Be precise.");
        assert_eq!(app.chat().computer_access, ComputerAccess::View);
    }
    #[test]
    fn new_presets_default_to_low_memory_access() {
        assert_eq!(Preset::blank().memory_access, MemoryAccess::Low);
        assert_eq!(Preset::blank().filesystem_access, FilesystemAccess::None);
        assert_eq!(Preset::blank().computer_access, ComputerAccess::None);
    }
    #[test]
    fn legacy_messages_receive_source_ids() {
        let message: Message = serde_json::from_value(serde_json::json!({
            "role":"user", "body":"old message", "tools":[], "reasoning":""
        }))
        .unwrap();
        assert!(!message.id.is_nil());
    }
    #[test]
    fn legacy_string_ideas_load_as_title_prompt_pairs() {
        let app = App::default();
        let mut stored = serde_json::to_value(app.chat()).unwrap();
        stored["idea_suggestions"] = serde_json::json!(["🔧 Continue RECA"]);
        let chat: Chat = serde_json::from_value(stored).unwrap();
        assert_eq!(chat.idea_suggestions.len(), 1);
        assert_eq!(chat.idea_suggestions[0].prompt, "🔧 Continue RECA");
        assert_ne!(
            chat.idea_suggestions[0].title,
            chat.idea_suggestions[0].prompt
        );
    }
    #[test]
    fn recall_defaults_are_safe_and_token_based() {
        let config = RecallConfig::default();
        assert_eq!(config.indexing_mode, RecallIndexingMode::Lazy);
        assert!(config.summarizer_model.is_empty());
        assert!((8_000..=15_000).contains(&config.chunk_target_tokens));
    }
    #[test]
    fn persisted_api_history_omits_inline_image_bytes() {
        let messages = vec![serde_json::json!({"role":"user","content":[
            {"type":"text","text":"look"},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}
        ]})];
        let sanitized = sanitize_api_messages(messages);
        let encoded = serde_json::to_string(&sanitized).unwrap();
        assert!(!encoded.contains("base64"));
        assert!(encoded.contains("binary payload omitted"));
    }
    #[test]
    fn editing_last_user_turn_keeps_old_turn_until_submit() {
        let mut app = App::default();
        app.input = "original".chars().collect();
        app.cursor = app.input.len();
        app.submit();
        app.pending_since = None;
        app.streaming_body = "old response".into();
        app.finish_stream(Usage::default(), None, String::new());
        app.edit_failed_message();
        assert_eq!(app.input_text(), "original");
        assert_eq!(app.chat().messages.len(), 2);
        assert_eq!(app.chat().messages[1].body, "old response");
        app.input.push('!');
        app.cursor = app.input.len();
        app.submit();
        assert_eq!(app.chat().messages.len(), 1);
        assert_eq!(app.chat().messages[0].body, "original!");
    }
    #[test]
    fn escape_cancels_edit_without_touching_conversation() {
        let mut app = App::default();
        app.input = "original".chars().collect();
        app.cursor = app.input.len();
        app.submit();
        app.pending_since = None;
        app.streaming_body = "reply".into();
        app.finish_stream(Usage::default(), None, String::new());
        app.edit_failed_message();
        app.input.push('!');
        app.cursor = app.input.len();
        app.cancel_message_edit();
        assert_eq!(app.chat().messages.len(), 2);
        assert_eq!(app.chat().messages[0].body, "original");
        assert_eq!(app.chat().messages[1].body, "reply");
        assert!(app.input.is_empty());
        assert_eq!(app.cursor, 0);
    }
    #[test]
    fn saving_preset_updates_memory_policy_for_attached_chats() {
        let mut app = App::default();
        let mut preset = Preset::blank();
        preset.name = "Memory preset".into();
        let id = preset.id;
        app.presets.push(preset.clone());
        app.apply_preset_index(0);
        app.editing_preset = Some(id);
        app.preset_draft = preset;
        app.preset_draft.memory_access = MemoryAccess::High;
        app.preset_draft.computer_access = ComputerAccess::Interact;
        app.save_preset();
        assert_eq!(app.chat().memory_access, MemoryAccess::High);
        assert_eq!(app.chat().computer_access, ComputerAccess::Interact);
    }
    #[test]
    fn default_preset_is_applied_to_new_chat() {
        let mut app = App::default();
        let mut preset = Preset::blank();
        preset.name = "Default".into();
        let id = preset.id;
        app.presets.push(preset);
        app.default_preset = Some(id);
        app.new_chat();
        assert_eq!(app.chat().preset_id, Some(id));
    }
    #[test]
    fn selected_conversation_preset_filters_and_seeds_new_chats() {
        let mut app = App::default();
        let mut preset = Preset::blank();
        preset.name = "Rust".into();
        preset.icon = "🦀".into();
        let preset_id = preset.id;
        app.presets.push(preset);
        app.conversation_preset_filter = Some(preset_id);
        app.new_chat();
        assert_eq!(app.chat().preset_id, Some(preset_id));
        assert!(
            app.filtered_chat_indices()
                .iter()
                .all(|index| app.chats[*index].preset_id == Some(preset_id))
        );
    }
    #[test]
    fn recents_group_uses_a_three_day_activity_window() {
        let mut app = App::default();
        app.chats[0].title = "Recent".into();
        app.chats[0].last_activity_at =
            Some((chrono::Utc::now() - chrono::Duration::days(2)).to_rfc3339());
        app.new_chat();
        app.chats[0].title = "Older".into();
        app.chats[0].last_activity_at =
            Some((chrono::Utc::now() - chrono::Duration::days(4)).to_rfc3339());
        assert!(app.chat_is_recent(1));
        assert!(!app.chat_is_recent(0));
        assert_eq!(app.filtered_chat_indices(), vec![1, 0]);
        app.theme_config.group_conversations_by_age = false;
        assert_eq!(app.filtered_chat_indices(), vec![0, 1]);
    }
    #[test]
    fn streaming_keeps_explicit_scroll_anchor_until_jump_to_bottom() {
        let mut app = App::default();
        app.pending_since = Some(Instant::now());
        app.record_conversation_viewport(100, 20);
        app.scroll_conversation_up(12);
        let anchor = app.active_runtime().unwrap().scroll_anchor;
        app.push_stream_text_for(app.active_chat_id(), "new streamed output\n".into());
        assert_eq!(app.active_runtime().unwrap().scroll_anchor, anchor);
        assert!(app.active_runtime().unwrap().unseen_output);
        app.jump_to_bottom();
        let runtime = app.active_runtime().unwrap();
        assert!(runtime.follow_output);
        assert!(runtime.scroll_anchor.is_none());
        assert!(!runtime.unseen_output);
    }
    #[test]
    fn switching_chats_preserves_runtime_and_routes_background_output() {
        let mut app = App::default();
        let first = app.active_chat_id();
        app.pending_since = Some(Instant::now());
        app.streaming_body = "first".into();
        app.record_conversation_viewport(80, 20);
        app.scroll_conversation_up(5);
        app.sync_active_runtime();
        app.new_chat();
        let second = app.active_chat_id();
        assert_ne!(first, second);
        assert!(!app.is_thinking());
        app.push_stream_text_for(first, " background".into());
        assert_eq!(app.streaming_body, "");
        assert_eq!(
            app.runtime(first).unwrap().streaming_body,
            "first background"
        );
        app.overlay_selection = 1;
        app.open_selected_chat();
        assert_eq!(app.active_chat_id(), first);
        assert!(app.is_thinking());
        assert_eq!(app.streaming_body, "first background");
        assert!(app.scroll > 0);
    }
    #[test]
    fn idea_suggestions_are_cached_on_their_empty_chat() {
        let mut app = App::default();
        let first = app.active_chat_id();
        app.chats[0].idea_suggestions = vec![IdeaSuggestion {
            title: "🔧 Continue RECA".into(),
            prompt: "Continue improving the RECA interface.".into(),
        }];
        app.chats[0].ideas_generated = true;
        app.new_chat();
        app.overlay_selection = 1;
        app.open_selected_chat();
        assert_eq!(app.active_chat_id(), first);
        assert_eq!(app.chat().idea_suggestions[0].title, "🔧 Continue RECA");
        assert_eq!(
            app.chat().idea_suggestions[0].prompt,
            "Continue improving the RECA interface."
        );
        assert!(app.chat().ideas_generated);
    }
}
