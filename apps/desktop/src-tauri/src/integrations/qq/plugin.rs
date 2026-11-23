pub(super) mod mailbox;
mod media;
mod relay;
mod store;
mod uploads;

pub(crate) use uploads::{list_uploads, read_upload};

use super::{Command, EventKind, Kind, PrivateReplies, Scope, Setup};
use crate::integrations::{Vault, models, now};
use lunima_local::{Result, chat::Selection, executor::ExternalChats};
use lunima_qq_plugin::{
    INTENT_AUDIO, INTENT_FORUMS, INTENT_GROUP_AND_C2C, INTENT_GUILD_DIRECT_MESSAGES,
    INTENT_GUILD_MEMBERS, INTENT_GUILD_MESSAGES, INTENT_GUILD_REACTIONS, INTENT_GUILDS,
    INTENT_INTERACTION, INTENT_MESSAGE_AUDIT, INTENT_PUBLIC_GUILD_MESSAGES, QqClient, QqTarget,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    path::Path,
};
use store::Store;
use uuid::Uuid;

const CONFIG: &str = "qq";
const INSTALLATION: &str = "qq_plugin_installed";

#[derive(Clone, Deserialize, Serialize)]
struct Config {
    app_id: String,
    secret: String,
    verified_at: Option<u64>,
    #[serde(default)]
    enabled: bool,
    #[serde(default = "default_subscriptions")]
    subscriptions: Vec<Kind>,
    #[serde(default)]
    scopes: Vec<Scope>,
    #[serde(default)]
    private_replies: PrivateReplies,
    profile: Option<String>,
    model: Option<String>,
    #[serde(default)]
    allow_images: bool,
    #[serde(default)]
    event_intents: Vec<EventKind>,
    #[serde(default)]
    epoch: Uuid,
}

fn default_subscriptions() -> Vec<Kind> {
    vec![Kind::C2c]
}

impl Config {
    fn client(&self) -> Result<QqClient> {
        Ok(QqClient::new(&self.app_id, &self.secret)?)
    }

    fn selection(&self) -> Option<Selection> {
        Some(Selection {
            profile: self.profile.clone()?,
            model: self.model.clone()?,
        })
    }

    fn authorize(&self, scope: &Scope) -> bool {
        self.enabled && self.verified_at.is_some() && self.allows_source(scope)
    }

    fn allows_source(&self, scope: &Scope) -> bool {
        self.subscriptions.contains(&scope.kind)
            && ((scope.kind == Kind::C2c && self.private_replies == PrivateReplies::All)
                || self.scopes.contains(scope))
    }

    fn model_problem(&self, vault: &Vault) -> Option<&'static str> {
        let Some(selection) = self.selection() else {
            return Some("model_required");
        };
        models::validate_configured_selection(vault, &selection)
            .is_err()
            .then_some("model_unavailable")
    }

    fn reply_state(&self, vault: &Vault) -> &'static str {
        if !self.enabled || self.verified_at.is_none() {
            return "disabled";
        }
        if let Some(problem) = self.model_problem(vault) {
            return problem;
        }
        if (self.private_replies == PrivateReplies::All && self.subscriptions.contains(&Kind::C2c))
            || self.scopes.iter().any(|scope| self.authorize(scope))
        {
            "ready"
        } else {
            "awaiting_scope"
        }
    }

    fn intents(&self) -> u32 {
        let messages = self.subscriptions.iter().fold(0, |intents, kind| {
            intents
                | match kind {
                    Kind::C2c | Kind::Group => INTENT_GROUP_AND_C2C,
                    Kind::Channel => INTENT_PUBLIC_GUILD_MESSAGES,
                    Kind::GuildDirect => INTENT_GUILD_DIRECT_MESSAGES,
                }
        });
        self.event_intents.iter().fold(messages, |intents, kind| {
            intents
                | match kind {
                    EventKind::Guilds => INTENT_GUILDS,
                    EventKind::GuildMembers => INTENT_GUILD_MEMBERS,
                    EventKind::GuildMessages => INTENT_GUILD_MESSAGES,
                    EventKind::GuildReactions => INTENT_GUILD_REACTIONS,
                    EventKind::MessageAudit => INTENT_MESSAGE_AUDIT,
                    EventKind::Forums => INTENT_FORUMS,
                    EventKind::Audio => INTENT_AUDIO,
                    EventKind::Interaction => INTENT_INTERACTION,
                }
        })
    }

    fn validate(&self) -> Result<()> {
        if self.intents() == 0 {
            return Err("至少选择一种 QQ 事件订阅。".into());
        }
        if self.enabled && self.verified_at.is_none() {
            return Err("请先验证 QQ 机器人凭据。".into());
        }
        if let Some(selection) = self.selection() {
            selection.grant()?;
        }
        Ok(())
    }
}

