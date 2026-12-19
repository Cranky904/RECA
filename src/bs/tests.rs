//! Offline provider/protocol tests exercise real history and summarization paths.
use super::*;
use serde_json::json;
use std::{fs, path::PathBuf};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("reca-bs-phase2-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(root.join("workspace")).unwrap();
        Self(root)
    }
    fn config(&self, url: Option<String>) -> config::Config {
        config::Config {
            presentation: Default::default(),
            computer_access: Default::default(),
            computer_limits: Default::default(),
            computer_approvals: None,
            backend: cli::Backend::Openrouter,
            model: Some("offline/model".into()),
            reasoning: crate::app::ReasoningMode::Default,
            workspace: self.0.join("workspace"),
            full_access: false,
            persist: false,
            max_turns: 16,
            timeout_seconds: 30,
            command_timeout_seconds: 10,
            max_context_bytes: 512 * 1024,
            system_prompt: String::new(),
            debug: false,
            web_search: true,
            search_config: Default::default(),
            compact: false,
            compact_threshold: 0.8,
            context_tokens: 128000,
            keep_recent_turns: 1,
            test_provider_url: url,
        }
    }
    fn store(&self) -> session::Store {
        session::Store::at(self.0.join("store"), "terminal").unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn provider(responses: Vec<Value>) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for response in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0u8; 4096];
            let (start, length) = loop {
                let n = socket.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
                if let Some(end) = bytes.windows(4).position(|x| x == b"\r\n\r\n") {
                    let header = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                    let length: usize = header
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .unwrap()
                        .parse()
                        .unwrap();
                    break (end + 4, length);
                }
            };
            while bytes.len() < start + length {
                let n = socket.read(&mut buffer).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buffer[..n]);
            }
            requests.push(serde_json::from_slice(&bytes[start..start + length]).unwrap());
            let payload = format!("data: {response}\n\ndata: [DONE]\n\n");
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",payload.len()).as_bytes()).await.unwrap();
        }
        requests
    });
    (format!("http://{address}"), server)
}
fn answer(text: &str) -> Value {
    json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}],"usage":{"prompt_tokens":100,"completion_tokens":10,"total_tokens":110}})
}

#[tokio::test]
async fn native_research_results_and_all_definitions_reach_openrouter_context() {
    let f = Fixture::new();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let search_url = format!("http://{}", listener.local_addr().unwrap());
    let search_server = std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut socket, _) = listener.accept().unwrap();
        let mut bytes = [0; 4096];
        let n = socket.read(&mut bytes).unwrap();
        let request = String::from_utf8_lossy(&bytes[..n]);
        assert!(request.starts_with("GET /search?"));
        assert!(request.contains("format=json"));
        assert!(!request.to_lowercase().contains("authorization:"));
        let body=json!({"results":[{"title":"Official Rust reference","url":"https://doc.rust-lang.org/std/","content":"Rust standard library documentation"}]}).to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).unwrap();
    });
    let call = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"search-1","type":"function","function":{"name":"web_search","arguments":"{\"query\":\"official Rust docs\"}"}}]},"finish_reason":"tool_calls"}]});
    let (url, server) = provider(vec![call, answer("Source received")]).await;
    let mut config = f.config(Some(url));
    config.search_config = crate::web::SearchConfig {
        backend: crate::web::SearchBackend::Searxng,
        searxng_url: search_url,
        allow_private_searxng: true,
        search_cache_ttl_secs: 0,
        ..Default::default()
    };
    let store = f.store();
    let mut session = session::Session::new(&config);
    let (tx, _rx) = mpsc::channel(128);
    native::run(&config, "research", None, &tx, &mut session, &store)
        .await
        .unwrap();
    let requests = server.await.unwrap();
    search_server.join().unwrap();
    for def in crate::web::definitions() {
        assert!(
            requests[0]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == def["function"]["name"])
        );
    }
    let tools = requests[1]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .collect::<Vec<_>>();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["tool_call_id"], "search-1");
    let result: Value = serde_json::from_str(tools[0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        result["results"][0]["url"],
        "https://doc.rust-lang.org/std/"
    );
    assert_eq!(result["untrusted"], true);
    assert!(
        requests[1]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("UNTRUSTED")
    );
}

