use crate::integrations::vault::{protect_bytes, read_protected_bytes};
use lunima_local::{Result, chat::MAX_ATTACHMENT_BYTES};
use lunima_qq_plugin::Attachment;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::{io::Read, time::Duration};
use url::Url;

const MAX_IMAGES: usize = 4;
const MAX_TOTAL: usize = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Image {
    url: String,
    name: String,
}

fn media_url(value: &str) -> Option<Url> {
    let url = match value.starts_with("//") {
        true => Url::parse(&format!("https:{value}")),
        false => Url::parse(value),
    }
    .ok()?;
    (url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && matches!(
            url.host_str()?,
            "multimedia.nt.qq.com"
                | "multimedia.nt.qq.com.cn"
                | "gchat.qpic.cn"
                | "c2cpicdw.qpic.cn"
        ))
    .then_some(url)
}

fn safe_name(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':'))
        .take(60)
        .collect()
}

pub(super) fn descriptions(attachments: &[Attachment]) -> Vec<String> {
    attachments
        .iter()
        .take(8)
        .map(|part| {
            let name = part
                .filename
                .as_deref()
                .map(safe_name)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "未命名".into());
            let mime = part
                .content_type
                .as_deref()
                .filter(|t| {
                    t.len() <= 60
                        && t.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"/+.-".contains(&b))
                })
                .unwrap_or("未知类型");
            format!("{name} ({mime})")
        })
        .collect()
}

pub(super) fn seal(attachments: &[Attachment]) -> Result<Option<Vec<u8>>> {
    let images: Vec<_> = attachments
        .iter()
        .filter_map(|part| {
            let url = media_url(&part.url)?;
            if part
                .size
                .is_some_and(|size| size > MAX_ATTACHMENT_BYTES as u64)
                || part.content_type.as_deref().is_some_and(|mime| {
                    !matches!(
                        mime,
                        "image/png" | "image/jpeg" | "image/jpg" | "application/octet-stream"
                    )
                })
            {
                return None;
            }
            Some(Image {
                url: url.into(),
                name: safe_name(part.filename.as_deref().unwrap_or("QQ 图片")),
            })
        })
        .take(MAX_IMAGES)
        .collect();
    if images.is_empty() {
        return Ok(None);
    }
    Ok(Some(protect_bytes(&serde_json::to_vec(&images)?)?))
}

pub(super) fn fetch(blob: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let images: Vec<Image> = serde_json::from_slice(&read_protected_bytes(blob)?)?;
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()?;
    let mut results = Vec::new();
    let mut remaining = MAX_TOTAL;
    for image in images.into_iter().take(MAX_IMAGES) {
        if remaining == 0 {
            break;
        }
        if let Some((name, bytes)) =
            fetch_image(&client, image, remaining.min(MAX_ATTACHMENT_BYTES))
        {
            remaining -= bytes.len();
            results.push((name, bytes));
        }
    }
    Ok(results)
}

fn fetch_image(client: &Client, image: Image, capacity: usize) -> Option<(String, Vec<u8>)> {
    // Revalidate even restored DPAPI-protected URLs. Never send QQ authorization or cookies to media hosts.
    let url = media_url(image.url.as_str())?;
    let response = client.get(url).send().ok()?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|len| len > capacity as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    response
        .take(capacity as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > capacity {
        return None;
    }
    let extension = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "jpg"
    } else {
        return None;
    };
    let name = std::path::Path::new(&image.name)
        .file_stem()
        .and_then(|part| part.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("QQ 图片");
    Some((format!("{name}.{extension}"), bytes))
}

#[cfg(test)]
mod tests {
    use super::media_url;

    #[test]
    fn media_urls_are_fixed_tencent_https_hosts() {
        assert_eq!(
            media_url("//multimedia.nt.qq.com/path?a=b")
                .unwrap()
                .scheme(),
            "https"
        );
        assert!(media_url("https://multimedia.nt.qq.com.cn/path?a=b").is_some());
        for url in [
            "http://gchat.qpic.cn/a.jpg",
            "https://gchat.qpic.cn.evil.test",
            "https://evil.test@gchat.qpic.cn/a.jpg",
            "https://gchat.qpic.cn:8443",
            "https://127.0.0.1/a",
            "https://evil.test/multimedia.nt.qq.com",
            "https://a.myqcloud.com/image.png",
        ] {
            assert!(media_url(url).is_none());
        }
    }
}
