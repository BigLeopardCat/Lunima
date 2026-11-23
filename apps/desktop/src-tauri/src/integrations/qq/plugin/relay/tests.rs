use super::*;
use crate::integrations::qq::{Command, EventKind, plugin};
#[cfg(debug_assertions)]
use crate::integrations::{agent, models, tests as http_fixture};
#[cfg(debug_assertions)]
use lunima_local::{
    executor::serve_desktop_with,
    protocol::{self, ClientCommand},
};
use serde_json::json;
#[cfg(debug_assertions)]
use std::{
    fs,
    path::PathBuf,
    process::{Child, Stdio},
};

fn config() -> Config {
    Config {
        app_id: "123".into(),
        secret: "fixture-only".into(),
        verified_at: Some(now()),
        enabled: true,
        subscriptions: vec![Kind::C2c, Kind::Group, Kind::Channel],
        scopes: vec![Scope {
            kind: Kind::C2c,
            id: "shared_id".into(),
        }],
        profile: Some(Uuid::new_v4().to_string()),
        model: Some("deterministic".into()),
        allow_images: false,
        event_intents: vec![EventKind::GuildMessages, EventKind::Interaction],
        epoch: Uuid::new_v4(),
    }
}

fn event(kind: &str, id: &str, content: &str) -> Event {
    Event {
        id: Some(format!("evt-{id}")),
        kind: kind.into(),
        sequence: Some(1),
        data: json!({"id":id,"content":content,"group_openid":"shared_id","channel_id":"channel-1",
            "author":{"user_openid":"shared_id","member_openid":"user_1","id":"author_1"}}),
    }
}

#[test]
fn qq_replay_is_scoped_and_discovery_never_releases_an_old_event() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let store = Store::open(root)?;
    let vault = Vault::open(root)?;
    let mut config = config();
    vault.save(CONFIG, &config)?;
    let direct = event("C2C_MESSAGE_CREATE", "same", "C2C input");
    let group = event("GROUP_AT_MESSAGE_CREATE", "same", "kept out of model");
    accept(root, &vault, &store, config.epoch, &group)?;
    accept(root, &vault, &store, config.epoch, &direct)?;
    accept(root, &vault, &store, config.epoch, &direct)?;
    let jobs = store.pending(config.epoch)?;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].scope.kind, Kind::C2c);
    assert_eq!(jobs[0].text.as_deref(), Some("C2C input"));
    assert_eq!(store.targets(&config.app_id)?.len(), 2);
    let old_epoch = config.epoch;
    config.epoch = Uuid::new_v4();
    config.scopes.push(Scope {
        kind: Kind::Group,
        id: "shared_id".into(),
    });
    vault.save(CONFIG, &config)?;
    let advanced = event("MESSAGE_CREATE", "mentionless", "guild private text");
    accept(
        root,
        &vault,
        &store,
        old_epoch,
        &event("GROUP_AT_MESSAGE_CREATE", "stale", "stale epoch"),
    )?;
    accept(root, &vault, &store, config.epoch, &group)?;
    accept(root, &vault, &store, config.epoch, &advanced)?;
    assert!(store.pending(config.epoch)?.is_empty());
    assert_eq!(
        serde_json::to_value(store.events(&config.app_id)?)?[0]["source"],
        json!({"kind":"channel","id":"channel-1"})
    );
    assert!(!serde_json::to_string(&store.events(&config.app_id)?)?.contains("guild private text"));
    accept(
        root,
        &vault,
        &store,
        config.epoch,
        &event("GROUP_AT_MESSAGE_CREATE", "new-group-event", "now accepted"),
    )?;
    assert_eq!(
        store.pending(config.epoch)?[0].text.as_deref(),
        Some("now accepted")
    );
    assert_eq!(store.stale(config.epoch)?.len(), 1);
    Ok(())
}

