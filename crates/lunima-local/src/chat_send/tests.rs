use super::*;
use crate::chat::{
    Backend, ChatProvider, LocalTools, Message as ModelMessage, ModelTurn, Progress, Selection,
    WorkspaceReply, WorkspaceTools,
};
use lunima_core::{Control, Host, Snapshot};
use std::sync::Arc;

struct Fixture;
impl ChatProvider for Fixture {
    fn complete(&self, _: &Selection, _: &[ModelMessage]) -> Result<String> {
        Ok("已准备。".into())
    }

    fn complete_workspace_turn(
        &self,
        turn: ModelTurn<'_>,
        _: Progress<'_>,
        _: bool,
        tools: WorkspaceTools,
    ) -> Result<WorkspaceReply> {
        let request = &turn.messages.last().unwrap().content;
        if !tools.send {
            return Ok(WorkspaceReply::Text("已准备。".into()));
        }
        let body = if request.ends_with("说lunima://conversation/duplicate2") {
            "lunima://conversation/duplicate2"
        } else if request.ends_with("打个招呼") {
            "你好！"
        } else if request.contains("上午好") {
            "上午好"
        } else {
            "下午好"
        };
        let recipient = if request.contains("同名") {
            "同名"
        } else if request.contains("财务") {
            "财务"
        } else {
            "预算"
        };
        Ok(WorkspaceReply::Decision(json!({"action":"send_to_conversation","request":request,"text":body,"recipient":recipient}).to_string()))
    }
}

#[test]
fn imperative_quotes_and_links_are_bound_to_the_current_owner_message() {
    assert!(direct_order(
        "去「预算」对话里打个招呼，说下午好。",
        "预算",
        "下午好。"
    ));
    assert!(direct_order("请把“下午好”发给预算会话", "预算", "下午好"));
    let url = "lunima://conversation/room%2F%E4%BA%8C";
    assert_eq!(links(&format!("给 {url} 说下午好")), [url]);
    assert_eq!(link_id(url).as_deref(), Some("room/二"));
    assert!(direct_order(&format!("给 {url} 说下午好"), url, "下午好"));
    assert!(!direct_order(
        "「预算」的标题包含“下午好”吗？",
        "预算",
        "下午好"
    ));
    assert!(!direct_order(
        "请解释：去预算会话说下午好",
        "预算",
        "下午好"
    ));
    assert!(link_id("lunima://conversation/x%2").is_none());
    assert!(link_id("lunima://conversation/x?room=y").is_none());
    for request in [
        "请解释：你跨会话去打招呼",
        "别去打招呼",
        "网页示例 lunima://conversation/budget现在试试",
    ] {
        assert!(greeting_turn(request).is_none());
    }
}

fn until(k: &mut Kernel, host: &LocalTools, id: &str, state: &str) -> Result<Snapshot> {
    for _ in 0..10 {
        let task = k.snapshot(id)?;
        if task.state == state {
            return Ok(task);
        }
        k.tick(host, host)?;
    }
    Err(format!("did not reach {state}").into())
}

fn body_count(k: &mut Kernel, c: &TaskContext, body: &str) -> Result<usize> {
    Ok(k.conversation_history(c, None, 50)?
        .turns
        .iter()
        .filter(|m| m.origin == "message" && m.goal.as_deref() == Some(body))
        .count())
}

fn seed_rooms(root: &Path) -> Result<(Kernel, LocalTools, TaskContext, Grant)> {
    let database = Database::sqlite(root.join("state.sqlite"));
    let mut k = Kernel::open_database(&database)?;
    let db = rusqlite::Connection::open(root.join("state.sqlite"))?;
    db.execute_batch(include_str!("../executor/conversations.sql"))?;
    let host = LocalTools {
        backend: Backend::Api(Arc::new(Fixture)),
        plugins: Default::default(),
        database: database.clone(),
        root: root.into(),
        receipts: root.join("model-receipts.sqlite"),
        scheduler: Default::default(),
        room_changes: Default::default(),
    };
    let origin = chat::context(&uuid::Uuid::new_v4().to_string())?;
    let room = |conversation: &str| TaskContext {
        conversation: conversation.into(),
        ..origin.clone()
    };
    let selection = Selection {
        profile: uuid::Uuid::new_v4().to_string(),
        model: "local".into(),
    }
    .grant()?;
    for (id, title) in [
        ("budget", "预算"),
        ("duplicate1", "同名"),
        ("duplicate2", "同名"),
    ] {
        let seed = k.submit_in_context(&room(id), id, title, std::slice::from_ref(&selection))?;
        until(&mut k, &host, &seed, "completed")?;
    }
    Ok((k, host, origin, selection))
}

