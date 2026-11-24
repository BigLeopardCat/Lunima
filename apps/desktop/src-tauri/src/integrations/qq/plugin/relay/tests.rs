use super::*;
#[cfg(debug_assertions)]
mod owner;
#[cfg(debug_assertions)]
use crate::integrations::tests as http_fixture;
use crate::integrations::{
    models,
    qq::{Command, EventKind, PrivateReplies, plugin},
};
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
        private_replies: PrivateReplies::Selected,
        all_group_mentions: false,
        notify_owner: false,
        owner_epoch: Uuid::nil(),
        profile: None,
        model: None,
        reply_style: String::new(),
        allow_images: false,
        event_intents: vec![EventKind::GuildMessages, EventKind::Interaction],
        epoch: Uuid::new_v4(),
    }
}

fn bind_model(vault: &Vault, config: &mut Config) -> Result<()> {
    // Model eligibility is a local profile lookup. The test opens no network here.
    models::save(
        vault,
        None,
        "QQ test profile",
        "http://127.0.0.1:1/v1",
        None,
        Some(vec!["deterministic".into()]),
    )?;
    config.profile = Some(vault.model_ids()?.pop().unwrap());
    config.model = Some("deterministic".into());
    Ok(())
}

#[test]
fn reply_style_stays_in_the_qq_installation_across_restart_and_upgrade() -> Result<()> {
    use crate::integrations::agent::{LUNIMA, reply_instructions};
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    assert_eq!(reply_instructions(&vault, None, None, false)?, LUNIMA);
    vault.save("agent_instructions", &"私有旧设置")?;
    let saved = vault.get::<String>("agent_instructions")?;
    let mut old = serde_json::to_value(config())?;
    old.as_object_mut().unwrap().remove("reply_style");
    vault.save(CONFIG, &old)?;
    let epoch = old["epoch"].as_str().unwrap();
    let (_, settings) = plugin::settings(root, &vault)?;
    assert_eq!(settings["reply_style"], "");
    let default = settings["default_reply_style"].as_str().unwrap();
    assert!(default.contains("泠月喵"));
    let default_channel = reply_instructions(&vault, Some("qq"), Some(epoch), false)?;
    assert!(default_channel.starts_with(LUNIMA));
    assert!(default_channel.contains("对外身份始终是泠月喵"));
    assert!(default_channel.contains("不透露内部的 Lunima 身份"));
    assert!(default_channel.contains("当前没有开启运营反馈"));
    assert!(default_channel.ends_with(default));
    let save = |vault: &Vault, args: serde_json::Value| -> Result<()> {
        plugin::run(root, vault, Command::Save(serde_json::from_value(args)?))
    };
    save(
        &vault,
        json!({"app_id":"123","reply_style":"简洁的群聊语气"}),
    )?;
    drop(vault);
    let vault = Vault::open(root)?;
    save(&vault, json!({"app_id":"123"}))?;
    for (source, planner) in [
        (None, false),
        (None, true),
        (Some("other"), false),
        (Some("qq"), true),
    ] {
        assert_eq!(
            reply_instructions(&vault, source, Some(epoch), planner)?,
            LUNIMA
        );
    }
    let custom = reply_instructions(&vault, Some("qq"), Some(epoch), false)?;
    assert!(custom.starts_with(LUNIMA) && custom.ends_with("简洁的群聊语气"));
    let historical = reply_instructions(&vault, Some("qq"), None, false)?;
    assert!(historical.contains("无法核实") && historical.ends_with(default));
    save(&vault, json!({"app_id":"123","notify_owner":true}))?;
    let enabled = reply_instructions(&vault, Some("qq"), Some(epoch), false)?;
    assert!(enabled.contains("已开启运营反馈") && enabled.contains("本轮没有送达回执"));
    save(&vault, json!({"app_id":"123","notify_owner":false}))?;
    assert!(
        save(
            &vault,
            json!({"app_id":"123","reply_style":"猫".repeat(8001)})
        )
        .is_err()
    );
    save(&vault, json!({"app_id":"123","reply_style":""}))?;
    assert_eq!(
        reply_instructions(&vault, Some("qq"), Some(epoch), false)?,
        default_channel
    );
    save(
        &vault,
        json!({"app_id":"123","reply_style":"仅属于这个机器人"}),
    )?;
    save(&vault, json!({"app_id":"456","secret":"replacement"}))?;
    assert!(reply_instructions(&vault, Some("qq"), Some(epoch), false).is_err());
    let status = crate::integrations::status(root, &vault)?;
    assert_eq!(status["qq"]["reply_style"], "");
    assert!(!status.to_string().contains("私有旧设置"));
    assert_eq!(saved, vault.get::<String>("agent_instructions")?);
    Ok(())
}

