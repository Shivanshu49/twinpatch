//! Reads the settings file `twinpatch.toml`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Component, Path};
use std::time::Duration;

use serde::Deserialize;

pub const FILE: &str = "twinpatch.toml";

/// The agents that twinpatch knows without a settings file. The versions are fixed on purpose.
const CLAUDE: &str = "npx --yes @agentclientprotocol/claude-agent-acp@0.120.1";
const CODEX: &str = "npx --yes @agentclientprotocol/codex-acp@2.18.0";

// `deny_unknown_fields` turns a spelling mistake in the file into an error.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub project: Project,
    pub race: Race,
    pub history: History,
    pub screen: Screen,
    pub agents: BTreeMap<String, Agent>,
    pub roles: BTreeMap<String, Role>,
}

/// Visual settings for the terminal screen.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Screen {
    /// False turns off the spinner and the finish reveal. The clock still counts.
    pub motion: bool,
    /// False hides the two ASCII characters ("the twins"). The text stays the same.
    pub twins: bool,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            motion: true,
            twins: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    /// Runs once in each new worktree, for example "npm ci".
    pub setup: Option<String>,
    /// Folders with dependencies, for example "node_modules". twinpatch copies them from the
    /// project if the disk supports copy-on-write. Then the setup does not run.
    pub copy: Vec<String>,
    /// Decides pass or fail, for example "npm test".
    pub check: Option<String>,
    check_timeout_minutes: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Race {
    pub agents: Vec<String>,
    /// The time limit for the setup, and also for each agent.
    timeout_minutes: f64,
}

/// What the history contains. Without these settings, it has only names and numbers.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct History {
    pub save_prompt: bool,
    pub save_code: bool,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            setup: None,
            copy: Vec::new(),
            check: None,
            check_timeout_minutes: 10.0,
        }
    }
}

impl Default for Race {
    fn default() -> Self {
        Self {
            agents: ["claude", "codex"].map(String::from).to_vec(),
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

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub command: String,
}

/// Which agent and model does a part of the team work.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Role {
    pub agent: String,
    pub model: Option<String>,
}

impl Role {
    pub fn describe(&self) -> String {
        let model = self.model.as_deref().map(|model| format!("model {model}"));
        format!(
            "{}, {}",
            self.agent,
            model.unwrap_or("default model".into())
        )
    }
}

impl Config {
    /// Reads the raw text of `twinpatch.toml` in `folder`, or `None` if the file does not exist.
    pub fn read_raw(folder: &Path) -> Result<Option<String>, String> {
        let path = folder.join(FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("cannot read {}: {error}", path.display())),
        }
    }

    /// Reads the file in `folder` and returns both the parsed settings and the exact raw text.
    /// Without a file, it uses the defaults and returns `None` for the raw text.
    pub fn load_with_raw(folder: &Path) -> Result<(Self, Option<String>), String> {
        let path = folder.join(FILE);
        let raw = Self::read_raw(folder)?;
        let config = Self::parse(raw.as_deref().unwrap_or(""))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Ok((config, raw))
    }

    /// Reads the file in `folder`. Without a file, it uses the defaults.
    pub fn load(folder: &Path) -> Result<Self, String> {
        Self::load_with_raw(folder).map(|(config, _)| config)
    }

