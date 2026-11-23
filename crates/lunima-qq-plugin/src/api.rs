use crate::operations::{PreparedRequest, ReceiptKind, operation};
use reqwest::{
    Method,
    blocking::{Client, ClientBuilder, Response},
    redirect::Policy,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::{
    fmt,
    io::Read,
    sync::Mutex,
    time::{Duration, Instant},
};

pub const MAX_TEXT_CHARS: usize = 2_000;
pub(crate) const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;
const API: &str = "https://api.bot.qq.com";
const TOKEN_PATH: &str = "/app/getAppAccessToken";
const TOKEN_EXPIRED: i64 = 11244;

fn http_builder() -> ClientBuilder {
    Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .user_agent(concat!("Lunima/", env!("CARGO_PKG_VERSION")))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", content = "id", rename_all = "snake_case")]
pub enum QqTarget {
    C2c(String),
    Group(String),
    Channel(String),
    GuildDirect(String),
}

impl QqTarget {
    pub fn id(&self) -> &str {
        match self {
            Self::C2c(id) | Self::Group(id) | Self::Channel(id) | Self::GuildDirect(id) => id,
        }
    }

    pub fn scope(&self) -> &'static str {
        match self {
            Self::C2c(_) => "c2c",
            Self::Group(_) => "group",
            Self::Channel(_) => "channel",
            Self::GuildDirect(_) => "guild_direct",
        }
    }

    fn message_route(&self) -> (&'static str, &'static str) {
        match self {
            Self::C2c(_) => ("c2c.send", "user_openid"),
            Self::Group(_) => ("group.send", "group_openid"),
            Self::Channel(_) => ("channel.send", "channel_id"),
            Self::GuildDirect(_) => ("guild_dm.send", "guild_id"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QqReply {
    Proactive,
    Message { id: String, sequence: u32 },
    Event { id: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QqReceipt {
    pub data: Value,
    pub trace_id: Option<String>,
}

impl QqReceipt {
    pub fn message_id(&self) -> Option<&str> {
        self.data.get("id").and_then(Value::as_str)
    }

    pub fn audit_id(&self) -> Option<&str> {
        audit_id(&self.data)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QqError {
    InvalidInput(&'static str),
    Rejected {
        status: u16,
        code: Option<i64>,
        trace_id: Option<String>,
    },
    Unavailable(&'static str),
    UnknownOutcome {
        trace_id: Option<String>,
    },
    GatewayClosed(u16),
    Host(String),
}

impl QqError {
    pub fn is_unknown_outcome(&self) -> bool {
        matches!(self, Self::UnknownOutcome { .. })
    }
}

impl fmt::Display for QqError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(reason) | Self::Unavailable(reason) => f.write_str(reason),
            Self::Rejected {
                status,
                code,
                trace_id,
            } => {
                write!(f, "QQ rejected the request (HTTP {status}")?;
                if let Some(code) = code {
                    write!(f, ", QQ code {code}")?;
                }
                if let Some(trace_id) = trace_id {
                    write!(f, ", trace {trace_id}")?;
                }
                f.write_str(")")
            }
            Self::UnknownOutcome { trace_id } => {
                f.write_str("QQ did not confirm the operation outcome")?;
                if let Some(trace_id) = trace_id {
                    write!(f, " (trace {trace_id})")?;
                }
                Ok(())
            }
            Self::GatewayClosed(code) => {
                write!(f, "QQ gateway closed the connection (code {code})")
            }
            Self::Host(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for QqError {}

struct CachedToken {
    value: String,
    refresh_at: Instant,
    expires_at: Instant,
}

/// One account. The HTTP client refuses redirects and refreshes tokens under a
/// per-account lock. Neither tokens nor QQ-provided error text appear in errors.
pub struct QqClient {
    app_id: String,
    pub(crate) secret: String,
    pub(crate) http: Client,
    api: String,
    token: Mutex<Option<CachedToken>>,
}

impl QqClient {
    pub fn new(app_id: impl AsRef<str>, secret: impl AsRef<str>) -> Result<Self, QqError> {
        Self::with_api(app_id.as_ref(), secret.as_ref(), API)
    }

    #[cfg(any(test, all(debug_assertions, feature = "test-support")))]
    #[doc(hidden)]
    pub fn for_test_loopback(app_id: &str, secret: &str, origin: &str) -> Result<Self, QqError> {
        let invalid =
            QqError::InvalidInput("QQ test origin must be a literal HTTP loopback address");
        let origin = url::Url::parse(origin).map_err(|_| invalid.clone())?;
        let loopback = match origin.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if !loopback
            || origin.scheme() != "http"
            || origin.path() != "/"
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(invalid);
        }
        let mut client = Self::with_api(app_id, secret, &origin.origin().ascii_serialization())?;
        client.http = http_builder()
            .no_proxy()
            .build()
            .map_err(|_| QqError::Unavailable("Unable to initialize the QQ test HTTP client"))?;
        Ok(client)
    }

    fn with_api(app_id: &str, secret: &str, api: &str) -> Result<Self, QqError> {
        let app_id = app_id.trim();
        let secret = secret.trim();
        if app_id.is_empty() || app_id.len() > 32 || !app_id.bytes().all(|c| c.is_ascii_digit()) {
            return Err(QqError::InvalidInput("QQ AppID must contain only digits"));
        }
        if secret.is_empty() || secret.len() > 1_024 || secret.chars().any(char::is_control) {
            return Err(QqError::InvalidInput("QQ AppSecret is invalid"));
        }
        let http = http_builder()
            .build()
            .map_err(|_| QqError::Unavailable("Unable to initialize the QQ HTTP client"))?;
        Ok(Self {
            app_id: app_id.into(),
            secret: secret.into(),
            http,
            api: api.into(),
            token: Mutex::new(None),
        })
    }

    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    pub fn verify(&self) -> Result<(), QqError> {
        self.authorization().map(|_| ())
    }

    pub fn send_text(
        &self,
        target: &QqTarget,
        text: &str,
        reply: QqReply,
    ) -> Result<QqReceipt, QqError> {
        if text.trim().is_empty() || text.chars().count() > MAX_TEXT_CHARS {
            return Err(QqError::InvalidInput(
                "QQ text must contain 1–2000 characters",
            ));
        }
        let (name, target_key) = target.message_route();
        let v2 = matches!(target, QqTarget::C2c(_) | QqTarget::Group(_));
        let mut body = Map::from_iter([("content".into(), json!(text))]);
        if v2 {
            body.insert("msg_type".into(), json!(0));
        }
        match reply {
            QqReply::Proactive => {}
            QqReply::Message { id, sequence } => {
                body.insert("msg_id".into(), json!(id));
                if v2 {
                    body.insert("msg_seq".into(), json!(sequence));
                }
            }
            QqReply::Event { id } => {
                body.insert("event_id".into(), json!(id));
            }
        }
        self.execute(
            name,
            json!({ "path": { (target_key): target.id() }, "body": body }),
        )
    }

    /// Execute a named operation against the fixed QQ API origin. The host must
    /// authorize the operation and its concrete destination before calling it.
    pub fn execute(&self, name: &str, arguments: Value) -> Result<QqReceipt, QqError> {
        let operation = operation(name).ok_or(QqError::InvalidInput("Unknown QQ operation"))?;
        let mut receipt = self.request(&operation.prepare(arguments)?)?;
        redact_upload_urls(&mut receipt.data);
        Ok(receipt)
    }

    pub(crate) fn authorization(&self) -> Result<String, QqError> {
        let mut cache = self
            .token
            .lock()
            .map_err(|_| QqError::Unavailable("QQ token cache is unavailable"))?;
        let now = Instant::now();
        if let Some(token) = cache.as_ref().filter(|token| now < token.refresh_at) {
            return Ok(token.value.clone());
        }
        let token = match self.fetch_token() {
            Ok(token) => token,
            Err(error @ QqError::Unavailable(_))
            | Err(
                error @ QqError::Rejected {
                    status: 429 | 500..=599,
                    ..
                },
            ) => {
                if let Some(token) = cache
                    .as_mut()
                    .filter(|token| Instant::now() < token.expires_at)
                {
                    token.refresh_at = token
                        .expires_at
                        .min(Instant::now() + Duration::from_secs(5));
                    return Ok(token.value.clone());
                }
                return Err(error);
            }
            Err(error) => return Err(error),
        };
        let value = token.value.clone();
        *cache = Some(token);
        Ok(value)
    }

    pub(crate) fn invalidate_token(&self, authorization: &str) -> Result<(), QqError> {
        let mut cache = self
            .token
            .lock()
            .map_err(|_| QqError::Unavailable("QQ token cache is unavailable"))?;
        if cache
            .as_ref()
            .is_some_and(|token| token.value == authorization)
        {
            *cache = None;
        }
        Ok(())
    }

    fn fetch_token(&self) -> Result<CachedToken, QqError> {
        let received_from = Instant::now();
        let response = self
            .http
            .post(format!("{}{TOKEN_PATH}", self.api))
            .json(&json!({"appId": self.app_id, "clientSecret": self.secret}))
            .send()
            .map_err(|_| QqError::Unavailable("Could not reach the QQ token endpoint"))?;
        let token = inspect_response(response, false, ReceiptKind::Json)?.data;
        let value = token["access_token"]
            .as_str()
            .filter(|value| {
                !value.is_empty()
                    && value.len() <= 8_192
                    && value.bytes().all(|byte| byte.is_ascii_graphic())
            })
            .ok_or(QqError::Unavailable("QQ did not issue an access token"))?;
        let seconds = token["expires_in"]
            .as_u64()
            .or_else(|| token["expires_in"].as_str()?.parse().ok())
            .filter(|seconds| (1..=604_800).contains(seconds))
            .ok_or(QqError::Unavailable(
                "QQ did not provide a valid token expiry",
            ))?;
        let expires_at = received_from + Duration::from_secs(seconds);
        Ok(CachedToken {
            value: format!("QQBot {value}"),
            refresh_at: expires_at - Duration::from_secs((seconds / 5).min(300)),
            expires_at,
        })
    }

    pub(crate) fn request(&self, request: &PreparedRequest) -> Result<QqReceipt, QqError> {
        self.with_authorization(|authorization| self.request_once(request, authorization))
    }

    fn with_authorization(
        &self,
        send: impl Fn(&str) -> Result<QqReceipt, QqError>,
    ) -> Result<QqReceipt, QqError> {
        let authorization = self.authorization()?;
        let receipt = send(&authorization);
        if matches!(
            receipt,
            Err(QqError::Rejected { status: 401, .. }
                | QqError::Rejected {
                    code: Some(TOKEN_EXPIRED),
                    ..
                })
        ) {
            self.invalidate_token(&authorization)?;
            return send(&self.authorization()?);
        }
        receipt
    }

    fn request_once(
        &self,
        request: &PreparedRequest,
        authorization: &str,
    ) -> Result<QqReceipt, QqError> {
        let mut builder = self
            .http
            .request(
                request.method.clone(),
                format!("{}{}", self.api, request.path),
            )
            .header("Authorization", authorization)
            .header("X-Union-Appid", &self.app_id)
            .query(&request.query);
        if request.path.starts_with("/interactions/") {
            builder = builder.header("X-Callback-AppID", &self.app_id);
        }
        if let Some(body) = &request.body {
            builder = builder.json(body);
        }
        let write = request.method != Method::GET;
        let response = builder.send().map_err(|_| uncertain(write, None))?;
        inspect_response(response, write, request.receipt)
    }

    pub(crate) fn send_multipart(
        &self,
        path: &str,
        boundary: &str,
        body: &[u8],
    ) -> Result<QqReceipt, QqError> {
        self.with_authorization(|authorization| {
            let response = self
                .http
                .post(format!("{}{path}", self.api))
                .header("Authorization", authorization)
                .header("X-Union-Appid", &self.app_id)
                .header(
                    "Content-Type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(body.to_vec())
                .send()
                .map_err(|_| uncertain(true, None))?;
            inspect_response(response, true, ReceiptKind::Message)
        })
    }

    pub(crate) fn discover_gateway(&self) -> Result<Value, QqError> {
        let mut request = PreparedRequest::get("/gateway/bot");
        match self.request(&request) {
            // Some QQ applications grant the generic discovery endpoint only.
            Err(QqError::Rejected {
                status: 403 | 404, ..
            }) => {
                request.path = "/gateway".into();
                self.request(&request).map(|receipt| receipt.data)
            }
            result => result.map(|receipt| receipt.data),
        }
    }
}

fn read_response(response: Response) -> Result<Value, ()> {
    let mut body = Vec::new();
    response
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|_| ())?;
    if body.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(());
    }
    if body.is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_slice(&body).map_err(|_| ())
}

fn inspect_response(
    response: Response,
    write: bool,
    expected: ReceiptKind,
) -> Result<QqReceipt, QqError> {
    let status = response.status();
    let header_trace = response
        .headers()
        .get("x-tps-trace-id")
        .and_then(|value| value.to_str().ok())
        .and_then(safe_trace);
    let parsed = read_response(response);
    let trace_id = header_trace.or_else(|| {
        parsed
            .as_ref()
            .ok()?
            .get("trace_id")?
            .as_str()
            .and_then(safe_trace)
    });
    let code = parsed.as_ref().ok().and_then(|body| {
        ["code", "err_code"].iter().find_map(|key| {
            body[*key]
                .as_i64()
                .or_else(|| body[*key].as_str()?.parse().ok())
                .filter(|code| *code != 0)
        })
    });
    if write && (status.is_server_error() || status == reqwest::StatusCode::REQUEST_TIMEOUT) {
        return Err(uncertain(true, trace_id));
    }
    if matches!(expected, ReceiptKind::Message) && matches!(code, Some(304023 | 304024)) {
        if let Ok(data) = parsed
            && audit_id(&data).is_some()
        {
            return Ok(QqReceipt { data, trace_id });
        }
        return Err(uncertain(write, trace_id));
    }
    if !status.is_success() || code.is_some() {
        return Err(QqError::Rejected {
            status: status.as_u16(),
            code,
            trace_id,
        });
    }
    let data = parsed.map_err(|()| uncertain(write, trace_id.clone()))?;
    let present = |data: &Value| data.as_str().is_some_and(|value| !value.is_empty());
    let valid = match expected {
        ReceiptKind::Json => data.is_object() || data.is_array(),
        ReceiptKind::Optional => data.is_null() || data.is_object() || data.is_array(),
        ReceiptKind::Message => present(&data["id"]) || audit_id(&data).is_some(),
        ReceiptKind::Media => present(&data["file_info"]) || present(&data["id"]),
        ReceiptKind::Upload => present(&data["upload_id"]),
    };
    if !valid {
        return Err(uncertain(write, trace_id));
    }
    Ok(QqReceipt { data, trace_id })
}

fn audit_id(data: &Value) -> Option<&str> {
    data["message_audit"]["audit_id"]
        .as_str()
        .or_else(|| data["data"]["message_audit"]["audit_id"].as_str())
        .filter(|id| !id.is_empty())
}

fn uncertain(write: bool, trace_id: Option<String>) -> QqError {
    if write {
        QqError::UnknownOutcome { trace_id }
    } else {
        QqError::Unavailable("QQ did not return a usable response")
    }
}

fn safe_trace(value: &str) -> Option<String> {
    (value.len() <= 128
        && !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c)))
    .then(|| value.to_owned())
}

pub(crate) fn redact_upload_urls(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.remove("presigned_url");
            fields.remove("preview_url");
            for value in fields.values_mut() {
                redact_upload_urls(value);
            }
        }
        Value::Array(values) => {
            for value in values {
                redact_upload_urls(value);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Cursor, Write},
        net::TcpListener,
        thread,
    };

    struct Request {
        route: String,
        authorization: Option<String>,
        app_id: Option<String>,
        content_type: Option<String>,
        body: Value,
        raw_body: Vec<u8>,
    }

    fn capture(stream: &mut impl Read) -> Request {
        let mut reader = BufReader::new(stream);
        let mut route = String::new();
        reader.read_line(&mut route).unwrap();
        let mut request = Request {
            route: route.trim_end().into(),
            authorization: None,
            app_id: None,
            content_type: None,
            body: Value::Null,
            raw_body: Vec::new(),
        };
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let Some((key, value)) = line.split_once(':') else {
                break;
            };
            match key.to_ascii_lowercase().as_str() {
                "authorization" => request.authorization = Some(value.trim().into()),
                "x-union-appid" => request.app_id = Some(value.trim().into()),
                "content-length" => length = value.trim().parse().unwrap(),
                "content-type" => request.content_type = Some(value.trim().into()),
                _ => {}
            }
        }
        if length != 0 {
            request.raw_body.resize(length, 0);
            reader.read_exact(&mut request.raw_body).unwrap();
            if request.content_type.as_deref() == Some("application/json") {
                request.body = serde_json::from_slice(&request.raw_body).unwrap();
            }
        }
        request
    }

    fn write_response(mut stream: impl Write, status: &str, body: &str, headers: &str) {
        let length = body.len();
        write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nX-Tps-Trace-Id: mock-id\r\n{headers}Connection: close\r\n\r\n{body}").unwrap();
        stream.flush().unwrap();
    }

    fn mock(
        replies: Vec<Option<(&'static str, &'static str)>>,
    ) -> (QqClient, thread::JoinHandle<Vec<Request>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let client = QqClient::for_test_loopback("1234", "secret", &endpoint).unwrap();
        let server = thread::spawn(move || {
            let mut captured = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                captured.push(capture(&mut stream));
                if let Some((status, body)) = reply {
                    write_response(stream, status, body, "");
                }
            }
            captured
        });
        (client, server)
    }

    #[test]
    fn authentication_rejection_refreshes_once_with_the_same_passive_sequence() {
        let (client, server) = mock(vec![
            Some(("200 OK", r#"{"access_token":"first","expires_in":"7200"}"#)),
            Some((
                "401 Unauthorized",
                r#"{"code":11244,"message":"old token"}"#,
            )),
            Some(("200 OK", r#"{"access_token":"second","expires_in":7200}"#)),
            Some(("200 OK", r#"{"id":"provider-message"}"#)),
            Some(("200 OK", r#"{"id":"another-message"}"#)),
        ]);
        let target = QqTarget::C2c("person".into());
        let reply = QqReply::Message {
            id: "ROBOT1.0_reply".into(),
            sequence: 3,
        };
        let receipt = client.send_text(&target, "hello", reply).unwrap();
        assert_eq!(receipt.message_id(), Some("provider-message"));
        assert_eq!(receipt.trace_id.as_deref(), Some("mock-id"));
        client
            .send_text(
                &QqTarget::Channel("channel".into()),
                "next",
                QqReply::Proactive,
            )
            .unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests[0].route, "POST /app/getAppAccessToken HTTP/1.1");
        assert_eq!(
            requests[0].body,
            json!({"appId":"1234", "clientSecret":"secret"})
        );
        assert_eq!(requests[1].route, "POST /v2/users/person/messages HTTP/1.1");
        assert_eq!(requests[1].authorization.as_deref(), Some("QQBot first"));
        assert_eq!(requests[3].authorization.as_deref(), Some("QQBot second"));
        assert_eq!(
            requests[1].body,
            json!({"content":"hello", "msg_type":0, "msg_id":"ROBOT1.0_reply", "msg_seq":3})
        );
        assert_eq!(requests[1].body, requests[3].body);
        assert_eq!(
            requests[4].route,
            "POST /channels/channel/messages HTTP/1.1"
        );
        assert_eq!(requests[4].app_id.as_deref(), Some("1234"));
        assert_eq!(requests[4].body, json!({"content":"next"}));
    }

    #[test]
    fn dropped_or_unusable_write_receipts_stay_unknown_and_are_never_retried() {
        let token = Some(("200 OK", r#"{"access_token":"fixture","expires_in":7200}"#));
        for reply in [
            None,
            Some(("200 OK", "{}")),
            Some(("500 Server Error", r#"{"message":"secret output"}"#)),
        ] {
            let (client, server) = mock(vec![token, reply]);
            let error = client
                .send_text(&QqTarget::Group("g".into()), "hello", QqReply::Proactive)
                .unwrap_err();
            assert!(error.is_unknown_outcome(), "{error}");
            assert!(!error.to_string().contains("secret output"));
            assert_eq!(server.join().unwrap().len(), 2);
        }
    }

    #[test]
    fn channel_audit_is_a_provider_receipt_with_no_message_id() {
        let (client, server) = mock(vec![
            Some(("200 OK", r#"{"access_token":"fixture","expires_in":7200}"#)),
            Some((
                "400 Bad Request",
                r#"{"code":304023,"data":{"message_audit":{"audit_id":"provider-audit"}}}"#,
            )),
        ]);
        let receipt = client
            .send_text(
                &QqTarget::Channel("channel".into()),
                "queued for review",
                QqReply::Proactive,
            )
            .unwrap();
        assert!(receipt.message_id().is_none());
        assert_eq!(receipt.audit_id(), Some("provider-audit"));
        assert_eq!(server.join().unwrap().len(), 2);
    }

    #[test]
    fn channel_image_places_binary_and_passive_reference_in_multipart() {
        let (client, server) = mock(vec![
            Some(("200 OK", r#"{"access_token":"fixture","expires_in":7200}"#)),
            Some(("200 OK", r#"{"id":"image-receipt"}"#)),
        ]);
        let image = b"\x89PNG\r\n\x1a\nfixture";
        let receipt = client
            .send_channel_image(
                "channel",
                "image.png",
                image,
                "caption",
                QqReply::Message {
                    id: "incoming".into(),
                    sequence: 1,
                },
            )
            .unwrap();
        assert_eq!(receipt.message_id(), Some("image-receipt"));
        let requests = server.join().unwrap();
        let upload = &requests[1];
        assert_eq!(upload.route, "POST /channels/channel/messages HTTP/1.1");
        let boundary = upload
            .content_type
            .as_deref()
            .unwrap()
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap();
        assert!(
            upload
                .raw_body
                .starts_with(format!("--{boundary}\r\n").as_bytes())
        );
        assert!(
            upload
                .raw_body
                .ends_with(format!("\r\n--{boundary}--\r\n").as_bytes())
        );
        assert!(
            upload
                .raw_body
                .windows(image.len())
                .any(|part| part == image)
        );
        assert!(
            String::from_utf8_lossy(&upload.raw_body)
                .contains("name=\"msg_id\"\r\n\r\nincoming\r\n")
        );
    }

    #[test]
    fn http_tls_upload_uses_only_the_signed_object_url_without_bot_credentials() {
        // This certificate is trusted only on the local test client. Both DNS
        // entries resolve to a loopback test listener without platform traffic.
        const CERT: &[u8] = include_bytes!("../tests/fixtures/qq-test-cert.pem");
        const KEY: &[u8] = include_bytes!("../tests/fixtures/qq-test-key.pem");
        const ROOT: &[u8] = include_bytes!("../tests/fixtures/qq-test-root.pem");
        const OBJECT_HOST: &str = "fixture.cos.ap-guangzhou.myqcloud.com";
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
        use std::sync::Arc;
        let server_cert = CertificateDer::from_pem_slice(CERT).unwrap();
        let server_key = PrivateKeyDer::from_pem_slice(KEY).unwrap();
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![server_cert], server_key)
        .unwrap();
        let tls = Arc::new(tls);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let mut client = QqClient::new("1234", "test-secret").unwrap();
        client.http = http_builder()
            .no_proxy()
            .resolve("api.bot.qq.com", address)
            .resolve(OBJECT_HOST, address)
            .tls_certs_merge([reqwest::Certificate::from_pem(ROOT).unwrap()])
            .build()
            .unwrap();
        let server = thread::spawn(move || {
            let parts = json!({"upload_id":"example", "block_size":2,"parts":[
                {"index":2,"presigned_url":format!("https://{OBJECT_HOST}/part/2?signature=fixture2")},
                {"index":1,"presigned_url":format!("https://{OBJECT_HOST}/part/1?signature=fixture1")}
            ]}).to_string();
            let replies = [
                Some(("200 OK", r#"{"access_token":"fixture","expires_in":7200}"#)),
                Some(("200 OK", parts.as_str())),
                Some(("200 OK", "")),
                Some(("204 No Content", "")),
                Some(("200 OK", "")),
                Some(("204 No Content", "")),
                Some(("200 OK", r#"{"file_info":"qq-media-receipt"}"#)),
                Some((
                    "409 Conflict",
                    r#"{"code":40034010,"message":"test-conflict"}"#,
                )),
                None,
            ];
            let mut requests = Vec::new();
            for reply in replies {
                let (stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let connection = rustls::ServerConnection::new(Arc::clone(&tls)).unwrap();
                let mut socket = rustls::StreamOwned::new(connection, stream);
                requests.push(capture(&mut socket));
                if let Some((status, body)) = reply {
                    write_response(socket, status, body, "");
                }
            }
            requests
        });
        let receipt = client
            .upload_chunked(
                &QqTarget::Group("group-1".into()),
                crate::MediaFileType::File,
                "abc.txt",
                Cursor::new(b"abc"),
            )
            .unwrap();
        assert_eq!(receipt.data["file_info"], "qq-media-receipt");
        let error = client
            .send_text(
                &QqTarget::Group("group-1".into()),
                "same sequence",
                QqReply::Message {
                    id: "reply".into(),
                    sequence: 1,
                },
            )
            .unwrap_err();
        assert!(matches!(
            error,
            QqError::Rejected {
                status: 409,
                code: Some(40034010),
                ..
            }
        ));
        assert!(!error.to_string().contains("test-conflict"));
        assert!(matches!(
            client.execute("bot.me", json!({})),
            Err(QqError::Unavailable(_))
        ));
        let requests = server.join().unwrap();
        assert_eq!(
            requests[1].route,
            "POST /v2/groups/group-1/upload_prepare HTTP/1.1"
        );
        assert_eq!(
            requests[1].body,
            json!({"file_type":4,"file_name":"abc.txt","file_size":3,
            "md5":"900150983cd24fb0d6963f7d28e17f72", "md5_10m":"900150983cd24fb0d6963f7d28e17f72", "sha1":"a9993e364706816aba3e25717850c26c9cd0d89d"})
        );
        for (index, fragment, seq) in [(2, b"ab".as_slice(), 1), (4, b"c".as_slice(), 2)] {
            let object = &requests[index];
            assert_eq!(
                object.route,
                format!("PUT /part/{seq}?signature=fixture{seq} HTTP/1.1")
            );
            assert!(object.authorization.is_none());
            assert!(object.app_id.is_none());
            assert_eq!(object.raw_body, fragment);
            let confirm = &requests[index + 1];
            assert_eq!(
                confirm.route,
                "POST /v2/groups/group-1/upload_part_finish HTTP/1.1"
            );
            assert_eq!(confirm.authorization.as_deref(), Some("QQBot fixture"));
            assert_eq!(confirm.body["part_index"], seq);
            assert_eq!(confirm.body["block_size"], fragment.len());
        }
        assert_eq!(requests[6].route, "POST /v2/groups/group-1/files HTTP/1.1");
        assert_eq!(requests[6].body, json!({"upload_id":"example"}));
        assert_eq!(requests[8].route, "GET /users/@me HTTP/1.1");
    }
}
