use lunima_core::{
    Action, Database, Decision, FollowUp, FollowUpState, Host, Kernel, Model, Reconciliation,
    Result, Snapshot,
};
use lunima_local::{
    chat::{self, ChatProvider, Message, Selection},
    executor::serve_desktop_with,
    plugins::WorkspacePlugin,
    protocol::{self, ClientCommand},
    sample::{self, FixedModel, SampleHost},
    team,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[path = "api_only/conversation_greetings.rs"]
mod conversation_greetings;
#[path = "api_only/conversations.rs"]
mod conversations;
#[path = "api_only/status.rs"]
mod status;
#[path = "api_only/unanswered.rs"]
mod unanswered;

struct EchoApi;

struct FixturePlugin {
    root: PathBuf,
    id: &'static str,
}

impl WorkspacePlugin for FixturePlugin {
    fn id(&self) -> &'static str {
        self.id
    }
    fn active_revision(&self) -> Result<Option<String>> {
        match fs::read_to_string(self.root.join(format!("plugin.{}", self.id))) {
            Ok(epoch) => Ok(Some(epoch)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn operations(&self) -> Vec<&'static str> {
        if self.id == "qq" {
            if self.root.join("consultation-test").is_file() {
                return vec!["inbox.recent", "gateway.status"];
            }
            return vec!["inbox.recent"];
        }
        vec!["read", "send"]
    }
    fn consultation_reads(&self) -> &'static [&'static str] {
        if self.id == "qq" {
            &["gateway.status"]
        } else {
            &[]
        }
    }
    fn preloaded_reads(&self) -> &'static [&'static str] {
        if self.id == "qq" {
            &["inbox.recent", "unregistered"]
        } else {
            &["read"]
        }
    }
    fn describe(&self, operation: &str) -> Result<Value> {
        Ok(json!({"name":operation,"body":["content"]}))
    }
    fn is_write(&self, operation: &str, _arguments: &Value) -> Result<bool> {
        match operation {
            "inbox.recent" | "gateway.status" if self.id == "qq" => Ok(false),
            "read" => Ok(false),
            "send" => Ok(true),
            _ => Err("unregistered fixture action".into()),
        }
    }
    fn execute(
        &self,
        _revision: &str,
        operation_id: &str,
        operation: &str,
        args: Value,
    ) -> Result<String> {
        use std::io::Write;
        if operation == "gateway.status" {
            return Ok("fixture gateway connected at 17:41".into());
        }
        if operation == "inbox.recent" {
            let mut calls = fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(self.root.join("mailbox-calls"))?;
            writeln!(calls, "{operation_id}")?;
            return Ok(fs::read_to_string(self.root.join("mailbox-fixture.json"))?);
        }
        if operation == "send" {
            let content = args["body"]["content"]
                .as_str()
                .ok_or("fixture needs text")?;
            writeln!(
                fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(self.root.join("sent"))?,
                "{operation_id} {content}"
            )?;
            if matches!(
                content,
                "recover this write" | "reply to an authorized contact"
            ) {
                return Err("fixture receipt was lost".into());
            }
        }
        if self.id == "independent" {
            return Ok("independent receipt".into());
        }
        Ok("platform-receipt".into())
    }

    fn preauthorizes_write(&self, operation: &str, args: &Value) -> Result<bool> {
        Ok(self.id == "fixture"
            && operation == "send"
            && args["body"]["content"] == "reply to an authorized contact")
    }

    fn reconcile(
        &self,
        _revision: &str,
        operation_id: &str,
        operation: &str,
        args: &Value,
    ) -> Result<Reconciliation> {
        if operation == "send" && self.root.join("receipt-visible").exists() {
            let content = args["body"]["content"]
                .as_str()
                .ok_or("fixture needs text")?;
            let original = format!("{operation_id} {content}");
            if fs::read_to_string(self.root.join("sent"))?
                .lines()
                .any(|line| line == original)
            {
                return Ok(Reconciliation::Applied("recovered provider receipt".into()));
            }
        }
        Ok(Reconciliation::Unknown(
            "fixture receipt is not visible".into(),
        ))
    }
}

