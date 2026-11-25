use super::*;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};

const URL: &str = "https://site.test/article";

pub(super) fn workspace() -> Result<(tempfile::TempDir, BrowserMcp)> {
    let workspace = tempfile::tempdir()?;
    let location = workspace.path().join("state.sqlite");
    let _kernel = lunima_core::Kernel::open_database(&lunima_core::Database::sqlite(&location))?;
    Connection::open(&location)?.execute_batch(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../crates/lunima-local/src/executor/conversations.sql"
    )))?;
    let plugin = BrowserMcp::new(workspace.path().to_path_buf());
    Ok((workspace, plugin))
}

pub(super) fn config(endpoint: String) -> BrowserConfig {
    BrowserConfig {
        endpoint,
        origin: "https://SITE.test:443/".into(),
        allow_forms: false,
    }
}

#[test]
fn browser_mcp_only_exposes_the_current_owner_room_revision() -> Result<()> {
    let (_workspace, plugin) = workspace()?;
    let room = Uuid::new_v4();
    let mut owner = chat::context(&room.to_string())?;
    let sibling = chat::context(&Uuid::new_v4().to_string())?;
    let grant = plugin
        .change(room, Some(config("http://127.0.0.1:4800/mcp".into())), None)?
        .unwrap();
    assert_eq!(grant.origin, "https://site.test");
    assert_eq!(
        plugin.revision_for_context(&owner)?,
        Some(grant.revision.clone())
    );
    assert!(plugin.revision_for_context(&sibling)?.is_none());
    owner.subject = "other-account".into();
    assert!(plugin.revision_for_context(&owner)?.is_none());
    assert!(plugin.change(room, None, Some("obsolete")).is_err());

    let invalid = plugin
        .execute(
            &grant.revision,
            "op",
            OPERATION,
            json!({"url":"https://site.test.evil/a"}),
        )
        .unwrap_err();
    assert!(invalid.is::<chat::Rejected>());
    assert!(
        plugin
            .execute(
                &grant.revision,
                "op",
                "browser_evaluate",
                json!({"function":"() => 1"})
            )
            .is_err()
    );

    let db = plugin.db()?;
    db.execute(
        "INSERT INTO desktop_rooms(room,scoped) VALUES (?1,1)",
        [room.to_string()],
    )?;
    db.execute(
        "UPDATE desktop_rooms SET archived=1 WHERE room=?1",
        [room.to_string()],
    )?;
    assert!(!plugin.revision_is_active(&grant.revision)?);
    assert!(
        plugin
            .change(room, Some(config("http://127.0.0.1:4800/mcp".into())), None)
            .is_err()
    );
    Ok(())
}

#[test]
fn browser_mcp_rejects_endpoint_aliases_credentials_and_site_path_grants() {
    for bad in [
        "https://localhost/mcp",
        "http://[::ffff:127.0.0.1]:42/mcp",
        "http://127.1:42/mcp",
        "http://2130706433:42/mcp",
        "http://127.0.0.1@127.0.0.1/mcp",
        "http://@127.0.0.1/mcp",
        "http://127.0.0.1/mcp?q=x",
        "http://127.0.0.1/mcp#x",
        "http://127.0.0.1.evil/mcp",
        "http://127.0.0.1:0/mcp",
        "http://127.0.0.1:/mcp",
        "file:///mcp",
        "http://127.0.0.1\\@evil/a",
    ] {
        assert!(endpoint_url(bad).is_err(), "allowed {bad}");
    }
    for good in ["http://127.0.0.1:42/mcp", "https://[::1]:42/mcp"] {
        assert_eq!(endpoint_url(good).unwrap().as_str(), good);
    }
    for bad in [
        "https://site.test/path",
        "https://site.test/.",
        "https://site.test/?",
        "file://site.test/",
    ] {
        assert!(site_origin(bad).is_err());
    }
}

#[test]
fn browser_mcp_keeps_long_receipts_as_complete_json() -> Result<()> {
    let snapshot = "字😀\n\"\\\u{1f}".repeat(1000);
    let encoded = planner_receipt(PageText {
        url: URL.into(),
        snapshot: snapshot.clone(),
        truncated: false,
    })?;
    assert!(encoded.chars().count() <= MAX_PLANNER_RECEIPT_CHARS);
    let decoded: PageText = serde_json::from_str(&encoded)?;
    assert_eq!(decoded.url, URL);
    assert!(decoded.truncated);
    assert!(snapshot.starts_with(&decoded.snapshot));
    assert!(!decoded.snapshot.is_empty());
    Ok(())
}

#[test]
fn browser_mcp_discards_body_if_the_main_document_changed() -> Result<()> {
    let expected = Url::parse(URL)?;
    for changed in ["https://other.test/", "https://site.test/other-article"] {
        let unverified = json!({"url":changed,"snapshot":"unverified text","truncated":false});
        let err = page_text(&format!("### Result\n{unverified}"), &expected).unwrap_err();
        assert_eq!(err.to_string(), UNVERIFIED);

        let matching = json!({"url":URL,"snapshot":"stale text","truncated":false});
        let err = page_text(
            &format!("### Result\n{matching}\n### Page\n- Page URL: {changed}"),
            &expected,
        )
        .unwrap_err();
        assert_eq!(err.to_string(), UNVERIFIED);
    }
    Ok(())
}

