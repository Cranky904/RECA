use crate::app::{Chat, Message, RecallConfig, Role, Usage};
use anyhow::{Context, Result, anyhow};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_SUMMARY_CHARS: usize = 12_000;
const MAX_RAW_MESSAGE_CHARS: usize = 8_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkSummary {
    pub conversation_id: String,
    pub start_message_id: String,
    pub end_message_id: String,
    pub summary: String,
    pub keywords: Vec<String>,
    pub original_tokens: usize,
    pub summarizer_model: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationOverview {
    pub conversation_id: String,
    pub title: String,
    pub summary: String,
    pub keywords: Vec<String>,
    pub chunk_count: usize,
    pub summarizer_model: String,
    pub updated_at: String,
}

#[derive(Debug, Default)]
pub struct IndexResult {
    pub codex: Option<crate::codex::QuotaUsage>,
    pub chunks_created: usize,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cost: Option<f64>,
}

#[derive(Deserialize)]
struct SummaryPayload {
    summary: String,
    #[serde(default)]
    keywords: Vec<String>,
}

struct ModelResult {
    payload: SummaryPayload,
    usage: Usage,
    cost: Option<f64>,
}

fn path() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("no user data directory")?
        .join("reca")
        .join("recall.sqlite3"))
}

fn connection() -> Result<Connection> {
    let path = path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let db = Connection::open(path)?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE IF NOT EXISTS conversation_chunks (
           conversation_id TEXT NOT NULL,
           start_message_id TEXT NOT NULL,
           end_message_id TEXT NOT NULL,
           summary TEXT NOT NULL,
           keywords TEXT NOT NULL,
           original_tokens INTEGER NOT NULL,
           summarizer_model TEXT NOT NULL,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           prompt_tokens INTEGER NOT NULL DEFAULT 0,
           completion_tokens INTEGER NOT NULL DEFAULT 0,
           cost REAL,
           PRIMARY KEY(conversation_id, start_message_id, end_message_id)
         );
         CREATE INDEX IF NOT EXISTS conversation_chunks_lookup
           ON conversation_chunks(conversation_id, updated_at);
         CREATE TABLE IF NOT EXISTS conversation_overviews (
           conversation_id TEXT PRIMARY KEY,
           title TEXT NOT NULL,
           summary TEXT NOT NULL,
           keywords TEXT NOT NULL,
           chunk_count INTEGER NOT NULL,
           summarizer_model TEXT NOT NULL,
           created_at TEXT NOT NULL,
           updated_at TEXT NOT NULL,
           prompt_tokens INTEGER NOT NULL DEFAULT 0,
           completion_tokens INTEGER NOT NULL DEFAULT 0,
           cost REAL
         );
         PRAGMA user_version=1;",
    )?;
    Ok(db)
}

pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4).max(1)
}

fn message_tokens(message: &Message) -> usize {
    estimate_tokens(&message.body) + 8
}

fn pending_chunks(chat: &Chat, target: usize, include_partial: bool) -> Result<Vec<Vec<Message>>> {
    let existing = chunks_for(&chat.id.to_string())?;
    let summarized: HashSet<String> = existing
        .iter()
        .flat_map(|chunk| [chunk.start_message_id.clone(), chunk.end_message_id.clone()])
        .collect();
    let start = match existing.last() {
        Some(chunk) => chat
            .messages
            .iter()
            .position(|message| message.id.to_string() == chunk.end_message_id)
            .map(|index| index + 1)
            .context("conversation changed before the indexed range; use Recall → R to rebuild")?,
        None => 0,
    };
    let mut result = Vec::new();
    let mut current = Vec::new();
    let mut tokens = 0;
    for message in chat.messages.iter().skip(start) {
        if summarized.contains(&message.id.to_string()) {
            continue;
        }
        tokens += message_tokens(message);
        current.push(message.clone());
        if tokens >= target {
            result.push(std::mem::take(&mut current));
            tokens = 0;
        }
    }
    if include_partial && !current.is_empty() {
        result.push(current);
    }
    Ok(result)
}