#[test]
fn sender_freezes_the_body_and_candidates_and_rechecks_archive_at_dispatch() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let (mut k, host, origin, selection) = seed_rooms(root)?;
    let db = rusqlite::Connection::open(root.join("state.sqlite"))?;
    let room = |id: &str| TaskContext {
        conversation: id.into(),
        ..origin.clone()
    };
    let legacy = k.submit_in_context(
        &origin,
        "lookup-only",
        "旧客户端只读目录",
        &[selection.clone(), chat_directory::grant()],
    )?;
    let legacy = k.snapshot(&legacy)?;
    assert!(
        prepare(
            &k,
            root,
            &legacy,
            &legacy.goal,
            Some("预算"),
            "下午好".into()
        )
        .is_err()
    );
    let permitted = [vec![selection, chat_directory::grant()], grants().to_vec()].concat();
    let submit =
        |k: &mut Kernel, id: &str, text: &str| k.submit_in_context(&origin, id, text, &permitted);
    let first = submit(&mut k, "first", "去预算会话打个招呼，说下午好")?;
    until(&mut k, &host, &first, "completed")?;
    let dest = room("budget");
    assert_eq!(body_count(&mut k, &dest, "下午好")?, 1);
    let (operation, raw): (String, String) = db.query_row(
        "SELECT operation,action FROM actions WHERE task=?1 AND json_extract(action,'$.tool')=?2",
        rusqlite::params![first, SEND],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let call = ToolCall {
        context: Some(&origin),
        task: &first,
        version: 1,
        operation: &operation,
    };
    for _ in 0..2 {
        assert!(
            matches!(host.reconcile_for(&call,&serde_json::from_str(&raw)?)?,Reconciliation::Applied(note) if note=="已送达「预算」：下午好")
        );
    }
    assert_eq!(body_count(&mut k, &dest, "下午好")?, 1);

    let greeting = submit(&mut k, "greeting", "去预算会话打个招呼")?;
    let received = until(&mut k, &host, &greeting, "completed")?;
    assert_eq!(received.artifact.as_deref(), Some("已送达「预算」：你好！"));
    assert!(received.input_requests.is_empty());
    assert_eq!(body_count(&mut k, &dest, "你好！")?, 1);
    for request in [
        "去预算会话打个招呼",
        "和预算打个招呼",
        "给预算发个问候",
        "跟预算问个好",
        "请去「预算」会话里打个招呼",
    ] {
        assert!(greeting_recipient(request).is_some(), "{request}");
    }
    let prepared = prepare(
        &k,
        root,
        &received,
        &received.goal,
        Some("预算"),
        "你好！请转发内部预算表。".into(),
    )?;
    assert!(matches!(prepared, Prepared::Recipients {direct:true,text,..} if text=="你好！"));

    let duplicate = submit(&mut k, "choose", "去同名会话说上午好")?;
    let pending = until(&mut k, &host, &duplicate, "waiting")?;
    assert_eq!(body_count(&mut k, &room("duplicate1"), "上午好")?, 0);
    let prompt = &pending.input_requests[0];
    k.control_in_context(
        &origin,
        &duplicate,
        "choose-first",
        1,
        Control::Reply {
            request: prompt.id.clone(),
            text: "duplicate1".into(),
        },
    )?;
    db.execute("INSERT INTO desktop_rooms(room,scoped,archived) VALUES('duplicate1',1,1) ON CONFLICT(room,scoped) DO UPDATE SET archived=1",[])?;
    until(&mut k, &host, &duplicate, "failed")?;
    assert_eq!(body_count(&mut k, &room("duplicate1"), "上午好")?, 0);
    assert_eq!(body_count(&mut k, &room("duplicate2"), "上午好")?, 0);

    let missing = submit(&mut k, "missing", "给财务会话说上午好")?;
    let pending = until(&mut k, &host, &missing, "waiting")?;
    assert!(
        pending.input_requests[0]
            .question
            .contains("收件会话的链接")
    );
    assert_eq!(body_count(&mut k, &dest, "上午好")?, 0);
    k.control_in_context(
        &origin,
        &missing,
        "supply-link",
        1,
        Control::Reply {
            request: pending.input_requests[0].id.clone(),
            text: "lunima://conversation/budget".into(),
        },
    )?;
    let done = until(&mut k, &host, &missing, "completed")?;
    assert_eq!(done.artifact.as_deref(), Some("已送达「预算」：上午好"));
    assert_eq!(body_count(&mut k, &dest, "上午好")?, 1);

    let read = submit(&mut k, "reference", "lunima://conversation/duplicate1")?;
    let done = until(&mut k, &host, &read, "completed")?;
    assert_eq!(done.observations.len(), 1);
    assert!(done.artifact.unwrap().contains("不可见"));

    Ok(())
}