#[test]
fn default_private_replies_and_legacy_migration_keep_explicit_scope() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    plugin::run(
        root,
        &vault,
        Command::Save(serde_json::from_value(
            json!({"app_id":"123","secret":"fixture"}),
        )?),
    )?;
    let fresh = vault.get::<Config>(CONFIG)?.1;
    assert!(fresh.scopes.is_empty());
    assert_eq!(fresh.private_replies, PrivateReplies::All);
    assert!(!fresh.notify_owner);
    assert!(fresh.owner_epoch.is_nil());
    let mut legacy = serde_json::to_value(config())?;
    legacy.as_object_mut().unwrap().remove("private_replies");
    legacy.as_object_mut().unwrap().remove("all_group_mentions");
    legacy.as_object_mut().unwrap().remove("notify_owner");
    legacy.as_object_mut().unwrap().remove("owner_epoch");
    let loaded: Config = serde_json::from_value(legacy.clone())?;
    assert!(!loaded.all_group_mentions);
    assert!(!loaded.notify_owner);
    assert!(loaded.owner_epoch.is_nil());
    assert_eq!(loaded.private_replies, PrivateReplies::Selected);
    let listed = Scope {
        kind: Kind::C2c,
        id: "shared_id".into(),
    };
    let new = Scope {
        kind: Kind::C2c,
        id: "stranger".into(),
    };
    assert!(loaded.authorize(&listed));
    assert!(!loaded.authorize(&new));

    legacy["scopes"] = json!([]);
    vault.save(CONFIG, &legacy)?;
    let before = vault.get::<Config>(CONFIG)?.1;
    let store = Store::open(root)?;
    store.set_status(before.epoch, "connected", None)?;
    let missed = event(
        "C2C_MESSAGE_CREATE",
        "older",
        "not recoverable from the legacy ledger",
    );
    accept(root, &vault, &store, before.epoch, &missed)?;
    // 0.6.0 persisted its deduplication record but had no private status table.
    store
        .connection()
        .execute("DELETE FROM private_event_status", [])?;
    let (_, status) = plugin::settings(root, &vault)?;
    assert_eq!(status["state"], "connected");
    assert_eq!(status["reply_state"], "model_required");
    assert_eq!(status["last_private_event"]["state"], "legacy_ignored");
    plugin::run(
        root,
        &vault,
        Command::Save(serde_json::from_value(
            json!({"app_id":"123","private_replies":"all"}),
        )?),
    )?;
    let switched = vault.get::<Config>(CONFIG)?.1;
    assert_ne!(before.epoch, switched.epoch);
    assert!(switched.authorize(&new));
    assert!(switched.scopes.is_empty());
    assert!(!switched.authorize(&Scope {
        kind: Kind::Group,
        id: "shared_id".into()
    }));
    let save = |json| plugin::run(root, &vault, Command::Save(serde_json::from_value(json)?));
    save(json!({"app_id":"123","notify_owner":true}))?;
    let opted_in = vault.get::<Config>(CONFIG)?.1;
    assert!(opted_in.notify_owner);
    assert_eq!(opted_in.epoch, switched.epoch);
    assert_ne!(opted_in.owner_epoch, switched.owner_epoch);
    save(json!({"app_id":"123"}))?;
    let preserved = vault.get::<Config>(CONFIG)?.1;
    assert!(preserved.notify_owner);
    assert_eq!(preserved.owner_epoch, opted_in.owner_epoch);
    save(json!({"app_id":"123","notify_owner":false}))?;
    let opted_out = vault.get::<Config>(CONFIG)?.1;
    assert!(!opted_out.notify_owner);
    assert_eq!(opted_out.epoch, opted_in.epoch);
    assert_ne!(opted_out.owner_epoch, opted_in.owner_epoch);
    Ok(())
}

