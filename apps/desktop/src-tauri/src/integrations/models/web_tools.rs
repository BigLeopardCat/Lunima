//! Standalone, metered DeepSeek agent APIs using an explicitly selected official profile.
use super::{Profile, Vault, storage_key};
use crate::integrations::http;
use lunima_core::Reconciliation;
use lunima_local::{
    Result,
    chat::Rejected,
    plugins::{ToolDefinition, ToolEffect, WorkspacePlugin},
};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf};
use url::Url;

const SETTING: &str = "deepseek_web_profile";
const API: &str = "https://api.deepseek.com";
const MAX_RESPONSE: u64 = 2 * 1024 * 1024;
const FETCH_CHARS: usize = 12_000;

pub(super) fn official(base: &str) -> bool {
    Url::parse(base).is_ok_and(|u| {
        u.origin().ascii_serialization() == API
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && matches!(
                u.path().trim_end_matches('/'),
                "" | "/v1" | "/chat/completions" | "/v1/chat/completions"
            )
    })
}

pub(super) fn selected(vault: &Vault) -> Result<Option<String>> {
    Ok(vault
        .load::<Option<String>>(SETTING)?
        .and_then(|(_, id)| id))
}

pub(in crate::integrations) fn set_enabled(vault: &Vault, id: &str, enabled: bool) -> Result<()> {
    if enabled {
        let (_, p) = vault.get::<Profile>(&storage_key(id)?)?;
        if !official(&p.base_url) || p.key.is_empty() {
            return Err("请先保存 https://api.deepseek.com 的官方服务和专用 API Key。".into());
        }
    }
    let current = vault.load::<Option<String>>(SETTING)?;
    if current.as_ref().and_then(|(_, id)| id.as_deref()) == Some(id) {
        if enabled {
            return Ok(());
        }
    } else if !enabled {
        return Ok(());
    }
    let next = enabled.then_some(id);
    if let Some((revision, _)) = current {
        vault.update(SETTING, &revision, &next)?;
    } else {
        vault.insert(SETTING, &next)?;
    }
    Ok(())
}

pub(crate) struct WebTools {
    root: PathBuf,
    #[cfg(test)]
    endpoint: Option<String>,
}

impl WebTools {
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            #[cfg(test)]
            endpoint: None,
        }
    }

    fn active(&self) -> Result<Option<(String, Profile)>> {
        let vault = Vault::open(&self.root)?;
        let Some((consent, Some(id))) = vault.load::<Option<String>>(SETTING)? else {
            return Ok(None);
        };
        let Some((revision, p)) = vault.load::<Profile>(&storage_key(&id)?)? else {
            return Ok(None);
        };
        Ok((official(&p.base_url) && !p.key.is_empty())
            .then(|| (format!("{consent}/{revision}"), p)))
    }
}

