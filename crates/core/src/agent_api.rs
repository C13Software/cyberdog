//! Private desktop control channel; secrets never enter public state/events.
use serde::Serialize;
use std::sync::Arc;

#[derive(Clone, Debug, Default, Serialize)]
pub struct AgentApiState {
    pub available: bool,
    pub enabled: bool,
    pub startup_enabled: bool,
    pub mcp_enabled: bool,
    pub port: u16,
    pub key_from_environment: bool,
}
pub enum AgentApiAction {
    Enable(bool),
    Startup(bool),
    Mcp(bool),
    RevealKey,
    GenerateKey,
}
pub struct AgentApiResult {
    pub state: AgentApiState,
    pub key: Option<String>,
}
pub type AgentApiHandler =
    Arc<dyn Fn(AgentApiAction) -> Result<AgentApiResult, crate::Error> + Send + Sync>;
