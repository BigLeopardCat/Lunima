use super::super::{
    BrowserConfig, OPERATION, WorkspacePlugin,
    tests::{config, ok, serve, test_endpoint, tool_text, workspace},
};
use super::*;

const PAGE: &str = "https://site.test/form";
const ACTION: &str = "https://site.test/entry";

fn task(db: &Connection, room: Uuid, task: &str) -> Result<()> {
    db.execute("INSERT INTO tasks(id,command,submission,goal,grants,state) VALUES (?1,?1,'{}','登记','[]','running')", [task])?;
    db.execute("INSERT INTO task_context(task,tenant,subject,conversation,agent) VALUES (?1,?2,?3,?4,'Lunima')",
        params![task,chat::TENANT,chat::SUBJECT,room.to_string()])?;
    Ok(())
}

fn action(db: &Connection, task: &str, operation: &str, approved: bool) -> Result<()> {
    db.execute(
        "INSERT INTO actions(operation,task,version,action) VALUES (?1,?2,1,'{}')",
        params![operation, task],
    )?;
    if approved {
        db.execute("INSERT INTO action_approvals(id,task,version,action,policy_revision,state) VALUES (?1,?2,1,'{}',1,'dispatched')", params![operation,task])?;
    }
    Ok(())
}

#[test]
fn browser_form_grants_do_not_expand_legacy_access() -> Result<()> {
    let (_workspace, plugin) = workspace()?;
    let room = Uuid::new_v4();
    let old: BrowserConfig = serde_json::from_value(
        json!({"origin":"https://site.test","endpoint":"http://127.0.0.1:2/mcp"}),
    )?;
    let legacy = plugin.change(room, Some(old), None)?.unwrap();
    assert!(!legacy.allow_forms);
    assert_eq!(
        plugin.access_for_revision(&legacy.revision)?.operations,
        [OPERATION]
    );
    assert!(plugin.access_for_revision(&legacy.revision)?.read_only);
    let config = BrowserConfig {
        allow_forms: true,
        ..config(legacy.endpoint)
    };
    let enabled = plugin
        .change(room, Some(config), Some(&legacy.revision))?
        .unwrap();
    assert!(
        plugin
            .access_for_revision(&legacy.revision)?
            .operations
            .is_empty()
    );
    assert_eq!(
        plugin.access_for_revision(&enabled.revision)?.operations,
        [OPERATION, PREPARE, SUBMIT]
    );
    assert!(!plugin.access_for_revision(&enabled.revision)?.read_only);
    let db = plugin.db()?;
    db.execute(
        "INSERT INTO desktop_rooms(room,scoped) VALUES (?1,1)",
        [room.to_string()],
    )?;
    db.execute(
        "UPDATE desktop_rooms SET archived=1 WHERE room=?1",
        [room.to_string()],
    )?;
    assert!(
        plugin
            .access_for_revision(&enabled.revision)?
            .operations
            .is_empty()
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM desktop_browser_form_access",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}

#[test]
fn browser_form_binds_submitted_values_scope_approval_and_attempt() -> Result<()> {
    let (_workspace, plugin) = workspace()?;
    let room = Uuid::new_v4();
    let (listener, endpoint) = test_endpoint();
    let server = serve(listener, |socket, body| {
        let reply = match body["id"].as_str().unwrap() {
            "prepare" => {
                json!({"state":"prepared","form":{"action":ACTION,"fields":[{"name":"message","label":"留言"}]}})
            }
            "confirmed" => {
                json!({"state":"complete","status":201,"page":{"url":ACTION,"snapshot":"收到留言","truncated":false}})
            }
            other => panic!("unexpected dispatched form operation {other}"),
        };
        ok(
            socket,
            &body["id"],
            tool_text(format!("### Result\n{reply}")),
            "",
        );
    });
    let access = plugin
        .change(
            room,
            Some(BrowserConfig {
                allow_forms: true,
                ..config(endpoint)
            }),
            None,
        )?
        .unwrap();
    let db = plugin.db()?;
    task(&db, room, "first")?;
    task(&db, room, "sibling")?;
    action(&db, "first", "prepare", false)?;
    action(&db, "first", "unapproved", false)?;
    action(&db, "sibling", "other-task", true)?;
    action(&db, "first", "confirmed", true)?;
    let revision = &access.revision;
    let prepare = json!({"url":PAGE,"fields":{"message":"你好"}});
    assert!(!plugin.is_write(PREPARE, &prepare)?);
    let preview: Value =
        serde_json::from_str(&plugin.execute(revision, "prepare", PREPARE, prepare)?)?;
    assert_eq!(preview["action"], ACTION);
    assert_eq!(preview["fields"]["message"], "你好");
    assert!(plugin.is_write(SUBMIT, &preview)?);
    assert!(!plugin.preauthorizes_write(SUBMIT, &preview)?);
    let submit = |op: &str, args: &Value| plugin.execute(revision, op, SUBMIT, args.clone());
    for (field, value) in [
        ("action", json!("https://site.test/other")),
        ("url", json!("https://site.test/other")),
        ("fields", json!({"message":"替换"})),
    ] {
        let mut changed = preview.clone();
        changed[field] = value;
        assert!(
            submit("confirmed", &changed)
                .unwrap_err()
                .is::<chat::Rejected>()
        );
    }
    assert!(
        submit("unapproved", &preview)
            .unwrap_err()
            .is::<chat::Rejected>()
    );
    assert!(
        submit("other-task", &preview)
            .unwrap_err()
            .is::<chat::Rejected>()
    );
    let fresh_executor = BrowserMcp::new(plugin.root.clone());
    assert!(
        fresh_executor
            .execute(revision, "confirmed", SUBMIT, preview.clone())
            .unwrap_err()
            .is::<chat::Rejected>()
    );
    let (first, replay) = thread::scope(|s| {
        let first = s.spawn(|| submit("confirmed", &preview));
        let second = submit("confirmed", &preview);
        (first.join().unwrap(), second)
    });
    let (receipt, replay) = match (first, replay) {
        (Ok(receipt), Err(replay)) | (Err(replay), Ok(receipt)) => (receipt, replay),
        _ => panic!("a confirmed draft should submit once"),
    };
    assert_eq!(
        serde_json::from_str::<Value>(&receipt)?,
        json!({"status":201,"url":ACTION,"snapshot":"收到留言","truncated":false})
    );
    assert!(!replay.is::<chat::Rejected>());
    assert!(
        !fresh_executor
            .execute(revision, "confirmed", SUBMIT, preview)
            .unwrap_err()
            .is::<chat::Rejected>()
    );
    assert_eq!(
        server
            .join()
            .unwrap()
            .iter()
            .filter(|c| *c == "browser_run_code_unsafe")
            .count(),
        2
    );
    Ok(())
}

#[test]
fn browser_form_invalidation_prevents_external_submission() -> Result<()> {
    for invalidation in [
        "expired",
        "cancelled",
        "changed",
        "declined",
        "revoked",
        "endpoint",
        "origin",
    ] {
        let (_workspace, plugin) = workspace()?;
        let room = Uuid::new_v4();
        let (listener, endpoint) = test_endpoint();
        let server = serve(listener, |socket, body| {
            assert_eq!(body["id"], "prepare");
            let form = json!({"state":"prepared","form":{"action":ACTION,"fields":[{"name":"message","label":"留言"}]}});
            ok(
                socket,
                &body["id"],
                tool_text(format!("### Result\n{form}")),
                "",
            );
        });
        let grant = plugin
            .change(
                room,
                Some(BrowserConfig {
                    allow_forms: true,
                    ..config(endpoint)
                }),
                None,
            )?
            .unwrap();
        let db = plugin.db()?;
        task(&db, room, "first")?;
        action(&db, "first", "prepare", false)?;
        action(&db, "first", "submit", true)?;
        let prepared = plugin.execute(
            &grant.revision,
            "prepare",
            PREPARE,
            json!({"url":PAGE,"fields":{"message":"申请"}}),
        )?;
        let preview: Value = serde_json::from_str(&prepared)?;
        match invalidation {
            "expired" => {
                let id = Uuid::parse_str(preview["draft_id"].as_str().unwrap())?;
                plugin
                    .drafts
                    .pool
                    .lock()
                    .unwrap()
                    .entries
                    .get_mut(&id)
                    .unwrap()
                    .expires = Instant::now();
            }
            "cancelled" => {
                db.execute("UPDATE tasks SET state='cancelled' WHERE id='first'", [])?;
            }
            "changed" => {
                db.execute("UPDATE tasks SET version=2 WHERE id='first'", [])?;
            }
            "declined" => {
                db.execute(
                    "UPDATE action_approvals SET state='declined' WHERE id='submit'",
                    [],
                )?;
                db.execute("UPDATE tasks SET state='waiting' WHERE id='first'", [])?;
            }
            "revoked" => {
                plugin.change(room, None, Some(&grant.revision))?;
            }
            "endpoint" => {
                db.execute("UPDATE desktop_browser_access SET endpoint='http://127.0.0.1:2/mcp' WHERE revision=?1",[&grant.revision])?;
            }
            "origin" => {
                db.execute("UPDATE desktop_browser_access SET origin='https://other.test' WHERE revision=?1",[&grant.revision])?;
            }
            _ => unreachable!(),
        }
        assert!(
            plugin
                .execute(&grant.revision, "submit", SUBMIT, preview)
                .unwrap_err()
                .is::<chat::Rejected>()
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM desktop_browser_form_attempts",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        drop(plugin);
        assert_eq!(
            server
                .join()
                .unwrap()
                .iter()
                .filter(|c| *c == "browser_run_code_unsafe")
                .count(),
            1
        );
    }
    Ok(())
}

#[test]
fn browser_form_slots_bound_in_flight_sessions_and_release_on_failure() {
    let drafts = Drafts::default();
    let mut slots: Vec<_> = (0..MAX_SESSIONS)
        .map(|_| drafts.reserve().unwrap())
        .collect();
    assert!(drafts.reserve().is_err());
    slots.pop();
    assert!(drafts.reserve().is_ok());
}

#[test]
fn browser_form_lost_receipt_preserves_attempt_without_repeating_submission() -> Result<()> {
    let (_workspace, plugin) = workspace()?;
    let (listener, endpoint) = test_endpoint();
    let server = serve(listener, |socket, body| {
        if body["id"] == "prepare" {
            let reply = json!({"state":"prepared","form":{"action":ACTION,"fields":[{"name":"message","label":"留言"}]}});
            ok(
                socket,
                &body["id"],
                tool_text(format!("### Result\n{reply}")),
                "",
            );
        } else {
            assert_eq!(body["id"], "submit"); // Drop the connection after receiving the tool call.
        }
    });
    let room = Uuid::new_v4();
    let grant = plugin
        .change(
            room,
            Some(BrowserConfig {
                allow_forms: true,
                ..config(endpoint)
            }),
            None,
        )?
        .unwrap();
    let db = plugin.db()?;
    task(&db, room, "first")?;
    action(&db, "first", "prepare", false)?;
    action(&db, "first", "submit", true)?;
    let preview: Value = serde_json::from_str(&plugin.execute(
        &grant.revision,
        "prepare",
        PREPARE,
        json!({"url":PAGE,"fields":{"message":"申请"}}),
    )?)?;
    let err = plugin
        .execute(&grant.revision, "submit", SUBMIT, preview.clone())
        .unwrap_err();
    assert!(!err.is::<chat::Rejected>());
    let restarted = BrowserMcp::new(plugin.root.clone());
    let replay = restarted
        .execute(&grant.revision, "submit", SUBMIT, preview.clone())
        .unwrap_err();
    assert!(!replay.is::<chat::Rejected>());
    assert!(matches!(
        restarted.reconcile(&grant.revision, "submit", SUBMIT, &preview)?,
        lunima_core::Reconciliation::Unknown(_)
    ));
    assert_eq!(
        server
            .join()
            .unwrap()
            .iter()
            .filter(|c| *c == "browser_run_code_unsafe")
            .count(),
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT draft FROM desktop_browser_form_attempts WHERE operation='submit'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        preview["draft_id"].as_str().unwrap()
    );
    db.execute("DELETE FROM actions WHERE operation='submit'", [])?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM desktop_browser_form_attempts",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}
