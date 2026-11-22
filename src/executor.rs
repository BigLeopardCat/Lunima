//! Single-owner local executor used by the CLI and the independent desktop worker.
use crate::{
    Control, Kernel, Result,
    local::{Choice, ClientCommand, Endpoint, Request, Response},
    sample::{self, FixedModel, SampleFault, SampleHost},
};
use fs2::FileExt;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    time::Duration,
};

pub fn serve(root: &Path, append_only: bool, fault: Option<SampleFault>) -> Result<()> {
    fs::create_dir_all(root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("executor.lock"))?;
    lock.try_lock_exclusive()
        .map_err(|_| "workspace already has an executor")?;
    let host = SampleHost::with_options(root, append_only, fault)?;
    let mut kernel = Kernel::open(&root.join("state.sqlite"))?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let endpoint = Endpoint {
        pid: std::process::id(),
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
                // Accepted sockets inherit the listener's nonblocking mode on Windows.
                // Read one complete protocol line under the per-client timeout.
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                let result = handle(&mut stream, &endpoint.token, &mut kernel, &host);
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
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        let runnable = kernel.tick(&FixedModel, &host)?;
        // With no work, accept sleeps until the next local client. Active tasks
        // keep the listener nonblocking so they advance after a window closes.
        listener.set_nonblocking(runnable)?;
        if runnable {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn handle(
    stream: &mut TcpStream,
    token: &str,
    kernel: &mut Kernel,
    host: &SampleHost,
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
            let task = kernel.submit_scoped(
                &command_id,
                goal.goal(),
                &sample::grants(),
                pause_before_write.then_some("draft.save"),
                goal.required_delivery().as_ref(),
            )?;
            return Ok(serde_json::json!({ "task": task }));
        }
        ClientCommand::Ping => return Ok(serde_json::json!(true)),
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
                .map(|id| kernel.snapshot(&id))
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
        ClientCommand::Show { task } => return Ok(serde_json::to_value(kernel.snapshot(&task)?)?),
        ClientCommand::Recheck { task, operation } => {
            return Ok(serde_json::to_value(
                kernel.recheck(&task, &operation, host)?,
            )?);
        }
        ClientCommand::Events { task, after } => {
            kernel.snapshot(&task)?;
            return Ok(serde_json::to_value(kernel.events(&task, after)?)?);
        }
        ClientCommand::Revise { target, goal } => {
            let required = goal.required_delivery();
            let previous = crate::delivery::requirement(&kernel.db, &target.task, target.version)?;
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
    Ok(serde_json::to_value(kernel.control(
        &target.task,
        &target.command_id,
        target.version,
        change,
    )?)?)
}