    fn parse(text: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        for (name, command) in [("claude", CLAUDE), ("codex", CODEX)] {
            config.agents.entry(name.into()).or_insert(Agent {
                command: command.into(),
            });
        }
        // Agent names become folder names and branch names, so "../x" must not be possible.
        // Role names are visible when the user approves something, so they have the same rule.
        let mut names = config.agents.keys().chain(config.roles.keys());
        if let Some(name) = names.find(|name| !is_simple_name(name)) {
            return Err(format!(
                "the name {name:?} is not allowed. Use letters, numbers, - and _"
            ));
        }
        let mut models = config.roles.values().filter_map(|role| role.model.as_ref());
        if let Some(model) =
            models.find(|model| model.is_empty() || crate::agent::one_line(model) != **model)
        {
            return Err(format!(
                "the model {model:?} is empty, or has a line break or a control code"
            ));
        }
        if let Some(folder) = config.project.copy.iter().find(|f| !is_inner_folder(f)) {
            return Err(format!(
                "cannot copy {folder:?}. Use a folder inside the project, for example node_modules"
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

    /// The names of the two agents in a race.
    pub fn racers(&self) -> Result<[&str; 2], String> {
        match &self.race.agents[..] {
            [first, second] if first != second => {
                self.agent(first)?;
                self.agent(second)?;
                Ok([first, second])
            }
            _ => Err("a race needs two different agents. Change `agents` in [race]".into()),
        }
    }

    /// The settings of a role. Without a reviewer, the planner also reviews.
    pub fn role(&self, name: &str) -> Result<&Role, String> {
        let role = match self.roles.get(name) {
            None if name == "reviewer" => return self.role("planner"),
            None => {
                return Err(format!(
                    "team mode needs a role {name:?}. Add this to {FILE}:\n\
                     [roles.{name}]\nagent = \"claude\"\nmodel = \"...\"   # optional"
                ));
            }
            Some(role) => role,
        };
        self.agent(&role.agent).map(|_| role)
    }

    /// The roles that a task in a plan can have.
    pub fn worker_roles(&self) -> Vec<&str> {
        let names = self.roles.keys().map(String::as_str);
        names
            .filter(|name| !["planner", "reviewer"].contains(name))
            .collect()
    }

    pub fn agent(&self, name: &str) -> Result<&Agent, String> {
        self.agents.get(name).ok_or_else(|| {
            let known: Vec<&str> = self.agents.keys().map(String::as_str).collect();
            format!("unknown agent {name:?}. Known agents: {}", known.join(", "))
        })
    }
}

/// The suggested settings file for `folder`. Nothing is written to disk.
pub fn suggested(folder: &Path) -> String {
    let has = |file: &str| folder.join(file).exists();
    let commands = if has("package.json") {
        "setup = \"npm ci\"            # runs once in each worktree\n\
         check = \"npm test\"          # decides pass or fail"
    } else if has("Cargo.toml") {
        "check = \"cargo test\"        # decides pass or fail"
    } else {
        "# setup = \"npm ci\"          # runs once in each worktree\n\
         # check = \"npm test\"        # decides pass or fail"
    };
    format!(
        "# Settings for twinpatch. Never put an API key or token in this file.\n\
         [project]\n{commands}\ncheck_timeout_minutes = 10\n\n\
         [race]\nagents = [\"claude\", \"codex\"]\ntimeout_minutes = 30\n\n\
         [agents.claude]\ncommand = \"{CLAUDE}\"\n\n\
         [agents.codex]\ncommand = \"{CODEX}\"\n"
    )
}

/// Makes a new settings file. It never replaces an existing one.
pub fn create(folder: &Path) -> Result<(), String> {
    let text = suggested(folder);
    let path = folder.join(FILE);
    // `create_new` fails if the file is already there.
    let file = std::fs::File::create_new(&path);
    file.and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| format!("cannot make {}: {error}", path.display()))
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

/// True for a simple path to a folder inside the project, but not to the data of git.
fn is_inner_folder(path: &str) -> bool {
    !path.is_empty()
        && crate::agent::one_line(path) == path
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(name) if name != ".git"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_cannot_change_the_terminal() {
        let role = |name: &str, model: &str| {
            Config::parse(&format!(
                "[roles.{name:?}]\nagent = \"claude\"\nmodel = \"{model}\""
            ))
        };
        assert!(role("worker", "Small Model 4.5 [1m]").is_ok());
        for (name, model) in [
            ("worker", "\\u001b[2Jfake"),
            ("worker", "two\\nlines"),
            ("worker", ""),
            ("a b", "small"),
        ] {
            assert!(role(name, model).is_err(), "{name} {model}");
        }
    }

    #[test]
    fn has_defaults_and_accepts_changes() {
        let config = Config::parse("[agents.claude]\ncommand = \"mine\"").unwrap();
        assert_eq!(config.agent("claude").unwrap().command, "mine");
        assert_eq!(config.agent("codex").unwrap().command, CODEX);
    }

    #[test]
    fn copies_only_folders_inside_the_project() {
        let copy = |folder: &str| Config::parse(&format!("[project]\ncopy = [{folder:?}]"));
        for good in ["node_modules", "web/node_modules", ".venv"] {
            assert_eq!(copy(good).unwrap().project.copy, [good]);
        }
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "a/../../x",
            "/etc",
            "~/x/..",
            ".git",
            "a/.git",
            "a\nb",
        ] {
            assert!(copy(bad).is_err(), "{bad:?}");
        }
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

    #[test]
    fn screen_settings_default_to_true_and_reject_unknown_fields() {
        let defaults = Config::parse("").unwrap();
        assert!(defaults.screen.motion);
        assert!(defaults.screen.twins);

        let off = Config::parse("[screen]\nmotion = false\ntwins = false\n").unwrap();
        assert!(!off.screen.motion);
        assert!(!off.screen.twins);

        assert!(Config::parse("[screen]\ncolor = true\n").is_err());
    }
}
