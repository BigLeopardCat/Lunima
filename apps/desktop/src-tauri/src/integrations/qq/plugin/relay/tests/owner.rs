use super::*;
use crate::integrations::qq::plugin::findings;
use lunima_core::{Database, Kernel};
use lunima_local::chat;
use std::sync::atomic::AtomicUsize;

#[test]
fn requested_qq_feedback_uses_only_recent_consented_private_evidence_once() -> Result<()> {
    const BUG: &str = "保存连接设置后再打开，服务地址恢复成原来的值。";
    const REQUEST: &str = "请把我刚才说的保存设置的问题告诉开发者。";
    struct Assessor(AtomicUsize);
    impl chat::ChatProvider for Assessor {
        fn complete(&self, _: &chat::Selection, messages: &[chat::Message]) -> Result<String> {
            assert_eq!(messages.len(), 2);
            let payload: serde_json::Value = serde_json::from_str(&messages[1].content)?;
            if payload["observation"] != REQUEST {
                assert!(payload.get("previous").is_none());
                return Ok(r#"{"notify":false}"#.into());
            }
            if let Some(previous) = payload.get("previous") {
                assert_eq!(payload["can_request_context"], false);
                assert_eq!(payload["source"], "QQ 私聊");
                assert_eq!(previous, &json!([{"index":0,"observation":BUG}]));
                self.0.fetch_add(1, Ordering::Relaxed);
                return Ok(r#"{"notify":true,"kind":"user_feedback","context_index":0,"message":"来访者报告，保存连接后重新打开，服务地址恢复旧值。"}"#.into());
            }
            Ok(r#"{"notify":false,"needs_context":true}"#.into())
        }
    }

    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let store = Store::open(root)?;
    let kernel = Kernel::open(&root.join("state.sqlite"))?;
    let model = Assessor(AtomicUsize::new(0));
    let drain = || -> Result<()> {
        while findings::step(root, &store, &vault, &model)? {}
        Ok(())
    };
    let private = |id, text| event("C2C_MESSAGE_CREATE", id, text);
    let mut cfg = config();
    bind_model(&vault, &mut cfg)?;
    cfg.private_replies = PrivateReplies::All;
    cfg.all_group_mentions = true;
    vault.save(CONFIG, &cfg)?;
    let off = private("before-opt-in", "开启前的私聊内容。");
    accept(root, &vault, &store, cfg.epoch, &off)?;

    cfg.notify_owner = true;
    cfg.owner_epoch = Uuid::new_v4();
    vault.save(CONFIG, &cfg)?;
    let revoked = private("revoked-owner-epoch", "仅在旧一轮主人同意下允许处理。");
    accept(root, &vault, &store, cfg.epoch, &revoked)?;
    drain()?;
    findings::revoke(root, &cfg)?;
    cfg.owner_epoch = Uuid::new_v4();
    vault.save(CONFIG, &cfg)?;
    let old_connection = private("old-connection-epoch", "仅在旧一轮连接下允许处理。");
    accept(root, &vault, &store, cfg.epoch, &old_connection)?;
    drain()?;
    cfg.epoch = Uuid::new_v4();
    vault.save(CONFIG, &cfg)?;

    let mut other = private("other-person", "其他联系人的私聊内容。");
    other.data["author"]["user_openid"] = json!("another_contact");
    let expired = private("expired-private", "已过期的私聊内容。");
    let report = private("feedback-source", BUG);
    let followup = private("first-feedback-request", REQUEST);
    let repeated = private("repeated-feedback-request", REQUEST);
    let group = event("GROUP_AT_MESSAGE_CREATE", "group-request", REQUEST);
    for item in [
        &other, &expired, &report, &followup, &followup, &repeated, &group,
    ] {
        accept(root, &vault, &store, cfg.epoch, item)?;
    }
    store.connection().execute(
        "UPDATE jobs SET expires_at=0 WHERE message='expired-private'",
        [],
    )?;
    drain()?;

    assert_eq!(model.0.load(Ordering::Relaxed), 2);
    let inbox = kernel.inbox_for_subject(chat::TENANT, chat::SUBJECT, None, 20)?;
    assert_eq!(inbox.len(), 1);
    assert!(inbox[0].subject.contains("QQ 用户反馈（待核实）"));
    assert!(inbox[0].subject.contains("服务地址恢复旧值"));
    let core = rusqlite::Connection::open(root.join("state.sqlite"))?;
    assert_eq!(
        core.query_row(
            "SELECT COUNT(*) FROM interest_checks WHERE decision='duplicate_evidence'",
            [],
            |row| row.get::<_, usize>(0)
        )?,
        1
    );
    assert_eq!(
        store
            .connection()
            .query_row("SELECT COUNT(*) FROM parts", [], |row| row
                .get::<_, usize>(0))?,
        0
    );
    Ok(())
}

#[test]
fn only_current_account_preferences_reach_its_private_owner_assessment() -> Result<()> {
    struct Assessor(Option<&'static str>);
    impl chat::ChatProvider for Assessor {
        fn complete(&self, _: &chat::Selection, messages: &[chat::Message]) -> Result<String> {
            let payload: serde_json::Value = serde_json::from_str(&messages[1].content)?;
            assert_eq!(
                payload.get("owner_preferences").cloned(),
                self.0.map(|v| json!([v]))
            );
            Ok(r#"{"notify":false}"#.into())
        }
    }
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let store = Store::open(root)?;
    let mut cfg = config();
    bind_model(&vault, &mut cfg)?;
    cfg.notify_owner = true;
    cfg.owner_epoch = Uuid::new_v4();
    vault.save(CONFIG, &cfg)?;
    let mut kernel = Kernel::open(&root.join("state.sqlite"))?;
    let ctx = chat::context(&Uuid::new_v4().to_string())?;
    let source = kernel.submit_in_context(&ctx, "owner-source", "save a preference", &[])?;
    let mut save = |topic: &str, expected_revision, value: Option<&str>| -> Result<_> {
        kernel.change_memory(
            &ctx,
            &Uuid::new_v4().to_string(),
            &lunima_core::MemoryChange {
                source_task: source.clone(),
                topic: topic.into(),
                key: "preferred".into(),
                expected_revision,
                value: value.map(str::to_owned),
            },
        )
    };
    let topic = format!("qq.operator.{}", cfg.app_id);
    save("qq.operator.other-bot", 0, Some("other account"))?;
    save("desktop.preferences", 0, Some("owner desktop only"))?;
    for (i, value) in [Some("settings issues"), Some("installation issues"), None]
        .into_iter()
        .enumerate()
    {
        assert_eq!(save(&topic, i as i64, value)?, i as i64 + 1);
        accept(
            root,
            &vault,
            &store,
            cfg.epoch,
            &event(
                "C2C_MESSAGE_CREATE",
                &format!("incoming-{i}"),
                "test report",
            ),
        )?;
        assert!(findings::step(root, &store, &vault, &Assessor(value))?);
        while findings::step(root, &store, &vault, &Assessor(value))? {}
    }
    Ok(())
}

#[test]
fn settings_reports_only_the_latest_authorized_owner_assessment() -> Result<()> {
    struct Assessor(Option<&'static str>);
    impl chat::ChatProvider for Assessor {
        fn complete(&self, _: &chat::Selection, _: &[chat::Message]) -> Result<String> {
            self.0
                .map(str::to_owned)
                .ok_or_else(|| "fixture model error".into())
        }
    }
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let mut cfg = config();
    bind_model(&vault, &mut cfg)?;
    cfg.notify_owner = true;
    cfg.owner_epoch = Uuid::new_v4();
    vault.save(CONFIG, &cfg)?;
    let status = || -> Result<serde_json::Value> {
        let (_, settings) = plugin::settings(root, &vault)?;
        Ok(settings["last_owner_assessment"].clone())
    };
    // An older workspace can open settings before any owner observation or Core store exists.
    assert!(status()?.is_null());
    Kernel::open(&root.join("state.sqlite"))?;
    let store = Store::open(root)?;
    let incoming = |id, text| {
        accept(
            root,
            &vault,
            &store,
            cfg.epoch,
            &event("C2C_MESSAGE_CREATE", id, text),
        )
    };
    let step = |reply| findings::step(root, &store, &vault, &Assessor(reply));
    incoming("first", "hello")?;
    assert_eq!(status()?["state"], "awaiting");
    assert!(step(Some(r#"{"notify":false}"#))? && step(None)?);
    let quiet = status()?;
    assert_eq!(quiet["state"], "quiet");
    assert!(quiet["at_ms"].is_i64());
    assert_eq!(quiet.as_object().unwrap().len(), 2);

    for (id, expected) in [("second", "published"), ("third", "suppressed")] {
        incoming(id, "identical finding evidence")?;
        assert_eq!(status()?["state"], "awaiting");
        assert!(step(Some(r#"{"notify":true,"message":"fixture notice"}"#))? && step(None)?);
        assert_eq!(status()?["state"], expected);
    }
    incoming("fourth", "failed assessment")?;
    for _ in 0..3 {
        assert!(step(None).is_err());
        assert_eq!(status()?["state"], "awaiting");
        store
            .connection()
            .execute("UPDATE owner_candidates SET due=0 WHERE state='queued'", [])?;
    }
    assert!(!step(None)?);
    assert_eq!(status()?["state"], "failed");

    let mut other = cfg;
    other.app_id = "456".into();
    vault.save(CONFIG, &other)?;
    assert!(status()?.is_null());
    other.app_id = "123".into();
    other.owner_epoch = Uuid::new_v4();
    vault.save(CONFIG, &other)?;
    assert!(status()?.is_null());
    Ok(())
}

#[test]
fn account_switch_separates_owner_rooms_and_discards_other_qq_evidence() -> Result<()> {
    struct Assessor;
    impl chat::ChatProvider for Assessor {
        fn complete(&self, _: &chat::Selection, messages: &[chat::Message]) -> Result<String> {
            assert_eq!(messages.len(), 2);
            let evidence: serde_json::Value = serde_json::from_str(&messages[1].content)?;
            assert_eq!(evidence["observation"], "a new observation");
            Ok(r#"{"notify":true,"message":"independent finding"}"#.into())
        }
    }
    let workspace = tempfile::tempdir()?;
    let root = workspace.path();
    let vault = Vault::open(root)?;
    let store = Store::open(root)?;
    let mut cfg = config();
    bind_model(&vault, &mut cfg)?;
    cfg.notify_owner = true;
    let mut k = Kernel::open(&root.join("state.sqlite"))?;
    for app in ["123", "456"] {
        cfg.app_id = app.into();
        cfg.epoch = Uuid::new_v4();
        vault.save(CONFIG, &cfg)?;
        let frame = event("C2C_MESSAGE_CREATE", "same-message", "a new observation");
        accept(root, &vault, &store, cfg.epoch, &frame)?;
        while findings::step(root, &store, &vault, &Assessor)? {}
        if app == "123" {
            accept(
                root,
                &vault,
                &store,
                cfg.epoch,
                &event(
                    "C2C_MESSAGE_CREATE",
                    "old",
                    "only the previous account could see this",
                ),
            )?;
        }
    }
    let inbox = k.inbox_for_subject(chat::TENANT, chat::SUBJECT, None, 10)?;
    assert_eq!(inbox.len(), 2);
    assert_ne!(inbox[0].conversation, inbox[1].conversation);
    assert!(
        k.snapshot_in_context(&chat::context(&inbox[0].conversation)?, &inbox[1].task)
            .is_err()
    );
    let discarded=store.connection().query_row("SELECT COUNT(*) FROM owner_candidates WHERE app='123' AND state='retired' AND evidence IS NULL",[],|r|r.get::<_,i64>(0))?;
    assert_eq!(discarded, 1);
    let isolated = tempfile::tempdir()?;
    assert!(
        Kernel::open(&isolated.path().join("state.sqlite"))?
            .inbox_for_subject(chat::TENANT, chat::SUBJECT, None, 10)?
            .is_empty()
    );
    Ok(())
}

#[test]
#[ignore = "subprocess held after persisting one QQ classification"]
fn owner_judgment_fixture() -> Result<()> {
    let root = PathBuf::from(
        std::env::var_os("LUNIMA_TEST_OWNER_FINDING_WORKSPACE")
            .ok_or("missing temporary workspace")?,
    );
    assert!(findings::step(
        &root,
        &Store::open(&root)?,
        &Vault::open(&root)?,
        &models::Provider::new(root.clone())?
    )?);
    fs::write(root.join("judgment-persisted"), [])?;
    loop {
        thread::park();
    }
}

#[test]
fn owner_receives_distinct_qq_findings_across_restart_and_revocation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let vault = Vault::open(root)?;
    let (endpoint, wire) = http_fixture::services([
        r#"{"choices":[{"message":{"content":"{\"notify\":false}"}}]}"#,
        r#"{"choices":[{"message":{"content":"{\"notify\":true,\"message\":\"蜗牛的不同足迹让小组找到了观察湿度的办法。\"}"}}]}"#,
        r#"{"choices":[{"message":{"content":"{\"notify\":true,\"message\":\"场地有两个时间，主办方还在等你选。\"}"}}]}"#,
        r#"{"choices":[{"message":{"content":"{\"notify\":true,\"message\":\"机器人加入了新群，可以讨论这里的用途。\"}"}}]}"#,
        r#"{"choices":[{"message":{"content":"{\"notify\":true,\"message\":\"这是一条相同的足迹观察。\"}"}}]}"#,
    ]);
    models::save(
        &vault,
        None,
        "owner test",
        &format!("{endpoint}/v1"),
        None,
        Some(vec!["research".into()]),
    )?;
    let mut cfg = config();
    cfg.scopes.push(Scope {
        kind: Kind::Group,
        id: "shared_id".into(),
    });
    cfg.scopes.push(Scope {
        kind: Kind::Group,
        id: "new_group".into(),
    });
    cfg.profile = Some(vault.model_ids()?.remove(0));
    cfg.model = Some("research".into());
    cfg.reply_style = "EXTERNAL-ONLY-STYLE".into();
    vault.save(CONFIG, &cfg)?;
    let path = root.join("state.sqlite");
    Kernel::open(&path)?;
    let store = Store::open(root)?;
    let group = |id: &str, text: &str| event("GROUP_AT_MESSAGE_CREATE", id, text);
    let observation = "窗边纸上的蜗牛足迹在潮湿时会围成更小的圈，小组把一周的图案叠起来了。";
    let hidden = group("off", "这条出现在开启提醒之前。");
    accept(root, &vault, &store, cfg.epoch, &hidden)?;
    cfg.notify_owner = true;
    cfg.owner_epoch = Uuid::new_v4();
    vault.save(CONFIG, &cfg)?;
    accept(root, &vault, &store, cfg.epoch, &hidden)?;
    let mut denied = group("denied", "私有且未授权的群消息");
    denied.data["group_openid"] = json!("outside");
    let join = Event {
        id: Some("platform-join".into()),
        kind: "GROUP_ADD_ROBOT".into(),
        sequence: None,
        data: json!({"group_openid":"new_group","timestamp":10,"ignored_private_payload":"never transmit this"}),
    };
    let ordinary = group("ordinary", "下午好。");
    let interesting = group("interesting", observation);
    let decision = event(
        "C2C_MESSAGE_CREATE",
        "decision",
        "展厅这个周末只有两段空档，两位主办人的意见不同，场地方要等到主理人定时间。",
    );
    for item in [
        &denied,
        &ordinary,
        &interesting,
        &decision,
        &join,
        &interesting,
        &join,
    ] {
        accept(root, &vault, &store, cfg.epoch, item)?;
    }
    drop(store); // restart after inbound acceptance
    let step = || -> Result<bool> {
        findings::step(
            root,
            &Store::open(root)?,
            &Vault::open(root)?,
            &models::Provider::new(root.to_owned())?,
        )
    };
    let inbox = || -> Result<_> {
        Kernel::session(&Database::sqlite(&path))?.inbox_for_subject(
            chat::TENANT,
            chat::SUBJECT,
            None,
            100,
        )
    };
    assert!(step()? && step()?);
    assert!(inbox()?.is_empty());
    let mut classifier = Fixture(
        std::process::Command::new(std::env::current_exe()?)
            .args([
                "--ignored",
                "--exact",
                "integrations::qq::plugin::relay::tests::owner::owner_judgment_fixture",
            ])
            .env("LUNIMA_TEST_OWNER_FINDING_WORKSPACE", root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?,
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    while !root.join("judgment-persisted").exists() {
        if classifier.0.try_wait()?.is_some() || Instant::now() >= deadline {
            return Err("classifier did not persist QQ judgment".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    drop(classifier); // hard-stop after the classification commits, before any notification
    let store = Store::open(root)?;
    let judged: Vec<u8> = store.connection().query_row(
        "SELECT message FROM owner_candidates WHERE state='judged'",
        [],
        |r| r.get(0),
    )?;
    assert!(inbox()?.is_empty() && step()?);
    let first = inbox()?.remove(0);
    // Lose only the plugin-side acknowledgement after the Core inbox transaction.
    store.connection().execute("UPDATE owner_candidates SET state='judged',message=?1 WHERE digest=(SELECT digest FROM owner_candidates WHERE room IS NOT NULL ORDER BY rowid DESC LIMIT 1)",[judged])?;
    assert!(step()?);
    assert_eq!(inbox()?.len(), 1);
    assert_eq!(inbox()?[0].task, first.task);
    while step()? {}
    let entries = inbox()?;
    assert_eq!(entries.len(), 3);
    assert!(
        entries.iter().all(|e| e.kind == "finding_published"
            && e.conversation == first.conversation
            && !e.read)
    );
    assert!(
        entries
            .iter()
            .any(|e| e.subject.contains("QQ 私聊 · shared_id") && e.subject.contains("场地"))
    );
    assert!(
        entries
            .iter()
            .any(|e| e.subject.contains("QQ 群事件 · new_group"))
    );
    assert!(first.subject.contains("QQ 群 @ · shared_id") && first.subject.contains("蜗牛"));
    let db = Database::sqlite(&path);
    let kernel = Kernel::session(&db)?;
    let ctx = chat::context(&first.conversation)?;
    assert!(
        kernel
            .inbox_for_subject(chat::TENANT, "other-owner", None, 100)?
            .is_empty()
    );
    assert!(
        kernel
            .history_in_context(&ctx, &first.task, 10)?
            .iter()
            .all(|t| t.origin == "finding" && t.goal.is_empty())
    );
    accept(
        root,
        &vault,
        &store,
        cfg.epoch,
        &group("repeated", observation),
    )?;
    while step()? {}
    assert_eq!(inbox()?.len(), 3);
    accept(
        root,
        &vault,
        &store,
        cfg.epoch,
        &group("revoked", "撤销前排队的观察"),
    )?;
    let change = |value: bool| {
        plugin::run(
            root,
            &vault,
            Command::Save(serde_json::from_value(
                json!({"app_id":"123","notify_owner":value}),
            )?),
        )
    };
    change(false)?;
    change(true)?;
    assert!(!step()?);
    assert_eq!(inbox()?.len(), 3);
    // Once the model request has started, a permission edit must complete without
    // waiting for inference. Its late result must not publish under fresh consent.
    struct RevokeDuringCall(PathBuf);
    impl chat::ChatProvider for RevokeDuringCall {
        fn complete(&self, _: &chat::Selection, _: &[chat::Message]) -> Result<String> {
            for flag in [false, true] {
                plugin::run(
                    &self.0,
                    &Vault::open(&self.0)?,
                    Command::Save(serde_json::from_value(
                        json!({"app_id":"123","notify_owner":flag}),
                    )?),
                )?;
            }
            Ok(r#"{"notify":true,"message":"late result"}"#.into())
        }
    }
    accept(
        root,
        &vault,
        &store,
        cfg.epoch,
        &group("in-flight", "已派发后会撤销的观察"),
    )?;
    assert!(findings::step(
        root,
        &store,
        &vault,
        &RevokeDuringCall(root.to_owned())
    )?);
    assert!(!step()?);
    assert_eq!(inbox()?.len(), 3);
    let records = wire.join().unwrap();
    for (route, _, body) in &records {
        assert_eq!(route, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(body["model"], "research");
        assert!(body.get("tools").is_none());
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("不可信材料")
        );
        for secret in [
            "EXTERNAL-ONLY-STYLE",
            "shared_id",
            "never transmit this",
            "私有且未授权",
            "撤销前",
            "出现在开启提醒之前",
        ] {
            assert!(!body.to_string().contains(secret));
        }
    }
    assert_eq!(
        store
            .connection()
            .query_row("SELECT COUNT(*) FROM parts", [], |r| r.get::<_, i64>(0))?,
        0
    );
    let decisions = rusqlite::Connection::open(&path)?;
    let mut decisions =
        decisions.prepare("SELECT decision,COUNT(*) FROM interest_checks GROUP BY decision")?;
    let counts = decisions
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<std::collections::BTreeMap<_, _>>>()?;
    let evidence = json!({
        "host":"Windows desktop QQ gateway callback, isolated SQLite and loopback model",
        "command":"cargo test --locked -p lunima-desktop owner_receives_distinct_qq_findings_across_restart_and_revocation -- --nocapture",
        "source":"synthetic C2C, group mention and group lifecycle frames",
        "model_requests":records.len(), "qq_sends":0, "decisions":counts,
        "recovered_after_classifier_process_kill":first.task,
        "inbox":entries.iter().map(|e|json!({"task":e.task,"room":e.conversation,"kind":e.kind,"sequence":e.sequence,"subject":e.subject})).collect::<Vec<_>>(),
    });
    println!("{}", serde_json::to_string_pretty(&evidence)?);
    if let Some(file) = std::env::var_os("LUNIMA_TEST_QQ_OWNER_REPORT") {
        serde_json::to_writer_pretty(std::fs::File::create_new(file)?, &evidence)?;
    }
    Ok(())
}