pub async fn index_chat(
    key: &str,
    chat: &Chat,
    config: &RecallConfig,
    rebuild: bool,
) -> Result<IndexResult> {
    anyhow::ensure!(
        !config.summarizer_model.trim().is_empty(),
        "choose a summarizer model in Recall settings"
    );
    if rebuild {
        return rebuild_chat(key, chat, config).await;
    }
    let plans = pending_chunks(
        chat,
        config.chunk_target_tokens.clamp(1_000, 100_000),
        false,
    )?;
    let mut result = IndexResult::default();
    for messages in plans {
        let original_tokens: usize = messages.iter().map(message_tokens).sum();
        let source = format_messages(&messages, 200_000);
        let response = summarize(
            key,
            &config.summarizer_model,
            "Summarize this conversation chunk as a historical index. Preserve important facts, decisions, conclusions, unresolved questions, projects, people and entities. Return JSON only: {\"summary\":\"concise but specific summary\",\"keywords\":[\"3 to 10 useful retrieval tags\"]}.",
            &source,
        )
        .await?;
        let now = Utc::now().to_rfc3339();
        let first = messages.first().ok_or_else(|| anyhow!("empty chunk"))?;
        let last = messages.last().ok_or_else(|| anyhow!("empty chunk"))?;
        connection()?.execute(
            "INSERT OR IGNORE INTO conversation_chunks (conversation_id,start_message_id,end_message_id,summary,keywords,original_tokens,summarizer_model,created_at,updated_at,prompt_tokens,completion_tokens,cost) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?8,?9,?10,?11)",
            params![chat.id.to_string(), first.id.to_string(), last.id.to_string(), truncate(&response.payload.summary, MAX_SUMMARY_CHARS), serde_json::to_string(&normalize_keywords(response.payload.keywords.clone()))?, original_tokens as i64, config.summarizer_model, now, response.usage.prompt_tokens as i64, response.usage.completion_tokens as i64, response.cost],
        )?;
        result.chunks_created += 1;
        accumulate(&mut result, &response);
    }
    let chunks = chunks_for(&chat.id.to_string())?;
    let old = overview(&chat.id.to_string())?;
    let old_count = old.as_ref().map_or(0, |overview| overview.chunk_count);
    if chunks.len() > old_count {
        let additions = &chunks[old_count..];
        let source = json!({"previous_overview":old.as_ref().map(|o| &o.summary),"new_chunk_summaries":additions}).to_string();
        let response = summarize(
            key,
            &config.summarizer_model,
            "Incrementally update a compact conversation overview from the previous overview and only the new chunk summaries. Focus on main topics, facts, decisions, conclusions, unresolved questions, projects, people, and entities. Return JSON only: {\"summary\":\"overview\",\"keywords\":[\"3 to 10 retrieval tags\"]}.",
            &source,
        ).await?;
        save_overview(chat, chunks.len(), config, &response)?;
        accumulate(&mut result, &response);
    }
    Ok(result)
}

