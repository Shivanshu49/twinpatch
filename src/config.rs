//! Reads the settings file `twinpatch.toml`.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

pub const FILE: &str = "twinpatch.toml";

/// The agents that twinpatch knows without a settings file. The versions are fixed on purpose.
const CLAUDE: &str = "npx --yes @agentclientprotocol/claude-agent-acp@0.120.1";
const CODEX: &str = "npx --yes @agentclientprotocol/codex-acp@2.18.0";

// `deny_unknown_fields` turns a spelling mistake in the file into an error.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub project: Project,
    pub race: Race,
    pub agents: BTreeMap<String, Agent>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    /// Runs once in each new worktree, for example "npm ci".
    pub setup: Option<String>,
    /// Decides pass or fail, for example "npm test".
    pub check: Option<String>,
    check_timeout_minutes: f64,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Race {
    /// The time limit for the setup, and also for each agent.
    timeout_minutes: f64,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            setup: None,
            check: None,
            check_timeout_minutes: 10.0,
        }
    }
}

impl Default for Race {
    fn default() -> Self {
        Self {
            timeout_minutes: 30.0,
        }
    }
}

impl Project {
    pub fn check_limit(&self) -> Duration {
        Duration::from_secs_f64(self.check_timeout_minutes * 60.0)
    }
}

impl Race {
    pub fn limit(&self) -> Duration {
        Duration::from_secs_f64(self.timeout_minutes * 60.0)
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub command: String,
}

impl Config {
    /// Reads the file in `folder`. Without a file, it uses the defaults.
    pub fn load(folder: &Path) -> Result<Self, String> {
        let path = folder.join(FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
        };
        Self::parse(&text).map_err(|error| format!("{}: {error}", path.display()))
    }

    fn parse(text: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        for (name, command) in [("claude", CLAUDE), ("codex", CODEX)] {
            config.agents.entry(name.into()).or_insert(Agent {
                command: command.into(),
            });
        }
        // Agent names become folder names and branch names, so "../x" must not be possible.
        if let Some(name) = config.agents.keys().find(|name| !is_simple_name(name)) {
            return Err(format!(
                "agent name {name:?} is not allowed. Use letters, numbers, - and _"
            ));
        }
        for minutes in [
            config.project.check_timeout_minutes,
            config.race.timeout_minutes,
        ] {
            // One day is the maximum. This also refuses "nan" and negative numbers.
            if !(minutes > 0.0 && minutes <= 1440.0) {
                return Err("a timeout must be more than 0 and at most 1440 minutes".into());
            }
        }
        Ok(config)
    }

    pub fn agent(&self, name: &str) -> Result<&Agent, String> {
        self.agents.get(name).ok_or_else(|| {
            let known: Vec<&str> = self.agents.keys().map(String::as_str).collect();
            format!("unknown agent {name:?}. Known agents: {}", known.join(", "))
        })
    }
}

/// True for names that are safe as a folder name and as a part of a branch name.
pub fn is_simple_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_defaults_and_accepts_changes() {
        let config = Config::parse("[agents.claude]\ncommand = \"mine\"").unwrap();
        assert_eq!(config.agent("claude").unwrap().command, "mine");
        assert_eq!(config.agent("codex").unwrap().command, CODEX);
    }

    #[test]
    fn rejects_mistakes() {
        assert!(Config::parse("[agent.claude]\ncommand = \"x\"").is_err());
        assert!(Config::parse("[agents.\"../x\"]\ncommand = \"x\"").is_err());
        for minutes in ["0", "-1", "nan", "inf", "2000"] {
            assert!(Config::parse(&format!("[race]\ntimeout_minutes = {minutes}")).is_err());
        }
        assert!(Config::parse("[agents.\"-x\"]\ncommand = \"x\"").is_err());
    }
}
