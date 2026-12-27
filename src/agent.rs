//! Talks to one coding agent with ACP (Agent Client Protocol).
//!
//! This is the only file that knows ACP, and the only file that knows about vendors.
//! Everything that an agent sends is untrusted, so this file cleans it before other files see it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::schema::{
    ContentBlock, InitializeRequest, NewSessionRequest, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOption, SessionConfigSelectOptions, SessionId, SessionModeState,
    SessionNotification, SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest,
    StopReason, TextContent,
};
use agent_client_protocol::v1::{ConnectionTo, schema};
use agent_client_protocol::{
    AcpAgent, AcpAgentConfig, Agent, Client, Error, ErrorCode, UntypedMessage,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};

use crate::process;

/// What an agent tells the rest of the program.
#[derive(Debug)]
pub enum Event {
    /// The work reaches a new stage: "setup", "working" or "check".
    Stage(String),
    /// A part of the answer.
    Text(String),
    /// The agent starts to use a tool, for example "Edit main.rs".
    Tool(String),
    /// Something that the user should know.
    Warning(String),
    /// Someone needs a yes or no. Send `true` only if the user said yes.
    Question {
        /// For example "asks for permission".
        intro: &'static str,
        text: String,
        /// For example "Allow this one time?".
        prompt: &'static str,
        answer: oneshot::Sender<bool>,
    },
}

/// The total cost of a session, as the agent reported it. twinpatch never calculates a cost.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Cost {
    pub amount: f64,
    pub currency: String,
}

impl Cost {
    pub fn new(amount: f64, currency: &str) -> Self {
        let currency = currency.into();
        Self { amount, currency }
    }
}

impl std::fmt::Display for Cost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        // Very small amounts need more digits, or they would look like zero.
        let digits = if self.amount > 0.0 && self.amount < 0.01 {
            4
        } else {
            2
        };
        match self.currency.as_str() {
            "USD" => write!(formatter, "${:.digits$}", self.amount),
            currency => write!(formatter, "{:.digits$} {currency}", self.amount),
        }
    }
}

/// Events together with the name of the agent that they come from.
pub type Events = mpsc::Sender<(String, Event)>;

/// Becomes `true` when the agent must stop.
pub type Stop = watch::Receiver<bool>;

/// One task for one agent.
pub struct Job {
    pub name: String,
    pub command: String,
    /// The name or ID of a model. `None` keeps the default of the agent.
    pub model: Option<String>,
    /// The agent must not change files. All its permission questions get a "no".
    pub read_only: bool,
    pub run: String,
    pub folder: PathBuf,
    /// A free port, for the variable PORT.
    pub port: u16,
    pub prompt: String,
    pub limit: Duration,
}

/// What an agent leaves after its work.
#[derive(Default)]
pub struct Report {
    /// The last cost that the agent reported.
    pub cost: Option<Cost>,
    /// Everything that it wrote, up to a limit.
    pub text: String,
    /// How long it waited for answers of the user. This is not work.
    pub waited: Duration,
}

/// The maximum size of the text in a report. A plan or a review is much smaller.
const MAX_TEXT: usize = 1_000_000;

/// The mode of Codex for reading. Claude has no such mode, so there `ASKING_MODES` must do.
const READING_MODE: &str = "read-only";

/// Modes in which an agent asks the user before it does something risky.
/// Claude calls it "default" and Codex calls it "workspace-write". Both start in another mode.
const ASKING_MODES: [&str; 2] = ["default", "workspace-write"];

/// twinpatch never opens a login page. It only names the official commands.
pub const SIGN_IN_HELP: &str = "Claude Code: `claude auth status` and `claude auth login`. \
                                Codex: `codex login status` and `codex login`.";

