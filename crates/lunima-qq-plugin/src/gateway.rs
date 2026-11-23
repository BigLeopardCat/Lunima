use crate::{Event, QqClient, QqError, QqTarget};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{ErrorKind, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, protocol::WebSocketConfig, stream::MaybeTlsStream};
use url::Url;

pub const INTENT_GUILDS: u32 = 1 << 0;
pub const INTENT_GUILD_MEMBERS: u32 = 1 << 1;
pub const INTENT_GUILD_MESSAGES: u32 = 1 << 9;
pub const INTENT_GUILD_REACTIONS: u32 = 1 << 10;
pub const INTENT_GUILD_DIRECT_MESSAGES: u32 = 1 << 12;
pub const INTENT_GROUP_AND_C2C: u32 = 1 << 25;
pub const INTENT_INTERACTION: u32 = 1 << 26;
pub const INTENT_MESSAGE_AUDIT: u32 = 1 << 27;
pub const INTENT_FORUMS: u32 = 1 << 28;
pub const INTENT_AUDIO: u32 = 1 << 29;
pub const INTENT_PUBLIC_GUILD_MESSAGES: u32 = 1 << 30;
pub const KNOWN_INTENTS: u32 = INTENT_GUILDS
    | INTENT_GUILD_MEMBERS
    | INTENT_GUILD_MESSAGES
    | INTENT_GUILD_REACTIONS
    | INTENT_GUILD_DIRECT_MESSAGES
    | INTENT_GROUP_AND_C2C
    | INTENT_INTERACTION
    | INTENT_MESSAGE_AUDIT
    | INTENT_FORUMS
    | INTENT_AUDIO
    | INTENT_PUBLIC_GUILD_MESSAGES;