impl WorkspacePlugin for WebTools {
    fn id(&self) -> &'static str {
        "deepseek_web"
    }
    fn active_revision(&self) -> Result<Option<String>> {
        Ok(self.active()?.map(|(revision, _)| revision))
    }
    fn operations(&self) -> Vec<&'static str> {
        vec!["search", "fetch"]
    }
    fn read_only(&self) -> bool {
        true
    }
    fn describe(&self, name: &str) -> Result<Value> {
        let def = self.definition(name).ok_or("未知网页操作。")?;
        Ok(
            json!({"operation":name,"description":def.description,"input_schema":def.input_schema,
            "billing":"向 DeepSeek 提交一次请求，成功取得非空结果时按次计费。"}),
        )
    }
    fn definition(&self, name: &str) -> Option<ToolDefinition> {
        let (description, props, required, receipt) = match name {
            "search" => (
                "搜索公开网页，保留标题、原始链接与摘要。",
                json!({
                "query":{"type":"string","minLength":1,"maxLength":128},
                "count":{"type":"integer","minimum":1,"maximum":10,"default":5}}),
                "query",
                "搜索结果仅为来源摘要。",
            ),
            "fetch" => (
                "向 DeepSeek 请求读取一个网页，返回 Markdown。",
                json!({
                "url":{"type":"string","minLength":1,"maxLength":8192}}),
                "url",
                "返回请求网址、网页标题、内容与截断标志。",
            ),
            _ => return None,
        };
        Some(ToolDefinition {
            description: description.into(),
            input_schema: json!({"type":"object","properties":props,
            "required":[required],"additionalProperties":false}),
            effect: ToolEffect::Read,
            receipt: receipt.into(),
        })
    }
    fn is_write(&self, name: &str, arguments: &Value) -> Result<bool> {
        request(name, arguments)?;
        Ok(false)
    }
    fn execute(&self, revision: &str, _: &str, name: &str, arguments: Value) -> Result<String> {
        let body = request(name, &arguments)?;
        let (_, profile) = self
            .active()?
            .filter(|(r, _)| r == revision)
            .ok_or_else(|| Rejected("DeepSeek 网页工具配置已更改。".into()))?;
        #[cfg(test)]
        let endpoint = self.endpoint.as_deref().unwrap_or(API);
        #[cfg(not(test))]
        let endpoint = API;
        execute(&http()?, endpoint, &profile.key, name, &body)
    }
    fn reconcile_read(&self, _: &str) -> Reconciliation {
        Reconciliation::Unknown(
            "DeepSeek 未提供此读取的回执查询。上一次请求可能已经计费，请核对调用记录。".into(),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    count: Option<u8>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fetch {
    url: String,
}

fn request(name: &str, arguments: &Value) -> Result<Value> {
    match name {
        "search" => {
            let Search { query, count } = serde_json::from_value(arguments.clone())?;
            let count = count.unwrap_or(5);
            if query.trim().is_empty() || query.chars().count() > 128 || !(1..=10).contains(&count)
            {
                return Err("搜索词限 1 至 128 字，结果条数限 1 至 10。".into());
            }
            Ok(json!({"query":query,"count":count,"need_content":false}))
        }
        "fetch" => {
            let Fetch { url } = serde_json::from_value(arguments.clone())?;
            let valid = url.chars().count() <= 8192
                && Url::parse(&url).is_ok_and(|u| {
                    matches!(u.scheme(), "http" | "https")
                        && u.has_host()
                        && u.username().is_empty()
                        && u.password().is_none()
                });
            if !valid {
                return Err("请输入含主机名且不含凭据的 HTTP 或 HTTPS 网页地址。".into());
            }
            Ok(json!({"url":url}))
        }
        _ => Err("未知网页操作。".into()),
    }
}

#[derive(Deserialize)]
struct Results {
    results: Vec<Hit>,
}
#[derive(Deserialize, Serialize)]
struct Hit {
    url: String,
    title: String,
    date: Option<String>,
    snippet: String,
    summary: String,
}
#[derive(Serialize)]
struct SearchReceipt<'a> {
    query: &'a str,
    billable_result: bool,
    truncated: bool,
    results: Vec<Hit>,
}
#[derive(Deserialize)]
struct Page {
    title: String,
    content: String,
}
#[derive(Serialize)]
struct Fetched<'a> {
    url: &'a str,
    title: String,
    billable_result: bool,
    truncated: bool,
    markdown: String,
}

fn clip(text: &mut String, max: usize) -> bool {
    if let Some((cut, _)) = text.char_indices().nth(max) {
        text.truncate(cut);
        return true;
    }
    false
}

fn execute(client: &Client, endpoint: &str, key: &str, name: &str, body: &Value) -> Result<String> {
    let reply = client
        .post(format!("{endpoint}/v1/tools/{name}"))
        .bearer_auth(key)
        .json(body)
        .send()
        .map_err(|e| format!("DeepSeek 网页请求失败：{}", e.without_url()))?;
    let status = reply.status();
    if status.as_u16() != 200 {
        return Err(format!("DeepSeek 网页工具返回 HTTP {}。", status.as_u16()).into());
    }
    let mut bytes = Vec::new();
    reply.take(MAX_RESPONSE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RESPONSE {
        return Err("DeepSeek 回应超过 2 MiB，未交付内容；服务端可能已计费。".into());
    }
    if name == "search" {
        let mut hits = serde_json::from_slice::<Results>(&bytes)?.results;
        let count = body["count"].as_u64().ok_or("缺少条数。")? as usize;
        let mut truncated = hits.len() > count;
        hits.truncate(count);
        for hit in &mut hits {
            truncated |= clip(&mut hit.title, 256);
            truncated |= clip(&mut hit.snippet, 300);
            truncated |= clip(&mut hit.summary, 800);
        }
        return Ok(serde_json::to_string(&SearchReceipt {
            query: body["query"].as_str().ok_or("缺少搜索词。")?,
            billable_result: !hits.is_empty(),
            truncated,
            results: hits,
        })?);
    }
    let Page {
        mut title,
        mut content,
    } = serde_json::from_slice(&bytes)?;
    let trimmed = clip(&mut title, 256);
    let truncated = clip(&mut content, FETCH_CHARS) || trimmed;
    Ok(serde_json::to_string(&Fetched {
        url: body["url"].as_str().ok_or("缺少网址。")?,
        title,
        billable_result: !content.is_empty(),
        truncated,
        markdown: content,
    })?)
}

#[cfg(all(test, windows))]
mod tests;
