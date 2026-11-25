use super::{Worker, call, wait};
use lunima_core::{Database, FollowUp, Kernel, Result};
use lunima_local::{chat, chat::Selection, protocol};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

// The test owns the executor process and its temporary workspace. These gates make the
// order of cancellation, delegation and the real model receipt deterministic.
pub(super) fn model_response(input: &str) -> Result<Option<String>> {
    let state: Value = serde_json::from_str(input).unwrap_or(Value::Null);
    let goal = state["goal"].as_str().unwrap_or(input);
    if !matches!(
        goal,
        "held network turn" | "delegate a question" | "schedule a reminder"
    ) {
        return Ok(None);
    }
    let root = std::env::var_os("LUNIMA_API_TEST_ROOT").unwrap();
    let root = Path::new(&root);
    if goal == "held network turn"
        || (goal == "delegate a question" && state["peer_replies"] == json!([]))
    {
        fs::write(root.join("model-started"), "ready")?;
        until(|| Ok(root.join("release-model").is_file()))?;
    }
    let answer = match goal {
        "held network turn" => "late provider receipt".into(),
        "delegate a question" if state["peer_replies"] == json!([]) =>
            json!({"action":"delegate","questions":[{"conversation":state["routes"][0]["conversation"],"question":"shared question"}]}).to_string(),
        "schedule a reminder" if state["scheduled"].is_null() =>
            json!({"action":"follow_up","minutes":60,"text":"private pending reminder"}).to_string(),
        _ => json!({"action":"answer","text":"finished"}).to_string(),
    };
    Ok(Some(answer))
}

fn until(mut predicate: impl FnMut() -> Result<bool>) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(12);
    while !predicate()? {
        if Instant::now() >= end {
            return Err("timed out waiting for the conversation test".into());
        }
        thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

#[test]
fn active_task_and_in_flight_cancel_protect_its_room_without_blocking_another() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let _worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let room = Uuid::new_v4().to_string();
    let anchor = submit(root, chat_command(&room, "earlier turn"))?;
    wait(&mut kernel, &anchor, "completed")?;
    let active = submit(root, chat_command(&room, "held network turn"))?;
    until(|| Ok(root.join("model-started").exists()))?;
    assert!(
        manage(root, &anchor, "delete")
            .unwrap_err()
            .to_string()
            .contains("运行或等待")
    );
    let other = submit(
        root,
        chat_command(&Uuid::new_v4().to_string(), "unrelated request"),
    )?;
    wait(&mut kernel, &other, "completed")?;
    assert_eq!(manage(root, &other, "delete")?["deleted"], true);
    let state = call(
        root,
        json!({"Cancel":{"task":active,"version":1,"command_id":"cancel-held"}}),
    )?;
    assert_eq!(state["state"], "cancelled");
    assert!(
        manage(root, &anchor, "delete")
            .unwrap_err()
            .to_string()
            .contains("在途")
    );
    fs::write(root.join("release-model"), "released")?;
    until(|| match manage(root, &anchor, "delete") {
        Ok(_) => Ok(true),
        Err(e) if e.to_string().contains("在途") => Ok(false),
        Err(e) => Err(e),
    })?;
    let later = submit(
        root,
        chat_command(&Uuid::new_v4().to_string(), "later chat still works"),
    )?;
    assert_eq!(
        wait(&mut kernel, &later, "completed")?.artifact.as_deref(),
        Some("provider returned later chat still works")
    );
    assert!(
        manage(root, &active, "delete")?["deleted"]
            .as_bool()
            .unwrap()
    );
    Ok(())
}