impl Kind {
    fn key(self) -> &'static str {
        match self {
            Self::C2c => "c2c",
            Self::Group => "group",
            Self::Channel => "channel",
            Self::GuildDirect => "guild_direct",
        }
    }
}

impl Scope {
    fn from_target(target: &QqTarget) -> Self {
        let (kind, id) = match target {
            QqTarget::C2c(id) => (Kind::C2c, id),
            QqTarget::Group(id) => (Kind::Group, id),
            QqTarget::Channel(id) => (Kind::Channel, id),
            QqTarget::GuildDirect(id) => (Kind::GuildDirect, id),
        };
        Self {
            kind,
            id: id.clone(),
        }
    }

    fn target(&self) -> QqTarget {
        match self.kind {
            Kind::C2c => QqTarget::C2c(self.id.clone()),
            Kind::Group => QqTarget::Group(self.id.clone()),
            Kind::Channel => QqTarget::Channel(self.id.clone()),
            Kind::GuildDirect => QqTarget::GuildDirect(self.id.clone()),
        }
    }

    fn valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= 256
            && self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }
}

/// Shared by the app and the single-owner executor. Acquiring the write lock orders
/// changes to consent against a reply whose HTTP dispatch has already been claimed.
fn permission_lock(root: &Path, exclusive: bool) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("qq-permissions.lock"))?;
    if exclusive {
        fs2::FileExt::lock_exclusive(&file)?;
    } else {
        fs2::FileExt::lock_shared(&file)?;
    }
    Ok(file)
}

fn native_client(vault: &Vault) -> Result<(String, QqClient)> {
    let (_, config) = vault.get::<Config>(CONFIG)?;
    if !config.enabled || config.verified_at.is_none() {
        return Err("请先验证并启用 QQ 机器人。".into());
    }
    Ok((config.epoch.to_string(), config.client()?))
}

pub(crate) fn native_epoch(vault: &Vault) -> Result<Option<String>> {
    Ok(vault.load::<Config>(CONFIG)?.and_then(|(_, config)| {
        (config.enabled && config.verified_at.is_some()).then(|| config.epoch.to_string())
    }))
}

pub(crate) fn with_native_client<T>(
    root: &Path,
    expected_epoch: &str,
    operation: impl FnOnce(&QqClient) -> Result<T>,
) -> Result<T> {
    let _permission = permission_lock(root, false)?;
    let (epoch, client) = native_client(&Vault::open(root)?)?;
    if epoch != expected_epoch {
        return Err("QQ 连接或授权已更改，请重新确认操作。".into());
    }
    operation(&client)
}

