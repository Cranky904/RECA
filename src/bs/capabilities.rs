//! Extension contracts. These are not advertised as model tools until a backend
//! implements them and the permission boundary authorizes their use.
use anyhow::{Result, bail};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[derive(Debug, Clone, Copy, Default)]
pub struct Capabilities {
    pub screen_capture: bool,
    pub computer_control: bool,
    pub background_terminals: bool,
    pub child_agents: bool,
}
#[derive(Debug)]
pub struct Screenshot {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}
/// RECA's Hyprland ComputerSession can be adapted here. A capture must be a
/// validated image, and its filesystem write must pass the workspace policy.
pub trait ScreenCapture {
    fn capture(&mut self) -> Result<Screenshot>;
}
pub trait ComputerControl: ScreenCapture {
    fn click(&mut self, x: u32, y: u32) -> Result<()>;
    fn type_text(&mut self, text: &str) -> Result<()>;
    fn press_key(&mut self, key: &str) -> Result<()>;
}
/// PTY hosts should return opaque IDs, not raw process IDs, and own process-group
/// cleanup. The runtime owns sessions; renderers only consume bounded output.
pub trait BackgroundTerminals {
    fn start(&mut self, command: &str) -> Result<String>;
    fn write(&mut self, id: &str, input: &[u8]) -> Result<()>;
    fn poll(&mut self, id: &str, max_bytes: usize) -> Result<Vec<u8>>;
    fn stop(&mut self, id: &str) -> Result<()>;
}
/// Shared admission control for future child-agent adapters. Limits must be
/// inherited by descendants, not recreated for each child.
#[derive(Clone)]
pub struct ChildBudget {
    slots: Arc<Semaphore>,
    max_depth: u8,
    allowed: bool,
}
impl ChildBudget {
    pub fn new(full_access: bool, concurrency: usize, max_depth: u8) -> Result<Self> {
        if !(1..=4).contains(&concurrency) || max_depth > 2 {
            bail!("child-agent limits exceed supported bounds");
        }
        Ok(Self {
            slots: Arc::new(Semaphore::new(concurrency)),
            max_depth,
            allowed: full_access,
        })
    }
    pub fn reserve(&self, depth: u8) -> Result<OwnedSemaphorePermit> {
        if !self.allowed {
            bail!("workspace-only mode forbids child agents");
        }
        if depth == 0 || depth > self.max_depth {
            bail!("child recursion limit reached");
        }
        Ok(self.slots.clone().try_acquire_owned()?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn child_limits_share_slots_and_enforce_workspace_mode() {
        assert!(ChildBudget::new(false, 2, 1).unwrap().reserve(1).is_err());
        let budget = ChildBudget::new(true, 1, 1).unwrap();
        let slot = budget.reserve(1).unwrap();
        assert!(budget.clone().reserve(1).is_err());
        assert!(budget.reserve(2).is_err());
        drop(slot);
        assert!(budget.reserve(1).is_ok());
    }
}
