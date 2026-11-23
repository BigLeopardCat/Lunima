use super::vault::Vault;
use base64::{Engine, engine::general_purpose::STANDARD};
use lunima_local::{
    Result,
    chat::{Attachment, ChatProvider, Message, MessageAttachments, Rejected, Selection},
};
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{borrow::Cow, collections::HashSet, io::Read, path::PathBuf, time::Duration};
use url::{Host, Url};
use uuid::Uuid;

#[cfg(all(test, windows))]
mod attachment_test;

#[derive(Serialize, Deserialize)]
struct Profile {
    name: String,
    base_url: String,
    key: String,
    models: Vec<String>,
}

pub(super) fn storage_key(id: &str) -> Result<String> {
    Ok(format!("model.{}", Uuid::parse_str(id)?))
}

fn base_url(value: &str) -> Result<(String, bool)> {
    let mut url = Url::parse(value.trim()).map_err(|_| "请输入有效的 API 基础地址。")?;
    let local = match url.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if url.host().is_none()
        || !(url.scheme() == "https" || (url.scheme() == "http" && local))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "远端 API 需要 HTTPS。本机服务可用 HTTP，地址中不能包含凭据、查询或片段。".into(),
        );
    }
    url.path_segments_mut()
        .map_err(|_| "无效的 API 路径。")?
        .pop_if_empty()
        .push("");
    Ok((url.into(), local))
}

fn model_list(items: Vec<String>) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut list = Vec::new();
    for item in items {
        let id = item.trim();
        if id.is_empty() {
            continue;
        }
        if id.len() > 256 || id.chars().any(char::is_control) {
            return Err("模型 ID 无效。".into());
        }
        if seen.insert(id.to_owned()) {
            list.push(id.to_owned());
        }
        if list.len() > 512 {
            return Err("一个服务最多可配置 512 个模型。".into());
        }
    }
    Ok(list)
}

pub(super) fn save(
    vault: &Vault,
    id: Option<&str>,
    name: &str,
    base: &str,
    key: Option<String>,
    models: Option<Vec<String>>,
) -> Result<()> {
    let name = name.trim();
    if name.is_empty() || name.len() > 120 {
        return Err("请输入服务名称（最多 120 字节）。".into());
    }
    let (base_url, local) = base_url(base)?;
    let storage = storage_key(
        &id.map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
    )?;
    let previous = if id.is_some() {
        Some(vault.get::<Profile>(&storage)?)
    } else {
        None
    };
    if previous
        .as_ref()
        .is_some_and(|(_, p)| p.base_url != base_url)
    {
        return Err("更换 API 地址请添加新服务，并为它单独配置密钥。".into());
    }
    let key = key
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| previous.as_ref().map(|(_, p)| p.key.clone()))
        .unwrap_or_default();
    if key.len() > 8192
        || key.bytes().any(|c| !(33..=126).contains(&c))
        || (!local && key.is_empty())
    {
        return Err("请输入有效的 API Key。本机服务可留空。".into());
    }
    let mut profile = Profile {
        name: name.into(),
        base_url,
        key,
        models: Vec::new(),
    };
    profile.models = match models {
        Some(ids) => model_list(ids)?,
        None => {
            let ids = fetch_models(&profile, &super::http()?)?;
            if ids.is_empty() {
                return Err("服务未返回可用模型，可选择手动填写。".into());
            }
            ids
        }
    };
    if let Some((revision, _)) = previous {
        vault.update(&storage, &revision, &profile)?;
    } else {
        vault.save(&storage, &profile)?;
    }
    Ok(())
}

pub(super) fn summaries(vault: &Vault) -> Result<Vec<Value>> {
    let mut profiles = Vec::new();
    for id in vault.model_ids()? {
        if let Some((_, p)) = vault.load::<Profile>(&storage_key(&id)?)? {
            profiles.push(json!({"id":id, "name":p.name, "base_url":p.base_url, "models":p.models, "has_key":!p.key.is_empty()}));
        }
    }
    Ok(profiles)
}

