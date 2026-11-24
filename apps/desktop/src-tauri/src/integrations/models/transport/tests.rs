use super::super::*;
use std::{
    cell::{Cell, RefCell},
    io::{BufRead, BufReader, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::Path,
    thread,
};

fn persisted_provider(root: &Path, address: SocketAddr) -> Result<(Provider, Selection)> {
    // Write the pre-update profile format directly, then reopen it through the normal selection path.
    let profile = Uuid::new_v4().to_string();
    Vault::open(root)?.save(&storage_key(&profile)?, &json!({
        "name": "old local profile", "base_url": format!("http://{address}/v1/chat/completions/"),
        "key": "synthetic-key", "models": ["fixture"]
    }))?;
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

    for proxy in [true, false] {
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
                // Fatal TLS handshake_failure alert in response to ClientHello.
                let len = u16::from_be_bytes([prefix[3], prefix[4]]) as usize;
                stream.read_exact(&mut vec![0; len - 3])?;
                stream.write_all(&[21, 3, 3, 0, 2, 2, 40])?;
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
        assert_eq!(
            failure.status().key(),
            if proxy { "proxy_error" } else { "tls_error" }
        );
        assert!(!failure.retryable());
        server.join().unwrap()?;
    }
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
