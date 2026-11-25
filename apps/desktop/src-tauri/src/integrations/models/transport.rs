use lunima_local::diagnostics::Status;
use std::{error::Error, io, time::Duration};

#[cfg(all(test, windows))]
mod tests;

pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
pub(super) const RETRY_DELAY: Duration = Duration::from_millis(300);

pub(super) struct Failure {
    status: Status,
    retryable: bool,
}

impl Failure {
    pub(super) fn classify(error: &reqwest::Error) -> Self {
        let (status, retryable) = if error.is_connect() {
            classify_connect(error)
        } else if error.is_timeout() {
            (Status::Timeout, false)
        } else {
            (Status::TransportError, false)
        };
        Self { status, retryable }
    }

    pub(super) fn status(&self) -> Status {
        self.status
    }

    pub(super) fn retryable(&self) -> bool {
        self.retryable
    }

    pub(super) fn message(&self) -> &'static str {
        match self.status {
            Status::DnsError => "模型 API 的 DNS 解析失败，请检查网络和服务域名。",
            Status::TlsInterrupted => "模型 API 的连接在 TLS 握手期间中断，请检查网络及代理。",
            Status::TlsError => "与模型 API 的 TLS 握手失败。",
            Status::ProxyError => "无法建立模型 API 的代理隧道，请检查代理连接和认证。",
            Status::ConnectError => "无法连接模型 API，请检查网络、地址及服务状态。",
            Status::ConnectTimeout => "建立模型 API 连接超时，请检查网络及代理。",
            Status::Timeout => "等待模型 API 的 HTTP 响应头超时。",
            _ => "模型服务连接中断，未取得完整回复。",
        }
    }
}

// Hyper does not expose the concrete DNS and proxy tunnel errors. Only inspect
// its fixed stage labels. Never persist the source chain, address or proxy URL.
fn classify_connect(error: &reqwest::Error) -> (Status, bool) {
    let mut status = Status::ConnectError;
    let mut transient = false;
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(tls) = cause.downcast_ref::<native_tls::Error>() {
            if interrupted_tls_handshake(tls) {
                return (Status::TlsInterrupted, true);
            }
            return (Status::TlsError, false);
        }
        let stage = cause.to_string();
        if stage.starts_with("tunnel error: ") {
            status = Status::ProxyError;
        } else if stage == "dns error" && !matches!(status, Status::ProxyError) {
            status = Status::DnsError;
        }
        if let Some(io) = cause.downcast_ref::<io::Error>() {
            transient |= matches!(
                io.kind(),
                io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::NetworkUnreachable
                    | io::ErrorKind::HostUnreachable
                    | io::ErrorKind::TimedOut
                    | io::ErrorKind::WouldBlock
            ) || cfg!(windows) && io.raw_os_error() == Some(11002); // WSATRY_AGAIN
        }
        source = cause.source();
    }
    if error.is_timeout() && matches!(status, Status::ConnectError) {
        return (Status::ConnectTimeout, true);
    }
    (status, transient)
}

// native-tls on Windows wraps Schannel's io::Error without exposing its kind
// or OS code. Match only its fixed EOF and the OS's own localized rendering of
// these socket errors. TLS alerts and certificate errors remain terminal.
#[cfg(windows)]
fn interrupted_tls_handshake(tls: &native_tls::Error) -> bool {
    let reason = tls.to_string();
    reason == "unexpected EOF during handshake"
        || [10053, 10054, 10060] // WSAECONNABORTED, WSAECONNRESET, WSAETIMEDOUT
            .iter()
            .any(|&code| reason == io::Error::from_raw_os_error(code).to_string())
}

#[cfg(not(windows))]
fn interrupted_tls_handshake(_: &native_tls::Error) -> bool {
    false
}
