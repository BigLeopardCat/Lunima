mod client;
mod oauth;

use super::{Vault, json_response, now};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use lunima_local::Result;
use mail_builder::MessageBuilder;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

const MAIL: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const TOKEN: &str = "https://oauth2.googleapis.com/token";
const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.";
const BUNDLED_CLIENT: &str = include_str!(concat!(env!("OUT_DIR"), "/gmail-client.json"));
pub(super) fn has_bundled_client() -> bool {
    !BUNDLED_CLIENT.is_empty()
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mailbox {
    None,
    Read,
    Manage,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MailAccess {
    mailbox: Mailbox,
    send: bool,
}

impl MailAccess {
    fn scopes(self) -> Vec<String> {
        let mut scopes = vec!["openid".into(), "email".into()];
        match self.mailbox {
            Mailbox::Read => scopes.push(format!("{GMAIL_SCOPE}readonly")),
            Mailbox::Manage => scopes.push(format!("{GMAIL_SCOPE}modify")),
            Mailbox::None => {}
        }
        if self.send && self.mailbox != Mailbox::Manage {
            scopes.push(format!("{GMAIL_SCOPE}send"));
        }
        scopes
    }
}

#[derive(Serialize, Deserialize)]
struct Tokens {
    bearer: String,
    refresh: String,
    expires_at: u64,
}
#[derive(Serialize, Deserialize)]
struct Config {
    client_id: String,
    client_secret: String,
    access: MailAccess,
    binding: String,
    email: Option<String>,
    tokens: Option<Tokens>,
}

pub(super) fn summary(vault: &Vault) -> Result<Value> {
    Ok(vault.load::<Config>("gmail")?.map(|(_, c)| json!({
        "client_id":c.client_id, "access":c.access, "email":c.email, "authorized":c.tokens.is_some()
    })).unwrap_or(Value::Null))
}

fn candidate(previous: Option<&Config>, file: Option<&str>, access: MailAccess) -> Result<Config> {
    if access.mailbox == Mailbox::None && !access.send {
        return Err("请至少选择一项 Gmail 能力。".into());
    }
    let client = if let Some(raw) = file {
        client::parse(raw)?
    } else if let Some(c) = previous {
        client::DesktopClient {
            client_id: c.client_id.clone(),
            client_secret: c.client_secret.clone(),
        }
    } else if has_bundled_client() {
        serde_json::from_str(BUNDLED_CLIENT)?
    } else {
        return Err("此构建尚未配置 Lunima 的 Google 客户端，可选用自己的桌面应用客户端。".into());
    };
    Ok(Config {
        client_id: client.client_id,
        client_secret: client.client_secret,
        access,
        binding: Uuid::new_v4().to_string(),
        email: None,
        tokens: None,
    })
}

pub(super) fn save(vault: &Vault, file: Option<&str>, access: MailAccess) -> Result<()> {
    let previous = vault.load::<Config>("gmail")?;
    let next = candidate(previous.as_ref().map(|(_, c)| c), file, access)?;
    if let Some((revision, c)) = previous {
        if c.client_id != next.client_id
            || c.client_secret != next.client_secret
            || c.access != access
        {
            vault.update("gmail", &revision, &next)?;
        }
    } else {
        vault.insert("gmail", &next)?;
    }
    Ok(())
}

pub(super) use oauth::authorize;

fn authorized(
    vault: &Vault,
    http: &Client,
    allowed: impl Fn(MailAccess) -> bool,
) -> Result<(String, Config)> {
    let (revision, mut c) = vault.get::<Config>("gmail")?;
    if !allowed(c.access) {
        return Err("当前连接未启用这项 Gmail 能力。".into());
    }
    let tokens = c.tokens.as_mut().ok_or("请先在系统浏览器授权 Gmail。")?;
    if tokens.expires_at > now() + 60 {
        return Ok((revision, c));
    }
    let result = json_response(
        http.post(TOKEN).form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &tokens.refresh),
            ("client_id", &c.client_id),
            ("client_secret", &c.client_secret),
        ]),
        "Google 刷新授权",
    )?;
    tokens.bearer = required(&result, "access_token")?.into();
    if let Some(refresh) = result["refresh_token"].as_str().filter(|s| !s.is_empty()) {
        tokens.refresh = refresh.into();
    }
    tokens.expires_at = now() + result["expires_in"].as_u64().unwrap_or(0);
    let next = vault.update("gmail", &revision, &c)?;
    Ok((next, c))
}

fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Google 响应缺少 {key}。").into())
}

pub(super) fn inbox(vault: &Vault, http: &Client) -> Result<Value> {
    let (_, c) = authorized(vault, http, |a| a.mailbox != Mailbox::None)?;
    let bearer = &c.tokens.as_ref().unwrap().bearer;
    let ids = json_response(
        http.get(format!("{MAIL}/messages"))
            .bearer_auth(bearer)
            .query(&[("labelIds", "INBOX"), ("maxResults", "5")]),
        "Gmail 收件箱",
    )?;
    let mut messages = Vec::new();
    for item in ids["messages"].as_array().into_iter().flatten() {
        let id = required(item, "id")?;
        let msg = json_response(
            http.get(message_url(id)?).bearer_auth(bearer).query(&[
                ("format", "metadata"),
                ("metadataHeaders", "From"),
                ("metadataHeaders", "Subject"),
            ]),
            "Gmail 邮件",
        )?;
        let header = |name: &str| {
            msg["payload"]["headers"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|h| {
                    h["name"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(name))
                })
                .and_then(|h| h["value"].as_str())
                .unwrap_or("")
        };
        let unread = msg["labelIds"]
            .as_array()
            .is_some_and(|labels| labels.iter().any(|s| s == "UNREAD"));
        messages.push(
            json!({"id":id,"from":header("From"),"subject":header("Subject"),"unread":unread}),
        );
    }
    Ok(json!({"messages":messages}))
}

fn message_url(id: &str) -> Result<String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("邮件编号无效。".into());
    }
    Ok(format!("{MAIL}/messages/{id}"))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailChange {
    Archive,
    Read,
}

pub(super) fn modify(vault: &Vault, http: &Client, id: &str, op: MailChange) -> Result<Value> {
    let (_, c) = authorized(vault, http, |a| a.mailbox == Mailbox::Manage)?;
    let label = match op {
        MailChange::Archive => "INBOX",
        MailChange::Read => "UNREAD",
    };
    let result = json_response(
        http.post(format!("{}/modify", message_url(id)?))
            .bearer_auth(&c.tokens.unwrap().bearer)
            .json(&json!({"removeLabelIds":[label]})),
        "Gmail 整理邮件",
    )?;
    if result["id"] != id {
        return Err("Gmail 未返回对应的邮件回执。".into());
    }
    Ok(json!({"id":id}))
}

#[derive(Serialize, Deserialize)]
struct Draft {
    id: String,
    binding: String,
    to: String,
    subject: String,
    body: String,
}

