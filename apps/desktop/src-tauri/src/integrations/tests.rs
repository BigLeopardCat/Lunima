use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};

type Captured = (String, String, Value);

/// A single loopback HTTP exchange with the same wire format as the provider.
pub(super) fn service(answer: &str) -> (String, thread::JoinHandle<Captured>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let answer = answer.to_owned();
    let received = thread::spawn(move || exchange(&listener, "200 OK", &answer));
    (url, received)
}

#[cfg(all(feature = "qq-plugin", debug_assertions, windows))]
pub(super) fn services<const N: usize>(
    answers: [&'static str; N],
) -> (String, thread::JoinHandle<[Captured; N]>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || answers.map(|answer| exchange(&listener, "200 OK", answer)));
    (url, worker)
}

#[cfg(windows)]
pub(super) fn responses<const N: usize>(
    replies: [(&'static str, &'static str); N],
) -> (String, thread::JoinHandle<[Captured; N]>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let worker =
        thread::spawn(move || replies.map(|(status, answer)| exchange(&listener, status, answer)));
    (url, worker)
}

fn exchange(listener: &TcpListener, status: &str, answer: &str) -> Captured {
    let mut stream = accept(listener);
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
    write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",answer.len()).unwrap();
    (
        route.trim().into(),
        auth,
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap_or_else(|_| {
                Value::Object(
                    url::form_urlencoded::parse(&body)
                        .map(|(key, value)| (key.into_owned(), Value::String(value.into_owned())))
                        .collect(),
                )
            })
        },
    )
}

fn accept(listener: &TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false).unwrap();
                return socket;
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(15));
            }
            Err(error) => panic!("fixture received no HTTP request: {error}"),
        }
    }
}
