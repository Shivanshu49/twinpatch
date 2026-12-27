//! A fake coding agent for the tests. It speaks ACP, but it has no AI and costs nothing.
//!
//! Its command line is a list of actions, for example:
//!   fake_agent "say:hello" "write:a.txt=one"
//! With no actions, it repeats the prompt.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Test program: a crash here is fine.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, Cost, InitializeRequest, InitializeResponse, NewSessionRequest,
    NewSessionResponse, PermissionOption, PermissionOptionKind, PromptRequest, PromptResponse,
    RequestPermissionOutcome, RequestPermissionRequest, SessionConfigOption,
    SessionConfigOptionCategory, SessionConfigOptionValue, SessionConfigSelectOption, SessionId,
    SessionMode, SessionModeState, SessionNotification, SessionUpdate,
    SetSessionConfigOptionRequest, SetSessionConfigOptionResponse, SetSessionModeRequest,
    SetSessionModeResponse, StopReason, TextContent, ToolCallUpdate, ToolCallUpdateFields,
    UsageUpdate,
};
use agent_client_protocol::{Agent, Client, Error, Result, Stdio};

/// What the agent remembers about its session.
#[derive(Clone, Default)]
struct State {
    folder: PathBuf,
    mode: String,
    model: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let actions: Vec<String> = std::env::args().skip(1).collect();
    let signed_out = actions.iter().any(|a| a == "signed-out");
    let state = Arc::new(Mutex::new(State::default()));
    let (for_new, for_mode) = (state.clone(), state.clone());
    let (for_model, for_prompt) = (state.clone(), state);

