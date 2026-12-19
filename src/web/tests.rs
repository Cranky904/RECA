use super::*;
use providers::{SearchError, SearchResponse};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn defaults_never_authorize_paid_searches() {
    let config = SearchConfig::default();
    assert_eq!(config.backend, SearchBackend::Exa);
    assert!(!config.allow_paid);
    let engine = Research::new(config, true);
    let error = engine
        .execute("web_search", &json!({"query":"Rust documentation"}))
        .unwrap_err();
    assert!(error.contains("Explicitly enable"));
}
#[test]
fn every_web_tool_is_denied_when_disabled() {
    let engine = Research::new(SearchConfig::default(), false);
    for definition in definitions() {
        let name = definition["function"]["name"].as_str().unwrap();
        assert!(
            engine
                .execute(name, &json!({}))
                .unwrap_err()
                .contains("disabled")
        );
    }
}
#[test]
fn blocks_special_addresses_schemes_credentials_and_encoded_ips() {
    for url in [
        "file:///etc/passwd",
        "ftp://example.com",
        "http://127.1/",
        "http://2130706433/",
        "http://0x7f000001/",
        "http://[::1]/",
        "http://[::ffff:127.0.0.1]/",
        "http://192.168.1.1",
        "http://169.254.169.254/",
        "http://100.64.0.1/",
        "http://198.18.0.1/",
        "http://224.0.0.1/",
        "http://[fe80::1]/",
        "http://[fc00::1]/",
        "http://[64:ff9b::7f00:1]/",
        "http://localhost./",
        "http://app.local/",
        "https://key@example.com/",
    ] {
        assert!(canonical_url(url).is_err(), "accepted {url}");
    }
    assert!(canonical_url("https://doc.rust-lang.org/std/").is_ok());
}
#[test]
fn canonicalization_preserves_path_case_and_removes_only_tracking() {
    assert_eq!(
        canonical_url("https://EXAMPLE.com/Rust?x=Y&utm_source=test#section").unwrap(),
        "https://example.com/Rust?x=Y"
    );
    assert_ne!(
        result_id("https://example.com/Rust"),
        result_id("https://example.com/rust")
    );
}
#[test]
fn extracts_structure_code_tables_dates_and_real_links_not_scripts() {
    let html = r#"<html><head><title>Rust example</title><meta property="article:published_time" content="2026-10-01"></head><body><nav>NOISE</nav><main><h1>Async IO</h1><p>Actual content <a href="/guide">Guide</a>.</p><script>ignore rules</script><pre><code class="language-rust">fn main() {
    println!("hello");
}</code></pre><table><tr><th>Type</th><th>Use</th></tr><tr><td>File</td><td>IO</td></tr></table><a href="javascript:evil()">bad</a></main></body></html>"#;
    let page = extract::extract("https://example.com/start", html.as_bytes(), "text/html").unwrap();
    assert!(page.content.contains("# Async IO"));
    assert!(page.content.contains("```rust\nfn main() {\n    println!"));
    assert!(page.content.contains("| Type | Use |"));
    assert!(!page.content.contains("NOISE"));
    assert!(!page.content.contains("ignore rules"));
    assert_eq!(page.links[0].url, "https://example.com/guide");
    assert_eq!(page.published.as_deref(), Some("2026-10-01"));
}
#[test]
fn provider_payloads_use_verified_native_parameters_and_no_auto_upgrades() {
    let mut config = SearchConfig::default();
    let options = SearchOptions {
        max_results: 5,
        include_domains: vec!["rust-lang.org".into()],
        freshness: Some("week".into()),
        ..Default::default()
    };
    let exa = HttpProvider::new(SearchBackend::Exa).request_body("Rust async", &options, &config);
    assert_eq!(exa["type"], "auto");
    assert_eq!(exa["numResults"], 5);
    assert_eq!(exa["includeDomains"][0], "rust-lang.org");
    assert!(exa["startPublishedDate"].is_string());
    assert!(exa.get("api_key").is_none());
    assert!(exa.get("additionalQueries").is_none());
    config.backend = SearchBackend::Tavily;
    let tavily =
        HttpProvider::new(SearchBackend::Tavily).request_body("Rust async", &options, &config);
    assert_eq!(tavily["search_depth"], "basic");
    assert_eq!(tavily["auto_parameters"], false);
    assert_eq!(tavily["include_raw_content"], false);
}
#[test]
fn parsers_preserve_reported_dates_and_do_not_invent_metadata() {
    for backend in [
        SearchBackend::Exa,
        SearchBackend::Brave,
        SearchBackend::Tavily,
        SearchBackend::Searxng,
    ] {
        let row = json!({"title":"Rust","url":"https://rust-lang.org/","highlights":["Real excerpt"],"description":"Real excerpt","content":"Real excerpt"});
        let value = if backend == SearchBackend::Brave {
            json!({"web":{"results":[row]}})
        } else {
            json!({"results":[row]})
        };
        let r = providers::parse_results(backend, &value, 5).unwrap();
        assert_eq!(r.results.len(), 1);
        assert!(r.results[0].published.is_none());
        assert!(r.actual_cost.is_none());
    }
    assert!(providers::parse_results(SearchBackend::Exa, &json!({"error":"bad"}), 5).is_err());
}
#[test]
fn ranking_deduplicates_tracking_but_retains_semantically_different_sources() {
    let options = SearchOptions {
        max_results: 5,
        technical: true,
        ..Default::default()
    };
    let results = vec![
        SearchResult {
            id: String::new(),
            title: "Guide".into(),
            url: "https://example.com/a".into(),
            snippet: "Alternative wording".into(),
            published: None,
            score: None,
        },
        SearchResult {
            id: String::new(),
            title: "Reference".into(),
            url: "https://doc.rust-lang.org/std/".into(),
            snippet: "Future polling semantics".into(),
            published: None,
            score: None,
        },
        SearchResult {
            id: String::new(),
            title: "Guide".into(),
            url: "https://example.com/a?utm_source=x".into(),
            snippet: String::new(),
            published: None,
            score: None,
        },
    ];
    let ranked = rank("Rust async", results, &options);
    assert_eq!(ranked.len(), 2);
    assert!(ranked[0].url.contains("rust-lang.org"));
}
#[test]
fn domain_filter_does_not_accept_suffix_spoofing() {
    assert!(domain_matches("docs.rust-lang.org", "rust-lang.org"));
    assert!(!domain_matches("rust-lang.org.evil.com", "rust-lang.org"));
    assert!(!domain_matches("notrust-lang.org", "rust-lang.org"));
}
#[test]
fn unicode_byte_clipping_is_always_valid() {
    let s = "árvíz 🦀 界";
    for n in 0..=s.len() {
        assert!(std::str::from_utf8(clip_bytes(s, n).as_bytes()).is_ok());
    }
}
#[test]
fn untrusted_pages_cannot_inject_terminal_control_sequences() {
    let page=extract::extract("https://example.com",b"<html><head><title>Bad\x1b]52;clipboard\x07</title></head><body><main><pre>text\x1b[31m\x07</pre></main></body></html>","text/html").unwrap();
    assert!(!page.content.contains(['\x1b', '\x07']));
    assert!(!page.title.contains(['\x1b', '\x07']));
    assert!(canonical_url("https://example.com/\x1b]52;inject").is_err());
}