fn single_address(to: &str) -> bool {
    let Some((local, domain)) = to.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && local.len() <= 64
        && to.len() <= 254
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+-/=?^_\x60{|}~".contains(&b))
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub(super) fn preview(vault: &Vault, to: &str, subject: &str, body: &str) -> Result<Value> {
    let (_, c) = vault.get::<Config>("gmail")?;
    if !c.access.send || c.tokens.is_none() {
        return Err("请先启用并授权 Gmail 代发。".into());
    }
    if !single_address(to.trim())
        || subject.trim().is_empty()
        || subject.chars().any(char::is_control)
        || body.trim().is_empty()
    {
        return Err("请填写一个收件邮箱、单行主题和正文。".into());
    }
    let draft = Draft {
        id: Uuid::new_v4().to_string(),
        binding: c.binding,
        to: to.trim().into(),
        subject: subject.into(),
        body: body.into(),
    };
    vault.save("mail_preview", &draft)?;
    Ok(
        json!({"id":draft.id,"from":c.email,"to":draft.to,"subject":draft.subject,"body":draft.body}),
    )
}

pub(super) fn send(vault: &Vault, http: &Client, id: &str) -> Result<Value> {
    send_to(vault, http, id, &format!("{MAIL}/messages/send"))
}

fn send_to(vault: &Vault, http: &Client, id: &str, endpoint: &str) -> Result<Value> {
    let (account_revision, c) = authorized(vault, http, |a| a.send)?;
    let (preview_revision, draft) = vault.get::<Draft>("mail_preview")?;
    if draft.id != id || draft.binding != c.binding {
        return Err("账号或预览已改变，请重新核对邮件。".into());
    }
    let from = c.email.as_deref().ok_or("缺少已认证的发件邮箱。")?;
    let raw = MessageBuilder::new()
        .from(from)
        .to(draft.to.as_str())
        .subject(draft.subject.as_str())
        .message_id(format!("{}@lunima.local", draft.id))
        .text_body(draft.body.as_str())
        .write_to_vec()?;
    vault.claim_preview(&preview_revision, &account_revision)?;
    let result = json_response(
        http.post(endpoint)
            .bearer_auth(&c.tokens.unwrap().bearer)
            .json(&json!({"raw":URL_SAFE_NO_PAD.encode(raw)})),
        "Gmail 发送",
    )
    .map_err(|e| format!("{e} 请先在 Gmail 的「已发送」中核对，本次预览已关闭。"))?;
    Ok(json!({"id":required(&result,"id")?}))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn only_the_current_approved_preview_can_send_once() -> Result<()> {
        let root = tempfile::tempdir()?;
        let vault = Vault::open(root.path())?;
        let http = super::super::http()?;
        let mut config = Config {
            client_id: "local".into(),
            client_secret: "test".into(),
            binding: "account1".into(),
            access: MailAccess {
                mailbox: Mailbox::Manage,
                send: false,
            },
            email: Some("owner@example.org".into()),
            tokens: Some(Tokens {
                bearer: "test-bearer".into(),
                refresh: "test-refresh".into(),
                expires_at: now() + 3600,
            }),
        };
        vault.save("gmail", &config)?;
        assert!(preview(&vault, "friend@example.org", "Hello", "Body").is_err());
        config.access.send = true;
        vault.save("gmail", &config)?;
        assert!(preview(&vault, "one@example.org,two@example.org", "Hello", "Body").is_err());
        assert!(preview(&vault, "one@example.org", "Hello\r\nBcc: x", "Body").is_err());
        let preview_id = |body| -> Result<String> {
            Ok(preview(&vault, "friend@example.org", "Hello", body)?["id"]
                .as_str()
                .unwrap()
                .into())
        };
        let old = preview_id("Old")?;
        let current = preview_id("Message after edit")?;
        let (server, received) = super::super::tests::service(r#"{"id":"receipt-42"}"#);
        let endpoint = format!("{server}/gmail/v1/users/me/messages/send");
        assert!(send_to(&vault, &http, &old, &endpoint).is_err());
        let result = send_to(&vault, &http, &current, &endpoint)?;
        assert_eq!(result["id"], "receipt-42");
        assert!(send_to(&vault, &http, &current, &endpoint).is_err());
        let (path, auth, body) = received.join().unwrap();
        assert_eq!(path, "POST /gmail/v1/users/me/messages/send HTTP/1.1");
        assert_eq!(auth, "Bearer test-bearer");
        let bytes = URL_SAFE_NO_PAD.decode(body["raw"].as_str().unwrap())?;
        let mime = String::from_utf8(bytes)?;
        for value in [
            "friend@example.org",
            "owner@example.org",
            "Hello",
            "Message after edit",
        ] {
            assert!(mime.contains(value), "missing {value}");
        }
        let old_account = preview_id("Prior account")?;
        config.binding = "account2".into();
        vault.save("gmail", &config)?;
        assert!(send_to(&vault, &http, &old_account, &endpoint).is_err());
        Ok(())
    }
}
