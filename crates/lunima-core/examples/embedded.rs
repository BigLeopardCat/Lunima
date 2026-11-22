//! A website-owned support tool using the PostgreSQL runtime directly.
use lunima_core::{
    Action, Control, Database, Decision, Grant, Host, Kernel, Model, Reconciliation, Result,
    Runtime, Snapshot, TaskContext,
};
use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

const INCOMPLETE_TICKET: &str = "I need help with a payment.";
struct Triage;
impl Model for Triage {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if let Some(observation) = task.observations.last() {
            return Ok(Decision::Complete(observation.output.clone()));
        }
        let input = if task.goal == INCOMPLETE_TICKET {
            let Some(reply) = task.input_requests.last().and_then(|r| r.reply.as_ref()) else {
                return Ok(Decision::RequestInput(
                    "What happened with the payment?".into(),
                ));
            };
            format!("{}\n{reply}", task.goal)
        } else {
            task.goal.clone()
        };
        Ok(Decision::Act(Action {
            tool: "ticket.classify".into(),
            resource: "inbox".into(),
            input,
        }))
    }
}
struct TicketTools;
impl Host for TicketTools {
    fn execute(&self, _operation: &str, a: &Action) -> Result<String> {
        if a.tool != "ticket.classify" || a.resource != "inbox" {
            return Err("unknown tool or resource".into());
        }
        Ok(if a.input.to_lowercase().contains("refund") {
            "billing"
        } else {
            "support"
        }
        .into())
    }
    fn reconcile(&self, _: &str, _: &Action) -> Result<Reconciliation> {
        // Classification only reads the original input, so replay is safe.
        Ok(Reconciliation::SafeToRetry)
    }
}
fn wait_for(session: &mut Kernel, scope: &TaskContext, id: &str, state: &str) -> Result<Snapshot> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let task = session.snapshot_in_context(scope, id)?;
        if task.state == state {
            return Ok(task);
        }
        if !matches!(task.state.as_str(), "accepted" | "running") || Instant::now() >= deadline {
            return Err(format!("expected {state}, got {}: {:?}", task.state, task.problem).into());
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn main() -> Result<()> {
    let db = Database::postgres(&std::env::var("DATABASE_URL")?)?;
    let runtime = Runtime::start(&db, Arc::new(Triage), Arc::new(TicketTools), 1)?;
    let mut session = Kernel::session(&db)?;
    // The embedding website supplies this routing information after authentication.
    let scope = TaskContext {
        tenant: "example".into(),
        subject: "operator".into(),
        conversation: uuid::Uuid::new_v4().to_string(),
        agent: "triage".into(),
    };
    let grants = [Grant {
        tool: "ticket.classify".into(),
        resource: "inbox".into(),
    }];
    let id = session.submit_in_context(&scope, "send", INCOMPLETE_TICKET, &grants)?;
    runtime.handle().wake();
    let waiting = wait_for(&mut session, &scope, &id, "waiting")?;
    let request = waiting.input_requests.first().ok_or("missing question")?;
    println!("{id}: {}", request.question);

    let other = TaskContext {
        conversation: uuid::Uuid::new_v4().to_string(),
        ..scope.clone()
    };
    let other_id =
        session.submit_in_context(&other, "send", "Where can I update my address?", &grants)?;
    runtime.handle().wake();
    let finished = wait_for(&mut session, &other, &other_id, "completed")?;
    assert_eq!(finished.artifact.as_deref(), Some("support"));
    println!("{other_id}: support");

    // The website routes a human reply using its authenticated conversation and the question ID.
    session.control_in_context(
        &scope,
        &id,
        "reply",
        waiting.version,
        Control::Reply {
            request: request.id.clone(),
            text: "I was charged twice and would like a refund.".into(),
        },
    )?;
    runtime.handle().wake();
    let finished = wait_for(&mut session, &scope, &id, "completed")?;
    assert_eq!(finished.artifact.as_deref(), Some("billing"));
    println!("{id}: billing");
    Ok(())
}
