use lunima_core::{
    Action, ApprovalRule, Control, Database, Decision, Grant, Host, Kernel, Model, Result,
    Snapshot, SteeringMode, TaskContext, WaitReason,
};
use std::{
    sync::{Barrier, Mutex},
    thread,
};

struct Writer;
impl Model for Writer {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        Ok(match task.observations.last() {
            Some(receipt) => Decision::Complete(receipt.output.clone()),
            None => Decision::Act(Action {
                tool: "policy.write".into(),
                resource: "outbox".into(),
                input: task.goal.clone(),
            }),
        })
    }
}

struct Ledger(Mutex<Vec<(String, String)>>);
impl Host for Ledger {
    fn execute(&self, operation: &str, action: &Action) -> Result<String> {
        self.0
            .lock()
            .unwrap()
            .push((operation.to_owned(), action.input.clone()));
        Ok(action.input.clone())
    }
}

fn request(k: &mut Kernel, task: &str, input: &str) -> Result<String> {
    let snap = k.snapshot(task)?;
    let [
        WaitReason::ActionApproval {
            request,
            action,
            policy_revision,
        },
    ] = &*snap.waiting_on
    else {
        panic!("expected tool approval, got {:?}", snap.waiting_on);
    };
    assert_eq!(action.input, input);
    assert_eq!(*policy_revision, 1);
    Ok(request.clone())
}

pub(super) fn contract(db: &Database, ctx: &TaskContext) -> Result<()> {
    let write = Grant {
        tool: "policy.write".into(),
        resource: "outbox".into(),
    };
    let ledger = Ledger(Mutex::new(Vec::new()));
    let mut k = Kernel::open_database(db)?;
    k.set_approval_policy(
        ctx,
        &[ApprovalRule {
            tool: write.tool.clone(),
            resource: None,
        }],
        0,
    )?;
    let first = k.submit_in_context(
        ctx,
        "approval-before-restart",
        "original",
        std::slice::from_ref(&write),
    )?;
    k.tick(&Writer, &ledger)?;
    let approved = request(&mut k, &first, "original")?;
    assert!(
        k.control(
            &first,
            "unscoped-review",
            1,
            Control::ReviewAction {
                request: approved.clone(),
                allow: true,
            }
        )
        .is_err()
    );
    k.control_in_context(
        ctx,
        &first,
        "approve-first",
        1,
        Control::ReviewAction {
            request: approved.clone(),
            allow: true,
        },
    )?;
    assert!(ledger.0.lock().unwrap().is_empty());
    drop(k);

    struct NoProposal;
    impl Model for NoProposal {
        fn next(&self, _: &Snapshot) -> Result<Decision> {
            panic!("the approved action must be recovered without re-planning")
        }
    }
    let mut k = Kernel::open_database(db)?;
    k.tick(&NoProposal, &ledger)?;
    k.tick(&Writer, &ledger)?;
    assert_eq!(k.snapshot(&first)?.state, "completed");
    assert_eq!(*ledger.0.lock().unwrap(), [(approved, "original".into())]);

    let revised = k.submit_in_context(ctx, "approval-before-steer", "old", &[write])?;
    k.tick(&Writer, &ledger)?;
    let old = request(&mut k, &revised, "old")?;
    k.control_in_context(
        ctx,
        &revised,
        "approve-old",
        1,
        Control::ReviewAction {
            request: old.clone(),
            allow: true,
        },
    )?;
    k.control_in_context(
        ctx,
        &revised,
        "replace-approved",
        1,
        Control::Steer {
            mode: SteeringMode::Replace,
            text: "new".into(),
        },
    )?;
    k.tick(&Writer, &ledger)?;
    assert_ne!(request(&mut k, &revised, "new")?, old);
    assert!(
        k.control_in_context(
            ctx,
            &revised,
            "stale-approval",
            2,
            Control::ReviewAction {
                request: old,
                allow: true
            }
        )
        .is_err()
    );
    k.control_in_context(ctx, &revised, "cancel-new", 2, Control::Cancel)?;
    assert_eq!(ledger.0.lock().unwrap().len(), 1);
    let mut other = Kernel::session(db)?;
    let start = Barrier::new(2);
    let edit = |session: &mut Kernel, tool: &str| {
        start.wait();
        session.set_approval_policy(
            ctx,
            &[ApprovalRule {
                tool: tool.into(),
                resource: None,
            }],
            1,
        )
    };
    let attempts = thread::scope(|threads| {
        let first = threads.spawn(|| edit(&mut k, "first"));
        let second = edit(&mut other, "second");
        [first.join().unwrap(), second]
    });
    assert_eq!(attempts.iter().filter(|result| result.is_ok()).count(), 1);
    let conflict = attempts.into_iter().find_map(Result::err).unwrap();
    assert!(matches!(
        conflict.downcast_ref::<lunima_core::CommandError>(),
        Some(lunima_core::CommandError::Conflict(_))
    ));
    assert_eq!(k.approval_policy(ctx)?.revision, 2);
    Ok(())
}
