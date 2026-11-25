use super::{Worker, call, wait};
use lunima_core::{Database, Kernel, Result, Snapshot};
use lunima_local::{chat, team};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const INITIAL: &str = "你跨会话去打招呼";
const FOLLOW_UP: &str = "你随便打个招呼";
const TARGET: &str = "复验收件会话";
const GREETING: &str = "你好！";
const LINK: &str = "lunima://conversation/";

pub(super) fn model_response(
    messages: &[chat::Message],
    planner: bool,
    tools: chat::WorkspaceTools,
) -> Result<Option<chat::WorkspaceReply>> {
    let Some(last) = messages.last() else {
        return Ok(None);
    };
    let Ok(plan) = serde_json::from_str::<Value>(&last.content) else {
        return Ok(None);
    };
    let goal = plan["goal"].as_str().unwrap_or_default();
    let decision = if goal == INITIAL {
        assert!(planner && tools.directory && !tools.send);
        if plan["conversation_pages"] == json!([]) {
            json!({"action":"list_conversations","limit":5})
        } else {
            json!({"action":"answer","text":"我查到了会话目录。请给我你想找的会话链接。"})
        }
    } else if goal.starts_with(LINK) && goal.ends_with("现在试试") {
        assert!(planner && tools.send);
        // Reproduce a legacy model that recognizes the pasted link without issuing a send.
        json!({"action":"answer","text":"我看到了链接。"})
    } else if goal.starts_with(LINK) && !tools.send {
        assert!(planner && tools.directory);
        json!({"action":"answer","text":"已收到你提供的链接。"})
    } else if goal == FOLLOW_UP {
        assert!(planner && tools.send);
        // This is a real native call with an unusable same-turn recipient. The host must
        // either ground the earlier owner reference or preserve a previous delivery.
        json!({"action":"send_to_conversation","request":FOLLOW_UP,
            "recipient":TARGET,"text":GREETING})
    } else {
        return Ok(None);
    };
    Ok(Some(chat::WorkspaceReply::Decision(decision.to_string())))
}

fn submit(
    root: &Path,
    conversation: &str,
    profile: &str,
    text: &str,
    anchor: Option<&str>,
    plan: bool,
    grant_send: bool,
) -> Result<String> {
    let response = call(
        root,
        json!({"Chat":{
            "command_id":Uuid::new_v4().to_string(),"conversation":conversation,"profile":profile,
            "model":"api-fixture","anchor":anchor,"text":text,"workspace_actions":true,
            "allow_conversation_messages":grant_send,"coordinated":plan,"allow_follow_up":plan
        }}),
    )?;
    Ok(response["task"].as_str().ok_or("missing task")?.into())
}