/// Starts the agent, sends the prompt and waits until the agent is finished.
/// When this function returns, the agent process is stopped.
/// `report` also has content if the agent fails.
pub async fn run(job: Job, events: Events, stop: Stop, report: &mut Report) -> Result<(), String> {
    let command = split_command(&job.command)?;
    let (program, arguments) = process::guarded(&job.run, &job.folder, job.port, &command)?;
    let agent = AcpAgent::new(AcpAgentConfig::new(program).args(arguments));

    let (name, limit) = (job.name.clone(), job.limit);
    // This text says which vendor the agent is from.
    let vendor = format!("{name} {}", job.command);
    let (for_updates, for_questions) = (events.clone(), events.clone());
    let for_talk = events.clone();
    let (updates_name, questions_name) = (name.clone(), name.clone());

    let read_only = job.read_only;
    let shared = Arc::new(Mutex::new(Report::default()));
    let (for_report, for_waiting) = (shared.clone(), shared.clone());

    let result = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _connection| {
                if let SessionUpdate::UsageUpdate(usage) = &notification.update
                    && let Some(cost) = usage.cost.as_ref().and_then(check_cost)
                    && let Ok(mut report) = for_report.lock()
                {
                    report.cost = Some(cost);
                }
                if let Some(event) = translate(notification.update) {
                    if let (Event::Text(text), Ok(mut report)) = (&event, for_report.lock())
                        && report.text.len() < MAX_TEXT
                    {
                        report.text += text;
                    }
                    // An error means that nobody listens any more. Then the event is not needed.
                    let _ = for_updates.send((updates_name.clone(), event)).await;
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: RequestPermissionRequest, responder, _connection| {
                let (answer, reply) = oneshot::channel();
                let text = question_text(&request);
                if read_only {
                    // Saying "no" without a question is safe. Only a "yes" needs the user.
                    let event = Event::Tool(format!("rejected, because it only reads: {text}"));
                    let _ = for_questions.send((questions_name.clone(), event)).await;
                    return responder.respond(permission_answer(&request, false));
                }
                let event = Event::Question {
                    intro: "asks for permission",
                    text,
                    prompt: "Allow this one time?",
                    answer,
                };
                let asked = Instant::now();
                let _ = for_questions.send((questions_name.clone(), event)).await;
                // No reply counts as "no".
                let allowed = reply.await.unwrap_or(false);
                if let Ok(mut report) = for_waiting.lock() {
                    report.waited += asked.elapsed();
                }
                responder.respond(permission_answer(&request, allowed))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |connection: ConnectionTo<Agent>| {
            // The first of these three to finish wins. The SDK then stops the agent process.
            tokio::select! {
                result = talk(&connection, &job, &for_talk) => result,
                () = stopped(stop) => Ok(Err("stopped".into())),
                () = tokio::time::sleep(limit) => Ok(Err(format!(
                    "not finished after {:.1} minutes, so it was stopped", limit.as_secs_f64() / 60.0
                ))),
            }
        })
        .await;

    if let Ok(mut shared) = shared.lock() {
        *report = std::mem::take(&mut *shared);
    }
    // Some agents do not send an error. They write a short text and stop normally.
    if matches!(result, Ok(Ok(())))
        && report.text.len() < 500
        && let Some(help) = key_help(&vendor, &report.text)
    {
        let _ = events.send((name.clone(), Event::Warning(help))).await;
    }
    match result {
        Ok(result) => result,
        Err(error) => {
            let message = explain(&name, &error);
            let help = key_help(&vendor, &message).map(|help| format!("\n{help}"));
            Err(message + &help.unwrap_or_default())
        }
    }
}

/// What the user can do if a message says that an API key is wrong.
/// twinpatch only names the variable. It never reads it.
fn key_help(vendor: &str, message: &str) -> Option<String> {
    let message = message.to_lowercase();
    let signs = [
        "invalid api key",
        "invalid_api_key",
        "invalid x-api-key",
        "incorrect api key",
    ];
    if !signs.iter().any(|sign| message.contains(sign)) {
        return None;
    }
    let variable = if vendor.contains("claude") {
        "ANTHROPIC_API_KEY"
    } else if vendor.contains("codex") {
        "OPENAI_API_KEY"
    } else {
        "the matching variable of this agent, for example ANTHROPIC_API_KEY or OPENAI_API_KEY"
    };
    Some(format!(
        "The agent says that an API key is wrong. Check {variable}. \
         twinpatch does not read, show or save the key."
    ))
}

/// Waits until the user or a signal asks for a stop.
pub async fn stopped(mut stop: Stop) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        // The sender is gone, so no stop can come any more.
        std::future::pending().await
    }
}

/// The conversation. The outer `Result` is a protocol error, the inner one is a message for people.
async fn talk(
    connection: &ConnectionTo<Agent>,
    job: &Job,
    events: &Events,
) -> Result<Result<(), String>, Error> {
    connection
        .send_request(InitializeRequest::new(ProtocolVersion::V1))
        .block_task()
        .await?;
    let session = connection
        .send_request(NewSessionRequest::new(job.folder.clone()))
        .block_task()
        .await?;
    let id = session.session_id;
    if let Some(model) = &job.model {
        let options = session.config_options.unwrap_or_default();
        if let Err(problem) = set_model(connection, &id, &options, model).await? {
            return Ok(Err(problem));
        }
    }
    if let Some(modes) = session.modes {
        set_mode(connection, &id, &modes, job, events).await?;
    }

    let prompt = vec![ContentBlock::Text(TextContent::new(job.prompt.clone()))];
    let answer = connection
        .send_request(PromptRequest::new(id, prompt))
        .block_task()
        .await?;
    let warning = match answer.stop_reason {
        StopReason::EndTurn => return Ok(Ok(())),
        StopReason::MaxTokens => "it stopped early, because it reached its token limit",
        StopReason::MaxTurnRequests => "it stopped early, because it reached its request limit",
        StopReason::Refusal => return Ok(Err("the agent refused the task".into())),
        other => return Ok(Err(format!("the agent stopped: {other:?}"))),
    };
    let event = Event::Warning(warning.into());
    let _ = events.send((job.name.clone(), event)).await;
    Ok(Ok(()))
}

