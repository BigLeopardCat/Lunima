use super::*;
use lunima_local::{
    chat,
    executor::serve_desktop,
    protocol::{ClientCommand, call},
};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::Instant,
};

const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
// A minimal DOCX package with one paragraph plus its content type and relationship parts.
const DOCX: &str = concat!(
    "UEsDBBQAAAAIAAAAIQCsbhJangAAANwAAAATAAAAW0NvbnRlbnRfVHlwZXNdLnhtbF2PsQ7CMBBDf6XKitqrGBhQ24UdGP",
    "iBU3JtI5pLlBwF/p4EpA6Mlu1nubu9A6Xq5RZOvZpFwhEg6ZkcpsYH4uyMPjqULOMEAfUdJ4J92x5AexZiqaUw1NBdVorR",
    "GqquGOWMjnoFTx8NGK8fLiebTFPV6Vcry73CEBarUaxnWNn8bdZ+HK2mrV9oIXpNKVme3NJsjkPLu4KHoYPvqeEDUEsDBB",
    "QAAAAIAAAAIQBhey9DiQAAAPIAAAALAAAAX3JlbHMvLnJlbHONzzsOAiEQBuCrEA6ws1pYGKCy2dZ4AQLDIy6PDBj19lJY",
    "rMbCcuaffH9GnHHVPZbcQqyNPdKam+Sh93oEaCZg0m0qFfNIXKGk+xjJQ9Xmqj3Cfp4PQFuDK7E12WIlp8XuOLs8K/5jF+",
    "eiwVMxt4S5/6j4uhiyJo9d8nshC/a9ngbLQQn4eFG9AFBLAwQUAAAACAAAACEAQnjMEHwAAACpAAAAEQAAAHdvcmQvZG9j",
    "dW1lbnQueG1sRc5RCsIwDAbgq4wdwAwffCi1t/AAtY1bYUlj01G9vesEfflC+OFPbDMxh42Q6/CildW067jUKgZAw4Lk9Z",
    "QFec8euZCv+1pmaLlEKTmgauKZVjhP0wXIJx6dbeae47tP6ZROdTdOzw2H3zXxqn5GCz3slkM5/BbA/zn3AVBLAQIUABQA",
    "AAAIAAAAIQCsbhJangAAANwAAAATAAAAAAAAAAAAAACAAQAAAABbQ29udGVudF9UeXBlc10ueG1sUEsBAhQAFAAAAAgAAA",
    "AhAGF7L0OJAAAA8gAAAAsAAAAAAAAAAAAAAIABzwAAAF9yZWxzLy5yZWxzUEsBAhQAFAAAAAgAAAAhAEJ4zBB8AAAAqQAA",
    "ABEAAAAAAAAAAAAAAIABgQEAAHdvcmQvZG9jdW1lbnQueG1sUEsFBgAAAAADAAMAuQAAACwCAAAAAA==",
);
const FILE_TEXT: &str = "fn marker() {}\n// 附件独有内容";