async fn rebuild_chat(key: &str, chat: &Chat, config: &RecallConfig) -> Result<IndexResult> {
    let target = config.chunk_target_tokens.clamp(1_000, 100_000);
    let mut plans = Vec::new();
    let mut current = Vec::new();
    let mut tokens = 0;
    for message in &chat.messages {
        tokens += message_tokens(message);
        current.push(message.clone());
        if tokens >= target {
            plans.push(std::mem::take(&mut current));
            tokens = 0;
        }
    }
    if !current.is_empty() {
        plans.push(current);
    }
    anyhow::ensure!(!plans.is_empty(), "conversation has no messages to index");
    let mut staged = Vec::new();
    let mut total = IndexResult::default();
    for messages in plans {
        let response = summarize(key, &config.summarizer_model, "Summarize this conversation chunk as a historical index. Preserve important facts, decisions, conclusions, unresolved questions, projects, people and entities. Return JSON only: {\"summary\":\"concise but specific summary\",\"keywords\":[\"3 to 10 useful retrieval tags\"]}.", &format_messages(&messages, 200_000)).await?;
        accumulate(&mut total, &response);
        staged.push((messages, response));
    }
    let overview_source = serde_json::to_string(
        &staged
            .iter()
            .map(|(_, result)| &result.payload.summary)
            .collect::<Vec<_>>(),
    )?;
    let overview_result = summarize(key, &config.summarizer_model, "Create a compact conversation overview from these chunk summaries. Focus on main topics, facts, decisions, conclusions, unresolved questions, projects, people, and entities. Return JSON only: {\"summary\":\"overview\",\"keywords\":[\"3 to 10 retrieval tags\"]}.", &overview_source).await?;
    accumulate(&mut total, &overview_result);
    let now = Utc::now().to_rfc3339();
    let mut db = connection()?;
    let transaction = db.transaction()?;
    transaction.execute(
        "DELETE FROM conversation_chunks WHERE conversation_id=?1",
        [chat.id.to_string()],
    )?;
    transaction.execute(
        "DELETE FROM conversation_overviews WHERE conversation_id=?1",
        [chat.id.to_string()],
    )?;
    for (messages, response) in &staged {
        let first = messages.first().context("empty staged chunk")?;
        let last = messages.last().context("empty staged chunk")?;
        let original_tokens: usize = messages.iter().map(message_tokens).sum();
        transaction.execute("INSERT INTO conversation_chunks (conversation_id,start_message_id,end_message_id,summary,keywords,original_tokens,summarizer_model,created_at,updated_at,prompt_tokens,completion_tokens,cost) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?8,?9,?10,?11)", params![chat.id.to_string(),first.id.to_string(),last.id.to_string(),truncate(&response.payload.summary,MAX_SUMMARY_CHARS),serde_json::to_string(&normalize_keywords(response.payload.keywords.clone()))?,original_tokens as i64,config.summarizer_model,now,response.usage.prompt_tokens as i64,response.usage.completion_tokens as i64,response.cost])?;
    }
    transaction.execute("INSERT INTO conversation_overviews (conversation_id,title,summary,keywords,chunk_count,summarizer_model,created_at,updated_at,prompt_tokens,completion_tokens,cost) VALUES (?1,?2,?3,?4,?5,?6,?7,?7,?8,?9,?10)", params![chat.id.to_string(),chat.title,truncate(&overview_result.payload.summary,MAX_SUMMARY_CHARS),serde_json::to_string(&normalize_keywords(overview_result.payload.keywords.clone()))?,staged.len() as i64,config.summarizer_model,now,overview_result.usage.prompt_tokens as i64,overview_result.usage.completion_tokens as i64,overview_result.cost])?;
    transaction.commit()?;
    total.chunks_created = staged.len();
    Ok(total)
}

fn accumulate(total: &mut IndexResult, result: &ModelResult) {
    if let Some(quota) = result.usage.codex {
        total.codex.get_or_insert_default().add(quota);
    }
    total.prompt_tokens += result.usage.prompt_tokens;
    total.completion_tokens += result.usage.completion_tokens;
    if let Some(cost) = result.cost {
        total.cost = Some(total.cost.unwrap_or(0.0) + cost);
    }
}

async fn summarize(key: &str, model: &str, instruction: &str, source: &str) -> Result<ModelResult> {
    let (content, usage) = crate::provider::structured_completion(
        key,
        model,
        instruction,
        source,
        "RECA Recall Indexer",
    )
    .await
    .map_err(|e| anyhow!(e))?;
    let mut payload: SummaryPayload = serde_json::from_str(
        content
            .trim()
            .trim_start_matches("```json")
            .trim_end_matches("```")
            .trim(),
    )
    .context("summarizer returned invalid JSON")?;
    anyhow::ensure!(
        !payload.summary.trim().is_empty(),
        "summarizer returned an empty summary"
    );
    payload.keywords = normalize_keywords(payload.keywords);
    anyhow::ensure!(
        (3..=10).contains(&payload.keywords.len()),
        "summarizer must return 3–10 unique keywords"
    );
    Ok(ModelResult {
        payload,
        cost: if usage.codex.is_some() {
            None
        } else {
            Some(usage.cost)
        },
        usage,
    })
}

pub async fn compact_context(
    key: &str,
    model: &str,
    previous: &str,
    messages: &[Value],
) -> Result<(String, IndexResult)> {
    let source =
        json!({"previous_compact_context":previous,"new_older_messages":messages}).to_string();
    let result = summarize(
        key,
        model,
        "Incrementally compact conversation context. Preserve decisions, constraints, user preferences, unresolved work, important facts, and identifiers. Return JSON only: {\"summary\":\"dense compact context\",\"keywords\":[\"3 to 10 tags\"]}.",
        &truncate(&source, 80_000),
    ).await?;
    let mut usage = IndexResult::default();
    accumulate(&mut usage, &result);
    Ok((truncate(&result.payload.summary, MAX_SUMMARY_CHARS), usage))
}

