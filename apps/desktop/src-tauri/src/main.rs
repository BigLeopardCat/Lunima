#![cfg_attr(windows, windows_subsystem = "windows")]

mod integrations;
mod notifications;
mod source_folders;

use clap::Parser;
use lunima_local::{
    Result, chat, display_path, executor,
    protocol::{self, ClientCommand},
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
        if protocol::desktop_call(root, ClientCommand::Ping).is_ok() {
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
        let endpoint = protocol::endpoint(&root).map_err(|e| e.to_string())?;
        Ok(json!({
            "workspace": display_path(&root),
            "executor_notice": (!endpoint.api_models_only).then_some(protocol::OLD_EXECUTOR),
            "supports_chat": endpoint.api_models_only && endpoint.supports_chat,
            "supports_collaboration": endpoint.api_models_only && endpoint.supports_collaboration,
            "supports_attachments": endpoint.api_models_only && endpoint.supports_attachments,
            "supports_steering": endpoint.api_models_only && endpoint.supports_steering,
            "supports_conversation_management": endpoint.api_models_only && endpoint.supports_conversation_management,
        }))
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
        let result = protocol::desktop_call(&root, command).map_err(|e| e.to_string());
        if watching {
            notifications::show_pending(&app, &root);
        }
        result
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn stage_chat_attachment(
    desktop: tauri::State<'_, Desktop>,
    conversation: String,
    name: String,
    data: String,
) -> std::result::Result<chat::AttachmentRef, String> {
    let root = desktop.root.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let endpoint = protocol::endpoint(&root).map_err(|e| e.to_string())?;
        if !endpoint.api_models_only {
            return Err(protocol::OLD_EXECUTOR.into());
        }
        if !endpoint.supports_attachments {
            return Err("当前执行器未接入聊天附件，请更新并重新启动 Lunima。".into());
        }
        chat::stage_attachment(&root, &conversation, &name, &data).map_err(|e| e.to_string())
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
        let plugins: Vec<Arc<dyn lunima_local::plugins::WorkspacePlugin>> = vec![
            #[cfg(feature = "qq-plugin")]
            Arc::new(integrations::qq::actions::QqOperations::new(
                root.to_path_buf(),
            )),
        ];
        return executor::serve_desktop_with(
            root,
            2,
            Arc::new(integrations::models::Provider::new(root.to_path_buf())?),
            plugins,
            |chats| integrations::qq::start(root, chats),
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
                #[cfg(windows)]
                {
                    use windows_sys::Win32::Graphics::Dwm::{
                        DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DwmSetWindowAttribute,
                    };
                    let color: u32 = DWMWA_COLOR_NONE;
                    // Windows 11 draws an accent frame even on an undecorated window.
                    // Older systems use the shadow-free frame in the Tauri window configuration.
                    unsafe {
                        DwmSetWindowAttribute(
                            window.hwnd()?.0,
                            DWMWA_BORDER_COLOR as u32,
                            (&raw const color).cast(),
                            std::mem::size_of_val(&color) as u32,
                        );
                    }
                }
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
            app.manage(source_folders::SourceFolders::default());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            connect,
            request,
            stage_chat_attachment,
            source_folders::open_source_folder,
            source_folders::close_source_folder,
            source_folders::list_source_folder,
            source_folders::read_source_file,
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