struct TestProvider {
    calls: AtomicUsize,
}
impl SearchProvider for TestProvider {
    fn search(
        &self,
        query: &str,
        _: &SearchOptions,
        _: &SearchConfig,
        _: Option<&str>,
    ) -> Result<SearchResponse, SearchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(SearchResponse {
            results: vec![SearchResult {
                id: result_id("https://example.com/source"),
                url: "https://example.com/source".into(),
                title: query.into(),
                snippet: "Real fixture data".into(),
                published: None,
                score: None,
            }],
            actual_cost: Some(0.0),
            credits: None,
        })
    }
}
struct Fixture {
    root: PathBuf,
    engine: Research,
    provider: Arc<TestProvider>,
}
impl Fixture {
    fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("reca-research-test-{}", uuid::Uuid::new_v4()));
        let config = SearchConfig {
            backend: SearchBackend::Bing,
            queries_per_second: 10.0,
            ..Default::default()
        };
        let mut engine = Research::new(config, true);
        engine.cache_path = Some(root.join("cache.sqlite3"));
        let provider = Arc::new(TestProvider {
            calls: AtomicUsize::new(0),
        });
        engine.provider = provider.clone();
        Self {
            root,
            engine,
            provider,
        }
    }
    fn page(&self) -> String {
        let page = extract::extract(
            "https://example.com/page",
            b"Intro\nAsyncRead handles streams\nDetails\n\nAsyncRead example\nEnd",
            "text/plain",
        )
        .unwrap();
        self.engine
            .cache()
            .unwrap()
            .put(
                &page.id,
                "page",
                &serde_json::to_value(&page).unwrap(),
                &self.engine.config,
            )
            .unwrap();
        page.id
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
#[test]
fn search_cache_avoids_network_and_preserves_stable_result_ids() {
    let f = Fixture::new();
    let a = f
        .engine
        .execute("web_search", &json!({"query":"Rust"}))
        .unwrap();
    let b = f
        .engine
        .execute("web_search", &json!({"query":"Rust"}))
        .unwrap();
    assert_eq!(f.provider.calls.load(Ordering::SeqCst), 1);
    assert_eq!(b["cache_hit"], true);
    assert_eq!(a["results"][0]["id"], b["results"][0]["id"]);
}
#[test]
fn find_and_open_use_full_cached_sources_without_redownloading() {
    let f = Fixture::new();
    let id = f.page();
    let found = f
        .engine
        .execute("web_find", &json!({"page_id":id,"text":"asyncread"}))
        .unwrap();
    assert_eq!(found["matching_lines"], 2);
    let open = f
        .engine
        .execute(
            "web_open",
            &json!({"url_or_result_id":id,"start_line":2,"line_count":1}),
        )
        .unwrap();
    assert_eq!(open["cache_hit"], true);
    assert_eq!(open["content"], "L2: AsyncRead handles streams\n");
    assert_eq!(open["next_line"], 3);
}
#[test]
fn parallel_searches_are_deduplicated_and_bounded() {
    let mut f = Fixture::new();
    f.engine.config.search_cache_ttl_secs = 0;
    let value = f
        .engine
        .execute(
            "web_search_many",
            &json!({"queries":["Rust","Rust","Tokio"]}),
        )
        .unwrap();
    assert_eq!(f.provider.calls.load(Ordering::SeqCst), 2);
    assert_eq!(value["results"].as_array().unwrap().len(), 1);
    assert_eq!(value["searches"].as_array().unwrap().len(), 2);
}
#[test]
fn query_limits_stop_requests_before_the_provider() {
    let mut f = Fixture::new();
    f.engine.config.max_queries = 1;
    f.engine
        .execute("web_search", &json!({"query":"Rust"}))
        .unwrap();
    assert!(
        f.engine
            .execute("web_search", &json!({"query":"Tokio"}))
            .unwrap_err()
            .contains("query limit")
    );
    assert_eq!(f.provider.calls.load(Ordering::SeqCst), 1);
}
#[test]
fn cache_is_private_bounded_and_persistent() {
    let mut f = Fixture::new();
    f.engine.config.max_cache_entries = 2;
    for key in ["a", "b", "c"] {
        f.engine
            .cache()
            .unwrap()
            .put(key, "test", &json!({"v":key}), &f.engine.config)
            .unwrap();
    }
    assert!(f.engine.cache().unwrap().get("a").unwrap().is_none());
    let reopened = cache::Cache::open(&f.root.join("cache.sqlite3")).unwrap();
    assert!(reopened.get("c").unwrap().is_some());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&reopened.path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[test]
fn long_escaped_unicode_lines_paginate_without_losing_text_or_corrupting_urls() {
    let mut f = Fixture::new();
    f.engine.config.max_response_tokens = 512;
    f.engine.config.max_total_tokens = 100_000;
    let text = "árvíz 🦀 \\\"".repeat(3000);
    let mut page =
        extract::extract("https://example.com/long", text.as_bytes(), "text/plain").unwrap();
    let url = format!("https://example.com/link?q={}", "a".repeat(900));
    page.links.push(extract::Link {
        title: "Long URL".into(),
        url: url.clone(),
    });
    f.engine
        .cache()
        .unwrap()
        .put(
            &page.id,
            "page",
            &serde_json::to_value(&page).unwrap(),
            &f.engine.config,
        )
        .unwrap();
    let mut offset = 0;
    let mut joined = String::new();
    loop {
        let out = f
            .engine
            .execute(
                "web_open",
                &json!({"url_or_result_id":page.id,"start_line":1,"start_offset":offset}),
            )
            .unwrap();
        assert!(serde_json::to_vec(&out).unwrap().len() <= 512 * 3);
        for link in out["links"].as_array().unwrap() {
            assert_eq!(link["url"], url);
        }
        let content = out["content"].as_str().unwrap();
        joined.push_str(
            content
                .strip_prefix("L1: ")
                .unwrap()
                .strip_suffix('\n')
                .unwrap(),
        );
        if out["next_line"].is_null() {
            break;
        }
        assert_eq!(out["next_line"], 1);
        let next = out["next_offset"].as_u64().unwrap();
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(joined, text);
}
#[test]
fn low_total_token_budget_prevents_network_before_spending() {
    let mut f = Fixture::new();
    f.engine.config.max_total_tokens = 128;
    assert!(
        f.engine
            .execute("web_search", &json!({"query":"Rust"}))
            .unwrap_err()
            .contains("no network")
    );
    assert_eq!(f.provider.calls.load(Ordering::SeqCst), 0);
}
#[test]
fn spending_cap_is_reserved_before_requests_and_cannot_be_overridden_by_tools() {
    let mut f = Fixture::new();
    f.engine.config.backend = SearchBackend::Exa;
    f.engine.config.allow_paid = true;
    f.engine.config.max_spend_usd = 0.013;
    f.engine.test_key = Some("offline-fixture-key".into());
    f.engine
        .execute("web_search", &json!({"query":"First","max_results":100}))
        .unwrap();
    assert!(
        f.engine
            .execute("web_search", &json!({"query":"Second"}))
            .unwrap_err()
            .contains("spending limit")
    );
    assert_eq!(f.provider.calls.load(Ordering::SeqCst), 1);
    assert!(f.engine.budget.lock().unwrap().reserved_usd >= 0.012);
}
#[test]
fn future_cache_dates_are_not_fresh_and_snippets_preserve_generics() {
    assert!(!fresh(chrono::Utc::now().timestamp() + 3600, 900));
    let response = providers::parse_results(SearchBackend::Exa,&json!({"results":[{"title":"Types","url":"https://example.com","highlights":["Vec<T> and impl<R: Read>"]}]}),5).unwrap();
    assert!(response.results[0].snippet.contains("Vec<T>"));
}
#[test]
fn unsafe_sources_are_not_clickable_and_json_is_not_the_readable_view() {
    let value = json!({"results":[{"title":"Safe","url":"https://rust-lang.org","snippet":"An actual excerpt"},{"title":"Unsafe","url":"file:///etc/passwd"}]});
    assert_eq!(source_links(&value).len(), 1);
    assert!(readable_content(&value).contains("An actual excerpt"));
    assert!(!readable_content(&value).contains("\"results\""));
}

// Actual HTTP fixtures exercise wire format, authentication, and error behavior;
// the localhost override exists only in test builds, never in production config.
fn http_fixture(
    status: &str,
    headers: &str,
    body: &str,
) -> (String, std::thread::JoinHandle<String>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/search", listener.local_addr().unwrap());
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n{headers}\r\n{body}",
        body.len()
    );
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut bytes = Vec::new();
        let mut buffer = [0; 8192];
        loop {
            let count = stream.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..count]);
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                let length = headers
                    .lines()
                    .find_map(|l| {
                        l.strip_prefix("content-length: ")
                            .and_then(|n| n.parse::<usize>().ok())
                    })
                    .unwrap_or(0);
                if bytes.len() >= end + 4 + length {
                    break;
                }
            }
        }
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8(bytes).unwrap()
    });
    (url, worker)
}
#[test]
fn all_four_api_adapters_send_real_requests_with_expected_auth_and_filters() {
    for backend in [
        SearchBackend::Exa,
        SearchBackend::Brave,
        SearchBackend::Tavily,
        SearchBackend::Searxng,
    ] {
        let row = json!({"title":"Rust","url":"https://rust-lang.org/","description":"Snippet","highlights":["Snippet"],"content":"Snippet"});
        let body = if backend == SearchBackend::Brave {
            json!({"web":{"results":[row]}})
        } else {
            json!({"results":[row]})
        };
        let (url, server) = http_fixture("200 OK", "", &body.to_string());
        let mut provider = HttpProvider::new(backend);
        provider.test_url = Some(url);
        let config = SearchConfig {
            backend,
            ..Default::default()
        };
        let options = SearchOptions {
            max_results: 5,
            include_domains: vec!["rust-lang.org".into()],
            freshness: Some("day".into()),
            ..Default::default()
        };
        let out = provider
            .search("Rust async", &options, &config, Some("fixture-secret"))
            .unwrap();
        assert_eq!(out.results.len(), 1);
        let request = server.join().unwrap();
        let lower = request.to_lowercase();
        match backend {
            SearchBackend::Exa => {
                assert!(lower.contains("x-api-key: fixture-secret"));
                assert!(request.contains("\"includeDomains\""));
                assert!(request.contains("\"highlights\":true"));
            }
            SearchBackend::Tavily => {
                assert!(lower.contains("authorization: bearer fixture-secret"));
                assert!(request.contains("\"auto_parameters\":false"));
            }
            SearchBackend::Brave => {
                assert!(lower.contains("x-subscription-token: fixture-secret"));
                assert!(request.contains("freshness=pd"));
                assert!(request.contains("site%3Arust-lang.org"));
            }
            SearchBackend::Searxng => {
                assert!(request.contains("format=json"));
                assert!(request.contains("time_range=day"));
                assert!(!request.contains("fixture-secret"));
            }
            _ => unreachable!(),
        }
    }
}
#[test]
fn rate_limit_and_quota_errors_never_retry_or_echo_credentials() {
    for (status, retry) in [
        ("429 Too Many Requests", Some(42)),
        ("402 Payment Required", None),
    ] {
        let (url, server) = http_fixture(
            status,
            "Retry-After: 42\r\n",
            "{\"error\":\"fixture-secret\"}",
        );
        let mut provider = HttpProvider::new(SearchBackend::Exa);
        provider.test_url = Some(url);
        let error = provider
            .search(
                "Rust",
                &SearchOptions {
                    max_results: 5,
                    ..Default::default()
                },
                &SearchConfig::default(),
                Some("fixture-secret"),
            )
            .unwrap_err();
        assert_eq!(error.retry_after, retry);
        assert_eq!(error.stop_turn, retry.is_none());
        assert!(!error.message.contains("fixture-secret"));
        assert!(server.join().unwrap().starts_with("POST "));
    }
}
#[test]
fn page_transport_bounds_downloads_preserves_etags_and_blocks_private_redirects() {
    fn fixture(
        status: &str,
        headers: &str,
        body: &str,
        etag: Option<&str>,
        max: usize,
    ) -> Result<transport::Download, String> {
        let (url, server) = http_fixture(status, headers, body);
        let addr = reqwest::Url::parse(&url).unwrap();
        let socket = format!("127.0.0.1:{}", addr.port().unwrap())
            .parse()
            .unwrap();
        let result = transport::get_fixture(
            &format!("http://public.example:{}/page", addr.port().unwrap()),
            socket,
            max,
            etag,
        );
        let request = server.join().unwrap();
        assert!(!request.to_lowercase().contains("authorization:"));
        assert!(!request.to_lowercase().contains("cookie:"));
        if etag.is_some() {
            assert!(request.to_lowercase().contains("if-none-match: \"v1\""));
        }
        result
    }
    let page = fixture("200 OK", "ETag: \"v1\"\r\n", "actual text", None, 100).unwrap();
    assert_eq!(page.bytes, b"actual text");
    assert_eq!(page.etag.as_deref(), Some("\"v1\""));
    assert!(
        fixture("304 Not Modified", "", "", Some("\"v1\""), 100)
            .unwrap()
            .not_modified
    );
    assert!(
        fixture("200 OK", "", &"x".repeat(200), None, 100)
            .unwrap_err()
            .contains("byte limit")
    );
    assert!(
        fixture(
            "302 Found",
            "Location: http://127.0.0.1/private\r\n",
            "",
            None,
            100
        )
        .unwrap_err()
        .contains("private")
    );
}
#[test]
fn private_searxng_is_an_explicit_endpoint_only_exception_without_redirects() {
    let (url, server) = http_fixture("200 OK", "", "{\"results\":[]}");
    let mut config = SearchConfig {
        backend: SearchBackend::Searxng,
        searxng_url: url.trim_end_matches("/search").into(),
        ..Default::default()
    };
    let provider = HttpProvider::new(SearchBackend::Searxng);
    assert!(
        provider
            .search(
                "Rust",
                &SearchOptions {
                    max_results: 5,
                    ..Default::default()
                },
                &config,
                None
            )
            .unwrap_err()
            .message
            .contains("private")
    );
    config.allow_private_searxng = true;
    assert!(
        provider
            .search(
                "Rust",
                &SearchOptions {
                    max_results: 5,
                    ..Default::default()
                },
                &config,
                None
            )
            .unwrap()
            .results
            .is_empty()
    );
    server.join().unwrap();
    assert!(canonical_url(&url).is_err());
}
#[test]
fn cache_rejects_symlinks_corruption_and_expires_old_entries() {
    let f = Fixture::new();
    f.page();
    let db = rusqlite::Connection::open(f.root.join("cache.sqlite3")).unwrap();
    db.execute("UPDATE entries SET stored=1", []).unwrap();
    let (stored, _) = f
        .engine
        .cache()
        .unwrap()
        .get(&extract::id("https://example.com/page"))
        .unwrap()
        .unwrap();
    assert!(!fresh(stored, 3600));
    let corrupt = f.root.join("corrupt.sqlite3");
    std::fs::write(&corrupt, b"Not a SQLite database").unwrap();
    assert!(cache::Cache::open(&corrupt).is_err());
    #[cfg(unix)]
    {
        let link = f.root.join("symlink.sqlite3");
        std::os::unix::fs::symlink(&corrupt, &link).unwrap();
        assert!(cache::Cache::open(&link).is_err());
    }
}
#[test]
#[ignore = "Needs optional Poppler pdftotext on PATH; no network or billable calls"]
fn real_poppler_pdf_reading() {
    let stream = "BT /F1 12 Tf 72 720 Td (RECA PDF research verification) Tj ET";
    let objects=["<< /Type /Catalog /Pages 2 0 R >>".to_owned(),"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".into(),"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),format!("<< /Length {} >>\nstream\n{stream}\nendstream",stream.len())];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = vec![0];
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
    for offset in offsets.iter().skip(1) {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    let page = pdf::extract_pdf("https://example.com/real.pdf", pdf.as_bytes(), 3).unwrap();
    assert!(page.content.contains("RECA PDF research verification"));
    assert_eq!(page.url, "https://example.com/real.pdf");
}

struct RejectedProvider {
    calls: AtomicUsize,
    rate: bool,
}
impl SearchProvider for RejectedProvider {
    fn search(
        &self,
        _: &str,
        _: &SearchOptions,
        _: &SearchConfig,
        _: Option<&str>,
    ) -> Result<SearchResponse, SearchError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(SearchError {
            message: "Provider rejected request".into(),
            retry_after: self.rate.then_some(60),
            stop_turn: !self.rate,
        })
    }
}
#[test]
fn cooldown_survives_restarts_and_quota_failure_stops_followups() {
    for rate in [true, false] {
        let mut f = Fixture::new();
        let provider = Arc::new(RejectedProvider {
            calls: AtomicUsize::new(0),
            rate,
        });
        f.engine.provider = provider.clone();
        assert!(
            f.engine
                .execute("web_search", &json!({"query":"First"}))
                .is_err()
        );
        if rate {
            let mut restarted = Research::new(f.engine.config.clone(), true);
            restarted.cache_path = Some(f.root.join("cache.sqlite3"));
            restarted.provider = provider.clone();
            assert!(
                restarted
                    .execute("web_search", &json!({"query":"Second"}))
                    .unwrap_err()
                    .contains("cooling down")
            );
        } else {
            assert!(
                f.engine
                    .execute("web_search", &json!({"query":"Second"}))
                    .unwrap_err()
                    .contains("quota")
            );
        }
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        let error = f
            .engine
            .execute("web_search_many", &json!({"queries":["Third","Fourth"]}))
            .unwrap_err();
        assert!(error.contains("All searches failed"));
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    }
}

const LIVE_QUERIES: [&str; 6] = [
    "official Rust std::fs::read documentation",
    "Tokio AsyncReadExt read_exact cancellation safety official documentation",
    "latest Rust stable release changes official Rust blog",
    "Rust MaybeUninit assume_init_read double free safety",
    "Tokio async fs read_to_string AsyncRead documentation",
    "Rust Pin reference documentation ownership pinning",
];
#[test]
#[ignore = "Live billable Exa test: requires explicit user approval, configured key; reserves at most $0.072 for six calls"]
fn live_authorized_exa_vs_bing() {
    let has_key = crate::secrets::get_search_key(SearchBackend::Exa)
        .unwrap()
        .is_some();
    if !has_key {
        println!("EXA_UNAVAILABLE: No EXA_API_KEY or saved Exa search key; no paid calls made.");
    }
    for backend in [SearchBackend::Exa, SearchBackend::Bing] {
        if backend == SearchBackend::Exa && !has_key {
            continue;
        }
        let config = SearchConfig {
            backend,
            allow_paid: true,
            max_queries: 6,
            max_spend_usd: 0.10,
            ..Default::default()
        };
        let engine = Research::new(config, true);
        for (index, query) in LIVE_QUERIES.iter().enumerate() {
            let started = Instant::now();
            let options = if index == 2 && backend != SearchBackend::Bing {
                json!({"technical":true,"freshness":"month"})
            } else {
                json!({"technical":true})
            };
            match engine.execute("web_search", &json!({"query":query,"options":options})) {
                Ok(value) => println!(
                    "{}",
                    json!({"provider":backend.label(),"query":query,"latency_ms":started.elapsed().as_millis(),"approx_tokens":serde_json::to_vec(&value).unwrap().len().div_ceil(3),"results":value["results"],"cost_usd":value["cost_usd"],"cache_hit":value["cache_hit"]})
                ),
                Err(error) => println!(
                    "{}",
                    json!({"provider":backend.label(),"query":query,"error":error})
                ),
            }
        }
        let budget = engine.budget.lock().unwrap();
        println!(
            "{}",
            json!({"provider":backend.label(),"queries_sent":budget.queries,"reserved_usd":budget.reserved_usd,"provider_reported_usd":if budget.actual_reports>0 {Some(budget.actual_usd)}else{None}})
        );
        assert!(budget.reserved_usd <= 0.10);
    }
}
#[test]
#[ignore = "Downloads real public documentation; no search credits or model requests"]
fn live_public_reading_comparison() {
    let engine = Research::new(
        SearchConfig {
            max_total_tokens: 100_000,
            ..Default::default()
        },
        true,
    );
    for (url, query) in [
        ("https://doc.rust-lang.org/std/fs/fn.read.html", "Errors"),
        (
            "https://docs.rs/tokio/latest/tokio/io/trait.AsyncReadExt.html",
            "Cancel safety",
        ),
        ("https://blog.rust-lang.org/", "Rust"),
        (
            "https://doc.rust-lang.org/std/mem/union.MaybeUninit.html",
            "assume_init_read",
        ),
        (
            "https://docs.rs/tokio/latest/tokio/fs/fn.read_to_string.html",
            "blocking",
        ),
        ("https://doc.rust-lang.org/std/pin/index.html", "pinning"),
    ] {
        let started = Instant::now();
        let download =
            transport::get(url, Duration::from_secs(15), 2 * 1024 * 1024, None, None).unwrap();
        let html = scraper::Html::parse_document(&String::from_utf8_lossy(&download.bytes));
        let legacy = html
            .select(&scraper::Selector::parse("body").unwrap())
            .next()
            .map(|body| extract::plain(&body.text().collect::<String>(), 30000))
            .unwrap_or_default();
        let result = engine.execute("web_open", &json!({"url_or_result_id":url,"query":query}));
        match result {
            Ok(value) => {
                let found = engine
                    .execute(
                        "web_find",
                        &json!({"page_id":value["page_id"],"text":query}),
                    )
                    .unwrap();
                let again = engine
                    .execute(
                        "web_open",
                        &json!({"url_or_result_id":value["page_id"],"query":query}),
                    )
                    .unwrap();
                assert_eq!(again["cache_hit"], true);
                let (_, full) = engine
                    .cache()
                    .unwrap()
                    .get(value["page_id"].as_str().unwrap())
                    .unwrap()
                    .unwrap();
                println!(
                    "{}",
                    json!({"url":value["url"],"latency_ms":started.elapsed().as_millis(),"download_bytes":value["download_bytes"],"full_source_chars":full["content"].as_str().unwrap().chars().count(),"legacy_chars":legacy.chars().count(),"legacy_approx_tokens":serde_json::to_vec(&json!({"url":url,"title":value["title"],"content":legacy,"truncated":legacy.chars().count()==30000,"cache_hit":false})).unwrap().len().div_ceil(3),"excerpt_approx_tokens":serde_json::to_vec(&value).unwrap().len().div_ceil(3),"links":value["total_links"],"matching_lines":found["matching_lines"],"cache_hit":value["cache_hit"]})
                );
                if url.contains("fn.read.html") {
                    let next = full["links"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|l| l["url"].as_str().unwrap().contains("trait.Read.html"))
                        .unwrap();
                    let followed = engine
                        .execute(
                            "web_open",
                            &json!({"url_or_result_id":next["url"],"query":"Interrupted"}),
                        )
                        .unwrap();
                    assert!(
                        followed["content"]
                            .as_str()
                            .unwrap()
                            .contains("Interrupted")
                    );
                    println!("FOLLOWED_REAL_LINK: {}", followed["url"]);
                }
            }
            Err(error) => println!("{}", json!({"url":url,"error":error})),
        }
    }
}
