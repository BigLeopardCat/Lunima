use super::super::*;
use std::{
    cell::{Cell, RefCell},
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    thread,
};

fn persisted_provider(root: &Path, address: SocketAddr) -> Result<(Provider, Selection)> {
    persisted_profile(root, &format!("http://{address}/v1/chat/completions/"))
}

fn persisted_profile(root: &Path, base_url: &str) -> Result<(Provider, Selection)> {
    // Write the pre-update profile format directly, then reopen it through the normal selection path.
    let profile = Uuid::new_v4().to_string();
    Vault::open(root)?.save(
        &storage_key(&profile)?,
        &json!({
            "name": "old local profile", "base_url": base_url,
            "key": "synthetic-key", "models": ["fixture"]
        }),
    )?;
    Ok((
        Provider::new(root.into())?,
        Selection {
            profile,
            model: "fixture".into(),
        },
    ))
}

fn answer_once(listener: TcpListener, response: &'static str) -> thread::JoinHandle<Result<Value>> {
    thread::spawn(move || {
        let mut stream = accept(&listener)?;
        let request = attachment_test::read_request(&mut stream)?;
        stream.write_all(response.as_bytes())?;
        Ok(request)
    })
}

fn accept(listener: &TcpListener) -> Result<TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(4)))?;
                return Ok(stream);
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

#[test]
fn classifies_dns_tls_and_proxy_setup_without_exposing_the_error_chain() -> Result<()> {
    struct NoDns;
    impl reqwest::dns::Resolve for NoDns {
        fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
            Box::pin(async { Err("sensitive resolver detail".into()) })
        }
    }
    let http = Client::builder()
        .no_proxy()
        .dns_resolver(std::sync::Arc::new(NoDns))
        .build()?;
    let error = http
        .post("http://fixture.invalid/?secret=value")
        .send()
        .unwrap_err();
    let failure = super::Failure::classify(&error);
    assert_eq!(failure.status().key(), "dns_error");
    assert!(!failure.retryable());
    assert!(!failure.message().contains("sensitive") && !failure.message().contains("secret"));

    for (expected, retryable) in [
        ("proxy_error", false),
        ("tls_error", false),
        ("tls_interrupted", true),
    ] {
        let proxy = expected == "proxy_error";
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let server = thread::spawn(move || -> Result<()> {
            let mut stream = accept(&listener)?;
            let mut prefix = [0; 8];
            stream.read_exact(&mut prefix)?;
            if proxy {
                assert_eq!(&prefix, b"CONNECT ");
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                while reader.read_line(&mut line)? > 0 && line != "\r\n" {
                    line.clear();
                }
                stream.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")?;
            } else {
                let len = u16::from_be_bytes([prefix[3], prefix[4]]) as usize;
                stream.read_exact(&mut vec![0; len - 3])?;
                if !retryable {
                    // Fatal TLS handshake_failure alert in response to ClientHello.
                    stream.write_all(&[21, 3, 3, 0, 2, 2, 40])?;
                }
            }
            Ok(())
        });
        let (client, target) = if proxy {
            (
                Client::builder()
                    .proxy(reqwest::Proxy::https(format!("http://{address}"))?)
                    .build()?,
                "https://fixture.invalid/".into(),
            )
        } else {
            (
                Client::builder().no_proxy().build()?,
                format!("https://{address}/"),
            )
        };
        let error = client.post(target).send().unwrap_err();
        let failure = super::Failure::classify(&error);
        assert_eq!(failure.status().key(), expected);
        assert_eq!(failure.retryable(), retryable);
        server.join().unwrap()?;
    }
    Ok(())
}

