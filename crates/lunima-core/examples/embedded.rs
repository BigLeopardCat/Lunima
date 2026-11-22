//! A website-owned support tool using the PostgreSQL runtime directly.
use lunima_core::{
    Action, Database, Decision, Grant, Host, Kernel, Model, Reconciliation, Result, Runtime,
    Snapshot, TaskContext,
};
use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

struct Triage;
impl Model for Triage {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        if let Some(observation) = task.observations.last() {
            return Ok(Decision::Complete(observation.output.clone()));
        }
        Ok(Decision::Act(Action {
            tool: "ticket.classify".into(),
            resource: "inbox".into(),
            input: task.goal.clone(),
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
fn main() -> Result<()> {
    let db = Database::postgres(&std::env::var("DATABASE_URL")?)?;
    let runtime = Runtime::start(&db, Arc::new(Triage), Arc::new(TicketTools), 2)?;
    let mut session = Kernel::session(&db)?;
    // The embedding website supplies this routing information after authentication.
    let scope = TaskContext {
        tenant: "example".into(),
        subject: "operator".into(),
        conversation: "ticket-42".into(),
        agent: "triage".into(),
    };
    let grants = [Grant {
        tool: "ticket.classify".into(),
        resource: "inbox".into(),
    }];
    let id = session.submit_in_context(&scope, "classify-v1", "Can I get a refund?", &grants)?;
    runtime.handle().wake();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let task = session.snapshot_in_context(&scope, &id)?;
        match task.state.as_str() {
            "completed" => {
                println!("{id}: {}", task.artifact.ok_or("missing classification")?);
                return Ok(());
            }
            "accepted" | "running" if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(25))
            }
            _ => return Err(format!("task {}: {:?}", task.state, task.problem).into()),
        }
    }
}
