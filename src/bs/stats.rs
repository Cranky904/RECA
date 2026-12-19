//! Provider usage and presentation milestones, not a context-size estimator.
use serde::{Deserialize, Serialize};

const MILESTONES: [u64; 5] = [25, 50, 75, 90, 95];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub limit: Option<u64>,
    /// False means the denominator is the user's configured budget, not a
    /// provider-reported model context window.
    pub provider_limit: bool,
}
impl Usage {
    pub fn display(&self) -> String {
        match self.limit.filter(|n| *n > 0) {
            Some(limit) => format!(
                "Context: {}/{limit} input tokens{}",
                self.input_tokens,
                if self.provider_limit {
                    " (provider reported)"
                } else {
                    " (configured budget; provider window unavailable)"
                }
            ),
            None => format!(
                "Context: {} input tokens (provider reported; window unavailable)",
                self.input_tokens
            ),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Tracker {
    pub cycle: u32,
    pub seen: u8,
    pub latest: Option<Usage>,
}
impl Tracker {
    pub fn reset(&mut self, cycle: u32) {
        if self.cycle != cycle {
            *self = Self {
                cycle,
                ..Self::default()
            };
        }
    }
    pub fn update(&mut self, usage: Usage) -> Option<String> {
        let mut crossed = Vec::new();
        if let Some(limit) = usage.limit.filter(|n| *n > 0) {
            for (index, milestone) in MILESTONES.into_iter().enumerate() {
                let bit = 1 << index;
                if self.seen & bit == 0
                    && u128::from(usage.input_tokens) * 100
                        >= u128::from(limit) * u128::from(milestone)
                {
                    self.seen |= bit;
                    crossed.push(format!("{milestone}%"));
                }
            }
        }
        let notice = (!crossed.is_empty())
            .then(|| format!("{} · crossed {}", usage.display(), crossed.join(", ")));
        self.latest = Some(usage);
        notice
    }
}

pub fn status(session: &super::session::Session) -> String {
    session
        .renderer_context
        .latest
        .as_ref()
        .filter(|_| session.renderer_context.cycle == session.compactions)
        .map(Usage::display)
        .unwrap_or_else(|| {
            if session.backend == super::cli::Backend::Codex
                && session.compactions == 0
                && let Some(input) = session.usage["inputTokens"].as_u64()
            {
                Usage {
                    input_tokens: input,
                    limit: None,
                    provider_limit: true,
                }
                .display()
            } else {
                "Context: provider usage unavailable; waiting for the next reported usage.".into()
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn milestones_are_once_per_confirmed_cycle_and_survive_restarts() {
        let mut tracker = Tracker::default();
        let report = |n| Usage {
            input_tokens: n,
            limit: Some(100),
            provider_limit: true,
        };
        assert!(tracker.update(report(24)).is_none());
        assert!(tracker.update(report(25)).unwrap().contains("25%"));
        assert!(tracker.update(report(26)).is_none());
        let mut tracker: Tracker =
            serde_json::from_str(&serde_json::to_string(&tracker).unwrap()).unwrap();
        assert!(tracker.update(report(25)).is_none());
        assert!(
            tracker
                .update(report(95))
                .unwrap()
                .contains("50%, 75%, 90%, 95%")
        );
        assert!(tracker.update(report(10)).is_none());
        assert!(tracker.update(report(95)).is_none());
        tracker.reset(0); // Not a new compaction.
        assert!(tracker.update(report(95)).is_none());
        tracker.reset(1);
        assert!(tracker.latest.is_none());
        assert!(tracker.update(report(25)).is_some());
    }
}
