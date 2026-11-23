use clap::{Parser, Subcommand};
use lunima_local::{
    Result,
    executor::serve_with_workers,
    protocol::{self, ClientCommand},
    sample::SampleFault,
};
use std::path::PathBuf;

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
        #[arg(long, default_value_t = 2)]
        workers: usize,
        /// Use a non-idempotent sample draft service in a fresh workspace.
        #[arg(long)]
        sample_append_only: bool,
        /// Inject a sample-host fault for this executor process.
        #[arg(long, value_enum)]
        sample_fault: Option<SampleFault>,
    },
    #[command(flatten)]
    Client(Box<ClientCommand>),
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
            workers,
            sample_append_only,
            sample_fault,
        } => return serve_with_workers(&cli.workspace, sample_append_only, sample_fault, workers),
        Command::Client(command) => *command,
    };
    let result = protocol::call(&cli.workspace, command)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
