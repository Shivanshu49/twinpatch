//! The demo: a real race with two fake agents in a temporary project.
//!
//! The fake agents have no AI. Each one plays a fixed story, so the demo needs no sign-in, no
//! network and no credits.
//!
//! Only this file and `agent.rs` know ACP, and this one only for the two stories. Here twinpatch
//! is the other side of the connection: the agent.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, InitializeRequest, InitializeResponse, NewSessionRequest,
    NewSessionResponse, PermissionOption, PermissionOptionKind, PromptRequest, PromptResponse,
    RequestPermissionOutcome, RequestPermissionRequest, SessionId, SessionMode, SessionModeState,
    SessionNotification, SessionUpdate, StopReason, TextContent, ToolCallUpdate,
    ToolCallUpdateFields,
};
use agent_client_protocol::{Agent, Client, Error, Stdio};
use tokio::process::Command;

use crate::agent::{Stop, stopped};
use crate::config::{self, Config};
use crate::process;
use crate::workspace::{GIT_VARIABLES, delete_folder, make_folder};

pub const TASK: &str = "Add a limit to orders.sh";

/// Marker file inside a temporary demo folder so `twinpatch clean` removes only demo folders it made.
pub const MARKER: &str = "demo.txt";

/// The first page of the demo.
pub const INTRO: &str = "
  The task is: Add a limit to orders.sh

  What will happen, in about 30 seconds:

  1. Two fake agents work at the same time, each in its own copy.
  2. fake-a asks you for permission. Press y or n.
  3. Both pass their own tests. Then each test also runs on the other code.
  4. One of these tests fails: fake-b forgot a case that fake-a tested.
  5. You look at both results, and you apply one or none.

  The demo uses one temporary folder, which is deleted at the end.
  Your own projects and your statistics do not change.
";

