use super::cli::{Backend, Cli};
use crate::app::ReasoningMode;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{fs, path::PathBuf};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    model: Option<String>,
    backend: Option<Backend>,
    reasoning: Option<String>,
    max_turns: Option<u32>,
    timeout_seconds: Option<u64>,
    command_timeout_seconds: Option<u64>,
    max_context_bytes: Option<usize>,
    compact_threshold: Option<f64>,
    context_tokens: Option<usize>,
    keep_recent_turns: Option<usize>,
    #[serde(default)]
    presentation: super::presentation::Settings,
    #[serde(default)]
    computer: super::computer::Limits,
}
#[derive(Clone)]
pub struct Config {
    pub backend: Backend,
    pub model: Option<String>,
    pub reasoning: ReasoningMode,
    pub workspace: PathBuf,
    pub full_access: bool,
    pub persist: bool,
    pub max_turns: u32,
    pub timeout_seconds: u64,
    pub command_timeout_seconds: u64,
    pub max_context_bytes: usize,
    pub system_prompt: String,
    pub debug: bool,
    pub web_search: bool,
    pub search_config: crate::web::SearchConfig,
    pub compact: bool,
    pub compact_threshold: f64,
    pub context_tokens: usize,
    pub keep_recent_turns: usize,
    pub presentation: super::presentation::Settings,
    pub computer_access: super::computer::Access,
    pub computer_limits: super::computer::Limits,
    pub computer_approvals: Option<tokio::sync::mpsc::Sender<super::computer::Approval>>,
    #[cfg(test)]
    pub test_provider_url: Option<String>,
}
impl Config {
    pub fn load(cli: &Cli) -> Result<Self> {
        let path = dirs::config_dir()
            .context("no config directory")?
            .join("reca/bs.json");
        let saved: Settings = if path.exists() {
            serde_json::from_slice(&fs::read(&path)?)
                .with_context(|| format!("parsing {}", path.display()))?
        } else {
            Settings::default()
        };
        saved.computer.validate()?;
        let (preset, default_reasoning) =
            crate::persistence::coding_defaults(cli.preset.as_deref())?;
        let model = cli
            .model
            .clone()
            .or(saved.model)
            .or_else(|| preset.as_ref().map(|p| p.model.clone()));
        let backend = if cli.codex {
            Backend::Codex
        } else {
            cli.backend
                .or(saved.backend)
                .unwrap_or_else(|| match model.as_deref() {
                    Some(m) if m.starts_with("mock/") => Backend::Mock,
                    Some(m) if !m.starts_with("codex/") => Backend::Openrouter,
                    _ => Backend::Codex,
                })
        };
        let model = match backend {
            Backend::Codex => model
                .filter(|m| cli.model.is_some() || m.starts_with("codex/"))
                .map(|m| m.strip_prefix("codex/").unwrap_or(&m).to_owned()),
            Backend::Openrouter => Some(model.unwrap_or_else(|| "openrouter/auto".into())),
            Backend::Mock => model,
        };
        let reasoning = match cli.reasoning.as_deref().or(saved.reasoning.as_deref()) {
            Some(s) => reasoning(s)?,
            None => default_reasoning,
        };
        let max_turns = cli
            .max_turns
            .or(saved.max_turns)
            .or_else(|| {
                if cli.persist {
                    None
                } else {
                    preset.as_ref().map(|p| u32::from(p.max_tool_rounds))
                }
            })
            .unwrap_or(if cli.persist { 64 } else { 16 });
        let timeout_seconds = cli
            .timeout
            .or(saved.timeout_seconds)
            .unwrap_or(if cli.persist { 3600 } else { 1200 });
        let command_timeout_seconds = saved.command_timeout_seconds.unwrap_or(120);
        let max_context_bytes = saved.max_context_bytes.unwrap_or(512 * 1024);
        if !(1..=256).contains(&max_turns)
            || !(1..=86400).contains(&timeout_seconds)
            || !(1..=600).contains(&command_timeout_seconds)
            || !(16384..=8 * 1024 * 1024).contains(&max_context_bytes)
        {
            bail!("invalid RECA-BS limits in {}", path.display());
        }
        if cli.mock_script.is_some() && backend != Backend::Mock {
            bail!("--mock-script requires --backend mock");
        }
        let workspace = fs::canonicalize(&cli.workspace).context("workspace does not exist")?;
        if !workspace.is_dir() {
            bail!("workspace must be a directory");
        }
        Ok(Self {
            backend,
            model,
            reasoning,
            workspace,
            full_access: cli.full_access,
            persist: cli.persist,
            max_turns,
            timeout_seconds,
            command_timeout_seconds,
            max_context_bytes,
            system_prompt: preset.map(|p| p.system_prompt).unwrap_or_default(),
            debug: cli.debug,
            presentation: saved.presentation,
            // Full access is the invocation's desktop grant too. Never restore
            // it from presets, settings, or saved session capabilities.
            computer_access: if cli.full_access {
                super::computer::Access::Control
            } else {
                super::computer::Access::Off
            },
            computer_limits: saved.computer,
            computer_approvals: None,
            web_search: !cli.disable_web_search,
            search_config: crate::web::load_config().map_err(anyhow::Error::msg)?,
            compact: cli.compact,
            compact_threshold: saved.compact_threshold.unwrap_or(0.8).clamp(0.2, 0.95),
            context_tokens: saved
                .context_tokens
                .unwrap_or(128_000)
                .clamp(4096, 2_000_000),
            keep_recent_turns: saved.keep_recent_turns.unwrap_or(3).clamp(1, 20),
            #[cfg(test)]
            test_provider_url: None,
        })
    }
    pub async fn completion(
        &self,
        key: &str,
        messages: &[serde_json::Value],
        tools: serde_json::Value,
        reasoning: ReasoningMode,
        tx: &tokio::sync::mpsc::UnboundedSender<crate::provider::ProviderEvent>,
    ) -> Result<crate::provider::Completion, String> {
        // Private checkpoint tags are not part of either provider's protocol.
        let messages = messages
            .iter()
            .cloned()
            .map(|mut message| {
                if let Some(object) = message.as_object_mut() {
                    object.remove("reca_bs_computer_image");
                    object.remove(crate::provider::TOOL_IMAGE_CALL_ID_FIELD);
                }
                message
            })
            .collect::<Vec<_>>();
        #[cfg(test)]
        if let Some(base) = &self.test_provider_url {
            return crate::openrouter::completion_at(
                key,
                self.model.as_deref().unwrap_or("openrouter/auto"),
                &messages,
                tools,
                reasoning,
                tx,
                base,
            )
            .await;
        }
        crate::openrouter::completion_with_tools(
            key,
            self.model.as_deref().unwrap_or("openrouter/auto"),
            &messages,
            tools,
            reasoning,
            tx,
        )
        .await
    }
}
pub fn reasoning(s: &str) -> Result<ReasoningMode> {
    Ok(match s {
        "default" => ReasoningMode::Default,
        "none" | "off" => ReasoningMode::Off,
        "minimal" => ReasoningMode::Minimal,
        "low" => ReasoningMode::Low,
        "medium" => ReasoningMode::Medium,
        "high" => ReasoningMode::High,
        "xhigh" => ReasoningMode::XHigh,
        "max" => ReasoningMode::Max,
        _ => bail!("unsupported reasoning effort {s:?}"),
    })
}
pub fn effort(r: ReasoningMode) -> Option<&'static str> {
    match r {
        ReasoningMode::Default => None,
        ReasoningMode::Off => Some("none"),
        ReasoningMode::Minimal => Some("minimal"),
        ReasoningMode::Low => Some("low"),
        ReasoningMode::Medium => Some("medium"),
        ReasoningMode::High => Some("high"),
        ReasoningMode::XHigh => Some("xhigh"),
        ReasoningMode::Max => Some("max"),
    }
}