const POLL: Duration = Duration::from_millis(200);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const RATE_LIMIT_DELAY: Duration = Duration::from_secs(60);
const AUTH_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewaySession {
    pub app_id: String,
    pub intents: u32,
    pub shard: [u32; 2],
    pub session_id: String,
    pub sequence: u64,
    pub bot_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GatewayOptions {
    pub intents: u32,
    pub max_reconnect_attempts: Option<u32>,
    pub shard: [u32; 2],
    pub session: Option<GatewaySession>,
}

impl Default for GatewayOptions {
    fn default() -> Self {
        Self {
            intents: INTENT_GROUP_AND_C2C,
            max_reconnect_attempts: None,
            shard: [0, 1],
            session: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayStatus {
    Connecting,
    Ready,
    Resumed,
    Reconnecting { delay: Duration },
}

enum Exit {
    Stop,
    Reconnect {
        delay: Duration,
        clear_session: bool,
        refresh_token: bool,
    },
    Fatal(QqError),
}

impl Exit {
    fn reconnect() -> Self {
        Self::Reconnect {
            delay: Duration::ZERO,
            clear_session: false,
            refresh_token: false,
        }
    }

    fn close(code: u16) -> Self {
        match code {
            4010..=4014 | 4914 | 4915 => Self::Fatal(QqError::GatewayClosed(code)),
            4004 => Self::Reconnect {
                delay: Duration::ZERO,
                clear_session: false,
                refresh_token: true,
            },
            4006 | 4007 | 4009 | 4900..=4913 => Self::Reconnect {
                delay: Duration::ZERO,
                clear_session: true,
                refresh_token: true,
            },
            4008 => Self::Reconnect {
                delay: RATE_LIMIT_DELAY,
                clear_session: false,
                refresh_token: false,
            },
            _ => Self::reconnect(),
        }
    }
}

struct GatewayCallbacks<Active, Status, EventHandler, Checkpoint> {
    active: Active,
    status: Status,
    event: EventHandler,
    checkpoint: Checkpoint,
}

impl QqClient {
    /// Run a QQ gateway connection on a host-owned thread. The event callback
    /// should acknowledge durable acceptance promptly. A failed callback keeps
    /// the last accepted sequence so the gateway can replay the event.
    pub fn run_gateway(
        &self,
        options: GatewayOptions,
        active: impl FnMut() -> bool,
        on_status: impl FnMut(GatewayStatus),
        on_event: impl FnMut(Event) -> Result<(), QqError>,
    ) -> Result<(), QqError> {
        self.run_gateway_with_checkpoint(options, active, on_status, on_event, |_| Ok(()))
    }

    pub fn run_gateway_with_checkpoint(
        &self,
        mut options: GatewayOptions,
        active: impl FnMut() -> bool,
        on_status: impl FnMut(GatewayStatus),
        on_event: impl FnMut(Event) -> Result<(), QqError>,
        checkpoint: impl FnMut(Option<&GatewaySession>) -> Result<(), QqError>,
    ) -> Result<(), QqError> {
        if options.intents == 0
            || options.intents & !KNOWN_INTENTS != 0
            || options.shard[0] >= options.shard[1]
        {
            return Err(QqError::InvalidInput("Invalid QQ gateway intents or shard"));
        }
        let mut callbacks = GatewayCallbacks {
            active,
            status: on_status,
            event: on_event,
            checkpoint,
        };
        let mut session = options.session.take().filter(|session| {
            session.app_id == self.app_id()
                && session.shard == options.shard
                && session.intents == options.intents
                && !session.session_id.is_empty()
                && session.session_id.len() <= 512
        });
        let mut reconnects = 0u32;
        let mut quick_disconnects = 0u32;
        const BACKOFF: [u64; 6] = [1, 2, 5, 10, 30, 60];
        while (callbacks.active)() {
            (callbacks.status)(GatewayStatus::Connecting);
            let attempt_started = Instant::now();
            let mut authorization = None;
            let mut ready = false;
            let exit = match self.discover_gateway() {
                Ok(gateway)
                    if session.is_none()
                        && gateway["session_start_limit"]["remaining"].as_u64() == Some(0) =>
                {
                    let reset = gateway["session_start_limit"]["reset_after"]
                        .as_u64()
                        .unwrap_or(60_000)
                        .clamp(1_000, 86_400_000);
                    Exit::Reconnect {
                        delay: Duration::from_millis(reset),
                        clear_session: false,
                        refresh_token: false,
                    }
                }
                Ok(gateway) => match self.authorization() {
                    Ok(auth) => {
                        authorization = Some(auth);
                        if !(callbacks.active)() {
                            return Ok(());
                        }
                        let url = gateway["url"].as_str().unwrap_or_default();
                        match connect(url) {
                            Ok(mut socket) => {
                                let context = Connection {
                                    app_id: self.app_id(),
                                    authorization: authorization.as_deref().unwrap(),
                                    options: &options,
                                };
                                let exit = drive(
                                    &mut socket,
                                    context,
                                    &mut session,
                                    &mut callbacks,
                                    &mut ready,
                                );
                                let _ = socket.close(None);
                                exit
                            }
                            Err(error @ QqError::InvalidInput(_)) => Exit::Fatal(error),
                            Err(_) => Exit::reconnect(),
                        }
                    }
                    Err(error) => classify_discovery(error),
                },
                Err(error) => classify_discovery(error),
            };
            match exit {
                Exit::Stop => return Ok(()),
                Exit::Fatal(error) => return Err(error),
                Exit::Reconnect {
                    delay,
                    clear_session,
                    refresh_token,
                } => {
                    if !(callbacks.active)() {
                        return Ok(());
                    }
                    if clear_session {
                        session = None;
                        (callbacks.checkpoint)(None)?;
                    }
                    if refresh_token && let Some(authorization) = authorization.as_deref() {
                        self.invalidate_token(authorization)?;
                    }
                    if ready && attempt_started.elapsed() >= Duration::from_secs(5) {
                        reconnects = 0;
                    }
                    quick_disconnects = if attempt_started.elapsed() < Duration::from_secs(5) {
                        quick_disconnects.saturating_add(1)
                    } else {
                        0
                    };
                    if options
                        .max_reconnect_attempts
                        .is_some_and(|budget| reconnects >= budget)
                    {
                        return Err(QqError::Unavailable(
                            "QQ gateway reconnect budget exhausted",
                        ));
                    }
                    let retry_after = BACKOFF[(reconnects as usize).min(BACKOFF.len() - 1)];
                    let delay = delay.max(if quick_disconnects >= 3 {
                        RATE_LIMIT_DELAY
                    } else {
                        Duration::from_secs(retry_after)
                    });
                    reconnects = reconnects.saturating_add(1);
                    (callbacks.status)(GatewayStatus::Reconnecting { delay });
                    let start = Instant::now();
                    loop {
                        if !(callbacks.active)() {
                            return Ok(());
                        }
                        let remaining = delay.saturating_sub(start.elapsed());
                        if remaining.is_zero() {
                            break;
                        }
                        thread::sleep(remaining.min(POLL));
                    }
                }
            }
        }
        Ok(())
    }
}

fn classify_discovery(error: QqError) -> Exit {
    match error {
        QqError::Rejected { status: 429, .. } => Exit::Reconnect {
            delay: RATE_LIMIT_DELAY,
            clear_session: false,
            refresh_token: false,
        },
        QqError::Rejected {
            status: 400..=499, ..
        }
        | QqError::InvalidInput(_) => Exit::Fatal(error),
        _ => Exit::reconnect(),
    }
}

fn checked_gateway_url(value: &str) -> Result<Url, QqError> {
    let url = Url::parse(value)
        .map_err(|_| QqError::InvalidInput("QQ returned an invalid gateway URL"))?;
    if url.scheme() != "wss"
        || !url.host_str().is_some_and(|host| host.ends_with(".qq.com"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
        || url.fragment().is_some()
    {
        return Err(QqError::InvalidInput(
            "QQ returned an untrusted gateway URL",
        ));
    }
    Ok(url)
}

fn connect(value: &str) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, QqError> {
    let url = checked_gateway_url(value)?;
    let host = url.host_str().expect("validated QQ gateway host");
    let addresses = (host, 443)
        .to_socket_addrs()
        .map_err(|_| QqError::Unavailable("Could not resolve the QQ gateway"))?;
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let mut tcp = None;
    for address in addresses {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        if let Ok(stream) =
            TcpStream::connect_timeout(&address, remaining.min(Duration::from_secs(5)))
        {
            tcp = Some(stream);
            break;
        }
    }
    let tcp = tcp.ok_or(QqError::Unavailable("Could not connect to the QQ gateway"))?;
    let socket_error = |_| QqError::Unavailable("Could not configure the QQ gateway socket");
    tcp.set_read_timeout(Some(HANDSHAKE_TIMEOUT))
        .map_err(socket_error)?;
    tcp.set_write_timeout(Some(HANDSHAKE_TIMEOUT))
        .map_err(socket_error)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(2 * 1024 * 1024))
        .max_frame_size(Some(2 * 1024 * 1024));
    let (mut socket, _) =
        tungstenite::client_tls_with_config(url.as_str(), tcp, Some(config), None)
            .map_err(|_| QqError::Unavailable("QQ gateway TLS or WebSocket handshake failed"))?;
    if let MaybeTlsStream::NativeTls(stream) = socket.get_mut() {
        stream
            .get_ref()
            .set_read_timeout(Some(POLL))
            .map_err(socket_error)?;
        stream
            .get_ref()
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(socket_error)?;
    }
    Ok(socket)
}

struct Connection<'a> {
    app_id: &'a str,
    authorization: &'a str,
    options: &'a GatewayOptions,
}

fn send_frame(socket: &mut WebSocket<impl Read + Write>, frame: Value) -> bool {
    socket.send(Message::text(frame.to_string())).is_ok()
}

fn drive(
    socket: &mut WebSocket<impl Read + Write>,
    context: Connection<'_>,
    session: &mut Option<GatewaySession>,
    callbacks: &mut GatewayCallbacks<
        impl FnMut() -> bool,
        impl FnMut(GatewayStatus),
        impl FnMut(Event) -> Result<(), QqError>,
        impl FnMut(Option<&GatewaySession>) -> Result<(), QqError>,
    >,
    ready: &mut bool,
) -> Exit {
    let started = Instant::now();
    let mut interval = Duration::ZERO;
    let mut next_heartbeat = None::<Instant>;
    let mut awaiting_ack = false;
    let mut hello_seen = false;
    while (callbacks.active)() {
        if !*ready && started.elapsed() > AUTH_TIMEOUT {
            return Exit::reconnect();
        }
        if next_heartbeat.is_some_and(|time| Instant::now() >= time) {
            if awaiting_ack
                || !send_frame(
                    socket,
                    json!({"op": 1, "d": session.as_ref().map(|value| value.sequence)}),
                )
            {
                return Exit::reconnect();
            }
            awaiting_ack = true;
            next_heartbeat = Some(Instant::now() + interval);
        }
        let parsed = match socket.read() {
            Ok(Message::Text(frame)) => serde_json::from_slice::<Value>(frame.as_bytes()),
            Ok(Message::Binary(frame)) => serde_json::from_slice::<Value>(&frame),
            Ok(Message::Close(frame)) => {
                return frame.map_or_else(Exit::reconnect, |frame| Exit::close(frame.code.into()));
            }
            Ok(Message::Ping(_)) => {
                if socket.flush().is_err() {
                    return Exit::reconnect();
                }
                continue;
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) =>
            {
                continue;
            }
            Err(_) => return Exit::reconnect(),
        };
        let Ok(frame) = parsed else {
            return Exit::reconnect();
        };
        match frame["op"].as_u64() {
            Some(10) if !hello_seen => {
                let Some(millis) = frame["d"]["heartbeat_interval"]
                    .as_u64()
                    .filter(|ms| (1..=300_000).contains(ms))
                else {
                    return Exit::reconnect();
                };
                hello_seen = true;
                interval = Duration::from_millis(millis);
                next_heartbeat = Some(Instant::now() + interval);
                let login = if let Some(session) = session.as_ref() {
                    json!({"op":6,"d":{"token":context.authorization,"session_id":session.session_id,"seq":session.sequence}})
                } else {
                    json!({"op":2,"d":{"token":context.authorization,"intents":context.options.intents,"shard":context.options.shard,
                        "properties":{"$os":std::env::consts::OS,"$browser":"Lunima","$device":"Lunima"}}})
                };
                if !send_frame(socket, login) {
                    return Exit::reconnect();
                }
            }
            Some(1) => {
                if !send_frame(socket, json!({"op":11})) {
                    return Exit::reconnect();
                }
            }
            Some(7) => return Exit::reconnect(),
            Some(9) => {
                return Exit::Reconnect {
                    delay: Duration::from_secs(3),
                    clear_session: frame["d"] != Value::Bool(true),
                    refresh_token: false,
                };
            }
            Some(11) => awaiting_ack = false,
            Some(0) if hello_seen => {
                let Ok(event) = Event::parse(&frame) else {
                    return Exit::reconnect();
                };
                if event.kind == "READY" {
                    let Some(session_id) = event.data["session_id"]
                        .as_str()
                        .filter(|id| !id.is_empty() && id.len() <= 512)
                    else {
                        return Exit::reconnect();
                    };
                    let current = GatewaySession {
                        app_id: context.app_id.into(),
                        intents: context.options.intents,
                        shard: context.options.shard,
                        session_id: session_id.into(),
                        sequence: event.sequence.unwrap_or(0),
                        bot_id: event.data["user"]["id"]
                            .as_str()
                            .filter(|id| !id.is_empty() && id.len() <= 512)
                            .map(ToOwned::to_owned),
                    };
                    if (callbacks.checkpoint)(Some(&current)).is_err() {
                        return Exit::reconnect();
                    }
                    *session = Some(current);
                    *ready = true;
                    (callbacks.status)(GatewayStatus::Ready);
                    continue;
                }
                let Some(current) = session.as_mut() else {
                    return Exit::reconnect();
                };
                let resumed = event.kind == "RESUMED";
                let sequence = event.sequence;
                if !resumed && sequence.is_some_and(|sequence| sequence <= current.sequence) {
                    continue;
                }
                let self_message = event.message().is_some_and(|message| {
                    message.sender_is_bot
                        || (matches!(
                            message.target,
                            QqTarget::Channel(_) | QqTarget::GuildDirect(_)
                        ) && current.bot_id.as_deref() == Some(message.sender_id.as_str()))
                });
                if !resumed && !self_message && (callbacks.event)(event).is_err() {
                    return Exit::reconnect();
                }
                if let Some(sequence) = sequence.filter(|sequence| *sequence > current.sequence) {
                    let mut accepted = current.clone();
                    accepted.sequence = sequence;
                    if (callbacks.checkpoint)(Some(&accepted)).is_err() {
                        return Exit::reconnect();
                    }
                    *current = accepted;
                }
                if resumed {
                    *ready = true;
                    (callbacks.status)(GatewayStatus::Resumed);
                }
            }
            _ => {}
        }
    }
    Exit::Stop
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn local_socket(
        test: impl FnOnce(WebSocket<TcpStream>) + Send + 'static,
    ) -> (WebSocket<TcpStream>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            test(tungstenite::accept(stream).unwrap());
        });
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(10)))
            .unwrap();
        let (socket, _) = tungstenite::client(format!("ws://{address}"), stream).unwrap();
        (socket, server)
    }

    fn read_json(socket: &mut WebSocket<TcpStream>) -> Value {
        serde_json::from_str(&socket.read().unwrap().into_text().unwrap()).unwrap()
    }

    #[test]
    fn resumes_after_the_last_accepted_event_and_heartbeats_with_latest_sequence() {
        let opts = GatewayOptions {
            intents: INTENT_GROUP_AND_C2C | INTENT_INTERACTION,
            ..GatewayOptions::default()
        };
        let (mut socket, server) = local_socket(move |mut socket| {
            assert!(send_frame(
                &mut socket,
                json!({"op":10,"d":{"heartbeat_interval":500}})
            ));
            let login = read_json(&mut socket);
            assert_eq!(login["op"], 2);
            assert_eq!(
                login["d"]["intents"],
                INTENT_GROUP_AND_C2C | INTENT_INTERACTION
            );
            assert_eq!(login["d"]["token"], "QQBot fixture");
            assert!(send_frame(
                &mut socket,
                json!({"op":0,"t":"READY","s":4,"d":{"session_id":"first","user":{"id":"bot"}}})
            ));
            assert!(send_frame(
                &mut socket,
                json!({"op":0,"id":"accepted","t":"INTERACTION_CREATE","s":5,"d":{}})
            ));
            assert!(send_frame(
                &mut socket,
                json!({"op":0,"id":"retry","t":"FUTURE_EVENT","s":6,"d":{}})
            ));
        });
        let context = || Connection {
            app_id: "123",
            authorization: "QQBot fixture",
            options: &opts,
        };
        let mut accepted = Vec::new();
        let mut checkpoints = Vec::new();
        let mut status = Vec::new();
        let mut session = None;
        let stop = Instant::now() + Duration::from_secs(3);
        let mut callbacks = GatewayCallbacks {
            active: || Instant::now() < stop,
            status: |event| status.push(event),
            event: |event: Event| {
                if event.id.as_deref() == Some("retry") {
                    return Err(QqError::Host("Fixture rejected the event".into()));
                }
                accepted.push(event.id.unwrap());
                Ok(())
            },
            checkpoint: |value: Option<&GatewaySession>| {
                checkpoints.push(value.unwrap().sequence);
                Ok(())
            },
        };
        assert!(matches!(
            drive(
                &mut socket,
                context(),
                &mut session,
                &mut callbacks,
                &mut false
            ),
            Exit::Reconnect {
                clear_session: false,
                ..
            }
        ));
        server.join().unwrap();
        assert_eq!(accepted, ["accepted"]);
        assert_eq!(checkpoints, [4, 5]);
        assert_eq!(status, [GatewayStatus::Ready]);

        let (mut socket, server) = local_socket(move |mut socket| {
            assert!(send_frame(
                &mut socket,
                json!({"op":10,"d":{"heartbeat_interval":100}})
            ));
            assert_eq!(
                read_json(&mut socket),
                json!({"op":6,"d":{"token":"QQBot fixture","session_id":"first","seq":5}})
            );
            assert!(send_frame(
                &mut socket,
                json!({"op":0,"id":"already","t":"FUTURE_EVENT","s":5,"d":{}})
            ));
            assert!(send_frame(
                &mut socket,
                json!({"op":0,"id":"retry","t":"FUTURE_EVENT","s":6,"d":{}})
            ));
            assert!(send_frame(
                &mut socket,
                json!({"op":0,"t":"RESUMED","s":7,"d":{}})
            ));
            assert_eq!(read_json(&mut socket), json!({"op":1,"d":7}));
            assert!(send_frame(&mut socket, json!({"op":11})));
            assert!(send_frame(&mut socket, json!({"op":7})));
        });
        let mut callbacks = GatewayCallbacks {
            active: || Instant::now() < stop,
            status: |event| status.push(event),
            event: |event: Event| {
                accepted.push(event.id.unwrap());
                Ok(())
            },
            checkpoint: |value: Option<&GatewaySession>| {
                checkpoints.push(value.unwrap().sequence);
                Ok(())
            },
        };
        assert!(matches!(
            drive(
                &mut socket,
                context(),
                &mut session,
                &mut callbacks,
                &mut false
            ),
            Exit::Reconnect {
                clear_session: false,
                ..
            }
        ));
        server.join().unwrap();
        assert_eq!(accepted, ["accepted", "retry"]);
        assert_eq!(checkpoints, [4, 5, 6, 7]);
        assert_eq!(status, [GatewayStatus::Ready, GatewayStatus::Resumed]);
    }

    #[test]
    fn restricts_credential_bearing_gateway_connections_and_classifies_close_codes() {
        assert!(checked_gateway_url("wss://api.bot.qq.com/websocket").is_ok());
        for invalid in [
            "ws://api.bot.qq.com",
            "wss://api.bot.qq.com.invalid",
            "wss://api.bot.qq.com:8443",
            "wss://user@api.bot.qq.com",
        ] {
            assert!(checked_gateway_url(invalid).is_err(), "{invalid}");
        }
        assert!(matches!(
            Exit::close(4014),
            Exit::Fatal(QqError::GatewayClosed(4014))
        ));
        assert!(matches!(
            Exit::close(4007),
            Exit::Reconnect {
                clear_session: true,
                ..
            }
        ));
        assert!(matches!(
            Exit::close(4008),
            Exit::Reconnect {
                delay: RATE_LIMIT_DELAY,
                ..
            }
        ));
    }
}
