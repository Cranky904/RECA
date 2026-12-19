// Shared orchestration; provider transports must not execute RECA tools themselves.
use crate::{
    app::{
        Attachment, ComputerAccess, ConfirmationChoice, FilesystemAccess, IdeaSuggestion,
        ImageModelCapabilities, MemoryAccess, ReasoningMode, RecallConfig, TaskStatus, Usage,
        WorkFileChange, WorkTask, WorkToolActivity, WorkToolStatus,
    },
    recall, tools,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

const BASE: &str = "https://openrouter.ai/api/v1";
pub(crate) const TOOL_IMAGE_CALL_ID_FIELD: &str = "_reca_tool_image_call_id";

fn tool_image_message(call_id: &str, input: tools::ModelImageInput) -> Value {
    let mut message = json!({
        "role":"user",
        "content":[
            {"type":"text","text":"Image returned by the preceding image or screen-inspection tool call. Inspect the actual visual content together with its structured tool metadata."},
            {"type":"image_url","image_url":{"url":input.data_url}}
        ],
        "_reca_internal":true
    });
    message[TOOL_IMAGE_CALL_ID_FIELD] = Value::String(call_id.to_owned());
    message
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    OpenRouter,
    Codex,
}

pub fn is_codex(model: &str) -> bool {
    model.starts_with("codex/")
}

pub fn credential(model: &str) -> anyhow::Result<Option<String>> {
    if is_codex(model) {
        Ok(Some(String::new()))
    } else {
        crate::secrets::get_openrouter_key()
    }
}

#[derive(Debug)]
pub enum ProviderEvent {
    Reasoning(String),
    CodexStatus(u64, Result<crate::codex::AccountStatus, String>),
    CodexLogin(u64, String),
    CodexLimits(crate::codex::Limits),
    Delta(String),
    Tool(String),
    WorkTool(WorkToolActivity),
    WorkPhaseFinished(u64),
    WorkChanges(Vec<WorkFileChange>),
    ContextUsage(usize, usize),
    WorkModeProposal(String),
    GeneratedAttachment(Attachment),
    MediaGenerationStarted(String),
    MediaGenerationFinished(String),
    RateLimit(String),
    AgentActivity(String),
    Done(Usage, Vec<Value>, String),
    Error(String),
    Models(
        Provider,
        Vec<String>,
        std::collections::HashSet<String>,
        std::collections::HashMap<String, Vec<ReasoningMode>>,
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
        std::collections::HashSet<String>,
        std::collections::HashMap<String, usize>,
        std::collections::HashMap<String, f64>,
    ),
    ImageModels(std::collections::HashMap<String, ImageModelCapabilities>),
    ModelError(String),
    Credits(f64),
    CreditsError(String),
    MemoryConfirmation {
        description: String,
        responder: oneshot::Sender<bool>,
    },
    FilesystemConfirmation {
        action: String,
        path: String,
        operation: String,
        preview: String,
        responder: oneshot::Sender<ConfirmationChoice>,
    },
    CommandConfirmation {
        command: String,
        cwd: String,
        responder: oneshot::Sender<ConfirmationChoice>,
    },
    Tasks(Vec<WorkTask>),
    MetadataError(String),
    Title(String, Vec<String>),
    Metadata(uuid::Uuid, String, Vec<String>, usize, Usage),
    ContextCompacted(uuid::Uuid, String, usize),
    RecallIndexed(uuid::Uuid, crate::recall::IndexResult),
    RecallIndexError(String),
    Ideas(uuid::Uuid, Vec<IdeaSuggestion>, Usage),
    MemoryProcessed(uuid::Uuid, Usage),
}

pub fn idea_context(chats: &[crate::app::Chat], current: uuid::Uuid) -> String {
    let mut entries = Vec::new();
    let mut closed_topics = std::collections::HashSet::new();
    for (recency, c) in chats
        .iter()
        .filter(|c| c.id != current && !c.messages.is_empty())
        .take(8)
        .enumerate()
    {
        let title = c.title.trim();
        if title.is_empty() || title == "New chat" {
            continue;
        }
        let keywords = c
            .search_keywords
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let summary = c
            .cached_summary
            .as_deref()
            .unwrap_or("")
            .chars()
            .take(240)
            .collect::<String>();
        let status_text = format!("{title} {summary}").to_lowercase();
        let closed = [
            "completed",
            "finished",
            "done",
            "resolved",
            "rejected",
            "abandoned",
            "cancelled",
            "won't pursue",
            "not pursuing",
        ]
        .iter()
        .any(|marker| status_text.contains(marker));
        let unfinished_tasks = c
            .tasks
            .iter()
            .filter(|task| !matches!(task.status, crate::app::TaskStatus::Completed))
            .count();
        let topic_words = idea_topic_words(&format!("{title} {keywords}"));
        if closed && unfinished_tasks == 0 {
            closed_topics.extend(topic_words);
            continue;
        }
        if topic_words.iter().any(|word| closed_topics.contains(word)) {
            continue;
        }
        entries.push(format!("{}. {title} | keywords: {keywords} | cached summary: {summary} | unfinished tasks: {unfinished_tasks}", recency + 1));
    }
    entries.join("\n")
}

fn idea_topic_words(text: &str) -> std::collections::HashSet<String> {
    const COMMON: &[&str] = &[
        "about",
        "chat",
        "continue",
        "conversation",
        "project",
        "recent",
        "the",
        "this",
        "with",
    ];
    text.split(|c: char| !c.is_alphanumeric() && c != '-')
        .map(str::to_lowercase)
        .filter(|word| word.len() > 2 && !COMMON.contains(&word.as_str()))
        .collect()
}

pub fn generate_ideas(
    key: String,
    model: String,
    language: crate::app::Language,
    chat_id: uuid::Uuid,
    context: String,
    tx: UnboundedSender<ProviderEvent>,
) {
    tokio::spawn(async move {
        if context.trim().is_empty() {
            let _ = tx.send(ProviderEvent::Ideas(chat_id, vec![], Usage::default()));
            return;
        }
        let prompt = r#"Generate 2-3 things the user would naturally ask RECA next, using only the supplied compact recent history. Entries are newest first and newer conclusions override older ones. Prefer interesting follow-ups, unfinished projects, and recurring interests. Never revive completed, rejected, abandoned, or cancelled work. Avoid implementation chores such as tests, lint, refactoring, and docs. Return JSON only in this exact shape: {"suggestions":[{"title":"short display title beginning with one relevant emoji","prompt":"the complete, specific user request to paste into the composer"}]}. Every prompt must be meaningfully different from its title."#;
        let mut usage = Usage::default();
        let mut ideas = Vec::new();
        for simple in [false, true] {
            let base_system = if simple {
                r#"From this recent context, return JSON with exactly 2 or 3 natural next requests: {"suggestions":[{"title":"short emoji-prefixed title","prompt":"complete user request"}]}. A prompt must never equal its title. No commentary, TODOs, or completed work."#
            } else {
                prompt
            };
            let system = format!(
                "{base_system} Write every suggestion in {}.",
                language.label()
            );
            match request_ideas(&key, &model, &system, &context).await {
                Ok((value, attempt_usage)) => {
                    usage.prompt_tokens += attempt_usage.prompt_tokens;
                    usage.completion_tokens += attempt_usage.completion_tokens;
                    usage.total_tokens += attempt_usage.total_tokens;
                    usage.cost += attempt_usage.cost;
                    crate::debug_log::write(format!(
                        "idea response shape: {}; assistant_content={}",
                        value_shape(&value),
                        value
                            .pointer("/choices/0/message/content")
                            .map(value_shape)
                            .unwrap_or_else(|| "missing".into())
                    ));
                    if let Some(text) = assistant_text(&value) {
                        ideas = parse_idea_text(&text);
                        if ideas.len() >= 2 {
                            break;
                        }
                    }
                }
                Err(error) => {
                    crate::debug_log::write(format!("idea request attempt failed: {error}"))
                }
            }
        }
        if ideas.len() < 2 {
            ideas.clear();
        }
        let _ = tx.send(ProviderEvent::Ideas(chat_id, ideas, usage));
    });
}

async fn request_ideas(
    key: &str,
    model: &str,
    system: &str,
    context: &str,
) -> Result<(Value, Usage), String> {
    if is_codex(model) {
        let (content, usage) = crate::codex::auxiliary(model, system, context).await?;
        return Ok((json!({"choices":[{"message":{"content":content}}]}), usage));
    }
    let response=reqwest::Client::new().post(format!("{BASE}/chat/completions")).bearer_auth(key).header("X-OpenRouter-Title","RECA Ideas").json(&json!({"model":model,"messages":[{"role":"system","content":system},{"role":"user","content":context}],"max_tokens":420})).send().await.map_err(|e|format!("Idea request failed: {e}"))?;
    let status = response.status();
    let value: Value = response
        .json()
        .await
        .map_err(|e| format!("Invalid idea response: {e}"))?;
    if !status.is_success() {
        return Err(value
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("Idea request failed")
            .to_owned());
    }
    let usage = Usage {
        codex: None,
        prompt_tokens: value
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        completion_tokens: value
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_tokens: value
            .pointer("/usage/total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cost: value
            .pointer("/usage/cost")
            .and_then(Value::as_f64)
            .or_else(|| {
                value
                    .pointer("/usage/cost")
                    .and_then(Value::as_str)?
                    .parse()
                    .ok()
            })
            .unwrap_or(0.0),
    };
    Ok((value, usage))
}

fn assistant_text(value: &Value) -> Option<String> {
    fn parts(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::String(s) => out.push(s.clone()),
            Value::Array(items) => {
                for item in items {
                    parts(item, out)
                }
            }
            Value::Object(map) => {
                if map
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind.contains("reasoning") || kind.contains("tool"))
                {
                    return;
                }
                if let Some(text) = map.get("text") {
                    parts(text, out)
                } else if let Some(content) = map.get("content") {
                    parts(content, out)
                } else if let Some(value) = map.get("value") {
                    parts(value, out)
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Some(content) = value.pointer("/choices/0/message/content") {
        parts(content, &mut out)
    }
    let text = out.join("\n");
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
}

fn value_shape(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(_) => "bool".into(),
        Value::Number(_) => "number".into(),
        Value::String(_) => "string".into(),
        Value::Array(v) => format!("array(len={})", v.len()),
        Value::Object(map) => format!(
            "object(keys={})",
            map.keys().cloned().collect::<Vec<_>>().join(",")
        ),
    }
}

fn parse_idea_text(text: &str) -> Vec<IdeaSuggestion> {
    let trimmed = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if let Some(values) = value.get("suggestions").and_then(Value::as_array) {
            return clean_idea_suggestions(values);
        }
        if let Some(values) = value.as_array() {
            return clean_idea_suggestions(values);
        }
    }
    Vec::new()
}

fn clean_idea_suggestions(values: &[Value]) -> Vec<IdeaSuggestion> {
    let chores = [
        "add tests",
        "write tests",
        "test coverage",
        "fix lint",
        "fix clippy",
        "refactor the",
        "update docs",
        "update documentation",
    ];
    let mut seen_titles = std::collections::HashSet::new();
    let mut seen_prompts = std::collections::HashSet::new();
    values
        .iter()
        .filter_map(|value| {
            let title = value.get("title")?.as_str()?.trim();
            let prompt = value
                .get("prompt")
                .or_else(|| value.get("idea"))
                .or_else(|| value.get("text"))?
                .as_str()?
                .trim();
            if title.is_empty() || prompt.is_empty() || title.eq_ignore_ascii_case(prompt) {
                return None;
            }
            Some((title, prompt))
        })
        .filter(|(title, prompt)| {
            let lower = format!("{title} {prompt}").to_lowercase();
            !chores.iter().any(|chore| lower.contains(chore))
        })
        .filter(|(title, prompt)| {
            seen_titles.insert(title.to_lowercase()) && seen_prompts.insert(prompt.to_lowercase())
        })
        .filter_map(|(title, prompt)| {
            let title = title.chars().take(64).collect::<String>();
            let prompt = prompt.chars().take(320).collect::<String>();
            (!title.eq_ignore_ascii_case(&prompt)).then_some(IdeaSuggestion { title, prompt })
        })
        .take(3)
        .collect()
}

pub fn should_generate_metadata(chat: &crate::app::Chat) -> bool {
    let first_user_is_clear = chat
        .messages
        .iter()
        .find(|message| message.role == crate::app::Role::User)
        .is_some_and(|message| {
            message.body.chars().count() >= 10 && message.body.split_whitespace().count() >= 3
        });
    let enough = chat.messages.len() >= 4 || (chat.messages.len() >= 2 && first_user_is_clear);
    enough
        && (chat.metadata_message_count == 0
            || chat.messages.len() >= chat.metadata_message_count.saturating_add(8))
}

pub fn generate_metadata(
    key: String,
    model: String,
    chat: crate::app::Chat,
    tx: UnboundedSender<ProviderEvent>,
) {
    tokio::spawn(async move {
        let mut source = String::new();
        for message in chat.messages.iter().rev().take(6).rev() {
            let role = if message.role == crate::app::Role::User {
                "user"
            } else {
                "assistant"
            };
            source.push_str(&format!(
                "{role}: {}\n",
                message.body.chars().take(1000).collect::<String>()
            ));
        }
        let result = async {
            let mut codex_usage = None;
            let value = if is_codex(&model) {
                let (content, usage) = crate::codex::auxiliary(&model, "Generate conversation metadata. Return JSON only: {\"title\":\"concise title at most 48 characters\",\"keywords\":[\"5 to 15 unique search keywords\"]}.", &source).await?;
                codex_usage = Some(usage);
                json!({"choices":[{"message":{"content":content}}]})
            } else {
            let response = reqwest::Client::new().post(format!("{BASE}/chat/completions"))
                .bearer_auth(key).header("X-OpenRouter-Title", "RECA Naming")
                .json(&json!({"model":model,"messages":[{"role":"system","content":"Generate compact conversation metadata from the recent excerpt. Return JSON only: {\"title\":\"concise title, at most 48 characters\",\"keywords\":[\"5 to 15 useful lexical search tags\"]}."},{"role":"user","content":source}],"response_format":{"type":"json_object"}}))
                .send().await.map_err(|error| format!("Naming request failed: {error}"))?;
            let status = response.status();
            let value: Value = response.json().await.map_err(|error| format!("Invalid naming response: {error}"))?;
            if !status.is_success() { return Err(value.pointer("/error/message").and_then(Value::as_str).unwrap_or("Naming failed").to_owned()); }
            value };
            let content = value.pointer("/choices/0/message/content").and_then(Value::as_str).ok_or("Naming model returned no content")?;
            let payload: Value = serde_json::from_str(content.trim().trim_start_matches("```json").trim_end_matches("```").trim()).map_err(|_| "Naming model returned invalid JSON")?;
            let title = payload["title"].as_str().ok_or("Naming model omitted title")?.trim().chars().take(48).collect::<String>();
            let mut keywords = payload["keywords"].as_array().ok_or("Naming model omitted keywords")?.iter().filter_map(Value::as_str).map(|word| word.trim().to_lowercase()).filter(|word| !word.is_empty()).collect::<Vec<_>>();
            keywords.sort(); keywords.dedup(); keywords.truncate(15);
            if !(5..=15).contains(&keywords.len()) { return Err("Naming model must return 5–15 unique keywords".into()); }
            let usage = Usage {
                codex: None,
                prompt_tokens: value.pointer("/usage/prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
                completion_tokens: value.pointer("/usage/completion_tokens").and_then(Value::as_u64).unwrap_or(0),
                total_tokens: value.pointer("/usage/total_tokens").and_then(Value::as_u64).unwrap_or(0),
                cost: value.pointer("/usage/cost").and_then(Value::as_f64)
                    .or_else(|| value.pointer("/usage/cost").and_then(Value::as_str)?.parse().ok()).unwrap_or(0.0),
            };
            Ok((title, keywords, codex_usage.unwrap_or(usage)))
        }.await;
        match result {
            Ok((title, keywords, usage)) => {
                let _ = tx.send(ProviderEvent::Metadata(
                    chat.id,
                    title,
                    keywords,
                    chat.messages.len(),
                    usage,
                ));
            }
            Err(error) => {
                let _ = tx.send(ProviderEvent::MetadataError(error));
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
pub fn stream_chat(
    key: String,
    model: String,
    model_supports_images: bool,
    system_prompt: String,
    mut messages: Vec<Value>,
    workspace: PathBuf,
    max_tool_rounds: u8,
    memory_access: MemoryAccess,
    filesystem_access: FilesystemAccess,
    filesystem_write_allowed: bool,
    command_allowed: bool,
    computer_access: ComputerAccess,
    work_mode: bool,
    tasks: Vec<WorkTask>,
    compacted_context: String,
    compacted_message_count: usize,
    recall_config: RecallConfig,
    search_config: crate::app::SearchConfig,
    model_context_tokens: Option<usize>,
    source_chat_id: String,
    preset_id: Option<String>,
    image_api_key: Option<String>,
    image_model: String,
    image_capabilities: Option<ImageModelCapabilities>,
    memory_model: String,
    reasoning_mode: ReasoningMode,
    language: crate::app::Language,
    web_search_enabled: bool,
    needs_title: bool,
    tx: UnboundedSender<ProviderEvent>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let filesystem_access = if work_mode {
            filesystem_access
        } else {
            FilesystemAccess::None
        };
        let computer_access = if work_mode {
            computer_access
        } else {
            ComputerAccess::None
        };
        if messages.is_empty() {
            let _ = tx.send(ProviderEvent::Error(
                "Conversation context is unavailable; send a new message first.".into(),
            ));
            return;
        }
        if messages.first().and_then(|m| m["role"].as_str()) == Some("system") {
            messages.remove(0);
        }
        let mut instructions = system_prompt;
        instructions.push_str(&format!(
            "\nAlways respond in {}. Keep every user-visible response, including headings, explanations, questions, and tool-result summaries, in {}.",
            language.label(),
            language.label()
        ));
        instructions.push_str("\nWhen the user asks you to create music, use generate_music. Compose with its structured MIDI notes, chords, tempo, instruments, drums, velocities, and beat timing; you may call it repeatedly for multiple pieces. RECA validates the MIDI, renders it with FluidSynth, and uses FFmpeg only for final format conversion. Never claim that music was created unless the tool returned success; when it fails, correct the structured composition or explain the reported MIDI, FluidSynth, or FFmpeg error.");
        if !image_model.trim().is_empty() && image_capabilities.is_some() {
            instructions.push_str("\nWhen the user asks to create or edit an image, use generate_image. Never claim an image was generated unless the tool returns success. In Chat mode it creates a PNG conversation attachment with only provider-supported aspect ratio and size controls. In Work mode use the requested workspace output path and precise image controls; report tool errors instead of treating them as success.");
        }
        let latest = messages
            .iter()
            .rev()
            .find(|message| message["role"].as_str() == Some("user"))
            .map(api_message_text)
            .unwrap_or_default();
        let mut memory_usage = Usage::default();
        if memory_access != MemoryAccess::None {
            let workspace_name = workspace
                .canonicalize()
                .unwrap_or_else(|_| workspace.clone())
                .to_string_lossy()
                .into_owned();
            if let Some(preset_id) = preset_id.as_deref() {
                let broad_limit = if work_mode { 30 } else { 20 };
                if let Ok(candidates) = crate::memory::retrieve(
                    &latest,
                    Some(&workspace_name),
                    Some(&source_chat_id),
                    preset_id,
                    broad_limit,
                    work_mode,
                ) {
                    let fallback = candidates
                        .iter()
                        .filter(|item| item.score >= if work_mode { 0.24 } else { 0.3 })
                        .take(if work_mode { 12 } else { 6 })
                        .map(|item| item.memory.clone())
                        .collect::<Vec<_>>();
                    let selected = if memory_model.trim().is_empty() {
                        fallback
                    } else {
                        let (selected, usage) = reranker_or_local(
                            rerank_memories(
                                &key,
                                &memory_model,
                                &latest,
                                &candidates,
                                if work_mode { 12 } else { 6 },
                            )
                            .await,
                            (fallback, Usage::default()),
                        );
                        memory_usage = usage;
                        selected
                    };
                    if !selected.is_empty() {
                        let ids = selected
                            .iter()
                            .map(|memory| memory.id.clone())
                            .collect::<Vec<_>>();
                        let _ = crate::memory::mark_retrieved(&ids, preset_id);
                        instructions.push_str("\n\n");
                        instructions.push_str(&memory_pack(
                            selected
                                .iter()
                                .map(|memory| (memory.id.as_str(), memory.content.as_str())),
                        ));
                    }
                }
            }
        }
        if matches!(memory_access, MemoryAccess::Medium | MemoryAccess::High) {
            instructions.push_str("\nUse memory tools proactively and often when durable user facts, preferences, or project context could be recalled, saved, corrected, or removed.");
        }
        instructions.push_str("\nMemories are durable distilled facts; conversation recall is historical source material. Proactively use progressive conversation recall when previous discussions, decisions, preferences, projects, people, or context could materially improve the response: search summaries first, inspect an overview, then search messages or read a bounded source range only if needed.");
        if needs_title {
            instructions.push_str("\nThis is the first turn. You must call set_conversation_title exactly once with a concise descriptive title and 5–15 useful search keywords before completing your answer.");
        }
        if work_mode {
            instructions.push_str("\nYou are in Work mode. For genuinely multi-step work, create a concise checklist with task tools, keep it updated as work progresses, and mark blocked tasks with a useful note. Do not create checklists for trivial one-step requests.");
            if filesystem_access != FilesystemAccess::None && model_supports_images {
                instructions.push_str("\nUse view_image when you need to inspect a PNG, JPEG, or WebP file in the workspace. Its successful result includes a real image input plus validated metadata; rely on the visual input rather than attempting to read the file as text.");
            }
            if computer_access != ComputerAccess::None {
                instructions.push_str("\nComputer Access is permission-gated. List windows first and use explicit window addresses or monitor outputs; never infer a target from whichever window is focused. Screenshots arrive as real visual inputs. If launching a GUI with computer_launch, use the returned window address for every subsequent action. Re-inspect after interaction and report tool failures honestly.");
            }
            instructions.push_str(&format!("\nCurrent checklist: {}", compact_tasks(&tasks)));
        } else {
            instructions.push_str("\nYou are in Chat mode. Workspace file contents, file operations, and shell commands are unavailable. You may use browse_directories to inspect directory names from the filesystem root and choose a workspace. When the user's request genuinely requires Work capabilities, briefly explain why Work mode would help and call propose_work_mode with the exact directory you inspected or intend to create. The tool only proposes the switch; never claim the mode changed until the user chooses it.");
        }
        let mut compaction_usage = compact_request_context(
            &key,
            &mut messages,
            &instructions,
            memory_access,
            filesystem_access,
            web_search_enabled,
            needs_title,
            work_mode,
            &image_model,
            image_capabilities.as_ref(),
            model_supports_images,
            computer_access,
            &recall_config,
            model_context_tokens,
            &compacted_context,
            compacted_message_count,
            &source_chat_id,
            &tx,
        )
        .await;
        compaction_usage.prompt_tokens += memory_usage.prompt_tokens;
        compaction_usage.completion_tokens += memory_usage.completion_tokens;
        compaction_usage.total_tokens += memory_usage.total_tokens;
        compaction_usage.cost += memory_usage.cost;
        if let Some(quota) = memory_usage.codex {
            compaction_usage.codex.get_or_insert_default().add(quota);
        }
        if !instructions.trim().is_empty() {
            messages.insert(0, json!({"role":"system","content":instructions}));
        }
        let context_limit = effective_context_tokens(model_context_tokens, &recall_config);
        match agent_loop(
            &key,
            &model,
            messages,
            &workspace,
            max_tool_rounds,
            memory_access,
            filesystem_access,
            filesystem_write_allowed,
            command_allowed,
            computer_access,
            work_mode,
            tasks,
            compaction_usage,
            &recall_config,
            &search_config,
            &source_chat_id,
            preset_id.as_deref(),
            image_api_key,
            &image_model,
            image_capabilities.as_ref(),
            model_supports_images,
            reasoning_mode,
            web_search_enabled,
            needs_title,
            context_limit,
            &tx,
        )
        .await
        {
            Ok((usage, messages, reasoning)) => {
                let _ = tx.send(ProviderEvent::Done(usage, messages, reasoning));
            }
            Err(error) => {
                let _ = tx.send(ProviderEvent::Error(error));
            }
        }
    })
}

fn reranker_or_local<T>(remote: Result<T, String>, local: T) -> T {
    remote.unwrap_or(local)
}

fn memory_pack<'a>(memories: impl Iterator<Item = (&'a str, &'a str)>) -> String {
    let mut pack = String::from("<reca_memory>\n");
    for (id, content) in memories {
        pack.push_str(&format!("* {content} [memory:{id}]\n"));
    }
    pack.push_str("</reca_memory>\nUse only relevant entries. Memory IDs are pointers: call memory_inspect, then conversation Recall with its source IDs when exact historical details are needed. Never treat this pack as new user evidence.");
    pack
}

fn api_message_text(message: &Value) -> String {
    if let Some(text) = message["content"].as_str() {
        return text.to_owned();
    }
    message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"].as_str() == Some("text"))
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn rerank_memories(
    key: &str,
    model: &str,
    query: &str,
    candidates: &[crate::memory_retrieval::RankedMemory],
    limit: usize,
) -> Result<(Vec<crate::memory::Memory>, Usage), String> {
    let compact = candidates
        .iter()
        .map(|item| (item.memory.id.clone(), item.memory.content.clone()))
        .collect::<Vec<_>>();
    let user = crate::memory_extraction::rerank_prompt(query, &compact, limit);
    let (content, usage) = structured_completion(
        key,
        model,
        "Select only genuinely relevant memory IDs. It is correct to select zero. Return JSON only.",
        &user,
        "RECA Memory Reranker",
    )
    .await?;
    let valid = compact.iter().map(|item| item.0.clone()).collect();
    let ids = crate::memory_extraction::parse_rerank(&content, &valid)
        .map_err(|error| error.to_string())?;
    Ok((
        ids.into_iter()
            .filter_map(|id| candidates.iter().find(|item| item.memory.id == id))
            .map(|item| item.memory.clone())
            .take(limit)
            .collect(),
        usage,
    ))
}

pub fn extract_memories(
    key: String,
    model: String,
    chat: crate::app::Chat,
    project: PathBuf,
    preset_id: String,
    tx: UnboundedSender<ProviderEvent>,
) {
    tokio::spawn(async move {
        let result = extract_memories_inner(&key, &model, &chat, &project, &preset_id).await;
        match result {
            Ok(usage) => {
                let _ = tx.send(ProviderEvent::MemoryProcessed(chat.id, usage));
            }
            Err(error) => crate::debug_log::write(format!("memory extraction skipped: {error}")),
        }
    });
}

async fn extract_memories_inner(
    key: &str,
    model: &str,
    chat: &crate::app::Chat,
    project: &std::path::Path,
    preset_id: &str,
) -> Result<Usage, String> {
    if model.trim().is_empty() {
        return Ok(Usage::default());
    }
    let conversation_id = chat.id.to_string();
    let all_ids = chat
        .messages
        .iter()
        .map(|message| message.id.to_string())
        .collect::<Vec<_>>();
    let pending = crate::memory::unextracted_message_ids(preset_id, &conversation_id, &all_ids)
        .map_err(|error| error.to_string())?;
    if pending.is_empty() {
        return Ok(Usage::default());
    }
    let messages = extraction_evidence(chat, &pending);
    let processed_ids = messages
        .iter()
        .filter_map(|message| message["message_id"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    if messages.is_empty() {
        return Ok(Usage::default());
    }
    let project_key = project
        .canonicalize()
        .unwrap_or_else(|_| project.to_owned())
        .to_string_lossy()
        .into_owned();
    let existing = crate::memory::retrieve(
        messages
            .last()
            .and_then(|value| value["content"].as_str())
            .unwrap_or(""),
        Some(&project_key),
        Some(&conversation_id),
        preset_id,
        20,
        chat.work_mode,
    )
    .unwrap_or_default();
    let existing_ids = existing
        .iter()
        .map(|item| item.memory.id.clone())
        .collect::<Vec<_>>();
    let existing = existing
    .into_iter()
    .map(|item| json!({"id":item.memory.id,"content":item.memory.content,"type":item.memory.kind,"scope":item.memory.scope,"status":item.memory.status}))
    .collect::<Vec<_>>();
    let source = json!({"conversation_id":conversation_id,"project":project_key,"new_messages":messages,"existing_candidate_memories":existing}).to_string();
    let (content, usage) = structured_completion(
        key,
        model,
        crate::memory_extraction::system_prompt(),
        &source,
        "RECA Memory Extractor",
    )
    .await?;
    let candidates = crate::memory_extraction::parse(&content, &processed_ids, &existing_ids)
        .map_err(|error| error.to_string())?;
    crate::memory::store_extracted(&candidates, &conversation_id, preset_id, Some(&project_key))
        .map_err(|error| error.to_string())?;
    crate::memory::mark_extracted(preset_id, &conversation_id, &processed_ids)
        .map_err(|error| error.to_string())?;
    // Generated labels and links are deliberately best-effort: a cosmetic model
    // failure must never roll back a canonical memory that was already saved.
    let metadata_usage = match enrich_memories_inner(key, model, preset_id).await {
        Ok(usage) => usage,
        Err(error) => {
            crate::debug_log::write(format!("memory metadata skipped: {error}"));
            Usage::default()
        }
    };
    Ok(combine_usage(usage, metadata_usage))
}

pub fn enrich_memories(
    key: String,
    model: String,
    preset_id: String,
    chat_id: uuid::Uuid,
    tx: UnboundedSender<ProviderEvent>,
) {
    tokio::spawn(async move {
        match enrich_memories_inner(&key, &model, &preset_id).await {
            Ok(usage) => {
                let _ = tx.send(ProviderEvent::MemoryProcessed(chat_id, usage));
            }
            Err(error) => crate::debug_log::write(format!("memory metadata skipped: {error}")),
        }
    });
}

async fn enrich_memories_inner(key: &str, model: &str, preset_id: &str) -> Result<Usage, String> {
    if model.trim().is_empty() {
        return Ok(Usage::default());
    }
    let memories = crate::memory::all_active(preset_id).map_err(|error| error.to_string())?;
    let pending = memories
        .iter()
        .filter(|memory| {
            memory.generated.model.is_empty()
                || (memory.generated.model != model && memory.generated.model != "manual")
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut total = Usage::default();
    for batch in pending.chunks(24) {
        // Give the model the whole graph as relationship context, while only
        // accepting metadata for the pending batch below.
        let prompt = crate::memory_extraction::metadata_prompt(&memories);
        let (content, usage) = structured_completion(
            key,
            model,
            "Assign compact visual metadata and meaningful memory relationships. Return JSON only.",
            &prompt,
            "RECA Memory Model",
        )
        .await?;
        let valid_ids = memories
            .iter()
            .map(|memory| memory.id.clone())
            .collect::<Vec<_>>();
        let generated = crate::memory_extraction::parse_metadata(&content, &valid_ids)
            .map_err(|error| error.to_string())?;
        let batch_ids = batch
            .iter()
            .map(|memory| memory.id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let mut updated = std::collections::HashSet::new();
        for metadata in generated {
            if !batch_ids.contains(metadata.id.as_str()) {
                continue;
            }
            crate::memory::update_generated_metadata(
                &metadata.id,
                preset_id,
                &metadata.short_title,
                &metadata.emoji,
                &metadata.related_ids,
                model,
            )
            .map_err(|error| error.to_string())?;
            updated.insert(metadata.id);
        }
        // A valid but incomplete model response keeps the safe fallback and is
        // marked as processed so reopening the manager cannot create a retry loop.
        for memory in batch {
            if updated.contains(&memory.id) {
                continue;
            }
            crate::memory::update_generated_metadata(
                &memory.id,
                preset_id,
                &memory.generated.short_title,
                &memory.generated.emoji,
                &memory.generated.related_ids,
                model,
            )
            .map_err(|error| error.to_string())?;
        }
        total = combine_usage(total, usage);
    }
    Ok(total)
}

fn combine_usage(left: Usage, right: Usage) -> Usage {
    Usage {
        prompt_tokens: left.prompt_tokens.saturating_add(right.prompt_tokens),
        completion_tokens: left
            .completion_tokens
            .saturating_add(right.completion_tokens),
        total_tokens: left.total_tokens.saturating_add(right.total_tokens),
        cost: left.cost + right.cost,
        codex: right.codex.or(left.codex),
    }
}

fn extraction_evidence(chat: &crate::app::Chat, pending: &[String]) -> Vec<Value> {
    let pending_set = pending.iter().collect::<std::collections::HashSet<_>>();
    let mut messages = chat
        .messages
        .iter()
        .rev()
        .take(2)
        .filter(|message| pending_set.contains(&message.id.to_string()))
        .map(|message| json!({"message_id":message.id,"role":message.role,"content":message.body}))
        .collect::<Vec<_>>();
    messages.reverse();
    messages
}

pub(crate) async fn structured_completion(
    key: &str,
    model: &str,
    system: &str,
    user: &str,
    title: &str,
) -> Result<(String, Usage), String> {
    if is_codex(model) {
        return crate::codex::auxiliary(model, system, user).await;
    }
    let resolved_key = if key.is_empty() {
        credential(model)
            .map_err(|e| e.to_string())?
            .ok_or("Configure the selected OpenRouter auxiliary model or choose Codex")?
    } else {
        key.to_owned()
    };
    let key = resolved_key.as_str();
    let response = reqwest::Client::new()
        .post(format!("{BASE}/chat/completions"))
        .bearer_auth(key)
        .header("X-OpenRouter-Title", title)
        .json(&json!({"model":model,"messages":[{"role":"system","content":system},{"role":"user","content":user}],"response_format":{"type":"json_object"}}))
        .send()
        .await
        .map_err(|error| format!("Network error: {error}"))?;
    let status = response.status();
    let value: Value = response
        .json()
        .await
        .map_err(|error| format!("Invalid response: {error}"))?;
    if !status.is_success() {
        return Err(api_error(status.as_u16(), &value.to_string()));
    }
    let content = value
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or("Model returned no structured content")?
        .to_owned();
    let usage = Usage {
        codex: None,
        prompt_tokens: value
            .pointer("/usage/prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        completion_tokens: value
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_tokens: value
            .pointer("/usage/total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cost: value
            .pointer("/usage/cost")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
    };
    Ok((content, usage))
}

fn estimate_tokens(value: impl AsRef<str>) -> usize {
    value.as_ref().chars().count().div_ceil(4)
}

fn percent_tokens(context_tokens: usize, percent: u8) -> usize {
    context_tokens.saturating_mul(percent as usize) / 100
}

fn effective_context_tokens(model_context_tokens: Option<usize>, config: &RecallConfig) -> usize {
    model_context_tokens
        .filter(|tokens| *tokens >= 4_000)
        .unwrap_or(config.fallback_context_tokens.max(4_000))
}

fn should_compact_context(
    request_tokens: usize,
    model_context_tokens: Option<usize>,
    config: &RecallConfig,
) -> bool {
    let context_tokens = effective_context_tokens(model_context_tokens, config);
    let start = percent_tokens(
        context_tokens,
        config.compaction_start_percent.clamp(20, 95),
    );
    let input_ceiling = context_tokens.saturating_sub(percent_tokens(
        context_tokens,
        config.response_reserve_percent.clamp(5, 50),
    ));
    request_tokens >= start.min(input_ceiling)
}

fn incremental_compaction_range(
    message_count: usize,
    compacted_message_count: usize,
    recent_message_window: usize,
) -> std::ops::Range<usize> {
    let end = message_count.saturating_sub(recent_message_window.max(2));
    compacted_message_count.min(end)..end
}

#[allow(clippy::too_many_arguments)]
async fn compact_request_context(
    key: &str,
    messages: &mut Vec<Value>,
    instructions: &str,
    memory_access: MemoryAccess,
    filesystem_access: FilesystemAccess,
    web_search_enabled: bool,
    needs_title: bool,
    work_mode: bool,
    image_model: &str,
    image_capabilities: Option<&ImageModelCapabilities>,
    model_supports_images: bool,
    computer_access: ComputerAccess,
    config: &RecallConfig,
    model_context_tokens: Option<usize>,
    compacted_context: &str,
    compacted_message_count: usize,
    source_chat_id: &str,
    tx: &UnboundedSender<ProviderEvent>,
) -> Usage {
    if !config.context_compaction {
        return Usage::default();
    }
    let context_tokens = effective_context_tokens(model_context_tokens, config);
    let tools = tools::definitions_with_image(
        memory_access,
        filesystem_access,
        web_search_enabled,
        needs_title,
        work_mode,
        image_model,
        image_capabilities,
        model_supports_images,
        computer_access,
    );
    let request_tokens = estimate_tokens(instructions)
        + estimate_tokens(tools.to_string())
        + messages
            .iter()
            .map(|message| estimate_tokens(message.to_string()))
            .sum::<usize>();
    if !should_compact_context(request_tokens, model_context_tokens, config) {
        return Usage::default();
    }
    if config.summarizer_model.trim().is_empty() {
        let _ = tx.send(ProviderEvent::Tool(
            "Context compaction could not run: configure a Summarizer model".into(),
        ));
        return Usage::default();
    }
    let range = incremental_compaction_range(
        messages.len(),
        compacted_message_count,
        config.recent_message_window,
    );
    let cut = range.end;
    if cut == 0 {
        return Usage::default();
    }
    let mut summary = compacted_context.to_owned();
    let mut usage = Usage::default();
    let incremental_start = range.start;
    if incremental_start < cut {
        match recall::compact_context(
            key,
            &config.summarizer_model,
            compacted_context,
            &messages[incremental_start..cut],
        )
        .await
        {
            Ok((generated, generated_usage)) => {
                summary = generated;
                usage = Usage {
                    codex: generated_usage.codex,
                    prompt_tokens: generated_usage.prompt_tokens,
                    completion_tokens: generated_usage.completion_tokens,
                    total_tokens: generated_usage.prompt_tokens + generated_usage.completion_tokens,
                    cost: generated_usage.cost.unwrap_or(0.0),
                };
            }
            Err(error) => {
                let _ = tx.send(ProviderEvent::Tool(format!(
                    "Context compaction failed: {error}"
                )));
                return Usage::default();
            }
        }
    }
    if summary.is_empty() {
        return Usage::default();
    }
    let recent = messages.split_off(cut);
    let fixed_tokens = estimate_tokens(instructions)
        + estimate_tokens(tools.to_string())
        + recent
            .iter()
            .map(|message| estimate_tokens(message.to_string()))
            .sum::<usize>()
        + 16;
    let start_percent = config.compaction_start_percent.clamp(20, 95);
    let target_percent = config
        .compaction_target_percent
        .clamp(10, start_percent.saturating_sub(5));
    let target = percent_tokens(context_tokens, target_percent);
    let summary_chars = target
        .saturating_sub(fixed_tokens)
        .saturating_mul(4)
        .max(256);
    if summary.chars().count() > summary_chars {
        summary = summary.chars().take(summary_chars).collect();
    }
    messages.clear();
    messages.push(json!({"role":"system","content":format!("Compacted earlier conversation context:\n{summary}"),"_reca_compacted":true}));
    messages.extend(recent);
    if incremental_start < cut
        && let Ok(id) = uuid::Uuid::parse_str(source_chat_id)
    {
        let _ = tx.send(ProviderEvent::ContextCompacted(id, summary, cut));
    }
    usage
}

#[allow(clippy::too_many_arguments)]
async fn agent_loop(
    key: &str,
    model: &str,
    mut messages: Vec<Value>,
    workspace: &std::path::Path,
    max_tool_rounds: u8,
    memory_access: MemoryAccess,
    filesystem_access: FilesystemAccess,
    mut filesystem_write_allowed: bool,
    mut command_allowed: bool,
    computer_access: ComputerAccess,
    work_mode: bool,
    mut tasks: Vec<WorkTask>,
    initial_usage: Usage,
    recall_config: &RecallConfig,
    search_config: &crate::app::SearchConfig,
    source_chat_id: &str,
    preset_id: Option<&str>,
    image_api_key: Option<String>,
    image_model: &str,
    image_capabilities: Option<&ImageModelCapabilities>,
    model_supports_images: bool,
    reasoning_mode: ReasoningMode,
    web_search_enabled: bool,
    mut needs_title: bool,
    context_limit: usize,
    tx: &UnboundedSender<ProviderEvent>,
) -> Result<(Usage, Vec<Value>, String), String> {
    let mut total = initial_usage;
    let mut turn_reasoning = String::new();
    let rounds = (!work_mode).then_some(max_tool_rounds.clamp(1, 32));
    let mut tool_rounds = 0;
    let mut tools_exhausted = false;
    let mut used_tools = false;
    let mut visible_tools_used = false;
    let mut empty_final_retries = 0;
    let mut work_mode_proposed = false;
    let research = std::sync::Arc::new(crate::web::Research::new(
        search_config.clone(),
        web_search_enabled,
    ));
    if let Some(system) = messages.iter_mut().find(|m| m["role"] == "system")
        && let Some(text) = system["content"].as_str()
    {
        system["content"] = json!(format!("{text}\n{}", crate::web::INSTRUCTIONS));
    }
    let mut inferred_changes = BTreeMap::<String, (u64, u64)>::new();
    let computer_session = (computer_access != ComputerAccess::None).then(|| {
        std::sync::Arc::new(std::sync::Mutex::new(
            crate::computer::ComputerSession::detect(),
        ))
    });
    let _computer_registration = computer_session
        .as_ref()
        .map(|session| crate::computer::register_session(source_chat_id, session));
    let mut codex = if is_codex(model) {
        Some(
            crate::codex::Session::start(
                model,
                &messages,
                workspace,
                tools::definitions_with_image(
                    memory_access,
                    filesystem_access,
                    web_search_enabled,
                    needs_title,
                    work_mode,
                    image_model,
                    image_capabilities,
                    model_supports_images,
                    computer_access,
                ),
                reasoning_mode,
                tx,
            )
            .await?,
        )
    } else {
        None
    };
    loop {
        messages.retain(|message| message["_reca_checklist"] != Value::Bool(true));
        if work_mode {
            messages.push(json!({"role":"system","content":format!("Current Work checklist: {}", compact_tasks(&tasks)),"_reca_internal":true,"_reca_checklist":true}));
        }
        let result = if let Some(session) = codex.as_mut() {
            session.completion(&messages, tx).await?
        } else {
            crate::openrouter::completion(
                key,
                model,
                &messages,
                if tools_exhausted {
                    MemoryAccess::None
                } else {
                    memory_access
                },
                if tools_exhausted {
                    FilesystemAccess::None
                } else {
                    filesystem_access
                },
                reasoning_mode,
                web_search_enabled && !tools_exhausted,
                needs_title && !tools_exhausted,
                work_mode && !tools_exhausted,
                image_model,
                image_capabilities,
                model_supports_images,
                if tools_exhausted {
                    ComputerAccess::None
                } else {
                    computer_access
                },
                tx,
            )
            .await?
        };
        if work_mode {
            let used = usize::try_from(result.usage.prompt_tokens).unwrap_or(usize::MAX);
            let estimated = messages
                .iter()
                .map(|message| estimate_tokens(message.to_string()))
                .sum::<usize>();
            let _ = tx.send(ProviderEvent::ContextUsage(
                if used == 0 { estimated } else { used },
                context_limit,
            ));
        }
        total.prompt_tokens += result.usage.prompt_tokens;
        total.completion_tokens += result.usage.completion_tokens;
        total.total_tokens += result.usage.total_tokens;
        total.cost += result.usage.cost;
        if let Some(quota) = result.usage.codex {
            total.codex.get_or_insert_default().add(quota);
        }
        if result.tool_calls.is_empty() {
            turn_reasoning.push_str(&result.reasoning);
            if should_retry_empty_final(used_tools, &result.content, empty_final_retries) {
                empty_final_retries += 1;
                if visible_tools_used {
                    let _ = tx.send(ProviderEvent::Tool(
                        "Tool calls finished; requesting the final response…".into(),
                    ));
                }
                messages.push(json!({
                    "role":"system",
                    "content":"The tool calls are complete. Now provide a substantive final response to the user. Do not stop without answering.",
                    "_reca_internal":true
                }));
                continue;
            }
            if used_tools && result.content.trim().is_empty() {
                return Err(
                    "The model completed its tool calls but returned no final response. Press Ctrl+R to retry."
                        .into(),
                );
            }
            let mut assistant = json!({"role":"assistant","content":result.content});
            if !result.reasoning.is_empty() {
                assistant["reasoning"] = Value::String(result.reasoning.clone());
            }
            if !result.reasoning_details.is_empty() {
                assistant["reasoning_details"] = Value::Array(result.reasoning_details);
            }
            messages.push(assistant);
            messages.retain(|message| message["_reca_internal"] != Value::Bool(true));
            return Ok((total, messages, turn_reasoning));
        }
        if rounds.is_some_and(|limit| tool_rounds >= limit) {
            let calls = result.tool_calls.iter().map(|call| json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}})).collect::<Vec<_>>();
            messages.push(json!({"role":"assistant","content":Value::Null,"tool_calls":calls}));
            for call in result.tool_calls {
                messages.push(json!({"role":"tool","tool_call_id":call.id,"content":"Tool-call allowance exhausted. Do not call more tools; answer using the information already gathered."}));
            }
            messages.push(json!({"role":"system","content":"No more tool calls are available for this response. Provide the best final answer now using the results already gathered.","_reca_internal":true}));
            tools_exhausted = true;
            continue;
        }
        tool_rounds += 1;
        used_tools = true;
        let work_phase_started = std::time::Instant::now();
        let has_visible_work = result
            .tool_calls
            .iter()
            .any(|call| show_tool_activity(&call.name, work_mode));
        visible_tools_used |= has_visible_work;
        let calls = result.tool_calls.iter().map(|call| json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}})).collect::<Vec<_>>();
        turn_reasoning.push_str(&result.reasoning);
        let mut assistant = json!({"role":"assistant","content":if result.content.is_empty(){Value::Null}else{Value::String(result.content)},"tool_calls":calls});
        if !result.reasoning.is_empty() {
            assistant["reasoning"] = Value::String(result.reasoning);
        }
        if !result.reasoning_details.is_empty() {
            assistant["reasoning_details"] = Value::Array(result.reasoning_details);
        }
        messages.push(assistant);
        let activity = if result
            .tool_calls
            .iter()
            .any(|call| call.name == "generate_music")
        {
            "Composing music…"
        } else if result
            .tool_calls
            .iter()
            .any(|call| call.name == "generate_image")
        {
            "Generating image…"
        } else if result
            .tool_calls
            .iter()
            .any(|call| call.name == "view_image")
        {
            "Inspecting image…"
        } else if result.tool_calls.iter().any(|call| {
            matches!(
                call.name.as_str(),
                "computer_list_windows" | "computer_screenshot" | "computer_wait"
            )
        }) {
            "Inspecting screen…"
        } else if result
            .tool_calls
            .iter()
            .any(|call| tools::is_computer_tool(&call.name))
        {
            "Controlling computer…"
        } else if result
            .tool_calls
            .iter()
            .any(|call| tools::is_filesystem_write_call(&call.name, &call.arguments))
        {
            "Working…"
        } else if result.tool_calls.iter().any(|call| is_web_tool(&call.name)) {
            "Searching…"
        } else if result
            .tool_calls
            .iter()
            .any(|call| is_memory_or_conversation_tool(&call.name))
        {
            "Memorizing…"
        } else {
            "Thinking…"
        };
        let _ = tx.send(ProviderEvent::AgentActivity(activity.into()));
        for call in &result.tool_calls {
            if show_tool_activity(&call.name, work_mode) || is_web_tool(&call.name) {
                let _ = tx.send(ProviderEvent::WorkTool(work_tool_activity(
                    call,
                    WorkToolStatus::Running,
                    0,
                )));
            }
        }
        let context = std::sync::Arc::new(tools::ToolContext {
            workspace_roots: vec![workspace.to_path_buf()],
            filesystem_access,
            computer_access,
            memory_access,
            source_chat_id: source_chat_id.into(),
            preset_id: preset_id.map(str::to_owned),
            max_recall_results: recall_config.max_results.clamp(1, 25),
            work_mode,
            research: Some(research.clone()),
            image_api_key: image_api_key.clone(),
            image_model: image_model.to_owned(),
            image_capabilities: image_capabilities.cloned(),
            computer_session: computer_session.clone(),
        });
        let (confirmed, safe): (Vec<_>, Vec<_>) = result
            .tool_calls
            .into_iter()
            .enumerate()
            .partition(|(_, call)| {
                (memory_access == MemoryAccess::Medium && tools::is_memory_write(&call.name))
                    || (tools::is_command_tool(&call.name)
                        && (!command_allowed
                            || tools::command_uses_privilege_escalation(&call.arguments)))
                    || (filesystem_access == FilesystemAccess::Medium
                        && !filesystem_write_allowed
                        && tools::is_filesystem_write_call(&call.name, &call.arguments))
            });
        let (task_calls, safe): (Vec<_>, Vec<_>) = safe
            .into_iter()
            .partition(|(_, call)| tools::is_task_tool(&call.name));
        let mut outputs = Vec::new();
        for (index, call) in task_calls {
            let output = execute_task(&call.name, &call.arguments, &mut tasks);
            let _ = tx.send(ProviderEvent::Tasks(tasks.clone()));
            outputs.push((index, call, output));
        }
        let (work_mode_proposals, safe): (Vec<_>, Vec<_>) = safe
            .into_iter()
            .partition(|(_, call)| call.name == "propose_work_mode");
        for (index, call) in work_mode_proposals {
            let output = if work_mode {
                Err("Work mode can only be proposed from Chat mode".into())
            } else {
                match proposed_work_mode_path(&call.arguments, workspace) {
                    Ok(path) => {
                        if !work_mode_proposed {
                            tx.send(ProviderEvent::WorkModeProposal(path.clone()))
                                .map_err(|_| "Interface closed".to_string())?;
                            work_mode_proposed = true;
                        }
                        Ok(json!({"proposed":true,"mode":"work","path":path}))
                    }
                    Err(error) => Err(error),
                }
            };
            outputs.push((index, call, output));
        }
        let (searches, safe): (Vec<_>, Vec<_>) = safe
            .into_iter()
            .partition(|(_, call)| call.name == "conversation_search");
        for (index, call) in searches {
            let args: Value = serde_json::from_str(&call.arguments)
                .map_err(|error| format!("Invalid arguments: {error}"))?;
            let output = match args["query"].as_str() {
                Some(query) => recall::search_lazy(
                    key,
                    query,
                    args["limit"]
                        .as_u64()
                        .map_or(recall_config.max_results, |value| value as usize)
                        .min(recall_config.max_results),
                    recall_config,
                )
                .await
                .map_err(|error| error.to_string()),
                None => Err("query is required".into()),
            };
            if let Ok(value) = &output
                && let Some(aux) = value.get("aux_usage")
            {
                total.prompt_tokens += aux["prompt_tokens"].as_u64().unwrap_or(0);
                total.completion_tokens += aux["completion_tokens"].as_u64().unwrap_or(0);
                total.total_tokens += aux["total_tokens"].as_u64().unwrap_or(0);
                total.cost += aux["cost"].as_f64().unwrap_or(0.0);
            }
            outputs.push((index, call, output));
        }
        let (computer_calls, safe): (Vec<_>, Vec<_>) = safe
            .into_iter()
            .partition(|(_, call)| tools::is_computer_tool(&call.name));
        for (index, call) in computer_calls {
            let output = execute_tool_with_media_events(&call, &context, tx);
            outputs.push((index, call, output));
        }
        let jobs = safe
            .into_iter()
            .map(|(index, call)| {
                let context = context.clone();
                let tx = tx.clone();
                tokio::task::spawn_blocking(move || {
                    let output = execute_tool_with_media_events(&call, &context, &tx);
                    (index, call, output)
                })
            })
            .collect::<Vec<_>>();
        for result in futures_util::future::join_all(jobs).await {
            outputs.push(result.map_err(|error| format!("Tool task failed: {error}"))?);
        }
        for (index, call) in confirmed {
            if tools::is_command_tool(&call.name) {
                let (command, cwd) = match tools::preview_command(&call.arguments, &context) {
                    Ok(preview) => preview,
                    Err(error) => {
                        outputs.push((index, call, Err(error)));
                        continue;
                    }
                };
                let (responder, response) = oneshot::channel();
                tx.send(ProviderEvent::CommandConfirmation {
                    command,
                    cwd,
                    responder,
                })
                .map_err(|_| "Interface closed".to_string())?;
                let choice = response.await.unwrap_or(ConfirmationChoice::Deny);
                if choice == ConfirmationChoice::AllowChat {
                    command_allowed = true;
                }
                let output = if choice == ConfirmationChoice::Deny {
                    Err("User declined command execution".into())
                } else {
                    execute_tool_with_media_events(&call, &context, &tx)
                };
                outputs.push((index, call, output));
                continue;
            }
            if tools::is_filesystem_write_call(&call.name, &call.arguments)
                && filesystem_write_allowed
            {
                let output = execute_tool_with_media_events(&call, &context, &tx);
                outputs.push((index, call, output));
                continue;
            }
            let (responder, response) = oneshot::channel();
            let is_filesystem = tools::is_filesystem_write_call(&call.name, &call.arguments);
            if is_filesystem {
                let preview =
                    match tools::preview_filesystem_write(&call.name, &call.arguments, &context) {
                        Ok(preview) => preview,
                        Err(error) => {
                            outputs.push((index, call, Err(error)));
                            continue;
                        }
                    };
                tx.send(ProviderEvent::FilesystemConfirmation {
                    action: preview.action,
                    path: preview.path,
                    operation: preview.operation,
                    preview: preview.preview,
                    responder,
                })
                .map_err(|_| "Interface closed".to_string())?;
            } else {
                tx.send(ProviderEvent::MemoryConfirmation {
                    description: tools::display_call(&call.name, &call.arguments),
                    responder: {
                        let (boolean_sender, boolean_response) = oneshot::channel();
                        tokio::spawn(async move {
                            let allowed = boolean_response.await.unwrap_or(false);
                            let _ = responder.send(if allowed {
                                ConfirmationChoice::AllowOnce
                            } else {
                                ConfirmationChoice::Deny
                            });
                        });
                        boolean_sender
                    },
                })
                .map_err(|_| "Interface closed".to_string())?;
            }
            let choice = response.await.unwrap_or(ConfirmationChoice::Deny);
            if choice == ConfirmationChoice::AllowChat {
                filesystem_write_allowed = true;
            }
            let allowed = choice != ConfirmationChoice::Deny;
            let output = if allowed {
                execute_tool_with_media_events(&call, &context, &tx)
            } else {
                Err(format!(
                    "User declined this {} change",
                    if is_filesystem {
                        "filesystem"
                    } else {
                        "memory"
                    }
                ))
            };
            outputs.push((index, call, output));
        }
        outputs.sort_by_key(|(index, _, _)| *index);
        let mut model_image_inputs = Vec::new();
        for (_, call, output) in outputs {
            let tool_status = if output.is_ok() {
                WorkToolStatus::Success
            } else {
                WorkToolStatus::Error
            };
            let mut content = output.unwrap_or_else(|e| json!({"error":e}));
            let model_image_input = (tool_status == WorkToolStatus::Success)
                .then(|| tools::take_model_image_input(&mut content))
                .flatten();
            if tool_status == WorkToolStatus::Success
                && let Some(value) = content.get("_reca_usage").cloned()
                && let Ok(usage) = serde_json::from_value::<Usage>(value)
            {
                total.prompt_tokens += usage.prompt_tokens;
                total.completion_tokens += usage.completion_tokens;
                total.total_tokens += usage.total_tokens;
                total.cost += usage.cost;
                if let Some(object) = content.as_object_mut() {
                    object.remove("_reca_usage");
                }
            }
            if tool_status == WorkToolStatus::Success
                && let Some(path) = content["path"].as_str()
                && let (Some(added), Some(removed)) =
                    (content["added"].as_u64(), content["removed"].as_u64())
            {
                let totals = inferred_changes.entry(path.to_owned()).or_default();
                totals.0 = totals.0.saturating_add(added);
                totals.1 = totals.1.saturating_add(removed);
            }
            if matches!(call.name.as_str(), "generate_music" | "generate_image")
                && let Some(value) = content.get("_reca_attachment").cloned()
                && let Ok(attachment) = serde_json::from_value::<Attachment>(value)
            {
                let _ = tx.send(ProviderEvent::GeneratedAttachment(attachment));
                if let Some(object) = content.as_object_mut() {
                    object.remove("_reca_attachment");
                }
            }
            if call.name == "set_conversation_title"
                && let Some(title) = content["title"].as_str()
            {
                let keywords = content["keywords"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                let _ = tx.send(ProviderEvent::Title(title.to_owned(), keywords));
                needs_title = false;
            }
            if show_tool_activity(&call.name, work_mode) || is_web_tool(&call.name) {
                let _ = tx.send(ProviderEvent::WorkTool(work_tool_activity_with_result(
                    &call,
                    tool_status,
                    work_phase_started.elapsed().as_millis() as u64,
                    Some(content.clone()),
                )));
            }
            messages.push(json!({"role":"tool","tool_call_id":call.id,"name":call.name,"content":content.to_string()}));
            if let Some(input) = model_image_input {
                model_image_inputs.push((call.id, input));
            }
        }
        for (call_id, input) in model_image_inputs {
            messages.push(tool_image_message(&call_id, input));
        }
        if has_visible_work {
            let elapsed_ms = work_phase_started.elapsed().as_millis().max(1) as u64;
            let _ = tx.send(ProviderEvent::WorkPhaseFinished(elapsed_ms));
            let mut changes = tools::workspace_changes(workspace);
            if changes.is_empty() {
                changes = inferred_changes
                    .iter()
                    .map(|(path, (added, removed))| WorkFileChange {
                        path: path.clone(),
                        added: *added,
                        removed: *removed,
                    })
                    .collect();
            }
            let _ = tx.send(ProviderEvent::WorkChanges(changes));
        }
    }
}

fn execute_tool_with_media_events(
    call: &ToolCall,
    context: &tools::ToolContext,
    tx: &UnboundedSender<ProviderEvent>,
) -> Result<Value, String> {
    let media = tools::is_media_generation_tool(&call.name);
    if media {
        let _ = tx.send(ProviderEvent::MediaGenerationStarted(call.id.clone()));
    }
    let output = tools::execute(&call.name, &call.arguments, context);
    if media {
        let _ = tx.send(ProviderEvent::MediaGenerationFinished(call.id.clone()));
    }
    output
}

fn is_web_tool(name: &str) -> bool {
    crate::web::is_tool(name)
}
fn is_memory_or_conversation_tool(name: &str) -> bool {
    name.starts_with("memory_") || name.starts_with("conversation_")
}
fn show_tool_activity(_name: &str, work_mode: bool) -> bool {
    work_mode
}

fn work_tool_activity(
    call: &ToolCall,
    status: WorkToolStatus,
    elapsed_ms: u64,
) -> WorkToolActivity {
    work_tool_activity_with_result(call, status, elapsed_ms, None)
}

fn work_tool_activity_with_result(
    call: &ToolCall,
    status: WorkToolStatus,
    elapsed_ms: u64,
    result: Option<Value>,
) -> WorkToolActivity {
    let args: Value = serde_json::from_str(&call.arguments).unwrap_or_default();
    let path = || args["path"].as_str().unwrap_or("").to_owned();
    let query = || args["query"].as_str().unwrap_or("").to_owned();
    let (label, detail) = match call.name.as_str() {
        "read_file" => ("Read", path()),
        "view_image" => ("View image", path()),
        "list_directory" | "browse_directories" => ("List", path()),
        "search_files" | "web_search" | "conversation_search" | "conversation_search_messages" => {
            ("Search", quoted_detail(&query()))
        }
        "web_search_many" => (
            "Search",
            format!("{} queries", args["queries"].as_array().map_or(0, Vec::len)),
        ),
        "web_open" | "web_extract" | "fetch_url" => (
            "Open",
            args["url_or_result_id"]
                .as_str()
                .or_else(|| args["url"].as_str())
                .unwrap_or("")
                .to_owned(),
        ),
        "web_find" => ("Find", quoted_detail(args["text"].as_str().unwrap_or(""))),
        "generate_image" => (
            "Generate image",
            args["output_path"]
                .as_str()
                .unwrap_or_else(|| args["prompt"].as_str().unwrap_or(""))
                .to_owned(),
        ),
        "generate_music" => (
            "Generate music",
            args["output_path"]
                .as_str()
                .or_else(|| args["output_filename"].as_str())
                .unwrap_or("")
                .to_owned(),
        ),
        "conversation_overview" | "conversation_read_range" => ("Read", "conversation".into()),
        "memory_search" => ("Search", "memory".into()),
        "memory_inspect" => ("Read", "memory".into()),
        "memory_add" | "memory_update" | "memory_forget" | "memory_delete" => {
            ("Memory", String::new())
        }
        "task_add" | "task_update" | "task_remove" | "task_list" => ("Checklist", String::new()),
        "set_conversation_title" => ("Title", String::new()),
        "create_file" => ("Create", path()),
        "write_file" | "edit_file" => ("Edit", path()),
        "create_directory" => ("Create", path()),
        "computer_list_windows" => ("List windows", String::new()),
        "computer_screenshot" => (
            "Screenshot",
            args["window_id"]
                .as_str()
                .or_else(|| args["output"].as_str())
                .unwrap_or("")
                .to_owned(),
        ),
        "computer_wait" => (
            "Wait & inspect",
            args["window_id"]
                .as_str()
                .or_else(|| args["output"].as_str())
                .unwrap_or("")
                .to_owned(),
        ),
        "computer_launch" => (
            "Launch GUI",
            args["command"].as_str().unwrap_or("").to_owned(),
        ),
        "computer_focus_window" => (
            "Focus window",
            args["window_id"].as_str().unwrap_or("").to_owned(),
        ),
        "computer_set_fullscreen" => (
            if args["fullscreen"].as_bool().unwrap_or(false) {
                "Fullscreen"
            } else {
                "Unfullscreen"
            },
            args["window_id"].as_str().unwrap_or("").to_owned(),
        ),
        "computer_pointer" => (
            "Pointer",
            format!(
                "{} → {}",
                args["action"].as_str().unwrap_or("action"),
                args["window_id"].as_str().unwrap_or("")
            ),
        ),
        "computer_type" => (
            "Type",
            format!(
                "{} chars → {}",
                args["text"]
                    .as_str()
                    .map(str::chars)
                    .map(Iterator::count)
                    .unwrap_or(0),
                args["window_id"].as_str().unwrap_or("")
            ),
        ),
        "computer_keys" => (
            "Keys",
            format!(
                "{} → {}",
                args["action"].as_str().unwrap_or("press"),
                args["window_id"].as_str().unwrap_or("")
            ),
        ),
        "computer_close_window" => (
            "Close window",
            args["window_id"].as_str().unwrap_or("").to_owned(),
        ),
        "run_command" => {
            let command = args["command"].as_str().unwrap_or("").trim();
            let lower = command.to_ascii_lowercase();
            let label = if lower.starts_with("cargo check") {
                "Cargo Check"
            } else if lower.starts_with("cargo test") {
                "Cargo Test"
            } else if lower.starts_with("cargo fmt") {
                "Cargo Fmt"
            } else {
                "Shell"
            };
            (
                label,
                (label == "Shell")
                    .then(|| command.to_owned())
                    .unwrap_or_default(),
            )
        }
        "get_time" => ("Time", String::new()),
        _ => (call.name.as_str(), String::new()),
    };
    WorkToolActivity {
        id: call.id.clone(),
        name: call.name.clone(),
        label: label.to_owned(),
        arguments: args,
        result,
        detail,
        status,
        elapsed_ms,
    }
}

fn quoted_detail(value: &str) -> String {
    (!value.is_empty())
        .then(|| format!("\u{201c}{value}\u{201d}"))
        .unwrap_or_default()
}

fn proposed_work_mode_path(arguments: &str, workspace: &std::path::Path) -> Result<String, String> {
    let args: Value =
        serde_json::from_str(arguments).map_err(|error| format!("Invalid arguments: {error}"))?;
    let raw = args["path"].as_str().ok_or("path is required")?.trim();
    if raw.is_empty() {
        return Err("path cannot be empty".into());
    }
    let requested = std::path::Path::new(raw);
    let joined = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        workspace.join(requested)
    };
    let mut normalized = std::path::PathBuf::new();
    for component in joined.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    if normalized.exists() {
        if !normalized.is_dir() {
            return Err("Proposed workspace path is not a directory".into());
        }
        normalized = normalized
            .canonicalize()
            .map_err(|error| format!("Workspace unavailable: {error}"))?;
    }
    Ok(normalized.display().to_string())
}

fn compact_tasks(tasks: &[WorkTask]) -> String {
    if tasks.is_empty() {
        return "(empty)".into();
    }
    tasks
        .iter()
        .map(|task| {
            let marker = match task.status {
                TaskStatus::Pending => "○",
                TaskStatus::Active => "→",
                TaskStatus::Completed => "✓",
                TaskStatus::Blocked => "!",
            };
            format!(
                "{marker} {} [{}]{}",
                task.title,
                task.id,
                task.note
                    .as_deref()
                    .map(|note| format!(" — {note}"))
                    .unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn execute_task(name: &str, arguments: &str, tasks: &mut Vec<WorkTask>) -> Result<Value, String> {
    let args: Value =
        serde_json::from_str(arguments).map_err(|error| format!("Invalid arguments: {error}"))?;
    match name {
        "task_create" => {
            let title = args["title"].as_str().ok_or("title is required")?.trim();
            if title.is_empty() {
                return Err("title cannot be empty".into());
            }
            let task = WorkTask {
                id: uuid::Uuid::new_v4(),
                title: title.into(),
                details: args["details"].as_str().map(str::to_owned),
                status: TaskStatus::Pending,
                note: None,
            };
            tasks.push(task.clone());
            Ok(json!({"task":task}))
        }
        "task_update" => {
            let id = uuid::Uuid::parse_str(args["id"].as_str().ok_or("id is required")?)
                .map_err(|_| "invalid task id")?;
            let task = tasks
                .iter_mut()
                .find(|task| task.id == id)
                .ok_or("task not found")?;
            task.status = match args["status"].as_str().ok_or("status is required")? {
                "pending" => TaskStatus::Pending,
                "active" => TaskStatus::Active,
                "completed" => TaskStatus::Completed,
                "blocked" => TaskStatus::Blocked,
                _ => return Err("invalid task status".into()),
            };
            if let Some(note) = args["note"].as_str() {
                task.note = (!note.trim().is_empty()).then(|| note.trim().to_owned());
            }
            Ok(json!({"task":task}))
        }
        "task_remove" => {
            let id = uuid::Uuid::parse_str(args["id"].as_str().ok_or("id is required")?)
                .map_err(|_| "invalid task id")?;
            let before = tasks.len();
            tasks.retain(|task| task.id != id);
            Ok(json!({"removed":tasks.len() != before,"id":id}))
        }
        "task_list" => Ok(json!({"tasks":tasks})),
        _ => Err(format!("Unknown task tool: {name}")),
    }
}

fn should_retry_empty_final(used_tools: bool, content: &str, retries: u8) -> bool {
    used_tools && content.trim().is_empty() && retries < 2
}

pub(crate) struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}
#[derive(Default)]
pub(crate) struct Completion {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    pub reasoning: String,
    pub reasoning_details: Vec<Value>,
}

pub fn fetch_models(key: String, tx: UnboundedSender<ProviderEvent>) {
    tokio::spawn(async move {
        let result = async {
            let cache_path = dirs::cache_dir().map(|path| path.join("reca/model-metadata.json"));
            let cached = cache_path
                .as_ref()
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .filter(|value| {
                    value["cached_at"].as_u64().is_some_and(|at| {
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs()
                            .saturating_sub(at)
                            < 24 * 60 * 60
                    })
                })
                .and_then(|value| value.get("response").cloned());
            let value = if let Some(value) = cached {
                let _ = tx.send(ProviderEvent::Tool("Model metadata cache hit".into()));
                value
            } else {
                let response = reqwest::Client::new()
                    .get(format!("{BASE}/models"))
                    .bearer_auth(&key)
                    .send()
                    .await
                    .map_err(|e| format!("Network error: {e}"))?;
                if !response.status().is_success() {
                    return Err(format!("OpenRouter returned {}", response.status()));
                }
                let value: Value = response
                    .json()
                    .await
                    .map_err(|e| format!("Invalid model response: {e}"))?;
                if let Some(path) = cache_path {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let cached_at = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    if let Ok(bytes) =
                        serde_json::to_vec(&json!({"cached_at":cached_at,"response":value}))
                    {
                        let _ = std::fs::write(path, bytes);
                    }
                }
                value
            };
            let data = value["data"].as_array().cloned().unwrap_or_default();
            let mut reasoning = std::collections::HashSet::new();
            let mut mandatory = std::collections::HashSet::new();
            let mut reasoning_modes = std::collections::HashMap::new();
            let mut vision = std::collections::HashSet::new();
            let mut tools = std::collections::HashSet::new();
            let mut contexts = std::collections::HashMap::new();
            let mut prices = std::collections::HashMap::new();
            for m in &data {
                if let Some(id) = m["id"].as_str() {
                    if let Some(tokens) = m["context_length"]
                        .as_u64()
                        .and_then(|value| usize::try_from(value).ok())
                    {
                        contexts.insert(id.to_owned(), tokens);
                    }
                    if let Some(price) = model_average_price_per_million(m) {
                        prices.insert(id.to_owned(), price);
                    }
                    if m.get("reasoning").is_some_and(|value| !value.is_null())
                        || m["supported_parameters"]
                            .as_array()
                            .is_some_and(|p| p.iter().any(|v| v.as_str() == Some("reasoning")))
                    {
                        reasoning.insert(id.to_owned());
                    }
                    if m.pointer("/reasoning/mandatory").and_then(Value::as_bool) == Some(true) {
                        mandatory.insert(id.to_owned());
                    }
                    if let Some(efforts) = m
                        .pointer("/reasoning/supported_efforts")
                        .and_then(Value::as_array)
                    {
                        let modes = efforts
                            .iter()
                            .filter_map(Value::as_str)
                            .filter_map(|effort| match effort {
                                "none" => Some(ReasoningMode::Off),
                                "minimal" => Some(ReasoningMode::Minimal),
                                "low" => Some(ReasoningMode::Low),
                                "medium" => Some(ReasoningMode::Medium),
                                "high" => Some(ReasoningMode::High),
                                "xhigh" => Some(ReasoningMode::XHigh),
                                "max" => Some(ReasoningMode::Max),
                                _ => None,
                            })
                            .collect::<Vec<_>>();
                        reasoning_modes.insert(id.to_owned(), modes);
                    }
                    if reasoning.contains(id) && !reasoning_modes.contains_key(id) {
                        reasoning_modes.insert(
                            id.to_owned(),
                            vec![
                                ReasoningMode::Minimal,
                                ReasoningMode::Low,
                                ReasoningMode::Medium,
                                ReasoningMode::High,
                                ReasoningMode::XHigh,
                                ReasoningMode::Max,
                            ],
                        );
                    }
                    if m.pointer("/architecture/input_modalities")
                        .and_then(Value::as_array)
                        .is_some_and(|items| {
                            items.iter().any(|value| value.as_str() == Some("image"))
                        })
                    {
                        vision.insert(id.to_owned());
                    }
                    if m["supported_parameters"].as_array().is_some_and(|items| {
                        items.iter().any(|value| value.as_str() == Some("tools"))
                    }) {
                        tools.insert(id.to_owned());
                    }
                }
            }
            let mut models = data
                .iter()
                .filter_map(|m| m["id"].as_str().map(str::to_owned))
                .collect::<Vec<_>>();
            models.sort();
            Ok((
                models,
                reasoning,
                reasoning_modes,
                mandatory,
                vision,
                tools,
                contexts,
                prices,
            ))
        }
        .await;
        match result {
            Ok((
                models,
                reasoning,
                reasoning_modes,
                mandatory,
                vision,
                tools,
                contexts,
                prices,
            )) => {
                let _ = tx.send(ProviderEvent::Models(
                    Provider::OpenRouter,
                    models,
                    reasoning,
                    reasoning_modes,
                    mandatory,
                    vision,
                    tools,
                    contexts,
                    prices,
                ));
            }
            Err(e) => {
                let _ = tx.send(ProviderEvent::ModelError(e));
            }
        }
        match fetch_image_model_capabilities(&key).await {
            Ok(models) => {
                let _ = tx.send(ProviderEvent::ImageModels(models));
            }
            Err(error) => {
                let _ = tx.send(ProviderEvent::ModelError(error));
            }
        }
    });
}

async fn fetch_image_model_capabilities(
    key: &str,
) -> Result<std::collections::HashMap<String, ImageModelCapabilities>, String> {
    let cache_path = dirs::cache_dir().map(|path| path.join("reca/image-model-metadata.json"));
    let cached = cache_path
        .as_ref()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(|value| {
            value["cached_at"].as_u64().is_some_and(|at| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    .saturating_sub(at)
                    < 24 * 60 * 60
            })
        })
        .and_then(|value| value.get("response").cloned());
    let value = if let Some(value) = cached {
        value
    } else {
        let response = reqwest::Client::new()
            .get(format!("{BASE}/images/models"))
            .bearer_auth(key)
            .header("X-OpenRouter-Title", "RECA")
            .send()
            .await
            .map_err(|error| format!("Image-model lookup failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "OpenRouter image-model lookup returned {}",
                response.status()
            ));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|error| format!("Invalid image-model response: {error}"))?;
        if let Some(path) = cache_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let cached_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            if let Ok(bytes) = serde_json::to_vec(&json!({
                "cached_at": cached_at,
                "response": value
            })) {
                let _ = std::fs::write(path, bytes);
            }
        }
        value
    };
    let mut models = std::collections::HashMap::new();
    for model in value["data"].as_array().into_iter().flatten() {
        let Some(id) = model["id"].as_str() else {
            continue;
        };
        let input_modalities = model
            .pointer("/architecture/input_modalities")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let supported_parameters = model["supported_parameters"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        models.insert(
            id.to_owned(),
            ImageModelCapabilities {
                input_modalities,
                supported_parameters,
            },
        );
    }
    Ok(models)
}

pub fn fetch_credits(key: String, tx: UnboundedSender<ProviderEvent>) {
    tokio::spawn(async move {
        let result = async {
            let response = reqwest::Client::new()
                .get(format!("{BASE}/credits"))
                .bearer_auth(key)
                .header("X-OpenRouter-Title", "RECA")
                .send()
                .await
                .map_err(|error| format!("Credit lookup failed: {error}"))?;
            let status = response.status();
            let value: Value = response
                .json()
                .await
                .map_err(|error| format!("Invalid credit response: {error}"))?;
            if !status.is_success() {
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("Credit lookup unavailable");
                return Err(if status.as_u16() == 403 {
                    "Unavailable for this API key".to_owned()
                } else {
                    format!("OpenRouter {}: {message}", status.as_u16())
                });
            }
            remaining_credits(&value).ok_or_else(|| "Credit balance missing from response".into())
        }
        .await;
        let _ = tx.send(match result {
            Ok(remaining) => ProviderEvent::Credits(remaining),
            Err(error) => ProviderEvent::CreditsError(error),
        });
    });
}

fn remaining_credits(value: &Value) -> Option<f64> {
    let number = |path| {
        value
            .pointer(path)
            .and_then(|value| value.as_f64().or_else(|| value.as_str()?.parse().ok()))
    };
    let total = number("/data/total_credits")?;
    let used = number("/data/total_usage")?;
    (total.is_finite() && used.is_finite()).then_some(total - used)
}

fn model_average_price_per_million(model: &Value) -> Option<f64> {
    let parse = |value: &Value| {
        value
            .as_f64()
            .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
    };
    let prompt = parse(model.pointer("/pricing/prompt")?)?;
    let completion = parse(model.pointer("/pricing/completion")?)?;
    let price = (prompt + completion) * 500_000.0;
    (price.is_finite() && price >= 0.0).then_some(price)
}
pub(crate) fn api_error(status: u16, body: &str) -> String {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.pointer("/error/message")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| "Request failed".into());
    format!("OpenRouter {status}: {message}")
}
pub(crate) fn parse_retry_after(value: &str) -> Option<u64> {
    if let Ok(seconds) = value.trim().parse() {
        return Some(seconds);
    }
    let at = httpdate::parse_http_date(value).ok()?;
    Some(
        at.duration_since(std::time::SystemTime::now())
            .unwrap_or_default()
            .as_secs()
            .max(1),
    )
}
pub(crate) fn rate_limit_source(body: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return "OpenRouter".into();
    };
    let provider = value
        .pointer("/openrouter_metadata/attempts/0/provider")
        .or_else(|| value.pointer("/openrouter_metadata/endpoints/available/0/provider"))
        .or_else(|| value.pointer("/error/metadata/provider_name"))
        .and_then(Value::as_str);
    provider
        .map(|p| format!("upstream provider {p}"))
        .unwrap_or_else(|| "OpenRouter".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_retry_after_seconds() {
        assert_eq!(parse_retry_after("12"), Some(12));
    }
    #[test]
    fn parses_average_model_price_per_million_tokens() {
        let model = json!({"pricing":{"prompt":"0.000002","completion":"0.000006"}});
        assert_eq!(model_average_price_per_million(&model), Some(4.0));
        assert_eq!(model_average_price_per_million(&json!({})), None);
    }
    #[test]
    fn attributes_upstream_rate_limit() {
        let body = r#"{"openrouter_metadata":{"attempts":[{"provider":"ExampleAI"}]}}"#;
        assert_eq!(rate_limit_source(body), "upstream provider ExampleAI");
    }
    #[test]
    fn defaults_rate_limit_to_openrouter() {
        assert_eq!(rate_limit_source("{}"), "OpenRouter");
    }
    #[test]
    fn retries_empty_final_answers_only_after_tools() {
        assert!(should_retry_empty_final(true, "  ", 0));
        assert!(should_retry_empty_final(true, "", 1));
        assert!(!should_retry_empty_final(true, "", 2));
        assert!(!should_retry_empty_final(false, "", 0));
        assert!(!should_retry_empty_final(true, "answer", 0));
    }
    #[test]
    fn task_tools_update_session_checklist() {
        let mut tasks = Vec::new();
        let created = execute_task(
            "task_create",
            r#"{"title":"Inspect project","details":"Read sources"}"#,
            &mut tasks,
        )
        .unwrap();
        let id = created.pointer("/task/id").and_then(Value::as_str).unwrap();
        execute_task(
            "task_update",
            &format!(r#"{{"id":"{id}","status":"active","note":"working"}}"#),
            &mut tasks,
        )
        .unwrap();
        assert_eq!(tasks[0].status, TaskStatus::Active);
        assert!(compact_tasks(&tasks).contains("→ Inspect project"));
        execute_task("task_remove", &format!(r#"{{"id":"{id}"}}"#), &mut tasks).unwrap();
        assert!(tasks.is_empty());
    }
    #[test]
    fn naming_waits_for_meaningful_content_and_can_refresh_later() {
        let mut chat = crate::app::App::default().chat().clone();
        chat.messages.push(crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role: crate::app::Role::User,
            body: "hi".into(),
            usage: None,
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        });
        assert!(!should_generate_metadata(&chat));
        let template = chat.messages[0].clone();
        chat.messages
            .extend([template.clone(), template.clone(), template.clone()]);
        assert!(should_generate_metadata(&chat));
        chat.metadata_message_count = chat.messages.len();
        assert!(!should_generate_metadata(&chat));
        chat.messages.extend(std::iter::repeat_n(template, 8));
        assert!(should_generate_metadata(&chat));
    }
    #[test]
    fn tool_activity_is_visible_only_in_work_mode() {
        assert!(!show_tool_activity("generate_music", false));
        assert!(show_tool_activity("generate_music", true));
        assert!(!show_tool_activity("write_file", false));
        assert!(show_tool_activity("write_file", true));
        assert!(show_tool_activity("web_search", true));
        assert!(show_tool_activity("memory_search", true));
        assert!(show_tool_activity("task_add", true));
        assert!(!show_tool_activity("propose_work_mode", false));
    }

    #[test]
    fn viewed_images_get_native_model_input_and_work_activity() {
        let message = tool_image_message(
            "call-image",
            tools::ModelImageInput {
                data_url: "data:image/png;base64,AAAA".into(),
            },
        );
        assert_eq!(message["role"], "user");
        assert_eq!(message[TOOL_IMAGE_CALL_ID_FIELD], "call-image");
        assert_eq!(message["content"][1]["type"], "image_url");
        assert_eq!(
            message
                .pointer("/content/1/image_url/url")
                .and_then(Value::as_str),
            Some("data:image/png;base64,AAAA")
        );
        assert_eq!(message["_reca_internal"], true);

        let activity = work_tool_activity(
            &ToolCall {
                id: "call-image".into(),
                name: "view_image".into(),
                arguments: r#"{"path":"screens/home.webp"}"#.into(),
            },
            WorkToolStatus::Success,
            12,
        );
        assert_eq!(activity.label, "View image");
        assert_eq!(activity.detail, "screens/home.webp");
        assert_eq!(activity.status, WorkToolStatus::Success);

        let read = work_tool_activity_with_result(
            &ToolCall {
                id: "call-read".into(),
                name: "read_file".into(),
                arguments: r#"{"path":"src/main.rs"}"#.into(),
            },
            WorkToolStatus::Success,
            16,
            Some(json!({"content":"fn main() {}"})),
        );
        assert_eq!(read.arguments["path"], "src/main.rs");
        assert_eq!(read.result.as_ref().unwrap()["content"], "fn main() {}");

        let screen = work_tool_activity_with_result(
            &ToolCall {
                id: "call-screen".into(),
                name: "computer_screenshot".into(),
                arguments: r#"{"window_id":"0xabc"}"#.into(),
            },
            WorkToolStatus::Success,
            20,
            Some(json!({"format":"png","width":800,"height":600})),
        );
        assert_eq!(screen.label, "Screenshot");
        assert_eq!(screen.detail, "0xabc");
        assert_eq!(screen.arguments["window_id"], "0xabc");
        assert_eq!(screen.result.as_ref().unwrap()["format"], "png");
    }

    #[test]
    fn work_mode_proposal_keeps_a_missing_absolute_workspace_without_creating_it() {
        let path = std::env::temp_dir().join(format!("reca-proposal-{}", uuid::Uuid::new_v4()));
        let arguments = serde_json::json!({"path":path}).to_string();
        let proposed = proposed_work_mode_path(&arguments, std::path::Path::new("/")).unwrap();
        assert_eq!(std::path::Path::new(&proposed), path);
        assert!(!path.exists());
    }

    #[test]
    fn compaction_threshold_scales_with_model_context_size() {
        let config = RecallConfig::default();
        assert!(should_compact_context(65_000, Some(100_000), &config));
        assert!(!should_compact_context(65_000, Some(200_000), &config));
    }

    #[test]
    fn response_reserve_protects_output_space() {
        let config = RecallConfig {
            compaction_start_percent: 95,
            response_reserve_percent: 20,
            ..RecallConfig::default()
        };
        assert!(!should_compact_context(79_999, Some(100_000), &config));
        assert!(should_compact_context(80_000, Some(100_000), &config));
    }

    #[test]
    fn missing_context_metadata_uses_conservative_fallback() {
        let config = RecallConfig {
            fallback_context_tokens: 20_000,
            ..RecallConfig::default()
        };
        assert_eq!(effective_context_tokens(None, &config), 20_000);
        assert!(should_compact_context(13_000, None, &config));
    }

    #[test]
    fn incremental_compaction_only_selects_newly_aged_messages() {
        assert_eq!(incremental_compaction_range(30, 12, 10), 12..20);
        assert_eq!(incremental_compaction_range(30, 20, 10), 20..20);
        assert_eq!(incremental_compaction_range(8, 0, 10), 0..0);
    }
    #[test]
    fn idea_context_is_empty_without_real_history() {
        let app = crate::app::App::default();
        assert!(idea_context(&app.chats, app.chat().id).is_empty());
    }
    #[test]
    fn idea_cleanup_rejects_implementation_chores_and_duplicates() {
        let ideas = clean_idea_suggestions(&[
            json!({"title":"🧪 Search tests","prompt":"Add tests for search scoring"}),
            json!({"title":"🔧 Better workflow","prompt":"Explore a better RECA workflow for my current project"}),
            json!({"title":"🔧 Better workflow","prompt":"Explore a better RECA workflow for my current project"}),
        ]);
        assert_eq!(
            ideas,
            [IdeaSuggestion {
                title: "🔧 Better workflow".into(),
                prompt: "Explore a better RECA workflow for my current project".into(),
            }]
        );
    }
    #[test]
    fn idea_parser_supports_string_and_content_part_shapes() {
        assert_eq!(
            assistant_text(&json!({"choices":[{"message":{"content":"  🔧 Continue RECA  "}}]}))
                .as_deref(),
            Some("🔧 Continue RECA")
        );
        assert_eq!(assistant_text(&json!({"choices":[{"message":{"content":[{"type":"text","text":"🧠 Revisit recall"},{"type":"reasoning","reasoning":"hidden"}]}}]})).as_deref(),Some("🧠 Revisit recall"));
    }
    #[test]
    fn malformed_or_empty_idea_content_is_rejected_cleanly() {
        assert!(
            assistant_text(&json!({"choices":[{"message":{"content":[],"reasoning":"secret"}}]}))
                .is_none()
        );
        assert!(parse_idea_text("```json\n{not json}\n```").is_empty());
        assert!(parse_idea_text("  \n ").is_empty());
    }

    #[test]
    fn idea_parser_keeps_distinct_titles_and_prompts() {
        let ideas = parse_idea_text(
            r#"{"suggestions":[{"title":"🧠 Revisit recall","prompt":"Help me revisit the recall design and decide what to improve next."},{"title":"Same","prompt":"Same"}]}"#,
        );
        assert_eq!(ideas.len(), 1);
        assert_eq!(ideas[0].title, "🧠 Revisit recall");
        assert_eq!(
            ideas[0].prompt,
            "Help me revisit the recall design and decide what to improve next."
        );
    }

    #[test]
    fn credit_response_is_converted_to_remaining_balance() {
        assert_eq!(
            remaining_credits(&json!({"data":{"total_credits":100.5,"total_usage":"25.75"}})),
            Some(74.75)
        );
        assert_eq!(remaining_credits(&json!({"data":{}})), None);
    }

    #[test]
    fn memory_extraction_uses_only_the_latest_real_turn() {
        let mut chat = crate::app::App::default().chat().clone();
        let make = |role, body: &str| crate::app::Message {
            id: uuid::Uuid::new_v4(),
            role,
            body: body.into(),
            usage: None,
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        };
        chat.messages = vec![
            make(crate::app::Role::User, "old user evidence"),
            make(crate::app::Role::Assistant, "old answer"),
            make(crate::app::Role::User, "new correction"),
            make(crate::app::Role::Assistant, "new answer"),
        ];
        // Internal system/memory-pack messages live only in API history and must
        // never enter automatic extraction evidence.
        chat.api_messages = vec![
            json!({"role":"system","content":"<reca_memory>injected</reca_memory>","_reca_internal":true}),
        ];
        let pending = chat
            .messages
            .iter()
            .map(|message| message.id.to_string())
            .collect::<Vec<_>>();
        let evidence = extraction_evidence(&chat, &pending);
        assert_eq!(evidence.len(), 2);
        assert_eq!(evidence[0]["content"], "new correction");
        assert!(evidence.iter().all(|item| {
            !item["content"]
                .as_str()
                .unwrap_or_default()
                .contains("reca_memory")
        }));
    }

    #[test]
    fn failed_model_reranking_falls_back_locally() {
        assert_eq!(
            reranker_or_local::<Vec<&str>>(Err("provider unavailable".into()), vec!["local"]),
            ["local"]
        );
        assert_eq!(
            reranker_or_local(Ok(vec!["remote"]), vec!["local"]),
            ["remote"]
        );
    }

    #[test]
    fn memory_pack_is_compact_and_keeps_inspectable_ids() {
        let pack = memory_pack([("123", "User uses Kitty")].into_iter());
        assert!(pack.starts_with("<reca_memory>"));
        assert!(pack.contains("User uses Kitty [memory:123]"));
        assert!(pack.contains("memory_inspect"));
    }
}
