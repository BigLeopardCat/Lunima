//! Opt-in desktop acceptance. The local worker reads only the synthetic workspace.
//! A loopback broker keeps the upstream credential in memory and reserves attempts on disk.
use super::*;
use lunima_local::protocol::{self, ClientCommand};
use std::{
    fs,
    io::Write,
    net::{TcpListener, TcpStream},
    path::Path,
    thread,
};

const CAP: usize = 5;
const TITLE: &str = "预算";
const NAME: &str = "去预算会话打个招呼，说下午好";
const BY_NAME: &str = "下午好";
const BY_LINK: &str = "明天见";

fn write_json(path: &Path, value: &Value) -> Result<()> {
    fs::write(path, serde_json::to_vec_pretty(value)?)?;
    Ok(())
}

fn reserve(output: &Path) -> Result<usize> {
    for n in 1..=CAP {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output.join(format!("attempt-{n}.reserved")))
        {
            Ok(file) => {
                file.sync_all()?;
                return Ok(n);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err("hosted request limit reached".into())
}

fn respond(stream: &mut TcpStream, status: u16, kind: &str, body: &[u8]) -> Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status} test\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    Ok(())
}

struct Broker {
    profile: Profile,
    model: String,
    output: PathBuf,
    token: String,
    linked: String,
    http: Client,
}

impl Broker {
    fn forward(&self, stream: &mut TcpStream) -> Result<()> {
        let payload = attachment_test::read_authenticated_request(stream, Some(&self.token))?;
        if payload["model"] != self.model {
            return Err("unexpected model".into());
        }
        let messages = payload["messages"].as_array().ok_or("missing messages")?;
        let last = messages
            .last()
            .and_then(|m| m["content"].as_str())
            .ok_or("missing user request")?;
        if last == TITLE {
            return respond(
                stream,
                200,
                "application/json",
                br#"{"choices":[{"message":{"role":"assistant","content":"ready"}}]}"#,
            );
        }
        let case = if last == NAME || last.starts_with(&format!("{NAME}\n\n")) {
            "name"
        } else if last == self.linked || last.starts_with(&format!("{}\n\n", self.linked)) {
            "link"
        } else {
            return Err("request outside synthetic test scope".into());
        };
        let n = reserve(&self.output)?;
        write_json(
            &self.output.join(format!("attempt-{n}.json")),
            &json!({"attempt":n,"case":case,"status":"dispatching"}),
        )?;
        let start = Instant::now();
        let response = self
            .profile
            .request(
                &self.http,
                reqwest::Method::POST,
                "chat/completions",
                Some(&format!("lunima-synthetic-{case}")),
            )?
            .json(&payload)
            .send()
            .map_err(|e| e.without_url())?;
        let status = response.status().as_u16();
        let kind = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("application/json")
            .to_owned();
        let mut body = Vec::new();
        response.take(2 * 1024 * 1024).read_to_end(&mut body)?;
        write_json(
            &self.output.join(format!("attempt-{n}.json")),
            &json!({"attempt":n,"case":case,"http":status,"elapsedMs":start.elapsed().as_millis(),"stream":payload["stream"]}),
        )?;
        respond(stream, status, &kind, &body)
    }
}

