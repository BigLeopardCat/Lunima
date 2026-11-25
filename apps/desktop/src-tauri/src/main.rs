#![cfg_attr(windows, windows_subsystem = "windows")]

mod browser_mcp;
mod integrations;
mod model_context;
mod notifications;
mod release_info;
mod source_folders;

use clap::Parser;
use lunima_local::{
    Result, chat,
    diagnostics::{self as diag, Domain, Event, Level, Record, Status},
    display_path, executor,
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
use uuid::Uuid;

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

fn ensure_executor(root: &Path, correlation: Uuid) -> Result<()> {
    let event = |level, status| {
        diag::record(
            root,
            Record::new(Domain::Executor, level, Event::ExecutorSpawn)
                .correlation(correlation)
                .status(status),
        );
    };
    if protocol::call(root, ClientCommand::Ping).is_ok() {
        event(Level::Debug, Status::Reused);
        return Ok(());
    }
    fs::create_dir_all(root)?;
    event(Level::Info, Status::Started);
    let mut worker = Command::new(std::env::current_exe()?);
    worker
        .arg("--executor")
        .arg("--workspace")
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        worker.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = worker
        .spawn()
        .inspect_err(|_| event(Level::Error, Status::Failed))?;
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if protocol::desktop_call(root, ClientCommand::Ping).is_ok() {
            event(Level::Info, Status::Ready);
            return Ok(());
        }
        if Instant::now() >= deadline {
            if child.try_wait()?.is_some() {
                event(Level::Error, Status::Stopped);
            } else {
                event(Level::Warn, Status::Timeout);
            }
            return Err("执行进程未就绪，请查看工作区诊断日志。".into());
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

#[tauri::command]
async fn connect(desktop: tauri::State<'_, Desktop>) -> std::result::Result<Value, String> {
    let root = desktop.root.clone();
    let startup = desktop.startup.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let correlation = Uuid::new_v4();
        let started = Instant::now();
        diag::record(&root, Record::new(Domain::Desktop, Level::Debug, Event::DesktopConnect)
            .correlation(correlation).status(Status::Started));
        let _guard = startup.lock().map_err(|e| e.to_string())?;
        let endpoint = ensure_executor(&root, correlation).and_then(|_| protocol::endpoint(&root));
        let (level, status) = if endpoint.is_ok() { (Level::Info, Status::Connected) } else { (Level::Error, Status::Unavailable) };
        diag::record(&root, Record::new(Domain::Desktop, level, Event::DesktopConnect)
            .correlation(correlation).status(status).elapsed(started.elapsed()));
        let endpoint = endpoint.map_err(|_| "无法连接本地执行器，请查看工作区诊断日志。".to_owned())?;
        Ok(json!({
            "workspace": display_path(&root),
            "executor_notice": (!endpoint.api_models_only).then_some(protocol::OLD_EXECUTOR),
            "supports_chat": endpoint.api_models_only && endpoint.supports_chat,
            "supports_collaboration": endpoint.api_models_only && endpoint.supports_collaboration,
            "supports_attachments": endpoint.api_models_only && endpoint.supports_attachments,
            "supports_steering": endpoint.api_models_only && endpoint.supports_steering,
            "supports_task_status": endpoint.api_models_only && endpoint.supports_task_status,
            "supports_scoped_memory": endpoint.api_models_only && endpoint.supports_scoped_memory,
            "supports_conversation_messages": endpoint.api_models_only && endpoint.supports_conversation_messages,
            "supports_workspace_actions": endpoint.api_models_only && endpoint.supports_workspace_actions,
            "supports_conversation_management": endpoint.api_models_only && endpoint.supports_conversation_management,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn diagnostics(
    desktop: tauri::State<'_, Desktop>,
    query: Option<Value>,
) -> std::result::Result<diag::Page, String> {
    let root = desktop.root.clone();
    let query = query
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| "诊断筛选条件无效。".to_owned())?
        .unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || diag::read(&root, query))
        .await
        .map_err(|_| "无法读取本地诊断日志。".to_owned())?
        .map_err(|_| "无法读取本地诊断日志，请检查筛选条件和工作区权限。".to_owned())
}

#[tauri::command]
async fn model_context(
    desktop: tauri::State<'_, Desktop>,
    conversation: Option<String>,
    window_tokens: Option<usize>,
) -> std::result::Result<model_context::Context, String> {
    let root = desktop.root.clone();
    tauri::async_runtime::spawn_blocking(move || {
        model_context::context(&root, conversation.as_deref(), window_tokens)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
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
        let staged = chat::stage_attachment(&root, &conversation, &name, &data);
        let (level, status) = if staged.is_ok() {
            (Level::Info, Status::Succeeded)
        } else {
            (Level::Warn, Status::Rejected)
        };
        diag::record(
            &root,
            Record::new(Domain::Files, level, Event::FileAccess)
                .action("attachment.stage")
                .status(status),
        );
        staged.map_err(|e| e.to_string())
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
        let trace = command.diagnostic();
        let correlation = Uuid::new_v4();
        let started = Instant::now();
        if let Some((Domain::Gmail, _, action)) = trace {
            diag::record(
                &root,
                Record::new(Domain::Gmail, Level::Debug, Event::GmailRequest)
                    .action(action)
                    .correlation(correlation)
                    .status(Status::Started),
            );
        }
        let result = integrations::run(&root, &activities, command);
        if let Some((domain, event, action)) = trace {
            let (level, status) = if result.is_ok() {
                (Level::Info, Status::Succeeded)
            } else {
                (Level::Warn, Status::Rejected)
            };
            diag::record(
                &root,
                Record::new(domain, level, event)
                    .action(action)
                    .correlation(correlation)
                    .status(status)
                    .elapsed(started.elapsed()),
            );
        }
        result.map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests;

fn run() -> Result<()> {
    let options = Options::parse();
    if options.executor {
        let root = options.workspace.as_deref().unwrap();
        notifications::start_worker(root.to_path_buf());
        let plugins: Vec<Arc<dyn lunima_local::plugins::WorkspacePlugin>> = vec![
            Arc::new(browser_mcp::BrowserMcp::new(root.to_path_buf())),
            Arc::new(source_folders::tools::FolderTools::new(root.to_path_buf())),
            Arc::new(integrations::models::web_tools::WebTools::new(
                root.to_path_buf(),
            )),
            #[cfg(feature = "qq-plugin")]
            Arc::new(integrations::qq::actions::QqOperations::new(
                root.to_path_buf(),
            )),
        ];
        return (|| {
            executor::serve_desktop_with(
                root,
                2,
                Arc::new(integrations::models::Provider::new(root.to_path_buf())?),
                plugins,
                |chats| integrations::qq::start(root, chats),
            )
        })()
        .inspect_err(|_| {
            diag::record(
                root,
                Record::new(Domain::Executor, Level::Error, Event::ExecutorStopped)
                    .status(Status::Failed),
            );
        });
    }
    tauri::Builder::default()
        .setup(move |app| {
            let root = match options.workspace {
                Some(path) => std::path::absolute(path)?,
                None => app.path().app_local_data_dir()?.join("workspace"),
            };
            let presence = notifications::WindowPresence::new(&root)?;
            diag::record(
                &root,
                Record::new(Domain::Desktop, Level::Info, Event::DesktopStarted)
                    .status(Status::Ready),
            );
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
            diagnostics,
            model_context,
            release_info::desktop_release_info,
            request,
            stage_chat_attachment,
            source_folders::open_source_folder,
            source_folders::close_source_folder,
            source_folders::list_source_folder,
            source_folders::read_source_file,
            source_folders::tools::folder_access,
            source_folders::tools::set_folder_access,
            source_folders::tools::set_folder_commands,
            browser_mcp::browser_access,
            browser_mcp::set_browser_access,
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
