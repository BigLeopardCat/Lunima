use clap::{Parser, Subcommand};
use fs2::FileExt;
use lunima::{
    Kernel, Result,
    sample::{self, FixedModel, SampleHost},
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
    Serve,
    /// Submit the fixed comparison sample. Reuse the command ID for retries.
    Submit {
        #[arg(long)]
        command_id: String,
    },
    Show {
        task: String,
    },
    Events {
        task: String,
        #[arg(long, default_value_t = 0)]
        after: i64,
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
    command: WireCommand,
}
#[derive(Serialize, Deserialize)]
enum WireCommand {
    Submit { command_id: String },
    Show { task: String },
    Events { task: String, after: i64 },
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
        Command::Serve => return serve(&cli.workspace),
        Command::Submit { command_id } => WireCommand::Submit { command_id },
        Command::Show { task } => WireCommand::Show { task },
        Command::Events { task, after } => WireCommand::Events { task, after },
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

fn serve(root: &Path) -> Result<()> {
    fs::create_dir_all(root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("executor.lock"))?;
    lock.try_lock_exclusive()
        .map_err(|_| "workspace already has an executor")?;
    let host = SampleHost::initialize(root)?;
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
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                let result = handle(&mut stream, &endpoint.token, &mut kernel);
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

fn handle(stream: &mut TcpStream, token: &str, kernel: &mut Kernel) -> Result<serde_json::Value> {
    let mut line = String::new();
    BufReader::new(stream)
        .take(1_048_576)
        .read_line(&mut line)?;
    let request: Request = serde_json::from_str(&line)?;
    if request.token != token {
        return Err("invalid local session token".into());
    }
    match request.command {
        WireCommand::Submit { command_id } => Ok(
            serde_json::json!({"task": kernel.submit(&command_id, sample::GOAL, &sample::grants())?}),
        ),
        WireCommand::Show { task } => Ok(serde_json::to_value(kernel.snapshot(&task)?)?),
        WireCommand::Events { task, after } => {
            kernel.snapshot(&task)?;
            Ok(serde_json::to_value(kernel.events(&task, after)?)?)
        }
    }
}