#[test]
fn collaborating_conversations_keep_only_already_delivered_copies() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let _worker = Worker::start(root, true)?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let mut coordinator = chat_command(&Uuid::new_v4().to_string(), "delegate a question");
    let peer = submit(
        root,
        chat_command(&Uuid::new_v4().to_string(), "own private history"),
    )?;
    wait(&mut kernel, &peer, "completed")?;
    coordinator["Chat"]["peer"] = json!([peer]);
    coordinator["Chat"]["coordinated"] = true.into();
    let parent = submit(root, coordinator)?;
    until(|| Ok(root.join("model-started").exists()))?;
    // The parent is preparing a delegated call. The target does not yet have its child.
    assert!(
        manage(root, &peer, "delete")
            .unwrap_err()
            .to_string()
            .contains("另一场对话")
    );
    fs::write(root.join("release-model"), "released")?;
    let before = wait(&mut kernel, &parent, "completed")?;
    assert_eq!(before.delegates.len(), 1);
    let child = &before.delegates[0].task;
    assert_eq!(
        before.delegates[0].reply.as_deref(),
        Some("provider returned shared question")
    );
    let previous_cursor = call(root, json!({"Inbox":{}}))?[0]["cursor"]
        .as_i64()
        .unwrap();
    let db = Connection::open(root.join("state.sqlite"))?;
    assert_eq!(manage(root, child, "delete")?["deleted"], true);
    assert!(call(root, json!({"Show":{"task":child}})).is_err());
    assert_eq!(
        counts(&db, "SELECT COUNT(*) FROM tasks WHERE id=?1", &peer)?,
        0
    );
    let after = call(root, json!({"Show":{"task":parent}}))?;
    assert_eq!(after["delegates"][0]["question"], "shared question");
    assert_eq!(
        after["delegates"][0]["reply"],
        "provider returned shared question"
    );
    assert_eq!(
        counts(&db, "SELECT count(*) FROM actions WHERE task=?1", child)?,
        0
    );
    assert_eq!(manage(root, &parent, "delete")?["deleted"], true);
    assert_eq!(
        counts(&db, "SELECT COUNT(*) FROM tasks WHERE id=?1", child)?,
        0
    );
    assert!(
        call(root, json!({"Inbox":{}}))?
            .as_array()
            .unwrap()
            .is_empty()
    );
    let next = Uuid::new_v4().to_string();
    call(
        root,
        json!({"ScheduleFollowUp":{"id":next,"due_at_ms":1,"profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":"new notice"}}),
    )?;
    until(|| {
        Ok(call(root, json!({"Inbox":{}}))?[0]["cursor"]
            .as_i64()
            .is_some_and(|n| n > previous_cursor))
    })?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    Ok(())
}

