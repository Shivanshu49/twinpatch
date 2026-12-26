//! Talks to one coding agent with ACP (Agent Client Protocol).
//!
//! This is the only file that knows ACP, and the only file that knows about vendors.
//! Everything that an agent sends is untrusted, so this file cleans it before other files see it.

use std::path::PathBuf;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ContentBlock, InitializeRequest, NewSessionRequest, PermissionOptionKind, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionId, SessionModeState, SessionNotification, SessionUpdate,
    SetSessionModeRequest, StopReason, TextContent,
};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client, Error, ErrorCode};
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
    /// The agent asks for permission. Send `true` only if the user said yes.
    Question {
        text: String,
        answer: oneshot::Sender<bool>,
    },
}

/// Events together with the name of the agent that they come from.
pub type Events = mpsc::Sender<(String, Event)>;

/// Becomes `true` when the agent must stop.
pub type Stop = watch::Receiver<bool>;

/// One task for one agent.
pub struct Job {
    pub name: String,
    pub command: String,
    pub run: String,
    pub folder: PathBuf,
    pub prompt: String,
    pub limit: Duration,
}

/// Modes in which an agent asks the user before it does something risky.
/// Claude calls it "default" and Codex calls it "workspace-write". Both start in another mode.
const ASKING_MODES: [&str; 2] = ["default", "workspace-write"];

/// twinpatch never opens a login page. It only names the official commands.
pub const SIGN_IN_HELP: &str = "Claude Code: `claude auth status` and `claude auth login`. \
                                Codex: `codex login status` and `codex login`.";

/// Starts the agent, sends the prompt and waits until the agent is finished.
/// When this function returns, the agent process is stopped.
pub async fn run(job: Job, events: Events, stop: Stop) -> Result<(), String> {
    let command = split_command(&job.command)?;
    let (program, arguments) = process::guarded(&job.run, &job.folder, &command)?;
    let agent = AcpAgent::new(AcpAgentConfig::new(program).args(arguments));

    let (name, limit) = (job.name.clone(), job.limit);
    let (for_updates, for_questions) = (events.clone(), events.clone());
    let (updates_name, questions_name) = (name.clone(), name.clone());

    let result = Client
        .v1()
        .on_receive_notification(
            async move |notification: SessionNotification, _connection| {
                if let Some(event) = translate(notification.update) {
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
                let event = Event::Question { text, answer };
                let _ = for_questions.send((questions_name.clone(), event)).await;
                // No reply counts as "no".
                let allowed = reply.await.unwrap_or(false);
                responder.respond(permission_answer(&request, allowed))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent, async move |connection: ConnectionTo<Agent>| {
            // The first of these three to finish wins. The SDK then stops the agent process.
            tokio::select! {
                result = talk(&connection, &job, &events) => result,
                () = stopped(stop) => Ok(Err("stopped".into())),
                () = tokio::time::sleep(limit) => Ok(Err(format!(
                    "not finished after {:.1} minutes, so it was stopped", limit.as_secs_f64() / 60.0
                ))),
            }
        })
        .await;

    match result {
        Ok(result) => result,
        Err(error) => Err(explain(&name, &error)),
    }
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
    let Some(mode) = ASKING_MODES.iter().find_map(|wanted| available(wanted)) else {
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
            ContentBlock::Text(text) => Some(Event::Text(clean(&text.text))),
            _ => None,
        },
        SessionUpdate::ToolCall(call) => Some(Event::Tool(one_line(&call.title))),
        _ => None,
    }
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
    let message = clean(&error.to_string());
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

/// Removes terminal control codes, so that untrusted text cannot change the terminal.
/// It also removes the codes that make text appear in a different order than it really is.
pub fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect()
}

fn one_line(text: &str) -> String {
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
    fn commands_are_split_without_a_shell() {
        let words = split_command("npx -y 'a b' $HOME").unwrap();
        assert_eq!(words, ["npx", "-y", "a b", "$HOME"]);
        assert!(split_command("").is_err());
        assert!(split_command("KEY=1 npx").is_err());
    }
}
