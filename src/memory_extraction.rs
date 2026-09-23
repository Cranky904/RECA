use crate::memory::{Memory, MemoryCandidate, MemoryScope, MemoryType};
use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct ExtractionPayload {
    #[serde(default)]
    memories: Vec<ExtractedMemory>,
}

#[derive(Debug, Deserialize)]
struct ExtractedMemory {
    content: String,
    #[serde(rename = "type")]
    memory_type: String,
    scope: String,
    #[serde(default)]
    scope_key: Option<String>,
    confidence: f64,
    importance: i64,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    entities: Vec<String>,
    #[serde(default)]
    source_message_ids: Vec<String>,
    #[serde(default)]
    supersedes: Vec<String>,
    #[serde(default)]
    expires_in_days: Option<u32>,
    #[serde(default)]
    explicit_user_evidence: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedMetadata {
    pub id: String,
    pub short_title: String,
    pub emoji: String,
    pub related_ids: Vec<String>,
}

pub fn system_prompt() -> &'static str {
    "Extract only durable, useful long-term memories from the supplied NEW conversation evidence. Never extract acknowledgements, jokes, generic assistant prose, tool output, injected memory packs, summaries, or weak guesses. Prefer explicit user preferences/corrections, project facts, decisions, procedures, meaningful events/relationships, and ongoing context. Confidence measures truth support; importance measures future usefulness. Use temporary_context with an expiry for short-lived context. If a candidate corrects an existing memory, include its ID in supersedes. Return JSON only: {\"memories\":[{\"content\":\"self-contained fact\",\"type\":\"preference|fact|project_fact|decision|procedure|event|relationship|temporary_context\",\"scope\":\"global|project|conversation\",\"scope_key\":null,\"confidence\":0.0,\"importance\":1,\"keywords\":[],\"entities\":[],\"source_message_ids\":[],\"supersedes\":[],\"expires_in_days\":null,\"explicit_user_evidence\":false}]}. Return an empty memories array when nothing is worth saving."
}

