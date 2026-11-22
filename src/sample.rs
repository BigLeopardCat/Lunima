//! The document-comparison sample owns all domain language and fixture data.
use crate::{Action, Decision, Grant, Host, Model, Result, Snapshot};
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
}

impl SampleHost {
    pub fn initialize(root: &Path) -> Result<Self> {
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
        })
    }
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
            ("draft.save", "private") => {
                uuid::Uuid::parse_str(operation)?;
                let path = self.root.join("drafts").join(format!("{operation}.md"));
                if path.exists() {
                    if fs::read_to_string(&path)? != action.input {
                        return Err("operation content conflict".into());
                    }
                } else {
                    let temporary = path.with_extension("tmp");
                    let mut file = fs::File::create(&temporary)?;
                    file.write_all(action.input.as_bytes())?;
                    file.sync_all()?;
                    drop(file);
                    fs::rename(temporary, &path)?;
                }
                Ok(display_path(&path))
            }
            _ => Err("sample host denied tool or resource".into()),
        }
    }
}

pub fn display_path(path: &Path) -> String {
    path.to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/")
}
