use super::{
    Config, MailAccess, Mailbox, TOKEN, Tokens, Vault, candidate, json_response, now, required,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use lunima_local::Result;
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::TcpListener,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use url::Url;
use uuid::Uuid;

pub(crate) fn authorize(
    vault: &Vault,
    http: &Client,
    client_json: Option<&str>,
    access: Option<MailAccess>,
    active: impl Fn() -> Result<()>,
) -> Result<()> {
    connect(vault, client_json, access, &active, |config| {
        authenticate(
            config,
            http,
            &active,
            open_browser,
            TOKEN,
            "https://openidconnect.googleapis.com/v1/userinfo",
        )
    })
}

fn connect(
    vault: &Vault,
    file: Option<&str>,
    access: Option<MailAccess>,
    active: &impl Fn() -> Result<()>,
    consent: impl FnOnce(&mut Config) -> Result<()>,
) -> Result<()> {
    let previous = vault.load::<Config>("gmail")?;
    let saved = previous.as_ref().map(|(_, c)| c);
    let access = access
        .or_else(|| saved.map(|c| c.access))
        .unwrap_or(MailAccess {
            mailbox: Mailbox::Read,
            send: false,
        });
    let mut config = candidate(saved, file, access)?;
    active()?;
    let attempt = vault.begin_gmail_consent()?;
    let result = active()
        .and_then(|()| consent(&mut config))
        .and_then(|()| active());
    if let Err(e) = result {
        vault.end_gmail_consent(&attempt, None, None::<&Config>)?;
        return Err(e);
    }
    vault.end_gmail_consent(
        &attempt,
        previous.as_ref().map(|(revision, _)| revision.as_str()),
        Some(&config),
    )
}

fn authenticate(
    config: &mut Config,
    http: &Client,
    active: &impl Fn() -> Result<()>,
    open: impl FnOnce(&str) -> Result<()>,
    token_url: &str,
    user_url: &str,
) -> Result<()> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let redirect = format!("http://{}/oauth/callback", listener.local_addr()?);
    let state = Uuid::new_v4().simple().to_string();
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let scopes = config.access.scopes();
    let mut url = Url::parse("https://accounts.google.com/o/oauth2/v2/auth")?;
    url.query_pairs_mut().extend_pairs([
        ("client_id", config.client_id.as_str()),
        ("redirect_uri", &redirect),
        ("response_type", "code"),
        ("state", &state),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("scope", &scopes.join(" ")),
        ("access_type", "offline"),
        ("prompt", "select_account consent"),
    ]);
    open(url.as_str())?;
    let code = callback(&listener, &state, active)?;
    active()?;
    let value = json_response(
        http.post(token_url).form(&[
            ("client_id", &*config.client_id),
            ("client_secret", &config.client_secret),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
            ("grant_type", "authorization_code"),
        ]),
        "Google 授权",
    )?;
    let granted = required(&value, "scope")?;
    if scopes
        .iter()
        .filter(|s| s.starts_with(super::GMAIL_SCOPE))
        .any(|s| !granted.split_whitespace().any(|v| v == s))
    {
        return Err("Google 未授予所选邮箱能力，请调整能力或重新授权。".into());
    }
    let bearer = required(&value, "access_token")?;
    let user = json_response(http.get(user_url).bearer_auth(bearer), "Google 账号")?;
    let email = required(&user, "email")?;
    if user["email_verified"] != true || !super::single_address(email) {
        return Err("Google 未返回已验证邮箱。".into());
    }
    config.email = Some(email.into());
    config.tokens = Some(Tokens {
        bearer: bearer.into(),
        refresh: required(&value, "refresh_token")?.into(),
        expires_at: now() + value["expires_in"].as_u64().unwrap_or(0),
    });
    Ok(())
}

fn open_browser(url: &str) -> Result<()> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler")
            .creation_flags(0x08000000);
        c
    };
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let mut command = Command::new("xdg-open");
    command.arg(url).spawn()?;
    Ok(())
}

fn callback(
    listener: &TcpListener,
    state: &str,
    active: &impl Fn() -> Result<()>,
) -> Result<String> {
    listener.set_nonblocking(true)?;
    let end = Instant::now() + Duration::from_secs(240);
    while Instant::now() < end {
        active()?;
        let mut socket = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut line = String::new();
        if BufReader::new((&socket).take(8192))
            .read_line(&mut line)
            .is_err()
        {
            continue;
        }
        let result = parse_callback(&line, state);
        let (status, message) = match &result {
            Some(Ok(_)) => ("200 OK", "授权响应已收到。请返回 Lunima 查看连接结果。"),
            Some(Err(_)) => ("200 OK", "授权未完成。可以关闭此页，返回 Lunima。"),
            None => ("400 Bad Request", "该请求不属于本次授权。"),
        };
        let _ = write!(
            socket,
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{message}",
            message.len()
        );
        if let Some(result) = result {
            return result;
        }
    }
    Err("Google 授权已超时。".into())
}

