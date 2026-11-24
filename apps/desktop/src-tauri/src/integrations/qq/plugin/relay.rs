use super::{
    CONFIG, Config, Kind, Scope, media, permission_lock,
    store::{EventSource, Incoming, Job, Store},
    uploads,
};
use crate::integrations::{
    Vault, now,
    vault::{protect_bytes, read_protected_bytes},
};
use lunima_local::{
    Result,
    diagnostics::{self as diag, Domain, Event as DiagnosticEvent, Level, Record, Status},
    executor::{ExternalChats, ExternalConversation},
};
use lunima_qq_plugin::{
    Event, GatewayOptions, GatewaySession, GatewayStatus, MAX_TEXT_CHARS, QqClient, QqError,
    QqReceipt, QqReply, QqTarget,
};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

const POLL: Duration = Duration::from_millis(300);
const REPLY_WINDOW: u64 = 5 * 60;
const MAX_REPLIES: usize = 4;
const MAX_MEDIA_JOBS: usize = 4;

#[derive(Default)]
struct Workers {
    replies: Vec<(i64, JoinHandle<()>)>,
    media: Vec<(i64, JoinHandle<()>)>,
}

fn current(vault: &Vault) -> Result<Option<Config>> {
    Ok(vault
        .load::<Config>(CONFIG)?
        .map(|(_, config)| config)
        .filter(|config| config.enabled && config.verified_at.is_some()))
}

pub(super) fn run(root: &Path, chats: ExternalChats) {
    let mut recorded_failure = false;
    loop {
        if let Ok((store, vault)) =
            Store::open(root).and_then(|store| Ok((store, Vault::open(root)?)))
            && store.recover_dispatches().is_ok()
        {
            relay(root, &store, &vault, &chats);
        }
        if !recorded_failure {
            diag::record(
                root,
                Record::new(Domain::Qq, Level::Warn, DiagnosticEvent::QqGateway)
                    .status(Status::Unavailable),
            );
            recorded_failure = true;
        }
        thread::sleep(Duration::from_secs(2));
    }
}

fn relay(root: &Path, store: &Store, vault: &Vault, chats: &ExternalChats) {
    let mut gateway: Option<Gateway> = None;
    let mut workers = Workers::default();
    let mut cleaned_epoch = None;
    let mut last_upload_cleanup = None;
    let mut last_failed_epoch = None;
    loop {
        let desired = match current(vault) {
            Ok(config) => config,
            Err(_) => {
                thread::sleep(POLL);
                continue;
            }
        };
        let epoch = desired.as_ref().map_or(Uuid::nil(), |config| config.epoch);
        if last_upload_cleanup.is_none_or(|then: Instant| then.elapsed() >= Duration::from_secs(60))
        {
            let _ = uploads::clear_expired(root);
            let _ = super::mailbox::expire(root);
            last_upload_cleanup = Some(Instant::now());
        }
        if let Some(existing) = &gateway
            && existing.epoch != epoch
        {
            existing.active.store(false, Ordering::Relaxed);
            if existing.thread.is_finished() {
                let _ = gateway.take().unwrap().thread.join();
            }
        }
        if let Some(config) = desired.as_ref()
            && gateway.is_none()
        {
            match spawn_gateway(root, store, config) {
                Ok(started) => gateway = Some(started),
                Err(_) => {
                    if last_failed_epoch != Some(epoch) {
                        diag::record(
                            root,
                            Record::new(Domain::Qq, Level::Warn, DiagnosticEvent::QqGateway)
                                .status(Status::Failed),
                        );
                        last_failed_epoch = Some(epoch);
                    }
                    let _ = store.set_status(epoch, "error", Some("无法启动 QQ 连接。"));
                    thread::sleep(Duration::from_secs(2));
                }
            }
        }
        if cleaned_epoch != Some(epoch)
            && gateway
                .as_ref()
                .is_none_or(|gateway| gateway.epoch == epoch)
            && store.retire_sessions(epoch).is_ok()
        {
            cleaned_epoch = Some(epoch);
        }

        let mut i = 0;
        while i < workers.replies.len() {
            if workers.replies[i].1.is_finished() {
                let (number, done) = workers.replies.swap_remove(i);
                let _ = done.join();
                // A crash or storage failure during dispatch must prevent resending.
                let _ = store.finish(number, "unknown");
            } else {
                i += 1;
            }
        }
        workers.media.retain(|(_, task)| !task.is_finished());
        if let Ok(stale) = store.stale(epoch) {
            for job in stale {
                let _ = retire(store, chats, &job, "revoked");
            }
        }
        if let Some(running) = &gateway
            && running.epoch == epoch
            && let Ok(jobs) = store.pending(epoch)
        {
            for job in jobs {
                let _ = advance(root, store, vault, chats, running, job, &mut workers);
            }
        }
        thread::sleep(POLL);
    }
}