fn wait(root: &Path, id: &str) -> Result<Value> {
    let end = Instant::now() + Duration::from_secs(125);
    loop {
        let view = protocol::call(root, ClientCommand::Show { task: id.into() })?;
        if matches!(
            view["state"].as_str(),
            Some("waiting" | "failed" | "completed" | "cancelled")
        ) {
            return Ok(view);
        }
        if Instant::now() > end {
            return Err("desktop turn timed out".into());
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "requires explicit authorization for up to five configured OpenCode Go model HTTP attempts"]
fn configured_desktop_conversation_messages() -> Result<()> {
    let (model, profile, report) = eval::configured()?;
    let base = Url::parse(&profile.base_url)?;
    if model != "deepseek-v4.1-flash"
        || base.origin().ascii_serialization() != "https://opencode.ai"
        || !matches!(
            base.path()
                .trim_end_matches('/')
                .trim_end_matches("/chat/completions"),
            "/zen/go"
                | "/zen/go/v1"
                | "/inference/go"
                | "/inference/go/v1"
                | "/inference/go/openai/v1"
        )
    {
        return Err("requires the configured OpenCode Go DeepSeek Flash profile".into());
    }
    let output = report.parent().ok_or("missing report directory")?;
    let root = tempfile::tempdir()?;
    let target = Uuid::new_v4().to_string();
    let linked = format!("给 lunima://conversation/{target} 说{BY_LINK}");
    let socket = TcpListener::bind(("127.0.0.1", 0))?;
    let address = socket.local_addr()?;
    let token = Uuid::new_v4().to_string();
    let vault = Vault::open(root.path())?;
    save(
        &vault,
        None,
        "synthetic-broker",
        &format!("http://{address}/v1"),
        Some(token.clone()),
        Some(vec![model.clone()]),
    )?;
    let selection = summaries(&vault)?[0]["id"]
        .as_str()
        .ok_or("missing local fixture profile")?
        .to_string();
    let broker = Broker {
        profile,
        model: model.clone(),
        output: output.into(),
        linked: linked.clone(),
        token,
        http: Client::builder()
            .timeout(Duration::from_secs(100))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()?,
    };
    thread::spawn(move || {
        for mut stream in socket.incoming().flatten() {
            if broker.forward(&mut stream).is_err() {
                let _=respond(&mut stream,403,"application/json",br#"{"error":{"message":"request outside the available synthetic test budget"}}"#);
            }
        }
    });
    let _worker = attachment_test::Worker::start(root.path())?;
    let send = |room: &str, text: &str, actions: bool| -> Result<Value> {
        let cmd: ClientCommand = serde_json::from_value(
            json!({"Chat":{"command_id":Uuid::new_v4().to_string(),"conversation":room,
            "profile":selection,"model":model,"workspace_actions":actions,"allow_conversation_messages":actions,
            "memory_topic":["desktop.preferences"],"session_memory_topic":["desktop.preferences"],"text":text}}),
        )?;
        let id = protocol::call(root.path(), cmd)?["task"]
            .as_str()
            .ok_or("missing task")?
            .to_string();
        wait(root.path(), &id)
    };
    let seed = send(&target, TITLE, false)?;
    assert_eq!(seed["state"], "completed");
    let mut cases = Vec::new();
    let mut kernel = lunima_core::Kernel::session(&lunima_core::Database::sqlite(
        root.path().join("state.sqlite"),
    ))?;
    let dest = lunima_local::chat::context(&target)?;
    for (name, goal, body) in [("name", NAME, BY_NAME), ("link", linked.as_str(), BY_LINK)] {
        let source = Uuid::new_v4().to_string();
        let view = send(&source, goal, true)?;
        let incoming = kernel
            .conversation_history(&dest, None, 32)?
            .turns
            .into_iter()
            .filter(|t| t.origin == "message" && t.source_conversation.as_deref() == Some(&source))
            .collect::<Vec<_>>();
        let obs = view["observations"]
            .as_array()
            .ok_or("missing observations")?;
        let dispatched = obs
            .iter()
            .filter(|o| o["action"]["tool"] == "conversation.send")
            .count();
        let passed = incoming.len() == 1
            && incoming[0].goal.as_deref() == Some(body)
            && dispatched == 1
            && view["artifact"] == format!("已送达「{TITLE}」：{body}");
        cases.push(json!({"case":name,"input":goal,"source":source,"sourceTask":view["id"],"state":view["state"],"receipt":view["artifact"],
          "problem":view["problem"],"questions":view["input_requests"],"actions":obs.iter().map(|o|&o["action"]["tool"]).collect::<Vec<_>>(),
          "incoming":incoming,"passed":passed}));
        write_json(
            &report,
            &json!({"model":model,"fixture":"temporary desktop executor, synthetic conversations only","maxHttpAttempts":CAP,"target":target,"cases":cases}),
        )?;
    }
    assert!(
        cases.iter().all(|c| c["passed"] == true),
        "inspect the synthetic desktop report"
    );
    Ok(())
}