#[test]
fn interrupted_tls_reconnects_before_one_post_and_untrusted_certificates_stay_terminal()
-> Result<()> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    use std::sync::Arc;
    const CERT: &[u8] = include_bytes!(
        "../../../../../../../crates/lunima-qq-plugin/tests/fixtures/qq-test-cert.pem"
    );
    const KEY: &[u8] = include_bytes!(
        "../../../../../../../crates/lunima-qq-plugin/tests/fixtures/qq-test-key.pem"
    );
    const ROOT: &[u8] = include_bytes!(
        "../../../../../../../crates/lunima-qq-plugin/tests/fixtures/qq-test-root.pem"
    );
    const HOST: &str = "fixture.cos.ap-guangzhou.myqcloud.com";
    let tls = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_slice(CERT)?],
            PrivateKeyDer::from_pem_slice(KEY)?,
        )?,
    );
    for trust_fixture in [true, false] {
        let workspace = tempfile::tempdir()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let (mut provider, selection) = persisted_profile(
            workspace.path(),
            &format!("https://{HOST}:{}/v1/", address.port()),
        )?;
        let client = Client::builder()
            .no_proxy()
            .resolve(HOST, address)
            .retry(reqwest::retry::never());
        provider.http = if trust_fixture {
            client.tls_certs_merge([reqwest::Certificate::from_pem(ROOT)?])
        } else {
            client
        }
        .build()?;
        let tls = Arc::clone(&tls);
        let server = thread::spawn(move || -> Result<()> {
            if trust_fixture {
                // Close only after consuming the ClientHello, before any HTTP can arrive.
                let mut first = accept(&listener)?;
                let mut header = [0; 5];
                first.read_exact(&mut header)?;
                assert_eq!(header[0], 22);
                let mut hello = vec![0; u16::from_be_bytes([header[3], header[4]]) as usize];
                first.read_exact(&mut hello)?;
                assert_eq!(hello[0], 1);
            }
            let raw = accept(&listener)?;
            let mut stream = rustls::StreamOwned::new(rustls::ServerConnection::new(tls)?, raw);
            if trust_fixture {
                let request =
                    attachment_test::read_chat_request(&mut stream, Some("synthetic-key"))?;
                assert_eq!(request["model"], "fixture");
                stream.write_all(concat!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n",
                    r#"{"choices":[{"message":{"content":"ready"}}]}"#
                ).as_bytes())?;
                stream.conn.send_close_notify();
                stream.flush()?;
            } else {
                assert!(
                    !matches!(stream.read(&mut [0; 1]), Ok(1)),
                    "an untrusted server received HTTP data"
                );
            }
            Ok(())
        });
        let retries = Cell::new(0);
        let before_retry = || {
            retries.set(retries.get() + 1);
            Ok(())
        };
        let turn = ModelTurn {
            before_retry: &before_retry,
            ..standalone_turn("room", &selection, &[], &[])
        };
        let result = provider.complete_turn(turn, None);
        if trust_fixture {
            assert_eq!(result?, "ready");
            assert_eq!(retries.get(), 1);
        } else {
            let error = result.unwrap_err();
            assert!(error.is::<ModelUndelivered>() && error.to_string().contains("TLS"));
            assert_eq!(retries.get(), 0);
        }
        server.join().unwrap()?;
    }
    Ok(())
}

#[test]
fn context_budget_changes_the_wire_request_and_persists_provider_usage() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let (provider, selection) = persisted_provider(root, listener.local_addr()?)?;
    crate::model_context::context(root, Some("room"), Some(8192))?;
    let messages = [
        Message {
            role: "system",
            content: "保留不变的系统指令".into(),
        },
        Message {
            role: "user",
            content: "本轮已授权资料".into(),
        },
        Message {
            role: "user",
            content: "旧上下文保留原文出处。".repeat(2000),
        },
        Message {
            role: "assistant",
            content: "可以优先保留的近一轮回复".into(),
        },
        Message {
            role: "user",
            content: "当前问题里的独特原文，请保持不变。".into(),
        },
    ];
    let overfull = [Message {
        role: "user",
        content: "当前消息".repeat(6000),
    }];
    assert!(
        provider
            .complete_turn(standalone_turn("room", &selection, &overfull, &[]), None)
            .unwrap_err()
            .is::<ModelUndelivered>()
    );
    listener.set_nonblocking(true)?;
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let server = answer_once(
        listener,
        concat!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n",
            r#"{"choices":[{"message":{"content":"ready"}}],"usage":{"prompt_tokens":4321,"completion_tokens":17}}"#
        ),
    );
    let turn = ModelTurn {
        history: 2..4,
        ..standalone_turn("room", &selection, &messages, &[])
    };
    assert_eq!(provider.complete_turn(turn, None)?, "ready");
    let request = server.join().unwrap()?;
    assert_eq!(request["max_tokens"], 1024);
    assert!(request["tools"].is_array());
    let sent = request["messages"].as_array().unwrap();
    assert!(
        sent[0]["content"]
            .as_str()
            .unwrap()
            .contains(&messages[0].content)
    );
    assert_eq!(sent[1]["content"], messages[1].content);
    let excerpt = sent[2]["content"].as_str().unwrap();
    assert!(excerpt.contains("原文节选") && excerpt.len() < messages[2].content.len());
    assert_eq!(sent.last().unwrap()["content"], messages[4].content);
    let usage = crate::model_context::context(root, Some("room"), None)?;
    assert_eq!(usage.sent_window_tokens, Some(8192));
    assert!(usage.estimated_input_tokens.unwrap() <= 8192 - 1024);
    assert_eq!(usage.provider_input_tokens, Some(4321));
    assert_eq!(usage.provider_output_tokens, Some(17));
    assert_eq!(usage.compressed_messages, 1);
    Ok(())
}