#[test]
fn private_diagnostics_distinguish_scope_model_and_malformed_events() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let store = Store::open(root)?;
    let mut config = config();
    config.private_replies = PrivateReplies::All;
    config.scopes.clear();
    vault.save(CONFIG, &config)?;
    store.set_status(config.epoch, "connected", None)?;
    let diagnostic = || -> Result<serde_json::Value> { Ok(plugin::settings(root, &vault)?.1) };
    let old = event("C2C_MESSAGE_CREATE", "no-model", "never enter the model");
    accept(root, &vault, &store, config.epoch, &old)?;
    assert!(store.pending(config.epoch)?.is_empty());
    assert_eq!(
        diagnostic()?["last_private_event"]["state"],
        "model_required"
    );
    assert_eq!(diagnostic()?["reply_state"], "model_required");

    bind_model(&vault, &mut config)?;
    let profile = config.profile.clone().unwrap();
    vault.save(CONFIG, &config)?;
    assert_eq!(diagnostic()?["reply_state"], "ready");
    accept(root, &vault, &store, config.epoch, &old)?;
    assert!(store.pending(config.epoch)?.is_empty());
    assert_eq!(diagnostic()?["last_private_event"]["state"], "duplicate");

    let mut malformed = event("C2C_MESSAGE_CREATE", "invalid-author", "do not process");
    malformed.data["author"] = json!({"user_openid":"../../users/other","id":"valid_fallback"});
    accept(root, &vault, &store, config.epoch, &malformed)?;
    assert_eq!(diagnostic()?["last_private_event"]["state"], "malformed");
    vault.remove(&models::storage_key(&profile)?)?;
    accept(
        root,
        &vault,
        &store,
        config.epoch,
        &event("C2C_MESSAGE_CREATE", "model-removed", "stop"),
    )?;
    assert_eq!(diagnostic()?["reply_state"], "model_unavailable");
    assert_eq!(
        diagnostic()?["last_private_event"]["state"],
        "model_unavailable"
    );
    assert!(store.pending(config.epoch)?.is_empty());

    config.private_replies = PrivateReplies::Selected;
    bind_model(&vault, &mut config)?;
    vault.save(CONFIG, &config)?;
    assert_eq!(diagnostic()?["reply_state"], "awaiting_scope");
    accept(
        root,
        &vault,
        &store,
        config.epoch,
        &event("C2C_MESSAGE_CREATE", "scope-denied", "private"),
    )?;
    assert_eq!(diagnostic()?["last_private_event"]["state"], "scope_denied");
    assert!(store.pending(config.epoch)?.is_empty());
    Ok(())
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
fn ordinary_text_requires_an_authorized_recipient_and_keeps_sensitive_actions_reviewed()
-> Result<()> {
    use crate::integrations::qq::actions::QqOperations;
    use lunima_local::plugins::WorkspacePlugin;

    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let store = Store::open(root)?;
    let mut settings = config();
    settings.scopes.clear();
    settings.private_replies = PrivateReplies::All;
    settings.all_group_mentions = true;
    vault.save(CONFIG, &settings)?;
    let plugin = QqOperations::new(root.into());
    let dm = json!({"path":{"user_openid":"shared_id"},"body":{"content":"hello","msg_type":0}});
    let group = json!({"path":{"group_openid":"shared_id"},"body":{"content":"hello"}});
    assert!(!plugin.preauthorizes_write("c2c.send", &dm)?);
    accept(
        root,
        &vault,
        &store,
        settings.epoch,
        &event("C2C_MESSAGE_CREATE", "inbound", "hello"),
    )?;
    assert!(plugin.is_write("c2c.send", &dm)? && plugin.preauthorizes_write("c2c.send", &dm)?);
    assert!(!plugin.preauthorizes_write("group.send", &group)?);
    accept(
        root,
        &vault,
        &store,
        settings.epoch,
        &event("GROUP_AT_MESSAGE_CREATE", "mention", "hello"),
    )?;
    assert!(plugin.preauthorizes_write("group.send", &group)?);
    let mut broadcast = group.clone();
    broadcast["body"]["content"] = json!("<qqbot-at-everyone /> hello");
    assert!(!plugin.preauthorizes_write("group.send", &broadcast)?);
    assert!(!plugin.preauthorizes_write("group.remove_members", &group)?);
    let mut card = dm.clone();
    card["body"]["keyboard"] = json!({"id":"example"});
    assert!(!plugin.preauthorizes_write("c2c.send", &card)?);
    accept(
        root,
        &vault,
        &store,
        settings.epoch,
        &event("GROUP_DEL_ROBOT", "withdrawn", ""),
    )?;
    assert!(!plugin.preauthorizes_write("group.send", &group)?);
    settings.private_replies = PrivateReplies::Selected;
    vault.save(CONFIG, &settings)?;
    assert!(!plugin.preauthorizes_write("c2c.send", &dm)?);
    Ok(())
}

