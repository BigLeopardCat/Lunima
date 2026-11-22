use clap::{Parser, Subcommand};
use lunima::{Result, executor::serve, local::ClientCommand, sample::SampleFault};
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
    let result = lunima::local::call(&cli.workspace, command)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