#[tokio::test]
async fn openrouter_receives_real_image_parts_in_a_complete_tool_batch() {
    use base64::Engine;
    let f = Fixture::new();
    let (url, server) = provider(vec![answer("Image received")]).await;
    let config = f.config(Some(url));
    let pixels = image::RgbImage::from_pixel(8, 4, image::Rgb([12, 34, 56]));
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode_image(&pixels)
        .unwrap();
    let result = computer::ToolResult {
        value: json!({"captured":true,"layout":{"x":-20,"y":30,"width":8,"height":4}}),
        image: Some(format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(jpeg)
        )),
    };
    let messages = vec![
        json!({"role":"user","content":"inspect"}),
        json!({"role":"assistant","tool_calls":[{"id":"a","type":"function","function":{"name":"inspect_window","arguments":"{}"}},{"id":"b","type":"function","function":{"name":"list_windows","arguments":"{}"}}]}),
        json!({"role":"tool","tool_call_id":"a","content":result.value.to_string()}),
        json!({"role":"tool","tool_call_id":"b","content":"{}"}),
        result.image_message("a").unwrap(),
    ];
    let (tx, _rx) = mpsc::unbounded_channel();
    config
        .completion(
            "offline",
            &messages,
            json!(computer::definitions(computer::Access::View)),
            crate::app::ReasoningMode::Default,
            &tx,
        )
        .await
        .unwrap();
    let request = server.await.unwrap().remove(0);
    assert_eq!(request["messages"][3]["tool_call_id"], "b");
    assert_eq!(request["messages"][4]["content"][1]["type"], "image_url");
    assert!(
        request["messages"][4]
            .get("reca_bs_computer_image")
            .is_none()
    );
    let url = request["messages"][4]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap();
    let image = image::load_from_memory(
        &base64::engine::general_purpose::STANDARD
            .decode(url.split_once(',').unwrap().1)
            .unwrap(),
    )
    .unwrap();
    assert_eq!((image.width(), image.height()), (8, 4));
}

#[tokio::test]
async fn openrouter_reloaded_history_contains_actual_tools_and_current_permissions() {
    let f = Fixture::new();
    fs::write(f.0.join("workspace/main.rs"), "fn main() {}\n").unwrap();
    let call = json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"read-1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"main.rs\"}"}}]},"finish_reason":"tool_calls"}]});
    let (url, server) = provider(vec![
        call,
        answer("Inspected main.rs; tests next."),
        answer("I still have the original inspection."),
    ])
    .await;
    let mut config = f.config(Some(url));
    let store = f.store();
    let mut session = session::Session::new(&config);
    let (tx, _rx) = mpsc::channel(128);
    native::run(&config, "inspect main.rs", None, &tx, &mut session, &store)
        .await
        .unwrap();
    let id = session.id;
    drop(session);
    let mut restored = store.load(id).unwrap();
    config.web_search = false;
    native::run(&config, "now add tests", None, &tx, &mut restored, &store)
        .await
        .unwrap();
    let requests = server.await.unwrap();
    let history = requests[2]["messages"].as_array().unwrap();
    assert!(
        history
            .iter()
            .any(|m| m["role"] == "user" && m["content"] == "inspect main.rs")
    );
    assert!(
        history
            .iter()
            .any(|m| m["role"] == "assistant" && m["tool_calls"][0]["id"] == "read-1")
    );
    assert!(history.iter().any(|m| m["role"] == "tool"
        && m["tool_call_id"] == "read-1"
        && m["content"].as_str().unwrap().contains("fn main() {}")));
    assert!(
        requests[0]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "web_search")
    );
    assert!(
        !requests[2]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| crate::web::is_tool(t["function"]["name"].as_str().unwrap()))
    );
    assert_eq!(restored.id, id);
}

