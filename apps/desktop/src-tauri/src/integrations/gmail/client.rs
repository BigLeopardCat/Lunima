use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub struct DesktopClient {
    pub client_id: String,
    pub client_secret: String,
}

pub fn parse(raw: &str) -> Result<DesktopClient, &'static str> {
    #[derive(Deserialize)]
    struct Registration {
        installed: DesktopClient,
    }
    if raw.len() > 65536 {
        return Err("OAuth 客户端文件过大。");
    }
    let client = serde_json::from_str::<Registration>(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| "请选择 Google Cloud 下载的桌面应用 OAuth 客户端 JSON。")?
        .installed;
    let prefix = client
        .client_id
        .strip_suffix(".apps.googleusercontent.com")
        .unwrap_or("");
    if prefix.is_empty()
        || !prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || client.client_secret.trim().is_empty()
        || client.client_secret.chars().any(char::is_control)
    {
        return Err("Google 桌面客户端的 ID 或客户端密钥无效。");
    }
    Ok(client)
}