struct Gateway {
    epoch: Uuid,
    active: Arc<AtomicBool>,
    client: Arc<QqClient>,
    thread: JoinHandle<()>,
}

fn spawn_gateway(root: &Path, store: &Store, config: &Config) -> Result<Gateway> {
    let client = Arc::new(config.client()?);
    let active = Arc::new(AtomicBool::new(true));
    let epoch = config.epoch;
    store.set_status(epoch, "connecting", None)?;
    let session = store.session(epoch)?.and_then(|stored| {
        let decoded = read_protected_bytes(&stored).ok()?;
        serde_json::from_slice::<GatewaySession>(&decoded).ok()
    });
    let options = GatewayOptions {
        intents: config.intents(),
        session,
        ..GatewayOptions::default()
    };
    let root = root.to_path_buf();
    let task_client = client.clone();
    let task_active = active.clone();
    let correlation = Uuid::new_v4();
    let thread = thread::Builder::new()
        .name("lunima-qq-gateway".into())
        .spawn(move || {
            let run = || -> Result<()> {
                let vault = Vault::open(&root)?;
                let store = Store::open(&root)?;
                let mut last_touch = Instant::now();
                task_client.run_gateway_with_checkpoint(
                    options,
                    || {
                        if last_touch.elapsed() >= Duration::from_secs(10) {
                            let _ = store.touch_status(epoch);
                            last_touch = Instant::now();
                        }
                        task_active.load(Ordering::Relaxed)
                    },
                    |status| {
                        if task_active.load(Ordering::Relaxed) {
                            let (state, detail, outcome) = match status {
                                GatewayStatus::Connecting => {
                                    ("connecting", None, Status::Connecting)
                                }
                                GatewayStatus::Ready => ("connected", None, Status::Connected),
                                GatewayStatus::Resumed => ("connected", None, Status::Resumed),
                                GatewayStatus::Reconnecting { .. } => (
                                    "reconnecting",
                                    Some("正在重新连接 QQ 网关。"),
                                    Status::Reconnecting,
                                ),
                            };
                            diag::record(
                                &root,
                                Record::new(Domain::Qq, Level::Info, DiagnosticEvent::QqGateway)
                                    .correlation(correlation)
                                    .status(outcome),
                            );
                            let _ = store.set_status(epoch, state, detail);
                        }
                    },
                    |event| {
                        accept(&root, &vault, &store, epoch, &event).map_err(|_| {
                            diag::record(
                                &root,
                                Record::new(Domain::Qq, Level::Warn, DiagnosticEvent::QqInbound)
                                    .correlation(correlation)
                                    .status(Status::Failed),
                            );
                            QqError::Host("Unable to record the QQ event locally".into())
                        })
                    },
                    |session| {
                        checkpoint(&root, &vault, &store, epoch, session).map_err(|_| {
                            QqError::Host("Unable to checkpoint the QQ gateway locally".into())
                        })
                    },
                )?;
                Ok(())
            };
            let result = run();
            if let Err(error) = &result
                && task_active.load(Ordering::Relaxed)
            {
                let mut entry = Record::new(Domain::Qq, Level::Warn, DiagnosticEvent::QqGateway)
                    .correlation(correlation);
                if let Some(error) = error.downcast_ref::<QqError>() {
                    entry = qq_failure(entry, error);
                } else {
                    entry = entry.status(Status::Failed);
                }
                diag::record(&root, entry);
                let detail = match error.downcast_ref::<QqError>() {
                    Some(QqError::Rejected { .. } | QqError::GatewayClosed(_)) => {
                        "QQ 未接受此次连接，请检查机器人的事件订阅和权限。"
                    }
                    _ => "QQ 网关连接中止，请停用再启用机器人以重试。",
                };
                if let Ok(store) = Store::open(&root) {
                    let _ = store.set_status(epoch, "error", Some(detail));
                }
            } else {
                diag::record(
                    &root,
                    Record::new(Domain::Qq, Level::Info, DiagnosticEvent::QqGateway)
                        .correlation(correlation)
                        .status(Status::Stopped),
                );
            }
        })?;
    Ok(Gateway {
        epoch,
        active,
        client,
        thread,
    })
}