#[tokio::test]
async fn native_compaction_preserves_handoff_recent_tools_and_metadata() {
    let f = Fixture::new();
    let (url, server) = provider(vec![answer("Goal: parser tests. Decision: preserve public API. src/parser.rs inspected; tests failed on Unicode. Unfinished: add Unicode regression test."), answer("Continuing from the preserved parser task.")]).await;
    let config = f.config(Some(url));
    let mut session = session::Session::new(&config);
    session.title = "Parser work".into();
    session.messages = vec![
        json!({"role":"user","content":"Fix parser tests, preserve public API"}),
        json!({"role":"assistant","content":format!("Inspected src/parser.rs. Tests failed on Unicode. {}", "verbose inspection ".repeat(1000))}),
        json!({"role":"user","content":"Add Unicode regression test"}),
        json!({"role":"assistant","tool_calls":[{"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"src/parser.rs\"}"}}]}),
        json!({"role":"tool","tool_call_id":"c1","content":"actual recent tool output"}),
    ];
    let recent = session.messages[2..].to_vec();
    let id = session.id;
    let created = session.created_at.clone();
    let (tx, _rx) = mpsc::channel(128);
    assert!(
        context::compact(&config, &mut session, "test-key", true, &tx)
            .await
            .unwrap()
    );
    assert_eq!(session.id, id);
    assert_eq!(session.created_at, created);
    assert_eq!(session.title, "Parser work");
    assert_eq!(session.messages[2..], recent);
    assert!(
        session.messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("src/parser.rs")
    );
    assert!(
        session.messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("Unfinished")
    );
    assert!(
        !context::compact(&config, &mut session, "test-key", false, &tx)
            .await
            .unwrap()
    );
    let store = f.store();
    store.save(&session).unwrap();
    assert_eq!(store.load(id).unwrap().compactions, 1);
    let mut restored = store.load(id).unwrap();
    native::run(
        &config,
        "Continue the regression test",
        None,
        &tx,
        &mut restored,
        &store,
    )
    .await
    .unwrap();
    let requests = server.await.unwrap();
    assert_eq!(requests[0]["tools"], json!([]));
    assert!(
        requests[0]["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("Tests failed on Unicode")
    );
    assert!(
        requests[1]["messages"]
            .to_string()
            .contains("Unfinished: add Unicode regression test")
    );
    assert!(
        requests[1]["messages"]
            .to_string()
            .contains("actual recent tool output")
    );
    assert!(
        !requests[1]["messages"]
            .to_string()
            .contains("verbose inspection")
    );
}

#[tokio::test]
async fn context_threshold_triggers_automatic_compaction_once() {
    let f = Fixture::new();
    let (url, server) = provider(vec![answer(
        "Preserve the API; Unicode tests remain unfinished in src/parser.rs.",
    )])
    .await;
    let mut config = f.config(Some(url));
    config.context_tokens = 4096;
    let mut session = session::Session::new(&config);
    session.messages = vec![
        json!({"role":"user","content":"Preserve the API"}),
        json!({"role":"assistant","content":format!("src/parser.rs: Unicode tests unfinished. {}", "detail ".repeat(4000))}),
        json!({"role":"user","content":"continue"}),
    ];
    let (tx, _rx) = mpsc::channel(128);
    assert!(
        context::compact(&config, &mut session, "test-key", false, &tx)
            .await
            .unwrap()
    );
    assert!(
        !context::compact(&config, &mut session, "test-key", false, &tx)
            .await
            .unwrap()
    );
    assert_eq!(session.compactions, 1);
    server.await.unwrap();
}

#[tokio::test]
async fn unsuccessful_compaction_retains_original() {
    let f = Fixture::new();
    let (url, server) = provider(vec![answer("")]).await;
    let config = f.config(Some(url));
    let mut session = session::Session::new(&config);
    session.messages = vec![
        json!({"role":"user","content":"important decision"}),
        json!({"role":"assistant","content":"do not discard this"}),
        json!({"role":"user","content":"next task"}),
    ];
    let original = session.messages.clone();
    let (tx, _rx) = mpsc::channel(128);
    assert!(
        context::compact(&config, &mut session, "test-key", true, &tx)
            .await
            .is_err()
    );
    assert_eq!(session.messages, original);
    assert_eq!(session.compactions, 0);
    server.await.unwrap();
}

#[test]
fn retention_is_bounded_and_locks_protect_active_sessions() {
    let f = Fixture::new();
    let config = f.config(None);
    let store = f.store();
    let active = session::Session::new(&config);
    store.save(&active).unwrap();
    let _active_lock = store.session_lock(active.id).unwrap();
    assert!(store.session_lock(active.id).is_err());
    for _ in 0..205 {
        store.save(&session::Session::new(&config)).unwrap();
    }
    store.prune(active.id).unwrap();
    assert!(store.contains(active.id));
    assert!(store.list().unwrap().len() <= 201); // in-use oldest may exceed cap by one
}
