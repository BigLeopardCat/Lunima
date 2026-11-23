mod agent;
mod gmail;
pub(crate) mod models;
pub(crate) mod qq;
#[cfg(test)]
mod tests;
mod vault;

use gmail::MailAccess;
use lunima_local::{
    Result,
    diagnostics::{Domain, Event},
};
use reqwest::blocking::{Client, RequestBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use vault::Vault;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Qq,
    Gmail,
}

#[derive(Default)]
pub struct Activities {
    gmail: AtomicU64,
}

impl Activities {
    fn start(&self) -> impl Fn() -> Result<()> + '_ {
        let counter = &self.gmail;
        let generation = counter.fetch_add(1, Ordering::SeqCst) + 1;
        move || {
            if counter.load(Ordering::SeqCst) == generation {
                Ok(())
            } else {
                Err("已停止。".into())
            }
        }
    }
    fn cancel(&self) {
        self.gmail.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Status,
    SaveInstructions {
        text: String,
        previous: Option<String>,
    },
    SaveModel {
        id: Option<String>,
        name: String,
        base_url: String,
        api_key: Option<String>,
        models: Option<Vec<String>>,
    },
    RemoveModel {
        id: String,
    },
    DiscoverModels {
        id: String,
    },
    SaveQq {
        #[serde(flatten)]
        setup: qq::Setup,
    },
    InstallQq,
    RemoveQq,
    VerifyQq,
    SetQqEnabled {
        enabled: bool,
    },
    StageQqMedia {
        name: String,
        data: String,
        revision: String,
    },
    RemoveQqMedia {
        id: String,
    },
    SaveGmail {
        client_json: Option<String>,
        access: MailAccess,
    },
    AuthorizeGmail {
        client_json: Option<String>,
        access: Option<MailAccess>,
    },
    Inbox,
    ModifyMessage {
        id: String,
        operation: gmail::MailChange,
    },
    PreviewMail {
        to: String,
        subject: String,
        body: String,
    },
    SendMail {
        preview: String,
    },
    Cancel {
        provider: Provider,
    },
    Disconnect {
        provider: Provider,
    },
}

impl Action {
    pub(crate) fn diagnostic(&self) -> Option<(Domain, Event, &'static str)> {
        let result = match self {
            Self::Status => return None,
            Self::SaveInstructions { .. } => {
                (Domain::Desktop, Event::SettingsChanged, "instructions.save")
            }
            Self::SaveModel { .. } => (Domain::Model, Event::SettingsChanged, "model.save"),
            Self::RemoveModel { .. } => (Domain::Model, Event::SettingsChanged, "model.remove"),
            Self::DiscoverModels { .. } => {
                (Domain::Model, Event::SettingsChanged, "model.discover")
            }
            Self::SaveQq { .. } => (Domain::Qq, Event::QqConfiguration, "qq.save"),
            Self::InstallQq => (Domain::Qq, Event::QqConfiguration, "qq.install"),
            Self::RemoveQq => (Domain::Qq, Event::QqConfiguration, "qq.remove"),
            Self::VerifyQq => (Domain::Qq, Event::QqConfiguration, "qq.verify"),
            Self::SetQqEnabled { enabled: true } => {
                (Domain::Qq, Event::QqConfiguration, "qq.enable")
            }
            Self::SetQqEnabled { enabled: false } => {
                (Domain::Qq, Event::QqConfiguration, "qq.disable")
            }
            Self::StageQqMedia { .. } => (Domain::Qq, Event::QqConfiguration, "media.stage"),
            Self::RemoveQqMedia { .. } => (Domain::Qq, Event::QqConfiguration, "media.remove"),
            Self::Cancel {
                provider: Provider::Qq,
            } => (Domain::Qq, Event::QqConfiguration, "qq.disable"),
            Self::Disconnect {
                provider: Provider::Qq,
            } => (Domain::Qq, Event::QqConfiguration, "qq.disconnect"),
            mail => (
                Domain::Gmail,
                Event::GmailResult,
                match mail {
                    Self::SaveGmail { .. } => "gmail.save",
                    Self::AuthorizeGmail { .. } => "gmail.authorize",
                    Self::Inbox => "gmail.inbox",
                    Self::ModifyMessage { .. } => "gmail.modify",
                    Self::PreviewMail { .. } => "gmail.preview",
                    Self::SendMail { .. } => "gmail.send",
                    Self::Cancel { .. } => "gmail.cancel",
                    Self::Disconnect { .. } => "gmail.disconnect",
                    _ => unreachable!("all other integrations were classified"),
                },
            ),
        };
        Some(result)
    }
}

