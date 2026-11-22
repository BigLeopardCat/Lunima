use super::vault::Vault;
use lunima_local::{
    Result,
    chat::{ChatProvider, Message, Rejected, Selection},
};
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, io::Read, path::PathBuf, time::Duration};
use url::{Host, Url};
use uuid::Uuid;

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
    models: Vec<String>,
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
    let profile = Profile {
        name: name.into(),
        base_url,
        key,
        models: model_list(models)?,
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
    ) -> Result<RequestBuilder> {
        let url = Url::parse(&self.base_url)?.join(path)?;
        let call = http.request(method, url);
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
    let response = p
        .request(http, reqwest::Method::GET, "models")?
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
    Ok(json!({"models":model_list(items)?}))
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

impl ChatProvider for Provider {
    fn complete(&self, selection: &Selection, messages: &[Message]) -> Result<String> {
        let profile = Vault::open(&self.root)?
            .get::<Profile>(&storage_key(&selection.profile)?)
            .map_err(|_| Rejected("此模型服务已移除或无法读取。".into()))?
            .1;
        if !profile.models.contains(&selection.model) {
            return Err(Rejected("该模型已从服务配置中移除。".into()).into());
        }
        let response = profile
            .request(&self.http, reqwest::Method::POST, "chat/completions")?
            .json(&json!({"model":selection.model,"messages":messages,"stream":false}))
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
            let reason = format!(
                "模型服务返回 HTTP {}，请检查服务配置及额度。",
                status.as_u16()
            );
            return if status.is_client_error() || status.is_redirection() {
                Err(Rejected(reason).into())
            } else {
                Err(reason.into())
            };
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;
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
            model.clone(),
        )?;
        let id = vault.model_ids()?.remove(0);
        assert!(
            save(
                &vault,
                Some(&id),
                "First",
                "https://other.example.org/v1",
                None,
                model.clone()
            )
            .is_err()
        );
        save(
            &vault,
            Some(&id),
            "Renamed",
            "https://api.example.org/v1/",
            None,
            model.clone(),
        )?;
        assert_eq!(vault.get::<Profile>(&storage_key(&id)?)?.1.key, "key-one");
        save(&vault, None, "Local", "http://[::1]:8080/v1", None, model)?;
        assert_eq!(summaries(&vault)?.len(), 2);
        assert!(!serde_json::to_string(&summaries(&vault)?)?.contains("key-one"));
        Ok(())
    }
}
