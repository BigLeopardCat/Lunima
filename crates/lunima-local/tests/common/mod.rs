use lunima_core::Result;
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub struct Server(Child);
impl Server {
    pub fn start(root: &Path) -> Result<Self> {
        Self::with_args(root, &[])
    }

    pub fn with_args(root: &Path, arguments: &[&str]) -> Result<Self> {
        let endpoint = root.join("endpoint.json");
        let previous = fs::read(&endpoint).ok();
        let mut server = Self(
            Command::new(env!("CARGO_BIN_EXE_lunima"))
                .arg("--workspace")
                .arg(root)
                .arg("demo-serve")
                .args(arguments)
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = server.0.try_wait()? {
                return Err(format!("executor exited during startup: {status}").into());
            }
            if let Ok(bytes) = fs::read(&endpoint)
                && previous.as_ref() != Some(&bytes)
            {
                return Ok(server);
            }
            if Instant::now() >= deadline {
                return Err("executor startup timed out".into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn run_client(root: &Path, arguments: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_lunima"))
        .arg("--workspace")
        .arg(root)
        .args(arguments)
        .output()
        .unwrap()
}

pub fn client(root: &Path, arguments: &[&str]) -> serde_json::Value {
    let output = run_client(root, arguments);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

pub fn wait_for_state(root: &Path, id: &str, state: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let task = client(root, &["show", id]);
        if task["state"] == state {
            return task;
        }
        assert!(
            !matches!(
                task["state"].as_str(),
                Some("completed" | "cancelled" | "failed")
            ),
            "unexpected terminal state: {task}"
        );
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {state}: {task}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}