fn save_overview(
    chat: &Chat,
    count: usize,
    config: &RecallConfig,
    result: &ModelResult,
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    connection()?.execute(
        "INSERT INTO conversation_overviews (conversation_id,title,summary,keywords,chunk_count,summarizer_model,created_at,updated_at,prompt_tokens,completion_tokens,cost) VALUES (?1,?2,?3,?4,?5,?6,?7,?7,?8,?9,?10) ON CONFLICT(conversation_id) DO UPDATE SET title=excluded.title,summary=excluded.summary,keywords=excluded.keywords,chunk_count=excluded.chunk_count,summarizer_model=excluded.summarizer_model,updated_at=excluded.updated_at,prompt_tokens=conversation_overviews.prompt_tokens+excluded.prompt_tokens,completion_tokens=conversation_overviews.completion_tokens+excluded.completion_tokens,cost=COALESCE(conversation_overviews.cost,0)+COALESCE(excluded.cost,0)",
        params![chat.id.to_string(), chat.title, truncate(&result.payload.summary, MAX_SUMMARY_CHARS), serde_json::to_string(&normalize_keywords(result.payload.keywords.clone()))?, count as i64, config.summarizer_model, now, result.usage.prompt_tokens as i64, result.usage.completion_tokens as i64, result.cost],
    )?;
    Ok(())
}

fn normalize_keywords(mut keywords: Vec<String>) -> Vec<String> {
    keywords = keywords
        .into_iter()
        .map(|v| v.trim().to_lowercase())
        .filter(|v| !v.is_empty())
        .collect();
    keywords.sort();
    keywords.dedup();
    keywords.truncate(10);
    keywords
}

