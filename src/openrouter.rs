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
    completion_with_tools(
        key,
        model,
        messages,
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
    .await
}

// Share authentication, retry policy, streaming, usage, and tool-call decoding.
pub(crate) async fn completion_with_tools(
    key: &str,
    model: &str,
    messages: &[Value],
    definitions: Value,
    reasoning_mode: ReasoningMode,
    tx: &UnboundedSender<ProviderEvent>,
) -> Result<Completion, String> {
    completion_at(key, model, messages, definitions, reasoning_mode, tx, BASE).await
}

pub(crate) async fn completion_at(
    key: &str,
    model: &str,
    messages: &[Value],
    definitions: Value,
    reasoning_mode: ReasoningMode,
    tx: &UnboundedSender<ProviderEvent>,
    base: &str,
) -> Result<Completion, String> {
    let client = reqwest::Client::new();
    let mut body = json!({"model":model,"messages":messages,"tools":definitions,"parallel_tool_calls":true,"stream":true,"stream_options":{"include_usage":true}});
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
            .post(format!("{base}/chat/completions"))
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
    let mut buffer = Vec::new();
    let mut content = String::new();
    let mut usage = Usage::default();
    let mut reasoning = String::new();
    let mut reasoning_details = Vec::new();
    let mut calls: BTreeMap<usize, ToolCall> = BTreeMap::new();
    let mut finished = false;
    while let Some(chunk) = stream.next().await {
        buffer.extend_from_slice(&chunk.map_err(|e| format!("Stream interrupted: {e}"))?);
        if buffer.len() > 4 * 1024 * 1024 {
            return Err("Provider stream frame exceeds 4 MiB".into());
        }
        while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
            // HTTP chunk boundaries can split a UTF-8 codepoint. Decode only
            // complete SSE lines instead of corrupting each individual chunk.
            let line = std::str::from_utf8(&buffer[..end])
                .map_err(|e| format!("Invalid UTF-8 stream frame: {e}"))?
                .trim()
                .to_string();
            buffer.drain(..=end);
            let Some(data) = line.strip_prefix("data:").map(str::trim_start) else {
                continue;
            };
            if data == "[DONE]" {
                finished = true;
                continue;
            };
            let value: Value =
                serde_json::from_str(data).map_err(|e| format!("Invalid stream response: {e}"))?;
            if let Some(e) = value.pointer("/error/message").and_then(Value::as_str) {
                return Err(e.into());
            }
            if let Some(reason) = value
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
            {
                if matches!(reason, "length" | "content_filter") {
                    return Err(format!("Provider stopped the completion: {reason}"));
                }
                finished = true;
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
            if content.len() + calls.values().map(|c| c.arguments.len()).sum::<usize>()
                > 4 * 1024 * 1024
            {
                return Err("Provider completion exceeds 4 MiB".into());
            }
        }
    }
    if !finished {
        return Err("Provider stream closed before completing the response".into());
    }
    Ok(Completion {
        content,
        tool_calls: calls.into_values().collect(),
        usage,
        reasoning,
        reasoning_details,
    })
}

#[cfg(test)]
mod coding_transport_tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    async fn server(parts: Vec<Vec<u8>>) -> (String, tokio::task::JoinHandle<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut chunk = [0; 4096];
            let (header_end, length) = loop {
                let n = stream.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&chunk[..n]);
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    let header = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                    assert!(header.contains("authorization: bearer test-key"));
                    let length = header
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .unwrap()
                        .parse::<usize>()
                        .unwrap();
                    break (end + 4, length);
                }
            };
            while bytes.len() < header_end + length {
                let n = stream.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&chunk[..n]);
            }
            let request: Value =
                serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await.unwrap();
            for part in parts {
                stream
                    .write_all(format!("{:x}\r\n", part.len()).as_bytes())
                    .await
                    .unwrap();
                stream.write_all(&part).await.unwrap();
                stream.write_all(b"\r\n").await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            stream.write_all(b"0\r\n\r\n").await.unwrap();
            request
        });
        (format!("http://{addr}"), handle)
    }
    #[tokio::test]
    async fn fragmented_unicode_tool_calls_reasoning_and_usage() {
        let frames = [
            json!({"choices":[{"delta":{"content":"árvíz","tool_calls":[{"index":0,"id":"call1","function":{"name":"apply_","arguments":"{\"operations\":"}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"patch","arguments":"[]}"}}],"reasoning_details":[{"type":"reasoning.text","text":"brief"}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8}}),
        ];
        let payload = format!(
            "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            frames[0], frames[1]
        )
        .into_bytes();
        let split = payload.iter().position(|b| *b == 0xc3).unwrap() + 1;
        let (base, server) =
            server(vec![payload[..split].to_vec(), payload[split..].to_vec()]).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let definitions = json!([{"type":"function","function":{"name":"apply_patch","parameters":{"type":"object"}}}]);
        let result = completion_at(
            "test-key",
            "test-model",
            &[json!({"role":"user","content":"test"})],
            definitions.clone(),
            ReasoningMode::High,
            &tx,
            &base,
        )
        .await
        .unwrap();
        assert_eq!(result.content, "árvíz");
        assert_eq!(result.tool_calls[0].name, "apply_patch");
        assert_eq!(result.tool_calls[0].arguments, "{\"operations\":[]}");
        assert_eq!(result.usage.total_tokens, 8);
        assert_eq!(result.reasoning_details.len(), 1);
        let request = server.await.unwrap();
        assert_eq!(request["tools"], definitions);
        assert_eq!(request["reasoning"]["effort"], "high");
        assert_eq!(request["stream"], true);
        assert!(
            std::iter::from_fn(|| rx.try_recv().ok())
                .any(|e| matches!(e,ProviderEvent::Delta(s) if s=="árvíz"))
        );
    }
    #[tokio::test]
    async fn malformed_stream_is_reported() {
        let (base, server) = server(vec![b"data: not-json\n\n".to_vec()]).await;
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        assert!(
            completion_at(
                "test-key",
                "test",
                &[],
                json!([]),
                ReasoningMode::Default,
                &tx,
                &base
            )
            .await
            .err()
            .unwrap()
            .contains("Invalid stream")
        );
        let _ = server.await;
    }
}
