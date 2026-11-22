use super::{Vault, json_response, now};
use lunima_local::{
    Result,
    protocol::{self, ClientCommand, Comparison},
};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::ErrorKind,
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Message, stream::MaybeTlsStream};
use url::Url;

const API: &str = "https://api.bot.qq.com";

#[derive(Serialize, Deserialize)]
struct Config {
    app_id: String,
    secret: String,
    verified_at: Option<u64>,
}

pub(super) fn summary(vault: &Vault) -> Result<Value> {
    Ok(vault
        .load::<Config>("qq")?
        .map(|(_, c)| json!({"app_id": c.app_id, "verified_at": c.verified_at}))
        .unwrap_or(Value::Null))
}

pub(super) fn save(vault: &Vault, app_id: &str, secret: &str) -> Result<()> {
    let id = app_id.trim();
    if id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) || secret.trim().is_empty() {
        return Err("请输入数字 AppID 和 AppSecret。".into());
    }
    vault.save(
        "qq",
        &Config {
            app_id: id.into(),
            secret: secret.trim().into(),
            verified_at: None,
        },
    )
}

fn token(http: &Client, api: &str, config: &Config) -> Result<String> {
    let result = json_response(
        http.post(format!("{api}/app/getAppAccessToken"))
            .json(&json!({"appId":config.app_id, "clientSecret":config.secret})),
        "QQ",
    )?;
    if let Some(code) = result["code"].as_i64().filter(|code| *code != 0) {
        return Err(format!("QQ 未签发凭据，平台错误码 {code}。").into());
    }
    result["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "QQ 未签发机器人凭据，请核对 AppID 和 AppSecret。".into())
}

pub(super) fn verify(vault: &Vault, http: &Client) -> Result<()> {
    let (revision, mut config) = vault.get::<Config>("qq")?;
    token(http, API, &config)?;
    config.verified_at = Some(now());
    vault.update("qq", &revision, &config)?;
    Ok(())
}

fn private_trigger<'a>(event: &'a Value, phrase: &str) -> Option<(&'a str, &'a str)> {
    let msg = &event["d"];
    if event["t"] != "C2C_MESSAGE_CREATE" || msg["content"].as_str()?.trim() != phrase {
        return None;
    }
    let user = msg["author"]["user_openid"].as_str()?;
    let id = msg["id"].as_str()?;
    if user.is_empty()
        || !user
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        || id.is_empty()
    {
        return None;
    }
    Some((user, id))
}