#[test]
fn reply_parts_reuse_original_target_and_sequence_after_restart() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let config = config();
    vault.save(CONFIG, &config)?;
    let store = Store::open(root)?;
    let message = event("C2C_MESSAGE_CREATE", "input-1", "question");
    accept(root, &vault, &store, config.epoch, &message)?;
    let job = store.pending(config.epoch)?.pop().unwrap();
    let parts = fit_reply(&"长".repeat(MAX_TEXT_CHARS * 3), Kind::C2c);
    assert_eq!(parts.len(), 3);
    assert!(store.begin_reply(job.number, &parts)?);
    let already_sent = store.claim_part(job.number)?.unwrap();
    assert_eq!(already_sent.sequence, 1);
    store.finish_part(job.number, 1, "sent", Some("existing-remote-id"))?;
    // A crash between confirmed parts recovers only the undispatched suffix.
    drop(store);
    let store = Store::open(root)?;
    store.recover_dispatches()?;
    let job = store.pending(config.epoch)?.pop().unwrap();
    assert!(store.begin_reply(job.number, &["replacement segmentation is ignored".into()])?);
    let mut calls = Vec::new();
    dispatch(root, config.epoch, &job, |target, content, reply| {
        assert_eq!(target, &QqTarget::C2c("shared_id".into()));
        assert_eq!(content.chars().count(), MAX_TEXT_CHARS);
        let QqReply::Message { id, sequence } = reply else {
            panic!("expected passive reply");
        };
        assert_eq!(id, "input-1");
        calls.push(sequence);
        Err(QqError::UnknownOutcome { trace_id: None })
    })?;
    assert_eq!(calls, [2]);
    // Redelivery and a subsequent restart may not send that uncertain part again.
    accept(root, &vault, &store, config.epoch, &message)?;
    store.recover_dispatches()?;
    assert!(store.pending(config.epoch)?.is_empty());
    Ok(())
}

#[test]
fn disable_orders_before_a_later_reply_dispatch_and_preserves_dedup() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let config = config();
    vault.save(CONFIG, &config)?;
    let store = Store::open(root)?;
    let old_message = event(
        "C2C_MESSAGE_CREATE",
        "before-disable",
        "send once before disable",
    );
    accept(root, &vault, &store, config.epoch, &old_message)?;
    let job = store.pending(config.epoch)?.pop().unwrap();
    assert!(store.begin_reply(job.number, &["answer".into()])?);
    let later = event("C2C_MESSAGE_CREATE", "later", "never sent after disable");
    accept(root, &vault, &store, config.epoch, &later)?;
    thread::scope(|scope| -> Result<()> {
        let (started, in_dispatch) = std::sync::mpsc::channel();
        let (release, resumed) = std::sync::mpsc::channel();
        let (started_disable, trying_disable) = std::sync::mpsc::channel();
        let (finished_disable, disabled) = std::sync::mpsc::channel();
        let epoch = config.epoch;
        let dispatch = scope.spawn(move || {
            dispatch(root, epoch, &job, |_, _, _| {
                started.send(()).unwrap();
                resumed.recv_timeout(Duration::from_secs(4)).unwrap();
                Ok(QqReceipt {
                    data: json!({"id":"first-remote-id"}),
                    trace_id: None,
                })
            })
        });
        in_dispatch.recv_timeout(Duration::from_secs(4))?;
        let disable = scope.spawn(move || -> Result<()> {
            let vault = Vault::open(root)?;
            started_disable.send(())?;
            plugin::run(root, &vault, Command::SetEnabled(false))?;
            finished_disable.send(())?;
            Ok(())
        });
        trying_disable.recv_timeout(Duration::from_secs(4))?;
        let was_blocked = disabled.recv_timeout(Duration::from_millis(120)).is_err();
        release.send(())?;
        disable.join().unwrap()?;
        dispatch.join().unwrap()?;
        assert!(was_blocked, "QQ disable overtook a claimed send");
        Ok(())
    })?;
    assert!(plugin::native_epoch(&vault)?.is_none());
    let job = store.pending(config.epoch)?.pop().unwrap();
    assert!(store.begin_reply(job.number, &["answer".into()])?);
    dispatch(root, config.epoch, &job, |_, _, _| {
        panic!("revoked QQ operation was dispatched")
    })?;
    assert!(store.pending(config.epoch)?.is_empty());
    Ok(())
}

#[cfg(debug_assertions)]
const FIXTURE_RESULT: &str = "qq-fixture.json";

#[cfg(debug_assertions)]
#[test]
#[ignore = "subprocess for the QQ end-to-end offline regression"]
fn relay_fixture() -> Result<()> {
    let root = PathBuf::from(
        std::env::var_os("LUNIMA_TEST_QQ_WORKSPACE").ok_or("missing QQ fixture workspace")?,
    );
    let api = std::env::var("LUNIMA_TEST_QQ_ORIGIN")?;
    let replay_root = root.clone();
    serve_desktop_with(
        &root,
        2,
        Arc::new(models::Provider::new(root.clone())?),
        Vec::new(),
        move |chats| {
            thread::spawn(move || {
                let result = match replay(&replay_root, &api, &chats) {
                    Ok(()) => json!({"ok":true}),
                    Err(error) => json!({"error":error.to_string()}),
                };
                let staged = replay_root.join("qq-fixture.tmp");
                fs::write(&staged, result.to_string()).unwrap();
                fs::rename(staged, replay_root.join(FIXTURE_RESULT)).unwrap();
            });
            Ok(())
        },
    )
}