#[test]
fn a_request_without_response_headers_times_out_without_resubmission() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let (release, hold) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || -> Result<()> {
        let mut stream = accept(&listener)?;
        attachment_test::read_request(&mut stream)?;
        let _ = hold.recv_timeout(Duration::from_secs(8));
        Ok(())
    });
    let error = Client::builder()
        .no_proxy()
        .build()?
        .post(format!("http://{address}/v1/chat/completions"))
        .json(&serde_json::json!({"model":"fixture","messages":[]}))
        .timeout(Duration::from_millis(500))
        .send()
        .unwrap_err();
    let _ = release.send(());
    server.join().unwrap()?;
    let failure = super::Failure::classify(&error);
    assert_eq!(failure.status().key(), "timeout");
    assert!(failure.message().contains("HTTP 响应头"));
    assert!(!failure.retryable());
    Ok(())
}

#[test]
fn restarted_profile_retries_refused_connection_before_one_planning_post() -> Result<()> {
    let root = tempfile::tempdir()?;
    let reserved = TcpListener::bind("127.0.0.1:0")?;
    let address = reserved.local_addr()?;
    let (provider, selection) = persisted_provider(root.path(), address)?;
    drop(reserved);
    let server = RefCell::new(None);
    let before_retry = || {
        assert!(server.borrow().is_none(), "only one connection retry");
        let listener = TcpListener::bind(address)?;
        *server.borrow_mut() = Some(answer_once(
            listener,
            concat!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\n\r\n",
                r#"{"choices":[{"message":{"content":"ready"}}]}"#
            ),
        ));
        Ok(())
    };
    let messages = [Message {
        role: "user",
        content: "Synthetic public question".into(),
    }];
    let turn = ModelTurn {
        before_retry: &before_retry,
        ..standalone_turn("room", &selection, &messages, &[])
    };
    assert_eq!(provider.complete_turn(turn, None)?, "ready");
    let request = server.into_inner().unwrap().join().unwrap()?;
    assert!(request["tools"].is_array());
    assert_eq!(
        request["messages"].as_array().unwrap().last().unwrap()["content"],
        messages[0].content
    );
    Ok(())
}

#[test]
fn cancellation_during_connect_backoff_blocks_retry() -> Result<()> {
    let root = tempfile::tempdir()?;
    let reserved = TcpListener::bind("127.0.0.1:0")?;
    let (provider, selection) = persisted_provider(root.path(), reserved.local_addr()?)?;
    drop(reserved);
    let checks = Cell::new(0);
    let before_retry = || {
        checks.set(checks.get() + 1);
        Err(Rejected("task cancelled".into()).into())
    };
    let turn = ModelTurn {
        before_retry: &before_retry,
        ..standalone_turn("room", &selection, &[], &[])
    };
    assert_eq!(
        provider.complete_turn(turn, None).unwrap_err().to_string(),
        "task cancelled"
    );
    assert_eq!(checks.get(), 1);
    Ok(())
}

#[test]
fn accepted_posts_are_not_replayed_on_status_or_incomplete_response() -> Result<()> {
    for (response, expected) in [
        (
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n",
            "HTTP 401",
        ),
        (
            "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 5\r\nContent-Length: 0\r\n\r\n",
            "HTTP 429",
        ),
        (
            "HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n",
            "HTTP 503",
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 20\r\n\r\nsecret",
            "响应正文未读取完整",
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nsecret",
            "无法解析",
        ),
        ("", "连接中断"),
    ] {
        let root = tempfile::tempdir()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let (provider, selection) = persisted_provider(root.path(), listener.local_addr()?)?;
        let server = answer_once(listener, response);
        let turn = ModelTurn {
            before_retry: &|| panic!("accepted POST retried"),
            ..standalone_turn("room", &selection, &[], &[])
        };
        let error = provider.complete_turn(turn, None).unwrap_err();
        assert_eq!(error.is::<ModelRateLimited>(), expected == "HTTP 429");
        let text = error.to_string();
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("secret") && !text.contains("synthetic-key"));
        server.join().unwrap()?;
    }
    Ok(())
}