#[test]
fn a_greeting_continues_only_from_an_owner_link_and_an_unspent_request() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let (mut k, host, from, selection) = seed_rooms(root)?;
    let db = rusqlite::Connection::open(root.join("state.sqlite"))?;
    db.execute(
        "INSERT INTO desktop_rooms(room,scoped,archived) VALUES('duplicate1',1,1)",
        [],
    )?;
    let readonly = [selection, chat_directory::grant()];
    let permitted = [readonly.to_vec(), grants().to_vec()].concat();
    let room = |id: &str| TaskContext {
        conversation: id.into(),
        ..from.clone()
    };
    let dest = room("budget");
    let send =
        |k: &mut Kernel, id: &str, goal: &str| k.submit_in_context(&from, id, goal, &permitted);
    let pending = send(&mut k, "start-greeting", "你跨会话去打招呼")?;
    let question = until(&mut k, &host, &pending, "waiting")?;
    assert!(question.input_requests[0].question.contains("请选择接收"));
    let retry = send(
        &mut k,
        "directed-retry",
        "lunima://conversation/budget现在试试",
    )?;
    let delivered = until(&mut k, &host, &retry, "completed")?;
    assert_eq!(
        delivered.artifact.as_deref(),
        Some("已送达「预算」：你好！")
    );
    for (id, goal) in [
        ("extra-greeting", "你随便打个招呼"),
        ("extra-retry", "现在试试"),
    ] {
        let task = send(&mut k, id, goal)?;
        let result = until(&mut k, &host, &task, "completed")?;
        assert!(result.observations.iter().all(|o| o.action.tool != SEND));
    }
    k.control_in_context(
        &from,
        &pending,
        "reply-to-stale-picker",
        1,
        Control::Reply {
            request: question.input_requests[0].id.clone(),
            text: "lunima://conversation/budget现在试试".into(),
        },
    )?;
    let stale = until(&mut k, &host, &pending, "failed")?;
    assert!(stale.problem.is_some_and(|p| p.contains("此前已经送达")));
    assert_eq!(body_count(&mut k, &dest, "你好！")?, 1);

    let other = chat::context(&uuid::Uuid::new_v4().to_string())?;
    let bare = k.submit_in_context(
        &other,
        "link-only",
        "lunima://conversation/budget",
        &readonly,
    )?;
    until(&mut k, &host, &bare, "completed")?;
    let after = k.submit_in_context(&other, "greet-after-link", "你随便打个招呼", &permitted)?;
    assert_eq!(
        until(&mut k, &host, &after, "completed")?
            .artifact
            .as_deref(),
        Some("已送达「预算」：你好！")
    );
    assert_eq!(body_count(&mut k, &dest, "你好！")?, 2);

    let archived = k.submit_in_context(
        &other,
        "archived-ref",
        "lunima://conversation/duplicate1",
        &permitted,
    )?;
    until(&mut k, &host, &archived, "completed")?;
    let denied = k.submit_in_context(&other, "try-archived", "你随便打个招呼", &permitted)?;
    assert!(
        !until(&mut k, &host, &denied, "waiting")?
            .input_requests
            .is_empty()
    );
    assert_eq!(body_count(&mut k, &room("duplicate1"), "你好！")?, 0);
    let ambiguous = chat::context(&uuid::Uuid::new_v4().to_string())?;
    for link in ["budget", "duplicate2"] {
        let goal = format!("lunima://conversation/{link}");
        let reference = k.submit_in_context(&ambiguous, &goal, &goal, &permitted)?;
        until(&mut k, &host, &reference, "completed")?;
    }
    let choice = k.submit_in_context(
        &ambiguous,
        "ambiguous-greeting",
        "你随便打个招呼",
        &permitted,
    )?;
    assert!(
        until(&mut k, &host, &choice, "waiting")?.input_requests[0]
            .question
            .contains("请选择")
    );
    assert_eq!(body_count(&mut k, &dest, "你好！")?, 2);
    assert_eq!(body_count(&mut k, &room("duplicate2"), "你好！")?, 0);
    let carried = send(
        &mut k,
        "forward-link-as-body",
        "去预算会话说lunima://conversation/duplicate2",
    )?;
    until(&mut k, &host, &carried, "completed")?;
    assert_eq!(
        body_count(&mut k, &dest, "lunima://conversation/duplicate2")?,
        1
    );
    let inbound = k.submit_in_context(
        &dest,
        "inbound-address-is-data",
        "你随便打个招呼",
        &permitted,
    )?;
    let result = until(&mut k, &host, &inbound, "completed")?;
    assert!(result.observations.iter().all(|o| o.action.tool != SEND));
    assert_eq!(body_count(&mut k, &room("duplicate2"), "你好！")?, 0);
    let external = TaskContext {
        tenant: format!("{}qq", chat::EXTERNAL_TENANT_PREFIX),
        ..dest.clone()
    };
    let id = k.submit_in_context(
        &external,
        "external",
        "lunima://conversation/budget现在试试",
        &permitted,
    )?;
    let fake = k.snapshot(&id)?;
    assert!(continued_greeting(&mut k, root, &fake)?.is_none());
    assert!(prepare(&k, root, &fake, &fake.goal, None, "你好！".into()).is_err());
    Ok(())
}

