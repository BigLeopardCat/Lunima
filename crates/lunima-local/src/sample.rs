//! The document-comparison sample owns all domain language and fixture data.
use lunima_core::{
    Action, Decision, DeliveryRequest, Grant, Host, Model, Reconciliation, Result, Snapshot,
    ToolCall,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const GOAL: &str =
    "比较甲、乙的费用和离线可用性，每条判断注明来源，在当前工作区给我一份私有草稿";
pub const OFFLINE_GOAL: &str = "去掉费用，只比较离线可用性，保留出处";
pub const PRIVATE_GOAL: &str = "比较甲乙的费用和离线能力，给我一份私稿。";
pub const SHARE_GOAL: &str = "比较甲乙的费用和离线能力，把结果放进本机共享目录。";
pub const OFFLINE_PRIVATE_GOAL: &str = "只比较甲乙的离线能力，给我一份私稿。";
pub const SLOW_GOAL: &str = "慢速复核甲乙的费用和离线能力，给我一份私稿。";
pub const SLOW_OFFLINE_GOAL: &str = "慢速复核甲乙材料，只比较离线能力，给我一份私稿。";
pub const VERIFY_OFFLINE_GOAL: &str = "比较甲乙的离线能力，先向我核实乙方案，再给我一份私稿。";
const VERIFY_OFFLINE_QUESTION: &str =
    "乙的材料只写了首次登录需要联网。登录成功后断网，你实际试过哪些操作，结果怎样？";
pub const OFFLINE_QUESTION: &str = "为什么乙的日常离线能力待确认？";
const A: &str = include_str!("../materials/A.md");
const B: &str = include_str!("../materials/B.md");

pub fn grants() -> Vec<Grant> {
    [
        ("document.read", "A"),
        ("document.read", "B"),
        ("draft.save", "private"),
    ]
    .into_iter()
    .map(|(tool, resource)| Grant {
        tool: tool.into(),
        resource: resource.into(),
    })
    .collect()
}

#[derive(Serialize, Deserialize)]
struct Document {
    path: String,
    content: String,
}

impl Document {
    // Drafts and materials are sibling directories in the sample workspace.
    fn link_from_draft(&self) -> Result<String> {
        let name = Path::new(&self.path)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("sample document is missing its file name")?;
        Ok(format!("../materials/{name}"))
    }
}

pub fn explain_offline(task: &Snapshot) -> Result<String> {
    let read = task
        .observations
        .iter()
        .find(|o| o.action.tool == "document.read" && o.action.resource == "B")
        .ok_or("这份委托还没有读取乙方案。")?;
    let document: Document = serde_json::from_str(&read.output)?;
    if document.content != B {
        return Err("材料已变化，固定模型无法给出原来的判断。".into());
    }
    if task
        .input_requests
        .iter()
        .any(|r| r.question == VERIFY_OFFLINE_QUESTION && r.reply.is_some())
    {
        return Ok("首次登录需要联网来自乙方案「登录」一节。登录后断网的体验来自你在这项委托中的回复，草稿在「用户补充」中单独引用。".into());
    }
    Ok("乙方案「登录」一节只写了“首次登录需要联网”。它没有说明登录成功后断网还能否编辑，所以日常离线能力仍待确认。".into())
}

pub struct FixedModel;

impl Model for FixedModel {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        let include_prices = match task.goal.as_str() {
            GOAL | PRIVATE_GOAL | SHARE_GOAL | SLOW_GOAL => true,
            OFFLINE_GOAL | OFFLINE_PRIVATE_GOAL | SLOW_OFFLINE_GOAL | VERIFY_OFFLINE_GOAL => false,
            _ => return Err("fixed model has no response for this goal".into()),
        };
        for resource in ["A", "B"] {
            if !task
                .observations
                .iter()
                .any(|o| o.action.tool == "document.read" && o.action.resource == resource)
            {
                return Ok(Decision::Act(Action {
                    tool: "document.read".into(),
                    resource: resource.into(),
                    input: if resource == "A"
                        && matches!(task.goal.as_str(), SLOW_GOAL | SLOW_OFFLINE_GOAL)
                    {
                        "slow-read".into()
                    } else {
                        String::new()
                    },
                }));
            }
        }
        if let Some(saved) = task
            .observations
            .iter()
            .find(|o| o.action.tool == "draft.save")
        {
            if matches!(
                task.goal.as_str(),
                PRIVATE_GOAL | SHARE_GOAL | OFFLINE_PRIVATE_GOAL
            ) {
                return Ok(Decision::RequestDelivery(DeliveryRequest {
                    artifact: saved.output.clone(),
                    action: Action {
                        tool: "draft.share".into(),
                        resource: "shared".into(),
                        input: saved.action.input.clone(),
                    },
                    purpose: "将这份比较稿的完整副本交付到本机工作区的共享目录。".into(),
                }));
            }
            return Ok(Decision::Complete(saved.output.clone()));
        }
        let document = |resource: &str| -> Result<Document> {
            let observation = task
                .observations
                .iter()
                .find(|o| o.action.resource == resource && o.action.tool == "document.read")
                .ok_or("missing document")?;
            Ok(serde_json::from_str(&observation.output)?)
        };
        let a = document("A")?;
        let b = document("B")?;
        if a.content != A || b.content != B {
            return Err("fixture changed: fixed response has no matching evidence".into());
        }
        let reply = if task.goal == VERIFY_OFFLINE_GOAL {
            let Some(text) = task
                .input_requests
                .iter()
                .find(|request| request.question == VERIFY_OFFLINE_QUESTION)
                .and_then(|request| request.reply.as_deref())
            else {
                return Ok(Decision::RequestInput(VERIFY_OFFLINE_QUESTION.into()));
            };
            Some(text)
        } else {
            None
        };
        let a_link = a.link_from_draft()?;
        let b_link = b.link_from_draft()?;
        let mut body = format!(
            "# 甲、乙方案比较草稿

任务：{}

| 项目 | 甲方案 | 乙方案 |
| --- | --- | --- |
",
            if include_prices {
                &task.goal
            } else {
                "只比较甲、乙的离线可用性，保留出处。"
            },
        );
        if include_prices {
            body.push_str(
                "| 费用 | 每席每月 30 元。来源：A#price | 每席每月 50 元。来源：B#price |\n",
            );
        }
        let b_offline = if reply.is_some() {
            "材料未说明日常离线能力。用户在这项委托中的回复见下文。"
        } else {
            "日常离线能力仍待确认，材料没有说明。"
        };
        body.push_str(&format!("| 离线可用性 | 断网后可编辑，重新联网后同步。来源：A#offline | 首次登录需要联网。来源：B#login。{b_offline} |

## 来源

- [A#offline · 甲方案 › 离线]({a_link}#离线)
- [B#login · 乙方案 › 登录]({b_link}#登录)
"));
        if include_prices {
            body.push_str(&format!("- [A#price · 甲方案 › 费用]({a_link}#费用)\n- [B#price · 乙方案 › 费用]({b_link}#费用)\n"));
        }
        if let Some(text) = reply {
            body.push_str("\n## 用户补充\n\n");
            // Quote the participant verbatim as plain text in the Markdown draft.
            for line in text.lines() {
                body.push_str("    ");
                body.push_str(line);
                body.push('\n');
            }
        } else {
            body.push_str("\n本稿由固定模型根据本次读取的两份样例材料生成。\n");
        }
        Ok(Decision::Act(Action {
            tool: "draft.save".into(),
            resource: "private".into(),
            input: body,
        }))
    }
}

pub struct SampleHost {
    root: PathBuf,
    started: std::time::Instant,
    run: uuid::Uuid,
    append_only: bool,
    fault: Option<SampleFault>,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SampleFault {
    /// Publish after-save.json and wait before returning the tool result.
    PauseAfterSave,
    /// Pause after the shared copy lands but before its receipt reaches SQLite.
    PauseAfterShare,
    /// Simulate a draft service which times out during receipt lookup.
    ReceiptTimeout,
}

impl SampleHost {
    pub fn initialize(root: &Path) -> Result<Self> {
        Self::with_options(root, false, None)
    }

    pub fn with_options(
        root: &Path,
        append_only: bool,
        fault: Option<SampleFault>,
    ) -> Result<Self> {
        fs::create_dir_all(root)?;
        // Pin the service contract separately from its receipts. Losing the
        // receipt store cannot make an append-only tool safe to run again.
        let receipts = root.join("sample-draft-service");
        let mode = root.join("sample-draft-mode");
        let append_only = match fs::read_to_string(&mode) {
            Ok(value) => match value.trim() {
                "append-only" => true,
                "keyed" if !append_only => false,
                "keyed" => {
                    return Err("select the append-only sample service in a fresh workspace".into());
                }
                _ => return Err("unrecognized sample draft service".into()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if receipts.try_exists()?
                    || (append_only && root.join("state.sqlite").try_exists()?)
                {
                    return Err(
                        "cannot change the service contract of an existing workspace".into(),
                    );
                }
                publish(
                    &mode,
                    if append_only {
                        b"append-only\n"
                    } else {
                        b"keyed\n"
                    },
                )?;
                append_only
            }
            Err(e) => return Err(e.into()),
        };
        if append_only {
            fs::create_dir_all(&receipts)?;
        }
        fs::create_dir_all(root.join("materials"))?;
        fs::create_dir_all(root.join("drafts"))?;
        for (name, content) in [("A.md", A), ("B.md", B)] {
            let path = root.join("materials").join(name);
            if !path.exists() {
                fs::write(path, content)?;
            }
        }
        Ok(Self {
            root: root.canonicalize()?,
            started: std::time::Instant::now(),
            run: uuid::Uuid::new_v4(),
            append_only,
            fault,
        })
    }

    fn draft(&self, id: uuid::Uuid) -> PathBuf {
        self.root.join("drafts").join(format!("{id}.md"))
    }

    fn receipt(&self, operation: uuid::Uuid) -> PathBuf {
        self.root
            .join("sample-draft-service")
            .join(operation.to_string())
    }

    fn verify(&self, id: uuid::Uuid, action: &Action) -> Result<Option<String>> {
        verify_file(&self.draft(id), action)
    }

    fn shared_file(&self, operation: &str) -> Result<PathBuf> {
        let id = uuid::Uuid::parse_str(operation)?;
        let dir = self.root.join("shared");
        if dir.try_exists()? && dir.canonicalize()? != dir {
            return Err("shared directory is outside the host scope".into());
        }
        Ok(dir.join(format!("{id}.md")))
    }

    /// Read only a known sample artifact observed on this particular commission.
    pub fn read_artifact(&self, task: &Snapshot, shared: bool) -> Result<String> {
        let (folder, path) = if shared {
            (
                "shared",
                task.delivery.as_ref().and_then(|d| d.result.as_deref()),
            )
        } else {
            (
                "drafts",
                task.observations
                    .iter()
                    .find(|o| o.action.tool == "draft.save")
                    .map(|o| o.output.as_str())
                    .or_else(|| task.delivery.as_ref().map(|d| d.artifact.as_str())),
            )
        };
        let path = Path::new(path.ok_or("no matching artifact receipt")?);
        let file = path.canonicalize()?;
        if file.parent() != Some(self.root.join(folder).as_path())
            || file.extension().and_then(|s| s.to_str()) != Some("md")
            || uuid::Uuid::parse_str(file.file_stem().and_then(|s| s.to_str()).unwrap_or(""))
                .is_err()
        {
            return Err("artifact outside the host scope".into());
        }
        Ok(fs::read_to_string(file)?)
    }

    fn save(&self, operation: uuid::Uuid, action: &Action) -> Result<String> {
        let id = if self.append_only {
            // This service creates a new document on every actual invocation.
            uuid::Uuid::new_v4()
        } else {
            if let Some(path) = self.verify(operation, action)? {
                return Ok(path);
            }
            operation
        };
        let path = self.draft(id);
        publish(&path, action.input.as_bytes())?;
        if self.append_only {
            publish(&self.receipt(operation), id.to_string().as_bytes())?;
        }
        self.pause_after(
            operation.to_string().as_str(),
            SampleFault::PauseAfterSave,
            "after-save.json",
        )?;
        Ok(display_path(&path))
    }

    fn pause_after(&self, operation: &str, fault: SampleFault, marker: &str) -> Result<()> {
        if self.fault == Some(fault) {
            let marker = self.root.join(marker);
            let signal = serde_json::json!({"operation": operation});
            publish(&marker, &serde_json::to_vec(&signal)?)?;
            while marker.try_exists()? {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        Ok(())
    }
}

fn verify_file(path: &Path, action: &Action) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) if text == action.input => Ok(Some(display_path(path))),
        Ok(_) => Err("draft content conflicts with recorded action".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension("tmp");
    let mut file = fs::File::create(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, path)?;
    Ok(())
}

impl Host for SampleHost {
    fn execute_for(&self, call: &ToolCall<'_>, action: &Action) -> Result<String> {
        if action.tool != "document.read" || action.input != "slow-read" || action.resource != "A" {
            return self.execute(call.operation, action);
        }
        let dir = self.root.join("tool-timings");
        fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{}.json", uuid::Uuid::parse_str(call.operation)?));
        let start = self.started.elapsed().as_micros() as u64;
        let trace = |end: Option<u64>| {
            publish(
                &file,
                &serde_json::to_vec(&serde_json::json!({
                    "run":self.run.to_string(),"task":call.task,"operation":call.operation,"tool":action.tool,
                    "start_us":start,"end_us":end
                }))?,
            )
        };
        trace(None)?;
        // A repeatable stand-in for a slow document service, followed by the real file read.
        std::thread::sleep(std::time::Duration::from_secs(6));
        let result = self.execute(call.operation, action);
        trace(Some(self.started.elapsed().as_micros() as u64))?;
        result
    }
    fn execute(&self, operation: &str, action: &Action) -> Result<String> {
        // The host enforces its own scope independently of the kernel grant.
        match (action.tool.as_str(), action.resource.as_str()) {
            ("document.read", resource @ ("A" | "B"))
                if action.input.is_empty()
                    || (action.resource == "A" && action.input == "slow-read") =>
            {
                let path = self.root.join("materials").join(format!("{resource}.md"));
                Ok(serde_json::to_string(&Document {
                    path: display_path(&path),
                    content: fs::read_to_string(path)?,
                })?)
            }
            ("draft.save", "private") => self.save(uuid::Uuid::parse_str(operation)?, action),
            ("draft.share", "shared") => {
                let path = self.shared_file(operation)?;
                if let Some(existing) = verify_file(&path, action)? {
                    return Ok(existing);
                }
                fs::create_dir_all(self.root.join("shared"))?;
                publish(&path, action.input.as_bytes())?;
                self.pause_after(operation, SampleFault::PauseAfterShare, "after-share.json")?;
                Ok(display_path(&path))
            }
            _ => Err("sample host denied tool or resource".into()),
        }
    }

    fn reconcile(&self, operation: &str, action: &Action) -> Result<Reconciliation> {
        match (action.tool.as_str(), action.resource.as_str()) {
            ("draft.share", "shared") => {
                let path = self.shared_file(operation)?;
                Ok(match verify_file(&path, action)? {
                    Some(receipt) => Reconciliation::Applied(receipt),
                    None => Reconciliation::SafeToRetry,
                })
            }
            ("document.read", "A" | "B")
                if action.input.is_empty()
                    || (action.resource == "A" && action.input == "slow-read") =>
            {
                Ok(Reconciliation::SafeToRetry)
            }
            ("draft.save", "private") => {
                let operation = uuid::Uuid::parse_str(operation)?;
                if self.fault == Some(SampleFault::ReceiptTimeout) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "draft receipt service timed out",
                    )
                    .into());
                }
                let id = if self.append_only {
                    match fs::read_to_string(self.receipt(operation)) {
                        Ok(id) => uuid::Uuid::parse_str(&id)?,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound =>
                            return Ok(Reconciliation::Unknown("no receipt from the append-only service; another call could create a duplicate".into())),
                        Err(error) => return Err(error.into()),
                    }
                } else {
                    operation
                };
                Ok(match self.verify(id, action)? {
                    Some(path) => Reconciliation::Applied(path),
                    None if self.append_only => {
                        Reconciliation::Unknown("receipt refers to a missing draft".into())
                    }
                    None => Reconciliation::SafeToRetry,
                })
            }
            _ => Err("sample host denied receipt lookup for tool or resource".into()),
        }
    }
}

pub fn display_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/")
}
