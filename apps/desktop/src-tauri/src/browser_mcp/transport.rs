use lunima_local::Result;
use reqwest::{
    StatusCode,
    blocking::{Client, RequestBuilder, Response},
    header::{ACCEPT, CONTENT_TYPE, HeaderValue},
    redirect::Policy,
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read},
    time::Duration,
};
use url::Url;
use uuid::Uuid;

const VERSION: &str = "2025-11-25";
// The 0.0.86 npm CLI reports the version of its Playwright core dependency on the wire.
const PLAYWRIGHT_VERSION: &str = "1.66.0-alpha-2026-11-18";
const SESSION_HEADER: &str = "mcp-session-id";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
const ACCEPT_TYPES: &str = "application/json, text/event-stream";
const MAX_BODY: u64 = 512 * 1024;
const SETUP_TIMEOUT: Duration = Duration::from_secs(6);
const PAGE_TIMEOUT: Duration = Duration::from_secs(30);
const INVALID: &str = "Playwright MCP 回执不符合协议。";
const UNAVAILABLE: &str = "Playwright MCP 连接中断或超时。请检查本机服务。";
const FORM_TOOL: &str = "browser_run_code_unsafe";

pub(super) struct Session {
    endpoint: Url,
    client: Client,
    session_id: HeaderValue,
    version: &'static str,
    form_tool: bool,
}

impl Session {
    pub(super) fn open(endpoint: Url) -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(2))
            .build()
            .map_err(|_| UNAVAILABLE)?;
        let request_id = Uuid::new_v4().to_string();
        let response = send(client.post(endpoint.clone()).timeout(SETUP_TIMEOUT).json(&json!({
            "jsonrpc":"2.0", "id":request_id, "method":"initialize",
            "params":{"protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"Lunima Desktop","version":env!("CARGO_PKG_VERSION")}}
        })))?;
        let session_id = session_header(&response)?;
        let init = response_json(response, &request_id)?;
        let version = match init["protocolVersion"].as_str() {
            Some(VERSION) => VERSION,
            Some("2025-06-18") => "2025-06-18",
            Some("2025-03-26") => "2025-03-26",
            _ => return Err("Playwright MCP 协议版本不受支持。".into()),
        };
        let mut session = Self {
            endpoint,
            client,
            session_id,
            version,
            form_tool: false,
        };
        if init["serverInfo"]["name"] != "Playwright"
            || init["serverInfo"]["version"] != PLAYWRIGHT_VERSION
            || !init["capabilities"]["tools"].is_object()
        {
            return Err("此连接需要受支持的 Playwright MCP 0.0.86。".into());
        }
        let initialized = send(session.post(SETUP_TIMEOUT).json(&json!({
            "jsonrpc":"2.0", "method":"notifications/initialized"
        })))?;
        if initialized.status() != StatusCode::ACCEPTED {
            return Err(INVALID.into());
        }
        session.form_tool = session.discover()?;
        Ok(session)
    }

    fn post(&self, timeout: Duration) -> RequestBuilder {
        self.client
            .post(self.endpoint.clone())
            .timeout(timeout)
            .header(SESSION_HEADER, self.session_id.clone())
            .header(PROTOCOL_HEADER, self.version)
    }

    fn request(&self, id: &str, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let response = send(self.post(timeout).json(&json!({
            "jsonrpc":"2.0", "id":id, "method":method, "params":params
        })))?;
        response_json(response, id)
    }

    fn discover(&self) -> Result<bool> {
        let mut cursor = None;
        let mut seen = std::collections::HashSet::new();
        let mut navigate = false;
        let mut evaluate = false;
        let mut form_tool = false;
        for _ in 0..8 {
            let params = cursor.map_or_else(|| json!({}), |cursor| json!({"cursor":cursor}));
            let result = self.request(
                &Uuid::new_v4().to_string(),
                "tools/list",
                params,
                SETUP_TIMEOUT,
            )?;
            for tool in result["tools"].as_array().ok_or(INVALID)? {
                let (found, field) = match tool["name"].as_str() {
                    Some("browser_navigate") => (&mut navigate, "url"),
                    Some("browser_evaluate") => (&mut evaluate, "function"),
                    Some(FORM_TOOL) => {
                        let schema = &tool["inputSchema"];
                        if form_tool
                            || schema["type"] != "object"
                            || schema["properties"]["code"]["type"] != "string"
                        {
                            return Err(INVALID.into());
                        }
                        form_tool = true;
                        continue;
                    }
                    _ => continue,
                };
                let schema = &tool["inputSchema"];
                if *found
                    || schema["type"] != "object"
                    || schema["properties"][field]["type"] != "string"
                    || !schema["required"]
                        .as_array()
                        .is_some_and(|names| names.iter().any(|name| name == field))
                {
                    return Err(INVALID.into());
                }
                *found = true;
            }
            let Some(next) = result.get("nextCursor") else {
                return if navigate && evaluate {
                    Ok(form_tool)
                } else {
                    Err("Playwright MCP 未提供所需的网页读取操作。".into())
                };
            };
            let next = next
                .as_str()
                .filter(|next| !next.is_empty() && next.len() <= 2048)
                .ok_or(INVALID)?
                .to_owned();
            if !seen.insert(next.clone()) {
                return Err(INVALID.into());
            }
            cursor = Some(next);
        }
        Err(INVALID.into())
    }

    pub(super) fn call(&self, id: &str, name: &str, arguments: Value) -> Result<String> {
        let result = self.request(
            id,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
            PAGE_TIMEOUT,
        )?;
        if result
            .get("isError")
            .is_some_and(|is_error| is_error != false)
        {
            return Err("Playwright MCP 未完成网页操作。".into());
        }
        let content = result["content"].as_array().ok_or(INVALID)?;
        let [part] = content.as_slice() else {
            return Err(INVALID.into());
        };
        if part["type"] != "text" {
            return Err(INVALID.into());
        }
        Ok(part["text"].as_str().ok_or(INVALID)?.to_owned())
    }

    pub(super) fn run_form(&self, id: &str, code: String) -> Result<String> {
        if !self.form_tool {
            return Err("Playwright MCP 未提供所需的表单操作。".into());
        }
        self.call(id, FORM_TOOL, json!({"code": code}))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self
            .client
            .delete(self.endpoint.clone())
            .timeout(Duration::from_secs(2))
            .header(SESSION_HEADER, self.session_id.clone())
            .header(PROTOCOL_HEADER, self.version)
            .header(ACCEPT, ACCEPT_TYPES)
            .send();
    }
}