struct HttpRequest {
    method: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

fn read_request(socket: &mut TcpStream) -> HttpRequest {
    socket
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let method = line.split_ascii_whitespace().next().unwrap().to_owned();
    let mut headers = BTreeMap::new();
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line.trim().is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
    let bytes = headers
        .get("content-length")
        .map_or(0, |len| len.parse().unwrap());
    let mut body = vec![0; bytes];
    reader.read_exact(&mut body).unwrap();
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    HttpRequest {
        method,
        headers,
        body,
    }
}

fn write_response(socket: &mut TcpStream, status: &str, headers: &str, body: &str) {
    write!(
        socket,
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    )
    .unwrap();
    socket.flush().unwrap();
}

pub(super) fn ok(socket: &mut TcpStream, id: &Value, result: Value, headers: &str) {
    write_response(
        socket,
        "200 OK",
        &format!("Content-Type: application/json\r\n{headers}"),
        &json!({"jsonrpc":"2.0","id":id,"result":result}).to_string(),
    );
}

pub(super) fn tool_text(text: String) -> Value {
    json!({"content":[{"type":"text","text":text}]})
}

pub(super) fn serve(
    listener: TcpListener,
    handle: impl Fn(&mut TcpStream, Value) + Send + 'static,
) -> thread::JoinHandle<Vec<String>> {
    thread::spawn(move || {
        let mut called = Vec::new();
        for incoming in listener.incoming() {
            let mut socket = incoming.unwrap();
            let HttpRequest {
                method,
                headers,
                body,
            } = read_request(&mut socket);
            assert_eq!(headers["accept"], "application/json, text/event-stream");
            let rpc = if method == "DELETE" {
                "DELETE"
            } else {
                body["method"].as_str().unwrap()
            };
            called.push(rpc.to_owned());
            if rpc != "initialize" {
                assert_eq!(headers["mcp-session-id"], "test-dedicated-session");
                assert_eq!(headers["mcp-protocol-version"], "2025-11-25");
            }
            match rpc {
                "initialize" => {
                    assert!(!headers.contains_key("mcp-session-id"));
                    assert_eq!(body["params"]["capabilities"], json!({}));
                    ok(
                        &mut socket,
                        &body["id"],
                        json!({
                            "protocolVersion":"2025-11-25", "capabilities":{"tools":{}},
                        "serverInfo":{"name":"Playwright","version":"1.66.0-alpha-2026-11-18"}
                        }),
                        "Mcp-Session-Id: test-dedicated-session\r\n",
                    );
                }
                "notifications/initialized" => {
                    assert!(body.get("id").is_none());
                    write_response(&mut socket, "202 Accepted", "", "");
                }
                "tools/list" => {
                    let tools = [("browser_navigate", "url"), ("browser_evaluate", "function"), ("browser_run_code_unsafe", "code")].map(|(name, key)| {
                        json!({"name":name,"inputSchema":{"type":"object","properties":{(key):{"type":"string"}},"required":[key]}})
                    });
                    ok(&mut socket, &body["id"], json!({"tools":tools}), "");
                }
                "tools/call" => {
                    called.push(body["params"]["name"].as_str().unwrap().into());
                    handle(&mut socket, body);
                }
                "DELETE" => {
                    write_response(&mut socket, "200 OK", "", "");
                    break;
                }
                _ => panic!("unexpected MCP request {rpc}"),
            }
        }
        called
    })
}

pub(super) fn test_endpoint() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    (listener, endpoint)
}