pub fn parse(
    content: &str,
    valid_message_ids: &[String],
    valid_memory_ids: &[String],
) -> Result<Vec<MemoryCandidate>> {
    let cleaned = content
        .trim()
        .trim_start_matches("```json")
        .trim_end_matches("```")
        .trim();
    let payload: ExtractionPayload =
        serde_json::from_str(cleaned).context("memory extractor returned invalid JSON")?;
    let valid = valid_message_ids
        .iter()
        .collect::<std::collections::HashSet<_>>();
    let valid_memories = valid_memory_ids
        .iter()
        .collect::<std::collections::HashSet<_>>();
    let mut candidates = payload
        .memories
        .into_iter()
        .take(12)
        .map(|item| {
            let memory_type = MemoryType::parse(&item.memory_type)
                .ok_or_else(|| anyhow!("invalid memory type: {}", item.memory_type))?;
            let scope = MemoryScope::parse(&item.scope)
                .ok_or_else(|| anyhow!("invalid memory scope: {}", item.scope))?;
            let mut source_message_ids: Vec<String> = item
                .source_message_ids
                .into_iter()
                .filter(|id| valid.contains(id))
                .collect();
            if source_message_ids.is_empty() {
                source_message_ids = valid_message_ids.to_vec();
            }
            let confidence = if item.explicit_user_evidence {
                item.confidence.max(0.95)
            } else {
                item.confidence
            };
            Ok(MemoryCandidate {
                content: item.content,
                memory_type,
                scope,
                scope_key: item.scope_key,
                confidence: confidence.clamp(0.0, 1.0),
                importance: item.importance.clamp(1, 10),
                keywords: item.keywords,
                entities: item.entities,
                source_message_ids,
                supersedes: item
                    .supersedes
                    .into_iter()
                    .filter(|id| valid_memories.contains(id))
                    .collect(),
                expires_in_days: item.expires_in_days,
                explicit_user_evidence: item.explicit_user_evidence,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    candidates.retain(|candidate| candidate.confidence >= 0.55 && candidate.importance >= 3);
    Ok(candidates)
}

pub fn rerank_prompt(query: &str, candidates: &[(String, String)], limit: usize) -> String {
    let candidates = candidates
        .iter()
        .map(|(id, content)| format!("[{id}] {content}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Select zero to {limit} memories genuinely useful for answering the request. Return JSON only as {{\"ids\":[\"id\"]}}. The empty list is preferred over a weak match.\nRequest: {query}\nCandidates:\n{candidates}"
    )
}

pub fn parse_rerank(
    content: &str,
    allowed: &std::collections::HashSet<String>,
) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct Payload {
        #[serde(default)]
        ids: Vec<String>,
    }
    let cleaned = content
        .trim()
        .trim_start_matches("```json")
        .trim_end_matches("```")
        .trim();
    let payload: Payload =
        serde_json::from_str(cleaned).context("reranker returned invalid JSON")?;
    Ok(payload
        .ids
        .into_iter()
        .filter(|id| allowed.contains(id))
        .collect())
}

pub fn metadata_prompt(memories: &[Memory]) -> String {
    let entries = memories
        .iter()
        .map(|memory| {
            format!(
                "[{}] type={} content={} keywords={}",
                memory.id,
                memory.kind,
                memory.content.replace('\n', " "),
                memory.keywords.join(", ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Create concise presentation metadata for every memory below. short_title must be a descriptive 1-3 word title. emoji must be exactly one fitting emoji. related_ids should contain up to 6 IDs of genuinely related memories from this list; relationships should be symmetric where sensible. Do not alter or repeat the memory content. Return JSON only as {{\"memories\":[{{\"id\":\"id\",\"short_title\":\"1-3 words\",\"emoji\":\"emoji\",\"related_ids\":[\"id\"]}}]}}.\n{entries}"
    )
}

pub fn parse_metadata(content: &str, valid_ids: &[String]) -> Result<Vec<GeneratedMetadata>> {
    #[derive(Deserialize)]
    struct Payload {
        #[serde(default)]
        memories: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        id: String,
        short_title: String,
        emoji: String,
        #[serde(default)]
        related_ids: Vec<String>,
    }
    let cleaned = content
        .trim()
        .trim_start_matches("```json")
        .trim_end_matches("```")
        .trim();
    let payload: Payload =
        serde_json::from_str(cleaned).context("memory metadata model returned invalid JSON")?;
    let valid = valid_ids
        .iter()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    let mut seen = std::collections::HashSet::new();
    Ok(payload
        .memories
        .into_iter()
        .filter(|item| valid.contains(&item.id) && seen.insert(item.id.clone()))
        .map(|item| GeneratedMetadata {
            id: item.id.clone(),
            short_title: item
                .short_title
                .split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" "),
            emoji: item.emoji.trim().chars().take(2).collect(),
            related_ids: item
                .related_ids
                .into_iter()
                .filter(|id| id != &item.id && valid.contains(id))
                .take(6)
                .collect(),
        })
        .filter(|item| !item.short_title.is_empty() && !item.emoji.is_empty())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extractor_rejects_untrusted_source_ids() {
        let parsed = parse(
            r#"{"memories":[{"content":"Uses Kitty","type":"preference","scope":"global","confidence":0.99,"importance":8,"source_message_ids":["real","invented"],"explicit_user_evidence":true}]}"#,
            &["real".into()],
            &[],
        )
        .unwrap();
        assert_eq!(parsed[0].source_message_ids, ["real"]);
    }

    #[test]
    fn reranker_may_select_zero() {
        assert!(
            parse_rerank(r#"{"ids":[]}"#, &Default::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn weak_guesses_are_dropped_and_explicit_evidence_is_high_confidence() {
        let parsed = parse(
            r#"{"memories":[{"content":"Maybe likes blue","type":"preference","scope":"global","confidence":0.3,"importance":8},{"content":"User explicitly uses Kitty","type":"preference","scope":"global","confidence":0.6,"importance":8,"explicit_user_evidence":true,"supersedes":["allowed","invented"]}]}"#,
            &[],
            &["allowed".into()],
        )
        .unwrap();
        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].confidence >= 0.95);
        assert_eq!(parsed[0].supersedes, ["allowed"]);
    }

    #[test]
    fn metadata_is_bounded_and_rejects_invented_ids() {
        let parsed = parse_metadata(
            r#"{"memories":[{"id":"a","short_title":"One Two Three Four","emoji":"🌱","related_ids":["b","invented"]}]}"#,
            &["a".into(), "b".into()],
        )
        .unwrap();
        assert_eq!(parsed[0].short_title, "One Two Three");
        assert_eq!(parsed[0].related_ids, ["b"]);
    }
}