#[test]
fn qq_replay_is_scoped_and_discovery_never_releases_an_old_event() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let store = Store::open(root)?;
    let vault = Vault::open(root)?;
    let mut config = config();
    bind_model(&vault, &mut config)?;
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
fn departure_fences_unseen_late_mentions_and_predeparture_replies_across_rejoin() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let store = Store::open(root)?;
    let mut config = config();
    config.all_group_mentions = true;
    bind_model(&vault, &mut config)?;
    vault.save(CONFIG, &config)?;
    let deliver = |kind, id, time: serde_json::Value| {
        let mut e = event(kind, id, "group text");
        e.data["timestamp"] = time;
        accept(root, &vault, &store, config.epoch, &e)
    };
    let mentions = || {
        store
            .connection()
            .query_row("SELECT COUNT(*) FROM mailbox", [], |r| r.get::<_, i64>(0))
    };
    let at = "GROUP_AT_MESSAGE_CREATE";
    let add = "GROUP_ADD_ROBOT";
    let del = "GROUP_DEL_ROBOT";
    deliver(at, "m20", json!("1970-01-01T00:00:20Z"))?;
    let old = store.pending(config.epoch)?.remove(0);
    assert!(store.begin_reply(old.number, &["reply".into()])?);
    deliver(at, "m10", json!("1970-01-01T00:00:10Z"))?;
    assert_eq!(mentions()?, 2); // Reordered messages during uninterrupted membership.
    deliver(del, "left", json!(30))?;
    for (id, time) in [
        ("old", json!("1970-01-01T00:00:29Z")),
        ("tie", json!("1970-01-01T00:00:30Z")),
        ("ambiguous", json!(null)),
    ] {
        deliver(at, id, time)?;
    }
    assert_eq!(mentions()?, 2);
    assert!(
        store
            .pending(config.epoch)?
            .iter()
            .all(|j| j.expires_at == 0)
    );
    deliver(add, "old-join", json!(29))?;
    deliver(add, "tied-join", json!(30))?;
    assert!(store.targets(&config.app_id)?.is_empty());
    dispatch(root, config.epoch, &old, |_, _, _| {
        panic!("departed group received a passive reply")
    })?;
    deliver(at, "reestablish", json!("1970-01-01T00:00:32Z"))?;
    deliver(at, "even-later-old", json!("1970-01-01T00:00:27Z"))?;
    assert_eq!(mentions()?, 3);
    let queued = store.pending(config.epoch)?.remove(0); // Previously admitted but never dispatched.
    assert!(!store.reply_eligible(&queued)?);
    assert!(!store.reply_eligible(&old)?);
    deliver(del, "untimed-removal", json!(null))?;
    deliver(at, "after-unknown", json!(null))?;
    deliver(at, "unorderable", json!("1970-01-01T00:00:45Z"))?;
    assert_eq!(mentions()?, 3);
    deliver(add, "fresh-untimed-join", json!(null))?;
    deliver(at, "new-chat", json!(null))?;
    assert_eq!(mentions()?, 4);
    deliver(del, "left-again", json!(null))?;
    // Evict the event feed entry. Replayed untimed joins still cannot reauthorize the group.
    store.connection().execute("DELETE FROM events", [])?;
    deliver(add, "fresh-untimed-join", json!(null))?;
    assert!(store.targets(&config.app_id)?.is_empty());
    Ok(())
}