fn checkpoint(
    root: &Path,
    vault: &Vault,
    store: &Store,
    epoch: Uuid,
    session: Option<&GatewaySession>,
) -> Result<()> {
    let _permission = permission_lock(root, false)?;
    if current(vault)?.is_some_and(|config| config.epoch == epoch) {
        let protected = session
            .map(|session| -> Result<Vec<u8>> { protect_bytes(&serde_json::to_vec(session)?) })
            .transpose()?;
        store.checkpoint(epoch, protected.as_deref())?;
    }
    Ok(())
}

pub(super) fn accept(
    root: &Path,
    vault: &Vault,
    store: &Store,
    epoch: Uuid,
    event: &Event,
) -> Result<()> {
    // A departure orders against an already claimed reply just like a scope revocation.
    let _permission = permission_lock(root, event.kind == "GROUP_DEL_ROBOT")?;
    let Some(config) = current(vault)?.filter(|config| config.epoch == epoch) else {
        return Ok(());
    };
    let private = event.kind == "C2C_MESSAGE_CREATE";
    let group_mention = event.kind == "GROUP_AT_MESSAGE_CREATE"
        || (event.kind == "GROUP_MESSAGE_CREATE"
            && event.data["mentions"].as_array().is_some_and(|mentions| {
                mentions.iter().any(|target| {
                    target["is_you"].as_bool() == Some(true) && target["scope"] != "all"
                })
            }));
    if event.kind.starts_with("GROUP_") && !config.subscriptions.contains(&Kind::Group) {
        if group_mention {
            // C2C shares Tencent's intent bit. Keep only the outcome and arrival time.
            diag::record(
                root,
                Record::new(Domain::Qq, Level::Debug, DiagnosticEvent::QqInbound)
                    .action("group.mention_unsubscribed")
                    .status(Status::Ignored),
            );
            return super::groups::mention_status(
                store.connection(),
                &epoch.to_string(),
                "subscription_disabled",
            );
        }
        return Ok(());
    }
    if private && !config.subscriptions.contains(&Kind::C2c) {
        return Ok(());
    }
    let message = event.message();
    if message.is_none()
        || event.kind == "MESSAGE_CREATE"
        || (event.kind == "GROUP_MESSAGE_CREATE" && !group_mention)
    {
        if private || group_mention {
            diag::record(
                root,
                Record::new(Domain::Qq, Level::Warn, DiagnosticEvent::QqInbound)
                    .action(if private {
                        "qq.private_message"
                    } else {
                        "group"
                    })
                    .status(Status::Malformed),
            );
            return if private {
                store.private_event(epoch, "malformed")
            } else {
                super::groups::mention_status(store.connection(), &epoch.to_string(), "malformed")
            };
        }
        return record_event(store, &config, event);
    }
    let message = message.unwrap();
    if message.sender_is_bot
        || message.sender_id.is_empty()
        || message.message_id.is_empty()
        || message.message_id.len() > 512
        || message.message_id.chars().any(char::is_control)
    {
        return Ok(());
    }
    let scope = Scope::from_target(&message.target);
    if !scope.valid() || !config.subscriptions.contains(&scope.kind) {
        return Ok(());
    }
    let scope_allowed = config.authorize(&scope);
    let mut text = String::new();
    if scope_allowed {
        text = message.content.trim().to_owned();
        let descriptions = media::descriptions(&message.attachments);
        if !descriptions.is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&format!("[QQ 附件 {}]", descriptions.join("、")));
        }
    }
    let archive_text = (!text.is_empty() && text.len() <= 24_000).then_some(text.as_str());
    let ignored_reason = if scope_allowed {
        config.model_problem(vault)
    } else {
        Some("scope_denied")
    };
    let authorized_text = archive_text.filter(|_| ignored_reason.is_none());
    let media = if config.allow_images && authorized_text.is_some() {
        media::seal(&message.attachments)?
    } else {
        None
    };
    let window = if scope.kind == Kind::Group {
        3600
    } else {
        REPLY_WINDOW
    };
    let (job, state) = store.observe(Incoming {
        app: &config.app_id,
        scope: &scope,
        message: &message.message_id,
        epoch,
        owner_config: Some(&config),
        text: authorized_text,
        archive_text,
        timestamp: message.timestamp.as_deref(),
        media: media.as_deref(),
        expires_at: now() + window,
        ignored_reason: ignored_reason.unwrap_or("unsupported_message"),
    })?;
    let status = match state {
        "queued" => Status::Queued,
        "duplicate" => Status::Duplicate,
        "queue_full" => Status::QueueFull,
        "scope_denied" => Status::NotAuthorized,
        "model_required" => Status::ModelRequired,
        "model_unavailable" => Status::ModelUnavailable,
        _ => Status::Ignored,
    };
    let level = match status {
        Status::Queued => Level::Info,
        Status::QueueFull | Status::ModelUnavailable => Level::Warn,
        _ => Level::Debug,
    };
    let mut entry = Record::new(Domain::Qq, level, DiagnosticEvent::QqInbound)
        .action(scope.kind.key())
        .status(status);
    if let Some(job) = job {
        entry = entry.qq_job(job);
    }
    diag::record(root, entry);
    Ok(())
}