fn settled(kernel: &mut Kernel, task: &str) -> Result<Snapshot> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = kernel.snapshot(task)?;
        if !matches!(snapshot.state.as_str(), "accepted" | "running") {
            return Ok(snapshot);
        }
        if Instant::now() >= deadline {
            return Err(format!("greeting turn {task} did not settle").into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn assert_planned(turn: &Snapshot) {
    assert!(turn.grants.iter().any(|grant| grant.tool == team::PLAN));
    assert!(!turn.grants.iter().any(|grant| grant.tool == chat::TOOL));
}

fn deliveries(db: &Connection) -> Result<Vec<(String, String, String)>> {
    let mut query =
        db.prepare("SELECT m.source_task,m.operation,m.turn FROM conversation_messages m JOIN actions a ON a.operation=m.operation WHERE json_extract(a.action,'$.tool')='conversation.send'")?;
    Ok(query
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

#[derive(Debug)]
enum SecondTurn {
    Try,
    Reference,
    LegacyReference,
    Direct,
    LinkWithDemonstrative,
}

fn replay_trace(second_turn: SecondTurn) -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let _worker = Worker::start(root, true)?;
    let location = root.join("state.sqlite");
    let db = Connection::open(&location)?;
    let mut kernel = Kernel::session(&Database::sqlite(&location))?;
    let target = Uuid::new_v4().to_string();
    let sender = Uuid::new_v4().to_string();
    let profile = Uuid::new_v4().to_string();
    let seed = submit(root, &target, &profile, TARGET, None, false, false)?;
    wait(&mut kernel, &seed, "completed")?;
    let initial = submit(root, &sender, &profile, INITIAL, None, true, false)?;
    let initial_result = wait(&mut kernel, &initial, "completed")?;
    assert_planned(&initial_result);
    assert!(
        !initial_result
            .grants
            .iter()
            .any(|grant| grant.tool == "conversation.send")
    );
    assert!(
        initial_result
            .observations
            .iter()
            .any(|o| o.action.tool == "conversation.list")
    );
    assert!(deliveries(&db)?.is_empty());

    let address = format!("{LINK}{target}");
    let second_input = match second_turn {
        SecondTurn::Try => format!("{address}现在试试"),
        SecondTurn::Reference | SecondTurn::LegacyReference => address,
        SecondTurn::Direct => format!("{address}打个招呼"),
        SecondTurn::LinkWithDemonstrative => format!("{address}和这个会话打个招呼"),
    };
    let second = submit(
        root,
        &sender,
        &profile,
        &second_input,
        Some(&initial),
        true,
        !matches!(second_turn, SecondTurn::LegacyReference),
    )?;
    let second_result = settled(&mut kernel, &second)?;
    assert_planned(&second_result);
    let before_retry = deliveries(&db)?;
    assert!(before_retry.len() <= 1);
    if matches!(second_turn, SecondTurn::Reference) {
        assert!(
            before_retry.is_empty(),
            "a bare link only resolves the reference"
        );
        assert!(
            second_result
                .artifact
                .as_deref()
                .is_some_and(|text| text.contains(TARGET))
        );
    }
    if matches!(second_turn, SecondTurn::LegacyReference) {
        assert!(before_retry.is_empty());
        assert!(
            !second_result
                .grants
                .iter()
                .any(|grant| grant.tool == "conversation.send")
        );
    }
    if matches!(
        second_turn,
        SecondTurn::Direct | SecondTurn::LinkWithDemonstrative
    ) {
        assert!(second_result.input_requests.is_empty());
        assert_eq!(
            before_retry.len(),
            1,
            "the explicit linked greeting should already be sent"
        );
        assert_eq!(second_result.state, "completed");
    }
    let final_task = if second_result.state == "waiting" {
        let input = second_result
            .input_requests
            .iter()
            .find(|request| request.state == "pending")
            .ok_or("greeting task is waiting without a clarifying question")?;
        call(
            root,
            json!({"Reply":{
                "target":{"task":second,"version":second_result.version,"command_id":Uuid::new_v4().to_string()},
                "request":input.id,"text":FOLLOW_UP
            }}),
        )?;
        second.clone()
    } else {
        assert_eq!(second_result.state, "completed");
        submit(
            root,
            &sender,
            &profile,
            FOLLOW_UP,
            Some(&second),
            true,
            true,
        )?
    };
    let final_result = settled(&mut kernel, &final_task)?;
    assert_planned(&final_result);
    let delivered = deliveries(&db)?;
    assert_eq!(
        delivered.len(),
        1,
        "expected exactly one stored greeting after retry; second_turn={second_turn:?}, second={:?}, third={:?}",
        second_result.artifact,
        final_result.artifact
    );
    if !before_retry.is_empty() {
        assert_eq!(
            delivered, before_retry,
            "the unspecific follow-up must not repeat the prior delivery"
        );
    }
    let (sender_task, operation, received_task) = &delivered[0];
    assert!(sender_task == &second || sender_task == &final_task);
    let source = kernel.snapshot(sender_task)?;
    assert_planned(&source);
    assert!(
        source
            .observations
            .iter()
            .any(|o| o.action.tool == team::PLAN)
    );
    let receipts: Vec<_> = source
        .observations
        .iter()
        .filter(|o| o.action.tool == "conversation.send")
        .collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipts[0].output,
        format!("已送达「{TARGET}」：{GREETING}")
    );
    let sender_context = chat::context(&sender)?;
    let target_context = chat::context(&target)?;
    assert_eq!(
        kernel
            .conversation_message_receipt(&sender_context, sender_task, operation)?
            .as_ref(),
        Some(received_task)
    );
    let received = wait(&mut kernel, received_task, "completed")?;
    let answer = "你好，我收到你的问候了！";
    assert_eq!(received.artifact.as_deref(), Some(answer));
    let tools: Vec<_> = received
        .observations
        .iter()
        .map(|o| o.action.tool.as_str())
        .collect();
    assert_eq!(tools, ["model.reply", "conversation.reply"]);
    let returned = kernel
        .conversation_history(&sender_context, None, 10)?
        .turns
        .into_iter()
        .filter(|t| t.origin == "message" && t.source_conversation.as_deref() == Some(&target))
        .collect::<Vec<_>>();
    assert_eq!(returned.len(), 1);
    assert_eq!(returned[0].goal.as_deref(), Some(answer));
    assert!(
        kernel
            .snapshot_in_context(&sender_context, &returned[0].id)?
            .grants
            .is_empty()
    );
    let target_history = kernel.conversation_history(&target_context, None, 8)?;
    let incoming: Vec<_> = target_history
        .turns
        .iter()
        .filter(|turn| turn.origin == "message")
        .collect();
    assert_eq!(incoming.len(), 1);
    assert_eq!(&incoming[0].id, received_task);
    assert_eq!(incoming[0].goal.as_deref(), Some(GREETING));
    assert_eq!(
        incoming[0].source_conversation.as_deref(),
        Some(sender.as_str())
    );
    assert_eq!(incoming[0].state, "completed");
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM actions WHERE task=?1",
            [&returned[0].id],
            |row| row.get::<_, usize>(0)
        )?,
        0,
        "the returned answer must never start another model turn"
    );
    println!(
        "{}",
        json!({"planning":"model.plan","second_turn":format!("{second_turn:?}"),
        "before_follow_up":before_retry.len(),"delivered":delivered.len(),"recipient_model_calls":1,"correlated_replies":returned.len()})
    );
    Ok(())
}

#[test]
fn planner_replays_pasted_link_then_follow_up_without_duplicate_delivery() -> Result<()> {
    replay_trace(SecondTurn::Try)
}

#[test]
fn planner_completes_greeting_after_a_reference_only_reply() -> Result<()> {
    replay_trace(SecondTurn::Reference)
}

#[test]
fn planner_does_not_repeat_a_committed_linked_greeting() -> Result<()> {
    replay_trace(SecondTurn::Direct)
}

#[test]
fn planner_can_reuse_a_read_only_reference_after_a_new_owner_authorization() -> Result<()> {
    replay_trace(SecondTurn::LegacyReference)
}

#[test]
fn owner_pasted_link_and_demonstrative_greet_and_receive_one_reply() -> Result<()> {
    replay_trace(SecondTurn::LinkWithDemonstrative)
}