fn sample_draft(
    root: &Path,
    command_id: String,
    active: &impl Fn() -> Result<()>,
) -> Result<String> {
    crate::ensure_executor(root)?;
    let result = protocol::call(
        root,
        ClientCommand::Submit {
            command_id,
            pause_before_write: false,
            goal: Comparison::OfflineOnly,
        },
    )?;
    let task = result["task"]
        .as_str()
        .ok_or("执行器未返回委托编号。")?
        .to_owned();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        active()?;
        let view = protocol::call(root, ClientCommand::Show { task: task.clone() })?;
        match view["state"].as_str() {
            Some("completed") => break,
            Some("running" | "accepted") if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(80))
            }
            _ => return Err("这项比较委托未能完成，可回到桌面对话查看。".into()),
        }
    }
    let draft = protocol::call(
        root,
        ClientCommand::ReadDraft {
            task,
            shared: false,
        },
    )?;
    let body = draft.as_str().ok_or("未取得比较稿。")?;
    // Mobile users can read the source labels, while the relative files live on the desktop.
    Ok(body
        .lines()
        .map(|line| {
            line.strip_prefix("- [")
                .and_then(|s| s.split_once("](../materials/"))
                .map_or(line, |(label, _)| label)
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

pub(super) fn trial(
    root: &Path,
    vault: &Vault,
    http: &Client,
    phrase: &str,
    active: impl Fn() -> Result<()>,
) -> Result<Value> {
    if !phrase.starts_with("Lunima ") || phrase.len() < 14 || phrase.len() > 64 {
        return Err("请重新生成测试口令。".into());
    }
    let (revision, config) = vault.get::<Config>("qq")?;
    let authorization = format!("QQBot {}", token(http, API, &config)?);
    let gateway = json_response(
        http.get(format!("{API}/gateway/bot"))
            .header("Authorization", &authorization),
        "QQ WebSocket 网关",
    )?;
    let url = Url::parse(
        gateway["url"]
            .as_str()
            .ok_or("该应用未取得 QQ 网关地址，请核对事件订阅方式。")?,
    )?;
    let host = url.host_str().ok_or("QQ 网关地址不完整。")?;
    if url.scheme() != "wss"
        || !host.ends_with(".qq.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return Err("QQ 网关地址无效。".into());
    }
    let mut tcp = None;
    for addr in (host, 443).to_socket_addrs()? {
        if let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
            tcp = Some(stream);
            break;
        }
    }
    let tcp = tcp.ok_or("无法连接 QQ 网关。")?;
    tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(10)))?;
    let (mut socket, _) =
        tungstenite::client_tls(url.as_str(), tcp).map_err(|_| "QQ 网关 TLS 握手失败。")?;
    if let MaybeTlsStream::NativeTls(s) = socket.get_mut() {
        s.get_ref()
            .set_read_timeout(Some(Duration::from_millis(500)))?;
    }
    let end = Instant::now() + Duration::from_secs(150);
    let mut interval = Duration::from_secs(30);
    let mut heartbeat = None;
    let mut seq = None;
    while Instant::now() < end {
        active()?;
        if heartbeat.is_some_and(|t| Instant::now() >= t) {
            socket.send(Message::text(json!({"op":1,"d":seq}).to_string()))?;
            heartbeat = Some(Instant::now() + interval);
        }
        let event = match socket.read() {
            Ok(Message::Text(frame)) => serde_json::from_str::<Value>(&frame)?,
            Ok(Message::Close(_)) => {
                return Err("QQ 已关闭连接，请检查测试成员及应用的网关权限。".into());
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
            {
                continue;
            }
            Err(_) => return Err("QQ 网关连接中断。".into()),
        };
        if let Some(s) = event["s"].as_u64() {
            seq = Some(s);
        }
        match event["op"].as_u64() {
            Some(10) => {
                let millis = event["d"]["heartbeat_interval"]
                    .as_u64()
                    .filter(|v| *v > 0)
                    .ok_or("QQ 网关未提供心跳间隔。")?;
                interval = Duration::from_millis(millis);
                heartbeat = Some(Instant::now() + interval);
                socket.send(Message::text(json!({"op":2,"d":{"token":authorization,"intents":1 << 25,"shard":[0,1],
                    "properties":{"$os":std::env::consts::OS,"$browser":"Lunima","$device":"Lunima"}}}).to_string()))?;
            }
            Some(7 | 9) => {
                return Err("QQ 要求重新连接或未允许此订阅，请核对应用的单聊事件权限。".into());
            }
            Some(0) => {
                if let Some((user, msg)) = private_trigger(&event, phrase) {
                    let body = sample_draft(root, format!("qq/{}/{msg}", config.app_id), &active)?;
                    active()?;
                    if vault.get::<Config>("qq")?.0 != revision {
                        return Err("QQ 配置已更改。".into());
                    }
                    let response = json_response(
                        http.post(format!("{API}/v2/users/{user}/messages"))
                            .header("Authorization", &authorization)
                            .json(&json!({"msg_id":msg,"msg_type":0,"msg_seq":1,"content":body})),
                        "QQ 私聊回复",
                    )?;
                    if response["id"].as_str().is_none() {
                        return Err("QQ 未返回回复回执，请在原私聊核对。".into());
                    }
                    return Ok(json!({"message":"QQ 已接收比较草稿，请在发出口令的私聊中查看。"}));
                }
            }
            _ => {}
        }
    }
    Err("等待测试口令超时，请检查应用沙箱的测试成员及单聊事件订阅。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn token_uses_app_identity_and_private_replies_bind_to_the_trigger() -> Result<()> {
        let http = super::super::http()?;
        let config = Config {
            app_id: "123".into(),
            secret: "qq-test".into(),
            verified_at: None,
        };
        let (url, received) = super::super::tests::service(r#"{"access_token":"fixture"}"#);
        assert_eq!(token(&http, &url, &config)?, "fixture");
        let (route, _, body) = received.join().unwrap();
        assert_eq!(route, "POST /app/getAppAccessToken HTTP/1.1");
        assert_eq!(body, json!({"appId":"123","clientSecret":"qq-test"}));
        let phrase = "Lunima 12345678";
        let mut event = json!({"t":"C2C_MESSAGE_CREATE","d":{"id":"original","content":phrase,"author":{"user_openid":"user_a"}}});
        assert_eq!(
            private_trigger(&event, phrase),
            Some(("user_a", "original"))
        );
        assert_eq!(private_trigger(&event, "Lunima abcdefgh"), None);
        event["t"] = "GROUP_AT_MESSAGE_CREATE".into();
        assert_eq!(private_trigger(&event, phrase), None);
        Ok(())
    }
}
