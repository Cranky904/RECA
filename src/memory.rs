use crate::memory_retrieval::{self, RankedMemory, RetrievalContext};
use anyhow::{Context, Result};
use chrono::{Duration, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

const SELECT_COLUMNS: &str = "id,content,scope,scope_key,memory_type,confidence,importance,status,created_at,updated_at,last_accessed_at,expires_at,retrieval_count,reinforcement_count,pinned,keywords,entities,preset_id,superseded_by,origin";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryType {
    Preference,
    Fact,
    ProjectFact,
    Decision,
    Procedure,
    Event,
    Relationship,
    TemporaryContext,
}
impl MemoryType {
    pub fn parse(value: &str) -> Option<Self> {
        Some(
            match value
                .trim()
                .to_lowercase()
                .replace([' ', '-'], "_")
                .as_str()
            {
                "preference" => Self::Preference,
                "fact" => Self::Fact,
                "project_fact" | "project" => Self::ProjectFact,
                "decision" => Self::Decision,
                "procedure" | "workflow" => Self::Procedure,
                "event" => Self::Event,
                "relationship" => Self::Relationship,
                "temporary_context" | "temporary" | "context" => Self::TemporaryContext,
                _ => return None,
            },
        )
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Preference => "preference",
            Self::Fact => "fact",
            Self::ProjectFact => "project_fact",
            Self::Decision => "decision",
            Self::Procedure => "procedure",
            Self::Event => "event",
            Self::Relationship => "relationship",
            Self::TemporaryContext => "temporary_context",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Global,
    Project,
    Conversation,
}
impl MemoryScope {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value.trim().to_lowercase().as_str() {
            "global" => Self::Global,
            "project" | "workspace" | "topic" => Self::Project,
            "conversation" | "chat" => Self::Conversation,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
            Self::Conversation => "conversation",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: String,
    pub content: String,
    pub scope: String,
    /// Project path for project scope, conversation ID for conversation scope.
    pub workspace: Option<String>,
    pub kind: String,
    pub confidence: f64,
    pub importance: i64,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub last_accessed_at: Option<String>,
    pub expires_at: Option<String>,
    pub retrieval_count: u64,
    pub reinforcement_count: u64,
    pub pinned: bool,
    pub source_chat_id: Option<String>,
    pub source_conversation_ids: Vec<String>,
    pub source_message_ids: Vec<String>,
    pub preset_id: Option<String>,
    pub keywords: Vec<String>,
    pub entities: Vec<String>,
    pub superseded_by: Option<String>,
    pub origin: String,
    /// Cosmetic, model-generated data. Kept outside the canonical memory row.
    #[serde(default)]
    pub generated: MemoryGeneratedMetadata,
    /// Persisted coordinates in the memory map's world space.
    #[serde(default)]
    pub map: MemoryMapState,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryGeneratedMetadata {
    pub short_title: String,
    pub emoji: String,
    pub related_ids: Vec<String>,
    pub model: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct MemoryMapState {
    pub x: i32,
    pub y: i32,
    pub manually_positioned: bool,
}

#[derive(Debug, Clone)]
pub struct MemoryCandidate {
    pub content: String,
    pub memory_type: MemoryType,
    pub scope: MemoryScope,
    pub scope_key: Option<String>,
    pub confidence: f64,
    pub importance: i64,
    pub keywords: Vec<String>,
    pub entities: Vec<String>,
    pub source_message_ids: Vec<String>,
    pub supersedes: Vec<String>,
    pub expires_in_days: Option<u32>,
    pub explicit_user_evidence: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct StoreResult {
    pub created: usize,
    pub reinforced: usize,
    pub superseded: usize,
    pub rejected_by_tombstone: usize,
    pub memory_ids: Vec<String>,
}

fn path() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("no user data directory")?
        .join("reca")
        .join("memory.sqlite3"))
}
fn connection() -> Result<Connection> {
    let path = path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?
    }
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    migrate(&db)?;
    Ok(db)
}

fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memories')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        create_schema(db)?;
        return Ok(());
    }
    let columns = column_names(db, "memories")?;
    if !columns.iter().any(|column| column == "confidence") {
        migrate_legacy(db, &columns)?;
    }
    create_schema(db)?;
    if !column_names(db, "memory_map_state")?
        .iter()
        .any(|column| column == "manually_positioned")
    {
        db.execute(
            "ALTER TABLE memory_map_state ADD COLUMN manually_positioned INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    db.execute_batch("PRAGMA user_version=3;")?;
    Ok(())
}

fn create_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS memories (
           id TEXT PRIMARY KEY, content TEXT NOT NULL,
           scope TEXT NOT NULL CHECK(scope IN ('global','project','conversation')),
           scope_key TEXT, memory_type TEXT NOT NULL,
           confidence REAL NOT NULL DEFAULT 0.75 CHECK(confidence BETWEEN 0 AND 1),
           importance INTEGER NOT NULL CHECK(importance BETWEEN 1 AND 10),
           status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','superseded','forgotten','expired')),
           created_at TEXT NOT NULL, updated_at TEXT NOT NULL, last_accessed_at TEXT,
           expires_at TEXT, retrieval_count INTEGER NOT NULL DEFAULT 0,
           reinforcement_count INTEGER NOT NULL DEFAULT 1, pinned INTEGER NOT NULL DEFAULT 0,
           keywords TEXT NOT NULL DEFAULT '[]', entities TEXT NOT NULL DEFAULT '[]',
           preset_id TEXT, superseded_by TEXT, origin TEXT NOT NULL DEFAULT 'manual'
         );
         CREATE TABLE IF NOT EXISTS memory_sources (
           memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
           conversation_id TEXT NOT NULL, message_id TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL,
           PRIMARY KEY(memory_id,conversation_id,message_id)
         );
         CREATE TABLE IF NOT EXISTS memory_tombstones (
           id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, content TEXT NOT NULL, preset_id TEXT,
           scope TEXT NOT NULL, scope_key TEXT, forgotten_at TEXT NOT NULL, source_memory_id TEXT
         );
         CREATE TABLE IF NOT EXISTS memory_extraction_log (
           preset_id TEXT NOT NULL, conversation_id TEXT NOT NULL, message_id TEXT NOT NULL,
           extracted_at TEXT NOT NULL, PRIMARY KEY(preset_id,conversation_id,message_id)
         );
         CREATE TABLE IF NOT EXISTS memory_metadata (
           memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
           short_title TEXT NOT NULL, emoji TEXT NOT NULL,
           related_ids TEXT NOT NULL DEFAULT '[]', model TEXT NOT NULL DEFAULT '',
           updated_at TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS memory_map_state (
           memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
           x INTEGER NOT NULL, y INTEGER NOT NULL, updated_at TEXT NOT NULL,
           manually_positioned INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS memories_active_scope ON memories(preset_id,status,scope,scope_key,importance);
         CREATE INDEX IF NOT EXISTS memory_sources_conversation ON memory_sources(conversation_id,message_id);
         CREATE INDEX IF NOT EXISTS memory_tombstones_lookup ON memory_tombstones(preset_id,scope,scope_key);
         PRAGMA user_version=3;",
    )?;
    Ok(())
}

fn migrate_legacy(db: &Connection, columns: &[String]) -> Result<()> {
    let preset = if columns.iter().any(|column| column == "preset_id") {
        "preset_id"
    } else {
        "NULL"
    };
    let keywords = if columns.iter().any(|column| column == "keywords") {
        "keywords"
    } else {
        "'[]'"
    };
    db.execute_batch(
        "ALTER TABLE memories RENAME TO memories_legacy;
         CREATE TABLE memories (
           id TEXT PRIMARY KEY, content TEXT NOT NULL,
           scope TEXT NOT NULL CHECK(scope IN ('global','project','conversation')),
           scope_key TEXT, memory_type TEXT NOT NULL,
           confidence REAL NOT NULL DEFAULT 0.75 CHECK(confidence BETWEEN 0 AND 1),
           importance INTEGER NOT NULL CHECK(importance BETWEEN 1 AND 10),
           status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','superseded','forgotten','expired')),
           created_at TEXT NOT NULL, updated_at TEXT NOT NULL, last_accessed_at TEXT,
           expires_at TEXT, retrieval_count INTEGER NOT NULL DEFAULT 0,
           reinforcement_count INTEGER NOT NULL DEFAULT 1, pinned INTEGER NOT NULL DEFAULT 0,
           keywords TEXT NOT NULL DEFAULT '[]', entities TEXT NOT NULL DEFAULT '[]',
           preset_id TEXT, superseded_by TEXT, origin TEXT NOT NULL DEFAULT 'migrated'
         );",
    )?;
    db.execute(
        &format!("INSERT INTO memories (id,content,scope,scope_key,memory_type,confidence,importance,status,created_at,updated_at,keywords,preset_id,origin) SELECT id,content,CASE WHEN scope='workspace' THEN 'project' ELSE 'global' END,workspace,kind,0.75,importance,'active',created_at,updated_at,{keywords},{preset},'migrated' FROM memories_legacy"),
        [],
    )?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS memory_sources (memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE, conversation_id TEXT NOT NULL, message_id TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL, PRIMARY KEY(memory_id,conversation_id,message_id));")?;
    if columns.iter().any(|column| column == "source_chat_id") {
        db.execute("INSERT OR IGNORE INTO memory_sources(memory_id,conversation_id,message_id,created_at) SELECT id,source_chat_id,'',created_at FROM memories_legacy WHERE source_chat_id IS NOT NULL AND source_chat_id != ''", [])?;
    }
    db.execute_batch("DROP TABLE memories_legacy;")?;
    Ok(())
}

fn column_names(db: &Connection, table: &str) -> Result<Vec<String>> {
    let mut statement = db.prepare(&format!("PRAGMA table_info({table})"))?;
    Ok(statement
        .query_map([], |row| row.get(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

#[allow(clippy::too_many_arguments)]
pub fn add(
    content: &str,
    scope: &str,
    workspace: Option<&str>,
    kind: &str,
    importance: i64,
    source: Option<&str>,
    preset_id: &str,
    keywords: &[String],
) -> Result<Memory> {
    anyhow::ensure!(
        source.is_some_and(|id| !id.trim().is_empty()),
        "new memories require a source conversation ID"
    );
    let parsed_scope = MemoryScope::parse(scope).context("invalid memory scope")?;
    let candidate = MemoryCandidate {
        content: content.to_owned(),
        memory_type: MemoryType::parse(kind).unwrap_or(MemoryType::Fact),
        scope: parsed_scope,
        scope_key: match parsed_scope {
            MemoryScope::Global => None,
            MemoryScope::Project => workspace.map(str::to_owned),
            MemoryScope::Conversation => source.map(str::to_owned),
        },
        confidence: 1.0,
        importance,
        keywords: keywords.to_vec(),
        entities: vec![],
        source_message_ids: vec![],
        supersedes: vec![],
        expires_in_days: None,
        explicit_user_evidence: true,
    };
    let db = connection()?;
    let id = store_candidate_with(&db, &candidate, source, preset_id, "manual")?.0;
    get_with(&db, &id, preset_id)?.context("saved memory disappeared")
}

#[allow(clippy::too_many_arguments)]
pub fn update(
    id: &str,
    preset_id: &str,
    content: &str,
    scope: &str,
    workspace: Option<&str>,
    kind: &str,
    importance: i64,
    keywords: &[String],
) -> Result<Option<Memory>> {
    validate(content, scope, importance)?;
    let now = Utc::now().to_rfc3339();
    let parsed_scope = MemoryScope::parse(scope).context("invalid memory scope")?;
    let memory_type = MemoryType::parse(kind).unwrap_or(MemoryType::Fact);
    connection()?.execute(
        "UPDATE memories SET content=?3,scope=?4,scope_key=?5,memory_type=?6,importance=?7,updated_at=?8,keywords=?9,confidence=MAX(confidence,0.95),status='active' WHERE id=?1 AND preset_id=?2",
        params![id,preset_id,content,parsed_scope.as_str(),scope_key(parsed_scope,workspace,None),memory_type.as_str(),importance,now,serde_json::to_string(&normalize_list(keywords.to_vec(),16))?],
    )?;
    get(id, preset_id)
}

pub fn delete(id: &str, preset_id: &str) -> Result<bool> {
    forget(id, preset_id)
}
pub fn forget(id: &str, preset_id: &str) -> Result<bool> {
    forget_with(&connection()?, id, preset_id)
}
fn forget_with(db: &Connection, id: &str, preset_id: &str) -> Result<bool> {
    let Some(memory) = get_with(db, id, preset_id)? else {
        return Ok(false);
    };
    let now = Utc::now().to_rfc3339();
    db.execute(
        "UPDATE memories SET status='forgotten',updated_at=?3 WHERE id=?1 AND preset_id=?2",
        params![id, preset_id, now],
    )?;
    db.execute("INSERT INTO memory_tombstones(id,fingerprint,content,preset_id,scope,scope_key,forgotten_at,source_memory_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![Uuid::new_v4().to_string(),fingerprint(&memory.content),memory.content,preset_id,memory.scope,memory.workspace,now,id])?;
    db.execute("DELETE FROM memory_metadata WHERE memory_id=?1", [id])?;
    db.execute("DELETE FROM memory_map_state WHERE memory_id=?1", [id])?;
    remove_relationship(db, id)?;
    Ok(true)
}

pub fn get(id: &str, preset_id: &str) -> Result<Option<Memory>> {
    let db = connection()?;
    prepare_ui_state_with(&db, preset_id)?;
    get_with(&db, id, preset_id)
}
pub fn inspect(id: &str, preset_id: &str) -> Result<Option<Memory>> {
    get(id, preset_id)
}
#[allow(clippy::too_many_arguments)]
pub fn correct(
    old_id: &str,
    preset_id: &str,
    content: &str,
    scope: &str,
    scope_key_value: Option<&str>,
    kind: &str,
    importance: i64,
    confidence: f64,
    keywords: &[String],
    conversation_id: &str,
    source_message_ids: &[String],
) -> Result<Option<Memory>> {
    anyhow::ensure!(
        !conversation_id.trim().is_empty(),
        "new memories require a source conversation ID"
    );
    let Some(old) = get(old_id, preset_id)? else {
        return Ok(None);
    };
    let parsed_scope = MemoryScope::parse(scope).context("invalid memory scope")?;
    let candidate = MemoryCandidate {
        content: content.into(),
        memory_type: MemoryType::parse(kind).unwrap_or(MemoryType::Fact),
        scope: parsed_scope,
        scope_key: match parsed_scope {
            MemoryScope::Global => None,
            MemoryScope::Project => scope_key_value.map(str::to_owned),
            MemoryScope::Conversation => Some(conversation_id.to_owned()),
        },
        confidence: confidence.clamp(0.0, 1.0),
        importance,
        keywords: keywords.to_vec(),
        entities: old.entities,
        source_message_ids: source_message_ids.to_vec(),
        supersedes: vec![old_id.into()],
        expires_in_days: None,
        explicit_user_evidence: true,
    };
    let db = connection()?;
    let (new_id, _) =
        store_candidate_with(&db, &candidate, Some(conversation_id), preset_id, "manual")?;
    if new_id != old_id {
        db.execute(
            "UPDATE memories SET status='superseded',superseded_by=?3,updated_at=?4 WHERE id=?1 AND preset_id=?2",
            params![old_id,preset_id,new_id,Utc::now().to_rfc3339()],
        )?;
    }
    get_with(&db, &new_id, preset_id)
}
fn get_with(db: &Connection, id: &str, preset_id: &str) -> Result<Option<Memory>> {
    let mut memory = db
        .query_row(
            &format!("SELECT {SELECT_COLUMNS} FROM memories WHERE id=?1 AND preset_id=?2"),
            params![id, preset_id],
            row,
        )
        .optional()?;
    if let Some(item) = memory.as_mut() {
        load_sources(db, item)?;
        load_ui_state(db, item)?;
    }
    Ok(memory)
}

pub fn retrieve(
    query: &str,
    project: Option<&str>,
    conversation_id: Option<&str>,
    preset_id: &str,
    limit: usize,
    work_mode: bool,
) -> Result<Vec<RankedMemory>> {
    retrieve_with(
        &connection()?,
        query,
        project,
        conversation_id,
        preset_id,
        limit,
        work_mode,
    )
}
fn retrieve_with(
    db: &Connection,
    query: &str,
    project: Option<&str>,
    conversation_id: Option<&str>,
    preset_id: &str,
    limit: usize,
    work_mode: bool,
) -> Result<Vec<RankedMemory>> {
    expire_stale(db)?;
    prepare_ui_state_with(db, preset_id)?;
    let now = Utc::now().to_rfc3339();
    let mut statement = db.prepare(&format!("SELECT {SELECT_COLUMNS} FROM memories WHERE preset_id=?1 AND status='active' AND (expires_at IS NULL OR expires_at>?2)"))?;
    let mut memories = statement
        .query_map(params![preset_id, now], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for memory in &mut memories {
        load_sources(db, memory)?;
        load_ui_state(db, memory)?;
    }
    Ok(memory_retrieval::rank(
        memories,
        &RetrievalContext {
            query,
            project,
            conversation_id,
            work_mode,
        },
        limit.min(100),
    ))
}

pub fn mark_retrieved(ids: &[String], preset_id: &str) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let db = connection()?;
    let now = Utc::now().to_rfc3339();
    for id in ids {
        db.execute("UPDATE memories SET retrieval_count=retrieval_count+1,last_accessed_at=?3 WHERE id=?1 AND preset_id=?2 AND status='active'", params![id,preset_id,now])?;
    }
    Ok(())
}

pub fn store_extracted(
    candidates: &[MemoryCandidate],
    conversation_id: &str,
    preset_id: &str,
    project: Option<&str>,
) -> Result<StoreResult> {
    anyhow::ensure!(
        !conversation_id.trim().is_empty(),
        "new memories require a source conversation ID"
    );
    let db = connection()?;
    store_extracted_with(&db, candidates, conversation_id, preset_id, project)
}

fn store_extracted_with(
    db: &Connection,
    candidates: &[MemoryCandidate],
    conversation_id: &str,
    preset_id: &str,
    project: Option<&str>,
) -> Result<StoreResult> {
    let mut result = StoreResult::default();
    for candidate in candidates {
        let mut candidate = candidate.clone();
        candidate.scope_key = match candidate.scope {
            MemoryScope::Global => None,
            MemoryScope::Project => project.map(str::to_owned).or(candidate.scope_key),
            MemoryScope::Conversation => Some(conversation_id.to_owned()),
        };
        let (id, disposition) = store_candidate_with(
            db,
            &candidate,
            Some(conversation_id),
            preset_id,
            "extracted",
        )?;
        match disposition.as_str() {
            "created" => result.created += 1,
            "reinforced" => result.reinforced += 1,
            "rejected" => result.rejected_by_tombstone += 1,
            _ => {}
        }
        if !id.is_empty() && !result.memory_ids.contains(&id) {
            result.memory_ids.push(id.clone());
        }
        for old in &candidate.supersedes {
            if old != &id && db.execute("UPDATE memories SET status='superseded',superseded_by=?3,updated_at=?4 WHERE id=?1 AND preset_id=?2 AND status='active'", params![old,preset_id,id,Utc::now().to_rfc3339()])? > 0 {
                result.superseded += 1;
            }
        }
    }
    Ok(result)
}

pub fn remember_explicit(
    candidate: &MemoryCandidate,
    conversation_id: &str,
    preset_id: &str,
    project: Option<&str>,
) -> Result<Memory> {
    anyhow::ensure!(
        !conversation_id.trim().is_empty(),
        "new memories require a source conversation ID"
    );
    let db = connection()?;
    let mut candidate = candidate.clone();
    candidate.explicit_user_evidence = true;
    candidate.scope_key = match candidate.scope {
        MemoryScope::Global => None,
        MemoryScope::Project => project.map(str::to_owned).or(candidate.scope_key),
        MemoryScope::Conversation => Some(conversation_id.to_owned()),
    };
    let (id, _) =
        store_candidate_with(&db, &candidate, Some(conversation_id), preset_id, "manual")?;
    get_with(&db, &id, preset_id)?.context("saved memory disappeared")
}

fn store_candidate_with(
    db: &Connection,
    candidate: &MemoryCandidate,
    conversation_id: Option<&str>,
    preset_id: &str,
    origin: &str,
) -> Result<(String, String)> {
    validate(
        &candidate.content,
        candidate.scope.as_str(),
        candidate.importance,
    )?;
    let resolved_scope_key = scope_key(
        candidate.scope,
        candidate.scope_key.as_deref(),
        conversation_id,
    );
    let existing = active_in_scope(
        db,
        preset_id,
        candidate.scope.as_str(),
        resolved_scope_key.as_deref(),
    )?;
    if let Some(mut same) = existing.into_iter().find(|memory| {
        !candidate.supersedes.contains(&memory.id)
            && (fingerprint(&memory.content) == fingerprint(&candidate.content)
                || memory_retrieval::equivalent(&memory.content, &candidate.content) >= 0.6)
    }) {
        let now = Utc::now().to_rfc3339();
        let confidence = 1.0 - (1.0 - same.confidence) * (1.0 - candidate.confidence * 0.5);
        same.keywords.extend(candidate.keywords.clone());
        same.entities.extend(candidate.entities.clone());
        db.execute("UPDATE memories SET confidence=?3,importance=MAX(importance,?4),updated_at=?5,reinforcement_count=reinforcement_count+1,keywords=?6,entities=?7,status='active' WHERE id=?1 AND preset_id=?2", params![same.id,preset_id,confidence,candidate.importance,now,serde_json::to_string(&normalize_list(same.keywords,16))?,serde_json::to_string(&normalize_list(same.entities,24))?])?;
        add_sources(db, &same.id, conversation_id, &candidate.source_message_ids)?;
        return Ok((same.id, "reinforced".into()));
    }
    if tombstoned(db, candidate, preset_id, resolved_scope_key.as_deref())?
        && !candidate.explicit_user_evidence
    {
        return Ok((String::new(), "rejected".into()));
    }
    let id = Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    let expires_at = candidate
        .expires_in_days
        .or((candidate.memory_type == MemoryType::TemporaryContext).then_some(14))
        .map(|days| (Utc::now() + Duration::days(days.clamp(1, 365) as i64)).to_rfc3339());
    db.execute("INSERT INTO memories(id,content,scope,scope_key,memory_type,confidence,importance,status,created_at,updated_at,expires_at,keywords,entities,preset_id,origin) VALUES(?1,?2,?3,?4,?5,?6,?7,'active',?8,?8,?9,?10,?11,?12,?13)", params![id,candidate.content.trim(),candidate.scope.as_str(),resolved_scope_key,candidate.memory_type.as_str(),candidate.confidence,candidate.importance,now,expires_at,serde_json::to_string(&normalize_list(candidate.keywords.clone(),16))?,serde_json::to_string(&normalize_list(candidate.entities.clone(),24))?,preset_id,origin])?;
    add_sources(db, &id, conversation_id, &candidate.source_message_ids)?;
    Ok((id, "created".into()))
}

fn active_in_scope(
    db: &Connection,
    preset_id: &str,
    scope: &str,
    scope_key: Option<&str>,
) -> Result<Vec<Memory>> {
    let mut statement=db.prepare(&format!("SELECT {SELECT_COLUMNS} FROM memories WHERE preset_id=?1 AND scope=?2 AND scope_key IS ?3 AND status='active'"))?;
    Ok(statement
        .query_map(params![preset_id, scope, scope_key], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}
fn tombstoned(
    db: &Connection,
    candidate: &MemoryCandidate,
    preset_id: &str,
    scope_key: Option<&str>,
) -> Result<bool> {
    let mut statement = db.prepare(
        "SELECT content FROM memory_tombstones WHERE preset_id=?1 AND scope=?2 AND scope_key IS ?3",
    )?;
    let contents = statement
        .query_map(
            params![preset_id, candidate.scope.as_str(), scope_key],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(contents.iter().any(|content| {
        fingerprint(content) == fingerprint(&candidate.content)
            || memory_retrieval::equivalent(content, &candidate.content) >= 0.6
    }))
}
fn add_sources(
    db: &Connection,
    memory_id: &str,
    conversation_id: Option<&str>,
    message_ids: &[String],
) -> Result<()> {
    let Some(conversation_id) = conversation_id.filter(|id| !id.is_empty()) else {
        return Ok(());
    };
    let now = Utc::now().to_rfc3339();
    if message_ids.is_empty() {
        db.execute("INSERT OR IGNORE INTO memory_sources(memory_id,conversation_id,message_id,created_at) VALUES(?1,?2,'',?3)",params![memory_id,conversation_id,now])?;
    } else {
        for message_id in message_ids {
            db.execute("INSERT OR IGNORE INTO memory_sources(memory_id,conversation_id,message_id,created_at) VALUES(?1,?2,?3,?4)",params![memory_id,conversation_id,message_id,now])?;
        }
    }
    Ok(())
}
fn load_sources(db: &Connection, memory: &mut Memory) -> Result<()> {
    let mut statement=db.prepare("SELECT conversation_id,message_id FROM memory_sources WHERE memory_id=?1 ORDER BY created_at")?;
    let rows = statement
        .query_map([&memory.id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    memory.source_conversation_ids = rows.iter().map(|row| row.0.clone()).collect();
    memory.source_conversation_ids.sort();
    memory.source_conversation_ids.dedup();
    memory.source_message_ids = rows
        .into_iter()
        .filter_map(|(_, message)| (!message.is_empty()).then_some(message))
        .collect();
    memory.source_chat_id = memory.source_conversation_ids.first().cloned();
    Ok(())
}

fn prepare_ui_state_with(db: &Connection, preset_id: &str) -> Result<()> {
    let mut statement = db.prepare(&format!(
        "SELECT {SELECT_COLUMNS} FROM memories WHERE preset_id=?1 AND status='active'"
    ))?;
    let memories = statement
        .query_map([preset_id], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if memories.is_empty() {
        return Ok(());
    }
    let now = Utc::now().to_rfc3339();
    for memory in &memories {
        db.execute(
            "INSERT OR IGNORE INTO memory_metadata(memory_id,short_title,emoji,related_ids,model,updated_at) VALUES(?1,?2,?3,'[]','',?4)",
            params![memory.id, fallback_title(&memory.content), fallback_emoji(&memory.kind), now],
        )?;
    }

    // Similarity is a durable fallback until the configured memory model supplies
    // better links. Model-authored and manually edited metadata is left untouched.
    for memory in &memories {
        let model: String = db.query_row(
            "SELECT model FROM memory_metadata WHERE memory_id=?1",
            [&memory.id],
            |row| row.get(0),
        )?;
        if model.is_empty() {
            let mut related = memories
                .iter()
                .filter(|other| other.id != memory.id)
                .map(|other| {
                    (
                        other.id.clone(),
                        memory_retrieval::equivalent(&memory.content, &other.content),
                    )
                })
                .filter(|(_, score)| *score >= 0.16)
                .collect::<Vec<_>>();
            related.sort_by(|a, b| b.1.total_cmp(&a.1));
            let ids = related
                .into_iter()
                .take(4)
                .map(|(id, _)| id)
                .collect::<Vec<_>>();
            db.execute(
                "UPDATE memory_metadata SET related_ids=?2,updated_at=?3 WHERE memory_id=?1",
                params![memory.id, serde_json::to_string(&ids)?, now],
            )?;
        }
    }

    // Positions use stable pseudo-random coordinates once, then remain persisted.
    // When a related memory already has a position, new nodes begin nearby.
    for memory in &memories {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM memory_map_state WHERE memory_id=?1)",
            [&memory.id],
            |row| row.get(0),
        )?;
        if exists {
            continue;
        }
        let related: Vec<String> = db
            .query_row(
                "SELECT related_ids FROM memory_metadata WHERE memory_id=?1",
                [&memory.id],
                |row| row.get::<_, String>(0),
            )
            .ok()
            .and_then(|value| serde_json::from_str(&value).ok())
            .unwrap_or_default();
        let anchor = related.iter().find_map(|id| {
            db.query_row(
                "SELECT x,y FROM memory_map_state WHERE memory_id=?1",
                [id],
                |row| Ok((row.get::<_, i32>(0)?, row.get::<_, i32>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        });
        let hash = stable_hash(&memory.id);
        let (x, y) = anchor.map_or_else(
            || {
                (
                    ((hash % 121) as i32) - 60,
                    (((hash / 127) % 61) as i32) - 30,
                )
            },
            |(x, y)| {
                (
                    x + ((hash % 19) as i32) - 9,
                    y + (((hash / 23) % 11) as i32) - 5,
                )
            },
        );
        db.execute(
            "INSERT INTO memory_map_state(memory_id,x,y,updated_at,manually_positioned) VALUES(?1,?2,?3,?4,0)",
            params![memory.id, x, y, now],
        )?;
    }
    normalize_map_positions_with(db, preset_id)?;
    Ok(())
}

pub fn all_active(preset_id: &str) -> Result<Vec<Memory>> {
    let db = connection()?;
    prepare_ui_state_with(&db, preset_id)?;
    let mut statement = db.prepare(&format!(
        "SELECT {SELECT_COLUMNS} FROM memories WHERE preset_id=?1 AND status='active' ORDER BY updated_at DESC"
    ))?;
    let mut memories = statement
        .query_map([preset_id], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for memory in &mut memories {
        load_sources(&db, memory)?;
        load_ui_state(&db, memory)?;
    }
    Ok(memories)
}

pub fn active_count(preset_id: &str) -> Result<usize> {
    let count = connection()?.query_row(
        "SELECT COUNT(*) FROM memories WHERE preset_id=?1 AND status='active'",
        [preset_id],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(count.max(0) as usize)
}

pub fn update_generated_metadata(
    id: &str,
    preset_id: &str,
    title: &str,
    emoji: &str,
    related_ids: &[String],
    model: &str,
) -> Result<bool> {
    let db = connection()?;
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM memories WHERE id=?1 AND preset_id=?2 AND status='active')",
        params![id, preset_id],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(false);
    }
    let allowed = all_active_ids(&db, preset_id)?;
    let previous: Vec<String> = db
        .query_row(
            "SELECT related_ids FROM memory_metadata WHERE memory_id=?1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default();
    let related = related_ids
        .iter()
        .filter(|candidate| candidate.as_str() != id && allowed.contains(candidate.as_str()))
        .take(6)
        .cloned()
        .collect::<Vec<_>>();
    db.execute(
        "INSERT INTO memory_metadata(memory_id,short_title,emoji,related_ids,model,updated_at) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(memory_id) DO UPDATE SET short_title=excluded.short_title,emoji=excluded.emoji,related_ids=excluded.related_ids,model=excluded.model,updated_at=excluded.updated_at",
        params![id, sanitize_title(title), sanitize_emoji(emoji), serde_json::to_string(&related)?, model, Utc::now().to_rfc3339()],
    )?;
    let can_reposition: bool = db
        .query_row(
            "SELECT manually_positioned=0 FROM memory_map_state WHERE memory_id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(false);
    if can_reposition
        && let Some((anchor_x, anchor_y)) = related.iter().find_map(|related_id| {
            db.query_row(
                "SELECT x,y FROM memory_map_state WHERE memory_id=?1",
                [related_id],
                |row| Ok((row.get::<_, i32>(0)?, row.get::<_, i32>(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        })
    {
        let hash = stable_hash(id);
        db.execute(
            "UPDATE memory_map_state SET x=?2,y=?3,updated_at=?4 WHERE memory_id=?1 AND manually_positioned=0",
            params![id, anchor_x + (hash % 15) as i32 - 7, anchor_y + ((hash / 17) % 9) as i32 - 4, Utc::now().to_rfc3339()],
        )?;
    }
    let affected = previous
        .into_iter()
        .chain(related.iter().cloned())
        .collect::<std::collections::HashSet<_>>();
    for other_id in affected {
        let Some(json) = db
            .query_row(
                "SELECT related_ids FROM memory_metadata WHERE memory_id=?1",
                [&other_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        else {
            continue;
        };
        let mut backlinks: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
        backlinks.retain(|candidate| candidate != id);
        if related.contains(&other_id) {
            backlinks.push(id.to_owned());
        }
        backlinks.sort();
        backlinks.dedup();
        backlinks.truncate(6);
        db.execute(
            "UPDATE memory_metadata SET related_ids=?2,updated_at=?3 WHERE memory_id=?1",
            params![
                other_id,
                serde_json::to_string(&backlinks)?,
                Utc::now().to_rfc3339()
            ],
        )?;
    }
    normalize_map_positions_with(&db, preset_id)?;
    Ok(true)
}

pub fn update_map_position(
    id: &str,
    preset_id: &str,
    x: i32,
    y: i32,
) -> Result<Option<MemoryMapState>> {
    let db = connection()?;
    let mut statement = db.prepare(
        "SELECT state.y FROM memory_map_state state JOIN memories memory ON memory.id=state.memory_id WHERE memory.preset_id=?1 AND memory.status='active' AND state.memory_id!=?2",
    )?;
    let occupied = statement
        .query_map(params![preset_id, id], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<i32>>>()?;
    let y = collision_free_map_y(y, &occupied);
    let changed = db.execute(
        "UPDATE memory_map_state SET x=?3,y=?4,updated_at=?5,manually_positioned=1 WHERE memory_id=?1 AND EXISTS(SELECT 1 FROM memories WHERE id=?1 AND preset_id=?2 AND status='active')",
        params![id, preset_id, x, y, Utc::now().to_rfc3339()],
    )?;
    Ok((changed > 0).then_some(MemoryMapState {
        x,
        y,
        manually_positioned: true,
    }))
}

pub fn mark_generated_metadata_stale(id: &str, preset_id: &str) -> Result<()> {
    connection()?.execute(
        "UPDATE memory_metadata SET model='',updated_at=?3 WHERE memory_id=?1 AND EXISTS(SELECT 1 FROM memories WHERE id=?1 AND preset_id=?2)",
        params![id, preset_id, Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

fn load_ui_state(db: &Connection, memory: &mut Memory) -> Result<()> {
    memory.generated = db
        .query_row(
            "SELECT short_title,emoji,related_ids,model,updated_at FROM memory_metadata WHERE memory_id=?1",
            [&memory.id],
            |row| {
                Ok(MemoryGeneratedMetadata {
                    short_title: row.get(0)?,
                    emoji: row.get(1)?,
                    related_ids: serde_json::from_str(&row.get::<_, String>(2)?)
                        .unwrap_or_default(),
                    model: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            },
        )
        .optional()?
        .unwrap_or_else(|| MemoryGeneratedMetadata {
            short_title: fallback_title(&memory.content),
            emoji: fallback_emoji(&memory.kind).into(),
            ..Default::default()
        });
    memory.map = db
        .query_row(
            "SELECT x,y,manually_positioned FROM memory_map_state WHERE memory_id=?1",
            [&memory.id],
            |row| {
                Ok(MemoryMapState {
                    x: row.get(0)?,
                    y: row.get(1)?,
                    manually_positioned: row.get::<_, i64>(2)? != 0,
                })
            },
        )
        .optional()?
        .unwrap_or_default();
    Ok(())
}

fn remove_relationship(db: &Connection, removed_id: &str) -> Result<()> {
    let mut statement = db.prepare("SELECT memory_id,related_ids FROM memory_metadata")?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, json) in rows {
        let mut related: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
        let previous = related.len();
        related.retain(|candidate| candidate != removed_id);
        if related.len() != previous {
            db.execute(
                "UPDATE memory_metadata SET related_ids=?2,updated_at=?3 WHERE memory_id=?1",
                params![
                    id,
                    serde_json::to_string(&related)?,
                    Utc::now().to_rfc3339()
                ],
            )?;
        }
    }
    Ok(())
}

fn all_active_ids(db: &Connection, preset_id: &str) -> Result<std::collections::HashSet<String>> {
    let mut statement =
        db.prepare("SELECT id FROM memories WHERE preset_id=?1 AND status='active'")?;
    Ok(statement
        .query_map([preset_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn fallback_title(content: &str) -> String {
    let title = content
        .split_whitespace()
        .map(|word| word.trim_matches(|character: char| !character.is_alphanumeric()))
        .filter(|word| !word.is_empty())
        .take(3)
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        "Untitled memory".into()
    } else {
        title
    }
}

fn fallback_emoji(kind: &str) -> &'static str {
    match kind {
        "preference" => "♥",
        "decision" => "◆",
        "procedure" => "⚙",
        "event" => "✦",
        "relationship" => "◎",
        "project_fact" => "▣",
        "temporary_context" => "◷",
        _ => "◇",
    }
}

fn sanitize_title(title: &str) -> String {
    let title = title
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() {
        "Untitled memory".into()
    } else {
        title
    }
}

fn sanitize_emoji(emoji: &str) -> String {
    let value = emoji.trim().chars().take(2).collect::<String>();
    if value.is_empty()
        || value
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        "◇".into()
    } else {
        value
    }
}

fn stable_hash(value: &str) -> u64 {
    value.bytes().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

const MAP_MIN_Y_SPACING: i32 = 2;

/// Finds the closest row that leaves an empty terminal row between memory labels.
/// Coordinates are world-space, so this remains valid regardless of panning.
pub fn collision_free_map_y(desired: i32, occupied: &[i32]) -> i32 {
    let available = |candidate: i32| {
        occupied
            .iter()
            .all(|other| candidate.abs_diff(*other) >= MAP_MIN_Y_SPACING as u32)
    };
    if available(desired) {
        return desired;
    }
    for distance in 1..=occupied.len().saturating_mul(MAP_MIN_Y_SPACING as usize) + 2 {
        let distance = distance as i32;
        if let Some(candidate) = desired
            .checked_add(distance)
            .filter(|value| available(*value))
        {
            return candidate;
        }
        if let Some(candidate) = desired
            .checked_sub(distance)
            .filter(|value| available(*value))
        {
            return candidate;
        }
    }
    desired.saturating_add((occupied.len() as i32 + 1) * MAP_MIN_Y_SPACING)
}

fn normalize_map_positions_with(db: &Connection, preset_id: &str) -> Result<()> {
    let mut statement = db.prepare(
        "SELECT state.memory_id,state.x,state.y,state.manually_positioned FROM memory_map_state state JOIN memories memory ON memory.id=state.memory_id WHERE memory.preset_id=?1 AND memory.status='active'",
    )?;
    let mut positions = statement
        .query_map([preset_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i32>(1)?,
                row.get::<_, i32>(2)?,
                row.get::<_, i64>(3)? != 0,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // Preserve manually placed nodes first, then keep old ordering stable while
    // repairing only rows that collide.
    positions.sort_by(|left, right| {
        right
            .3
            .cmp(&left.3)
            .then_with(|| left.2.cmp(&right.2))
            .then_with(|| left.0.cmp(&right.0))
    });
    let mut occupied = Vec::with_capacity(positions.len());
    for (id, _x, original_y, _) in positions {
        let repaired_y = collision_free_map_y(original_y, &occupied);
        occupied.push(repaired_y);
        if repaired_y != original_y {
            db.execute(
                "UPDATE memory_map_state SET y=?2,updated_at=?3 WHERE memory_id=?1",
                params![id, repaired_y, Utc::now().to_rfc3339()],
            )?;
        }
    }
    Ok(())
}

pub fn unextracted_message_ids(
    preset_id: &str,
    conversation_id: &str,
    ids: &[String],
) -> Result<Vec<String>> {
    let db = connection()?;
    unextracted_message_ids_with(&db, preset_id, conversation_id, ids)
}
fn unextracted_message_ids_with(
    db: &Connection,
    preset_id: &str,
    conversation_id: &str,
    ids: &[String],
) -> Result<Vec<String>> {
    let mut result = Vec::new();
    for id in ids {
        let exists:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM memory_extraction_log WHERE preset_id=?1 AND conversation_id=?2 AND message_id=?3)",params![preset_id,conversation_id,id],|row|row.get(0))?;
        if !exists {
            result.push(id.clone())
        }
    }
    Ok(result)
}
pub fn mark_extracted(preset_id: &str, conversation_id: &str, ids: &[String]) -> Result<()> {
    let db = connection()?;
    mark_extracted_with(&db, preset_id, conversation_id, ids)
}
fn mark_extracted_with(
    db: &Connection,
    preset_id: &str,
    conversation_id: &str,
    ids: &[String],
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    for id in ids {
        db.execute("INSERT OR IGNORE INTO memory_extraction_log(preset_id,conversation_id,message_id,extracted_at) VALUES(?1,?2,?3,?4)",params![preset_id,conversation_id,id,now])?;
    }
    Ok(())
}
fn expire_stale(db: &Connection) -> Result<()> {
    db.execute("UPDATE memories SET status='expired',updated_at=?1 WHERE status='active' AND expires_at IS NOT NULL AND expires_at<=?1",[Utc::now().to_rfc3339()])?;
    Ok(())
}

fn row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Memory> {
    Ok(Memory {
        id: row.get(0)?,
        content: row.get(1)?,
        scope: row.get(2)?,
        workspace: row.get(3)?,
        kind: row.get(4)?,
        confidence: row.get(5)?,
        importance: row.get(6)?,
        status: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        last_accessed_at: row.get(10)?,
        expires_at: row.get(11)?,
        retrieval_count: row.get::<_, i64>(12)?.max(0) as u64,
        reinforcement_count: row.get::<_, i64>(13)?.max(0) as u64,
        pinned: row.get::<_, i64>(14)? != 0,
        keywords: serde_json::from_str(&row.get::<_, String>(15)?).unwrap_or_default(),
        entities: serde_json::from_str(&row.get::<_, String>(16)?).unwrap_or_default(),
        preset_id: row.get(17)?,
        superseded_by: row.get(18)?,
        origin: row.get(19)?,
        source_chat_id: None,
        source_conversation_ids: vec![],
        source_message_ids: vec![],
        generated: MemoryGeneratedMetadata::default(),
        map: MemoryMapState::default(),
    })
}
fn validate(content: &str, scope: &str, importance: i64) -> Result<()> {
    anyhow::ensure!(!content.trim().is_empty(), "memory content cannot be empty");
    anyhow::ensure!(MemoryScope::parse(scope).is_some(), "invalid memory scope");
    anyhow::ensure!((1..=10).contains(&importance), "importance must be 1–10");
    Ok(())
}
fn scope_key(
    scope: MemoryScope,
    supplied: Option<&str>,
    conversation_id: Option<&str>,
) -> Option<String> {
    match scope {
        MemoryScope::Global => None,
        MemoryScope::Project => supplied.map(str::to_owned),
        MemoryScope::Conversation => supplied.or(conversation_id).map(str::to_owned),
    }
}
fn normalize_list(values: Vec<String>, limit: usize) -> Vec<String> {
    let mut normalized = values
        .into_iter()
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    normalized.sort();
    normalized.dedup();
    normalized.truncate(limit);
    normalized
}
fn fingerprint(value: &str) -> String {
    value
        .to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn candidate(content: &str) -> MemoryCandidate {
        MemoryCandidate {
            content: content.into(),
            memory_type: MemoryType::Preference,
            scope: MemoryScope::Global,
            scope_key: None,
            confidence: 0.9,
            importance: 8,
            keywords: vec!["terminal".into(), "kitty".into()],
            entities: vec!["Kitty".into()],
            source_message_ids: vec!["message-a".into()],
            supersedes: vec![],
            expires_in_days: None,
            explicit_user_evidence: true,
        }
    }
    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        migrate(&db).unwrap();
        db
    }
    #[test]
    fn migration_preserves_legacy_memory_and_unknown_provenance() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE memories (id TEXT PRIMARY KEY, content TEXT NOT NULL, scope TEXT NOT NULL, workspace TEXT, kind TEXT NOT NULL, importance INTEGER NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL, source_chat_id TEXT, keywords TEXT NOT NULL DEFAULT '[]', preset_id TEXT); INSERT INTO memories VALUES ('legacy','old fact','global',NULL,'fact',5,'now','now',NULL,'[\"old\"]','preset-a'); INSERT INTO memories VALUES ('sourced','known source','workspace','/project','decision',8,'now','now','chat-old','[\"source\"]','preset-a');").unwrap();
        migrate(&db).unwrap();
        let memory = get_with(&db, "legacy", "preset-a").unwrap().unwrap();
        assert_eq!(memory.content, "old fact");
        assert_eq!(memory.importance, 5);
        assert_eq!(memory.origin, "migrated");
        assert!(memory.source_conversation_ids.is_empty());
        let sourced = get_with(&db, "sourced", "preset-a").unwrap().unwrap();
        assert_eq!(sourced.scope, "project");
        assert_eq!(sourced.source_conversation_ids, ["chat-old"]);
    }
    #[test]
    fn memories_keep_conversation_and_message_provenance() {
        let db = database();
        let (id, _) = store_candidate_with(
            &db,
            &candidate("Uses Kitty"),
            Some("chat-a"),
            "preset-a",
            "extracted",
        )
        .unwrap();
        let memory = get_with(&db, &id, "preset-a").unwrap().unwrap();
        assert_eq!(memory.source_conversation_ids, ["chat-a"]);
        assert_eq!(memory.source_message_ids, ["message-a"]);
    }
    #[test]
    fn map_metadata_is_separate_persistent_and_removed_on_forget() {
        let db = database();
        let (first, _) = store_candidate_with(
            &db,
            &candidate("User prefers dark terminal themes"),
            Some("chat-a"),
            "preset-a",
            "extracted",
        )
        .unwrap();
        let (second, _) = store_candidate_with(
            &db,
            &candidate("User prefers blue terminal colors"),
            Some("chat-a"),
            "preset-a",
            "extracted",
        )
        .unwrap();
        assert_ne!(first, second);
        prepare_ui_state_with(&db, "preset-a").unwrap();
        let memory = get_with(&db, &first, "preset-a").unwrap().unwrap();
        assert!(!memory.generated.short_title.is_empty());
        assert!(!memory.generated.emoji.is_empty());
        let original_position = memory.map;
        prepare_ui_state_with(&db, "preset-a").unwrap();
        let reopened = get_with(&db, &first, "preset-a").unwrap().unwrap();
        assert_eq!(reopened.map.x, original_position.x);
        assert_eq!(reopened.map.y, original_position.y);
        db.execute(
            "UPDATE memory_map_state SET x=44,y=-12,manually_positioned=1 WHERE memory_id=?1",
            [&first],
        )
        .unwrap();
        prepare_ui_state_with(&db, "preset-a").unwrap();
        let moved = get_with(&db, &first, "preset-a").unwrap().unwrap();
        assert_eq!((moved.map.x, moved.map.y), (44, -12));
        assert!(forget_with(&db, &first, "preset-a").unwrap());
        let state_count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM memory_map_state WHERE memory_id=?1",
                [&first],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(state_count, 0);
        let related: String = db
            .query_row(
                "SELECT related_ids FROM memory_metadata WHERE memory_id=?1",
                [&second],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!related.contains(&first));
        let version: i64 = db
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 3);
    }
    #[test]
    fn colliding_saved_rows_are_repaired_and_remain_stable() {
        let db = database();
        let contents = [
            "Prefers detailed Rust compiler diagnostics",
            "Lives near Budapest city center",
            "Birthday falls during early spring",
            "Deploy command requires signed release tags",
            "Enjoys instrumental jazz while working",
        ];
        for content in contents {
            store_candidate_with(
                &db,
                &candidate(content),
                Some("chat-a"),
                "preset-a",
                "extracted",
            )
            .unwrap();
        }
        prepare_ui_state_with(&db, "preset-a").unwrap();
        db.execute("UPDATE memory_map_state SET y=4,manually_positioned=1", [])
            .unwrap();
        prepare_ui_state_with(&db, "preset-a").unwrap();
        let load_rows = || {
            let mut statement = db
                .prepare("SELECT memory_id,y FROM memory_map_state ORDER BY memory_id")
                .unwrap();
            statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i32>(1)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        let repaired = load_rows();
        let rows = repaired.iter().map(|(_, y)| *y).collect::<Vec<_>>();
        assert!(rows.iter().enumerate().all(|(index, row)| {
            rows[index + 1..]
                .iter()
                .all(|other| row.abs_diff(*other) >= 2)
        }));
        prepare_ui_state_with(&db, "preset-a").unwrap();
        assert_eq!(load_rows(), repaired);
    }

    #[test]
    fn dragged_rows_choose_the_nearest_safe_gap() {
        assert_eq!(collision_free_map_y(4, &[0, 2, 4, 6]), 8);
        assert_eq!(collision_free_map_y(3, &[0, 4, 8]), 2);
        assert_eq!(collision_free_map_y(-5, &[-5]), -3);
    }
    #[test]
    fn equivalent_memories_are_reinforced_not_duplicated() {
        let db = database();
        let (id, _) = store_candidate_with(
            &db,
            &candidate("The user uses Kitty terminal"),
            Some("chat-a"),
            "preset-a",
            "extracted",
        )
        .unwrap();
        let (_, disposition) = store_candidate_with(
            &db,
            &candidate("Kitty is the user's terminal"),
            Some("chat-b"),
            "preset-a",
            "extracted",
        )
        .unwrap();
        assert_eq!(disposition, "reinforced");
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM memories", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let memory = get_with(&db, &id, "preset-a").unwrap().unwrap();
        assert_eq!(memory.source_conversation_ids, ["chat-a", "chat-b"]);
    }
    #[test]
    fn corrections_supersede_old_memories() {
        let db = database();
        let (old, _) = store_candidate_with(
            &db,
            &candidate("User uses Foot"),
            Some("chat-a"),
            "preset-a",
            "extracted",
        )
        .unwrap();
        let mut replacement = candidate("User uses Kitty and no longer uses Foot");
        replacement.supersedes = vec![old.clone()];
        let result = store_extracted_with(&db, &[replacement], "chat-b", "preset-a", None).unwrap();
        assert_eq!(result.superseded, 1);
        let status: String = db
            .query_row("SELECT status FROM memories WHERE id=?1", [old], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(status, "superseded");
    }
    #[test]
    fn forgetting_creates_tombstone_and_blocks_automatic_recreation() {
        let db = database();
        let (id, _) = store_candidate_with(
            &db,
            &candidate("Uses Kitty"),
            Some("chat-a"),
            "preset-a",
            "extracted",
        )
        .unwrap();
        assert!(forget_with(&db, &id, "preset-a").unwrap());
        let mut replay = candidate("The user uses Kitty");
        replay.explicit_user_evidence = false;
        let (_, disposition) =
            store_candidate_with(&db, &replay, Some("old-chat"), "preset-a", "extracted").unwrap();
        assert_eq!(disposition, "rejected");
        replay.explicit_user_evidence = true;
        let (new_id, disposition) =
            store_candidate_with(&db, &replay, Some("new-chat"), "preset-a", "extracted").unwrap();
        assert_eq!(disposition, "created");
        assert_ne!(new_id, id);
    }
    #[test]
    fn hybrid_retrieval_respects_project_scope_and_can_return_zero() {
        let db = database();
        let mut project = candidate("RECA stores memory in SQLite");
        project.scope = MemoryScope::Project;
        project.scope_key = Some("/reca".into());
        store_candidate_with(&db, &project, Some("chat-a"), "preset-a", "extracted").unwrap();
        assert_eq!(
            retrieve_with(
                &db,
                "SQLite memory",
                Some("/reca"),
                None,
                "preset-a",
                5,
                true
            )
            .unwrap()
            .len(),
            1
        );
        assert!(
            retrieve_with(
                &db,
                "cooking recipes",
                Some("/reca"),
                None,
                "preset-a",
                5,
                false
            )
            .unwrap()
            .is_empty()
        );
        assert!(
            retrieve_with(
                &db,
                "SQLite memory",
                Some("/other"),
                None,
                "preset-a",
                5,
                true
            )
            .unwrap()
            .is_empty()
        );
    }
    #[test]
    fn conversation_scope_does_not_leak_between_chats() {
        let db = database();
        let mut local = candidate("Conversation-only launch detail");
        local.scope = MemoryScope::Conversation;
        store_candidate_with(&db, &local, Some("chat-a"), "preset-a", "extracted").unwrap();
        assert_eq!(
            retrieve_with(
                &db,
                "launch detail",
                None,
                Some("chat-a"),
                "preset-a",
                5,
                false
            )
            .unwrap()
            .len(),
            1
        );
        assert!(
            retrieve_with(
                &db,
                "launch detail",
                None,
                Some("chat-b"),
                "preset-a",
                5,
                false
            )
            .unwrap()
            .is_empty()
        );
    }
    #[test]
    fn extraction_log_prevents_feedback_reprocessing() {
        let db = database();
        let ids = vec!["user-message".into(), "assistant-message".into()];
        assert_eq!(
            unextracted_message_ids_with(&db, "preset-a", "chat-a", &ids).unwrap(),
            ids
        );
        mark_extracted_with(&db, "preset-a", "chat-a", &ids).unwrap();
        assert!(
            unextracted_message_ids_with(&db, "preset-a", "chat-a", &ids)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn expired_temporary_context_is_not_retrieved() {
        let db = database();
        let mut temporary = candidate("Temporary deployment window");
        temporary.memory_type = MemoryType::TemporaryContext;
        let (id, _) =
            store_candidate_with(&db, &temporary, Some("chat-a"), "preset-a", "extracted").unwrap();
        db.execute(
            "UPDATE memories SET expires_at='2000-01-01T00:00:00Z' WHERE id=?1",
            [&id],
        )
        .unwrap();
        assert!(
            retrieve_with(&db, "deployment window", None, None, "preset-a", 5, false)
                .unwrap()
                .is_empty()
        );
        let status: String = db
            .query_row("SELECT status FROM memories WHERE id=?1", [&id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(status, "expired");
    }
}