fn send(request: RequestBuilder) -> Result<Response> {
    let response = request
        .header(ACCEPT, ACCEPT_TYPES)
        .send()
        .map_err(|_| UNAVAILABLE)?;
    if !response.status().is_success() {
        return Err(format!("Playwright MCP 返回 HTTP {}。", response.status().as_u16()).into());
    }
    Ok(response)
}

fn session_header(response: &Response) -> Result<HeaderValue> {
    let headers = response.headers().get_all(SESSION_HEADER);
    let mut values = headers.iter();
    let session = values.next().ok_or("Playwright MCP 未建立独立的会话。")?;
    let bytes = session.as_bytes();
    if values.next().is_some()
        || bytes.is_empty()
        || bytes.len() > 1024
        || !bytes.iter().all(|b| (0x21..=0x7e).contains(b))
    {
        return Err(INVALID.into());
    }
    Ok(session.clone())
}

fn response_json(response: Response, id: &str) -> Result<Value> {
    let media_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let mut reader = response.take(MAX_BODY + 1);
    if media_type == "text/event-stream" {
        return read_sse(&mut BufReader::new(reader), id);
    }
    if media_type != "application/json" {
        return Err(INVALID.into());
    }
    let mut body = Vec::new();
    reader.read_to_end(&mut body).map_err(|_| UNAVAILABLE)?;
    if body.len() as u64 > MAX_BODY {
        return Err(INVALID.into());
    }
    envelope(&body, id, false)?.ok_or_else(|| INVALID.into())
}

fn read_sse(reader: &mut impl BufRead, id: &str) -> Result<Value> {
    let mut line = String::new();
    let mut data = String::new();
    let mut total = 0;
    loop {
        line.clear();
        let bytes = reader.read_line(&mut line).map_err(|_| UNAVAILABLE)?;
        total += bytes as u64;
        if bytes == 0 || total > MAX_BODY {
            return Err(INVALID.into());
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if !data.trim().is_empty()
                && let Some(value) = envelope(data.as_bytes(), id, true)?
            {
                return Ok(value);
            }
            data.clear();
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
            data.push('\n');
        }
    }
}

fn envelope(body: &[u8], id: &str, allow_notifications: bool) -> Result<Option<Value>> {
    let mut value: Value = serde_json::from_slice(body).map_err(|_| INVALID)?;
    let object = value.as_object_mut().ok_or(INVALID)?;
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(INVALID.into());
    }
    if allow_notifications
        && !object.contains_key("id")
        && object.get("method").is_some_and(Value::is_string)
        && !object.contains_key("result")
        && !object.contains_key("error")
    {
        return Ok(None);
    }
    if object.get("id").and_then(Value::as_str) != Some(id) || object.contains_key("method") {
        return Err(INVALID.into());
    }
    match (object.remove("result"), object.remove("error")) {
        (Some(result), None) if result.is_object() => Ok(Some(result)),
        (None, Some(error)) if error["message"].is_string() && error["code"].is_i64() => {
            Err("Playwright MCP 拒绝了网页操作。".into())
        }
        _ => Err(INVALID.into()),
    }
}
