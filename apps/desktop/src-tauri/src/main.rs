#![cfg_attr(windows, windows_subsystem = "windows")]

mod integrations;
mod notifications;

use clap::Parser;
use lunima_local::{
    Result, executor,
    protocol::{self, ClientCommand, Endpoint},
    sample,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::Manager;

#[derive(Parser)]
struct Options {
    #[arg(long)]
    workspace: Option<PathBuf>,
    #[arg(long, hide = true, requires = "workspace")]
    executor: bool,
}

struct Desktop {
    root: PathBuf,
    startup: Arc<Mutex<()>>,
    activities: Arc<integrations::Activities>,
}

fn ensure_executor(root: &Path) -> Result<()> {
    if protocol::call(root, ClientCommand::Ping).is_ok() {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("executor.log"))?;
    let mut worker = Command::new(std::env::current_exe()?);
    worker
        .arg("--executor")
        .arg("--workspace")
        .arg(root)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        worker.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = worker.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if protocol::call(root, ClientCommand::Ping).is_ok() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let status = child.try_wait()?;
            return Err(format!(
                "执行进程未就绪（{status:?}）。请查看 {}",
                root.join("executor.log").display()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

#[tauri::command]
async fn connect(desktop: tauri::State<'_, Desktop>) -> std::result::Result<Value, String> {
    let root = desktop.root.clone();
    let startup = desktop.startup.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = startup.lock().map_err(|e| e.to_string())?;
        ensure_executor(&root).map_err(|e| e.to_string())?;
        let bytes = fs::read(root.join("endpoint.json")).map_err(|e| e.to_string())?;
        let endpoint: Endpoint = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let mut templates=vec![
            json!({"goal":"Private","title":"比较两份方案","prompt":sample::PRIVATE_GOAL}),
            json!({"goal":"OfflinePrivate","title":"只看离线能力","prompt":sample::OFFLINE_PRIVATE_GOAL}),
            json!({"goal":"Share","title":"生成并分享","prompt":sample::SHARE_GOAL}),
        ];
        if endpoint.supports_input {
            templates.push(json!({"goal":"VerifyOffline","title":"核实乙的离线能力","prompt":sample::VERIFY_OFFLINE_GOAL}));
        }
        if endpoint.workers>0 {
            templates.push(json!({"goal":"SlowComparison","title":"慢速复核两份方案","prompt":sample::SLOW_GOAL}));
            templates.push(json!({"goal":"SlowOffline","title":"慢速复核离线能力","prompt":sample::SLOW_OFFLINE_GOAL}));
        }
        Ok(json!({"workspace":sample::display_path(&root),"templates":templates,"supports_chat":endpoint.supports_chat,"supports_collaboration":endpoint.supports_collaboration}))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn request(
    app: tauri::AppHandle,
    desktop: tauri::State<'_, Desktop>,
    command: ClientCommand,
) -> std::result::Result<Value, String> {
    let root = desktop.root.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let watching = matches!(command, ClientCommand::Watch { .. });
        let result = protocol::call(&root, command).map_err(|e| e.to_string());
        if watching {
            notifications::show_pending(&app, &root);
        }
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn integration(
    desktop: tauri::State<'_, Desktop>,
    command: integrations::Action,
) -> std::result::Result<Value, String> {
    let root = desktop.root.clone();
    let activities = desktop.activities.clone();
    tauri::async_runtime::spawn_blocking(move || {
        integrations::run(&root, &activities, command).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn run() -> Result<()> {
    let options = Options::parse();
    if options.executor {
        let root = options.workspace.as_deref().unwrap();
        notifications::start_worker(root.to_path_buf());
        return executor::serve_with_chat(
            root,
            false,
            None,
            2,
            Some(Arc::new(integrations::models::Provider::new(
                root.to_path_buf(),
            )?)),
        );
    }
    tauri::Builder::default()
        .setup(move |app| {
            let root = match options.workspace {
                Some(path) => std::path::absolute(path)?,
                None => app.path().app_local_data_dir()?.join("workspace"),
            };
            let presence = notifications::WindowPresence::new(&root)?;
            if let Some(window) = app.get_webview_window("main") {
                presence.focused(window.is_focused().unwrap_or(false));
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::Focused(focused) = event {
                        presence.focused(*focused);
                    }
                });
            }
            app.manage(Desktop {
                root,
                startup: Arc::default(),
                activities: Arc::default(),
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            connect,
            request,
            integration,
            notifications::notification_settings
        ])
        .run(tauri::generate_context!())?;
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
