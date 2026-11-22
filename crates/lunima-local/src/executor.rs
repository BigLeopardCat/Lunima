//! Single-owner local executor used by the CLI and the independent desktop worker.
use crate::{
    protocol::{Choice, ClientCommand, Endpoint, Request, Response},
    sample::{self, FixedModel, SampleFault, SampleHost},
};
use fs2::FileExt;
use lunima_core::{Control, Database, Kernel, Result, Runtime, Scheduler, Snapshot};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::Arc,
    time::Duration,
};

pub fn serve(root: &Path, append_only: bool, fault: Option<SampleFault>) -> Result<()> {
    serve_with_workers(root, append_only, fault, 2)
}
pub fn serve_with_workers(
    root: &Path,
    append_only: bool,
    fault: Option<SampleFault>,
    workers: usize,
) -> Result<()> {
    fs::create_dir_all(root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("executor.lock"))?;
    lock.try_lock_exclusive()
        .map_err(|_| "workspace already has an executor")?;
    let host = Arc::new(SampleHost::with_options(root, append_only, fault)?);
    let database = Database::sqlite(root.join("state.sqlite"));
    let runtime = Runtime::start(&database, Arc::new(FixedModel), host.clone(), workers)?;
    let scheduler = runtime.handle();
    let mut kernel = Kernel::session(&database)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = Endpoint {
        pid: std::process::id(),
        workers,
        supports_input: true,
        address: listener.local_addr()?.to_string(),
        token: uuid::Uuid::new_v4().to_string(),
    };
    // Clients use publication of endpoint.json as the readiness signal.
    let pending_endpoint = root.join("endpoint.json.tmp");
    fs::write(&pending_endpoint, serde_json::to_vec(&endpoint)?)?;
    fs::rename(pending_endpoint, root.join("endpoint.json"))?;
    println!(
        "Lunima ready: {}",
        sample::display_path(&root.canonicalize()?)
    );
    std::io::stdout().flush()?;
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                let result = handle(&mut stream, &endpoint.token, &mut kernel, &host, &scheduler);
                let response = match result {
                    Ok(value) => Response {
                        result: Some(value),
                        error: None,
                    },
                    Err(error) => Response {
                        result: None,
                        error: Some(error.to_string()),
                    },
                };
                // A disconnected client must not stop the executor after a durable receipt.
                let _ = serde_json::to_writer(&mut stream, &response);
                let _ = stream.write_all(b"\n");
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn local_snapshot(mut task: Snapshot) -> Snapshot {
    if task.state == "waiting" {
        if let Some((operation, evidence)) = task
            .pending_receipts
            .iter()
            .filter(|receipt| receipt.version == task.version)
            .find_map(|receipt| Some((&receipt.operation, receipt.evidence.as_ref()?)))
        {
            task.problem = Some(format!(
                "结果待核实。{evidence}\n可用命令 lunima recheck {} --operation {operation} 核对原操作。",
                task.id
            ));
        } else if task
            .delivery
            .as_ref()
            .is_some_and(|d| d.required && d.state == "declined")
        {
            task.problem = Some("已保留私稿。请修改交付要求，或取消这项委托。".into());
        }
    }
    task
}

fn handle(
    stream: &mut TcpStream,
    token: &str,
    kernel: &mut Kernel,
    host: &SampleHost,
    scheduler: &Scheduler,
) -> Result<serde_json::Value> {
    let mut line = String::new();
    BufReader::new(stream)
        .take(1_048_576)
        .read_line(&mut line)?;
    let request: Request = serde_json::from_str(&line)?;
    if request.token != token {
        return Err("invalid local session token".into());
    }
    let (target, change) = match request.command {
        ClientCommand::Submit {
            command_id,
            pause_before_write,
            goal,
        } => {
            scheduler.health()?;
            let task = kernel.submit_scoped(
                &command_id,
                goal.goal(),
                &sample::grants(),
                pause_before_write.then_some("draft.save"),
                goal.required_delivery().as_ref(),
            )?;
            scheduler.wake();
            return Ok(serde_json::json!({ "task": task }));
        }
        ClientCommand::Ping => return Ok(serde_json::json!(true)),
        ClientCommand::Reply {
            target,
            request,
            text,
        } => (target, Control::Reply { request, text }),
        ClientCommand::Explain(target) => {
            let text = sample::explain_offline(&kernel.snapshot(&target.task)?)?;
            (
                target,
                Control::RecordAnswer {
                    question: sample::OFFLINE_QUESTION.into(),
                    text,
                },
            )
        }
        ClientCommand::Refresh { after, task } => {
            let cursor = kernel.change_cursor()?;
            if after == Some(cursor) {
                return Ok(serde_json::json!({ "cursor": cursor }));
            }
            let tasks = kernel.list()?;
            let selected = task
                .filter(|id| tasks.iter().any(|t| &t.id == id))
                .map(|id| kernel.snapshot(&id).map(local_snapshot))
                .transpose()?;
            return Ok(
                serde_json::json!({ "cursor": cursor, "tasks": tasks, "selected": selected }),
            );
        }
        ClientCommand::List => return Ok(serde_json::to_value(kernel.list()?)?),
        ClientCommand::ReadDraft { task, shared } => {
            return Ok(host.read_artifact(&kernel.snapshot(&task)?, shared)?.into());
        }
        ClientCommand::Decide {
            target,
            request,
            choice,
        } => (
            target,
            Control::Decide {
                request,
                allow: matches!(choice, Choice::Approve),
            },
        ),
        ClientCommand::Show { task } => {
            return Ok(serde_json::to_value(local_snapshot(
                kernel.snapshot(&task)?,
            ))?);
        }
        ClientCommand::Recheck { task, operation } => {
            return Ok(serde_json::to_value(local_snapshot(
                scheduler.recheck(kernel, &task, &operation, host)?,
            ))?);
        }
        ClientCommand::Events { task, after } => {
            kernel.snapshot(&task)?;
            return Ok(serde_json::to_value(kernel.events(&task, after)?)?);
        }
        ClientCommand::Revise { target, goal } => {
            let required = goal.required_delivery();
            let previous = kernel.required_delivery(&target.task, target.version)?;
            let change = if required == previous {
                Control::Revise {
                    goal: goal.goal().into(),
                }
            } else {
                Control::ReviseDelivery {
                    goal: goal.goal().into(),
                    required,
                }
            };
            (target, change)
        }
        ClientCommand::Cancel(target) => (target, Control::Cancel),
        ClientCommand::Release(target) => (target, Control::Release),
    };
    let receipt = kernel.control(&target.task, &target.command_id, target.version, change)?;
    scheduler.wake();
    Ok(serde_json::to_value(receipt)?)
}
