use super::{SearchBackend, SearchConfig, SearchOptions, transport};
use reqwest::{Url, blocking::Client};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub url: String,
    pub snippet: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
}
#[derive(Debug)]
pub struct SearchResponse {
    pub results: Vec<SearchResult>,
    pub actual_cost: Option<f64>,
    pub credits: Option<u64>,
}
#[derive(Debug)]
pub struct SearchError {
    pub message: String,
    pub retry_after: Option<u64>,
    pub stop_turn: bool,
}
impl From<String> for SearchError {
    fn from(message: String) -> Self {
        Self {
            message,
            retry_after: None,
            stop_turn: false,
        }
    }
}
impl From<&str> for SearchError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
pub trait SearchProvider: Send + Sync {
    fn search(
        &self,
        query: &str,
        options: &SearchOptions,
        config: &SearchConfig,
        key: Option<&str>,
    ) -> Result<SearchResponse, SearchError>;
}
pub struct HttpProvider {
    pub backend: SearchBackend,
    #[cfg(test)]
    pub test_url: Option<String>,
}
impl HttpProvider {
    pub fn new(backend: SearchBackend) -> Self {
        Self {
            backend,
            #[cfg(test)]
            test_url: None,
        }
    }
    pub fn endpoint(&self, config: &SearchConfig) -> Result<Url, String> {
        #[cfg(test)]
        if let Some(url) = &self.test_url {
            return Url::parse(url).map_err(|e| e.to_string());
        }
        let url = match self.backend {
            SearchBackend::Exa => "https://api.exa.ai/search",
            SearchBackend::Brave => "https://api.search.brave.com/res/v1/web/search",
            SearchBackend::Tavily => "https://api.tavily.com/search",
            SearchBackend::Bing => "https://www.bing.com/search",
            SearchBackend::Searxng => {
                if config.searxng_url.trim().is_empty() {
                    return Err("Configure searxng_url in reca/web.json (instance must enable JSON responses)".into());
                }
                let mut base =
                    Url::parse(&config.searxng_url).map_err(|_| "Invalid SearXNG endpoint")?;
                if base.query().is_some() || base.fragment().is_some() {
                    return Err("SearXNG base URL cannot contain a query or fragment".into());
                }
                if !base.path().ends_with('/') {
                    base.set_path(&format!("{}/", base.path()));
                }
                return base.join("search").map_err(|e| e.to_string());
            }
        };
        Url::parse(url).map_err(|e| e.to_string())
    }
    pub fn request_body(
        &self,
        query: &str,
        options: &SearchOptions,
        config: &SearchConfig,
    ) -> Value {
        match self.backend {
            SearchBackend::Exa => {
                let mut v = json!({"query":query,"type":config.effective_mode(),"numResults":options.max_results,
                    "contents":{"highlights":true}});
                if !options.include_domains.is_empty() {
                    v["includeDomains"] = json!(options.include_domains);
                }
                if !options.exclude_domains.is_empty() {
                    v["excludeDomains"] = json!(options.exclude_domains);
                }
                if let Some(start) = options.start_date() {
                    v["startPublishedDate"] = json!(start);
                }
                v
            }
            SearchBackend::Tavily => {
                let mut v = json!({"query":query,"search_depth":config.effective_mode(),"max_results":options.max_results,
                    "include_domains":options.include_domains,"exclude_domains":options.exclude_domains,
                    "include_answer":false,"include_raw_content":false,"auto_parameters":false,"include_usage":true});
                if let Some(range) = options.freshness.as_deref() {
                    v["time_range"] = json!(range);
                }
                v
            }
            _ => Value::Null,
        }
    }
    fn client(&self, url: &Url, config: &SearchConfig) -> Result<Client, String> {
        #[cfg(test)]
        if self.test_url.is_some() {
            return Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(config.timeout_secs))
                .build()
                .map_err(|e| e.to_string());
        }
        transport::client(
            url,
            Duration::from_secs(config.timeout_secs),
            self.backend == SearchBackend::Searxng && config.allow_private_searxng,
        )
    }
}
impl SearchProvider for HttpProvider {
    fn search(
        &self,
        query: &str,
        options: &SearchOptions,
        config: &SearchConfig,
        key: Option<&str>,
    ) -> Result<SearchResponse, SearchError> {
        let url = self.endpoint(config)?;
        let client = self.client(&url, config)?;
        let filtered = options.query_with_domains(query);
        let request = match self.backend {
            SearchBackend::Exa => client
                .post(url)
                .header("x-api-key", key.ok_or("Exa API key missing")?)
                .json(&self.request_body(query, options, config)),
            SearchBackend::Tavily => client
                .post(url)
                .bearer_auth(key.ok_or("Tavily API key missing")?)
                .json(&self.request_body(query, options, config)),
            SearchBackend::Brave => {
                let mut params = vec![
                    ("q", filtered),
                    ("count", options.max_results.to_string()),
                    ("text_decorations", "false".into()),
                    ("extra_snippets", "true".into()),
                    ("result_filter", "web".into()),
                ];
                if let Some(freshness) = &options.freshness {
                    params.push((
                        "freshness",
                        match freshness.as_str() {
                            "day" => "pd",
                            "week" => "pw",
                            "month" => "pm",
                            _ => "py",
                        }
                        .into(),
                    ));
                }
                client
                    .get(url)
                    .header("X-Subscription-Token", key.ok_or("Brave API key missing")?)
                    .query(&params)
            }
            SearchBackend::Searxng => {
                let mut params = vec![
                    ("q", filtered),
                    ("format", "json".into()),
                    ("categories", "general".into()),
                ];
                if let Some(freshness) = &options.freshness {
                    if freshness == "week" {
                        return Err(
                            "SearXNG supports day/month/year, not a weekly freshness filter".into(),
                        );
                    }
                    params.push(("time_range", freshness.clone()));
                }
                client.get(url).query(&params)
            }
            SearchBackend::Bing => {
                if options.freshness.is_some() {
                    return Err("Legacy Bing scraping cannot reliably enforce freshness; select an API provider".into());
                }
                client
                    .get(url)
                    .query(&[("q", filtered), ("count", options.max_results.to_string())])
            }
        };
        let response = request.send().map_err(|_| {
            SearchError::from("Search request failed or timed out; no automatic billable retry")
        })?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = transport::retry_after(&response).map(|s| s.max(1));
            let hint = match status.as_u16() {
                401 | 403 => "check the API key / provider permissions",
                402 | 432 => "provider credit or account quota exhausted",
                429 => "rate limited; no immediate resend",
                _ => "provider request failed",
            };
            return Err(SearchError {
                message: format!(
                    "{} HTTP {status}: {hint}{}",
                    self.backend.label(),
                    retry_after
                        .map(|s| format!("; retry after {s}s"))
                        .unwrap_or_default()
                ),
                retry_after: if status.as_u16() == 429 {
                    Some(retry_after.unwrap_or(30))
                } else {
                    None
                },
                stop_turn: matches!(status.as_u16(), 401 | 402 | 403 | 432),
            });
        }
        let bytes = transport::bounded(response, config.max_page_bytes)?;
        if self.backend == SearchBackend::Bing {
            return Ok(SearchResponse {
                results: parse_bing(&String::from_utf8_lossy(&bytes), options.max_results),
                actual_cost: Some(0.0),
                credits: None,
            });
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(
            |_| "Search provider returned invalid JSON (SearXNG must enable format=json)",
        )?;
        parse_results(self.backend, &value, options.max_results)
    }
}
pub fn parse_results(
    backend: SearchBackend,
    value: &Value,
    max: usize,
) -> Result<SearchResponse, SearchError> {
    let values = if backend == SearchBackend::Brave {
        value.pointer("/web/results")
    } else {
        value.get("results")
    };
    let empty = vec![];
    let values =
        if backend == SearchBackend::Brave && value.get("query").is_some() && values.is_none() {
            &empty
        } else {
            values
                .and_then(Value::as_array)
                .ok_or("Search provider returned no results array")?
        };
    let results = values
        .iter()
        .take(max.min(10))
        .filter_map(|v| {
            let url = v["url"].as_str()?;
            let highlights = v["highlights"].as_array().map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            });
            let snippet = v["description"]
                .as_str()
                .or_else(|| v["content"].as_str())
                .or(highlights.as_deref())
                .unwrap_or("");
            let snippet = if matches!(backend, SearchBackend::Brave | SearchBackend::Searxng) {
                scraper::Html::parse_fragment(snippet)
                    .root_element()
                    .text()
                    .collect::<String>()
            } else {
                snippet.to_owned()
            };
            Some(SearchResult {
                id: super::result_id(url),
                title: super::extract::plain(v["title"].as_str().unwrap_or(""), 200),
                url: url.into(),
                snippet: super::extract::plain(&snippet, 600),
                published: v["publishedDate"]
                    .as_str()
                    .or_else(|| v["published_date"].as_str())
                    .or_else(|| v["page_age"].as_str())
                    .map(str::to_owned),
                score: v["score"].as_f64(),
            })
        })
        .collect();
    Ok(SearchResponse {
        results,
        actual_cost: value.pointer("/costDollars/total").and_then(Value::as_f64),
        credits: value.pointer("/usage/credits").and_then(Value::as_u64),
    })
}
pub fn parse_bing(body: &str, max: usize) -> Vec<SearchResult> {
    let html = scraper::Html::parse_document(body);
    let row = scraper::Selector::parse("li.b_algo").unwrap();
    let link = scraper::Selector::parse("h2 a").unwrap();
    let snippet = scraper::Selector::parse(".b_caption p").unwrap();
    html.select(&row)
        .take(max)
        .filter_map(|e| {
            let a = e.select(&link).next()?;
            let url = a.value().attr("href")?;
            // Bing sometimes wraps links in base64-encoded /ck redirects.
            let url = if let Ok(u) = Url::parse(url) {
                if u.host_str() == Some("www.bing.com") && u.path() == "/ck/a" {
                    use base64::Engine;
                    u.query_pairs()
                        .find(|(k, _)| k == "u")
                        .and_then(|(_, v)| v.strip_prefix("a1").map(str::to_owned))
                        .and_then(|s| {
                            base64::engine::general_purpose::URL_SAFE_NO_PAD
                                .decode(s)
                                .ok()
                        })
                        .and_then(|b| String::from_utf8(b).ok())
                        .unwrap_or_else(|| url.into())
                } else {
                    url.into()
                }
            } else {
                return None;
            };
            Some(SearchResult {
                id: super::result_id(&url),
                url,
                title: super::extract::plain(&a.text().collect::<String>(), 200),
                snippet: e
                    .select(&snippet)
                    .next()
                    .map(|e| super::extract::plain(&e.text().collect::<String>(), 600))
                    .unwrap_or_default(),
                published: None,
                score: None,
            })
        })
        .collect()
}