impl Profile {
    fn request(
        &self,
        http: &Client,
        method: reqwest::Method,
        path: &str,
        conversation: Option<&str>,
    ) -> Result<RequestBuilder> {
        let mut base = Url::parse(&self.base_url)?;
        if base
            .path()
            .trim_end_matches('/')
            .ends_with("/chat/completions")
        {
            base.path_segments_mut()
                .map_err(|_| "无效的 API 路径。")?
                .pop_if_empty()
                .pop()
                .pop()
                .push("");
        }
        let go = base.origin().ascii_serialization() == "https://opencode.ai"
            && matches!(
                base.path().trim_end_matches('/'),
                "/zen/go"
                    | "/zen/go/v1"
                    | "/inference/go"
                    | "/inference/go/v1"
                    | "/inference/go/openai/v1"
            );
        if go {
            base.set_path(if path == "models" {
                "/inference/go/v1/"
            } else {
                "/inference/go/openai/v1/"
            });
        }
        let mut call = http.request(method, base.join(path)?).header(
            reqwest::header::USER_AGENT,
            concat!("Lunima/", env!("CARGO_PKG_VERSION")),
        );
        if go && let Some(id) = conversation {
            call = call.header("x-opencode-session", id);
        }
        Ok(if self.key.is_empty() {
            call
        } else {
            call.bearer_auth(&self.key)
        })
    }
}

