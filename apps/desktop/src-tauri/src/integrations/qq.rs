use super::Vault;
use lunima_local::{Result, executor::ExternalChats};
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

#[cfg(feature = "qq-plugin")]
pub(crate) mod actions;
#[cfg(feature = "qq-plugin")]
mod plugin;
#[cfg(feature = "qq-plugin")]
pub(super) use plugin::channel_instructions;

#[derive(Deserialize)]
pub struct Setup {
    pub app_id: String,
    pub secret: Option<String>,
    pub profile: Option<String>,
    pub model: Option<String>,
    pub reply_style: Option<String>,
    pub notify_owner: Option<bool>,
    pub scopes: Option<Vec<Scope>>,
    pub subscriptions: Option<Vec<Kind>>,
    pub all_group_mentions: Option<bool>,
    pub private_replies: Option<PrivateReplies>,
    pub allow_images: Option<bool>,
    pub event_intents: Option<Vec<EventKind>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivateReplies {
    All,
    #[default]
    Selected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    C2c,
    Group,
    Channel,
    GuildDirect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Guilds,
    GuildMembers,
    GuildMessages,
    GuildReactions,
    MessageAudit,
    Forums,
    Audio,
    Interaction,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct Scope {
    pub kind: Kind,
    pub id: String,
}

pub(super) enum Command {
    Install,
    Remove,
    Save(Setup),
    Verify,
    SetEnabled(bool),
    Disconnect,
    StageMedia {
        name: String,
        data: String,
        revision: String,
    },
    RemoveMedia {
        id: String,
    },
}

pub(super) fn defaults() -> Value {
    #[cfg(feature = "qq-plugin")]
    return serde_json::json!({ "reply_style": plugin::DEFAULT_REPLY_STYLE, "notify_owner": false });
    #[cfg(not(feature = "qq-plugin"))]
    Value::Null
}

pub(super) fn settings(root: &Path, vault: &Vault) -> Result<(bool, Value)> {
    #[cfg(feature = "qq-plugin")]
    return plugin::settings(root, vault);
    #[cfg(not(feature = "qq-plugin"))]
    {
        let _ = (root, vault);
        Ok((false, Value::Null))
    }
}

pub(super) fn run(root: &Path, vault: &Vault, command: Command) -> Result<()> {
    #[cfg(feature = "qq-plugin")]
    return plugin::run(root, vault, command);
    #[cfg(not(feature = "qq-plugin"))]
    {
        // Preserve the local command schema across builds without loading the plugin.
        let _ = (root, vault);
        match command {
            Command::Save(Setup {
                app_id,
                secret,
                profile,
                model,
                reply_style,
                notify_owner,
                scopes,
                subscriptions,
                all_group_mentions,
                private_replies,
                allow_images,
                event_intents,
            }) => {
                let _ = (
                    app_id,
                    secret,
                    profile,
                    model,
                    reply_style,
                    notify_owner,
                    scopes,
                    subscriptions,
                    all_group_mentions,
                    private_replies,
                    allow_images,
                    event_intents,
                );
            }
            Command::SetEnabled(enabled) => {
                let _ = enabled;
            }
            Command::StageMedia {
                name,
                data,
                revision,
            } => {
                let _ = (name, data, revision);
            }
            Command::RemoveMedia { id } => {
                let _ = id;
            }
            _ => {}
        }
        Err("此版本未包含 QQ 机器人插件。".into())
    }
}

pub(crate) fn start(root: &Path, chats: ExternalChats) -> Result<()> {
    #[cfg(feature = "qq-plugin")]
    return plugin::start(root, chats);
    #[cfg(not(feature = "qq-plugin"))]
    {
        let _ = (root, chats);
        Ok(())
    }
}