#[test]
fn browser_mcp_correlates_sse_and_json_and_returns_verified_text() -> Result<()> {
    let (_workspace, plugin) = workspace()?;
    let (listener, endpoint) = test_endpoint();
    let server = serve(listener, |socket, body| {
        match body["params"]["name"].as_str().unwrap() {
            "browser_navigate" => {
                assert_eq!(body["id"], "operation-1");
                assert_eq!(body["params"]["arguments"], json!({"url":URL}));
                let result = tool_text(format!(
                    "### Page\n- Page URL: {URL}\n### Events\nprivate browser metadata"
                ));
                let response = json!({"jsonrpc":"2.0","id":body["id"],"result":result});
                write_response(
                    socket,
                    "200 OK",
                    "Content-Type: text/event-stream; charset=utf-8\r\n",
                    &format!(
                        ": heartbeat\r\nid: testcursor\r\ndata:\r\n\r\nevent: message\r\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}}\r\n\r\nevent: message\r\ndata: {response}\r\n\r\n"
                    ),
                );
            }
            "browser_evaluate" => {
                assert_eq!(body["id"], "operation-1:read");
                let args = body["params"]["arguments"].as_object().unwrap();
                assert_eq!(args.len(), 1);
                let expression = args["function"].as_str().unwrap();
                assert!(expression.contains("location.href"));
                assert!(expression.contains(URL));
                assert!(expression.contains("document.body.innerText"));
                let page = json!({"url":URL,"snapshot":"公开页面中的可引用内容","truncated":false});
                ok(
                    socket,
                    &body["id"],
                    tool_text(format!(
                        "### Result\n{page}\n### Events\nprivate browser metadata"
                    )),
                    "",
                );
            }
            unexpected => panic!("unexpected tool {unexpected}"),
        }
    });
    let grant = plugin
        .change(Uuid::new_v4(), Some(config(endpoint)), None)?
        .unwrap();
    let received = plugin.execute(
        &grant.revision,
        "operation-1",
        OPERATION,
        json!({"url":URL}),
    );
    let calls = server.join().unwrap();
    assert_eq!(
        calls,
        [
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call",
            "browser_navigate",
            "tools/call",
            "browser_evaluate",
            "DELETE"
        ]
    );
    let received = received?;
    assert_eq!(
        serde_json::from_str::<Value>(&received)?,
        json!({"url":URL,"snapshot":"公开页面中的可引用内容","truncated":false})
    );
    assert!(plugin.definition("browser_run_code").is_none());
    Ok(())
}

#[test]
fn browser_mcp_withholds_redirect_and_never_replays_unconfirmed_navigation() -> Result<()> {
    let (_workspace, plugin) = workspace()?;
    for result in ["redirect", "wrong-rpc-id", "disconnect"] {
        let (listener, endpoint) = test_endpoint();
        let server = serve(listener, move |socket, body| {
            assert_eq!(body["params"]["name"], "browser_navigate");
            match result {
                "redirect" => ok(socket, &body["id"], tool_text("### Page\n- Page URL: https://other.test/\n### Snapshot\nprivate cross-origin data".into()), ""),
                "wrong-rpc-id" => ok(socket, &json!("other-operation"), tool_text("private other reply".into()), ""),
                "disconnect" => (),
                _ => unreachable!(),
            }
        });
        let grant = plugin
            .change(Uuid::new_v4(), Some(config(endpoint)), None)?
            .unwrap();
        let err = plugin
            .execute(
                &grant.revision,
                "operation-2",
                OPERATION,
                json!({"url":URL}),
            )
            .unwrap_err();
        assert!(!err.to_string().contains("private"));
        assert!(!err.is::<chat::Rejected>());
        assert!(matches!(
            plugin.reconcile_read(OPERATION),
            Reconciliation::Unknown(_)
        ));
        assert_eq!(
            server.join().unwrap(),
            [
                "initialize",
                "notifications/initialized",
                "tools/list",
                "tools/call",
                "browser_navigate",
                "DELETE"
            ]
        );
    }
    Ok(())
}

#[test]
fn browser_mcp_revocation_during_read_withholds_result() -> Result<()> {
    let (workspace, plugin) = workspace()?;
    let room = Uuid::new_v4();
    let (listener, endpoint) = test_endpoint();
    let grant = plugin.change(room, Some(config(endpoint)), None)?.unwrap();
    let second = BrowserMcp::new(workspace.path().to_path_buf());
    let revision = grant.revision.clone();
    let server = serve(listener, move |socket, body| {
        let text = if body["params"]["name"] == "browser_navigate" {
            format!("### Page\n- Page URL: {URL}")
        } else {
            second.change(room, None, Some(&revision)).unwrap();
            format!(
                "### Result\n{}",
                json!({"url":URL,"snapshot":"private late result","truncated":false})
            )
        };
        ok(socket, &body["id"], tool_text(text), "");
    });
    let err = plugin
        .execute(&grant.revision, "op", OPERATION, json!({"url":URL}))
        .unwrap_err();
    assert_eq!(err.to_string(), REVOKED);
    assert!(plugin.access(room)?.is_none());
    assert_eq!(server.join().unwrap().last().unwrap(), "DELETE");
    Ok(())
}

#[test]
fn browser_mcp_never_follows_http_redirects_from_the_mcp_endpoint() -> Result<()> {
    let (_workspace, plugin) = workspace()?;
    let (listener, endpoint) = test_endpoint();
    let (redirect_target, redirected_endpoint) = test_endpoint();
    redirect_target.set_nonblocking(true)?;
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let first = read_request(&mut socket);
        assert_eq!(first.body["method"], "initialize");
        write_response(
            &mut socket,
            "307 Temporary Redirect",
            &format!("Location: {redirected_endpoint}\r\n"),
            "",
        );
    });
    let grant = plugin
        .change(Uuid::new_v4(), Some(config(endpoint)), None)?
        .unwrap();
    let err = plugin
        .execute(&grant.revision, "op", OPERATION, json!({"url":URL}))
        .unwrap_err();
    server.join().unwrap();
    assert!(err.is::<chat::Rejected>());
    assert!(err.to_string().contains("307"));
    assert_eq!(
        redirect_target.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    Ok(())
}