fn qq_failure(entry: Record, error: &QqError) -> Record {
    match error {
        QqError::Rejected { status, .. } => entry.status(diag::http_status(*status)).http(*status),
        QqError::InvalidInput(_) => entry.status(Status::InvalidInput),
        QqError::UnknownOutcome { .. } => entry.status(Status::UnknownOutcome),
        QqError::GatewayClosed(4004 | 4013 | 4014) => entry.status(Status::NotAuthorized),
        QqError::GatewayClosed(_) | QqError::Unavailable(_) => entry.status(Status::Unavailable),
        QqError::Host(_) => entry.status(Status::Failed),
    }
}

fn record_event(store: &Store, config: &Config, event: &Event) -> Result<()> {
    if event.kind.is_empty()
        || event.kind.len() > 128
        || !event
            .kind
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
    {
        return Ok(());
    }
    let identity = |part: &serde_json::Value| {
        part.as_str()
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 256
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            })
            .map(str::to_owned)
    };
    let source = if matches!(event.kind.as_str(), "GROUP_ADD_ROBOT" | "GROUP_DEL_ROBOT") {
        identity(&event.data["group_openid"]).map(|id| EventSource { kind: "group", id })
    } else {
        [
            ("channel", "channel_id"),
            ("group", "group_openid"),
            ("guild", "guild_id"),
            ("c2c", "user_openid"),
            ("c2c", "openid"),
        ]
        .into_iter()
        .find_map(|(kind, key)| identity(&event.data[key]).map(|id| EventSource { kind, id }))
    };
    let id = event.data["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control));
    store.record_event(
        config,
        &event.kind,
        event.id.as_deref().or(id),
        source,
        event.data["timestamp"].as_i64(),
    )
}

fn scoped_id(namespace: &[u8], job: &Job, suffix: &[u8]) -> Uuid {
    let mut sha = Sha256::new();
    sha.update(namespace);
    sha.update(job.app.as_bytes());
    sha.update([0]);
    sha.update(job.scope.kind.key().as_bytes());
    sha.update([0]);
    sha.update(job.scope.id.as_bytes());
    sha.update([0]);
    sha.update(suffix);
    let hash = sha.finalize();
    let mut id = [0; 16];
    id.copy_from_slice(&hash[..16]);
    id[6] = (id[6] & 0x0f) | 0x80;
    id[8] = (id[8] & 0x3f) | 0x80;
    Uuid::from_bytes(id)
}

fn conversation(chats: &ExternalChats, job: &Job) -> Result<ExternalConversation> {
    chats.conversation("qq", scoped_id(b"lunima.qq.conversation\0", job, b""))
}

fn retire(store: &Store, chats: &ExternalChats, job: &Job, reason: &str) -> Result<()> {
    let chat = conversation(chats, job)?;
    let task = match &job.task {
        Some(id) => Some(id.clone()),
        None => chat.submitted_task(&command_id(job))?,
    };
    if let Some(task) = task {
        chat.cancel(&format!("qq-retire:{}", job.number), &task)?;
    }
    store.finish(job.number, reason)
}

