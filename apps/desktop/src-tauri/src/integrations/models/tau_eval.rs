use super::*;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

/// Launch the first-party loopback broker. Only the broker reads the saved key.
/// The benchmark subprocess receives a disposable local credential.
#[test]
#[ignore = "uses the configured OpenCode Go subscription for the official airline benchmark"]
fn configured_desktop_tau2_airline() -> Result<()> {
    let (model, profile, output) = eval::configured()?;
    let url = Url::parse(&profile.base_url)?;
    if model != "deepseek-v4.1-flash"
        || url.origin().ascii_serialization() != "https://opencode.ai"
        || !matches!(
            url.path()
                .trim_end_matches('/')
                .trim_end_matches("/chat/completions"),
            "/zen/go"
                | "/zen/go/v1"
                | "/inference/go"
                | "/inference/go/v1"
                | "/inference/go/openai/v1"
        )
    {
        return Err("Select the OpenCode Go DeepSeek Flash profile for this evaluation.".into());
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()?;
    let python = root.join("target/tau2-bench/venv/Scripts/python.exe");
    let mut child = Command::new(python)
        .current_dir(&root)
        .args([
            "-I",
            "-S",
            "-X",
            "utf8",
            "-X",
            "faulthandler",
            "scripts/tau2-go.py",
        ])
        .arg(output)
        .stdin(Stdio::piped())
        .spawn()?;
    let mut pipe = child.stdin.take().ok_or("missing broker input")?;
    serde_json::to_writer(&mut pipe, &profile.key)?;
    pipe.flush()?;
    drop(pipe);
    let status = child.wait()?;
    if !status.success() {
        return Err(format!(
            "The benchmark broker ended with {status}; inspect its stderr and local run report."
        )
        .into());
    }
    Ok(())
}