pub(super) fn settings(root: &Path, vault: &Vault) -> Result<(bool, Value)> {
    let config = vault.load::<Config>(CONFIG)?;
    let installed = config.is_some() || vault.load::<bool>(INSTALLATION)?.is_some();
    let Some((_, config)) = config else {
        return Ok((installed, Value::Null));
    };
    let mut state = if config.enabled {
        "starting"
    } else {
        "disabled"
    }
    .to_owned();
    let mut detail = None;
    let mut updated_at = None;
    let mut targets = Vec::new();
    let mut recent_events = Vec::new();
    let mut last_private_event = None;
    let upload_revision =
        (config.enabled && config.verified_at.is_some()).then(|| config.epoch.to_string());
    let uploads = match upload_revision.as_deref() {
        Some(epoch) => match uploads::metadata(root, epoch) {
            Ok(files) => files,
            Err(_) => {
                detail = Some("无法读取本地 QQ 暂存素材。".into());
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    match Store::open(root).and_then(|store| {
        Ok((
            store.status(config.epoch)?,
            store.targets(&config.app_id)?,
            store.events(&config.app_id)?,
            store.last_private_event(&config.app_id, config.epoch)?,
        ))
    }) {
        Ok((status, seen, events, private_event)) => {
            targets = seen;
            recent_events = events;
            last_private_event = private_event;
            if config.enabled
                && let Some(current) = status
                && (current.state == "error" || now().saturating_sub(current.updated_at) <= 45)
            {
                state = current.state;
                detail = current.detail.or(detail);
                updated_at = Some(current.updated_at);
            }
        }
        Err(_) if config.enabled => {
            state = "error".into();
            detail = Some("无法读取本地 QQ 插件状态。".into());
        }
        Err(_) => {}
    }
    Ok((
        installed,
        json!({
            "app_id":config.app_id,"verified_at":config.verified_at,"enabled":config.enabled,
            "profile":config.profile,"model":config.model,"scopes":config.scopes,
            "subscriptions":config.subscriptions,"state":state,"detail":detail,
            "updated_at":updated_at,"targets":targets,"allow_images":config.allow_images,
            "event_intents":config.event_intents,"recent_events":recent_events,
            "upload_revision":upload_revision,"uploads":uploads,
            "private_replies":config.private_replies,"reply_state":config.reply_state(vault),
            "last_private_event":last_private_event,
        }),
    ))
}

pub(super) fn run(root: &Path, vault: &Vault, command: Command) -> Result<()> {
    if let Command::Verify = command {
        let (revision, mut config) = vault.get::<Config>(CONFIG)?;
        config.client()?.verify()?;
        let _edit = permission_lock(root, true)?;
        config.verified_at = Some(now());
        vault.update(CONFIG, &revision, &config)?;
        return Ok(());
    }

    let _edit = permission_lock(root, true)?;
    match command {
        Command::Install => vault.save(INSTALLATION, &true),
        Command::Remove => disconnect(root, vault, true),
        Command::Disconnect => {
            if vault.load::<Config>(CONFIG)?.is_some() {
                vault.save(INSTALLATION, &true)?;
            }
            disconnect(root, vault, false)
        }
        Command::Save(setup) => save(root, vault, setup),
        Command::SetEnabled(enabled) => {
            let Some((revision, mut config)) = vault.load::<Config>(CONFIG)? else {
                return if enabled {
                    Err("请先配置 QQ 机器人。".into())
                } else {
                    uploads::clear(root)
                };
            };
            if config.enabled != enabled {
                config.enabled = enabled;
                if enabled {
                    config.validate()?;
                }
                config.epoch = Uuid::new_v4();
                vault.update(CONFIG, &revision, &config)?;
                return uploads::clear(root);
            }
            if enabled {
                Ok(())
            } else {
                uploads::clear(root)
            }
        }
        Command::StageMedia {
            name,
            data,
            revision,
        } => {
            uploads::ensure_epoch(vault, &revision)?;
            uploads::stage(root, &revision, &name, &data)
        }
        Command::RemoveMedia { id } => {
            let revision = native_epoch(vault)?.ok_or("请先验证并启用 QQ 机器人。")?;
            uploads::remove(root, &revision, &id)
        }
        Command::Verify => unreachable!("handled before taking the edit lock"),
    }
}

fn disconnect(root: &Path, vault: &Vault, uninstall: bool) -> Result<()> {
    let previous = vault.load::<Config>(CONFIG)?;
    vault.remove_qq(uninstall)?;
    let archive = mailbox::clear(root);
    if let Some((_, config)) = previous
        && let Ok(store) = Store::open(root)
    {
        let _ = store.clear_discovery(&config.app_id);
    }
    uploads::clear(root)?;
    archive
}

fn save(root: &Path, vault: &Vault, setup: Setup) -> Result<()> {
    let Setup {
        app_id,
        secret,
        profile,
        model,
        scopes,
        subscriptions,
        private_replies,
        allow_images,
        event_intents,
    } = setup;
    let id = app_id.trim();
    if id.is_empty() || id.len() > 32 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("请输入数字 AppID。".into());
    }
    let previous = vault.load::<Config>(CONFIG)?;
    let same_app = previous
        .as_ref()
        .map(|(_, config)| config)
        .filter(|config| config.app_id == id);
    let secret = secret
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| same_app.map(|config| config.secret.as_str()))
        .ok_or("请输入 AppSecret。")?;
    if secret.len() > 1024 || secret.chars().any(char::is_control) {
        return Err("AppSecret 无效。".into());
    }
    let mut config = same_app.cloned().unwrap_or(Config {
        app_id: id.into(),
        secret: String::new(),
        verified_at: None,
        enabled: false,
        subscriptions: default_subscriptions(),
        scopes: Vec::new(),
        private_replies: PrivateReplies::All,
        profile: None,
        model: None,
        allow_images: false,
        event_intents: Vec::new(),
        epoch: Uuid::new_v4(),
    });
    if config.secret != secret {
        config.secret = secret.into();
        config.verified_at = None;
        config.enabled = false;
    }
    if profile.is_some() || model.is_some() || scopes.is_some() || subscriptions.is_some() {
        if profile.is_some() != model.is_some() {
            return Err("请选择有效的 QQ 模型服务和模型。".into());
        }
        config.profile = profile;
        config.model = model;
    }
    if let Some(mut subscriptions) = subscriptions {
        subscriptions.sort_by_key(|kind| kind.key());
        subscriptions.dedup();
        config.subscriptions = subscriptions;
    }
    if let Some(mut scopes) = scopes {
        if scopes.len() > 100 {
            return Err("最多配置 100 个 QQ 会话。".into());
        }
        for scope in &mut scopes {
            scope.id = scope.id.trim().to_owned();
        }
        scopes
            .sort_by(|left, right| (left.kind.key(), &left.id).cmp(&(right.kind.key(), &right.id)));
        scopes.dedup();
        config.scopes = scopes;
    }
    if let Some(allow_images) = allow_images {
        config.allow_images = allow_images;
    }
    if let Some(private_replies) = private_replies {
        config.private_replies = private_replies;
    }
    if let Some(mut intents) = event_intents {
        intents.sort_unstable();
        intents.dedup();
        config.event_intents = intents;
    }
    if config
        .scopes
        .iter()
        .any(|scope| !scope.valid() || !config.subscriptions.contains(&scope.kind))
    {
        return Err("QQ 会话 ID 无效，或未开启该会话类型的订阅。".into());
    }
    config.validate()?;
    let changed = same_app.is_none_or(|old| {
        old.secret != config.secret
            || old.subscriptions != config.subscriptions
            || old.scopes != config.scopes
            || old.profile != config.profile
            || old.model != config.model
            || old.private_replies != config.private_replies
            || old.allow_images != config.allow_images
            || old.event_intents != config.event_intents
    });
    if changed {
        config.epoch = Uuid::new_v4();
    }
    if same_app.is_none_or(|old| old.secret != config.secret) {
        mailbox::clear(root)?;
    } else if same_app.is_some_and(|old| {
        old.subscriptions != config.subscriptions
            || old.scopes != config.scopes
            || old.private_replies != config.private_replies
    }) {
        mailbox::clear_revoked(root, &config)?;
    }
    if let Some((revision, _)) = &previous {
        if changed {
            vault.update(CONFIG, revision, &config)?;
        }
    } else {
        vault.insert(CONFIG, &config)?;
    }
    if changed {
        uploads::clear(root)?;
    }
    Ok(())
}

pub(super) fn start(root: &Path, chats: ExternalChats) -> Result<()> {
    let root = root.to_path_buf();
    // A failed QQ connection must leave the ordinary desktop executor available.
    std::thread::Builder::new()
        .name("lunima-qq".into())
        .spawn(move || relay::run(&root, chats))?;
    Ok(())
}