/// Changes the model. The settings can have the ID of a model or its name.
async fn set_model(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    options: &[SessionConfigOption],
    wanted: &str,
) -> Result<Result<(), String>, Error> {
    let model = options.iter().find_map(|option| match &option.kind {
        SessionConfigKind::Select(select)
            if option.category == Some(SessionConfigOptionCategory::Model) =>
        {
            Some((&option.id, select))
        }
        _ => None,
    });
    let Some((id, select)) = model else {
        return Ok(Err(format!(
            "this agent cannot change its model, so remove model = {wanted:?} from the settings"
        )));
    };
    let choices: Vec<&SessionConfigSelectOption> = match &select.options {
        SessionConfigSelectOptions::Ungrouped(choices) => choices.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => {
            groups.iter().flat_map(|group| &group.options).collect()
        }
        _ => Vec::new(),
    };
    let found = choices.iter().find(|choice| {
        choice.value.to_string() == wanted || choice.name.eq_ignore_ascii_case(wanted)
    });
    let Some(found) = found else {
        let known: Vec<String> = choices
            .iter()
            .map(|c| one_line(&c.value.to_string()))
            .collect();
        return Ok(Err(format!(
            "this agent has no model {wanted:?}. It has: {}",
            known.join(", ")
        )));
    };
    if found.value != select.current_value {
        let request =
            SetSessionConfigOptionRequest::new(session.clone(), id.clone(), found.value.clone());
        connection.send_request(request).block_task().await?;
    }
    Ok(Ok(()))
}

/// Makes sure that the agent asks the user, instead of deciding by itself.
async fn set_mode(
    connection: &ConnectionTo<Agent>,
    session: &SessionId,
    modes: &SessionModeState,
    job: &Job,
    events: &Events,
) -> Result<(), Error> {
    let available = |wanted: &str| {
        let mut all = modes.available_modes.iter();
        all.find(|mode| *mode.id.0 == *wanted).map(|mode| &mode.id)
    };
    let reading = available(READING_MODE).filter(|_| job.read_only);
    let asking = || ASKING_MODES.iter().find_map(|wanted| available(wanted));
    let Some(mode) = reading.or_else(asking) else {
        let current = clean(&modes.current_mode_id.to_string());
        let text = format!(
            "twinpatch does not know the permission modes of this agent. \
             It is in mode {current:?} and may act without asking you."
        );
        let _ = events.send((job.name.clone(), Event::Warning(text))).await;
        return Ok(());
    };
    if *mode != modes.current_mode_id {
        connection
            .send_request(SetSessionModeRequest::new(session.clone(), mode.clone()))
            .block_task()
            .await?;
    }
    Ok(())
}

/// Turns an ACP update into an event. Updates that twinpatch does not use become `None`.
fn translate(update: SessionUpdate) -> Option<Event> {
    match update {
        SessionUpdate::AgentMessageChunk(chunk) => match chunk.content {
            ContentBlock::Text(text) => Some(Event::Text(hide_keys(&clean(&text.text)))),
            _ => None,
        },
        SessionUpdate::ToolCall(call) => Some(Event::Tool(one_line(&call.title))),
        _ => None,
    }
}

/// Accepts only a cost that makes sense, because it comes from outside.
fn check_cost(cost: &schema::Cost) -> Option<Cost> {
    let currency = one_line(&cost.currency);
    let good = cost.amount.is_finite() && cost.amount >= 0.0 && currency.len() <= 8;
    good.then(|| Cost::new(cost.amount, &currency))
}

/// The question for the user. It shows everything, because the user decides from this text.
fn question_text(request: &RequestPermissionRequest) -> String {
    let fields = &request.tool_call.fields;
    let title = fields.title.as_deref().unwrap_or("Use a tool");
    let mut text = one_line(title);
    if let Some(input) = &fields.raw_input {
        text += &format!("\n{}", clean(&input.to_string()));
    }
    text
}

/// Picks the answer by its kind, never by its position or name. "Always" is never picked.
fn permission_answer(
    request: &RequestPermissionRequest,
    allowed: bool,
) -> RequestPermissionResponse {
    let wanted = if allowed {
        PermissionOptionKind::AllowOnce
    } else {
        PermissionOptionKind::RejectOnce
    };
    let option = request.options.iter().find(|option| option.kind == wanted);
    let outcome = match option {
        Some(option) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
            option.option_id.clone(),
        )),
        None => RequestPermissionOutcome::Cancelled,
    };
    RequestPermissionResponse::new(outcome)
}