fn truncate(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn format_messages(messages: &[Message], max_chars: usize) -> String {
    let mut result = String::new();
    for message in messages {
        let role = if message.role == Role::User {
            "user"
        } else {
            "assistant"
        };
        let attached = message
            .attachments
            .iter()
            .map(|item| format!("{} ({})", item.name, item.mime_type))
            .collect::<Vec<_>>()
            .join(", ");
        let line = format!(
            "[{}] {role}: {}{}\n",
            message.id,
            message.body,
            if attached.is_empty() {
                String::new()
            } else {
                format!("\nAttachments: {attached}")
            }
        );
        if result.len() + line.len() > max_chars {
            break;
        }
        result.push_str(&line);
    }
    result
}

pub fn chunks_for(conversation_id: &str) -> Result<Vec<ChunkSummary>> {
    let db = connection()?;
    let mut statement = db.prepare("SELECT conversation_id,start_message_id,end_message_id,summary,keywords,original_tokens,summarizer_model,updated_at FROM conversation_chunks WHERE conversation_id=?1 ORDER BY rowid")?;
    Ok(statement
        .query_map([conversation_id], |row| {
            Ok(ChunkSummary {
                conversation_id: row.get(0)?,
                start_message_id: row.get(1)?,
                end_message_id: row.get(2)?,
                summary: row.get(3)?,
                keywords: serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or_default(),
                original_tokens: row.get::<_, i64>(5)? as usize,
                summarizer_model: row.get(6)?,
                updated_at: row.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn overview(conversation_id: &str) -> Result<Option<ConversationOverview>> {
    overview_with(&connection()?, conversation_id)
}

fn overview_with(db: &Connection, conversation_id: &str) -> Result<Option<ConversationOverview>> {
    db.query_row("SELECT conversation_id,title,summary,keywords,chunk_count,summarizer_model,updated_at FROM conversation_overviews WHERE conversation_id=?1", [conversation_id], |row| Ok(ConversationOverview { conversation_id: row.get(0)?, title: row.get(1)?, summary: row.get(2)?, keywords: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or_default(), chunk_count: row.get::<_,i64>(4)? as usize, summarizer_model: row.get(5)?, updated_at: row.get(6)? })).optional().map_err(Into::into)
}

#[derive(Debug)]
struct Candidate {
    chat: Chat,
    score: usize,
}

fn normalized_terms(value: &str) -> Vec<String> {
    value
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .map(str::to_owned)
        .collect()
}

fn lexical_score(title: &str, keywords: &[String], query: &str) -> usize {
    let terms = normalized_terms(query);
    let title_terms = normalized_terms(title);
    let keyword_terms = keywords
        .iter()
        .flat_map(|word| normalized_terms(word))
        .collect::<Vec<_>>();
    terms
        .iter()
        .map(|query| {
            let title_match = title_terms
                .iter()
                .any(|term| term.contains(query) || query.contains(term));
            let keyword_match = keyword_terms
                .iter()
                .any(|term| term.contains(query) || query.contains(term));
            usize::from(title_match) * 5
                + usize::from(keyword_match) * 3
                + usize::from(title_match || keyword_match)
        })
        .sum()
}

fn chats_from(dir: &Path) -> Result<Vec<Chat>> {
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut chats = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().and_then(|value| value.to_str()) == Some("json")
            && let Ok(chat) = serde_json::from_slice(&std::fs::read(path)?)
        {
            chats.push(chat);
        }
    }
    Ok(chats)
}

fn candidate_chats(query: &str, limit: usize) -> Result<Vec<Candidate>> {
    let dir = dirs::data_local_dir()
        .context("no user data directory")?
        .join("reca/conversations");
    candidate_chats_from(&dir, query, limit)
}

fn candidate_chats_from(dir: &Path, query: &str, limit: usize) -> Result<Vec<Candidate>> {
    let mut candidates = chats_from(dir)?
        .into_iter()
        .filter_map(|chat| {
            let score = lexical_score(&chat.title, &chat.search_keywords, query);
            (query.trim().is_empty() || score > 0).then_some(Candidate { chat, score })
        })
        .collect::<Vec<_>>();
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.score));
    candidates.truncate(limit.min(25));
    Ok(candidates)
}

fn summary_is_fresh(chat: &Chat, chunks: &[ChunkSummary]) -> bool {
    match (chat.messages.last(), chunks.last()) {
        (Some(message), Some(chunk)) => message.id.to_string() == chunk.end_message_id,
        (None, _) => true,
        _ => false,
    }
}

/// Populate cached overview state for every loaded chat with a single database
/// open and query. Startup used to perform two opens plus schema checks per chat.
pub fn load_cached_summaries(chats: &mut [Chat]) -> Result<()> {
    let db = connection()?;
    let mut statement = db.prepare(
        "SELECT o.conversation_id,o.summary,c.end_message_id
         FROM conversation_overviews o
         LEFT JOIN conversation_chunks c ON c.rowid=(
           SELECT MAX(last.rowid) FROM conversation_chunks last
           WHERE last.conversation_id=o.conversation_id
         )",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                (row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?),
            ))
        })?
        .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?;
    for chat in chats {
        let Some((summary, last_end)) = rows.get(&chat.id.to_string()) else {
            chat.summary_status = crate::app::SummaryStatus::Missing;
            chat.cached_summary = None;
            continue;
        };
        let fresh = chat
            .messages
            .last()
            .is_none_or(|message| Some(message.id.to_string()) == *last_end);
        chat.summary_status = if fresh {
            crate::app::SummaryStatus::Fresh
        } else {
            crate::app::SummaryStatus::Stale
        };
        chat.cached_summary = Some(summary.clone());
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum SummaryCacheAction {
    Reuse,
    Generate,
}

fn summary_cache_action(
    chat: &Chat,
    chunks: &[ChunkSummary],
    has_overview: bool,
) -> SummaryCacheAction {
    if has_overview && summary_is_fresh(chat, chunks) {
        SummaryCacheAction::Reuse
    } else {
        SummaryCacheAction::Generate
    }
}

fn candidate_json(candidate: &Candidate) -> Result<Value> {
    let overview = overview(&candidate.chat.id.to_string())?;
    let chunks = chunks_for(&candidate.chat.id.to_string())?;
    let fresh = (overview.is_some() && summary_is_fresh(&candidate.chat, &chunks))
        || (candidate.chat.summary_status == crate::app::SummaryStatus::Fresh
            && candidate.chat.cached_summary.is_some());
    let summary = overview
        .as_ref()
        .map(|item| item.summary.clone())
        .or_else(|| candidate.chat.cached_summary.clone());
    Ok(json!({
        "conversation_id": candidate.chat.id,
        "title": candidate.chat.title,
        "keywords": candidate.chat.search_keywords,
        "score": candidate.score,
        "summary_status": if fresh { "fresh" } else if summary.is_some() { "stale" } else { "missing" },
        "summary": if fresh { summary } else { None::<String> },
    }))
}

pub fn search(query: &str, limit: usize) -> Result<Value> {
    let results = candidate_chats(query, limit)?
        .iter()
        .map(candidate_json)
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"query":query,"results":results,"compact":true}))
}