fn json_body(response: Response) -> Result<Value> {
    let mut bytes = Vec::new();
    response.take(1_048_577).read_to_end(&mut bytes)?;
    if bytes.len() > 1_048_576 {
        return Err("服务响应超过 1 MiB。".into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) fn discover(vault: &Vault, http: &Client, id: &str) -> Result<Value> {
    let (_, p) = vault.get::<Profile>(&storage_key(id)?)?;
    Ok(json!({"models":fetch_models(&p, http)?}))
}

fn fetch_models(p: &Profile, http: &Client) -> Result<Vec<String>> {
    let response = p
        .request(http, reqwest::Method::GET, "models", None)?
        .send()
        .map_err(|e| e.without_url())?;
    if !response.status().is_success() {
        return Err(format!(
            "获取模型列表失败，HTTP {}。可手动填写模型 ID。",
            response.status().as_u16()
        )
        .into());
    }
    let json = json_body(response)?;
    let items = json["data"]
        .as_array()
        .ok_or("服务未返回模型列表。")?
        .iter()
        .filter_map(|m| m["id"].as_str().map(str::to_owned))
        .collect();
    model_list(items)
}

pub(crate) struct Provider {
    root: PathBuf,
    http: Client,
}

impl Provider {
    pub(crate) fn new(root: PathBuf) -> Result<Self> {
        Ok(Self {
            root,
            http: Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(120))
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()?,
        })
    }
}

fn selected_profile(vault: &Vault, selection: &Selection) -> Result<Profile> {
    let profile = vault
        .get::<Profile>(&storage_key(&selection.profile)?)
        .map_err(|_| Rejected("此模型服务尚未配置或已移除，请在设置中配置模型 API。".into()))?
        .1;
    if !profile.models.contains(&selection.model) {
        return Err(Rejected("该模型已从服务配置中移除，请在设置中选择可用模型。".into()).into());
    }
    Ok(profile)
}

pub(super) fn validate_configured_selection(vault: &Vault, selection: &Selection) -> Result<()> {
    selection.grant()?;
    selected_profile(vault, selection).map(|_| ())
}

impl ChatProvider for Provider {
    fn validate_selection(&self, selection: &Selection) -> Result<()> {
        validate_configured_selection(&Vault::open(&self.root)?, selection)
    }

    fn complete(&self, selection: &Selection, messages: &[Message]) -> Result<String> {
        self.complete_in_conversation(&Uuid::new_v4().to_string(), selection, messages)
    }

    fn supports_attachments(&self) -> bool {
        true
    }

    fn complete_in_conversation(
        &self,
        conversation: &str,
        selection: &Selection,
        messages: &[Message],
    ) -> Result<String> {
        self.reply(conversation, selection, messages, &[], None)
    }

    fn complete_with_progress(
        &self,
        conversation: &str,
        selection: &Selection,
        messages: &[Message],
        progress: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<String> {
        self.reply(conversation, selection, messages, &[], Some(progress))
    }

    fn complete_with_attachments(
        &self,
        conversation: &str,
        selection: &Selection,
        messages: &[Message],
        attachments: &[MessageAttachments],
        progress: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<String> {
        self.reply(
            conversation,
            selection,
            messages,
            attachments,
            Some(progress),
        )
    }
}

#[derive(Serialize)]
struct WireMessage<'a> {
    role: &'static str,
    content: Content<'a>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Content<'a> {
    Text(Cow<'a, str>),
    Parts(Vec<Part<'a>>),
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part<'a> {
    Text { text: Cow<'a, str> },
    ImageUrl { image_url: ImageUrl },
}

#[derive(Serialize)]
struct ImageUrl {
    url: String,
}

fn excerpt(name: &str, text: &str, truncated: bool) -> String {
    let limit = if truncated {
        "\n（附件提取内容已截断。）"
    } else {
        ""
    };
    format!("附件：{name}\n{text}{limit}")
}

fn wire_content<'a>(user_text: &'a str, attachments: &[Attachment]) -> Content<'a> {
    if attachments.is_empty() {
        return Content::Text(user_text.into());
    }
    if attachments
        .iter()
        .all(|file| matches!(file, Attachment::Text { .. }))
    {
        let mut content = user_text.to_owned();
        for file in attachments {
            if let Attachment::Text {
                name,
                text,
                truncated,
            } = file
            {
                content.push_str("\n\n");
                content.push_str(&excerpt(name, text, *truncated));
            }
        }
        return Content::Text(content.into());
    }
    let mut parts = vec![Part::Text {
        text: user_text.into(),
    }];
    for file in attachments {
        match file {
            Attachment::Text {
                name,
                text,
                truncated,
            } => parts.push(Part::Text {
                text: excerpt(name, text, *truncated).into(),
            }),
            Attachment::Image {
                name,
                media_type,
                bytes,
            } => {
                parts.push(Part::Text {
                    text: format!("附件图片：{name}").into(),
                });
                parts.push(Part::ImageUrl {
                    image_url: ImageUrl {
                        url: format!("data:{media_type};base64,{}", STANDARD.encode(bytes)),
                    },
                });
            }
        }
    }
    Content::Parts(parts)
}

#[derive(Serialize)]
struct Completion<'a> {
    model: &'a str,
    messages: Vec<WireMessage<'a>>,
    stream: bool,
}

type Progress<'a> = &'a mut dyn FnMut(&str) -> Result<()>;
impl Provider {
    fn reply(
        &self,
        conversation: &str,
        selection: &Selection,
        messages: &[Message],
        attachments: &[MessageAttachments],
        progress: Option<Progress<'_>>,
    ) -> Result<String> {
        let vault = Vault::open(&self.root)?;
        let profile = selected_profile(&vault, selection)?;
        let mut attached = attachments.iter().peekable();
        let mut payload = Completion {
            model: &selection.model,
            messages: messages
                .iter()
                .enumerate()
                .map(|(index, message)| {
                    let items = attached
                        .next_if(|entry| entry.index == index)
                        .map_or(&[][..], |entry| entry.items.as_slice());
                    WireMessage {
                        role: message.role,
                        content: wire_content(&message.content, items),
                    }
                })
                .collect(),
            stream: progress.is_some(),
        };
        if attached.next().is_some() {
            return Err(Rejected("附件与当前模型消息不匹配。".into()).into());
        }
        let instructions = super::agent::load(&vault)?.effective();
        if !instructions.is_empty() {
            // Preserve the provider's single leading system message and the original file indices.
            if let Some(WireMessage {
                role: "system",
                content: Content::Text(existing),
            }) = payload.messages.first_mut()
            {
                *existing = format!("{instructions}\n\n{existing}").into();
            } else {
                payload.messages.insert(
                    0,
                    WireMessage {
                        role: "system",
                        content: Content::Text(instructions.into()),
                    },
                );
            }
        }
        let response = profile
            .request(
                &self.http,
                reqwest::Method::POST,
                "chat/completions",
                Some(conversation),
            )?
            .json(&payload)
            .send()
            .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> {
                if e.is_connect() {
                    Rejected("无法连接模型 API，请检查地址及服务状态。".into()).into()
                } else {
                    e.without_url().into()
                }
            })?;
        let status = response.status();
        if !status.is_success() {
            let mut reason = format!("模型服务返回 HTTP {}", status.as_u16());
            if let Ok(body) = json_body(response)
                && let Some(message) = body["error"]["message"]
                    .as_str()
                    .or(body["message"].as_str())
                    .or(body["error"].as_str())
            {
                let mut detail = message.to_owned();
                let lower = detail.to_ascii_lowercase();
                if progress.is_some()
                    && matches!(status.as_u16(), 400 | 422)
                    && lower.contains("stream")
                    && [
                        "unsupported",
                        "not supported",
                        "does not support",
                        "must be false",
                    ]
                    .iter()
                    .any(|s| lower.contains(s))
                {
                    return self.reply(conversation, selection, messages, attachments, None);
                }
                if !profile.key.is_empty() {
                    detail = detail.replace(&profile.key, "[已隐藏]");
                }
                let detail: String = detail
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(320)
                    .collect();
                if attachments.is_empty() && !detail.trim().is_empty() {
                    reason.push_str(" · ");
                    reason.push_str(detail.trim());
                }
            }
            if !attachments.is_empty() && status.is_client_error() {
                reason.push_str("。请确认所选模型支持本轮请求及其中的附件类型。");
            }
            return if status.is_client_error() || status.is_redirection() {
                Err(Rejected(reason).into())
            } else {
                Err(reason.into())
            };
        }
        if response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';')
                    .next()
                    .is_some_and(|t| t.trim().eq_ignore_ascii_case("text/event-stream"))
            })
        {
            return stream_reply(response, progress);
        }
        let json = json_body(response)?;
        let content = json["choices"][0]["message"]["content"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("模型服务未返回文本回复。")?;
        if content.len() > 64_000 {
            return Err("模型回复超过此版本的 64,000 字节上限。".into());
        }
        Ok(content.into())
    }
}