fn explain(name: &str, error: &Error) -> String {
    let message = hide_keys(&clean(&error.to_string()));
    if error.code == ErrorCode::AUTH_REQUIRED {
        return format!(
            "{name} is not signed in ({message}). Sign in with the agent's own official command, \
             then try again.\n{SIGN_IN_HELP}"
        );
    }
    message
}

/// Splits a command from the settings into a program and its arguments. It does not use a shell.
pub fn split_command(command: &str) -> Result<Vec<String>, String> {
    let bad = |reason: String| format!("cannot use the command {command:?}: {reason}");
    let config = command
        .parse::<AcpAgent>()
        .map_err(|error| bad(error.to_string()))?
        .into_config();
    if !config.environment().is_empty() {
        return Err(bad("it must start with a program name".into()));
    }
    let program = config.command().to_string_lossy().into_owned();
    Ok([&[program], config.arguments()].concat())
}

/// Turns a value into one line of JSON.
///
/// The ACP crate already contains a JSON library and makes its value type public. Using that
/// type here saves a direct dependency.
pub fn to_json(value: &impl Serialize) -> Result<String, String> {
    let message = UntypedMessage::new("json", value).map_err(|error| error.to_string())?;
    Ok(message.params.to_string())
}

/// The same with line breaks, for people.
pub fn to_pretty_json(value: &impl Serialize) -> Result<String, String> {
    let message = UntypedMessage::new("json", value).map_err(|error| error.to_string())?;
    Ok(format!("{:#}", message.params))
}

/// Reads JSON. The error says what is wrong.
pub fn from_json<T: DeserializeOwned>(text: &str) -> Result<T, String> {
    // The type of `params` is the JSON type, so `parse` knows what to make.
    let mut message = UntypedMessage::new("json", ()).map_err(|error| error.to_string())?;
    message.params = text
        .parse()
        .map_err(|error| format!("this is not JSON: {error}"))?;
    T::deserialize(message.params).map_err(|error| error.to_string())
}

/// Removes terminal control codes, so that untrusted text cannot change the terminal.
/// It also removes the codes that make text appear in a different order than it really is.
pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect()
}

/// Replaces API keys, because some error messages contain the key. The known keys start with
/// "sk-" and have a number in them.
fn hide_keys(text: &str) -> String {
    let is_part = |c: char| c.is_ascii_alphanumeric() || "-_*.".contains(c);
    let mut result = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("sk-") {
        let (before, key) = rest.split_at(start);
        let key = &key[..key.find(|c| !is_part(c)).unwrap_or(key.len())];
        let is_word_start = !before.ends_with(|c: char| c.is_ascii_alphanumeric());
        let is_key = key.len() >= 12 && key.contains(|c: char| c.is_ascii_digit() || c == '*');
        result += before;
        result += if is_word_start && is_key {
            "(hidden key)"
        } else {
            key
        };
        rest = &rest[start + key.len()..];
    }
    result + rest
}

pub fn one_line(text: &str) -> String {
    clean(&text.replace(['\n', '\t'], " "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_removes_control_codes() {
        assert_eq!(
            clean("a\u{1b}[31mb\r\n\tc\u{9b}d\u{202e}e"),
            "a[31mb\n\tcde"
        );
    }

    #[test]
    fn hides_keys_and_nothing_else() {
        for (text, expected) in [
            ("key sk-ant-api03-Ab_1, sorry", "key (hidden key), sorry"),
            ("sk-proj-abcd****wxyz", "(hidden key)"),
            (
                "a sk-1234567890 b sk-0987654321",
                "a (hidden key) b (hidden key)",
            ),
            (
                "the task-force-1234567 and sk-learn",
                "the task-force-1234567 and sk-learn",
            ),
            (
                "use sk-spinner-three-bounce é",
                "use sk-spinner-three-bounce é",
            ),
            ("sk-", "sk-"),
        ] {
            assert_eq!(hide_keys(text), expected);
        }
    }

    #[test]
    fn json_goes_out_and_in() {
        let cost = Cost::new(0.5, "USD");
        let text = to_json(&cost).unwrap();
        assert_eq!(text, r#"{"amount":0.5,"currency":"USD"}"#);
        assert_eq!(from_json::<Cost>(&text).unwrap(), cost);
        assert!(from_json::<Cost>("{").is_err());
        assert!(from_json::<Cost>("{}").unwrap_err().contains("amount"));
    }

    #[test]
    fn commands_are_split_without_a_shell() {
        let words = split_command("npx -y 'a b' $HOME").unwrap();
        assert_eq!(words, ["npx", "-y", "a b", "$HOME"]);
        assert!(split_command("").is_err());
        assert!(split_command("KEY=1 npx").is_err());
    }
}