/// The files of the temporary project. The check has a pause, so that the user can see it work.
const PROJECT: [(&str, &str); 3] = [
    (
        "orders.sh",
        "# Prints the orders, one in each line.\nseq 1 5\n",
    ),
    (
        "tests/all_test.sh",
        r#"[ "$(sh orders.sh | wc -l)" -eq 5 ] || { echo "not ok 1 - prints all orders"; exit 1; }
"#,
    ),
    (
        "check.sh",
        r#"sleep 2
for test in tests/*_test.sh; do
  echo "$test"
  sh "$test" || exit 1
done
"#,
    ),
];

/// One step in the story of a fake agent.
enum Step {
    Say(&'static str),
    /// Milliseconds.
    Wait(u64),
    /// A path and the new content.
    Write(&'static str, &'static str),
    /// The same, but the agent asks for permission first.
    Ask(&'static str, &'static str),
}
use Step::{Ask, Say, Wait, Write};

/// This agent asks for permission, and it rejects a limit of 0. Its test wants that too.
const FAKE_A: &[Step] = &[
    Say("I am a fake agent, without AI.\n"),
    Wait(2000),
    Say("I read orders.sh.\n"),
    Wait(2000),
    Say("I want to add a note. May I?\n"),
    Ask("NOTES.md", "orders.sh has a limit now.\n"),
    Wait(2000),
    Say("I add the limit. 0 is an error.\n"),
    Wait(3000),
    Write(
        "orders.sh",
        r#"# Prints the orders, one in each line. Usage: sh orders.sh [limit]
limit=${1:-5}
if [ "$limit" -lt 1 ]; then
  echo "the limit must be 1 or more" >&2
  exit 1
fi
seq 1 5 | head -n "$limit"
"#,
    ),
    Say("I write a test for limit 0.\n"),
    Wait(3000),
    Write(
        "tests/zero_test.sh",
        "if sh orders.sh 0; then echo \"not ok 1 - rejects limit 0\"; exit 1; fi\n",
    ),
    Say("I am finished.\n"),
];

/// This agent forgets the limit of 0, so the test of the other agent fails on its code.
const FAKE_B: &[Step] = &[
    Say("I am a fake agent, without AI.\n"),
    Wait(3000),
    Say("I read orders.sh.\n"),
    Wait(3000),
    Say("I add the limit.\n"),
    Wait(4000),
    Write(
        "orders.sh",
        r#"# Prints the orders, one in each line. Usage: sh orders.sh [limit]
seq 1 5 | awk -v limit="${1:-5}" 'NR <= limit + 0'
"#,
    ),
    Say("I write a test for limit 2.\n"),
    Wait(4000),
    Write(
        "tests/two_test.sh",
        r#"[ "$(sh orders.sh 2 | wc -l)" -eq 2 ] || { echo "not ok 1 - prints 2 orders"; exit 1; }
"#,
    ),
    Say("I am finished.\n"),
];

/// Removes the temporary demo folder also if `demo::run` panics.
struct DemoFolder {
    path: PathBuf,
    removed: bool,
}

impl DemoFolder {
    fn remove(mut self) -> Result<(), String> {
        self.removed = true;
        delete_folder(&self.path)
            .map_err(|error| format!("cannot delete {}: {error}", self.path.display()))
    }
}

impl Drop for DemoFolder {
    fn drop(&mut self) {
        if !self.removed {
            let _ = delete_folder(&self.path);
        }
    }
}

/// Runs the demo in a temporary folder, and deletes the folder at the end.
pub async fn run(plain: bool, stop: Stop) -> Result<ExitCode, String> {
    let temporary = std::env::temp_dir();
    let folder = temporary
        .canonicalize()
        .map_err(|error| format!("cannot use {}: {error}", temporary.display()))?
        .join(format!("twinpatch-demo-{}", std::process::id()));
    // This fails if the folder is already there. So twinpatch deletes only what it made itself.
    make_folder(&folder, false)
        .map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
    let guard = DemoFolder {
        path: folder.clone(),
        removed: false,
    };
    let marker = format!("{}\n", std::process::id());
    std::fs::write(folder.join(MARKER), marker)
        .map_err(|error| format!("cannot write {}: {error}", folder.display()))?;
    let result = race(&folder, plain, stop).await;
    guard.remove()?;
    // Without `println!`, because that crashes if the user closed the terminal.
    let _ = writeln!(
        std::io::stdout(),
        "\nThe demo folder {} is deleted.",
        folder.display()
    );
    result
}

/// Makes the project and starts twinpatch a second time in it, for the race itself.
///
/// The second twinpatch gets its own folders and git settings from variables. So the demo never
/// touches the history, the worktrees or the git settings of the user.
async fn race(folder: &Path, plain: bool, stop: Stop) -> Result<ExitCode, String> {
    let project = folder.join("orders");
    let failed = |error: std::io::Error| format!("cannot make the demo project: {error}");
    std::fs::create_dir_all(project.join("tests")).map_err(failed)?;
    for (path, content) in PROJECT {
        std::fs::write(project.join(path), content).map_err(failed)?;
    }
    let command = |program: &Path| {
        let mut command = Command::new(program);
        for variable in GIT_VARIABLES {
            command.env_remove(variable);
        }
        command
            .current_dir(&project)
            .env("XDG_CACHE_HOME", folder.join("cache"))
            .env("XDG_DATA_HOME", folder.join("data"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null");
        command
    };
    let commit = "-c user.name=demo -c user.email=demo@localhost commit -q -m start";
    for arguments in ["init -q -b main", "add -A", commit] {
        let mut git = command(Path::new("git"));
        let output = git.args(arguments.split(' ')).output().await;
        let output = output.map_err(|error| format!("cannot run git: {error}"))?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            return Err(format!("git: {}", crate::agent::clean(error.trim())));
        }
    }

    let mut twinpatch = command(&process::this_program()?);
    let parent = std::process::id().to_string();
    twinpatch.args(["demo", "--inside", "--parent", &parent]);
    if plain {
        twinpatch.arg("--plain");
    }
    let failed = |error: std::io::Error| format!("cannot start the race of the demo: {error}");
    let mut child = twinpatch.spawn().map_err(failed)?;
    let status = tokio::select! {
        status = child.wait() => status,
        () = stopped(stop) => {
            // Ctrl+C reaches both programs, but a normal kill or dead parent reaches only this one.
            // Give the inner race time to restore the terminal and stop its agents before KILL.
            if let Some(id) = child.id() {
                process::kill("TERM", &[id.to_string()]).await;
                if tokio::time::timeout(Duration::from_secs(3), child.wait()).await.is_err() {
                    process::kill("KILL", &[id.to_string()]).await;
                }
            }
            child.wait().await
        }
    };
    let code = status.map_err(failed)?.code();
    Ok(ExitCode::from(
        code.and_then(|code| u8::try_from(code).ok()).unwrap_or(1),
    ))
}

/// The settings of the race. They do not come from a file, so the demo can never start a real
/// agent.
pub fn settings() -> Result<Config, String> {
    let program = process::this_program()?;
    let program = program
        .to_str()
        .ok_or("the path of twinpatch is not valid text (UTF-8)")?
        .replace('\'', r"'\''");
    let mut config = Config::default();
    config.project.check = Some("sh check.sh".into());
    config.race.agents = ["fake-a", "fake-b"].map(String::from).to_vec();
    for name in &config.race.agents {
        let command = format!("'{program}' demo-agent {name}");
        let agent = config::Agent { command };
        config.agents.insert(name.clone(), agent);
    }
    Ok(config)
}

/// Plays one of the two stories as an agent, over stdin and stdout.
pub async fn agent(name: &str) -> Result<(), String> {
    let story = match name {
        "fake-a" => FAKE_A,
        "fake-b" => FAKE_B,
        _ => return Err(format!("the demo has no agent {name:?}")),
    };
    Agent
        .v1()
        .name("twinpatch-demo")
        .on_receive_request(
            async move |request: InitializeRequest, responder, _connection| {
                responder.respond(InitializeResponse::new(request.protocol_version))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: NewSessionRequest, responder, _connection| {
                // "default" is the name of the mode in which Claude asks the user.
                let mode = SessionMode::new("default", "Ask first");
                let modes = SessionModeState::new("default", vec![mode]);
                responder.respond(NewSessionResponse::new("demo").modes(modes))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: PromptRequest, responder, connection: ConnectionTo<Client>| {
                let for_story = connection.clone();
                // Play in a separate task, so that this agent can still receive messages.
                connection.spawn(async move {
                    for step in story {
                        play(step, &for_story, &request.session_id).await?;
                    }
                    responder.respond(PromptResponse::new(StopReason::EndTurn))
                })
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_to(Stdio::new())
        .await
        .map_err(|error| error.to_string())
}

async fn play(
    step: &Step,
    connection: &ConnectionTo<Client>,
    session: &SessionId,
) -> Result<(), Error> {
    let say = |text: &str| {
        let chunk = ContentChunk::new(ContentBlock::Text(TextContent::new(text)));
        let update = SessionUpdate::AgentMessageChunk(chunk);
        connection.send_notification(SessionNotification::new(session.clone(), update))
    };
    // The guard starts an agent inside its worktree, so the paths of the story are correct.
    let write = |path: &str, content: &str| {
        let result = std::fs::write(path, content);
        result.map_err(|error| Error::new(-32603, format!("cannot write {path}: {error}")))
    };
    match step {
        Say(text) => say(text),
        // The tests do not need to see the agents work.
        Wait(_) if std::env::var_os("TWINPATCH_DEMO_FAST").is_some() => Ok(()),
        Wait(time) => {
            tokio::time::sleep(Duration::from_millis(*time)).await;
            Ok(())
        }
        Write(path, content) => write(path, content),
        Ask(path, content) => {
            let title = format!("Write the file {path}");
            let request = RequestPermissionRequest::new(
                session.clone(),
                ToolCallUpdate::new("note", ToolCallUpdateFields::new().title(title)),
                vec![
                    PermissionOption::new("yes", "Yes", PermissionOptionKind::AllowOnce),
                    PermissionOption::new("no", "No", PermissionOptionKind::RejectOnce),
                ],
            );
            let answer = connection.send_request(request).block_task().await?;
            match answer.outcome {
                RequestPermissionOutcome::Selected(choice)
                    if choice.option_id.to_string() == "yes" =>
                {
                    write(path, content)?;
                    say("Thank you. The note is there.\n")
                }
                _ => say("OK, I continue without the note.\n"),
            }
        }
    }
}
