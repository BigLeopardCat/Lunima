//! The document-comparison sample owns all domain language and fixture data.
use crate::{Action, Decision, Grant, Host, Model, Reconciliation, Result, Snapshot};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const GOAL: &str =
    "比较甲、乙的费用和离线可用性，每条判断注明来源，在当前工作区给我一份私有草稿";
pub const OFFLINE_GOAL: &str = "去掉费用，只比较离线可用性，保留出处";
const A: &str = include_str!("../examples/materials/A.md");
const B: &str = include_str!("../examples/materials/B.md");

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

pub struct FixedModel;

impl Model for FixedModel {
    fn next(&self, task: &Snapshot) -> Result<Decision> {
        let include_prices = match task.goal.as_str() {
            GOAL => true,
            OFFLINE_GOAL => false,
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
                    input: String::new(),
                }));
            }
        }
        if let Some(saved) = task
            .observations
            .iter()
            .find(|o| o.action.tool == "draft.save")
        {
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
        let a_link = a.link_from_draft()?;
        let b_link = b.link_from_draft()?;
        let mut body = format!(
            "# 甲、乙方案比较草稿

任务：{}

| 项目 | 甲方案 | 乙方案 |
| --- | --- | --- |
",
            if include_prices {
                GOAL
            } else {
                "只比较甲、乙的离线可用性，保留出处。"
            },
        );
        if include_prices {
            body.push_str(
                "| 费用 | 每席每月 30 元。来源：A#price | 每席每月 50 元。来源：B#price |\n",
            );
        }
        body.push_str(&format!("| 离线可用性 | 断网后可编辑，重新联网后同步。来源：A#offline | 首次登录需要联网。来源：B#login。日常离线能力仍待确认，材料没有说明。 |

## 来源

- [A#offline · 甲方案 › 离线]({a_link}#离线)
- [B#login · 乙方案 › 登录]({b_link}#登录)
"));
        if include_prices {
            body.push_str(&format!("- [A#price · 甲方案 › 费用]({a_link}#费用)\n- [B#price · 乙方案 › 费用]({b_link}#费用)\n"));
        }
        body.push_str("\n本稿由固定模型根据本次读取的两份样例材料生成。\n");
        Ok(Decision::Act(Action {
            tool: "draft.save".into(),
            resource: "private".into(),
            input: body,
        }))
    }
}

pub struct SampleHost {
    root: PathBuf,
    append_only: bool,
    fault: Option<SampleFault>,
}

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SampleFault {
    /// Publish after-save.json and wait before returning the tool result.
    PauseAfterSave,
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
        let path = self.draft(id);
        match fs::read_to_string(&path) {
            Ok(text) if text == action.input => Ok(Some(display_path(&path))),
            Ok(_) => Err("draft content conflicts with recorded action".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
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
        if self.fault == Some(SampleFault::PauseAfterSave) {
            let marker = self.root.join("after-save.json");
            let signal = serde_json::json!({"operation": operation.to_string()});
            publish(&marker, &serde_json::to_vec(&signal)?)?;
            while marker.try_exists()? {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        Ok(display_path(&path))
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
    fn execute(&self, operation: &str, action: &Action) -> Result<String> {
        // The host enforces its own scope independently of the kernel grant.
        match (action.tool.as_str(), action.resource.as_str()) {
            ("document.read", resource @ ("A" | "B")) if action.input.is_empty() => {
                let path = self.root.join("materials").join(format!("{resource}.md"));
                Ok(serde_json::to_string(&Document {
                    path: display_path(&path),
                    content: fs::read_to_string(path)?,
                })?)
            }
            ("draft.save", "private") => self.save(uuid::Uuid::parse_str(operation)?, action),
            _ => Err("sample host denied tool or resource".into()),
        }
    }

    fn reconcile(&self, operation: &str, action: &Action) -> Result<Reconciliation> {
        match (action.tool.as_str(), action.resource.as_str()) {
            ("document.read", "A" | "B") if action.input.is_empty() => {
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