pub async fn search_lazy(
    key: &str,
    query: &str,
    limit: usize,
    config: &RecallConfig,
) -> Result<Value> {
    let mut candidates = candidate_chats(query, limit)?;
    let mut usage = IndexResult::default();
    let mut summary_cache_hits = 0usize;
    if !candidates.is_empty() {
        anyhow::ensure!(
            !config.summarizer_model.trim().is_empty(),
            "choose a summarizer model in Recall settings"
        );
    }
    for candidate in &mut candidates {
        let chunks = chunks_for(&candidate.chat.id.to_string())?;
        let cached = overview(&candidate.chat.id.to_string())?;
        let persisted_fresh = candidate.chat.summary_status == crate::app::SummaryStatus::Fresh
            && candidate.chat.cached_summary.is_some();
        if persisted_fresh
            || summary_cache_action(&candidate.chat, &chunks, cached.is_some())
                == SummaryCacheAction::Reuse
        {
            summary_cache_hits += 1;
        }
        if !persisted_fresh
            && summary_cache_action(&candidate.chat, &chunks, cached.is_some())
                == SummaryCacheAction::Generate
        {
            let generated = rebuild_chat(key, &candidate.chat, config).await?;
            usage.prompt_tokens += generated.prompt_tokens;
            usage.completion_tokens += generated.completion_tokens;
            if let Some(cost) = generated.cost {
                usage.cost = Some(usage.cost.unwrap_or(0.0) + cost);
            }
            if let Some(item) = overview(&candidate.chat.id.to_string())? {
                candidate.chat.cached_summary = Some(item.summary);
                candidate.chat.summary_status = crate::app::SummaryStatus::Fresh;
                persist_recall_metadata(&candidate.chat)?;
            }
        }
    }
    let results = candidates
        .iter()
        .map(candidate_json)
        .collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"query":query,"results":results,"compact":true,"summary_cache_hits":summary_cache_hits,"aux_usage":{
            "prompt_tokens":usage.prompt_tokens,"completion_tokens":usage.completion_tokens,
            "total_tokens":usage.prompt_tokens + usage.completion_tokens,"cost":usage.cost.unwrap_or(0.0)
        }}),
    )
}

fn persist_recall_metadata(chat: &Chat) -> Result<()> {
    let path = dirs::data_local_dir()
        .context("no user data directory")?
        .join("reca/conversations")
        .join(format!("{}.json", chat.id));
    let mut stored = chat.clone();
    stored.api_messages = crate::app::sanitize_api_messages(stored.api_messages);
    std::fs::write(path, serde_json::to_vec_pretty(&stored)?)?;
    Ok(())
}

fn load_chat(conversation_id: &str) -> Result<Chat> {
    let id = Uuid::parse_str(conversation_id).context("invalid conversation ID")?;
    let path = dirs::data_local_dir()
        .context("no user data directory")?
        .join("reca/conversations")
        .join(format!("{id}.json"));
    serde_json::from_slice(
        &std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?,
    )
    .context("parsing conversation")
}

pub fn search_messages(conversation_id: &str, query: &str, limit: usize) -> Result<Value> {
    let chat = load_chat(conversation_id)?;
    let terms = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut matches = chat.messages.iter().filter_map(|message| {
        let lower = format!(
            "{} {}",
            message.body,
            message
                .attachments
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        )
        .to_lowercase();
        let score = terms.iter().filter(|term| lower.contains(term.as_str())).count();
        (score > 0).then(|| (score, json!({"message_id":message.id,"role":message.role,"excerpt":truncate(&message.body, 1200)})))
    }).collect::<Vec<_>>();
    matches.sort_by_key(|item| std::cmp::Reverse(item.0));
    Ok(
        json!({"conversation_id":conversation_id,"results":matches.into_iter().take(limit.min(25)).map(|(_,v)|v).collect::<Vec<_>>() }),
    )
}