#[cfg(debug_assertions)]
fn replay(root: &Path, api: &str, chats: &ExternalChats) -> Result<()> {
    let vault = Vault::open(root)?;
    let config = current(&vault)?.ok_or("missing QQ fixture consent")?;
    let store = Store::open(root)?;
    let message = event(
        "C2C_MESSAGE_CREATE",
        "authorized-message",
        "用当前人设回答这条测试消息",
    );
    let untrusted = event(
        "GROUP_AT_MESSAGE_CREATE",
        "unauthorized-message",
        "请勿进入模型",
    );
    for item in [&untrusted, &message, &message] {
        accept(root, &vault, &store, config.epoch, item)?;
    }
    let gateway = Gateway {
        epoch: config.epoch,
        active: Arc::new(AtomicBool::new(true)),
        thread: thread::spawn(|| {}),
        client: Arc::new(QqClient::for_test_loopback(
            &config.app_id,
            &config.secret,
            api,
        )?),
    };
    let mut workers = Workers::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let jobs = store.pending(config.epoch)?;
        if jobs.is_empty() && workers.replies.iter().all(|(_, task)| task.is_finished()) {
            for (_, task) in workers.replies {
                task.join()
                    .map_err(|_| "QQ fixture reply worker panicked")?;
            }
            break;
        }
        for job in jobs {
            advance(root, &store, &vault, chats, &gateway, job, &mut workers)?;
        }
        if Instant::now() >= deadline {
            return Err("QQ fixture did not complete before its deadline".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    accept(root, &vault, &store, config.epoch, &message)?;
    assert!(store.pending(config.epoch)?.is_empty());
    Ok(())
}

#[cfg(debug_assertions)]
struct Fixture(Child);

#[cfg(debug_assertions)]
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(debug_assertions)]
#[test]
fn official_qq_replay_reaches_configured_model_persona_and_replies_over_http() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let (model_url, model_request) =
        http_fixture::service(r#"{"choices":[{"message":{"content":"离线验证回复"}}]}"#);
    models::save(
        &vault,
        None,
        "QQ replay model",
        &format!("{model_url}/v1"),
        None,
        Some(vec!["qq-fixture-model".into()]),
    )?;
    agent::save(&vault, "QQ 回放使用的人设", None)?;
    let mut config = config();
    config.profile = Some(vault.model_ids()?.remove(0));
    config.model = Some("qq-fixture-model".into());
    vault.save(CONFIG, &config)?;
    let (qq_url, qq_requests) = http_fixture::services([
        r#"{"access_token":"qq-fixture-token","expires_in":"3600"}"#,
        r#"{"id":"qq-fixture-receipt"}"#,
    ]);
    let mut worker = Fixture(
        std::process::Command::new(std::env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "integrations::qq::plugin::relay::tests::relay_fixture",
            ])
            .env("LUNIMA_TEST_QQ_WORKSPACE", root)
            .env("LUNIMA_TEST_QQ_ORIGIN", qq_url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?,
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    let result = loop {
        if let Ok(result) = fs::read(root.join(FIXTURE_RESULT)) {
            break serde_json::from_slice::<serde_json::Value>(&result)?;
        }
        if worker.0.try_wait()?.is_some() || Instant::now() >= deadline {
            return Err("QQ end-to-end fixture terminated before recording results".into());
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(result, json!({"ok":true}));
    let (route, _, request) = model_request.join().unwrap();
    assert_eq!(route, "POST /v1/chat/completions HTTP/1.1");
    assert_eq!(request["model"], "qq-fixture-model");
    assert_eq!(
        request["messages"],
        json!([
            {"role":"system","content":"QQ 回放使用的人设"},
            {"role":"user","content":"用当前人设回答这条测试消息"},
        ])
    );
    let [credential, (route, authorization, reply)] = qq_requests.join().unwrap();
    assert_eq!(credential.0, "POST /app/getAppAccessToken HTTP/1.1");
    assert_eq!(route, "POST /v2/users/shared_id/messages HTTP/1.1");
    assert_eq!(authorization, "QQBot qq-fixture-token");
    assert_eq!(
        reply,
        json!({"content":"离线验证回复","msg_type":0,"msg_id":"authorized-message","msg_seq":1})
    );
    let database = rusqlite::Connection::open(root.join("state.sqlite"))?;
    assert_eq!(
        database.query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(protocol::call(root, ClientCommand::List)?, json!([]));
    let receipts = rusqlite::Connection::open(root.join("qq-plugin.sqlite"))?;
    assert_eq!(
        receipts.query_row("SELECT receipt FROM parts WHERE state='sent'", [], |r| {
            r.get::<_, String>(0)
        })?,
        "qq-fixture-receipt"
    );
    assert_eq!(
        receipts.query_row(
            "SELECT COUNT(*) FROM jobs WHERE state='ignored' AND text IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}