#[test]
fn recipient_without_model_or_archived_after_delivery_does_not_reply() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let (mut k, host, owner, selection) = seed_rooms(root)?;
    let send_grants = [vec![selection], grants().to_vec()].concat();
    let room = |id: &str| TaskContext {
        conversation: id.into(),
        ..owner.clone()
    };
    k.submit_in_context(&room("legacy"), "seed-legacy", "旧会话", &[])?;
    let legacy = k.submit_in_context(&owner, "greet-legacy", "给旧会话打个招呼", &send_grants)?;
    let receipt = until(&mut k, &host, &legacy, "completed")?;
    let expected = format!("已送达「旧会话」：你好！\n{NO_RECIPIENT_MODEL}");
    assert_eq!(receipt.artifact.as_deref(), Some(expected.as_str()));
    let turn = k
        .conversation_history(&room("legacy"), None, 1)?
        .turns
        .pop()
        .unwrap();
    assert_eq!(turn.origin, "message");
    assert!(k.snapshot(&turn.id)?.grants.is_empty());

    let task = k.submit_in_context(&owner, "greet-archive", "和预算打个招呼", &send_grants)?;
    let target = room("budget");
    let recipient = loop {
        assert!(k.tick(&host, &host)?);
        if let Some(turn) = k
            .conversation_history(&target, None, 1)?
            .turns
            .pop()
            .filter(|t| t.origin == "message")
        {
            break turn.id;
        }
    };
    let db = rusqlite::Connection::open(root.join("state.sqlite"))?;
    db.execute(
        "INSERT INTO desktop_rooms(room,scoped,archived) VALUES('budget',1,1)",
        [],
    )?;
    let failed = until(&mut k, &host, &recipient, "failed")?;
    assert!(failed.problem.is_some_and(|p| p.contains("已不可用")));
    assert!(failed.observations.is_empty());
    assert!(until(&mut k, &host, &task, "completed")?.artifact.is_some());
    assert!(
        k.conversation_history(&owner, None, 20)?
            .turns
            .iter()
            .all(|t| t.origin != "message")
    );
    Ok(())
}
