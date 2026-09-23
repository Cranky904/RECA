use crate::{
    app::{
        ComputerAccess, FilesystemAccess, ImageModelCapabilities, MemoryAccess, ReasoningMode,
        Usage,
    },
    provider::{
        Completion, ProviderEvent, ToolCall, api_error, parse_retry_after, rate_limit_source,
    },
    tools,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc::UnboundedSender;
const BASE: &str = "https://openrouter.ai/api/v1";
const MAX_RATE_RETRIES: u32 = 5;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn completion(
    key: &str,
    model: &str,
    messages: &[Value],
    memory_access: MemoryAccess,
    filesystem_access: FilesystemAccess,
    reasoning_mode: ReasoningMode,
    web_search_enabled: bool,
    needs_title: bool,
    work_mode: bool,
    image_model: &str,
    image_capabilities: Option<&ImageModelCapabilities>,
    model_supports_images: bool,
    computer_access: ComputerAccess,
    tx: &UnboundedSender<ProviderEvent>,
) -> Result<Completion, String> {
    let client = reqwest::Client::new();
    let mut body = json!({"model":model,"messages":messages,"tools":tools::definitions_with_image(memory_access,filesystem_access,web_search_enabled,needs_title,work_mode,image_model,image_capabilities,model_supports_images,computer_access),"parallel_tool_calls":true,"stream":true,"stream_options":{"include_usage":true}});
    match reasoning_mode {
        ReasoningMode::Default => {}
        ReasoningMode::Off => body["reasoning"] = json!({"effort":"none"}),
        ReasoningMode::Minimal => body["reasoning"] = json!({"effort":"minimal"}),
        ReasoningMode::Low => body["reasoning"] = json!({"effort":"low"}),
        ReasoningMode::Medium => body["reasoning"] = json!({"effort":"medium"}),
        ReasoningMode::High => body["reasoning"] = json!({"effort":"high"}),
        ReasoningMode::XHigh => body["reasoning"] = json!({"effort":"xhigh"}),
        ReasoningMode::Max => body["reasoning"] = json!({"effort":"max"}),
    }
    let mut retry = 0;
    let response = loop {
        let response = client
            .post(format!("{BASE}/chat/completions"))
            .bearer_auth(key)
            .header("X-OpenRouter-Title", "RECA")
            .header("X-OpenRouter-Metadata", "enabled")
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("Network error: {e}"))?;
        if response.status().as_u16() != 429 {
            break response;
        }
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_retry_after);
        let error_body = response.text().await.unwrap_or_default();
        let source = rate_limit_source(&error_body);
        if retry >= MAX_RATE_RETRIES {
            return Err(format!(
                "Rate limited by {source} after {MAX_RATE_RETRIES} retries"
            ));
        }
        let jitter = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_millis() as u64
            % 750;
        let delay = retry_after
            .unwrap_or_else(|| (1_u64 << retry.min(5)).min(30))
            .max(1);
        let seconds =
            (delay * 1000 + if retry_after.is_some() { 0 } else { jitter }).div_ceil(1000);
        retry += 1;
        let _ = tx.send(ProviderEvent::Tool(format!(
            "Rate limited by {source}; retry {retry}/{MAX_RATE_RETRIES} scheduled"
        )));
        for remaining in (1..=seconds).rev() {
            let _ = tx.send(ProviderEvent::RateLimit(format!(
                "{source} rate limit · retry {retry}/{MAX_RATE_RETRIES} in {remaining}s"
            )));
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    };
    let _ = tx.send(ProviderEvent::RateLimit(String::new()));
    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(api_error(status.as_u16(), &body));
    }
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let mut content = String::new();
    let mut usage = Usage::default();
    let mut reasoning = String::new();
    let mut reasoning_details = Vec::new();
    let mut calls: BTreeMap<usize, ToolCall> = BTreeMap::new();
    while let Some(chunk) = stream.next().await {
        buffer.push_str(&String::from_utf8_lossy(
            &chunk.map_err(|e| format!("Stream interrupted: {e}"))?,
        ));
        while let Some(end) = buffer.find('\n') {
            let line = buffer[..end].trim().to_string();
            buffer.drain(..=end);
            let Some(data) = line.strip_prefix("data:").map(str::trim_start) else {
                continue;
            };
            if data == "[DONE]" {
                continue;
            };
            let value: Value =
                serde_json::from_str(data).map_err(|e| format!("Invalid stream response: {e}"))?;
            if let Some(e) = value.pointer("/error/message").and_then(Value::as_str) {
                return Err(e.into());
            }
            if let Some(text) = value
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
            {
                content.push_str(text);
                let _ = tx.send(ProviderEvent::Delta(text.into()));
            }
            if let Some(text) = value
                .pointer("/choices/0/delta/reasoning")
                .or_else(|| value.pointer("/choices/0/delta/reasoning_content"))
                .and_then(Value::as_str)
            {
                reasoning.push_str(text);
            }
            if let Some(details) = value
                .pointer("/choices/0/delta/reasoning_details")
                .and_then(Value::as_array)
            {
                reasoning_details.extend(details.iter().cloned());
            }
            if let Some(parts) = value
                .pointer("/choices/0/delta/tool_calls")
                .and_then(Value::as_array)
            {
                for part in parts {
                    let index = part["index"].as_u64().unwrap_or(0) as usize;
                    let call = calls.entry(index).or_insert(ToolCall {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                    if let Some(v) = part["id"].as_str() {
                        call.id.push_str(v)
                    }
                    if let Some(v) = part.pointer("/function/name").and_then(Value::as_str) {
                        call.name.push_str(v)
                    }
                    if let Some(v) = part.pointer("/function/arguments").and_then(Value::as_str) {
                        call.arguments.push_str(v)
                    }
                }
            }
            if let Some(u) = value.get("usage") {
                usage = Usage {
                    codex: None,
                    prompt_tokens: u["prompt_tokens"].as_u64().unwrap_or(0),
                    completion_tokens: u["completion_tokens"].as_u64().unwrap_or(0),
                    total_tokens: u["total_tokens"].as_u64().unwrap_or(0),
                    cost: u["cost"]
                        .as_f64()
                        .or_else(|| u["cost"].as_str().and_then(|value| value.parse().ok()))
                        .unwrap_or(0.0),
                }
            }
        }
    }
    Ok(Completion {
        content,
        tool_calls: calls.into_values().collect(),
        usage,
        reasoning,
        reasoning_details,
    })
}
