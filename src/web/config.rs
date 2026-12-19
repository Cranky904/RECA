use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchBackend {
    #[default]
    Exa,
    Brave,
    Tavily,
    Searxng,
    Bing,
}
impl SearchBackend {
    pub const ALL: [Self; 5] = [
        Self::Exa,
        Self::Brave,
        Self::Tavily,
        Self::Searxng,
        Self::Bing,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Exa => "Exa",
            Self::Brave => "Brave",
            Self::Tavily => "Tavily",
            Self::Searxng => "SearXNG",
            Self::Bing => "Bing (legacy)",
        }
    }
    pub fn key_name(self) -> &'static str {
        match self {
            Self::Exa => "EXA_API_KEY",
            Self::Brave => "BRAVE_SEARCH_API_KEY",
            Self::Tavily => "TAVILY_API_KEY",
            _ => "",
        }
    }
    pub fn paid(self) -> bool {
        matches!(self, Self::Exa | Self::Brave | Self::Tavily)
    }
    pub fn modes(self) -> &'static [&'static str] {
        match self {
            Self::Exa => &["auto", "fast", "instant"],
            Self::Tavily => &["basic", "advanced"],
            _ => &["auto"],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    pub backend: SearchBackend,
    pub mode: String,
    pub allow_paid: bool,
    pub max_results: usize,
    // Kept for settings compatibility; the new engine never secretly rewrites
    // queries or retries billable searches.
    pub max_retry_queries: usize,
    pub relevance_threshold: f64,
    pub searxng_url: String,
    pub allow_private_searxng: bool,
    pub max_queries: usize,
    pub max_pages: usize,
    pub max_response_tokens: usize,
    pub max_total_tokens: usize,
    pub max_spend_usd: f64,
    pub timeout_secs: u64,
    pub queries_per_second: f64,
    pub search_cache_ttl_secs: u64,
    pub page_cache_ttl_secs: u64,
    pub max_page_bytes: usize,
    pub max_cache_entries: usize,
    pub max_cache_bytes: usize,
}
impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            backend: SearchBackend::Exa,
            mode: "auto".into(),
            allow_paid: false,
            max_results: 5,
            max_retry_queries: 0,
            relevance_threshold: 2.0,
            searxng_url: String::new(),
            allow_private_searxng: false,
            max_queries: 16,
            max_pages: 16,
            max_response_tokens: 1800,
            max_total_tokens: 24000,
            max_spend_usd: 0.10,
            timeout_secs: 15,
            queries_per_second: 2.0,
            search_cache_ttl_secs: 900,
            page_cache_ttl_secs: 3600,
            max_page_bytes: 2 * 1024 * 1024,
            max_cache_entries: 256,
            max_cache_bytes: 64 * 1024 * 1024,
        }
    }
}
impl SearchConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=10).contains(&self.max_results)
            || !(1..=100).contains(&self.max_queries)
            || !(1..=100).contains(&self.max_pages)
            || !(128..=8000).contains(&self.max_response_tokens)
            || !(128..=200000).contains(&self.max_total_tokens)
            || !self.max_spend_usd.is_finite()
            || !(0.0..=100.0).contains(&self.max_spend_usd)
            || !(1..=60).contains(&self.timeout_secs)
            || !self.queries_per_second.is_finite()
            || !(0.1..=10.0).contains(&self.queries_per_second)
            || !(16384..=8 * 1024 * 1024).contains(&self.max_page_bytes)
            || !(1..=2000).contains(&self.max_cache_entries)
            || !(1024 * 1024..=256 * 1024 * 1024).contains(&self.max_cache_bytes)
            || self.search_cache_ttl_secs > 86400
            || self.page_cache_ttl_secs > 604800
        {
            return Err("Invalid web research limits in reca/web.json".into());
        }
        let mode = self.effective_mode();
        if !self.backend.modes().contains(&mode) {
            return Err(format!(
                "Unsupported {} search mode: {mode}",
                self.backend.label()
            ));
        }
        Ok(())
    }
    pub fn effective_mode(&self) -> &str {
        if self.backend == SearchBackend::Tavily && self.mode == "auto" {
            "basic"
        } else {
            &self.mode
        }
    }
}
pub fn config_path() -> Result<PathBuf, String> {
    Ok(dirs::config_dir()
        .ok_or("No user config directory")?
        .join("reca/web.json"))
}
pub fn load_config() -> Result<SearchConfig, String> {
    let path = config_path()?;
    let value: SearchConfig = if path.exists() {
        serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| format!("Invalid web settings: {e}"))?
    } else {
        // Preserve an existing user's explicit Bing preference, but use Exa
        // (unapproved) for new installations. Both applications share this.
        let legacy = path.with_file_name("settings.json");
        let legacy = fs::read(legacy)
            .ok()
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let mut config: SearchConfig = legacy
            .as_ref()
            .and_then(|v| v.get("search").cloned())
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        if let Some(ttl) = legacy.and_then(|v| {
            v.pointer("/recall/web_cache_ttl_secs")
                .and_then(serde_json::Value::as_u64)
        }) {
            config.page_cache_ttl_secs = ttl.min(604800);
        }
        config
    };
    value.validate()?;
    Ok(value)
}
pub fn save_config(config: &SearchConfig) -> Result<(), String> {
    config.validate()?;
    crate::secrets::save_private_json(&config_path()?, config).map_err(|e| e.to_string())
}