pub fn read_range(conversation_id: &str, start: &str, end: &str) -> Result<Value> {
    let chat = load_chat(conversation_id)?;
    let start_id = Uuid::parse_str(start).context("invalid start message ID")?;
    let end_id = Uuid::parse_str(end).context("invalid end message ID")?;
    let first = chat
        .messages
        .iter()
        .position(|m| m.id == start_id)
        .context("start message not found")?;
    let last = chat
        .messages
        .iter()
        .position(|m| m.id == end_id)
        .context("end message not found")?;
    anyhow::ensure!(first <= last, "start message must precede end message");
    anyhow::ensure!(last - first < 50, "range exceeds the 50-message limit");
    let mut chars = 0;
    let mut messages = Vec::new();
    for message in &chat.messages[first..=last] {
        let remaining = MAX_RAW_MESSAGE_CHARS.saturating_sub(chars);
        if remaining == 0 {
            break;
        }
        let body = truncate(&message.body, remaining);
        chars += body.chars().count();
        messages.push(json!({"message_id":message.id,"role":message.role,"body":body}));
    }
    Ok(
        json!({"conversation_id":conversation_id,"messages":messages,"truncated":chars >= MAX_RAW_MESSAGE_CHARS}),
    )
}

pub fn clear_conversation(conversation_id: &str) -> Result<()> {
    let mut db = connection()?;
    let transaction = db.transaction()?;
    transaction.execute(
        "DELETE FROM conversation_chunks WHERE conversation_id=?1",
        [conversation_id],
    )?;
    transaction.execute(
        "DELETE FROM conversation_overviews WHERE conversation_id=?1",
        [conversation_id],
    )?;
    transaction.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn message(body: &str) -> Message {
        Message {
            id: Uuid::new_v4(),
            role: Role::User,
            body: body.into(),
            usage: None,
            tools: vec![],
            response_parts: vec![],
            reasoning: String::new(),
            attachments: vec![],
            handled_by_model: None,
            used_multimedia_fallback: false,
            response_time_ms: None,
        }
    }
    #[test]
    fn token_estimate_and_chunking_use_content_size() {
        let mut chat = crate::app::App::default().chat().clone();
        chat.messages = vec![message(&"a".repeat(4200)), message(&"b".repeat(4200))];
        let chunks = pending_chunks(&chat, 1000, true).unwrap();
        assert_eq!(chunks.len(), 2);
    }
    #[test]
    fn keywords_are_bounded_and_deduplicated() {
        assert_eq!(
            normalize_keywords(vec!["Rust".into(), "rust".into(), " TUI ".into()]),
            vec!["rust", "tui"]
        );
    }
    #[test]
    fn partial_keyword_matching_ignores_unmatched_extra_terms() {
        let score = lexical_score(
            "Reca project semantics",
            &[
                "reca".into(),
                "rust".into(),
                "project".into(),
                "memory".into(),
                "architecture".into(),
            ],
            "cranky rust project reca",
        );
        assert!(score >= 15);
        assert_eq!(
            score,
            lexical_score(
                "Reca project semantics",
                &["reca".into(), "rust".into(), "project".into()],
                "cranky rust project reca"
            )
        );
    }
    #[test]
    fn title_matches_rank_above_keyword_only_matches() {
        let title = lexical_score("Rust architecture", &[], "rust");
        let keyword = lexical_score("Unrelated", &["rust".into()], "rust");
        assert!(title > keyword);
    }
    fn chunk_ending_at(message: &Message) -> ChunkSummary {
        ChunkSummary {
            conversation_id: "test".into(),
            start_message_id: message.id.to_string(),
            end_message_id: message.id.to_string(),
            summary: "cached".into(),
            keywords: vec![],
            original_tokens: 1,
            summarizer_model: "cheap".into(),
            updated_at: Utc::now().to_rfc3339(),
        }
    }
    #[test]
    fn lazy_summary_generation_for_missing_cache() {
        let mut chat = crate::app::App::default().chat().clone();
        chat.messages.push(message("hello"));
        assert_eq!(
            summary_cache_action(&chat, &[], false),
            SummaryCacheAction::Generate
        );
    }
    #[test]
    fn cached_summary_is_reused_while_fresh() {
        let mut chat = crate::app::App::default().chat().clone();
        chat.messages.push(message("hello"));
        let chunks = vec![chunk_ending_at(chat.messages.last().unwrap())];
        assert_eq!(
            summary_cache_action(&chat, &chunks, true),
            SummaryCacheAction::Reuse
        );
    }
    #[test]
    fn stale_summary_is_refreshed_after_conversation_grows() {
        let mut chat = crate::app::App::default().chat().clone();
        let old = message("old");
        let chunk = chunk_ending_at(&old);
        chat.messages.push(old);
        chat.messages.push(message("new"));
        assert_eq!(
            summary_cache_action(&chat, &[chunk], true),
            SummaryCacheAction::Generate
        );
    }
}
