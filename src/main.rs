use clap::{Args, Parser, Subcommand, ValueEnum};
use fs2::FileExt;
use lunima::{
    Control, Host, Kernel, Result,
    sample::{self, FixedModel, SampleFault, SampleHost},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Parser)]
#[command(about = "Lunima local prototype — fixed-model sample host")]
struct Cli {
    #[arg(long, default_value = ".lunima", global = true)]
    workspace: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Keep this process running; clients may disconnect freely.
    Serve {
        /// Use a non-idempotent sample draft service in a fresh workspace.
        #[arg(long)]
        sample_append_only: bool,
        /// Inject a sample-host fault for this executor process.
        #[arg(long, value_enum)]
        sample_fault: Option<SampleFault>,
    },
    #[command(flatten)]
    Client(ClientCommand),
}

#[derive(Args, Serialize, Deserialize)]
struct TaskControl {
    task: String,
    /// Goal version observed by this client.
    #[arg(long)]
    version: i64,
    /// Stable ID for this command, including retries.
    #[arg(long)]
    command_id: String,
}

#[derive(Clone, ValueEnum, Serialize, Deserialize)]
enum Comparison {
    Full,
    OfflineOnly,
}

#[derive(Subcommand, Serialize, Deserialize)]
enum ClientCommand {
    /// Submit the fixed comparison sample. Reuse the command ID for retries.
    Submit {
        #[arg(long)]
        command_id: String,
        /// Hold this task once the model proposes its first draft.
        #[arg(long)]
        #[serde(default)]
        pause_before_write: bool,
    },
    Show {
        task: String,
    },
    Events {
        task: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
    },
    /// Replace the goal of an active sample task.
    Revise {
        #[command(flatten)]
        target: TaskControl,
        #[arg(long, value_enum)]
        goal: Comparison,
    },
    /// Stop new actions for this task.
    Cancel(TaskControl),
    /// Release a held pre-write checkpoint.
    Release(TaskControl),
    /// Ask the host to verify an original operation by its ID.
    Recheck {
        task: String,
        #[arg(long)]
        operation: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    address: String,
    token: String,
}
#[derive(Serialize, Deserialize)]
struct Request {
    token: String,
    command: ClientCommand,
}
#[derive(Serialize, Deserialize)]
struct Response {
    result: Option<serde_json::Value>,
    error: Option<String>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let command = match cli.command {
        Command::Serve {
            sample_append_only,
            sample_fault,
        } => return serve(&cli.workspace, sample_append_only, sample_fault),
        Command::Client(command) => command,
    };
    let endpoint: Endpoint = serde_json::from_slice(
        &fs::read(cli.workspace.join("endpoint.json"))
            .map_err(|e| format!("cannot read endpoint; start `lunima serve` first: {e}"))?,
    )?;
    let mut stream = TcpStream::connect(&endpoint.address)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    serde_json::to_writer(
        &mut stream,
        &Request {
            token: endpoint.token,
            command,
        },
    )?;
    stream.write_all(b"\n")?;
    let mut line = String::new();
    BufReader::new(stream)
        .take(1_048_576)
        .read_line(&mut line)?;
    let response: Response = serde_json::from_str(&line)?;
    if let Some(error) = response.error {
        return Err(error.into());
    }
    println!("{}", serde_json::to_string_pretty(&response.result)?);
    Ok(())
}

fn serve(root: &Path, append_only: bool, fault: Option<SampleFault>) -> Result<()> {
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
        kernel.tick(&FixedModel, &host)?;
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn handle(
    stream: &mut TcpStream,
    token: &str,
    kernel: &mut Kernel,
    host: &impl Host,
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
        } => {
            let task = kernel.submit_with_checkpoint(
                &command_id,
                sample::GOAL,
                &sample::grants(),
                pause_before_write.then_some("draft.save"),
            )?;
            return Ok(serde_json::json!({ "task": task }));
        }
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
            let goal = match goal {
                Comparison::Full => sample::GOAL,
                Comparison::OfflineOnly => sample::OFFLINE_GOAL,
            };
            (target, Control::Revise { goal: goal.into() })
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
