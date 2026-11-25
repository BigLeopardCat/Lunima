//! Single-owner local executor used by the CLI and the independent desktop worker.
use crate::{
    chat::{self, Backend, ChatProvider, LocalTools, Selection},
    chat_attachments,
    diagnostics::{self as diag, Domain, Event, Level, Record, Status},
    plugins::{WorkspacePlugin, WorkspacePlugins},
    protocol::{Choice, ClientCommand, Endpoint, Request, Response},
    sample::{self, SampleFault, SampleHost},
    team,
};
use fs2::FileExt;
use lunima_core::{
    AgentRoute, ContextEntry, Control, Database, FollowUp, Grant, Kernel, Result, Runtime,
    Scheduler, Snapshot, TaskContext,
};
use serde::Serialize;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

mod conversations;
mod external_chat;
use conversations::Conversations;
pub use external_chat::{ExternalChats, ExternalConversation};

pub fn serve_demo(
    root: &Path,
    append_only: bool,
    fault: Option<SampleFault>,
    workers: usize,
) -> Result<()> {
    serve(
        root,
        workers,
        WorkspacePlugins::default(),
        || {
            Ok(Backend::Demo(SampleHost::with_options(
                root,
                append_only,
                fault,
            )?))
        },
        |_, _| Ok(()),
    )
}

pub fn serve_desktop(root: &Path, workers: usize, provider: Arc<dyn ChatProvider>) -> Result<()> {
    serve_desktop_with(root, workers, provider, Vec::new(), |_| Ok(()))
}

/// Register workspace plugins independently of the model provider. The startup
/// callback runs after the executor lock is acquired and must spawn long-lived work.
pub fn serve_desktop_with(
    root: &Path,
    workers: usize,
    provider: Arc<dyn ChatProvider>,
    plugins: Vec<Arc<dyn WorkspacePlugin>>,
    start: impl FnOnce(ExternalChats) -> Result<()>,
) -> Result<()> {
    let extension_provider = provider.clone();
    serve(
        root,
        workers,
        WorkspacePlugins::new(plugins)?,
        || Ok(Backend::Api(provider)),
        |database, scheduler| {
            start(ExternalChats::new(
                database,
                scheduler,
                extension_provider,
                root.to_path_buf(),
            ))
        },
    )
}