#[test]
fn old_unscoped_turn_can_be_erased_without_crossing_into_external_chats_or_files() -> Result<()> {
    use lunima_local::sample::{self, FixedModel, SampleHost};
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let database = Database::sqlite(root.join("state.sqlite"));
    let demo = SampleHost::initialize(root)?;
    let mut kernel = Kernel::open_database(&database)?;
    let old = kernel.submit("prior-demo", sample::OFFLINE_GOAL, &sample::grants())?;
    while kernel.tick(&FixedModel, &demo)? {}
    let path = fs::read_dir(root.join("drafts"))?.next().unwrap()?.path();
    let original = fs::read(&path)?;
    let _worker = Worker::start(root, true)?;
    let other = submit(
        root,
        chat_command(&Uuid::new_v4().to_string(), "keep unrelated room"),
    )?;
    let mut external = chat::context(&old)?;
    external.tenant = "lunima-desktop.external.qq".into();
    external.subject = "external-account".into();
    let remote = kernel.submit_in_context(
        &external,
        "signed-channel-event",
        "external conversation",
        &[Selection {
            profile: Uuid::new_v4().to_string(),
            model: "api-fixture".into(),
        }
        .grant()?],
    )?;
    wait(&mut kernel, &remote, "completed")?;
    wait(&mut kernel, &other, "completed")?;
    assert!(manage(root, &remote, "pin").is_err());
    assert!(manage(root, &remote, "delete").is_err());
    assert_eq!(manage(root, &old, "archive")?["room"], old);
    assert_eq!(manage(root, &old, "delete")?["room"], old);
    assert_eq!(manage(root, &old, "delete")?["deleted"], true);
    assert!(kernel.snapshot(&old).is_err());
    assert_eq!(
        kernel
            .snapshot_in_context(&external, &remote)?
            .artifact
            .as_deref(),
        Some("provider returned external conversation")
    );
    assert_eq!(refresh(root)?["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(fs::read(path)?, original);
    Ok(())
}

fn chat_command(room: &str, text: &str) -> Value {
    json!({"Chat":{"command_id":Uuid::new_v4().to_string(),"conversation":room,"profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":text}})
}

#[test]
fn workspace_chat_replays_0615_submission_without_new_planner_or_delegates() -> Result<()> {
    use lunima_core::Grant;
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let room = Uuid::new_v4().to_string();
    let goal = "summarize my request";
    let mut command = chat_command(&room, goal);
    command["Chat"]["workspace_actions"] = json!(true);
    command["Chat"]["allow_conversation_messages"] = json!(true);
    let chat = &command["Chat"];
    let selected = Selection {
        profile: chat["profile"].as_str().unwrap().into(),
        model: "api-fixture".into(),
    };
    // Exact ordinary workspace grants emitted by Desktop 0.6.15, in submission order.
    let original = vec![
        selected.grant()?,
        Grant {
            tool: "conversation.list".into(),
            resource: "workspace".into(),
        },
        Grant {
            tool: "conversation.send".into(),
            resource: "owner-directed".into(),
        },
        Grant {
            tool: "conversation.reference".into(),
            resource: "owner-directed".into(),
        },
    ];
    let mut kernel = Kernel::open(&root.join("state.sqlite"))?;
    let task = kernel.submit_in_context(
        &chat::context(&room)?,
        chat["command_id"].as_str().unwrap(),
        goal,
        &original,
    )?;
    let _worker = Worker::start(root, true)?;
    let completed = wait(&mut kernel, &task, "completed")?;
    assert_eq!(submit(root, command.clone())?, task);
    for (field, changed) in [
        ("text", json!("a different goal")),
        ("model", json!("another-model")),
        ("allow_conversation_messages", json!(false)),
    ] {
        let mut reused = command.clone();
        reused["Chat"][field] = changed;
        let error = submit(root, reused).unwrap_err().to_string();
        assert!(error.contains("command ID conflict"), "{error}");
    }
    let replayed = kernel.snapshot(&task)?;
    assert_eq!(replayed.grants, original);
    assert_eq!(replayed.cursor, completed.cursor);
    assert_eq!(kernel.list()?.len(), 1);
    command["Chat"]["command_id"] = json!(Uuid::new_v4().to_string());
    let fresh = submit(root, command.clone())?;
    let fresh_grants = kernel.snapshot(&fresh)?.grants;
    assert!(fresh_grants.iter().any(|g| g.tool == "model.plan"));
    assert_eq!(
        fresh_grants
            .iter()
            .filter(|g| g.tool == "agent.delegate")
            .count(),
        2
    );
    assert_eq!(submit(root, command)?, fresh);
    Ok(())
}

fn submit(root: &Path, command: Value) -> Result<String> {
    Ok(call(root, command)?["task"].as_str().unwrap().to_owned())
}

fn manage(root: &Path, id: &str, action: &str) -> Result<Value> {
    call(
        root,
        json!({"ManageConversation":{"task":id,"action":action}}),
    )
}

fn refresh(root: &Path) -> Result<Value> {
    call(root, json!({"Refresh":{}}))
}

fn counts(db: &Connection, sql: &str, id: &str) -> Result<i64> {
    Ok(db.query_row(sql, [id], |r| r.get(0))?)
}

#[test]
fn old_separate_delivery_keeps_its_verified_receipt_until_both_sides_are_erased() -> Result<()> {
    use lunima_core::Control;
    use lunima_local::sample::{self, FixedModel, SampleHost};
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let host = SampleHost::initialize(root)?;
    let mut kernel = Kernel::open(&root.join("state.sqlite"))?;
    let mut pairs = Vec::new();
    for index in 0..2 {
        let parent = kernel.submit(
            &format!("original-{index}"),
            sample::PRIVATE_GOAL,
            &sample::grants(),
        )?;
        while kernel.tick(&FixedModel, &host)? {}
        let request = kernel.snapshot(&parent)?.delivery.unwrap().id;
        kernel.control(
            &parent,
            &format!("approved-{index}"),
            1,
            Control::Decide {
                request,
                allow: true,
            },
        )?;
        while kernel.tick(&FixedModel, &host)? {}
        let delivery = kernel.snapshot(&parent)?.delivery.unwrap();
        pairs.push((
            parent,
            delivery.executor.unwrap(),
            delivery.id,
            delivery.result.unwrap(),
        ));
    }
    let _worker = Worker::start(root, true)?;
    let db = Connection::open(root.join("state.sqlite"))?;
    for (index, (parent, child, operation, receipt)) in pairs.into_iter().enumerate() {
        let (first, second) = if index == 0 {
            (parent, child)
        } else {
            (child, parent)
        };
        assert_eq!(manage(root, &first, "delete")?["deleted"], true);
        assert!(call(root, json!({"Show":{"task":first}})).is_err());
        assert_eq!(
            call(root, json!({"Show":{"task":second}}))?["delivery"]["result"],
            receipt
        );
        assert_eq!(
            counts(
                &db,
                "SELECT count(*) FROM actions WHERE operation=?1",
                &operation
            )?,
            1
        );
        assert_eq!(manage(root, &second, "delete")?["deleted"], true);
        assert_eq!(
            counts(
                &db,
                "SELECT count(*) FROM actions WHERE operation=?1",
                &operation
            )?,
            0
        );
        assert!(kernel.snapshot(&first).is_err());
        assert!(kernel.snapshot(&second).is_err());
    }
    assert_eq!(fs::read_dir(root.join("shared"))?.count(), 2);
    Ok(())
}

#[test]
fn whole_conversation_flags_and_erasure_survive_restart() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let worker = Worker::start(root, true)?;
    assert!(protocol::endpoint(root)?.supports_conversation_management);
    let db = Connection::open(root.join("state.sqlite"))?;
    let mut kernel = Kernel::session(&Database::sqlite(root.join("state.sqlite")))?;
    let left = Uuid::new_v4().to_string();
    let right = Uuid::new_v4().to_string();
    let first_cmd = chat_command(&left, "private original turn");
    let first = submit(root, first_cmd.clone())?;
    let second = submit(root, chat_command(&left, "private second turn"))?;
    let sibling = submit(root, chat_command(&right, "keep this chat"))?;
    for turn in [&first, &second, &sibling] {
        wait(&mut kernel, turn, "completed")?;
    }
    call(
        root,
        json!({"Remember":{"target":{"task":first,"topic":"writing","key":"tone","revision":0,"command_id":"keep-tone"},"value":"concise"}}),
    )?;
    for (task, room) in [(&first, &left), (&sibling, &right)] {
        call(
            root,
            json!({"Remember":{
                "target":{"task":task,"scope":"conversation","topic":"writing","key":"tone",
                          "revision":0,"command_id":"session-tone"},
                "value":room,
            }}),
        )?;
    }
    let private =
        chat::stage_attachment_bytes(root, &left, "private.txt", b"private staged excerpt")?;
    let keep = chat::stage_attachment_bytes(root, &right, "keep.txt", b"still available")?;
    fs::write(root.join("original.txt"), "workspace original")?;
    let deadline = i64::MAX / 2;
    let direct = |room: &str| json!({"ScheduleFollowUp":{"id":room,"due_at_ms":deadline,"profile":Uuid::new_v4().to_string(),"model":"api-fixture","text":"future question"}});
    let left_timer = direct(&left);
    call(root, left_timer.clone())?;
    call(root, direct(&right))?;
    let mut plan = chat_command(&left, "schedule a reminder");
    plan["Chat"]["coordinated"] = true.into();
    plan["Chat"]["allow_follow_up"] = true.into();
    let planner = submit(root, plan)?;
    wait(&mut kernel, &planner, "completed")?;
    let events = call(root, json!("FollowUps"))?;
    assert_eq!(events.as_array().unwrap().len(), 3);
    let other_event = events
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["source"] == "desktop-agent")
        .unwrap();
    let ctx = chat::context(other_event["conversation"].as_str().unwrap())?;
    let outbound = FollowUp {
        source: "desktop-agent".into(),
        event_id: other_event["event_id"].as_str().unwrap().into(),
        due_at_ms: deadline,
        goal: "replayed erased reminder".into(),
        grants: vec![
            Selection {
                profile: Uuid::new_v4().to_string(),
                model: "api-fixture".into(),
            }
            .grant()?,
        ],
    };

    let initial = refresh(root)?;
    assert_eq!(
        initial["conversations"][&left],
        json!({"pinned":false,"archived":false})
    );
    let cursor = initial["cursor"].as_i64().unwrap();
    let pin = manage(root, &first, "pin")?;
    assert_eq!(
        pin,
        json!({"room":left,"pinned":true,"archived":false,"deleted":false})
    );
    assert_eq!(manage(root, &second, "pin")?, pin);
    assert!(
        call(root, json!({"Watch":{"after":cursor}}))?
            .as_i64()
            .unwrap()
            > cursor
    );
    assert_eq!(manage(root, &second, "archive")?["archived"], true);
    assert_eq!(manage(root, &sibling, "pin")?["room"], right);
    drop(worker);
    let worker = Worker::start(root, true)?;
    let state = refresh(root)?;
    assert_eq!(
        state["conversations"][&left],
        json!({"pinned":true,"archived":true})
    );
    assert_eq!(
        state["conversations"][&right],
        json!({"pinned":true,"archived":false})
    );
    assert_eq!(manage(root, &first, "restore")?["archived"], false);
    assert_eq!(manage(root, &second, "unpin")?["pinned"], false);
    let receipts = Connection::open(root.join("model-receipts.sqlite"))?;
    let operation = |id: &str| -> Result<String> {
        Ok(db.query_row(
            "SELECT operation FROM actions WHERE task=?1 LIMIT 1",
            [id],
            |r| r.get(0),
        )?)
    };
    let private_op = operation(&first)?;
    let kept_op = operation(&sibling)?;
    assert_eq!(
        counts(
            &receipts,
            "SELECT count(*) FROM replies WHERE operation=?1",
            &private_op
        )?,
        1
    );
    let cursor = refresh(root)?["cursor"].as_i64().unwrap();
    let erased = manage(root, &second, "delete")?;
    assert_eq!(
        erased,
        json!({"room":left,"pinned":false,"archived":false,"deleted":true})
    );
    assert_eq!(manage(root, &first, "delete")?, erased);
    for (room, expected) in [(&left, 0), (&right, 1)] {
        assert_eq!(
            kernel.memory_revision_scoped(
                &chat::context(room)?,
                lunima_core::MemoryScope::Conversation,
                "writing",
                "tone",
            )?,
            expected
        );
        assert_eq!(
            counts(
                &db,
                "SELECT count(*) FROM memory_receipts WHERE command='session-tone' AND json_extract(entry,'$[1].conversation')=?1",
                room
            )?,
            expected
        );
    }
    assert_eq!(
        kernel.memory_revision(&chat::context(&right)?, "writing", "tone")?,
        1
    );
    let state = refresh(root)?;
    assert!(state["cursor"].as_i64().unwrap() > cursor);
    assert_eq!(state["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(state["tasks"][0]["id"], sibling);
    assert!(state["conversations"].get(&left).is_none());
    assert_eq!(state["conversations"][&right]["pinned"], true);
    assert_eq!(call(root, json!("FollowUps"))?.as_array().unwrap().len(), 1);
    assert!(call(root, left_timer).is_err());
    assert!(kernel.schedule_follow_up(&ctx, &outbound).is_err());
    assert!(call(root, first_cmd).is_err());
    assert!(call(root, json!({"Show":{"task":first}})).is_err());
    assert!(manage(root, &second, "restore").is_err());
    assert!(chat::stage_attachment_bytes(root, &left, "late.txt", b"late").is_err());
    let attachments = Connection::open(root.join("chat-attachments.sqlite"))?;
    assert_eq!(
        counts(
            &attachments,
            "SELECT COUNT(*) FROM chat_attachments WHERE id=?1",
            &private.id
        )?,
        0
    );
    assert_eq!(
        counts(
            &attachments,
            "SELECT COUNT(*) FROM chat_attachments WHERE id=?1",
            &keep.id
        )?,
        1
    );
    assert_eq!(
        counts(
            &receipts,
            "SELECT count(*) FROM replies WHERE operation=?1",
            &private_op
        )?,
        0
    );
    assert_eq!(
        counts(
            &receipts,
            "SELECT count(*) FROM replies WHERE operation=?1",
            &kept_op
        )?,
        1
    );
    assert_eq!(
        counts(&db, "SELECT count(*) FROM events WHERE task=?1", &first)?,
        0
    );
    assert_eq!(
        counts(&db, "SELECT count(*) FROM tasks WHERE id=?1", &second)?,
        0
    );
    assert_eq!(
        counts(
            &db,
            "SELECT count(*) FROM tasks WHERE id=?1 AND goal='' AND artifact IS NULL",
            &first
        )?,
        1
    );
    let memory = call(root, json!({"Memories":{"task":sibling,"topic":"writing"}}))?;
    assert_eq!(memory[0]["value"], "concise");
    assert_eq!(memory[0]["source_task"], first);
    assert_eq!(
        fs::read_to_string(root.join("original.txt"))?,
        "workspace original"
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );

    // Emulate an interruption after the state transaction but before the sidecar commit.
    drop(worker);
    db.execute(
        "INSERT INTO desktop_receipts_to_erase VALUES(?1)",
        [&private_op],
    )?;
    db.execute("UPDATE desktop_rooms SET cleanup=1 WHERE room=?1", [&left])?;
    receipts.execute(
        "INSERT INTO replies VALUES(?1,1,'uncollected model text')",
        [&private_op],
    )?;
    let _worker = Worker::start(root, true)?;
    assert_eq!(manage(root, &planner, "delete")?, erased);
    assert_eq!(
        counts(
            &receipts,
            "SELECT count(*) FROM replies WHERE operation=?1",
            &private_op
        )?,
        0
    );
    assert_eq!(refresh(root)?["tasks"][0]["id"], sibling);
    Ok(())
}