impl ChatProvider for EchoApi {
    fn complete_workspace_turn(
        &self,
        turn: chat::ModelTurn<'_>,
        progress: chat::Progress<'_>,
        planner: bool,
        tools: chat::WorkspaceTools,
    ) -> Result<chat::WorkspaceReply> {
        let input = &turn.messages.last().ok_or("missing model input")?.content;
        if !planner && input == INVENTORY_GOAL {
            assert!(tools.planning);
            return Ok(chat::WorkspaceReply::Decision(json!({
                "action":"update_plan","reason":"Check the directory before preparing a handoff.",
                "steps":[{"id":"read","title":"Find the current conversations"}]
            }).to_string()));
        }
        if planner
            && let Ok(state) = serde_json::from_str::<Value>(input)
            && state["goal"] == INVENTORY_GOAL
        {
            let decision = if state["plan"]["steps"][0]["evidence"].is_object() {
                json!({"action":"answer","text":"Verified the inventory."})
            } else if let Some(receipt) = state["observations"]
                .as_array()
                .and_then(|items| items.iter().find(|o| o["tool"] == "conversation.list"))
            {
                if state["user_replies"].as_array().is_some_and(Vec::is_empty) {
                    json!({"action":"ask","text":"Which inventory view do you need?"})
                } else {
                    json!({"action":"update_plan","reason":"The directory returned and the owner clarified the view.","steps":[{"id":"read","title":"Verify inventory","evidence":{"kind":"observation","index":receipt["index"]}}]})
                }
            } else if state["decision_feedback"]["message"]["code"] == "unfinished_plan" {
                json!({"action":"list_conversations","limit":3})
            } else {
                json!({"action":"answer","text":"Premature answer."})
            };
            return Ok(chat::WorkspaceReply::Decision(decision.to_string()));
        }
        if !planner && tools.directory {
            if input == CLARIFICATION_GOAL {
                return Ok(chat::WorkspaceReply::Decision(
                    json!({"action":"list_conversations","limit":3}).to_string(),
                ));
            }
            if input.starts_with(CLARIFICATION_GOAL) && input.contains("next_before") {
                return Ok(chat::WorkspaceReply::Decision(
                    json!({"action":"ask","text":CLARIFICATION_QUESTION}).to_string(),
                ));
            }
            if let Ok(state) = serde_json::from_str::<Value>(input)
                && state["goal"] == CLARIFICATION_GOAL
                && state["user_replies"][0]["reply"] == "只整理进行中的"
                && state["conversation_pages"]
                    .as_array()
                    .is_some_and(|pages| pages.len() == 1)
            {
                return Ok(chat::WorkspaceReply::Text(
                    "将进行中的对话列为第一组。".into(),
                ));
            }
        }
        if let Some(reply) = conversation_greetings::model_response(turn.messages, planner, tools)?
        {
            return Ok(reply);
        }
        if planner {
            self.complete_planning_turn(turn, progress)
        } else {
            self.complete_turn(turn, Some(progress))
        }
        .map(chat::WorkspaceReply::Text)
    }

    fn complete_planning_turn(
        &self,
        turn: chat::ModelTurn<'_>,
        progress: chat::Progress<'_>,
    ) -> Result<String> {
        let input = &turn.messages.last().unwrap().content;
        if serde_json::from_str::<Value>(input)
            .is_ok_and(|v| v["goal"] == "handle the second request")
        {
            progress("private partial model output")?;
        }
        self.complete(turn.selection, turn.messages)
    }

