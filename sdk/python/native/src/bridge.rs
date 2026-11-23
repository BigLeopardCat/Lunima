use lunima_core::{
    Action, CompletionPolicy, Decision, Host, Model, Reconciliation, Result, Snapshot, ToolCall,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
};

pub const FRAME_LIMIT: usize = 8 * 1024 * 1024;

pub fn send(value: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    if bytes.len() > FRAME_LIMIT {
        return Err("SDK message exceeds 8 MiB".into());
    }
    bytes.push(b'\n');
    let mut output = io::stdout().lock();
    output.write_all(&bytes)?;
    output.flush()?;
    Ok(())
}

pub fn respond(id: u64, result: Result<Value>) -> Result<()> {
    let value = match result {
        Ok(value) => json!({"id":id,"value":value}),
        Err(error) => {
            let code = match error.downcast_ref::<lunima_core::CommandError>() {
                Some(lunima_core::CommandError::NotFound) => "not_found",
                Some(lunima_core::CommandError::Conflict(_)) => "conflict",
                None => "runtime",
            };
            json!({"id":id,"error":error.to_string(),"code":code})
        }
    };
    if let Err(error) = send(&value) {
        send(&json!({"id":id,"error":error.to_string(),"code":"transport"}))?;
    }
    Ok(())
}

type Reply = Result<Value>;

pub struct Bridge {
    next: AtomicU64,
    pending: Mutex<HashMap<u64, SyncSender<Reply>>>,
    resources: HashMap<String, HashSet<String>>,
    overlap: HashSet<String>,
    reconciled: HashSet<String>,
}

impl Bridge {
    pub fn new(
        resources: HashMap<String, HashSet<String>>,
        overlap: HashSet<String>,
        reconciled: HashSet<String>,
    ) -> Self {
        Self {
            next: AtomicU64::new(1),
            pending: Mutex::default(),
            resources,
            overlap,
            reconciled,
        }
    }

    pub fn reply(&self, id: u64, response: Reply) {
        if let Some(sender) = self.pending.lock().unwrap().remove(&id) {
            let _ = sender.send(response);
        }
    }

    fn callback<T: DeserializeOwned>(&self, method: &str, args: Value) -> Result<T> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = mpsc::sync_channel(1);
        self.pending.lock().unwrap().insert(id, sender);
        if let Err(error) = send(&json!({"callback":id,"method":method,"args":args})) {
            self.pending.lock().unwrap().remove(&id);
            return Err(error);
        }
        let result = receiver.recv()??;
        Ok(serde_json::from_value(result)?)
    }
}

impl Model for Bridge {
    fn next(&self, snapshot: &Snapshot) -> Result<Decision> {
        self.callback("model", serde_json::to_value(snapshot)?)
    }
}

impl CompletionPolicy for Bridge {
    fn validate(&self, task: &Snapshot, candidate: &str) -> Result<()> {
        self.callback("completion", json!({"task": task, "candidate": candidate}))
    }
}

fn tool_args(call: &ToolCall<'_>, action: &Action) -> Value {
    json!({"operation":call.operation,"task":call.task,"version":call.version,
        "context":call.context,"tool":action.tool,"resource":action.resource,"input":action.input})
}

impl Host for Bridge {
    fn supports(&self, action: &Action) -> bool {
        self.resources
            .get(&action.tool)
            .is_none_or(|names| names.contains(&action.resource))
    }

    fn can_overlap_revision(&self, action: &Action) -> bool {
        self.overlap.contains(&action.tool)
    }

    fn execute(&self, _: &str, _: &Action) -> Result<String> {
        Err("Python tools require a scoped task".into())
    }

    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        self.callback("execute", tool_args(call, action))
    }

    fn reconcile_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<Reconciliation> {
        if self.reconciled.contains(&action.tool) {
            return self.callback("reconcile", tool_args(call, action));
        }
        Ok(Reconciliation::Unknown(
            "the host has not registered a receipt lookup for this tool".into(),
        ))
    }
}
