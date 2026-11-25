#![cfg(any(feature = "sqlite", feature = "postgres-store"))]
#[path = "agents/conversation_message.rs"]
mod conversation_message;
#[path = "agents/delegated_status.rs"]
mod delegated_status;
use lunima_core::{
    Action, AgentQuestion, AgentRoute, Control, Database, Decision, Grant, Host, Kernel, Model,
    Result, Snapshot, TaskContext,
};

struct Coordinator;
fn evidence() -> Grant {
    Grant {
        tool: "evidence".into(),
        resource: "local".into(),
    }
}
impl Model for Coordinator {
    fn next(&self, t: &Snapshot) -> Result<Decision> {
        if let Some(o) = t.observations.last() {
            return Ok(Decision::Complete(o.output.clone()));
        }
        if matches!(t.goal.as_str(), "consult peer" | "clarify source") {
            if let Some(peer) = t.delegates.first() {
                return Ok(Decision::Act(Action {
                    tool: "evidence".into(),
                    resource: "local".into(),
                    input: peer.reply.clone().ok_or("missing peer reply")?,
                }));
            }
            let (room, question) = if t.goal == "consult peer" {
                ("alpha", "clarify source")
            } else {
                ("main", "verified at source")
            };
            return Ok(Decision::Delegate(vec![AgentQuestion {
                agent: room.into(),
                conversation: room.into(),
                question: question.into(),
            }]));
        }
        let answer = if t.goal == "root" && t.delegates.is_empty() {
            return Ok(Decision::Delegate(
                ["alpha", "beta"]
                    .map(|name| AgentQuestion {
                        agent: name.into(),
                        conversation: name.into(),
                        question: format!("Evidence for {name}"),
                    })
                    .into(),
            ));
        } else if t.goal == "root" {
            t.delegates
                .iter()
                .map(|d| d.reply.clone().unwrap_or_else(|| d.state.clone()))
                .collect::<Vec<_>>()
                .join(",")
        } else if t.goal.starts_with("Evidence") {
            let Some(answer) = t.input_requests.iter().find_map(|r| r.reply.clone()) else {
                return Ok(Decision::RequestInput(t.goal.clone()));
            };
            answer
        } else {
            t.goal.clone()
        };
        Ok(Decision::Act(Action {
            tool: "evidence".into(),
            resource: "local".into(),
            input: answer,
        }))
    }
}
struct Echo;
impl Host for Echo {
    fn execute(&self, _: &str, a: &Action) -> Result<String> {
        Ok(a.input.clone())
    }
}
fn drain(k: &mut Kernel) -> Result<()> {
    for _ in 0..64 {
        if !k.tick(&Coordinator, &Echo)? {
            return Ok(());
        }
    }
    Err("did not reach idle".into())
}
fn contract(db: &Database) -> Result<()> {
    let mut k = Kernel::open_database(db)?;
    let owner = TaskContext {
        tenant: uuid::Uuid::new_v4().to_string(),
        subject: "owner".into(),
        agent: "main".into(),
        conversation: "main".into(),
    };
    let peer = |name: &str| TaskContext {
        agent: name.into(),
        conversation: name.into(),
        ..owner.clone()
    };
    let mut grants = vec![evidence()];
    for name in ["alpha", "beta"] {
        grants.push(
            AgentRoute {
                conversation: name.into(),
                agent: name.into(),
                label: None,
                grants: vec![evidence()],
            }
            .grant()?,
        );
    }
    assert_eq!(k.submitted_task_in_context(&owner, "submit")?, None);
    let root = k.submit_in_context(&owner, "submit", "root", &grants)?;
    assert_eq!(
        k.submitted_task_in_context(&owner, "submit")?.as_deref(),
        Some(root.as_str())
    );
    assert_eq!(k.submitted_task_in_context(&peer("alpha"), "submit")?, None);
    assert_eq!(
        k.submitted_task_in_context(
            &TaskContext {
                subject: "other".into(),
                ..owner.clone()
            },
            "submit"
        )?,
        None
    );
    drain(&mut k)?;
    let pending = k.snapshot_in_context(&owner, &root)?;
    assert_eq!(pending.state, "waiting");
    assert_eq!(pending.delegates.len(), 2);
    let a = &pending.delegates[0].task;
    let b = &pending.delegates[1].task;
    assert!(k.snapshot_in_context(&peer("beta"), a).is_err());
    let req_a = k
        .snapshot_in_context(&peer("alpha"), a)?
        .input_requests
        .remove(0)
        .id;
    let req_b = k
        .snapshot_in_context(&peer("beta"), b)?
        .input_requests
        .remove(0)
        .id;
    let reply = |id: &str, text: &str| Control::Reply {
        request: id.into(),
        text: text.into(),
    };
    assert!(
        k.control_in_context(&peer("beta"), b, "wrong", 1, reply(&req_a, "wrong"))
            .is_err()
    );
    let beta = k.control_in_context(&peer("beta"), b, "reply", 1, reply(&req_b, "second"))?;
    drop(k);
    let mut k = Kernel::open_database(db)?;
    assert_eq!(
        beta,
        k.control_in_context(&peer("beta"), b, "reply", 1, reply(&req_b, "second"))?
    );
    drain(&mut k)?;
    assert_eq!(k.snapshot_in_context(&owner, &root)?.state, "waiting");
    k.control_in_context(&peer("alpha"), a, "reply", 1, reply(&req_a, "first"))?;
    drain(&mut k)?;
    assert_eq!(
        k.snapshot_in_context(&owner, &root)?.artifact.as_deref(),
        Some("first,second")
    );
    let inbox = k.inbox_for_subject(&owner.tenant, "owner", None, 100)?;
    assert_eq!(
        inbox.iter().filter(|n| n.kind == "agent_received").count(),
        2
    );
    let n = inbox
        .iter()
        .find(|n| n.kind == "agent_replies_received")
        .unwrap();
    assert!(
        k.read_notification(&peer("alpha"), &root, n.sequence)
            .is_err()
    );
    k.read_notification(&owner, &root, n.sequence)?;
    k.read_notification(&owner, &root, n.sequence)?;
    assert!(
        k.inbox_for_subject(&owner.tenant, "other", None, 100)?
            .is_empty()
    );
    assert!(
        k.inbox_for_subject(&owner.tenant, "owner", None, 100)?
            .iter()
            .find(|n| n.task == root)
            .unwrap()
            .read
    );
    let unauthorized = k.submit_in_context(&owner, "deny", "root", &[evidence()])?;
    drain(&mut k)?;
    assert_eq!(k.snapshot(&unauthorized)?.state, "failed");
    assert!(k.snapshot(&unauthorized)?.delegates.is_empty());
    let partial = k.submit_in_context(&owner, "deny-second", "root", &grants[..2])?;
    drain(&mut k)?;
    assert_eq!(k.snapshot(&partial)?.state, "failed");
    assert!(k.snapshot(&partial)?.delegates.is_empty());
    assert_eq!(
        k.inbox_for_subject(&owner.tenant, "owner", None, 100)?
            .iter()
            .filter(|n| n.kind == "agent_received")
            .count(),
        2
    );

    // The other conversation can ask a new, explicitly authorized question back.
    // A single worker can deliver both directions without waiting on itself.
    let ask_back = AgentRoute {
        conversation: "main".into(),
        agent: "main".into(),
        label: None,
        grants: vec![evidence()],
    }
    .grant()?;
    let ask_peer = AgentRoute {
        conversation: "alpha".into(),
        agent: "alpha".into(),
        label: None,
        grants: vec![evidence(), ask_back],
    }
    .grant()?;
    let exchange =
        k.submit_in_context(&owner, "exchange", "consult peer", &[evidence(), ask_peer])?;
    drain(&mut k)?;
    let completed = k.snapshot_in_context(&owner, &exchange)?;
    assert_eq!(completed.artifact.as_deref(), Some("verified at source"));
    let recipient = k.snapshot_in_context(&peer("alpha"), &completed.delegates[0].task)?;
    let returned = k.snapshot_in_context(&owner, &recipient.delegates[0].task)?;
    assert_eq!(returned.requested_by.as_ref(), Some(&recipient.id));
    for (key, change) in [
        ("cancel", Control::Cancel),
        (
            "revise",
            Control::Revise {
                goal: "new plan".into(),
            },
        ),
    ] {
        let id = k.submit_in_context(&owner, key, "root", &grants)?;
        drain(&mut k)?;
        let children = k.snapshot(&id)?.delegates;
        k.control_in_context(&owner, &id, &format!("change-{key}"), 1, change)?;
        drain(&mut k)?;
        for child in children {
            assert_eq!(k.snapshot(&child.task)?.state, "cancelled");
        }
        if key == "revise" {
            assert_eq!(k.snapshot(&id)?.artifact.as_deref(), Some("new plan"));
        }
    }
    let first = k.submit_in_context(&owner, "low", "backlog", &[evidence()])?;
    let urgent = k.submit_in_context(&owner, "high", "urgent", &[evidence()])?;
    k.control_in_context(
        &owner,
        &urgent,
        "promote",
        1,
        Control::SetPriority { urgent: true },
    )?;
    k.tick(&Coordinator, &Echo)?;
    assert!(k.snapshot(&first)?.observations.is_empty());
    assert!(k.snapshot(&urgent)?.urgent);
    k.control_in_context(
        &owner,
        &urgent,
        "demote",
        1,
        Control::SetPriority { urgent: false },
    )?;
    assert!(!k.snapshot(&urgent)?.urgent);
    assert_eq!(k.snapshot(&urgent)?.observations.len(), 1);
    drain(&mut k)?;
    conversation_message::contract(&mut k, db, &owner)?;
    delegated_status::contract(k, db, &owner)?;
    Ok(())
}
#[cfg(feature = "sqlite")]
#[test]
fn sqlite_agent_inboxes_and_replanning() -> Result<()> {
    let dir = tempfile::tempdir()?;
    contract(&Database::sqlite(dir.path().join("agents.sqlite")))
}
#[cfg(feature = "postgres-store")]
#[test]
#[ignore = "requires a dedicated PostgreSQL test database"]
fn postgres_agent_inboxes_and_replanning() -> Result<()> {
    contract(&Database::postgres(&std::env::var(
        "LUNIMA_TEST_DATABASE_URL",
    )?)?)
}