fn advance(
    root: &Path,
    store: &Store,
    vault: &Vault,
    chats: &ExternalChats,
    gateway: &Gateway,
    job: Job,
    workers: &mut Workers,
) -> Result<()> {
    if now() >= job.expires_at {
        return retire(store, chats, &job, "expired");
    }
    let _permission = permission_lock(root, false)?;
    let Some(config) = permitted(vault, gateway.epoch, &job, store)? else {
        return retire(store, chats, &job, "revoked");
    };
    let chat = conversation(chats, &job)?;
    let Some(task) = job.task.as_deref() else {
        if let Some(task) = chat.submitted_task(&command_id(&job))? {
            return store.submitted(job.number, &task);
        }
        if config.model_problem(vault).is_some() {
            return retire(store, chats, &job, "model_failed");
        }
        if job.media.is_some() {
            return spawn_media(root, chats, gateway.epoch, job, workers);
        }
        return submit(root, store, &config, &chat, &job, &[]);
    };
    let snapshot = chat.snapshot(task)?;
    match snapshot.state.as_str() {
        "failed" | "cancelled" => store.finish(job.number, "model_failed"),
        "waiting" if !snapshot.pending_receipts.is_empty() => {
            retire(store, chats, &job, "model_failed")
        }
        "completed" if workers.replies.len() < MAX_REPLIES => {
            let Some(text) = snapshot
                .artifact
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return store.finish(job.number, "model_failed");
            };
            if !store.begin_reply(job.number, &fit_reply(text, job.scope.kind))? {
                return Ok(());
            }
            let root = root.to_path_buf();
            let client = gateway.client.clone();
            let epoch = gateway.epoch;
            let number = job.number;
            let sender = thread::Builder::new()
                .name("lunima-qq-reply".into())
                .spawn(move || {
                    let _ = dispatch(&root, epoch, &job, |target, text, reply| {
                        client.send_text(target, text, reply)
                    });
                });
            match sender {
                Ok(thread) => workers.replies.push((number, thread)),
                Err(_) => store.finish(number, "unknown")?,
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn spawn_media(
    root: &Path,
    chats: &ExternalChats,
    epoch: Uuid,
    job: Job,
    workers: &mut Workers,
) -> Result<()> {
    if workers.media.len() >= MAX_MEDIA_JOBS
        || workers.media.iter().any(|(id, _)| *id == job.number)
    {
        return Ok(());
    }
    let root = root.to_path_buf();
    let chats = chats.clone();
    let number = job.number;
    let thread = thread::Builder::new()
        .name("lunima-qq-media".into())
        .spawn(move || {
            let _ = fetch_and_submit(&root, &chats, epoch, &job);
        })?;
    workers.media.push((number, thread));
    Ok(())
}

fn fetch_and_submit(root: &Path, chats: &ExternalChats, epoch: Uuid, job: &Job) -> Result<()> {
    let images = media::fetch(
        job.media
            .as_deref()
            .ok_or("missing QQ attachment metadata")?,
    )
    .unwrap_or_default();
    let _permission = permission_lock(root, false)?;
    let vault = Vault::open(root)?;
    let store = Store::open(root)?;
    let Some(config) = permitted(&vault, epoch, job, &store)? else {
        return Ok(());
    };
    if !config.allow_images || now() >= job.expires_at {
        return Ok(());
    }
    if config.model_problem(&vault).is_some() {
        return retire(&Store::open(root)?, chats, job, "model_failed");
    }
    let chat = conversation(chats, job)?;
    let mut attachments = Vec::new();
    for (index, (name, bytes)) in images.into_iter().enumerate() {
        let suffix = format!("{}\0{index}\0{:x}", job.message, Sha256::digest(&bytes));
        let id = scoped_id(b"lunima.qq.attachment\0", job, suffix.as_bytes());
        if let Ok(reference) = chat.stage_attachment(id, &name, &bytes) {
            attachments.push(reference.id);
        }
    }
    submit(root, &store, &config, &chat, job, &attachments)
}

fn submit(
    root: &Path,
    store: &Store,
    config: &Config,
    chat: &ExternalConversation,
    job: &Job,
    ids: &[String],
) -> Result<()> {
    let selection = config.selection().ok_or("QQ 模型未配置。")?;
    let text = job.text.as_deref().ok_or("QQ 消息已失效。")?;
    let command = command_id(job);
    let task = chat.submit_with_revision(
        &command,
        text,
        &selection,
        ids,
        Some(&config.epoch.to_string()),
    )?;
    store.submitted(job.number, &task)?;
    diag::record(
        root,
        Record::new(Domain::Qq, Level::Info, DiagnosticEvent::QqInbound)
            .action("chat.submit")
            .qq_job(job.number)
            .task(&task)
            .status(Status::Queued),
    );
    Ok(())
}

fn command_id(job: &Job) -> String {
    format!("qq-message:{}", job.message)
}

fn permitted(vault: &Vault, epoch: Uuid, job: &Job, store: &Store) -> Result<Option<Config>> {
    if !store.reply_eligible(job)? {
        return Ok(None);
    }
    Ok(current(vault)?
        .filter(|c| c.epoch == epoch && c.app_id == job.app && c.authorize(&job.scope)))
}

fn fit_reply(text: &str, kind: Kind) -> Vec<String> {
    const CUT: &str = "\n[回复因 QQ 长度限制而截断]";
    let count = match kind {
        Kind::C2c => 4,
        Kind::Group => 5,
        Kind::Channel | Kind::GuildDirect => 1,
    };
    // Automatic conversation replies have no authorization to notify extra people.
    // QQ's explicit mention markup remains available to approved native operations.
    let text = text
        .replace("<@", "＜@")
        .replace("<qqbot-at-everyone", "＜qqbot-at-everyone");
    let mut rest = text.trim();
    let mut parts = Vec::new();
    for sequence in 1..=count {
        if rest.is_empty() {
            break;
        }
        let boundary = rest.char_indices().nth(MAX_TEXT_CHARS).map(|(idx, _)| idx);
        match boundary {
            None => {
                parts.push(rest.into());
                break;
            }
            Some(index) if sequence < count => {
                let (part, tail) = rest.split_at(index);
                // Do not create a QQ text frame consisting of only whitespace.
                if !part.trim().is_empty() {
                    parts.push(part.into());
                }
                rest = tail.trim_start();
            }
            Some(_) => {
                let fitted = rest
                    .chars()
                    .take(MAX_TEXT_CHARS - CUT.chars().count())
                    .collect::<String>();
                parts.push(fitted + CUT);
            }
        }
    }
    parts
}

fn dispatch(
    root: &Path,
    epoch: Uuid,
    job: &Job,
    mut send: impl FnMut(&QqTarget, &str, QqReply) -> std::result::Result<QqReceipt, QqError>,
) -> Result<()> {
    let store = Store::open(root)?;
    let vault = Vault::open(root)?;
    let entry = |level, status| {
        let row = Record::new(Domain::Qq, level, DiagnosticEvent::QqDelivery)
            .action("qq.passive_reply")
            .qq_job(job.number)
            .status(status);
        if let Some(task) = &job.task {
            row.task(task)
        } else {
            row
        }
    };
    loop {
        let _permission = permission_lock(root, false)?;
        if now() >= job.expires_at {
            diag::record(root, entry(Level::Warn, Status::Expired));
            return store.finish(job.number, "expired");
        }
        if permitted(&vault, epoch, job, &store)?.is_none() {
            diag::record(root, entry(Level::Info, Status::NotAuthorized));
            return store.finish(job.number, "revoked");
        }
        let Some(part) = store.claim_part(job.number)? else {
            return store.finish(job.number, "sent");
        };
        diag::record(root, entry(Level::Debug, Status::Started));
        let started = Instant::now();
        let reply = QqReply::Message {
            id: job.message.clone(),
            sequence: part.sequence,
        };
        let result = send(&job.scope.target(), &part.content, reply);
        let (state, receipt) = delivery_status(&result);
        store.finish_part(job.number, part.sequence, state, receipt)?;
        let audit = match &result {
            Ok(_) if receipt.is_some() => entry(Level::Info, Status::Succeeded),
            Ok(_) => entry(Level::Warn, Status::UnknownOutcome),
            Err(error) => qq_failure(entry(Level::Warn, Status::Failed), error),
        };
        diag::record(root, audit.elapsed(started.elapsed()));
        if state == "sent" {
            // Retention of a reply excerpt must not change the provider's durable receipt.
            let _ = super::mailbox::record_sent_part(
                store.connection(),
                job.number,
                part.sequence,
                &part.content,
            );
        }
        if state != "sent" {
            return store.finish(job.number, state);
        }
    }
}

fn delivery_status(
    result: &std::result::Result<QqReceipt, QqError>,
) -> (&'static str, Option<&str>) {
    match result {
        Ok(receipt) => match receipt.message_id() {
            Some(id) => ("sent", Some(id)),
            None => ("unknown", None),
        },
        Err(error) if error.is_unknown_outcome() => ("unknown", None),
        Err(_) => ("reply_failed", None),
    }
}

#[cfg(all(test, windows))]
mod tests;