fn parse_callback(line: &str, state: &str) -> Option<Result<String>> {
    let path = line.strip_prefix("GET ")?.split_ascii_whitespace().next()?;
    let query = path.strip_prefix("/oauth/callback?")?;
    let pairs = url::form_urlencoded::parse(query.as_bytes()).collect::<Vec<_>>();
    let unique = |key: &str| {
        let mut values = pairs.iter().filter(|(k, _)| k == key);
        let first = values.next()?.1.as_ref();
        values.next().is_none().then_some(first)
    };
    if unique("state") != Some(state) {
        return None;
    }
    if unique("error").is_some() {
        return Some(Err("Google 授权已取消或拒绝。".into()));
    }
    unique("code")
        .filter(|s| !s.is_empty())
        .map(|code| Ok(code.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn browser_consent_commits_only_verified_grants_and_preserves_an_existing_login() -> Result<()>
    {
        use crate::integrations::{http, tests::service};
        use std::{collections::HashMap, net::TcpStream};
        let temp = tempfile::tempdir()?;
        let vault = Vault::open(temp.path())?;
        let http = http()?;
        let raw = r#"{"installed":{"client_id":"lunima-test.apps.googleusercontent.com","client_secret":"fixture"}}"#;
        let (token, request) = service(
            r#"{"access_token":"a","refresh_token":"r","expires_in":3600,"scope":"https://www.googleapis.com/auth/gmail.readonly"}"#,
        );
        let (user, profile) = service(r#"{"email":"test@example.org","email_verified":true}"#);
        let mut challenge = String::new();
        connect(&vault, Some(raw), None, &|| Ok(()), |c| {
            authenticate(
                c,
                &http,
                &|| Ok(()),
                |url| {
                    let url = Url::parse(url)?;
                    assert_eq!(
                        url.origin().ascii_serialization(),
                        "https://accounts.google.com"
                    );
                    let q: HashMap<_, _> = url.query_pairs().collect();
                    assert_eq!(q["code_challenge_method"], "S256");
                    assert_eq!(q["client_id"], "lunima-test.apps.googleusercontent.com");
                    assert!(!q.contains_key("client_secret"));
                    assert!(!q["scope"].contains("gmail.send"));
                    challenge = q["code_challenge"].to_string();
                    let back = Url::parse(&q["redirect_uri"])?;
                    assert_eq!(back.host_str(), Some("127.0.0.1"));
                    let mut socket = TcpStream::connect(("127.0.0.1", back.port().unwrap()))?;
                    write!(
                        socket,
                        "GET {}?state={}&code=test HTTP/1.1\r\n\r\n",
                        back.path(),
                        q["state"]
                    )?;
                    Ok(())
                },
                &token,
                &user,
            )
        })?;
        assert_eq!(profile.join().unwrap().1, "Bearer a");
        let form = request.join().unwrap().2;
        assert_eq!(form["code"], "test");
        assert_eq!(
            URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_str().unwrap())),
            challenge
        );
        let summary = super::super::summary(&vault)?;
        assert_eq!(summary["email"], "test@example.org");
        assert!(
            connect(
                &vault,
                None,
                Some(MailAccess {
                    mailbox: Mailbox::Manage,
                    send: true
                }),
                &|| Ok(()),
                |_| Err("cancelled by user".into())
            )
            .is_err()
        );
        assert_eq!(summary, super::super::summary(&vault)?);
        Ok(())
    }
    #[test]
    fn callback_requires_one_matching_state_and_one_code() {
        let parse = |line| parse_callback(line, "correct");
        assert_eq!(
            parse("GET /oauth/callback?state=correct&code=my%2Bcode HTTP/1.1")
                .unwrap()
                .unwrap(),
            "my+code"
        );
        for line in [
            "GET /oauth/callback?state=wrong&code=a",
            "GET /oauth/callback?state=wrong&state=correct&code=a",
            "GET /oauth/callback?state=correct&code=a&code=b",
            "GET /other?state=correct&code=a",
            "POST /oauth/callback?state=correct&code=a",
        ] {
            assert!(parse(line).is_none());
        }
        assert!(
            parse("GET /oauth/callback?state=correct&error=access_denied")
                .unwrap()
                .is_err()
        );
    }
}