pub(super) struct Worker(Child);

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Worker {
    pub(super) fn start(root: &Path) -> Result<Self> {
        let mut worker = Self(
            Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "integrations::models::attachment_test::executor_fixture",
                ])
                .env("LUNIMA_TEST_ATTACHMENT_ROOT", root)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if call(root, ClientCommand::Ping).is_ok() {
                return Ok(worker);
            }
            if worker.0.try_wait()?.is_some() || Instant::now() >= deadline {
                return Err("attachment executor fixture failed to start".into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
#[ignore = "subprocess for the attachment integration test"]
fn executor_fixture() -> Result<()> {
    let root = PathBuf::from(
        std::env::var_os("LUNIMA_TEST_ATTACHMENT_ROOT").ok_or("missing fixture root")?,
    );
    serve_desktop(&root, 2, Arc::new(Provider::new(root.clone())?))
}

pub(super) fn read_request(stream: &mut TcpStream) -> Result<Value> {
    read_authenticated_request(stream, None)
}

pub(super) fn read_authenticated_request(
    stream: &mut TcpStream,
    token: Option<&str>,
) -> Result<Value> {
    stream.set_read_timeout(Some(Duration::from_secs(4)))?;
    read_chat_request(stream, token)
}

pub(super) fn read_chat_request(stream: impl Read, token: Option<&str>) -> Result<Value> {
    let mut authenticated = token.is_none();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    assert!(line.starts_with("POST /v1/chat/completions "));
    let mut length = None;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err("missing fixture request body".into());
        }
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("authorization")
            && token.is_some_and(|t| value.trim().strip_prefix("Bearer ") == Some(t))
        {
            authenticated = true;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse()?);
        }
    }
    if !authenticated {
        return Err("broker authorization failed".into());
    }
    let length = length.ok_or("request is missing a Content-Length header")?;
    if length > 4 * 1024 * 1024 {
        return Err("fixture request exceeds size limit".into());
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

fn wait_turn(root: &Path, task: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let turn = call(root, ClientCommand::Show { task: task.into() })?;
        if matches!(
            turn["state"].as_str(),
            Some("completed" | "failed" | "waiting")
        ) {
            return Ok(turn);
        }
        if Instant::now() >= deadline {
            return Err(format!("fixture turn did not finish: {}", turn["state"]).into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn missing_profile_fails_the_turn_and_cannot_arm_a_new_reminder() -> Result<()> {
    let root = tempfile::tempdir()?;
    let _worker = Worker::start(root.path())?;
    let profile = Uuid::new_v4().to_string();
    let room = Uuid::new_v4().to_string();
    let response = call(
        root.path(),
        serde_json::from_value(json!({"Chat":{
            "command_id":"no-profile","conversation":room,"profile":profile,
            "model":"absent","text":"do not generate an offline reply"
        }}))?,
    )?;
    let stopped = wait_turn(root.path(), response["task"].as_str().unwrap())?;
    assert_eq!(stopped["state"], "failed");
    assert!(stopped["artifact"].is_null());
    assert!(
        stopped["problem"]
            .as_str()
            .unwrap()
            .contains("设置中配置模型 API")
    );
    let error = call(
        root.path(),
        serde_json::from_value(json!({"ScheduleFollowUp":{
            "id":room,"due_at_ms":1,"profile":profile,"model":"absent","text":"do not schedule"
        }}))?,
    )
    .unwrap_err();
    assert!(error.to_string().contains("设置中配置模型 API"));
    assert_eq!(call(root.path(), ClientCommand::FollowUps)?, json!([]));
    Ok(())
}

#[test]
fn http_429_is_typed_for_models_and_persists_a_single_rejected_chat_reply() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (origin, requests) = crate::integrations::tests::responses([
        (
            "429 Too Many Requests",
            r#"{"error":{"message":"tools unsupported"}}"#,
        ),
        (
            "429 Too Many Requests",
            r#"{"error":{"message":"stream unsupported"}}"#,
        ),
    ]);
    let vault = Vault::open(root.path())?;
    save(
        &vault,
        None,
        "Local quota fixture",
        &format!("{origin}/v1"),
        None,
        Some(vec!["limited".into()]),
    )?;
    let selection = Selection {
        profile: vault.model_ids()?.remove(0),
        model: "limited".into(),
    };
    let room = Uuid::new_v4().to_string();
    let provider = Provider::new(root.path().into())?;
    let error = provider
        .complete_plan(
            &room,
            &selection,
            &[Message {
                role: "user",
                content: "Synthetic probe".into(),
            }],
        )
        .unwrap_err();

    let _worker = Worker::start(root.path())?;
    let command = json!({"Chat":{"command_id":"limited-turn","conversation":room,"profile":selection.profile,
        "model":selection.model,"text":"Synthetic chat"}});
    let task = call(root.path(), serde_json::from_value(command.clone())?)?["task"]
        .as_str()
        .unwrap()
        .to_owned();
    let turn = wait_turn(root.path(), &task)?;
    let replay = call(root.path(), serde_json::from_value(command)?)?;
    let [(_, _, plan), (_, _, reply)] = requests.join().unwrap();
    assert!(plan.get("tools").is_some() && reply.get("tools").is_none() && reply["stream"] == true);
    assert!(error.is::<lunima_core::ModelRateLimited>());
    assert_eq!(replay["task"], task);
    assert_eq!(turn["state"], "failed");
    assert_eq!(turn["problem"], "model.reply failed: 模型服务返回 HTTP 429");
    let receipts = rusqlite::Connection::open_with_flags(
        root.path().join("model-receipts.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let rejected = receipts
        .prepare("SELECT success, value FROM replies")?
        .query_map([], |row| {
            Ok((row.get::<_, bool>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(rejected, [(false, "模型服务返回 HTTP 429".into())]);
    Ok(())
}

#[test]
fn attachments_reach_the_model_and_stay_with_their_conversation() -> Result<()> {
    let root = tempfile::tempdir()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let vault = Vault::open(root.path())?;
    save(
        &vault,
        None,
        "Fixture",
        &format!("http://{}/v1", listener.local_addr()?),
        None,
        Some(vec!["vision".into(), "text".into(), "reject".into()]),
    )?;
    let profile = vault.model_ids()?.remove(0);
    let (tx, rx) = mpsc::channel();
    let server = thread::spawn(move || -> Result<()> {
        for _ in 0..6 {
            let (mut stream, _) = listener.accept()?;
            let request = read_request(&mut stream)?;
            let (status, response) = if request["model"] == "reject" {
                (
                    "400 Bad Request",
                    json!({"error": {"message": format!("image not supported: data:image/png;base64,{PNG}")}}),
                )
            } else {
                (
                    "200 OK",
                    json!({"choices":[{"message":{"content":"model reply"}}]}),
                )
            };
            let body = serde_json::to_vec(&response)?;
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )?;
            stream.write_all(&body)?;
            tx.send(request)?;
        }
        Ok(())
    });
    let worker = Worker::start(root.path())?;
    let room = Uuid::new_v4().to_string();
    let other_room = Uuid::new_v4().to_string();
    let send = |id: &str,
                conversation: &str,
                model: &str,
                text: &str,
                attachment_ids: Vec<String>,
                coordinated: bool|
     -> Result<String> {
        let response = call(
            root.path(),
            ClientCommand::Chat {
                command_id: id.into(),
                conversation: conversation.into(),
                profile: profile.clone(),
                model: model.into(),
                anchor: None,
                coordinated,
                peer: Vec::new(),
                memory_topic: Vec::new(),
                session_memory_topic: Vec::new(),
                workspace_actions: false,
                allow_conversation_messages: false,
                allow_follow_up: false,
                text: text.into(),
                attachment_ids,
            },
        )?;
        Ok(response["task"].as_str().ok_or("missing task ID")?.into())
    };
    let request = || rx.recv_timeout(Duration::from_secs(5));
    let prior = send("prior", &room, "vision", "prior plain text", vec![], false)?;
    assert_eq!(wait_turn(root.path(), &prior)?["state"], "completed");
    let first_turn = request()?;
    assert_eq!(first_turn["messages"][0]["role"], "system");
    assert_eq!(
        first_turn["messages"][0]["content"],
        super::super::agent::LUNIMA
    );
    assert_eq!(
        first_turn["messages"][1],
        json!({"role":"user", "content":"prior plain text"})
    );

    let image = chat::stage_attachment(root.path(), &room, "clipboard.png", PNG)?;
    let source =
        chat::stage_attachment_bytes(root.path(), &room, "scope.rs", FILE_TEXT.as_bytes())?;
    let document = chat::stage_attachment(root.path(), &room, "fixture.docx", DOCX)?;
    let ids = || vec![image.id.clone(), source.id.clone(), document.id.clone()];
    assert!(
        send(
            "wrong-scope",
            &other_room,
            "vision",
            "wrong conversation",
            ids(),
            false
        )
        .is_err()
    );
    assert!(send("coordinated", &room, "vision", "team request", ids(), true).is_err());
    let attached = send("attached", &room, "vision", "", ids(), false)?;
    assert_eq!(
        send("attached", &room, "vision", "", ids(), false)?,
        attached
    );
    assert!(
        send(
            "attached",
            &room,
            "vision",
            "",
            vec![source.id.clone()],
            false
        )
        .is_err()
    );
    let completed = wait_turn(root.path(), &attached)?;
    assert_eq!(completed["state"], "completed");
    assert!(!completed.to_string().contains("附件独有内容"));
    assert!(!completed.to_string().contains(PNG));
    let first = request()?;
    let messages = first["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], super::super::agent::LUNIMA);
    assert_eq!(
        messages[1],
        json!({"role":"user", "content":"prior plain text"})
    );
    assert_eq!(
        messages[2],
        json!({"role":"assistant", "content":"model reply"})
    );
    let parts = messages[3]["content"].as_array().unwrap();
    assert_eq!(messages[3]["role"], "user");
    assert!(parts.iter().any(|p| p["type"] == "image_url"
        && p["image_url"]["url"] == format!("data:image/png;base64,{PNG}")));
    assert!(parts.iter().any(|p| {
        p["type"] == "text"
            && p["text"]
                .as_str()
                .is_some_and(|s| s.contains("scope.rs") && s.contains("2 | // 附件独有内容"))
    }));
    assert!(parts.iter().any(|p| {
        p["type"] == "text"
            && p["text"].as_str().is_some_and(|s| {
                s.contains("fixture.docx") && s.contains("Paragraph 1 | Unique document passage")
            })
    }));
    let refresh = call(
        root.path(),
        ClientCommand::Refresh {
            after: None,
            task: Some(attached.clone()),
        },
    )?;
    assert_eq!(
        refresh["turns"][1]["attachments"],
        json!([image, source, document])
    );
    assert!(!refresh.to_string().contains("附件独有内容"));
    assert!(!refresh.to_string().contains(PNG));
    assert!(!refresh.to_string().contains("Unique document passage"));

    drop(worker);
    let _worker = Worker::start(root.path())?;
    let continued = send(
        "follow-text",
        &room,
        "vision",
        "继续核对附件",
        vec![],
        false,
    )?;
    assert_eq!(wait_turn(root.path(), &continued)?["state"], "completed");
    let follow = request()?;
    assert_eq!(follow["messages"][3], messages[3]);
    assert_eq!(follow["messages"][5]["content"], "继续核对附件");

    let unrelated = send(
        "unrelated",
        &other_room,
        "vision",
        "unrelated plain text",
        vec![],
        false,
    )?;
    assert_eq!(wait_turn(root.path(), &unrelated)?["state"], "completed");
    assert_eq!(
        request()?["messages"],
        json!([messages[0], { "role":"user", "content":"unrelated plain text" }])
    );
    let switched = send(
        "new-model",
        &room,
        "text",
        "using another model",
        vec![],
        false,
    )?;
    assert_eq!(wait_turn(root.path(), &switched)?["state"], "completed");
    let switched_request = request()?.to_string();
    assert!(switched_request.contains("scope.rs"));
    assert!(!switched_request.contains("附件独有内容"));
    assert!(!switched_request.contains(PNG));
    assert!(!switched_request.contains("Unique document passage"));

    let rejected = send("rejected", &room, "reject", "", vec![image.id], false)?;
    let rejected = wait_turn(root.path(), &rejected)?;
    assert_eq!(rejected["state"], "failed");
    let reason = rejected["problem"].as_str().ok_or("missing model error")?;
    assert!(reason.contains("HTTP 400"));
    assert!(reason.contains("附件"));
    assert!(!reason.contains(PNG));
    assert!(request()?.to_string().contains(PNG));
    server.join().map_err(|_| "fixture model panicked")??;
    Ok(())
}