#[test]
fn reply_parts_reuse_original_target_and_sequence_after_restart() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let mut config = config();
    bind_model(&vault, &mut config)?;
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
    let mut config = config();
    bind_model(&vault, &mut config)?;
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
        vec![Arc::new(
            crate::integrations::qq::actions::QqOperations::new(root.clone()),
        )],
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
    let mut followup = event("C2C_MESSAGE_CREATE", "followup-message", "继续本次私聊");
    followup.data["author"] = json!({"id":"shared_id"});
    let mut new_contact = event(
        "C2C_MESSAGE_CREATE",
        "new-contact-message",
        "我是新的联系人",
    );
    new_contact.data["author"] = json!({"user_openid":"new_contact"});
    let mut group = event(
        "GROUP_AT_MESSAGE_CREATE",
        "group-message",
        "独立群聊的公开问题",
    );
    group.data["group_openid"] = json!("allowed_group");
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
    let deadline = Instant::now() + Duration::from_secs(10);
    for current in [&message, &followup, &new_contact, &group] {
        accept(root, &vault, &store, config.epoch, current)?;
        let mut workers = Workers::default();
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
    let (model_url, model_request) = http_fixture::services([
        r#"{"choices":[{"message":{"content":"离线验证回复"}}]}"#,
        r#"{"choices":[{"message":{"content":"后续私聊回复"}}]}"#,
        r#"{"choices":[{"message":{"content":"新联系人回复"}}]}"#,
        r#"{"choices":[{"message":{"content":"群聊回复"}}]}"#,
    ]);
    models::save(
        &vault,
        None,
        "QQ replay model",
        &format!("{model_url}/v1"),
        None,
        Some(vec!["qq-fixture-model".into()]),
    )?;
    vault.save("agent_instructions", &"旧版私有指令")?;
    let mut config = config();
    config.reply_style = "QQ 回放使用的人设".into();
    config.private_replies = PrivateReplies::All;
    config.scopes = vec![Scope {
        kind: Kind::Group,
        id: "allowed_group".into(),
    }];
    config.profile = Some(vault.model_ids()?.remove(0));
    config.model = Some("qq-fixture-model".into());
    vault.save(CONFIG, &config)?;
    let (qq_url, qq_requests) = http_fixture::services([
        r#"{"access_token":"qq-fixture-token","expires_in":"3600"}"#,
        r#"{"id":"qq-fixture-receipt"}"#,
        r#"{"id":"qq-fixture-followup"}"#,
        r#"{"id":"qq-fixture-new-contact"}"#,
        r#"{"id":"qq-fixture-group"}"#,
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
    let [
        (route, _, request),
        (_, _, followup),
        (_, _, new_contact),
        (_, _, group),
    ] = model_request.join().unwrap();
    assert_eq!(route, "POST /v1/chat/completions HTTP/1.1");
    assert_eq!(request["model"], "qq-fixture-model");
    let channel = plugin::channel_instructions(&vault, Some(&config.epoch.to_string()))?;
    assert_eq!(
        request["messages"],
        json!([
            {"role":"system","content":channel},
            {"role":"user","content":"用当前人设回答这条测试消息"},
        ])
    );
    assert_eq!(
        followup["messages"],
        json!([
            {"role":"system","content":channel},
            {"role":"user","content":"用当前人设回答这条测试消息"},
            {"role":"assistant","content":"离线验证回复"},
            {"role":"user","content":"继续本次私聊"},
        ])
    );
    assert_eq!(
        new_contact["messages"],
        json!([
            {"role":"system","content":channel},
            {"role":"user","content":"我是新的联系人"},
        ])
    );
    assert_eq!(
        group["messages"],
        json!([
            {"role":"system","content":channel},
            {"role":"user","content":"独立群聊的公开问题"}
        ])
    );
    let [
        credential,
        first_reply,
        followup_reply,
        new_contact_reply,
        group_reply,
    ] = qq_requests.join().unwrap();
    assert_eq!(
        group_reply.0,
        "POST /v2/groups/allowed_group/messages HTTP/1.1"
    );
    assert_eq!(group_reply.2["content"], "群聊回复");
    assert_eq!(credential.0, "POST /app/getAppAccessToken HTTP/1.1");
    for ((route, authorization, reply), (user, id, answer)) in [
        (
            first_reply,
            ("shared_id", "authorized-message", "离线验证回复"),
        ),
        (
            followup_reply,
            ("shared_id", "followup-message", "后续私聊回复"),
        ),
        (
            new_contact_reply,
            ("new_contact", "new-contact-message", "新联系人回复"),
        ),
    ] {
        assert_eq!(route, format!("POST /v2/users/{user}/messages HTTP/1.1"));
        assert_eq!(authorization, "QQBot qq-fixture-token");
        assert_eq!(
            reply,
            json!({"content":answer,"msg_type":0,"msg_id":id,"msg_seq":1})
        );
    }
    let database = rusqlite::Connection::open(root.join("state.sqlite"))?;
    assert_eq!(
        database.query_row("SELECT COUNT(*) FROM tasks", [], |r| r.get::<_, i64>(0))?,
        4
    );
    assert_eq!(protocol::call(root, ClientCommand::List)?, json!([]));
    let receipts = rusqlite::Connection::open(root.join("qq-plugin.sqlite"))?;
    assert_eq!(
        receipts.query_row("SELECT COUNT(*) FROM parts WHERE state='sent'", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        4
    );
    assert_eq!(
        receipts.query_row(
            "SELECT COUNT(*) FROM jobs WHERE state='ignored' AND text IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    let log = loop {
        let page = serde_json::to_value(diag::read(root, diag::Query::default())?)?;
        let entries = page["entries"].as_array().unwrap();
        if entries
            .iter()
            .filter(|entry| entry["event"] == "qq_delivery" && entry["status"] == "succeeded")
            .count()
            == 4
        {
            let first = entries
                .iter()
                .find(|entry| entry["event"] == "qq_inbound" && entry["action"] == "chat.submit")
                .unwrap();
            let task = &first["task_id"];
            let request = entries
                .iter()
                .find(|entry| entry["event"] == "model_request" && entry["task_id"] == *task)
                .unwrap();
            assert!(request["operation_id"].as_str().is_some());
            assert!(
                entries
                    .iter()
                    .any(|entry| entry["event"] == "model_transport"
                        && entry["http_status"] == 200
                        && entry["operation_id"] == request["operation_id"])
            );
            assert!(entries.iter().any(|entry| entry["event"] == "model_result"
                && entry["status"] == "succeeded"
                && entry["operation_id"] == request["operation_id"]));
            assert!(entries.iter().any(|entry| entry["event"] == "qq_delivery"
                && entry["correlation_id"] == first["correlation_id"]));
            break page.to_string();
        }
        if Instant::now() >= deadline {
            return Err("QQ diagnostic events did not persist".into());
        }
        thread::sleep(Duration::from_millis(25));
    };
    for secret in [
        "fixture-only",
        "qq-fixture-token",
        "shared_id",
        "用当前人设回答这条测试消息",
        "离线验证回复",
        "QQ 回放使用的人设",
    ] {
        assert!(!log.contains(secret));
    }

    let (url, received) = http_fixture::services([
        r#"{"choices":[{"message":{"content":"{\"action\":\"use_plugin\",\"plugin\":\"qq\",\"operation\":\"message.compose\",\"arguments\":{\"brief\":\"感谢大家的参与\"}}"}}]}"#,
        r#"{"choices":[{"message":{"content":"给群里的公开草稿"}}]}"#,
        r#"{"choices":[{"message":{"content":"{\"action\":\"answer\",\"text\":\"草稿已准备好。\"}"}}]}"#,
    ]);
    models::save(
        &vault,
        None,
        "owner",
        &format!("{url}/v1"),
        None,
        Some(vec!["owner-model".into()]),
    )?;
    let owner_goal = "私有计划 95AB。请代拟一段 QQ 公开感谢，不用发。";
    let task = protocol::desktop_call(
        root,
        serde_json::from_value(json!({"Chat":{
            "text":owner_goal,"profile":vault.model_ids()?.pop().unwrap(),"model":"owner-model",
            "conversation":Uuid::new_v4().to_string(),"command_id":Uuid::new_v4().to_string()
        }}))?,
    )?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let result = protocol::desktop_call(
            root,
            ClientCommand::Show {
                task: task["task"].as_str().unwrap().into(),
            },
        )?;
        if result["state"] == "completed" {
            assert_eq!(result["artifact"], "草稿已准备好。");
            break;
        }
        assert!(
            Instant::now() < deadline && result["state"] != "failed",
            "{result}"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let [(_, _, plan), (_, _, draft), (_, _, finish)] = received.join().unwrap();
    for request in [&plan, &finish] {
        let system = request["messages"][0]["content"].as_str().unwrap();
        assert!(system.starts_with(crate::integrations::agent::LUNIMA));
        assert!(!request.to_string().contains("QQ 回放使用的人设"));
        assert!(!request.to_string().contains("旧版私有指令"));
        assert!(request["tools"].is_array());
    }
    assert_eq!(draft["model"], "owner-model");
    assert_eq!(
        draft["messages"],
        json!([
            {"role":"system","content":format!("{channel}\n\n只拟写可直接发给对方的公开消息正文。")},
            {"role":"user","content":"感谢大家的参与"}
        ])
    );
    assert!(draft.get("tools").is_none());
    assert!(finish.to_string().contains("给群里的公开草稿"));
    Ok(())
}