fn http() -> Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(15))
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

fn json_response(call: RequestBuilder, service: &str) -> Result<Value> {
    let response = call
        .send()
        .map_err(|e| format!("{service} 网络请求失败：{}", e.without_url()))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{service} 返回 HTTP {}。", status.as_u16()).into());
    }
    Ok(response.json()?)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn status(root: &Path, vault: &Vault) -> Result<Value> {
    let (qq_installed, qq) = qq::settings(root, vault)?;
    Ok(
        json!({"qq_available": cfg!(feature = "qq-plugin"), "qq_installed": qq_installed, "qq": qq, "gmail": gmail::summary(vault)?, "gmail_default_client": gmail::has_bundled_client(), "models":models::summaries(vault)?, "instructions":agent::load(vault)?}),
    )
}

pub fn run(root: &Path, activities: &Activities, action: Action) -> Result<Value> {
    let vault = Vault::open(root)?;
    match action {
        Action::Status => {}
        Action::SaveInstructions { text, previous } => {
            agent::save(&vault, &text, previous.as_deref())?
        }
        Action::SaveModel {
            id,
            name,
            base_url,
            api_key,
            models,
        } => {
            models::save(&vault, id.as_deref(), &name, &base_url, api_key, models)?;
        }
        Action::RemoveModel { id } => vault.remove(&models::storage_key(&id)?)?,
        Action::DiscoverModels { id } => return models::discover(&vault, &http()?, &id),
        Action::SaveQq { setup } => qq::run(root, &vault, qq::Command::Save(setup))?,
        Action::InstallQq => qq::run(root, &vault, qq::Command::Install)?,
        Action::RemoveQq => qq::run(root, &vault, qq::Command::Remove)?,
        Action::VerifyQq => qq::run(root, &vault, qq::Command::Verify)?,
        Action::SetQqEnabled { enabled } => {
            qq::run(root, &vault, qq::Command::SetEnabled(enabled))?
        }
        Action::StageQqMedia {
            name,
            data,
            revision,
        } => qq::run(
            root,
            &vault,
            qq::Command::StageMedia {
                name,
                data,
                revision,
            },
        )?,
        Action::RemoveQqMedia { id } => qq::run(root, &vault, qq::Command::RemoveMedia { id })?,
        Action::SaveGmail {
            client_json,
            access,
        } => {
            activities.cancel();
            vault.remove("gmail_consent")?;
            gmail::save(&vault, client_json.as_deref(), access)?;
        }
        Action::AuthorizeGmail {
            client_json,
            access,
        } => gmail::authorize(
            &vault,
            &http()?,
            client_json.as_deref(),
            access,
            activities.start(),
        )?,
        Action::Inbox => return gmail::inbox(&vault, &http()?),
        Action::ModifyMessage { id, operation } => {
            return gmail::modify(&vault, &http()?, &id, operation);
        }
        Action::PreviewMail { to, subject, body } => {
            return gmail::preview(&vault, &to, &subject, &body);
        }
        Action::SendMail { preview } => return gmail::send(&vault, &http()?, &preview),
        Action::Cancel { provider } => match provider {
            Provider::Qq => qq::run(root, &vault, qq::Command::SetEnabled(false))?,
            Provider::Gmail => {
                activities.cancel();
                vault.remove("gmail_consent")?;
            }
        },
        Action::Disconnect { provider } => match provider {
            Provider::Qq => qq::run(root, &vault, qq::Command::Disconnect)?,
            Provider::Gmail => {
                activities.cancel();
                vault.remove("gmail_consent")?;
                vault.remove("gmail")?;
                vault.remove("mail_preview")?;
            }
        },
    }
    status(root, &vault)
}