fn stream_reply(input: impl Read, mut progress: Option<Progress<'_>>) -> Result<String> {
    use std::io::{BufRead, BufReader};
    let mut reader = BufReader::new(input.take(4 * 1024 * 1024));
    let mut text = String::new();
    let mut event = String::new();
    let mut line = String::new();
    let mut finished = false;
    loop {
        line.clear();
        let count = reader.read_line(&mut line)?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() && !event.is_empty() {
            if event.trim() == "[DONE]" {
                finished = true;
                break;
            }
            let chunk: Value = serde_json::from_str(&event)?;
            if chunk.get("error").is_some() {
                return Err("模型在流式响应期间报告错误。".into());
            }
            if let Some(choice) = chunk["choices"].as_array().and_then(|v| v.first()) {
                if let Some(delta) = choice["delta"]["content"]
                    .as_str()
                    .filter(|d| !d.is_empty())
                {
                    if text.len() + delta.len() > 64_000 {
                        return Err("模型回复超过 64,000 字节。".into());
                    }
                    text.push_str(delta);
                    if let Some(report) = progress.as_deref_mut() {
                        report(&text)?;
                    }
                }
                if choice["finish_reason"].is_string() {
                    finished = true;
                }
            }
            event.clear();
        } else if let Some(value) = trimmed.strip_prefix("data:") {
            if !event.is_empty() {
                event.push('\n');
            }
            event.push_str(value.strip_prefix(' ').unwrap_or(value));
            if event.len() > 256_000 {
                return Err("模型响应事件过大。".into());
            }
        }
        if count == 0 {
            break;
        }
    }
    if !finished || text.trim().is_empty() {
        return Err("模型回复在结束标记前中断，未取得完整回执。".into());
    }
    Ok(text)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn partial_stream_is_visible_but_never_delivered_without_a_finish() -> Result<()> {
        let chunk = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
        let mut observed = String::new();
        let incomplete = stream_reply(
            chunk.as_bytes(),
            Some(&mut |text| {
                observed = text.into();
                Ok(())
            }),
        );
        assert_eq!(observed, "partial");
        assert!(incomplete.is_err());
        assert_eq!(
            stream_reply(format!("{chunk}data: [DONE]\n\n").as_bytes(), None)?,
            "partial"
        );
        Ok(())
    }
    #[test]
    fn go_routes_discovery_and_chat_and_scopes_the_session_header() -> Result<()> {
        let http = Client::new();
        let mut p = Profile {
            name: "Go".into(),
            key: String::new(),
            models: vec![],
            base_url: String::new(),
        };
        for base in [
            "https://opencode.ai/zen/go/v1/",
            "https://opencode.ai/inference/go/openai/v1/chat/completions/",
        ] {
            p.base_url = base.into();
            let chat = p
                .request(
                    &http,
                    reqwest::Method::POST,
                    "chat/completions",
                    Some("room"),
                )?
                .build()?;
            assert_eq!(
                chat.url().as_str(),
                "https://opencode.ai/inference/go/openai/v1/chat/completions"
            );
            assert_eq!(chat.headers()["x-opencode-session"], "room");
            assert_eq!(
                p.request(&http, reqwest::Method::GET, "models", None)?
                    .build()?
                    .url()
                    .path(),
                "/inference/go/v1/models"
            );
        }
        p.base_url = "https://example.org/custom/chat/completions/".into();
        let other = p
            .request(
                &http,
                reqwest::Method::POST,
                "chat/completions",
                Some("room"),
            )?
            .build()?;
        assert_eq!(
            other.url().as_str(),
            "https://example.org/custom/chat/completions"
        );
        assert!(!other.headers().contains_key("x-opencode-session"));
        Ok(())
    }
    #[test]
    fn editing_a_profile_keeps_its_credential_bound_to_one_endpoint() -> Result<()> {
        let root = tempfile::tempdir()?;
        let vault = Vault::open(root.path())?;
        let model = vec!["test".to_owned()];
        for invalid in [
            "http://api.example.org/v1",
            "https://api.example.org/?key=bad",
            "https://user:pass@api.example.org/v1",
        ] {
            assert!(base_url(invalid).is_err());
        }
        save(
            &vault,
            None,
            "First",
            "https://api.example.org/v1",
            Some("key-one".into()),
            Some(model.clone()),
        )?;
        let id = vault.model_ids()?.remove(0);
        assert!(
            save(
                &vault,
                Some(&id),
                "First",
                "https://other.example.org/v1",
                None,
                Some(model.clone())
            )
            .is_err()
        );
        save(
            &vault,
            Some(&id),
            "Renamed",
            "https://api.example.org/v1/",
            None,
            Some(model.clone()),
        )?;
        assert_eq!(vault.get::<Profile>(&storage_key(&id)?)?.1.key, "key-one");
        save(
            &vault,
            None,
            "Local",
            "http://[::1]:8080/v1",
            None,
            Some(model),
        )?;
        assert_eq!(summaries(&vault)?.len(), 2);
        assert!(!serde_json::to_string(&summaries(&vault)?)?.contains("key-one"));
        Ok(())
    }
}
