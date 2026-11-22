use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

/// A single loopback HTTP exchange with the same wire format as the provider.
pub(super) fn service(answer: &str) -> (String, thread::JoinHandle<(String, String, Value)>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answer = answer.to_owned();
    let received = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&stream);
        let mut route = String::new();
        reader.read_line(&mut route).unwrap();
        let mut len = 0;
        let mut auth = String::new();
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let (key, value) = line.split_once(':').unwrap();
            if key.eq_ignore_ascii_case("content-length") {
                len = value.trim().parse().unwrap();
            }
            if key.eq_ignore_ascii_case("authorization") {
                auth = value.trim().into();
            }
        }
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",answer.len()).unwrap();
        (
            route.trim().into(),
            auth,
            if body.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&body).unwrap_or_else(|_| {
                    Value::Object(
                        url::form_urlencoded::parse(&body)
                            .map(|(key, value)| {
                                (key.into_owned(), Value::String(value.into_owned()))
                            })
                            .collect(),
                    )
                })
            },
        )
    });
    (url, received)
}
