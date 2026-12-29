use a2a_proto::{AgentCapabilities, AgentCard, AgentSkill};
use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub struct RelayConfig {
    pub agent: AgentConfig,
    #[serde(default)]
    pub runners: BTreeMap<String, RunnerConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AgentConfig {
    #[serde(default = "default_agent_name")]
    pub name: String,
    #[serde(default = "default_agent_description")]
    pub description: String,
    #[serde(default = "default_runner_name")]
    pub default_runner: String,
    #[serde(default)]
    pub default_workdir: Option<String>,
    #[serde(default = "default_timeout_secs")]
    pub default_timeout_secs: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RunnerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub description: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub workdir: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

fn default_agent_name() -> String {
    "laptop-relay-agent".to_string()
}

fn default_agent_description() -> String {
    "Always-on A2A worker node powered by a2a-relay".to_string()
}

fn default_runner_name() -> String {
    "dsh".to_string()
}

fn default_timeout_secs() -> u64 {
    1800
}

fn default_true() -> bool {
    true
}

impl RelayConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config file: {}", path.display()))?;
        let cfg: RelayConfig = toml::from_str(&raw)
            .with_context(|| format!("failed to parse TOML config: {}", path.display()))?;
        if cfg.enabled_runner_names().is_empty() {
            return Err(anyhow!(
                "config {} must have at least one enabled runner",
                path.display()
            ));
        }
        Ok(cfg)
    }

    pub fn enabled_runner_names(&self) -> Vec<String> {
        self.runners
            .iter()
            .filter(|(_, r)| r.enabled)
            .map(|(k, _)| k.clone())
            .collect()
    }

    pub fn resolve_runner(&self, requested: Option<&str>) -> Result<(String, RunnerConfig)> {
        let name = requested
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.agent.default_runner);

        let runner = self
            .runners
            .get(name)
            .ok_or_else(|| anyhow!("runner '{}' not found in runners.toml", name))?;

        if !runner.enabled {
            return Err(anyhow!(
                "runner '{}' exists in runners.toml but is disabled (enabled = false)",
                name
            ));
        }

        Ok((name.to_string(), runner.clone()))
    }

    pub fn to_agent_card(&self, public_url: &str) -> AgentCard {
        let skills = self
            .runners
            .iter()
            .filter(|(_, r)| r.enabled)
            .map(|(id, r)| AgentSkill {
                id: id.clone(),
                name: format!("runner:{id}"),
                description: if r.description.is_empty() {
                    format!("Execute tasks via `{}`", r.command)
                } else {
                    r.description.clone()
                },
                tags: vec!["a2a-relay".to_string(), id.clone()],
            })
            .collect();

        AgentCard {
            name: self.agent.name.clone(),
            description: self.agent.description.clone(),
            url: format!("{}/a2a", public_url.trim_end_matches('/')),
            version: env!("CARGO_PKG_VERSION").to_string(),
            capabilities: AgentCapabilities {
                streaming: false,
                push_notifications: false,
                state_transition_history: true,
            },
            default_input_modes: vec!["text/plain".to_string()],
            default_output_modes: vec!["text/plain".to_string()],
            skills,
            default_runner: Some(self.agent.default_runner.clone()),
        }
    }
}
