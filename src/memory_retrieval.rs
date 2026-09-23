use crate::memory::Memory;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct RetrievalContext<'a> {
    pub query: &'a str,
    pub project: Option<&'a str>,
    pub conversation_id: Option<&'a str>,
    pub work_mode: bool,
}

#[derive(Debug, Clone)]
pub struct RankedMemory {
    pub memory: Memory,
    pub score: f64,
}

pub fn rank(
    memories: Vec<Memory>,
    context: &RetrievalContext<'_>,
    limit: usize,
) -> Vec<RankedMemory> {
    let query_terms = terms(context.query);
    let query_ngrams = ngrams(context.query);
    let mut ranked = memories
        .into_iter()
        .filter_map(|memory| {
            let lexical = lexical_similarity(&query_terms, &memory);
            let semantic = jaccard(
                &query_ngrams,
                &ngrams(&format!(
                    "{} {} {} {} {}",
                    memory.content,
                    memory.entities.join(" "),
                    memory.keywords.join(" "),
                    memory.generated.short_title,
                    memory.generated.emoji,
                )),
            );
            let scope = scope_score(&memory, context);
            if scope <= 0.0 {
                return None;
            }
            let quality = memory.confidence.clamp(0.0, 1.0) * 0.10
                + memory.importance.clamp(1, 10) as f64 / 100.0;
            let reinforcement = (memory.reinforcement_count.max(1) as f64).ln_1p() * 0.025;
            let usage = (memory.retrieval_count as f64).ln_1p() * 0.01;
            let pinned = if memory.pinned { 0.10 } else { 0.0 };
            let recency = recency_score(&memory.updated_at)
                * if memory.kind == "temporary_context" {
                    0.08
                } else {
                    0.025
                };
            let score = lexical * 0.45
                + semantic * 0.25
                + scope * 0.10
                + quality
                + reinforcement
                + usage
                + pinned
                + recency;
            // Empty queries intentionally support the memory-management UI. Prompt
            // retrieval, however, may return zero rather than injecting weak matches.
            (context.query.trim().is_empty() || lexical > 0.0 || semantic >= 0.08 || memory.pinned)
                .then_some(RankedMemory { memory, score })
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    ranked.truncate(limit);
    ranked
}

fn recency_score(updated_at: &str) -> f64 {
    let Ok(updated) = chrono::DateTime::parse_from_rfc3339(updated_at) else {
        return 0.0;
    };
    let age = chrono::Utc::now().signed_duration_since(updated.with_timezone(&chrono::Utc));
    let days = age.num_hours().max(0) as f64 / 24.0;
    (-days / 90.0).exp()
}

pub fn equivalent(a: &str, b: &str) -> f64 {
    let left = terms(a);
    let right = terms(b);
    let token_score = weighted_overlap(&left, &right);
    let semantic = jaccard(&ngrams(a), &ngrams(b));
    token_score * 0.7 + semantic * 0.3
}

fn scope_score(memory: &Memory, context: &RetrievalContext<'_>) -> f64 {
    match memory.scope.as_str() {
        "global" => 0.75,
        "project" | "workspace" => {
            if memory.workspace.as_deref() == context.project {
                if context.work_mode { 1.0 } else { 0.9 }
            } else {
                0.0
            }
        }
        "conversation" if memory.workspace.as_deref() == context.conversation_id => 1.0,
        "conversation" => 0.0,
        _ => 0.0,
    }
}

fn lexical_similarity(query: &HashMap<String, usize>, memory: &Memory) -> f64 {
    if query.is_empty() {
        return 0.0;
    }
    let document = terms(&format!(
        "{} {} {} {} {} {}",
        memory.content,
        memory.kind,
        memory.keywords.join(" "),
        memory.entities.join(" "),
        memory.generated.short_title,
        memory.generated.emoji,
    ));
    weighted_overlap(query, &document)
}

fn weighted_overlap(left: &HashMap<String, usize>, right: &HashMap<String, usize>) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let matches = left
        .iter()
        .map(|(term, count)| {
            let exact = right.get(term).copied().unwrap_or(0).min(*count) as f64;
            let partial = if exact == 0.0 && term.len() >= 4 {
                right
                    .keys()
                    .any(|candidate| candidate.starts_with(term) || term.starts_with(candidate))
                    as u8 as f64
                    * 0.45
            } else {
                0.0
            };
            exact + partial
        })
        .sum::<f64>();
    matches / left.values().sum::<usize>().max(1) as f64
}

fn terms(value: &str) -> HashMap<String, usize> {
    const STOP: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "by", "for", "from", "in", "is", "it", "of",
        "on", "or", "that", "the", "this", "to", "was", "with",
    ];
    let mut result = HashMap::new();
    for term in value
        .to_lowercase()
        .split(|character: char| !character.is_alphanumeric() && !matches!(character, '-' | '_'))
        .filter(|term| term.len() >= 2 && !STOP.contains(term))
    {
        *result.entry(term.to_owned()).or_insert(0) += 1;
    }
    result
}

fn ngrams(value: &str) -> HashSet<String> {
    let normalized = value
        .to_lowercase()
        .chars()
        .map(|character| {
            if character.is_alphanumeric() {
                character
            } else {
                ' '
            }
        })
        .collect::<String>();
    let chars = normalized.chars().collect::<Vec<_>>();
    chars
        .windows(3)
        .filter(|window| window.iter().any(|character| !character.is_whitespace()))
        .map(|window| window.iter().collect())
        .collect()
}

fn jaccard(left: &HashSet<String>, right: &HashSet<String>) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    left.intersection(right).count() as f64 / left.union(right).count() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_equivalence_handles_rewording() {
        assert!(
            equivalent(
                "The user uses Kitty terminal",
                "Kitty is the user's terminal"
            ) > 0.6
        );
        assert!(equivalent("The user uses Kitty", "RECA stores SQLite memories") < 0.4);
    }
}