fn serve(
    root: &Path,
    workers: usize,
    plugins: WorkspacePlugins,
    make_backend: impl FnOnce() -> Result<Backend>,
    start: impl FnOnce(Database, Scheduler) -> Result<()>,
) -> Result<()> {
    fs::create_dir_all(root)?;
    diag::record(
        root,
        Record::new(Domain::Executor, Level::Info, Event::ExecutorStarted)
            .status(Status::Started)
            .count(workers),
    );
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("executor.lock"))?;
    lock.try_lock_exclusive()
        .map_err(|_| "workspace already has an executor")?;
    let database = Database::sqlite(root.join("state.sqlite"));
    let host = Arc::new(LocalTools {
        backend: make_backend()?,
        plugins,
        database: database.clone(),
        root: root.to_path_buf(),
        receipts: root.join(chat::MODEL_RECEIPTS),
        scheduler: Default::default(),
        room_changes: Default::default(),
    });
    let api_only = host.provider().is_some();
    if api_only {
        crate::legacy::retire_scheduled_samples(root, &database)?;
    }
    let runtime = Runtime::start(&database, host.clone(), host.clone(), workers)?;
    let scheduler = runtime.handle();
    host.scheduler
        .set(scheduler.clone())
        .map_err(|_| "executor was already attached")?;
    let mut kernel = Kernel::session(&database)?;
    let mut conversations = Conversations::start(root)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = Endpoint {
        supports_task_status: api_only,
        supports_conversation_management: api_only,
        api_models_only: api_only,
        supports_memory: true,
        supports_scoped_memory: true,
        supports_workspace_actions: true,
        supports_conversation_messages: true,
        supports_steering: true,
        pid: std::process::id(),
        workers,
        supports_input: true,
        supports_chat: api_only,
        supports_collaboration: api_only,
        supports_attachments: host.supports_attachments(),
        address: listener.local_addr()?.to_string(),
        token: uuid::Uuid::new_v4().to_string(),
    };
    start(database.clone(), scheduler.clone())?;
    // Clients use publication of endpoint.json as the readiness signal.
    let pending_endpoint = root.join("endpoint.json.tmp");
    fs::write(&pending_endpoint, serde_json::to_vec(&endpoint)?)?;
    fs::rename(pending_endpoint, root.join("endpoint.json"))?;
    diag::record(
        root,
        Record::new(Domain::Executor, Level::Info, Event::ExecutorReady)
            .status(Status::Ready)
            .count(workers),
    );
    println!(
        "Lunima ready: {}",
        sample::display_path(&root.canonicalize()?)
    );
    std::io::stdout().flush()?;
    let (watch_tx, watch_rx) = mpsc::sync_channel::<(TcpStream, Option<i64>)>(8);
    let watch_rx = Arc::new(Mutex::new(watch_rx));
    for _ in 0..4 {
        let (rx, scheduler, conversations) = (
            watch_rx.clone(),
            scheduler.clone(),
            Conversations::connect(root)?,
        );
        std::thread::spawn(move || {
            loop {
                let message = rx.lock().unwrap().recv();
                let Ok((mut socket, after)) = message else {
                    break;
                };
                let cursor = conversations.watch(&scheduler, after);
                respond(&mut socket, cursor.map(|c| serde_json::json!(c)));
            }
        });
    }
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream.set_read_timeout(Some(Duration::from_secs(2)))?;
                stream.set_write_timeout(Some(Duration::from_secs(2)))?;
                match read_command(&mut stream, &endpoint.token) {
                    Ok(ClientCommand::Watch { after }) => {
                        if let Err(mpsc::TrySendError::Full((mut socket, _))) =
                            watch_tx.try_send((stream, after))
                        {
                            respond(
                                &mut socket,
                                Err("all desktop event connections are busy".into()),
                            );
                        }
                    }
                    result => respond(
                        &mut stream,
                        result.and_then(|cmd| {
                            traced_command(cmd, &mut kernel, &host, &scheduler, &mut conversations)
                        }),
                    ),
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn apply_memory(
    kernel: &mut Kernel,
    conversations: &Conversations,
    target: crate::protocol::MemoryTarget,
    value: Option<String>,
) -> Result<serde_json::Value> {
    let ctx = owned_chat(kernel, &target.task)?;
    conversations.require_editable_room(&ctx.conversation)?;
    let change = lunima_core::MemoryChange {
        source_task: target.task,
        topic: target.topic,
        key: target.key,
        expected_revision: target.revision,
        value,
    };
    let revision = kernel.change_memory_scoped(&ctx, target.scope, &target.command_id, &change)?;
    Ok(serde_json::json!({"revision":revision}))
}

fn local_snapshot(mut task: Snapshot) -> Snapshot {
    if task.state == "waiting" {
        if let Some((operation, evidence)) = task
            .pending_receipts
            .iter()
            .filter(|receipt| receipt.version == task.version)
            .find_map(|receipt| Some((&receipt.operation, receipt.evidence.as_ref()?)))
        {
            task.problem = Some(format!(
                "结果待核实。{evidence}\n可用命令 lunima recheck {} --operation {operation} 核对原操作。",
                task.id
            ));
        } else if task
            .delivery
            .as_ref()
            .is_some_and(|d| d.required && d.state == "declined")
        {
            task.problem = Some("已保留私稿。请修改交付要求，或取消这项委托。".into());
        }
    }
    task
}

fn respond(stream: &mut TcpStream, result: Result<serde_json::Value>) {
    let response = match result {
        Ok(value) => Response {
            result: Some(value),
            error: None,
        },
        Err(e) => Response {
            result: None,
            error: Some(e.to_string()),
        },
    };
    let _ = serde_json::to_writer(&mut *stream, &response);
    let _ = stream.write_all(b"\n");
}

#[derive(Serialize)]
struct ChatTurn {
    #[serde(flatten)]
    turn: ContextEntry,
    #[serde(flatten)]
    activity: crate::chat_history::TurnActivity,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_failure: Option<chat::ModelFailure>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<chat::AttachmentRef>,
    #[serde(flatten)]
    clarifications: crate::chat_history::TranscriptPage,
    #[serde(flatten)]
    status: conversations::StatusPage,
}

fn read_command(stream: &mut TcpStream, token: &str) -> Result<ClientCommand> {
    let mut line = String::new();
    BufReader::new(stream)
        .take(1_048_576)
        .read_line(&mut line)?;
    let request: Request =
        serde_json::from_str(&line).map_err(|_| "invalid local executor command")?;
    if request.token != token {
        return Err("invalid local session token".into());
    }
    Ok(request.command)
}

fn traced_command(
    command: ClientCommand,
    kernel: &mut Kernel,
    host: &LocalTools,
    scheduler: &Scheduler,
    conversations: &mut Conversations,
) -> Result<serde_json::Value> {
    let trace = match &command {
        ClientCommand::Chat { .. } => Some(("chat.submit", None, Status::Succeeded)),
        ClientCommand::Submit { .. } => Some(("task.submit", None, Status::Succeeded)),
        ClientCommand::Steer { target, .. } => {
            Some(("task.steer", Some(&target.task), Status::Succeeded))
        }
        ClientCommand::ChangePlan { target, .. } => {
            Some(("task.change_plan", Some(&target.task), Status::Succeeded))
        }
        ClientCommand::Prioritize { target, .. } => {
            Some(("task.prioritize", Some(&target.task), Status::Succeeded))
        }
        ClientCommand::Reply { target, .. } => {
            Some(("task.reply", Some(&target.task), Status::Succeeded))
        }
        ClientCommand::Cancel(target) => {
            Some(("task.cancel", Some(&target.task), Status::Cancelled))
        }
        ClientCommand::ReviewAction { target, choice, .. } => Some((
            "plugin.review",
            Some(&target.task),
            if matches!(choice, Choice::Approve) {
                Status::Approved
            } else {
                Status::Rejected
            },
        )),
        ClientCommand::ManageConversation { task, .. } => {
            Some(("conversation.manage", Some(task), Status::Succeeded))
        }
        ClientCommand::Recheck { task, .. } => {
            Some(("task.recheck", Some(task), Status::Succeeded))
        }
        ClientCommand::ScheduleFollowUp { .. } => {
            Some(("followup.schedule", None, Status::Succeeded))
        }
        ClientCommand::CancelFollowUp { .. } => Some(("followup.cancel", None, Status::Cancelled)),
        ClientCommand::Remember { target, .. } => {
            Some(("memory.remember", Some(&target.task), Status::Succeeded))
        }
        ClientCommand::Forget { target } => {
            Some(("memory.forget", Some(&target.task), Status::Succeeded))
        }
        _ => None,
    };
    let trace = trace.map(|(action, target, status)| (action, target.cloned(), status));
    let started = Instant::now();
    let result = handle(command, kernel, host, scheduler, conversations);
    if let Some((action, target, success)) = trace {
        let (level, status) = match &result {
            Ok(_) => (Level::Info, success),
            Err(error) => (
                Level::Warn,
                match error.downcast_ref::<lunima_core::CommandError>() {
                    Some(lunima_core::CommandError::NotFound) => Status::NotFound,
                    Some(lunima_core::CommandError::Conflict(_)) => Status::Conflict,
                    None => Status::Rejected,
                },
            ),
        };
        let event = if target.is_some() {
            Event::TaskControl
        } else {
            Event::TaskCommand
        };
        let mut entry = Record::new(Domain::Task, level, event)
            .action(action)
            .status(status)
            .elapsed(started.elapsed());
        if let Ok(data) = &result
            && let Some(task) = target.as_deref().or_else(|| data.get("task")?.as_str())
        {
            entry = entry.task(task);
        }
        diag::record(&host.root, entry);
    }
    result
}

fn handle(
    command: ClientCommand,
    kernel: &mut Kernel,
    host: &LocalTools,
    scheduler: &Scheduler,
    conversations: &mut Conversations,
) -> Result<serde_json::Value> {
    if host.provider().is_some() {
        match &command {
            ClientCommand::Submit { .. }
            | ClientCommand::Collaborate { .. }
            | ClientCommand::Explain(_)
            | ClientCommand::Revise { .. }
            | ClientCommand::Release(_)
            | ClientCommand::Decide { .. } => return Err(chat::LEGACY_TASK.into()),
            ClientCommand::Steer { target, .. }
            | ClientCommand::ChangePlan { target, .. }
            | ClientCommand::Prioritize { target, .. }
            | ClientCommand::Reply { target, .. } => require_api_task(kernel, &target.task)?,
            ClientCommand::Recheck { task, .. } => require_api_task(kernel, task)?,
            ClientCommand::Remember { target, .. } | ClientCommand::Forget { target } => {
                require_api_task(kernel, &target.task)?
            }
            _ => {}
        }
    }
    let (target, change) = match command {
        ClientCommand::Watch { .. } => unreachable!("handled by the event listeners"),
        ClientCommand::TaskStatus {
            task,
            conversation,
            command_id,
            text,
        } => {
            if host.provider().is_none() {
                return Err(chat::LEGACY_TASK.into());
            }
            let exchange =
                conversations.report_status(kernel, &task, &conversation, &command_id, &text)?;
            scheduler.changed();
            return Ok(serde_json::to_value(exchange)?);
        }
        ClientCommand::ManageConversation { task, action } => {
            if host.provider().is_none() {
                return Err("请在桌面工作区管理对话。".into());
            }
            let _rooms = host.room_changes.lock().map_err(|_| "会话状态锁不可用。")?;
            return conversations.manage(&host.root, scheduler, &task, action);
        }
        ClientCommand::Inbox { before } => {
            return Ok(serde_json::to_value(kernel.inbox_for_subject(
                chat::TENANT,
                chat::SUBJECT,
                before,
                100,
            )?)?);
        }
        ClientCommand::ReviewAction {
            target,
            request,
            choice,
        } => {
            let ctx = owned_chat(kernel, &target.task)?;
            let receipt = kernel.control_in_context(
                &ctx,
                &target.task,
                &target.command_id,
                target.version,
                Control::ReviewAction {
                    request,
                    allow: matches!(choice, Choice::Approve),
                },
            )?;
            scheduler.wake();
            return Ok(serde_json::to_value(receipt)?);
        }
        ClientCommand::MarkRead { task, sequence } => {
            let ctx = owned_chat(kernel, &task)?;
            kernel.read_notification(&ctx, &task, sequence)?;
            scheduler.wake();
            return Ok(true.into());
        }
        ClientCommand::FollowUps => {
            return Ok(serde_json::to_value(
                kernel.pending_follow_ups_for_subject(chat::TENANT, chat::SUBJECT, 100)?,
            )?);
        }
        ClientCommand::ScheduleFollowUp {
            id,
            due_at_ms,
            profile,
            model,
            text,
        } => {
            if text.trim().is_empty() || text.len() > 16_000 {
                return Err("跟进内容应在 1 到 16000 字节之间。".into());
            }
            let provider = host.provider().ok_or("请先在桌面设置中配置模型 API。")?;
            let (Some(profile), Some(model)) = (profile, model) else {
                return Err("请先在设置中配置模型 API，并为跟进选择模型。".into());
            };
            let ctx = chat::context(&id)?;
            let selection = Selection { profile, model };

            let grant = selection.grant()?;
            match kernel.follow_up_status(&ctx, "desktop", &id) {
                Ok(_) => {} // Existing commands still replay after a profile edit.
                Err(e)
                    if matches!(
                        e.downcast_ref::<lunima_core::CommandError>(),
                        Some(lunima_core::CommandError::NotFound)
                    ) =>
                {
                    provider.validate_selection(&selection)?;
                }
                Err(e) => return Err(e),
            }
            let state = kernel.schedule_follow_up(
                &ctx,
                &FollowUp {
                    source: "desktop".into(),
                    event_id: id,
                    due_at_ms,
                    goal: text,
                    grants: vec![grant],
                },
            )?;
            scheduler.wake_follow_ups();
            return Ok(serde_json::to_value(state)?);
        }
        ClientCommand::CancelFollowUp {
            conversation,
            source,
            event_id,
        } => {
            let state =
                kernel.cancel_follow_up(&chat::context(&conversation)?, &source, &event_id)?;
            scheduler.wake_follow_ups();
            return Ok(serde_json::to_value(state)?);
        }
        ClientCommand::Collaborate { .. } => return Err(chat::LEGACY_TASK.into()),
        ClientCommand::Prioritize { target, urgent } => (target, Control::SetPriority { urgent }),
        ClientCommand::Steer { target, mode, text } => {
            let ctx = owned_chat(kernel, &target.task)?;
            let receipt = kernel.control_in_context(
                &ctx,
                &target.task,
                &target.command_id,
                target.version,
                Control::Steer { mode, text },
            )?;
            scheduler.wake();
            return Ok(serde_json::to_value(receipt)?);
        }
        ClientCommand::ChangePlan { target, text } => {
            if text.trim().is_empty() || text.len() > 16_000 {
                return Err("请提供具体的新目标。".into());
            }
            owned_chat(kernel, &target.task)?;
            (target, Control::Revise { goal: text })
        }
        ClientCommand::Chat {
            command_id,
            conversation,
            profile,
            model,
            anchor,
            coordinated,
            peer,
            allow_follow_up,
            attachment_ids,
            memory_topic,
            session_memory_topic,
            workspace_actions,
            allow_conversation_messages,
            text,
        } => {
            if host.provider().is_none() {
                return Err("此执行器未接入桌面模型服务。".into());
            }
            let attached = !attachment_ids.is_empty();
            if attached && !host.supports_attachments() {
                return Err("当前执行器未接入聊天附件。".into());
            }
            if attached && (coordinated || !peer.is_empty() || allow_follow_up) {
                return Err("附件只能随普通模型消息发送。".into());
            }
            if (text.trim().is_empty() && !attached) || text.len() > 24_000 {
                return Err("每条消息限 24,000 UTF-8 字节，且不能为空。".into());
            }
            scheduler.health()?;
            let ctx = if let Some(anchor) = anchor.as_deref() {
                let task = desktop_snapshot(kernel, anchor)?;
                let finding =
                    task.background_check && task.state == "completed" && task.artifact.is_some();
                let received_message = task.state == "completed"
                    && task.context.as_ref().is_some_and(chat::is_chat)
                    && kernel
                        .history_in_context(
                            task.context.as_ref().ok_or("缺少会话上下文。")?,
                            &task.id,
                            1,
                        )?
                        .last()
                        .is_some_and(|turn| turn.id == task.id && turn.origin == "message");
                if !finding && !received_message && !chat::has_api_model(&task) {
                    return Err(chat::LEGACY_TASK.into());
                }
                let ctx = task
                    .context
                    .filter(chat::is_chat)
                    .ok_or("找不到当前工作区的对话。")?;
                if ctx.conversation != conversation {
                    return Err("目标会话已改变。".into());
                }
                if attached
                    && kernel
                        .snapshot_in_context(&ctx, anchor)?
                        .input_requests
                        .iter()
                        .any(|r| r.state == "pending")
                {
                    return Err("回复待处理问题时只能发送文字。".into());
                }
                ctx
            } else {
                chat::context(&conversation)?
            };
            let selection = Selection { profile, model };
            let mut peer = peer;
            let mut coordinated = coordinated;
            let owner_workspace = workspace_actions && !attached && ctx.agent == "Lunima";
            // An ordinary 0.6.15 submission had directory access and no delegate
            // routes. Rebuild its grants without the new automatic routes; Core
            // still compares the original goal and every ordered grant on replay.
            let legacy_workspace_replay = if owner_workspace
                && !coordinated
                && peer.is_empty()
                && let Some(id) = kernel.submitted_task_in_context(&ctx, &command_id)?
            {
                let old = kernel.snapshot_in_context(&ctx, &id)?;
                old.grants.contains(&crate::chat_directory::grant())
                    && !old.grants.iter().any(|g| {
                        g.tool == "agent.delegate" || g.tool == crate::chat_directory::PICK
                    })
            } else {
                false
            };
            let automatic_routes = owner_workspace && !legacy_workspace_replay;
            let onward = automatic_routes
                && allow_conversation_messages
                && crate::chat_directory::onward_question(&text).is_some();
            let mut recent = false;
            let mut pick = false;
            let addressed = if onward {
                conversations.require_editable_room(&ctx.conversation)?;
                if peer.len() == 1 {
                    peer.first().cloned()
                } else if peer.is_empty()
                    && let Some(id) = crate::chat_directory::previous_recipient(
                        kernel,
                        &host.root,
                        &ctx,
                        &text,
                        anchor.as_deref(),
                        &command_id,
                    )?
                {
                    Some(id)
                } else {
                    pick = true;
                    coordinated = true;
                    if peer.is_empty() {
                        peer = crate::chat_directory::consultation_candidates(
                            kernel, &host.root, &ctx,
                        )?;
                    }
                    None
                }
            } else if automatic_routes {
                let explicit =
                    crate::chat_directory::addressed_peer(kernel, &host.root, &ctx, &text)?;
                if explicit.is_none()
                    && allow_conversation_messages
                    && !coordinated
                    && peer.is_empty()
                {
                    let candidate = crate::chat_directory::previous_recipient(
                        kernel,
                        &host.root,
                        &ctx,
                        &text,
                        anchor.as_deref(),
                        &command_id,
                    )?;
                    if let Some(candidate) = candidate
                        && let Some(room) = kernel.snapshot(&candidate)?.context
                        && crate::chat_send::recipient_model(&host.root, &room)?.is_some()
                    {
                        recent = true;
                        Some(candidate)
                    } else {
                        None
                    }
                } else {
                    explicit
                }
            } else {
                None
            };
            if let Some(target) = &addressed {
                if !peer.contains(target) {
                    peer.push(target.clone());
                }
                coordinated = true;
            }
            if peer.len() > 8 && !pick {
                return Err("每轮最多可选择八个协作对话。".into());
            }
            let mut grants = if coordinated {
                let mut peers: Vec<AgentRoute> = Vec::new();
                let mut addressed_room = None;
                for id in peer {
                    let snapshot = kernel.snapshot(&id)?;
                    let target = snapshot
                        .context
                        .filter(chat::is_chat)
                        .ok_or("找不到当前工作区的协作对话。")?;
                    conversations.require_editable_room(&target.conversation)?;
                    if addressed.as_ref() == Some(&id) {
                        addressed_room = Some(target.conversation.clone());
                    }
                    if target.conversation == ctx.conversation
                        || peers.iter().any(|r| r.conversation == target.conversation)
                    {
                        return Err("请选择不同的协作对话。".into());
                    }
                    let model = if onward || recent {
                        crate::chat_send::recipient_model(&host.root, &target)?
                    } else if let Some(grant) = snapshot
                        .grants
                        .iter()
                        .find(|g| g.tool == chat::TOOL || g.tool == team::PLAN)
                    {
                        Some(Grant {
                            tool: chat::TOOL.into(),
                            resource: grant.resource.clone(),
                        })
                    } else if kernel
                        .history_in_context(&target, &id, 1)?
                        .last()
                        .is_some_and(|t| t.origin == "message")
                    {
                        // A passive return can now be the selected conversation's latest turn.
                        crate::chat_send::recipient_model(&host.root, &target)?
                    } else {
                        None
                    }
                    .ok_or("选中的对话尚未使用模型服务。请先在该对话选择模型并发送一条消息。")?;
                    let mut child_grants = vec![model];
                    if onward || recent {
                        child_grants[0].tool = team::PLAN.into();
                        child_grants.push(team::publish_grant());
                        child_grants
                            .extend(crate::plugins::consultation_grants(&target, &host.plugins)?);
                    }
                    peers.push(AgentRoute {
                        label: kernel.conversation_subject(&target)?,
                        conversation: target.conversation,
                        agent: target.agent,
                        grants: child_grants,
                    });
                }
                let no_candidates = pick && peers.is_empty();
                let mut grants = team::grants(&ctx, &selection, peers, allow_follow_up && !onward)?;
                if pick {
                    // No synthetic default peers when the desktop has no eligible room.
                    if no_candidates {
                        grants.retain(|g| g.tool != "agent.delegate");
                    }
                    grants.push(Grant {
                        tool: crate::chat_directory::PICK.into(),
                        resource: "owner-selection".into(),
                    });
                }
                if let Some(resource) = addressed_room {
                    grants.push(Grant {
                        tool: if recent {
                            crate::chat_directory::RECENT
                        } else {
                            crate::chat_directory::ADDRESSED
                        }
                        .into(),
                        resource,
                    });
                }
                grants
            } else {
                vec![selection.grant()?]
            };
            if !attached && !onward {
                crate::plugins::grant_enabled(kernel, &ctx, &host.plugins, &mut grants)?;
                if !coordinated && grants.iter().any(|g| g.tool == crate::plugins::READ) {
                    let model = grants
                        .iter_mut()
                        .find(|g| g.tool == chat::TOOL)
                        .ok_or(chat::LEGACY_TASK)?;
                    model.tool = team::PLAN.into();
                    grants.push(team::publish_grant());
                }
            }
            grants.extend(chat_attachments::grants(&host.root, &ctx, &attachment_ids)?);
            if owner_workspace && !onward {
                if automatic_routes
                    && grants.iter().any(|grant| grant.tool == chat::TOOL)
                    && !grants.iter().any(|grant| grant.tool == team::PLAN)
                {
                    let mut planner = selection.grant()?;
                    planner.tool = team::PLAN.into();
                    grants.extend([planner, team::publish_grant()]);
                }
                if automatic_routes && !coordinated {
                    let namespace = format!("{}/task/{command_id}", ctx.conversation);
                    grants.extend(team::isolated_grants(&namespace, &selection)?);
                }
                grants.push(crate::chat_directory::grant());
                if allow_conversation_messages {
                    conversations.require_editable_room(&ctx.conversation)?;
                    grants.extend(crate::chat_send::grants());
                }
            }
            if memory_topic.len() + session_memory_topic.len() > 16 {
                return Err("每轮最多可选择 16 个记忆话题。".into());
            }
            if workspace_actions
                && !attached
                && ctx.agent == "Lunima"
                && session_memory_topic
                    .iter()
                    .any(|t| t == crate::chat_memory::TOPIC)
            {
                grants.push(crate::chat_memory::grant());
            }
            for topic in session_memory_topic {
                grants.push(Grant::conversation_memory_topic(&topic)?);
            }
            for topic in memory_topic {
                grants.push(Grant::memory_topic(&topic)?);
            }
            let goal = if text.trim().is_empty() {
                "请查看本轮附件。"
            } else {
                &text
            };
            let task = kernel.submit_in_context(&ctx, &command_id, goal, &grants)?;
            diag::record(
                &host.root,
                Record::new(Domain::Task, Level::Info, Event::TaskSubmitted)
                    .task(&task)
                    .action("chat.submit")
                    .status(Status::Queued),
            );
            scheduler.wake();
            return Ok(serde_json::json!({"task":task}));
        }
        ClientCommand::Submit {
            command_id,
            pause_before_write,
            goal,
        } => {
            scheduler.health()?;
            let task = kernel.submit_scoped(
                &command_id,
                goal.goal(),
                &sample::grants(),
                pause_before_write.then_some("draft.save"),
                goal.required_delivery().as_ref(),
            )?;
            scheduler.wake();
            return Ok(serde_json::json!({ "task": task }));
        }
        ClientCommand::Ping => return Ok(serde_json::json!(true)),
        ClientCommand::Memories {
            task,
            scope,
            topic,
            after,
        } => {
            let ctx = owned_chat(kernel, &task)?;
            return Ok(serde_json::to_value(kernel.memories_in_topic_scoped(
                &ctx,
                scope,
                &topic,
                after.as_deref(),
                100,
            )?)?);
        }
        ClientCommand::Remember { target, value } => {
            return apply_memory(kernel, conversations, target, Some(value));
        }
        ClientCommand::Forget { target } => {
            return apply_memory(kernel, conversations, target, None);
        }
        ClientCommand::Reply {
            target,
            request,
            text,
        } => (target, Control::Reply { request, text }),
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
            let cursor = conversations.cursor()?;
            if after == Some(cursor) {
                return Ok(serde_json::json!({ "cursor": cursor }));
            }
            let mut tasks = kernel.visible_tasks()?;
            tasks.retain(|item| !item.context.as_ref().is_some_and(chat::is_external));
            conversations.display_goals(&mut tasks)?;
            let selected = task
                .filter(|id| tasks.iter().any(|t| &t.id == id))
                .map(|id| kernel.snapshot(&id).map(local_snapshot))
                .transpose()?;
            let mut turns = Vec::new();
            let mut conversation_model: Option<chat::Selection> = None;
            if let Some(task) = &selected
                && let Some(ctx) = task.context.as_ref().filter(|c| chat::is_chat(c))
            {
                let mut bytes = 0;
                let transcript = crate::chat_history::Transcript::open(&host.root)?;
                let mut entries = crate::chat_history::turns(kernel, ctx, &task.id, 32)?;
                if entries.iter().any(|entry| {
                    entry.id == task.id && matches!(entry.origin.as_str(), "message" | "finding")
                }) {
                    conversation_model = crate::chat_send::recipient_model(&host.root, ctx)?
                        .and_then(|grant| serde_json::from_str(&grant.resource).ok());
                }
                // Keep the composer's controls bound to the running task while showing
                // messages that arrived in its room after the task started.
                if matches!(task.state.as_str(), "accepted" | "running" | "waiting")
                    && let Some(latest) = tasks.iter().find(|row| row.context.as_ref() == Some(ctx))
                    && latest.id != task.id
                {
                    let newer = kernel.history_in_context(ctx, &latest.id, 32)?;
                    let start = newer
                        .iter()
                        .position(|turn| turn.id == task.id)
                        .map_or(0, |i| i + 1);
                    entries.extend(
                        newer
                            .into_iter()
                            .skip(start)
                            .filter(|turn| turn.origin == "message"),
                    );
                }
                let mut activity = transcript.activity(ctx, &entries)?;
                for turn in entries.into_iter().rev() {
                    let turn = ChatTurn {
                        activity: activity.remove(&turn.id).unwrap_or_default(),
                        model_failure: if turn.origin == "user" && turn.state == "failed" {
                            chat::model_failure(&host.root, &transcript, ctx, &turn.id)?
                        } else {
                            None
                        },
                        attachments: chat_attachments::references(&turn.grants)?,
                        clarifications: transcript.visible_questions(ctx, &turn.id)?,
                        status: conversations.status_history(ctx, &turn.id)?,
                        turn,
                    };
                    bytes += serde_json::to_vec(&turn)?.len();
                    if bytes > 300_000 && !turns.is_empty() {
                        break;
                    }
                    turns.push(turn);
                }
                turns.reverse();
            }
            let mut selected = selected.map(crate::chat_memory::display).transpose()?;
            if let (Some(view), Some(model)) = (&mut selected, conversation_model) {
                view["conversation_model"] = serde_json::to_value(model)?;
            }
            let inbox = kernel.inbox_for_subject(chat::TENANT, chat::SUBJECT, None, 100)?;
            return Ok(
                serde_json::json!({ "cursor": cursor, "tasks": tasks, "selected": selected, "turns":turns,"inbox":inbox,"conversations":conversations.flags(&tasks)? }),
            );
        }
        ClientCommand::List => {
            let mut tasks = kernel.list()?;
            tasks.retain(|item| !item.context.as_ref().is_some_and(chat::is_external));
            return Ok(serde_json::to_value(tasks)?);
        }
        ClientCommand::ReadDraft { task, shared } => {
            return Ok(sample::read_artifact(
                &host.root,
                &desktop_snapshot(kernel, &task)?,
                shared,
            )?
            .into());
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
        ClientCommand::Show { task } => {
            return crate::chat_memory::display(local_snapshot(desktop_snapshot(kernel, &task)?));
        }
        ClientCommand::Recheck { task, operation } => {
            return crate::chat_memory::display(local_snapshot(
                scheduler.recheck(kernel, &task, &operation, host)?,
            ));
        }
        ClientCommand::Events { task, after } => {
            desktop_snapshot(kernel, &task)?;
            return Ok(serde_json::to_value(kernel.events(&task, after)?)?);
        }
        ClientCommand::Revise { target, goal } => {
            let required = goal.required_delivery();
            let previous = kernel.required_delivery(&target.task, target.version)?;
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
    desktop_snapshot(kernel, &target.task)?;
    let receipt = kernel.control(&target.task, &target.command_id, target.version, change)?;
    scheduler.wake();
    Ok(serde_json::to_value(receipt)?)
}

fn owned_chat(kernel: &mut Kernel, id: &str) -> Result<TaskContext> {
    kernel
        .snapshot(id)?
        .context
        .filter(chat::is_chat)
        .ok_or_else(|| "找不到当前工作区的对话。".into())
}

fn desktop_snapshot(kernel: &mut Kernel, task: &str) -> Result<Snapshot> {
    let snapshot = kernel.snapshot(task)?;
    if snapshot.context.as_ref().is_some_and(chat::is_external) {
        return Err(lunima_core::CommandError::NotFound.into());
    }
    Ok(snapshot)
}

fn require_api_task(kernel: &mut Kernel, task: &str) -> Result<()> {
    if !chat::has_api_model(&desktop_snapshot(kernel, task)?) {
        return Err(chat::LEGACY_TASK.into());
    }
    Ok(())
}
