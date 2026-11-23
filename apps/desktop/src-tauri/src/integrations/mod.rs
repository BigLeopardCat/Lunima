mod agent;
mod gmail;
pub(crate) mod models;
mod qq;
#[cfg(test)]
mod tests;
mod vault;

use gmail::MailAccess;
use lunima_local::Result;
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

impl Provider {
    fn key(self) -> &'static str {
        match self {
            Self::Qq => "qq",
            Self::Gmail => "gmail",
        }
    }
}

#[derive(Default)]
pub struct Activities {
    qq: AtomicU64,
    gmail: AtomicU64,
}

impl Activities {
    fn counter(&self, provider: Provider) -> &AtomicU64 {
        match provider {
            Provider::Qq => &self.qq,
            Provider::Gmail => &self.gmail,
        }
    }
    fn start(&self, provider: Provider) -> impl Fn() -> Result<()> + '_ {
        let counter = self.counter(provider);
        let generation = counter.fetch_add(1, Ordering::SeqCst) + 1;
        move || {
            if counter.load(Ordering::SeqCst) == generation {
                Ok(())
            } else {
                Err("已停止。".into())
            }
        }
    }
    fn cancel(&self, provider: Provider) {
        self.counter(provider).fetch_add(1, Ordering::SeqCst);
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
        app_id: String,
        secret: String,
    },
    VerifyQq,
    TryQq {
        phrase: String,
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

fn status(vault: &Vault) -> Result<Value> {
    Ok(
        json!({"qq": qq::summary(vault)?, "gmail": gmail::summary(vault)?, "gmail_default_client": gmail::has_bundled_client(), "models":models::summaries(vault)?, "instructions":agent::load(vault)?}),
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
        Action::SaveQq { app_id, secret } => {
            activities.cancel(Provider::Qq);
            qq::save(&vault, &app_id, &secret)?;
        }
        Action::VerifyQq => qq::verify(&vault, &http()?)?,
        Action::TryQq { phrase } => {
            return qq::trial(&vault, &http()?, &phrase, activities.start(Provider::Qq));
        }
        Action::SaveGmail {
            client_json,
            access,
        } => {
            activities.cancel(Provider::Gmail);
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
            activities.start(Provider::Gmail),
        )?,
        Action::Inbox => return gmail::inbox(&vault, &http()?),
        Action::ModifyMessage { id, operation } => {
            return gmail::modify(&vault, &http()?, &id, operation);
        }
        Action::PreviewMail { to, subject, body } => {
            return gmail::preview(&vault, &to, &subject, &body);
        }
        Action::SendMail { preview } => return gmail::send(&vault, &http()?, &preview),
        Action::Cancel { provider } => {
            activities.cancel(provider);
            if matches!(provider, Provider::Gmail) {
                vault.remove("gmail_consent")?;
            }
        }
        Action::Disconnect { provider } => {
            activities.cancel(provider);
            if matches!(provider, Provider::Gmail) {
                vault.remove("gmail_consent")?;
            }
            vault.remove(provider.key())?;
            if matches!(provider, Provider::Gmail) {
                vault.remove("mail_preview")?;
            }
        }
    }
    status(&vault)
}