    Agent
        .v1()
        .name("fake-agent")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _connection| {
                responder.respond(InitializeResponse::new(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: NewSessionRequest, responder, _connection| {
                if signed_out {
                    return responder.respond_with_error(Error::auth_required());
                }
                let mut state = for_new.lock().unwrap();
                state.folder = request.cwd;
                // Like the real Claude adapter, start in a mode that does not ask the user.
                state.mode = "auto".into();
                let modes = SessionModeState::new(
                    "auto",
                    vec![
                        SessionMode::new("auto", "Auto"),
                        SessionMode::new("default", "Ask first"),
                    ],
                );
                state.model = "medium".into();
                let model = SessionConfigOption::select(
                    "model",
                    "Model",
                    "medium",
                    vec![
                        SessionConfigSelectOption::new("small", "Small Model"),
                        SessionConfigSelectOption::new("medium", "Medium Model"),
                        SessionConfigSelectOption::new("large", "Large Model"),
                    ],
                )
                .category(SessionConfigOptionCategory::Model);
                let session = NewSessionResponse::new("fake-session").modes(modes);
                responder.respond(session.config_options(vec![model]))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: SetSessionConfigOptionRequest, responder, _connection| {
                assert_eq!(request.config_id.to_string(), "model");
                if let SessionConfigOptionValue::ValueId { value } = request.value {
                    for_model.lock().unwrap().model = value.to_string();
                }
                responder.respond(SetSessionConfigOptionResponse::new(vec![]))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: SetSessionModeRequest, responder, _connection| {
                for_mode.lock().unwrap().mode = request.mode_id.to_string();
                responder.respond(SetSessionModeResponse::new())
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, connection| {
                let actions = actions.clone();
                let state = for_prompt.lock().unwrap().clone();
                let turn = Turn {
                    connection: connection.clone(),
                    session: request.session_id,
                    state,
                    prompt: request.prompt.iter().map(block_text).collect(),
                };
                // "error:text" makes the whole prompt fail with this message.
                if let Some(text) = actions.iter().find_map(|a| a.strip_prefix("error:")) {
                    return responder.respond_with_error(Error::new(-32603, text));
                }
                // Work in a separate task, so that this agent can still receive messages.
                connection.spawn(async move {
                    if actions.is_empty() {
                        turn.say(&turn.prompt)?;
                    }
                    for action in &actions {
                        turn.act(action).await?;
                    }
                    responder.respond(PromptResponse::new(StopReason::EndTurn))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_to(Stdio::new())
        .await
}

fn block_text(block: &ContentBlock) -> String {
    match block {
        ContentBlock::Text(text) => text.text.clone(),
        _ => String::new(),
    }
}

/// One prompt that the agent works on.
struct Turn {
    connection: ConnectionTo<Client>,
    session: SessionId,
    state: State,
    prompt: String,
}

impl Turn {
    async fn act(&self, action: &str) -> Result<()> {
        if action != "obey" {
            return self.act_once(action).await;
        }
        // Do each word in the prompt that starts with "do:". This is how a fake worker works.
        for word in self.prompt.split_whitespace() {
            if let Some(action) = word.strip_prefix("do:") {
                self.act_once(action).await?;
            }
        }
        Ok(())
    }

    async fn act_once(&self, action: &str) -> Result<()> {
        let (name, value) = action.split_once(':').unwrap_or((action, ""));
        match name {
            "say" => self.say(&value.replace("\\n", "\n")),
            // Text with terminal control codes: red text, and a new window title.
            "control" => self.say("\u{1b}[31mred\u{1b}[0m \u{1b}]0;title\u{7}\u{202e}end"),
            "mode" => self.say(&format!("mode={}", self.state.mode)),
            "folder" => self.say(&format!("folder={}", self.state.folder.display())),
            "process-folder" => {
                let folder = std::env::current_dir().unwrap();
                self.say(&format!("process-folder={}", folder.display()))
            }
            "write" => self.write(value),
            "strange-file" => self.write("\u{1b}[31mred.txt=1"),
            "ask" => self.ask(value).await,
            "crash" => std::process::exit(3),
            // Start a child process, like a real agent that runs a command. Then do not react to
            // anything for a minute, not even when the input closes.
            "hang" => {
                let child = std::process::Command::new("sleep").arg("60").spawn();
                let mut child = child.unwrap();
                let pids = format!("pids={},{}\n", std::process::id(), child.id());
                let said = self.say(&pids);
                // Give the message time to leave, because the next line blocks everything.
                tokio::time::sleep(Duration::from_millis(200)).await;
                child.wait().unwrap();
                said
            }
            "wait" => {
                tokio::time::sleep(Duration::from_millis(value.parse().unwrap())).await;
                Ok(())
            }
            "signed-out" => Ok(()),
            "env" => self.say(&format!("{value}={:?}\n", std::env::var(value).ok())),
            "say-file" => self.say(&std::fs::read_to_string(value).unwrap()),
            "model" => self.say(&format!("model={}", self.state.model)),
            // Says if a text is in the prompt. The word "do:expect:..." itself does not count.
            "expect" => {
                let prompt = self.prompt.replace(&format!("expect:{value}"), "");
                let word = if prompt.contains(value) { "" } else { "not " };
                self.say(&format!("{word}in the prompt: {value}\n"))
            }
            "need" => {
                assert!(self.state.folder.join(value).exists(), "{value} is missing");
                Ok(())
            }
            "need-not" => {
                assert!(!self.state.folder.join(value).exists(), "{value} is there");
                Ok(())
            }
            "append" => {
                let (path, content) = value.split_once('=').unwrap();
                let old = std::fs::read_to_string(self.state.folder.join(path));
                self.write(&format!("{path}={}{content}", old.unwrap_or_default()))
            }
            // Fails if another agent is here at the same time.
            "alone" => {
                std::fs::File::create_new(value).unwrap();
                tokio::time::sleep(Duration::from_millis(200)).await;
                std::fs::remove_file(value).unwrap();
                Ok(())
            }
            "cost" => {
                let cost = Cost::new(value.parse::<f64>().unwrap(), "USD");
                self.connection.send_notification(SessionNotification::new(
                    self.session.clone(),
                    SessionUpdate::UsageUpdate(UsageUpdate::new(1000, 200_000).cost(cost)),
                ))
            }
            "delete" => {
                std::fs::remove_file(self.state.folder.join(value)).unwrap();
                Ok(())
            }
            // Writes many package.json files, like an `npm install` that git does not ignore.
            "many" => {
                for number in 1..=value.parse::<u32>().unwrap() {
                    let content = r#"{"dependencies":{"zod":"1"}}"#;
                    self.write(&format!("m/{number}/package.json={content}"))?;
                }
                Ok(())
            }
            "delete-folder" => {
                std::fs::remove_dir_all(self.state.folder.join(value)).unwrap();
                Ok(())
            }
            "link" => {
                let (path, target) = value.split_once('=').unwrap();
                std::os::unix::fs::symlink(target, self.state.folder.join(path)).unwrap();
                Ok(())
            }
            "binary" => {
                std::fs::write(self.state.folder.join(value), [0, 159, 255, 10, 0]).unwrap();
                Ok(())
            }
            "script" => {
                use std::os::unix::fs::PermissionsExt;
                let path = self.state.folder.join(value);
                std::fs::write(&path, "#!/bin/sh\n").unwrap();
                std::fs::set_permissions(path, PermissionsExt::from_mode(0o755)).unwrap();
                Ok(())
            }
            // Wait until a second agent is at the same place. This works only if both run.
            "meet" => {
                std::fs::write(value, "").unwrap();
                let place = Path::new(value).parent().unwrap();
                for _ in 0..200 {
                    if std::fs::read_dir(place).unwrap().count() >= 2 {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                panic!("no other agent came");
            }
            _ => panic!("unknown action {action}"),
        }
    }

    fn say(&self, text: &str) -> Result<()> {
        let chunk = ContentChunk::new(ContentBlock::Text(TextContent::new(text)));
        self.connection.send_notification(SessionNotification::new(
            self.session.clone(),
            SessionUpdate::AgentMessageChunk(chunk),
        ))
    }

    fn write(&self, value: &str) -> Result<()> {
        let (path, content) = value.split_once('=').unwrap();
        let path = self.state.folder.join(Path::new(path));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content.replace("\\n", "\n")).unwrap();
        Ok(())
    }

    /// Asks for permission to write a file. In "auto" mode it does not ask.
    async fn ask(&self, value: &str) -> Result<()> {
        if self.state.mode != "default" {
            self.say("did not ask")?;
            return self.write(value);
        }
        let tool = ToolCallUpdate::new(
            "tool-1",
            ToolCallUpdateFields::new().title(format!("Write \u{1b}[31m{value}")),
        );
        // "Always" is first on purpose. twinpatch must not pick an option by position.
        let options = vec![
            PermissionOption::new("always", "Always", PermissionOptionKind::AllowAlways),
            PermissionOption::new("once", "Once", PermissionOptionKind::AllowOnce),
            PermissionOption::new("no", "No", PermissionOptionKind::RejectOnce),
        ];
        let answer = self
            .connection
            .send_request(RequestPermissionRequest::new(
                self.session.clone(),
                tool,
                options,
            ))
            .block_task()
            .await?;
        match answer.outcome {
            RequestPermissionOutcome::Selected(choice) => {
                let id = choice.option_id.to_string();
                self.say(&format!("answer={id}"))?;
                if id == "no" {
                    return Ok(());
                }
                self.write(value)
            }
            _ => self.say("answer=cancelled"),
        }
    }
}