    fn complete_with_progress(
        &self,
        _: &str,
        selection: &Selection,
        messages: &[Message],
        progress: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<String> {
        if messages
            .last()
            .is_some_and(|message| message.content == "handle the second request")
        {
            progress("private partial model output")?;
        }
        self.complete(selection, messages)
    }

    fn complete(&self, selection: &Selection, messages: &[Message]) -> Result<String> {
        assert_eq!(selection.model, "api-fixture");
        assert!(
            messages
                .iter()
                .all(|message| !message.content.contains("must-stay-local"))
        );
        if messages
            .first()
            .is_some_and(|m| m.role == "system" && m.content.starts_with("另一会话给你发来消息"))
        {
            assert_eq!(messages.len(), 2, "only the inbound message may be shared");
            assert_eq!(messages[1].content, "你好！");
            return Ok("你好，我收到你的问候了！".into());
        }
        if let Some(answer) = unanswered::model_response(messages)? {
            return Ok(answer);
        }
        if let Some(answer) = conversations::model_response(&messages.last().unwrap().content)? {
            return Ok(answer);
        }
        if let Some(answer) = status::model_response(&messages.last().unwrap().content)? {
            return Ok(answer);
        }
        if let Ok(state) = serde_json::from_str::<Value>(&messages.last().unwrap().content) {
            let goal = state["goal"].as_str().unwrap_or_default();
            if goal == conversation_greetings::ONWARD
                && state["plugins"].get("qq").is_some()
                && state["peer_replies"] == json!([])
            {
                return Err(chat::ModelUndelivered(
                    "fixture TLS connection failed before delivery".into(),
                )
                .into());
            }
            if let Some(decision) = conversation_greetings::consultation_response(messages, &state)
            {
                return Ok(decision.to_string());
            }
            match goal {
                "check mailbox" | "check empty mailbox" => return mailbox_plan(goal, &state),
                "repeat a malformed operation" => return Ok(BAD_NESTED_DESCRIBE.into()),
                "attempt ungranted plugin" => {
                    assert!(state["plugin_descriptions"].get("independent").is_none());
                    let plan = if state.get("decision_feedback").is_some() {
                        json!({"action":"answer","text":"No permission for that plugin."})
                    } else {
                        json!({"action":"use_plugin","plugin":"independent","operation":"send","arguments":{}})
                    };
                    return Ok(plan.to_string());
                }
                "return an ordinary JSON value" => return Ok(r#"{"value":7}"#.into()),
                "quote the plugin operation example" => {
                    return Ok(json!({"action":"answer","text":ANGLE_PLUGIN_CALL}).to_string());
                }
                _ => {}
            }
            if matches!(goal, "use both plugins" | "use independent plugin alone") {
                assert_eq!(state["plugins"]["independent"], json!(["read", "send"]));
                assert_eq!(
                    state["plugins"].get("fixture").is_some(),
                    goal == "use both plugins"
                );
                return Ok(if let Some(receipt) = state["plugin_results"].get(0) {
                    json!({"action":"answer","text":receipt["result"]})
                } else {
                    json!({"action":"use_plugin","plugin":"independent","operation":"read","arguments":{}})
                }.to_string());
            }
            if matches!(
                goal,
                "recover a plugin write" | "reply to an authorized contact"
            ) {
                return Ok(if let Some(receipt) = state["plugin_results"].get(0) {
                    json!({"action":"answer","text":receipt["result"]})
                } else {
                    let content = if goal == "recover a plugin write" { "recover this write" } else { goal };
                    json!({"action":"use_plugin","plugin":"fixture","operation":"send","arguments":{"body":{"content":content}}})
                }.to_string());
            }
            if goal != "exercise an installed plugin" {
                return Ok(format!(
                    "provider returned {}",
                    messages.last().unwrap().content
                ));
            }
            assert_eq!(state["plugins"]["fixture"], json!(["read", "send"]));
            let plan = match state["plugin_results"].as_array().unwrap().len() {
                0 => json!({"action":"describe_plugin","plugin":"fixture","operation":"send"}),
                1 => {
                    json!({"action":"use_plugin","plugin":"fixture","operation":"read","arguments":{}})
                }
                2 => {
                    json!({"action":"use_plugin","plugin":"fixture","operation":"send","arguments":{"body":{"content":"review this"}}})
                }
                _ => {
                    assert_eq!(state["plugin_results"][0]["result"], "platform-receipt");
                    json!({"action":"answer","text":"confirmed by platform"})
                }
            };
            return Ok(plan.to_string());
        }
        Ok(format!(
            "provider returned {}",
            messages.last().unwrap().content
        ))
    }
}

const ANGLE_PLUGIN_CALL: &str =
    r#"<{"action":"use_plugin","plugin":"qq","operation":"inbox.recent","arguments":{}}>"#;
const BAD_NESTED_DESCRIBE: &str = r#"<{"action":"use_plugin","plugin":"qq","operation":{"action":"describe_plugin","plugin":"qq","operation":"inbox.recent"},"arguments":{}}>"#;

fn mailbox_plan(goal: &str, state: &Value) -> Result<String> {
    assert_eq!(
        state["plugin_descriptions"]["qq"],
        json!({"inbox.recent":{"name":"inbox.recent","body":["content"]}})
    );
    let repaired = state["decision_feedback"]["attempt"].as_u64();
    let Some(receipt) = state["plugin_results"].get(0) else {
        return Ok(if goal == "check mailbox" && repaired.is_none() {
            BAD_NESTED_DESCRIBE.into()
        } else {
            ANGLE_PLUGIN_CALL.into()
        });
    };
    if goal == "check mailbox" && repaired.is_none() {
        return Ok(ANGLE_PLUGIN_CALL.into()); // A repeated identical read must reuse its receipt.
    }
    let value: Value = serde_json::from_str(
        receipt["result"]
            .as_str()
            .ok_or("missing mailbox receipt")?,
    )?;
    let text = value["messages"][0]["text"]
        .as_str()
        .unwrap_or("The local mailbox is empty.");
    Ok(json!({"action":"answer","text":text}).to_string())
}

// Reconstruct an old successful model-free reminder through the normal Core interfaces.
struct OldReminder;
impl Model for OldReminder {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        Ok(match task.observations.last() {
            Some(receipt) => Decision::Complete(receipt.output.clone()),
            None => Decision::Act(Action {
                tool: team::PUBLISH.into(),
                resource: "conversation".into(),
                input: task.goal.clone(),
            }),
        })
    }
}
impl Host for OldReminder {
    fn execute(&self, _: &str, action: &Action) -> Result<String> {
        Ok(action.input.clone())
    }
}

#[test]
#[ignore = "spawned as an independent API worker by the transport test"]
fn api_worker() -> Result<()> {
    let root = PathBuf::from(std::env::var_os("LUNIMA_API_TEST_ROOT").unwrap());
    let plugins: Vec<Arc<dyn WorkspacePlugin>> = ["fixture", "independent", "qq"]
        .into_iter()
        .filter(|id| !root.join(format!("omit.{id}")).exists())
        .map(|id| {
            Arc::new(FixturePlugin {
                root: root.clone(),
                id,
            }) as Arc<dyn WorkspacePlugin>
        })
        .collect();
    let workers = if root.join("single-worker").is_file() {
        1
    } else {
        2
    };
    serve_desktop_with(&root, workers, Arc::new(EchoApi), plugins, |_| Ok(()))
}

struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Worker {
    fn start(root: &Path, api: bool) -> Result<Self> {
        let mut cmd = if api {
            let mut cmd = Command::new(std::env::current_exe()?);
            cmd.args(["--ignored", "--exact", "api_worker"])
                .env("LUNIMA_API_TEST_ROOT", root);
            cmd
        } else {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_lunima"));
            cmd.arg("--workspace").arg(root).arg("demo-serve");
            cmd
        };
        let mut process = Self(cmd.stdout(Stdio::null()).stderr(Stdio::inherit()).spawn()?);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if process.0.try_wait()?.is_some() {
                return Err("worker exited before readiness".into());
            }
            if protocol::endpoint(root)
                .is_ok_and(|end| end.pid == process.0.id() && end.api_models_only == api)
                && protocol::desktop_call(root, ClientCommand::Ping).is_ok()
            {
                return Ok(process);
            }
            if Instant::now() >= deadline {
                return Err("worker did not start".into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn call(root: &Path, command: Value) -> Result<Value> {
    protocol::desktop_call(root, serde_json::from_value(command)?)
}

fn submit_chat(root: &Path, text: &str) -> Result<String> {
    let reply = call(
        root,
        json!({"Chat":{"command_id":Uuid::new_v4().to_string(),"conversation":Uuid::new_v4().to_string(),"profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":text}}),
    )?;
    Ok(reply["task"].as_str().unwrap().into())
}

const CLARIFICATION_GOAL: &str = "帮我按优先级整理这些会话";
const INVENTORY_GOAL: &str = "Prepare a current inventory and confirm the handoff with me.";

#[test]
fn ordinary_chat_replans_from_missing_evidence_and_resumes_after_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let submission = call(
        root,
        json!({"Chat":{"command_id":Uuid::new_v4().to_string(),
        "conversation":Uuid::new_v4().to_string(),"profile":Uuid::new_v4().to_string(),
        "model":"api-fixture","text":INVENTORY_GOAL,"workspace_actions":true}}),
    )?;
    let id = submission["task"].as_str().unwrap();
    let pending = wait(&mut kernel, id, "waiting")?;
    assert_eq!(pending.plan.as_ref().unwrap().revision, 1);
    assert!(pending.artifact.is_none());
    assert_eq!(
        pending.input_requests[0].question,
        "Which inventory view do you need?"
    );
    drop(worker);
    let _restarted = Worker::start(root, true)?;
    call(
        root,
        json!({"Reply":{"target":{"task":id,"version":pending.version,
        "command_id":Uuid::new_v4().to_string()},"request":pending.input_requests[0].id,"text":"The public view."}}),
    )?;
    let done = wait(&mut kernel, id, "completed")?;
    assert_eq!(done.artifact.as_deref(), Some("Verified the inventory."));
    assert_eq!(done.plan.unwrap().revision, 2);
    assert_eq!(
        done.observations
            .iter()
            .filter(|o| o.action.tool == "conversation.list")
            .count(),
        1
    );
    assert_eq!(
        done.observations
            .iter()
            .filter(|o| o.action.tool == team::PUBLISH)
            .count(),
        1
    );
    Ok(())
}
const CLARIFICATION_QUESTION: &str = "我查到了可见会话。建议先整理进行中的，要包含已完成的吗？";

#[test]
fn ordinary_workspace_clarification_resumes_with_evidence_after_restart() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let submitted = call(
        root,
        json!({"Chat":{
            "command_id":Uuid::new_v4().to_string(),"conversation":Uuid::new_v4().to_string(),
            "profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":CLARIFICATION_GOAL,
            "workspace_actions":true
        }}),
    )?;
    let id = submitted["task"].as_str().ok_or("missing task ID")?;
    let waiting = wait(&mut kernel, id, "waiting")?;
    assert!(waiting.artifact.is_none());
    assert_eq!(waiting.input_requests.len(), 1);
    assert_eq!(waiting.input_requests[0].question, CLARIFICATION_QUESTION);
    let independent = submit_chat(root, "a separate request")?;
    wait(&mut kernel, &independent, "completed")?;
    drop(worker);
    let _restarted = Worker::start(root, true)?;
    call(
        root,
        json!({"Reply":{
            "target":{"task":id,"version":waiting.version,"command_id":Uuid::new_v4().to_string()},
            "request":waiting.input_requests[0].id, "text":"只整理进行中的"
        }}),
    )?;
    let done = wait(&mut kernel, id, "completed")?;
    assert_eq!(done.version, waiting.version);
    assert_eq!(done.artifact.as_deref(), Some("将进行中的对话列为第一组。"));
    assert_eq!(
        done.observations
            .iter()
            .filter(|o| o.action.tool == "conversation.list")
            .count(),
        1
    );
    Ok(())
}

fn wait(kernel: &mut Kernel, task: &str, state: &str) -> Result<lunima_core::Snapshot> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let current = kernel.snapshot(task)?;
        if current.state == state {
            return Ok(current);
        }
        if Instant::now() >= until {
            return Err(format!("wanted {state}, saw {:?}", current.state).into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn angle_and_invalid_plugin_decisions_repair_in_existing_desktop_chats() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let _worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let conversation = Uuid::new_v4().to_string();
    let profile = Uuid::new_v4().to_string();
    let submit = |text, anchor: Option<&str>, coordinated| -> Result<String> {
        let response = call(
            root,
            json!({"Chat":{
                "command_id":Uuid::new_v4().to_string(),"conversation":conversation,"profile":profile,
                "model":"api-fixture","anchor":anchor,"coordinated":coordinated,"text":text
            }}),
        )?;
        Ok(response["task"]
            .as_str()
            .ok_or("missing fixture task")?
            .into())
    };
    let first = submit("first ordinary reply", None, false)?;
    assert_eq!(
        wait(&mut kernel, &first, "completed")?.artifact.as_deref(),
        Some("provider returned first ordinary reply")
    );
    fs::write(root.join("plugin.qq"), "mailbox-authorized")?;
    fs::write(
        root.join("mailbox-fixture.json"),
        r#"{"messages":[{"text":"a verified mailbox entry"}]}"#,
    )?;
    let task = submit("check mailbox", Some(&first), false)?;
    let read = wait(&mut kernel, &task, "completed")?;
    assert_eq!(read.artifact.as_deref(), Some("a verified mailbox entry"));
    assert_eq!(
        read.observations
            .iter()
            .filter(|o| o.action.tool == "plugin.read")
            .count(),
        1
    );
    assert_eq!(
        read.observations
            .iter()
            .filter(|o| o.action.tool == team::PLAN
                && serde_json::from_str::<Value>(&o.action.input)
                    .is_ok_and(|input| input.get("decision_feedback").is_some()))
            .count(),
        2
    );

    let denied = submit("attempt ungranted plugin", Some(&task), false)?;
    assert_eq!(
        wait(&mut kernel, &denied, "completed")?.artifact.as_deref(),
        Some("No permission for that plugin.")
    );
    assert!(!root.join("sent").exists());
    let ordinary = submit("return an ordinary JSON value", Some(&task), false)?;
    assert_eq!(
        wait(&mut kernel, &ordinary, "completed")?
            .artifact
            .as_deref(),
        Some(r#"{"value":7}"#)
    );
    let example = submit("quote the plugin operation example", Some(&task), false)?;
    assert_eq!(
        wait(&mut kernel, &example, "completed")?
            .artifact
            .as_deref(),
        Some(ANGLE_PLUGIN_CALL)
    );
    assert_eq!(
        fs::read_to_string(root.join("mailbox-calls"))?
            .lines()
            .count(),
        1
    );

    fs::write(root.join("mailbox-fixture.json"), r#"{"messages":[]}"#)?;
    let empty = submit("check empty mailbox", Some(&task), true)?;
    let empty = wait(&mut kernel, &empty, "completed")?;
    assert_eq!(
        empty.artifact.as_deref(),
        Some("The local mailbox is empty.")
    );
    let plans: Vec<_> = empty
        .observations
        .iter()
        .filter(|o| o.action.tool == team::PLAN)
        .collect();
    assert_eq!(plans.len(), 2);
    for plan in plans {
        let persisted: Value = serde_json::from_str(&plan.action.input)?;
        assert!(persisted.get("plugin_descriptions").is_none());
    }
    assert_eq!(
        fs::read_to_string(root.join("mailbox-calls"))?
            .lines()
            .count(),
        2
    );
    let invalid = submit("repeat a malformed operation", Some(&task), false)?;
    let rejected = wait(&mut kernel, &invalid, "failed")?;
    assert_eq!(rejected.observations.len(), 3);
    assert!(rejected.artifact.is_none());
    assert!(
        rejected
            .observations
            .iter()
            .all(|o| o.action.tool == team::PLAN)
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let query = serde_json::from_value(json!({"domain":"plugin","identifier":task}))?;
        let page = serde_json::to_value(lunima_local::diagnostics::read(root, query)?)?;
        let entries = page["entries"].as_array().unwrap();
        let present = |name, state| {
            entries
                .iter()
                .any(|entry| entry["event"] == name && entry["status"] == state)
        };
        if present("plugin_plan", "parse_error")
            && present("planner_repair", "started")
            && present("plugin_dispatch", "started")
            && present("plugin_receipt", "succeeded")
            && present("plugin_plan", "succeeded")
            && entries.iter().any(|entry| {
                entry["event"] == "plugin_plan"
                    && entry["status"] == "ready"
                    && entry["action"] == "inbox.recent"
            })
        {
            assert!(!page.to_string().contains("a verified mailbox entry"));
            assert!(
                entries
                    .iter()
                    .any(|entry| entry["event"] == "plugin_dispatch"
                        && entry["operation_id"].is_string())
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "missing planner or plugin trace: {page}"
        );
        thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
fn owner_chat_reads_then_reviews_exact_plugin_write_across_restart_and_revocation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join("plugin.fixture"), "first-installation")?;
    let worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let submit = || submit_chat(root, "exercise an installed plugin");
    let pending = |kernel: &mut Kernel, task: &str| -> Result<String> {
        let view = wait(kernel, task, "waiting")?;
        let Some(lunima_core::WaitReason::ActionApproval {
            request, action, ..
        }) = view.waiting_on.first()
        else {
            return Err("missing plugin approval".into());
        };
        assert_eq!(action.tool, "plugin.write");
        assert_eq!(
            serde_json::from_str::<Value>(&action.input)?["arguments"]["body"]["content"],
            "review this"
        );
        Ok(request.clone())
    };
    let review = |task: &str, request: &str, id: &str, choice: &str| {
        call(
            root,
            json!({"ReviewAction":{"target":{"task":task,"command_id":id,"version":1},"request":request,"choice":choice}}),
        )
    };
    let approved = submit()?;
    let first = pending(&mut kernel, &approved)?;
    let declined = submit()?;
    let second = pending(&mut kernel, &declined)?;
    assert!(review(&declined, &first, "wrong-task", "Approve").is_err());
    review(&declined, &second, "declined", "Decline")?;
    assert!(!root.join("sent").exists());
    drop(worker);
    let _replacement = Worker::start(root, true)?;
    review(&approved, &first, "approved", "Approve")?;
    assert_eq!(
        wait(&mut kernel, &approved, "completed")?
            .artifact
            .as_deref(),
        Some("confirmed by platform")
    );
    review(&approved, &first, "approved", "Approve")?;
    let revoked = submit()?;
    let third = pending(&mut kernel, &revoked)?;
    fs::write(root.join("plugin.fixture"), "second-installation")?;
    review(&revoked, &third, "stale", "Approve")?;
    assert!(
        wait(&mut kernel, &revoked, "failed")?
            .problem
            .unwrap()
            .contains("授权已变更")
    );
    assert_eq!(fs::read_to_string(root.join("sent"))?.lines().count(), 1);
    Ok(())
}

#[test]
fn disabled_or_replaced_plugin_leaves_other_plugin_available() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let fixture = root.join("plugin.fixture");
    fs::write(&fixture, "initial installation")?;
    fs::write(root.join("plugin.independent"), "independent installation")?;
    let worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let check = |kernel: &mut Kernel, goal| -> Result<()> {
        let task = submit_chat(root, goal)?;
        let snapshot = wait(kernel, &task, "completed")?;
        assert_eq!(snapshot.artifact.as_deref(), Some("independent receipt"));
        assert!(
            !snapshot
                .waiting_on
                .iter()
                .any(|reason| matches!(reason, lunima_core::WaitReason::ActionApproval { .. }))
        );
        Ok(())
    };
    check(&mut kernel, "use both plugins")?;
    fs::remove_file(&fixture)?;
    check(&mut kernel, "use independent plugin alone")?;
    fs::write(&fixture, "replacement installation")?;
    drop(worker);
    let omit = root.join("omit.fixture");
    fs::write(&omit, "excluded from registry")?;
    let worker = Worker::start(root, true)?;
    check(&mut kernel, "use independent plugin alone")?;
    drop(worker);
    fs::remove_file(omit)?;
    let _worker = Worker::start(root, true)?;
    check(&mut kernel, "use both plugins")?;
    assert!(!root.join("sent").exists());
    Ok(())
}

#[test]
fn plugin_reconciliation_uses_original_operation_id_after_executor_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::write(root.join("plugin.fixture"), "original installation")?;
    let worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let task = submit_chat(root, "recover a plugin write")?;
    let direct_task = submit_chat(root, "reply to an authorized contact")?;
    let review = wait(&mut kernel, &task, "waiting")?;
    let Some(lunima_core::WaitReason::ActionApproval { request, .. }) = review.waiting_on.first()
    else {
        return Err("missing approval for fixture write".into());
    };
    let direct = wait(&mut kernel, &direct_task, "waiting")?;
    let direct_receipt = direct
        .pending_receipts
        .first()
        .ok_or("missing unreviewed write receipt")?;
    assert_eq!(direct_receipt.action.tool, "plugin.write.preauthorized");
    let direct_send = format!(
        "{} reply to an authorized contact\n",
        direct_receipt.operation
    );
    assert_eq!(fs::read_to_string(root.join("sent"))?, direct_send);
    call(
        root,
        json!({"ReviewAction":{"target":{"task":task,"command_id":"approve-recovery-test","version":1},"request":request,"choice":"Approve"}}),
    )?;
    let pending = wait(&mut kernel, &task, "waiting")?;
    let receipt = pending
        .pending_receipts
        .first()
        .ok_or("missing durable receipt")?;
    assert!(
        receipt
            .evidence
            .as_deref()
            .is_some_and(|evidence| evidence.contains("fixture receipt was lost"))
    );
    let operation = &receipt.operation;
    let expected_send = format!("{direct_send}{operation} recover this write\n");
    assert_eq!(fs::read_to_string(root.join("sent"))?, expected_send);

    drop(worker);
    let _replacement = Worker::start(root, true)?;
    fs::write(root.join("receipt-visible"), "visible")?;
    call(
        root,
        json!({"Recheck":{"task":direct_task,"operation":direct_receipt.operation}}),
    )?;
    assert_eq!(
        wait(&mut kernel, &direct_task, "completed")?
            .artifact
            .as_deref(),
        Some("recovered provider receipt")
    );
    call(root, json!({"Recheck":{"task":task,"operation":operation}}))?;
    let finished = wait(&mut kernel, &task, "completed")?;
    assert_eq!(
        finished.artifact.as_deref(),
        Some("recovered provider receipt")
    );
    assert_eq!(fs::read_to_string(root.join("sent"))?, expected_send);
    Ok(())
}

#[test]
fn fresh_desktop_uses_only_its_api_and_rejects_old_clients() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let _worker = Worker::start(root, true)?;
    let submit = json!({"Submit":{"goal":"Full","command_id":"old-client"}});
    assert!(protocol::call(root, serde_json::from_value(submit)?).is_err());
    assert!(
        call(
            root,
            json!({"Collaborate":{"command_id":Uuid::new_v4().to_string()}})
        )
        .is_err()
    );
    assert!(call(root,json!({"ScheduleFollowUp":{"id":Uuid::new_v4().to_string(),"due_at_ms":1,"text":"no model"}})).is_err());
    assert_eq!(call(root, json!("List"))?, json!([]));
    let accepted = call(
        root,
        json!({"Chat":{"command_id":"turn","conversation":Uuid::new_v4().to_string(),
        "profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":"original input"}}),
    )?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    assert_eq!(
        wait(&mut kernel, accepted["task"].as_str().unwrap(), "completed")?
            .artifact
            .as_deref(),
        Some("provider returned original input")
    );
    for file in [
        "sample-draft-mode",
        "sample-draft-service",
        "materials",
        "drafts",
        "shared",
    ] {
        assert!(!root.join(file).exists(), "unexpected sample path {file}");
    }
    Ok(())
}

#[test]
fn upgraded_workspace_preserves_real_timers_history_and_cancellation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let demo = SampleHost::initialize(root)?;
    let db = Database::sqlite(root.join("state.sqlite"));
    let mut kernel = Kernel::open_database(&db)?;
    let old = kernel.submit("old", sample::OFFLINE_GOAL, &sample::grants())?;
    while kernel.tick(&FixedModel, &demo)? {}
    let draft = sample::read_artifact(root, &kernel.snapshot(&old)?, false)?;
    let hold = kernel.submit_with_checkpoint(
        "held",
        sample::GOAL,
        &sample::grants(),
        Some("draft.save"),
    )?;
    while kernel.tick(&FixedModel, &demo)? {}
    assert_eq!(kernel.snapshot(&hold)?.state, "waiting");
    let ctx = chat::context(&Uuid::new_v4().to_string())?;
    let legacy_turn = kernel.submit_in_context(
        &ctx,
        "previous",
        "must-stay-local",
        &[team::publish_grant()],
    )?;
    while kernel.tick(&OldReminder, &OldReminder)? {}
    assert_eq!(
        kernel.snapshot(&legacy_turn)?.artifact.as_deref(),
        Some("must-stay-local")
    );
    let mut follow = FollowUp {
        source: "desktop".into(),
        event_id: "unbound".into(),
        due_at_ms: 1,
        goal: "do not publish this".into(),
        grants: vec![team::publish_grant()],
    };
    kernel.schedule_follow_up(&ctx, &follow)?;
    follow.event_id = "already-fired".into();
    kernel.schedule_follow_up(&ctx, &follow)?;
    let FollowUpState::Fired {
        task: formerly_queued,
    } = kernel.deliver_follow_up(&ctx, "desktop", "already-fired")?
    else {
        panic!("overdue reminder was not materialized");
    };
    follow.event_id = "bound".into();
    follow.goal = "original follow-up".into();
    follow.grants = vec![
        Selection {
            profile: Uuid::new_v4().to_string(),
            model: "api-fixture".into(),
        }
        .grant()?,
    ];
    kernel.schedule_follow_up(&ctx, &follow)?;
    let sample_count = fs::read_dir(root.join("drafts"))?.count();
    let _worker = Worker::start(root, true)?;
    let rejected = wait(&mut kernel, &formerly_queued, "failed")?;
    assert!(rejected.artifact.is_none());
    assert!(rejected.problem.unwrap().contains("旧版演示"));
    let mut new_turn = json!({"Chat":{"command_id":"new-api","conversation":ctx.conversation,"anchor":legacy_turn,
        "profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":"new input"}});
    assert!(call(root, new_turn.clone()).is_err());
    new_turn["Chat"].as_object_mut().unwrap().remove("anchor");
    let new = call(root, new_turn)?;
    assert_eq!(
        wait(&mut kernel, new["task"].as_str().unwrap(), "completed")?
            .artifact
            .as_deref(),
        Some("provider returned new input")
    );
    assert_eq!(
        call(root, json!({"ReadDraft":{"task":old,"shared":false}}))?,
        draft
    );
    assert!(
        call(
            root,
            json!({"Release":{"task":hold,"version":1,"command_id":"legacy-release"}})
        )
        .is_err()
    );
    assert_eq!(
        call(
            root,
            json!({"Cancel":{"task":hold,"version":1,"command_id":"cancel"}})
        )?["state"],
        "cancelled"
    );
    assert!(matches!(
        kernel.follow_up_status(&ctx, "desktop", "unbound")?,
        FollowUpState::Cancelled
    ));
    let until = Instant::now() + Duration::from_secs(10);
    let fired = loop {
        if let FollowUpState::Fired { task } = kernel.follow_up_status(&ctx, "desktop", "bound")? {
            break task;
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        wait(&mut kernel, &fired, "completed")?.artifact.as_deref(),
        Some("provider returned original follow-up")
    );
    assert_eq!(fs::read_dir(root.join("drafts"))?.count(), sample_count);
    Ok(())
}

#[test]
fn desktop_cannot_submit_to_an_already_running_demo_worker() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let _worker = Worker::start(root, false)?;
    assert_eq!(call(root, json!("List"))?, json!([]));
    assert!(
        call(root, json!({"Submit":{"command_id":"forbidden"}}))
            .unwrap_err()
            .to_string()
            .contains("只能查看记录或取消任务")
    );
    let task = protocol::call(
        root,
        serde_json::from_value(
            json!({"Submit":{"command_id":"explicit-demo","pause_before_write":true}}),
        )?,
    )?;
    assert_eq!(
        call(
            root,
            json!({"Cancel":{"task":task["task"],"version":1,"command_id":"stop"}})
        )?["state"],
        "cancelled"
    );
    Ok(())
}
